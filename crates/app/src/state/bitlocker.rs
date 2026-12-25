//! 工具箱 · BitLocker 解锁状态层。
//!
//! 所有状态判定与操作都走 `palingenesis_core::bitlocker`（fail-closed）：
//! - 只有明确读到「未加密且已完整解密」才显示已解锁。
//! - 可访问但仍加密、临时会话解锁、状态未知一律不算完成。
//! - 混合状态只处理仍受保护的分区，已完成/未加密的分区保持原样。
//! - 凭证只在校验与解锁期间留在内存，不写日志、不落盘，成功后立即清空。

use super::*;
use palingenesis_core::bitlocker::{
    self, BitLockerError, BitLockerErrorCode, CredentialKind, DecryptProgress, DiskState,
    DiskUnlockPlanResult, RuntimeEnv, SafetyBlock, SafetyBlockKind,
    ValidatedCredential, VolumeId, VolumeInfo, VolumeStatus,
};
use palingenesis_core::hw::{BusKind, DiskInfo, Media, PartKind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const BL_LOCKOUT_THRESHOLD: u8 = 3;
pub const BL_LOCKOUT_DURATION: Duration = Duration::from_secs(30);
pub const BL_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// 由当前进程上下文推导桌面 / WinPE 环境（与窗口标题后缀一致）。
pub fn bl_runtime_env_for_ctx(ctx: Ctx) -> RuntimeEnv {
    match ctx {
        Ctx::PeTask | Ctx::PeFresh => RuntimeEnv::WinPe,
        Ctx::Desktop => RuntimeEnv::Desktop,
    }
}

// ============================================================================
// 错误展示（不含任何凭证内容）
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlErrorView {
    pub code: Option<String>,
    pub title: String,
    pub body: String,
}

impl BlErrorView {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            code: None,
            title: title.into(),
            body: body.into(),
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    /// 从 core 错误映射到 UI 展示，只使用 core 的稳定消息，不拼接任何用户输入。
    pub fn from_core(err: &BitLockerError, tab: Option<BlCredTab>, env: RuntimeEnv) -> Self {
        let code = err
            .windows_code
            .or_else(|| err.code.windows_code())
            .map(|c| format!("0x{c:08X}"));
        let (title, body) = match err.code {
            BitLockerErrorCode::InvalidCredential => {
                let title = match tab {
                    Some(BlCredTab::Recovery) => "恢复密码不正确",
                    Some(BlCredTab::Password) => "BitLocker 密码不正确",
                    _ => "凭证不正确",
                };
                let body = match tab {
                    Some(BlCredTab::Password) => {
                        "请重新输入加密时设置的 BitLocker 密码，注意区分大小写。错误提示不包含输入内容。"
                    }
                    _ => {
                        "请核对 48 位数字后重试。连续输错可能触发 BitLocker 反暴力破解锁定。错误提示不包含输入内容。"
                    }
                };
                (title.to_string(), body.to_string())
            }
            BitLockerErrorCode::ProtectorMismatchOrMissing => (
                ".bek 文件不匹配此磁盘".to_string(),
                "该文件不是目标磁盘可用的外部密钥，或该磁盘未启用外部密钥保护器。".to_string(),
            ),
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly => {
                let body = if env == RuntimeEnv::WinPe {
                    "WinPE 不能使用 TPM，该磁盘也没有可用的恢复密码、BitLocker 密码或 .bek 外部密钥。请回到 Windows 为磁盘添加保护器，或者把镜像和驱动改放到 D:。"
                } else {
                    "该磁盘仅启用了 TPM 保护器，当前凭证方式不可用。在桌面可以直接点击「解锁磁盘」尝试直接解锁。"
                };
                ("没有可用的解锁保护器".to_string(), body.to_string())
            }
            BitLockerErrorCode::AccessDenied => (
                "需要管理员权限".to_string(),
                "当前进程没有管理员权限，无法调用 BitLocker 解锁接口。请以管理员身份运行 Palingenesis 后重试，未改动任何分区。"
                    .to_string(),
            ),
            BitLockerErrorCode::VolumeDisconnected => (
                "磁盘已断开或无法访问".to_string(),
                "解锁过程中磁盘已断开、脱机或被移除。请重新连接磁盘并刷新列表后重试，未改动任何分区。"
                    .to_string(),
            ),
            BitLockerErrorCode::IoError => (
                "解锁失败：读取/写入磁盘失败".to_string(),
                "解密过程发生 I/O 错误，未完成，BitLocker 保护仍开启。修复磁盘或连接后可重试解锁。"
                    .to_string(),
            ),
            BitLockerErrorCode::StatusUnknown => (
                "无法读取 BitLocker 状态".to_string(),
                format!(
                    "{} 在状态未知的情况下不会猜测为已解锁，也不会尝试解锁。",
                    err.message
                ),
            ),
            BitLockerErrorCode::ComponentUnavailable => {
                let title = if env == RuntimeEnv::WinPe {
                    "WinPE 缺少 BitLocker 组件"
                } else {
                    "BitLocker 组件不可用"
                };
                (title.to_string(), err.message.clone())
            }
            BitLockerErrorCode::OperationIncomplete => {
                ("解锁未完成".to_string(), err.message.clone())
            }
            BitLockerErrorCode::EmptyCredential => (
                match tab {
                    Some(BlCredTab::Password) => "请输入 BitLocker 密码",
                    Some(BlCredTab::Bek) => "未选择 .bek 文件",
                    _ => "请输入恢复密码",
                }
                .to_string(),
                match tab {
                    Some(BlCredTab::Password) => "密码不能为空，尚未调用系统解锁。",
                    Some(BlCredTab::Bek) => "请先选择外部密钥文件（.bek），尚未调用系统解锁。",
                    _ => "请输入 48 位 BitLocker 恢复密码，尚未调用系统解锁。",
                }
                .to_string(),
            ),
            BitLockerErrorCode::RecoveryPasswordLength => (
                "恢复密码不完整".to_string(),
                format!("{}，尚未调用系统解锁。", err.message),
            ),
            BitLockerErrorCode::RecoveryPasswordInvalidFormat => (
                "恢复密码格式不正确".to_string(),
                "恢复密码只能包含数字与分组分隔符，尚未调用系统解锁。".to_string(),
            ),
            BitLockerErrorCode::PasswordTooShort => (
                "BitLocker 密码过短".to_string(),
                "至少需要 8 个字符，尚未调用系统解锁。".to_string(),
            ),
            BitLockerErrorCode::BekFileMissing => (
                "未选择 .bek 文件".to_string(),
                "请先选择外部密钥文件（.bek），尚未调用系统解锁。".to_string(),
            ),
            BitLockerErrorCode::BekFileUnreadable | BitLockerErrorCode::BekFileInvalid => (
                ".bek 文件无效或不可读".to_string(),
                "文件不存在、不是 .bek 外部密钥，或当前用户无权读取。请重新选择文件。".to_string(),
            ),
            _ => ("解锁失败".to_string(), err.message.clone()),
        };
        Self { code, title, body }
    }

    pub fn from_block(block: &SafetyBlock, env: RuntimeEnv) -> Self {
        match block.kind {
            SafetyBlockKind::Unknown => Self {
                code: Some("0x80070570".to_string()),
                title: "无法读取 BitLocker 状态".to_string(),
                body: format!(
                    "{}。状态未知时不会猜测为已解锁，也不会尝试解锁。",
                    block.message
                ),
            },
            SafetyBlockKind::ComponentUnavailable => Self {
                code: None,
                title: if env == RuntimeEnv::WinPe {
                    "WinPE 缺少 BitLocker 组件".to_string()
                } else {
                    "BitLocker 组件不可用".to_string()
                },
                body: block.message.clone(),
            },
            _ => Self {
                code: None,
                title: "BitLocker 状态异常".to_string(),
                body: block.message.clone(),
            },
        }
    }
}

pub fn tpm_only_error(env: RuntimeEnv) -> BlErrorView {
    let body = if env == RuntimeEnv::WinPe {
        "WinPE 无法使用 TPM，这块磁盘也没有恢复密码、BitLocker 密码或 .bek 外部密钥可用。请回到 Windows 为磁盘添加恢复密码或外部密钥，或者把镜像和驱动改放到 D:。"
    } else {
        "这块磁盘只启用了 TPM 保护，没有可用的恢复密码、BitLocker 密码或 .bek 外部密钥。请关闭这个窗口，在桌面直接点击「解锁磁盘」完成解锁。"
    };
    BlErrorView::new("没有可用的解锁保护器", body).with_code("0x80310035")
}

pub fn lockout_error() -> BlErrorView {
    BlErrorView::new(
        "已触发反暴力破解等待",
        "恢复密码已连续输错多次，BitLocker 暂时拒绝解锁。请等待冷却后再试，或改用 BitLocker 密码 / .bek 外部密钥，不要反复提交。",
    )
    .with_code("0x80310027")
}

fn credential_precheck_error(code: BitLockerErrorCode) -> BitLockerError {
    match code.windows_code() {
        Some(w) => BitLockerError::from_windows_code(w),
        None => BitLockerError::local(code),
    }
}

// ============================================================================
// 磁盘 / 分区模型（全部从 core 的 VolumeInfo 派生，fail-closed）
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BlCredTab {
    #[default]
    Recovery,
    Password,
    Bek,
}

impl BlCredTab {
    pub fn from_index(i: u8) -> Self {
        match i {
            1 => BlCredTab::Password,
            2 => BlCredTab::Bek,
            _ => BlCredTab::Recovery,
        }
    }

    fn from_kind(kind: CredentialKind) -> Self {
        match kind {
            CredentialKind::RecoveryPassword => BlCredTab::Recovery,
            CredentialKind::BitLockerPassword => BlCredTab::Password,
            CredentialKind::ExternalKey => BlCredTab::Bek,
        }
    }
}

#[derive(Clone)]
pub struct BlPart {
    pub number: u32,
    pub size: u64,
    pub letter: Option<char>,
    pub label: String,
    pub fs: String,
    pub is_system: bool,
    pub current: bool,
    pub kind: PartKind,
    pub volume: Option<VolumeInfo>,
}

impl BlPart {
    pub fn display_letter(&self) -> String {
        match self.letter {
            Some(c) => format!("{}:", c.to_ascii_uppercase()),
            None => format!("分区 {}", self.number),
        }
    }

    pub fn name(&self) -> String {
        let l = self.label.trim();
        if !l.is_empty() {
            l.to_string()
        } else if let Some(c) = self.letter {
            format!("{}:", c.to_ascii_uppercase())
        } else {
            format!("分区 {}", self.number)
        }
    }

    pub fn letter(&self) -> Option<char> {
        self.letter.map(|c| c.to_ascii_uppercase())
    }
}

#[derive(Clone)]
pub struct BlDisk {
    pub index: u32,
    pub model: String,
    pub size: u64,
    pub bus: String,
    pub media: String,
    pub parts: Vec<BlPart>,
    pub state: DiskState,
}

impl BlDisk {
    pub fn display_name(&self) -> String {
        format!("磁盘 {}", self.index)
    }

    pub fn sub(&self) -> String {
        let role = if self.parts.iter().any(|p| p.current || p.is_system) {
            "系统盘"
        } else {
            "数据盘"
        };
        let model = if self.model.trim().is_empty() {
            String::new()
        } else {
            format!("{} · ", self.model.trim())
        };
        format!(
            "{}{} · {} · {} · {}",
            model,
            self.bus,
            self.media,
            crate::format::cap_text(self.size),
            role
        )
    }

    pub fn volume_infos(&self) -> Vec<VolumeInfo> {
        self.parts
            .iter()
            .filter_map(|p| p.volume.clone())
            .collect()
    }

    pub fn volume_ids(&self) -> Vec<VolumeId> {
        self.parts
            .iter()
            .filter_map(|p| p.volume.as_ref().map(|v| v.id.clone()))
            .collect()
    }

    pub fn recompute(&mut self) {
        let vols = self.volume_infos();
        self.state = bitlocker::classify_disk_state(&vols);
    }

    pub fn apply_volumes(&mut self, vols: &[VolumeInfo]) {
        for part in &mut self.parts {
            let Some(cur) = part.volume.as_ref() else {
                continue;
            };
            if let Some(next) = vols.iter().find(|v| same_volume(&v.id, &cur.id)) {
                part.volume = Some(next.clone());
            }
        }
        self.recompute();
    }

    pub fn plan(&self, env: RuntimeEnv) -> DiskUnlockPlanResult {
        bitlocker::plan_disk_unlock(&self.volume_infos(), env)
    }

    pub fn lettered_parts(&self) -> Vec<&BlPart> {
        self.parts
            .iter()
            .filter(|p| p.letter.is_some() && p.volume.is_some())
            .collect()
    }

    pub fn all_parts_labels(&self) -> String {
        let list: Vec<String> = self
            .parts
            .iter()
            .filter(|p| p.letter.is_some())
            .map(|p| {
                let letter = p.display_letter();
                let name = p.name();
                if name == letter {
                    letter
                } else {
                    format!("{letter} {name}")
                }
            })
            .collect();
        if list.is_empty() {
            "没有可识别的分区".to_string()
        } else {
            list.join("、")
        }
    }

    /// 参与 BitLocker 解锁的加密分区标签（全部带盘符卷，已解锁卷按会话记录保留）。
    pub fn enc_parts_labels(&self, unlocked_vols: &[char]) -> String {
        let list: Vec<String> = self
            .parts
            .iter()
            .filter(|p| {
                let Some(v) = p.volume.as_ref() else {
                    return false;
                };
                let l = p.letter();
                !v.is_confirmed_decrypted() || l.is_some_and(|c| unlocked_vols.contains(&c))
            })
            .map(|p| p.display_letter())
            .collect();
        if list.is_empty() {
            let all: Vec<String> = self
                .lettered_parts()
                .into_iter()
                .map(|p| p.display_letter())
                .collect();
            all.join("、")
        } else {
            list.join("、")
        }
    }

    /// 同盘既有可访问但仍加密（运行中的系统卷 / 会话解锁）又有锁定分区时，
    /// 核心枚举仍是 Locked（全部仍受保护），但界面按「部分锁定」展示并说明两者差异。
    pub fn mixed_access_locked(&self) -> bool {
        let vols = self.volume_infos();
        let mut has_locked = false;
        let mut has_accessible = false;
        for v in &vols {
            if v.is_confirmed_decrypted() {
                continue;
            }
            match v.status {
                VolumeStatus::Locked => has_locked = true,
                VolumeStatus::EncryptedAccessible
                | VolumeStatus::Decrypting { .. }
                | VolumeStatus::Encrypting { .. } => has_accessible = true,
                _ => {}
            }
        }
        has_locked && has_accessible
    }

    pub fn tpm_only_targets(&self, env: RuntimeEnv) -> bool {
        match self.plan(env) {
            DiskUnlockPlanResult::Ready(p) => {
                !p.targets.is_empty() && p.tpm_only.len() == p.targets.len()
            }
            DiskUnlockPlanResult::Blocked(_) => self.state == DiskState::TpmOnly,
            DiskUnlockPlanResult::AlreadyDecrypted { .. } => false,
        }
    }
}

pub fn same_volume(a: &VolumeId, b: &VolumeId) -> bool {
    if let (Some(x), Some(y)) = (a.drive_letter, b.drive_letter) {
        return x.eq_ignore_ascii_case(&y);
    }
    if let (Some(x), Some(y)) = (&a.volume_guid, &b.volume_guid) {
        return x.eq_ignore_ascii_case(y);
    }
    a.display_name() == b.display_name()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlDiskUiState {
    Locked,
    PartialLocked,
    Unlocked,
    NotEncrypted,
    Decrypting,
    Encrypting,
    TpmOnly,
    Unknown,
    ComponentUnavailable,
}

impl BlDiskUiState {
    pub fn pill(self) -> &'static str {
        match self {
            BlDiskUiState::Locked | BlDiskUiState::TpmOnly => "已锁定",
            BlDiskUiState::PartialLocked => "部分锁定",
            BlDiskUiState::Unlocked => "已解锁",
            BlDiskUiState::NotEncrypted => "未加密",
            BlDiskUiState::Decrypting => "解密中",
            BlDiskUiState::Encrypting => "加密中",
            BlDiskUiState::Unknown => "状态读取失败",
            BlDiskUiState::ComponentUnavailable => "环境不支持",
        }
    }

    /// 0 neutral / 1 ok / 2 warn / 3 danger / 4 accent
    pub fn kind(self) -> u8 {
        match self {
            BlDiskUiState::Unlocked => 1,
            BlDiskUiState::Locked | BlDiskUiState::PartialLocked | BlDiskUiState::TpmOnly => 2,
            BlDiskUiState::NotEncrypted => 1,
            BlDiskUiState::Decrypting | BlDiskUiState::Encrypting => 4,
            BlDiskUiState::Unknown | BlDiskUiState::ComponentUnavailable => 3,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            BlDiskUiState::ComponentUnavailable => "无法读取",
            _ => self.pill(),
        }
    }

    pub fn needs_action(self) -> bool {
        matches!(
            self,
            BlDiskUiState::Locked
                | BlDiskUiState::PartialLocked
                | BlDiskUiState::TpmOnly
                | BlDiskUiState::Decrypting
                | BlDiskUiState::Encrypting
        )
    }
}

pub fn disk_ui_state(disk: &BlDisk, unlocked_session: bool) -> BlDiskUiState {
    match disk.state {
        DiskState::NotEncrypted => {
            if unlocked_session {
                BlDiskUiState::Unlocked
            } else {
                BlDiskUiState::NotEncrypted
            }
        }
        DiskState::Locked => {
            if disk.mixed_access_locked() {
                BlDiskUiState::PartialLocked
            } else {
                BlDiskUiState::Locked
            }
        }
        DiskState::PartialLocked => BlDiskUiState::PartialLocked,
        DiskState::Decrypting => BlDiskUiState::Decrypting,
        DiskState::Encrypting => BlDiskUiState::Encrypting,
        DiskState::TpmOnly => BlDiskUiState::TpmOnly,
        DiskState::Unknown => BlDiskUiState::Unknown,
        DiskState::ComponentUnavailable => BlDiskUiState::ComponentUnavailable,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlPartUiState {
    SystemRunning,
    Locked,
    EncryptedAccessible,
    Decrypting,
    Encrypting,
    Unlocked,
    NotEncrypted,
    Unknown,
    NoLetter,
}

impl BlPartUiState {
    pub fn tag(self) -> &'static str {
        match self {
            BlPartUiState::SystemRunning => "系统运行中",
            BlPartUiState::Locked => "已锁定",
            BlPartUiState::EncryptedAccessible => "可访问 · 仍加密",
            BlPartUiState::Decrypting => "解密中…",
            BlPartUiState::Encrypting => "加密中…",
            BlPartUiState::Unlocked => "已解锁",
            BlPartUiState::NotEncrypted => "未加密",
            BlPartUiState::Unknown => "状态未知",
            BlPartUiState::NoLetter => "无盘符",
        }
    }

    pub fn kind(self) -> u8 {
        match self {
            BlPartUiState::SystemRunning | BlPartUiState::EncryptedAccessible => 4,
            BlPartUiState::Locked | BlPartUiState::Encrypting => 2,
            BlPartUiState::Decrypting => 4,
            BlPartUiState::Unlocked => 1,
            BlPartUiState::Unknown => 3,
            BlPartUiState::NotEncrypted => 1,
            BlPartUiState::NoLetter => 0,
        }
    }
}

pub fn part_ui_state(
    part: &BlPart,
    disk_ui: BlDiskUiState,
    env: RuntimeEnv,
    unlocked_vols: &[char],
) -> BlPartUiState {
    if part.letter.is_none() || part.volume.is_none() {
        return BlPartUiState::NoLetter;
    }
    if matches!(
        disk_ui,
        BlDiskUiState::Unknown | BlDiskUiState::ComponentUnavailable
    ) {
        return BlPartUiState::Unknown;
    }
    let Some(v) = part.volume.as_ref() else {
        return BlPartUiState::NoLetter;
    };
    match &v.status {
        VolumeStatus::NotEncrypted => {
            if !v.is_confirmed_decrypted() {
                BlPartUiState::Unknown
            } else if part
                .letter()
                .is_some_and(|c| unlocked_vols.contains(&c))
            {
                BlPartUiState::Unlocked
            } else {
                BlPartUiState::NotEncrypted
            }
        }
        VolumeStatus::Locked => BlPartUiState::Locked,
        VolumeStatus::EncryptedAccessible => {
            if env == RuntimeEnv::Desktop && (part.current || part.is_system) {
                BlPartUiState::SystemRunning
            } else {
                BlPartUiState::EncryptedAccessible
            }
        }
        VolumeStatus::Decrypting { .. } => BlPartUiState::Decrypting,
        VolumeStatus::Encrypting { .. } => BlPartUiState::Encrypting,
        VolumeStatus::Unknown { .. } | VolumeStatus::ComponentUnavailable { .. } => {
            BlPartUiState::Unknown
        }
    }
}

fn bus_label(bus: BusKind) -> &'static str {
    match bus {
        BusKind::Nvme => "NVMe",
        BusKind::Sata => "SATA",
        BusKind::Usb => "USB",
        BusKind::Virtual => "虚拟磁盘",
        BusKind::Other => "磁盘",
    }
}

fn media_label(media: Media) -> &'static str {
    match media {
        Media::Ssd => "SSD",
        Media::Hdd => "HDD",
        Media::Unknown => "存储",
    }
}

