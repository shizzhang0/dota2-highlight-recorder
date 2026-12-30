//! 按比赛 ID 下载录像。
//!
//! 录像地址形如 `http://replay{cluster}.valve.net/570/{match_id}_{salt}.dem.bz2`（国服是 dota2.com.cn），
//! 其中 salt 只有游戏协调服务器（GC）给得出。这里借 OpenDota：它取到 salt 后会在比赛详情里给出 replay_url，
//! 没有时可以请求它去取。录像在 Valve 服务器上只保留一段时间，过期后就下不到了
//! （2026-10-27 实测国服 08-19 的录像两个多月后仍能下载，保留多久说不准，只能真去下）。
//!
//! 只用 OpenDota 的"按比赛查"：它的"按玩家列比赛"会落后几个月（2026-10-27 实测），不可靠。
//!
//! 下载时报进度（`Progress`），可以取消（`cancel` 标记设成 true，错误里带 [`Cancelled`]）；边下边解压写盘，不把整个压缩包读进内存。

use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const OPENDOTA: &str = "https://api.opendota.com/api";
/// 压缩包最大 512 MiB，解压后最大 2 GiB（防明文 HTTP 链路上的解压炸弹写满磁盘）
const MAX_COMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DECOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Valve / 完美世界官方录像 CDN 域名白名单
const ALLOWED_REPLAY_DOMAINS: [&str; 5] = ["valve.net", "wmsj.cn", "dota2.com.cn", "pwrd.com", "steamcontent.com"];
const MAX_REDIRECTS: usize = 3;

/// 确定下不到的原因（不是网络之类的临时问题），界面按种类给出提示
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// OpenDota 没有这场比赛（比赛 ID 不对）
    NoMatch,
    /// 等了一阵 OpenDota 还是没取到录像地址
    NoUrl,
    /// Valve 服务器上已经没有这个录像文件
    Expired,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Unavailable::NoMatch => "OpenDota 没有这场比赛，比赛 ID 不对？",
            Unavailable::NoUrl => "OpenDota 取不到这场的录像地址",
            Unavailable::Expired => "录像已过期，Valve 服务器上已经没有这个文件",
        })
    }
}

impl std::error::Error for Unavailable {}

/// 用户取消了下载
#[derive(Debug, Clone, Copy)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("下载已取消")
    }
}

impl std::error::Error for Cancelled {}

/// 下载进行到哪一步了，报给界面
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// 向 OpenDota 要录像地址
    FindingUrl,
    /// OpenDota 还没有地址，已经请它去取，等了 `waited_secs` 秒（最多等 `max_secs` 秒）
    WaitingForUrl { waited_secs: u64, max_secs: u64 },
    /// 下载中：已经下了 `done` 字节（压缩包），共 `total` 字节（服务器没报大小就是 None）
    Downloading { done: u64, total: Option<u64> },
    /// 下完了，正在写完、改名
    Saving,
}

/// 进度最多这么久报一次
const REPORT_EVERY: Duration = Duration::from_millis(200);

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::SeqCst) {
        return Err(Cancelled.into());
    }
    Ok(())
}

/// 404 / 410 当作"没有这个东西"
fn not_found(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::StatusCode(404 | 410))
}

/// 网络问题（连接被断、TLS 握手失败、超时）以及瞬时 429/5xx 重试 2 次（指数退避）；404/410 等明确客户端错误不重试。
/// 2026-11-10 实测连 OpenDota 偶尔握手时被断（`native-tls: unexpected EOF during handshake`），马上再试就好了
fn with_retry<T>(cancel: Option<&AtomicBool>, mut call: impl FnMut() -> Result<T, ureq::Error>) -> Result<T, ureq::Error> {
    let mut tries = 0u32;
    loop {
        match call() {
            Err(e)
                if (!matches!(e, ureq::Error::StatusCode(_)) || matches!(e, ureq::Error::StatusCode(429 | 500..=599)))
                    && tries < 2 =>
            {
                tries += 1;
                let steps = 8 * tries;
                for _ in 0..steps {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(e);
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            r => return r,
        }
    }
}

fn tls_config() -> TlsConfig {
    // 用 Windows 证书库校验，而不是 ureq 自带的根证书列表
    TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build()
}

/// 查 OpenDota API 用：请求小，给较短的总超时
fn api_agent() -> Agent {
    Agent::config_builder()
        .tls_config(tls_config())
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(45)))
        .build()
        .into()
}

