//! 合集（2026-12-10 起）：从几场比赛里挑片段，按顺序合成一个视频。
//!
//! - 待录片段（草稿）存在 `%APPDATA%\dota2-highlight-recorder\compilation.json`，关掉应用也还在。
//!   比赛页「自定义」里勾片段点「加入合集」；合集页（入口是右上角的「待录合集」，2026-12-11 前是导航上的「合集」）上
//!   排场次顺序、移出、改名、开始录制。片段存下加入时的起止（`spans`），之后改了片段规则也照样录这一段；
//! - 录好的片段放在输出目录的 `tmp\compilation` 里，合集做好前一直留着：某场没录成时可以只重录它，
//!   也可以先用录好的合成（录制结果页和合集页上都有这两个按钮）。做好后删掉这些片段、清空草稿；
//! - 做好的合集记在 `compilations.json`，在「高光视频」最上面一组「合集」里（2026-12-10 用户定：和单场视频分开放，
//!   合集页只管挑片段和录）。卡片下面那一块点了去这个合集的页面（`ui/js/made.js`，2026-12-12 起），
//!   那里按比赛列出用到的片段、能去每一场的比赛页，所以每场的模式和片段也记下（`MadeMatch`）。
//!
//! 录制本身在 `record::start_compilation`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::matches::Rules;

/// 合集最长多少秒（片段加起来，2026-12-02 用户定 5 分钟）
pub const MAX_SECS: f32 = 300.0;
/// 合集里每多一场比赛，预计多花的秒数（加载录像、跳转、设镜头）
const MATCH_OVERHEAD: f32 = 30.0;

/// 草稿（compilation.json）与成品列表（compilations.json）分别加锁，互不阻塞
static DRAFT_LOCK: Mutex<()> = Mutex::new(());
static MADE_LOCK: Mutex<()> = Mutex::new(());
/// 正在录合集：这时不让改草稿（录好的片段要写回去）；切换均在 DRAFT_LOCK 内完成
static RECORDING: AtomicBool = AtomicBool::new(false);

/// 待录片段
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Draft {
    /// 合集名；空 = 默认名（「高光合集」/ Highlights）
    pub name: String,
    /// 一场比赛一组，按合集里的顺序
    pub groups: Vec<Group>,
}

/// 合集里的一场比赛（一名玩家）
#[derive(Serialize, Deserialize, Clone)]
pub struct Group {
    pub match_id: u64,
    pub player: usize,
    /// 英雄内部名（不带前缀）
    pub hero: String,
    pub player_name: String,
    #[serde(default)]
    pub game_mode: Option<i32>,
    #[serde(default)]
    pub lobby_type: Option<u32>,
    #[serde(default)]
    pub league: Option<replay::League>,
    /// 比赛开始时间（Unix 秒）
    #[serde(default)]
    pub start_time: Option<u64>,
    /// 按时间排
    pub clips: Vec<Piece>,
}

/// 合集里的一个片段
#[derive(Serialize, Deserialize, Clone)]
pub struct Piece {
    /// 录哪几截游戏时间（加入时的计划，`clips::Clip::spans`）
    pub spans: Vec<(f32, f32)>,
    /// "kill" / "assist"
    pub kind: String,
    pub victims: Vec<String>,
    #[serde(default)]
    pub multi_kill: u32,
    #[serde(default)]
    pub low_hp: bool,
    #[serde(default)]
    pub teamwork: bool,
    #[serde(default)]
    pub aegis_steal: bool,
    /// 录好的文件（合集做好前留着）；没录为 None
    #[serde(default)]
    pub file: Option<PathBuf>,
}

impl Piece {
    pub fn start(&self) -> f32 {
        self.spans.first().map_or(0.0, |s| s.0)
    }

    pub fn end(&self) -> f32 {
        self.spans.last().map_or(0.0, |s| s.1)
    }

    pub fn duration(&self) -> f32 {
        self.spans.iter().map(|(a, b)| b - a).sum()
    }

