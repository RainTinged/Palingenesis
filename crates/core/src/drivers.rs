//! 随包驱动的校验、硬件匹配与状态报告。
//!
//! 设计约束：
//! - `Drivers\manifest.json` 是唯一信任源，所有文件在使用前按大小 + SHA-256 锁定；
//! - 存储控制器驱动只按当前存在的 PCI 硬件 ID 精确匹配，绝不整目录注入；
//! - Win7 NVMe 只在 Win7 x64 + 目标盘为原生 NVMe 总线时启用；
//! - Win7 USB3 只按目标架构 + 当前硬件 ID 匹配到唯一包目录后注入；
//! - 清单缺失、文件被替换/多塞/符号链接都直接拒绝。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    #[serde(default)]
    pub description: String,
    pub win7: Win7Manifest,
    pub storage_controller: Vec<StoragePackage>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Win7Manifest {
    pub nvme: NvmeManifest,
    pub usb3: Vec<Usb3Package>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NvmeManifest {
    pub architecture: String,
    pub install_order: Vec<String>,
    pub files: Vec<LockedPath>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LockedPath {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Usb3Package {
    pub directory: String,
    pub architectures: Vec<String>,
    pub files: Vec<LockedPath>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StoragePackage {
    pub name: String,
    pub version: String,
    pub catalog_update_id: String,
    pub source_cab_sha256: String,
    pub hardware_ids: Vec<String>,
    pub files: Vec<LockedName>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LockedName {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub struct Verified {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub files: usize,
}

#[derive(Clone, Debug)]
pub struct DeviceRecord {
    pub instance_id: String,
    pub hardware_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct StorageDeviceState {
    pub instance_id: String,
    pub started: bool,
    pub problem: u32,
}

/// 目标镜像对应的驱动版本目录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOs {
    Win7,
    Win10,
    Win11,
    Unknown,
}

impl TargetOs {
    /// Win10 与 Win11 主版本都是 10.0，必须用 build 22000 区分。
    pub fn from_version(major: u32, build: u32) -> Self {
        // 6.0 是 Vista，6.2/6.3 是 Win8/8.1：它们不属于 Win7 驱动集，
        // 只有 6.1（7600/7601）才可使用随包 Win7 NVMe/USB3 驱动。
        if major == 6 && (7600..=7601).contains(&build) {
            Self::Win7
        } else if major >= 10 {
            if build == 0 || build >= 22000 {
                Self::Win11
            } else {
                Self::Win10
            }
        } else {
            Self::Unknown
        }
    }

    pub fn folder(self) -> Option<&'static str> {
        match self {
            Self::Win7 => Some("Win7"),
            Self::Win10 => Some("Win10"),
            Self::Win11 => Some("Win11"),
            Self::Unknown => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Win7 => "Win7",
            Self::Win10 => "Win10",
            Self::Win11 => "Win11",
            Self::Unknown => "未选择镜像",
        }
    }
}

/// 随包自带驱动目录：`Drivers\Builtin`。
pub fn builtin_root(dir: &Path) -> PathBuf {
    dir.join("Builtin")
}

/// 某目标系统对应的随包驱动目录：`Drivers\Builtin\Win7|Win10|Win11`。
pub fn builtin_os_dir(dir: &Path, os: TargetOs) -> Option<PathBuf> {
    os.folder().map(|f| dir.join("Builtin").join(f))
}

/// 存储控制器目录；Win11 用 `Builtin\Win11`，其余目标使用 `Builtin\Win10`。
pub fn storage_controller_base(dir: &Path, os: TargetOs) -> PathBuf {
    let folder = if os == TargetOs::Win11 {
        "Win11"
    } else {
        "Win10"
    };
    dir.join("Builtin").join(folder).join("storage_controller")
}

pub fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("manifest.json")
}

fn safe_rel(value: &str) -> Result<PathBuf, String> {
    let normalized = value.replace('/', "\\");
    let p = PathBuf::from(&normalized);
    if normalized.is_empty()
        || p.is_absolute()
        || normalized.starts_with('\\')
        || normalized.contains(':')
    {
        return Err(format!("驱动清单路径非法：{value}"));
    }
    if p.components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(format!("驱动清单路径包含越界片段：{value}"));
    }
    Ok(p)
}

fn normalize_key(value: &str) -> String {
    value.replace('/', "\\").to_ascii_lowercase()
}

fn hash_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f =
        std::fs::File::open(path).map_err(|e| format!("{} 打开失败：{e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{} 读取失败：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读取目录 {} 失败：{e}", dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| e.to_string())?;
        let path = ent.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!("驱动目录不允许符号链接：{}", path.display()));
        }
        if meta.is_dir() {
            collect_files(&path, out)?;
        } else if meta.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// 目录内单个文件的元数据指纹，仅用于「快照刷新」的缓存失效判断。
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
}

/// 一次完整校验留下的缓存：manifest 原始字节 + 目录内全部文件的 (路径, 大小, mtime, ctime)。
/// 任何一项变化都会让下一次 `verify_dir_cached` 退回全量校验（含重新 SHA-256）。
#[derive(Clone)]
struct VerifyCacheEntry {
    manifest_bytes: Vec<u8>,
    stamps: Vec<FileStamp>,
    verified: Verified,
}

/// 正常只会有随包 Drivers 一个目录；给测试/多目录留少量容量，避免无界增长。
const VERIFY_CACHE_CAP: usize = 32;

fn verify_cache() -> &'static Mutex<HashMap<PathBuf, VerifyCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, VerifyCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_stamps(dir: &Path) -> Option<Vec<FileStamp>> {
    let mut actual = Vec::new();
    // 与 verify_dir 共用同一套遍历/符号链接拒绝规则；任何遍历失败都视为缓存未命中。
    collect_files(dir, &mut actual).ok()?;
    let mut stamps = Vec::with_capacity(actual.len());
    for path in actual {
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }
        stamps.push(FileStamp {
            path,
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        });
    }
    stamps.sort_by(|a, b| a.path.cmp(&b.path));
    Some(stamps)
}

fn cache_invalidate(dir: &Path) {
    let mut g = verify_cache().lock().unwrap_or_else(|e| e.into_inner());
    g.remove(dir);
}

fn cache_store(dir: &Path, manifest_bytes: Vec<u8>, verified: &Verified) {
    let Some(stamps) = file_stamps(dir) else {
        return;
    };
    let mut g = verify_cache().lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= VERIFY_CACHE_CAP && !g.contains_key(dir) {
        g.clear();
    }
    g.insert(
        dir.to_path_buf(),
        VerifyCacheEntry {
            manifest_bytes,
            stamps,
            verified: verified.clone(),
        },
    );
}

