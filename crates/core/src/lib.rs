//! Palingenesis 核心逻辑层：环境检测、任务模型、部署引擎接口。
//! 本 crate 不依赖任何 UI，桌面模式与 PE 模式共享。

pub mod backup;
pub mod bitlocker;
pub mod deploy;
pub mod dl;
pub mod drivers;
pub mod env;
pub mod escort;
pub mod hw;
pub mod images;
pub mod log;
pub mod log_archive;
pub mod mock;
pub mod options;
pub mod partition;
pub mod peboot;
pub mod postboot;
pub mod postboot_runtime;
pub mod target;
pub mod usb;
pub mod wim;

/// 软件实际所在目录（扫描根 = exe 所在目录，HANDOFF §4）。
///
/// P2-18：不再用固定 1024 缓冲。Windows 上路径可以超过 1024 个 UTF-16 单元，
/// GetModuleFileNameW 被截断时会返回缓冲区长度；这里按 260 → 512 → … → 65536
/// 逐步扩大重试，只有完整拿到路径后才截出目录。
pub fn exe_dir() -> String {
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut cap = 260usize;
    loop {
        let mut buf = vec![0u16; cap];
        let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
        if n == 0 {
            return ".\\".to_string();
        }
        if n < buf.len() || cap >= 65536 {
            let got = n.min(buf.len());
            let path = String::from_utf16_lossy(&buf[..got]);
            return match path.rfind('\\') {
                Some(i) => path[..=i].to_string(),
                None => ".\\".to_string(),
            };
        }
        cap = (cap.saturating_mul(2)).min(65536);
    }
}

/// 用户数据目录（%LOCALAPPDATA%\Palingenesis\；取不到时退回 exe 目录）。
pub fn data_dir() -> String {
    let dir = match std::env::var("LOCALAPPDATA") {
        Ok(b) if !b.trim().is_empty() => format!("{}\\Palingenesis\\", b.trim_end_matches('\\')),
        _ => exe_dir(),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// exe 所在盘符（如 "E:"）。
pub fn exe_drive() -> String {
    let d = exe_dir();
    if d.len() >= 2 && d.as_bytes()[1] == b':' {
        d[..2].to_string()
    } else {
        "C:".to_string()
    }
}

/// 当前进程是否提权（管理员）。
pub fn is_admin() -> bool {
    use windows::Win32::UI::Shell::IsUserAnAdmin;
    unsafe { IsUserAnAdmin().as_bool() }
}

/// 启用当前进程令牌里的一个特权（管理员令牌里默认是 disabled）。
///
/// P2-17：统一的实现，调用方必须先确认返回 \`Ok\` 再执行依赖该特权的动作。
/// \`AdjustTokenPrivileges\` 在“令牌未分配该特权”时也可能返回成功，必须同时检查 GetLastError。
#[cfg(windows)]
pub fn enable_privilege(name: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .map_err(|e| format!("打开进程令牌失败：{e}"))?;
        let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut luid = LUID::default();
        if let Err(e) = LookupPrivilegeValueW(
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR(w.as_ptr()),
            &mut luid,
        ) {
            let _ = CloseHandle(token);
            return Err(format!("查找特权 {name} 失败：{e}"));
        }
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let r = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        let last = GetLastError();
        let _ = CloseHandle(token);
        if let Err(e) = r {
            return Err(format!("启用特权 {name} 失败：{e}"));
        }
        if last != ERROR_SUCCESS {
            return Err(format!(
                "启用特权 {name} 失败：当前令牌没有该特权（{}）",
                last.0
            ));
        }
        Ok(())
    }
}

/// 一次启用多个特权；任意一个失败立即返回带特权名的 Err（fail closed）。
#[cfg(windows)]
pub fn enable_privileges(names: &[&str]) -> Result<(), String> {
    for name in names {
        enable_privilege(name)?;
    }
    Ok(())
}

/// 顺序读打开文件（Windows 上带 `FILE_FLAG_SEQUENTIAL_SCAN`）。
///
/// 校验大文件（WIM / ISO / ESD）就是从头读到尾。默认句柄的系统预读偏保守，
/// 给个顺序提示后读请求更成串，机械盘上尤其明显（少了很多来回寻道）。
pub fn open_read_sequential(path: &str) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        o.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
    }
    o.open(path)
}

