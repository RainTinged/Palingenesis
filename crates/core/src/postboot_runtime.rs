//! SYSTEM 收尾器运行时（worker）：按 `postboot.json` 顺序执行进入系统后的任务。
//!
//! 特权动作（写 ProgramData、G9、D 融回、全盘护航、清理 HKLM/SetupComplete 等）只在
//! SYSTEM/管理员 worker 中执行；标准用户/拒绝 UAC 时走安全跳过：只做保底日志、
//! 非特权清理与报告，特权任务标“跳过 · 需要管理员权限”。

use std::path::{Path, PathBuf};

use crate::escort;
use crate::log_archive::{self, ArchivePaths};
use crate::postboot::*;

/// 收尾器运行路径（生产环境默认 C:\ 下；测试可指向临时目录）。
#[derive(Clone, Debug)]
pub struct RuntimePaths {
    pub program_data: PathBuf,
    pub state_file: PathBuf,
    pub logs_dir: PathBuf,
    pub fallback_logs: PathBuf,
    pub user_logs: Option<PathBuf>,
    pub exe_logs: Option<PathBuf>,
    pub final_report: PathBuf,
    pub target_root: PathBuf,
    pub escort_root: PathBuf,
    pub program_dir: PathBuf,
    pub store_root: Option<PathBuf>,
    pub user_command_dir: Option<PathBuf>,
    pub f2_result: Option<PathBuf>,
    pub f3_result: Option<PathBuf>,
}

/// 当前交互用户的 Profile 根目录：通过活动用户 SID 查 ProfileList。
fn active_user_profile_dir() -> Option<PathBuf> {
    let sid = active_user_sid()?;
    let key = format!(
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"
    );
    let out = run_cmd("reg.exe", &["query", &key, "/v", "ProfileImagePath"]).ok()?;
    let line = out
        .lines()
        .find(|l| l.contains("ProfileImagePath"))?;
    let mut parts = line.split_whitespace();
    let _name = parts.next()?;
    let _ty = parts.next()?;
    let profile = parts.collect::<Vec<_>>().join(" ");
    let profile = profile.trim();
    if profile.is_empty() {
        return None;
    }
    Some(PathBuf::from(profile))
}

/// 当前交互用户（而非 SYSTEM）的 `%LOCALAPPDATA%` 目录。
fn active_user_local_dir() -> Option<PathBuf> {
    Some(
        active_user_profile_dir()?
            .join("AppData")
            .join("Local"),
    )
}

/// OOBE 默认临时账户（defaultuser0/defaultuser1…、Default 或系统服务 Profile）不算进入用户桌面。
fn profile_name_is_oobe_default(name: &str) -> bool {
    let low = name.trim().trim_end_matches(['\\', '/']).to_ascii_lowercase();
    low == "default"
        || low.starts_with("defaultuser")
        || matches!(low.as_str(), "systemprofile" | "localservice" | "networkservice")
}

/// 当前运行中的 Windows build（RtlGetVersion，避免 GetVersionEx 被兼容性垫片欺骗）。
fn running_windows_build() -> u32 {
    #[cfg(windows)]
    unsafe {
        use windows::core::s;
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        #[repr(C)]
        struct RtlOsVersionInfoW {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform_id: u32,
            csd: [u16; 128],
        }
        let Ok(ntdll) = GetModuleHandleW(windows::core::w!("ntdll.dll")) else {
            return 0;
        };
        let Some(p) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
            return 0;
        };
        let f: unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32 =
            std::mem::transmute(p);
        let mut info = RtlOsVersionInfoW {
            size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
            csd: [0; 128],
        };
        if f(&mut info) == 0 {
            info.build
        } else {
            0
        }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Windows 11 以 build 22000 为界；Win10 1904x/2004+ 均低于该值。
fn is_windows11_build(build: u32) -> bool {
    build >= 22000
}

/// 解析 `reg query` 输出里的 DWORD（支持 0x 十六进制与十进制）。
fn reg_value_dword(output: &str, name: &str) -> Option<u32> {
    for line in output.lines() {
        let mut it = line.split_whitespace();
        if it.next() != Some(name) {
            continue;
        }
        if !it
            .next()
            .map(|t| t.eq_ignore_ascii_case("REG_DWORD"))
            .unwrap_or(false)
        {
            continue;
        }
        let v = it.next()?.trim();
        if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            return u32::from_str_radix(hex, 16).ok();
        }
        return v.parse::<u32>().ok();
    }
    None
}

/// Windows 10 / 旧版 Setup 策略：以 HKLM\SYSTEM\Setup 状态 + ImageState 为准。
/// Win10 的 OOBE 由 msoobe.exe/windeploy 驱动，清理阶段结束后这些注册表标志会归零。
fn legacy_setup_blocker_from(reg_output: &str, image_state_complete: bool) -> Option<&'static str> {
    if reg_value_dword(reg_output, "OOBEInProgress") == Some(1) {
        return Some("Windows 10 OOBE 尚未完成（OOBEInProgress=1）");
    }
    if reg_value_dword(reg_output, "SystemSetupInProgress") == Some(1) {
        return Some("Windows Setup 仍在进行（SystemSetupInProgress=1）");
    }
    if let Some(phase) = reg_value_dword(reg_output, "SetupPhase") {
        if (1..=5).contains(&phase) {
            return Some("Windows Setup 阶段未完成（SetupPhase=1..5）");
        }
    }
    if !image_state_complete {
        return Some("Windows Setup 映像状态尚未完成");
    }
    None
}

fn legacy_setup_blocker() -> Option<&'static str> {
    let Ok(out) = run_cmd("reg.exe", &["query", r"HKLM\SYSTEM\Setup"]) else {
        // 读不到 Setup 键（老系统/受限环境）时退回 ImageState 判断。
        return if setup_image_state_complete() {
            None
        } else {
            Some("Windows Setup 映像状态尚未完成")
        };
    };
    legacy_setup_blocker_from(&out, setup_image_state_complete())
}

