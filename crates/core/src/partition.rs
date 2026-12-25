//! 磁盘分区管理核心逻辑：参数校验、diskpart 脚本生成、执行与输出解析。
//!
//! 设计约束：
//! - 脚本生成全部是纯函数（CRLF 行尾），便于单测锁定内容。
//! - 所有 diskpart 输入先过校验，卷标中不允许出现双引号 / 控制字符，避免脚本注入。
//! - 临时脚本使用 UTF-16 LE + BOM（FF FE），保证中文卷标在中文 / 英文 Windows 上都不乱码。
//! - 不调用 WMI / COM；仅调用系统自带 `System32\diskpart.exe`。

use crate::hw::{DiskInfo, PartStyle};
use std::time::Instant;

// ---------------------------------------------------------------- 基础枚举

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    Ntfs,
    Exfat,
    Fat32,
}

impl FsKind {
    pub fn diskpart(self) -> &'static str {
        match self {
            FsKind::Ntfs => "ntfs",
            FsKind::Exfat => "exfat",
            FsKind::Fat32 => "fat32",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FsKind::Ntfs => "NTFS",
            FsKind::Exfat => "exFAT",
            FsKind::Fat32 => "FAT32",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitStyle {
    Gpt,
    Mbr,
}

impl InitStyle {
    fn diskpart(self) -> &'static str {
        match self {
            InitStyle::Gpt => "gpt",
            InitStyle::Mbr => "mbr",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetterMode {
    Auto,
    None,
    Fixed(char),
}

// ---------------------------------------------------------------- 参数结构

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateParams {
    pub disk: u32,
    pub offset: u64,
    pub size_mb: u64,
    pub max_mb: u64,
    pub letter: LetterMode,
    pub fs: FsKind,
    pub unit_bytes: u64,
    pub label: String,
    pub quick: bool,
    pub compress: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub letter: Option<char>,
    pub label: String,
    pub fs: FsKind,
    pub unit_bytes: u64,
    pub quick: bool,
    pub compress: bool,
    pub volume_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub letter: Option<char>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitParams {
    pub disk: u32,
    pub style: InitStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtendParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub size_mb: u64,
    pub max_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShrinkParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub size_mb: u64,
    pub max_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetterParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub current: Option<char>,
    pub new_letter: char,
    pub add: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnletterParams {
    pub disk: u32,
    pub part: u32,
    pub offset: u64,
    pub size: u64,
    pub letter: char,
}

// ---------------------------------------------------------------- 校验

const ALLOWED_UNITS: [u64; 8] = [512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];
const FAT32_MAX_MB: u64 = 32768;
const FAT32_MAX_BYTES: u64 = 32 * 1024 * 1024 * 1024; // 32 GiB
const UNIT_ERROR: &str =
    "分配单元大小只能为 512、1024、2048、4096、8192、16384、32768 或 65536 字节";

fn validate_unit(unit_bytes: u64) -> Result<(), String> {
    if ALLOWED_UNITS.contains(&unit_bytes) {
        Ok(())
    } else {
        Err(UNIT_ERROR.to_string())
    }
}

/// 校验卷标；返回去掉首尾空白后的卷标。空卷标合法。
pub fn validate_label(label: &str) -> Result<String, String> {
    let t = label.trim();
    if t.chars().any(|c| c.is_control() || c == '"') {
        return Err("卷标不能包含控制字符或双引号".to_string());
    }
    if t.chars().count() > 32 {
        return Err("卷标不能超过 32 个字符".to_string());
    }
    Ok(t.to_string())
}

pub fn validate_create(p: &CreateParams) -> Result<(), String> {
    if p.max_mb == 0 {
        return Err("该区域没有可用空间".to_string());
    }
    if p.size_mb == 0 || p.size_mb > p.max_mb {
        return Err(format!("请输入 1 ~ {} MB 之间的整数", p.max_mb));
    }
    if p.fs == FsKind::Fat32 && p.size_mb > FAT32_MAX_MB {
        return Err("FAT32 最大支持 32 GB（32768 MB）".to_string());
    }
    validate_unit(p.unit_bytes)?;
    validate_label(&p.label)?;
    // compress 仅对 NTFS 有意义；其它文件系统忽略（脚本中也不写入）。
    Ok(())
}

pub fn validate_format(p: &FormatParams) -> Result<(), String> {
    if p.fs == FsKind::Fat32 && p.volume_bytes > FAT32_MAX_BYTES {
        return Err("FAT32 最大支持 32 GB（32768 MB）".to_string());
    }
    validate_unit(p.unit_bytes)?;
    validate_label(&p.label)?;
    Ok(())
}

pub fn validate_extend(p: &ExtendParams) -> Result<(), String> {
    if p.max_mb == 0 {
        return Err(format!("不能超过相邻未分配空间 {} MB", p.max_mb));
    }
    if p.size_mb == 0 {
        return Err(format!("请输入 1 ~ {} MB 之间的整数", p.max_mb));
    }
    if p.size_mb > p.max_mb {
        return Err(format!("不能超过相邻未分配空间 {} MB", p.max_mb));
    }
    Ok(())
}

pub fn validate_shrink(p: &ShrinkParams) -> Result<(), String> {
    if p.max_mb == 0 {
        return Err(format!("不能超过可用压缩空间 {} MB", p.max_mb));
    }
    if p.size_mb == 0 {
        return Err(format!("请输入 1 ~ {} MB 之间的整数", p.max_mb));
    }
    if p.size_mb > p.max_mb {
        return Err(format!("不能超过可用压缩空间 {} MB", p.max_mb));
    }
    Ok(())
}

// ---------------------------------------------------------------- 脚本生成

fn format_line(fs: FsKind, quick: bool, label: &str) -> String {
    let mut s = format!("format fs={}", fs.diskpart());
    if quick {
        s.push_str(" quick");
    }
    if !label.is_empty() {
        s.push_str(&format!(" label=\"{label}\""));
    }
    s
}

pub fn script_create(p: &CreateParams) -> Result<String, String> {
    validate_create(p)?;
    let label = validate_label(&p.label)?;
    let mut out = String::new();
    out.push_str(&format!("select disk {}\r\n", p.disk));
    out.push_str(&format!("create partition primary size={}\r\n", p.size_mb));
    out.push_str(&format_line(p.fs, p.quick, &label));
    out.push_str("\r\n");
    match p.letter {
        LetterMode::Fixed(c) => {
            out.push_str(&format!("assign letter={}\r\n", c.to_ascii_uppercase()));
        }
        LetterMode::Auto => out.push_str("assign\r\n"),
        LetterMode::None => {}
    }
    Ok(out)
}

pub fn script_format(p: &FormatParams) -> Result<String, String> {
    validate_format(p)?;
    let label = validate_label(&p.label)?;
    let mut out = String::new();
    out.push_str(&format!("select disk {}\r\n", p.disk));
    out.push_str(&format!("select partition {}\r\n", p.part));
    out.push_str(&format_line(p.fs, p.quick, &label));
    out.push_str("\r\n");
    Ok(out)
}

pub fn script_delete(p: &DeleteParams) -> Result<String, String> {
    Ok(format!(
        "select disk {}\r\nselect partition {}\r\ndelete partition override\r\n",
        p.disk, p.part
    ))
}

pub fn script_init(p: &InitParams) -> Result<String, String> {
    Ok(format!(
        "select disk {}\r\nclean\r\nconvert {}\r\n",
        p.disk,
        p.style.diskpart()
    ))
}

pub fn script_extend(p: &ExtendParams) -> Result<String, String> {
    validate_extend(p)?;
    Ok(format!(
        "select disk {}\r\nselect partition {}\r\nextend size={}\r\n",
        p.disk, p.part, p.size_mb
    ))
}

pub fn script_shrink(p: &ShrinkParams) -> Result<String, String> {
    validate_shrink(p)?;
    Ok(format!(
        "select disk {}\r\nselect partition {}\r\nshrink desired={}\r\n",
        p.disk, p.part, p.size_mb
    ))
}

pub fn script_letter(p: &LetterParams) -> Result<String, String> {
    if !p.new_letter.is_ascii_alphabetic() {
        return Err("盘符无效".to_string());
    }
    Ok(format!(
        "select disk {}\r\nselect partition {}\r\nassign letter={}\r\n",
        p.disk,
        p.part,
        p.new_letter.to_ascii_uppercase()
    ))
}

pub fn script_unletter(p: &UnletterParams) -> Result<String, String> {
    if !p.letter.is_ascii_alphabetic() {
        return Err("盘符无效".to_string());
    }
    Ok(format!(
        "select disk {}\r\nselect partition {}\r\nremove letter={}\r\n",
        p.disk,
        p.part,
        p.letter.to_ascii_uppercase()
    ))
}

// ---------------------------------------------------------------- 输出解析

/// 解析 `shrink querymax` 输出里的最大可压缩 MB 数（兼容中英文输出）。
pub fn parse_shrink_max(text: &str) -> Option<u64> {
    const STRONG: &[&str] = &["可用压缩大小", "available shrink space"];
    const WEAK_CN: &[&str] = &["可压缩", "可回收"];
    const WEAK_EN: &[&str] = &["shrink space", "reclaimable"];

    fn digits_after(line: &str, marker_end: usize) -> Option<u64> {
        let suffix = line.get(marker_end..)?;
        let chars: Vec<char> = suffix.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i].is_ascii_digit() {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == ',') {
                    i += 1;
                }
                let tok: String = chars[start..i].iter().filter(|c| **c != ',').collect();
                if let Ok(v) = tok.parse::<u64>() {
                    return Some(v);
                }
            } else {
                i += 1;
            }
        }
        None
    }

    fn scan_group(lines: &[&str], markers: &[&str]) -> Option<u64> {
        for line in lines {
            let low = line.to_lowercase();
            for m in markers {
                if let Some(pos) = low.find(m) {
                    let end = pos + m.len();
                    if let Some(v) = digits_after(line, end) {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    let lines: Vec<&str> = text.lines().collect();
    scan_group(&lines, STRONG)
        .or_else(|| scan_group(&lines, WEAK_CN))
        .or_else(|| scan_group(&lines, WEAK_EN))
}

fn is_boilerplate_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_lowercase();
    low.starts_with("microsoft diskpart")
        || low.starts_with("版权")
        || low.starts_with("copyright")
        || low.starts_with("在计算机上")
        || low.starts_with("on computer")
        || low.starts_with("diskpart>")
        || low.starts_with("磁盘分区>")
        || low.contains("leaving diskpart")
        || low.contains("退出 diskpart")
        || low.starts_with("请键入 help")
        || low.starts_with("please type help")
        || t.chars().all(|c| matches!(c, '-' | '=' | '_' | ' '))
}

fn looks_like_error(line: &str) -> bool {
    let low = line.to_lowercase();
    [
        "错误", "error", "失败", "failed", "denied", "拒绝", "not exist", "不存在",
    ]
    .iter()
    .any(|k| low.contains(k))
}

fn strip_error_prefix(line: &str) -> String {
    const PREFIXES: &[&str] = &[
        "diskpart 遇到错误:",
        "diskpart 遇到错误：",
        "diskpart遇到错误:",
        "diskpart遇到错误：",
        "diskpart 遇到一个错误:",
        "diskpart 遇到一个错误：",
        "diskpart has encountered an error:",
        "diskpart has encountered an error：",
        "diskpart encountered an error:",
    ];
    let t = line.trim();
    let low = t.to_lowercase();
    for p in PREFIXES {
        if low.starts_with(p) {
            if let Some(rest) = t.get(p.len()..) {
                let rest = rest.trim();
                if !rest.is_empty() {
                    return rest.to_string();
                }
            }
            return t.to_string();
        }
    }
    t.to_string()
}

/// 从 diskpart 输出里提取第一条有意义的错误行。
pub fn first_error_line(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !is_boilerplate_line(l))
        .collect();
    if let Some(l) = lines.iter().find(|l| looks_like_error(l)) {
        return strip_error_prefix(l);
    }
    if let Some(l) = lines.first() {
        return strip_error_prefix(l);
    }
    let whole = output.trim();
    if !whole.is_empty() {
        return whole.to_string();
    }
    "diskpart 未返回任何输出".to_string()
}

// ---------------------------------------------------------------- 执行

#[derive(Debug, Clone)]
pub struct ExecResult {
    pub ok: bool,
    pub code: i32,
    pub ms: u64,
    pub script: String,
    pub output: String,
    pub detail: String,
    pub log_path: String,
}

/// diskpart 常见 0 退出码但实际失败：逐条检查本地化/英文错误标记。
fn diskpart_error_marker(text: &str) -> Option<&'static str> {
    const MARKERS: &[&str] = &[
        "virtual disk service error",
        "diskpart has encountered an error",
        "diskpart failed",
        "diskpart 遇到错误",
        "diskpart遇到错误",
        "diskpart 遇到一个错误",
        "虚拟磁盘服务错误",
        "the disk specified does not exist",
        "指定的磁盘不存在",
        "the system cannot find the file specified",
        "系统找不到指定的文件",
        "access is denied",
        "拒绝访问",
        "failed to clean",
        "unable to clean",
        "无法清除",
        "清除失败",
        "错误:",
        "错误：",
        "error:",
        "error：",
    ];
    let low = text.to_lowercase();
    MARKERS.iter().copied().find(|m| low.contains(m))
}

fn diskpart_failed(code: i32, text: &str) -> bool {
    code != 0 || diskpart_error_marker(text).is_some() || text.trim().is_empty()
}

/// 脚本文件的字节内容：UTF-16 LE + BOM（FF FE）。
fn script_bytes_utf16le(script: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + script.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in script.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes
}

pub fn run_script(script: &str) -> ExecResult {
    let started = Instant::now();
    let script_owned = script.to_string();
    let log_path = crate::log::local_dir();
    crate::log::info("分区", &format!("开始执行 diskpart 脚本：\n{script}"));
    let path = std::env::temp_dir().join("palingenesis-pt.txt");
    if let Err(e) = std::fs::write(&path, script_bytes_utf16le(script)) {
        let msg = format!("写入 diskpart 临时脚本失败：{e}");
        crate::log::error("分区", &msg);
        return ExecResult {
            ok: false,
            code: -1,
            ms: started.elapsed().as_millis() as u64,
            script: script_owned,
            output: String::new(),
            detail: msg,
            log_path,
        };
    }
    let path_str = path.to_string_lossy().to_string();
    let mut c = std::process::Command::new(crate::system32("diskpart.exe"));
    crate::hide_console(&mut c);
    let out = match c.arg("/s").arg(&path).output() {
        Ok(o) => o,
        Err(e) => {
            let msg = format!("启动 diskpart 失败：{e}");
            crate::log::error("分区", &msg);
            return ExecResult {
                ok: false,
                code: -1,
                ms: started.elapsed().as_millis() as u64,
                script: script_owned,
                output: String::new(),
                detail: msg,
                log_path,
            };
        }
    };
    let text = format!(
        "{}{}",
        crate::decode_console(&out.stdout),
        crate::decode_console(&out.stderr)
    );
    let code = out.status.code().unwrap_or(-1);
    crate::log::cmd("diskpart.exe", &["/s", &path_str], code, &text);
    let failed = diskpart_failed(code, &text);
    let detail = if failed {
        first_error_line(&text)
    } else {
        String::new()
    };
    if failed {
        crate::log::error(
            "分区",
            &format!("diskpart 执行失败（退出码 {code}）：{detail}"),
        );
    } else {
        crate::log::info("分区", &format!("diskpart 执行成功（退出码 {code}）"));
    }
    ExecResult {
        ok: !failed,
        code,
        ms: started.elapsed().as_millis() as u64,
        script: script_owned,
        output: text,
        detail,
        log_path,
    }
}

/// 查询分区可压缩的最大空间（MB）。
pub fn query_shrink_max(disk: u32, part: u32) -> Result<u64, String> {
    let script = format!(
        "select disk {disk}\r\nselect partition {part}\r\nshrink querymax\r\n"
    );
    crate::log::info(
        "分区",
        &format!("查询可压缩空间：磁盘 {disk} 分区 {part}"),
    );
    let path = std::env::temp_dir().join("palingenesis-pt.txt");
    std::fs::write(&path, script_bytes_utf16le(&script))
        .map_err(|e| format!("写入 diskpart 临时脚本失败：{e}"))?;
    let path_str = path.to_string_lossy().to_string();
    let mut c = std::process::Command::new(crate::system32("diskpart.exe"));
    crate::hide_console(&mut c);
    let out = c
        .arg("/s")
        .arg(&path)
        .output()
        .map_err(|e| format!("启动 diskpart 失败：{e}"))?;
    let text = format!(
        "{}{}",
        crate::decode_console(&out.stdout),
        crate::decode_console(&out.stderr)
    );
    let code = out.status.code().unwrap_or(-1);
    crate::log::cmd("diskpart.exe", &["/s", &path_str], code, &text);
    if diskpart_failed(code, &text) {
        let detail = first_error_line(&text);
        crate::log::error("分区", &format!("查询可压缩空间失败：{detail}"));
        return Err(detail);
    }
    match parse_shrink_max(&text) {
        Some(v) => Ok(v),
        None => {
            let detail = first_error_line(&text);
            crate::log::error("分区", &format!("无法解析可压缩空间：{detail}"));
            Err(detail)
        }
    }
}

// ---------------------------------------------------------------- 盘符

/// 计算在 `used` 之外可用的盘符（D..=Z，排除现有逻辑盘与传入的已占用盘符），升序。
pub fn free_letters(used: &[char]) -> Vec<char> {
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 3u32..26 {
        let c = (b'A' + i as u8) as char;
        let logical_used = (mask & (1u32 << i)) != 0;
        let listed_used = used.iter().any(|x| x.to_ascii_uppercase() == c);
        if !logical_used && !listed_used {
            out.push(c);
        }
    }
    out
}

/// 磁盘枚举结果里所有分区已占用的盘符（大写、去重、升序）。
pub fn free_letters_in_use(disks: &[DiskInfo]) -> Vec<char> {
    let mut v: Vec<char> = disks
        .iter()
        .flat_map(|d| d.parts.iter())
        .filter_map(|p| p.letter.map(|c| c.to_ascii_uppercase()))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// 结合磁盘枚举与系统逻辑盘，返回可用盘符。
pub fn enum_free_letters(disks: &[DiskInfo]) -> Vec<char> {
    free_letters(&free_letters_in_use(disks))
}

// ---------------------------------------------------------------- 目标复验

const TARGET_CHANGED: &str = "目标磁盘或分区已发生变化，请刷新后重试";

/// 重新枚举后复验目标是否仍然成立；任何疑点一律 fail-closed。
pub fn verify_target(
    disks: &[DiskInfo],
    disk: u32,
    part: Option<u32>,
    offset: u64,
    size: u64,
) -> Result<(), String> {
    let err = || TARGET_CHANGED.to_string();
    let d = disks.iter().find(|d| d.index == disk).ok_or_else(err)?;
    if d.removable || d.layout_failed || d.dynamic {
        return Err(err());
    }
    match part {
        Some(n) if n != 0 => {
            let p = d.parts.iter().find(|p| p.number == n).ok_or_else(err)?;
            if p.offset != offset || p.size != size {
                return Err(err());
            }
            Ok(())
        }
        _ => {
            // 未分配区域 / 初始化 / 新建：size == 0 视为盘级操作（初始化），
            // 必须仍是未初始化（RAW / Unknown）且没有任何分区的空盘；
            // 枚举后已初始化或出现了分区都按目标已变化拒绝。
            if size == 0 {
                return if matches!(d.style, PartStyle::Raw | PartStyle::Unknown)
                    && d.parts.is_empty()
                {
                    Ok(())
                } else {
                    Err(err())
                };
            }
            if !matches!(d.style, PartStyle::Gpt | PartStyle::Mbr) {
                return Err(err());
            }
            let end = offset.checked_add(size).ok_or_else(err)?;
            if end > d.size {
                return Err(err());
            }
            for p in &d.parts {
                let p_end = p.offset.saturating_add(p.size);
                // [offset, end) 与 [p.offset, p_end) 有交集 => 已被占用
                if offset < p_end && p.offset < end {
                    return Err(err());
                }
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::{DiskInfo, PartInfo, PartKind, PartStyle};

    fn create_base() -> CreateParams {
        CreateParams {
            disk: 1,
            offset: 1024 * 1024,
            size_mb: 10240,
            max_mb: 51200,
            letter: LetterMode::Fixed('E'),
            fs: FsKind::Ntfs,
            unit_bytes: 4096,
            label: "数据".to_string(),
            quick: true,
            compress: false,
        }
    }

    fn format_base() -> FormatParams {
        FormatParams {
            disk: 1,
            part: 2,
            offset: 1024 * 1024,
            size: 10 * 1024 * 1024 * 1024,
            letter: Some('D'),
            label: "数据".to_string(),
            fs: FsKind::Ntfs,
            unit_bytes: 4096,
            quick: true,
            compress: false,
            volume_bytes: 10 * 1024 * 1024 * 1024,
        }
    }

    // ---------------- FsKind / InitStyle

    #[test]
    fn fs_kind_names() {
        assert_eq!(FsKind::Ntfs.diskpart(), "ntfs");
        assert_eq!(FsKind::Exfat.diskpart(), "exfat");
        assert_eq!(FsKind::Fat32.diskpart(), "fat32");
        assert_eq!(FsKind::Ntfs.label(), "NTFS");
        assert_eq!(FsKind::Exfat.label(), "exFAT");
        assert_eq!(FsKind::Fat32.label(), "FAT32");
    }

    // ---------------- 校验

    #[test]
    fn validate_label_boundaries() {
        assert_eq!(validate_label("").unwrap(), "");
        assert_eq!(validate_label("   ").unwrap(), "");
        assert_eq!(validate_label("  数据  ").unwrap(), "数据");
        let ok32 = "a".repeat(32);
        assert_eq!(validate_label(&ok32).unwrap(), ok32);
        let bad33 = "a".repeat(33);
        assert!(validate_label(&bad33).is_err());
        // 32 个汉字（字节数 > 32，但字符数正好 32）应通过
        let cn32 = "汉".repeat(32);
        assert_eq!(validate_label(&cn32).unwrap(), cn32);
        assert!(validate_label(&"汉".repeat(33)).is_err());
        assert!(validate_label("a\nb").is_err());
        assert!(validate_label("a\tb").is_err());
        assert!(validate_label("a\u{7}b").is_err());
        assert!(validate_label("a\"b").is_err());
    }

    #[test]
    fn validate_create_bounds_and_rules() {
        let mut p = create_base();
        assert!(validate_create(&p).is_ok());

        p.size_mb = 0;
        assert!(validate_create(&p).is_err());
        p.size_mb = 51201;
        let e = validate_create(&p).unwrap_err();
        assert!(e.contains("51200"), "{e}");
        p.size_mb = 51200;
        assert!(validate_create(&p).is_ok());

        // FAT32 32768 边界
        p.fs = FsKind::Fat32;
        p.size_mb = 32768;
        assert!(validate_create(&p).is_ok());
        p.size_mb = 32769;
        let e = validate_create(&p).unwrap_err();
        assert_eq!(e, "FAT32 最大支持 32 GB（32768 MB）");
        p.size_mb = 1024;
        assert!(validate_create(&p).is_ok());

        // 单元大小集合
        p.fs = FsKind::Ntfs;
        for u in [512u64, 1024, 2048, 4096, 8192, 16384, 32768, 65536] {
            p.unit_bytes = u;
            assert!(validate_create(&p).is_ok(), "unit {u}");
        }
        for u in [0u64, 256, 1000, 65537] {
            p.unit_bytes = u;
            assert!(validate_create(&p).is_err(), "unit {u}");
        }
        p.unit_bytes = 4096;

        // 卷标
        p.label = "a\"b".into();
        assert!(validate_create(&p).is_err());
        p.label = "x".repeat(33);
        assert!(validate_create(&p).is_err());
        p.label = "x".repeat(32);
        assert!(validate_create(&p).is_ok());
        p.label = "数据".into();

        // compress 非 NTFS 不报错（忽略）
        p.fs = FsKind::Exfat;
        p.compress = true;
        assert!(validate_create(&p).is_ok());
    }

    #[test]
    fn validate_format_fat32_boundary_and_label_unit() {
        let mut p = format_base();
        p.fs = FsKind::Fat32;
        p.volume_bytes = 32 * 1024 * 1024 * 1024;
        assert!(validate_format(&p).is_ok());
        p.volume_bytes = 32 * 1024 * 1024 * 1024 + 1;
        assert_eq!(
            validate_format(&p).unwrap_err(),
            "FAT32 最大支持 32 GB（32768 MB）"
        );
        // 非 FAT32 不限制
        p.fs = FsKind::Ntfs;
        p.volume_bytes = 32 * 1024 * 1024 * 1024 + 1;
        assert!(validate_format(&p).is_ok());

        p.unit_bytes = 1000;
        assert!(validate_format(&p).is_err());
        p.unit_bytes = 4096;
        p.label = "a\u{1}b".into();
        assert!(validate_format(&p).is_err());
    }

    #[test]
    fn validate_extend_and_shrink_messages() {
        let ext = ExtendParams {
            disk: 0,
            part: 1,
            offset: 0,
            size: 0,
            size_mb: 0,
            max_mb: 1000,
        };
        assert_eq!(
            validate_extend(&ext).unwrap_err(),
            "请输入 1 ~ 1000 MB 之间的整数"
        );
        let mut ok = ext.clone();
        ok.size_mb = 1000;
        assert!(validate_extend(&ok).is_ok());
        ok.size_mb = 1001;
        assert_eq!(
            validate_extend(&ok).unwrap_err(),
            "不能超过相邻未分配空间 1000 MB"
        );

        let sh = ShrinkParams {
            disk: 0,
            part: 1,
            offset: 0,
            size: 0,
            size_mb: 0,
            max_mb: 500,
        };
        assert_eq!(
            validate_shrink(&sh).unwrap_err(),
            "请输入 1 ~ 500 MB 之间的整数"
        );
        let mut ok = sh.clone();
        ok.size_mb = 500;
        assert!(validate_shrink(&ok).is_ok());
        ok.size_mb = 501;
        assert_eq!(
            validate_shrink(&ok).unwrap_err(),
            "不能超过可用压缩空间 500 MB"
        );
    }

    // ---------------- 脚本

    #[test]
    fn script_create_exact_fixed_letter() {
        let p = create_base();
        let s = script_create(&p).unwrap();
        assert_eq!(
            s,
            "select disk 1\r\ncreate partition primary size=10240\r\nformat fs=ntfs quick label=\"数据\"\r\nassign letter=E\r\n"
        );
        assert!(s.ends_with("\r\n"));
        assert!(!s.contains("\n\n"));
    }

    #[test]
    fn script_create_auto_none_and_quick_false() {
        let mut p = create_base();
        p.letter = LetterMode::Auto;
        p.quick = false;
        p.label = "  ".into();
        p.fs = FsKind::Exfat;
        assert_eq!(
            script_create(&p).unwrap(),
            "select disk 1\r\ncreate partition primary size=10240\r\nformat fs=exfat\r\nassign\r\n"
        );

        p.letter = LetterMode::None;
        p.fs = FsKind::Fat32;
        p.size_mb = 32768;
        p.max_mb = 32768;
        assert_eq!(
            script_create(&p).unwrap(),
            "select disk 1\r\ncreate partition primary size=32768\r\nformat fs=fat32\r\n"
        );
    }

    #[test]
    fn script_create_fixed_lowercase_and_trimmed_label() {
        let mut p = create_base();
        p.letter = LetterMode::Fixed('f');
        p.label = "  My Disk  ".into();
        p.quick = false;
        assert_eq!(
            script_create(&p).unwrap(),
            "select disk 1\r\ncreate partition primary size=10240\r\nformat fs=ntfs label=\"My Disk\"\r\nassign letter=F\r\n"
        );
    }

    #[test]
    fn script_create_rejects_invalid() {
        let mut p = create_base();
        p.fs = FsKind::Fat32;
        p.size_mb = 32769;
        p.max_mb = 40000;
        assert!(script_create(&p).is_err());
        p = create_base();
        p.label = "a\"b".into();
        assert!(script_create(&p).is_err());
        p = create_base();
        p.unit_bytes = 1234;
        assert!(script_create(&p).is_err());
    }

    #[test]
    fn script_format_exact() {
        let p = format_base();
        assert_eq!(
            script_format(&p).unwrap(),
            "select disk 1\r\nselect partition 2\r\nformat fs=ntfs quick label=\"数据\"\r\n"
        );
        let mut p2 = p.clone();
        p2.fs = FsKind::Exfat;
        p2.quick = false;
        p2.label = String::new();
        assert_eq!(
            script_format(&p2).unwrap(),
            "select disk 1\r\nselect partition 2\r\nformat fs=exfat\r\n"
        );
        let mut p3 = p.clone();
        p3.fs = FsKind::Fat32;
        assert_eq!(
            script_format(&p3).unwrap(),
            "select disk 1\r\nselect partition 2\r\nformat fs=fat32 quick label=\"数据\"\r\n"
        );
        let mut bad = p.clone();
        bad.fs = FsKind::Fat32;
        bad.volume_bytes = 35_000_000_000;
        assert!(script_format(&bad).is_err());
    }

    #[test]
    fn script_delete_init_extend_shrink_letter_unletter_exact() {
        let del = DeleteParams {
            disk: 2,
            part: 3,
            offset: 4096,
            size: 8192,
            letter: Some('G'),
        };
        assert_eq!(
            script_delete(&del).unwrap(),
            "select disk 2\r\nselect partition 3\r\ndelete partition override\r\n"
        );

        assert_eq!(
            script_init(&InitParams {
                disk: 0,
                style: InitStyle::Gpt
            })
            .unwrap(),
            "select disk 0\r\nclean\r\nconvert gpt\r\n"
        );
        assert_eq!(
            script_init(&InitParams {
                disk: 4,
                style: InitStyle::Mbr
            })
            .unwrap(),
            "select disk 4\r\nclean\r\nconvert mbr\r\n"
        );

        let ext = ExtendParams {
            disk: 1,
            part: 5,
            offset: 123,
            size: 456,
            size_mb: 2048,
            max_mb: 4096,
        };
        assert_eq!(
            script_extend(&ext).unwrap(),
            "select disk 1\r\nselect partition 5\r\nextend size=2048\r\n"
        );
        let mut bad_ext = ext.clone();
        bad_ext.size_mb = 5000;
        assert!(script_extend(&bad_ext).is_err());
        bad_ext.size_mb = 0;
        assert!(script_extend(&bad_ext).is_err());

        let shr = ShrinkParams {
            disk: 1,
            part: 5,
            offset: 123,
            size: 456,
            size_mb: 1024,
            max_mb: 4096,
        };
        assert_eq!(
            script_shrink(&shr).unwrap(),
            "select disk 1\r\nselect partition 5\r\nshrink desired=1024\r\n"
        );
        let mut bad_shr = shr.clone();
        bad_shr.size_mb = 4097;
        assert!(script_shrink(&bad_shr).is_err());
        bad_shr.size_mb = 0;
        assert!(script_shrink(&bad_shr).is_err());

        let letr = LetterParams {
            disk: 1,
            part: 5,
            offset: 123,
            size: 456,
            current: None,
            new_letter: 'h',
            add: true,
        };
        assert_eq!(
            script_letter(&letr).unwrap(),
            "select disk 1\r\nselect partition 5\r\nassign letter=H\r\n"
        );
        let letr2 = LetterParams {
            current: Some('D'),
            new_letter: 'W',
            add: false,
            ..letr.clone()
        };
        assert_eq!(
            script_letter(&letr2).unwrap(),
            "select disk 1\r\nselect partition 5\r\nassign letter=W\r\n"
        );
        let bad_letter = LetterParams {
            new_letter: '1',
            ..letr
        };
        assert!(script_letter(&bad_letter).is_err());

        let un = UnletterParams {
            disk: 1,
            part: 5,
            offset: 123,
            size: 456,
            letter: 'w',
        };
        assert_eq!(
            script_unletter(&un).unwrap(),
            "select disk 1\r\nselect partition 5\r\nremove letter=W\r\n"
        );
        let bad_un = UnletterParams {
            letter: '!',
            ..un
        };
        assert!(script_unletter(&bad_un).is_err());
    }

    // ---------------- 输出解析

    #[test]
    fn first_error_line_chinese_samples() {
        let cn = "Microsoft DiskPart 版本 10.0.19041.1\r\n\r\nCopyright (C) Microsoft Corporation.\r\n在计算机上: DESKTOP\r\n\r\nDiskPart 遇到错误: 指定的磁盘不存在。\r\n\r\n请键入 HELP 365 以获得详细信息。\r\n\r\nLeaving DiskPart...\r\n";
        assert_eq!(first_error_line(cn), "指定的磁盘不存在。");

        let cn2 = "Microsoft DiskPart 版本 10.0\r\n版权 (C) Microsoft Corporation.\r\n\r\n虚拟磁盘服务错误:\r\n 操作失败。\r\n退出 DiskPart...\r\n";
        assert!(first_error_line(cn2).contains("虚拟磁盘服务错误"));

        // 前缀后为空时保留原行
        let empty_after = "DiskPart 遇到错误: \r\n";
        assert_eq!(first_error_line(empty_after), "DiskPart 遇到错误:");
    }

    #[test]
    fn first_error_line_english_samples() {
        let en = "Microsoft DiskPart version 10.0.19041.1\r\n\r\nCopyright (C) Microsoft Corporation.\r\nOn computer: PC\r\n\r\nDiskPart has encountered an error: Access is denied.\r\nSee the System Event Log for more information.\r\n\r\nLeaving DiskPart...\r\n";
        assert_eq!(first_error_line(en), "Access is denied.");

        let en2 = "Microsoft DiskPart version 10.0\r\n\r\nThe system cannot find the file specified.\r\n";
        assert_eq!(
            first_error_line(en2),
            "The system cannot find the file specified."
        );

        // 0 退出码但失败标记
        assert!(diskpart_error_marker("DiskPart 遇到错误: 参数错误").is_some());
        assert!(diskpart_error_marker("Access is denied.").is_some());
        assert!(diskpart_error_marker("DiskPart succeeded in creating the partition.").is_none());
    }

    #[test]
    fn first_error_line_fallbacks() {
        assert_eq!(first_error_line(""), "diskpart 未返回任何输出");
        assert_eq!(
            first_error_line("   \r\n\t"),
            "diskpart 未返回任何输出"
        );
        // 只有模板行时返回整段原文
        let only_boiler = "Microsoft DiskPart version 10.0\r\nLeaving DiskPart...";
        assert_eq!(first_error_line(only_boiler), only_boiler.trim());
        // 普通无关键字输出取第一条非模板行
        let plain = "Microsoft DiskPart version 10.0\r\nSome unexpected line.\r\nAnother.\r\n";
        assert_eq!(first_error_line(plain), "Some unexpected line.");
    }

    #[test]
    fn parse_shrink_max_chinese_and_english() {
        let cn = "Microsoft DiskPart 版本 10.0\r\n在计算机上: PC\r\n\r\n可用压缩大小(MB): 12345\r\n\r\n退出 DiskPart...\r\n";
        assert_eq!(parse_shrink_max(cn), Some(12345));
        assert_eq!(parse_shrink_max("该分区可压缩的大小(MB): 2048"), Some(2048));
        assert_eq!(parse_shrink_max("可用压缩大小: 0 MB"), Some(0));

        let en = "Microsoft DiskPart version 10.0\r\nThe maximum number of reclaimable bytes is:   4096 MB\r\n";
        assert_eq!(parse_shrink_max(en), Some(4096));
        assert_eq!(
            parse_shrink_max("Available shrink space in MB: 1,024"),
            Some(1024)
        );
        assert_eq!(
            parse_shrink_max("Maximum shrink space: 8192 MB"),
            Some(8192)
        );
        assert_eq!(parse_shrink_max("no number here"), None);
        assert_eq!(parse_shrink_max(""), None);
    }

    #[test]
    fn script_bytes_have_utf16le_bom_and_chinese() {
        let s = "select disk 0\r\nformat fs=ntfs label=\"数据\"\r\n";
        let b = script_bytes_utf16le(s);
        assert_eq!(&b[..2], &[0xFF, 0xFE]);
        let units: Vec<u16> = b[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), s);
        assert!(units.contains(&('数' as u16)));
    }

    // ---------------- 盘符

    fn disk_with_letters(idx: u32, letters: &[Option<char>]) -> DiskInfo {
        let mut d = DiskInfo {
            index: idx,
            ..Default::default()
        };
        for (i, l) in letters.iter().enumerate() {
            d.parts.push(PartInfo {
                number: (i + 1) as u32,
                letter: *l,
                ..Default::default()
            });
        }
        d
    }

    #[test]
    fn free_letters_excludes_a_b_logical_and_used() {
        let all = free_letters(&[]);
        assert!(!all.contains(&'A'));
        assert!(!all.contains(&'B'));
        assert!(all.iter().all(|c| ('D'..='Z').contains(c)));
        let mut sorted = all.clone();
        sorted.sort_unstable();
        assert_eq!(all, sorted);

        let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        let mut expect = Vec::new();
        for i in 3u32..26 {
            let c = (b'A' + i as u8) as char;
            if (mask & (1u32 << i)) == 0 {
                expect.push(c);
            }
        }
        assert_eq!(all, expect);

        // 已占用集合排除
        let used = ['e', 'M', 'Z', 'd'];
        let got = free_letters(&used);
        for c in used {
            assert!(!got.contains(&c.to_ascii_uppercase()));
        }
        assert!(got.iter().all(|c| *c >= 'D'));
        let again = free_letters(&['Q']);
        assert!(!again.contains(&'Q'));
    }

    #[test]
    fn free_letters_in_use_and_enum_helpers() {
        let disks = vec![
            disk_with_letters(0, &[Some('c'), Some('D'), None]),
            disk_with_letters(1, &[Some('d'), Some('E')]),
        ];
        assert_eq!(free_letters_in_use(&disks), vec!['C', 'D', 'E']);
        let f = enum_free_letters(&disks);
        assert!(!f.contains(&'D'));
        assert!(!f.contains(&'E'));
        let raw = free_letters(&['C', 'D', 'E']);
        assert_eq!(f, raw);
    }

    // ---------------- 目标复验

    fn synth_disk() -> DiskInfo {
        DiskInfo {
            index: 1,
            size: 1000 * 1024 * 1024,
            style: PartStyle::Gpt,
            parts: vec![
                PartInfo {
                    number: 1,
                    offset: 1024,
                    size: 100 * 1024 * 1024,
                    kind: PartKind::Data,
                    ..Default::default()
                },
                PartInfo {
                    number: 2,
                    offset: 200 * 1024 * 1024,
                    size: 300 * 1024 * 1024,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn verify_target_partition_checks() {
        let disks = vec![synth_disk()];
        let off = 200 * 1024 * 1024;
        let sz = 300 * 1024 * 1024;
        assert!(verify_target(&disks, 1, Some(2), off, sz).is_ok());
        let e = verify_target(&disks, 1, Some(2), off + 1, sz).unwrap_err();
        assert_eq!(e, "目标磁盘或分区已发生变化，请刷新后重试");
        assert!(verify_target(&disks, 1, Some(2), off, sz - 1).is_err());
        assert!(verify_target(&disks, 1, Some(9), off, sz).is_err());
        assert!(verify_target(&disks, 7, Some(2), off, sz).is_err());
    }

    #[test]
    fn verify_target_rejects_bad_disks() {
        for mutate in [
            (|d: &mut DiskInfo| d.removable = true) as fn(&mut DiskInfo),
            |d: &mut DiskInfo| d.layout_failed = true,
            |d: &mut DiskInfo| d.dynamic = true,
        ] {
            let mut d = synth_disk();
            mutate(&mut d);
            let disks = vec![d];
            assert!(verify_target(&disks, 1, Some(1), 1024, 100 * 1024 * 1024).is_err());
            assert!(verify_target(&disks, 1, None, 0, 0).is_err());
            assert!(verify_target(&disks, 1, Some(0), 0, 0).is_err());
        }
        // 没有任何磁盘
        assert!(verify_target(&[], 0, None, 0, 0).is_err());
    }

    #[test]
    fn verify_target_unallocated_region() {
        let disks = vec![synth_disk()];
        // 未分配：分区 2 之后到盘尾
        let off = 600 * 1024 * 1024;
        let sz = 300 * 1024 * 1024;
        assert!(verify_target(&disks, 1, None, off, sz).is_ok());
        assert!(verify_target(&disks, 1, Some(0), off, sz).is_ok());

        // 超出盘尾
        assert!(verify_target(&disks, 1, None, 700 * 1024 * 1024, 400 * 1024 * 1024).is_err());
        // 与现有分区重叠
        assert!(verify_target(&disks, 1, None, 150 * 1024 * 1024, 100 * 1024 * 1024).is_err());
        // 恰好从分区末尾开始（不重叠）应通过，但该区域可能处于两分区之间
        assert!(verify_target(&disks, 1, Some(0), 500 * 1024 * 1024, 100 * 1024 * 1024).is_ok());
        // 溢出
        assert!(verify_target(&disks, 1, None, u64::MAX - 10, 100).is_err());
        // 初始化（size=0）：盘上已有分区 => 目标已变化，fail-closed
        assert!(verify_target(&disks, 1, None, 0, 0).is_err());

        // 无分区表 / 未知分区表不支持作为新建目标
        let mut raw = synth_disk();
        raw.style = PartStyle::Raw;
        assert!(verify_target(&[raw.clone()], 1, None, off, sz).is_err());
        assert!(verify_target(&[raw.clone()], 1, None, 0, 0).is_err());
        raw.style = PartStyle::Unknown;
        assert!(verify_target(&[raw.clone()], 1, None, off, sz).is_err());
        raw.style = PartStyle::Mbr;
        assert!(verify_target(&[raw], 1, None, off, sz).is_ok());

        // 真正空的未初始化盘（RAW / Unknown，无分区）允许初始化
        let mut empty_raw = DiskInfo {
            index: 1,
            size: 1000 * 1024 * 1024,
            style: PartStyle::Raw,
            ..Default::default()
        };
        assert!(verify_target(&[empty_raw.clone()], 1, None, 0, 0).is_ok());
        empty_raw.style = PartStyle::Unknown;
        assert!(verify_target(&[empty_raw.clone()], 1, None, 0, 0).is_ok());
        // 已初始化但尚无分区的 GPT/MBR 盘不再接受初始化（目标已变化）
        empty_raw.style = PartStyle::Gpt;
        assert!(verify_target(&[empty_raw.clone()], 1, None, 0, 0).is_err());
        empty_raw.style = PartStyle::Mbr;
        assert!(verify_target(&[empty_raw], 1, None, 0, 0).is_err());
    }
}
