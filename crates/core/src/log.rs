//! 统一日志：全应用共用一个落盘通道。
//!
//! 设计约束（来自需求）：
//! - **全应用**记录：启动、磁盘/镜像扫描、下载、备份、PE 写入、部署准备、PE 内部署、每条外部命令
//! - **双写**：本机 `%LOCALAPPDATA%\Palingenesis\logs`（永久）+ `<存储分区>:\Palingenesis\logs`（跟盘走）
//! - **按天分文件**，单文件超过 4 MB 自动滚动成 `app-YYYYMMDD.1.log`，只保留最近 7 天
//! - 写日志失败绝不影响业务（所有 IO 错误都吞掉）
//!
//! 用法：
//! ```ignore
//! log::init();
//! log::info("scan", "发现 3 个镜像");
//! log::cmd("diskpart", &["/s", "x.txt"], 0, "…输出…");
//! ```

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// 单个日志文件上限（超过就滚动）。
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// 本机日志保留天数。
const KEEP_DAYS: i64 = 7;

#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Info => "INFO ",
            Level::Warn => "WARN ",
            Level::Error => "ERROR",
        }
    }
}

struct Sink {
    path: PathBuf,
    /// 固定文件名的 session sink（PE 本次运行日志）；普通按天 sink 为 None。
    session_file: Option<PathBuf>,
    file: Option<File>,
    day: String,
    /// 当前打开日志文件的长度缓存（含 BOM）。每行写入成功后按写入字节数递增，
    /// 不再每行对文件句柄调用 metadata()；滚动/写入失败时按句柄重新校准。
    len: u64,
}

impl Sink {
    fn new(dir: &Path) -> Self {
        Self {
            path: dir.to_path_buf(),
            session_file: None,
            file: None,
            day: String::new(),
            len: 0,
        }
    }

    fn new_session(file: PathBuf) -> Self {
        let path = file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            path,
            session_file: Some(file),
            file: None,
            day: "__session__".to_string(),
            len: 0,
        }
    }

    /// 打开当前日志文件；失败返回 false，下一次写入会再次尝试。
    /// 不能把「一次打开失败」钉死成整个进程/整天都不再记录——日志文件被编辑器短暂
    /// 占用、杀软扫描或目录刚刚创建时，恢复后必须能自动续写。
    fn ensure_open(&mut self) -> bool {
        if self.file.is_some() {
            return true;
        }
        if let Some(file) = &self.session_file {
            let _ = std::fs::create_dir_all(&self.path);
            match OpenOptions::new().create(true).append(true).open(file) {
                Ok(f) => {
                    self.len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    self.file = Some(f);
                    true
                }
                Err(_) => {
                    self.file = None;
                    self.len = 0;
                    false
                }
            }
        } else {
            match open_rotated(&self.path, &self.day) {
                Some((f, len)) => {
                    self.file = Some(f);
                    self.len = len;
                    true
                }
                None => {
                    self.file = None;
                    self.len = 0;
                    false
                }
            }
        }
    }

    /// 按天滚动 + 超 4 MB 滚动，然后写入一行。
    fn write(&mut self, day: &str, line: &str) {
        if self.day != day {
            self.day.clear();
            self.day.push_str(day);
            self.file = None;
            self.len = 0;
            // 跨天时按保留期清理（本机 / 存储分区镜像 / 旧部署目录都走这里）：
            // 长期运行时旧日志不会无限累积。session 文件固定 day，不进此分支。
            let _ = prune(&self.path, KEEP_DAYS);
        }
        self.write_current(line);
    }

    /// session 文件固定文件名：不做按天滚动、prune 或改名滚动，避免生成异常的 app-__session__.log。
    fn write_session(&mut self, line: &str) {
        self.write_current(line);
    }

    fn write_current(&mut self, line: &str) {
        if !self.ensure_open() {
            return;
        }
        // 普通按天文件超 4 MB 滚动到 .1；session 文件固定文件名，不滚动到 app-__session__.log。
        if self.session_file.is_none() && self.len > MAX_BYTES {
            self.file = None;
            self.len = 0;
            match open_rotated(&self.path, &self.day) {
                Some((f, len)) => {
                    self.file = Some(f);
                    self.len = len;
                }
                None => return,
            }
        }
        let mut failed = false;
        if let Some(f) = self.file.as_mut() {
            let ok =
                f.write_all(line.as_bytes()).is_ok() && f.write_all(b"\n").is_ok() && f.flush().is_ok();
            if ok {
                self.len = self.len.saturating_add(line.len() as u64 + 1);
            } else {
                failed = true;
            }
        }
        if failed {
            // 磁盘满/句柄失效：放开句柄，下一次写入重新打开并续写，而不是永久静默。
            self.file = None;
            self.len = 0;
        }
    }
}