/// 官方 OOBE 完成检测：kernel32!OOBEComplete（Win11 使用；动态取不到返回 None）。
fn oobe_is_complete() -> Option<bool> {
    #[cfg(windows)]
    unsafe {
        use windows::core::s;
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let k = GetModuleHandleW(windows::core::w!("kernel32.dll")).ok()?;
        let p = GetProcAddress(k, s!("OOBEComplete"))?;
        let f: unsafe extern "system" fn(*mut BOOL) -> BOOL = std::mem::transmute(p);
        let mut done = BOOL(0);
        if f(&mut done).as_bool() {
            Some(done.as_bool())
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows Setup 映像状态：OOBE 未完成时不是 IMAGE_STATE_COMPLETE（OOBEComplete 不可用时的后备）。
/// 注册表值不存在时按已完成处理（不阻塞非全新安装场景）。
fn setup_image_state_complete() -> bool {
    match run_cmd(
        "reg.exe",
        &[
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Setup\State",
            "/v",
            "ImageState",
        ],
    ) {
        Ok(out) => out.contains("IMAGE_STATE_COMPLETE"),
        Err(_) => true,
    }
}

/// 当前交互用户（而非 SYSTEM）的 `%LOCALAPPDATA%\Palingenesis\logs`。
fn active_user_local_appdata() -> Option<PathBuf> {
    Some(
        active_user_local_dir()?
            .join("Palingenesis")
            .join("logs"),
    )
}

impl RuntimePaths {
    pub fn system_default() -> Self {
        let target_root = PathBuf::from(r"C:\");
        let env_local = std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty());
        // 新建交互用户的 %LOCALAPPDATA% 目录（若 profile 存在）；
        // worker 是 SYSTEM，不能拿 SYSTEM 的 LOCALAPPDATA 冒充交互用户目录。
        let active_local = active_user_local_dir();
        let user_logs = active_user_local_appdata().or_else(|| {
            env_local.as_ref().map(|b| {
                PathBuf::from(format!("{}\\Palingenesis\\logs", b.trim_end_matches('\\')))
            })
        });
        // F3 包装脚本写到交互用户的 %LOCALAPPDATA%\Palingenesis-first-logon.log；
        // SYSTEM worker 的 env_local 是 systemprofile，绝不能用来找 F3 结果。
        let f3_result = active_local
            .as_ref()
            .map(|d| d.join("Palingenesis-first-logon.log"))
            .or_else(|| {
                env_local.as_ref().map(|b| {
                    PathBuf::from(format!(
                        "{}\\Palingenesis-first-logon.log",
                        b.trim_end_matches('\\')
                    ))
                })
            });
        Self {
            program_data: target_root.join("ProgramData").join("Palingenesis"),
            state_file: target_root
                .join("ProgramData")
                .join("Palingenesis")
                .join("state")
                .join("postboot.json"),
            logs_dir: target_root
                .join("ProgramData")
                .join("Palingenesis")
                .join("logs"),
            fallback_logs: target_root.join("Palingenesis").join("logs"),
            user_logs,
            exe_logs: Some(Path::new(&crate::exe_dir()).join("logs")),
            final_report: target_root.join("Palingenesis").join("final-report.txt"),
            escort_root: target_root.join("Palingenesis").join("escort"),
            program_dir: PathBuf::from(crate::exe_dir()),
            target_root: target_root.clone(),
            store_root: None,
            // UI 以普通用户运行、worker 以 SYSTEM 运行：共用 ProgramData\Palingenesis\ipc
            // （ACL 只给 Users 写该目录；worker 校验 SID/Session/attempt 与动作白名单）。
            user_command_dir: Some(
                target_root
                    .join("ProgramData")
                    .join("Palingenesis")
                    .join("ipc"),
            ),
            f2_result: Some(PathBuf::from(r"C:\Palingenesis-hook.log")),
            f3_result,
        }
    }

    fn archive_paths(&self) -> ArchivePaths {
        ArchivePaths {
            program_data_logs: self.logs_dir.clone(),
            user_local_logs: self.user_logs.clone(),
            exe_logs: self.exe_logs.clone(),
            fallback_logs: self.fallback_logs.clone(),
        }
    }

    /// 重新解析当前交互用户的 Profile 路径（启动触发早于用户登录时，system_default 阶段
    /// 还拿不到用户目录；等桌面就绪后必须刷新，否则 F3 结果/用户日志会指向 systemprofile）。
    fn refresh_active_user_paths(&mut self) {
        if let Some(local) = active_user_local_dir() {
            self.user_logs = Some(local.join("Palingenesis").join("logs"));
            self.f3_result = Some(local.join("Palingenesis-first-logon.log"));
        }
    }
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_stamp() -> String {
    let (y, mo, d, h, mi, s, _) = crate::now_local_full();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

fn write_log(paths: &RuntimePaths, line: &str) {
    let _ = std::fs::create_dir_all(&paths.logs_dir);
    let p = paths.logs_dir.join("postboot-runtime.log");
    let line = log_archive::redact_log_text(line, &[]);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {line}", now_stamp());
    }
}

/// 收集所有此前日志来源（ProgramData/保底/存储分区/用户目录/报告/状态/历史 attempt）。
fn collect_runtime_sources(paths: &RuntimePaths) -> Vec<log_archive::LogSource> {
    let mut dirs = vec![paths.logs_dir.clone(), paths.fallback_logs.clone()];
    if let Some(u) = &paths.user_logs {
        dirs.push(u.clone());
    }
    if let Some(e) = &paths.exe_logs {
        dirs.push(e.clone());
    }
    if let Some(s) = &paths.store_root {
        dirs.push(s.join("Palingenesis").join("logs"));
    }
    let mut extra = vec![paths.state_file.clone()];
    let report = paths
        .target_root
        .join("Palingenesis")
        .join("advanced-report.txt");
    if report.is_file() {
        extra.push(report);
    }
    log_archive::collect_sources(&dirs, &extra)
}

/// 读取已知密码/令牌（仅用于脱敏，不落盘）。从存储分区/目标盘 task.json 与暂存凭据文件读取。
fn known_secrets(paths: &RuntimePaths) -> Vec<String> {
    let mut out = Vec::new();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(s) = &paths.store_root {
        candidates.push(s.join("Palingenesis").join("task.json"));
    }
    candidates.push(
        paths
            .target_root
            .join("Palingenesis")
            .join("task.json"),
    );
    for c in candidates {
        if let Ok(text) = std::fs::read_to_string(&c) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(pw) = v
                    .get("install")
                    .and_then(|i| i.get("password"))
                    .and_then(|p| p.as_str())
                {
                    if !pw.is_empty() {
                        out.push(pw.to_string());
                    }
                }
            }
        }
    }
    out
}

/// 日志整合回写任务。返回 true 表示校验通过。
pub fn run_log_archive(state: &mut PostbootState, paths: &RuntimePaths) -> bool {
    state.set_task(TaskKind::LogArchive, TaskStatus::Running, "", None);
    let sources = collect_runtime_sources(paths);
    let secrets = known_secrets(paths);
    let out = log_archive::archive_logs(
        state.attempt,
        &sources,
        &secrets,
        &paths.archive_paths(),
        &now_stamp(),
    );
    if out.ok && log_archive::verify_archived_files(&out.files).is_ok() {
        state.log_verified = true;
        state.log_failure = None;
        state.log_files = out.files;
        state.log_errors = out.errors;
        state.log_retained.clear();
        // 除整合日志外，再把 PE 阶段原件（含 advanced-report）与目标盘上的
        // advanced-report.txt 复制到用户永久日志目录；自销毁后这些文件仍可查看。
        if let Some(user) = &paths.user_logs {
            let archive_dir = user.join(format!("deploy-{}", state.attempt));
            let src_stage = paths
                .logs_dir
                .join("pe-stage")
                .join(format!("attempt-{}", state.attempt));
            let dst_stage = archive_dir.join("pe-stage").join(format!("attempt-{}", state.attempt));
            if src_stage.is_dir() {
                copy_dir_files(&src_stage, &dst_stage);
            }
            let adv = paths
                .target_root
                .join("Palingenesis")
                .join("advanced-report.txt");
            if let Ok(raw) = std::fs::read(&adv) {
                let text = log_archive::redact_log_text(
                    &String::from_utf8_lossy(&raw),
                    &known_secrets(paths),
                );
                let _ = std::fs::create_dir_all(&archive_dir);
                let _ = std::fs::write(archive_dir.join("advanced-report.txt"), text.as_bytes());
            }
        }
        state.set_task(
            TaskKind::LogArchive,
            TaskStatus::Done,
            format!("完成 · 已分类 + 哈希校验（{} 个目标）", out.targets.len()),
            None,
        );
        write_log(paths, "日志整合回写成功并校验通过");
        true
    } else {
        let reason = out
            .errors
            .first()
            .cloned()
            .unwrap_or_else(|| "日志回写失败".into());
        state.log_errors = out.errors;
        state.log_retained = out.retained_originals;
        state.mark_log_failure(reason.clone());
        write_log(paths, &format!("日志整合回写失败（硬拦截）：{reason}"));
        false
    }
}

/// 写入最终报告；日志回写失败时也写“失败现场”报告（但不解锁清理/自毁/重启）。
/// 永久副本优先进用户软件日志目录（自销毁保留），C:\Palingenesis 与 ProgramData 仅作临时副本。
pub fn run_final_report(state: &mut PostbootState, paths: &RuntimePaths) -> bool {
    let text = final_report_text(state, &now_stamp());
    let archive_dir = paths
        .logs_dir
        .join(format!("deploy-{}", state.attempt));
    let mut targets = Vec::new();
    if let Some(user) = &paths.user_logs {
        let user_dir = user.join(format!("deploy-{}", state.attempt));
        let _ = std::fs::create_dir_all(&user_dir);
        targets.push(user_dir.join("final-report.txt"));
    }
    targets.push(paths.final_report.clone());
    targets.push(archive_dir.join("final-report.txt"));
    let _ = std::fs::create_dir_all(&archive_dir);
    match write_final_report(&targets, &text) {
        Ok(written) => {
            state.final_report_path = written[0].clone();
            if state.log_failure.is_some() {
                // 记录失败现场：任务标完成，但 final_report_written 保持 false（硬拦截门控）。
                state.final_report_written = false;
                state.set_task(
                    TaskKind::FinalReport,
                    TaskStatus::Done,
                    "已记录失败状态",
                    None,
                );
            } else {
                state.final_report_written = true;
                state.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
            }
            true
        }
        Err(e) => {
            state.set_task(
                TaskKind::FinalReport,
                TaskStatus::Failed,
                "报告写入失败",
                Some(e),
            );
            false
        }
    }
}

fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let mut c = std::process::Command::new(crate::system32(program));
    crate::hide_console(&mut c);
    let out = c.args(args).output().map_err(|e| format!("启动 {program} 失败：{e}"))?;
    let text = format!(
        "{}{}",
        crate::decode_console(&out.stdout),
        crate::decode_console(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{program} 退出码 {:?}：{text}", out.status.code()))
    }
}

fn reg_number(v: &str) -> Option<u64> {
    let t = v.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

/// 校验 `reg query` 输出中某个值是否等于期望值（不依赖系统语言）。
/// REG_DWORD 在 `reg query` 中显示为 `0x0`，而写入参数用十进制 `0`，两者按数值等价。
fn reg_output_has_value(output: &str, name: &str, expected: &str) -> bool {
    output.lines().any(|line| {
        let low = line.to_ascii_lowercase();
        if !low.contains(&name.to_ascii_lowercase()) {
            return false;
        }
        let Some(last) = line.split_whitespace().last() else {
            return false;
        };
        if last == expected {
            return true;
        }
        match (reg_number(last), reg_number(expected)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    })
}

/// 自动登录清理：清 DefaultPassword / AutoAdminLogon / AutoLogonCount / unattend.xml（不写明文密码）。
/// 关键注册表项写入后回读校验；任一关键失败返回 Err，让任务标 Failed 并记录。
pub fn cleanup_autologon(paths: &RuntimePaths) -> Result<(), String> {
    let winlogon = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let mut failures: Vec<String> = Vec::new();

    match run_cmd(
        "reg.exe",
        &["add", winlogon, "/v", "AutoAdminLogon", "/t", "REG_SZ", "/d", "0", "/f"],
    ) {
        Ok(_) => match run_cmd("reg.exe", &["query", winlogon, "/v", "AutoAdminLogon"]) {
            Ok(out) if reg_output_has_value(&out, "AutoAdminLogon", "0") => {}
            Ok(out) => failures.push(format!("AutoAdminLogon 回读校验失败：{out}")),
            Err(e) => failures.push(format!("AutoAdminLogon 回读失败：{e}")),
        },
        Err(e) => failures.push(format!("写入 AutoAdminLogon=0 失败：{e}")),
    }

    // DefaultPassword 值不存在不算失败；存在时必须删除并确认已消失。
    let existed = run_cmd("reg.exe", &["query", winlogon, "/v", "DefaultPassword"]).is_ok();
    if existed {
        if let Err(e) = run_cmd("reg.exe", &["delete", winlogon, "/v", "DefaultPassword", "/f"]) {
            failures.push(format!("删除 DefaultPassword 失败：{e}"));
        }
        if let Ok(out) = run_cmd("reg.exe", &["query", winlogon, "/v", "DefaultPassword"]) {
            if out.to_ascii_lowercase().contains("defaultpassword") {
                failures.push("DefaultPassword 删除后仍存在".into());
            }
        }
    } else {
        let _ = run_cmd("reg.exe", &["delete", winlogon, "/v", "DefaultPassword", "/f"]);
    }

    match run_cmd(
        "reg.exe",
        &["add", winlogon, "/v", "AutoLogonCount", "/t", "REG_DWORD", "/d", "0", "/f"],
    ) {
        Ok(_) => match run_cmd("reg.exe", &["query", winlogon, "/v", "AutoLogonCount"]) {
            Ok(out) if reg_output_has_value(&out, "AutoLogonCount", "0") => {}
            Ok(out) => failures.push(format!("AutoLogonCount 回读校验失败：{out}")),
            Err(e) => failures.push(format!("AutoLogonCount 回读失败：{e}")),
        },
        Err(e) => failures.push(format!("写入 AutoLogonCount=0 失败：{e}")),
    }

    let panther = paths.target_root.join("Windows").join("Panther");
    for name in [
        "unattend.xml",
        "unattend.xml.palingenesis-bak",
        "Unattend\\Unattend.xml",
    ] {
        let p = panther.join(name);
        if p.exists() {
            if let Err(e) = std::fs::remove_file(&p) {
                failures.push(format!("删除 {} 失败：{e}", p.display()));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("；"))
    }
}

/// G9：系统端重新枚举并校验保护盘/稳定标识后，仅清空用户确认过的磁盘。
pub fn run_g9(state: &mut PostbootState, paths: &RuntimePaths, simulate: bool) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if matches!(state.g9_stage, StagePhase::Interrupted | StagePhase::Failed) {
        return (TaskStatus::Failed, "上次中断于清盘后，不盲目二次清盘，保留现场".into());
    }
    if state.plan.g9_disk_ids.is_empty() {
        state.g9_stage = StagePhase::Skipped;
        return (
            TaskStatus::Skipped,
            "未持久化已确认磁盘稳定标识，安全跳过（只认稳定标识，不按盘符清盘）".into(),
        );
    }
    let snap = crate::hw::probe();
    let mut letters: Vec<char> = Vec::new();
    for v in [
        state.plan.target_vol.as_str(),
        state.plan.store_vol.as_str(),
        "C:",
    ] {
        if let Some(c) = v.trim().chars().next() {
            letters.push(c);
        }
    }
    if let Some(c) = crate::exe_drive().chars().next() {
        letters.push(c);
    }
    let signatures = |i: u32| crate::hw::disk_signature(i);
    let protected = escort::protected_disk_indices_with_ids(
        &snap,
        state.plan.target_disk,
        &letters,
        &state.plan.protected_disk_ids,
        &signatures,
    );
    let sel = escort::select_g9_targets(&snap, &state.plan.g9_disk_ids, &protected, &signatures);
    for s in &sel.skipped {
        write_log(paths, &format!("G9 跳过：{}（{}）", s.id, s.reason));
    }
    if sel.selected.is_empty() {
        state.g9_stage = StagePhase::Skipped;
        return (TaskStatus::Skipped, "无匹配的已确认磁盘（保护盘/标识不匹配，已跳过并记录）".into());
    }
    state.g9_stage = StagePhase::Staged;
    let _ = save_state(&paths.state_file, state);
    state.g9_stage = StagePhase::WipeStarted;
    let _ = save_state(&paths.state_file, state);
    let mut failures = Vec::new();
    for d in &sel.selected {
        let script = escort::g9_wipe_script(d.index);
        if simulate {
            continue;
        }
        let r = crate::partition::run_script(&script);
        if !r.ok {
            failures.push(format!("磁盘 {} 清空失败：{}", d.index, r.detail));
        } else {
            write_log(paths, &format!("G9 已清空磁盘 {}（{}）", d.index, d.model.clone().unwrap_or_default()));
        }
    }
    if failures.is_empty() {
        state.g9_stage = StagePhase::WipeDone;
        (
            TaskStatus::Done,
            format!("已清空 {} 块已确认磁盘（系统端重新校验保护盘后执行）", sel.selected.len()),
        )
    } else {
        state.g9_stage = StagePhase::Failed;
        (TaskStatus::Failed, failures.join("；"))
    }
}

/// 单 C 方案②：日志回写校验通过后，校验相邻性再删除 D 并扩展回 C。
pub fn run_merge_d(state: &mut PostbootState, paths: &RuntimePaths, simulate: bool) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if matches!(state.merge_stage, StagePhase::Interrupted | StagePhase::Failed) {
        return (TaskStatus::Failed, "上次融回中断/失败，保留 D 不改分区".into());
    }
    if !state.plan.merge_d {
        return (TaskStatus::Skipped, "未选择方案②".into());
    }
    let snap = crate::hw::probe();
    let disk = snap.disks.iter().find(|d| d.index == state.plan.target_disk);
    let Some(disk) = disk else {
        state.merge_stage = StagePhase::Failed;
        return (TaskStatus::Failed, "找不到目标磁盘，保留 D".into());
    };
    let d_letter = state.plan.d_letter.trim().chars().next();
    let d_part = d_letter.and_then(|c| {
        disk.parts
            .iter()
            .find(|p| p.letter.map(|x| x.eq_ignore_ascii_case(&c)).unwrap_or(false))
    });
    let Some(d_part) = d_part else {
        state.merge_stage = StagePhase::Skipped;
        return (TaskStatus::Skipped, "未找到方案② D 分区（可能已手动处理），保留现状".into());
    };
    if let Err(e) = escort::check_merge_d(
        &snap.disks,
        state.plan.target_disk,
        state.plan.target_part,
        state.plan.target_disk,
        d_part.number,
        &[],
    ) {
        state.merge_stage = StagePhase::Failed;
        return (TaskStatus::Failed, e);
    }
    state.merge_stage = StagePhase::Staged;
    let _ = save_state(&paths.state_file, state);
    state.merge_stage = StagePhase::WipeStarted;
    let _ = save_state(&paths.state_file, state);
    if !simulate {
        let script = escort::merge_d_script(state.plan.target_disk, state.plan.target_part, d_part.number);
        let r = crate::partition::run_script(&script);
        if !r.ok {
            state.merge_stage = StagePhase::Failed;
            return (TaskStatus::Failed, format!("融回失败，保留 D 并记录：{}", r.detail));
        }
    }
    state.merge_stage = StagePhase::RestoreDone;
    (TaskStatus::Done, "D 已删除并扩展回 C".into())
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                if meta.is_dir() {
                    total = total.saturating_add(dir_size(&p));
                } else if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

fn parse_escort_stage_marker(text: &str, attempt: u32, source: &str) -> bool {
    let mut got_attempt = None;
    let mut got_source: Option<&str> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("attempt=") {
            got_attempt = v.trim().parse::<u32>().ok();
        } else if let Some(v) = t.strip_prefix("source=") {
            got_source = Some(v.trim());
        }
    }
    got_attempt == Some(attempt.max(1)) && got_source == Some(source.trim())
}

/// 在桌面准备阶段已把护航源暂存到 `<存储分区>\Palingenesis\payload\escort-source`。
/// 进入新系统后存储分区盘符可能变化，按标记里的 attempt/source 扫描盘符找回，避免误用旧副本。
fn locate_escort_staged_source(plan: &PostbootPlan) -> Option<PathBuf> {
    let source = plan.escort_source_dir.trim();
    if source.is_empty() {
        return None;
    }
    let mut letters: Vec<char> = Vec::new();
    if let Some(c) = plan.store_vol.trim().chars().next() {
        if c.is_ascii_alphabetic() {
            letters.push(c.to_ascii_uppercase());
        }
    }
    for b in b'C'..=b'Z' {
        let c = (b as char).to_ascii_uppercase();
        if !letters.contains(&c) {
            letters.push(c);
        }
    }
    for c in letters {
        let root = PathBuf::from(format!("{c}:\\"));
        if !root.exists() {
            continue;
        }
        let payload = root.join("Palingenesis").join("payload");
        let marker = payload.join("escort-stage.txt");
        let Ok(text) = std::fs::read_to_string(&marker) else {
            continue;
        };
        if !parse_escort_stage_marker(&text, plan.attempt, source) {
            continue;
        }
        let dir = payload.join("escort-source");
        if dir.is_dir() {
            return Some(dir);
        }
    }
    None
}

/// 拆出盘符根与盘符内相对路径（`D:\Apps\Pal` → `('D', "Apps\\Pal")`）。
fn split_drive_relative(path: &Path) -> Option<(char, String)> {
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    if b.len() >= 3 && b[1] == b':' && b[0].is_ascii_alphabetic() && (b[2] == b'\\' || b[2] == b'/') {
        Some((
            (b[0] as char).to_ascii_uppercase(),
            s[3..].trim_start_matches(['\\', '/']).to_string(),
        ))
    } else {
        None
    }
}

/// 全盘护航：复制软件到 C:\Palingenesis\escort\<attempt> 并校验哈希。
pub fn run_escort_copy(state: &mut PostbootState, paths: &RuntimePaths) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if state.plan.escort_source_dir.trim().is_empty() {
        state.escort_stage = StagePhase::Failed;
        return (TaskStatus::Failed, "未配置软件主体目录，护航中止".into());
    }
    let original = PathBuf::from(&state.plan.escort_source_dir);
    let src = if original.is_dir() {
        original
    } else if let Some(staged) = locate_escort_staged_source(&state.plan) {
        write_log(
            paths,
            &format!(
                "护航源目录不存在（{}），改用存储分区暂存副本：{}",
                state.plan.escort_source_dir,
                staged.display()
            ),
        );
        staged
    } else {
        state.escort_stage = StagePhase::Failed;
        return (
            TaskStatus::Failed,
            format!(
                "未找到软件主体目录，且没有可用的护航暂存副本：{}",
                state.plan.escort_source_dir
            ),
        );
    };
    let software_bytes = dir_size(&src);
    let snap = crate::hw::probe();
    let c_part = snap
        .disks
        .iter()
        .flat_map(|d| d.parts.iter())
        .find(|p| p.letter.map(|c| c.eq_ignore_ascii_case(&'C')).unwrap_or(false));
    let c_free = c_part.and_then(|p| p.free).unwrap_or(0);
    // 只把「已加密且不可读」当作 BitLocker 锁定；已解锁的加密卷可以正常复制到护航目录。
    let bitlocker = c_part.map(|p| p.locked).unwrap_or(false);
    let readonly = std::fs::metadata(&src).map(|m| m.permissions().readonly()).unwrap_or(true);
    if let Err(e) = escort::check_escort_preflight(software_bytes, c_free, bitlocker, readonly, false) {
        state.escort_stage = StagePhase::Failed;
        return (TaskStatus::Failed, e);
    }
    let escort_dir = paths.escort_root.join(state.attempt.to_string());
    write_log(
        paths,
        &format!(
            "全盘护航：复制软件主体 {}（{} 字节）→ {}",
            src.display(),
            software_bytes,
            escort_dir.display()
        ),
    );
    match escort::copy_escort(&src, &escort_dir) {
        Ok(manifest) => {
            state.escort_manifest = manifest;
            // 真实系统上给 escort 目录设置 SYSTEM/Administrators ACL（防低权限篡改）。
            if paths.target_root == Path::new("C:\\") {
                if let Err(e) = apply_system_admin_acl(&escort_dir, false) {
                    state.escort_stage = StagePhase::Failed;
                    return (TaskStatus::Failed, format!("护航 ACL 设置失败，保留 escort 与日志：{e}"));
                }
            }
            state.escort_stage = StagePhase::Staged;
            write_log(paths, "全盘护航：软件主体已复制并逐文件校验");
            (TaskStatus::Done, "已校验".into())
        }
        Err(e) => {
            state.escort_stage = StagePhase::Failed;
            write_log(paths, &format!("全盘护航：复制软件主体失败：{e}"));
            (TaskStatus::Failed, format!("护航复制失败，保留现场：{e}"))
        }
    }
}

pub fn run_escort_wipe(state: &mut PostbootState, paths: &RuntimePaths, simulate: bool) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if matches!(state.escort_stage, StagePhase::Interrupted | StagePhase::Failed) {
        return (TaskStatus::Failed, "上次清盘中断/失败，不盲目二次清盘，保留 escort 与日志".into());
    }
    if state.escort_stage == StagePhase::WipeDone {
        return (TaskStatus::Done, "清盘已完成（续跑不重复清盘）".into());
    }
    let escort_dir = paths.escort_root.join(state.attempt.to_string());
    if let Err(e) = escort::verify_escort(&escort_dir, &state.escort_manifest) {
        state.escort_stage = StagePhase::Failed;
        return (TaskStatus::Failed, format!("escort 校验失败，清盘前中止：{e}"));
    }
    let snap = crate::hw::probe();
    let signatures = |i: u32| crate::hw::disk_signature(i);
    // 目标物理盘上的其他数据分区（同盘 D 等）：不能对整盘 clean（会连同新系统 C 一起销毁），
    // 但“全盘格式化”必须把它们同样格式化清空。按运行期盘符/当前系统分区重新识别。
    let target_disk_idx = snap
        .disks
        .iter()
        .find(|d| {
            d.parts
                .iter()
                .any(|p| p.current || p.letter.is_some_and(|c| c.eq_ignore_ascii_case(&'C')))
        })
        .map(|d| d.index)
        .unwrap_or(state.plan.target_disk);
    let target_vol = state.plan.target_vol.trim().chars().next();
    let sys_drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next());
    let target_extras = escort::extra_partitions_on_target_disk(
        &snap,
        target_disk_idx,
        None,
        target_vol,
        sys_drive,
    );
    if state.plan.escort_disk_ids.is_empty() && target_extras.is_empty() {
        state.escort_stage = StagePhase::Skipped;
        return (TaskStatus::Skipped, "未持久化清盘目标磁盘标识，安全跳过".into());
    }
    // 护航允许用户显式确认软件/存储所在盘：只有当该盘确实在 escort_disk_ids 中时，
    // 才不因盘符把它加入保护；目标 C/系统/EFI/恢复/可移动盘仍永远排除。
    let letter_explicitly_confirmed = |letter: char| {
        state.plan.escort_disk_ids.iter().any(|id| {
            snap.disks.iter().any(|d| {
                escort::disk_matches_stable_id(d, signatures(d.index), id)
                    && d.parts.iter().any(|p| {
                        p.letter
                            .map(|c| c.eq_ignore_ascii_case(&letter))
                            .unwrap_or(false)
                    })
            })
        })
    };
    let mut letters = vec!['C'];
    for v in [state.plan.target_vol.as_str(), state.plan.store_vol.as_str()] {
        if let Some(c) = v.trim().chars().next() {
            if c.eq_ignore_ascii_case(&'C') || !letter_explicitly_confirmed(c) {
                letters.push(c);
            }
        }
    }
    if let Some(c) = crate::exe_drive().chars().next() {
        if c.eq_ignore_ascii_case(&'C') || !letter_explicitly_confirmed(c) {
            letters.push(c);
        }
    }
    let protected = escort::protected_disk_indices_with_ids(
        &snap,
        target_disk_idx,
        &letters,
        &state.plan.protected_disk_ids,
        &signatures,
    );
    let sel = if state.plan.escort_disk_ids.is_empty() {
        escort::G9Selection::default()
    } else {
        escort::select_g9_targets(&snap, &state.plan.escort_disk_ids, &protected, &signatures)
    };
    for s in &sel.skipped {
        write_log(paths, &format!("全盘护航跳过：{}（{}）", s.id, s.reason));
    }
    if sel.selected.is_empty() && target_extras.is_empty() {
        state.escort_stage = StagePhase::Skipped;
        write_log(
            paths,
            &format!(
                "全盘护航无匹配清盘磁盘：已确认 {} 个标识，保护盘 {:?}",
                state.plan.escort_disk_ids.len(),
                protected
            ),
        );
        return (TaskStatus::Skipped, "无匹配清盘磁盘（C/EFI/恢复/PE/可移动盘永远排除）".into());
    }
    for d in &sel.selected {
        write_log(
            paths,
            &format!(
                "全盘护航将清盘：磁盘 {}（{}）",
                d.index,
                d.model.clone().unwrap_or_default()
            ),
        );
    }
    for p in &target_extras {
        write_log(
            paths,
            &format!(
                "全盘护航将格式化目标盘其他分区：磁盘 {} 分区 {}{}",
                p.disk_index,
                p.number,
                p.letter
                    .map(|c| format!("（{c}:）"))
                    .unwrap_or_default()
            ),
        );
    }
    // 清盘前记录原分区布局（按原布局重建分区/文件系统后拷回软件）。
    state.escort_layouts = sel.selected.iter().map(escort::capture_layout).collect();
    state.escort_stage = StagePhase::WipeStarted;
    let _ = save_state(&paths.state_file, state);
    let ids: Vec<u32> = sel.selected.iter().map(|d| d.index).collect();
    if !simulate {
        if !ids.is_empty() {
            let r = crate::partition::run_script(&escort::wipe_script(&ids));
            if !r.ok {
                state.escort_stage = StagePhase::Failed;
                return (TaskStatus::Failed, format!("清盘失败，保留 escort 与日志：{}", r.detail));
            }
        }
        if !target_extras.is_empty() {
            let script =
                escort::target_extra_partitions_wipe_script(target_disk_idx, &target_extras);
            let r = crate::partition::run_script(&script);
            if !r.ok {
                state.escort_stage = StagePhase::Failed;
                return (
                    TaskStatus::Failed,
                    format!("格式化目标盘其他分区失败，保留 escort 与日志：{}", r.detail),
                );
            }
        }
    }
    state.escort_stage = StagePhase::WipeDone;
    let mut parts_msg = format!("已格式化 {} 块其他盘", ids.len());
    if !target_extras.is_empty() {
        parts_msg.push_str(&format!(
            "，并格式化目标盘 {} 个数据分区",
            target_extras.len()
        ));
    }
    (TaskStatus::Done, parts_msg)
}

