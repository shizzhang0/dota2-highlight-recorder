//! 边录边编码：游戏用 `startmovie` 一帧一帧写出图片，我们把每帧的像素直接喂给 ffmpeg 的标准输入编码成 H.264，
//! 编完一帧就可以删掉那张图，临时空间只占几帧。声音是游戏录完才写好的 WAV，最后再合进去。
//!
//! 编码器优先用显卡（NVIDIA NVENC、AMD AMF、Intel QSV），都不能用时退回 CPU（x264）。
//! 2026-11-06 实测（RTX 5070 Ti Laptop）：NVENC 编 2560×1600 每秒 118 帧、1080p 每秒 233 帧，远快于游戏出帧。

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::JoinHandle;

use anyhow::{Context, Result, bail};

use crate::audio;
use crate::ffmpeg::Ffmpeg;

/// H.264 编码器
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Nvenc,
    Amf,
    Qsv,
    X264,
}

impl Codec {
    /// 按优先顺序
    const ALL: [Codec; 4] = [Codec::Nvenc, Codec::Amf, Codec::Qsv, Codec::X264];

    pub fn name(self) -> &'static str {
        match self {
            Codec::Nvenc => "h264_nvenc",
            Codec::Amf => "h264_amf",
            Codec::Qsv => "h264_qsv",
            Codec::X264 => "libx264",
        }
    }

    /// 画质参数：按质量定码率（画面复杂时码率高），再封个顶。数值是起点，实测画质后再调
    pub(crate) fn quality_args(self) -> &'static [&'static str] {
        match self {
            Codec::Nvenc => &["-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", "21", "-b:v", "0", "-maxrate", "25M", "-bufsize", "50M"],
            Codec::Amf => &["-quality", "quality", "-rc", "qvbr", "-qvbr_quality_level", "23", "-maxrate", "25M"],
            Codec::Qsv => &["-preset", "slower", "-global_quality", "23", "-maxrate", "25M"],
            Codec::X264 => &["-preset", "veryfast", "-crf", "20", "-maxrate", "25M", "-bufsize", "50M"],
        }
    }
}

const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// 喂给编码器的画面
#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    /// 每秒帧数
    pub fps: u32,
    /// 图片是从下往上存的（TGA 默认如此），编码时上下翻转
    pub bottom_up: bool,
}

/// 编码进程怎么跑（2026-11-07 第一次完整实测：边录边编码时游戏出帧从每秒 86 帧掉到 37 帧，用这两项对比找原因）
#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeHow {
    /// 在 CPU 上把 BGRA 转成 YUV 再交给编码器（不设时 NVENC 在显卡上转）
    pub cpu_convert: bool,
    /// 编码进程用"低于正常"的优先级
    pub low_priority: bool,
}