/// 打开（或滚动后打开）`dir/app-YYYYMMDD.log`。
/// 返回文件句柄与该文件当前长度（新文件含刚写入的 3 字节 UTF-8 BOM）。
fn open_rotated(dir: &Path, day: &str) -> Option<(File, u64)> {
    let _ = std::fs::create_dir_all(dir);
    let base = format!("app-{day}");
    let mut idx = 0u32;
    loop {
        let name = if idx == 0 {
            format!("{base}.log")
        } else {
            format!("{base}.{idx}.log")
        };
        let p = dir.join(name);
        let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if len <= MAX_BYTES {
            let f = OpenOptions::new().create(true).append(true).open(&p).ok()?;
            if len == 0 {
                // 新建文件时写 UTF-8 BOM：记事本/其它编辑器都能正确识别中文
                let mut f2 = f;
                let bom_ok = f2
                    .write_all(&[0xEF, 0xBB, 0xBF])
                    .and_then(|_| f2.flush())
                    .is_ok();
                let actual = if bom_ok {
                    3
                } else {
                    f2.metadata().map(|m| m.len()).unwrap_or(0)
                };
                return Some((f2, actual));
            }
            return Some((f, len));
        }
        idx += 1;
        if idx > 999 {
            return None;
        }
    }
}

struct State {
    local_dir: PathBuf,
    local: Sink,
    mirror: Option<Sink>,
    session: Option<Sink>,
    /// 0 标准 · 1 详细 · 2 仅错误（设置页「日志级别」）
    verbosity: u8,
}

/// 详细程度：0 标准 / 1 详细（调试）/ 2 仅错误。
pub fn set_verbosity(v: u8) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = g.as_mut() {
        st.verbosity = v.min(2);
    }
}

pub fn verbosity() -> u8 {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().map(|s| s.verbosity).unwrap_or(0)
}

fn state() -> &'static Mutex<Option<State>> {
    static S: OnceLock<Mutex<Option<State>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// Cargo 测试进程（含 app 测试二进制链接进来的本 crate）不能污染用户真实日志目录。
/// 正常 exe 名为 `palingenesis.exe` / `postboot.exe`；cargo 测试进程为
/// `<crate>-<16位hash>.exe`。同时允许 `PALINGENESIS_LOG_DIR` 显式覆盖，便于隔离验证。
fn is_test_process() -> bool {
    if cfg!(test) {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some((name, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    matches!(name, "palingenesis" | "palingenesis_core" | "palingenesis_ui")
        && hash.len() >= 8
        && hash.chars().all(|c| c.is_ascii_hexdigit())
}

fn dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let ok = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&probe)
        .is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn local_log_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PALINGENESIS_LOG_DIR") {
        let dir = PathBuf::from(dir.trim());
        if !dir.as_os_str().is_empty() && dir_writable(&dir) {
            return dir;
        }
    }
    if is_test_process() {
        return std::env::temp_dir().join(format!(
            "palingenesis-test-logs-{}",
            std::process::id()
        ));
    }
    let primary = PathBuf::from(format!("{}logs", crate::data_dir()));
    if dir_writable(&primary) {
        return primary;
    }
    // 主目录（%LOCALAPPDATA%）不可写时退到 exe\logs / %TEMP%，保证日志系统不会静默丢失。
    let exe_logs = Path::new(&crate::exe_dir()).join("logs");
    if dir_writable(&exe_logs) {
        return exe_logs;
    }
    let temp_logs = std::env::temp_dir().join("Palingenesis").join("logs");
    if dir_writable(&temp_logs) {
        return temp_logs;
    }
    primary
}

/// 初始化（幂等）。创建本机日志目录并清理 7 天前的旧文件。
pub fn init() {
    let dir = local_log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let removed = prune(&dir, KEEP_DAYS);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(State {
            local: Sink::new(&dir),
            local_dir: dir,
            mirror: None,
            session: None,
            verbosity: 0,
        });
    }
    drop(g);
    if removed > 0 {
        info(
            "log",
            &format!("清理过期日志 {removed} 个（保留 {KEEP_DAYS} 天）"),
        );
    }
}