/// 下大录像用：不设总时长硬上限（慢网速下 100MB 录像可能超过 5 分钟），改为连接与收包超时。
/// 关闭自动重定向，由调用方对每个跳转目标重新做域名白名单校验，防止通过 302 绕过 SSRF 防护
fn stream_agent() -> Agent {
    Agent::config_builder()
        .tls_config(tls_config())
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// 校验录像地址：只允许 http/https、禁止 `@` userinfo 与 IP 字面量、域名必须命中官方录像 CDN 白名单
pub(crate) fn validate_replay_url(url: &str) -> Result<()> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .context("录像地址协议不受支持")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        bail!("录像地址格式无效");
    }
    if authority.starts_with('[') {
        bail!("录像地址不允许使用 IP 地址");
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if port.parse::<u16>().is_ok() => h,
        Some(_) => bail!("录像地址端口无效"),
        None => authority,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host.starts_with('.')
        || host.contains("..")
        || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        bail!("录像地址域名无效");
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        bail!("录像地址不允许使用 IP 地址");
    }
    let allowed = ALLOWED_REPLAY_DOMAINS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
    if !allowed {
        bail!("不受信任的录像下载地址：{host}");
    }
    Ok(())
}

fn opendota_match_with(agent: &Agent, match_id: u64, cancel: Option<&AtomicBool>) -> Result<serde_json::Value> {
    let mut resp = match with_retry(cancel, || agent.get(format!("{OPENDOTA}/matches/{match_id}")).call()) {
        Err(e) if not_found(&e) => return Err(Unavailable::NoMatch.into()),
        Err(e) => {
            if let Some(c) = cancel {
                check(c)?;
            }
            return Err(e).context("查询 OpenDota 比赛详情失败");
        }
        Ok(r) => r,
    };
    resp.body_mut().read_json().context("OpenDota 返回的不是 JSON")
}

fn opendota_match(match_id: u64, cancel: Option<&AtomicBool>) -> Result<serde_json::Value> {
    opendota_match_with(&api_agent(), match_id, cancel)
}

/// OpenDota 已知的录像地址；还没取到 salt 时为 None
pub fn replay_url(match_id: u64) -> Result<Option<String>> {
    replay_url_with(&api_agent(), match_id, None)
}

fn replay_url_with(agent: &Agent, match_id: u64, cancel: Option<&AtomicBool>) -> Result<Option<String>> {
    let v = opendota_match_with(agent, match_id, cancel)?;
    Ok(v["replay_url"].as_str().filter(|s| !s.is_empty()).map(str::to_owned))
}

/// OpenDota（即 Valve 官方统计）里每个玩家的击杀、死亡数，按录像里的玩家序号 0–9 排列，
/// 用来核对解析结果。OpenDota 的 player_slot 是 0–4 和 128–132
pub fn official_kills_deaths(match_id: u64) -> Result<Vec<(u32, u32)>> {
    let v = opendota_match(match_id, None)?;
    let players = v["players"].as_array().context("OpenDota 没有这场比赛的玩家数据")?;
    let mut out = vec![(0, 0); 10];
    for p in players {
        let slot = p["player_slot"].as_u64().context("缺 player_slot")? as usize;
        let i = if slot >= 128 { slot - 128 + 5 } else { slot };
        if i < 10 {
            out[i] = (p["kills"].as_u64().unwrap_or(0) as u32, p["deaths"].as_u64().unwrap_or(0) as u32);
        }
    }
    Ok(out)
}

