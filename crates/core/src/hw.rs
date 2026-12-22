//! 硬件信息探测（M1 / M2）：系统 / 固件 / 内存 / 磁盘 / 分区 / 卷 / BitLocker。
//!
//! 设计约束（见 `docs/design/HARDWARE-DATA-SPEC.md`）：
//! - 纯数据 + Win32 调用，不依赖 UI；所有字段 `Option`，读不到就是 `None`，**绝不填 0 或猜值**。
//! - 需要管理员（release 已内嵌 requireAdministrator）；debug 未提权时磁盘类字段必然为 `None`。
//! - 不做 WMI / COM；可选 DLL（tbs / fveapi）一律 `LoadLibraryW` + `GetProcAddress` 动态加载，
//!   **绝不进导入表**，PE / 精简系统缺 DLL 时不崩。

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
    ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_READ, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW,
    GetDriveTypeW, GetFileAttributesW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    GetLogicalDrives, GetVolumeInformationW, GetVolumePathNamesForVolumeNameW, ReadFile,
    SetFilePointerEx, VerQueryValueW, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_READ,
    FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
    DEVICE_SEEK_PENALTY_DESCRIPTOR, DRIVE_LAYOUT_INFORMATION_EX, GET_LENGTH_INFORMATION,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_QUERY_PROPERTY,
    PARTITION_INFORMATION_EX, PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegLoadKeyW, RegOpenKeyExW, RegQueryValueExW, RegUnLoadKeyW, HKEY,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ,
};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, RelationProcessorCore, MEMORYSTATUSEX,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};
use windows::Win32::System::WindowsProgramming::GetFirmwareEnvironmentVariableW;
use windows::Win32::System::IO::DeviceIoControl;

