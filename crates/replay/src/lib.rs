//! 读取 Dota 2 录像（.dem）：本场玩家、英雄，英雄击杀、多杀、连杀的时间点，英雄之间的伤害和控制记录，
//! 英雄的最大血量，以及抢盾、击杀肉山的时间。

pub mod download;
mod local;

pub use local::{
    FinalState, LOBBY_RANKED, LOBBY_UNRANKED, LocalReplay, MODE_CUSTOM, MODE_EVENT, Score as FinalScore, Summary, awards, final_state,
    list, peek, scoreboard,
};

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use source2_demo::prelude::*;
use source2_demo::proto::{CDotaUserMsgChatEvent, DotaChatMessage, DotaCombatlogTypes};

/// Steam64 ID 与 32 位账号 ID（OpenDota、比赛记录里用的那个）之间的差值
const STEAM_ID64_BASE: u64 = 76561197960265728;

/// 验证过的最新游戏版本（录像里服务器信息给的构建号，如 `dota_v6975` 里的 6975）。
/// 解析出错或合理性检查不通过时，录像比这个还新，就提示"来自更新的 Dota 2 版本，请更新软件"。
/// 录像里只有构建号、没有补丁名，新旧只能拿它比；给人看的是 [`VERIFIED_PATCH`]。
/// 在新补丁上验证过（必要时升级 source2-demo，用本地录像跑一遍）后，把这两个一起改成新的，
/// README（中英两份）顶上的「Dota 2」徽章也跟着改
pub const VERIFIED_GAME_BUILD: u32 = 7023;

/// [`VERIFIED_GAME_BUILD`] 所在的补丁，给人看的版本号（提示、README 徽章）。
/// 2026-11-19：本地 6968–6975 的 16 场录像都解析正常，游戏是 7.42。
/// 2026-11-25：7.42a（11-24 发布，客户端构建号 6996）的录像 9103370970（构建号 6993）解析正常
/// 2026-12-11：12-09 的更新（出了新英雄贝格至友，官网补丁号仍是 7.42a）的录像 9132378208、9132685856、
/// 9132795635（构建号 7023）解析正常，构建号跟着改，补丁号不变
pub const VERIFIED_PATCH: &str = "7.42a";

#[derive(Debug, Serialize)]
pub struct Replay {
    pub match_id: u64,
    /// 录像里服务器信息给的游戏版本号，见 [`VERIFIED_GAME_BUILD`]
    pub game_build: u32,
    /// 游戏模式（DOTA_GameMode）：22 = 全英雄选择，23 = 加速模式……
    pub game_mode: i32,
    /// 比赛类型（游戏规则里的 `m_lobbyType`）：7 = 天梯，0 = 普通匹配……读不到为 None，见 [`LOBBY_RANKED`]
    pub lobby_type: Option<u32>,
    /// 联赛（职业比赛）；不是联赛的比赛为 None
    pub league: Option<League>,
    /// 录像总 tick 数
    pub playback_ticks: i32,
    /// 开局号角那一刻的引擎时间（秒），游戏时钟 = 引擎时间 - 此值
    pub game_start_time: f32,
    pub players: Vec<Player>,
    pub kills: Vec<Kill>,
    pub multi_kills: Vec<KillEvent>,
    pub kill_streaks: Vec<KillEvent>,
    /// 英雄之间的伤害（受击方是英雄真身，攻击方能归到某个玩家），按时间排序。条数多，不进 JSON
    #[serde(skip)]
    pub damage: Vec<Damage>,
    /// 游戏时钟每走一秒记一个点，用来把时钟换算成 tick（比赛暂停时时钟不走，两者不成线性）
    #[serde(skip)]
    pub clock: Vec<ClockSample>,
    /// 英雄之间的控制（晕、变羊、缠绕等），按时间排序
    #[serde(skip)]
    pub disables: Vec<Disable>,
    /// 每个玩家英雄的最大血量，跟着 `clock` 大约每秒采一次，按 tick 排序
    #[serde(skip)]
    pub max_health: Vec<MaxHealthSample>,
    /// 击杀肉山的时间（游戏时钟，游戏的聊天播报），按时间排序
    #[serde(skip)]
    pub roshan_kills: Vec<f32>,
    /// 抢盾：游戏播报「夺取了不朽之守护」（对面打的肉山，盾被这边的人拿走）
    #[serde(skip)]
    pub aegis_steals: Vec<AegisSteal>,
}

/// 一次控制：`attacker` 给 `target` 上了带晕眩时长或缠绕的效果（晕、变羊、拉人、缠绕等）
#[derive(Debug, Clone)]
pub struct Disable {
    pub tick: u32,
    pub game_time: f32,
    pub attacker: usize,
    pub target: usize,
}

#[derive(Debug, Clone)]
pub struct MaxHealthSample {
    pub tick: u32,
    /// 按玩家序号；读不到为 0
    pub max: Vec<i32>,
}

