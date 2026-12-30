//! 本地录像：列出目录里的录像文件，以及只读文件信息、不跑整场录像的快速查看。

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result, bail};
use serde::Serialize;
use source2_demo::prelude::*;
use source2_demo::proto::EDotaUserMessages;

use crate::{League, Player, league_of, players_of};

/// 目录里的一个录像文件
#[derive(Debug, Serialize)]
pub struct LocalReplay {
    pub path: PathBuf,
    /// 游戏客户端下载的录像按 `<比赛ID>.dem` 命名
    pub match_id: u64,
    pub size: u64,
    pub modified: SystemTime,
}

/// 录像文件信息里就有的内容，不用跑整场录像
#[derive(Debug, Serialize)]
pub struct Summary {
    pub match_id: u64,
    pub players: Vec<Player>,
    /// 游戏模式（DOTA_GameMode）：22 = 全英雄选择，23 = 加速模式……
    pub game_mode: i32,
    /// 录像时长（秒）
    pub playback_time: f32,
    /// 比赛结束时间（Unix 时间戳）
    pub end_time: u32,
    /// 获胜方：2 = 天辉，3 = 夜魇
    pub winner: i32,
    /// 联赛（职业比赛）；路人局为 None
    pub league: Option<League>,
}

/// 游戏模式：自定义游戏（游廊），规则、英雄都可能不是 Dota 本来的
pub const MODE_CUSTOM: i32 = 15;
/// 游戏模式：活动模式，每次活动的玩法不一样。2026-12-13 本地两场（9135259214、9140472661）都是 4 名玩家同在天辉一边
pub const MODE_EVENT: i32 = 19;

impl Summary {
    /// 是不是常规比赛：10 名玩家，而且不是活动模式、自定义游戏。只看文件信息，不用解析。
    /// 不是的做不了高光（片段规则是按 5 对 5 的击杀、助攻定的），解析库也不一定读得了。
    /// 首页列表、比赛页都先看这个，不是就不去读（2026-12-13 用户定：先按这些字段判断，[`guard`] 接住崩溃只是兜底）
    pub fn regular(&self) -> bool {
        self.players.len() == 10 && !matches!(self.game_mode, MODE_CUSTOM | MODE_EVENT)
    }
}

/// 列出目录里的 `<比赛ID>.dem`，最新修改的在前。目录不存在时返回空列表
pub fn list(dir: impl AsRef<Path>) -> Result<Vec<LocalReplay>> {
    let dir = dir.as_ref();
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("dem")) {
            continue;
        }
        let Some(match_id) = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok()) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else { continue };
        out.push(LocalReplay { path, match_id, size: meta.len(), modified });
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.modified));
    Ok(out)
}

/// 解析库遇到读不了的录像，有时不是返回错误，而是直接崩（panic）：2026-12-13 活动模式（游戏模式 19，4 名玩家）的录像
/// 9135259214，读实体时 `source2-demo` 0.5.10 数组越界（一次更新的字段数超过它固定的 8192 格）。
/// 这里接住，当成这场读不了；不接的话首页读列表的命令直接没了回音，整页一直停在加载（用户报的）。
/// 这只是兜底：认得出来的（[`Summary::regular`] 为否）调用的地方先挡掉，根本不来读
fn guard<T>(path: &Path, read: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)) {
        Ok(r) => r,
        Err(_) => bail!("解析库读这场录像时出错：{}", path.display()),
    }
}

/// 只读录像的文件信息：比赛 ID、玩家和英雄（常规比赛 10 名，活动模式等不一定）、时长
pub fn peek(path: impl AsRef<Path>) -> Result<Summary> {
    let path = path.as_ref();
    guard(path, || peek_file(path))
}

fn peek_file(path: &Path) -> Result<Summary> {
    let file = File::open(path).with_context(|| format!("打不开录像 {}", path.display()))?;
    let parser = Parser::from_reader(BufReader::new(file)).with_context(|| format!("读不了录像 {}", path.display()))?;
    let info = parser.replay_info();
    let Some(dota) = info.game_info.as_ref().and_then(|g| g.dota.as_ref()) else {
        bail!("录像里没有 Dota 2 比赛信息：{}", path.display());
    };
    Ok(Summary {
        match_id: dota.match_id(),
        players: players_of(dota),
        game_mode: dota.game_mode(),
        playback_time: info.playback_time(),
        end_time: dota.end_time(),
        winner: dota.game_winner(),
        league: league_of(dota),
    })
}

