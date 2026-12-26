//! 收尾日志整合与回写（硬前置）。
//!
//! 规则要点：
//! - 汇总 PE 部署日志、格式化/应用映像/驱动、PE 内高级选项、进入系统后任务、G9/融回/护航、
//!   失败与中断记录、历史 attempt 报告；
//! - 按阶段与结果分类，统一 attempt 编号；密码/token 一律脱敏，绝不写明文；
//! - 写入优先级：ProgramData 机器级目录（+ 当前用户 LOCALAPPDATA）→ 软件目录 logs →
//!   C:\Palingenesis\logs 保底；全部失败则保留原始日志原位并报错；
//! - 写回后必须校验“存在 + 大小 + SHA-256”才算成功；成功前不得清理、自毁、自动重启。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 一个待整合的日志来源。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogSource {
    pub path: String,
    pub label: String,
}

/// 已写回并校验的归档文件。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchivedFile {
    pub target: String,
    pub bytes: u64,
    pub sha256: String,
}

/// 日志整合结果。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArchiveOutcome {
    pub ok: bool,
    pub attempt: u32,
    /// 已成功写回并校验的归档文件（每个目标至少一份）。
    pub files: Vec<ArchivedFile>,
    /// 已成功写回的目标根目录。
    pub targets: Vec<String>,
    /// 写回失败但可继续尝试下一优先级的错误。
    pub errors: Vec<String>,
    /// 全部失败时保留原位的原始日志路径。
    pub retained_originals: Vec<String>,
    /// 统一整合文件内容长度（字节）。
    pub content_bytes: u64,
}

/// 日志写入目标优先级（由调用方按实际环境组装；测试可指向临时目录）。
#[derive(Clone, Debug)]
pub struct ArchivePaths {
    /// ① 机器级 ProgramData\Palingenesis\logs
    pub program_data_logs: PathBuf,
    /// ① 新建交互用户 %LOCALAPPDATA%\Palingenesis\logs（profile 存在时）
    pub user_local_logs: Option<PathBuf>,
    /// ② 软件目录 logs
    pub exe_logs: Option<PathBuf>,
    /// ③ 保底 C:\Palingenesis\logs
    pub fallback_logs: PathBuf,
}

impl ArchivePaths {
    /// 生产环境默认路径。
    pub fn system_default() -> Self {
        let local = std::env::var("LOCALAPPDATA").ok().filter(|s| !s.trim().is_empty());
        let exe_logs = std::path::Path::new(&crate::exe_dir()).join("logs");
        Self {
            program_data_logs: PathBuf::from(r"C:\ProgramData\Palingenesis\logs"),
            user_local_logs: local.map(|b| {
                PathBuf::from(format!(
                    "{}\\Palingenesis\\logs",
                    b.trim_end_matches('\\')
                ))
            }),
            exe_logs: Some(exe_logs),
            fallback_logs: PathBuf::from(r"C:\Palingenesis\logs"),
        }
    }
}

/// 日志分类结果：阶段 + 结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogClass {
    pub stage: &'static str,
    pub result: &'static str,
}

pub const STAGE_PRECHECK: &str = "预检";
pub const STAGE_FORMAT: &str = "格式化";
pub const STAGE_APPLY: &str = "应用映像";
pub const STAGE_DRIVER: &str = "驱动";
pub const STAGE_PE_ADV: &str = "PE 内高级选项";
pub const STAGE_POSTBOOT: &str = "进入系统后";
pub const STAGE_INCIDENT: &str = "异常与权限";

pub const RESULT_DONE: &str = "完成";
pub const RESULT_SKIP: &str = "跳过";
pub const RESULT_FAIL: &str = "失败";
pub const RESULT_WAIT: &str = "等待";

const REDACTED: &str = "[已脱敏]";

fn has_any(low: &str, keys: &[&str]) -> bool {
    keys.iter().any(|k| low.contains(k))
}

