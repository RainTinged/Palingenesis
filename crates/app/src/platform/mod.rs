//! Win32 平台辅助（DPI/定时器同步/图像与文件选择器/外部打开）——由 main.rs 拆出。

use super::*;

mod actions;
mod launch;
pub(crate) mod os_theme;
pub(crate) mod update;
mod window;
pub(crate) use actions::*;
pub(crate) use launch::*;
pub(crate) use window::*;

/// 界面缩放百分比。默认 100%：窗口大小必须跟系统 DPI 走，
/// 不能自己额外放大（1080p/100% 下会显得突兀）。
/// `PALINGENESIS_UI_SCALE=125` 之类仅用于对比测试；屏幕放不下会自动退回 100%。
pub(super) const UI_ZOOM_PERCENT: u32 = 100;

pub(super) fn zoom_percent() -> u32 {
    std::env::var("PALINGENESIS_UI_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|v| (100..=300).contains(v))
        .unwrap_or(UI_ZOOM_PERCENT)
}

pub(super) unsafe fn ui_dpi(hwnd: HWND) -> u32 {
    let d = UI_DPI.load(std::sync::atomic::Ordering::Relaxed);
    if d != 0 {
        d
    } else {
        window_dpi(hwnd)
    }
}

pub(super) unsafe fn system_dpi() -> u32 {
    if let Some(f) = GetProcAddress(
        GetModuleHandleW(w!("user32.dll")).unwrap(),
        s!("GetDpiForSystem"),
    ) {
        let f: unsafe extern "system" fn() -> u32 = std::mem::transmute(f);
        let d = f();
        if d != 0 {
            return d;
        }
    }
    let hdc = GetDC(None);
    let d = GetDeviceCaps(hdc, LOGPIXELSX) as u32;
    ReleaseDC(None, hdc);
    d.max(96)
}

pub(super) unsafe fn window_dpi(hwnd: HWND) -> u32 {
    if let Some(f) = GetProcAddress(
        GetModuleHandleW(w!("user32.dll")).unwrap(),
        s!("GetDpiForWindow"),
    ) {
        let f: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(f);
        let d = f(hwnd);
        if d != 0 {
            return d;
        }
    }
    system_dpi()
}

pub(super) unsafe fn app_of(hwnd: HWND) -> Option<&'static mut AppState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if ptr == 0 {
        None
    } else {
        Some(&mut *(ptr as *mut AppState))
    }
}

pub(super) unsafe fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    (rc.right, rc.bottom)
}