/// 解码控制台输出。**不猜单一编码**：把 UTF-8 / UTF-16(LE/BE) / 若干代码页都试一遍，
/// 取「可读性分数」最高的结果 —— bcdedit 这类工具在不同机器上可能是 ANSI（GBK / 1252）、
/// OEM 页，也可能是 UTF-16，写死一种就会出现一屏豆腐块。
/// 最后统一做「终端垃圾清理」：去掉 NUL、ANSI 颜色序列、其它控制符。
/// 全部候选都不可读时返回空串（调用方只显示退出码与提示，不显示乱码）。
pub fn decode_console(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    // 有 BOM 就按 BOM 来，别猜
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let wide: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return sanitize(&String::from_utf16_lossy(&wide));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let wide: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return sanitize(&String::from_utf16_lossy(&wide));
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return sanitize(&String::from_utf8_lossy(&bytes[3..]));
    }
    // 纯 ASCII 不必尝试 UTF-16/多代码页；这条路径覆盖绝大多数命令输出。
    if bytes.is_ascii() {
        return sanitize(std::str::from_utf8(bytes).unwrap_or(""));
    }
    let mut best: (i32, String) = (i32::MIN, String::new());
    let mut take = |s: String, bonus: i32| {
        let sc = text_score(&s) + bonus;
        if sc > best.0 {
            best = (sc, s);
        }
    };
    // 先试代码页（ACP/OEM/中文常见页），无 BOM 的 UTF-16 放到后面。
    // 偶数长度的 GBK 文本按 UTF-16 解出来可能是同分的假汉字；先到先得会误选，
    // 所以只让 UTF-16 在分数严格更高时接管（take 只在 `>` 时替换）。
    let oem = unsafe { windows::Win32::Globalization::GetOEMCP() };
    let mut cps = vec![0u32, 936, 950, 1252, 437, 65001];
    if oem > 0 && !cps.contains(&oem) {
        cps.push(oem);
    }
    for cp in cps {
        if let Some(s) = decode_cp(bytes, cp) {
            take(s, 0);
        }
    }
    if bytes.len().is_multiple_of(2) {
        let units = bytes.as_chunks::<2>().0;
        let le: Vec<u16> = units.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let be: Vec<u16> = units.iter().map(|c| u16::from_be_bytes(*c)).collect();
        let mut best16: Option<(i32, String)> = None;
        for s in [String::from_utf16_lossy(&le), String::from_utf16_lossy(&be)] {
            let sc = text_score(&s);
            if best16.as_ref().is_none_or(|(best, _)| sc > *best) {
                best16 = Some((sc, s));
            }
        }
        // 仅当 UTF-16 明显优于代码页（至少 +3 分）才接管。GBK 偶长文本按
        // UTF-16 解时可能造出同分假汉字，末尾 CRLF 还会让假候选多一分；
        // 没有 BOM 时不能只凭“略高一点”改判。
        if let Some((sc, s)) = best16 {
            if sc > best.0.saturating_add(2) {
                best = (sc, s);
            }
        }
    }
    // 合法 UTF-8 的中文通常是 3 字节/字，而同一串按 GBK 解会变成更多同分汉字，
    // 不能用固定大加分硬选 UTF-8。先看它是否落在「GBK 被误当 UTF-8」常见的
    // 带音标拉丁/希腊/西里尔区；是的话按可读性比较，否则 UTF-8 直接胜出。
    if let Ok(s) = std::str::from_utf8(bytes) {
        let suspicious = s
            .chars()
            .any(|ch| matches!(ch as u32, 0x00C0..=0x02FF | 0x0370..=0x04FF));
        if !suspicious || text_score(s).saturating_mul(2) >= best.0 {
            return sanitize(s);
        }
    }
    if text_score(&best.1) <= 0 {
        return String::new();
    }
    sanitize(&best.1)
}

