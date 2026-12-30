//! 录制记录：每次录制（录完、停下或出错）记一笔，存在 `%APPDATA%\dota2-highlight-recorder\history.json`。
//! 只存元数据（比赛、玩家、片段、文件路径、结果），不存视频。界面上按比赛汇总显示（"已录视频"）。
//!
//! 同一个片段按文件名认：文件名由比赛、玩家、起止时间决定，重录会覆盖同名文件，所以只看最新录成的那次。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 读改写 history.json 时加锁，免得录完写入和界面删除撞在一起
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone)]
pub struct Run {
    /// 开始时间（Unix 秒）
    pub time: u64,
    pub match_id: u64,
    /// 游戏模式（DOTA_GameMode，22 = 全英雄选择，23 = 加速模式）。2026-11-16 起才记，之前的记录没有
    #[serde(default)]
    pub game_mode: Option<i32>,
    /// 比赛类型（天梯 7 / 普通匹配 0……，`replay::Replay::lobby_type`）。2026-12-07 起才记
    #[serde(default)]
    pub lobby_type: Option<u32>,
    /// 联赛（职业比赛）。2026-12-08 起才记；路人局为 None
    #[serde(default)]
    pub league: Option<replay::League>,
    pub player: usize,
    /// 英雄内部名（不带前缀）
    pub hero: String,
    pub player_name: String,
    /// 这名玩家的终场战绩（击杀、死亡、助攻），和片头上的一样，集锦封面用。2026-12-10 起才记
    #[serde(default)]
    pub kda: Option<[u32; 3]>,
    /// 录的是不是"我"（`account::me`）。已录视频页 2026-11-15 起不再显示，照样记着
    pub is_me: bool,
    /// 这次选了要录的片段
    pub clips: Vec<RunClip>,
    /// 合集文件；没拼合集为 None
    pub compilation: Option<PathBuf>,
    /// 合集是哪种集锦（`clips::Collection::key`）；2026-11-16 之前的记录没有，界面叫"合集"
    #[serde(default)]
    pub compilation_kind: Option<String>,
    /// 这次做成的成品（2026-11-18 起：「推荐」的集锦和单个时刻、「自定义集锦」）。之前的记录只有 `compilation`
    #[serde(default)]
    pub products: Vec<RunProduct>,
    /// 停下的原因（文字）；录完或出错为 None
    pub cancelled: Option<String>,
    pub error: Option<String>,
    pub elapsed_secs: f32,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct RunClip {
    /// 这次计划里的序号
    pub index: usize,
    /// 文件名（不含扩展名），同一片段的标识
    pub file_name: String,
    pub start: f32,
    pub end: f32,
    pub victims: Vec<String>,
    pub multi_kill: u32,
    /// 片段类别和特别场景（`clips::Kind::key`，残血反杀、抢盾）。2026-11-16 之前的记录没有，当成击杀片段
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub low_hp: bool,
    #[serde(default)]
    pub teamwork: bool,
    #[serde(default)]
    pub aegis_steal: bool,
    /// 录成的文件；没录完为 None
    pub path: Option<PathBuf>,
}

/// 一个成品
#[derive(Serialize, Deserialize, Clone)]
pub struct RunProduct {
    /// `clips::ProductKind::key`，「自定义」拼的是 "custom"
    pub kind: String,
    pub file: PathBuf,
    /// 用到的片段（`RunClip::file_name`）
    pub clips: Vec<String>,
    /// 只有一段的高光时刻的起止（游戏时钟）；集锦和多段的为 None
    pub start: Option<f32>,
    pub end: Option<f32>,
}

impl Run {
    /// 这次录成了视频（单段、集锦或成品）。都没有的不记进已录视频
    pub fn has_videos(&self) -> bool {
        self.clips.iter().any(|c| c.path.is_some()) || self.compilation.is_some() || !self.products.is_empty()
    }
}

fn path() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|d| PathBuf::from(d).join(r"dota2-highlight-recorder\history.json"))
}

