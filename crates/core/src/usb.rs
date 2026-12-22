//! U 盘启动盘写入（方案 A：镜像原样写入物理盘）。
//!
//! - 设备枚举复用 `hw::probe_disks_only()`，只保留 USB 总线、非当前系统盘的磁盘。
//! - 写入 = `CreateFileW(\\.\PhysicalDriveN)` → 锁卷 → 顺序 `WriteFile` → 回读 SHA-256 校验。
//!   全程 Win32，不调盘符、不调 diskpart / format.com，PE 内（SYSTEM）与桌面（提权）通用。
//! - 取消语义：写入与校验中途不可取消，只有设备错误会中断。

use std::ffi::c_void;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sha2::{Digest, Sha256};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, FlushFileBuffers,
    GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, ReadFile,
    SetFilePointerEx, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_READ,
    FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, DISK_EXTENT, DISK_GEOMETRY_EX,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR,
    STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::hw::{BusKind, DiskInfo};

/// 卷锁定 / 卸载 / 刷新分区表控制码（winioctl.h）。
const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
const IOCTL_DISK_UPDATE_PROPERTIES: u32 = 0x0007_0160;

const BUF_SIZE: usize = 1 << 20;
/// 写入阶段占进度条 0–88%，回读校验占 88–100%。
const WRITE_SHARE: f32 = 88.0;

// ---------------------------------------------------------------- 数据模型

#[derive(Debug, Clone)]
pub struct UsbDisk {
    pub index: u32,
    pub model: String,
    pub size: u64,
    /// 是否可移动介质（U 盘通常是）
    pub removable: bool,
    /// 是否包含当前系统卷
    pub is_system: bool,
}

impl UsbDisk {
    /// 「Kingston DataTraveler 32 GB」这类展示名。
    pub fn label(&self) -> String {
        let gb = self.size as f64 / (1024.0 * 1024.0 * 1024.0);
        let cap = if gb >= 1.0 {
            format!("{gb:.0} GB")
        } else {
            format!("{:.0} MB", self.size as f64 / (1024.0 * 1024.0))
        };
        if self.model.is_empty() {
            format!("磁盘 {} · {cap}", self.index)
        } else {
            format!("{} · {cap}", self.model)
        }
    }

    pub fn sub_label(&self) -> String {
        let mut s = if self.removable { "可移动" } else { "USB" }.to_string();
        if self.is_system {
            s.push_str(" · 当前系统盘");
        }
        s
    }
}

fn from_disk(d: &DiskInfo) -> UsbDisk {
    UsbDisk {
        index: d.index,
        model: d.model.clone().unwrap_or_default(),
        size: d.size,
        removable: d.removable,
        is_system: d.parts.iter().any(|p| p.current),
    }
}

/// 列出可写入的 U 盘：USB 总线、有容量、不是当前系统盘。
pub fn list() -> (Vec<UsbDisk>, Vec<String>) {
    let (disks, _unidentified, diag) = crate::hw::probe_disks_only();
    let usb: Vec<UsbDisk> = disks
        .iter()
        .filter(|d| d.bus == BusKind::Usb && d.size > 0)
        .map(from_disk)
        .filter(|d| !d.is_system)
        .collect();
    (usb, diag)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Locking,
    Writing,
    Verifying,
    Done,
    /// 「还原空间」：diskpart 已跑完，正在等格式化后的卷挂上
    Formatting,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Locking => "分区与格式化",
            Phase::Writing => "复制 PE 文件",
            Phase::Verifying => "写入引导",
            Phase::Done => "完成",
            Phase::Formatting => "刷新卷与盘符",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Live {
    pub phase: Option<Phase>,
    pub pct: f32,
    pub bytes: u64,
    pub total: u64,
    pub speed: u64,
    pub err: Option<String>,
    pub done: bool,
    /// 「还原空间」完成后分配到的盘符（写启动盘的流程不用这个字段）
    pub letter: Option<char>,
}

/// 工作线程与 UI 之间的唯一通道（UI 只读快照）。
pub struct Ctl {
    live: Mutex<Live>,
    cancelled: AtomicBool,
}

impl Ctl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            live: Mutex::new(Live::default()),
            cancelled: AtomicBool::new(false),
        })
    }

    pub fn snapshot(&self) -> Live {
        self.live.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn update(&self, f: impl FnOnce(&mut Live)) {
        if let Ok(mut g) = self.live.lock() {
            f(&mut g);
        }
    }

    /// R-03：请求协作式取消；写入循环/阶段边界会看到它并返回取消错误。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// 工作线程失败时回填原因（UI 轮询到 err 即进入中断态）。
    pub fn fail(&self, msg: String) {
        self.update(|l| {
            l.err = Some(msg);
            l.done = false;
        });
    }

    /// QA 截图用：把快照摆成某个阶段 / 百分比（不跑任何真实操作，仅 debug 构建）。
    #[cfg(debug_assertions)]
    pub fn demo_set(&self, phase: Phase, pct: f32) {
        self.update(|l| {
            l.phase = Some(phase);
            l.pct = pct;
        });
    }
}

// ---------------------------------------------------------------- Win32 细节

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_err() -> u32 {
    unsafe { windows::Win32::Foundation::GetLastError().0 }
}

/// 常见错误码 → 用户能读懂的一句话。
pub fn err_text(code: u32) -> String {
    let s = match code {
        5 => "没有管理员权限，无法直接写入磁盘",
        19 => "U 盘处于写保护状态，请先关闭写保护开关",
        21 => "设备未就绪，请重新插拔 U 盘",
        31 => "设备报告了一般性故障，U 盘可能已损坏",
        32 => "U 盘正被其他程序占用",
        1117 => "I/O 错误：写入过程中设备已断开",
        1167 => "设备未连接（U 盘被拔出？）",
        1224 => "文件被占用，无法读取镜像",
        _ => "",
    };
    if s.is_empty() {
        format!("系统错误 {code}")
    } else {
        format!("{s}（错误 {code}）")
    }
}

fn open_path(path: &str, access: u32) -> Result<HANDLE, String> {
    let w = wide(path);
    unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .map_err(|_| err_text(last_err()))
    }
}

