//! Palingenesis 应用入口：Win32 平台层 + 应用壳。
//!
//! 已完成：
//! - 内嵌 manifest：PerMonitorV2 DPI（Win7 回退 system aware）；release 要求管理员
//! - 自绘标题栏 36px（CONTROL-SPEC §14）：拖动/最小化/最大化/关闭，Win11 系统圆角
//! - 六功能页 + 五步向导 + PE 续跑屏；硬件 / 镜像扫描 / 下载 / 备份 / PE 写入 / 部署均为真实实现
//! - 内容区滚动、双缓冲、hover/pressed/focused/disabled、Tab 焦点循环
//! - 定时器：下载进度、备份、PE 写入、`ISO\` 目录变化检测、部署与 PE 获取进度
//! - Win8+/Win10+ API 一律 GetProcAddress 动态加载，保持 Win7 导入表干净

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod brand;
#[cfg(debug_assertions)]
mod debug_hooks;
mod format;
mod hardware;
mod screens;
mod sem;
mod state;

use palingenesis_core::mock::Ctx;
use palingenesis_ui::canvas::Canvas;
use palingenesis_ui::icons;
use palingenesis_ui::theme::{self, Theme, W_BODY, W_STRONG};
use state::{Action, AppState, ElemKind, PAGES, PAGE_INSTALL, PAGE_PEWRITE};
use windows::core::{s, w};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog, ShellExecuteW,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

mod postboot_ui;

mod platform;
use platform::*;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
/// 当前界面显示的版本号：基础版本来自 Cargo.toml，后缀标明这是预览测试版。
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 带 v 前缀的版本标签（设置页 / 更新提示 / 侧栏）。
pub const APP_VERSION_TAG: &str = concat!("v", env!("CARGO_PKG_VERSION"));
/// 硬件探测线程完成（lparam = Box<hw::Snapshot> 裸指针）。
const WM_APP_HW: u32 = 0x8001;
/// 增量扫描：每探完一个镜像（lparam = Box<ImageSource>，wparam = 扫描代号）
const WM_APP_IMAGE_ONE: u32 = 0x8007;
/// 增量扫描结束（wparam = 扫描代号）
const WM_APP_IMAGES_DONE: u32 = 0x8008;
/// 「浏览…」/拖放：一批镜像探测完（lparam = Box<(页面, Vec<ImageSource>)>）
const WM_APP_PICK_MANY: u32 = 0x8009;
const WM_APP_PE_IMAGES: u32 = 0x8004;
/// 选完下载保存目录（lparam = Box<String> 裸指针）。
const WM_APP_SAVE_DIR: u32 = 0x8005;
const WM_APP_BK_DIR: u32 = 0x8006;
/// 选完镜像扫描目录（lparam = Box<String> 裸指针）。
const WM_APP_SCAN_DIR: u32 = 0x800A;
/// 制作启动盘：选完本地 PE 镜像（lparam = Box<String> 裸指针）。
const WM_APP_PE_ISO: u32 = 0x800B;
/// 高级选项：选完 F5 驱动目录（lparam = Box<String> 裸指针）。
const WM_APP_DRIVER_DIR: u32 = 0x800C;
/// 高级选项：选完 .reg 文件列表（lparam = Box<Vec<String>> 裸指针）。
const WM_APP_REG_FILES: u32 = 0x800D;
/// 高级选项：选完钩子命令文件（wparam = 钩子 id，lparam = Box<String> 裸指针）。
const WM_APP_HOOK_FILE: u32 = 0x800E;
/// 设置页：选完注册表备份目录（lparam = Box<String> 裸指针）。
const WM_APP_REG_BK_DIR: u32 = 0x800F;
/// 第 3 步 PE 获取：选完本地 PE 镜像（lparam = Box<String> 裸指针）。
const WM_APP_PEGET_PICK: u32 = 0x8010;
/// 更新检查完成（lparam = Box<platform::update::UpdateNotice> 裸指针）。
const WM_APP_UPDATE_DONE: u32 = 0x8011;
/// 工具箱 · BitLocker 凭证弹窗：选完 .bek 外部密钥文件（lparam = Box<String> 裸指针，null=取消）。
const WM_APP_BL_BEK: u32 = 0x8012;
const BASE_WIDTH: i32 = 1000;
const BASE_HEIGHT: i32 = 680;
const TITLEBAR_H: i32 = 36;