fn load_from(p: &Path) -> Result<Vec<Run>, String> {
    match std::fs::read_to_string(p) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| crate::uierr::detail("err.saveHistory", format!("{}: {e}", p.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(crate::uierr::detail("err.saveHistory", format!("{}: {e}", p.display()))),
    }
}

fn load_strict() -> Result<Vec<Run>, String> {
    let p = path().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    load_from(&p)
}

fn load() -> Vec<Run> {
    load_strict().unwrap_or_default()
}

fn store_to(p: &Path, runs: &[Run]) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::uierr::detail("err.saveHistory", e))?;
    }
    let text = serde_json::to_string_pretty(runs).map_err(|e| crate::uierr::detail("err.saveHistory", e))?;
    // 先写临时文件再改名，写到一半退出也不会把整个记录弄坏
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| crate::uierr::detail("err.saveHistory", format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, p).map_err(|e| crate::uierr::detail("err.saveHistory", format!("{}: {e}", p.display())))
}

fn store(runs: &[Run]) -> Result<(), String> {
    let p = path().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    store_to(&p, runs)
}

/// 记一笔（录制线程结束时调用）
pub fn add(run: Run) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 写回前严格读盘：瞬时读取失败或文件损坏时拒绝覆盖，避免把整份历史清空
    let mut runs = load_strict()?;
    runs.push(run);
    store(&runs)
}

/// 一个文件的状态：在不在
#[derive(Serialize)]
pub struct FileRecord {
    path: PathBuf,
    exists: bool,
}

impl FileRecord {
    fn new(path: &Path) -> Self {
        FileRecord { path: path.to_owned(), exists: path.is_file() }
    }
}

#[derive(Serialize)]
pub struct ClipRecord {
    file_name: String,
    /// 最近一次录制计划里的序号（规则改过的话，比赛页上的序号可能不同）
    index: usize,
    start: f32,
    end: f32,
    victims: Vec<String>,
    multi_kill: u32,
    kind: Option<String>,
    low_hp: bool,
    teamwork: bool,
    aegis_steal: bool,
    /// 最近一次录成的文件；从没录成为 None（"未录完"）
    file: Option<FileRecord>,
    /// 录成 `file` 的那次录制的时间（高光视频页按它排，2026-11-25 起）
    time: u64,
    /// 拼进了还在的集锦或成品里（2026-11-18 起拼完就删单段，`file` 为 None 也不算没录完）
    in_product: bool,
}

#[derive(Serialize)]
pub struct PlayerRecord {
    player: usize,
    hero: String,
    player_name: String,
    /// 终场战绩（击杀、死亡、助攻），集锦封面上写（2026-12-10）。记录里没有（之前录的）就读本地录像的计分板，
    /// 录像也没了为 None
    kda: Option<[u32; 3]>,
    /// 按开始时间排序
    clips: Vec<ClipRecord>,
    /// 拼过的集锦，最近拼的在前。不同种类文件名不同，各留一个；同一种重拼覆盖同一个文件
    compilations: Vec<CompilationRecord>,
}

/// 一个集锦或成品
#[derive(Serialize)]
pub struct CompilationRecord {
    /// 成品是 `clips::ProductKind::key` 或 "custom"；2026-11-18 之前拼的集锦是 `clips::Collection::key`；
    /// 2026-11-16 之前拼的没有，界面叫"合集"
    kind: Option<String>,
    file: FileRecord,
    /// 用了几段；以前的合集不知道，为 0
    clips: usize,
    /// 只有一段的高光时刻的起止；集锦和多段的为 None
    start: Option<f32>,
    end: Option<f32>,
    /// 做出这个文件的那次录制的时间（高光视频页按它排，2026-11-25 起）
    time: u64,
    /// 视频时长（秒），从文件里读；文件不在或读不出为 None
    secs: Option<f64>,
}

