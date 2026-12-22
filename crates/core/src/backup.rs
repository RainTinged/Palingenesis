//! 真实系统备份引擎：调用 `wimlib-imagex.exe` 捕获 WIM，再算 SHA-256 并写 sidecar。
//!
//! 约束：
//! - 捕获在后台线程跑，进度用共享 `BkProgress` 回传，UI 的 timer 只负责轮询重绘。
//! - 取消用 `AtomicBool` + 子进程句柄；取消/失败会删掉半成品。
//! - 测试可用 `PAL_BK_SRC` 指定一个小目录，生产仍固定捕获 C:。
//! - 已有备份受保护：开始前发现目标/临时/校验文件已存在就拒绝运行；失败只清理本次
//!   创建的 `.part` 与本次写的 sidecar，绝不删除原本已存在的最终 WIM 或 sidecar。

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BkStage {
    Capture,
    Hash,
    Done,
    Failed,
}

#[derive(Clone, Debug)]
pub struct BkProgress {
    pub stage: BkStage,
    /// 捕获/哈希阶段各自的百分比。
    pub pct: f32,
    /// 捕获阶段已处理字节，哈希阶段已读取字节。
    pub written: u64,
    /// 捕获阶段源数据总量（wimlib 扫描结果）。
    pub total: u64,
    /// wimlib 这一阶段的进度是按整 GiB 报的（总量 ≥ 10 GB 时它只输出 `<N> GiB`），
    /// 此时 `written` 由百分比反推，否则用户看到的就是 1 GB 一跳。
    pub coarse: bool,
    /// 完成后的 WIM 实际字节数。
    pub size: u64,
    pub sha256: String,
    pub err: String,
}

