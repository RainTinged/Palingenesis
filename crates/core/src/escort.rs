//! 单 C 盘方案②（压缩 C 建 D → 完成后融回 C）与全盘格式化软件护航。
//!
//! 本模块只做**可测试的纯逻辑与文件级操作**：预检、稳定磁盘标识匹配、保护盘排除、
//! escort 复制/校验/拷回、融回前置校验。真正调用 diskpart 的破坏性动作放在
//! `execute_*` 函数中，由 SYSTEM 收尾器在日志回写校验通过后才调用。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hw::{BusKind, DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};

/// 1 GB 余量（方案②预检：镜像 + payload + 1 GB）。
pub const PLAN2_MARGIN_BYTES: u64 = 1024 * 1024 * 1024;

/// 磁盘稳定标识：不依赖盘符，包含签名、型号、容量与分区布局。
pub fn disk_stable_id(disk: &DiskInfo, signature: Option<u32>) -> String {
    let sig = signature
        .map(|s| format!("{s:08x}"))
        .unwrap_or_else(|| "????????".to_string());
    let model = disk.model.clone().unwrap_or_default();
    let parts = disk
        .parts
        .iter()
        .map(|p| format!("{}:{}", p.offset, p.size))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "sig={sig};model={model};size={};parts={parts}",
        disk.size
    )
}

/// 重新枚举后的磁盘是否仍匹配桌面阶段确认过的稳定标识。
/// 任一关键字段（签名/型号/容量/分区布局）变化都视为不匹配（fail closed）。
pub fn disk_matches_stable_id(disk: &DiskInfo, signature: Option<u32>, id: &str) -> bool {
    if id.trim().is_empty() {
        return false;
    }
    disk_stable_id(disk, signature) == id
}

/// Windows 认识且可以安全清空的数据文件系统；空白/未识别按分区类型决定。
pub fn is_windows_filesystem(fs: &str) -> bool {
    matches!(
        fs.trim().to_ascii_lowercase().as_str(),
        "ntfs" | "exfat" | "fat32" | "fat16" | "fat12" | "fat" | "refs" | "texfat"
    )
}

/// 分区不能进入“全盘格式化”的全部原因（空 = 是可安全清空的 Windows 数据分区）。
pub fn partition_wipe_protection_reasons(p: &PartInfo) -> Vec<String> {
    let mut r = Vec::new();
    if p.current {
        r.push("当前系统分区".into());
    }
    match p.kind {
        PartKind::Esp => r.push("EFI 系统分区".into()),
        PartKind::Msr => r.push("MSR 保留分区".into()),
        PartKind::Recovery => r.push("恢复分区".into()),
        PartKind::System => r.push("系统分区".into()),
        PartKind::Other => r.push("非 Windows 数据分区类型（扩展/未知/OEM）".into()),
        PartKind::Data => {}
    }
    if p.foreign {
        r.push("外部系统分区（Linux/macOS/ChromeOS/BSD 等）或未知类型".into());
    }
    if p.has_windows {
        r.push("含已有 Windows 安装".into());
    }
    if p.active {
        r.push("活动引导分区".into());
    }
    if p.locked {
        r.push("锁定加密卷".into());
    }
    if p.kind == PartKind::Data && p.letter.is_none() {
        r.push("无盘符隐藏分区".into());
    }
    if let Some(fs) = p
        .fs
        .as_deref()
        .map(str::trim)
        .filter(|fs| !fs.is_empty() && *fs != "—")
    {
        if !is_windows_filesystem(fs) {
            r.push(format!("文件系统 {fs} 非 Windows 数据文件系统"));
        }
    }
    r.sort();
    r.dedup();
    r
}

/// 是否是“可安全全盘格式化的 Windows 数据分区”：
/// 只接受 Windows 基本数据分区类型（GPT Basic Data / MBR 07/0B/0C 等），
/// 拒绝 Linux/macOS/ChromeOS/BSD/OEM/未知分区、已有 Windows 安装、活动引导分区、
/// 无盘符隐藏分区、锁定/加密不可读分区，以及任何非 Windows 文件系统。
pub fn is_wipeable_windows_data_partition(p: &PartInfo) -> bool {
    partition_wipe_protection_reasons(p).is_empty()
}

/// 目标盘“其他数据分区”不能原地格式化的全部原因（空 = 可以原地格式化）。
pub fn partition_extra_wipe_protection_reasons(
    p: &PartInfo,
    target_offset: Option<u64>,
    target_vol: Option<char>,
    sys_drive: Option<char>,
) -> Vec<String> {
    let mut r = partition_wipe_protection_reasons(p);
    if target_offset.is_some_and(|off| p.offset == off) {
        r.push("本次安装目标分区".into());
    }
    if let Some(c) = p.letter {
        if c.eq_ignore_ascii_case(&'C') {
            r.push("C 盘/当前系统盘符".into());
        } else {
            if target_vol.is_some_and(|t| c.eq_ignore_ascii_case(&t)) {
                r.push("目标系统卷盘符".into());
            }
            if sys_drive.is_some_and(|s| c.eq_ignore_ascii_case(&s)) {
                r.push("当前系统盘符".into());
            }
        }
    }
    r.sort();
    r.dedup();
    r
}

