//! 应用状态的顶层数据模型与纯工具（由 state.rs 拆出，P3 结构整理）。
//! 行为仍由 state.rs 的 impl AppState 等提供。

use super::*;

/// 第 3 步 PE 获取：阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PeGetPhase {
    #[default]
    Idle,
    Checking,
    PreflightFail,
    Downloading,
    Verifying,
    Ready,
    Choose,
    Fail,
    LocalBad,
    LocalChecking,
}

/// 第 3 步 PE 获取：失败分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PeGetErr {
    #[default]
    None,
    Preflight,
    Server,
    Interrupted,
    Verify,
    Write,
    Tool,
    LocalBad,
}

/// 第 3 步 PE 获取：就绪 PE 的来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PeSource {
    #[default]
    None,
    Server,
    Folder,
    Local,
}

/// 第 3 步 PE 获取状态（CONTRACT §2.2）。
#[derive(Clone, Default)]
pub struct PeGetState {
    pub phase: PeGetPhase,
    pub err_kind: PeGetErr,
    pub error: String,
    pub reason: String,
    pub chosen: Option<palingenesis_core::peboot::PeCandidate>,
    pub source: PeSource,
    pub scan: Vec<palingenesis_core::peboot::PeCandidate>,
    pub scan_rejected: Vec<String>,
    pub choices: Vec<palingenesis_core::peboot::PeCandidate>,
    pub choice_sel: Option<usize>,
    pub scan_pending: bool,
    pub pct: f32,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub eta: String,
    #[allow(dead_code)]
    pub bad_path: String,
    pub logs: Vec<String>,
    pub auto_at: Option<std::time::Instant>,
}

