//! BitLocker 整盘解锁核心模块（桌面 + WinPE 共用）。
//!
//! 目标：给工具箱 UI / 状态层 / 部署前检查提供可复用、fail-closed 的 BitLocker 能力。
//!
//! 重要语义（与产品规则一致）：
//! - **解锁 = 关闭 BitLocker 保护并完整解密**，不是临时会话解锁；只有 `NotEncrypted`
//!   （`ConversionStatus = FullyDecrypted` 且 `ProtectionStatus = Off`）才算通过。
//! - 可访问（已挂载 / 已临时解锁 / 正在运行的系统卷）不等于未加密；状态未知 / 读取失败
//!   绝不猜成未加密；WinPE 中 TPM 不可用。
//! - 凭证只在内存中使用，不写日志、不落盘；`SecretString` / `ExternalKey` 的 `Debug`
//!   固定脱敏，`Drop` 时用 volatile 写零清空。
//! - 查询 / 解锁 / 解密优先走系统自带 `fveapi.dll`（`LoadLibraryW` 动态加载，不进导入表），
//!   外部密钥桌面端走 WMI `Win32_EncryptableVolume.UnlockWithExternalKey`（PowerShell 脚本
//!   经 stdin 传入，密钥字节不出现在命令行 / 日志），WinPE 走 `manage-bde.exe -unlock
//!   -RecoveryKey <path>`（`manage-bde unlock` 对 .bek 外部密钥使用 `-RecoveryKey`；仅传
//!   .bek 路径，不传密钥内容，Command 直传参数无 shell 注入）。
//! - 所有操作调用返回 0 后都会重新查询状态做校验；调用成功但未确认完整解密时返回
//!   `OperationIncomplete`，绝不凭返回值宣称完成。
//! - 纯逻辑（错误映射、本地校验、.bek 解析、状态归类、部署前安全判定、混合状态计划）
//!   不依赖真实磁盘，全部可单元测试。

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ============================================================================
// 环境 / 卷标识
// ============================================================================

/// 运行环境。桌面与 WinPE 规则不同：WinPE 必须凭证解锁，TPM 不可用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeEnv {
    Desktop,
    WinPe,
}

impl RuntimeEnv {
    /// 通过现有环境探测判断当前运行环境。
    pub fn detect() -> Self {
        if crate::env::is_winpe() {
            RuntimeEnv::WinPe
        } else {
            RuntimeEnv::Desktop
        }
    }
}

/// 卷标识：盘符 / 挂载点 / 卷 GUID；`disk_index` 可由上层用 `hw::Snapshot` 关联。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct VolumeId {
    pub disk_index: Option<u32>,
    pub drive_letter: Option<char>,
    /// `\\?\Volume{...}\` 或裸 `Volume{...}`
    pub volume_guid: Option<String>,
    /// 挂载路径，如 `E:` 或 `C:\mount\data`
    pub mount_path: Option<String>,
    pub label: Option<String>,
}

impl VolumeId {
    pub fn from_letter(letter: char) -> Self {
        let letter = letter.to_ascii_uppercase();
        Self {
            drive_letter: Some(letter),
            mount_path: Some(format!("{letter}:")),
            ..Self::default()
        }
    }

    pub fn from_guid(guid: impl Into<String>) -> Self {
        Self {
            volume_guid: Some(guid.into()),
            ..Self::default()
        }
    }

    pub fn display_name(&self) -> String {
        if let Some(l) = self.drive_letter {
            return format!("{}:", l.to_ascii_uppercase());
        }
        if let Some(m) = &self.mount_path {
            if !m.trim().is_empty() {
                return m.trim_end_matches('\\').to_string();
            }
        }
        if let Some(g) = &self.volume_guid {
            let t = g.trim();
            if !t.is_empty() {
                return t.trim_end_matches('\\').to_string();
            }
        }
        if let Some(label) = &self.label {
            if !label.trim().is_empty() {
                return label.trim().to_string();
            }
        }
        "未命名卷".to_string()
    }
}

// ============================================================================
// 保护器 / 转换 / 卷状态
// ============================================================================

/// 保护器类型（UI 可据此展示可用凭证方式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProtectorKind {
    /// 48 位恢复密码 / Numerical Password
    RecoveryPassword,
    /// BitLocker 密码 / Passphrase
    BitLockerPassword,
    /// .bek 外部密钥 / External Key / Startup Key
    ExternalKey,
    Tpm,
    TpmPin,
    TpmStartupKey,
    TpmPinStartupKey,
    Certificate,
    Sid,
    Other(u32),
}

impl ProtectorKind {
    pub fn from_wmi_type(t: u32) -> Self {
        match t {
            1 => ProtectorKind::Tpm,
            2 => ProtectorKind::ExternalKey,
            3 => ProtectorKind::RecoveryPassword,
            4 => ProtectorKind::TpmPin,
            5 => ProtectorKind::TpmStartupKey,
            6 => ProtectorKind::TpmPinStartupKey,
            7 => ProtectorKind::Certificate,
            8 => ProtectorKind::BitLockerPassword,
            9 => ProtectorKind::Tpm,
            10 => ProtectorKind::Sid,
            other => ProtectorKind::Other(other),
        }
    }

    /// FVE 认证元素类型（fvetool 实测：1 恢复密码 / 2 PIN / 3 TPM / 4 外部密钥 / 8 密码）。
    pub fn from_fve_type(t: u32) -> Self {
        match t {
            1 => ProtectorKind::RecoveryPassword,
            2 => ProtectorKind::TpmPin,
            3 => ProtectorKind::Tpm,
            4 => ProtectorKind::ExternalKey,
            8 => ProtectorKind::BitLockerPassword,
            other => ProtectorKind::Other(other),
        }
    }

    pub fn is_tpm_family(self) -> bool {
        matches!(
            self,
            ProtectorKind::Tpm
                | ProtectorKind::TpmPin
                | ProtectorKind::TpmStartupKey
                | ProtectorKind::TpmPinStartupKey
        )
    }
}

/// 去重后的保护器集合。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectorSet {
    kinds: Vec<ProtectorKind>,
}

impl ProtectorSet {
    pub fn new(kinds: impl IntoIterator<Item = ProtectorKind>) -> Self {
        let set: BTreeSet<ProtectorKind> = kinds.into_iter().collect();
        Self {
            kinds: set.into_iter().collect(),
        }
    }

    pub fn empty() -> Self {
        Self { kinds: Vec::new() }
    }

    pub fn kinds(&self) -> &[ProtectorKind] {
        &self.kinds
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn contains(&self, kind: ProtectorKind) -> bool {
        self.kinds.contains(&kind)
    }

    pub fn has_tpm(&self) -> bool {
        self.kinds.iter().any(|k| k.is_tpm_family())
    }

    pub fn has_recovery_password(&self) -> bool {
        self.contains(ProtectorKind::RecoveryPassword)
    }

    pub fn has_bitlocker_password(&self) -> bool {
        self.contains(ProtectorKind::BitLockerPassword)
    }

    pub fn has_external_key(&self) -> bool {
        self.contains(ProtectorKind::ExternalKey)
    }

    pub fn has_credential_protector(&self) -> bool {
        self.has_recovery_password() || self.has_bitlocker_password() || self.has_external_key()
    }

    /// 非空且全部为 TPM 家族 → 仅 TPM 保护器。
    pub fn is_tpm_only(&self) -> bool {
        !self.kinds.is_empty() && self.kinds.iter().all(|k| k.is_tpm_family())
    }

    pub fn supports_credential(&self, kind: CredentialKind) -> bool {
        match kind {
            CredentialKind::RecoveryPassword => self.has_recovery_password(),
            CredentialKind::BitLockerPassword => self.has_bitlocker_password(),
            CredentialKind::ExternalKey => self.has_external_key(),
        }
    }

    pub fn available_credential_kinds(&self) -> Vec<CredentialKind> {
        let mut out = Vec::new();
        if self.has_recovery_password() {
            out.push(CredentialKind::RecoveryPassword);
        }
        if self.has_bitlocker_password() {
            out.push(CredentialKind::BitLockerPassword);
        }
        if self.has_external_key() {
            out.push(CredentialKind::ExternalKey);
        }
        out
    }
}

/// 凭证类型（不含秘密本身）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialKind {
    RecoveryPassword,
    BitLockerPassword,
    ExternalKey,
}

impl CredentialKind {
    pub fn label_zh(self) -> &'static str {
        match self {
            CredentialKind::RecoveryPassword => "恢复密码",
            CredentialKind::BitLockerPassword => "BitLocker 密码",
            CredentialKind::ExternalKey => ".bek 外部密钥",
        }
    }
}

/// 转换状态（对齐 WMI `GetConversionStatus` / FVE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionStatus {
    FullyDecrypted,
    FullyEncrypted,
    EncryptionInProgress,
    DecryptionInProgress,
    EncryptionPaused,
    DecryptionPaused,
    Unknown(u32),
}

impl ConversionStatus {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => ConversionStatus::FullyDecrypted,
            1 => ConversionStatus::FullyEncrypted,
            2 => ConversionStatus::EncryptionInProgress,
            3 => ConversionStatus::DecryptionInProgress,
            4 => ConversionStatus::EncryptionPaused,
            5 => ConversionStatus::DecryptionPaused,
            other => ConversionStatus::Unknown(other),
        }
    }

    pub fn is_fully_decrypted(self) -> bool {
        matches!(self, ConversionStatus::FullyDecrypted)
    }

    pub fn is_decrypting(self) -> bool {
        matches!(
            self,
            ConversionStatus::DecryptionInProgress | ConversionStatus::DecryptionPaused
        )
    }
}

/// 卷的 BitLocker 状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolumeStatus {
    /// 明确未加密 / 已完整解密（保护关闭 + 转换 FullyDecrypted）。
    NotEncrypted,
    /// 已加密且当前锁定。
    Locked,
    /// 已加密且当前可访问，但保护仍开启 / 未完整解密（session / 运行中的系统卷 / 暂停保护）。
    EncryptedAccessible,
    Decrypting {
        percent: Option<u8>,
    },
    Encrypting {
        percent: Option<u8>,
    },
    /// 状态未知 / 读取失败 / 字段矛盾（fail-closed，绝不当作未加密）。
    Unknown {
        detail: String,
    },
    /// WinPE 缺少 BitLocker 组件或 API 不可用。
    ComponentUnavailable {
        detail: String,
    },
}

impl VolumeStatus {
    pub fn is_confirmed_decrypted(&self) -> bool {
        matches!(self, VolumeStatus::NotEncrypted)
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, VolumeStatus::Unknown { .. })
    }

    pub fn is_component_unavailable(&self) -> bool {
        matches!(self, VolumeStatus::ComponentUnavailable { .. })
    }
}

/// 从底层读数（WMI / FVE）归类卷状态；纯函数，fail-closed。
///
/// `locked`: `Some(true)` = 明确锁定，`Some(false)` = 明确可访问，`None` = 未知。
/// 任何字段缺失或互相矛盾都返回 `Unknown`，只有明确“完全解密 + 保护关闭”才返回
/// `NotEncrypted`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawVolumeState {
    pub conversion: Option<ConversionStatus>,
    pub protection_on: Option<bool>,
    pub locked: Option<bool>,
    pub percent_complete: Option<u8>,
}

pub fn classify_volume(raw: &RawVolumeState) -> VolumeStatus {
    if raw.locked == Some(true) {
        if raw.conversion == Some(ConversionStatus::FullyDecrypted)
            && raw.protection_on == Some(false)
        {
            return VolumeStatus::Unknown {
                detail: "状态矛盾：卷标记为已锁定但显示已完全解密".to_string(),
            };
        }
        return VolumeStatus::Locked;
    }

    match raw.conversion {
        Some(ConversionStatus::FullyDecrypted) => match raw.protection_on {
            Some(false) => match raw.locked {
                Some(false) => VolumeStatus::NotEncrypted,
                Some(true) => VolumeStatus::Unknown {
                    detail: "状态矛盾：卷标记为已锁定但显示已完全解密".to_string(),
                },
                None => VolumeStatus::Unknown {
                    detail: "无法读取 BitLocker 锁定状态".to_string(),
                },
            },
            Some(true) => VolumeStatus::Unknown {
                detail: "状态矛盾：转换已完成但 BitLocker 保护仍开启".to_string(),
            },
            None => VolumeStatus::Unknown {
                detail: "无法读取 BitLocker 保护状态".to_string(),
            },
        },
        Some(ConversionStatus::DecryptionInProgress) | Some(ConversionStatus::DecryptionPaused) => {
            VolumeStatus::Decrypting {
                percent: raw.percent_complete,
            }
        }
        Some(ConversionStatus::EncryptionInProgress) | Some(ConversionStatus::EncryptionPaused) => {
            VolumeStatus::Encrypting {
                percent: raw.percent_complete,
            }
        }
        Some(ConversionStatus::FullyEncrypted) => match raw.locked {
            Some(false) => VolumeStatus::EncryptedAccessible,
            Some(true) => VolumeStatus::Locked,
            None => VolumeStatus::Unknown {
                detail: "无法读取 BitLocker 锁定状态".to_string(),
            },
        },
        Some(ConversionStatus::Unknown(n)) => VolumeStatus::Unknown {
            detail: format!("未知的转换状态值 {n}"),
        },
        None => VolumeStatus::Unknown {
            detail: "无法读取 BitLocker 转换状态".to_string(),
        },
    }
}

/// 单个卷的完整查询结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub id: VolumeId,
    pub env: RuntimeEnv,
    pub status: VolumeStatus,
    pub protectors: ProtectorSet,
    /// 明确读到保护状态时为 `Some`；读取失败为 `None`。
    pub protection_on: Option<bool>,
    pub conversion: Option<ConversionStatus>,
    pub percent_complete: Option<u8>,
    pub error: Option<BitLockerError>,
}

impl VolumeInfo {
    pub fn new(id: VolumeId, env: RuntimeEnv, status: VolumeStatus) -> Self {
        Self {
            id,
            env,
            status,
            protectors: ProtectorSet::empty(),
            protection_on: None,
            conversion: None,
            percent_complete: None,
            error: None,
        }
    }

    pub fn not_encrypted(id: VolumeId, env: RuntimeEnv) -> Self {
        Self {
            id,
            env,
            status: VolumeStatus::NotEncrypted,
            protectors: ProtectorSet::empty(),
            protection_on: Some(false),
            conversion: Some(ConversionStatus::FullyDecrypted),
            percent_complete: Some(100),
            error: None,
        }
    }

    pub fn locked(id: VolumeId, env: RuntimeEnv, protectors: ProtectorSet) -> Self {
        Self {
            id,
            env,
            status: VolumeStatus::Locked,
            protectors,
            protection_on: Some(true),
            conversion: Some(ConversionStatus::FullyEncrypted),
            percent_complete: None,
            error: None,
        }
    }

    pub fn encrypted_accessible(id: VolumeId, env: RuntimeEnv, protectors: ProtectorSet) -> Self {
        Self {
            id,
            env,
            status: VolumeStatus::EncryptedAccessible,
            protectors,
            protection_on: Some(true),
            conversion: Some(ConversionStatus::FullyEncrypted),
            percent_complete: None,
            error: None,
        }
    }

    pub fn unknown(id: VolumeId, env: RuntimeEnv, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            id,
            env,
            status: VolumeStatus::Unknown {
                detail: detail.clone(),
            },
            protectors: ProtectorSet::empty(),
            protection_on: None,
            conversion: None,
            percent_complete: None,
            error: Some(BitLockerError {
                code: BitLockerErrorCode::StatusUnknown,
                windows_code: None,
                message: detail,
            }),
        }
    }

    pub fn component_unavailable(id: VolumeId, env: RuntimeEnv, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            id,
            env,
            status: VolumeStatus::ComponentUnavailable {
                detail: detail.clone(),
            },
            protectors: ProtectorSet::empty(),
            protection_on: None,
            conversion: None,
            percent_complete: None,
            error: Some(BitLockerError {
                code: BitLockerErrorCode::ComponentUnavailable,
                windows_code: None,
                message: detail,
            }),
        }
    }

    /// 只有明确读到「保护关闭（ProtectionStatus Off）+ 转换已完成（ConversionStatus
    /// FullyDecrypted）」才返回 true；任一字段缺失或矛盾都 fail-closed。
    pub fn is_confirmed_decrypted(&self) -> bool {
        matches!(self.status, VolumeStatus::NotEncrypted)
            && self.protection_on == Some(false)
            && self.conversion == Some(ConversionStatus::FullyDecrypted)
    }

    pub fn is_tpm_only(&self) -> bool {
        self.protectors.is_tpm_only()
    }
}