fn ioctl(h: HANDLE, code: u32, out: *mut c_void, out_len: u32) -> Result<u32, String> {
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(h, code, None, 0, Some(out), out_len, Some(&mut ret), None)
            .map_err(|_| err_text(last_err()))?;
    }
    Ok(ret)
}

/// 扇区大小（默认 512）。
fn sector_size(h: HANDLE) -> u32 {
    let mut buf = vec![0u8; std::mem::size_of::<DISK_GEOMETRY_EX>() + 64];
    match ioctl(
        h,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        buf.as_mut_ptr() as *mut c_void,
        buf.len() as u32,
    ) {
        Ok(_) => {
            let g = unsafe { &*(buf.as_ptr() as *const DISK_GEOMETRY_EX) };
            let bps = g.Geometry.BytesPerSector;
            if (512..=8192).contains(&bps) {
                bps
            } else {
                512
            }
        }
        Err(_) => 512,
    }
}

fn is_usb(h: HANDLE) -> bool {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut buf = vec![0u8; 1024];
    let mut ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const c_void),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            buf.len() as u32,
            Some(&mut ret),
            None,
        )
        .is_ok()
    };
    if !ok {
        return false;
    }
    let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    d.BusType.0 == 7 // BusTypeUsb
}

/// 读取已打开卷的 disk extents，返回该卷跨越的全部物理盘号。
/// 失败 / 空 extents / 数据不完整都返回 Err —— 归属未知时不能猜一个盘号继续。
fn volume_disk_numbers(h: HANDLE) -> Result<Vec<u32>, String> {
    let mut buf = vec![0u8; 1024];
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            0,
            Some(buf.as_mut_ptr() as *mut c_void),
            buf.len() as u32,
            Some(&mut ret),
            None,
        )
    }
    .map_err(|_| format!("读取卷所在物理盘失败：{}", err_text(last_err())))?;
    unsafe {
        let e = &*(buf.as_ptr() as *const VOLUME_DISK_EXTENTS);
        let n = e.NumberOfDiskExtents as usize;
        // VOLUME_DISK_EXTENTS 只声明了 1 段 Extents，按实际段数算出需要的字节数。
        let need = std::mem::size_of::<VOLUME_DISK_EXTENTS>() - std::mem::size_of::<DISK_EXTENT>()
            + n.saturating_mul(std::mem::size_of::<DISK_EXTENT>());
        if n == 0 || need > buf.len() || (ret as usize) < need {
            return Err("卷的 disk extents 不完整，无法确认所属物理盘".into());
        }
        let list = std::slice::from_raw_parts(e.Extents.as_ptr(), n);
        Ok(list.iter().map(|e| e.DiskNumber).collect())
    }
}

/// 把文件 / 目录路径解析为所在卷，再取卷的全部 disk extents 物理盘号。
/// 任一步失败都返回 Err —— 无法确定归属时由调用方按 fail closed 处理。
fn path_disk_numbers(path: &str) -> Result<Vec<u32>, String> {
    let wpath = wide(path);
    // 卷路径缓冲区留足（系统路径最长可到 32767），成功时系统写入 NUL 结尾。
    let mut vol_path = vec![0u16; 32768];
    unsafe { GetVolumePathNameW(PCWSTR(wpath.as_ptr()), &mut vol_path) }
        .map_err(|_| format!("定位路径所在卷失败：{}", err_text(last_err())))?;
    // 统一转成 `\\?\Volume{GUID}\` 再打开：盘符根 / 目录挂载点 / 卷 GUID 路径都能处理。
    let mut vol_name = vec![0u16; 1024];
    unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(vol_path.as_ptr()), &mut vol_name) }
        .map_err(|_| format!("读取路径所在卷的 GUID 失败：{}", err_text(last_err())))?;
    let name = {
        let end = vol_name
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(vol_name.len());
        String::from_utf16_lossy(&vol_name[..end])
    };
    let h =
        open_path(&name, GENERIC_READ.0).map_err(|e| format!("打不开路径所在的卷 {name}：{e}"))?;
    let res = volume_disk_numbers(h);
    let _ = unsafe { CloseHandle(h) };
    res
}

/// 按盘符只读打开卷并取 disk extents；失败 / 不完整一律返回 None（归属未知）。
pub(crate) fn volume_disks(letter: char) -> Option<Vec<u32>> {
    let h = open_path(&format!("\\\\.\\{letter}:"), GENERIC_READ.0).ok()?;
    let res = volume_disk_numbers(h).ok();
    let _ = unsafe { CloseHandle(h) };
    res
}