/// 判断一行日志的阶段。只做启发式分类，但保证所有行都会归入某个阶段。
pub fn classify_stage(line: &str) -> &'static str {
    let low = line.to_lowercase();
    if has_any(
        &low,
        &[
            "权限",
            "拒绝访问",
            "access is denied",
            "bootstrap",
            "setupcomplete",
            "system",
            "uac",
            "提权",
            "管理员",
        ],
    ) && has_any(&low, &["失败", "error", "拒绝", "未执行", "权限", "bootstrap"])
    {
        return STAGE_INCIDENT;
    }
    if has_any(
        &low,
        &[
            "g9", "清空其他", "融回", "护航", "escort", "清理任务残留", "日志整合", "回写",
            "最终报告", "自销毁", "postboot", "收尾",
        ],
    ) {
        return STAGE_POSTBOOT;
    }
    if has_any(
        &low,
        &[
            "unattend", "无人值守", "注册表", ".reg", "f1", "f2", "f3", "开关", "uac", "bitlocker",
            "bypass", "labconfig", "此电脑", "钩子", "hook", "高级选项", "修复箱", "rescue",
        ],
    ) {
        return STAGE_PE_ADV;
    }
    if has_any(&low, &["驱动", "dism", "driver", "f5", "g3", "g4", "g5"]) {
        return STAGE_DRIVER;
    }
    if has_any(&low, &["应用映像", "wimlib", "applying image", "解压", "apply", "映像"]) {
        return STAGE_APPLY;
    }
    if has_any(&low, &["格式化", "format", "diskpart", "分区"]) {
        return STAGE_FORMAT;
    }
    STAGE_PRECHECK
}

/// 判断一行日志的结果。失败优先于跳过，跳过优先于等待，默认完成。
pub fn classify_result(line: &str) -> &'static str {
    let low = line.to_lowercase();
    if has_any(
        &low,
        &[
            "失败",
            "错误",
            "error",
            "failed",
            "fail",
            "拒绝访问",
            "access is denied",
            "中断",
            "异常",
            "超时",
            "timeout",
        ],
    ) {
        return RESULT_FAIL;
    }
    if has_any(&low, &["跳过", "skip", "二选一", "不适用", "已取消"]) {
        return RESULT_SKIP;
    }
    if has_any(&low, &["等待", "waiting", "待首次", "待进入", "待新系统"]) {
        return RESULT_WAIT;
    }
    RESULT_DONE
}

/// 对单行日志分类。
pub fn classify_line(line: &str) -> LogClass {
    LogClass {
        stage: classify_stage(line),
        result: classify_result(line),
    }
}

/// 脱敏：去除 `password=xxx`、`token: xxx`、`<DefaultPassword>xxx` 等明文，
/// 同时替换调用方提供的已知密码/令牌原文（含常见引号/XML 转义形式）。
pub fn redact_log_text(text: &str, known_secrets: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&redact_line(line, known_secrets));
    }
    out
}