pub fn dd_options(k: u8) -> Vec<String> {
    match k {
        // 当前没有英文界面资源；不展示一个选了也不会生效的假选项。
        DD_SET_LANG => vec!["简体中文".into()],
        DD_SET_LOG => vec!["标准".into(), "详细（调试）".into(), "仅错误".into()],
        DD_FS => vec!["exFAT".into(), "NTFS".into()],
        DD_SET_UPDATE => vec!["正式版".into(), "测试版（Preview）".into()],
        DD_SET_THEME => vec!["跟随系统".into(), "浅色".into(), "深色".into()],
        DD_SET_UPDATE_SOURCE => vec!["GitHub".into(), "Gitee".into()],
        _ => vec![],
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Next,
    Back,
    GotoStep(usize),
    StartDeploy,
    /// 撤销已注册的 PE 引导项并清掉负载（第 4 步「撤销」）
    CancelPeSetup,
    /// PE 内部署进行中：请求在阶段边界取消（保留兼容；新规则部署锁定不提供取消入口）。
    #[allow(dead_code)]
    CancelPeTask,
    /// 第 2 步后 60 秒最后确认：取消高级选项（只跳过第 3 步与系统端登记任务，仍重建引导）
    PeAdvCancel,
    /// 第 2 步后 60 秒最后确认：立即执行高级选项
    PeAdvConfirm,
    /// 准备失败后重试（第 4 步「重新准备」）
    RetryPeSetup,
    RestartNow,
    /// PE 部署页：用记事本打开本次部署的完整日志
    #[allow(dead_code)]
    OpenPeLog,
    /// PE 部署页：展开 / 收起卡内实时日志（默认收起）
    PeLogToggle,
    /// 部署完成且取消自动重启后：关闭窗口（平台层 PostMessageW(WM_CLOSE)）
    CloseWindow,
    /// PE 部署失败页：重新部署（保留动作兼容；失败页当前只提供查看日志与直接重启系统）
    #[allow(dead_code)]
    RetryPeDeploy,
    /// PE 部署页：展开 / 收起第 3 张卡高级选项进度面板（与日志互斥）
    PeAdvToggle,
    /// 第 3 步：重新检查环境
    PeGetRecheck,
    /// 第 3 步：重试 / 重新下载
    PeGetRetry,
    /// 第 3 步：选择本地 PE 镜像（平台层弹对话框）
    PeGetPickLocal,
    /// 第 3 步：去制作启动盘
    PeGetToUsb,
    /// 第 3 步：失败页下卡 → 进选择页
    PeGetChoose,
    /// 第 3 步：选择页点选第 i 项
    PeGetChoicePick(usize),
    /// 第 3 步：使用所选 PE
    PeGetUseChoice,
    /// 第 3 步：选择页取消 → 回失败页
    PeGetCancelChoose,
    StartBackup,
    CancelBackup,
    /// 备份完成后回到待开始态（可改目标再备份）
    BkReset,
    /// 备份完成后打开目标文件夹（平台层 ShellExecute）
    OpenBackupDir,
    GoPage(usize),
    /// 第 1 步没有镜像时的导流：去「镜像下载」页挑版本（返回安装页时重扫并选中新文件）
    GoDownload,
    /// 第 1 步：停止增量扫描（已扫到的条目保留）
    CancelScan,
    /// 第 1 步：清空结果重新扫描
    RescanImages,
    /// 硬件页：重新执行只读硬件探测
    HwRescan,
    /// 硬件页（PE）：打开磁盘上已安装系统的切换弹层
    HwSysOpen,
    /// 切换弹层：草拟选中第 i 套系统
    HwSysDraft(usize),
    /// 切换弹层：取消 / 点遮罩关闭
    HwSysCancel,
    /// 切换弹层：确认查看草拟选中的系统
    HwSysConfirm,
    /// 镜像行：在资源管理器中选中该文件（文件不在则打开父目录）
    OpenImageDir(usize),
    OpenUrl(u8),
    CheckUpdate,
    /// 更新检查弹窗：关闭
    UpdateDialogClose,
    /// 更新检查弹窗：打开 GitHub Release / Releases 页面（平台层 ShellExecute）
    UpdateDialogOpen,
    /// 更新检查弹窗：下载并校验更新包。
    UpdateDialogDownload,
    /// 下载校验通过后：打开自绘的安装确认框。
    UpdateDialogInstall,
    /// 更新确认框：取消，返回已下载更新的结果弹窗。
    UpdateDialogConfirmCancel,
    /// 更新确认框：确认安装，平台层解压并启动更新助手。
    UpdateDialogConfirmInstall,
    /// 下载更新包中：取消下载。
    UpdateDialogCancelDownload,
    /// 把设置页各项恢复为默认值（不动下载队列与已下好的文件）。
    ResetSettings,
    ConfirmMove,
    CancelMovePick,
    // TODO: 移动失败态（U 盘拔出 @74%）的「换目标重试」按钮尚未接线，见 HANDOFF §13。
    #[allow(dead_code)]
    RetryMove,
    Browse,
    /// 设置页：调整下载连接数（+1 / -1）
    DlConnStep(i32),
    /// 镜像下载：开始下载（可多个同时下）
    DlQueue(usize),
    /// 下载列表弹层：展开 / 收起
    DlQueueToggle,
    /// 下载列表：取消这一条（停止并删半成品）
    DlQueueRemove(usize),
    /// 队列弹层：立即开始 / 继续这一条
    DlQueueResume(usize),
    /// 列表 / 版本行：暂停或继续某一条（按索引）
    DlQueuePause(usize),
    /// 下载列表：清空已完成 / 失败记录
    DlQueueClear,
    /// 已完成的行：直接进入安装向导
    DlInstallAt(usize, usize),
    /// PE 已完成的行：去 PE 写入页并预选该文件
    DlPeWrite(usize, usize),
    /// 已完成的行：用系统默认程序打开镜像（ISO 会挂载）
    DlOpenFile(usize, usize),
    /// 已完成的行：在资源管理器中定位文件
    DlOpenDir(usize, usize),
    /// 镜像下载：选保存文件夹（IFileOpenDialog + FOS_PICKFOLDERS）
    PickSaveDir,
    /// 设置页：选镜像扫描目录（IFileOpenDialog + FOS_PICKFOLDERS）
    PickScanDir,
    /// 设置页：选注册表备份目录（IFileOpenDialog + FOS_PICKFOLDERS）
    PickRegBackupDir,
    /// 系统备份：选备份文件夹（同一个系统文件夹选择器）
    PickBackupDir,
    /// 系统备份失败态：换一个位置并**立即重试**
    RetryBackupDir,
    // ---- 开始页（PE 制作流程）----
    /// 开始下载 PE（真实 aria2 进度：写进 `st_dl_live`，见 `st_dl_begin`）
    StDownload,
    /// 暂停 / 继续下载
    StPauseDl,
    /// 取消下载（回到未开始）
    StCancelDl,
    /// 下载中断后继续
    StRetryDl,
    /// 展开 / 收起版本列表
    StVerToggle,
    /// 选择本地 PE 镜像（ISO / IMG，任意位置；平台层弹文件对话框）
    StPickIso,
    /// 选一个版本
    StVerPick(usize),
    /// 用这个版本（收起列表）
    StVerUse,
    /// 第 1 步完成 → 进入第 2 步
    StNext,
    /// 危险确认勾选
    StToggleOk,
    /// 系统安装 · 第 1 步「选项」：格式化目标分区
    ToggleOptFormat,
    /// 系统安装 · 第 1 步「选项」：添加引导
    ToggleOptAddBoot,
    /// 打开高级选项页
    OpenAdvanced,
    /// 关闭高级选项页（保存并返回；有改动时先弹出确认）
    AdvClose,
    /// 高级选项确认弹窗：「确认保存」并返回
    AdvConfirmSave,
    /// 高级选项确认弹窗：「返回修改」关闭弹窗
    AdvConfirmBack,
    /// 取消高级选项页改动并返回
    AdvCancel,
    /// 切换高级选项分类
    AdvCat(usize),
    /// 重新扫描 / 校验随包驱动与用户驱动目录
    AdvDriverRescan,
    /// 打开 F5 当前驱动目录
    AdvDriverOpenDir,
    /// 选择其他 F5 驱动目录
    AdvDriverPickDir,
    /// 恢复 F5 默认驱动目录
    AdvDriverDefault,
    /// 高级选项开关（key 见 ADV_T_*）
    AdvToggle(u8),
    /// 高级选项文本焦点（0=计算机名 1=用户名 2=密码 3/4/5=钩子参数）
    AdvField(u8),
    /// 选择 .reg 文件（可多选）
    AdvPickReg,
    /// 移除 .reg 文件
    AdvRemoveReg(usize),
    /// 选择钩子命令文件（1/2/3 = F1/F2/F3）
    AdvPickHook(u8),
    /// 清除钩子命令
    AdvClearHook(u8),
    /// 恢复高级选项推荐值
    AdvResetOptions,
    /// 完成页：取消 PE 侧的 60 秒自动重启倒计时
    CancelPeRestart,
    /// 桌面第 4 步：取消准备好后的 60 秒自动重启（仍保留 PE 引导）
    CancelPrepRestart,
    /// 开始写入
    StStartWrite,
    /// 取消写入
    #[allow(dead_code)]
    StCancelWrite,
    /// 写入进行中：请求取消当前 U 盘写入。
    StCancelWriteRun,
    /// 还原空间进行中：请求取消当前还原。
    StCancelRestoreRun,
    /// PE 写入：选一块目标 U 盘
    StPickDisk(usize),
    /// PE 写入：选数据分区文件系统（0=NTFS / 1=exFAT）
    StPickFs(u8),
    /// PE 写入：重新扫描 U 盘
    StRescan,
    /// 需要管理员权限：以管理员身份重启
    StElevate,
    /// 写入中断后重试
    StRetryWrite,
    /// 第 2 步完成 → 第 3 步
    StToReboot,
    /// 回到第 1 步，但保留已下载的镜像（只清写入状态）
    StReset,
    /// 退出整个制作流程，回首页（镜像仍保留，可下次继续）
    StExit,
    /// 清空镜像、从头下载（"重新下载"/"重新开始"）
    StRedownload,
    /// 还原空间：打开确认屏（把启动盘恢复成普通空盘）
    StRestoreOpen,
    /// 还原空间：危险确认勾选
    StRestoreToggleOk,
    /// 还原空间：选文件系统（0=NTFS / 1=exFAT）
    StRestorePickFs(u8),
    /// 还原空间：开始还原（清盘 + 格式化）
    StRestoreStart,
    /// 还原空间：返回 / 完成（回首页）
    StRestoreClose,
    PtEnter,
    PtBack,
    PtSelect(PtKey),
    PtRefresh,
    PtOpen(PtOpKind, PtKey),
    PtUnletterOpen,
    PtCloseModal,
    PtModalBack,
    PtConfirm,
    PtRun,
    PtChoice(palingenesis_core::partition::InitStyle),
    PtDdOpen(PtDd),
    PtDdPick(PtDd, usize),
    PtFocus(PtTextField),
    PtToggle(PtCheck),
    PtBannerClose,
    PtBannerLog,
    // ---- 工具箱 · BitLocker 解锁 ----
    BlEnter,
    BlBack,
    BlSelectDisk(u32),
    BlRefresh,
    BlDirectUnlock(u32),
    BlRetryUnlock(u32),
    BlDismissError,
    BlOpenCred(u32),
    BlCloseModal,
    BlCredTab(u8),
    BlTogglePwdShow,
    BlPickBek,
    BlSubmitCred,
    BlRetryDetect(u32),
}

impl Action {
    /// 需要平台层执行（窗口 / 对话框 / 外壳）的动作；状态机本身只返回 false。
    pub fn is_platform(self) -> bool {
        matches!(
            self,
            Action::RestartNow
                | Action::OpenPeLog
                | Action::OpenUrl(_)
                | Action::CheckUpdate
                | Action::UpdateDialogOpen
                | Action::UpdateDialogDownload
                | Action::UpdateDialogConfirmInstall
                | Action::UpdateDialogCancelDownload
                | Action::Browse
                | Action::PickSaveDir
                | Action::PickScanDir
                | Action::PickRegBackupDir
                | Action::PickBackupDir
                | Action::RetryBackupDir
                | Action::OpenBackupDir
                | Action::OpenImageDir(_)
                | Action::DlOpenFile(_, _)
                | Action::DlOpenDir(_, _)
                | Action::CancelPeRestart
                | Action::StPickIso
                | Action::AdvDriverOpenDir
                | Action::AdvDriverPickDir
                | Action::AdvPickReg
                | Action::AdvPickHook(_)
                | Action::PeGetPickLocal
                | Action::BlPickBek
        )
    }
}

pub const ADV_T_C15: u8 = 1;
pub const ADV_T_E5: u8 = 2;
pub const ADV_T_E9: u8 = 3;
pub const ADV_T_E10: u8 = 4;
pub const ADV_T_E11: u8 = 5;
pub const ADV_T_G9: u8 = 6;
pub const ADV_T_G9OK: u8 = 7;
pub const ADV_T_F1_HIDDEN: u8 = 8;
pub const ADV_T_F1_WAIT: u8 = 9;
pub const ADV_T_F1_ABORT: u8 = 10;
pub const ADV_T_FORCE_NVME: u8 = 11;
pub const ADV_T_FORCE_USB3: u8 = 12;
pub const ADV_T_FORCE_STORAGE: u8 = 13;
pub const ADV_T_UNATTENDED: u8 = 14;
pub const ADV_T_PE_RESCUE: u8 = 15;
pub const ADV_T_FULL_WIPE: u8 = 17;
pub const ADV_T_FULL_WIPE_OK: u8 = 18;

pub const ADV_F_A1: u8 = 0;
pub const ADV_F_A2USER: u8 = 1;
pub const ADV_F_A2PASS: u8 = 2;
pub const ADV_F_F1ARGS: u8 = 3;
pub const ADV_F_F2ARGS: u8 = 4;
pub const ADV_F_F3ARGS: u8 = 5;

#[derive(Clone, Copy, Debug)]
pub enum ElemKind {
    Nav(usize),
    Act(Action),
    /// 弹层背景：只吞掉点击，不触发任何动作（防止点穿到后面的控件）
    Blank,
    ImgRow(usize),
    EdRow(usize),
    PartRow(usize),
    /// 镜像下载：左栏系统行
    DlSys(usize),
    /// 镜像下载：中栏版本行（选中 → 右栏详情）
    DlVer(usize),
    PeRow(usize),
    ConfirmChk,
    DdBtn(u8),
    DdItem(u8, usize),
    /// 步进器的一格：dir = -1 / +1，ctrl = 整个三联控件外框（焦点环画整块，不切分隔线）
    StepBtn(i32, RECT),
    MoveBtn,
    MoveItem(usize),
}

#[derive(Clone, Copy)]
pub struct Elem {
    pub kind: ElemKind,
    pub rc: RECT,
    pub enabled: bool,
    /// true = 内容区元素（本地坐标，命中需先落在视口内）。
    pub in_content: bool,
}

/// 内容区内的滚动容器（列表内滚）：可视矩形（本地坐标）+ 滚动量与上限。
/// 每帧由列表绘制时刷新；`active = false` 时滚轮回落给整页。
#[derive(Clone, Copy, Default)]
pub struct ScrollArea {
    pub rect: RECT,
    pub scroll: i32,
    pub max: i32,
    pub active: bool,
}

/// 硬件页分区条 / 明细行的悬停命中项（内容是本地坐标）。
/// `part` 把同一分区的条形段与表格行关联起来；两边共用一个悬停状态。
#[derive(Clone)]
pub struct HwHit {
    pub part: u64,
    pub rc: RECT,
}

/// 硬件页静默磁盘刷新结果：仅携带磁盘布局与卷数，不重建整份快照。
#[derive(Debug, Clone)]
pub enum HwAutoOut {
    Disks {
        gen: u32,
        disks: Vec<palingenesis_core::hw::DiskInfo>,
        unidentified: usize,
        volume_count: usize,
    },
    /// PE 下磁盘布局与已装系统相关，回退全量 `probe()` 后整体合并关键字段。
    Full {
        gen: u32,
        snapshot: Box<palingenesis_core::hw::Snapshot>,
    },
}

impl HwAutoOut {
    pub fn gen(&self) -> u32 {
        match self {
            HwAutoOut::Disks { gen, .. } | HwAutoOut::Full { gen, .. } => *gen,
        }
    }
}

/// 可拖拽滚动条的归属。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SbarKind {
    Page,
    Queue,
    ImgList,
    EdList,
    PeList,
    Log,
}