/// 读取并完整校验 `dir\manifest.json` 以及清单列出的所有文件（绕过任何缓存）。
///
/// 验证项：路径越界、缺失、大小、SHA-256、未登记的多余文件、符号链接。
/// 返回校验结果与本次实际解析的 manifest 原始字节（供缓存一致性判断）。
fn verify_dir_uncached(dir: &Path) -> Result<(Verified, Vec<u8>), String> {
    let mpath = manifest_path(dir);
    let text = std::fs::read_to_string(&mpath)
        .map_err(|e| format!("读取驱动清单 {} 失败：{e}", mpath.display()))?;
    let manifest_bytes = text.as_bytes().to_vec();
    let manifest: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("驱动清单解析失败：{e}"))?;
    if manifest.schema != 1 {
        return Err(format!("不支持的驱动清单版本：{}", manifest.schema));
    }

    // key（相对路径小写、反斜杠） -> (相对路径, size, sha256)
    let mut expected: BTreeMap<String, (String, u64, String)> = BTreeMap::new();
    let mut add = |rel: String, size: u64, sha: String| -> Result<(), String> {
        safe_rel(&rel)?;
        let key = normalize_key(&rel);
        if expected
            .insert(key, (rel.clone(), size, sha.to_ascii_lowercase()))
            .is_some()
        {
            return Err(format!("驱动清单包含重复路径：{rel}"));
        }
        Ok(())
    };

    for f in &manifest.win7.nvme.files {
        add(
            format!("Builtin\\Win7\\nvme\\{}", f.path),
            f.size,
            f.sha256.clone(),
        )?;
    }
    for pkg in &manifest.win7.usb3 {
        safe_rel(&pkg.directory)?;
        for f in &pkg.files {
            add(
                format!("Builtin\\Win7\\usb3\\{}\\{}", pkg.directory, f.path),
                f.size,
                f.sha256.clone(),
            )?;
        }
    }
    for os_dir in ["Win10", "Win11"] {
        for pkg in &manifest.storage_controller {
            safe_rel(&pkg.name)?;
            for f in &pkg.files {
                add(
                    format!(
                        "Builtin\\{os_dir}\\storage_controller\\{}\\{}",
                        pkg.name, f.name
                    ),
                    f.size,
                    f.sha256.clone(),
                )?;
            }
        }
    }

    let mut actual = Vec::new();
    collect_files(dir, &mut actual)?;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut verified = 0usize;
    for path in actual {
        let rel = path
            .strip_prefix(dir)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('/', "\\");
        let key = normalize_key(&rel);
        // 软件根目录 Drivers\User 是 F5 用户自备驱动目录，不参与锁定清单校验。
        if key.starts_with("user\\") {
            continue;
        }
        if let Some((_, size, sha)) = expected.get(&key) {
            let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            if meta.len() != *size {
                return Err(format!(
                    "驱动文件大小不匹配：{rel}（期望 {size}，实际 {}）",
                    meta.len()
                ));
            }
            let got = hash_file(&path)?;
            if got != *sha {
                return Err(format!(
                    "驱动文件 SHA-256 不匹配：{rel}（期望 {sha}，实际 {got}）"
                ));
            }
            seen.insert(key);
            verified += 1;
            continue;
        }
        // 允许随包附带的说明文件，但仍不允许符号链接/未知驱动文件。
        let allowed = key == "manifest.json"
            || key == "readme.txt"
            || ((key.starts_with("builtin\\win10\\storage_controller\\")
                || key.starts_with("builtin\\win11\\storage_controller\\"))
                && key.ends_with("\\notice.txt")
                && key.split('\\').count() == 5);
        if !allowed {
            return Err(format!("驱动目录发现未登记的额外文件：{rel}"));
        }
    }
    if let Some((_, (rel, _, _))) = expected.iter().find(|(k, _)| !seen.contains(*k)) {
        return Err(format!("驱动文件缺失：{rel}"));
    }
    Ok((
        Verified {
            dir: dir.to_path_buf(),
            manifest,
            files: verified,
        },
        manifest_bytes,
    ))
}

/// 完整校验并更新快照缓存。**部署前的强制校验必须调用本函数**：它会实际读取并
/// SHA-256 每个清单文件，不使用 `verify_dir_cached` 的快捷路径；失败时清掉旧缓存。
pub fn verify_dir(dir: &Path) -> Result<Verified, String> {
    match verify_dir_uncached(dir) {
        Ok((verified, manifest_bytes)) => {
            cache_store(dir, manifest_bytes, &verified);
            Ok(verified)
        }
        Err(e) => {
            cache_invalidate(dir);
            Err(e)
        }
    }
}

/// 高频刷新状态快照（高级选项页）专用的校验入口：manifest 原始字节与全部文件的
/// (路径, 大小, mtime, ctime) 都和上次完整校验一致时直接复用结果，避免每次都重算
/// 几十 MB 驱动的 SHA-256；任一项变化则重新调用 [`verify_dir`] 做完整校验。
///
/// 该缓存只用于展示状态，**不能作为部署前的安全校验**；部署路径必须直接调用
/// [`verify_dir`]，以强制发现「内容变了但 size/mtime 被保留」的替换。
pub fn verify_dir_cached(dir: &Path) -> Result<Verified, String> {
    let Ok(manifest_bytes) = std::fs::read(manifest_path(dir)) else {
        // 清单读不到：交给完整校验给出精确错误（同时清掉旧缓存）。
        return verify_dir(dir);
    };
    let cached = {
        let g = verify_cache().lock().unwrap_or_else(|e| e.into_inner());
        g.get(dir).cloned()
    };
    if let Some(entry) = cached {
        if entry.manifest_bytes == manifest_bytes {
            if let Some(stamps) = file_stamps(dir) {
                if stamps == entry.stamps {
                    return Ok(entry.verified);
                }
            }
        }
    }
    verify_dir(dir)
}

/// 硬件 ID 是否匹配清单里的设备 ID（允许 `&SUBSYS` / `&REV` 等后缀）。
pub fn contains_device_id(hardware_id: &str, expected: &str) -> bool {
    let hw = hardware_id.trim().to_ascii_uppercase();
    let exp = expected.trim().to_ascii_uppercase();
    if exp.is_empty() {
        return false;
    }
    hw == exp
        || hw
            .strip_prefix(&exp)
            .map(|s| s.is_empty() || s.starts_with('&'))
            .unwrap_or(false)
}

/// 按 PCI 硬件 ID 精确选存储控制器包。
///
/// `Intel VMD managed function 09AB` 单独存在时无法判断代际，直接报错拒绝猜测。
pub fn select_storage_packages<'a>(
    manifest: &'a Manifest,
    hardware_ids: &[String],
) -> Result<Vec<&'a StoragePackage>, String> {
    let ids: Vec<String> = hardware_ids
        .iter()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .collect();
    let has_managed = ids
        .iter()
        .any(|id| contains_device_id(id, "PCI\\VEN_8086&DEV_09AB"));
    let mut selected = Vec::new();
    for pkg in &manifest.storage_controller {
        let matched = pkg
            .hardware_ids
            .iter()
            .any(|expected| ids.iter().any(|id| contains_device_id(id, expected)));
        if matched {
            selected.push(pkg);
        }
    }
    if has_managed && selected.is_empty() {
        return Err(
            "检测到 Intel VMD 管理功能 09AB，但没有匹配到代际控制器，已停止而不是猜测驱动".into(),
        );
    }
    Ok(selected)
}