/// 本机日志目录（设置页/提示用）。
pub fn local_dir() -> String {
    local_log_dir().to_string_lossy().to_string()
}

/// 安装 panic 钩子：崩溃也留一条记录（随后照常走默认处理）。
pub fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let loc = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "?".to_string());
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "未知 panic".to_string()
            };
            error("panic", &format!("{msg} @ {loc}"));
            prev(info);
        }));
    });
}

/// 设置镜像目录（存储分区）。传 `None` 关闭。
///
/// 切换时立即创建目录并按保留期清理旧的 `app-YYYYMMDD*.log`，避免每个存储分区
/// 的日志目录随多次部署无限增长；真正的日志写入仍走统一 Sink（含 4 MB 滚动）。
pub fn set_mirror_dir(dir: Option<String>) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        // 启动早期也可能先设置镜像目录；先完成 init 再设置，别把配置静默丢掉。
        drop(g);
        init();
        g = state().lock().unwrap_or_else(|e| e.into_inner());
    }
    if let Some(st) = g.as_mut() {
        st.mirror = dir.map(|d| {
            let p = Path::new(&d);
            let _ = std::fs::create_dir_all(p);
            let _ = prune(p, KEEP_DAYS);
            Sink::new(p)
        });
    }
}

/// 本次运行专用的日志文件（PE 里用 `pe-YYYYMMDD-HHMM.log`，界面「查看完整日志」指向它）。
pub fn set_session_file(path: Option<String>) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = g.as_mut() {
        st.session = path.map(|p| {
            let p = PathBuf::from(&p);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut s = Sink::new_session(p);
            let _ = s.ensure_open();
            s
        });
    }
}

pub fn info(tag: &str, msg: &str) {
    // 级别过滤在 write 内、拿到状态锁之后做，避免每行先为 verbosity 再为写入各加一次锁。
    write(Level::Info, tag, msg);
}

pub fn warn(tag: &str, msg: &str) {
    write(Level::Warn, tag, msg);
}

pub fn error(tag: &str, msg: &str) {
    write(Level::Error, tag, msg);
}

/// 记一条外部命令：程序、参数、退出码、输出摘要。
/// - 成功：标准 6 行 / 详细 20 行；「仅错误」不记成功命令
/// - 失败：**任何档位都记**，且输出用 ERROR 级（否则"仅错误"档就拿不到真正的报错）
pub fn cmd(program: &str, args: &[&str], code: i32, output: &str) {
    let line = format!("{program} {} -> {code}", args.join(" "));
    let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    // 整条命令只加一次状态锁：先取档位快照，再按顺序写入所有行。
    let mut g = lock_state();
    let Some(st) = g.as_mut() else { return };
    let v = st.verbosity;
    // 详细模式多留一些输出（便于排障）；标准模式 6 行
    let head = if v >= 1 { 20 } else { 6 };

    if code == 0 {
        if v >= 2 {
            return; // 「仅错误」：成功命令不落盘
        }
        write_to_state(st, Level::Info, "cmd", &line);
        for ln in lines.iter().take(head) {
            write_to_state(st, Level::Info, "cmd.out", ln);
        }
        return;
    }

    // 失败：结论 + 原始输出（前 N + 末 6 行），全部按 ERROR 记
    write_to_state(st, Level::Error, "cmd", &line);
    for ln in lines.iter().take(head) {
        write_to_state(st, Level::Error, "cmd.out", ln);
    }
    if lines.len() > head {
        write_to_state(st, Level::Error, "cmd.out", "…");
        for ln in lines.iter().skip(lines.len().saturating_sub(6)) {
            write_to_state(st, Level::Error, "cmd.out", ln);
        }
    }
}

/// 取状态锁；未初始化时先 init 再重新取锁（与旧 write 的行为一致）。
fn lock_state() -> std::sync::MutexGuard<'static, Option<State>> {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        drop(g);
        init();
        g = state().lock().unwrap_or_else(|e| e.into_inner());
    }
    g
}