#[derive(Debug, Clone)]
pub struct AegisSteal {
    pub tick: u32,
    pub game_time: f32,
    pub player: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct ClockSample {
    pub tick: u32,
    pub game_time: f32,
}

impl Replay {
    /// `player` 的英雄在 `tick` 时的最大血量（取之前最近的采样点）；读不到为 None
    pub fn max_health_at(&self, player: usize, tick: u32) -> Option<i32> {
        let i = self.max_health.partition_point(|s| s.tick <= tick);
        let s = self.max_health.get(i.saturating_sub(1))?;
        s.max.get(player).copied().filter(|&m| m > 0)
    }

    /// 游戏时钟 t 秒（号角为 0）对应的录像 tick，可直接用于 `demo_gototick`。超出录像范围或非有限值时为 None
    pub fn tick_at(&self, t: f32) -> Option<u32> {
        if !t.is_finite() {
            return None;
        }
        let i = self.clock.partition_point(|s| s.game_time < t);
        let s = self.clock.get(i)?;
        // 相邻采样点之间若包含暂停，直接从右侧往回推会落进暂停段；改从左侧顺推并钳位在 [prev.tick, s.tick]
        if let Some(prev) = i.checked_sub(1).and_then(|j| self.clock.get(j)) {
            let dt = s.game_time - prev.game_time;
            let dticks = s.tick.saturating_sub(prev.tick) as f32;
            if dt > 0.0 && dticks > dt * TICKS_PER_SECOND * 1.5 {
                let fwd = ((t - prev.game_time).max(0.0) * TICKS_PER_SECOND).round() as u32;
                return Some(prev.tick.saturating_add(fwd).min(s.tick));
            }
        }
        // 采样点之间按每秒 30 tick 往回推
        let back = ((s.game_time - t).max(0.0) * TICKS_PER_SECOND).round() as u32;
        Some(s.tick.saturating_sub(back))
    }

    /// 录像里能跳到的最早游戏时间。时钟（`clock`）从号角起才采样，号角前的时间由 `tick_at` 按每秒 30 tick
    /// 从第一个采样点往回推，最早推到录像开头（tick 0）。号角前的击杀（抢符之类）也在这个范围里，
    /// 片段起点不能截到号角，不然结束点会比起点早（2026-11-18 比赛 9083016816 #2：-0:05 的击杀成了 0:00–-0:02）
    pub fn earliest_time(&self) -> f32 {
        self.clock.first().map_or(f32::MIN, |s| s.game_time - s.tick as f32 / TICKS_PER_SECOND)
    }
}

const TICKS_PER_SECOND: f32 = 30.0;

#[derive(Debug, Serialize)]
pub struct Player {
    /// 本场玩家序号 0-9，录像里所有事件都用它指代玩家
    pub player_id: usize,
    pub name: String,
    pub account_id: u32,
    /// 2 = 天辉，3 = 夜魇
    pub team: i32,
    /// 例如 npc_dota_hero_axe
    pub hero: String,
}

#[derive(Debug, Serialize)]
pub struct Kill {
    pub tick: u32,
    /// 游戏时钟（秒），开局号角为 0，号角前为负
    pub game_time: f32,
    pub victim: usize,
    /// 计分板上记到这次击杀的玩家；被反补、野怪杀、塔杀且无人记功时为 None
    pub killer: Option<usize>,
    /// 战斗日志里的致死单位，塔、小兵、召唤物击杀时与击杀者英雄不同
    pub killer_unit: String,
    pub assists: Vec<usize>,
}

/// 一次打在英雄真身上的伤害
#[derive(Debug, Clone)]
pub struct Damage {
    pub tick: u32,
    pub game_time: f32,
    /// 造成伤害的玩家。召唤物、幻象等打的伤害记给主人（战斗日志的 damage source）
    pub attacker: usize,
    pub target: usize,
    pub value: u32,
    /// 挨打后受击方剩多少血（战斗日志给的，2026-11-16 和实体上的血量核对过一致）
    pub target_health: i32,
    /// 是不是靠 damage source 才归到攻击方玩家（召唤物等），统计用
    pub via_source: bool,
}

/// 游戏判定的多杀（count = 2 双杀 … 5 暴走）或连杀（count = 3 起）
#[derive(Debug, Serialize)]
pub struct KillEvent {
    pub tick: u32,
    pub game_time: f32,
    pub player: usize,
    pub count: u32,
}

/// 联赛里的比赛（职业比赛）：录像文件信息里的联赛 ID 和两队简称。2026-12-08 起用来标「职业比赛」：
/// 用户本地的 9126907278 是联赛 20635 的 XG 对 CyberHero，其余路人局联赛 ID 都是 0
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct League {
    pub id: u32,
    /// 天辉、夜魇两队的简称（如 "XG"）；录像里没填为空字符串
    pub teams: [String; 2],
}

/// 文件信息里的联赛；联赛 ID 为 0（路人局）为 None
fn league_of(dota: &source2_demo::proto::c_game_info::CDotaGameInfo) -> Option<League> {
    let tag = |t: &str| t.trim().to_string();
    (dota.leagueid() != 0).then(|| League { id: dota.leagueid(), teams: [tag(dota.radiant_team_tag()), tag(dota.dire_team_tag())] })
}

fn players_of(dota: &source2_demo::proto::c_game_info::CDotaGameInfo) -> Vec<Player> {
    dota.player_info
        .iter()
        .enumerate()
        .map(|(i, p)| Player {
            player_id: i,
            name: String::from_utf8_lossy(p.player_name()).into_owned(),
            account_id: p.steamid().saturating_sub(STEAM_ID64_BASE) as u32,
            team: p.game_team(),
            hero: p.hero_name().to_string(),
        })
        .collect()
}

/// 解析录像。出错或数据不合理时，如果录像的游戏版本比 [`VERIFIED_GAME_BUILD`] 新，
/// 返回"来自更新的 Dota 2 版本，请更新软件"的提示，而不是底层错误
pub fn parse(path: impl AsRef<Path>) -> Result<Replay> {
    let path = path.as_ref();
    let file = File::open(path).with_context(|| format!("打不开录像 {}", path.display()))?;
    let captured_build = Arc::new(AtomicU32::new(0));
    let result = parse_guarded(captured_build.clone(), || -> Result<Replay> {
        let mut parser = Parser::from_reader(BufReader::new(file))?;
        let r = parse_with(&mut parser, captured_build.clone());
        let b = parser.context().game_build();
        if b > 0 {
            captured_build.store(b, Ordering::Relaxed);
        }
        r.and_then(|r| sanity_check(&r).map(|()| r))
    });
    wrap_parse_error(result, captured_build.load(Ordering::Relaxed), path)
}

fn parse_guarded<T>(captured_build: Arc<AtomicU32>, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let _ = &captured_build;
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(r) => r,
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| p.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("内部异常");
            Err(anyhow::anyhow!("解析录像时出错：{msg}"))
        }
    }
}

