//! 安装目标分区：从真实 `hw::Snapshot` 派生第 2 步用的分区列表与锁定规则。
//!
//! 只列"能作为安装目标"的分区：排除 ESP / MSR / 恢复分区、可移动盘、没有任何文件系统也没有盘符的分区。
//! 字段保留字符串形态，UI 直接用；`disk_index + offset` 可与硬件页的分区对应。

use crate::hw::{PartInfo, PartKind, PartStyle, Snapshot};
use crate::mock::{Check, Ctx, OsVer};

/// `PartInfo::bitlocker == None`（状态读取失败 / 组件不可用）时的状态标记。
/// 不新增结构字段，避免破坏既有 `Part` 构造点；只用于区分「未知」与「已加密」文案。
const BITLOCKER_UNKNOWN_STATUS: &str = "BitLocker 状态未知";

#[derive(Debug, Clone)]
pub struct Part {
    /// `C:` 或 `未分配盘符`
    pub vol: String,
    pub letter: Option<char>,
    pub disk_name: String,
    pub disk_index: u32,
    pub offset: u64,
    /// 与 diskpart `select partition` 一致的分区序号
    pub number: u32,
    /// MBR 主分区 / GPT 恒 true；逻辑分区不能当 Win7 目标
    pub primary: bool,
    /// MBR 分区表里的 active 位
    pub active: bool,
    /// 动态磁盘 / LDM
    pub dynamic: bool,
    pub size: String,
    pub size_bytes: u64,
    pub free: String,
    pub free_gb: u32,
    pub free_bytes: Option<u64>,
    pub label: String,
    pub fs: Option<String>,
    pub gpt: bool,
    /// 同磁盘是否存在 EFI 系统分区（UEFI 启动需要）
    pub disk_has_esp: bool,
    pub encrypted: bool,
    pub locked: bool,
    pub status: String,
    pub current: bool,
    pub old_system: bool,
    pub removable: bool,
}

impl Part {
    /// BitLocker 状态是否为未知（hw 探测返回 `None`）。
    /// 安全规则：未知必须按未确认未加密处理，禁止当作可安装。
    pub fn bitlocker_unknown(&self) -> bool {
        self.encrypted && self.status == BITLOCKER_UNKNOWN_STATUS
    }
}

/// 从硬件快照派生目标分区（按磁盘号 → 偏移排序）。
/// PE 环境下额外探测「原 Windows」：分区根下有 `\Windows\System32\config\SYSTEM` 即认为装有旧系统。
pub fn from_snapshot(s: &Snapshot, ctx: Ctx) -> Vec<Part> {
    let mut out = Vec::new();
    let probe_old = ctx != Ctx::Desktop;
    for d in &s.disks {
        if d.removable {
            continue;
        }
        // UEFI 引导必须落在同盘的 EFI 系统分区上；这里先记下整盘有没有 ESP
        let has_esp = d.parts.iter().any(|p| matches!(p.kind, PartKind::Esp));
        for p in &d.parts {
            if !is_target(p) {
                continue;
            }
            let mut part = make(d.index, PartStyle::Gpt == d.style, has_esp, d.dynamic, p);
            if probe_old && !part.current && has_windows(part.letter) {
                part.old_system = true;
                // 保留「BitLocker 状态未知」标记，不能被「原系统」覆盖成可安装。
                if !part.bitlocker_unknown() {
                    part.status = "原系统".to_string();
                }
            }
            out.push(part);
        }
    }
    out
}

/// 分区里是否有一个可识别的 Windows（只看一个系统文件，够判断「这是以前装过系统的盘」）。
fn has_windows(letter: Option<char>) -> bool {
    let Some(l) = letter else {
        return false;
    };
    std::path::Path::new(&format!("{l}:\\Windows\\System32\\config\\SYSTEM")).exists()
}

fn is_target(p: &PartInfo) -> bool {
    if matches!(p.kind, PartKind::Esp | PartKind::Msr | PartKind::Recovery) {
        return false;
    }
    p.letter.is_some() || p.fs.is_some()
}

