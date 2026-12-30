//! 本地录像列表、按比赛 ID 下载、比赛详情、录制计划。解析结果缓存在内存里，改规则参数重算计划时不用重新解析。
//!
//! 下载时发 `download-progress` 事件（`DownloadProgress`）给界面，可以取消（`cancel_download`）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter};

use clips::{Anchor, Params};
use replay::Replay;
use serde::{Deserialize, Serialize};

/// 解析过的录像，按比赛 ID。最多留几场，免得一直涨
static PARSED: Mutex<Vec<(u64, Arc<Replay>)>> = Mutex::new(Vec::new());
const KEEP: usize = 4;

/// 匹配的全英雄选择（DOTA_GameMode 22）：天梯和普通匹配都是它，要看比赛类型才分得开
pub const GAME_MODE_ALL_PICK: i32 = 22;

fn hero(name: &str) -> String {
    name.trim_start_matches("npc_dota_hero_").to_string()
}

fn replays_dir() -> Result<PathBuf, String> {
    game::launch::replays_dir().map_err(|e| crate::uierr::detail("err.noReplaysDir", format!("{e:#}")))
}

#[derive(Serialize)]
pub struct ReplayRow {
    match_id: u64,
    size: u64,
    /// 下载时间（Unix 秒）
    modified: u64,
    /// 比赛开始时间（Unix 秒，录像里的结束时间减去录像时长，差不多是进游戏的时间）；读不了时为 null
    start_time: Option<u64>,
    /// 比赛时长（秒）：开始到结束的游戏时间（`FinalState::duration`），读不到时用录像时长（多了选人和赛后）；都读不了为 null
    duration: Option<f32>,
    /// 游戏模式（DOTA_GameMode，22 = 全英雄选择，23 = 加速模式）；读不了时为 null
    game_mode: Option<i32>,
    /// 比赛类型（天梯 7 / 普通匹配 0……）：全英雄选择和我在的场次才读（跳到录像最后，和计分板一起），读不到为 null
    lobby_type: Option<u32>,
    /// 联赛（职业比赛，录像文件信息里的联赛 ID 和两队简称，2026-12-08 起）；路人局为 null
    league: Option<replay::League>,
    /// 职业比赛两队的全名（`league` 里是简称），鼠标移到队名上显示；路人局或读不到为 null
    team_names: Option<[String; 2]>,
    /// 天辉、夜魇的人头比分（和游戏里顶上的一样，`FinalState::team_kills`）；读不到为 null。
    /// 我不在场的比赛代替「未参与本场」显示（2026-12-08 用户提的）
    team_kills: Option<[u32; 2]>,
    /// 天辉赢了为 true、夜魇赢了为 false，录像里没写为 null
    radiant_won: Option<bool>,
    /// 两队的英雄（天辉, 夜魇；内部名去掉前缀，按玩家序号），录像文件信息里就有、不用多读。
    /// 我不在这场时卡片大图放两队阵容（2026-12-08 用户定），我在这场或读不到为 null；没选英雄的玩家不算
    lineup: Option<[Vec<String>; 2]>,
    /// 我（`account::me`，默认是 Steam 当前账号）在这场玩的英雄，不在这场为 null
    my_hero: Option<String>,
    my_won: Option<bool>,
    /// 我在这场的终场击杀 / 死亡 / 助攻；不在这场或读不到计分板时为 null
    my_score: Option<replay::FinalScore>,
    /// 我在赛后评选里拿了什么："mvp" / "honorable"（荣誉提名）；都没有或读不到为 null
    my_award: Option<&'static str>,
    error: Option<String>,
}

/// 内存缓存上限（防长期运行无界增长）
const CACHE_CAP: usize = 256;

/// 终场计分板和比赛类型按（比赛 ID, 录像修改时间）缓存：一场约 0.1 秒，首页每次刷新不用重读
static SCORES: Mutex<Vec<((u64, u64), replay::FinalState)>> = Mutex::new(Vec::new());
/// 终场计分板读不到、日志里已经记过的录像（比赛 ID, 录像修改时间）。
static UNREADABLE: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

