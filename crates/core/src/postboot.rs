//! 进入新系统后的「系统优化收尾器」核心模型：动态任务清单、状态机、通知条模型、
//! SYSTEM 引导（SetupComplete 标记块 / 一次性 SYSTEM 计划任务 / bootstrap）与报告。
//!
//! 所有特权动作由 `postboot_runtime` 中的 SYSTEM worker 执行；本模块保持纯数据 +
//! 文件操作，便于单元测试与断点续跑。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::escort::FileHash;
use crate::log_archive::ArchivedFile;

pub const PROGRAM_DATA_DIR: &str = r"C:\ProgramData\Palingenesis";
pub const STATE_DIR: &str = r"C:\ProgramData\Palingenesis\state";
pub const STATE_FILE: &str = r"C:\ProgramData\Palingenesis\state\postboot.json";
pub const LOGS_DIR: &str = r"C:\ProgramData\Palingenesis\logs";
pub const FINAL_REPORT: &str = r"C:\Palingenesis\final-report.txt";
pub const ESCORT_ROOT: &str = r"C:\Palingenesis\escort";
pub const TASK_NAME: &str = r"\PalingenesisPostBootWorker";
pub const WORKER_EXE: &str = r"C:\ProgramData\Palingenesis\postboot.exe";
pub const BOOTSTRAP_CMD: &str = r"C:\ProgramData\Palingenesis\bootstrap.cmd";
pub const TASK_XML: &str = r"C:\ProgramData\Palingenesis\postboot-task.xml";
pub const BOOTSTRAP_FAILED: &str = r"C:\ProgramData\Palingenesis\bootstrap-failed.txt";
pub const READY_MARKER: &str = r"C:\ProgramData\Palingenesis\postboot-ready.txt";

pub const POSTBOOT_BEGIN: &str = ":: >>> PALINGENESIS-POSTBOOT-BEGIN >>>";
pub const POSTBOOT_END: &str = ":: <<< PALINGENESIS-POSTBOOT-END <<<";
pub const F2_BEGIN: &str = ":: >>> PALINGENESIS-F2-BEGIN >>>";
pub const F2_END: &str = ":: <<< PALINGENESIS-F2-END <<<";

pub const SCHEMA_VERSION: u32 = 1;
pub const COUNTDOWN_SECS: u32 = 180;

/// 进入系统后动态任务种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    HookF2,
    HookF3,
    AutoLogonClean,
    PeRescueClean,
    LogArchive,
    G9ClearDisks,
    MergeD,
    EscortCopy,
    EscortWipe,
    EscortRestore,
    CleanupResidue,
    FinalReport,
    RestartCountdown,
    SelfDelete,
}

impl TaskKind {
    pub fn name(self) -> &'static str {
        match self {
            TaskKind::HookF2 => "F2 系统部署中命令",
            TaskKind::HookF3 => "F3 首次登录命令",
            TaskKind::AutoLogonClean => "自动登录清理",
            TaskKind::PeRescueClean => "PE 修复箱首次启动自清理",
            TaskKind::LogArchive => "日志整合与回写",
            TaskKind::G9ClearDisks => "G9 清空其他硬盘",
            TaskKind::MergeD => "D 分区融回 C",
            TaskKind::EscortCopy => "复制软件到 C:\\Palingenesis\\escort",
            TaskKind::EscortWipe => "格式化其他盘",
            TaskKind::EscortRestore => "从 C 拷回软件到原盘",
            TaskKind::CleanupResidue => "清理任务残留",
            TaskKind::FinalReport => "更新最终报告（保留日志）",
            TaskKind::RestartCountdown => "180 秒重启倒计时",
            TaskKind::SelfDelete => "自销毁软件（保留日志）",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            TaskKind::HookF2 => "SetupComplete",
            TaskKind::HookF3 => "RunOnce",
            TaskKind::AutoLogonClean => "清 DefaultPassword 与 unattend.xml",
            TaskKind::PeRescueClean => "首次启动后清理 PE 修复入口",
            TaskKind::LogArchive => "PE 日志/报告 → 软件日志储存地",
            TaskKind::G9ClearDisks => "重新校验保护盘 · 只清已确认磁盘标识",
            TaskKind::MergeD => "删除 D → 扩展 C",
            TaskKind::EscortCopy => "含 Tools / 许可 / 配置",
            TaskKind::EscortWipe => "含软件原盘 · 排除 C/PE/U 盘",
            TaskKind::EscortRestore => "重建分区 + 文件系统后校验",
            TaskKind::CleanupResidue => "只清理本工具创建的残留",
            TaskKind::FinalReport => "保留完整整合日志与最终报告",
            TaskKind::RestartCountdown => "全部完成且日志校验通过后开始",
            TaskKind::SelfDelete => "仅删软件本体 · 日志永久保留",
        }
    }

    pub fn is_baseline(self) -> bool {
        matches!(
            self,
            TaskKind::LogArchive
                | TaskKind::CleanupResidue
                | TaskKind::FinalReport
                | TaskKind::RestartCountdown
                | TaskKind::SelfDelete
        )
    }

    pub fn requires_privilege(self) -> bool {
        matches!(
            self,
            TaskKind::AutoLogonClean
                | TaskKind::PeRescueClean
                | TaskKind::G9ClearDisks
                | TaskKind::MergeD
                | TaskKind::EscortCopy
                | TaskKind::EscortWipe
                | TaskKind::EscortRestore
                | TaskKind::CleanupResidue
                | TaskKind::SelfDelete
        )
    }

    /// 破坏性动作：必须先有日志回写校验通过才允许执行。
    pub fn needs_log_verified(self) -> bool {
        matches!(
            self,
            TaskKind::G9ClearDisks
                | TaskKind::MergeD
                | TaskKind::EscortCopy
                | TaskKind::EscortWipe
                | TaskKind::EscortRestore
                | TaskKind::CleanupResidue
                | TaskKind::SelfDelete
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

impl TaskStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, TaskStatus::Done | TaskStatus::Skipped | TaskStatus::Failed)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostbootTask {
    pub kind: TaskKind,
    pub name: String,
    pub detail: String,
    pub status: TaskStatus,
    pub result: String,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub retry_count: u32,
}

impl PostbootTask {
    pub fn new(kind: TaskKind) -> Self {
        Self {
            kind,
            name: kind.name().to_string(),
            detail: kind.detail().to_string(),
            status: TaskStatus::Pending,
            result: String::new(),
            error: None,
            started_at: None,
            finished_at: None,
            retry_count: 0,
        }
    }
}

/// 破坏性动作阶段（G9 / 融回 / 护航共用）：落盘后可断点续跑，wipe_started 后不盲目二次清盘。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StagePhase {
    #[default]
    NotStarted,
    Staged,
    WipeStarted,
    WipeDone,
    RestoreDone,
    Failed,
    Skipped,
    Interrupted,
}

/// 进入系统后收尾计划（由已勾选高级选项 + 运行方案生成）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PostbootPlan {
    pub attempt: u32,
    pub hook_f2: bool,
    pub hook_f3: bool,
    pub unattended: bool,
    pub pe_rescue: bool,
    pub g9: bool,
    pub merge_d: bool,
    pub escort: bool,
    /// 桌面阶段确认过的 G9 目标磁盘稳定标识（不是盘符）。
    pub g9_disk_ids: Vec<String>,
    pub g9_disk_names: Vec<String>,
    pub d_letter: String,
    pub escort_source_dir: String,
    pub escort_disk_ids: Vec<String>,
    /// 永远排除的保护盘稳定标识（目标/存储/程序/PE/系统盘）。
    pub protected_disk_ids: Vec<String>,
    pub target_disk: u32,
    pub target_part: u32,
    pub target_vol: String,
    pub store_vol: String,
    pub rescue_effective: bool,
    /// 高级选项是否被用户取消（取消时进入系统后登记任务全部跳过）。
    pub advanced_cancelled: bool,
    /// 是否有任何高级选项/附加操作被勾选（false = 零高级选项，仅基准收尾）。
    pub has_advanced: bool,
}

impl PostbootPlan {
    pub fn from_task(task: &crate::deploy::Task) -> Self {
        let opt = &task.install;
        let hook_f2 = opt
            .hook_setup
            .as_ref()
            .map(|h| !h.is_empty())
            .unwrap_or(false);
        let hook_f3 = opt
            .hook_first_logon
            .as_ref()
            .map(|h| !h.is_empty())
            .unwrap_or(false);
        let advanced_cancelled = task.advanced_cancelled;
        let mut plan = Self {
            attempt: task.attempt.max(1),
            hook_f2: hook_f2 && !advanced_cancelled && task.hook_f2_registered,
            hook_f3: hook_f3 && !advanced_cancelled && task.hook_f3_registered,
            unattended: opt.unattended && !advanced_cancelled,
            pe_rescue: (opt.pe_rescue || task.pe_rescue_enabled) && !advanced_cancelled,
            // 全盘护航已包含统一清盘，G9 让位，避免先清掉软件所在盘。
            g9: opt.clear_other_disks && !opt.full_disk_wipe && !advanced_cancelled,
            merge_d: opt.single_c_plan2 && !advanced_cancelled,
            escort: opt.full_disk_wipe && !advanced_cancelled,
            g9_disk_ids: opt.g9_disk_ids.clone(),
            g9_disk_names: opt.g9_disk_names.clone(),
            d_letter: opt.d_partition.clone(),
            escort_source_dir: opt.escort_source_dir.clone(),
            escort_disk_ids: opt.escort_disk_ids.clone(),
            protected_disk_ids: opt.protected_disk_ids.clone(),
            target_disk: task.target_disk,
            target_part: task.target_part,
            target_vol: task.target_vol.clone(),
            store_vol: task.storage_vol.clone(),
            rescue_effective: false,
            advanced_cancelled,
            has_advanced: false,
        };
        plan.has_advanced = !advanced_cancelled
            && (plan.hook_f2
                || plan.hook_f3
                || plan.unattended
                || plan.pe_rescue
                || plan.g9
                || plan.merge_d
                || plan.escort
                || !opt.reg_files.is_empty()
                || opt.desktop_this_pc
                || opt.disable_uac
                || opt.block_bitlocker_auto
                || opt.bypass_nro
                || opt.bypass_win11_hw
                || opt.hook_after_apply.as_ref().map(|h| !h.is_empty()).unwrap_or(false));
        plan
    }

    pub fn is_zero_options(&self) -> bool {
        !self.has_advanced
    }

    /// 按固定顺序生成动态任务清单：
    /// F2 → F3 → 自动登录清理 → PE 自清理 → 日志整合 → G9 → D 融回 → 护航（复制/清盘/拷回）
    /// → 清理残留 → 最终报告 → 60 秒重启 → 自销毁。
    /// 基准任务永远存在（零高级选项也执行）。
    pub fn tasks(&self) -> Vec<PostbootTask> {
        let mut v = Vec::new();
        if self.hook_f2 {
            v.push(PostbootTask::new(TaskKind::HookF2));
        }
        if self.hook_f3 {
            v.push(PostbootTask::new(TaskKind::HookF3));
        }
        if self.unattended {
            v.push(PostbootTask::new(TaskKind::AutoLogonClean));
        }
        if self.pe_rescue {
            v.push(PostbootTask::new(TaskKind::PeRescueClean));
        }
        v.push(PostbootTask::new(TaskKind::LogArchive));
        if self.g9 {
            v.push(PostbootTask::new(TaskKind::G9ClearDisks));
        }
        if self.merge_d {
            v.push(PostbootTask::new(TaskKind::MergeD));
        }
        if self.escort {
            v.push(PostbootTask::new(TaskKind::EscortCopy));
            v.push(PostbootTask::new(TaskKind::EscortWipe));
            v.push(PostbootTask::new(TaskKind::EscortRestore));
        }
        v.push(PostbootTask::new(TaskKind::CleanupResidue));
        v.push(PostbootTask::new(TaskKind::FinalReport));
        v.push(PostbootTask::new(TaskKind::RestartCountdown));
        v.push(PostbootTask::new(TaskKind::SelfDelete));
        v
    }

    /// 零高级选项时通知条/报告里的明确说明（不生成动态任务）。
    pub fn zero_options_note(&self) -> &'static str {
        "未选择高级选项：F2 / F3 / 自动登录清理 / PE 修复箱 / G9 / D 分区融回 不生成任务"
    }
}

fn now_stamp() -> String {
    let (y, mo, d, h, mi, s, _) = crate::now_local_full();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// 落盘到 `postboot.json` 的完整收尾状态。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PostbootState {
    pub schema: u32,
    pub attempt: u32,
    pub plan: PostbootPlan,
    pub tasks: Vec<PostbootTask>,
    pub log_verified: bool,
    pub log_files: Vec<ArchivedFile>,
    pub log_errors: Vec<String>,
    pub log_retained: Vec<String>,
    pub log_failure: Option<String>,
    pub final_report_path: String,
    pub final_report_written: bool,
    pub g9_stage: StagePhase,
    pub merge_stage: StagePhase,
    pub escort_stage: StagePhase,
    pub escort_manifest: Vec<FileHash>,
    /// 清盘前记录的原磁盘分区布局（清盘后按原布局重建分区与文件系统）。
    pub escort_layouts: Vec<crate::escort::DiskLayout>,
    pub privileged_available: bool,
    pub permission_note: String,
    pub countdown_seconds: u32,
    pub countdown_cancelled: bool,
    pub reboot_at_epoch: Option<u64>,
    pub cleanup_retries: u32,
    pub self_delete_requested: bool,
    pub created_at: String,
    pub updated_at: String,
    pub interruption_note: String,
    pub f2_done_before_desktop: bool,
}