fn redact_line(line: &str, known_secrets: &[String]) -> String {
    let mut s = line.to_string();
    for secret in known_secrets {
        if secret.is_empty() {
            continue;
        }
        s = s.replace(secret, REDACTED);
        let esc = secret
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        if esc != *secret {
            s = s.replace(&esc, REDACTED);
        }
    }
    // 键值对形式：password=xxx / token: xxx / pwd=xxx / secret=xxx
    for key in [
        "password",
        "passwd",
        "pwd",
        "token",
        "secret",
        "defaultpassword",
        "apikey",
        "api_key",
    ] {
        let mut search_from = 0usize;
        loop {
            let lower = s.to_ascii_lowercase();
            if search_from >= lower.len() {
                break;
            }
            let Some(rel) = lower[search_from..].find(key) else {
                break;
            };
            let key_start = search_from + rel;
            let start = key_start + key.len();
            // 只处理 key 后紧跟分隔符（可带空格）的情况，避免误伤普通单词。
            let rest = &s[start..];
            let trimmed = rest.trim_start();
            let ws = rest.len() - trimmed.len();
            let Some(first) = trimmed.chars().next() else {
                break;
            };
            if first != '=' && first != ':' {
                search_from = start;
                continue;
            }
            let value_start = start + ws + first.len_utf8();
            let rest = &s[value_start..];
            let ws2 = rest.len() - rest.trim_start().len();
            let value_start = value_start + ws2;
            let rest = &s[value_start..];
            if rest.starts_with(REDACTED) {
                search_from = value_start + REDACTED.len();
                continue;
            }
            let end_rel = rest
                .char_indices()
                .find_map(|(i, c)| {
                    if c.is_whitespace()
                        || c == '&'
                        || c == '<'
                        || c == '"'
                        || c == '\''
                        || c == ';'
                        || c == ','
                    {
                        Some(i)
                    } else {
                        None
                    }
                })
                .unwrap_or(rest.len());
            if end_rel > 0 {
                s.replace_range(value_start..value_start + end_rel, REDACTED);
            }
            search_from = value_start + REDACTED.len();
        }
    }
    s
}