/// 整盘不能进入“全盘格式化”的具体保护原因（供 UI/日志诊断；空 = 可以清空）。
pub fn disk_full_wipe_protection_reasons(d: &DiskInfo) -> Vec<String> {
    let mut r = Vec::new();
    if d.removable {
        r.push("可移动盘".into());
    }
    if d.dynamic {
        r.push("动态磁盘/存储池".into());
    }
    if d.bus == BusKind::Usb {
        r.push("USB 总线外置盘".into());
    }
    if d.layout_failed {
        r.push("分区表读取失败".into());
    }
    if matches!(d.style, PartStyle::Raw | PartStyle::Unknown) {
        r.push("RAW/未知分区表".into());
    }
    if d.size == 0 {
        r.push("容量未知".into());
    }
    for p in &d.parts {
        // MBR 扩展分区容器只是结构分区，本身不会被格式化，也不因此保护整盘。
        if p.kind == PartKind::Other && !p.foreign {
            continue;
        }
        // MSR 只是 Windows 保留结构分区（16MB 左右，Disk Management 默认隐藏）。
        // 数据盘上残留的 MSR 不应保护整盘：整盘 clean 后只需按数据分区布局重建。
        // 目标盘上的 MSR 仍由 partition_extra_wipe_protection_reasons 保护，不会被原地格式化。
        if p.kind == PartKind::Msr {
            continue;
        }
        for reason in partition_wipe_protection_reasons(p) {
            r.push(format!("分区 {}：{reason}", p.number));
        }
    }
    r.sort();
    r.dedup();
    r
}

/// 整盘清空的前置保护：布局读取失败/RAW/未知容量、USB/可移动/动态盘、
/// 含 EFI/MSR/恢复/系统分区、含外部系统分区（Linux/macOS 等）或未知/非 Windows 分区、
/// 含非 Windows 文件系统、已有 Windows 安装、活动引导分区、无盘符隐藏数据分区、锁定卷。
pub fn disk_protected_from_full_wipe(d: &DiskInfo) -> bool {
    !disk_full_wipe_protection_reasons(d).is_empty()
}