/// 滚动条几何（屏幕坐标，paint 时写入；鼠标拖动用）。
#[derive(Clone, Copy)]
pub struct SbarGeom {
    pub track: RECT,
    pub thumb: RECT,
    pub max: i32,
}

#[derive(Clone)]
pub struct Prog {
    pub pct: f32,
    pub done: bool,
}

/// 系统备份的阶段。0 = 待开始（没有 `Backup`），其余为 `Backup.ph`。
pub const BK_RUN: u8 = 1;
pub const BK_VERIFY: u8 = 2;
pub const BK_DONE: u8 = 3;
pub const BK_FAIL: u8 = 4;
/// 剩余空间低于这个值就判定「空间不足」，禁止开始。
pub const BK_MIN_FREE_GB: u32 = 20;

/// 一次进行中的备份（进度 / 校验 / 失败都在这一个结构里）。
pub struct Backup {
    pub ph: u8,
    /// 当前阶段内部百分比（RUN 写入 / VERIFY 校验）；DONE 恒 100。
    pub pct: f32,
    /// 开始时确定的输出文件名（`backup-C-yyyymmdd-HHMM.wim`）。
    pub file: String,
    /// 预计 / 完成后实际的输出大小（GB）。
    pub size_gb: u32,
    pub started: std::time::Instant,
    /// 当前阶段（写入 / 校验）开始的时刻：算实时读速和剩余时间用。
    pub stage_t0: std::time::Instant,
    /// 失败原因（`ph == BK_FAIL` 时有值）。
    pub err: String,
    /// 当前阶段已处理的字节（捕获阶段 = 源数据，校验阶段 = 已读 WIM）。
    pub written_bytes: u64,
    /// 当前阶段总量（捕获阶段 = 源数据总量，校验阶段 = WIM 大小）。
    pub total_bytes: u64,
    /// 完成后的 WIM 实际字节数。
    pub size_bytes: u64,
    /// 完成后的 SHA-256（小写十六进制）。
    pub sha256: String,
}

impl Backup {
    pub fn busy(&self) -> bool {
        matches!(self.ph, BK_RUN | BK_VERIFY)
    }
}

/// 真实备份的后台任务句柄（UI 线程只读字段，不直接跑 wimlib）。
pub struct BkJob {
    pub live: std::sync::Arc<std::sync::Mutex<palingenesis_core::backup::BkProgress>>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub child: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>,
    /// 备份工作线程句柄：关窗前要 join，确认它已停止（不再写 .part）。
    pub worker: Option<std::thread::JoinHandle<()>>,
}

/// 上一次成功备份的结果（落盘于 downloads.json，重启后仍保留）。
pub struct BkLast {
    pub size_gb: u32,
    /// `12-05 14:30`
    pub stamp: String,
}

impl BkLast {
    /// 按当前本地时间记录一次成功备份。
    pub(crate) fn now(size_gb: u32) -> Self {
        let (_, mo, d, h, mi) = palingenesis_core::now_local();
        Self {
            size_gb,
            stamp: format!("{mo:02}-{d:02} {h:02}:{mi:02}"),
        }
    }
}

/// 真实下载的实时状态（工作线程写、UI 线程读；timer 2 只负责重绘）。
#[derive(Clone, Default)]
pub struct DlLive {
    pub pct: f32,
    pub speed: u64,
    pub eta: Option<String>,
    pub bytes: u64,
    pub total: u64,
    pub done: bool,
    /// 正在算 SHA-256（下载完成后的大文件校验，6 GB 约 20–30 秒）
    pub checking: bool,
    /// SHA-256 结果：None = 没有官方哈希 / 未校验；Some(true/false) = 与官方哈希一致/不一致
    pub verified: Option<bool>,
    /// 结束原因：`None` = 成功或进行中；`Some("已取消")` = 暂停/取消；其它 = 失败
    pub err: Option<String>,
}

/// 开始页：PE 文件夹里扫到的本地镜像（用于自动识别 / 选择）。
#[derive(Clone, PartialEq)]
pub struct PeFile {
    pub file: String,
    /// 显示名（文件去扩展名）
    pub stem: String,
    pub path: String,
    pub mb: f32,
    pub size_text: String,
}

/// 制作启动盘页的一个可选 PE（目录内置版本 + PE 文件夹里的本地文件）。
#[derive(Clone, Default)]
pub struct PeEntry {
    pub name: String,
    pub file: String,
    pub size: String,
    pub mb: f32,
    pub desc: String,
    pub meta: String,
    pub rec: bool,
    pub url: String,
    pub sha256: String,
    /// 是否是 PE 文件夹里扫到的本地文件（不是目录内置版本）
    pub local: bool,
    /// 是否是用户手动从任意位置选择的本地镜像
    pub custom: bool,
    /// 本地完整路径
    pub path: String,
}

/// 第 1 步镜像列表行（由 `AppState::img_rows()` 缓存；只在相关输入变化时重建）。
#[derive(Clone)]
pub struct ImgRowView {
    pub name: String,
    /// 展示用相对目录（如 `ISO\`）
    pub path: String,
    pub size: String,
    pub editions: usize,
    pub broken: Option<String>,
    /// true = 「浏览…」手动选的（不是 ISO\ 自动识别）
    pub manual: bool,
    /// SHA-256：Some(true)=已校验，Some(false)=不匹配，None=没有官方哈希
    pub hash: Option<bool>,
    /// 从 WIM 元数据推出来的版本，如 `Win11 25H2 (26200)`
    pub os_label: Option<String>,
    /// Win11 镜像 + Legacy 固件 → 行上提示「需要 UEFI」
    pub need_uefi: bool,
    /// 该视图对应 app.images 里的真实下标（去重后视图下标会 ≠ 数据下标）
    pub src_index: usize,
    /// 文件字节数（去重键之一）
    pub bytes: u64,
    /// 被折叠掉的同文件数量（同名 + 同大小）
    pub dup: usize,
}

/// PE 部署进度的轻量视图：不含日志 Vec，供绘制/footer 每帧读取。
#[derive(Clone, Default)]
pub struct DeployView {
    pub ready: bool,
    pub failed: bool,
    pub revoked: bool,
    pub row_states: [u8; 3],
    pub storage: String,
    pub guid: String,
    pub verify: String,
    pub target: String,
    pub err: String,
    pub log_count: usize,
}

#[derive(Clone, Default)]
pub struct PeProgView {
    pub phase: u8,
    pub pct: f32,
    pub msg: String,
    pub err: Option<String>,
    pub done: bool,
    pub reboot_at: Option<std::time::Instant>,
    #[allow(dead_code)]
    pub image_name: String,
    #[allow(dead_code)]
    pub target: String,
    #[allow(dead_code)]
    pub store: String,
    pub edition_name: String,
    pub release_label: String,
    pub target_disk: u32,
    pub target_vol: String,
    pub adv_items: Vec<palingenesis_core::options::AdvItem>,
    pub adv_state: palingenesis_core::deploy::AdvFlowState,
    pub adv_confirm_at: Option<std::time::Instant>,
    #[allow(dead_code)]
    pub rescue_effective: bool,
    #[allow(dead_code)]
    pub postboot_wait: Vec<String>,
}