fn make(disk_index: u32, gpt: bool, has_esp: bool, dynamic: bool, p: &PartInfo) -> Part {
    // 用向上取整保留“最后不足 1GB 的部分”，避免真实 20GiB 被显示成 19GB。
    let free_gb = p
        .free
        .map(|b| b.div_ceil(1u64 << 30).min(u32::MAX as u64) as u32)
        .unwrap_or(0);
    // fail-closed：只有明确探测到「未加密 / 已完整解密」（Some(false) 且未锁定）
    // 才算未加密；Some(true) 与 None（状态未知 / 读取失败 / 组件不可用）一律按已加密阻止。
    let bl_unknown = p.bitlocker.is_none() && !p.locked;
    let encrypted = p.bitlocker != Some(false) || p.locked;
    Part {
        vol: p
            .letter
            .map(|c| format!("{c}:"))
            .unwrap_or_else(|| "未分配盘符".to_string()),
        letter: p.letter,
        disk_name: format!("磁盘 {disk_index}"),
        disk_index,
        offset: p.offset,
        number: p.number,
        primary: p.primary,
        active: p.active,
        dynamic,
        size: bytes_text(p.size),
        size_bytes: p.size,
        free: p.free.map(bytes_text).unwrap_or_else(|| "—".to_string()),
        free_gb,
        free_bytes: p.free,
        label: p.label.clone().unwrap_or_else(|| "—".to_string()),
        fs: p.fs.clone(),
        gpt,
        disk_has_esp: has_esp,
        encrypted,
        locked: p.locked,
        status: if bl_unknown {
            BITLOCKER_UNKNOWN_STATUS.to_string()
        } else if p.current {
            "当前系统".to_string()
        } else if p.locked {
            "已锁定".to_string()
        } else {
            "数据分区".to_string()
        },
        current: p.current,
        old_system: false,
        removable: false,
    }
}

fn bytes_text(b: u64) -> String {
    const G: u64 = 1024 * 1024 * 1024;
    const M: u64 = 1024 * 1024;
    if b >= G {
        format!("{} GB", b / G)
    } else if b >= M {
        format!("{} MB", b / M)
    } else {
        format!("{b} B")
    }
}

/// 行级锁定原因：加密 → 系统与分区表/固件冲突 → 缺 EFI 分区 → 桌面只能装当前系统。
/// `firm` 为固件类型（`None` = 还没读到，按未知处理，不做固件相关的拦截）。
pub fn row_lock(
    p: &Part,
    os: OsVer,
    ctx: Ctx,
    firm: Option<crate::hw::FirmKind>,
) -> Option<&'static str> {
    if p.encrypted {
        if p.bitlocker_unknown() {
            return Some("BitLocker 状态未知 · 无法确认未加密/已解密，已阻止");
        }
        return Some("BitLocker 加密 · 需先解锁并完整解密");
    }
    if p.locked {
        return Some("BitLocker 已锁定 · 需先解锁并完整解密");
    }
    if p.dynamic {
        return Some("动态磁盘 / 存储池不支持安装");
    }
    // 1) 系统 ↔ 分区表：Win7 只能 MBR；Win10/11 必须 GPT
    if os == OsVer::Win7 {
        if p.gpt {
            return Some("Win7 只能装在 MBR 磁盘");
        }
        if !p.primary {
            return Some("Win7 只能装到 MBR 主分区（逻辑分区不能设活动）");
        }
    } else if !p.gpt {
        return Some("Win10/11 需要 GPT + UEFI");
    }
    // 2) 固件 ↔ 分区表
    match firm {
        Some(crate::hw::FirmKind::Bios) if p.gpt => {
            return Some("固件是 Legacy，无法从 GPT 启动");
        }
        Some(crate::hw::FirmKind::Uefi) if os == OsVer::Win7 && !p.gpt => {
            return Some("Win7 在 UEFI 固件下需要 Legacy/CSM");
        }
        _ => {}
    }
    // 3) UEFI 启动必须能在同盘写入 EFI 分区
    if p.gpt && !p.disk_has_esp {
        return Some("该磁盘没有 EFI 分区，无法写入引导");
    }
    // 4) 桌面环境只能覆盖运行中的系统盘
    if ctx == Ctx::Desktop && !p.current {
        return Some("桌面仅支持重装当前系统分区");
    }
    None
}

pub fn first_unlocked(
    parts: &[Part],
    os: OsVer,
    ctx: Ctx,
    firm: Option<crate::hw::FirmKind>,
) -> Option<usize> {
    parts
        .iter()
        .position(|p| row_lock(p, os, ctx, firm).is_none())
}

