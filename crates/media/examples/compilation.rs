//! 试合集的标题卡和换场标签（不用录制）：拿几个已有的视频当作几场比赛，各取前几秒，合成一个合集。
//! 用法：compilation <输出.mp4> <合集名> <视频.mp4>=<英雄名>=<玩家名>[=<英雄图.webp>[=<立绘.webp>]] …

use std::path::{Path, PathBuf};

use anyhow::Context;
use media::intro::{Card, Layer, TAG_HIDE_AT, Title};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, name, matches @ ..] = args.as_slice() else {
        anyhow::bail!("用法：compilation <输出.mp4> <合集名> <视频.mp4>=<英雄名>=<玩家名>[=<英雄图.webp>[=<立绘.webp>]] …");
    };
    let ff = media::ffmpeg::Ffmpeg::locate(None)?;
    let dir = std::env::temp_dir().join("d2hr-compilation-example");
    let _ = std::fs::remove_dir_all(&dir);
    let read = |p: Option<&&str>| p.filter(|s| !s.is_empty()).map(std::fs::read).transpose();
    let mut heroes = Vec::new();
    let mut cards = Vec::new();
    let mut videos = Vec::new();
    for m in matches {
        let f: Vec<&str> = m.split('=').collect();
        let [video, hero, player, ..] = f.as_slice() else { anyhow::bail!("{m} 的格式不对") };
        heroes.push((read(f.get(3)).context("读不了英雄图")?, hero.to_string()));
        cards.push(Card { kind: String::new(), hero: hero.to_string(), kda: String::new(), player: Some(player.to_string()), render: read(f.get(4)).context("读不了立绘")? });
        videos.push(PathBuf::from(video));
    }
    let codec = ff.pick_codec();
    let (w, h) = media::mp4_video_size(&videos[0])?;
    let title = Title { label: "DOTA 2 合集".into(), name: name.clone(), heroes };
    let t = ff.title_clip(codec, &title, &videos[0], w, h, &dir.join("title"))?;
    let mut inputs = vec![(t, None)];
    let mut pngs = Vec::new();
    for (k, (v, card)) in videos.iter().zip(&cards).enumerate() {
        // 已有的成品开头有片头卡片，长的就跳过前 10 秒
        let len = media::mp4_duration(v)? as f32;
        let from: f32 = if len > 20.0 { 10.0 } else { 0.0 };
        inputs.push((v.clone(), Some((from, (from + 8.0).min(len)))));
        pngs.push((ff.intro_layer(card, w, h, &dir.join(format!("tag{k}")))?, k + 1));
    }
    let layers: Vec<Layer> = pngs.iter().map(|(png, part)| Layer { png, part: *part, hide_at: TAG_HIDE_AT }).collect();
    ff.compile(codec, &inputs, &layers, None, Path::new(out), &mut |s, t| {
        eprint!("\r已编码 {s:.1} / {t:.1} 秒");
        true
    })?;
    eprintln!();
    let _ = std::fs::remove_dir_all(&dir);
    println!("{w}×{h}，写到 {out}");
    Ok(())
}