fn clean_fs(fs: Option<&str>) -> String {
    let s = fs.unwrap_or("").trim();
    if s.is_empty() || s == "—" {
        "—".to_string()
    } else {
        match s.to_ascii_lowercase().as_str() {
            "ntfs" => "NTFS".to_string(),
            "exfat" => "exFAT".to_string(),
            "fat32" => "FAT32".to_string(),
            _ => s.to_string(),
        }
    }
}

fn part_from_hw(p: &palingenesis_core::hw::PartInfo, volume: Option<VolumeInfo>) -> BlPart {
    let letter = p.letter.map(|c| c.to_ascii_uppercase());
    BlPart {
        number: p.number,
        size: p.size,
        letter,
        label: p.label.clone().unwrap_or_default(),
        fs: clean_fs(p.fs.as_deref()),
        is_system: p.kind == PartKind::System || p.current,
        current: p.current,
        kind: p.kind,
        volume,
    }
}

/// 把硬件磁盘布局与 core 的卷状态合并成 UI 模型。纯函数，可在测试中直接调用。
pub fn build_disks(
    hw_disks: Vec<DiskInfo>,
    volumes: Vec<VolumeInfo>,
    env: RuntimeEnv,
    component_error: Option<&BitLockerError>,
) -> Vec<BlDisk> {
    let mut by_letter: std::collections::BTreeMap<char, VolumeInfo> = std::collections::BTreeMap::new();
    for v in &volumes {
        if let Some(l) = v.id.drive_letter {
            by_letter.insert(l.to_ascii_uppercase(), v.clone());
        }
    }
    let mut used: Vec<char> = Vec::new();
    let mut out: Vec<BlDisk> = Vec::new();
    let mut max_index: i64 = -1;

    if let Some(err) = component_error {
        for d in hw_disks {
            max_index = max_index.max(d.index as i64);
            if env == RuntimeEnv::WinPe
                && d.parts
                    .iter()
                    .any(|p| p.letter.is_some_and(|c| c.eq_ignore_ascii_case(&'X')))
            {
                continue;
            }
            let parts: Vec<BlPart> = d
                .parts
                .iter()
                .map(|p| {
                    let volume = p.letter.map(|c| {
                        let l = c.to_ascii_uppercase();
                        VolumeInfo::component_unavailable(
                            VolumeId::from_letter(l),
                            env,
                            err.message.clone(),
                        )
                    });
                    part_from_hw(p, volume)
                })
                .collect();
            let mut disk = BlDisk {
                index: d.index,
                model: d.model.unwrap_or_default(),
                size: d.size,
                bus: bus_label(d.bus).to_string(),
                media: media_label(d.media).to_string(),
                parts,
                state: DiskState::ComponentUnavailable,
            };
            disk.recompute();
            out.push(disk);
        }
        out.sort_by_key(|d| d.index);
        return out;
    }

    for d in hw_disks {
        max_index = max_index.max(d.index as i64);
        if env == RuntimeEnv::WinPe
            && d.parts
                .iter()
                .any(|p| p.letter.is_some_and(|c| c.eq_ignore_ascii_case(&'X')))
        {
            continue;
        }
        let mut parts = Vec::new();
        for p in &d.parts {
            let volume = p.letter.map(|c| {
                let l = c.to_ascii_uppercase();
                used.push(l);
                by_letter.get(&l).cloned().unwrap_or_else(|| {
                    VolumeInfo::unknown(
                        VolumeId::from_letter(l),
                        env,
                        "未找到该分区的 BitLocker 状态",
                    )
                })
            });
            parts.push(part_from_hw(p, volume));
        }
        let mut disk = BlDisk {
            index: d.index,
            model: d.model.unwrap_or_default(),
            size: d.size,
            bus: bus_label(d.bus).to_string(),
            media: media_label(d.media).to_string(),
            parts,
            state: DiskState::NotEncrypted,
        };
        disk.recompute();
        out.push(disk);
    }

    // 硬件布局里没出现的卷（例如探测失败 / 无盘符映射）也不能丢：单独成合成磁盘展示。
    let leftovers: Vec<VolumeInfo> = volumes
        .into_iter()
        .filter(|v| {
            v.id.drive_letter
                .map(|c| !used.contains(&c.to_ascii_uppercase()))
                .unwrap_or(true)
        })
        .collect();
    if !leftovers.is_empty() {
        let mut groups: std::collections::BTreeMap<u32, Vec<VolumeInfo>> =
            std::collections::BTreeMap::new();
        for v in leftovers {
            let key = v.id.disk_index.unwrap_or(u32::MAX);
            groups.entry(key).or_default().push(v);
        }
        for (key, vols) in groups {
            let idx = if key == u32::MAX {
                (max_index + 1).max(0) as u32
            } else {
                key
            };
            max_index = max_index.max(idx as i64);
            let parts = vols
                .into_iter()
                .enumerate()
                .map(|(i, v)| {
                    let letter = v.id.drive_letter.map(|c| c.to_ascii_uppercase());
                    BlPart {
                        number: (i + 1) as u32,
                        size: 0,
                        letter,
                        label: v.id.label.clone().unwrap_or_default(),
                        fs: "—".to_string(),
                        is_system: letter == Some('C') && env == RuntimeEnv::Desktop,
                        current: false,
                        kind: PartKind::Data,
                        volume: Some(v),
                    }
                })
                .collect();
            let mut disk = BlDisk {
                index: idx,
                model: String::new(),
                size: 0,
                bus: "磁盘".to_string(),
                media: "存储".to_string(),
                parts,
                state: DiskState::NotEncrypted,
            };
            disk.recompute();
            out.push(disk);
        }
    }
    out.sort_by_key(|d| d.index);
    out
}

// ============================================================================
// core 后端抽象（生产环境只走 palingenesis_core::bitlocker，测试可注入 mock）
// ============================================================================