// ---------------------------------------------------------------- 数据模型

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmKind {
    Uefi,
    Bios,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BusKind {
    Nvme,
    Sata,
    Usb,
    Virtual,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Media {
    Ssd,
    Hdd,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartStyle {
    Gpt,
    Mbr,
    Raw,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartKind {
    /// EFI 系统分区
    Esp,
    /// Microsoft 保留分区
    Msr,
    /// 当前运行系统所在分区
    System,
    /// 普通数据分区
    Data,
    /// 恢复分区(WinRE)
    Recovery,
    /// 其他/未知
    #[default]
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct OsInfo {
    pub product: Option<String>,
    pub edition: Option<String>,
    pub display_version: Option<String>,
    pub build: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FirmwareInfo {
    pub kind: Option<FirmKind>,
    pub secure_boot: Option<bool>,
    pub bios_vendor: Option<String>,
    pub bios_version: Option<String>,
    pub tpm: Option<String>,
}

/// 处理器静态身份（SMBIOS Type 4）；不读实时频率 / 温度 / 占用率。
#[derive(Debug, Clone, Default)]
pub struct CpuInfo {
    pub manufacturer: Option<String>,
    pub brand: Option<String>,
    /// 所有已安装插槽的核心合计；未知 = None。
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    /// SMBIOS Max Speed（MHz），不是当前频率。
    pub max_speed_mhz: Option<u32>,
    /// Windows 注册表 `CentralProcessor\0\~MHz`：系统标称 / 报告频率（与 WMI MaxClockSpeed 同源），
    /// 不是实时频率。虚拟机里 SMBIOS Max Speed 可能与这个值不一致，界面优先显示本字段。
    pub clock_mhz: Option<u32>,
}

/// 主板身份（SMBIOS Type 2）。
#[derive(Debug, Clone, Default)]
pub struct BoardInfo {
    pub manufacturer: Option<String>,
    pub product: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryModule {
    pub bytes: u64,
    pub kind: Option<String>,
    pub speed_mts: Option<u32>,
    /// true = 取的是 SMBIOS `Speed`（最高频率），`Configured Memory Speed` 缺失
    pub speed_is_max: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryInfo {
    /// SMBIOS Type 17 求和（已装容量）；SMBIOS 为空时为 `None`
    pub installed: Option<u64>,
    /// `GlobalMemoryStatusEx` 的物理内存总量（SMBIOS 为空时的兜底）
    pub phys_total: Option<u64>,
    /// `GlobalMemoryStatusEx` 的当前可用物理内存
    pub available: Option<u64>,
    pub modules: Vec<MemoryModule>,
    /// SMBIOS 内存条为空且固件厂商是虚拟机 → 界面上标注"虚拟机"
    pub is_vm: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PartInfo {
    pub offset: u64,
    pub size: u64,
    pub kind: PartKind,
    /// 分区序号：与 diskpart 的 `select partition <n>` 一致（MBR 主分区 1..4、逻辑分区 5+；GPT 为 GPT 分区号）。
    pub number: u32,
    /// MBR 主分区；GPT 分区恒为 true。逻辑分区不能标 active，因此不能作为 Win7 的安装目标。
    pub primary: bool,
    /// MBR 分区表活动位（0x80）；GPT 恒为 false。
    pub active: bool,
    pub letter: Option<char>,
    pub label: Option<String>,
    pub fs: Option<String>,
    pub free: Option<u64>,
    pub total: Option<u64>,
    /// BitLocker：`Some(false)` = 未加密，`Some(true)` = 已加密；读不到 = `None`（界面 `—`，不猜）
    pub bitlocker: Option<bool>,
    /// 已加密且卷不可读（可用 / 文件系统都取不到）
    pub locked: bool,
    pub current: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DiskInfo {
    pub index: u32,
    pub model: Option<String>,
    pub size: u64,
    pub style: PartStyle,
    pub bus: BusKind,
    pub media: Media,
    pub removable: bool,
    pub parts: Vec<PartInfo>,
    pub unallocated: u64,
    pub layout_failed: bool,
    /// 动态磁盘 / LDM（MBR 0x42 或 GPT LDM 元数据分区）——不支持当安装目标。
    pub dynamic: bool,
    /// MBR：首扇区有 55AA 且 0..440 不是全零（有可用的引导代码）。GPT 恒为 true。
    pub boot_code_ok: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub os: OsInfo,
    pub firmware: FirmwareInfo,
    pub cpu: CpuInfo,
    pub board: BoardInfo,
    pub memory: MemoryInfo,
    pub disks: Vec<DiskInfo>,
    /// 有盘存在但读不出来（非"没有更多盘"）的块数，统计卡末尾标注
    pub unidentified: usize,
    /// 逻辑卷（盘符）数量：一块盘都枚举不到时按卷统计
    pub volume_count: usize,
    pub diag: Vec<String>,
}

impl Snapshot {
    /// 磁盘总容量 / 按介质计数,给统计卡用。
    pub fn disk_totals(&self) -> (u64, usize, usize, usize) {
        let total: u64 = self.disks.iter().map(|d| d.size).sum();
        let ssd = self.disks.iter().filter(|d| d.media == Media::Ssd).count();
        let hdd = self.disks.iter().filter(|d| d.media == Media::Hdd).count();
        (total, self.disks.len(), ssd, hdd)
    }

    pub fn current_disk(&self) -> Option<&DiskInfo> {
        self.disks
            .iter()
            .find(|d| d.parts.iter().any(|p| p.current))
    }

    /// 纯文本转储(`--hw-dump` 用,便于与 Get-Disk 对照)。
    pub fn dump(&self) -> String {
        let mut s = String::new();
        s.push_str("== OS ==\n");
        s.push_str(&format!(
            "  product={:?} edition={:?} display={:?} build={:?}\n",
            self.os.product, self.os.edition, self.os.display_version, self.os.build
        ));
        s.push_str("== FIRMWARE ==\n");
        s.push_str(&format!(
            "  kind={:?} secure_boot={:?} bios={:?} version={:?} tpm={:?}\n",
            self.firmware.kind,
            self.firmware.secure_boot,
            self.firmware.bios_vendor,
            self.firmware.bios_version,
            self.firmware.tpm
        ));
        s.push_str("== BOARD ==\n");
        s.push_str(&format!(
            "  manufacturer={:?} product={:?}\n",
            self.board.manufacturer, self.board.product
        ));
        s.push_str("== CPU ==\n");
        s.push_str(&format!(
            "  manufacturer={:?} brand={:?} cores={:?} threads={:?} max_mhz={:?} clock_mhz={:?}\n",
            self.cpu.manufacturer,
            self.cpu.brand,
            self.cpu.cores,
            self.cpu.threads,
            self.cpu.max_speed_mhz,
            self.cpu.clock_mhz
        ));
        let m = &self.memory;
        s.push_str(&format!(
            "== MEMORY ==\n  installed={:?} phys_total={:?} available={:?} vm={} modules={}\n",
            m.installed.map(gib_text),
            m.phys_total.map(gib_text),
            m.available.map(gib_text),
            m.is_vm,
            m.modules.len()
        ));
        for mo in &m.modules {
            s.push_str(&format!(
                "    {} {:?} {:?}MT/s{}\n",
                gib_text(mo.bytes),
                mo.kind,
                mo.speed_mts,
                if mo.speed_is_max { " (max)" } else { "" }
            ));
        }
        s.push_str(&format!(
            "  unidentified={} volume_count={}\n",
            self.unidentified, self.volume_count
        ));
        s.push_str("== DISKS ==\n");
        for d in &self.disks {
            s.push_str(&format!(
                "  disk {}: model={:?} size={} style={:?} bus={:?} media={:?} rem={} unalloc={} layout_failed={} dynamic={} mbr_boot={}\n",
                d.index,
                d.model,
                gib_text(d.size),
                d.style,
                d.bus,
                d.media,
                d.removable,
                gib_text(d.unallocated),
                d.layout_failed,
                d.dynamic,
                d.boot_code_ok
            ));
            for p in &d.parts {
                s.push_str(&format!(
                    "    part #{} off={} size={} kind={:?} primary={} active={} letter={:?} label={:?} fs={:?} free={:?} total={:?} cur={} bl={:?} locked={}\n",
                    p.number,
                    p.offset,
                    gib_text(p.size),
                    p.kind,
                    p.primary,
                    p.active,
                    p.letter,
                    p.label,
                    p.fs,
                    p.free.map(gib_text),
                    p.total.map(gib_text),
                    p.current,
                    p.bitlocker,
                    p.locked
                ));
            }
        }
        if !self.diag.is_empty() {
            s.push_str("== DIAG ==\n");
            for d in &self.diag {
                s.push_str(&format!("  - {d}\n"));
            }
        }
        s
    }
}

fn gib_text(b: u64) -> String {
    format!("{:.1}G", b as f64 / (1024.0 * 1024.0 * 1024.0))
}

// ---------------------------------------------------------------- 入口

/// 只枚举磁盘（不探系统 / 内存 / 固件），供 PE 写入页轮询用。
pub fn probe_disks_only() -> (Vec<DiskInfo>, usize, Vec<String>) {
    let mut diag = Vec::new();
    let vols = enum_volumes(&mut diag);
    let (disks, unidentified, d2) = probe_disks(&vols);
    diag.extend(d2);
    (disks, unidentified, diag)
}

pub fn probe() -> Snapshot {
    let mut snap = Snapshot::default();
    // 卷先枚举：系统盘判定（含 PE 下找已装系统）与磁盘挂载都依赖它
    let vols = enum_volumes(&mut snap.diag);
    snap.os = probe_os(&vols, &mut snap.diag);
    // SMBIOS 只向固件读取一次：内存条（Type 17）、BIOS（Type 0）、主板/CPU（Type 2/4）
    // 共用同一份由 SMBiosData 持有原始字节的表。各解析函数只输出拥有所有权的 String/数值，
    // 借用的设备结构不会离开本作用域；读取失败时由 probe_memory 记录原有诊断。
    let smbios = smbioslib::table_load_from_device().ok();
    snap.memory = probe_memory(&mut snap.diag, smbios.as_ref());
    snap.firmware = probe_firmware(&mut snap.diag, smbios.as_ref());
    probe_board_cpu(smbios.as_ref(), &mut snap.board, &mut snap.cpu);
    let (disks, unidentified, diag) = probe_disks(&vols);
    snap.disks = disks;
    snap.unidentified = unidentified;
    snap.volume_count = logical_volume_count();
    snap.diag.extend(diag);
    // SMBIOS 读到 BIOS 厂商后再判虚拟机
    if let Some(v) = &snap.firmware.bios_vendor {
        let v = v.to_ascii_lowercase();
        snap.memory.is_vm = [
            "hyper-v",
            "vmware",
            "virtualbox",
            "innotek",
            "qemu",
            "bochs",
            "parallels",
        ]
        .iter()
        .any(|k| v.contains(k));
    }
    snap
}

// ---------------------------------------------------------------- 系统

fn probe_os(vols: &[Vol], diag: &mut Vec<String>) -> OsInfo {
    // PE 里 os_info / 注册表读到的是 PE 自己；改读盘上已装系统
    if crate::env::is_winpe() {
        if let Some(info) = installed_os(vols, diag) {
            return info;
        }
        diag.push("OS: PE 下读不到已装系统，显示的是当前 PE 的版本".into());
    }
    let mut info = OsInfo::default();
    let o = os_info::get();
    let ver = o.version().to_string();
    if let Some(b) = ver.split('.').nth(2) {
        info.build = Some(b.to_string());
    }
    if let Some(ed) = o.edition() {
        info.edition = edition_cn(ed);
    }
    // 产品名 + DisplayVersion 走注册表(DisplayVersion 不在 os_info 覆盖范围)
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let product = reg_string(key, "ProductName");
    let build_num = reg_string(key, "CurrentBuildNumber")
        .or_else(|| reg_string(key, "CurrentBuild"))
        .and_then(|s| s.parse::<u32>().ok());
    info.product = match (&product, build_num) {
        (Some(p), Some(b)) if b >= 22000 => Some(p.replace("Windows 10", "Windows 11")),
        (Some(p), _) => Some(p.clone()),
        (None, _) => None,
    };
    if info.build.is_none() {
        info.build = reg_string(key, "CurrentBuild").or_else(|| build_num.map(|b| b.to_string()));
    }
    info.display_version = reg_string(key, "DisplayVersion")
        .or_else(|| reg_string(key, "ReleaseId"))
        .or_else(|| reg_string(key, "CurrentVersion"));
    if info.edition.is_none() {
        if let Some(ed) = reg_string(key, "EditionID") {
            info.edition = edition_cn(&ed);
        }
    }
    if info.product.is_none() {
        diag.push("OS: 读不到 ProductName".into());
    }
    info
}

/// PE 下读「盘上已装系统」：`ntoskrnl.exe` 文件版本拿 Build，离线 `SOFTWARE` hive 补产品名/版本。
/// 只在 PE 调用（hive 处于离线状态才能加载）；失败返回 `None`，绝不猜。
fn installed_os(vols: &[Vol], diag: &mut Vec<String>) -> Option<OsInfo> {
    let root = vols.iter().find(|v| v.has_windows)?;
    let mut info = OsInfo::default();
    if let Some(b) = file_build(&format!("{}Windows\\System32\\ntoskrnl.exe", root.name)) {
        info.build = Some(b.to_string());
    }

    // 离线 SOFTWARE hive：读取需备份/还原特权（PE 下通常已是 SYSTEM）。
    // 使用统一的启用实现并记录失败，不再静默忽略。
    if let Err(e) = crate::enable_privileges(&["SeRestorePrivilege", "SeBackupPrivilege"]) {
        diag.push(format!("OS: 启用离线 hive 读取特权失败：{e}"));
    }
    let hive = to_wide(&format!("{}Windows\\System32\\config\\SOFTWARE", root.name));
    let sub = to_wide("PalingenesisOffline");
    let loaded = unsafe {
        RegLoadKeyW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub.as_ptr()),
            PCWSTR(hive.as_ptr()),
        )
    };
    if loaded == ERROR_SUCCESS {
        let base = r"PalingenesisOffline\Microsoft\Windows NT\CurrentVersion";
        info.product = reg_string(base, "ProductName");
        if let Some(ed) = reg_string(base, "EditionID") {
            info.edition = edition_cn(&ed);
        }
        info.display_version =
            reg_string(base, "DisplayVersion").or_else(|| reg_string(base, "ReleaseId"));
        if info.build.is_none() {
            info.build =
                reg_string(base, "CurrentBuildNumber").or_else(|| reg_string(base, "CurrentBuild"));
        }
        let _ = unsafe { RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(sub.as_ptr())) };
    } else {
        diag.push("OS: 离线系统注册表加载失败（只显示已装 Build）".into());
    }

    // 产品名仍缺 → 按 Build 推断（与 #1 降级口径一致）
    if info.product.is_none() {
        if let Some(b) = info.build.as_deref().and_then(|b| b.parse::<u32>().ok()) {
            let name = if b >= 22000 {
                "Windows 11"
            } else if b >= 10240 {
                "Windows 10"
            } else {
                "Windows"
            };
            info.product = Some(name.to_string());
        }
    }
    if info.build.is_none() && info.product.is_none() {
        None
    } else {
        Some(info)
    }
}

/// 读 PE 文件版本里的 Build 号（`VS_FIXEDFILEINFO.dwFileVersionLS` 高 16 位）。
fn file_build(path: &str) -> Option<u32> {
    let w = to_wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(
            PCWSTR(w.as_ptr()),
            0,
            size,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
        )
        .ok()?;
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root = to_wide("\\");
        if !VerQueryValueW(
            buf.as_ptr() as *const std::ffi::c_void,
            PCWSTR(root.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            || ptr.is_null()
            || len < 16
        {
            return None;
        }
        // dwSignature / dwStrucVersion / dwFileVersionMS / dwFileVersionLS
        let ls = *(ptr as *const u32).add(3);
        Some(ls >> 16)
    }
}

/// 逻辑卷数量（盘符位图），一块盘都枚举不到时用于「按卷统计」。
fn logical_volume_count() -> usize {
    let mask = unsafe { GetLogicalDrives() };
    mask.count_ones() as usize
}

/// EditionID / os_info 的 edition 串 → 简体中文版本名。
fn edition_cn(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // EditionID 可能是 `ProfessionalWorkstation`，而英文 os_info / 注册表在部分系统上
    // 会给出 `Windows 10 Pro for Workstations` 之类的自然语言串；统一去掉空格和符号后匹配。
    let c: String = raw
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect();
    let v = if c.contains("professionalworkstation")
        || c.contains("professionalforworkstation")
        || c.contains("proforworkstation")
        || c.contains("proworkstation")
    {
        "专业工作站版"
    } else if c.contains("professionaleducation") || c.contains("proeducation") {
        "专业教育版"
    } else if c.contains("enterprise") && c.contains("ltsc") {
        "企业版 LTSC"
    } else if c.contains("enterprise") {
        "企业版"
    } else if c.contains("education") {
        "教育版"
    } else if c.contains("professional") || c.ends_with("pro") || c.contains("windowspro") {
        "专业版"
    } else if c.contains("home") && c.contains("china") {
        "家庭中文版"
    } else if c.contains("home") || c.contains("core") {
        "家庭版"
    } else if c.contains("ultimate") {
        "旗舰版"
    } else if c.contains("starter") {
        "简易版"
    } else {
        return Some(raw.to_string());
    };
    Some(v.to_string())
}

// ---------------------------------------------------------------- 固件

fn probe_firmware(diag: &mut Vec<String>, smbios: Option<&smbioslib::SMBiosData>) -> FirmwareInfo {
    // FirmwareType: kernel32 的 GetFirmwareType 是 Win8+，动态取地址以兼容 Win7
    let kind = get_firmware_type().or_else(|| {
        // 回退：注册表 PEFirmwareType(2=UEFI)；PE 下也存在
        match reg_dword(r"SYSTEM\Setup", "PEFirmwareType") {
            Some(2) => Some(FirmKind::Uefi),
            Some(1) => Some(FirmKind::Bios),
            _ => None,
        }
    });
    if kind.is_none() {
        diag.push("FW: 固件类型读不到".into());
    }
    let (bios_vendor, bios_version) = smbios.map(smbios_bios).unwrap_or((None, None));
    FirmwareInfo {
        kind,
        bios_vendor,
        bios_version,
        secure_boot: probe_secure_boot(diag),
        tpm: probe_tpm(),
    }
}

/// Secure Boot：EFI 变量 `SecureBoot` 优先（需启用 `SeSystemEnvironmentPrivilege`），失败退回注册表。
fn probe_secure_boot(diag: &mut Vec<String>) -> Option<bool> {
    if let Some(v) = efi_secure_boot() {
        return Some(v);
    }
    let v = reg_dword(
        r"SYSTEM\CurrentControlSet\Control\SecureBoot\State",
        "UEFISecureBootEnabled",
    )
    .map(|v| v != 0);
    if v.is_none() {
        diag.push("FW: Secure Boot 读不到（EFI 变量与注册表都失败）".into());
    }
    v
}

/// 读 EFI 全局变量 `SecureBoot`（GUID `{8be4df61-93ca-11d2-aa0d-00e098032b8c}`）。
fn efi_secure_boot() -> Option<bool> {
    if let Err(e) = crate::enable_privilege("SeSystemEnvironmentPrivilege") {
        crate::log::warn("hw", &format!("SecureBoot 特权启用失败：{e}"));
    }
    let name = to_wide("SecureBoot");
    let guid = to_wide("{8be4df61-93ca-11d2-aa0d-00e098032b8c}");
    let mut buf = [0u8; 8];
    let n = unsafe {
        GetFirmwareEnvironmentVariableW(
            PCWSTR(name.as_ptr()),
            PCWSTR(guid.as_ptr()),
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            buf.len() as u32,
        )
    };
    if n == 0 {
        None
    } else {
        Some(buf[0] != 0)
    }
}

/// TPM 版本：`tbs.dll` 动态加载（PE / Win7 无此 DLL 时不进导入表，直接 `None`）。
fn probe_tpm() -> Option<String> {
    #[repr(C)]
    struct DevInfo {
        struct_version: u32,
        tpm_version: u32,
        iface_type: u32,
        imp_revision: u32,
    }
    type FnGet = unsafe extern "system" fn(u32, *mut std::ffi::c_void) -> u32;
    unsafe {
        // P1-22：系统 DLL 用 System32 完整路径，不走裸名 / 当前目录搜索。
        let name = to_wide(&crate::system32("tbs.dll"));
        let h = LoadLibraryW(PCWSTR(name.as_ptr())).ok()?;
        let p = windows::Win32::System::LibraryLoader::GetProcAddress(
            h,
            windows::core::s!("Tbsi_GetDeviceInfo"),
        )?;
        let f: FnGet = std::mem::transmute(p);
        let mut info = DevInfo {
            struct_version: 1,
            tpm_version: 0,
            iface_type: 0,
            imp_revision: 0,
        };
        let rc = f(
            std::mem::size_of::<DevInfo>() as u32,
            &mut info as *mut _ as *mut std::ffi::c_void,
        );
        if rc != 0 {
            return None; // TBS_SUCCESS == 0
        }
        match info.tpm_version {
            1 => Some("1.2".to_string()),
            2 => Some("2.0".to_string()),
            _ => None,
        }
    }
}

fn get_firmware_type() -> Option<FirmKind> {
    type FnGet = unsafe extern "system" fn(*mut i32) -> i32;
    unsafe {
        let k32 = windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!(
            "kernel32.dll"
        ))
        .ok()?;
        let p = windows::Win32::System::LibraryLoader::GetProcAddress(
            k32,
            windows::core::s!("GetFirmwareType"),
        )?;
        let f: FnGet = std::mem::transmute(p);
        let mut t: i32 = 0;
        if f(&mut t) != 0 {
            return match t {
                1 => Some(FirmKind::Bios),
                2 => Some(FirmKind::Uefi),
                _ => None,
            };
        }
    }
    None
}

/// 纯解析：从已加载的 SMBIOS 表取 BIOS 厂商/版本（Type 0）。
fn smbios_bios(data: &smbioslib::SMBiosData) -> (Option<String>, Option<String>) {
    let Some(bios): Option<smbioslib::SMBiosInformation> = data.first() else {
        return (None, None);
    };
    (
        nonempty(bios.vendor().to_string()),
        nonempty(bios.version().to_string()),
    )
}

fn nonempty(s: String) -> Option<String> {
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 只读补充：处理器 / 主板身份。跟内存一样走 SMBIOS，不引入 WMI / COM。
/// 字段缺失就留在 None，不填 0、不猜型号；虚拟机可能只给出泛化名称，也原样保留。
///
/// 核心数 / 线程数例外：不直接信 SMBIOS Type 4，而是用 Windows 当前实际的处理器拓扑
/// （GetLogicalProcessorInformationEx + GetActiveProcessorCount）为准。VMware 等虚拟固件
/// 的 Core Count 可能上报宿主机 / 虚构数值（本机测试的 4 vCPU VM 报 36），只用于拓扑不可用时的校验后备。
fn os_processor_counts() -> Option<(u32, u32)> {
    unsafe {
        let logical = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
        if logical == 0 {
            return None;
        }
        let mut len = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len);
        if len == 0 {
            return None;
        }
        // 按 u64 分配以保证结构体所需的对齐；实际字节数不少于 API 返回的 len。
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let mut returned = len;
        if GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX),
            &mut returned,
        )
        .is_err()
        {
            return None;
        }
        let total = returned as usize;
        let align = std::mem::align_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
        let mut off = 0usize;
        let mut cores = 0u32;
        while off + 8 <= total {
            if !off.is_multiple_of(align) {
                return None;
            }
            let rec = (buf.as_ptr() as *const u8).add(off)
                as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
            let size = (*rec).Size as usize;
            if size < 8 || off + size > total {
                return None;
            }
            if (*rec).Relationship == RelationProcessorCore {
                cores = cores.saturating_add(1);
            }
            off += size;
        }
        if cores == 0 || cores > logical {
            return None;
        }
        Some((cores, logical))
    }
}

/// 拓扑 API 不可用时的后备：SMBIOS 的核数 / 线程数必须落在 Windows 实际逻辑处理器数以内，
/// 否则视为虚拟固件误报，回退到 Windows 的可用逻辑处理器数（按核心显示，不编造线程数）。
fn reconcile_cpu_counts(
    raw_cores: Option<u32>,
    raw_threads: Option<u32>,
    logical: u32,
) -> (Option<u32>, Option<u32>) {
    if logical == 0 {
        return (raw_cores, raw_threads);
    }
    match raw_cores {
        Some(c) if c > 0 && c <= logical => {
            let threads = raw_threads.filter(|t| *t > 0 && *t >= c && *t <= logical);
            (Some(c), threads)
        }
        Some(_) => (Some(logical), None),
        None => match raw_threads {
            Some(t) if t > 0 && t <= logical => (None, Some(t)),
            _ => (Some(logical), None),
        },
    }
}

/// 纯解析：把 SMBIOS 表里的主板身份填入尚未取值的字段（Type 2）。
fn fill_board_identity(data: &smbioslib::SMBiosData, board: &mut BoardInfo) {
    use smbioslib::SMBiosBaseboardInformation;
    let boards: Vec<SMBiosBaseboardInformation> = data.collect();
    for b in &boards {
        if board.product.is_none() {
            board.product = nonempty(b.product().to_string());
        }
        if board.manufacturer.is_none() {
            board.manufacturer = nonempty(b.manufacturer().to_string());
        }
        if board.product.is_some() {
            break;
        }
    }
}

/// 纯解析：填入 CPU 身份/最大频率，并返回 SMBIOS 报告的物理核数/线程数（Type 4）。
/// 这两个计数是否可用由调用方结合 Windows 实际拓扑再判断。
fn fill_cpu_identity(
    data: &smbioslib::SMBiosData,
    cpu: &mut CpuInfo,
) -> (Option<u32>, Option<u32>) {
    use smbioslib::{
        CoreCount, CoreCount2, ProcessorSpeed, SMBiosProcessorInformation, ThreadCount,
        ThreadCount2,
    };
    let cpus: Vec<SMBiosProcessorInformation> = data.collect();
    let (mut cores, mut threads, mut max_mhz) = (0u32, 0u32, 0u32);
    let (mut has_cores, mut has_threads) = (false, false);
    for p in &cpus {
        if cpu.brand.is_none() {
            cpu.brand = nonempty(p.processor_version().to_string());
        }
        if cpu.manufacturer.is_none() {
            cpu.manufacturer = nonempty(p.processor_manufacturer().to_string());
        }
        let c = match p.core_count() {
            Some(CoreCount::Count(v)) => Some(v as u32),
            Some(CoreCount::SeeCoreCount2) => match p.core_count_2() {
                Some(CoreCount2::Count(v)) => Some(v as u32),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = c {
            cores = cores.saturating_add(v);
            has_cores = true;
        }
        let t = match p.thread_count() {
            Some(ThreadCount::Count(v)) => Some(v as u32),
            Some(ThreadCount::SeeThreadCount2) => match p.thread_count_2() {
                Some(ThreadCount2::Count(v)) => Some(v as u32),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = t {
            threads = threads.saturating_add(v);
            has_threads = true;
        }
        if let Some(ProcessorSpeed::MHz(v)) = p.max_speed() {
            max_mhz = max_mhz.max(v as u32);
        }
    }
    let raw_cores = if has_cores { Some(cores) } else { None };
    let raw_threads = if has_threads { Some(threads) } else { None };
    if max_mhz > 0 {
        cpu.max_speed_mhz = Some(max_mhz);
    }
    (raw_cores, raw_threads)
}

fn probe_board_cpu(
    smbios: Option<&smbioslib::SMBiosData>,
    board: &mut BoardInfo,
    cpu: &mut CpuInfo,
) {
    let (raw_cores, raw_threads) = match smbios {
        Some(data) => {
            fill_board_identity(data, board);
            fill_cpu_identity(data, cpu)
        }
        None => (None, None),
    };
    // VM 固件的 Type 4 核心数可能乱报；以 Windows 实际拓扑为准，SMBIOS 仅作后备。
    let (final_cores, final_threads) = match os_processor_counts() {
        Some((c, t)) => (Some(c), Some(t)),
        None => {
            let logical = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
            reconcile_cpu_counts(raw_cores, raw_threads, logical)
        }
    };
    cpu.cores = final_cores;
    cpu.threads = final_threads;
    cpu.clock_mhz = os_nominal_clock_mhz();
}

/// Windows 报告的标称频率（MHz）：注册表 `HARDWARE\DESCRIPTION\System\CentralProcessor\0\~MHz`。
/// 这正是 Windows 系统信息 / WMI `MaxClockSpeed` 使用的标称值；不是实时频率。
fn os_nominal_clock_mhz() -> Option<u32> {
    let v = reg_dword(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "~MHz")?;
    if (100..=100_000).contains(&v) {
        Some(v)
    } else {
        None
    }
}

// ---------------------------------------------------------------- 内存

/// 轻量读取当前可用物理内存（GlobalMemoryStatusEx）。
/// 只供硬件页的实时内存卡使用；不触发磁盘 / SMBIOS 等其他探测。
pub fn available_memory() -> Option<u64> {
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
        Some(ms.ullAvailPhys)
    } else {
        None
    }
}

fn probe_memory(diag: &mut Vec<String>, smbios: Option<&smbioslib::SMBiosData>) -> MemoryInfo {
    let mut mem = MemoryInfo::default();
    let mut ms = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
        mem.phys_total = Some(ms.ullTotalPhys);
        mem.available = Some(ms.ullAvailPhys);
    } else {
        diag.push("MEM: GlobalMemoryStatusEx 失败".into());
    }
    // SMBIOS Type 17（与固件/主板/CPU 共用 probe() 已加载的那一份表）
    if let Some(data) = smbios {
        mem.modules = smbios_memory_modules(data);
        let sum: u64 = mem.modules.iter().map(|m| m.bytes).sum();
        if sum > 0 {
            mem.installed = Some(sum);
        } else if mem.phys_total.is_some() {
            diag.push("MEM: SMBIOS 内存条为空（虚拟机或固件不填），改用系统接口总量".into());
        }
    } else {
        diag.push("MEM: SMBIOS 表读取失败，改用系统接口总量".into());
    }
    mem
}

/// 纯解析：从已加载的 SMBIOS 表提取已装内存条（Type 17）。
fn smbios_memory_modules(data: &smbioslib::SMBiosData) -> Vec<MemoryModule> {
    let devs: Vec<smbioslib::SMBiosMemoryDevice> = data.collect();
    let mut modules = Vec::new();
    for d in &devs {
        if let Some(bytes) = module_bytes(d) {
            let (speed_mts, speed_is_max) = configured_speed(d);
            modules.push(MemoryModule {
                bytes,
                kind: d.memory_type().map(|t| ddr_name(&format!("{:?}", t.value))),
                speed_mts,
                speed_is_max,
            });
        }
    }
    modules
}

fn module_bytes(d: &smbioslib::SMBiosMemoryDevice) -> Option<u64> {
    use smbioslib::{MemorySize, MemorySizeExtended};
    match d.size()? {
        MemorySize::Kilobytes(k) => Some(k as u64 * 1024),
        MemorySize::Megabytes(m) => Some(m as u64 * 1024 * 1024),
        MemorySize::SeeExtendedSize => match d.extended_size()? {
            MemorySizeExtended::Megabytes(m) => Some(m as u64 * 1024 * 1024),
            MemorySizeExtended::SeeSize => None,
        },
        MemorySize::NotInstalled | MemorySize::Unknown => None,
    }
}

fn configured_speed(d: &smbioslib::SMBiosMemoryDevice) -> (Option<u32>, bool) {
    use smbioslib::MemorySpeed;
    if let Some(MemorySpeed::MTs(v)) = d.configured_memory_speed() {
        return (Some(v as u32), false);
    }
    if let Some(MemorySpeed::MTs(v)) = d.speed() {
        return (Some(v as u32), true);
    }
    (None, false)
}

fn ddr_name(debug: &str) -> String {
    match debug {
        "Dram" => "DRAM".into(),
        "Sdram" => "SDRAM".into(),
        "Ddr4" => "DDR4".into(),
        "Ddr5" => "DDR5".into(),
        "Ddr3" => "DDR3".into(),
        "Ddr2" => "DDR2".into(),
        "Ddr" => "DDR".into(),
        "Lpddr" => "LPDDR".into(),
        "Lpddr2" => "LPDDR2".into(),
        "Lpddr3" => "LPDDR3".into(),
        "Lpddr4" => "LPDDR4".into(),
        "Lpddr5" => "LPDDR5".into(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- 磁盘

fn probe_disks(vols: &[Vol]) -> (Vec<DiskInfo>, usize, Vec<String>) {
    let mut diag = Vec::new();
    if fve_api().is_none() {
        diag.push("FVE: fveapi.dll 不可用，BitLocker 改读分区首扇区签名".into());
    }
    // 当前系统盘：优先「卷里确实有 Windows」（PE 下 GetWindowsDirectoryW 指向内存盘）
    let current = vols
        .iter()
        .filter(|v| v.has_windows)
        .filter_map(|v| v.disk)
        .min();
    let mut disks = Vec::new();
    let mut unidentified = 0usize;
    for i in 0..32u32 {
        let h = match open_physical(i) {
            Ok(h) => h,
            Err(code) => match classify_disk_open_error(code, i) {
                // 盘号可能不连续（0、1、3…）：缺号只跳过，继续扫后面的盘。
                DiskOpenAction::MissingSkip => continue,
                DiskOpenAction::FirstFatal => {
                    diag.push(format!(
                        "DISK: 打不开 \\\\.\\PhysicalDrive0（错误 {code}，权限不足？）"
                    ));
                    break;
                }
                DiskOpenAction::Unidentified => {
                    unidentified += 1;
                    continue;
                }
            },
        };
        let size = match disk_length(h) {
            Some(v) => v,
            None => {
                diag.push(format!("DISK {i}: 容量读取失败"));
                0
            }
        };
        let (style, parts, dynamic, boot_code_ok, layout_failed) = match disk_layout(h) {
            Some((st, v, dyn_, boot)) => (st, v, dyn_, boot, false),
            None => {
                diag.push(format!(
                    "DISK {i}: 分区布局读取失败（动态磁盘 / 存储池 / RST 虚拟盘？）"
                ));
                // 布局读不到时嗅探首扇区（RST / 存储池常见），仍失败才是未知
                (
                    sniff_style(h).unwrap_or(PartStyle::Unknown),
                    Vec::new(),
                    false,
                    false,
                    true,
                )
            }
        };
        let (model, bus, removable) = disk_descriptor(h).unwrap_or((None, BusKind::Other, false));
        let media = seek_penalty(h)
            .map(|hdd| if hdd { Media::Hdd } else { Media::Ssd })
            .unwrap_or(Media::Unknown);
        let used: u64 = parts.iter().map(|p: &PartInfo| p.size).sum();
        let disk = DiskInfo {
            index: i,
            model,
            size,
            style,
            bus,
            media,
            removable,
            unallocated: size.saturating_sub(used),
            parts: attach_volumes(parts, i, vols, h, current),
            layout_failed,
            dynamic,
            boot_code_ok,
        };
        disks.push(disk);
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
    }
    if disks.is_empty() {
        diag.push("DISK: 未枚举到任何物理磁盘".into());
    }
    (disks, unidentified, diag)
}

fn open_physical(i: u32) -> Result<HANDLE, u32> {
    let path: Vec<u16> = format!("\\\\.\\PhysicalDrive{i}\0")
        .encode_utf16()
        .collect();
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .map_err(|_| windows::Win32::Foundation::GetLastError().0)
    }
}

/// 分区表读不到时嗅探首扇区：LBA1 的 `EFI PART`（512e 在 512、4Kn 在 4096）或 MBR `55 AA`。
fn sniff_style(h: HANDLE) -> Option<PartStyle> {
    let mut buf = [0u8; 8192];
    let mut read = 0u32;
    unsafe {
        let mut pos = 0i64;
        SetFilePointerEx(h, 0, Some(&mut pos), FILE_BEGIN).ok()?;
        ReadFile(h, Some(&mut buf), Some(&mut read), None).ok()?;
    }
    let read = read as usize;
    if read >= 520 && buf[512..520] == *b"EFI PART" {
        return Some(PartStyle::Gpt);
    }
    if read >= 4104 && buf[4096..4104] == *b"EFI PART" {
        return Some(PartStyle::Gpt);
    }
    if read >= 512 && buf[510] == 0x55 && buf[511] == 0xAA {
        return Some(PartStyle::Mbr);
    }
    None
}

/// MBR 分区表里一项的引导信息（只解析前 4 个主分区槽）。
#[derive(Debug, Clone, Copy, Default)]
struct MbrSlot {
    active: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct MbrInfo {
    slots: [MbrSlot; 4],
    /// 任意主分区槽是 0x42（LDM 动态磁盘容器）
    dynamic: bool,
    /// 55AA 签名 + 0..440 有非零引导代码
    boot_code_ok: bool,
}

/// 解析首扇区的 MBR 分区表（纯函数，便于单测）。
fn parse_mbr(buf: &[u8]) -> Option<MbrInfo> {
    if buf.len() < 512 || buf[510] != 0x55 || buf[511] != 0xAA {
        return None;
    }
    let mut info = MbrInfo {
        boot_code_ok: buf[..440].iter().any(|b| *b != 0),
        ..Default::default()
    };
    for i in 0..4 {
        let at = 446 + i * 16;
        let active = buf[at] == 0x80;
        let part_type = buf[at + 1];
        info.slots[i] = MbrSlot { active };
        if part_type == 0x42 {
            info.dynamic = true;
        }
    }
    Some(info)
}

/// 读物理盘首扇区（MBR 在 LBA0；4Kn 盘的前 512 字节仍然是 MBR）。
fn read_first_sector(h: HANDLE) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 4096];
    let mut read = 0u32;
    unsafe {
        let mut pos = 0i64;
        SetFilePointerEx(h, 0, Some(&mut pos), FILE_BEGIN).ok()?;
        ReadFile(h, Some(&mut buf), Some(&mut read), None).ok()?;
    }
    let n = (read as usize).min(buf.len());
    buf.truncate(n);
    Some(buf)
}

/// 供 PE 部署前查同盘活动分区（1-based 分区号，只可能是 1..4 的主分区）。
/// `None` = 读不到 MBR 分区表，调用方必须中止而不是猜。
pub fn mbr_active_parts(index: u32) -> Option<Vec<u32>> {
    let h = open_physical(index).ok()?;
    let out = read_first_sector(h).and_then(|b| parse_mbr(&b)).map(|m| {
        (0..4)
            .filter(|i| m.slots[*i].active)
            .map(|i| i as u32 + 1)
            .collect::<Vec<_>>()
    });
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
    out
}

/// MBR 首扇区是否已有可用的引导代码（55AA 且 0..440 非全零）。
pub fn mbr_boot_code_ok(index: u32) -> Option<bool> {
    let h = open_physical(index).ok()?;
    let out = read_first_sector(h)
        .and_then(|b| parse_mbr(&b))
        .map(|m| m.boot_code_ok);
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
    out
}

fn disk_length(h: HANDLE) -> Option<u64> {
    let mut out = GET_LENGTH_INFORMATION::default();
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            IOCTL_DISK_GET_LENGTH_INFO,
            None,
            0,
            Some(&mut out as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<GET_LENGTH_INFORMATION>() as u32,
            Some(&mut ret),
            None,
        )
        .ok()?
    };
    Some(out.Length as u64)
}

/// 磁盘签名（MBR 的 4 字节 / GPT 的 DiskId.data1）：任务文件用它核对目标盘，防止装错盘。
pub fn disk_signature(index: u32) -> Option<u32> {
    let h = open_physical(index).ok()?;
    let layout = read_drive_layout(h);
    unsafe {
        let _ = CloseHandle(h);
    }
    let buf = layout?;
    let head = unsafe { &*(buf.as_ptr() as *const DRIVE_LAYOUT_INFORMATION_EX) };
    let sig = if head.PartitionStyle == PARTITION_STYLE_MBR.0 as u32 {
        unsafe { head.Anonymous.Mbr.Signature }
    } else {
        unsafe { head.Anonymous.Gpt.DiskId.data1 }
    };
    Some(sig)
}

// ---------------------------------------------------------------- 磁盘布局读取（按需重试 + 长度校验）

/// 初始缓冲：32 KB 通常够 128 个分区项；不够时由 `read_drive_layout` 按返回长度重试。
const LAYOUT_INITIAL_BYTES: usize = 32 * 1024;
/// 上限，防止损坏的 ReturnedLength / PartitionCount 导致无限放大分配。
const LAYOUT_MAX_BYTES: usize = 16 * 1024 * 1024;
const LAYOUT_ATTEMPTS: usize = 8;

/// 打开物理盘失败时的处理方式（纯逻辑，便于回归测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskOpenAction {
    /// 该编号不存在：继续扫下一个编号（盘号有空洞很常见）。
    MissingSkip,
    /// 0 号盘打不开且不是「不存在」：权限不足等，停止并写诊断。
    FirstFatal,
    /// 非 0 号盘的其他失败：计入 unidentified，继续。
    Unidentified,
}

fn classify_disk_open_error(code: u32, index: u32) -> DiskOpenAction {
    if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0 {
        DiskOpenAction::MissingSkip
    } else if index == 0 {
        DiskOpenAction::FirstFatal
    } else {
        DiskOpenAction::Unidentified
    }
}

/// 按 `PartitionCount` 算出布局数据至少需要多少字节；返回长度不够就判为损坏布局（None）。
/// 用 checked 运算，避免恶意/损坏的 PartitionCount 造成溢出或越界读取。
fn layout_required_bytes(partition_count: u32, returned: usize) -> Option<usize> {
    let header = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let entry = std::mem::size_of::<PARTITION_INFORMATION_EX>();
    let need = header.checked_add((partition_count as usize).checked_mul(entry)?)?;
    (returned >= need).then_some(need)
}

/// 读取 `IOCTL_DISK_GET_DRIVE_LAYOUT_EX`：缓冲不够 / 返回长度超界时按需放大重试；
/// 成功后校验头长度与 `PartitionCount * sizeof(PARTITION_INFORMATION_EX)` 都落在返回长度内。
/// 校验失败返回 None（调用方会标记 `layout_failed`），绝不按越界的 PartitionCount 遍历。
fn read_drive_layout(h: HANDLE) -> Option<Vec<u8>> {
    let mut cap = LAYOUT_INITIAL_BYTES;
    for _ in 0..LAYOUT_ATTEMPTS {
        let mut buf = vec![0u8; cap];
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                None,
                0,
                Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                buf.len() as u32,
                Some(&mut ret),
                None,
            )
        };
        let returned = ret as usize;
        if ok.is_err() {
            let code = unsafe { windows::Win32::Foundation::GetLastError().0 };
            if code == ERROR_INSUFFICIENT_BUFFER.0 || code == ERROR_MORE_DATA.0 {
                let next = returned.max(cap.saturating_mul(2));
                if next <= cap || next > LAYOUT_MAX_BYTES {
                    return None;
                }
                cap = next;
                continue;
            }
            return None;
        }
        // 成功但返回长度大于缓冲：也按需重试，不能拿被截断的数据去解析。
        if returned > buf.len() {
            if returned > LAYOUT_MAX_BYTES {
                return None;
            }
            cap = returned;
            continue;
        }
        // 至少要有固定头（PartitionStyle + PartitionCount + union），才能安全读 PartitionCount。
        let header_min = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
        if returned < header_min {
            return None;
        }
        let count =
            unsafe { (*(buf.as_ptr() as *const DRIVE_LAYOUT_INFORMATION_EX)).PartitionCount };
        let need = layout_required_bytes(count, returned)?;
        if need > buf.len() {
            return None;
        }
        return Some(buf);
    }
    None
}

/// 分区表：返回 (样式, 分区列表, 是否动态盘, MBR 引导代码是否可用)
fn disk_layout(h: HANDLE) -> Option<(PartStyle, Vec<PartInfo>, bool, bool)> {
    // 缓冲不够时按需重试；返回长度必须能覆盖 PartitionCount 个分区项，否则按损坏布局返回 None。
    let buf = read_drive_layout(h)?;
    let head = unsafe { &*(buf.as_ptr() as *const DRIVE_LAYOUT_INFORMATION_EX) };
    let style = if head.PartitionStyle == PARTITION_STYLE_GPT.0 as u32 {
        PartStyle::Gpt
    } else if head.PartitionStyle == PARTITION_STYLE_MBR.0 as u32 {
        PartStyle::Mbr
    } else {
        PartStyle::Raw
    };
    let mbr = if style == PartStyle::Mbr {
        read_first_sector(h).and_then(|b| parse_mbr(&b))
    } else {
        None
    };
    let mut dynamic = mbr.map(|m| m.dynamic).unwrap_or(false);
    // GPT 没有"引导代码"概念，按可用处理；MBR 读不到首扇区时按不可用，部署侧再用 bootsect 兜底。
    let boot_code_ok = match style {
        PartStyle::Mbr => mbr.map(|m| m.boot_code_ok).unwrap_or(false),
        _ => true,
    };
    let count = head.PartitionCount as usize;
    let mut parts = Vec::new();
    // PARTITION_INFORMATION_EX 数组紧跟头结构（头里含 1 个元素的数组，实际按 count 排布）
    let base = &head.PartitionEntry[0] as *const PARTITION_INFORMATION_EX;
    for i in 0..count {
        let p = unsafe { &*base.add(i) };
        if p.PartitionLength <= 0 {
            continue;
        }
        let kind = partition_kind(style, p);
        let number = p.PartitionNumber;
        let (primary, active) = match style {
            PartStyle::Mbr => {
                // MBR 主分区槽 = 分区号 1..4；逻辑分区（5+）不能 active。
                let slot = if (1..=4).contains(&number) {
                    mbr.map(|m| m.slots[(number - 1) as usize])
                } else {
                    None
                };
                (slot.is_some(), slot.map(|s| s.active).unwrap_or(false))
            }
            _ => (true, false),
        };
        if style == PartStyle::Gpt {
            let g = unsafe { p.Anonymous.Gpt.PartitionType };
            if gpt_is_ldm(g) {
                dynamic = true;
            }
        }
        parts.push(PartInfo {
            offset: p.StartingOffset as u64,
            size: p.PartitionLength as u64,
            kind,
            number,
            primary,
            active,
            ..Default::default()
        });
    }
    parts.sort_by_key(|p| p.offset);
    Some((style, parts, dynamic, boot_code_ok))
}

/// GPT 的 LDM 元数据 / 数据分区（动态磁盘/存储池）。
fn gpt_is_ldm(g: GUID) -> bool {
    guid_is(
        g,
        0x5808_C8AA,
        0x7E8F,
        0x42E0,
        [0x85, 0xD2, 0xE1, 0xE9, 0x04, 0x34, 0xCF, 0xB3],
    ) || guid_is(
        g,
        0xAF9B_60A0,
        0x1431,
        0x4F62,
        [0xBC, 0x68, 0x33, 0x11, 0x71, 0x4A, 0x69, 0xAD],
    )
}

fn partition_kind(style: PartStyle, p: &PARTITION_INFORMATION_EX) -> PartKind {
    match style {
        PartStyle::Gpt => {
            let g = unsafe { p.Anonymous.Gpt.PartitionType };
            if guid_is(
                g,
                0xC12A_7328,
                0xF81F,
                0x11D2,
                [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B],
            ) {
                PartKind::Esp
            } else if guid_is(
                g,
                0xE3C9_E316,
                0x0B5C,
                0x4DB8,
                [0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE],
            ) {
                PartKind::Msr
            } else if guid_is(
                g,
                0xDE94_BBA4,
                0x06D1,
                0x4D40,
                [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC],
            ) {
                PartKind::Recovery
            } else if guid_is(
                g,
                0xEBD0_A0A2,
                0xB9E5,
                0x4433,
                [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7],
            ) {
                PartKind::Data
            } else {
                PartKind::Other
            }
        }
        PartStyle::Mbr => {
            let t = unsafe { p.Anonymous.Mbr.PartitionType };
            match t {
                0xEF => PartKind::Esp,
                0x27 => PartKind::Recovery,
                0x07 | 0x0B | 0x0C => PartKind::Data,
                _ => PartKind::Other,
            }
        }
        _ => PartKind::Other,
    }
}

fn guid_is(g: GUID, d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> bool {
    g.data1 == d1 && g.data2 == d2 && g.data3 == d3 && g.data4 == d4
}

/// 读取指定物理盘的总线类型（目标盘 NVMe 判定用）。
pub fn disk_bus(index: u32) -> Option<BusKind> {
    let h = open_physical(index).ok()?;
    let bus = disk_descriptor(h).map(|(_, b, _)| b);
    unsafe {
        let _ = CloseHandle(h);
    }
    bus
}

fn disk_descriptor(h: HANDLE) -> Option<(Option<String>, BusKind, bool)> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut buf = vec![0u8; 1024];
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const std::ffi::c_void),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            buf.len() as u32,
            Some(&mut ret),
            None,
        )
        .ok()?;
    }
    let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    let vendor = cstr_at(&buf, d.VendorIdOffset);
    let product = cstr_at(&buf, d.ProductIdOffset);
    let model = {
        let mut s = String::new();
        if let Some(v) = vendor {
            s.push_str(v.trim());
        }
        if let Some(p) = product {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(p.trim());
        }
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let bus = bus_kind(d.BusType);
    Some((model, bus, d.RemovableMedia.as_bool()))
}

fn bus_kind(b: windows::Win32::Storage::FileSystem::STORAGE_BUS_TYPE) -> BusKind {
    use windows::Win32::Storage::FileSystem::*;
    if b == BusTypeNvme {
        BusKind::Nvme
    } else if b == BusTypeSata || b == BusTypeAta || b == BusTypeAtapi {
        BusKind::Sata
    } else if b == BusTypeUsb {
        BusKind::Usb
    } else if b == BusTypeVirtual || b == BusTypeSpaces || b == BusTypeFileBackedVirtual {
        BusKind::Virtual
    } else {
        BusKind::Other
    }
}

fn cstr_at(buf: &[u8], off: u32) -> Option<String> {
    if off == 0 || off as usize >= buf.len() {
        return None;
    }
    let rest = &buf[off as usize..];
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&rest[..end]).to_string())
}

