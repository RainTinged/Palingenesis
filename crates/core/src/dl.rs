//! 下载器：aria2c 子进程封装（为「镜像下载」页下载 Windows ISO / PE 镜像准备）。
//!
//! - `aria2c.exe` 随包分发（`vendor/aria2/`，构建时复制到 exe 同目录），
//!   由本模块按需启动**外部进程**，不常驻、不链接其代码。
//! - 许可：aria2 为 GPL-2.0-or-later，作为独立外部进程使用，受其自身许可约束；
//!   主程序采用 PolyForm Noncommercial 1.0.0。随包附 `vendor/aria2/COPYING`
//!   （以及 OpenSSL 的 `LICENSE.OpenSSL`）与源码获取说明。
//! - 目前只做「阻塞下载 + 进度回调」；UI 侧用工作线程调用，不要放在绘制线程。

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

/// `Err` 里表示「被调用方主动停止」（不是失败）。已下载数据保留，可续传。
pub const CANCELED: &str = "已取消";

/// 主线程轮询取消 / 子进程退出的间隔：既保证取消在 ~50ms 内生效，也不空转。
const POLL_MS: u64 = 50;

/// 停止令牌：可克隆、跨线程置位。
///
/// 置位后正在运行的 [`download_with`] 会终止 aria2c 子进程；已下载数据与 `.aria2`
/// 控制文件保留，下次同一 URL + 同名文件调用 `download` 会从中断处续传。
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// 请求停止。
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn canceled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// 一次下载任务。
#[derive(Debug, Clone)]
pub struct Job {
    pub url: String,
    /// 保存目录（不存在会自动建）
    pub dir: String,
    /// 目标文件名；`None` = 由 URL 决定
    pub name: Option<String>,
    /// 每服务器并发连接数（默认 8）
    pub connections: u32,
    /// 分片数（默认 8）
    pub split: u32,
}

impl Job {
    pub fn new(url: &str, dir: &str) -> Self {
        Self {
            url: url.to_string(),
            dir: dir.to_string(),
            name: None,
            connections: 8,
            split: 8,
        }
    }
}

/// 进度快照（aria2 控制台读数解析；解析不到就只带原始行）。
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub percent: Option<f32>,
    pub done_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// 速度（B/s），来自 `DL:`
    pub speed_bps: Option<u64>,
    /// 当前连接数（`CN:`），用于底栏显示真实并发
    pub connections: Option<u32>,
    pub eta: Option<String>,
    /// 原文（调试/日志用）
    pub line: String,
}

/// P2-01 下载源策略：只接受 HTTPS；仅本机回环地址（localhost / 127.0.0.0/8 / ::1）允许 HTTP，
/// 供自建源或测试使用。其它协议（file/ftp 等）、无主机名的 URL 一律拒绝，避免误用明文或本地文件。
pub fn validate_download_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    let Some((scheme, rest)) = u.split_once("://") else {
        return Err("下载 URL 缺少协议（只支持 https://；本机回环测试可用 http://）".into());
    };
    if scheme.eq_ignore_ascii_case("https") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
        if authority.is_empty() {
            return Err("下载 URL 缺少主机名".into());
        }
        return Ok(());
    }
    if scheme.eq_ignore_ascii_case("http") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let hostport = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority);
        let host = if let Some(v6) = hostport.strip_prefix('[') {
            v6.split(']').next().unwrap_or("")
        } else {
            hostport.split(':').next().unwrap_or("")
        };
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host == "::1"
            || host == "[::1]"
            || host.strip_prefix("127.").is_some_and(|tail| {
                !tail.is_empty()
                    && tail.split('.').count() == 3
                    && tail
                        .split('.')
                        .all(|o| !o.is_empty() && o.len() <= 3 && o.parse::<u8>().is_ok())
            });
        if loopback {
            return Ok(());
        }
        return Err(format!(
            "下载 URL 必须使用 HTTPS：拒绝明文 HTTP（{u}；仅 localhost/127.x/::1 测试地址例外）"
        ));
    }
    Err(format!(
        "不支持的下载 URL 协议 {scheme}：只允许 https://（本机回环可 http://）"
    ))
}

/// 查找 aria2c.exe：只查 exe 同目录 / `Tools\` 及基于 exe 目录的开发目录绝对路径。
pub fn exe_path() -> Option<PathBuf> {
    if let Some(p) = crate::sibling_file("aria2c.exe") {
        return Some(p);
    }
    let exe_dir = crate::exe_dir();
    let mut cands: Vec<PathBuf> = vec![
        Path::new(&exe_dir).join("aria2c.exe"),
        Path::new(&exe_dir).join("Tools\\aria2c.exe"),
        Path::new(&exe_dir).join("tools\\aria2c.exe"),
    ];
    cands.push(Path::new(&exe_dir).join("..\\..\\vendor\\aria2\\aria2c.exe"));
    cands.push(Path::new(&exe_dir).join("vendor\\aria2\\aria2c.exe"));
    // 只接受基于 exe 目录的绝对候选；找不到就返回 None，不再回退当前目录/PATH 里的同名程序。
    cands.into_iter().find(|c| c.is_absolute() && c.is_file())
}