// ============================================================================
// 错误码与错误映射
// ============================================================================

/// UI 可用的稳定错误码。Windows 错误码映射见 [`map_windows_code`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BitLockerErrorCode {
    /// 0x80310027：恢复密码 / BitLocker 密码错误，或处于反暴力破解等待。
    InvalidCredential,
    /// 0x80310033：保护器不匹配 / 未启用对应保护器（含无外部密钥保护器）。
    ProtectorMismatchOrMissing,
    /// 0x80310035：没有可用解锁保护器（仅 TPM，或 PE 中 TPM 不可用）。
    NoUsableProtectorOrTpmOnly,
    /// 0x80070005：需要管理员权限。
    AccessDenied,
    /// 0x80070490：磁盘已断开 / 脱机。
    VolumeDisconnected,
    /// 0x8007045D：I/O 错误（解密未完成，保护仍开启）。
    IoError,
    /// 0x80310000：卷仍锁定。
    VolumeLocked,
    /// 0x80310008：卷未启用 BitLocker。
    VolumeNotEncrypted,
    /// 不是 BitLocker 卷（本地语义；系统错误 0x80310049 实际为 FVE_E_NO_LICENSE，
    /// 不会映射到这里，也不会被当作未加密放行）。
    NotBitLockerVolume,
    /// 0x80310029：启用了自动解锁，需先清除自动解锁密钥。
    AutoUnlockEnabled,
    /// 0x80070057：参数无效。
    InvalidArgument,
    /// 本地校验：凭证为空。
    EmptyCredential,
    /// 本地校验：恢复密码不是 48 位数字。
    RecoveryPasswordLength,
    /// 本地校验：恢复密码包含非法字符。
    RecoveryPasswordInvalidFormat,
    /// 本地校验：BitLocker 密码少于 8 个字符。
    PasswordTooShort,
    /// 本地校验：未选择 .bek 文件。
    BekFileMissing,
    /// 本地校验：.bek 文件不可读。
    BekFileUnreadable,
    /// 本地校验：.bek 文件格式无效。
    BekFileInvalid,
    /// WinPE 缺少 BitLocker 组件或 API 不可用。
    ComponentUnavailable,
    /// 状态未知 / 读取失败（fail-closed）。
    StatusUnknown,
    /// 操作返回成功但状态校验未确认完成。
    OperationIncomplete,
    /// 其他 Windows / 系统错误码。
    Other(u32),
}

impl BitLockerErrorCode {
    pub fn windows_code(self) -> Option<u32> {
        match self {
            BitLockerErrorCode::InvalidCredential => Some(0x8031_0027),
            BitLockerErrorCode::ProtectorMismatchOrMissing => Some(0x8031_0033),
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly => Some(0x8031_0035),
            BitLockerErrorCode::AccessDenied => Some(0x8007_0005),
            BitLockerErrorCode::VolumeDisconnected => Some(0x8007_0490),
            BitLockerErrorCode::IoError => Some(0x8007_045D),
            BitLockerErrorCode::VolumeLocked => Some(0x8031_0000),
            BitLockerErrorCode::VolumeNotEncrypted => Some(0x8031_0008),
            BitLockerErrorCode::NotBitLockerVolume => None,
            BitLockerErrorCode::AutoUnlockEnabled => Some(0x8031_0029),
            BitLockerErrorCode::InvalidArgument => Some(0x8007_0057),
            BitLockerErrorCode::Other(c) => Some(c),
            _ => None,
        }
    }

    /// 稳定字符串码，便于日志 / 状态层持久化（不含任何凭证）。
    pub fn stable_code(self) -> &'static str {
        match self {
            BitLockerErrorCode::InvalidCredential => "BL_INVALID_CREDENTIAL",
            BitLockerErrorCode::ProtectorMismatchOrMissing => "BL_PROTECTOR_MISMATCH",
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly => "BL_NO_USABLE_PROTECTOR",
            BitLockerErrorCode::AccessDenied => "BL_ACCESS_DENIED",
            BitLockerErrorCode::VolumeDisconnected => "BL_VOLUME_DISCONNECTED",
            BitLockerErrorCode::IoError => "BL_IO_ERROR",
            BitLockerErrorCode::VolumeLocked => "BL_VOLUME_LOCKED",
            BitLockerErrorCode::VolumeNotEncrypted => "BL_VOLUME_NOT_ENCRYPTED",
            BitLockerErrorCode::NotBitLockerVolume => "BL_NOT_BITLOCKER_VOLUME",
            BitLockerErrorCode::AutoUnlockEnabled => "BL_AUTO_UNLOCK_ENABLED",
            BitLockerErrorCode::InvalidArgument => "BL_INVALID_ARGUMENT",
            BitLockerErrorCode::EmptyCredential => "BL_LOCAL_EMPTY_CREDENTIAL",
            BitLockerErrorCode::RecoveryPasswordLength => "BL_LOCAL_RECOVERY_LENGTH",
            BitLockerErrorCode::RecoveryPasswordInvalidFormat => "BL_LOCAL_RECOVERY_FORMAT",
            BitLockerErrorCode::PasswordTooShort => "BL_LOCAL_PASSWORD_TOO_SHORT",
            BitLockerErrorCode::BekFileMissing => "BL_LOCAL_BEK_MISSING",
            BitLockerErrorCode::BekFileUnreadable => "BL_LOCAL_BEK_UNREADABLE",
            BitLockerErrorCode::BekFileInvalid => "BL_LOCAL_BEK_INVALID",
            BitLockerErrorCode::ComponentUnavailable => "BL_COMPONENT_UNAVAILABLE",
            BitLockerErrorCode::StatusUnknown => "BL_STATUS_UNKNOWN",
            BitLockerErrorCode::OperationIncomplete => "BL_OPERATION_INCOMPLETE",
            BitLockerErrorCode::Other(_) => "BL_OTHER",
        }
    }

    pub fn message_zh(self) -> String {
        match self {
            BitLockerErrorCode::InvalidCredential => {
                "恢复密码或 BitLocker 密码不正确；连续错误可能触发反暴力破解等待，期间即使输入正确也会被拒绝，请稍后再试".to_string()
            }
            BitLockerErrorCode::ProtectorMismatchOrMissing => {
                "该磁盘没有对应的保护器：外部密钥不匹配，或未启用该类型的保护器".to_string()
            }
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly => {
                "没有可用的解锁保护器（仅 TPM 保护器，或 WinPE 中 TPM 不可用）".to_string()
            }
            BitLockerErrorCode::AccessDenied => {
                "需要管理员权限，请右键以管理员身份运行".to_string()
            }
            BitLockerErrorCode::VolumeDisconnected => {
                "磁盘已断开或脱机，请检查连接后重试".to_string()
            }
            BitLockerErrorCode::IoError => {
                "解密过程发生 I/O 错误，未完成，BitLocker 保护仍开启".to_string()
            }
            BitLockerErrorCode::VolumeLocked => {
                "卷仍处于 BitLocker 锁定状态，请先解锁".to_string()
            }
            BitLockerErrorCode::VolumeNotEncrypted => "该卷未启用 BitLocker".to_string(),
            BitLockerErrorCode::NotBitLockerVolume => "该卷不是 BitLocker 卷".to_string(),
            BitLockerErrorCode::AutoUnlockEnabled => {
                "该卷启用了自动解锁，需先清除自动解锁密钥再解密".to_string()
            }
            BitLockerErrorCode::InvalidArgument => "参数无效".to_string(),
            BitLockerErrorCode::EmptyCredential => "请输入凭证".to_string(),
            BitLockerErrorCode::RecoveryPasswordLength => "恢复密码必须为 48 位数字".to_string(),
            BitLockerErrorCode::RecoveryPasswordInvalidFormat => {
                "恢复密码只能包含数字与分组分隔符（- 或空格）".to_string()
            }
            BitLockerErrorCode::PasswordTooShort => {
                "BitLocker 密码至少需要 8 个字符".to_string()
            }
            BitLockerErrorCode::BekFileMissing => "请选择 .bek 外部密钥文件".to_string(),
            BitLockerErrorCode::BekFileUnreadable => "无法读取 .bek 文件".to_string(),
            BitLockerErrorCode::BekFileInvalid => "不是有效的 .bek 外部密钥文件".to_string(),
            BitLockerErrorCode::ComponentUnavailable => {
                "WinPE 缺少 BitLocker 组件（FVE API / manage-bde）或 API 不可用".to_string()
            }
            BitLockerErrorCode::StatusUnknown => {
                "无法读取 BitLocker 状态，已按未知处理（不会猜测为未加密）".to_string()
            }
            BitLockerErrorCode::OperationIncomplete => {
                "操作返回成功，但状态校验未确认已完整解密".to_string()
            }
            BitLockerErrorCode::Other(c) => format!("BitLocker 操作失败（错误码 0x{c:08X}）"),
        }
    }
}

/// 把 Windows 错误码 / HRESULT 映射到稳定错误码。
pub fn map_windows_code(code: u32) -> BitLockerErrorCode {
    match code {
        0x8031_0027 => BitLockerErrorCode::InvalidCredential,
        // WMI UnlockWithExternalKey 在外部密钥不匹配时返回 ERROR_INVALID_PASSWORD。
        0x8007_0056 | 86 => BitLockerErrorCode::InvalidCredential,
        0x8031_0033 => BitLockerErrorCode::ProtectorMismatchOrMissing,
        // 产品错误码契约：仅 TPM / 无可用凭证保护器返回 0x80310035。
        // 注：同一个系统码在 FVE 里也用于恢复密码格式错误，但本地校验已先行阻断格式输入。
        0x8031_0035 => BitLockerErrorCode::NoUsableProtectorOrTpmOnly,
        0x8007_0005 | 5 => BitLockerErrorCode::AccessDenied,
        // BitLocker 工具在卷不存在/不可访问时返回 Element not found (0x80070490)；
        // 同时覆盖 Win32 ERROR_DEVICE_NOT_CONNECTED (0x8007048F)。
        0x8007_0490 | 1168 | 0x8007_048F | 1167 => BitLockerErrorCode::VolumeDisconnected,
        0x8007_045D | 1117 => BitLockerErrorCode::IoError,
        0x8031_0000 => BitLockerErrorCode::VolumeLocked,
        0x8031_0008 => BitLockerErrorCode::VolumeNotEncrypted,
        // 0x80310049 是 FVE_E_NO_LICENSE（系统不含/未授权 BitLocker），不是“未加密”，
        // 绝不能映射成 NotEncrypted/NotBitLockerVolume 而被放行。
        0x8031_0029 => BitLockerErrorCode::AutoUnlockEnabled,
        0x8007_0057 | 87 => BitLockerErrorCode::InvalidArgument,
        other => BitLockerErrorCode::Other(other),
    }
}

/// 把有符号 HRESULT 映射到稳定错误码。
pub fn map_hresult(hr: i32) -> BitLockerErrorCode {
    map_windows_code(hr as u32)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitLockerError {
    pub code: BitLockerErrorCode,
    /// 触发该错误的原始 Windows 错误码（本地校验错误为 `None`）。
    pub windows_code: Option<u32>,
    pub message: String,
}

impl BitLockerError {
    pub fn from_windows_code(code: u32) -> Self {
        let mapped = map_windows_code(code);
        let message = if code == 0x8031_0049 {
            "当前 Windows 版本不包含 BitLocker 组件或未授权（FVE_E_NO_LICENSE）".to_string()
        } else {
            mapped.message_zh()
        };
        Self {
            code: mapped,
            windows_code: Some(code),
            message,
        }
    }

    pub fn from_hresult(hr: i32) -> Self {
        Self::from_windows_code(hr as u32)
    }

    pub fn local(code: BitLockerErrorCode) -> Self {
        Self {
            code,
            windows_code: code.windows_code(),
            message: code.message_zh(),
        }
    }

    pub fn custom(code: BitLockerErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            windows_code: code.windows_code(),
            message: message.into(),
        }
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    pub fn display_code(&self) -> String {
        match self.windows_code.or_else(|| self.code.windows_code()) {
            Some(c) => format!("0x{c:08X}"),
            None => self.code.stable_code().to_string(),
        }
    }
}

impl fmt::Display for BitLockerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.display_code(), self.message)
    }
}

impl std::error::Error for BitLockerError {}

// ============================================================================
// 凭证 / 秘密 / .bek 解析 / 本地校验
// ============================================================================

fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: b 是有效可写引用；volatile 防止优化掉清零。
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

fn zeroize_u16(buf: &mut [u16]) {
    for x in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(x, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// 含密钥的临时字符串：所有离开路径（含早退/panic 展开）在 Drop 时清零。
struct ZeroizingString(String);

impl ZeroizingString {
    fn new(s: String) -> Self {
        Self(s)
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn as_mut_string(&mut self) -> &mut String {
        &mut self.0
    }
}

impl Drop for ZeroizingString {
    fn drop(&mut self) {
        // SAFETY: 先清零字节再让 String 正常释放；Drop 中不读取内容。
        unsafe {
            zeroize_bytes(self.0.as_bytes_mut());
        }
    }
}

/// 内存中的秘密字符串：`Debug` 脱敏，`Drop` 时清零。
pub struct SecretString {
    inner: String,
}

impl SecretString {
    fn new(s: String) -> Self {
        Self { inner: s }
    }

    pub fn as_str(&self) -> &str {
        &self.inner
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn clear(&mut self) {
        // SAFETY: 先把字节写零再清空；中间不会把内容当作 &str 读取。
        unsafe {
            let bytes = self.inner.as_bytes_mut();
            zeroize_bytes(bytes);
        }
        self.inner.clear();
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.clear();
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([已隐藏])")
    }
}

/// 解析后的 256-bit 外部密钥（.bek）。`Debug` 脱敏，`Drop` 时清零。
pub struct ExternalKey {
    bytes: [u8; 32],
    path: Option<PathBuf>,
}

impl ExternalKey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn clear(&mut self) {
        zeroize_bytes(&mut self.bytes);
        self.path = None;
    }
}

impl Drop for ExternalKey {
    fn drop(&mut self) {
        self.clear();
    }
}

impl fmt::Debug for ExternalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ExternalKey([已隐藏])")
    }
}

/// 已通过本地校验的凭证。仅在内存中使用；不实现 `Clone`，用完即 drop 清零。
pub enum ValidatedCredential {
    RecoveryPassword(SecretString),
    BitLockerPassword(SecretString),
    ExternalKey(ExternalKey),
}

impl ValidatedCredential {
    pub fn kind(&self) -> CredentialKind {
        match self {
            ValidatedCredential::RecoveryPassword(_) => CredentialKind::RecoveryPassword,
            ValidatedCredential::BitLockerPassword(_) => CredentialKind::BitLockerPassword,
            ValidatedCredential::ExternalKey(_) => CredentialKind::ExternalKey,
        }
    }

    pub fn clear(&mut self) {
        match self {
            ValidatedCredential::RecoveryPassword(s)
            | ValidatedCredential::BitLockerPassword(s) => s.clear(),
            ValidatedCredential::ExternalKey(k) => k.clear(),
        }
    }
}

impl fmt::Debug for ValidatedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValidatedCredential::RecoveryPassword(_) => {
                f.write_str("ValidatedCredential::RecoveryPassword([已隐藏])")
            }
            ValidatedCredential::BitLockerPassword(_) => {
                f.write_str("ValidatedCredential::BitLockerPassword([已隐藏])")
            }
            ValidatedCredential::ExternalKey(_) => {
                f.write_str("ValidatedCredential::ExternalKey([已隐藏])")
            }
        }
    }
}

/// 把 48 位恢复密码规范化为 8 组 6 位（`xxxxxx-xxxxxx-...`）。
/// 输入允许空格 / 连字符作为分组分隔符；其他字符报错。
pub fn normalize_recovery_password(input: &str) -> Result<String, BitLockerError> {
    if input.is_empty() {
        return Err(BitLockerError::local(BitLockerErrorCode::EmptyCredential));
    }
    let mut digits = ZeroizingString::new(String::new());
    for ch in input.chars() {
        if ch.is_ascii_digit() {
            digits.as_mut_string().push(ch);
        } else if ch == '-' || ch.is_whitespace() {
            continue;
        } else {
            return Err(BitLockerError::local(
                BitLockerErrorCode::RecoveryPasswordInvalidFormat,
            ));
        }
    }
    if digits.as_str().is_empty() {
        return Err(BitLockerError::local(BitLockerErrorCode::EmptyCredential));
    }
    if digits.as_str().len() != 48 {
        return Err(
            BitLockerError::local(BitLockerErrorCode::RecoveryPasswordLength).with_message(
                format!("恢复密码必须为 48 位数字（当前 {} 位）", digits.as_str().len()),
            ),
        );
    }
    let mut out = String::with_capacity(55);
    for (i, ch) in digits.as_str().chars().enumerate() {
        if i > 0 && i % 6 == 0 {
            out.push('-');
        }
        out.push(ch);
    }
    Ok(out)
}

