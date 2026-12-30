//! 在应用里录制：把 `pipeline` 的进度事件转成界面事件，确认请求弹给界面等用户回答。
//!
//! 事件：`record-event`（`pipeline::Event`）、`record-confirm`（{id, question}）、`record-finished`（`Finished`）、
//! `record-stopping`（停下的原因）、`record-blocked`（拦下了几次操作）。一次只能录一场；录制在单独的线程里跑，命令立刻返回。
//!
//! 录制时 Dota 在最前面，挡住主窗口：Dota 画面左上角盖一个置顶的小进度窗（`overlay` 窗口），带「停止录制」按钮；
//! 主窗口照样显示进度，录完或出错弹系统通知。发给 Dota 的点击和按键被拦下（`game::input_guard`），不暂停。
//! 要用户拍板的事（要不要重启游戏）弹一个置顶的小对话框（`prompt` 窗口）；主窗口上同样能回答，哪边先回答都行，另一边跟着收起。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use game::cancel::{self, Reason};
use media::ffmpeg::Ffmpeg;
use pipeline::{Camera, Event, Host, Options, Selected};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::settings::Settings;

/// 统一的进程活动状态机：消除录制与一键更新并发抢占竞态，并区分更新的“下载中”与“NSIS 安装交接中”
const ACT_IDLE: u8 = 0;
const ACT_RECORDING: u8 = 1;
const ACT_UPDATING_DOWNLOAD: u8 = 2;
const ACT_UPDATING_INSTALL: u8 = 3;

static ACTIVITY: AtomicU8 = AtomicU8::new(ACT_IDLE);
/// 上次录完后游戏留着没退
static GAME_OPEN: AtomicBool = AtomicBool::new(false);
static NEXT_QUESTION: AtomicU64 = AtomicU64::new(1);
/// 上一次录制的结果（`record_result`）：界面没收到 `record-finished` 时自己来问。开始新的一次时清掉
static LAST_RESULT: Mutex<Option<Finished>> = Mutex::new(None);
/// 正在等用户回答的确认请求
static PENDING: Mutex<Option<(u64, Sender<bool>)>> = Mutex::new(None);

/// 尝试占用“更新下载中”状态；失败返回 `"recording"` 或 `"updating"`
pub(crate) fn try_begin_update() -> Result<(), &'static str> {
    match ACTIVITY.compare_exchange(ACT_IDLE, ACT_UPDATING_DOWNLOAD, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => Ok(()),
        Err(ACT_RECORDING) => Err("recording"),
        Err(_) => Err("updating"),
    }
}

/// 安装包下载完毕即将移交 NSIS 安装器：此时允许主窗口响应关闭请求，避免卡死自动更新
pub(crate) fn mark_update_installing() {
    let _ = ACTIVITY.compare_exchange(ACT_UPDATING_DOWNLOAD, ACT_UPDATING_INSTALL, Ordering::SeqCst, Ordering::SeqCst);
}

/// 释放更新状态
pub(crate) fn end_update() {
    let cur = ACTIVITY.load(Ordering::SeqCst);
    if cur == ACT_UPDATING_DOWNLOAD || cur == ACT_UPDATING_INSTALL {
        ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
    }
}

/// 是否正在下载更新包（下载中途阻止误关主窗口；进入 NSIS 安装交接后放行）
pub(crate) fn is_updating_download() -> bool {
    ACTIVITY.load(Ordering::SeqCst) == ACT_UPDATING_DOWNLOAD
}

struct AppHost {
    app: AppHandle,
}

#[derive(Serialize, Clone)]
struct Question {
    id: u64,
    question: String,
}

impl Host for AppHost {
    fn event(&self, e: Event) {
        let _ = self.app.emit("record-event", e);
    }

    fn confirm(&self, ask: &pipeline::Ask) -> bool {
        let id = NEXT_QUESTION.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            // 在持锁期间复查取消标记，彻底消除 stop_recording 与 confirm 写入 PENDING 之间的死锁窗口
            if cancel::pending().is_some() {
                return false;
            }
            *pending = Some((id, tx));
        }
        // 界面按语言翻译（ui/js/i18n.js 的 uiText）；原句只进日志
        let question = if ask.params.is_null() { crate::uierr::key(ask.key) } else { crate::uierr::with(ask.key, ask.params.clone()) };
        let q = Question { id, question };
        let _ = self.app.emit("record-confirm", q.clone());
        show_prompt(&self.app, Prompt::Confirm(q));
        rx.recv().unwrap_or(false)
    }
}

/// 置顶小对话框里显示什么
#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Prompt {
    /// 录制流程要用户回答是/否
    Confirm(Question),
}

fn show_prompt(app: &AppHandle, p: Prompt) {
    let Some(w) = app.get_webview_window("prompt") else { return };
    let _ = app.emit_to("prompt", "prompt-show", p);
    let _ = w.center();
    let _ = w.show();
    let _ = w.set_focus();
}

fn hide_prompt(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("prompt") {
        let _ = w.hide();
    }
}

/// 进度窗离 Dota 画面左上角多远（物理像素）
const OVERLAY_MARGIN: i32 = 16;

/// 这次一共录了不到这么多秒画面，就不记录制速度（2026-11-18 一次只录 6.9 秒的测出 0.17，平时 0.8 左右）
const MIN_SPEED_SECS: f32 = 15.0;

