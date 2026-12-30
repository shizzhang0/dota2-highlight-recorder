//! 成品的声音：整体响度调到正常水平，可选垫一首背景音乐（2026-12-07 用户定：只做自定义，用户自己选一个音乐文件夹）。
//!
//! 为什么要调响度：游戏录出来的声音很小。2026-12-07 量了三个成品，整体响度 -32 ~ -34 LUFS、峰值 -14 dBTP，
//! 完美时刻的成品要响二十多 dB，放到视频网站上我们的明显偏小。现在按测出来的响度整体放大到 [`TARGET_LUFS`]，
//! 最响的几下（峰值）交给限幅器压住；不用 ffmpeg 的 loudnorm 动态模式，免得安静处被一点点抬起来、听着一呼一吸。
//!
//! 背景音乐：从头放，不够长就循环；1 秒淡入，结尾 2 秒淡出。2026-12-08 用户定：照完美时刻，以音乐为主、
//! 偶尔听得到游戏音效，所以有音乐时游戏声音放到比音乐轻（[`MusicLevel`]），两个加起来还是 [`TARGET_LUFS`]。
//! 游戏声音特别大时音乐让一点（sidechaincompress），主要在「轻」那一档起作用。

use std::path::{Path, PathBuf};

/// 成品的整体响度（LUFS）。视频网站一般按 -14 ~ -16 放，取偏保守的一头
pub const TARGET_LUFS: f64 = -16.0;
/// 限幅器的上限（线性幅度，约 -2 dBFS），给 AAC 编码留一点余量
const LIMIT: f64 = 0.8;
/// 音乐开头淡入、结尾淡出的秒数
const MUSIC_FADE_IN: f64 = 1.0;
const MUSIC_FADE_OUT: f64 = 2.0;
/// 放大、缩小的上限（dB），量出怪值（几乎没声音的文件）时不至于放大一大截噪声
const MAX_GAIN: f64 = 30.0;

/// 量整体响度用的滤镜：loudnorm 只用它的测量结果（打印的 JSON 里的 input_i），不用它的输出
pub(crate) const MEASURE: &str = "loudnorm=I=-16:TP=-1.5:LRA=11:print_format=json";

/// 能当背景音乐的文件（ffmpeg 都能读）
const EXTENSIONS: [&str; 8] = ["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "wma"];

/// 背景音乐的音量：比游戏声音响几 dB
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicLevel {
    Low,
    Mid,
    High,
}

impl MusicLevel {
    /// 设置里存的 "low" / "mid" / "high"，认不出来按适中
    pub fn from_key(key: &str) -> MusicLevel {
        match key {
            "low" => MusicLevel::Low,
            "high" => MusicLevel::High,
            _ => MusicLevel::Mid,
        }
    }

    /// 音乐比游戏声音响多少 dB（都按整体响度算）。最早是音乐比游戏低 12 / 8 / 4 dB，
    /// 2026-12-08 用户录了一条「适中」的击杀集锦听不出有音乐（打架时音乐比游戏声音低 13～14 dB，被盖住了），
    /// 说完美时刻基本以音乐为主、偶尔听到游戏音效，改成音乐在上面
    fn over_game(self) -> f64 {
        match self {
            MusicLevel::Low => 0.0,
            MusicLevel::Mid => 8.0,
            MusicLevel::High => 14.0,
        }
    }

    /// 有背景音乐时（游戏声音，音乐）各放到多响（LUFS）：响的那个放到两个加起来约等于 [`TARGET_LUFS`]
    pub(crate) fn targets(self) -> (f64, f64) {
        let d = self.over_game();
        let louder = TARGET_LUFS - 10.0 * (1.0 + 10f64.powf(-d.abs() / 10.0)).log10();
        if d >= 0.0 { (louder - d, louder) } else { (louder, louder + d) }
    }
}

/// 这次录制可用的背景音乐：按顺序试，读不了的跳过（坏文件、没有声音）
#[derive(Debug, Clone)]
pub struct Music {
    pub tracks: Vec<PathBuf>,
    pub level: MusicLevel,
}

impl Music {
    /// 文件夹里的音乐（含子文件夹），打乱顺序；文件夹不在或里面没有音乐时为 None
    pub fn from_dir(dir: &Path, level: MusicLevel) -> Option<Music> {
        let mut tracks = files(dir);
        if tracks.is_empty() {
            return None;
        }
        shuffle(&mut tracks, seed());
        Some(Music { tracks, level })
    }

    /// 第 `k` 个成品用的顺序：从第 k 首开始轮，同一次录制的几个视频尽量不用同一首
    pub fn for_output(&self, k: usize) -> Music {
        let mut tracks = self.tracks.clone();
        if !tracks.is_empty() {
            let n = k % tracks.len();
            tracks.rotate_left(n);
        }
        Music { tracks, level: self.level }
    }
}

/// 文件夹里的音乐文件（含子文件夹，按路径排序）。设置页显示「找到 N 首」也用它
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect(dir, 0, &mut out);
    out.sort();
    out
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    // 子文件夹最多往下 3 层、最多 5000 个文件：防止误选了整个盘；用 file_type 避免跟随符号链接/目录联接死循环
    if depth > 3 || out.len() >= 5000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if out.len() >= 5000 {
            break;
        }
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            collect(&p, depth + 1, out);
        } else if ft.is_file() && p.extension().and_then(|x| x.to_str()).is_some_and(|x| EXTENSIONS.iter().any(|e| x.eq_ignore_ascii_case(e))) {
            out.push(p);
        }
    }
}