fn final_state(path: &std::path::Path, match_id: u64, modified: u64) -> Option<replay::FinalState> {
    let key = (match_id, modified);
    if let Some((_, s)) = SCORES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
        return Some(s.clone());
    }
    let s = match replay::final_state(path) {
        Ok(s) => s,
        Err(e) => {
            // 读不到的不进缓存，下次刷新再试（一场十几毫秒）；日志里同一个文件只记一次
            let mut seen = UNREADABLE.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.contains(&key) {
                seen.retain(|(id, _)| *id != match_id);
                seen.insert(0, key);
                seen.truncate(CACHE_CAP);
                crate::log::app(&format!("录像 {match_id} 读不到终场计分板：{e:#}"));
            }
            return None;
        }
    };
    let mut cache = SCORES.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|((id, _), _)| *id != match_id);
    cache.insert(0, (key, s.clone()));
    cache.truncate(CACHE_CAP);
    Some(s)
}

/// 赛后评选（MVP 在前，再是荣誉提名，按玩家序号），和计分板一样按（比赛 ID, 录像修改时间）缓存：要从头读一遍，一场约 50ms
type Awards = Vec<usize>;
static AWARDS: Mutex<Vec<((u64, u64), Awards)>> = Mutex::new(Vec::new());

fn awards(path: &std::path::Path, match_id: u64, modified: u64) -> Option<Awards> {
    let key = (match_id, modified);
    if let Some((_, a)) = AWARDS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key) {
        return Some(a.clone());
    }
    let a = replay::awards(path).ok()?;
    let mut cache = AWARDS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|((id, _), _)| *id != match_id);
    cache.insert(0, (key, a.clone()));
    cache.truncate(CACHE_CAP);
    Some(a)
}

/// 本地录像结尾读到的计分板、比赛类型、比分和时长，录像不在或读不到为 None；和首页列表共用缓存
fn final_of(match_id: u64) -> Option<replay::FinalState> {
    let path = replays_dir().ok()?.join(format!("{match_id}.dem"));
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    let modified = modified.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    final_state(&path, match_id, modified)
}

/// 本地录像终场计分板上这名玩家的击杀、死亡、助攻（高光视频页上 2026-12-10 之前录的集锦封面用），
/// 录像不在或读不到为 None。和首页列表共用缓存，读过的很快
pub fn final_kda(match_id: u64, player: usize) -> Option<[u32; 3]> {
    let s = final_of(match_id)?.scores.get(player).copied()?;
    Some([s.kills, s.deaths, s.assists])
}

/// 本地录像的比赛类型（天梯 / 普通匹配……），录像不在或读不到为 None
pub fn lobby_type(match_id: u64) -> Option<u32> {
    final_of(match_id)?.lobby_type
}

// 要读每场的计分板，放到后台线程跑，别卡住界面
#[tauri::command(async)]
pub fn list_replays() -> Result<Vec<ReplayRow>, String> {
    let dir = replays_dir()?;
    let me = crate::account::me();
    let files = replay::list(&dir).map_err(|e| format!("{e:#}"))?;
    Ok(files
        .into_iter()
        .map(|f| {
            let modified = f.modified.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let mut row =
                ReplayRow {
                match_id: f.match_id,
                size: f.size,
                modified,
                start_time: None,
                duration: None,
                game_mode: None,
                lobby_type: None,
                league: None,
                team_names: None,
                team_kills: None,
                radiant_won: None,
                lineup: None,
                my_hero: None,
                my_won: None,
                my_score: None,
                my_award: None,
                error: None,
            };
            match replay::peek(&f.path) {
                Ok(s) => {
                    row.duration = Some(s.playback_time);
                    row.game_mode = Some(s.game_mode);
                    row.league = s.league.clone();
                    row.start_time = (s.end_time > 0).then(|| (s.end_time as u64).saturating_sub(s.playback_time as u64));
                    let mine = me.and_then(|id| s.players.iter().find(|p| p.account_id == id));
                    // 计分板每场都读（一场约 0.1 秒，有缓存）：我在的场次要我的战绩，全英雄选择要分天梯和普通匹配（2026-12-07），
                    // 我不在的场次要两队人头比（2026-12-08）。
                    // 不是常规比赛的（活动模式、自定义游戏、不是 10 名玩家）不读计分板和评选，列表里只放文件信息里有的：
                    // 解析库读活动模式的录像会崩，先按模式和人数挡掉，不靠接住崩溃（2026-12-13 用户定，接住只是兜底）
                    let regular = s.regular();
                    let fin = regular.then(|| final_state(&f.path, f.match_id, modified)).flatten();
                    // 时长用比赛的游戏时间：原来是录像时长，多了选人和赛后，职业比赛差得多（2026-12-08，GL 对 ICxI 显示 53 分钟，实际 25 分半）
                    row.duration = fin.as_ref().and_then(|b| b.duration).or(row.duration);
                    row.lobby_type = fin.as_ref().and_then(|b| b.lobby_type);
                    row.radiant_won = matches!(s.winner, 2 | 3).then_some(s.winner == 2);
                    row.team_kills = fin.as_ref().and_then(|b| b.team_kills);
                    row.team_names = fin.as_ref().filter(|_| s.league.is_some()).and_then(|b| b.team_names.clone());
                    let side = |team: i32| -> Vec<String> {
                        s.players.iter().filter(|p| p.team == team && !p.hero.is_empty()).map(|p| hero(&p.hero)).collect()
                    };
                    row.lineup = Some([side(2), side(3)]).filter(|[r, d]| mine.is_none() && !(r.is_empty() && d.is_empty()));
                    if let Some(p) = mine {
                        row.my_hero = Some(hero(&p.hero));
                        row.my_won = matches!(s.winner, 2 | 3).then_some(p.team == s.winner);
                        row.my_score = fin.as_ref().and_then(|b| b.scores.get(p.player_id).copied());
                        let voted = regular.then(|| awards(&f.path, f.match_id, modified)).flatten();
                        row.my_award = voted.and_then(|a| match a.iter().position(|&i| i == p.player_id)? {
                            0 => Some("mvp"),
                            _ => Some("honorable"),
                        });
                    }
                }
                Err(e) => row.error = Some(format!("{e:#}")),
            }
            row
        })
        .collect())
}