/// 把进度窗放到 Dota 画面左上角；只在 Dota（或进度窗自己，比如点了停止）在前台时显示，用户切到别的程序就收起——
/// 它是置顶窗口，不收的话会一直浮在用户正在用的程序上面（2026-11-10 用户反馈）。
/// `at` 是现在显示的位置（None = 收着），没变就不动。显示时不激活（SW_SHOWNOACTIVATE）：Dota 在前台渲染快一倍，别把前台抢过来。
/// 显示、隐藏都直接调系统接口：Tauri 记着窗口"没显示"（显示不是它做的），再让它 hide 它就什么都不做（2026-11-10 实测收不起来）
fn place_overlay(app: &AppHandle, at: &mut Option<(i32, i32)>) {
    let Some(w) = app.get_webview_window("overlay") else { return };
    let Ok(me) = w.hwnd() else { return };
    let fg = game::ui::foreground();
    let wanted = game::window::dota_window()
        .ok()
        .filter(|d| fg == d.0 as isize || fg == me.0 as isize)
        .and_then(game::window::client_rect)
        .map(|(x, y, _, _)| (x + OVERLAY_MARGIN, y + OVERLAY_MARGIN));
    if *at == wanted {
        return;
    }
    match wanted {
        Some(pos) => {
            let _ = w.set_position(tauri::PhysicalPosition::new(pos.0, pos.1));
            if at.is_none() {
                game::window::restore(windows::Win32::Foundation::HWND(me.0));
            }
        }
        None => game::window::hide(windows::Win32::Foundation::HWND(me.0)),
    }
    *at = wanted;
}

fn hide_overlay(app: &AppHandle) {
    if let Some(Ok(h)) = app.get_webview_window("overlay").map(|w| w.hwnd()) {
        game::window::hide(windows::Win32::Foundation::HWND(h.0));
    }
}

/// 取消当前待回答的确认请求：唤醒阻塞中的录制线程、隐藏置顶弹窗，并通知主窗口关闭 `#rec-confirm`
pub(crate) fn cancel_pending_confirm(app: &AppHandle) {
    hide_prompt(app);
    if let Some((id, tx)) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = tx.send(false);
        let _ = app.emit("record-confirm-done", id);
    }
}

/// 回答确认请求（主窗口或置顶对话框）
#[tauri::command]
pub fn answer_confirm(app: AppHandle, id: u64, yes: bool) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.as_ref().is_some_and(|(i, _)| *i == id)
        && let Some((_, tx)) = pending.take()
    {
        let _ = tx.send(yes);
        hide_prompt(&app);
        // 两边都弹了，告诉另一边收起
        let _ = app.emit("record-confirm-done", id);
    }
}

/// 开始录制时发给界面
#[derive(Serialize, Clone)]
struct Started {
    clips: usize,
    /// 预计总耗时（秒，不含启动游戏），按这台机器实测的录制速度估
    estimated_secs: f32,
    /// 片段录完后要生成的视频（文件名，不含扩展名）；空 = 没有「生成视频」这一步
    videos: Vec<String>,
}

/// 录完或出错时弹系统通知（用户可能在用别的程序）。`lang` 是界面语言
fn notify(app: &AppHandle, f: &Finished, lang: &str) {
    let en = lang.starts_with("en");
    let (title, body) = match (&f.error, &f.cancelled) {
        // 合集有场次没录成：去应用里选重试还是用录好的合成
        (None, None) if !f.failed.is_empty() => (
            if en { "Some matches weren't recorded" } else { "有比赛没录成" }.to_owned(),
            if en { "Open the app to retry them or use what was recorded." } else { "打开应用，可以重试没录成的，或者用已录的合成。" }.to_owned(),
        ),
        (None, Some(_)) if f.compilation => (
            if en { "Recording stopped" } else { "录制已停止" }.to_owned(),
            if en { "Recorded clips stay in the compilation." } else { "录好的片段留在合集里。" }.to_owned(),
        ),
        (None, None) if f.compilation => {
            let mins = f.elapsed_secs / 60.0;
            (
                if en { "Recording finished" } else { "录制完成" }.to_owned(),
                if en { format!("Compilation ready, {mins:.1} min") } else { format!("合集已生成，用时 {mins:.1} 分钟") },
            )
        }
        // 出错原因是中文原文（来自录制流程），英文界面只说去应用里看
        (Some(_), _) if en => ("Recording failed".to_owned(), "Open the app to see what went wrong.".to_owned()),
        (Some(e), _) => ("录制出错".to_owned(), e.clone()),
        (None, Some(reason)) => (
            if en { "Recording stopped" } else { "录制已停止" }.to_owned(),
            if en { format!("{} of {} clips done, stopped by you", f.completed.len(), f.selected.len()) } else { format!("已完成 {}/{} 个片段（{reason}）", f.completed.len(), f.selected.len()) },
        ),
        (None, None) => {
            let mins = f.elapsed_secs / 60.0;
            let body = match (en, f.products) {
                (true, 0) => format!("{} clips, {mins:.1} min", f.completed.len()),
                (true, n) => format!("{n} videos, {mins:.1} min"),
                (false, 0) => format!("{} 个片段，用时 {mins:.1} 分钟", f.completed.len()),
                (false, n) => format!("生成 {n} 个视频，用时 {mins:.1} 分钟"),
            };
            (if en { "Recording finished" } else { "录制完成" }.to_owned(), body)
        }
    };
    let _ = app.notification().builder().title(title).body(body).show();
}

