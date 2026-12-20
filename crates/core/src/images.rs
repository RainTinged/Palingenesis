//! 镜像扫描：把 `<exe>\ISO\` 下的 ISO / WIM / ESD / SWM 变成第 1 步能用的数据。
//!
//! - WIM / ESD / SWM：直接用 `wim` 模块读元数据。
//! - ISO：`virtdisk.dll` 只读挂载（`OpenVirtualDisk` + `AttachVirtualDisk`），
//!   在挂上的卷里找 `sources\install.wim|esd`，读完立刻 `DetachVirtualDisk`。
//! - 全程只读；任何一步失败都只影响该条目（`error` 带原因），不猜、不编造。
//!
//! 约定见 `docs/design/IMAGE-SCAN-SPEC.md`。

use std::ffi::c_void;
use std::sync::atomic::AtomicBool;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetFileAttributesW, GetFileSizeEx,
    FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::wim;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SourceKind {
    Iso,
    Wim,
    Esd,
    Swm,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Iso => "ISO",
            SourceKind::Wim => "WIM",
            SourceKind::Esd => "ESD",
            SourceKind::Swm => "SWM",
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ImageSource {
    /// 完整路径
    pub path: String,
    /// 文件名（界面主行）
    pub file_name: String,
    pub kind: Option<SourceKind>,
    pub file_bytes: u64,
    /// true = 用户「浏览…」手动选的；false = 扫描 `ISO\` 自动识别到的
    pub manual: bool,
    /// 分卷 WIM 的全部卷（首卷在前）；单文件镜像为空
    pub parts: Vec<String>,
    /// 从 WIM 元数据推出来的系统家族（7 / 8 / 10 / 11）；None = 未知
    pub os_family: Option<u8>,
    /// 主 build 号（如 26200），取所有版本里最大的那个
    pub build: Option<u32>,
    /// 人类可读版本，如 `Win11 25H2 (26200)`；推不出来就没有
    pub os_label: Option<String>,
    pub images: Vec<wim::WimImage>,
    /// Some(原因) = 这一条读不了（损坏 / 不是 Windows 镜像 / 挂载失败）
    pub error: Option<String>,
}

impl ImageSource {
    pub fn ok(&self) -> bool {
        self.error.is_none() && !self.images.is_empty()
    }
}

/// 单文件探测（「浏览…」用）：按扩展名判断类型，失败原因写在 `error` 里。
pub fn probe_file(path: &str) -> Option<ImageSource> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    let kind = match ext.as_str() {
        "iso" => SourceKind::Iso,
        "wim" => SourceKind::Wim,
        "esd" => SourceKind::Esd,
        "swm" => SourceKind::Swm,
        _ => return None,
    };
    Some(read_source(path, kind))
}

/// 默认扫描根：`<exe>\ISO\`。
pub fn default_root() -> String {
    format!("{}ISO\\", crate::exe_dir())
}

/// 目录指纹：递归收集 ISO/WIM/ESD/SWM 的 (小写相对名, 大小, 修改时间)，用于「有变化才重扫」。
/// 只读元数据，不打开镜像，几百个文件也是微秒级。
pub fn dir_signature(root: &str) -> u64 {
    let mut items: Vec<(String, u64, u128)> = Vec::new();
    collect_sig(root, 0, &mut items);
    items.sort();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, size, mtime) in items {
        for b in name.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        h ^= size;
        h = h.wrapping_mul(0x100_0000_01b3);
        h ^= mtime as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn collect_sig(dir: &str, depth: u32, out: &mut Vec<(String, u64, u128)>) {
    if depth > 32 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_lowercase();
        if p.is_dir() {
            let mut sub: Vec<(String, u64, u128)> = Vec::new();
            collect_sig(&p.to_string_lossy(), depth + 1, &mut sub);
            for (n, s, t) in sub {
                out.push((format!("{name}\\{n}"), s, t));
            }
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "iso" | "wim" | "esd" | "swm") {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        let size = md.len();
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        out.push((name, size, mtime));
    }
}

/// 目录里有没有一个镜像文件（只看一层，最多 400 个条目）。
pub fn has_images(dir: &str) -> bool {
    has_image_file(dir)
}

fn has_image_file(dir: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in rd.flatten().take(400) {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "iso" | "wim" | "esd" | "swm") {
            return true;
        }
    }
    false
}

fn with_slash(p: String) -> String {
    if p.ends_with('\\') {
        p
    } else {
        format!("{p}\\")
    }
}

/// 只在 exe 所在目录/上级目录里找 `ISO` / `PE`（不跨盘），用于默认路径跟随软件位置。
pub fn discover_root_near(pe: bool) -> Option<String> {
    let name = if pe { "PE" } else { "ISO" };
    let mut d = std::path::PathBuf::from(crate::exe_dir());
    for _ in 0..5 {
        let c = d.join(name);
        if has_image_file(&c.to_string_lossy()) {
            return Some(with_slash(c.to_string_lossy().to_string()));
        }
        if !d.pop() {
            break;
        }
    }
    None
}

/// 找不到镜像时自动找目录：先在 exe 附近找，再扫各固定盘根和一层子目录。
/// 典型场景：用户把 exe 单独拷出来，但镜像和 PE 还在解压包目录里。
pub fn discover_root(pe: bool) -> Option<String> {
    if let Some(r) = discover_root_near(pe) {
        return Some(r);
    }
    let name = if pe { "PE" } else { "ISO" };
    for letter in 'C'..='Z' {
        let root = format!("{letter}:\\");
        if !std::path::Path::new(&root).exists() {
            continue;
        }
        let c = format!("{root}{name}");
        if has_image_file(&c) {
            return Some(with_slash(c));
        }
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        for e in rd.flatten().take(80) {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let c2 = p.join(name);
            if has_image_file(&c2.to_string_lossy()) {
                return Some(with_slash(c2.to_string_lossy().to_string()));
            }
        }
    }
    None
}