/// 本地校验恢复密码并返回已校验凭证。
pub fn validate_recovery_password(input: &str) -> Result<ValidatedCredential, BitLockerError> {
    let normalized = normalize_recovery_password(input)?;
    Ok(ValidatedCredential::RecoveryPassword(SecretString::new(
        normalized,
    )))
}

/// 本地校验 BitLocker 密码（至少 8 个字符，区分大小写，不裁剪空白）。
pub fn validate_bitlocker_password(input: &str) -> Result<ValidatedCredential, BitLockerError> {
    if input.is_empty() {
        return Err(BitLockerError::local(BitLockerErrorCode::EmptyCredential));
    }
    if input.contains('\0') {
        return Err(BitLockerError::local(BitLockerErrorCode::InvalidArgument)
            .with_message("BitLocker 密码不能包含 NUL 字符"));
    }
    if input.chars().count() < 8 {
        return Err(BitLockerError::local(BitLockerErrorCode::PasswordTooShort));
    }
    Ok(ValidatedCredential::BitLockerPassword(SecretString::new(
        input.to_string(),
    )))
}

const BEK_HEADER_LEN: usize = 48;
const BEK_VALUE_TYPE_KEY: u16 = 0x0001;
const BEK_VALUE_TYPE_EXTERNAL_KEY: u16 = 0x0009;
const BEK_MAX_FILE_LEN: usize = 64 * 1024;

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// 解析 .bek 外部密钥文件字节（纯函数，不落盘）。
///
/// 结构（libbde / BDE 规范）：
/// - 48 字节 BEK 头：offset 4 version=1，offset 8 header size=48；
/// - 48 字节起是顶层 metadata entry（8 字节头：size/type/value_type/version，
///   value_type=9 External Key）；
/// - value data 前 24 字节为 external key header（16 GUID + 8 FILETIME）；
/// - 之后是 property metadata entries；其中 value_type=1 (KEY) 的条目，值数据前 4 字节
///   为 encryption method，随后恰好 32 字节为外部密钥。
pub fn parse_bek_bytes(bytes: &[u8]) -> Result<ExternalKey, BitLockerError> {
    let invalid = || BitLockerError::local(BitLockerErrorCode::BekFileInvalid);
    if bytes.len() < BEK_HEADER_LEN + 8 || bytes.len() > BEK_MAX_FILE_LEN {
        return Err(invalid());
    }
    let version = le_u32(bytes, 4).ok_or_else(invalid)?;
    let header_size = le_u32(bytes, 8).ok_or_else(invalid)?;
    if version != 1 || header_size != BEK_HEADER_LEN as u32 {
        return Err(invalid());
    }
    let metadata_size = le_u32(bytes, 0).ok_or_else(invalid)? as usize;
    let metadata_size_copy = le_u32(bytes, 12).ok_or_else(invalid)? as usize;
    if metadata_size < BEK_HEADER_LEN
        || metadata_size > bytes.len()
        || metadata_size_copy != metadata_size
    {
        return Err(invalid());
    }
    let data = &bytes[..metadata_size];

    let entry_size = le_u16(data, BEK_HEADER_LEN).ok_or_else(invalid)? as usize;
    let value_type = le_u16(data, BEK_HEADER_LEN + 4).ok_or_else(invalid)?;
    if value_type != BEK_VALUE_TYPE_EXTERNAL_KEY
        || entry_size < 8
        || BEK_HEADER_LEN + entry_size > data.len()
    {
        return Err(invalid());
    }
    let value_data = &data[BEK_HEADER_LEN + 8..BEK_HEADER_LEN + entry_size];
    if value_data.len() < 24 {
        return Err(invalid());
    }

    let mut pos = 24usize;
    while pos + 8 <= value_data.len() {
        let psize = le_u16(value_data, pos).ok_or_else(invalid)? as usize;
        if psize == 0 {
            // 剩余填充区必须全 0
            if value_data[pos..].iter().all(|&b| b == 0) {
                break;
            }
            return Err(invalid());
        }
        if psize < 8 || pos + psize > value_data.len() {
            return Err(invalid());
        }
        let ptype = le_u16(value_data, pos + 4).ok_or_else(invalid)?;
        if ptype == BEK_VALUE_TYPE_KEY {
            let pdata = &value_data[pos + 8..pos + psize];
            if pdata.len() != 4 + 32 {
                return Err(invalid());
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&pdata[4..36]);
            if key.iter().all(|&b| b == 0) {
                return Err(invalid());
            }
            let parsed = ExternalKey {
                bytes: key,
                path: None,
            };
            zeroize_bytes(&mut key);
            return Ok(parsed);
        }
        pos += psize;
    }
    Err(invalid())
}

/// 读取 .bek 外部密钥文件（只读、不复制、不转存；内容不写日志）。
pub fn read_bek_file(path: &Path) -> Result<ExternalKey, BitLockerError> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return Err(BitLockerError::local(BitLockerErrorCode::BekFileMissing));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(BitLockerError::local(BitLockerErrorCode::BekFileUnreadable));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "bek" {
        return Err(BitLockerError::local(BitLockerErrorCode::BekFileInvalid)
            .with_message("只能选择 .bek 外部密钥文件"));
    }
    let meta = std::fs::metadata(path)
        .map_err(|_| BitLockerError::local(BitLockerErrorCode::BekFileUnreadable))?;
    if !meta.is_file() || meta.len() > BEK_MAX_FILE_LEN as u64 {
        return Err(BitLockerError::local(BitLockerErrorCode::BekFileUnreadable));
    }
    let mut bytes = std::fs::read(path)
        .map_err(|_| BitLockerError::local(BitLockerErrorCode::BekFileUnreadable))?;
    let parsed = parse_bek_bytes(&bytes);
    zeroize_bytes(&mut bytes);
    let mut key = parsed?;
    key.path = Some(path.to_path_buf());
    Ok(key)
}

/// 本地预检：当前已知保护器是否可能支持该凭证类型。
///
/// - 保护器列表未知（空）时不拦截，交给系统 API 返回真实错误码；
/// - 仅 TPM 保护器 → 0x80310035；
/// - 有保护器但没有对应凭证类型 → 0x80310033。
pub fn check_credential_supported(
    protectors: &ProtectorSet,
    env: RuntimeEnv,
    kind: CredentialKind,
) -> Result<(), BitLockerErrorCode> {
    if protectors.is_empty() {
        return Ok(());
    }
    if protectors.is_tpm_only() {
        return Err(BitLockerErrorCode::NoUsableProtectorOrTpmOnly);
    }
    if !protectors.supports_credential(kind) {
        return Err(BitLockerErrorCode::ProtectorMismatchOrMissing);
    }
    // WinPE 中 TPM 不可用，但凭证保护器存在时仍可用对应凭证解锁；
    // 仅 TPM 的情况已在上面统一返回 0x80310035。
    let _ = env;
    Ok(())
}

// ============================================================================
// 安全判定 / 部署前检查 / 混合状态计划（纯函数）
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafetyBlockKind {
    Locked,
    EncryptedAccessible,
    Converting,
    ProtectionOn,
    NotFullyDecrypted,
    Unknown,
    ComponentUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyBlock {
    pub volume: String,
    pub kind: SafetyBlockKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyDecision {
    pub allowed: bool,
    pub blocks: Vec<SafetyBlock>,
}

impl SafetyDecision {
    pub fn ok() -> Self {
        Self {
            allowed: true,
            blocks: Vec::new(),
        }
    }

    pub fn reasons(&self) -> Vec<String> {
        self.blocks.iter().map(|b| b.message.clone()).collect()
    }
}

/// 单卷 fail-closed 判定：只有明确未加密且完整解密才无 block。
pub fn check_volume_safety(info: &VolumeInfo) -> Option<SafetyBlock> {
    let name = info.id.display_name();
    let mk = |kind: SafetyBlockKind, detail: &str| SafetyBlock {
        volume: name.clone(),
        kind,
        message: format!("{name}：{detail}"),
    };
    match &info.status {
        VolumeStatus::NotEncrypted => {
            match info.protection_on {
                Some(false) => {}
                Some(true) => {
                    return Some(mk(
                        SafetyBlockKind::ProtectionOn,
                        "BitLocker 保护仍开启，不能视为未加密",
                    ));
                }
                None => {
                    return Some(mk(
                        SafetyBlockKind::Unknown,
                        "无法确认 BitLocker 保护已关闭（字段缺失）",
                    ));
                }
            }
            match info.conversion {
                Some(c) if c.is_fully_decrypted() => {}
                Some(_) => {
                    return Some(mk(
                        SafetyBlockKind::NotFullyDecrypted,
                        "BitLocker 转换状态不是已完整解密",
                    ));
                }
                None => {
                    return Some(mk(
                        SafetyBlockKind::Unknown,
                        "无法确认 BitLocker 转换已完成（字段缺失）",
                    ));
                }
            }
            None
        }
        VolumeStatus::Locked => Some(mk(SafetyBlockKind::Locked, "BitLocker 卷仍处于锁定状态")),
        VolumeStatus::EncryptedAccessible => Some(mk(
            SafetyBlockKind::EncryptedAccessible,
            "BitLocker 保护仍开启（可访问不等于未加密，临时解锁不等于已解密）",
        )),
        VolumeStatus::Decrypting { percent } => Some(mk(
            SafetyBlockKind::Converting,
            &format!(
                "BitLocker 仍在解密中（{}）",
                percent
                    .map(|p| format!("{p}%"))
                    .unwrap_or_else(|| "进度未知".into())
            ),
        )),
        VolumeStatus::Encrypting { .. } => {
            Some(mk(SafetyBlockKind::Converting, "BitLocker 仍在加密中"))
        }
        VolumeStatus::Unknown { detail } => Some(mk(
            SafetyBlockKind::Unknown,
            &format!("BitLocker 状态未知或读取失败：{detail}"),
        )),
        VolumeStatus::ComponentUnavailable { detail } => Some(mk(
            SafetyBlockKind::ComponentUnavailable,
            &format!("BitLocker 组件/API 不可用：{detail}"),
        )),
    }
}

/// 部署 / 格式化前检查：目标卷 + 所有依赖卷（待用分区）必须全部明确未加密且完整解密。
pub fn check_deploy_preflight(target: &VolumeInfo, dependencies: &[VolumeInfo]) -> SafetyDecision {
    let mut blocks = Vec::new();
    if let Some(b) = check_volume_safety(target) {
        blocks.push(b);
    }
    for dep in dependencies {
        if let Some(b) = check_volume_safety(dep) {
            blocks.push(b);
        }
    }
    SafetyDecision {
        allowed: blocks.is_empty(),
        blocks,
    }
}

/// 部署前检查（只有状态列表时）。空列表无法确认任何卷未加密，fail-closed。
pub fn check_deploy_preflight_all(volumes: &[VolumeInfo]) -> SafetyDecision {
    if volumes.is_empty() {
        return SafetyDecision {
            allowed: false,
            blocks: vec![SafetyBlock {
                volume: "全部".to_string(),
                kind: SafetyBlockKind::Unknown,
                message: "未检查到任何卷，无法确认未加密/已完整解密".to_string(),
            }],
        };
    }
    let mut blocks = Vec::new();
    for v in volumes {
        if let Some(b) = check_volume_safety(v) {
            blocks.push(b);
        }
    }
    SafetyDecision {
        allowed: blocks.is_empty(),
        blocks,
    }
}

/// 磁盘级 BitLocker 状态（用于 UI 标签）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    /// 全部明确未加密 / 已完整解密
    NotEncrypted,
    /// 全部仍受保护（没有未加密分区）
    Locked,
    /// 混合：有已解锁/未加密分区，也有仍受保护/锁定分区
    PartialLocked,
    Decrypting,
    Encrypting,
    /// 全部受保护分区都只有 TPM 保护器
    TpmOnly,
    Unknown,
    ComponentUnavailable,
}

pub fn classify_disk_state(volumes: &[VolumeInfo]) -> DiskState {
    if volumes.iter().any(|v| v.status.is_component_unavailable()) {
        return DiskState::ComponentUnavailable;
    }
    if volumes.iter().any(|v| v.status.is_unknown()) {
        return DiskState::Unknown;
    }
    if volumes
        .iter()
        .any(|v| matches!(v.status, VolumeStatus::Decrypting { .. }))
    {
        return DiskState::Decrypting;
    }
    if volumes
        .iter()
        .any(|v| matches!(v.status, VolumeStatus::Encrypting { .. }))
    {
        return DiskState::Encrypting;
    }
    if volumes.is_empty() {
        return DiskState::Unknown;
    }
    let protected: Vec<&VolumeInfo> = volumes
        .iter()
        .filter(|v| !v.is_confirmed_decrypted())
        .collect();
    if protected.is_empty() {
        return DiskState::NotEncrypted;
    }
    if protected.len() == volumes.len() {
        if protected.iter().all(|v| v.protectors.is_tpm_only()) {
            return DiskState::TpmOnly;
        }
        return DiskState::Locked;
    }
    DiskState::PartialLocked
}

/// 整盘解锁计划：跳过已解锁 / 未加密分区，只处理仍锁定 / 仍受保护分区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUnlockPlan {
    /// 仍需要处理（锁定 / 可访问但仍加密 / 解密中待续）的分区
    pub targets: Vec<VolumeId>,
    /// 已完整解密 / 未加密，直接跳过的分区
    pub skipped: Vec<VolumeId>,
    /// 目标中仅 TPM 保护器的分区
    pub tpm_only: Vec<VolumeId>,
    /// 是否需要凭证（WinPE 恒 true；桌面存在锁定分区时需要凭证回退）
    pub needs_credential: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskUnlockPlanResult {
    AlreadyDecrypted { skipped: Vec<VolumeId> },
    Ready(DiskUnlockPlan),
    Blocked(Vec<SafetyBlock>),
}

/// 计算整盘解锁计划。未知 / 组件不可用 / 状态矛盾一律 Blocked（fail-closed）。
pub fn plan_disk_unlock(volumes: &[VolumeInfo], env: RuntimeEnv) -> DiskUnlockPlanResult {
    if volumes.is_empty() {
        return DiskUnlockPlanResult::Blocked(vec![SafetyBlock {
            volume: "全部".to_string(),
            kind: SafetyBlockKind::Unknown,
            message: "未枚举到任何卷，无法确认磁盘未加密".to_string(),
        }]);
    }
    let mut blocks = Vec::new();
    for v in volumes {
        if let Some(b) = check_volume_safety(v) {
            match b.kind {
                SafetyBlockKind::Locked
                | SafetyBlockKind::EncryptedAccessible
                | SafetyBlockKind::Converting => {}
                SafetyBlockKind::ProtectionOn
                | SafetyBlockKind::NotFullyDecrypted
                | SafetyBlockKind::Unknown
                | SafetyBlockKind::ComponentUnavailable => blocks.push(b),
            }
        }
    }
    if !blocks.is_empty() {
        return DiskUnlockPlanResult::Blocked(blocks);
    }

    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    let mut tpm_only = Vec::new();
    let mut has_locked = false;
    for v in volumes {
        if v.is_confirmed_decrypted() {
            skipped.push(v.id.clone());
        } else {
            targets.push(v.id.clone());
            if v.protectors.is_tpm_only() {
                tpm_only.push(v.id.clone());
            }
            if matches!(v.status, VolumeStatus::Locked) {
                has_locked = true;
            }
        }
    }
    if targets.is_empty() {
        return DiskUnlockPlanResult::AlreadyDecrypted { skipped };
    }
    DiskUnlockPlanResult::Ready(DiskUnlockPlan {
        targets,
        skipped,
        tpm_only,
        needs_credential: env == RuntimeEnv::WinPe || has_locked,
    })
}

/// 重试剩余分区：只返回仍非“已完整解密”的已知卷（未知状态不进入重试）。
pub fn remaining_unlock_targets(volumes: &[VolumeInfo]) -> Vec<VolumeId> {
    volumes
        .iter()
        .filter(|v| {
            !matches!(
                v.status,
                VolumeStatus::Unknown { .. } | VolumeStatus::ComponentUnavailable { .. }
            ) && !v.is_confirmed_decrypted()
        })
        .map(|v| v.id.clone())
        .collect()
}

/// 解密进度 / 完成状态。`fully_decrypted` 只在重新查询确认后为 true。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptProgress {
    pub volume: VolumeId,
    pub status: VolumeStatus,
    pub conversion: Option<ConversionStatus>,
    pub percent_complete: Option<u8>,
    pub protection_on: Option<bool>,
    pub fully_decrypted: bool,
}

