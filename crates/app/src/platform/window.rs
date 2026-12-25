//! Win32 窗口过程与整帧绘制（wndproc/paint）——由 main.rs 拆出。

use super::*;
use crate::state::{create_block_reason, data_actions, PtKey, PtOpKind};

pub(crate) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCACTIVATE => {
            // 自绘窗口：阻止系统绘制非客户区（否则非激活态会出现一条灰色厚边框）。
            LRESULT(1)
        }
        WM_NCPAINT => {
            // 非客户区由我们自己负责，系统不再绘制。
            LRESULT(0)
        }
        // 自绘标题栏：拦截系统在激活/失活时重画非客户区（否则会闪一帧白框）
        // 自绘标题栏：拦截系统在激活/失活时重画非客户区（否则会闪一帧白框）
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let maximized = IsZoomed(hwnd).as_bool();
                if maximized {
                    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if GetMonitorInfoW(mon, &mut mi).as_bool() {
                        params.rgrc[0] = mi.rcWork;
                    }
                }
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_NCHITTEST => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let t = theme::LIGHT.scaled(ui_dpi(hwnd));
            let tb = t.px(TITLEBAR_H);
            let (lx, ly) = (x - wr.left, y - wr.top);
            let w = wr.right - wr.left;
            // 工具箱模态 / 写盘锁定期间：整窗（含标题栏）回到客户区，禁止拖拽与系统菜单。
            if let Some(app) = app_of(hwnd) {
                if app.page == state::PAGE_TOOLBOX
                    && (app.pt_modal.is_some()
                        || app.pt_busy
                        || app.bl_modal_active()
                        || app.bl_busy())
                {
                    return LRESULT(HTCLIENT as isize);
                }
            }
            // 固定尺寸窗口：四周不再提供缩放命中（只保留标题栏拖拽/系统菜单）。
            if ly < tb {
                // 标题栏按钮区交回客户区（自绘命中）。
                let btns = titlebar_buttons(&t, w);
                for b in &btns {
                    if lx >= b.left && lx < b.right && ly >= b.top && ly < b.bottom {
                        return LRESULT(HTCLIENT as isize);
                    }
                }
                return LRESULT(HTCAPTION as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_APP_UPDATE_DONE => {
            if let Some(app) = app_of(hwnd) {
                let notice = *Box::from_raw(lparam.0 as *mut super::update::UpdateNotice);
                app.update_dialog = Some(notice);
                app.update_confirm = None;
                app.hover = None;
                app.pressed = None;
                app.focus = None;
                app.kbd = false;
                app.dd_open = None;
                app.menu = None;
                app.adv_text_focus = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_HW => {
            // 探测线程回传快照；旧代号结果（离开重进 / 重扫 / 设备变化）直接丢弃。
            if let Some(app) = app_of(hwnd) {
                let gen = wparam.0 as u64;
                let snap =
                    unsafe { *Box::from_raw(lparam.0 as *mut palingenesis_core::hw::Snapshot) };
                if gen != app.hw_gen {
                    return LRESULT(0);
                }
                #[cfg(debug_assertions)]
                let snap = {
                    let mut snap = snap;
                    crate::debug_hooks::qa_hw_vm_fixture(&mut snap);
                    snap
                };
                app.hw_auto_cancel();
                app.hw_pending = false;
                app.hw = Some(std::sync::Arc::new(snap));
                app.hw_anim_t0 = Some(std::time::Instant::now());
                if app.hw_orbit_t0.is_none() {
                    app.hw_orbit_t0 = Some(std::time::Instant::now());
                }
                app.hw_hover = None;
                app.reset_hw_sys_state();
                // QA：--hw-scroll N 在快照到达、内容高度已知后再定位滚动（避免被骨架高度夹紧）。
                #[cfg(debug_assertions)]
                if let Some(pos) = std::env::args().position(|a| a == "--hw-scroll") {
                    if let Some(v) = std::env::args()
                        .nth(pos + 1)
                        .and_then(|v| v.parse::<i32>().ok())
                    {
                        app.scroll = v.max(0);
                    }
                }
                app.refresh_parts();
                sync_timers(hwnd, app);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_IMAGE_ONE => {
            // 增量扫描：每探完一个镜像就追加一条，边扫边显示
            if let Some(app) = app_of(hwnd) {
                let gen = wparam.0 as u64;
                let item = unsafe {
                    *Box::from_raw(lparam.0 as *mut palingenesis_core::images::ImageSource)
                };
                if gen == app.img_scan_gen {
                    let list = app
                        .images
                        .get_or_insert_with(|| std::sync::Arc::new(Vec::new()));
                    std::sync::Arc::make_mut(list).push(item);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_IMAGES_DONE => {
            if let Some(app) = app_of(hwnd) {
                let gen = wparam.0 as u64;
                if gen != app.img_scan_gen {
                    return LRESULT(0);
                }
                app.images_pending = false;
                app.img_scan_cancel = None;
                let mut incoming: Vec<palingenesis_core::images::ImageSource> = app
                    .images
                    .as_ref()
                    .map(|a| a.as_ref().clone())
                    .unwrap_or_default();
                // 下载中 / 失败的半成品不算镜像（`.aria2` 已在扫描层过滤，这里兜底）
                let mut pending: Vec<String> = Vec::new();
                for t in app.dl_queue.iter().filter(|t| !t.done) {
                    if let Some(v) = palingenesis_core::mock::DL_SYSTEMS
                        .get(t.sys)
                        .and_then(|s| s.versions.get(t.pick))
                    {
                        pending.push(format!("{}{}", app.task_dir(t.sys, t.pick), v.file));
                    }
                }
                if !pending.is_empty() {
                    incoming.retain(|s| !pending.iter().any(|p| p.eq_ignore_ascii_case(&s.path)));
                }
                // 同一路径只留一条（手动选的先到，优先保留）
                let mut seen: Vec<String> = Vec::new();
                incoming.retain(|s| {
                    if seen.iter().any(|p| p.eq_ignore_ascii_case(&s.path)) {
                        false
                    } else {
                        seen.push(s.path.clone());
                        true
                    }
                });
                app.images = Some(std::sync::Arc::new(incoming));
                // 扫描结果记日志：数量 + 每个可读镜像 + 读不出来的文件
                {
                    let list = app
                        .images
                        .as_ref()
                        .map(|a| a.as_ref().clone())
                        .unwrap_or_default();
                    let okn = list.iter().filter(|s| s.ok()).count();
                    palingenesis_core::log::info(
                        "scan",
                        &format!(
                            "扫描 {}：共 {} 个文件，可读 {} 个",
                            app.scan_root,
                            list.len(),
                            okn
                        ),
                    );
                    for s in &list {
                        if s.ok() {
                            palingenesis_core::log::info(
                                "scan",
                                &format!(
                                    "· {}（{}）",
                                    s.file_name,
                                    s.os_label.clone().unwrap_or_else(|| "?".into())
                                ),
                            );
                        } else {
                            palingenesis_core::log::warn(
                                "scan",
                                &format!(
                                    "· {} 读不出来：{}",
                                    s.file_name,
                                    s.error.clone().unwrap_or_else(|| "未知原因".into())
                                ),
                            );
                        }
                    }
                }
                // 记下这次的目录指纹：之后 ISO\ 再变（复制进新镜像）就自动重扫
                app.img_sig = palingenesis_core::images::dir_signature(&app.scan_root);
                app.img_watch_sig = 0;
                app.img_watch_hits = 0;
                // 选中逻辑统一在 state：按路径（img_want_path / img_sel_path）找同一个
                // 镜像与版本（edition_key）；找不到才回退并提示，不按旧下标猜。
                app.finish_image_scan_selection();
                app.refresh_driver_snapshot();
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_PICK_MANY => {
            // 「浏览…」/拖放：一批镜像已探测完
            if let Some(app) = app_of(hwnd) {
                let p = lparam.0 as *mut (usize, Vec<palingenesis_core::images::ImageSource>);
                if !p.is_null() {
                    let (page, items) = unsafe { *Box::from_raw(p) };
                    app.add_picked_images(page, &items);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            // 从资源管理器拖进来的文件（可多个）
            let hdrop = HDROP(wparam.0 as *mut std::ffi::c_void);
            let mut paths: Vec<String> = Vec::new();
            let n = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
            for i in 0..n {
                let len = unsafe { DragQueryFileW(hdrop, i, None) } as usize;
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                let got = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) } as usize;
                if got > 0 {
                    buf.truncate(got);
                    paths.push(String::from_utf16_lossy(&buf));
                }
            }
            unsafe { DragFinish(hdrop) };
            if let Some(app) = app_of(hwnd) {
                if !paths.is_empty() {
                    // 落在制作启动盘页 → 加进 PE 列表；其它页 → 统一去「系统安装 · 第 1 步」。
                    // 不再直接改 page/step：先过统一离开守卫（PE 准备中要确认），
                    // 再走与普通导航相同的离页清理（取消 PE 获取 / 清悬停等）。
                    let target = app.drop_page();
                    let will_move = target != app.page
                        || (app.page == state::PAGE_INSTALL && app.step != state::STEP_IMAGE);
                    if will_move && !confirm_leave(hwnd, app, target) {
                        return LRESULT(0);
                    }
                    app.navigate_for_drop();
                    let page = app.page;
                    start_pick_batch(hwnd.0 as isize, page, paths);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_SAVE_DIR => {
            // 「更改…」文件夹选择器回传（null = 用户取消）
            if let Some(app) = app_of(hwnd) {
                if let Some(dir) = take_picked_dir(lparam) {
                    app.dl_save_dir = state::norm_root(&dir);
                    app.dl_save_custom = true;
                    // 选完立即落盘（downloads.json 的 save_dir）
                    app.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("下载保存目录 → {}", app.dl_save_dir),
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_SCAN_DIR => {
            // 选完镜像扫描目录：改根 + 立即重扫
            if let Some(app) = app_of(hwnd) {
                if let Some(dir) = take_picked_dir(lparam) {
                    app.scan_root = state::norm_root(&dir);
                    app.scan_root_custom = true;
                    app.cancel_scan();
                    app.img_list.scroll = 0;
                    app.scroll = 0;
                    app.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("镜像扫描目录 → {}", app.scan_root),
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_REG_BK_DIR => {
            if let Some(app) = app_of(hwnd) {
                if let Some(dir) = take_picked_dir(lparam) {
                    let nd = state::norm_dir(&dir);
                    let default_dir = app.reg_backup_default_dir();
                    let store_vol = default_dir.chars().next().map(|c| c.to_ascii_uppercase());
                    let picked_vol = nd
                        .chars()
                        .next()
                        .filter(|&c| c != '\\')
                        .map(|c| c.to_ascii_uppercase());
                    let target_vol = app
                        .target()
                        .and_then(|p| p.vol.chars().next())
                        .map(|c| c.to_ascii_uppercase());
                    let unsafe_target = picked_vol.is_some() && picked_vol == target_vol;
                    let unsafe_g9 = app.adv_g9
                        && app.adv_g9_ok
                        && picked_vol.is_some()
                        && picked_vol != store_vol;
                    if unsafe_target || unsafe_g9 {
                        app.reg_backup_dir.clear();
                        let msg = if unsafe_target {
                            "所选文件夹位于将被格式化的目标分区，不能作为注册表备份位置。\n已改用存储分区默认位置。"
                        } else {
                            "已开启「清空其他硬盘」，所选文件夹所在磁盘会被清空。\n已改用存储分区默认位置。"
                        };
                        let wmsg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                        MessageBoxW(
                            hwnd,
                            windows::core::PCWSTR(wmsg.as_ptr()),
                            w!("注册表备份位置"),
                            MB_OK | MB_ICONWARNING,
                        );
                    } else if nd.eq_ignore_ascii_case(&default_dir) {
                        // 选中的正好是当前默认目录时就继续跟随存储分区，不固化盘符
                        app.reg_backup_dir.clear();
                    } else {
                        app.reg_backup_dir = nd;
                    }
                    app.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("注册表备份目录 → {}", app.reg_backup_preview_dir()),
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_DRIVER_DIR => {
            if let Some(app) = app_of(hwnd) {
                if let Some(dir) = take_picked_dir(lparam) {
                    app.opt_driver_dir = Some(state::norm_dir(&dir));
                    app.refresh_driver_snapshot();
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_REG_FILES => {
            if let Some(app) = app_of(hwnd) {
                let p = lparam.0 as *mut Vec<String>;
                if !p.is_null() {
                    let list = *Box::from_raw(p);
                    for f in list {
                        if !app.adv_reg_files.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                            app.adv_reg_files.push(f);
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_HOOK_FILE => {
            if let Some(app) = app_of(hwnd) {
                let id = wparam.0 as u8;
                if let Some(path) = take_picked_dir(lparam) {
                    match id {
                        1 => app.adv_f1.cmd = path,
                        2 => app.adv_f2.cmd = path,
                        3 => app.adv_f3.cmd = path,
                        _ => {}
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_PE_ISO => {
            // 制作启动盘：选完本地 PE 镜像（null = 用户取消）
            if let Some(app) = app_of(hwnd) {
                if let Some(path) = take_picked_dir(lparam) {
                    if let Err(e) = app.pe_set_custom(&path) {
                        let msg: Vec<u16> = e.encode_utf16().chain(std::iter::once(0)).collect();
                        MessageBoxW(
                            hwnd,
                            windows::core::PCWSTR(msg.as_ptr()),
                            w!("选择 PE 镜像"),
                            MB_OK | MB_ICONWARNING,
                        );
                    } else {
                        palingenesis_core::log::info(
                            "start",
                            &format!("手动选择 PE 镜像 → {}", app.pe_iso_path()),
                        );
                    }
                }
                sync_timers(hwnd, app);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_PEGET_PICK => {
            // 第 3 步：选完本地 PE 镜像（null = 用户取消，不改状态）
            if let Some(app) = app_of(hwnd) {
                let path = take_picked_dir(lparam);
                app.peget_accept_local_pick(path);
                sync_timers(hwnd, app);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_BL_BEK => {
            if let Some(app) = app_of(hwnd) {
                let path = take_picked_dir(lparam);
                let _ = app.bl_accept_bek(path);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_BK_DIR => {
            // 备份文件夹选择器回传（null = 用户取消）
            if let Some(app) = app_of(hwnd) {
                let retry = app.bk_pick_retry;
                app.bk_pick_retry = false;
                if let Some(dir) = take_picked_dir(lparam) {
                    app.bk_dir = state::norm_dir(&dir);
                    // 换了位置就别再挂着「上次取消」的回执。
                    app.bk_cancelled = false;
                    // 完成 / 失败态换位置 = 重新来过：旧结果不再对应新目录。
                    if app
                        .backup
                        .as_ref()
                        .map(|b| matches!(b.ph, state::BK_DONE | state::BK_FAIL))
                        .unwrap_or(false)
                    {
                        app.backup = None;
                    }
                    // 选完立即落盘（downloads.json 的 bk_dir），和下载目录同一个文件
                    app.save_dl();
                    // 从失败态来的选择器：新位置立即重开（不满足条件则留在待开始）。
                    if retry {
                        app.start_backup();
                        sync_timers(hwnd, app);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_APP_PE_IMAGES => {
            if let Some(app) = app_of(hwnd) {
                let list = unsafe {
                    *Box::from_raw(lparam.0 as *mut Vec<palingenesis_core::images::ImageSource>)
                };
                app.pe_images = Some(std::sync::Arc::new(list));
                app.pe_images_pending = false;
                let first_ok = app
                    .pe_images
                    .as_ref()
                    .and_then(|l| l.iter().position(|s| s.ok()));
                let cur_ok = app
                    .pe_images
                    .as_ref()
                    .and_then(|l| l.get(app.pe_img))
                    .map(|s| s.ok())
                    .unwrap_or(false);
                if !cur_ok {
                    app.pe_img = first_ok.unwrap_or(0);
                }
                app.img_list.scroll = 0;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // 窗口重新激活：两页都立即触发一次静默后台刷新（不闪骨架屏、不重置滚动）。
            if (wparam.0 & 0xFFFF) != 0 {
                if let Some(app) = app_of(hwnd) {
                    if app.page == state::PAGE_HARDWARE {
                        if app.hw.is_some() && !app.hw_pending {
                            let _ = app.hw_auto_refresh_now();
                        }
                    } else if app.page == state::PAGE_TOOLBOX
                        && app.pt_sub
                        && !app.pt_busy
                    {
                        let _ = app.pt_auto_refresh_now();
                    } else if app.page == state::PAGE_TOOLBOX && app.bl.open {
                        let _ = app.bl_auto_refresh_now();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE => {
            // 磁盘布局 / 卷变化：硬件页与分区页都立即触发静默刷新，并作废旧代号结果。
            if let Some(app) = app_of(hwnd) {
                if app.page == state::PAGE_HARDWARE {
                    if app.hw.is_some() && !app.hw_pending {
                        let _ = app.hw_auto_refresh_now();
                    } else {
                        // 没有可合并的快照：作废旧全量探测，下一次绘制重新派发。
                        app.hw_gen = app.hw_gen.wrapping_add(1);
                        app.hw_pending = false;
                        app.hw = None;
                        app.hw_anim_t0 = None;
                        app.hw_hover = None;
                        app.hw_hits.clear();
                        app.reset_hw_sys_state();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                } else if app.page == state::PAGE_TOOLBOX
                    && app.pt_sub
                    && !app.pt_busy
                {
                    let _ = app.pt_auto_refresh_now();
                } else if app.page == state::PAGE_TOOLBOX && app.bl.open {
                    let _ = app.bl_auto_refresh_now();
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // 只在系统主题/强调色变化时刷新；lparam 为 ImmersiveColorSet 或空。
            if lparam_is_immersive(lparam) {
                refresh_system_theme(hwnd);
            }
            LRESULT(0)
        }
        WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            refresh_system_theme(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            // 窗口拖到不同 DPI 的显示器：更新唯一的 UI_DPI 来源，Theme / 字体 / 9-slice
            // 才会跟着新 DPI 重算；旧实现只 SetWindowPos，界面仍用启动时的旧 DPI。
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if new_dpi != 0 {
                let zoom = zoom_percent();
                let mut eff = (((new_dpi as u64 * zoom as u64) / 100).max(1)) as u32;
                // 与启动一致：界面缩放后窗口放不进工作区就退回 100% 的该显示器 DPI，
                // 否则 Theme/字体仍按放大后的尺寸画，底部会被裁掉。
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    Some((
                        mi.rcWork.right - mi.rcWork.left,
                        mi.rcWork.bottom - mi.rcWork.top,
                    ))
                } else {
                    None
                };
                if let Some((ww, wh)) = work {
                    if theme::scaled_px(eff, BASE_WIDTH) > ww
                        || theme::scaled_px(eff, BASE_HEIGHT) > wh
                    {
                        eff = new_dpi.max(1);
                    }
                }
                UI_DPI.store(eff, std::sync::atomic::Ordering::Relaxed);
                let suggested = &*(lparam.0 as *const RECT);
                let mut target = *suggested;
                if eff != new_dpi {
                    // 建议矩形只按系统 DPI 缩放；带界面缩放时按生效 DPI 重算固定窗口大小。
                    let w = theme::scaled_px(eff, BASE_WIDTH);
                    let h = theme::scaled_px(eff, BASE_HEIGHT);
                    let cx = (suggested.left + suggested.right) / 2;
                    let cy = (suggested.top + suggested.bottom) / 2;
                    target = RECT {
                        left: cx - w / 2,
                        top: cy - h / 2,
                        right: cx - w / 2 + w,
                        bottom: cy - h / 2 + h,
                    };
                }
                // 新显示器工作区仍然放不下时收窄到工作区，避免底部被裁掉。
                if let Some((ww, wh)) = work {
                    let mut w = target.right - target.left;
                    let mut h = target.bottom - target.top;
                    if w > ww {
                        w = ww;
                    }
                    if h > wh {
                        h = wh;
                    }
                    let cx = (target.left + target.right) / 2;
                    let cy = (target.top + target.bottom) / 2;
                    target = RECT {
                        left: cx - w / 2,
                        top: cy - h / 2,
                        right: cx - w / 2 + w,
                        bottom: cy - h / 2 + h,
                    };
                }
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    target.left,
                    target.top,
                    target.right - target.left,
                    target.bottom - target.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(app) = app_of(hwnd) {
                if let Some((k, grab)) = app.sbar_drag {
                    let y = (lparam.0 >> 16) as i16 as i32;
                    app.sbar_scroll_to(k, y - grab);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if !app.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    app.tracking_mouse = true;
                }
                let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
                if app.bl_modal_active() {
                    let mut dirty = false;
                    if app.pt_hover.take().is_some() {
                        dirty = true;
                    }
                    if app.hover.is_some() && app.hit(x, y) != app.hover {
                        dirty = true;
                    }
                    let hit = app.hit(x, y).filter(|id| {
                        !matches!(
                            app.elems.get(*id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        )
                    });
                    if app.hover != hit {
                        app.hover = hit;
                        dirty = true;
                    }
                    if dirty {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if app.bl_busy() {
                    let mut dirty = false;
                    if app.hover.take().is_some() {
                        dirty = true;
                    }
                    if app.pt_hover.take().is_some() {
                        dirty = true;
                    }
                    if dirty {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    // 模态：只允许弹窗自己的控件悬停；底片 Blank 不显示 hover。
                    let mut dirty = app.pt_hover.take().is_some();
                    if app.pt_banner_hover {
                        app.pt_set_banner_hover(false);
                        dirty = true;
                    }
                    let hit = app.hit(x, y).filter(|id| {
                        !matches!(
                            app.elems.get(*id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        )
                    });
                    if app.hover != hit {
                        app.hover = hit;
                        dirty = true;
                    }
                    if dirty {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_busy {
                    let mut dirty = app.pt_hover.take().is_some();
                    if app.hover.take().is_some() {
                        dirty = true;
                    }
                    if app.pt_banner_hover {
                        app.pt_set_banner_hover(false);
                        dirty = true;
                    }
                    if dirty {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX {
                    let pt_hit = app.pt_part_at(x, y);
                    if app.pt_hover != pt_hit {
                        app.pt_hover = pt_hit;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    let bh = app.pt_banner_hovered(x, y);
                    if app.pt_banner_hover != bh {
                        app.pt_set_banner_hover(bh);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                let hit = app.hit(x, y);
                if app.hover != hit {
                    app.hover = hit;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                let hw_hit = app.hw_part_at(x, y);
                if app.hw_hover != hw_hit {
                    app.hw_hover = hw_hit;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Some(app) = app_of(hwnd) {
                app.tracking_mouse = false;
                if app.hover.is_some() {
                    app.hover = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if app.hw_hover.is_some() {
                    app.hw_hover = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if app.pt_hover.take().is_some() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                if app.pt_banner_hover {
                    app.pt_set_banner_hover(false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(app) = app_of(hwnd) {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                if app.bl_modal_active() {
                    let hand = app.hit(pt.x, pt.y).is_some_and(|id| {
                        !matches!(
                            app.elems.get(id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        )
                    });
                    if hand {
                        SetCursor(LoadCursorW(None, IDC_HAND).unwrap());
                        return LRESULT(1);
                    }
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                if app.bl_busy() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    let hand = app.hit(pt.x, pt.y).is_some_and(|id| {
                        !matches!(
                            app.elems.get(id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        )
                    });
                    if hand {
                        SetCursor(LoadCursorW(None, IDC_HAND).unwrap());
                        return LRESULT(1);
                    }
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_busy {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_part_at(pt.x, pt.y).is_some() {
                    SetCursor(LoadCursorW(None, IDC_HAND).unwrap());
                    return LRESULT(1);
                }
                if app.sbar_at(pt.x, pt.y).is_some() {
                    SetCursor(LoadCursorW(None, IDC_SIZENS).unwrap());
                    return LRESULT(1);
                }
                if app.hit(pt.x, pt.y).is_some() {
                    SetCursor(LoadCursorW(None, IDC_HAND).unwrap());
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(app) = app_of(hwnd) {
                let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
                // 标题栏按钮（模态打开或写盘锁定期间标题栏被遮罩覆盖，不再响应）。
                let titlebar_locked = app.page == state::PAGE_TOOLBOX
                    && (app.pt_modal.is_some()
                        || app.pt_busy
                        || app.bl_modal_active()
                        || app.bl_busy());
                if !titlebar_locked {
                    let t = theme::LIGHT.scaled(ui_dpi(hwnd));
                    let (w, _) = client_size(hwnd);
                    let btns = titlebar_buttons(&t, w);
                    for (i, b) in btns.iter().enumerate() {
                        if x >= b.left && x < b.right && y >= b.top && y < b.bottom {
                            // 固定尺寸窗口：只有最小化 / 关闭。
                            match i {
                                0 => {
                                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                                }
                                _ => {
                                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                                }
                            }
                            return LRESULT(0);
                        }
                    }
                }
                // 工具箱 · BitLocker 解锁：凭证弹窗 / 进度页锁定。
                if app.bl_modal_active() {
                    if app.bl_busy() {
                        return LRESULT(0);
                    }
                    if let Some(id) = app.hit(x, y) {
                        if !matches!(
                            app.elems.get(id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        ) {
                            app.pressed = Some(id);
                            app.focus = Some(id);
                            app.kbd = false;
                            SetCapture(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
                if app.bl_busy() {
                    return LRESULT(0);
                }
                // 工具箱 · 磁盘分区：模态优先，只允许命中弹窗自身控件（底片 Blank 吞掉其余点击）。
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    let hit = app.hit(x, y);
                    if app.pt_modal_dd.is_some() {
                        let is_dd = hit.is_some_and(|id| {
                            matches!(
                                app.elems.get(id).map(|e| e.kind),
                                Some(ElemKind::Act(
                                    Action::PtDdOpen(_) | Action::PtDdPick(_, _)
                                ))
                            )
                        });
                        if !is_dd {
                            let _ = app.pt_dd_close();
                            app.pressed = None;
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                    }
                    if let Some(id) = hit {
                        if !matches!(
                            app.elems.get(id).map(|e| e.kind),
                            Some(ElemKind::Blank)
                        ) {
                            app.pressed = Some(id);
                            app.focus = Some(id);
                            app.kbd = false;
                            SetCapture(hwnd);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
                // 分区操作执行中：窗口内所有点击都吞掉。
                if app.page == state::PAGE_TOOLBOX && app.pt_busy {
                    return LRESULT(0);
                }
                // 更新结果弹窗打开时，只允许点弹窗自己的按钮；不要命中后面的滚动条/硬件行。
                if app.update_dialog.is_some() {
                    if let Some(id) = app.hit(x, y) {
                        app.pressed = Some(id);
                        app.focus = Some(id);
                        app.kbd = false;
                        SetCapture(hwnd);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                // 高级选项保存确认弹窗打开时，同样只允许点弹窗自己的按钮。
                if app.adv_confirm {
                    if let Some(id) = app.hit(x, y) {
                        app.pressed = Some(id);
                        app.focus = Some(id);
                        app.kbd = false;
                        SetCapture(hwnd);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                // 硬件页多系统切换弹层打开时，也只允许命中弹层自己的元素（遮罩 / 列表行 / 按钮）。
                if app.hw_sys_open {
                    if let Some(id) = app.hit(x, y) {
                        app.pressed = Some(id);
                        app.focus = Some(id);
                        app.kbd = false;
                        SetCapture(hwnd);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                // 可拖拽滚动条优先
                if let Some((k, g)) = app.sbar_at(x, y) {
                    let grab = app.sbar_begin(k, g, y);
                    app.sbar_drag = Some((k, grab));
                    app.kbd = false;
                    app.adv_text_focus = None;
                    SetCapture(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                // 工具箱 · 磁盘分区：点分区条 / 明细行直接选中。
                if app.page == state::PAGE_TOOLBOX {
                    if let Some((k, _src)) = app.pt_part_at(x, y) {
                        app.pressed = None;
                        app.kbd = false;
                        app.adv_text_focus = None;
                        app.pt_hover = None;
                        let _ = app.do_action(Action::PtSelect(k));
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }
                if let Some(id) = app.hit(x, y) {
                    // 点到输入框以外的任何元素都立即失焦。
                    let is_field = matches!(
                        app.elems.get(id).map(|e| e.kind),
                        Some(ElemKind::Act(Action::AdvField(_)))
                    );
                    if !is_field && app.adv_text_focus.is_some() {
                        app.adv_text_focus = None;
                    }
                    app.pressed = Some(id);
                    app.focus = Some(id);
                    // 鼠标操作不显示焦点环。
                    app.kbd = false;
                    SetCapture(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    // 点击空白处让高级选项输入框失焦。
                    if app.adv_text_focus.take().is_some() {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    // 点空白收起弹层；点在队列面板内部不算空白，不收起
                    let (lx, ly) = (x - app.origin_x, y - app.origin_y);
                    let qr = app.queue_rect;
                    let inside_queue = app.queue_open
                        && lx >= qr.left
                        && lx < qr.right
                        && ly >= qr.top
                        && ly < qr.bottom;
                    if !inside_queue && (app.dd_open.is_some() || app.move_menu || app.queue_open) {
                        app.dd_open = None;
                        app.move_menu = false;
                        app.queue_open = false;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(app) = app_of(hwnd) {
                if app.sbar_drag.take().is_some() {
                    let _ = ReleaseCapture();
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if app.pressed.is_some() {
                    let _ = ReleaseCapture();
                    let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
                    if app.hit(x, y) == app.pressed {
                        if let Some(id) = app.pressed {
                            let kind = app.elems.get(id).map(|e| e.kind);
                            // 部署中离开安装页需确认（Nav / GoPage / GoDownload 共用）。
                            if let Some(target) = nav_target(kind) {
                                if target != app.page && !confirm_leave(hwnd, app, target) {
                                    app.pressed = None;
                                    let _ = InvalidateRect(hwnd, None, false);
                                    return LRESULT(0);
                                }
                            }
                            if let Some(ElemKind::Act(a)) = kind {
                                if a.is_platform() {
                                    platform_action(hwnd, app, a);
                                }
                            }
                            if app.activate(id) {
                                sync_timers(hwnd, app);
                                if let Some(ElemKind::Act(a)) = kind {
                                    post_action(hwnd, app, a);
                                }
                            }
                        }
                    }
                    app.pressed = None;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(app) = app_of(hwnd) {
                if app.update_dialog.is_some() {
                    return LRESULT(0);
                }
                let delta = (wparam.0 >> 16) as i16 as i32;
                let t = theme::LIGHT.scaled(ui_dpi(hwnd));
                if app.bl_modal_active() {
                    return LRESULT(0);
                }
                if app.bl_busy() {
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.bl.open {
                    let mut pt = POINT {
                        x: lparam.0 as i16 as i32,
                        y: (lparam.0 >> 16) as i16 as i32,
                    };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    let (lx, ly) = (pt.x - app.origin_x, pt.y - app.origin_y);
                    if let Some(r) = app.bl.tabs_rect {
                        if app.bl.tabs_max > 0
                            && lx >= r.left
                            && lx < r.right
                            && ly >= r.top
                            && ly < r.bottom
                        {
                            let step = t.px(56);
                            app.bl.tab_scroll = (app.bl.tab_scroll - delta.signum() * step)
                                .clamp(0, app.bl.tabs_max);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                    }
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    if app.pt_modal_dd.is_some() {
                        if app.pt_busy {
                            return LRESULT(0);
                        }
                        let mut pt = POINT {
                            x: lparam.0 as i16 as i32,
                            y: (lparam.0 >> 16) as i16 as i32,
                        };
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let in_dd = app.pt_modal_dd_rect.is_some_and(|r| {
                            pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
                        });
                        if in_dd && app.pt_dd_scroll_max > 0 {
                            let step = -delta.signum();
                            if app.pt_dd_scroll_by(step) {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            return LRESULT(0);
                        }
                        let _ = app.pt_dd_close();
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if app.pt_busy {
                        return LRESULT(0);
                    }
                    let mut pt = POINT {
                        x: lparam.0 as i16 as i32,
                        y: (lparam.0 >> 16) as i16 as i32,
                    };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    let inside = app.pt_modal_scroll_rect.is_some_and(|r| {
                        pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
                    });
                    if inside {
                        let step = t.px(48);
                        if let Some(m) = app.pt_modal.as_mut() {
                            let max = m.max_scroll.max(0);
                            m.scroll = (m.scroll - delta.signum() * step).clamp(0, max);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_busy {
                    return LRESULT(0);
                }
                if app.adv_confirm {
                    let step = t.px(48);
                    let max = app.adv_confirm_max.max(0);
                    app.adv_confirm_scroll =
                        (app.adv_confirm_scroll - delta.signum() * step).clamp(0, max);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if app.hw_sys_open {
                    let step = t.px(48);
                    let max = app.hw_sys_max.max(0);
                    app.hw_sys_scroll = (app.hw_sys_scroll - delta.signum() * step).clamp(0, max);
                    app.hw_sys_reveal = false;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                // 命中列表内滚区时优先滚列表，否则滚整页。
                let mut pt = POINT {
                    x: lparam.0 as i16 as i32,
                    y: (lparam.0 >> 16) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let (lx, ly) = (pt.x - app.origin_x, pt.y - app.origin_y);
                let hit = |a: &state::ScrollArea| {
                    a.active
                        && lx >= a.rect.left
                        && lx < a.rect.right
                        && ly >= a.rect.top
                        && ly < a.rect.bottom
                };
                if app.page == state::PAGE_TOOLBOX {
                    let log_hit = app.pt_banner_log_rect.is_some_and(|r| {
                        pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
                    });
                    if log_hit && app.pt_log_max > 0 {
                        let step = t.px(28);
                        app.pt_banner_log_scroll = (app.pt_banner_log_scroll
                            - delta.signum() * step)
                            .clamp(0, app.pt_log_max);
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }
                if app.queue_open {
                    let r = app.queue_rect;
                    if lx >= r.left && lx < r.right && ly >= r.top && ly < r.bottom {
                        let max = app.dl_queue.len().saturating_sub(state::QUEUE_VISIBLE);
                        if delta > 0 {
                            app.queue_scroll = app.queue_scroll.saturating_sub(1);
                        } else {
                            app.queue_scroll = (app.queue_scroll + 1).min(max);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                }
                if hit(&app.log_view) {
                    // 展开日志盒内部滚动：鼠标在盒内时只滚日志，不带动整页。
                    let step = t.px(36);
                    app.log_view.scroll =
                        (app.log_view.scroll - delta.signum() * step).clamp(0, app.log_view.max);
                } else if hit(&app.img_list) {
                    let step = t.px(30);
                    app.img_list.scroll =
                        (app.img_list.scroll - delta.signum() * step).clamp(0, app.img_list.max);
                } else if hit(&app.ed_list) {
                    let step = t.px(30);
                    app.ed_list.scroll =
                        (app.ed_list.scroll - delta.signum() * step).clamp(0, app.ed_list.max);
                } else if hit(&app.pe_list) {
                    let step = t.px(48);
                    app.pe_list.scroll =
                        (app.pe_list.scroll - delta.signum() * step).clamp(0, app.pe_list.max);
                } else {
                    let step = t.px(48);
                    let view_h = app.viewport.bottom - app.viewport.top;
                    let max = (app.content_h + t.content_top - view_h).max(0);
                    app.scroll = (app.scroll - delta.signum() * step).clamp(0, max);
                }
                app.hw_hover = None;
                if app.page == state::PAGE_TOOLBOX {
                    app.pt_hover = None;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(app) = app_of(hwnd) {
                let key = VIRTUAL_KEY(wparam.0 as u16);
                // 硬件页多系统切换弹层是模态的：Esc 取消，Enter 确认，Up/Down 切换草拟选中。
                if app.hw_sys_open {
                    match key {
                        VK_ESCAPE => {
                            let _ = app.do_action(Action::HwSysCancel);
                        }
                        VK_RETURN => {
                            let _ = app.do_action(Action::HwSysConfirm);
                        }
                        VK_UP | VK_DOWN => {
                            let n = app.hw.as_ref().map(|s| s.installed.len()).unwrap_or(0);
                            if n > 1 {
                                let d = if key == VK_UP { -1 } else { 1 };
                                let cur = app.hw_sys_draft as i32;
                                let next = (cur + d).clamp(0, n as i32 - 1) as usize;
                                if next != app.hw_sys_draft {
                                    let _ = app.do_action(Action::HwSysDraft(next));
                                }
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                // 高级选项保存确认弹窗是模态的：Esc 返回修改，Enter 确认保存。
                if app.adv_confirm {
                    match key {
                        VK_ESCAPE => {
                            let _ = app.do_action(Action::AdvConfirmBack);
                        }
                        VK_RETURN => {
                            let _ = app.do_action(Action::AdvConfirmSave);
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                // 更新结果弹窗是模态的：只允许 Esc 关闭，其他按键不落到后方页面。
                if app.update_dialog.is_some() {
                    // 二级确认框打开时：Esc 返回下载完成弹窗，Enter 触发主按钮。
                    if let Some(confirm) = app.update_confirm {
                        match key {
                            VK_ESCAPE => {
                                app.update_confirm = None;
                                app.focus = None;
                                app.kbd = false;
                                app.hover = None;
                            }
                            VK_RETURN => {
                                if matches!(confirm, super::update::UpdateConfirm::Install) {
                                    platform_action(hwnd, app, Action::UpdateDialogConfirmInstall);
                                } else {
                                    app.update_confirm = None;
                                    app.focus = None;
                                    app.kbd = false;
                                    app.hover = None;
                                }
                            }
                            _ => {}
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if key == VK_ESCAPE {
                        let downloading = matches!(
                            app.update_dialog.as_ref().map(|n| &n.outcome),
                            Some(Ok(super::update::CheckOutcome::Downloading { .. }))
                        );
                        if downloading {
                            super::update::cancel_update_download();
                        } else {
                            app.update_dialog = None;
                            app.update_confirm = None;
                            app.focus = None;
                            app.kbd = false;
                            app.hover = None;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                // 工具箱 · BitLocker 解锁：凭证弹窗 / 进度页 / 子页键盘。
                if app.bl_modal_active() {
                    let busy = app.bl_busy();
                    match key {
                        VK_TAB if !busy => {
                            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            app.kbd = true;
                            if let Some(start) = app.bl.modal_elem_start {
                                app.cycle_focus_range(start, app.elems.len(), !shift);
                            }
                        }
                        VK_ESCAPE if !busy => {
                            let _ = app.do_action(Action::BlCloseModal);
                        }
                        VK_RETURN if !busy => {
                            let _ = app.do_action(Action::BlSubmitCred);
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if app.bl_busy() {
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.bl.open {
                    match key {
                        VK_TAB => {
                            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            app.kbd = true;
                            if let Some((start, end)) = app.bl.sub_elem_range {
                                app.cycle_focus_range(start, end, !shift);
                            } else {
                                app.cycle_focus(!shift);
                            }
                        }
                        VK_ESCAPE => {
                            let _ = app.do_action(Action::BlBack);
                        }
                        VK_LEFT | VK_RIGHT => {
                            if !app.bl.disks.is_empty() {
                                let cur = app
                                    .bl
                                    .selected
                                    .and_then(|sel| {
                                        app.bl.disks.iter().position(|d| d.index == sel)
                                    })
                                    .unwrap_or(0);
                                let next = if key == VK_RIGHT {
                                    (cur + 1).min(app.bl.disks.len() - 1)
                                } else {
                                    cur.saturating_sub(1)
                                };
                                let idx = app.bl.disks[next].index;
                                let _ = app.do_action(Action::BlSelectDisk(idx));
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                // 工具箱 · 磁盘分区：模态优先（Tab 焦点锁在模态内 / Esc 关闭 / Enter 主按钮）。
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    match key {
                        VK_TAB => {
                            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            app.kbd = true;
                            if let Some(start) = app.pt_modal_elem_start {
                                app.cycle_focus_range(start, app.elems.len(), !shift);
                                app.pt_sync_text_focus();
                            }
                        }
                        VK_ESCAPE => {
                            let _ = app.do_action(Action::PtCloseModal);
                        }
                        VK_RETURN => {
                            let enabled = match (app.pt_modal.as_ref(), app.pt_view.as_ref()) {
                                (Some(m), Some(v)) => !app.pt_busy && m.primary_enabled(v),
                                _ => false,
                            };
                            if enabled {
                                let level2 = app
                                    .pt_modal
                                    .as_ref()
                                    .is_some_and(|m| m.level == 2);
                                let act = if level2 {
                                    Action::PtRun
                                } else {
                                    Action::PtConfirm
                                };
                                let _ = app.do_action(act);
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if app.page == state::PAGE_TOOLBOX && app.pt_sub {
                    if app.pt_busy {
                        return LRESULT(0);
                    }
                    match key {
                        VK_TAB => {
                            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            app.kbd = true;
                            if let Some((start, end)) = app.pt_sub_elem_range {
                                app.cycle_focus_range(start, end, !shift);
                            } else {
                                app.cycle_focus(!shift);
                            }
                        }
                        VK_ESCAPE => {
                            let _ = app.do_action(Action::PtBack);
                        }
                        VK_UP | VK_DOWN => {
                            let keys: Vec<PtKey> = app
                                .pt_view
                                .as_ref()
                                .map(|v| {
                                    let mut out = Vec::new();
                                    for d in &v.disks {
                                        if d.removable || d.layout_failed || d.dynamic {
                                            continue;
                                        }
                                        for p in &d.parts {
                                            out.push(p.key);
                                        }
                                    }
                                    out
                                })
                                .unwrap_or_default();
                            if !keys.is_empty() {
                                let cur = app
                                    .pt_key
                                    .and_then(|k| keys.iter().position(|x| *x == k));
                                let next = match (cur, key) {
                                    (Some(i), VK_DOWN) => (i + 1).min(keys.len() - 1),
                                    (Some(i), _) => i.saturating_sub(1),
                                    (None, VK_DOWN) => 0,
                                    (None, _) => keys.len() - 1,
                                };
                                if cur != Some(next) {
                                    let _ = app.do_action(Action::PtSelect(keys[next]));
                                }
                            }
                        }
                        VK_RETURN | VK_SPACE => {
                            // 焦点在子页按钮 / 链接 / 分区行上时先按其语义处理；
                            // 无焦点时回退到当前选中分区行（默认动作排除危险操作）。
                            let focused = app.focus.and_then(|id| {
                                let in_range = app
                                    .pt_sub_elem_range
                                    .is_some_and(|(s, e)| id >= s && id < e);
                                if in_range && app.elems.get(id).is_some_and(|e| e.enabled) {
                                    Some(id)
                                } else {
                                    None
                                }
                            });
                            let mut generic_focus: Option<usize> = None;
                            let mut row_key: Option<PtKey> = None;
                            if let Some(id) = focused {
                                let kind = app.elems.get(id).map(|e| e.kind);
                                if let Some(ElemKind::Act(Action::PtSelect(k))) = kind {
                                    // 键盘 Enter/Space 用于确认当前行，不做同项 toggle 取消固定。
                                    if app.pt_key != Some(k) {
                                        let _ = app.activate(id);
                                    }
                                    row_key = Some(k);
                                } else {
                                    generic_focus = Some(id);
                                }
                            } else {
                                row_key = app.pt_key;
                            }
                            if let Some(id) = generic_focus {
                                let kind = app.elems.get(id).map(|e| e.kind);
                                if let Some(target) = nav_target(kind) {
                                    if target != app.page && !confirm_leave(hwnd, app, target) {
                                        return LRESULT(0);
                                    }
                                }
                                if let Some(ElemKind::Act(a)) = kind {
                                    if a.is_platform() {
                                        platform_action(hwnd, app, a);
                                    }
                                }
                                if app.activate(id) {
                                    sync_timers(hwnd, app);
                                    if let Some(ElemKind::Act(a)) = kind {
                                        post_action(hwnd, app, a);
                                    }
                                }
                            } else if let Some(k) = row_key {
                                let mut open: Option<Action> = None;
                                if let Some(view) = app.pt_view.as_ref() {
                                    if let Some((disk, p)) = view.find_part(k) {
                                        if disk.removable || disk.layout_failed || disk.dynamic {
                                            // 这些盘没有可操作分区。
                                        } else if p.is_unalloc() {
                                            if create_block_reason(disk, p).is_none() {
                                                open = Some(Action::PtOpen(PtOpKind::Create, p.key));
                                            }
                                        } else if let Some(a) =
                                            data_actions(disk, p, view.pe)
                                                .into_iter()
                                                .find(|a| a.ok && !a.danger)
                                        {
                                            open = Some(Action::PtOpen(a.kind.op(), p.key));
                                        }
                                    }
                                }
                                if let Some(a) = open {
                                    let _ = app.do_action(a);
                                }
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                match key {
                    VK_TAB => {
                        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                        app.kbd = true;
                        app.cycle_focus(!shift);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    VK_RETURN | VK_SPACE => {
                        if let Some(id) = app.focus {
                            if app.elems.get(id).map(|e| e.enabled).unwrap_or(false) {
                                let kind = app.elems.get(id).map(|e| e.kind);
                                if let Some(target) = nav_target(kind) {
                                    if target != app.page && !confirm_leave(hwnd, app, target) {
                                        return LRESULT(0);
                                    }
                                }
                                if let Some(ElemKind::Act(a)) = kind {
                                    if a.is_platform() {
                                        platform_action(hwnd, app, a);
                                    }
                                }
                                if app.activate(id) {
                                    sync_timers(hwnd, app);
                                    if let Some(ElemKind::Act(a)) = kind {
                                        post_action(hwnd, app, a);
                                    }
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                    VK_ESCAPE => {
                        // 版本列表是子视图，ESC 也要能退出
                        if app.st_ver_open {
                            app.slide(-1);
                            app.st_ver_open = false;
                            app.st_ver_pending = None;
                        }
                        // 还原空间：确认 / 失败页 ESC = 返回（正在还原时不许退，别把进度藏起来）
                        if app.st_r_open && app.st_r_ctl.is_none() && app.st_r.is_none() {
                            app.st_r_open = false;
                            app.st_r_err = None;
                            app.st_r_ok = false;
                            app.st_r_target = None;
                            app.slide(-1);
                        }
                        if app.adv_open {
                            // 与「取消」按钮走同一路径：丢弃未保存的编辑并恢复进入时的快照。
                            let _ = app.do_action(Action::AdvCancel);
                        }
                        app.dd_open = None;
                        app.move_menu = false;
                        app.queue_open = false;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(app) = app_of(hwnd) {
                // 工具箱 · BitLocker 凭证弹窗：输入框（含退格）进入恢复密码 / BitLocker 密码。
                if app.bl_modal_active() {
                    if !app.bl_busy() {
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if app.bl_handle_char(ch) {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                    return LRESULT(0);
                }
                // 工具箱 · 磁盘分区模态：输入框（含退格）经 pt_handle_char 进入草稿。
                if app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some() {
                    if !app.pt_busy {
                        if let Some(ch) = char::from_u32(wparam.0 as u32) {
                            if app.pt_handle_char(ch) {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                    return LRESULT(0);
                }
                if app.adv_confirm || app.hw_sys_open {
                    return LRESULT(0);
                }
                if app.adv_open {
                    if app.adv_handle_char(wparam.0 as u16) {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            if let Some(app) = app_of(hwnd) {
                if app.tick(wparam.0) {
                    sync_timers(hwnd, app);
                    let mut reboot_handled = false;
                    if app.take_prep_restart() {
                        // 桌面准备完成倒计时归零：立即重启，不再走手动按钮的 3 秒缓冲。
                        app.mark_deploy_restarting(true);
                        if !app.qa_sim {
                            let _ = reboot_or_report(hwnd, "进入 PE 部署的自动重启");
                        }
                        reboot_handled = true;
                    }
                    if app.take_pe_reboot_due() {
                        // PE 完成页倒计时归零：由界面主动强制重启。以前依赖预排 shutdown，
                        // 预排失败或取消后重排竞态时界面会一直停在 00。失败会弹窗，不再静默。
                        if !app.qa_sim {
                            let _ = reboot_or_report(hwnd, "PE 部署完成后的自动重启");
                        }
                        reboot_handled = true;
                    }
                    if reboot_handled {
                        return LRESULT(0);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            // 固定尺寸窗口：最小 = 最大 = 1000×680（按 DPI 缩放），
            // 系统拖拽/贴边吸附/放大都会被夹回这个尺寸；屏幕更小时按工作区收窄。
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = ui_dpi(hwnd);
            let scale = |v: i32| theme::scaled_px(dpi, v);
            let (mut w, mut h) = (scale(BASE_WIDTH), scale(BASE_HEIGHT));
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                let wa = mi.rcWork;
                if w > wa.right - wa.left {
                    w = (wa.right - wa.left).max(320);
                }
                if h > wa.bottom - wa.top {
                    h = (wa.bottom - wa.top).max(240);
                }
            }
            info.ptMinTrackSize = POINT { x: w, y: h };
            info.ptMaxTrackSize = POINT { x: w, y: h };
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            // 关机/注销前同样必须先终止 PE 部署；部署中不允许系统结束本会话。
            if let Some(app) = app_of(hwnd) {
                // 磁盘分区操作正在写盘：不允许关机/注销打断。
                if app.pt_busy {
                    let _ = MessageBoxW(
                        hwnd,
                        w!("磁盘分区操作正在执行并写入目标磁盘，不能关机或重启。\n\n请等待操作完成后再试。"),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    return LRESULT(0);
                }
                // BitLocker 解锁 / 解密正在执行：不允许关机或注销打断。
                if app.bl_busy() {
                    let _ = MessageBoxW(
                        hwnd,
                        w!("BitLocker 解锁正在执行并写入磁盘，不能关机或重启。\n\n请等待解锁完成后再试。"),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    return LRESULT(0);
                }
                // 桌面端已就绪并正在调用自己的重启时（pe_restarting）放行；
                // 其它关机/重启请求一律要求先撤销 PE 引导或等部署停止。
                let desktop_pending = app.pe_setup_locks_close() && !app.pe_restarting;
                // 成功完成后即使 worker 还在收尾，也不能再挡重启；否则自动重启会被自己否决并卡在 00。
                if app.pe_deploy_blocks_shutdown() || desktop_pending {
                    let msg = if app.pe_setup_locks_close() {
                        if app.pe_setup_ready() {
                            "PE 部署已准备就绪，正在等待重启。\n\n请使用界面上的「立即重启，继续部署」继续；如要取消，请先点「撤销 PE 引导」。"
                        } else {
                            "桌面端 PE 部署准备尚未结束，不能关机或重启。\n\n请先点击底部的「撤销 PE 引导」，等撤销完成后再关机。"
                        }
                    } else if palingenesis_core::deploy::pe_cancel_requested() {
                        "正在终止当前部署，部署尚未停止。\n\n请等待部署停止后再关机或重启。"
                    } else if app
                        .pe_prog_view()
                        .is_some_and(|p| !p.done && p.err.is_none() && p.phase <= 1)
                    {
                        "PE 部署仍在进行，不能关机或重启。\n\n请先点击底部的「取消部署」，等部署停止后再关机。"
                    } else {
                        "已进入重建引导阶段，此阶段不能取消，也不能关机或重启。\n\n请等待部署完成。"
                    };
                    let text = wide_null(msg);
                    let _ = MessageBoxW(
                        hwnd,
                        windows::core::PCWSTR(text.as_ptr()),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    return LRESULT(0);
                }
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            // 关窗统一安全收尾：先按统一活动任务表确认（备份 / PE 准备 / 下载 / PE 写盘 / 还原…），
            // 再取消并等待所有可取消的后台 worker / 子进程退出，最后才 DestroyWindow。
            if let Some(app) = app_of(hwnd) {
                // 磁盘分区操作正在写盘：窗口锁定，必须等操作完成。
                if app.pt_busy {
                    let _ = MessageBoxW(
                        hwnd,
                        w!("磁盘分区操作正在执行并写入目标磁盘，窗口已锁定，不能关闭。\n\n请等待操作完成后再关闭窗口。"),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    return LRESULT(0);
                }
                // BitLocker 解锁进行中 / 进度页：窗口锁定，必须等解锁完成。
                if app.bl_busy() {
                    let _ = MessageBoxW(
                        hwnd,
                        w!("BitLocker 解锁正在进行，窗口已锁定，不能关闭。\n\n请等待解锁完成后再关闭窗口。"),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    return LRESULT(0);
                }
                // BitLocker 凭证弹窗 / 磁盘分区模态打开时窗口同样锁定。
                if app.bl_modal_active() || (app.page == state::PAGE_TOOLBOX && app.pt_modal.is_some()) {
                    return LRESULT(0);
                }
                if app.qa_sim {
                    // QA 视觉模拟没有真实后台任务：直接关闭，不进入取消/清理流程。
                    app.save_dl();
                } else {
                    // PE 真部署期间强制锁窗：不能直接销毁窗口，必须先在界面点“取消部署”，
                    // 等部署 worker 真正退出后才能关闭；否则会留下半写入的目标盘。
                    // 完成页倒计时现在由本界面驱动（不再预排系统 shutdown），倒计时期间不能靠关窗把自动重启丢掉。
                    let pe_countdown = app
                        .pe_prog_view()
                        .is_some_and(|p| p.done && p.err.is_none() && p.reboot_at.is_some());
                    if pe_countdown {
                        MessageBoxW(
                            hwnd,
                            w!("系统安装已完成，正在等待自动重启。\n\n倒计时期间不能关闭窗口。请等待倒计时结束，或点「立即重启」；需要稍后手动重启请点「取消自动重启」。"),
                            w!("Palingenesis"),
                            MB_OK | MB_ICONINFORMATION,
                        );
                        return LRESULT(0);
                    }
                    if app.pe_deploy_running() || app.pe_setup_locks_close() {
                        let msg = if app.pe_setup_locks_close() {
                            if app.pe_cancel_pending {
                                "正在撤销 PE 引导，清理尚未完成。\n\n必须等撤销完成后再关闭窗口。"
                            } else if app.pe_restarting {
                                "正在重启进入 PE 完成部署，窗口已锁定，不能关闭。"
                            } else if app.pe_setup_ready() {
                                "PE 部署已准备就绪，正在等待重启，窗口已锁定，不能关闭。\n\n要现在继续部署，请点「立即重启，继续部署」；要退出，请先点「撤销 PE 引导」，等撤销完成后再关闭窗口。"
                            } else {
                                "桌面端正在准备 PE 部署（写入 PE 负载 / 注册一次性引导），窗口已锁定，不能关闭。\n\n如需退出，请先点击底部的「撤销 PE 引导」，等撤销完成后再关闭窗口。"
                            }
                        } else if palingenesis_core::deploy::pe_cancel_requested() {
                            "正在终止当前部署，部署尚未停止。\n\n必须等部署停止后才能关闭窗口，请稍候再试。"
                        } else if app
                            .pe_prog_view()
                            .is_some_and(|p| !p.done && p.err.is_none() && p.phase <= 1)
                        {
                            "PE 部署仍在进行并正在写入目标磁盘，窗口已锁定，不能关闭。\n\n如需退出，请先点击底部的「取消部署」，等部署停止后再关闭窗口。\n\n直接关闭会让磁盘停在半完成状态。"
                        } else if app.pe_prog_view().is_some_and(|p| p.failed()) {
                            "部署已经失败，正在收尾，请稍候再关闭窗口。"
                        } else {
                            "已进入重建引导阶段，此阶段不能取消，请等待部署完成。\n\n窗口保持锁定，完成后会自动重启进入新系统。"
                        };
                        let text = wide_null(msg);
                        let _ = MessageBoxW(
                            hwnd,
                            windows::core::PCWSTR(text.as_ptr()),
                            w!("Palingenesis"),
                            MB_OK | MB_ICONWARNING,
                        );
                        return LRESULT(0);
                    }
                    let tasks = app.active_tasks();
                    if tasks.any() {
                        // QA 钩子：PAL_CLOSE_CONFIRM=yes 时跳过确认（自动化测试用）
                        let auto = std::env::var("PAL_CLOSE_CONFIRM")
                            .map(|v| v.eq_ignore_ascii_case("yes"))
                            .unwrap_or(false);
                        if !auto {
                            let msg = format!(
                                "以下任务正在进行：{}。\n关闭前会先取消并等待它们安全退出；PE 准备的撤销清理可能耗时。\n确定要关闭吗？",
                                tasks.summary()
                            );
                            let text = wide_null(&msg);
                            let r = MessageBoxW(
                                hwnd,
                                windows::core::PCWSTR(text.as_ptr()),
                                w!("Palingenesis"),
                                MB_OKCANCEL | MB_ICONWARNING,
                            );
                            if r != IDOK {
                                return LRESULT(0);
                            }
                        }
                    }
                    // 取消 + 等待（aria2 kill/wait、wimlib kill+join、PE 准备走 cancel_pe_setup）。
                    app.prepare_for_close();
                    let left = app.active_tasks();
                    if left.any() {
                        // 仍无法安全中断的任务（U 盘写入 / 还原，或极端超时）：
                        // 不能直接销毁窗口留下还在写盘的孤儿 worker / 子进程。
                        let msg = format!(
                            "以下任务仍在进行且无法安全中断：{}。\n请等待其完成后再关闭窗口。",
                            left.summary()
                        );
                        let text = wide_null(&msg);
                        let _ = MessageBoxW(
                            hwnd,
                            windows::core::PCWSTR(text.as_ptr()),
                            w!("Palingenesis"),
                            MB_OK | MB_ICONWARNING,
                        );
                        return LRESULT(0);
                    }
                    // 关窗前把下载队列写成暂停快照（下次启动可续传）。
                    app.save_dl();
                }
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// `WM_SETTINGCHANGE` 的 lparam 是否指向 `ImmersiveColorSet`（主题/强调色变化）。
/// lparam 为空（广播 / 旧系统）时也视为需要刷新。指针只在窗口过程消息期内有效。
unsafe fn lparam_is_immersive(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return true;
    }
    let p = lparam.0 as *const u16;
    if p.is_null() {
        return true;
    }
    let target: Vec<u16> = "ImmersiveColorSet".encode_utf16().collect();
    let mut i = 0usize;
    while i < 64 {
        let c = *p.add(i);
        if c == 0 {
            return i == target.len();
        }
        if target.get(i) != Some(&c) {
            return false;
        }
        i += 1;
    }
    false
}

/// 重新读取系统应用模式 / 强调色并请求重绘（`WM_SETTINGCHANGE` 等触发）。
pub(super) unsafe fn refresh_system_theme(hwnd: HWND) {
    let next = os_theme::system_theme();
    if let Some(app) = app_of(hwnd) {
        app.sys_theme = next;
        app.theme_window_dirty = true;
        let _ = InvalidateRect(hwnd, None, false);
    }
}

pub(crate) unsafe fn paint(hwnd: HWND) {
    let t0 = std::time::Instant::now();
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let (w, h) = client_size(hwnd);
    let dpi = ui_dpi(hwnd);

    let Some(app) = app_of(hwnd) else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    let t = app.resolved_theme().scaled(dpi);
    if app.theme_window_dirty {
        os_theme::apply_window_theme(hwnd, t.is_dark);
        app.theme_window_dirty = false;
    }
    app.elems.clear();
    // 硬件页的悬停命中区每帧重建（与内容滚动位置同坐标系）。
    app.hw_hits.clear();
    // 滚动条几何每帧重登（不可见的条不会残留命中区）
    app.sbar_page = None;
    app.sbar_queue = None;
    app.sbar_img = None;
    app.sbar_ed = None;
    app.sbar_pe = None;
    app.sbar_log = None;
    app.dl_chip = None;
    // 工具箱 · 磁盘分区：命中区与屏幕矩形每帧重建。
    app.pt_hits.clear();
    app.pt_banner_rect = None;
    app.pt_banner_log_rect = None;
    app.pt_log_max = 0;
    app.pt_modal_rect = None;
    app.pt_modal_scroll_rect = None;
    app.pt_modal_elem_start = None;
    app.pt_sub_elem_range = None;
    app.pt_modal_dd_rect = None;
    // 工具箱 · BitLocker 解锁：命中区 / 屏幕矩形每帧重建。
    app.bl.tabs_rect = None;
    app.bl.tabs_max = 0;
    app.bl.sub_elem_range = None;
    app.bl.modal_rect = None;
    app.bl.modal_elem_start = None;
    app.bl.modal_scroll_rect = None;

    let c = Canvas::begin(hdc, w, h, dpi);
    c.set_dark_theme(t.is_dark);
    c.fill(
        &RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        t.surface,
    );

    // 硬件信息页：首次进入派发探测线程（结果经 WM_APP_HW 回传）
    // 系统备份页也要磁盘布局：用来判断目标盘与 C: 是否同一块物理磁盘。
    if (app.page == state::PAGE_HARDWARE
        || app.page == state::PAGE_BACKUP
        // 第 1 步也要固件类型：Win11 + Legacy 要在列表里提前提示「需要 UEFI」
        || app.page == state::PAGE_INSTALL)
        && app.hw.is_none()
        && !app.hw_pending
    {
        app.hw_pending = true;
        app.hw_gen = app.hw_gen.wrapping_add(1);
        let gen = app.hw_gen;
        let hwnd_raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            let snap = palingenesis_core::hw::probe();
            // 硬件快照记一条摘要：系统 / 固件 / 内存 / 每块盘
            palingenesis_core::log::info(
                "hw",
                &format!(
                    "{} · 固件={:?} 安全启动={:?} · 内存 {} GB · 磁盘 {} 块 · 卷 {} 个",
                    snap.os
                        .display_version
                        .clone()
                        .or_else(|| snap.os.product.clone())
                        .unwrap_or_else(|| "未知系统".into()),
                    snap.firmware.kind,
                    snap.firmware.secure_boot,
                    snap.memory
                        .installed
                        .or(snap.memory.phys_total)
                        .map(|b| b / (1u64 << 30))
                        .unwrap_or(0),
                    snap.disks.len(),
                    snap.volume_count
                ),
            );
            for d in &snap.disks {
                palingenesis_core::log::info(
                    "hw",
                    &format!(
                        "磁盘 {} {} · {} GB · {:?} · 分区 {} 个",
                        d.index,
                        d.model.as_deref().unwrap_or("?"),
                        d.size / 1_000_000_000,
                        d.style,
                        d.parts.len()
                    ),
                );
            }
            for msg in &snap.diag {
                palingenesis_core::log::warn("hw", msg);
            }
            let ptr = Box::into_raw(Box::new(snap));
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    WM_APP_HW,
                    WPARAM(gen as usize),
                    LPARAM(ptr as isize),
                );
            }
        });
    }

    // 从「镜像下载」页回来：第 1 步重扫 ISO\（下完的文件才会出现并自动选中）
    let _ = app.sync_install_rescan();

    // 第 1 步：增量扫描镜像（逐个回传、可取消；代号用于丢弃旧线程的迟到消息）
    if app.page == state::PAGE_INSTALL
        && app.step == 1
        && app.images.is_none()
        && !app.images_pending
    {
        app.images_pending = true;
        app.img_scan_gen = app.img_scan_gen.wrapping_add(1);
        let gen = app.img_scan_gen;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.img_scan_cancel = Some(cancel.clone());
        let root = app.scan_root.clone();
        let hwnd_raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            // 演示/排查用：PAL_SCAN_DELAY_MS=1500 让每条间隔 1.5 秒出现，方便看清增量效果
            let delay = std::env::var("PAL_SCAN_DELAY_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok());
            let mut on = |s: palingenesis_core::images::ImageSource| {
                if let Some(ms) = delay {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                // 已被取消就别再回传（避免"点了停止还冒出来一条"）
                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let ptr = Box::into_raw(Box::new(s));
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut std::ffi::c_void),
                        WM_APP_IMAGE_ONE,
                        WPARAM(gen as usize),
                        LPARAM(ptr as isize),
                    );
                }
            };
            let _ = palingenesis_core::images::scan_stream(&root, &cancel, &mut on);
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    WM_APP_IMAGES_DONE,
                    WPARAM(gen as usize),
                    LPARAM(0),
                );
            }
        });
    }

    // PE 写入页：首次进入派发 PE 镜像扫描（`<exe>\PE\`，结果经 WM_APP_PE_IMAGES 回传）
    if app.page == state::PAGE_PEWRITE && app.pe_images.is_none() && !app.pe_images_pending {
        app.pe_images_pending = true;
        let root = palingenesis_core::images::pe_root();
        let hwnd_raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            let list = palingenesis_core::images::scan(&root);
            let ptr = Box::into_raw(Box::new(list));
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut std::ffi::c_void),
                    WM_APP_PE_IMAGES,
                    WPARAM(0),
                    LPARAM(ptr as isize),
                );
            }
        });
    }

    // 镜像下载：给每条挂起的请求派发工作线程（可以多个同时下，进度写进各自的 live）
    for i in 0..app.dl_queue.len() {
        let Some(req) = app.dl_queue[i].req.take() else {
            continue;
        };
        let (Some(live), Some(cancel), Some(pid)) = (
            app.dl_queue[i].live.clone(),
            app.dl_queue[i].cancel.clone(),
            app.dl_queue[i].pid.clone(),
        ) else {
            continue;
        };
        let live_w = live.clone();
        let worker_flag = app.dl_queue[i].worker.clone();
        if let Some(w) = &worker_flag {
            w.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        std::thread::spawn(move || {
            let _worker_guard = WorkerGuard(worker_flag);
            let mut job = palingenesis_core::dl::Job::new(&req.url, &req.dir);
            job.name = Some(req.name.clone());
            // 连接数来自设置页（1–16，aria2 单服务器上限）；分片数与连接数一致
            job.connections = req.conn.clamp(1, 16);
            job.split = req.conn.clamp(1, 16);
            let r = palingenesis_core::dl::download_with_pid(&job, &cancel, Some(&pid), |p| {
                if let Ok(mut g) = live_w.lock() {
                    if let Some(v) = p.percent {
                        g.pct = v;
                    }
                    if let Some(v) = p.speed_bps {
                        g.speed = v;
                    }
                    if let Some(v) = p.done_bytes {
                        g.bytes = v;
                    }
                    if let Some(v) = p.total_bytes {
                        g.total = v;
                    }
                    // aria2 控制台只报整数百分比（6 GB 文件 1% = 56 MB），按字节重算更平滑
                    if g.bytes > 0 && g.total > 0 {
                        g.pct = (g.bytes as f64 * 100.0 / g.total as f64) as f32;
                    } else if let Some(v) = p.percent {
                        g.pct = v;
                    }
                    if p.eta.is_some() {
                        g.eta = p.eta.clone();
                    }
                }
            });
            let ok = r.is_ok();
            if let Ok(mut g) = live_w.lock() {
                match &r {
                    Ok(()) => {
                        g.pct = 100.0;
                        g.err = None;
                    }
                    Err(e) => g.err = Some(e.clone()),
                }
            }
            // 有官方哈希才校验；6 GB 大约 20–30 秒，期间 UI 显示「校验中」，done 最后才置位
            if ok && !req.sha256.trim().is_empty() {
                if let Ok(mut g) = live_w.lock() {
                    g.checking = true;
                }
                let path = std::path::Path::new(&req.dir).join(&req.name);
                let got = palingenesis_core::images::sha256_file(&path.to_string_lossy(), None);
                if let Ok(mut g) = live_w.lock() {
                    g.checking = false;
                    match got {
                        Ok(h) => g.verified = Some(h.eq_ignore_ascii_case(req.sha256.trim())),
                        Err(e) => g.err = Some(format!("SHA-256 校验失败：{e}")),
                    }
                }
            }
            if ok {
                if let Ok(mut g) = live_w.lock() {
                    g.done = true;
                }
            }
        });
    }

    // 制作启动盘：派发一条真实的 PE 下载线程（aria2；进度写进 st_dl_live）
    if let Some(req) = app.st_dl_req.take() {
        if let (Some(live), Some(cancel), Some(pid)) = (
            app.st_dl_live.clone(),
            app.st_dl_cancel.clone(),
            app.st_dl_pid.clone(),
        ) {
            let wf = app.st_dl_worker.clone();
            wf.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::spawn(move || {
                let _worker_guard = WorkerGuard(Some(wf.clone()));
                let mut job = palingenesis_core::dl::Job::new(&req.url, &req.dir);
                job.name = Some(req.name.clone());
                job.connections = req.conn.clamp(1, 16);
                job.split = job.connections;
                let r = palingenesis_core::dl::download_with_pid(
                    &job,
                    &cancel,
                    Some(pid.as_ref()),
                    |p| {
                        if let Ok(mut g) = live.lock() {
                            if let Some(v) = p.percent {
                                g.pct = v;
                            }
                            if let Some(v) = p.speed_bps {
                                g.speed = v;
                            }
                            if let Some(v) = p.done_bytes {
                                g.bytes = v;
                            }
                            if let Some(v) = p.total_bytes {
                                g.total = v;
                            }
                            // aria2 控制台只报整数百分比；有字节数时按字节重算更平滑
                            if g.bytes > 0 && g.total > 0 {
                                g.pct = (g.bytes as f64 * 100.0 / g.total as f64) as f32;
                            } else if let Some(v) = p.percent {
                                g.pct = v;
                            }
                            if p.eta.is_some() {
                                g.eta = p.eta.clone();
                            }
                        }
                    },
                );
                match r {
                    Ok(()) => {
                        // 有官方哈希才校验；没有哈希时绝不显示「已校验」
                        if !req.sha256.trim().is_empty() {
                            if let Ok(mut g) = live.lock() {
                                g.checking = true;
                            }
                            let path = std::path::Path::new(&req.dir).join(&req.name);
                            let got = palingenesis_core::images::sha256_file(
                                &path.to_string_lossy(),
                                None,
                            );
                            if let Ok(mut g) = live.lock() {
                                g.checking = false;
                                match got {
                                    Ok(h) => {
                                        let ok = h.eq_ignore_ascii_case(req.sha256.trim());
                                        g.verified = Some(ok);
                                        if !ok {
                                            g.err = Some("SHA-256 与官方哈希不一致".to_string());
                                        }
                                    }
                                    Err(e) => g.err = Some(format!("SHA-256 校验失败：{e}")),
                                }
                            }
                        }
                        if let Ok(mut g) = live.lock() {
                            if g.err.is_none() {
                                g.done = true;
                            }
                        }
                    }
                    // 暂停/取消：不当作失败，保留半成品与控制文件
                    Err(e) if e == palingenesis_core::dl::CANCELED => {}
                    Err(e) => {
                        if let Ok(mut g) = live.lock() {
                            g.err = Some(e);
                        }
                    }
                }
                wf.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }
    }

    let tb_h = t.px(TITLEBAR_H);
    let pe_task = app.ctx == Ctx::PeTask;

    // ---- 内容区 + 底栏（先算底栏高度，再定视口）----
    let rail_w = if pe_task { 0 } else { t.nav_w };
    // 底栏元素需要 elems 干净环境：先画内容（占位底栏高度稍后修正）。
    // 策略：先按无底栏画内容取高度，再画底栏；底栏覆盖内容底部（内容视口已扣除）。
    // 为准确扣除，先探测底栏高度（不注册元素）。
    // 底栏只求值一次：先按模型测高，内容画完后再用它绘制（不在 probe 时重复绘制）。
    let footer_model = screens::footer_model(app);
    let footer_probe = footer_model.height(&t);
    app.footer_h = footer_probe;

    let view = RECT {
        left: rail_w,
        top: tb_h,
        right: w,
        bottom: h - footer_probe,
    };
    app.viewport = view;
    let content_w = view.right - view.left - t.content_side * 2;
    let origin_x = view.left + t.content_side;
    let origin_y = view.top + t.content_top - app.scroll;
    app.origin_x = origin_x;
    app.origin_y = origin_y;

    // 内容（裁剪 + 视口原点）。
    let clip = c.clip(&view);
    let old_org = c.set_origin(origin_x, origin_y);
    let content_h = screens::draw_content(app, &c, &t, content_w);
    app.content_h = content_h;
    // 滚动钳制（内容变短时）。
    let max = (content_h + t.content_top - (view.bottom - view.top)).max(0);
    if app.scroll > max {
        app.scroll = max;
    }
    c.set_origin(old_org.x, old_org.y);
    c.restore_clip(clip);

    // ---- 整页滚动条（内容超出视口时显示；落在内容区右侧留白里，不压卡片）----
    let view_h = view.bottom - view.top;
    if content_h + t.content_top > view_h && max > 0 {
        let sbw = t.px(4);
        let track_top = view.top + t.px(8);
        let track_h = view_h - t.px(16);
        let thumb_h = (track_h * view_h / content_h.max(1))
            .max(t.px(32))
            .min(track_h);
        let thumb_y = track_top + (track_h - thumb_h) * app.scroll / max;
        let sbx = view.right - t.px(6) - sbw;
        let thumb = RECT {
            left: sbx,
            top: thumb_y,
            right: sbx + sbw,
            bottom: thumb_y + thumb_h,
        };
        c.round_rect(&thumb, t.sbar, t.sbar, sbw / 2);
        let track = RECT {
            left: sbx,
            top: track_top,
            right: sbx + sbw,
            bottom: track_top + track_h,
        };
        app.sbar_page = Some(state::SbarGeom { track, thumb, max });
    } else {
        app.sbar_page = None;
    }

    // ---- 左导航 ----
    if !pe_task {
        let rail = RECT {
            left: 0,
            top: tb_h,
            right: t.nav_w,
            bottom: h,
        };
        c.fill(&rail, t.bg);
        c.fill(
            &RECT {
                left: t.nav_w - 1,
                top: tb_h,
                right: t.nav_w,
                bottom: h,
            },
            t.line,
        );

        // 品牌区：logo 26 + 名称 15/700 + 版本 11 mono（按实测行高排布）
        let brand_y = tb_h + t.sp4;
        let name_h = c.measure("Palingenesis", t.font_strong, 700).cy;
        let ver_size = t.px(11);
        let ver_h = c.measure_mono(crate::APP_VERSION_TAG, ver_size, W_BODY).cy;
        let block_h = name_h + t.px(2) + ver_h;
        let logo_sz = t.px(26);
        let brand_x = t.nav_pad + 5;
        let logo_cy = brand_y + block_h / 2 - logo_sz / 2;
        brand::mark(&c, brand_x, logo_cy, logo_sz, t.ink);
        let text_x = brand_x + logo_sz + t.px(9);
        c.text(text_x, brand_y, "Palingenesis", t.ink, t.font_strong, 700);
        let ver_y = brand_y + name_h + t.px(2);
        c.mono_text(
            text_x,
            ver_y,
            crate::APP_VERSION_TAG,
            t.ink3,
            ver_size,
            W_BODY,
        );

        // 功能项（0..=SEP_BEFORE-1），随后弹性留白 + 分隔线 + 末项沉底
        let mut y = brand_y + block_h + t.px(14);
        let last = PAGES.len() - 1;
        for (i, page) in PAGES.iter().enumerate().take(last) {
            let r = RECT {
                left: t.nav_pad,
                top: y,
                right: t.nav_w - t.nav_pad,
                bottom: y + t.nav_h,
            };
            let id = app.elems.len();
            icons::nav_item(
                &c,
                &t,
                &r,
                i,
                page.0,
                app.page == i,
                app.hover == Some(id),
                app.pressed == Some(id),
            );
            app.push(ElemKind::Nav(i), r, true, false);
            y += t.nav_h + t.nav_gap;
        }
        // 末项（关于）贴底 + 其上方分隔线
        let bottom_pad = t.px(10);
        let last_top = h - bottom_pad - t.nav_h;
        app.sep_y = last_top - t.px(10);
        c.fill(
            &RECT {
                left: t.nav_pad + 5,
                top: app.sep_y,
                right: t.nav_w - t.nav_pad - 5,
                bottom: app.sep_y + 1,
            },
            t.line,
        );
        let r = RECT {
            left: t.nav_pad,
            top: last_top,
            right: t.nav_w - t.nav_pad,
            bottom: last_top + t.nav_h,
        };
        let id = app.elems.len();
        icons::nav_item(
            &c,
            &t,
            &r,
            last,
            PAGES[last].0,
            app.page == last,
            app.hover == Some(id),
            app.pressed == Some(id),
        );
        app.push(ElemKind::Nav(last), r, true, false);
    }

    // ---- 底栏（真实元素）----
    if footer_probe > 0 {
        let area = RECT {
            left: rail_w,
            top: 0,
            right: w,
            bottom: h,
        };
        screens::footer_draw(app, &c, &t, &area, &footer_model);
    }

    // ---- 重启提示弹窗（覆盖内容+底栏，标题栏保留可点）----
    let modal_area = RECT {
        left: 0,
        top: tb_h,
        right: w,
        bottom: h,
    };
    screens::restart_modal(app, &c, &t, &modal_area);
    screens::pe_adv_confirm_modal(app, &c, &t, &modal_area);
    // 更新检查结果弹窗：同样覆盖内容+底栏，标题栏保留可点。
    screens::update_notice_modal(app, &c, &t, &modal_area);
    // 更新安装二次确认：继续覆盖在结果弹窗之上，保持模态。
    screens::update_confirm_modal(app, &c, &t, &modal_area);
    // 高级选项保存确认弹窗：完整列出本次改动，同样覆盖标题栏以下区域。
    screens::adv_confirm_modal(app, &c, &t, &modal_area);
    // 硬件页（PE）多系统切换弹层：同样覆盖标题栏以下区域。
    crate::hardware::hw_sys_modal(app, &c, &t, &modal_area);

    // ---- 自绘标题栏 ----
    let tb = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: tb_h,
    };
    c.fill(&tb, t.surface);
    c.fill(
        &RECT {
            left: 0,
            top: tb_h - 1,
            right: w,
            bottom: tb_h,
        },
        t.line,
    );
    // Logo（新品牌标记：内嵌位图，透明底单色）
    let lg = t.px(16);
    let lx = t.px(12);
    let ly = (tb_h - lg) / 2;
    brand::mark(&c, lx, ly, lg, t.ink);
    let name = "Palingenesis";
    c.text(
        lx + lg + 9,
        (tb_h - c.measure(name, t.font_caption, W_STRONG).cy) / 2,
        name,
        t.ink,
        t.font_caption,
        W_STRONG,
    );
    let nw = c.measure(name, t.font_caption, W_STRONG).cx;
    // 标题栏保留原工具名，只在末尾追加运行环境；后缀由当前 ctx 统一给出（启动时实时检测）。
    let sub = crate::state::pe_task_window_suffix(app);
    c.text(
        lx + lg + 9 + nw + 6,
        (tb_h - c.measure(&sub, t.font_caption, W_BODY).cy) / 2,
        &sub,
        t.ink3,
        t.font_caption,
        W_BODY,
    );
    // 窗控按钮
    let btns = titlebar_buttons(&t, w);
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = ScreenToClient(hwnd, &mut pt);
    // 模态 / 写盘锁定期间标题栏被整窗遮罩覆盖，不绘制 hover。
    let titlebar_locked = app.page == state::PAGE_TOOLBOX
        && (app.pt_modal.is_some()
            || app.pt_busy
            || app.bl_modal_active()
            || app.bl_busy());
    for (i, b) in btns.iter().enumerate() {
        let hovered = !titlebar_locked
            && pt.x >= b.left
            && pt.x < b.right
            && pt.y >= b.top
            && pt.y < b.bottom;
        let is_close = i == 1;
        if hovered {
            let bg = if is_close { t.danger } else { t.line };
            c.round_rect(b, bg, bg, t.px(5));
        }
        let fg = if hovered && is_close {
            t.danger_ink
        } else {
            t.ink2
        };
        let cx = (b.left + b.right) / 2;
        let cy = (b.top + b.bottom) / 2;
        match i {
            0 => c.line(cx - 5, cy, cx + 5, cy, fg, 1),
            _ => {
                c.line(cx - 5, cy - 5, cx + 5, cy + 5, fg, 1);
                c.line(cx + 5, cy - 5, cx - 5, cy + 5, fg, 1);
            }
        }
    }

    // 工具箱 · 磁盘分区：两级确认模态（含下拉浮层），整窗遮罩（含标题栏），画在标题栏之上。
    let full_area = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    screens::pt_modal(app, &c, &t, &full_area);
    screens::bl_modal(app, &c, &t, &full_area);

    // ---- 焦点环（仅键盘导航时显示，半径随控件）----
    if app.kbd {
        let modal_locked = app.page == state::PAGE_TOOLBOX
            && (app.pt_modal.is_some() || app.bl.modal.is_some());
        let modal_start = if app.pt_modal.is_some() {
            app.pt_modal_elem_start
        } else {
            app.bl.modal_elem_start
        };
        if let Some(id) = app.focus {
            let focus_in_modal = !modal_locked
                || modal_start.is_some_and(|s| id >= s);
            if focus_in_modal {
                if let Some(e) = app.elems.get(id) {
                // 步进器借整块控件外框画环，避免焦点环横切中间的分隔线
                let src = match e.kind {
                    ElemKind::StepBtn(_, ctrl) => ctrl,
                    _ => e.rc,
                };
                let r = if e.in_content {
                    RECT {
                        left: src.left + origin_x,
                        top: src.top + origin_y,
                        right: src.right + origin_x,
                        bottom: src.bottom + origin_y,
                    }
                } else {
                    src
                };
                let radius = match e.kind {
                    ElemKind::Nav(_) => t.radius_nav,
                    ElemKind::Act(_) | ElemKind::StepBtn(_, _) => t.radius_md,
                    ElemKind::DdBtn(_) | ElemKind::MoveBtn => t.radius_md,
                    _ => t.radius_lg,
                };
                if r.bottom > view.top - 8 && r.top < h {
                    c.focus_ring(&r, radius, t.accent);
                }
                }
            }
        }
    }

    c.present();
    if std::env::var_os("PALINGENESIS_FRAME_LOG").is_some() {
        eprintln!("[frame] {:.2} ms", t0.elapsed().as_secs_f64() * 1000.0);
    }
    let _ = EndPaint(hwnd, &ps);
}