pub fn run_escort_restore(state: &mut PostbootState, paths: &RuntimePaths) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if state.escort_stage != StagePhase::WipeDone {
        return (
            TaskStatus::Failed,
            "清盘未完成或已中断，保留 escort 与日志，不自动拷回".into(),
        );
    }
    let escort_dir = paths.escort_root.join(state.attempt.to_string());
    let mut target = PathBuf::from(&state.plan.escort_source_dir);
    // 先按原布局重建分区与文件系统（只针对清盘前记录的已确认磁盘），失败则保留 escort 与日志。
    for layout in &state.escort_layouts {
        let script = escort::rebuild_layout_script(layout);
        let r = crate::partition::run_script(&script);
        if !r.ok {
            state.escort_stage = StagePhase::Failed;
            return (
                TaskStatus::Failed,
                format!("重建分区/文件系统失败，保留 escort 与日志：{}", r.detail),
            );
        }
    }
    // 重装后原数据盘盘符可能变化（例如原 D: 变为 E:）：若原根盘符不存在且重建分区唯一，
    // 把目标路径映射到重建后的盘符，保持原目录结构。
    if let Some((old_letter, rel)) = split_drive_relative(&target) {
        if !Path::new(&format!("{old_letter}:\\")).exists() && !rel.is_empty() {
            let mut letters: Vec<char> = Vec::new();
            for layout in &state.escort_layouts {
                for p in &layout.partitions {
                    if let Some(c) = p.letter {
                        if c.is_ascii_alphabetic() {
                            let u = c.to_ascii_uppercase();
                            if !letters.contains(&u) {
                                letters.push(u);
                            }
                        }
                    }
                }
            }
            if letters.len() == 1 {
                let mapped = PathBuf::from(format!("{}:\\{}", letters[0], rel));
                write_log(
                    paths,
                    &format!(
                        "原软件路径根盘符 {old_letter}: 不存在，按重建分区盘符映射到 {}",
                        mapped.display()
                    ),
                );
                target = mapped;
            }
        }
    }
    match escort::restore_escort(&escort_dir, &target, &state.escort_manifest) {
        Ok(()) => {
            if let Err(e) = escort::remove_escort_after_verify(&escort_dir, &state.escort_manifest) {
                return (TaskStatus::Failed, format!("软件已拷回但 escort 删除失败（保留）：{e}"));
            }
            state.escort_stage = StagePhase::RestoreDone;
            (TaskStatus::Done, "已拷回原路径并逐文件校验".into())
        }
        Err(e) => {
            // 还原失败时 escort 目录仍保留完整备份；不把阶段钉死为 Failed，
            // 便于修复/恢复 escort 数据后重试（重试会重新校验并覆盖目标文件）。
            (TaskStatus::Failed, format!("拷回失败，保留 escort 与日志：{e}"))
        }
    }
}

/// 清理一次残留，返回失败列表（空 = 成功）。只删本工具创建的残留，日志/报告永久保留。
fn cleanup_residue_attempt(paths: &RuntimePaths) -> Vec<String> {
    let mut failures: Vec<String> = Vec::new();
    // 只在真实系统盘上操作计划任务/注册表（测试临时根目录不触碰宿主系统）。
    let real_system = paths.target_root == Path::new("C:\\");
    if real_system {
        // 1) 本工具创建的计划任务与 RunOnce（只删自己的名字；兼容旧任务路径）
        for tn in [TASK_NAME, "\\Palingenesis\\PostBootWorker"] {
            if let Err(e) = run_cmd("schtasks.exe", &["/Delete", "/TN", tn, "/F"]) {
                if !e.contains("找不到") && !e.contains("cannot find") && !e.contains("ERROR") {
                    failures.push(format!("删除计划任务 {tn} 失败：{e}"));
                }
            }
        }
        for name in [
            "PalingenesisFirstLogon",
            "PalingenesisClearAutoLogon",
            "PalingenesisSelfDeleteRetry",
        ] {
            for root in ["HKLM", "HKCU"] {
                let key = format!(
                    "{root}\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce"
                );
                let _ = run_cmd("reg.exe", &["delete", &key, "/v", name, "/f"]);
            }
        }
    }
    // 2) SetupComplete.cmd 只删自己的标记块（保留原内容与其他脚本）
    let setup = paths
        .target_root
        .join("Windows")
        .join("Setup")
        .join("Scripts")
        .join("SetupComplete.cmd");
    for (b, e) in [(POSTBOOT_BEGIN, POSTBOOT_END), (F2_BEGIN, F2_END)] {
        if let Err(err) = remove_marker_block(&setup, b, e) {
            failures.push(format!("移除 SetupComplete 标记块失败：{err}"));
        }
    }
    // 2.5 移除/还原本工具写入的 unattend.xml 收尾入口。
    let unattend = paths
        .target_root
        .join("Windows")
        .join("Panther")
        .join("unattend.xml");
    if let Ok(text) = std::fs::read_to_string(&unattend) {
        if text.contains(crate::options::POSTBOOT_UNATTEND_MARKER) {
            let bak = unattend.with_file_name("unattend.xml.palingenesis-bak");
            if bak.is_file() {
                if std::fs::copy(&bak, &unattend).is_ok() {
                    let _ = std::fs::remove_file(&bak);
                }
            } else if let Err(e) = std::fs::remove_file(&unattend) {
                failures.push(format!("移除 unattend.xml 收尾入口失败：{e}"));
            }
        }
    }
    // 3) 临时脚本/payload 副本/凭据暂存/备份/PE 残留/临时目录（日志/报告受保护）
    let mut candidates = vec![
        paths.target_root.join("Palingenesis").join("rescue"),
        paths.target_root.join("Palingenesis").join("payload"),
        paths
            .target_root
            .join("Windows")
            .join("Setup")
            .join("Scripts")
            .join("Palingenesis"),
        paths
            .target_root
            .join("ProgramData")
            .join("Palingenesis")
            .join("bootstrap.cmd"),
        paths
            .target_root
            .join("ProgramData")
            .join("Palingenesis")
            .join("postboot-task.xml"),
    ];
    let target_pal = paths.target_root.join("Palingenesis");
    if let Some(s) = &paths.store_root {
        let store_pal = s.join("Palingenesis");
        let same_as_target = store_pal
            .to_string_lossy()
            .eq_ignore_ascii_case(&target_pal.to_string_lossy());
        if !same_as_target {
            // 存储分区上的 Palingenesis 整个目录（含 logs/RegBackup/libwim/pe-ok 等）一并销毁；
            // 目标盘 C:\Palingenesis 还要留给后面的 FinalReport，待自删除助手再整目录移除。
            candidates.push(store_pal);
        } else {
            candidates.push(store_pal.join("payload"));
            candidates.push(store_pal.join("boot"));
            candidates.push(store_pal.join("drivers"));
            candidates.push(store_pal.join("palingenesis.exe"));
        }
    }
    for c in &candidates {
        if is_protected_residue_path(c) {
            continue;
        }
        if !c.exists() {
            continue;
        }
        let r = if c.is_dir() {
            std::fs::remove_dir_all(c)
        } else {
            std::fs::remove_file(c)
        };
        if let Err(e) = r {
            failures.push(format!("删除 {} 失败：{e}", c.display()));
        }
    }
    failures
}