impl DecryptProgress {
    pub fn from_volume(info: &VolumeInfo) -> Self {
        Self {
            volume: info.id.clone(),
            status: info.status.clone(),
            conversion: info.conversion,
            percent_complete: info.percent_complete,
            protection_on: info.protection_on,
            fully_decrypted: info.is_confirmed_decrypted(),
        }
    }

    pub fn is_done(&self) -> bool {
        self.fully_decrypted
    }
}

/// 纯状态校验：未确认完整解密一律返回错误。
pub fn verify_volume_fully_decrypted(info: &VolumeInfo) -> Result<(), BitLockerError> {
    if info.is_confirmed_decrypted() {
        return Ok(());
    }
    let reason = match &info.status {
        VolumeStatus::NotEncrypted => "字段矛盾：保护或转换状态不是已完整解密".to_string(),
        VolumeStatus::Locked => "卷仍处于锁定状态".to_string(),
        VolumeStatus::EncryptedAccessible => {
            "BitLocker 保护仍开启（可访问不等于未加密）".to_string()
        }
        VolumeStatus::Decrypting { percent } => format!(
            "仍在解密中（{}）",
            percent
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| "进度未知".into())
        ),
        VolumeStatus::Encrypting { .. } => "仍在加密中".to_string(),
        VolumeStatus::Unknown { detail } => format!("状态未知：{detail}"),
        VolumeStatus::ComponentUnavailable { detail } => format!("组件不可用：{detail}"),
    };
    Err(BitLockerError::custom(
        BitLockerErrorCode::OperationIncomplete,
        format!("{}：{reason}", info.id.display_name()),
    ))
}

// ============================================================================
// Windows 运行时实现（fveapi 动态加载 / WMI 外部密钥 / manage-bde 回退）
// ============================================================================

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDriveTypeW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNamesForVolumeNameW,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn parse_multi_sz(buf: &[u16]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] == 0 {
            if i == start {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[start..i]));
            start = i + 1;
        }
        i += 1;
    }
    out
}

struct WideSecret(Vec<u16>);

impl WideSecret {
    fn new(s: &str) -> Self {
        Self(to_wide(s))
    }

    fn as_ptr(&self) -> *const u16 {
        self.0.as_ptr()
    }
}

impl Drop for WideSecret {
    fn drop(&mut self) {
        zeroize_u16(&mut self.0);
    }
}

// ---- fveapi.dll 结构 / 动态加载 ----

/// `FVE_STATUS_V1`（32 字节，Win32 FVE API 的真实布局）：
/// `{ StructureSize, StructureVersion, Flags, ConvertedPercent: f64, LastConvertStatus }`。
/// 状态由 `Flags` 位图给出（`FVE_STATUS_FLAG_FULLY_DECRYPTED` 等），不是 WMI 的
/// ConversionStatus/ProtectionStatus 枚举。
#[repr(C)]
struct FveStatusV1 {
    structure_size: u32,
    structure_version: u32,
    flags: u32,
    converted_percent: f64,
    last_convert_status: i32,
}

const _: () = assert!(std::mem::size_of::<FveStatusV1>() == 32);

impl FveStatusV1 {
    fn new() -> Self {
        Self {
            structure_size: std::mem::size_of::<Self>() as u32,
            structure_version: 1,
            flags: 0,
            converted_percent: 0.0,
            last_convert_status: 0,
        }
    }
}

/// `FVE_AUTH_ELEMENT`（x64 下 584 字节）：
/// `{ StructureSize, StructureVersion, ElementFlags, ElementType, union Data }`。
/// 由 `FveAuthElementFromPassPhraseW` / `FveAuthElementFromRecoveryPasswordW` 填充。
#[repr(C)]
struct FveAuthElement {
    structure_size: u32,
    structure_version: u32,
    element_flags: u32,
    element_type: u32,
    #[cfg(target_pointer_width = "64")]
    data: [u8; 568],
    #[cfg(target_pointer_width = "32")]
    data: [u8; 564],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<FveAuthElement>() == 584);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<FveAuthElement>() == 580);

impl FveAuthElement {
    fn zeroed() -> Self {
        Self {
            structure_size: std::mem::size_of::<Self>() as u32,
            structure_version: 1,
            element_flags: 0,
            element_type: 0,
            #[cfg(target_pointer_width = "64")]
            data: [0; 568],
            #[cfg(target_pointer_width = "32")]
            data: [0; 564],
        }
    }

    fn zeroize(&mut self) {
        self.structure_size = 0;
        self.structure_version = 0;
        self.element_flags = 0;
        self.element_type = 0;
        zeroize_bytes(&mut self.data);
    }
}

/// `FVE_AUTH_INFORMATION`：`FveUnlockVolume` 与 `FveUnlockVolumeWithAccessMode`
/// 都接收该结构（而不是单个 `FVE_AUTH_ELEMENT`）。
#[repr(C)]
struct FveAuthInformation {
    structure_size: u32,
    structure_version: u32,
    auth_flags: u32,
    elements_count: u32,
    elements: *mut *mut FveAuthElement,
    description: *const u16,
    creation_time: [u32; 2],
    identifier: GUID,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<FveAuthInformation>() == 56);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<FveAuthInformation>() == 48);

impl FveAuthInformation {
    fn new(auth_flags: u32, elements: *mut *mut FveAuthElement) -> Self {
        Self {
            structure_size: std::mem::size_of::<Self>() as u32,
            structure_version: 1,
            auth_flags,
            elements_count: 1,
            elements,
            description: std::ptr::null(),
            creation_time: [0; 2],
            identifier: GUID::from_u128(0),
        }
    }

    fn zeroize(&mut self) {
        self.structure_size = 0;
        self.structure_version = 0;
        self.auth_flags = 0;
        self.elements_count = 0;
        self.elements = std::ptr::null_mut();
        self.description = std::ptr::null();
        self.creation_time = [0; 2];
        self.identifier = GUID::from_u128(0);
    }
}

#[repr(C)]
struct FveKeyAuthInformation {
    size: u32,
    version: u32,
    flags: u32,
    elements_count: u32,
    elements: *mut *mut FveKeyAuthElement,
    description: *const u16,
    creation_time: [u32; 2],
    guid: GUID,
}

#[repr(C)]
struct FveKeyAuthElement {
    size: u32,
    version: u32,
    flags: u32,
    element_type: u32,
}

impl FveKeyAuthInformation {
    fn new(guid: GUID) -> Self {
        Self {
            size: std::mem::size_of::<Self>() as u32,
            version: 1,
            flags: 1,
            elements_count: 0,
            elements: std::ptr::null_mut(),
            description: std::ptr::null(),
            creation_time: [0; 2],
            guid,
        }
    }
}

struct FveApi {
    open: unsafe extern "system" fn(PCWSTR, u32, *mut HANDLE) -> i32,
    close: unsafe extern "system" fn(HANDLE) -> i32,
    get_status_w: unsafe extern "system" fn(PCWSTR, *mut FveStatusV1) -> i32,
    get_status: unsafe extern "system" fn(HANDLE, *mut FveStatusV1) -> i32,
    unlock_volume: unsafe extern "system" fn(HANDLE, *const FveAuthInformation) -> i32,
    unlock_volume_access_mode:
        Option<unsafe extern "system" fn(HANDLE, *const FveAuthInformation, *mut i32) -> i32>,
    conversion_decrypt: Option<unsafe extern "system" fn(HANDLE) -> i32>,
    conversion_decrypt_ex: Option<unsafe extern "system" fn(HANDLE, u32) -> i32>,
    auth_from_passphrase: unsafe extern "system" fn(PCWSTR, *mut FveAuthElement) -> i32,
    auth_from_recovery: unsafe extern "system" fn(PCWSTR, *mut FveAuthElement) -> i32,
    get_auth_method_guids:
        Option<unsafe extern "system" fn(HANDLE, *mut GUID, u32, *mut u32) -> i32>,
    get_auth_method_info: Option<
        unsafe extern "system" fn(HANDLE, *mut FveKeyAuthInformation, usize, *mut usize) -> i32,
    >,
}

unsafe fn load_proc<T: Copy>(
    module: windows::Win32::Foundation::HMODULE,
    name: windows::core::PCSTR,
) -> Option<T> {
    let p = GetProcAddress(module, name)?;
    if std::mem::size_of::<T>() != std::mem::size_of::<unsafe extern "system" fn() -> isize>() {
        return None;
    }
    Some(std::mem::transmute_copy(&p))
}

fn fve_api() -> Option<&'static FveApi> {
    static API: std::sync::OnceLock<Option<FveApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| unsafe {
        let path = to_wide(&crate::system32("fveapi.dll"));
        let h = LoadLibraryW(PCWSTR(path.as_ptr())).ok()?;
        let open = load_proc(h, windows::core::s!("FveOpenVolumeW"))?;
        let close = load_proc(h, windows::core::s!("FveCloseVolume"))?;
        let get_status_w = load_proc(h, windows::core::s!("FveGetStatusW"))?;
        let get_status = load_proc(h, windows::core::s!("FveGetStatus"))?;
        let unlock_volume = load_proc(h, windows::core::s!("FveUnlockVolume"))?;
        let auth_from_passphrase =
            load_proc(h, windows::core::s!("FveAuthElementFromPassPhraseW"))?;
        let auth_from_recovery =
            load_proc(h, windows::core::s!("FveAuthElementFromRecoveryPasswordW"))?;
        let conversion_decrypt: Option<unsafe extern "system" fn(HANDLE) -> i32> =
            load_proc(h, windows::core::s!("FveConversionDecrypt"));
        let conversion_decrypt_ex: Option<unsafe extern "system" fn(HANDLE, u32) -> i32> =
            load_proc(h, windows::core::s!("FveConversionDecryptEx"));
        if conversion_decrypt.is_none() && conversion_decrypt_ex.is_none() {
            return None;
        }
        Some(FveApi {
            open,
            close,
            get_status_w,
            get_status,
            unlock_volume,
            unlock_volume_access_mode: load_proc(
                h,
                windows::core::s!("FveUnlockVolumeWithAccessMode"),
            ),
            conversion_decrypt,
            conversion_decrypt_ex,
            auth_from_passphrase,
            auth_from_recovery,
            get_auth_method_guids: load_proc(h, windows::core::s!("FveGetAuthMethodGuids")),
            get_auth_method_info: load_proc(h, windows::core::s!("FveGetAuthMethodInformation")),
        })
    })
    .as_ref()
}

fn component_error(env: RuntimeEnv) -> BitLockerError {
    let msg = if env == RuntimeEnv::WinPe {
        "WinPE 缺少 BitLocker 组件（需要 WinPE-SecureStartup 提供的 FVE API / fveapi.dll）"
    } else {
        "系统 BitLocker 组件不可用（fveapi.dll 缺失或导出不完整）"
    };
    BitLockerError::custom(BitLockerErrorCode::ComponentUnavailable, msg)
}

/// 检查当前环境 BitLocker 组件 / API 是否可用。不可用时返回明确错误。
pub fn components_available(env: RuntimeEnv) -> Result<(), BitLockerError> {
    if fve_api().is_some() {
        Ok(())
    } else {
        Err(component_error(env))
    }
}

/// 给 WMI / manage-bde 使用的 Win32 文件命名空间路径：`\\?\Volume{...}`。
fn normalize_guid_path(g: &str) -> String {
    let t = g.trim();
    if t.starts_with("\\\\?\\") {
        return t.trim_end_matches('\\').to_string();
    }
    if t.starts_with("Volume{") {
        return format!("\\\\?\\{}", t.trim_end_matches('\\'));
    }
    let trimmed = t.trim_matches(|c| c == '{' || c == '}');
    if trimmed.len() == 36 && trimmed.chars().filter(|&c| c == '-').count() == 4 {
        return format!("\\\\?\\Volume{{{trimmed}}}");
    }
    t.trim_end_matches('\\').to_string()
}

/// 给 fveapi.dll 使用的设备命名空间路径：`\\.\C:` / `\\.\Volume{...}`（无尾部反斜杠）。
/// `FveGetStatusW` 不接受裸盘符 `C:`（会 E_ACCESSDENIED），`FveOpenVolumeW` 也不接受
/// 尾部反斜杠。
fn fve_guid_device_path(g: &str) -> String {
    let t = g.trim().trim_end_matches('\\');
    if let Some(rest) = t.strip_prefix("\\\\?\\") {
        return format!("\\\\.\\{rest}");
    }
    if t.starts_with("\\\\.\\") {
        return t.to_string();
    }
    if t.starts_with("Volume{") {
        return format!("\\\\.\\{t}");
    }
    let trimmed = t.trim_matches(|c| c == '{' || c == '}');
    if trimmed.len() == 36 && trimmed.chars().filter(|&c| c == '-').count() == 4 {
        return format!("\\\\.\\Volume{{{trimmed}}}");
    }
    t.to_string()
}

fn volume_name_for_mount(mount_point: &str) -> Option<String> {
    let mut root = mount_point.trim().to_string();
    if root.is_empty() {
        return None;
    }
    if !root.ends_with('\\') {
        root.push('\\');
    }
    let wide = to_wide(&root);
    let mut buf = vec![0u16; 1024];
    if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(wide.as_ptr()), &mut buf) }.is_err() {
        return None;
    }
    let s = from_wide(&buf);
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

fn fve_volume_paths(id: &VolumeId) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |path: String| {
        let p = path.trim().trim_end_matches('\\').to_string();
        if !p.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
            out.push(p);
        }
    };
    if let Some(l) = id.drive_letter {
        let letter = l.to_ascii_uppercase();
        push(format!("\\\\.\\{letter}:"));
        if let Some(g) = volume_name_for_mount(&format!("{letter}:\\")) {
            push(fve_guid_device_path(&g));
        }
    }
    if let Some(m) = &id.mount_path {
        let m = m.trim();
        if !m.is_empty() {
            let is_drive_root = m.len() == 2
                && m.as_bytes()[0].is_ascii_alphabetic()
                && m.as_bytes()[1] == b':';
            let is_drive_root_slash = m.len() == 3
                && m.as_bytes()[0].is_ascii_alphabetic()
                && m.as_bytes()[1] == b':'
                && (m.as_bytes()[2] == b'\\' || m.as_bytes()[2] == b'/');
            if is_drive_root || is_drive_root_slash {
                let letter = m.as_bytes()[0].to_ascii_uppercase() as char;
                push(format!("\\\\.\\{letter}:"));
                if let Some(g) = volume_name_for_mount(&format!("{letter}:\\")) {
                    push(fve_guid_device_path(&g));
                }
            } else if let Some(g) = volume_name_for_mount(m) {
                push(fve_guid_device_path(&g));
            }
        }
    }
    if let Some(g) = &id.volume_guid {
        let g = g.trim();
        if !g.is_empty() {
            push(fve_guid_device_path(g));
        }
    }
    out
}

fn is_not_encrypted_hr(hr: u32) -> bool {
    // 只接受明确的“BitLocker 未启用/未激活”（FVE_E_NOT_ACTIVATED）。
    // 0x80310001 (FVE_E_NOT_ENCRYPTED) 仍按未知处理（要求 Protection Off +
    // Conversion FullyDecrypted 字段对；fail-closed）。
    // 0x80310049 是 FVE_E_NO_LICENSE，绝不能被当作未加密放行。
    matches!(hr, 0x8031_0008)
}

struct RawFveStatus {
    conversion: Option<ConversionStatus>,
    protection_on: Option<bool>,
    locked: Option<bool>,
    percent_complete: Option<u8>,
}

impl RawFveStatus {
    fn not_encrypted() -> Self {
        Self {
            conversion: Some(ConversionStatus::FullyDecrypted),
            protection_on: Some(false),
            locked: Some(false),
            percent_complete: Some(100),
        }
    }

    fn locked() -> Self {
        Self {
            conversion: None,
            protection_on: None,
            locked: Some(true),
            percent_complete: None,
        }
    }
}

/// FVE 输出里的百分比字段可能是 0..100 的整数（旧测试/变体）或 f64 位模式；
/// 无法确定就返回 None。
fn parse_percent_bits(bits: u64) -> Option<u8> {
    if bits <= 100 {
        return Some(bits as u8);
    }
    // 排除把很小的整数当成 f64 位模式（例如 101 会解成 5e-322）。
    if bits >= 0x3F00_0000_0000_0000 {
        let f = f64::from_bits(bits);
        if f.is_finite() && (0.0..=100.0).contains(&f) {
            return Some(f.round() as u8);
        }
    }
    None
}

fn percent_from_f64(f: f64) -> Option<u8> {
    if !f.is_finite() || !(0.0..=100.0).contains(&f) {
        return None;
    }
    parse_percent_bits(f.to_bits())
}