/// 保护盘：目标盘、可移动盘、动态盘、布局不安全/含外部系统或必要分区的盘、
/// 当前系统盘、以及任何包含受保护盘符（存储/程序/PE/系统）的磁盘。
pub fn protected_disk_indices(
    snap: &Snapshot,
    target_disk: u32,
    protected_letters: &[char],
) -> Vec<u32> {
    let mut out = Vec::new();
    for d in &snap.disks {
        let has_protected_letter = d.parts.iter().any(|p| {
            p.letter
                .map(|c| {
                    protected_letters
                        .iter()
                        .any(|x| c.eq_ignore_ascii_case(x))
                })
                .unwrap_or(false)
        });
        if d.index == target_disk
            || d.removable
            || d.dynamic
            || has_protected_letter
            || disk_protected_from_full_wipe(d)
        {
            out.push(d.index);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// 保护盘集合：目标盘、可移动/动态盘、含受保护盘符的磁盘，以及匹配保护稳定标识的磁盘。
pub fn protected_disk_indices_with_ids(
    snap: &Snapshot,
    target_disk: u32,
    protected_letters: &[char],
    protected_ids: &[String],
    signatures: &dyn Fn(u32) -> Option<u32>,
) -> Vec<u32> {
    let mut v = protected_disk_indices(snap, target_disk, protected_letters);
    for d in &snap.disks {
        if protected_ids
            .iter()
            .any(|id| disk_matches_stable_id(d, signatures(d.index), id))
            && !v.contains(&d.index)
        {
            v.push(d.index);
        }
    }
    v.sort_unstable();
    v.dedup();
    v
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct G9Skip {
    pub id: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct G9Selection {
    pub selected: Vec<DiskInfo>,
    pub skipped: Vec<G9Skip>,
}

/// 按桌面确认的稳定标识选择要清空的磁盘；保护盘/标识不匹配一律跳过并记录。
pub fn select_g9_targets(
    snap: &Snapshot,
    confirmed_ids: &[String],
    protected: &[u32],
    signatures: &dyn Fn(u32) -> Option<u32>,
) -> G9Selection {
    let mut sel = G9Selection::default();
    for id in confirmed_ids {
        let matched = snap
            .disks
            .iter()
            .find(|d| disk_matches_stable_id(d, signatures(d.index), id));
        let Some(disk) = matched else {
            sel.skipped.push(G9Skip {
                id: id.clone(),
                reason: "磁盘标识不匹配（已重新枚举校验，跳过）".into(),
            });
            continue;
        };
        if protected.contains(&disk.index)
            || disk.removable
            || disk.dynamic
            || disk_protected_from_full_wipe(disk)
        {
            sel.skipped.push(G9Skip {
                id: id.clone(),
                reason: format!(
                    "受保护磁盘 {}（目标/存储/程序/PE/可移动/系统盘，或含外部系统/未知分区），跳过",
                    disk.index
                ),
            });
            continue;
        }
        if sel.selected.iter().any(|d| d.index == disk.index) {
            continue;
        }
        sel.selected.push(disk.clone());
    }
    sel
}

/// 清空选中磁盘的 diskpart 脚本（只 select + clean，不重建分区）。
pub fn g9_wipe_script(disk_index: u32) -> String {
    format!("select disk {disk_index}\r\nclean\r\n")
}

/// 目标物理磁盘上除系统/EFI/MSR/恢复分区及本次安装目标分区之外的其他数据分区。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraPartition {
    pub disk_index: u32,
    pub number: u32,
    pub offset: u64,
    pub size: u64,
    pub letter: Option<char>,
    pub fs: String,
    pub label: String,
}

/// 枚举目标物理盘上可随“全盘格式化”一并清理的其他数据分区（同盘 D 等分区）。
/// 当前系统分区、目标分区、EFI/MSR/恢复分区、含 C/系统盘符的保护区永远排除。
pub fn extra_partitions_on_target_disk(
    snap: &Snapshot,
    target_disk: u32,
    target_offset: Option<u64>,
    target_vol: Option<char>,
    sys_drive: Option<char>,
) -> Vec<ExtraPartition> {
    let Some(disk) = snap.disks.iter().find(|d| d.index == target_disk) else {
        return Vec::new();
    };
    if disk.removable
        || disk.dynamic
        || disk.bus == BusKind::Usb
        || disk.layout_failed
        || matches!(disk.style, PartStyle::Raw | PartStyle::Unknown)
    {
        return Vec::new();
    }
    disk.parts
        .iter()
        .filter(|p| {
            partition_extra_wipe_protection_reasons(
                p,
                target_offset,
                target_vol,
                sys_drive,
            )
            .is_empty()
        })
        .map(|p| ExtraPartition {
            disk_index: disk.index,
            number: p.number,
            offset: p.offset,
            size: p.size,
            letter: p.letter,
            fs: p.fs.clone().unwrap_or_default(),
            label: p.label.clone().unwrap_or_default(),
        })
        .collect()
}

/// 格式化目标盘上指定其他数据分区的 diskpart 脚本（保留分区/盘符，仅快速格式化清空数据）。
pub fn target_extra_partitions_wipe_script(disk_index: u32, parts: &[ExtraPartition]) -> String {
    let mut s = format!("select disk {disk_index}\r\n");
    for p in parts {
        let fs = match p.fs.trim().to_ascii_lowercase().as_str() {
            "exfat" => "exfat",
            "fat32" => "fat32",
            _ => "ntfs",
        };
        let label = p
            .label
            .trim()
            .replace(['"', '\r', '\n'], "");
        s.push_str(&format!("select partition {}\r\n", p.number));
        s.push_str(&format!("format fs={fs} quick"));
        if !label.is_empty() {
            s.push_str(&format!(" label=\"{label}\""));
        }
        s.push_str("\r\n");
    }
    s
}

/// 方案②预检输入。
#[derive(Clone, Debug, Default)]
pub struct SingleCInput {
    pub fs: Option<String>,
    pub dynamic: bool,
    pub bitlocker: Option<bool>,
    pub gpt: bool,
    /// MBR 已用主分区数（含目标 C 自身）；GPT 忽略。
    pub mbr_primary_used: u32,
    pub free_bytes: u64,
    pub image_bytes: u64,
    pub payload_bytes: u64,
}

/// 方案②预检：全部通过返回建议的 D 分区大小（字节，>= 所需空间）。
pub fn check_single_c_plan2(input: &SingleCInput) -> Result<u64, String> {
    let fs_ok = input
        .fs
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("ntfs"))
        .unwrap_or(false);
    if !fs_ok {
        return Err("方案②不可用：C 盘文件系统不是 NTFS".into());
    }
    if input.dynamic {
        return Err("方案②不可用：C 盘是动态磁盘".into());
    }
    if input.bitlocker == Some(true) {
        return Err("方案②不可用：C 盘 BitLocker 未暂停/关闭".into());
    }
    if !input.gpt && input.mbr_primary_used >= 4 {
        return Err("方案②不可用：MBR 主分区已满，无法新建分区".into());
    }
    let need = input
        .image_bytes
        .saturating_add(input.payload_bytes)
        .saturating_add(PLAN2_MARGIN_BYTES);
    if input.free_bytes < need {
        return Err(format!(
            "方案②不可用：C 盘可用空间 {} 字节不足（需要至少 {} 字节，含 1 GB 余量）",
            input.free_bytes, need
        ));
    }
    Ok(need)
}

/// 方案②完整桌面预检结果：D 大小 + 建 D 的 diskpart 脚本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan2Plan {
    pub need_bytes: u64,
    pub d_size_mb: u64,
    pub script: String,
}

/// 根据目标磁盘/分区真实信息执行方案②预检并生成建 D 脚本。
pub fn plan2_from_target(
    disk: &DiskInfo,
    part: &crate::hw::PartInfo,
    image_bytes: u64,
    payload_bytes: u64,
    d_letter: char,
) -> Result<Plan2Plan, String> {
    let mbr_primary_used = disk
        .parts
        .iter()
        .filter(|p| p.primary && !matches!(p.kind, crate::hw::PartKind::Esp | crate::hw::PartKind::Msr))
        .count() as u32;
    let input = SingleCInput {
        fs: part.fs.clone(),
        dynamic: disk.dynamic,
        bitlocker: part.bitlocker,
        gpt: disk.style == crate::hw::PartStyle::Gpt,
        mbr_primary_used,
        free_bytes: part.free.unwrap_or(0),
        image_bytes,
        payload_bytes,
    };
    let need = check_single_c_plan2(&input)?;
    let d_size_mb = need.div_ceil(1024 * 1024);
    let script = plan2_create_d_script(disk.index, part.number, d_size_mb, d_letter);
    Ok(Plan2Plan {
        need_bytes: need,
        d_size_mb,
        script,
    })
}

/// 融回前置校验：C 与 D 必须同盘、C 在 D 紧邻左侧、D 为普通 NTFS 数据分区且未被保护。
pub fn check_merge_d(
    disks: &[DiskInfo],
    target_disk: u32,
    target_part_number: u32,
    d_disk: u32,
    d_part_number: u32,
    protected: &[u32],
) -> Result<(), String> {
    if d_disk != target_disk {
        return Err("C 与 D 不在同一块磁盘，保留 D，不自动融回".into());
    }
    if protected.contains(&d_disk) {
        return Err(format!("磁盘 {d_disk} 属于保护盘，拒绝融回"));
    }
    let disk = disks
        .iter()
        .find(|d| d.index == target_disk)
        .ok_or_else(|| "找不到目标磁盘，保留 D".to_string())?;
    let c = disk
        .parts
        .iter()
        .find(|p| p.number == target_part_number)
        .ok_or_else(|| "找不到 C 分区，保留 D".to_string())?;
    let d = disk
        .parts
        .iter()
        .find(|p| p.number == d_part_number)
        .ok_or_else(|| "找不到 D 分区，保留 D".to_string())?;
    if d.offset != c.offset.saturating_add(c.size) {
        return Err("C 与 D 不相邻（D 不在 C 紧邻右侧），保留 D，绝不强移分区".into());
    }
    let ntfs = d
        .fs
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case("ntfs"))
        .unwrap_or(false);
    if !ntfs {
        return Err("D 不是 NTFS 数据分区，保留 D".into());
    }
    if d.current || d.kind == crate::hw::PartKind::Esp || d.kind == crate::hw::PartKind::Recovery
    {
        return Err("D 是系统/EFI/恢复分区，拒绝融回".into());
    }
    Ok(())
}

/// 融回脚本：删除 D 并把其空间扩展回 C（由系统原生 extend）。
pub fn merge_d_script(target_disk: u32, target_part: u32, d_part: u32) -> String {
    format!(
        "select disk {target_disk}\r\nselect partition {d_part}\r\ndelete partition override\r\nselect disk {target_disk}\r\nselect partition {target_part}\r\nextend\r\n"
    )
}

/// 全盘护航预检：C 盘空间需 >= 软件目录 ×2 + 日志余量；BitLocker/只读/占用一律在清盘前中止。
pub fn check_escort_preflight(
    software_bytes: u64,
    c_free_bytes: u64,
    bitlocker_locked: bool,
    readonly: bool,
    in_use: bool,
) -> Result<u64, String> {
    if bitlocker_locked {
        return Err("护航中止：软件所在盘 BitLocker 锁定".into());
    }
    if readonly {
        return Err("护航中止：软件所在盘只读".into());
    }
    if in_use {
        return Err("护航中止：软件所在盘被占用".into());
    }
    let need = software_bytes
        .saturating_mul(2)
        .saturating_add(256 * 1024 * 1024);
    if c_free_bytes < need {
        return Err(format!(
            "护航中止：C 盘空间不足（需要至少 {need} 字节，可用 {c_free_bytes} 字节）"
        ));
    }
    Ok(need)
}

/// escort 清单中的一个文件（相对软件目录路径 + 大小 + SHA-256）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileHash {
    pub rel: String,
    pub bytes: u64,
    pub sha256: String,
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let mut h = Sha256::new();
    h.update(&bytes);
    Ok(format!("{:x}", h.finalize()))
}

