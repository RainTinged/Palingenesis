//! 软件更新：GitHub Releases 检查 → 按通道选版 → 下载 zip + SHA-256 校验 →
//! staging 解压 → `--apply-update` 助手等旧进程退出后替换并保留用户文件，失败回滚。

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const REPO_PATH: &str = "RainTinged/Palingenesis";
const RELEASES_API: &str = "https://api.github.com/repos/RainTinged/Palingenesis/releases?per_page=100";
const RELEASES_PAGE: &str = "https://github.com/RainTinged/Palingenesis/releases";
const HTTP_STATUS_MARKER: &str = "\n__PALINGENESIS_HTTP__:";
static CHECKING: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_CANCEL: AtomicBool = AtomicBool::new(false);

/// 下载中「取消下载」按钮调用。
pub(crate) fn cancel_update_download() {
    DOWNLOAD_CANCEL.store(true, Ordering::SeqCst);
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateChannel {
    Stable,
    Preview,
}

impl UpdateChannel {
    pub(crate) fn from_dd_index(i: usize) -> Self {
        if i == 0 { Self::Stable } else { Self::Preview }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stable => "正式版",
            Self::Preview => "测试版（Preview）",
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
        if nums.next().is_some() { return None; }
        let preview = match pre {
            None => None,
            Some(p) => Some(p.strip_prefix("preview.")?.parse().ok()?),
        };
        Some(Self { major, minor, patch, preview })
    }

    fn key(&self) -> (u64, u64, u64, u8, u64) {
        // 同版本号时正式版（1）比 preview（0）新。
        (self.major, self.minor, self.patch, self.preview.is_none() as u8, self.preview.unwrap_or(0))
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
}

#[derive(Clone, Debug)]
pub(crate) enum CheckOutcome {
    Newer(ReleaseInfo),
    UpToDate(ReleaseInfo),
    NoRelease,
    Downloading { release: ReleaseInfo, downloaded: u64, total: u64, speed: u64 },
    DownloadReady { release: ReleaseInfo, zip_path: String },
}

/// 更新检查完成后的弹窗数据（线程 → 主线程，经 WM_APP_UPDATE_DONE 传递）。
#[derive(Clone, Debug)]
pub(crate) struct UpdateNotice {
    pub(crate) channel: UpdateChannel,
    pub(crate) outcome: Result<CheckOutcome, String>,
}

impl UpdateNotice {
    pub(crate) fn open_url(&self) -> String {
        match &self.outcome {
            Ok(CheckOutcome::Newer(rel)) => release_url(rel),
            _ => RELEASES_PAGE.to_string(),
        }
    }
}

fn select_release(json: &str, channel: UpdateChannel) -> Result<CheckOutcome, String> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))
        .ok_or_else(|| "当前程序的版本号不是可比较的 SemVer".to_string())?;
    let data: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("GitHub 返回内容无法解析：{e}"))?;
    let items = data.as_array().ok_or_else(|| "GitHub Releases 返回格式异常".to_string())?;
    let mut best: Option<(Version, ReleaseInfo)> = None;
    let mut seen_release = 0usize;
    let mut parsed_tags = 0usize;
    for item in items {
        if item.get("draft").and_then(serde_json::Value::as_bool).unwrap_or(false) {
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
            let asset = item
                .get("assets")
                .and_then(serde_json::Value::as_array)
                .and_then(|arr| {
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
            best = Some((ver, ReleaseInfo {
                tag: tag.to_string(), name, body, asset_name, asset_url, asset_digest, asset_size,
            }));
        }
    }
    if best.is_none() && seen_release > 0 && parsed_tags == 0 {
        return Err("GitHub 上的 Release 版本号都无法识别，无法比较版本。".to_string());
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

fn release_url(rel: &ReleaseInfo) -> String {
    format!("https://github.com/{REPO_PATH}/releases/tag/{}", rel.tag)
}


/// curl 失败时按退出码给出可执行的下一步提示（不改系统代理/证书，只解释原因）。
fn curl_error_text(code: Option<i32>) -> String {
    match code {
        Some(6) => "无法解析 GitHub 域名（DNS 失败）。请检查网络连接后重试。".to_string(),
        Some(7) => "无法连接 GitHub。请检查网络连接、代理或防火墙设置后重试。".to_string(),
        Some(28) => "连接 GitHub 超时。请检查网络后重试。".to_string(),
        Some(35 | 51 | 52 | 53 | 54 | 58 | 59 | 60 | 66 | 77 | 83 | 90 | 91) => {
            "无法建立安全的 HTTPS 连接。请检查系统时间、证书或代理设置后重试。".to_string()
        }
        Some(code) => format!("无法连接 GitHub Releases（curl 退出码 {code}）。请检查网络后重试。"),
        None => "更新检查进程异常退出。请稍后重试。".to_string(),
    }
}

/// GitHub API 返回非 200 时的可读错误（限流、404、5xx 等）。
fn github_http_error(status: u16, body: &str) -> String {
    let api_message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(serde_json::Value::as_str).map(str::to_string));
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
        Some(m) if !m.trim().is_empty() => format!("GitHub Releases 请求失败（HTTP {status}）：{}", m.trim()),
        _ => format!("GitHub Releases 请求失败（HTTP {status}）。"),
    }
}

/// curl `--write-out` 在正文后追加的分隔标记。
fn split_http_response(raw: &str) -> Result<(u16, &str), String> {
    let Some((body, status_text)) = raw.rsplit_once(HTTP_STATUS_MARKER) else {
        return Err("GitHub 返回中没有 HTTP 状态码，无法判断结果。".to_string());
    };
    let status = status_text
        .trim()
        .parse::<u16>()
        .map_err(|_| "GitHub 返回的 HTTP 状态码无效。".to_string())?;
    Ok((status, body))
}

fn fetch_releases_json() -> Result<String, String> {
    let curl = palingenesis_core::system32("curl.exe");
    if !std::path::Path::new(&curl).is_file() {
        return Err("当前系统没有 curl.exe，无法在线检查更新".to_string());
    }
    let mut cmd = std::process::Command::new(&curl);
    palingenesis_core::hide_console(&mut cmd);
    let status_fmt = format!("{HTTP_STATUS_MARKER}%{{http_code}}");
    let out = cmd
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--ssl-no-revoke",
            "--max-time",
            "20",
            "--connect-timeout",
            "8",
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
            "--user-agent",
            "Palingenesis-UpdateChecker",
        ])
        .arg("--write-out")
        .arg(&status_fmt)
        .arg(RELEASES_API)
        .output()
        .map_err(|e| format!("无法启动更新检查：{e}"))?;
    let code = out.status.code();
    if !out.status.success() {
        return Err(curl_error_text(code));
    }
    let raw = String::from_utf8(out.stdout).map_err(|_| "GitHub 返回内容不是 UTF-8".to_string())?;
    let (status, body) = split_http_response(&raw)?;
    if status != 200 {
        return Err(github_http_error(status, body));
    }
    Ok(body.to_string())
}