/// 锁住并卸载该盘上的所有卷；返回需保持打开的句柄。
fn lock_volumes(disk: u32, ctl: &Ctl) -> Result<Vec<HANDLE>, String> {
    let mut held: Vec<HANDLE> = Vec::new();
    let mut buf = [0u16; 1024];
    let find = match unsafe { FindFirstVolumeW(&mut buf) } {
        Ok(h) => h,
        // 没有卷（空盘）：不需要锁
        Err(_) => return Ok(held),
    };
    let mut guard = 0;
    loop {
        let name = {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        };
        if let Ok(vh) = open_path(&name, (GENERIC_READ | GENERIC_WRITE).0) {
            // 这个卷是否属于目标盘
            let mut ext = vec![0u8; 1024];
            let ok = unsafe {
                DeviceIoControl(
                    vh,
                    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                    None,
                    0,
                    Some(ext.as_mut_ptr() as *mut c_void),
                    ext.len() as u32,
                    None,
                    None,
                )
                .is_ok()
            };
            let on_disk = ok
                && unsafe {
                    let e = &*(ext.as_ptr() as *const VOLUME_DISK_EXTENTS);
                    e.NumberOfDiskExtents > 0 && e.Extents[0].DiskNumber == disk
                };
            if on_disk {
                // 卷占用时给别的程序几秒退让（杀软 / 资源管理器）
                let mut locked = false;
                for _ in 0..50 {
                    if ioctl(vh, FSCTL_LOCK_VOLUME, std::ptr::null_mut(), 0).is_ok() {
                        locked = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                if !locked {
                    let _ = unsafe { CloseHandle(vh) };
                    for h in &held {
                        let _ = unsafe { CloseHandle(*h) };
                    }
                    let _ = unsafe { FindVolumeClose(find) };
                    return Err("U 盘正被其他程序占用，请关闭资源管理器窗口后重试".into());
                }
                let _ = ioctl(vh, FSCTL_DISMOUNT_VOLUME, std::ptr::null_mut(), 0);
                held.push(vh);
                ctl.update(|l| l.phase = Some(Phase::Locking));
            } else {
                let _ = unsafe { CloseHandle(vh) };
            }
        }
        guard += 1;
        let mut next = [0u16; 1024];
        if unsafe { FindNextVolumeW(find, &mut next) }.is_err() || guard > 64 {
            break;
        }
        buf = next;
    }
    let _ = unsafe { FindVolumeClose(find) };
    Ok(held)
}

// ---------------------------------------------------------------- 共享安全闸门

/// 共享安全闸门（`flash_pe` / `restore_space` 动手前都必须调用）：
/// 重新枚举物理磁盘，确认目标仍然存在、是 USB 总线、且不含当前系统卷。
/// 不信任界面缓存里的磁盘列表 / 盘索引；`current` 之外再按 exe / SystemRoot 所在卷的
/// disk extents 复核，避免 PE / 异常环境识别不到系统卷时误清。
fn ensure_usb_target(disk: u32) -> Result<DiskInfo, String> {
    let disks = crate::hw::probe_disks_only().0;
    let Some(d) = disks.into_iter().find(|d| d.index == disk) else {
        return Err("找不到目标 U 盘（可能已经拔出），请重新插好后重试".into());
    };
    if d.bus != BusKind::Usb {
        return Err("目标磁盘不是 USB 设备，已拒绝操作".into());
    }
    if d.parts.iter().any(|p| p.current) {
        return Err("这块盘里含当前系统卷，已拒绝操作".into());
    }
    // 正在运行的本程序 / Windows 目录所在盘也不能清：`current` 靠「盘上有 Windows 目录」
    // 判定，某些环境可能漏判，这里用卷的 disk extents 再兜一层（解析失败不据此误报）。
    let protected = std::env::current_exe()
        .ok()
        .into_iter()
        .chain(std::env::var_os("SystemRoot").map(std::path::PathBuf::from));
    for p in protected {
        let s = p.to_string_lossy();
        if let Ok(ds) = path_disk_numbers(&s) {
            if ds.contains(&disk) {
                return Err("这块盘是当前系统 / 本程序所在磁盘，已拒绝清理".into());
            }
        }
    }
    Ok(d)
}

// ---------------------------------------------------------------- 写入主流程

/// 句柄 RAII 守卫：任何提前返回 / panic 都关闭句柄，避免泄漏与卷锁残留。
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(h: HANDLE) -> Self {
        Self(h)
    }
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
            self.0 = HANDLE::default();
        }
    }
}

/// 原样写入所需的总字节数：按扇区向上取整（尾部补 0）。
/// 0 字节镜像 / 0 扇区 / 乘法溢出都返回错误（纯逻辑，便于测试）。
fn raw_write_total(image_size: u64, sector: u64) -> Result<u64, String> {
    if image_size == 0 {
        return Err("镜像文件是空的".into());
    }
    if sector == 0 {
        return Err("目标盘扇区大小无效".into());
    }
    let blocks = image_size.div_ceil(sector);
    blocks
        .checked_mul(sector)
        .ok_or_else(|| "镜像大小超出可写范围".to_string())
}

/// 写入前容量预检：读不到容量（None）或容量不足都直接拒绝，不能等写到一半才发现。
fn ensure_raw_capacity(image_size: u64, sector: u64, capacity: Option<u64>) -> Result<u64, String> {
    let total = raw_write_total(image_size, sector)?;
    let Some(capacity) = capacity.filter(|c| *c > 0) else {
        return Err("读不到目标 U 盘容量，已拒绝写入".into());
    };
    if total > capacity {
        return Err(format!(
            "U 盘容量不够：镜像含扇区补齐需要 {} 字节，目标盘只有 {} 字节",
            total, capacity
        ));
    }
    Ok(total)
}

/// 目标盘总容量（字节）。读不到返回 None，调用方按 fail closed 拒绝写入。
fn disk_capacity(h: HANDLE) -> Option<u64> {
    let mut buf = vec![0u8; std::mem::size_of::<DISK_GEOMETRY_EX>() + 64];
    ioctl(
        h,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        buf.as_mut_ptr() as *mut c_void,
        buf.len() as u32,
    )
    .ok()?;
    let g = unsafe { &*(buf.as_ptr() as *const DISK_GEOMETRY_EX) };
    (g.DiskSize > 0).then_some(g.DiskSize as u64)
}