impl Default for PostbootState {
    fn default() -> Self {
        Self {
            schema: SCHEMA_VERSION,
            attempt: 1,
            plan: PostbootPlan::default(),
            tasks: Vec::new(),
            log_verified: false,
            log_files: Vec::new(),
            log_errors: Vec::new(),
            log_retained: Vec::new(),
            log_failure: None,
            final_report_path: FINAL_REPORT.to_string(),
            final_report_written: false,
            g9_stage: StagePhase::NotStarted,
            merge_stage: StagePhase::NotStarted,
            escort_stage: StagePhase::NotStarted,
            escort_manifest: Vec::new(),
            escort_layouts: Vec::new(),
            privileged_available: true,
            permission_note: String::new(),
            countdown_seconds: COUNTDOWN_SECS,
            countdown_cancelled: false,
            reboot_at_epoch: None,
            cleanup_retries: 0,
            self_delete_requested: false,
            created_at: String::new(),
            updated_at: String::new(),
            interruption_note: String::new(),
            f2_done_before_desktop: false,
        }
    }
}

impl PostbootState {
    pub fn new(plan: PostbootPlan) -> Self {
        let mut s = Self {
            schema: SCHEMA_VERSION,
            attempt: plan.attempt,
            tasks: plan.tasks(),
            created_at: now_stamp(),
            updated_at: now_stamp(),
            ..Default::default()
        };
        s.plan = plan;
        // F2 虽然在 SetupComplete 阶段执行，但必须由 worker 读取退出码标记后判定真实结果；
        // 这里保持 Pending，不提前标成功（f2_done_before_desktop 仅保留兼容字段）。
        s
    }

    pub fn touch(&mut self) {
        self.updated_at = now_stamp();
    }

    pub fn task(&self, kind: TaskKind) -> Option<&PostbootTask> {
        self.tasks.iter().find(|t| t.kind == kind)
    }

    pub fn task_mut(&mut self, kind: TaskKind) -> Option<&mut PostbootTask> {
        self.tasks.iter_mut().find(|t| t.kind == kind)
    }

    pub fn set_task(
        &mut self,
        kind: TaskKind,
        status: TaskStatus,
        result: impl Into<String>,
        error: Option<String>,
    ) {
        let stamp = now_stamp();
        if let Some(t) = self.task_mut(kind) {
            if status == TaskStatus::Running && t.started_at.is_none() {
                t.started_at = Some(stamp.clone());
            }
            if status.is_terminal() {
                t.finished_at = Some(stamp);
            }
            t.status = status;
            t.result = result.into();
            t.error = error;
        }
        self.touch();
    }

    pub fn task_status(&self, kind: TaskKind) -> Option<TaskStatus> {
        self.task(kind).map(|t| t.status)
    }

    /// 上次中断后的恢复归一化：Running 回退 Pending；wipe_started 后中断不盲目二次清盘。
    /// 幂等：重复调用不会改变结果。
    pub fn normalize_for_resume(&mut self) -> bool {
        let mut changed = false;
        for t in &mut self.tasks {
            if t.status == TaskStatus::Running {
                t.status = TaskStatus::Pending;
                changed = true;
            }
        }
        if self.g9_stage == StagePhase::WipeStarted {
            self.g9_stage = StagePhase::Interrupted;
            if let Some(t) = self.task_mut(TaskKind::G9ClearDisks) {
                if !t.status.is_terminal() {
                    t.status = TaskStatus::Failed;
                    t.result = "上次中断于清盘后，不盲目二次清盘，保留现场".into();
                    t.finished_at = Some(now_stamp());
                    changed = true;
                }
            }
            self.interruption_note = "G9 清盘开始后中断，已停止二次清盘，等待人工确认".into();
        }
        if self.merge_stage == StagePhase::WipeStarted {
            self.merge_stage = StagePhase::Interrupted;
            if let Some(t) = self.task_mut(TaskKind::MergeD) {
                if !t.status.is_terminal() {
                    t.status = TaskStatus::Failed;
                    t.result = "上次中断于删除 D 后，不盲目重复分区操作，保留现场".into();
                    t.finished_at = Some(now_stamp());
                    changed = true;
                }
            }
            self.interruption_note = "D 融回开始后中断，已保留现场".into();
        }
        if self.escort_stage == StagePhase::WipeStarted {
            self.escort_stage = StagePhase::Interrupted;
            if let Some(t) = self.task_mut(TaskKind::EscortWipe) {
                if !t.status.is_terminal() {
                    t.status = TaskStatus::Failed;
                    t.result = "上次中断于清盘后，不盲目二次清盘，保留 escort 与日志".into();
                    t.finished_at = Some(now_stamp());
                    changed = true;
                }
            }
            self.interruption_note = "全盘护航清盘开始后中断，已保留 escort 与日志".into();
        }
        // wipe_done 之后中断：允许续跑恢复/拷回，不重复清盘。
        if self.escort_stage == StagePhase::WipeDone {
            if let Some(t) = self.task_mut(TaskKind::EscortWipe) {
                if !t.status.is_terminal() {
                    t.status = TaskStatus::Done;
                    t.result = "上次已完成清盘（续跑不重复清盘）".into();
                    changed = true;
                }
            }
        }
        if changed {
            self.touch();
        }
        changed
    }

    /// 除“退出后执行”的自销毁外，所有任务都进入终态。
    pub fn all_pre_delete_terminal(&self) -> bool {
        self.tasks
            .iter()
            .filter(|t| t.kind != TaskKind::SelfDelete)
            .all(|t| t.status.is_terminal())
    }

    pub fn all_terminal(&self) -> bool {
        self.tasks.iter().all(|t| t.status.is_terminal())
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut done = 0;
        let mut failed = 0;
        let mut skipped = 0;
        let mut pending = 0;
        for t in &self.tasks {
            match t.status {
                TaskStatus::Done => done += 1,
                TaskStatus::Failed => failed += 1,
                TaskStatus::Skipped => skipped += 1,
                TaskStatus::Pending | TaskStatus::Running => pending += 1,
            }
        }
        (done, failed, skipped, pending)
    }

    pub fn log_ok(&self) -> bool {
        self.log_verified && self.log_failure.is_none()
    }

    /// 除倒计时/自销毁外所有任务都已进入终态。
    pub fn all_pre_countdown_terminal(&self) -> bool {
        self.tasks
            .iter()
            .filter(|t| !matches!(t.kind, TaskKind::RestartCountdown | TaskKind::SelfDelete))
            .all(|t| t.status.is_terminal())
    }

    /// 允许开始 60 秒自动重启倒计时：全部任务（倒计时/自销毁除外）终态 + 日志回写校验通过 + 最终报告写入。
    pub fn can_start_countdown(&self) -> bool {
        self.log_ok()
            && self.final_report_written
            && self.all_pre_countdown_terminal()
            && self.privileged_available
    }

    /// 日志回写失败后的手动重试：重置日志/被硬拦截跳过的任务，保留已完成项（幂等断点）。
    pub fn reset_for_log_retry(&mut self) {
        if self.log_failure.is_none() {
            return;
        }
        self.log_failure = None;
        self.log_verified = false;
        self.final_report_written = false;
        self.reboot_at_epoch = None;
        self.countdown_seconds = 0;
        self.countdown_cancelled = false;
        for t in &mut self.tasks {
            let reset = matches!(
                t.kind,
                TaskKind::LogArchive
                    | TaskKind::FinalReport
                    | TaskKind::CleanupResidue
                    | TaskKind::RestartCountdown
                    | TaskKind::SelfDelete
            ) || (t.status == TaskStatus::Skipped && t.result == "等待日志回写成功");
            if reset {
                t.status = TaskStatus::Pending;
                t.result.clear();
                t.error = None;
                t.started_at = None;
                t.finished_at = None;
            }
        }
        self.touch();
    }

    /// 允许清理任务残留 / 自销毁：日志回写必须已校验通过且无失败，且特权收尾器可用。
    /// 权限不足安全跳过时保留现场（不自毁、等待管理员重试）。
    pub fn can_destroy_or_cleanup(&self) -> bool {
        self.log_ok()
            && self.final_report_written
            && self.all_pre_delete_terminal()
            && self.privileged_available
    }

    /// 权限不足的安全跳过被管理员/SYSTEM 接管后：恢复为可重新执行的状态。
    /// 已完成的非特权任务保留，被权限跳过的任务重置为 Pending；日志归档/最终报告重新生成。
    pub fn reset_for_admin_retry(&mut self) {
        self.privileged_available = true;
        self.permission_note.clear();
        self.reboot_at_epoch = None;
        self.countdown_seconds = 0;
        self.countdown_cancelled = false;
        self.final_report_written = false;
        for t in &mut self.tasks {
            let reset = t.status == TaskStatus::Skipped
                || matches!(
                    t.kind,
                    TaskKind::LogArchive
                        | TaskKind::FinalReport
                        | TaskKind::RestartCountdown
                        | TaskKind::SelfDelete
                        | TaskKind::CleanupResidue
                );
            if reset {
                t.status = TaskStatus::Pending;
                t.result.clear();
                t.error = None;
                t.started_at = None;
                t.finished_at = None;
            }
        }
        self.touch();
    }

    /// 标记日志回写失败：硬拦截——不清理、不自毁、不自动重启，保留现场。
    pub fn mark_log_failure(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        self.log_failure = Some(reason.clone());
        self.log_verified = false;
        self.final_report_written = false;
        self.reboot_at_epoch = None;
        self.countdown_seconds = 0;
        self.set_task(
            TaskKind::LogArchive,
            TaskStatus::Failed,
            "回写失败",
            Some(reason),
        );
        for t in &mut self.tasks {
            if t.status.is_terminal() || t.kind == TaskKind::LogArchive {
                continue;
            }
            if t.kind == TaskKind::FinalReport {
                continue;
            }
            t.status = TaskStatus::Skipped;
            t.result = match t.kind {
                TaskKind::SelfDelete => "已阻止 · 保留现场".into(),
                TaskKind::RestartCountdown => "不自动重启 · 可手动".into(),
                _ => "等待日志回写成功".into(),
            };
            t.finished_at = Some(now_stamp());
        }
        self.touch();
    }

    /// 权限不足安全跳过：只保留日志/非特权清理/报告，特权任务标跳过。
    pub fn mark_permission_skipped(&mut self, note: impl Into<String>) {
        let note = note.into();
        self.privileged_available = false;
        self.permission_note = note.clone();
        for t in &mut self.tasks {
            if t.kind.requires_privilege() && !t.status.is_terminal() {
                t.status = TaskStatus::Skipped;
                t.result = "跳过 · 需要管理员权限".into();
                t.finished_at = Some(now_stamp());
            }
        }
        if let Some(t) = self.task_mut(TaskKind::RestartCountdown) {
            if !t.status.is_terminal() {
                t.status = TaskStatus::Skipped;
                t.result = "可稍后手动重启".into();
                t.finished_at = Some(now_stamp());
            }
        }
        if let Some(t) = self.task_mut(TaskKind::SelfDelete) {
            if !t.status.is_terminal() {
                t.status = TaskStatus::Skipped;
                t.result = "保留现场 · 等待管理员".into();
                t.finished_at = Some(now_stamp());
            }
        }
        self.touch();
    }

    pub fn status(&self) -> ToastStatus {
        if self.log_failure.is_some() {
            return ToastStatus::LogArchiveFailed;
        }
        if !self.privileged_available && self.all_pre_delete_terminal() {
            return ToastStatus::PermissionSkipped;
        }
        if self.all_pre_delete_terminal() && self.log_ok() && self.final_report_written {
            if self.countdown_cancelled || self.reboot_at_epoch.is_none() {
                return ToastStatus::DoneNoCountdown;
            }
            return ToastStatus::DoneCountdown;
        }
        ToastStatus::Running
    }

    /// 当前进行中的任务（用于标题/页脚）。
    pub fn running_kind(&self) -> Option<TaskKind> {
        self.tasks
            .iter()
            .find(|t| t.status == TaskStatus::Running)
            .map(|t| t.kind)
            .or_else(|| {
                self.tasks
                    .iter()
                    .find(|t| t.status == TaskStatus::Pending)
                    .map(|t| t.kind)
            })
    }

