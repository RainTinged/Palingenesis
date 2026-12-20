//! wimlib 集成：读 WIM / ESD 镜像的元数据（不解包）。
//!
//! 约束（与 `hw.rs` 的 fveapi/tbs 一致）：
//! - `libwim-15.dll` 一律 `LoadLibraryW` + `GetProcAddress` 动态加载，**不进导入表**；
//!   DLL 不在 → `None`，调用方降级，不崩。
//! - 只读：打开 → `wimlib_get_wim_info` + `wimlib_get_image_property` → `wimlib_free`。
//!   XML 由 wimlib 内部持有，用 property 接口取字段，避免自己解析和释放缓冲。
//! - 许可：wimlib 为 LGPL-2.1-or-later，随包附 `vendor/wimlib/COPYING.LGPL.txt`。

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH,
};

// ---------------------------------------------------------------- 原始结构 / 入口

/// `struct wimlib_wim_info`（只声明用到的字段，尾部保留位必须占位保证布局一致）。
#[repr(C)]
#[derive(Default)]
struct WimInfoRaw {
    guid: [u8; 16],
    image_count: u32,
    boot_index: u32,
    wim_version: u32,
    chunk_size: u32,
    part_number: u16,
    total_parts: u16,
    compression_type: i32,
    total_bytes: u64,
    flags: u32,
    reserved: [u32; 9],
}

// x64 上该结构 88 字节（16 GUID + 4×4 + 2×2 + 4 + 8 + 4 flags + 36 reserved）
const _: () = assert!(std::mem::size_of::<WimInfoRaw>() == 88);

type WimStruct = *mut c_void;

/// wimlib 在 Windows 上是 cdecl，用 `extern "C"`。
struct Api {
    open: unsafe extern "C" fn(PCWSTR, i32, *mut WimStruct) -> i32,
    info: unsafe extern "C" fn(WimStruct, *mut WimInfoRaw) -> i32,
    property: unsafe extern "C" fn(WimStruct, i32, PCWSTR) -> *const u16,
    free: unsafe extern "C" fn(WimStruct),
    error_string: unsafe extern "C" fn(i32) -> *const u16,
    version: unsafe extern "C" fn() -> u32,
    /// 分卷 WIM：把其余分卷登记为资源文件（首卷只有元数据）
    reference: unsafe extern "C" fn(WimStruct, PCWSTR, i32, i32) -> i32,
    /// 进度回调：解压时按字节回报（不用解析命令输出）
    register_progress:
        unsafe extern "C" fn(WimStruct, unsafe extern "C" fn(i32, *const c_void, *mut c_void) -> i32, *mut c_void),
    /// 直接解压某个镜像到目录
    extract_image: unsafe extern "C" fn(WimStruct, i32, PCWSTR, i32) -> i32,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let h = load_library()?;
        Some(Api {
            open: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(PCWSTR, i32, *mut WimStruct) -> i32,
            >(GetProcAddress(h, windows::core::s!("wimlib_open_wim"))?),
            info: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(WimStruct, *mut WimInfoRaw) -> i32,
            >(GetProcAddress(h, windows::core::s!("wimlib_get_wim_info"))?),
            property: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(WimStruct, i32, PCWSTR) -> *const u16,
            >(GetProcAddress(h, windows::core::s!("wimlib_get_image_property"))?),
            free: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(WimStruct),
            >(GetProcAddress(h, windows::core::s!("wimlib_free"))?),
            error_string: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(i32) -> *const u16,
            >(GetProcAddress(h, windows::core::s!("wimlib_get_error_string"))?),
            version: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn() -> u32,
            >(GetProcAddress(h, windows::core::s!("wimlib_get_version"))?),
            reference: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(WimStruct, PCWSTR, i32, i32) -> i32,
            >(GetProcAddress(h, windows::core::s!("wimlib_reference_resource_files"))?),
            register_progress: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(
                    WimStruct,
                    unsafe extern "C" fn(i32, *const c_void, *mut c_void) -> i32,
                    *mut c_void,
                ),
            >(GetProcAddress(h, windows::core::s!("wimlib_register_progress_function"))?),
            extract_image: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "C" fn(WimStruct, i32, PCWSTR, i32) -> i32,
            >(GetProcAddress(h, windows::core::s!("wimlib_extract_image"))?),
        })
    })
    .as_ref()
}

