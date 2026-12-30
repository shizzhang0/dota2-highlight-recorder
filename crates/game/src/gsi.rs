//! Game State Integration（GSI）：写入我们自己的配置文件，接收游戏推送的状态。
//!
//! 游戏启动时读取 `game/dota/cfg/gamestate_integration/*.cfg`，之后按配置把状态以 JSON POST 到指定地址。
//! 配置只在启动时读，改了要重启游戏才生效，所以端口和 token 都是固定的。
//! 请求体上限、token 校验、写配置的写法移植自 dota2-game-helper2 的 `gsi.rs` / `gsicfg.rs`。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

/// 默认端口：紧挨 netcon 的 2121，不在 Windows 临时端口范围内，避开 Steam 和 helper2 的 53000
pub const DEFAULT_PORT: u16 = 2122;
/// 固定 token：配置只在游戏启动时读，随机生成就意味着"游戏已开着"时永远得重启
const TOKEN: &str = "d2hr";
const CFG_NAME: &str = "gamestate_integration_d2hr.cfg";
/// 一包的上限。Dota 的包一般几 KB 到几十 KB，4MB 是"明显不是 Dota"
const MAX_BODY: usize = 4 * 1024 * 1024;
/// 请求头上限（防慢速大请求头）
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// 队列最多缓存的包数；满了丢弃最旧的包，避免长录制无界涨内存
const MAX_QUEUE: usize = 128;

fn cfg_text(port: u16) -> String {
    // heartbeat 1 秒：回放暂停时状态不变，没有心跳就收不到包，等确认时会误判超时。
    // data 只要 map 和 hero：用到 map.clock_time / paused / matchid / game_state 和 hero.*.selected_unit
    format!(
        r#""d2hr"
{{
  "uri" "http://127.0.0.1:{port}/"
  "timeout" "5.0"
  "buffer" "0.1"
  "throttle" "0.1"
  "heartbeat" "1.0"
  "auth"
  {{
    "token" "{TOKEN}"
  }}
  "data"
  {{
    "map" "1"
    "hero" "1"
  }}
}}
"#
    )
}

fn cfg_path() -> Result<PathBuf> {
    Ok(crate::launch::game_dir()?.join(r"dota\cfg\gamestate_integration").join(CFG_NAME))
}

/// 写入我们的 GSI 配置（内容相同就不重写）。返回配置是否有变化：有变化而游戏已经开着，就得重启游戏才生效
pub fn install(port: u16) -> Result<bool> {
    let path = cfg_path()?;
    let text = cfg_text(port);
    if std::fs::read_to_string(&path).is_ok_and(|s| s == text) {
        return Ok(false);
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, text).with_context(|| format!("写不了 GSI 配置 {}", path.display()))?;
    Ok(true)
}

/// 删掉我们的 GSI 配置（只删自己那一个文件）。上次异常退出留下的也用它清
pub fn remove() -> Result<()> {
    let path = cfg_path()?;
    if path.is_file() {
        std::fs::remove_file(&path).with_context(|| format!("删不掉 GSI 配置 {}", path.display()))?;
    }
    Ok(())
}

/// 端口能不能绑定。被占用就报错提示换端口，不悄悄换（换了配置就得重启游戏）
pub fn check_port(port: u16) -> Result<()> {
    TcpListener::bind(("127.0.0.1", port))
        .map(drop)
        .map_err(|e| anyhow!("GSI 端口 {port} 被占用（{e}），用 --gsi-port 换一个"))
}

struct QueueState {
    buf: VecDeque<Value>,
    closed: bool,
}

/// 有界 GSI 收包队列（满时丢弃最旧的包，兼容 `recv_timeout` / `try_recv` 接口）
pub struct Receiver {
    inner: Arc<(Mutex<QueueState>, Condvar)>,
}

impl Receiver {
    fn new() -> (Self, Arc<(Mutex<QueueState>, Condvar)>) {
        let inner = Arc::new((Mutex::new(QueueState { buf: VecDeque::with_capacity(32), closed: false }), Condvar::new()));
        (Self { inner: inner.clone() }, inner)
    }

    pub fn try_recv(&self) -> Result<Value, TryRecvError> {
        let mut g = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = g.buf.pop_front() {
            Ok(v)
        } else if g.closed {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Value, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(v) = g.buf.pop_front() {
                return Ok(v);
            }
            if g.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            let (guard, res) = self.inner.1.wait_timeout(g, left).unwrap_or_else(|e| e.into_inner());
            g = guard;
            if res.timed_out() && g.buf.is_empty() {
                return Err(if g.closed { RecvTimeoutError::Disconnected } else { RecvTimeoutError::Timeout });
            }
        }
    }
}

fn push_packet(q: &(Mutex<QueueState>, Condvar), v: Value) {
    let mut g = q.0.lock().unwrap_or_else(|e| e.into_inner());
    if g.buf.len() >= MAX_QUEUE {
        g.buf.pop_front();
    }
    g.buf.push_back(v);
    q.1.notify_one();
}

