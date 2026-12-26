//! 独立 PE 引导（方案 B）· A 段准备流程。
//!
//! 目标：把「下载到的 PE wim」变成「可被 BCD 一次性启动、并在启动后自动运行本程序」的 PE。
//! 所有写操作都落在**工作目录里的副本**上，源 wim 只读；BCD 只生成命令，不在这里执行。
//!
//! 链路：探测 wim → 复制 → 找启动钩子 → 合并钩子 + 注入 exe/task → 校验 wim → 解包核对 → 备好 boot.sdi。

use std::path::{Path, PathBuf};

use crate::run_tool as run;

/// 我们的程序在 PE 里的固定位置（相对 PE 系统盘）。
pub const PE_DIR: &str = "\\Palingenesis";
pub const PE_EXE: &str = "\\Palingenesis\\palingenesis.exe";
pub const PE_TASK: &str = "\\Palingenesis\\task.json";

/// A 段每一步的结果。
pub struct Step {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookKind {
    /// `\Windows\System32\winpeshl.ini`（标准 WinPE / WinRE）
    Winpeshl,
    /// `\Windows\System32\pecmd.ini`（WinPE 外壳，微PE 等）
    Pecmd,
    /// `\Windows\System32\startnet.cmd`（少数 PE 用它拉起）
    Startnet,
}

impl HookKind {
    pub fn path(self) -> &'static str {
        match self {
            HookKind::Winpeshl => "\\Windows\\System32\\winpeshl.ini",
            HookKind::Pecmd => "\\Windows\\System32\\pecmd.ini",
            HookKind::Startnet => "\\Windows\\System32\\startnet.cmd",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            HookKind::Winpeshl => "winpeshl.ini",
            HookKind::Pecmd => "pecmd.ini",
            HookKind::Startnet => "startnet.cmd",
        }
    }
    fn all() -> [HookKind; 3] {
        [HookKind::Winpeshl, HookKind::Pecmd, HookKind::Startnet]
    }
}

/// wim 探测结果（用现有 libwim 绑定，不解析文本）。
pub struct Probe {
    pub images: u32,
    pub boot_index: u32,
    pub x64: bool,
    pub version: String,
}

pub fn probe(wim: &str) -> Result<Probe, String> {
    let f = crate::wim::probe(wim)?;
    // 优先看 Boot Index 指向的引导镜像；没有 Boot Index 时才退回第一个镜像。
    let im = if f.boot_index > 0 {
        f.images
            .iter()
            .find(|i| i.index == f.boot_index)
            .or_else(|| f.images.first())
    } else {
        f.images.first()
    };
    Ok(Probe {
        images: f.image_count,
        boot_index: f.boot_index,
        x64: im.map(|i| i.arch == Some(9)).unwrap_or(false),
        version: im.and_then(|i| i.version.clone()).unwrap_or_default(),
    })
}

// ============ PE 本地候选校验（第 3 步 PE 获取 / 自动扫描本地 PE）============
//
// 规则（与 UI 预演和 state.rs 对齐）：
// - WIM：能打开，且 Boot Index > 0 指向的镜像必须是 x64；
// - ISO：能挂载，内部至少有一个 x64、Boot Index > 0 的 WIM；
// - 跳过：存在同名 `.aria2` 控制文件或 `.curldl` 半成品（未下载完）、损坏/打不开、03PE、x86；
// - 多候选全部逐项校验，由调用方决定「仅 1 个直接就绪 / 多个进入选择页」。

/// 可用的 PE 候选类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeKind {
    Wim,
    Iso,
}

/// 通过校验的 PE 候选。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeCandidate {
    /// 原始文件路径（WIM 是自身；ISO 是 ISO 文件本身）。
    pub path: PathBuf,
    pub kind: PeKind,
    pub file_name: String,
    pub size: u64,
    /// 选中 WIM 的镜像数。
    pub images: u32,
    /// 选中 WIM 的 Boot Index（必定 > 0）。
    pub boot_index: u32,
    /// 选中镜像的版本（如 `10.0.26200.7171`；读不到为空）。
    pub version: String,
    /// ISO 内选中的 WIM 相对路径（WIM 源为 None）。
    pub source_wim: Option<String>,
}

impl PeCandidate {
    pub fn path_text(&self) -> String {
        self.path.to_string_lossy().to_string()
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            PeKind::Wim => "WIM",
            PeKind::Iso => "ISO",
        }
    }

    /// 给人看的一行校验摘要（日志/详情用）。
    pub fn detail(&self) -> String {
        let mut s = format!(
            "{} · {} 个镜像 · boot index {} · x64",
            self.kind_label(),
            self.images,
            self.boot_index
        );
        if !self.version.is_empty() {
            s.push_str(&format!(" · {}", self.version));
        }
        if let Some(rel) = &self.source_wim {
            s.push_str(&format!(" · {rel}"));
        }
        s
    }
}

/// 候选被跳过的原因（清晰分类，供 UI 日志/失败分类使用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeReject {
    /// 同目录存在 `<name>.aria2`：下载未完成。
    IncompleteDownload,
    /// 文件名明确是 03PE / x86（不是 x64 PE）。
    UnsupportedName,
    /// 文件不存在或不是普通文件。
    Missing,
    /// 扩展名不是 .wim / .iso。
    UnsupportedExt,
    /// WIM 打不开或已损坏。
    WimOpenFailed(String),
    /// ISO 无法挂载或已损坏。
    IsoMountFailed(String),
    /// WIM 里没有任何镜像。
    NoImages,
    /// Boot Index 为 0（不可引导）。
    NotBootable,
    /// Boot Index 指向的镜像不存在。
    BootImageMissing(u32),
    /// 引导镜像不是 x64；None = 读不到架构信息。
    NotX64(Option<u32>),
    /// ISO 里没有任何 .wim。
    IsoNoWim,
    /// ISO 里的 WIM 都不满足 x64 + Boot Index > 0。
    IsoNoUsableWim(String),
}

impl PeReject {
    /// 中文人话原因（日志/失败分类用）。
    pub fn reason(&self) -> String {
        match self {
            PeReject::IncompleteDownload => "下载未完成（存在 .aria2 控制文件）".to_string(),
            PeReject::UnsupportedName => "跳过：03PE / x86 镜像".to_string(),
            PeReject::Missing => "文件不存在".to_string(),
            PeReject::UnsupportedExt => "不支持的文件类型".to_string(),
            PeReject::WimOpenFailed(e) => format!("WIM 无法打开或已损坏：{e}"),
            PeReject::IsoMountFailed(e) => format!("ISO 无法挂载或已损坏：{e}"),
            PeReject::NoImages => "WIM 里没有任何镜像".to_string(),
            PeReject::NotBootable => "Boot Index 为 0，不可引导".to_string(),
            PeReject::BootImageMissing(i) => format!("Boot Index {i} 指向的镜像不存在"),
            PeReject::NotX64(a) => match a {
                Some(0) => "镜像架构为 x86（不是 x64）".to_string(),
                Some(n) => format!("镜像架构不是 x64（ARCH={n}）"),
                None => "读不到镜像架构（不能确认是 x64）".to_string(),
            },
            PeReject::IsoNoWim => "ISO 里没有找到 .wim 文件".to_string(),
            PeReject::IsoNoUsableWim(d) => format!("ISO 里没有可引导的 x64 PE：{d}"),
        }
    }
}

/// 校验通过的 WIM 元数据摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WimPeInfo {
    pub images: u32,
    pub boot_index: u32,
    pub version: String,
}

/// 仅根据已读出的 WIM 元数据做判定（纯函数，不碰磁盘，便于单测）。
///
/// 要求：有镜像；Boot Index > 0；Boot Index 指向的镜像架构为 x64（ARCH=9）。
pub fn validate_wim_meta(f: &crate::wim::WimFile) -> Result<WimPeInfo, PeReject> {
    if f.image_count == 0 || f.images.is_empty() {
        return Err(PeReject::NoImages);
    }
    if f.boot_index == 0 {
        return Err(PeReject::NotBootable);
    }
    let Some(im) = f.images.iter().find(|i| i.index == f.boot_index) else {
        return Err(PeReject::BootImageMissing(f.boot_index));
    };
    if im.arch != Some(9) {
        return Err(PeReject::NotX64(im.arch));
    }
    Ok(WimPeInfo {
        images: f.image_count,
        boot_index: f.boot_index,
        version: im.version.clone().unwrap_or_default(),
    })
}

/// 文件名是否明确不是目标 x64 PE（03PE / x86）。x86_64 / x86-64 仍视为 x64。
pub fn is_other_arch_name(file_name: &str) -> bool {
    let l = file_name.to_ascii_lowercase();
    l.contains("03pe") || (l.contains("x86") && !l.contains("x86_64") && !l.contains("x86-64"))
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// 公共文件检查：存在、非 `.aria2` 半成品、非 03PE/x86 文件名。返回文件大小。
fn check_candidate_file(path: &Path) -> Result<u64, PeReject> {
    if !path.is_file() {
        return Err(PeReject::Missing);
    }
    let name = file_name_of(path);
    let dir = path
        .parent()
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();
    if crate::dl::resumable(&dir, &name) {
        return Err(PeReject::IncompleteDownload);
    }
    if is_other_arch_name(&name) {
        return Err(PeReject::UnsupportedName);
    }
    Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

/// 挂载 ISO 后遇到的一个 WIM 条目（探测结果可能是错误）。
#[derive(Clone, Debug)]
struct IsoWimEntry {
    path: PathBuf,
    rel: String,
    size: u64,
    meta: Result<crate::wim::WimFile, String>,
}

fn probe_iso_wims(root: &str, wims: Vec<PathBuf>) -> Vec<IsoWimEntry> {
    wims.into_iter()
        .map(|p| {
            let s = p.to_string_lossy().to_string();
            let rel = s
                .strip_prefix(root)
                .unwrap_or(&s)
                .trim_start_matches('\\')
                .to_string();
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let meta = crate::wim::probe(&s);
            IsoWimEntry {
                path: p,
                rel,
                size,
                meta,
            }
        })
        .collect()
}

/// 从 ISO 内已探测的 WIM 列表里选最优的 x64 可引导镜像（纯函数）。
/// 返回 (下标, 元数据摘要)；没有合格项时返回带逐项原因的说明。
fn select_iso_wim(entries: &[IsoWimEntry]) -> Result<(usize, WimPeInfo), String> {
    let mut best: Option<(i32, u64, usize, WimPeInfo)> = None;
    let mut rejects: Vec<String> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let base = e.rel.rsplit(['\\', '/']).next().unwrap_or(e.rel.as_str());
        if is_other_arch_name(base) {
            rejects.push(format!("{}：{}", e.rel, PeReject::UnsupportedName.reason()));
            continue;
        }
        let meta = match &e.meta {
            Ok(f) => f,
            Err(err) => {
                rejects.push(format!(
                    "{}：{}",
                    e.rel,
                    PeReject::WimOpenFailed(err.clone()).reason()
                ));
                continue;
            }
        };
        let info = match validate_wim_meta(meta) {
            Ok(info) => info,
            Err(r) => {
                rejects.push(format!("{}：{}", e.rel, r.reason()));
                continue;
            }
        };
        let score = iso_wim_name_score(base, &info.version);
        let better = match &best {
            None => true,
            Some((bs, bz, _, _)) => score > *bs || (score == *bs && e.size > *bz),
        };
        if better {
            best = Some((score, e.size, i, info));
        }
    }
    match best {
        Some((_, _, i, info)) => Ok((i, info)),
        None => {
            let detail = if rejects.is_empty() {
                String::new()
            } else {
                format!("（{}）", rejects.join("；"))
            };
            Err(format!(
                "ISO 里的 WIM 都不是可引导的 x64 PE（需要 x64 且 Boot Index > 0）{detail}"
            ))
        }
    }
}

/// ISO 内 WIM 的命名偏好分（纯函数）。只按 **basename** 评分，不看父目录：
/// 父目录叫 `x86`、`03PE` 等不能影响选择；架构与可引导性已由 WIM 元数据校验
/// （`validate_wim_meta`）保证，不支持的架构在进入评分前就被排除了。
fn iso_wim_name_score(base: &str, version: &str) -> i32 {
    let lname = base.to_ascii_lowercase();
    let mut score = 0i32;
    if lname.contains("11pe")
        || lname.contains("pex64")
        || lname.contains("win11")
        || lname.contains("win10")
        || lname.contains("winpe")
    {
        score += 20;
    }
    if version.starts_with("10.") {
        score += 5;
    }
    score
}

/// 校验一个本地 WIM 候选。
pub fn validate_wim(path: &Path) -> Result<PeCandidate, PeReject> {
    if !is_ext(path, "wim") {
        return Err(PeReject::UnsupportedExt);
    }
    let size = check_candidate_file(path)?;
    let name = file_name_of(path);
    let f = crate::wim::probe(&path.to_string_lossy()).map_err(PeReject::WimOpenFailed)?;
    let info = validate_wim_meta(&f)?;
    Ok(PeCandidate {
        path: path.to_path_buf(),
        kind: PeKind::Wim,
        file_name: name,
        size,
        images: info.images,
        boot_index: info.boot_index,
        version: info.version,
        source_wim: None,
    })
}

/// 校验一个本地 ISO 候选：可挂载，且含 x64 且 Boot Index > 0 的 WIM。
pub fn validate_iso(path: &Path) -> Result<PeCandidate, PeReject> {
    if !is_ext(path, "iso") {
        return Err(PeReject::UnsupportedExt);
    }
    let size = check_candidate_file(path)?;
    let name = file_name_of(path);
    let iso = path.to_string_lossy().to_string();
    let mount = crate::images::mount_iso_root(&iso).map_err(PeReject::IsoMountFailed)?;
    let mut wims = Vec::new();
    collect_wims(Path::new(&mount.root), 0, &mut wims);
    if wims.is_empty() {
        return Err(PeReject::IsoNoWim);
    }
    let entries = probe_iso_wims(&mount.root, wims);
    let (idx, info) = select_iso_wim(&entries).map_err(PeReject::IsoNoUsableWim)?;
    let source_wim = Some(entries[idx].rel.clone());
    drop(mount);
    Ok(PeCandidate {
        path: path.to_path_buf(),
        kind: PeKind::Iso,
        file_name: name,
        size,
        images: info.images,
        boot_index: info.boot_index,
        version: info.version,
        source_wim,
    })
}

/// 校验任意本地 PE 候选（按扩展名分派到 WIM / ISO 校验）。
pub fn validate_pe_candidate(path: &Path) -> Result<PeCandidate, PeReject> {
    if !path.is_file() {
        return Err(PeReject::Missing);
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "wim" => validate_wim(path),
        "iso" => validate_iso(path),
        _ => Err(PeReject::UnsupportedExt),
    }
}

/// 本地自动扫描结果：可用候选 + 被跳过的条目及原因。
#[derive(Clone, Debug, Default)]
pub struct PeScan {
    pub candidates: Vec<PeCandidate>,
    /// 扫到但被跳过的 `.wim` / `.iso` 文件（按路径排序）。
    pub rejected: Vec<(PathBuf, PeReject)>,
}

impl PeScan {
    pub fn has_usable(&self) -> bool {
        !self.candidates.is_empty()
    }

    /// 只检测到 1 个可用 PE 时返回它（调用方直接就绪，不进入选择页）。
    pub fn only_candidate(&self) -> Option<&PeCandidate> {
        if self.candidates.len() == 1 {
            self.candidates.first()
        } else {
            None
        }
    }
}

fn collect_pe_files(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_pe_files(&p, depth + 1, out);
        } else if is_ext(&p, "wim") || is_ext(&p, "iso") {
            out.push(p);
        }
    }
}