impl Default for BkProgress {
    fn default() -> Self {
        Self {
            stage: BkStage::Capture,
            pct: 0.0,
            written: 0,
            total: 0,
            coarse: false,
            size: 0,
            sha256: String::new(),
            err: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BackupRequest {
    pub source: String,
    pub wim_path: String,
    pub image_name: String,
    /// 只有源是卷根（C:\）时才开 VSS 快照；测试目录不开。
    pub snapshot: bool,
}

#[derive(Clone, Debug)]
pub struct BackupResult {
    pub wim_path: String,
    pub size: u64,
    pub sha256: String,
}

/// `wimlib-imagex.exe` 路径：只查 exe 目录 / `Tools\` 及基于它的开发目录绝对路径。
/// 不再回退到当前目录相对路径或 PATH：提权进程不能去启动工作目录里的同名程序。
pub fn wimlib_exe() -> Option<String> {
    let mut cands: Vec<String> = Vec::new();
    if let Some(p) = crate::sibling_file("wimlib-imagex.exe") {
        cands.push(p.to_string_lossy().to_string());
    }
    let exe_dir = crate::exe_dir();
    for p in [
        format!("{exe_dir}wimlib-imagex.exe"),
        format!("{exe_dir}Tools\\wimlib-imagex.exe"),
        format!("{exe_dir}tools\\wimlib-imagex.exe"),
        format!("{exe_dir}..\\..\\vendor\\wimlib\\wimlib-imagex.exe"),
        format!("{exe_dir}vendor\\wimlib\\wimlib-imagex.exe"),
    ] {
        if !cands.contains(&p) {
            cands.push(p);
        }
    }
    // R-05：只信任内容哈希匹配的随包 wimlib-imagex，不再只按文件名路径信任。
    for p in cands {
        if !Path::new(&p).is_absolute() {
            continue;
        }
        let matches = crate::images::sha256_file(&p, None)
            .map(|got| got.eq_ignore_ascii_case(crate::WIMLIB_EXE_SHA256))
            .unwrap_or(false);
        if matches {
            return Some(p);
        }
        if Path::new(&p).is_file() {
            crate::log::warn(
                "wimlib",
                &format!("拒绝运行哈希不匹配的 wimlib-imagex.exe：{p}"),
            );
        }
    }
    None
}

/// 在后台线程调用。会一直更新 `live`，直到 Done / Failed；返回错误时也已写入 Failed。
pub fn run(
    req: BackupRequest,
    live: Arc<Mutex<BkProgress>>,
    cancel: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
) -> Result<BackupResult, String> {
    let mut attempt = AttemptFiles::default();
    let result = run_inner(&req, &live, &cancel, &child_slot, &mut attempt);
    match &result {
        Ok(r) => crate::log::info(
            "backup",
            &format!(
                "备份成功：{:.1} GB · sha256={} · {}",
                r.size as f64 / (1u64 << 30) as f64,
                r.sha256,
                r.wim_path
            ),
        ),
        Err(msg) => crate::log::error("backup", &format!("备份失败：{msg}")),
    }
    if let Err(msg) = &result {
        // 只清理本次运行触碰过的临时产物；最终 WIM 绝不在这里删除。
        attempt.cleanup(&req.wim_path);
        let mut p = live.lock().unwrap();
        p.stage = BkStage::Failed;
        p.err = msg.clone();
        p.pct = 0.0;
    }
    result
}

/// 本次备份已开始使用的临时产物归属。
///
/// 预检确认目标路径上原本没有 `.wim` / `.part` / `.sha256` 后才置位；
/// 失败/取消时只清这些属于本次运行的文件，已有备份与旧 sidecar 保持不动。
#[derive(Default)]
struct AttemptFiles {
    part: bool,
    sidecar: bool,
}

impl AttemptFiles {
    fn cleanup(&self, wim_path: &str) {
        if self.part {
            remove_file(&part_path(wim_path));
        }
        if self.sidecar {
            remove_file(&sidecar_path(wim_path));
        }
    }
}

/// 检查路径是否已存在：`NotFound` 才算不存在，其它错误按失败处理（不猜测、不覆盖）。
fn path_state(p: &str) -> Result<bool, String> {
    match std::fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("无法检查目标文件 {p}：{e}")),
    }
}

fn run_inner(
    req: &BackupRequest,
    live: &Arc<Mutex<BkProgress>>,
    cancel: &Arc<AtomicBool>,
    child_slot: &Arc<Mutex<Option<Child>>>,
    attempt: &mut AttemptFiles,
) -> Result<BackupResult, String> {
    let part = part_path(&req.wim_path);
    let sidecar = sidecar_path(&req.wim_path);
    // 已有成品备份、校验文件或同名 `.part`：一律拒绝运行，避免覆盖/误删旧备份。
    for p in [req.wim_path.as_str(), part.as_str(), sidecar.as_str()] {
        if path_state(p)? {
            return Err(format!("目标文件已存在，已保留原文件并取消本次备份：{p}"));
        }
    }
    let exe = wimlib_exe().ok_or_else(|| "wimlib-imagex.exe 不可用".to_string())?;
    if let Some(parent) = Path::new(&req.wim_path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
    }
    // 预检已确认 `.part` 原本不存在；从这里开始若失败，只清理由本次运行创建的 `.part`。
    attempt.part = true;

    {
        let mut p = live.lock().unwrap();
        p.stage = BkStage::Capture;
        p.pct = 0.0;
        p.written = 0;
        p.total = 0;
        p.coarse = false;
        p.err.clear();
    }

    let mut cmd = Command::new(&exe);
    crate::hide_console(&mut cmd);
    cmd.arg("capture")
        .arg(&req.source)
        .arg(&part)
        .arg(&req.image_name)
        .arg("--compress=LZX");
    if req.snapshot {
        cmd.arg("--snapshot");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 wimlib-imagex.exe 失败：{e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *child_slot.lock().unwrap() = Some(child);

    let out_live = live.clone();
    let out_thread = stdout.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        drain_progress(&mut pending, &out_live);
                    }
                }
            }
            // 最后一段没有换行的进度
            if !pending.is_empty() {
                let s = crate::decode_console(&pending);
                apply_progress_text(&s, &out_live);
            }
        })
    });

    let err_thread = stderr.map(|mut s| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        text.extend_from_slice(&buf[..n]);
                        if text.len() > 32 * 1024 {
                            let cut = text.len() - 32 * 1024;
                            text.drain(..cut);
                        }
                    }
                }
            }
            crate::decode_console(&text)
        })
    });

    // 轮询子进程；取消时同时杀进程，避免等退出才响应。
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            if let Some(c) = child_slot.lock().unwrap().as_mut() {
                let _ = c.kill();
            }
        }
        let poll = {
            let mut guard = child_slot.lock().unwrap();
            match guard.as_mut() {
                Some(c) => c.try_wait(),
                None => return Err("备份进程句柄丢失".to_string()),
            }
        };
        match poll {
            Ok(Some(st)) => break st,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("等待 wimlib-imagex.exe 失败：{e}")),
        }
    };
    child_slot.lock().unwrap().take();
    if let Some(t) = out_thread {
        let _ = t.join();
    }
    let err_text = err_thread.and_then(|t| t.join().ok()).unwrap_or_default();

    if cancel.load(Ordering::SeqCst) {
        return Err("已取消备份".to_string());
    }
    if !status.success() {
        let detail = last_error(&err_text)
            .unwrap_or_else(|| format!("wimlib-imagex 退出码 {}", status.code().unwrap_or(-1)));
        return Err(detail);
    }

    finalize_capture(req, live, cancel, attempt)
}