impl PeProgView {
    pub fn failed(&self) -> bool {
        self.err.is_some()
    }
    pub fn reboot_secs_left(&self) -> Option<u32> {
        self.reboot_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            d.as_secs() as u32 + u32::from(d.subsec_millis() > 0)
        })
    }
    pub fn adv_confirm_secs_left(&self) -> Option<u32> {
        if self.adv_state != palingenesis_core::deploy::AdvFlowState::Confirm {
            return None;
        }
        self.adv_confirm_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            d.as_secs() as u32 + u32::from(d.subsec_millis() > 0)
        })
    }
}

/// 待启动的一次下载（paint 里取出后 spawn 工作线程）。
#[derive(Clone)]
pub struct DlReq {
    pub url: String,
    pub dir: String,
    pub name: String,
    /// 官方 SHA-256（空 = 没有官方哈希，跳过校验）
    pub sha256: String,
    /// 连接数（设置项，1–16）
    pub conn: u32,
}

/// 下载列表里的一条（像浏览器的下载记录；多个任务可以同时在跑）。
#[derive(Clone)]
pub struct DlTask {
    pub sys: usize,
    pub pick: usize,
    /// 实际落盘目录（开始时确定；之后改默认目录不影响已有任务）
    pub dir: String,
    /// 用户暂停（断点保留）
    pub paused: bool,
    /// 已下载完成，留在列表里当记录
    pub done: bool,
    /// 下载失败，留在列表里等「重试」
    pub failed: bool,
    /// 已完成的镜像被外部删除（运行时核对，重启后也会重新标记）
    pub missing: bool,
    pub pct: f32,
    /// 已下载字节数（暂停 / 失败时显示）
    pub bytes: u64,
    /// 失败原因（运行时）
    pub err: Option<String>,
    /// SHA-256 校验结果（落盘：重启后仍能显示「已校验 / 不匹配」）
    pub verified: Option<bool>,
    // ── 运行时状态（不落盘）──
    /// 正在校验 SHA-256（下载已完成、`done` 还没置位）
    pub checking: bool,
    pub live: Option<std::sync::Arc<std::sync::Mutex<DlLive>>>,
    pub cancel: Option<palingenesis_core::dl::Cancel>,
    pub pid: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
    /// 待派发的一次启动（paint 里取出后 spawn 工作线程）
    pub req: Option<DlReq>,
    /// 工作线程是否仍在跑（spawn 前置 true，线程退出前清 false；用于关窗 / 重下前等待）。
    pub worker: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

/// 已取消、等待 aria2 退场后再删半成品的一条（避免删到同名的新任务）。
#[derive(Clone)]
pub struct DlRetire {
    pub dir: String,
    pub name: String,
    pub pid: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// 整个下载 worker（含下载后的 SHA-256 校验）是否已退出；pid==0 只代表 aria2 退场。
    pub worker: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

#[derive(Clone)]
pub struct MoveProg {
    pub to: usize,
    pub pct: f32,
}

/// 真实部署准备阶段的状态（background thread 写入，UI 只读）。
#[derive(Clone, Default)]
pub struct PeSetup {
    /// 0 检查 · 1 stage_a 注入 PE 镜像 · 2 写入负载与 task.json · 3 注册一次性引导 · 4 就绪 · 9 失败
    pub phase: u8,
    pub msg: String,
    pub log: Vec<String>,
    /// stage_a 注入 PE 镜像完成
    pub stage_a_done: bool,
    /// 负载与 task.json 写入完成
    pub payload_done: bool,
    /// 一次性引导注册完成
    pub boot_done: bool,
    /// 校验摘要："—" / "进行中" / "通过"
    pub verify: String,
    pub guid: String,
    /// ramdisk 选项对象标识（自建 GUID 时撤销要一并删）
    pub rd_guid: String,
    pub storage: String,
    /// PE 引导负载（pe.wim / boot.sdi）所在盘，如 "C:"；撤销时按它清理。
    pub boot_storage: String,
    /// 目标摘要，如 "磁盘 0 · C: · 格式化"
    pub target: String,
    pub err: Option<String>,
}

impl PeSetup {
    pub fn failed(&self) -> bool {
        self.phase == 9
    }
    pub fn ready(&self) -> bool {
        self.phase == 4
    }
    /// 存储分区根目录："D:\Palingenesis"；空则 "—"。
    pub fn storage_root(&self) -> String {
        match self.storage.chars().next() {
            Some(c) => format!("{c}:\\Palingenesis"),
            None => "—".to_string(),
        }
    }
    /// 追加一条累积日志（与末尾相同则跳过）。
    pub fn log_push(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        if self.log.last().map(|s| s.as_str()) == Some(line) {
            return;
        }
        self.log.push(line.to_string());
        // 只保留最近的 400 行（原始输出已进本机 / 存储分区日志并滚动）。
        const MAX: usize = 400;
        if self.log.len() > MAX {
            let cut = self.log.len() - MAX;
            self.log.drain(0..cut);
        }
    }
    /// 是否已包含某行（去重用）。
    pub(super) fn log_has(&self, line: &str) -> bool {
        self.log.iter().any(|s| s == line)
    }
}

/// 桌面侧准备任务：一份不可变的作业描述，交给后台线程执行。
pub(super) struct SetupJob {
    /// PE 源文件：.wim 直接注入；.iso（FirPE）由 stage_a 挂载提取其中的启动 WIM。
    pub(super) pe_src: String,
    pub(super) work: String,
    pub(super) exe: String,
    /// 镜像 / 驱动 / 任务的存储分区（保持原选择规则）。
    pub(super) store: char,
    /// PE 引导负载（pe.wim / boot.sdi）所在盘：当前 Windows 同盘，优先当前系统卷 C:。
    pub(super) boot_store: char,
    pub(super) uefi: bool,
    pub(super) target_disk: u32,
    pub(super) target_part: u32,
    pub(super) target_offset: u64,
    pub(super) target_size: u64,
    pub(super) target_vol: String,
    pub(super) target_label: String,
    pub(super) disk_sig: u32,
    pub(super) disk_model: String,
    pub(super) esp_part: Option<u32>,
    pub(super) image_rel: String,
    pub(super) image_parts: Vec<String>,
    pub(super) image_kind: String,
    pub(super) image_index: u32,
    pub(super) target_os_major: u32,
    pub(super) target_os_build: u32,
    pub(super) target_arch: String,
    pub(super) custom_driver_dir: String,
    pub(super) install: palingenesis_core::options::InstallOptions,
    pub(super) edition: String,
    /// 镜像不在存储分区时需要复制到存储分区的全部文件：(源绝对路径, 目标相对路径)。
    pub(super) image_copy_files: Vec<(String, String)>,
    /// 日志详细程度（0 标准 / 1 详细 / 2 仅错误），随任务带到 PE
    pub(super) log_level: u8,
    /// 第 1 步「选项」：格式化目标分区
    pub(super) format_partition: bool,
    /// 第 1 步「选项」：添加引导
    pub(super) add_boot: bool,
}

#[derive(Clone)]
pub(super) struct AdvSnapshot {
    pub(super) opt_driver_dir: Option<String>,
    pub(super) adv_unattended: bool,
    pub(super) adv_a1: String,
    pub(super) adv_a2_user: String,
    pub(super) adv_a2_pw: String,
    pub(super) adv_reg_files: Vec<String>,
    pub(super) adv_c15: bool,
    pub(super) adv_e5: bool,
    pub(super) adv_e9: bool,
    pub(super) adv_e10: bool,
    pub(super) adv_e10_conflict: bool,
    pub(super) adv_e11: bool,
    pub(super) adv_f1: palingenesis_core::options::HookCmd,
    pub(super) adv_f2: palingenesis_core::options::HookCmd,
    pub(super) adv_f3: palingenesis_core::options::HookCmd,
    pub(super) adv_g9: bool,
    pub(super) adv_g9_ok: bool,
    pub(super) adv_pe_rescue: bool,
    pub(super) adv_full_wipe: bool,
    pub(super) adv_full_wipe_ok: bool,
    pub(super) adv_force_nvme: bool,
    pub(super) adv_force_usb3: bool,
    pub(super) adv_force_storage: bool,
    pub(super) adv_force_nvme_touched: bool,
    pub(super) adv_force_usb3_touched: bool,
    pub(super) adv_force_storage_touched: bool,
}

pub struct AppState {
    pub ctx: Ctx,
    /// 仅 debug 的 QA / UI 模拟进程：只显示与倒计时，禁止真实写盘与真实重启。
    pub qa_sim: bool,
    pub page: usize,
    pub step: usize,
    pub img_sel: usize,
    pub broken_view: Option<usize>,
    /// 去过「镜像下载」页 → 回安装页要重扫镜像（下完的文件才会出现）
    pub img_rescan_on_install: bool,
    /// 重扫后要自动选中的镜像路径（刚下载完的那个文件）
    pub img_want_path: Option<String>,
    /// 当前选中镜像的稳定身份（路径）：重扫后按路径找回同一个镜像，不猜下标。
    pub img_sel_path: String,
    /// 当前选中 Windows 版本的稳定身份（EditionID / 名称）。
    pub edition_key: Option<String>,
    /// 第 1 步需要展示给用户的提示（原版本不存在已回退 / 刚下载的镜像没扫到）。
    pub img_notice: Option<String>,
    /// 增量扫描的取消令牌（"停止扫描" / 重扫时置位）
    pub img_scan_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// 扫描代号：每次重开都 +1，旧线程迟到的消息按代号丢弃
    pub img_scan_gen: u64,
    /// 上次扫描完成时 `ISO\` 的目录指纹（空目录变化检测的基线）
    pub img_sig: u64,
    /// 检测中的候选指纹 / 连续命中次数（连续两次一致 = 复制结束，才重扫）
    pub img_watch_sig: u64,
    pub img_watch_hits: u8,
    pub edition: usize,
    pub part_sel: usize,
    pub confirmed: bool,
    pub downloaded: bool,
    /// 第 1 步「选项」：格式化目标分区（默认开）
    pub opt_format_partition: bool,
    /// 第 1 步「选项」：添加引导（默认开）
    pub opt_add_boot: bool,
    /// 高级选项页是否打开
    pub adv_open: bool,
    /// 高级选项页当前分类
    pub adv_cat: usize,
    /// F5 用户自选驱动目录；None = 默认 `文档\Palingenesis\Drivers`
    pub opt_driver_dir: Option<String>,
    /// 高级选项页驱动状态快照（打开/重扫时刷新）
    pub driver_snapshot: Option<palingenesis_core::drivers::DriverSnapshot>,
    /// 高级选项文本输入焦点：0=计算机名 1=用户名 2=密码 3/4/5=钩子参数
    pub adv_text_focus: Option<u8>,
    /// 无人值守总开关；关闭时计算机名、用户名、密码与自动登录不生效。
    pub adv_unattended: bool,
    pub adv_a1: String,
    pub adv_a2_user: String,
    pub adv_a2_pw: String,
    pub adv_reg_files: Vec<String>,
    pub adv_c15: bool,
    pub adv_e5: bool,
    pub adv_e9: bool,
    pub adv_e10: bool,
    /// 曾勾选 BypassNRO 后被无人值守互斥覆盖：计划里保留“跳过 · 二选一”记录。
    pub adv_e10_conflict: bool,
    pub adv_e11: bool,
    pub adv_f1: palingenesis_core::options::HookCmd,
    pub adv_f2: palingenesis_core::options::HookCmd,
    pub adv_f3: palingenesis_core::options::HookCmd,
    pub adv_g9: bool,
    pub adv_g9_ok: bool,
    /// PE 修复箱（PE 内附加操作，bcdboot 后以最终校验为准）
    pub adv_pe_rescue: bool,
    /// 全盘清理软件护航（不可恢复，需显式确认）
    pub adv_full_wipe: bool,
    pub adv_full_wipe_ok: bool,
    pub adv_force_nvme: bool,
    pub adv_force_usb3: bool,
    pub adv_force_storage: bool,
    /// 用户是否手动改过驱动开关（未改过时跟随自动识别结果作为默认）
    pub adv_force_nvme_touched: bool,
    pub adv_force_usb3_touched: bool,
    pub adv_force_storage_touched: bool,
    /// 打开高级选项页时的快照，用于「取消」撤销本次改动
    pub(super) adv_initial: Option<AdvSnapshot>,
    /// 高级选项「保存并返回」确认弹窗是否打开
    pub adv_confirm: bool,
    /// 确认弹窗改动清单滚动偏移
    pub adv_confirm_scroll: i32,
    /// 确认弹窗改动清单最大滚动偏移（渲染时刷新）
    pub adv_confirm_max: i32,