fn close_queue(q: &(Mutex<QueueState>, Condvar)) {
    let mut g = q.0.lock().unwrap_or_else(|e| e.into_inner());
    g.closed = true;
    q.1.notify_all();
}

/// 正在监听的 GSI 端口。当作收包的通道用（`Deref` 到 [`Receiver`]）；离开作用域时停掉服务器、释放端口。
/// 桌面应用在同一个进程里连续录很多次，不释放的话第二次就会报端口被占用（2026-10-26 测试时遇到）
pub struct Listener {
    rx: Receiver,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Deref for Listener {
    type Target = Receiver;
    fn deref(&self) -> &Receiver {
        &self.rx
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 主动连一次自己唤醒阻塞中的 accept()，端口随监听线程退出立刻释放
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 监听 127.0.0.1:port，收到的每个包解析成 JSON 送进有界通道。
/// 为每个连接设读写超时、立即响应 Dota 2 libcurl 的 `Expect: 100-continue`、支持 `Content-Length` 与 `chunked`，
/// 避免慢连接卡死监听或在 `Drop` 时死锁。
pub fn listen(port: u16) -> Result<Listener> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| anyhow!("无法监听 GSI 端口 {port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| anyhow!("拿不到 GSI 监听地址：{e}"))?;
    let (rx, q) = Receiver::new();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut warned = false;
        while !stop2.load(Ordering::SeqCst) {
            let Ok((stream, _)) = listener.accept() else { break };
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            if let Some(body) = handle_http(stream) {
                let Ok(mut v) = serde_json::from_str::<Value>(&body) else { continue };
                match v.get("auth").and_then(|a| a.get("token")).and_then(Value::as_str) {
                    Some(TOKEN) => {}
                    Some(_) => continue,
                    None => {
                        if !warned {
                            warned = true;
                            eprintln!("[gsi] 包里没有 auth 段，先照收（可能是旧配置）");
                        }
                    }
                }
                if let Some(o) = v.as_object_mut() {
                    o.remove("auth");
                }
                push_packet(&q, v);
            }
        }
        close_queue(&q);
    });
    Ok(Listener { rx, addr, stop, thread: Some(thread) })
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let msg = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = stream.write_all(msg.as_bytes());
    let _ = stream.flush();
}

/// 处理一条 GSI HTTP/1.1 请求，返回 UTF-8 请求体（格式错误、超限或超时返回 None）
fn handle_http(stream: TcpStream) -> Option<String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut writer = stream.try_clone().ok()?;
    let mut reader = BufReader::new(stream);

    // 1. 读请求行 + 请求头（限总字节数）
    let mut header_bytes = 0usize;
    let mut req_line = String::new();
    let n = read_header_line(&mut reader, &mut req_line, MAX_HEADER_BYTES)?;
    if n == 0 {
        return None;
    }
    header_bytes += n;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut expect_continue = false;
    loop {
        let mut line = String::new();
        let n = read_header_line(&mut reader, &mut line, MAX_HEADER_BYTES.saturating_sub(header_bytes))?;
        if n == 0 {
            return None;
        }
        header_bytes += n;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if k.eq_ignore_ascii_case("expect") && v.eq_ignore_ascii_case("100-continue") {
                expect_continue = true;
            }
        }
    }

    if content_length.is_some_and(|len| len > MAX_BODY) {
        respond(&mut writer, "413 Payload Too Large", "too large");
        return None;
    }
    // Dota 2（libcurl）发送 >1KB 的 POST 时会带 Expect: 100-continue，不立刻回 100 会每包白等 1 秒
    if expect_continue {
        let _ = writer.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = writer.flush();
    }

    // 2. 读请求体
    let body_bytes = if chunked {
        match read_chunked(&mut reader, MAX_BODY) {
            Ok(b) => b,
            Err(TooLarge) => {
                respond(&mut writer, "413 Payload Too Large", "too large");
                return None;
            }
            Err(IoOrBad) => return None,
        }
    } else if let Some(len) = content_length {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).ok()?;
        buf
    } else {
        Vec::new()
    };

    respond(&mut writer, "200 OK", "ok");
    String::from_utf8(body_bytes).ok()
}

fn read_header_line(r: &mut impl BufRead, out: &mut String, max: usize) -> Option<usize> {
    let mut raw = Vec::new();
    let mut total = 0usize;
    loop {
        let avail = r.fill_buf().ok()?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > max {
                return None;
            }
            raw.extend_from_slice(&avail[..take]);
            r.consume(take);
            total += take;
            break;
        }
        let take = avail.len();
        if total + take > max {
            return None;
        }
        raw.extend_from_slice(avail);
        r.consume(take);
        total += take;
    }
    *out = String::from_utf8_lossy(&raw).into_owned();
    Some(total)
}

enum ChunkErr {
    TooLarge,
    IoOrBad,
}
use ChunkErr::*;