/// 捕获成功后：对本次 `.part` 算 SHA-256 → 不覆盖地改名到最终 WIM → 写 sidecar。
/// 失败时由 `run` 按 `attempt` 的归属清理临时产物，已有最终 WIM / sidecar 不受影响。
fn finalize_capture(
    req: &BackupRequest,
    live: &Arc<Mutex<BkProgress>>,
    cancel: &Arc<AtomicBool>,
    attempt: &mut AttemptFiles,
) -> Result<BackupResult, String> {
    let part = part_path(&req.wim_path);
    let sidecar = sidecar_path(&req.wim_path);
    // 先读一遍本次捕获的 `.part` 算 SHA-256，成功后再改名到最终路径；
    // 这样哈希失败/取消时最终路径不会出现本次半成品，也不会动到已有备份。
    let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    {
        let mut p = live.lock().unwrap();
        p.stage = BkStage::Hash;
        p.pct = 0.0;
        p.written = 0;
        p.total = size;
        p.coarse = false;
        p.size = size;
    }
    let sha256 = sha256_file(&part, live, cancel)?;
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消备份".to_string());
    }
    // 运行期间若最终 WIM / sidecar 被其它程序写入，拒绝覆盖并保留原文件。
    for p in [req.wim_path.as_str(), sidecar.as_str()] {
        if path_state(p)? {
            return Err(format!("保存 WIM 失败：目标文件已存在，已保留原文件：{p}"));
        }
    }
    rename_new(Path::new(&part), Path::new(&req.wim_path))
        .map_err(|e| format!("保存 WIM 失败：{e}"))?;
    // `.part` 已改名为最终 WIM：此后本次失败清理不再触碰它（也绝不删除已有备份）。
    attempt.part = false;
    // 预检已确认 sidecar 原本不存在；本次写失败时只清本次写的 sidecar。
    attempt.sidecar = true;
    let name = Path::new(&req.wim_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| req.image_name.clone());
    std::fs::write(&sidecar, format!("{sha256}  {name}\n"))
        .map_err(|e| format!("写入 SHA-256 校验文件失败：{e}"))?;
    {
        let mut p = live.lock().unwrap();
        p.stage = BkStage::Done;
        p.pct = 100.0;
        p.written = size;
        p.total = size;
        p.size = size;
        p.sha256 = sha256.clone();
    }
    Ok(BackupResult {
        wim_path: req.wim_path.clone(),
        size,
        sha256,
    })
}

/// 改名但不覆盖已有文件：目标已存在时返回错误。
#[cfg(windows)]
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let from_w = wide(from);
    let to_w = wide(to);
    // 不带 MOVEFILE_REPLACE_EXISTING：目标已存在时失败，绝不覆盖已有备份。
    unsafe {
        MoveFileExW(
            PCWSTR(from_w.as_ptr()),
            PCWSTR(to_w.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
        .map_err(|e| std::io::Error::other(e.message()))
    }
}

/// 非 Windows 仅用于编译/测试：同样拒绝覆盖已存在的目标。
#[cfg(not(windows))]
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "目标文件已存在",
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::rename(from, to)
}

fn part_path(wim: &str) -> String {
    format!("{wim}.part")
}

fn sidecar_path(wim: &str) -> String {
    format!("{wim}.sha256")
}