/// 正在下载的比赛、取消标记与临时 `.dem.part` 路径，同一场不同时下两次
static DOWNLOADING: Mutex<Vec<(u64, Arc<AtomicBool>, PathBuf)>> = Mutex::new(Vec::new());

struct DownloadGuard {
    match_id: u64,
    cancel: Arc<AtomicBool>,
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        // 即使 async future 被取消，也能及时置取消标记并移除登记，避免永久 Busy
        self.cancel.store(true, Ordering::SeqCst);
        DOWNLOADING.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _, _)| *id != self.match_id);
    }
}

/// 应用退出前取消所有活跃下载，并尽量清理临时 `.dem.part` 文件
pub fn cancel_all_downloads_and_cleanup() {
    let entries: Vec<(Arc<AtomicBool>, PathBuf)> = DOWNLOADING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, c, p)| (c.clone(), p.clone()))
        .collect();
    for (c, _) in &entries {
        c.store(true, Ordering::SeqCst);
    }
    if !entries.is_empty() {
        // 给下载线程一点时间看到取消标记并关闭文件句柄，再尽力删掉残留 .part
        std::thread::sleep(std::time::Duration::from_millis(150));
        for (_, part) in entries {
            let _ = std::fs::remove_file(part);
        }
    }
}

/// 下载进度，发给界面（`download-progress` 事件）
#[derive(Serialize, Clone)]
#[serde(tag = "stage", rename_all = "snake_case")]
enum DownloadProgress {
    /// 向 OpenDota 要录像地址
    FindingUrl { match_id: u64 },
    /// OpenDota 还没有地址，已经请它去取
    WaitingForUrl { match_id: u64, waited_secs: u64, max_secs: u64 },
    /// 下载中（字节，压缩包）；total 为 null 表示服务器没报大小
    Downloading { match_id: u64, done: u64, total: Option<u64> },
    /// 下完了，正在保存
    Saving { match_id: u64 },
}

impl DownloadProgress {
    fn new(match_id: u64, p: replay::download::Progress) -> Self {
        use replay::download::Progress as P;
        match p {
            P::FindingUrl => Self::FindingUrl { match_id },
            P::WaitingForUrl { waited_secs, max_secs } => Self::WaitingForUrl { match_id, waited_secs, max_secs },
            P::Downloading { done, total } => Self::Downloading { match_id, done, total },
            P::Saving => Self::Saving { match_id },
        }
    }
}

/// 下载失败的原因：确定下不到的分三种，界面按种类提示；其余（网络等）带原文
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DownloadError {
    NoMatch,
    NoUrl,
    Expired,
    Busy,
    /// 用户点了取消
    Cancelled,
    Other { message: String },
}