/// 按「exe 目录 → Tools → 上级目录 → vendor\wimlib」的顺序找 `libwim-15.dll`。
///
/// 安全约束：私有 DLL 只能来自**程序目录的绝对路径**，不接受裸文件名 / 相对路径 /
/// 当前目录 / PATH 查找；加载时用 `LOAD_WITH_ALTERED_SEARCH_PATH`，依赖也只在
/// DLL 所在目录与系统目录里找。这样提权进程不会被工作目录里的同名 DLL 劫持。
fn dll_candidates(
    exe_dir: &std::path::Path,
    sibling: Option<std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    let exe_dir = exe_dir.to_path_buf();
    let mut cands: Vec<std::path::PathBuf> = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        // 只保留绝对路径并去重；".\\libwim-15.dll" 这类相对候选一律丢弃。
        if p.is_absolute() && !cands.iter().any(|x| x == &p) {
            cands.push(p);
        }
    };
    if let Some(p) = sibling {
        push(p);
    }
    push(exe_dir.join("libwim-15.dll"));
    push(exe_dir.join("Tools").join("libwim-15.dll"));
    push(exe_dir.join("tools").join("libwim-15.dll"));
    // 用户把 exe 从解压包里单独拷出来时，DLL 往往还在上一级/上两级
    let mut d = exe_dir.clone();
    for _ in 0..3 {
        if d.pop() {
            push(d.join("libwim-15.dll"));
        } else {
            break;
        }
    }
    // 开发期：exe 在 target\debug，仓库根在 ../../vendor\wimlib
    push(exe_dir.join("vendor").join("wimlib").join("libwim-15.dll"));
    if let Some(up2) = exe_dir.parent().and_then(|p| p.parent()) {
        push(up2.join("vendor").join("wimlib").join("libwim-15.dll"));
    }
    cands
}

fn load_library() -> Option<windows::Win32::Foundation::HMODULE> {
    let exe = crate::exe_dir();
    let sibling = crate::sibling_file("libwim-15.dll");
    for c in dll_candidates(std::path::Path::new(&exe), sibling) {
        // R-05：候选路径即使来自程序目录/上级目录，内容也必须匹配固定哈希才允许加载。
        let matches = crate::images::sha256_file(&c.to_string_lossy(), None)
            .map(|got| got.eq_ignore_ascii_case(crate::WIMLIB_DLL_SHA256))
            .unwrap_or(false);
        if !matches {
            if c.is_file() {
                crate::log::warn("wim", &format!("拒绝加载哈希不匹配的 libwim-15.dll：{}", c.display()));
            }
            continue;
        }
        let w = to_wide(&c.to_string_lossy());
        if let Ok(h) = unsafe {
            LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
        } {
            return Some(h);
        }
    }
    None
}

// ---------------------------------------------------------------- 数据模型

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WimImage {
    /// 1 起的镜像序号
    pub index: u32,
    /// XML `NAME`（决定安装哪个镜像的标识）
    pub name: Option<String>,
    /// XML `DISPLAYNAME`（界面上给人看的名字）
    pub display_name: Option<String>,
    /// XML `WINDOWS/EDITIONID`（如 Professional）
    pub edition: Option<String>,
    /// XML `WINDOWS/INSTALLATIONTYPE`（Client / Server / WindowsPE …）
    pub installation_type: Option<String>,
    /// XML `WINDOWS/ARCH`（0=x86 5=arm 9=x64 12=arm64 …），缺失为 None
    pub arch: Option<u32>,
    /// `MAJOR.MINOR.BUILD`（含 SPBUILD 时为四段，如 10.0.26300.9457）
    pub version: Option<String>,
    /// XML `CREATIONTIME`（本地时间，`YYYY/MM/DD HH:MM`）
    pub created: Option<String>,
    /// 该镜像未压缩总大小（XML `TOTALBYTES`）
    pub bytes: Option<u64>,
}