fn sha256_file(
    path: &str,
    live: &Arc<Mutex<BkProgress>>,
    cancel: &Arc<AtomicBool>,
) -> Result<String, String> {
    let mut f = open_sequential(path).map_err(|e| format!("打开 WIM 失败：{e}"))?;
    let mut hasher = Sha256::new();
    // 顺序读已经吃满磁盘带宽，缓冲再大也不会更快；16 MiB 只是让每轮 syscall 更少。
    let mut buf = vec![0u8; 16 * 1024 * 1024];
    let mut done = 0u64;
    let mut last = std::time::Instant::now();
    let mut first = true;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("已取消备份".to_string());
        }
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读取 WIM 失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        // 每读一块就抢一次进度锁太频繁（UI 线程会排队等）；按 100 ms 节流，
        // 百分比照旧是实时算的，界面看着仍然连续。
        if first || last.elapsed().as_millis() >= 100 {
            first = false;
            last = std::time::Instant::now();
            let mut p = live.lock().unwrap();
            p.written = done;
            p.pct = if p.total > 0 {
                ((done as f64 * 100.0) / p.total as f64) as f32
            } else {
                0.0
            };
        }
    }
    // 收尾：把进度补到 100%，免得写 sidecar 的那几毫秒里条子停在 99.x%。
    {
        let mut p = live.lock().unwrap();
        p.written = done;
        p.pct = 100.0;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// 顺序读打开（`FILE_FLAG_SEQUENTIAL_SCAN`），见 `crate::open_read_sequential`。
fn open_sequential(path: &str) -> std::io::Result<std::fs::File> {
    crate::open_read_sequential(path)
}

fn drain_progress(pending: &mut Vec<u8>, live: &Arc<Mutex<BkProgress>>) {
    loop {
        let pos = pending.iter().position(|b| *b == b'\r' || *b == b'\n');
        let Some(i) = pos else { break };
        let line = pending[..i].to_vec();
        pending.drain(..=i);
        let text = crate::decode_console(&line);
        apply_progress_text(&text, live);
    }
}

fn apply_progress_text(s: &str, live: &Arc<Mutex<BkProgress>>) {
    let pct = parse_pct(s);
    let pair = parse_size_pair(s);
    if pct.is_none() && pair.is_none() {
        return;
    }
    let mut p = live.lock().unwrap();
    if let Some((written, total)) = pair {
        p.written = written;
        p.total = total;
        // wimlib 的显示单位是按**总量**挑的：总量 ≥ 10 GB 时它只用整 GiB 输出
        // （"3 GiB of 16 GiB"），16 GB 的备份就只剩 16 个台阶，数字看着一卡一卡的。
        // 这种粒度下改用百分比反推已处理字节（1% 一个台阶，约 0.16 GB），细得多。
        p.coarse = total >= 10_000_000_000;
    }
    if let Some(pct) = pct {
        p.pct = pct;
    } else if p.total > 0 && p.written > 0 {
        p.pct = ((p.written as f64 * 100.0) / p.total as f64) as f32;
    }
    if p.coarse && p.total > 0 {
        // 只增不减：百分比偶有回退（多线程/重扫）时不把数字往回拽。
        let derived = (p.total as f64 * (p.pct as f64) / 100.0) as u64;
        p.written = p.written.max(derived).min(p.total);
    }
}

fn parse_pct(s: &str) -> Option<f32> {
    let i = s.find('%')?;
    let b = s.as_bytes();
    let mut start = i;
    while start > 0 {
        let c = b[start - 1];
        if c.is_ascii_digit() || c == b'.' {
            start -= 1;
        } else {
            break;
        }
    }
    if start == i {
        return None;
    }
    s[start..i].parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0))
}

fn parse_size_pair(s: &str) -> Option<(u64, u64)> {
    let of = s.find(" of ")?;
    let left = s[..of].rsplit(':').next().unwrap_or(&s[..of]);
    let written = first_size(left)?;
    let total = first_size(&s[of + 4..])?;
    Some((written, total))
}

fn first_size(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let start = b.iter().position(|c| c.is_ascii_digit())?;
    let mut end = start;
    while end < b.len() && b[end].is_ascii_digit() {
        end += 1;
    }
    let n: u64 = s[start..end].parse().ok()?;
    let unit = s[end..].trim_start();
    let mult = if unit.starts_with("GiB") {
        1u64 << 30
    } else if unit.starts_with("MiB") {
        1u64 << 20
    } else if unit.starts_with("KiB") {
        1u64 << 10
    } else {
        1
    };
    n.checked_mul(mult)
}