/// true = 有寻道开销 = 机械硬盘
fn seek_penalty(h: HANDLE) -> Option<bool> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const std::ffi::c_void),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(&mut out as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut ret),
            None,
        )
        .ok()?;
    }
    Some(out.IncursSeekPenalty.as_bool())
}

// ---------------------------------------------------------------- BitLocker

/// `fveapi.dll!FveGetStatus` 的卷状态。
///
/// 只有**老版**（Vista / Win7）的 `FVE_VOLUME_STATUS { dwStatusSize, dwStatus }` 才有
/// 0=未加密 / 1=已加密 / 2=加密中 / 3=解密中 / 4=暂停 的语义；Win10+ 改为未公开的
/// `FVE_STATUS { StructureSize, ... }`。这里用「首字段是否等于 8」区分：不是 8 就
/// **不解读**（绝不猜），交给首扇区签名兜底。
#[repr(C)]
struct FveVolumeStatus {
    dw_status_size: u32,
    dw_status: u32,
}

/// fveapi.dll 的三个入口。函数指针常驻（DLL 只 Load 不 Free，避免悬挂）。
struct FveApi {
    /// 现代 fveapi 的签名是 `(volume_path, reserved, &handle)`，第二参数恒传 0。
    open: unsafe extern "system" fn(PCWSTR, u32, *mut HANDLE) -> i32,
    /// 状态结构布局随系统版本变化，统一传 256 字节零缓冲，只按首字段判断能否解读。
    status: unsafe extern "system" fn(HANDLE, *mut std::ffi::c_void) -> i32,
    close: unsafe extern "system" fn(HANDLE) -> i32,
}