/// 演示进度定时器与状态同步（真实引擎接入后替换为任务回调）。
pub(super) unsafe fn sync_timers(hwnd: HWND, app: &AppState) {
    let wants = [
        // 下载定时器与所在页无关：离开安装页任务后台继续（HANDOFF §2）。
        (
            2,
            app.dl_queue.iter().any(|t| t.live.is_some()) || app.dl_retiring_busy(),
            240,
        ),
        (3, app.bk_job.is_some(), 280),
        (4, false, 280),
        (5, app.img_move.is_some(), 260),
        // 开始页：PE 下载 / 写入的演示进度
        (
            6,
            app.st_dl.as_ref().map(|p| !p.done).unwrap_or(false)
                || app.st_wr.as_ref().map(|p| !p.done).unwrap_or(false)
                || app.st_r_ctl.is_some(),
            120,
        ),
        // 开始页切屏动画（16ms）
        (7, app.slide_t0.is_some(), 16),
        // PE 写入页：U 盘扫描 / 插拔轮询（1s）
        (
            8,
            app.page == PAGE_PEWRITE && app.st_wr.is_none() && app.st_r.is_none(),
            1000,
        ),
        // 系统安装第 1 步：ISO\ 目录变化轮询（复制进去的镜像自动识别）
        (9, app.page == PAGE_INSTALL && app.step == 1, 800),
        // 系统安装第 5 步：PE 准备是后台线程在写状态，必须定时重绘；
        // 就绪后继续跑，用于 60 秒自动重启倒计时（桌面模式）；
        // 失败或用户取消后停机，避免无意义的重绘。
        (
            10,
            app.page == PAGE_INSTALL
                && app.step == state::STEP_DEPLOY
                && app
                    .pe_setup
                    .as_ref()
                    .map(|s| {
                        s.try_lock()
                            .map(|g| !g.failed() && !app.prep_restart_canceled)
                            .unwrap_or(true)
                    })
                    .unwrap_or(false),
            150,
        ),
        // 系统安装第 3 步：PE 获取后台任务轮询 + 就绪后 30 秒自动进入确认。
        (
            14,
            app.page == PAGE_INSTALL && app.step == state::STEP_PE_GET && app.peget_needs_tick(),
            200,
        ),
        // PE 部署：后台线程写进度，界面每 300ms 刷一次；
        // 完成后继续跑，直到 60 秒倒计时结束（让「N 秒后自动重启」逐秒更新）。
        (
            20,
            app.pe_prog
                .as_ref()
                .map(|p| {
                    p.try_lock()
                        .map(|g| {
                            if g.done {
                                g.reboot_at.is_some()
                            } else {
                                !g.failed()
                            }
                        })
                        .unwrap_or(true)
                })
                .unwrap_or(false),
            300,
        ),
        // 硬件页：新快照到达后的短扫描动效（约 1.2s，结束后自动停表）
        (
            11,
            app.page == state::PAGE_HARDWARE && app.hw_anim_t0.is_some(),
            33,
        ),
        // 硬件页：内存卡实时采样（只读一次 GlobalMemoryStatusEx，不重扫硬件）
        (
            12,
            app.page == state::PAGE_HARDWARE && app.hw.is_some() && app.hw_anim_t0.is_none(),
            1000,
        ),
        // 硬件页：主卡轨道高亮弧持续旋转（约 12.5fps；角度按时间计算，避免动画结束回弹）
        (
            13,
            app.page == state::PAGE_HARDWARE && app.hw.is_some() && app.hw_orbit_t0.is_some(),
            80,
        ),
        // 系统备份页：环境快照（目录可写/剩余空间）过期才在 tick 中刷新，不再每帧探测磁盘
        (15, app.page == state::PAGE_BACKUP, 1000),
        // 工具箱 · 磁盘分区：子页期间常驻静默自动刷新，同时承担后台探测 /
        // 操作结果轮询与提示横幅计时。
        (
            21,
            app.pt_needs_tick() || (app.page == state::PAGE_TOOLBOX && app.pt_sub),
            120,
        ),
        // 工具箱 · BitLocker 解锁：枚举 / 凭证校验 / 解密进度轮询。
        (22, app.page == state::PAGE_TOOLBOX && app.bl.open, 100),
    ];
    // 只对状态真正变化的定时器调用 SetTimer / KillTimer。每次 sync 都重新
    // SetTimer 会把已运行定时器的倒计时清零——高频重绘定时器（如 80ms 的 13）
    // 每帧触发 sync，会让 1s / 2s 的轮询定时器永远等不到超时。
    let prev = app
        .active_timers
        .load(std::sync::atomic::Ordering::Relaxed);
    let (mut next, starts, stops) = timer_sync_plan(prev, &wants);
    for (id, ms) in starts {
        if SetTimer(hwnd, id, ms, None) == 0 {
            // 创建失败不记为已激活，下次 sync 继续尝试。
            next &= !(1u32 << id);
        }
    }
    for id in stops {
        let _ = KillTimer(hwnd, id);
    }
    app.active_timers
        .store(next, std::sync::atomic::Ordering::Relaxed);
}

/// 计算定时器同步计划：(新位图, 需要 SetTimer 的项, 需要 KillTimer 的 id)。
/// 已激活且仍需要的定时器不重复启动，保持原倒计时。
fn timer_sync_plan(
    prev: u32,
    wants: &[(usize, bool, u32)],
) -> (u32, Vec<(usize, u32)>, Vec<usize>) {
    let mut next = 0u32;
    let mut starts = Vec::new();
    let mut stops = Vec::new();
    for &(id, on, ms) in wants {
        let bit = 1u32 << id;
        if on {
            next |= bit;
            if prev & bit == 0 {
                starts.push((id, ms));
            }
        } else if prev & bit != 0 {
            stops.push(id);
        }
    }
    (next, starts, stops)
}

/// 在资源管理器中选中某个镜像文件；文件已不存在则打开它所在目录。
pub(super) fn open_image_dir(hwnd: HWND, path: &str) {
    let p = std::path::Path::new(path);
    let arg = if p.is_file() {
        format!("/select,\"{path}\"")
    } else if let Some(parent) = p.parent().filter(|d| d.exists()) {
        format!("\"{}\"", parent.display())
    } else {
        return;
    };
    let wide: Vec<u16> = arg.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            hwnd,
            w!("open"),
            w!("explorer.exe"),
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            SW_SHOWNORMAL,
        );
    }
}