fn read_chunked(r: &mut impl BufRead, limit: usize) -> std::result::Result<Vec<u8>, ChunkErr> {
    let mut out = Vec::new();
    loop {
        let mut line = String::new();
        let n = read_header_line(r, &mut line, 1024).ok_or(IoOrBad)?;
        if n == 0 {
            return Err(IoOrBad);
        }
        let size_hex = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| IoOrBad)?;
        if size == 0 {
            // 消耗尾部 CRLF / trailer 直到空行
            loop {
                let mut t = String::new();
                if read_header_line(r, &mut t, 1024).is_none_or(|k| k == 0) || t.trim().is_empty() {
                    break;
                }
            }
            return Ok(out);
        }
        if out.len().saturating_add(size) > limit {
            return Err(TooLarge);
        }
        let start = out.len();
        out.resize(start + size, 0);
        r.read_exact(&mut out[start..]).map_err(|_| IoOrBad)?;
        let mut crlf = [0u8; 2];
        r.read_exact(&mut crlf).map_err(|_| IoOrBad)?;
    }
}

/// 我们关心的几个字段
#[derive(Debug, Clone, Default)]
pub struct State {
    pub match_id: Option<u64>,
    /// 游戏时钟（秒，号角为 0），只精确到秒
    pub clock: Option<i64>,
    pub paused: bool,
    pub game_state: String,
    /// 当前追踪（选中）的玩家序号 0–9
    pub selected: Option<usize>,
}

impl State {
    pub fn from_json(v: &Value) -> State {
        let map = &v["map"];
        let mut selected = None;
        for team in ["team2", "team3"] {
            if let Some(o) = v["hero"][team].as_object() {
                for (k, h) in o {
                    if h["selected_unit"] == true {
                        selected = k.strip_prefix("player").and_then(|s| s.parse().ok());
                    }
                }
            }
        }
        State {
            match_id: map["matchid"].as_str().and_then(|s| s.parse().ok()),
            clock: map["clock_time"].as_i64(),
            paused: map["paused"] == true,
            game_state: map["game_state"].as_str().unwrap_or_default().to_string(),
            selected,
        }
    }
}

/// 清掉通道里积压的旧包
pub fn drain(rx: &Receiver) {
    while rx.try_recv().is_ok() {}
}

/// 等到满足条件的状态；`timeout` 内没等到就报错。先清掉通道里积压的旧包
pub fn wait_for(rx: &Receiver, timeout: Duration, what: &str, pred: impl FnMut(&State) -> bool) -> Result<State> {
    drain(rx);
    wait_next(rx, timeout, what, pred)
}

/// 同 `wait_for`，但不清旧包。用于"先 drain、再操作、再等"：回放暂停时几秒才一个包，
/// 操作之后再清，可能正好把反映操作结果的那个包清掉（2026-10-22 测试时按键追踪就这样误判超时）
pub fn wait_next(rx: &Receiver, timeout: Duration, what: &str, mut pred: impl FnMut(&State) -> bool) -> Result<State> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!("等了 {timeout:?} 还没等到：{what}（GSI 没收到包？游戏可能需要重启才能读到配置）");
        }
        crate::cancel::check()?;
        // 分小段等，好及时响应 Ctrl+C；通道已关闭时立刻失败而不是空转
        match rx.recv_timeout(left.min(Duration::from_millis(300))) {
            Ok(v) => {
                let s = State::from_json(&v);
                if pred(&s) {
                    return Ok(s);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("GSI 监听已关闭（等待：{what}）"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gsi_handles_expect_100_continue_and_chunked() {
        let listener = listen(0).unwrap();
        let addr = listener.local_addr();

        // 1. Expect: 100-continue（Dota 2 libcurl 发大包的行为）
        let body = r#"{"auth":{"token":"d2hr"},"map":{"matchid":"42","clock_time":120,"paused":false,"game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"}}"#;
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        write!(
            s,
            "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        let mut buf = [0u8; 64];
        let n = s.read(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("100 Continue"));
        s.write_all(body.as_bytes()).unwrap();
        let mut rest = String::new();
        let _ = s.read_to_string(&mut rest);
        assert!(rest.contains("200 OK"));
        let st = State::from_json(&listener.recv_timeout(Duration::from_secs(1)).unwrap());
        assert_eq!(st.match_id, Some(42));
        assert_eq!(st.clock, Some(120));

        // 2. Transfer-Encoding: chunked
        let body2 = r#"{"auth":{"token":"d2hr"},"map":{"matchid":"99","clock_time":5}}"#;
        let mut s2 = TcpStream::connect(addr).unwrap();
        write!(
            s2,
            "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            body2.len(),
            body2
        )
        .unwrap();
        let st2 = State::from_json(&listener.recv_timeout(Duration::from_secs(1)).unwrap());
        assert_eq!(st2.match_id, Some(99));
    }

    #[test]
    fn wait_next_bails_immediately_on_disconnect() {
        let (rx, q) = Receiver::new();
        close_queue(&q);
        let t0 = Instant::now();
        assert!(wait_next(&rx, Duration::from_secs(30), "test", |_| true).is_err());
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn listener_drop_is_fast() {
        let listener = listen(0).unwrap();
        let t0 = Instant::now();
        drop(listener);
        assert!(t0.elapsed() < Duration::from_secs(1));
    }
}