/// 动态加载 fveapi.dll（**不进导入表**：PE / 精简系统缺 DLL 时 `None`，不崩）。
fn fve_api() -> Option<&'static FveApi> {
    static API: std::sync::OnceLock<Option<FveApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| unsafe {
        let name = to_wide(&crate::system32("fveapi.dll"));
        let h = LoadLibraryW(PCWSTR(name.as_ptr())).ok()?;
        let open = GetProcAddress(h, windows::core::s!("FveOpenVolumeW"))?;
        let status = GetProcAddress(h, windows::core::s!("FveGetStatus"))?;
        let close = GetProcAddress(h, windows::core::s!("FveCloseVolume"))?;
        Some(FveApi {
            open: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(PCWSTR, u32, *mut HANDLE) -> i32,
            >(open),
            status: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(HANDLE, *mut std::ffi::c_void) -> i32,
            >(status),
            close: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(HANDLE) -> i32,
            >(close),
        })
    })
    .as_ref()
}

/// 卷的 BitLocker 状态：优先 fveapi，失败再读分区首扇区签名，都失败 → `None`（**不猜**）。
fn fve_status(volume: &str) -> Option<bool> {
    let api = fve_api()?;
    // fveapi 不接受卷路径末尾的反斜杠
    let name = to_wide(volume.trim_end_matches('\\'));
    unsafe {
        let mut h = HANDLE::default();
        // 三个参数：路径、保留位（恒 0）、出参句柄。少传一个会把 0 当作出参指针 → 访问冲突。
        let hr_open = (api.open)(PCWSTR(name.as_ptr()), 0, &mut h);
        if hr_open != 0 || h.is_invalid() {
            return None;
        }
        // 256 字节零缓冲：老版只写 8 字节结构，新版写自己的 FVE_STATUS，都不会越界
        let mut buf = [0u32; 64];
        buf[0] = std::mem::size_of::<FveVolumeStatus>() as u32;
        let hr = (api.status)(h, buf.as_mut_ptr() as *mut std::ffi::c_void);
        let _ = (api.close)(h);
        if hr != 0 {
            return None;
        }
        // 首字段不是 8 → 不是老版 FVE_VOLUME_STATUS，语义未知，不猜
        if buf[0] != std::mem::size_of::<FveVolumeStatus>() as u32 {
            return None;
        }
        // 0 完全解密(未加密) / 1 完全加密 / 2 加密中 / 3 解密中 / 4 暂停；其余未知 → 不猜。
        match buf[1] {
            0 => Some(false),
            1..=4 => Some(true),
            _ => None,
        }
    }
}