impl WimImage {
    /// 是否是可安装的 Windows 映像（排除 Windows Setup Media / Windows PE / Windows Setup 等辅助映像）。
    /// 旧格式缺少 INSTALLATIONTYPE 时按名字保守排除，不误伤正常安装映像。
    pub fn is_install_image(&self) -> bool {
        if let Some(t) = self.installation_type.as_deref().filter(|t| !t.trim().is_empty()) {
            return t.eq_ignore_ascii_case("Client") || t.eq_ignore_ascii_case("Server");
        }
        if self.edition.as_deref().is_some_and(|e| e.eq_ignore_ascii_case("WindowsPE")) {
            return false;
        }
        // Win7/8/8.1 等旧镜像常缺 INSTALLATIONTYPE：NAME 和 DISPLAYNAME 都检查，
        // 任一出现辅助映像特征就排除，其它按正常安装映像保留。
        let label = format!(
            "{} {}",
            self.name.as_deref().unwrap_or(""),
            self.display_name.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        !(label.contains("setup media") || label.contains("windows pe") || label.contains("windows setup"))
    }
}

#[derive(Debug, Clone, Default)]
pub struct WimFile {
    pub path: String,
    pub image_count: u32,
    pub boot_index: u32,
    /// 文件自身的总字节（wimlib info，不含 XML/完整性表）
    pub total_bytes: Option<u64>,
    /// "LZX" / "LZMS" / "XPRESS" / "NONE"
    pub compression: Option<String>,
    /// 拆分卷序号 (当前, 总数)
    pub part: Option<(u16, u16)>,
    pub images: Vec<WimImage>,
}

impl WimFile {
    /// 纯文本转储（`--wim-dump` 用）。
    pub fn dump(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "wim: {}\n  images={} boot={} compression={:?} part={:?} total={}\n",
            self.path,
            self.image_count,
            self.boot_index,
            self.compression,
            self.part,
            self.total_bytes.map(gib_text).unwrap_or_else(|| "?".into())
        ));
        for im in &self.images {
            s.push_str(&format!(
                "  [{}] name={:?} display={:?} edition={:?} arch={:?} ver={:?} created={:?} bytes={}\n",
                im.index,
                im.name,
                im.display_name,
                im.edition,
                im.arch,
                im.version,
                im.created,
                im.bytes.map(gib_text).unwrap_or_else(|| "?".into())
            ));
        }
        s
    }
}

// ---------------------------------------------------------------- 入口

/// wimlib 是否可用（DLL 在、入口齐）。
pub fn available() -> bool {
    api().is_some()
}

/// wimlib 版本号（major.minor.patch），不可用为 `None`。
pub fn version() -> Option<String> {
    let a = api()?;
    let v = unsafe { (a.version)() };
    Some(format!("{}.{}.{}", v >> 20, (v >> 10) & 0x3ff, v & 0x3ff))
}

/// 打开一个 WIM/ESD 读元数据。失败原因带 wimlib 的错误串，便于界面/Dump 展示。
pub fn probe(path: &str) -> Result<WimFile, String> {
    let a = api().ok_or_else(|| "libwim-15.dll 不可用".to_string())?;
    let wide = to_wide(path);
    let mut wim: WimStruct = std::ptr::null_mut();
    let rc = unsafe { (a.open)(PCWSTR(wide.as_ptr()), 0, &mut wim) };
    if rc != 0 || wim.is_null() {
        return Err(err_text(a, rc));
    }
    let out = read_meta(a, wim, path);
    unsafe { (a.free)(wim) };
    out
}

