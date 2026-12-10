//! `d2hr record`：录制流程在 `pipeline`，这里把进度打印出来、从标准输入读确认。

use std::io::{BufRead, Write};

use anyhow::{Result, bail};
use media::ffmpeg::Ffmpeg;
use pipeline::{Event, Host, Options, Selected};
use replay::Replay;

/// 把流程事件打印到终端。`task` 是在做什么（"录制" / "放录像"），用在提示语里
pub(crate) struct Console {
    pub(crate) task: &'static str,
}

impl Host for Console {
    fn event(&self, e: Event) {
        match e {
            Event::WaitingForDotaToQuit => {
                println!("Dota 正以普通模式运行。{}要带控制台端口（-netconport -insecure）重新启动游戏。", self.task);
                println!("请先退出 Dota（主菜单 → 退出游戏），退出后会自动继续；按 Ctrl+C 取消。");
            }
            Event::WaitingForSteam => println!("已打开 Steam，等它登录好（没登录的话请登录），好了会自动继续；按 Ctrl+C 取消。"),
            Event::LaunchingGame { args } => println!("启动游戏：{}", args.join(" ")),
            Event::MatchStarted { n, total, match_id } => println!("第 {n}/{total} 场：比赛 {match_id}"),
            Event::MatchFailed { n, match_id, reason, .. } => println!("第 {n} 场（比赛 {match_id}）没录成：{reason}，接着录下一场"),
            Event::ReplayLoaded
            | Event::SegmentStarted { .. }
            | Event::SegmentProgress { .. }
            | Event::CompileProgress { .. }
            | Event::GameWindow { .. } => {}
            Event::Recording { block_input, encoder, .. } => {
                println!("开始录制，用 {encoder} 编码。Dota 在最前面录；要停下，切回这里按 Ctrl+C。");
                if block_input {
                    println!("（发给 Dota 的点击和按键会被拦下，不影响录制）");
                }
            }
            Event::ClipStarted { n, total, index, name } => println!("[{n}/{total}] 片段 {index}：{name}"),
            Event::SegmentDone { from, to, secs, wall_secs } => {
                println!("  录 {}–{}：{secs:.1} 秒，用了 {wall_secs:.0} 秒", clips::mmss(from), clips::mmss(to))
            }
            Event::Retrying { reason, .. } => println!("  第一次没录好（{reason}），重来一次"),
            Event::ClipDone { path, secs, .. } => println!("  → {}（{secs:.1} 秒）", path.display()),
            Event::Compiling { n, total, name } => println!("生成第 {n}/{total} 个视频：{name}…"),
            Event::CompilationDone { path, secs } => println!("合集 → {}（{secs:.1} 秒）", path.display()),
            Event::RestoringWindowSize { width, height } => println!("让游戏退出，把显示设置里的窗口大小改回 {width}×{height}…"),
            Event::EndedHungGame => println!("游戏没有响应，已经结束了它"),
            Event::WindowSizeRestored { width, height } => println!("窗口大小已改回 {width}×{height}"),
            Event::WindowSizeNotRestored { width, height, error } => {
                println!("没能改回窗口大小（{error}），请在游戏的视频设置里自己改回 {width}×{height}")
            }
            Event::RestoreFailed { error } => println!("恢复游戏设置时出错：{error}"),
            Event::DiagnosticsKept { dir } => println!("排查用的控制台日志在 {}", dir.display()),
        }
    }

    fn confirm(&self, ask: &pipeline::Ask) -> bool {
        print!("{} [y/N] ", ask.text);
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("y")
    }
}

pub fn run(r: &Replay, player: usize, selected: &[Selected], ff: &Ffmpeg, o: &Options) -> Result<()> {
    // 第一次 Ctrl+C 只做标记：做完手上这一步就停，照常恢复设置
    game::cancel::install()?;
    let report = pipeline::run(&Console { task: "录制" }, r, player, selected, ff, o);

    let left: Vec<String> =
        selected.iter().map(|s| s.index).filter(|i| !report.completed.contains(i)).map(|i| i.to_string()).collect();
    if let Some(reason) = report.cancelled {
        println!("\n已停止（{}），游戏设置已恢复。", reason.describe());
    }
    if !report.files.is_empty() && (report.cancelled.is_some() || report.error.is_some()) {
        println!("已经做好的 {} 个文件：", report.files.len());
        for f in &report.files {
            println!("  {}", f.display());
        }
    }
    if (report.cancelled.is_some() || report.error.is_some()) && !left.is_empty() {
        println!("没录完的片段可以用 --clips {} 接着录。", left.join(","));
    }
    if let Some(e) = report.error {
        return Err(e);
    }
    if report.cancelled.is_some() {
        bail!("已停止");
    }
    println!("\n完成，用时 {:.1} 分钟，输出 {} 个文件：", report.elapsed.as_secs_f32() / 60.0, report.files.len());
    for f in &report.files {
        println!("  {}", f.display());
    }
    Ok(())
}