/// 把 `iso` 原样写入 `disk`，并回读校验。
///
/// 注意：当前生产主路径是 [`flash_pe`]（分区写入）；本函数保留公共 API（无生产调用），
/// 但同样补齐了 RAII 句柄管理、短读/短写处理与写入前容量预检。
pub fn flash(iso: &str, disk: u32, ctl: &Arc<Ctl>) -> Result<(), String> {
    crate::log::info("usb", &format!("开始写入启动盘：{iso} → 物理磁盘 {disk}"));
    ctl.update(|l| {
        *l = Live {
            phase: Some(Phase::Locking),
            ..Default::default()
        }
    });

    let src = OwnedHandle::new(open_path(iso, GENERIC_READ.0)?);
    let size = {
        let mut li = 0i64;
        unsafe { windows::Win32::Storage::FileSystem::GetFileSizeEx(src.raw(), &mut li) }
            .map_err(|_| format!("读取镜像大小失败：{}", err_text(last_err())))?;
        if li <= 0 {
            0
        } else {
            li as u64
        }
    };
    if size == 0 {
        return Err("镜像文件是空的".into());
    }

    let phys = OwnedHandle::new(open_path(
        &format!("\\\\.\\PhysicalDrive{disk}"),
        (GENERIC_READ | GENERIC_WRITE).0,
    )?);
    if !is_usb(phys.raw()) {
        return Err("目标磁盘不是 USB 设备，已拒绝写入".into());
    }
    let sec = sector_size(phys.raw()) as u64;
    // 容量预检必须在锁卷 / 破坏性写入之前：读不到容量也不猜。
    let total = ensure_raw_capacity(size, sec, disk_capacity(phys.raw()))?;

    // 卷锁句柄也交给 RAII：下面任何分支（包括 ? 提前返回）都会释放。
    let vols: Vec<OwnedHandle> = lock_volumes(disk, ctl)?
        .into_iter()
        .map(OwnedHandle::new)
        .collect();
    let _ = &vols; // 保持卷锁打开直到函数返回

    // ---- 写入 ----
    let mut buf = vec![0u8; BUF_SIZE];
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let started = Instant::now();
    unsafe {
        SetFilePointerEx(src.raw(), 0, None, FILE_BEGIN).ok();
        SetFilePointerEx(phys.raw(), 0, None, FILE_BEGIN)
            .map_err(|_| err_text(last_err()))
            .map(|_| ())?;
    }

    while written < size {
        let want = ((size - written) as usize).min(BUF_SIZE);
        let mut got = 0u32;
        if unsafe { ReadFile(src.raw(), Some(&mut buf[..want]), Some(&mut got), None) }.is_err() {
            return Err(format!("读取镜像失败：{}", err_text(last_err())));
        }
        if got == 0 {
            // 短读 / EOF 不能 break 后补零当成写完了：明确报错。
            return Err(format!("读取镜像提前结束：已读 {written} / {size} 字节"));
        }
        if got as usize > want {
            return Err("读取镜像失败：ReadFile 返回长度越界".into());
        }
        let n = got as usize;
        hasher.update(&buf[..n]);
        // WriteFile 可能短写：循环写满，且校验每次返回长度不超过本次请求。
        let mut off = 0usize;
        while off < n {
            let mut put = 0u32;
            if unsafe { WriteFile(phys.raw(), Some(&buf[off..n]), Some(&mut put), None) }.is_err() {
                return Err(format!("写入 U 盘失败：{}", err_text(last_err())));
            }
            if put == 0 || put as usize > n - off {
                return Err("写入 U 盘失败：WriteFile 返回 0 或长度越界".into());
            }
            off += put as usize;
        }
        written += n as u64;
        let elapsed = started.elapsed().as_secs_f64().max(0.001);
        let speed = (written as f64 / elapsed) as u64;
        let pct = (written as f32 / total as f32) * WRITE_SHARE;
        ctl.update(|l| {
            l.phase = Some(Phase::Writing);
            l.bytes = written;
            l.total = total;
            l.speed = speed;
            l.pct = pct.min(WRITE_SHARE);
        });
    }

    // 尾部补零到一个完整扇区：此时 written == size，差值 < sec <= 8192。
    // 仍分块写并校验返回长度，避免任何情况下 buf[..pad] 越界。
    let mut pad_left = total - written;
    if pad_left > 0 {
        buf.fill(0);
        while pad_left > 0 {
            let n = (pad_left as usize).min(buf.len());
            let mut put = 0u32;
            if unsafe { WriteFile(phys.raw(), Some(&buf[..n]), Some(&mut put), None) }.is_err()
                || put == 0
                || put as usize != n
            {
                return Err(format!(
                    "写入 U 盘失败（尾部补齐）：{}",
                    err_text(last_err())
                ));
            }
            pad_left -= n as u64;
        }
    }
    if unsafe { FlushFileBuffers(phys.raw()) }.is_err() {
        return Err(format!("刷新写缓存失败：{}", err_text(last_err())));
    }

    let src_hash = hasher.finalize();

    // ---- 回读校验 ----
    ctl.update(|l| {
        l.phase = Some(Phase::Verifying);
        l.pct = WRITE_SHARE;
        l.bytes = 0;
        l.speed = 0;
    });
    let mut verify = Sha256::new();
    let mut read_back: u64 = 0;
    let vstart = Instant::now();
    unsafe {
        SetFilePointerEx(phys.raw(), 0, None, FILE_BEGIN)
            .map_err(|_| err_text(last_err()))
            .map(|_| ())?;
    }
    while read_back < size {
        let want = ((size - read_back) as usize).min(BUF_SIZE);
        let mut got = 0u32;
        if unsafe { ReadFile(phys.raw(), Some(&mut buf[..want]), Some(&mut got), None) }.is_err() {
            return Err(format!("回读 U 盘失败：{}", err_text(last_err())));
        }
        if got == 0 {
            break;
        }
        if got as usize > want {
            return Err("回读 U 盘失败：ReadFile 返回长度越界".into());
        }
        let n = got as usize;
        verify.update(&buf[..n]);
        read_back += n as u64;
        let elapsed = vstart.elapsed().as_secs_f64().max(0.001);
        ctl.update(|l| {
            l.bytes = read_back;
            l.speed = (read_back as f64 / elapsed) as u64;
            l.pct = WRITE_SHARE + (read_back as f32 / size as f32) * (100.0 - WRITE_SHARE);
        });
    }

    unsafe {
        let _ = DeviceIoControl(
            phys.raw(),
            IOCTL_DISK_UPDATE_PROPERTIES,
            None,
            0,
            None,
            0,
            None,
            None,
        );
    }

    if read_back != size {
        return Err("回读长度与镜像不一致，盘可能有问题".into());
    }
    if verify.finalize() != src_hash {
        crate::log::error("usb", "回读校验失败：写入内容与镜像不一致");
        return Err("回读校验失败：写入内容与镜像不一致".into());
    }

    ctl.update(|l| {
        l.phase = Some(Phase::Done);
        l.pct = 100.0;
        l.bytes = size;
        l.total = total;
        l.done = true;
    });
    crate::log::info(
        "usb",
        &format!(
            "启动盘写入完成：{} MB · 用时 {:.0} 秒 · sha256 一致",
            size / 1_000_000,
            started.elapsed().as_secs_f64()
        ),
    );
    Ok(())
}

// ---------------------------------------------------------------- 分区写入（FAT32 引导区 + 数据区）

/// 数据分区的文件系统（引导区固定 FAT32）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFs {
    Ntfs,
    Exfat,
}