/// 打开分卷 WIM（`install.swm` + `install2.swm…`）：首卷读元数据，其余卷登记为资源文件。
/// 元数据（版本列表）本来就在首卷里；登记资源是为了后续「应用映像」能读到所有数据。
pub fn probe_parts(parts: &[String]) -> Result<WimFile, String> {
    let Some(first) = parts.first() else {
        return Err("没有分卷文件".to_string());
    };
    let a = api().ok_or_else(|| "libwim-15.dll 不可用".to_string())?;
    let wide = to_wide(first);
    let mut wim: WimStruct = std::ptr::null_mut();
    let rc = unsafe { (a.open)(PCWSTR(wide.as_ptr()), 0, &mut wim) };
    if rc != 0 || wim.is_null() {
        return Err(err_text(a, rc));
    }
    // WIMLIB_REF_FLAG_GLOB_ENABLE | GLOB_ERR_IF_NO_MATCH；
    // 只是登记数据卷，失败不影响读元数据（版本列表在首卷的 XML 里），所以不让它中断扫描。
    for p in &parts[1..] {
        let w = to_wide(p);
        let _ = unsafe { (a.reference)(wim, PCWSTR(w.as_ptr()), 3, 0) };
    }
    let out = read_meta(a, wim, first);
    unsafe { (a.free)(wim) };
    out
}

/// 本进程累计写入字节（`IO_COUNTERS.WriteTransferCount`）。
/// 用它算进度：解压就在本进程里发生，写入量直接反映真实进度，
/// 不受其它程序影响，也不依赖工具的输出格式。
pub fn process_write_bytes() -> Option<u64> {
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
    let mut c = IO_COUNTERS::default();
    unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut c) }.ok()?;
    Some(c.WriteTransferCount)
}

/// 用 wimlib 库解压镜像，进度 = 本进程已写入字节 / 镜像未压缩大小。
/// 不解析命令行输出、也不看磁盘剩余空间（那个会被别的东西干扰）。
/// 回调参数：`(百分比, 已写入字节, 总字节)`。
pub fn extract_image_counted<F>(path: &str, index: u32, target: &str, total: u64, on: F) -> Result<(), String>
where
    F: FnMut(f32, u64, u64),
{
    let parts = [path.to_string()];
    extract_image_counted_parts(path, &parts, index, target, total, on)
}

/// 与 [`extract_image_counted`] 相同，但对分卷 WIM 先登记全部资源卷。
/// 缺一卷或登记失败会在解压前直接返回错误，不会把不完整内容写入目标。
pub fn extract_image_counted_parts<F>(
    path: &str,
    parts: &[String],
    index: u32,
    target: &str,
    total: u64,
    on: F,
) -> Result<(), String>
where
    F: FnMut(f32, u64, u64),
{
    extract_image_impl(path, parts, index, target, total, Some(on))
}

/// 不需要回调的解压入口：不向 wimlib 注册进度回调，wimlib 不会进入 trampoline，
/// 因而不会为了空闭包反复调用 GetProcessIoCounters。需要进度的调用方请像部署流程一样
/// 用独立监控线程轮询 [`process_write_bytes`] 并自行节流。
pub fn extract_image_parts(
    path: &str,
    parts: &[String],
    index: u32,
    target: &str,
) -> Result<(), String> {
    extract_image_impl::<fn(f32, u64, u64)>(path, parts, index, target, 0, None)
}