fn seed() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    t ^ 0x9E37_79B9_7F4A_7C15
}

/// 洗牌（xorshift 取随机数）。不用加依赖，够用：只是挑歌
fn shuffle<T>(v: &mut [T], mut s: u64) {
    if s == 0 {
        s = 0x9E37_79B9_7F4A_7C15;
    }
    for i in (1..v.len()).rev() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        v.swap(i, (s % (i as u64 + 1)) as usize);
    }
}

/// ffmpeg loudnorm（`print_format=json`）打出来的测量结果里的整体响度（LUFS）。
/// 没有声音时是 "-inf"，当作测不出来
pub(crate) fn parse_loudness(stderr: &str) -> Option<f64> {
    let json = &stderr[stderr.rfind("\"input_i\"")?..];
    let value = json.split('"').nth(3)?;
    value.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > -70.0)
}

/// 放大多少 dB 才到 `target`
pub(crate) fn gain_to(target: f64, measured: f64) -> f64 {
    (target - measured).clamp(-MAX_GAIN, MAX_GAIN)
}


/// 声音的后半段滤镜图：从游戏声音 `[game]`（已拼好、还没淡入淡出）到输出 `[a]`。
/// `game_gain`：游戏声音放大多少 dB；`music`：音乐是第几个输入、放大多少 dB；`total`：成品总长；`fade`：整体首尾淡入淡出秒数
pub(crate) fn tail_graph(game: &str, game_gain: f64, music: Option<(usize, f64)>, total: f64, fade: f64) -> String {
    const FMT: &str = "aformat=sample_rates=48000:sample_fmts=fltp:channel_layouts=stereo";
    let out_at = total - fade;
    let end = format!("alimiter=limit={LIMIT}:attack=5:release=50:level=false:latency=true,afade=t=in:st=0:d={fade:.3},afade=t=out:st={out_at:.3}:d={fade:.3}[a]");
    let mut g = format!("[{game}]volume={game_gain:.2}dB,{FMT}[gm];");
    match music {
        None => g += &format!("[gm]{end}"),
        Some((input, gain)) => {
            let fade_out = MUSIC_FADE_OUT.min(total / 4.0);
            let fade_in = MUSIC_FADE_IN.min(total / 4.0);
            g += "[gm]asplit=2[g1][gs];";
            g += &format!(
                "[{input}:a]atrim=end={total:.3},asetpts=PTS-STARTPTS,{FMT},volume={gain:.2}dB,afade=t=in:st=0:d={fade_in:.3},afade=t=out:st={:.3}:d={fade_out:.3}[m];",
                total - fade_out
            );
            // 游戏声音超过约 -12 dBFS（打架、放大招）时把音乐按 2:1 压下去一点，0.4 秒内回来。
            // 原来从 -20 dBFS、按 4:1 压，调过响度的游戏声音几乎一直超过它，音乐一直被压着（2026-12-08 改）
            g += "[m][gs]sidechaincompress=threshold=0.25:ratio=2:attack=20:release=400[md];";
            g += &format!("[g1][md]amix=inputs=2:duration=first:normalize=0,{end}");
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudness_from_loudnorm_output() {
        let out = r#"[Parsed_loudnorm_0 @ 000001]
{
	"input_i" : "-33.50",
	"input_tp" : "-16.15",
	"input_lra" : "8.20",
	"input_thresh" : "-43.60",
	"output_i" : "-16.02",
	"target_offset" : "0.02"
}"#;
        assert_eq!(parse_loudness(out), Some(-33.5));
        assert_eq!(parse_loudness(&out.replace("-33.50", "-inf")), None);
        assert_eq!(parse_loudness("no json here"), None);
    }

    #[test]
    fn gains() {
        assert!((gain_to(TARGET_LUFS, -33.5) - 17.5).abs() < 1e-9);
        assert_eq!(gain_to(TARGET_LUFS, -90.0), MAX_GAIN);
        // 适中：音乐比游戏响 8 dB，加起来 -16
        let (game, music) = MusicLevel::Mid.targets();
        assert!((music - game - 8.0).abs() < 1e-9);
        let sum = 10.0 * (10f64.powf(game / 10.0) + 10f64.powf(music / 10.0)).log10();
        assert!((sum - TARGET_LUFS).abs() < 1e-9, "{sum}");
        // 轻：一样响，各 -19
        assert!((MusicLevel::Low.targets().0 + 19.01).abs() < 0.01);
        assert_eq!(MusicLevel::from_key("whatever"), MusicLevel::Mid);
    }

    #[test]
    fn each_output_starts_on_another_track() {
        let m = Music { tracks: (0..3).map(|i| PathBuf::from(format!("{i}.mp3"))).collect(), level: MusicLevel::Mid };
        let first: Vec<_> = (0..4).map(|k| m.for_output(k).tracks[0].clone()).collect();
        assert_eq!(first, ["0.mp3", "1.mp3", "2.mp3", "0.mp3"].map(PathBuf::from));
    }

    #[test]
    fn shuffle_keeps_everything() {
        let mut v: Vec<u32> = (0..50).collect();
        shuffle(&mut v, 12345);
        let mut s = v.clone();
        s.sort();
        assert_eq!(s, (0..50).collect::<Vec<_>>());
        assert_ne!(v, s);
        // 零种子不会陷入 xorshift 不动点
        let mut v0: Vec<u32> = (0..50).collect();
        shuffle(&mut v0, 0);
        assert_ne!(v0, (0..50).collect::<Vec<_>>());
    }

    #[test]
    fn graph_with_and_without_music() {
        let plain = tail_graph("ga", 17.5, None, 60.0, 0.5);
        assert!(plain.starts_with("[ga]volume=17.50dB,"));
        assert!(plain.ends_with("[a]") && !plain.contains("amix"));
        let mixed = tail_graph("ga", 17.5, Some((3, -2.0)), 60.0, 0.5);
        assert!(mixed.contains("[3:a]atrim=end=60.000"));
        assert!(mixed.contains("afade=t=out:st=58.000:d=2.000[m]"));
        assert!(mixed.contains("sidechaincompress") && mixed.ends_with("[a]"));
    }
}
