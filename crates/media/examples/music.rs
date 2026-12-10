//! 试背景音乐和响度：把一个视频的前 40 秒分成两段、加个片头做成成品，按顺序试给的音乐。
//! `cargo run -p media --example music -- 视频.mp4 输出.mp4 low|mid|high [音乐文件...]`（不给音乐时只调响度）

use std::path::{Path, PathBuf};

use media::audio::{Music, MusicLevel};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [video, out, level, tracks @ ..] = args.as_slice() else {
        anyhow::bail!("用法：music 视频.mp4 输出.mp4 low|mid|high [音乐文件...]");
    };
    let ff = media::ffmpeg::Ffmpeg::locate(None)?;
    let video = PathBuf::from(video);
    let len = media::mp4_duration(&video)?.min(40.0) as f32;
    let parts = [(video.clone(), Some((0.0, len / 2.0))), (video, Some((len / 2.0, len)))];
    let (w, h) = media::mp4_video_size(&parts[0].0)?;
    let dir = std::env::temp_dir().join("d2hr-music-example");
    let card = media::intro::Card { kind: "击杀集锦".into(), hero: "试听".into(), kda: "1 / 2 / 3".into(), player: None, render: None };
    let layer = ff.intro_layer(&card, w, h, &dir)?;
    let music = (!tracks.is_empty()).then(|| Music { tracks: tracks.iter().map(PathBuf::from).collect(), level: MusicLevel::from_key(level) });
    let t0 = std::time::Instant::now();
    let used = ff.compile(ff.pick_codec(), &parts, &[media::intro::Layer { png: &layer, part: 0, hide_at: media::intro::HIDE_AT }], music.as_ref(), Path::new(out), &mut |s, t| {
        eprint!("\r已编码 {s:.1} / {t:.1} 秒");
        true
    })?;
    eprintln!();
    let _ = std::fs::remove_dir_all(&dir);
    println!("用了 {:?}，{:.1} 秒，写到 {out}", used, t0.elapsed().as_secs_f32());
    Ok(())
}