/// P2-02：日志/错误脱敏——把文本里出现的已知秘密原文替换成占位符。
/// 空秘密不处理（避免把空串替换成海量占位符）。调用方负责同时传入密码的转义形式。
pub fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, "[已隐藏]")
}

/// 清理终端输出里的「不可打印垃圾」：NUL、ANSI 转义（颜色/光标）、除 \t\n 外的控制符。
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                // CSI: ESC [ ... 末尾字母；其它 ESC x 两字符序列也一并吃掉
                if chars.peek() == Some(&'[') {
                    let _ = chars.next();
                    for n in chars.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                } else {
                    let _ = chars.next();
                }
            }
            '\u{0}' => {}
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out.trim_start_matches('\u{feff}').trim().to_string()
}

/// 可读性打分：中日韩/ASCII 加分，替换符、私用区、Latin-1 乱码、控制符扣分。
fn text_score(s: &str) -> i32 {
    let mut sc = 0;
    for ch in s.chars() {
        sc += match ch as u32 {
            0xFFFD => -12,
            0x00..=0x08 | 0x0B..=0x0C | 0x0E..=0x1F => -8,
            0x09 | 0x0A | 0x0D => 0,
            0x20..=0x7E => 2,
            0x3000..=0x303F => 2,
            // 韩文在无 BOM 启发式里容易被 GBK 的 UTF-16 误解码冒充；降权让
            // 真正的 CP936 中文在接近分时胜出（带 BOM 的韩文不受打分影响）。
            0x4E00..=0x9FFF | 0x3040..=0x30FF => 3,
            0xAC00..=0xD7AF => 1,
            0x00A0..=0x02FF => -4,
            0xD800..=0xFFFF => -10,
            _ => 1,
        };
    }
    sc
}

/// 按指定代码页解码（`0` = CP_ACP）。
fn decode_cp(bytes: &[u8], cp: u32) -> Option<String> {
    use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    let n = unsafe { MultiByteToWideChar(cp, flags, bytes, None) };
    if n <= 0 {
        return None;
    }
    let mut buf = vec![0u16; n as usize];
    let got = unsafe { MultiByteToWideChar(cp, flags, bytes, Some(&mut buf)) };
    if got <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..got as usize]))
}