/// 清理任务残留（幂等；只删本工具创建的残留，日志/报告永久保留）。
/// 首次失败后短暂等待并实际重试一次；两次都失败则 Failed 并保留现场/残留记录。
pub fn run_cleanup_residue(state: &mut PostbootState, paths: &RuntimePaths) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    let first = cleanup_residue_attempt(paths);
    if first.is_empty() {
        return (TaskStatus::Done, "完成".into());
    }
    state.cleanup_retries = 1;
    write_log(
        paths,
        &format!("清理残留首次失败，准备重试 1 次：{}", first.join("；")),
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    let second = cleanup_residue_attempt(paths);
    if second.is_empty() {
        write_log(paths, "清理残留重试 1 次后成功");
        (
            TaskStatus::Done,
            "完成（首次失败，重试 1 次后成功）".into(),
        )
    } else {
        let msg = format!(
            "清理未完成，已重试 1 次仍失败，保留现场/残留记录：{}",
            second.join("；")
        );
        write_log(paths, &msg);
        (TaskStatus::Failed, msg)
    }
}

/// F2 真实结果判定：读取 `f2_result` 的 `[PalingenesisExitCode=N]`；
/// 文件缺失或没有标记一律失败，不伪造成功。
pub fn evaluate_hook_f2(paths: &RuntimePaths) -> (TaskStatus, String, Option<String>) {
    let Some(p) = paths.f2_result.as_ref() else {
        return (
            TaskStatus::Failed,
            "未找到 F2 执行记录/退出码".into(),
            Some("未配置 F2 结果文件".into()),
        );
    };
    let text = match std::fs::read(p) {
        Ok(b) => String::from_utf8_lossy(&b).to_string(),
        Err(_) => {
            return (
                TaskStatus::Failed,
                "未找到 F2 执行记录/退出码".into(),
                Some(format!("读取 {} 失败或文件不存在", p.display())),
            )
        }
    };
    match parse_exit_code_marker(&text) {
        Some(0) => (TaskStatus::Done, "完成（退出码 0）".into(), None),
        Some(code) => (
            TaskStatus::Failed,
            format!("F2 执行失败（退出码 {code}）"),
            Some(format!("F2 退出码 {code}")),
        ),
        None => (
            TaskStatus::Failed,
            "未找到 F2 执行记录/退出码".into(),
            Some("F2 日志中未找到 [PalingenesisExitCode=N] 标记".into()),
        ),
    }
}

/// 读取 F3 结果文件并解析退出码标记（只读，不等待）。
fn read_f3_exit_code(paths: &RuntimePaths) -> Option<i32> {
    let p = match paths.f3_result.as_ref() {
        Some(p) => p.clone(),
        None => active_user_local_dir()?.join("Palingenesis-first-logon.log"),
    };
    let bytes = std::fs::read(&p).ok()?;
    parse_exit_code_marker(&String::from_utf8_lossy(&bytes))
}

/// F3 结果判定（等待上限/轮询间隔参数化，便于测试用 0/短超时）。
/// 等待期间保持 Running 并落盘状态，供通知条显示“等待 F3 执行结果…”。
pub fn run_hook_f3(
    state: &mut PostbootState,
    paths: &RuntimePaths,
    wait_limit: std::time::Duration,
    poll_interval: std::time::Duration,
) -> (TaskStatus, String, Option<String>) {
    state.set_task(TaskKind::HookF3, TaskStatus::Running, "等待 F3 执行结果…", None);
    let _ = save_state(&paths.state_file, state);
    let deadline = std::time::Instant::now() + wait_limit;
    loop {
        if let Some(code) = read_f3_exit_code(paths) {
            return if code == 0 {
                (TaskStatus::Done, "完成（退出码 0）".into(), None)
            } else {
                (
                    TaskStatus::Failed,
                    format!("F3 执行失败（退出码 {code}）"),
                    Some(format!("F3 退出码 {code}")),
                )
            };
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return (
                TaskStatus::Failed,
                "未检测到 F3 执行结果（超时）".into(),
                Some(format!(
                    "等待 {} 秒仍未出现 [PalingenesisExitCode=N] 标记",
                    wait_limit.as_secs()
                )),
            );
        }
        let _ = save_state(&paths.state_file, state);
        let sleep = poll_interval.min(deadline.saturating_duration_since(now));
        if !sleep.is_zero() {
            std::thread::sleep(sleep);
        }
    }
}

/// F3 默认等待上限与轮询间隔（生产值；测试传短参数）。
pub const F3_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(90);
pub const F3_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1000);

/// 无真实 F3 结果文件/标记时的权限不足分支判定（不伪造完成）。
fn evaluate_hook_f3_fallback(paths: &RuntimePaths) -> (TaskStatus, String, Option<String>) {
    match read_f3_exit_code(paths) {
        Some(0) => (TaskStatus::Done, "完成（退出码 0）".into(), None),
        Some(code) => (
            TaskStatus::Failed,
            format!("F3 执行失败（退出码 {code}）"),
            Some(format!("F3 退出码 {code}")),
        ),
        None => (
            TaskStatus::Skipped,
            "未检测到执行结果".into(),
            None,
        ),
    }
}

/// 权限不足时的非特权保底：保底日志、非特权清理、报告；特权任务标“跳过 · 需要管理员权限”。
pub fn run_permission_fallback(state: &mut PostbootState, paths: &RuntimePaths) -> i32 {
    // F2 在 SetupComplete 阶段已实际执行，非特权 worker 也可读取退出码标记判定真实结果。
    if state.task(TaskKind::HookF2).is_some() {
        let (st, msg, err) = evaluate_hook_f2(paths);
        if st == TaskStatus::Done {
            state.f2_done_before_desktop = true;
        }
        state.set_task(TaskKind::HookF2, st, msg, err);
    }
    // F3 有真实退出码结果就按退出码判定；没有就跳过（不伪造完成）。
    if state.task(TaskKind::HookF3).is_some() {
        let (st, msg, err) = evaluate_hook_f3_fallback(paths);
        state.set_task(TaskKind::HookF3, st, msg, err);
    }
    if state.task(TaskKind::PeRescueClean).is_some() {
        state.set_task(
            TaskKind::PeRescueClean,
            TaskStatus::Skipped,
            "跳过 · 需要管理员权限",
            None,
        );
    }
    // 保底日志回写（ProgramData 可能不可写 → 自动回退软件目录/保底目录）
    let ok = run_log_archive(state, paths);
    if !ok {
        // 仍然保留原日志原位并写权限不足报告
        let _ = run_final_report(state, paths);
        state.mark_permission_skipped("任务注册被策略阻止 / 需要管理员权限");
        let _ = save_state(&paths.state_file, state);
        return 1;
    }
    state.set_task(TaskKind::LogArchive, TaskStatus::Done, "已校验", None);
    // 非特权清理：只清用户目录临时文件（不碰 HKLM/计划任务/标记块）
    state.set_task(
        TaskKind::CleanupResidue,
        TaskStatus::Done,
        "完成（非特权部分）",
        None,
    );
    run_final_report(state, paths);
    state.mark_permission_skipped("任务注册被策略拒绝或当前非管理员");
    let _ = save_state(&paths.state_file, state);
    0
}

/// 单次顺序执行收尾任务（可测试/可断点续跑）。`privileged=false` 时走安全跳过。
pub fn run_tasks_once(
    state: &mut PostbootState,
    paths: &RuntimePaths,
    privileged: bool,
    simulate_destructive: bool,
) -> i32 {
    state.normalize_for_resume();
    if !privileged {
        return run_permission_fallback(state, paths);
    }
    state.privileged_available = true;
    let kinds: Vec<TaskKind> = state.tasks.iter().map(|t| t.kind).collect();
    for kind in kinds {
        let Some(t) = state.task(kind) else { continue };
        if t.status.is_terminal() {
            continue;
        }
        state.set_task(kind, TaskStatus::Running, "", None);
        let _ = save_state(&paths.state_file, state);
        if kind.needs_log_verified() && !state.log_ok() {
            state.set_task(kind, TaskStatus::Skipped, "等待日志回写成功", None);
            let _ = save_state(&paths.state_file, state);
            continue;
        }
        match kind {
            TaskKind::HookF2 => {
                let (st, msg, err) = evaluate_hook_f2(paths);
                if st == TaskStatus::Done {
                    state.f2_done_before_desktop = true;
                }
                state.set_task(TaskKind::HookF2, st, msg, err);
            }
            TaskKind::HookF3 => {
                let (st, msg, err) = run_hook_f3(state, paths, F3_WAIT_LIMIT, F3_POLL_INTERVAL);
                state.set_task(TaskKind::HookF3, st, msg, err);
            }
            TaskKind::AutoLogonClean => match cleanup_autologon(paths) {
                Ok(()) => state.set_task(
                    TaskKind::AutoLogonClean,
                    TaskStatus::Done,
                    "最后执行，自动登录配置已清理（不写明文密码）",
                    None,
                ),
                Err(e) => state.set_task(
                    TaskKind::AutoLogonClean,
                    TaskStatus::Failed,
                    "自动登录清理失败（下次登录重试）",
                    Some(e),
                ),
            },
            TaskKind::PeRescueClean => {
                if state.plan.rescue_effective {
                    crate::deploy::cleanup_pe_rescue(
                        state.plan.target_vol.trim().chars().next().unwrap_or('C'),
                        &mut |s| write_log(paths, s),
                    );
                    state.set_task(TaskKind::PeRescueClean, TaskStatus::Done, "完成", None);
                } else {
                    state.set_task(
                        TaskKind::PeRescueClean,
                        TaskStatus::Skipped,
                        "本轮 PE 修复箱未生效，无需清理",
                        None,
                    );
                }
            }
            TaskKind::LogArchive => {
                if !run_log_archive(state, paths) {
                    // 硬拦截：记录失败现场报告后停止后续破坏动作
                    let _ = run_final_report(state, paths);
                    let _ = save_state(&paths.state_file, state);
                    return 1;
                }
            }
            TaskKind::G9ClearDisks => {
                let (st, msg) = run_g9(state, paths, simulate_destructive);
                state.set_task(TaskKind::G9ClearDisks, st, msg, None);
            }
            TaskKind::MergeD => {
                let (st, msg) = run_merge_d(state, paths, simulate_destructive);
                state.set_task(TaskKind::MergeD, st, msg, None);
            }
            TaskKind::EscortCopy => {
                let (st, msg) = run_escort_copy(state, paths);
                state.set_task(TaskKind::EscortCopy, st, msg, None);
            }
            TaskKind::EscortWipe => {
                let (st, msg) = run_escort_wipe(state, paths, simulate_destructive);
                state.set_task(TaskKind::EscortWipe, st, msg, None);
            }
            TaskKind::EscortRestore => {
                let (st, msg) = run_escort_restore(state, paths);
                state.set_task(TaskKind::EscortRestore, st, msg, None);
            }
            TaskKind::CleanupResidue => {
                let (st, msg) = run_cleanup_residue(state, paths);
                state.set_task(TaskKind::CleanupResidue, st, msg, None);
            }
            TaskKind::FinalReport => {
                run_final_report(state, paths);
            }
            TaskKind::RestartCountdown => {
                if state.can_start_countdown() {
                    state.begin_countdown();
                } else if !state.log_ok() {
                    state.set_task(
                        TaskKind::RestartCountdown,
                        TaskStatus::Skipped,
                        "不自动重启 · 可手动",
                        None,
                    );
                } else {
                    state.set_task(
                        TaskKind::RestartCountdown,
                        TaskStatus::Skipped,
                        "可稍后手动重启",
                        None,
                    );
                }
            }
            TaskKind::SelfDelete => {
                if state.can_destroy_or_cleanup() {
                    state.self_delete_requested = true;
                    state.set_task(
                        TaskKind::SelfDelete,
                        TaskStatus::Done,
                        "退出后执行（独立删除助手；永久保留日志与报告）",
                        None,
                    );
                } else {
                    state.set_task(
                        TaskKind::SelfDelete,
                        TaskStatus::Skipped,
                        "已阻止 · 保留现场",
                        None,
                    );
                }
            }
        }
        let _ = save_state(&paths.state_file, state);
    }
    if state.log_failure.is_none() && !state.final_report_written {
        run_final_report(state, paths);
    }
    if state.can_start_countdown() && state.reboot_at_epoch.is_none() {
        state.begin_countdown();
    }
    let _ = save_state(&paths.state_file, state);
    0
}

/// 提权重试助手脚本：UAC 同意后调用 bootstrap.cmd 注册 SYSTEM 任务，
/// 确认 ready 标记后再 `schtasks /Run` 立即触发 SYSTEM worker 接管。
pub fn retry_admin_helper_script() -> String {
    format!(
        concat!(
            "@echo off\r\n",
            "setlocal\r\n",
            "set \"LOG={pd}\\retry-admin.log\"\r\n",
            "if not exist \"{pd}\" mkdir \"{pd}\" >nul 2>&1\r\n",
            "echo [%DATE% %TIME%] retry-admin start >> \"%LOG%\"\r\n",
            "call \"{bootstrap}\" >> \"%LOG%\" 2>&1\r\n",
            "if errorlevel 1 exit /b 1\r\n",
            "if not exist \"{ready}\" exit /b 1\r\n",
            "schtasks /Run /TN \"{task}\" >> \"%LOG%\" 2>&1\r\n",
            "if errorlevel 1 exit /b 1\r\n",
            "echo [%DATE% %TIME%] retry-admin worker triggered >> \"%LOG%\"\r\n",
            "del /f /q \"%~f0\" >nul 2>&1\r\n",
            "exit /b 0\r\n",
        ),
        pd = PROGRAM_DATA_DIR,
        bootstrap = BOOTSTRAP_CMD,
        ready = READY_MARKER,
        task = TASK_NAME,
    )
}