/// 递归扫描目录（深度 ≤ 4）下全部 `.wim` / `.iso`，逐个校验。
/// 跳过 `.aria2` 半成品、损坏文件、03PE、x86；结果按路径小写排序，保证稳定。
pub fn scan_pe_dir(dir: &Path) -> PeScan {
    let mut files = Vec::new();
    collect_pe_files(dir, 0, &mut files);
    files.sort_by_key(|p| p.to_string_lossy().to_ascii_lowercase());
    let mut scan = PeScan::default();
    for p in files {
        match validate_pe_candidate(&p) {
            Ok(c) => scan.candidates.push(c),
            Err(r) => scan.rejected.push((p, r)),
        }
    }
    scan
}

/// `scan_pe_dir` 的字符串路径版本。
pub fn scan_pe_dir_str(dir: &str) -> PeScan {
    scan_pe_dir(Path::new(dir))
}

fn wimlib() -> Result<String, String> {
    crate::backup::wimlib_exe().ok_or_else(|| "找不到 wimlib-imagex.exe".to_string())
}

/// P2-18：把 WIM 成员路径规范成纯相对路径；拒绝绝对路径、盘符、`..`、ADS 冒号与 NUL，
/// 防止 wimlib 解压或后续 join 越出临时目录。
fn wim_member_rel(path: &str) -> Result<PathBuf, String> {
    if path.starts_with("\\\\") || path.starts_with("//") {
        return Err(format!("不安全的 WIM 成员路径：{path:?}"));
    }
    let trimmed = path.trim_start_matches(['\\', '/']);
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains(':') {
        return Err(format!("不安全的 WIM 成员路径：{path:?}"));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            std::path::Component::Normal(seg) => out.push(seg),
            std::path::Component::CurDir => {}
            _ => return Err(format!("不安全的 WIM 成员路径：{path:?}")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("不安全的 WIM 成员路径：{path:?}"));
    }
    Ok(out)
}

/// 从 wim 里取一个文件到 `dest_dir`，返回解出来的绝对路径。
fn extract_one(wim: &str, index: u32, path: &str, dest_dir: &Path) -> Result<PathBuf, String> {
    let exe = wimlib()?;
    let dest = dest_dir.display().to_string();
    // P2-18：先校验成员路径；目录创建失败不再静默忽略；所有返回路径都确认仍在 dest_dir 内。
    let rel = wim_member_rel(path)?;
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("创建解包目录 {} 失败：{e}", dest_dir.display()))?;
    let root = std::fs::canonicalize(dest_dir)
        .map_err(|e| format!("解析解包目录 {} 失败：{e}", dest_dir.display()))?;
    run(
        &exe,
        &["extract", wim, &index.to_string(), path, "--dest", &dest],
    )?;
    let inside = |candidate: &Path| -> Result<PathBuf, String> {
        let can = std::fs::canonicalize(candidate)
            .map_err(|e| format!("解析解出的文件 {} 失败：{e}", candidate.display()))?;
        if !can.starts_with(&root) {
            return Err(format!(
                "解出的文件 {} 越出了临时目录 {}，已拒绝使用",
                candidate.display(),
                root.display()
            ));
        }
        Ok(candidate.to_path_buf())
    };
    let got = dest_dir.join(&rel);
    if got.is_file() {
        return inside(&got);
    }
    // 个别版本会把层级摊平，兜底只在临时目录第一层找同名普通文件，且仍校验归属。
    let Some(name) = rel.file_name().and_then(|s| s.to_str()) else {
        return Err(format!("{path} 解出后找不到"));
    };
    if let Ok(rd) = std::fs::read_dir(dest_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.file_name().and_then(|s| s.to_str()) == Some(name) {
                return inside(&p);
            }
        }
    }
    Err(format!("{path} 解出后找不到"))
}

/// 找 PE 的启动钩子：按 winpeshl.ini → pecmd.ini → startnet.cmd 顺序探测（解一个算一个）。
pub fn find_hook(wim: &str, index: u32, tmp: &Path) -> Result<Option<(HookKind, PathBuf)>, String> {
    for kind in HookKind::all() {
        if let Ok(p) = extract_one(wim, index, kind.path(), tmp) {
            return Ok(Some((kind, p)));
        }
    }
    Ok(None)
}

/// `winpeshl.ini`：保证有 `[LaunchApps]`，并在末尾追加一行（已存在则不重复加）。
pub fn merge_winpeshl(orig: Option<&str>, exe_rel: &str) -> String {
    let line = format!("%SYSTEMDRIVE%{exe_rel},/pe-task");
    let mut text = normalize_hook(orig.unwrap_or(""));
    if !text
        .to_ascii_lowercase()
        .contains(&exe_rel.to_ascii_lowercase())
    {
        if !text.to_ascii_lowercase().contains("[launchapps]") {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str("[LaunchApps]\n");
        }
        append_hook_line(&mut text, &line);
    }
    text.replace('\n', "\r\n")
}

/// `pecmd.ini`：追加 `EXEC =<exe> /pe-task`。
pub fn merge_pecmd(orig: Option<&str>, exe_rel: &str) -> String {
    let win = exe_rel.replace('/', "\\");
    let line = format!("EXEC =%SystemDrive%{win} /pe-task");
    let mut text = normalize_hook(orig.unwrap_or(""));
    if !has_pe_task_hook(&text) {
        append_hook_line(&mut text, &line);
    }
    text.replace('\n', "\r\n")
}

/// `startnet.cmd`：追加一条启动命令。
pub fn merge_startnet(orig: Option<&str>, exe_rel: &str) -> String {
    let win = exe_rel.replace('/', "\\");
    let line = format!("%SystemDrive%{win} /pe-task");
    let mut text = normalize_hook(orig.unwrap_or("@echo off\r\n\r\n"));
    if !has_pe_task_hook(&text) {
        append_hook_line(&mut text, &line);
    }
    text.replace('\n', "\r\n")
}

fn normalize_hook(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn has_pe_task_hook(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("/pe-task") && low.contains("palingenesis.exe")
}

/// 不在末尾自有换行时先补换行，再追加命令行并统一为 CRLF。
fn append_hook_line(text: &mut String, line: &str) {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
}
pub fn merge(kind: HookKind, orig: Option<&str>, exe_rel: &str) -> String {
    match kind {
        HookKind::Winpeshl => merge_winpeshl(orig, exe_rel),
        HookKind::Pecmd => merge_pecmd(orig, exe_rel),
        HookKind::Startnet => merge_startnet(orig, exe_rel),
    }
}

/// 启动钩子文本的原编码：写回 merged 时按原样还原，不改动原钩子的编码与 BOM。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HookEncoding {
    /// UTF-8（无 BOM）
    Utf8,
    /// UTF-8 带 BOM（EF BB BF）
    Utf8Bom,
    /// UTF-16LE 带 BOM（FF FE）
    Utf16LeBom,
    /// UTF-16BE 带 BOM（FE FF）
    Utf16BeBom,
    /// 无 BOM 的 ANSI 代码页（如 GBK / CP936、系统 ACP）
    CodePage(u32),
}

impl HookEncoding {
    fn label(self) -> String {
        match self {
            HookEncoding::Utf8 => "UTF-8".to_string(),
            HookEncoding::Utf8Bom => "UTF-8 BOM".to_string(),
            HookEncoding::Utf16LeBom => "UTF-16LE BOM".to_string(),
            HookEncoding::Utf16BeBom => "UTF-16BE BOM".to_string(),
            HookEncoding::CodePage(936) => "GBK / CP936".to_string(),
            HookEncoding::CodePage(cp) => format!("ANSI CP{cp}"),
        }
    }
}

/// 严格识别并解码启动钩子字节：UTF-8 / UTF-8 BOM / UTF-16LE(BOM) / UTF-16BE(BOM)，
/// 无 BOM 时回退到系统 ANSI 代码页（ACP）与 GBK/CP936（按可读性择优）。
/// 任何无法完整解码的字节都返回 Err（绝不静默替换成 U+FFFD），由调用方中止、不覆盖原文件。
fn decode_hook_bytes(bytes: &[u8]) -> Result<(String, HookEncoding), String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .map(|s| (s.to_string(), HookEncoding::Utf8Bom))
            .map_err(|_| "带 BOM 的 UTF-8 含非法字节".to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if rest.starts_with(&[0, 0]) {
            return Err("疑似 UTF-32LE（不支持），拒绝覆盖".to_string());
        }
        return decode_utf16(rest, true).map(|s| (s, HookEncoding::Utf16LeBom));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false).map(|s| (s, HookEncoding::Utf16BeBom));
    }
    // 无 BOM：合法 UTF-8 直接采用；正常脚本文本不含 NUL，出现 NUL 更可能是无 BOM 的
    // UTF-16LE/BE 或二进制，无法可靠识别就拒绝，避免把宽字符当 UTF-8 追加后写坏。
    if let Ok(s) = std::str::from_utf8(bytes) {
        if bytes.contains(&0) {
            return Err(
                "文本含 NUL 字节（疑似无 BOM 的 UTF-16 或二进制），无法可靠识别编码".to_string(),
            );
        }
        return Ok((s.to_string(), HookEncoding::Utf8));
    }
    // 非法 UTF-8：按严格 ANSI 代码页解码（系统 ACP 与 GBK/CP936），无可读结果就拒绝。
    let acp = unsafe { windows::Win32::Globalization::GetACP() };
    let mut cps: Vec<u32> = Vec::new();
    for cp in [acp, 936] {
        if cp != 0 && !cps.contains(&cp) {
            cps.push(cp);
        }
    }
    let mut best: Option<(i32, u32, String)> = None;
    for cp in cps {
        if let Some(s) = decode_code_page_strict(bytes, cp) {
            let score = crate::text_score(&s);
            if best.as_ref().is_none_or(|(top, _, _)| score > *top) {
                best = Some((score, cp, s));
            }
        }
    }
    match best {
        Some((_, cp, s)) => Ok((s, HookEncoding::CodePage(cp))),
        None => Err("既不是合法 UTF-8，也不是系统 ANSI 代码页或 GBK 文本".to_string()),
    }
}

fn decode_utf16(bytes: &[u8], little: bool) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("UTF-16 字节数为奇数".to_string());
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| {
            if little {
                u16::from_le_bytes(*b)
            } else {
                u16::from_be_bytes(*b)
            }
        })
        .collect();
    String::from_utf16(&units).map_err(|_| "UTF-16 含非法代理项".to_string())
}

/// 按指定代码页严格解码：遇非法字节返回 None（不产生 U+FFFD 静默替换）。
fn decode_code_page_strict(bytes: &[u8], cp: u32) -> Option<String> {
    use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
    if bytes.is_empty() {
        return Some(String::new());
    }
    let flags = MB_ERR_INVALID_CHARS;
    let n = unsafe { MultiByteToWideChar(cp, flags, bytes, None) };
    if n <= 0 {
        return None;
    }
    let mut buf = vec![0u16; n as usize];
    let got = unsafe { MultiByteToWideChar(cp, flags, bytes, Some(&mut buf)) };
    if got <= 0 {
        return None;
    }
    buf.truncate(got as usize);
    String::from_utf16(&buf).ok()
}

/// 按原编码/BOM 把 merged 钩子文本回写成字节（新文件默认 UTF-8，无 BOM）。
fn encode_hook_text(text: &str, enc: HookEncoding) -> Result<Vec<u8>, String> {
    match enc {
        HookEncoding::Utf8 => Ok(text.as_bytes().to_vec()),
        HookEncoding::Utf8Bom => {
            let mut out = Vec::with_capacity(text.len() + 3);
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(text.as_bytes());
            Ok(out)
        }
        HookEncoding::Utf16LeBom => Ok(encode_utf16_bom(text, true)),
        HookEncoding::Utf16BeBom => Ok(encode_utf16_bom(text, false)),
        HookEncoding::CodePage(cp) => encode_code_page_strict(text, cp),
    }
}