/// 录制结束（录完、停下或出错）时发给界面
#[derive(Serialize, Clone)]
pub struct Finished {
    /// 录的是合集时为 0
    match_id: u64,
    /// 录的是合集（2026-12-10 起，`start_compilation`）
    compilation: bool,
    /// 合集里没录成的场次
    failed: Vec<FailedMatch>,
    /// 写录制记录失败的原因（界面提示一下，不影响已经录好的文件）
    history_error: Option<String>,
    files: Vec<PathBuf>,
    /// 做好的片段序号（计划里的序号）
    completed: Vec<usize>,
    /// 这次选了要录的片段序号
    selected: Vec<usize>,
    /// 停下的原因（文字）；正常录完或出错是 null
    cancelled: Option<String>,
    error: Option<String>,
    /// 认得出的失败种类（`pipeline::fail_kind`，语言文件里的 `rec.fail.{种类}`）；认不出为 None，界面说"录制出错"再附原文
    error_kind: Option<&'static str>,
    elapsed_secs: f32,
    out_dir: String,
    /// 录制用的游戏还开着（停下或出错时保留；全部录完会退出，退出失败时也是 true）
    game_open: bool,
    /// 这次实测的录制速度（每秒墙钟录多少秒画面）
    speed: Option<f32>,
    /// 做好了几个成品（集锦、单个时刻、自定义集锦、合集）；0 = 只有单段
    products: usize,
}

/// 合集里没录成的一场
#[derive(Serialize, Clone)]
struct FailedMatch {
    match_id: u64,
    player: usize,
    error: String,
    /// 同 `Finished::error_kind`
    error_kind: Option<&'static str>,
}

fn options(s: &Settings, outputs: Vec<pipeline::Output>) -> Options {
    Options {
        outputs,
        // 拼完就删单段（2026-11-18 用户定）；没有成品（「自定义」只勾一段、没勾拼成集锦）时单段就是结果，不删
        keep_parts: false,
        resolution: s.capture_size(),
        out: PathBuf::from(&s.out_dir),
        gsi_port: game::gsi::DEFAULT_PORT,
        // 全部录完一定退出游戏；中途停下或出错时保留，方便接着录。原先"跟游戏窗口一致"时设置里可以关，
        // 2026-11-17 用户要去掉这项设置（旧设置文件里的 quit_when_done 读的时候忽略）
        quit: true,
        camera: if s.camera == "player_view" { Camera::PlayerView } else { Camera::HeroChase },
        music: s.music(),
        block_input: true,
        // 录完不切前台：Dota 退出后应用窗口自己回到前台，再切会让页面收不到「录完了」（见 `Options::return_focus`）
        return_focus: false,
    }
}

/// 一个成品在录制记录里要记的东西：种类、起止（单个时刻）
struct ProductMeta {
    kind: String,
    start: Option<f32>,
    end: Option<f32>,
}

/// 安装包里的英雄图（`ui/img/heroes` 下的 WebP），没有为 None。
/// 找不到文件时 Tauri 不报没有，而是退回首页 `index.html`（单页应用的做法），所以要看拿到的是不是 WebP。
/// 2026-12-11 新英雄贝格至友（bex）发版前没有图，原来把 index.html 当立绘交给 ffmpeg，画不出来，整个片头都没了；
/// 现在当没有图：片头照做，只是不带立绘（合集标题卡那一格只写英雄名）
fn bundled_webp(app: &AppHandle, path: String) -> Option<Vec<u8>> {
    let bytes = app.asset_resolver().get(path)?.bytes;
    is_webp(&bytes).then_some(bytes)
}

/// WebP 文件头：`RIFF` + 4 字节长度 + `WEBP`
fn is_webp(b: &[u8]) -> bool {
    b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP"
}

/// 片头卡片上除了视频类型以外的内容（`media::intro`，2026-11-24 定）：英雄显示名、战绩、安装包里的立绘、
/// 录的这名玩家的名字。2026-11-24 用户改定：录自己和录别人一样，都显示玩家名、都不带头像
/// （原来只在录自己时放名字和头像）。画面里也显示玩家名（2026-11-25 起不开匿名模式）
fn intro_card(app: &AppHandle, r: &replay::Replay, player: usize, n: &clips::Naming) -> media::intro::Card {
    let p = &r.players[player];
    let id = p.hero.trim_start_matches("npc_dota_hero_");
    let (k, d, a) = crate::matches::kda(r, player);
    media::intro::Card {
        kind: String::new(),
        hero: n.heroes.get(id).cloned().unwrap_or_else(|| id.to_owned()),
        kda: format!("{k} / {d} / {a}"),
        player: Some(p.name.clone()).filter(|s| !s.trim().is_empty()),
        render: bundled_webp(app, format!("img/heroes/renders/{id}.webp")),
    }
}