/// 兜底：直接读分区首扇区，看 offset 3 处是否为 BitLocker 签名 `-FVE-FS-`。
/// 需要管理员与读盘权限；打不开 / 读失败 → `None`（绝不当成"未加密"）。
fn fve_signature(disk: HANDLE, offset: u64) -> Option<bool> {
    let mut buf = [0u8; 4096];
    let mut read = 0u32;
    unsafe {
        let mut pos = 0i64;
        SetFilePointerEx(disk, offset as i64, Some(&mut pos), FILE_BEGIN).ok()?;
        ReadFile(disk, Some(&mut buf), Some(&mut read), None).ok()?;
    }
    if read < 11 {
        return None;
    }
    Some(buf[3..11] == *b"-FVE-FS-")
}

// ---------------------------------------------------------------- 卷

#[derive(Debug, Clone)]
struct Vol {
    /// `\\?\Volume{...}\`（带尾部反斜杠），用来拼 `Windows\...` 路径
    name: String,
    letter: Option<char>,
    label: Option<String>,
    fs: Option<String>,
    total: Option<u64>,
    free: Option<u64>,
    disk: Option<(u32, u64)>,
    removable: bool,
    /// 卷根下有 `Windows\System32\ntoskrnl.exe` → 这是系统卷（PE 下判定当前系统盘也靠它）
    has_windows: bool,
    /// fveapi 给出的 BitLocker 状态（失败为 None，稍后由首扇区签名兜底）
    bitlocker: Option<bool>,
}