fn main() {
    // 强制 Per-Monitor V2 感知。manifest 万一没生效（老系统 / 被剥离），
    // 125% 缩放下 Windows 会把整个窗口当位图拉伸：全窗发虚、字形走样。
    //
    // 注意：这里**不能**直接调用 windows crate 里的 SetProcessDpiAwarenessContext ——
    // 它是 Win10 1607 才有的入口，静态导入会让 Win7 在加载阶段就弹
    // 「无法定位程序输入点 GetAwarenessFromDpiAwarenessContext 于 user32.dll」。
    // 所以统一走运行时解析，老系统回退到 Vista 就有的 SetProcessDPIAware。
    let dpi_aware_set = unsafe { set_dpi_awareness() };

    let args: Vec<String> = std::env::args().collect();
    // 更新助手模式：新版 exe 在 staging 中启动，等待旧进程退出后完成替换。
    if args.get(1).map(String::as_str) == Some("--apply-update") {
        std::process::exit(platform::update::apply_update_from_args());
    }
    // 新版更新助手：独立窗口显示解压 / 备份 / 替换进度，再启动新版。
    if args.get(1).map(String::as_str) == Some("--apply-update-ui") {
        std::process::exit(platform::update::run_update_helper_ui());
    }
    // 进入新系统后的 SYSTEM 收尾 worker（由一次性 SYSTEM 计划任务触发）。
    if args.get(1).map(String::as_str) == Some("--worker") {
        std::process::exit(palingenesis_core::postboot_runtime::worker_main());
    }
    // 非特权通知条 UI（由 SYSTEM worker 注入当前交互用户会话启动）。
    if args.get(1).map(String::as_str) == Some("--postboot-ui") {
        std::process::exit(postboot_ui::run_postboot_ui());
    }
    // 交互用户会话内探针：确认任务栏 Shell_TrayWnd 已创建（OOBE/首次登录动画结束后才 exit 0）。
    if args.get(1).map(String::as_str) == Some("--postboot-shell-probe") {
        std::process::exit(palingenesis_core::postboot_runtime::run_shell_probe());
    }
    // 真实环境由 MiniNT 检测决定；--pe / --pe-task 不再是绕过门禁的演示开关。
    let winpe = palingenesis_core::env::is_winpe();
    #[cfg(debug_assertions)]
    let qa_pe_task = std::env::var_os("PAL_PETASK_DEMO").is_some();
    #[cfg(not(debug_assertions))]
    let qa_pe_task = false;
    let (ctx, qa_sim) = match decide_launch(&args, winpe, cfg!(debug_assertions), qa_pe_task) {
        Ok(v) => v,
        Err(msg) => {
            palingenesis_core::log::error("app", &msg);
            let text = wide_null(&msg);
            unsafe {
                let _ = MessageBoxW(
                    None,
                    windows::core::PCWSTR(text.as_ptr()),
                    w!("Palingenesis"),
                    MB_OK | MB_ICONERROR,
                );
            }
            return;
        }
    };

    // 桌面版必须以管理员运行：不是就自己提权一次（带上 --elevated 防止循环）
    if ctx == Ctx::Desktop
        && !args.iter().any(|a| a == "--elevated")
        && !palingenesis_core::is_admin()
    {
        // 提权前的父进程也先落一条日志：即使随后退出，当前用户的日志里也能看到这次启动。
        palingenesis_core::log::init();
        palingenesis_core::log::info("app", "当前非管理员，正在请求以管理员身份重新启动");
        if relaunch_as_admin(&args) {
            return;
        }
        palingenesis_core::log::error("app", "自动提权失败（UAC 被拒或不可用），以只读模式继续");
        unsafe {
            MessageBoxW(
                None,
                w!("需要管理员权限才能读取磁盘、注册 PE 引导。\n请右键 palingenesis.exe →「以管理员身份运行」。"),
                w!("Palingenesis"),
                MB_OK | MB_ICONWARNING,
            );
        }
    }

    // 检查部署要用的系统工具（bcdedit / bcdboot / diskpart / format）是否齐全。
    // 只读检查：这些是微软系统文件，不可再分发，所以一律调用 System32 里那一份，
    // 不复制到程序目录、不随安装包分发（见 UI-DESIGN-HANDOFF §17.35）。
    palingenesis_core::log::init();
    palingenesis_core::log::install_panic_hook();
    palingenesis_core::log::info(
        "log",
        &format!("目录 = {}", palingenesis_core::log::local_dir()),
    );
    palingenesis_core::log::info(
        "app",
        &format!(
            "启动 v{} · ctx={} · 管理员={} · WinPE={}",
            APP_VERSION,
            if ctx == Ctx::Desktop {
                "Desktop"
            } else if ctx == Ctx::PeTask {
                "PeTask"
            } else {
                "PeFresh"
            },
            palingenesis_core::is_admin(),
            palingenesis_core::env::is_winpe()
        ),
    );
    // 进入新系统后的兜底：若 PE 预置的 SYSTEM 引导失败（bootstrap-failed.txt），
    // 首次管理员登录时重试注册一次（非管理员走 runas 请求 UAC，绝不绕过）。
    if ctx == Ctx::Desktop {
        let _ = palingenesis_core::postboot_runtime::retry_bootstrap_if_needed();
    }
    // F5：启动即确保默认用户驱动目录存在（空目录不会自动启用）。
    let _ = palingenesis_core::drivers::ensure_user_driver_dirs();
    // 部署工具只做只读检查：缺失时 check_tools() 自己记 WARN（见 UI-DESIGN-HANDOFF §17.35）。
    // 不再打印路径——工具一律从 System32 调用，没有需要现场确认的「自带副本」了。
    palingenesis_core::check_tools();
    {
        let aware = unsafe { dpi_awareness_kind() };
        palingenesis_core::log::info(
            "app",
            &format!(
                "DPI 感知 = {aware}（启动时强制设置={}）",
                if dpi_aware_set {
                    "是，此前未设置"
                } else {
                    "否，已由 manifest 设置"
                }
            ),
        );
    }
    if let Some(d) = palingenesis_ui::text::engine().diag() {
        palingenesis_core::log::info("font", &d);
    }

    // 调试：--wim-extract <wim> <index> <dir> 用库回调解压（验证进度来源）
    if let Some(pos) = args.iter().position(|a| a == "--wim-extract") {
        let wim = args.get(pos + 1).cloned().unwrap_or_default();
        let idx: u32 = args.get(pos + 2).and_then(|s| s.parse().ok()).unwrap_or(1);
        let dir = args.get(pos + 3).cloned().unwrap_or_default();
        if wim.is_empty() || dir.is_empty() {
            println!("usage: --wim-extract <wim> <index> <dir>");
            return;
        }
        let mut n = 0;
        let mut dump = String::new();
        let total = palingenesis_core::wim::probe(&wim)
            .ok()
            .and_then(|f| f.images.into_iter().find(|i| i.index == idx))
            .and_then(|i| i.bytes)
            .unwrap_or(0);
        let r = palingenesis_core::wim::extract_image_counted(
            &wim,
            idx,
            &dir,
            total,
            |pct, done, t| {
                n += 1;
                dump.push_str(&format!("pct={pct:.1}% {done}/{t}\n"));
            },
        );
        dump.push_str(&format!("result = {r:?} callbacks={n} total={total}\n"));
        if let Some(path) = args.get(pos + 4) {
            let _ = std::fs::write(path, &dump);
        } else {
            print!("{dump}");
        }
        return;
    }

    // 调试：--hw-dump 打印一次硬件探测结果（文本，便于与 Get-Disk 对照）。
    if let Some(pos) = args.iter().position(|a| a == "--hw-dump") {
        let text = palingenesis_core::hw::probe().dump();
        match args.get(pos + 1).filter(|s| !s.starts_with("--")) {
            // 便于在管理员终端之外取结果（提权后写文件）
            Some(path) => {
                if let Err(e) = std::fs::write(path, text.as_bytes()) {
                    eprintln!("write {path} failed: {e}");
                }
            }
            None => {
                // 控制台按 UTF-8 输出，避免中文诊断信息乱码
                unsafe {
                    let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
                }
                print!("{text}");
            }
        }
        return;
    }

    // 调试：--wim-dump [文件或目录] 读 WIM/ESD 元数据（验证 wimlib 接入）。
    if let Some(pos) = args.iter().position(|a| a == "--wim-dump") {
        let mut text = format!(
            "wimlib available={} version={:?}\n",
            palingenesis_core::wim::available(),
            palingenesis_core::wim::version()
        );
        if let Some(p) = args.get(pos + 1).filter(|s| !s.starts_with("--")) {
            let path = std::path::Path::new(p);
            if path.is_dir() {
                let list = palingenesis_core::wim::scan(p);
                if list.is_empty() {
                    text.push_str(&format!("{p}: 目录下没有 .wim / .esd / .swm\n"));
                }
                for (file, r) in list {
                    match r {
                        Ok(w) => text.push_str(&w.dump()),
                        Err(e) => text.push_str(&format!("{file}: ERR {e}\n")),
                    }
                }
            } else {
                match palingenesis_core::wim::probe(p) {
                    Ok(w) => text.push_str(&w.dump()),
                    Err(e) => text.push_str(&format!("{p}: ERR {e}\n")),
                }
            }
        }
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        print!("{text}");
        return;
    }

    // 调试：--img-scan [目录] 扫描镜像目录（默认 <exe>\ISO\），打印每条结果。
    if let Some(pos) = args.iter().position(|a| a == "--img-scan") {
        let root = args
            .get(pos + 1)
            .filter(|s| !s.starts_with("--"))
            .cloned()
            .unwrap_or_else(palingenesis_core::images::default_root);
        let list = palingenesis_core::images::scan(&root);
        let mut text = format!("scan {root}\n  found={}\n", list.len());
        for s in list {
            text.push_str(&format!(
                "  [{}] {}  {}  imgs={} err={:?}\n",
                s.kind.map(|k| k.label()).unwrap_or("?"),
                s.file_name,
                s.file_bytes,
                s.images.len(),
                s.error
            ));
            for im in &s.images {
                text.push_str(&format!(
                    "      #{} {:?} {:?} {:?} {:?}\n",
                    im.index, im.display_name, im.edition, im.version, im.bytes
                ));
            }
        }
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        print!("{text}");
        return;
    }

    // 调试：--peboot <pe.wim|pe.iso> [工作目录] 跑方案 B 的 A 段（只读源文件、只改副本、不碰 BCD）。
    if let Some(pos) = args.iter().position(|a| a == "--peboot") {
        let Some(wim) = args.get(pos + 1).cloned() else {
            eprintln!("用法：--peboot <pe.wim|pe.iso> [工作目录]");
            return;
        };
        let work = args
            .get(pos + 2)
            .cloned()
            .unwrap_or_else(|| format!("{}peboot", std::env::temp_dir().display()));
        peboot_report(&wim, &work);
        return;
    }

    // 调试：--peboot-selftest [工作目录] 造一个最小 wim 跑 A 段（验证注入/校验/核对逻辑）。
    if let Some(pos) = args.iter().position(|a| a == "--peboot-selftest") {
        let work = args
            .get(pos + 1)
            .cloned()
            .unwrap_or_else(|| format!("{}peboot", std::env::temp_dir().display()));
        let fake = format!("{work}\\fake");
        let _ = std::fs::create_dir_all(format!("{fake}\\Windows\\System32"));
        let _ = std::fs::write(
            format!("{fake}\\Windows\\System32\\winpeshl.ini"),
            "[LaunchApps]\r\n%SYSTEMDRIVE%\\windows\\system32\\winpeshl.exe\r\n",
        );
        let wim = format!("{work}\\fake.wim");
        match palingenesis_core::peboot::pack_test_wim(&fake, &wim) {
            Ok(()) => peboot_report(&wim, &work),
            Err(e) => eprintln!("造测试 wim 失败：{e}"),
        }
        return;
    }

    // 调试：--bcd-probe [工作目录] 只演练 BCD（建临时项→写属性→读回→删除），需要管理员。
    if let Some(pos) = args.iter().position(|a| a == "--bcd-probe") {
        let work = args
            .get(pos + 1)
            .cloned()
            .unwrap_or_else(|| format!("{}peboot", std::env::temp_dir().display()));
        let _ = std::fs::create_dir_all(&work);
        let steps = palingenesis_core::peboot::bcd_probe(&work);
        let mut text = String::new();
        for s in &steps {
            text.push_str(&format!(
                "[{}] {}\n",
                if s.ok { "OK" } else { "FAIL" },
                s.name
            ));
            for line in s.detail.lines() {
                text.push_str(&format!("      {line}\n"));
            }
        }
        let report = format!("{work}\\bcd-probe.txt");
        let _ = std::fs::write(&report, text.as_bytes());
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        print!("{text}");
        println!("report: {report}");
        return;
    }

    // 调试：--pick-test 直接弹「浏览…」对话框并打印结果（验证文件对话框多选接入）。
    if args.iter().any(|a| a == "--pick-test") {
        let list = unsafe { pick_image_files() };
        if list.is_empty() {
            println!("cancelled");
        } else {
            for p in list {
                println!("picked={p}");
            }
        }
        return;
    }

    // 调试：--aria2 打印下载器版本/路径（验证随包 aria2c 可用）。
    if args.iter().any(|a| a == "--aria2") {
        let p = palingenesis_core::dl::exe_path();
        let v = palingenesis_core::dl::version();
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        println!("aria2 path={p:?}");
        println!("aria2 version={v:?}");
        return;
    }

    // 调试：--driver-report 校验随包驱动并打印当前硬件匹配结果。
    if args.iter().any(|a| a == "--driver-report") {
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        print!("{}", palingenesis_core::drivers::report_text());
        return;
    }

    // 调试：--dl-probe <url> 用 curl 探一次链接（状态码 / 大小 / 是否支持 Range 续传）。
    if let Some(pos) = args.iter().position(|a| a == "--dl-probe") {
        let url = args.get(pos + 1).cloned().unwrap_or_default();
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
        }
        if url.is_empty() {
            eprintln!("用法：--dl-probe <url>");
            return;
        }
        println!("url={url}");
        // 先 HEAD；有些网盘 / 对象存储对 HEAD 直接 403、404（GET 才给真响应），再补一次 Range GET。
        let run = |args: &[&str]| {
            std::process::Command::new(palingenesis_core::system32("curl.exe"))
                .args(args)
                .arg(&url)
                .output()
        };
        let mut out = run(&["-sS", "-I", "-L", "--max-time", "25"]);
        let mut used_get = false;
        if let Ok(o) = &out {
            let low = palingenesis_core::decode_console(&o.stdout).to_ascii_lowercase();
            let head_blocked = [" 403", " 404", " 405", " 501"]
                .iter()
                .any(|c| low.contains(c));
            if head_blocked || !low.contains("http/") {
                used_get = true;
                out = run(&[
                    "-sS",
                    "-L",
                    "-r",
                    "0-0",
                    "-o",
                    "NUL",
                    "-D",
                    "-",
                    "--max-time",
                    "25",
                ]);
            }
        }
        match out {
            Ok(o) => {
                let text = palingenesis_core::decode_console(&o.stdout);
                let mut status = String::new();
                let mut len = String::new();
                let mut ranges = String::new();
                let mut ctype = String::new();
                let mut final_url = String::new();
                let mut cr_total = String::new();
                for ln in text.lines() {
                    let l = ln.trim();
                    let low = l.to_ascii_lowercase();
                    if low.starts_with("http/") {
                        status = l.to_string();
                        final_url.clear();
                    } else if let Some(v) = low.strip_prefix("content-length:") {
                        len = v.trim().to_string();
                    } else if let Some(v) = low.strip_prefix("content-range:") {
                        // bytes 0-0/767231972 → 总长取 "/" 之后
                        if let Some((_, total)) = v.trim().rsplit_once('/') {
                            if total != "*" {
                                cr_total = total.trim().to_string();
                            }
                        }
                    } else if let Some(v) = low.strip_prefix("accept-ranges:") {
                        ranges = v.trim().to_string();
                    } else if let Some(v) = low.strip_prefix("content-type:") {
                        ctype = v.trim().to_string();
                    }
                    if let Some(v) = l.strip_prefix("location:") {
                        final_url = v.trim().to_string();
                    }
                }
                if !cr_total.is_empty() {
                    len = cr_total;
                }
                if used_get && !status.is_empty() {
                    status.push_str("  (HEAD 不通，用 Range GET 探测)");
                }
                println!("status      = {status}");
                println!("content-type= {ctype}");
                let bytes: f64 = len.parse().unwrap_or(0.0);
                println!(
                    "length      = {len}  ({:.2} GB / {:.0} MB)",
                    bytes / 1073741824.0,
                    bytes / 1048576.0
                );
                println!(
                    "range       = {}  （yes = 支持断点续传）",
                    if ranges.is_empty() {
                        "-".into()
                    } else {
                        ranges
                    }
                );
                if !final_url.is_empty() {
                    println!("location    = {final_url}");
                }
                println!("curl_exit   = {:?}", o.status.code());
            }
            Err(e) => println!("curl 启动失败：{e}（Windows 10+ 自带 curl.exe）"),
        }
        return;
    }

    // 调试：--dl <url> <目录> [文件名] 用 aria2c 下载并打印进度（验证下载链路）。
    //     再加 `--dl-cancel <秒>` 可在 N 秒后主动停止，用于验证「暂停 / 续传」。
    if let Some(pos) = args.iter().position(|a| a == "--dl") {
        let url = args.get(pos + 1).cloned().unwrap_or_default();
        let dir = args.get(pos + 2).cloned().unwrap_or_default();
        let name = args.get(pos + 3).cloned();
        if url.is_empty() || dir.is_empty() {
            eprintln!("用法：--dl <url> <目录> [文件名] [--dl-cancel <秒>]");
            return;
        }
        let mut job = palingenesis_core::dl::Job::new(&url, &dir);
        job.name = name.clone();
        let cancel = palingenesis_core::dl::Cancel::new();
        if let Some(cp) = args.iter().position(|a| a == "--dl-cancel") {
            if let Some(secs) = args.get(cp + 1).and_then(|s| s.parse::<u64>().ok()) {
                let c = cancel.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                    c.cancel();
                });
            }
        }
        if let Some(n) = name.as_deref() {
            println!("resumable={}", palingenesis_core::dl::resumable(&dir, n));
            println!("free_bytes={:?}", palingenesis_core::dl::free_bytes(&dir));
        }
        let mut last = -1i32;
        let r = palingenesis_core::dl::download_with(&job, &cancel, |p| {
            if let Some(pct) = p.percent {
                let ip = pct as i32;
                if ip != last {
                    last = ip;
                    println!(
                        "{ip}%  {:?}/{:?}  {:?}B/s  eta={:?}",
                        p.done_bytes, p.total_bytes, p.speed_bps, p.eta
                    );
                }
            }
        });
        if let Some(n) = name.as_deref() {
            println!(
                "resumable_after={}",
                palingenesis_core::dl::resumable(&dir, n)
            );
        }
        println!("result={r:?}");
        return;
    }

    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap();
        let class = w!("PalingenesisWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            panic!("RegisterClassExW failed");
        }

        let dpi = system_dpi();
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let work_w = (area.right - area.left).max(320);
        let work_h = (area.bottom - area.top).max(240);

        // 界面缩放：窗口与字号一起放大（重新排版 + 重新光栅，不是位图拉伸）。
        // 屏幕放不下就自动退回 100%，避免小屏上把底部按钮挤出可视区。
        let zoom = zoom_percent();
        let mut eff = ((dpi as u64 * zoom as u64) / 100) as u32;
        let scaled = |eff: u32, v: i32| theme::scaled_px(eff, v);
        if scaled(eff, BASE_WIDTH) > work_w || scaled(eff, BASE_HEIGHT) > work_h {
            eff = dpi;
        }
        UI_DPI.store(eff, std::sync::atomic::Ordering::Relaxed);

        let scale = |v: i32| theme::scaled_px(eff, v);
        let (mut w, mut h) = (scale(BASE_WIDTH), scale(BASE_HEIGHT));
        // 小屏保护：窗口不得超过工作区，否则底部（下载条）会被屏幕裁掉看不见
        if w > work_w {
            w = work_w;
        }
        if h > work_h {
            h = work_h;
        }
        let x = area.left + ((area.right - area.left) - w) / 2;
        let y = area.top + ((area.bottom - area.top) - h) / 2;

        // 自绘标题栏 + **固定尺寸窗口**。
        // 关键：必须用 WS_OVERLAPPEDWINDOW（普通框架窗口）而不是 WS_POPUP——
        // DWM 只对「标准框架窗口」播放最小化 / 还原过渡动画，POPUP 窗口是直接 Show/Hide（闪现）。
        // 视觉上的无边框靠 WM_NCCALCSIZE 把非客户区清零 + WM_NCACTIVATE 返回 TRUE 实现。
        // 缩放命中在 WM_NCHITTEST 里关掉、尺寸在 WM_GETMINMAXINFO 里锁死。
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Palingenesis"),
            WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX,
            x,
            y,
            w,
            h,
            None,
            None,
            HINSTANCE(hinstance.0),
            None,
        );
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                // PE 里没有交互桌面时开不了窗口：退回纯后台部署，保证任务不丢
                if ctx == Ctx::PeTask {
                    std::process::exit(palingenesis_core::deploy::pe_main());
                }
                panic!("CreateWindowExW 失败：{e}");
            }
        };

        // 窗口/任务栏图标：exe 里嵌了 RT_GROUP_ICON（资源 id 1），这里显式设一下，
        // 保证 Alt+Tab / 任务栏 / PE 里显示的都是应用图标而不是默认图标。
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
                WM_SETICON,
            };
            // 资源 id 1 → MAKEINTRESOURCE(1)：这是 Win32 的惯例写法，不是真的解引用指针
            #[allow(clippy::manual_dangling_ptr)]
            let id = windows::core::PCWSTR(1 as *const u16);
            // 任务栏图标在 125% 下是 30×30，150% 是 36×36；按当前 DPI 取精确帧，
            // 否则 Windows 会拿 32×32 去缩放，边缘发糊。
            let dpi = window_dpi(hwnd) as i32;
            let small = ((16 * dpi + 48) / 96).max(16);
            let big = ((24 * dpi + 48) / 96).max(24);
            for (which, sz) in [(ICON_SMALL, small), (ICON_BIG, big)] {
                if let Ok(hi) = LoadImageW(
                    HINSTANCE(hinstance.0),
                    id,
                    IMAGE_ICON,
                    sz,
                    sz,
                    LR_DEFAULTCOLOR,
                ) {
                    SendMessageW(
                        hwnd,
                        WM_SETICON,
                        WPARAM(which as usize),
                        LPARAM(hi.0 as isize),
                    );
                }
            }
        }

        // Win11 系统圆角（DWMWA_WINDOW_CORNER_PREFERENCE=33, ROUND=2），动态加载降级。
        // 注意：必须 LoadLibraryW——GetModuleHandleW 不会加载未引用的 DLL。
        let dwm_path = wide_null(&palingenesis_core::system32("dwmapi.dll"));
        let dwm = LoadLibraryW(windows::core::PCWSTR(dwm_path.as_ptr())).unwrap_or_default();
        if let Some(f) = GetProcAddress(dwm, s!("DwmSetWindowAttribute")) {
            let f: unsafe extern "system" fn(HWND, u32, *const std::ffi::c_void, u32) -> i32 =
                std::mem::transmute(f);
            let pref: u32 = 2;
            let _ = f(hwnd, 33, &pref as *const u32 as *const std::ffi::c_void, 4);
        }
        // 去掉 DWM 为 WS_THICKFRAME 绘制的灰色外框（零边距扩展帧），
        // 缩放命中仍由 WM_NCHITTEST 提供。PE 无 dwmapi 时自动跳过。
        if let Some(f) = GetProcAddress(dwm, s!("DwmExtendFrameIntoClientArea")) {
            #[repr(C)]
            struct Margins {
                l: i32,
                r: i32,
                t: i32,
                b: i32,
            }
            let f: unsafe extern "system" fn(HWND, *const Margins) -> i32 = std::mem::transmute(f);
            let m = Margins {
                l: 0,
                r: 0,
                t: 0,
                b: 0,
            };
            let _ = f(hwnd, &m);
        }
        // 边框色设为 NONE（DWMWA_BORDER_COLOR=34, DWMWA_COLOR_NONE=0xFFFFFFFE），
        // 消除深色主题下 DWM 合成的深色外框；Win11 22000+ 支持，旧系统忽略。
        if let Some(f) = GetProcAddress(dwm, s!("DwmSetWindowAttribute")) {
            let f: unsafe extern "system" fn(HWND, u32, *const std::ffi::c_void, u32) -> i32 =
                std::mem::transmute(f);
            let none: u32 = 0xFFFF_FFFE;
            let _ = f(hwnd, 34, &none as *const u32 as *const std::ffi::c_void, 4);
        }

        // 诊断：DPI 与窗口/客户区尺寸。客户区应与窗口基本相等；
        // 如果窗口明显大于客户区，说明被 DWM 位图拉伸（整窗发虚的根因）。
        {
            let (cw, chh) = client_size(hwnd);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            palingenesis_core::log::info(
                "app",
                &format!(
                    "DPI={}（系统 {}，缩放 {}%）· 窗口={}x{} · 客户区={}x{}",
                    ui_dpi(hwnd),
                    window_dpi(hwnd),
                    zoom_percent(),
                    wr.right - wr.left,
                    wr.bottom - wr.top,
                    cw,
                    chh
                ),
            );
        }

        let mut app = AppState::new(ctx);
        // 系统主题探测放在窗口创建之后：AppState::new 保持确定性默认值（单元测试不碰注册表）。
        app.sys_theme = platform::os_theme::system_theme();
        app.theme_window_dirty = true;
        // QA 视觉模拟（debug 的 --pe / PAL_PETASK_DEMO）或 PAL_* 钩子：禁止真实写盘 / 重启。
        app.qa_sim = app.qa_sim || qa_sim;
        // 调试：--page N 直接打开指定功能页（0 硬件 / 1 安装 / 2 备份 / 3 下载 / 4 PE / 5 工具箱 / 6 设置 / 7 关于）。
        if let Some(pos) = args.iter().position(|a| a == "--page") {
            if let Some(v) = args.get(pos + 1).and_then(|s| s.parse::<usize>().ok()) {
                if v < PAGES.len() {
                    app.page = v;
                }
            }
        }
        // 调试：--step N 直接打开向导指定步骤（1 镜像 / 2 目标 / 3 PE 获取 / 4 确认 / 5 部署）。
        if let Some(pos) = args.iter().position(|a| a == "--step") {
            if let Some(v) = args.get(pos + 1).and_then(|s| s.parse::<usize>().ok()) {
                if (1..=state::STEP_COUNT).contains(&v) {
                    app.step = v;
                    if v == state::STEP_PE_GET {
                        app.peget_begin();
                    } else if v >= state::STEP_TARGET {
                        app.ensure_part();
                    }
                }
            }
        }
        if args.iter().any(|a| a == "--advanced") {
            app.page = state::PAGE_INSTALL;
            app.step = 1;
            app.adv_open = true;
            app.clear_adv_confirm();
            app.adv_cat = 0;
            if let Some(pos) = args.iter().position(|a| a == "--adv-cat") {
                if let Some(v) = args.get(pos + 1).and_then(|s| s.parse::<usize>().ok()) {
                    app.adv_cat = v.min(3);
                }
            }
            app.refresh_driver_snapshot();
        }
        if ctx == Ctx::PeTask {
            // 真实部署：后台线程跑，界面读进度（不再用假的 Deploy 进度）
            app.start_pe_task();
        }
        let app = Box::into_raw(Box::new(app));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);

        // 拖放：接受把镜像文件拖进窗口；提权运行时还要放开 UIPI 对拖放消息的过滤
        DragAcceptFiles(hwnd, true);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, 0x0049, MSGFLT_ALLOW, None); // WM_COPYGLOBALDATA
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);

        let _ = ShowWindow(hwnd, SW_SHOW);
        // 强制重算非客户区：让 WM_NCCALCSIZE 立刻生效，避免首帧残留系统厚边框。
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let _ = UpdateWindow(hwnd);
        sync_timers(hwnd, &*app);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 生效 DPI = 系统 DPI × 界面缩放。