// FVE_STATUS_FLAG_*（来自 fveapi 状态 Flags 位图）。
const FVE_STATUS_FLAG_FULLY_DECRYPTED: u32 = 0x0000_0004;
const FVE_STATUS_FLAG_FULLY_ENCRYPTED: u32 = 0x0000_0008;
const FVE_STATUS_FLAG_DECRYPTION_IN_PROGRESS: u32 = 0x0000_0010;
const FVE_STATUS_FLAG_ENCRYPTION_IN_PROGRESS: u32 = 0x0000_0020;
const FVE_STATUS_FLAG_CONVERSION_PAUSED_MASK: u32 = 0x0000_00C0;
const FVE_STATUS_FLAG_LOCKED: u32 = 0x0000_0800;
const FVE_STATUS_FLAG_PROTECTION_ACTIVE: u32 = 0x0000_1000;

fn parse_fve_output(out: &FveStatusV1) -> RawFveStatus {
    let flags = out.flags;
    let locked = Some(flags & FVE_STATUS_FLAG_LOCKED != 0);
    let protection_on = Some(flags & FVE_STATUS_FLAG_PROTECTION_ACTIVE != 0);
    let paused = flags & FVE_STATUS_FLAG_CONVERSION_PAUSED_MASK != 0;
    let conversion_bits = flags
        & (FVE_STATUS_FLAG_FULLY_DECRYPTED
            | FVE_STATUS_FLAG_FULLY_ENCRYPTED
            | FVE_STATUS_FLAG_DECRYPTION_IN_PROGRESS
            | FVE_STATUS_FLAG_ENCRYPTION_IN_PROGRESS);
    // 只有恰好一个明确的转换状态位才解读；0 个或多个（互相矛盾）一律 Unknown。
    let conversion = match conversion_bits {
        FVE_STATUS_FLAG_FULLY_DECRYPTED => Some(ConversionStatus::FullyDecrypted),
        FVE_STATUS_FLAG_FULLY_ENCRYPTED => Some(ConversionStatus::FullyEncrypted),
        FVE_STATUS_FLAG_DECRYPTION_IN_PROGRESS => Some(if paused {
            ConversionStatus::DecryptionPaused
        } else {
            ConversionStatus::DecryptionInProgress
        }),
        FVE_STATUS_FLAG_ENCRYPTION_IN_PROGRESS => Some(if paused {
            ConversionStatus::EncryptionPaused
        } else {
            ConversionStatus::EncryptionInProgress
        }),
        _ => None,
    };
    RawFveStatus {
        conversion,
        protection_on,
        locked,
        percent_complete: percent_from_f64(out.converted_percent),
    }
}

fn fve_open_handle(api: &FveApi, id: &VolumeId, write: bool) -> Result<HANDLE, u32> {
    let paths = fve_volume_paths(id);
    if paths.is_empty() {
        return Err(0x8007_0057);
    }
    let mut last_err = 0x8007_0057u32;
    for path in paths {
        let wide = to_wide(&path);
        unsafe {
            let mut h = HANDLE::default();
            let hr = (api.open)(PCWSTR(wide.as_ptr()), u32::from(write), &mut h);
            if hr == 0 && !h.is_invalid() {
                return Ok(h);
            }
            last_err = if hr != 0 { hr as u32 } else { 0x8000_4005 };
        }
    }
    Err(last_err)
}

fn fve_close_handle(api: &FveApi, h: HANDLE) {
    unsafe {
        let _ = (api.close)(h);
    }
}

fn legacy_status_to_raw(status: u32) -> Option<RawFveStatus> {
    match status {
        0 => Some(RawFveStatus::not_encrypted()),
        1 => Some(RawFveStatus {
            conversion: Some(ConversionStatus::FullyEncrypted),
            protection_on: None,
            locked: Some(false),
            percent_complete: None,
        }),
        2 => Some(RawFveStatus {
            conversion: Some(ConversionStatus::EncryptionInProgress),
            protection_on: None,
            locked: Some(false),
            percent_complete: None,
        }),
        3 => Some(RawFveStatus {
            conversion: Some(ConversionStatus::DecryptionInProgress),
            protection_on: None,
            locked: Some(false),
            percent_complete: None,
        }),
        // 4 = 暂停（旧版无法区分加密暂停/解密暂停），不猜，交给上层按未知处理。
        _ => None,
    }
}

/// 旧版/非管理员可用的 `FveGetStatus` 布局：`{ dwStatusSize, dwStatus }`。
/// 只在首字段明确等于 8 时解读；现代结构语义未知，返回 Err 走 fail-closed。
fn fve_status_legacy(api: &FveApi, handle: HANDLE) -> Result<RawFveStatus, u32> {
    let mut buf = [0u32; 64];
    buf[0] = 8;
    let hr = unsafe { (api.get_status)(handle, buf.as_mut_ptr() as *mut FveStatusV1) };
    if hr != 0 {
        return Err(hr as u32);
    }
    if buf[0] != 8 {
        return Err(0x8007_0057);
    }
    legacy_status_to_raw(buf[1]).ok_or(0x8007_0057)
}

fn fve_status_result_from_hr(
    api: &FveApi,
    handle: HANDLE,
    out: &FveStatusV1,
    hr: i32,
) -> Result<RawFveStatus, u32> {
    if hr == 0 {
        return Ok(parse_fve_output(out));
    }
    if hr as u32 == 0x8031_0000 {
        return Ok(RawFveStatus::locked());
    }
    if is_not_encrypted_hr(hr as u32) {
        return Ok(RawFveStatus::not_encrypted());
    }
    // 某些旧版本上 handle 状态使用旧的 `{size=8,status}` 布局：只有首字段明确为 8 才解读。
    fve_status_legacy(api, handle).map_err(|_| hr as u32)
}

fn fve_query_status_by_handle(api: &FveApi, handle: HANDLE) -> Result<RawFveStatus, u32> {
    let mut out = FveStatusV1::new();
    let hr = unsafe { (api.get_status)(handle, &mut out) };
    fve_status_result_from_hr(api, handle, &out, hr)
}

fn fve_query_raw(api: &FveApi, id: &VolumeId) -> Result<RawFveStatus, u32> {
    let paths = fve_volume_paths(id);
    let mut first_err = 0x8007_0057u32;
    let mut saw_err = false;
    for path in &paths {
        let wide = to_wide(path);
        let mut out = FveStatusV1::new();
        let hr = unsafe { (api.get_status_w)(PCWSTR(wide.as_ptr()), &mut out) };
        if hr == 0 {
            return Ok(parse_fve_output(&out));
        }
        if hr as u32 == 0x8031_0000 {
            return Ok(RawFveStatus::locked());
        }
        if is_not_encrypted_hr(hr as u32) {
            return Ok(RawFveStatus::not_encrypted());
        }
        if !saw_err || first_err == 0x8007_0057 {
            first_err = hr as u32;
            saw_err = true;
        }
    }

    // 路径查询失败时尝试打开卷句柄再取状态（FveOpenVolumeW 用设备命名空间路径）。
    match fve_open_handle(api, id, false) {
        Ok(h) => {
            let parsed = fve_query_status_by_handle(api, h);
            fve_close_handle(api, h);
            parsed
        }
        Err(e) => {
            if e == 0x8031_0000 {
                Ok(RawFveStatus::locked())
            } else if is_not_encrypted_hr(e) {
                Ok(RawFveStatus::not_encrypted())
            } else if e == 0x8007_0057 && saw_err {
                Err(first_err)
            } else {
                Err(e)
            }
        }
    }
}

unsafe fn collect_protector_kinds(info: &FveKeyAuthInformation, out: &mut Vec<ProtectorKind>) {
    if info.elements.is_null() || info.elements_count == 0 {
        return;
    }
    let count = info.elements_count.min(16) as usize;
    for i in 0..count {
        let ep = unsafe { *info.elements.add(i) };
        if ep.is_null() {
            continue;
        }
        let t = unsafe { (*ep).element_type };
        out.push(ProtectorKind::from_fve_type(t));
    }
}

fn fve_protectors_from_handle(api: &FveApi, handle: HANDLE) -> ProtectorSet {
    let (Some(get_guids), Some(get_info)) = (api.get_auth_method_guids, api.get_auth_method_info)
    else {
        return ProtectorSet::empty();
    };
    let mut count: u32 = 0;
    let _ = unsafe { get_guids(handle, std::ptr::null_mut(), 0, &mut count) };
    if count == 0 || count > 64 {
        return ProtectorSet::empty();
    }
    let mut guids = vec![GUID::from_u128(0); count as usize];
    let hr2 = unsafe { get_guids(handle, guids.as_mut_ptr(), count, &mut count) };
    if hr2 != 0 {
        return ProtectorSet::empty();
    }
    let mut kinds = Vec::new();
    for guid in guids.into_iter().take(count as usize) {
        let mut info = FveKeyAuthInformation::new(guid);
        let mut required: usize = 0;
        let hr = unsafe {
            get_info(
                handle,
                &mut info,
                std::mem::size_of::<FveKeyAuthInformation>(),
                &mut required,
            )
        };
        if hr == 0 && info.elements_count > 0 && !info.elements.is_null() {
            unsafe { collect_protector_kinds(&info, &mut kinds) };
            continue;
        }
        if (hr as u32 == 0x8007_007A || required > std::mem::size_of::<FveKeyAuthInformation>())
            && required > 0
            && required <= 64 * 1024
        {
            let words = required.div_ceil(8);
            let mut storage = vec![0u64; words.max(1)];
            let ptr = storage.as_mut_ptr() as *mut FveKeyAuthInformation;
            unsafe {
                std::ptr::write(ptr, FveKeyAuthInformation::new(guid));
                let mut req2 = required;
                let hr2 = get_info(handle, ptr, storage.len() * 8, &mut req2);
                if hr2 == 0 {
                    collect_protector_kinds(&*ptr, &mut kinds);
                }
            }
        }
    }
    ProtectorSet::new(kinds)
}

fn fve_query_protectors(api: &FveApi, id: &VolumeId) -> ProtectorSet {
    match fve_open_handle(api, id, false) {
        Ok(h) => {
            let set = fve_protectors_from_handle(api, h);
            fve_close_handle(api, h);
            set
        }
        Err(_) => ProtectorSet::empty(),
    }
}

fn component_volume_info(id: &VolumeId, env: RuntimeEnv) -> VolumeInfo {
    let err = component_error(env);
    VolumeInfo {
        id: id.clone(),
        env,
        status: VolumeStatus::ComponentUnavailable {
            detail: err.message.clone(),
        },
        protectors: ProtectorSet::empty(),
        protection_on: None,
        conversion: None,
        percent_complete: None,
        error: Some(err),
    }
}

/// 查询单个卷的 BitLocker 状态（只读；失败返回 `Unknown`，绝不猜成未加密）。
pub fn query_volume(env: RuntimeEnv, id: &VolumeId) -> VolumeInfo {
    let Some(api) = fve_api() else {
        return component_volume_info(id, env);
    };
    match fve_query_raw(api, id) {
        Ok(raw) => {
            let status = classify_volume(&RawVolumeState {
                conversion: raw.conversion,
                protection_on: raw.protection_on,
                locked: raw.locked,
                percent_complete: raw.percent_complete,
            });
            let protectors = fve_query_protectors(api, id);
            let error = match &status {
                VolumeStatus::Unknown { detail } => Some(BitLockerError {
                    code: BitLockerErrorCode::StatusUnknown,
                    windows_code: None,
                    message: detail.clone(),
                }),
                _ => None,
            };
            VolumeInfo {
                id: id.clone(),
                env,
                status,
                protectors,
                protection_on: raw.protection_on,
                conversion: raw.conversion,
                percent_complete: raw.percent_complete,
                error,
            }
        }
        Err(code) => {
            let err = BitLockerError::from_windows_code(code);
            VolumeInfo {
                id: id.clone(),
                env,
                status: VolumeStatus::Unknown {
                    detail: err.message.clone(),
                },
                protectors: ProtectorSet::empty(),
                protection_on: None,
                conversion: None,
                percent_complete: None,
                error: Some(err),
            }
        }
    }
}

/// 从卷的多挂载路径列表里挑出第一个真正的盘符根（`X:\`），忽略文件夹挂载点。
fn select_drive_letter(paths: &[String]) -> Option<char> {
    paths.iter().find_map(|p| {
        let b = p.as_bytes();
        let is_root = b.len() == 2 || (b.len() == 3 && (b[2] == b'\\' || b[2] == b'/'));
        if is_root && b[0].is_ascii_alphabetic() && b[1] == b':' {
            Some((b[0] as char).to_ascii_uppercase())
        } else {
            None
        }
    })
}

fn volume_id_from_name(name: &str, env: RuntimeEnv) -> Option<VolumeId> {
    let wide = to_wide(name);
    let mut paths = vec![0u16; 1024];
    let mut ret: u32 = 0;
    let mut ok = unsafe {
        GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut paths), &mut ret)
    };
    if ok.is_err() && ret as usize > paths.len() {
        paths.resize(ret as usize, 0);
        ok = unsafe {
            GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut paths), &mut ret)
        };
    }
    if ok.is_err() {
        return None;
    }
    let list = parse_multi_sz(&paths);
    let letter = select_drive_letter(&list)?;
    if env == RuntimeEnv::WinPe && letter == 'X' {
        return None;
    }
    let root = format!("{letter}:\\");
    let root_w = to_wide(&root);
    let dt = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
    // 2 = 可移动，3 = 固定；跳过网络 / 光驱 / RAM 盘 / 未知。
    if dt != 2 && dt != 3 {
        return None;
    }
    Some(VolumeId {
        disk_index: None,
        drive_letter: Some(letter),
        volume_guid: Some(name.to_string()),
        mount_path: Some(format!("{letter}:")),
        label: None,
    })
}

