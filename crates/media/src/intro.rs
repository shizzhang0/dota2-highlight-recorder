//! 片头：成品开头几秒叠在画面左下的一张卡片（2026-11-24 和用户一起定的样式，样片 `d2hr-片头样片\C_字幕条_定稿.mp4`）。
//!
//! 左边英雄立绘，右边四行字：金色小字的视频类型（击杀集锦）、大号英雄名、战绩（只写数字 `12 / 3 / 6`）、
//! 玩家名（录自己、录别人都有，不带头像，2026-11-24 用户改定；原来只在录自己时放头像 + 名字）。底下是从左往右渐隐的黑底。
//! 0.3 秒起从左边滑进来并淡入，停到 3.2 秒，0.5 秒淡出（`Ffmpeg::compile` 里做动画）。
//!
//! 这里先用 ffmpeg 画出一张和视频一样大的透明 PNG（图层），坐标按 1080 高设计，别的分辨率按高度等比缩放。
//! 字用系统自带的微软雅黑（粗体 / 常规），Windows 都有；找不到就不做片头。

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};

use crate::encode::Codec;
use crate::ffmpeg::Ffmpeg;

/// 片头卡片上的内容
#[derive(Debug, Clone)]
pub struct Card {
    /// 视频类型，例如「击杀集锦」「Kill highlights」
    pub kind: String,
    /// 英雄显示名
    pub hero: String,
    /// 战绩，例如 `12 / 3 / 6`
    pub kda: String,
    /// 录的这名玩家的名字；None = 不显示这一行（录像里没有名字时）
    pub player: Option<String>,
    /// 英雄立绘（透明底 WebP，安装包里的 `img/heroes/renders/<英雄>.webp`）；None = 不放立绘，字往左挪
    pub render: Option<Vec<u8>>,
}

/// 合集开头的标题卡（2026-12-10 和用户一起定的样式）：第一段的一帧模糊、压暗做底，中间金色小字（「DOTA 2 合集」）、
/// 大号合集名，下面一排每场比赛的英雄图和英雄名。不写场数和日期（用户：这个地方数字去掉）
#[derive(Debug, Clone)]
pub struct Title {
    /// 金色小字
    pub label: String,
    /// 合集名
    pub name: String,
    /// 每场比赛的英雄：16:9 的英雄图（安装包里的 `img/heroes/<英雄>.webp`，没有为 None）和显示名
    pub heroes: Vec<(Option<Vec<u8>>, String)>,
}

/// 标题卡多长（秒）
pub const TITLE_SECS: f64 = 3.0;

/// 卡片出现、滑入、停住、淡出的时间（秒）
pub const SHOW_AT: f64 = 0.3;
pub const SLIDE: f64 = 0.45;
pub const FADE_IN: f64 = 0.4;
pub const HIDE_AT: f64 = 3.2;
pub const FADE_OUT: f64 = 0.5;
/// 合集每换一场比赛出的小标签（只有立绘、英雄名、玩家名）停得短一些：从这一场开头算起这么多秒开始淡出
pub const TAG_HIDE_AT: f64 = 2.6;

/// 叠在成品上的一张卡片（片头、合集的换场标签）：从第 `part` 段开头起算，`SHOW_AT` 秒滑进来，`hide_at` 秒开始淡出
#[derive(Debug, Clone, Copy)]
pub struct Layer<'a> {
    /// `Ffmpeg::intro_layer` 画的透明 PNG，和视频一样大
    pub png: &'a Path,
    pub part: usize,
    pub hide_at: f64,
}
/// 从左边滑进来的距离（1080 高时的像素）
pub const SLIDE_PX: f64 = 90.0;
/// 成品短于这么多秒就不加片头（卡片会盖住大半个视频）
pub const MIN_VIDEO: f64 = 8.0;

const GOLD: &str = "0xf0c35a";
const KDA_COLOR: &str = "0xe6e8ec";
const SHADOW: &str = "shadowcolor=black@0.55:shadowx=2:shadowy=2";
/// 英雄名最宽这么多像素（1080 高时），太长就缩小字号（英文「Keeper of the Light」），最小到 `HERO_MIN`
const HERO_MAX_W: f64 = 440.0;
const HERO_SIZE: f64 = 68.0;
const HERO_MIN: f64 = 44.0;

/// 微软雅黑粗体、常规
fn fonts() -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    let (bold, regular) = (dir.join("msyhbd.ttc"), dir.join("msyh.ttc"));
    (bold.is_file() && regular.is_file()).then_some((bold, regular))
}

/// 滤镜参数里的路径：反斜杠换成斜杠，冒号转义，放在单引号里
fn filter_path(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\\', "/").replace(':', "\\:").replace('\'', "'\\''"))
}