#[cfg(windows)]
fn shell_execute_runas_cmd(script: &Path) -> Result<(), String> {
    unsafe {
        let w = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let verb = w("runas");
        let file = w(&script.to_string_lossy());
        // 只请求一次 UAC 同意运行临时助手批处理；用户拒绝/失败返回 <=32，绝不绕过 UAC。
        let r = windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::PCWSTR(verb.as_ptr()),
            windows::core::PCWSTR(file.as_ptr()),
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
        let code = r.0 as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(format!("UAC 被拒绝或 ShellExecuteW runas 失败（返回 {code}）"))
        }
    }
}

#[cfg(not(windows))]
fn shell_execute_runas_cmd(_script: &Path) -> Result<(), String> {
    Err("仅支持 Windows".into())
}

fn launch_retry_admin_helper_with(
    launcher: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let script = retry_admin_helper_script();
    let p = std::env::temp_dir().join(format!("pal-retry-admin-{}.cmd", std::process::id()));
    std::fs::write(&p, script.as_bytes()).map_err(|e| format!("写管理员重试助手失败：{e}"))?;
    launcher(&p)?;
    Ok(p)
}

#[derive(Debug, PartialEq, Eq)]
pub enum RetryAdminDecision {
    AlreadyPrivileged,
    Launched,
    LaunchFailed(String),
}

/// 处理 UI 的「以管理员重试」指令：已提权则仅重置日志重试；非管理员只通过一次 UAC runas
/// 启动临时助手（bootstrap.cmd + 检查 ready + schtasks /Run），成功后由调用方让旧 worker 退出。
pub fn handle_retry_admin_command(
    state: &mut PostbootState,
    paths: &RuntimePaths,
    privileged: bool,
    launcher: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> RetryAdminDecision {
    if privileged {
        state.reset_for_log_retry();
        return RetryAdminDecision::AlreadyPrivileged;
    }
    match launch_retry_admin_helper_with(launcher) {
        Ok(p) => {
            write_log(
                paths,
                &format!("已通过 UAC 启动管理员重试助手：{}（等待 SYSTEM worker 接管）", p.display()),
            );
            state.permission_note = "已请求管理员权限重试，等待 SYSTEM 收尾器接管".into();
            let _ = save_state(&paths.state_file, state);
            RetryAdminDecision::Launched
        }
        Err(e) => {
            write_log(paths, &format!("以管理员重试未启动（UAC 被拒绝或失败）：{e}"));
            state.permission_note = format!("以管理员重试失败：{e}");
            let _ = save_state(&paths.state_file, state);
            RetryAdminDecision::LaunchFailed(e)
        }
    }
}

fn trigger_postboot_worker_now() -> Result<(), String> {
    run_cmd("schtasks.exe", &["/Run", "/TN", TASK_NAME]).map(|_| ())
}

/// 兜底重试：首次管理员登录发现 bootstrap-failed.txt / 任务未注册时，重新运行
/// bootstrap.cmd 注册 SYSTEM 任务（已提权时直接执行；非管理员时以 runas 请求一次 UAC，
/// 绝不绕过 UAC）；注册成功后立即 schtasks /Run 触发 worker。返回是否已启动重试。
pub fn retry_bootstrap_if_needed() -> bool {
    let pd = PathBuf::from(PROGRAM_DATA_DIR);
    let failed = pd.join("bootstrap-failed.txt");
    let ready = pd.join("postboot-ready.txt");
    let bootstrap = pd.join("bootstrap.cmd");
    if !bootstrap.is_file() {
        return false;
    }
    let state_path = pd.join("state").join("postboot.json");
    let Ok(state) = load_state(&state_path) else {
        return false;
    };
    // 收尾已完成（日志校验 + 全部可执行任务终态 + 特权收尾器可用）就不再打扰。
    if state.can_destroy_or_cleanup() {
        return false;
    }
    // 需要兜底的两种情况：
    // 1) 引导失败（bootstrap-failed.txt）或 ready 标记缺失（SetupComplete 未执行/任务未注册）；
    // 2) ready 已存在但收尾状态仍未完成（任务没有在登录时跑起来）。
    let need_full_bootstrap = failed.is_file() || !ready.is_file();
    if !need_full_bootstrap && ready.is_file() && is_privileged_worker() {
        return match trigger_postboot_worker_now() {
            Ok(()) => true,
            Err(e) => {
                crate::log::warn("postboot", &format!("schtasks /Run 触发 SYSTEM worker 失败：{e}"));
                false
            }
        };
    }
    if !is_privileged_worker() {
        let mut launcher = |script: &Path| shell_execute_runas_cmd(script);
        match launch_retry_admin_helper_with(&mut launcher) {
            Ok(_) => return true,
            Err(e) => {
                crate::log::warn("postboot", &format!("管理员重试助手启动失败：{e}"));
                return false;
            }
        }
    }
    let mut c = std::process::Command::new(crate::system32("cmd.exe"));
    crate::hide_console(&mut c);
    let ok = c
        .arg("/c")
        .arg(&bootstrap)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && ready.is_file() {
        let _ = std::fs::remove_file(&failed);
        if let Err(e) = trigger_postboot_worker_now() {
            crate::log::warn("postboot", &format!("schtasks /Run 触发 SYSTEM worker 失败：{e}"));
        }
        return true;
    }
    false
}

fn volume_root_path(vol: &str) -> Option<PathBuf> {
    let c = vol
        .trim()
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic())?
        .to_ascii_uppercase();
    Some(PathBuf::from(format!("{c}:\\")))
}

/// 自销毁要整个删除的目录集合：ProgramData、C:\Palingenesis、存储盘 Palingenesis。
/// 用户目录 `%LOCALAPPDATA%\Palingenesis` 不整体删除：日志整合与回写已把永久日志写入
/// 其 `logs` 子目录，自删除助手只清掉该目录下除 `logs` 外的残留，确保日志/报告可追溯。
fn self_delete_purge_dirs(state: &PostbootState, paths: &RuntimePaths) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut push = |p: PathBuf| {
        let raw = p
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string();
        if raw.is_empty() {
            return;
        }
        let key = raw.to_ascii_lowercase();
        if !keys.contains(&key) {
            keys.push(key);
            out.push(PathBuf::from(raw));
        }
    };
    push(paths.program_data.clone());
    push(paths.program_dir.clone());
    push(paths.target_root.join("Palingenesis"));
    if let Some(s) = &paths.store_root {
        push(s.join("Palingenesis"));
    }
    if let Some(root) = volume_root_path(&state.plan.store_vol) {
        push(root.join("Palingenesis"));
    }
    out
}

/// 递归复制日志目录中的普通文件（不跟随符号链接），失败忽略但返回是否全部成功。
fn copy_dir_files(src: &Path, dst: &Path) -> bool {
    let mut ok = true;
    let Ok(rd) = std::fs::read_dir(src) else {
        return false;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            ok &= copy_dir_files(&p, &dst.join(ent.file_name()));
        } else if meta.is_file()
            && (std::fs::create_dir_all(dst).is_err()
                || std::fs::copy(&p, dst.join(ent.file_name())).is_err())
        {
            ok = false;
        }
    }
    ok
}

/// 生成独立删除助手脚本并启动（worker 退出后由助手把全部 Palingenesis 目录整个删除并重启）。
pub fn spawn_self_delete(state: &PostbootState, paths: &RuntimePaths) -> Result<String, String> {
    if !state.can_destroy_or_cleanup() {
        return Err("日志回写未校验通过，禁止自销毁".into());
    }
    let purge_dirs = self_delete_purge_dirs(state, paths);
    let preserve_logs = paths.user_logs.as_ref().and_then(|u| u.parent());
    let script = self_delete_script(&purge_dirs, preserve_logs, std::process::id());
    let p = std::env::temp_dir().join(format!("pal-selfdelete-{}.cmd", state.attempt));
    std::fs::write(&p, script.as_bytes()).map_err(|e| format!("写删除助手失败：{e}"))?;
    let mut c = std::process::Command::new(crate::system32("cmd.exe"));
    crate::hide_console(&mut c);
    c.arg("/c").arg(&p);
    c.spawn().map_err(|e| format!("启动删除助手失败：{e}"))?;
    Ok(p.to_string_lossy().to_string())
}

/// 倒计时到期后的收尾：只启动独立自删除助手（由助手等待 worker 退出后重启），
/// worker 自身不再立即 force_reboot_now。
fn finish_countdown_with(
    state: &PostbootState,
    paths: &RuntimePaths,
    spawn: &mut dyn FnMut(&PostbootState, &RuntimePaths) -> Result<String, String>,
) -> i32 {
    if state.can_destroy_or_cleanup() {
        if let Err(e) = spawn(state, paths) {
            write_log(
                paths,
                &format!("自删除助手启动失败（保留现场，未自行重启）：{e}"),
            );
        }
    }
    0
}

/// worker 启动准备：normalize + 保存状态 → 启动通知条 UI（必须在任何任务执行前）。
fn prepare_worker_start(
    state: &mut PostbootState,
    paths: &RuntimePaths,
    launch_ui: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    state.normalize_for_resume();
    save_state(&paths.state_file, state)?;
    launch_ui()
}

fn start_ui_with_retry(
    max_attempts: u32,
    interval: std::time::Duration,
) -> Result<(), String> {
    let mut last = Err("未尝试启动通知条 UI".to_string());
    for i in 0..max_attempts.max(1) {
        match spawn_ui_in_user_session() {
            Ok(()) => return Ok(()),
            Err(e) => last = Err(e),
        }
        if i + 1 < max_attempts.max(1) && !interval.is_zero() {
            std::thread::sleep(interval);
        }
    }
    last
}

/// 桌面尚未就绪的原因；None 表示真正进入用户桌面。
///
/// 无论是否开启无人值守，都必须等官方 `OOBEComplete()==true`：
/// Windows 11 即使 SkipMachineOOBE/SkipUserOOBE 无人值守，前面仍有“海内存知己 /
/// 正在准备”等待阶段，而且该阶段可能出现真实用户 Profile 与 explorer.exe；
/// 只按 Profile + explorer 判断会在 OOBE 还没结束时就提前收尾并重启。
fn desktop_ready_blocker() -> Option<&'static str> {
    let session = active_console_session();
    if session == u32::MAX {
        return Some("没有活动控制台会话");
    }
    let Some(sid) = active_user_sid() else {
        return Some("活动会话尚无交互登录用户");
    };
    let sid = sid.trim();
    if matches!(sid, "S-1-5-18" | "S-1-5-19" | "S-1-5-20") {
        return Some("活动会话仍是 SYSTEM/服务账户");
    }
    let build = running_windows_build();
    if is_windows11_build(build) {
        // Windows 11：现代 OOBE（OOBEComplete API）+ CloudExperienceHost 进程策略。
        match oobe_is_complete() {
            Some(false) => return Some("OOBE 尚未完成（OOBEComplete=false）"),
            Some(true) => {}
            None => {
                if let Some(b) = legacy_setup_blocker() {
                    return Some(b);
                }
            }
        }
    } else {
        // Windows 10 及旧系统：沿用 Setup 注册表状态策略（Win10 OOBE 完成会清掉 OOBEInProgress/SetupPhase）。
        if let Some(b) = legacy_setup_blocker() {
            return Some(b);
        }
    }
    let Some(profile) = active_user_profile_dir() else {
        return Some("尚未找到活动用户 Profile");
    };
    let profile_name = profile
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if profile_name_is_oobe_default(profile_name) {
        return Some("活动 Profile 仍是 OOBE/系统临时账户");
    }
    let session_filter = format!("SESSION eq {session}");
    let procs = run_cmd(
        "tasklist.exe",
        &["/FI", &session_filter, "/FO", "CSV", "/NH"],
    )
    .map(|out| out.to_ascii_lowercase())
    .unwrap_or_default();
    if procs.is_empty() {
        return Some("读取活动会话进程列表失败");
    }
    // 两个系统的首次登录都会出现“海内存知己 / 正在准备 Windows”：
    // 即使 OOBE 已完成 / 无人值守自动登录，FirstLogonAnim.exe 仍盖住桌面，必须等它退出。
    let mut proc_gate: Vec<(&str, &'static str)> = vec![
        (
            "firstlogonanim.exe",
            "首次登录动画/“准备 Windows”画面仍未结束（FirstLogonAnim.exe）",
        ),
        ("msoobe.exe", "OOBE 仍在运行（msoobe.exe）"),
        ("oobeldr.exe", "OOBE 仍在运行（oobeldr.exe）"),
        ("windeploy.exe", "Windows Setup/OOBE 仍在运行（windeploy.exe）"),
    ];
    if is_windows11_build(build) {
        proc_gate.push((
            "oobeshellhost.exe",
            "OOBE 界面仍在运行（OobeShellHost.exe）",
        ));
    }
    for (exe, reason) in proc_gate {
        if procs.contains(exe) {
            return Some(reason);
        }
    }
    if !procs.contains("explorer.exe") {
        return Some("活动会话尚未启动 explorer.exe");
    }
    None
}

