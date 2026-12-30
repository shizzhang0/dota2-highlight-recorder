//! 本地文件路径安全校验与 Windows Shell 安全打开/选中辅助。
//!
//! Windows 上 `std::fs::canonicalize` 返回 `\\?\C:\...` 逐字路径，直接交给
//! `ShellExecuteW`、`ILCreateFromPathW`、`SHFileOperationW` 或 `ffmpeg` 会出错，
//! 且与 `history.json` 里保存的普通 `C:\...` 路径不等。这里统一规范化、拒绝 UNC，
//! 并在传给 Win32 Shell / FFmpeg 前剥离 `\\?\` 前缀。

use std::path::{Component, Path, PathBuf, Prefix};

/// 拒绝 UNC 路径（`\\server\share`、`\\?\UNC\...`、`//server/...`）及设备前缀
pub fn reject_unc(p: &Path) -> Result<(), String> {
    let raw = p.to_string_lossy();
    if raw.trim().is_empty() || raw.starts_with(r"\\?\UNC\") || raw.starts_with(r"\\.\") || raw.starts_with("//") {
        return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": raw })));
    }
    if let Some(Component::Prefix(pre)) = p.components().next() {
        match pre.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
            _ => return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": raw }))),
        }
    }
    Ok(())
}

/// 剥离 Windows `\\?\` 逐字盘符前缀（`\\?\C:\a` -> `C:\a`），保留其余路径不变
pub fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// 校验已存在的本地路径：拒绝 UNC、canonicalize 解析符号链接与 `..`，再剥离 `\\?\` 供 Win32/FFmpeg 使用
pub fn normalize_existing(p: &Path) -> Result<PathBuf, String> {
    reject_unc(p)?;
    let canon = std::fs::canonicalize(p)
        .map_err(|_| crate::uierr::with("err.fileMissing", serde_json::json!({ "path": p.to_string_lossy() })))?;
    reject_unc(&canon)?;
    Ok(strip_verbatim(&canon))
}

fn normalized_key(p: &Path) -> String {
    let base = std::fs::canonicalize(p).unwrap_or_else(|_| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    let s = strip_verbatim(&base).to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

/// Windows 大小写无关的路径等价比较（优先比较规范化绝对路径，兼容不存在的失效记录路径）
pub fn same_path(a: &Path, b: &Path) -> bool {
    normalized_key(a) == normalized_key(b)
}

/// 路径是否属于允许访问的视频（位于当前 `out_dir` 下，或登记在 `history.json` / `compilations.json` 中）
pub fn is_tracked_video(canon: &Path) -> bool {
    let out_dir = crate::settings::current().out_dir;
    if !out_dir.trim().is_empty() {
        let out_key = normalized_key(Path::new(out_dir.trim()));
        let file_key = normalized_key(canon);
        if file_key == out_key || file_key.starts_with(&format!("{out_key}\\")) {
            return true;
        }
    }
    crate::history::tracked_files().iter().any(|p| same_path(p, canon))
        || crate::compilation::tracked_files().iter().any(|p| same_path(p, canon))
}

/// 用系统默认程序安全打开本地文件或目录（`ShellExecuteW` "open"，避免 `explorer` 参数注入）
pub fn shell_open(p: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let clean = strip_verbatim(p);
    let target = HSTRING::from(clean.as_os_str());
    let ret = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    if (ret.0 as isize) <= 32 {
        return Err(format!("打开失败（错误码 {}）：{}", ret.0 as isize, clean.display()));
    }
    Ok(())
}

/// 在资源管理器中打开目录或精准选中文件（文件使用独立 STA 线程调 `SHOpenFolderAndSelectItems`，支持含逗号路径）
pub fn reveal_in_explorer(p: &Path) -> Result<(), String> {
    let clean = normalize_existing(p)?;
    if clean.is_dir() {
        return shell_open(&clean);
    }
    if !clean.is_file() {
        return Err(crate::uierr::with("err.fileMissing", serde_json::json!({ "path": p.to_string_lossy() })));
    }
    // SHOpenFolderAndSelectItems 需要 COM STA：独立短线程保证不与 Tokio MTA 工作线程冲突
    std::thread::spawn(move || -> Result<(), String> {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
        use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
        use windows::core::HSTRING;

        let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let res = (|| -> Result<(), String> {
            let wide = HSTRING::from(clean.as_os_str());
            let pidl = unsafe { ILCreateFromPathW(&wide) };
            if pidl.is_null() {
                return Err(format!("定位文件失败：{}", clean.display()));
            }
            let hr = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
            unsafe { ILFree(Some(pidl)) };
            hr.map_err(|e| format!("打开资源管理器失败：{e}"))
        })();
        if inited {
            unsafe { CoUninitialize() };
        }
        res
    })
    .join()
    .map_err(|_| "打开资源管理器线程异常".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_unc_and_strip_verbatim_behave_correctly() {
        assert!(reject_unc(Path::new(r"\\evil\share\a.mp4")).is_err());
        assert!(reject_unc(Path::new(r"\\?\UNC\evil\share\a.mp4")).is_err());
        assert!(reject_unc(Path::new("//evil/share/a.mp4")).is_err());
        assert!(reject_unc(Path::new(r"C:\Videos\a.mp4")).is_ok());
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\Videos\a.mp4")), PathBuf::from(r"C:\Videos\a.mp4"));
        assert!(same_path(Path::new(r"C:\Videos\Test.mp4"), Path::new(r"c:/videos/test.mp4")));
    }
}