/// 按比赛 ID 下载录像到 `dest`：先查（必要时请 OpenDota 去取）录像地址，下载到临时文件，完整解压后再改名，
/// 免得游戏或列表读到下了一半的文件。确定下不到时，错误里带 [`Unavailable`]；取消了带 [`Cancelled`]（都用 `downcast_ref` 取）
pub fn download_match(match_id: u64, dest: &Path, progress: &mut dyn FnMut(Progress), cancel: &AtomicBool) -> Result<()> {
    let url = request_replay_url(match_id, Duration::from_secs(120), progress, cancel)?;
    let part = dest.with_extension("dem.part");
    let result = download(&url, &part, progress, cancel).and_then(|()| std::fs::rename(&part, dest).context("下载完了却改不了名"));
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// 请 OpenDota 去取这场比赛的录像信息，然后等它给出地址（每 10 秒问一次，免得请求太多；每秒报一次等了多久）
pub fn request_replay_url(match_id: u64, wait: Duration, progress: &mut dyn FnMut(Progress), cancel: &AtomicBool) -> Result<String> {
    progress(Progress::FindingUrl);
    let agent = api_agent();
    if let Some(url) = replay_url_with(&agent, match_id, Some(cancel))? {
        return Ok(url);
    }
    check(cancel)?;
    if let Err(e) = with_retry(Some(cancel), || agent.post(format!("{OPENDOTA}/request/{match_id}")).send_empty()) {
        check(cancel)?;
        return Err(e).context("请求 OpenDota 解析失败");
    }
    let started = Instant::now();
    let mut asked = Instant::now();
    while started.elapsed() < wait {
        progress(Progress::WaitingForUrl { waited_secs: started.elapsed().as_secs(), max_secs: wait.as_secs() });
        for _ in 0..4 {
            check(cancel)?;
            std::thread::sleep(Duration::from_millis(250));
        }
        if asked.elapsed() >= Duration::from_secs(10) {
            asked = Instant::now();
            if let Some(url) = replay_url_with(&agent, match_id, Some(cancel))? {
                return Ok(url);
            }
        }
    }
    Err(Unavailable::NoUrl.into())
}

/// 读压缩包时顺便数字节、报进度、看有没有取消
struct Counting<'a, R> {
    inner: R,
    done: u64,
    total: Option<u64>,
    reported: Instant,
    progress: &'a mut dyn FnMut(Progress),
    cancel: &'a AtomicBool,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // 取消了就让读出错（不能用 Interrupted：io::copy 会重试），调用方看标记换成 Cancelled
        if self.cancel.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(Cancelled));
        }
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        if self.reported.elapsed() >= REPORT_EVERY || n == 0 {
            self.reported = Instant::now();
            (self.progress)(Progress::Downloading { done: self.done, total: self.total });
        }
        Ok(n)
    }
}