/// 取回文件夹选择器回传的目录（lparam = `Box<String>`；null / 空 = 用户取消）。
pub(super) fn take_picked_dir(lparam: LPARAM) -> Option<String> {
    let p = lparam.0 as *mut String;
    if p.is_null() {
        return None;
    }
    let dir = unsafe { *Box::from_raw(p) };
    if dir.is_empty() {
        None
    } else {
        Some(dir)
    }
}

/// 弹系统文件夹选择器（独立 STA 线程），选完用 `msg` 回传：lparam = `Box<String>`，取消 = null。
pub(super) fn pick_folder_async(hwnd: HWND, title: &'static str, msg: u32) {
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let dir = unsafe { pick_folder_on_sta(HWND(owner as *mut std::ffi::c_void), title) };
        let ptr = match dir {
            Some(d) => Box::into_raw(Box::new(d)),
            None => std::ptr::null_mut(),
        };
        unsafe {
            let _ = PostMessageW(
                HWND(owner as *mut std::ffi::c_void),
                msg,
                WPARAM(0),
                LPARAM(ptr as isize),
            );
        }
    });
}

/// 支持的镜像扩展名（浏览器/拖放共用）。
pub(super) fn is_image_path(p: &str) -> bool {
    let ext = std::path::Path::new(p)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "iso" | "wim" | "esd" | "swm")
}

/// 「浏览…」/拖放：过滤、去重、最多 20 个，后台逐个探测，探测完整批回传 UI。
/// 规则：只看扩展名；重复路径只保留一次；非镜像全部被过滤时提示一次；探测失败的条也会入列（带原因）。
pub(super) fn start_pick_batch(owner: isize, page: usize, paths: Vec<String>) {
    let mut seen: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    for p in paths {
        let p = p.trim().to_string();
        if p.is_empty() {
            continue;
        }
        if !is_image_path(&p) {
            skipped += 1;
            continue;
        }
        if seen.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
            continue;
        }
        seen.push(p.clone());
        files.push(p);
        if files.len() >= 20 {
            break;
        }
    }
    if files.is_empty() {
        if skipped > 0 {
            unsafe {
                MessageBoxW(
                    HWND(owner as *mut std::ffi::c_void),
                    w!("只能加入 ISO / WIM / ESD / SWM 镜像文件。"),
                    w!("不支持的文件"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        return;
    }
    std::thread::spawn(move || {
        let mut out: Vec<palingenesis_core::images::ImageSource> = Vec::new();
        for f in files {
            if let Some(s) = palingenesis_core::images::probe_file(&f) {
                out.push(s);
            }
        }
        if out.is_empty() {
            return;
        }
        let ptr = Box::into_raw(Box::new((page, out)));
        unsafe {
            if PostMessageW(
                HWND(owner as *mut std::ffi::c_void),
                WM_APP_PICK_MANY,
                WPARAM(0),
                LPARAM(ptr as isize),
            )
            .is_err()
            {
                drop(Box::from_raw(ptr));
            }
        }
    });
}

/// 「浏览…」：IFileOpenDialog 多选镜像文件（ISO / WIM / ESD / SWM）。
/// 对话框放到独立 STA 线程：主线程的 COM 状态/消息泵不会干扰它。
pub(super) unsafe fn pick_image_files() -> Vec<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // 不给 owner：UI 线程在等结果（不泵消息），给了 owner 反而可能互相等
        let _ = tx.send(unsafe { pick_images_on_sta(HWND::default()) });
    });
    rx.recv().unwrap_or_default()
}