/// 软件主体护航只保 exe / Tools / Licenses / 驱动与配置；软件目录里的 ISO、PE 镜像目录
/// 属于可重新下载的安装介质，不应随清盘再拷回目标盘（否则原盘看起来完全没被格式化，
/// 还会白白占用 C 盘空间并拖慢校验）。
fn is_image_material_dir(cur: &Path, root: &Path, name: &str) -> bool {
    cur == root && (name.eq_ignore_ascii_case("ISO") || name.eq_ignore_ascii_case("PE"))
}

fn collect_files(root: &Path, cur: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = std::fs::read_dir(cur).map_err(|e| format!("读取目录 {} 失败：{e}", cur.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        let meta = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!("拒绝跟随符号链接：{}", p.display()));
        }
        if meta.is_dir() {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if is_image_material_dir(cur, root, name) {
                continue;
            }
            collect_files(root, &p, out)?;
        } else if meta.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

/// 复制软件主体到 escort 目录并生成逐文件哈希清单。
pub fn copy_escort(source: &Path, escort_dir: &Path) -> Result<Vec<FileHash>, String> {
    if !source.is_dir() {
        return Err(format!("软件目录不存在：{}", source.display()));
    }
    std::fs::create_dir_all(escort_dir)
        .map_err(|e| format!("创建 escort 目录失败：{e}"))?;
    let mut files = Vec::new();
    collect_files(source, source, &mut files)?;
    files.sort();
    let mut manifest = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(source)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('/', "\\");
        let dst = escort_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&f, &dst)
            .map_err(|e| format!("复制 {} → {} 失败：{e}", f.display(), dst.display()))?;
        let src_sha = sha256_file(&f)?;
        let dst_sha = sha256_file(&dst)?;
        if !src_sha.eq_ignore_ascii_case(&dst_sha) {
            return Err(format!("escort 复制后哈希不一致：{rel}"));
        }
        let bytes = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        manifest.push(FileHash {
            rel,
            bytes,
            sha256: dst_sha,
        });
    }
    let manifest_path = escort_dir.join("escort-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    )
    .map_err(|e| format!("写 escort 清单失败：{e}"))?;
    Ok(manifest)
}

/// 校验 escort 目录中每个文件与清单一致。
pub fn verify_escort(escort_dir: &Path, manifest: &[FileHash]) -> Result<(), String> {
    if manifest.is_empty() {
        return Err("escort 清单为空".into());
    }
    for f in manifest {
        let p = escort_dir.join(&f.rel);
        let meta = std::fs::metadata(&p).map_err(|e| format!("escort 文件缺失 {}：{e}", f.rel))?;
        if meta.len() != f.bytes {
            return Err(format!("escort 文件大小不符：{}", f.rel));
        }
        let sha = sha256_file(&p)?;
        if !sha.eq_ignore_ascii_case(&f.sha256) {
            return Err(format!("escort 文件哈希不符：{}", f.rel));
        }
    }
    Ok(())
}