/// 读满最多 4 字节文件头（不能只调一次 fill_buf：弱网首包可能只有 1–3 字节，会误判格式）
fn read_head(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(4);
    let mut buf = [0u8; 4];
    while head.len() < 4 {
        let n = r.read(&mut buf[..4 - head.len()])?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    Ok(head)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Zstd,
    Bzip2,
    Raw,
}

fn detect_format(head: &[u8]) -> Option<Format> {
    match head {
        [0x28, 0xB5, 0x2F, 0xFD] => Some(Format::Zstd),
        [b'B', b'Z', b'h', _] => Some(Format::Bzip2),
        [b'P', b'B', b'D', b'E'] => Some(Format::Raw),
        _ => None,
    }
}

fn copy_bounded(src: &mut impl Read, out: &mut impl Write, limit: u64) -> Result<u64> {
    let mut limited = src.take(limit + 1);
    let n = std::io::copy(&mut limited, out).context("下载或解压失败")?;
    if n > limit {
        bail!("录像解压后体积超过上限（{} MiB）", limit / (1024 * 1024));
    }
    Ok(n)
}

/// 下载并解压到 dest（.dem），边下边解压。服务器上的文件虽然叫 .dem.bz2，实际可能是 zstd 压缩，按文件头识别
pub fn download(url: &str, dest: &Path, progress: &mut dyn FnMut(Progress), cancel: &AtomicBool) -> Result<()> {
    check(cancel)?;
    let agent = stream_agent();
    let mut current_url = url.to_owned();
    let mut resp = {
        let mut hops = 0;
        loop {
            validate_replay_url(&current_url)?;
            let r = match with_retry(Some(cancel), || agent.get(&current_url).call()) {
                Err(e) if not_found(&e) => return Err(Unavailable::Expired.into()),
                Err(e) => {
                    check(cancel)?;
                    return Err(e).with_context(|| format!("下载失败 {current_url}"));
                }
                Ok(r) => r,
            };
            if r.status().is_redirection() {
                if hops >= MAX_REDIRECTS {
                    bail!("录像地址重定向次数过多");
                }
                let loc = r
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .context("录像重定向缺少 Location")?;
                current_url = loc.to_owned();
                hops += 1;
                continue;
            }
            break r;
        }
    };
    let total = resp.body().content_length();
    if total.is_some_and(|n| n > MAX_COMPRESSED_BYTES) {
        bail!("录像压缩包体积超过上限（{} MiB）", MAX_COMPRESSED_BYTES / (1024 * 1024));
    }
    progress(Progress::Downloading { done: 0, total });
    let body = resp.body_mut().with_config().limit(MAX_COMPRESSED_BYTES).reader();
    let counting = Counting { inner: body, done: 0, total, reported: Instant::now(), progress: &mut *progress, cancel };
    let mut src = BufReader::with_capacity(1 << 16, counting);
    let head = match read_head(&mut src) {
        Ok(h) => h,
        Err(e) => {
            check(cancel)?;
            return Err(e).context("读取录像文件头失败");
        }
    };
    let Some(fmt) = detect_format(&head) else {
        bail!("无法识别的录像文件格式");
    };
    let mut full = Cursor::new(head).chain(src);
    let mut out = BufWriter::new(File::create(dest).with_context(|| format!("无法写入 {}", dest.display()))?);
    let copied = match fmt {
        Format::Zstd => match ruzstd::decoding::StreamingDecoder::new(&mut full) {
            Ok(mut d) => copy_bounded(&mut d, &mut out, MAX_DECOMPRESSED_BYTES),
            Err(e) => {
                check(cancel)?;
                Err(e).context("zstd 解压失败")
            }
        },
        Format::Bzip2 => copy_bounded(&mut bzip2::read::BzDecoder::new(&mut full), &mut out, MAX_DECOMPRESSED_BYTES),
        Format::Raw => copy_bounded(&mut full, &mut out, MAX_DECOMPRESSED_BYTES),
    };
    if let Err(e) = copied {
        drop(out);
        let _ = std::fs::remove_file(dest);
        check(cancel)?;
        return Err(e);
    }
    drop(full);
    progress(Progress::Saving);
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneByte<'a>(&'a [u8]);
    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }

    #[test]
    fn short_first_reads_still_detect_format_and_preserve_stream() {
        let payload = b"PBDEMS2_hello";
        let mut r = OneByte(payload);
        let head = read_head(&mut r).unwrap();
        assert_eq!(detect_format(&head), Some(Format::Raw));
        let mut all = Vec::new();
        Cursor::new(head).chain(r).read_to_end(&mut all).unwrap();
        assert_eq!(all, payload);
    }

    #[test]
    fn replay_url_allowlist_checks_domains_and_blocks_ssrf() {
        assert!(validate_replay_url("http://replay185.valve.net/570/123_456.dem.bz2").is_ok());
        assert!(validate_replay_url("http://replay224.wmsj.cn/570/123_456.dem.bz2").is_ok());
        assert!(validate_replay_url("https://replay1.dota2.com.cn/570/123.dem.bz2").is_ok());
        assert!(validate_replay_url("http://replay1.pwrd.com/570/123.dem.bz2").is_ok());
        // 拒绝非白名单、前缀欺骗、userinfo、非法域名字符、越界端口与 IP 字面量
        assert!(validate_replay_url("http://evil-valve.net/570/1.dem").is_err());
        assert!(validate_replay_url("http://valve.net@127.0.0.1/570/1.dem").is_err());
        assert!(validate_replay_url(r"http://127.0.0.1\.valve.net/570/1.dem").is_err());
        assert!(validate_replay_url("http://replay1.valve.net:99999/570/1.dem").is_err());
        assert!(validate_replay_url("http://127.0.0.1/570/1.dem").is_err());
        assert!(validate_replay_url("http://[::1]/570/1.dem").is_err());
        assert!(validate_replay_url("file:///C:/Windows/win.ini").is_err());
    }

    #[test]
    fn copy_bounded_stops_oversized_stream() {
        let data = vec![b'a'; 100];
        let mut out = Vec::new();
        assert_eq!(copy_bounded(&mut Cursor::new(&data), &mut out, 100).unwrap(), 100);
        let mut out2 = Vec::new();
        assert!(copy_bounded(&mut Cursor::new(&data), &mut out2, 99).is_err());
    }
}