fn last_error(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .find(|l| l.contains("[ERROR]"))
        .map(|l| l.trim().trim_start_matches("[ERROR]").trim().to_string())
        .filter(|l| !l.is_empty())
        .or_else(|| {
            text.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
        })
}

fn remove_file(p: &str) {
    let _ = std::fs::remove_file(p);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// wimlib 对 ≥10 GB 的总量只输出整 GiB（"3 GiB of 16 GiB"），
    /// 解析后必须用百分比反推出更细的已处理字节，否则界面就是 1 GB 一跳。
    #[test]
    fn coarse_gib_progress_uses_percent() {
        let live = Arc::new(Mutex::new(BkProgress::default()));
        // 18% of 16 GiB ≈ 2.88 GiB，wimlib 截断后报的是 "2 GiB"。
        apply_progress_text("Archiving file data: 2 GiB of 16 GiB (18%) done", &live);
        let p = live.lock().unwrap();
        assert!(p.coarse);
        assert!((p.pct - 18.0).abs() < 0.01);
        assert_eq!(p.total, 16u64 << 30);
        assert_eq!(p.written, (p.total as f64 * 0.18) as u64);
        assert!(p.written > 2u64 << 30);
        let first = p.written;
        drop(p);
        // 百分比不变时不倒退
        apply_progress_text("Archiving file data: 2 GiB of 16 GiB (18%) done", &live);
        let p2 = live.lock().unwrap();
        assert!(p2.written >= first);
    }

    /// 总量小于 10 GB 时 wimlib 用 MiB/KiB 输出，按原值用即可（粒度已经够细）。
    #[test]
    fn small_mib_progress_keeps_exact_bytes() {
        let live = Arc::new(Mutex::new(BkProgress::default()));
        apply_progress_text("Archiving file data: 32 KiB of 1101 KiB (2%) done", &live);
        let p = live.lock().unwrap();
        assert!(!p.coarse);
        assert_eq!(p.written, 32 << 10);
        assert_eq!(p.total, 1101 << 10);
        assert!((p.pct - 2.0).abs() < 0.01);
    }

    fn temp_case(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pal-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 已有完整备份与 sidecar 时，`run` 预检直接拒绝，失败清理不得删除它们，也不能顺手删旧 `.part`。
    #[test]
    fn existing_backup_and_sidecar_survive_failed_run() {
        let dir = temp_case("existing");
        let wim = dir.join("backup.wim");
        let part = dir.join("backup.wim.part");
        let sidecar = dir.join("backup.wim.sha256");
        std::fs::write(&wim, b"old-complete-backup").unwrap();
        std::fs::write(&sidecar, b"old-checksum  backup.wim\n").unwrap();
        std::fs::write(&part, b"stale-part").unwrap();
        let req = BackupRequest {
            source: "Z:\\nope".into(),
            wim_path: wim.to_string_lossy().to_string(),
            image_name: "test".into(),
            snapshot: false,
        };
        let live = Arc::new(Mutex::new(BkProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        let err = run(req, live.clone(), cancel, child).unwrap_err();
        assert!(err.contains("目标文件已存在"), "{err}");
        assert_eq!(std::fs::read(&wim).unwrap(), b"old-complete-backup");
        assert_eq!(
            std::fs::read(&sidecar).unwrap(),
            b"old-checksum  backup.wim\n"
        );
        assert_eq!(std::fs::read(&part).unwrap(), b"stale-part");
        assert_eq!(live.lock().unwrap().stage, BkStage::Failed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 失败清理只删本次拥有的 `.part` / sidecar；最终 WIM 和旧 sidecar 一律保留。
    #[test]
    fn failed_attempt_cleanup_only_removes_own_artifacts() {
        let dir = temp_case("cleanup");
        let wim = dir.join("backup.wim");
        let wim_s = wim.to_string_lossy().to_string();
        let part = std::path::PathBuf::from(part_path(&wim_s));
        let sidecar = std::path::PathBuf::from(sidecar_path(&wim_s));
        std::fs::write(&wim, b"old-wim").unwrap();
        std::fs::write(&part, b"this-run-part").unwrap();
        std::fs::write(&sidecar, b"previous-sidecar").unwrap();

        // 本次只拥有 `.part`：旧 sidecar 与最终 WIM 都不动。
        AttemptFiles {
            part: true,
            sidecar: false,
        }
        .cleanup(&wim_s);
        assert!(!part.exists());
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"previous-sidecar");
        assert_eq!(std::fs::read(&wim).unwrap(), b"old-wim");

        // 本次写过 sidecar：只删本次的 `.part` 与 sidecar，仍绝不删除最终 WIM。
        std::fs::write(&part, b"new-part").unwrap();
        AttemptFiles {
            part: true,
            sidecar: true,
        }
        .cleanup(&wim_s);
        assert!(!part.exists());
        assert!(!sidecar.exists());
        assert_eq!(std::fs::read(&wim).unwrap(), b"old-wim");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 成功路径：对本次 `.part` 算 SHA-256，改名为最终 WIM 并写出正确 sidecar。
    #[test]
    fn finalize_capture_publishes_wim_and_sha256_sidecar() {
        let dir = temp_case("finalize-ok");
        let wim = dir.join("out.wim");
        let wim_s = wim.to_string_lossy().to_string();
        let part = part_path(&wim_s);
        let sidecar = sidecar_path(&wim_s);
        std::fs::write(&part, b"new-backup-payload").unwrap();
        let req = BackupRequest {
            source: "Z:\\nope".into(),
            wim_path: wim_s.clone(),
            image_name: "test".into(),
            snapshot: false,
        };
        let live = Arc::new(Mutex::new(BkProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut attempt = AttemptFiles {
            part: true,
            sidecar: false,
        };
        let r = finalize_capture(&req, &live, &cancel, &mut attempt).unwrap();
        let want = {
            let digest = Sha256::digest(b"new-backup-payload");
            let mut hex = String::new();
            for b in digest {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{b:02x}");
            }
            hex
        };
        assert_eq!(r.wim_path, wim_s);
        assert_eq!(r.size, 18);
        assert_eq!(r.sha256, want);
        assert_eq!(std::fs::read(&wim).unwrap(), b"new-backup-payload");
        assert!(!Path::new(&part).exists());
        assert_eq!(
            std::fs::read_to_string(&sidecar).unwrap(),
            format!("{want}  out.wim\n")
        );
        assert!(attempt.sidecar && !attempt.part);
        let p = live.lock().unwrap();
        assert_eq!(p.stage, BkStage::Done);
        assert_eq!(p.sha256, want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 最终 WIM 在本次运行期间出现（或一开始就有）时拒绝覆盖；后续清理也只删本次 `.part`。
    #[test]
    fn finalize_capture_refuses_to_overwrite_existing_wim() {
        let dir = temp_case("finalize-existing");
        let wim = dir.join("out.wim");
        let wim_s = wim.to_string_lossy().to_string();
        let part = part_path(&wim_s);
        let sidecar = sidecar_path(&wim_s);
        std::fs::write(&wim, b"old-wim").unwrap();
        std::fs::write(&part, b"new-wim").unwrap();
        let req = BackupRequest {
            source: "Z:\\nope".into(),
            wim_path: wim_s.clone(),
            image_name: "test".into(),
            snapshot: false,
        };
        let live = Arc::new(Mutex::new(BkProgress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut attempt = AttemptFiles {
            part: true,
            sidecar: false,
        };
        let err = finalize_capture(&req, &live, &cancel, &mut attempt).unwrap_err();
        assert!(err.contains("目标文件已存在"), "{err}");
        attempt.cleanup(&wim_s);
        assert_eq!(std::fs::read(&wim).unwrap(), b"old-wim");
        assert!(!Path::new(&part).exists());
        assert!(!Path::new(&sidecar).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 改名本身不覆盖已有目标（覆盖目标存在的最后一道保护）。
    #[test]
    fn rename_new_refuses_existing_destination() {
        let dir = temp_case("rename");
        let from = dir.join("new.part");
        let to = dir.join("old.wim");
        std::fs::write(&from, b"new-bytes").unwrap();
        std::fs::write(&to, b"old-bytes").unwrap();
        assert!(rename_new(&from, &to).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"old-bytes");
        assert_eq!(std::fs::read(&from).unwrap(), b"new-bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