/// `aria2c --version` 的第一行（含版本号），失败为 `None`。
pub fn version() -> Option<String> {
    let exe = exe_path()?;
    let out = Command::new(&exe)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = crate::decode_console(&out.stdout);
    text.lines().next().map(|s| s.trim().to_string())
}

/// 阻塞下载；每读到一段 aria2 控制台读数就回调一次。
/// 返回 `Ok` = aria2 退出码 0（文件已完整写出）。
pub fn download<F>(job: &Job, on: F) -> Result<(), String>
where
    F: FnMut(&Progress),
{
    download_with(job, &Cancel::new(), on)
}

/// 同 [`download`]，但可被 [`Cancel`] 中止（中止返回 [`CANCELED`]）。
///
/// 续传说明：aria2 用 `--continue=true` + 同名 `.aria2` 控制文件；控制文件按
/// `--auto-save-interval=1` 每秒落盘，所以即便进程被强行结束（关机、任务管理器结束、
/// 断网导致子进程被杀），最多丢 1 秒的数据，下次接着下。
pub fn download_with<F>(job: &Job, cancel: &Cancel, on: F) -> Result<(), String>
where
    F: FnMut(&Progress),
{
    download_with_pid(job, cancel, None, on)
}

/// 同 [`download_with`]，额外把 aria2 子进程 PID 写进 `pid_out`（0 = 还没起来/已退出）。
///
/// 关窗时 UI 线程可以直接拿这个 PID 结束子进程，不必等 worker 线程反应过来。
pub fn download_with_pid<F>(
    job: &Job,
    cancel: &Cancel,
    pid_out: Option<&std::sync::atomic::AtomicU32>,
    mut on: F,
) -> Result<(), String>
where
    F: FnMut(&Progress),
{
    // 点暂停 / 取消可能发生在 worker 拿到调度之前：先查一次，别启动 aria2。
    if cancel.canceled() {
        return Err(CANCELED.to_string());
    }
    validate_download_url(&job.url)?;
    let exe = exe_path().ok_or_else(|| "找不到 aria2c.exe".to_string())?;
    let dir = Path::new(&job.dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("建目录失败：{e}"))?;
    let conns = job.connections.max(1).to_string();
    let split = job.split.max(1).to_string();

    let mut cmd = Command::new(&exe);
    crate::hide_console(&mut cmd);
    cmd.arg("--no-conf")
        .args(["--console-log-level=notice"])
        .args(["--summary-interval=1"])
        .args(["--file-allocation=none"])
        .args(["--allow-overwrite=true"])
        .args(["--auto-file-renaming=false"])
        // 断点续传：接着已有的半成品 + `.aria2` 控制文件继续
        .args(["--continue=true"])
        // 控制文件每秒落盘；默认 60 秒，崩溃/强杀会白丢一大段
        .args(["--auto-save-interval=1"])
        // 大文件（6 GB ISO）网络抖动时自动重试
        .args(["--max-tries=5"])
        .args(["--retry-wait=3"])
        .args(["--connect-timeout=20"])
        .args(["--timeout=60"])
        .args(["--min-split-size=1M"])
        .arg(format!("--max-connection-per-server={conns}"))
        .arg(format!("--split={split}"))
        .arg("--dir")
        .arg(dir);
    if let Some(n) = job.name.as_deref().filter(|n| !n.is_empty()) {
        cmd.arg("--out").arg(n);
    }
    cmd.arg(&job.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null());

    // 建目录 / 组参数之后、真正 spawn 之前再查一次，缩小「取消与启动」的竞态窗口。
    if cancel.canceled() {
        return Err(CANCELED.to_string());
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 aria2c 失败：{e}"))?;
    if let Some(p) = pid_out {
        p.store(child.id(), Ordering::SeqCst);
    }
    let Some(stdout) = child.stdout.take() else {
        // 已经 spawn：任何错误路径都必须 kill + wait，确认回收后才清 PID。
        let _ = reap_child(&mut child, pid_out);
        return Err("拿不到 aria2 输出".to_string());
    };

    // stdout 的阻塞读交给 reader 线程；主线程用 recv_timeout 轮询取消，
    // 这样 aria2 长时间没有输出（重连 / 卡住）时也点得动「暂停」。
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let mut buf = [0u8; 1024];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\r' || b == b'\n' {
                            if !pending.is_empty() {
                                let line = crate::decode_console(&pending);
                                pending.clear();
                                if !line.is_empty() && tx.send(Ok(line)).is_err() {
                                    return; // 主线程已不再收行（已取消/已退出）
                                }
                            }
                        } else {
                            pending.push(b);
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(format!("读 aria2 输出失败：{e}")));
                    return;
                }
            }
        }
        if !pending.is_empty() {
            let line = crate::decode_console(&pending);
            if !line.is_empty() {
                let _ = tx.send(Ok(line));
            }
        }
    });

    let mut outcome: Result<(), String> = Ok(());
    let mut aria_error_hint = String::new();
    let mut speed_meter = SpeedMeter::new();
    loop {
        if cancel.canceled() {
            outcome = Err(CANCELED.to_string());
            break;
        }
        match rx.recv_timeout(Duration::from_millis(POLL_MS)) {
            Ok(Ok(line)) => {
                if let Some(h) = aria_error_line(&line) {
                    if !aria_error_hint.is_empty() {
                        aria_error_hint.push(' ');
                    }
                    aria_error_hint.push_str(&h);
                }
                let mut progress = parse_progress(&line);
                speed_meter.apply(&mut progress);
                on(&progress);
            }
            Ok(Err(e)) => {
                outcome = Err(e);
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            // stdout 已关闭：aria2 即将退出，转到 try_wait 轮询（仍可响应取消）。
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if outcome.is_ok() {
        outcome = wait_child(&mut child, cancel, pid_out);
    }
    // 取消 / 读失败 / 等待失败 / 非零退出：统一 kill + wait；只有确认回收才清 PID。
    // （wait_child 对已退出的子进程已清过 PID，重复 kill/wait 无害。）
    if outcome.is_err() {
        let _ = reap_child(&mut child, pid_out);
    }
    if !cancel.canceled() {
        if let Err(ref mut e) = outcome {
            if let Some(detail) = describe_aria2_error(&aria_error_hint) {
                *e = detail;
            } else if let Some(summary) = aria_error_line_summary(&aria_error_hint) {
                if e.starts_with("aria2 退出码") {
                    e.push_str(&format!("：{summary}"));
                }
            }
        }
        // 下载源证书错误：先 curl --ssl-no-revoke（仍校验证书链/主机名，只跳过在线吊销）；
        // 如果仍然因证书失败，按用户要求忽略证书校验再试（curl --insecure）——能下就下。
        if outcome.is_err() && is_certificate_error(&aria_error_hint) {
            if let Some(name) = job.name.as_deref().filter(|n| !n.is_empty()) {
                match curl_fallback(job, name, cancel, pid_out, &mut on, false) {
                    Ok(()) => return Ok(()),
                    Err(e) if e == CANCELED => return Err(CANCELED.to_string()),
                    Err(first) => {
                        let detail = if curl_error_is_certificate(&first) {
                            match curl_fallback(job, name, cancel, pid_out, &mut on, true) {
                                Ok(()) => return Ok(()),
                                Err(e) if e == CANCELED => return Err(CANCELED.to_string()),
                                Err(e) => format!(
                                    "已忽略证书错误重试，仍失败：{}",
                                    describe_curl_error(&e)
                                ),
                            }
                        } else {
                            format!("自动改用 curl 回退失败：{}", describe_curl_error(&first))
                        };
                        if let Err(ref mut orig) = outcome {
                            // 忽略证书/curl 回退后仍失败：保留最 actionable 的最终原因为首句，
                            // 避免长串旧证书错误在下载页一行摘要里把真正原因挤掉。
                            *orig = detail;
                        }
                    }
                }
            }
        }
    }
    outcome
}

/// 从 aria2 输出行里截取可能是错误诊断的内容（错误行、errorCode、TLS 握手/证书）。
fn aria_error_line(line: &str) -> Option<String> {
    let low = line.to_ascii_lowercase();
    let hit = low.contains("[error]")
        || low.contains("errorcode=")
        || low.contains("handshake failure")
        || low.contains("certificate")
        || line.contains("证书")
        || line.contains("吊销")
        || line.contains("80092013")
        || line.contains("80090322");
    if !hit {
        return None;
    }
    let mut s = line.trim().to_string();
    let max = 300usize;
    if s.chars().count() > max {
        s = s.chars().take(max).collect::<String>();
        s.push('…');
    }
    Some(s)
}

fn aria_error_line_summary(hint: &str) -> Option<String> {
    let h = hint.trim();
    if h.is_empty() {
        return None;
    }
    let mut s = h.chars().take(500).collect::<String>();
    if h.chars().count() > 500 {
        s.push('…');
    }
    Some(s)
}

fn is_revocation_offline(hint: &str) -> bool {
    let low = hint.to_ascii_lowercase();
    hint.contains("80092013")
        || hint.contains("吊销")
        || (low.contains("revocation") && low.contains("offline"))
}

/// 证书/主机名/TLS 握手类失败：先试 curl（--ssl-no-revoke），再按用户选择忽略证书校验。
fn is_certificate_error(hint: &str) -> bool {
    let low = hint.to_ascii_lowercase();
    is_revocation_offline(hint)
        || hint.contains("80090322")
        || low.contains("ssl/tls handshake")
        || low.contains("ssl connect error")
        || low.contains("certificate")
        || low.contains("schannel")
        || low.contains("wrong principal")
        || hint.contains("证书")
}

fn curl_error_is_certificate(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    low.contains("(60)")
        || low.contains("(58)")
        || low.contains("(35)")
        || low.contains("certificate")
        || low.contains("schannel")
        || low.contains("wrong principal")
        || err.contains("证书")
}

/// 从 aria2/curl 文本里提取 HTTP 状态：`status=403`、`returned error: 502`、
/// aria2 的 `Resource not found`（404）。
fn extract_http_status(text: &str) -> Option<u16> {
    let low = text.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(pos) = low[start..].find("status=") {
        let after = &low[start + pos + 7..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(code) = digits.parse::<u16>() {
            if (100..600).contains(&code) {
                return Some(code);
            }
        }
        start += pos + 7;
    }
    if let Some(pos) = low.find("returned error:") {
        let after = &low[pos + "returned error:".len()..];
        let digits: String = after
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(code) = digits.parse::<u16>() {
            if (100..600).contains(&code) {
                return Some(code);
            }
        }
    }
    if low.contains("resource not found") {
        return Some(404);
    }
    None
}

fn http_reason(code: u16) -> &'static str {
    match code {
        400 => "请求无效",
        401 => "需要身份验证",
        403 => "服务器拒绝访问（链接可能已过期、需要授权或防盗链限制）",
        404 => "资源不存在（下载地址可能已失效）",
        405 => "服务器不允许该请求方法",
        408 => "请求超时",
        409 => "请求冲突",
        410 => "资源已不再提供",
        416 => "服务器不支持该续传范围",
        429 => "请求过于频繁，请稍后再试",
        500 => "服务器内部错误",
        502 => "网关错误，下载源暂时不可用",
        503 => "服务暂时不可用，请稍后再试",
        504 => "网关超时",
        _ if (400..500).contains(&code) => "请求被服务器拒绝",
        _ => "服务器返回错误",
    }
}

fn http_error_message(code: u16) -> String {
    format!("下载失败（HTTP {code}）：{}", http_reason(code))
}

/// 把 aria2 原始错误翻成用户看得懂的一句话（HTTP 状态 / 证书 / 超时 / DNS / 连接 / 空间）。
fn describe_aria2_error(hint: &str) -> Option<String> {
    let hint = hint.trim();
    if hint.is_empty() {
        return None;
    }
    if let Some(code) = extract_http_status(hint) {
        return Some(http_error_message(code));
    }
    let low = hint.to_ascii_lowercase();
    if is_revocation_offline(hint) {
        return Some("HTTPS 证书吊销检查失败（80092013）：吊销服务器离线".into());
    }
    if low.contains("wrong principal")
        || hint.contains("80090322")
        || low.contains("target principal")
    {
        return Some("HTTPS 证书与下载域名不匹配（80090322）".into());
    }
    if is_certificate_error(hint) {
        return Some("HTTPS 证书或 TLS 握手失败".into());
    }
    if low.contains("timeout") || hint.contains("超时") {
        return Some("下载超时：服务器长时间没有响应".into());
    }
    if low.contains("could not resolve")
        || low.contains("name resolution")
        || low.contains("could not resolve proxy")
    {
        return Some("无法解析下载服务器域名（DNS 失败）".into());
    }
    if low.contains("connection refused")
        || low.contains("failed to connect")
        || low.contains("could not connect")
    {
        return Some("无法连接下载服务器（连接被拒绝或网络不可达）".into());
    }
    if low.contains("no space") || hint.contains("磁盘空间") {
        return Some("下载失败：磁盘空间不足".into());
    }
    let short = hint.rsplit(" -> ").next().unwrap_or(hint).trim();
    let mut out = short.chars().take(240).collect::<String>();
    if short.chars().count() > 240 {
        out.push('…');
    }
    Some(format!("下载失败：{out}"))
}

fn describe_curl_error(err: &str) -> String {
    let err = err.trim();
    if let Some(code) = extract_http_status(err) {
        return http_error_message(code);
    }
    let low = err.to_ascii_lowercase();
    if curl_error_is_certificate(err) {
        return "HTTPS 证书校验失败".into();
    }
    if low.contains("(6)") || low.contains("could not resolve") {
        return "无法解析下载服务器域名（DNS 失败）".into();
    }
    if low.contains("(7)") || low.contains("failed to connect") {
        return "无法连接下载服务器".into();
    }
    if low.contains("(28)") {
        return "下载超时：服务器长时间没有响应".into();
    }
    err.chars().take(240).collect()
}

/// 解析 HTTP `Content-Range: bytes 0-0/12345` 的总大小。
fn parse_content_range_total(text: &str) -> Option<u64> {
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("content-range") {
            continue;
        }
        let (_, total) = v.rsplit_once('/')?;
        if let Ok(n) = total.trim().parse::<u64>() {
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

/// 用 curl 的 Range 请求读取总长度（只取 1 字节）；失败返回 None，不影响下载本身。
fn curl_probe_total(curl: &str, url: &str, insecure: bool) -> Option<u64> {
    let mut cmd = Command::new(curl);
    crate::hide_console(&mut cmd);
    if insecure {
        cmd.arg("--insecure");
    }
    let out = cmd
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--ssl-no-revoke",
            "--connect-timeout",
            "10",
            "--max-time",
            "20",
            "--range",
            "0-0",
            "--output",
            "NUL",
            "--dump-header",
            "-",
        ])
        .arg(url)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_content_range_total(&crate::decode_console(&out.stdout))
}

/// aria2 因证书吊销检查离线失败后的安全回退：curl 仍校验证书链/主机名，
/// 只用 `--ssl-no-revoke` 跳过在线吊销查询。下载到独立临时文件，成功后替换目标并清掉
/// aria2 控制文件；取消/失败时清理临时文件，原 aria2 半成品保持可续传。
fn curl_fallback<F>(
    job: &Job,
    name: &str,
    cancel: &Cancel,
    pid_out: Option<&std::sync::atomic::AtomicU32>,
    on: &mut F,
    insecure: bool,
) -> Result<(), String>
where
    F: FnMut(&Progress),
{
    let curl = crate::system32("curl.exe");
    if !Path::new(&curl).is_file() {
        return Err("系统没有 curl.exe".to_string());
    }
    let dir = Path::new(&job.dir);
    let dest = dir.join(name);
    let tmp = dir.join(format!("{name}.curldl"));
    // 暂停/取消/网络中断后必须保留这个 curl 半成品；下一次回退用 --continue-at - 接着下。
    // 只有「重新下载」或明确清理时才删。
    let total = curl_probe_total(&curl, &job.url, insecure).unwrap_or(0);
    let mut cmd = Command::new(&curl);
    crate::hide_console(&mut cmd);
    if insecure {
        cmd.arg("--insecure");
    }
    cmd.args([
        "--silent",
        "--show-error",
        "--location",
        "--fail",
        "--proto",
        "=https",
        "--ssl-no-revoke",
        "--connect-timeout",
        "20",
        "--retry",
        "2",
        "--retry-delay",
        "2",
        "--continue-at",
        "-",
    ])
    .arg("--output")
    .arg(&tmp)
    .arg(&job.url)
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .stdin(Stdio::null());
    if cancel.canceled() {
        return Err(CANCELED.to_string());
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 curl 失败：{e}"))?;
    if let Some(p) = pid_out {
        p.store(child.id(), Ordering::SeqCst);
    }
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(mut err) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let mut all = Vec::new();
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(crate::decode_console(&all));
        });
    }
    let mut speed_meter = SpeedMeter::new();
    let mut meter_tick = std::time::Instant::now();
    loop {
        if cancel.canceled() {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(p) = pid_out {
                p.store(0, Ordering::SeqCst);
            }
            // 保留 .curldl：点「继续」后用 --continue-at - 续传，不能重新下 1.1 GB。
            return Err(CANCELED.to_string());
        }
        if let Ok(Some(status)) = child.try_wait() {
            if let Some(p) = pid_out {
                p.store(0, Ordering::SeqCst);
            }
            let err = rx
                .recv_timeout(Duration::from_millis(300))
                .unwrap_or_default();
            let got0 = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            let already_full = total > 0 && got0 == total;
            if (status.success() || already_full) && tmp.is_file() {
                let got = got0;
                if total > 0 && got != total {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("curl 下载大小不匹配：期望 {total}，实际 {got}"));
                }
                let _ = std::fs::remove_file(&dest);
                if let Err(e) = std::fs::rename(&tmp, &dest) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("保存 curl 下载文件失败：{e}"));
                }
                let _ = std::fs::remove_file(format!("{}.aria2", dest.display()));
                if insecure {
                    crate::log::warn(
                        "dl",
                        &format!("已忽略 HTTPS 证书错误并完成下载：{}", job.url),
                    );
                }
                on(&Progress {
                    percent: Some(100.0),
                    done_bytes: Some(got),
                    total_bytes: (total > 0).then_some(total),
                    speed_bps: None,
                    eta: Some("0s".into()),
                    ..Default::default()
                });
                return Ok(());
            }
            // 保留半成品（网络中断 / 用户取消可续传）。只有服务端不支持 Range 时删掉，
            // 否则每次都从同一个不支持续传的半成品重试会永远失败。
            if err.contains("(33)") || err.contains("doesn't support byte ranges") {
                let _ = std::fs::remove_file(&tmp);
            }
            return Err(if err.trim().is_empty() {
                format!("curl 退出码 {}", status.code().unwrap_or(-1))
            } else {
                err.trim().chars().take(400).collect::<String>()
            });
        }
        if std::time::Instant::now()
            .duration_since(meter_tick)
            .as_millis()
            >= 200
        {
            meter_tick = std::time::Instant::now();
            let len = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            let mut progress = Progress {
                percent: (total > 0).then(|| (len as f64 / total as f64 * 100.0).min(100.0) as f32),
                done_bytes: Some(len),
                total_bytes: (total > 0).then_some(total),
                ..Default::default()
            };
            speed_meter.apply(&mut progress);
            on(&progress);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 轮询等待子进程退出；只有 try_wait 确认已退出后才清 PID。
/// 取消时返回 CANCELED，由调用方统一 kill + wait 收尾。
fn wait_child(
    child: &mut Child,
    cancel: &Cancel,
    pid_out: Option<&std::sync::atomic::AtomicU32>,
) -> Result<(), String> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // 进程已被回收：这时才允许退役清理（它按 pid==0 判断 worker 收尾）。
                if let Some(p) = pid_out {
                    p.store(0, Ordering::SeqCst);
                }
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("aria2 退出码 {}", status.code().unwrap_or(-1)))
                };
            }
            Ok(None) => {
                if cancel.canceled() {
                    return Err(CANCELED.to_string());
                }
                std::thread::sleep(Duration::from_millis(POLL_MS));
            }
            Err(e) => return Err(format!("等待 aria2 退出失败：{e}")),
        }
    }
}

