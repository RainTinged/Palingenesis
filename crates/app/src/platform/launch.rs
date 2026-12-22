//! 应用启动/平台辅助（标题栏按钮、管理权重启、启动上下文门禁、WorkerGuard）——由 main.rs 拆出。

use super::*;

/// 标题栏按钮（42×28，右缘起：关闭/最小化）。窗口固定尺寸，无最大化。
pub(crate) fn titlebar_buttons(t: &Theme, w: i32) -> [RECT; 2] {
    let bw = t.px(42);
    let bh = t.px(28);
    let top = (t.px(TITLEBAR_H) - bh) / 2;
    let right = w - t.px(5);
    [
        RECT {
            left: right - bw * 2,
            top,
            right: right - bw,
            bottom: top + bh,
        }, // min
        RECT {
            left: right - bw,
            top,
            right,
            bottom: top + bh,
        }, // close
    ]
}

/// A 段报告：逐条打印 + 落一份 report.txt（控制台编码不可靠时直接看文件）。
pub(crate) fn peboot_report(wim: &str, work: &str) {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "palingenesis.exe".to_string());
    let steps = palingenesis_core::peboot::stage_a(wim, work, &exe);
    let mut text = format!("wim  = {wim}\nwork = {work}\n\n");
    for s in &steps {
        text.push_str(&format!(
            "[{}] {}\n",
            if s.ok { "OK" } else { "FAIL" },
            s.name
        ));
        for line in s.detail.lines() {
            text.push_str(&format!("      {line}\n"));
        }
        text.push('\n');
    }
    let all = steps.iter().all(|s| s.ok);
    text.push_str(if all {
        "== A 段全部通过 ==\n"
    } else {
        "== A 段有失败项 ==\n"
    });
    let _ = std::fs::create_dir_all(work);
    let report = format!("{work}\\report.txt");
    let _ = std::fs::write(&report, text.as_bytes());
    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
    }
    print!("{text}");
    println!("report: {report}");
}

/// 用 ShellExecuteW("runas") 重新启动自己；成功返回 true（调用方应退出）。
pub(crate) fn relaunch_as_admin(args: &[String]) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut params = String::new();
    for a in args.iter().skip(1) {
        if !params.is_empty() {
            params.push(' ');
        }
        if a.contains(' ') || a.contains('\t') {
            params.push('"');
            params.push_str(a);
            params.push('"');
        } else {
            params.push_str(a);
        }
    }
    if !params.is_empty() {
        params.push(' ');
    }
    params.push_str("--elevated");
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let file = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    let p = wide(&params);
    let r = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(verb.as_ptr()),
            windows::core::PCWSTR(file.as_ptr()),
            windows::core::PCWSTR(p.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    r.0 as usize > 32
}

// ---------------------------------------------------------------- DPI（Win7 兼容）

/// 运行时从 user32 里按名字取函数。
///
/// Win7 的 user32 **没有** DPI 感知上下文这组 API（Win10 1607 才加）。只要代码里
/// 对它们有静态引用，Win7 的加载器就会在进 main 之前直接报
/// 「无法定位程序输入点 GetAwarenessFromDpiAwarenessContext 于 user32.dll」。
/// 所以这组调用统一走 GetProcAddress，取不到就回退到 Vista 就有的老 API。
pub(crate) unsafe fn user32_proc(name: &str) -> Option<unsafe extern "system" fn() -> isize> {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let cname = std::ffi::CString::new(name).ok()?;
    let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
    GetProcAddress(user32, windows::core::PCSTR(cname.as_ptr() as *const u8))
}

/// 设置进程 DPI 感知：优先 Per-Monitor V2（Win10 1703+），老系统退回系统级感知。
/// 返回 true 表示这次调用真的改变了设置。
pub(crate) unsafe fn set_dpi_awareness() -> bool {
    type SetCtx = unsafe extern "system" fn(isize) -> i32;
    // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4（升级失败会返回 0）
    if let Some(p) = user32_proc("SetProcessDpiAwarenessContext") {
        let f: SetCtx = std::mem::transmute_copy(&p);
        return f(-4) != 0;
    }
    // Win7 / Win8：没有上下文 API，至少把进程设成系统 DPI 感知
    windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware().as_bool()
}

/// 读当前 DPI 感知（只用于写日志，方便判断「发虚」是哪一层的问题）。
pub(crate) unsafe fn dpi_awareness_kind() -> &'static str {
    type GetThreadCtx = unsafe extern "system" fn() -> isize;
    type GetAwareness = unsafe extern "system" fn(isize) -> i32;
    if let (Some(g), Some(a)) = (
        user32_proc("GetThreadDpiAwarenessContext"),
        user32_proc("GetAwarenessFromDpiAwarenessContext"),
    ) {
        let get_ctx: GetThreadCtx = std::mem::transmute_copy(&g);
        let get_aware: GetAwareness = std::mem::transmute_copy(&a);
        return match get_aware(get_ctx()) {
            0 => "UNAWARE",
            1 => "SYSTEM_AWARE",
            2 => "PER_MONITOR",
            -1 => "INVALID",
            _ => "?",
        };
    }
    if windows::Win32::UI::WindowsAndMessaging::IsProcessDPIAware().as_bool() {
        "SYSTEM_AWARE（老系统，无上下文 API）"
    } else {
        "UNAWARE（老系统，无上下文 API）"
    }
}

/// Win32 宽字符串（以 NUL 结尾），动态文案用。
pub(crate) fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 下载 worker 退出守卫：正常返回 / panic 展开都会把对应 AtomicBool 清 0。
pub(crate) struct WorkerGuard(pub(crate) Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if let Some(w) = &self.0 {
            w.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// 解析真实启动上下文：
/// - `/pe-task` / `--pe-task` 只在真实 WinPE（MiniNT）中允许，否则拒绝（会真实写盘并重启）；
/// - `--pe` 只在真实 WinPE 或 debug 构建的 QA 视觉模拟中允许；
/// - debug + `PAL_PETASK_DEMO` 提供独立的 QA 入口（qa_sim=true，不写盘 / 不真实重启）。
///
/// 返回 (Ctx, 是否 QA 视觉模拟)。
pub(crate) fn decide_launch(
    args: &[String],
    winpe: bool,
    debug: bool,
    qa_pe_task: bool,
) -> Result<(Ctx, bool), String> {
    let pe_task = args.iter().any(|a| a == "/pe-task" || a == "--pe-task");
    let pe_flag = args.iter().any(|a| a == "--pe");
    if pe_task {
        if winpe {
            return Ok((Ctx::PeTask, false));
        }
        if debug && qa_pe_task {
            return Ok((Ctx::PeTask, true));
        }
        return Err(
            "拒绝执行 /pe-task：该参数会真实写入磁盘并重启，只能在真实 WinPE 中使用。".to_string(),
        );
    }
    if winpe {
        return Ok((Ctx::PeFresh, false));
    }
    if pe_flag {
        if debug {
            return Ok((Ctx::PeFresh, true));
        }
        return Err("拒绝在非 WinPE 环境使用 --pe：该模拟仅限 debug 构建的 QA 验收。".to_string());
    }
    Ok((Ctx::Desktop, false))
}