/// 点击「检查更新」时调用：后台线程读 GitHub Releases，结果经 WM_APP_UPDATE_DONE 回传主线程。
/// 返回 false 表示上一次检查还在进行，本次没有重复发起。
pub(super) fn request_update_check(hwnd: HWND, channel: UpdateChannel) -> bool {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return false;
    }
    let owner = hwnd.0 as isize;
    struct ResetOnDrop;
    impl Drop for ResetOnDrop {
        fn drop(&mut self) {
            CHECKING.store(false, Ordering::SeqCst);
        }
    }
    std::thread::spawn(move || {
        let _reset = ResetOnDrop;
        let outcome = fetch_releases_json().and_then(|json| select_release(&json, channel));
        match &outcome {
            Ok(out) => palingenesis_core::log::info(
                "update",
                &format!("检查更新：{} → {:?}", channel.label(), out),
            ),
            Err(e) => palingenesis_core::log::warn(
                "update",
                &format!("检查更新失败：{} → {e}", channel.label()),
            ),
        }
        let notice = UpdateNotice { channel, outcome };
        let ptr = Box::into_raw(Box::new(notice));
        let hwnd = HWND(owner as *mut _);
        let posted = unsafe { PostMessageW(hwnd, WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(ptr as isize)) };
        if posted.is_err() {
            // 窗口已关闭等情况下 PostMessageW 失败：释放交接给主线程的所有权。
            unsafe { drop(Box::from_raw(ptr)); }
        }
    });
    true
}