    /// 生成通知条模型（Windows 11 浅色主题，只显示任务，不追加说明段落）。
    pub fn toast_model(&self, elapsed_secs: u64) -> ToastModel {
        let (done, failed, skipped, _) = self.counts();
        let status = self.status();
        let total = self.tasks.len().max(1);
        let terminal = self
            .tasks
            .iter()
            .filter(|t| t.status.is_terminal())
            .count();
        let pct = match status {
            ToastStatus::DoneCountdown | ToastStatus::DoneNoCountdown | ToastStatus::PermissionSkipped => 100,
            ToastStatus::LogArchiveFailed => ((terminal * 100) / total).min(99) as u32,
            ToastStatus::Running => {
                let pct = if terminal == 0 {
                    (100 / total).max(4)
                } else {
                    (terminal * 100) / total
                };
                pct.clamp(4, 99) as u32
            }
        };
        let mut m = ToastModel {
            title: "系统优化进行中".into(),
            pill: if self.plan.is_zero_options() {
                "强制收尾".into()
            } else {
                "进行中".into()
            },
            tone: ToastTone::Normal,
            progress_pct: pct,
            progress_running: status == ToastStatus::Running,
            meta_left: format!("已完成 {terminal} / {total}"),
            meta_right: format!("预计剩余 {} 秒", (total - terminal) * 4),
            rows: Vec::new(),
            footer_left: "查看详情".into(),
            footer_right: if self.plan.is_zero_options() {
                "强制收尾 · 不阻塞使用".into()
            } else {
                "收尾中 · 不阻塞使用".into()
            },
            note: if self.plan.is_zero_options() {
                Some(self.plan.zero_options_note().to_string())
            } else {
                None
            },
            countdown_secs: None,
            can_restart_now: false,
            can_later: false,
            can_retry_logs: false,
            can_retry_admin: false,
            can_view_logs: false,
            can_view_report: false,
            stat_left_label: "收尾进度".into(),
            stat_left_value: String::new(),
            stat_left_unit: None,
            stat_left_small: false,
            stat_left_sub: String::new(),
            stat_right_label: "预计剩余".into(),
            stat_right_value: String::new(),
            stat_right_unit: Some("秒".into()),
            stat_right_small: false,
            stat_right_sub: String::new(),
            list_title: "任务明细".into(),
            list_count: String::new(),
            live_index: None,
        };
        match status {
            ToastStatus::Running => {
                let run_kind = self.running_kind();
                if let Some(kind) = run_kind {
                    match kind {
                        TaskKind::G9ClearDisks => {
                            m.title = "系统优化进行中 · G9".into();
                            m.pill = "G9 执行中".into();
                            m.footer_right = "清盘中 · 请勿断电".into();
                        }
                        TaskKind::MergeD => {
                            m.title = "系统优化进行中 · 方案② D 融回 C".into();
                            m.pill = "D 融回中".into();
                            m.footer_right = "融回失败会保留 D 并记录".into();
                        }
                        TaskKind::EscortCopy | TaskKind::EscortWipe | TaskKind::EscortRestore => {
                            m.title = "系统优化进行中 · 全盘清理软件护航".into();
                            m.pill = "全盘护航中".into();
                            m.footer_right = "护航中 · 请勿断电".into();
                        }
                        TaskKind::LogArchive => {
                            m.rows.push(ToastRow {
                                name: "日志整合与回写".into(),
                                detail: Some("PE 日志/报告 → 软件日志储存地".into()),
                                state: "run".into(),
                                state_text: "进行中".into(),
                            });
                        }
                        _ => {}
                    }
                }
                for t in &self.tasks {
                    if t.kind == TaskKind::LogArchive
                        && m.rows.iter().any(|r| r.name == "日志整合与回写")
                    {
                        continue;
                    }
                    if t.kind == TaskKind::LogArchive
                        && t.status == TaskStatus::Done
                        && self.log_verified
                    {
                        m.rows.push(ToastRow {
                            name: t.name.clone(),
                            detail: Some("已分类 + 哈希校验".into()),
                            state: "done".into(),
                            state_text: "完成".into(),
                        });
                        continue;
                    }
                    let (state, text) =
                        if t.kind == TaskKind::HookF2 && t.status == TaskStatus::Done {
                            ("done".to_string(), "进入桌面前已完成".to_string())
                        } else {
                            task_row_view(t)
                        };
                    m.rows.push(ToastRow {
                        name: t.name.clone(),
                        detail: if t.detail.is_empty() {
                            None
                        } else {
                            Some(t.detail.clone())
                        },
                        state,
                        state_text: text,
                    });
                }
                if self.plan.merge_d {
                    if let Some(t) = self.task(TaskKind::LogArchive) {
                        if t.status == TaskStatus::Done {
                            if let Some(r) = m.rows.iter_mut().find(|r| r.name == t.name) {
                                r.detail = Some("先复制到 C 并校验".into());
                                r.state_text = "已校验".into();
                            }
                        }
                    }
                }
                if self.plan.escort {
                    if let Some(t) = self.task(TaskKind::LogArchive) {
                        if t.status == TaskStatus::Done {
                            if let Some(r) = m.rows.iter_mut().find(|r| r.name == t.name) {
                                r.detail = Some("先保日志到 C 并校验".into());
                                r.state_text = "已校验".into();
                            }
                        }
                    }
                }
                // Bento 当前任务条：状态文件尚未把下一项标成 Running 时，
                // 也把 running_kind 对应的等待行提升为当前进行中，避免出现「无当前任务」。
                if !m.rows.iter().any(|r| r.state == "run") {
                    if let Some(kind) = run_kind {
                        if let Some(r) = m.rows.iter_mut().find(|r| r.name == kind.name()) {
                            r.state = "run".into();
                            r.state_text = "进行中".into();
                        }
                    }
                }
                m.live_index = m.rows.iter().position(|r| r.state == "run");
                let list_len = m
                    .rows
                    .len()
                    .saturating_sub(usize::from(m.live_index.is_some()));
                let log_done = self
                    .task(TaskKind::LogArchive)
                    .is_some_and(|t| t.status == TaskStatus::Done);
                m.stat_left_value = terminal.to_string();
                m.stat_left_unit = Some(format!("/ {total}"));
                m.stat_left_sub = match run_kind {
                    Some(TaskKind::LogArchive) => "日志校验通过前不清理、不自毁".into(),
                    Some(TaskKind::CleanupResidue) => "日志已校验 · 开始清理残留".into(),
                    Some(TaskKind::FinalReport) => "日志与残留清理已完成".into(),
                    Some(TaskKind::G9ClearDisks) => "日志已校验 · 开始清盘".into(),
                    Some(TaskKind::MergeD) => "日志已复制到 C 并校验".into(),
                    Some(TaskKind::EscortCopy) => "日志已校验 · 准备护航".into(),
                    Some(TaskKind::EscortWipe) => "日志与软件副本已校验".into(),
                    Some(TaskKind::EscortRestore) => "清盘完成 · 正在拷回软件".into(),
                    Some(TaskKind::HookF3) => "F2 已在进入桌面前完成".into(),
                    Some(TaskKind::HookF2) => "进入桌面前命令执行中".into(),
                    _ if log_done => "日志已校验 · 收尾进行中".into(),
                    _ => "日志校验通过前不清理、不自毁".into(),
                };
                m.stat_right_value = (total.saturating_sub(terminal) * 4).to_string();
                let footer_hint = m.footer_right.clone();
                m.stat_right_sub = match run_kind {
                    Some(TaskKind::LogArchive) => footer_hint,
                    Some(TaskKind::CleanupResidue) => "只清理本工具创建的残留".into(),
                    Some(TaskKind::FinalReport) => "完成后进入 180 秒重启倒计时".into(),
                    Some(TaskKind::G9ClearDisks) => "只清已确认磁盘标识".into(),
                    Some(TaskKind::MergeD) => "删除 D → 扩展 C".into(),
                    Some(TaskKind::EscortCopy) => "先保日志到 C 并校验".into(),
                    Some(TaskKind::EscortWipe) => "含软件原盘 · 排除 C/PE/U 盘".into(),
                    Some(TaskKind::EscortRestore) => "重建分区 + 文件系统后校验".into(),
                    _ if self.plan.is_zero_options() => "强制收尾 · 不阻塞使用".into(),
                    _ => "收尾中 · 不阻塞使用".into(),
                };
                match run_kind {
                    Some(TaskKind::LogArchive) => {
                        m.list_title = "接下来".into();
                        let waiting = m
                            .rows
                            .iter()
                            .enumerate()
                            .filter(|(i, r)| Some(*i) != m.live_index && r.state == "wait")
                            .count();
                        m.list_count = format!("{waiting} 项等待");
                    }
                    Some(
                        TaskKind::G9ClearDisks
                        | TaskKind::MergeD
                        | TaskKind::EscortCopy
                        | TaskKind::EscortWipe
                        | TaskKind::EscortRestore,
                    ) => {
                        m.list_title = "其他任务".into();
                        m.list_count = format!("{list_len} 项");
                    }
                    _ if self.plan.is_zero_options() => {
                        m.list_title = "其他任务".into();
                        m.list_count = format!("{list_len} 项");
                    }
                    _ => {
                        m.list_title = "任务明细".into();
                        m.list_count = format!("共 {} 项", m.rows.len());
                    }
                }
            }
            ToastStatus::DoneCountdown | ToastStatus::DoneNoCountdown => {
                m.title = "系统优化完成".into();
                m.pill = if status == ToastStatus::DoneCountdown {
                    "待重启".into()
                } else {
                    "待手动重启".into()
                };
                m.tone = ToastTone::Ok;
                m.progress_running = false;
                let done_real = self
                    .tasks
                    .iter()
                    .filter(|t| {
                        t.status == TaskStatus::Done
                            && !matches!(
                                t.kind,
                                TaskKind::RestartCountdown | TaskKind::SelfDelete
                            )
                    })
                    .count();
                let self_del = usize::from(self.task(TaskKind::SelfDelete).is_some());
                m.meta_left = if failed > 0 {
                    format!("完成 {done_real} · 失败 {failed} · 待重启 1 · 自销毁 {self_del}")
                } else {
                    format!("完成 {done_real} · 待重启 1 · 自销毁 {self_del}")
                };
                m.meta_right = format!("耗时 {elapsed_secs} 秒");
                for t in &self.tasks {
                    let (state, text) = if t.kind == TaskKind::RestartCountdown {
                        if status == ToastStatus::DoneCountdown {
                            ("run".to_string(), "倒计时中".to_string())
                        } else {
                            ("skip".to_string(), "已取消".to_string())
                        }
                    } else if t.kind == TaskKind::SelfDelete {
                        ("wait".to_string(), "退出后执行".to_string())
                    } else if t.kind == TaskKind::LogArchive && self.log_verified {
                        m.rows.push(ToastRow {
                            name: t.name.clone(),
                            detail: Some("已分类 + 哈希校验".to_string()),
                            state: "done".into(),
                            state_text: "完成".into(),
                        });
                        continue;
                    } else {
                        task_row_view(t)
                    };
                    let detail = if t.kind == TaskKind::RestartCountdown
                        && status == ToastStatus::DoneNoCountdown
                    {
                        Some("已取消自动重启，等待手动操作".to_string())
                    } else if t.kind == TaskKind::G9ClearDisks && t.status == TaskStatus::Done {
                        Some("重校验保护盘".to_string())
                    } else if t.detail.is_empty() {
                        None
                    } else {
                        Some(t.detail.clone())
                    };
                    m.rows.push(ToastRow {
                        name: t.name.clone(),
                        detail,
                        state,
                        state_text: text,
                    });
                }
                m.live_index = m
                    .rows
                    .iter()
                    .position(|r| r.name == TaskKind::RestartCountdown.name());
                m.stat_left_value = done_real.to_string();
                m.stat_left_unit = Some(format!("/ {total}"));
                m.stat_left_sub = m.meta_left.clone();
                m.stat_right_label = "耗时".into();
                m.stat_right_value = elapsed_secs.to_string();
                m.stat_right_sub = if status == ToastStatus::DoneCountdown {
                    if failed > 0 {
                        "存在未生效项 · 已记录状态".into()
                    } else {
                        "日志哈希校验通过 · 可以重启".into()
                    }
                } else {
                    "自动重启已取消 · 可手动重启".into()
                };
                m.list_title = "任务明细".into();
                m.list_count = format!("共 {} 项", m.rows.len());
                m.footer_left = "查看报告".into();
                if failed > 0 {
                    // 存在未生效项：警示色记录，但仍允许 60 秒倒计时重启。
                    m.footer_right = format!("{failed} 项未生效（已记录，不影响使用）");
                }
                m.can_later = status == ToastStatus::DoneCountdown;
                m.can_restart_now = true;
                m.can_view_report = true;
                m.countdown_secs = if status == ToastStatus::DoneCountdown {
                    self.remaining_countdown()
                } else {
                    None
                };
            }
            ToastStatus::LogArchiveFailed => {
                m.title = "收尾暂停 · 日志回写失败".into();
                m.pill = "日志未保存".into();
                m.tone = ToastTone::Danger;
                m.progress_running = false;
                m.meta_left = format!("完成 {} · 失败 {} · 跳过 {}", done, failed, skipped);
                m.meta_right = "收尾未完成".into();
                let err = self
                    .log_failure
                    .clone()
                    .unwrap_or_else(|| "拒绝访问".into());
                m.rows.push(ToastRow {
                    name: "日志整合与回写".into(),
                    detail: Some("软件日志目录 / ProgramData".into()),
                    state: "fail".into(),
                    state_text: short_reason(&err),
                });
                let fallback_err = self
                    .log_errors
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "空间不足".into());
                m.rows.push(ToastRow {
                    name: "日志整合与回写 · 回退归档".into(),
                    detail: Some("C:\\Palingenesis\\logs".into()),
                    state: "fail".into(),
                    state_text: short_reason(&fallback_err),
                });
                m.rows.push(ToastRow {
                    name: "保留原始日志（C/存储分区原位）".into(),
                    detail: None,
                    state: "done".into(),
                    state_text: "已保留".into(),
                });
                m.rows.push(ToastRow {
                    name: "更新最终报告（记录失败现场）".into(),
                    detail: None,
                    state: "done".into(),
                    state_text: "已记录失败状态".into(),
                });
                m.rows.push(ToastRow {
                    name: "清理任务残留".into(),
                    detail: None,
                    state: "skip".into(),
                    state_text: "等待日志回写成功".into(),
                });
                m.rows.push(ToastRow {
                    name: "自销毁软件".into(),
                    detail: None,
                    state: "skip".into(),
                    state_text: "已阻止 · 保留现场".into(),
                });
                m.rows.push(ToastRow {
                    name: "180 秒自动重启".into(),
                    detail: None,
                    state: "skip".into(),
                    state_text: "不自动重启 · 可手动".into(),
                });
                m.footer_left = "查看日志".into();
                m.footer_right = "保留现场 · 可手动重试".into();
                m.can_retry_logs = true;
                m.can_view_logs = true;
                m.can_later = true;
                m.stat_left_label = "执行摘要".into();
                m.stat_left_value = format!("{done} 完成 · {failed} 失败 · {skipped} 跳过");
                m.stat_left_small = true;
                m.stat_left_sub = "保留原始日志在 C / 存储分区原位".into();
                m.stat_right_label = "结果".into();
                m.stat_right_value = "收尾未完成".into();
                m.stat_right_small = true;
                m.stat_right_sub = m.footer_right.clone();
                m.list_title = "失败现场".into();
                m.list_count = format!("共 {} 项", m.rows.len());
                m.live_index = Some(0);
            }
            ToastStatus::PermissionSkipped => {
                m.title = "部分任务需要管理员权限".into();
                m.pill = "权限不足".into();
                m.tone = ToastTone::Warn;
                m.progress_running = false;
                m.meta_left = format!("完成 {} · 失败 {} · 跳过 {}", done, failed, skipped);
                m.meta_right = "可手动管理员重试".into();
                m.rows.push(ToastRow {
                    name: "提升为 SYSTEM / 管理员收尾器".into(),
                    detail: Some("当前权限不足以执行特权收尾项".into()),
                    state: "fail".into(),
                    state_text: "被策略拒绝".into(),
                });
                for t in &self.tasks {
                    if matches!(
                        t.kind,
                        TaskKind::SelfDelete | TaskKind::RestartCountdown | TaskKind::FinalReport
                    ) {
                        continue;
                    }
                    let (state, text) = match t.kind {
                        TaskKind::LogArchive => ("done".to_string(), "已校验".to_string()),
                        TaskKind::CleanupResidue => (
                            "done".to_string(),
                            "完成（非特权部分）".to_string(),
                        ),
                        _ if t.status == TaskStatus::Skipped => (
                            "skip".to_string(),
                            "需要管理员 · 已跳过".to_string(),
                        ),
                        _ => task_row_view(t),
                    };
                    let detail = if t.kind == TaskKind::LogArchive {
                        Some("ProgramData 归档".to_string())
                    } else if t.detail.is_empty() {
                        None
                    } else {
                        Some(t.detail.clone())
                    };
                    m.rows.push(ToastRow {
                        name: t.name.clone(),
                        detail,
                        state,
                        state_text: text,
                    });
                }
                m.rows.push(ToastRow {
                    name: "更新最终报告（记录权限不足）".into(),
                    detail: None,
                    state: "done".into(),
                    state_text: "完成".into(),
                });
                m.rows.push(ToastRow {
                    name: "180 秒重启倒计时".into(),
                    detail: None,
                    state: "skip".into(),
                    state_text: "可稍后手动重启".into(),
                });
                m.rows.push(ToastRow {
                    name: "自销毁软件（保留日志）".into(),
                    detail: None,
                    state: "skip".into(),
                    state_text: "保留现场 · 等待管理员".into(),
                });
                m.footer_left = "查看报告".into();
                m.footer_right = "可手动管理员重试".into();
                m.can_retry_admin = true;
                m.can_later = true;
                m.can_restart_now = true;
                m.can_view_report = true;
                m.stat_left_label = "执行摘要".into();
                m.stat_left_value = format!("{done} 完成 · {failed} 失败 · {skipped} 跳过");
                m.stat_left_small = true;
                m.stat_left_sub = "非特权部分已完成 · 未清理现场".into();
                m.stat_right_label = "建议".into();
                m.stat_right_value = "管理员重试".into();
                m.stat_right_small = true;
                m.stat_right_sub = "可手动提权后继续收尾".into();
                m.list_title = "任务明细".into();
                m.list_count = format!("共 {} 项", m.rows.len());
                m.live_index = Some(0);
            }
        }
        m
    }

    /// 从创建状态到最近一次状态更新的实际耗时（秒）；用于通知条“耗时 N 秒”。
    /// 时间戳均为本地时间 `YYYY-MM-DD HH:MM:SS`，同一时区内直接按民用日历换算。
    pub fn elapsed_secs(&self) -> u64 {
        let Some(start) = parse_local_stamp_secs(&self.created_at) else {
            return 0;
        };
        let end = match self.status() {
            ToastStatus::Running => {
                let (y, mo, d, h, mi, s, _) = crate::now_local_full();
                civil_secs(y as i64, mo as i64, d as i64, h as i64, mi as i64, s as i64)
            }
            _ => parse_local_stamp_secs(&self.updated_at).unwrap_or(start),
        };
        end.saturating_sub(start).max(0) as u64
    }

    pub fn remaining_countdown(&self) -> Option<u32> {
        let at = self.reboot_at_epoch?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(at.saturating_sub(now) as u32)
    }

    pub fn begin_countdown(&mut self) {
        if !self.can_start_countdown() || self.countdown_cancelled {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.reboot_at_epoch = Some(now + COUNTDOWN_SECS as u64);
        self.countdown_seconds = COUNTDOWN_SECS;
        self.set_task(
            TaskKind::RestartCountdown,
            TaskStatus::Done,
            "倒计时中",
            None,
        );
        // 通知条里该行保持“倒计时中”，由 UI 根据 reboot_at_epoch 渲染。
    }

    pub fn cancel_countdown(&mut self) {
        self.countdown_cancelled = true;
        self.reboot_at_epoch = None;
        self.touch();
    }
}