impl Ffmpeg {
    /// 第一个能用的 H.264 编码器：编一帧小画面试试（显卡编码器在 ffmpeg 里列着，不代表这台机器的显卡支持）
    pub fn pick_codec(&self) -> Codec {
        for codec in Codec::ALL {
            let ok = self
                .command()
                .args(["-f", "lavfi", "-i", "color=black:s=256x256:r=60", "-frames:v", "2", "-c:v", codec.name(), "-f", "null", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                return codec;
            }
        }
        Codec::X264
    }

    /// 开一个编码进程：从标准输入收 `f` 描述的 BGRA 像素，编成 H.264 写到 `out`（没有声音）
    pub fn encoder(&self, codec: Codec, f: Format, out: &Path, how: EncodeHow) -> Result<Encoder> {
        let size = format!("{}x{}", f.width, f.height);
        let rate = f.fps.to_string();
        let gop = f.fps.to_string();
        let mut cmd = self.command();
        if how.low_priority {
            // 游戏在同一台机器上逐帧渲染，编码别跟它抢 CPU
            cmd.creation_flags(crate::ffmpeg::CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &size, "-framerate", &rate, "-i", "-"]);
        if f.bottom_up {
            // 翻转只是倒着读每行，不拷贝像素
            cmd.args(["-vf", "vflip"]);
        }
        // 每秒一个关键帧：之后按秒裁剪、拼接都能直接流复制
        cmd.args(["-c:v", codec.name()]).args(codec.quality_args()).args(["-g", &gop, "-an"]);
        // NVENC 能直接收 BGRA、在显卡上转成 YUV；不指定输出像素格式就不会先在 CPU 上转一遍
        if how.cpu_convert || codec != Codec::Nvenc {
            cmd.args(["-pix_fmt", "yuv420p"]);
        }
        cmd.arg(out).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = cmd.spawn().context("启动不了 ffmpeg 编码")?;
        let stdin = child.stdin.take().context("拿不到 ffmpeg 的标准输入")?;
        // 另起线程收 stderr，免得管道写满把 ffmpeg 卡住
        let mut stderr = child.stderr.take().context("拿不到 ffmpeg 的错误输出")?;
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        Ok(Encoder { child, stdin: Some(stdin), errors: Some(errors), frame_bytes: f.width as usize * f.height as usize * 4, frames: 0 })
    }

    /// 把 `video`（只有画面）和 `audio`（WAV）合成 `out`：画面原样复制，声音编成 AAC。
    /// `audio_skip`：声音开头跳过这么多秒（画面开头丢掉的那段，声音也要去掉）
    pub fn mux_audio(&self, video: &Path, audio: &Path, audio_skip: f32, out: &Path) -> Result<()> {
        let (v, a, o) = (video.to_string_lossy(), audio.to_string_lossy(), out.to_string_lossy());
        let skip = format!("{audio_skip:.3}");
        self.run(&[
            "-i", &v, "-ss", &skip, "-i", &a, "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-shortest", "-movflags",
            "+faststart", &o,
        ])
    }

    /// WAV 的平均音量（dB）；全静音约 -91
    pub fn mean_volume(&self, audio: &Path) -> Result<f32> {
        let out = self
            .command()
            .args(["-loglevel", "info", "-i"])
            .arg(audio)
            .args(["-af", "volumedetect", "-f", "null", "-"])
            .stdin(Stdio::null())
            .output()
            .context("运行不了 ffmpeg")?;
        let text = String::from_utf8_lossy(&out.stderr);
        text.lines()
            .find_map(|l| l.split("mean_volume:").nth(1))
            .and_then(|v| v.trim().trim_end_matches("dB").trim().parse().ok())
            .context("ffmpeg 没给出音量")
    }

    /// 把录好的片段做成成品（集锦、单个时刻）：片段之间交叉溶解，开头从黑场淡入、结尾淡出到黑场，声音跟着画面。
    /// 要重新编码一遍（流复制做不了过渡），编码器和画质跟录制时一样。2026-11-23 定：照完美时刻的做法，
    /// 他们的集锦片段之间约 0.3 秒交叉溶解、首尾约 0.5 秒黑场（逐帧看过一条他们的击杀集锦）
    /// `inputs`：每段的文件，和只取它的哪一截（文件里从第几秒到第几秒，None = 整段）。
    /// `layers`：叠在上面的卡片（片头、合集的换场标签，`intro::Layer`），按各自那一段在成品里的开头算时间；
    /// 成品太短（`intro::MIN_VIDEO`）时都不加。
    /// `music`：背景音乐（`audio::Music`），按顺序试，用第一首量得出响度的；返回用了哪一首。
    /// 声音整体调到 `audio::TARGET_LUFS`（2026-12-07 起，有没有背景音乐都调），先单独过一遍声音量出响度，几秒钟；
    /// 有音乐时游戏声音和音乐按 `MusicLevel::targets` 分。
    /// `on_progress(已编码秒数, 成品总秒数)` 大约每半秒调一次（ffmpeg 的 `-progress`），返回 false 就结束 ffmpeg、返回错误
    /// （2026-12-07 起：录制页「生成视频」这一步显示真实进度，也能在这一步停止）
    pub fn compile(
        &self,
        codec: Codec,
        inputs: &[(PathBuf, Option<(f32, f32)>)],
        layers: &[crate::intro::Layer],
        music: Option<&audio::Music>,
        out: &Path,
        on_progress: &mut dyn FnMut(f64, f64) -> bool,
    ) -> Result<Option<PathBuf>> {
        if inputs.is_empty() {
            bail!("没有输入片段");
        }
        let mut cuts = Vec::with_capacity(inputs.len());
        let mut sizes = Vec::with_capacity(inputs.len());
        let mut has_audio = Vec::with_capacity(inputs.len());
        for (p, range) in inputs {
            // 画面和声音轨长短差几十毫秒，截得比总时长短一点，按同一个长度截，过渡的起点才算得准、声画不错位
            let end = crate::mp4_duration(p)? - 0.05;
            if !end.is_finite() || end <= 0.05 {
                bail!("片段时长无效：{}", p.display());
            }
            let (a, b) = clamp_range(*range, end)?;
            cuts.push((a, b - a));
            sizes.push(crate::mp4_video_size(p)?);
            has_audio.push(crate::mp4_has_audio(p).unwrap_or(true));
        }
        let total = total_length(&cuts);
        let layers = if total >= crate::intro::MIN_VIDEO { layers } else { &[] };
        let (target_w, target_h) = sizes[0];
        let normalize_video = sizes.iter().any(|&s| s != (target_w, target_h)).then_some((target_w, target_h));
        let h = if layers.is_empty() { 1080 } else { target_h };
        let starts = part_starts(&cuts);
        let placed: Vec<(f64, f64)> = layers.iter().map(|l| (starts[l.part.min(starts.len() - 1)], l.hide_at)).collect();

        if !on_progress(0.0, total) {
            bail!("生成视频时停下了");
        }
        // 游戏声音拼好后有多响；量不出来（没有声音）就不调；响度扫描期间同样响应取消
        let (sound, game) = game_sound_with(&cuts, &has_audio);
        let measured = if has_audio.iter().any(|&a| a) {
            self.loudness_cancellable(
                |c| {
                    for (p, _) in inputs {
                        c.arg("-i").arg(p);
                    }
                    c.args(["-filter_complex", &format!("{sound}[{game}]{}[m]", audio::MEASURE), "-map", "[m]"]);
                },
                || on_progress(0.0, total),
            )?
        } else {
            None
        };
        // 背景音乐：从成品开头那么长的一截量响度；坏文件、没有声音的跳过，最多试 3 首
        let mut track = None;
        if let Some(m) = music {
            for t in m.tracks.iter().take(3) {
                if !on_progress(0.0, total) {
                    bail!("生成视频时停下了");
                }
                if let Some(i) = self.loudness_cancellable(
                    |c| {
                        c.args(["-t", &format!("{total:.3}"), "-i"]).arg(t).args(["-vn", "-af", audio::MEASURE]);
                    },
                    || on_progress(0.0, total),
                )? {
                    track = Some((t.clone(), audio::gain_to(m.level.targets().1, i)));
                    break;
                }
            }
        }
        let game_target = match (&track, music) {
            (Some(_), Some(m)) => m.level.targets().0,
            _ => audio::TARGET_LUFS,
        };
        let game_gain = measured.map_or(0.0, |i| audio::gain_to(game_target, i));

        let graph = compile_graph_full(&cuts, &has_audio, normalize_video, &placed, h, game_gain, track.as_ref().map(|(_, g)| *g));
        // 先写同目录临时文件，成功后再原子改名到 out；取消或出错时 Drop 守卫自动删掉半成品
        let tmp_out = temp_mp4_path(out);
        struct RemoveOnDrop(Option<PathBuf>);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                if let Some(p) = self.0.take() {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        let mut guard = RemoveOnDrop(Some(tmp_out.clone()));

        let mut cmd = self.command();
        cmd.creation_flags(crate::ffmpeg::CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        // 进度一行一个「键=值」写到标准输出；-nostats 免得错误输出里混进进度
        cmd.args(["-progress", "pipe:1", "-nostats"]);
        for (p, _) in inputs {
            cmd.arg("-i").arg(p);
        }
        for (l, &(at, _)) in layers.iter().zip(&placed) {
            // 一张图循环成几秒的画面，60 帧让淡入淡出、滑动够顺；截到剩余视频时长以内，免得短结尾片段后多出一截黑屏
            let dur = crate::intro::layer_secs(l.hide_at).min((total - at).max(0.05));
            cmd.args(["-loop", "1", "-framerate", "60", "-t", &format!("{dur:.2}"), "-i"]).arg(l.png);
        }
        if let Some((t, _)) = &track {
            // 音乐是最后一个输入，不够长就从头再放（滤镜图里截到成品那么长）
            cmd.args(["-stream_loop", "-1", "-i"]).arg(t);
        }
        cmd.args(["-filter_complex", &graph, "-map", "[v]", "-map", "[a]", "-c:v", codec.name()])
            .args(codec.quality_args())
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
            .arg(&tmp_out)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().context("运行不了 ffmpeg")?;
        // 另起线程收 stderr，免得管道写满把 ffmpeg 卡住
        let mut stderr = child.stderr.take().context("拿不到 ffmpeg 的错误输出")?;
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let stdout = child.stdout.take().context("拿不到 ffmpeg 的标准输出")?;
        let mut stopped = false;
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(secs) = progress_secs(&line)
                && !on_progress(secs.min(total), total)
            {
                stopped = true;
                let _ = child.kill();
                break;
            }
        }
        let status = child.wait().context("等 ffmpeg 结束失败")?;
        let msg = errors.join().unwrap_or_default();
        if stopped {
            bail!("生成视频时停下了");
        }
        if !status.success() {
            bail!("ffmpeg 生成视频出错：{}", msg.trim());
        }
        // Windows 上 std::fs::rename 底层为 MOVEFILE_REPLACE_EXISTING，直接原子替换目标文件
        std::fs::rename(&tmp_out, out).with_context(|| format!("写成品失败：{}", out.display()))?;
        guard.0 = None;
        Ok(track.map(|(t, _)| t))
    }

    /// 整体响度（LUFS），支持通过 `keep_going` 及时取消：`false` 时立刻结束 ffmpeg 并返回错误
    fn loudness_cancellable(&self, set_up: impl FnOnce(&mut Command), mut keep_going: impl FnMut() -> bool) -> Result<Option<f64>> {
        let mut cmd = self.command();
        cmd.creation_flags(crate::ffmpeg::CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        // loudnorm 的测量结果按 info 级别打印
        cmd.args(["-loglevel", "info", "-nostats"]);
        set_up(&mut cmd);
        cmd.args(["-f", "null", "-"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let Ok(mut child) = cmd.spawn() else { return Ok(None) };
        let Some(mut stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        };
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let text = reader.join().unwrap_or_default();
                    return Ok(status.success().then(|| audio::parse_loudness(&text)).flatten());
                }
                Ok(None) => {
                    if !keep_going() {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = reader.join();
                        bail!("生成视频时停下了");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Ok(None);
                }
            }
        }
    }
}

fn clamp_range(range: Option<(f32, f32)>, end: f64) -> Result<(f64, f64)> {
    let (a, b) = match range {
        None => (0.0, end),
        Some((a, b)) => {
            if !a.is_finite() || !b.is_finite() {
                bail!("裁剪区间无效：({a}, {b})");
            }
            let a = (a as f64).clamp(0.0, end);
            let b = (b as f64).clamp(a, end);
            (a, b)
        }
    };
    if b - a < 0.05 {
        bail!("裁剪后的片段长度不足（{a:.2}..{b:.2}）");
    }
    Ok((a, b))
}

fn temp_mp4_path(out: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stem = out.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    out.with_file_name(format!("{stem}.tmp.{}.{n}.mp4", std::process::id()))
}

/// ffmpeg `-progress` 的一行里已经编了多少秒（`out_time_us=…`，微秒）；别的行、还没有值（N/A）时返回 None。
/// 刚开始可能是负数，按 0 算
fn progress_secs(line: &str) -> Option<f64> {
    let us: f64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    Some((us / 1e6).max(0.0))
}

/// 片段之间交叉溶解的秒数
pub const CROSSFADE: f64 = 0.3;
/// 开头淡入、结尾淡出的秒数
pub const FADE: f64 = 0.5;

/// 溶解的秒数：片段都有好几秒；万一有很短的，溶解不超过它的三分之一
fn crossfade(cuts: &[(f64, f64)]) -> f64 {
    cuts.iter().fold(CROSSFADE, |m, c| m.min(c.1 / 3.0))
}

/// 拼好后的总长（秒）：每次溶解重叠掉一段
fn total_length(cuts: &[(f64, f64)]) -> f64 {
    cuts.iter().map(|c| c.1).sum::<f64>() - crossfade(cuts) * cuts.len().saturating_sub(1) as f64
}

/// 每段在成品里从第几秒开始（和前一段的溶解也从这里开始）
fn part_starts(cuts: &[(f64, f64)]) -> Vec<f64> {
    let x = crossfade(cuts);
    let mut at = 0.0;
    cuts.iter()
        .map(|c| {
            let start = at;
            at += c.1 - x;
            start
        })
        .collect()
}

/// 各段的游戏声音截好、交叉淡入淡出拼起来（还没调响度、没有首尾淡入淡出），返回滤镜图和拼好的标签。
/// 无音轨的片段用等长静音替代，避免 `[{i}:a]` 报错
fn game_sound_with(cuts: &[(f64, f64)], has_audio: &[bool]) -> (String, String) {
    let x = crossfade(cuts);
    let mut g = String::new();
    for (i, (from, l)) in cuts.iter().enumerate() {
        if has_audio.get(i).copied().unwrap_or(true) {
            let to = from + l;
            g += &format!("[{i}:a]atrim=start={from:.3}:end={to:.3},asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo[a{i}];");
        } else {
            g += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={l:.3},asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo[a{i}];");
        }
    }
    let mut a = "a0".to_string();
    for i in 1..cuts.len() {
        g += &format!("[{a}][a{i}]acrossfade=d={x:.3}[xa{i}];");
        a = format!("xa{i}");
    }
    (g, a)
}

#[cfg(test)]
fn compile_graph(cuts: &[(f64, f64)], layers: &[(f64, f64)], h: u32, game_gain: f64, music_gain: Option<f64>) -> String {
    let all_audio = vec![true; cuts.len()];
    compile_graph_full(cuts, &all_audio, None, layers, h, game_gain, music_gain)
}

/// `compile` 的滤镜图。当输入分辨率不一致时 `normalize_video` 给出统一宽高，避免 `xfade` 报错；
/// 分辨率一致且均有音轨时与原滤镜图完全一致
fn compile_graph_full(
    cuts: &[(f64, f64)],
    has_audio: &[bool],
    normalize_video: Option<(u32, u32)>,
    layers: &[(f64, f64)],
    h: u32,
    game_gain: f64,
    music_gain: Option<f64>,
) -> String {
    let lens: Vec<f64> = cuts.iter().map(|c| c.1).collect();
    let x = crossfade(cuts);
    let mut g = String::new();
    for (i, (from, l)) in cuts.iter().enumerate() {
        let to = from + l;
        // 合集开头的标题卡是另外做的视频，像素宽高比统一成 1，免得溶解时对不上；多分辨率混合时缩放到统一画布并对齐 60fps
        let norm = match normalize_video {
            Some((w, vh)) => format!(",scale={w}:{vh}:force_original_aspect_ratio=decrease,pad={w}:{vh}:(ow-iw)/2:(oh-ih)/2,fps=60"),
            None => String::new(),
        };
        g += &format!("[{i}:v]trim=start={from:.3}:end={to:.3},setpts=PTS-STARTPTS,settb=AVTB{norm},format=yuv420p,setsar=1[v{i}];");
    }
    let mut v = "v0".to_string();
    let mut total = lens[0];
    for (i, l) in lens.iter().enumerate().skip(1) {
        let offset = total - x;
        g += &format!("[{v}][v{i}]xfade=transition=fade:duration={x:.3}:offset={offset:.3}[xv{i}];");
        v = format!("xv{i}");
        total += l - x;
    }
    for (k, (at, hide_at)) in layers.iter().enumerate() {
        let out = format!("iv{k}");
        g += &crate::intro::overlay_graph(cuts.len() + k, &v, &out, h, *at, *hide_at);
        v = out;
    }
    let f = FADE.min(total / 4.0);
    let out_at = total - f;
    g += &format!("[{v}]fade=t=in:st=0:d={f:.3},fade=t=out:st={out_at:.3}:d={f:.3}[v];");
    let (sound, a) = game_sound_with(cuts, has_audio);
    g += &sound;
    let music_input = cuts.len() + layers.len();
    g += &audio::tail_graph(&a, game_gain, music_gain.map(|m| (music_input, m)), total, f);
    g
}

/// 正在编码的 ffmpeg 进程
pub struct Encoder {
    child: Child,
    stdin: Option<ChildStdin>,
    errors: Option<JoinHandle<String>>,
    frame_bytes: usize,
    frames: u64,
}

impl Encoder {
    /// 喂一帧 BGRA 像素。ffmpeg 编得慢时这里会等（管道满了）
    pub fn write(&mut self, bgra: &[u8]) -> Result<()> {
        if bgra.len() != self.frame_bytes {
            bail!("这一帧 {} 字节，应该是 {} 字节（画面大小变了？）", bgra.len(), self.frame_bytes);
        }
        let stdin = self.stdin.as_mut().context("编码已经结束")?;
        if let Err(e) = stdin.write_all(bgra) {
            // 多半是 ffmpeg 自己出错退出了，把它的错误信息带上
            let _ = self.stdin.take();
            let _ = self.child.wait();
            let msg = self.errors.take().and_then(|h| h.join().ok()).unwrap_or_default();
            bail!("往 ffmpeg 写画面失败（{e}）：{}", msg.trim());
        }
        self.frames += 1;
        Ok(())
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// 关掉输入、等 ffmpeg 写完文件，返回编了几帧
    pub fn finish(mut self) -> Result<u64> {
        drop(self.stdin.take());
        let status = self.child.wait().context("等 ffmpeg 结束失败")?;
        let msg = self.errors.take().and_then(|h| h.join().ok()).unwrap_or_default();
        if !status.success() {
            bail!("ffmpeg 编码出错：{}", msg.trim());
        }
        Ok(self.frames)
    }
}

impl Drop for Encoder {
    /// 出错提前放弃时别留下 ffmpeg 进程
    fn drop(&mut self) {
        if self.stdin.take().is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_offsets() {
        // 9.95 + 7.95 + 5.95 秒：溶解在 9.65、17.3 处开始，总长 23.25，淡出从 22.75 开始
        let g = compile_graph(&[(0.0, 9.95), (0.0, 7.95), (2.0, 5.95)], &[], 1080, 0.0, None);
        assert!(g.contains("[2:v]trim=start=2.000:end=7.950,"), "{g}");
        assert!(g.contains("[v0][v1]xfade=transition=fade:duration=0.300:offset=9.650[xv1]"), "{g}");
        assert!(g.contains("[xv1][v2]xfade=transition=fade:duration=0.300:offset=17.300[xv2]"), "{g}");
        assert!(g.contains("[xa1][a2]acrossfade=d=0.300[xa2]"), "{g}");
        assert!(g.contains("[xa2]volume=0.00dB,"), "{g}");
        assert!(g.ends_with("afade=t=in:st=0:d=0.500,afade=t=out:st=22.750:d=0.500[a]"), "{g}");
    }

    #[test]
    fn progress_line() {
        assert_eq!(progress_secs("out_time_us=49250000"), Some(49.25));
        assert_eq!(progress_secs("out_time_us=-9223372036854775807"), Some(0.0));
        assert_eq!(progress_secs("out_time_us=N/A"), None);
        assert_eq!(progress_secs("out_time_ms=49250000"), None);
        assert_eq!(progress_secs("progress=continue"), None);
    }

    #[test]
    fn graph_one_part() {
        // 只有一段：没有溶解，只有首尾淡入淡出
        let g = compile_graph(&[(0.0, 12.0)], &[], 1080, 0.0, None);
        assert!(!g.contains("xfade"), "{g}");
        assert!(g.contains("[v0]fade=t=in:st=0:d=0.500,fade=t=out:st=11.500:d=0.500[v]"), "{g}");
    }

    #[test]
    fn graph_intro() {
        // 两段：片头图层是第 3 个输入（序号 2），叠在溶解之后、淡入淡出之前；1440 高时滑 120 像素
        let g = compile_graph(&[(0.0, 9.95), (0.0, 7.95)], &[(0.0, 3.2)], 1440, 0.0, None);
        assert!(g.contains("[2:v]format=rgba,fade=t=in:st=0.3:d=0.4:alpha=1,fade=t=out:st=3.2:d=0.5:alpha=1[ovl2];"), "{g}");
        assert!(g.contains("[xv1][ovl2]overlay=x='-120*pow(1-min(1\\,max(0\\,(t-0.3)/0.45))"), "{g}");
        assert!(g.contains("[iv0]fade=t=in:st=0:d=0.500,"), "{g}");
        assert!((total_length(&[(0.0, 9.95), (0.0, 7.95)]) - 17.6).abs() < 1e-9);
    }

    #[test]
    fn graph_tags_at_match_changes() {
        // 合集：标题卡 3 秒 + 两段；第 1、2 段开头各一个标签，分别是第 4、5 个输入，从 2.7、12.35 秒起（减去溶解）
        let cuts = [(0.0, 3.0), (0.0, 9.95), (0.0, 7.95)];
        let starts = part_starts(&cuts);
        assert!((starts[1] - 2.7).abs() < 1e-9 && (starts[2] - 12.35).abs() < 1e-9, "{starts:?}");
        let g = compile_graph(&cuts, &[(starts[1], 2.6), (starts[2], 2.6)], 1080, 0.0, None);
        assert!(g.contains("[3:v]format=rgba,fade=t=in:st=0.3:d=0.4:alpha=1,fade=t=out:st=2.6:d=0.5:alpha=1,setpts=PTS+2.700/TB[ovl3];"), "{g}");
        assert!(g.contains("[xv2][ovl3]overlay=x='-90*pow(1-min(1\\,max(0\\,(t-3.000)/0.45))"), "{g}");
        assert!(g.contains("[iv0][ovl4]overlay="), "{g}");
        assert!(g.contains("[iv1]fade=t=in:st=0:d=0.500,"), "{g}");
    }

    #[test]
    fn graph_music_after_intro() {
        // 两段 + 片头：音乐是第 4 个输入（序号 3），截到成品总长 17.6 秒；游戏声音放大 17.5 dB
        let g = compile_graph(&[(0.0, 9.95), (0.0, 7.95)], &[(0.0, 3.2)], 1440, 17.5, Some(-2.0));
        assert!(g.contains("[xa1]volume=17.50dB,"), "{g}");
        assert!(g.contains("[3:a]atrim=end=17.600,"), "{g}");
        assert!(g.contains("volume=-2.00dB,"), "{g}");
        // 没有片头时是第 3 个输入
        let g = compile_graph(&[(0.0, 9.95), (0.0, 7.95)], &[], 1080, 17.5, Some(-2.0));
        assert!(g.contains("[2:a]atrim=end=17.600,"), "{g}");
    }

    #[test]
    fn clamp_range_and_heterogeneous_graph() {
        // 负起点先钳位到 0，不会拉长裁切时长
        let (a, b) = clamp_range(Some((-5.0, 4.0)), 10.0).unwrap();
        assert!((a - 0.0).abs() < 1e-9 && (b - 4.0).abs() < 1e-9);
        assert!(clamp_range(Some((10.0, 12.0)), 10.0).is_err());
        assert!(clamp_range(Some((f32::NAN, 5.0)), 10.0).is_err());
        // 无音轨 + 异分辨率场景：生成 anullsrc 和 scale/pad/fps
        let g = compile_graph_full(&[(0.0, 5.0), (0.0, 5.0)], &[true, false], Some((1920, 1080)), &[], 1080, 0.0, None);
        assert!(g.contains("anullsrc=r=48000:cl=stereo,atrim=duration=5.000"), "{g}");
        assert!(g.contains("scale=1920:1080:force_original_aspect_ratio=decrease"), "{g}");
    }
}