/// 收集目录下的日志/报告/状态文件；不跟随符号链接，避免循环。
pub fn collect_sources(dirs: &[PathBuf], extra_files: &[PathBuf]) -> Vec<LogSource> {
    let mut out = Vec::new();
    for dir in dirs {
        collect_dir(dir, &mut out, 0);
    }
    for f in extra_files {
        if f.is_file() {
            let p = f.to_string_lossy().to_string();
            if !out.iter().any(|s| s.path == p) {
                out.push(LogSource {
                    label: file_label(f),
                    path: p,
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn collect_dir(dir: &Path, out: &mut Vec<LogSource>, depth: usize) {
    if depth > 4 || !dir.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_dir(&p, out, depth + 1);
        } else if meta.is_file() {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let wanted = name.ends_with(".log")
                || name.ends_with(".txt")
                || name.ends_with(".json")
                || name.ends_with(".xml");
            if wanted {
                let path = p.to_string_lossy().to_string();
                if !out.iter().any(|s| s.path == path) {
                    out.push(LogSource {
                        label: file_label(&p),
                        path,
                    });
                }
            }
        }
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("log")
        .to_string()
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn decode_log_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return crate::decode_console(bytes);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    crate::decode_console(bytes)
}

fn read_source_text(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(decode_log_bytes(&bytes))
}

/// PE 部署结束阶段：把存储分区 `logs` 下的 PE 日志/历史报告脱敏后复制到目标盘
/// `\ProgramData\Palingenesis\logs\pe-stage\attempt-<attempt>\`，保留原文件名。
/// 排除 payload 等非日志文件；失败只返回 Err 供调用方记日志，不影响重装结果。
pub fn stage_pe_logs(
    store_logs_dir: &Path,
    target_root: &Path,
    attempt: u32,
    known_secrets: &[String],
) -> Result<Vec<String>, String> {
    let dest = target_root
        .join("ProgramData")
        .join("Palingenesis")
        .join("logs")
        .join("pe-stage")
        .join(format!("attempt-{}", attempt.max(1)));
    if !store_logs_dir.is_dir() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(&dest)
        .map_err(|e| format!("创建 PE 阶段日志目录 {} 失败：{e}", dest.display()))?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(store_logs_dir)
        .map_err(|e| format!("读取 PE 阶段日志目录 {} 失败：{e}", store_logs_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    let mut staged = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for p in entries {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        if low.contains("payload") {
            continue;
        }
        let wanted = low.ends_with(".log") || low.ends_with(".txt");
        if !wanted {
            continue;
        }
        match std::fs::read(&p) {
            Ok(bytes) => {
                let text = decode_log_bytes(&bytes);
                let clean = redact_log_text(&text, known_secrets);
                let out = dest.join(name);
                match std::fs::write(&out, clean.as_bytes()) {
                    Ok(()) => staged.push(out.to_string_lossy().to_string()),
                    Err(e) => errors.push(format!("写入 {} 失败：{e}", out.display())),
                }
            }
            Err(e) => errors.push(format!("读取 {} 失败：{e}", p.display())),
        }
    }
    if errors.is_empty() {
        Ok(staged)
    } else {
        Err(format!(
            "部分 PE 阶段日志暂存失败（已成功 {} 个）：{}",
            staged.len(),
            errors.join("；")
        ))
    }
}

/// 生成按阶段/结果分类、统一 attempt 编号、已脱敏的整合日志正文。
pub fn build_consolidated_log(
    attempt: u32,
    sources: &[LogSource],
    known_secrets: &[String],
    header_time: &str,
) -> String {
    let mut entries: Vec<(String, String, String, String)> = Vec::new();
    for src in sources {
        let Some(raw) = read_source_text(&src.path) else {
            continue;
        };
        let clean = redact_log_text(&raw, known_secrets);
        for line in clean.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let c = classify_line(t);
            entries.push((
                c.stage.to_string(),
                c.result.to_string(),
                src.label.clone(),
                t.to_string(),
            ));
        }
    }
    let stage_order = [
        STAGE_PRECHECK,
        STAGE_FORMAT,
        STAGE_APPLY,
        STAGE_DRIVER,
        STAGE_PE_ADV,
        STAGE_POSTBOOT,
        STAGE_INCIDENT,
    ];
    let result_order = [RESULT_FAIL, RESULT_SKIP, RESULT_WAIT, RESULT_DONE];
    let mut out = String::new();
    out.push_str(&format!(
        "Palingenesis 部署日志整合 · attempt {attempt}\n生成时间: {header_time}\n来源文件: {}\n条目: {}\n",
        sources.len(),
        entries.len()
    ));
    out.push_str("说明: 已按阶段/结果分类；密码与 token 已脱敏；统一 attempt 编号。\n");
    for stage in stage_order {
        out.push_str(&format!("\n===== 阶段: {stage} =====\n"));
        let mut any_stage = false;
        for result in result_order {
            let lines: Vec<&(String, String, String, String)> = entries
                .iter()
                .filter(|(st, rs, _, _)| st == stage && rs == result)
                .collect();
            if lines.is_empty() {
                continue;
            }
            any_stage = true;
            out.push_str(&format!("--- 结果: {result} ({}) ---\n", lines.len()));
            for (_, _, label, text) in lines {
                out.push_str(&format!("[attempt {attempt}] [{stage}/{result}] [{label}] {text}\n"));
            }
        }
        if !any_stage {
            out.push_str("(无记录)\n");
        }
    }
    out
}

fn verify_written(path: &Path, bytes: &[u8], sha: &str) -> Result<ArchivedFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("校验失败：{} 不存在：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("校验失败：{} 不是文件", path.display()));
    }
    if meta.len() != bytes.len() as u64 {
        return Err(format!(
            "校验失败：{} 大小不符（期望 {}，实际 {}）",
            path.display(),
            bytes.len(),
            meta.len()
        ));
    }
    let got = crate::images::sha256_file(&path.to_string_lossy(), None)
        .map_err(|e| format!("校验 SHA-256 失败：{}：{e}", path.display()))?;
    if !got.eq_ignore_ascii_case(sha) {
        return Err(format!(
            "校验失败：{} SHA-256 不符（期望 {sha}，实际 {got}）",
            path.display()
        ));
    }
    Ok(ArchivedFile {
        target: path.to_string_lossy().to_string(),
        bytes: meta.len(),
        sha256: got,
    })
}

fn try_write_target(
    root: &Path,
    attempt: u32,
    content: &[u8],
    sha: &str,
) -> Result<ArchivedFile, String> {
    let dir = root.join(format!("deploy-{attempt}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    let path = dir.join(format!("deploy-{attempt}.log"));
    std::fs::write(&path, content).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    verify_written(&path, content, sha)
}

/// 执行日志整合与回写，并逐目标校验“存在 + 大小 + SHA-256”。
///
/// 优先级：① ProgramData（并尝试当前用户目录）→ ② 软件目录 logs → ③ 保底目录。
/// 只要有一个目标通过校验即 `ok = true`；全部失败则保留原始日志路径并返回错误。
pub fn archive_logs(
    attempt: u32,
    sources: &[LogSource],
    known_secrets: &[String],
    paths: &ArchivePaths,
    header_time: &str,
) -> ArchiveOutcome {
    let content = build_consolidated_log(attempt, sources, known_secrets, header_time);
    let bytes = content.as_bytes();
    let sha = sha256_bytes(bytes);
    let mut out = ArchiveOutcome {
        ok: false,
        attempt,
        content_bytes: bytes.len() as u64,
        ..Default::default()
    };
    // ① 机器级 ProgramData（自销毁后会被清理，但保留供系统端/调试读取）
    let pd_file = match try_write_target(&paths.program_data_logs, attempt, bytes, &sha) {
        Ok(f) => Some(f),
        Err(e) => {
            out.errors.push(format!("ProgramData 归档失败：{e}"));
            None
        }
    };
    // ② 当前交互用户 %LOCALAPPDATA%\Palingenesis\logs：软件永久日志储存地。
    // 自销毁会保留该目录下的 logs，因此这是“日志永久保留”的最终目标；只要该目标
    // 可用且写入失败，就不能把本次归档判为成功，避免日志随后被一起删掉。
    // 排在记录首位，UI“查看日志”与最终报告优先指向永久副本。
    let user_attempted = paths.user_local_logs.is_some();
    let user_file = if let Some(user) = &paths.user_local_logs {
        match try_write_target(user, attempt, bytes, &sha) {
            Ok(f) => Some(f),
            Err(e) => {
                out.errors.push(format!("用户目录归档失败：{e}"));
                None
            }
        }
    } else {
        None
    };
    if let Some(f) = &user_file {
        out.targets
            .push(paths.user_local_logs.as_ref().unwrap().to_string_lossy().to_string());
        out.files.push(f.clone());
    }
    if let Some(f) = &pd_file {
        out.targets
            .push(paths.program_data_logs.to_string_lossy().to_string());
        out.files.push(f.clone());
    }
    if user_attempted {
        out.ok = user_file.is_some();
    } else {
        out.ok = pd_file.is_some();
    }
    if !out.ok && !user_attempted {
        // ③ 无可用用户目录时沿用旧回退链：软件目录 → 保底目录。
        if let Some(exe) = &paths.exe_logs {
            match try_write_target(exe, attempt, bytes, &sha) {
                Ok(f) => {
                    out.targets.push(exe.to_string_lossy().to_string());
                    out.files.push(f);
                    out.ok = true;
                }
                Err(e) => out.errors.push(format!("软件目录归档失败：{e}")),
            }
        }
        if !out.ok {
            match try_write_target(&paths.fallback_logs, attempt, bytes, &sha) {
                Ok(f) => {
                    out.targets
                        .push(paths.fallback_logs.to_string_lossy().to_string());
                    out.files.push(f);
                    out.ok = true;
                }
                Err(e) => out.errors.push(format!("保底目录归档失败：{e}")),
            }
        }
    }
    if !out.ok {
        out.files.clear();
        out.targets.clear();
        out.retained_originals = sources.iter().map(|s| s.path.clone()).collect();
    }
    out
}

/// 校验归档文件仍然存在、大小与 SHA-256 一致。
pub fn verify_archived_files(files: &[ArchivedFile]) -> Result<(), String> {
    if files.is_empty() {
        return Err("没有已写回的归档文件".into());
    }
    for f in files {
        let meta = std::fs::metadata(&f.target)
            .map_err(|e| format!("归档文件不存在 {}：{e}", f.target))?;
        if !meta.is_file() || meta.len() != f.bytes {
            return Err(format!("归档文件大小不符：{}", f.target));
        }
        let got = crate::images::sha256_file(&f.target, None)?;
        if !got.eq_ignore_ascii_case(&f.sha256) {
            return Err(format!("归档文件 SHA-256 不符：{}", f.target));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pal-logarchive-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn classify_covers_stages_and_results() {
        assert_eq!(classify_line("应用映像失败：wimlib 退出码 1").stage, STAGE_APPLY);
        assert_eq!(classify_line("应用映像失败：wimlib 退出码 1").result, RESULT_FAIL);
        assert_eq!(classify_line("驱动注入完成 3/3").stage, STAGE_DRIVER);
        assert_eq!(classify_line("F2 跳过：用户取消").result, RESULT_SKIP);
        assert_eq!(classify_line("G9 等待进入新系统后执行").stage, STAGE_POSTBOOT);
        assert_eq!(classify_line("G9 等待进入新系统后执行").result, RESULT_WAIT);
        assert_eq!(classify_line("bootstrap 失败：拒绝访问").stage, STAGE_INCIDENT);
    }

    #[test]
    fn redaction_removes_passwords_tokens_and_known_secrets() {
        let text = "password=Sup3rSecret!\nDefaultPassword: hunter2\ntoken=abc.def.ghi\nnormal line\nxml <Value>P@ssw0rd</Value>";
        let clean = redact_log_text(text, &["P@ssw0rd".to_string()]);
        assert!(!clean.contains("Sup3rSecret!"));
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("abc.def.ghi"));
        assert!(!clean.contains("P@ssw0rd"));
        assert!(clean.contains("normal line"));
        assert!(clean.contains("[已脱敏]"));
    }

    #[test]
    fn archive_writes_consolidated_classified_log_and_verifies_hash() {
        let base = temp_dir("ok");
        let src_dir = base.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(
            src_dir.join("pe.log"),
            "应用映像完成\nG9 失败：目标盘被保护\nF2 完成\npassword=topsecret\n",
        )
        .unwrap();
        let sources = collect_sources(std::slice::from_ref(&src_dir), &[]);
        let paths = ArchivePaths {
            program_data_logs: base.join("pd"),
            user_local_logs: Some(base.join("user")),
            exe_logs: Some(base.join("exe")),
            fallback_logs: base.join("fallback"),
        };
        let out = archive_logs(
            2,
            &sources,
            &[],
            &paths,
            "2026-12-25 12:00:00",
        );
        assert!(out.ok, "{:?}", out.errors);
        assert_eq!(out.targets.len(), 2, "ProgramData + 用户目录都应写入");
        assert!(out.files.iter().all(|f| f.target.contains("deploy-2")));
        verify_archived_files(&out.files).unwrap();
        let content = std::fs::read_to_string(&out.files[0].target).unwrap();
        assert!(content.contains("attempt 2"));
        assert!(content.contains("阶段: 应用映像"));
        assert!(content.contains("阶段: 进入系统后"));
        assert!(content.contains("结果: 失败"));
        assert!(!content.contains("topsecret"));
        assert!(content.contains("[已脱敏]"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn archive_fails_when_durable_user_target_present_but_unwritable() {
        let base = temp_dir("userfail");
        let src = base.join("a.log");
        std::fs::write(&src, "应用映像完成\n").unwrap();
        let sources = vec![LogSource {
            path: src.to_string_lossy().to_string(),
            label: "a.log".into(),
        }];
        let user_blocker = base.join("user-blocker");
        std::fs::write(&user_blocker, b"x").unwrap();
        let paths = ArchivePaths {
            program_data_logs: base.join("pd"),
            user_local_logs: Some(user_blocker),
            exe_logs: Some(base.join("exe")),
            fallback_logs: base.join("fallback"),
        };
        let out = archive_logs(1, &sources, &[], &paths, "t");
        assert!(!out.ok, "用户永久日志目录写不进去时不能报成功，否则自销毁会丢日志");
        assert!(!out.retained_originals.is_empty());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn archive_falls_back_when_primary_unwritable_and_reports_total_failure() {
        let base = temp_dir("fallback");
        let src = base.join("a.log");
        std::fs::write(&src, "检查与格式化完成\n").unwrap();
        let sources = vec![LogSource {
            path: src.to_string_lossy().to_string(),
            label: "a.log".into(),
        }];
        // 把 ProgramData 指向一个文件，强制创建目录失败。
        let blocker = base.join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        let paths = ArchivePaths {
            program_data_logs: blocker.clone(),
            user_local_logs: None,
            exe_logs: Some(base.join("exe")),
            fallback_logs: base.join("fallback"),
        };
        let out = archive_logs(1, &sources, &[], &paths, "t");
        assert!(out.ok);
        assert!(out.targets[0].contains("exe"));
        assert!(!out.errors.is_empty());

        let paths_fail = ArchivePaths {
            program_data_logs: blocker.clone(),
            user_local_logs: None,
            exe_logs: Some(blocker.join("sub")),
            fallback_logs: blocker.join("sub2"),
        };
        let fail = archive_logs(1, &sources, &[], &paths_fail, "t");
        assert!(!fail.ok);
        assert_eq!(fail.retained_originals.len(), 1);
        assert_eq!(fail.retained_originals[0], src.to_string_lossy());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn stage_pe_logs_copies_redacted_pe_logs_and_history_reports_to_attempt_dir() {
        let base = temp_dir("stage");
        let store_logs = base.join("store/Palingenesis/logs");
        std::fs::create_dir_all(&store_logs).unwrap();
        std::fs::write(
            store_logs.join("pe-20261225-1200.log"),
            "pe start\npassword=SuperSecret123\nlogin=SuperSecret123\n".as_bytes(),
        )
        .unwrap();
        std::fs::write(
            store_logs.join("advanced-report-attempt-2.txt"),
            "attempt 2 report\n",
        )
        .unwrap();
        std::fs::write(store_logs.join("dism-driver.log"), "driver ok\n").unwrap();
        std::fs::write(store_logs.join("payload.bin"), "SuperSecret123").unwrap();
        let target_root = base.join("C");
        let files = stage_pe_logs(
            &store_logs,
            &target_root,
            2,
            &["SuperSecret123".to_string()],
        )
        .unwrap();
        let dest = target_root.join("ProgramData/Palingenesis/logs/pe-stage/attempt-2");
        assert!(dest.is_dir());
        let pe = std::fs::read_to_string(dest.join("pe-20261225-1200.log")).unwrap();
        assert!(pe.contains("pe start"));
        assert!(!pe.contains("SuperSecret123"), "密码不得写入目标盘：{pe}");
        assert!(pe.contains("[已脱敏]"));
        assert!(dest.join("advanced-report-attempt-2.txt").is_file());
        assert!(dest.join("dism-driver.log").is_file());
        assert!(!dest.join("payload.bin").exists());
        assert_eq!(files.len(), 3);
        // 系统端 collect_sources 能递归收集到 pe-stage。
        let sources = collect_sources(std::slice::from_ref(&dest), &[]);
        assert!(sources.iter().any(|s| s.label == "pe-20261225-1200.log"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn verify_detects_tampering() {
        let base = temp_dir("tamper");
        let f = base.join("x.log");
        std::fs::write(&f, b"hello").unwrap();
        let sha = sha256_bytes(b"hello");
        let af = ArchivedFile {
            target: f.to_string_lossy().to_string(),
            bytes: 5,
            sha256: sha,
        };
        verify_archived_files(std::slice::from_ref(&af)).unwrap();
        std::fs::write(&f, b"hellO").unwrap();
        assert!(verify_archived_files(&[af]).is_err());
        let _ = std::fs::remove_dir_all(base);
    }
}