/// kill + wait 的统一收尾；只有 wait 成功（进程确实被回收）才把 PID 清 0。
/// 清 0 = 允许 UI 的退役清理删除半成品；wait 失败时保留 PID，宁可不清也不误删。
fn reap_child(child: &mut Child, pid_out: Option<&std::sync::atomic::AtomicU32>) -> bool {
    // 已退出时 kill 会失败（忽略）；随后 wait 仍能回收退出状态。
    let _ = child.kill();
    match child.wait() {
        Ok(_) => {
            if let Some(p) = pid_out {
                p.store(0, Ordering::SeqCst);
            }
            true
        }
        Err(_) => false,
    }
}

/// 平滑速度计：从首次看到字节数起算累计平均速度，避免 aria2/curl 短窗口读数忽高忽低；
/// 同时按剩余字节 / 平均速度计算 ETA，不依赖服务器/aria2 是否给出 ETA。
#[derive(Default)]
struct SpeedMeter {
    anchor: Option<(std::time::Instant, u64)>,
}

impl SpeedMeter {
    fn new() -> Self {
        Self::default()
    }

    fn apply(&mut self, p: &mut Progress) {
        let Some(done) = p.done_bytes else { return };
        let now = std::time::Instant::now();
        let Some((t0, b0)) = self.anchor else {
            // 续传时第一笔 bytes 是已有半成品，不能当成刚刚下载的；从它开始算增量。
            self.anchor = Some((now, done));
            p.speed_bps = None;
            p.eta = None;
            return;
        };
        let elapsed = now.duration_since(t0).as_secs_f64();
        if elapsed < 0.5 {
            p.speed_bps = None;
            p.eta = None;
            return;
        }
        let speed = ((done.saturating_sub(b0) as f64) / elapsed).round() as u64;
        p.speed_bps = Some(speed);
        p.eta = Some(eta_from_speed(done, p.total_bytes.unwrap_or(0), speed));
    }
}