/// 格式化一行日志（纯函数，便于单测锁定格式/截断语义）。
fn format_line(
    level: Level,
    tag: &str,
    msg: &str,
    (y, mo, d, h, mi): (u16, u16, u16, u16, u16),
    now_ms: u128,
) -> (String, String) {
    // 单条过长（比如磁盘清单）截断，避免一条日志吃掉几 MB。
    // 用 char_indices 一次定位第 4001 个字符，避免先 count 再 take 两遍扫描。
    let msg = match msg.char_indices().nth(4000) {
        Some((idx, _)) => format!("{}…(截断)", &msg[..idx]),
        None => msg.to_string(),
    };
    (
        format!("{y:04}{mo:02}{d:02}"),
        format!(
            "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{:02}.{:03} [{}] [{}] {}",
            now_ms / 1000,
            now_ms % 1000,
            level.tag(),
            tag,
            msg
        ),
    )
}

/// 在已持有状态锁的前提下格式化并写入全部 sink。
fn write_to_state(st: &mut State, level: Level, tag: &str, msg: &str) {
    if matches!(level, Level::Info) && st.verbosity >= 2 {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() % 60_000)
        .unwrap_or(0);
    let (day, line) = format_line(level, tag, msg, crate::now_local(), now);
    st.local.write(&day, &line);
    if let Some(m) = st.mirror.as_mut() {
        m.write(&day, &line);
    }
    if let Some(s) = st.session.as_mut() {
        s.write_session(&line);
    }
    let _ = &st.local_dir;
}

fn write(level: Level, tag: &str, msg: &str) {
    let mut g = lock_state();
    if let Some(st) = g.as_mut() {
        write_to_state(st, level, tag, msg);
    }
}

/// 删除 `dir` 里超过 `days` 天的 `app-YYYYMMDD*.log`。
fn prune(dir: &Path, days: i64) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let cutoff = cutoff_index(today_index(), days);
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix("app-") else {
            continue;
        };
        let stamp: String = rest.chars().take(8).collect();
        if stamp.len() != 8 {
            continue;
        }
        if let Ok(d) = stamp.parse::<i64>() {
            if d < cutoff && std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
    }
    n
}

fn today_index() -> i64 {
    let (y, m, d, _, _) = crate::now_local();
    (y as i64) * 10000 + (m as i64) * 100 + d as i64
}