impl CompilationRecord {
    fn new(kind: Option<String>, path: &Path, clips: usize, start: Option<f32>, end: Option<f32>, time: u64) -> Self {
        let file = FileRecord::new(path);
        let secs = file.exists.then(|| media::mp4_duration(path).ok()).flatten();
        CompilationRecord { kind, file, clips, start, end, time, secs }
    }
}

#[derive(Serialize)]
pub struct RunSummary {
    time: u64,
    player: usize,
    hero: String,
    /// 这次选的片段序号、录成的序号
    selected: Vec<usize>,
    completed: Vec<usize>,
    cancelled: Option<String>,
    error: Option<String>,
    elapsed_secs: f32,
}

#[derive(Serialize)]
pub struct MatchRecord {
    match_id: u64,
    /// 游戏模式；记录里没有（2026-11-16 之前录的）就读本地录像，录像也没了为 None
    game_mode: Option<i32>,
    /// 比赛类型（天梯 7 / 普通匹配 0……）；记录里没有（2026-12-07 之前录的）的全英雄选择读本地录像，读不到为 None
    lobby_type: Option<u32>,
    /// 联赛（职业比赛）；记录里没有的（2026-12-08 之前录的、路人局）读本地录像的文件信息，录像不在为 None
    league: Option<replay::League>,
    /// 录像还在本地（已录视频里没了的标「录像已删除」，2026-11-20 起）
    replay: bool,
    /// 最近一次录制的时间
    last_time: u64,
    players: Vec<PlayerRecord>,
    /// 最近的在前
    runs: Vec<RunSummary>,
}

/// 按比赛汇总的录制记录，最近录过的比赛在前。旧记录可能要读录像（比赛类型），放到后台线程跑
#[tauri::command(async)]
pub fn recorded_matches() -> Vec<MatchRecord> {
    // 一个视频都没录成的旧记录（2026-11-20 前也记）跳过
    let runs: Vec<Run> = {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load().into_iter().filter(Run::has_videos).collect()
    };
    let mut by_match: Vec<(u64, Vec<&Run>)> = Vec::new();
    for r in &runs {
        match by_match.iter_mut().find(|(id, _)| *id == r.match_id) {
            Some((_, list)) => list.push(r),
            None => by_match.push((r.match_id, vec![r])),
        }
    }
    let mut out: Vec<MatchRecord> = by_match.into_iter().map(|(match_id, list)| summarize(match_id, &list)).collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.last_time));
    out
}