    /// 录好了、文件还在
    pub fn recorded(&self) -> bool {
        self.file.as_deref().is_some_and(Path::is_file)
    }

    /// 录制流程要的片段：只用得到起止，别的标签照抄
    pub fn clip(&self, player: usize) -> clips::Clip {
        clips::Clip {
            player,
            kind: if self.kind == "assist" { clips::Kind::Assist } else { clips::Kind::Kill },
            kills: Vec::new(),
            assists: Vec::new(),
            spans: self.spans.iter().map(|&(start, end)| clips::Span { start, end }).collect(),
            kill_window: None,
            exports: Vec::new(),
            multi_kill: self.multi_kill,
            kill_streak: 0,
            low_hp: self.low_hp,
            teamwork: self.teamwork,
            aegis_steal: self.aegis_steal,
        }
    }

    /// 同一个片段（同一场、同一名玩家里按开始时间认）
    fn same(&self, start: f32) -> bool {
        (self.start() - start).abs() < 0.05
    }
}

impl Group {
    fn is(&self, match_id: u64, player: usize) -> bool {
        self.match_id == match_id && self.player == player
    }

    /// 录好的片段文件叫什么（不含扩展名），放在 `parts_dir` 里
    pub fn part_name(&self, p: &Piece) -> String {
        format!("{}_{}_{}", self.match_id, self.player, (p.start() * 10.0).round() as i64)
    }
}

fn path(name: &str) -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|d| PathBuf::from(d).join(r"dota2-highlight-recorder").join(name))
}

fn read_json_strict<T: Default + for<'de> Deserialize<'de>>(name: &str) -> Result<T, String> {
    let p = path(name).ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    match std::fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| crate::uierr::detail("err.saveCompilation", format!("{}: {e}", p.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(crate::uierr::detail("err.saveCompilation", format!("{}: {e}", p.display()))),
    }
}

fn sanitize_draft(mut d: Draft) -> Draft {
    for g in &mut d.groups {
        let before = g.clips.len();
        g.clips.retain(|c| !c.spans.is_empty());
        if g.clips.len() < before {
            pipeline::applog::write("应用", &format!("合集草稿跳过 {} 条空时间段片段", before - g.clips.len()));
        }
    }
    d.groups.retain(|g| !g.clips.is_empty());
    d
}

fn sanitize_made(mut all: Vec<Made>) -> Vec<Made> {
    for m in &mut all {
        for g in &mut m.matches {
            g.clips.retain(|c| !c.spans.is_empty());
        }
    }
    all
}

pub fn load() -> Draft {
    let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_json_strict("compilation.json").map(sanitize_draft).unwrap_or_default()
}

/// 原子进入合集录制状态并严格读取草稿：与 `edit()` 共享 `DRAFT_LOCK`，消除并发修改/读盘竞态
pub fn begin_recording() -> Result<Draft, String> {
    let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = read_json_strict("compilation.json").map(sanitize_draft)?;
    RECORDING.store(true, Ordering::SeqCst);
    Ok(d)
}

/// 退出合集录制状态（由 `RunGuard` 统一负责释放）
pub fn end_recording() {
    let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    RECORDING.store(false, Ordering::SeqCst);
}

fn write_json(name: &str, value: &impl Serialize) -> Result<(), String> {
    let p = path(name).ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::uierr::detail("err.saveCompilation", e))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| crate::uierr::detail("err.saveCompilation", e))?;
    // 先写临时文件再改名，写到一半退出也不会把整个文件弄坏
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| crate::uierr::detail("err.saveCompilation", format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, &p).map_err(|e| crate::uierr::detail("err.saveCompilation", format!("{}: {e}", p.display())))
}

/// 录好的片段放在哪：输出目录的 `tmp\compilation`（`tmp` 本来就只放我们的中间文件）
pub fn parts_dir(out_dir: &Path) -> PathBuf {
    out_dir.join("tmp").join("compilation")
}