impl DataFs {
    fn diskpart(self) -> &'static str {
        match self {
            Self::Ntfs => "ntfs",
            Self::Exfat => "exfat",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Ntfs => "NTFS",
            Self::Exfat => "exFAT",
        }
    }
}

fn cancel_error() -> String {
    "已取消操作：U 盘可能停在未完成状态，需要重新写入或还原。".to_string()
}

/// 方案 B：分区写入。FAT32 引导区放 ISO 内容，剩余空间做 NTFS/exFAT 数据区。
///
/// 破坏性：会 `clean` 目标磁盘。调用方必须先让用户确认。
pub fn flash_pe(iso: &str, disk: u32, fs: DataFs, ctl: &Arc<Ctl>) -> Result<(), String> {
    let ext = Path::new(iso)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "iso" {
        return Err("分区写入只支持 ISO；WIM/ESD 不能原样写盘".into());
    }
    // 0) 安全闸门：目标盘索引来自界面列表，可能已经过期；挂载 ISO / 清盘前先重新枚举复核。
    let target = ensure_usb_target(disk)?;
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    // ISO 可能就放在这只 U 盘上：先确认源文件所在卷的物理盘不是目标盘；确认不了（Err）也拒绝。
    let iso_disks =
        path_disk_numbers(iso).map_err(|e| format!("无法确认 ISO 所在物理盘，已拒绝写入：{e}"))?;
    if iso_on_target_disk(&iso_disks, disk) {
        return Err(format!(
            "ISO 位于目标 U 盘（物理磁盘 {disk}）上，清理该盘会连源镜像一起抹掉，已拒绝操作；请先把 ISO 复制到其他磁盘再重试"
        ));
    }
    crate::log::info(
        "usb",
        &format!(
            "开始分区写入：{iso} → 物理磁盘 {disk} · 数据区 {}",
            fs.label()
        ),
    );
    ctl.update(|l| {
        *l = Live {
            phase: Some(Phase::Locking),
            pct: 0.0,
            ..Default::default()
        }
    });

    // 1) 挂载 ISO，收集要复制的文件（不整盘写字节）
    let m = crate::images::mount_iso_root(iso)?;
    let files = collect_tree(&m.root)?;
    if files.is_empty() {
        return Err("ISO 里没有可复制的文件".into());
    }
    let total: u64 = files.iter().map(|(_, _, s)| *s).sum();
    if total == 0 {
        return Err("ISO 内容是空的".into());
    }
    if let Some((_, rel, _)) = files.iter().find(|(_, _, s)| *s >= 4 * 1024 * 1024 * 1024) {
        return Err(format!(
            "ISO 里的 {} 超过 4 GB，FAT32 引导区放不下",
            rel.display()
        ));
    }
    // 先确认 ISO 里真有引导文件，免得清完盘才发现不能启动
    let has = |p: &str| {
        files
            .iter()
            .any(|(_, rel, _)| rel.to_string_lossy().eq_ignore_ascii_case(p))
    };
    let boot_uefi = has("EFI\\BOOT\\BOOTX64.EFI")
        || has("EFI\\BOOT\\BOOTIA32.EFI")
        || has("EFI\\Microsoft\\Boot\\bootmgfw.efi");
    let boot_legacy = has("bootmgr");
    if !boot_uefi && !boot_legacy {
        return Err("ISO 里没有可引导文件（EFI\\BOOT\\BOOTX64.EFI 或 bootmgr）".into());
    }

    // 2) 分区尺寸：引导区 = ISO 内容 + 内容的一半（至少 512 MB）；数据区至少留 256 MB
    let disk_size = target.size;
    if disk_size == 0 {
        return Err("读不到目标 U 盘容量".into());
    }
    let boot_bytes = (total + total / 2).max(512 * 1024 * 1024);
    let boot_mb = boot_bytes.div_ceil(1024 * 1024);
    // Windows 的 FAT32 格式化上限是 32 GB
    if boot_mb > 32 * 1024 {
        return Err("PE 内容超过 21 GB，FAT32 引导区会超过 32 GB 上限".into());
    }
    let data_min = 256u64 * 1024 * 1024;
    if boot_mb * 1024 * 1024 + data_min > disk_size {
        return Err(format!(
            "U 盘容量不够：PE 内容 {:.1} GB，引导区按 1.5 倍需要 {:.1} GB，还要给数据区留至少 0.25 GB",
            total as f64 / (1024.0 * 1024.0 * 1024.0),
            boot_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
        ));
    }

    // 3) diskpart：清盘 → FAT32 引导区（激活）→ 数据区（NTFS/exFAT）
    //    清盘前再次走同一安全闸门：挂载 / 收集 ISO 文件期间目标盘可能被拔出、替换或变成系统盘，
    //    必须重新枚举复核，不能沿用任何缓存结果。
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    let target_now = ensure_usb_target(disk)?;
    if target_now.size != target.size || target_now.model.as_deref() != target.model.as_deref() {
        return Err("目标 U 盘在准备期间发生变化（容量或型号不同），已拒绝清盘".into());
    }
    ctl.update(|l| l.pct = 2.0);
    let script = format!(
        "select disk {disk}\r\n\
         clean\r\n\
         create partition primary size={boot_mb}\r\n\
         format fs=fat32 quick label=PALPE\r\n\
         active\r\n\
         assign\r\n\
         create partition primary\r\n\
         format fs={} quick label=PALDATA\r\n\
         assign\r\n",
        fs.diskpart()
    );
    diskpart_run(&script)?;
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    // diskpart 自动分配盘符，按卷标 + 物理盘归属找回来
    let boot_letter = wait_for_label("PALPE", disk, 40)?;
    let _data_letter = wait_for_label("PALDATA", disk, 40)?;
    crate::log::info(
        "usb",
        &format!("分区完成：引导区 {boot_letter}: · 数据区 {}", fs.label()),
    );

    // 4) 复制 ISO 内容到 FAT32 引导区
    ctl.update(|l| {
        l.phase = Some(Phase::Writing);
        l.pct = 8.0;
        l.bytes = 0;
        l.total = total;
    });
    let dest_root_str = format!("{boot_letter}:\\");
    let dest_root = Path::new(&dest_root_str);
    let mut copied: u64 = 0;
    let started = Instant::now();
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    for (src, rel, _size) in &files {
        let dst = dest_root.join(rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("建目录失败 {}：{e}", parent.display()))?;
        }
        let mut rf =
            std::fs::File::open(src).map_err(|e| format!("打开 {} 失败：{e}", src.display()))?;
        let mut wf =
            std::fs::File::create(&dst).map_err(|e| format!("创建 {} 失败：{e}", rel.display()))?;
        loop {
            if ctl.is_cancelled() {
                return Err(cancel_error());
            }
            let n = rf
                .read(&mut buf)
                .map_err(|e| format!("读取 {} 失败：{e}", src.display()))?;
            if n == 0 {
                break;
            }
            wf.write_all(&buf[..n])
                .map_err(|e| format!("写入 {} 失败：{e}", rel.display()))?;
            copied += n as u64;
            // 按 4 MB 分块上报，进度条 / 速度才能实时动（单个大 WIM 也不会卡在 0%）
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            ctl.update(|l| {
                l.pct = (8.0 + (copied as f32 / total as f32) * 84.0).min(92.0);
                l.bytes = copied;
                l.speed = (copied as f64 / elapsed) as u64;
            });
        }
    }

    // 5) 引导：UEFI 看 EFI\BOOT；Legacy 用 bootsect 写 MBR/引导扇区
    ctl.update(|l| {
        l.phase = Some(Phase::Verifying);
        l.pct = 94.0;
    });
    let uefi_ok = efi_boot_present(&format!("{boot_letter}:\\"));
    let legacy_ok =
        Path::new(&format!("{boot_letter}:\\bootmgr")).is_file() && run_bootsect(boot_letter);
    if !uefi_ok && !legacy_ok {
        return Err(
            "ISO 里没有可引导文件（EFI\\BOOT\\BOOTX64.EFI 或 bootmgr），U 盘可能无法启动".into(),
        );
    }

    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    // 6) 引导区用完就把盘符收回，只让数据区出现在资源管理器里
    let _ = diskpart_run(&format!(
        "select volume {boot_letter}\r\nremove letter={boot_letter}\r\n"
    ));

    ctl.update(|l| {
        l.phase = Some(Phase::Done);
        l.pct = 100.0;
        l.bytes = total;
        l.done = true;
        l.speed = 0;
    });
    crate::log::info("usb", "分区写入完成");
    Ok(())
}