/// 枚举本机带盘符的卷并查询 BitLocker 状态。WinPE 自动跳过 X: 内存盘。
pub fn enumerate_volumes(env: RuntimeEnv) -> Result<Vec<VolumeInfo>, BitLockerError> {
    components_available(env)?;
    let mut ids = Vec::new();
    let mut buf = vec![0u16; 512];
    let Ok(h) = (unsafe { FindFirstVolumeW(&mut buf) }) else {
        return Err(BitLockerError::custom(
            BitLockerErrorCode::StatusUnknown,
            "无法枚举卷（FindFirstVolumeW 失败），不能假定没有加密卷",
        ));
    };
    loop {
        let name = from_wide(&buf);
        if !name.is_empty() {
            if let Some(id) = volume_id_from_name(&name, env) {
                ids.push(id);
            }
        }
        buf.fill(0);
        if unsafe { FindNextVolumeW(h, &mut buf) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindVolumeClose(h);
    }
    Ok(ids.into_iter().map(|id| query_volume(env, &id)).collect())
}

fn unlock_fve_with_secret(
    api: &FveApi,
    id: &VolumeId,
    secret: &SecretString,
    recovery: bool,
) -> Result<(), u32> {
    let handle = fve_open_handle(api, id, false)?;
    let wide = WideSecret::new(secret.as_str());
    let mut auth = FveAuthElement::zeroed();
    let hr = unsafe {
        if recovery {
            (api.auth_from_recovery)(PCWSTR(wide.as_ptr()), &mut auth)
        } else {
            (api.auth_from_passphrase)(PCWSTR(wide.as_ptr()), &mut auth)
        }
    };
    drop(wide);
    if hr != 0 {
        auth.zeroize();
        fve_close_handle(api, handle);
        return Err(hr as u32);
    }
    // FVE_AUTH_INFORMATION_FLAG_RECOVERY_PASSWORD / PASSPHRASE
    let secret_type = if recovery { 0x0008_0000 } else { 0x0080_0000 };
    let mut auth_ptr: *mut FveAuthElement = &mut auth;
    let mut info = FveAuthInformation::new(secret_type, &mut auth_ptr);
    let mut read_only: i32 = 0;
    let hr = if let Some(f) = api.unlock_volume_access_mode {
        unsafe { f(handle, &info, &mut read_only) }
    } else {
        unsafe { (api.unlock_volume)(handle, &info) }
    };
    info.zeroize();
    auth.zeroize();
    fve_close_handle(api, handle);
    if hr == 0 {
        Ok(())
    } else {
        Err(hr as u32)
    }
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn valid_ps_literal(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.chars().any(|c| c.is_control())
}

fn wmi_device_id(id: &VolumeId) -> Option<String> {
    if let Some(l) = id.drive_letter {
        return Some(format!("{}:", l.to_ascii_uppercase()));
    }
    if let Some(m) = &id.mount_path {
        let m = m.trim();
        if m.len() == 2 && m.as_bytes()[1] == b':' {
            return Some(m.to_ascii_uppercase());
        }
    }
    if let Some(g) = &id.volume_guid {
        let p = normalize_guid_path(g);
        return Some(format!("{p}\\"));
    }
    None
}

fn wmi_unlock_external_key(id: &VolumeId, key: &ExternalKey) -> Result<(), BitLockerError> {
    let ps = crate::system32("WindowsPowerShell\\v1.0\\powershell.exe");
    if !Path::new(&ps).is_file() {
        return Err(BitLockerError::custom(
            BitLockerErrorCode::ComponentUnavailable,
            "找不到 Windows PowerShell，无法调用 BitLocker WMI",
        ));
    }
    let device = wmi_device_id(id).ok_or_else(|| {
        BitLockerError::local(BitLockerErrorCode::InvalidArgument)
            .with_message("卷标识不足以调用 WMI 解锁")
    })?;
    if !valid_ps_literal(&device) {
        return Err(BitLockerError::local(BitLockerErrorCode::InvalidArgument)
            .with_message("卷标识包含非法字符，不能调用 WMI 解锁"));
    }
    let is_letter = device.len() == 2 && device.as_bytes()[1] == b':';
    let target_literal = ps_single_quote(&device);
    let is_letter_literal = if is_letter { "$true" } else { "$false" };

    let mut key_literal = ZeroizingString::new(String::with_capacity(32 * 5));
    {
        use std::fmt::Write as _;
        for (i, b) in key.as_bytes().iter().enumerate() {
            if i > 0 {
                key_literal.as_mut_string().push(',');
            }
            let _ = write!(key_literal.as_mut_string(), "0x{b:02X}");
        }
    }
    let script = ZeroizingString::new(format!(
        "$ErrorActionPreference = 'Stop'\n\
try {{\n\
  $target = {target_literal}\n\
  $isLetter = {is_letter_literal}\n\
  $vols = @(Get-WmiObject -Namespace 'root\\CIMV2\\Security\\MicrosoftVolumeEncryption' -Class Win32_EncryptableVolume -ErrorAction Stop)\n\
  if ($isLetter) {{ $matched = @($vols | Where-Object {{ $_.DriveLetter -ieq $target }}) }} else {{ $matched = @($vols | Where-Object {{ $_.DeviceID -ieq $target }}) }}\n\
  if ($matched.Count -ne 1) {{ Write-Output 'RC:2147943568'; exit 0 }}\n\
  $key = [byte[]]@({key_literal})\n\
  $res = $matched[0].UnlockWithExternalKey($key)\n\
  if ($res -is [System.Management.ManagementBaseObject]) {{ $rc = [uint32]$res.ReturnValue }} else {{ $rc = [uint32]$res }}\n\
  Write-Output ('RC:' + $rc.ToString())\n\
}} catch {{\n\
  Write-Output 'RC:2147500037'\n\
}}\n",
        target_literal = target_literal,
        is_letter_literal = is_letter_literal,
        key_literal = key_literal.as_str(),
    ));
    drop(key_literal);

    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut c = Command::new(&ps);
    crate::hide_console(&mut c);
    let mut child = c
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            BitLockerError::custom(
                BitLockerErrorCode::ComponentUnavailable,
                format!("启动 PowerShell 调用 BitLocker WMI 失败：{e}"),
            )
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(script.as_str().as_bytes()) {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return Err(BitLockerError::custom(
                BitLockerErrorCode::OperationIncomplete,
                format!("向 PowerShell 传入解锁脚本失败：{e}"),
            ));
        }
    }
    // 脚本含密钥字节，写完 stdin（子进程已拿到副本）后立即清零父进程内存副本。
    drop(script);
    let out = child.wait_with_output().map_err(|e| {
        BitLockerError::custom(
            BitLockerErrorCode::Other(0x8000_4005),
            format!("等待 PowerShell 失败：{e}"),
        )
    })?;
    let text = crate::decode_console(&out.stdout);
    let mut rc: Option<u32> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(hex) = line.strip_prefix("RC:") {
            if let Ok(v) = hex.trim().parse::<u32>() {
                rc = Some(v);
            }
        }
    }
    match rc {
        Some(0) => Ok(()),
        // WMI UnlockWithExternalKey 的 ERROR_NOT_FOUND 表示找不到匹配卷或没有外部密钥保护器；
        // 产品语义映射为 0x80310033（而不是全局的 VolumeDisconnected）。
        Some(0x8007_0490) => Err(BitLockerError::custom(
            BitLockerErrorCode::ProtectorMismatchOrMissing,
            "该卷没有外部密钥保护器，或找不到匹配的卷（.bek 不匹配）",
        )),
        Some(code) => Err(BitLockerError::from_windows_code(code)),
        None => Err(BitLockerError::custom(
            BitLockerErrorCode::OperationIncomplete,
            "BitLocker WMI 解锁没有返回可解析的结果",
        )),
    }
}

fn extract_windows_code_from_text(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let mut j = i + 2;
            let start = j;
            while j < bytes.len() && bytes[j].is_ascii_hexdigit() && j - start < 8 {
                j += 1;
            }
            if j - start >= 4 {
                if let Ok(v) = u32::from_str_radix(&text[start..j], 16) {
                    // 至少看起来像 HRESULT / Win32 错误码
                    if v >= 0x8000_0000 || v <= 0xFFFF {
                        return Some(v);
                    }
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

fn manage_bde_volume(id: &VolumeId) -> Option<String> {
    if let Some(l) = id.drive_letter {
        return Some(format!("{}:", l.to_ascii_uppercase()));
    }
    if let Some(m) = &id.mount_path {
        let m = m.trim();
        if !m.is_empty() {
            return Some(m.to_string());
        }
    }
    if let Some(g) = &id.volume_guid {
        let p = normalize_guid_path(g);
        return Some(format!("{p}\\"));
    }
    None
}

fn manage_bde_unlock_external_key(id: &VolumeId, path: &Path) -> Result<(), BitLockerError> {
    let exe = crate::resolve_tool("manage-bde.exe");
    if !Path::new(&exe).is_file() {
        return Err(BitLockerError::custom(
            BitLockerErrorCode::ComponentUnavailable,
            "缺少 manage-bde.exe，无法在 WinPE 中使用外部密钥解锁",
        ));
    }
    let vol = manage_bde_volume(id).ok_or_else(|| {
        BitLockerError::local(BitLockerErrorCode::InvalidArgument)
            .with_message("卷标识不足以调用 manage-bde")
    })?;
    if vol.starts_with('-')
        || vol.is_empty()
        || vol.chars().any(|c| c.is_control())
        || path.as_os_str().is_empty()
        || path.to_string_lossy().chars().any(|c| c.is_control())
        || !path.is_file()
    {
        return Err(BitLockerError::local(BitLockerErrorCode::InvalidArgument)
            .with_message("manage-bde 参数非法或 .bek 文件不可用"));
    }
    use std::process::{Command, Stdio};
    let mut c = Command::new(&exe);
    crate::hide_console(&mut c);
    // `manage-bde -unlock` 对外部密钥 .bek 文件使用 `-RecoveryKey <path>`；
    // 路径作为独立 argv 直接传入（不经 shell，不做字符串拼接/转义）。
    let out = c
        .arg("-unlock")
        .arg(&vol)
        .arg("-RecoveryKey")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            BitLockerError::custom(
                BitLockerErrorCode::ComponentUnavailable,
                format!("启动 manage-bde 失败：{e}"),
            )
        })?;
    if out.status.success() {
        // 不凭退出码 0 宣称已解密：调用方 finish_unlock 会重新查询并校验状态。
        return Ok(());
    }
    let mut raw = out.stdout.clone();
    raw.extend_from_slice(&out.stderr);
    let text = crate::decode_console(&raw);
    if let Some(code) = extract_windows_code_from_text(&text) {
        return Err(BitLockerError::from_windows_code(code));
    }
    // 不依赖本地化中文输出判断；无法提取错误码时统一 fail-closed 报失败。
    Err(BitLockerError::custom(
        BitLockerErrorCode::Other(out.status.code().unwrap_or(1) as u32),
        format!(
            "manage-bde 解锁失败（退出码 {}）",
            out.status.code().unwrap_or(-1)
        ),
    ))
}

fn credential_precheck_error(code: BitLockerErrorCode) -> BitLockerError {
    match code.windows_code() {
        Some(w) => BitLockerError::from_windows_code(w),
        None => BitLockerError::local(code),
    }
}

/// 用凭证解锁卷（桌面凭证回退 / WinPE 凭证解锁共用）。
///
/// 只做解锁（让卷可访问），不宣称已解密；随后必须再调用
/// [`start_disable_protection_and_decrypt`] 并轮询 [`query_decrypt_progress`]。
/// 调用成功后会重新查询状态校验，仍锁定则返回 `OperationIncomplete`。
pub fn unlock_volume(
    env: RuntimeEnv,
    id: &VolumeId,
    cred: &ValidatedCredential,
) -> Result<VolumeInfo, BitLockerError> {
    components_available(env)?;
    let before = query_volume(env, id);
    match &before.status {
        VolumeStatus::NotEncrypted => return Ok(before),
        VolumeStatus::Unknown { .. } => {
            return Err(before
                .error
                .clone()
                .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown)))
        }
        VolumeStatus::ComponentUnavailable { .. } => return Err(component_error(env)),
        _ => {}
    }
    if let Err(code) = check_credential_supported(&before.protectors, env, cred.kind()) {
        return Err(credential_precheck_error(code));
    }

    let api = fve_api().ok_or_else(|| component_error(env))?;
    let res = match cred {
        ValidatedCredential::RecoveryPassword(secret) => {
            unlock_fve_with_secret(api, id, secret, true)
        }
        ValidatedCredential::BitLockerPassword(secret) => {
            unlock_fve_with_secret(api, id, secret, false)
        }
        ValidatedCredential::ExternalKey(key) => match env {
            RuntimeEnv::Desktop => {
                return finish_unlock(env, id, wmi_unlock_external_key(id, key));
            }
            RuntimeEnv::WinPe => {
                let Some(path) = key.path() else {
                    return Err(BitLockerError::custom(
                        BitLockerErrorCode::BekFileMissing,
                        "WinPE 外部密钥解锁需要原始 .bek 文件路径（不落盘转存密钥）",
                    ));
                };
                return finish_unlock(env, id, manage_bde_unlock_external_key(id, path));
            }
        },
    };
    finish_unlock(
        env,
        id,
        res.map_err(|code| BitLockerError::from_windows_code(code)),
    )
}

fn finish_unlock(
    env: RuntimeEnv,
    id: &VolumeId,
    api_result: Result<(), BitLockerError>,
) -> Result<VolumeInfo, BitLockerError> {
    api_result?;
    let after = query_volume(env, id);
    match &after.status {
        VolumeStatus::Locked => Err(BitLockerError::custom(
            BitLockerErrorCode::OperationIncomplete,
            format!(
                "{}：解锁调用返回成功，但状态校验显示卷仍处于锁定状态",
                id.display_name()
            ),
        )),
        VolumeStatus::Unknown { .. } => Err(after
            .error
            .clone()
            .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown))),
        VolumeStatus::ComponentUnavailable { .. } => Err(component_error(env)),
        _ => Ok(after),
    }
}

/// 桌面直接解锁（无需凭证）的纯状态判定。
///
/// 桌面：已可访问但仍加密（运行中的系统卷 / 会话解锁）允许继续关闭保护并解密；
/// 仍锁定无法用系统保护器直接解锁 → 0x80310035。
/// WinPE：没有“运行中的系统卷”例外且 TPM 不可用，任何仍加密/锁定状态都必须
/// 走凭证解锁 → 0x80310035。
fn direct_unlock_decision(env: RuntimeEnv, status: &VolumeStatus) -> Result<(), BitLockerError> {
    match status {
        VolumeStatus::NotEncrypted => Ok(()),
        VolumeStatus::Locked => {
            let mut err = BitLockerError::from_windows_code(0x8031_0035);
            if env == RuntimeEnv::WinPe {
                err.message = "WinPE 必须使用凭证解锁，TPM 保护器在 WinPE 中不可用".to_string();
            } else {
                err.message =
                    "无法使用系统保护器直接解锁（仅 TPM 或需要凭证），请改用凭证解锁".to_string();
            }
            Err(err)
        }
        VolumeStatus::EncryptedAccessible
        | VolumeStatus::Decrypting { .. }
        | VolumeStatus::Encrypting { .. } => {
            if env == RuntimeEnv::WinPe {
                Err(BitLockerError {
                    code: BitLockerErrorCode::NoUsableProtectorOrTpmOnly,
                    windows_code: Some(0x8031_0035),
                    message: "WinPE 必须使用凭证解锁，TPM 保护器在 WinPE 中不可用".to_string(),
                })
            } else {
                Ok(())
            }
        }
        VolumeStatus::Unknown { detail } => Err(BitLockerError::custom(
            BitLockerErrorCode::StatusUnknown,
            format!("BitLocker 状态未知：{detail}"),
        )),
        VolumeStatus::ComponentUnavailable { detail } => Err(BitLockerError::custom(
            BitLockerErrorCode::ComponentUnavailable,
            detail.clone(),
        )),
    }
}

/// 桌面直接解锁（无需凭证）：只对桌面当前已可访问的卷有效；WinPE 恒要求凭证。
pub fn unlock_volume_direct(env: RuntimeEnv, id: &VolumeId) -> Result<VolumeInfo, BitLockerError> {
    components_available(env)?;
    let info = query_volume(env, id);
    match &info.status {
        VolumeStatus::NotEncrypted => Ok(info),
        VolumeStatus::Unknown { .. } => Err(info
            .error
            .clone()
            .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown))),
        VolumeStatus::ComponentUnavailable { .. } => Err(component_error(env)),
        _ => {
            direct_unlock_decision(env, &info.status)?;
            Ok(info)
        }
    }
}

/// 关闭 BitLocker 保护并开始完整解密（不可取消；完成后需重新查询确认）。
///
/// 不会仅凭 API 返回 0 就标记完成：返回的 [`DecryptProgress::fully_decrypted`] 只来自
/// 调用后的状态校验。若卷锁定会返回 0x80310000（需先解锁）；若状态未知直接报错。
pub fn start_disable_protection_and_decrypt(
    env: RuntimeEnv,
    id: &VolumeId,
) -> Result<DecryptProgress, BitLockerError> {
    components_available(env)?;
    let before = query_volume(env, id);
    match &before.status {
        VolumeStatus::NotEncrypted => return Ok(DecryptProgress::from_volume(&before)),
        VolumeStatus::Unknown { .. } => {
            return Err(before
                .error
                .clone()
                .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown)))
        }
        VolumeStatus::ComponentUnavailable { .. } => return Err(component_error(env)),
        VolumeStatus::Locked => {
            return Err(BitLockerError::from_windows_code(0x8031_0000)
                .with_message("卷仍处于 BitLocker 锁定状态，请先解锁再关闭保护并解密"))
        }
        _ => {}
    }

    let api = fve_api().ok_or_else(|| component_error(env))?;
    let handle =
        fve_open_handle(api, id, true).map_err(|code| BitLockerError::from_windows_code(code))?;
    let hr = if let Some(f) = api.conversion_decrypt_ex {
        unsafe { f(handle, 0) }
    } else if let Some(f) = api.conversion_decrypt {
        unsafe { f(handle) }
    } else {
        0x8000_4005u32 as i32
    };
    fve_close_handle(api, handle);
    if hr != 0 {
        return Err(BitLockerError::from_windows_code(hr as u32));
    }

    // 关键：禁止仅凭调用返回 0 宣称完成，必须重新读取状态。
    let after = query_volume(env, id);
    match &after.status {
        VolumeStatus::Unknown { .. } => Err(after
            .error
            .clone()
            .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown))),
        VolumeStatus::ComponentUnavailable { .. } => Err(component_error(env)),
        _ => Ok(DecryptProgress::from_volume(&after)),
    }
}

/// 查询解密转换进度 / 完成状态（只读）。
pub fn query_decrypt_progress(
    env: RuntimeEnv,
    id: &VolumeId,
) -> Result<DecryptProgress, BitLockerError> {
    let info = query_volume(env, id);
    match &info.status {
        VolumeStatus::Unknown { .. } => Err(info
            .error
            .clone()
            .unwrap_or_else(|| BitLockerError::local(BitLockerErrorCode::StatusUnknown))),
        VolumeStatus::ComponentUnavailable { .. } => Err(component_error(env)),
        _ => Ok(DecryptProgress::from_volume(&info)),
    }
}