fn civil_secs(y: i64, mo: i64, d: i64, h: i64, mi: i64, sec: i64) -> i64 {
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    days * 86400 + h * 3600 + mi * 60 + sec
}

fn parse_local_stamp_secs(stamp: &str) -> Option<i64> {
    let raw = stamp.trim();
    let bytes = raw.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> { raw.get(a..b)?.parse::<i64>().ok() };
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b' ' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let y = num(0, 4)?;
    let mo = num(5, 7)?;
    let d = num(8, 10)?;
    let h = num(11, 13)?;
    let mi = num(14, 16)?;
    let sec = num(17, 19)?;
    Some(civil_secs(y, mo, d, h, mi, sec))
}

fn short_reason(s: &str) -> String {
    let t = s.trim();
    if t.contains("拒绝") || t.contains("denied") {
        "拒绝访问".into()
    } else if t.contains("空间") || t.contains("space") {
        "空间不足".into()
    } else if t.len() > 16 {
        t.chars().take(16).collect()
    } else {
        t.to_string()
    }
}

fn task_row_view(t: &PostbootTask) -> (String, String) {
    match t.status {
        TaskStatus::Pending => {
            let text = if t.kind == TaskKind::SelfDelete {
                "退出后执行".to_string()
            } else {
                "等待".to_string()
            };
            ("wait".into(), text)
        }
        TaskStatus::Running => {
            let text = if t.result.is_empty() {
                "进行中".to_string()
            } else {
                t.result.clone()
            };
            ("run".into(), text)
        }
        TaskStatus::Done => {
            let text = if t.result.is_empty() {
                "完成".to_string()
            } else {
                t.result.clone()
            };
            ("done".into(), text)
        }
        TaskStatus::Skipped => {
            let text = if t.result.is_empty() {
                "跳过".to_string()
            } else {
                t.result.clone()
            };
            ("skip".into(), text)
        }
        TaskStatus::Failed => {
            let text = if !t.result.is_empty() {
                t.result.clone()
            } else {
                t.error.clone().unwrap_or_else(|| "失败".into())
            };
            ("fail".into(), text)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastStatus {
    Running,
    DoneCountdown,
    DoneNoCountdown,
    LogArchiveFailed,
    PermissionSkipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ToastTone {
    #[default]
    Normal,
    Ok,
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastRow {
    pub name: String,
    pub detail: Option<String>,
    pub state: String,
    pub state_text: String,
}

/// 通知条 UI 模型（浅色令牌：白底 #FFFFFF、边框 #D5D7DA、主色 #0067C0、
/// 成功 #0F7B0F、警告 #9A6700、失败 #C42B1C）。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ToastModel {
    pub title: String,
    pub pill: String,
    pub tone: ToastTone,
    pub progress_pct: u32,
    pub progress_running: bool,
    pub meta_left: String,
    pub meta_right: String,
    pub rows: Vec<ToastRow>,
    pub footer_left: String,
    pub footer_right: String,
    pub note: Option<String>,
    pub countdown_secs: Option<u32>,
    pub can_restart_now: bool,
    pub can_later: bool,
    pub can_retry_logs: bool,
    pub can_retry_admin: bool,
    pub can_view_logs: bool,
    pub can_view_report: bool,
    /// 08 Bento 左卡：标签 / 主值 / 小号后缀（如 "/ 5"） / 摘要小号值 / 主值说明。
    pub stat_left_label: String,
    pub stat_left_value: String,
    pub stat_left_unit: Option<String>,
    pub stat_left_small: bool,
    pub stat_left_sub: String,
    /// 08 Bento 右卡：标签 / 主值 / 小号后缀（如 "秒"） / 摘要小号值 / 主值说明。
    pub stat_right_label: String,
    pub stat_right_value: String,
    pub stat_right_unit: Option<String>,
    pub stat_right_small: bool,
    pub stat_right_sub: String,
    /// 08 Bento 列表卡标题与计数胶囊。
    pub list_title: String,
    pub list_count: String,
    /// 作为「当前任务」显示在 Bento 高亮条的 rows 下标（列表卡中不再重复）。
    pub live_index: Option<usize>,
}

// ---------------------------------------------------------------- 状态持久化

/// 原子写入状态文件（先写临时文件再替换；失败回退直接写）。
pub fn save_state(path: &Path, state: &PostbootState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建状态目录失败：{e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    match std::fs::write(&tmp, text.as_bytes()).and_then(|_| std::fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(path, text.as_bytes())
                .map_err(|e| format!("写状态文件 {} 失败：{e}", path.display()))
        }
    }
}

pub fn load_state(path: &Path) -> Result<PostbootState, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读状态文件 {} 失败：{e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("解析状态文件失败：{e}"))
}

// ---------------------------------------------------------------- SetupComplete 标记块

/// 按字节追加标记块：不覆盖原内容；已存在同一标记块时幂等返回 Ok(false)。
#[allow(clippy::permissions_set_readonly_false)]
pub fn append_marker_block(
    path: &Path,
    begin: &str,
    end: &str,
    body: &str,
) -> Result<bool, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let mut bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
    };
    let existing = String::from_utf8_lossy(&bytes);
    if existing.contains(begin) {
        return Ok(false);
    }
    if bytes.is_empty() {
        bytes.extend_from_slice(b"@echo off\r\n");
    } else if !bytes.ends_with(b"\n") {
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(begin.as_bytes());
    bytes.extend_from_slice(b"\r\n");
    for line in body.lines() {
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(end.as_bytes());
    bytes.extend_from_slice(b"\r\n");
    // 只读文件先尝试去掉只读属性（原内容已完整保留并追加），失败则报错保留原文件。
    let write_res = std::fs::write(path, &bytes);
    if let Err(e) = write_res {
        let mut perms = match std::fs::metadata(path) {
            Ok(m) => m.permissions(),
            Err(_) => return Err(format!("写入 {} 失败：{e}", path.display())),
        };
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
            std::fs::write(path, &bytes)
                .map_err(|e| format!("写入 {} 失败（原文件只读）：{e}", path.display()))?;
        } else {
            return Err(format!("写入 {} 失败：{e}", path.display()));
        }
    }
    Ok(true)
}

/// 只删除属于本工具的标记块，保留原文件其他内容。
pub fn remove_marker_block(path: &Path, begin: &str, end: &str) -> Result<bool, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
    };
    let text = String::from_utf8_lossy(&bytes).to_string();
    let mut out = String::with_capacity(text.len());
    let mut removed = false;
    let mut in_block = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if !in_block && trimmed.trim() == begin {
            in_block = true;
            removed = true;
            continue;
        }
        if in_block {
            if trimmed.trim() == end {
                in_block = false;
            }
            continue;
        }
        out.push_str(line);
    }
    if in_block {
        // 没有结束标记：为安全起见不删除未闭合块。
        return Err("标记块未闭合，拒绝修改".into());
    }
    if removed {
        std::fs::write(path, out.as_bytes())
            .map_err(|e| format!("写回 {} 失败：{e}", path.display()))?;
    }
    Ok(removed)
}

pub fn has_marker_block(path: &Path, begin: &str) -> bool {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).contains(begin))
        .unwrap_or(false)
}

/// 内部 SYSTEM 引导块（与用户 F2 完全独立；零高级选项也追加）。
pub fn postboot_marker_body() -> String {
    format!(
        "if exist \"{}\" call \"{}\"",
        BOOTSTRAP_CMD, BOOTSTRAP_CMD
    )
}

/// 退出码标记前缀/后缀（F2/F3 都写这行，worker 只认真实退出码，不靠关键字猜结果）。
pub const EXIT_CODE_MARKER_PREFIX: &str = "[PalingenesisExitCode=";
pub const EXIT_CODE_MARKER_SUFFIX: &str = "]";

/// 从日志文本解析最后一次出现的 `[PalingenesisExitCode=N]`。
pub fn parse_exit_code_marker(text: &str) -> Option<i32> {
    let mut found: Option<i32> = None;
    for (idx, _) in text.match_indices(EXIT_CODE_MARKER_PREFIX) {
        let start = idx + EXIT_CODE_MARKER_PREFIX.len();
        let rest = &text[start..];
        let end = rest.find(EXIT_CODE_MARKER_SUFFIX)?;
        if let Ok(code) = rest[..end].trim().parse::<i32>() {
            found = Some(code);
        }
    }
    found
}