fn enum_volumes(diag: &mut Vec<String>) -> Vec<Vol> {
    let mut out = Vec::new();
    let mut buf = vec![0u16; 512];
    let h = unsafe { FindFirstVolumeW(&mut buf) };
    let Ok(h) = h else {
        diag.push("VOL: FindFirstVolumeW 失败".into());
        return out;
    };
    loop {
        let name = u16z(&buf);
        if !name.is_empty() {
            out.push(read_volume(&name));
        }
        buf.iter_mut().for_each(|c| *c = 0);
        if unsafe { FindNextVolumeW(h, &mut buf) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindVolumeClose(h);
    }
    out
}

fn read_volume(name: &str) -> Vol {
    let mut v = Vol {
        name: name.to_string(),
        letter: None,
        label: None,
        fs: None,
        total: None,
        free: None,
        disk: None,
        removable: false,
        has_windows: has_windows_dir(name),
        bitlocker: fve_status(name),
    };
    // 盘符 / 挂载点
    let wide = to_wide(name);
    let mut paths = vec![0u16; 1024];
    let mut ret = 0u32;
    let mut ok = unsafe {
        GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut paths), &mut ret)
    };
    if ok.is_err() && ret as usize > paths.len() {
        paths.resize(ret as usize, 0);
        ok = unsafe {
            GetVolumePathNamesForVolumeNameW(PCWSTR(wide.as_ptr()), Some(&mut paths), &mut ret)
        };
    }
    if ok.is_ok() {
        v.letter = drive_letter_from_multi(&paths);
    }
    // 卷标 / 文件系统
    let mut label = vec![0u16; 256];
    let mut fs = vec![0u16; 64];
    if unsafe {
        GetVolumeInformationW(
            PCWSTR(wide.as_ptr()),
            Some(&mut label),
            None,
            None,
            None,
            Some(&mut fs),
        )
    }
    .is_ok()
    {
        let l = u16z(&label);
        if !l.is_empty() {
            v.label = Some(l);
        }
        let f = u16z(&fs);
        if !f.is_empty() {
            v.fs = Some(f);
        }
    }
    // 容量
    let mut total = 0u64;
    let mut free = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            None,
            Some(&mut total),
            Some(&mut free),
        )
    }
    .is_ok()
    {
        v.total = Some(total);
        v.free = Some(free);
    }
    // 盘符 → 可移动
    if let Some(c) = v.letter {
        let root: Vec<u16> = format!("{c}:\\\0").encode_utf16().collect();
        let dt = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        v.removable = dt == 2; // DRIVE_REMOVABLE
    }
    // 所属物理盘 + 偏移
    let open_path: Vec<u16> = format!("{}\0", name.trim_end_matches('\\'))
        .encode_utf16()
        .collect();
    if let Ok(h) = unsafe {
        CreateFileW(
            PCWSTR(open_path.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        let mut ext = VOLUME_DISK_EXTENTS::default();
        let mut rr = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(&mut ext as *mut _ as *mut std::ffi::c_void),
                std::mem::size_of::<VOLUME_DISK_EXTENTS>() as u32,
                Some(&mut rr),
                None,
            )
        }
        .is_ok();
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
        if ok && ext.NumberOfDiskExtents > 0 {
            let e = ext.Extents[0];
            v.disk = Some((e.DiskNumber, e.StartingOffset as u64));
        }
    }
    v
}