/// 扫描根目录（递归所有子目录），返回排序后的条目。
pub fn scan(root: &str) -> Vec<ImageSource> {
    let cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    scan_stream(root, &cancel, &mut |s| out.push(s));
    out.sort_by_key(|s| s.file_name.to_lowercase());
    out
}

/// 增量扫描：每探完一个镜像就回调一次（UI 边扫边显示）；`cancel` 置位后尽快返回。
/// 返回 `false` = 被取消。
pub fn scan_stream(
    root: &str,
    cancel: &std::sync::atomic::AtomicBool,
    on_item: &mut dyn FnMut(ImageSource),
) -> bool {
    let mut cache = CacheFile::load();
    let ok = walk_stream(root, 0, cancel, on_item, &mut cache);
    cache.save();
    ok
}

// ---------------------------------------------------------------- 扫描缓存
// 键 = 文件路径（小写），值 = (总大小, 最大 mtime 纳秒) + 已解析结果。
// 修改时间（纳秒）或大小没变就直接复用，跳过最贵的 ISO 挂载 / WIM 解析。

/// 缓存格式版本；改 `ImageSource` 结构或缓存键语义就 +1，旧缓存自动作废。
/// v4：增加 installation_type 并过滤 Setup/PE 辅助映像；旧缓存里的完整 7 项列表作废。
const CACHE_V: u32 = 4;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CacheFile {
    #[serde(default)]
    v: u32,
    #[serde(default)]
    entries: std::collections::BTreeMap<String, CacheEntry>,
    #[serde(skip)]
    used: std::collections::BTreeSet<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CacheEntry {
    size: u64,
    /// 最大修改时间：Unix epoch 起的纳秒数（P2-13，避免同秒同大小替换命中旧缓存）。
    mtime_ns: u64,
    src: ImageSource,
}

impl CacheFile {
    fn load() -> Self {
        let text = std::fs::read_to_string(cache_path()).unwrap_or_default();
        let f: CacheFile = serde_json::from_str(&text).unwrap_or_default();
        if f.v == CACHE_V {
            f
        } else {
            CacheFile::default() // 旧格式：整份作废
        }
    }

    /// 只写回本次扫描真正用到的条目（删掉的镜像自动清理）；超过 5 MB 就不写。
    fn save(&self) {
        let mut out = CacheFile {
            v: CACHE_V,
            ..Default::default()
        };
        for k in &self.used {
            if let Some(e) = self.entries.get(k) {
                out.entries.insert(k.clone(), e.clone());
            }
        }
        let path = cache_path();
        if out.entries.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let Ok(text) = serde_json::to_string(&out) else {
            return;
        };
        if text.len() > 5 * 1024 * 1024 {
            return;
        }
        let tmp = format!("{path}.tmp");
        if std::fs::write(&tmp, &text).is_ok() && std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, &text);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn cache_path() -> String {
    if let Ok(p) = std::env::var("PAL_IMAGES_CACHE") {
        if !p.trim().is_empty() {
            return p;
        }
    }
    format!("{}images-cache.json", crate::data_dir())
}

/// 修改时间转 Unix epoch 纳秒；超出 u64（约公元 2554 年后）饱和，取不到按 0。
fn mtime_nanos(md: &std::fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 一组文件的 (总大小, 最大修改时间纳秒)；任一文件读不到返回 None（不缓存）。
fn stat_key(paths: &[String]) -> Option<(u64, u64)> {
    let mut size = 0u64;
    let mut mtime_ns = 0u64;
    for p in paths {
        let md = std::fs::metadata(p).ok()?;
        size = size.saturating_add(md.len());
        let s = mtime_nanos(&md);
        if s > mtime_ns {
            mtime_ns = s;
        }
    }
    Some((size, mtime_ns))
}

/// 缓存命中就复用；否则真正探测并写回缓存。
fn read_cached(paths: &[String], kind: SourceKind, cache: &mut CacheFile) -> ImageSource {
    let Some(first) = paths.first() else {
        return read_source("", kind);
    };
    let key = first.to_ascii_lowercase();
    let stat = stat_key(paths);
    if let Some((size, mtime_ns)) = stat {
        if let Some(e) = cache.entries.get(&key) {
            if e.size == size && e.mtime_ns == mtime_ns {
                cache.used.insert(key);
                return e.src.clone();
            }
        }
    }
    let src = if paths.len() > 1 {
        read_swm(paths)
    } else {
        read_source(first, kind)
    };
    // 暂时性失败（文件被占用/权限问题/挂载抖动）不写缓存：否则解锁后
    // 文件大小和 mtime 没变，会一直命中旧错误、重扫也不恢复。
    if src.error.is_none() {
        if let Some((size, mtime_ns)) = stat {
            cache.entries.insert(
                key.clone(),
                CacheEntry {
                    size,
                    mtime_ns,
                    src: src.clone(),
                },
            );
            cache.used.insert(key);
        }
    }
    src
}

fn canceled(c: &AtomicBool) -> bool {
    c.load(std::sync::atomic::Ordering::Relaxed)
}

/// PE 镜像目录：`<exe>\PE\`。
pub fn pe_root() -> String {
    format!("{}PE\\", crate::exe_dir())
}

/// 流式计算文件 SHA-256（小写十六进制）；`cancel` 置位时返回 Err("已取消")。
pub fn sha256_file(path: &str, cancel: Option<&AtomicBool>) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = crate::open_read_sequential(path).map_err(|e| format!("打开失败：{e}"))?;
    let mut hasher = Sha256::new();
    // 与备份校验同一套读法：16 MiB 顺序读，磁盘读到哪就是多快。
    let mut buf = vec![0u8; 16 << 20];
    loop {
        if cancel.map(canceled).unwrap_or(false) {
            return Err("已取消".into());
        }
        let n = f.read(&mut buf).map_err(|e| format!("读取失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn walk_stream(
    dir: &str,
    depth: u32,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(ImageSource),
    cache: &mut CacheFile,
) -> bool {
    // 已取消就收工；防御路径环：正常目录不会超过 32 层
    if canceled(cancel) {
        return false;
    }
    if depth > 32 {
        return true;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return true;
    };
    let mut subdirs = Vec::new();
    let mut files: Vec<(String, SourceKind)> = Vec::new();
    for e in rd.flatten() {
        if canceled(cancel) {
            return false;
        }
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p.to_string_lossy().to_string());
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let kind = match ext.as_str() {
            "iso" => SourceKind::Iso,
            "wim" => SourceKind::Wim,
            "esd" => SourceKind::Esd,
            "swm" => SourceKind::Swm,
            _ => continue,
        };
        // 下载还在写（含暂停/中断）的文件：旁边有同名 `.aria2` 控制文件或
        // curl 回退的 `.curldl` 半成品，不是可用镜像。
        let s = p.to_string_lossy();
        if std::path::Path::new(&format!("{s}.aria2")).exists()
            || std::path::Path::new(&format!("{s}.curldl")).exists()
        {
            continue;
        }
        files.push((p.to_string_lossy().to_string(), kind));
    }
    // 目录内按名字排序：边扫边出的顺序也稳定
    files.sort_by_key(|(p, _)| p.to_lowercase());
    subdirs.sort();

    // 分卷镜像先归组：同目录下 install.swm / install2.swm… 是同一个镜像的几卷，
    // 不能当成几个独立镜像，也不能只读首卷就报"缺 install.wim"。
    let mut groups: Vec<(String, Vec<(u32, String)>)> = Vec::new();
    for (path, kind) in &files {
        if *kind != SourceKind::Swm {
            continue;
        }
        let (base, no) = swm_base(path);
        match groups.iter_mut().find(|(k, _)| *k == base) {
            Some((_, list)) => list.push((no, path.clone())),
            None => groups.push((base, vec![(no, path.clone())])),
        }
    }
    for (_, mut list) in groups {
        if canceled(cancel) {
            return false;
        }
        list.sort_by_key(|(no, _)| *no);
        let parts: Vec<String> = list.into_iter().map(|(_, p)| p).collect();
        out(read_cached(&parts, SourceKind::Swm, cache));
    }
    for (path, kind) in files {
        if kind == SourceKind::Swm {
            continue; // 已在上面按组处理
        }
        if canceled(cancel) {
            return false;
        }
        out(read_cached(std::slice::from_ref(&path), kind, cache));
    }
    for d in subdirs {
        if !walk_stream(&d, depth + 1, cancel, out, cache) {
            return false;
        }
    }
    true
}

/// 分卷文件名 → (组名, 卷号)：`install.swm`=(install,1)、`install2.swm`=(install,2)。
fn swm_base(path: &str) -> (String, u32) {
    let p = std::path::Path::new(path);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let base: String = stem.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    let base = if base.is_empty() { stem.clone() } else { base };
    let no = stem[base.len()..].parse::<u32>().unwrap_or(1).max(1);
    (base, no)
}

/// 一组分卷 → 一条 ImageSource（名称带卷数、大小求和、缺卷给原因）。
fn read_swm(parts: &[String]) -> ImageSource {
    let first = parts.first().cloned().unwrap_or_default();
    let mut s = ImageSource {
        path: first.clone(),
        file_name: file_name(&first),
        kind: Some(SourceKind::Swm),
        file_bytes: parts.iter().map(|p| file_size(p)).sum(),
        manual: false,
        parts: parts.to_vec(),
        ..Default::default()
    };
    if parts.len() > 1 {
        s.file_name = format!("{}（{} 卷）", s.file_name, parts.len());
    }
    // 卷号必须从 1 连续；缺卷时明确提示（不然 wimlib 只会报一句看不懂的错）
    let max_no = parts
        .iter()
        .map(|p| swm_base(p).1)
        .max()
        .unwrap_or(1);
    if parts.first().map(|p| swm_base(p).1) != Some(1) {
        s.error = Some("分卷不完整：缺少第 1 卷".into());
        return s;
    }
    if parts.len() as u32 != max_no.min(99) {
        s.error = Some(format!(
            "分卷不完整：应有 {max_no} 卷，只找到 {} 卷",
            parts.len()
        ));
        return s;
    }
    match wim::probe_parts(parts) {
        Ok(w) => {
            // 首卷头里记着真实总卷数：哪怕只找到第 1 卷，也能发现后面几卷缺了
            if let Some((_, total)) = w.part {
                if total as usize > parts.len() {
                    s.error = Some(format!(
                        "分卷不完整：应有 {total} 卷，只找到 {} 卷",
                        parts.len()
                    ));
                    return s;
                }
            }
            if w.images.is_empty() {
                s.error = Some("镜像里没有可安装的版本".into());
            } else {
                s.images = w.images;
                derive_os(&mut s);
            }
        }
        Err(e) => s.error = Some(friendly_error(&e)),
    }
    s
}

fn read_source(path: &str, kind: SourceKind) -> ImageSource {
    let mut s = ImageSource {
        path: path.to_string(),
        file_name: file_name(path),
        kind: Some(kind),
        file_bytes: file_size(path),
        manual: false,
        ..Default::default()
    };
    let inner = match kind {
        SourceKind::Iso => read_iso(path),
        _ => wim::probe(path).map(|w| w.images),
    };
    match inner {
        Ok(images) if !images.is_empty() => {
            s.images = images;
            derive_os(&mut s);
        }
        Ok(_) => s.error = Some("镜像里没有可安装的版本".into()),
        Err(e) => s.error = Some(friendly_error(&e)),
    }
    s
}

/// 从 WIM 的 `version`（如 10.0.26200.9457）推系统家族 / build / 人类可读版本。
fn derive_os(s: &mut ImageSource) {
    let mut best: Option<(u8, u32)> = None;
    for im in &s.images {
        if let Some((fam, build)) = im.version.as_deref().and_then(parse_version) {
            if best.map(|(_, b)| build > b).unwrap_or(true) {
                best = Some((fam, build));
            }
        }
    }
    if let Some((fam, build)) = best {
        // Windows 10 2004~22H2 共用 19041 基线，WIM 的 VERSION/BUILD 和 ntoskrnl 文件版本
        // 都是 19041.xxxx；真正的 19045/22H2 由启用包/离线注册表决定。官方 ESD 文件名
        // 明确带 19045.3803 与 22h2，先在文件名里找功能更新线索，避免统一误显示为 2004。
        let build = if fam == 10 {
            windows10_effective_build(build, &s.path)
        } else {
            build
        };
        s.os_family = Some(fam);
        s.build = Some(build);
        s.os_label = Some(release_label(fam, build));
    }
}

/// 从安装源列表移除 Windows Setup Media / Windows PE / Windows Setup 等辅助映像，
/// 只留下真正可安装的 Windows 版本，并重新推导系统标签。
pub fn retain_installable_images(s: &mut ImageSource) {
    if s.error.is_some() {
        return;
    }
    s.images.retain(crate::wim::WimImage::is_install_image);
    s.os_family = None;
    s.build = None;
    s.os_label = None;
    if s.images.is_empty() {
        s.error = Some("其中没有可安装的 Windows 版本（只有 Setup / PE 映像）".into());
    } else {
        derive_os(s);
    }
}

/// Windows 10 2004~22H2 的 WIM 元数据都是 19041 基线；官方镜像文件名带 `22h2` /
/// `19045.` 等线索时用它还原用户实际会看到的系统版本。普通命名找不到就保持 19041。
fn windows10_effective_build(base_build: u32, path: &str) -> u32 {
    if base_build != 19041 {
        return base_build;
    }
    let name = std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    for (needle, build) in [
        ("22h2", 19045u32),
        ("21h2", 19044),
        ("21h1", 19043),
        ("20h2", 19042),
    ] {
        if name.contains(needle) {
            return build;
        }
    }
    for build in [19045u32, 19044, 19043, 19042] {
        let dotted = format!("{build}.");
        if name.starts_with(&dotted)
            || name.contains(&format!("-{dotted}"))
            || name.contains(&format!("_{dotted}"))
        {
            return build;
        }
    }
    base_build
}

/// `MAJOR.MINOR.BUILD[.SPBUILD]` → (系统家族, build)。
fn parse_version(v: &str) -> Option<(u8, u32)> {
    let mut it = v.trim().split('.');
    let major: u32 = it.next()?.parse().ok()?;
    let minor: u32 = it.next()?.parse().ok()?;
    let build: u32 = it.next()?.parse().ok()?;
    let fam = match (major, minor) {
        (6, 1) => 7u8,
        (6, 2) | (6, 3) => 8,
        (10, _) => {
            if build >= 22000 {
                11
            } else {
                10
            }
        }
        _ => return None,
    };
    Some((fam, build))
}

/// 家族 + build → `Win11 25H2 (26200)`；映射不到就只写 build。
fn release_label(fam: u8, build: u32) -> String {
    if fam == 7 {
        return if build >= 7601 {
            format!("Win7 SP1 ({build})")
        } else {
            format!("Win7 ({build})")
        };
    }
    if fam == 8 {
        return format!("Win8.1 ({build})");
    }
    let (name, rel) = match fam {
        11 => (
            "Win11",
            match build {
                22000 => Some("21H2"),
                22621 => Some("22H2"),
                22631 => Some("23H2"),
                26100 => Some("24H2"),
                26200 => Some("25H2"),
                26300 => Some("26H2"),
                _ => None,
            },
        ),
        10 => (
            "Win10",
            match build {
                10240 => Some("1507"),
                10586 => Some("1511"),
                14393 => Some("1607"),
                15063 => Some("1703"),
                16299 => Some("1709"),
                17134 => Some("1803"),
                17763 => Some("1809"),
                18362 => Some("1903"),
                18363 => Some("1909"),
                19041 => Some("2004"),
                19042 => Some("20H2"),
                19043 => Some("21H1"),
                19044 => Some("21H2"),
                19045 => Some("22H2"),
                _ => None,
            },
        ),
        _ => return format!("Build {build}"),
    };
    match rel {
        Some(r) => format!("{name} {r} ({build})"),
        None => format!("{name} ({build})"),
    }
}

/// 把 Win32 / wimlib 的原始错误翻成人话；括号里保留原始错误码，方便排查。
fn friendly_error(e: &str) -> String {
    let low = e.to_ascii_lowercase();
    let by_text = if low.contains("unexpected end of file")
        || low.contains("could not read data")
        || low.contains("truncated")
        || low.contains("invalid lookup table")
        || low.contains("checksum")
    {
        Some("文件不完整或已损坏")
    } else if (low.contains("invalid") && (low.contains("header") || low.contains("wim")))
        || low.contains("not a wim")
        || low.contains("not a split wim")
    {
        Some("不是有效的 WIM/ESD 镜像")
    } else if low.contains("no such file") || low.contains("cannot find") || low.contains("not found") {
        Some("文件不存在（可能已被移动或删除）")
    } else if low.contains("access is denied") || low.contains("permission denied") {
        Some("没有读取权限")
    } else if low.contains("sharing violation") || low.contains("being used") || low.contains("locked") {
        Some("文件正被其他程序占用")
    } else {
        None
    };
    if let Some(h) = by_text {
        return match last_code(e) {
            Some(c) => format!("{h}（{c}）"),
            None => h.to_string(),
        };
    }
    let hint = match last_code(e) {
        Some(2) => Some("文件不存在（可能已被移动或删除）"),
        Some(3) => Some("路径不存在"),
        Some(5) => Some("没有读取权限"),
        Some(32) | Some(33) => Some("文件正被其他程序占用"),
        Some(112) => Some("磁盘空间不足"),
        Some(123) => Some("文件名或路径过长、含非法字符"),
        Some(1392) => Some("文件已损坏或不完整"),
        _ => None,
    };
    match (hint, last_code(e)) {
        (Some(h), Some(c)) => format!("{h}（{c}）"),
        (Some(h), None) => h.to_string(),
        _ => e.to_string(),
    }
}

/// 取错误串里最后一个 `(数字)` 的十进制值（`… (1392)` / `…（50）` 都认）。
fn last_code(s: &str) -> Option<u32> {
    let close = match (s.rfind(')'), s.rfind('）')) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let before = &s[..close];
    let cut = before
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit())
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let digits = &before[cut..];
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

// ---------------------------------------------------------------- ISO

/// 只读挂载 ISO，读 `sources\install.wim|esd|swm` 的元数据，读完立即卸载。
fn read_iso(path: &str) -> Result<Vec<wim::WimImage>, String> {
    let m = IsoMount::attach(path)?;
    // ISO 刚挂上时卷可能晚几十毫秒出现，重试几次
    for _ in 0..20 {
        if let Some(root) = m.windows_source_root() {
            for f in [
                "sources\\install.wim",
                "sources\\install.esd",
                "sources\\install.swm",
                "sources\\boot.wim",
                "sources\\boot.esd",
            ] {
                let p = format!("{root}{f}");
                if file_exists(&p) {
                    // 分卷：首卷 + install2.swm / install3.swm…
                    if f.ends_with(".swm") {
                        let parts = swm_parts(&p);
                        let w = wim::probe_parts(&parts)?;
                        return Ok(w.images);
                    }
                    let w = wim::probe(&p)?;
                    return Ok(w.images);
                }
            }
            return Err("不是 Windows 安装/PE 镜像（缺少 sources\\install.* 或 boot.*）".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("ISO 挂载后没有出现可读的卷".into())
}

/// 部署用：挂载 Windows ISO，并返回其中 `sources\install.*` 的可读路径。
/// 守卫活着期间 ISO 保持挂载，drop 时自动卸载。
pub struct IsoImage {
    _m: IsoMount,
    pub image: String,
}

pub fn mount_install_iso(path: &str) -> Result<IsoImage, String> {
    crate::log::info("iso", &format!("挂载 ISO：{path}"));
    let m = IsoMount::attach(path)?;
    for _ in 0..30 {
        if let Some(root) = m.windows_source_root() {
            for f in ["sources\\install.wim", "sources\\install.esd", "sources\\install.swm"] {
                let p = format!("{root}{f}");
                if file_exists(&p) {
                    crate::log::info("iso", &format!("挂载成功：{p}"));
                    return Ok(IsoImage { _m: m, image: p });
                }
            }
            crate::log::error("iso", "ISO 里没有 sources\\install.wim|esd|swm");
            return Err("ISO 里没有 sources\\install.wim|esd|swm".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    crate::log::error("iso", "挂载后没有出现可读的卷");
    Err("ISO 挂载后没有出现可读的卷".into())
}

/// 挂载任意 ISO 并返回可读根（用于把 ISO 内容复制到 U 盘）。
pub struct IsoRoot {
    _m: IsoMount,
    pub root: String,
}

pub fn mount_iso_root(path: &str) -> Result<IsoRoot, String> {
    crate::log::info("iso", &format!("挂载 ISO（读取内容）：{path}"));
    let m = IsoMount::attach(path)?;
    for _ in 0..30 {
        for v in volume_names() {
            if m.known.iter().any(|k| k.eq_ignore_ascii_case(&v)) {
                continue;
            }
            if file_exists(&v) {
                crate::log::info("iso", &format!("ISO 挂载成功：{v}"));
                return Ok(IsoRoot { _m: m, root: v });
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err("ISO 挂载后没有出现可读的卷".into())
}

/// 由首卷路径推出全部分卷：`install.swm` → `install2.swm、install3.swm…`（最多 99 卷）。
pub fn swm_parts(first: &str) -> Vec<String> {
    let p = std::path::Path::new(first);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("install");
    let base: String = stem
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_string();
    let base = if base.is_empty() { stem.to_string() } else { base };
    let mut out = vec![first.to_string()];
    for n in 2..=99 {
        let cand = p.with_file_name(format!("{base}{n}.swm"));
        if cand.is_file() {
            out.push(cand.to_string_lossy().to_string());
        } else {
            break;
        }
    }
    out
}

/// 挂载句柄守卫：离开作用域自动 `DetachVirtualDisk` + `CloseHandle`。
struct IsoMount {
    handle: HANDLE,
    /// 挂载前已存在的卷 GUID 路径（用来找新增的卷）
    known: Vec<String>,
}

impl IsoMount {
    fn attach(path: &str) -> Result<Self, String> {
        let api = vd_api().ok_or_else(|| "virtdisk.dll 不可用".to_string())?;
        let known = volume_names();
        let wide = to_wide(path);
        let storage = VirtualStorageType {
            device_id: 1, // VIRTUAL_STORAGE_TYPE_DEVICE_ISO
            vendor_id: GUID::from_u128(0xec98_4aec_a0f9_47e9_901f_7141_5a66_345b),
        };
        let params = OpenParams {
            version: 1, // OPEN_VIRTUAL_DISK_VERSION_1（RDEPTH 唯一字段，结构只有 8 字节）
            rw_depth: 1,
        };
        let mut handle = HANDLE::default();
        let rc = unsafe {
            (api.open)(
                &storage,
                PCWSTR(wide.as_ptr()),
                0x0001_0000 | 0x0004_0000, // VIRTUAL_DISK_ACCESS_READ | DETACH
                0,
                &params,
                &mut handle,
            )
        };
        if rc != 0 {
            return Err(format!("打开 ISO 失败（{rc}）"));
        }
        let rc = unsafe {
            (api.attach)(
                handle,
                std::ptr::null(),
                0x1, // ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if rc != 0 {
            let _ = unsafe { CloseHandle(handle) };
            return Err(format!("挂载 ISO 失败（{rc}）"));
        }
        Ok(Self { handle, known })
    }

    /// 找到新增卷里带 `sources\install.*` 的根（形如 `\\?\Volume{...}\`）。
    fn windows_source_root(&self) -> Option<String> {
        for v in volume_names() {
            if self.known.iter().any(|k| k.eq_ignore_ascii_case(&v)) {
                continue;
            }
            if file_exists(&format!("{v}sources\\install.wim"))
                || file_exists(&format!("{v}sources\\install.esd"))
                || file_exists(&format!("{v}sources\\install.swm"))
                || file_exists(&format!("{v}sources\\boot.wim"))
                || file_exists(&format!("{v}sources\\boot.esd"))
            {
                return Some(v);
            }
        }
        None
    }
}

impl Drop for IsoMount {
    fn drop(&mut self) {
        if let Some(api) = vd_api() {
            let _ = unsafe { (api.detach)(self.handle, 0, 0) };
        }
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

// ---------------------------------------------------------------- virtdisk.dll

/// 系统 DLL 的绝对路径（System32）；裸名会被当前目录 / PATH 里的同名文件劫持。
#[repr(C)]
struct VirtualStorageType {
    device_id: u32,
    vendor_id: GUID,
}

#[repr(C)]
struct OpenParams {
    version: u32,
    rw_depth: u32,
}

struct VdApi {
    open: unsafe extern "system" fn(*const VirtualStorageType, PCWSTR, u32, u32, *const OpenParams, *mut HANDLE) -> i32,
    attach: unsafe extern "system" fn(HANDLE, *const c_void, u32, u32, *const c_void, *const c_void) -> i32,
    detach: unsafe extern "system" fn(HANDLE, u32, u32) -> i32,
}

fn vd_api() -> Option<&'static VdApi> {
    static API: std::sync::OnceLock<Option<VdApi>> = std::sync::OnceLock::new();
    API.get_or_init(|| unsafe {
        // P1-22：系统 DLL 只从 System32 的完整路径加载，不走裸名 / 当前目录搜索。
        let name = to_wide(&crate::system32("virtdisk.dll"));
        let h = LoadLibraryW(PCWSTR(name.as_ptr())).ok()?;
        Some(VdApi {
            open: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*const VirtualStorageType, PCWSTR, u32, u32, *const OpenParams, *mut HANDLE) -> i32,
            >(GetProcAddress(h, windows::core::s!("OpenVirtualDisk"))?),
            attach: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(HANDLE, *const c_void, u32, u32, *const c_void, *const c_void) -> i32,
            >(GetProcAddress(h, windows::core::s!("AttachVirtualDisk"))?),
            detach: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(HANDLE, u32, u32) -> i32,
            >(GetProcAddress(h, windows::core::s!("DetachVirtualDisk"))?),
        })
    })
    .as_ref()
}

// ---------------------------------------------------------------- 工具

fn volume_names() -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = vec![0u16; 512];
    let Ok(h) = (unsafe { FindFirstVolumeW(&mut buf) }) else {
        return out;
    };
    loop {
        let s = u16z(&buf);
        if !s.is_empty() {
            out.push(s);
        }
        buf.iter_mut().for_each(|c| *c = 0);
        if unsafe { FindNextVolumeW(h, &mut buf) }.is_err() {
            break;
        }
    }
    let _ = unsafe { FindVolumeClose(h) };
    out
}

fn file_exists(path: &str) -> bool {
    let w = to_wide(path);
    unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) != u32::MAX }
}

fn file_size(path: &str) -> u64 {
    let w = to_wide(path);
    unsafe {
        if let Ok(h) = CreateFileW(
            PCWSTR(w.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            let mut sz = 0i64;
            let ok = GetFileSizeEx(h, &mut sz).is_ok();
            let _ = CloseHandle(h);
            if ok && sz > 0 {
                return sz as u64;
            }
        }
    }
    0
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn u16z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_known_vector() {
        let p = std::env::temp_dir().join("palingenesis-sha256-test.bin");
        std::fs::write(&p, b"abc").unwrap();
        let h = super::sha256_file(&p.to_string_lossy(), None).unwrap();
        assert_eq!(
            h,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn install_list_filters_setup_and_pe_images() {
        use crate::wim::WimImage;
        let mut src = super::ImageSource {
            path: r"D:\ISO\19045.3803.231204-0204.22h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd".into(),
            file_name: "19045.3803.231204-0204.22h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd".into(),
            images: vec![
                WimImage { index: 1, name: Some("Windows Setup Media".into()), ..Default::default() },
                WimImage { index: 2, name: Some("Microsoft Windows PE (x64)".into()), edition: Some("WindowsPE".into()), installation_type: Some("WindowsPE".into()), version: Some("10.0.19041.3803".into()), ..Default::default() },
                WimImage { index: 3, name: Some("Microsoft Windows Setup (x64)".into()), edition: Some("WindowsPE".into()), installation_type: Some("WindowsPE".into()), version: Some("10.0.19041.3803".into()), ..Default::default() },
                WimImage { index: 4, name: Some("Windows 10 Home".into()), edition: Some("Core".into()), installation_type: Some("Client".into()), version: Some("10.0.19041.3803".into()), ..Default::default() },
                WimImage { index: 7, name: Some("Windows 10 Pro".into()), edition: Some("Professional".into()), installation_type: Some("Client".into()), version: Some("10.0.19041.3803".into()), ..Default::default() },
            ],
            ..Default::default()
        };
        super::retain_installable_images(&mut src);
        assert_eq!(src.images.iter().map(|i| i.index).collect::<Vec<_>>(), vec![4, 7]);
        assert_eq!(src.os_label.as_deref(), Some("Win10 22H2 (19045)"));
        assert_eq!(src.build, Some(19045));
    }

    #[test]
    fn install_list_filters_helper_images_for_win7_to_win11() {
        use crate::wim::WimImage;
        // 覆盖 Win7/8/8.1 旧格式（缺 INSTALLATIONTYPE）与 Win10/11 新格式；
        // 各代都只留下安装映像，辅助 Setup/PE 映像不能出现在版本列表。
        let cases = [
            (7, Some("6.1.7601"), vec!["Windows 7 Ultimate", "Windows 7 Home Premium"], vec!["Windows Setup", "Microsoft Windows PE (x64)"]),
            (6, Some("6.2.9200"), vec!["Windows 8 Pro", "Windows 8"], vec!["Windows Setup Media", "Windows PE"]),
            (6, Some("6.3.9600"), vec!["Windows 8.1 Pro", "Windows 8.1"], vec!["Windows Setup", "Microsoft Windows PE (x64)"]),
            (10, Some("10.0.19045.3803"), vec!["Windows 10 Pro", "Windows 10 Home"], vec!["Windows Setup Media", "Microsoft Windows PE (x64)", "Microsoft Windows Setup (x64)"]),
            (11, Some("10.0.26300.9457"), vec!["Windows 11 Pro", "Windows 11 Home"], vec!["Windows Setup Media", "Microsoft Windows PE (x64)", "Microsoft Windows Setup (x64)"]),
        ];
        for (major, version, good, bad) in cases {
            let mut images: Vec<WimImage> = good
                .iter()
                .enumerate()
                .map(|(i, name)| WimImage {
                    index: i as u32 + 10,
                    name: Some((*name).into()),
                    version: version.map(str::to_string),
                    ..Default::default() // 刻意不填 INSTALLATIONTYPE，模拟旧格式
                })
                .collect();
            for (i, name) in bad.iter().enumerate() {
                let is_pe = name.to_ascii_lowercase().contains("pe");
                images.push(WimImage {
                    index: i as u32 + 1,
                    name: Some((*name).into()),
                    edition: is_pe.then(|| "WindowsPE".into()),
                    installation_type: Some(if is_pe { "WindowsPE".into() } else { "".into() }),
                    version: version.map(str::to_string),
                    ..Default::default()
                });
            }
            let mut src = super::ImageSource { path: format!("test-win{major}.wim"), file_name: format!("test-win{major}.wim"), images, ..Default::default() };
            super::retain_installable_images(&mut src);
            let kept: Vec<_> = src.images.iter().map(|i| i.index).collect();
            assert_eq!(kept.len(), 2, "Win{major} 应该只保留 2 个安装映像：{kept:?}");
            assert_eq!(src.images[0].name.as_deref(), Some(good[0]));
        }
    }

    #[test]
    fn version_labels() {
        assert_eq!(super::release_label(11, 26200), "Win11 25H2 (26200)");
        assert_eq!(super::release_label(10, 19045), "Win10 22H2 (19045)");
        assert_eq!(super::release_label(7, 7601), "Win7 SP1 (7601)");
        assert_eq!(super::release_label(11, 99999), "Win11 (99999)");
        assert_eq!(super::parse_version("10.0.26200.9457"), Some((11, 26200)));
        assert_eq!(super::parse_version("6.1.7601"), Some((7, 7601)));
        assert_eq!(super::parse_version("nope"), None);
        assert_eq!(
            super::windows10_effective_build(
                19041,
                r"C:\ISO\19045.3803.231204-0204.22h2_release_svc_refresh_CLIENTCONSUMER_RET_x64FRE_zh-cn.esd"
            ),
            19045
        );
        assert_eq!(
            super::windows10_effective_build(19041, "Win10_22H2_Chinese_Simplified_x64.iso"),
            19045
        );
        assert_eq!(super::windows10_effective_build(19041, "Win10_21H1_x64.iso"), 19043);
        assert_eq!(super::windows10_effective_build(19041, "plain.iso"), 19041);
        assert_eq!(super::windows10_effective_build(22000, "whatever.iso"), 22000);
    }

    #[test]
    fn scan_does_not_cache_transient_error() {
        let dir = std::env::temp_dir().join("palingenesis-cache-test");
        let _ = std::fs::create_dir_all(&dir);
        let iso = dir.join("a.iso");
        std::fs::write(&iso, b"not-an-iso").unwrap();
        let cache = dir.join("cache.json");
        let _ = std::fs::remove_file(&cache);
        std::env::set_var("PAL_IMAGES_CACHE", &cache);

        let first = super::scan(&dir.to_string_lossy());
        assert_eq!(first.len(), 1);
        assert!(first[0].error.is_some(), "测试文件必须是坏镜像");
        assert!(!cache.exists(), "暂时性探测失败不应写缓存，否则重扫也不恢复");

        let second = super::scan(&dir.to_string_lossy());
        assert_eq!(second.len(), 1);
        assert_eq!(first[0].error, second[0].error);

        let _ = std::fs::remove_file(&cache);
        let _ = std::fs::remove_dir_all(&dir);
        std::env::remove_var("PAL_IMAGES_CACHE");
    }

    #[test]
    fn system_dll_path_is_absolute_system32() {
        let p = crate::system32("virtdisk.dll");
        assert!(std::path::Path::new(&p).is_absolute(), "not absolute: {p}");
        let low = p.to_ascii_lowercase();
        assert!(low.ends_with(r"\system32\virtdisk.dll"), "unexpected: {p}");
        assert!(
            !crate::system32("virtdisk.dll").eq_ignore_ascii_case("virtdisk.dll"),
            "must never be a bare DLL name"
        );
    }

    #[test]
    fn friendly_error_maps_common_cases() {
        let a = super::friendly_error("Could not read data from a file (50)");
        assert!(a.contains("不完整或已损坏"), "{a}");
        assert!(a.contains("50"), "{a}");

        let b = super::friendly_error("打开 ISO 失败 (1392)");
        assert!(b.contains("损坏或不完整"), "{b}");

        let c = super::friendly_error("Access is denied.");
        assert!(c.contains("没有读取权限") || c.contains("占用"), "{c}");

        // 已经翻好的中文理由原样透传
        let d = super::friendly_error("不是 Windows 安装/PE 镜像（缺少 sources\\install.* 或 boot.*）");
        assert!(d.contains("不是 Windows 安装"), "{d}");
    }

    /// P2-13：缓存键用纳秒 mtime；同秒、同大小的替换不得命中旧缓存。
    #[test]
    fn cache_key_uses_nanosecond_mtime_for_same_second_same_size_replacement() {
        use std::time::{Duration, UNIX_EPOCH};
        let dir = std::env::temp_dir().join(format!("palingenesis-cache-ns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("install.wim");
        std::fs::write(&file, b"AAAA").unwrap();
        let path = file.to_string_lossy().to_string();

        let t1 = UNIX_EPOCH + Duration::new(1_700_000_000, 100_000_000);
        let t2 = UNIX_EPOCH + Duration::new(1_700_000_000, 900_000_000);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(t1)
            .unwrap();
        let (size1, ns1) = super::stat_key(std::slice::from_ref(&path)).unwrap();
        assert_eq!(size1, 4);
        assert_eq!(ns1, 1_700_000_000_100_000_000);
        let sig1 = super::dir_signature(&dir.to_string_lossy());

        let mut cache = super::CacheFile::default();
        cache.entries.insert(
            path.to_ascii_lowercase(),
            super::CacheEntry {
                size: size1,
                mtime_ns: ns1,
                src: super::ImageSource {
                    path: "STALE-CACHE-ENTRY".into(),
                    ..Default::default()
                },
            },
        );
        // 相同 mtime + 相同大小：命中旧缓存（行为保持不变）。
        let hit = super::read_cached(std::slice::from_ref(&path), super::SourceKind::Wim, &mut cache);
        assert_eq!(hit.path, "STALE-CACHE-ENTRY");

        // 同秒、同大小，但 mtime 纳秒不同：必须视为新文件并重新探测，不能返回旧缓存。
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(t2)
            .unwrap();
        let (size2, ns2) = super::stat_key(std::slice::from_ref(&path)).unwrap();
        assert_eq!(size2, size1);
        assert_ne!(ns2, ns1);
        let sig2 = super::dir_signature(&dir.to_string_lossy());
        assert_ne!(sig1, sig2, "目录指纹也必须感知亚秒级 mtime 变化");
        let got = super::read_cached(std::slice::from_ref(&path), super::SourceKind::Wim, &mut cache);
        assert_ne!(got.path, "STALE-CACHE-ENTRY", "同秒同大小替换命中了旧缓存");
        assert_ne!(got.error, Some("STALE".to_string()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