#[derive(Default)]
struct NeedEntities;

impl Observer for NeedEntities {
    fn interests(&self) -> Interests {
        Interests::ENTITY_STATE
    }
}

/// 一名玩家终场的计分板：击杀 / 死亡 / 助攻
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Score {
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
}

/// 比赛类型（游戏规则 `m_pGameRules.m_lobbyType`）：天梯
pub const LOBBY_RANKED: u32 = 7;
/// 比赛类型：普通匹配（2026-12-07 用本地 18 场核对：用户说是天梯的那场是 7，其余匹配的都是 0）
pub const LOBBY_UNRANKED: u32 = 0;

/// 跳到录像最后读到的：终场计分板、比赛类型、两边比分和比赛时长
#[derive(Debug, Clone, Default, Serialize)]
pub struct FinalState {
    /// 按玩家序号 0-9 排
    pub scores: Vec<Score>,
    /// 比赛类型，见 [`LOBBY_RANKED`]；读不到为 None
    pub lobby_type: Option<u32>,
    /// 两边的人头比分（天辉, 夜魇），队伍实体的 `m_iHeroKills`，和游戏里顶上的比分一样。
    /// 不能用玩家击杀加起来：被防御塔、小兵杀的也算比分（2026-12-08 和 OpenDota 核对 5 场，加起来的少了 1～3 个）
    pub team_kills: Option<[u32; 2]>,
    /// 两边的队名（天辉, 夜魇），队伍实体的 `m_szTeamname`：职业比赛是战队全名（文件信息里只有简称）
    pub team_names: Option<[String; 2]>,
    /// 比赛时长（秒）：开始到结束的游戏时间，和结算界面、OpenDota 的一样（2026-12-08 核对 3 场）。
    /// 录像长度还包括选人和赛后，职业比赛还有长时间的准备，差得多（GL 对 ICxI 录像 53 分钟，比赛 25 分半）。
    /// 比赛没正常结束等读不到时为 None
    pub duration: Option<f32>,
}

/// 终场计分板，按玩家序号 0-9 排，见 [`final_state`]
pub fn scoreboard(path: impl AsRef<Path>) -> Result<Vec<Score>> {
    final_state(path).map(|f| f.scores)
}

/// 终场计分板和比赛类型。直接跳到录像最后读，不逐 tick 跑整场，
/// 比 [`crate::parse`] 快得多（首页列表要给每场显示 K/D/A 和是不是天梯），一场约 0.1 秒。
/// 解析库读不了的录像（活动模式等，见 [`guard`]）返回错误
pub fn final_state(path: impl AsRef<Path>) -> Result<FinalState> {
    let path = path.as_ref();
    guard(path, || final_state_of(path))
}

fn final_state_of(path: &Path) -> Result<FinalState> {
    let file = File::open(path).with_context(|| format!("打不开录像 {}", path.display()))?;
    let mut parser = Parser::from_reader(BufReader::new(file)).with_context(|| format!("读不了录像 {}", path.display()))?;
    let players = parser
        .replay_info()
        .game_info
        .as_ref()
        .and_then(|g| g.dota.as_ref())
        .map_or(0, |d| d.player_info.len());
    // 没有观察者要实体的话，解析器根本不建实体
    parser.register_observer::<NeedEntities>();
    parser.jump_to_tick(u32::MAX).with_context(|| format!("读不了录像 {}", path.display()))?;
    let entities = parser.context().entities();
    let pr = entities
        .get_by_class_name("CDOTA_PlayerResource")
        .map_err(|_| anyhow::anyhow!("录像里没有计分板：{}", path.display()))?;
    let get = |i: usize, field: &str| -> u32 {
        try_property!(pr, i32, "m_vecPlayerTeamData.{i:04}.{field}").unwrap_or(0).max(0) as u32
    };
    let scores = (0..players)
        .map(|i| Score { kills: get(i, "m_iKills"), deaths: get(i, "m_iDeaths"), assists: get(i, "m_iAssists") })
        .collect();
    let rules = entities.get_by_class_name("CDOTAGamerulesProxy").ok();
    let lobby_type = rules.and_then(|r| try_property!(r, u32, "m_pGameRules.m_lobbyType"));
    let duration = rules.and_then(|r| {
        let start = try_property!(r, f32, "m_pGameRules.m_flGameStartTime")?;
        let end = try_property!(r, f32, "m_pGameRules.m_flGameEndTime")?;
        // 取整到秒（舍去），和 OpenDota、结算界面一样：1530.77 秒是 25:30
        (start > 0.0 && end > start).then_some((end - start).floor())
    });
    // 队伍实体：0 未分配、1 观众、2 天辉、3 夜魇，后面还有中立等
    let team = |num: u32| entities.iter().find(|e| e.class().name() == "CDOTATeam" && try_property!(e, u32, "m_iTeamNum") == Some(num));
    let (radiant, dire) = (team(2), team(3));
    let kills = |e: &Entity| try_property!(e, i32, "m_iHeroKills").map(|k| k.max(0) as u32);
    let team_kills = radiant.zip(dire).and_then(|(r, d)| Some([kills(r)?, kills(d)?]));
    let name = |e: &Entity| try_property!(e, String, "m_szTeamname").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let team_names = radiant.zip(dire).and_then(|(r, d)| Some([name(r)?, name(d)?]));
    Ok(FinalState { scores, lobby_type, team_kills, team_names, duration })
}

