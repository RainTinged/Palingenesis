//! 工具箱 · 磁盘分区：状态、派生视图、弹窗草稿与后台任务。
//!
//! 所有真实写盘都经 `palingenesis_core::partition`：先复验目标（fail-closed），
//! 再在后台线程执行 diskpart，UI 线程只轮询结果。

use super::*;
use palingenesis_core::hw::{self, DiskInfo, FirmKind, PartInfo, PartKind, PartStyle, Snapshot};
use palingenesis_core::partition as corep;
use palingenesis_core::partition::{FsKind, InitStyle};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- 基础类型

/// 分区行 / 未分配区域的稳定身份：磁盘号 + 分区号（未分配为 0）+ 起始偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct PtKey {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
}

impl PtKey {
    pub fn unalloc(disk: u32, offset: u64) -> Self {
        Self {
            disk,
            part: 0,
            offset,
        }
    }

    pub fn init(disk: u32) -> Self {
        Self {
            disk,
            part: 0,
            offset: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtSrc {
    Row,
    Seg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtOpKind {
    Create,
    Format,
    Delete,
    Init,
    Extend,
    Shrink,
    Letter,
    Unletter,
}

impl PtOpKind {
    pub fn is_danger(self) -> bool {
        matches!(
            self,
            PtOpKind::Format | PtOpKind::Delete | PtOpKind::Init | PtOpKind::Unletter
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtDd {
    Letter,
    Fs,
    Cluster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtTextField {
    Size,
    Label,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtCheck {
    Quick,
    Compress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtKind {
    Unalloc,
    Esp,
    Msr,
    System,
    Data,
    Recovery,
    Extended,
    Logical,
    Bitlocker,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtStatus {
    System,
    Warn,
    Dim,
    Go,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtLockKind {
    Warn,
    Neutral,
    Info,
}

#[derive(Clone, Debug)]
pub struct PtLockInfo {
    pub kind: PtLockKind,
    pub title: &'static str,
    pub text: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtActKind {
    Extend,
    Shrink,
    Letter,
    Format,
    Delete,
}

#[derive(Clone, Debug)]
pub struct PtDataAction {
    pub kind: PtActKind,
    pub label: &'static str,
    pub ok: bool,
    pub reason: &'static str,
    pub danger: bool,
}

impl PtActKind {
    pub fn op(self) -> PtOpKind {
        match self {
            PtActKind::Extend => PtOpKind::Extend,
            PtActKind::Shrink => PtOpKind::Shrink,
            PtActKind::Letter => PtOpKind::Letter,
            PtActKind::Format => PtOpKind::Format,
            PtActKind::Delete => PtOpKind::Delete,
        }
    }
}

// ---------------------------------------------------------------- 派生视图

#[derive(Clone, Debug, PartialEq)]
pub struct PtPart {
    pub key: PtKey,
    pub kind: PtKind,
    pub number: u32,
    pub primary: bool,
    pub letter: Option<char>,
    pub label: Option<String>,
    pub fs: String,
    pub fs_kind: Option<FsKind>,
    /// 容量 / 可用（四舍五入到 MB）。
    pub mb: u64,
    pub free_mb: Option<u64>,
    pub used_mb: Option<u64>,
    pub shrink_max_mb: u64,
    pub bl: Option<bool>,
    pub locked: bool,
    pub offset: u64,
    pub size: u64,
}

impl PtPart {
    pub fn is_unalloc(&self) -> bool {
        self.kind == PtKind::Unalloc
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            PtKind::Esp => "ESP",
            PtKind::Msr => "MSR",
            PtKind::Recovery => "恢复",
            PtKind::System => "系统",
            PtKind::Data | PtKind::Bitlocker | PtKind::Logical => "数据",
            PtKind::Extended => "分区",
            PtKind::Other => "",
            PtKind::Unalloc => "",
        }
    }

    pub fn row_name(&self) -> String {
        if self.is_unalloc() {
            return "未分配空间".to_string();
        }
        if let Some(c) = self.letter {
            return format!("{}:", c);
        }
        let k = self.kind_label();
        if k.is_empty() {
            "卷".to_string()
        } else {
            k.to_string()
        }
    }

    pub fn label_text(&self) -> &str {
        self.label.as_deref().unwrap_or("")
    }

    pub fn is_low(&self) -> bool {
        matches!(self.kind, PtKind::System | PtKind::Data | PtKind::Logical)
            && self.free_mb.is_some_and(|f| f < 20480)
    }

    pub fn is_system_locked(&self, pe: bool) -> bool {
        self.kind == PtKind::System && !pe
    }

    pub fn is_row_locked(&self, disk: &PtDisk) -> bool {
        // 盘级锁定优先于未分配行放行：可移动 / 布局未知 / 动态磁盘整盘只读。
        if disk.removable || disk.layout_failed || disk.dynamic {
            return true;
        }
        if self.is_unalloc() {
            return false;
        }
        matches!(
            self.kind,
            PtKind::Esp
                | PtKind::Msr
                | PtKind::Recovery
                | PtKind::Bitlocker
                | PtKind::Extended
                | PtKind::Logical
                | PtKind::Other
        )
    }

    pub fn status_text(&self, disk: &PtDisk) -> &'static str {
        if self.is_unalloc() {
            return if create_block_reason(disk, self).is_some() {
                "不可新建"
            } else {
                "可新建"
            };
        }
        if self.kind == PtKind::System {
            return "当前系统";
        }
        if self.kind == PtKind::Bitlocker || self.locked {
            return "已锁定";
        }
        if self.is_low() {
            return "空间紧张";
        }
        if self.kind == PtKind::Recovery {
            return "WinRE";
        }
        if self.kind == PtKind::Esp {
            return "引导分区";
        }
        // 已经创建好的其余普通分区（数据 / 逻辑 / MSR / 扩展等）统一标记为正常，
        // 状态列不再留空；低空间、锁定、系统等特殊状态已在上方优先返回。
        "正常"
    }

    pub fn status_cls(&self, disk: &PtDisk) -> PtStatus {
        if self.kind == PtKind::System {
            return PtStatus::System;
        }
        if self.kind == PtKind::Bitlocker || self.locked {
            return PtStatus::Warn;
        }
        if self.is_low() {
            return PtStatus::Warn;
        }
        if matches!(self.kind, PtKind::Recovery | PtKind::Esp) {
            return PtStatus::Dim;
        }
        if self.is_unalloc() {
            return if create_block_reason(disk, self).is_some() {
                PtStatus::Warn
            } else {
                PtStatus::Go
            };
        }
        // 普通已创建分区：ink3 / 400 弱化显示「正常」。
        PtStatus::Dim
    }

    pub fn lock_info(&self) -> PtLockInfo {
        let neutral = PtLockKind::Neutral;
        match self.kind {
            PtKind::Esp => PtLockInfo {
                kind: neutral,
                title: "无法操作 · ESP 引导分区",
                text: "此分区供 UEFI 固件引导系统使用，不提供操作。",
            },
            PtKind::Msr => PtLockInfo {
                kind: neutral,
                title: "无法操作 · MSR 保留分区",
                text: "Microsoft 保留分区（MSR）供系统管理使用，不提供操作。",
            },
            PtKind::Recovery => PtLockInfo {
                kind: neutral,
                title: "无法操作 · 恢复分区（WinRE）",
                text: "此分区存放 Windows 恢复环境，不提供操作。",
            },
            PtKind::Bitlocker => PtLockInfo {
                kind: PtLockKind::Warn,
                title: "无法操作 · BitLocker 已加密",
                text: "请先解锁或解密该卷，再回到此处操作。",
            },
            PtKind::Extended | PtKind::Logical => PtLockInfo {
                kind: neutral,
                title: "无法操作 · 暂不支持扩展分区与逻辑分区",
                text: "扩展分区及其逻辑分区的创建、删除、格式化均不在基础能力内。",
            },
            _ => PtLockInfo {
                kind: neutral,
                title: "无法操作 · 此对象不可修改",
                text: "当前对象不提供分区操作。",
            },
        }
    }

    pub fn detail_title(&self) -> String {
        if self.is_unalloc() {
            return "未分配空间".to_string();
        }
        if let Some(c) = self.letter {
            let l = self.label_text();
            return if l.is_empty() {
                format!("{c}:")
            } else {
                format!("{c}: · {l}")
            };
        }
        let l = self.label_text();
        if !l.is_empty() {
            return l.to_string();
        }
        match self.kind {
            PtKind::Extended => "扩展分区".to_string(),
            PtKind::Recovery => "恢复分区".to_string(),
            _ => self.row_name(),
        }
    }

    pub fn detail_sub(&self, disk: &PtDisk) -> String {
        if self.is_unalloc() {
            format!("磁盘 {} · {} · 未分配", disk.index, disk.style_text)
        } else {
            format!(
                "磁盘 {} · {} · 第 {} 分区",
                disk.index, disk.style_text, self.number
            )
        }
    }

    /// (label, chip kind: 0 neutral / 2 warn / 4 accent)
    pub fn detail_chips(&self, disk: &PtDisk) -> Vec<(&'static str, u8)> {
        if self.is_unalloc() {
            return if create_block_reason(disk, self).is_some() {
                vec![("不可新建", 2)]
            } else {
                vec![("可新建", 4)]
            };
        }
        match self.kind {
            PtKind::System => vec![("系统分区", 0), ("当前系统", 4)],
            PtKind::Bitlocker => vec![("数据分区", 0), ("已加密", 2)],
            PtKind::Esp => vec![("ESP 引导分区", 0)],
            PtKind::Msr => vec![("MSR 保留分区", 0)],
            PtKind::Recovery => vec![("恢复分区", 0)],
            PtKind::Extended => vec![("扩展分区", 0)],
            PtKind::Logical => vec![("数据分区", 0)],
            _ => {
                let mut v = vec![("数据分区", 0)];
                if self.is_low() {
                    v.push(("空间紧张", 2));
                }
                v
            }
        }
    }

    pub fn part_style_text(&self, disk: &PtDisk) -> String {
        if self.kind == PtKind::Extended {
            return "MBR 扩展分区".to_string();
        }
        if self.kind == PtKind::Logical {
            return "MBR 逻辑分区".to_string();
        }
        match disk.style_text.as_str() {
            "GPT" => "GPT 主分区".to_string(),
            "MBR" => {
                if self.primary {
                    "MBR 主分区".to_string()
                } else {
                    "MBR 逻辑分区".to_string()
                }
            }
            other => other.to_string(),
        }
    }

    pub fn detail_kvs(&self, disk: &PtDisk) -> Vec<(&'static str, String)> {
        if self.is_unalloc() {
            return vec![
                ("容量", fmt_size(self.mb)),
                ("可新建容量", fmt_size(self.mb)),
                ("所在磁盘", format!("磁盘 {}", disk.index)),
                ("分区样式", disk.style_text.clone()),
            ];
        }
        let bl = match self.bl {
            Some(true) => "已加密",
            Some(false) => "未加密",
            None => "—",
        };
        let st = self.status_text(disk);
        vec![
            ("容量", fmt_size(self.mb)),
            (
                "可用空间",
                self.free_mb.map(fmt_size).unwrap_or_else(|| "—".into()),
            ),
            (
                "文件系统",
                if self.fs == "—" {
                    "—".to_string()
                } else {
                    self.fs.clone()
                },
            ),
            ("BitLocker", bl.to_string()),
            ("分区样式", self.part_style_text(disk)),
            ("状态", st.to_string()),
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PtDisk {
    pub index: u32,
    /// 空串表示未知型号（UI 显示 —）。
    pub model: String,
    pub cap_mb: u64,
    pub style: PartStyle,
    pub style_text: String,
    pub current: bool,
    pub layout_failed: bool,
    pub dynamic: bool,
    pub removable: bool,
    pub pboot: bool,
    pub parts: Vec<PtPart>,
    pub part_count: u32,
    pub primary_count: u32,
}

impl PtDisk {
    /// 未初始化空盘（RAW / Unknown 且无分区）：不生成未分配行，展示「初始化磁盘」卡。
    /// 已初始化但尚无分区的 GPT / MBR 盘会派生 `[0, size)` 未分配行，因此不算未初始化。
    pub fn is_empty_uninit(&self) -> bool {
        !self.removable
            && !self.layout_failed
            && !self.dynamic
            && self.parts.is_empty()
            && matches!(self.style, PartStyle::Raw | PartStyle::Unknown)
    }

    pub fn has_letter(&self) -> Option<&PtPart> {
        self.parts
            .iter()
            .find(|p| !p.is_unalloc() && p.letter.is_some())
    }

    pub fn adjacent_unalloc(&self, part_key: PtKey) -> Option<&PtPart> {
        let i = self.parts.iter().position(|p| p.key == part_key)?;
        let next = self.parts.get(i + 1)?;
        if next.is_unalloc() {
            Some(next)
        } else {
            None
        }
    }

    pub fn visible_segs(&self) -> Vec<PtSeg> {
        let mut segs = Vec::new();
        let mut un_mb: u64 = 0;
        let mut un_key: Option<PtKey> = None;
        let mut un_best = 0u64;
        for p in &self.parts {
            if p.is_unalloc() {
                un_mb = un_mb.saturating_add(p.mb);
                if un_key.is_none() || p.mb > un_best {
                    un_best = p.mb;
                    un_key = Some(p.key);
                }
            } else {
                segs.push(PtSeg {
                    key: p.key,
                    mb: p.mb,
                    kind: p.kind,
                    name: p.row_name(),
                });
            }
        }
        if let Some(key) = un_key {
            if un_mb > self.cap_mb / 100 {
                segs.push(PtSeg {
                    key,
                    mb: un_mb,
                    kind: PtKind::Unalloc,
                    name: "未分配".to_string(),
                });
            }
        }
        segs
    }
}

#[derive(Clone, Debug)]
pub struct PtSeg {
    pub key: PtKey,
    pub mb: u64,
    pub kind: PtKind,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PtView {
    pub pe: bool,
    pub disks: Vec<PtDisk>,
    pub free_letters: Vec<char>,
    pub recommended_style: InitStyle,
}

impl PtView {
    pub fn from_snapshot(snap: &Snapshot) -> Self {
        let pe = snap.pe;
        let cur_disk = snap.current_disk().map(|d| d.index);
        let installed = if pe {
            snap.installed.first().map(|os| (os.volume.disk, os.volume.offset))
        } else {
            None
        };
        let recommended_style = match snap.firmware.kind {
            Some(FirmKind::Bios) => InitStyle::Mbr,
            _ => InitStyle::Gpt,
        };
        let free_letters = corep::enum_free_letters(&snap.disks);
        let disks = snap
            .disks
            .iter()
            .map(|d| derive_disk(d, pe, cur_disk, installed))
            .collect();
        Self {
            pe,
            disks,
            free_letters,
            recommended_style,
        }
    }

    /// 桌面环境静默刷新：仅用最新磁盘布局重建视图，保留环境风格配置。
    /// PE 环境仍回退 `from_snapshot`（需已装系统标记）。
    pub fn refreshed_from_disks(&self, disks: &[DiskInfo]) -> Self {
        let pe = self.pe;
        let cur_disk = disks
            .iter()
            .find(|d| d.parts.iter().any(|p| p.current))
            .map(|d| d.index);
        let free_letters = corep::enum_free_letters(disks);
        let disks = disks
            .iter()
            .map(|d| derive_disk(d, pe, cur_disk, None))
            .collect();
        Self {
            pe,
            disks,
            free_letters,
            recommended_style: self.recommended_style,
        }
    }

    #[cfg(test)]
    pub fn from_disks_for_test(
        disks: &[DiskInfo],
        pe: bool,
        cur_disk: Option<u32>,
        installed: Option<(u32, u64)>,
        recommended_style: InitStyle,
    ) -> Self {
        // 测试环境不依赖系统盘符：按 D..=Z 去掉已占用盘符给出稳定集合
        let used = corep::free_letters_in_use(disks);
        let free_letters: Vec<char> = ('D'..='Z')
            .filter(|c| !used.contains(c))
            .collect();
        let disks = disks
            .iter()
            .map(|d| derive_disk(d, pe, cur_disk, installed))
            .collect();
        Self {
            pe,
            disks,
            free_letters,
            recommended_style,
        }
    }

    pub fn disk(&self, index: u32) -> Option<&PtDisk> {
        self.disks.iter().find(|d| d.index == index)
    }

    pub fn find_part(&self, key: PtKey) -> Option<(&PtDisk, &PtPart)> {
        let d = self.disks.iter().find(|d| d.index == key.disk)?;
        let p = d.parts.iter().find(|p| p.key == key)?;
        Some((d, p))
    }

    pub fn disk_count(&self) -> usize {
        self.disks.len()
    }

    pub fn part_count(&self) -> usize {
        self.disks
            .iter()
            .filter(|d| !d.layout_failed && !d.dynamic)
            .map(|d| d.part_count as usize)
            .sum()
    }

    /// 右栏「磁盘概览」空态卡：系统盘摘要（如 `磁盘 0 · C:`）。
    pub fn overview_system_text(&self) -> String {
        let Some(d) = self.disks.iter().find(|d| d.current) else {
            return "—".to_string();
        };
        let sys = d
            .parts
            .iter()
            .find(|p| p.kind == PtKind::System && p.letter.is_some())
            .or_else(|| d.parts.iter().find(|p| p.letter == Some('C')))
            .or_else(|| d.parts.iter().find(|p| p.kind == PtKind::System));
        match sys.and_then(|p| p.letter) {
            Some(c) => format!("磁盘 {} · {c}:", d.index),
            None => format!("磁盘 {}", d.index),
        }
    }

    /// 所有磁盘未分配空间合计（MB，含可移动盘上派生的未分配区间）。
    pub fn unalloc_total_mb(&self) -> u64 {
        self.disks
            .iter()
            .flat_map(|d| d.parts.iter())
            .filter(|p| p.is_unalloc())
            .fold(0u64, |acc, p| acc.saturating_add(p.mb))
    }

    /// 右栏「磁盘概览」空态卡的 KV 行：系统盘 / 未分配空间合计。
    pub fn overview_kvs(&self) -> Vec<(&'static str, String)> {
        let unalloc = self.unalloc_total_mb();
        vec![
            ("系统盘", self.overview_system_text()),
            (
                "未分配空间",
                if unalloc > 0 {
                    fmt_size(unalloc)
                } else {
                    "0 B".to_string()
                },
            ),
        ]
    }

    /// 把稳定身份解析回当前视图中的可选行（可移动 / 布局未知 / 空盘不可选）。
    pub fn selectable_key(&self, key: PtKey) -> Option<PtKey> {
        let d = self.disks.iter().find(|d| d.index == key.disk)?;
        if d.removable || d.layout_failed || d.dynamic {
            return None;
        }
        d.parts.iter().find(|p| p.key == key).map(|p| p.key)
    }

    pub fn fallback_key(&self) -> Option<PtKey> {
        for d in &self.disks {
            if d.removable || d.layout_failed || d.dynamic {
                continue;
            }
            if let Some(p) = d.parts.first() {
                return Some(p.key);
            }
        }
        None
    }

    pub fn resolve_hint(&self, hint: &PtSelHint) -> Option<PtKey> {
        match hint {
            PtSelHint::None => None,
            PtSelHint::Key(k) => self.selectable_key(*k),
            PtSelHint::Offset { disk, offset } => {
                let d = self.disks.iter().find(|d| d.index == *disk)?;
                if d.removable || d.layout_failed || d.dynamic {
                    return None;
                }
                d.parts
                    .iter()
                    .find(|p| !p.is_unalloc() && p.offset == *offset)
                    .map(|p| p.key)
            }
            PtSelHint::Unalloc { disk, offset } => {
                let d = self.disks.iter().find(|d| d.index == *disk)?;
                if d.removable || d.layout_failed || d.dynamic {
                    return None;
                }
                d.parts
                    .iter()
                    .find(|p| {
                        p.is_unalloc()
                            && *offset >= p.offset
                            && *offset < p.offset.saturating_add(p.size)
                    })
                    .map(|p| p.key)
            }
        }
    }
}

pub fn round_mb(bytes: u64) -> u64 {
    ((bytes as f64) / (1024.0 * 1024.0)).round() as u64
}

pub fn fmt_size(mb: u64) -> String {
    if mb >= 1024 {
        format!("{} GB", ((mb as f64) / 1024.0).round() as u64)
    } else {
        format!("{mb} MB")
    }
}

pub fn create_block_reason(disk: &PtDisk, p: &PtPart) -> Option<&'static str> {
    if disk.style_text == "MBR" && disk.primary_count >= 4 && p.is_unalloc() {
        return Some("MBR 主分区已达 4 个上限");
    }
    None
}

fn style_text(style: PartStyle) -> String {
    match style {
        PartStyle::Gpt => "GPT".to_string(),
        PartStyle::Mbr => "MBR".to_string(),
        PartStyle::Raw | PartStyle::Unknown => "RAW".to_string(),
    }
}

fn fs_kind_of(fs: &str) -> Option<FsKind> {
    match fs.trim().to_ascii_lowercase().as_str() {
        "ntfs" => Some(FsKind::Ntfs),
        "exfat" => Some(FsKind::Exfat),
        "fat32" => Some(FsKind::Fat32),
        _ => None,
    }
}

fn map_part_kind(
    raw: &PartInfo,
    disk_style: PartStyle,
    is_current_part: bool,
) -> PtKind {
    let is_extended = raw.kind == PartKind::Other
        && raw.letter.is_none()
        && disk_style == PartStyle::Mbr
        && raw.number <= 4;
    if is_extended {
        return PtKind::Extended;
    }
    if disk_style == PartStyle::Mbr && (!raw.primary || raw.number >= 5) {
        return PtKind::Logical;
    }
    if raw.bitlocker == Some(true) || raw.locked {
        return PtKind::Bitlocker;
    }
    match raw.kind {
        PartKind::Esp => PtKind::Esp,
        PartKind::Msr => PtKind::Msr,
        PartKind::Recovery => PtKind::Recovery,
        PartKind::System => PtKind::System,
        PartKind::Data if is_current_part => PtKind::System,
        PartKind::Data => PtKind::Data,
        PartKind::Other if is_current_part => PtKind::System,
        PartKind::Other => PtKind::Other,
    }
}

fn make_part(
    raw: &PartInfo,
    disk_index: u32,
    disk_style: PartStyle,
    is_current_part: bool,
) -> PtPart {
    let kind = map_part_kind(raw, disk_style, is_current_part);
    let mb = round_mb(raw.size);
    let free_mb = raw.free.map(round_mb);
    let used_mb = free_mb.map(|f| mb.saturating_sub(f));
    let fs = raw
        .fs
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "—")
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "ntfs" => "NTFS".to_string(),
            "exfat" => "exFAT".to_string(),
            "fat32" => "FAT32".to_string(),
            _ => s.to_string(),
        })
        .unwrap_or_else(|| "—".to_string());
    let label = raw
        .label
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let key = PtKey {
        disk: disk_index,
        part: raw.number,
        offset: raw.offset,
    };
    PtPart {
        key,
        kind,
        number: raw.number,
        primary: raw.primary,
        letter: raw.letter.map(|c| c.to_ascii_uppercase()),
        label,
        fs_kind: fs_kind_of(&fs),
        fs,
        mb,
        free_mb,
        used_mb,
        shrink_max_mb: free_mb.unwrap_or(0),
        bl: raw.bitlocker,
        locked: raw.locked || raw.bitlocker == Some(true),
        offset: raw.offset,
        size: raw.size,
    }
}

fn make_unalloc(disk: u32, offset: u64, size: u64) -> PtPart {
    let mb = round_mb(size);
    PtPart {
        key: PtKey::unalloc(disk, offset),
        kind: PtKind::Unalloc,
        number: 0,
        primary: false,
        letter: None,
        label: None,
        fs: "—".to_string(),
        fs_kind: None,
        mb,
        free_mb: None,
        used_mb: None,
        shrink_max_mb: 0,
        bl: None,
        locked: false,
        offset,
        size,
    }
}

/// 分区对齐粒度（常见 1 MiB / 2 MiB），依据分区起始偏移推断并限制在这个范围内。
/// 起始/分区之间的对齐空隙不是 Windows 磁盘管理里的「未分配空间」，不能生成可选中的行。
fn align_slack_bytes(raw_parts: &[&PartInfo]) -> u64 {
    const MIN_SLACK: u64 = 1024 * 1024;
    const MAX_SLACK: u64 = 2 * 1024 * 1024;
    fn gcd(mut a: u64, mut b: u64) -> u64 {
        while b != 0 {
            let r = a % b;
            a = b;
            b = r;
        }
        a
    }
    let mut g: u64 = 0;
    for p in raw_parts {
        if p.offset > 0 {
            g = gcd(g, p.offset);
        }
    }
    if g == 0 {
        return MAX_SLACK;
    }
    g.clamp(MIN_SLACK, MAX_SLACK)
}

/// Windows 创建分区时会在磁盘末尾保留一段不可用区域：GPT 备份表（33 扇区）以及
/// 为转换动态磁盘预留的约 1 MiB；再叠加分区末尾按对齐粒度向下取整的余量。
/// 这段空间在 Windows 磁盘管理里不显示为未分配空间，因此尾部空隙要额外扣除它。
/// 4Kn 扇区下 GPT 备份表约 132 KiB，这里留 256 KiB 余量。
const TAIL_RESERVE_BYTES: u64 = 1024 * 1024 + 256 * 1024;

fn derive_disk(
    d: &DiskInfo,
    pe: bool,
    cur_disk: Option<u32>,
    installed: Option<(u32, u64)>,
) -> PtDisk {
    let disk_current = cur_disk == Some(d.index)
        || d.parts.iter().any(|p| p.current)
        || (pe && installed.is_some_and(|(di, _)| di == d.index));
    let layout_failed = d.layout_failed || d.dynamic;
    let mut parts = Vec::new();
    if !layout_failed {
        let mut raw_parts: Vec<&PartInfo> = d.parts.iter().collect();
        raw_parts.sort_by_key(|p| p.offset);
        if d.removable {
            for p in raw_parts {
                let is_cur = p.current
                    || (pe && installed.is_some_and(|(di, off)| di == d.index && off == p.offset));
                parts.push(make_part(p, d.index, d.style, is_cur));
            }
        } else {
            let has_parts = !raw_parts.is_empty();
            let slack = if has_parts {
                align_slack_bytes(&raw_parts)
            } else {
                0
            };
            let tail_slack = if has_parts {
                slack.saturating_add(TAIL_RESERVE_BYTES)
            } else {
                0
            };
            let mut cursor: u64 = 0;
            for p in raw_parts {
                if p.offset > cursor && p.offset - cursor > slack {
                    parts.push(make_unalloc(d.index, cursor, p.offset - cursor));
                }
                let is_cur = p.current
                    || (!pe && cur_disk == Some(d.index) && p.kind == PartKind::System)
                    || (pe
                        && installed.is_some_and(|(di, off)| di == d.index && off == p.offset));
                parts.push(make_part(p, d.index, d.style, is_cur));
                cursor = cursor.max(p.offset.saturating_add(p.size));
            }
            // RAW / Unknown 且没有任何分区的盘是「未初始化」：不造未分配行，
            // 由 UI 以独立空盘卡 +「初始化磁盘」呈现。已初始化但尚无分区的 GPT/MBR
            // 盘必须保留整盘未分配 hole，否则初始化后无法新建卷。
            let raw_uninit = d.parts.is_empty()
                && matches!(d.style, PartStyle::Raw | PartStyle::Unknown);
            let tail = d.size.saturating_sub(cursor);
            if !raw_uninit && tail > tail_slack && tail > 0 {
                parts.push(make_unalloc(d.index, cursor, tail));
            }
        }
    }
    let part_count = parts.iter().filter(|p| !p.is_unalloc()).count() as u32;
    let primary_count = parts.iter().filter(|p| !p.is_unalloc() && p.primary).count() as u32;
    PtDisk {
        index: d.index,
        model: d.model.clone().unwrap_or_default(),
        cap_mb: round_mb(d.size),
        style: d.style,
        style_text: style_text(d.style),
        current: disk_current,
        layout_failed,
        dynamic: d.dynamic,
        removable: d.removable,
        pboot: pe && d.removable,
        parts,
        part_count,
        primary_count,
    }
}

// ---------------------------------------------------------------- 分段条宽度

pub fn seg_widths(segs: &[PtSeg], total_w: i32) -> Vec<i32> {
    let n = segs.len();
    if n == 0 {
        return Vec::new();
    }
    let gap = 2;
    let avail = (total_w - gap * (n as i32 - 1)).max(1);
    let total: u64 = segs.iter().map(|s| s.mb).sum::<u64>().max(1);
    let mut ws: Vec<i32> = segs
        .iter()
        .map(|s| {
            let w = ((avail as f64) * (s.mb as f64) / (total as f64)).round() as i32;
            w.max(5)
        })
        .collect();
    let mut sum: i32 = ws.iter().sum();
    if sum > avail {
        let flex_sum: i32 = ws
            .iter()
            .filter(|w| **w > 5)
            .map(|w| *w - 5)
            .sum();
        if flex_sum > 0 {
            let over = sum - avail;
            for w in ws.iter_mut() {
                if *w > 5 {
                    let cut = (over as i64 * (*w - 5) as i64 / flex_sum as i64) as i32;
                    *w = (*w - cut).max(5);
                }
            }
        }
        sum = ws.iter().sum();
        while sum > avail {
            let mut mi: Option<usize> = None;
            for (i, w) in ws.iter().enumerate() {
                if *w > 5 && mi.is_none_or(|m| *w > ws[m]) {
                    mi = Some(i);
                }
            }
            let Some(i) = mi else { break };
            ws[i] -= 1;
            sum -= 1;
        }
    }
    ws
}

// ---------------------------------------------------------------- 弹窗草稿

/// 分配单元选项：(显示文本, 传给核心的字节数；默认项按 4096 传)。
pub const PT_CLUSTERS: [(&str, u64); 9] = [
    ("默认（推荐）", 4096),
    ("512 字节", 512),
    ("1024 字节", 1024),
    ("2048 字节", 2048),
    ("4096 字节", 4096),
    ("8192 字节", 8192),
    ("16384 字节", 16384),
    ("32768 字节", 32768),
    ("65536 字节", 65536),
];

pub const PT_FS_LIST: [FsKind; 3] = [FsKind::Ntfs, FsKind::Exfat, FsKind::Fat32];

#[derive(Clone, Debug)]
pub struct PtTargetPart {
    pub key: PtKey,
    pub kind: PtKind,
    pub number: u32,
    pub letter: Option<char>,
    pub label: String,
    pub fs: String,
    pub fs_kind: Option<FsKind>,
    pub mb: u64,
    pub used_mb: u64,
    pub offset: u64,
    pub size: u64,
    pub adjacent_unalloc: Option<(u64, u64, u64)>, // (offset, size, mb)
    pub is_unalloc: bool,
    /// 采集时的锁定状态：行级只读 / 系统卷锁；执行前构造脚本时再次 fail-closed。
    pub row_locked: bool,
    pub sys_locked: bool,
}

#[derive(Clone, Debug)]
pub struct PtTarget {
    pub disk_index: u32,
    pub disk_model: String,
    pub disk_cap_mb: u64,
    pub recommended_style: InitStyle,
    pub create_block: Option<String>,
    pub part: Option<PtTargetPart>,
}

impl PtTarget {
    pub fn part_ref(&self) -> Option<&PtTargetPart> {
        self.part.as_ref()
    }

    pub fn part_name_basic(&self) -> String {
        let Some(p) = self.part.as_ref() else {
            return "卷".to_string();
        };
        if let Some(c) = p.letter {
            return format!("{c}:");
        }
        if !p.label.is_empty() {
            return p.label.clone();
        }
        "卷".to_string()
    }

    pub fn target_name(&self) -> String {
        let Some(p) = self.part.as_ref() else {
            return format!("磁盘 {}", self.disk_index);
        };
        if let Some(c) = p.letter {
            return if p.label.is_empty() {
                format!("{c}:")
            } else {
                format!("{c}:（{}）", p.label)
            };
        }
        if !p.label.is_empty() {
            return p.label.clone();
        }
        let k = kind_label_of(p.kind);
        if k.is_empty() {
            "卷".to_string()
        } else {
            k.to_string()
        }
    }
}

pub fn capture_target(view: &PtView, key: PtKey) -> Option<PtTarget> {
    let disk = view.disk(key.disk)?;
    if disk.removable || disk.layout_failed || disk.dynamic {
        return None;
    }
    let rec = view.recommended_style;
    if key.part == 0 && key.offset == 0 && disk.parts.is_empty() {
        return Some(PtTarget {
            disk_index: disk.index,
            disk_model: disk.model.clone(),
            disk_cap_mb: disk.cap_mb,
            recommended_style: rec,
            create_block: None,
            part: None,
        });
    }
    let p = disk.parts.iter().find(|p| p.key == key)?;
    let create_block = if p.is_unalloc() {
        create_block_reason(disk, p).map(str::to_string)
    } else {
        None
    };
    let adj = disk.adjacent_unalloc(key).map(|a| (a.offset, a.size, a.mb));
    let used_mb = p.used_mb.unwrap_or(0);
    let label = p.label_text().to_string();
    Some(PtTarget {
        disk_index: disk.index,
        disk_model: disk.model.clone(),
        disk_cap_mb: disk.cap_mb,
        recommended_style: rec,
        create_block,
        part: Some(PtTargetPart {
            key: p.key,
            kind: p.kind,
            number: p.number,
            letter: p.letter,
            label,
            fs: p.fs.clone(),
            fs_kind: p.fs_kind,
            mb: p.mb,
            used_mb,
            offset: p.offset,
            size: p.size,
            adjacent_unalloc: adj,
            is_unalloc: p.is_unalloc(),
            row_locked: p.is_row_locked(disk),
            sys_locked: p.is_system_locked(view.pe),
        }),
    })
}

#[derive(Clone, Debug)]
pub struct PtDraft {
    pub label: String,
    pub fs: FsKind,
    pub cluster: usize,
    /// create: "auto" / "none" / 盘符字母；letter: 盘符字母。
    pub letter: String,
    pub auto_letter: Option<char>,
    pub quick: bool,
    pub compress: bool,
    pub size_text: String,
    pub mb: u64,
    pub style: InitStyle,
}

impl PtDraft {
    pub fn cluster_bytes(&self) -> u64 {
        PT_CLUSTERS
            .get(self.cluster)
            .map(|c| c.1)
            .unwrap_or(PT_CLUSTERS[0].1)
    }

    pub fn cluster_label(&self) -> &'static str {
        PT_CLUSTERS
            .get(self.cluster)
            .map(|c| c.0)
            .unwrap_or(PT_CLUSTERS[0].0)
    }

    pub fn letter_char(&self) -> Option<char> {
        let mut it = self.letter.chars();
        let c = it.next()?;
        if it.next().is_some() || !c.is_ascii_alphabetic() {
            return None;
        }
        Some(c.to_ascii_uppercase())
    }

    pub fn resolved_create_letter(&self) -> Option<char> {
        match self.letter.as_str() {
            "auto" => self.auto_letter,
            "none" => None,
            _ => self.letter_char(),
        }
    }

    /// 新建卷的盘符模式：`auto` 但没有任何可用盘符时退化为不分配，
    /// 与原型 `autoLetter()` 为空时脚本不写 `assign`、成功文案不带盘符保持一致。
    pub fn create_letter_mode(&self) -> Result<corep::LetterMode, String> {
        match self.letter.as_str() {
            "auto" => Ok(if self.auto_letter.is_some() {
                corep::LetterMode::Auto
            } else {
                corep::LetterMode::None
            }),
            "none" => Ok(corep::LetterMode::None),
            _ => Ok(corep::LetterMode::Fixed(
                self.letter_char().ok_or_else(|| "盘符无效".to_string())?,
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtSelHint {
    None,
    Key(PtKey),
    Offset { disk: u32, offset: u64 },
    Unalloc { disk: u32, offset: u64 },
}

#[derive(Clone, Debug)]
pub struct PtModal {
    pub level: u8,
    pub op: PtOpKind,
    pub key: PtKey,
    pub target: PtTarget,
    pub draft: PtDraft,
    pub scroll: i32,
    pub max_scroll: i32,
    pub shrink_querying: bool,
    pub shrink_err: Option<String>,
    pub shrink_max: u64,
}

pub fn parse_mb(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<u64>().ok()
}

impl PtModal {
    pub fn has_size_field(&self) -> bool {
        matches!(self.op, PtOpKind::Create | PtOpKind::Extend | PtOpKind::Shrink)
    }

    pub fn has_format_fields(&self) -> bool {
        matches!(self.op, PtOpKind::Create | PtOpKind::Format)
    }

    pub fn target_mb(&self) -> u64 {
        self.target.part_ref().map(|p| p.mb).unwrap_or(0)
    }

    pub fn extend_max_mb(&self) -> u64 {
        self.target
            .part_ref()
            .and_then(|p| p.adjacent_unalloc)
            .map(|a| a.2)
            .unwrap_or(0)
    }

    pub fn label_validation(&self) -> Result<String, String> {
        corep::validate_label(&self.draft.label)
    }

    /// 大小输入框的提示与是否错误。
    pub fn size_hint(&self) -> (String, bool) {
        match self.op {
            PtOpKind::Create => {
                let max = self.target_mb();
                let Some(v) = parse_mb(&self.draft.size_text) else {
                    return (format!("请输入 1 ~ {max} MB 之间的整数"), true);
                };
                if v < 1 {
                    return ("最小 1 MB".to_string(), true);
                }
                // 原型 validate() 先判 FAT32 上限，再判超过可用空间。
                if self.draft.fs == FsKind::Fat32 && v > 32768 {
                    return ("FAT32 最大支持 32 GB（32768 MB）".to_string(), true);
                }
                if v > max {
                    return (format!("不能超过最大可用空间 {max} MB"), true);
                }
                (format!("= {} · 最大 {max} MB", fmt_size(v)), false)
            }
            PtOpKind::Extend => {
                let max = self.extend_max_mb();
                let Some(v) = parse_mb(&self.draft.size_text) else {
                    return (format!("请输入 1 ~ {max} MB 之间的整数"), true);
                };
                if v < 1 {
                    return ("最小 1 MB".to_string(), true);
                }
                if v > max {
                    return (format!("不能超过相邻未分配空间 {max} MB"), true);
                }
                let total = self.target_mb().saturating_add(v);
                (
                    format!("扩展后总计 {total} MB（{}）", fmt_size(total)),
                    false,
                )
            }
            PtOpKind::Shrink => {
                if self.shrink_querying {
                    return ("正在查询可压缩空间…".to_string(), false);
                }
                if let Some(e) = &self.shrink_err {
                    return (e.clone(), true);
                }
                let max = self.shrink_max;
                let Some(v) = parse_mb(&self.draft.size_text) else {
                    return (format!("请输入 1 ~ {max} MB 之间的整数"), true);
                };
                if v < 1 {
                    return ("最小 1 MB".to_string(), true);
                }
                if v > max {
                    return (format!("不能超过可用压缩空间 {max} MB"), true);
                }
                let total = self.target_mb().saturating_sub(v);
                (
                    format!("压缩后的总计大小 {total} MB（{}）", fmt_size(total)),
                    false,
                )
            }
            _ => (String::new(), false),
        }
    }

    pub fn format_fs_hint(&self) -> (String, bool) {
        let Some(p) = self.target.part_ref() else {
            return (String::new(), false);
        };
        if self.draft.fs == FsKind::Fat32
            && (p.mb > 32768 || p.size > 32 * 1024 * 1024 * 1024)
        {
            (
                "FAT32 最大支持 32 GB，当前卷容量超出上限".to_string(),
                true,
            )
        } else {
            (
                "FAT32 最大支持 32 GB；NTFS 支持压缩与大卷".to_string(),
                false,
            )
        }
    }

    pub fn compress_hint(&self) -> (String, bool) {
        if !self.draft.quick {
            (
                "将执行完整格式化，耗时更长（原型中耗时相同）".to_string(),
                true,
            )
        } else {
            (
                "选择 NTFS 时可用；取消勾选快速格式化将执行完整格式化".to_string(),
                false,
            )
        }
    }

    pub fn compress_enabled(&self) -> bool {
        self.has_format_fields() && self.draft.fs == FsKind::Ntfs
    }

    pub fn letter_hint(&self, view: &PtView) -> (String, bool) {
        if view.free_letters.is_empty() {
            ("没有可用的驱动器号，无法分配".to_string(), true)
        } else {
            (
                "只列出未被占用的驱动器号（排除 A: / B:）".to_string(),
                false,
            )
        }
    }

    pub fn primary_enabled(&self, view: &PtView) -> bool {
        // fail-closed：以当前实时视图重新校验目标与锁定策略，不能只信打开弹窗时的快照。
        if !self.target_matches_view(view) || !op_allowed(view, self.key, self.op) {
            return false;
        }
        match self.op {
            PtOpKind::Create => {
                let Some(p) = self.target.part_ref() else {
                    return false;
                };
                if !p.is_unalloc || self.target.create_block.is_some() {
                    return false;
                }
                let max = p.mb;
                let Some(v) = parse_mb(&self.draft.size_text) else {
                    return false;
                };
                if v < 1 || v > max {
                    return false;
                }
                if self.draft.fs == FsKind::Fat32 && v > 32768 {
                    return false;
                }
                if self.draft.cluster >= PT_CLUSTERS.len() {
                    return false;
                }
                if self.label_validation().is_err() {
                    return false;
                }
                match self.draft.letter.as_str() {
                    "auto" | "none" => true,
                    _ => self
                        .draft
                        .letter_char()
                        .is_some_and(|c| view.free_letters.contains(&c)),
                }
            }
            PtOpKind::Format => {
                let Some(p) = self.target.part_ref() else {
                    return false;
                };
                if p.is_unalloc || p.kind == PtKind::System && !view.pe {
                    return false;
                }
                if self.draft.fs == FsKind::Fat32
                    && (p.mb > 32768 || p.size > 32 * 1024 * 1024 * 1024)
                {
                    return false;
                }
                if self.draft.cluster >= PT_CLUSTERS.len() {
                    return false;
                }
                self.label_validation().is_ok()
            }
            PtOpKind::Extend => {
                let max = self.extend_max_mb();
                max > 0
                    && parse_mb(&self.draft.size_text).is_some_and(|v| v >= 1 && v <= max)
            }
            PtOpKind::Shrink => {
                if self.shrink_querying || self.shrink_err.is_some() {
                    return false;
                }
                let max = self.shrink_max;
                max > 0
                    && parse_mb(&self.draft.size_text).is_some_and(|v| v >= 1 && v <= max)
            }
            PtOpKind::Letter => {
                let Some(p) = self.target.part_ref() else {
                    return false;
                };
                let Some(c) = self.draft.letter_char() else {
                    return false;
                };
                view.free_letters.contains(&c) && p.letter != Some(c)
            }
            PtOpKind::Delete => self.target.part_ref().is_some_and(|p| !p.is_unalloc),
            PtOpKind::Unletter => self
                .target
                .part_ref()
                .is_some_and(|p| !p.is_unalloc && p.letter.is_some()),
            PtOpKind::Init => self.target.part.is_none(),
        }
    }

    /// 第一级确认：校验并把输入解析进草稿。
    pub fn commit_level1(&mut self, view: &PtView) -> Result<(), String> {
        if !self.primary_enabled(view) {
            return Err("请检查输入".to_string());
        }
        if matches!(
            self.op,
            PtOpKind::Create | PtOpKind::Extend | PtOpKind::Shrink
        ) {
            let v = parse_mb(&self.draft.size_text).ok_or_else(|| "请输入整数".to_string())?;
            self.draft.mb = v;
        }
        match self.op {
            PtOpKind::Create => {
                let trimmed = self.label_validation()?;
                self.draft.label = trimmed;
                let p = self.target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
                let letter = self.draft.create_letter_mode()?;
                let params = corep::CreateParams {
                    disk: self.key.disk,
                    offset: p.offset,
                    size_mb: self.draft.mb,
                    max_mb: p.mb,
                    letter,
                    fs: self.draft.fs,
                    unit_bytes: self.draft.cluster_bytes(),
                    label: self.draft.label.clone(),
                    quick: self.draft.quick,
                    compress: self.draft.compress && self.draft.fs == FsKind::Ntfs,
                };
                corep::validate_create(&params)?;
            }
            PtOpKind::Format => {
                let trimmed = self.label_validation()?;
                self.draft.label = trimmed;
                let p = self.target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
                let params = corep::FormatParams {
                    disk: self.key.disk,
                    part: p.number,
                    offset: p.offset,
                    size: p.size,
                    letter: p.letter,
                    label: self.draft.label.clone(),
                    fs: self.draft.fs,
                    unit_bytes: self.draft.cluster_bytes(),
                    quick: self.draft.quick,
                    compress: self.draft.compress && self.draft.fs == FsKind::Ntfs,
                    volume_bytes: p.size,
                };
                corep::validate_format(&params)?;
            }
            PtOpKind::Extend => {
                let p = self.target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
                let max = self.extend_max_mb();
                let params = corep::ExtendParams {
                    disk: self.key.disk,
                    part: p.number,
                    offset: p.offset,
                    size: p.size,
                    size_mb: self.draft.mb,
                    max_mb: max,
                };
                corep::validate_extend(&params)?;
            }
            PtOpKind::Shrink => {
                let p = self.target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
                let max = self.shrink_max;
                let params = corep::ShrinkParams {
                    disk: self.key.disk,
                    part: p.number,
                    offset: p.offset,
                    size: p.size,
                    size_mb: self.draft.mb,
                    max_mb: max,
                };
                corep::validate_shrink(&params)?;
            }
            PtOpKind::Letter => {
                let c = self.draft.letter_char().ok_or_else(|| "盘符无效".to_string())?;
                if !view.free_letters.contains(&c) {
                    return Err("没有可用的驱动器号，无法分配".to_string());
                }
            }
            PtOpKind::Delete | PtOpKind::Init | PtOpKind::Unletter => {}
        }
        self.level = 2;
        self.scroll = 0;
        self.max_scroll = 0;
        Ok(())
    }

    /// 目标快照是否仍与实时视图一致（身份、起始偏移、大小、编号/盘符）。
    fn target_matches_view(&self, view: &PtView) -> bool {
        if self.op == PtOpKind::Init {
            let Some(d) = view.disk(self.key.disk) else {
                return false;
            };
            return self.target.part.is_none()
                && d.parts.is_empty()
                && !d.removable
                && !d.layout_failed
                && !d.dynamic;
        }
        let Some((disk, p)) = view.find_part(self.key) else {
            return false;
        };
        let Some(t) = self.target.part_ref() else {
            return false;
        };
        t.key == p.key
            && t.number == p.number
            && t.offset == p.offset
            && t.size == p.size
            && t.is_unalloc == p.is_unalloc()
            && !disk.removable
            && !disk.layout_failed
            && !disk.dynamic
            && t.row_locked == p.is_row_locked(disk)
            && t.sys_locked == p.is_system_locked(view.pe)
    }
}

// ---------------------------------------------------------------- 操作 / 日志

fn kind_label_of(kind: PtKind) -> &'static str {
    match kind {
        PtKind::Esp => "ESP",
        PtKind::Msr => "MSR",
        PtKind::Recovery => "恢复",
        PtKind::System => "系统",
        PtKind::Data | PtKind::Bitlocker | PtKind::Logical => "数据",
        PtKind::Extended => "分区",
        PtKind::Other | PtKind::Unalloc => "",
    }
}

pub fn op_title(op: PtOpKind, target: &PtTarget) -> String {
    let pn = target.part_name_basic();
    match op {
        PtOpKind::Create => "新建简单卷".to_string(),
        PtOpKind::Format => format!("格式化 {pn}"),
        PtOpKind::Delete => format!("删除卷 {pn}"),
        PtOpKind::Extend => format!("扩展卷 {pn}"),
        PtOpKind::Shrink => format!("压缩卷 {pn}"),
        PtOpKind::Letter => match target.part_ref().and_then(|p| p.letter) {
            Some(c) => format!("更改 {c}: 的驱动器号"),
            None => "添加驱动器号".to_string(),
        },
        PtOpKind::Unletter => format!("删除驱动器号 {pn}"),
        PtOpKind::Init => format!("初始化磁盘 {}", target.disk_index),
    }
}

#[derive(Clone, Debug)]
pub struct PtPrepared {
    pub title: String,
    pub script: String,
    pub verify_part: Option<u32>,
    pub verify_offset: u64,
    pub verify_size: u64,
    pub ok_text: String,
    pub hint: PtSelHint,
    pub shrink_note: Option<String>,
}

pub fn build_op(
    op: PtOpKind,
    key: PtKey,
    target: &PtTarget,
    draft: &PtDraft,
    shrink_max: u64,
) -> Result<PtPrepared, String> {
    let title = op_title(op, target);

    let (script, ok_text, verify_part, verify_offset, verify_size, hint, shrink_note) = match op {
        PtOpKind::Create => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if !p.is_unalloc {
                return Err("目标不是未分配空间".to_string());
            }
            if p.row_locked {
                return Err("目标磁盘或对象处于只读状态".to_string());
            }
            if let Some(reason) = &target.create_block {
                return Err(reason.clone());
            }
            let letter = draft.create_letter_mode()?;
            let params = corep::CreateParams {
                disk: key.disk,
                offset: p.offset,
                size_mb: draft.mb,
                max_mb: p.mb,
                letter,
                fs: draft.fs,
                unit_bytes: draft.cluster_bytes(),
                label: draft.label.trim().to_string(),
                quick: draft.quick,
                compress: draft.compress && draft.fs == FsKind::Ntfs,
            };
            let script = corep::script_create(&params)?;
            let letter_txt = draft
                .resolved_create_letter()
                .map(|c| format!(" {c}:"))
                .unwrap_or_default();
            let ok_text = format!(
                "已在磁盘 {} 创建简单卷{}（{}，{}）",
                key.disk,
                letter_txt,
                fmt_size(draft.mb),
                draft.fs.label()
            );
            (
                script,
                ok_text,
                None,
                p.offset,
                p.size,
                PtSelHint::Offset {
                    disk: key.disk,
                    offset: p.offset,
                },
                None,
            )
        }
        PtOpKind::Format => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked || p.sys_locked {
                return Err("目标卷受到保护，不能格式化".to_string());
            }
            let label = draft.label.trim().to_string();
            let params = corep::FormatParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                letter: p.letter,
                label: label.clone(),
                fs: draft.fs,
                unit_bytes: draft.cluster_bytes(),
                quick: draft.quick,
                compress: draft.compress && draft.fs == FsKind::Ntfs,
                volume_bytes: p.size,
            };
            let script = corep::script_format(&params)?;
            let name = if let Some(c) = p.letter {
                format!("{c}:")
            } else if !p.label.is_empty() {
                p.label.clone()
            } else {
                "该卷".to_string()
            };
            let suffix = if p.label != label {
                "，卷标已更新"
            } else {
                ""
            };
            let ok_text = format!(
                "已格式化 {name} 为 {}{suffix}",
                draft.fs.label()
            );
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Key(p.key),
                None,
            )
        }
        PtOpKind::Delete => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked || p.sys_locked {
                return Err("目标卷受到保护，不能删除".to_string());
            }
            let params = corep::DeleteParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                letter: p.letter,
            };
            let script = corep::script_delete(&params)?;
            let pn = if let Some(c) = p.letter {
                format!("{c}:")
            } else if !p.label.is_empty() {
                p.label.clone()
            } else {
                let k = kind_label_of(p.kind);
                if k.is_empty() {
                    "卷".to_string()
                } else {
                    k.to_string()
                }
            };
            let ok_text = format!(
                "已删除卷 {pn}，{} 空间已变为未分配",
                fmt_size(p.mb)
            );
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Unalloc {
                    disk: key.disk,
                    offset: p.offset,
                },
                None,
            )
        }
        PtOpKind::Extend => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked {
                return Err("目标卷处于只读状态".to_string());
            }
            let max_mb = p.adjacent_unalloc.map(|a| a.2).unwrap_or(0);
            let params = corep::ExtendParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                size_mb: draft.mb,
                max_mb,
            };
            let script = corep::script_extend(&params)?;
            let total = p.mb.saturating_add(draft.mb);
            let ok_text = format!(
                "已扩展 {} {} MB，当前容量 {}",
                target.part_name_basic(),
                draft.mb,
                fmt_size(total)
            );
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Key(p.key),
                None,
            )
        }
        PtOpKind::Shrink => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked {
                return Err("目标卷处于只读状态".to_string());
            }
            let params = corep::ShrinkParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                size_mb: draft.mb,
                max_mb: shrink_max,
            };
            let script = corep::script_shrink(&params)?;
            let note = Some(format!(
                "shrink querymax 输出：支持的最大收缩量为 {shrink_max} MB"
            ));
            let total = p.mb.saturating_sub(draft.mb);
            let ok_text = format!(
                "已压缩 {} {} MB，当前容量 {}，新增 {} 未分配空间",
                target.part_name_basic(),
                draft.mb,
                fmt_size(total),
                fmt_size(draft.mb)
            );
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Key(p.key),
                note,
            )
        }
        PtOpKind::Letter => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked || p.sys_locked {
                return Err("目标卷受到保护，不能更改驱动器号".to_string());
            }
            let new_letter = draft.letter_char().ok_or_else(|| "盘符无效".to_string())?;
            let params = corep::LetterParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                current: p.letter,
                new_letter,
                add: p.letter.is_none(),
            };
            let script = corep::script_letter(&params)?;
            let new_txt = format!("{new_letter}:");
            let ok_text = if let Some(old) = p.letter {
                format!("已将 {old}: 更改为 {new_txt}")
            } else {
                let name = if p.label.is_empty() {
                    "该卷"
                } else {
                    p.label.as_str()
                };
                format!("已为 {name} 分配驱动器号 {new_txt}")
            };
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Key(p.key),
                None,
            )
        }
        PtOpKind::Unletter => {
            let p = target.part_ref().ok_or_else(|| "目标已变化".to_string())?;
            if p.is_unalloc {
                return Err("目标不是分区".to_string());
            }
            if p.row_locked || p.sys_locked {
                return Err("目标卷受到保护，不能删除驱动器号".to_string());
            }
            let letter = p.letter.ok_or_else(|| "该卷没有驱动器号".to_string())?;
            let params = corep::UnletterParams {
                disk: key.disk,
                part: p.number,
                offset: p.offset,
                size: p.size,
                letter,
            };
            let script = corep::script_unletter(&params)?;
            let suffix = if p.label.is_empty() {
                String::new()
            } else {
                format!("（{}）", p.label)
            };
            let ok_text = format!("已删除驱动器号 {letter}:{suffix}");
            (
                script,
                ok_text,
                Some(p.number),
                p.offset,
                p.size,
                PtSelHint::Key(p.key),
                None,
            )
        }
        PtOpKind::Init => {
            if target.part.is_some() {
                return Err("目标不是空磁盘".to_string());
            }
            let params = corep::InitParams {
                disk: key.disk,
                style: draft.style,
            };
            let script = corep::script_init(&params)?;
            let style = match draft.style {
                InitStyle::Gpt => "GPT",
                InitStyle::Mbr => "MBR",
            };
            let ok_text = format!(
                "已初始化 磁盘 {}（{style}），{} 空间变为未分配",
                key.disk,
                fmt_size(target.disk_cap_mb)
            );
            (script, ok_text, None, 0, 0, PtSelHint::None, None)
        }
    };

    Ok(PtPrepared {
        title,
        script,
        verify_part,
        verify_offset,
        verify_size,
        ok_text,
        hint,
        shrink_note,
    })
}