/// 卷根下是否有 `Windows\System32\ntoskrnl.exe`（不需要盘符，锁定的卷会失败）。
fn has_windows_dir(vol_name: &str) -> bool {
    let p = to_wide(&format!("{}Windows\\System32\\ntoskrnl.exe", vol_name));
    unsafe { GetFileAttributesW(PCWSTR(p.as_ptr())) != u32::MAX }
}

/// 卷路径是 `X:\` 形式（不是文件夹挂载点）才算盘符；多字符串逐项找，
/// 取第一个真正的盘符。旧实现把 `C:\Mounts\Data\` 的 `C:` 当盘符，
/// 会把挂载卷错误归到 C:，进而把目标分区/当前系统盘判断带偏。
fn drive_letter_from_multi(buf: &[u16]) -> Option<char> {
    let mut start = 0usize;
    while start < buf.len() && buf[start] != 0 {
        let end = buf[start..]
            .iter()
            .position(|&c| c == 0)
            .map(|p| start + p)
            .unwrap_or(buf.len());
        let s = &buf[start..end];
        if s.len() == 3
            && s[1] == b':' as u16
            && s[2] == b'\\' as u16
            && (s[0] as u8 as char).is_ascii_alphabetic()
        {
            return Some((s[0] as u8 as char).to_ascii_uppercase());
        }
        start = end + 1;
    }
    None
}

/// 把卷信息挂到分区上（按 物理盘号 + 起始偏移 精确匹配）
fn attach_volumes(
    parts: Vec<PartInfo>,
    disk_index: u32,
    vols: &[Vol],
    disk: HANDLE,
    current: Option<(u32, u64)>,
) -> Vec<PartInfo> {
    let mut out = parts;
    for p in out.iter_mut() {
        if let Some(v) = vols.iter().find(|v| v.disk == Some((disk_index, p.offset))) {
            p.letter = v.letter;
            p.label = v.label.clone();
            p.fs = v.fs.clone();
            p.free = v.free;
            p.total = v.total;
            // fveapi 失败时读分区首扇区找 BitLocker 签名；仍失败保持 None
            p.bitlocker = v.bitlocker.or_else(|| fve_signature(disk, p.offset));
        } else if p.kind != PartKind::Msr {
            // 卷映射不到（锁定卷 / 卷打不开）：照样按首扇区签名判断，锁定卷才能显示"已加密/已锁定"
            p.bitlocker = fve_signature(disk, p.offset);
        }
        // 已加密 + 卷不可读（文件系统与可用空间都取不到）→ 已锁定
        p.locked = p.bitlocker == Some(true) && p.fs.is_none() && p.free.is_none();
    }
    mark_current(&mut out, disk_index, current);
    out
}

/// 当前系统分区：优先「卷里含 Windows」（PE 下 `GetWindowsDirectoryW` 指向 X: 内存盘，不能作依据），
/// 找不到再退回盘符匹配。
fn mark_current(parts: &mut [PartInfo], disk_index: u32, current: Option<(u32, u64)>) {
    if let Some((cd, off)) = current {
        if cd == disk_index {
            for p in parts.iter_mut() {
                if p.offset == off {
                    p.current = true;
                    if p.kind == PartKind::Data {
                        p.kind = PartKind::System;
                    }
                    return;
                }
            }
        }
    }
    let mut buf = vec![0u16; 512];
    let n =
        unsafe { windows::Win32::System::SystemInformation::GetWindowsDirectoryW(Some(&mut buf)) };
    if n == 0 {
        return;
    }
    let path = u16z(&buf);
    let mut it = path.chars();
    let Some(c) = it.next() else { return };
    if it.next() != Some(':') {
        return;
    }
    let c = c.to_ascii_uppercase();
    for p in parts.iter_mut() {
        if p.letter == Some(c) {
            p.current = true;
            if p.kind == PartKind::Data {
                p.kind = PartKind::System;
            }
        }
    }
}

// ---------------------------------------------------------------- 工具

/// 系统 DLL 的绝对路径（System32）。私有 DLL 都不走这里，也不接受裸名。
fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn u16z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn reg_open(path: &str) -> Option<HKEY> {
    let wide = to_wide(path);
    let mut h = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide.as_ptr()),
            0,
            KEY_READ,
            &mut h,
        )
    };
    if r.is_ok() {
        Some(h)
    } else {
        None
    }
}