fn decode_inf(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u);
    }
    // 不少 Win7 INF 是 UTF-16LE 但没有 BOM。
    let odd_zeros = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
    if bytes.len() > 8 && odd_zeros * 4 > bytes.len() {
        let u: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u);
    }
    String::from_utf8_lossy(bytes).to_string()
}

fn extract_hardware_ids(text: &str) -> Vec<String> {
    let up = text.to_ascii_uppercase();
    let bytes = up.as_bytes();
    let prefixes: &[&[u8]] = &[b"PCI\\VEN_", b"USB\\VID_", b"PCI\\CC_"];
    let mut out = BTreeSet::new();
    for prefix in prefixes {
        let mut from = 0usize;
        while let Some(pos) = find_bytes(&bytes[from..], prefix) {
            let start = from + pos;
            let mut end = start + prefix.len();
            while end < bytes.len() {
                let c = bytes[end];
                if c.is_ascii_alphanumeric()
                    || c == b'\\'
                    || c == b'&'
                    || c == b'_'
                    || c == b'-'
                    || c == b'.'
                {
                    end += 1;
                } else {
                    break;
                }
            }
            let mut token = up[start..end].trim_end_matches('\\').to_string();
            // 只保留到 DEV/PID 段，避免把 INF 里可选的 &SUBSYS/&REV 差异当成不同设备。
            if let Some(pos) = token.find("&DEV_") {
                let cut = pos + 9;
                if token.len() >= cut
                    && token.as_bytes()[pos + 5..cut]
                        .iter()
                        .all(|b| b.is_ascii_hexdigit())
                {
                    token.truncate(cut);
                }
            }
            if let Some(pos) = token.find("&PID_") {
                let cut = pos + 9;
                if token.len() >= cut
                    && token.as_bytes()[pos + 5..cut]
                        .iter()
                        .all(|b| b.is_ascii_hexdigit())
                {
                    token.truncate(cut);
                }
            }
            if token.len() > prefix.len() {
                out.insert(token);
            }
            from = end.max(start + prefix.len());
        }
    }
    out.into_iter().collect()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn inf_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("inf"))
                .unwrap_or(false)
            {
                files.push(p);
            }
        }
    }
    files
}

/// 读取一个驱动包目录下所有 INF 中出现的硬件 ID（用于 USB3 精确匹配）。
pub fn package_inf_hardware_ids(dir: &Path) -> Result<Vec<String>, String> {
    let mut ids = BTreeSet::new();
    let files = inf_files(dir);
    if files.is_empty() {
        return Err(format!("{} 中没有 .inf 文件", dir.display()));
    }
    for f in files {
        let bytes = std::fs::read(&f).map_err(|e| format!("读取 {} 失败：{e}", f.display()))?;
        let text = decode_inf(&bytes);
        for id in extract_hardware_ids(&text) {
            ids.insert(id);
        }
    }
    Ok(ids.into_iter().collect())
}

/// 选择匹配当前硬件 ID 与目标架构的 Win7 USB3 驱动包目录。
pub fn select_usb3_packages<'a>(
    manifest: &'a Manifest,
    dir: &Path,
    hardware_ids: &[String],
    arch: &str,
) -> Result<Vec<(&'a Usb3Package, PathBuf)>, String> {
    let target_arch = match arch.to_ascii_lowercase().as_str() {
        "amd64" | "x64" | "x86_64" => "amd64",
        "x86" | "i386" | "i686" => "x86",
        _ => return Ok(Vec::new()),
    };
    let present: Vec<String> = hardware_ids
        .iter()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut selected = Vec::new();
    for pkg in &manifest.win7.usb3 {
        if !pkg
            .architectures
            .iter()
            .any(|a| a.eq_ignore_ascii_case(target_arch))
        {
            continue;
        }
        let pkg_dir = dir
            .join("Builtin")
            .join("Win7")
            .join("usb3")
            .join(&pkg.directory);
        let package_ids = package_inf_hardware_ids(&pkg_dir)?;
        let matched = package_ids
            .iter()
            .any(|pid| present.iter().any(|hw| contains_device_id(hw, pid)));
        if matched {
            selected.push((pkg, pkg_dir));
        }
    }
    Ok(selected)
}