    pub scroll: i32,
    pub content_h: i32,
    pub viewport: RECT,
    pub origin_x: i32,
    pub origin_y: i32,
    /// 硬件信息快照（None = 尚未探测 / 需重读）
    pub hw: Option<std::sync::Arc<palingenesis_core::hw::Snapshot>>,
    /// 探测线程是否在跑（防重复派发）
    pub hw_pending: bool,
    /// 新快照到达后的短扫描动效起点；None = 静止态。
    pub hw_anim_t0: Option<std::time::Instant>,
    /// 主卡轨道高亮弧的持续旋转起点；进入硬件页时重新起算，重扫不清零。
    pub hw_orbit_t0: Option<std::time::Instant>,
    /// 当前悬停的分区 id（由 WM_MOUSEMOVE 更新，硬件页重绘时读取）。
    pub hw_hover: Option<u64>,
    /// 本帧绘制的命中区（滚动坐标变化时重建）。
    pub hw_hits: Vec<HwHit>,
    /// 全量硬件探测代号：进入页面 / 重扫 / 设备变化后旧结果按代号丢弃。
    pub hw_gen: u64,
    /// 硬件页静默磁盘刷新结果槽（后台 `probe_disks_only` → 主线程轮询合并）。
    pub hw_auto_out: std::sync::Arc<std::sync::Mutex<Option<HwAutoOut>>>,
    pub hw_auto_gen_atomic: std::sync::Arc<std::sync::atomic::AtomicU32>,
    pub hw_auto_gen: u32,
    pub hw_auto_pending: bool,
    pub hw_auto_last: Option<std::time::Instant>,
    /// 当前已安装的 Win32 定时器位图（`sync_timers` 只对状态变化的 id 调用
    /// SetTimer / KillTimer；重复 SetTimer 会重置倒计时，导致长周期定时器饿死）。
    pub active_timers: std::sync::atomic::AtomicU32,
    pub pt_sub: bool,
    pub pt_view: Option<PtView>,
    pub pt_loading: bool,
    pub pt_key: Option<PtKey>,
    pub pt_hover: Option<(PtKey, PtSrc)>,
    pub pt_hits: Vec<PtHit>,
    pub pt_modal: Option<PtModal>,
    pub pt_modal_dd: Option<PtDd>,
    pub pt_text_focus: Option<PtTextField>,
    pub pt_banner: Option<PtBanner>,
    pub pt_banner_log_open: bool,
    pub pt_banner_log_scroll: i32,
    pub pt_banner_hover: bool,
    pub pt_banner_rect: Option<RECT>,
    pub pt_banner_log_rect: Option<RECT>,
    pub pt_log_max: i32,
    pub pt_modal_rect: Option<RECT>,
    pub pt_modal_scroll_rect: Option<RECT>,
    /// 本帧模态控件的起始元素下标（Tab 焦点锁在模态内）。
    pub pt_modal_elem_start: Option<usize>,
    /// 本帧分区子页控件的元素下标范围 [start, end)（Tab 顺序只含子页控件）。
    pub pt_sub_elem_range: Option<(usize, usize)>,
    /// 打开模态前的焦点元素；模态关闭后恢复。
    pub pt_focus_return: Option<usize>,
    /// 模态下拉当前滚动行偏移与上限。
    pub pt_modal_dd_scroll: usize,
    pub pt_dd_scroll_max: usize,
    /// 本帧打开的模态下拉面板矩形（滚轮命中用）。
    pub pt_modal_dd_rect: Option<RECT>,
    pub pt_out: std::sync::Arc<std::sync::Mutex<Option<PtOut>>>,
    pub pt_gen_atomic: std::sync::Arc<std::sync::atomic::AtomicU32>,
    pub pt_task: Option<PtTask>,
    pub pt_gen: u32,
    /// 分区页静默自动刷新（独立于 `pt_task` / `pt_loading`，不打断任何交互）。
    pub pt_auto_out: std::sync::Arc<std::sync::Mutex<Option<PtAutoOut>>>,
    pub pt_auto_gen_atomic: std::sync::Arc<std::sync::atomic::AtomicU32>,
    pub pt_auto_gen: u32,
    pub pt_auto_pending: bool,
    pub pt_auto_last: Option<std::time::Instant>,
    pub pt_busy: bool,
    pub pt_ok_at: Option<std::time::Instant>,
    /// 工具箱 · BitLocker 解锁状态（磁盘列表 / 凭证弹窗 / 解密进度）。
    pub bl: BitLockerUi,
    /// PE 下当前查看的已安装系统下标（对应 Snapshot::installed）。
    pub hw_sys_sel: usize,
    /// PE 多系统切换弹层是否打开。
    pub hw_sys_open: bool,
    /// 弹层内草拟选中的系统下标（确认前不影响主卡）。
    pub hw_sys_draft: usize,
    /// 弹层系统列表的像素滚动偏移。
    pub hw_sys_scroll: i32,
    /// 弹层系统列表的最大滚动量（每帧绘制时计算）。
    pub hw_sys_max: i32,
    /// 打开弹层 / 键盘切换时把草拟项滚进可视区（一次）。
    pub hw_sys_reveal: bool,
    /// 镜像扫描结果（None = 尚未扫描 / 需重扫）
    pub images: Option<std::sync::Arc<Vec<ImageSource>>>,
    /// 镜像扫描线程是否在跑
    pub images_pending: bool,
    /// PE 镜像扫描结果（`<exe>\PE\`）
    pub pe_images: Option<std::sync::Arc<Vec<ImageSource>>>,
    pub pe_images_pending: bool,
    /// 第 2 步安装目标（从硬件快照派生）
    pub parts: Vec<Part>,
    /// 第 1 步镜像列表 / 版本列表的内滚状态（列表内滚，非整页滚动）。
    pub img_list: ScrollArea,
    pub ed_list: ScrollArea,
    /// 制作启动盘：PE 版本列表的内滚状态。
    pub pe_list: ScrollArea,
    /// 展开的部署/PE 过程日志盒内部滚动（与整页滚动分离）。
    pub log_view: ScrollArea,
    /// 打开版本列表时把当前选中项滚进可视区（一次）。
    pub pe_list_reveal: bool,

    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    pub focus: Option<usize>,
    pub tracking_mouse: bool,
    /// 键盘导航模式：仅键盘操作时显示焦点环（鼠标点击不留蓝框）。
    pub kbd: bool,
    pub elems: Vec<Elem>,
    pub sep_y: i32,
    pub footer_h: i32,