/// 公历日期 ↔ 自 1970-01-01 起的天数（Howard Hinnant 算法）。
/// 直接拿 `YYYYMMDD` 整数做减法会在跨月/跨年时得到 94/96 这种非法日期。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn cutoff_index(today: i64, days: i64) -> i64 {
    let (y, m, d) = (today / 10000, (today / 100) % 100, today % 100);
    let (y, m, d) = civil_from_days(days_from_civil(y, m, d) - days);
    y * 10000 + m * 100 + d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_name_increments() {
        let dir = std::env::temp_dir().join("palingenesis-log-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 造一个「已满」的当天文件
        let p = dir.join("app-20990101.log");
        std::fs::write(&p, vec![b'x'; (MAX_BYTES + 1) as usize]).unwrap();
        let f = open_rotated(&dir, "20990101");
        assert!(f.is_some());
        assert!(dir.join("app-20990101.1.log").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_line_format_and_truncation_are_stable() {
        let (day, line) = format_line(Level::Info, "tag", "hello", (2026, 1, 2, 3, 4), 56_006);
        assert_eq!(day, "20260102");
        assert_eq!(line, "2026-01-02 03:04:56.006 [INFO ] [tag] hello");
        let (_, warn) = format_line(Level::Warn, "t", "m", (2026, 12, 31, 23, 59), 0);
        assert_eq!(warn, "2026-12-31 23:59:00.000 [WARN ] [t] m");
        let (_, err) = format_line(Level::Error, "e", "m", (2026, 1, 1, 0, 0), 999);
        assert_eq!(err, "2026-01-01 00:00:00.999 [ERROR] [e] m");

        // 4000 个字符以内不截断；超过时保留前 4000 个字符（按字符而非字节）。
        let exact = "a".repeat(4000);
        let (_, line) = format_line(Level::Info, "t", &exact, (2026, 1, 1, 0, 0), 0);
        assert!(line.ends_with(&exact));
        assert!(!line.contains("…(截断)"));
        let long = "汉".repeat(4001);
        let (_, line) = format_line(Level::Info, "t", &long, (2026, 1, 1, 0, 0), 0);
        assert!(line.ends_with(&format!("{}…(截断)", "汉".repeat(4000))));
    }

    /// 长度缓存必须与实际文件长度一致，并在缓存长度超过 4 MB 时滚动到 .1；
    /// 新滚动文件只写一次 BOM，后续行继续追加。
    #[test]
    fn sink_caches_length_and_rolls_over_at_limit() {
        let dir =
            std::env::temp_dir().join(format!("palingenesis-log-sink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let day = "20990103";
        let p0 = dir.join(format!("app-{day}.log"));
        let p1 = dir.join(format!("app-{day}.1.log"));
        let mut sink = Sink::new(&dir);

        let big = "x".repeat(MAX_BYTES as usize + 1);
        sink.write(day, &big);
        assert!(p0.exists() && !p1.exists());
        assert!(sink.len > MAX_BYTES);
        assert_eq!(sink.len, std::fs::metadata(&p0).unwrap().len());

        // 下一次写入前根据缓存长度发现超限，滚动到 .1 并写 BOM。
        sink.write(day, "tail");
        assert!(p1.exists());
        let content = std::fs::read(&p1).unwrap();
        assert_eq!(&content[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(&content[3..], b"tail\n");
        assert_eq!(sink.len, std::fs::metadata(&p1).unwrap().len());

        // 追加不重复写 BOM，缓存继续准确递增。
        sink.write(day, "next");
        let content = std::fs::read(&p1).unwrap();
        assert_eq!(&content[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(&content[3..], b"tail\nnext\n");
        assert_eq!(sink.len, std::fs::metadata(&p1).unwrap().len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 首次打开失败（例如日志目录暂时不可建/被短暂占用）后，目录恢复时必须能自动续写，
    /// 不能把整个进程的日志永久静默。
    #[test]
    fn sink_retries_open_after_transient_failure() {
        let base = std::env::temp_dir().join(format!(
            "palingenesis-log-retry-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let blocked = base.join("blocked");
        std::fs::write(&blocked, b"file").unwrap();
        let day = "20990104";
        let mut sink = Sink::new(&blocked);
        sink.write(day, "lost");
        assert!(sink.file.is_none());

        std::fs::remove_file(&blocked).unwrap();
        std::fs::create_dir_all(&blocked).unwrap();
        sink.write(day, "recovered");
        let p = blocked.join(format!("app-{day}.log"));
        let content = std::fs::read(&p).unwrap();
        assert_eq!(&content[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(&content[3..], b"recovered\n");
        assert_eq!(sink.len, std::fs::metadata(&p).unwrap().len());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn session_sink_keeps_fixed_file_without_bogus_day_rotation() {
        let dir = std::env::temp_dir().join(format!(
            "palingenesis-log-session-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("pe-20990101-1200.log");
        let mut sink = Sink::new_session(p.clone());
        sink.write_session("first");
        sink.len = MAX_BYTES + 1;
        sink.write_session("second");
        assert_eq!(std::fs::read(&p).unwrap(), b"first\nsecond\n");
        assert!(!dir.join("app-__session__.log").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cutoff_rolls_over_month_and_year() {
        assert_eq!(cutoff_index(20260101, 7), 20251225);
        assert_eq!(cutoff_index(20260303, 7), 20260224);
        assert_eq!(cutoff_index(20240301, 7), 20240223);
        assert_eq!(cutoff_index(20260101, 0), 20260101);
    }

    #[test]
    fn prune_keeps_recent_and_removes_expired_mirror_logs() {
        let dir =
            std::env::temp_dir().join(format!("palingenesis-log-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (y, m, d, _, _) = crate::now_local();
        let today = (y as i64) * 10000 + (m as i64) * 100 + d as i64;
        let (oy, om, od) = {
            let z = days_from_civil(y as i64, m as i64, d as i64) - (KEEP_DAYS + 2);
            civil_from_days(z)
        };
        let old = dir.join(format!("app-{oy:04}{om:02}{od:02}.log"));
        let old_rot = dir.join(format!("app-{oy:04}{om:02}{od:02}.1.log"));
        let fresh = dir.join(format!("app-{today:04}.log"));
        let other = dir.join(format!("pe-{oy:04}{om:02}{od:02}-1200.log"));
        for p in [&old, &old_rot, &fresh, &other] {
            std::fs::write(p, b"x").unwrap();
        }
        assert_eq!(
            prune(&dir, KEEP_DAYS),
            2,
            "只清过期的 app-*.log（含滚动文件）"
        );
        assert!(!old.exists() && !old_rot.exists());
        assert!(fresh.exists(), "当天日志保留");
        assert!(other.exists(), "非 app- 命名的 session 日志不归这里管");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