/// `runs` 是同一场比赛的记录，按时间从早到晚
fn summarize(match_id: u64, runs: &[&Run]) -> MatchRecord {
    let mut players: Vec<PlayerRecord> = Vec::new();
    for run in runs {
        let p = match players.iter().position(|p| p.player == run.player) {
            Some(i) => &mut players[i],
            None => {
                players.push(PlayerRecord {
                    player: run.player,
                    hero: run.hero.clone(),
                    player_name: run.player_name.clone(),
                    kda: None,
                    clips: Vec::new(),
                    compilations: Vec::new(),
                });
                players.last_mut().unwrap()
            }
        };
        if run.kda.is_some() {
            p.kda = run.kda;
        }
        // 后录的覆盖先录的：序号用最新的，文件只在这次录成时更新
        for c in &run.clips {
            let file = c.path.as_deref().map(FileRecord::new);
            match p.clips.iter_mut().find(|r| r.file_name == c.file_name) {
                Some(r) => {
                    r.index = c.index;
                    if file.is_some() {
                        r.file = file;
                        r.time = run.time;
                    }
                }
                None => p.clips.push(ClipRecord {
                    file_name: c.file_name.clone(),
                    index: c.index,
                    start: c.start,
                    end: c.end,
                    victims: c.victims.clone(),
                    multi_kill: c.multi_kill,
                    kind: c.kind.clone(),
                    low_hp: c.low_hp,
                    teamwork: c.teamwork,
                    aegis_steal: c.aegis_steal,
                    file,
                    time: run.time,
                    in_product: false,
                }),
            }
        }
        // 同一个文件重拼过：去掉旧的那条，新的放最前面
        let mut add = |c: CompilationRecord| {
            p.compilations.retain(|r| r.file.path != c.file.path);
            p.compilations.insert(0, c);
        };
        if let Some(c) = &run.compilation {
            add(CompilationRecord::new(run.compilation_kind.clone(), c, 0, None, None, run.time));
        }
        for x in run.products.iter().rev() {
            add(CompilationRecord::new(Some(x.kind.clone()), &x.file, x.clips.len(), x.start, x.end, run.time));
        }
    }
    let inside = in_products(runs);
    for p in &mut players {
        if p.kda.is_none() {
            p.kda = crate::matches::final_kda(match_id, p.player);
        }
        p.clips.sort_by(|a, b| a.start.total_cmp(&b.start));
        for c in &mut p.clips {
            c.in_product = inside.contains(&(p.player, c.file_name.clone()));
            // 单段文件拼进成品后就删了（2026-11-18 起）：以前停下时留着的单段，重新录拼完后文件没了，
            // 那条旧记录还指着它，会显示成「文件不在了」（2026-11-20）。拼在还在的成品里的，就当没有单段文件
            if c.in_product && c.file.as_ref().is_some_and(|f| !f.exists) {
                c.file = None;
            }
        }
    }
    // 按第一次录的先后（不再把"我"排前面：已录视频页不分你我，2026-11-15 用户定）
    let dem = game::launch::replays_dir().ok().map(|d| d.join(format!("{match_id}.dem")));
    let replay = dem.as_deref().is_some_and(Path::is_file);
    let game_mode = runs.iter().rev().find_map(|r| r.game_mode).or_else(|| {
        let dem = dem.as_deref().filter(|_| replay)?;
        replay::peek(dem).ok().map(|s| s.game_mode)
    });
    let lobby_type = runs.iter().rev().find_map(|r| r.lobby_type).or_else(|| {
        (replay && game_mode == Some(crate::matches::GAME_MODE_ALL_PICK))
            .then(|| crate::matches::lobby_type(match_id))
            .flatten()
    });
    // 只读文件信息，很快；路人局每次都会读一下（记录里 None 分不清是路人局还是旧记录）
    let league = runs.iter().rev().find_map(|r| r.league.clone()).or_else(|| {
        let dem = dem.as_deref().filter(|_| replay)?;
        replay::peek(dem).ok()?.league
    });
    MatchRecord {
        match_id,
        game_mode,
        lobby_type,
        league,
        replay,
        last_time: runs.iter().map(|r| r.time).max().unwrap_or(0),
        players,
        runs: runs
            .iter()
            .rev()
            .map(|r| RunSummary {
                time: r.time,
                player: r.player,
                hero: r.hero.clone(),
                selected: r.clips.iter().map(|c| c.index).collect(),
                completed: r.clips.iter().filter(|c| c.path.is_some()).map(|c| c.index).collect(),
                cancelled: r.cancelled.clone(),
                error: r.error.clone(),
                elapsed_secs: r.elapsed_secs,
            })
            .collect(),
    }
}

/// 拼进了还在的集锦或成品里的片段（`(player, RunClip::file_name)`）。按玩家区分避免同英雄模式串扰
fn in_products(runs: &[&Run]) -> std::collections::HashSet<(usize, String)> {
    let mut out = std::collections::HashSet::new();
    for run in runs {
        if run.compilation.as_deref().is_some_and(Path::is_file) {
            out.extend(run.clips.iter().filter(|c| c.path.is_some()).map(|c| (run.player, c.file_name.clone())));
        }
        for x in run.products.iter().filter(|x| x.file.is_file()) {
            out.extend(x.clips.iter().map(|name| (run.player, name.clone())));
        }
    }
    out
}