/// ISO 挂载根下递归收集（源路径，相对路径，大小）。
fn collect_tree(root: &str) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf, u64)>, String> {
    fn walk(
        dir: &Path,
        rel: &Path,
        out: &mut Vec<(std::path::PathBuf, std::path::PathBuf, u64)>,
    ) -> Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("读 ISO 目录失败：{e}"))?;
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name();
            let relp = rel.join(&name);
            let md = std::fs::symlink_metadata(&p).map_err(|e| format!("读文件信息失败：{e}"))?;
            if md.is_dir() {
                walk(&p, &relp, out)?;
            } else {
                out.push((p, relp, md.len()));
            }
        }
        Ok(())
    }
    let rootp = Path::new(root);
    let mut out = Vec::new();
    walk(rootp, Path::new(""), &mut out)?;
    Ok(out)
}

fn diskpart_run(script: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("pal-usb-{}.txt", std::process::id()));
    std::fs::write(&path, script).map_err(|e| format!("写 diskpart 脚本失败：{e}"))?;
    let out = {
        let mut c = std::process::Command::new(crate::system32("diskpart.exe"));
        crate::hide_console(&mut c);
        c.arg("/s")
            .arg(&path)
            .output()
            .map_err(|e| format!("启动 diskpart 失败：{e}"))?
    };
    let text = format!(
        "{}{}",
        crate::decode_console(&out.stdout),
        crate::decode_console(&out.stderr)
    );
    let _ = std::fs::remove_file(&path);
    crate::log::info("usb", &format!("diskpart:\n{text}"));
    if !out.status.success() {
        return Err(format!("diskpart 失败：{text}"));
    }
    Ok(text)
}

fn volume_label(letter: char) -> Option<String> {
    let root = wide(&format!("{letter}:\\"));
    let mut label = vec![0u16; 128];
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            Some(&mut label),
            None,
            None,
            None,
            None,
        )
        .ok()?
    };
    let n = label.iter().position(|c| *c == 0).unwrap_or(label.len());
    Some(String::from_utf16_lossy(&label[..n]))
}

/// 源 ISO 所在卷的物理盘里是否包含目标盘（纯函数，便于单测）。
fn iso_on_target_disk(iso_disks: &[u32], disk: u32) -> bool {
    iso_disks.contains(&disk)
}

/// 卷的所有 disk extents 是否都落在目标盘上。
/// 空列表（归属未知）或跨盘卷都不能当成目标盘上的卷。
fn extents_on_target(disks: &[u32], target: u32) -> bool {
    !disks.is_empty() && disks.iter().all(|&d| d == target)
}

/// 从候选卷中挑出目标盘上的目标卷标盘符（纯决策，便于单测）。
/// 仅卷标相同不够：`extents` 必须是该卷全部 disk extents 的物理盘号，
/// 未知（None）或跨盘时都不能选中。
fn pick_volume_letter<'a>(
    label: &str,
    disk: u32,
    candidates: impl IntoIterator<Item = (char, Option<&'a str>, Option<&'a [u32]>)>,
) -> Option<char> {
    candidates.into_iter().find_map(|(letter, found, extents)| {
        (found.is_some_and(|l| l.eq_ignore_ascii_case(label))
            && extents.is_some_and(|e| extents_on_target(e, disk)))
        .then_some(letter)
    })
}