/// 「选择本地镜像…」（制作启动盘）：IFileOpenDialog 选单个 PE 磁盘镜像（ISO / IMG / RAW）。
pub(super) unsafe fn pick_pe_iso_on_sta(hwnd: HWND) -> Option<String> {
    // 自动化测试钩子（QA 用，正常发布不设置）
    if let Ok(p) = std::env::var("PALINGENESIS_PICK_PE") {
        let p = p.trim().to_string();
        if !p.is_empty() {
            return Some(p);
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let initialized = hr.is_ok();
    let out = (|| -> Option<String> {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog
                .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        let _ = dialog.SetTitle(w!("选择本地 PE 镜像（ISO）"));
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("PE 镜像 (*.iso;*.img;*.raw)"),
                pszSpec: w!("*.iso;*.img;*.raw"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("所有文件 (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        if dialog.Show(hwnd).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
        s
    })();
    if initialized {
        windows::Win32::System::Com::CoUninitialize();
    }
    out
}

/// 第 3 步：在独立 STA 线程弹「选择本地 PE 镜像」对话框（WIM / ISO），
/// 选完经 `WM_APP_PEGET_PICK` 回传（null = 用户取消）。
pub(super) unsafe fn pick_peget_local_on_sta(hwnd: HWND) -> Option<String> {
    if let Ok(p) = std::env::var("PALINGENESIS_PICK_PE") {
        let p = p.trim().to_string();
        if !p.is_empty() {
            return Some(p);
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let initialized = hr.is_ok();
    let out = (|| -> Option<String> {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog
                .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        let _ = dialog.SetTitle(w!("选择本地 PE 镜像（WIM / ISO）"));
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("PE 镜像 (*.iso;*.wim)"),
                pszSpec: w!("*.iso;*.wim"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("所有文件 (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        if dialog.Show(hwnd).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
        s
    })();
    if initialized {
        windows::Win32::System::Com::CoUninitialize();
    }
    out
}

pub(super) fn pick_peget_local_async(hwnd: HWND) {
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let path = unsafe { pick_peget_local_on_sta(HWND(owner as *mut std::ffi::c_void)) };
        let ptr = match path {
            Some(p) => Box::into_raw(Box::new(p)),
            None => std::ptr::null_mut(),
        };
        unsafe {
            let _ = PostMessageW(
                HWND(owner as *mut std::ffi::c_void),
                WM_APP_PEGET_PICK,
                WPARAM(0),
                LPARAM(ptr as isize),
            );
        }
    });
}

/// 工具箱 · BitLocker 凭证弹窗：选择 .bek 外部密钥文件，选完经 `WM_APP_BL_BEK` 回传。
pub(super) fn pick_bek_async(hwnd: HWND) {
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let list = unsafe {
            pick_files_on_sta(
                HWND(owner as *mut std::ffi::c_void),
                "选择 BitLocker 外部密钥文件（.bek）",
                "BitLocker 外部密钥 (*.bek)",
                "*.bek",
                false,
            )
        };
        let path = list.into_iter().next();
        let ptr = match path {
            Some(p) => Box::into_raw(Box::new(p)),
            None => std::ptr::null_mut(),
        };
        unsafe {
            let _ = PostMessageW(
                HWND(owner as *mut std::ffi::c_void),
                WM_APP_BL_BEK,
                WPARAM(0),
                LPARAM(ptr as isize),
            );
        }
    });
}

/// 在独立 STA 线程弹「选择本地 PE 镜像」对话框，选完经 `WM_APP_PE_ISO` 回传。
pub(super) fn pick_pe_iso_async(hwnd: HWND) {
    let owner = hwnd.0 as isize;
    std::thread::spawn(move || {
        let path = unsafe { pick_pe_iso_on_sta(HWND(owner as *mut std::ffi::c_void)) };
        let ptr = match path {
            Some(p) => Box::into_raw(Box::new(p)),
            None => std::ptr::null_mut(),
        };
        unsafe {
            let _ = PostMessageW(
                HWND(owner as *mut std::ffi::c_void),
                WM_APP_PE_ISO,
                WPARAM(0),
                LPARAM(ptr as isize),
            );
        }
    });
}

/// 自动化测试钩子：PALINGENESIS_PICK=路径（多个用 `;` 分隔）时跳过对话框，QA 用
pub(super) unsafe fn pick_images_on_sta(hwnd: HWND) -> Vec<String> {
    if let Ok(p) = std::env::var("PALINGENESIS_PICK") {
        let list: Vec<String> = p
            .split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let initialized = hr.is_ok();
    let out = (|| -> Vec<String> {
        let dialog: IFileOpenDialog =
            match CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
                Ok(d) => d,
                Err(_) => return Vec::new(),
            };
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                opts | FOS_FILEMUSTEXIST
                    | FOS_PATHMUSTEXIST
                    | FOS_FORCEFILESYSTEM
                    | FOS_ALLOWMULTISELECT,
            );
        }
        let _ = dialog.SetTitle(w!("选择系统镜像（可多选）"));
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: w!("镜像文件 (*.iso;*.wim;*.esd;*.swm)"),
                pszSpec: w!("*.iso;*.wim;*.esd;*.swm"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("所有文件 (*.*)"),
                pszSpec: w!("*.*"),
            },
        ];
        let _ = dialog.SetFileTypes(&filters);
        // 取消时 Show 返回 HRESULT 失败
        if dialog.Show(hwnd).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Ok(items) = dialog.GetResults() {
            if let Ok(n) = items.GetCount() {
                for i in 0..n {
                    let Ok(item) = items.GetItemAt(i) else {
                        continue;
                    };
                    let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                        continue;
                    };
                    if let Ok(s) = p.to_string() {
                        out.push(s);
                    }
                    CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
                }
            }
        }
        out
    })();
    if initialized {
        windows::Win32::System::Com::CoUninitialize();
    }
    out
}