/// 赛后评选：MVP 和两个荣誉提名，按玩家序号 0-9，第一个是 MVP（游戏结算界面上的那个）。
/// 在比赛结束时的比赛元数据（`DOTA_UM_MatchMetadata`）里：`CDOTAMatchMetadataFile.metadata(3)` →
/// `CDOTAMatchMetadata.mvp_data(9)` → 每人一条 `mvps(1)`，里面 `player_slot(1)`（天辉 0-4，夜魇 128-132）和获奖理由。
/// 解析库没带这几个消息的定义，按字段号手读（2026-11-16 用本地 14 场核对：每场 3 人，第一个都在胜方、带 3 条理由）。
/// 只读用户消息、不建实体，一场约 50ms；这条消息在结尾前约 2 分半，直接跳到结尾会跳过去，所以从头读。
/// 录像里没有（太老或比赛没正常结束）返回空表
pub fn awards(path: impl AsRef<Path>) -> Result<Vec<usize>> {
    let path = path.as_ref();
    guard(path, || awards_of(path))
}

fn player_slots(teams: &[i32]) -> Vec<Option<u32>> {
    let mut seen = [0u32; 2];
    teams
        .iter()
        .map(|&team| match team {
            2 => {
                let s = seen[0];
                seen[0] += 1;
                Some(s)
            }
            3 => {
                let s = 128 + seen[1];
                seen[1] += 1;
                Some(s)
            }
            // 教练/观众不是上场玩家，保留 None 以维持 player_id 下标对齐
            _ => None,
        })
        .collect()
}

fn awards_of(path: &Path) -> Result<Vec<usize>> {
    let file = File::open(path).with_context(|| format!("打不开录像 {}", path.display()))?;
    let mut parser = Parser::from_reader(BufReader::new(file)).with_context(|| format!("读不了录像 {}", path.display()))?;
    // 玩家序号 → 位置号：同一方按出现的先后数
    let slots = match parser.replay_info().game_info.as_ref().and_then(|g| g.dota.as_ref()) {
        Some(dota) => {
            let teams: Vec<i32> = dota.player_info.iter().map(|p| p.game_team()).collect();
            player_slots(&teams)
        }
        None => bail!("录像里没有 Dota 2 比赛信息：{}", path.display()),
    };
    let meta = parser.register_observer::<Metadata>();
    parser.run_to_end().with_context(|| format!("读不了录像 {}", path.display()))?;
    let raw = std::mem::take(&mut meta.borrow_mut().0);
    let Some(raw) = raw else { return Ok(Vec::new()) };
    let mvps = fields(&raw, 3).into_iter().flat_map(|m| fields(m, 9)).flat_map(|d| fields(d, 1));
    Ok(mvps
        .filter_map(|d| varint_field(d, 1))
        .filter_map(|slot| slots.iter().position(|&s| s.map(u64::from) == Some(slot)))
        .collect())
}

#[derive(Default)]
struct Metadata(Option<Vec<u8>>);