/// 历史记录里登记过的所有视频路径（供 `pathutil::is_tracked_video` 核验访问边界）
pub fn tracked_files() -> Vec<PathBuf> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for r in load() {
        if let Some(c) = r.compilation {
            out.push(c);
        }
        out.extend(r.products.into_iter().map(|p| p.file));
        out.extend(r.clips.into_iter().filter_map(|c| c.path));
    }
    out
}

/// 这场比赛这名玩家「推荐」做出来、文件还在的所有成品（`kind` -> 文件路径），每种取最近做的那个。
/// 一次读盘供比赛页所有成品共用，避免按成品数重复读 `history.json`
pub fn product_files(match_id: u64, player: usize) -> std::collections::HashMap<String, PathBuf> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = std::collections::HashMap::new();
    for r in load().into_iter().rev().filter(|r| r.match_id == match_id && r.player == player) {
        for x in r.products {
            if !out.contains_key(&x.kind) && x.file.is_file() {
                out.insert(x.kind, x.file);
            }
        }
    }
    out
}

/// 输出目录里还没被占用的自定义集锦名（不含扩展名）：`base`，有了就 `base_2`、`base_3`……（2026-11-22 起；
/// 原来同一场同一个英雄的自定义集锦都同名，后录的覆盖先录的，两条记录指着同一个文件）
pub fn free_custom_name(out_dir: &Path, base: &str) -> String {
    let taken = |name: &str| out_dir.join(format!("{name}.mp4")).exists();
    if !taken(base) {
        return base.to_owned();
    }
    (2..).map(|k| format!("{base}_{k}")).find(|name| !taken(name)).expect("总有空号")
}

/// 删一个视频（已录视频卡片上的垃圾桶，2026-11-19 起）：文件移到回收站，记录里去掉它。
/// - 成品或集锦：去掉这个成品。拼进它的单段（文件拼完已经删了）只在别的成品里没有时也去掉，
///   不然它们没文件、又不在成品里，会显示成「还有 N 个片段没录」；
/// - 单段：去掉这一段，当它没录过（不算没录完）；
/// - 一次录制什么都不剩了，这次的记录也去掉。
fn run_has_path(r: &Run, path: &Path) -> bool {
    r.compilation.as_deref().is_some_and(|p| crate::pathutil::same_path(p, path))
        || r.products.iter().any(|x| crate::pathutil::same_path(&x.file, path))
        || r.clips.iter().any(|c| c.path.as_deref().is_some_and(|p| crate::pathutil::same_path(p, path)))
}

fn remove_video_record(runs: &mut Vec<Run>, match_id: u64, player: usize, path: &Path) {
    let mine = |r: &Run| r.match_id == match_id && r.player == player;
    let mut orphaned = std::collections::HashSet::new();
    for r in runs.iter_mut().filter(|r| mine(r)) {
        if r.compilation.as_deref().is_some_and(|p| crate::pathutil::same_path(p, path)) {
            r.compilation = None;
            r.compilation_kind = None;
        }
        r.products.retain(|x| {
            let hit = crate::pathutil::same_path(&x.file, path);
            if hit {
                orphaned.extend(x.clips.iter().cloned());
            }
            !hit
        });
        r.clips.retain(|c| !c.path.as_deref().is_some_and(|p| crate::pathutil::same_path(p, path)));
    }
    let still: std::collections::HashSet<String> =
        runs.iter().filter(|r| mine(r)).flat_map(|r| r.products.iter().flat_map(|x| x.clips.iter().cloned())).collect();
    for r in runs.iter_mut().filter(|r| mine(r)) {
        // 文件已经不在的单段（以前停下时留的，后来拼进这个成品就删了）也算没文件
        r.clips.retain(|c| c.path.as_deref().is_some_and(Path::is_file) || !orphaned.contains(&c.file_name) || still.contains(&c.file_name));
    }
    runs.retain(|r| !(mine(r) && r.clips.is_empty() && r.products.is_empty() && r.compilation.is_none()));
}