/// 一段文字：字写进 `dir` 里的文件（drawtext 直接收文字要转义一堆字符），`expansion=none` 免得 `%` 被当成变量
fn text(dir: &Path, name: &str, s: &str) -> Result<String> {
    std::fs::write(dir.join(name), s).context("写片头文字失败")?;
    Ok(format!("textfile={name}:expansion=none"))
}

impl Ffmpeg {
    /// 文字的宽度（像素）：白字画在黑底上，用 cropdetect 量出亮的范围
    fn text_width(&self, dir: &Path, font: &Path, size: u32, file: &str) -> Result<u32> {
        let vf = format!("drawtext=fontfile={}:textfile={file}:expansion=none:x=0:y=20:fontsize={size}:fontcolor=white,cropdetect=limit=24:round=1:reset=0", filter_path(font));
        let canvas = format!("color=black:s={}x{}:d=0.1", (size * 30).min(8000), size * 2);
        let o = self
            .command()
            .args(["-loglevel", "info", "-f", "lavfi", "-i", &canvas, "-vf", &vf, "-frames:v", "2", "-f", "null", "-"])
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
            .context("运行不了 ffmpeg")?;
        let log = String::from_utf8_lossy(&o.stderr);
        log.lines()
            .rev()
            .find_map(|l| l.split("crop=").nth(1))
            .and_then(|c| c.split(':').next())
            .and_then(|w| w.trim().parse().ok())
            .context("量不出文字宽度")
    }