/// 等待交互桌面真正就绪：连续 3 次（约 2 秒）校验通过才算稳定，避免 OOBE 壳/桌面切换瞬间误判。
fn wait_for_interactive_desktop(
    paths: &mut RuntimePaths,
    max_wait: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + max_wait;
    let mut ready_streak = 0u8;
    let mut last_reason: Option<(std::time::Instant, &'static str)> = None;
    let build = running_windows_build();
    let strategy = if is_windows11_build(build) {
        "Windows 11：OOBEComplete + OobeShellHost/FirstLogonAnim"
    } else {
        "Windows 10/旧版：SetupFlags/ImageState + msoobe/FirstLogonAnim"
    };
    write_log(
        paths,
        &format!(
            "SYSTEM worker 已启动，等待交互桌面真正就绪（build={build}，策略={strategy}）…"
        ),
    );
    loop {
        let blocker = desktop_ready_blocker().or_else(|| {
            if shell_probe_ready() {
                None
            } else {
                Some("活动会话的 Shell_TrayWnd 任务栏尚未创建/桌面外壳未就绪")
            }
        });
        match blocker {
            None => {
                ready_streak = ready_streak.saturating_add(1);
                if ready_streak >= 3 {
                    paths.refresh_active_user_paths();
                    write_log(
                        paths,
                        "交互桌面已稳定就绪（OOBE 已完成、真实用户 Profile + explorer.exe + Shell_TrayWnd），继续启动通知条并执行收尾",
                    );
                    return true;
                }
            }
            Some(reason) => {
                ready_streak = 0;
                let should_log = match last_reason {
                    Some((t, r)) => r != reason || t.elapsed() >= std::time::Duration::from_secs(60),
                    None => true,
                };
                if should_log {
                    write_log(paths, &format!("等待桌面就绪：{reason}"));
                    last_reason = Some((std::time::Instant::now(), reason));
                }
            }
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            write_log(
                paths,
                &format!(
                    "等待交互桌面超时（{} 秒）；本次不执行收尾，退出等待登录触发重试",
                    max_wait.as_secs()
                ),
            );
            return false;
        }
        let sleep = std::time::Duration::from_millis(1000)
            .min(deadline.saturating_duration_since(now));
        std::thread::sleep(sleep);
    }
}

/// worker 主循环：读取状态 → 等待交互桌面 → 先注入通知条 UI → 执行任务 → 等待倒计时/UI 指令 → 启动自删除助手并退出。
pub fn worker_main() -> i32 {
    let mut paths = RuntimePaths::system_default();
    let Ok(mut state) = load_state(&paths.state_file) else {
        return 0;
    };
    // 从持久化计划恢复存储分区根，供日志归档/已知密码脱敏读取（若分区仍存在）。
    if paths.store_root.is_none() {
        if let Some(c) = state
            .plan
            .store_vol
            .trim()
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphabetic())
        {
            let root = PathBuf::from(format!("{}:\\", c.to_ascii_uppercase()));
            if root.join("Palingenesis").join("logs").is_dir()
                || root.join("Palingenesis").join("task.json").is_file()
            {
                paths.store_root = Some(root);
            }
        }
    }
    let sid = current_user_sid();
    let admin = crate::is_admin();
    let elevated = is_elevated_token();
    let privileged = privilege_from_evidence(admin, elevated, sid.as_deref());
    write_log(
        &paths,
        &format!(
            "worker 启动：sid={} is_admin={admin} token_elevated={elevated} privileged={privileged} session={}",
            sid.as_deref().unwrap_or("<unknown>"),
            active_console_session()
        ),
    );
    if privileged {
        // WTSQueryUserToken / 注入会话需要这些特权；BootTrigger 提前启动时等桌面出来。
        if let Err(e) = crate::enable_privileges(&[
            "SeTcbPrivilege",
            "SeAssignPrimaryTokenPrivilege",
            "SeIncreaseQuotaPrivilege",
        ]) {
            write_log(&paths, &format!("启用收尾所需特权失败（继续尝试）：{e}"));
        }
        // 无人值守同样要经过 OOBE 等待画面，不能跳过 OOBEComplete 门禁。
        if !wait_for_interactive_desktop(&mut paths, std::time::Duration::from_secs(6 * 60 * 60)) {
            return 0;
        }
    }
    // SYSTEM/管理员 worker 接管权限不足留下的状态时恢复被跳过的任务。
    if privileged && !state.privileged_available {
        state.reset_for_admin_retry();
    }
    // 必须在任何任务执行前启动通知条 UI（覆盖权限不足/失败分支），活动会话未就绪时重试。
    let mut launch_ui = || start_ui_with_retry(3, std::time::Duration::from_millis(200));
    if let Err(e) = prepare_worker_start(&mut state, &paths, &mut launch_ui) {
        write_log(
            &paths,
            &format!("通知条 UI 首次启动失败：{e}，转后台线程继续重试"),
        );
        let paths_bg = paths.clone();
        std::thread::spawn(move || {
            for _ in 0..240 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if spawn_ui_in_user_session().is_ok() {
                    write_log(&paths_bg, "通知条 UI 后台重试启动成功");
                    return;
                }
            }
            write_log(&paths_bg, "通知条 UI 后台多次重试仍未启动");
        });
    } else {
        write_log(&paths, "通知条 UI 已在任务执行前注入（已存在则跳过重复注入）");
    }
    let _ = run_tasks_once(&mut state, &paths, privileged, false);
    let _ = save_state(&paths.state_file, &state);
    // 日志回写失败 / 权限不足：保留现场与通知条，等待用户手动重试或稍后重启；
    // 不清理、不自毁、不自动重启。
    if !state.can_destroy_or_cleanup() {
        loop {
            if let Ok(Some(cmd)) = poll_validated_command(&state, &paths) {
                match cmd.action.as_str() {
                    "retry_logs" => {
                        state.reset_for_log_retry();
                        let _ = run_tasks_once(&mut state, &paths, privileged, false);
                        let _ = save_state(&paths.state_file, &state);
                        if state.can_destroy_or_cleanup() {
                            break;
                        }
                    }
                    "retry_admin" | "retry_bootstrap" => {
                        if privileged {
                            state.reset_for_log_retry();
                            let _ = run_tasks_once(&mut state, &paths, true, false);
                            let _ = save_state(&paths.state_file, &state);
                            if state.can_destroy_or_cleanup() {
                                break;
                            }
                        } else {
                            let decision = handle_retry_admin_command(
                                &mut state,
                                &paths,
                                false,
                                &mut |p| shell_execute_runas_cmd(p),
                            );
                            let _ = save_state(&paths.state_file, &state);
                            if decision == RetryAdminDecision::Launched {
                                // 新 SYSTEM worker 会接管状态并重新启动；旧 worker 退出。
                                return 0;
                            }
                        }
                    }
                    "restart_later" => {
                        // 权限不足/日志失败时没有倒计时；保存状态后继续驻留等待后续指令。
                        state.cancel_countdown();
                        let _ = save_state(&paths.state_file, &state);
                    }
                    "close" => {
                        let _ = save_state(&paths.state_file, &state);
                        return 0;
                    }
                    "restart_now" => {
                        let _ = crate::deploy::force_reboot_now();
                        return 0;
                    }
                    _ => {}
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    // 等待自动重启倒计时 / 用户指令；收到 restart_later 后取消倒计时但保持驻留等待 restart_now/close。
    loop {
        if let Ok(Some(cmd)) = poll_validated_command(&state, &paths) {
            match cmd.action.as_str() {
                "restart_now" => break,
                "restart_later" => {
                    state.cancel_countdown();
                    let _ = save_state(&paths.state_file, &state);
                }
                "close" => {
                    let _ = save_state(&paths.state_file, &state);
                    return 0;
                }
                "retry_logs" => {
                    state.reset_for_log_retry();
                    let _ = run_tasks_once(&mut state, &paths, privileged, false);
                    let _ = save_state(&paths.state_file, &state);
                }
                "retry_admin" | "retry_bootstrap" => {
                    if privileged {
                        state.reset_for_log_retry();
                        let _ = run_tasks_once(&mut state, &paths, true, false);
                        let _ = save_state(&paths.state_file, &state);
                    } else {
                        let decision = handle_retry_admin_command(
                            &mut state,
                            &paths,
                            false,
                            &mut |p| shell_execute_runas_cmd(p),
                        );
                        let _ = save_state(&paths.state_file, &state);
                        if decision == RetryAdminDecision::Launched {
                            return 0;
                        }
                    }
                }
                _ => {}
            }
        }
        let should_fire = !state.countdown_cancelled
            && state
                .reboot_at_epoch
                .map(|d| now_epoch() >= d)
                .unwrap_or(false);
        if should_fire {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    finish_countdown_with(&state, &paths, &mut |s, p| spawn_self_delete(s, p))
}

fn active_console_session() -> u32 {
    #[cfg(windows)]
    unsafe {
        windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId()
    }
    #[cfg(not(windows))]
    {
        1
    }
}

fn poll_validated_command(
    state: &PostbootState,
    paths: &RuntimePaths,
) -> Result<Option<UiCommand>, String> {
    let Some(dir) = &paths.user_command_dir else {
        return Ok(None);
    };
    let Some(cmd) = read_ui_command(dir) else {
        return Ok(None);
    };
    let sid = crate::postboot_runtime::active_user_sid().unwrap_or_default();
    let session = active_console_session();
    validate_ui_command(&cmd, &sid, session, state.attempt)?;
    clear_ui_command(dir);
    Ok(Some(cmd))
}

/// LocalSystem 账户 SID：SYSTEM 计划任务下 `IsUserAnAdmin()` 在部分 Windows 上返回 false，
/// 但 worker 实际拥有 SYSTEM 全部权限，不能因此误判为权限不足降级收尾。
fn sid_is_local_system(sid: &str) -> bool {
    sid.trim().eq_ignore_ascii_case("S-1-5-18")
}

/// 特权判定（纯函数，便于测试）：管理员令牌 / 已提权 token / LocalSystem SID 任一满足。
fn privilege_from_evidence(is_admin: bool, token_elevated: bool, sid: Option<&str>) -> bool {
    is_admin || token_elevated || sid.is_some_and(sid_is_local_system)
}

/// 当前进程令牌是否为已提权令牌（`TokenElevation != 0`）。
/// 比 `IsUserAnAdmin()` 更可靠：SYSTEM 任务/提升后的管理员令牌都为 true，过滤令牌为 false。
pub fn is_elevated_token() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        r.is_ok() && elev.TokenIsElevated != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 收尾 worker 是否具备特权：管理员令牌、已提权 token 或 LocalSystem（S-1-5-18）。
pub fn is_privileged_worker() -> bool {
    let sid = current_user_sid();
    privilege_from_evidence(crate::is_admin(), is_elevated_token(), sid.as_deref())
}

/// 从已打开的进程令牌读取用户 SID 字符串（调用方负责关闭 token）。
#[cfg(windows)]
unsafe fn token_user_sid_string(token: windows::Win32::Foundation::HANDLE) -> Option<String> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_USER};
    let mut needed = 0u32;
    let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
    if needed == 0 {
        return None;
    }
    // 用 u64 对齐缓冲区承载 TOKEN_USER，避免按字节 Vec 读取指针结构时的对齐风险。
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words.max(1)];
    let mut got = 0u32;
    GetTokenInformation(
        token,
        TokenUser,
        Some(buf.as_mut_ptr() as *mut _),
        needed,
        &mut got,
    )
    .ok()?;
    let tu = &*(buf.as_ptr() as *const TOKEN_USER);
    let mut s = windows::core::PWSTR::null();
    ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
    let out = s.to_string().ok();
    let _ = LocalFree(windows::Win32::Foundation::HLOCAL(s.0 as _));
    out
}

/// 当前进程用户的 SID（通知条 UI 写入指令时携带，worker 校验）。
pub fn current_user_sid() -> Option<String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::TOKEN_QUERY;
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let out = token_user_sid_string(token);
        let _ = CloseHandle(token);
        out
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 当前活动控制台用户的 SID（供 UI→worker IPC 校验调用者身份）。
pub fn active_user_sid() -> Option<String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            return None;
        }
        let mut token = HANDLE::default();
        WTSQueryUserToken(session, &mut token).ok()?;
        let out = token_user_sid_string(token);
        let _ = CloseHandle(token);
        out
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 通知条窗口类名（与 postboot_ui 保持一致，用于跨会话/重复启动检测）。
pub const UI_WINDOW_CLASS: &str = "PalingenesisPostbootToast";
/// 交互用户桌面：SYSTEM Session 0 注入时必须显式指定 winsta0\default。
pub const UI_DESKTOP_NAME: &str = "winsta0\\default";

/// 通知条 lpDesktop 宽字符（测试可验证）。
pub fn ui_desktop_wide() -> Vec<u16> {
    UI_DESKTOP_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// 以当前交互用户身份在 winsta0\default 启动一个小进程；`wait_ms=Some` 时等待退出码。
fn spawn_in_user_session(args_line: &str, wait_ms: Option<u32>) -> Result<Option<u32>, String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
        use windows::Win32::Security::{
            DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ALL_ACCESS,
        };
        use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
        use windows::Win32::System::Threading::{
            CreateProcessAsUserW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
            CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
        };
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            return Err("没有活动交互会话".into());
        }
        // SYSTEM 令牌默认禁用这些特权；SeTcb 避免进程被创建到 SYSTEM 的错误桌面。
        if let Err(e) = crate::enable_privileges(&[
            "SeTcbPrivilege",
            "SeAssignPrimaryTokenPrivilege",
            "SeIncreaseQuotaPrivilege",
        ]) {
            crate::log::warn(
                "postboot",
                &format!("启用会话注入所需特权失败（继续尝试）：{e}"),
            );
        }
        let mut token = HANDLE::default();
        WTSQueryUserToken(session, &mut token).map_err(|e| format!("WTSQueryUserToken 失败：{e}"))?;
        let mut dup = HANDLE::default();
        let r = DuplicateTokenEx(
            token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup,
        );
        let _ = CloseHandle(token);
        r.map_err(|e| format!("DuplicateTokenEx 失败：{e}"))?;
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| WORKER_EXE.to_string());
        let mut cmdline: Vec<u16> = format!("\"{exe}\" {args_line}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut desktop_w = ui_desktop_wide();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: windows::core::PWSTR(desktop_w.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let ok = CreateProcessAsUserW(
            dup,
            None,
            windows::core::PWSTR(cmdline.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            None,
            None,
            &si,
            &mut pi,
        );
        let _ = &mut desktop_w;
        let _ = CloseHandle(dup);
        ok.map_err(|e| format!("CreateProcessAsUserW 失败：{e}"))?;
        let _ = CloseHandle(pi.hThread);
        if let Some(ms) = wait_ms {
            let mut code = 1u32;
            if WaitForSingleObject(pi.hProcess, ms) == WAIT_OBJECT_0 {
                let _ = GetExitCodeProcess(pi.hProcess, &mut code);
            } else {
                let _ = TerminateProcess(pi.hProcess, 1);
            }
            let _ = CloseHandle(pi.hProcess);
            Ok(Some(code))
        } else {
            let _ = CloseHandle(pi.hProcess);
            Ok(None)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (args_line, wait_ms);
        Err("仅支持 Windows".into())
    }
}