    pub dd_open: Option<u8>,
    pub dd_sel: [usize; 11],
    /// 系统当前外观（Win10/11 自动模式 / 强调色；Win7 恒为浅色、无强调色）。
    /// `AppState::new` 里先给确定性默认值，真实探测在 main 创建窗口后进行。
    pub sys_theme: crate::platform::os_theme::SystemTheme,
    /// 需要把深色标题栏属性同步给 DWM（切换主题 / 系统主题变化 / 启动时）。
    pub theme_window_dirty: bool,
    pub move_menu: bool,
    pub move_pick: Option<usize>,
    pub img_move: Option<MoveProg>,
    pub img_moved_to: Option<usize>,

    /// 镜像下载：左栏选中的系统序号（mock::DL_SYSTEMS）
    pub dl_sys: usize,
    /// 镜像下载：中栏选中的版本序号
    pub dl_pick: usize,
    pub dl_queue: Vec<DlTask>,
    /// 队列弹层是否展开。
    pub queue_open: bool,
    /// 队列弹层：第一条可见行（滚轮）
    pub queue_scroll: usize,
    /// 队列弹层矩形（paint 写入，滚轮命中用；内容坐标）
    pub queue_rect: RECT,
    /// 「队列」入口按钮矩形（paint 写入；弹层挂它下面）
    pub dl_chip: Option<RECT>,
    /// 可拖拽滚动条几何（paint 写入，屏幕坐标）
    pub sbar_page: Option<SbarGeom>,
    pub sbar_queue: Option<SbarGeom>,
    pub sbar_img: Option<SbarGeom>,
    pub sbar_ed: Option<SbarGeom>,
    pub sbar_pe: Option<SbarGeom>,
    pub sbar_log: Option<SbarGeom>,
    /// 正在拖动的滚动条（种类, 光标到滑块顶部的偏移）
    pub sbar_drag: Option<(SbarKind, i32)>,
    /// 镜像下载：保存目录（可自定义；默认 <exe>\ISO\）
    pub dl_save_dir: String,
    /// 用户是否手动改过下载目录（false = 跟随软件当前位置）
    pub dl_save_custom: bool,
    /// 镜像扫描目录（默认 `<exe>\ISO\`；自动识别、重扫、手动标记都以它为准）
    pub scan_root: String,
    /// 用户是否手动改过扫描目录（false = 跟随软件当前位置，忽略历史路径）
    pub scan_root_custom: bool,
    /// 下载连接数（设置项；aria2 单服务器上限 16，默认 8）
    pub dl_conn: u32,
    /// 注册表备份目录（空 = 默认，随存储分区 `\Palingenesis\RegBackup`）
    pub reg_backup_dir: String,
    /// 上次把下载进度落盘的时间（下载中每 5 秒存一次快照）
    pub dl_saved_at: std::time::Instant,
    /// 测试隔离用：覆盖 downloads.json 的落盘路径（None = 默认 %LOCALAPPDATA%）。
    pub dl_state_override: Option<String>,
    /// 已取消、等 aria2 退出后再删半成品的队列（见 `DlRetire`）
    pub dl_retiring: Vec<DlRetire>,
    pub backup: Option<Backup>,
    /// 真实备份任务；UI timer 轮询它，取消时杀子进程。
    pub bk_job: Option<BkJob>,
    /// 上一次**成功**备份的结果（落盘于 downloads.json；用于「上次备份」）。
    pub bk_last: Option<BkLast>,
    /// 刚取消过一次备份：待开始态顶部给一行回执，下次开始/改位置时清掉。
    pub bk_cancelled: bool,
    /// 选择器是从失败态「换个位置重试」打开的；回传目录后直接重新开跑。
    pub bk_pick_retry: bool,
    /// 系统备份目标文件夹（系统文件夹选择器结果；默认优先非系统盘）
    pub bk_dir: String,
    pub pe_img: usize,
    /// 开始页：版本列表是否展开（子视图）
    pub st_ver_open: bool,
    /// 开始页：选中的 PE 版本（0 = 推荐主版本）
    pub st_ver: usize,
    /// 开始页：版本列表里“待选”的版本稳定路径（未按「用这个版本」前不生效；
    /// 列表刷新后按路径重新定位，不存易漂移的下标）。
    pub st_ver_pending: Option<String>,
    /// 开始页：用户是否手动选过版本（选过就不再自动切到本地 PE）
    pub st_ver_touched: bool,
    /// 开始页：下载进度（None = 还没开始）
    pub st_dl: Option<Prog>,
    /// 开始页：写入进度（None = 还没开始；done = 已完成）
    pub st_wr: Option<Prog>,
    /// 开始页：0 无错误 / ST_ERR_WRITE 写入中断 / ST_ERR_DL 下载中断
    pub st_err: u8,
    /// 开始页：危险确认勾选
    pub st_ok: bool,
    /// 开始页：当前步骤 1..3
    pub st_step: u8,
    /// 开始页：用户主动退出流程（回首页，但保留已下载镜像）
    pub st_exited: bool,
    /// 开始页：下载是否暂停
    pub st_paused: bool,
    /// 开始页：真实下载的实时状态（工作线程写、UI 线程读；None = 没在下载）
    pub st_dl_live: Option<std::sync::Arc<std::sync::Mutex<DlLive>>>,
    /// 开始页：停止令牌（暂停 / 取消时置位，aria2 可断点续传）
    pub st_dl_cancel: Option<palingenesis_core::dl::Cancel>,
    /// 开始页：aria2 子进程 PID（0 = 未启动/已退出）
    pub st_dl_pid: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
    /// 开始页：工作线程是否在跑（true 期间不再重复派发）
    pub st_dl_worker: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 开始页：待派发的一次启动（paint 里取出后 spawn 工作线程）
    pub st_dl_req: Option<DlReq>,
    /// 开始页：当前下载任务（续传用）
    pub st_dl_job: Option<palingenesis_core::dl::Job>,
    /// 开始页：官方 SHA-256（空 = 不校验）
    pub st_dl_sha: String,
    /// 开始页：SHA-256 校验结果（None = 无官方哈希 / 未校验）
    pub st_dl_verified: Option<bool>,
    /// 开始页：下载失败原因（None = 没失败）
    pub st_dl_err: Option<String>,
    /// 开始页：PE 文件夹里扫到的本地镜像（自动识别）
    pub pe_files: Vec<PeFile>,
    /// 开始页：用户手动选择的本地 PE 镜像路径（可不在 PE 文件夹里；落盘记住）
    pub pe_custom_path: Option<String>,
    /// 开始页：上次扫 PE 文件夹的时间
    pub pe_local_last: Option<std::time::Instant>,
    /// PE 写入：可用 U 盘列表（None = 还没扫描过）
    pub pe_disks: Option<std::sync::Arc<Vec<palingenesis_core::usb::UsbDisk>>>,
    /// PE 写入：列表里选中的下标
    pub pe_disk: usize,
    /// PE 写入：数据分区文件系统（0=NTFS / 1=exFAT；引导区固定 FAT32）
    pub pe_data_fs: u8,
    /// PE 写入：扫描线程是否在跑（避免重复起线程）
    pub pe_scanning: bool,
    /// PE 写入：上次起扫描的时间（用于在页内空闲轮询，插拔 U 盘能刷新）
    pub pe_scan_last: Option<std::time::Instant>,
    /// PE 写入：扫描线程回填槽（UI 线程取走）
    pub pe_scan_out: std::sync::Arc<std::sync::Mutex<Option<Vec<palingenesis_core::usb::UsbDisk>>>>,
    /// PE 写入：工作线程的控制块（None = 没在写）
    pub pe_ctl: Option<std::sync::Arc<palingenesis_core::usb::Ctl>>,
    /// PE 写入：失败原因（写入线程回填）
    pub pe_wr_err: Option<String>,
    /// 还原空间：确认屏是否打开
    pub st_r_open: bool,
    /// 还原空间：危险确认勾选
    pub st_r_ok: bool,
    /// 还原空间：进度（None = 没开始；done = 已完成）
    pub st_r: Option<Prog>,
    /// 还原空间：工作线程控制块（None = 没在跑）
    pub st_r_ctl: Option<std::sync::Arc<palingenesis_core::usb::Ctl>>,
    /// 还原空间：失败原因
    pub st_r_err: Option<String>,
    /// 还原空间：完成后分配到的盘符
    pub st_r_letter: Option<char>,
    /// 还原空间：还原前记下的目标盘名称（还原成功后列表会被清空，结果页要靠它）
    pub st_r_target: Option<String>,
    /// 还原空间：还原后的文件系统（0=NTFS / 1=exFAT；默认 exFAT，
    /// 和写盘用的数据区选择分开，避免为了还原把「写启动盘」的默认值也改掉）
    pub st_r_fs: u8,
    /// PE 部署（/--pe-task）：后台线程写的真实进度
    pub pe_prog: Option<std::sync::Arc<std::sync::Mutex<palingenesis_core::deploy::PeProgress>>>,
    /// PE 真实部署线程句柄：用于关窗确认/取消后 join。
    pub pe_task_worker: Option<std::thread::JoinHandle<()>>,
    /// PE 部署卡内实时日志：默认收起，点「展开日志」才占满卡片剩余空间
    pub pe_log_open: bool,
    /// 第 3 张卡高级选项进度面板：默认收起，与日志面板互斥展开
    pub pe_adv_open: bool,
    /// 桌面模式：PE 准备就绪后 60 秒自动重启的截止时刻
    pub prep_restart_at: Option<std::time::Instant>,
    /// 桌面模式：倒计时到点，等 WM_TIMER 触发重启
    pub prep_restart_due: bool,
    /// 桌面模式：用户点了「取消自动重启」，不再重新开始倒计时
    pub prep_restart_canceled: bool,
    /// PE 部署完成页：倒计时到点，等 WM_TIMER 触发一次兜底重启
    pub pe_reboot_due: bool,
    /// PE 部署完成页：倒计时到期已处理过，避免每 300ms 重复触发
    pub pe_reboot_attempted: bool,
    /// 开始页：切屏动画方向（+1 从右进＝向左平移；-1 从左进＝向右平移；0 无）
    pub slide_dir: i8,
    /// 开始页：切屏动画起点
    pub slide_t0: Option<std::time::Instant>,
    /// 切屏动画时长（ms；QA 可用 PAL_SLIDE_MS 放慢观察）
    pub slide_ms: u32,
    /// 真实部署准备（准备 PE → 写负载/任务 → 注册一次性引导）；后台线程更新。
    pub pe_setup: Option<std::sync::Arc<std::sync::Mutex<PeSetup>>>,
    /// PE 准备线程取消令牌；取消/撤销时先置位并等待 worker 退出。
    pub(super) pe_setup_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// PE 准备线程句柄（用于撤销前 reap；不 detached 丢弃）。
    pub(super) pe_setup_worker: Option<std::thread::JoinHandle<()>>,
    /// 已请求撤销，正在等后台准备线程安全停止。
    pub pe_cancel_pending: bool,
    /// 没找到 PE 时自动下载；下载完成后自动重试准备
    pub pe_autoretry: bool,