fn encode_utf16_bom(text: &str, little: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(if little { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
    for u in text.encode_utf16() {
        let b = if little {
            u.to_le_bytes()
        } else {
            u.to_be_bytes()
        };
        out.extend_from_slice(&b);
    }
    out
}

fn encode_code_page_strict(text: &str, cp: u32) -> Result<Vec<u8>, String> {
    use windows::Win32::Globalization::WideCharToMultiByte;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let null = windows::core::PCSTR::null();
    let n = unsafe { WideCharToMultiByte(cp, 0, &wide, None, null, None) };
    if n <= 0 {
        return Err(format!("按代码页 {cp} 编码失败"));
    }
    let mut buf = vec![0u8; n as usize];
    let got = unsafe { WideCharToMultiByte(cp, 0, &wide, Some(&mut buf), null, None) };
    if got <= 0 {
        return Err(format!("按代码页 {cp} 编码失败"));
    }
    buf.truncate(got as usize);
    // 回读校验：代码页若把不可表示的字符静默替换成 '?'，解码回来就对不上，宁可报错也不写坏。
    match decode_code_page_strict(&buf, cp) {
        Some(back) if back == text => Ok(buf),
        _ => Err(format!("代码页 {cp} 无法完整表示合并后的钩子文本")),
    }
}

/// 按原钩子字节解码、合并并回写为同编码/BOM 的字节；没有原钩子时新建 UTF-8（无 BOM）。
/// 返回 (合并后的字节, 使用的编码)。原钩子无法解码或无法按原编码回写时返回 Err，绝不覆盖。
fn merge_hook_bytes(
    kind: HookKind,
    original: Option<&[u8]>,
    exe_rel: &str,
) -> Result<(Vec<u8>, HookEncoding), String> {
    let (text, enc) = match original {
        Some(bytes) => decode_hook_bytes(bytes)?,
        None => (String::new(), HookEncoding::Utf8),
    };
    let merged = merge(
        kind,
        if text.is_empty() { None } else { Some(&text) },
        exe_rel,
    );
    Ok((encode_hook_text(&merged, enc)?, enc))
}

/// 从 `Setup\CmdLine` 推断真正的启动脚本（这是 WinPE 决定跑哪个外壳的唯一权威来源）。
pub fn hook_from_cmdline(s: &str) -> Option<HookKind> {
    let l = s.to_ascii_lowercase();
    if l.contains("pecmd") && l.contains("pecmd.ini") {
        Some(HookKind::Pecmd)
    } else if l.contains("winpeshl") {
        Some(HookKind::Winpeshl)
    } else if l.contains("startnet") {
        Some(HookKind::Startnet)
    } else {
        None
    }
}

/// 读离线 SYSTEM hive 的 `Setup\CmdLine`（RegLoadAppKey，不需要管理员）。
fn offline_cmdline(hive: &Path) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegLoadAppKeyW, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ,
        REG_PROCESS_APPKEY,
    };
    let path = HSTRING::from(hive.to_string_lossy().to_string());
    unsafe {
        let mut root = HKEY::default();
        let rc = RegLoadAppKeyW(&path, &mut root, KEY_READ.0, REG_PROCESS_APPKEY, 0);
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut sub = HKEY::default();
        let rc = RegOpenKeyExW(root, &HSTRING::from("Setup"), 0, KEY_READ, &mut sub);
        if rc != ERROR_SUCCESS {
            let _ = RegCloseKey(root);
            return None;
        }
        let mut ty = Default::default();
        let mut buf = vec![0u8; 2048];
        let mut len = buf.len() as u32;
        let rc = RegQueryValueExW(
            sub,
            &HSTRING::from("CmdLine"),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        );
        let _ = RegCloseKey(sub);
        let _ = RegCloseKey(root);
        if rc != ERROR_SUCCESS || len < 2 {
            return None;
        }
        let wide: Vec<u16> = buf[..len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Some(
            String::from_utf16_lossy(&wide)
                .trim_end_matches('\0')
                .to_string(),
        )
    }
}

/// 输出 BCD 计划（只生成命令文本，不执行）。`{guid}` 由调用者用 `/create` 的结果替换。
///
/// ramdisk 选项对象只用自建 GUID 的 `/device` 私有对象（`{rd-guid}`）；
/// 共享的 `{ramdiskoptions}` 属于整机其它 WIM/WinRE 引导项，计划里不创建、不修改、不删除。
pub fn bcd_plan(wim_rel: &str, sdi_rel: &str, vol: char, uefi: bool) -> Vec<String> {
    // UEFI 与 Legacy 的 Windows Boot Manager 都叫 {bootmgr}。{fwbootmgr} 是固件启动
    // 管理器列表，只能放 {bootmgr} 这类启动管理器，不能把 osloader 项塞进去；
    // 之前 UEFI 分支先写 {fwbootmgr} 会绕过 Windows Boot Manager 的一次性列表，
    // 重启后启动管理器直接报 0xc000000e（找不到所需设备）。
    let fw = "{bootmgr}";
    let loader = if uefi {
        "\\Windows\\System32\\boot\\winload.efi"
    } else {
        "\\Windows\\System32\\boot\\winload.exe"
    };
    vec![
        ":: 0) 先备份： bcdedit /export <存储分区>\\Palingenesis\\boot\\bcd-before.bcd".to_string(),
        ":: ramdisk 选项对象只用自建 GUID（/create {rd-guid} /device），不读写共享的 ramdiskoptions".to_string(),
        "bcdedit /create {rd-guid} /d \"Palingenesis PE ramdisk\" /device   :: 记下返回的私有 ramdisk GUID".to_string(),
        format!("bcdedit /set {{rd-guid}} ramdisksdidevice partition={vol}:"),
        format!("bcdedit /set {{rd-guid}} ramdisksdipath {sdi_rel}"),
        "bcdedit /create /d \"Palingenesis PE\" /application osloader   :: 记下返回的 {guid}"
            .to_string(),
        format!("bcdedit /set {{guid}} device    ramdisk=[{vol}:]{wim_rel},{{rd-guid}}"),
        format!("bcdedit /set {{guid}} osdevice  ramdisk=[{vol}:]{wim_rel},{{rd-guid}}"),
        format!("bcdedit /set {{guid}} path      {loader}"),
        "bcdedit /set {guid} systemroot \\Windows".to_string(),
        "bcdedit /set {guid} winpe      Yes".to_string(),
        "bcdedit /set {guid} detecthal  Yes".to_string(),
        "bcdedit /set {guid} ems        No".to_string(),
        "bcdedit /set {guid} locale     zh-CN".to_string(),
        ":: 不写 displayorder：只在 Windows Boot Manager 的 bootsequence 里排一次，\n:: 下一次启动进 PE；PE 未成功或任务完成后自动回正常系统。".to_string(),
        format!("bcdedit /set {fw} bootsequence {{guid}}"),
    ]
}

/// 桌面侧：创建独立 PE 引导项并设为一次性启动。返回 `{guid}`。
/// 只创建自己的 osloader / ramdisk 对象，并写 `{bootmgr}` 的一次性 bootsequence，
/// 不改持久 displayorder 或固件启动顺序；失败时尽量不留半成品。
///
/// vol 是 PE 引导负载（pe.wim / boot.sdi）所在卷；backup_vol 是 BCD 备份所在卷
/// （不能是可能被格式化的目标卷，用任务存储分区；与 PE 负载盘可以不同）。
pub fn install_entry(
    vol: char,
    backup_vol: char,
    uefi: bool,
    log: &mut dyn FnMut(&str),
) -> Result<Entry, String> {
    // 先做一次「只读健康检查」：bcdedit 能不能跑、BCD 能不能读，
    // 一出问题就把真实原因写在准备日志最前面，避免后面某条 /set 报个看不懂的错。
    match run("bcdedit.exe", &["/enum", "{current}"]) {
        Ok(o) => log(&format!(
            "BCD 可读（{} 行）",
            o.lines().filter(|l| !l.trim().is_empty()).count()
        )),
        Err(e) => {
            let head = e.lines().next().unwrap_or("未知错误").to_string();
            log(&e);
            return Err(format!("读取 BCD 失败：{head}"));
        }
    }

    // BCD 备份放任务存储分区（不会被目标盘格式化带走），PE 引导负载仍由 vol 决定。
    let backup = format!("{backup_vol}:\\Palingenesis\\boot\\bcd-before.bcd");
    if let Some(dir) = std::path::Path::new(&backup).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match run("bcdedit.exe", &["/export", &backup]) {
        Ok(o) => log(&o),
        Err(e) => log(&format!("[!] BCD 备份失败（继续）：{e}")),
    }
    log(&format!("BCD 备份目标：{backup}"));
    // preview.2 曾在 UEFI 写错 {fwbootmgr} displayorder；旧条目不会随新版本安装自动消失。
    // 若不先清理，固件仍可能先尝试旧坏条目，导致新 bootsequence 根本没被 Windows Boot Manager 使用。
    sweep_legacy_boot_entries(log);

    // ramdisk 选项对象只用自建 GUID 的 `/device` 私有对象：
    //   - 共享的 `{ramdiskoptions}` 归整机其它 WIM/WinRE 引导项所有，本工具不创建、不复用、不覆盖、不删除；
    //   - 自建对象失败就直接报错（try_install 会回滚本次已建的 osloader 与 ramdisk 对象），
    //     不再尝试共享对象，也不再把旧对象当「空壳」删掉重建。
    let mut fails: Vec<String> = Vec::new();
    for &kind in RdKind::candidates() {
        log(&format!("—— 尝试 ramdisk 方案：{}", kind.name()));
        match try_install(kind, vol, uefi, log) {
            Ok(e) => {
                log(&format!("[ok] 采用方案：{} → {}", kind.name(), e.rd));
                // 成功也把实际 BCD 回读进日志，便于下次「仍失败」时直接看到 bootsequence/设备值。
                dump_bcd(log);
                return Ok(e);
            }
            Err(e) => {
                let first = e.lines().next().unwrap_or("未知错误").to_string();
                log(&format!("[x] {} 失败：{first}", kind.name()));
                fails.push(format!("{}：{first}", kind.name()));
            }
        }
    }
    dump_bcd(log);
    log("提示：BCD 现状已写进 logs\\prepare.log，可发回排查；也可先点「撤销 PE 引导」清理残项再重试");
    // 多个方案都失败时并成一行（界面横幅只显示第一行，重复的信息没必要藏起来）
    Err(fails.join(" ｜ "))
}

/// 失败时把 BCD 全量导进日志，下次排查不用再猜。
fn dump_bcd(log: &mut dyn FnMut(&str)) {
    log("—— BCD 现状（bcdedit /enum all /v）——");
    match run("bcdedit.exe", &["/enum", "all", "/v"]) {
        Ok(o) => {
            for ln in o.lines().take(200) {
                log(&format!("BCD| {ln}"));
            }
        }
        Err(e) => log(&format!("BCD| 枚举失败：{e}")),
    }
}

/// ramdisk 选项对象的写法。
///
/// 只保留自建 GUID 的 `/device` 私有对象：实测只有 `/create <guid> ... /device` 支持
/// ramdisksdidevice（普通 GUID 对象会被 bcdedit 拒绝「不支持该请求」）。
/// 共享的 `{ramdiskoptions}` 不属于本工具，这里不提供任何创建/复用/重建写法。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RdKind {
    FreshDevice,
}

impl RdKind {
    fn name(self) -> &'static str {
        match self {
            RdKind::FreshDevice => "自建 GUID device 对象",
        }
    }
    /// install_entry 的尝试顺序：只有自建私有对象，失败也不回退到共享 `{ramdiskoptions}`。
    fn candidates() -> &'static [RdKind] {
        &[RdKind::FreshDevice]
    }
}

/// 用一个 ramdisk 方案完整注册一遍；失败即回滚本方案建出来的对象（只删本次自建的 osloader 与 ramdisk）。
fn try_install(
    kind: RdKind,
    vol: char,
    uefi: bool,
    log: &mut dyn FnMut(&str),
) -> Result<Entry, String> {
    let (rd, rd_created) = rd_object(kind, log)?;
    let mut os = String::new();
    match install_body(vol, uefi, &rd, &mut os, log) {
        Ok(guid) => Ok(Entry { guid, rd }),
        Err(e) => {
            if !os.is_empty() {
                let _ = run("bcdedit.exe", &["/delete", &os, "/f"]);
            }
            if rd_created {
                let _ = run("bcdedit.exe", &["/delete", &rd, "/f"]).map(|o| log(&o));
            }
            Err(e)
        }
    }
}

/// `bcdedit /enum <id>` 是否真的读到了对象。
/// 关键：有的 Windows 版本对**不存在的对象**也返回退出码 0 + 空输出，
/// 只看退出码会误判「对象已存在」，随后 `/set` 就报「系统找不到指定的文件」。
fn enum_has(id: &str) -> Option<String> {
    let out = run("bcdedit.exe", &["/enum", id]).ok()?;
    if !enum_output_has_object(&out) {
        return None;
    }
    Some(out)
}

/// `bcdedit /enum` 的输出是否真的包含对象。
/// 不存在的对象只输出一行「没有匹配的对象存储为空。」（退出码仍是 0），
/// 真有对象时至少是「标题 + 分隔线 + 字段」多行。只看退出码会误判。
fn enum_output_has_object(out: &str) -> bool {
    out.lines().filter(|l| !l.trim().is_empty()).count() >= 2
}

/// 准备私有 ramdisk 选项对象：每次新建自建 GUID 的 `/device` 对象。返回 (标识, 是否本次新建)。
/// 不读取、不创建、不改写、不删除共享的 `{ramdiskoptions}`；创建失败直接报错。
fn rd_object(kind: RdKind, log: &mut dyn FnMut(&str)) -> Result<(String, bool), String> {
    let g = new_guid()?;
    log(&format!("创建{} {g}…", kind.name()));
    let out = run(
        "bcdedit.exe",
        &["/create", &g, "/d", "Palingenesis PE ramdisk", "/device"],
    )
    .map_err(|e| format!("创建 {g} 失败：{e}"))?;
    log(&out);
    if enum_has(&g).is_none() {
        // 只可能清理本工具刚生成、绝不属于其它引导项的 GUID。
        let _ = run("bcdedit.exe", &["/delete", &g, "/f"]);
        return Err(format!("创建 {g} 后仍读不到该对象"));
    }
    Ok((g, true))
}

/// 注册结果：osloader 条目 GUID + 本工具自建的私有 ramdisk 对象 GUID。
pub struct Entry {
    pub guid: String,
    pub rd: String,
}

/// 生成一个新 GUID（自建 ramdisk 选项对象用）。
pub(crate) fn new_guid() -> Result<String, String> {
    use windows::Win32::System::Com::CoCreateGuid;
    let g = unsafe { CoCreateGuid() }.map_err(|e| format!("生成 GUID 失败：{e}"))?;
    Ok(format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    ))
}

/// 卷的 NT 设备路径（`\Device\HarddiskVolumeN`）：`partition=X:` 写法失败时的备用写法。
fn volume_device(vol: char) -> Option<String> {
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
    let name: Vec<u16> = format!("{vol}:")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = [0u16; 256];
    let n = unsafe { QueryDosDeviceW(windows::core::PCWSTR(name.as_ptr()), Some(&mut buf)) };
    if n == 0 {
        return None;
    }
    Some(
        String::from_utf16_lossy(&buf[..n as usize])
            .trim_end_matches('\0')
            .to_string(),
    )
}

/// 写 ramdisksdidevice：先 `partition=X:`，失败再试 NT 设备路径两种写法。
/// 全部失败时，返回**第一条**原始错误（它就是根因），其余尝试写进日志。
pub(crate) fn set_sdi_device(rd: &str, vol: char, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let part = format!("partition={vol}:");
    let first = match run("bcdedit.exe", &["/set", rd, "ramdisksdidevice", &part]) {
        Ok(o) => {
            log(&o);
            return Ok(());
        }
        Err(e) => e,
    };
    log(&format!("[!] ramdisksdidevice {part} 失败：{first}"));
    let mut cands: Vec<String> = Vec::new();
    if let Some(dev) = volume_device(vol) {
        cands.push(dev.clone());
        cands.push(format!("partition={dev}"));
    } else {
        log(&format!("[!] 查不到 {vol}: 的 NT 设备路径"));
    }
    for cand in cands {
        log(&format!("改用设备路径写法：{cand}"));
        match run("bcdedit.exe", &["/set", rd, "ramdisksdidevice", &cand]) {
            Ok(o) => {
                log(&o);
                return Ok(());
            }
            Err(e) => log(&format!("[!] 也被拒：{e}")),
        }
    }
    Err(first)
}

/// install_entry 的主体；os 用于失败回滚时删掉已建的 osloader。
fn install_body(
    vol: char,
    uefi: bool,
    rd: &str,
    os: &mut String,
    log: &mut dyn FnMut(&str),
) -> Result<String, String> {
    set_sdi_device(rd, vol, log)?;
    run(
        "bcdedit.exe",
        &[
            "/set",
            rd,
            "ramdisksdipath",
            "\\Palingenesis\\boot\\boot.sdi",
        ],
    )
    .map(|o| log(&o))
    .map_err(|e| format!("写 ramdisksdipath 失败：{e}"))?;

    let out = run(
        "bcdedit.exe",
        &[
            "/create",
            "/d",
            "Palingenesis PE",
            "/application",
            "osloader",
        ],
    )
    .map_err(|e| format!("创建启动项失败：{e}"))?;
    log(&out);
    let guid = find_guid(&out).ok_or_else(|| {
        format!(
            "创建启动项后解析不到 GUID\n原始输出：{}",
            crate::hex_preview(out.as_bytes())
        )
    })?;
    *os = guid.clone();
    log(&format!("新启动项 {guid}"));

    let loader = if uefi {
        "\\Windows\\System32\\boot\\winload.efi"
    } else {
        "\\Windows\\System32\\boot\\winload.exe"
    };
    let device = format!("ramdisk=[{vol}:]\\Palingenesis\\boot\\pe.wim,{rd}");
    for (k, v) in [
        ("device", device.as_str()),
        ("osdevice", device.as_str()),
        ("path", loader),
        ("systemroot", "\\Windows"),
        ("winpe", "Yes"),
        ("detecthal", "Yes"),
        ("ems", "No"),
        ("locale", "zh-CN"),
    ] {
        if let Err(e) = run("bcdedit.exe", &["/set", &guid, k, v]) {
            return Err(format!("写 {k} 失败：{e}"));
        }
    }
    // 写启动顺序：UEFI 与 Legacy 都必须写 Windows Boot Manager 的 {bootmgr}。
    // {fwbootmgr} 是固件 BootOrder（条目应是 {bootmgr} 等启动管理器），不能放 osloader；
    // 写错后固件会直接拿 osloader 去当启动目标，开机即 0xc000000e。
    // 而且不能把 PE 写进持久的 displayorder：只靠 bootsequence 排下一次；
    // 否则 PE 启动失败/没跑完时，之后每次重启都会被再次排第一，回不到正常系统。
    let used = "{bootmgr}";
    match set_boot_sequence(used, &guid, log) {
        Ok(()) => log(&format!("{used} bootsequence = {guid}（只启动一次）")),
        Err(e) => {
            log(&format!("[!] 写 {used} bootsequence 失败：{e}"));
            return Err(format!(
                "写 {used} bootsequence 失败：{}",
                e.lines().next().unwrap_or("未知错误")
            ));
        }
    }
    Ok(guid)
}

/// 设置一次性启动序列。三种写法逐个试：
/// 1) `/set {fw} bootsequence {guid} /addfirst`（元素不存在时 /addfirst 会自动创建）
/// 2) `/set {fw} bootsequence {guid}`（元素已存在）
/// 3) `bcdedit /bootsequence {guid}`（老写法，部分系统只认这个）
fn set_boot_sequence(fw: &str, guid: &str, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let attempts: [&[&str]; 3] = [
        &["/set", fw, "bootsequence", guid, "/addfirst"],
        &["/set", fw, "bootsequence", guid],
        &["/bootsequence", guid],
    ];
    let mut first_err = String::new();
    for args in attempts {
        match run("bcdedit.exe", args) {
            Ok(o) => {
                log(&o);
                log(&format!("（写法：{}）", args.join(" ")));
                return Ok(());
            }
            Err(e) => {
                log(&format!(
                    "[!] {} 失败：{}",
                    args.join(" "),
                    e.lines().next().unwrap_or("")
                ));
                if first_err.is_empty() {
                    first_err = e;
                }
            }
        }
    }
    Err(first_err)
}