fn wrap_parse_error<T>(result: Result<T>, build: u32, path: &Path) -> Result<T> {
    result.map_err(|e| {
        if build > VERIFIED_GAME_BUILD {
            e.context(NewerReplay { build })
        } else {
            e.context(format!("解析录像失败：{}", path.display()))
        }
    })
}

/// 解析出错、而且录像比 [`VERIFIED_GAME_BUILD`] 新：多半是 Dota 更新改了格式，要更新软件。
/// 桌面应用认出它（`downcast_ref`）给出按语言翻译的提示；命令行直接打印
#[derive(Debug)]
pub struct NewerReplay {
    pub build: u32,
}

impl std::fmt::Display for NewerReplay {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "这场录像来自更新的 Dota 2 版本（构建号 {}），本程序目前验证到 {VERIFIED_PATCH}，请更新软件", self.build)
    }
}

/// 格式变化不一定报错（比如验证 5 里 m_fGameTime 悄悄消失），解析完做几项检查
fn sanity_check(r: &Replay) -> Result<()> {
    if r.players.len() != 10 {
        bail!("玩家数是 {}，不是 10", r.players.len());
    }
    if r.kills.is_empty() {
        bail!("整场一次击杀都没有");
    }
    let increasing = r.clock.windows(2).all(|w| w[1].tick > w[0].tick && w[1].game_time > w[0].game_time);
    if r.clock.is_empty() || !increasing {
        bail!("游戏时钟采样缺失或不是递增的");
    }
    Ok(())
}

