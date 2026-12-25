//! 软件更新：按所选来源（GitHub / Gitee）读取 Releases → 按版本通道选版 →
//! 下载 zip + SHA-256 校验 → 独立更新助手窗口：显示解压 / 备份 / 替换进度，
//! 成功后启动新版，失败回滚。
//! 旧的 `--apply-update` 无窗口助手保留，兼容尚未包含进度窗口的旧版本发起更新。
//! 更新通道（来源）与版本通道是两个独立选项：GitHub / Gitee、正式版 / 测试版（Preview）。
//! 两条来源严格隔离：GitHub 只访问 GitHub，Gitee 只访问 Gitee，绝不互相回退。

use super::*;
use palingenesis_ui::sprites::SpriteId;
use palingenesis_ui::theme::W_TITLE;
use palingenesis_ui::widgets::{self, BtnState, BtnVariant};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/RainTinged/Palingenesis/releases?per_page=100";
const GITEE_RELEASES_API: &str =
    "https://gitee.com/api/v5/repos/RainTinged/Palingenesis/releases?per_page=100&direction=desc";
const GITHUB_RELEASES_PAGE: &str = "https://github.com/RainTinged/Palingenesis/releases";
const GITEE_RELEASES_PAGE: &str = "https://gitee.com/RainTinged/Palingenesis/releases";
const GITHUB_ASSET_PREFIX: &str = "https://github.com/RainTinged/Palingenesis/releases/download/";
const GITEE_ASSET_PREFIX: &str = "https://gitee.com/RainTinged/Palingenesis/releases/download/";
const GITHUB_API_HEADERS: &[(&str, &str)] = &[
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];
const GITEE_API_HEADERS: &[(&str, &str)] = &[("Accept", "application/json")];
const HTTP_STATUS_MARKER: &str = "\n__PALINGENESIS_HTTP__:";
static CHECKING: AtomicBool = AtomicBool::new(false);
/// 检查代次：切换来源或发起新一轮检查后，旧来源还在路上的结果必须丢弃。
static CHECK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_CANCEL: AtomicBool = AtomicBool::new(false);

/// 下载中「取消下载」按钮调用。
pub(crate) fn cancel_update_download() {
    DOWNLOAD_CANCEL.store(true, Ordering::SeqCst);
}

/// 更新通道（来源）：GitHub 与 Gitee 各自独立，不互相回退。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateSource {
    GitHub,
    Gitee,
}

impl UpdateSource {
    pub(crate) fn from_dd_index(i: usize) -> Self {
        if i == 0 {
            Self::GitHub
        } else {
            Self::Gitee
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::Gitee => "Gitee",
        }
    }

    /// 设置页「更新通道」副标题。
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::GitHub => "通过 GitHub Releases 检查并下载更新",
            Self::Gitee => "通过 Gitee Releases 检查并下载更新",
        }
    }

    /// 设置页「检查更新」副标题：不收集设备信息，且只连接当前来源。
    pub(crate) fn check_description(self) -> &'static str {
        match self {
            Self::GitHub => "仅连接 GitHub Releases，不收集设备信息",
            Self::Gitee => "仅连接 Gitee Releases，不收集设备信息",
        }
    }

    fn releases_api(self) -> &'static str {
        match self {
            Self::GitHub => GITHUB_RELEASES_API,
            Self::Gitee => GITEE_RELEASES_API,
        }
    }

    fn releases_page(self) -> &'static str {
        match self {
            Self::GitHub => GITHUB_RELEASES_PAGE,
            Self::Gitee => GITEE_RELEASES_PAGE,
        }
    }

    fn release_url(self, tag: &str) -> String {
        format!("{}/tag/{}", self.releases_page(), tag)
    }

    fn asset_prefix(self) -> &'static str {
        match self {
            Self::GitHub => GITHUB_ASSET_PREFIX,
            Self::Gitee => GITEE_ASSET_PREFIX,
        }
    }

    /// 只允许下载/读取当前来源本仓库 Release 下的资产地址。
    fn allows_asset_url(self, url: &str) -> bool {
        url.starts_with(self.asset_prefix())
    }

    fn api_headers(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::GitHub => GITHUB_API_HEADERS,
            Self::Gitee => GITEE_API_HEADERS,
        }
    }
}

/// 版本通道：正式版仅接收稳定 Release，测试版同时接收 Preview。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateChannel {
    Stable,
    Preview,
}

impl UpdateChannel {
    pub(crate) fn from_dd_index(i: usize) -> Self {
        if i == 0 {
            Self::Stable
        } else {
            Self::Preview
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stable => "正式版",
            Self::Preview => "测试版（Preview）",
        }
    }

    /// 设置页副标题：随版本通道解释 Release 筛选规则。
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Stable => "仅接收正式 Release，不会推送测试版（Preview）",
            Self::Preview => "同时接收正式版与测试版（Preview）Release",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    preview: Option<u64>,
}

impl Version {
    /// 只解析本项目的 Release tag：v0.1.0 或 v0.1.0-preview.1。
    fn parse(tag: &str) -> Option<Self> {
        let s = tag.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut nums = core.split('.');
        let major = nums.next()?.parse().ok()?;
        let minor = nums.next()?.parse().ok()?;
        let patch = nums.next()?.parse().ok()?;
        if nums.next().is_some() {
            return None;
        }
        let preview = match pre {
            None => None,
            Some(p) => Some(p.strip_prefix("preview.")?.parse().ok()?),
        };
        Some(Self {
            major,
            minor,
            patch,
            preview,
        })
    }

    fn key(&self) -> (u64, u64, u64, u8, u64) {
        // 同版本号时正式版（1）比 preview（0）新。
        (
            self.major,
            self.minor,
            self.patch,
            self.preview.is_none() as u8,
            self.preview.unwrap_or(0),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ReleaseInfo {
    pub(crate) tag: String,
    pub(crate) name: String,
    pub(crate) body: String,
    pub(crate) asset_name: Option<String>,
    pub(crate) asset_url: Option<String>,
    pub(crate) asset_digest: Option<String>,
    pub(crate) asset_size: Option<u64>,
    /// Gitee Release 不提供摘要字段时，同 Release 下随包上传的 SHA-256 校验文件地址。
    pub(crate) checksum_url: Option<String>,
}

impl ReleaseInfo {
    fn has_sha256(&self, source: UpdateSource) -> bool {
        self.asset_digest
            .as_deref()
            .map(str::trim)
            .is_some_and(is_sha256_hex)
            || self
                .checksum_url
                .as_deref()
                .is_some_and(|url| source.allows_asset_url(url))
    }

    /// 是否可以自动下载并校验；地址必须属于当前更新来源。
    pub(crate) fn can_auto_download(&self, source: UpdateSource) -> bool {
        self.asset_url
            .as_deref()
            .is_some_and(|url| source.allows_asset_url(url))
            && self.has_sha256(source)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum CheckOutcome {
    Newer(ReleaseInfo),
    UpToDate(ReleaseInfo),
    NoRelease,
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: u64,
        speed: u64,
    },
    DownloadReady {
        release: ReleaseInfo,
        zip_path: String,
    },
}

/// 更新检查完成后的弹窗数据（线程 → 主线程，经 WM_APP_UPDATE_DONE 传递）。
#[derive(Clone, Debug)]
pub(crate) struct UpdateNotice {
    pub(crate) source: UpdateSource,
    pub(crate) channel: UpdateChannel,
    pub(crate) outcome: Result<CheckOutcome, String>,
}

impl UpdateNotice {
    /// 返回可打开的外部页面；始终停留在当前更新来源，绝不跨来源兜底。
    pub(crate) fn open_url(&self) -> Option<String> {
        match &self.outcome {
            Ok(CheckOutcome::Newer(rel)) => Some(self.source.release_url(&rel.tag)),
            _ => Some(self.source.releases_page().to_string()),
        }
    }

    /// 弹窗「更新通道」一栏：同时显示来源与版本通道。
    pub(crate) fn channel_label(&self) -> String {
        format!("{} · {}", self.source.label(), self.channel.label())
    }
}

/// 更新结果弹窗之上的二级确认（自绘），不再使用系统 MessageBox。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateConfirm {
    /// 更新包已下载校验通过，等待用户确认关闭程序并替换文件。
    Install,
    /// 有活动任务，提示用户稍后再更新。
    Busy,
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_checksum_asset(zip_name: &str, candidate: &str) -> bool {
    let lower = candidate.to_ascii_lowercase();
    lower == format!("{}.sha256", zip_name.to_ascii_lowercase())
        || matches!(
            lower.as_str(),
            "sha256sums.txt" | "sha256sums" | "checksums.txt"
        )
}

/// 从校验和文件解析指定 zip 的 SHA-256。
/// 支持 `<hash>  <name>`、`<hash> *<name>`、`<hash>` 单行，以及 `SHA256 (<name>) = <hash>`。
fn parse_sha256_checksum(text: &str, asset_name: &str) -> Option<String> {
    let target = std::path::Path::new(asset_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(asset_name)
        .to_ascii_lowercase();
    let mut unnamed: Vec<String> = Vec::new();
    let mut saw_named = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(hash_idx) = tokens.iter().position(|t| is_sha256_hex(t)) else {
            continue;
        };
        let hash = tokens[hash_idx].to_ascii_lowercase();
        let name = if hash_idx == 0 {
            tokens.get(1).map(|s| s.trim_start_matches('*'))
        } else {
            line.find('(').and_then(|a| {
                line.find(')')
                    .and_then(|b| (a < b).then(|| &line[a + 1..b]))
            })
        };
        match name {
            Some(n) if !n.is_empty() => {
                saw_named = true;
                let n = std::path::Path::new(n)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(n)
                    .to_ascii_lowercase();
                if n == target {
                    return Some(hash);
                }
            }
            _ => unnamed.push(hash),
        }
    }
    if !saw_named && unnamed.len() == 1 {
        unnamed.pop()
    } else {
        None
    }
}

fn select_release(
    source: UpdateSource,
    json: &str,
    channel: UpdateChannel,
) -> Result<CheckOutcome, String> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))
        .ok_or_else(|| "当前程序的版本号不是可比较的 SemVer".to_string())?;
    let data: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("{} 返回内容无法解析：{e}", source.label()))?;
    let items = data
        .as_array()
        .ok_or_else(|| format!("{} Releases 返回格式异常", source.label()))?;
    let mut best: Option<(Version, ReleaseInfo)> = None;
    let mut seen_release = 0usize;
    let mut parsed_tags = 0usize;
    for item in items {
        if item
            .get("draft")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        seen_release += 1;
        let Some(tag) = item.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(ver) = Version::parse(tag) else {
            continue;
        };
        parsed_tags += 1;
        let flagged_pre = item
            .get("prerelease")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let is_pre = flagged_pre || ver.preview.is_some();
        if channel == UpdateChannel::Stable && is_pre {
            continue;
        }
        if best.as_ref().is_none_or(|(v, _)| ver.key() > v.key()) {
            let name = item
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(tag)
                .to_string();
            let body = item
                .get("body")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let assets = item.get("assets").and_then(serde_json::Value::as_array);
            let asset = assets.and_then(|arr| {
                arr.iter().find(|a| {
                    a.get("name")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|n| {
                            n.starts_with("Palingenesis-win64-") && n.ends_with(".zip")
                        })
                })
            });
            let asset_name = asset
                .and_then(|a| a.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let asset_url = asset
                .and_then(|a| a.get("browser_download_url"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let asset_digest = asset
                .and_then(|a| a.get("digest"))
                .and_then(serde_json::Value::as_str)
                .map(|d| d.strip_prefix("sha256:").unwrap_or(d).to_ascii_lowercase());
            let asset_size = asset
                .and_then(|a| a.get("size"))
                .and_then(serde_json::Value::as_u64);
            let checksum_url = asset_name.as_deref().and_then(|zip_name| {
                assets.and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a.get("name").and_then(serde_json::Value::as_str)?;
                        if !is_checksum_asset(zip_name, name) {
                            return None;
                        }
                        let url = a
                            .get("browser_download_url")
                            .and_then(serde_json::Value::as_str)?;
                        source.allows_asset_url(url).then(|| url.to_string())
                    })
                })
            });
            best = Some((
                ver,
                ReleaseInfo {
                    tag: tag.to_string(),
                    name,
                    body,
                    asset_name,
                    asset_url,
                    asset_digest,
                    asset_size,
                    checksum_url,
                },
            ));
        }
    }
    if best.is_none() && seen_release > 0 && parsed_tags == 0 {
        return Err(format!(
            "{} 上的 Release 版本号都无法识别，无法比较版本。",
            source.label()
        ));
    }
    match best {
        None => Ok(CheckOutcome::NoRelease),
        Some((ver, rel)) => {
            if ver.key() > current.key() {
                Ok(CheckOutcome::Newer(rel))
            } else {
                Ok(CheckOutcome::UpToDate(rel))
            }
        }
    }
}