/// 删一个视频（已录视频卡片上的垃圾桶，2026-11-19 起）：先核对属于该比赛该玩家的记录再移入回收站，最后去掉记录。
/// 兼容磁盘文件已经不在的失效记录（只清记录）
#[cfg(test)]
fn delete_video_at(history_path: &Path, match_id: u64, player: usize, path: PathBuf) -> Result<(), String> {
    crate::pathutil::reject_unc(&path)?;
    let mut runs = load_from(history_path)?;
    if !runs.iter().any(|r| r.match_id == match_id && r.player == player && run_has_path(r, &path)) {
        return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path.to_string_lossy() })));
    }
    if path.is_file() {
        let clean = crate::pathutil::normalize_existing(&path)?;
        recycle(std::slice::from_ref(&clean))?;
    }
    remove_video_record(&mut runs, match_id, player, &path);
    store_to(history_path, &runs)
}

#[tauri::command(async)]
pub fn delete_video(match_id: u64, player: usize, path: PathBuf) -> Result<(), String> {
    crate::pathutil::reject_unc(&path)?;
    let history_path = self::path().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    // 第一段持锁：确认路径确实登记在目标 (match_id, player) 记录里，禁止移入回收站任意文件
    {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let runs = load_from(&history_path)?;
        if !runs.iter().any(|r| r.match_id == match_id && r.player == player && run_has_path(r, &path)) {
            return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path.to_string_lossy() })));
        }
    }
    // 释放锁后再调用可能较慢的 SHFileOperationW（双击并发删同一条时，若文件在调用途中已被另一请求移走则忽略）
    if path.is_file()
        && let Ok(clean) = crate::pathutil::normalize_existing(&path)
        && clean.is_file()
        && let Err(e) = recycle(std::slice::from_ref(&clean))
        && clean.exists()
    {
        return Err(e);
    }
    // 第二段持锁：从记录里移除并写盘
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut runs = load_from(&history_path)?;
    remove_video_record(&mut runs, match_id, player, &path);
    store_to(&history_path, &runs)
}

/// 把文件移到回收站（不是永久删除）
pub(crate) fn recycle(files: &[PathBuf]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    use windows::core::PCWSTR;

    if files.is_empty() {
        return Ok(());
    }
    // pFrom 是一串以 \0 分隔、以两个 \0 结尾的完整路径（剥离 \\?\ 逐字前缀，防止 SHFileOperationW 返回 0x7C）
    let mut from: Vec<u16> = Vec::new();
    for f in files {
        let abs = std::path::absolute(f).map_err(|e| e.to_string())?;
        let clean = crate::pathutil::strip_verbatim(&abs);
        from.extend(clean.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(crate::uierr::with("err.recycle", serde_json::json!({ "code": code })));
    }
    Ok(())
}

/// 缩略图缓存目录：`%LOCALAPPDATA%\dota2-highlight-recorder\thumbs`
fn thumbs_dir() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA").ok().map(|d| PathBuf::from(d).join(r"dota2-highlight-recorder\thumbs"))
}

/// 缩略图缓存上限（按修改时间保留最新 300 张，超出则清理最旧）
const MAX_THUMBS: usize = 300;

fn prune_thumbs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().is_none_or(|x| !x.eq_ignore_ascii_case("jpg")) {
                return None;
            }
            let m = e.metadata().ok()?.modified().ok()?;
            Some((m, p))
        })
        .collect();
    if items.len() <= MAX_THUMBS {
        return;
    }
    items.sort_by_key(|(m, _)| std::cmp::Reverse(*m));
    for (_, old) in items.into_iter().skip(MAX_THUMBS) {
        let _ = std::fs::remove_file(old);
    }
}

