//! 设置：存在 `%APPDATA%\dota2-highlight-recorder\settings.json`。读不到或缺项就用默认值。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::matches::Rules;

static LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// 输出目录
    pub out_dir: String,
    /// 录制画面大小："1080p"（以 1920×1080 启动游戏，比 2560×1600 录得快约一倍）或 "native"（跟游戏窗口一致）。
    /// 原先叫 resolution、可填任意大小、默认跟游戏窗口一致；2026-11 改成这两个选项、默认 1080p，旧值不再沿用
    pub capture: String,
    /// 镜头："hero_chase"（英雄一直在画面中间）或 "player_view"（还原玩家当时自己的镜头）。比赛页上选，记住上次的
    pub camera: String,
    /// 录完再拼一个集锦。比赛页底部"拼成集锦"勾没勾（2026-11-16 从设置页挪过去），记住上次的；新装默认勾上
    pub compile: bool,
    /// 界面语言："auto" 跟随系统，或 "zh-CN" / "en"
    pub language: String,
    /// 背景音乐："off"（无）或 "folder"（从 `music_dir` 里随机挑）。2026-12-07 定：先只做自定义，不带自带的音乐
    pub music: String,
    /// 放背景音乐的文件夹（含子文件夹）
    pub music_dir: String,
    /// 背景音乐的音量："low" / "mid" / "high"（`media::audio::MusicLevel`）
    pub music_volume: String,
    /// ffmpeg.exe 或所在目录；空 = 自动找（程序目录、环境变量 D2HR_FFMPEG、PATH）
    pub ffmpeg: String,
    /// 片段规则
    pub rules: Rules,
    /// 旧版存的：上次实测的录制速度（每秒墙钟录多少秒画面）。`measured_speeds` 还空着时用它
    pub measured_speed: Option<f32>,
    /// 最近几次实测的录制速度，旧的在前，最多 `KEEP_SPEEDS` 个。估录制耗时用（`speed`）
    pub measured_speeds: Vec<f32>,
}

/// 记最近几次的录制速度
const KEEP_SPEEDS: usize = 5;

impl Settings {
    /// 片段规则参数，录制速度用这台机器实测的
    pub fn params(&self) -> clips::Params {
        let mut p = self.rules.params();
        if let Some(speed) = self.speed() {
            p.speed = speed;
        }
        p
    }

    /// 估耗时用的录制速度：最近几次实测的中位数（偶数个取偏快的那个）。
    /// 原来只用上一次的，一次反常的慢录制就把下一次的预计带偏：2026-11-18 有一次 Steam 刚打开、
    /// 测出 0.17（平时 0.8 左右），下一次 4 分钟的录制预计成了 11 分多钟
    fn speed(&self) -> Option<f32> {
        if self.measured_speeds.is_empty() {
            return self.measured_speed;
        }
        let mut s = self.measured_speeds.clone();
        s.sort_by(f32::total_cmp);
        Some(s[s.len() / 2])
    }

    /// 记下这次实测的录制速度，只留最近 `KEEP_SPEEDS` 次
    pub fn add_speed(&mut self, speed: f32) {
        if self.measured_speeds.is_empty()
            && let Some(old) = self.measured_speed
        {
            self.measured_speeds.push(old);
        }
        self.measured_speeds.push(speed);
        let extra = self.measured_speeds.len().saturating_sub(KEEP_SPEEDS);
        self.measured_speeds.drain(..extra);
        self.measured_speed = Some(speed);
    }

    /// 这次录制的背景音乐；没开、文件夹不在或里面没有音乐时为 None
    pub fn music(&self) -> Option<media::audio::Music> {
        if self.music != "folder" || self.music_dir.trim().is_empty() {
            return None;
        }
        media::audio::Music::from_dir(Path::new(self.music_dir.trim()), media::audio::MusicLevel::from_key(&self.music_volume))
    }

    /// 录制时用的游戏窗口大小；None = 跟游戏窗口一致
    pub fn capture_size(&self) -> Option<(u32, u32)> {
        (self.capture != "native").then_some((1920, 1080))
    }
}