/// 选择 Win7 NVMe 补丁 CAB（仅 Win7 x64 + 原生 NVMe 目标盘调用）。
pub fn nvme_cab_paths(manifest: &Manifest, dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !manifest
        .win7
        .nvme
        .architecture
        .eq_ignore_ascii_case("amd64")
    {
        return Err("NVMe 补丁清单不是 amd64".into());
    }
    let nvme_dir = dir.join("Builtin").join("Win7").join("nvme");
    let mut out = Vec::new();
    for name in &manifest.win7.nvme.install_order {
        let p = nvme_dir.join(name);
        if !p.is_file() {
            return Err(format!("缺少 NVMe 补丁 CAB：{}", p.display()));
        }
        out.push(p);
    }
    if out.is_empty() {
        return Err("NVMe 补丁清单为空".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------- SetupAPI / CfgMgr

/// 系统 DLL 的绝对路径（System32）。setupapi 等系统 DLL 不接受裸名 / 当前目录搜索。
#[cfg(windows)]
mod win {
    use super::DeviceRecord;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{GUID, PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    type SetupDiGetClassDevsW =
        unsafe extern "system" fn(*const GUID, PCWSTR, *mut c_void, u32) -> *mut c_void;
    type SetupDiEnumDeviceInfo =
        unsafe extern "system" fn(*mut c_void, u32, *mut SpDevInfoData) -> i32;
    type SetupDiGetDeviceRegistryPropertyW = unsafe extern "system" fn(
        *mut c_void,
        *const SpDevInfoData,
        u32,
        *mut u32,
        *mut u8,
        u32,
        *mut u32,
    ) -> i32;
    type SetupDiGetDeviceInstanceIdW = unsafe extern "system" fn(
        *mut c_void,
        *const SpDevInfoData,
        *mut u16,
        u32,
        *mut u32,
    ) -> i32;
    type SetupDiDestroyDeviceInfoList = unsafe extern "system" fn(*mut c_void) -> i32;

    #[repr(C)]
    struct SpDevInfoData {
        cb_size: u32,
        class_guid: GUID,
        dev_inst: u32,
        reserved: usize,
    }

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// 系统 DLL 只从 System32 的完整路径加载，并只加载一次（缓存函数表）。
    fn load_fn<T: Copy>(dll: &str, name: &str) -> Result<T, String> {
        let path = crate::system32(dll);
        let w = wide(&path);
        let h = unsafe { LoadLibraryW(PCWSTR(w.as_ptr())) }
            .map_err(|e| format!("加载 {path} 失败：{e}"))?;
        let cname = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
        let p = unsafe { GetProcAddress(h, PCSTR(cname.as_ptr() as *const u8)) }
            .ok_or_else(|| format!("{path} 缺少导出函数 {name}"))?;
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }

    struct SetupApi {
        get_class_devs: SetupDiGetClassDevsW,
        enum_info: SetupDiEnumDeviceInfo,
        get_prop: SetupDiGetDeviceRegistryPropertyW,
        get_id: SetupDiGetDeviceInstanceIdW,
        destroy: SetupDiDestroyDeviceInfoList,
    }

    fn setup_api() -> Result<&'static SetupApi, String> {
        static API: std::sync::OnceLock<Result<SetupApi, String>> = std::sync::OnceLock::new();
        API.get_or_init(|| {
            Ok(SetupApi {
                get_class_devs: load_fn("setupapi.dll", "SetupDiGetClassDevsW")?,
                enum_info: load_fn("setupapi.dll", "SetupDiEnumDeviceInfo")?,
                get_prop: load_fn("setupapi.dll", "SetupDiGetDeviceRegistryPropertyW")?,
                get_id: load_fn("setupapi.dll", "SetupDiGetDeviceInstanceIdW")?,
                destroy: load_fn("setupapi.dll", "SetupDiDestroyDeviceInfoList")?,
            })
        })
        .as_ref()
        .map_err(|e| e.clone())
    }

    pub fn enumerate_present_devices() -> Result<Vec<DeviceRecord>, String> {
        let api = setup_api()?;
        let get_class_devs = api.get_class_devs;
        let enum_info = api.enum_info;
        let get_prop = api.get_prop;
        let get_id = api.get_id;
        let destroy = api.destroy;

        const DIGCF_PRESENT: u32 = 0x0000_0002;
        const DIGCF_ALLCLASSES: u32 = 0x0000_0004;
        const SPDRP_HARDWAREID: u32 = 0x0000_0001;

        let h = unsafe {
            get_class_devs(
                std::ptr::null(),
                PCWSTR::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_ALLCLASSES,
            )
        };
        if h.is_null() || h as isize == -1 {
            return Err("SetupDiGetClassDevsW 失败".into());
        }
        let mut out = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut data = SpDevInfoData {
                cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
                class_guid: GUID::zeroed(),
                dev_inst: 0,
                reserved: 0,
            };
            if unsafe { enum_info(h, idx, &mut data) } == 0 {
                break;
            }
            idx += 1;
            let mut id_buf = [0u16; 512];
            let mut req = 0u32;
            let ok_id =
                unsafe { get_id(h, &data, id_buf.as_mut_ptr(), id_buf.len() as u32, &mut req) }
                    != 0;
            if !ok_id {
                continue;
            }
            let instance_id = {
                let end = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
                String::from_utf16_lossy(&id_buf[..end])
            };
            let mut prop_buf = vec![0u8; 8192];
            let mut reg_type = 0u32;
            let mut need = 0u32;
            let ok_prop = unsafe {
                get_prop(
                    h,
                    &data,
                    SPDRP_HARDWAREID,
                    &mut reg_type,
                    prop_buf.as_mut_ptr(),
                    prop_buf.len() as u32,
                    &mut need,
                )
            } != 0;
            if !ok_prop {
                continue;
            }
            let mut hardware_ids = Vec::new();
            let used = (need as usize).min(prop_buf.len());
            let units: Vec<u16> = prop_buf[..used]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            let mut start = 0usize;
            while start < units.len() {
                let rel_end = units[start..]
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(units.len() - start);
                if rel_end == 0 {
                    break;
                }
                hardware_ids.push(
                    String::from_utf16_lossy(&units[start..start + rel_end])
                        .trim()
                        .to_uppercase(),
                );
                start += rel_end + 1;
            }
            if !hardware_ids.is_empty() {
                out.push(DeviceRecord {
                    instance_id,
                    hardware_ids,
                });
            }
        }
        unsafe {
            destroy(h);
        }
        Ok(out)
    }
}

#[cfg(windows)]
pub fn enumerate_present_devices() -> Result<Vec<DeviceRecord>, String> {
    win::enumerate_present_devices()
}

#[cfg(not(windows))]
pub fn enumerate_present_devices() -> Result<Vec<DeviceRecord>, String> {
    Err("仅支持 Windows".into())
}

pub fn present_hardware_ids() -> Result<Vec<String>, String> {
    let devs = enumerate_present_devices()?;
    let mut set = BTreeSet::new();
    for d in devs {
        for id in d.hardware_ids {
            set.insert(id.to_ascii_uppercase());
        }
    }
    Ok(set.into_iter().collect())
}

// ---------------------------------------------------------------- F5 默认用户驱动目录

/// F5 默认用户自备驱动根目录：软件根目录下的 `Drivers\User\`。
/// 默认目录按目标系统分为 `Win7` / `Win10` / `Win11` 子文件夹。
pub fn default_user_driver_root() -> PathBuf {
    PathBuf::from(crate::exe_dir()).join("Drivers").join("User")
}

/// 默认根目录下对应当前目标系统的用户驱动目录；目标未知时返回根目录本身。
pub fn user_driver_dir(root: &Path, os: TargetOs) -> PathBuf {
    match os.folder() {
        Some(folder) => root.join(folder),
        None => root.to_path_buf(),
    }
}

pub fn ensure_user_driver_dirs() -> PathBuf {
    let root = default_user_driver_root();
    for folder in ["Win7", "Win10", "Win11"] {
        let _ = std::fs::create_dir_all(root.join(folder));
    }
    root
}

pub fn has_inf(dir: &Path) -> bool {
    !inf_files(dir).is_empty()
}

// ---------------------------------------------------------------- 文件版本（Win7 NVMe 校验用）

pub fn file_version(path: &Path) -> Option<(u16, u16, u16, u16)> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let w: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(w.as_ptr()), 0, size, buf.as_mut_ptr() as *mut _).ok()?;
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
        if !VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(root.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            || ptr.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let f = &*(ptr as *const VS_FIXEDFILEINFO);
        if f.dwSignature != 0xFEEF_04BD {
            return None;
        }
        Some((
            (f.dwFileVersionMS >> 16) as u16,
            (f.dwFileVersionMS & 0xffff) as u16,
            (f.dwFileVersionLS >> 16) as u16,
            (f.dwFileVersionLS & 0xffff) as u16,
        ))
    }
}

// ---------------------------------------------------------------- 状态快照（高级选项页面用）