    /// 画出片头图层：`w`×`h` 的透明 PNG，写到 `dir/intro.png`。`dir` 放中间文件，调用方负责删。
    /// 视频类型和战绩都空着时是合集的换场标签（2026-12-10）：只有立绘、英雄名、玩家名，黑底矮一点
    pub fn intro_layer(&self, card: &Card, w: u32, h: u32, dir: &Path) -> Result<PathBuf> {
        if w == 0 || h == 0 {
            bail!("视频尺寸无效：{w}x{h}");
        }
        let Some((bold, regular)) = fonts() else { bail!("系统里没有微软雅黑（msyh.ttc / msyhbd.ttc）") };
        std::fs::create_dir_all(dir).context("建不了片头的临时文件夹")?;
        let s = h as f64 / 1080.0;
        let px = |v: f64| (v * s).round() as i64;
        // 没有立绘时字往左挪到立绘的位置
        let dx = if card.render.is_some() { 0.0 } else { -262.0 };
        let has_player = card.player.is_some();
        let tag = card.kind.is_empty() && card.kda.is_empty();
        // 黑底的上下边（1080 高时）：没有玩家那一行就短一截；换场标签上面没有视频类型那一行
        let (top, bottom) = (if tag { 510.0 } else { 490.0 }, if has_player { 800.0 } else { 752.0 });

        // 英雄名太长就缩小字号
        let hero_file = text(dir, "hero.txt", &card.hero)?;
        let full = px(HERO_SIZE) as u32;
        let width = self.text_width(dir, &bold, full, "hero.txt").unwrap_or(0) as f64;
        let size = if width > HERO_MAX_W * s { (HERO_SIZE * HERO_MAX_W * s / width).max(HERO_MIN) } else { HERO_SIZE };
        // 缩小后底边对齐原来的位置
        let hero_y = if tag { 592.0 } else { 584.0 } + (HERO_SIZE - size) * 0.85;

        let mut cmd = self.command();
        cmd.current_dir(dir);
        let mut g = format!(
            "color=c=black@0.0:s={w}x{h}:d=0.04,format=rgba,geq=r=0:g=0:b=0:a='if(between(Y\\,{t}\\,{b})*lt(X\\,{gw})\\,225*pow(1-X/{gw}\\,1.2)*min(1\\,min((Y-{t})/{f}\\,({b}-Y)/{f}))\\,0)'[g0];",
            t = px(top),
            b = px(bottom),
            gw = px(1050.0 + dx),
            f = px(30.0).max(1),
        );
        let mut last = "g0".to_string();
        if let Some(bytes) = &card.render {
            std::fs::write(dir.join("render.webp"), bytes).context("写英雄立绘失败")?;
            cmd.args(["-i", "render.webp"]);
            // 立绘是唯一的输入（0 号）
            g += &format!("[0:v]scale={0}:{0},format=rgba[r];[{last}][r]overlay={1}:{2}:format=auto[g1];", px(350.0), px(-10.0), px(448.0));
            last = "g1".into();
        }
        let draw = |file: String, font: &Path, x: f64, y: f64, size: f64, color: &str| {
            format!("drawtext=fontfile={}:{file}:x={}:y={}:fontsize={}:fontcolor={color}:{SHADOW}", filter_path(font), px(x + dx), px(y), px(size))
        };
        let mut texts = Vec::new();
        if !tag {
            texts.push(draw(text(dir, "kind.txt", &card.kind)?, &bold, 326.0, 542.0, 28.0, GOLD));
        }
        texts.push(draw(hero_file, &bold, 322.0, hero_y, size, "white"));
        if !tag {
            texts.push(draw(text(dir, "kda.txt", &card.kda)?, &bold, 326.0, 670.0, 28.0, KDA_COLOR));
        }
        if let Some(name) = &card.player {
            texts.push(draw(text(dir, "player.txt", name)?, &regular, 326.0, if tag { 690.0 } else { 718.0 }, 26.0, "white"));
        }
        g += &format!("[{last}]{}", texts.join(","));
        let out = dir.join("intro.png");
        let o = cmd
            .args(["-filter_complex", &g, "-frames:v", "1", "intro.png"])
            .stdin(Stdio::null())
            .output()
            .context("运行不了 ffmpeg")?;
        if !o.status.success() {
            bail!("ffmpeg 画片头出错：{}", String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(out)
    }

    /// 合集开头的标题卡（`Title`）：`TITLE_SECS` 秒、`w`×`h`、60 帧的视频，声音是静音（从 `first` 的声音轨取、音量调成 0，
    /// 采样率和后面的片段一样）。底图是 `first` 第 1 秒的一帧。`dir` 放中间文件，调用方负责删
    pub fn title_clip(&self, codec: Codec, t: &Title, first: &Path, w: u32, h: u32, dir: &Path) -> Result<PathBuf> {
        if w == 0 || h == 0 {
            bail!("视频尺寸无效：{w}x{h}");
        }
        let Some((bold, regular)) = fonts() else { bail!("系统里没有微软雅黑（msyh.ttc / msyhbd.ttc）") };
        std::fs::create_dir_all(dir).context("建不了标题卡的临时文件夹")?;
        let first = std::path::absolute(first).context("片段路径不对")?;
        let s = h as f64 / 1080.0;
        let px = |v: f64| (v * s).round() as i64;
        // 下面按 1080 高设计，宽度也换算成设计单位
        let width = w as f64 / s;

        // 合集名太长就缩小字号，最宽 1600
        let name_file = text(dir, "name.txt", &t.name)?;
        let (mut name_size, max_w) = (87.0, 1600.0);
        if let Ok(measured) = self.text_width(dir, &bold, px(name_size) as u32, "name.txt")
            && measured as f64 > max_w * s
        {
            name_size = (name_size * max_w * s / measured as f64).max(44.0);
        }
        // 英雄图一排，最多展示 10 个（避免英雄过多时图宽缩到 0 或负值），最宽 1700
        let shown_heroes = &t.heroes[..t.heroes.len().min(10)];
        let n = shown_heroes.len();
        let gap = 27.0;
        let pic_w = if n == 0 { 0.0 } else { ((1700.0 - gap * (n - 1) as f64) / n as f64).clamp(64.0, 225.0) };
        let pic_h = pic_w * 126.0 / 225.0;
        let row_w = pic_w * n as f64 + gap * n.saturating_sub(1) as f64;
        let (label_size, cap_size) = (28.0, 22.0);
        // 整块竖直居中
        let block = label_size * 1.3 + 12.0 + name_size * 1.3 + if n > 0 { 54.0 + pic_h + 12.0 + cap_size * 1.3 } else { 0.0 };
        let label_y = (1080.0 - block) / 2.0;
        let name_y = label_y + label_size * 1.3 + 12.0;
        let row_y = name_y + name_size * 1.3 + 54.0;
        let cap_y = row_y + pic_h + 12.0;

        // 首段不足 1 秒时取中点，避免 -ss 1 抽不到帧
        let bg_seek = crate::mp4_duration(&first).map(|d| (d / 2.0).clamp(0.0, 1.0)).unwrap_or(0.0);
        let mut cmd = self.command();
        cmd.current_dir(dir).args(["-ss", &format!("{bg_seek:.3}"), "-i"]).arg(&first);
        // 底图：模糊、压暗，四周再暗一些
        let mut g = format!(
            "[0:v]scale={w}:{h},setsar=1,gblur=sigma={},colorchannelmixer=rr=0.45:gg=0.45:bb=0.45,vignette=angle=PI/4,format=rgba[b0];",
            (6.0 * s).max(1.0)
        );
        let mut last = "b0".to_string();
        let border = px(1.5).max(1);
        let mut input = 1;
        let mut texts = vec![
            format!("drawtext=fontfile={}:{}:x=(w-text_w)/2:y={}:fontsize={}:fontcolor={GOLD}:{SHADOW}", filter_path(&bold), text(dir, "label.txt", &t.label)?, px(label_y), px(label_size)),
            format!("drawtext=fontfile={}:{name_file}:x=(w-text_w)/2:y={}:fontsize={}:fontcolor=white:{SHADOW}", filter_path(&bold), px(name_y), px(name_size)),
        ];
        for (i, (pic, hero)) in shown_heroes.iter().enumerate() {
            let x = (width - row_w) / 2.0 + i as f64 * (pic_w + gap);
            if let Some(bytes) = pic {
                let file = format!("pic{i}.webp");
                std::fs::write(dir.join(&file), bytes).context("写英雄图失败")?;
                cmd.args(["-i", &file]);
                g += &format!(
                    "[{input}:v]scale={}:{},format=rgba,pad=w=iw+{b2}:h=ih+{b2}:x={border}:y={border}:color=0xffffff@0.3[p{i}];[{last}][p{i}]overlay={}:{}[b{}];",
                    px(pic_w),
                    px(pic_h),
                    px(x) - border,
                    px(row_y) - border,
                    i + 1,
                    b2 = border * 2,
                );
                last = format!("b{}", i + 1);
                input += 1;
            }
            texts.push(format!(
                "drawtext=fontfile={}:{}:x={}-text_w/2:y={}:fontsize={}:fontcolor=white:{SHADOW}",
                filter_path(&regular),
                text(dir, &format!("hero{i}.txt"), hero)?,
                px(x + pic_w / 2.0),
                px(cap_y),
                px(cap_size)
            ));
        }
        g += &format!("[{last}]{}", texts.join(","));
        let o = cmd.args(["-filter_complex", &g, "-frames:v", "1", "card.png"]).stdin(Stdio::null()).output().context("运行不了 ffmpeg")?;
        if !o.status.success() {
            bail!("ffmpeg 画标题卡出错：{}", String::from_utf8_lossy(&o.stderr).trim());
        }

        // 一张图循环成几秒的画面；首段有音轨就取其开头补静音，否则直接生成 48kHz 立体声静音
        let secs = format!("{TITLE_SECS:.2}");
        let out = dir.join("title.mp4");
        let has_audio = crate::mp4_has_audio(&first).unwrap_or(false);
        let mut cmd = self.command();
        cmd.current_dir(dir).args(["-loop", "1", "-framerate", "60", "-t", &secs, "-i", "card.png"]);
        if has_audio {
            cmd.arg("-i")
                .arg(&first)
                .args(["-filter_complex", &format!("[1:a]atrim=end=0.1,volume=0,apad,atrim=end={secs}[a]"), "-map", "0:v", "-map", "[a]"]);
        } else {
            cmd.args(["-f", "lavfi", "-t", &secs, "-i", "anullsrc=r=48000:cl=stereo", "-map", "0:v", "-map", "1:a"]);
        }
        let o = cmd
            .args(["-t", &secs, "-c:v", codec.name()])
            .args(codec.quality_args())
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "title.mp4"])
            .stdin(Stdio::null())
            .output()
            .context("运行不了 ffmpeg")?;
        if !o.status.success() {
            bail!("ffmpeg 做标题卡视频出错：{}", String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(out)
    }
}

/// 卡片动画的滤镜：图层输入 `input` 淡入淡出、从左边滑进来，叠在 `[main]` 上，输出 `[out]`。`h` 是视频高度，
/// `at` 是从成品第几秒起算（片头是 0，合集的换场标签是那一场开头），`hide_at` 是从 `at` 起第几秒开始淡出
pub(crate) fn overlay_graph(input: usize, main: &str, out: &str, h: u32, at: f64, hide_at: f64) -> String {
    let slide = (SLIDE_PX * h as f64 / 1080.0).round();
    let shift = if at > 0.0 { format!(",setpts=PTS+{at:.3}/TB") } else { String::new() };
    let show = if at > 0.0 { format!("{:.3}", at + SHOW_AT) } else { SHOW_AT.to_string() };
    format!(
        "[{input}:v]format=rgba,fade=t=in:st={SHOW_AT}:d={FADE_IN}:alpha=1,fade=t=out:st={hide_at}:d={FADE_OUT}:alpha=1{shift}[ovl{input}];\
         [{main}][ovl{input}]overlay=x='-{slide}*pow(1-min(1\\,max(0\\,(t-{show})/{SLIDE}))\\,3)':y=0:eof_action=pass:format=auto[{out}];"
    )
}

/// 图层输入要循环多久（秒）：淡出完再多一点
pub(crate) fn layer_secs(hide_at: f64) -> f64 {
    hide_at + FADE_OUT + 0.1
}