pub trait BlBackend: Send + Sync {
    fn components_available(&self, env: RuntimeEnv) -> Result<(), BitLockerError>;
    fn enumerate_volumes(&self, env: RuntimeEnv) -> Result<Vec<VolumeInfo>, BitLockerError>;
    fn probe_disks(&self) -> Vec<DiskInfo>;
    /// 当前进程是否具备读取物理磁盘所需权限。测试默认放行。
    fn has_disk_access(&self) -> bool {
        true
    }
    fn query_volume(&self, env: RuntimeEnv, id: &VolumeId) -> VolumeInfo;
    fn unlock_direct(&self, env: RuntimeEnv, id: &VolumeId) -> Result<VolumeInfo, BitLockerError>;
    fn unlock_with_credential(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
        cred: &ValidatedCredential,
    ) -> Result<VolumeInfo, BitLockerError>;
    fn start_decrypt(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<DecryptProgress, BitLockerError>;
    fn query_progress(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<DecryptProgress, BitLockerError>;
    fn verify_decrypted(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<VolumeInfo, BitLockerError>;
}

pub struct CoreBlBackend;

impl BlBackend for CoreBlBackend {
    fn components_available(&self, env: RuntimeEnv) -> Result<(), BitLockerError> {
        bitlocker::components_available(env)
    }
    fn enumerate_volumes(&self, env: RuntimeEnv) -> Result<Vec<VolumeInfo>, BitLockerError> {
        bitlocker::enumerate_volumes(env)
    }
    fn probe_disks(&self) -> Vec<DiskInfo> {
        palingenesis_core::hw::probe_disks_only().0
    }
    fn has_disk_access(&self) -> bool {
        palingenesis_core::is_admin()
    }
    fn query_volume(&self, env: RuntimeEnv, id: &VolumeId) -> VolumeInfo {
        bitlocker::query_volume(env, id)
    }
    fn unlock_direct(&self, env: RuntimeEnv, id: &VolumeId) -> Result<VolumeInfo, BitLockerError> {
        bitlocker::unlock_volume_direct(env, id)
    }
    fn unlock_with_credential(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
        cred: &ValidatedCredential,
    ) -> Result<VolumeInfo, BitLockerError> {
        bitlocker::unlock_volume(env, id, cred)
    }
    fn start_decrypt(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<DecryptProgress, BitLockerError> {
        bitlocker::start_disable_protection_and_decrypt(env, id)
    }
    fn query_progress(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<DecryptProgress, BitLockerError> {
        bitlocker::query_decrypt_progress(env, id)
    }
    fn verify_decrypted(
        &self,
        env: RuntimeEnv,
        id: &VolumeId,
    ) -> Result<VolumeInfo, BitLockerError> {
        bitlocker::verify_fully_decrypted(env, id)
    }
}

// ============================================================================
// 凭证本地校验（直接调用 core 的校验 / .bek 解析实现）
// ============================================================================

pub fn validate_credential_local(
    tab: BlCredTab,
    recovery: &str,
    password: &str,
    bek_path: &str,
) -> Result<ValidatedCredential, BlErrorView> {
    match tab {
        BlCredTab::Recovery => bitlocker::validate_recovery_password(recovery)
            .map_err(|e| BlErrorView::from_core(&e, Some(tab), RuntimeEnv::Desktop)),
        BlCredTab::Password => bitlocker::validate_bitlocker_password(password)
            .map_err(|e| BlErrorView::from_core(&e, Some(tab), RuntimeEnv::Desktop)),
        BlCredTab::Bek => {
            let path = std::path::Path::new(bek_path.trim());
            bitlocker::read_bek_file(path)
                .map(ValidatedCredential::ExternalKey)
                .map_err(|e| BlErrorView::from_core(&e, Some(tab), RuntimeEnv::Desktop))
        }
    }
}

pub fn format_recovery_digits(digits: &str) -> String {
    let clean: String = digits.chars().filter(|c| c.is_ascii_digit()).take(48).collect();
    let mut out = String::with_capacity(clean.len() + clean.len() / 6);
    for (i, ch) in clean.chars().enumerate() {
        if i > 0 && i % 6 == 0 {
            out.push('-');
        }
        out.push(ch);
    }
    out
}

// ============================================================================
// 凭证弹窗 / 操作进度模型
// ============================================================================

#[derive(Clone)]
pub struct BlModal {
    pub disk: u32,
    pub tab: BlCredTab,
    pub recovery: String,
    pub password: String,
    pub show_password: bool,
    pub bek_path: String,
    pub busy: bool,
    pub error: Option<BlErrorView>,
    pub tpm_only: bool,
    pub fail_count: u8,
    pub lockout_until: Option<Instant>,
}

impl BlModal {
    pub fn new(disk: u32, tpm_only: bool) -> Self {
        Self {
            disk,
            tab: BlCredTab::Recovery,
            recovery: String::new(),
            password: String::new(),
            show_password: false,
            bek_path: String::new(),
            busy: false,
            error: None,
            tpm_only,
            fail_count: 0,
            lockout_until: None,
        }
    }

    pub fn recovery_digits(&self) -> String {
        self.recovery
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(48)
            .collect()
    }

    pub fn password_len(&self) -> usize {
        self.password.chars().count()
    }

    pub fn lockout_active(&self) -> bool {
        self.lockout_until
            .is_some_and(|t| Instant::now() < t)
    }

    fn clear_inputs(&mut self) {
        self.recovery.clear();
        self.password.clear();
        self.bek_path.clear();
        self.show_password = false;
        self.error = None;
        self.fail_count = 0;
        self.lockout_until = None;
        self.busy = false;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlTargetInfo {
    pub id: VolumeId,
    pub letter: Option<char>,
    pub name: String,
    pub size: u64,
    pub is_system: bool,
}

impl BlTargetInfo {
    pub fn label(&self) -> String {
        match self.letter {
            Some(c) => format!("{}:", c.to_ascii_uppercase()),
            None => self.id.display_name(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum BlOpOutcome {
    Running,
    CredRejected(BlErrorView),
    Failed {
        error: BlErrorView,
        final_volumes: Vec<VolumeInfo>,
    },
    Done {
        error: Option<BlErrorView>,
        final_volumes: Vec<VolumeInfo>,
    },
}

#[derive(Clone, Debug)]
pub struct BlOpLive {
    pub phase: u8,
    pub pct: u8,
    pub phase_done: [bool; 4],
    pub outcome: BlOpOutcome,
    /// 凭证弹窗阶段（校验 / 解锁中），进入进度页后置 false。
    pub modal_stage: bool,
}

impl Default for BlOpLive {
    fn default() -> Self {
        Self {
            phase: 0,
            pct: 0,
            phase_done: [false; 4],
            outcome: BlOpOutcome::Running,
            modal_stage: false,
        }
    }
}

pub struct BlOpHandle {
    pub disk: u32,
    pub env: RuntimeEnv,
    pub live: Arc<Mutex<BlOpLive>>,
    pub targets: Vec<BlTargetInfo>,
    pub skipped: Vec<BlTargetInfo>,
    pub protectors: String,
    pub modal_stage: bool,
    pub progress_open: bool,
}

impl BlOpHandle {
    pub fn live_snapshot(&self) -> BlOpLive {
        self.live
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| BlOpLive::default())
    }
}

pub struct BlLoadOut {
    pub gen: u32,
    pub disks: Vec<BlDisk>,
    pub env_issue: Option<String>,
    pub needs_admin: bool,
}

pub struct BitLockerUi {
    pub open: bool,
    pub env: RuntimeEnv,
    pub loading: bool,
    pub load_gen: u32,
    pub load_gen_atomic: Arc<AtomicU32>,
    pub load_out: Arc<Mutex<Option<BlLoadOut>>>,
    pub disks: Vec<BlDisk>,
    pub selected: Option<u32>,
    pub env_issue: Option<String>,
    pub needs_admin: bool,
    pub unlocked_disks: Vec<u32>,
    pub unlocked_vols: Vec<char>,
    pub modal: Option<BlModal>,
    pub op: Option<BlOpHandle>,
    pub direct_error: Option<(u32, BlErrorView)>,
    pub success_note: Option<(u32, String)>,
    pub backend: Arc<dyn BlBackend>,
    pub tab_scroll: i32,
    pub tabs_rect: Option<RECT>,
    pub tabs_max: i32,
    pub sub_elem_range: Option<(usize, usize)>,
    pub modal_rect: Option<RECT>,
    pub modal_elem_start: Option<usize>,
    pub modal_scroll_rect: Option<RECT>,
    pub last_refresh: Option<Instant>,
}

impl BitLockerUi {
    pub fn new(env: RuntimeEnv) -> Self {
        Self::with_backend(env, Arc::new(CoreBlBackend))
    }

    pub fn with_backend(env: RuntimeEnv, backend: Arc<dyn BlBackend>) -> Self {
        Self {
            open: false,
            env,
            loading: false,
            load_gen: 0,
            load_gen_atomic: Arc::new(AtomicU32::new(0)),
            load_out: Arc::new(Mutex::new(None)),
            disks: Vec::new(),
            selected: None,
            env_issue: None,
            needs_admin: false,
            unlocked_disks: Vec::new(),
            unlocked_vols: Vec::new(),
            modal: None,
            op: None,
            direct_error: None,
            success_note: None,
            backend,
            tab_scroll: 0,
            tabs_rect: None,
            tabs_max: 0,
            sub_elem_range: None,
            modal_rect: None,
            modal_elem_start: None,
            modal_scroll_rect: None,
            last_refresh: None,
        }
    }
}

// ============================================================================
// 详情 / 弹窗文案（纯函数，安全 fail-closed）
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlDetailInfo {
    pub pill: &'static str,
    pub pill_kind: u8,
    pub note_kind: u8,
    pub note_title: String,
    pub note_body: String,
    pub hint: String,
    pub rows: Vec<(&'static str, String)>,
}

fn letter_of(id: &VolumeId) -> Option<char> {
    id.drive_letter.map(|c| c.to_ascii_uppercase())
}

fn labels_for_ids(_disk: &BlDisk, ids: &[VolumeId]) -> Vec<String> {
    ids.iter()
        .map(|id| match letter_of(id) {
            Some(c) => format!("{c}:"),
            None => id.display_name(),
        })
        .collect()
}

fn protected_vols(disk: &BlDisk) -> Vec<&VolumeInfo> {
    disk.parts
        .iter()
        .filter_map(|p| p.volume.as_ref())
        .filter(|v| !v.is_confirmed_decrypted())
        .collect()
}

pub fn protectors_summary(disk: &BlDisk, env: RuntimeEnv) -> String {
    let vols = protected_vols(disk);
    if vols.is_empty() {
        return "无".to_string();
    }
    if vols.iter().all(|v| v.protectors.is_tpm_only()) {
        return if env == RuntimeEnv::WinPe {
            "仅 TPM（WinPE 不可用）".to_string()
        } else {
            "仅 TPM".to_string()
        };
    }
    let mut parts: Vec<&str> = Vec::new();
    if vols.iter().any(|v| v.protectors.has_recovery_password()) {
        parts.push("恢复密码");
    }
    if vols.iter().any(|v| v.protectors.has_bitlocker_password()) {
        parts.push("BitLocker 密码");
    }
    if vols.iter().any(|v| v.protectors.has_external_key()) {
        parts.push(".bek 外部密钥");
    }
    if vols.iter().any(|v| v.protectors.has_tpm()) {
        parts.push("TPM");
    }
    if parts.is_empty() {
        "未知（保护器读取失败）".to_string()
    } else {
        parts.join(" · ")
    }
}

fn readfail_body(disk: &BlDisk, env: RuntimeEnv) -> String {
    let enc = disk.enc_parts_labels(&[]);
    if env == RuntimeEnv::WinPe {
        format!(
            "WinPE 读不到磁盘 {} 上 {} 的 BitLocker 状态。在状态未知的情况下，本工具不会猜测为已解锁，也不会尝试解锁。请检查磁盘连接，以及当前 PE 是否带有 BitLocker 组件，然后点击「重新检测」。",
            disk.index, enc
        )
    } else {
        format!(
            "无法读取磁盘 {} 上 {} 的 BitLocker 状态。在状态未知的情况下，本工具不会猜测为已解锁，也不会尝试解锁。请确认磁盘已连接且 BitLocker 服务正常，然后点击「重新检测」。",
            disk.index, enc
        )
    }
}

pub fn detail_info(
    disk: &BlDisk,
    env: RuntimeEnv,
    ui: BlDiskUiState,
    unlocked_vols: &[char],
    success_note: Option<&str>,
) -> BlDetailInfo {
    let enc_labels = disk.enc_parts_labels(unlocked_vols);
    let all_labels = disk.all_parts_labels();
    match ui {
        BlDiskUiState::ComponentUnavailable => BlDetailInfo {
            pill: "环境不支持",
            pill_kind: 3,
            note_kind: 3,
            note_title: if env == RuntimeEnv::WinPe {
                "这个 WinPE 缺少 BitLocker 组件，读不到状态也无法解锁".to_string()
            } else {
                "BitLocker 组件不可用，读不到状态也无法解锁".to_string()
            },
            note_body: if env == RuntimeEnv::WinPe {
                "当前 WinPE 镜像里没有 BitLocker 所需的 FVE API / manage-bde，所以读不到磁盘状态，也不能执行解锁。请换用支持 BitLocker 的 Palingenesis PE，也可以回到 Windows 里处理，或者把镜像和驱动改放到 D:。".to_string()
            } else {
                "当前系统无法加载 BitLocker 所需的 FVE API，所以读不到磁盘状态，也不能执行解锁。请确认系统 BitLocker 服务正常后重试。".to_string()
            },
            hint: if env == RuntimeEnv::WinPe {
                "不会尝试解锁，避免误报成功，请更换支持 BitLocker 的 PE 后重试。".to_string()
            } else {
                "不会尝试解锁，避免误报成功，请修复系统 BitLocker 组件后重试。".to_string()
            },
            rows: vec![
                (
                    "当前环境",
                    if env == RuntimeEnv::WinPe {
                        "WinPE 缺少 BitLocker 组件（FVE API / manage-bde）".to_string()
                    } else {
                        "系统 BitLocker 组件 / API 不可用".to_string()
                    },
                ),
                ("分区状态", format!("{enc_labels}：状态未知，无法读取")),
                (
                    "能否解锁",
                    "不能。当前环境不显示解锁入口，也不会尝试解锁".to_string(),
                ),
            ],
        },
        BlDiskUiState::Unknown => BlDetailInfo {
            pill: "状态读取失败",
            pill_kind: 3,
            note_kind: 3,
            note_title: format!(
                "{}无法读取磁盘 {} 的 BitLocker 状态",
                if env == RuntimeEnv::WinPe {
                    "WinPE "
                } else {
                    ""
                },
                disk.index
            ),
            note_body: readfail_body(disk, env),
            hint: "读取失败期间不会显示解锁按钮，请先点击「重新检测」，确认状态后再解锁。"
                .to_string(),
            rows: vec![
                ("当前状态", "无法读取这块磁盘的 BitLocker 状态".to_string()),
                ("涉及分区", format!("{enc_labels}：状态未知")),
                (
                    "能否解锁",
                    "不能。状态读取失败时不会猜测为已解锁，也不会尝试解锁".to_string(),
                ),
            ],
        },
        BlDiskUiState::Unlocked => {
            let mut body = if env == RuntimeEnv::WinPe {
                format!(
                    "磁盘 {} 的 {} 已经关闭 BitLocker 保护并完整解密，文件没有删除。重启或下次进入 WinPE 后仍保持未加密，不会自动重新加密，以后需要保护时，请在 Windows 中手动重新启用 BitLocker。",
                    disk.index, enc_labels
                )
            } else {
                format!(
                    "磁盘 {} 的 {} 已经关闭 BitLocker 保护并完整解密，文件没有删除。重启电脑或进入 WinPE 后仍保持未加密，不会自动重新加密，以后需要保护时，请在 Windows 中手动重新启用 BitLocker。",
                    disk.index, enc_labels
                )
            };
            if let Some(note) = success_note {
                if !note.trim().is_empty() {
                    body.push(' ');
                    body.push_str(note);
                }
            }
            BlDetailInfo {
                pill: "已解锁",
                pill_kind: 1,
                note_kind: 1,
                note_title: "磁盘已解锁：BitLocker 已关闭，文件都保留".to_string(),
                note_body: body,
                hint: "解锁后这个工具不会再把这块磁盘锁上，需要重新加密时，请在 Windows 中手动开启 BitLocker。".to_string(),
                rows: vec![
                    ("当前状态", "BitLocker 已关闭，这块磁盘已经完整解密".to_string()),
                    (
                        "重启或进入 PE 后",
                        "仍然保持未加密，不会自动重新加密".to_string(),
                    ),
                    (
                        "以后要重新加密",
                        "请在 Windows 中手动重新启用 BitLocker，这个工具不会重新锁定磁盘".to_string(),
                    ),
                ],
            }
        }
        BlDiskUiState::NotEncrypted => BlDetailInfo {
            pill: "未加密",
            pill_kind: 1,
            note_kind: 1,
            note_title: "磁盘未加密，不需要解锁".to_string(),
            note_body: format!(
                "磁盘 {} 没有启用 BitLocker，{} 都可以直接访问和使用，不需要输入凭证，也没有解锁进度。",
                disk.index, all_labels
            ),
            hint: "没有需要解锁的分区，可以直接使用这块磁盘，或到「磁盘分区」里管理分区。".to_string(),
            rows: vec![
                (
                    "当前状态",
                    "这块磁盘没有启用 BitLocker，分区没有加密".to_string(),
                ),
                ("能否直接使用", format!("{all_labels} 可以直接访问和使用")),
                (
                    "需要解锁吗",
                    "不需要。没有加密分区，所以没有解锁按钮，也没有解锁步骤".to_string(),
                ),
            ],
        },
        BlDiskUiState::PartialLocked => {
            let (affected, skipped) = match disk.plan(env) {
                DiskUnlockPlanResult::Ready(p) => (p.targets, p.skipped),
                _ => (
                    disk.parts
                        .iter()
                        .filter_map(|p| {
                            p.volume
                                .as_ref()
                                .filter(|v| !v.is_confirmed_decrypted())
                                .map(|v| v.id.clone())
                        })
                        .collect(),
                    Vec::new(),
                ),
            };
            let act = labels_for_ids(disk, &affected).join("、");
            let settled = labels_for_ids(disk, &skipped).join("、");
            let unlocked_vols_set: Vec<String> = skipped
                .iter()
                .filter_map(|id| letter_of(id))
                .filter(|c| unlocked_vols.contains(c))
                .map(|c| format!("{c}:"))
                .collect();
            let plain_vols_set: Vec<String> = skipped
                .iter()
                .filter_map(|id| letter_of(id))
                .filter(|c| !unlocked_vols.contains(c))
                .map(|c| format!("{c}:"))
                .collect();
            let keep_desc = [
                if !unlocked_vols_set.is_empty() {
                    format!("{} 已解锁（BitLocker 已关闭）", unlocked_vols_set.join("、"))
                } else {
                    String::new()
                },
                if !plain_vols_set.is_empty() {
                    format!("{} 未加密", plain_vols_set.join("、"))
                } else {
                    String::new()
                },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("、");
            let affected_vols: Vec<&VolumeInfo> = disk
                .parts
                .iter()
                .filter_map(|p| p.volume.as_ref())
                .filter(|v| affected.iter().any(|id| same_volume(&v.id, id)))
                .collect();
            let has_session = affected_vols
                .iter()
                .any(|v| matches!(v.status, VolumeStatus::EncryptedAccessible));
            let has_running_system = env == RuntimeEnv::Desktop
                && disk.parts.iter().any(|p| {
                    (p.current || p.is_system)
                        && p.volume.as_ref().is_some_and(|v| {
                            matches!(v.status, VolumeStatus::EncryptedAccessible)
                        })
                });
            let settled_text = if settled.is_empty() {
                "没有已解锁或未加密的分区".to_string()
            } else {
                format!("{settled}：已经解锁或未加密，这次不会再处理")
            };
            let (note_title, note_body, hint) = if has_running_system {
                (
                    format!(
                        "磁盘 {} 部分锁定：{} 能访问，但 BitLocker 保护还开着",
                        disk.index,
                        if act.is_empty() { "系统分区" } else { &act }
                    ),
                    format!(
                        "{} 是当前正在运行的 Windows 系统盘，所以现在可以访问，但它仍然受 BitLocker 保护，其余受保护分区目前处于锁定状态，无法访问。解锁磁盘 {} 会同时关闭 {} 的 BitLocker 保护并完整解密，不会跳过能访问的分区，也不会重新加密。解锁完成后重启或进入 PE 仍保持未加密。",
                        if act.is_empty() { "系统分区" } else { &act },
                        disk.index,
                        if act.is_empty() { "全部分区" } else { &act }
                    ),
                    format!(
                        "点击「解锁磁盘 {}」会同时处理 {}，包括现在能访问的分区，文件会保留。",
                        disk.index,
                        if act.is_empty() { "全部分区" } else { &act }
                    ),
                )
            } else if has_session {
                (
                    "部分分区只是临时可访问，BitLocker 保护还开着".to_string(),
                    format!(
                        "磁盘 {} 目前是部分锁定：{} 仍受 BitLocker 保护，其中能访问的分区只是本次运行期间临时解锁，并没有真正关闭 BitLocker。解锁会关闭 {} 的 BitLocker 保护并完整解密，不会只保留临时解锁状态，完成后重启或进入 PE 仍保持未加密。",
                        disk.index, act, act
                    ),
                    format!(
                        "点击「解锁磁盘 {}」会处理 {}，包括目前只是临时可访问的分区。",
                        disk.index, act
                    ),
                )
            } else if !settled.is_empty() {
                (
                    if !plain_vols_set.is_empty() && unlocked_vols_set.is_empty() {
                        "磁盘部分锁定：未加密的分区不受影响".to_string()
                    } else {
                        "磁盘部分锁定：只解锁还锁着的分区".to_string()
                    },
                    format!(
                        "磁盘 {} 目前是部分锁定：{}，{} 仍被 BitLocker 锁定。解锁只会处理还锁着的 {}，{} 会保持原样，不会被重新解锁，也不会被重新加密。解锁完成后重启或进入 PE 仍保持未加密。",
                        disk.index, keep_desc, act, act, settled
                    ),
                    format!(
                        "点击「解锁磁盘 {}」只处理 {}，{} 保持原样。",
                        disk.index, act, settled
                    ),
                )
            } else {
                (
                    "磁盘部分锁定".to_string(),
                    format!(
                        "磁盘 {} 目前是部分锁定：{} 仍受 BitLocker 保护。解锁会关闭这些分区的保护并完整解密。",
                        disk.index, act
                    ),
                    format!("点击「解锁磁盘 {}」处理仍受保护的分区。", disk.index),
                )
            };
            BlDetailInfo {
                pill: "部分锁定",
                pill_kind: 2,
                note_kind: 2,
                note_title,
                note_body,
                hint,
                rows: vec![
                    ("当前保护方式", protectors_summary(disk, env)),
                    (
                        "这次会解锁",
                        if act.is_empty() {
                            "没有需要处理的分区".to_string()
                        } else {
                            format!("{}（共 {} 个分区）", act, affected.len())
                        },
                    ),
                    ("保持原样", settled_text),
                ],
            }
        }
        BlDiskUiState::Locked | BlDiskUiState::TpmOnly => {
            let tpm_only = disk.tpm_only_targets(env);
            let prot = protectors_summary(disk, env);
            let (note_title, note_body, hint) = if tpm_only {
                (
                    if env == RuntimeEnv::WinPe {
                        "这块磁盘只启用了 TPM 保护，WinPE 无法解锁".to_string()
                    } else {
                        "这块磁盘只启用了 TPM 保护，没有其他解锁凭证".to_string()
                    },
                    if env == RuntimeEnv::WinPe {
                        format!(
                            "WinPE 不能使用 TPM，这块磁盘也没有恢复密码、BitLocker 密码或 .bek 外部密钥可用。提交任何凭证都会返回错误 0x80310035。请回到 Windows 为磁盘添加恢复密码或外部密钥，或者把镜像和驱动改放到 D:。"
                        )
                    } else {
                        "这块磁盘只启用了 TPM 保护，没有设置恢复密码、BitLocker 密码或 .bek 外部密钥。在桌面 Windows 中可以直接解锁，不需要输入凭证，解锁后会关闭 BitLocker 保护并完整解密，重启或进入 WinPE 仍保持未加密。但进入 WinPE 后无法用 TPM 解锁。".to_string()
                    },
                    if env == RuntimeEnv::WinPe {
                        "WinPE 中无法解锁这块磁盘，请回到 Windows 处理，或把镜像/驱动改放到 D:。".to_string()
                    } else {
                        format!(
                            "点击「解锁磁盘 {}」可以直接解锁，如果改用凭证解锁，会提示没有可用的解锁保护器（0x80310035）。",
                            disk.index
                        )
                    },
                )
            } else if env == RuntimeEnv::WinPe && disk.index == 0 {
                (
                    "整块磁盘已锁定".to_string(),
                    "WinPE 中 C: 不是正在运行的系统盘，所以磁盘 0 上的 C:、D: 都被 BitLocker 锁定，暂时无法访问。输入凭证并解锁后，会关闭这两个分区的 BitLocker 保护并完整解密，文件不会删除，重启或再次进入 WinPE 仍保持未加密。".to_string(),
                    "点击「解锁磁盘 0」并输入凭证，一次解锁 C:、D: 两个分区。".to_string(),
                )
            } else if env == RuntimeEnv::Desktop && disk.index == 0 {
                (
                    "整块磁盘已锁定".to_string(),
                    "磁盘 0 上的 C:、D: 都受 BitLocker 保护：C: 因为是当前系统盘所以现在可以访问，但保护仍然开着，D: 目前锁定，无法访问。桌面可以直接解锁，不需要输入凭证，解锁后会关闭 C:、D: 的保护并完整解密，文件不会删除，之后不再受 BitLocker 保护，重启或进入 PE 仍保持未加密。".to_string(),
                    "点击「解锁磁盘 0」会同时处理 C: 和 D:，不会跳过现在能访问的 C:，也不会重新加密。".to_string(),
                )
            } else if env == RuntimeEnv::Desktop {
                (
                    "整块磁盘已锁定".to_string(),
                    format!(
                        "磁盘 {} 上的 BitLocker 加密分区（{}）目前被锁定，无法访问。桌面可以直接解锁，不需要输入凭证，解锁后会关闭 BitLocker 保护并完整解密，文件不会删除，之后不再受 BitLocker 保护，重启或进入 PE 仍保持未加密。",
                        disk.index, enc_labels
                    ),
                    format!(
                        "点击「解锁磁盘 {}」会一次解锁 {}，不需要凭证。",
                        disk.index, enc_labels
                    ),
                )
            } else {
                (
                    "整块磁盘已锁定".to_string(),
                    format!(
                        "磁盘 {} 上的 BitLocker 加密分区（{}）目前被锁定，无法访问。在 WinPE 中需要先验证凭证（恢复密码、BitLocker 密码或 .bek 外部密钥，三选一），验证通过后会关闭 BitLocker 保护并完整解密，文件不会删除，重启或再次进入 WinPE 仍保持未加密。",
                        disk.index, enc_labels
                    ),
                    format!(
                        "点击「解锁磁盘 {}」并输入凭证，一次解锁 {}。",
                        disk.index, enc_labels
                    ),
                )
            };
            BlDetailInfo {
                pill: "已锁定",
                pill_kind: 2,
                note_kind: 2,
                note_title,
                note_body,
                hint,
                rows: vec![
                    ("当前保护方式", prot),
                    (
                        "解锁方式",
                        if env == RuntimeEnv::WinPe {
                            "需要凭证：恢复密码、BitLocker 密码或 .bek 外部密钥，三选一".to_string()
                        } else {
                            "不需要凭证：在桌面直接解锁，如果直接解锁失败，可以改用凭证解锁".to_string()
                        },
                    ),
                    (
                        "解锁后会怎样",
                        "关闭 BitLocker 保护并完整解密全部分区，文件不会删除，以后重启或进入 PE 仍保持未加密".to_string(),
                    ),
                ],
            }
        }
        BlDiskUiState::Decrypting | BlDiskUiState::Encrypting => BlDetailInfo {
            pill: ui.pill(),
            pill_kind: 4,
            note_kind: 4,
            note_title: if ui == BlDiskUiState::Decrypting {
                "磁盘仍在解密中".to_string()
            } else {
                "磁盘仍在加密中".to_string()
            },
            note_body: if ui == BlDiskUiState::Decrypting {
                format!(
                    "磁盘 {} 的 BitLocker 转换尚未完成，当前不会被标记为已解锁。继续解锁会关闭保护并完整解密剩余分区。",
                    disk.index
                )
            } else {
                format!(
                    "磁盘 {} 正在加密，尚未完成。解锁会关闭保护并完整解密该磁盘的加密分区。",
                    disk.index
                )
            },
            hint: format!("点击「继续解锁磁盘 {}」继续处理剩余分区。", disk.index),
            rows: vec![
                ("当前保护方式", protectors_summary(disk, env)),
                ("当前状态", "BitLocker 转换尚未完成".to_string()),
                (
                    "能否算已解锁",
                    "不能。完成前不会标记为已解锁".to_string(),
                ),
            ],
        },
    }
}

pub fn modal_subtitle(
    disk: &BlDisk,
    env: RuntimeEnv,
    tpm_only: bool,
    unlocked_vols: &[char],
) -> String {
    let sub = disk.sub();
    if tpm_only {
        return if env == RuntimeEnv::WinPe {
            format!(
                "WinPE · 磁盘 {}（{}）。这块磁盘只启用了 TPM 保护，WinPE 不能用 TPM 解锁，也没有其他可用的凭证。",
                disk.index, sub
            )
        } else {
            format!(
                "桌面环境 · 磁盘 {}（{}）。这块磁盘只启用了 TPM 保护，没有其他可用的解锁凭证。",
                disk.index, sub
            )
        };
    }
    let (targets, skipped) = match disk.plan(env) {
        DiskUnlockPlanResult::Ready(p) => (p.targets, p.skipped),
        _ => (
            disk.parts
                .iter()
                .filter_map(|p| {
                    p.volume
                        .as_ref()
                        .filter(|v| !v.is_confirmed_decrypted())
                        .map(|v| v.id.clone())
                })
                .collect(),
            Vec::new(),
        ),
    };
    let parts = disk.enc_parts_labels(unlocked_vols);
    let act_l = {
        let l = labels_for_ids(disk, &targets).join("、");
        if l.is_empty() {
            parts.clone()
        } else {
            l
        }
    };
    let settled_l = labels_for_ids(disk, &skipped).join("、");
    let unlocked: Vec<String> = skipped
        .iter()
        .filter_map(|id| letter_of(id))
        .filter(|c| unlocked_vols.contains(c))
        .map(|c| format!("{c}:"))
        .collect();
    let plain: Vec<String> = skipped
        .iter()
        .filter_map(|id| letter_of(id))
        .filter(|c| !unlocked_vols.contains(c))
        .map(|c| format!("{c}:"))
        .collect();
    let keep_desc = [
        if !unlocked.is_empty() {
            format!("{} 已解锁（BitLocker 已关闭）", unlocked.join("、"))
        } else {
            String::new()
        },
        if !plain.is_empty() {
            format!("{} 未加密", plain.join("、"))
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("、");

    if env == RuntimeEnv::Desktop {
        if !settled_l.is_empty() && !targets.is_empty() {
            format!(
                "桌面环境 · 磁盘 {}（{}）。这块磁盘部分锁定：{}，这次不会再处理，下面只用凭证解锁仍锁定的 {}。验证通过后会关闭这些分区的 BitLocker 保护并完整解密，文件保留，重启或进入 PE 后仍保持未加密。",
                disk.index, sub, keep_desc, act_l
            )
        } else if disk.index == 0 {
            format!(
                "桌面环境 · 磁盘 0（{}）。这是直接解锁失败后的回退方式：输入这块磁盘可用的恢复密码、BitLocker 密码或 .bek，验证通过后会关闭 BitLocker 保护并完整解密 {}，文件保留，重启或进入 PE 后仍保持未加密。",
                sub, parts
            )
        } else {
            format!(
                "桌面环境 · 磁盘 {}（{}）。这是直接解锁失败后的回退方式：输入恢复密码、BitLocker 密码或 .bek，验证通过后会关闭这块磁盘的 BitLocker 保护并完整解密 {}，文件保留，重启或进入 PE 后仍保持未加密。",
                disk.index, sub, parts
            )
        }
    } else if !settled_l.is_empty() && !targets.is_empty() {
        format!(
            "WinPE · 磁盘 {}（{}）。这块磁盘部分锁定：{}，不会重复处理，这次仅对仍受保护的 {} 验证凭证并完成解锁，完成后重启或再次进入 WinPE 仍保持未加密。",
            disk.index, sub, keep_desc, act_l
        )
    } else if disk.index == 0 {
        format!(
            "WinPE · 磁盘 0（{}）。WinPE 中 C:、D: 都是锁定的，输入凭证并验证通过后，会关闭这两个分区的 BitLocker 保护并完整解密，文件保留，完成后重启或再次进入 WinPE 仍保持未加密。",
            sub
        )
    } else {
        format!(
            "WinPE · 磁盘 {}（{}）。输入恢复密码、BitLocker 密码或 .bek 并验证通过后，会关闭这块磁盘的 BitLocker 保护并完整解密 {}，文件保留，完成后重启或再次进入 WinPE 仍保持未加密。",
            disk.index, sub, parts
        )
    }
}

fn target_infos(disk: &BlDisk, ids: &[VolumeId]) -> Vec<BlTargetInfo> {
    ids.iter()
        .map(|id| {
            let part = disk.parts.iter().find(|p| {
                p.volume
                    .as_ref()
                    .is_some_and(|v| same_volume(&v.id, id))
            });
            BlTargetInfo {
                id: id.clone(),
                letter: letter_of(id).or_else(|| part.and_then(|p| p.letter())),
                name: part.map(|p| p.name()).unwrap_or_else(|| id.display_name()),
                size: part.map(|p| p.size).unwrap_or(0),
                is_system: part.is_some_and(|p| p.is_system || p.current),
            }
        })
        .collect()
}

// ============================================================================
// 整盘解锁 worker（直接解锁 / 凭证解锁共用，进度轮询真实 core 结果）
// ============================================================================

pub enum BlOpMode {
    Direct,
    Credential(ValidatedCredential),
}

enum RunState {
    Pending,
    Decrypting,
    Done,
    Failed(BlErrorView),
}

fn live_update(live: &Arc<Mutex<BlOpLive>>, f: impl FnOnce(&mut BlOpLive)) {
    if let Ok(mut g) = live.lock() {
        f(&mut g);
    }
}

fn query_all_volumes(
    backend: &dyn BlBackend,
    env: RuntimeEnv,
    all_ids: &[VolumeId],
    targets: &[VolumeId],
) -> Vec<VolumeInfo> {
    let ids: Vec<VolumeId> = if all_ids.is_empty() {
        targets.to_vec()
    } else {
        all_ids.to_vec()
    };
    ids.iter()
        .map(|id| backend.query_volume(env, id))
        .collect()
}

fn incomplete_view(id: &VolumeId, env: RuntimeEnv, detail: &str) -> BlErrorView {
    let err = BitLockerError::local(BitLockerErrorCode::OperationIncomplete)
        .with_message(format!("{}：{}", id.display_name(), detail));
    BlErrorView::from_core(&err, None, env)
}

fn combine_failure_view(
    successes: &[String],
    failures: &[(String, BlErrorView)],
    env: RuntimeEnv,
) -> BlErrorView {
    let _ = env;
    if successes.is_empty() && failures.len() == 1 {
        return failures[0].1.clone();
    }
    let first_code = failures.iter().find_map(|(_, v)| v.code.clone());
    let fail_text = failures
        .iter()
        .map(|(name, v)| format!("{name}：{}", v.body))
        .collect::<Vec<_>>()
        .join("。");
    if successes.is_empty() {
        BlErrorView {
            code: first_code,
            title: "解锁失败".to_string(),
            body: fail_text,
        }
    } else {
        let ok_text = format!("{} 已关闭保护并完整解密，不会回滚或重新加密", successes.join("、"));
        BlErrorView {
            code: first_code,
            title: "解锁部分失败".to_string(),
            body: format!(
                "{ok_text}。{fail_text}。磁盘保持「部分锁定」，重试只处理剩余锁定分区。"
            ),
        }
    }
}

/// 执行一次整盘解锁：先解锁仍锁定的分区，再关闭保护并开始解密，随后轮询进度、校验、刷新状态。
///
/// 所有成功判定都来自 `query_decrypt_progress().fully_decrypted` 与 `verify_fully_decrypted()`，
/// 任何未知 / 矛盾 / 未确认状态都不会被当作已解锁。
pub fn run_unlock_operation(
    backend: &dyn BlBackend,
    env: RuntimeEnv,
    targets: &[VolumeId],
    all_ids: &[VolumeId],
    mode: BlOpMode,
    live: &Arc<Mutex<BlOpLive>>,
    poll_interval: Duration,
) {
    let is_direct = matches!(mode, BlOpMode::Direct);
    let cred = match mode {
        BlOpMode::Direct => None,
        BlOpMode::Credential(c) => Some(c),
    };
    let cred_tab = cred.as_ref().map(|c| BlCredTab::from_kind(c.kind()));
    let mut runs: Vec<(VolumeId, RunState)> = targets
        .iter()
        .map(|id| (id.clone(), RunState::Pending))
        .collect();
    let n = runs.len().max(1) as u32;

    // 阶段 1a：先完成凭证 / 保护器校验与解锁。
    // 凭证模式下任何校验失败都直接回到弹窗错误，绝不先解密可访问分区。
    let mut pre_errors: Vec<(String, BlErrorView)> = Vec::new();
    let mut ready: Vec<usize> = Vec::new();
    for i in 0..runs.len() {
        live_update(live, |g| {
            g.phase = 0;
            g.pct = (4 * i as u32 / n) as u8;
        });
        let id = runs[i].0.clone();
        let before = backend.query_volume(env, &id);
        if before.is_confirmed_decrypted() {
            runs[i].1 = RunState::Done;
            continue;
        }
        if matches!(
            before.status,
            VolumeStatus::Unknown { .. } | VolumeStatus::ComponentUnavailable { .. }
        ) {
            let err = before
                .error
                .clone()
                .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown));
            let view = BlErrorView::from_core(&err, cred_tab, env);
            runs[i].1 = RunState::Failed(view.clone());
            if is_direct {
                pre_errors.push((id.display_name(), view));
                continue;
            }
            let fv = query_all_volumes(backend, env, all_ids, targets);
            live_update(live, |g| {
                g.outcome = BlOpOutcome::Failed {
                    error: view,
                    final_volumes: fv,
                };
                g.modal_stage = false;
            });
            return;
        }
        if is_direct {
            match backend.unlock_direct(env, &id) {
                Ok(_) => ready.push(i),
                Err(e) => {
                    let view = BlErrorView::from_core(&e, cred_tab, env);
                    runs[i].1 = RunState::Failed(view.clone());
                    pre_errors.push((id.display_name(), view));
                }
            }
        } else {
            let c = cred.as_ref().expect("credential mode must carry credential");
            let res = match &before.status {
                VolumeStatus::Locked => backend.unlock_with_credential(env, &id, c),
                _ => match bitlocker::check_credential_supported(&before.protectors, env, c.kind()) {
                    Ok(()) => Ok(before.clone()),
                    Err(code) => Err(credential_precheck_error(code)),
                },
            };
            match res {
                Ok(_) => ready.push(i),
                Err(e) => {
                    let view = BlErrorView::from_core(&e, cred_tab, env);
                    runs[i].1 = RunState::Failed(view.clone());
                    live_update(live, |g| {
                        g.modal_stage = false;
                        g.outcome = BlOpOutcome::CredRejected(view);
                    });
                    return;
                }
            }
        }
    }

    // 阶段 1b：关闭保护并开始完整解密。
    let mut started_any = false;
    for i in ready {
        live_update(live, |g| {
            g.phase = 0;
            g.pct = (4 + 4 * i as u32 / n) as u8;
        });
        let id = runs[i].0.clone();
        match backend.start_decrypt(env, &id) {
            Ok(prog) => {
                runs[i].1 = if prog.fully_decrypted {
                    RunState::Done
                } else {
                    RunState::Decrypting
                };
                started_any = true;
            }
            Err(e) => {
                let view = BlErrorView::from_core(&e, cred_tab, env);
                runs[i].1 = RunState::Failed(view.clone());
                pre_errors.push((id.display_name(), view));
            }
        }
    }
    let any_done = runs.iter().any(|(_, s)| matches!(s, RunState::Done));
    if !started_any && !any_done {
        let fv = query_all_volumes(backend, env, all_ids, targets);
        let err = if pre_errors.len() == 1 {
            pre_errors[0].1.clone()
        } else {
            combine_failure_view(&[], &pre_errors, env)
        };
        live_update(live, |g| {
            g.modal_stage = false;
            g.outcome = BlOpOutcome::Failed {
                error: err,
                final_volumes: fv,
            };
        });
        return;
    }
    // 凭证已经用完，立刻丢弃并清零，不参与后续轮询与状态。
    drop(cred);

    live_update(live, |g| {
        g.phase = 1;
        g.pct = 8;
        g.phase_done[0] = true;
        g.modal_stage = false;
    });

    // 阶段 2：完整解密（轮询 core 的真实进度，不猜完成）。
    loop {
        let mut percents: Vec<u8> = Vec::new();
        for i in 0..runs.len() {
            if !matches!(runs[i].1, RunState::Decrypting) {
                continue;
            }
            let id = runs[i].0.clone();
            match backend.query_progress(env, &id) {
                Ok(p) => {
                    if p.fully_decrypted {
                        runs[i].1 = RunState::Done;
                    } else {
                        if let Some(x) = p.percent_complete {
                            percents.push(x);
                        }
                        runs[i].1 = RunState::Decrypting;
                    }
                }
                Err(e) => {
                    runs[i].1 = RunState::Failed(BlErrorView::from_core(&e, cred_tab, env));
                }
            }
        }
        let still = runs
            .iter()
            .any(|(_, s)| matches!(s, RunState::Decrypting));
        if !still {
            break;
        }
        if let Some(avg) = if percents.is_empty() {
            None
        } else {
            Some(percents.iter().map(|&x| x as u32).sum::<u32>() / percents.len() as u32)
        } {
            live_update(live, |g| {
                g.phase = 1;
                g.pct = (8 + (avg * 80 / 100)).min(88) as u8;
            });
        }
        if !poll_interval.is_zero() {
            std::thread::sleep(poll_interval);
        }
    }

    // 阶段 3：校验全部目标分区都已完整解密。
    live_update(live, |g| {
        g.phase = 2;
        g.pct = 88;
        g.phase_done[1] = true;
    });
    for i in 0..runs.len() {
        if matches!(runs[i].1, RunState::Failed(_)) {
            continue;
        }
        let id = runs[i].0.clone();
        if let Err(e) = backend.verify_decrypted(env, &id) {
            runs[i].1 = RunState::Failed(BlErrorView::from_core(&e, cred_tab, env));
        }
    }
    live_update(live, |g| {
        g.phase = 3;
        g.pct = 92;
        g.phase_done[2] = true;
    });

    // 阶段 4：重新查询状态。只有每个目标都明确「未加密且已完整解密」才算成功。
    let final_volumes = query_all_volumes(backend, env, all_ids, targets);
    let mut successes: Vec<String> = Vec::new();
    let mut failures: Vec<(String, BlErrorView)> = Vec::new();
    for (id, state) in &runs {
        let name = id.display_name();
        let final_ok = final_volumes
            .iter()
            .find(|v| same_volume(&v.id, id))
            .is_some_and(|v| v.is_confirmed_decrypted());
        match state {
            RunState::Done => {
                if final_ok {
                    successes.push(name);
                } else {
                    failures.push((
                        name,
                        incomplete_view(id, env, "状态校验未确认已完整解密"),
                    ));
                }
            }
            RunState::Failed(v) => failures.push((name, v.clone())),
            RunState::Pending | RunState::Decrypting => {
                failures.push((name, incomplete_view(id, env, "尚未确认完整解密")));
            }
        }
    }
    if failures.is_empty() && !runs.is_empty() {
        live_update(live, |g| {
            g.phase = 3;
            g.phase_done[3] = true;
            g.pct = 100;
            g.modal_stage = false;
            g.outcome = BlOpOutcome::Done {
                error: None,
                final_volumes,
            };
        });
    } else {
        let err = combine_failure_view(&successes, &failures, env);
        live_update(live, |g| {
            g.phase = 3;
            g.phase_done[3] = true;
            g.pct = 100;
            g.modal_stage = false;
            g.outcome = BlOpOutcome::Done {
                error: Some(err),
                final_volumes,
            };
        });
    }
}

// ============================================================================
// AppState 上的 BitLocker 工具箱动作
// ============================================================================

impl AppState {
    pub fn bl_modal_active(&self) -> bool {
        self.page == PAGE_TOOLBOX && self.bl.open && self.bl.modal.is_some()
    }

    pub fn bl_busy(&self) -> bool {
        self.bl.open
            && (self.bl.op.is_some()
                || self.bl.modal.as_ref().is_some_and(|m| m.busy))
    }

    pub fn bl_progress_active(&self) -> bool {
        self.page == PAGE_TOOLBOX
            && self.bl.open
            && self.bl.op.as_ref().is_some_and(|o| o.progress_open)
    }

    #[allow(dead_code)]
    pub fn bl_selected_disk(&self) -> Option<&BlDisk> {
        let sel = self.bl.selected?;
        self.bl.disks.iter().find(|d| d.index == sel)
    }

    fn bl_fix_selection(&mut self) {
        if self.bl.disks.is_empty() {
            self.bl.selected = None;
            return;
        }
        if let Some(sel) = self.bl.selected {
            if self.bl.disks.iter().any(|d| d.index == sel) {
                return;
            }
        }
        let unlocked = self.bl.unlocked_disks.clone();
        let pick = self
            .bl
            .disks
            .iter()
            .find(|d| {
                disk_ui_state(d, unlocked.contains(&d.index)).needs_action()
            })
            .or_else(|| self.bl.disks.first())
            .map(|d| d.index);
        self.bl.selected = pick;
    }

    fn bl_apply_final(&mut self, disk_index: u32, volumes: &[VolumeInfo]) {
        if let Some(disk) = self.bl.disks.iter_mut().find(|d| d.index == disk_index) {
            disk.apply_volumes(volumes);
        }
    }

    pub fn bl_enter(&mut self) -> bool {
        if self.pt_busy || self.bl_busy() {
            return false;
        }
        self.bl.env = bl_runtime_env_for_ctx(self.ctx);
        self.bl.open = true;
        self.bl.modal = None;
        self.bl.op = None;
        self.bl.direct_error = None;
        self.bl.tab_scroll = 0;
        self.bl.tabs_max = 0;
        self.bl.disks.clear();
        self.bl.selected = None;
        self.bl.env_issue = None;
        self.bl.needs_admin = false;
        self.bl.loading = false;
        self.scroll = 0;
        self.pt_reset_leave();
        let _ = self.bl_refresh_async(false);
        true
    }

    pub fn bl_back(&mut self) -> bool {
        if !self.bl.open || self.bl_busy() || self.bl.modal.is_some() {
            return false;
        }
        self.bl.load_gen = self.bl.load_gen.wrapping_add(1);
        self.bl.load_gen_atomic.store(self.bl.load_gen, Ordering::SeqCst);
        if let Ok(mut g) = self.bl.load_out.lock() {
            *g = None;
        }
        self.bl.loading = false;
        self.bl.open = false;
        self.bl.modal = None;
        self.bl.tab_scroll = 0;
        self.bl.direct_error = None;
        self.bl.needs_admin = false;
        self.scroll = 0;
        true
    }

    pub fn bl_reset_leave(&mut self) {
        if self.bl_busy() {
            return;
        }
        self.bl.load_gen = self.bl.load_gen.wrapping_add(1);
        self.bl.load_gen_atomic.store(self.bl.load_gen, Ordering::SeqCst);
        if let Ok(mut g) = self.bl.load_out.lock() {
            *g = None;
        }
        self.bl.loading = false;
        self.bl.open = false;
        self.bl.modal = None;
        self.bl.op = None;
        self.bl.tab_scroll = 0;
        self.bl.direct_error = None;
        self.bl.needs_admin = false;
    }

    pub fn bl_refresh_async(&mut self, manual: bool) -> bool {
        if !self.bl.open {
            return false;
        }
        if self.bl_busy() {
            return false;
        }
        if self.bl.loading && !manual {
            return false;
        }
        self.bl.load_gen = self.bl.load_gen.wrapping_add(1);
        let gen = self.bl.load_gen;
        self.bl.load_gen_atomic.store(gen, Ordering::SeqCst);
        if let Ok(mut g) = self.bl.load_out.lock() {
            *g = None;
        }
        self.bl.loading = true;
        let backend = Arc::clone(&self.bl.backend);
        let env = self.bl.env;
        let out = Arc::clone(&self.bl.load_out);
        let gen_arc = Arc::clone(&self.bl.load_gen_atomic);
        std::thread::spawn(move || {
            let hw_disks = backend.probe_disks();
            // 桌面非管理员读不到物理磁盘布局：不要用不完整卷列表拼出一块假磁盘。
            if env == RuntimeEnv::Desktop && hw_disks.is_empty() && !backend.has_disk_access() {
                if gen_arc.load(Ordering::SeqCst) != gen {
                    return;
                }
                if let Ok(mut g) = out.lock() {
                    if gen_arc.load(Ordering::SeqCst) == gen {
                        *g = Some(BlLoadOut {
                            gen,
                            disks: Vec::new(),
                            env_issue: None,
                            needs_admin: true,
                        });
                    }
                }
                return;
            }
            let (built, issue) = match backend
                .components_available(env)
                .and_then(|_| backend.enumerate_volumes(env))
            {
                Ok(mut vols) => {
                    for d in &hw_disks {
                        if env == RuntimeEnv::WinPe
                            && d.parts.iter().any(|p| {
                                p.letter.is_some_and(|c| c.eq_ignore_ascii_case(&'X'))
                            })
                        {
                            continue;
                        }
                        for p in &d.parts {
                            if let Some(l) = p.letter {
                                let l = l.to_ascii_uppercase();
                                if !vols.iter().any(|v| {
                                    v.id.drive_letter
                                        .is_some_and(|c| c.to_ascii_uppercase() == l)
                                }) {
                                    vols.push(
                                        backend.query_volume(env, &VolumeId::from_letter(l)),
                                    );
                                }
                            }
                        }
                    }
                    (build_disks(hw_disks, vols, env, None), None)
                }
                Err(e) => {
                    let issue = e.message.clone();
                    (build_disks(hw_disks, Vec::new(), env, Some(&e)), Some(issue))
                }
            };
            if gen_arc.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                if gen_arc.load(Ordering::SeqCst) == gen {
                    *g = Some(BlLoadOut {
                        gen,
                        disks: built,
                        env_issue: issue,
                        needs_admin: false,
                    });
                }
            }
        });
        true
    }

    pub fn bl_auto_refresh_now(&mut self) -> bool {
        if !self.bl.open || self.bl_busy() || self.bl.modal.is_some() || self.bl.needs_admin {
            return false;
        }
        self.bl_refresh_async(false)
    }

    pub fn bl_refresh(&mut self) -> bool {
        self.bl_refresh_async(true)
    }

    pub fn bl_select_disk(&mut self, disk_index: u32) -> bool {
        if self.bl_busy() || self.bl.modal.is_some() {
            return false;
        }
        if !self.bl.disks.iter().any(|d| d.index == disk_index) {
            return false;
        }
        if self.bl.selected == Some(disk_index) {
            return false;
        }
        self.bl.selected = Some(disk_index);
        true
    }

    pub fn bl_retry_detect(&mut self, disk_index: u32) -> bool {
        if self.bl_busy() || self.bl.modal.is_some() {
            return false;
        }
        self.bl.selected = Some(disk_index);
        self.bl_refresh_async(true)
    }

    pub fn bl_dismiss_error(&mut self) -> bool {
        if self.bl.direct_error.take().is_some() {
            true
        } else {
            false
        }
    }

    pub fn bl_open_cred(&mut self, disk_index: u32) -> bool {
        if !self.bl.open || self.bl_busy() || self.bl.modal.is_some() {
            return false;
        }
        let Some(disk) = self
            .bl
            .disks
            .iter()
            .find(|d| d.index == disk_index)
            .cloned()
        else {
            return false;
        };
        let ui = disk_ui_state(&disk, self.bl.unlocked_disks.contains(&disk_index));
        if !ui.needs_action() {
            return false;
        }
        let env = self.bl.env;
        let tpm_only = disk.tpm_only_targets(env);
        let mut modal = BlModal::new(disk_index, tpm_only);
        if tpm_only {
            modal.error = Some(tpm_only_error(env));
        }
        self.bl.modal = Some(modal);
        self.bl.selected = Some(disk_index);
        true
    }

    pub fn bl_close_modal(&mut self) -> bool {
        let Some(m) = self.bl.modal.as_ref() else {
            return false;
        };
        if m.busy {
            return false;
        }
        self.bl.modal = None;
        true
    }

    pub fn bl_cred_tab(&mut self, tab: u8) -> bool {
        let Some(m) = self.bl.modal.as_mut() else {
            return false;
        };
        if m.busy {
            return false;
        }
        let next = BlCredTab::from_index(tab);
        if m.tab == next {
            return false;
        }
        m.tab = next;
        m.error = None;
        true
    }

    pub fn bl_toggle_pwd(&mut self) -> bool {
        let Some(m) = self.bl.modal.as_mut() else {
            return false;
        };
        if m.busy || m.tpm_only {
            return false;
        }
        m.show_password = !m.show_password;
        true
    }

    pub fn bl_accept_bek(&mut self, path: Option<String>) -> bool {
        let Some(m) = self.bl.modal.as_mut() else {
            return false;
        };
        if m.busy || m.tpm_only {
            return false;
        }
        let Some(p) = path else {
            return false;
        };
        if p.trim().is_empty() {
            return false;
        }
        m.bek_path = p;
        m.error = None;
        true
    }

    pub fn bl_handle_char(&mut self, ch: char) -> bool {
        if self.page != PAGE_TOOLBOX || !self.bl.open {
            return false;
        }
        let Some(m) = self.bl.modal.as_mut() else {
            return false;
        };
        if m.busy || m.tpm_only {
            return false;
        }
        if ch == '\u{8}' {
            let changed = match m.tab {
                BlCredTab::Recovery => {
                    let mut d = m.recovery_digits();
                    if d.pop().is_some() {
                        m.recovery = format_recovery_digits(&d);
                        true
                    } else {
                        false
                    }
                }
                BlCredTab::Password => m.password.pop().is_some(),
                BlCredTab::Bek => false,
            };
            if changed {
                m.error = None;
            }
            return changed;
        }
        if ch.is_control() {
            return false;
        }
        match m.tab {
            BlCredTab::Recovery => {
                if !ch.is_ascii_digit() {
                    return false;
                }
                let mut d = m.recovery_digits();
                if d.len() >= 48 {
                    return false;
                }
                d.push(ch);
                m.recovery = format_recovery_digits(&d);
                m.error = None;
                true
            }
            BlCredTab::Password => {
                m.password.push(ch);
                m.error = None;
                true
            }
            BlCredTab::Bek => false,
        }
    }

    pub fn bl_submit_cred(&mut self) -> bool {
        if self.page != PAGE_TOOLBOX || !self.bl.open {
            return false;
        }
        let Some(m) = self.bl.modal.as_ref() else {
            return false;
        };
        if m.busy {
            return false;
        }
        let disk_index = m.disk;
        let tab = m.tab;
        let tpm_only = m.tpm_only;
        let lockout = m.lockout_active();
        let rec = m.recovery.clone();
        let pwd = m.password.clone();
        let bek = m.bek_path.clone();
        let env = self.bl.env;
        if tpm_only {
            if let Some(m) = self.bl.modal.as_mut() {
                m.error = Some(tpm_only_error(env));
            }
            return true;
        }
        if lockout {
            if let Some(m) = self.bl.modal.as_mut() {
                m.error = Some(lockout_error());
            }
            return true;
        }
        let validated = match validate_credential_local(tab, &rec, &pwd, &bek) {
            Ok(v) => v,
            Err(e) => {
                if let Some(m) = self.bl.modal.as_mut() {
                    m.error = Some(e);
                }
                return true;
            }
        };
        let Some(disk) = self
            .bl
            .disks
            .iter()
            .find(|d| d.index == disk_index)
            .cloned()
        else {
            return false;
        };
        match disk.plan(env) {
            DiskUnlockPlanResult::Blocked(blocks) => {
                let view = blocks
                    .first()
                    .map(|b| BlErrorView::from_block(b, env))
                    .unwrap_or_else(|| BlErrorView::new("无法解锁", "BitLocker 状态未知。"));
                if let Some(m) = self.bl.modal.as_mut() {
                    m.error = Some(view);
                }
                true
            }
            DiskUnlockPlanResult::AlreadyDecrypted { skipped } => {
                self.bl.modal = None;
                if !self.bl.unlocked_disks.contains(&disk_index) {
                    self.bl.unlocked_disks.push(disk_index);
                }
                for id in skipped {
                    if let Some(l) = id.drive_letter {
                        let l = l.to_ascii_uppercase();
                        if !self.bl.unlocked_vols.contains(&l) {
                            self.bl.unlocked_vols.push(l);
                        }
                    }
                }
                let _ = self.bl_refresh_async(false);
                true
            }
            DiskUnlockPlanResult::Ready(plan) => {
                if plan.targets.is_empty() {
                    return false;
                }
                let targets = target_infos(&disk, &plan.targets);
                let skipped = target_infos(&disk, &plan.skipped);
                let protectors = protectors_summary(&disk, env);
                let all_ids = disk.volume_ids();
                let target_ids = plan.targets;
                let live = Arc::new(Mutex::new(BlOpLive {
                    modal_stage: true,
                    ..Default::default()
                }));
                let handle = BlOpHandle {
                    disk: disk_index,
                    env,
                    live: Arc::clone(&live),
                    targets,
                    skipped,
                    protectors,
                    modal_stage: true,
                    progress_open: false,
                };
                if let Some(m) = self.bl.modal.as_mut() {
                    m.busy = true;
                    m.error = None;
                }
                self.bl.op = Some(handle);
                let backend = Arc::clone(&self.bl.backend);
                let poll = BL_POLL_INTERVAL;
                std::thread::spawn(move || {
                    run_unlock_operation(
                        backend.as_ref(),
                        env,
                        &target_ids,
                        &all_ids,
                        BlOpMode::Credential(validated),
                        &live,
                        poll,
                    );
                });
                true
            }
        }
    }

    pub fn bl_direct_unlock(&mut self, disk_index: u32) -> bool {
        if self.page != PAGE_TOOLBOX
            || !self.bl.open
            || self.bl.env != RuntimeEnv::Desktop
            || self.bl_busy()
            || self.bl.modal.is_some()
        {
            return false;
        }
        let Some(disk) = self
            .bl
            .disks
            .iter()
            .find(|d| d.index == disk_index)
            .cloned()
        else {
            return false;
        };
        let ui = disk_ui_state(&disk, self.bl.unlocked_disks.contains(&disk_index));
        if !ui.needs_action() {
            return false;
        }
        let env = self.bl.env;
        match disk.plan(env) {
            DiskUnlockPlanResult::Blocked(blocks) => {
                let view = blocks
                    .first()
                    .map(|b| BlErrorView::from_block(b, env))
                    .unwrap_or_else(|| BlErrorView::new("无法解锁", "BitLocker 状态未知。"));
                self.bl.direct_error = Some((disk_index, view));
                true
            }
            DiskUnlockPlanResult::AlreadyDecrypted { .. } => {
                if !self.bl.unlocked_disks.contains(&disk_index) {
                    self.bl.unlocked_disks.push(disk_index);
                }
                let _ = self.bl_refresh_async(false);
                true
            }
            DiskUnlockPlanResult::Ready(plan) => {
                if plan.targets.is_empty() {
                    return false;
                }
                let targets = target_infos(&disk, &plan.targets);
                let skipped = target_infos(&disk, &plan.skipped);
                let protectors = protectors_summary(&disk, env);
                let all_ids = disk.volume_ids();
                let target_ids = plan.targets;
                let live = Arc::new(Mutex::new(BlOpLive::default()));
                let handle = BlOpHandle {
                    disk: disk_index,
                    env,
                    live: Arc::clone(&live),
                    targets,
                    skipped,
                    protectors,
                    modal_stage: false,
                    progress_open: true,
                };
                self.bl.op = Some(handle);
                self.bl.selected = Some(disk_index);
                self.bl.direct_error = None;
                self.bl.success_note = None;
                let backend = Arc::clone(&self.bl.backend);
                let poll = BL_POLL_INTERVAL;
                std::thread::spawn(move || {
                    run_unlock_operation(
                        backend.as_ref(),
                        env,
                        &target_ids,
                        &all_ids,
                        BlOpMode::Direct,
                        &live,
                        poll,
                    );
                });
                true
            }
        }
    }

    pub fn bl_tick(&mut self) -> bool {
        if !self.bl.open {
            return false;
        }
        let mut changed = false;

        // 1) 读取后台枚举结果（代号不匹配的旧结果丢弃）。
        let mut got = None;
        if let Ok(mut g) = self.bl.load_out.lock() {
            if let Some(out) = g.take() {
                got = Some(out);
            }
        }
        if let Some(out) = got {
            if out.gen == self.bl.load_gen {
                self.bl.loading = false;
                self.bl.last_refresh = Some(Instant::now());
                self.bl.needs_admin = out.needs_admin;
                self.bl.env_issue = if out.needs_admin { None } else { out.env_issue };
                self.bl.disks = out.disks;
                self.bl_fix_selection();
                changed = true;
            }
        }

        // 2) 反暴力破解冷却到期。
        if let Some(m) = self.bl.modal.as_mut() {
            if let Some(t) = m.lockout_until {
                if Instant::now() >= t {
                    m.lockout_until = None;
                    if m.error.as_ref().is_some_and(|e| {
                        e.code.as_deref() == Some("0x80310027")
                            && e.title == "已触发反暴力破解等待"
                    }) {
                        m.error = None;
                    }
                    changed = true;
                }
            }
        }

        // 3) 操作进度 / 凭证校验 worker 结果。
        let Some(handle) = self.bl.op.as_ref() else {
            return changed;
        };
        let live = handle.live_snapshot();
        let modal_stage = handle.modal_stage;
        let cred_rejected = matches!(live.outcome, BlOpOutcome::CredRejected(_));
        if modal_stage && !cred_rejected && !live.modal_stage {
            // 凭证校验通过：关闭弹窗、清空输入、进入进度页。
            if let Some(mut m) = self.bl.modal.take() {
                m.clear_inputs();
            }
            if let Some(h) = self.bl.op.as_mut() {
                h.modal_stage = false;
                h.progress_open = true;
            }
            changed = true;
        }
        if modal_stage && live.modal_stage && !cred_rejected {
            return true;
        }
        match live.outcome {
            BlOpOutcome::Running => {
                if self.bl.op.as_ref().is_some_and(|h| h.progress_open) {
                    changed = true;
                }
            }
            BlOpOutcome::CredRejected(err) => {
                let _ = self.bl.op.take();
                if let Some(m) = self.bl.modal.as_mut() {
                    m.busy = false;
                    let invalid_cred = err.code.as_deref() == Some("0x80310027")
                        && err.title != "已触发反暴力破解等待";
                    if invalid_cred {
                        m.fail_count = m.fail_count.saturating_add(1);
                        if m.fail_count >= BL_LOCKOUT_THRESHOLD {
                            m.lockout_until = Some(Instant::now() + BL_LOCKOUT_DURATION);
                            m.error = Some(lockout_error());
                        } else {
                            m.error = Some(err);
                        }
                    } else {
                        m.error = Some(err);
                    }
                }
                changed = true;
            }
            BlOpOutcome::Failed {
                error,
                final_volumes,
            } => {
                let handle = self.bl.op.take().expect("op handle exists");
                let disk = handle.disk;
                if let Some(mut m) = self.bl.modal.take() {
                    m.clear_inputs();
                }
                self.bl_apply_final(disk, &final_volumes);
                self.bl.direct_error = Some((disk, error));
                self.bl.success_note = None;
                let _ = self.bl_refresh_async(false);
                changed = true;
            }
            BlOpOutcome::Done {
                error,
                final_volumes,
            } => {
                let handle = self.bl.op.take().expect("op handle exists");
                let disk = handle.disk;
                if let Some(mut m) = self.bl.modal.take() {
                    m.clear_inputs();
                }
                self.bl_apply_final(disk, &final_volumes);
                for t in &handle.targets {
                    let ok = final_volumes
                        .iter()
                        .find(|v| same_volume(&v.id, &t.id))
                        .is_some_and(|v| v.is_confirmed_decrypted());
                    if ok {
                        if let Some(l) = t.letter {
                            if !self.bl.unlocked_vols.contains(&l) {
                                self.bl.unlocked_vols.push(l);
                            }
                        }
                    }
                }
                let all_confirmed = self
                    .bl
                    .disks
                    .iter()
                    .find(|d| d.index == disk)
                    .is_some_and(|d| {
                        d.state == DiskState::NotEncrypted
                            && d.volume_infos().iter().all(|v| v.is_confirmed_decrypted())
                    });
                if error.is_none() && all_confirmed {
                    if !self.bl.unlocked_disks.contains(&disk) {
                        self.bl.unlocked_disks.push(disk);
                    }
                    self.bl.direct_error = None;
                    let target_labels: Vec<String> =
                        handle.targets.iter().map(|t| t.label()).collect();
                    let mut segs: Vec<String> = Vec::new();
                    if !target_labels.is_empty() {
                        segs.push(format!("{} 已完整解密", target_labels.join("、")));
                    }
                    for s in &handle.skipped {
                        let label = s.label();
                        let was_unlocked = s
                            .letter
                            .is_some_and(|c| self.bl.unlocked_vols.contains(&c));
                        if was_unlocked {
                            segs.push(format!("{label} 保持已解锁不变"));
                        } else {
                            segs.push(format!("{label} 保持未加密不变"));
                        }
                    }
                    self.bl.success_note = Some((disk, segs.join("，")));
                    // 让硬件页与磁盘分区页重新探测，反映已解密的 BitLocker 状态。
                    self.pt_view = None;
                    self.pt_key = None;
                    self.hw = None;
                } else {
                    let err = error.unwrap_or_else(|| {
                        let e = BitLockerError::local(BitLockerErrorCode::OperationIncomplete)
                            .with_message("状态校验未确认已完整解密");
                        BlErrorView::from_core(&e, None, self.bl.env)
                    });
                    self.bl.direct_error = Some((disk, err));
                }
                let _ = self.bl_refresh_async(false);
                changed = true;
            }
        }
        if self.bl.modal.as_ref().is_some_and(|m| m.busy) {
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use palingenesis_core::bitlocker::{ConversionStatus, ProtectorKind, ProtectorSet};
    use palingenesis_core::hw::{PartInfo, PartStyle};
    use std::collections::HashMap;

    fn vid(l: char) -> VolumeId {
        VolumeId::from_letter(l)
    }

    fn prot(kinds: &[ProtectorKind]) -> ProtectorSet {
        ProtectorSet::new(kinds.iter().copied())
    }

    fn all_creds() -> ProtectorSet {
        prot(&[
            ProtectorKind::RecoveryPassword,
            ProtectorKind::BitLockerPassword,
            ProtectorKind::ExternalKey,
        ])
    }

    fn locked(l: char) -> VolumeInfo {
        VolumeInfo::locked(vid(l), RuntimeEnv::Desktop, all_creds())
    }

    fn plain(l: char) -> VolumeInfo {
        VolumeInfo::not_encrypted(vid(l), RuntimeEnv::Desktop)
    }

    fn accessible(l: char) -> VolumeInfo {
        VolumeInfo::encrypted_accessible(vid(l), RuntimeEnv::Desktop, all_creds())
    }

    fn part(letter: char, label: &str, size: u64, offset: u64, current: bool) -> PartInfo {
        PartInfo {
            offset,
            size,
            kind: if current { PartKind::System } else { PartKind::Data },
            number: 1,
            primary: true,
            letter: Some(letter),
            label: Some(label.to_string()),
            fs: Some("NTFS".to_string()),
            current,
            ..Default::default()
        }
    }

    fn disk_info(index: u32, parts: Vec<PartInfo>) -> DiskInfo {
        DiskInfo {
            index,
            model: Some(format!("TestDisk {index}")),
            size: 1_000_000_000_000,
            style: PartStyle::Gpt,
            bus: BusKind::Nvme,
            media: Media::Ssd,
            parts,
            ..Default::default()
        }
    }

    fn disk1_info() -> DiskInfo {
        disk_info(
            1,
            vec![
                part('E', "Archive", 400_000_000_000, 0, false),
                part('G', "Work", 200_000_000_000, 400_000_000_000, false),
            ],
        )
    }

    fn disk1_with(vols: Vec<VolumeInfo>) -> BlDisk {
        let d = disk_info(
            1,
            vec![
                part('E', "Archive", 400_000_000_000, 0, false),
                part('G', "Work", 200_000_000_000, 400_000_000_000, false),
            ],
        );
        let mut out = build_disks(vec![d], vols, RuntimeEnv::Desktop, None);
        out.remove(0)
    }

    fn disk0_with(vols: Vec<VolumeInfo>) -> BlDisk {
        let d = disk_info(
            0,
            vec![
                part('C', "系统", 300_000_000_000, 0, true),
                part('D', "Data", 500_000_000_000, 300_000_000_000, false),
            ],
        );
        let mut out = build_disks(vec![d], vols, RuntimeEnv::Desktop, None);
        out.remove(0)
    }

    fn valid_recovery() -> ValidatedCredential {
        bitlocker::validate_recovery_password(&"482913650724193846572019836451294705618392047561")
            .unwrap()
    }

    #[derive(Default)]
    struct MockInner {
        volumes: HashMap<char, VolumeInfo>,
        hw_disks: Vec<DiskInfo>,
        components_err: Option<BitLockerError>,
        unlock_direct_err: Option<BitLockerError>,
        unlock_cred_err: Option<BitLockerError>,
        start_err_for: HashMap<char, BitLockerError>,
        progress_err: Option<BitLockerError>,
        verify_err: Option<BitLockerError>,
        progress_script: Vec<(u8, bool)>,
        direct_unlocks_locked: bool,
        expected_recovery: Option<String>,
        expected_password: Option<String>,
        unlock_calls: Vec<char>,
        start_calls: Vec<char>,
        progress_calls: Vec<char>,
    }

    #[derive(Clone)]
    struct MockBackend {
        inner: Arc<Mutex<MockInner>>,
    }

    impl MockBackend {
        fn new(vols: Vec<VolumeInfo>, disks: Vec<DiskInfo>) -> Self {
            let mut map = HashMap::new();
            for v in vols {
                if let Some(l) = v.id.drive_letter {
                    map.insert(l.to_ascii_uppercase(), v);
                }
            }
            Self {
                inner: Arc::new(Mutex::new(MockInner {
                    volumes: map,
                    hw_disks: disks,
                    ..Default::default()
                })),
            }
        }

    }

    impl BlBackend for MockBackend {
        fn components_available(&self, _env: RuntimeEnv) -> Result<(), BitLockerError> {
            match &self.inner.lock().unwrap().components_err {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
        fn enumerate_volumes(&self, _env: RuntimeEnv) -> Result<Vec<VolumeInfo>, BitLockerError> {
            let g = self.inner.lock().unwrap();
            if let Some(e) = &g.components_err {
                return Err(e.clone());
            }
            Ok(g.volumes.values().cloned().collect())
        }
        fn probe_disks(&self) -> Vec<DiskInfo> {
            self.inner.lock().unwrap().hw_disks.clone()
        }
        fn query_volume(&self, _env: RuntimeEnv, id: &VolumeId) -> VolumeInfo {
            let g = self.inner.lock().unwrap();
            if let Some(l) = id.drive_letter {
                if let Some(v) = g.volumes.get(&l.to_ascii_uppercase()) {
                    return v.clone();
                }
            }
            VolumeInfo::unknown(id.clone(), RuntimeEnv::Desktop, "mock missing")
        }
        fn unlock_direct(
            &self,
            env: RuntimeEnv,
            id: &VolumeId,
        ) -> Result<VolumeInfo, BitLockerError> {
            let mut g = self.inner.lock().unwrap();
            let l = id.drive_letter.unwrap_or('?').to_ascii_uppercase();
            if let Some(e) = &g.unlock_direct_err {
                return Err(e.clone());
            }
            let cur = g.volumes.get(&l).cloned().unwrap_or_else(|| {
                VolumeInfo::unknown(id.clone(), env, "mock missing")
            });
            match cur.status {
                VolumeStatus::Locked if !g.direct_unlocks_locked => {
                    Err(BitLockerError::from_windows_code(0x8031_0035))
                }
                VolumeStatus::Locked => {
                    let next = VolumeInfo::encrypted_accessible(id.clone(), env, cur.protectors);
                    g.volumes.insert(l, next.clone());
                    Ok(next)
                }
                _ => Ok(cur),
            }
        }
        fn unlock_with_credential(
            &self,
            env: RuntimeEnv,
            id: &VolumeId,
            cred: &ValidatedCredential,
        ) -> Result<VolumeInfo, BitLockerError> {
            let mut g = self.inner.lock().unwrap();
            let l = id.drive_letter.unwrap_or('?').to_ascii_uppercase();
            g.unlock_calls.push(l);
            if let Some(e) = &g.unlock_cred_err {
                return Err(e.clone());
            }
            let ok = match cred {
                ValidatedCredential::RecoveryPassword(s) => g
                    .expected_recovery
                    .as_ref()
                    .is_none_or(|want| want == s.as_str()),
                ValidatedCredential::BitLockerPassword(s) => g
                    .expected_password
                    .as_ref()
                    .is_none_or(|want| want == s.as_str()),
                ValidatedCredential::ExternalKey(_) => true,
            };
            if !ok {
                return Err(BitLockerError::from_windows_code(0x8031_0027));
            }
            let cur = g.volumes.get(&l).cloned().unwrap_or_else(|| {
                VolumeInfo::unknown(id.clone(), env, "mock missing")
            });
            let next = VolumeInfo::encrypted_accessible(id.clone(), env, cur.protectors);
            g.volumes.insert(l, next.clone());
            Ok(next)
        }
        fn start_decrypt(
            &self,
            env: RuntimeEnv,
            id: &VolumeId,
        ) -> Result<DecryptProgress, BitLockerError> {
            let mut g = self.inner.lock().unwrap();
            let l = id.drive_letter.unwrap_or('?').to_ascii_uppercase();
            g.start_calls.push(l);
            if let Some(e) = g.start_err_for.get(&l).cloned() {
                return Err(e);
            }
            let cur = g.volumes.get(&l).cloned().unwrap_or_else(|| {
                VolumeInfo::unknown(id.clone(), env, "mock missing")
            });
            if cur.is_confirmed_decrypted() {
                return Ok(DecryptProgress::from_volume(&cur));
            }
            let next = VolumeInfo {
                status: VolumeStatus::Decrypting { percent: Some(0) },
                protection_on: Some(false),
                conversion: Some(ConversionStatus::DecryptionInProgress),
                percent_complete: Some(0),
                ..cur
            };
            g.volumes.insert(l, next.clone());
            Ok(DecryptProgress::from_volume(&next))
        }
        fn query_progress(
            &self,
            env: RuntimeEnv,
            id: &VolumeId,
        ) -> Result<DecryptProgress, BitLockerError> {
            let mut g = self.inner.lock().unwrap();
            let l = id.drive_letter.unwrap_or('?').to_ascii_uppercase();
            g.progress_calls.push(l);
            if let Some(e) = &g.progress_err {
                return Err(e.clone());
            }
            let (pct, done) = if g.progress_script.is_empty() {
                (100u8, true)
            } else {
                g.progress_script.remove(0)
            };
            let cur = g.volumes.get(&l).cloned().unwrap_or_else(|| {
                VolumeInfo::unknown(id.clone(), env, "mock missing")
            });
            let next = if done {
                let mut v = VolumeInfo::not_encrypted(id.clone(), env);
                v.protectors = cur.protectors;
                v
            } else {
                VolumeInfo {
                    status: VolumeStatus::Decrypting { percent: Some(pct) },
                    protection_on: Some(false),
                    conversion: Some(ConversionStatus::DecryptionInProgress),
                    percent_complete: Some(pct),
                    ..cur
                }
            };
            g.volumes.insert(l, next.clone());
            Ok(DecryptProgress::from_volume(&next))
        }
        fn verify_decrypted(
            &self,
            env: RuntimeEnv,
            id: &VolumeId,
        ) -> Result<VolumeInfo, BitLockerError> {
            let g = self.inner.lock().unwrap();
            if let Some(e) = &g.verify_err {
                return Err(e.clone());
            }
            let l = id.drive_letter.unwrap_or('?').to_ascii_uppercase();
            let cur = g
                .volumes
                .get(&l)
                .cloned()
                .unwrap_or_else(|| VolumeInfo::unknown(id.clone(), env, "mock missing"));
            bitlocker::verify_volume_fully_decrypted(&cur)?;
            Ok(cur)
        }
    }

    #[test]
    fn disk_state_mixed_skips_decrypted_and_never_misjudges_accessible() {
        let disk = disk1_with(vec![plain('E'), locked('G')]);
        assert_eq!(disk.state, DiskState::PartialLocked);
        let ui = disk_ui_state(&disk, false);
        assert_eq!(ui, BlDiskUiState::PartialLocked);
        match disk.plan(RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Ready(p) => {
                assert_eq!(p.targets, vec![vid('G')]);
                assert_eq!(p.skipped, vec![vid('E')]);
            }
            other => panic!("unexpected plan {other:?}"),
        }
        let info = detail_info(&disk, RuntimeEnv::Desktop, ui, &[], None);
        assert_eq!(info.pill, "部分锁定");
        assert!(info.rows.iter().any(|(k, v)| *k == "这次会解锁" && v.contains("G:")));
        assert!(info
            .rows
            .iter()
            .any(|(k, v)| *k == "保持原样" && v.contains("E:")));
        let e = disk.parts.iter().find(|p| p.letter == Some('E')).unwrap();
        let g = disk.parts.iter().find(|p| p.letter == Some('G')).unwrap();
        assert_eq!(
            part_ui_state(e, ui, RuntimeEnv::Desktop, &[]),
            BlPartUiState::NotEncrypted
        );
        assert_eq!(
            part_ui_state(g, ui, RuntimeEnv::Desktop, &[]),
            BlPartUiState::Locked
        );
        // 会话记录里的已解锁分区不再算“未加密”。
        let info2 = detail_info(&disk, RuntimeEnv::Desktop, ui, &['E'], None);
        assert!(info2.note_title.contains("只解锁还锁着的分区"));
        assert_eq!(
            part_ui_state(e, ui, RuntimeEnv::Desktop, &['E']),
            BlPartUiState::Unlocked
        );

        // 可访问但仍加密（运行中的系统卷）不能算完成，仍必须处理。
        let d0 = disk0_with(vec![accessible('C'), locked('D')]);
        assert_eq!(d0.state, DiskState::Locked);
        assert_eq!(
            disk_ui_state(&d0, false),
            BlDiskUiState::PartialLocked,
            "可访问但仍加密 + 锁定分区在界面按部分锁定展示，仍须处理两者"
        );
        match d0.plan(RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Ready(p) => {
                assert_eq!(p.targets, vec![vid('C'), vid('D')]);
                assert!(p.skipped.is_empty());
            }
            other => panic!("unexpected plan {other:?}"),
        }
        let c = d0.parts.iter().find(|p| p.letter == Some('C')).unwrap();
        assert_eq!(
            part_ui_state(c, BlDiskUiState::PartialLocked, RuntimeEnv::Desktop, &[]),
            BlPartUiState::SystemRunning
        );
        let info0 = detail_info(&d0, RuntimeEnv::Desktop, BlDiskUiState::PartialLocked, &[], None);
        assert!(info0.note_title.contains("能访问"));
        assert!(info0.note_body.contains("不会跳过"));

        // 只有“未加密 + 保护关闭 + 完全解密”才显示未加密 / 已解锁。
        let clean = disk1_with(vec![plain('E'), plain('G')]);
        assert_eq!(disk_ui_state(&clean, false), BlDiskUiState::NotEncrypted);
        assert_eq!(disk_ui_state(&clean, true), BlDiskUiState::Unlocked);
        let contradiction = VolumeInfo {
            protection_on: Some(true),
            ..plain('E')
        };
        let bad = disk1_with(vec![contradiction, plain('G')]);
        assert_ne!(disk_ui_state(&bad, true), BlDiskUiState::Unlocked);
        assert_ne!(disk_ui_state(&bad, false), BlDiskUiState::NotEncrypted);
    }

    #[test]
    fn unknown_and_component_unavailable_are_fail_closed() {
        let unk = VolumeInfo::unknown(vid('E'), RuntimeEnv::Desktop, "读取失败");
        let disk = disk1_with(vec![unk, locked('G')]);
        assert_eq!(disk.state, DiskState::Unknown);
        assert_eq!(
            disk_ui_state(&disk, false),
            BlDiskUiState::Unknown
        );
        assert!(matches!(
            disk.plan(RuntimeEnv::Desktop),
            DiskUnlockPlanResult::Blocked(_)
        ));
        let info = detail_info(&disk, RuntimeEnv::Desktop, BlDiskUiState::Unknown, &[], None);
        assert_eq!(info.pill, "状态读取失败");
        assert!(info.note_body.contains("不会猜测为已解锁"));

        let err = BitLockerError::custom(BitLockerErrorCode::ComponentUnavailable, "缺少 FVE");
        let hw = disk_info(
            1,
            vec![
                part('E', "Archive", 1, 0, false),
                part('G', "Work", 1, 1, false),
            ],
        );
        let built = build_disks(vec![hw], Vec::new(), RuntimeEnv::WinPe, Some(&err));
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].state, DiskState::ComponentUnavailable);
        let info = detail_info(
            &built[0],
            RuntimeEnv::WinPe,
            BlDiskUiState::ComponentUnavailable,
            &[],
            None,
        );
        assert_eq!(info.pill, "环境不支持");
        assert!(info.note_title.contains("缺少 BitLocker 组件"));
        assert!(matches!(
            built[0].plan(RuntimeEnv::WinPe),
            DiskUnlockPlanResult::Blocked(_)
        ));
    }

    #[test]
    fn tpm_only_detected_and_copy_is_safe() {
        let tpm = VolumeInfo::locked(
            vid('E'),
            RuntimeEnv::WinPe,
            prot(&[ProtectorKind::Tpm, ProtectorKind::TpmPin]),
        );
        let disk = disk1_with(vec![tpm, plain('G')]);
        // E 仅 TPM 且仍锁定，G 未加密 -> 部分锁定；但 TPM-only 的判定基于仍受保护目标。
        assert!(disk.tpm_only_targets(RuntimeEnv::WinPe));
        let tpm_disk = disk1_with(vec![
            VolumeInfo::locked(
                vid('E'),
                RuntimeEnv::WinPe,
                prot(&[ProtectorKind::Tpm]),
            ),
            VolumeInfo::locked(
                vid('G'),
                RuntimeEnv::WinPe,
                prot(&[ProtectorKind::Tpm]),
            ),
        ]);
        assert_eq!(tpm_disk.state, DiskState::TpmOnly);
        assert_eq!(
            disk_ui_state(&tpm_disk, false),
            BlDiskUiState::TpmOnly
        );
        let sub = modal_subtitle(&tpm_disk, RuntimeEnv::WinPe, true, &[]);
        assert!(sub.contains("WinPE 不能用 TPM"));
        assert!(!sub.contains('；'));

        let states = [
            (disk1_with(vec![plain('E'), locked('G')]), BlDiskUiState::PartialLocked),
            (disk1_with(vec![plain('E'), plain('G')]), BlDiskUiState::NotEncrypted),
            (disk1_with(vec![plain('E'), plain('G')]), BlDiskUiState::Unlocked),
            (tpm_disk.clone(), BlDiskUiState::TpmOnly),
            (disk1_with(vec![VolumeInfo::unknown(vid('E'), RuntimeEnv::Desktop, "x"), plain('G')]), BlDiskUiState::Unknown),
        ];
        for (d, ui) in states {
            for env in [RuntimeEnv::Desktop, RuntimeEnv::WinPe] {
                let info = detail_info(&d, env, ui, &['E'], Some("G: 已完整解密"));
                for text in [&info.note_title, &info.note_body, &info.hint] {
                    assert!(!text.contains('；'), "全角分号: {text}");
                    assert!(!text.contains("彻底解锁"), "禁用词: {text}");
                }
                let sub = modal_subtitle(&d, env, ui == BlDiskUiState::TpmOnly, &['E']);
                assert!(!sub.contains('；'), "全角分号: {sub}");
            }
        }
    }

    #[test]
    fn credential_local_validation_and_error_redaction() {
        let e = validate_credential_local(BlCredTab::Recovery, "", "", "").unwrap_err();
        assert_eq!(e.title, "请输入恢复密码");
        assert!(e.code.is_none());
        let secretish = "12345";
        let e = validate_credential_local(BlCredTab::Recovery, secretish, "", "").unwrap_err();
        assert_eq!(e.title, "恢复密码不完整");
        assert!(!e.body.contains(secretish), "错误提示不能包含输入内容");
        let bad = format!("{}a", "1".repeat(47));
        let e = validate_credential_local(BlCredTab::Recovery, &bad, "", "").unwrap_err();
        assert_eq!(e.title, "恢复密码格式不正确");
        assert!(!e.body.contains(&bad));
        let ok = validate_credential_local(
            BlCredTab::Recovery,
            "482913-650724-193846-572019-836451-294705-618392-047561",
            "",
            "",
        )
        .unwrap();
        assert_eq!(ok.kind(), CredentialKind::RecoveryPassword);
        assert!(format!("{ok:?}").contains("已隐藏"));

        let e = validate_credential_local(BlCredTab::Password, "", "", "").unwrap_err();
        assert_eq!(e.title, "请输入 BitLocker 密码");
        let short = "Short7!";
        let e = validate_credential_local(BlCredTab::Password, "", short, "").unwrap_err();
        assert_eq!(e.title, "BitLocker 密码过短");
        assert!(!e.body.contains(short));
        let ok = validate_credential_local(BlCredTab::Password, "", "Palingenesis-2026", "").unwrap();
        assert_eq!(ok.kind(), CredentialKind::BitLockerPassword);

        let e = validate_credential_local(BlCredTab::Bek, "", "", "").unwrap_err();
        assert_eq!(e.title, "未选择 .bek 文件");
        let fake = r"F:\RecoveryKey\not-a-key.txt";
        let e = validate_credential_local(BlCredTab::Bek, "", "", fake).unwrap_err();
        assert_eq!(e.title, ".bek 文件无效或不可读");
        assert!(!e.body.contains(fake));

        for code in [0x8031_0027u32, 0x8031_0033, 0x8031_0035, 0x8007_0005, 0x8007_0490, 0x8007_045D] {
            let view = BlErrorView::from_core(
                &BitLockerError::from_windows_code(code),
                Some(BlCredTab::Recovery),
                RuntimeEnv::WinPe,
            );
            assert!(view.code.as_deref().unwrap().starts_with("0x"));
            assert!(!view.title.contains("482913"));
            assert!(!view.body.contains("Palingenesis-2026"));
            assert!(!view.body.contains('；'));
        }
        assert_eq!(format_recovery_digits("4829136507241"), "482913-650724-1");
    }

    #[test]
    fn operation_skips_decrypted_partition_and_marks_only_confirmed_success() {
        let mock = MockBackend::new(
            vec![plain('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        mock.inner.lock().unwrap().progress_script = vec![(50, false), (100, true)];
        let live = Arc::new(Mutex::new(BlOpLive {
            modal_stage: true,
            ..Default::default()
        }));
        run_unlock_operation(
            &mock,
            RuntimeEnv::Desktop,
            &[vid('G')],
            &[vid('E'), vid('G')],
            BlOpMode::Credential(valid_recovery()),
            &live,
            Duration::ZERO,
        );
        let g = live.lock().unwrap().clone();
        match &g.outcome {
            BlOpOutcome::Done {
                error: None,
                final_volumes,
            } => {
                assert!(final_volumes
                    .iter()
                    .all(|v| v.is_confirmed_decrypted()));
            }
            other => panic!("expected success, got {other:?}"),
        }
        assert_eq!(g.pct, 100);
        assert!(g.phase_done.iter().all(|x| *x));
        let inner = mock.inner.lock().unwrap();
        assert_eq!(inner.unlock_calls, vec!['G'], "已解密分区 E: 不应被重复解锁");
        assert_eq!(inner.start_calls, vec!['G'], "E: 不应被重新处理");
        assert!(!inner.start_calls.contains(&'E'));
    }

    #[test]
    fn operation_accessible_encrypted_is_processed_without_unlock_call() {
        let mock = MockBackend::new(
            vec![accessible('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        let live = Arc::new(Mutex::new(BlOpLive::default()));
        run_unlock_operation(
            &mock,
            RuntimeEnv::WinPe,
            &[vid('E'), vid('G')],
            &[vid('E'), vid('G')],
            BlOpMode::Credential(valid_recovery()),
            &live,
            Duration::ZERO,
        );
        let outcome = live.lock().unwrap().outcome.clone();
        match outcome {
            BlOpOutcome::Done { error: None, .. } => {}
            other => panic!("expected success, got {other:?}"),
        }
        let inner = mock.inner.lock().unwrap();
        assert_eq!(inner.unlock_calls, vec!['G']);
        assert_eq!(inner.start_calls, vec!['E', 'G']);
    }

    #[test]
    fn operation_partial_failure_keeps_partial_and_reports_both_sides() {
        let mock = MockBackend::new(
            vec![locked('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        mock.inner.lock().unwrap().start_err_for.insert(
            'G',
            BitLockerError::from_windows_code(0x8007_045D),
        );
        let live = Arc::new(Mutex::new(BlOpLive::default()));
        run_unlock_operation(
            &mock,
            RuntimeEnv::Desktop,
            &[vid('E'), vid('G')],
            &[vid('E'), vid('G')],
            BlOpMode::Credential(valid_recovery()),
            &live,
            Duration::ZERO,
        );
        let g = live.lock().unwrap().clone();
        match g.outcome {
            BlOpOutcome::Done {
                error: Some(err),
                final_volumes,
            } => {
                assert_eq!(err.title, "解锁部分失败");
                assert!(err.body.contains("E: 已关闭保护并完整解密"));
                assert!(err.body.contains("G:"));
                assert!(err.body.contains("0x8007045D") || err.body.contains("I/O"));
                assert!(!err.body.contains('；'));
                let e = final_volumes.iter().find(|v| v.id.drive_letter == Some('E')).unwrap();
                let gv = final_volumes.iter().find(|v| v.id.drive_letter == Some('G')).unwrap();
                assert!(e.is_confirmed_decrypted());
                assert!(!gv.is_confirmed_decrypted());
                assert_eq!(bitlocker::remaining_unlock_targets(&final_volumes), vec![vid('G')]);
            }
            other => panic!("expected partial error, got {other:?}"),
        }
        let disk = disk1_with(vec![plain('E'), locked('G')]);
        let ui = disk_ui_state(&disk, false);
        assert_eq!(ui, BlDiskUiState::PartialLocked);
        let info = detail_info(&disk, RuntimeEnv::Desktop, ui, &['E'], None);
        assert!(info.note_title.contains("只解锁还锁着的分区"));
    }

    #[test]
    fn operation_verify_failure_never_claims_success() {
        let mock = MockBackend::new(
            vec![locked('G')],
            vec![disk_info(1, vec![part('G', "Work", 1, 1, false)])],
        );
        mock.inner.lock().unwrap().verify_err =
            Some(BitLockerError::from_windows_code(0x8007_045D));
        let live = Arc::new(Mutex::new(BlOpLive::default()));
        run_unlock_operation(
            &mock,
            RuntimeEnv::Desktop,
            &[vid('G')],
            &[vid('G')],
            BlOpMode::Credential(valid_recovery()),
            &live,
            Duration::ZERO,
        );
        let outcome = live.lock().unwrap().outcome.clone();
        match outcome {
            BlOpOutcome::Done { error: Some(err), .. } => {
                assert!(err.code.as_deref() == Some("0x8007045D"));
            }
            other => panic!("verify failure must not be success: {other:?}"),
        }
    }

    #[test]
    fn direct_unlock_locked_failure_returns_credential_fallback_error() {
        let mock = MockBackend::new(
            vec![locked('G')],
            vec![disk_info(1, vec![part('G', "Work", 1, 1, false)])],
        );
        let live = Arc::new(Mutex::new(BlOpLive::default()));
        run_unlock_operation(
            &mock,
            RuntimeEnv::Desktop,
            &[vid('G')],
            &[vid('G')],
            BlOpMode::Direct,
            &live,
            Duration::ZERO,
        );
        let outcome = live.lock().unwrap().outcome.clone();
        match outcome {
            BlOpOutcome::Failed { error, .. } => {
                assert_eq!(error.code.as_deref(), Some("0x80310035"));
                assert_eq!(error.title, "没有可用的解锁保护器");
            }
            other => panic!("expected direct failure, got {other:?}"),
        }
        assert!(mock.inner.lock().unwrap().start_calls.is_empty());
    }

    fn wait_until_done(s: &mut AppState) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let changed = s.bl_tick();
            let _ = changed;
            let idle = s.bl.op.is_none()
                && !s.bl.modal.as_ref().is_some_and(|m| m.busy)
                && !s.bl.loading;
            if idle {
                break;
            }
            if Instant::now() >= deadline {
                panic!("timeout waiting for BitLocker state");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // 再跑一次 tick 以消化完成后的刷新结果。
        let _ = s.bl_tick();
    }

    fn app_with_mock(mock: MockBackend, vols: Vec<VolumeInfo>, disks: Vec<DiskInfo>) -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_TOOLBOX;
        s.bl.open = true;
        s.bl.env = RuntimeEnv::Desktop;
        s.bl.backend = Arc::new(mock);
        s.bl.disks = build_disks(disks, vols, RuntimeEnv::Desktop, None);
        s.bl.selected = Some(1);
        s
    }

    #[test]
    fn modal_input_grouping_backspace_and_error_clears() {
        let mock = MockBackend::new(vec![locked('E'), locked('G')], vec![disk1_info()]);
        let mut s = app_with_mock(
            mock,
            vec![locked('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        assert!(s.bl_open_cred(1));
        for ch in "4829136507241".chars() {
            assert!(s.bl_handle_char(ch));
        }
        assert_eq!(
            s.bl.modal.as_ref().unwrap().recovery,
            "482913-650724-1"
        );
        assert!(s.bl_handle_char('\u{8}'));
        assert_eq!(s.bl.modal.as_ref().unwrap().recovery, "482913-650724");
        s.bl.modal.as_mut().unwrap().error =
            Some(BlErrorView::new("测试错误", "错误样式"));
        assert!(s.bl_handle_char('2'));
        assert!(s.bl.modal.as_ref().unwrap().error.is_none());
        // 非数字被忽略
        assert!(!s.bl_handle_char('a'));
        assert_eq!(s.bl.modal.as_ref().unwrap().recovery, "482913-650724-2");
    }

    #[test]
    fn credential_rejection_keeps_input_and_triggers_lockout_without_retry() {
        let mock = MockBackend::new(vec![locked('E'), locked('G')], vec![disk1_info()]);
        mock.inner.lock().unwrap().expected_recovery =
            Some("482913-650724-193846-572019-836451-294705-618392-047561".to_string());
        let mut s = app_with_mock(
            mock.clone(),
            vec![locked('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        assert!(s.bl_open_cred(1));
        let wrong = "111111-111111-111111-111111-111111-111111-111111-111111";
        for attempt in 0..3 {
            s.bl.modal.as_mut().unwrap().recovery = wrong.to_string();
            assert!(s.bl_submit_cred());
            wait_until_done(&mut s);
            let m = s.bl.modal.as_ref().expect("凭证错误时弹窗必须保留");
            assert!(!m.busy);
            assert_eq!(m.recovery, wrong, "错误后保留输入，不自动清空");
            let err = m.error.as_ref().unwrap();
            assert_eq!(err.code.as_deref(), Some("0x80310027"));
            assert!(!err.body.contains("111111"), "错误提示不能包含凭证内容");
            if attempt < 2 {
                assert_eq!(err.title, "恢复密码不正确");
                assert!(m.lockout_until.is_none());
            } else {
                assert_eq!(err.title, "已触发反暴力破解等待");
                assert!(m.lockout_until.is_some());
            }
        }
        let calls_before = mock.inner.lock().unwrap().unlock_calls.len();
        s.bl.modal.as_mut().unwrap().recovery =
            "482913-650724-193846-572019-836451-294705-618392-047561".to_string();
        assert!(s.bl_submit_cred());
        let err = s.bl.modal.as_ref().unwrap().error.as_ref().unwrap();
        assert_eq!(err.title, "已触发反暴力破解等待");
        assert_eq!(err.code.as_deref(), Some("0x80310027"));
        assert_eq!(
            mock.inner.lock().unwrap().unlock_calls.len(),
            calls_before,
            "反暴力破解等待期间即使输入正确也不调用系统"
        );
    }

    #[test]
    fn successful_credential_clears_input_and_refreshes_state() {
        let mock = MockBackend::new(vec![locked('E'), locked('G')], vec![disk1_info()]);
        mock.inner.lock().unwrap().expected_recovery =
            Some("482913-650724-193846-572019-836451-294705-618392-047561".to_string());
        let mut s = app_with_mock(
            mock,
            vec![locked('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        s.pt_view = Some(PtView::from_snapshot(&palingenesis_core::hw::Snapshot::default()));
        s.hw = Some(Arc::new(palingenesis_core::hw::Snapshot::default()));
        assert!(s.bl_open_cred(1));
        s.bl.modal.as_mut().unwrap().recovery =
            "482913-650724-193846-572019-836451-294705-618392-047561".to_string();
        assert!(s.bl_submit_cred());
        // 提交后弹窗进入忙碌，所有动作被挡住。
        assert!(s.bl.modal.as_ref().unwrap().busy);
        assert!(s.bl_busy());
        assert!(!s.bl_close_modal());
        wait_until_done(&mut s);
        assert!(s.bl.modal.is_none(), "成功后清空并关闭弹窗");
        assert!(!s.bl_busy());
        assert!(s.bl.unlocked_disks.contains(&1));
        assert!(s.bl.unlocked_vols.contains(&'E') && s.bl.unlocked_vols.contains(&'G'));
        let d = s.bl_selected_disk().unwrap();
        assert_eq!(d.state, DiskState::NotEncrypted);
        assert_eq!(disk_ui_state(d, true), BlDiskUiState::Unlocked);
        let note = &s.bl.success_note.as_ref().unwrap().1;
        assert!(note.contains("E:") && note.contains("G:") && note.contains("已完整解密"));
        assert!(s.bl.direct_error.is_none());
        assert!(s.pt_view.is_none(), "磁盘分区页需重新探测");
        assert!(s.hw.is_none(), "硬件页快照需失效");
    }

    #[test]
    fn desktop_direct_unlock_requires_desktop_and_shows_retry_error() {
        let mock = MockBackend::new(vec![locked('E'), locked('G')], vec![disk1_info()]);
        let mut s = app_with_mock(
            mock,
            vec![locked('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        // WinPE 下桌面直接解锁入口不可用。
        s.bl.env = RuntimeEnv::WinPe;
        assert!(!s.bl_direct_unlock(1));
        s.bl.env = RuntimeEnv::Desktop;
        assert!(s.bl_direct_unlock(1));
        wait_until_done(&mut s);
        let (disk, err) = s.bl.direct_error.as_ref().expect("直接解锁失败需显示错误");
        assert_eq!(*disk, 1);
        assert_eq!(err.code.as_deref(), Some("0x80310035"));
        assert!(s.bl.unlocked_disks.is_empty());
        // 关闭提示
        assert!(s.bl_dismiss_error());
        assert!(s.bl.direct_error.is_none());
    }

    #[test]
    fn tpm_only_modal_is_compact_and_blocks_submit() {
        let mock = MockBackend::new(vec![locked('E'), locked('G')], vec![disk1_info()]);
        let mut s = app_with_mock(
            mock,
            vec![
                VolumeInfo::locked(vid('E'), RuntimeEnv::Desktop, prot(&[ProtectorKind::Tpm])),
                VolumeInfo::locked(vid('G'), RuntimeEnv::Desktop, prot(&[ProtectorKind::Tpm])),
            ],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        assert!(s.bl_open_cred(1));
        let m = s.bl.modal.as_ref().unwrap();
        assert!(m.tpm_only);
        assert_eq!(m.error.as_ref().unwrap().code.as_deref(), Some("0x80310035"));
        assert!(!s.bl_handle_char('1'), "仅 TPM 不显示/不接收无用凭证输入");
        assert!(s.bl_submit_cred());
        assert_eq!(
            s.bl.modal.as_ref().unwrap().error.as_ref().unwrap().code.as_deref(),
            Some("0x80310035")
        );
        // 凭证弹窗关闭后可继续桌面直接解锁（由后端返回真实失败 / 成功）。
        assert!(s.bl_close_modal());
        assert!(s.bl.modal.is_none());
    }

    #[test]
    fn progress_tick_does_not_finish_until_core_confirms() {
        // 直接验证进度阶段状态与 fail-closed：query_progress 未确认时不会进入 done。
        let mock = MockBackend::new(
            vec![locked('G')],
            vec![disk_info(1, vec![part('G', "Work", 1, 1, false)])],
        );
        mock.inner.lock().unwrap().progress_script = vec![(40, false), (99, false), (100, true)];
        let live = Arc::new(Mutex::new(BlOpLive::default()));
        run_unlock_operation(
            &mock,
            RuntimeEnv::Desktop,
            &[vid('G')],
            &[vid('G')],
            BlOpMode::Credential(valid_recovery()),
            &live,
            Duration::ZERO,
        );
        let g = live.lock().unwrap().clone();
        assert_eq!(mock.inner.lock().unwrap().progress_calls.len(), 3);
        match g.outcome {
            BlOpOutcome::Done { error: None, .. } => {}
            other => panic!("expected done, got {other:?}"),
        }
        assert_eq!(g.pct, 100);
    }

    #[test]
    fn backend_selection_persists_across_enter_and_back() {
        let mock = MockBackend::new(
            vec![plain('E'), locked('G')],
            vec![disk_info(
                1,
                vec![
                    part('E', "Archive", 1, 0, false),
                    part('G', "Work", 1, 1, false),
                ],
            )],
        );
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_TOOLBOX;
        s.bl.backend = Arc::new(mock);
        assert!(s.bl_enter());
        assert!(s.bl.open);
        wait_until_done(&mut s);
        assert_eq!(s.bl.disks.len(), 1);
        assert_eq!(s.bl.selected, Some(1));
        assert_eq!(
            disk_ui_state(s.bl_selected_disk().unwrap(), false),
            BlDiskUiState::PartialLocked
        );
        assert!(s.bl_back());
        assert!(!s.bl.open);
    }

    #[test]
    fn auto_refresh_ignores_loading_and_respects_busy() {
        let mock = MockBackend::new(
            vec![plain('E')],
            vec![disk_info(1, vec![part('E', "Archive", 1, 0, false)])],
        );
        let mut s = app_with_mock(
            mock,
            vec![plain('E')],
            vec![disk_info(1, vec![part('E', "Archive", 1, 0, false)])],
        );
        s.bl.loading = true;
        assert!(!s.bl_auto_refresh_now());
        s.bl.loading = false;
        assert!(s.bl_auto_refresh_now());
    }

    #[test]
    fn unlabeled_partition_never_repeats_its_letter_in_copy() {
        let d = disk_info(0, vec![part('D', "", 1, 0, false)]);
        let disks = build_disks(vec![d], vec![plain('D')], RuntimeEnv::Desktop, None);
        let disk = &disks[0];
        assert_eq!(disk.all_parts_labels(), "D:");
        let info = detail_info(disk, RuntimeEnv::Desktop, BlDiskUiState::NotEncrypted, &[], None);
        assert!(!info.note_body.contains("D: D:"));
        assert!(!info.rows.iter().any(|(_, v)| v.contains("D: D:")));
    }
}