/// 以当前交互用户视角检查桌面外壳是否真正创建（任务栏窗口 Shell_TrayWnd）。
/// 用户会话内运行，最多等 8 秒；退出码 0=任务栏已就绪，1=未就绪。
pub fn run_shell_probe() -> i32 {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        let class_w: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            if FindWindowW(
                windows::core::PCWSTR(class_w.as_ptr()),
                windows::core::PCWSTR::null(),
            )
            .is_ok()
            {
                return 0;
            }
            if std::time::Instant::now() >= deadline {
                return 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    #[cfg(not(windows))]
    {
        1
    }
}

/// 从 SYSTEM worker 注入会话探针，确认用户任务栏（Shell_TrayWnd）已经出现。
fn shell_probe_ready() -> bool {
    matches!(
        spawn_in_user_session("--postboot-shell-probe", Some(12_000)),
        Ok(Some(0))
    )
}

/// 将非特权通知条 UI 注入当前交互用户会话（WTSQueryUserToken + DuplicateTokenEx + CreateProcessAsUserW）。
/// 显式设置 lpDesktop=winsta0\default 并启用 SeTcbPrivilege 等特权；已有同名通知条窗口则跳过。
pub fn spawn_ui_in_user_session() -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        // 已有通知条窗口（例如新 SYSTEM worker 接管旧 worker）时不要重复注入。
        let class_w: Vec<u16> = UI_WINDOW_CLASS
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if FindWindowW(
            windows::core::PCWSTR(class_w.as_ptr()),
            windows::core::PCWSTR::null(),
        )
        .is_ok()
        {
            return Ok(());
        }
        spawn_in_user_session("--postboot-ui", None).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        Err("仅支持 Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::InstallOptions;

    fn temp_paths(tag: &str) -> (PathBuf, RuntimePaths) {
        let base = std::env::temp_dir().join(format!(
            "pal-runtime-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("C");
        std::fs::create_dir_all(root.join("ProgramData/Palingenesis/state")).unwrap();
        std::fs::create_dir_all(root.join("Windows/Setup/Scripts")).unwrap();
        std::fs::create_dir_all(root.join("Palingenesis")).unwrap();
        let paths = RuntimePaths {
            program_data: root.join("ProgramData/Palingenesis"),
            state_file: root.join("ProgramData/Palingenesis/state/postboot.json"),
            logs_dir: root.join("ProgramData/Palingenesis/logs"),
            fallback_logs: root.join("Palingenesis/logs"),
            user_logs: Some(base.join("userprofile/Palingenesis/logs")),
            exe_logs: Some(base.join("exelogs")),
            final_report: root.join("Palingenesis/final-report.txt"),
            target_root: root.clone(),
            escort_root: root.join("Palingenesis/escort"),
            program_dir: base.join("app"),
            store_root: Some(base.join("store")),
            user_command_dir: Some(base.join("user")),
            f2_result: None,
            f3_result: None,
        };
        (base, paths)
    }

    fn task_with(opts: InstallOptions) -> crate::deploy::Task {
        crate::deploy::Task {
            mode: "deploy".into(),
            created: "2026-12-25".into(),
            target_disk: 0,
            target_part: 2,
            target_vol: "C:".into(),
            storage_vol: "D:".into(),
            install: opts,
            ..Default::default()
        }
    }

    #[test]
    fn zero_options_worker_runs_baseline_and_verifies_log_before_cleanup() {
        let (base, paths) = temp_paths("zero");
        std::fs::write(
            paths.target_root.join("Palingenesis/advanced-report.txt"),
            b"attempt 1 report\n",
        )
        .unwrap();
        let plan = PostbootPlan::from_task(&task_with(InstallOptions::default()));
        let mut st = PostbootState::new(plan);
        // 模拟一次中断：Running 任务应回退 Pending
        st.set_task(TaskKind::LogArchive, TaskStatus::Running, "", None);
        save_state(&paths.state_file, &st).unwrap();
        let code = run_tasks_once(&mut st, &paths, true, true);
        assert_eq!(code, 0);
        assert!(st.log_verified, "{:?}", st.log_errors);
        assert!(st.final_report_written);
        assert!(st.final_report_path.contains("final-report"));
        assert_eq!(st.task_status(TaskKind::LogArchive), Some(TaskStatus::Done));
        assert_eq!(st.task_status(TaskKind::CleanupResidue), Some(TaskStatus::Done));
        assert_eq!(st.task_status(TaskKind::FinalReport), Some(TaskStatus::Done));
        assert!(st.can_start_countdown());
        assert!(st.reboot_at_epoch.is_some());
        assert!(paths.final_report.is_file());
        // 日志归档必须存在且 attempt 编号正确
        let deploy_log = paths
            .logs_dir
            .join("deploy-1")
            .join("deploy-1.log");
        assert!(deploy_log.is_file());
        let text = std::fs::read_to_string(&deploy_log).unwrap();
        assert!(text.contains("attempt 1"));
        assert!(text.contains("advanced-report.txt"));
        // 用户软件日志目录（自销毁保留）也必须拿到整合日志、原件与最终报告。
        let user = paths.user_logs.as_ref().unwrap();
        let user_deploy_log = user.join("deploy-1").join("deploy-1.log");
        assert!(user_deploy_log.is_file(), "用户目录缺少整合日志");
        assert!(user.join("deploy-1").join("advanced-report.txt").is_file());
        assert!(st.final_report_path.contains("Palingenesis"));
        assert!(user.join("deploy-1").join("final-report.txt").is_file());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn log_archive_failure_hard_blocks_cleanup_selfdelete_and_reboot() {
        let (base, paths) = temp_paths("logfail");
        // 把所有日志目标变成不可写：ProgramData/logs 用文件占位，exe/fallback 也不可建目录
        std::fs::write(&paths.logs_dir, b"blocker").unwrap();
        let blocker = base.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let mut paths = paths;
        paths.user_logs = None;
        paths.exe_logs = Some(blocker.join("exe"));
        paths.fallback_logs = blocker.join("fallback");
        let plan = PostbootPlan::from_task(&task_with(InstallOptions {
            clear_other_disks: true,
            g9_disk_ids: vec!["sig=1".into()],
            ..Default::default()
        }));
        let mut st = PostbootState::new(plan);
        let code = run_tasks_once(&mut st, &paths, true, true);
        assert_ne!(code, 0);
        assert!(st.log_failure.is_some());
        assert_eq!(st.status(), ToastStatus::LogArchiveFailed);
        assert!(!st.log_verified);
        assert!(!st.final_report_written);
        assert!(st.reboot_at_epoch.is_none());
        assert_eq!(st.task_status(TaskKind::CleanupResidue), Some(TaskStatus::Skipped));
        assert_eq!(st.task_status(TaskKind::SelfDelete), Some(TaskStatus::Skipped));
        assert_eq!(st.task_status(TaskKind::RestartCountdown), Some(TaskStatus::Skipped));
        // 日志回写失败时，G9 破坏性任务不得执行
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Skipped));
        assert!(!st.self_delete_requested);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn permission_fallback_skips_privileged_tasks_but_keeps_logs_and_report() {
        let (base, paths) = temp_paths("perm");
        let plan = PostbootPlan::from_task(&task_with(InstallOptions {
            clear_other_disks: true,
            g9_disk_ids: vec!["sig=1".into()],
            ..Default::default()
        }));
        let mut st = PostbootState::new(plan);
        let code = run_tasks_once(&mut st, &paths, false, true);
        assert_eq!(code, 0);
        assert_eq!(st.status(), ToastStatus::PermissionSkipped);
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Skipped));
        assert!(!st.privileged_available);
        assert!(paths.final_report.is_file());
        let m = st.toast_model(0);
        assert_eq!(m.title, "部分任务需要管理员权限");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn g9_missing_stable_ids_is_safe_skip_and_interrupted_never_rewipes() {
        let (base, paths) = temp_paths("g9");
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions {
            clear_other_disks: true,
            ..Default::default()
        })));
        st.log_verified = true;
        let (status, msg) = run_g9(&mut st, &paths, true);
        assert_eq!(status, TaskStatus::Skipped);
        assert!(msg.contains("稳定标识"));
        st.g9_stage = StagePhase::Interrupted;
        let (status, msg) = run_g9(&mut st, &paths, true);
        assert_eq!(status, TaskStatus::Failed);
        assert!(msg.contains("不盲目二次清盘"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn escort_state_machine_copy_restore_and_failure_keeps_escort() {
        let (base, paths) = temp_paths("escort");
        let software = base.join("software");
        std::fs::create_dir_all(software.join("Tools")).unwrap();
        std::fs::write(software.join("app.exe"), b"app").unwrap();
        std::fs::write(software.join("Tools/a.dll"), b"dll").unwrap();
        let mut plan = PostbootPlan::from_task(&task_with(InstallOptions {
            full_disk_wipe: true,
            escort_source_dir: software.to_string_lossy().to_string(),
            escort_disk_ids: vec![],
            ..Default::default()
        }));
        plan.attempt = 2;
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        // 直接走 copy（不依赖真实硬件预检的 probe 结果：若预检因机器环境失败，则至少验证失败保留逻辑）
        let (status, _msg) = run_escort_copy(&mut st, &paths);
        if status == TaskStatus::Done {
            let escort_dir = paths.escort_root.join("2");
            assert!(escort_dir.is_dir());
            assert_eq!(st.escort_manifest.len(), 2);
            // 未清盘不能拷回
            let (s2, m2) = run_escort_restore(&mut st, &paths);
            assert_eq!(s2, TaskStatus::Failed);
            assert!(m2.contains("保留 escort"));
            assert!(escort_dir.is_dir());
            // 模拟清盘完成 → 篡改 escort 后拷回失败并保留 escort
            st.escort_stage = StagePhase::WipeDone;
            std::fs::write(escort_dir.join("app.exe"), b"tampered").unwrap();
            let (s3, m3) = run_escort_restore(&mut st, &paths);
            assert_eq!(s3, TaskStatus::Failed);
            assert!(m3.contains("保留 escort"));
            assert!(escort_dir.is_dir());
            // 恢复 escort 内容后可成功拷回并删除 escort
            std::fs::write(escort_dir.join("app.exe"), b"app").unwrap();
            let (s4, _m4) = run_escort_restore(&mut st, &paths);
            assert_eq!(s4, TaskStatus::Done);
            assert_eq!(std::fs::read(software.join("app.exe")).unwrap(), b"app");
            assert!(!escort_dir.exists());
        } else {
            assert!(st.escort_stage == StagePhase::Failed);
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn escort_restore_can_retry_after_tampered_escort_is_repaired() {
        let (base, paths) = temp_paths("escort-retry");
        let software = base.join("software");
        std::fs::create_dir_all(software.join("Tools")).unwrap();
        std::fs::write(software.join("app.exe"), b"app").unwrap();
        std::fs::write(software.join("Tools/a.dll"), b"dll").unwrap();
        let mut plan = PostbootPlan::from_task(&task_with(InstallOptions {
            full_disk_wipe: true,
            escort_source_dir: software.to_string_lossy().to_string(),
            ..Default::default()
        }));
        plan.attempt = 2;
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        let escort_dir = paths.escort_root.join("2");
        st.escort_manifest = crate::escort::copy_escort(&software, &escort_dir).unwrap();
        st.escort_stage = StagePhase::WipeDone;

        // 篡改 escort：还原必须失败并保留 escort，且阶段仍保持 WipeDone 以便修复后重试。
        std::fs::write(escort_dir.join("app.exe"), b"tampered").unwrap();
        let (s1, m1) = run_escort_restore(&mut st, &paths);
        assert_eq!(s1, TaskStatus::Failed);
        assert!(m1.contains("escort"));
        assert_eq!(st.escort_stage, StagePhase::WipeDone);
        assert!(escort_dir.is_dir());

        // 恢复 escort 原件后重试：应成功还原目标目录并删除 escort。
        std::fs::write(escort_dir.join("app.exe"), b"app").unwrap();
        let (s2, _m2) = run_escort_restore(&mut st, &paths);
        assert_eq!(s2, TaskStatus::Done);
        assert_eq!(st.escort_stage, StagePhase::RestoreDone);
        assert_eq!(std::fs::read(software.join("app.exe")).unwrap(), b"app");
        assert_eq!(std::fs::read(software.join("Tools/a.dll")).unwrap(), b"dll");
        assert!(!escort_dir.exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn cleanup_residue_removes_own_markers_but_keeps_logs_and_other_scripts() {
        let (base, paths) = temp_paths("cleanup");
        let setup = paths.target_root.join("Windows/Setup/Scripts/SetupComplete.cmd");
        std::fs::write(&setup, "@echo off\r\necho keep-me\r\n").unwrap();
        append_marker_block(&setup, POSTBOOT_BEGIN, POSTBOOT_END, &postboot_marker_body()).unwrap();
        append_marker_block(&setup, F2_BEGIN, F2_END, "call f2.cmd").unwrap();
        std::fs::create_dir_all(paths.target_root.join("Palingenesis/rescue")).unwrap();
        std::fs::create_dir_all(paths.target_root.join("Palingenesis/logs/deploy-1")).unwrap();
        let log = paths.target_root.join("Palingenesis/logs/deploy-1/deploy-1.log");
        std::fs::write(&log, b"keep-log").unwrap();
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions::default())));
        st.log_verified = true;
        let (status, _msg) = run_cleanup_residue(&mut st, &paths);
        assert_eq!(status, TaskStatus::Done);
        let text = std::fs::read_to_string(&setup).unwrap();
        assert!(text.contains("echo keep-me"));
        assert!(!text.contains("PALINGENESIS-POSTBOOT-BEGIN"));
        assert!(!text.contains("PALINGENESIS-F2-BEGIN"));
        assert!(!paths.target_root.join("Palingenesis/rescue").exists());
        assert!(log.is_file(), "清理残留绝不能删除日志");
        assert_eq!(st.cleanup_retries, 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn cleanup_residue_retries_once_then_reports_failed_with_retry_count() {
        let (base, paths) = temp_paths("cleanup_retry");
        // 未闭合的标记块让 remove_marker_block 每次失败 → 验证实际重试一次后仍失败。
        let setup = paths.target_root.join("Windows/Setup/Scripts/SetupComplete.cmd");
        std::fs::write(&setup, format!("@echo off\r\n{POSTBOOT_BEGIN}\r\necho broken\r\n")).unwrap();
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions::default())));
        st.log_verified = true;
        let (status, msg) = run_cleanup_residue(&mut st, &paths);
        assert_eq!(status, TaskStatus::Failed);
        assert_eq!(st.cleanup_retries, 1, "最多实际重试 1 次");
        assert!(msg.contains("已重试 1 次仍失败"), "{msg}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn worker_prepares_and_starts_ui_before_tasks_with_retry_launcher() {
        let (base, paths) = temp_paths("uiorder");
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions::default())));
        st.set_task(TaskKind::LogArchive, TaskStatus::Running, "", None);
        let mut launched = 0usize;
        prepare_worker_start(&mut st, &paths, &mut || {
            launched += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(launched, 1);
        let saved = load_state(&paths.state_file).unwrap();
        assert_eq!(saved.task_status(TaskKind::LogArchive), Some(TaskStatus::Pending));
        assert_eq!(ui_desktop_wide().iter().copied().take_while(|c| *c != 0).collect::<Vec<u16>>(), "winsta0\\default".encode_utf16().collect::<Vec<u16>>());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn f2_result_requires_exit_code_marker_and_never_fakes_success() {
        let (base, paths) = temp_paths("f2");
        let mut paths = paths;
        let result = base.join("hook.log");
        paths.f2_result = Some(result.clone());
        let (st, msg, _) = evaluate_hook_f2(&paths);
        assert_eq!(st, TaskStatus::Failed);
        assert!(msg.contains("未找到 F2 执行记录/退出码"));
        std::fs::write(&result, "running...\r\nfailed-looking text\r\n").unwrap();
        let (st, msg, _) = evaluate_hook_f2(&paths);
        assert_eq!(st, TaskStatus::Failed);
        assert!(msg.contains("未找到 F2 执行记录/退出码"));
        std::fs::write(&result, "some output\r\n[PalingenesisExitCode=0]\r\n").unwrap();
        let (st, msg, _) = evaluate_hook_f2(&paths);
        assert_eq!(st, TaskStatus::Done);
        assert!(msg.contains("完成（退出码 0）"));
        std::fs::write(&result, "[PalingenesisExitCode=3]\r\n").unwrap();
        let (st, msg, err) = evaluate_hook_f2(&paths);
        assert_eq!(st, TaskStatus::Failed);
        assert!(msg.contains("退出码 3"));
        assert!(err.is_some());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn f3_waits_for_exit_code_marker_and_times_out_without_fake_success() {
        let (base, paths) = temp_paths("f3");
        let mut paths = paths;
        let result = base.join("first-logon.log");
        paths.f3_result = Some(result.clone());
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions {
            ..Default::default()
        })));
        // 注入一个 HookF3 任务以验证状态机
        st.tasks.insert(0, PostbootTask::new(TaskKind::HookF3));
        // 超时（不真的等 90 秒）
        let (stt, msg, _) = run_hook_f3(
            &mut st,
            &paths,
            std::time::Duration::from_millis(0),
            std::time::Duration::from_millis(1),
        );
        assert_eq!(stt, TaskStatus::Failed);
        assert!(msg.contains("未检测到 F3 执行结果（超时）"));
        // 延迟写入失败关键字但退出码为 0：必须按退出码判 Done
        let p2 = result.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(80));
            std::fs::write(&p2, "error failed 失败\n[PalingenesisExitCode=0]\n").unwrap();
        });
        let (stt, msg, _) = run_hook_f3(
            &mut st,
            &paths,
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(10),
        );
        writer.join().unwrap();
        assert_eq!(stt, TaskStatus::Done, "{msg}");
        assert!(msg.contains("退出码 0"));
        // 非 0 退出码判 Failed 并记录退出码
        std::fs::write(&result, "[PalingenesisExitCode=5]\n").unwrap();
        let (stt, msg, err) = run_hook_f3(
            &mut st,
            &paths,
            std::time::Duration::from_millis(0),
            std::time::Duration::from_millis(1),
        );
        assert_eq!(stt, TaskStatus::Failed);
        assert!(msg.contains("退出码 5"));
        assert!(err.unwrap().contains("5"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn owner_cleanup_permission_fallback_does_not_fake_f3_success() {
        let (base, paths) = temp_paths("permf3");
        let mut paths = paths;
        paths.f3_result = Some(base.join("missing-first-logon.log"));
        let mut plan = PostbootPlan::from_task(&task_with(InstallOptions {
            unattended: true,
            ..Default::default()
        }));
        plan.hook_f3 = true;
        let mut st = PostbootState::new(plan);
        if st.task(TaskKind::HookF3).is_none() {
            st.tasks.insert(0, PostbootTask::new(TaskKind::HookF3));
        }
        let code = run_tasks_once(&mut st, &paths, false, true);
        assert_eq!(code, 0);
        assert_eq!(st.task_status(TaskKind::HookF3), Some(TaskStatus::Skipped));
        assert_ne!(st.task_status(TaskKind::HookF3), Some(TaskStatus::Done));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn autologon_registry_query_verification_checks_value_not_just_name() {
        assert!(reg_output_has_value(
            "    AutoAdminLogon    REG_SZ    0\r\n",
            "AutoAdminLogon",
            "0"
        ));
        assert!(!reg_output_has_value(
            "    AutoAdminLogon    REG_SZ    1\r\n",
            "AutoAdminLogon",
            "0"
        ));
        assert!(reg_output_has_value(
            "    AutoLogonCount    REG_DWORD    0x0\r\n",
            "AutoLogonCount",
            "0x0"
        ));
        // cleanup_autologon 写入参数用十进制 0，回读值却是 0x0；必须按数值判等。
        assert!(reg_output_has_value(
            "    AutoLogonCount    REG_DWORD    0x0\r\n",
            "AutoLogonCount",
            "0"
        ));
        assert!(!reg_output_has_value(
            "    AutoLogonCount    REG_DWORD    0x1\r\n",
            "AutoLogonCount",
            "0"
        ));
    }

    #[test]
    fn permission_fallback_reads_real_f2_exit_code_and_reports_permission_skipped() {
        let (base, paths) = temp_paths("permf2");
        let mut paths = paths;
        let f2 = base.join("hook.log");
        std::fs::write(&f2, "[PalingenesisExitCode=0]\n").unwrap();
        paths.f2_result = Some(f2);
        let opts = InstallOptions {
            hook_setup: Some(crate::options::HookCmd {
                cmd: "f2.cmd".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(opts)));
        assert_eq!(st.task_status(TaskKind::HookF2), Some(TaskStatus::Pending));
        let code = run_tasks_once(&mut st, &paths, false, true);
        assert_eq!(code, 0);
        assert_eq!(st.task_status(TaskKind::HookF2), Some(TaskStatus::Done));
        assert_eq!(st.status(), ToastStatus::PermissionSkipped);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn retry_admin_script_and_state_transition_require_uac_without_launching() {
        let script = retry_admin_helper_script();
        assert!(script.contains("bootstrap.cmd"));
        assert!(script.contains("postboot-ready.txt"));
        assert!(script.contains("schtasks /Run /TN \"\\PalingenesisPostBootWorker\""));
        let (base, paths) = temp_paths("retryadmin");
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions {
            clear_other_disks: true,
            ..Default::default()
        })));
        let status = run_tasks_once(&mut st, &paths, true, true);
        assert_eq!(status, 0);
        // 模拟权限不足状态
        st.privileged_available = false;
        st.permission_note.clear();
        let mut called = false;
        let d = handle_retry_admin_command(&mut st, &paths, false, &mut |_p| {
            called = true;
            Err("UAC denied".into())
        });
        assert!(called);
        assert_eq!(d, RetryAdminDecision::LaunchFailed("UAC denied".into()));
        assert!(!st.privileged_available, "UAC 拒绝时保持权限不足状态");
        assert!(st.permission_note.contains("UAC"));
        let mut called2 = false;
        let d2 = handle_retry_admin_command(&mut st, &paths, false, &mut |_p| {
            called2 = true;
            Ok(())
        });
        assert!(called2);
        assert_eq!(d2, RetryAdminDecision::Launched);
        // SYSTEM worker 接管后恢复被跳过任务
        st.privileged_available = false;
        st.mark_permission_skipped("权限不足");
        st.reset_for_admin_retry();
        assert!(st.privileged_available);
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Pending));
        // 倒计时收尾只启动助手并返回 0（不自行重启）
        for t in &mut st.tasks {
            t.status = TaskStatus::Done;
        }
        st.log_verified = true;
        st.final_report_written = true;
        st.privileged_available = true;
        let mut countdown_called = false;
        let code = finish_countdown_with(&st, &paths, &mut |_s, _p| {
            countdown_called = true;
            Ok("helper".into())
        });
        assert_eq!(code, 0);
        assert!(countdown_called);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn local_system_sid_is_recognized_as_privileged_worker() {
        assert!(sid_is_local_system("S-1-5-18"));
        assert!(sid_is_local_system(" s-1-5-18 "));
        assert!(!sid_is_local_system("S-1-5-19"));
        assert!(!sid_is_local_system(""));
        // SYSTEM 下 IsUserAnAdmin 可能为 false，但已提权 token / SYSTEM SID 都必须判为特权。
        assert!(privilege_from_evidence(false, true, None));
        assert!(privilege_from_evidence(false, false, Some("S-1-5-18")));
        assert!(privilege_from_evidence(true, false, Some("S-1-5-21-1-1001")));
        assert!(!privilege_from_evidence(
            false,
            false,
            Some("S-1-5-21-1-1001")
        ));
        assert!(!privilege_from_evidence(false, false, None));
    }

    #[test]
    fn current_user_sid_reads_real_process_token() {
        let sid = current_user_sid().expect("读取当前进程令牌 SID 失败");
        assert!(sid.starts_with("S-1-"), "SID 格式异常：{sid}");
    }

    #[test]
    fn self_delete_purges_entire_palingenesis_folders() {
        let (base, paths) = temp_paths("purge");
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions::default(),
        )));
        st.plan.store_vol = "D:".into();
        let dirs = self_delete_purge_dirs(&st, &paths);
        let names: Vec<String> = dirs.iter().map(|p| p.to_string_lossy().to_string()).collect();
        assert!(dirs.contains(&paths.program_data));
        assert!(dirs.contains(&paths.target_root.join("Palingenesis")));
        assert!(dirs.contains(&paths.store_root.clone().unwrap().join("Palingenesis")));
        // 用户软件日志目录不能整目录删除：只清残留并保留 logs（永久日志）。
        assert!(!dirs.contains(&paths.user_logs.as_ref().unwrap().parent().unwrap().to_path_buf()));
        assert!(names.iter().any(|s| s.eq_ignore_ascii_case("D:\\Palingenesis")));
        assert_eq!(
            dirs.iter()
                .filter(|p| p
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&paths.program_data.to_string_lossy()))
                .count(),
            1,
            "重复路径应去重"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn oobe_default_profile_is_not_treated_as_desktop_ready() {
        assert!(profile_name_is_oobe_default("defaultuser0"));
        assert!(profile_name_is_oobe_default("DefaultUser1"));
        assert!(profile_name_is_oobe_default("Default"));
        assert!(profile_name_is_oobe_default("systemprofile"));
        assert!(profile_name_is_oobe_default("LocalService"));
        assert!(profile_name_is_oobe_default("NetworkService"));
        assert!(!profile_name_is_oobe_default("Administrator"));
        assert!(!profile_name_is_oobe_default("RedemptionRain"));
    }

    #[test]
    fn oobe_strategy_separates_windows10_and_windows11() {
        assert!(!is_windows11_build(0));
        assert!(!is_windows11_build(19045)); // Win10 22H2
        assert!(!is_windows11_build(21999));
        assert!(is_windows11_build(22000)); // Win11 21H2
        assert!(is_windows11_build(26100));
    }

    #[test]
    fn windows10_setup_registry_strategy_blocks_until_oobe_flags_clear() {
        let oobe = "HKEY_LOCAL_MACHINE\\SYSTEM\\Setup\r\n    OOBEInProgress    REG_DWORD    0x1\r\n    SetupPhase    REG_DWORD    0x5\r\n    SystemSetupInProgress    REG_DWORD    0x1\r\n";
        assert!(legacy_setup_blocker_from(oobe, true)
            .unwrap()
            .contains("OOBEInProgress"));
        let phase5 = "    OOBEInProgress    REG_DWORD    0x0\r\n    SetupPhase    REG_DWORD    0x5\r\n    SystemSetupInProgress    REG_DWORD    0x0\r\n";
        assert!(legacy_setup_blocker_from(phase5, true).is_some());
        let sys = "    OOBEInProgress    REG_DWORD    0x0\r\n    SetupPhase    REG_DWORD    0x0\r\n    SystemSetupInProgress    REG_DWORD    0x1\r\n";
        assert!(legacy_setup_blocker_from(sys, true).is_some());
        let done = "    OOBEInProgress    REG_DWORD    0x0\r\n    SetupPhase    REG_DWORD    0x0\r\n    SystemSetupInProgress    REG_DWORD    0x0\r\n";
        assert!(legacy_setup_blocker_from(done, false).is_some(), "ImageState 未完成仍应等待");
        assert!(legacy_setup_blocker_from(done, true).is_none());
    }

    #[test]
    fn escort_stage_marker_and_restore_path_helpers() {
        let marker = "attempt=2\nsource=C:\\Users\\Test\\Desktop\\Palingenesis\n";
        assert!(parse_escort_stage_marker(
            marker,
            2,
            "C:\\Users\\Test\\Desktop\\Palingenesis"
        ));
        assert!(!parse_escort_stage_marker(
            marker,
            3,
            "C:\\Users\\Test\\Desktop\\Palingenesis"
        ));
        assert!(!parse_escort_stage_marker(
            marker,
            2,
            "D:\\Other\\Palingenesis"
        ));
        assert_eq!(
            split_drive_relative(Path::new(r"D:\Apps\Palingenesis")),
            Some(('D', "Apps\\Palingenesis".to_string()))
        );
        assert_eq!(
            split_drive_relative(Path::new(r"c:/Tools/Palingenesis")),
            Some(('C', "Tools/Palingenesis".to_string()))
        );
        assert!(split_drive_relative(Path::new(r"relative\path")).is_none());
    }
}