impl From<anyhow::Error> for DownloadError {
    fn from(e: anyhow::Error) -> Self {
        use replay::download::{Cancelled, Unavailable};
        if e.downcast_ref::<Cancelled>().is_some() {
            return DownloadError::Cancelled;
        }
        match e.downcast_ref::<Unavailable>() {
            Some(Unavailable::NoMatch) => DownloadError::NoMatch,
            Some(Unavailable::NoUrl) => DownloadError::NoUrl,
            Some(Unavailable::Expired) => DownloadError::Expired,
            None => DownloadError::Other { message: format!("{e:#}") },
        }
    }
}

fn other(message: impl ToString) -> DownloadError {
    DownloadError::Other { message: message.to_string() }
}

/// 按比赛 ID 下载录像到游戏的 replays 目录（和游戏里点"下载"存的是同一个地方）。已经有了就直接返回。
/// 进度用 `download-progress` 事件发给界面
#[tauri::command]
pub async fn download_replay(app: AppHandle, match_id: u64) -> Result<(), DownloadError> {
    let dest = replays_dir().map_err(other)?.join(format!("{match_id}.dem"));
    if dest.is_file() {
        return Ok(());
    }
    let part = dest.with_extension("dem.part");
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut d = DOWNLOADING.lock().unwrap_or_else(|e| e.into_inner());
        if d.iter().any(|(id, _, _)| *id == match_id) {
            return Err(DownloadError::Busy);
        }
        d.push((match_id, cancel.clone(), part));
    }
    let _guard = DownloadGuard { match_id, cancel: cancel.clone() };
    crate::log::app(&format!("下载录像 {match_id}"));
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut report = |p| {
            let _ = app.emit("download-progress", DownloadProgress::new(match_id, p));
        };
        replay::download::download_match(match_id, &dest, &mut report, &cancel)
    })
    .await
    .map_err(other)
    .and_then(|r| r.map_err(DownloadError::from));
    crate::log::app(&match &result {
        Ok(()) => format!("录像 {match_id} 下载好了"),
        Err(e) => format!("录像 {match_id} 没下载成功：{}", serde_json::to_string(e).unwrap_or_default()),
    });
    result
}

/// 取消正在下载的这一场（没在下就什么都不做）。下载线程看到标记就停下、删掉没下完的文件，`download_replay` 返回 Cancelled
#[tauri::command]
pub fn cancel_download(match_id: u64) {
    if let Some((_, c, _)) = DOWNLOADING.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(id, _, _)| *id == match_id) {
        c.store(true, Ordering::SeqCst);
    }
}

/// 这场的录像还在不在本地（解析过、还在缓存里也算）。比赛页打开前先问：不在就说明情况、给「重新下载录像」，
/// 不再只报一句"本地没有这场录像：路径"（2026-11-20 用户：已录视频里的比赛，录像已经删了）
#[tauri::command(async)]
pub fn has_replay(match_id: u64) -> bool {
    PARSED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(id, _)| *id == match_id)
        || replays_dir().is_ok_and(|d| d.join(format!("{match_id}.dem")).is_file())
}

/// 解析一场录像（有缓存）。解析器递归较深，放到大栈线程里跑
pub(crate) async fn parsed(match_id: u64) -> Result<Arc<Replay>, String> {
    if let Some((_, r)) = PARSED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(id, _)| *id == match_id) {
        return Ok(r.clone());
    }
    let path = tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf, String> {
        let path = replays_dir()?.join(format!("{match_id}.dem"));
        if !path.is_file() {
            return Err(crate::uierr::with("err.noReplay", serde_json::json!({ "id": match_id })));
        }
        // 不是常规比赛的（活动模式、自定义游戏、不是 10 名玩家）做不了高光，不去解析
        if replay::peek(&path).is_ok_and(|s| !s.regular()) {
            return Err(crate::uierr::key("err.notStandard"));
        }
        Ok(path)
    })
    .await
    .map_err(|e| e.to_string())??;
    let handle = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || replay::parse(&path))
        .map_err(|e| e.to_string())?;
    let r = tauri::async_runtime::spawn_blocking(move || handle.join())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| crate::uierr::key("err.parseCrash"))?
        .map_err(|e| match e.downcast_ref::<replay::NewerReplay>() {
            Some(_) => crate::uierr::with("err.newerReplay", serde_json::json!({ "patch": replay::VERIFIED_PATCH })),
            None => crate::uierr::detail("err.parseFailed", format!("{e:#}")),
        })?;
    let r = Arc::new(r);
    let mut cache = PARSED.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(id, _)| *id != match_id);
    cache.insert(0, (match_id, r.clone()));
    cache.truncate(KEEP);
    Ok(r)
}