#[derive(Clone, Debug, Default)]
pub struct RowState {
    pub applicable: bool,
    pub active: bool,
    pub text: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct DriverSnapshot {
    pub root: Option<String>,
    pub manifest_ok: bool,
    pub verified_files: usize,
    pub manifest_error: Option<String>,
    /// 当前硬件 ID 是否真的枚举成功。false 时不能把空列表当成「没有匹配的驱动」。
    pub hardware_ids_known: bool,
    /// 硬件 ID 枚举失败原因（成功时为 None）。
    pub hardware_error: Option<String>,
    pub hardware_id_count: usize,
    pub target_win7_x64: bool,
    pub nvme: RowState,
    pub usb3: RowState,
    pub storage: RowState,
    pub target_folder: String,
    pub target_label: String,
    pub user_dir: String,
    pub user_custom_dir: String,
    pub user_is_default: bool,
    pub user_default_count: usize,
    pub user_custom_count: usize,
    pub user_inf_count: usize,
    pub user_inf_names: Vec<String>,
    pub user_inf_error: Option<String>,
}

/// 给高级选项页生成一次快照：校验随包清单、匹配当前硬件、扫描 F5 用户目录。
///
/// 默认目录始终是软件目录下的 `Drivers\User\<目标系统>`；
/// `user_root` 为 Some 时表示额外选择的自定义文件夹，直接读取并与默认目录一起生效。
pub fn snapshot_for(
    user_root: Option<&Path>,
    target_os_major: u32,
    target_os_build: u32,
    target_arch: &str,
    target_bus: Option<crate::hw::BusKind>,
) -> DriverSnapshot {
    snapshot_for_with_hardware(
        user_root,
        target_os_major,
        target_os_build,
        target_arch,
        target_bus,
        present_hardware_ids(),
    )
}

/// 与 [`snapshot_for`] 相同，但硬件 ID 枚举结果由调用方注入（测试可模拟枚举失败）。
fn snapshot_for_with_hardware(
    user_root: Option<&Path>,
    target_os_major: u32,
    target_os_build: u32,
    target_arch: &str,
    target_bus: Option<crate::hw::BusKind>,
    hardware: Result<Vec<String>, String>,
) -> DriverSnapshot {
    let mut snap = DriverSnapshot::default();
    let target_os = TargetOs::from_version(target_os_major, target_os_build);
    let win7_x64 = target_os == TargetOs::Win7 && target_arch.eq_ignore_ascii_case("amd64");
    snap.target_win7_x64 = win7_x64;
    snap.target_folder = target_os.folder().unwrap_or("").to_string();
    snap.target_label = target_os.label().to_string();

    // F5 用户目录：默认目录按目标系统进入 Win7 / Win10 / Win11 子文件夹；
    // 若选择了自定义文件夹，则和默认目录同时读取（自定义文件夹直接读取，不再按系统分）。
    let default_root = default_user_driver_root();
    let default_dir = user_driver_dir(&default_root, target_os);
    snap.user_is_default = user_root.is_none();
    snap.user_dir = if target_os == TargetOs::Unknown {
        default_root.to_string_lossy().to_string()
    } else {
        default_dir.to_string_lossy().to_string()
    };
    let mut dirs: Vec<(PathBuf, bool)> = Vec::new();
    if target_os != TargetOs::Unknown {
        dirs.push((default_dir.clone(), true));
    }
    if let Some(custom) = user_root {
        let custom_dir = custom.to_path_buf();
        snap.user_custom_dir = custom_dir.to_string_lossy().to_string();
        if !dirs.iter().any(|(d, _)| d == &custom_dir) {
            dirs.push((custom_dir, false));
        }
    }
    let mut total = 0usize;
    let mut names: Vec<String> = Vec::new();
    for (dir, is_default) in &dirs {
        match std::fs::metadata(dir) {
            Ok(m) if m.is_dir() => {
                let files = inf_files(dir);
                let n = files.len();
                if *is_default {
                    snap.user_default_count = n;
                } else {
                    snap.user_custom_count = n;
                }
                total += n;
                for f in &files {
                    if names.len() >= 12 {
                        break;
                    }
                    if let Ok(r) = f.strip_prefix(dir) {
                        names.push(r.to_string_lossy().to_string());
                    }
                }
            }
            Ok(_) => {
                if snap.user_inf_error.is_none() {
                    snap.user_inf_error = Some(if *is_default {
                        "默认驱动目录不是文件夹".into()
                    } else {
                        "自定义驱动目录不是文件夹".into()
                    });
                }
            }
            Err(_) => {}
        }
    }
    snap.user_inf_count = total;
    snap.user_inf_names = names;

    let Some(root) = crate::bundled_drivers_dir() else {
        let msg = "未找到随包 Drivers\\ 目录".to_string();
        snap.manifest_error = Some(msg.clone());
        snap.nvme = RowState {
            applicable: false,
            active: false,
            text: msg.clone(),
            detail: String::new(),
        };
        snap.usb3 = RowState {
            applicable: false,
            active: false,
            text: msg.clone(),
            detail: String::new(),
        };
        snap.storage = RowState {
            applicable: false,
            active: false,
            text: msg,
            detail: String::new(),
        };
        return snap;
    };
    snap.root = Some(root.to_string_lossy().to_string());
    match verify_dir_cached(&root) {
        Ok(v) => {
            snap.manifest_ok = true;
            snap.verified_files = v.files;
            // P1-15：枚举失败必须显式记录为「未知」并在对应行显示原因，
            // 绝不能 unwrap_or_default 成空列表、让界面看起来像「没有驱动需要注入」。
            let (hw_ids, hw_err) = match hardware {
                Ok(ids) => {
                    snap.hardware_ids_known = true;
                    snap.hardware_id_count = ids.len();
                    (ids, None)
                }
                Err(e) => {
                    snap.hardware_ids_known = false;
                    snap.hardware_error = Some(e.clone());
                    (Vec::new(), Some(e))
                }
            };

            // G3 NVMe
            snap.nvme = if target_os_major == 0 {
                RowState {
                    applicable: false,
                    active: false,
                    text: "尚未选择安装镜像".into(),
                    detail:
                        "请先在第 1 步选择要安装的 Windows 镜像，再回来查看是否需要 NVMe 补丁。"
                            .into(),
                }
            } else if !win7_x64 {
                RowState {
                    applicable: false,
                    active: false,
                    text: "当前镜像无需此补丁（仅 Windows 7 64 位需要）".into(),
                    detail: "所选镜像不是 Windows 7 64 位，因此不需要安装 NVMe 补丁。".into(),
                }
            } else if target_bus == Some(crate::hw::BusKind::Nvme) {
                RowState {
                    applicable: true,
                    active: true,
                    text: "将自动安装 NVMe 补丁（KB2990941 / KB3087873）".into(),
                    detail: "目标盘为原生 NVMe，安装补丁后会检查驱动版本。".into(),
                }
            } else if target_bus.is_none() {
                RowState {
                    applicable: true,
                    active: false,
                    text: "尚未选择目标磁盘".into(),
                    detail: "请先在第 2 步选定目标盘，再回来重新扫描；只有 NVMe 磁盘才需要安装。"
                        .into(),
                }
            } else {
                RowState {
                    applicable: false,
                    active: false,
                    text: "不需要：目标盘不是原生 NVMe".into(),
                    detail: format!(
                        "检测到目标盘为{}磁盘，将跳过 NVMe 补丁，不做猜测。",
                        match target_bus {
                            Some(crate::hw::BusKind::Sata) => "SATA ",
                            Some(crate::hw::BusKind::Usb) => " USB ",
                            Some(crate::hw::BusKind::Virtual) => "虚拟",
                            Some(crate::hw::BusKind::Other) => "未知接口",
                            _ => "未知",
                        }
                    ),
                }
            };

            // G4 USB3
            snap.usb3 = if target_os_major == 0 {
                RowState {
                    applicable: false,
                    active: false,
                    text: "尚未选择安装镜像".into(),
                    detail:
                        "请先在第 1 步选择要安装的 Windows 镜像，再回来查看是否需要 USB3 驱动。"
                            .into(),
                }
            } else if !win7_x64 {
                RowState {
                    applicable: false,
                    active: false,
                    text: "当前镜像无需此驱动（仅 Windows 7 64 位需要）".into(),
                    detail: "所选镜像不是 Windows 7 64 位，因此不需要额外注入 USB3 驱动。".into(),
                }
            } else if let Some(e) = &hw_err {
                RowState {
                    applicable: true,
                    active: false,
                    text: "无法枚举当前硬件，未执行 USB3 驱动匹配".into(),
                    detail: format!(
                        "枚举当前硬件 ID 失败：{e}。无法判断是否需要随包 USB3 驱动，已停止自动匹配（不会当作无驱动处理）。"
                    ),
                }
            } else {
                match select_usb3_packages(&v.manifest, &root, &hw_ids, target_arch) {
                    Ok(sel) if sel.is_empty() => RowState {
                        applicable: true,
                        active: false,
                        text: "未检测到需要额外驱动的 USB3 控制器".into(),
                        detail: "将跳过 USB3 驱动安装，不会注入不匹配的驱动包。".into(),
                    },
                    Ok(sel) => RowState {
                        applicable: true,
                        active: true,
                        text: format!("将自动安装 {} 个匹配的 USB3 驱动包", sel.len()),
                        detail: format!(
                            "已检测到兼容的 USB3 控制器，自动选用：{}",
                            sel.iter()
                                .map(|(p, _)| p.directory.clone())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    },
                    Err(e) => RowState {
                        applicable: true,
                        active: false,
                        text: "驱动匹配失败".into(),
                        detail: format!("未能确定匹配的驱动包：{e}"),
                    },
                }
            };

            // G5 存储控制器
            snap.storage = if let Some(e) = &hw_err {
                RowState {
                    applicable: true,
                    active: false,
                    text: "无法枚举当前硬件，存储驱动需求未知".into(),
                    detail: format!(
                        "枚举当前硬件 ID 失败：{e}。无法确认是否存在需要随包驱动的控制器，已停止自动匹配（不会当作无驱动处理）。"
                    ),
                }
            } else {
                match select_storage_packages(&v.manifest, &hw_ids) {
                    Ok(sel) if sel.is_empty() => RowState {
                        applicable: false,
                        active: false,
                        text: "未检测到需要随包驱动的 Intel VMD 控制器".into(),
                        detail: "系统自带驱动可识别当前磁盘；其他控制器可在「导入自定义驱动」里自备。".into(),
                    },
                    Ok(sel) => RowState {
                        applicable: true,
                        active: true,
                        text: format!(
                            "将离线注入 {}",
                            sel.iter()
                                .map(|p| format!("{} {}", p.name, p.version))
                                .collect::<Vec<_>>()
                                .join(" + ")
                        ),
                        detail: "已检测到匹配控制器，映像应用完成后按硬件 ID 精确注入目标系统 DriverStore。".into(),
                    },
                    Err(e) => RowState {
                        applicable: true,
                        active: false,
                        text: "已停止自动匹配".into(),
                        detail: format!("检测到无法判断代际的控制器，已按安全策略停止：{e}"),
                    },
                }
            };
        }
        Err(e) => {
            snap.manifest_ok = false;
            snap.manifest_error = Some(e.clone());
            let row = RowState {
                applicable: false,
                active: false,
                text: "随包驱动清单校验失败".into(),
                detail: e,
            };
            snap.nvme = row.clone();
            snap.usb3 = row.clone();
            snap.storage = row;
        }
    }
    snap
}

// ---------------------------------------------------------------- 报告（CLI / UI 可用）

pub fn report_text() -> String {
    let mut out = String::new();
    let Some(dir) = crate::bundled_drivers_dir() else {
        out.push_str("drivers: 未找到随包 Drivers\\ 目录\n");
        return out;
    };
    out.push_str(&format!("drivers: {}\n", dir.display()));
    match verify_dir(&dir) {
        Ok(v) => {
            out.push_str(&format!(
                "manifest: OK（{} 个文件，NVMe {} 个，USB3 {} 个包，存储控制器 {} 个包）\n",
                v.files,
                v.manifest.win7.nvme.files.len(),
                v.manifest.win7.usb3.len(),
                v.manifest.storage_controller.len()
            ));
            match present_hardware_ids() {
                Ok(ids) => {
                    out.push_str(&format!("hardware ids: {} 个当前设备 ID\n", ids.len()));
                    match select_storage_packages(&v.manifest, &ids) {
                        Ok(sel) => {
                            if sel.is_empty() {
                                out.push_str("storage: 未匹配到 Intel VMD 锁定包\n");
                            } else {
                                out.push_str(&format!(
                                    "storage: 匹配 {}\n",
                                    sel.iter()
                                        .map(|p| format!("{} {}", p.name, p.version))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ));
                            }
                        }
                        Err(e) => out.push_str(&format!("storage: 拒绝：{e}\n")),
                    }
                    match select_usb3_packages(&v.manifest, &dir, &ids, "amd64") {
                        Ok(sel) => {
                            out.push_str(&format!(
                                "usb3(amd64): 匹配 {} 个包{}\n",
                                sel.len(),
                                if sel.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        "：{}",
                                        sel.iter()
                                            .map(|(p, _)| p.directory.as_str())
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    )
                                }
                            ));
                        }
                        Err(e) => out.push_str(&format!("usb3: 错误：{e}\n")),
                    }
                }
                Err(e) => out.push_str(&format!("hardware ids: 枚举失败：{e}\n")),
            }
        }
        Err(e) => out.push_str(&format!("manifest: FAIL：{e}\n")),
    }
    let user_root = default_user_driver_root();
    out.push_str(&format!("F5 用户根目录: {}\n", user_root.display()));
    for os in [TargetOs::Win7, TargetOs::Win10, TargetOs::Win11] {
        let user_dir = user_driver_dir(&user_root, os);
        out.push_str(&format!(
            "  {}: {}（{}）\n",
            os.label(),
            user_dir.display(),
            if has_inf(&user_dir) {
                "发现 .inf"
            } else {
                "未发现 .inf"
            }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_prefix_matching() {
        assert!(contains_device_id(
            "PCI\\VEN_8086&DEV_9A0B&SUBSYS_12345678&REV_00",
            "PCI\\VEN_8086&DEV_9A0B"
        ));
        assert!(!contains_device_id(
            "PCI\\VEN_8086&DEV_9A0B0",
            "PCI\\VEN_8086&DEV_9A0B"
        ));
        assert!(!contains_device_id(
            "PCI\\VEN_8086&DEV_09AB",
            "PCI\\VEN_8086&DEV_9A0B"
        ));
    }

    #[test]
    fn extracts_ids_from_utf16_inf() {
        let text = "[Manufacturer]\r\n%Intel%=Intel, PCI\\VEN_8086&DEV_8C31&REV_00\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let got = extract_hardware_ids(&decode_inf(&bytes));
        assert!(got.iter().any(|s| s == "PCI\\VEN_8086&DEV_8C31"));
    }

    #[test]
    fn repo_driver_payload_verifies_and_selects_by_hardware_id() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../drivers");
        let v = verify_dir(&dir).expect("repo drivers manifest should verify");
        assert_eq!(v.files, 132);
        assert_eq!(v.manifest.win7.usb3.len(), 13);
        assert_eq!(v.manifest.storage_controller.len(), 2);

        let sel = select_storage_packages(
            &v.manifest,
            &["PCI\\VEN_8086&DEV_9A0B&SUBSYS_12345678".to_string()],
        )
        .unwrap();
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].name, "intel-vmd-11th");

        let managed = select_storage_packages(&v.manifest, &["PCI\\VEN_8086&DEV_09AB".to_string()]);
        assert!(managed.is_err());

        let pkg_dir = dir
            .join("Builtin")
            .join("Win7")
            .join("usb3")
            .join("intel8th+");
        let ids = package_inf_hardware_ids(&pkg_dir).unwrap();
        assert!(!ids.is_empty());
        let hw = format!("{}&SUBSYS_00000000", ids[0]);
        let usb = select_usb3_packages(&v.manifest, &dir, &[hw], "amd64").unwrap();
        assert!(usb.iter().any(|(p, _)| p.directory == "intel8th+"));
        let cabs = nvme_cab_paths(&v.manifest, &dir).unwrap();
        assert_eq!(cabs.len(), 2);
        assert!(cabs[0].starts_with(dir.join("Builtin").join("Win7").join("nvme")));
        for os in [TargetOs::Win10, TargetOs::Win11] {
            let base = storage_controller_base(&dir, os);
            for pkg in &v.manifest.storage_controller {
                assert!(base.join(&pkg.name).join("iaStorVD.inf").is_file());
            }
        }
    }