/// QA：仅 debug 构建。生成“检查更新”弹窗的各种真实文案状态，供逐条截图验收。
#[cfg(debug_assertions)]
pub(crate) fn qa_update_notice(scenario: &str) -> Option<UpdateNotice> {
    let preview = UpdateChannel::Preview;
    let stable = UpdateChannel::Stable;
    let rel = |tag: &str, name: &str, body: &str| ReleaseInfo {
        tag: tag.to_string(),
        name: name.to_string(),
        body: body.to_string(),
        ..Default::default()
    };
    let ok = |channel: UpdateChannel, outcome: CheckOutcome| {
        Some(UpdateNotice { channel, outcome: Ok(outcome) })
    };
    let err = |channel: UpdateChannel, e: String| Some(UpdateNotice { channel, outcome: Err(e) });
    match scenario {
        "uptodate-preview" | "uptodate" => ok(
            preview,
            CheckOutcome::UpToDate(rel(crate::APP_VERSION_TAG, "Palingenesis Preview 1", "")),
        ),
        "uptodate-stable" => ok(
            stable,
            CheckOutcome::UpToDate(rel("v0.0.9", "Palingenesis v0.0.9", "")),
        ),
        "newer-preview" | "newer" => ok(
            preview,
            CheckOutcome::Newer(rel(
                "v0.1.0-preview.2",
                "Palingenesis v0.1.0 Preview 2",
                "- 更新结果改为软件同风格的自绘弹窗\n- 修复关于页的 GitHub 链接",
            )),
        ),
        "newer-long" => ok(
            preview,
            CheckOutcome::Newer(rel(
                "v0.1.0-preview.3",
                "Palingenesis v0.1.0 Preview 3",
                "更新内容\n\n- 更新检查结果改为软件同风格的自绘弹窗\n- 修复关于页的 GitHub 链接\n- 补齐网络和 HTTP 错误提示\n- 更新通道改为可保存设置\n- 添加长更新日志的截断提示\n- 优化弹窗左右对齐\n- 其他稳定性修复\n- 还有更多内容没有显示",
            )),
        ),
        "newer-stable" => ok(
            stable,
            CheckOutcome::Newer(rel(
                "v0.1.0",
                "Palingenesis v0.1.0",
                "- 正式版：更新检查与体验修复\n- 支持从测试版通道升级",
            )),
        ),
        "none-preview" | "none" => ok(preview, CheckOutcome::NoRelease),
        "none-stable" => ok(stable, CheckOutcome::NoRelease),
        "err-dns" => err(preview, curl_error_text(Some(6))),
        "err-connect" | "error" => err(preview, curl_error_text(Some(7))),
        "err-timeout" => err(preview, curl_error_text(Some(28))),
        "err-tls" => err(preview, curl_error_text(Some(35))),
        "err-curl" => err(preview, curl_error_text(Some(99))),
        "err-exitnone" => err(preview, curl_error_text(None)),
        "err-nocurl" => err(preview, "当前系统没有 curl.exe，无法在线检查更新".to_string()),
        "err-spawn" => err(preview, "无法启动更新检查：系统找不到指定的文件。 (os error 2)".to_string()),
        "err-ratelimit" => err(preview, github_http_error(403, r#"{"message":"API rate limit exceeded"}"#)),
        "err-429" => err(preview, github_http_error(429, "{}")),
        "err-404" => err(preview, github_http_error(404, "{}")),
        "err-502" => err(preview, github_http_error(502, "{}")),
        "err-http-msg" => err(preview, github_http_error(400, r#"{"message":"Bad credentials"}"#)),
        "err-http" => err(preview, github_http_error(400, "{}")),
        "err-nostatus" => err(preview, split_http_response("{}").unwrap_err()),
        "err-badstatus" => err(
            preview,
            split_http_response(&format!("{{}}{HTTP_STATUS_MARKER}abc")).unwrap_err(),
        ),
        "err-utf8" => err(preview, "GitHub 返回内容不是 UTF-8".to_string()),
        "err-json" => err(preview, select_release("{not json", preview).unwrap_err()),
        "err-nonarray" => err(preview, select_release("{}", preview).unwrap_err()),
        "err-badversion" => err(preview, "当前程序的版本号不是可比较的 SemVer".to_string()),
        "err-tags" => err(
            preview,
            select_release(
                r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#,
                preview,
            )
            .unwrap_err(),
        ),
        _ => None,
    }
}


/// 第 2 步：下载更新 zip，并校验 GitHub API 提供的 SHA-256。
fn download_and_verify(
    rel: &ReleaseInfo,
    mut progress: impl FnMut(u64, u64, u64),
) -> Result<String, String> {
    let url = rel
        .asset_url
        .as_deref()
        .ok_or_else(|| "该 Release 没有找到适合当前版本的 zip 更新包。".to_string())?;
    if !url.starts_with("https://github.com/RainTinged/Palingenesis/releases/download/") {
        return Err("更新包下载地址不在本仓库的 GitHub Release 下，已拒绝下载。".to_string());
    }
    let expected = rel
        .asset_digest
        .as_deref()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            "该 Release 没有可用的 SHA-256 摘要，无法自动下载校验；请打开 GitHub Release 手动下载。".to_string()
        })?;
    let curl = palingenesis_core::system32("curl.exe");
    if !std::path::Path::new(&curl).is_file() {
        return Err("当前系统没有 curl.exe，无法下载更新包。".to_string());
    }
    let raw_name = rel.asset_name.as_deref().unwrap_or("Palingenesis-update.zip");
    let name = std::path::Path::new(raw_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.ends_with(".zip") && !n.contains(char::is_whitespace))
        .unwrap_or("Palingenesis-update.zip");
    let tag = rel
        .tag
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect::<String>();
    let dir = std::env::temp_dir().join("Palingenesis").join("update").join(tag);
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
        if let Some(status) = child.try_wait().map_err(|e| format!("等待更新下载失败：{e}"))? {
            let output = child.wait_with_output().map_err(|e| format!("读取更新下载结果失败：{e}"))?;
            let http = String::from_utf8_lossy(&output.stdout).trim().parse::<u16>().unwrap_or(0);
            if !status.success() {
                let _ = std::fs::remove_file(&part);
                return Err(curl_error_text(status.code()));
            }
            if http != 200 {
                let _ = std::fs::remove_file(&part);
                return Err(format!("下载更新包失败（HTTP {http}）。"));
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if let Some(want) = rel.asset_size {
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if got != want {
            let _ = std::fs::remove_file(&part);
            return Err(format!("更新包大小不匹配：期望 {want} 字节，实际 {got} 字节。"));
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
pub(super) fn start_update_download(hwnd: HWND, channel: UpdateChannel, rel: ReleaseInfo) -> bool {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        return false;
    }
    DOWNLOAD_CANCEL.store(false, Ordering::SeqCst);
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let reporter = |downloaded: u64, total: u64, speed: u64| {
            let notice = UpdateNotice {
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
            let posted = unsafe { PostMessageW(hwnd, WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(ptr as isize)) };
            if posted.is_err() {
                unsafe { drop(Box::from_raw(ptr)); }
            }
        };
        let result = download_and_verify(&rel, reporter);
        let outcome = match result {
            Ok(path) => Ok(CheckOutcome::DownloadReady { release: rel, zip_path: path }),
            Err(e) => Err(e),
        };
        DOWNLOADING.store(false, Ordering::SeqCst);
        let notice = UpdateNotice { channel, outcome };
        let ptr = Box::into_raw(Box::new(notice));
        let hwnd = HWND(owner as *mut _);
        let posted = unsafe { PostMessageW(hwnd, WM_APP_UPDATE_DONE, WPARAM(0), LPARAM(ptr as isize)) };
        if posted.is_err() {
            unsafe { drop(Box::from_raw(ptr)); }
        }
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

fn extract_update_zip(zip: &std::path::Path, stage: &std::path::Path) -> Result<(), String> {
    let ps = palingenesis_core::system32("WindowsPowerShell\\v1.0\\powershell.exe");
    if !std::path::Path::new(&ps).is_file() {
        return Err("找不到 Windows PowerShell，无法解压更新包。".to_string());
    }
    let mut c = std::process::Command::new(&ps);
    palingenesis_core::hide_console(&mut c);
    let out = c
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "Expand-Archive -LiteralPath $env:PAL_UPDATE_ZIP -DestinationPath $env:PAL_UPDATE_STAGE -Force",
        ])
        .env("PAL_UPDATE_ZIP", zip)
        .env("PAL_UPDATE_STAGE", stage)
        .output()
        .map_err(|e| format!("无法启动解压程序：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("解压更新包失败：{}", err.trim()));
    }
    Ok(())
}

/// 用户点「立即更新」：解压到 staging，并启动 staging 中的新 exe 作为更新助手。
/// 调用方确认后只需 PostMessage(WM_CLOSE) 让当前进程退出。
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
    let tag = release
        .tag
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect::<String>();
    let stage = std::env::temp_dir()
        .join("Palingenesis")
        .join("update")
        .join(tag)
        .join(format!("install-{}", std::process::id()));
    if stage.exists() {
        std::fs::remove_dir_all(&stage).map_err(|e| format!("清理旧更新暂存目录失败：{e}"))?;
    }
    std::fs::create_dir_all(&stage).map_err(|e| format!("创建更新暂存目录失败：{e}"))?;
    extract_update_zip(zip, &stage)?;
    let dirs: Vec<_> = std::fs::read_dir(&stage)
        .map_err(|e| format!("读取更新暂存目录失败：{e}"))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    if dirs.len() != 1 {
        return Err("更新包目录结构不符合预期（应只有一个顶层文件夹）。".to_string());
    }
    let pkg_root = dirs[0].path();
    let new_exe = pkg_root.join("palingenesis.exe");
    if !new_exe.is_file() {
        return Err("更新包里找不到 palingenesis.exe。".to_string());
    }
    let mut cmd = std::process::Command::new(&new_exe);
    cmd.arg("--apply-update")
        .arg(std::process::id().to_string())
        .arg(&dest)
        .arg(&pkg_root)
        .current_dir(&pkg_root);
    cmd.spawn().map_err(|e| format!("启动更新助手失败：{e}"))?;
    Ok(())
}

fn update_log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("Palingenesis").join("update-apply.log")
}

fn update_log(line: &str) {
    use std::io::Write;
    let p = update_log_path();
    if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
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

fn backup_overlay(src: &std::path::Path, dst: &std::path::Path, backup: &std::path::Path, rel: &std::path::Path) -> Result<(), String> {
    for e in std::fs::read_dir(src).map_err(|e| format!("读更新包目录失败：{e}"))? {
        let e = e.map_err(|e| format!("读更新包目录项失败：{e}"))?;
        let r = rel.join(e.file_name());
        if r == std::path::Path::new("Drivers").join("User") { continue; }
        let p = e.path();
        if p.is_dir() {
            backup_overlay(&p, dst, backup, &r)?;
        } else {
            let target = dst.join(&r);
            if target.is_file() {
                let b = backup.join(&r);
                if let Some(d) = b.parent() { let _ = std::fs::create_dir_all(d); }
                std::fs::copy(&target, &b).map_err(|e| format!("备份旧文件 {} 失败：{e}", target.display()))?;
            }
        }
    }
    Ok(())
}

fn copy_overlay(src: &std::path::Path, dst: &std::path::Path, rel: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目录 {} 失败：{e}", dst.display()))?;
    for e in std::fs::read_dir(src).map_err(|e| format!("读目录 {} 失败：{e}", src.display()))? {
        let e = e.map_err(|e| format!("读目录项失败：{e}"))?;
        let r = rel.join(e.file_name());
        if r == std::path::Path::new("Drivers").join("User") { continue; }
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

fn apply_update_files(pid: u32, dest: &std::path::Path, pkg: &std::path::Path) -> Result<(), String> {
    let exe = dest.join("palingenesis.exe");
    if !exe.is_file() { return Err("安装目录里找不到旧版 palingenesis.exe".to_string()); }
    if !wait_old_exit(&exe) { return Err("等待旧版程序退出超时，已放弃更新。".to_string()); }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let backup = std::env::temp_dir().join("Palingenesis").join("update").join(format!("backup-{pid}"));
    if backup.exists() { let _ = std::fs::remove_dir_all(&backup); }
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
        Ok(()) => { let _ = std::fs::remove_dir_all(&backup); update_log("update success"); Ok(()) }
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
    update_log(&format!("apply-update start pid={pid} dest={} pkg={}", dest.display(), pkg.display()));
    match apply_update_files(pid, &dest, &pkg) {
        Ok(()) => 0,
        Err(e) => { update_log(&format!("apply-update error: {e}")); 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let stable = select_release(sample_releases(), UpdateChannel::Stable).unwrap();
        match stable {
            CheckOutcome::Newer(rel) => assert_eq!(rel.tag, "v0.1.0"),
            other => panic!("stable channel picked {other:?}"),
        }

        // 当前版本是 0.1.0-preview.1；预览通道应跳过 draft，并取到稳定版 0.1.0。
        let preview = select_release(sample_releases(), UpdateChannel::Preview).unwrap();
        match preview {
            CheckOutcome::Newer(rel) => assert_eq!(rel.tag, "v0.1.0"),
            other => panic!("preview channel picked {other:?}"),
        }
    }

    #[test]
    fn preview_channel_reports_up_to_date_when_latest_is_current() {
        let json = r#"[{"tag_name":"v0.1.0-preview.1","name":"Preview 1","body":"","prerelease":true,"draft":false}]"#;
        let outcome = select_release(json, UpdateChannel::Preview).unwrap();
        assert!(matches!(outcome, CheckOutcome::UpToDate(_)));
        let stable = select_release(json, UpdateChannel::Stable).unwrap();
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }

    #[test]
    fn malformed_and_non_array_json_are_reported_cleanly() {
        let bad = select_release("{not json", UpdateChannel::Preview).unwrap_err();
        assert!(bad.contains("无法解析"), "{bad}");
        let shape = select_release("{}", UpdateChannel::Preview).unwrap_err();
        assert!(shape.contains("格式异常"), "{shape}");
    }

    #[test]
    fn empty_release_list_is_no_release_but_bad_tags_are_an_error() {
        assert!(matches!(select_release("[]", UpdateChannel::Preview).unwrap(), CheckOutcome::NoRelease));
        let bad = select_release(r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#, UpdateChannel::Preview).unwrap_err();
        assert!(bad.contains("版本号都无法识别"), "{bad}");
    }

    #[test]
    fn curl_failures_map_to_specific_messages() {
        assert!(curl_error_text(Some(6)).contains("DNS"));
        assert!(curl_error_text(Some(7)).contains("无法连接 GitHub"));
        assert!(curl_error_text(Some(28)).contains("超时"));
        assert!(curl_error_text(Some(35)).contains("HTTPS"));
        assert!(curl_error_text(Some(99)).contains("退出码 99"));
        assert!(curl_error_text(None).contains("异常退出"));
    }

    #[test]
    fn http_failures_map_to_readable_messages() {
        assert!(github_http_error(403, r#"{"message":"API rate limit exceeded"}"#).contains("请求次数已达上限"));
        assert!(github_http_error(429, "{}").contains("请求次数已达上限"));
        assert!(github_http_error(404, "{}").contains("HTTP 404"));
        assert!(github_http_error(502, "{}").contains("暂时不可用"));
        let plain = github_http_error(400, r#"{"message":"bad request detail"}"#);
        assert!(plain.contains("bad request detail"));
    }

    #[test]
    fn curl_status_marker_is_parsed_without_losing_body() {
        let raw = "{\"ok\":true}\n__PALINGENESIS_HTTP__:200";
        let (status, body) = split_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, "{\"ok\":true}");
        assert!(split_http_response("{}").unwrap_err().contains("没有 HTTP 状态码"));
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
        std::fs::write(pkg.join("Drivers").join("User").join("mine.inf"), b"new-user").unwrap();
        std::fs::write(dest.join("palingenesis.exe"), b"old").unwrap();
        std::fs::write(dest.join("Tools").join("t.txt"), b"old-tool").unwrap();
        std::fs::write(dest.join("Drivers").join("User").join("mine.inf"), b"my-own").unwrap();
        backup_overlay(&pkg, &dest, &backup, std::path::Path::new("")).unwrap();
        copy_overlay(&pkg, &dest, std::path::Path::new("")).unwrap();
        assert_eq!(std::fs::read(dest.join("palingenesis.exe")).unwrap(), b"new");
        assert_eq!(std::fs::read(dest.join("Tools").join("t.txt")).unwrap(), b"new-tool");
        assert_eq!(std::fs::read(dest.join("Drivers").join("User").join("mine.inf")).unwrap(), b"my-own");
        assert_eq!(std::fs::read(backup.join("palingenesis.exe")).unwrap(), b"old");
        restore_overlay(&backup, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("palingenesis.exe")).unwrap(), b"old");
        assert_eq!(std::fs::read(dest.join("Tools").join("t.txt")).unwrap(), b"old-tool");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_update_files_rolls_back_when_new_exe_cannot_start() {
        let base = std::env::temp_dir().join(format!("pal-update-rollback-test-{}", std::process::id()));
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
        assert_eq!(std::fs::read(dest.join("palingenesis.exe")).unwrap(), b"old-not-a-pe");
        assert_eq!(std::fs::read(dest.join("Tools").join("t.txt")).unwrap(), b"old-tool");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn release_asset_is_selected_from_assets_array() {
        let json = r#"[{"tag_name":"v0.1.0-preview.99","name":"Preview 2","body":"notes","prerelease":true,"draft":false,"assets":[{"name":"readme.txt","browser_download_url":"https://example.invalid/readme.txt","digest":"sha256:abc","size":3},{"name":"Palingenesis-win64-v0.1.0-preview.99.zip","browser_download_url":"https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.99/Palingenesis-win64-v0.1.0-preview.99.zip","digest":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size":1234}]}]"#;
        let outcome = select_release(json, UpdateChannel::Preview).unwrap();
        let CheckOutcome::Newer(rel) = outcome else { panic!("expected Newer") };
        assert_eq!(rel.asset_name.as_deref(), Some("Palingenesis-win64-v0.1.0-preview.99.zip"));
        assert_eq!(rel.asset_size, Some(1234));
        assert_eq!(rel.asset_digest.as_deref().map(|s| s.len()), Some(64));
        assert!(rel.asset_url.as_deref().unwrap().starts_with("https://github.com/RainTinged/Palingenesis/releases/download/"));
    }

    #[test]
    #[ignore = "需要网络下载 30MB 的正式发布资产"]
    fn live_download_published_zip_verifies_sha256() {
        let json = fetch_releases_json().expect("GitHub API 可访问");
        let out = select_release(&json, UpdateChannel::Preview).expect("解析 Release");
        let rel = match out { CheckOutcome::UpToDate(r) | CheckOutcome::Newer(r) => r, _ => panic!("no Release") };
        assert!(rel.asset_url.is_some() && rel.asset_digest.is_some());
        let path = download_and_verify(&rel, |_, _, _| {}).expect("下载并校验成功");
        let meta = std::fs::metadata(&path).expect("下载的文件存在");
        assert_eq!(Some(meta.len()), rel.asset_size);
        std::fs::remove_file(&path).ok();
    }
    #[test]
    #[ignore = "需要网络访问 GitHub API"]
    fn live_github_releases_check_sees_current_release() {
        let json = fetch_releases_json().expect("GitHub API 应可访问");
        let preview = select_release(&json, UpdateChannel::Preview).expect("解析 Release 列表");
        match preview {
            CheckOutcome::UpToDate(rel) => assert_eq!(rel.tag, "v0.1.0-preview.1"),
            other => panic!("preview channel 意外结果：{other:?}"),
        }
        let stable = select_release(&json, UpdateChannel::Stable).expect("解析 Release 列表");
        assert!(matches!(stable, CheckOutcome::NoRelease));
    }
}