/// 用户 F2 标记块正文：执行命令后追加真实退出码标记。
pub fn f2_marker_body(invocation: &str) -> String {
    format!(
        "{} >> \"%SystemDrive%\\Palingenesis-hook.log\" 2>&1\r\necho [PalingenesisExitCode=%errorlevel%] >> \"%SystemDrive%\\Palingenesis-hook.log\"",
        invocation
    )
}

// ---------------------------------------------------------------- SYSTEM 任务 XML / bootstrap

/// 一次性 SYSTEM 计划任务 XML（避开语言/引号问题）：
/// Principal S-1-5-18 / HighestAvailable（SYSTEM 主体不写 LogonType——XML 枚举不接受
/// ServiceAccount，写回导致 schtasks 报“值超出范围”；系统任务导出本身也省略该节点）；
/// 双触发：系统启动后延迟 20 秒（worker 会等待交互桌面就绪）+ 任意用户登录后延迟 5 秒；
/// 电池供电不停止/不阻止；StartWhenAvailable；IgnoreNew；失败最多重启 3 次；时限 12 小时
/// （需要覆盖手动 OOBE 较长时间的情况）。
/// 注意：文件必须以 UTF-16LE + BOM 写入，声明 encoding="UTF-16"；schtasks /XML 在中文
/// Windows 上拒收无 BOM 的 UTF-8 声明（“无法切换编码”）。
pub fn postboot_task_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Palingenesis postboot optimization worker (one-shot SYSTEM task)</Description>
    <URI>\PalingenesisPostBootWorker</URI>
  </RegistrationInfo>
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
      <Delay>PT20S</Delay>
    </BootTrigger>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT5S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT12H</ExecutionTimeLimit>
    <Priority>7</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{WORKER_EXE}</Command>
      <Arguments>--worker</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// 校验任务 XML 的关键安全属性：SYSTEM、最高权限、启动/登录双触发、
/// 电池不停止、StartWhenAvailable、IgnoreNew、重试 3 次、时限 2 小时、--worker。
pub fn validate_task_xml(xml: &str) -> Result<(), String> {
    if !xml.contains(r#"encoding="UTF-16""#) {
        return Err("任务 XML 必须声明 UTF-16 并按 UTF-16LE + BOM 落盘".into());
    }
    if xml.contains("<LogonType>") {
        return Err(
            "任务 XML 不能包含 LogonType（ServiceAccount 不是合法 XML 枚举，SYSTEM 由 S-1-5-18 表达）"
                .into(),
        );
    }
    let checks = [
        ("S-1-5-18", "Principal 必须是 SYSTEM"),
        ("HighestAvailable", "RunLevel 必须是 HighestAvailable"),
        ("<BootTrigger>", "必须支持系统启动触发（等待桌面就绪）"),
        ("<Delay>PT20S</Delay>", "启动后延迟约 20 秒"),
        ("<LogonTrigger>", "必须由任意用户登录触发"),
        ("<Delay>PT5S</Delay>", "登录后延迟约 5 秒"),
        ("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>", "电池供电不得阻止启动"),
        ("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>", "电池供电不得停止"),
        ("<StartWhenAvailable>true</StartWhenAvailable>", "错过触发后应尽快启动"),
        ("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>", "多实例 IgnoreNew"),
        ("<Count>3</Count>", "失败最多重启 3 次"),
        ("<ExecutionTimeLimit>PT12H</ExecutionTimeLimit>", "执行时限 12 小时"),
        ("--worker", "worker 入口参数"),
        (WORKER_EXE, "worker 路径"),
    ];
    for (needle, why) in checks {
        if !xml.contains(needle) {
            return Err(format!("任务 XML 校验失败：{why}（缺少 {needle}）"));
        }
    }
    Ok(())
}

/// SetupComplete 阶段（SYSTEM）运行的内部引导脚本：注册一次性 SYSTEM 任务并回验；
/// 失败写 `bootstrap-failed.txt`。
pub fn bootstrap_cmd_content() -> String {
    format!(
        concat!(
            "@echo off\r\n",
            "setlocal\r\n",
            "set \"PD={pd}\"\r\n",
            "set \"LOG=%PD%\\bootstrap.log\"\r\n",
            "if not exist \"%PD%\" mkdir \"%PD%\" >nul 2>&1\r\n",
            "echo [%DATE% %TIME%] bootstrap start >> \"%LOG%\"\r\n",
            "if exist \"{ready}\" goto existing_ready\r\n",
            "net start Schedule >> \"%LOG%\" 2>&1\r\n",
            "set \"TRY=0\"\r\n",
            ":create_task\r\n",
            "set /a TRY+=1\r\n",
            "schtasks /Create /TN \"{task}\" /XML \"{xml}\" /F >> \"%LOG%\" 2>&1\r\n",
            "if not errorlevel 1 goto created_task\r\n",
            "if %TRY% GEQ 10 goto create_task_cli\r\n",
            "ping 127.0.0.1 -n 3 >nul\r\n",
            "goto create_task\r\n",
            ":create_task_cli\r\n",
            "echo [%DATE% %TIME%] XML create failed, fallback to schtasks CLI >> \"%LOG%\"\r\n",
            "schtasks /Create /TN \"{task}\" /TR \"{worker} --worker\" /SC ONLOGON /RU SYSTEM /RL HIGHEST /F >> \"%LOG%\" 2>&1\r\n",
            "if errorlevel 1 goto fail\r\n",
            ":created_task\r\n",
            "schtasks /Query /TN \"{task}\" /XML >nul 2>&1\r\n",
            "if errorlevel 1 goto fail\r\n",
            "schtasks /Query /TN \"{task}\" /XML | findstr /I \"S-1-5-18\" >nul 2>&1\r\n",
            "if errorlevel 1 goto fail\r\n",
            "schtasks /Query /TN \"{task}\" /XML | findstr /I \"HighestAvailable\" >nul 2>&1\r\n",
            "if errorlevel 1 goto fail\r\n",
            "> \"{ready}\" echo ready %DATE% %TIME%\r\n",
            "if exist \"{failed}\" del /f /q \"{failed}\" >nul 2>&1\r\n",
            "echo [%DATE% %TIME%] bootstrap ready, trigger worker now >> \"%LOG%\"\r\n",
            "schtasks /Run /TN \"{task}\" >> \"%LOG%\" 2>&1\r\n",
            "exit /b 0\r\n",
            ":existing_ready\r\n",
            "schtasks /Query /TN \"{task}\" /XML | findstr /I \"S-1-5-18\" >nul 2>&1\r\n",
            "if errorlevel 1 goto recreate\r\n",
            "echo [%DATE% %TIME%] bootstrap ready already, trigger worker >> \"%LOG%\"\r\n",
            "schtasks /Run /TN \"{task}\" >> \"%LOG%\" 2>&1\r\n",
            "exit /b 0\r\n",
            ":recreate\r\n",
            "del /f /q \"{ready}\" >nul 2>&1\r\n",
            "net start Schedule >> \"%LOG%\" 2>&1\r\n",
            "set \"TRY=0\"\r\n",
            "goto create_task\r\n",
            ":fail\r\n",
            "> \"{failed}\" echo bootstrap failed: task register/verify failed %DATE% %TIME%\r\n",
            "echo [%DATE% %TIME%] bootstrap failed >> \"%LOG%\"\r\n",
            "exit /b 1\r\n",
        ),
        pd = PROGRAM_DATA_DIR,
        task = TASK_NAME,
        xml = TASK_XML,
        worker = WORKER_EXE,
        ready = READY_MARKER,
        failed = BOOTSTRAP_FAILED,
    )
}

/// 首次管理员登录发现 bootstrap 失败/任务缺失时的兜底提示（需用户确认 UAC，绝不绕过）。
pub fn bootstrap_failed_content(reason: &str) -> String {
    format!(
        "bootstrap failed: {reason}\n需要管理员权限继续收尾：请以管理员身份运行 {BOOTSTRAP_CMD}\n"
    )
}

/// 写入 PE 阶段预置的 SYSTEM 收尾文件（不调用 icacls；真实部署由 `apply_acl` 单独设置）。
pub struct StagedBootstrap {
    pub files: Vec<String>,
    pub marker_appended: bool,
}

pub fn stage_postboot_files(
    target_root: &Path,
    plan: &PostbootPlan,
    exe_bytes: &[u8],
) -> Result<StagedBootstrap, String> {
    let pd = target_root.join("ProgramData").join("Palingenesis");
    let state_dir = pd.join("state");
    std::fs::create_dir_all(&state_dir).map_err(|e| format!("创建 ProgramData 目录失败：{e}"))?;
    let exe_path = pd.join("postboot.exe");
    std::fs::write(&exe_path, exe_bytes).map_err(|e| format!("写 postboot.exe 失败：{e}"))?;
    let bootstrap = pd.join("bootstrap.cmd");
    std::fs::write(&bootstrap, bootstrap_cmd_content().as_bytes())
        .map_err(|e| format!("写 bootstrap.cmd 失败：{e}"))?;
    let xml = pd.join("postboot-task.xml");
    // schtasks /XML 原生导出格式是 UTF-16LE + BOM；显式写同格式避免不同语言版 Windows
    // 对无 BOM UTF-8 的解析差异。
    let mut xml_bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in postboot_task_xml().encode_utf16() {
        xml_bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&xml, &xml_bytes).map_err(|e| format!("写 postboot-task.xml 失败：{e}"))?;
    let state = PostbootState::new(plan.clone());
    let state_path = state_dir.join("postboot.json");
    save_state(&state_path, &state)?;
    let setup_complete = target_root
        .join("Windows")
        .join("Setup")
        .join("Scripts")
        .join("SetupComplete.cmd");
    let marker_appended = append_marker_block(
        &setup_complete,
        POSTBOOT_BEGIN,
        POSTBOOT_END,
        &postboot_marker_body(),
    )?;
    Ok(StagedBootstrap {
        files: vec![
            exe_path.to_string_lossy().to_string(),
            bootstrap.to_string_lossy().to_string(),
            xml.to_string_lossy().to_string(),
            state_path.to_string_lossy().to_string(),
            setup_complete.to_string_lossy().to_string(),
        ],
        marker_appended,
    })
}

/// 给目录设置 SYSTEM/Administrators 完全控制（可选 Users 只读/执行）ACL。
pub fn apply_system_admin_acl(dir: &Path, users_read: bool) -> Result<(), String> {
    if !dir.exists() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    let mut c = std::process::Command::new(crate::system32("icacls.exe"));
    crate::hide_console(&mut c);
    c.arg(dir)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg("SYSTEM:(OI)(CI)F")
        .arg("Administrators:(OI)(CI)F");
    if users_read {
        c.arg("Users:(OI)(CI)RX");
    }
    let out = c.output().map_err(|e| format!("启动 icacls 失败：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "设置 ACL 失败：{}",
            crate::decode_console(&out.stdout)
        ));
    }
    Ok(())
}

/// 真实部署时给 ProgramData\Palingenesis 设置 ACL：
/// SYSTEM/Administrators 完全控制，Users 只读/执行（防止低权限替换 SYSTEM 程序提权）。
pub fn apply_program_data_acl(root: &Path) -> Result<(), String> {
    let dir = root.join("ProgramData").join("Palingenesis");
    if !dir.exists() {
        return Err("ProgramData\\Palingenesis 不存在".into());
    }
    apply_system_admin_acl(&dir, true)?;
    // state/logs 只允许 SYSTEM/Administrators 修改；单独创建 ipc 目录允许普通用户写指令文件
    //（UI→worker IPC 仍校验调用者 SID/Session/attempt，worker 只执行白名单动作）。
    for sub in ["state", "logs", "ipc"] {
        let p = dir.join(sub);
        if !p.exists() {
            let _ = std::fs::create_dir_all(&p);
        }
    }
    let ipc = dir.join("ipc");
    if ipc.exists() {
        let mut c = std::process::Command::new(crate::system32("icacls.exe"));
        crate::hide_console(&mut c);
        let _ = c
            .arg(&ipc)
            .arg("/grant")
            .arg("Users:(OI)(CI)M")
            .output();
    }
    Ok(())
}

// ---------------------------------------------------------------- UI 指令 IPC

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiCommand {
    /// restart_now / restart_later / retry_logs / retry_admin / view_logs / view_report / close
    pub action: String,
    pub attempt: u32,
    pub sid: String,
    pub session: u32,
    pub created: String,
}

impl UiCommand {
    pub fn is_allowed_action(&self) -> bool {
        matches!(
            self.action.as_str(),
            "restart_now"
                | "restart_later"
                | "retry_logs"
                | "retry_admin"
                | "view_logs"
                | "view_report"
                | "close"
        )
    }
}

/// 校验 UI 指令：只接受白名单动作、匹配当前 attempt、调用者 SID 与 Session 必须一致。
pub fn validate_ui_command(
    cmd: &UiCommand,
    expected_sid: &str,
    expected_session: u32,
    attempt: u32,
) -> Result<(), String> {
    if !cmd.is_allowed_action() {
        return Err(format!("不允许的 UI 指令：{}", cmd.action));
    }
    if cmd.attempt != attempt {
        return Err(format!(
            "UI 指令 attempt 不匹配（期望 {attempt}，收到 {}）",
            cmd.attempt
        ));
    }
    if cmd.sid.trim().is_empty() || !cmd.sid.eq_ignore_ascii_case(expected_sid.trim()) {
        return Err("UI 指令 SID 校验失败".into());
    }
    if cmd.session != expected_session {
        return Err("UI 指令 Session 校验失败".into());
    }
    Ok(())
}