/// 原始字节的十六进制（最多 48 字节），排查乱码时写进日志用。
pub fn hex_preview(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(48)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// System32 下工具的全路径（PE 里 PATH 不可靠，一律用绝对路径）。
pub fn system32(name: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    format!("{}\\System32\\{name}", root.trim_end_matches('\\'))
}

/// 部署要用的系统工具（只检查，不复制）。
///
/// 微软的系统工具不可再分发：本程序只「调用」系统目录里的那一份，
/// 绝不复制到程序目录、绝不随安装包分发。PE 自己的 `X:\Windows\System32`
/// 里这四个工具都是齐的，所以也没有复制的必要。
pub const REQUIRED_TOOLS: [&str; 5] = [
    "bcdedit.exe",
    "bcdboot.exe",
    "bootsect.exe",
    "diskpart.exe",
    "format.com",
];

/// R-05：随包 wimlib 私有二进制的固定 SHA-256；加载/启动前必须匹配。
pub(crate) const WIMLIB_DLL_SHA256: &str =
    "7ac29989299f434854b393662b7e4c5cb4e38e41ce56239ec6d3a2a4698edb2c";
pub(crate) const WIMLIB_EXE_SHA256: &str =
    "36a95dbfe6401365a733046596f467175cf510574bc00f905574a51a24a9e949";

/// 逐个确认部署工具可用（只读）。返回 (名字, 路径, 是否找到)。
/// 缺失的会记一条 WARN，界面上显示「缺失」，而不是等到部署时才悄悄失败。
pub fn check_tools() -> Vec<(String, String, bool)> {
    REQUIRED_TOOLS
        .iter()
        .map(|t| {
            let path = system32(t);
            let ok = std::path::Path::new(&path).is_file();
            if !ok {
                crate::log::warn("tool", &format!("系统缺少 {t}（{path}），部署会失败"));
            }
            ((*t).to_string(), path, ok)
        })
        .collect()
}

/// 解析外部工具路径：系统目录 → 同级/上级目录（用户自备的便携副本）。
/// 系统目录优先；都找不到时返回 system32 绝对路径让启动报错，绝不回退当前目录 / PATH。
pub fn resolve_tool(name: &str) -> String {
    if name.contains('\\') {
        return name.to_string();
    }
    let abs = system32(name);
    if std::path::Path::new(&abs).is_file() {
        return abs;
    }
    if let Some(p) = sibling_file(name) {
        return p.to_string_lossy().to_string();
    }
    abs
}

/// 在 exe 目录及其上 3 级里找同名附属文件；每一级先查根目录，再查 `Tools\`。
/// 发布包把随包工具收在 `Tools\` 里，旧包 / PE 内部仍可能把 DLL 放在 exe 旁边。
pub fn sibling_file(name: &str) -> Option<std::path::PathBuf> {
    let mut d = std::path::PathBuf::from(exe_dir().trim_end_matches('\\'));
    for _ in 0..4 {
        for p in [
            d.join(name),
            d.join("Tools").join(name),
            d.join("tools").join(name),
        ] {
            if p.is_file() {
                return Some(p);
            }
        }
        if !d.pop() {
            break;
        }
    }
    None
}

/// 随包驱动目录：exe 同级（或上几级）的 `Drivers\`，以 `manifest.json` 为准。
pub fn bundled_drivers_dir() -> Option<std::path::PathBuf> {
    let mut d = std::path::PathBuf::from(exe_dir().trim_end_matches('\\'));
    for _ in 0..8 {
        for name in ["Drivers", "drivers"] {
            let p = d.join(name);
            if p.join("manifest.json").is_file() {
                return Some(p);
            }
        }
        if !d.pop() {
            break;
        }
    }
    None
}

/// 隐藏子进程控制台窗口：wimlib / diskpart / bcdedit 一秒钟弹一个黑框太吵。
pub fn hide_console(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// 运行一个外部工具：统一解析输出、记日志、失败时生成可读错误。
/// 返回 `Ok(解码后的 stdout+stderr)`；退出码非零用 [`cmd_error`] 生成提示。
pub fn run_tool(program: &str, args: &[&str]) -> Result<String, String> {
    use std::process::Command;
    let exe = resolve_tool(program);
    let mut c = Command::new(&exe);
    hide_console(&mut c);
    let out = match c.args(args).output() {
        Ok(o) => o,
        Err(e) => {
            log::error("cmd", &format!("{program} 启动失败：{e}"));
            return Err(format!("启动 {program} 失败：{e}"));
        }
    };
    let stdout = decode_console(&out.stdout);
    let stderr = decode_console(&out.stderr);
    let text = format!("{stdout}{stderr}");
    let code = out.status.code().unwrap_or(-1);
    log::cmd(program, args, code, &text);
    if !out.status.success() {
        let mut raw = out.stdout.clone();
        raw.extend_from_slice(&out.stderr);
        return Err(cmd_error(program, args, code, &text, &raw));
    }
    Ok(text)
}

/// 子进程失败时的人话错误：命令 + 退出码 + 可读原因 + 处理提示 + 原始字节（供离线排查）。
/// 返回多行字符串；界面上把第一行当作结论，其余行进日志。
pub fn cmd_error(program: &str, args: &[&str], code: i32, text: &str, raw: &[u8]) -> String {
    let op: Vec<&str> = args.iter().take(3).copied().collect();
    let op = if op.is_empty() {
        String::new()
    } else {
        format!(" {}", op.join(" "))
    };
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    // bcdboot 这类工具失败时会先打一屏用法帮助，真正的错误在最后几行；
    // 优先挑「像错误的那一行」，挑不到才退回最后一行。
    let keys = [
        "拒绝访问",
        "系统找不到",
        "参数",
        "无效",
        "失败",
        "错误",
        "无法",
        "denied",
        "error",
        "invalid",
        "failed",
        "cannot",
        "not found",
    ];
    let picked = lines
        .iter()
        .rev()
        .find(|l| {
            let low = l.to_lowercase();
            keys.iter().any(|k| low.contains(k))
        })
        .or_else(|| lines.last());
    let mut reason = picked.map(|s| (*s).to_string()).unwrap_or_default();
    if reason.is_empty() {
        reason = "没有任何输出".to_string();
    }
    if reason.chars().count() > 160 {
        reason = reason.chars().take(160).collect::<String>() + "…";
    }
    let mut out = format!("{program}{op} 失败（退出码 {code}）：{reason}");
    if let Some(h) = hint_for(text, code) {
        out.push_str("\n提示：");
        out.push_str(h);
    }
    if !raw.is_empty() {
        out.push_str("\n原始输出：");
        out.push_str(&hex_preview(raw));
    }
    out
}

/// 按关键字给一句「该怎么办」；认不出就不给。
fn hint_for(text: &str, code: i32) -> Option<&'static str> {
    let t = text.to_lowercase();
    let has = |k: &str| t.contains(k);
    if has("拒绝访问") || has("access is denied") || (has("0x5") && has("denied")) {
        Some("进程没有管理员权限，或被安全软件拦截；请右键「以管理员身份运行」")
    } else if has("bitlocker") || has("加密") {
        Some("目标磁盘处于 BitLocker 加密状态；先在系统里解锁再试")
    } else if has("找不到指定的文件") || has("file not found") {
        Some("BCD 对象缺失或盘符无法解析；点「重新准备」，新版会自动改用自建 ramdisk 对象 / 设备路径写法")
    } else if has("找不到") || has("not found") || has("不存在") || has("element not found") {
        Some("BCD 里没有这个对象；点「撤销 PE 引导」清理残项后重试")
    } else if has("已存在") || has("already exists") {
        Some("同名引导项已存在；点「撤销 PE 引导」删掉后重试")
    } else if has("无法打开") || has("could not open") || has("正在使用") || has("in use") {
        Some("BCD 存储被占用（双系统 / BitLocker / 引导被锁定）；重启一次再试")
    } else if code == 87 {
        Some("参数无效：命令写法有问题（例如 bcdboot 的目标卷必须用 /s 指定）；请升级到最新版")
    } else if code == 1 {
        Some("命令被 Windows 拒绝：常见原因是缺少管理员权限或引导被安全软件锁定")
    } else {
        None
    }
}

/// 本地时间 `(年, 月, 日, 时, 分)`（兼容旧调用方：日志/部署文件名只用分钟精度）。
pub fn now_local() -> (u16, u16, u16, u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}

/// 本地时间完整精度 `(年, 月, 日, 时, 分, 秒, 毫秒)`（P2-18）。
/// 需要秒级排序/命名的调用方使用它；不改变旧 now_local 的签名，日志格式不受影响。
pub fn now_local_full() -> (u16, u16, u16, u16, u16, u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    (
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond,
        t.wMilliseconds,
    )
}

#[cfg(test)]
mod tests {
    use super::decode_console;

    #[test]
    fn now_local_full_reports_valid_subsecond_fields() {
        let (y, mo, d, h, mi, sec, ms) = super::now_local_full();
        assert!((2020..=9999).contains(&y), "year {y}");
        assert!((1..=12).contains(&mo), "month {mo}");
        assert!((1..=31).contains(&d), "day {d}");
        assert!(
            h < 24 && mi < 60 && sec < 60 && ms < 1000,
            "{h}:{mi}:{sec}.{ms}"
        );
        let (y2, mo2, d2, h2, mi2) = super::now_local();
        assert!(y2 >= y.saturating_sub(1) && mo2 <= 12 && d2 <= 31 && h2 < 24 && mi2 < 60);
    }

    #[test]
    fn enable_privileges_fails_closed_for_unknown_privilege() {
        // 不存在的特权名必须返回 Err（调用方据此在依赖动作前中止）；空列表是 Ok。
        assert!(super::enable_privileges(&[]).is_ok());
        let e = super::enable_privileges(&["SeNoSuchPrivilegePal96"]).unwrap_err();
        assert!(e.contains("SeNoSuchPrivilegePal96"), "{e}");
    }

    #[test]
    fn resolve_tool_never_falls_back_to_a_bare_name() {
        let p = super::resolve_tool("palingenesis-no-such-tool-12345.exe");
        assert!(
            std::path::Path::new(&p).is_absolute(),
            "must be absolute: {p}"
        );
        assert!(
            p.to_ascii_lowercase().contains("\\system32\\"),
            "unexpected: {p}"
        );
    }

    #[test]
    fn bundled_tool_lookups_only_return_absolute_paths() {
        if let Some(p) = crate::backup::wimlib_exe() {
            assert!(std::path::Path::new(&p).is_absolute(), "wimlib: {p}");
        }
        if let Some(p) = crate::dl::exe_path() {
            assert!(p.is_absolute(), "aria2: {}", p.display());
        }
    }

    #[test]
    fn bundled_wimlib_hashes_match_pins() {
        // vendor 里的 wimlib 一换，加载白名单必须同步更新；否则运行时会被拒绝加载。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/wimlib");
        for (name, want) in [
            ("libwim-15.dll", super::WIMLIB_DLL_SHA256),
            ("wimlib-imagex.exe", super::WIMLIB_EXE_SHA256),
        ] {
            let path = dir.join(name);
            let got = crate::images::sha256_file(&path.to_string_lossy(), None)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                got.eq_ignore_ascii_case(want),
                "{} 的 SHA-256 与加载白名单不一致：got={got} want={want}",
                path.display()
            );
        }
    }
    #[test]
    fn decodes_gbk_console_output() {
        // bcdedit 在中文 Windows 上输出的是 GBK：「拒绝访问。」
        let gbk = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA, 0xA1, 0xA3];
        assert_eq!(decode_console(&gbk), "拒绝访问。");
    }

    #[test]
    fn decodes_utf8_console_output() {
        assert_eq!(decode_console("已就绪".as_bytes()), "已就绪");
    }

    #[test]
    fn decodes_utf16_console_output() {
        let mut b = Vec::new();
        for u in "拒绝访问。".encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_console(&b), "拒绝访问。");
    }

    #[test]
    fn decodes_utf16be_with_bom() {
        let mut b = vec![0xFE, 0xFF];
        for u in "拒绝访问。".encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_console(&b), "拒绝访问。");
    }

    #[test]
    fn strips_ansi_and_nul() {
        // 终端彩色序列 + NUL：日志里不能出现
        let raw = b"\x1b[31mAccess is denied.\x1b[0m\0\r\n";
        assert_eq!(decode_console(raw), "Access is denied.");
    }

    #[test]
    fn ascii_passes_through() {
        let raw = b"Applying image 1 (0/1) 37% done\r\n";
        assert_eq!(decode_console(raw), "Applying image 1 (0/1) 37% done");
    }

    #[test]
    fn mixed_gbk_and_ascii_lines() {
        // 中文 Windows 的工具常见：英文命令名 + GBK 中文
        let mut raw = b"DiskPart ".to_vec();
        raw.extend_from_slice(&[0xD2, 0xD1, 0xB3, 0xC9, 0xB9, 0xA6]); // 已成功
        let out = decode_console(&raw);
        assert!(out.starts_with("DiskPart "), "{out}");
        assert!(out.contains("已成功"), "{out}");
    }

    #[test]
    fn gbk_bytes_never_decoded_as_utf16() {
        // 之前的零字节启发式会让 GBK 走到 UTF-16 分支，界面上一屏豆腐块
        let gbk = [
            0xB4, 0xE6, 0xB4, 0xA2, 0xB5, 0xBC, 0xB3, 0xF6, 0xB2, 0xD9, 0xD7, 0xF7, 0xA1, 0xA3,
            0x0D, 0x0A, 0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA, 0xA1, 0xA3, 0x0D, 0x0A,
        ];
        let out = decode_console(&gbk);
        assert!(out.contains("拒绝访问"), "实际解码：{out}");
        assert!(!out.contains('\u{FFFD}'));
    }

    #[test]
    fn cmd_error_reports_reason_and_hint() {
        let gbk = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA, 0xA1, 0xA3];
        let t = decode_console(&gbk);
        let e = super::cmd_error("bcdedit.exe", &["/set", "{ramdiskoptions}"], 1, &t, &gbk);
        let mut it = e.lines();
        let first = it.next().unwrap_or_default();
        assert!(first.contains("拒绝访问"), "{first}");
        assert!(first.contains("/set"), "{first}");
        let rest: Vec<&str> = it.collect();
        assert!(rest.iter().any(|l| l.contains("提示：")), "{rest:?}");
        assert!(rest.iter().any(|l| l.contains("原始输出：")), "{rest:?}");
    }

    #[test]
    fn cmd_error_without_output_still_readable() {
        let e = super::cmd_error("bcdedit.exe", &["/create"], 1, "", &[]);
        assert!(e.contains("没有任何输出"), "{e}");
        assert!(!e.contains('\u{FFFD}'));
    }

    #[test]
    fn hint_prefers_specific_file_not_found() {
        let e = super::cmd_error(
            "bcdedit.exe",
            &["/set", "{ramdiskoptions}"],
            1,
            "尝试引用指定项时出错。\n系统找不到指定的文件。",
            &[],
        );
        assert!(e.contains("自建 ramdisk 对象"), "{e}");
    }

    #[test]
    fn undecodable_bytes_give_empty_string() {
        // 全是无效字节 → 宁可空串，也不把豆腐块显示给用户
        let junk = [0xFFu8, 0xFF, 0xFF, 0xFF];
        let out = decode_console(&junk);
        assert!(out.is_empty() || out.is_ascii());
    }

    #[test]
    fn even_length_gbk_beats_tied_utf16_guess() {
        // 直接写 GBK 字节表，避免测试依赖本机代码页。这些样例按 UTF-16BE 解出来时
        // 分数与 CP936 相同或更高，旧实现会稳定地选成韩文/希腊字母。
        let cases: [(&str, &[u8]); 8] = [
            ("完成", &[0xCD, 0xEA, 0xB3, 0xC9]),
            ("成功", &[0xB3, 0xC9, 0xB9, 0xA6]),
            ("错误", &[0xB4, 0xED, 0xCE, 0xF3]),
            ("正在", &[0xD5, 0xFD, 0xD4, 0xDA]),
            ("打开", &[0xB4, 0xF2, 0xBF, 0xAA]),
            ("查看", &[0xB2, 0xE9, 0xBF, 0xB4]),
            ("已成功", &[0xD2, 0xD1, 0xB3, 0xC9, 0xB9, 0xA6]),
            ("系统", &[0xCF, 0xB5, 0xCD, 0xB3]),
        ];
        for (want, raw) in cases {
            assert_eq!(decode_console(raw), want, "raw={raw:02X?}");
        }
        let mut with_crlf = b"\xCD\xEA\xB3\xC9".to_vec();
        with_crlf.extend_from_slice(b"\r\n");
        assert_eq!(decode_console(&with_crlf), "完成");
    }

    #[test]
    fn valid_utf8_chinese_is_not_demoted_to_gbk() {
        for text in ["完成", "系统", "已成功", "磁盘分区 · 就绪"] {
            assert_eq!(decode_console(text.as_bytes()), text);
        }
    }

    #[test]
    fn no_bom_utf16_still_decodes_when_strictly_better() {
        for text in ["完成", "拒绝访问。"] {
            let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            assert_eq!(decode_console(&le), text);
            assert_eq!(decode_console(&be), text);
        }
    }
}
