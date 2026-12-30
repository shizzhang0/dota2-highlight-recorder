//! 游戏控制台的 TCP 接口。
//!
//! 游戏带 `-netconport <端口>` 启动后会在本机监听该端口：连上后收到的是控制台输出（逐行文本），
//! 发过去的每一行都当作一条控制台命令执行。

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// 读线程与调用方之间的最大缓冲行数；满了丢弃最旧的行，避免读线程阻塞反压游戏 TCP 或停写 console.log
const MAX_QUEUED_LINES: usize = 4096;

struct LineQueue {
    buf: VecDeque<String>,
    closed: bool,
}

struct LineChannel {
    state: Mutex<LineQueue>,
    cv: Condvar,
}

impl LineChannel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LineQueue { buf: VecDeque::with_capacity(256), closed: false }),
            cv: Condvar::new(),
        })
    }

    fn push(&self, line: String) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if g.buf.len() >= MAX_QUEUED_LINES {
            g.buf.pop_front();
        }
        g.buf.push_back(line);
        self.cv.notify_one();
    }

    fn close(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        self.cv.notify_all();
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<String, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(line) = g.buf.pop_front() {
                return Ok(line);
            }
            if g.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            let (guard, res) = self.cv.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner());
            g = guard;
            if res.timed_out() && g.buf.is_empty() {
                return Err(if g.closed { RecvTimeoutError::Disconnected } else { RecvTimeoutError::Timeout });
            }
        }
    }
}

fn decode_line(raw: &[u8]) -> String {
    let trimmed = raw.strip_suffix(b"\n").unwrap_or(raw);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
    String::from_utf8_lossy(trimmed).into_owned()
}