fn parse_with(
    parser: &mut Parser<'_, source2_demo::reader::SeekableReader<BufReader<File>>>,
    captured_build: Arc<AtomicU32>,
) -> Result<Replay> {
    let info = parser.replay_info().clone();
    let playback_ticks = info.playback_ticks();
    let Some(dota) = info.game_info.and_then(|g| g.dota) else {
        bail!("录像里没有 Dota 2 比赛信息");
    };
    let players = players_of(&dota);

    let collector = parser.register_observer::<Collector>();
    {
        let mut col = collector.borrow_mut();
        col.score = vec![Score::default(); players.len()];
        col.build = Some(captured_build);
        col.by_hero = players
            .iter()
            .filter(|p| !p.hero.is_empty())
            .map(|p| (p.hero.clone(), p.player_id))
            .collect();
        col.teams = players.iter().map(|p| p.team).collect();
    }
    parser.run_to_end()?;
    let mut c = collector.take();
    let game_build = parser.context().game_build();

    let Some(game_start_time) = c.game_start_time else {
        bail!("录像里找不到开局时间，可能不完整");
    };
    let by_hero: HashMap<&str, usize> = players.iter().filter(|p| !p.hero.is_empty()).map(|p| (p.hero.as_str(), p.player_id)).collect();
    let player_of = |unit: &str| by_hero.get(unit).copied();
    let clock = |t: f32| t - game_start_time;

    // 先构建伤害与控制时间线，供同 tick 多人阵亡时更准确地归属助攻
    let mut damage: Vec<Damage> = c
        .damage
        .into_iter()
        .map(|d| Damage {
            tick: d.tick,
            game_time: clock(d.timestamp),
            attacker: d.attacker,
            target: d.target,
            value: d.value,
            target_health: d.health,
            via_source: d.via_source,
        })
        .collect();
    damage.sort_by(|a, b| a.game_time.total_cmp(&b.game_time));

    let mut disables: Vec<Disable> = c
        .disables
        .into_iter()
        .map(|d| Disable { tick: d.tick, game_time: clock(d.timestamp), attacker: d.attacker, target: d.target })
        .collect();
    disables.sort_by(|a, b| a.game_time.total_cmp(&b.game_time));

    let mut kills = Vec::new();
    let mut multi_kills = Vec::new();
    let mut kill_streaks = Vec::new();
    let mut deaths = Vec::new();
    for e in c.entries {
        match e.kind {
            RawKind::Death { victim, attacker } => {
                let Some(victim) = player_of(&victim) else { continue };
                let team = players[victim].team;
                let killer = claim_kill(&mut c.score_changes, &players, e.tick, team, player_of(&attacker));
                deaths.push(Kill {
                    tick: e.tick,
                    game_time: clock(e.timestamp),
                    victim,
                    killer,
                    killer_unit: attacker,
                    assists: Vec::new(),
                });
            }
            RawKind::MultiKill { attacker, count } => {
                let Some(player) = player_of(&attacker) else { continue };
                multi_kills.push(KillEvent { tick: e.tick, game_time: clock(e.timestamp), player, count });
            }
            RawKind::KillStreak { attacker, count } => {
                let Some(player) = player_of(&attacker) else { continue };
                kill_streaks.push(KillEvent { tick: e.tick, game_time: clock(e.timestamp), player, count });
            }
        }
    }
    assign_assists(&mut deaths, &mut c.score_changes, &players, &damage, &disables);
    kills.extend(deaths);

    // 聊天播报只有 tick，用时钟采样换成游戏时钟（号角前使用有符号差值保留负时间）
    let roshan_kills = c.roshan_kills.iter().map(|&t| time_at(&c.clock, t)).collect();
    let aegis_steals = c
        .aegis_steals
        .iter()
        .filter_map(|&(tick, player)| {
            let player = usize::try_from(player).ok().filter(|&p| p < players.len())?;
            Some(AegisSteal { tick, game_time: time_at(&c.clock, tick), player })
        })
        .collect();

    Ok(Replay {
        match_id: dota.match_id(),
        game_build,
        game_mode: dota.game_mode(),
        lobby_type: c.lobby_type,
        league: league_of(&dota),
        playback_ticks,
        game_start_time,
        players,
        kills,
        multi_kills,
        kill_streaks,
        damage,
        clock: c.clock,
        disables,
        max_health: c.max_health,
        roshan_kills,
        aegis_steals,
    })
}

fn time_at(clock: &[ClockSample], tick: u32) -> f32 {
    let i = clock.partition_point(|s| s.tick <= tick);
    let sample = if i > 0 { clock.get(i - 1) } else { clock.first() };
    sample.map_or(0.0, |s| s.game_time + (tick as i64 - s.tick as i64) as f32 / TICKS_PER_SECOND)
}

const KILL_PROPS: [&str; 10] = [
    "m_vecPlayerTeamData.0000.m_iKills",
    "m_vecPlayerTeamData.0001.m_iKills",
    "m_vecPlayerTeamData.0002.m_iKills",
    "m_vecPlayerTeamData.0003.m_iKills",
    "m_vecPlayerTeamData.0004.m_iKills",
    "m_vecPlayerTeamData.0005.m_iKills",
    "m_vecPlayerTeamData.0006.m_iKills",
    "m_vecPlayerTeamData.0007.m_iKills",
    "m_vecPlayerTeamData.0008.m_iKills",
    "m_vecPlayerTeamData.0009.m_iKills",
];

const ASSIST_PROPS: [&str; 10] = [
    "m_vecPlayerTeamData.0000.m_iAssists",
    "m_vecPlayerTeamData.0001.m_iAssists",
    "m_vecPlayerTeamData.0002.m_iAssists",
    "m_vecPlayerTeamData.0003.m_iAssists",
    "m_vecPlayerTeamData.0004.m_iAssists",
    "m_vecPlayerTeamData.0005.m_iAssists",
    "m_vecPlayerTeamData.0006.m_iAssists",
    "m_vecPlayerTeamData.0007.m_iAssists",
    "m_vecPlayerTeamData.0008.m_iAssists",
    "m_vecPlayerTeamData.0009.m_iAssists",
];