pub fn write_ui_command(dir: &Path, cmd: &UiCommand) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dir.join("postboot-cmd.json");
    let tmp = dir.join("postboot-cmd.json.tmp");
    let text = serde_json::to_string_pretty(cmd).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, &text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).or_else(|_| std::fs::write(&p, &text)).map_err(|e| e.to_string())
}

pub fn read_ui_command(dir: &Path) -> Option<UiCommand> {
    let p = dir.join("postboot-cmd.json");
    let text = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_ui_command(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("postboot-cmd.json"));
}

// ---------------------------------------------------------------- 最终报告

/// 生成最终报告文本：记录 attempt、核心结果、高级选项逐项、进入系统后任务、日志归档路径与结论。
pub fn final_report_text(state: &PostbootState, timestamp: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "[{timestamp}] attempt {} · 进入系统后收尾最终报告\n",
        state.attempt
    ));
    if let Some(f) = &state.log_failure {
        out.push_str(&format!("日志回写: 失败（{f}）\n"));
        out.push_str("结论: 收尾暂停，保留现场，可手动重试\n");
    } else if state.log_verified {
        out.push_str(&format!(
            "日志回写: 完成并校验（{} 个归档文件）\n",
            state.log_files.len()
        ));
    } else {
        out.push_str("日志回写: 未完成\n");
    }
    out.push_str("进入系统后任务:\n");
    for t in &state.tasks {
        let st = match t.status {
            TaskStatus::Pending => "等待",
            TaskStatus::Running => "进行中",
            TaskStatus::Done => "完成",
            TaskStatus::Skipped => "跳过",
            TaskStatus::Failed => "失败",
        };
        let extra = if !t.result.is_empty() {
            t.result.clone()
        } else {
            t.error.clone().unwrap_or_default()
        };
        out.push_str(&format!("{} {} {}\n", t.kind_name(), st, extra));
    }
    out.push_str(&format!(
        "未生效/失败合计: {} 项；跳过: {} 项\n",
        state.counts().1,
        state.counts().2
    ));
    if state.plan.is_zero_options() {
        out.push_str(&format!("{}\n", state.plan.zero_options_note()));
    }
    out.push_str("日志归档位置:\n");
    for f in &state.log_files {
        out.push_str(&format!("  {} ({} bytes, sha256={})\n", f.target, f.bytes, f.sha256));
    }
    for p in &state.log_retained {
        out.push_str(&format!("  保留原始日志: {p}\n"));
    }
    out
}

impl PostbootTask {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            TaskKind::HookF2 => "hook_f2",
            TaskKind::HookF3 => "hook_f3",
            TaskKind::AutoLogonClean => "auto_logon_clean",
            TaskKind::PeRescueClean => "pe_rescue_clean",
            TaskKind::LogArchive => "log_archive",
            TaskKind::G9ClearDisks => "clear_disks",
            TaskKind::MergeD => "merge_d",
            TaskKind::EscortCopy => "escort_copy",
            TaskKind::EscortWipe => "escort_wipe",
            TaskKind::EscortRestore => "escort_restore",
            TaskKind::CleanupResidue => "cleanup_residue",
            TaskKind::FinalReport => "final_report",
            TaskKind::RestartCountdown => "restart_countdown",
            TaskKind::SelfDelete => "self_delete",
        }
    }
}

/// 写最终报告到所有可写目标（保底 C:\Palingenesis\final-report.txt + ProgramData 归档目录）。
pub fn write_final_report(paths: &[PathBuf], text: &str) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    let mut errors = Vec::new();
    for p in paths {
        if let Some(parent) = p.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                errors.push(format!("创建 {} 失败：{e}", parent.display()));
                continue;
            }
        }
        match std::fs::write(p, text.as_bytes()) {
            Ok(()) => {
                let ok = std::fs::metadata(p).map(|m| m.len() == text.len() as u64).unwrap_or(false);
                if ok {
                    written.push(p.to_string_lossy().to_string());
                } else {
                    errors.push(format!("报告校验失败：{}", p.display()));
                }
            }
            Err(e) => errors.push(format!("写报告 {} 失败：{e}", p.display())),
        }
    }
    if written.is_empty() {
        Err(errors.join("；"))
    } else {
        Ok(written)
    }
}

/// 清理残留时的保护判断：日志/报告/用户文件永远不能被清理删除。
pub fn is_protected_residue_path(path: &Path) -> bool {
    let low = path.to_string_lossy().to_ascii_lowercase();
    low.contains("\\logs\\")
        || low.ends_with("\\logs")
        || low.contains("final-report")
        || low.contains("advanced-report")
        || low.contains("\\palingenesis\\logs")
        || low.contains("\\programdata\\palingenesis\\logs")
        || low.contains("\\programdata\\palingenesis\\state")
}

/// 可测试的残留清理：只删除列表中的本工具残留；受保护路径（日志/报告/状态）跳过。
pub fn cleanup_residue_paths(paths: &[PathBuf]) -> (Vec<String>, Vec<String>) {
    let mut removed = Vec::new();
    let mut skipped = Vec::new();
    for p in paths {
        if is_protected_residue_path(p) {
            skipped.push(format!("受保护（日志/报告）: {}", p.display()));
            continue;
        }
        if !p.exists() {
            continue;
        }
        let res = if p.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        };
        match res {
            Ok(()) => removed.push(p.to_string_lossy().to_string()),
            Err(e) => skipped.push(format!("删除失败 {}：{e}", p.display())),
        }
    }
    (removed, skipped)
}