impl Observer for Metadata {
    fn interests(&self) -> Interests {
        Interests::DOTA_USER_MESSAGE
    }

    fn on_dota_user_message(&mut self, _ctx: &Context, msg_type: EDotaUserMessages, msg: &[u8]) -> ObserverResult {
        if msg_type == EDotaUserMessages::DotaUmMatchMetadata {
            self.0 = Some(msg.to_vec());
        }
        Ok(())
    }
}

/// protobuf 里读一个 varint，返回值和下一个位置
fn varint(b: &[u8], mut i: usize) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let c = *b.get(i)?;
        i += 1;
        v |= u64::from(c & 0x7f) << shift;
        if c < 0x80 {
            return Some((v, i));
        }
    }
    None
}

/// 逐个字段：（字段号，类型，varint 值或长度型的内容）。格式不对就停
fn each(b: &[u8]) -> impl Iterator<Item = (u64, u64, u64, &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let (key, j) = varint(b, i)?;
        let (num, kind) = (key >> 3, key & 7);
        let (value, bytes, next) = match kind {
            0 => {
                let (v, j) = varint(b, j)?;
                (v, &b[0..0], j)
            }
            1 => (0, b.get(j..j + 8)?, j + 8),
            2 => {
                let (n, j) = varint(b, j)?;
                let end = j.checked_add(usize::try_from(n).ok()?)?;
                (0, b.get(j..end)?, end)
            }
            5 => (0, b.get(j..j + 4)?, j + 4),
            _ => return None,
        };
        i = next;
        Some((num, kind, value, bytes))
    })
}

/// 长度型字段 `num` 的所有内容（重复字段每条一个）
fn fields(b: &[u8], num: u64) -> Vec<&[u8]> {
    each(b).filter(|&(n, kind, _, _)| n == num && kind == 2).map(|(_, _, _, v)| v).collect()
}

/// varint 字段 `num` 的值
fn varint_field(b: &[u8], num: u64) -> Option<u64> {
    each(b).find(|&(n, kind, _, _)| n == num && kind == 0).map(|(_, _, v, _)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_turns_a_parser_panic_into_an_error() {
        let path = Path::new("9135259214.dem");
        // 和解析库里那次一样的数组越界；下标过一道 black_box，编译器才不会在编译时就看出来
        let crashed: Result<u32> = guard(path, || {
            let fields = [0u8; 4];
            Ok(u32::from(fields[std::hint::black_box(fields.len())]))
        });
        let message = crashed.unwrap_err().to_string();
        assert!(message.contains("9135259214.dem"), "{message}");
        assert_eq!(guard(path, || Ok(7)).unwrap(), 7);
        assert!(guard::<u32>(path, || bail!("读不了")).is_err());
    }

    fn summary(game_mode: i32, players: usize) -> Summary {
        let player = |i| Player { player_id: i, name: String::new(), account_id: 0, team: 2, hero: String::new() };
        Summary {
            match_id: 1,
            players: (0..players).map(player).collect(),
            game_mode,
            playback_time: 0.0,
            end_time: 0,
            winner: 2,
            league: None,
        }
    }

    #[test]
    fn regular_needs_ten_players_and_a_normal_mode() {
        // 全英雄选择、加速模式、队长模式
        for mode in [22, 23, 2] {
            assert!(summary(mode, 10).regular(), "mode {mode}");
        }
        // 2026-12-13 的活动模式录像：4 名玩家
        assert!(!summary(MODE_EVENT, 4).regular());
        // 活动模式、自定义游戏就算凑满 10 人也不算
        assert!(!summary(MODE_EVENT, 10).regular());
        assert!(!summary(MODE_CUSTOM, 10).regular());
        // 1v1 中路单挑：模式认不认得都看人数
        assert!(!summary(21, 2).regular());
    }

    #[test]
    fn player_slots_skip_non_playing_teams_without_shifting_indices() {
        let slots = player_slots(&[1, 2, 2, 3]);
        assert_eq!(slots, vec![None, Some(0), Some(1), Some(128)]);
    }

    #[test]
    fn list_ignores_dem_directories() {
        let dir = std::env::temp_dir().join(format!("d2hr_replay_list_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("12345.dem")).unwrap();
        std::fs::write(dir.join("67890.dem"), b"x").unwrap();
        let got = list(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].match_id, 67890);
    }
}
