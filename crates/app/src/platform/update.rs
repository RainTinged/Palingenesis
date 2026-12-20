//! 更新检查（步骤 1）：只读 GitHub Releases，按通道比较版本并提示结果；
//! 不下载、不安装。

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const REPO_PATH: &str = "RainTinged/Palingenesis";
const RELEASES_API: &str = "https://api.github.com/repos/RainTinged/Palingenesis/releases?per_page=100";
const RELEASES_PAGE: &str = "https://github.com/RainTinged/Palingenesis/releases";
const HTTP_STATUS_MARKER: &str = "\n__PALINGENESIS_HTTP__:";
static CHECKING: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);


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
    Downloading(ReleaseInfo),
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
fn download_and_verify(rel: &ReleaseInfo) -> Result<String, String> {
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
    let out = cmd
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
        .output()
        .map_err(|e| format!("无法启动更新包下载：{e}"))?;
    let status = String::from_utf8_lossy(&out.stdout).trim().parse::<u16>().unwrap_or(0);
    if !out.status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(curl_error_text(out.status.code()));
    }
    if status != 200 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("下载更新包失败（HTTP {status}）。"));
    }
    if let Some(want) = rel.asset_size {
        let got = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if got != want {
            let _ = std::fs::remove_file(&part);
            return Err(format!("更新包大小不匹配：期望 {want} 字节，实际 {got} 字节。"));
        }
    }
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
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let result = download_and_verify(&rel);
        let outcome = match result {
            Ok(path) => ok_download_ready(rel, path),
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

fn ok_download_ready(release: ReleaseInfo, zip_path: String) -> Result<CheckOutcome, String> {
    Ok(CheckOutcome::DownloadReady { release, zip_path })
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
    fn release_asset_is_selected_from_assets_array() {
        let json = r#"[{"tag_name":"v0.1.0-preview.2","name":"Preview 2","body":"notes","prerelease":true,"draft":false,"assets":[{"name":"readme.txt","browser_download_url":"https://example.invalid/readme.txt","digest":"sha256:abc","size":3},{"name":"Palingenesis-win64-v0.1.0-preview.2.zip","browser_download_url":"https://github.com/RainTinged/Palingenesis/releases/download/v0.1.0-preview.2/Palingenesis-win64-v0.1.0-preview.2.zip","digest":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","size":1234}]}]"#;
        let outcome = select_release(json, UpdateChannel::Preview).unwrap();
        let CheckOutcome::Newer(rel) = outcome else { panic!("expected Newer") };
        assert_eq!(rel.asset_name.as_deref(), Some("Palingenesis-win64-v0.1.0-preview.2.zip"));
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
        let path = download_and_verify(&rel).expect("下载并校验成功");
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
