//! d2hr：Dota 2 高光录制命令行。
//!
//! d2hr list                 列出游戏客户端已下载的录像
//! d2hr plan <比赛ID|文件>   打印某个玩家的高光片段和录制计划（默认是自己）
//! d2hr record <比赛ID|文件> 录下这些片段，每个片段一个视频，可选拼成合集
//! d2hr watch <比赛ID>...    在游戏里把这几场录像从头放完（不录视频），放完让游戏退出

mod record;
mod watch;

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use clips::{Anchor, Params};

#[derive(Parser)]
#[command(name = "d2hr", version, about = "Dota 2 高光录制")]
struct Cli {
    /// 录像目录，默认是游戏客户端的 replays 目录
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 列出本地录像
    List,
    /// 打印高光片段和录制计划
    Plan {
        /// 比赛 ID（在录像目录里找），或者录像文件路径
        replay: String,
        /// 玩家：序号 0–9 或账号 ID，默认是自己（Steam 当前登录的账号）
        #[arg(long)]
        player: Option<u64>,
        #[command(flatten)]
        rules: Rules,
    },
    /// 录制高光片段（会启动或重启 Dota；录制时 Dota 在最前面，发给它的点击和按键会被拦下，要停下按 Ctrl+C）
    Record {
        /// 比赛 ID（在录像目录里找），或者录像文件路径
        replay: String,
        /// 玩家：序号 0–9 或账号 ID，默认是自己（Steam 当前登录的账号）
        #[arg(long)]
        player: Option<u64>,
        /// 只录这几个片段（plan 列出的序号），例如 1,3；默认全录
        #[arg(long, value_delimiter = ',')]
        clips: Vec<usize>,
        /// 再把所有片段拼成一个合集
        #[arg(long)]
        compile: bool,
        /// 录制分辨率，例如 1920x1080；默认跟游戏窗口一致。和游戏现在的窗口大小不同时要重启游戏，
        /// 录完游戏会退出（它退出时会把这个大小存进显示设置，程序等它退出后改回原来的大小）。
        /// 1080p 比 2560×1600 录得快约一倍（2026-11 实测）
        #[arg(long, value_parser = parse_resolution)]
        resolution: Option<(u32, u32)>,
        /// 镜头：hero = 英雄追踪（英雄一直在画面中间），player = 玩家视角（还原玩家当时自己的镜头）
        #[arg(long, value_enum, default_value_t = CameraArg::Hero)]
        camera: CameraArg,
        /// 输出目录，默认是「视频\d2hr」
        #[arg(long)]
        out: Option<PathBuf>,
        /// ffmpeg.exe 或它所在的目录；不给就看环境变量 D2HR_FFMPEG，再在 PATH 里找
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
        /// 接收游戏状态（GSI）的本机端口
        #[arg(long, default_value_t = game::gsi::DEFAULT_PORT)]
        gsi_port: u16,
        /// 录完让游戏退出
        #[arg(long)]
        quit: bool,
        /// 录制期间不拦截发给 Dota 的点击和按键（默认拦下，怎么操作都不影响录制）
        #[arg(long)]
        allow_input: bool,
        #[command(flatten)]
        rules: Rules,
    },
    /// 在游戏里把这几场录像按顺序从头放完，不录视频（给别的程序收回放的游戏状态用）。
    /// 会启动或重启 Dota；不拦输入，每场开始播放时 Dota 会跳到最前面，之后可以切走。
    /// 一场没放完就接着放下一场，最后汇总。放完或按 Ctrl+C 停下都让游戏退出（--keep-open 不退）
    Watch {
        /// 比赛 ID（录像要已经在录像目录里），按顺序放
        #[arg(required = true)]
        replays: Vec<u64>,
        /// 回放倍速
        #[arg(long, default_value_t = 2.0, value_parser = parse_speed)]
        speed: f32,
        /// 放完不让游戏退出
        #[arg(long)]
        keep_open: bool,
        /// 接收游戏状态（GSI）的本机端口
        #[arg(long, default_value_t = game::gsi::DEFAULT_PORT)]
        gsi_port: u16,
    },
}

fn parse_speed(s: &str) -> Result<f32, String> {
    match s.parse::<f32>() {
        Ok(v) if (0.25..=8.0).contains(&v) => Ok(v),
        _ => Err("倍速要在 0.25 到 8 之间".into()),
    }
}

fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once(['x', 'X', '*']).ok_or("要写成 宽x高，例如 1920x1080")?;
    match (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
        (Ok(w), Ok(h)) if (320..=7680).contains(&w) && (240..=4320).contains(&h) && w % 2 == 0 && h % 2 == 0 => Ok((w, h)),
        _ => Err("分辨率须为偶数，范围 320x240 至 7680x4320（例如 1920x1080）".into()),
    }
}

fn parse_non_neg_secs(s: &str) -> Result<f32, String> {
    match s.parse::<f32>() {
        Ok(v) if v.is_finite() && (0.0..=300.0).contains(&v) => Ok(v),
        _ => Err("时间参数须为 0 到 300 之间的有限数字".into()),
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CameraArg {
    Hero,
    Player,
}

#[derive(Clone, Copy, ValueEnum)]
enum AnchorArg {
    /// 被杀者和任意敌方英雄之间
    A,
    /// 击杀者和被杀者之间
    B,
    /// 击杀者和任意敌方英雄之间
    C,
}

/// 片段规则参数，不给就用默认值（见 docs/clip-rules.md）
#[derive(clap::Args)]
struct Rules {
    /// "开打"看谁和谁之间的伤害
    #[arg(long, value_enum)]
    anchor: Option<AnchorArg>,
    /// 相邻两次伤害间隔不超过多少秒算同一波战斗
    #[arg(long, value_parser = parse_non_neg_secs)]
    damage_gap: Option<f32>,
    /// 起点最多在击杀前多少秒
    #[arg(long, value_parser = parse_non_neg_secs)]
    max_lead: Option<f32>,
    /// 击杀后留多少秒
    #[arg(long, value_parser = parse_non_neg_secs)]
    post: Option<f32>,
    /// 相邻击杀间隔不超过多少秒合成一个片段
    #[arg(long, value_parser = parse_non_neg_secs)]
    merge_gap: Option<f32>,
    /// 片段内空档不超过多少秒就保留
    #[arg(long, value_parser = parse_non_neg_secs)]
    keep_gap: Option<f32>,
}

impl Rules {
    fn params(&self) -> Params {
        let d = Params::default();
        Params {
            anchor: match self.anchor {
                Some(AnchorArg::A) => Anchor::Victim,
                Some(AnchorArg::B) => Anchor::KillerVictim,
                Some(AnchorArg::C) => Anchor::KillerAny,
                None => d.anchor,
            },
            damage_gap: self.damage_gap.unwrap_or(d.damage_gap),
            max_lead: self.max_lead.unwrap_or(d.max_lead),
            post: self.post.unwrap_or(d.post),
            merge_gap: self.merge_gap.unwrap_or(d.merge_gap),
            keep_gap: self.keep_gap.unwrap_or(d.keep_gap),
            ..d
        }
    }
}

fn main() -> Result<()> {
    // 解析器递归较深，放到大栈线程里跑
    std::thread::Builder::new().stack_size(64 << 20).spawn(run)?.join().unwrap()
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let dir = match cli.dir {
        Some(d) => d,
        None => game::launch::replays_dir().context("找不到 Dota 2 的录像目录，用 --dir 指定")?,
    };
    match cli.command {
        Command::List => list(&dir),
        Command::Watch { replays, speed, keep_open, gsi_port } => {
            watch::run(&dir, &replays, &watch::Options { speed, gsi_port, keep_open })
        }
        Command::Plan { replay, player, rules } => plan(&dir, &replay, player, &rules.params()),
        Command::Record { replay, player, clips, compile, resolution, camera, out, ffmpeg, gsi_port, quit, allow_input, rules } => {
            // 先找 ffmpeg，免得游戏都开起来了才发现缺东西
            let ff = media::ffmpeg::Ffmpeg::locate(ffmpeg.as_deref())?;
            let p = rules.params();
            let (r, player) = load(&dir, &replay, player)?;
            ensure_in_game_replays(r.match_id)?;
            let plan = clips::plan(&r, player, &p);
            if plan.is_empty() {
                bail!("这名玩家整场没有击杀，没有可录的片段");
            }
            let wanted: Vec<usize> = if clips.is_empty() { (1..=plan.len()).collect() } else { dedup_preserve_order(&clips) };
            let n = naming();
            let mut selected = Vec::new();
            for i in wanted {
                let clip = plan.get(i.wrapping_sub(1)).with_context(|| format!("没有第 {i} 个片段（共 {} 个）", plan.len()))?;
                selected.push(pipeline::Selected { index: i, clip: clip.clone(), name: clips::file_name(&r, clip, &n) });
            }
            let secs: f32 = selected.iter().map(|s| s.clip.estimated_seconds(&p)).sum();
            let hero_name = hero(&r.players[player].hero);
            println!("录 #{player} {hero_name} 的 {} 个片段，预计约 {:.1} 分钟（不含启动游戏）。", selected.len(), secs / 60.0);
            let out = match out {
                Some(d) => d,
                None => PathBuf::from(std::env::var("USERPROFILE").context("找不到用户目录")?).join(r"Videos\d2hr"),
            };
            let camera = match camera {
                CameraArg::Hero => pipeline::Camera::HeroChase,
                CameraArg::Player => pipeline::Camera::PlayerView,
            };
            // 合集和以前一样：两段以上才拼，按内容起名（击杀集锦……），单段照样留着
            let outputs = if compile && selected.len() > 1 {
                let label = clips::Collection::of(selected.iter().map(|s| &s.clip)).file_label();
                let name = format!("{}_{}_{label}", r.match_id, n.hero(&r, player));
                vec![pipeline::Output { name, parts: (0..selected.len()).map(pipeline::Part::whole).collect(), intro: None }]
            } else {
                Vec::new()
            };
            let o = pipeline::Options {
                outputs,
                keep_parts: true,
                resolution,
                out,
                gsi_port,
                quit,
                camera,
                music: None,
                block_input: !allow_input,
                return_focus: true,
            };
            record::run(&r, player, &selected, &ff, &o)
        }
    }
}

fn dedup_preserve_order(items: &[usize]) -> Vec<usize> {
    let mut out = Vec::with_capacity(items.len());
    for &x in items {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// 游戏里的 `playdemo replays/<match_id>` 只从客户端自己的 `dota\replays\` 目录读录像，启动游戏前先快速核对
pub(crate) fn ensure_in_game_replays(match_id: u64) -> Result<()> {
    let replays_dir = game::launch::replays_dir().context("找不到 Dota 2 的录像目录")?;
    let expected = replays_dir.join(format!("{match_id}.dem"));
    if !expected.is_file() {
        bail!(
            "Dota 2 只能播放游戏录像目录里的文件，但找不到：{}。\n若使用 --dir 或外部 .dem 文件，请先将其复制到该目录。",
            expected.display()
        );
    }
    Ok(())
}

fn hero(name: &str) -> &str {
    name.trim_start_matches("npc_dota_hero_")
}

/// 命令行没有界面语言，文件名用中文；英雄用游戏里的中文名，读不到用内部名
fn naming() -> clips::Naming {
    clips::Naming { lang: clips::Lang::Zh, heroes: game::heroes::names("schinese").unwrap_or_default() }
}

/// 秒 → `mm:ss`（号角前为负）
fn clock(t: f32) -> String {
    let sign = if t < 0.0 { "-" } else { "" };
    let s = t.abs().round() as u32;
    format!("{sign}{:02}:{:02}", s / 60, s % 60)
}

/// 修改时间 → 几分钟 / 几小时 / 几天前，免得为了格式化日期再加依赖
fn ago(t: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(t).unwrap_or(Duration::ZERO).as_secs();
    match secs {
        s if s < 3600 => format!("{} 分钟前", s / 60),
        s if s < 86400 => format!("{} 小时前", s / 3600),
        s => format!("{} 天前", s / 86400),
    }
}

fn list(dir: &std::path::Path) -> Result<()> {
    let files = replay::list(dir)?;
    if files.is_empty() {
        println!("{} 里没有录像。在游戏的「观战 → 比赛记录」里点「下载」后再来。", dir.display());
        return Ok(());
    }
    let me = game::steam::me();
    println!("录像目录：{}", dir.display());
    println!("{:<12} {:<10} {:>7} {:>6}  我的英雄", "比赛 ID", "下载于", "大小", "时长");
    for f in files {
        let size = format!("{:.0}MB", f.size as f64 / 1e6);
        match replay::peek(&f.path) {
            Ok(s) => {
                let mine = me
                    .and_then(|id| s.players.iter().find(|p| p.account_id == id))
                    .map(|p| {
                        let won = if matches!(s.winner, 2 | 3) {
                            if p.team == s.winner { "胜" } else { "负" }
                        } else {
                            "-"
                        };
                        format!("{}（{won}）", hero(&p.hero))
                    })
                    .unwrap_or_else(|| "—".into());
                println!("{:<12} {:<10} {:>7} {:>6}  {mine}", s.match_id, ago(f.modified), size, clock(s.playback_time));
            }
            Err(e) => println!("{:<12} {:<10} {:>7}  读不了：{e:#}", f.match_id, ago(f.modified), size),
        }
    }
    Ok(())
}

/// 读录像并选玩家：给了序号或账号就用，否则找自己
fn load(dir: &std::path::Path, which: &str, player: Option<u64>) -> Result<(replay::Replay, usize)> {
    let path = match which.parse::<u64>() {
        Ok(id) => dir.join(format!("{id}.dem")),
        Err(_) => PathBuf::from(which),
    };
    if !path.is_file() {
        bail!("本地没有这场录像：{}\n请先在游戏的「观战 → 比赛记录」里找到这场比赛，点「下载」。", path.display());
    }
    let r = replay::parse(&path)?;
    let me = game::steam::me();
    let player = match player {
        Some(n) if n < r.players.len() as u64 => n as usize,
        Some(acc) => r.players.iter().find(|p| p.account_id as u64 == acc).context("这场比赛里没有这个账号")?.player_id,
        None => {
            let id = me.context("认不出你的账号（Steam 没登录？），用 --player 指定玩家")?;
            r.players.iter().find(|p| p.account_id == id).map(|p| p.player_id).with_context(|| {
                format!("你（账号 {id}）不在这场比赛里，用 --player 指定要录谁")
            })?
        }
    };
    Ok((r, player))
}

fn plan(dir: &std::path::Path, which: &str, player: Option<u64>, p: &Params) -> Result<()> {
    let (r, player) = load(dir, which, player)?;
    let me = game::steam::me();

    println!("比赛 {}  游戏版本 {}", r.match_id, r.game_build);
    for pl in &r.players {
        let side = if pl.team == 2 { "天辉" } else { "夜魇" };
        let kills = r.kills.iter().filter(|k| k.killer == Some(pl.player_id)).count();
        let mark = match (pl.player_id == player, Some(pl.account_id) == me) {
            (true, true) => "← 录这个（你）",
            (true, false) => "← 录这个",
            (false, true) => "（你）",
            _ => "",
        };
        println!("  #{} {side} {:<20} 击杀 {kills:>2}  {} {mark}", pl.player_id, hero(&pl.hero), pl.name);
    }

    let clips = clips::plan(&r, player, p);
    println!(
        "\n片段规则：{}，伤害间隔 {}s，起点上限 {}s，开打前 {}s，击杀后 {}s，{}s 内的击杀合并，片段内 ≤{}s 的空档保留",
        p.anchor.label(),
        p.damage_gap,
        p.max_lead,
        p.pre,
        p.post,
        p.merge_gap,
        p.keep_gap
    );
    if clips.is_empty() {
        println!("这名玩家整场没有击杀，没有可录的片段。");
        return Ok(());
    }
    println!("\n{:>3}  {:<13} {:>6}  {:<28} {:>4}  文件名", "#", "时间", "时长", "击杀", "段数");
    let n = naming();
    for (i, c) in clips.iter().enumerate() {
        let victims: Vec<&str> = c.kills.iter().map(|&k| hero(&r.players[r.kills[k].victim].hero)).collect();
        let range = format!("{}–{}", clock(c.start()), clock(c.end()));
        println!(
            "{:>3}  {range:<13} {:>5.1}s  {:<28} {:>4}  {}.mp4",
            i + 1,
            c.duration(),
            victims.join(", "),
            c.spans.len(),
            clips::file_name(&r, c, &n)
        );
    }
    let total: f32 = clips.iter().map(|c| c.duration()).sum();
    let spans: usize = clips.iter().map(|c| c.spans.len()).sum();
    let secs: f32 = clips.iter().map(|c| c.estimated_seconds(p)).sum();
    println!(
        "\n共 {} 个片段，成片 {:.0} 秒，分 {spans} 段录。预计录制约 {:.1} 分钟（不含启动游戏）。",
        clips.len(),
        total,
        secs / 60.0
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_rules_and_clips_validation() {
        assert_eq!(parse_resolution("1920x1080").unwrap(), (1920, 1080));
        assert!(parse_resolution("1921x1080").is_err());
        assert!(parse_resolution("100x100").is_err());
        assert!(parse_resolution("99999x1080").is_err());
        assert!(parse_non_neg_secs("3.5").is_ok());
        assert!(parse_non_neg_secs("-1").is_err());
        assert!(parse_non_neg_secs("NaN").is_err());
        assert!(parse_non_neg_secs("inf").is_err());
        assert_eq!(dedup_preserve_order(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);
    }
}