/// 自建 ramdisk 对象是否归本工具所有、可以安全删除：
/// 只认 `{GUID}` 形态（`/create <guid> ... /device` 由本工具生成）；
/// 共享的 `{ramdiskoptions}`（大小写不敏感）以及其它任何标识一律不删。
fn owns_ramdisk(rd: &str) -> bool {
    let Some(inner) = rd.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    inner.len() == 36
        && inner.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && inner.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 桌面侧：删除自建引导项并清掉一次性 bootsequence。
/// `rd` 只有是本工具自建的私有 GUID 对象时才一并删除；共享的 `{ramdiskoptions}` 永不删除。
pub fn uninstall_entry(guid: &str, rd: &str, uefi: bool, log: &mut dyn FnMut(&str)) {
    if !guid.is_empty() {
        let _ = run("bcdedit.exe", &["/delete", guid, "/f"]).map(|o| log(&o));
    }
    if owns_ramdisk(rd) {
        let _ = run("bcdedit.exe", &["/delete", rd, "/f"]).map(|o| log(&o));
    }
    let _ = uefi;
    // 只清 Windows Boot Manager 的一次性顺序；不再碰 {fwbootmgr} 的固件 BootOrder。
    let _ = run(
        "bcdedit.exe",
        &["/deletevalue", "{bootmgr}", "bootsequence"],
    )
    .map(|o| log(&o));
    // 旧版本曾把 osloader 误加进 {fwbootmgr} displayorder；升级后撤销时尝试移除，
    // 仅按本次自建 GUID 移除一项，不动其它固件启动项。
    let _ = run(
        "bcdedit.exe",
        &["/set", "{fwbootmgr}", "displayorder", guid, "/remove"],
    )
    .map(|o| log(&o));
}

/// 一个 bcdedit /enum ... /v 对象块（identifier + 字段；字段值可跨行）。
#[derive(Debug, Default)]
struct BcdEntry {
    id: String,
    fields: Vec<(String, String)>,
}

impl BcdEntry {
    fn field(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
    fn is_palingenesis_loader(&self) -> bool {
        let desc = self.field("description").unwrap_or("").trim();
        let has_wim = ["device", "osdevice"].iter().any(|k| {
            self.field(k).is_some_and(|v| {
                v.to_ascii_lowercase()
                    .contains(r"\palingenesis\boot\pe.wim")
            })
        });
        desc.eq_ignore_ascii_case("Palingenesis PE") && has_wim
    }
    fn is_palingenesis_ramdisk(&self) -> bool {
        let desc = self.field("description").unwrap_or("").trim();
        desc.eq_ignore_ascii_case("Palingenesis PE ramdisk")
            && self.field("ramdisksdipath").is_some_and(|v| {
                v.to_ascii_lowercase()
                    .contains(r"\palingenesis\boot\boot.sdi")
            })
    }
}

fn parse_bcd_entries(text: &str) -> Vec<BcdEntry> {
    let mut out: Vec<BcdEntry> = Vec::new();
    let mut cur: Option<BcdEntry> = None;
    for raw in text.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        let trimmed = raw.trim();
        // 中文 bcdedit 用「标识符」，英文用 identifier。只把任何 identifier 当新对象起点。
        let id_rest = trimmed
            .strip_prefix("标识符")
            .or_else(|| trimmed.strip_prefix("identifier"))
            .filter(|r| r.chars().next().is_some_and(|c| c.is_whitespace()));
        if let Some(rest) = id_rest {
            if let Some(e) = cur.take() {
                out.push(e);
            }
            let id = rest.split_whitespace().next().unwrap_or("").to_string();
            cur = Some(BcdEntry {
                id,
                fields: Vec::new(),
            });
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        // 多行列表的续行（如 displayorder / bootsequence）以空白开头，拼到上一个字段值。
        if raw.starts_with(' ') || raw.starts_with('\t') {
            if let Some((_, value)) = e.fields.last_mut() {
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(trimmed);
            }
            continue;
        }
        if let Some(i) = raw.find(char::is_whitespace) {
            let key = raw[..i].to_ascii_lowercase();
            let val = raw[i..].trim().to_string();
            e.fields.push((key, val));
        }
    }
    if let Some(e) = cur {
        out.push(e);
    }
    out
}

fn bcd_has_list_value(blocks: &[BcdEntry], id: &str, field: &str, target: &str) -> bool {
    blocks
        .iter()
        .find(|b| b.id.eq_ignore_ascii_case(id))
        .and_then(|b| b.field(field))
        .is_some_and(|v| v.split_whitespace().any(|t| t.eq_ignore_ascii_case(target)))
}

/// 清掉旧版 Palingenesis 的 BCD 残留（只认 description + 私有 pe.wim/boot.sdi 路径，不碰其它启动项）：
/// - 从 {fwbootmgr} / {bootmgr} displayorder 移除旧 osloader（含 preview.2 的固件顺序污染）；
/// - 若 {bootmgr}/{fwbootmgr} 的 bootsequence 正指向旧 osloader，删除该一次性顺序；
/// - 删除旧 osloader 与其私有 ramdisk 对象；
/// - 若清理前 {fwbootmgr} displayorder 已经没有 {bootmgr}，把 {bootmgr} /addfirst 恢复。
///
/// 这一步在安装新条目前做（install_entry 的 BCD 备份导出之后），失败只记日志不阻断新条目。
fn sweep_legacy_boot_entries(log: &mut dyn FnMut(&str)) {
    let all_out = match run("bcdedit.exe", &["/enum", "all", "/v"]) {
        Ok(o) => o,
        Err(e) => {
            log(&format!("[!] 清理旧引导残留：读取 BCD 失败：{e}"));
            return;
        }
    };
    let all_blocks = parse_bcd_entries(&all_out);
    let fw_blocks = run("bcdedit.exe", &["/enum", "firmware", "/v"])
        .map(|o| parse_bcd_entries(&o))
        .unwrap_or_default();
    let mut old_os: Vec<String> = Vec::new();
    let mut old_rd: Vec<String> = Vec::new();
    for b in all_blocks.iter().chain(fw_blocks.iter()) {
        if !b.id.starts_with('{') {
            continue;
        }
        if b.is_palingenesis_loader() && !old_os.iter().any(|g| g.eq_ignore_ascii_case(&b.id)) {
            old_os.push(b.id.clone());
        }
        if b.is_palingenesis_ramdisk() && !old_rd.iter().any(|g| g.eq_ignore_ascii_case(&b.id)) {
            old_rd.push(b.id.clone());
        }
    }
    if old_os.is_empty() && old_rd.is_empty() {
        return;
    }
    log("—— 清理旧版 Palingenesis 引导残留 ——");
    let fw_has_bootmgr = all_blocks
        .iter()
        .chain(fw_blocks.iter())
        .find(|b| b.id.eq_ignore_ascii_case("{fwbootmgr}"))
        .and_then(|b| b.field("displayorder"))
        .map(|v| {
            v.split_whitespace()
                .any(|t| t.eq_ignore_ascii_case("{bootmgr}"))
        })
        .unwrap_or(true);
    let mut changed_display = false;
    for g in &old_os {
        log(&format!("发现旧版 Palingenesis PE 引导项：{g}"));
        for fw in ["{bootmgr}", "{fwbootmgr}"] {
            if bcd_has_list_value(&all_blocks, fw, "displayorder", g)
                || bcd_has_list_value(&fw_blocks, fw, "displayorder", g)
            {
                match run("bcdedit.exe", &["/set", fw, "displayorder", g, "/remove"]) {
                    Ok(o) => {
                        changed_display = true;
                        log(&format!(
                            "已从 {fw} displayorder 移除旧项 {g}：{}",
                            o.trim()
                        ));
                    }
                    Err(e) => log(&format!("[!] 从 {fw} displayorder 移除 {g} 失败：{e}")),
                }
            }
        }
    }
    // bootsequence 只有在确实指向旧 osloader 时才清，避免误删用户其它 BootNext。
    for fw in ["{bootmgr}", "{fwbootmgr}"] {
        let refers_old = old_os.iter().any(|g| {
            bcd_has_list_value(&all_blocks, fw, "bootsequence", g)
                || bcd_has_list_value(&fw_blocks, fw, "bootsequence", g)
        });
        if refers_old {
            match run("bcdedit.exe", &["/deletevalue", fw, "bootsequence"]) {
                Ok(o) => {
                    changed_display = true;
                    log(&format!(
                        "已清除 {fw} 指向旧 PE 的 bootsequence：{}",
                        o.trim()
                    ));
                }
                Err(e) => log(&format!("[!] 清除 {fw} bootsequence 失败：{e}")),
            }
        }
    }
    for g in &old_os {
        match run("bcdedit.exe", &["/delete", g, "/f"]) {
            Ok(o) => log(&format!(
                "已删除旧版 Palingenesis PE 对象 {g}：{}",
                o.trim()
            )),
            Err(e) => log(&format!("[!] 删除旧版对象 {g} 失败：{e}")),
        }
    }
    for g in &old_rd {
        match run("bcdedit.exe", &["/delete", g, "/f"]) {
            Ok(o) => log(&format!(
                "已删除旧版 Palingenesis ramdisk 对象 {g}：{}",
                o.trim()
            )),
            Err(e) => log(&format!("[!] 删除旧版 ramdisk 对象 {g} 失败：{e}")),
        }
    }
    if !fw_has_bootmgr && changed_display {
        // 旧版把 osloader 塞进固件 displayorder 时可能把 {bootmgr} 挤掉；清理后把 Windows Boot Manager 放回首位。
        match run(
            "bcdedit.exe",
            &[
                "/set",
                "{fwbootmgr}",
                "displayorder",
                "{bootmgr}",
                "/addfirst",
            ],
        ) {
            Ok(o) => log(&format!(
                "已把 {{bootmgr}} 恢复到 {{fwbootmgr}} displayorder 首位：{}",
                o.trim()
            )),
            Err(e) => log(&format!("[!] 恢复 {{bootmgr}} 固件启动顺序失败：{e}")),
        }
    }
    log("旧版引导残留清理结束");
}

/// 生成诊断用 task.json（B 段用：mode=diagnostic，只记录，不写盘）。
///
/// 必须符合当前 `deploy::Task` 的完整 schema：`deploy::read_task` 会校验必填字段，
/// 早期那种只有 `disk_signature`/`storage` 的简化 JSON 会被拒绝，PE 找不到有效任务。
/// 这里直接构造并序列化 `Task`，保证字段名/类型与读取端一致。
/// `disk_sig` 支持十进制或 `0x` 十六进制文本；占位值（如 `pending`）记 0。
pub fn diagnostic_task(disk_sig: &str, storage: &str) -> String {
    let (y, mo, d, h, mi) = crate::now_local();
    let s = disk_sig.trim();
    let parsed = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16)
    } else {
        s.parse::<u32>()
    };
    // 其余全部保持 Task::default()：format_partition/add_boot/reboot_after 均为 false，
    // 诊断模式不会触发任何破坏性动作。
    let t = crate::deploy::Task {
        mode: "diagnostic".into(),
        created: format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"),
        disk_sig: parsed.unwrap_or(0),
        storage_vol: storage.to_string(),
        ..Default::default()
    };
    let mut text =
        serde_json::to_string_pretty(&t).expect("diagnostic Task 只含简单字段，序列化不会失败");
    text.push('\n');
    text
}

/// BCD 语法/权限演练：建一个临时启动项 → 写几个属性 → 读回 → 删除。
/// **不碰** `displayorder` / `bootsequence`，重启行为完全不变。需要管理员。
pub fn bcd_probe(work: &str) -> Vec<Step> {
    let mut steps = Vec::new();
    let backup = format!("{work}\\bcd-before.bcd");
    match run("bcdedit.exe", &["/export", &backup]) {
        Ok(_) => steps.push(Step {
            name: "导出 BCD 备份",
            ok: true,
            detail: backup,
        }),
        Err(e) => {
            steps.push(Step {
                name: "导出 BCD 备份",
                ok: false,
                detail: format!("{e}（需要管理员权限）"),
            });
            return steps;
        }
    }

    // 私有存储里把几种 ramdisk 写法各跑一遍（完全不碰系统 BCD）：
    // 共享 {ramdiskoptions} 只在这个一次性私有存储里做对照，系统 BCD 从不使用；
    // 这里重点确认自建 GUID 的 /device 写法在本机真的可用。
    let store = format!("{work}\\probe-store.bcd");
    let _ = run("bcdedit.exe", &["/createstore", &store]);
    let sdi = "\\Windows\\Boot\\DVD\\EFI\\boot.sdi";
    let mut variants: Vec<(String, Vec<String>)> = vec![(
        "{ramdiskoptions}".to_string(),
        vec![
            "/create".into(),
            "{ramdiskoptions}".into(),
            "/d".into(),
            "probe".into(),
        ],
    )];
    for (tag, dev) in [("plain", false), ("device", true)] {
        if let Ok(g) = new_guid() {
            let mut a: Vec<String> = vec![
                "/create".into(),
                g.clone(),
                "/d".into(),
                format!("probe-{tag}"),
            ];
            if dev {
                a.push("/device".into());
            }
            variants.push((g, a));
        }
    }
    let mut chain_ok = false;
    let mut lines: Vec<String> = Vec::new();
    for (id, create_args) in &variants {
        let mut args: Vec<&str> = vec!["/store", &store];
        args.extend(create_args.iter().map(|s| s.as_str()));
        let mut res = run("bcdedit.exe", &args).map(|_| ());
        if res.is_ok() {
            res = run(
                "bcdedit.exe",
                &[
                    "/store",
                    &store,
                    "/set",
                    id,
                    "ramdisksdidevice",
                    "partition=C:",
                ],
            )
            .map(|_| ());
        }
        if res.is_ok() {
            res = run(
                "bcdedit.exe",
                &["/store", &store, "/set", id, "ramdisksdipath", sdi],
            )
            .map(|_| ());
        }
        if res.is_ok() {
            res = run("bcdedit.exe", &["/store", &store, "/enum", id]).map(|_| ());
        }
        match res {
            Ok(()) => {
                chain_ok = true;
                lines.push(format!("· {id}：可用"));
            }
            Err(e) => lines.push(format!("· {id}：{}", e.lines().next().unwrap_or("失败"))),
        }
    }
    let _ = std::fs::remove_file(&store);
    steps.push(Step {
        name: "ramdisk 三种写法（私有存储）",
        ok: chain_ok,
        detail: if lines.is_empty() {
            "没有可测的写法".into()
        } else {
            lines.join("\n")
        },
    });
    if !chain_ok {
        return steps;
    }

    // ramdisk 选项对象演练：只建一个临时自建 GUID `/device` 对象，走「创建 → 写 → 读回 → 删除」；
    // 共享的 {ramdiskoptions} 全程不读不写（即使当前不存在也不新建）。
    let mut ok = true;
    let mut detail: String;
    let temp = match new_guid() {
        Ok(g) => g,
        Err(e) => {
            steps.push(Step {
                name: "ramdisk 选项对象",
                ok: false,
                detail: e,
            });
            return steps;
        }
    };
    match run(
        "bcdedit.exe",
        &[
            "/create",
            &temp,
            "/d",
            "Palingenesis PE (verify)",
            "/device",
        ],
    ) {
        Ok(_) => {
            if let Err(e) = run(
                "bcdedit.exe",
                &["/set", &temp, "ramdisksdidevice", "partition=C:"],
            ) {
                ok = false;
                detail = e;
            } else if let Err(e) = run(
                "bcdedit.exe",
                &[
                    "/set",
                    &temp,
                    "ramdisksdipath",
                    "\\Windows\\Boot\\DVD\\EFI\\boot.sdi",
                ],
            ) {
                ok = false;
                detail = e;
            } else if enum_has(&temp).is_none() {
                ok = false;
                detail = "创建成功但读回失败".into();
            } else {
                detail = "自建 GUID /device 对象：创建 → 写 sdidevice/sdipath → 读回 通过（已删除临时对象）".into();
            }
            match run("bcdedit.exe", &["/delete", &temp, "/f"]) {
                Ok(_) => {}
                Err(e) => {
                    ok = false;
                    detail = format!(
                        "{detail}；临时对象 {temp} 删除失败：{e}（请手动 bcdedit /delete {temp} /f）"
                    );
                }
            }
        }
        Err(e) => {
            ok = false;
            detail = e;
        }
    }
    steps.push(Step {
        name: "ramdisk 选项对象",
        ok,
        detail,
    });
    if !ok {
        return steps;
    }

    // 临时 osloader 演练：预生成 GUID 交给 `/create <guid> ...`，这样即使 `/create`
    // 的输出解析不到 GUID 也知道该删哪个对象；创建成功后任何后续失败都会 `/delete`。
    let mut run_bcd = |args: &[&str]| -> Result<String, String> { run("bcdedit.exe", args) };
    let mut make_guid = || new_guid();
    steps.extend(probe_temp_osloader(&mut run_bcd, &mut make_guid));
    steps
}