fn extract_image_impl<F>(
    path: &str,
    parts: &[String],
    index: u32,
    target: &str,
    total: u64,
    on: Option<F>,
) -> Result<(), String>
where
    F: FnMut(f32, u64, u64),
{
    struct Cb<F> {
        f: F,
        total: u64,
        base: u64,
        last: u64,
        min_gap: std::time::Duration,
        last_at: std::time::Instant,
    }

    unsafe extern "C" fn trampoline<F: FnMut(f32, u64, u64)>(
        _msg: i32,
        _info: *const c_void,
        ctx: *mut c_void,
    ) -> i32 {
        let cb = &mut *(ctx as *mut Cb<F>);
        if cb.total == 0 || cb.last >= cb.total {
            return 0;
        }
        let now = std::time::Instant::now();
        // 先看是否已经走过节流间隔，再决定要不要做系统调用取 I/O 计数；
        // 间隔内直接返回 0，不再每次都调用 process_write_bytes()。
        if now.duration_since(cb.last_at) < cb.min_gap {
            return 0;
        }
        let Some(w) = process_write_bytes() else { return 0 };
        let done = w.saturating_sub(cb.base).min(cb.total);
        if done < cb.last {
            return 0;
        }
        // 大镜像按 min_gap 节流；最后一次进度在解压成功后统一补发（见函数末尾），
        // 不再为了判断「是否到 100%」而在节流间隔内做系统调用。
        cb.last = done;
        cb.last_at = now;
        let pct = (done as f64 / cb.total as f64 * 100.0) as f32;
        (cb.f)(pct, done, cb.total);
        0
    }

    let a = api().ok_or_else(|| "libwim-15.dll 不可用".to_string())?;
    let wide = to_wide(path);
    let mut wim: WimStruct = std::ptr::null_mut();
    let rc = unsafe { (a.open)(PCWSTR(wide.as_ptr()), 0, &mut wim) };
    if rc != 0 || wim.is_null() {
        return Err(err_text(a, rc));
    }
    for part in parts {
        if part.eq_ignore_ascii_case(path) {
            continue;
        }
        let w = to_wide(part);
        let rc = unsafe { (a.reference)(wim, PCWSTR(w.as_ptr()), 3, 0) };
        if rc != 0 {
            let msg = err_text(a, rc);
            unsafe { (a.free)(wim) };
            return Err(format!("登记分卷 {part} 失败：{msg}"));
        }
    }
    let mut cb = on.map(|f| Cb {
        f,
        total,
        base: process_write_bytes().unwrap_or(0),
        last: 0,
        min_gap: std::time::Duration::from_millis(150),
        last_at: std::time::Instant::now() - std::time::Duration::from_secs(1),
    });
    if let Some(cb) = cb.as_mut() {
        unsafe {
            (a.register_progress)(wim, trampoline::<F>, cb as *mut _ as *mut c_void)
        };
    }
    let tw = to_wide(target);
    let rc = unsafe { (a.extract_image)(wim, index as i32, PCWSTR(tw.as_ptr()), 0) };
    unsafe { (a.free)(wim) };
    if rc == 0 {
        // 成功时补发最后一次 100%：节流可能跳过了 wimlib 最后几个进度事件，调用方仍应看到完成。
        if let Some(cb) = cb.as_mut() {
            if cb.total > 0 && cb.last < cb.total {
                cb.last = cb.total;
                (cb.f)(100.0, cb.total, cb.total);
            }
        }
        Ok(())
    } else {
        Err(err_text(a, rc))
    }
}


/// 读 `wimlib_wim_info` + 每个镜像的属性（`probe` / `probe_parts` 共用）。
fn read_meta(a: &Api, wim: WimStruct, path: &str) -> Result<WimFile, String> {
    let mut info = WimInfoRaw::default();
    let rc = unsafe { (a.info)(wim, &mut info) };
    if rc != 0 {
        return Err(err_text(a, rc));
    }
    let mut out = WimFile {
        path: path.to_string(),
        ..Default::default()
    };
    out.image_count = info.image_count;
    out.boot_index = info.boot_index;
    out.total_bytes = Some(info.total_bytes);
    out.compression = Some(compression_name(info.compression_type).to_string());
    out.part = Some((info.part_number, info.total_parts));
    for i in 1..=info.image_count as i32 {
        out.images.push(read_image(a, wim, i));
    }
    Ok(out)
}

/// 扫描目录（不递归）下的 `.wim` / `.esd` / `.swm`，逐个读元数据。
pub fn scan(dir: &str) -> Vec<(String, Result<WimFile, String>)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "wim" | "esd" | "swm") {
            continue;
        }
        let path = p.to_string_lossy().to_string();
        let r = probe(&path);
        out.push((path, r));
    }
    out.sort_by_key(|a| a.0.to_lowercase());
    out
}

// ---------------------------------------------------------------- 内部