/// 操作后校验：重新查询并只在确认完整解密后返回 `Ok`。
pub fn verify_fully_decrypted(
    env: RuntimeEnv,
    id: &VolumeId,
) -> Result<VolumeInfo, BitLockerError> {
    let info = query_volume(env, id);
    verify_volume_fully_decrypted(&info)?;
    Ok(info)
}

/// 轮询等待解密完成；只有校验确认完整解密才返回 `Ok`，超时返回 `OperationIncomplete`。
pub fn wait_for_decryption(
    env: RuntimeEnv,
    id: &VolumeId,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<VolumeInfo, BitLockerError> {
    let start = Instant::now();
    loop {
        let progress = query_decrypt_progress(env, id)?;
        if progress.fully_decrypted {
            return verify_fully_decrypted(env, id);
        }
        if start.elapsed() >= timeout {
            return Err(BitLockerError::custom(
                BitLockerErrorCode::OperationIncomplete,
                format!("{}：等待解密超时，尚未确认完整解密", id.display_name()),
            ));
        }
        let remain = timeout.saturating_sub(start.elapsed());
        let sleep = if poll_interval.is_zero() {
            Duration::from_millis(1)
        } else {
            poll_interval.min(remain)
        };
        std::thread::sleep(sleep.max(Duration::from_millis(1)));
    }
}

// ============================================================================
// 测试（纯逻辑，不依赖真实磁盘）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn id(letter: char) -> VolumeId {
        VolumeId::from_letter(letter)
    }

    fn bek_bytes_124(key: [u8; 32]) -> Vec<u8> {
        let mut b = vec![0u8; 124];
        // header
        b[0..4].copy_from_slice(&124u32.to_le_bytes());
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        b[8..12].copy_from_slice(&48u32.to_le_bytes());
        b[12..16].copy_from_slice(&124u32.to_le_bytes());
        // top-level entry at 48: size 76, type 6 (startup key), value_type 9
        b[48..50].copy_from_slice(&76u16.to_le_bytes());
        b[50..52].copy_from_slice(&6u16.to_le_bytes());
        b[52..54].copy_from_slice(&9u16.to_le_bytes());
        b[54..56].copy_from_slice(&1u16.to_le_bytes());
        // external key header 24 bytes (56..80)
        // property entry at 80: size 44, type 0, value_type 1 (KEY), version 1
        b[80..82].copy_from_slice(&44u16.to_le_bytes());
        b[82..84].copy_from_slice(&0u16.to_le_bytes());
        b[84..86].copy_from_slice(&1u16.to_le_bytes());
        b[86..88].copy_from_slice(&1u16.to_le_bytes());
        // key header: encryption method 4 bytes
        b[88..92].copy_from_slice(&0x8004u32.to_le_bytes());
        b[92..124].copy_from_slice(&key);
        b
    }

    fn bek_bytes_156(key: [u8; 32]) -> Vec<u8> {
        // 156 字节变体：KEY 条目之前多一个 32 字节属性条目，密钥位于 offset 0x7C。
        let mut b = vec![0u8; 156];
        b[0..4].copy_from_slice(&156u32.to_le_bytes());
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        b[8..12].copy_from_slice(&48u32.to_le_bytes());
        b[12..16].copy_from_slice(&156u32.to_le_bytes());
        b[48..50].copy_from_slice(&108u16.to_le_bytes());
        b[50..52].copy_from_slice(&6u16.to_le_bytes());
        b[52..54].copy_from_slice(&9u16.to_le_bytes());
        b[54..56].copy_from_slice(&1u16.to_le_bytes());
        // external key header 56..80
        // 额外属性条目 80..112 (size 32, value_type 7 validation)
        b[80..82].copy_from_slice(&32u16.to_le_bytes());
        b[82..84].copy_from_slice(&0u16.to_le_bytes());
        b[84..86].copy_from_slice(&7u16.to_le_bytes());
        b[86..88].copy_from_slice(&1u16.to_le_bytes());
        // key property entry 112..156 (size 44)
        b[112..114].copy_from_slice(&44u16.to_le_bytes());
        b[114..116].copy_from_slice(&0u16.to_le_bytes());
        b[116..118].copy_from_slice(&1u16.to_le_bytes());
        b[118..120].copy_from_slice(&1u16.to_le_bytes());
        b[120..124].copy_from_slice(&0x8005u32.to_le_bytes());
        b[124..156].copy_from_slice(&key);
        b
    }

    #[test]
    fn error_mapping_covers_required_windows_codes() {
        let cases = [
            (0x8031_0027u32, BitLockerErrorCode::InvalidCredential),
            (0x8031_0033, BitLockerErrorCode::ProtectorMismatchOrMissing),
            (0x8031_0035, BitLockerErrorCode::NoUsableProtectorOrTpmOnly),
            (0x8007_0005, BitLockerErrorCode::AccessDenied),
            (0x8007_0490, BitLockerErrorCode::VolumeDisconnected),
            (0x8007_045D, BitLockerErrorCode::IoError),
        ];
        for (code, want) in cases {
            assert_eq!(map_windows_code(code), want, "code=0x{code:08X}");
            let err = BitLockerError::from_windows_code(code);
            assert_eq!(err.code, want);
            assert_eq!(err.windows_code, Some(code));
            assert!(
                err.message.contains("BitLocker")
                    || err.message.contains("密码")
                    || err.message.contains("磁盘")
                    || err.message.contains("权限")
                    || err.message.contains("I/O")
                    || err.message.contains("保护器")
            );
            assert!(err.display_code().starts_with("0x"));
        }
        assert_eq!(
            map_hresult(0x8031_0027u32 as i32),
            BitLockerErrorCode::InvalidCredential
        );
        assert_eq!(map_windows_code(5), BitLockerErrorCode::AccessDenied);
        assert_eq!(
            map_windows_code(1168),
            BitLockerErrorCode::VolumeDisconnected
        );
        assert_eq!(map_windows_code(1117), BitLockerErrorCode::IoError);
        assert_eq!(
            map_windows_code(0x1234_5678),
            BitLockerErrorCode::Other(0x1234_5678)
        );
        // FVE_E_NO_LICENSE 绝不能被误判为“不是 BitLocker 卷”或“未加密”。
        assert_eq!(
            map_windows_code(0x8031_0049),
            BitLockerErrorCode::Other(0x8031_0049)
        );
        assert_ne!(
            map_windows_code(0x8031_0049),
            BitLockerErrorCode::NotBitLockerVolume
        );
        assert_ne!(
            map_windows_code(0x8031_0049),
            BitLockerErrorCode::VolumeNotEncrypted
        );
        assert!(!is_not_encrypted_hr(0x8031_0049));
        assert!(!is_not_encrypted_hr(0x8031_0001));
        assert!(is_not_encrypted_hr(0x8031_0008));
        // WMI UnlockWithExternalKey 的外部密钥不匹配。
        assert_eq!(
            map_windows_code(0x8007_0056),
            BitLockerErrorCode::InvalidCredential
        );
        assert_eq!(
            map_windows_code(86),
            BitLockerErrorCode::InvalidCredential
        );
        assert_eq!(
            map_windows_code(0x8007_048F),
            BitLockerErrorCode::VolumeDisconnected
        );
    }

    #[test]
    fn local_validation_rejects_empty_short_and_bad_input() {
        assert_eq!(
            validate_recovery_password("").unwrap_err().code,
            BitLockerErrorCode::EmptyCredential
        );
        assert_eq!(
            validate_recovery_password("   ").unwrap_err().code,
            BitLockerErrorCode::EmptyCredential
        );
        assert_eq!(
            validate_recovery_password("12345").unwrap_err().code,
            BitLockerErrorCode::RecoveryPasswordLength
        );
        let short = "1".repeat(47);
        assert_eq!(
            validate_recovery_password(&short).unwrap_err().code,
            BitLockerErrorCode::RecoveryPasswordLength
        );
        assert_eq!(
            validate_recovery_password(&format!("{}a", "1".repeat(47)))
                .unwrap_err()
                .code,
            BitLockerErrorCode::RecoveryPasswordInvalidFormat
        );
        assert_eq!(
            validate_recovery_password("123456-12345a")
                .unwrap_err()
                .code,
            BitLockerErrorCode::RecoveryPasswordInvalidFormat
        );

        let digits = "123456789012345678901234567890123456789012345678";
        let norm = normalize_recovery_password(digits).unwrap();
        assert_eq!(
            norm,
            "123456-789012-345678-901234-567890-123456-789012-345678"
        );
        let cred = validate_recovery_password(&norm).unwrap();
        assert_eq!(cred.kind(), CredentialKind::RecoveryPassword);
        assert!(format!("{cred:?}").contains("已隐藏"));
        assert!(!format!("{cred:?}").contains("123456"));

        assert_eq!(
            validate_bitlocker_password("").unwrap_err().code,
            BitLockerErrorCode::EmptyCredential
        );
        assert_eq!(
            validate_bitlocker_password("1234567").unwrap_err().code,
            BitLockerErrorCode::PasswordTooShort
        );
        let cred = validate_bitlocker_password("Passw0rd!").unwrap();
        assert_eq!(cred.kind(), CredentialKind::BitLockerPassword);
        assert!(format!("{cred:?}").contains("已隐藏"));
        assert!(!format!("{cred:?}").contains("Passw0rd"));
        assert_eq!(
            validate_bitlocker_password("Passw0rd!\0tail").unwrap_err().code,
            BitLockerErrorCode::InvalidArgument
        );
    }

    #[test]
    fn secret_string_clear_empties_memory() {
        let mut s = SecretString::new("super-secret-value".to_string());
        assert!(!s.is_empty());
        s.clear();
        assert!(s.is_empty());
        assert_eq!(s.as_str(), "");
    }

    #[test]
    fn bek_parser_accepts_124_and_156_layouts() {
        let key = [0x5Au8; 32];
        let parsed = parse_bek_bytes(&bek_bytes_124(key)).unwrap();
        assert_eq!(parsed.as_bytes(), &key);
        assert!(parsed.path().is_none());
        assert!(format!("{parsed:?}").contains("已隐藏"));

        let key2 = [0x3Cu8; 32];
        let parsed2 = parse_bek_bytes(&bek_bytes_156(key2)).unwrap();
        assert_eq!(parsed2.as_bytes(), &key2);
    }

    #[test]
    fn bek_parser_rejects_invalid_files() {
        assert_eq!(
            parse_bek_bytes(&[]).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        let mut b = bek_bytes_124([1u8; 32]);
        b[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        let mut b = bek_bytes_124([1u8; 32]);
        b[52..54].copy_from_slice(&2u16.to_le_bytes()); // wrong value type
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        let mut b = bek_bytes_124([1u8; 32]);
        b[80..82].copy_from_slice(&40u16.to_le_bytes()); // key entry too short
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        let b = bek_bytes_124([0u8; 32]);
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        let mut b = bek_bytes_124([1u8; 32]);
        b.truncate(100);
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
        // 头部 metadata size copy 必须与 size 一致。
        let mut b = bek_bytes_124([1u8; 32]);
        b[12..16].copy_from_slice(&999u32.to_le_bytes());
        assert_eq!(
            parse_bek_bytes(&b).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );
    }

    #[test]
    fn read_bek_file_validates_path_extension_and_readability() {
        let base = std::env::temp_dir().join(format!("pal-bl-bek-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let missing = base.join("missing.bek");
        assert_eq!(
            read_bek_file(&missing).unwrap_err().code,
            BitLockerErrorCode::BekFileUnreadable
        );

        let wrong_ext = base.join("key.txt");
        std::fs::write(&wrong_ext, bek_bytes_124([7u8; 32])).unwrap();
        assert_eq!(
            read_bek_file(&wrong_ext).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );

        let bad = base.join("bad.bek");
        std::fs::write(&bad, b"not a bek").unwrap();
        assert_eq!(
            read_bek_file(&bad).unwrap_err().code,
            BitLockerErrorCode::BekFileInvalid
        );

        let good = base.join("good.BEK");
        let key = [0x11u8; 32];
        std::fs::write(&good, bek_bytes_124(key)).unwrap();
        let parsed = read_bek_file(&good).unwrap();
        assert_eq!(parsed.as_bytes(), &key);
        assert_eq!(parsed.path(), Some(good.as_path()));

        let dir_named_bek = base.join("dir.bek");
        std::fs::create_dir_all(&dir_named_bek).unwrap();
        assert_eq!(
            read_bek_file(&dir_named_bek).unwrap_err().code,
            BitLockerErrorCode::BekFileUnreadable
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn classify_volume_is_fail_closed() {
        let raw = |conv, prot, locked, pct| RawVolumeState {
            conversion: conv,
            protection_on: prot,
            locked,
            percent_complete: pct,
        };
        assert_eq!(
            classify_volume(&raw(
                Some(ConversionStatus::FullyDecrypted),
                Some(false),
                Some(false),
                Some(100)
            )),
            VolumeStatus::NotEncrypted
        );
        assert_eq!(
            classify_volume(&raw(
                Some(ConversionStatus::FullyEncrypted),
                Some(true),
                Some(false),
                None
            )),
            VolumeStatus::EncryptedAccessible
        );
        assert_eq!(
            classify_volume(&raw(
                Some(ConversionStatus::FullyEncrypted),
                Some(true),
                Some(true),
                None
            )),
            VolumeStatus::Locked
        );
        assert_eq!(
            classify_volume(&raw(
                Some(ConversionStatus::DecryptionInProgress),
                Some(false),
                Some(false),
                Some(42)
            )),
            VolumeStatus::Decrypting { percent: Some(42) }
        );
        assert_eq!(
            classify_volume(&raw(
                Some(ConversionStatus::EncryptionInProgress),
                Some(true),
                Some(false),
                Some(10)
            )),
            VolumeStatus::Encrypting { percent: Some(10) }
        );
        // 任意未知 / 矛盾字段都不能猜成未加密
        for r in [
            raw(
                Some(ConversionStatus::FullyDecrypted),
                Some(true),
                Some(false),
                None,
            ),
            raw(
                Some(ConversionStatus::FullyDecrypted),
                None,
                Some(false),
                None,
            ),
            raw(
                Some(ConversionStatus::FullyEncrypted),
                Some(true),
                None,
                None,
            ),
            raw(None, Some(false), Some(false), None),
            raw(
                Some(ConversionStatus::FullyDecrypted),
                Some(false),
                Some(true),
                None,
            ),
            raw(
                Some(ConversionStatus::FullyDecrypted),
                Some(false),
                None,
                None,
            ),
            raw(
                Some(ConversionStatus::Unknown(9)),
                Some(false),
                Some(false),
                None,
            ),
        ] {
            assert!(
                matches!(classify_volume(&r), VolumeStatus::Unknown { .. }),
                "must be unknown: {r:?}"
            );
        }
    }

    #[test]
    fn fve_status_v1_layout_and_flags_are_fail_closed() {
        let z = FveStatusV1::new();
        assert_eq!(z.structure_size, 32);
        assert_eq!(z.structure_version, 1);
        let base = &z as *const FveStatusV1 as usize;
        assert_eq!(&z.flags as *const u32 as usize - base, 8);
        assert_eq!(&z.converted_percent as *const f64 as usize - base, 16);
        assert_eq!(&z.last_convert_status as *const i32 as usize - base, 24);

        let classify = |flags: u32, pct: f64| {
            let out = FveStatusV1 {
                structure_size: 32,
                structure_version: 1,
                flags,
                converted_percent: pct,
                last_convert_status: 0,
            };
            let raw = parse_fve_output(&out);
            classify_volume(&RawVolumeState {
                conversion: raw.conversion,
                protection_on: raw.protection_on,
                locked: raw.locked,
                percent_complete: raw.percent_complete,
            })
        };
        // 观察到的真实 Flags 值（Windows 11 对照 WMI/manage-bde）：
        assert_eq!(classify(0x0000_0004, 100.0), VolumeStatus::NotEncrypted);
        assert_eq!(
            classify(0x0004_1109, 0.0),
            VolumeStatus::EncryptedAccessible
        );
        assert_eq!(classify(0x0004_1909, 0.0), VolumeStatus::Locked);
        assert_eq!(
            classify(0x0004_2111, 37.0),
            VolumeStatus::Decrypting { percent: Some(37) }
        );
        assert_eq!(
            classify(0x0004_0191, 50.0),
            VolumeStatus::Decrypting { percent: Some(50) }
        );
        assert_eq!(
            classify(0x0004_2121, 12.0),
            VolumeStatus::Encrypting { percent: Some(12) }
        );
        // 保护关闭但转换仍为 FullyEncrypted（suspended protection）不能算未加密。
        assert_eq!(
            classify(0x0004_0509, 100.0),
            VolumeStatus::EncryptedAccessible
        );
        // 位图缺失 / 矛盾 / 保护与解密矛盾都必须是 Unknown。
        for flags in [
            0u32,
            0x0000_0001,
            0x0000_000C,
            0x0000_0024,
            0x0000_1004,
            0x0000_0004 | 0x0000_1000,
        ] {
            assert!(
                matches!(classify(flags, 50.0), VolumeStatus::Unknown { .. }),
                "flags=0x{flags:08X}"
            );
        }
        // 百分比字段非法不影响 fail-closed 状态，但进度返回 None。
        assert_eq!(
            classify(0x0004_2111, f64::NAN),
            VolumeStatus::Decrypting { percent: None }
        );
    }

    #[test]
    fn strict_confirmed_decrypted_requires_explicit_fields() {
        let mut info = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        assert!(info.is_confirmed_decrypted());
        info.protection_on = None;
        assert!(!info.is_confirmed_decrypted());
        let mut info = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        info.conversion = None;
        assert!(!info.is_confirmed_decrypted());
        let mut info = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        info.conversion = Some(ConversionStatus::DecryptionPaused);
        assert!(!info.is_confirmed_decrypted());

        let target = VolumeInfo::not_encrypted(id('C'), RuntimeEnv::Desktop);
        let mut missing_prot = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        missing_prot.protection_on = None;
        let d = check_deploy_preflight(&target, &[missing_prot]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::Unknown);
        let mut missing_conv = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        missing_conv.conversion = None;
        let d = check_deploy_preflight(&target, &[missing_conv]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::Unknown);
        assert!(!check_deploy_preflight_all(&[]).allowed);
    }

    #[test]
    fn direct_unlock_requires_credentials_in_winpe() {
        let accessible = VolumeInfo::encrypted_accessible(
            id('C'),
            RuntimeEnv::WinPe,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        assert!(direct_unlock_decision(RuntimeEnv::Desktop, &accessible.status).is_ok());
        assert_eq!(
            direct_unlock_decision(RuntimeEnv::WinPe, &accessible.status)
                .unwrap_err()
                .code,
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly
        );
        let locked = VolumeInfo::locked(
            id('D'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        assert_eq!(
            direct_unlock_decision(RuntimeEnv::Desktop, &locked.status)
                .unwrap_err()
                .code,
            BitLockerErrorCode::NoUsableProtectorOrTpmOnly
        );
        let decrypted = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::WinPe);
        assert!(direct_unlock_decision(RuntimeEnv::WinPe, &decrypted.status).is_ok());
        let unknown = VolumeInfo::unknown(id('E'), RuntimeEnv::Desktop, "读取失败");
        assert_eq!(
            direct_unlock_decision(RuntimeEnv::Desktop, &unknown.status)
                .unwrap_err()
                .code,
            BitLockerErrorCode::StatusUnknown
        );
    }

    #[test]
    fn drive_letter_selection_ignores_folder_mount_points() {
        let paths = vec![
            "C:\\Mounts\\Data\\".to_string(),
            "F:\\".to_string(),
        ];
        assert_eq!(select_drive_letter(&paths), Some('F'));
        assert_eq!(
            select_drive_letter(&["C:\\Mounts\\Data\\".to_string()]),
            None
        );
        assert_eq!(
            select_drive_letter(&["d:\\".to_string()]),
            Some('D')
        );
    }

    #[test]
    fn powershell_literal_escaping_and_validation() {
        assert_eq!(ps_single_quote("a'b"), "'a''b'");
        assert_eq!(ps_single_quote("C:"), "'C:'");
        assert!(valid_ps_literal("\\\\?\\Volume{abc}\\"));
        assert!(!valid_ps_literal(""));
        assert!(!valid_ps_literal("C:\nD:"));
        assert!(!valid_ps_literal("C:\0"));
    }

    #[test]
    fn preflight_blocks_locked_accessible_unknown_and_component_unavailable() {
        let target = VolumeInfo::not_encrypted(id('C'), RuntimeEnv::Desktop);
        let ok = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        assert!(check_deploy_preflight(&target, &[ok.clone()]).allowed);

        let locked = VolumeInfo::locked(
            id('E'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        let d = check_deploy_preflight(&target, &[locked]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::Locked);

        let accessible = VolumeInfo::encrypted_accessible(
            id('E'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        let d = check_deploy_preflight(&target, &[accessible]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::EncryptedAccessible);
        assert!(d.reasons()[0].contains("可访问不等于未加密"));

        let unknown = VolumeInfo::unknown(id('E'), RuntimeEnv::Desktop, "读取失败");
        let d = check_deploy_preflight(&target, &[unknown]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::Unknown);

        let no_api = VolumeInfo::component_unavailable(id('E'), RuntimeEnv::WinPe, "缺少组件");
        let d = check_deploy_preflight(&target, &[no_api]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::ComponentUnavailable);

        let decrypting = VolumeInfo {
            status: VolumeStatus::Decrypting { percent: Some(50) },
            ..VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop)
        };
        let d = check_deploy_preflight(&target, &[decrypting]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::Converting);

        // 目标卷自己 unknown / locked 也必须阻止
        let bad_target = VolumeInfo::locked(id('C'), RuntimeEnv::Desktop, ProtectorSet::empty());
        assert!(!check_deploy_preflight(&bad_target, &[ok.clone()]).allowed);

        // 字段矛盾：status=NotEncrypted 但 protection_on=true 仍然阻止
        let contradictory = VolumeInfo {
            protection_on: Some(true),
            ..VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop)
        };
        let d = check_deploy_preflight(&target, &[contradictory]);
        assert!(!d.allowed);
        assert_eq!(d.blocks[0].kind, SafetyBlockKind::ProtectionOn);

        assert!(check_deploy_preflight_all(&[target, ok]).allowed);
    }

    #[test]
    fn plan_disk_unlock_skips_decrypted_and_retries_only_remaining() {
        let e_ok = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        let g_locked = VolumeInfo::locked(
            id('G'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([
                ProtectorKind::RecoveryPassword,
                ProtectorKind::BitLockerPassword,
                ProtectorKind::ExternalKey,
            ]),
        );
        let plan = plan_disk_unlock(&[e_ok.clone(), g_locked.clone()], RuntimeEnv::Desktop);
        match plan {
            DiskUnlockPlanResult::Ready(p) => {
                assert_eq!(p.targets, vec![id('G')]);
                assert_eq!(p.skipped, vec![id('E')]);
                assert!(p.needs_credential);
                assert!(p.tpm_only.is_empty());
            }
            other => panic!("unexpected plan: {other:?}"),
        }

        // 部分失败后重试：只处理剩余 G:
        let remaining = remaining_unlock_targets(&[e_ok.clone(), g_locked]);
        assert_eq!(remaining, vec![id('G')]);

        // 可访问但仍加密必须处理，不能跳过
        let c_accessible = VolumeInfo::encrypted_accessible(
            id('C'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::Tpm]),
        );
        let d_locked = VolumeInfo::locked(
            id('D'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        match plan_disk_unlock(&[c_accessible, d_locked], RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Ready(p) => {
                assert_eq!(p.targets, vec![id('C'), id('D')]);
                assert!(p.skipped.is_empty());
            }
            other => panic!("unexpected plan: {other:?}"),
        }

        // 全部未加密 → 无事可做
        match plan_disk_unlock(&[e_ok.clone()], RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::AlreadyDecrypted { skipped } => {
                assert_eq!(skipped, vec![id('E')]);
            }
            other => panic!("unexpected plan: {other:?}"),
        }
        // 空卷列表不能猜成已解密 / 未加密。
        match plan_disk_unlock(&[], RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Blocked(b) => {
                assert_eq!(b[0].kind, SafetyBlockKind::Unknown);
            }
            other => panic!("empty must be blocked: {other:?}"),
        }

        // 任一未知 → 整盘阻止，不误判
        let unknown = VolumeInfo::unknown(id('G'), RuntimeEnv::Desktop, "读取失败");
        match plan_disk_unlock(&[e_ok.clone(), unknown], RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Blocked(b) => {
                assert_eq!(b[0].kind, SafetyBlockKind::Unknown);
            }
            other => panic!("unexpected plan: {other:?}"),
        }

        // WinPE 即使卷可访问也需要凭证
        let accessible = VolumeInfo::encrypted_accessible(
            id('E'),
            RuntimeEnv::WinPe,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        match plan_disk_unlock(&[accessible], RuntimeEnv::WinPe) {
            DiskUnlockPlanResult::Ready(p) => {
                assert!(p.needs_credential);
                assert_eq!(p.targets, vec![id('E')]);
            }
            other => panic!("unexpected plan: {other:?}"),
        }

        // TPM-only 标记
        let tpm = VolumeInfo::locked(
            id('E'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::Tpm, ProtectorKind::TpmPin]),
        );
        match plan_disk_unlock(&[tpm], RuntimeEnv::Desktop) {
            DiskUnlockPlanResult::Ready(p) => {
                assert_eq!(p.tpm_only, vec![id('E')]);
            }
            other => panic!("unexpected plan: {other:?}"),
        }
    }

    #[test]
    fn disk_state_classification_mixed_and_unknown() {
        let ok = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        let locked = VolumeInfo::locked(
            id('G'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        assert_eq!(classify_disk_state(&[ok.clone()]), DiskState::NotEncrypted);
        assert_eq!(classify_disk_state(&[]), DiskState::Unknown);
        assert_eq!(classify_disk_state(&[locked.clone()]), DiskState::Locked);
        assert_eq!(
            classify_disk_state(&[ok.clone(), locked.clone()]),
            DiskState::PartialLocked
        );
        assert_eq!(
            classify_disk_state(&[
                VolumeInfo::unknown(id('E'), RuntimeEnv::Desktop, "读取失败"),
                ok.clone()
            ]),
            DiskState::Unknown
        );
        assert_eq!(
            classify_disk_state(&[
                VolumeInfo::component_unavailable(id('E'), RuntimeEnv::WinPe, "缺组件"),
                ok.clone()
            ]),
            DiskState::ComponentUnavailable
        );
        let tpm = VolumeInfo::locked(
            id('E'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::Tpm]),
        );
        assert_eq!(classify_disk_state(&[tpm]), DiskState::TpmOnly);
    }

    #[test]
    fn protector_set_and_credential_precheck() {
        let tpm_only = ProtectorSet::new([ProtectorKind::Tpm, ProtectorKind::TpmPin]);
        assert!(tpm_only.is_tpm_only());
        assert!(tpm_only.has_tpm());
        assert!(!tpm_only.has_credential_protector());
        assert!(tpm_only.available_credential_kinds().is_empty());

        let all = ProtectorSet::new([
            ProtectorKind::Tpm,
            ProtectorKind::RecoveryPassword,
            ProtectorKind::BitLockerPassword,
            ProtectorKind::ExternalKey,
            ProtectorKind::RecoveryPassword,
        ]);
        assert!(!all.is_tpm_only());
        assert_eq!(all.kinds().len(), 4);
        assert_eq!(
            all.available_credential_kinds(),
            vec![
                CredentialKind::RecoveryPassword,
                CredentialKind::BitLockerPassword,
                CredentialKind::ExternalKey
            ]
        );

        // TPM-only → 0x80310035
        assert_eq!(
            check_credential_supported(
                &tpm_only,
                RuntimeEnv::Desktop,
                CredentialKind::RecoveryPassword
            ),
            Err(BitLockerErrorCode::NoUsableProtectorOrTpmOnly)
        );
        assert_eq!(
            check_credential_supported(&tpm_only, RuntimeEnv::WinPe, CredentialKind::ExternalKey),
            Err(BitLockerErrorCode::NoUsableProtectorOrTpmOnly)
        );

        // 有恢复密码但无外部密钥 → 0x80310033
        let no_ext = ProtectorSet::new([
            ProtectorKind::Tpm,
            ProtectorKind::RecoveryPassword,
            ProtectorKind::BitLockerPassword,
        ]);
        assert_eq!(
            check_credential_supported(&no_ext, RuntimeEnv::Desktop, CredentialKind::ExternalKey),
            Err(BitLockerErrorCode::ProtectorMismatchOrMissing)
        );
        assert_eq!(
            check_credential_supported(
                &no_ext,
                RuntimeEnv::WinPe,
                CredentialKind::RecoveryPassword
            ),
            Ok(())
        );
        // 保护器未知（空）→ 不本地拦截
        assert_eq!(
            check_credential_supported(
                &ProtectorSet::empty(),
                RuntimeEnv::WinPe,
                CredentialKind::ExternalKey
            ),
            Ok(())
        );

        assert_eq!(
            ProtectorKind::from_wmi_type(3),
            ProtectorKind::RecoveryPassword
        );
        assert_eq!(ProtectorKind::from_wmi_type(2), ProtectorKind::ExternalKey);
        assert_eq!(
            ProtectorKind::from_wmi_type(8),
            ProtectorKind::BitLockerPassword
        );
        assert_eq!(ProtectorKind::from_fve_type(4), ProtectorKind::ExternalKey);
    }

    #[test]
    fn decrypt_progress_and_verify_never_complete_without_confirmed_status() {
        let accessible = VolumeInfo::encrypted_accessible(
            id('E'),
            RuntimeEnv::Desktop,
            ProtectorSet::new([ProtectorKind::RecoveryPassword]),
        );
        let p = DecryptProgress::from_volume(&accessible);
        assert!(!p.fully_decrypted);
        assert!(!p.is_done());
        assert!(verify_volume_fully_decrypted(&accessible).is_err());

        let decrypting = VolumeInfo {
            status: VolumeStatus::Decrypting { percent: Some(99) },
            conversion: Some(ConversionStatus::DecryptionInProgress),
            percent_complete: Some(99),
            protection_on: Some(false),
            ..VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop)
        };
        let p = DecryptProgress::from_volume(&decrypting);
        assert!(!p.fully_decrypted, "99% 也不能算完成");
        assert!(verify_volume_fully_decrypted(&decrypting).is_err());

        let unknown = VolumeInfo::unknown(id('E'), RuntimeEnv::Desktop, "读取失败");
        assert!(verify_volume_fully_decrypted(&unknown).is_err());
        let no_api = VolumeInfo::component_unavailable(id('E'), RuntimeEnv::WinPe, "缺组件");
        assert!(verify_volume_fully_decrypted(&no_api).is_err());

        let done = VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop);
        let p = DecryptProgress::from_volume(&done);
        assert!(p.fully_decrypted);
        assert!(verify_volume_fully_decrypted(&done).is_ok());

        // 字段矛盾时即使 status=NotEncrypted 也不能通过校验
        let contradictory = VolumeInfo {
            conversion: Some(ConversionStatus::DecryptionInProgress),
            ..VolumeInfo::not_encrypted(id('E'), RuntimeEnv::Desktop)
        };
        assert!(verify_volume_fully_decrypted(&contradictory).is_err());
    }

    #[test]
    fn percent_bits_parser_is_conservative() {
        assert_eq!(parse_percent_bits(0), Some(0));
        assert_eq!(parse_percent_bits(57), Some(57));
        assert_eq!(parse_percent_bits(100), Some(100));
        assert_eq!(parse_percent_bits(101), None);
        assert_eq!(parse_percent_bits(42.5f64.to_bits()), Some(43));
        assert_eq!(parse_percent_bits(f64::NAN.to_bits()), None);
        assert_eq!(parse_percent_bits(123_456_789), None);
    }

    #[test]
    fn legacy_fve_status_is_fail_closed() {
        let classify_legacy = |s: u32| {
            let r = legacy_status_to_raw(s).unwrap();
            classify_volume(&RawVolumeState {
                conversion: r.conversion,
                protection_on: r.protection_on,
                locked: r.locked,
                percent_complete: r.percent_complete,
            })
        };
        assert_eq!(classify_legacy(0), VolumeStatus::NotEncrypted);
        assert_eq!(classify_legacy(1), VolumeStatus::EncryptedAccessible);
        assert!(matches!(
            classify_legacy(2),
            VolumeStatus::Encrypting { .. }
        ));
        assert!(matches!(
            classify_legacy(3),
            VolumeStatus::Decrypting { .. }
        ));
        // 4 = 暂停（语义不明确）与未知值都不能猜
        assert!(legacy_status_to_raw(4).is_none());
        assert!(legacy_status_to_raw(99).is_none());
    }

    #[test]
    fn extract_windows_code_from_tool_output() {
        assert_eq!(
            extract_windows_code_from_text("错误: 0x80310033 外部密钥不匹配"),
            Some(0x8031_0033)
        );
        assert_eq!(
            extract_windows_code_from_text("HRESULT 0x8007045d"),
            Some(0x8007_045D)
        );
        assert_eq!(extract_windows_code_from_text("没有错误码"), None);
    }
}