/// 部署前检查（真实分区字段）。
/// `img_same_disk`：镜像是否和目标分区在同一块物理磁盘上（格式化单分区不会波及它，但提示清楚）。
pub fn preflight(ctx: Ctx, p: &Part, img_drive: &str, img_same_disk: bool) -> Vec<Check> {
    let mut v = Vec::new();
    let on_target = img_drive.eq_ignore_ascii_case(&p.vol);
    v.push(Check {
        title: "镜像安全",
        ok: !on_target,
        note: if on_target {
            format!(
                "镜像就在要格式化的 {} 上，格式化后会读不到，需先移到其他分区或 U 盘",
                p.vol
            )
        } else if img_same_disk {
            format!("{img_drive} 上的镜像与目标在同一磁盘，但属于其他分区，不会被格式化")
        } else {
            format!("{img_drive} 上的镜像，部署全程可读")
        },
    });
    if ctx == Ctx::Desktop && p.current {
        v.push(Check {
            title: "续跑环境",
            ok: true,
            note: "重启前会自动写好独立 PE（程序、运行库与任务文件），PE 里继续完成部署".into(),
        });
    }
    v
}

/// 镜像移动候选：其它磁盘上有盘符、可用 ≥20 GB 的分区（最多 3 个）。
pub fn move_candidates(parts: &[Part], target: usize) -> Vec<(usize, String)> {
    let Some(t) = parts.get(target) else {
        return Vec::new();
    };
    parts
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            *i != target
                && p.letter.is_some()
                && p.disk_index != t.disk_index
                && !p.encrypted
                && !p.locked
                && p.free_bytes.unwrap_or((p.free_gb as u64) << 30) >= 20u64 << 30
        })
        .take(3)
        .map(|(i, p)| {
            (
                i,
                format!("{}\\ · {} · 可用 {}", p.vol, p.disk_name, p.free),
            )
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::FirmKind;
    use crate::mock::{Ctx, OsVer};

    fn p(gpt: bool, esp: bool, enc: bool, current: bool) -> Part {
        Part {
            vol: "C:".to_string(),
            letter: Some('C'),
            disk_name: "磁盘 0".to_string(),
            disk_index: 0,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: "300 GB".to_string(),
            size_bytes: 300_000_000_000,
            free: "96 GB".to_string(),
            free_gb: 96,
            free_bytes: Some(96_000_000_000),
            label: "系统".to_string(),
            fs: Some("NTFS".to_string()),
            gpt,
            disk_has_esp: esp,
            encrypted: enc,
            locked: false,
            status: "数据分区".to_string(),
            current,
            old_system: false,
            removable: false,
        }
    }

    #[test]
    fn win11_requires_gpt() {
        let a = p(false, false, false, true);
        assert!(row_lock(&a, OsVer::Win11, Ctx::Desktop, Some(FirmKind::Bios)).is_some());
    }

    #[test]
    fn win11_requires_efi_partition() {
        let a = p(true, false, false, true);
        assert_eq!(
            row_lock(&a, OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)),
            Some("该磁盘没有 EFI 分区，无法写入引导")
        );
        let b = p(true, true, false, true);
        assert_eq!(
            row_lock(&b, OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)),
            None
        );
    }

    #[test]
    fn firmware_must_match_partition_table() {
        let gpt = p(true, true, false, true);
        assert!(row_lock(&gpt, OsVer::Win11, Ctx::Desktop, Some(FirmKind::Bios)).is_some());
        let mbr = p(false, false, false, true);
        assert!(row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Uefi)).is_some());
        assert_eq!(
            row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Bios)),
            None
        );
    }

    #[test]
    fn win7_rejects_gpt_and_win10_rejects_mbr() {
        let gpt = p(true, true, false, true);
        assert!(row_lock(&gpt, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Uefi)).is_some());
        let mbr = p(false, false, false, true);
        assert!(row_lock(&mbr, OsVer::Win10, Ctx::Desktop, Some(FirmKind::Bios)).is_some());
    }

    #[test]
    fn win7_requires_primary_partition_and_legacy_firmware() {
        let mut mbr = p(false, false, false, true);
        mbr.primary = false; // 逻辑分区
        assert_eq!(
            row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Bios)),
            Some("Win7 只能装到 MBR 主分区（逻辑分区不能设活动）")
        );
        let mut mbr = p(false, false, false, true);
        mbr.primary = true;
        // Win7 桌面上没有 GetFirmwareType，固件类型可能读不到；不因未知而误锁。
        assert_eq!(row_lock(&mbr, OsVer::Win7, Ctx::Desktop, None), None);
        assert_eq!(
            row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Bios)),
            None
        );
        assert_eq!(
            row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Uefi)),
            Some("Win7 在 UEFI 固件下需要 Legacy/CSM")
        );
    }

    #[test]
    fn dynamic_disk_always_blocks() {
        let mut mbr = p(false, false, false, true);
        mbr.dynamic = true;
        assert_eq!(
            row_lock(&mbr, OsVer::Win7, Ctx::Desktop, Some(FirmKind::Bios)),
            Some("动态磁盘 / 存储池不支持安装")
        );
    }

    #[test]
    fn desktop_only_allows_current_but_pe_allows_any() {
        let other = p(true, true, false, false);
        assert_eq!(
            row_lock(&other, OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)),
            Some("桌面仅支持重装当前系统分区")
        );
        assert_eq!(
            row_lock(&other, OsVer::Win11, Ctx::PeFresh, Some(FirmKind::Uefi)),
            None
        );
    }

    #[test]
    fn bitlocker_always_blocks() {
        let enc = p(true, true, true, true);
        let r = row_lock(&enc, OsVer::Win11, Ctx::PeFresh, Some(FirmKind::Uefi)).unwrap();
        assert!(r.contains("BitLocker") && r.contains("完整解密"), "{r}");
    }

    #[test]
    fn bitlocker_unknown_blocks_fail_closed() {
        let mut u = p(true, true, true, true);
        u.status = "BitLocker 状态未知".into();
        assert!(u.bitlocker_unknown());
        let r = row_lock(&u, OsVer::Win11, Ctx::PeFresh, Some(FirmKind::Uefi)).unwrap();
        assert!(r.contains("状态未知") && r.contains("无法确认"), "{r}");
        assert_eq!(
            first_unlocked(&[u], OsVer::Win11, Ctx::PeFresh, Some(FirmKind::Uefi)),
            None
        );
    }

    fn snapshot_with_bitlocker(bl: Option<bool>, locked: bool) -> Snapshot {
        use crate::hw::{DiskInfo, PartInfo, PartKind, PartStyle};
        let target = PartInfo {
            offset: 1024,
            size: 100 << 30,
            kind: PartKind::System,
            number: 2,
            primary: true,
            active: false,
            letter: Some('C'),
            label: Some("系统".into()),
            fs: Some("NTFS".into()),
            free: Some(50 << 30),
            total: Some(100 << 30),
            bitlocker: bl,
            locked,
            current: true,
            foreign: false,
            has_windows: true,
        };
        let esp = PartInfo {
            offset: 0,
            size: 100 << 20,
            kind: PartKind::Esp,
            number: 1,
            primary: true,
            letter: None,
            fs: Some("FAT32".into()),
            bitlocker: Some(false),
            ..Default::default()
        };
        Snapshot {
            disks: vec![DiskInfo {
                index: 0,
                style: PartStyle::Gpt,
                parts: vec![esp, target],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn from_snapshot_treats_none_and_true_as_blocked_and_only_false_as_installable() {
        let unknown = from_snapshot(&snapshot_with_bitlocker(None, false), Ctx::Desktop);
        assert_eq!(unknown.len(), 1);
        assert!(unknown[0].encrypted);
        assert!(unknown[0].bitlocker_unknown());
        let r = row_lock(&unknown[0], OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)).unwrap();
        assert!(r.contains("状态未知"), "{r}");

        let enc = from_snapshot(&snapshot_with_bitlocker(Some(true), false), Ctx::Desktop);
        assert!(enc[0].encrypted);
        assert!(!enc[0].bitlocker_unknown(), "可访问但仍加密不能当成未知或未加密");
        let r = row_lock(&enc[0], OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)).unwrap();
        assert!(r.contains("完整解密"), "{r}");

        let locked = from_snapshot(&snapshot_with_bitlocker(Some(true), true), Ctx::Desktop);
        assert!(locked[0].encrypted && locked[0].locked);
        assert!(row_lock(&locked[0], OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)).is_some());

        // 字段矛盾（bitlocker=Some(false) 但 locked=true）仍必须 fail-closed 阻止。
        let contradictory = from_snapshot(&snapshot_with_bitlocker(Some(false), true), Ctx::Desktop);
        assert!(contradictory[0].encrypted && contradictory[0].locked);
        assert!(row_lock(&contradictory[0], OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)).is_some());

        let clear = from_snapshot(&snapshot_with_bitlocker(Some(false), false), Ctx::Desktop);
        assert!(!clear[0].encrypted);
        assert!(!clear[0].bitlocker_unknown());
        assert_eq!(
            row_lock(&clear[0], OsVer::Win11, Ctx::Desktop, Some(FirmKind::Uefi)),
            None
        );
    }

    #[test]
    fn image_same_partition_blocks_same_disk_only_warns() {
        let a = p(true, true, false, true);
        let on = preflight(Ctx::Desktop, &a, "C:", true);
        assert!(!on[0].ok);
        let same = preflight(Ctx::Desktop, &a, "E:", true);
        assert!(same[0].ok);
        let other = preflight(Ctx::Desktop, &a, "G:", false);
        assert!(other[0].ok);
    }
}