/// 删除 bcd_probe 自己创建的临时 osloader，并生成一条可见的步骤结果。
fn delete_temp_osloader(
    guid: &str,
    run_bcd: &mut dyn FnMut(&[&str]) -> Result<String, String>,
) -> Step {
    match run_bcd(&["/delete", guid, "/f"]) {
        Ok(_) => Step {
            name: "删除临时启动项",
            ok: true,
            detail: "已删除，系统启动项未改变".into(),
        },
        Err(e) => Step {
            name: "删除临时启动项",
            ok: false,
            detail: format!("{e}（残留临时项 {guid}）—— 请手动 bcdedit /delete {guid} /f"),
        },
    }
}

/// 临时 osloader 演练（bcd_probe 用；bcdedit 调用可注入，便于单测）。
///
/// 用本次预生成的 GUID 执行 `/create {guid} ... /application osloader`：
/// - 不依赖解析 `/create` 输出里的 GUID（输出异常/本地化导致解析失败时曾直接 return 泄漏临时项）；
/// - 创建成功后无论写属性/读回是否失败，都会走到末尾的 `/delete {guid} /f` 并记录可见结果；
/// - 只有创建失败（存储里没有本次新建的项）才不删除。
fn probe_temp_osloader(
    run_bcd: &mut dyn FnMut(&[&str]) -> Result<String, String>,
    new_id: &mut dyn FnMut() -> Result<String, String>,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let guid = match new_id() {
        Ok(g) => g,
        Err(e) => {
            steps.push(Step {
                name: "创建临时启动项",
                ok: false,
                detail: e,
            });
            return steps;
        }
    };
    match run_bcd(&[
        "/create",
        &guid,
        "/d",
        "Palingenesis PE (verify)",
        "/application",
        "osloader",
    ]) {
        Ok(_) => steps.push(Step {
            name: "创建临时启动项",
            ok: true,
            detail: guid.clone(),
        }),
        Err(e) => {
            steps.push(Step {
                name: "创建临时启动项",
                ok: false,
                detail: e,
            });
            return steps;
        }
    }

    // 到这里临时项已经创建成功：后面只记录失败、不提前 return，最后统一清理。
    let mut set_ok = true;
    for (k, v) in [
        ("path", "\\Windows\\System32\\boot\\winload.efi"),
        ("systemroot", "\\Windows"),
        ("winpe", "Yes"),
        ("detecthal", "Yes"),
        ("ems", "No"),
    ] {
        if let Err(e) = run_bcd(&["/set", &guid, k, v]) {
            set_ok = false;
            steps.push(Step {
                name: "写入启动项属性",
                ok: false,
                detail: format!("{k} = {v} 失败：{e}"),
            });
            break;
        }
    }
    if set_ok {
        steps.push(Step {
            name: "写入启动项属性",
            ok: true,
            detail: "path / systemroot / winpe / detecthal / ems".into(),
        });
    }

    match run_bcd(&["/enum", &guid]) {
        Ok(out) => steps.push(Step {
            name: "读回启动项",
            ok: out.contains(&guid),
            detail: out
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(12)
                .collect::<Vec<_>>()
                .join("\n"),
        }),
        Err(e) => steps.push(Step {
            name: "读回启动项",
            ok: false,
            detail: e,
        }),
    }

    steps.push(delete_temp_osloader(&guid, run_bcd));
    steps
}

/// 从 bcdedit 输出里找第一个严格形态的 `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`。
/// P2-18：复用 owns_ramdisk 的段长校验；旧实现只数 5 段，`{----...}` 也会被当成 GUID。
pub(crate) fn find_guid(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i + 38 <= chars.len() {
        if chars[i] == '{' && chars[i + 37] == '}' {
            let s: String = chars[i..i + 38].iter().collect();
            if owns_ramdisk(&s) {
                return Some(s);
            }
        }
        i += 1;
    }
    None
}

fn copy(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("复制 {} 失败：{e}", src.display()))
}

fn sdi_source() -> Option<PathBuf> {
    [
        "C:\\Windows\\Boot\\DVD\\EFI\\boot.sdi",
        "C:\\Windows\\Boot\\DVD\\PCAT\\boot.sdi",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

fn is_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case(ext))
        .unwrap_or(false)
}

// 本程序只跑 Windows：这里就是清 Windows 的只读属性，不涉及 Unix 权限位。
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(path: &Path) {
    if let Ok(md) = std::fs::metadata(path) {
        let mut perm = md.permissions();
        if perm.readonly() {
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(path, perm);
        }
    }
}

fn collect_wims(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_wims(&p, depth + 1, out);
        } else if is_ext(&p, "wim") {
            out.push(p);
        }
    }
}

struct IsoWimPick {
    path: PathBuf,
    rel: String,
    images: u32,
    boot: u32,
    version: String,
}

/// 挂载 PE ISO，递归找可引导的 x64 WIM（FirPE 布局是 BOOT\11PEX64.WIM + BOOT\03PE.WIM）。
/// 不写死路径：逐个探测 WIM 元数据，排除 x86/03PE 镜像，按命名提示与体积取最优。
fn pick_pe_wim_from_iso(iso: &str) -> Result<(crate::images::IsoRoot, IsoWimPick), String> {
    let mount = crate::images::mount_iso_root(iso)?;
    let root = Path::new(&mount.root);
    let mut wims = Vec::new();
    collect_wims(root, 0, &mut wims);
    if wims.is_empty() {
        return Err("ISO 里没有找到 .wim 文件".into());
    }
    let entries = probe_iso_wims(&mount.root, wims);
    let (idx, info) = select_iso_wim(&entries)?;
    let e = &entries[idx];
    let pick = IsoWimPick {
        path: e.path.clone(),
        rel: e.rel.clone(),
        images: info.images,
        boot: info.boot_index,
        version: info.version,
    };
    Ok((mount, pick))
}

/// `stage_a` 在 `work` 下独占产生的子目录 / 文件（清理旧产物时只动这些名字，
/// 绝不删除调用方仍在写的 `logs`、report.txt、bcd 备份等其它内容）。
const STAGE_A_OWNED_DIRS: [&str; 4] = ["boot", "hive", "hook", "check"];
const STAGE_A_OWNED_FILES: [&str; 4] = [
    "palingenesis.exe",
    "task.json",
    "libwim-15.dll",
    "wimlib-imagex.exe",
];

/// 删除 `work` 下一个自有产物（文件、目录、符号链接/联接本身；不跟随链接进入别处）。
/// 不存在视为成功；其它失败返回带路径的 Err，由调用方中止 stage_a。
fn remove_owned_entry(p: &Path) -> Result<(), String> {
    let md = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("检查旧工作产物 {} 失败：{e}", p.display())),
    };
    let ft = md.file_type();
    let attempt = || -> std::io::Result<()> {
        if ft.is_symlink() {
            // 只移除链接/联接本身：目录链接用 remove_dir，文件链接回退 remove_file。
            std::fs::remove_dir(p).or_else(|_| std::fs::remove_file(p))
        } else if ft.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        }
    };
    let r = match attempt() {
        Err(_) if !ft.is_symlink() => {
            // 从只读媒介复制来的旧 exe/文件可能带只读属性：清掉自有产物的只读位后重试一次。
            make_writable(p);
            attempt()
        }
        r => r,
    };
    match r {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("清理旧工作产物 {} 失败：{e}", p.display())),
    }
}

/// 清理上一次 `stage_a` 留下的自有产物：重试时 boot/hive/hook/check 与注入用的
/// exe/task/运行库都会从干净状态重新生成，不会沿用旧 exe、旧钩子或旧解包核对文件。
/// 只删 [`STAGE_A_OWNED_DIRS`] / [`STAGE_A_OWNED_FILES`] 里明确的名字，保留 logs 等。
fn clean_stage_a_owned(work: &Path) -> Result<(), String> {
    for name in STAGE_A_OWNED_DIRS.iter().chain(STAGE_A_OWNED_FILES.iter()) {
        remove_owned_entry(&work.join(name))?;
    }
    Ok(())
}

/// 输入 PE 源若位于将被清理的自有产物路径内，返回该路径（拒绝清理，避免删掉源文件）。
fn stage_a_source_in_owned(work: &Path, pe_src: &str) -> Option<String> {
    let src = std::fs::canonicalize(pe_src).ok()?;
    for name in STAGE_A_OWNED_DIRS.iter().chain(STAGE_A_OWNED_FILES.iter()) {
        let p = work.join(name);
        if let Ok(canon) = std::fs::canonicalize(&p) {
            if src == canon || src.starts_with(&canon) {
                return Some(p.display().to_string());
            }
        }
    }
    None
}