fn eta_from_speed(done: u64, total: u64, speed: u64) -> String {
    if total == 0 {
        return "—".to_string();
    }
    if done >= total {
        return "0s".to_string();
    }
    if speed == 0 {
        return "—".to_string();
    }
    let secs = (total - done).div_ceil(speed);
    if secs >= 3600 {
        format!("{}h{}m{}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else if secs >= 60 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// 解析 aria2 控制台读数，例如：
/// `[#2089b0 1.2GiB/6.0GiB(20%) CN:5 DL:8.0MiB ETA:8m]`
fn parse_progress(line: &str) -> Progress {
    let mut p = Progress {
        line: line.to_string(),
        ..Default::default()
    };
    // 百分比
    if let Some(inner) = line.split('(').nth(1) {
        if let Some(num) = inner.split('%').next() {
            p.percent = num.trim().parse::<f32>().ok();
        }
    }
    // 已完成 / 总量：括号前的 `done/total`
    if let Some(before) = line.split('(').next() {
        if let Some(sz) = before.split(' ').next_back() {
            let mut it = sz.split('/');
            if let (Some(d), Some(t)) = (it.next(), it.next()) {
                p.done_bytes = parse_size(d);
                p.total_bytes = parse_size(t);
            }
        }
    }
    // 速度 / ETA
    for tok in line.split_whitespace() {
        if let Some(v) = tok.strip_prefix("DL:") {
            p.speed_bps = parse_size(v);
        } else if let Some(v) = tok.strip_prefix("CN:") {
            p.connections = v.trim_end_matches(']').parse::<u32>().ok();
        } else if let Some(v) = tok.strip_prefix("ETA:") {
            p.eta = Some(v.trim_end_matches(']').to_string());
        }
    }
    p
}

/// aria2 的人类可读大小：`0B` / `512KiB` / `8.0MiB` / `1.2GiB`。
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let v: f64 = num.parse().ok()?;
    let mult: f64 = match unit {
        "" | "B" => 1.0,
        "KiB" | "KB" => 1024.0,
        "MiB" | "MB" => 1024.0 * 1024.0,
        "GiB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((v * mult) as u64)
}

/// `<dir>/<name>.aria2`：aria2 的断点续传控制文件路径。
pub fn control_path(dir: &str, name: &str) -> PathBuf {
    Path::new(dir).join(format!("{name}.aria2"))
}

/// 是否存在未完成的下载：aria2 的 `.aria2` 控制文件，或 curl 回退的 `.curldl` 半成品。
///
/// 为真时，用同一个 URL + 同样的文件名再调 [`download`]，aria2 或 curl 回退会从中断处续传，
/// 不会从头下载。UI 可据此提示「继续上次下载 / 重新下载」。
pub fn resumable(dir: &str, name: &str) -> bool {
    control_path(dir, name).is_file() || Path::new(dir).join(format!("{name}.curldl")).is_file()
}

/// 目录所在卷的剩余空间（字节），拿不到为 `None`。下载前用它做空间检查。
pub fn free_bytes(dir: impl AsRef<Path>) -> Option<u64> {
    volume_space(dir).map(|(_, free)| free)
}

/// 目录所在卷的（总容量, 剩余空间），拿不到为 `None`。
pub fn volume_space(dir: impl AsRef<Path>) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = dir.as_ref().as_os_str().encode_wide().collect();
    wide.push(0);
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            None,
            Some(&mut total),
            Some(&mut free),
        )
    }
    .is_ok();
    ok.then_some((total, free))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirState {
    /// 目录存在且可写
    Ready,
    /// 目录还不存在，但父卷可写（开始时创建）
    Missing,
    /// 存在但不可写（权限 / 只读 / 满盘）
    Denied,
    /// 盘符不存在 / 路径不可达
    Unreachable,
}

/// 目标目录可用性：存在性 + 真写一次临时文件再删掉。
pub fn dir_state(dir: impl AsRef<Path>) -> DirState {
    let d = dir.as_ref();
    if d.is_dir() {
        let probe = d.join(format!(".pal-write-{}.tmp", std::process::id()));
        return match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                DirState::Ready
            }
            Err(_) => DirState::Denied,
        };
    }
    // 目录还没建：只要所在卷读得到，就算「可创建」。
    let s = d.as_os_str().to_string_lossy().to_string();
    let vol = if s.len() >= 2 && s.as_bytes()[1] == b':' {
        format!("{}\\", &s[..2])
    } else {
        s.clone()
    };
    if volume_space(&s).is_some() || volume_space(&vol).is_some() {
        DirState::Missing
    } else {
        DirState::Unreachable
    }
}