/// 全项目只有一个缩放来源：`theme::LIGHT.scaled(ui_dpi)`、精灵档位、窗口尺寸都读它。
static UI_DPI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(test)]
mod launch_tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pe_task_requires_real_winpe_or_debug_qa_hook() {
        let a = args(&["palingenesis.exe", "/pe-task"]);
        assert!(
            decide_launch(&a, false, false, false).is_err(),
            "桌面 release 绝不能执行 /pe-task"
        );
        assert!(
            decide_launch(&a, false, true, false).is_err(),
            "debug 但没有独立 QA 钩子也必须拒绝"
        );
        let (ctx, qa) = decide_launch(&a, false, true, true).unwrap();
        assert!(matches!(ctx, Ctx::PeTask) && qa, "QA 钩子只进入视觉模拟");
        let (ctx, qa) = decide_launch(&a, true, false, false).unwrap();
        assert!(
            matches!(ctx, Ctx::PeTask) && !qa,
            "真实 WinPE 才允许真实部署"
        );
        let b = args(&["palingenesis.exe", "--pe-task"]);
        assert!(decide_launch(&b, false, false, false).is_err());
    }

    #[test]
    fn plain_windows_is_desktop_and_real_winpe_is_pe_fresh() {
        let a = args(&["palingenesis.exe"]);
        let (ctx, qa) = decide_launch(&a, false, false, false).unwrap();
        assert!(matches!(ctx, Ctx::Desktop) && !qa);
        let (ctx, qa) = decide_launch(&a, true, false, false).unwrap();
        assert!(matches!(ctx, Ctx::PeFresh) && !qa);
    }

    #[test]
    fn pe_simulation_is_debug_only_and_marked_qa() {
        let a = args(&["palingenesis.exe", "--pe"]);
        assert!(
            decide_launch(&a, false, false, false).is_err(),
            "release 桌面不允许 --pe 模拟"
        );
        let (ctx, qa) = decide_launch(&a, false, true, false).unwrap();
        assert!(
            matches!(ctx, Ctx::PeFresh) && qa,
            "debug --pe 只能是 QA 模拟（不写盘）"
        );
        let (ctx, qa) = decide_launch(&a, true, false, false).unwrap();
        assert!(
            matches!(ctx, Ctx::PeFresh) && !qa,
            "真实 WinPE 才是真实上下文"
        );
    }
}