/// A 段全流程：全部在 `work` 下进行，不碰源 wim、不碰 BCD。
/// `pe_src` 支持 `.wim` 直接使用；也支持 PE `.iso`（FirPE 等），会挂载后提取其中的
/// 可引导 x64 WIM 到工作目录再继续。
pub fn stage_a(pe_src: &str, work: &str, exe_src: &str) -> Vec<Step> {
    let mut steps = Vec::new();
    let work_dir = PathBuf::from(work);
    // 每次开始先清理本流程自有的旧产物：固定子目录复用曾经让重试沿用旧 exe/钩子/核对文件。
    // logs 等其它内容不动；若 PE 源就在待清理目录里则拒绝清理。
    if let Some(owned) = stage_a_source_in_owned(&work_dir, pe_src) {
        steps.push(Step {
            name: "清理旧工作产物",
            ok: false,
            detail: format!(
                "PE 源 {pe_src} 位于 stage_a 自有工作路径 {owned} 内，拒绝清理（请把源文件移出工作目录后重试）"
            ),
        });
        return steps;
    }
    if let Err(e) = clean_stage_a_owned(&work_dir) {
        steps.push(Step {
            name: "清理旧工作产物",
            ok: false,
            detail: e,
        });
        return steps;
    }
    let boot_dir = work_dir.join("boot");
    let wim = boot_dir.join("pe.wim");
    let _ = std::fs::create_dir_all(&boot_dir);

    let mut from_iso = false;
    if is_ext(Path::new(pe_src), "iso") {
        let (mount, pick) = match pick_pe_wim_from_iso(pe_src) {
            Ok(v) => v,
            Err(e) => {
                steps.push(Step {
                    name: "挂载 PE ISO",
                    ok: false,
                    detail: e,
                });
                return steps;
            }
        };
        let _ = std::fs::remove_file(&wim);
        let copied = std::fs::copy(&pick.path, &wim)
            .map(|_| ())
            .map_err(|e| format!("从 ISO 复制 {} 失败：{e}", pick.rel));
        drop(mount); // 卸载 ISO
        match copied {
            Ok(()) => {
                // ISO 里的文件带只读属性，复制后要清掉，否则 wimlib update 会报只读
                make_writable(&wim);
                from_iso = true;
                let mut detail = format!(
                    "{} → {}（{} 个镜像 · boot index {} · x64",
                    Path::new(pe_src)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(pe_src),
                    pick.rel,
                    pick.images,
                    pick.boot
                );
                if !pick.version.is_empty() {
                    detail.push_str(&format!(" · {}", pick.version));
                }
                detail.push('）');
                steps.push(Step {
                    name: "挂载 PE ISO",
                    ok: true,
                    detail,
                });
            }
            Err(e) => {
                steps.push(Step {
                    name: "挂载 PE ISO",
                    ok: false,
                    detail: e,
                });
                return steps;
            }
        }
    }

    // 1. 探测
    let probe_src = if from_iso {
        wim.display().to_string()
    } else {
        pe_src.to_string()
    };
    let p = match probe(&probe_src) {
        Ok(p) => p,
        Err(e) => {
            steps.push(Step {
                name: "读取 PE 镜像",
                ok: false,
                detail: e,
            });
            return steps;
        }
    };
    let mut detail = format!(
        "{} 个镜像 · boot index {} · {}",
        p.images,
        p.boot_index,
        if p.x64 { "x64" } else { "非 x64" }
    );
    if !p.version.is_empty() {
        detail.push_str(&format!(" · {}", p.version));
    }
    if p.boot_index == 0 {
        detail.push_str(" · [!] Boot Index 为 0，可能不能直接引导");
    }
    steps.push(Step {
        name: "读取 PE 镜像",
        ok: true,
        detail,
    });

    // 2. 复制副本（ISO 已经在上面提取到同一路径，不再重复复制）
    let wim_s = wim.display().to_string();
    if from_iso {
        steps.push(Step {
            name: "复制到工作目录",
            ok: true,
            detail: format!("已由 ISO 提取：{wim_s}"),
        });
    } else {
        if let Err(e) = copy(Path::new(pe_src), &wim) {
            steps.push(Step {
                name: "复制到工作目录",
                ok: false,
                detail: e,
            });
            return steps;
        }
        make_writable(&wim);
        steps.push(Step {
            name: "复制到工作目录",
            ok: true,
            detail: wim_s.clone(),
        });
    }
    let index = if p.boot_index > 0 { p.boot_index } else { 1 };

    // 3. 读启动链（Setup\CmdLine）→ 决定注入哪个脚本
    let hive_dir = work_dir.join("hive");
    let cmdline = extract_one(
        &wim_s,
        index,
        "\\Windows\\System32\\config\\SYSTEM",
        &hive_dir,
    )
    .ok()
    .and_then(|h| offline_cmdline(&h));
    let hint = cmdline.as_deref().and_then(hook_from_cmdline);
    steps.push(Step {
        name: "读取启动链",
        ok: cmdline.is_some(),
        detail: match (&cmdline, hint) {
            (Some(c), Some(h)) => format!("Setup\\CmdLine = {c} → 注入 {}", h.label()),
            (Some(c), None) => format!("Setup\\CmdLine = {c} → 认不出启动脚本，按顺序探测"),
            (None, _) => "读不到 Setup\\CmdLine，按顺序探测钩子".to_string(),
        },
    });

    let hook_dir = work_dir.join("hook");
    let found = match hint {
        Some(k) => match extract_one(&wim_s, index, k.path(), &hook_dir) {
            Ok(p) => Some((k, p)),
            Err(_) => {
                steps.push(Step {
                    name: "识别启动钩子",
                    ok: false,
                    detail: format!("启动链指向 {}，但 wim 里没有这个文件", k.label()),
                });
                return steps;
            }
        },
        None => match find_hook(&wim_s, index, &hook_dir) {
            Ok(h) => h,
            Err(e) => {
                steps.push(Step {
                    name: "识别启动钩子",
                    ok: false,
                    detail: e,
                });
                return steps;
            }
        },
    };
    let (kind, orig_path) = match found {
        Some((k, p)) => (k, Some(p)),
        None => (HookKind::Winpeshl, None),
    };
    // 原钩子必须按字节读取并严格识别编码：读不出/解不了就中止，绝不拿空串当原文去覆盖。
    let original = match &orig_path {
        Some(p) => match std::fs::read(p) {
            Ok(b) => Some(b),
            Err(e) => {
                steps.push(Step {
                    name: "识别启动钩子",
                    ok: false,
                    detail: format!("读取原钩子 {} 失败：{e}（原文件未改动）", p.display()),
                });
                return steps;
            }
        },
        None => None,
    };
    // 4. 合并 + 注入：merged 按原钩子的编码/BOM 回写；新文件默认 UTF-8。
    let (merged_bytes, hook_enc) = match merge_hook_bytes(kind, original.as_deref(), PE_EXE) {
        Ok(v) => v,
        Err(e) => {
            steps.push(Step {
                name: "识别启动钩子",
                ok: false,
                detail: match &orig_path {
                    Some(p) => format!(
                        "原钩子 {} 无法识别/回写编码（{e}）；为避免覆盖已中止，原文件未改动",
                        p.display()
                    ),
                    None => format!("生成启动钩子失败：{e}"),
                },
            });
            return steps;
        }
    };
    steps.push(Step {
        name: "识别启动钩子",
        ok: true,
        detail: match &orig_path {
            Some(p) => format!(
                "{}（追加，不覆盖 · 原编码 {}）· {}",
                kind.label(),
                hook_enc.label(),
                p.display()
            ),
            None => "没有现成钩子，将新建 winpeshl.ini（UTF-8）".to_string(),
        },
    });
    let merged_path = hook_dir.join(format!("merged-{}", kind.label()));
    if let Err(e) = std::fs::write(&merged_path, &merged_bytes) {
        steps.push(Step {
            name: "注入程序与钩子",
            ok: false,
            detail: e.to_string(),
        });
        return steps;
    }
    let exe_dst = work_dir.join("palingenesis.exe");
    if let Err(e) = copy(Path::new(exe_src), &exe_dst) {
        steps.push(Step {
            name: "注入程序与钩子",
            ok: false,
            detail: e,
        });
        return steps;
    }
    let task_src = work_dir.join("task.json");
    let _ = std::fs::write(&task_src, diagnostic_task("pending", work));

    let exe = match wimlib() {
        Ok(e) => e,
        Err(e) => {
            steps.push(Step {
                name: "注入程序与钩子",
                ok: false,
                detail: e,
            });
            return steps;
        }
    };
    let mut adds = vec![
        format!("add \"{}\" {PE_EXE}", exe_dst.display()),
        format!("add \"{}\" {PE_TASK}", task_src.display()),
        format!("add \"{}\" {}", merged_path.display(), kind.path()),
    ];
    // 运行库：PE 里要能读/写 wim（libwim）或调用 wimlib-imagex
    let mut libs = 0;
    if let Some(dir) = Path::new(exe_src).parent() {
        for name in ["libwim-15.dll", "wimlib-imagex.exe"] {
            let src = crate::sibling_file(name).unwrap_or_else(|| dir.join(name));
            if !src.is_file() {
                continue;
            }
            let dst = work_dir.join(name);
            if let Err(e) = copy(&src, &dst) {
                steps.push(Step {
                    name: "注入程序与钩子",
                    ok: false,
                    detail: e,
                });
                return steps;
            }
            adds.push(format!(
                "add \"{}\" \\Palingenesis\\{}",
                dst.display(),
                name
            ));
            libs += 1;
        }
    }
    for c in adds {
        let arg = format!("--command={c}");
        if let Err(e) = run(&exe, &["update", &wim_s, &index.to_string(), &arg]) {
            steps.push(Step {
                name: "注入程序与钩子",
                ok: false,
                detail: e,
            });
            return steps;
        }
    }
    steps.push(Step {
        name: "注入程序与钩子",
        ok: true,
        detail: format!(
            "{} 项写入 · 钩子 {} · 程序 {} KB · 运行库 {} 个",
            3 + libs,
            kind.label(),
            std::fs::metadata(&exe_dst)
                .map(|m| m.len() / 1024)
                .unwrap_or(0),
            libs
        ),
    });

    // 5. 校验 wim
    match run(&exe, &["verify", &wim_s]) {
        Ok(_) => steps.push(Step {
            name: "校验 WIM",
            ok: true,
            detail: "完整性通过".into(),
        }),
        Err(e) => steps.push(Step {
            name: "校验 WIM",
            ok: false,
            detail: e,
        }),
    }

    // 6. 取回核对（不整包 apply）：把注入的三个文件解出来
    let check_dir = work_dir.join("check");
    let mut got: Vec<(String, PathBuf)> = Vec::new();
    let mut misses = Vec::new();
    for path in [PE_EXE, PE_TASK, kind.path()] {
        match extract_one(&wim_s, index, path, &check_dir) {
            Ok(p) if std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) => {
                got.push((path.to_string(), p))
            }
            _ => misses.push(path),
        }
    }
    let hook_ok = got
        .iter()
        .find(|(k, _)| k == kind.path())
        // 解包核对与 stage_a 读取走同一套编码识别（UTF-16/UTF-8 BOM/GBK 都能核对）。
        .and_then(|(_, p)| std::fs::read(p).ok())
        .and_then(|b| decode_hook_bytes(&b).ok())
        .map(|(s, _)| s.contains("palingenesis.exe") && s.contains("/pe-task"))
        .unwrap_or(false);
    steps.push(Step {
        name: "解包核对",
        ok: misses.is_empty() && hook_ok,
        detail: if misses.is_empty() && hook_ok {
            "程序 / 任务 / 钩子 3 项都能取回，钩子里含 /pe-task".to_string()
        } else if !misses.is_empty() {
            format!("取不回：{}", misses.join("、"))
        } else {
            "钩子取回了，但里面没有 /pe-task".to_string()
        },
    });

    // 7. boot.sdi
    match sdi_source() {
        Some(src) => {
            let dst = boot_dir.join("boot.sdi");
            match copy(&src, &dst) {
                Ok(()) => steps.push(Step {
                    name: "准备 boot.sdi",
                    ok: true,
                    detail: format!(
                        "{} → {}（{} KB）",
                        src.display(),
                        dst.display(),
                        std::fs::metadata(&dst).map(|m| m.len() / 1024).unwrap_or(0)
                    ),
                }),
                Err(e) => steps.push(Step {
                    name: "准备 boot.sdi",
                    ok: false,
                    detail: e,
                }),
            }
        }
        None => steps.push(Step {
            name: "准备 boot.sdi",
            ok: false,
            detail: "本机 C:\\Windows\\Boot\\DVD 下没有 boot.sdi".into(),
        }),
    }

    // 8. BCD 计划（只打印）
    let vol = work
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic())
        .unwrap_or('D');
    let plan = bcd_plan(
        "\\Palingenesis\\boot\\pe.wim",
        "\\Palingenesis\\boot\\boot.sdi",
        vol,
        true,
    );
    steps.push(Step {
        name: "BCD 计划（dry-run）",
        ok: true,
        detail: plan.join("\n"),
    });

    steps
}