const HERO_HANDLE_PROPS: [&str; 10] = [
    "m_vecPlayerTeamData.0000.m_hSelectedHero",
    "m_vecPlayerTeamData.0001.m_hSelectedHero",
    "m_vecPlayerTeamData.0002.m_hSelectedHero",
    "m_vecPlayerTeamData.0003.m_hSelectedHero",
    "m_vecPlayerTeamData.0004.m_hSelectedHero",
    "m_vecPlayerTeamData.0005.m_hSelectedHero",
    "m_vecPlayerTeamData.0006.m_hSelectedHero",
    "m_vecPlayerTeamData.0007.m_hSelectedHero",
    "m_vecPlayerTeamData.0008.m_hSelectedHero",
    "m_vecPlayerTeamData.0009.m_hSelectedHero",
];

#[derive(Default)]
struct Collector {
    build: Option<Arc<AtomicU32>>,
    by_hero: HashMap<String, usize>,
    teams: Vec<i32>,
    game_start_time: Option<f32>,
    /// 开局号角那一刻读的比赛类型
    lobby_type: Option<u32>,
    entries: Vec<RawEntry>,
    /// 每个玩家当前计分板上的击杀、助攻数
    score: Vec<Score>,
    score_changes: Vec<ScoreChange>,
    clock: Vec<ClockSample>,
    damage: Vec<RawDamage>,
    disables: Vec<RawDisable>,
    max_health: Vec<MaxHealthSample>,
    /// 击杀肉山播报的 tick
    roshan_kills: Vec<u32>,
    /// 抢盾播报：（tick, 玩家序号）
    aegis_steals: Vec<(u32, i32)>,
}

struct RawDamage {
    tick: u32,
    timestamp: f32,
    attacker: usize,
    target: usize,
    value: u32,
    health: i32,
    via_source: bool,
}

/// 不算"控制"的效果：被动或附带的击晕、击退，不是有意控人（2026-11-16 把 15 场录像里出现过的 48 种控制效果过了一遍，用户定排除被动击晕）
const PASSIVE_DISABLES: [&str; 5] = [
    // 碎颅锤、深渊之刃等的被动击晕
    "modifier_bashed",
    // 白牛被动"巨力重击"
    "modifier_spiritbreaker_greater_bash_knockback",
    // 虚空被动"时间锁定"
    "modifier_faceless_void_timelock_freeze",
    // 通用击退（狙击手、黑暗贤者的附带效果）
    "modifier_knockback",
    // 小狗"寄生"会被标成缠绕，其实不是控人
    "modifier_life_stealer_infest",
];

/// 通用晕眩（`modifier_stunned`）持续不到这么多秒的是微晕，不算控制：宙斯雷击 0.35 秒（15 场里 130 次，
/// 宙斯参与的团战几乎都成了"默契"）、狙击手大招 0.01 秒、敌法大招 0.3 秒等（2026-11-16）。
/// 只卡通用晕眩：有专门效果名的真控制在日志里记的时长可能很短（虚空"时间结界"每次只记 0.1 秒），不能按时长卡。
/// 2026-11-18 从 0.5 改成 1 秒（用户定）：宙斯雷击现在记 0.85 秒（0.70 也有），他那局 3 个默契全是靠它凑够两个控人的；
/// 16 场本地录像里默契从 76 个降到 62 个，宙斯的全没了
const MINI_STUN: f32 = 1.0;

struct RawDisable {
    tick: u32,
    timestamp: f32,
    attacker: usize,
    target: usize,
}