/// curl 失败时按退出码给出可执行的下一步提示（不改系统代理/证书，只解释原因）。
fn curl_error_text(source: UpdateSource, code: Option<i32>) -> String {
    match code {
        Some(6) => format!(
            "无法解析 {} 域名（DNS 失败）。请检查网络连接后重试。",
            source.label()
        ),
        Some(7) => format!(
            "无法连接 {}。请检查网络连接、代理或防火墙设置后重试。",
            source.label()
        ),
        Some(28) => format!("连接 {} 超时。请检查网络后重试。", source.label()),
        Some(35 | 51 | 52 | 53 | 54 | 58 | 59 | 60 | 66 | 77 | 83 | 90 | 91) => {
            "无法建立安全的 HTTPS 连接。请检查系统时间、证书或代理设置后重试。".to_string()
        }
        Some(code) => format!(
            "无法连接 {} Releases（curl 退出码 {code}）。请检查网络后重试。",
            source.label()
        ),
        None => "更新检查进程异常退出。请稍后重试。".to_string(),
    }
}

fn api_error_message(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| v.get("error").and_then(serde_json::Value::as_str))
                .map(str::to_string)
        })
}

/// GitHub API 返回非 200 时的可读错误（限流、404、5xx 等）。
fn github_http_error(status: u16, body: &str) -> String {
    let api_message = api_error_message(body);
    let lower = api_message.as_deref().unwrap_or("").to_ascii_lowercase();
    if status == 429 || (status == 403 && lower.contains("rate limit")) {
        return format!("GitHub API 请求次数已达上限（HTTP {status}），请稍后再试。");
    }
    if status == 404 {
        return "找不到 GitHub Releases 信息（HTTP 404）。".to_string();
    }
    if (500..=599).contains(&status) {
        return format!("GitHub 服务暂时不可用（HTTP {status}），请稍后再试。");
    }
    match api_message {
        Some(m) if !m.trim().is_empty() => {
            format!("GitHub Releases 请求失败（HTTP {status}）：{}", m.trim())
        }
        _ => format!("GitHub Releases 请求失败（HTTP {status}）。"),
    }
}

/// Gitee API 返回非 200 时的可读错误（限流、404、5xx 等）。
fn gitee_http_error(status: u16, body: &str) -> String {
    let api_message = api_error_message(body);
    let lower = api_message.as_deref().unwrap_or("").to_ascii_lowercase();
    if status == 429 || (status == 403 && (lower.contains("rate limit") || lower.contains("limit")))
    {
        return format!("Gitee API 请求次数已达上限（HTTP {status}），请稍后再试。");
    }
    if status == 404 {
        return "找不到 Gitee Releases 信息（HTTP 404）。".to_string();
    }
    if (500..=599).contains(&status) {
        return format!("Gitee 服务暂时不可用（HTTP {status}），请稍后再试。");
    }
    match api_message {
        Some(m) if !m.trim().is_empty() => {
            format!("Gitee Releases 请求失败（HTTP {status}）：{}", m.trim())
        }
        _ => format!("Gitee Releases 请求失败（HTTP {status}）。"),
    }
}

fn source_http_error(source: UpdateSource, status: u16, body: &str) -> String {
    match source {
        UpdateSource::GitHub => github_http_error(status, body),
        UpdateSource::Gitee => gitee_http_error(status, body),
    }
}

/// curl `--write-out` 在正文后追加的分隔标记。
fn split_http_response(raw: &str) -> Result<(u16, &str), String> {
    let Some((body, status_text)) = raw.rsplit_once(HTTP_STATUS_MARKER) else {
        return Err("更新服务器返回中没有 HTTP 状态码，无法判断结果。".to_string());
    };
    let status = status_text
        .trim()
        .parse::<u16>()
        .map_err(|_| "更新服务器返回的 HTTP 状态码无效。".to_string())?;
    Ok((status, body))
}

fn curl_fetch(
    source: UpdateSource,
    url: &str,
    max_time: u32,
    headers: &[(&str, &str)],
) -> Result<(u16, String), String> {
    let curl = palingenesis_core::system32("curl.exe");
    if !std::path::Path::new(&curl).is_file() {
        return Err("当前系统没有 curl.exe，无法在线检查更新".to_string());
    }
    let mut cmd = std::process::Command::new(&curl);
    palingenesis_core::hide_console(&mut cmd);
    let status_fmt = format!("{HTTP_STATUS_MARKER}%{{http_code}}");
    let max_time_s = max_time.to_string();
    cmd.args([
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--ssl-no-revoke",
        "--max-time",
        max_time_s.as_str(),
        "--connect-timeout",
        "8",
        "--user-agent",
        "Palingenesis-UpdateChecker",
    ]);
    for (name, value) in headers {
        cmd.arg("--header").arg(format!("{name}: {value}"));
    }
    let out = cmd
        .arg("--write-out")
        .arg(&status_fmt)
        .arg(url)
        .output()
        .map_err(|e| format!("无法启动更新检查：{e}"))?;
    let code = out.status.code();
    if !out.status.success() {
        return Err(curl_error_text(source, code));
    }
    let raw = String::from_utf8(out.stdout)
        .map_err(|_| format!("{} 返回内容不是 UTF-8", source.label()))?;
    let (status, body) = split_http_response(&raw)?;
    Ok((status, body.to_string()))
}

fn fetch_releases_json(source: UpdateSource) -> Result<String, String> {
    let (status, body) = curl_fetch(source, source.releases_api(), 20, source.api_headers())?;
    if status != 200 {
        return Err(source_http_error(source, status, &body));
    }
    Ok(body)
}

/// 将更新通知交给主线程弹窗；窗口已关闭等情况下 PostMessageW 失败会释放所有权。
fn post_update_notice(hwnd: HWND, notice: UpdateNotice) -> bool {
    let ptr = Box::into_raw(Box::new(notice));
    let posted = unsafe { PostMessageW(hwnd, WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(ptr as isize)) };
    if posted.is_err() {
        unsafe {
            drop(Box::from_raw(ptr));
        }
    }
    posted.is_ok()
}

/// 点击「检查更新」时调用：后台线程读取当前来源的 Releases，结果经 WM_APP_UPDATE_DONE 回传主线程。
/// 返回 false 表示上一次检查还在进行，本次没有重复发起。
pub(super) fn request_update_check(
    hwnd: HWND,
    source: UpdateSource,
    channel: UpdateChannel,
) -> bool {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return false;
    }
    let gen = CHECK_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let owner = hwnd.0 as isize;
    struct ResetOnDrop;
    impl Drop for ResetOnDrop {
        fn drop(&mut self) {
            CHECKING.store(false, Ordering::SeqCst);
        }
    }
    std::thread::spawn(move || {
        let _reset = ResetOnDrop;
        let outcome =
            fetch_releases_json(source).and_then(|json| select_release(source, &json, channel));
        // 用户在检查期间切换了来源 / 发起了新一轮检查：旧结果不再弹窗。
        if CHECK_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        match &outcome {
            Ok(out) => palingenesis_core::log::info(
                "update",
                &format!(
                    "检查更新：{} / {} → {:?}",
                    source.label(),
                    channel.label(),
                    out
                ),
            ),
            Err(e) => palingenesis_core::log::warn(
                "update",
                &format!(
                    "检查更新失败：{} / {} → {e}",
                    source.label(),
                    channel.label()
                ),
            ),
        }
        let hwnd = HWND(owner as *mut _);
        post_update_notice(
            hwnd,
            UpdateNotice {
                source,
                channel,
                outcome,
            },
        );
    });
    true
}