    #[test]
    fn target_os_uses_build_to_split_win10_and_win11() {
        assert_eq!(TargetOs::from_version(6, 7601), TargetOs::Win7);
        assert_eq!(TargetOs::from_version(10, 19045), TargetOs::Win10);
        assert_eq!(TargetOs::from_version(10, 21999), TargetOs::Win10);
        assert_eq!(TargetOs::from_version(10, 22000), TargetOs::Win11);
        assert_eq!(TargetOs::from_version(10, 26100), TargetOs::Win11);
        assert_eq!(TargetOs::from_version(0, 0), TargetOs::Unknown);
        assert_eq!(TargetOs::from_version(6, 7600), TargetOs::Win7);
        assert_eq!(TargetOs::from_version(6, 7601), TargetOs::Win7);
        // Vista / Win8 / Win8.1 不能命中 Win7 的 NVMe/USB3 注入集。
        assert_eq!(TargetOs::from_version(6, 6000), TargetOs::Unknown);
        assert_eq!(TargetOs::from_version(6, 9200), TargetOs::Unknown);
        assert_eq!(TargetOs::from_version(6, 9600), TargetOs::Unknown);
    }

    #[test]
    fn user_driver_dir_follows_exe_location() {
        let exe = PathBuf::from(crate::exe_dir());
        let root = default_user_driver_root();
        assert!(root.starts_with(&exe), "root={root:?} exe={exe:?}");
        assert!(root.ends_with("Drivers\\User") || root.ends_with("Drivers/User"));
        assert!(user_driver_dir(&root, TargetOs::Win7).ends_with("Drivers\\User\\Win7"));
        assert!(user_driver_dir(&root, TargetOs::Win11).ends_with("Drivers\\User\\Win11"));
    }