    /// 第 3 步 PE 获取状态（CONTRACT §2）。
    pub peget: PeGetState,
    /// 第 3 步失败页：PE 文件夹自上次扫描后的基线目录签名（0=尚未记录）。
    pub(super) peget_dir_sig: u64,
    /// 第 3 步失败页：观察到的新目录签名与连续命中次数（连续两次稳定才重扫）。
    pub(super) peget_watch_sig: u64,
    pub(super) peget_watch_hits: u8,
    /// 第 5 步：已撤销 PE 引导（pe_setup = None，累积日志保留，重启不进 PE）。
    pub pe_revoked: bool,
    /// 第 5 步：正在重启进入 PE。
    pub pe_restarting: bool,
    /// 第 5 步：撤销后保留的累积日志（pe_setup = None 时仍可读）。
    pub(super) pe_logs_keep: Vec<String>,
    /// 第 3 步后台任务状态（工作线程写，tick(14) 读）。
    pub(super) peget_bg: Option<std::sync::Arc<std::sync::Mutex<PeGetState>>>,
    /// 第 3 步后台工作线程是否已结束。
    pub(super) peget_bg_done: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// 第 3 步下载取消令牌。
    pub(super) peget_cancel: Option<palingenesis_core::dl::Cancel>,
    /// 第 3 步任务代号：旧线程的迟到结果丢弃。
    pub(super) peget_gen: u64,
    /// 第 3 步后台线程是否在跑。
    pub(super) peget_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,

    pub exe_dir: String,
    pub exe_drive: String,
    pub rng: u32,
    /// 待绘弹层（内容画完后置顶绘制，保证视觉与命中都在最上层）。
    pub menu: Option<MenuDraw>,
    /// 更新检查结果弹窗（自绘，不用系统 MessageBox）。
    pub update_dialog: Option<crate::platform::update::UpdateNotice>,
    /// 更新结果弹窗之上的二级确认 / 活动任务提示（同为自绘）。
    pub update_confirm: Option<crate::platform::update::UpdateConfirm>,

