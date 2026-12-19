//! 更新检查（步骤 1）：只读 GitHub Releases，按通道比较版本并提示结果；
//! 不下载、不安装。

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const REPO_PATH: &str = "RainTinged/Palingenesis";
const RELEASES_API: &str = "https://api.github.com/repos/RainTinged/Palingenesis/releases?per_page=100";
const RELEASES_PAGE: &str = "https://github.com/RainTinged/Palingenesis/releases";
const RELEASES_PAGE_VIEW: &str = "https://github.com/RainTinged/Palingenesis/releases";
static CHECKING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdateChannel {
    Stable,
    Preview,
}

impl UpdateChannel {
    pub(super) fn from_dd_index(i: usize) -> Self {
        if i == 0 { Self::Stable } else { Self::Preview }
    }

    fn label(self) -> &'static str {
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

#[derive(Clone, Debug)]
struct ReleaseInfo {
    tag: String,
    name: String,
    body: String,
}

#[derive(Clone, Debug)]
enum CheckOutcome {
    Newer(ReleaseInfo),
    UpToDate(ReleaseInfo),
    NoRelease,
}

fn select_release(json: &str, channel: UpdateChannel) -> Result<CheckOutcome, String> {
    let current = Version::parse(env!("CARGO_PKG_VERSION"))
        .ok_or_else(|| "当前程序的版本号不是可比较的 SemVer".to_string())?;
    let data: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("GitHub 返回内容无法解析：{e}"))?;
    let items = data.as_array().ok_or_else(|| "GitHub Releases 返回格式异常".to_string())?;
    let mut best: Option<(Version, ReleaseInfo)> = None;
    for item in items {
        if item.get("draft").and_then(serde_json::Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(tag) = item.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(ver) = Version::parse(tag) else {
            continue;
        };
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
            best = Some((ver, ReleaseInfo { tag: tag.to_string(), name, body }));
        }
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

fn release_notes_preview(body: &str) -> String {
    let mut lines = body.lines().filter(|l| !l.trim().is_empty());
    let mut out: Vec<&str> = lines.by_ref().take(6).collect();
    if lines.next().is_some() { out.push("…"); }
    out.join("\n")
}

fn fetch_releases_json() -> Result<String, String> {
    let curl = palingenesis_core::system32("curl.exe");
    if !std::path::Path::new(&curl).is_file() {
        return Err("当前系统没有 curl.exe，无法在线检查更新".to_string());
    }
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
            "20",
            "--connect-timeout",
            "8",
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
            "--user-agent",
            "Palingenesis-UpdateChecker",
            RELEASES_API,
        ])
        .output()
        .map_err(|e| format!("无法启动更新检查：{e}"))?;
    if !out.status.success() {
        return Err("无法连接 GitHub Releases（可能是网络、TLS 或 API 限流问题）".to_string());
    }
    String::from_utf8(out.stdout).map_err(|_| "GitHub 返回内容不是 UTF-8".to_string())
}

fn show_result(hwnd: HWND, channel: UpdateChannel, result: Result<CheckOutcome, String>) {
    let head = format!("当前版本：{}\n更新通道：{}\n\n", crate::APP_VERSION_TAG, channel.label());
    let (text, url) = match result {
        Ok(CheckOutcome::Newer(rel)) => {
            let notes = release_notes_preview(&rel.body);
            let extra = if notes.is_empty() { String::new() } else { format!("\n\n{notes}") };
            (format!("{head}发现新版本：{}\n{}{extra}\n\n是否打开 GitHub Release 页面？", rel.tag, rel.name), release_url(&rel))
        }
        Ok(CheckOutcome::UpToDate(rel)) => (
            format!("{head}已是最新版本：{}\n\n是否打开 GitHub Releases 页面查看发布记录？", rel.tag),
            RELEASES_PAGE_VIEW.to_string(),
        ),
        Ok(CheckOutcome::NoRelease) => (
            format!("{head}这个通道目前还没有已发布的版本。\n\n是否打开 GitHub Releases 页面？"),
            RELEASES_PAGE.to_string(),
        ),
        Err(err) => (
            format!("{head}检查更新失败：{err}\n\n是否打开 GitHub Releases 页面手动查看？"),
            RELEASES_PAGE.to_string(),
        ),
    };
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let answer = unsafe {
        MessageBoxW(
            hwnd,
            windows::core::PCWSTR(wide.as_ptr()),
            w!("检查更新"),
            MB_YESNO | MB_ICONINFORMATION,
        )
    };
    if answer == IDYES {
        let urlwide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(
                hwnd,
                w!("open"),
                windows::core::PCWSTR(urlwide.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}

/// 点击「检查更新」时调用：在后台线程读 GitHub Releases，完成后用 MessageBox 显示结果。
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
        let result = fetch_releases_json().and_then(|json| select_release(&json, channel));
        if let Ok(outcome) = &result {
            palingenesis_core::log::info("update", &format!("检查更新：{} → {:?}", channel.label(), outcome));
        }
        let hwnd = HWND(owner as *mut _);
        show_result(hwnd, channel, result);
    });
    true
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
    fn release_notes_are_previewed_without_dumping_everything() {
        let notes = release_notes_preview("a\n\nb\nc\nd\ne\nf\ng\n");
        assert!(notes.contains('a'));
        assert!(notes.ends_with('…'));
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