/// 把目录打成 wim（自测用；生成的 wim Boot Index = 0）。
pub fn pack_test_wim(src_dir: &str, wim_out: &str) -> Result<(), String> {
    let exe = wimlib()?;
    let _ = std::fs::remove_file(wim_out);
    run(&exe, &["capture", src_dir, wim_out, "--compress=LZX"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn enum_output_detects_missing_object() {
        // 不存在：单行提示（真实输出，退出码仍是 0）
        assert!(!enum_output_has_object("没有匹配的对象存储为空。\r\n"));
        assert!(!enum_output_has_object(""));
        // 存在：标题 + 分隔线 + 字段
        let present = "安装程序 Ramdisk 选项\r\n---------------------\r\n标识符                  {ramdiskoptions}\r\ndescription             probe\r\n";
        assert!(enum_output_has_object(present));
    }

    #[test]
    fn winpeshl_append_keeps_original() {
        let orig = "[LaunchApps]\r\n%SYSTEMDRIVE%\\windows\\system32\\winpeshl.exe\r\n";
        let out = merge_winpeshl(Some(orig), PE_EXE);
        assert!(out.contains("winpeshl.exe"));
        assert!(out.contains("palingenesis.exe,/pe-task"));
        let again = merge_winpeshl(Some(&out), PE_EXE);
        assert_eq!(again.matches("palingenesis.exe").count(), 1);
    }

    #[test]
    fn winpeshl_creates_section_when_missing() {
        let out = merge_winpeshl(None, PE_EXE);
        assert!(out.contains("[LaunchApps]"));
        assert!(out.contains("%SYSTEMDRIVE%\\Palingenesis\\palingenesis.exe,/pe-task"));
    }

    #[test]
    fn pecmd_and_startnet_append() {
        let p = merge_pecmd(Some("CALL foo\r\n"), PE_EXE);
        assert!(p.contains("CALL foo"));
        assert!(p.contains("EXEC =%SystemDrive%\\Palingenesis\\palingenesis.exe /pe-task"));
        let s = merge_startnet(Some("@echo off\r\n"), PE_EXE);
        assert!(s.contains("@echo off"));
        assert!(s.contains("%SystemDrive%\\Palingenesis\\palingenesis.exe /pe-task"));
    }

    #[test]
    fn hook_merges_are_idempotent_and_case_insensitive() {
        let p = merge_pecmd(None, PE_EXE);
        assert_eq!(merge_pecmd(Some(&p), PE_EXE), p);
        let upper = "EXEC =%SystemDrive%\\Palingenesis\\Palingenesis.EXE /PE-TASK\r\n";
        assert_eq!(merge_pecmd(Some(upper), PE_EXE), upper);
        let s = merge_startnet(None, PE_EXE);
        assert_eq!(merge_startnet(Some(&s), PE_EXE), s);
        assert_eq!(s.matches("/pe-task").count(), 1);
        let w = merge_winpeshl(None, PE_EXE);
        assert_eq!(merge_winpeshl(Some(&w), PE_EXE), w);
    }

    #[test]
    fn hook_from_setup_cmdline() {
        assert_eq!(
            hook_from_cmdline("Pecmd.exe Main %Windir%\\System32\\Pecmd.ini"),
            Some(HookKind::Pecmd)
        );
        assert_eq!(hook_from_cmdline("winpeshl.exe"), Some(HookKind::Winpeshl));
        assert_eq!(
            hook_from_cmdline("cmd.exe /c startnet.cmd"),
            Some(HookKind::Startnet)
        );
        assert_eq!(hook_from_cmdline("setup.exe /unattend"), None);
    }

    #[test]
    fn bcd_plan_has_ramdisk_entry() {
        let plan = bcd_plan(
            "\\Palingenesis\\boot\\pe.wim",
            "\\Palingenesis\\boot\\boot.sdi",
            'D',
            true,
        );
        let text = plan.join("\n");
        // ramdisk 只用自建 GUID 的私有 /device 对象；计划里不能出现对共享 {ramdiskoptions} 的创建/写入/删除。
        assert!(text.contains("ramdisk=[D:]\\Palingenesis\\boot\\pe.wim,{rd-guid}"));
        assert!(text.contains("/create {rd-guid}") && text.contains("/device"));
        for verb in ["/create", "/set", "/delete"] {
            assert!(
                !text.contains(&format!("{verb} {{ramdiskoptions}}")),
                "不应出现共享对象命令 {verb}: {text}"
            );
        }
        assert!(text.contains("winload.efi"));
        assert!(text.contains("bootsequence"));
        // UEFI 的 osloader 必须由 Windows Boot Manager {bootmgr} 的一次性 bootsequence 加载；
        // 不能写固件 {fwbootmgr}，也不能写持久 displayorder（否则失败后重启又回 PE）。
        assert!(text.contains("bcdedit /set {bootmgr} bootsequence {guid}"));
        assert!(!text.contains("{fwbootmgr}"));
        assert!(!text.contains("displayorder {guid}"));
    }

    #[test]
    fn ramdisk_candidates_only_use_private_device_object() {
        // 不再提供众所周知的 {ramdiskoptions} 或「删掉重建」方案：只有自建 GUID 的 /device。
        assert!(matches!(RdKind::candidates(), [RdKind::FreshDevice]));
        assert!(!RdKind::FreshDevice.name().contains("ramdiskoptions"));
    }

    #[test]
    fn uninstall_only_owns_self_created_ramdisk_guid() {
        // 自建 GUID 才归本工具删除；共享 {ramdiskoptions}（大小写不敏感）与空/异常标识一律不删。
        assert!(owns_ramdisk("{01234567-89ab-cdef-0123-456789abcdef}"));
        assert!(owns_ramdisk("{ABCDEF01-2345-6789-ABCD-EF0123456789}"));
        assert!(!owns_ramdisk("{ramdiskoptions}"));
        assert!(!owns_ramdisk("{RAMDISKOPTIONS}"));
        assert!(!owns_ramdisk("{RamDiskOptions}"));
        assert!(!owns_ramdisk(""));
        assert!(!owns_ramdisk("01234567-89ab-cdef-0123-456789abcdef"));
        assert!(!owns_ramdisk("{01234567-89ab-cdef-0123-456789abcde}"));
        assert!(!owns_ramdisk("{01234567-89ab-cdef-0123-456789abcdez}"));
        assert!(!owns_ramdisk("{01234567-89ab-cdef-0123-456789abcdef-0}"));
    }

    #[test]
    fn find_guid_requires_strict_grouped_hex_shape() {
        let valid = "{01234567-89ab-cdef-0123-456789abcdef}";
        assert_eq!(
            find_guid(&format!("    标识符 {valid} 已创建")),
            Some(valid.to_string())
        );
        // 旧实现只要求 5 段；段长错误的“带 4 个横线”的串也必须拒绝。
        let malformed = format!("{{a-b-c-d-{}}}", "e".repeat(28));
        assert_eq!(malformed.len(), 38);
        assert!(find_guid(&malformed).is_none(), "malformed GUID accepted");
        // 非法串后面紧跟的真 GUID 仍要找到。
        assert_eq!(
            find_guid(&format!("{malformed} {valid}")),
            Some(valid.to_string())
        );
        assert!(find_guid("{ramdiskoptions}").is_none());
        assert!(find_guid("").is_none());
        assert!(find_guid("{01234567-89ab-cdef-0123-456789abcde}").is_none());
        assert!(find_guid("{01234567-89ab-cdef-0123-456789abcdez}").is_none());
    }

    #[test]
    fn wim_member_paths_are_relative_and_contained() {
        assert_eq!(
            wim_member_rel("\\Windows\\System32\\winpeshl.ini").unwrap(),
            PathBuf::from("Windows")
                .join("System32")
                .join("winpeshl.ini")
        );
        assert_eq!(
            wim_member_rel("Windows/System32/startnet.cmd").unwrap(),
            PathBuf::from("Windows")
                .join("System32")
                .join("startnet.cmd")
        );
        for bad in [
            "",
            "\\",
            "..\\Windows\\win.ini",
            "Windows\\..\\..\\secret",
            "C:\\Windows\\win.ini",
            "\\\\server\\share\\x",
            "Windows\\file.txt:stream",
            "Windows\\bad\0name",
        ] {
            assert!(
                wim_member_rel(bad).is_err(),
                "unsafe path accepted: {bad:?}"
            );
        }
    }

    fn utf16_bom_bytes(text: &str, little: bool) -> Vec<u8> {
        let mut out = if little {
            vec![0xFF, 0xFE]
        } else {
            vec![0xFE, 0xFF]
        };
        for u in text.encode_utf16() {
            let b = if little {
                u.to_le_bytes()
            } else {
                u.to_be_bytes()
            };
            out.extend_from_slice(&b);
        }
        out
    }

    #[test]
    fn hook_utf16le_bom_roundtrip_keeps_original_and_bom() {
        let orig = "[LaunchApps]\r\n%SYSTEMDRIVE%\\windows\\system32\\winpeshl.exe\r\n";
        let raw = utf16_bom_bytes(orig, true);
        let (text, enc) = decode_hook_bytes(&raw).unwrap();
        assert_eq!(text, orig);
        assert_eq!(enc, HookEncoding::Utf16LeBom);

        let (merged, used) = merge_hook_bytes(HookKind::Winpeshl, Some(&raw), PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::Utf16LeBom);
        assert!(merged.starts_with(&[0xFF, 0xFE]));
        // 严格解回必须保留原内容和新增钩子，且与字符串 merge 的结果逐字一致。
        let (back, back_enc) = decode_hook_bytes(&merged).unwrap();
        assert_eq!(back_enc, HookEncoding::Utf16LeBom);
        assert_eq!(back, merge_winpeshl(Some(orig), PE_EXE));
        assert!(back.contains("winpeshl.exe"));
        assert!(back.contains("palingenesis.exe,/pe-task"));
    }

    #[test]
    fn hook_utf16be_bom_roundtrip_keeps_original_and_bom() {
        let orig = "REM 原始 UTF-16BE 注释\r\nCALL foo.cmd\r\n";
        let raw = utf16_bom_bytes(orig, false);
        let (text, enc) = decode_hook_bytes(&raw).unwrap();
        assert_eq!(text, orig);
        assert_eq!(enc, HookEncoding::Utf16BeBom);

        let (merged, used) = merge_hook_bytes(HookKind::Startnet, Some(&raw), PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::Utf16BeBom);
        assert!(merged.starts_with(&[0xFE, 0xFF]));
        let (back, back_enc) = decode_hook_bytes(&merged).unwrap();
        assert_eq!(back_enc, HookEncoding::Utf16BeBom);
        assert_eq!(back, merge_startnet(Some(orig), PE_EXE));
        assert!(back.contains("REM 原始 UTF-16BE 注释"));
        assert!(back.contains("/pe-task"));
    }

    #[test]
    fn hook_utf8_bom_roundtrip_keeps_original_and_bom() {
        let orig = "REM 原始注释：中文\r\nCALL foo.cmd\r\n";
        let mut raw = vec![0xEF, 0xBB, 0xBF];
        raw.extend_from_slice(orig.as_bytes());
        let (text, enc) = decode_hook_bytes(&raw).unwrap();
        assert_eq!(text, orig);
        assert_eq!(enc, HookEncoding::Utf8Bom);

        let (merged, used) = merge_hook_bytes(HookKind::Pecmd, Some(&raw), PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::Utf8Bom);
        assert!(merged.starts_with(&[0xEF, 0xBB, 0xBF]));
        let (back, back_enc) = decode_hook_bytes(&merged).unwrap();
        assert_eq!(back_enc, HookEncoding::Utf8Bom);
        assert_eq!(back, merge_pecmd(Some(orig), PE_EXE));
        assert!(back.contains("REM 原始注释：中文"));
        assert!(back.contains("/pe-task"));
    }

    #[test]
    fn hook_gbk_without_bom_roundtrip_keeps_chinese_and_encoding() {
        // 极少数未安装 CP936 的 Windows 无法验证 GBK；本机（中文 Windows）会执行完整断言。
        if decode_code_page_strict(&[0xD6, 0xD0, 0xCE, 0xC4], 936).is_none() {
            return;
        }
        // GBK（CP936）：「中文」= D6 D0 CE C4，无 BOM。用可构造字节，不依赖本机区域设置。
        let mut raw = b"[LaunchApps]\r\nREM ".to_vec();
        raw.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4]);
        raw.extend_from_slice(b"\r\n%SYSTEMDRIVE%\\windows\\system32\\winpeshl.exe\r\n");
        let (text, enc) = decode_hook_bytes(&raw).unwrap();
        assert!(text.contains("中文"), "decoded: {text}");
        assert_eq!(enc, HookEncoding::CodePage(936));

        let (merged, used) = merge_hook_bytes(HookKind::Winpeshl, Some(&raw), PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::CodePage(936));
        // 原 GBK 字节（含中文）必须原样保留，不能被转成 UTF-8 或替换成 '?'。
        assert!(merged.starts_with(&raw), "原 GBK 字节应原样保留在前面");
        assert!(!merged.starts_with(&[0xEF, 0xBB, 0xBF]));
        let back = decode_code_page_strict(&merged, 936).unwrap();
        assert!(back.contains("REM 中文"));
        assert!(back.contains("palingenesis.exe") && back.contains("/pe-task"));
        assert_eq!(back, merge_winpeshl(Some(&text), PE_EXE));
    }

    #[test]
    fn hook_utf8_and_new_file_default_to_utf8_without_bom() {
        let orig = "REM 原始 UTF-8 注释\r\nCALL foo.cmd\r\n";
        let (text, enc) = decode_hook_bytes(orig.as_bytes()).unwrap();
        assert_eq!((text.as_str(), enc), (orig, HookEncoding::Utf8));
        let (merged, used) =
            merge_hook_bytes(HookKind::Pecmd, Some(orig.as_bytes()), PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::Utf8);
        assert_eq!(merged, merge_pecmd(Some(orig), PE_EXE).into_bytes());
        assert!(!merged.starts_with(&[0xEF, 0xBB, 0xBF]));

        // 没有原钩子：新建 UTF-8（无 BOM）。
        let (fresh, used) = merge_hook_bytes(HookKind::Winpeshl, None, PE_EXE).unwrap();
        assert_eq!(used, HookEncoding::Utf8);
        assert_eq!(fresh, merge_winpeshl(None, PE_EXE).into_bytes());
        let (back, enc) = decode_hook_bytes(&fresh).unwrap();
        assert_eq!(enc, HookEncoding::Utf8);
        assert!(back.contains("[LaunchApps]"));
        assert!(back.contains("palingenesis.exe,/pe-task"));
    }

    #[test]
    fn hook_rejects_undecodable_bytes_without_guessing() {
        // GBK/CP936 中 0x81 是 lead byte，但 0x20 不是合法 trail；该代码页必须拒绝。
        // 注意：不要用 decode_hook_bytes 假设某个 Windows ACP 一定失败——英文 Windows 的
        // CP1252 会把 0x81 等未定义字节映射成 C1 控制字符，Windows API 仍会返回成功。
        assert!(decode_code_page_strict(&[0x81u8, 0x20, 0xFF], 936).is_none());
        // UTF-16 BOM 但字节数为奇数 → 无论 ACP 是什么都必须报错，绝不替换后写回。
        assert!(decode_hook_bytes(&[0xFF, 0xFE, 0x41]).is_err());
        assert!(merge_hook_bytes(HookKind::Winpeshl, Some(&[0xFF, 0xFE, 0x41]), PE_EXE).is_err());

        // 带 UTF-8 BOM 但 payload 非法
        assert!(decode_hook_bytes(&[0xEF, 0xBB, 0xBF, 0xC3, 0x28]).is_err());
        // UTF-16 BOM 但字节数为奇数 / 含孤立代理项
        assert!(decode_hook_bytes(&[0xFF, 0xFE, 0x41]).is_err());
        assert!(decode_hook_bytes(&[0xFE, 0xFF, 0x41]).is_err());
        assert!(decode_hook_bytes(&[0xFF, 0xFE, 0x00, 0xD8]).is_err());
        assert!(decode_hook_bytes(&[0xFE, 0xFF, 0xD8, 0x00]).is_err());
        // 无 BOM 的宽字符/二进制（含 NUL）不能当 UTF-8 追加写坏
        assert!(decode_hook_bytes(b"W\0i\0n\0").is_err());
    }

    fn synthetic_wim(
        boot_index: u32,
        imgs: &[(u32, Option<u32>, Option<&str>)],
    ) -> crate::wim::WimFile {
        let images: Vec<crate::wim::WimImage> = imgs
            .iter()
            .map(|&(index, arch, version)| crate::wim::WimImage {
                index,
                arch,
                version: version.map(|s| s.to_string()),
                ..Default::default()
            })
            .collect();
        crate::wim::WimFile {
            path: "synthetic.wim".into(),
            image_count: images.len() as u32,
            boot_index,
            images,
            ..Default::default()
        }
    }

    fn iso_entry(rel: &str, size: u64, meta: Result<crate::wim::WimFile, String>) -> IsoWimEntry {
        IsoWimEntry {
            path: PathBuf::from(rel),
            rel: rel.to_string(),
            size,
            meta,
        }
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("pal-peboot-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn wim_meta_accepts_bootable_x64() {
        let w = synthetic_wim(
            2,
            &[
                (1, Some(0), Some("6.1.7601")),
                (2, Some(9), Some("10.0.26200.7171")),
            ],
        );
        let info = validate_wim_meta(&w).unwrap();
        assert_eq!(info.images, 2);
        assert_eq!(info.boot_index, 2);
        assert_eq!(info.version, "10.0.26200.7171");
    }

    #[test]
    fn wim_meta_rejects_non_bootable_x86_and_bad_arch() {
        // Boot Index 为 0
        let w = synthetic_wim(0, &[(1, Some(9), None)]);
        assert_eq!(validate_wim_meta(&w), Err(PeReject::NotBootable));
        // 引导镜像是 x86
        let w = synthetic_wim(1, &[(1, Some(0), None)]);
        assert_eq!(validate_wim_meta(&w), Err(PeReject::NotX64(Some(0))));
        // 读不到架构信息（无法确认 x64）
        let w = synthetic_wim(1, &[(1, None, None)]);
        assert_eq!(validate_wim_meta(&w), Err(PeReject::NotX64(None)));
        // 有 x64 镜像但 Boot Index 指向 x86 镜像 → 拒绝
        let w = synthetic_wim(1, &[(1, Some(0), None), (2, Some(9), None)]);
        assert_eq!(validate_wim_meta(&w), Err(PeReject::NotX64(Some(0))));
    }

    #[test]
    fn wim_meta_rejects_empty_and_missing_boot_image() {
        let empty = synthetic_wim(0, &[]);
        assert_eq!(validate_wim_meta(&empty), Err(PeReject::NoImages));
        let missing = synthetic_wim(3, &[(1, Some(9), None)]);
        assert_eq!(
            validate_wim_meta(&missing),
            Err(PeReject::BootImageMissing(3))
        );
    }

    #[test]
    fn pe_name_filter_skips_03pe_and_x86_but_keeps_x64() {
        assert!(is_other_arch_name("03PE.WIM"));
        assert!(is_other_arch_name("WinPE_x86.wim"));
        assert!(is_other_arch_name("pe-x86-32.iso"));
        assert!(!is_other_arch_name("BOOT\\11PEX64.WIM"));
        assert!(!is_other_arch_name("FirPE-V1.9.3.iso"));
        assert!(!is_other_arch_name("pe_x86_64.wim"));
        assert!(!is_other_arch_name("pe-x86-64.wim"));
    }

    #[test]
    fn iso_wim_score_uses_basename_only() {
        // 评分只按 basename：带 x64 提示名的文件得 +20，10.x 版本再 +5；
        // 不含提示名的候选只有版本 +5。
        assert_eq!(iso_wim_name_score("11PEX64.WIM", "10.0.26200.1"), 25);
        assert_eq!(iso_wim_name_score("winpe.wim", "10.0.1"), 25);
        assert_eq!(iso_wim_name_score("misc.wim", "10.0.26200.1"), 5);
        assert_eq!(iso_wim_name_score("misc.wim", "6.1.7601"), 0);
        // x86_64 是 x64 的命名，不再被旧规则里的 x86 子串扣 50 分。
        assert_eq!(iso_wim_name_score("pe_x86_64.wim", "10.0.1"), 5);
    }

    #[test]
    fn select_iso_wim_ignores_parent_directory_named_x86() {
        // 旧实现用完整 rel 评分：父目录 x86 让 11PEX64 扣 50 分（20+5-50=-25），
        // 会输给没有命名加分、体积更大的 misc.wim（+5）。现在只看 basename，
        // 11PEX64 得 25 分，应压过 +5 分的候选（与体积无关）。
        let entries = vec![
            iso_entry(
                "x86\\BOOT\\11PEX64.WIM",
                1_000,
                Ok(synthetic_wim(1, &[(1, Some(9), Some("10.0.26200.1"))])),
            ),
            iso_entry(
                "BOOT\\misc.wim",
                9_000_000_000,
                Ok(synthetic_wim(1, &[(1, Some(9), Some("10.0.26200.1"))])),
            ),
        ];
        let (idx, info) = select_iso_wim(&entries).unwrap();
        assert_eq!(entries[idx].rel, "x86\\BOOT\\11PEX64.WIM");
        assert_eq!(info.boot_index, 1);
    }

    #[test]
    fn select_iso_wim_prefers_bootable_x64() {
        let entries = vec![
            iso_entry(
                "BOOT\\03PE.WIM",
                85_000_000,
                Ok(synthetic_wim(1, &[(1, Some(0), Some("6.1.7601"))])),
            ),
            iso_entry(
                "BOOT\\11PEX64.WIM",
                789_000_000,
                Ok(synthetic_wim(1, &[(1, Some(9), Some("10.0.26200.7171"))])),
            ),
            // 没有 Boot Index 的 x64 WIM：不可引导，排除
            iso_entry(
                "BOOT\\NOBOOT.WIM",
                900_000_000,
                Ok(synthetic_wim(0, &[(1, Some(9), Some("10.0.26200.1"))])),
            ),
            // 文件名标 x86 即使元数据像 x64 也按规则跳过
            iso_entry(
                "BOOT\\x86_winpe.wim",
                950_000_000,
                Ok(synthetic_wim(1, &[(1, Some(9), Some("10.0.26200.2"))])),
            ),
            // 损坏 WIM
            iso_entry("BOOT\\broken.wim", 1_000, Err("无效的 WIM".into())),
        ];
        let (idx, info) = select_iso_wim(&entries).unwrap();
        assert_eq!(entries[idx].rel, "BOOT\\11PEX64.WIM");
        assert_eq!(info.boot_index, 1);
        assert_eq!(info.version, "10.0.26200.7171");
    }

    #[test]
    fn select_iso_wim_reports_when_none_usable() {
        let entries = vec![
            iso_entry(
                "BOOT\\03PE.WIM",
                1_000,
                Ok(synthetic_wim(1, &[(1, Some(0), None)])),
            ),
            iso_entry("BOOT\\broken.wim", 1_000, Err("损坏".into())),
        ];
        let err = select_iso_wim(&entries).unwrap_err();
        assert!(err.contains("可引导的 x64 PE"), "{err}");
        assert!(err.contains("03PE.WIM"), "{err}");
        assert!(err.contains("broken.wim"), "{err}");
    }

    #[test]
    fn scan_skips_aria2_corrupt_03pe_x86_and_filters_ext() {
        let dir = tmp_dir("scan");
        std::fs::write(dir.join("broken.wim"), b"not a wim").unwrap();
        std::fs::write(dir.join("half.wim"), b"partial").unwrap();
        std::fs::write(dir.join("half.wim.aria2"), b"").unwrap();
        std::fs::write(dir.join("03PE.wim"), b"x").unwrap();
        std::fs::write(dir.join("x86.iso"), b"x").unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("old.iso"), b"not an iso").unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignored").unwrap();

        let scan = scan_pe_dir(&dir);
        assert!(scan.candidates.is_empty());
        assert!(!scan.has_usable());
        assert_eq!(scan.rejected.len(), 5, "{:?}", scan.rejected);
        let find = |name: &str| {
            scan.rejected
                .iter()
                .find(|(p, _)| {
                    p.file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| s.eq_ignore_ascii_case(name))
                        .unwrap_or(false)
                })
                .map(|(_, r)| r.clone())
                .unwrap_or_else(|| panic!("missing rejected entry {name}"))
        };
        assert!(matches!(find("broken.wim"), PeReject::WimOpenFailed(_)));
        assert_eq!(find("half.wim"), PeReject::IncompleteDownload);
        assert_eq!(find("03PE.wim"), PeReject::UnsupportedName);
        assert_eq!(find("x86.iso"), PeReject::UnsupportedName);
        assert!(matches!(find("old.iso"), PeReject::IsoMountFailed(_)));
        assert!(!scan
            .rejected
            .iter()
            .any(|(p, _)| p.extension().and_then(|s| s.to_str()) == Some("txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_real_wim_opens_and_reads_boot_index() {
        // 不依赖外网/大文件：用随包 wimlib-imagex 造一个 1 KB 的测试 WIM。
        // 工具不可用时跳过，保证测试环境降级安全。
        if !crate::wim::available() {
            return;
        }
        let Some(exe) = crate::backup::wimlib_exe() else {
            return;
        };
        let dir = tmp_dir("realwim");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("hello.txt"), b"hi").unwrap();
        let wim = dir.join("boot.wim");
        let status = Command::new(&exe)
            .args([
                "capture",
                &src.to_string_lossy(),
                &wim.to_string_lossy(),
                "test",
                "--compress=LZX",
                "--boot",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let ok = status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        // 能打开并读出 Boot Index = 1（capture 不带 WINDOWS/ARCH，因此校验会按
        // NotX64(None) 拒绝；若 wimlib 以后写入 x64 元数据则直接通过，两种情况都合法）。
        let p = probe(&wim.to_string_lossy()).unwrap();
        assert_eq!(p.images, 1);
        assert_eq!(p.boot_index, 1);
        let r = validate_wim(&wim);
        assert!(
            matches!(r, Err(PeReject::NotX64(_)) | Ok(_)),
            "unexpected: {r:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diagnostic_task_is_complete_and_accepted_by_read_task() {
        let dir = tmp_dir("diagtask");
        let json = diagnostic_task("0x1234abcd", "E:\\");
        let t: crate::deploy::Task = serde_json::from_str(&json).unwrap();
        assert_eq!(t.mode, "diagnostic");
        assert_eq!(t.disk_sig, 0x1234abcd);
        assert_eq!(t.storage_vol, "E:\\");
        assert!(!t.format_partition && !t.add_boot && !t.reboot_after);
        assert!(t.image_rel.is_empty());
        // read_task 的必填字段全部存在：旧 JSON 只有 disk_signature/storage，会被拒绝。
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        for key in [
            "mode",
            "created",
            "target_disk",
            "target_part",
            "target_offset",
            "target_size",
            "target_vol",
            "disk_sig",
            "uefi",
            "image_rel",
            "image_kind",
            "image_index",
            "format_partition",
            "add_boot",
            "reboot_after",
            "storage_vol",
            "install",
        ] {
            assert!(
                v.get(key).is_some(),
                "diagnostic task 缺少必填字段 {key}: {json}"
            );
        }
        // 真正走 read_task 从临时文件读一遍（不写任何真实任务路径）。
        let path = dir.join("task.json");
        std::fs::write(&path, &json).unwrap();
        let read = crate::deploy::read_task(path.to_str().unwrap()).unwrap();
        assert_eq!(read.mode, "diagnostic");
        assert_eq!(read.disk_sig, 0x1234abcd);
        // stage_a 传入的占位值 "pending" 也能生成合法任务（disk_sig 记 0）。
        let placeholder = diagnostic_task("pending", "C:\\Temp\\work");
        let p: crate::deploy::Task = serde_json::from_str(&placeholder).unwrap();
        assert_eq!(p.disk_sig, 0);
        assert_eq!(p.mode, "diagnostic");
        assert_eq!(p.storage_vol, "C:\\Temp\\work");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_a_cleanup_removes_only_owned_outputs_and_keeps_logs() {
        let work = tmp_dir("cleanup");
        for d in STAGE_A_OWNED_DIRS {
            std::fs::create_dir_all(work.join(d)).unwrap();
        }
        std::fs::write(work.join("boot").join("pe.wim"), b"old-wim").unwrap();
        std::fs::write(work.join("boot").join("boot.sdi"), b"old-sdi").unwrap();
        std::fs::write(work.join("hive").join("SYSTEM"), b"old-hive").unwrap();
        std::fs::write(work.join("hook").join("merged-winpeshl.ini"), b"old-hook").unwrap();
        std::fs::create_dir_all(work.join("check").join("Palingenesis")).unwrap();
        std::fs::write(
            work.join("check")
                .join("Palingenesis")
                .join("palingenesis.exe"),
            b"old-check-exe",
        )
        .unwrap();
        for f in STAGE_A_OWNED_FILES {
            std::fs::write(work.join(f), b"old").unwrap();
        }
        // 旧产物可能带只读属性（从只读源复制来）：清理应清只读位后仍能删除。
        for f in [
            work.join("boot").join("pe.wim"),
            work.join("palingenesis.exe"),
        ] {
            let mut perm = std::fs::metadata(&f).unwrap().permissions();
            perm.set_readonly(true);
            std::fs::set_permissions(&f, perm).unwrap();
        }
        // 非 stage_a 自有内容：日志、报告、BCD 备份、未知文件都必须保留。
        std::fs::create_dir_all(work.join("logs")).unwrap();
        std::fs::write(work.join("logs").join("prepare.log"), b"keep-log").unwrap();
        std::fs::write(work.join("report.txt"), b"keep-report").unwrap();
        std::fs::write(work.join("bcd-before.bcd"), b"keep-bcd").unwrap();
        std::fs::write(work.join("keep.txt"), b"keep").unwrap();

        clean_stage_a_owned(&work).unwrap();

        for d in STAGE_A_OWNED_DIRS {
            assert!(!work.join(d).exists(), "旧自有目录 {d} 应已清理");
        }
        for f in STAGE_A_OWNED_FILES {
            assert!(!work.join(f).exists(), "旧自有文件 {f} 应已清理");
        }
        assert_eq!(
            std::fs::read(work.join("logs").join("prepare.log")).unwrap(),
            b"keep-log"
        );
        assert_eq!(
            std::fs::read(work.join("report.txt")).unwrap(),
            b"keep-report"
        );
        assert_eq!(
            std::fs::read(work.join("bcd-before.bcd")).unwrap(),
            b"keep-bcd"
        );
        assert_eq!(std::fs::read(work.join("keep.txt")).unwrap(), b"keep");
        assert!(work.is_dir());

        // 幂等：没有自有产物时再清一次也成功；同名但类型变了（boot 成普通文件）也能清掉。
        std::fs::write(work.join("boot"), b"not-a-dir").unwrap();
        clean_stage_a_owned(&work).unwrap();
        assert!(!work.join("boot").exists());
        assert!(work.join("logs").join("prepare.log").is_file());
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn stage_a_clears_stale_outputs_before_processing() {
        let work = tmp_dir("stagea-clean");
        std::fs::create_dir_all(work.join("boot")).unwrap();
        std::fs::create_dir_all(work.join("hook")).unwrap();
        std::fs::create_dir_all(work.join("logs")).unwrap();
        std::fs::write(work.join("boot").join("pe.wim"), b"stale-wim").unwrap();
        std::fs::write(work.join("hook").join("winpeshl.ini"), b"stale-hook").unwrap();
        std::fs::write(work.join("palingenesis.exe"), b"stale-exe").unwrap();
        std::fs::write(work.join("logs").join("prepare.log"), b"keep").unwrap();
        let missing = work.join("does-not-exist.wim");
        let steps = stage_a(
            &missing.to_string_lossy(),
            &work.to_string_lossy(),
            "also-missing.exe",
        );
        // 源不存在：在“读取 PE 镜像”失败返回；但开始前应已完成旧产物清理。
        assert!(steps.iter().any(|s| !s.ok));
        assert!(
            !work.join("boot").join("pe.wim").exists(),
            "旧 pe.wim 应被清理"
        );
        assert!(!work.join("hook").exists(), "旧 hook 目录应被清理");
        assert!(!work.join("palingenesis.exe").exists(), "旧 exe 应被清理");
        assert!(
            work.join("logs").join("prepare.log").is_file(),
            "日志必须保留"
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn stage_a_refuses_to_delete_source_inside_owned_work_path() {
        let work = tmp_dir("stagea-srcguard");
        std::fs::create_dir_all(work.join("boot")).unwrap();
        let src = work.join("boot").join("source.wim");
        std::fs::write(&src, b"source").unwrap();
        let owned = stage_a_source_in_owned(&work, &src.to_string_lossy());
        assert!(owned.is_some());
        let steps = stage_a(
            &src.to_string_lossy(),
            &work.to_string_lossy(),
            "missing.exe",
        );
        assert_eq!(steps.len(), 1);
        assert!(!steps[0].ok);
        assert!(steps[0].detail.contains("拒绝清理"), "{}", steps[0].detail);
        assert_eq!(
            std::fs::read(&src).unwrap(),
            b"source",
            "输入源不能被清理删掉"
        );
        // 正常的外部源不受影响。
        let outside = tmp_dir("stagea-srcguard-out");
        let ext = outside.join("source.wim");
        std::fs::write(&ext, b"source").unwrap();
        assert!(stage_a_source_in_owned(&work, &ext.to_string_lossy()).is_none());
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn bcd_probe_temp_osloader_is_deleted_even_when_output_lacks_guid() {
        use std::cell::RefCell;
        let guid = "{01234567-89ab-cdef-0123-456789abcdef}".to_string();
        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let mut run_bcd = |args: &[&str]| -> Result<String, String> {
            calls
                .borrow_mut()
                .push(args.iter().map(|s| s.to_string()).collect());
            match args.first().copied() {
                // 创建成功但输出不含 GUID：旧实现 find_guid=None 会直接 return，泄漏临时项。
                Some("/create") => Ok("已成功创建项。".to_string()),
                Some("/set") => Err("模拟写入失败".to_string()),
                Some("/enum") => Ok("没有匹配的对象存储为空。".to_string()),
                Some("/delete") => Ok("已删除".to_string()),
                _ => Ok(String::new()),
            }
        };
        let mut new_id = || Ok(guid.clone());
        let steps = probe_temp_osloader(&mut run_bcd, &mut new_id);
        let calls = calls.into_inner();
        let create = calls
            .iter()
            .find(|c| c.first().map(String::as_str) == Some("/create"))
            .unwrap();
        assert!(
            create.contains(&guid),
            "create 必须把预生成 GUID 交给 bcdedit: {create:?}"
        );
        assert!(create.contains(&"osloader".to_string()));
        let last = calls.last().unwrap();
        assert_eq!(last.first().map(String::as_str), Some("/delete"));
        assert!(last.contains(&guid), "delete 必须指向预生成 GUID: {last:?}");
        let del = steps
            .iter()
            .find(|s| s.name == "删除临时启动项")
            .expect("必须有可见的删除步骤");
        assert!(del.ok, "{}", del.detail);
        assert!(steps.iter().any(|s| s.name == "创建临时启动项" && s.ok));
        assert!(steps.iter().any(|s| s.name == "写入启动项属性" && !s.ok));
        assert!(steps.iter().any(|s| s.name == "读回启动项" && !s.ok));
        assert_eq!(
            steps.last().map(|s| s.name),
            Some("删除临时启动项"),
            "删除步骤应在所有检查之后且始终存在"
        );
    }

    #[test]
    fn bcd_probe_temp_osloader_delete_failure_is_visible() {
        use std::cell::RefCell;
        let guid = "{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}".to_string();
        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let mut run_bcd = |args: &[&str]| -> Result<String, String> {
            calls
                .borrow_mut()
                .push(args.iter().map(|s| s.to_string()).collect());
            match args.first().copied() {
                Some("/create") => Ok(String::new()),
                Some("/delete") => Err("拒绝访问".to_string()),
                Some("/enum") => Ok(format!("标识符 {guid}")),
                _ => Ok(String::new()),
            }
        };
        let mut new_id = || Ok(guid.clone());
        let steps = probe_temp_osloader(&mut run_bcd, &mut new_id);
        let del = steps
            .iter()
            .find(|s| s.name == "删除临时启动项")
            .expect("删除失败也要有可见步骤");
        assert!(!del.ok);
        assert!(del.detail.contains("拒绝访问"), "{}", del.detail);
        assert!(
            del.detail.contains(&guid),
            "应给出手动清理命令与 GUID: {}",
            del.detail
        );
        assert!(
            del.detail.contains(&format!("bcdedit /delete {guid} /f")),
            "{}",
            del.detail
        );
        let last = calls.into_inner().pop().unwrap();
        assert_eq!(last.first().map(String::as_str), Some("/delete"));
    }

    #[test]
    fn bcd_enum_parser_finds_legacy_palingenesis_entries() {
        let text = r#"Windows 启动加载器
-------------------
标识符                  {98d37be2-f849-11f1-b3ab-000c2905a72f}
device                  ramdisk=[D:]\Palingenesis\boot\pe.wim,{0e32c988-2c2b-4edc-a702-fbbce71c4a44}
osdevice                ramdisk=[D:]\Palingenesis\boot\pe.wim,{0e32c988-2c2b-4edc-a702-fbbce71c4a44}
path                    \Windows\System32\boot\winload.efi
description             Palingenesis PE

Windows 启动加载器
-------------------
标识符                  {current}
device                  partition=C:
path                    \Windows\system32\winload.efi
description             Windows 10

Windows 启动管理器
-------------------
标识符                  {fwbootmgr}
displayorder            {bootmgr}
                        {98d37be2-f849-11f1-b3ab-000c2905a72f}
bootsequence            {98d37be2-f849-11f1-b3ab-000c2905a72f}

设备选项
--------------
标识符                  {0e32c988-2c2b-4edc-a702-fbbce71c4a44}
description             Palingenesis PE ramdisk
ramdisksdidevice        partition=D:
ramdisksdipath          \Palingenesis\boot\boot.sdi
"#;
        let blocks = parse_bcd_entries(text);
        let loader = blocks
            .iter()
            .find(|b| b.id == "{98d37be2-f849-11f1-b3ab-000c2905a72f}")
            .unwrap();
        assert!(loader.is_palingenesis_loader());
        let rd = blocks
            .iter()
            .find(|b| b.id == "{0e32c988-2c2b-4edc-a702-fbbce71c4a44}")
            .unwrap();
        assert!(rd.is_palingenesis_ramdisk());
        let fw = blocks.iter().find(|b| b.id == "{fwbootmgr}").unwrap();
        assert!(fw.field("displayorder").unwrap().contains("{bootmgr}"));
        assert!(bcd_has_list_value(
            &blocks,
            "{fwbootmgr}",
            "displayorder",
            "{98d37be2-f849-11f1-b3ab-000c2905a72f}"
        ));
        assert!(bcd_has_list_value(
            &blocks,
            "{fwbootmgr}",
            "bootsequence",
            "{98d37be2-f849-11f1-b3ab-000c2905a72f}"
        ));
        let current = blocks.iter().find(|b| b.id == "{current}").unwrap();
        assert!(
            !current.is_palingenesis_loader(),
            "普通 Windows 启动项不能被当成旧 PE 清理"
        );
    }

    #[test]
    fn bcd_probe_temp_osloader_create_failure_does_not_call_delete() {
        use std::cell::RefCell;
        let calls: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
        let mut run_bcd = |args: &[&str]| -> Result<String, String> {
            calls
                .borrow_mut()
                .push(args.iter().map(|s| s.to_string()).collect());
            Err("拒绝访问".to_string())
        };
        let mut new_id = || Ok("{bbbbbbbb-cccc-dddd-eeee-ffffffffffff}".to_string());
        let steps = probe_temp_osloader(&mut run_bcd, &mut new_id);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].name, "创建临时启动项");
        assert!(!steps[0].ok);
        let calls = calls.into_inner();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].first().map(String::as_str) == Some("/create"));
    }
}