/// 通用文件选择器（STA 线程），支持单/多选与自定义过滤。
pub(super) unsafe fn pick_files_on_sta(
    hwnd: HWND,
    title: &str,
    filter_name: &str,
    filter_spec: &str,
    multi: bool,
) -> Vec<String> {
    if let Ok(p) = std::env::var("PALINGENESIS_PICK_FILE") {
        let list: Vec<String> = p
            .split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let initialized = hr.is_ok();
    let out = (|| -> Vec<String> {
        let dialog: IFileOpenDialog =
            match CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
                Ok(d) => d,
                Err(_) => return Vec::new(),
            };
        if let Ok(opts) = dialog.GetOptions() {
            let mut o = opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM;
            if multi {
                o |= FOS_ALLOWMULTISELECT;
            }
            let _ = dialog.SetOptions(o);
        }
        let tw: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dialog.SetTitle(windows::core::PCWSTR(tw.as_ptr()));
        let nw: Vec<u16> = filter_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let sw: Vec<u16> = filter_spec
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let filters = [COMDLG_FILTERSPEC {
            pszName: windows::core::PCWSTR(nw.as_ptr()),
            pszSpec: windows::core::PCWSTR(sw.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        if dialog.Show(hwnd).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if multi {
            if let Ok(items) = dialog.GetResults() {
                if let Ok(n) = items.GetCount() {
                    for i in 0..n {
                        let Ok(item) = items.GetItemAt(i) else {
                            continue;
                        };
                        let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                            continue;
                        };
                        if let Ok(s) = p.to_string() {
                            out.push(s);
                        }
                        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
                    }
                }
            }
        } else if let Ok(item) = dialog.GetResult() {
            if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                if let Ok(s) = p.to_string() {
                    out.push(s);
                }
                CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
            }
        }
        out
    })();
    if initialized {
        windows::Win32::System::Com::CoUninitialize();
    }
    out
}

/// 「更改…」：IFileOpenDialog 选**文件夹**（可自由浏览/输入路径）。
pub(super) unsafe fn pick_folder_on_sta(hwnd: HWND, title: &str) -> Option<String> {
    // 自动化测试钩子（QA 用，正常发布不设置）
    if let Ok(p) = std::env::var("PALINGENESIS_PICK_DIR") {
        if !p.is_empty() {
            return Some(p);
        }
    }
    let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let initialized = hr.is_ok();
    let out = (|| -> Option<String> {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ =
                dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dialog.SetTitle(windows::core::PCWSTR(title_wide.as_ptr()));
        if dialog.Show(hwnd).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
        s
    })();
    if initialized {
        windows::Win32::System::Com::CoUninitialize();
    }
    out
}

#[cfg(test)]
mod timer_sync_tests {
    use super::timer_sync_plan;

    #[test]
    fn timer_sync_plan_only_starts_and_stops_transitions() {
        let wants = [(2usize, false, 240), (12, true, 1000), (13, true, 80)];
        let (next, starts, stops) = timer_sync_plan(0, &wants);
        assert_eq!(next, (1 << 12) | (1 << 13));
        assert_eq!(starts, vec![(12, 1000), (13, 80)]);
        assert!(stops.is_empty());

        // 下一次同步（例如 13 每 80ms 的重绘）不得重启已在运行的 12 / 13。
        let (next2, starts2, stops2) = timer_sync_plan(next, &wants);
        assert_eq!(next2, next);
        assert!(starts2.is_empty());
        assert!(stops2.is_empty());

        // 11 动画结束后 12 才进入激活态；13 仍在跑不影响 12 启动一次。
        let after_anim = [(11usize, false, 33), (12, true, 1000), (13, true, 80)];
        let (next3, starts3, stops3) = timer_sync_plan(next, &after_anim);
        assert_eq!(next3, next);
        assert!(starts3.is_empty());
        assert!(stops3.is_empty());

        // 关闭项只停止一次。
        let off = [(12usize, false, 1000), (13, true, 80)];
        let (next4, starts4, stops4) = timer_sync_plan(next, &off);
        assert_eq!(next4, 1 << 13);
        assert!(starts4.is_empty());
        assert_eq!(stops4, vec![12]);
        let (next5, starts5, stops5) = timer_sync_plan(next4, &off);
        assert_eq!(next5, next4);
        assert!(starts5.is_empty());
        assert!(stops5.is_empty());
    }
}