/// 改草稿：加锁、读出来、改、写回；释放锁后再组装视图（避免嵌套锁序和锁内磁盘扫描）。录合集时不让改
fn edit(f: impl FnOnce(&mut Draft) -> Result<(), String>) -> Result<DraftView, String> {
    let d = {
        let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if RECORDING.load(Ordering::SeqCst) {
            return Err(crate::uierr::key("err.compilationBusy"));
        }
        let mut d: Draft = read_json_strict("compilation.json").map(sanitize_draft)?;
        f(&mut d)?;
        d.groups.retain(|g| !g.clips.is_empty());
        write_json("compilation.json", &d)?;
        d
    };
    Ok(view(&d))
}

/// 录合集的线程写回录好的片段：`done` 是（比赛, 玩家, 片段开始时间, 文件）
pub fn set_files(done: &[(u64, usize, f32, PathBuf)]) {
    let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut d: Draft = match read_json_strict("compilation.json").map(sanitize_draft) {
        Ok(d) => d,
        Err(e) => {
            pipeline::applog::write("录制", &format!("读合集草稿失败，跳过写回避免覆盖：{e}"));
            return;
        }
    };
    for (match_id, player, start, file) in done {
        if let Some(p) = d.groups.iter_mut().filter(|g| g.is(*match_id, *player)).flat_map(|g| g.clips.iter_mut()).find(|p| p.same(*start)) {
            p.file = Some(file.clone());
        }
    }
    if let Err(e) = write_json("compilation.json", &d) {
        pipeline::applog::write("录制", &format!("合集录好的片段没能记下：{e}"));
    }
}

/// 合集做好了：删掉录好的片段文件，清空草稿（名字也回到默认）。读盘出错时不误覆盖草稿
pub fn finished() {
    let _g = DRAFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d: Draft = match read_json_strict("compilation.json").map(sanitize_draft) {
        Ok(d) => d,
        Err(e) => {
            pipeline::applog::write("录制", &format!("读合集草稿失败，跳过清理避免丢失临时文件：{e}"));
            return;
        }
    };
    for f in d.groups.iter().flat_map(|g| &g.clips).filter_map(|p| p.file.as_ref()) {
        let _ = std::fs::remove_file(f);
    }
    if let Err(e) = write_json("compilation.json", &Draft::default()) {
        pipeline::applog::write("录制", &format!("合集做好了，但没能清空待录片段：{e}"));
    }
}

/// 移出合集的片段：录好的文件是中间文件，直接删
fn drop_files<'a>(pieces: impl IntoIterator<Item = &'a Piece>) {
    for f in pieces.into_iter().filter_map(|p| p.file.as_ref()) {
        let _ = std::fs::remove_file(f);
    }
}

/// 给界面的草稿
#[derive(Serialize)]
pub struct DraftView {
    name: String,
    groups: Vec<GroupView>,
    /// 一共几段、成片多长（秒，片段加起来）
    clips: usize,
    secs: f32,
    /// 还要录多久（秒，不含启动游戏）：没录的片段，加上每多一场的加载时间
    estimated_secs: f32,
    /// 已经录好几段
    recorded: usize,
}

#[derive(Serialize)]
struct GroupView {
    match_id: u64,
    player: usize,
    hero: String,
    player_name: String,
    game_mode: Option<i32>,
    lobby_type: Option<u32>,
    league: Option<replay::League>,
    start_time: Option<u64>,
    /// 录像还在本地
    replay: bool,
    clips: Vec<PieceView>,
}

#[derive(Serialize)]
struct PieceView {
    start: f32,
    end: f32,
    duration: f32,
    kind: String,
    victims: Vec<String>,
    multi_kill: u32,
    low_hp: bool,
    teamwork: bool,
    aegis_steal: bool,
    /// 已经录好（重试、换顺序都不用再录）。做好的合集里没有意义（片段文件已经删了）
    recorded: bool,
}

impl From<&Piece> for PieceView {
    fn from(c: &Piece) -> Self {
        Self {
            start: c.start(),
            end: c.end(),
            duration: c.duration(),
            kind: c.kind.clone(),
            victims: c.victims.clone(),
            multi_kill: c.multi_kill,
            low_hp: c.low_hp,
            teamwork: c.teamwork,
            aegis_steal: c.aegis_steal,
            recorded: c.recorded(),
        }
    }
}

