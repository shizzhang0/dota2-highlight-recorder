//! 调用 ffmpeg 裁剪、拼接导出的视频，全部流复制，不重新编码。
//!
//! 剪辑工具导出的 mp4 是 H.264 + AAC，每 1 秒一个关键帧（第一个在 1/60 秒处，之后每整秒一个，
//! 2026-10-22 用 ffprobe 看的），所以按整秒裁掉两头多留的部分可以直接切在关键帧上。

use std::path::{Path, PathBuf};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Ffmpeg {
    exe: PathBuf,
}

impl Ffmpeg {
    /// 找 ffmpeg：先用给定路径（文件或所在目录），再找程序自己所在的目录（安装包附带的放这里），
    /// 再看环境变量 `D2HR_FFMPEG`，最后在 PATH 里找
    pub fn locate(given: Option<&Path>) -> Result<Ffmpeg> {
        if given.is_none()
            && let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
        {
            for exe in [dir.join("ffmpeg.exe"), dir.join("ffmpeg").join("ffmpeg.exe")] {
                if exe.is_file() {
                    return Ok(Ffmpeg { exe });
                }
            }
        }
        let from_env = std::env::var_os("D2HR_FFMPEG")
            .filter(|v| !v.to_string_lossy().trim().is_empty())
            .map(PathBuf::from);
        if let Some(p) = given.map(Path::to_path_buf).or(from_env) {
            let exe = if p.is_dir() { p.join("ffmpeg.exe") } else { p.clone() };
            if exe.is_file() {
                return Ok(Ffmpeg { exe });
            }
            bail!("找不到 ffmpeg：{}", p.display());
        }
        let in_path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
            .map(|d| d.join("ffmpeg.exe"))
            .find(|p| p.is_file());
        match in_path {
            Some(exe) => Ok(Ffmpeg { exe }),
            None => bail!("找不到 ffmpeg。用 --ffmpeg 指定 ffmpeg.exe 或它所在的目录，或者设环境变量 D2HR_FFMPEG"),
        }
    }

    /// 带公共参数的 ffmpeg 命令：不弹黑色控制台窗口（桌面应用里调用时），只输出错误，覆盖已有文件
    pub(crate) fn command(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.creation_flags(CREATE_NO_WINDOW).args(["-hide_banner", "-loglevel", "error", "-y"]);
        cmd
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<()> {
        let out = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("运行不了 {}", self.exe.display()))?;
        if !out.status.success() {
            bail!("ffmpeg 出错：{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// 从视频第 `at` 秒取一帧，缩到 `width` 像素宽，存成 JPEG（"已录视频"的缩略图）
    pub fn thumbnail(&self, video: &Path, at: f32, width: u32, out: &Path) -> Result<()> {
        let (at, scale) = (format!("{at:.2}"), format!("scale={width}:-2"));
        let (video, out) = (video.to_string_lossy(), out.to_string_lossy());
        self.run(&["-ss", &at, "-i", &video, "-frames:v", "1", "-vf", &scale, "-q:v", "4", &out])
    }

    /// 按顺序首尾相接拼成一个文件。各段编码参数必须一样
    pub fn concat(&self, inputs: &[PathBuf], out: &Path) -> Result<()> {
        if inputs.is_empty() {
            bail!("没有要拼接的片段");
        }
        if inputs.len() == 1 {
            std::fs::copy(&inputs[0], out)?;
            return Ok(());
        }
        // concat 分离器的列表文件：输入路径转绝对路径，避免按列表所在目录相对解析；使用唯一临时文件名，绝不覆盖 <out>.txt
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stem = out.file_stem().and_then(|s| s.to_str()).unwrap_or("concat");
        let list = out.with_file_name(format!("{stem}.concat.{}.{n}.txt", std::process::id()));
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let mut text = String::new();
        for p in inputs {
            let abs = std::path::absolute(p).with_context(|| format!("片段路径无效：{}", p.display()))?;
            text += &format!("file '{}'\n", abs.to_string_lossy().replace('\\', "/").replace('\'', r"'\''"));
        }
        std::fs::write(&list, text)?;
        let _clean = Clean(list.clone());
        let (l, o) = (list.to_string_lossy(), out.to_string_lossy());
        self.run(&["-f", "concat", "-safe", "0", "-i", &l, "-c", "copy", "-movflags", "+faststart", &o])
    }
}