impl Default for Settings {
    fn default() -> Self {
        let videos = std::env::var("USERPROFILE").map(|h| PathBuf::from(h).join(r"Videos\d2hr")).unwrap_or_default();
        Settings {
            out_dir: videos.to_string_lossy().into_owned(),
            capture: "1080p".into(),
            camera: "hero_chase".into(),
            compile: true,
            language: "auto".into(),
            music: "off".into(),
            music_dir: String::new(),
            music_volume: "mid".into(),
            ffmpeg: String::new(),
            rules: Rules::default(),
            measured_speed: None,
            measured_speeds: Vec::new(),
        }
    }
}

/// 运行日志目录：`%APPDATA%\dota2-highlight-recorder\logs`
pub fn logs_dir() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|d| PathBuf::from(d).join("dota2-highlight-recorder").join("logs"))
}

fn path() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|d| PathBuf::from(d).join(r"dota2-highlight-recorder\settings.json"))
}

fn read_from(p: &Path) -> Option<Settings> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Settings>(&s).ok()).map(Settings::migrated)
}

fn read_strict(p: &Path) -> Result<Settings, String> {
    match std::fs::read_to_string(p) {
        Ok(s) => serde_json::from_str::<Settings>(&s)
            .map(Settings::migrated)
            .map_err(|e| crate::uierr::detail("err.saveSettings", format!("{}: {e}", p.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(crate::uierr::detail("err.saveSettings", format!("{}: {e}", p.display()))),
    }
}

fn write_atomic(p: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    // 先写临时文件再改名，写到一半退出也不会把整个设置文件截断清空
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| crate::uierr::detail("err.saveSettings", format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, p).map_err(|e| crate::uierr::detail("err.saveSettings", format!("{}: {e}", p.display())))
}

fn save_to(p: &Path, mut settings: Settings) -> Result<(), String> {
    // 实测录制速度由后端写入；ffmpeg 路径仅允许从磁盘配置文件或环境变量指定，防止前端 IPC 注入任意可执行路径
    match read_from(p) {
        Some(disk) => {
            settings.measured_speed = disk.measured_speed;
            settings.measured_speeds = disk.measured_speeds;
            settings.ffmpeg = disk.ffmpeg;
        }
        None => {
            settings.ffmpeg.clear();
        }
    }
    write_atomic(p, &settings)
}

/// 后端内部同步读取当前设置
pub fn current() -> Settings {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    path().and_then(|p| read_from(&p)).unwrap_or_default()
}

/// 持锁原子读改写设置：读盘出错（如文件损坏/杀软占用）时直接返回错误，绝不用默认值清空用户设置
pub fn update(f: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
    let p = path().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = read_strict(&p)?;
    f(&mut settings);
    write_atomic(&p, &settings)?;
    Ok(settings)
}

#[tauri::command(async)]
pub fn get_settings() -> Settings {
    current()
}

impl Settings {
    /// 旧版本存下的默认值换成新的：设置里总是存着整套片段规则，只改 `Params::default` 不会生效。
    /// 起点上限 2026-11-23 从 19 秒改成 8 秒，存着 19 的当成旧默认值
    fn migrated(mut self) -> Settings {
        if self.rules.max_lead == 19.0 {
            self.rules.max_lead = clips::Params::default().max_lead;
        }
        self
    }
}

#[tauri::command(async)]
pub fn save_settings(settings: Settings) -> Result<(), String> {
    let p = path().ok_or_else(|| crate::uierr::key("err.noAppData"))?;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_to(&p, settings)
}

/// 录制结束后由后端更新实测速度（持锁严格读改写，避免并发覆盖或读失败清空设置）
pub fn record_speed(speed: f32) -> Result<(), String> {
    update(|s| s.add_speed(speed)).map(drop)
}

/// 设置页背景音乐的「找到 N 首」：文件夹里（含子文件夹）能当背景音乐的文件有几个
#[tauri::command]
pub async fn music_count(dir: String) -> usize {
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        return 0;
    }
    tauri::async_runtime::spawn_blocking(move || media::audio::files(Path::new(&dir)).len()).await.unwrap_or(0)
}

/// 设置页「选择文件夹」：Windows 的选文件夹对话框，从 `start` 打开，挂在主窗口下面；取消时为 None。
/// 在独立短生命周期 STA 线程运行（避免 Tokio 工作线程已初始化为 MTA 导致 RPC_E_CHANGED_MODE），并防止并发双开
#[tauri::command]
pub async fn pick_folder(app: tauri::AppHandle, start: String) -> Option<String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::Manager;
    static PICKING: AtomicBool = AtomicBool::new(false);
    if PICKING.swap(true, Ordering::SeqCst) {
        return None;
    }
    struct PickGuard;
    impl Drop for PickGuard {
        fn drop(&mut self) {
            PICKING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = PickGuard;
    // 窗口句柄是裸指针，不能直接带到别的线程，先转成整数
    let owner = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map_or(0, |h| h.0 as isize);
    let start = start.trim().to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("folder-dialog".into()).spawn(move || {
        let _ = tx.send(folder_dialog(owner, &start));
    });
    tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten()).await.ok().flatten()
}

fn folder_dialog(owner: isize, start: &str) -> Option<String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH};
    use windows::core::HSTRING;
    // 对话框要在初始化过 COM（单线程套间）的线程上开；成功初始化了才配对地反初始化
    let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let picked = (|| -> windows::core::Result<String> {
        unsafe {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dlg.SetOptions(dlg.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            if !start.is_empty()
                && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None)
            {
                let _ = dlg.SetFolder(&item);
            }
            // 点了取消时 Show 返回错误（ERROR_CANCELLED）
            dlg.Show(HWND(owner as *mut _))?;
            let name = dlg.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            path.map_err(|_| windows::core::Error::empty())
        }
    })();
    if inited {
        unsafe { CoUninitialize() };
    }
    // 点了取消不记；别的错（对话框没开出来）记一笔
    const CANCELLED: windows::core::HRESULT = windows::core::HRESULT(0x8007_04C7_u32 as i32);
    picked.map_err(|e| if e.code() != CANCELLED { crate::log::app(&format!("选文件夹的对话框出错（COM 初始化 {inited}）：{e}")) }).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_slow_run_does_not_skew_the_speed() {
        // 旧设置只有上一次的速度：接着用，记新的时先把它放进列表
        let mut s = Settings { measured_speed: Some(0.8), ..Settings::default() };
        assert_eq!(s.speed(), Some(0.8));
        s.add_speed(0.17);
        assert_eq!(s.measured_speeds, vec![0.8, 0.17]);
        assert_eq!(s.speed(), Some(0.8));
        s.add_speed(0.78);
        assert_eq!(s.speed(), Some(0.78));
        for v in [0.82, 0.79, 0.81] {
            s.add_speed(v);
        }
        // 只留最近 5 次：最早的 0.8 被挤掉
        assert_eq!(s.measured_speeds, vec![0.17, 0.78, 0.82, 0.79, 0.81]);
        assert_eq!(s.speed(), Some(0.79));
    }

    #[test]
    fn no_speed_yet() {
        assert_eq!(Settings::default().speed(), None);
    }

    #[test]
    fn save_preserves_measured_speeds() {
        let dir = std::env::temp_dir().join(format!("d2hr-settings-test-{}", std::process::id()));
        let p = dir.join("settings.json");
        let mut initial = Settings::default();
        initial.add_speed(0.75);
        initial.add_speed(0.82);
        write_atomic(&p, &initial).unwrap();

        // 模拟前端用启动时的旧缓存（无实测速度）修改了语言并保存
        let stale = Settings { language: "en".into(), ..Settings::default() };
        save_to(&p, stale).unwrap();

        let after = read_from(&p).unwrap();
        assert_eq!(after.language, "en");
        assert_eq!(after.measured_speeds, vec![0.75, 0.82]);
        assert_eq!(after.measured_speed, Some(0.82));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_preserves_ffmpeg_and_strict_read_rejects_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("d2hr-settings-sec-{}", std::process::id()));
        let p = dir.join("settings.json");
        let initial = Settings { ffmpeg: r"C:\tools\ffmpeg.exe".into(), ..Settings::default() };
        write_atomic(&p, &initial).unwrap();

        // 前端试图把 ffmpeg 改成任意可执行文件：必须被忽略并保留磁盘原值
        let injected = Settings { ffmpeg: r"C:\Windows\System32\calc.exe".into(), language: "en".into(), ..Settings::default() };
        save_to(&p, injected).unwrap();
        let after = read_from(&p).unwrap();
        assert_eq!(after.ffmpeg, r"C:\tools\ffmpeg.exe");
        assert_eq!(after.language, "en");

        // 损坏的设置文件不能被 read_strict 当成默认值覆盖
        std::fs::write(&p, "{bad json").unwrap();
        assert!(read_strict(&p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