    // ---- UI 线程派生缓存（按输入变化/定时刷新失效；不参与任务状态判断） ----
    /// PE 可选版本列表（pe_files / pe_custom_path / pe_root 变化才重建）
    pub(super) pe_entries_cache: RefCell<Option<PeEntriesCache>>,
    /// 第 1 步镜像列表行视图（images / 下载校验结果 / 固件 / exe_dir 变化才重建）
    pub(super) img_rows_cache: RefCell<Option<(u64, Rc<Vec<ImgRowView>>)>>,
    /// SHA-256 校验状态按路径索引（下载队列变化才重建）
    pub(super) hash_cache: RefCell<Option<(u64, HashStateMap)>>,
    /// 安装所需字节数（镜像/版本/下载校验状态变化才重算）
    pub(super) need_cache: RefCell<Option<(u64, u64)>>,
    /// 确认页 preflight（输入指纹变化才重算；只供 paint 读取，动作门禁仍走实时 preflight）
    pub(super) preflight_cache: RefCell<Option<(u64, Rc<Vec<mock::Check>>)>>,
    /// PE 续跑屏日志（展开时构建；键 + 必要时 1s 过期）
    pub(super) pe_resume_cache: RefCell<Option<PeResumeCacheEntry>>,
    /// 备份页环境快照：目录可写探测 / 目标卷剩余空间 / 源分区规模
    pub(super) bk_env: Option<BkEnv>,
    pub(super) bk_env_dir: String,
    pub(super) bk_env_at: Option<std::time::Instant>,
}

pub(super) type HashStateMap = std::collections::HashMap<String, Option<bool>>;
pub(super) type PeResumeCacheEntry = (u64, std::time::Instant, bool, Rc<Vec<String>>);

#[derive(Clone, PartialEq, Eq)]
pub struct BkEnv {
    pub dir_state: palingenesis_core::dl::DirState,
    pub free_bytes: Option<u64>,
    pub source_gb: Option<(u32, u32)>,
}

pub(super) struct PeEntriesCache {
    pub(super) root: String,
    pub(super) custom: Option<String>,
    pub(super) files: Vec<PeFile>,
    pub(super) entries: Rc<Vec<PeEntry>>,
}

#[derive(Clone)]
pub struct MenuDraw {
    pub anchor: RECT,
    pub items: Vec<String>,
    pub sel: usize,
    pub kind: MenuKind,
    /// Move 菜单项 → PARTS 索引映射。
    pub indices: Vec<usize>,
    /// true = 向上弹（锚点贴近视口底部时用）。
    pub up: bool,
}

#[derive(Clone, Copy)]
pub enum MenuKind {
    Dd(u8),
    Move,
}

/// 默认备份目录：优先挑一块**非系统盘**的固定磁盘；都在 C: 上时退回 exe 所在盘。
/// 只做「尽量避开系统盘」，不替用户承诺安全（页面会按真实盘符再判一次）。
pub fn default_bk_dir() -> String {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;
    let mask = unsafe { GetLogicalDrives() };
    let sys = "C:";
    let mut cand: Vec<String> = Vec::new();
    for (i, letter) in (b'A'..=b'Z').enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let vol = format!("{}:", letter as char);
        let wide: Vec<u16> = format!("{vol}\\")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // DRIVE_FIXED = 3：只考虑固定磁盘，U 盘/光驱/网络盘不作为默认目标
        let kind = unsafe { GetDriveTypeW(windows::core::PCWSTR(wide.as_ptr())) };
        if kind != 3 || vol.eq_ignore_ascii_case(sys) {
            continue;
        }
        if palingenesis_core::dl::free_bytes(format!("{vol}\\"))
            .map(|b| b >= 20 * 1024 * 1024 * 1024)
            .unwrap_or(false)
        {
            cand.push(vol);
        }
    }
    let vol = cand
        .first()
        .cloned()
        .unwrap_or_else(palingenesis_core::exe_drive);
    format!("{vol}\\Backups")
}

/// 规范化用户选的目录：去掉末尾反斜杠，但保留盘符根（`D:\` 不能变成 `D:`）。
pub fn norm_dir(d: &str) -> String {
    let t = d.trim();
    if t.is_empty() {
        return String::new();
    }
    // UNC 根 `\\server\share\` 也保留尾巴，否则会退化成不可用路径。
    let is_root = (t.len() == 3 && t.as_bytes()[1] == b':' && t.as_bytes()[2] == b'\\')
        || (t.starts_with("\\\\") && t.ends_with('\\') && t[2..].matches('\\').count() <= 1);
    if is_root {
        return t.to_string();
    }
    let cut = t.trim_end_matches('\\');
    if cut.len() == 2 && cut.as_bytes()[1] == b':' {
        // `D:` → `D:\`（裸盘符补回根路径）
        format!("{}\\", cut)
    } else {
        cut.to_string()
    }
}

/// 目录路径：规范化并保证以 `\` 结尾（拼文件名时可以直接 `format!("{dir}{name}")`）。
pub fn norm_root(d: &str) -> String {
    let n = norm_dir(d);
    if n.is_empty() || n.ends_with('\\') {
        n
    } else {
        format!("{n}\\")
    }
}

/// 从本地文件路径构造 PE 文件信息；用于手动选择的镜像（只收可原样写盘的 ISO / IMG / RAW）。
/// 递归收集 PE 目录下可用的 .wim / .iso（跳过带 .aria2 的未完成下载）。
pub(super) fn collect_pe_candidates(
    dir: &std::path::Path,
    depth: u32,
    wims: &mut Vec<std::path::PathBuf>,
    isos: &mut Vec<std::path::PathBuf>,
) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_pe_candidates(&p, depth + 1, wims, isos);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "wim" | "iso") {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let d = p
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_default();
        if palingenesis_core::dl::resumable(&d, name) {
            continue;
        }
        if ext == "wim" {
            wims.push(p);
        } else {
            isos.push(p);
        }
    }
}

pub(super) fn pe_file_from_path(p: &std::path::Path) -> Option<PeFile> {
    let meta = std::fs::metadata(p).ok()?;
    if !meta.is_file() {
        return None;
    }
    let ext = p
        .extension()
        .and_then(|x| x.to_str())
        .map(|x| x.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "iso" | "img" | "raw") {
        return None;
    }
    let file = p.file_name().and_then(|x| x.to_str())?.to_string();
    let stem = p
        .file_stem()
        .and_then(|x| x.to_str())
        .unwrap_or(&file)
        .to_string();
    let mb = meta.len() as f32 / (1024.0 * 1024.0);
    let size_text = if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{:.1} MB", mb)
    };
    Some(PeFile {
        file,
        stem,
        path: p.to_string_lossy().to_string(),
        mb,
        size_text,
    })
}

/// WIM 版本的稳定身份：优先 EditionID，其次显示名 / 内部名，最后用镜像序号兜底。
pub(super) fn wim_edition_key(im: &palingenesis_core::wim::WimImage) -> String {
    if let Some(e) = im
        .edition
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("edition:{}", e.to_ascii_lowercase());
    }
    if let Some(n) = im
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| im.name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
    {
        return format!("name:{}", n.to_ascii_lowercase());
    }
    format!("index:{}", im.index)
}

pub(super) fn edition_key_label(key: &str) -> &str {
    key.split_once(':').map(|(_, v)| v).unwrap_or(key)
}

/// 默认推荐版本：第一个 EditionID 为 Professional 或显示名含「专业版」的版本，否则第一项。
pub(super) fn default_edition_index(images: &[palingenesis_core::wim::WimImage]) -> usize {
    images
        .iter()
        .position(|im| {
            im.edition.as_deref() == Some("Professional")
                || im
                    .display_name
                    .as_deref()
                    .map(|n| n.contains("专业版"))
                    .unwrap_or(false)
        })
        .unwrap_or(0)
}

/// 按稳定身份解析版本下标；返回 (下标, 是否因为原版本不存在而回退)。
pub(super) fn resolve_edition(
    images: &[palingenesis_core::wim::WimImage],
    want: Option<&str>,
) -> (usize, bool) {
    if let Some(k) = want {
        if let Some(i) = images.iter().position(|im| wim_edition_key(im) == k) {
            return (i, false);
        }
        if images.is_empty() {
            return (0, false);
        }
        return (default_edition_index(images), true);
    }
    (default_edition_index(images), false)
}

/// 离开当前页的守卫结果（UI 层据此决定是否弹确认框）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveGuard {
    None,
    /// PE 准备线程仍在写盘：离开前需要确认；后台任务仍会在后台继续。
    PeSetupPreparing,
}

/// 统一的活动任务表：关窗提示与安全收尾共用，不再在 main 里手写一份漏项的判断。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActiveTasks {
    pub queue_downloads: bool,
    pub pe_download: bool,
    pub peget: bool,
    pub backup: bool,
    pub pe_setup: bool,
    pub pe_task: bool,
    pub pe_write: bool,
    pub restore: bool,
    pub pt_op: bool,
    pub bl_op: bool,
}

impl ActiveTasks {
    pub fn any(&self) -> bool {
        self.queue_downloads
            || self.pe_download
            || self.peget
            || self.backup
            || self.pe_setup
            || self.pe_task
            || self.pe_write
            || self.restore
            || self.pt_op
            || self.bl_op
    }

    pub fn summary(&self) -> String {
        let mut v: Vec<&str> = Vec::new();
        if self.backup {
            v.push("系统备份");
        }
        if self.pe_setup {
            v.push("PE 准备");
        }
        if self.pe_task {
            v.push("PE 部署");
        }
        if self.queue_downloads || self.pe_download || self.peget {
            v.push("下载");
        }
        if self.pe_write {
            v.push("制作启动盘");
        }
        if self.restore {
            v.push("还原空间");
        }
        if self.pt_op {
            v.push("磁盘分区");
        }
        if self.bl_op {
            v.push("BitLocker 解锁");
        }
        v.join("、")
    }
}

/// 关窗 / 重新下载时等待后台线程退出的单次上限。
/// P1-02 的取消轮询通常 50ms 内就让 aria2 退出；这里只是不无限卡的边界。
pub(super) const DL_WORKER_WAIT: std::time::Duration = std::time::Duration::from_millis(2000);

/// 20ms 粒度轮询条件；返回 false = 超时。
pub(super) fn wait_until(mut cond: impl FnMut() -> bool, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// 兜底终止单个 PID：只在置位取消后 worker 仍超过等待上限时使用。
pub(super) fn taskkill_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = std::process::Command::new(palingenesis_core::system32("taskkill.exe"))
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}