/// 视频的缩略图（"已录视频"页用）：从第 4 秒（`at` 给了就从第 `at` 秒；短视频取一半处）取一帧，400 像素宽。
/// 合集取第 7 秒（片头标题卡和第一场的换场标签都过了），压暗了当封面底图（2026-12-10）。按路径、大小、修改时间、取第几秒缓存，视频重录了就重新取。返回 `data:image/jpeg;base64,…`，页面直接当图片地址用
#[tauri::command]
pub async fn video_thumb(path: String, at: Option<f32>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use std::hash::{Hash, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

        let video = crate::pathutil::normalize_existing(Path::new(&path))?;
        if !video.is_file() || !video.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
            return Err(crate::uierr::with("err.notMp4", serde_json::json!({ "path": path })));
        }
        if !crate::pathutil::is_tracked_video(&video) {
            return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path })));
        }
        let meta = std::fs::metadata(&video).map_err(|_| crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path })))?;
        let raw_at = at.filter(|v| v.is_finite()).map(|v| v.max(0.0));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&video, meta.len(), meta.modified().ok(), raw_at.map(f32::to_bits)).hash(&mut h);
        let hash = h.finish();
        let dir = thumbs_dir().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let jpg = dir.join(format!("{hash:016x}.jpg"));
        if !jpg.is_file() {
            let settings = crate::settings::current();
            let given = settings.ffmpeg.trim();
            let ff = media::ffmpeg::Ffmpeg::locate((!given.is_empty()).then(|| Path::new(given))).map_err(|e| format!("{e:#}"))?;
            let secs = media::mp4_duration(&video).unwrap_or(8.0) as f32;
            let seek = raw_at.unwrap_or(4.0).clamp(0.0, (secs / 2.0).max(0.0));
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp = dir.join(format!("{hash:016x}.{}.{seq}.tmp.jpg", std::process::id()));
            let thumb_res = ff.thumbnail(&video, seek, 400, &tmp).map_err(|e| format!("{e:#}"));
            if let Err(e) = thumb_res {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            if std::fs::rename(&tmp, &jpg).is_err() {
                // 并发线程刚写完目标文件时删掉自己的临时文件，直接读目标文件
                let _ = std::fs::remove_file(&tmp);
            } else {
                prune_thumbs(&dir);
            }
        }
        let bytes = std::fs::read(&jpg).map_err(|e| e.to_string())?;
        Ok(format!("data:image/jpeg;base64,{}", base64(&bytes)))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 标准 base64（缩略图几十 KB，不值得为它加一个依赖）
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 用系统默认的程序打开已录视频（播放器窗口里的「用系统播放器打开」）：
/// 仅允许打开位于输出目录或已记录在历史/合集中的本地 `.mp4` 文件，并通过 ShellExecuteW 防止任意可执行文件启动
#[tauri::command(async)]
pub fn open_file(path: String) -> Result<(), String> {
    let clean = crate::pathutil::normalize_existing(Path::new(&path))?;
    if !clean.is_file() {
        return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path })));
    }
    if !clean.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
        return Err(crate::uierr::with("err.notMp4", serde_json::json!({ "path": path })));
    }
    if !crate::pathutil::is_tracked_video(&clean) {
        return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path })));
    }
    crate::pathutil::shell_open(&clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, path: Option<&str>) -> RunClip {
        RunClip {
            index: 1,
            file_name: name.into(),
            start: 0.0,
            end: 5.0,
            victims: vec![],
            multi_kill: 0,
            kind: Some("kill".into()),
            low_hp: false,
            teamwork: false,
            aegis_steal: false,
            path: path.map(PathBuf::from),
        }
    }

    fn run(player: usize, clips: Vec<RunClip>, products: Vec<RunProduct>) -> Run {
        Run {
            time: 1,
            match_id: 7,
            game_mode: None,
            lobby_type: None,
            league: None,
            player,
            hero: "slark".into(),
            player_name: String::new(),
            kda: None,
            is_me: false,
            clips,
            compilation: None,
            compilation_kind: None,
            products,
            cancelled: None,
            error: None,
            elapsed_secs: 1.0,
        }
    }

    fn product(file: &str, clips: &[&str]) -> RunProduct {
        RunProduct { kind: "kills".into(), file: file.into(), clips: clips.iter().map(|c| c.to_string()).collect(), start: None, end: None }
    }

    #[test]
    fn delete_one_video_keeps_the_rest() {
        // 直接指定临时文件路径，不改全局环境变量（并行跑单测不会互相干扰）；文件都不存在，不会去动回收站
        let dir = std::env::temp_dir().join(format!("d2hr-history-test-{}", std::process::id()));
        let p = dir.join("history.json");
        store_to(
            &p,
            &[
                // 两个成品共用 b；c 只在要删的成品里；d 是没录成的
                run(0, vec![clip("a", None), clip("b", None), clip("c", None), clip("d", None)], vec![product("kills.mp4", &["a", "b", "c"]), product("triple.mp4", &["b"])]),
                run(0, vec![clip("e", Some("e.mp4"))], vec![]),
                run(1, vec![clip("a", None)], vec![product("other.mp4", &["a"])]),
            ],
        )
        .unwrap();

        delete_video_at(&p, 7, 0, "kills.mp4".into()).unwrap();
        let runs = load_from(&p).unwrap();
        let names = |r: &Run| r.clips.iter().map(|c| c.file_name.clone()).collect::<Vec<_>>();
        // a、c 跟着成品去掉；b 还在 triple 里；d 没录成，留着让用户接着录
        assert_eq!(names(&runs[0]), ["b", "d"]);
        assert_eq!(runs[0].products.len(), 1);
        // 别的玩家不受影响
        assert_eq!(names(&runs[2]), ["a"]);

        // 删单段：这次录制什么都不剩了，整条记录也去掉
        delete_video_at(&p, 7, 0, "e.mp4".into()).unwrap();
        let runs = load_from(&p).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|r| r.clips.iter().all(|c| c.file_name != "e")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_history_is_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("d2hr-history-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("history.json");
        std::fs::write(&p, "{ broken json").unwrap();
        assert!(delete_video_at(&p, 7, 0, "kills.mp4".into()).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ broken json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_compilations_get_numbers() {
        let dir = std::env::temp_dir().join(format!("d2hr-custom-name-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = "1_斯温_自定义集锦";
        assert_eq!(free_custom_name(&dir, base), base);
        std::fs::write(dir.join(format!("{base}.mp4")), b"").unwrap();
        assert_eq!(free_custom_name(&dir, base), format!("{base}_2"));
        std::fs::write(dir.join(format!("{base}_2.mp4")), b"").unwrap();
        std::fs::write(dir.join(format!("{base}_4.mp4")), b"").unwrap();
        assert_eq!(free_custom_name(&dir, base), format!("{base}_3"));
        // 删掉的号空出来，下次用它
        std::fs::remove_file(dir.join(format!("{base}.mp4"))).unwrap();
        assert_eq!(free_custom_name(&dir, base), base);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_video_rejects_untracked_and_unc_paths() {
        let dir = std::env::temp_dir().join(format!("d2hr-history-untracked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("history.json");
        let innocent = dir.join("innocent.txt");
        std::fs::write(&innocent, b"keep me").unwrap();
        store_to(&p, &[run(0, vec![clip("a", Some("tracked.mp4"))], vec![])]).unwrap();

        // 未登记的文件必须被拒绝，且磁盘文件完好无损
        assert!(delete_video_at(&p, 7, 0, innocent.clone()).is_err());
        assert!(innocent.is_file());
        // UNC 路径必须被拒绝
        assert!(delete_video_at(&p, 7, 0, PathBuf::from(r"\\evil\share\a.mp4")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