/// QA：仅 debug 构建。生成“检查更新”弹窗的各种真实文案状态，供逐条截图验收。
#[cfg(debug_assertions)]
pub(crate) fn qa_update_notice(scenario: &str) -> Option<UpdateNotice> {
    let github = UpdateSource::GitHub;
    let gitee = UpdateSource::Gitee;
    let preview = UpdateChannel::Preview;
    let stable = UpdateChannel::Stable;
    let rel = |tag: &str, name: &str, body: &str| ReleaseInfo {
        tag: tag.to_string(),
        name: name.to_string(),
        body: body.to_string(),
        ..Default::default()
    };
    let ok = |source: UpdateSource, channel: UpdateChannel, outcome: CheckOutcome| {
        Some(UpdateNotice {
            source,
            channel,
            outcome: Ok(outcome),
        })
    };
    let err = |source: UpdateSource, channel: UpdateChannel, e: String| {
        Some(UpdateNotice {
            source,
            channel,
            outcome: Err(e),
        })
    };
    match scenario {
        "uptodate-preview" | "uptodate" => ok(
            github,
            preview,
            CheckOutcome::UpToDate(rel(crate::APP_VERSION_TAG, "Palingenesis Preview 1", "")),
        ),
        "uptodate-stable" => ok(
            github,
            stable,
            CheckOutcome::UpToDate(rel("v0.0.9", "Palingenesis v0.0.9", "")),
        ),
        "newer-preview" | "newer" => ok(
            github,
            preview,
            CheckOutcome::Newer(rel(
                "v0.1.0-preview.2",
                "Palingenesis v0.1.0 Preview 2",
                "- 更新结果改为软件同风格的自绘弹窗\n- 修复关于页的 GitHub 链接",
            )),
        ),
        "newer-long" => ok(
            github,
            preview,
            CheckOutcome::Newer(rel(
                "v0.1.0-preview.3",
                "Palingenesis v0.1.0 Preview 3",
                "更新内容\n\n- 更新检查结果改为软件同风格的自绘弹窗\n- 修复关于页的 GitHub 链接\n- 补齐网络和 HTTP 错误提示\n- 更新通道改为可保存设置\n- 添加长更新日志的截断提示\n- 优化弹窗左右对齐\n- 其他稳定性修复\n- 还有更多内容没有显示",
            )),
        ),
        "newer-stable" => ok(
            github,
            stable,
            CheckOutcome::Newer(rel(
                "v0.1.0",
                "Palingenesis v0.1.0",
                "- 正式版：更新检查与体验修复\n- 支持从测试版通道升级",
            )),
        ),
        // 下载并校验完成态：QA 截图 / 点击「立即更新」进入确认框用。
        "download-ready" => ok(
            github,
            preview,
            CheckOutcome::DownloadReady {
                release: ReleaseInfo {
                    tag: "v0.1.0-preview.6".into(),
                    name: "Palingenesis v0.1.0-preview.6".into(),
                    ..Default::default()
                },
                zip_path: r"C:\Users\Public\Palingenesis-update-demo.zip".into(),
            },
        ),
        "none-preview" | "none" => ok(github, preview, CheckOutcome::NoRelease),
        "none-stable" => ok(github, stable, CheckOutcome::NoRelease),
        "gitee-uptodate" | "gitee" => ok(
            gitee,
            preview,
            CheckOutcome::UpToDate(rel(
                crate::APP_VERSION_TAG,
                "Palingenesis v0.1.0-preview.6",
                "",
            )),
        ),
        "gitee-newer" => ok(
            gitee,
            preview,
            CheckOutcome::Newer(ReleaseInfo {
                tag: "v0.1.0-preview.7".into(),
                name: "Palingenesis v0.1.0-preview.7".into(),
                body: "- 通过 Gitee Releases 检查并下载更新\n- 保持 GitHub / Gitee 两条更新来源独立".into(),
                asset_name: Some("Palingenesis-win64-v0.1.0-preview.7.zip".into()),
                asset_url: Some(
                    "https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.7/Palingenesis-win64-v0.1.0-preview.7.zip"
                        .into(),
                ),
                asset_digest: Some(
                    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
                ),
                asset_size: Some(31_824_265),
                checksum_url: None,
            }),
        ),
        "err-dns" => err(github, preview, curl_error_text(github, Some(6))),
        "err-connect" | "error" => err(github, preview, curl_error_text(github, Some(7))),
        "err-timeout" => err(github, preview, curl_error_text(github, Some(28))),
        "err-tls" => err(github, preview, curl_error_text(github, Some(35))),
        "err-curl" => err(github, preview, curl_error_text(github, Some(99))),
        "err-exitnone" => err(github, preview, curl_error_text(github, None)),
        "err-nocurl" => err(
            github,
            preview,
            "当前系统没有 curl.exe，无法在线检查更新".to_string(),
        ),
        "err-spawn" => err(
            github,
            preview,
            "无法启动更新检查：系统找不到指定的文件。 (os error 2)".to_string(),
        ),
        "err-ratelimit" => err(
            github,
            preview,
            github_http_error(403, r#"{"message":"API rate limit exceeded"}"#),
        ),
        "err-429" => err(github, preview, github_http_error(429, "{}")),
        "err-404" => err(github, preview, github_http_error(404, "{}")),
        "err-502" => err(github, preview, github_http_error(502, "{}")),
        "err-http-msg" => err(
            github,
            preview,
            github_http_error(400, r#"{"message":"Bad credentials"}"#),
        ),
        "err-http" => err(github, preview, github_http_error(400, "{}")),
        "err-nostatus" => err(github, preview, split_http_response("{}").unwrap_err()),
        "err-badstatus" => err(
            github,
            preview,
            split_http_response(&format!("{{}}{HTTP_STATUS_MARKER}abc")).unwrap_err(),
        ),
        "err-utf8" => err(github, preview, "GitHub 返回内容不是 UTF-8".to_string()),
        "err-json" => err(
            github,
            preview,
            select_release(github, "{not json", preview).unwrap_err(),
        ),
        "err-nonarray" => err(
            github,
            preview,
            select_release(github, "{}", preview).unwrap_err(),
        ),
        "err-badversion" => err(
            github,
            preview,
            "当前程序的版本号不是可比较的 SemVer".to_string(),
        ),
        "err-tags" => err(
            github,
            preview,
            select_release(
                github,
                r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#,
                preview,
            )
            .unwrap_err(),
        ),
        "err-gitee-dns" => err(gitee, preview, curl_error_text(gitee, Some(6))),
        "err-gitee-404" => err(gitee, preview, gitee_http_error(404, "{}")),
        "err-gitee-json" => err(
            gitee,
            preview,
            select_release(gitee, "{not json", preview).unwrap_err(),
        ),
        _ => None,
    }
}

/// 解析更新包的 SHA-256：GitHub 直接读取 API 摘要；Gitee 读取同 Release 的校验和附件。
fn resolve_expected_digest(source: UpdateSource, rel: &ReleaseInfo) -> Result<String, String> {
    if let Some(digest) = rel.asset_digest.as_deref().map(str::trim) {
        if is_sha256_hex(digest) {
            return Ok(digest.to_ascii_lowercase());
        }
    }
    if let Some(url) = rel.checksum_url.as_deref() {
        if !source.allows_asset_url(url) {
            return Err(format!(
                "校验和文件地址不在本仓库的 {} Release 下，已拒绝读取。",
                source.label()
            ));
        }
        let (status, body) = curl_fetch(source, url, 20, &[])?;
        if status != 200 {
            return Err(format!(
                "读取 {} 校验和文件失败（HTTP {status}）。",
                source.label()
            ));
        }
        let name = rel
            .asset_name
            .as_deref()
            .unwrap_or("Palingenesis-update.zip");
        if let Some(hash) = parse_sha256_checksum(&body, name) {
            return Ok(hash);
        }
        return Err(format!(
            "{} Release 的校验和文件中没有找到 {name} 的 SHA-256。",
            source.label()
        ));
    }
    Err(format!(
        "该 Release 没有可用的 SHA-256 摘要，无法自动下载校验；请打开 {} Release 手动下载。",
        source.label()
    ))
}

/// 第 2 步：下载更新 zip，并校验当前来源对应的 SHA-256。
fn download_and_verify(
    source: UpdateSource,
    rel: &ReleaseInfo,
    mut progress: impl FnMut(u64, u64, u64),
) -> Result<String, String> {
    let url = rel
        .asset_url
        .as_deref()
        .ok_or_else(|| "该 Release 没有找到适合当前版本的 zip 更新包。".to_string())?;
    if !source.allows_asset_url(url) {
        return Err(format!(
            "更新包下载地址不在本仓库的 {} Release 下，已拒绝下载。",
            source.label()
        ));
    }
    let expected = resolve_expected_digest(source, rel)?;
    let expected = expected.as_str();
    let curl = palingenesis_core::system32("curl.exe");
    if !std::path::Path::new(&curl).is_file() {
        return Err("当前系统没有 curl.exe，无法下载更新包。".to_string());
    }
    let raw_name = rel
        .asset_name
        .as_deref()
        .unwrap_or("Palingenesis-update.zip");
    let name = std::path::Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.ends_with(".zip") && !n.contains(char::is_whitespace))
        .unwrap_or("Palingenesis-update.zip");
    let tag = rel
        .tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let dir = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(tag);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建更新下载目录失败：{e}"))?;
    let dest = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    let _ = std::fs::remove_file(&part);
    let mut cmd = std::process::Command::new(&curl);
    palingenesis_core::hide_console(&mut cmd);
    let mut child = cmd
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--ssl-no-revoke",
            "--max-time",
            "600",
            "--connect-timeout",
            "8",
            "--user-agent",
            "Palingenesis-Updater",
            "--output",
        ])
        .arg(&part)
        .arg("--write-out")
        .arg("%{http_code}")
        .arg(url)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动更新包下载：{e}"))?;
    let total = rel.asset_size.unwrap_or(0);
    let started = std::time::Instant::now();
    let mut last_at = started;
    let mut last_bytes = 0u64;
    loop {
        if DOWNLOAD_CANCEL.swap(false, Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&part);
            return Err("已取消下载更新包，当前版本未改动。".to_string());
        }
        let now = std::time::Instant::now();
        let bytes = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let dt = now.duration_since(last_at).as_secs_f32();
        if dt >= 0.15 {
            let speed = ((bytes.saturating_sub(last_bytes) as f32) / dt) as u64;
            last_at = now;
            last_bytes = bytes;
            progress(bytes, total, speed);
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("等待更新下载失败：{e}"))?
        {
            let output = child
                .wait_with_output()
                .map_err(|e| format!("读取更新下载结果失败：{e}"))?;
            let http = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u16>()
                .unwrap_or(0);
            if !status.success() {
                let _ = std::fs::remove_file(&part);
                return Err(curl_error_text(source, status.code()));
            }
            if http != 200 {
                let _ = std::fs::remove_file(&part);
                return Err(format!(
                    "从 {} 下载更新包失败（HTTP {http}）。",
                    source.label()
                ));
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if let Some(want) = rel.asset_size {
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if got != want {
            let _ = std::fs::remove_file(&part);
            return Err(format!(
                "更新包大小不匹配：期望 {want} 字节，实际 {got} 字节。"
            ));
        }
    }
    progress(total, total, 0);
    let got = palingenesis_core::images::sha256_file(&part.to_string_lossy(), None)
        .map_err(|e| format!("无法校验更新包 SHA-256：{e}"))?;
    if !got.eq_ignore_ascii_case(expected) {
        let _ = std::fs::remove_file(&part);
        return Err("更新包 SHA-256 校验失败，已删除下载文件。".to_string());
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&part, &dest).map_err(|e| format!("保存更新包失败：{e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

/// 第 2 步入口：在后台线程下载并校验；结果经 WM_APP_UPDATE_DONE 回到 UI。
pub(super) fn start_update_download(
    hwnd: HWND,
    source: UpdateSource,
    channel: UpdateChannel,
    rel: ReleaseInfo,
) -> bool {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return false;
    }
    DOWNLOAD_CANCEL.store(false, Ordering::SeqCst);
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let reporter = |downloaded: u64, total: u64, speed: u64| {
            let notice = UpdateNotice {
                source,
                channel,
                outcome: Ok(CheckOutcome::Downloading {
                    release: rel.clone(),
                    downloaded,
                    total,
                    speed,
                }),
            };
            let ptr = Box::into_raw(Box::new(notice));
            let hwnd = HWND(owner as *mut _);
            let posted =
                unsafe { PostMessageW(hwnd, WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(ptr as isize)) };
            if posted.is_err() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
        };
        let result = download_and_verify(source, &rel, reporter);
        let outcome = match result {
            Ok(path) => Ok(CheckOutcome::DownloadReady {
                release: rel,
                zip_path: path,
            }),
            Err(e) => Err(e),
        };
        DOWNLOADING.store(false, Ordering::SeqCst);
        let hwnd = HWND(owner as *mut _);
        post_update_notice(
            hwnd,
            UpdateNotice {
                source,
                channel,
                outcome,
            },
        );
    });
    true
}

// ---------------------------------------------------------------- 第 3 步：安装助手

fn install_dir() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("找不到当前程序路径：{e}"))?;
    exe.parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "当前程序没有安装目录".to_string())
}

/// 用户点「更新并重启」：把当前 exe 复制到临时目录作为独立更新助手并启动。
/// 旧程序随后关闭；助手窗口接管进度显示、解压、备份与文件替换。
pub(super) fn prepare_install_update(notice: &UpdateNotice) -> Result<(), String> {
    let (release, zip_path) = match &notice.outcome {
        Ok(CheckOutcome::DownloadReady { release, zip_path }) => (release, zip_path),
        _ => return Err("当前没有已下载并通过校验的更新包。".to_string()),
    };
    let zip = std::path::Path::new(zip_path);
    if !zip.is_file() {
        return Err("更新包已被删除或移动，请重新检查更新并下载。".to_string());
    }
    let dest = install_dir()?;
    let helper_dir = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(format!("helper-{}", std::process::id()));
    if helper_dir.exists() {
        let _ = std::fs::remove_dir_all(&helper_dir);
    }
    std::fs::create_dir_all(&helper_dir).map_err(|e| format!("创建更新助手目录失败：{e}"))?;
    let helper = helper_dir.join("palingenesis-update-helper.exe");
    let current = std::env::current_exe().map_err(|e| format!("找不到当前程序路径：{e}"))?;
    std::fs::copy(&current, &helper).map_err(|e| format!("复制更新助手失败：{e}"))?;
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg("--apply-update-ui")
        .arg(std::process::id().to_string())
        .arg(&dest)
        .arg(zip)
        .arg(&release.tag)
        .current_dir(&helper_dir);
    palingenesis_core::hide_console(&mut cmd);
    cmd.spawn().map_err(|e| {
        let _ = std::fs::remove_dir_all(&helper_dir);
        format!("启动更新助手失败：{e}")
    })?;
    Ok(())
}

fn update_log_path() -> std::path::PathBuf {
    std::env::temp_dir()
        .join("Palingenesis")
        .join("update-apply.log")
}