fn view(d: &Draft) -> DraftView {
    let p = crate::settings::current().params();
    let replays = game::launch::replays_dir().ok();
    let mut todo_matches = 0;
    let mut est = 0.0;
    let groups: Vec<GroupView> = d
        .groups
        .iter()
        .map(|g| {
            let clips: Vec<PieceView> = g.clips.iter().map(PieceView::from).collect();
            let todo: f32 = g.clips.iter().filter(|c| !c.recorded()).map(|c| c.clip(g.player).estimated_seconds(&p)).sum();
            if todo > 0.0 {
                todo_matches += 1;
                est += todo;
            }
            GroupView {
                match_id: g.match_id,
                player: g.player,
                hero: g.hero.clone(),
                player_name: g.player_name.clone(),
                game_mode: g.game_mode,
                lobby_type: g.lobby_type,
                league: g.league.clone(),
                start_time: g.start_time,
                replay: replays.as_ref().is_some_and(|dir| dir.join(format!("{}.dem", g.match_id)).is_file()),
                clips,
            }
        })
        .collect();
    let all = || d.groups.iter().flat_map(|g| &g.clips);
    DraftView {
        name: d.name.clone(),
        clips: all().count(),
        secs: all().map(Piece::duration).sum(),
        estimated_secs: est + MATCH_OVERHEAD * (todo_matches as f32 - 1.0).max(0.0),
        recorded: all().filter(|c| c.recorded()).count(),
        groups,
    }
}

/// 合集页、比赛页（标「在合集里」）、右上角的「待录合集」用
#[tauri::command(async)]
pub fn compilation_draft() -> DraftView {
    let d = load();
    view(&d)
}