/// 删除一个下载目标及其 `.aria2` 控制文件（供「重新下载」清理旧文件）。
///
/// 文件本来就不存在视为成功；删除后再次确认路径确实不存在，
/// 任何删除失败都返回可读错误，调用方不得把它当成已清空。
pub fn remove_download_files(path: impl AsRef<Path>) -> Result<(), String> {
    let target = path.as_ref();
    let control = PathBuf::from(format!("{}.aria2", target.display()));
    let curl_part = PathBuf::from(format!("{}.curldl", target.display()));
    for p in [target.to_path_buf(), control, curl_part] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "无法删除 {}：{e}（请关闭占用该文件的程序后重试）",
                    p.display()
                ));
            }
        }
        // 再确认一次：删掉的是文件、且路径确实没了（防止权限/占用导致「假成功」）。
        if std::fs::symlink_metadata(&p).is_ok() {
            return Err(format!("无法删除 {}：文件仍存在", p.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn eta_from_speed_formats_and_handles_unknown() {
        assert_eq!(eta_from_speed(0, 1000, 100), "10s");
        assert_eq!(eta_from_speed(0, 1000, 0), "—");
        assert_eq!(eta_from_speed(1000, 1000, 100), "0s");
        assert_eq!(eta_from_speed(0, 0, 100), "—");
        assert_eq!(eta_from_speed(0, 1000, 6), "2m47s");
        assert_eq!(eta_from_speed(0, 100_000, 10), "2h46m40s");
    }

    #[test]
    fn download_errors_are_classified_and_content_range_parses() {
        let hint = "Exception: [AbstractCommand.cc:351] errorCode=1 URI=https://pan.sysvp.cn/...\n-> [SocketCore.cc:1019] errorCode=1 SSL/TLS handshake failure: Error: 由于吊销服务器已脱机，吊销功能无法检查吊销。 (80092013)";
        assert!(is_revocation_offline(hint));
        assert!(is_certificate_error(hint));
        assert!(aria_error_line(hint).is_some());
        let wrong = "errorCode=1 SSL/TLS handshake failure: Error: 目标主要名称不正确。 (80090322)";
        assert!(is_certificate_error(wrong));
        assert!(describe_aria2_error(wrong).unwrap().contains("不匹配"));
        // aria2 的真实 403/502/404 输出要能翻译成可读原因。
        let h403 = "errorCode=22 The response status is not successful. status=403";
        assert_eq!(extract_http_status(h403), Some(403));
        assert!(describe_aria2_error(h403).unwrap().contains("HTTP 403"));
        let h502 = "errorCode=29 The response status is not successful. status=502";
        assert!(describe_aria2_error(h502).unwrap().contains("HTTP 502"));
        let h404 = "errorCode=3 Resource not found";
        assert_eq!(extract_http_status(h404), Some(404));
        assert!(describe_aria2_error(h404).unwrap().contains("HTTP 404"));
        assert!(describe_aria2_error("errorCode=2 Timeout.")
            .unwrap()
            .contains("超时"));
        assert!(describe_aria2_error("errorCode=19 Name resolution failed")
            .unwrap()
            .contains("DNS"));
        assert!(
            describe_curl_error("curl: (22) The requested URL returned error: 403")
                .contains("HTTP 403")
        );
        assert!(describe_curl_error("curl: (60) schannel: SEC_E_WRONG_PRINCIPAL").contains("证书"));
        assert_eq!(
            parse_content_range_total(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/1197846528\r\n"
            ),
            Some(1197846528)
        );
        assert_eq!(parse_content_range_total("content-length: 100"), None);
    }

    #[test]
    #[ignore = "需要网络访问 pan.sysvp.cn"]
    fn live_curl_fallback_replaces_target_and_removes_aria2_control() {
        let dir = temp_case("curlfallback");
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_string_lossy().to_string();
        let url = "https://pan.sysvp.cn/";
        let job = Job {
            url: url.to_string(),
            dir: dir_s,
            name: Some("index.html".into()),
            connections: 8,
            split: 8,
        };
        let dest = dir.join("index.html");
        std::fs::write(&dest, b"partial-from-aria2").unwrap();
        std::fs::write(dir.join("index.html.aria2"), b"fake-control").unwrap();
        let c = Cancel::new();
        let mut events = 0usize;
        curl_fallback(
            &job,
            "index.html",
            &c,
            None,
            &mut |_| {
                events += 1;
            },
            false,
        )
        .unwrap();
        let bytes = std::fs::read(&dest).unwrap();
        assert!(bytes.len() > 100);
        assert!(!dir.join("index.html.curldl").exists());
        assert!(
            !dir.join("index.html.aria2").exists(),
            "成功后必须清掉 aria2 控制文件，否则仍被判为未完成"
        );
        let _ = events;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "需要网络访问 FirPE 下载源"]
    fn live_curl_probe_reads_firpe_total_size() {
        let curl = crate::system32("curl.exe");
        let total = curl_probe_total(
            &curl,
            "https://pan.sysvp.cn/f/3vDTW/FirPE-V1.9.3.iso",
            false,
        );
        assert_eq!(total, Some(1197846528));
    }

    fn temp_case(tag: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        std::env::temp_dir().join(format!(
            "palingenesis-dl-test-{}-{}-{}",
            std::process::id(),
            tag,
            N.fetch_add(1, Ordering::SeqCst)
        ))
    }

    #[test]
    fn canceled_before_spawn_returns_canceled_and_leaves_pid_untouched() {
        let c = Cancel::new();
        c.cancel();
        let pid = AtomicU32::new(0);
        let job = Job::new(
            "http://127.0.0.1:9/never",
            &std::env::temp_dir().to_string_lossy(),
        );
        let r = download_with_pid(&job, &c, Some(&pid), |_| {});
        assert_eq!(r.unwrap_err(), CANCELED);
        assert_eq!(pid.load(Ordering::SeqCst), 0, "取消前不得写入假 PID");
    }

    #[cfg(windows)]
    #[test]
    fn reap_child_kills_process_and_clears_pid_after_wait() {
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = AtomicU32::new(0);
        pid.store(child.id(), Ordering::SeqCst);
        assert!(reap_child(&mut child, Some(&pid)));
        assert_eq!(pid.load(Ordering::SeqCst), 0, "wait 回收后才清 PID");
        assert!(child.try_wait().unwrap().is_some(), "子进程必须已经被回收");
    }

    #[cfg(windows)]
    #[test]
    fn wait_child_reports_nonzero_and_clears_pid_after_exit() {
        let mut child = Command::new("cmd")
            .args(["/C", "exit", "3"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = AtomicU32::new(0);
        pid.store(child.id(), Ordering::SeqCst);
        let e = wait_child(&mut child, &Cancel::new(), Some(&pid)).unwrap_err();
        assert!(e.contains("退出码 3"), "{e}");
        assert_eq!(pid.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn curldl_partial_counts_as_resumable() {
        let base = temp_case("curldl-resume");
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.to_string_lossy().to_string();
        assert!(!resumable(&dir, "FirPE-V1.9.3.iso"));
        let part = base.join("FirPE-V1.9.3.iso.curldl");
        std::fs::write(&part, b"partial").unwrap();
        assert!(
            resumable(&dir, "FirPE-V1.9.3.iso"),
            "curl 回退暂停留下的 .curldl 必须被视为可续传"
        );
        std::fs::remove_file(&part).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_download_files_removes_target_and_control() {
        let base = temp_case("remove");
        std::fs::create_dir_all(&base).unwrap();
        let iso = base.join("win.iso");
        let ctl = base.join("win.iso.aria2");
        let curl_part = base.join("win.iso.curldl");
        std::fs::write(&iso, b"partial").unwrap();
        std::fs::write(&ctl, b"control").unwrap();
        std::fs::write(&curl_part, b"curl partial").unwrap();
        remove_download_files(&iso).unwrap();
        assert!(!iso.exists() && !ctl.exists() && !curl_part.exists());
        // 已经不存在时重复调用也视为成功。
        remove_download_files(&iso).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_download_files_reports_failure() {
        let base = temp_case("remove-fail");
        std::fs::create_dir_all(&base).unwrap();
        let dir_at_target = base.join("busy.iso");
        std::fs::create_dir_all(&dir_at_target).unwrap();
        let e = remove_download_files(&dir_at_target).unwrap_err();
        assert!(e.contains("无法删除"), "{e}");
        assert!(
            dir_at_target.exists(),
            "删除失败时目标必须仍在（不能假报清空）"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn download_url_policy_allows_https_and_loopback_only() {
        for ok in [
            "https://dl.delivery.mp.microsoft.com/filestreamingservice/files/x.esd",
            "HTTPS://example.com/a.iso",
            "https://example.com:8443/a?b=c",
            "http://127.0.0.1:9/never",
            "http://127.0.0.1/a",
            "http://localhost:8080/a",
            "http://[::1]:8080/a",
        ] {
            assert!(validate_download_url(ok).is_ok(), "应允许 {ok}");
        }
        for bad in [
            "",
            "not a url",
            "http://dl.delivery.mp.microsoft.com/x.esd",
            "http://example.com/x.iso",
            "http://127.example.com/x",
            "http://127.0.0.1.evil.com/x",
            "http://127.0.0.999/x",
            "file:///C:/Windows/win.ini",
            "ftp://example.com/a.iso",
            "https://",
            "https:///a.iso",
        ] {
            assert!(validate_download_url(bad).is_err(), "应拒绝 {bad}");
        }
    }

    #[test]
    fn download_rejects_plain_http_before_looking_for_aria2() {
        let job = Job::new(
            "http://example.com/win.esd",
            &std::env::temp_dir().to_string_lossy(),
        );
        let e = download(&job, |_| {}).unwrap_err();
        assert!(e.contains("HTTPS"), "{e}");
        assert!(e.contains("拒绝明文 HTTP"), "{e}");
    }
}