/// 删除本地录像（一场或多场）：一起移到回收站，游戏里也就看不到了（国服客户端进某些录像会闪退，用户要能清掉）。
/// 录过的视频、录制记录不动。录制中不让删，录制要用这些文件。已经不在的跳过
#[tauri::command(async)]
pub fn delete_replays(match_ids: Vec<u64>) -> Result<(), String> {
    if crate::record::is_recording() {
        return Err(crate::uierr::key("err.busyDelete"));
    }
    let dir = replays_dir()?;
    let paths: Vec<PathBuf> = match_ids.iter().map(|id| dir.join(format!("{id}.dem"))).filter(|p| p.is_file()).collect();
    crate::history::recycle(&paths)?;
    PARSED.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| !match_ids.contains(id));
    Ok(())
}

/// 一名玩家的击杀、死亡、助攻：终场计分板为准；读不到就从击杀事件里数（死亡里含被小兵、塔杀，和计分板一致）
fn score(r: &Replay, board: Option<&[replay::FinalScore]>, player: usize) -> (usize, usize, usize) {
    match board.and_then(|b| b.get(player)) {
        Some(s) => (s.kills as usize, s.deaths as usize, s.assists as usize),
        None => (
            r.kills.iter().filter(|k| k.killer == Some(player)).count(),
            r.kills.iter().filter(|k| k.victim == player).count(),
            r.kills.iter().filter(|k| k.assists.contains(&player)).count(),
        ),
    }
}

/// 一名玩家的战绩（片头用），和比赛页上的一样，复用 `final_of` 缓存避免重复读盘
pub fn kda(r: &Replay, player: usize) -> (usize, usize, usize) {
    let board = final_of(r.match_id).map(|f| f.scores);
    score(r, board.as_deref(), player)
}

#[derive(Serialize)]
pub struct PlayerRow {
    id: usize,
    name: String,
    hero: String,
    /// 2 = 天辉，3 = 夜魇
    team: i32,
    kills: usize,
    deaths: usize,
    assists: usize,
    is_me: bool,
}

#[derive(Serialize)]
pub struct MatchInfo {
    match_id: u64,
    /// 游戏时长（秒，号角起算）
    duration: f32,
    radiant_won: Option<bool>,
    /// 标题行的比赛标签（和列表一样：天梯比赛、加速模式、职业比赛……，2026-12-08 用户要的）
    game_mode: i32,
    lobby_type: Option<u32>,
    league: Option<replay::League>,
    /// 两边的人头比分（天辉, 夜魇），放在两队英雄左边（2026-12-08 用户定）；读不到为 null
    team_kills: Option<[u32; 2]>,
    /// 职业比赛两队的全名，比赛页标题行最右边显示（2026-12-08 用户定）；路人局或读不到为 null
    team_names: Option<[String; 2]>,
    players: Vec<PlayerRow>,
    /// 默认选中的玩家：我在这场就是我，否则 null
    me: Option<usize>,
}