/// 开始录制。两种（2026-11-18 起）：
/// - `products` 不空：比赛页「推荐」选的成品（`clips::Product::id`），要录的段是它们用到的片段合起来，同一段只录一次；
/// - 否则录「自定义」里勾的 `clips`（计划里的序号），`compile` 时两段以上拼成「自定义集锦」（勾没勾存进设置）。
///
/// `camera` 是比赛页上选的镜头（存进设置），`lang` 是界面语言（通知和文件名用）。其他设置读当前保存的
/// 占用录制状态的 RAII 守卫：准备阶段提前出错或后台录制线程 panic 时自动复位，
/// 防止 `RUNNING` / `RECORDING` 永久卡在 true 导致应用锁死、连窗口都关不掉
struct WatchGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WatchGuard {
    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// 占用录制状态的 RAII 守卫：准备阶段提前出错或后台录制线程 panic 时自动复位，
/// 防止 `ACTIVITY` / `compilation::RECORDING` 永久卡住导致应用锁死、连窗口都关不掉
struct RunGuard {
    app: AppHandle,
    match_id: u64,
    compilation: bool,
    lang: String,
    started: bool,
    active: bool,
    watch: Option<WatchGuard>,
}

impl RunGuard {
    fn acquire(app: AppHandle, match_id: u64, compilation: bool, lang: String) -> Result<(Self, Option<crate::compilation::Draft>), String> {
        match ACTIVITY.compare_exchange(ACT_IDLE, ACT_RECORDING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {}
            Err(ACT_RECORDING) => return Err(crate::uierr::key("err.alreadyRecording")),
            Err(_) => return Err(crate::uierr::key("err.updating")),
        }
        let draft = if compilation {
            match crate::compilation::begin_recording() {
                Ok(d) => Some(d),
                Err(e) => {
                    ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
                    return Err(e);
                }
            }
        } else {
            None
        };
        Ok((Self { app, match_id, compilation, lang, started: false, active: true, watch: None }, draft))
    }

    fn mark_started(&mut self, watch: WatchGuard) {
        self.started = true;
        self.watch = Some(watch);
    }