    #[test]
    fn custom_user_driver_folder_read_directly() {
        let root =
            std::env::temp_dir().join(format!("pal-user-driver-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.inf"), "x").unwrap();
        std::fs::write(root.join("b.inf"), "x").unwrap();

        for (major, build) in [(6, 7601), (10, 19045), (10, 22621)] {
            let snap = snapshot_for(Some(&root), major, build, "amd64", None);
            assert!(!snap.user_is_default);
            assert_eq!(snap.user_custom_count, 2);
            assert_eq!(snap.user_custom_dir, root.to_string_lossy());
            // 默认目录仍会同时生效（测试环境里的默认目录通常为空）。
            assert!(snap.user_inf_count >= 2);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    /// P1-15：硬件枚举失败不能伪装成「无匹配驱动」，快照必须显式标记未知并写出原因。
    #[test]
    fn snapshot_reports_hardware_enumeration_as_unknown_not_empty() {
        let snap = super::snapshot_for_with_hardware(
            None,
            6,
            7601,
            "amd64",
            Some(crate::hw::BusKind::Sata),
            Err("模拟 SetupDi 失败".into()),
        );
        assert!(
            snap.manifest_ok,
            "root={:?} err={:?}",
            snap.root, snap.manifest_error
        );
        assert!(!snap.hardware_ids_known);
        assert!(snap
            .hardware_error
            .as_deref()
            .unwrap_or("")
            .contains("模拟 SetupDi 失败"));
        assert_eq!(snap.hardware_id_count, 0);
        // USB3 / 存储控制器行都不能显示为「未检测到」或 active。
        assert!(!snap.usb3.active);
        assert!(
            snap.usb3.text.contains("无法枚举当前硬件"),
            "{}",
            snap.usb3.text
        );
        assert!(
            snap.usb3.detail.contains("模拟 SetupDi 失败"),
            "{}",
            snap.usb3.detail
        );
        assert!(!snap.storage.active);
        assert!(
            snap.storage.text.contains("无法枚举当前硬件"),
            "{}",
            snap.storage.text
        );
        assert!(
            snap.storage.detail.contains("模拟 SetupDi 失败"),
            "{}",
            snap.storage.detail
        );
        assert!(!snap.storage.applicable || snap.storage.text.contains("未知"));

        // 成功枚举（哪怕是空列表）才允许走「未检测到」分支。
        let ok = super::snapshot_for_with_hardware(
            None,
            6,
            7601,
            "amd64",
            Some(crate::hw::BusKind::Sata),
            Ok(Vec::new()),
        );
        assert!(ok.hardware_ids_known);
        assert!(ok.hardware_error.is_none());
        assert!(ok.usb3.text.contains("未检测到"), "{}", ok.usb3.text);
        assert!(ok.storage.text.contains("未检测到"), "{}", ok.storage.text);
    }

    /// P1-22：drivers 的 setupapi 也必须走 System32 绝对路径。
    #[test]
    fn setupapi_path_is_absolute_system32() {
        let p = crate::system32("setupapi.dll");
        assert!(Path::new(&p).is_absolute(), "not absolute: {p}");
        assert!(
            p.to_ascii_lowercase().ends_with(r"\system32\setupapi.dll"),
            "unexpected: {p}"
        );
        assert!(!p.eq_ignore_ascii_case("setupapi.dll"));
    }

    #[test]
    fn snapshot_marks_win7_x64_nvme_as_active() {
        let snap = snapshot_for(None, 6, 7601, "amd64", Some(crate::hw::BusKind::Nvme));
        assert!(
            snap.manifest_ok,
            "root={:?} err={:?}",
            snap.root, snap.manifest_error
        );
        assert!(snap.nvme.active);
        assert!(snap.nvme.text.contains("KB2990941"));
        let snap_sata = snapshot_for(None, 6, 7601, "amd64", Some(crate::hw::BusKind::Sata));
        assert!(!snap_sata.nvme.active);
        let snap_win11 = snapshot_for(None, 10, 22621, "amd64", Some(crate::hw::BusKind::Nvme));
        assert!(!snap_win11.nvme.applicable);
        let snap_none = snapshot_for(None, 0, 0, "", None);
        assert!(snap_none.nvme.text.contains("尚未选择安装镜像"));
        assert!(snap_none.usb3.text.contains("尚未选择安装镜像"));
    }

    /// 快照缓存必须按 manifest 字节 + 全部文件的 size/mtime/ctime/集合失效；
    /// 部署前的 verify_dir 必须绕过缓存强制 SHA-256，失败时清掉旧缓存。
    #[test]
    fn cached_verify_invalidates_and_forced_verify_always_hashes() {
        use std::fs::File;
        use std::time::{Duration, SystemTime};

        let root =
            std::env::temp_dir().join(format!("palingenesis-driver-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join("Builtin").join("Win7").join("nvme").join("a.sys");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let data = b"abcd";
        std::fs::write(&file, data).unwrap();
        let sha = hash_file(&file).unwrap();
        let manifest = serde_json::json!({
            "schema": 1,
            "description": "cache test",
            "win7": {
                "nvme": {
                    "architecture": "amd64",
                    "install_order": [],
                    "files": [{"path": "a.sys", "size": 4, "sha256": sha}]
                },
                "usb3": []
            },
            "storage_controller": []
        });
        let manifest_text = serde_json::to_string(&manifest).unwrap();
        let mpath = manifest_path(&root);
        std::fs::write(&mpath, &manifest_text).unwrap();
        cache_invalidate(&root);

        let v1 = verify_dir_cached(&root).expect("initial verify");
        assert_eq!(v1.files, 1);

        // 内容替换但保持大小不变，并把 mtime 设回原值：元数据指纹未变，快照缓存命中。
        let orig_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        let orig_len = std::fs::metadata(&file).unwrap().len();
        std::fs::write(&file, b"wxyz").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(orig_mtime)
            .unwrap();
        let m = std::fs::metadata(&file).unwrap();
        assert_eq!((m.len(), m.modified().unwrap()), (orig_len, orig_mtime));
        assert!(verify_dir_cached(&root).is_ok(), "元数据未变时应命中缓存");
        // 部署前的强制校验必须实际重算 SHA-256，发现同大小/同 mtime 的替换。
        let err = verify_dir(&root).expect_err("forced verify must hash file");
        assert!(err.contains("SHA-256"), "{err}");
        // 强制校验失败会清掉缓存：下一次快照查询也不能再返回旧的 OK。
        assert!(verify_dir_cached(&root).is_err());

        // 恢复原文并重新建立缓存。
        std::fs::write(&file, data).unwrap();
        assert!(verify_dir_cached(&root).is_ok());

        // 1) 仅 mtime 变化（大小/内容不变）→ 缓存失效并重新校验，仍 Ok 且刷新缓存。
        let later = SystemTime::now() + Duration::from_secs(10);
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(verify_dir_cached(&root).is_ok());
        let cached_stamp = {
            let g = verify_cache().lock().unwrap_or_else(|e| e.into_inner());
            let entry = g.get(&root).unwrap();
            entry
                .stamps
                .iter()
                .find(|s| s.path == file)
                .unwrap()
                .modified
                .unwrap()
        };
        assert_eq!(cached_stamp, later, "mtime 变化后应重新校验并刷新缓存条目");

        // 2) 大小变化 → 失效 → 完整校验报大小不匹配；失败后旧缓存已被清掉。
        std::fs::write(&file, b"abcde").unwrap();
        let err = verify_dir_cached(&root).expect_err("size change must invalidate");
        assert!(err.contains("大小不匹配"), "{err}");
        std::fs::write(&file, data).unwrap();
        assert!(verify_dir_cached(&root).is_ok());

        // 3) 文件集合变化：多出未登记文件 → 失效并失败；移除后重新完整校验成功。
        let extra = root.join("evil.sys");
        std::fs::write(&extra, b"x").unwrap();
        let err = verify_dir_cached(&root).expect_err("extra file must invalidate");
        assert!(err.contains("未登记"), "{err}");
        std::fs::remove_file(&extra).unwrap();
        assert!(verify_dir_cached(&root).is_ok());

        // 4) manifest 字节变化 → 重新解析并校验，缓存换成新的 manifest 内容。
        let changed = manifest_text.replace("cache test", "cache test 2");
        std::fs::write(&mpath, &changed).unwrap();
        let v2 = verify_dir_cached(&root).expect("manifest change should be re-verified");
        assert_eq!(v2.manifest.description, "cache test 2");
        {
            let g = verify_cache().lock().unwrap_or_else(|e| e.into_inner());
            let entry = g.get(&root).unwrap();
            assert_eq!(entry.manifest_bytes, changed.as_bytes());
        }

        let _ = std::fs::remove_dir_all(&root);
        cache_invalidate(&root);
    }
}