fn update_log(line: &str) {
    use std::io::Write;
    let p = update_log_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn wait_old_exit(exe: &std::path::Path) -> bool {
    for _ in 0..300 {
        if std::fs::OpenOptions::new().write(true).open(exe).is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    false
}

fn restore_overlay(backup: &std::path::Path, dest: &std::path::Path) -> Result<(), String> {
    if backup.is_dir() {
        copy_overlay(backup, dest, std::path::Path::new(""))?;
    }
    Ok(())
}

fn backup_overlay(
    src: &std::path::Path,
    dst: &std::path::Path,
    backup: &std::path::Path,
    rel: &std::path::Path,
) -> Result<(), String> {
    for e in std::fs::read_dir(src).map_err(|e| format!("读更新包目录失败：{e}"))? {
        let e = e.map_err(|e| format!("读更新包目录项失败：{e}"))?;
        let r = rel.join(e.file_name());
        if r == std::path::Path::new("Drivers").join("User") {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            backup_overlay(&p, dst, backup, &r)?;
        } else {
            let target = dst.join(&r);
            if target.is_file() {
                let b = backup.join(&r);
                if let Some(d) = b.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                std::fs::copy(&target, &b)
                    .map_err(|e| format!("备份旧文件 {} 失败：{e}", target.display()))?;
            }
        }
    }
    Ok(())
}

fn copy_overlay(
    src: &std::path::Path,
    dst: &std::path::Path,
    rel: &std::path::Path,
) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目录 {} 失败：{e}", dst.display()))?;
    for e in std::fs::read_dir(src).map_err(|e| format!("读目录 {} 失败：{e}", src.display()))?
    {
        let e = e.map_err(|e| format!("读目录项失败：{e}"))?;
        let r = rel.join(e.file_name());
        if r == std::path::Path::new("Drivers").join("User") {
            continue;
        }
        let p = e.path();
        let to = dst.join(e.file_name());
        if p.is_dir() {
            copy_overlay(&p, &to, &r)?;
        } else {
            std::fs::copy(&p, &to).map_err(|e| format!("复制 {} 失败：{e}", p.display()))?;
        }
    }
    Ok(())
}

fn apply_update_files(
    pid: u32,
    dest: &std::path::Path,
    pkg: &std::path::Path,
) -> Result<(), String> {
    let exe = dest.join("palingenesis.exe");
    if !exe.is_file() {
        return Err("安装目录里找不到旧版 palingenesis.exe".to_string());
    }
    if !wait_old_exit(&exe) {
        return Err("等待旧版程序退出超时，已放弃更新。".to_string());
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let backup = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(format!("backup-{pid}"));
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let result: Result<(), String> = (|| {
        backup_overlay(pkg, dest, &backup, std::path::Path::new(""))?;
        update_log("backup ok; copying new files...");
        copy_overlay(pkg, dest, std::path::Path::new(""))?;
        update_log("copy ok");
        let mut c = std::process::Command::new(&exe);
        c.current_dir(dest);
        c.spawn().map_err(|e| format!("启动新版程序失败：{e}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&backup);
            update_log("update success");
            Ok(())
        }
        Err(e) => {
            update_log(&format!("update failed: {e}"));
            let _ = restore_overlay(&backup, dest);
            let _ = std::process::Command::new(&exe).current_dir(dest).spawn();
            Err(e)
        }
    }
}

/// `palingenesis.exe --apply-update <old-pid> <install-dir> <package-root>`
/// 由旧进程启动的新版 exe 执行：等旧进程退出 → 备份 → 覆盖程序文件 → 启动新版。
pub(crate) fn apply_update_from_args() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let (Some(pid), Some(dest), Some(pkg)) = (
        args.get(2).and_then(|s| s.parse::<u32>().ok()),
        args.get(3).map(std::path::PathBuf::from),
        args.get(4).map(std::path::PathBuf::from),
    ) else {
        update_log("bad apply-update arguments");
        return 2;
    };
    update_log(&format!(
        "apply-update start pid={pid} dest={} pkg={}",
        dest.display(),
        pkg.display()
    ));
    match apply_update_files(pid, &dest, &pkg) {
        Ok(()) => 0,
        Err(e) => {
            update_log(&format!("apply-update error: {e}"));
            1
        }
    }
}

// ---------------------------------------------------------------- 带进度窗口的更新助手

const UPDATE_HELPER_W: i32 = 600;
const UPDATE_HELPER_H: i32 = 386;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateHelperStage {
    WaitingOld,
    Extracting,
    BackingUp,
    Copying,
    Launching,
    Done,
    RollingBack,
    Failed,
}

#[derive(Clone, Debug)]
struct UpdateHelperProgress {
    stage: UpdateHelperStage,
    pct: f32,
    detail: String,
    error: Option<String>,
    rolled_back: bool,
}

impl UpdateHelperProgress {
    fn new() -> Self {
        Self {
            stage: UpdateHelperStage::WaitingOld,
            pct: 0.0,
            detail: "正在等待旧版本退出…".to_string(),
            error: None,
            rolled_back: false,
        }
    }
}

fn set_update_helper_progress(
    shared: &Arc<Mutex<UpdateHelperProgress>>,
    stage: UpdateHelperStage,
    pct: f32,
    detail: impl Into<String>,
) {
    if let Ok(mut p) = shared.lock() {
        p.stage = stage;
        p.pct = pct.clamp(0.0, 100.0);
        p.detail = detail.into();
        p.error = None;
        p.rolled_back = false;
    }
}

fn set_update_helper_failed(
    shared: &Arc<Mutex<UpdateHelperProgress>>,
    detail: impl Into<String>,
    error: String,
    rolled_back: bool,
) {
    if let Ok(mut p) = shared.lock() {
        p.stage = UpdateHelperStage::Failed;
        p.detail = detail.into();
        p.error = Some(error);
        p.rolled_back = rolled_back;
    }
}

fn mark_update_helper_rolling_back(shared: &Arc<Mutex<UpdateHelperProgress>>) {
    if let Ok(mut p) = shared.lock() {
        p.stage = UpdateHelperStage::RollingBack;
        p.detail = "更新失败，正在恢复旧版本…".to_string();
    }
}

/// 用 zip crate 流式解压，边解压边发布进度。
fn extract_update_zip_with_progress(
    zip_path: &std::path::Path,
    stage: &std::path::Path,
    shared: &Arc<Mutex<UpdateHelperProgress>>,
) -> Result<(), String> {
    use std::io::{BufReader, Read, Write};
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("打不开更新包 {}：{e}", zip_path.display()))?;
    let mut archive =
        zip::ZipArchive::new(BufReader::new(file)).map_err(|e| format!("读取更新包失败：{e}"))?;
    if archive.is_empty() {
        return Err("更新包是空的。".to_string());
    }
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let f = archive
            .by_index(i)
            .map_err(|e| format!("读取更新包目录失败：{e}"))?;
        total = total.saturating_add(f.size());
    }
    let total = total.max(1);
    std::fs::create_dir_all(stage).map_err(|e| format!("创建更新暂存目录失败：{e}"))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done: u64 = 0;
    set_update_helper_progress(
        shared,
        UpdateHelperStage::Extracting,
        3.0,
        "正在解压更新包…",
    );
    for i in 0..archive.len() {
        let mut f = archive
            .by_index(i)
            .map_err(|e| format!("读取更新包条目失败：{e}"))?;
        let name = f.name().to_string();
        let Some(rel) = f.enclosed_name() else {
            return Err(format!("更新包包含非法路径：{name}"));
        };
        let out = stage.join(&rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)
                .map_err(|e| format!("创建解压目录 {} 失败：{e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建解压目录 {} 失败：{e}", parent.display()))?;
        }
        let mut outfile = std::fs::File::create(&out)
            .map_err(|e| format!("创建文件 {} 失败：{e}", out.display()))?;
        loop {
            let n = f
                .read(&mut buf)
                .map_err(|e| format!("解压 {} 失败：{e}", name))?;
            if n == 0 {
                break;
            }
            outfile
                .write_all(&buf[..n])
                .map_err(|e| format!("写入 {} 失败：{e}", out.display()))?;
            done = done.saturating_add(n as u64);
            let pct = 3.0 + 27.0 * (done.min(total) as f32 / total as f32);
            let detail = format!(
                "正在解压更新包 · {} / {}",
                crate::format::bytes_text(done),
                crate::format::bytes_text(total)
            );
            set_update_helper_progress(shared, UpdateHelperStage::Extracting, pct, detail);
        }
    }
    Ok(())
}

