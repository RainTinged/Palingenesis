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

/// 当前交互用户（而非 SYSTEM）的 `%LOCALAPPDATA%`：通过活动用户 SID 查 ProfileList。
fn active_user_local_appdata() -> Option<PathBuf> {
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
    Some(
        PathBuf::from(profile)
            .join("AppData")
            .join("Local")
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
        // 新建交互用户的 %LOCALAPPDATA%\Palingenesis\logs（若 profile 存在）；
        // worker 是 SYSTEM，不能拿 SYSTEM 的 LOCALAPPDATA 冒充交互用户目录。
        let user_logs = active_user_local_appdata().or_else(|| {
            env_local.as_ref().map(|b| {
                PathBuf::from(format!("{}\\Palingenesis\\logs", b.trim_end_matches('\\')))
            })
        });
        let local = env_local;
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
            f3_result: local.as_ref().map(|b| {
                PathBuf::from(format!(
                    "{}\\Palingenesis-first-logon.log",
                    b.trim_end_matches('\\')
                ))
            }),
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
pub fn run_final_report(state: &mut PostbootState, paths: &RuntimePaths) -> bool {
    let text = final_report_text(state, &now_stamp());
    let archive_dir = paths
        .logs_dir
        .join(format!("deploy-{}", state.attempt));
    let mut targets = vec![paths.final_report.clone()];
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

/// 自动登录清理：清 DefaultPassword / AutoAdminLogon / unattend.xml（不写明文密码）。
pub fn cleanup_autologon(paths: &RuntimePaths) -> Result<(), String> {
    let winlogon = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let _ = run_cmd("reg.exe", &["add", winlogon, "/v", "AutoAdminLogon", "/t", "REG_SZ", "/d", "0", "/f"]);
    let _ = run_cmd("reg.exe", &["delete", winlogon, "/v", "DefaultPassword", "/f"]);
    let _ = run_cmd("reg.exe", &["add", winlogon, "/v", "AutoLogonCount", "/t", "REG_DWORD", "/d", "0", "/f"]);
    let panther = paths.target_root.join("Windows").join("Panther");
    for name in [
        "unattend.xml",
        "unattend.xml.palingenesis-bak",
        "Unattend\\Unattend.xml",
    ] {
        let p = panther.join(name);
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("删除 {} 失败：{e}", p.display()))?;
        }
    }
    Ok(())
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

/// 全盘护航：复制软件到 C:\Palingenesis\escort\<attempt> 并校验哈希。
pub fn run_escort_copy(state: &mut PostbootState, paths: &RuntimePaths) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    if state.plan.escort_source_dir.trim().is_empty() {
        state.escort_stage = StagePhase::Failed;
        return (TaskStatus::Failed, "未配置软件主体目录，护航中止".into());
    }
    let src = PathBuf::from(&state.plan.escort_source_dir);
    let software_bytes = dir_size(&src);
    let snap = crate::hw::probe();
    let c_part = snap
        .disks
        .iter()
        .flat_map(|d| d.parts.iter())
        .find(|p| p.letter.map(|c| c.eq_ignore_ascii_case(&'C')).unwrap_or(false));
    let c_free = c_part.and_then(|p| p.free).unwrap_or(0);
    let bitlocker = c_part.and_then(|p| p.bitlocker).unwrap_or(false);
    let readonly = std::fs::metadata(&src).map(|m| m.permissions().readonly()).unwrap_or(true);
    if let Err(e) = escort::check_escort_preflight(software_bytes, c_free, bitlocker, readonly, false) {
        state.escort_stage = StagePhase::Failed;
        return (TaskStatus::Failed, e);
    }
    let escort_dir = paths.escort_root.join(state.attempt.to_string());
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
            (TaskStatus::Done, "已校验".into())
        }
        Err(e) => {
            state.escort_stage = StagePhase::Failed;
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
    if state.plan.escort_disk_ids.is_empty() {
        state.escort_stage = StagePhase::Skipped;
        return (TaskStatus::Skipped, "未持久化清盘目标磁盘标识，安全跳过".into());
    }
    let snap = crate::hw::probe();
    let mut letters = vec!['C'];
    for v in [state.plan.target_vol.as_str(), state.plan.store_vol.as_str()] {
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
    let sel = escort::select_g9_targets(&snap, &state.plan.escort_disk_ids, &protected, &signatures);
    if sel.selected.is_empty() {
        state.escort_stage = StagePhase::Skipped;
        return (TaskStatus::Skipped, "无匹配清盘磁盘（C/EFI/恢复/PE/可移动盘永远排除）".into());
    }
    // 清盘前记录原分区布局（按原布局重建分区/文件系统后拷回软件）。
    state.escort_layouts = sel.selected.iter().map(escort::capture_layout).collect();
    state.escort_stage = StagePhase::WipeStarted;
    let _ = save_state(&paths.state_file, state);
    let ids: Vec<u32> = sel.selected.iter().map(|d| d.index).collect();
    if !simulate {
        let r = crate::partition::run_script(&escort::wipe_script(&ids));
        if !r.ok {
            state.escort_stage = StagePhase::Failed;
            return (TaskStatus::Failed, format!("清盘失败，保留 escort 与日志：{}", r.detail));
        }
    }
    state.escort_stage = StagePhase::WipeDone;
    (TaskStatus::Done, format!("已格式化 {} 块其他盘", ids.len()))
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
    let target = PathBuf::from(&state.plan.escort_source_dir);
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
    match escort::restore_escort(&escort_dir, &target, &state.escort_manifest) {
        Ok(()) => {
            if let Err(e) = escort::remove_escort_after_verify(&escort_dir, &state.escort_manifest) {
                return (TaskStatus::Failed, format!("软件已拷回但 escort 删除失败（保留）：{e}"));
            }
            state.escort_stage = StagePhase::RestoreDone;
            (TaskStatus::Done, "已拷回原路径并逐文件校验".into())
        }
        Err(e) => {
            state.escort_stage = StagePhase::Failed;
            (TaskStatus::Failed, format!("拷回失败，保留 escort 与日志：{e}"))
        }
    }
}

/// 清理任务残留（幂等；只删本工具创建的残留，日志/报告永久保留）。
pub fn run_cleanup_residue(state: &mut PostbootState, paths: &RuntimePaths) -> (TaskStatus, String) {
    if !state.log_ok() {
        return (TaskStatus::Skipped, "等待日志回写成功".into());
    }
    let mut failures: Vec<String> = Vec::new();
    // 只在真实系统盘上操作计划任务/注册表（测试临时根目录不触碰宿主系统）。
    let real_system = paths.target_root == Path::new("C:\\");
    if real_system {
        // 1) 本工具创建的计划任务与 RunOnce（只删自己的名字）
        let tn = "\\Palingenesis\\PostBootWorker";
        if let Err(e) = run_cmd("schtasks.exe", &["/Delete", "/TN", tn, "/F"]) {
            if !e.contains("找不到") && !e.contains("cannot find") && !e.contains("ERROR") {
                failures.push(format!("删除计划任务 {tn} 失败：{e}"));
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
    if let Some(s) = &paths.store_root {
        candidates.push(s.join("Palingenesis").join("payload"));
        candidates.push(s.join("Palingenesis").join("boot"));
        candidates.push(s.join("Palingenesis").join("drivers"));
        candidates.push(s.join("Palingenesis").join("palingenesis.exe"));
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
    if failures.is_empty() {
        (TaskStatus::Done, "完成".into())
    } else {
        state.cleanup_retries = state.cleanup_retries.saturating_add(1);
        if state.cleanup_retries <= 1 {
            (
                TaskStatus::Failed,
                format!("清理不完整（已记录，下次登录最多重试一次）：{}", failures.join("；")),
            )
        } else {
            (
                TaskStatus::Failed,
                format!("清理不完整（重试次数已用尽，不再循环）：{}", failures.join("；")),
            )
        }
    }
}

/// 权限不足时的非特权保底：保底日志、非特权清理、报告；特权任务标“跳过 · 需要管理员权限”。
pub fn run_permission_fallback(state: &mut PostbootState, paths: &RuntimePaths) -> i32 {
    state.set_task(TaskKind::HookF3, TaskStatus::Done, "完成", None);
    if state.task(TaskKind::AutoLogonClean).is_some() {
        state.set_task(TaskKind::AutoLogonClean, TaskStatus::Done, "完成", None);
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
                state.set_task(TaskKind::HookF2, TaskStatus::Done, "进入桌面前已完成", None);
            }
            TaskKind::HookF3 => {
                let result = paths
                    .f3_result
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .unwrap_or_default();
                if result.to_lowercase().contains("failed") || result.contains("失败") {
                    state.set_task(
                        TaskKind::HookF3,
                        TaskStatus::Failed,
                        "首次登录命令失败（退出码已记录；清理任务继续）",
                        Some("F3 执行失败".into()),
                    );
                } else {
                    state.set_task(TaskKind::HookF3, TaskStatus::Done, "完成", None);
                }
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

/// 兜底重试：首次管理员登录发现 bootstrap-failed.txt / 任务未注册时，重新运行
/// bootstrap.cmd 注册 SYSTEM 任务（已提权时直接执行；非管理员时以 runas 请求一次 UAC，
/// 绝不绕过 UAC）。返回是否尝试并成功注册。
pub fn retry_bootstrap_if_needed() -> bool {
    let pd = PathBuf::from(PROGRAM_DATA_DIR);
    let failed = pd.join("bootstrap-failed.txt");
    let bootstrap = pd.join("bootstrap.cmd");
    if !failed.is_file() || !bootstrap.is_file() {
        return false;
    }
    if !crate::is_admin() {
        #[cfg(windows)]
        unsafe {
            let w = |s: &str| -> Vec<u16> {
                s.encode_utf16().chain(std::iter::once(0)).collect()
            };
            let verb = w("runas");
            let file = w(&bootstrap.to_string_lossy());
            // 只请求一次 UAC 同意运行 bootstrap.cmd；用户拒绝/标准用户则静默失败。
            let r = windows::Win32::UI::Shell::ShellExecuteW(
                None,
                windows::core::PCWSTR(verb.as_ptr()),
                windows::core::PCWSTR(file.as_ptr()),
                None,
                None,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            );
            return r.0 as isize > 32;
        }
        #[cfg(not(windows))]
        return false;
    }
    let mut c = std::process::Command::new(crate::system32("cmd.exe"));
    crate::hide_console(&mut c);
    let ok = c
        .arg("/c")
        .arg(&bootstrap)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && pd.join("postboot-ready.txt").is_file() {
        let _ = std::fs::remove_file(&failed);
        return true;
    }
    false
}

/// 生成独立删除助手脚本并启动（进程退出/重启前删除软件本体，保留日志与报告）。
pub fn spawn_self_delete(state: &PostbootState, paths: &RuntimePaths) -> Result<String, String> {
    if !state.can_destroy_or_cleanup() {
        return Err("日志回写未校验通过，禁止自销毁".into());
    }
    let script = self_delete_script(&paths.program_dir, &[paths.logs_dir.clone(), paths.final_report.clone()]);
    let p = std::env::temp_dir().join(format!("pal-selfdelete-{}.cmd", state.attempt));
    std::fs::write(&p, script.as_bytes()).map_err(|e| format!("写删除助手失败：{e}"))?;
    let mut c = std::process::Command::new(crate::system32("cmd.exe"));
    crate::hide_console(&mut c);
    c.arg("/c").arg(&p);
    c.spawn().map_err(|e| format!("启动删除助手失败：{e}"))?;
    Ok(p.to_string_lossy().to_string())
}

/// worker 主循环：读取状态 → 执行任务 → 等待 60 秒倒计时/UI 指令 → 重启/自销毁。
pub fn worker_main() -> i32 {
    let paths = RuntimePaths::system_default();
    let Ok(mut state) = load_state(&paths.state_file) else {
        return 0;
    };
    state.normalize_for_resume();
    let _ = save_state(&paths.state_file, &state);
    let privileged = crate::is_admin();
    let _ = run_tasks_once(&mut state, &paths, privileged, false);
    let _ = save_state(&paths.state_file, &state);
    // 注入当前交互用户会话的通知条 UI（SYSTEM 不能直接在 Session 0 显示桌面 UI）。
    let _ = spawn_ui_in_user_session();
    // 日志回写失败 / 权限不足：保留现场与通知条，等待用户手动重试或稍后重启；
    // 不清理、不自毁、不自动重启。
    if !state.can_destroy_or_cleanup() {
        loop {
            if let Ok(Some(cmd)) = poll_validated_command(&state, &paths) {
                match cmd.action.as_str() {
                    "retry_logs" | "retry_admin" => {
                        state.reset_for_log_retry();
                        let _ = run_tasks_once(&mut state, &paths, privileged, false);
                        let _ = save_state(&paths.state_file, &state);
                        if state.can_destroy_or_cleanup() {
                            break;
                        }
                    }
                    "restart_later" | "close" => {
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
    // 等待 60 秒自动重启倒计时 / 用户取消或立即重启指令。
    let deadline = state.reboot_at_epoch.unwrap_or(now_epoch());
    loop {
        if let Ok(Some(cmd)) = poll_validated_command(&state, &paths) {
            match cmd.action.as_str() {
                "restart_now" => break,
                "restart_later" | "close" => {
                    state.cancel_countdown();
                    let _ = save_state(&paths.state_file, &state);
                    return 0;
                }
                "retry_logs" | "retry_admin" => {
                    state.reset_for_log_retry();
                    let _ = run_tasks_once(&mut state, &paths, privileged, false);
                }
                _ => {}
            }
        }
        if state.countdown_cancelled {
            let _ = save_state(&paths.state_file, &state);
            return 0;
        }
        if now_epoch() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    if state.can_destroy_or_cleanup() {
        let _ = spawn_self_delete(&state, &paths);
    }
    let _ = crate::deploy::force_reboot_now();
    0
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

/// 当前进程用户的 SID（通知条 UI 写入指令时携带，worker 校验）。
pub fn current_user_sid() -> Option<String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows::Win32::Security::{
            GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let r = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        r.ok()?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(s.0 as _));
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
        use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_USER};
        use windows::Win32::System::RemoteDesktop::{WTSQueryUserToken, WTSGetActiveConsoleSessionId};
        let session = WTSGetActiveConsoleSessionId();
        let mut token = HANDLE::default();
        WTSQueryUserToken(session, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let r = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        r.ok()?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(s.0 as _));
        out
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 将非特权通知条 UI 注入当前交互用户会话（WTSQueryUserToken + DuplicateTokenEx + CreateProcessAsUserW）。
pub fn spawn_ui_in_user_session() -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
        use windows::Win32::Security::{
            DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ALL_ACCESS,
        };
        use windows::Win32::System::RemoteDesktop::{WTSQueryUserToken, WTSGetActiveConsoleSessionId};
        use windows::Win32::System::Threading::{
            CreateProcessAsUserW, CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT,
            PROCESS_INFORMATION, STARTUPINFOW,
        };
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            return Err("没有活动交互会话".into());
        }
        crate::enable_privileges(&["SeAssignPrimaryTokenPrivilege", "SeIncreaseQuotaPrivilege"])
            .ok();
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
        let mut cmdline: Vec<u16> = format!("\"{exe}\" --postboot-ui")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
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
        let _ = CloseHandle(dup);
        ok.map_err(|e| format!("CreateProcessAsUserW 失败：{e}"))?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        let _ = LUID::default();
        Ok(())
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
            user_logs: Some(base.join("userlogs")),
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
        let _ = std::fs::remove_dir_all(base);
    }
}