/// 自销毁删除助手脚本：倒计时到期后由 worker 启动，先等待 worker 进程退出（最多约 30 秒），
/// 再把本工具创建过的目录整个递归删除（含 logs / RegBackup / libwim / pe-ok 等全部文件），
/// 最后调用 shutdown 重启；删除不完全时保留一次性 RunOnce 重试项；脚本结束时删除临时脚本自身。
pub fn self_delete_script(
    purge_dirs: &[PathBuf],
    preserve_logs_under: Option<&Path>,
    worker_pid: u32,
) -> String {
    let mut s = String::new();
    s.push_str("@echo off\r\n");
    s.push_str("setlocal EnableExtensions\r\n");
    s.push_str(&format!("set \"WPID={worker_pid}\"\r\n"));
    s.push_str("set \"SELF=%~f0\"\r\n");
    s.push_str("set \"RETRY_SCRIPT=%TEMP%\\PalingenesisSelfDeleteRetry.cmd\"\r\n");
    // 等待 worker 进程退出：最多约 30 秒（60 × 500ms），避免重启杀死删除助手自身。
    s.push_str("set /a WAIT_N=0\r\n");
    s.push_str(":wait_worker\r\n");
    s.push_str("tasklist /FI \"PID eq %WPID%\" 2>nul | find /I \"%WPID%\" >nul\r\n");
    s.push_str("if errorlevel 1 goto worker_exited\r\n");
    s.push_str("set /a WAIT_N+=1\r\n");
    s.push_str("if %WAIT_N% GEQ 60 goto worker_exited\r\n");
    s.push_str("ping 127.0.0.1 -n 1 -w 500 >nul\r\n");
    s.push_str("goto wait_worker\r\n");
    s.push_str(":worker_exited\r\n");
    // 通知条 UI 进程也运行在 C:\ProgramData\Palingenesis\postboot.exe，不先结束会锁住文件导致整目录删不掉。
    s.push_str("taskkill /F /IM postboot.exe >nul 2>&1\r\n");
    s.push_str("schtasks /Delete /TN \"\\PalingenesisPostBootWorker\" /F >nul 2>&1\r\n");
    s.push_str("schtasks /Delete /TN \"\\Palingenesis\\PostBootWorker\" /F >nul 2>&1\r\n");
    s.push_str("reg delete \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce\" /v PalingenesisFirstLogon /f >nul 2>&1\r\n");
    s.push_str("reg delete \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce\" /v PalingenesisClearAutoLogon /f >nul 2>&1\r\n");
    s.push_str("set \"LEFT=0\"\r\n");
    for p in purge_dirs {
        let clean = p
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .replace(['\r', '\n'], "");
        if clean.is_empty() {
            continue;
        }
        s.push_str(&format!(
            "if exist \"{clean}\" rd /s /q \"{clean}\" >nul 2>&1\r\n"
        ));
        s.push_str(&format!("if exist \"{clean}\" set \"LEFT=1\"\r\n"));
    }
    // 用户软件日志目录（%LOCALAPPDATA%\Palingenesis\logs）是永久日志储存地：
    // 只清理同级其他残留，保留 logs 子目录，避免日志整合与回写完成后又被自销毁删掉。
    if let Some(parent) = preserve_logs_under {
        let clean = parent
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .replace(['\r', '\n'], "");
        if !clean.is_empty() {
            s.push_str(&format!("if exist \"{clean}\" (\r\n"));
            s.push_str(&format!("  for /d %%D in (\"{clean}\\*\") do (\r\n"));
            s.push_str("    if /I not \"%%~nxD\"==\"logs\" rd /s /q \"%%D\" >nul 2>&1\r\n");
            s.push_str("  )\r\n");
            s.push_str(&format!("  for %%F in (\"{clean}\\*\") do del /f /q \"%%F\" >nul 2>&1\r\n"));
            s.push_str(")\r\n");
        }
    }
    s.push_str("if \"%LEFT%\"==\"1\" goto retry_cleanup\r\n");
    s.push_str("reg delete \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce\" /v PalingenesisSelfDeleteRetry /f >nul 2>&1\r\n");
    s.push_str("del /f /q \"%RETRY_SCRIPT%\" >nul 2>&1\r\n");
    s.push_str("goto reboot\r\n");
    s.push_str(":retry_cleanup\r\n");
    s.push_str("copy /y \"%SELF%\" \"%RETRY_SCRIPT%\" >nul 2>&1\r\n");
    s.push_str("reg add \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce\" /v PalingenesisSelfDeleteRetry /t REG_SZ /d \"cmd.exe /c call \\\"%RETRY_SCRIPT%\\\"\" /f >nul 2>&1\r\n");
    s.push_str(":reboot\r\n");
    s.push_str("rem 删除失败也继续尝试重启；重启由删除助手完成，worker 已退出。\r\n");
    s.push_str("shutdown /r /t 0 /f\r\n");
    s.push_str("del /f /q \"%SELF%\" >nul 2>&1\r\n");
    s.push_str("exit /b 0\r\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::InstallOptions;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pal-postboot-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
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
    fn zero_options_plan_still_has_baseline_tasks() {
        let plan = PostbootPlan::from_task(&task_with(InstallOptions::default()));
        assert!(plan.is_zero_options());
        let tasks = plan.tasks();
        let kinds: Vec<TaskKind> = tasks.iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TaskKind::LogArchive,
                TaskKind::CleanupResidue,
                TaskKind::FinalReport,
                TaskKind::RestartCountdown,
                TaskKind::SelfDelete
            ]
        );
        let state = PostbootState::new(plan);
        assert_eq!(state.tasks.len(), 5);
        assert_eq!(state.status(), ToastStatus::Running);
        let m = state.toast_model(0);
        assert_eq!(m.title, "系统优化进行中");
        assert_eq!(m.pill, "强制收尾");
        assert!(m.note.as_deref().unwrap_or("").contains("未选择高级选项"));
    }

    #[test]
    fn full_options_plan_generates_all_dynamic_tasks_in_fixed_order() {
        let mut opts = InstallOptions {
            unattended: true,
            desktop_this_pc: true,
            disable_uac: true,
            block_bitlocker_auto: true,
            bypass_nro: true,
            bypass_win11_hw: true,
            pe_rescue: true,
            clear_other_disks: true,
            single_c_plan2: true,
            full_disk_wipe: true,
            g9_disk_ids: vec!["sig=1;model=x;size=1;parts=".into()],
            ..Default::default()
        };
        opts.hook_setup = Some(crate::options::HookCmd {
            cmd: "f2.cmd".into(),
            ..Default::default()
        });
        opts.hook_first_logon = Some(crate::options::HookCmd {
            cmd: "f3.cmd".into(),
            ..Default::default()
        });
        let plan = PostbootPlan::from_task(&task_with(opts));
        assert!(!plan.is_zero_options());
        // 全开冲突：全盘护航统一清盘，G9 让位，避免先清掉软件所在盘。
        assert!(plan.escort && !plan.g9);
        let kinds: Vec<TaskKind> = plan.tasks().iter().map(|t| t.kind).collect();
        assert!(!kinds.contains(&TaskKind::G9ClearDisks));
        let pos = |k: TaskKind| kinds.iter().position(|x| *x == k).unwrap();
        assert!(pos(TaskKind::HookF2) < pos(TaskKind::HookF3));
        assert!(pos(TaskKind::HookF3) < pos(TaskKind::AutoLogonClean));
        assert!(pos(TaskKind::AutoLogonClean) < pos(TaskKind::PeRescueClean));
        assert!(pos(TaskKind::PeRescueClean) < pos(TaskKind::LogArchive));
        assert!(pos(TaskKind::LogArchive) < pos(TaskKind::MergeD));
        assert!(pos(TaskKind::MergeD) < pos(TaskKind::EscortCopy));
        assert!(pos(TaskKind::EscortCopy) < pos(TaskKind::EscortWipe));
        assert!(pos(TaskKind::EscortWipe) < pos(TaskKind::EscortRestore));
        assert!(pos(TaskKind::EscortRestore) < pos(TaskKind::CleanupResidue));
        assert!(pos(TaskKind::CleanupResidue) < pos(TaskKind::FinalReport));
        assert!(pos(TaskKind::FinalReport) < pos(TaskKind::RestartCountdown));
        assert!(pos(TaskKind::RestartCountdown) < pos(TaskKind::SelfDelete));
    }

    #[test]
    fn cancelled_advanced_plan_drops_dynamic_tasks() {
        let mut task = task_with(InstallOptions {
            unattended: true,
            clear_other_disks: true,
            ..Default::default()
        });
        task.advanced_cancelled = true;
        let plan = PostbootPlan::from_task(&task);
        assert!(plan.is_zero_options());
        assert!(!plan.unattended && !plan.g9);
        assert_eq!(plan.tasks().len(), 5);
    }

    #[test]
    fn state_machine_hard_gate_on_log_failure_and_self_delete() {
        let plan = PostbootPlan::from_task(&task_with(InstallOptions::default()));
        let mut st = PostbootState::new(plan);
        // 未完成时不能倒计时/自毁
        assert!(!st.can_start_countdown());
        assert!(!st.can_destroy_or_cleanup());
        st.log_verified = true;
        st.final_report_written = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::CleanupResidue, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::RestartCountdown, TaskStatus::Done, "完成", None);
        assert!(st.can_start_countdown());
        assert!(st.can_destroy_or_cleanup());
        st.begin_countdown();
        assert_eq!(st.status(), ToastStatus::DoneCountdown);
        let m = st.toast_model(10);
        assert_eq!(m.title, "系统优化完成");
        assert_eq!(m.pill, "待重启");
        assert!(m.can_restart_now && m.can_later);
        assert!(m.rows.iter().any(|r| r.state_text.contains("倒计时中")));
        // 取消自动重启
        st.cancel_countdown();
        assert_eq!(st.status(), ToastStatus::DoneNoCountdown);

        // 日志回写失败：硬拦截
        let mut fail = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions::default(),
        )));
        fail.mark_log_failure("拒绝访问");
        assert_eq!(fail.status(), ToastStatus::LogArchiveFailed);
        assert!(!fail.can_start_countdown());
        assert!(!fail.can_destroy_or_cleanup());
        let m = fail.toast_model(0);
        assert_eq!(m.title, "收尾暂停 · 日志回写失败");
        assert_eq!(m.pill, "日志未保存");
        assert_eq!(m.tone, ToastTone::Danger);
        assert!(m.can_retry_logs);
        assert!(m.rows.iter().any(|r| r.name == "清理任务残留" && r.state == "skip"));
        assert!(m.rows.iter().any(|r| r.name == "自销毁软件" && r.state_text.contains("已阻止")));
    }

    #[test]
    fn countdown_waits_for_all_pre_tasks_but_not_for_countdown_or_self_delete() {
        let plan = PostbootPlan::from_task(&task_with(InstallOptions::default()));
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        st.final_report_written = true;
        for k in [TaskKind::LogArchive, TaskKind::CleanupResidue, TaskKind::FinalReport] {
            st.set_task(k, TaskStatus::Done, "完成", None);
        }
        // 倒计时任务自身仍为 Pending/Running 时也必须允许开始倒计时
        st.set_task(TaskKind::RestartCountdown, TaskStatus::Running, "", None);
        assert!(st.can_start_countdown());
        st.begin_countdown();
        assert_eq!(st.status(), ToastStatus::DoneCountdown);
        assert_eq!(st.task_status(TaskKind::RestartCountdown), Some(TaskStatus::Done));
        // 自销毁保持等待不影响倒计时
        assert_eq!(st.task_status(TaskKind::SelfDelete), Some(TaskStatus::Pending));
    }

    #[test]
    fn log_retry_resets_only_hard_blocked_tasks_and_is_idempotent() {
        let mut opts = InstallOptions {
            clear_other_disks: true,
            g9_disk_ids: vec!["id".into()],
            ..Default::default()
        };
        opts.hook_first_logon = Some(crate::options::HookCmd {
            cmd: "f3.cmd".into(),
            ..Default::default()
        });
        let plan = PostbootPlan::from_task(&task_with(opts));
        let mut st = PostbootState::new(plan);
        st.set_task(TaskKind::HookF3, TaskStatus::Done, "完成", None);
        st.mark_log_failure("拒绝访问");
        assert_eq!(st.status(), ToastStatus::LogArchiveFailed);
        st.reset_for_log_retry();
        assert!(st.log_failure.is_none());
        assert_eq!(st.task_status(TaskKind::LogArchive), Some(TaskStatus::Pending));
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Pending));
        assert_eq!(st.task_status(TaskKind::CleanupResidue), Some(TaskStatus::Pending));
        assert_eq!(st.task_status(TaskKind::FinalReport), Some(TaskStatus::Pending));
        assert_eq!(st.task_status(TaskKind::SelfDelete), Some(TaskStatus::Pending));
        assert_eq!(st.task_status(TaskKind::RestartCountdown), Some(TaskStatus::Pending));
        // 已完成的任务不重置
        assert_eq!(st.task_status(TaskKind::HookF3), Some(TaskStatus::Done));
        // 非失败态幂等
        let before = serde_json::to_string(&st).unwrap();
        st.reset_for_log_retry();
        assert_eq!(serde_json::to_string(&st).unwrap(), before);
    }

    #[test]
    fn permission_fallback_marks_privileged_tasks_skipped() {
        let opts = InstallOptions {
            clear_other_disks: true,
            unattended: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(opts)));
        st.log_verified = true;
        st.final_report_written = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::AutoLogonClean, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
        st.mark_permission_skipped("任务注册被策略阻止");
        assert_eq!(st.status(), ToastStatus::PermissionSkipped);
        assert!(
            !st.can_destroy_or_cleanup(),
            "权限不足安全跳过时绝不能自毁/清理，保留现场等待管理员"
        );
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Skipped));
        let m = st.toast_model(0);
        assert_eq!(m.title, "部分任务需要管理员权限");
        assert_eq!(m.pill, "权限不足");
        assert_eq!(m.tone, ToastTone::Warn);
        assert!(m.can_retry_admin);
        assert!(m.rows.iter().any(|r| r.name.contains("SYSTEM") && r.state == "fail"));
    }

    #[test]
    fn resume_normalizes_running_and_never_rewipes_after_wipe_started() {
        // 全盘护航与 G9 同时开启时 G9 让位，因此这里单独覆盖 G9 与方案②的续跑归一化。
        let opts = InstallOptions {
            clear_other_disks: true,
            single_c_plan2: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(opts)));
        st.set_task(TaskKind::LogArchive, TaskStatus::Running, "", None);
        st.g9_stage = StagePhase::WipeStarted;
        st.merge_stage = StagePhase::WipeStarted;
        assert!(st.normalize_for_resume());
        assert_eq!(st.task_status(TaskKind::LogArchive), Some(TaskStatus::Pending));
        assert_eq!(st.g9_stage, StagePhase::Interrupted);
        assert_eq!(st.merge_stage, StagePhase::Interrupted);
        assert_eq!(st.task_status(TaskKind::G9ClearDisks), Some(TaskStatus::Failed));
        assert!(st.task(TaskKind::G9ClearDisks).unwrap().result.contains("不盲目二次清盘"));
        // 幂等
        assert!(!st.normalize_for_resume());
        // 全盘护航：wipe_started 中断不盲目二次清盘；wipe_done 之后可续跑恢复。
        let mut escort_st = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions {
                full_disk_wipe: true,
                ..Default::default()
            },
        )));
        escort_st.escort_stage = StagePhase::WipeStarted;
        assert!(escort_st.normalize_for_resume());
        assert_eq!(escort_st.escort_stage, StagePhase::Interrupted);
        assert_eq!(
            escort_st.task_status(TaskKind::EscortWipe),
            Some(TaskStatus::Failed)
        );
        let mut st2 = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions {
            full_disk_wipe: true,
            ..Default::default()
        })));
        st2.escort_stage = StagePhase::WipeDone;
        st2.normalize_for_resume();
        assert_eq!(st2.task_status(TaskKind::EscortWipe), Some(TaskStatus::Done));
        assert_eq!(st2.escort_stage, StagePhase::WipeDone);
    }

    #[test]
    fn state_roundtrip_persists_attempt_and_progress() {
        let dir = temp_dir("state");
        let p = dir.join("postboot.json");
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions {
            clear_other_disks: true,
            g9_disk_ids: vec!["id-1".into()],
            ..Default::default()
        })));
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "已校验", None);
        save_state(&p, &st).unwrap();
        let back = load_state(&p).unwrap();
        assert_eq!(back.attempt, st.attempt);
        assert_eq!(back.plan.g9_disk_ids, vec!["id-1".to_string()]);
        assert_eq!(back.task_status(TaskKind::LogArchive), Some(TaskStatus::Done));
        assert_eq!(back.tasks.len(), st.tasks.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn setupcomplete_marker_append_preserves_original_and_removes_only_own_block() {
        let dir = temp_dir("marker");
        let p = dir.join("SetupComplete.cmd");
        let original = "@echo off\r\necho user-script\r\nother-tool --run\r\n";
        std::fs::write(&p, original).unwrap();
        // 模拟非 UTF-8 原内容也能按字节保留
        let mut raw = original.as_bytes().to_vec();
        raw.extend_from_slice(&[0x80, 0x81, 0xFF, b'\r', b'\n']);
        std::fs::write(&p, &raw).unwrap();
        let appended = append_marker_block(&p, POSTBOOT_BEGIN, POSTBOOT_END, &postboot_marker_body())
            .unwrap();
        assert!(appended);
        // 幂等：重复追加不重复写
        assert!(!append_marker_block(&p, POSTBOOT_BEGIN, POSTBOOT_END, &postboot_marker_body())
            .unwrap());
        let after = std::fs::read(&p).unwrap();
        assert!(after.starts_with(&raw), "原有字节必须完整保留");
        let text = String::from_utf8_lossy(&after);
        assert!(text.contains("PALINGENESIS-POSTBOOT-BEGIN"));
        assert!(text.contains("bootstrap.cmd"));
        assert_eq!(text.matches("PALINGENESIS-POSTBOOT-BEGIN").count(), 1);
        // F2 标记块独立追加、互不影响
        append_marker_block(&p, F2_BEGIN, F2_END, &f2_marker_body("call f2.cmd")).unwrap();
        assert!(has_marker_block(&p, F2_BEGIN));
        assert!(has_marker_block(&p, POSTBOOT_BEGIN));
        // 只删内部块，F2 与原内容保留
        assert!(remove_marker_block(&p, POSTBOOT_BEGIN, POSTBOOT_END).unwrap());
        let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).to_string();
        assert!(!text.contains("PALINGENESIS-POSTBOOT-BEGIN"));
        assert!(text.contains("PALINGENESIS-F2-BEGIN"));
        assert!(text.contains("echo user-script"));
        assert!(text.contains("other-tool --run"));
        assert!(text.as_bytes().starts_with(&raw[..original.len()]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn task_xml_has_system_principal_and_required_settings() {
        let xml = postboot_task_xml();
        validate_task_xml(&xml).unwrap();
        assert!(xml.contains(r#"encoding="UTF-16""#));
        assert!(!xml.contains("<LogonType>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
        assert!(xml.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(xml.contains("<BootTrigger>"));
        assert!(xml.contains("<Delay>PT20S</Delay>"));
        assert!(xml.contains("<Delay>PT5S</Delay>"));
        assert!(xml.contains("<Command>C:\\ProgramData\\Palingenesis\\postboot.exe</Command>"));
        assert!(xml.contains("<Arguments>--worker</Arguments>"));
        assert!(validate_task_xml("<Task/>").is_err());
        let boot = bootstrap_cmd_content();
        assert!(boot.contains("schtasks /Create /TN \"\\PalingenesisPostBootWorker\""));
        assert!(boot.contains(":create_task"));
        assert!(boot.contains(":create_task_cli"));
        assert!(boot.contains(":existing_ready"));
        assert!(boot.contains("net start Schedule"));
        assert!(boot.contains("/SC ONLOGON /RU SYSTEM /RL HIGHEST /F"));
        assert!(boot.contains("schtasks /Run /TN \"\\PalingenesisPostBootWorker\""));
        assert!(boot.contains("S-1-5-18"));
        assert!(boot.contains("bootstrap-failed.txt"));
        assert!(boot.contains("postboot-ready.txt"));
    }

    #[test]
    fn stage_postboot_files_writes_system_bootstrap_and_independent_marker() {
        let root = temp_dir("stage");
        let setup = root.join("Windows/Setup/Scripts/SetupComplete.cmd");
        std::fs::create_dir_all(setup.parent().unwrap()).unwrap();
        std::fs::write(&setup, b"@echo off\r\necho existing\r\n").unwrap();
        let mut opts = InstallOptions {
            clear_other_disks: true,
            g9_disk_ids: vec!["sig=1;model=x;size=1;parts=".into()],
            ..Default::default()
        };
        opts.hook_setup = Some(crate::options::HookCmd {
            cmd: "f2.cmd".into(),
            ..Default::default()
        });
        let plan = PostbootPlan::from_task(&task_with(opts));
        let staged = stage_postboot_files(&root, &plan, b"fake-exe").unwrap();
        assert!(staged.marker_appended);
        for rel in [
            "ProgramData/Palingenesis/postboot.exe",
            "ProgramData/Palingenesis/bootstrap.cmd",
            "ProgramData/Palingenesis/postboot-task.xml",
            "ProgramData/Palingenesis/state/postboot.json",
        ] {
            assert!(root.join(rel).is_file(), "缺少 {rel}");
        }
        let text = std::fs::read_to_string(&setup).unwrap();
        assert!(text.contains("echo existing"));
        assert!(text.contains("PALINGENESIS-POSTBOOT-BEGIN"));
        let xml_bytes =
            std::fs::read(root.join("ProgramData/Palingenesis/postboot-task.xml")).unwrap();
        assert_eq!(&xml_bytes[..2], &[0xFF, 0xFE], "任务 XML 应为 UTF-16LE + BOM");
        let body = &xml_bytes[2..];
        let units: Vec<u16> = (0..body.len() / 2)
            .map(|i| u16::from_le_bytes([body[i * 2], body[i * 2 + 1]]))
            .collect();
        let xml_text = String::from_utf16(&units).unwrap();
        assert!(xml_text.contains(r#"encoding="UTF-16""#));
        validate_task_xml(&xml_text).unwrap();
        let st = load_state(&root.join("ProgramData/Palingenesis/state/postboot.json")).unwrap();
        assert_eq!(st.plan.g9_disk_ids.len(), 1);
        assert!(st.task(TaskKind::G9ClearDisks).is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ui_command_validates_action_attempt_sid_and_session() {
        let cmd = UiCommand {
            action: "restart_later".into(),
            attempt: 3,
            sid: "S-1-5-21-1000".into(),
            session: 1,
            created: "now".into(),
        };
        validate_ui_command(&cmd, "S-1-5-21-1000", 1, 3).unwrap();
        assert!(validate_ui_command(&cmd, "S-1-5-21-9999", 1, 3).is_err());
        assert!(validate_ui_command(&cmd, "S-1-5-21-1000", 2, 3).is_err());
        assert!(validate_ui_command(&cmd, "S-1-5-21-1000", 1, 4).is_err());
        let mut bad = cmd.clone();
        bad.action = "format_disk".into();
        assert!(validate_ui_command(&bad, "S-1-5-21-1000", 1, 3).is_err());
        let dir = temp_dir("ui");
        write_ui_command(&dir, &cmd).unwrap();
        assert_eq!(read_ui_command(&dir), Some(cmd));
        clear_ui_command(&dir);
        assert!(read_ui_command(&dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cleanup_never_deletes_logs_or_reports() {
        let dir = temp_dir("cleanup");
        let temp = dir.join("temp-script.cmd");
        let payload = dir.join("payload");
        let logs = dir.join("logs").join("deploy-1.log");
        let report = dir.join("final-report.txt");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::create_dir_all(logs.parent().unwrap()).unwrap();
        std::fs::write(&temp, b"x").unwrap();
        std::fs::write(payload.join("a.bin"), b"x").unwrap();
        std::fs::write(&logs, b"log").unwrap();
        std::fs::write(&report, b"report").unwrap();
        let (removed, skipped) = cleanup_residue_paths(&[
            temp.clone(),
            payload.clone(),
            logs.clone(),
            report.clone(),
        ]);
        assert_eq!(removed.len(), 2);
        assert!(logs.is_file() && report.is_file(), "日志与报告必须永久保留");
        assert_eq!(skipped.len(), 2);
        assert!(!temp.exists() && !payload.exists());
        // 幂等：再次清理不报错
        let (removed2, _) = cleanup_residue_paths(&[temp, payload]);
        assert!(removed2.is_empty());
        let app = dir.join("app");
        let user_logs = dir.join("user/Palingenesis/logs");
        let purge = vec![app.clone(), dir.join("store/Palingenesis")];
        let script = self_delete_script(&purge, user_logs.parent(), 4321);
        assert!(script.contains("PostBootWorker"));
        // ProgramData/目标盘/存储盘 Palingenesis（含 logs/RegBackup/运行库等）整目录删除。
        for p in &purge {
            let clean = p.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
            assert!(script.contains(&format!("if exist \"{clean}\" rd /s /q \"{clean}\" >nul 2>&1")));
        }
        // 用户软件日志目录只清残留，logs 子目录必须保留（日志整合回写成果）。
        let user_pal = user_logs.parent().unwrap().to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        assert!(script.contains("if /I not \"%%~nxD\"==\"logs\""));
        assert!(!script.contains(&format!("rd /s /q \"{user_pal}\"")));
        assert!(script.contains("store/Palingenesis"));
        assert!(!script.contains("keep protected"));
        // 等待 worker PID 退出、由删除助手重启、失败时记录 RunOnce 重试、清理临时脚本自身。
        assert!(script.contains("set \"WPID=4321\""));
        assert!(script.contains("tasklist /FI \"PID eq %WPID%\""));
        assert!(script.contains("taskkill /F /IM postboot.exe"));
        assert!(script.contains("goto wait_worker"));
        assert!(script.contains("shutdown /r /t 0 /f"));
        assert!(script.contains("PalingenesisSelfDeleteRetry"));
        assert!(script.contains("del /f /q \"%SELF%\""));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn f2_marker_writes_exit_code_and_state_keeps_f2_pending() {
        let body = f2_marker_body("call f2.cmd");
        assert!(body.contains(">> \"%SystemDrive%\\Palingenesis-hook.log\" 2>&1"));
        assert!(body.contains("echo [PalingenesisExitCode=%errorlevel%] >> \"%SystemDrive%\\Palingenesis-hook.log\""));
        assert_eq!(parse_exit_code_marker("x\n[PalingenesisExitCode=7]\n"), Some(7));
        assert_eq!(parse_exit_code_marker("[PalingenesisExitCode=0]"), Some(0));
        assert_eq!(parse_exit_code_marker("no marker"), None);
        let opts = InstallOptions {
            hook_setup: Some(crate::options::HookCmd {
                cmd: "f2.cmd".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let st = PostbootState::new(PostbootPlan::from_task(&task_with(opts)));
        assert_eq!(st.task_status(TaskKind::HookF2), Some(TaskStatus::Pending));
        assert!(!st.f2_done_before_desktop);
    }

    #[test]
    fn final_report_records_attempt_tasks_and_log_paths() {
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(InstallOptions::default())));
        st.log_verified = true;
        st.log_files.push(ArchivedFile {
            target: "C:\\ProgramData\\Palingenesis\\logs\\deploy-1\\deploy-1.log".into(),
            bytes: 10,
            sha256: "abc".into(),
        });
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "已校验", None);
        let text = final_report_text(&st, "2026-12-25 12:00:00");
        assert!(text.contains("attempt 1"));
        assert!(text.contains("日志回写: 完成并校验"));
        assert!(text.contains("log_archive 完成 已校验"));
        assert!(text.contains("deploy-1.log"));
        let dir = temp_dir("report");
        let out = write_final_report(&[dir.join("C/final-report.txt"), dir.join("pd/final-report.txt")], &text).unwrap();
        assert_eq!(out.len(), 2);
        assert!(dir.join("C/final-report.txt").is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bento_toast_model_matches_fullflow_states() {
        // A1：零高级选项启动，当前任务 = 日志整合与回写，列表为「接下来 4 项等待」。
        let mut st = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions::default(),
        )));
        let m = st.toast_model(0);
        assert_eq!(m.stat_left_label, "收尾进度");
        assert_eq!(m.stat_left_value, "0");
        assert_eq!(m.stat_left_unit.as_deref(), Some("/ 5"));
        assert_eq!(m.stat_left_sub, "日志校验通过前不清理、不自毁");
        assert_eq!(m.stat_right_label, "预计剩余");
        assert_eq!(m.stat_right_value, "20");
        assert_eq!(m.stat_right_unit.as_deref(), Some("秒"));
        assert_eq!(m.stat_right_sub, "强制收尾 · 不阻塞使用");
        assert_eq!(m.list_title, "接下来");
        assert_eq!(m.list_count, "4 项等待");
        assert_eq!(m.live_index, Some(0));
        assert_eq!(m.rows[0].state, "run");

        // A2：日志已完成，当前任务 = 清理任务残留。
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        let m = st.toast_model(0);
        assert_eq!(m.stat_left_value, "1");
        assert_eq!(m.stat_left_sub, "日志已校验 · 开始清理残留");
        assert_eq!(m.stat_right_value, "16");
        assert_eq!(m.stat_right_sub, "只清理本工具创建的残留");
        assert_eq!(m.list_title, "其他任务");
        assert_eq!(m.list_count, "4 项");
        assert_eq!(m.live_index, Some(1));
        assert_eq!(m.rows[1].name, "清理任务残留");
        assert_eq!(m.rows[1].state, "run");
        assert_eq!(m.rows[0].detail.as_deref(), Some("已分类 + 哈希校验"));

        // B1 / B2：完成态，live = 60 秒重启倒计时；取消后 only 立即重启。
        st.set_task(TaskKind::CleanupResidue, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
        st.final_report_written = true;
        st.begin_countdown();
        let m = st.toast_model(38);
        assert_eq!(m.tone, ToastTone::Ok);
        assert_eq!(m.stat_left_label, "收尾进度");
        assert_eq!(m.stat_left_value, "3");
        assert_eq!(m.stat_left_unit.as_deref(), Some("/ 5"));
        assert_eq!(m.stat_left_sub, "完成 3 · 待重启 1 · 自销毁 1");
        assert_eq!(m.stat_right_label, "耗时");
        assert_eq!(m.stat_right_value, "38");
        assert_eq!(m.stat_right_sub, "日志哈希校验通过 · 可以重启");
        assert_eq!(m.list_title, "任务明细");
        assert_eq!(m.list_count, "共 5 项");
        assert_eq!(m.rows[m.live_index.unwrap()].name, "180 秒重启倒计时");
        let secs = m.countdown_secs.expect("完成态应带倒计时秒数");
        assert!((175..=180).contains(&secs), "重启倒计时应为 180 秒，实际 {secs}");
        assert!(m.can_restart_now && m.can_later);
        st.cancel_countdown();
        let m = st.toast_model(38);
        assert_eq!(m.stat_right_sub, "自动重启已取消 · 可手动重启");
        assert!(m.can_restart_now && !m.can_later);
        let live = &m.rows[m.live_index.unwrap()];
        assert_eq!(live.state_text, "已取消");
        assert_eq!(
            live.detail.as_deref(),
            Some("已取消自动重启，等待手动操作")
        );

        // C1：日志回写失败硬拦截。
        let mut fail = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions::default(),
        )));
        fail.mark_log_failure("拒绝访问");
        let m = fail.toast_model(10);
        assert_eq!(m.stat_left_label, "执行摘要");
        assert!(m.stat_left_small);
        assert!(m.stat_left_value.ends_with("完成 · 1 失败 · 3 跳过"));
        assert_eq!(m.stat_left_sub, "保留原始日志在 C / 存储分区原位");
        assert_eq!(m.stat_right_label, "结果");
        assert_eq!(m.stat_right_value, "收尾未完成");
        assert_eq!(m.stat_right_sub, "保留现场 · 可手动重试");
        assert_eq!(m.list_title, "失败现场");
        assert_eq!(m.list_count, "共 7 项");
        assert_eq!(m.live_index, Some(0));
        assert!(m.can_retry_logs && !m.can_restart_now);

        // C2：权限不足安全跳过。
        let mut perm = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions {
                unattended: true,
                clear_other_disks: true,
                g9_disk_ids: vec!["id".into()],
                ..Default::default()
            },
        )));
        perm.log_verified = true;
        perm.final_report_written = true;
        perm.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        perm.set_task(TaskKind::AutoLogonClean, TaskStatus::Done, "完成", None);
        perm.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
        perm.mark_permission_skipped("任务注册被策略阻止");
        let m = perm.toast_model(10);
        assert_eq!(m.tone, ToastTone::Warn);
        assert_eq!(m.stat_left_label, "执行摘要");
        assert_eq!(m.stat_left_sub, "非特权部分已完成 · 未清理现场");
        assert_eq!(m.stat_right_label, "建议");
        assert_eq!(m.stat_right_value, "管理员重试");
        assert_eq!(m.stat_right_sub, "可手动提权后继续收尾");
        assert_eq!(m.list_title, "任务明细");
        assert_eq!(m.live_index, Some(0));
        assert_eq!(
            m.rows[0].detail.as_deref(),
            Some("当前权限不足以执行特权收尾项")
        );
        assert!(m.can_retry_admin && m.can_later && m.can_restart_now);

        // D2：G9 运行态。
        let mut g9 = PostbootState::new(PostbootPlan::from_task(&task_with(
            InstallOptions {
                clear_other_disks: true,
                g9_disk_ids: vec!["id".into()],
                ..Default::default()
            },
        )));
        g9.log_verified = true;
        g9.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        g9.set_task(TaskKind::G9ClearDisks, TaskStatus::Running, "", None);
        let m = g9.toast_model(4);
        assert_eq!(m.title, "系统优化进行中 · G9");
        assert_eq!(m.stat_left_value, "1");
        assert_eq!(m.stat_left_unit.as_deref(), Some("/ 6"));
        assert_eq!(m.stat_left_sub, "日志已校验 · 开始清盘");
        assert_eq!(m.stat_right_value, "20");
        assert_eq!(m.stat_right_sub, "只清已确认磁盘标识");
        assert_eq!(m.list_title, "其他任务");
        assert_eq!(m.list_count, "5 项");
        let live = &m.rows[m.live_index.unwrap()];
        assert_eq!(live.name, "G9 清空其他硬盘");
        assert_eq!(live.state, "run");
    }
}