/// 把 escort 拷回目标目录并逐文件校验；全部成功后才允许删除 escort 副本。
pub fn restore_escort(
    escort_dir: &Path,
    target_dir: &Path,
    manifest: &[FileHash],
) -> Result<(), String> {
    verify_escort(escort_dir, manifest)?;
    std::fs::create_dir_all(target_dir).map_err(|e| format!("创建目标目录失败：{e}"))?;
    for f in manifest {
        let src = escort_dir.join(&f.rel);
        let dst = target_dir.join(&f.rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&src, &dst)
            .map_err(|e| format!("拷回 {} 失败：{e}", f.rel))?;
        let sha = sha256_file(&dst)?;
        if !sha.eq_ignore_ascii_case(&f.sha256) {
            return Err(format!("拷回后哈希校验失败：{}", f.rel));
        }
    }
    Ok(())
}

/// 只有在校验全部通过后才允许删除 escort 目录。
pub fn remove_escort_after_verify(escort_dir: &Path, manifest: &[FileHash]) -> Result<(), String> {
    verify_escort(escort_dir, manifest)?;
    std::fs::remove_dir_all(escort_dir).map_err(|e| format!("删除 escort 失败：{e}"))
}

/// 清盘脚本：只 clean 指定磁盘，不碰其他盘。
pub fn wipe_script(disk_indices: &[u32]) -> String {
    disk_indices
        .iter()
        .map(|i| format!("select disk {i}\r\nclean\r\n"))
        .collect::<String>()
}

/// 清盘前记录的原分区布局（用于清盘后按原布局重建分区与文件系统，再拷回 escort）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartLayout {
    pub size_mb: u64,
    pub fs: String,
    pub letter: Option<char>,
    pub label: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiskLayout {
    pub disk_index: u32,
    pub partitions: Vec<PartLayout>,
}

/// 从磁盘信息提取可重建的分区布局（只取普通数据分区；EFI/MSR/恢复分区不在护航清盘范围）。
pub fn capture_layout(disk: &DiskInfo) -> DiskLayout {
    let mut partitions = Vec::new();
    for p in &disk.parts {
        if !is_wipeable_windows_data_partition(p) {
            continue;
        }
        let size_mb = (p.size / (1024 * 1024)).max(1);
        let fs = p
            .fs
            .clone()
            .filter(|s| s.eq_ignore_ascii_case("ntfs") || s.eq_ignore_ascii_case("exfat"))
            .unwrap_or_else(|| "ntfs".into());
        partitions.push(PartLayout {
            size_mb,
            fs,
            letter: p.letter,
            label: p.label.clone().unwrap_or_default(),
        });
    }
    DiskLayout {
        disk_index: disk.index,
        partitions,
    }
}

/// 清盘成功后按原布局重建分区与文件系统（只操作已确认清盘的目标磁盘）。
pub fn rebuild_layout_script(layout: &DiskLayout) -> String {
    let mut s = format!("select disk {}\r\n", layout.disk_index);
    for p in &layout.partitions {
        let fs = if p.fs.eq_ignore_ascii_case("exfat") {
            "exfat"
        } else {
            "ntfs"
        };
        let label = p.label.trim().replace('"', "");
        s.push_str(&format!(
            "create partition primary size={}\r\n",
            p.size_mb.max(1)
        ));
        s.push_str(&format!("format fs={fs} quick"));
        if !label.is_empty() {
            s.push_str(&format!(" label=\"{label}\""));
        }
        s.push_str("\r\n");
        if let Some(c) = p.letter {
            if c.is_ascii_alphabetic() {
                s.push_str(&format!("assign letter={}\r\n", c.to_ascii_uppercase()));
            }
        }
    }
    s
}