#[tauri::command]
pub async fn open_match(match_id: u64) -> Result<MatchInfo, String> {
    let r = parsed(match_id).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let me = crate::account::me();
        let fin = final_of(match_id);
        let board = fin.as_ref().map(|f| f.scores.clone());
        let players: Vec<PlayerRow> = r
            .players
            .iter()
            .map(|p| {
                let (kills, deaths, assists) = score(&r, board.as_deref(), p.player_id);
                PlayerRow {
                    id: p.player_id,
                    name: p.name.clone(),
                    hero: hero(&p.hero),
                    team: p.team,
                    kills,
                    deaths,
                    assists,
                    is_me: Some(p.account_id) == me,
                }
            })
            .collect();
        let winner = replay::peek(replays_dir()?.join(format!("{match_id}.dem"))).ok().map(|s| s.winner);
        let fin = fin.as_ref();
        Ok(MatchInfo {
            match_id,
            // 和列表一样用比赛结束时的游戏时间：录像最后的时钟还多了赛后（2026-12-08，ICxI 对 FL 比赛页 51:19，实际 35:54）
            duration: fin.and_then(|f| f.duration).or_else(|| r.clock.last().map(|c| c.game_time)).unwrap_or(0.0),
            radiant_won: winner.filter(|&w| matches!(w, 2 | 3)).map(|w| w == 2),
            game_mode: r.game_mode,
            lobby_type: fin.and_then(|f| f.lobby_type).or(r.lobby_type),
            league: r.league.clone(),
            team_kills: fin.and_then(|f| f.team_kills),
            team_names: fin.filter(|_| r.league.is_some()).and_then(|f| f.team_names.clone()),
            me: players.iter().find(|p| p.is_me).map(|p| p.id),
            players,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 片段规则里能在界面上调的几项，和命令行的参数一一对应
#[derive(Serialize, Deserialize, Clone)]
pub struct Rules {
    /// "a" 被杀者 ↔ 任意敌方，"b" 击杀者 ↔ 被杀者，"c" 击杀者 ↔ 任意敌方
    pub anchor: String,
    pub damage_gap: f32,
    pub max_lead: f32,
    pub post: f32,
    pub merge_gap: f32,
    pub keep_gap: f32,
}

impl Default for Rules {
    fn default() -> Self {
        let d = Params::default();
        Rules {
            anchor: match d.anchor {
                Anchor::Victim => "a",
                Anchor::KillerVictim => "b",
                Anchor::KillerAny => "c",
            }
            .into(),
            damage_gap: d.damage_gap,
            max_lead: d.max_lead,
            post: d.post,
            merge_gap: d.merge_gap,
            keep_gap: d.keep_gap,
        }
    }
}

impl Rules {
    pub fn params(&self) -> Params {
        Params {
            anchor: match self.anchor.as_str() {
                "a" => Anchor::Victim,
                "b" => Anchor::KillerVictim,
                _ => Anchor::KillerAny,
            },
            damage_gap: self.damage_gap,
            max_lead: self.max_lead,
            post: self.post,
            merge_gap: self.merge_gap,
            keep_gap: self.keep_gap,
            ..Params::default()
        }
    }
}

#[tauri::command]
pub fn default_rules() -> Rules {
    Rules::default()
}

#[derive(Serialize)]
pub struct ClipRow {
    /// 计划里的序号，从 1 开始（和命令行的 --clips 一致）
    index: usize,
    start: f32,
    end: f32,
    /// 成片时长（剪掉的空档不算）
    duration: f32,
    /// "kill" / "assist"（见 `clips::Kind`；2026-11-22 起抢盾只是标签 `aegis_steal`）
    kind: &'static str,
    /// 击杀片段是他杀的英雄，助攻片段是他助攻的那些
    victims: Vec<String>,
    /// 击杀片段里同一波的有效助攻次数（"+N 助攻"）
    assists: usize,
    multi_kill: u32,
    kill_streak: u32,
    /// 残血反杀、抢盾
    low_hp: bool,
    /// 默契时刻（`clips::teamwork`）
    teamwork: bool,
    aegis_steal: bool,
    file_name: String,
    estimated_secs: f32,
    /// 输出目录里已经有这个片段的文件（再录会覆盖）
    recorded: bool,
}

/// 「推荐」里的一个成品（`clips::Product`）
#[derive(Serialize)]
pub struct ProductRow {
    /// 录制命令用的标识（`Product::id`）
    id: String,
    /// `clips::ProductKind::key`
    kind: &'static str,
    /// 用到的片段序号（从 1 开始），按时间排
    clips: Vec<usize>,
    /// 集锦：选进来的击杀（助攻）次数 / 一共多少次
    picked: usize,
    total: usize,
    /// 成片时长
    duration: f32,
    /// 只有一段的高光时刻的起止；集锦和多段的为 None
    start: Option<f32>,
    end: Option<f32>,
    file_name: String,
    /// 成品文件的完整路径（已生成时点卡片直接播放）
    path: PathBuf,
    /// 「推荐」做过这个成品、文件还在（以前「拼成集锦」拼的同名文件不算）
    generated: bool,
}

#[derive(Serialize)]
pub struct PlanInfo {
    clips: Vec<ClipRow>,
    products: Vec<ProductRow>,
}

/// `lang` 是界面语言（文件名跟着它）
#[tauri::command]
pub async fn plan(match_id: u64, player: usize, rules: Rules, lang: String) -> Result<PlanInfo, String> {
    let r = parsed(match_id).await?;
    if player >= r.players.len() {
        return Err(crate::uierr::with("err.noPlayer", serde_json::json!({ "n": player })));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::settings::current();
        // 规则用界面上正在调的；录制速度用这台机器实测的
        let mut p = rules.params();
        p.speed = settings.params().speed;
        let out_dir = PathBuf::from(&settings.out_dir);
        let exists = |name: &str| out_dir.join(format!("{name}.mp4")).is_file();
        let n = naming(&lang);
        let plan = clips::plan(&r, player, &p);
        let made_files = crate::history::product_files(match_id, player);
        let products = clips::products(&r, &plan)
            .iter()
            .map(|x| {
                let file_name = x.file_name(&r, &plan, &n);
                let one = (!x.kind.is_collection() && x.clips.len() == 1).then(|| &plan[x.clips[0]]);
                // 做过没有看录制记录里有没有这种成品（文件还在），不看文件名：文件名跟着界面语言变，换了语言也要认得出来
                let made = made_files.get(x.kind.key()).cloned();
                ProductRow {
                    id: x.id(),
                    kind: x.kind.key(),
                    clips: x.clips.iter().map(|i| i + 1).collect(),
                    picked: x.picked,
                    total: x.total,
                    duration: x.duration(&plan),
                    start: one.map(|c| c.start()),
                    end: one.map(|c| c.end()),
                    generated: made.is_some(),
                    path: made.unwrap_or_else(|| out_dir.join(format!("{file_name}.mp4"))),
                    file_name,
                }
            })
            .collect();
        let clips = plan
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let fname = clips::file_name(&r, c, &n);
                let recorded = exists(&fname);
                ClipRow {
                    index: i + 1,
                    start: c.start(),
                    end: c.end(),
                    duration: c.duration(),
                    kind: c.kind.key(),
                    victims: if c.kind == clips::Kind::Kill { &c.kills } else { &c.assists }
                        .iter()
                        .map(|&k| hero(&r.players[r.kills[k].victim].hero))
                        .collect(),
                    assists: if c.kind == clips::Kind::Kill { c.assists.len() } else { 0 },
                    multi_kill: c.multi_kill,
                    kill_streak: c.kill_streak,
                    low_hp: c.low_hp,
                    teamwork: c.teamwork,
                    aegis_steal: c.aegis_steal,
                    file_name: fname,
                    estimated_secs: c.estimated_seconds(&p),
                    recorded,
                }
            })
            .collect();
        Ok(PlanInfo { clips, products })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 读过的英雄显示名，按游戏语言名。读不到（游戏不在）的不记，下次再试
static HERO_NAMES: Mutex<Vec<(&'static str, HashMap<String, String>)>> = Mutex::new(Vec::new());

/// 英雄显示名表，`language` 是界面语言 "zh-CN" / "en"。读不到返回空表
fn hero_names_for(language: &str) -> HashMap<String, String> {
    let game_lang = if language.starts_with("zh") { "schinese" } else { "english" };
    if let Some((_, m)) = HERO_NAMES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(l, _)| *l == game_lang) {
        return m.clone();
    }
    let names = game::heroes::names(game_lang).unwrap_or_default();
    if !names.is_empty() {
        let mut cache = HERO_NAMES.lock().unwrap_or_else(|e| e.into_inner());
        if !cache.iter().any(|(l, _)| *l == game_lang) {
            cache.push((game_lang, names.clone()));
        }
    }
    names
}

/// 起文件名用的（2026-11-22 起跟着界面语言，英雄用显示名，和界面上的一样）
pub fn naming(language: &str) -> clips::Naming {
    clips::Naming { lang: clips::Lang::of_ui(language), heroes: hero_names_for(language) }
}

/// 英雄显示名（读游戏的本地化文件）。`language` 是界面语言 "zh-CN" / "en"；读不到返回空表，前端退回内部名
#[tauri::command(async)]
pub fn hero_names(language: String) -> HashMap<String, String> {
    hero_names_for(&language)
}

/// 现在的 Unix 秒（录制记录的时间）
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// 在资源管理器里打开文件夹或精准选中文件（禁止 UNC / 任意命令行参数；默认输出目录尚未创建时自动建好）
#[tauri::command(async)]
pub fn reveal(path: String) -> Result<(), String> {
    let p = PathBuf::from(path.trim());
    crate::pathutil::reject_unc(&p)?;
    if !p.exists() {
        let out_dir = crate::settings::current().out_dir;
        if !out_dir.trim().is_empty() && crate::pathutil::same_path(&p, std::path::Path::new(out_dir.trim())) {
            std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        } else {
            return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": path })));
        }
    }
    crate::pathutil::reveal_in_explorer(&p)
}