fn local_now_secs() -> u64 {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    t.wHour as u64 * 3600 + t.wMinute as u64 * 60 + t.wSecond as u64
}

fn hms(secs: u64) -> String {
    let s = secs % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

pub fn build_log_text(
    title: &str,
    script: &str,
    ok_text: &str,
    err_text: &str,
    ms: u64,
    log_path: &str,
    shrink_note: Option<&str>,
) -> String {
    let t1_secs = local_now_secs();
    let t0_secs = t1_secs.saturating_sub(ms / 1000);
    let t0 = hms(t0_secs);
    let t1 = hms(t1_secs);
    let mut out = Vec::new();
    let path = if log_path.trim().is_empty() {
        "—"
    } else {
        log_path
    };
    out.push(format!("日志文件：{path}"));
    out.push(format!("[{t0}] info 开始：{title}"));
    out.push(format!(
        "[{t0}] cmd  diskpart /s \"%TEMP%\\palingenesis-pt.txt\""
    ));
    for line in script.lines() {
        if !line.trim().is_empty() {
            out.push(format!("    {line}"));
        }
    }
    let code = if err_text.is_empty() { 0 } else { 1 };
    out.push(format!("[{t1}] cmd  exit code {code} · {ms} ms"));
    if err_text.is_empty() {
        out.push(format!("[{t1}] info 完成：{ok_text}"));
    } else {
        out.push(format!("[{t1}] error diskpart：{err_text}"));
    }
    if let Some(note) = shrink_note {
        out.push(format!("[{t1}] info {note}"));
    }
    out.join("\n")
}

pub fn build_op_log(
    prepared: &PtPrepared,
    ok: bool,
    detail: &str,
    ms: u64,
    log_path: &str,
) -> String {
    if ok {
        build_log_text(
            &prepared.title,
            &prepared.script,
            &prepared.ok_text,
            "",
            ms,
            log_path,
            prepared.shrink_note.as_deref(),
        )
    } else {
        build_log_text(
            &prepared.title,
            &prepared.script,
            "",
            detail,
            ms,
            log_path,
            prepared.shrink_note.as_deref(),
        )
    }
}

// ---------------------------------------------------------------- 后台任务 / 横幅 / 命中

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtTask {
    Refresh,
    Op,
    ShrinkQuery,
}

#[derive(Clone, Debug)]
pub struct PtOpDone {
    pub title: String,
    pub ok: bool,
    pub ok_text: String,
    pub detail: String,
    pub log: String,
    pub hint: PtSelHint,
}

#[derive(Clone, Debug)]
pub struct PtAutoOut {
    pub gen: u32,
    pub view: PtView,
}

#[derive(Clone, Debug)]
pub enum PtOut {
    Refresh {
        gen: u32,
        view: PtView,
        ready_at: Instant,
        hint: Option<PtSelHint>,
        ok_banner: Option<String>,
    },
    Op {
        gen: u32,
        done: Box<PtOpDone>,
    },
    Shrink {
        gen: u32,
        key: PtKey,
        res: Result<u64, String>,
    },
}

#[derive(Clone, Debug)]
pub enum PtBanner {
    Busy { title: String },
    Ok { text: String },
    Fail { title: String, detail: String, log: String },
}

#[derive(Clone, Copy, Debug)]
pub struct PtHit {
    pub key: PtKey,
    pub rc: RECT,
    pub src: PtSrc,
}

pub fn data_actions(disk: &PtDisk, p: &PtPart, pe: bool) -> Vec<PtDataAction> {
    let row_locked = p.is_row_locked(disk);
    let sys_locked = p.is_system_locked(pe);
    let base_ok = !p.is_unalloc() && !row_locked;
    let can_extend = base_ok && disk.adjacent_unalloc(p.key).is_some();
    let can_shrink = base_ok && p.shrink_max_mb > 0;
    let can_modify = base_ok && !sys_locked;
    vec![
        PtDataAction {
            kind: PtActKind::Extend,
            label: "扩展卷…",
            ok: can_extend,
            reason: if can_extend { "" } else { "右侧没有相邻的未分配空间" },
            danger: false,
        },
        PtDataAction {
            kind: PtActKind::Shrink,
            label: "压缩卷…",
            ok: can_shrink,
            reason: if can_shrink { "" } else { "该卷没有可压缩的空间" },
            danger: false,
        },
        PtDataAction {
            kind: PtActKind::Letter,
            label: if p.letter.is_some() {
                "更改驱动器号和路径…"
            } else {
                "添加驱动器号…"
            },
            ok: can_modify,
            reason: if sys_locked {
                "Windows 无法更改系统或引导卷的驱动器号"
            } else {
                ""
            },
            danger: false,
        },
        PtDataAction {
            kind: PtActKind::Format,
            label: "格式化…",
            ok: can_modify,
            reason: if sys_locked {
                "Windows 无法格式化系统或引导卷"
            } else {
                ""
            },
            danger: false,
        },
        PtDataAction {
            kind: PtActKind::Delete,
            label: "删除卷…",
            ok: can_modify,
            reason: if sys_locked {
                "Windows 无法删除系统或引导卷"
            } else {
                ""
            },
            danger: true,
        },
    ]
}

fn op_allowed(view: &PtView, key: PtKey, op: PtOpKind) -> bool {
    if op == PtOpKind::Init {
        let Some(d) = view.disk(key.disk) else {
            return false;
        };
        return !d.removable
            && !d.layout_failed
            && !d.dynamic
            && d.parts.is_empty();
    }
    let Some((disk, p)) = view.find_part(key) else {
        return false;
    };
    if disk.removable || disk.layout_failed || disk.dynamic {
        return false;
    }
    match op {
        PtOpKind::Create => {
            p.is_unalloc() && create_block_reason(disk, p).is_none()
        }
        PtOpKind::Extend => {
            !p.is_unalloc()
                && !p.is_row_locked(disk)
                && disk.adjacent_unalloc(key).is_some()
        }
        PtOpKind::Shrink => {
            !p.is_unalloc()
                && !p.is_row_locked(disk)
                && p.shrink_max_mb > 0
        }
        PtOpKind::Format | PtOpKind::Letter => {
            !p.is_unalloc()
                && !p.is_row_locked(disk)
                && !p.is_system_locked(view.pe)
        }
        PtOpKind::Delete => {
            !p.is_unalloc()
                && !p.is_row_locked(disk)
                && !p.is_system_locked(view.pe)
        }
        PtOpKind::Unletter => {
            !p.is_unalloc()
                && !p.is_row_locked(disk)
                && !p.is_system_locked(view.pe)
                && p.letter.is_some()
        }
        PtOpKind::Init => false,
    }
}

fn default_draft(op: PtOpKind, target: &PtTarget, view: &PtView) -> PtDraft {
    let auto_letter = view.free_letters.first().copied();
    let mut d = PtDraft {
        label: String::new(),
        fs: FsKind::Ntfs,
        cluster: 0,
        letter: String::new(),
        auto_letter,
        quick: true,
        compress: false,
        size_text: String::new(),
        mb: 0,
        style: target.recommended_style,
    };
    match op {
        PtOpKind::Create => {
            let max = target.part_ref().map(|p| p.mb).unwrap_or(0);
            d.label = "新加卷".to_string();
            d.letter = "auto".to_string();
            d.size_text = max.to_string();
            d.mb = max;
        }
        PtOpKind::Format => {
            if let Some(p) = target.part_ref() {
                d.label = p.label.clone();
                d.fs = p.fs_kind.unwrap_or(FsKind::Ntfs);
            }
        }
        PtOpKind::Extend => {
            let max = target
                .part_ref()
                .and_then(|p| p.adjacent_unalloc)
                .map(|a| a.2)
                .unwrap_or(0);
            d.size_text = max.to_string();
            d.mb = max;
        }
        PtOpKind::Letter => {
            d.letter = view
                .free_letters
                .first()
                .map(|c| c.to_string())
                .unwrap_or_default();
        }
        PtOpKind::Init => {
            d.style = target.recommended_style;
        }
        _ => {}
    }
    d
}

impl AppState {
    pub fn pt_busy(&self) -> bool {
        self.pt_busy
    }

    #[cfg(test)]
    pub fn pt_text_focused(&self) -> bool {
        self.pt_modal.is_some() && self.pt_text_focus.is_some()
    }

    pub fn pt_needs_tick(&self) -> bool {
        self.pt_task.is_some()
            || self.pt_busy
            || self.pt_loading
            || self.pt_ok_at.is_some()
            || matches!(self.pt_banner, Some(PtBanner::Ok { .. }))
    }

    pub fn pt_banner_hovered(&self, x: i32, y: i32) -> bool {
        self.pt_banner_rect.is_some_and(|r| {
            x >= r.left && x < r.right && y >= r.top && y < r.bottom
        })
    }

    /// 更新成功横幅悬停态；离开悬停时重新开始 6 秒自动消失计时。
    pub fn pt_set_banner_hover(&mut self, hover: bool) {
        if self.pt_banner_hover == hover {
            return;
        }
        self.pt_banner_hover = hover;
        if !hover && matches!(self.pt_banner, Some(PtBanner::Ok { .. })) {
            self.pt_ok_at = Some(Instant::now() + Duration::from_millis(6000));
        }
    }

    fn pt_dd_reset_scroll_state(&mut self) {
        self.pt_modal_dd_scroll = 0;
        self.pt_dd_scroll_max = 0;
    }

    /// 模态下拉滚轮滚动（行数，正数向下）。
    pub fn pt_dd_scroll_by(&mut self, rows: i32) -> bool {
        let max = self.pt_dd_scroll_max as i32;
        if max <= 0 {
            return false;
        }
        let cur = self.pt_modal_dd_scroll as i32;
        let next = (cur + rows).clamp(0, max);
        if next == cur {
            return false;
        }
        self.pt_modal_dd_scroll = next as usize;
        true
    }

    pub fn pt_part_at(&self, x: i32, y: i32) -> Option<(PtKey, PtSrc)> {
        if self.page != PAGE_TOOLBOX
            || !self.pt_sub
            || self.pt_busy
            || self.pt_modal.is_some()
            || x < self.viewport.left
            || x >= self.viewport.right
            || y < self.viewport.top
            || y >= self.viewport.bottom
        {
            return None;
        }
        let (lx, ly) = (x - self.origin_x, y - self.origin_y);
        self.pt_hits
            .iter()
            .rev()
            .find(|h| lx >= h.rc.left && lx < h.rc.right && ly >= h.rc.top && ly < h.rc.bottom)
            .map(|h| (h.key, h.src))
    }

    fn pt_next_gen(&mut self) -> u32 {
        self.pt_gen = self.pt_gen.wrapping_add(1);
        self.pt_gen_atomic.store(self.pt_gen, Ordering::SeqCst);
        self.pt_gen
    }

    fn pt_clear_out(&self) {
        if let Ok(mut g) = self.pt_out.lock() {
            *g = None;
        }
    }

    fn pt_auto_next_gen(&mut self) -> u32 {
        self.pt_auto_gen = self.pt_auto_gen.wrapping_add(1);
        self.pt_auto_gen_atomic.store(self.pt_auto_gen, Ordering::SeqCst);
        self.pt_auto_gen
    }

    fn pt_clear_auto_out(&self) {
        if let Ok(mut g) = self.pt_auto_out.lock() {
            *g = None;
        }
    }

    pub fn pt_auto_cancel(&mut self) {
        self.pt_auto_gen = self.pt_auto_gen.wrapping_add(1);
        self.pt_auto_gen_atomic.store(self.pt_auto_gen, Ordering::SeqCst);
        self.pt_auto_pending = false;
        self.pt_auto_last = None;
        self.pt_clear_auto_out();
    }

    fn pt_auto_active(&self) -> bool {
        self.page == PAGE_TOOLBOX
            && self.pt_sub
            && !self.pt_busy
            && !self.pt_loading
            && self.pt_task.is_none()
            && self.pt_modal.is_none()
    }

    fn pt_auto_request(&mut self, force: bool) -> bool {
        if !self.pt_auto_active() || self.pt_auto_pending {
            return false;
        }
        let Some(base) = self.pt_view.clone() else {
            return false;
        };
        if !force
            && self
                .pt_auto_last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return false;
        }
        let gen = self.pt_auto_next_gen();
        self.pt_clear_auto_out();
        self.pt_auto_pending = true;
        self.pt_auto_last = Some(Instant::now());
        let out = Arc::clone(&self.pt_auto_out);
        let gen_arc = Arc::clone(&self.pt_auto_gen_atomic);
        std::thread::spawn(move || {
            let view = if base.pe {
                let snap = hw::probe();
                PtView::from_snapshot(&snap)
            } else {
                let (disks, _unidentified, _diag) = hw::probe_disks_only();
                base.refreshed_from_disks(&disks)
            };
            if gen_arc.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                if gen_arc.load(Ordering::SeqCst) == gen {
                    *g = Some(PtAutoOut { gen, view });
                }
            }
        });
        true
    }

    /// 窗口激活 / 设备变化：丢弃旧静默结果并立即发起一次刷新。
    pub fn pt_auto_refresh_now(&mut self) -> bool {
        self.pt_auto_cancel();
        self.pt_auto_request(true)
    }

    /// 静默自动刷新轮询槽位：只合并视图，不触碰加载态 / 任务 / 模态 / 横幅 / 滚动。
    fn pt_auto_poll(&mut self) -> bool {
        let out = self.pt_auto_out.lock().ok().and_then(|g| g.clone());
        let Some(out) = out else {
            return false;
        };
        if out.gen != self.pt_auto_gen {
            self.pt_clear_auto_out();
            return false;
        }
        self.pt_clear_auto_out();
        self.pt_auto_pending = false;
        if !self.pt_auto_active() {
            return false;
        }
        if self.pt_view.as_ref() == Some(&out.view) {
            return false;
        }
        let keep_none = self.pt_key.is_none();
        self.pt_view = Some(out.view);
        if !keep_none {
            if let Some(key) = self.pt_key {
                self.pt_key = self
                    .pt_view
                    .as_ref()
                    .and_then(|v| v.selectable_key(key));
            }
        }
        if let Some((key, _)) = self.pt_hover {
            if self
                .pt_view
                .as_ref()
                .and_then(|v| v.selectable_key(key))
                .is_none()
            {
                self.pt_hover = None;
            }
        }
        true
    }

    /// 定时器 21 的静默刷新节拍：先合并结果，再按 2 秒节流发起下一次探测。
    pub fn pt_auto_tick(&mut self) -> bool {
        let changed = self.pt_auto_poll();
        self.pt_auto_request(false);
        changed
    }

    fn pt_show_ok(&mut self, text: String) {
        self.pt_banner = Some(PtBanner::Ok { text });
        self.pt_ok_at = Some(Instant::now() + Duration::from_millis(6000));
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
    }

    fn pt_apply_view(&mut self, view: PtView, hint: Option<PtSelHint>) {
        self.pt_view = Some(view);
        self.pt_fix_selection(hint);
    }

    fn pt_fix_selection(&mut self, hint: Option<PtSelHint>) {
        let Some(view) = self.pt_view.as_ref() else {
            self.pt_key = None;
            return;
        };
        let mut next = hint.as_ref().and_then(|h| view.resolve_hint(h));
        if next.is_none() {
            if let Some(k) = self.pt_key {
                next = view.selectable_key(k);
            }
        }
        if next.is_none() {
            next = view.fallback_key();
        }
        self.pt_key = next;
        self.pt_hover = None;
    }

    fn pt_spawn_refresh(
        &mut self,
        delay: Duration,
        hint: Option<PtSelHint>,
        ok_banner: Option<String>,
    ) -> bool {
        if self.pt_task.is_some() {
            return false;
        }
        let gen = self.pt_next_gen();
        self.pt_clear_out();
        self.pt_task = Some(PtTask::Refresh);
        self.pt_loading = true;
        let ready_at = Instant::now() + delay;
        let out = Arc::clone(&self.pt_out);
        let gen_arc = Arc::clone(&self.pt_gen_atomic);
        std::thread::spawn(move || {
            let snap = hw::probe();
            let view = PtView::from_snapshot(&snap);
            if gen_arc.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                // 持锁复查代号，避免取消/新任务开始后旧结果覆盖单槽。
                if gen_arc.load(Ordering::SeqCst) == gen {
                    *g = Some(PtOut::Refresh {
                        gen,
                        view,
                        ready_at,
                        hint,
                        ok_banner,
                    });
                }
            }
        });
        true
    }

    pub fn pt_refresh(&mut self, manual: bool) -> bool {
        if self.pt_busy || self.pt_task.is_some() {
            return false;
        }
        self.pt_auto_cancel();
        let delay = if manual {
            Duration::from_millis(300)
        } else {
            Duration::ZERO
        };
        let banner = if manual {
            Some("已重新扫描磁盘与分区".to_string())
        } else {
            None
        };
        self.pt_spawn_refresh(delay, None, banner)
    }

    pub fn pt_enter(&mut self) -> bool {
        if self.pt_busy || self.pt_sub {
            return false;
        }
        self.pt_sub = true;
        self.pt_modal = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_focus_return = None;
        self.pt_modal_dd_scroll = 0;
        self.pt_dd_scroll_max = 0;
        self.pt_hover = None;
        self.pt_hits.clear();
        self.pt_banner = None;
        self.pt_ok_at = None;
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
        self.scroll = 0;
        self.pt_auto_cancel();
        self.pt_fix_selection(None);
        let _ = self.pt_refresh(false);
        true
    }

    pub fn pt_back(&mut self) -> bool {
        if self.pt_busy || self.pt_loading || self.pt_task.is_some() {
            return false;
        }
        if !self.pt_sub {
            return false;
        }
        self.pt_sub = false;
        self.pt_modal = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_focus_return = None;
        self.pt_modal_dd_scroll = 0;
        self.pt_dd_scroll_max = 0;
        self.pt_hover = None;
        self.pt_hits.clear();
        self.pt_banner = None;
        self.pt_ok_at = None;
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
        self.scroll = 0;
        self.pt_auto_cancel();
        true
    }

    /// 离开工具箱页：收起子页并丢弃未完成的探测（调用方保证不在 busy 中）。
    pub fn pt_reset_leave(&mut self) {
        self.pt_sub = false;
        self.pt_modal = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_focus_return = None;
        self.pt_modal_dd_scroll = 0;
        self.pt_dd_scroll_max = 0;
        self.pt_hover = None;
        self.pt_hits.clear();
        self.pt_banner = None;
        self.pt_ok_at = None;
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
        if self.pt_task == Some(PtTask::Refresh) || self.pt_task == Some(PtTask::ShrinkQuery) {
            self.pt_gen = self.pt_gen.wrapping_add(1);
            self.pt_gen_atomic.store(self.pt_gen, Ordering::SeqCst);
            self.pt_task = None;
            self.pt_loading = false;
            self.pt_clear_out();
        }
        self.pt_auto_cancel();
    }

    pub fn pt_tick(&mut self) -> bool {
        let mut changed = false;
        if matches!(self.pt_banner, Some(PtBanner::Ok { .. })) && !self.pt_banner_hover {
            if let Some(at) = self.pt_ok_at {
                if Instant::now() >= at {
                    self.pt_banner = None;
                    self.pt_ok_at = None;
                    changed = true;
                }
            }
        }
        let out = self.pt_out.lock().ok().and_then(|g| g.clone());
        let Some(out) = out else {
            return changed;
        };
        match out {
            PtOut::Refresh {
                gen,
                view,
                ready_at,
                hint,
                ok_banner,
            } if self.pt_task == Some(PtTask::Refresh) && gen == self.pt_gen => {
                if Instant::now() >= ready_at {
                    self.pt_clear_out();
                    self.pt_task = None;
                    self.pt_loading = false;
                    self.pt_auto_last = Some(Instant::now());
                    let was_busy = self.pt_busy;
                    self.pt_apply_view(view, hint);
                    if was_busy {
                        self.pt_busy = false;
                    }
                    if let Some(text) = ok_banner {
                        self.pt_show_ok(text);
                    } else if was_busy {
                        self.pt_banner = None;
                        self.pt_ok_at = None;
                    }
                    changed = true;
                }
            }
            PtOut::Op { gen, done } if self.pt_task == Some(PtTask::Op) && gen == self.pt_gen => {
                self.pt_clear_out();
                self.pt_task = None;
                if done.ok {
                    let spawned = self.pt_spawn_refresh(
                        Duration::ZERO,
                        Some(done.hint),
                        Some(done.ok_text.clone()),
                    );
                    if !spawned {
                        self.pt_busy = false;
                        self.pt_loading = false;
                        self.pt_show_ok(done.ok_text.clone());
                    }
                } else {
                    self.pt_busy = false;
                    self.pt_loading = false;
                    self.pt_banner = Some(PtBanner::Fail {
                        title: format!("操作失败：{}", done.title),
                        detail: done.detail.clone(),
                        log: done.log.clone(),
                    });
                    self.pt_ok_at = None;
                    self.pt_banner_hover = false;
                    self.pt_banner_log_open = false;
                    self.pt_banner_log_scroll = 0;
                    // 失败后同样重新枚举（可能部分生效）；保持 busy=false，
                    // Refresh 完成时不会清掉失败横幅（其只在 was_busy 时清理）。
                    let _ = self.pt_spawn_refresh(Duration::ZERO, None, None);
                }
                changed = true;
            }
            PtOut::Shrink {
                gen,
                key,
                res,
            } if self.pt_task == Some(PtTask::ShrinkQuery) && gen == self.pt_gen => {
                self.pt_clear_out();
                self.pt_task = None;
                let mut respawn: Option<PtKey> = None;
                if let Some(m) = self.pt_modal.as_mut() {
                    if m.op == PtOpKind::Shrink && m.level == 1 && m.key == key {
                        m.shrink_querying = false;
                        match res {
                            Ok(max) => {
                                m.shrink_max = max;
                                if max == 0 {
                                    m.shrink_err =
                                        Some("该卷没有可压缩的空间".to_string());
                                } else {
                                    m.shrink_err = None;
                                }
                                // 查询返回时不能覆盖用户已输入的内容；仅空输入时填入上限。
                                if m.draft.size_text.trim().is_empty() {
                                    m.draft.mb = max;
                                    if max > 0 {
                                        m.draft.size_text = max.to_string();
                                    }
                                }
                            }
                            Err(e) => {
                                m.shrink_max = 0;
                                m.shrink_err = Some(e);
                            }
                        }
                        changed = true;
                    } else if m.op == PtOpKind::Shrink
                        && m.level == 1
                        && m.shrink_querying
                        && m.key != key
                    {
                        respawn = Some(m.key);
                    }
                }
                if let Some(k) = respawn {
                    self.pt_spawn_shrink_query(k);
                }
            }
            _ => {
                // 过期 / 任务不匹配的结果：丢弃，避免占住单槽。
                self.pt_clear_out();
            }
        }
        changed
    }

    fn pt_spawn_shrink_query(&mut self, key: PtKey) {
        if self.pt_task.is_some() {
            return;
        }
        let part_number = self
            .pt_view
            .as_ref()
            .and_then(|v| v.find_part(key))
            .map(|(_, p)| p.number)
            .unwrap_or(0);
        if part_number == 0 {
            if let Some(m) = self.pt_modal.as_mut() {
                m.shrink_querying = false;
                m.shrink_err = Some("目标分区已变化，请刷新后重试".to_string());
            }
            return;
        }
        let gen = self.pt_next_gen();
        self.pt_clear_out();
        self.pt_task = Some(PtTask::ShrinkQuery);
        let out = Arc::clone(&self.pt_out);
        let gen_arc = Arc::clone(&self.pt_gen_atomic);
        let disk = key.disk;
        std::thread::spawn(move || {
            let res = corep::query_shrink_max(disk, part_number);
            if gen_arc.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                if gen_arc.load(Ordering::SeqCst) == gen {
                    *g = Some(PtOut::Shrink { gen, key, res });
                }
            }
        });
    }

    pub fn pt_open_modal(&mut self, op: PtOpKind, key: PtKey) -> bool {
        if self.pt_busy
            || self.pt_modal.is_some()
            || self.pt_loading
            || self.pt_task.is_some()
        {
            return false;
        }
        let prep = {
            let Some(view) = self.pt_view.as_ref() else {
                return false;
            };
            if !op_allowed(view, key, op) {
                return false;
            }
            let tkey = if op == PtOpKind::Init {
                PtKey::init(key.disk)
            } else {
                key
            };
            let Some(target) = capture_target(view, tkey) else {
                return false;
            };
            let draft = default_draft(op, &target, view);
            (tkey, target, draft)
        };
        let (tkey, target, draft) = prep;
        self.pt_auto_cancel();
        self.pt_focus_return = self.focus;
        self.focus = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.pt_hover = None;
        let is_shrink = op == PtOpKind::Shrink;
        self.pt_modal = Some(PtModal {
            level: 1,
            op,
            key: tkey,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: is_shrink,
            shrink_err: None,
            shrink_max: 0,
        });
        if is_shrink {
            self.pt_spawn_shrink_query(tkey);
        }
        true
    }

    pub fn pt_open_unletter(&mut self) -> bool {
        if self.pt_busy || self.pt_loading || self.pt_task.is_some() {
            return false;
        }
        let prep = {
            let Some(m) = self.pt_modal.as_ref() else {
                return false;
            };
            if m.op != PtOpKind::Letter || m.level != 1 {
                return false;
            }
            let key = m.key;
            let Some(view) = self.pt_view.as_ref() else {
                return false;
            };
            if !op_allowed(view, key, PtOpKind::Unletter) {
                return false;
            }
            let Some(target) = capture_target(view, key) else {
                return false;
            };
            let draft = default_draft(PtOpKind::Unletter, &target, view);
            (key, target, draft)
        };
        let (key, target, draft) = prep;
        self.pt_auto_cancel();
        self.focus = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.pt_hover = None;
        self.pt_modal = Some(PtModal {
            level: 1,
            op: PtOpKind::Unletter,
            key,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: false,
            shrink_err: None,
            shrink_max: 0,
        });
        true
    }

    pub fn pt_close_modal(&mut self) -> bool {
        if self.pt_busy {
            return false;
        }
        if self.pt_modal.take().is_none() {
            return false;
        }
        // 关闭压缩弹窗时若 querymax 仍在后台，取消并丢弃结果，避免单槽任务卡住后续操作。
        if self.pt_task == Some(PtTask::ShrinkQuery) {
            self.pt_gen = self.pt_gen.wrapping_add(1);
            self.pt_gen_atomic.store(self.pt_gen, Ordering::SeqCst);
            self.pt_task = None;
            self.pt_loading = false;
            self.pt_clear_out();
        }
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.focus = self.pt_focus_return.take();
        self.pt_hover = None;
        true
    }

    pub fn pt_modal_back(&mut self) -> bool {
        if self.pt_busy {
            return false;
        }
        let Some(m) = self.pt_modal.as_mut() else {
            return false;
        };
        if m.level != 2 {
            return false;
        }
        m.level = 1;
        m.scroll = 0;
        m.max_scroll = 0;
        self.focus = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.pt_hover = None;
        true
    }

    pub fn pt_confirm(&mut self) -> bool {
        if self.pt_busy {
            return false;
        }
        {
            let Some(view) = self.pt_view.as_ref() else {
                return false;
            };
            let Some(m) = self.pt_modal.as_mut() else {
                return false;
            };
            if m.level != 1 {
                return false;
            }
            if m.commit_level1(view).is_err() {
                return false;
            }
        }
        self.focus = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.pt_hover = None;
        true
    }

    pub fn pt_choice(&mut self, style: InitStyle) -> bool {
        let Some(m) = self.pt_modal.as_mut() else {
            return false;
        };
        if m.op != PtOpKind::Init || m.level != 1 {
            return false;
        }
        m.draft.style = style;
        true
    }

    pub fn pt_toggle(&mut self, check: PtCheck) -> bool {
        let Some(m) = self.pt_modal.as_mut() else {
            return false;
        };
        if m.level != 1 {
            return false;
        }
        match check {
            PtCheck::Quick => {
                if !m.has_format_fields() {
                    return false;
                }
                m.draft.quick = !m.draft.quick;
                true
            }
            PtCheck::Compress => {
                if !m.compress_enabled() {
                    m.draft.compress = false;
                    return false;
                }
                m.draft.compress = !m.draft.compress;
                true
            }
        }
    }

    pub fn pt_dd(&mut self, dd: PtDd) -> bool {
        if self.pt_busy {
            return false;
        }
        let Some(m) = self.pt_modal.as_ref() else {
            return false;
        };
        if m.level != 1 {
            return false;
        }
        if self.pt_modal_dd == Some(dd) {
            self.pt_modal_dd = None;
        } else {
            self.pt_modal_dd = Some(dd);
        }
        self.pt_dd_reset_scroll_state();
        self.pt_text_focus = None;
        true
    }

    pub fn pt_dd_close(&mut self) -> bool {
        let had = self.pt_modal_dd.take().is_some();
        self.pt_dd_reset_scroll_state();
        had
    }

    pub fn pt_dd_pick(&mut self, dd: PtDd, idx: usize) -> bool {
        if self.pt_busy {
            return false;
        }
        let ok = {
            let Some(view) = self.pt_view.as_ref() else {
                return false;
            };
            let Some(m) = self.pt_modal.as_mut() else {
                return false;
            };
            if m.level != 1 {
                return false;
            }
            match dd {
                PtDd::Letter => {
                    if m.op == PtOpKind::Create {
                        if idx == 0 {
                            m.draft.letter = "auto".to_string();
                            true
                        } else if idx == 1 {
                            m.draft.letter = "none".to_string();
                            true
                        } else if let Some(c) = view.free_letters.get(idx - 2) {
                            m.draft.letter = c.to_string();
                            true
                        } else {
                            false
                        }
                    } else if m.op == PtOpKind::Letter {
                        if let Some(c) = view.free_letters.get(idx) {
                            m.draft.letter = c.to_string();
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                PtDd::Fs => {
                    if !m.has_format_fields() {
                        false
                    } else if let Some(fs) = PT_FS_LIST.get(idx).copied() {
                        m.draft.fs = fs;
                        if fs != FsKind::Ntfs {
                            m.draft.compress = false;
                        }
                        true
                    } else {
                        false
                    }
                }
                PtDd::Cluster => {
                    if !m.has_format_fields() {
                        false
                    } else if idx < PT_CLUSTERS.len() {
                        m.draft.cluster = idx;
                        true
                    } else {
                        false
                    }
                }
            }
        };
        if ok {
            self.pt_modal_dd = None;
            self.pt_dd_reset_scroll_state();
        }
        ok
    }

    pub fn pt_focus(&mut self, field: PtTextField) -> bool {
        if self.pt_busy {
            return false;
        }
        let valid = self.pt_modal.as_ref().is_some_and(|m| {
            m.level == 1
                && match field {
                    PtTextField::Size => {
                        m.has_size_field()
                            && !(m.op == PtOpKind::Shrink && m.shrink_querying)
                    }
                    PtTextField::Label => m.has_format_fields(),
                }
        });
        if !valid {
            return false;
        }
        self.pt_text_focus = Some(field);
        self.pt_modal_dd = None;
        true
    }

    /// 让文本输入焦点跟随 Tab 焦点（模态内键盘导航）。
    pub fn pt_sync_text_focus(&mut self) {
        let field = self
            .focus
            .and_then(|id| self.elems.get(id))
            .and_then(|e| match e.kind {
                ElemKind::Act(Action::PtFocus(f)) => Some(f),
                _ => None,
            });
        match field {
            Some(f) => {
                if !self.pt_focus(f) {
                    self.pt_text_focus = None;
                }
            }
            None => self.pt_text_focus = None,
        }
    }

    pub fn pt_handle_char(&mut self, ch: char) -> bool {
        let focus = self.pt_text_focus;
        let Some(focus) = focus else {
            return false;
        };
        let Some(m) = self.pt_modal.as_mut() else {
            return false;
        };
        if m.level != 1 {
            return false;
        }
        match focus {
            PtTextField::Size if m.has_size_field() => {
                if m.op == PtOpKind::Shrink && m.shrink_querying {
                    return false;
                }
                if ch == '\u{8}' {
                    return m.draft.size_text.pop().is_some();
                }
                if ch.is_ascii_digit() && m.draft.size_text.chars().count() < 10 {
                    m.draft.size_text.push(ch);
                    return true;
                }
                false
            }
            PtTextField::Label if m.has_format_fields() => {
                if ch == '\u{8}' {
                    return m.draft.label.pop().is_some();
                }
                if ch >= ' ' && ch != '\u{7f}' && m.draft.label.chars().count() < 32 {
                    m.draft.label.push(ch);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    pub fn pt_banner_close(&mut self) -> bool {
        if self.pt_busy {
            return false;
        }
        if self.pt_banner.is_none() {
            return false;
        }
        self.pt_banner = None;
        self.pt_ok_at = None;
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
        true
    }

    pub fn pt_banner_log(&mut self) -> bool {
        if let Some(PtBanner::Fail { .. }) = &self.pt_banner {
            self.pt_banner_log_open = !self.pt_banner_log_open;
            self.pt_banner_log_scroll = 0;
            true
        } else {
            false
        }
    }

    pub fn pt_select(&mut self, key: PtKey) -> bool {
        if self.pt_busy || self.pt_loading || self.pt_modal.is_some() {
            return false;
        }
        let Some(view) = self.pt_view.as_ref() else {
            return false;
        };
        if view.selectable_key(key).is_none() {
            return false;
        }
        self.pt_hover = None;
        // 再次点击同一行或色段取消选中（即取消固定）；点击其他项切换固定对象。
        if self.pt_key == Some(key) {
            self.pt_key = None;
            return true;
        }
        self.pt_key = Some(key);
        true
    }

    pub fn pt_run(&mut self) -> bool {
        if self.pt_busy || self.pt_task.is_some() {
            return false;
        }
        let prep = {
            let Some(m) = self.pt_modal.as_ref() else {
                return false;
            };
            if m.level != 2 {
                return false;
            }
            let Some(view) = self.pt_view.as_ref() else {
                return false;
            };
            if !op_allowed(view, m.key, m.op) || !m.primary_enabled(view) {
                return false;
            }
            match build_op(m.op, m.key, &m.target, &m.draft, m.shrink_max) {
                Ok(p) => (m.key, p),
                Err(_) => return false,
            }
        };
        let (key, prepared) = prep;
        self.pt_modal = None;
        self.pt_modal_dd = None;
        self.pt_text_focus = None;
        self.pt_dd_reset_scroll_state();
        self.focus = self.pt_focus_return.take();
        self.pt_hover = None;
        self.pt_banner = Some(PtBanner::Busy {
            title: prepared.title.clone(),
        });
        self.pt_ok_at = None;
        self.pt_banner_hover = false;
        self.pt_banner_log_open = false;
        self.pt_banner_log_scroll = 0;
        self.pt_busy = true;
        self.pt_auto_cancel();
        let gen = self.pt_next_gen();
        self.pt_clear_out();
        self.pt_task = Some(PtTask::Op);
        let out = Arc::clone(&self.pt_out);
        let gen_arc = Arc::clone(&self.pt_gen_atomic);
        std::thread::spawn(move || {
            let (disks, _u, _d) = hw::probe_disks_only();
            let verify = corep::verify_target(
                &disks,
                key.disk,
                prepared.verify_part,
                prepared.verify_offset,
                prepared.verify_size,
            );
            let (ok, detail, log) = match verify {
                Err(e) => {
                    let log = build_op_log(&prepared, false, &e, 0, "");
                    (false, e, log)
                }
                Ok(()) => {
                    let exec = corep::run_script(&prepared.script);
                    if exec.ok {
                        let log =
                            build_op_log(&prepared, true, "", exec.ms, &exec.log_path);
                        (true, String::new(), log)
                    } else {
                        let d = if !exec.detail.trim().is_empty() {
                            exec.detail.clone()
                        } else {
                            let d = corep::first_error_line(&exec.output);
                            if d.trim().is_empty() {
                                "diskpart 执行失败".to_string()
                            } else {
                                d
                            }
                        };
                        let log = build_op_log(&prepared, false, &d, exec.ms, &exec.log_path);
                        (false, d, log)
                    }
                }
            };
            let done = PtOpDone {
                title: prepared.title.clone(),
                ok,
                ok_text: prepared.ok_text.clone(),
                detail,
                log,
                hint: prepared.hint,
            };
            if gen_arc.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                if gen_arc.load(Ordering::SeqCst) == gen {
                    *g = Some(PtOut::Op {
                        gen,
                        done: Box::new(done),
                    });
                }
            }
        });
        true
    }
}

pub fn create_letter_options(view: &PtView, draft: &PtDraft) -> Vec<(String, String)> {
    let auto = draft
        .auto_letter
        .map(|c| format!("{c}:"))
        .unwrap_or_else(|| "无可用盘符".to_string());
    let mut v = vec![
        ("auto".to_string(), format!("自动分配（{auto}）")),
        ("none".to_string(), "不分配驱动器号或路径".to_string()),
    ];
    for c in &view.free_letters {
        v.push((c.to_string(), format!("{c}:")));
    }
    v
}

pub fn letter_options(view: &PtView) -> Vec<(String, String)> {
    view.free_letters
        .iter()
        .map(|c| (c.to_string(), format!("{c}:")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    fn pi(
        number: u32,
        offset_mb: u64,
        size_mb: u64,
        kind: PartKind,
        primary: bool,
        letter: Option<char>,
    ) -> PartInfo {
        PartInfo {
            number,
            offset: offset_mb * MB,
            size: size_mb * MB,
            kind,
            primary,
            letter,
            ..Default::default()
        }
    }

    fn dk(index: u32, style: PartStyle, size_mb: u64, parts: Vec<PartInfo>) -> DiskInfo {
        DiskInfo {
            index,
            model: Some(format!("Disk {index}")),
            size: size_mb * MB,
            style,
            parts,
            ..Default::default()
        }
    }

    fn data_part(
        number: u32,
        offset_mb: u64,
        size_mb: u64,
        letter: Option<char>,
        free_mb: u64,
    ) -> PartInfo {
        let mut p = pi(number, offset_mb, size_mb, PartKind::Data, true, letter);
        p.fs = Some("NTFS".into());
        p.label = Some("资料".into());
        p.free = Some(free_mb * MB);
        p.bitlocker = Some(false);
        p
    }

    fn view_of(disks: &[DiskInfo], pe: bool) -> PtView {
        PtView::from_disks_for_test(disks, pe, None, None, InitStyle::Gpt)
    }

    fn state_with(view: PtView) -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_TOOLBOX;
        s.pt_sub = true;
        s.pt_view = Some(view);
        s.pt_fix_selection(None);
        s
    }

    fn find(view: &PtView, disk: u32, part: u32) -> PtKey {
        let d = view.disk(disk).unwrap();
        d.parts
            .iter()
            .find(|p| p.number == part)
            .map(|p| p.key)
            .unwrap()
    }

    // ---------------- 派生视图 / 真实未分配空间 ----------------

    #[test]
    fn derive_real_holes_head_gap_tail_and_zero_skipped() {
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(2, 400, 200, Some('D'), 100),
                data_part(1, 100, 200, Some('C'), 50),
            ],
        );
        let v = view_of(&[d], false);
        let d = v.disk(0).unwrap();
        let kinds: Vec<PtKind> = d.parts.iter().map(|p| p.kind).collect();
        assert_eq!(
            kinds,
            vec![
                PtKind::Unalloc,
                PtKind::Data,
                PtKind::Unalloc,
                PtKind::Data,
                PtKind::Unalloc
            ]
        );
        // 首 hole [0,100) 和间隙 [300,400)，分区按 offset 排序
        assert_eq!(d.parts[0].offset, 0);
        assert_eq!(d.parts[0].mb, 100);
        assert_eq!(d.parts[1].number, 1);
        assert_eq!(d.parts[2].offset, 300 * MB);
        assert_eq!(d.parts[2].mb, 100);
        assert_eq!(d.parts[3].number, 2);
        // 尾 hole [600,1000)
        assert_eq!(d.parts[4].offset, 600 * MB);
        assert_eq!(d.parts[4].mb, 400);
        assert_eq!(d.part_count, 2);
        assert_eq!(d.primary_count, 2);

        // 起始/末尾正好贴边时不生成 0 长度 hole
        let tight = dk(
            1,
            PartStyle::Gpt,
            300,
            vec![pi(1, 0, 100, PartKind::Data, true, Some('E')), pi(2, 100, 200, PartKind::Data, true, None)],
        );
        let vt = view_of(&[tight], false);
        let dt = vt.disk(1).unwrap();
        assert!(dt.parts.iter().all(|p| p.mb > 0));
        assert_eq!(dt.parts.len(), 2);
    }

    #[test]
    fn derive_alignment_slack_is_not_unallocated() {
        // 复刻真实 GPT 盘：分区起始 2 MiB 对齐，GPT 备份表/尾部对齐余量 < 2 MiB，
        // 这些都不是可在磁盘管理里新建卷的未分配空间。
        let size = 1_000_204_886_016u64;
        let d0 = DiskInfo {
            index: 0,
            model: Some("Disk 0".into()),
            size,
            style: PartStyle::Gpt,
            parts: vec![PartInfo {
                number: 1,
                offset: 2_097_152,
                size: 1_000_200_994_816,
                kind: PartKind::Data,
                primary: true,
                letter: Some('D'),
                ..Default::default()
            }],
            ..Default::default()
        };
        let d1 = DiskInfo {
            index: 1,
            model: Some("Disk 1".into()),
            size,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    number: 1,
                    offset: 2_097_152,
                    size: 314_572_800,
                    kind: PartKind::System,
                    primary: true,
                    ..Default::default()
                },
                PartInfo {
                    number: 2,
                    offset: 316_669_952,
                    size: 16_777_216,
                    kind: PartKind::Msr,
                    primary: true,
                    ..Default::default()
                },
                PartInfo {
                    number: 3,
                    offset: 333_447_168,
                    size: 322_124_644_352,
                    kind: PartKind::Data,
                    primary: true,
                    letter: Some('C'),
                    ..Default::default()
                },
                PartInfo {
                    number: 4,
                    offset: 322_458_091_520,
                    size: 677_746_777_600,
                    kind: PartKind::Data,
                    primary: true,
                    letter: Some('E'),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let v = view_of(&[d0, d1], false);
        for idx in [0u32, 1u32] {
            let d = v.disk(idx).unwrap();
            assert!(
                d.parts.iter().all(|p| !p.is_unalloc()),
                "盘 {idx} 不应出现对齐/保留区未分配行"
            );
        }
        assert_eq!(v.disk(0).unwrap().parts.len(), 1);
        assert_eq!(v.disk(1).unwrap().parts.len(), 4);

        // 真正的 4 MB 间隙仍然保留（对齐推断为 2 MiB，4 MiB > 2 MiB）。
        let d2 = DiskInfo {
            index: 2,
            model: Some("Disk 2".into()),
            size: 200 * MB,
            style: PartStyle::Gpt,
            parts: vec![
                data_part(1, 2, 10, Some('F'), 1),
                data_part(2, 16, 10, Some('G'), 1),
            ],
            ..Default::default()
        };
        let v2 = view_of(&[d2], true);
        let gaps: Vec<(u64, u64)> = v2
            .disk(2)
            .unwrap()
            .parts
            .iter()
            .filter(|p| p.is_unalloc())
            .map(|p| (p.offset, p.mb))
            .collect();
        assert_eq!(gaps, vec![(12 * MB, 4), (26 * MB, 174)]);
    }

    #[test]
    fn derive_tail_reserve_is_not_unallocated() {
        // 复刻截图里的 VMware 60 GB GPT 数据盘：MSR 1..17 MiB，D: 17..61438 MiB，
        // 盘尾 2 MiB 是 Windows 的末尾保留区（对齐余量 + GPT 备份表 + 动态盘预留），
        // 磁盘管理不把它当未分配空间。分区偏移 gcd = 1 MiB，不能因此只按 1 MiB 扣减。
        let d = dk(
            1,
            PartStyle::Gpt,
            61440,
            vec![
                pi(1, 1, 16, PartKind::Msr, true, None),
                data_part(2, 17, 61421, Some('D'), 49000),
            ],
        );
        let v = view_of(&[d], false);
        let disk = v.disk(1).unwrap();
        assert!(
            disk.parts.iter().all(|p| !p.is_unalloc()),
            "2 MiB 尾部保留区不应生成未分配行"
        );
        assert_eq!(disk.parts.len(), 2);
        assert_eq!(v.unalloc_total_mb(), 0);

        // 2 MiB 对齐时尾部结构性保留可达 3 MiB（对齐余量 + 1 MiB 预留），同样不应出现。
        let aligned = dk(
            2,
            PartStyle::Gpt,
            61443,
            vec![
                pi(1, 2, 16, PartKind::Msr, true, None),
                data_part(2, 18, 61422, Some('E'), 49000),
            ],
        );
        let va = view_of(&[aligned], false);
        assert!(va
            .disk(2)
            .unwrap()
            .parts
            .iter()
            .all(|p| !p.is_unalloc()));

        // 超过保留区的尾部空隙仍是真实未分配空间。
        let real = dk(
            3,
            PartStyle::Gpt,
            61442,
            vec![
                pi(1, 1, 16, PartKind::Msr, true, None),
                data_part(2, 17, 61421, Some('F'), 49000),
            ],
        );
        let vr = view_of(&[real], false);
        let dr = vr.disk(3).unwrap();
        let un = dr.parts.last().unwrap();
        assert!(un.is_unalloc());
        assert_eq!(un.offset, 61438 * MB);
        assert_eq!(un.mb, 4);
    }

    #[test]
    fn derive_empty_raw_is_uninit_but_empty_gpt_has_unalloc() {
        let raw = dk(0, PartStyle::Raw, 500, vec![]);
        let v = view_of(&[raw], false);
        let d = v.disk(0).unwrap();
        assert!(d.is_empty_uninit());
        assert!(d.parts.is_empty());
        assert_eq!(d.part_count, 0);

        let unk = dk(1, PartStyle::Unknown, 500, vec![]);
        let vu = view_of(&[unk], false);
        assert!(vu.disk(1).unwrap().is_empty_uninit());

        let gpt = dk(2, PartStyle::Gpt, 500, vec![]);
        let vg = view_of(&[gpt], false);
        let dg = vg.disk(2).unwrap();
        assert!(!dg.is_empty_uninit());
        assert_eq!(dg.parts.len(), 1);
        assert!(dg.parts[0].is_unalloc());
        assert_eq!(dg.parts[0].mb, 500);
        assert_eq!(dg.part_count, 0);

        let mbr = dk(3, PartStyle::Mbr, 500, vec![]);
        let vm = view_of(&[mbr], false);
        assert!(!vm.disk(3).unwrap().is_empty_uninit());
        assert_eq!(vm.disk(3).unwrap().parts.len(), 1);
    }

    #[test]
    fn derive_removable_layout_failed_dynamic_have_no_holes_and_lock() {
        let rem = {
            let mut d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 100, 200, Some('F'), 10)]);
            d.removable = true;
            d
        };
        let v = view_of(&[rem], false);
        let d = v.disk(0).unwrap();
        assert_eq!(d.parts.len(), 1);
        assert_eq!(d.parts[0].mb, 200);
        assert!(d.parts[0].is_row_locked(d));
        assert!(!d.is_empty_uninit());

        let mut lf = dk(1, PartStyle::Gpt, 1000, vec![data_part(1, 100, 200, Some('G'), 10)]);
        lf.layout_failed = true;
        let vlf = view_of(&[lf], false);
        let dlf = vlf.disk(1).unwrap();
        assert!(dlf.layout_failed);
        assert!(dlf.parts.is_empty());
        assert!(!dlf.is_empty_uninit());
        assert_eq!(vlf.fallback_key(), None);

        let mut dyn_d = dk(2, PartStyle::Gpt, 1000, vec![]);
        dyn_d.dynamic = true;
        let vd = view_of(&[dyn_d], false);
        assert!(vd.disk(2).unwrap().dynamic);
        assert!(vd.disk(2).unwrap().parts.is_empty());
        assert!(!vd.disk(2).unwrap().is_empty_uninit());
    }

    #[test]
    fn derive_kinds_bitlocker_extended_logical_and_current() {
        let mut bl = data_part(1, 0, 100, Some('C'), 50);
        bl.bitlocker = Some(true);
        bl.locked = true;
        bl.free = None;
        let mut sys = pi(2, 100, 200, PartKind::System, true, Some('D'));
        sys.fs = Some("ntfs".into());
        sys.free = Some(10 * MB);
        let esp = pi(3, 300, 100, PartKind::Esp, true, None);
        let msr = pi(4, 400, 16, PartKind::Msr, true, None);
        let rec = pi(5, 416, 84, PartKind::Recovery, true, None);
        let d = dk(0, PartStyle::Gpt, 500, vec![bl, sys, esp, msr, rec]);
        let ext = pi(1, 0, 500, PartKind::Other, true, None);
        let log = pi(2, 0, 200, PartKind::Data, false, Some('E'));
        let md = dk(1, PartStyle::Mbr, 1000, vec![ext, log]);
        let v = PtView::from_disks_for_test(
            &[d, md],
            false,
            Some(0),
            None,
            InitStyle::Gpt,
        );
        let d = v.disk(0).unwrap();
        assert!(d.current);
        let by_num = |n: u32| d.parts.iter().find(|p| p.number == n).unwrap();
        assert_eq!(by_num(1).kind, PtKind::Bitlocker);
        assert!(by_num(1).locked);
        assert_eq!(by_num(1).fs, "NTFS");
        assert_eq!(by_num(1).fs_kind, Some(FsKind::Ntfs));
        // 当前系统分区锁桌面不锁 PE
        assert_eq!(by_num(2).kind, PtKind::System);
        assert_eq!(by_num(2).fs, "NTFS");
        assert!(by_num(2).is_system_locked(false));
        assert!(!by_num(2).is_system_locked(true));
        assert!(by_num(2).is_low());
        assert_eq!(by_num(3).kind, PtKind::Esp);
        assert_eq!(by_num(4).kind, PtKind::Msr);
        assert_eq!(by_num(5).kind, PtKind::Recovery);

        let dm = v.disk(1).unwrap();
        assert_eq!(dm.parts[0].kind, PtKind::Extended);
        assert_eq!(dm.parts[1].kind, PtKind::Logical);

        // MBR：逻辑分区（primary=false 或 number>=5）优先于其它种类
        let mut mbr_log = pi(5, 0, 100, PartKind::Data, false, Some('F'));
        mbr_log.bitlocker = Some(true);
        let md = dk(2, PartStyle::Mbr, 300, vec![mbr_log]);
        let vm = view_of(&[md], false);
        let mp = &vm.disk(2).unwrap().parts[0];
        assert_eq!(mp.kind, PtKind::Logical);
        assert_eq!(mp.part_style_text(vm.disk(2).unwrap()), "MBR 逻辑分区");
    }

    #[test]
    fn visible_segs_threshold_and_largest_hole_key() {
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 0, 100, Some('C'), 50),
                // 间隙 50MB (< cap/100 = 10? 50 > 10) 与尾 50MB
                data_part(2, 150, 800, Some('D'), 50),
            ],
        );
        let v = view_of(&[d], false);
        let d = v.disk(0).unwrap();
        // holes: 100..150 (50), 950..1000 (50)：选最大（相同取先出现）
        let segs = d.visible_segs();
        assert_eq!(segs.len(), 3);
        let un = segs.iter().find(|s| s.kind == PtKind::Unalloc).unwrap();
        assert_eq!(un.mb, 100);
        assert_eq!(un.key, d.parts[1].key);
        assert_eq!(un.name, "未分配");

        // 未分配总和 <= cap/100 时不显示
        let small = dk(
            1,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 995, Some('E'), 50)],
        );
        let vs = view_of(&[small], false);
        let ds = vs.disk(1).unwrap();
        assert_eq!(ds.parts.last().unwrap().mb, 5);
        assert!(ds.visible_segs().iter().all(|s| s.kind != PtKind::Unalloc));
    }

    #[test]
    fn seg_widths_fills_and_respects_minimum() {
        assert!(seg_widths(&[], 100).is_empty());
        let segs = vec![
            PtSeg { key: PtKey::unalloc(0, 0), mb: 100, kind: PtKind::Data, name: "a".into() },
            PtSeg { key: PtKey::unalloc(0, 0), mb: 300, kind: PtKind::Data, name: "b".into() },
        ];
        let w = seg_widths(&segs, 102);
        assert_eq!(w, vec![25, 75]);
        let tiny = vec![
            PtSeg { key: PtKey::unalloc(0, 0), mb: 1, kind: PtKind::Data, name: "a".into() },
            PtSeg { key: PtKey::unalloc(0, 0), mb: 9999, kind: PtKind::Data, name: "b".into() },
        ];
        let w = seg_widths(&tiny, 30);
        assert_eq!(w.len(), 2);
        assert!(w[0] >= 5 && w[1] >= 5);
        assert!(w[0] + w[1] <= 30 - 2);
    }

    #[test]
    fn fmt_size_and_round_mb() {
        assert_eq!(fmt_size(0), "0 MB");
        assert_eq!(fmt_size(1023), "1023 MB");
        assert_eq!(fmt_size(1024), "1 GB");
        assert_eq!(fmt_size(1536), "2 GB");
        assert_eq!(round_mb(1536 * 1024 + 512 * 1024), 2);
        assert_eq!(parse_mb(" 128 "), Some(128));
        assert_eq!(parse_mb(""), None);
        assert_eq!(parse_mb("-1"), None);
        assert_eq!(parse_mb("12a"), None);
    }

    // ---------------- 锁定 / 动作矩阵 / 目标与提示 ----------------

    #[test]
    fn lock_matrix_includes_disk_level_before_unalloc() {
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 300, Some('C'), 50)],
        );
        let v = view_of(&[d], false);
        let disk = v.disk(0).unwrap();
        let un = disk.parts.iter().find(|p| p.is_unalloc()).unwrap();
        assert!(!un.is_row_locked(disk));
        let data = &disk.parts[0];
        assert!(!data.is_row_locked(disk));
        // Other（未知类型）fail-closed
        let mut other = pi(2, 300, 100, PartKind::Other, true, Some('E'));
        other.letter = None;
        let od = dk(1, PartStyle::Gpt, 500, vec![other]);
        let vo = view_of(&[od], false);
        let disk_o = vo.disk(1).unwrap();
        let op = disk_o.parts.iter().find(|p| p.number == 2).unwrap();
        assert_eq!(op.kind, PtKind::Other);
        assert!(op.is_row_locked(disk_o));
        // 可移动盘上的未分配行同样锁定（盘级优先）
        let mut rd = dk(2, PartStyle::Gpt, 500, vec![]);
        rd.removable = true;
        let vr = view_of(&[rd], false);
        let dr = vr.disk(2).unwrap();
        let fake_un = make_unalloc(2, 0, 100 * MB);
        assert!(fake_un.is_row_locked(dr));
    }

    #[test]
    fn mbr_four_primary_limit_blocks_create() {
        let parts: Vec<PartInfo> = (0..4)
            .map(|i| {
                pi(
                    i + 1,
                    i as u64 * 100,
                    100,
                    PartKind::Data,
                    true,
                    Some((b'E' + i as u8) as char),
                )
            })
            .collect();
        let d = dk(0, PartStyle::Mbr, 1000, parts);
        let v = view_of(&[d], false);
        let disk = v.disk(0).unwrap();
        assert_eq!(disk.primary_count, 4);
        let un = disk.parts.iter().find(|p| p.is_unalloc()).unwrap();
        assert_eq!(create_block_reason(disk, un), Some("MBR 主分区已达 4 个上限"));
        assert_eq!(un.status_text(disk), "不可新建");
        assert_eq!(un.status_cls(disk), PtStatus::Warn);
        assert_eq!(un.detail_chips(disk), vec![("不可新建", 2)]);
        assert!(!op_allowed(&v, un.key, PtOpKind::Create));
        let target = capture_target(&v, un.key).unwrap();
        assert_eq!(
            target.create_block.as_deref(),
            Some("MBR 主分区已达 4 个上限")
        );
        // GPT 无 4 主分区上限
        let gd = dk(
            1,
            PartStyle::Gpt,
            1000,
            (0..4)
                .map(|i| pi(i + 1, i as u64 * 100, 100, PartKind::Data, true, None))
                .collect(),
        );
        let vg = view_of(&[gd], false);
        let gdisk = vg.disk(1).unwrap();
        let gun = gdisk.parts.iter().find(|p| p.is_unalloc()).unwrap();
        assert_eq!(create_block_reason(gdisk, gun), None);
        assert!(op_allowed(&vg, gun.key, PtOpKind::Create));
    }

    #[test]
    fn op_allowed_matrix_and_system_lock() {
        let mut sys = pi(1, 0, 200, PartKind::System, true, Some('C'));
        sys.fs = Some("NTFS".into());
        sys.free = Some(50 * MB);
        let data = data_part(2, 300, 200, Some('D'), 100);
        let no_letter = {
            let mut p = data_part(3, 600, 200, None, 100);
            p.label = Some("无盘符".into());
            p
        };
        let d = dk(0, PartStyle::Gpt, 1000, vec![sys, data, no_letter]);
        let v = view_of(std::slice::from_ref(&d), false);
        let sys_k = find(&v, 0, 1);
        let data_k = find(&v, 0, 2);
        let nl_k = find(&v, 0, 3);
        let un_k = v.disk(0).unwrap().parts.iter().find(|p| p.is_unalloc()).unwrap().key;

        // 桌面：当前系统分区禁止格式化/删除/改盘符，但可扩展/压缩
        assert!(!op_allowed(&v, sys_k, PtOpKind::Format));
        assert!(!op_allowed(&v, sys_k, PtOpKind::Delete));
        assert!(!op_allowed(&v, sys_k, PtOpKind::Letter));
        assert!(!op_allowed(&v, sys_k, PtOpKind::Unletter));
        assert!(op_allowed(&v, sys_k, PtOpKind::Extend));
        assert!(op_allowed(&v, sys_k, PtOpKind::Shrink));
        // PE 解除系统分区锁
        let vp = view_of(&[d], true);
        assert!(op_allowed(&vp, sys_k, PtOpKind::Format));
        assert!(op_allowed(&vp, sys_k, PtOpKind::Delete));
        assert!(op_allowed(&vp, sys_k, PtOpKind::Letter));

        assert!(op_allowed(&v, data_k, PtOpKind::Format));
        assert!(op_allowed(&v, data_k, PtOpKind::Delete));
        assert!(op_allowed(&v, data_k, PtOpKind::Letter));
        assert!(op_allowed(&v, data_k, PtOpKind::Unletter));
        // 无盘符：可分配盘符，不能删除盘符
        assert!(op_allowed(&v, nl_k, PtOpKind::Letter));
        assert!(!op_allowed(&v, nl_k, PtOpKind::Unletter));
        // 未分配空间：只能新建
        assert!(op_allowed(&v, un_k, PtOpKind::Create));
        assert!(!op_allowed(&v, un_k, PtOpKind::Format));
        assert!(!op_allowed(&v, un_k, PtOpKind::Delete));
        // 可移动盘整盘只读
        let mut rem = dk(1, PartStyle::Gpt, 500, vec![data_part(1, 0, 100, Some('G'), 50)]);
        rem.removable = true;
        let vr = view_of(&[rem], false);
        let rk = find(&vr, 1, 1);
        for op in [
            PtOpKind::Format,
            PtOpKind::Delete,
            PtOpKind::Extend,
            PtOpKind::Shrink,
            PtOpKind::Letter,
            PtOpKind::Unletter,
        ] {
            assert!(!op_allowed(&vr, rk, op), "{op:?}");
        }
    }

    #[test]
    fn target_name_and_part_name_basic_fallbacks() {
        let rec = pi(1, 0, 100, PartKind::Recovery, true, None);
        let data = {
            let mut p = pi(2, 100, 100, PartKind::Data, true, None);
            p.label = None;
            p
        };
        let other = pi(3, 200, 100, PartKind::Other, true, None);
        let d = dk(0, PartStyle::Gpt, 1000, vec![rec, data, other]);
        let v = view_of(&[d], false);
        let rk = find(&v, 0, 1);
        let t = capture_target(&v, rk).unwrap();
        assert_eq!(t.target_name(), "恢复");
        assert_eq!(t.part_name_basic(), "卷");
        assert_eq!(t.part_ref().unwrap().kind, PtKind::Recovery);
        let dk2 = find(&v, 0, 2);
        let t2 = capture_target(&v, dk2).unwrap();
        assert_eq!(t2.target_name(), "数据");
        let ok = find(&v, 0, 3);
        let t3 = capture_target(&v, ok).unwrap();
        assert_eq!(t3.target_name(), "卷");

        // 有盘符/卷标
        let d2 = dk(1, PartStyle::Gpt, 1000, vec![data_part(1, 0, 300, Some('d'), 50)]);
        let v2 = view_of(&[d2], false);
        let k = find(&v2, 1, 1);
        let t4 = capture_target(&v2, k).unwrap();
        assert_eq!(t4.target_name(), "D:（资料）");
        assert_eq!(t4.part_name_basic(), "D:");
        assert_eq!(op_title(PtOpKind::Format, &t4), "格式化 D:");
        assert_eq!(op_title(PtOpKind::Shrink, &t4), "压缩卷 D:");
    }

    #[test]
    fn selection_hint_resolution_and_fallback() {
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 100, 200, Some('C'), 50),
                data_part(2, 500, 200, Some('D'), 50),
            ],
        );
        let v = view_of(&[d], false);
        let disk = v.disk(0).unwrap();
        let k1 = disk.parts[1].key;
        let un = disk.parts[0].key;
        assert_eq!(v.fallback_key(), Some(disk.parts[0].key));
        assert_eq!(v.resolve_hint(&PtSelHint::None), None);
        assert_eq!(v.resolve_hint(&PtSelHint::Key(k1)), Some(k1));
        assert_eq!(
            v.resolve_hint(&PtSelHint::Offset { disk: 0, offset: 100 * MB }),
            Some(k1)
        );
        assert_eq!(
            v.resolve_hint(&PtSelHint::Offset { disk: 0, offset: 0 }),
            None
        );
        assert_eq!(
            v.resolve_hint(&PtSelHint::Unalloc { disk: 0, offset: 50 * MB }),
            Some(un)
        );
        let tail_un = disk.parts.last().unwrap().key;
        assert_eq!(tail_un.offset, 700 * MB);
        assert_eq!(
            v.resolve_hint(&PtSelHint::Unalloc { disk: 0, offset: 900 * MB }),
            Some(tail_un)
        );
        assert_eq!(
            v.resolve_hint(&PtSelHint::Unalloc { disk: 0, offset: 150 * MB }),
            None
        );
        // 不存在的分区/磁盘
        assert_eq!(
            v.resolve_hint(&PtSelHint::Key(PtKey { disk: 9, part: 1, offset: 0 })),
            None
        );
        // 选中保持：key 仍存在时保留，否则回落
        let mut s = state_with(v.clone());
        assert_eq!(s.pt_key, Some(un));
        assert!(s.pt_select(k1));
        assert_eq!(s.pt_key, Some(k1));
        s.pt_fix_selection(Some(PtSelHint::Unalloc { disk: 0, offset: 150 * MB }));
        assert_eq!(s.pt_key, Some(k1), "无效 hint 应保留原选择");
        // 再次点击同一项取消固定（取消选中），第三次点击重新固定。
        assert!(s.pt_select(k1));
        assert_eq!(s.pt_key, None);
        assert!(s.pt_select(k1));
        assert_eq!(s.pt_key, Some(k1));
    }

    #[test]
    fn detail_texts_and_style() {
        let mut p = pi(1, 0, 300, PartKind::System, true, Some('C'));
        p.label = Some("系统盘".into());
        p.fs = Some("NTFS".into());
        p.free = Some(10 * MB);
        p.bitlocker = Some(false);
        let d = dk(0, PartStyle::Gpt, 1000, vec![p]);
        let v = view_of(&[d], false);
        let disk = v.disk(0).unwrap();
        let part = &disk.parts[0];
        assert_eq!(part.row_name(), "C:");
        assert_eq!(part.status_text(disk), "当前系统");
        assert_eq!(part.status_cls(disk), PtStatus::System);
        assert_eq!(part.detail_title(), "C: · 系统盘");
        assert_eq!(part.detail_sub(disk), "磁盘 0 · GPT · 第 1 分区");
        assert_eq!(part.detail_chips(disk), vec![("系统分区", 0), ("当前系统", 4)]);
        assert_eq!(part.part_style_text(disk), "GPT 主分区");
        let kvs = part.detail_kvs(disk);
        assert!(kvs.contains(&("BitLocker", "未加密".to_string())));
        assert!(kvs.contains(&("文件系统", "NTFS".to_string())));

        let esp = pi(2, 300, 100, PartKind::Esp, true, None);
        let d2 = dk(1, PartStyle::Gpt, 500, vec![esp]);
        let v2 = view_of(&[d2], false);
        let dp = v2.disk(1).unwrap();
        let ep = dp.parts.iter().find(|p| p.number == 2).unwrap();
        assert_eq!(ep.row_name(), "ESP");
        assert_eq!(ep.status_text(dp), "引导分区");
        assert_eq!(ep.status_cls(dp), PtStatus::Dim);
        assert_eq!(ep.detail_title(), "ESP");
        assert_eq!(ep.lock_info().title, "无法操作 · ESP 引导分区");

        // 已创建好的普通数据卷补「正常」状态，详情 KV 同步而非显示 —。
        let d3 = dk(
            2,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 400, Some('D'), 40960)],
        );
        let v3 = view_of(&[d3], false);
        let dp3 = v3.disk(2).unwrap();
        let data = dp3.parts.iter().find(|p| p.letter == Some('D')).unwrap();
        assert_eq!(data.status_text(dp3), "正常");
        assert_eq!(data.status_cls(dp3), PtStatus::Dim);
        assert!(data
            .detail_kvs(dp3)
            .contains(&("状态", "正常".to_string())));
    }

    #[test]
    fn overview_kvs_summarize_system_disk_and_unallocated() {
        let mut sys = pi(1, 0, 200, PartKind::System, true, Some('C'));
        sys.current = true;
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![sys, data_part(2, 300, 200, Some('D'), 100)],
        );
        let v = view_of(&[d], false);
        assert_eq!(v.disk_count(), 1);
        assert_eq!(v.part_count(), 2);
        assert_eq!(v.overview_system_text(), "磁盘 0 · C:");
        // [200,300) 空隙 100 MB + [500,1000) 尾部 500 MB
        assert_eq!(v.unalloc_total_mb(), 600);
        assert_eq!(
            v.overview_kvs(),
            vec![
                ("系统盘", "磁盘 0 · C:".to_string()),
                ("未分配空间", "600 MB".to_string()),
            ]
        );

        // 没有当前系统盘、也没有未分配空间时，概览显示占位值。
        let bare = view_of(
            &[dk(
                1,
                PartStyle::Gpt,
                100,
                vec![data_part(1, 0, 100, Some('D'), 50)],
            )],
            false,
        );
        assert_eq!(bare.overview_system_text(), "—");
        assert_eq!(bare.unalloc_total_mb(), 0);
        assert_eq!(
            bare.overview_kvs(),
            vec![
                ("系统盘", "—".to_string()),
                ("未分配空间", "0 B".to_string()),
            ]
        );
    }

    // ---------------- 草稿 / 校验 / 二级确认 ----------------

    fn open_create_state(size_mb: u64) -> (AppState, PtKey) {
        let d = dk(0, PartStyle::Gpt, size_mb, vec![]);
        let v = view_of(&[d], false);
        let key = v.disk(0).unwrap().parts[0].key;
        let mut s = state_with(v);
        assert!(s.pt_open_modal(PtOpKind::Create, key));
        (s, key)
    }

    #[test]
    fn create_defaults_and_size_validation_order() {
        let (mut s, _) = open_create_state(30000);
        {
            let m = s.pt_modal.as_ref().unwrap();
            assert_eq!(m.level, 1);
            assert_eq!(m.op, PtOpKind::Create);
            assert_eq!(m.draft.label, "新加卷");
            assert_eq!(m.draft.fs, FsKind::Ntfs);
            assert_eq!(m.draft.letter, "auto");
            assert!(m.draft.quick);
            assert!(!m.draft.compress);
            assert_eq!(m.draft.size_text, "30000");
            assert_eq!(m.draft.mb, 30000);
            assert!(m.draft.auto_letter.is_some());
            assert_eq!(m.size_hint(), ("= 29 GB · 最大 30000 MB".into(), false));
        }
        // 输入非法文本
        s.pt_modal.as_mut().unwrap().draft.size_text = "abc".into();
        assert!(s.pt_modal.as_ref().unwrap().size_hint().1);
        // 0 / 空
        s.pt_modal.as_mut().unwrap().draft.size_text = "0".into();
        assert_eq!(
            s.pt_modal.as_ref().unwrap().size_hint(),
            ("最小 1 MB".into(), true)
        );
        // 超过可用空间
        s.pt_modal.as_mut().unwrap().draft.size_text = "30001".into();
        assert_eq!(
            s.pt_modal.as_ref().unwrap().size_hint(),
            ("不能超过最大可用空间 30000 MB".into(), true)
        );
        // FAT32 上限优先于「超过可用空间」：30000 max，40000 两者都超
        assert!(s.pt_dd_pick(PtDd::Fs, 2));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.fs, FsKind::Fat32);
        s.pt_modal.as_mut().unwrap().draft.size_text = "40000".into();
        assert_eq!(
            s.pt_modal.as_ref().unwrap().size_hint(),
            ("FAT32 最大支持 32 GB（32768 MB）".into(), true)
        );
        // 超 FAT32 上限时同步拒绝一级确认
        assert!(!s.pt_modal.as_ref().unwrap().primary_enabled(s.pt_view.as_ref().unwrap()));
        assert!(!s.pt_confirm());
        assert_eq!(s.pt_modal.as_ref().unwrap().level, 1);
        // 未超 max 且未超 FAT32 时可继续
        s.pt_modal.as_mut().unwrap().draft.size_text = "28000".into();
        assert!(!s.pt_modal.as_ref().unwrap().size_hint().1);
        assert!(s.pt_confirm());
        assert_eq!(s.pt_modal.as_ref().unwrap().level, 2);
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.mb, 28000);
    }

    #[test]
    fn create_label_and_letter_validation() {
        let (mut s, _) = open_create_state(1000);
        let view = s.pt_view.clone().unwrap();
        // 卷标：引号/控制字符拒绝，首尾空白 trim，32 字符上限
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.draft.label = "a\"b".into();
            assert!(!m.primary_enabled(&view));
            assert!(m.commit_level1(&view).is_err());
            m.draft.label = "  ok  ".into();
            assert!(m.primary_enabled(&view));
            m.draft.label = "x".repeat(33);
            assert!(m.label_validation().is_err());
            m.draft.label = "x".repeat(32);
            assert!(m.label_validation().is_ok());
        }
        // 固定盘符必须在 free_letters 中
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.draft.letter = "Q".into();
            assert!(m.primary_enabled(&view) == view.free_letters.contains(&'Q'));
            m.draft.letter = "1".into();
            assert!(m.draft.create_letter_mode().is_err());
            assert!(!m.primary_enabled(&view));
        }
        // 下拉：auto / none / 盘符
        assert!(s.pt_dd_pick(PtDd::Letter, 1));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.letter, "none");
        assert!(s.pt_dd_pick(PtDd::Letter, 0));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.letter, "auto");
        assert!(s.pt_dd_pick(PtDd::Letter, 2));
        assert_eq!(
            s.pt_modal.as_ref().unwrap().draft.letter,
            view.free_letters[0].to_string()
        );
        assert!(!s.pt_dd_pick(PtDd::Letter, 999));
    }

    #[test]
    fn create_auto_letter_without_free_letters_omits_assign() {
        let mut v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![])], false);
        v.free_letters.clear();
        let key = v.disk(0).unwrap().parts[0].key;
        let mut s = state_with(v);
        assert!(s.pt_open_modal(PtOpKind::Create, key));
        let m = s.pt_modal.as_ref().unwrap();
        assert_eq!(m.draft.letter, "auto");
        assert_eq!(m.draft.auto_letter, None);
        assert_eq!(m.draft.create_letter_mode(), Ok(corep::LetterMode::None));
        let prep = build_op(PtOpKind::Create, key, &m.target, &m.draft, 0).unwrap();
        assert!(!prep.script.contains("assign"), "script={}", prep.script);
        assert!(!prep.ok_text.contains(" D:"));
        assert!(prep.ok_text.contains("已在磁盘 0 创建简单卷"));

        // 有可用盘符时 auto => assign 且成功文案带盘符
        let v2 = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![])], false);
        let k2 = v2.disk(0).unwrap().parts[0].key;
        let mut s2 = state_with(v2);
        assert!(s2.pt_open_modal(PtOpKind::Create, k2));
        let m2 = s2.pt_modal.as_ref().unwrap();
        let auto = m2.draft.auto_letter.unwrap();
        assert_eq!(m2.draft.create_letter_mode(), Ok(corep::LetterMode::Auto));
        let prep = build_op(PtOpKind::Create, k2, &m2.target, &m2.draft, 0).unwrap();
        assert!(prep.script.contains("assign\r\n"));
        assert!(prep.ok_text.contains(&format!(" {auto}:")));
    }

    #[test]
    fn build_op_scripts_and_ok_texts_for_all_ops() {
        // Create：固定盘符 + 卷标
        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![])], false);
        let key = v.disk(0).unwrap().parts[0].key;
        let target = capture_target(&v, key).unwrap();
        let mut draft = default_draft(PtOpKind::Create, &target, &v);
        draft.label = "新卷".into();
        draft.letter = "D".into();
        draft.size_text = "500".into();
        draft.mb = 500;
        draft.quick = true;
        let prep = build_op(PtOpKind::Create, key, &target, &draft, 0).unwrap();
        assert_eq!(prep.title, "新建简单卷");
        assert!(prep.script.contains("create partition primary size=500\r\n"));
        assert!(prep.script.contains("format fs=ntfs quick label=\"新卷\""));
        assert!(prep.script.contains("assign letter=D\r\n"));
        assert_eq!(prep.ok_text, "已在磁盘 0 创建简单卷 D:（500 MB，NTFS）");
        assert_eq!(prep.verify_part, None);
        assert_eq!(prep.verify_offset, 0);
        assert_eq!(prep.hint, PtSelHint::Offset { disk: 0, offset: 0 });

        // 带数据分区 + 相邻未分配的盘
        let mut data = data_part(1, 100, 400, Some('E'), 100);
        data.label = Some("资料".into());
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data,
                data_part(2, 800, 100, Some('F'), 50),
            ],
        );
        let v = view_of(&[d], false);
        let disk = v.disk(0).unwrap();
        let pk = disk.parts[1].key;
        let pt = capture_target(&v, pk).unwrap();
        assert_eq!(pt.part_ref().unwrap().adjacent_unalloc.map(|a| a.2), Some(300));
        let mut fd = default_draft(PtOpKind::Format, &pt, &v);
        assert_eq!(fd.label, "资料");
        fd.label = "资料2".into();
        let prep = build_op(PtOpKind::Format, pk, &pt, &fd, 0).unwrap();
        assert_eq!(prep.title, "格式化 E:");
        assert!(prep.script.contains("select partition 1\r\n"));
        assert!(prep.script.contains("label=\"资料2\""));
        assert!(!prep.script.contains("assign"));
        assert_eq!(prep.ok_text, "已格式化 E: 为 NTFS，卷标已更新");
        assert_eq!(prep.verify_part, Some(1));

        let prep = build_op(PtOpKind::Delete, pk, &pt, &fd, 0).unwrap();
        assert_eq!(prep.title, "删除卷 E:");
        assert!(prep.script.contains("delete partition override"));
        assert_eq!(prep.ok_text, "已删除卷 E:，400 MB 空间已变为未分配");
        assert_eq!(prep.hint, PtSelHint::Unalloc { disk: 0, offset: 100 * MB });

        // Extend
        let mut ed = default_draft(PtOpKind::Extend, &pt, &v);
        assert_eq!(ed.size_text, "300");
        ed.mb = 100;
        let prep = build_op(PtOpKind::Extend, pk, &pt, &ed, 0).unwrap();
        assert_eq!(prep.title, "扩展卷 E:");
        assert!(prep.script.contains("extend size=100\r\n"));
        assert_eq!(prep.ok_text, "已扩展 E: 100 MB，当前容量 500 MB");

        // Shrink
        let mut sd = default_draft(PtOpKind::Shrink, &pt, &v);
        sd.mb = 100;
        let prep = build_op(PtOpKind::Shrink, pk, &pt, &sd, 250).unwrap();
        assert_eq!(prep.title, "压缩卷 E:");
        assert!(prep.script.contains("shrink desired=100\r\n"));
        assert!(prep.shrink_note.as_deref().unwrap().contains("250 MB"));
        assert_eq!(
            prep.ok_text,
            "已压缩 E: 100 MB，当前容量 300 MB，新增 100 MB 未分配空间"
        );

        // Letter：无盘符卷分配
        let mut nl = data_part(3, 700, 100, None, 50);
        nl.label = Some("无盘".into());
        let d2 = dk(1, PartStyle::Gpt, 1000, vec![nl]);
        let v2 = view_of(&[d2], false);
        let nk = find(&v2, 1, 3);
        let nt = capture_target(&v2, nk).unwrap();
        let mut ld = default_draft(PtOpKind::Letter, &nt, &v2);
        assert_eq!(ld.letter, v2.free_letters[0].to_string());
        ld.letter = "G".into();
        let prep = build_op(PtOpKind::Letter, nk, &nt, &ld, 0).unwrap();
        assert_eq!(prep.title, "添加驱动器号");
        assert!(prep.script.contains("assign letter=G\r\n"));
        assert_eq!(prep.ok_text, "已为 无盘 分配驱动器号 G:");
        // 更改已有盘符
        let et = capture_target(&v, pk).unwrap();
        let mut ld2 = default_draft(PtOpKind::Letter, &et, &v);
        ld2.letter = "G".into();
        let prep = build_op(PtOpKind::Letter, pk, &et, &ld2, 0).unwrap();
        assert_eq!(prep.title, "更改 E: 的驱动器号");
        assert_eq!(prep.ok_text, "已将 E: 更改为 G:");
        // Unletter
        let ud = default_draft(PtOpKind::Unletter, &et, &v);
        let prep = build_op(PtOpKind::Unletter, pk, &et, &ud, 0).unwrap();
        assert_eq!(prep.title, "删除驱动器号 E:");
        assert!(prep.script.contains("remove letter=E\r\n"));
        assert_eq!(prep.ok_text, "已删除驱动器号 E:（资料）");

        // Init：空 RAW 盘
        let raw = dk(2, PartStyle::Raw, 500, vec![]);
        let vr = view_of(&[raw], false);
        let ik = PtKey::init(2);
        let it = capture_target(&vr, ik).unwrap();
        assert!(it.part.is_none());
        let mut id = default_draft(PtOpKind::Init, &it, &vr);
        id.style = InitStyle::Mbr;
        let prep = build_op(PtOpKind::Init, ik, &it, &id, 0).unwrap();
        assert_eq!(prep.title, "初始化磁盘 2");
        assert!(prep.script.contains("select disk 2\r\nclean\r\nconvert mbr\r\n"));
        assert_eq!(prep.ok_text, "已初始化 磁盘 2（MBR），500 MB 空间变为未分配");
    }

    #[test]
    fn format_fat32_limit_and_compress_toggle() {
        let mut big = data_part(1, 0, 40000, Some('D'), 100);
        big.label = Some("大卷".into());
        big.fs = Some("exFAT".into());
        let v = view_of(&[dk(0, PartStyle::Gpt, 40000, vec![big])], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        assert!(s.pt_open_modal(PtOpKind::Format, k));
        let m = s.pt_modal.as_ref().unwrap();
        assert_eq!(m.draft.fs, FsKind::Exfat);
        assert_eq!(m.draft.label, "大卷");
        assert!(!m.format_fs_hint().1);
        // exFAT 下压缩不可用
        assert!(!m.compress_enabled());
        assert!(!s.pt_toggle(PtCheck::Compress));
        // 切到 FAT32 且卷 > 32GB：拒绝确认
        assert!(s.pt_dd_pick(PtDd::Fs, 2));
        assert!(s.pt_modal.as_ref().unwrap().format_fs_hint().1);
        assert!(!s.pt_modal.as_ref().unwrap().primary_enabled(s.pt_view.as_ref().unwrap()));
        assert!(!s.pt_confirm());
        // 切回 NTFS 可压缩，取消快速格式化时提示完整格式化
        assert!(s.pt_dd_pick(PtDd::Fs, 0));
        assert!(s.pt_modal.as_ref().unwrap().compress_enabled());
        assert!(s.pt_toggle(PtCheck::Compress));
        assert!(s.pt_modal.as_ref().unwrap().draft.compress);
        assert!(s.pt_toggle(PtCheck::Quick));
        assert!(!s.pt_modal.as_ref().unwrap().draft.quick);
        assert!(s.pt_modal.as_ref().unwrap().compress_hint().1);
        // 切换文件系统会清掉 compress
        assert!(s.pt_dd_pick(PtDd::Fs, 1));
        assert!(!s.pt_modal.as_ref().unwrap().draft.compress);
    }

    // ---------------- 模态状态机 / 取消 / 防重入 ----------------

    #[test]
    fn modal_back_unletter_and_choice() {
        let mut d = data_part(1, 0, 400, Some('E'), 100);
        d.label = Some("资料".into());
        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![d])], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);

        // 更改盘符 -> 打开删除盘符弹窗
        assert!(s.pt_open_modal(PtOpKind::Letter, k));
        assert_eq!(s.pt_modal.as_ref().unwrap().op, PtOpKind::Letter);
        assert!(s.pt_open_unletter());
        assert_eq!(s.pt_modal.as_ref().unwrap().op, PtOpKind::Unletter);
        assert!(s.pt_confirm());
        assert_eq!(s.pt_modal.as_ref().unwrap().level, 2);
        assert!(s.pt_modal_back());
        assert_eq!(s.pt_modal.as_ref().unwrap().level, 1);
        assert!(!s.pt_modal_back());
        assert!(s.pt_close_modal());
        assert!(s.pt_modal.is_none());

        // Init 弹窗：GPT/MBR 选择，默认推荐样式
        let raw = dk(1, PartStyle::Raw, 500, vec![]);
        let vr = view_of(&[raw], false);
        let ik = PtKey::init(1);
        let mut s = state_with(vr);
        assert!(s.pt_open_modal(PtOpKind::Init, ik));
        {
            let m = s.pt_modal.as_ref().unwrap();
            assert_eq!(m.op, PtOpKind::Init);
            assert!(m.target.part.is_none());
            assert_eq!(m.draft.style, InitStyle::Gpt);
            assert!(m.primary_enabled(s.pt_view.as_ref().unwrap()));
        }
        assert!(s.pt_choice(InitStyle::Mbr));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.style, InitStyle::Mbr);
        assert!(s.pt_confirm());
        assert_eq!(s.pt_modal.as_ref().unwrap().level, 2);
        // 二级确认下 choice/toggle/dd/focus 均不可改草稿
        assert!(!s.pt_choice(InitStyle::Gpt));
        assert!(!s.pt_toggle(PtCheck::Quick));
        assert!(!s.pt_dd(PtDd::Letter));
        assert!(!s.pt_focus(PtTextField::Size));
        assert!(s.pt_modal_back());
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.style, InitStyle::Mbr);
    }

    #[test]
    fn dd_focus_and_char_input() {
        let (mut s, _) = open_create_state(1000);
        assert!(s.pt_focus(PtTextField::Size));
        assert!(s.pt_text_focused());
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.draft.size_text.clear();
        }
        assert!(s.pt_handle_char('1'));
        assert!(s.pt_handle_char('2'));
        assert!(s.pt_handle_char('3'));
        assert!(!s.pt_handle_char('a'));
        assert!(!s.pt_handle_char('-'));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.size_text, "123");
        assert!(s.pt_handle_char('\u{8}'));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.size_text, "12");
        // 10 位上限
        for _ in 0..20 {
            let _ = s.pt_handle_char('9');
        }
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.size_text.chars().count(), 10);
        // 卷标：中文、空白、控制字符拒绝、32 字上限
        assert!(s.pt_focus(PtTextField::Label));
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.draft.label.clear();
        }
        assert!(s.pt_handle_char('卷'));
        assert!(s.pt_handle_char(' '));
        assert!(s.pt_handle_char('A'));
        assert!(!s.pt_handle_char('\u{1}'));
        assert!(!s.pt_handle_char('\u{7f}'));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.label, "卷 A");
        assert!(s.pt_handle_char('\u{8}'));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.label, "卷 ");
        // 未聚焦字段时输入被忽略
        assert!(s.pt_focus(PtTextField::Label));
        s.pt_text_focus = None;
        assert!(!s.pt_handle_char('x'));
        // 下拉开合
        assert!(s.pt_dd(PtDd::Fs));
        assert_eq!(s.pt_modal_dd, Some(PtDd::Fs));
        assert!(s.pt_focus(PtTextField::Label));
        assert_eq!(s.pt_modal_dd, None);
        assert!(s.pt_dd(PtDd::Fs));
        assert!(s.pt_dd_close());
        assert_eq!(s.pt_modal_dd, None);
        assert!(!s.pt_dd_close());
        // 字段能力限制：Unletter 无输入框
        let d = data_part(1, 0, 400, Some('E'), 100);
        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![d])], false);
        let k = find(&v, 0, 1);
        let mut s2 = state_with(v);
        assert!(s2.pt_open_modal(PtOpKind::Unletter, k));
        assert!(!s2.pt_focus(PtTextField::Size));
        assert!(!s2.pt_focus(PtTextField::Label));
        assert!(!s2.pt_dd_pick(PtDd::Fs, 0));
    }

    #[test]
    fn close_modal_cancels_pending_shrink_query() {
        let d = data_part(1, 0, 400, Some('E'), 100);
        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![d])], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        let target = capture_target(s.pt_view.as_ref().unwrap(), k).unwrap();
        let draft = default_draft(PtOpKind::Shrink, &target, s.pt_view.as_ref().unwrap());
        s.pt_modal = Some(PtModal {
            level: 1,
            op: PtOpKind::Shrink,
            key: k,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: true,
            shrink_err: None,
            shrink_max: 0,
        });
        s.pt_task = Some(PtTask::ShrinkQuery);
        s.pt_loading = true;
        s.pt_gen = 7;
        s.pt_gen_atomic.store(7, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Shrink {
            gen: 7,
            key: k,
            res: Ok(100),
        });
        assert!(s.pt_close_modal());
        assert!(s.pt_modal.is_none());
        assert_eq!(s.pt_task, None);
        assert!(!s.pt_loading);
        assert_eq!(s.pt_gen, 8);
        assert!(s.pt_out.lock().unwrap().is_none());
        // 取消后可立即再开其它弹窗
        assert!(s.pt_open_modal(PtOpKind::Format, k));
    }

    #[test]
    fn busy_blocks_actions_and_navigation() {
        let d = data_part(1, 0, 400, Some('E'), 100);
        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![d])], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        assert!(s.pt_open_modal(PtOpKind::Format, k));
        s.pt_busy = true;
        s.pt_banner = Some(PtBanner::Busy { title: "格式化 E:".into() });
        // 切页被拦截且不触发离开清理
        s.page = PAGE_TOOLBOX;
        assert!(!s.navigate_page(PAGE_HARDWARE));
        assert_eq!(s.page, PAGE_TOOLBOX);
        assert!(s.pt_sub);
        // 全部操作被拦截
        assert!(!s.pt_close_modal());
        assert!(s.pt_modal.is_some());
        assert!(!s.pt_modal_back());
        assert!(!s.pt_confirm());
        assert!(!s.pt_dd(PtDd::Fs));
        assert!(!s.pt_dd_pick(PtDd::Fs, 0));
        assert!(!s.pt_focus(PtTextField::Label));
        assert!(!s.pt_banner_close());
        assert!(!s.pt_select(k));
        assert!(!s.pt_refresh(true));
        assert!(!s.pt_back());
        assert!(!s.pt_enter());
        assert!(!s.pt_open_modal(PtOpKind::Delete, k));
        assert!(!s.pt_open_unletter());
        assert!(!s.pt_run());
        // 运行中不响应命中测试
        s.viewport = RECT { left: 0, top: 0, right: 800, bottom: 600 };
        s.origin_x = 0;
        s.origin_y = 0;
        s.pt_modal = None;
        s.pt_hits = vec![PtHit {
            key: k,
            rc: RECT { left: 10, top: 10, right: 50, bottom: 30 },
            src: PtSrc::Row,
        }];
        assert!(s.pt_part_at(20, 20).is_none());
        s.pt_busy = false;
        assert_eq!(s.pt_part_at(20, 20), Some((k, PtSrc::Row)));
        assert!(s.pt_part_at(5, 5).is_none());
        let target = capture_target(s.pt_view.as_ref().unwrap(), k).unwrap();
        let draft = default_draft(PtOpKind::Format, &target, s.pt_view.as_ref().unwrap());
        s.pt_modal = Some(PtModal {
            level: 1,
            op: PtOpKind::Format,
            key: k,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: false,
            shrink_err: None,
            shrink_max: 0,
        });
        assert!(s.pt_part_at(20, 20).is_none());
    }

    #[test]
    fn reset_leave_discards_refresh_probe() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let mut s = state_with(v);
        s.pt_task = Some(PtTask::Refresh);
        s.pt_loading = true;
        s.pt_gen = 3;
        s.pt_gen_atomic.store(3, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Refresh {
            gen: 3,
            view: s.pt_view.clone().unwrap(),
            ready_at: Instant::now(),
            hint: None,
            ok_banner: Some("x".into()),
        });
        s.pt_reset_leave();
        assert!(!s.pt_sub);
        assert_eq!(s.pt_task, None);
        assert!(!s.pt_loading);
        assert_eq!(s.pt_gen, 4);
        assert!(s.pt_out.lock().unwrap().is_none());
        // 过期 gen 的 Refresh 结果被丢弃，不覆盖任务
        s.pt_sub = true;
        s.pt_task = Some(PtTask::Refresh);
        s.pt_loading = true;
        s.pt_gen = 10;
        s.pt_gen_atomic.store(10, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Refresh {
            gen: 9,
            view: s.pt_view.clone().unwrap(),
            ready_at: Instant::now(),
            hint: None,
            ok_banner: None,
        });
        assert!(!s.pt_tick());
        assert!(s.pt_out.lock().unwrap().is_none());
        assert_eq!(s.pt_task, Some(PtTask::Refresh));
        assert!(s.pt_loading);
    }

    #[test]
    fn log_text_and_option_helpers() {
        let log = build_log_text(
            "格式化 E:",
            "select disk 0\r\nselect partition 1\r\n",
            "已格式化 E: 为 NTFS",
            "",
            1200,
            "",
            Some("shrink querymax 输出：支持的最大收缩量为 100 MB"),
        );
        assert!(log.contains("日志文件：—"));
        assert!(log.contains("info 开始：格式化 E:"));
        assert!(log.contains("    select disk 0"));
        assert!(log.contains("cmd  exit code 0 · 1200 ms"));
        assert!(log.contains("info 完成：已格式化 E: 为 NTFS"));
        assert!(log.contains("shrink querymax 输出"));

        let err = build_log_text("删除卷 E:", "select disk 0\r\n", "", "拒绝访问。", 50, "C:\\x.log", None);
        assert!(err.contains("日志文件：C:\\x.log"));
        assert!(err.contains("cmd  exit code 1 · 50 ms"));
        assert!(err.contains("error diskpart：拒绝访问。"));

        let v = view_of(&[dk(0, PartStyle::Gpt, 1000, vec![])], false);
        let opts = create_letter_options(&v, &PtDraft {
            label: String::new(),
            fs: FsKind::Ntfs,
            cluster: 0,
            letter: "auto".into(),
            auto_letter: Some('D'),
            quick: true,
            compress: false,
            size_text: String::new(),
            mb: 0,
            style: InitStyle::Gpt,
        });
        assert_eq!(opts[0], ("auto".into(), "自动分配（D:）".into()));
        assert_eq!(opts[1], ("none".into(), "不分配驱动器号或路径".into()));
        assert_eq!(opts.len(), 2 + v.free_letters.len());
        let lo = letter_options(&v);
        assert_eq!(lo.len(), v.free_letters.len());
        assert_eq!(lo[0].1, format!("{}:", v.free_letters[0]));
    }

    // ---------------- 后台结果轮询 / 横幅 ----------------

    #[test]
    fn tick_refresh_applies_view_and_clears_busy() {
        let old = view_of(&[dk(0, PartStyle::Gpt, 500, vec![])], false);
        let mut new_disk = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 300, Some('E'), 100)]);
        new_disk.model = Some("New".into());
        let new_view = view_of(&[new_disk], false);
        let new_key = find(&new_view, 0, 1);
        let mut s = state_with(old);
        s.pt_task = Some(PtTask::Refresh);
        s.pt_loading = true;
        s.pt_busy = true;
        s.pt_banner = Some(PtBanner::Busy { title: "格式化 E:".into() });
        s.pt_gen = 2;
        s.pt_gen_atomic.store(2, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Refresh {
            gen: 2,
            view: new_view.clone(),
            ready_at: Instant::now() + Duration::from_secs(60),
            hint: Some(PtSelHint::Key(new_key)),
            ok_banner: Some("已重新扫描磁盘与分区".into()),
        });
        assert!(!s.pt_tick(), "未到 ready_at 不应用");
        assert_eq!(s.pt_task, Some(PtTask::Refresh));
        assert!(s.pt_loading);
        // 立即到期
        *s.pt_out.lock().unwrap() = Some(PtOut::Refresh {
            gen: 2,
            view: new_view.clone(),
            ready_at: Instant::now(),
            hint: Some(PtSelHint::Key(new_key)),
            ok_banner: Some("已重新扫描磁盘与分区".into()),
        });
        assert!(s.pt_tick());
        assert_eq!(s.pt_task, None);
        assert!(!s.pt_loading);
        assert!(!s.pt_busy);
        assert_eq!(s.pt_key, Some(new_key));
        assert!(matches!(s.pt_banner, Some(PtBanner::Ok { ref text }) if text == "已重新扫描磁盘与分区"));
        assert!(s.pt_ok_at.is_some());
        assert!(s.pt_out.lock().unwrap().is_none());
    }

    #[test]
    fn tick_op_failure_shows_fail_banner_and_refreshes() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let mut s = state_with(v);
        s.pt_busy = true;
        s.pt_banner = Some(PtBanner::Busy { title: "格式化 E:".into() });
        s.pt_task = Some(PtTask::Op);
        s.pt_gen = 4;
        s.pt_gen_atomic.store(4, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Op {
            gen: 4,
            done: Box::new(PtOpDone {
                title: "格式化 E:".into(),
                ok: false,
                ok_text: String::new(),
                detail: "拒绝访问。".into(),
                log: "日志内容".into(),
                hint: PtSelHint::Key(PtKey { disk: 0, part: 1, offset: 0 }),
            }),
        });
        assert!(s.pt_tick());
        assert!(!s.pt_busy);
        assert_eq!(s.pt_task, Some(PtTask::Refresh), "失败后必须重新枚举");
        assert!(s.pt_loading);
        match &s.pt_banner {
            Some(PtBanner::Fail { title, detail, log }) => {
                assert_eq!(title, "操作失败：格式化 E:");
                assert_eq!(detail, "拒绝访问。");
                assert_eq!(log, "日志内容");
            }
            other => panic!("expected Fail banner, got {other:?}"),
        }
        // 失败横幅不会自动消失，日志开关可用
        assert!(s.pt_banner_log());
        assert!(s.pt_banner_log_open);
        assert!(s.pt_banner_log());
        assert!(!s.pt_banner_log_open);

        // 刷新完成时不清掉失败横幅
        let gen = s.pt_gen;
        *s.pt_out.lock().unwrap() = Some(PtOut::Refresh {
            gen,
            view: s.pt_view.clone().unwrap(),
            ready_at: Instant::now(),
            hint: None,
            ok_banner: None,
        });
        assert!(s.pt_tick());
        assert_eq!(s.pt_task, None);
        assert!(!s.pt_loading);
        assert!(matches!(s.pt_banner, Some(PtBanner::Fail { .. })));
        // 失败横幅不触发 tick
        assert!(!s.pt_needs_tick());
    }

    #[test]
    fn tick_stale_out_is_discarded() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let mut s = state_with(v.clone());
        s.pt_busy = true;
        s.pt_task = Some(PtTask::Op);
        s.pt_gen = 10;
        s.pt_gen_atomic.store(10, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Op {
            gen: 9,
            done: Box::new(PtOpDone {
                title: "删除卷 E:".into(),
                ok: true,
                ok_text: "x".into(),
                detail: String::new(),
                log: String::new(),
                hint: PtSelHint::None,
            }),
        });
        assert!(!s.pt_tick());
        assert!(s.pt_out.lock().unwrap().is_none());
        assert_eq!(s.pt_task, Some(PtTask::Op));
        assert!(s.pt_busy);
        assert!(s.pt_needs_tick());
    }

    #[test]
    fn tick_shrink_query_results() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let k = find(&v, 0, 1);
        let target = capture_target(&v, k).unwrap();
        let draft = default_draft(PtOpKind::Shrink, &target, &v);
        let mut s = state_with(v);
        s.pt_modal = Some(PtModal {
            level: 1,
            op: PtOpKind::Shrink,
            key: k,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: true,
            shrink_err: None,
            shrink_max: 0,
        });
        assert_eq!(
            s.pt_modal.as_ref().unwrap().size_hint(),
            ("正在查询可压缩空间…".into(), false)
        );
        s.pt_task = Some(PtTask::ShrinkQuery);
        s.pt_gen = 3;
        s.pt_gen_atomic.store(3, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Shrink {
            gen: 3,
            key: k,
            res: Ok(123),
        });
        assert!(s.pt_tick());
        assert_eq!(s.pt_task, None);
        let m = s.pt_modal.as_ref().unwrap();
        assert!(!m.shrink_querying);
        assert_eq!(m.shrink_max, 123);
        assert_eq!(m.draft.mb, 123);
        assert_eq!(m.draft.size_text, "123");
        assert!(m.shrink_err.is_none());
        assert!(m.primary_enabled(s.pt_view.as_ref().unwrap()));
        assert_eq!(
            m.size_hint(),
            ("压缩后的总计大小 277 MB（277 MB）".into(), false)
        );

        // 0 可压缩
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.shrink_querying = true;
            m.shrink_err = None;
        }
        s.pt_task = Some(PtTask::ShrinkQuery);
        *s.pt_out.lock().unwrap() = Some(PtOut::Shrink {
            gen: 3,
            key: k,
            res: Ok(0),
        });
        assert!(s.pt_tick());
        let m = s.pt_modal.as_ref().unwrap();
        assert_eq!(m.shrink_max, 0);
        assert_eq!(m.shrink_err.as_deref(), Some("该卷没有可压缩的空间"));
        assert!(!m.primary_enabled(s.pt_view.as_ref().unwrap()));

        // 查询失败
        {
            let m = s.pt_modal.as_mut().unwrap();
            m.shrink_querying = true;
        }
        s.pt_task = Some(PtTask::ShrinkQuery);
        *s.pt_out.lock().unwrap() = Some(PtOut::Shrink {
            gen: 3,
            key: k,
            res: Err("diskpart 失败".into()),
        });
        assert!(s.pt_tick());
        let m = s.pt_modal.as_ref().unwrap();
        assert_eq!(m.shrink_err.as_deref(), Some("diskpart 失败"));
        assert_eq!(
            m.size_hint(),
            ("diskpart 失败".into(), true)
        );
    }

    #[test]
    fn banner_timer_hover_and_close() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let mut s = state_with(v);
        s.pt_banner = Some(PtBanner::Ok { text: "完成".into() });
        s.pt_ok_at = Some(Instant::now() + Duration::from_secs(60));
        assert!(s.pt_needs_tick());
        assert!(!s.pt_tick(), "未到时不消失");
        s.pt_banner_hover = true;
        s.pt_ok_at = Some(Instant::now() - Duration::from_secs(1));
        assert!(!s.pt_tick(), "hover 时暂停自动消失");
        s.pt_banner_hover = false;
        assert!(s.pt_tick());
        assert!(s.pt_banner.is_none());
        assert!(s.pt_ok_at.is_none());
        assert!(!s.pt_needs_tick());
        // 关闭横幅
        s.pt_banner = Some(PtBanner::Ok { text: "完成".into() });
        s.pt_ok_at = Some(Instant::now() + Duration::from_secs(60));
        assert!(s.pt_banner_close());
        assert!(s.pt_banner.is_none());
        assert!(!s.pt_banner_close());
        // 悬停命中矩形
        s.pt_banner_rect = Some(RECT { left: 10, top: 20, right: 110, bottom: 60 });
        assert!(s.pt_banner_hovered(10, 20));
        assert!(s.pt_banner_hovered(109, 59));
        assert!(!s.pt_banner_hovered(110, 20));
        assert!(!s.pt_banner_hovered(10, 60));
    }

    #[test]
    fn fail_closed_unalloc_extend_shrink_and_build_op_locks() {
        // 未分配空间不允许扩展 / 压缩（即使构造脚本也必须拒绝）。
        let d = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 100, 400, Some('E'), 100),
                data_part(2, 800, 100, Some('F'), 50),
            ],
        );
        let v = view_of(&[d], false);
        let un_k = v
            .disk(0)
            .unwrap()
            .parts
            .iter()
            .find(|p| p.is_unalloc())
            .unwrap()
            .key;
        assert!(!op_allowed(&v, un_k, PtOpKind::Extend));
        assert!(!op_allowed(&v, un_k, PtOpKind::Shrink));
        let un_t = capture_target(&v, un_k).unwrap();
        let ed = default_draft(PtOpKind::Extend, &un_t, &v);
        let sd = default_draft(PtOpKind::Shrink, &un_t, &v);
        assert!(build_op(PtOpKind::Extend, un_k, &un_t, &ed, 0).is_err());
        assert!(build_op(PtOpKind::Shrink, un_k, &un_t, &sd, 0).is_err());

        // 正常目标构造成功后，分别注入 row_locked / sys_locked 必须 fail-closed。
        let pk = find(&v, 0, 1);
        let pt = capture_target(&v, pk).unwrap();
        let fd = default_draft(PtOpKind::Format, &pt, &v);
        let mut p_ed = default_draft(PtOpKind::Extend, &pt, &v);
        p_ed.mb = 100;
        let mut p_sd = default_draft(PtOpKind::Shrink, &pt, &v);
        p_sd.mb = 100;

        let mut locked = pt.clone();
        locked.part.as_mut().unwrap().row_locked = true;
        let mut sys_locked = pt.clone();
        sys_locked.part.as_mut().unwrap().sys_locked = true;
        for (op, draft, shrink_max) in [
            (PtOpKind::Format, &fd, 0u64),
            (PtOpKind::Delete, &fd, 0),
            (PtOpKind::Extend, &p_ed, 0),
            (PtOpKind::Shrink, &p_sd, 250),
        ] {
            assert!(build_op(op, pk, &pt, draft, shrink_max).is_ok(), "{op:?}");
            assert!(build_op(op, pk, &locked, draft, shrink_max).is_err(), "{op:?} row lock");
            if !matches!(op, PtOpKind::Extend | PtOpKind::Shrink) {
                assert!(build_op(op, pk, &sys_locked, draft, shrink_max).is_err(), "{op:?} sys lock");
            }
        }

        // 卷标 / 盘符操作同样在锁定时拒绝。
        let ld = default_draft(PtOpKind::Letter, &pt, &v);
        assert!(build_op(PtOpKind::Letter, pk, &pt, &ld, 0).is_ok());
        assert!(build_op(PtOpKind::Letter, pk, &locked, &ld, 0).is_err());
        assert!(build_op(PtOpKind::Letter, pk, &sys_locked, &ld, 0).is_err());
        let ud = default_draft(PtOpKind::Unletter, &pt, &v);
        assert!(build_op(PtOpKind::Unletter, pk, &pt, &ud, 0).is_ok());
        assert!(build_op(PtOpKind::Unletter, pk, &locked, &ud, 0).is_err());
        assert!(build_op(PtOpKind::Unletter, pk, &sys_locked, &ud, 0).is_err());

        // 新建在锁定的未分配目标上也拒绝。
        let ct = capture_target(&v, un_k).unwrap();
        let cd = default_draft(PtOpKind::Create, &ct, &v);
        assert!(build_op(PtOpKind::Create, un_k, &ct, &cd, 0).is_ok());
        let mut cl = ct.clone();
        cl.part.as_mut().unwrap().row_locked = true;
        assert!(build_op(PtOpKind::Create, un_k, &cl, &cd, 0).is_err());
    }

    #[test]
    fn primary_enabled_fails_closed_when_live_view_changes_or_locks() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        assert!(s.pt_open_modal(PtOpKind::Format, k));
        let m = s.pt_modal.clone().unwrap();
        assert!(m.primary_enabled(s.pt_view.as_ref().unwrap()));
        // 实时视图里该分区变为只读类型：目标快照不匹配 + 操作矩阵不允许 => fail-closed。
        {
            let view = s.pt_view.as_mut().unwrap();
            let disk = view.disks.iter_mut().find(|d| d.index == 0).unwrap();
            let p = disk.parts.iter_mut().find(|p| p.key == k).unwrap();
            p.kind = PtKind::Recovery;
        }
        assert!(!m.primary_enabled(s.pt_view.as_ref().unwrap()));
        // 恢复类型后重新可用。
        {
            let view = s.pt_view.as_mut().unwrap();
            let disk = view.disks.iter_mut().find(|d| d.index == 0).unwrap();
            let p = disk.parts.iter_mut().find(|p| p.key == k).unwrap();
            p.kind = PtKind::Data;
        }
        assert!(m.primary_enabled(s.pt_view.as_ref().unwrap()));
        // 变为系统卷：桌面下系统卷锁（操作矩阵 + sys_locked 快照不匹配）=> 拒绝。
        {
            let view = s.pt_view.as_mut().unwrap();
            let disk = view.disks.iter_mut().find(|d| d.index == 0).unwrap();
            let p = disk.parts.iter_mut().find(|p| p.key == k).unwrap();
            p.kind = PtKind::System;
        }
        assert!(!m.primary_enabled(s.pt_view.as_ref().unwrap()));
        // PE 下系统卷解锁，sys_locked 与桌面快照重新一致 => 允许；
        // 切回桌面再次锁定 => 拒绝（不信任打开弹窗时的快照）。
        s.pt_view.as_mut().unwrap().pe = true;
        assert!(m.primary_enabled(s.pt_view.as_ref().unwrap()));
        s.pt_view.as_mut().unwrap().pe = false;
        assert!(!m.primary_enabled(s.pt_view.as_ref().unwrap()));
    }

    #[test]
    fn shrink_querying_guards_input_and_preserves_typed_size() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        let target = capture_target(s.pt_view.as_ref().unwrap(), k).unwrap();
        let draft = default_draft(PtOpKind::Shrink, &target, s.pt_view.as_ref().unwrap());
        s.pt_modal = Some(PtModal {
            level: 1,
            op: PtOpKind::Shrink,
            key: k,
            target,
            draft,
            scroll: 0,
            max_scroll: 0,
            shrink_querying: true,
            shrink_err: None,
            shrink_max: 0,
        });
        assert!(!s.pt_focus(PtTextField::Size));
        s.pt_text_focus = Some(PtTextField::Size);
        assert!(!s.pt_handle_char('5'));
        s.pt_text_focus = None;
        // 查询返回不覆盖已经存在的内容
        s.pt_modal.as_mut().unwrap().draft.size_text = "50".into();
        s.pt_task = Some(PtTask::ShrinkQuery);
        s.pt_gen = 5;
        s.pt_gen_atomic.store(5, Ordering::SeqCst);
        *s.pt_out.lock().unwrap() = Some(PtOut::Shrink {
            gen: 5,
            key: k,
            res: Ok(123),
        });
        assert!(s.pt_tick());
        let m = s.pt_modal.as_ref().unwrap();
        assert_eq!(m.shrink_max, 123);
        assert_eq!(m.draft.size_text, "50");
        assert!(!m.shrink_querying);
        assert!(s.pt_focus(PtTextField::Size));
        assert!(s.pt_handle_char('0'));
        assert_eq!(s.pt_modal.as_ref().unwrap().draft.size_text, "500");
    }

    #[test]
    fn focus_range_modal_return_dd_scroll_and_banner_hover() {
        let d = dk(0, PartStyle::Gpt, 1000, vec![data_part(1, 0, 400, Some('E'), 100)]);
        let v = view_of(&[d], false);
        let k = find(&v, 0, 1);
        let mut s = state_with(v);
        // cycle_focus_range 只在给定范围内移动并跳过禁用元素
        let rect = RECT { left: 0, top: 0, right: 1, bottom: 1 };
        s.push(ElemKind::Blank, rect, true, false); // 0 范围外
        s.push(ElemKind::Blank, rect, true, false); // 1
        s.push(ElemKind::Blank, rect, false, false); // 2 禁用
        s.push(ElemKind::Blank, rect, true, false); // 3
        s.focus = Some(0);
        s.cycle_focus_range(1, 4, true);
        assert_eq!(s.focus, Some(1));
        s.cycle_focus_range(1, 4, true);
        assert_eq!(s.focus, Some(3));
        s.cycle_focus_range(1, 4, true);
        assert_eq!(s.focus, Some(1));
        s.cycle_focus_range(1, 4, false);
        assert_eq!(s.focus, Some(3));

        // 打开模态捕获焦点并清空；关闭恢复
        s.elems.clear();
        s.focus = Some(7);
        assert!(s.pt_open_modal(PtOpKind::Format, k));
        assert_eq!(s.focus, None);
        assert_eq!(s.pt_focus_return, Some(7));
        assert!(s.pt_close_modal());
        assert_eq!(s.focus, Some(7));
        assert_eq!(s.pt_focus_return, None);

        // 下拉滚动状态：clamp + 打开 / 关闭 / 选择时复位
        assert!(s.pt_open_modal(PtOpKind::Format, k));
        assert!(s.pt_dd(PtDd::Fs));
        s.pt_dd_scroll_max = 4;
        assert!(s.pt_dd_scroll_by(1));
        assert_eq!(s.pt_modal_dd_scroll, 1);
        assert!(s.pt_dd_scroll_by(99));
        assert_eq!(s.pt_modal_dd_scroll, 4);
        assert!(!s.pt_dd_scroll_by(1));
        assert!(s.pt_dd_scroll_by(-99));
        assert_eq!(s.pt_modal_dd_scroll, 0);
        assert!(s.pt_dd_scroll_by(2));
        assert!(s.pt_dd_close());
        assert_eq!(s.pt_modal_dd_scroll, 0);
        assert_eq!(s.pt_dd_scroll_max, 0);
        assert!(s.pt_dd(PtDd::Fs));
        s.pt_dd_scroll_max = 4;
        s.pt_modal_dd_scroll = 2;
        assert!(s.pt_dd_pick(PtDd::Fs, 0));
        assert_eq!(s.pt_modal_dd_scroll, 0);
        assert_eq!(s.pt_dd_scroll_max, 0);

        // 成功横幅离开 hover 后重新计时
        s.pt_banner = Some(PtBanner::Ok { text: "完成".into() });
        s.pt_banner_hover = true;
        s.pt_ok_at = Some(Instant::now() - Duration::from_secs(1));
        s.pt_set_banner_hover(false);
        assert!(s.pt_ok_at.is_some_and(|t| t > Instant::now()));
        assert!(!s.pt_tick());
    }

    #[test]
    fn auto_refresh_merges_silently_and_preserves_selection_or_explicit_none() {
        let d1 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 0, 300, Some('D'), 100),
                data_part(2, 300, 300, Some('E'), 100),
            ],
        );
        let v1 = view_of(&[d1], false);
        let k_e = find(&v1, 0, 2);
        let k_d = find(&v1, 0, 1);
        let mut s = state_with(v1);
        s.pt_key = Some(k_e);
        s.pt_hover = Some((k_d, PtSrc::Row));
        s.scroll = 77;
        s.pt_banner = Some(PtBanner::Ok { text: "保持".into() });
        s.pt_ok_at = Some(Instant::now() + Duration::from_secs(6));

        let d2 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 0, 300, Some('D'), 180),
                data_part(2, 300, 300, Some('E'), 180),
            ],
        );
        let v2 = view_of(&[d2], false);
        s.pt_auto_gen = 3;
        s.pt_auto_gen_atomic.store(3, Ordering::SeqCst);
        s.pt_auto_pending = true;
        // 节流窗口内调用 pt_auto_tick，确保本测试不会真的派发后台探测线程。
        s.pt_auto_last = Some(Instant::now());
        *s.pt_auto_out.lock().unwrap() = Some(PtAutoOut {
            gen: 3,
            view: v2.clone(),
        });
        assert!(s.pt_auto_tick());
        assert_eq!(s.pt_view.as_ref(), Some(&v2));
        assert_eq!(s.pt_key, Some(k_e));
        assert_eq!(s.pt_hover, Some((k_d, PtSrc::Row)));
        assert_eq!(s.scroll, 77);
        assert!(!s.pt_loading);
        assert!(!s.pt_busy);
        assert_eq!(s.pt_task, None);
        assert!(!s.pt_auto_pending);
        assert!(matches!(s.pt_banner, Some(PtBanner::Ok { .. })));

        // 再次点击取消选中后进入概览卡：自动刷新不得回落到首个可选中行。
        s.pt_key = None;
        let d3 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 0, 300, Some('D'), 220),
                data_part(2, 300, 300, Some('E'), 220),
            ],
        );
        let v3 = view_of(&[d3], false);
        s.pt_auto_gen = 4;
        s.pt_auto_gen_atomic.store(4, Ordering::SeqCst);
        s.pt_auto_pending = true;
        s.pt_auto_last = Some(Instant::now());
        *s.pt_auto_out.lock().unwrap() = Some(PtAutoOut {
            gen: 4,
            view: v3.clone(),
        });
        assert!(s.pt_auto_tick());
        assert_eq!(s.pt_view.as_ref(), Some(&v3));
        assert_eq!(s.pt_key, None);

        // 选中项在自动刷新中消失：保持未选中（展示概览卡），同样不回落；
        // 悬停在被移除的分区上时同步清掉旧悬停。
        s.pt_key = Some(k_e);
        s.pt_hover = Some((k_e, PtSrc::Row));
        let d4 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 300, Some('D'), 220)],
        );
        let v4 = view_of(&[d4], false);
        s.pt_auto_gen = 5;
        s.pt_auto_gen_atomic.store(5, Ordering::SeqCst);
        s.pt_auto_pending = true;
        s.pt_auto_last = Some(Instant::now());
        *s.pt_auto_out.lock().unwrap() = Some(PtAutoOut {
            gen: 5,
            view: v4.clone(),
        });
        assert!(s.pt_auto_tick());
        assert_eq!(s.pt_key, None);
        assert_eq!(s.pt_hover, None, "悬停项失效时清掉旧悬停");
    }

    #[test]
    fn auto_refresh_discards_stale_gen_and_cancel_clears_slot() {
        let d1 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 300, Some('D'), 100)],
        );
        let v1 = view_of(&[d1], false);
        let mut s = state_with(v1.clone());
        let d2 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 300, Some('D'), 200)],
        );
        let v2 = view_of(&[d2], false);
        s.pt_auto_gen = 9;
        s.pt_auto_gen_atomic.store(9, Ordering::SeqCst);
        *s.pt_auto_out.lock().unwrap() = Some(PtAutoOut {
            gen: 8,
            view: v2.clone(),
        });
        assert!(!s.pt_auto_poll());
        assert_eq!(s.pt_view.as_ref(), Some(&v1));
        assert!(s.pt_auto_out.lock().unwrap().is_none());

        s.pt_auto_pending = true;
        s.pt_auto_last = Some(Instant::now());
        *s.pt_auto_out.lock().unwrap() = Some(PtAutoOut {
            gen: 9,
            view: v2,
        });
        s.pt_auto_cancel();
        assert_eq!(s.pt_auto_gen, 10);
        assert!(!s.pt_auto_pending);
        assert!(s.pt_auto_last.is_none());
        assert!(s.pt_auto_out.lock().unwrap().is_none());
        assert!(!s.pt_auto_poll());
        assert_eq!(s.pt_view.as_ref(), Some(&v1));
    }

    #[test]
    fn refreshed_from_disks_rebuilds_letter_pool_and_keeps_env_style() {
        let d1 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![data_part(1, 0, 300, Some('D'), 100)],
        );
        let base = view_of(&[d1], false);
        let d2 = dk(
            0,
            PartStyle::Gpt,
            1000,
            vec![
                data_part(1, 0, 300, Some('D'), 100),
                data_part(2, 300, 300, Some('Z'), 100),
            ],
        );
        let next = base.refreshed_from_disks(&[d2]);
        assert_eq!(next.pe, base.pe);
        assert_eq!(next.recommended_style, base.recommended_style);
        assert!(!next.free_letters.contains(&'D'));
        assert!(!next.free_letters.contains(&'Z'));
        assert_eq!(next.free_letters, corep::free_letters(&['D', 'Z']));
        if base.free_letters.contains(&'Z') {
            assert_ne!(next.free_letters, base.free_letters, "新占用盘符必须从池中剔除");
        }
        assert_eq!(next.disk_count(), 1);
    }
}