/// 比赛页「自定义」的「加入合集」：`clips` 是计划里的序号，`rules` 是比赛页上正在用的规则（和 `matches::plan` 一样）。
/// 这场这名玩家已经在合集里就并进去（同一段不重复），不然加到最后
#[tauri::command]
pub async fn compilation_add(match_id: u64, player: usize, rules: Rules, clips: Vec<usize>) -> Result<DraftView, String> {
    let r = crate::matches::parsed(match_id).await?;
    if player >= r.players.len() {
        return Err(crate::uierr::with("err.noPlayer", serde_json::json!({ "n": player })));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut p = rules.params();
        p.speed = crate::settings::current().params().speed;
        let plan = clips::plan(&r, player, &p);
        let hero = |i: usize| r.players[i].hero.trim_start_matches("npc_dota_hero_").to_owned();
        let pieces: Vec<Piece> = clips
            .iter()
            .map(|&i| {
                let c = plan.get(i.wrapping_sub(1)).ok_or_else(|| crate::uierr::with("err.noClip", serde_json::json!({ "n": i })))?;
                Ok(Piece {
                    spans: c.spans.iter().map(|s| (s.start, s.end)).collect(),
                    kind: c.kind.key().into(),
                    victims: if c.kind == clips::Kind::Kill { &c.kills } else { &c.assists }.iter().map(|&k| hero(r.kills[k].victim)).collect(),
                    multi_kill: c.multi_kill,
                    low_hp: c.low_hp,
                    teamwork: c.teamwork,
                    aegis_steal: c.aegis_steal,
                    file: None,
                })
            })
            .collect::<Result<_, String>>()?;
        let start_time = game::launch::replays_dir()
            .ok()
            .and_then(|d| replay::peek(d.join(format!("{match_id}.dem"))).ok())
            .and_then(|s| (s.end_time > 0).then(|| (s.end_time as u64).saturating_sub(s.playback_time as u64)));
        let lobby_type = crate::matches::lobby_type(match_id).or(r.lobby_type);
        edit(|d| {
            let at = match d.groups.iter().position(|g| g.is(match_id, player)) {
                Some(i) => i,
                None => {
                    d.groups.push(Group {
                        match_id,
                        player,
                        hero: hero(player),
                        player_name: r.players[player].name.clone(),
                        game_mode: Some(r.game_mode),
                        lobby_type,
                        league: r.league.clone(),
                        start_time,
                        clips: Vec::new(),
                    });
                    d.groups.len() - 1
                }
            };
            let g = &mut d.groups[at];
            for piece in pieces {
                if !g.clips.iter().any(|c| c.same(piece.start())) {
                    g.clips.push(piece);
                }
            }
            g.clips.sort_by(|a, b| a.start().total_cmp(&b.start()));
            Ok(())
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 移出合集：`start` 是片段的开始时间；None = 这场整场移出。录好的文件一起删掉
#[tauri::command(async)]
pub fn compilation_remove(match_id: u64, player: usize, start: Option<f32>) -> Result<DraftView, String> {
    edit(|d| {
        for g in d.groups.iter_mut().filter(|g| g.is(match_id, player)) {
            let (gone, kept): (Vec<Piece>, Vec<Piece>) = g.clips.drain(..).partition(|c| start.is_none_or(|s| c.same(s)));
            drop_files(&gone);
            g.clips = kept;
        }
        Ok(())
    })
}

/// 这场往前（`by` < 0）或往后挪
#[tauri::command(async)]
pub fn compilation_move(match_id: u64, player: usize, by: i32) -> Result<DraftView, String> {
    edit(|d| {
        if let Some(i) = d.groups.iter().position(|g| g.is(match_id, player)) {
            let to = (i as i64 + by as i64).clamp(0, d.groups.len() as i64 - 1) as usize;
            let g = d.groups.remove(i);
            d.groups.insert(to, g);
        }
        Ok(())
    })
}

/// 清空待录片段（录好的文件一起删掉）
#[tauri::command(async)]
pub fn compilation_clear() -> Result<DraftView, String> {
    edit(|d| {
        drop_files(d.groups.iter().flat_map(|g| &g.clips));
        d.groups.clear();
        Ok(())
    })
}

/// 改合集名
#[tauri::command(async)]
pub fn compilation_rename(name: String) -> Result<DraftView, String> {
    edit(|d| {
        d.name = name.trim().chars().take(40).collect();
        Ok(())
    })
}

/// 默认的合集名
pub fn default_name(lang: clips::Lang) -> &'static str {
    match lang {
        clips::Lang::Zh => "高光合集",
        clips::Lang::En => "Highlights",
    }
}

/// 合集的文件名（不含扩展名）：`合集_12-10_高光合集`，同一天同名的加 `_2`、`_3`（`history::free_custom_name`）
pub fn file_name(out_dir: &Path, name: &str, lang: clips::Lang) -> String {
    // SAFETY: GetLocalTime 只往返回值里写当前时间，没有前置条件
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let safe: String = name
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() || c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let safe = if safe.trim_matches('_').is_empty() { default_name(lang) } else { safe.as_str() };
    let label = match lang {
        clips::Lang::Zh => "合集",
        clips::Lang::En => "Compilation",
    };
    crate::history::free_custom_name(out_dir, &format!("{label}_{:02}-{:02}_{safe}", t.wMonth, t.wDay))
}

/// 做好的一个合集
#[derive(Serialize, Deserialize, Clone)]
pub struct Made {
    /// 做好的时间（Unix 秒）
    pub time: u64,
    pub name: String,
    pub file: PathBuf,
    /// 用到的比赛，按合集里的顺序
    pub matches: Vec<MadeMatch>,
    /// 一共几段
    pub clips: usize,
}

/// 做好的合集里的一场比赛（一名玩家）。模式和片段 2026-12-12 起记下（合集页要列出来）；
/// 之前做的合集没有，合集页上那一场只有英雄、玩家名和比赛 ID
#[derive(Serialize, Deserialize, Clone)]
pub struct MadeMatch {
    pub match_id: u64,
    pub player: usize,
    pub hero: String,
    pub player_name: String,
    #[serde(default)]
    pub game_mode: Option<i32>,
    #[serde(default)]
    pub lobby_type: Option<u32>,
    #[serde(default)]
    pub league: Option<replay::League>,
    /// 这场用到的片段，按时间排。`file` 不留：片段文件合成后就删了
    #[serde(default)]
    pub clips: Vec<Piece>,
}

impl MadeMatch {
    /// `pieces`：这场进了合集的片段（「用已录的合成」时没录的不在里面）
    pub fn new(g: &Group, pieces: &[&Piece]) -> Self {
        Self {
            match_id: g.match_id,
            player: g.player,
            hero: g.hero.clone(),
            player_name: g.player_name.clone(),
            game_mode: g.game_mode,
            lobby_type: g.lobby_type,
            league: g.league.clone(),
            clips: pieces.iter().map(|&p| Piece { file: None, ..p.clone() }).collect(),
        }
    }
}

fn load_made() -> Vec<Made> {
    read_json_strict("compilations.json").map(sanitize_made).unwrap_or_default()
}

/// 已做好的合集文件路径（供 `pathutil::is_tracked_video` 校验）
pub fn tracked_files() -> Vec<PathBuf> {
    let _g = MADE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_made().into_iter().map(|m| m.file).collect()
}

/// 记下做好的合集
pub fn add_made(m: Made) -> Result<(), String> {
    let _g = MADE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Vec<Made> = read_json_strict("compilations.json").map(sanitize_made)?;
    all.push(m);
    write_json("compilations.json", &all)
}

/// 给「高光视频」和合集页的一个合集
#[derive(Serialize)]
pub struct MadeView {
    time: u64,
    name: String,
    path: PathBuf,
    exists: bool,
    /// 视频时长（秒）；文件不在或读不出为 None
    secs: Option<f64>,
    matches: Vec<MadeMatchView>,
    clips: usize,
}

#[derive(Serialize)]
struct MadeMatchView {
    match_id: u64,
    player: usize,
    hero: String,
    player_name: String,
    game_mode: Option<i32>,
    lobby_type: Option<u32>,
    league: Option<replay::League>,
    /// 录像还在本地
    replay: bool,
    /// 2026-12-12 前做的合集为空
    clips: Vec<PieceView>,
}

/// 做好的合集，最近的在前（「高光视频」最上面一组；合集页按文件路径从里面找自己那一个）
#[tauri::command(async)]
pub fn compilations() -> Vec<MadeView> {
    let all = {
        let _g = MADE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load_made()
    };
    let replays = game::launch::replays_dir().ok();
    let mut out: Vec<MadeView> = all
        .into_iter()
        .map(|m| {
            let exists = m.file.is_file();
            MadeView {
                time: m.time,
                name: m.name,
                secs: exists.then(|| media::mp4_duration(&m.file).ok()).flatten(),
                exists,
                path: m.file,
                matches: m
                    .matches
                    .into_iter()
                    .map(|g| MadeMatchView {
                        replay: replays.as_ref().is_some_and(|dir| dir.join(format!("{}.dem", g.match_id)).is_file()),
                        clips: g.clips.iter().map(PieceView::from).collect(),
                        match_id: g.match_id,
                        player: g.player,
                        hero: g.hero,
                        player_name: g.player_name,
                        game_mode: g.game_mode,
                        lobby_type: g.lobby_type,
                        league: g.league,
                    })
                    .collect(),
                clips: m.clips,
            }
        })
        .collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.time));
    out
}

/// 删一个合集（卡片上的垃圾桶）：先确认在 compilations.json 中登记，释放锁后再移到回收站，最后写回
#[tauri::command(async)]
pub fn delete_compilation(path: PathBuf) -> Result<(), String> {
    crate::pathutil::reject_unc(&path)?;
    {
        let _g = MADE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let all: Vec<Made> = read_json_strict("compilations.json").map(sanitize_made)?;
        if !all.iter().any(|m| crate::pathutil::same_path(&m.file, &path)) {
            return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path.to_string_lossy() })));
        }
    }
    if path.is_file()
        && let Ok(clean) = crate::pathutil::normalize_existing(&path)
        && clean.is_file()
        && let Err(e) = crate::history::recycle(std::slice::from_ref(&clean))
        && clean.exists()
    {
        return Err(e);
    }
    let _g = MADE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Vec<Made> = read_json_strict("compilations.json").map(sanitize_made)?;
    all.retain(|m| !crate::pathutil::same_path(&m.file, &path));
    write_json("compilations.json", &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(start: f32) -> Piece {
        Piece {
            spans: vec![(start, start + 10.0)],
            kind: "kill".into(),
            victims: vec![],
            multi_kill: 0,
            low_hp: false,
            teamwork: false,
            aegis_steal: false,
            file: None,
        }
    }

    #[test]
    fn piece_back_to_clip() {
        let mut p = piece(100.0);
        p.spans.push((120.0, 125.0));
        p.kind = "assist".into();
        let c = p.clip(3);
        assert_eq!((c.start(), c.end(), c.duration()), (100.0, 125.0, 15.0));
        assert_eq!(c.kind, clips::Kind::Assist);
        assert_eq!(c.player, 3);
        assert!(p.same(100.02) && !p.same(101.0));
    }

    #[test]
    fn part_names_differ_by_match_player_and_start() {
        let g = Group {
            match_id: 9,
            player: 2,
            hero: "sven".into(),
            player_name: String::new(),
            game_mode: None,
            lobby_type: None,
            league: None,
            start_time: None,
            clips: vec![],
        };
        assert_eq!(g.part_name(&piece(723.46)), "9_2_7235");
        assert_eq!(g.part_name(&piece(-12.0)), "9_2_-120");
    }

    /// 2026-12-12 前做的合集只记了比赛、玩家、英雄：照样读得出来，模式和片段是空的
    #[test]
    fn made_before_clips_were_kept_still_loads() {
        let old = r#"[{"time":1,"name":"高光合集","file":"C:\\v\\a.mp4","clips":3,
            "matches":[{"match_id":9,"player":2,"hero":"sven","player_name":"x"}]}]"#;
        let all: Vec<Made> = serde_json::from_str(old).unwrap();
        let m = &all[0].matches[0];
        assert_eq!((m.match_id, m.player, m.game_mode, m.clips.len()), (9, 2, None, 0));
    }

    /// 记进做好的合集：只留进了合集的片段，片段文件的路径不留（合成后就删了）
    #[test]
    fn made_match_keeps_used_pieces_without_files() {
        let mut g = Group {
            match_id: 9,
            player: 2,
            hero: "sven".into(),
            player_name: "x".into(),
            game_mode: Some(22),
            lobby_type: Some(7),
            league: None,
            start_time: None,
            clips: vec![piece(100.0), piece(200.0)],
        };
        g.clips[1].file = Some(PathBuf::from("part.mp4"));
        let m = MadeMatch::new(&g, &[&g.clips[1]]);
        assert_eq!((m.game_mode, m.lobby_type, m.clips.len()), (Some(22), Some(7), 1));
        assert_eq!(m.clips[0].start(), 200.0);
        assert!(m.clips[0].file.is_none());
    }

    #[test]
    fn empty_spans_piece_never_panics_and_control_chars_stripped() {
        let empty = Piece { spans: vec![], ..piece(0.0) };
        assert_eq!((empty.start(), empty.end(), empty.duration()), (0.0, 0.0, 0.0));
        let sanitized = sanitize_draft(Draft {
            name: "x".into(),
            groups: vec![Group {
                match_id: 1,
                player: 0,
                hero: "axe".into(),
                player_name: String::new(),
                game_mode: None,
                lobby_type: None,
                league: None,
                start_time: None,
                clips: vec![empty],
            }],
        });
        assert!(sanitized.groups.is_empty());
        let dir = std::env::temp_dir();
        let name = file_name(&dir, "bad\x01\x1Fname", clips::Lang::En);
        assert!(!name.chars().any(char::is_control));
    }
}