/// 发一条不需要读回应的控制台命令（例如 `quit`），不启动后台读线程
pub fn send_once(port: u16, command: &str) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .with_context(|| format!("连不上游戏控制台 127.0.0.1:{port}，游戏是否带 -netconport {port} 启动？"))?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    stream.write_all(command.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

pub struct Netcon {
    stream: TcpStream,
    lines: Arc<LineChannel>,
    reader: Option<JoinHandle<()>>,
}

impl Drop for Netcon {
    fn drop(&mut self) {
        // 关闭连接让后台读线程立刻退出并释放 console.log 文件句柄（Windows 下未关闭的文件会挡住目录清理）
        let _ = self.stream.shutdown(Shutdown::Both);
        if let Some(t) = self.reader.take() {
            let _ = t.join();
        }
    }
}

impl Netcon {
    pub fn connect(port: u16) -> Result<Self> {
        Self::connect_inner(port, None)
    }

    /// 同 `connect`，另把收到的每行控制台输出（带距连接时的秒数）追加写进 `log`，供排查
    pub fn connect_logged(port: u16, log: &Path) -> Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(log).with_context(|| format!("打不开 {}", log.display()))?;
        Self::connect_inner(port, Some(file))
    }

    fn connect_inner(port: u16, mut log: Option<File>) -> Result<Self> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .with_context(|| format!("连不上游戏控制台 127.0.0.1:{port}，游戏是否带 -netconport {port} 启动？"))?;
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone()?);
        let lines = LineChannel::new();
        let tx = lines.clone();
        let started = Instant::now();
        let reader = std::thread::spawn(move || {
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = decode_line(&raw);
                        if let Some(f) = log.as_mut() {
                            let _ = writeln!(f, "{:>8.2} {line}", started.elapsed().as_secs_f32());
                        }
                        tx.push(line);
                    }
                }
            }
            tx.close();
        });
        Ok(Self { stream, lines, reader: Some(reader) })
    }

    pub fn send(&mut self, command: &str) -> Result<()> {
        self.stream.write_all(command.as_bytes())?;
        self.stream.write_all(b"\n")?;
        Ok(())
    }

    /// 等到控制台真正能执行命令。游戏刚启动时端口很早就开了，但命令要等加载到一定程度才有回应
    pub fn wait_responsive(&mut self, timeout: Duration) -> Result<()> {
        let started = Instant::now();
        while started.elapsed() < timeout {
            crate::cancel::check()?;
            self.send("echo d2hr_ready")?;
            if self.wait_for(Duration::from_secs(2), |l| l.trim() == "d2hr_ready").is_some() {
                return Ok(());
            }
        }
        anyhow::bail!("等了 {timeout:?} 游戏控制台仍无回应")
    }

    /// 读控制台变量的当前值（输出形如 `snd_mute_losefocus = true`）
    pub fn get(&mut self, name: &str) -> Result<String> {
        self.drain(Duration::from_millis(100), Duration::from_millis(500));
        self.send(name)?;
        // 值为空时那一行是 `name = `，末尾空格可能被去掉，所以只认 `name =`
        let prefix = format!("{name} =");
        self.wait_for(Duration::from_secs(3), |l| l.trim_start().starts_with(&prefix))
            .map(|l| l.trim_start()[prefix.len()..].trim().to_owned())
            .with_context(|| format!("读不到控制台变量 {name}"))
    }

    /// 跳到录像的某个 tick 并等它完成（控制台输出 `Demo Skipping finished at tick N`）。
    /// 回放正暂停在目标 tick 时，游戏应该不会输出完成标志（2026-10-22：暂停在 62146 时再跳到 62146，
    /// 等满 60 秒都没有；是推断，下次测试用控制台日志确认），调用方要保证目标和当前位置不同
    pub fn seek(&mut self, tick: u32, timeout: Duration) -> Result<()> {
        self.drain(Duration::from_millis(100), Duration::from_millis(500));
        self.send(&format!("demo_gototick {tick}"))?;
        let done = format!("Demo Skipping finished at tick {tick}");
        self.wait_for(timeout, |l| matches_seek_done(l, &done))
            .map(drop)
            .with_context(|| format!("跳到 tick {tick} 没有完成"))
    }

    /// 收集 `quiet` 时间内没有新输出为止（最多 `max`）的所有输出行
    pub fn drain(&self, quiet: Duration, max: Duration) -> Vec<String> {
        let started = Instant::now();
        let mut last_rx = started;
        let mut out = Vec::new();
        while let Some(max_left) = max.checked_sub(started.elapsed()) {
            if crate::cancel::requested() {
                break;
            }
            let Some(quiet_left) = quiet.checked_sub(last_rx.elapsed()) else {
                break;
            };
            let wait = quiet_left.min(max_left).min(Duration::from_millis(250));
            match self.lines.recv_timeout(wait) {
                Ok(line) => {
                    out.push(line);
                    last_rx = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if last_rx.elapsed() >= quiet {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        out
    }

    /// 等到某行输出满足条件，返回该行；超时、连接断开或用户按了 Ctrl+C 返回 None
    pub fn wait_for(&self, timeout: Duration, mut pred: impl FnMut(&str) -> bool) -> Option<String> {
        let started = Instant::now();
        while let Some(left) = timeout.checked_sub(started.elapsed()) {
            if crate::cancel::requested() {
                return None;
            }
            // 分小段等，好及时响应 Ctrl+C
            match self.lines.recv_timeout(left.min(Duration::from_millis(300))) {
                Ok(line) if pred(&line) => return Some(line),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }
}

fn matches_seek_done(line: &str, done: &str) -> bool {
    line.trim_end().ends_with(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_line_survives_invalid_utf8_and_strips_crlf() {
        let s = decode_line(b"hello \xFF\xFE world\r\n");
        assert!(s.starts_with("hello ") && s.ends_with(" world"));
        assert!(!s.contains('\r') && !s.contains('\n'));
    }

    #[test]
    fn line_channel_drops_oldest_without_blocking() {
        let ch = LineChannel::new();
        for i in 0..(MAX_QUEUED_LINES + 5) {
            ch.push(format!("line {i}"));
        }
        assert_eq!(ch.recv_timeout(Duration::from_millis(10)).unwrap(), "line 5");
    }

    #[test]
    fn seek_done_does_not_prefix_match_longer_tick() {
        assert!(matches_seek_done("[Demo] Demo Skipping finished at tick 123  ", "Demo Skipping finished at tick 123"));
        assert!(!matches_seek_done("[Demo] Demo Skipping finished at tick 1234", "Demo Skipping finished at tick 123"));
    }
}