impl Collector {
    fn capture_build(&self, ctx: &Context) {
        if let Some(slot) = &self.build
            && slot.load(Ordering::Relaxed) == 0
        {
            let b = ctx.game_build();
            if b > 0 {
                slot.store(b, Ordering::Relaxed);
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Score {
    kills: i32,
    assists: i32,
}

struct ScoreChange {
    tick: u32,
    player: usize,
    kills: i32,
    assists: i32,
}

struct RawEntry {
    tick: u32,
    timestamp: f32,
    kind: RawKind,
}

enum RawKind {
    Death { victim: String, attacker: String },
    MultiKill { attacker: String, count: u32 },
    KillStreak { attacker: String, count: u32 },
}

#[observer]
#[uses_entities]
#[uses_combat_log]
impl Collector {
    #[on_tick_start]
    fn on_tick_start(&mut self, ctx: &Context) -> ObserverResult {
        self.capture_build(ctx);
        let Ok(rules) = ctx.entities().get_by_class_name("CDOTAGamerulesProxy") else {
            return Ok(());
        };
        let Some(start) = self.game_start_time else {
            let Some(start): Option<f32> = try_property!(rules, f32, "m_pGameRules.m_flGameStartTime") else {
                return Ok(());
            };
            if start > 0.0 {
                self.game_start_time = Some(start);
                self.lobby_type = try_property!(rules, u32, "m_pGameRules.m_lobbyType");
            }
            return Ok(());
        };
        // 新录像没有 m_fGameTime，就用"网络 tick 减去累计暂停的 tick"推出引擎时间（与 opendota 的做法相同）。
        // 全部用 try_property!：若未来 Dota 补丁改名/删字段，不在这里 panic，留给 sanity_check + NewerReplay 提示更新软件
        let now = match try_property!(rules, f32, "m_pGameRules.m_fGameTime") {
            Some(t) => t,
            None => {
                let Some(paused): Option<bool> = try_property!(rules, bool, "m_pGameRules.m_bGamePaused") else {
                    return Ok(());
                };
                let tick: i32 = if paused {
                    let Some(t): Option<i32> = try_property!(rules, i32, "m_pGameRules.m_nPauseStartTick") else {
                        return Ok(());
                    };
                    t
                } else {
                    ctx.net_tick() as i32
                };
                let Some(paused_ticks): Option<i32> = try_property!(rules, i32, "m_pGameRules.m_nTotalPausedTicks") else {
                    return Ok(());
                };
                (tick - paused_ticks) as f32 / TICKS_PER_SECOND
            }
        };
        let game_time = now - start;
        if self.clock.last().is_none_or(|s| game_time.floor() > s.game_time.floor()) {
            self.clock.push(ClockSample { tick: ctx.tick(), game_time });
        }
        Ok(())
    }

    #[on_tick_end]
    fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
        self.capture_build(ctx);
        let Ok(pr) = ctx.entities().get_by_class_name("CDOTA_PlayerResource") else {
            return Ok(());
        };
        // 时钟每多一个采样点（约每秒），顺便记一次各英雄的最大血量（算残血百分比用）
        if self.clock.len() > self.max_health.len() {
            let max = (0..self.score.len())
                .map(|i| {
                    let hero: Option<u32> = match HERO_HANDLE_PROPS.get(i) {
                        Some(&prop) => pr.get_property(prop).ok().and_then(|v| v.try_into().ok()),
                        None => try_property!(pr, u32, "m_vecPlayerTeamData.{i:04}.m_hSelectedHero"),
                    };
                    hero.and_then(|h| ctx.entities().get_by_handle(h as usize).ok())
                        .and_then(|e| try_property!(e, i32, "m_iMaxHealth"))
                        .unwrap_or(0)
                })
                .collect();
            self.max_health.push(MaxHealthSample { tick: ctx.tick(), max });
        }
        for (i, old) in self.score.iter_mut().enumerate() {
            let kills: Option<i32> = match KILL_PROPS.get(i) {
                Some(&prop) => pr.get_property(prop).ok().and_then(|v| v.try_into().ok()),
                None => try_property!(pr, i32, "m_vecPlayerTeamData.{i:04}.m_iKills"),
            };
            let assists: Option<i32> = match ASSIST_PROPS.get(i) {
                Some(&prop) => pr.get_property(prop).ok().and_then(|v| v.try_into().ok()),
                None => try_property!(pr, i32, "m_vecPlayerTeamData.{i:04}.m_iAssists"),
            };
            let now = Score { kills: kills.unwrap_or(old.kills), assists: assists.unwrap_or(old.assists) };
            if now != *old {
                self.score_changes.push(ScoreChange {
                    tick: ctx.tick(),
                    player: i,
                    kills: now.kills - old.kills,
                    assists: now.assists - old.assists,
                });
                *old = now;
            }
        }
        Ok(())
    }

    #[on_combat_log]
    fn on_combat_log(&mut self, ctx: &Context, cle: &CombatLogEntry) -> ObserverResult {
        self.capture_build(ctx);
        let name = |r: Result<&str, _>| r.unwrap_or_default().to_string();
        let kind = match cle.r#type() {
            DotaCombatlogTypes::DotaCombatlogDamage => {
                // 只要打在英雄真身上的伤害；攻击方先认 attacker，认不出再认 damage source（召唤物的主人）
                if cle.is_target_hero().unwrap_or(false) && !cle.is_target_illusion().unwrap_or(false) {
                    let target = cle.target_name().ok().and_then(|s| self.by_hero.get(s).copied());
                    if let Some(target) = target {
                        let resolved = cle
                            .attacker_name()
                            .ok()
                            .and_then(|s| self.by_hero.get(s).copied())
                            .map(|p| (p, false))
                            .or_else(|| cle.damage_source_name().ok().and_then(|s| self.by_hero.get(s).copied()).map(|p| (p, true)));
                        if let Some((attacker, via_source)) = resolved {
                            self.damage.push(RawDamage {
                                tick: ctx.tick(),
                                timestamp: cle.timestamp().unwrap_or_default(),
                                attacker,
                                target,
                                value: cle.value().unwrap_or_default(),
                                health: cle.health().unwrap_or_default(),
                                via_source,
                            });
                        }
                    }
                }
                return Ok(());
            }
            DotaCombatlogTypes::DotaCombatlogModifierAdd => {
                // 英雄给敌方英雄真身上的控制：带晕眩时长（晕、变羊、拉人等）或缠绕（2026-11-16 看战斗日志定的口径），
                // 不算被动、附带的（`PASSIVE_DISABLES`），也不算通用晕眩里的微晕（`MINI_STUN`）
                let hero_target = cle.is_target_hero().unwrap_or(false) && !cle.is_target_illusion().unwrap_or(false);
                let inflictor = cle.inflictor_name().unwrap_or_default();
                let stun = cle.stun_duration().unwrap_or(0.0);
                let mini = inflictor == "modifier_stunned" && stun < MINI_STUN;
                let disable = ((stun > 0.0 && !mini) || cle.root_modifier().unwrap_or(false)) && !PASSIVE_DISABLES.contains(&inflictor);
                if hero_target
                    && disable
                    && cle.is_attacker_hero().unwrap_or(false)
                    && let (Some(&attacker), Some(&target)) = (
                        cle.attacker_name().ok().and_then(|s| self.by_hero.get(s)),
                        cle.target_name().ok().and_then(|s| self.by_hero.get(s)),
                    )
                    && self.teams.get(attacker) != self.teams.get(target)
                {
                    self.disables.push(RawDisable {
                        tick: ctx.tick(),
                        timestamp: cle.timestamp().unwrap_or_default(),
                        attacker,
                        target,
                    });
                }
                return Ok(());
            }
            DotaCombatlogTypes::DotaCombatlogDeath => {
                // 只要真身英雄的死亡；幻象、复活中的（如骷髅王带盾）不算
                if !cle.is_target_hero().unwrap_or(false)
                    || cle.is_target_illusion().unwrap_or(false)
                    || cle.will_reincarnate().unwrap_or(false)
                {
                    return Ok(());
                }
                RawKind::Death { victim: name(cle.target_name()), attacker: name(cle.attacker_name()) }
            }
            DotaCombatlogTypes::DotaCombatlogMultikill => {
                RawKind::MultiKill { attacker: name(cle.attacker_name()), count: cle.value().unwrap_or_default() }
            }
            DotaCombatlogTypes::DotaCombatlogKillstreak => {
                RawKind::KillStreak { attacker: name(cle.attacker_name()), count: cle.value().unwrap_or_default() }
            }
            _ => return Ok(()),
        };
        self.entries.push(RawEntry { tick: ctx.tick(), timestamp: cle.timestamp().unwrap_or_default(), kind });
        Ok(())
    }

    /// 游戏的聊天播报：击杀肉山、抢盾（playerid_1 是抢到盾的人）
    #[on_message]
    fn on_chat_event(&mut self, ctx: &Context, msg: CDotaUserMsgChatEvent) -> ObserverResult {
        match msg.r#type() {
            DotaChatMessage::ChatMessageRoshanKill => self.roshan_kills.push(ctx.tick()),
            DotaChatMessage::ChatMessageAegisStolen => self.aegis_steals.push((ctx.tick(), msg.playerid_1())),
            _ => {}
        }
        Ok(())
    }
}

/// 归属同 tick 的助攻：禁止击杀者给自己记助攻；同 tick 多人阵亡时优先匹配近 10 秒对该被杀者造成过伤害/控制的玩家
fn assign_assists(kills: &mut [Kill], changes: &mut [ScoreChange], players: &[Player], damage: &[Damage], disables: &[Disable]) {
    let participated = |player: usize, kill: &Kill| -> bool {
        let from = kill.game_time - 10.0;
        let to = kill.game_time + 0.05;
        let lo = damage.partition_point(|d| d.game_time < from);
        if damage[lo..].iter().take_while(|d| d.game_time <= to).any(|d| d.attacker == player && d.target == kill.victim) {
            return true;
        }
        let lo = disables.partition_point(|d| d.game_time < from);
        disables[lo..].iter().take_while(|d| d.game_time <= to).any(|d| d.attacker == player && d.target == kill.victim)
    };

    let mut i = 0;
    while i < kills.len() {
        let tick = kills[i].tick;
        let mut j = i + 1;
        while j < kills.len() && kills[j].tick == tick {
            j += 1;
        }
        let group = &mut kills[i..j];
        for ch in changes.iter_mut().filter(|ch| ch.tick == tick && ch.assists > 0) {
            let p_team = players[ch.player].team;
            // 第一轮：优先分配给该玩家未击杀、阵营相反、且近期参与过伤害或控制的阵亡事件
            for k in group.iter_mut() {
                if ch.assists <= 0 {
                    break;
                }
                if players[k.victim].team != p_team && k.killer != Some(ch.player) && !k.assists.contains(&ch.player) && participated(ch.player, k) {
                    ch.assists -= 1;
                    k.assists.push(ch.player);
                }
            }
            // 第二轮：光环/增益类助攻没有直接伤害记录，兜底分配给同 tick 其余符合条件的阵亡事件
            for k in group.iter_mut() {
                if ch.assists <= 0 {
                    break;
                }
                if players[k.victim].team != p_team && k.killer != Some(ch.player) && !k.assists.contains(&ch.player) {
                    ch.assists -= 1;
                    k.assists.push(ch.player);
                }
            }
        }
        i = j;
    }
}

/// 为一次死亡认领最多一名敌方击杀者：优先匹配战斗日志里的致死英雄，找不到再取同 tick 第一个击杀数增加的敌方玩家
fn claim_kill(
    changes: &mut [ScoreChange],
    players: &[Player],
    tick: u32,
    victim_team: i32,
    preferred: Option<usize>,
) -> Option<usize> {
    if let Some(pref) = preferred
        && players.get(pref).is_some_and(|p| p.team != victim_team)
        && let Some(ch) = changes.iter_mut().find(|ch| ch.tick == tick && ch.player == pref && ch.kills > 0)
    {
        ch.kills -= 1;
        return Some(pref);
    }
    let ch = changes.iter_mut().find(|ch| ch.tick == tick && players[ch.player].team != victim_team && ch.kills > 0)?;
    ch.kills -= 1;
    Some(ch.player)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(id: usize, team: i32) -> Player {
        Player { player_id: id, name: format!("p{id}"), account_id: id as u32, team, hero: format!("npc_dota_hero_h{id}") }
    }

    #[test]
    fn same_tick_kills_do_not_steal_each_other() {
        let players = vec![player(0, 2), player(1, 2), player(2, 3), player(3, 3)];
        let mut changes = vec![
            ScoreChange { tick: 100, player: 0, kills: 1, assists: 0 },
            ScoreChange { tick: 100, player: 1, kills: 1, assists: 0 },
        ];
        // 同一 tick 上天辉 #1 和 #0 各自击杀了一名夜魇英雄
        assert_eq!(claim_kill(&mut changes, &players, 100, 3, Some(1)), Some(1));
        assert_eq!(claim_kill(&mut changes, &players, 100, 3, Some(0)), Some(0));
        assert_eq!(claim_kill(&mut changes, &players, 100, 3, None), None);
    }

    #[test]
    fn same_tick_assists_never_credit_killer_and_match_participants() {
        let players = vec![player(0, 2), player(1, 2), player(2, 3), player(3, 3)];
        let mut kills = vec![
            Kill { tick: 100, game_time: 50.0, victim: 2, killer: Some(0), killer_unit: String::new(), assists: vec![] },
            Kill { tick: 100, game_time: 50.0, victim: 3, killer: Some(1), killer_unit: String::new(), assists: vec![] },
        ];
        // #0 击杀了 #2 并助攻了 #3；#1 击杀了 #3 并助攻了 #2
        let mut changes = vec![
            ScoreChange { tick: 100, player: 0, kills: 0, assists: 1 },
            ScoreChange { tick: 100, player: 1, kills: 0, assists: 1 },
        ];
        let damage = vec![
            Damage { tick: 90, game_time: 49.5, attacker: 0, target: 3, value: 100, target_health: 200, via_source: false },
            Damage { tick: 90, game_time: 49.5, attacker: 1, target: 2, value: 100, target_health: 200, via_source: false },
        ];
        assign_assists(&mut kills, &mut changes, &players, &damage, &[]);
        assert_eq!(kills[0].assists, vec![1]);
        assert_eq!(kills[1].assists, vec![0]);
    }

    #[test]
    fn time_at_and_tick_at_handle_pre_horn_nan_and_pauses() {
        let clock = vec![
            ClockSample { tick: 3000, game_time: 0.0 },
            ClockSample { tick: 3030, game_time: 1.0 },
            // 期间暂停 10 秒（300 tick）
            ClockSample { tick: 3360, game_time: 2.0 },
        ];
        // 号角前 5 秒应保留负时间
        assert!((time_at(&clock, 2850) + 5.0).abs() < 1e-3);
        let r = Replay {
            match_id: 1,
            game_build: 0,
            game_mode: 22,
            lobby_type: None,
            league: None,
            playback_ticks: 4000,
            game_start_time: 100.0,
            players: vec![],
            kills: vec![],
            multi_kills: vec![],
            kill_streaks: vec![],
            damage: vec![],
            clock,
            disables: vec![],
            max_health: vec![],
            roshan_kills: vec![],
            aegis_steals: vec![],
        };
        assert_eq!(r.tick_at(f32::NAN), None);
        assert_eq!(r.tick_at(f32::INFINITY), None);
        // 落在暂停跨度内 1.5s 时，应从左端点 3030 顺推 15 tick -> 3045，而非落入暂停末尾
        assert_eq!(r.tick_at(1.5), Some(3045));
    }

    #[test]
    fn newer_replay_survives_parser_panic() {
        let build = Arc::new(AtomicU32::new(0));
        let b2 = build.clone();
        let res: Result<()> = parse_guarded(build.clone(), || {
            b2.store(VERIFIED_GAME_BUILD + 5, Ordering::Relaxed);
            panic!("simulated source2-demo panic");
        });
        let err = wrap_parse_error(res, build.load(Ordering::Relaxed), Path::new("1.dem")).unwrap_err();
        let nr = err.downcast_ref::<NewerReplay>().expect("should wrap NewerReplay");
        assert_eq!(nr.build, VERIFIED_GAME_BUILD + 5);
    }
}