    fn finish(mut self, finished: Finished) {
        self.active = false;
        if self.compilation {
            crate::compilation::end_recording();
        }
        if let Some(mut w) = self.watch.take() {
            w.stop_and_join();
        }
        cancel_pending_confirm(&self.app);
        finish_run(&self.app, finished, &self.lang);
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if self.compilation {
            crate::compilation::end_recording();
        }
        if let Some(mut w) = self.watch.take() {
            w.stop_and_join();
        }
        cancel_pending_confirm(&self.app);
        if self.started {
            pipeline::applog::write("录制", "录制线程异常退出（panic），自动恢复应用状态");
            let finished = Finished {
                match_id: self.match_id,
                compilation: self.compilation,
                failed: Vec::new(),
                history_error: None,
                files: Vec::new(),
                completed: Vec::new(),
                selected: Vec::new(),
                products: 0,
                cancelled: None,
                error_kind: None,
                error: Some("录制线程发生内部异常，已自动重置状态".into()),
                elapsed_secs: 0.0,
                out_dir: String::new(),
                game_open: game::window::dota_window().is_ok(),
                speed: None,
            };
            finish_run(&self.app, finished, &self.lang);
        } else {
            ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
        }
    }
}

fn dedup_vec<T: PartialEq>(items: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn start_recording(
    app: AppHandle,
    match_id: u64,
    player: usize,
    clips: Vec<usize>,
    products: Vec<String>,
    camera: String,
    compile: bool,
    lang: String,
) -> Result<(), String> {
    let clips = dedup_vec(clips);
    let products = dedup_vec(products);
    if clips.is_empty() && products.is_empty() {
        return Err(crate::uierr::key("err.noClips"));
    }
    let (mut guard, _) = RunGuard::acquire(app.clone(), match_id, false, lang.clone())?;
    *LAST_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let custom = products.is_empty();
    let app_prep = app.clone();
    let lang_prep = lang.clone();
    let prepared = async {
        let r = crate::matches::parsed(match_id).await?;
        if player >= r.players.len() {
            return Err(crate::uierr::with("err.noPlayer", serde_json::json!({ "n": player })));
        }
        tauri::async_runtime::spawn_blocking(move || {
            let settings = crate::settings::update(|s| {
                s.camera = camera;
                if custom {
                    s.compile = compile;
                }
            })?;
            // ffmpeg 随安装包附带，设置页不再让用户填（2026-11-11 用户定：普通用户不会关心）。
            // settings.json 里的 ffmpeg 字段和环境变量 D2HR_FFMPEG 还认，只给开发用
            let ffmpeg = settings.ffmpeg.trim();
            let ff = Ffmpeg::locate((!ffmpeg.is_empty()).then(|| std::path::Path::new(ffmpeg)))
                .map_err(|_| crate::uierr::key("err.noFfmpeg"))?;
            let p = settings.params();
            let plan = clips::plan(&r, player, &p);
            // 文件名跟着界面语言（2026-11-22 起）
            let n = crate::matches::naming(&lang_prep);
            let pick = |i: usize, clip: &clips::Clip| Selected { index: i, clip: clip.clone(), name: clips::file_name(&r, clip, &n) };
            let card = intro_card(&app_prep, &r, player, &n);
            let intro = |kind: &str| Some(media::intro::Card { kind: kind.replace('_', " "), ..card.clone() });
            let (selected, outputs, metas) = if custom {
                let selected: Vec<Selected> = clips
                    .iter()
                    .map(|&i| plan.get(i.wrapping_sub(1)).map(|c| pick(i, c)).ok_or_else(|| crate::uierr::with("err.noClip", serde_json::json!({ "n": i }))))
                    .collect::<Result<_, _>>()?;
                let (outputs, metas) = if compile && selected.len() > 1 {
                    let name = crate::history::free_custom_name(std::path::Path::new(&settings.out_dir), &clips::custom_file_name(&r, player, &n));
                    let label = match n.lang {
                        clips::Lang::Zh => "自定义集锦",
                        clips::Lang::En => "Custom highlights",
                    };
                    let parts = (0..selected.len()).map(pipeline::Part::whole).collect();
                    (vec![pipeline::Output { name, parts, intro: intro(label) }], vec![ProductMeta { kind: "custom".into(), start: None, end: None }])
                } else {
                    (Vec::new(), Vec::new())
                };
                (selected, outputs, metas)
            } else {
                let all = clips::products(&r, &plan);
                let chosen: Vec<&clips::Product> = products
                    .iter()
                    .map(|id| all.iter().find(|x| x.id() == *id).ok_or_else(|| crate::uierr::with("err.noProduct", serde_json::json!({ "id": id }))))
                    .collect::<Result<_, _>>()?;
                // 用到的片段合起来按时间排，共用的只录一次
                let mut used: Vec<usize> = chosen.iter().flat_map(|x| x.clips.iter().copied()).collect();
                used.sort_unstable();
                used.dedup();
                let selected = used.iter().map(|&i| pick(i + 1, &plan[i])).collect();
                let outputs = chosen
                    .iter()
                    .map(|x| pipeline::Output {
                        name: x.file_name(&r, &plan, &n),
                        parts: x
                            .clips
                            .iter()
                            .map(|&c| pipeline::Part { index: used.iter().position(|&u| u == c).expect("在 used 里"), range: x.part(&plan, c) })
                            .collect(),
                        intro: intro(x.kind.file_label(n.lang)),
                    })
                    .collect();
                let metas = chosen
                    .iter()
                    .map(|x| {
                        let one = (!x.kind.is_collection() && x.clips.len() == 1).then(|| &plan[x.clips[0]]);
                        ProductMeta { kind: x.kind.key().into(), start: one.map(|c| c.start()), end: one.map(|c| c.end()) }
                    })
                    .collect();
                (selected, outputs, metas)
            };
            let o = options(&settings, outputs);
            Ok::<_, String>((o, ff, r, p, selected, metas))
        })
        .await
        .map_err(|e| e.to_string())?
    }
    .await;
    let (o, ff, r, p, selected, metas) = match prepared {
        Ok(v) => v,
        Err(e) => {
            pipeline::applog::write("录制", &format!("没能开始：比赛 {match_id}，{e}"));
            return Err(e);
        }
    };

    cancel::reset();
    let estimated_secs: f32 = selected.iter().map(|s| s.clip.estimated_seconds(&p)).sum();
    let videos = o.outputs.iter().map(|x| x.name.clone()).collect();
    let _ = app.emit("record-started", Started { clips: selected.len(), estimated_secs, videos });
    guard.mark_started(watch(&app));
    std::thread::spawn(move || {
        let host = AppHost { app: app.clone() };
        let time = crate::matches::now();
        let report = pipeline::run(&host, &r, player, &selected, &ff, &o);
        keep_speed(&report);
        // 记进"已录视频"：files 和 completed 一一对应；拼完删掉的单段不记文件（拼在成品里，见 products）
        let done: std::collections::HashMap<usize, &PathBuf> =
            report.completed.iter().copied().zip(&report.files).filter(|(_, f)| !report.removed.contains(f)).collect();
        let hero = |i: usize| r.players[i].hero.trim_start_matches("npc_dota_hero_").to_owned();
        let products: Vec<crate::history::RunProduct> = report
            .products
            .iter()
            .map(|(k, file)| crate::history::RunProduct {
                kind: metas[*k].kind.clone(),
                file: file.clone(),
                clips: o.outputs[*k].parts.iter().map(|p| selected[p.index].name.clone()).collect(),
                start: metas[*k].start,
                end: metas[*k].end,
            })
            .collect();
        let run = crate::history::Run {
            time,
            match_id,
            game_mode: Some(r.game_mode),
            lobby_type: r.lobby_type,
            league: r.league.clone(),
            player,
            hero: hero(player),
            player_name: r.players[player].name.clone(),
            kda: Some({
                let (k, d, a) = crate::matches::kda(&r, player);
                [k as u32, d as u32, a as u32]
            }),
            is_me: crate::account::me() == Some(r.players[player].account_id),
            clips: selected
                .iter()
                .map(|s| crate::history::RunClip {
                    index: s.index,
                    file_name: s.name.clone(),
                    start: s.clip.start(),
                    end: s.clip.end(),
                    victims: if s.clip.kind == clips::Kind::Kill { &s.clip.kills } else { &s.clip.assists }
                        .iter()
                        .map(|&k| hero(r.kills[k].victim))
                        .collect(),
                    multi_kill: s.clip.multi_kill,
                    kind: Some(s.clip.kind.key().to_owned()),
                    low_hp: s.clip.low_hp,
                    teamwork: s.clip.teamwork,
                    aegis_steal: s.clip.aegis_steal,
                    path: done.get(&s.index).map(|p| (*p).clone()),
                })
                .collect(),
            // 2026-11-18 起集锦都记在 products 里
            compilation: None,
            compilation_kind: None,
            products,
            cancelled: report.cancelled.map(|c| c.describe().to_owned()),
            error: report.error.as_ref().map(|e| format!("{e:#}")),
            elapsed_secs: report.elapsed.as_secs_f32(),
        };
        // 一个视频都没录成（启动中途停了、第一段就出错）不记：已录视频只放录好的视频（2026-11-20 用户定）。
        // 结果在录制页和通知里照样说，要再录点录制页上的「重新录」
        let history_error = if run.has_videos() { crate::history::add(run).err() } else { None };
        if let Some(e) = &history_error {
            pipeline::applog::write("录制", &format!("记进已录视频失败：{e}"));
        }
        let game_open = !report.game_quit && game::window::dota_window().is_ok();
        GAME_OPEN.store(game_open, Ordering::SeqCst);
        let finished = Finished {
            match_id,
            compilation: false,
            failed: Vec::new(),
            history_error,
            files: report.files,
            completed: report.completed,
            selected: selected.iter().map(|s| s.index).collect(),
            products: report.products.len(),
            cancelled: report.cancelled.map(|c| c.describe().to_owned()),
            error_kind: report.error.as_ref().and_then(pipeline::fail_kind),
            error: report.error.map(|e| format!("{e:#}")),
            elapsed_secs: report.elapsed.as_secs_f32(),
            out_dir: o.out.to_string_lossy().into_owned(),
            game_open,
            speed: report.speed,
        };
        guard.finish(finished);
    });
    Ok(())
}

/// 录制期间：进度窗跟着 Dota 窗口走（游戏一启动就出现）；点了停止就告诉界面"正在停下"（恢复设置要几秒）；
/// 拦下了用户的操作就告诉进度窗，让用户知道"点了没用、也不影响录制"。每轮用独立 stop 标记，结束后由 `WatchGuard` join 回收
fn watch(app: &AppHandle) -> WatchGuard {
    let watcher = app.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let handle = std::thread::spawn(move || {
        let (mut stopping, mut blocked, mut overlay_at) = (false, 0, None);
        while !stop2.load(Ordering::SeqCst) {
            if !stopping && cancel::pending().is_some() {
                stopping = true;
                let _ = watcher.emit("record-stopping", crate::uierr::key("rec.result.stoppedManual"));
                cancel_pending_confirm(&watcher);
            }
            let now = game::input_guard::blocked();
            if now != blocked {
                blocked = now;
                let _ = watcher.emit("record-blocked", now);
            }
            place_overlay(&watcher, &mut overlay_at);
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    });
    WatchGuard { stop, handle: Some(handle) }
}

/// 记下这台机器的录制速度，下次估耗时用（明显不合理的不要）。
/// 录得太少（不到 `MIN_SPEED_SECS` 秒画面）时不记：只录几秒的话，一点卡顿就让速度差很多
fn keep_speed(report: &pipeline::Report) {
    if let Some(speed) = report.speed.filter(|s| (0.05..5.0).contains(s) && report.recorded_secs >= MIN_SPEED_SECS) {
        let _ = crate::settings::record_speed(speed);
    }
}

/// 录制结束：记下结果、告诉界面、收起进度窗、释放活动状态、弹通知（调用前 `WatchGuard` 已 join，不会再把浮层弹回来）
fn finish_run(app: &AppHandle, finished: Finished, lang: &str) {
    *LAST_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(finished.clone());
    pipeline::applog::write("录制", &format!("告诉界面录完了：{}", if finished.compilation { "合集".to_owned() } else { format!("比赛 {}", finished.match_id) }));
    let _ = app.emit("record-finished", finished.clone());
    hide_overlay(app);
    ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
    notify(app, &finished, lang);
    pipeline::applog::write("录制", "收起进度窗、弹完通知");
}

/// 开始录合集（2026-12-10 起）：合集页的「开始录制」，录制结果页的「重试没录成的」（同一个，录还没录的片段）和
/// 「用已录的合成」（`only_recorded`：不录了，只用已经录好的片段合成，没录成的不要）。
/// 待录片段里还没录的按场次录（`pipeline::run_jobs`，片段的序号是在合集里从 1 连着数的），
/// 都录好了就合成（`pipeline::make_compilation`），做好后记进「高光视频」、清空待录片段。
/// 有场次没录成、停下或出错时，录好的片段留在草稿里，下次不用再录
#[tauri::command]
pub async fn start_compilation(app: AppHandle, camera: String, only_recorded: bool, lang: String) -> Result<(), String> {
    use crate::compilation as cmp;
    let (mut guard, draft) = RunGuard::acquire(app.clone(), 0, true, lang.clone())?;
    let draft = draft.expect("compilation acquire returns draft");
    *LAST_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let prepared = async {
        let (draft, settings, ff) = tauri::async_runtime::spawn_blocking(move || {
            let all = || draft.groups.iter().flat_map(|g| &g.clips);
            if all().next().is_none() || (only_recorded && !all().any(cmp::Piece::recorded)) {
                return Err(crate::uierr::key("err.noClips"));
            }
            // 只用已录的合成时只算录好的
            if all().filter(|c| !only_recorded || c.recorded()).map(cmp::Piece::duration).sum::<f32>() > cmp::MAX_SECS + 0.5 {
                return Err(crate::uierr::key("err.compilationTooLong"));
            }
            let settings = crate::settings::update(|s| {
                s.camera = camera;
            })?;
            let ffmpeg = settings.ffmpeg.trim();
            let ff = Ffmpeg::locate((!ffmpeg.is_empty()).then(|| std::path::Path::new(ffmpeg))).map_err(|_| crate::uierr::key("err.noFfmpeg"))?;
            Ok::<_, String>((draft, settings, ff))
        })
        .await
        .map_err(|e| e.to_string())??;
        // 要录的：还没录好的片段，按场次；片段序号是合集里的序号（从 1 连着数）
        let mut jobs = Vec::new();
        let mut n = 0;
        for g in &draft.groups {
            let mut selected = Vec::new();
            for c in &g.clips {
                n += 1;
                if !only_recorded && !c.recorded() {
                    selected.push(Selected { index: n, clip: c.clip(g.player), name: g.part_name(c) });
                }
            }
            if !selected.is_empty() {
                jobs.push((crate::matches::parsed(g.match_id).await?, g.player, selected, g.match_id));
            }
        }
        Ok::<_, String>((draft, settings, ff, jobs))
    }
    .await;
    let (draft, settings, ff, jobs) = match prepared {
        Ok(v) => v,
        Err(e) => {
            pipeline::applog::write("录制", &format!("合集没能开始：{e}"));
            return Err(e);
        }
    };

    cancel::reset();
    let p = settings.params();
    let n = crate::matches::naming(&lang);
    let out_dir = PathBuf::from(&settings.out_dir);
    let title = if draft.name.trim().is_empty() { cmp::default_name(n.lang).to_owned() } else { draft.name.trim().to_owned() };
    let name = cmp::file_name(&out_dir, &title, n.lang);
    let to_record: usize = jobs.iter().map(|j| j.2.len()).sum();
    let estimated_secs: f32 = jobs.iter().flat_map(|j| &j.2).map(|s| s.clip.estimated_seconds(&p)).sum::<f32>() + 30.0 * (jobs.len() as f32 - 1.0).max(0.0);
    let _ = app.emit("record-started", Started { clips: to_record, estimated_secs, videos: vec![name.clone()] });
    guard.mark_started(watch(&app));
    std::thread::spawn(move || {
        let host = AppHost { app: app.clone() };
        let started = std::time::Instant::now();
        let mut o = options(&settings, Vec::new());
        o.out = cmp::parts_dir(&out_dir);
        // 录好的片段要留到合成
        o.keep_parts = true;
        let refs: Vec<pipeline::Job> = jobs.iter().map(|(r, player, selected, _)| pipeline::Job { replay: r, player: *player, selected }).collect();
        let report = (!refs.is_empty()).then(|| pipeline::run_jobs(&host, &refs, &ff, &o));
        // 录好的写回草稿（按比赛、玩家、片段开始时间认）
        if let Some(report) = &report {
            keep_speed(report);
            let by_index: std::collections::HashMap<usize, (u64, usize, f32)> =
                jobs.iter().flat_map(|(_, player, selected, id)| selected.iter().map(move |s| (s.index, (*id, *player, s.clip.start())))).collect();
            let files: Vec<(u64, usize, f32, PathBuf)> = report
                .completed
                .iter()
                .zip(&report.files)
                .filter_map(|(i, f)| by_index.get(i).map(|&(id, player, start)| (id, player, start, f.clone())))
                .collect();
            cmp::set_files(&files);
        }
        let failed: Vec<FailedMatch> = report
            .iter()
            .flat_map(|r| &r.failed)
            .map(|f| FailedMatch { match_id: jobs[f.job].3, player: jobs[f.job].1, error: f.error.clone(), error_kind: f.kind })
            .collect();
        let mut cancelled = report.as_ref().and_then(|r| r.cancelled);
        let mut error = report.as_ref().and_then(|r| r.error.as_ref().map(|e| (format!("{e:#}"), pipeline::fail_kind(e))));

        // 合成：用到的片段按合集里的顺序（`only_recorded` 时没录好的不要）
        let draft = cmp::load();
        let used: Vec<(&cmp::Group, Vec<&cmp::Piece>)> =
            draft.groups.iter().map(|g| (g, g.clips.iter().filter(|c| c.recorded()).collect::<Vec<_>>())).filter(|(_, c)| !c.is_empty()).collect();
        let complete = draft.groups.iter().flat_map(|g| &g.clips).all(cmp::Piece::recorded);
        let mut made = None;
        let mut history_error = None;
        if cancelled.is_none() && error.is_none() && failed.is_empty() && (complete || only_recorded) && !used.is_empty() {
            let hero_name = |id: &str| n.heroes.get(id).cloned().unwrap_or_else(|| id.to_owned());
            let asset = |p: String| bundled_webp(&app, p);
            let mut files = Vec::new();
            let mut tags = Vec::new();
            for (g, pieces) in &used {
                tags.push((
                    files.len(),
                    media::intro::Card {
                        kind: String::new(),
                        hero: hero_name(&g.hero),
                        kda: String::new(),
                        player: Some(g.player_name.clone()).filter(|s| !s.trim().is_empty()),
                        render: asset(format!("img/heroes/renders/{}.webp", g.hero)),
                    },
                ));
                files.extend(pieces.iter().filter_map(|c| c.file.clone()));
            }
            let c = pipeline::Compilation {
                name: name.clone(),
                title: media::intro::Title {
                    label: match n.lang {
                        clips::Lang::Zh => "DOTA 2 合集",
                        clips::Lang::En => "DOTA 2 Compilation",
                    }
                    .into(),
                    name: title.clone(),
                    heroes: used.iter().map(|(g, _)| (asset(format!("img/heroes/{}.webp", g.hero)), hero_name(&g.hero))).collect(),
                },
                tags,
            };
            match pipeline::make_compilation(&host, &ff, &files, &c, settings.music().as_ref(), &out_dir) {
                Ok(file) => {
                    let m = cmp::Made {
                        time: crate::matches::now(),
                        name: title.clone(),
                        file: file.clone(),
                        matches: used.iter().map(|(g, pieces)| cmp::MadeMatch::new(g, pieces)).collect(),
                        clips: files.len(),
                    };
                    match cmp::add_made(m) {
                        Ok(()) => cmp::finished(),
                        // 记不下来就先不清空草稿：录好的片段还在，合集文件也在输出目录里；如实告诉界面
                        Err(e) => {
                            pipeline::applog::write("录制", &format!("合集做好了，但没能记进高光视频：{e}"));
                            history_error = Some(e);
                        }
                    }
                    made = Some(file);
                }
                Err(e) => match cancel::reason() {
                    Some(reason) => cancelled = Some(reason),
                    None => error = Some((format!("{e:#}"), pipeline::fail_kind(&e))),
                },
            }
        }
        let draft = cmp::load();
        let total = draft.groups.iter().map(|g| g.clips.len()).sum::<usize>();
        let game_quit = report.as_ref().is_some_and(|r| r.game_quit);
        let game_open = !game_quit && game::window::dota_window().is_ok() && (report.is_some() || GAME_OPEN.load(Ordering::SeqCst));
        GAME_OPEN.store(game_open, Ordering::SeqCst);
        let finished = Finished {
            match_id: 0,
            compilation: true,
            failed,
            history_error,
            files: made.iter().cloned().collect(),
            // 做好后草稿清空了，就当全部录完
            completed: if made.is_some() { (1..=used.iter().map(|(_, c)| c.len()).sum()).collect() } else { (1..=total).filter(|&i| piece_at(&draft, i).is_some_and(cmp::Piece::recorded)).collect() },
            selected: if made.is_some() { (1..=used.iter().map(|(_, c)| c.len()).sum()).collect() } else { (1..=total).collect() },
            cancelled: cancelled.map(|c| c.describe().to_owned()),
            error_kind: error.as_ref().and_then(|e| e.1),
            error: error.map(|e| e.0),
            elapsed_secs: started.elapsed().as_secs_f32(),
            out_dir: out_dir.to_string_lossy().into_owned(),
            game_open,
            speed: report.as_ref().and_then(|r| r.speed),
            products: usize::from(made.is_some()),
        };
        guard.finish(finished);
    });
    Ok(())
}

/// 合集里第 `i` 个片段（从 1 数）
fn piece_at(d: &crate::compilation::Draft, i: usize) -> Option<&crate::compilation::Piece> {
    d.groups.iter().flat_map(|g| &g.clips).nth(i.checked_sub(1)?)
}

/// 让录制用的游戏退出（导航栏的"退出"）；录制中禁止直接杀游戏
#[tauri::command(async)]
pub fn quit_game() -> Result<(), String> {
    if is_recording() {
        return Err(crate::uierr::key("err.alreadyRecording"));
    }
    game::netcon::send_once(2121, "quit").map_err(|e| format!("{e:#}"))?;
    GAME_OPEN.store(false, Ordering::SeqCst);
    Ok(())
}

/// 录制用的游戏还开着（录完留着的那个）。用户自己关掉游戏后变 false。导航栏定时问
#[tauri::command]
pub fn game_open() -> bool {
    if GAME_OPEN.load(Ordering::SeqCst) && game::window::dota_window().is_err() {
        GAME_OPEN.store(false, Ordering::SeqCst);
    }
    GAME_OPEN.load(Ordering::SeqCst)
}

/// 点了停止（进度窗或主窗口上）
#[tauri::command]
pub fn stop_recording(app: AppHandle) {
    cancel::request(Reason::Stop);
    cancel_pending_confirm(&app);
}

#[tauri::command]
pub fn is_recording() -> bool {
    ACTIVITY.load(Ordering::SeqCst) == ACT_RECORDING
}

/// 上一次录制的结果；还在录或者这次启动后没录过为 None。界面录完没收到 `record-finished` 时用（record.js）
#[tauri::command]
pub fn record_result() -> Option<Finished> {
    LAST_RESULT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_webp_counts() {
        let hero = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/img/heroes/renders/sven.webp")).unwrap();
        assert!(is_webp(&hero));
        // 找不到图时 Tauri 退回的首页
        let page = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/index.html")).unwrap();
        assert!(!is_webp(&page));
        assert!(!is_webp(b"RIFF"));
    }

    #[test]
    fn activity_state_machine_enforces_recording_and_update_mutex() {
        // 确保从空闲态开始并测试下载 -> 安装交接 -> 释放完整流转
        ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
        assert!(try_begin_update().is_ok());
        assert!(is_updating_download());
        assert_eq!(try_begin_update(), Err("updating"));

        mark_update_installing();
        assert!(!is_updating_download());
        assert_eq!(try_begin_update(), Err("updating"));

        end_update();
        assert_eq!(ACTIVITY.load(Ordering::SeqCst), ACT_IDLE);

        // 录制占用时拒绝更新
        ACTIVITY.store(ACT_RECORDING, Ordering::SeqCst);
        assert_eq!(try_begin_update(), Err("recording"));
        ACTIVITY.store(ACT_IDLE, Ordering::SeqCst);
    }
}