/// 等待目标盘上出现指定卷标的卷并返回其盘符。
/// diskpart 自动分配的盘符要一两秒才出现；同名卷标可能来自其他磁盘，
/// 必须用卷的 disk extents 确认它属于 `disk`，确认不了就不选。
fn wait_for_label(label: &str, disk: u32, tries: usize) -> Result<char, String> {
    for _ in 0..tries {
        let candidates: Vec<(char, Option<String>, Option<Vec<u32>>)> = ('D'..='Z')
            .map(|c| {
                let found = volume_label(c);
                let extents = if found
                    .as_deref()
                    .is_some_and(|l| l.eq_ignore_ascii_case(label))
                {
                    volume_disks(c)
                } else {
                    None
                };
                (c, found, extents)
            })
            .collect();
        if let Some(letter) = pick_volume_letter(
            label,
            disk,
            candidates
                .iter()
                .map(|(c, l, e)| (*c, l.as_deref(), e.as_deref())),
        ) {
            return Ok(letter);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(format!(
        "分区已格式化，但找不到属于物理磁盘 {disk} 且卷标为 {label} 的盘符"
    ))
}

fn efi_boot_present(root: &str) -> bool {
    [
        "EFI\\BOOT\\BOOTX64.EFI",
        "EFI\\BOOT\\BOOTIA32.EFI",
        "EFI\\Microsoft\\Boot\\bootmgfw.efi",
    ]
    .iter()
    .any(|p| Path::new(&format!("{root}{p}")).is_file())
}

fn run_bootsect(letter: char) -> bool {
    let exe = crate::system32("bootsect.exe");
    if !Path::new(&exe).is_file() {
        crate::log::warn("usb", "系统里没有 bootsect.exe，Legacy 引导可能不可用");
        return false;
    }
    let mut c = std::process::Command::new(&exe);
    crate::hide_console(&mut c);
    match c
        .args(["/nt60", &format!("{letter}:"), "/mbr", "/force"])
        .output()
    {
        Ok(o) => {
            let text = format!(
                "{}{}",
                crate::decode_console(&o.stdout),
                crate::decode_console(&o.stderr)
            );
            crate::log::info("usb", &format!("bootsect:\n{text}"));
            o.status.success()
        }
        Err(e) => {
            crate::log::warn("usb", &format!("bootsect 启动失败：{e}"));
            false
        }
    }
}

// ---------------------------------------------------------------- 还原空间（把启动盘恢复成普通空盘）

/// 还原后的卷标：空卷标没法按卷标找回盘符，统一起个「USB」。
pub const RESTORE_LABEL: &str = "USB";

/// 还原结果（给界面显示「已格式化为 exFAT，盘符 E:」）。
#[derive(Debug, Clone)]
pub struct RestoreInfo {
    /// 格式化后分配到的盘符（'D'..'Z'）
    pub letter: char,
}

/// 把启动盘还原成一块普通的空 U 盘：清掉分区表 → 单分区 → 快速格式化。
///
/// 破坏性：`clean` 会抹掉整块盘，PE 文件和盘里的所有数据都会消失。
/// 调用方必须先让用户显式确认（界面上的勾选 + 危险按钮）。
pub fn restore_space(disk: u32, fs: DataFs, ctl: &Arc<Ctl>) -> Result<RestoreInfo, String> {
    // 1) 共享安全闸门：只碰存在、USB 总线、且不含当前系统卷的盘（exe / 系统盘复核也在同一处）。
    //    （界面选的索引来自同一次枚举，但真到动手前再核一遍，避免列表过期后误清系统盘。）
    let d = ensure_usb_target(disk)?;
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    crate::log::info(
        "usb",
        &format!(
            "开始还原空间：物理磁盘 {disk} · {} · {} GB · {}",
            d.model.as_deref().unwrap_or("?"),
            d.size / 1_000_000_000,
            fs.label()
        ),
    );
    ctl.update(|l| {
        *l = Live {
            phase: Some(Phase::Locking),
            pct: 3.0,
            ..Default::default()
        }
    });

    // 2) 一条脚本走完「清盘 → 单分区 → 快速格式化 → 分配盘符」。
    //    和写启动盘用的是同一套 diskpart 顺序（那条路径已经在真机上验证过），
    //    拆成两次调用反而可能撞上「磁盘还在重新枚举」的瞬时错误。
    //    分区风格沿用磁盘原有：U 盘基本都是 MBR，不做转换（转 GPT 反而可能让老 BIOS 认不到）。
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    diskpart_run(&format!(
        "select disk {disk}\r\n\
         clean\r\n\
         create partition primary\r\n\
         format fs={} quick label={RESTORE_LABEL}\r\n\
         assign\r\n",
        fs.diskpart()
    ))?;
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    ctl.update(|l| {
        l.phase = Some(Phase::Formatting);
        l.pct = 92.0;
    });

    // 3) 卷真的挂上了才算完成：按卷标 + 物理盘归属找回盘符（diskpart 分配盘符要一两秒）
    let letter = wait_for_label(RESTORE_LABEL, disk, 40)?;
    if ctl.is_cancelled() {
        return Err(cancel_error());
    }
    ctl.update(|l| {
        l.phase = Some(Phase::Done);
        l.pct = 100.0;
        l.done = true;
        l.letter = Some(letter);
    });
    crate::log::info(
        "usb",
        &format!(
            "还原空间完成：{letter}: · {} · 卷标 {RESTORE_LABEL}",
            fs.label()
        ),
    );
    Ok(RestoreInfo { letter })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 安全闸门：目标盘不存在时必须直接报错返回，绝不调用 diskpart。
    /// （用不存在的索引跑，不会碰任何真实磁盘。）
    #[test]
    fn restore_refuses_unknown_disk() {
        let ctl = Ctl::new();
        let err = restore_space(9999, DataFs::Exfat, &ctl).unwrap_err();
        assert!(err.contains("找不到目标 U 盘"), "unexpected: {err}");
        // 失败路径也必须留下可读的错误快照，UI 才能显示原因
        let live = ctl.snapshot();
        assert_eq!(live.letter, None);
    }

    /// 共享安全闸门：不存在的盘索引直接拒绝（不碰真实磁盘，也不会调 diskpart）。
    #[test]
    fn gate_refuses_unknown_disk() {
        let err = ensure_usb_target(9998).unwrap_err();
        assert!(err.contains("找不到目标 U 盘"), "unexpected: {err}");
    }

    /// flash_pe 在挂载 ISO / 调 diskpart 之前必须先过同一安全闸门：
    /// 用不存在的目标盘索引 + 不存在的 ISO 路径验证（绝不执行 diskpart / 动真实磁盘）。
    #[test]
    fn flash_pe_refuses_unknown_disk() {
        let ctl = Ctl::new();
        let err = flash_pe("Z:\\no-such\\fake.iso", 9998, DataFs::Exfat, &ctl).unwrap_err();
        assert!(err.contains("找不到目标 U 盘"), "unexpected: {err}");
        assert_eq!(ctl.snapshot().letter, None);
    }

    /// 源 ISO 所在物理盘包含目标盘时必须判定为冲突（多段 extents 任一命中都算）。
    #[test]
    fn iso_on_target_disk_detects_conflict() {
        assert!(iso_on_target_disk(&[3, 5], 5));
        assert!(iso_on_target_disk(&[5], 5));
        assert!(!iso_on_target_disk(&[3, 4], 5));
        assert!(!iso_on_target_disk(&[], 5));
    }

    /// 卷归属判定：空 extents（未知）、跨盘卷都不能算作目标盘上的卷。
    #[test]
    fn extents_must_all_be_on_target_disk() {
        assert!(extents_on_target(&[5], 5));
        assert!(extents_on_target(&[5, 5], 5));
        assert!(!extents_on_target(&[], 5));
        assert!(!extents_on_target(&[5, 6], 5));
        assert!(!extents_on_target(&[6], 5));
    }

    /// 卷标决策：同名卷标只有同时满足 disk extents 全部属于目标盘才能选中。
    #[test]
    fn pick_label_requires_target_disk_extents() {
        let candidates = [
            ('E', Some("PALPE"), Some(vec![2u32])), // 同名卷标但在别的盘
            ('F', Some("PALPE"), None),             // 归属未知
            ('G', Some("PALPE"), Some(vec![3u32, 4u32])), // 跨盘卷（含目标盘也不能选）
        ];
        let got = pick_volume_letter(
            "PALPE",
            5,
            candidates.iter().map(|(c, l, e)| (*c, *l, e.as_deref())),
        );
        assert_eq!(got, None);

        // 目标盘上的同名卷标（不区分大小写）才可选。
        let candidates = [
            ('E', Some("PALPE"), Some(vec![2u32])),
            ('F', Some("PALPE"), None),
            ('H', Some("palpe"), Some(vec![5u32])),
        ];
        let got = pick_volume_letter(
            "PALPE",
            5,
            candidates.iter().map(|(c, l, e)| (*c, *l, e.as_deref())),
        );
        assert_eq!(got, Some('H'));

        // 卷标不同即使属于目标盘也不能选。
        let other = [('H', Some("PALDATA"), Some(vec![5u32]))];
        let got = pick_volume_letter(
            "PALPE",
            5,
            other.iter().map(|(c, l, e)| (*c, *l, e.as_deref())),
        );
        assert_eq!(got, None);
    }

    /// P1-17：旧 flash 接口写入前必须预检容量；容量不足 / 读不到容量 / 空镜像都不能开写。
    #[test]
    fn raw_flash_capacity_precheck_rejects_short_or_unknown_disk() {
        // 1000 字节按 512 扇区补齐 = 1024。
        assert_eq!(super::raw_write_total(1000, 512), Ok(1024));
        assert_eq!(super::raw_write_total(1024, 512), Ok(1024));
        assert_eq!(super::ensure_raw_capacity(1000, 512, Some(1024)), Ok(1024));
        assert_eq!(super::ensure_raw_capacity(1024, 4096, Some(4096)), Ok(4096));
        let e = super::ensure_raw_capacity(1000, 512, Some(512)).unwrap_err();
        assert!(e.contains("容量不够"), "unexpected: {e}");
        // 补零后的总长度也必须算进容量校验（1000 <= 1000，但补齐后 1024 > 1000）。
        let e = super::ensure_raw_capacity(1000, 512, Some(1000)).unwrap_err();
        assert!(e.contains("容量不够"), "unexpected: {e}");
        for cap in [None, Some(0)] {
            let e = super::ensure_raw_capacity(1000, 512, cap).unwrap_err();
            assert!(e.contains("读不到目标 U 盘容量"), "unexpected: {e}");
        }
        assert!(super::ensure_raw_capacity(0, 512, Some(1024)).is_err());
        assert!(super::ensure_raw_capacity(1000, 0, Some(1024)).is_err());
        // 乘法溢出必须报错而不是 panic / 回绕成小值。
        assert!(super::raw_write_total(u64::MAX, 4096).is_err());
        assert!(super::ensure_raw_capacity(u64::MAX, 4096, Some(u64::MAX)).is_err());
    }

    /// P1-17：RAII 守卫离开作用域时必须关闭句柄（旧接口错误路径会泄漏）。
    #[test]
    fn owned_handle_closes_on_drop() {
        use windows::Win32::Foundation::GetHandleInformation;
        use windows::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let p = std::env::temp_dir().join(format!("pal-usb-raii-{}.bin", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        let h = super::open_path(&p.to_string_lossy(), GENERIC_READ.0).unwrap();
        // 记录原文件身份：其他测试线程可能在 close 后立刻复用同一个句柄数值。
        let mut before = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(h, &mut before) }.unwrap();
        {
            let guard = super::OwnedHandle::new(h);
            let mut flags = 0u32;
            assert!(unsafe { GetHandleInformation(guard.raw(), &mut flags) }.is_ok());
        }
        let mut flags = 0u32;
        let after = unsafe { GetHandleInformation(h, &mut flags) };
        // 句柄值被并行测试复用不代表原文件仍被打开：只有仍指向同一个文件才失败。
        let mut still_original = false;
        if after.is_ok() {
            let mut now = BY_HANDLE_FILE_INFORMATION::default();
            if unsafe { GetFileInformationByHandle(h, &mut now) }.is_ok() {
                still_original = now.dwVolumeSerialNumber == before.dwVolumeSerialNumber
                    && now.nFileIndexHigh == before.nFileIndexHigh
                    && now.nFileIndexLow == before.nFileIndexLow;
            }
        }
        assert!(
            !still_original,
            "dropping OwnedHandle must close the raw handle"
        );
        let _ = std::fs::remove_file(&p);
    }
}