fn reg_string(path: &str, name: &str) -> Option<String> {
    let h = reg_open(path)?;
    let nw = to_wide(name);
    let mut ty = REG_SZ;
    let mut len = 0u32;
    let mut out = None;
    unsafe {
        let r = RegQueryValueExW(
            h,
            PCWSTR(nw.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        );
        if r.is_ok() && len > 0 && ty == REG_SZ {
            let mut buf = vec![0u8; len as usize + 2];
            let mut ty2 = REG_SZ;
            let r2 = RegQueryValueExW(
                h,
                PCWSTR(nw.as_ptr()),
                None,
                Some(&mut ty2),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            );
            if r2.is_ok() {
                let mut u16s: Vec<u16> = Vec::with_capacity(buf.len() / 2);
                let mut i = 0;
                while i + 1 < buf.len() {
                    u16s.push(u16::from_le_bytes([buf[i], buf[i + 1]]));
                    i += 2;
                }
                let s = u16z(&u16s);
                if !s.is_empty() {
                    out = Some(s);
                }
            }
        }
        let _ = RegCloseKey(h);
    }
    out
}

fn reg_dword(path: &str, name: &str) -> Option<u32> {
    let h = reg_open(path)?;
    let nw = to_wide(name);
    let mut ty = REG_DWORD;
    let mut val = 0u32;
    let mut len = 4u32;
    let mut out = None;
    unsafe {
        let r = RegQueryValueExW(
            h,
            PCWSTR(nw.as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut len),
        );
        if r.is_ok() && ty == REG_DWORD {
            out = Some(val);
        }
        let _ = RegCloseKey(h);
    }
    out
}

#[cfg(test)]
mod tests {
    /// PE 下「盘上已装系统」的 Build 靠这个函数读，必须与运行中的 build 对得上。
    #[test]
    fn file_build_reads_kernel_version() {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let path = format!(r"{root}\System32\ntoskrnl.exe");
        let build = super::file_build(&path).unwrap_or_else(|| {
            super::file_build(r"C:\Windows\System32\ntdll.dll").expect("读不到内核文件版本")
        });
        assert!(build >= 7600, "build 不合理: {build}");
    }

    #[test]
    fn edition_names_cover_english_vm_strings() {
        assert_eq!(
            super::edition_cn("Windows 10 Pro for Workstations").as_deref(),
            Some("专业工作站版")
        );
        assert_eq!(
            super::edition_cn("Windows 10 Pro").as_deref(),
            Some("专业版")
        );
        assert_eq!(
            super::edition_cn("Windows 10 Home").as_deref(),
            Some("家庭版")
        );
        assert_eq!(
            super::edition_cn("Windows 10 Pro Education").as_deref(),
            Some("专业教育版")
        );
        assert_eq!(
            super::edition_cn("Windows 10 Enterprise LTSC").as_deref(),
            Some("企业版 LTSC")
        );
        assert_eq!(
            super::edition_cn("ProfessionalWorkstation").as_deref(),
            Some("专业工作站版")
        );
        // 已是本地化文案时保持原样。
        assert_eq!(
            super::edition_cn("专业工作站版").as_deref(),
            Some("专业工作站版")
        );
    }

    #[test]
    fn volume_mount_folder_is_not_mistaken_for_a_drive_letter() {
        let multi = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        // 第一个路径是文件夹挂载点，第二个才是真实盘符。
        assert_eq!(
            super::drive_letter_from_multi(&multi("C:\\Mounts\\Data\\\0F:\\\0\0")),
            Some('F')
        );
        assert_eq!(
            super::drive_letter_from_multi(&multi("D:\\\0\0")),
            Some('D')
        );
        assert_eq!(
            super::drive_letter_from_multi(&multi("C:\\Mounts\\Data\\\0\0")),
            None
        );
    }

    #[test]
    fn memory_type_dram_uses_uppercase_label() {
        assert_eq!(super::ddr_name("Dram"), "DRAM");
        assert_eq!(super::ddr_name("Ddr4"), "DDR4");
    }

    /// 用一份合成 SMBIOS 原始表验证：共享加载后，BIOS/主板/CPU/内存的纯解析函数
    /// 从同一份表里各取所需，字段、容量与频率换算正确，且不依赖 Windows 固件表。
    #[test]
    fn smbios_parsers_share_a_single_table() {
        fn record(kind: u8, handle: u16, body: &[u8], strings: &[&str]) -> Vec<u8> {
            let len = 4 + body.len();
            assert!(len <= u8::MAX as usize);
            let mut v = vec![kind, len as u8, (handle & 0xff) as u8, (handle >> 8) as u8];
            v.extend_from_slice(body);
            for s in strings {
                v.extend_from_slice(s.as_bytes());
                v.push(0);
            }
            if strings.is_empty() {
                v.extend_from_slice(&[0, 0]);
            } else {
                v.push(0);
            }
            v
        }
        fn u16_at(body: &mut [u8], offset: usize, value: u16) {
            body[offset - 4..offset - 2].copy_from_slice(&value.to_le_bytes());
        }

        // Type 0（BIOS，长度 0x18）：vendor@0x4、version@0x5
        let mut bios = vec![0u8; 0x14];
        bios[0] = 1;
        bios[1] = 2;
        // Type 2（主板，长度 0x0F）：manufacturer@0x4、product@0x5
        let mut board = vec![0u8; 0x0B];
        board[0] = 1;
        board[1] = 2;
        // Type 4（处理器，长度 0x30）：manufacturer@0x7、version@0x10、max_speed@0x14、
        // core_count@0x23、thread_count@0x25
        let mut cpu = vec![0u8; 0x2C];
        cpu[0x07 - 4] = 1;
        cpu[0x10 - 4] = 2;
        u16_at(&mut cpu, 0x14, 3600);
        cpu[0x23 - 4] = 4;
        cpu[0x25 - 4] = 8;
        // Type 17（内存，长度 0x24）：size@0xC=8192MB、type@0x12=DDR4、
        // speed@0x15=3200、configured_speed@0x20=2933
        let mut mem = vec![0u8; 0x20];
        u16_at(&mut mem, 0x0C, 8192);
        mem[0x12 - 4] = 0x1A;
        u16_at(&mut mem, 0x15, 3200);
        u16_at(&mut mem, 0x20, 2933);

        let mut raw = Vec::new();
        raw.extend(record(0, 0, &bios, &["Acme BIOS", "1.2.3"]));
        raw.extend(record(2, 1, &board, &["BoardMaker", "BoardX"]));
        raw.extend(record(4, 2, &cpu, &["CpuMaker", "CpuModel"]));
        raw.extend(record(17, 3, &mem, &[]));
        raw.extend(record(127, 0xFFFF, &[], &[]));
        let data = smbioslib::SMBiosData::from_vec_and_version(raw, None);

        let (vendor, version) = super::smbios_bios(&data);
        assert_eq!(vendor.as_deref(), Some("Acme BIOS"));
        assert_eq!(version.as_deref(), Some("1.2.3"));

        let mut b = super::BoardInfo::default();
        super::fill_board_identity(&data, &mut b);
        assert_eq!(b.manufacturer.as_deref(), Some("BoardMaker"));
        assert_eq!(b.product.as_deref(), Some("BoardX"));

        let mut c = super::CpuInfo::default();
        let (cores, threads) = super::fill_cpu_identity(&data, &mut c);
        assert_eq!(c.manufacturer.as_deref(), Some("CpuMaker"));
        assert_eq!(c.brand.as_deref(), Some("CpuModel"));
        assert_eq!(c.max_speed_mhz, Some(3600));
        assert_eq!((cores, threads), (Some(4), Some(8)));

        let modules = super::smbios_memory_modules(&data);
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].bytes, 8192 * 1024 * 1024);
        assert_eq!(modules[0].kind.as_deref(), Some("DDR4"));
        assert_eq!(modules[0].speed_mts, Some(2933));
        assert!(!modules[0].speed_is_max);

        // 空表/只有 End-of-Table：纯函数返回空，不 panic（真实机器读不到表时的退化路径）。
        let empty =
            smbioslib::SMBiosData::from_vec_and_version(record(127, 0xFFFF, &[], &[]), None);
        assert_eq!(super::smbios_bios(&empty), (None, None));
        assert!(super::smbios_memory_modules(&empty).is_empty());
        let mut b2 = super::BoardInfo::default();
        super::fill_board_identity(&empty, &mut b2);
        assert!(b2.manufacturer.is_none() && b2.product.is_none());
        let mut c2 = super::CpuInfo::default();
        assert_eq!(super::fill_cpu_identity(&empty, &mut c2), (None, None));
        assert!(c2.brand.is_none() && c2.max_speed_mhz.is_none());
    }

    #[test]
    fn windows_cpu_topology_is_readable() {
        let (cores, logical) =
            super::os_processor_counts().expect("当前 Windows 应能读到处理器拓扑");
        assert!(
            cores >= 1 && logical >= cores,
            "不合理拓扑: {cores} 核 / {logical} 逻辑处理器"
        );
    }

    #[test]
    fn windows_nominal_clock_is_readable() {
        let mhz = super::os_nominal_clock_mhz().expect("当前 Windows 应能读到注册表 ~MHz");
        assert!((100..=100_000).contains(&mhz), "标称频率不合理: {mhz} MHz");
    }

    #[test]
    fn vm_cpu_counts_fall_back_when_smbios_is_impossible() {
        // 4 vCPU 的 VMware 曾在 SMBIOS 里报 36 核；超过实际逻辑处理器数时必须丢弃。
        assert_eq!(
            super::reconcile_cpu_counts(Some(36), None, 4),
            (Some(4), None)
        );
        assert_eq!(
            super::reconcile_cpu_counts(Some(36), Some(36), 4),
            (Some(4), None)
        );
        assert_eq!(super::reconcile_cpu_counts(None, None, 4), (Some(4), None));
        // 物理机正常值保留；线程数超过逻辑处理器同样丢弃。
        assert_eq!(
            super::reconcile_cpu_counts(Some(8), Some(16), 16),
            (Some(8), Some(16))
        );
        assert_eq!(
            super::reconcile_cpu_counts(Some(4), Some(4), 4),
            (Some(4), Some(4))
        );
        assert_eq!(
            super::reconcile_cpu_counts(Some(4), Some(8), 4),
            (Some(4), None)
        );
        assert_eq!(
            super::reconcile_cpu_counts(None, Some(4), 4),
            (None, Some(4))
        );
    }

    fn mbr_with(slots: [u8; 4]) -> [u8; 512] {
        let mut b = [0u8; 512];
        b[0..440].fill(0x33); // 非零引导代码
        for (i, t) in slots.iter().enumerate() {
            b[446 + i * 16] = if i == 0 { 0x80 } else { 0 };
            b[446 + i * 16 + 1] = *t;
        }
        b[510] = 0x55;
        b[511] = 0xAA;
        b
    }

    #[test]
    fn mbr_active_partition_is_read_from_boot_flag() {
        let m = super::parse_mbr(&mbr_with([0x07, 0x07, 0x07, 0x07])).expect("MBR");
        assert!(m.slots[0].active);
        assert!(!m.slots[1].active);
        assert!(m.boot_code_ok);
        assert!(!m.dynamic);
    }

    #[test]
    fn mbr_dynamic_and_boot_code_flags() {
        let m = super::parse_mbr(&mbr_with([0x07, 0x42, 0x07, 0x07])).expect("MBR");
        assert!(m.dynamic, "0x42 应识别为 LDM 动态盘");
        assert!(m.boot_code_ok);
        let mut zero = mbr_with([0x07, 0x07, 0x07, 0x07]);
        zero[0..440].fill(0); // 只有 55AA、没有引导代码
        let z = super::parse_mbr(&zero).expect("MBR");
        assert!(!z.boot_code_ok);
    }

    /// P1-22：hw 动态加载的 tbs / fveapi 必须走 System32 绝对路径。
    #[test]
    fn hw_system_dll_paths_are_absolute_system32() {
        for name in ["tbs.dll", "fveapi.dll"] {
            let p = crate::system32(name);
            assert!(std::path::Path::new(&p).is_absolute(), "not absolute: {p}");
            let low = p.to_ascii_lowercase();
            assert!(
                low.ends_with(&format!(r"\system32\{}", name.to_ascii_lowercase())),
                "unexpected: {p}"
            );
            assert!(
                !p.eq_ignore_ascii_case(name),
                "must never be a bare DLL name"
            );
        }
    }

    /// P1-18：缺失的盘号（如 0、1、3）只跳过，不能因为 FILE_NOT_FOUND 停止扫描。
    #[test]
    fn missing_disk_error_is_skipped_not_fatal() {
        use super::DiskOpenAction;
        let missing = windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.0;
        assert_eq!(
            super::classify_disk_open_error(missing, 0),
            DiskOpenAction::MissingSkip
        );
        assert_eq!(
            super::classify_disk_open_error(missing, 7),
            DiskOpenAction::MissingSkip
        );
        assert_eq!(
            super::classify_disk_open_error(windows::Win32::Foundation::ERROR_PATH_NOT_FOUND.0, 4),
            DiskOpenAction::MissingSkip
        );
        // 0 号盘权限不足仍是致命诊断；非 0 号盘的其他失败计入 unidentified。
        assert_eq!(
            super::classify_disk_open_error(5, 0),
            DiskOpenAction::FirstFatal
        );
        assert_eq!(
            super::classify_disk_open_error(5, 2),
            DiskOpenAction::Unidentified
        );
    }

    /// P1-18：PartitionCount 与返回长度不一致时必须判定为损坏布局，不能越界读取分区项。
    #[test]
    fn disk_layout_count_must_fit_returned_length() {
        let header = std::mem::offset_of!(super::DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
        let entry = std::mem::size_of::<super::PARTITION_INFORMATION_EX>();
        assert_eq!(super::layout_required_bytes(0, header), Some(header));
        assert_eq!(
            super::layout_required_bytes(1, header + entry),
            Some(header + entry)
        );
        // 截断（少 1 字节）→ 损坏，返回 None。
        assert_eq!(super::layout_required_bytes(1, header + entry - 1), None);
        // 32 KB 返回长度配上天价 PartitionCount → None，而不是越界遍历。
        assert_eq!(super::layout_required_bytes(u32::MAX, 32 * 1024), None);
        assert!(super::layout_required_bytes(128, 32 * 1024).is_some());
        assert!(super::layout_required_bytes(512, 32 * 1024).is_none());
        assert!(super::layout_required_bytes(100, entry * 100 + header).is_some());
    }

    /// P1-18：非磁盘句柄（临时文件）调用布局读取必须安全返回 None，而不是 panic / 越界。
    #[test]
    fn disk_layout_on_non_disk_handle_fails_closed() {
        use std::os::windows::io::AsRawHandle;
        let p = std::env::temp_dir().join(format!("pal-layout-fail-{}.bin", std::process::id()));
        std::fs::write(&p, b"not a disk").unwrap();
        let f = std::fs::File::open(&p).unwrap();
        let h = super::HANDLE(f.as_raw_handle());
        assert!(super::disk_layout(h).is_none());
        drop(f);
        let _ = std::fs::remove_file(&p);
    }
}