/// 单 C 方案②建 D 的 diskpart 脚本：从 C 末尾压缩并创建紧邻 C 的 NTFS D 分区。
pub fn plan2_create_d_script(target_disk: u32, c_part: u32, size_mb: u64, d_letter: char) -> String {
    format!(
        "select disk {target_disk}\r\nselect partition {c_part}\r\nshrink desired={size_mb}\r\ncreate partition primary\r\nformat fs=ntfs quick label=\"PalingenesisStore\"\r\nassign letter={}\r\n",
        d_letter.to_ascii_uppercase()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::{DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};

    fn part(number: u32, offset: u64, size: u64, letter: Option<char>, fs: &str) -> PartInfo {
        PartInfo {
            offset,
            size,
            kind: PartKind::Data,
            number,
            primary: true,
            letter,
            fs: Some(fs.into()),
            ..Default::default()
        }
    }

    fn disk(index: u32, size: u64, parts: Vec<PartInfo>, removable: bool) -> DiskInfo {
        DiskInfo {
            index,
            model: Some(format!("Disk-{index}")),
            size,
            style: PartStyle::Gpt,
            removable,
            parts,
            ..Default::default()
        }
    }

    #[test]
    fn stable_id_uses_signature_model_size_layout_not_letter() {
        let d = disk(0, 1000, vec![part(1, 0, 500, Some('C'), "NTFS")], false);
        let id = disk_stable_id(&d, Some(0x1234abcd));
        assert!(id.contains("sig=1234abcd"));
        assert!(id.contains("model=Disk-0"));
        assert!(id.contains("size=1000"));
        assert!(id.contains("parts=0:500"));
        assert!(disk_matches_stable_id(&d, Some(0x1234abcd), &id));
        // 盘符变了不影响稳定标识
        let mut d2 = d.clone();
        d2.parts[0].letter = Some('E');
        assert!(disk_matches_stable_id(&d2, Some(0x1234abcd), &id));
        // 签名变了不匹配
        assert!(!disk_matches_stable_id(&d, Some(0x1234abce), &id));
        // 容量变了不匹配
        let mut d3 = d.clone();
        d3.size = 2000;
        assert!(!disk_matches_stable_id(&d3, Some(0x1234abcd), &id));
        assert!(!disk_matches_stable_id(&d, Some(0x1234abcd), ""));
    }

    #[test]
    fn g9_selection_skips_protected_removable_and_mismatched_ids() {
        let target = disk(0, 1000, vec![part(1, 0, 500, Some('C'), "NTFS")], false);
        let data = disk(1, 1000, vec![part(1, 0, 1000, Some('D'), "NTFS")], false);
        let usb = disk(2, 500, vec![part(1, 0, 500, Some('E'), "FAT32")], true);
        let store = disk(3, 1000, vec![part(1, 0, 1000, Some('F'), "NTFS")], false);
        let snap = Snapshot {
            disks: vec![target, data, usb, store],
            ..Default::default()
        };
        let sigs = |i: u32| Some(0x1000 + i);
        let protected = protected_disk_indices(&snap, 0, &['C', 'F']);
        assert!(protected.contains(&0));
        assert!(protected.contains(&2));
        assert!(protected.contains(&3));
        assert!(!protected.contains(&1));
        let ids = vec![
            disk_stable_id(&snap.disks[1], Some(0x1001)),
            disk_stable_id(&snap.disks[2], Some(0x1002)),
            disk_stable_id(&snap.disks[3], Some(0x1003)),
            "sig=deadbeef;model=Gone;size=1;parts=".to_string(),
        ];
        let sel = select_g9_targets(&snap, &ids, &protected, &sigs);
        assert_eq!(sel.selected.len(), 1);
        assert_eq!(sel.selected[0].index, 1);
        assert_eq!(sel.skipped.len(), 3);
        assert!(sel.skipped.iter().any(|s| s.reason.contains("不匹配")));
        assert!(sel.skipped.iter().any(|s| s.reason.contains("受保护")));
        assert_eq!(g9_wipe_script(1), "select disk 1\r\nclean\r\n");
    }

    #[test]
    fn single_c_plan2_preflight_checks_all_conditions() {
        let ok = SingleCInput {
            fs: Some("NTFS".into()),
            dynamic: false,
            bitlocker: Some(false),
            gpt: true,
            mbr_primary_used: 0,
            free_bytes: 20 * 1024 * 1024 * 1024,
            image_bytes: 5 * 1024 * 1024 * 1024,
            payload_bytes: 2 * 1024 * 1024 * 1024,
        };
        let need = check_single_c_plan2(&ok).unwrap();
        assert!(need >= 8 * 1024 * 1024 * 1024);
        let mut bad = ok.clone();
        bad.fs = Some("FAT32".into());
        assert!(check_single_c_plan2(&bad).unwrap_err().contains("NTFS"));
        let mut bad = ok.clone();
        bad.dynamic = true;
        assert!(check_single_c_plan2(&bad).unwrap_err().contains("动态"));
        let mut bad = ok.clone();
        bad.bitlocker = Some(true);
        assert!(check_single_c_plan2(&bad).unwrap_err().contains("BitLocker"));
        let mut bad = ok.clone();
        bad.gpt = false;
        bad.mbr_primary_used = 4;
        assert!(check_single_c_plan2(&bad).unwrap_err().contains("MBR"));
        let mut bad = ok.clone();
        bad.free_bytes = 1024;
        assert!(check_single_c_plan2(&bad).unwrap_err().contains("空间"));
    }

    #[test]
    fn merge_d_requires_adjacency_same_disk_and_protection() {
        let d = DiskInfo {
            index: 0,
            model: Some("m".into()),
            size: 3000,
            style: PartStyle::Gpt,
            parts: vec![
                part(1, 0, 1000, Some('C'), "NTFS"),
                part(2, 1000, 2000, Some('D'), "NTFS"),
            ],
            ..Default::default()
        };
        let disks = vec![d.clone()];
        assert!(check_merge_d(&disks, 0, 1, 0, 2, &[]).is_ok());
        assert!(check_merge_d(&disks, 0, 1, 1, 2, &[]).is_err());
        assert!(check_merge_d(&disks, 0, 1, 0, 2, &[0]).is_err());
        // 不相邻
        let mut gap = d.clone();
        gap.parts[1].offset = 1500;
        assert!(check_merge_d(&[gap], 0, 1, 0, 2, &[])
            .unwrap_err()
            .contains("不相邻"));
        // D 不是 NTFS
        let mut fat = d.clone();
        fat.parts[1].fs = Some("FAT32".into());
        assert!(check_merge_d(&[fat], 0, 1, 0, 2, &[]).is_err());
    }

    #[test]
    fn escort_copy_verify_restore_and_remove() {
        let base = std::env::temp_dir().join(format!(
            "pal-escort-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src = base.join("src");
        std::fs::create_dir_all(src.join("Tools")).unwrap();
        std::fs::create_dir_all(src.join("ISO")).unwrap();
        std::fs::create_dir_all(src.join("PE")).unwrap();
        std::fs::write(src.join("palingenesis.exe"), b"exe-bytes").unwrap();
        std::fs::write(src.join("Tools").join("wimlib.exe"), b"tool").unwrap();
        // 软件目录里的 ISO / PE 安装介质不随护航拷回，确保清盘后原盘不会看起来没被格式化。
        std::fs::write(src.join("ISO").join("win10.iso"), b"iso").unwrap();
        std::fs::write(src.join("PE").join("pe.wim"), b"pe").unwrap();
        let escort = base.join("escort");
        let manifest = copy_escort(&src, &escort).unwrap();
        assert_eq!(manifest.len(), 2);
        assert!(!escort.join("ISO").exists());
        assert!(!escort.join("PE").exists());
        verify_escort(&escort, &manifest).unwrap();
        // 目标盘重建后拷回
        let target = base.join("restored");
        restore_escort(&escort, &target, &manifest).unwrap();
        assert_eq!(std::fs::read(target.join("palingenesis.exe")).unwrap(), b"exe-bytes");
        assert_eq!(
            std::fs::read(target.join("Tools").join("wimlib.exe")).unwrap(),
            b"tool"
        );
        // 篡改后不得删除 escort
        std::fs::write(escort.join("palingenesis.exe"), b"tampered").unwrap();
        assert!(remove_escort_after_verify(&escort, &manifest).is_err());
        assert!(escort.exists());
        // 恢复正确后校验通过才删
        std::fs::write(escort.join("palingenesis.exe"), b"exe-bytes").unwrap();
        remove_escort_after_verify(&escort, &manifest).unwrap();
        assert!(!escort.exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn escort_preflight_aborts_before_wipe() {
        assert!(check_escort_preflight(1000, 10000, false, false, false).is_err());
        let need = check_escort_preflight(1000, 1000 * 1024 * 1024, false, false, false).unwrap();
        assert!(need >= 2000);
        assert!(check_escort_preflight(1000, 1000 * 1024 * 1024, true, false, false)
            .unwrap_err()
            .contains("BitLocker"));
        assert!(check_escort_preflight(1000, 1000 * 1024 * 1024, false, true, false)
            .unwrap_err()
            .contains("只读"));
        assert!(check_escort_preflight(1000, 1000 * 1024 * 1024, false, false, true)
            .unwrap_err()
            .contains("占用"));
    }

    #[test]
    fn escort_rebuild_layout_and_plan2_create_scripts() {
        let d = DiskInfo {
            index: 1,
            model: Some("m".into()),
            size: 4000,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    kind: PartKind::Esp,
                    number: 1,
                    offset: 0,
                    size: 100 * 1024 * 1024,
                    ..Default::default()
                },
                part(2, 100 * 1024 * 1024, 2000 * 1024 * 1024, Some('E'), "NTFS"),
            ],
            ..Default::default()
        };
        let layout = capture_layout(&d);
        assert_eq!(layout.disk_index, 1);
        assert_eq!(layout.partitions.len(), 1, "EFI/恢复分区不进入护航重建布局");
        assert_eq!(layout.partitions[0].size_mb, 2000);
        let script = rebuild_layout_script(&layout);
        assert!(script.contains("select disk 1"));
        assert!(script.contains("create partition primary size=2000"));
        assert!(script.contains("format fs=ntfs quick"));
        assert!(script.contains("assign letter=E"));
        let create = plan2_create_d_script(0, 3, 12288, 'd');
        assert!(create.contains("select disk 0"));
        assert!(create.contains("select partition 3"));
        assert!(create.contains("shrink desired=12288"));
        assert!(create.contains("format fs=ntfs quick"));
        assert!(create.contains("assign letter=D"));

        // 完整预检：C 盘 NTFS、GPT、空间足够 → 返回 D 大小与建 D 脚本
        let target = DiskInfo {
            index: 0,
            model: Some("m".into()),
            size: 100 * 1024 * 1024 * 1024,
            style: PartStyle::Gpt,
            parts: vec![PartInfo {
                offset: 0,
                size: 100 * 1024 * 1024 * 1024,
                kind: PartKind::System,
                number: 3,
                primary: true,
                current: true,
                fs: Some("NTFS".into()),
                free: Some(40 * 1024 * 1024 * 1024),
                bitlocker: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        let plan = plan2_from_target(
            &target,
            &target.parts[0],
            5 * 1024 * 1024 * 1024,
            1024 * 1024 * 1024,
            'D',
        )
        .unwrap();
        assert_eq!(plan.need_bytes, 7 * 1024 * 1024 * 1024);
        assert!(plan.script.contains("select partition 3"));
        assert!(plan.script.contains(&format!("shrink desired={}", plan.d_size_mb)));
        // BitLocker 锁定/空间不足 → 预检失败，回退提示
        let mut enc = target.clone();
        enc.parts[0].bitlocker = Some(true);
        assert!(plan2_from_target(&enc, &enc.parts[0], 1024, 1024, 'D')
            .unwrap_err()
            .contains("BitLocker"));
        let mut small = target.clone();
        small.parts[0].free = Some(1024);
        assert!(plan2_from_target(&small, &small.parts[0], 5 << 30, 1 << 30, 'D').is_err());
    }

    #[test]
    fn wipe_script_only_touches_requested_disks() {
        let s = wipe_script(&[1, 3]);
        assert!(s.contains("select disk 1\r\nclean"));
        assert!(s.contains("select disk 3\r\nclean"));
        assert!(!s.contains("select disk 0"));
        assert!(!s.contains("select disk 2"));
    }

    #[test]
    fn target_disk_extra_partitions_exclude_protected_and_system_parts() {
        let disk = DiskInfo {
            index: 0,
            model: Some("System".into()),
            size: 2000,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    number: 1,
                    offset: 0,
                    size: 100,
                    kind: PartKind::Esp,
                    ..Default::default()
                },
                PartInfo {
                    number: 2,
                    offset: 100,
                    size: 800,
                    kind: PartKind::System,
                    letter: Some('C'),
                    current: true,
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                PartInfo {
                    number: 3,
                    offset: 900,
                    size: 1000,
                    kind: PartKind::Data,
                    letter: Some('D'),
                    label: Some("新加卷".into()),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let snap = Snapshot {
            disks: vec![disk],
            ..Default::default()
        };
        let extras = extra_partitions_on_target_disk(&snap, 0, Some(100), Some('C'), Some('C'));
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].number, 3);
        assert_eq!(extras[0].letter, Some('D'));
        let script = target_extra_partitions_wipe_script(0, &extras);
        assert!(script.contains("select disk 0\r\nselect partition 3\r\nformat fs=ntfs quick"));
        assert!(script.contains("label=\"新加卷\""));
        assert!(!script.contains("select partition 2"));
        assert!(!script.contains("select partition 1"));
    }

    #[test]
    fn foreign_os_partitions_and_disks_are_protected() {
        let target = DiskInfo {
            index: 0,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    number: 1,
                    offset: 0,
                    size: 100,
                    kind: PartKind::Esp,
                    ..Default::default()
                },
                PartInfo {
                    number: 2,
                    offset: 100,
                    size: 800,
                    kind: PartKind::System,
                    letter: Some('C'),
                    current: true,
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                PartInfo {
                    number: 3,
                    offset: 900,
                    size: 500,
                    kind: PartKind::Data,
                    letter: Some('D'),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                // Linux 分区（GPT Linux filesystem data -> PartKind::Other + foreign）
                PartInfo {
                    number: 4,
                    offset: 1400,
                    size: 200,
                    kind: PartKind::Other,
                    foreign: true,
                    letter: Some('E'),
                    fs: Some("ext4".into()),
                    ..Default::default()
                },
                // 类型伪装成 Windows Basic Data、但文件系统不是 Windows 的，也不能格式化。
                PartInfo {
                    number: 5,
                    offset: 1600,
                    size: 200,
                    kind: PartKind::Data,
                    letter: Some('F'),
                    fs: Some("btrfs".into()),
                    ..Default::default()
                },
                // 无盘符隐藏分区、活动引导分区、已有 Windows 安装分区都不能格式化。
                PartInfo {
                    number: 6,
                    offset: 1800,
                    size: 100,
                    kind: PartKind::Data,
                    letter: None,
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                PartInfo {
                    number: 7,
                    offset: 1900,
                    size: 100,
                    kind: PartKind::Data,
                    active: true,
                    letter: Some('H'),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                PartInfo {
                    number: 8,
                    offset: 2000,
                    size: 100,
                    kind: PartKind::Data,
                    has_windows: true,
                    letter: Some('I'),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let linux_disk = DiskInfo {
            index: 1,
            style: PartStyle::Gpt,
            parts: vec![PartInfo {
                number: 1,
                offset: 0,
                size: 1000,
                kind: PartKind::Other,
                foreign: true,
                label: Some("Linux".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let data_disk = DiskInfo {
            index: 2,
            size: 1000,
            style: PartStyle::Gpt,
            parts: vec![PartInfo {
                number: 1,
                offset: 0,
                size: 1000,
                kind: PartKind::Data,
                letter: Some('G'),
                fs: Some("NTFS".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let usb_disk = DiskInfo {
            index: 3,
            size: 1000,
            style: PartStyle::Gpt,
            bus: BusKind::Usb,
            parts: data_disk.parts.clone(),
            ..Default::default()
        };
        let snap = Snapshot {
            disks: vec![
                target.clone(),
                linux_disk.clone(),
                data_disk.clone(),
                usb_disk.clone(),
            ],
            ..Default::default()
        };
        let extras = extra_partitions_on_target_disk(&snap, 0, Some(100), Some('C'), Some('C'));
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].number, 3);
        assert!(disk_protected_from_full_wipe(&linux_disk));
        assert!(!disk_protected_from_full_wipe(&data_disk));
        assert!(disk_protected_from_full_wipe(&usb_disk));
        assert!(disk_protected_from_full_wipe(&target));
        assert_eq!(capture_layout(&target).partitions.len(), 1);
        assert_eq!(capture_layout(&target).partitions[0].letter, Some('D'));
        let protected = protected_disk_indices(&snap, 0, &['C']);
        assert!(protected.contains(&0));
        assert!(protected.contains(&1));
        assert!(!protected.contains(&2));
        assert!(protected.contains(&3));
        // 只有明确盘符、普通 Microsoft Basic Data、Windows 文件系统的 DATA 分区可清。
        assert!(is_wipeable_windows_data_partition(
            &data_disk.parts[0]
        ));
        let mut hidden = data_disk.parts[0].clone();
        hidden.letter = None;
        assert!(!is_wipeable_windows_data_partition(&hidden));
        let mut boot = data_disk.parts[0].clone();
        boot.active = true;
        assert!(!is_wipeable_windows_data_partition(&boot));
        let mut old_win = data_disk.parts[0].clone();
        old_win.has_windows = true;
        assert!(!is_wipeable_windows_data_partition(&old_win));
        let mut locked = data_disk.parts[0].clone();
        locked.locked = true;
        assert!(!is_wipeable_windows_data_partition(&locked));

        // 数据盘带隐藏 MSR + NTFS 数据分区时，整盘可以清空重建（MSR 随整盘 clean 移除）。
        let msr_data_disk = DiskInfo {
            index: 4,
            size: 1000,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    number: 1,
                    offset: 0,
                    size: 16,
                    kind: PartKind::Msr,
                    ..Default::default()
                },
                PartInfo {
                    number: 2,
                    offset: 100,
                    size: 900,
                    kind: PartKind::Data,
                    letter: Some('H'),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(!disk_protected_from_full_wipe(&msr_data_disk));
        assert_eq!(capture_layout(&msr_data_disk).partitions.len(), 1);
        // 目标盘上的 MSR 仍然不会被原地格式化。
        let msr = PartInfo {
            number: 2,
            offset: 100,
            size: 16,
            kind: PartKind::Msr,
            ..Default::default()
        };
        assert!(!is_wipeable_windows_data_partition(&msr));
        assert!(!partition_extra_wipe_protection_reasons(&msr, None, Some('C'), Some('C'))
            .is_empty());
    }
}