fn collect_update_files(root: &std::path::Path) -> Result<Vec<(std::path::PathBuf, u64)>, String> {
    fn walk(
        dir: &std::path::Path,
        rel: &std::path::Path,
        out: &mut Vec<(std::path::PathBuf, u64)>,
    ) -> Result<(), String> {
        let skip = std::path::Path::new("Drivers").join("User");
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("读取 {} 失败：{e}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("读取目录项失败：{e}"))?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let relp = rel.join(e.file_name());
            if relp == skip {
                continue;
            }
            let p = e.path();
            let ft = e
                .file_type()
                .map_err(|e| format!("读取 {} 类型失败：{e}", p.display()))?;
            if ft.is_dir() {
                walk(&p, &relp, out)?;
            } else if ft.is_file() {
                let size = e
                    .metadata()
                    .map_err(|e| format!("读取 {} 大小失败：{e}", p.display()))?
                    .len();
                out.push((relp, size));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, std::path::Path::new(""), &mut out)?;
    Ok(out)
}

fn update_helper_job(
    shared: &Arc<Mutex<UpdateHelperProgress>>,
    pid: u32,
    dest: &std::path::Path,
    zip: &std::path::Path,
) -> Result<(), String> {
    let exe = dest.join("palingenesis.exe");
    if !exe.is_file() {
        return Err("安装目录里找不到旧版 palingenesis.exe。".to_string());
    }
    set_update_helper_progress(
        shared,
        UpdateHelperStage::WaitingOld,
        0.0,
        "正在等待旧版本退出…",
    );
    if !wait_old_exit(&exe) {
        return Err("等待旧版本退出超时，已放弃更新。".to_string());
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let stage = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(format!("stage-{pid}"));
    let _ = std::fs::remove_dir_all(&stage);
    set_update_helper_progress(
        shared,
        UpdateHelperStage::Extracting,
        3.0,
        "正在解压更新包…",
    );
    extract_update_zip_with_progress(zip, &stage, shared)?;
    let dirs: Vec<_> = std::fs::read_dir(&stage)
        .map_err(|e| format!("读取更新暂存目录失败：{e}"))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    if dirs.len() != 1 {
        return Err("更新包目录结构不符合预期（应只有一个顶层文件夹）。".to_string());
    }
    let pkg = dirs[0].path();
    if !pkg.join("palingenesis.exe").is_file() {
        return Err("更新包里找不到 palingenesis.exe。".to_string());
    }
    let files = collect_update_files(&pkg)?;
    if files.is_empty() {
        return Err("更新包里没有可安装的文件。".to_string());
    }
    let backup = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(format!("backup-{pid}"));
    let _ = std::fs::remove_dir_all(&backup);
    let mut touched = false;
    let result: Result<(), String> = (|| {
        let existing: Vec<_> = files
            .iter()
            .filter(|(rel, _)| dest.join(rel).is_file())
            .collect();
        let existing_bytes: u64 = existing.iter().map(|(_, size)| *size).sum::<u64>().max(1);
        let mut backed: u64 = 0;
        set_update_helper_progress(
            shared,
            UpdateHelperStage::BackingUp,
            30.0,
            "正在备份当前版本…",
        );
        for (i, (rel, size)) in existing.iter().enumerate() {
            let target = dest.join(rel);
            let b = backup.join(rel);
            if let Some(parent) = b.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建备份目录 {} 失败：{e}", parent.display()))?;
            }
            std::fs::copy(&target, &b)
                .map_err(|e| format!("备份旧文件 {} 失败：{e}", target.display()))?;
            backed = backed.saturating_add(*size);
            let pct = 30.0 + 20.0 * (backed.min(existing_bytes) as f32 / existing_bytes as f32);
            let detail = format!("正在备份当前版本 · {}/{} 个文件", i + 1, existing.len());
            set_update_helper_progress(shared, UpdateHelperStage::BackingUp, pct, detail);
        }
        touched = true;
        set_update_helper_progress(
            shared,
            UpdateHelperStage::Copying,
            50.0,
            "正在替换程序文件…",
        );
        let total: u64 = files.iter().map(|(_, size)| *size).sum::<u64>().max(1);
        let mut copied: u64 = 0;
        for (i, (rel, size)) in files.iter().enumerate() {
            let src = pkg.join(rel);
            let out = dest.join(rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
            std::fs::copy(&src, &out)
                .map_err(|e| format!("替换文件 {} 失败：{e}", out.display()))?;
            copied = copied.saturating_add(*size);
            let pct = 50.0 + 42.0 * (copied.min(total) as f32 / total as f32);
            let detail = format!("正在替换程序文件 · {}/{} 个文件", i + 1, files.len());
            set_update_helper_progress(shared, UpdateHelperStage::Copying, pct, detail);
        }
        set_update_helper_progress(
            shared,
            UpdateHelperStage::Launching,
            94.0,
            "正在启动新版 Palingenesis…",
        );
        let mut cmd = std::process::Command::new(&exe);
        cmd.current_dir(dest);
        cmd.spawn().map_err(|e| format!("启动新版程序失败：{e}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&stage);
            let _ = std::fs::remove_dir_all(&backup);
            set_update_helper_progress(
                shared,
                UpdateHelperStage::Done,
                100.0,
                "更新完成，正在启动新版 Palingenesis…",
            );
            update_log("helper: update success");
            Ok(())
        }
        Err(e) => {
            update_log(&format!("helper: update failed: {e}"));
            if touched {
                mark_update_helper_rolling_back(shared);
                match restore_overlay(&backup, dest) {
                    Ok(()) => set_update_helper_failed(
                        shared,
                        "已自动回滚到旧版本，当前文件未被替换。",
                        format!("{e}\n\n更新失败，已自动回滚到旧版本。"),
                        true,
                    ),
                    Err(re) => set_update_helper_failed(
                        shared,
                        "自动回滚失败，请保留现场并查看更新日志。",
                        format!("{e}\n\n自动回滚失败：{re}"),
                        false,
                    ),
                }
            }
            Err(e)
        }
    }
}

fn update_helper_worker(
    shared: Arc<Mutex<UpdateHelperProgress>>,
    pid: u32,
    dest: std::path::PathBuf,
    zip: std::path::PathBuf,
) {
    match update_helper_job(&shared, pid, &dest, &zip) {
        Ok(()) => {}
        Err(e) => {
            let already_failed = shared
                .lock()
                .map(|p| p.stage == UpdateHelperStage::Failed)
                .unwrap_or(false);
            if !already_failed {
                set_update_helper_failed(&shared, "当前安装目录未被修改。", e, false);
            }
        }
    }
}

struct UpdateHelperUi {
    progress: Arc<Mutex<UpdateHelperProgress>>,
    from_tag: String,
    to_tag: String,
    dest_dir: std::path::PathBuf,
    dpi: u32,
    demo: bool,
    open_old_rect: RECT,
    close_rect: RECT,
    done_since: Option<std::time::Instant>,
}

unsafe fn update_helper_ui_of(hwnd: HWND) -> Option<&'static mut UpdateHelperUi> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if ptr == 0 {
        None
    } else {
        Some(&mut *(ptr as *mut UpdateHelperUi))
    }
}

fn helper_point_in(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// 更新助手是独立进程，读取主程序落盘的「主题模式」偏好（0 跟随系统 / 1 浅色 / 2 深色）。
fn helper_theme_mode() -> u64 {
    let path = format!("{}downloads.json", palingenesis_core::data_dir());
    let Ok(s) = std::fs::read_to_string(path) else {
        return 0;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else {
        return 0;
    };
    v.get("theme_mode")
        .and_then(|x| x.as_u64())
        .unwrap_or(0)
        .min(2)
}

unsafe fn paint_update_helper(hwnd: HWND) {
    let Some(ui) = update_helper_ui_of(hwnd) else {
        return;
    };
    let snap = match ui.progress.lock() {
        Ok(g) => g.clone(),
        Err(_) => return,
    };
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let (w, h) = client_size(hwnd);
    let sys = os_theme::system_theme();
    let mode = helper_theme_mode();
    let (dark, accent) = match mode {
        1 => (false, None),
        2 => (true, None),
        _ => (sys.dark, sys.accent),
    };
    let t = Theme::resolve(dark, accent).scaled(ui.dpi);
    let c = Canvas::begin(hdc, w, h, ui.dpi);
    c.set_dark_theme(t.is_dark);
    c.fill(
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        t.bg,
    );
    let margin = t.px(12);
    let card = RECT {
        left: margin,
        top: margin,
        right: w - margin,
        bottom: h - margin,
    };
    c.sprite(SpriteId::Bar, &card);
    let x = card.left + t.px(28);
    let right = card.right - t.px(28);
    let inner_w = (right - x).max(0);
    let mut y = card.top + t.px(20);

    let logo = t.px(22);
    crate::brand::mark(&c, x, y, logo, t.ink);
    let brand_h = c.measure("汉", t.font_caption, W_STRONG).cy;
    c.text(
        x + logo + t.px(8),
        y + (logo - brand_h) / 2,
        "Palingenesis",
        t.ink,
        t.font_caption,
        W_STRONG,
    );
    let badge = "更新助手";
    let badge_h = c.measure("汉", t.font_mini, W_BODY).cy;
    let badge_w = c.measure(badge, t.font_mini, W_BODY).cx;
    c.text(
        right - badge_w,
        y + (logo - badge_h) / 2,
        badge,
        t.ink3,
        t.font_mini,
        W_BODY,
    );
    y += logo + t.px(20);

    ui.open_old_rect = RECT::default();
    ui.close_rect = RECT::default();
    if snap.stage == UpdateHelperStage::Failed {
        let btn_y = card.bottom - t.px(20) - t.btn_h;
        let open_label = "重新打开旧版";
        let close_label = "关闭";
        let open_w = c.measure(open_label, t.font_body, W_STRONG).cx + t.btn_pad * 2;
        let close_w = c.measure(close_label, t.font_body, W_STRONG).cx + t.btn_pad * 2;
        let open_old = RECT {
            left: right - open_w,
            top: btn_y,
            right,
            bottom: btn_y + t.btn_h,
        };
        let close = RECT {
            left: open_old.left - t.px(10) - close_w,
            top: btn_y,
            right: open_old.left - t.px(10),
            bottom: btn_y + t.btn_h,
        };
        ui.open_old_rect = open_old;
        ui.close_rect = close;
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = ScreenToClient(hwnd, &mut pt);
        let over = |rect: RECT| helper_point_in(rect, pt.x, pt.y);

        c.text(x, y, "更新未完成", t.danger, t.font_title, W_TITLE);
        let heading_h = c.measure("汉", t.font_title, W_TITLE).cy;
        y += heading_h + t.px(2);
        let version = format!("{}  →  {}", ui.from_tag, ui.to_tag);
        c.text(x, y, &version, t.ink3, t.font_caption, W_BODY);
        let version_h = c.measure("汉", t.font_caption, W_BODY).cy;
        y += version_h + t.px(14);

        let error = snap.error.as_deref().unwrap_or("未知错误");
        let body_size = t.font_caption;
        let body_line_h = c.measure("汉", body_size, W_BODY).cy;
        let box_pad = t.px(14);
        let text_w = (inner_w - box_pad * 2).max(0);
        let mut lines = widgets::wrap_lines(&c, error, body_size, W_BODY, text_w);
        let cut = lines.len() > 5;
        lines.truncate(5);
        if cut {
            if let Some(last) = lines.last_mut() {
                last.push('…');
            }
        }
        let para_gap = t.px(6);
        let text_h = lines
            .iter()
            .map(|line| {
                if line.is_empty() {
                    para_gap
                } else {
                    body_line_h
                }
            })
            .sum::<i32>();
        let box_h = text_h + box_pad * 2;
        let err_box = RECT {
            left: x,
            top: y,
            right,
            bottom: y + box_h,
        };
        c.round_rect(&err_box, t.danger_soft, t.danger_line, t.radius_lg);
        let mut ey = err_box.top + box_pad;
        for line in &lines {
            if line.is_empty() {
                ey += para_gap;
                continue;
            }
            c.text(x + box_pad, ey, line, t.ink, body_size, W_BODY);
            ey += body_line_h;
        }
        y = err_box.bottom + t.px(10);
        if !snap.detail.is_empty() {
            let dh = c.measure("汉", t.font_caption, W_BODY).cy;
            let detail_color = if snap.rolled_back { t.ok } else { t.ink2 };
            c.text_ellipsis(
                &RECT {
                    left: x,
                    top: y,
                    right,
                    bottom: y + dh,
                },
                &snap.detail,
                detail_color,
                t.font_caption,
                W_BODY,
                false,
            );
        }
        widgets::button(
            &c,
            &t,
            &close,
            close_label,
            BtnVariant::Ghost,
            BtnState {
                hovered: over(close),
                pressed: false,
                enabled: true,
            },
        );
        widgets::button(
            &c,
            &t,
            &open_old,
            open_label,
            BtnVariant::Primary,
            BtnState {
                hovered: over(open_old),
                pressed: false,
                enabled: true,
            },
        );
    } else {
        let (heading, heading_color) = match snap.stage {
            UpdateHelperStage::Done => ("更新完成", t.ok),
            UpdateHelperStage::RollingBack => ("正在恢复旧版本", t.warn),
            _ => ("正在更新 Palingenesis", t.ink),
        };
        c.text(x, y, heading, heading_color, t.font_title, W_TITLE);
        let heading_h = c.measure("汉", t.font_title, W_TITLE).cy;
        y += heading_h + t.px(4);
        let version = format!("{}  →  {}", ui.from_tag, ui.to_tag);
        c.text(x, y, &version, t.ink3, t.font_caption, W_BODY);
        let version_h = c.measure("汉", t.font_caption, W_BODY).cy;
        y += version_h + t.px(24);

        let pct = snap.pct.clamp(0.0, 100.0);
        let pct_text = format!("{pct:.0}%");
        let pct_size = t.px(30);
        let pct_h = c.measure("汉", pct_size, W_TITLE).cy;
        let pct_w = c.measure(&pct_text, pct_size, W_TITLE).cx;
        let pct_color = if snap.stage == UpdateHelperStage::Done {
            t.ok
        } else {
            t.ink
        };
        c.text(right - pct_w, y, &pct_text, pct_color, pct_size, W_TITLE);
        let detail_h = c.measure("汉", t.font_strong, W_STRONG).cy;
        let detail_y = y + (pct_h - detail_h) / 2;
        let detail_w = (inner_w - pct_w - t.px(12)).max(0);
        c.text_ellipsis(
            &RECT {
                left: x,
                top: detail_y,
                right: x + detail_w,
                bottom: detail_y + detail_h,
            },
            &snap.detail,
            if snap.stage == UpdateHelperStage::RollingBack {
                t.warn
            } else {
                t.ink2
            },
            t.font_strong,
            W_STRONG,
            false,
        );
        y += pct_h + t.px(8);
        let bar = RECT {
            left: x,
            top: y,
            right,
            bottom: y + t.px(8),
        };
        let bar_color = if snap.stage == UpdateHelperStage::Done {
            t.ok
        } else if snap.stage == UpdateHelperStage::RollingBack {
            t.warn
        } else {
            t.accent
        };
        widgets::progress(&c, &t, &bar, pct, bar_color);
        let foot_h = c.measure("汉", t.font_mini, W_BODY).cy;
        let foot = if snap.stage == UpdateHelperStage::Done {
            "即将打开新版，请稍候…"
        } else {
            "请保持窗口开启，更新期间不要关闭电源。"
        };
        c.text(
            x,
            card.bottom - t.px(20) - foot_h,
            foot,
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    }
    c.present();
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn reopen_old_version(hwnd: HWND, ui: &UpdateHelperUi) {
    let exe = ui.dest_dir.join("palingenesis.exe");
    let mut cmd = std::process::Command::new(&exe);
    cmd.current_dir(&ui.dest_dir);
    match cmd.spawn() {
        Ok(_) => {
            let _ = DestroyWindow(hwnd);
        }
        Err(e) => {
            if let Ok(mut p) = ui.progress.lock() {
                p.error = Some(format!("无法重新打开旧版：{e}"));
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

unsafe extern "system" fn update_helper_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_update_helper(hwnd);
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            // 每次绘制都会重新解析系统主题，这里只需请求重绘。
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(ui) = update_helper_ui_of(hwnd) {
                let stage = ui.progress.lock().ok().map(|g| g.stage);
                if stage == Some(UpdateHelperStage::Done) {
                    let since = *ui.done_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= std::time::Duration::from_millis(850) {
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(ui) = update_helper_ui_of(hwnd) {
                let x = lparam.0 as i16 as i32;
                let y = (lparam.0 >> 16) as i16 as i32;
                let open_old_rect = ui.open_old_rect;
                let close_rect = ui.close_rect;
                if helper_point_in(open_old_rect, x, y) {
                    reopen_old_version(hwnd, ui);
                } else if helper_point_in(close_rect, x, y) {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(ui) = update_helper_ui_of(hwnd) {
                let failed = ui
                    .progress
                    .lock()
                    .map(|g| g.stage == UpdateHelperStage::Failed)
                    .unwrap_or(false);
                let key = VIRTUAL_KEY(wparam.0 as u16);
                if failed && key == VK_RETURN {
                    reopen_old_version(hwnd, ui);
                } else if (failed || ui.demo) && key == VK_ESCAPE {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let sx = lparam.0 as i16 as i32;
            let sy = (lparam.0 >> 16) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let dpi = update_helper_ui_of(hwnd).map(|u| u.dpi).unwrap_or(96);
            if pt.y < theme::scaled_px(dpi, 52) {
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_CLOSE => {
            if let Some(ui) = update_helper_ui_of(hwnd) {
                let allow = ui.demo
                    || ui
                        .progress
                        .lock()
                        .map(|g| {
                            matches!(g.stage, UpdateHelperStage::Failed | UpdateHelperStage::Done)
                        })
                        .unwrap_or(true);
                if allow {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, 1);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run_update_helper_window(
    progress: Arc<Mutex<UpdateHelperProgress>>,
    from_tag: String,
    to_tag: String,
    dest_dir: std::path::PathBuf,
    demo: bool,
) -> bool {
    let Ok(hinstance) = GetModuleHandleW(None) else {
        return false;
    };
    let class = w!("PalingenesisUpdateWindow");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(update_helper_wndproc),
        hInstance: HINSTANCE(hinstance.0),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    if RegisterClassExW(&wc) == 0 {
        return false;
    }
    let dpi = system_dpi();
    let width = theme::scaled_px(dpi, UPDATE_HELPER_W);
    let height = theme::scaled_px(dpi, UPDATE_HELPER_H);
    let mut work = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut work as *mut RECT as *mut std::ffi::c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let x = work.left + ((work.right - work.left) - width) / 2;
    let y = work.top + ((work.bottom - work.top) - height) / 2;
    let hwnd = match CreateWindowExW(
        WS_EX_APPWINDOW,
        class,
        w!("Palingenesis 更新助手"),
        WS_POPUP,
        x,
        y,
        width,
        height,
        None,
        None,
        HINSTANCE(hinstance.0),
        None,
    ) {
        Ok(h) => h,
        Err(_) => return false,
    };
    let ui = Box::new(UpdateHelperUi {
        progress,
        from_tag,
        to_tag,
        dest_dir,
        dpi,
        demo,
        open_old_rect: RECT::default(),
        close_rect: RECT::default(),
        done_since: None,
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ui) as isize);
    {
        let dwm_path = wide_null(&palingenesis_core::system32("dwmapi.dll"));
        let dwm = LoadLibraryW(windows::core::PCWSTR(dwm_path.as_ptr())).unwrap_or_default();
        if let Some(f) = GetProcAddress(dwm, s!("DwmSetWindowAttribute")) {
            let f: unsafe extern "system" fn(HWND, u32, *const std::ffi::c_void, u32) -> i32 =
                std::mem::transmute(f);
            let pref: u32 = 2;
            let _ = f(hwnd, 33, &pref as *const u32 as *const std::ffi::c_void, 4);
        }
        let sys = os_theme::system_theme();
        let dark = match helper_theme_mode() {
            1 => false,
            2 => true,
            _ => sys.dark,
        };
        os_theme::apply_window_theme(hwnd, dark);
    }
    let _ = SetTimer(hwnd, 1, 50, None);
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = UpdateWindow(hwnd);
    let _ = SetForegroundWindow(hwnd);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).into() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    true
}

pub(crate) fn run_update_helper_ui() -> i32 {
    #[cfg(debug_assertions)]
    if let Ok(mode) = std::env::var("PAL_UPDATE_HELPER_DEMO") {
        return update_helper_demo(&mode);
    }
    let args: Vec<String> = std::env::args().collect();
    let (Some(pid), Some(dest), Some(zip), Some(tag)) = (
        args.get(2).and_then(|s| s.parse::<u32>().ok()),
        args.get(3).map(std::path::PathBuf::from),
        args.get(4).map(std::path::PathBuf::from),
        args.get(5).cloned(),
    ) else {
        update_log("bad apply-update-ui arguments");
        return 2;
    };
    let shared = Arc::new(Mutex::new(UpdateHelperProgress::new()));
    let worker_shared = shared.clone();
    let worker_dest = dest.clone();
    let worker_zip = zip.clone();
    let worker = std::thread::Builder::new()
        .name("update-helper-worker".into())
        .spawn(move || {
            update_helper_worker(worker_shared, pid, worker_dest, worker_zip);
        });
    let worker = match worker {
        Ok(h) => Some(h),
        Err(e) => {
            set_update_helper_failed(
                &shared,
                "当前安装目录未被修改。",
                format!("无法启动更新任务：{e}"),
                false,
            );
            None
        }
    };
    let ok = unsafe {
        run_update_helper_window(shared, crate::APP_VERSION_TAG.to_string(), tag, dest, false)
    };
    if let Some(h) = worker {
        let _ = h.join();
    }
    if ok {
        0
    } else {
        1
    }
}

#[cfg(debug_assertions)]
fn update_helper_demo(mode: &str) -> i32 {
    let mut p = UpdateHelperProgress::new();
    match mode {
        "failed" => {
            p.stage = UpdateHelperStage::Failed;
            p.pct = 64.0;
            p.detail = "已自动回滚到旧版本，当前文件未被替换。".into();
            p.error = Some("替换文件 C:\\Apps\\Palingenesis\\palingenesis.exe 失败：访问被拒绝。\n\n更新失败，已自动回滚到旧版本。".into());
            p.rolled_back = true;
        }
        "done" => {
            p.stage = UpdateHelperStage::Done;
            p.pct = 100.0;
            p.detail = "更新完成，正在启动新版 Palingenesis…".into();
        }
        _ => {
            p.stage = UpdateHelperStage::Copying;
            p.pct = 64.0;
            p.detail = "正在替换程序文件 · 37 / 58 个文件".into();
        }
    }
    let shared = Arc::new(Mutex::new(p));
    let ok = unsafe {
        run_update_helper_window(
            shared,
            crate::APP_VERSION_TAG.to_string(),
            "v0.1.0-preview.6".to_string(),
            std::env::temp_dir(),
            true,
        )
    };
    if ok {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_source_and_version_channel_are_separate_dropdowns() {
        assert_eq!(UpdateSource::from_dd_index(0), UpdateSource::GitHub);
        assert_eq!(UpdateSource::from_dd_index(1), UpdateSource::Gitee);
        assert_eq!(UpdateSource::from_dd_index(99), UpdateSource::Gitee);
        assert_eq!(UpdateSource::GitHub.label(), "GitHub");
        assert_eq!(UpdateSource::Gitee.label(), "Gitee");
        assert!(UpdateSource::GitHub
            .description()
            .contains("GitHub Releases"));
        assert!(UpdateSource::Gitee.description().contains("Gitee Releases"));
        assert!(UpdateSource::GitHub
            .check_description()
            .contains("仅连接 GitHub"));
        assert!(UpdateSource::Gitee
            .check_description()
            .contains("仅连接 Gitee"));
        assert_eq!(
            UpdateSource::GitHub.releases_api(),
            "https://api.github.com/repos/RainTinged/Palingenesis/releases?per_page=100"
        );
        assert_eq!(
            UpdateSource::Gitee.releases_api(),
            "https://gitee.com/api/v5/repos/RainTinged/Palingenesis/releases?per_page=100&direction=desc"
        );
        assert_ne!(
            UpdateSource::GitHub.releases_page(),
            UpdateSource::Gitee.releases_page()
        );
        assert_ne!(
            UpdateSource::GitHub.asset_prefix(),
            UpdateSource::Gitee.asset_prefix()
        );

        assert_eq!(UpdateChannel::from_dd_index(0), UpdateChannel::Stable);
        assert_eq!(UpdateChannel::from_dd_index(1), UpdateChannel::Preview);
        assert_eq!(UpdateChannel::from_dd_index(99), UpdateChannel::Preview);
        assert_eq!(UpdateChannel::Stable.label(), "正式版");
        assert_eq!(UpdateChannel::Preview.label(), "测试版（Preview）");
    }

    #[test]
    fn gitee_notice_stays_on_gitee_and_rejects_cross_source_assets() {
        let gitee_zip = "https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.7/Palingenesis-win64-v0.1.0-preview.7.zip";
        let gitee_sum = "https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.7/Palingenesis-win64-v0.1.0-preview.7.zip.sha256";
        let github_zip = "https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.7/Palingenesis-win64-v0.1.0-preview.7.zip";
        let github_sum = "https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.7/SHA256SUMS.txt";

        // Gitee 通知的外链必须停留在 Gitee，不能顶替为 GitHub 页面。
        let notice = UpdateNotice {
            source: UpdateSource::Gitee,
            channel: UpdateChannel::Preview,
            outcome: Ok(CheckOutcome::Newer(ReleaseInfo {
                tag: "v0.1.0-preview.7".into(),
                asset_name: Some("Palingenesis-win64-v0.1.0-preview.7.zip".into()),
                asset_url: Some(gitee_zip.into()),
                checksum_url: Some(gitee_sum.into()),
                ..Default::default()
            })),
        };
        assert_eq!(
            notice.open_url().as_deref(),
            Some("https://gitee.com/RainTinged/Palingenesis/releases/tag/v0.1.0-preview.7")
        );
        assert_eq!(notice.channel_label(), "Gitee · 测试版（Preview）");
        let no_release = UpdateNotice {
            source: UpdateSource::Gitee,
            channel: UpdateChannel::Preview,
            outcome: Ok(CheckOutcome::NoRelease),
        };
        assert_eq!(no_release.open_url().as_deref(), Some(GITEE_RELEASES_PAGE));

        // 同来源的 zip + 校验和附件才允许自动下载。
        let legit = ReleaseInfo {
            tag: "v0.1.0-preview.7".into(),
            asset_name: Some("Palingenesis-win64-v0.1.0-preview.7.zip".into()),
            asset_url: Some(gitee_zip.into()),
            checksum_url: Some(gitee_sum.into()),
            ..Default::default()
        };
        assert!(legit.can_auto_download(UpdateSource::Gitee));
        assert!(!legit.can_auto_download(UpdateSource::GitHub));

        // 混入 GitHub 资产的 Gitee Release：不能自动下载，尤其不能跨来源兜底。
        let forged = ReleaseInfo {
            tag: "v0.1.0-preview.7".into(),
            asset_name: Some("Palingenesis-win64-v0.1.0-preview.7.zip".into()),
            asset_url: Some(github_zip.into()),
            asset_digest: Some("a".repeat(64)),
            checksum_url: Some(github_sum.into()),
            ..Default::default()
        };
        assert!(!forged.can_auto_download(UpdateSource::Gitee));
        // 地址归属可由来源校验判定：GitHub 资产只对 GitHub 来源有效。
        assert!(forged.can_auto_download(UpdateSource::GitHub));
        let err = download_and_verify(UpdateSource::Gitee, &forged, |_, _, _| {}).unwrap_err();
        assert!(err.contains("Gitee"), "{err}");

        // 也有 Gitee 资产地址混入 GitHub 校验和地址的情况：同样拒绝。
        let forged_sum = ReleaseInfo {
            asset_url: Some(gitee_zip.into()),
            checksum_url: Some(github_sum.into()),
            ..Default::default()
        };
        assert!(!forged_sum.can_auto_download(UpdateSource::Gitee));
        assert!(!forged_sum.can_auto_download(UpdateSource::GitHub));
        let err = resolve_expected_digest(UpdateSource::Gitee, &forged_sum).unwrap_err();
        assert!(err.contains("Gitee"), "{err}");

        let err = prepare_install_update(&notice).unwrap_err();
        assert!(err.contains("没有已下载"), "{err}");
    }

    #[test]
    fn parse_sha256_checksum_supports_common_formats() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let name = "Palingenesis-win64-v0.1.0-preview.6.zip";
        assert_eq!(
            parse_sha256_checksum(&format!("{hash}  {name}\n"), name).as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_checksum(&format!("{hash} *{name}\n"), name).as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_checksum(&format!("{hash}  ./{name}\n"), name).as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_checksum(&format!("SHA256 ({name}) = {hash}\n"), name).as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_checksum(&format!("{hash}\n"), name).as_deref(),
            Some(hash)
        );
        let other = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        let multi = format!("# comments\n{hash}  other.zip\n{other}  {name}\n");
        assert_eq!(parse_sha256_checksum(&multi, name).as_deref(), Some(other));
        assert_eq!(
            parse_sha256_checksum(&format!("{hash}  other.zip\n"), name),
            None
        );
        assert_eq!(parse_sha256_checksum("not a checksum", name), None);
    }

    #[test]
    fn checksum_asset_names_are_discovered_only_for_expected_files() {
        let zip = "Palingenesis-win64-v0.1.0-preview.6.zip";
        assert!(is_checksum_asset(
            zip,
            "Palingenesis-win64-v0.1.0-preview.6.zip.sha256"
        ));
        assert!(is_checksum_asset(zip, "SHA256SUMS.txt"));
        assert!(is_checksum_asset(zip, "SHA256SUMS"));
        assert!(is_checksum_asset(zip, "checksums.txt"));
        assert!(!is_checksum_asset(zip, "readme.txt"));
        assert!(!is_checksum_asset(zip, "other.zip.sha256"));
        assert!(!is_checksum_asset(
            zip,
            "Palingenesis-win64-v0.1.0-preview.6.zip.asc"
        ));
    }

    #[test]
    fn gitee_release_parses_assets_and_companion_checksum() {
        let json = r#"[{
                "tag_name":"v0.1.0-preview.99",
                "name":"Palingenesis v0.1.0-preview.99",
                "body":"gitee notes",
                "prerelease":true,
                "assets":[
                    {"name":"readme.txt","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/readme.txt"},
                    {"name":"Palingenesis-win64-v0.1.0-preview.99.zip","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip","size":1234},
                    {"name":"Palingenesis-win64-v0.1.0-preview.99.zip.sha256","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip.sha256"},
                    {"name":"SHA256SUMS.txt","browser_download_url":"https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/SHA256SUMS.txt"}
                ]
            }]"#;
        let outcome = select_release(UpdateSource::Gitee, json, UpdateChannel::Preview).unwrap();
        let CheckOutcome::Newer(rel) = outcome else {
            panic!("expected Newer")
        };
        assert_eq!(rel.name, "Palingenesis v0.1.0-preview.99");
        assert_eq!(rel.body, "gitee notes");
        assert_eq!(
            rel.asset_name.as_deref(),
            Some("Palingenesis-win64-v0.1.0-preview.99.zip")
        );
        assert_eq!(
            rel.asset_url.as_deref(),
            Some("https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip")
        );
        assert_eq!(rel.asset_size, Some(1234));
        assert_eq!(rel.asset_digest, None);
        assert_eq!(
            rel.checksum_url.as_deref(),
            Some("https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip.sha256")
        );
        assert!(rel.can_auto_download(UpdateSource::Gitee));
        assert!(!rel.can_auto_download(UpdateSource::GitHub));

        let stable = select_release(UpdateSource::Gitee, json, UpdateChannel::Stable).unwrap();
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }

    #[test]
    fn gitee_sha256sums_and_checksums_txt_are_discovered() {
        let json = r#"[{
            "tag_name":"v0.1.0-preview.99",
            "name":"Palingenesis v0.1.0-preview.99",
            "body":"",
            "prerelease":true,
            "assets":[
                {"name":"Palingenesis-win64-v0.1.0-preview.99.zip","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip"},
                {"name":"SHA256SUMS.txt","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/SHA256SUMS.txt"}
            ]
        }]"#;
        let CheckOutcome::Newer(rel) =
            select_release(UpdateSource::Gitee, json, UpdateChannel::Preview).unwrap()
        else {
            panic!("expected Newer");
        };
        assert!(rel
            .checksum_url
            .as_deref()
            .is_some_and(|u| u.ends_with("/SHA256SUMS.txt")));
        assert!(rel.can_auto_download(UpdateSource::Gitee));
    }

    #[test]
    fn gitee_release_without_checksum_requires_manual_download() {
        let json = r#"[{
            "tag_name":"v0.1.0-preview.99",
            "name":"Palingenesis v0.1.0-preview.99",
            "body":"",
            "prerelease":true,
            "assets":[
                {"name":"Palingenesis-win64-v0.1.0-preview.99.zip","browser_download_url":"https://gitee.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip"}
            ]
        }]"#;
        let CheckOutcome::Newer(rel) =
            select_release(UpdateSource::Gitee, json, UpdateChannel::Preview).unwrap()
        else {
            panic!("expected Newer");
        };
        assert!(!rel.can_auto_download(UpdateSource::Gitee));
        let err = resolve_expected_digest(UpdateSource::Gitee, &rel).unwrap_err();
        assert!(err.contains("Gitee"), "{err}");
    }

    #[test]
    fn expected_digest_uses_valid_digest_before_checksum() {
        let rel = ReleaseInfo {
            asset_digest: Some(
                "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789".into(),
            ),
            checksum_url: Some(
                "https://gitee.com/RainTinged/Palingenesis/releases/download/v1/nope".into(),
            ),
            ..Default::default()
        };
        assert_eq!(
            resolve_expected_digest(UpdateSource::Gitee, &rel).unwrap(),
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
        let bad = ReleaseInfo {
            asset_digest: Some("sha256:short".into()),
            ..Default::default()
        };
        assert!(resolve_expected_digest(UpdateSource::GitHub, &bad).is_err());
    }

    #[test]
    fn github_notice_links_stay_on_github_releases() {
        let newer = UpdateNotice {
            source: UpdateSource::GitHub,
            channel: UpdateChannel::Preview,
            outcome: Ok(CheckOutcome::Newer(ReleaseInfo {
                tag: "v0.1.0".into(),
                ..Default::default()
            })),
        };
        assert_eq!(
            newer.open_url().as_deref(),
            Some("https://github.com/RainTinged/Palingenesis/releases/tag/v0.1.0")
        );
        assert_eq!(newer.channel_label(), "GitHub · 测试版（Preview）");
        let up_to_date = UpdateNotice {
            source: UpdateSource::GitHub,
            channel: UpdateChannel::Stable,
            outcome: Ok(CheckOutcome::NoRelease),
        };
        assert_eq!(
            up_to_date.open_url().as_deref(),
            Some("https://github.com/RainTinged/Palingenesis/releases")
        );
    }

    #[test]
    fn version_order_handles_preview_and_stable() {
        let p1 = Version::parse("v0.1.0-preview.1").unwrap();
        let p2 = Version::parse("v0.1.0-preview.2").unwrap();
        let stable = Version::parse("v0.1.0").unwrap();
        assert!(p2.key() > p1.key());
        assert!(stable.key() > p2.key());
        assert!(Version::parse("v0.1.0-preview").is_none());
        assert!(Version::parse("v0.1.0-other.1").is_none());
    }

    fn sample_releases() -> &'static str {
        r#"[
            {"tag_name":"v0.1.0-preview.1","name":"Preview 1","body":"preview 1 notes","prerelease":true,"draft":false},
            {"tag_name":"v0.1.0-preview.2","name":"Preview 2","body":"preview 2 notes","prerelease":true,"draft":false},
            {"tag_name":"v0.1.0","name":"Stable 1","body":"stable notes","prerelease":false,"draft":false},
            {"tag_name":"v0.2.0","name":"Draft","body":"draft","prerelease":false,"draft":true}
        ]"#
    }

    #[test]
    fn stable_channel_only_accepts_non_prerelease_and_preview_accepts_newest() {
        let stable = select_release(
            UpdateSource::GitHub,
            sample_releases(),
            UpdateChannel::Stable,
        )
        .unwrap();
        match stable {
            CheckOutcome::Newer(rel) => assert_eq!(rel.tag, "v0.1.0"),
            other => panic!("stable channel picked {other:?}"),
        }

        // 预览通道应跳过 draft，并取到最新的稳定版 0.1.0。
        let preview = select_release(
            UpdateSource::GitHub,
            sample_releases(),
            UpdateChannel::Preview,
        )
        .unwrap();
        match preview {
            CheckOutcome::Newer(rel) => assert_eq!(rel.tag, "v0.1.0"),
            other => panic!("preview channel picked {other:?}"),
        }
    }

    #[test]
    fn preview_channel_reports_up_to_date_when_latest_is_current() {
        let json = r#"[{"tag_name":"v0.1.0-preview.6","name":"Preview 6","body":"","prerelease":true,"draft":false}]"#;
        let outcome = select_release(UpdateSource::GitHub, json, UpdateChannel::Preview).unwrap();
        assert!(matches!(outcome, CheckOutcome::UpToDate(_)));
        let stable = select_release(UpdateSource::GitHub, json, UpdateChannel::Stable).unwrap();
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }

    #[test]
    fn malformed_and_non_array_json_are_reported_cleanly() {
        let bad =
            select_release(UpdateSource::GitHub, "{not json", UpdateChannel::Preview).unwrap_err();
        assert!(bad.contains("无法解析"), "{bad}");
        let shape = select_release(UpdateSource::GitHub, "{}", UpdateChannel::Preview).unwrap_err();
        assert!(shape.contains("格式异常"), "{shape}");
        let gitee_bad =
            select_release(UpdateSource::Gitee, "{not json", UpdateChannel::Preview).unwrap_err();
        assert!(
            gitee_bad.contains("Gitee") && gitee_bad.contains("无法解析"),
            "{gitee_bad}"
        );
    }

    #[test]
    fn empty_release_list_is_no_release_but_bad_tags_are_an_error() {
        assert!(matches!(
            select_release(UpdateSource::GitHub, "[]", UpdateChannel::Preview).unwrap(),
            CheckOutcome::NoRelease
        ));
        assert!(matches!(
            select_release(UpdateSource::Gitee, "[]", UpdateChannel::Preview).unwrap(),
            CheckOutcome::NoRelease
        ));
        let bad = select_release(
            UpdateSource::GitHub,
            r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#,
            UpdateChannel::Preview,
        )
        .unwrap_err();
        assert!(bad.contains("版本号都无法识别"), "{bad}");
        let gitee_bad = select_release(
            UpdateSource::Gitee,
            r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#,
            UpdateChannel::Preview,
        )
        .unwrap_err();
        assert!(gitee_bad.contains("Gitee"), "{gitee_bad}");
    }

    #[test]
    fn curl_failures_map_to_specific_messages() {
        assert!(curl_error_text(UpdateSource::GitHub, Some(6)).contains("DNS"));
        assert!(curl_error_text(UpdateSource::GitHub, Some(7)).contains("无法连接 GitHub"));
        assert!(curl_error_text(UpdateSource::Gitee, Some(6)).contains("Gitee"));
        assert!(curl_error_text(UpdateSource::Gitee, Some(7)).contains("无法连接 Gitee"));
        assert!(curl_error_text(UpdateSource::GitHub, Some(28)).contains("超时"));
        assert!(curl_error_text(UpdateSource::Gitee, Some(35)).contains("HTTPS"));
        assert!(curl_error_text(UpdateSource::GitHub, Some(99)).contains("退出码 99"));
        assert!(curl_error_text(UpdateSource::Gitee, None).contains("异常退出"));
    }

    #[test]
    fn http_failures_map_to_readable_messages() {
        assert!(
            github_http_error(403, r#"{"message":"API rate limit exceeded"}"#)
                .contains("请求次数已达上限")
        );
        assert!(github_http_error(429, "{}").contains("请求次数已达上限"));
        assert!(github_http_error(404, "{}").contains("HTTP 404"));
        assert!(github_http_error(502, "{}").contains("暂时不可用"));
        let plain = github_http_error(400, r#"{"message":"bad request detail"}"#);
        assert!(plain.contains("bad request detail"));

        assert!(
            gitee_http_error(403, r#"{"message":"rate limit exceeded"}"#)
                .contains("Gitee API 请求次数已达上限")
        );
        assert!(gitee_http_error(404, "{}").contains("找不到 Gitee Releases"));
        assert!(gitee_http_error(503, "{}").contains("Gitee 服务暂时不可用"));
        let gitee_plain = gitee_http_error(400, r#"{"error":"bad gitee request"}"#);
        assert!(gitee_plain.contains("Gitee Releases 请求失败"));
        assert!(gitee_plain.contains("bad gitee request"));
    }

    #[test]
    fn curl_status_marker_is_parsed_without_losing_body() {
        let raw = "{\"ok\":true}\n__PALINGENESIS_HTTP__:200";
        let (status, body) = split_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "{\"ok\":true}");
        assert!(split_http_response("{}")
            .unwrap_err()
            .contains("没有 HTTP 状态码"));
    }

    #[test]
    fn overlay_copy_replaces_program_files_but_keeps_user_drivers_and_can_rollback() {
        let base = std::env::temp_dir().join(format!("pal-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let pkg = base.join("pkg");
        let dest = base.join("dest");
        let backup = base.join("backup");
        std::fs::create_dir_all(pkg.join("Tools")).unwrap();
        std::fs::create_dir_all(pkg.join("Drivers").join("User")).unwrap();
        std::fs::create_dir_all(dest.join("Tools")).unwrap();
        std::fs::create_dir_all(dest.join("Drivers").join("User")).unwrap();
        std::fs::write(pkg.join("palingenesis.exe"), b"new").unwrap();
        std::fs::write(pkg.join("Tools").join("t.txt"), b"new-tool").unwrap();
        std::fs::write(
            pkg.join("Drivers").join("User").join("mine.inf"),
            b"new-user",
        )
        .unwrap();
        std::fs::write(dest.join("palingenesis.exe"), b"old").unwrap();
        std::fs::write(dest.join("Tools").join("t.txt"), b"old-tool").unwrap();
        std::fs::write(
            dest.join("Drivers").join("User").join("mine.inf"),
            b"my-own",
        )
        .unwrap();
        backup_overlay(&pkg, &dest, &backup, std::path::Path::new("")).unwrap();
        copy_overlay(&pkg, &dest, std::path::Path::new("")).unwrap();
        assert_eq!(
            std::fs::read(dest.join("palingenesis.exe")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(dest.join("Tools").join("t.txt")).unwrap(),
            b"new-tool"
        );
        assert_eq!(
            std::fs::read(dest.join("Drivers").join("User").join("mine.inf")).unwrap(),
            b"my-own"
        );
        assert_eq!(
            std::fs::read(backup.join("palingenesis.exe")).unwrap(),
            b"old"
        );
        restore_overlay(&backup, &dest).unwrap();
        assert_eq!(
            std::fs::read(dest.join("palingenesis.exe")).unwrap(),
            b"old"
        );
        assert_eq!(
            std::fs::read(dest.join("Tools").join("t.txt")).unwrap(),
            b"old-tool"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_update_files_rolls_back_when_new_exe_cannot_start() {
        let base =
            std::env::temp_dir().join(format!("pal-update-rollback-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let pkg = base.join("pkg");
        let dest = base.join("dest");
        std::fs::create_dir_all(pkg.join("Tools")).unwrap();
        std::fs::create_dir_all(dest.join("Tools")).unwrap();
        std::fs::write(pkg.join("palingenesis.exe"), b"not-a-pe").unwrap();
        std::fs::write(dest.join("palingenesis.exe"), b"old-not-a-pe").unwrap();
        std::fs::write(pkg.join("Tools").join("t.txt"), b"new-tool").unwrap();
        std::fs::write(dest.join("Tools").join("t.txt"), b"old-tool").unwrap();
        let r = apply_update_files(999_999, &dest, &pkg);
        assert!(r.is_err());
        assert_eq!(
            std::fs::read(dest.join("palingenesis.exe")).unwrap(),
            b"old-not-a-pe"
        );
        assert_eq!(
            std::fs::read(dest.join("Tools").join("t.txt")).unwrap(),
            b"old-tool"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn release_asset_is_selected_from_assets_array() {
        let json = r#"[{"tag_name":"v0.1.0-preview.99","name":"Preview 2","body":"notes","prerelease":true,"draft":false,"assets":[{"name":"readme.txt","browser_download_url":"https://example.invalid/readme.txt","digest":"sha256:abc","size":3},{"name":"Palingenesis-win64-v0.1.0-preview.99.zip","browser_download_url":"https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip","digest":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size":1234}]}]"#;
        let outcome = select_release(UpdateSource::GitHub, json, UpdateChannel::Preview).unwrap();
        let CheckOutcome::Newer(rel) = outcome else {
            panic!("expected Newer")
        };
        assert_eq!(
            rel.asset_name.as_deref(),
            Some("Palingenesis-win64-v0.1.0-preview.99.zip")
        );
        assert_eq!(rel.asset_size, Some(1234));
        assert_eq!(rel.asset_digest.as_deref().map(|s| s.len()), Some(64));
        assert!(rel
            .asset_url
            .as_deref()
            .unwrap()
            .starts_with("https://github.com/RainTinged/Palingenesis/releases/download/"));
    }

    #[test]
    #[ignore = "需要网络下载 30MB 的正式发布资产"]
    fn live_download_published_zip_verifies_sha256() {
        let json = fetch_releases_json(UpdateSource::GitHub).expect("GitHub API 可访问");
        let out = select_release(UpdateSource::GitHub, &json, UpdateChannel::Preview)
            .expect("解析 Release");
        let rel = match out {
            CheckOutcome::UpToDate(r) | CheckOutcome::Newer(r) => r,
            _ => panic!("no Release"),
        };
        assert!(rel.asset_url.is_some() && rel.asset_digest.is_some());
        let path =
            download_and_verify(UpdateSource::GitHub, &rel, |_, _, _| {}).expect("下载并校验成功");
        let meta = std::fs::metadata(&path).expect("下载的文件存在");
        assert_eq!(Some(meta.len()), rel.asset_size);
        std::fs::remove_file(&path).ok();
    }
    #[test]
    #[ignore = "需要网络访问 GitHub API"]
    fn live_github_releases_check_sees_current_release() {
        let json = fetch_releases_json(UpdateSource::GitHub).expect("GitHub API 应可访问");
        let preview = select_release(UpdateSource::GitHub, &json, UpdateChannel::Preview)
            .expect("解析 Release 列表");
        match preview {
            CheckOutcome::UpToDate(rel) => assert_eq!(rel.tag, crate::APP_VERSION_TAG),
            other => panic!("preview channel 意外结果：{other:?}"),
        }
        let stable = select_release(UpdateSource::GitHub, &json, UpdateChannel::Stable)
            .expect("解析 Release 列表");
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }

    #[test]
    #[ignore = "需要网络访问 Gitee API，且 Gitee 已上传当前 Preview Release"]
    fn live_gitee_releases_check_sees_current_release() {
        let json = fetch_releases_json(UpdateSource::Gitee).expect("Gitee API 应可访问");
        let preview = select_release(UpdateSource::Gitee, &json, UpdateChannel::Preview)
            .expect("解析 Gitee Release 列表");
        match preview {
            CheckOutcome::UpToDate(rel) => {
                assert_eq!(rel.tag, crate::APP_VERSION_TAG);
                assert!(rel.asset_url.is_some());
                assert!(rel.can_auto_download(UpdateSource::Gitee));
                assert!(!rel.can_auto_download(UpdateSource::GitHub));
            }
            CheckOutcome::Newer(rel) => {
                assert!(rel
                    .asset_url
                    .as_deref()
                    .is_some_and(|u| UpdateSource::Gitee.allows_asset_url(u)));
            }
            other => panic!("Gitee preview channel 意外结果：{other:?}"),
        }
        let stable = select_release(UpdateSource::Gitee, &json, UpdateChannel::Stable)
            .expect("解析 Gitee Release 列表");
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }

    #[test]
    #[ignore = "需要网络从 Gitee 下载约 30MB 的更新资产并通过校验和附件验证"]
    fn live_gitee_download_published_zip_verifies_checksum_asset() {
        let json = fetch_releases_json(UpdateSource::Gitee).expect("Gitee API 可访问");
        let out = select_release(UpdateSource::Gitee, &json, UpdateChannel::Preview)
            .expect("解析 Gitee Release");
        let rel = match out {
            CheckOutcome::UpToDate(r) | CheckOutcome::Newer(r) => r,
            _ => panic!("no Gitee Release"),
        };
        assert!(rel.can_auto_download(UpdateSource::Gitee));
        let path = download_and_verify(UpdateSource::Gitee, &rel, |_, _, _| {})
            .expect("从 Gitee 下载并校验成功");
        let meta = std::fs::metadata(&path).expect("下载的文件存在");
        assert!(meta.len() > 0);
        if let Some(expected) = rel.asset_size {
            assert_eq!(meta.len(), expected);
        }
        std::fs::remove_file(&path).ok();
    }

    fn helper_temp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pal-update-helper-test-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|t| t.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_update_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(file);
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn helper_zip_extract_reports_progress_and_writes_files() {
        let base = helper_temp("extract");
        let zip = base.join("update.zip");
        let hello: &[u8] = b"hello";
        let big_vec = vec![7u8; 4096];
        let big: &[u8] = big_vec.as_slice();
        write_update_zip(&zip, &[("Pkg/a.txt", hello), ("Pkg/sub/b.bin", big)]);
        let stage = base.join("stage");
        let shared = Arc::new(Mutex::new(UpdateHelperProgress::new()));
        extract_update_zip_with_progress(&zip, &stage, &shared).unwrap();
        assert_eq!(std::fs::read(stage.join("Pkg/a.txt")).unwrap(), hello);
        assert_eq!(std::fs::read(stage.join("Pkg/sub/b.bin")).unwrap(), big);
        let p = shared.lock().unwrap();
        assert_eq!(p.stage, UpdateHelperStage::Extracting);
        assert!(p.pct >= 29.9, "pct={}", p.pct);
        assert!(p.detail.starts_with("正在解压更新包"), "{}", p.detail);
        drop(p);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn helper_file_list_skips_user_drivers() {
        let base = helper_temp("collect");
        std::fs::create_dir_all(base.join("Drivers").join("User")).unwrap();
        std::fs::create_dir_all(base.join("Drivers").join("Builtin")).unwrap();
        std::fs::write(base.join("Drivers").join("User").join("mine.inf"), b"x").unwrap();
        std::fs::write(base.join("Drivers").join("Builtin").join("a.bin"), b"abc").unwrap();
        std::fs::write(base.join("palingenesis.exe"), b"exe").unwrap();
        let files = collect_update_files(&base).unwrap();
        assert!(files
            .iter()
            .any(|(r, _)| r == &std::path::PathBuf::from("palingenesis.exe")));
        assert!(files.iter().any(|(r, _)| r
            == &std::path::PathBuf::from("Drivers")
                .join("Builtin")
                .join("a.bin")));
        assert!(!files.iter().any(|(r, _)| r.starts_with("Drivers\\User")));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn helper_job_succeeds_and_reports_done() {
        let base = helper_temp("job-ok");
        let dest = base.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("palingenesis.exe"), b"old-exe").unwrap();
        std::fs::write(dest.join("old.txt"), b"old-file").unwrap();
        let new_exe = std::fs::read(palingenesis_core::system32("where.exe")).unwrap();
        let zip = base.join("update.zip");
        write_update_zip(
            &zip,
            &[
                ("Pkg/palingenesis.exe", new_exe.as_slice()),
                ("Pkg/new.txt", b"new-file"),
            ],
        );
        let shared = Arc::new(Mutex::new(UpdateHelperProgress::new()));
        update_helper_job(&shared, 987_654_321, &dest, &zip).unwrap();
        assert!(dest.join("palingenesis.exe").is_file());
        assert_eq!(std::fs::read(dest.join("new.txt")).unwrap(), b"new-file");
        let p = shared.lock().unwrap();
        assert_eq!(p.stage, UpdateHelperStage::Done);
        assert_eq!(p.pct, 100.0);
        assert!(p.error.is_none());
        drop(p);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn helper_job_rolls_back_when_new_exe_cannot_start() {
        let base = helper_temp("job-fail");
        let dest = base.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("palingenesis.exe"), b"old-exe").unwrap();
        std::fs::write(dest.join("old.txt"), b"old-file").unwrap();
        let zip = base.join("update.zip");
        write_update_zip(
            &zip,
            &[
                ("Pkg/palingenesis.exe", b"not-a-pe"),
                ("Pkg/old.txt", b"new-file"),
            ],
        );
        let shared = Arc::new(Mutex::new(UpdateHelperProgress::new()));
        assert!(update_helper_job(&shared, 987_654_322, &dest, &zip).is_err());
        assert_eq!(
            std::fs::read(dest.join("palingenesis.exe")).unwrap(),
            b"old-exe"
        );
        assert_eq!(std::fs::read(dest.join("old.txt")).unwrap(), b"old-file");
        let p = shared.lock().unwrap();
        assert_eq!(p.stage, UpdateHelperStage::Failed);
        assert!(p.rolled_back);
        assert!(p.error.as_deref().unwrap_or("").contains("回滚"));
        drop(p);
        let _ = std::fs::remove_dir_all(base);
    }
}