fn read_image(a: &Api, wim: WimStruct, index: i32) -> WimImage {
    let mut im = WimImage {
        index: index as u32,
        ..Default::default()
    };
    let get = |prop: &str| -> Option<String> {
        let w = to_wide(prop);
        let p = unsafe { (a.property)(wim, index, PCWSTR(w.as_ptr())) };
        if p.is_null() {
            return None;
        }
        let s = wstr(p);
        if s.is_empty() { None } else { Some(s) }
    };
    im.name = get("NAME");
    im.display_name = get("DISPLAYNAME").or_else(|| im.name.clone());
    im.edition = get("WINDOWS/EDITIONID");
    im.installation_type = get("WINDOWS/INSTALLATIONTYPE");
    im.arch = get("WINDOWS/ARCH").and_then(|s| s.parse().ok());
    im.bytes = get("TOTALBYTES").and_then(|s| s.parse().ok());
    im.created = creation_text(&get);
    let major = get("WINDOWS/VERSION/MAJOR");
    let minor = get("WINDOWS/VERSION/MINOR");
    let build = get("WINDOWS/VERSION/BUILD");
    let spbuild = get("WINDOWS/VERSION/SPBUILD");
    if let (Some(a), Some(b), Some(c)) = (major, minor, build) {
        im.version = Some(match spbuild.as_deref().filter(|s| *s != "0") {
            Some(sp) => format!("{a}.{b}.{c}.{sp}"),
            None => format!("{a}.{b}.{c}"),
        });
    }
    im
}

/// `CREATIONTIME/{HIGHPART,LOWPART}` = FILETIME（UTC）→ 本地时间文本。
fn creation_text(get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let hi = parse_u64(&get("CREATIONTIME/HIGHPART")?)?;
    let lo = parse_u64(&get("CREATIONTIME/LOWPART")?)?;
    let ft = (hi << 32) | lo;
    if ft == 0 {
        return None;
    }
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let f = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&f, &mut utc).is_err() {
            return None;
        }
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    let t = if local.wYear != 0 { local } else { utc };
    Some(format!(
        "{:04}/{:02}/{:02} {:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute
    ))
}

/// XML 里的数字：`CREATIONTIME/*` 是 0x 十六进制，其余是十进制。
fn parse_u64(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

fn compression_name(t: i32) -> &'static str {
    match t {
        1 => "XPRESS",
        2 => "LZX",
        3 => "LZMS",
        _ => "NONE",
    }
}

fn err_text(a: &Api, code: i32) -> String {
    let p = unsafe { (a.error_string)(code) };
    if p.is_null() {
        format!("wimlib 错误 {code}")
    } else {
        format!("{}（{code}）", wstr(p))
    }
}

fn wstr(p: *const u16) -> String {
    let mut n = 0usize;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
            if n > 8192 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn gib_text(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1}G", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1 << 20 {
        format!("{:.0}M", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{b}B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P1-22：私有 DLL 只能从基于 exe 目录拼出的绝对路径加载；
    /// 旧的裸文件名 / 相对 vendor 路径不能出现在候选里。
    #[test]
    fn private_dll_candidates_are_absolute_and_never_bare() {
        let exe = std::path::Path::new(r"C:\Apps\Palingenesis\bin");
        let pretending = std::path::PathBuf::from(r"C:\Apps\Palingenesis\bin\libwim-15.dll");
        let c = dll_candidates(exe, Some(pretending));
        assert!(!c.is_empty());
        for p in &c {
            assert!(p.is_absolute(), "candidate not absolute: {p:?}");
            assert_eq!(
                p.file_name().and_then(|s| s.to_str()),
                Some("libwim-15.dll")
            );
        }
        assert!(c.contains(&exe.join("libwim-15.dll")));
        assert!(c.contains(&exe.join("vendor").join("wimlib").join("libwim-15.dll")));
        assert!(c
            .iter()
            .any(|p| p == std::path::Path::new(r"C:\Apps\vendor\wimlib\libwim-15.dll")));
        // 旧的裸文件名 / 相对路径必须消失。
        assert!(!c.iter().any(|p| p.as_os_str() == "libwim-15.dll"));
        assert!(!c
            .iter()
            .any(|p| p == std::path::Path::new(r"vendor\wimlib\libwim-15.dll")));
        // 相对 exe_dir 不会产出任何候选，也不接受相对 sibling。
        assert!(dll_candidates(
            std::path::Path::new(r".\"),
            Some(std::path::PathBuf::from("libwim-15.dll"))
        )
        .is_empty());
    }
}
