//! Win32 动作执行与导航守卫（post_action/platform_action/confirm_leave/nav_target）——由 main.rs 拆出。

use super::*;

/// 真实动作（零假按钮）：重启确认 / 打开链接 / 检查更新 / 文件对话框。
/// 状态已更新之后再执行的动作：真正起工作线程 / 提权重启。
pub(crate) unsafe fn post_action(_hwnd: HWND, app: &mut AppState, a: Action) {
    match a {
        Action::StStartWrite => {
            let Some(ctl) = app.pe_ctl.clone() else {
                return;
            };
            let iso = app.pe_iso_path();
            let disk = app
                .pe_disks
                .as_ref()
                .and_then(|l| l.get(app.pe_disk))
                .map(|d| d.index);
            let Some(disk) = disk else {
                ctl.fail("没有选中目标 U 盘".into());
                return;
            };
            if !std::path::Path::new(&iso).is_file() {
                ctl.fail(format!("找不到镜像文件：{iso}"));
                return;
            }
            // WIM/ESD 不是可启动的磁盘镜像：原样写盘只会得到一块不可引导的 U 盘。
            let ext = std::path::Path::new(&iso)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "wim" || ext == "esd" {
                ctl.fail(
                    "选中的是 WIM/ESD 镜像，不能原样写进 U 盘；制作启动盘请用 ISO。".to_string(),
                );
                return;
            }
            // 还有 .aria2 控制文件 = 下载没完成，不能把半成品写进 U 盘
            let dir = std::path::Path::new(&iso)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let name = std::path::Path::new(&iso)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if palingenesis_core::dl::resumable(&format!("{dir}\\"), &name) {
                ctl.fail("镜像还没下载完，不能写入 U 盘；请先继续下载到 100%。".to_string());
                return;
            }
            let fs = if app.pe_data_fs == 1 {
                palingenesis_core::usb::DataFs::Exfat
            } else {
                palingenesis_core::usb::DataFs::Ntfs
            };
            std::thread::spawn(move || {
                if let Err(e) = palingenesis_core::usb::flash_pe(&iso, disk, fs, &ctl) {
                    ctl.fail(e);
                }
            });
        }
        Action::StRestoreStart => {
            // 还原空间：真跑 diskpart（清盘 + 单分区 + 快速格式化）
            let Some(ctl) = app.st_r_ctl.clone() else {
                return;
            };
            let disk = app
                .pe_disks
                .as_ref()
                .and_then(|l| l.get(app.pe_disk))
                .map(|d| d.index);
            let Some(disk) = disk else {
                ctl.fail("没有选中目标 U 盘".into());
                return;
            };
            let fs = if app.st_r_fs == 1 {
                palingenesis_core::usb::DataFs::Exfat
            } else {
                palingenesis_core::usb::DataFs::Ntfs
            };
            std::thread::spawn(move || {
                if let Err(e) = palingenesis_core::usb::restore_space(disk, fs, &ctl) {
                    ctl.fail(e);
                }
            });
        }
        Action::StElevate => {
            if let Ok(exe) = std::env::current_exe() {
                let mut args: Vec<u16> = Vec::new();
                for a in std::env::args_os().skip(1) {
                    args.extend(a.to_string_lossy().encode_utf16());
                    args.push(32);
                }
                let exe_w: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
                let arg_w: Vec<u16> = if args.is_empty() {
                    vec![0]
                } else {
                    args.iter().copied().chain(std::iter::once(0)).collect()
                };
                let r = ShellExecuteW(
                    None,
                    w!("runas"),
                    windows::core::PCWSTR(exe_w.as_ptr()),
                    windows::core::PCWSTR(arg_w.as_ptr()),
                    None,
                    SW_SHOWNORMAL,
                );
                if r.0 as isize <= 32 {
                    MessageBoxW(
                        None,
                        w!("无法以管理员身份重新启动，请右键程序选择“以管理员身份运行”。"),
                        w!("需要管理员权限"),
                        MB_OK | MB_ICONWARNING,
                    );
                } else {
                    if let Some(w) = app_of(_hwnd) {
                        let _ = w;
                    }
                    let _ = PostMessageW(_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        _ => {}
    }
}

pub(crate) unsafe fn platform_action(hwnd: HWND, app: &mut AppState, a: Action) {
    match a {
        Action::CancelPeRestart => {
            if app.qa_sim {
                return;
            }
            // 撤销 shutdown.exe 已排定的 60 秒重启；界面侧同步清掉截止时刻。
            let mut c = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
            palingenesis_core::hide_console(&mut c);
            // 等 shutdown /a 真正完成再清除界面倒计时，避免用户紧接着点“立即重启”时
            // 旧的 60 秒排程仍未撤销、导致新的 /r /t 3 被 Windows 拒绝。
            let _ = c.args(["/a"]).status();
            if let Some(p) = &app.pe_prog {
                if let Ok(mut g) = p.lock() {
                    g.reboot_at = None;
                }
            }
        }
        Action::RestartNow => {
            // QA 视觉模拟只显示状态，绝不调用真实 shutdown.exe。
            if app.qa_sim {
                palingenesis_core::log::info("qa", "模拟环境：忽略真实重启");
                return;
            }
            // 真实 PE 部署尚未结束时，任何“重启”入口都不允许绕过锁；必须先在界面取消并等 worker 退出。
            if app.pe_deploy_running() {
                return;
            }
            // 若处于 PE 部署完成后的 60 秒自动重启倒计时，先撤销已排定的 shutdown；
            // 否则 Windows 会拒绝第二次 shutdown /r /t 3（“已排定关机”），
            // 弹窗上的“立即重启（NN 秒）”就不会生效。
            if app.pe_prog_view().is_some_and(|p| p.done && p.reboot_at.is_some()) {
                let mut a = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
                palingenesis_core::hide_console(&mut a);
                let _ = a.args(["/a"]).status();
            }
            if app.is_pe_task() {
                // PE 部署页：直接重启（成功是自动重启，这里给手动兜底 / 失败退出）
                let mut c = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
                palingenesis_core::hide_console(&mut c);
                let _ = c.args(["/r", "/t", "3", "/f"]).spawn();
                return;
            }
            // 制作启动盘完成页的「立即重启」：这里不是安装准备流程，
            // pe_setup_ready() 永远为 false；旧代码会错弹「还没有准备好」。
            if app.page == state::PAGE_PEWRITE
                && app.st_step >= 3
                && !app.st_ver_open
                && !app.st_exited
                && app.st_r_ctl.is_none()
                && app.st_r.is_none()
                && app.st_r_err.is_none()
                && !app.st_r_open
            {
                let mut c = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
                palingenesis_core::hide_console(&mut c);
                let _ = c.args(["/r", "/t", "3", "/f"]).spawn();
                return;
            }
            // PE 桌面态：直接部署完成/失败、或制作启动盘完成，都可以直接重启。
            // 只有“安装向导第 5 步还在跑”时才拦住。
            let direct_install =
                app.page == state::PAGE_INSTALL && app.step == state::STEP_DEPLOY;
            let direct_ready = !direct_install
                || app
                    .pe_prog_snapshot()
                    .map(|g| g.done || g.failed())
                    .unwrap_or(false);
            if app.ctx == Ctx::PeFresh && direct_ready {
                let mut c = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
                palingenesis_core::hide_console(&mut c);
                let _ = c.args(["/r", "/t", "3", "/f"]).spawn();
                return;
            }
            if app.pe_setup_ready() {
                // 已注册一次性 PE 引导：3 秒后重启，进 PE 自动部署
                app.mark_deploy_restarting(false);
                let mut c = std::process::Command::new(palingenesis_core::system32("shutdown.exe"));
                palingenesis_core::hide_console(&mut c);
                let _ = c.args(["/r", "/t", "3", "/f"]).spawn();
            } else {
                MessageBoxW(
                    hwnd,
                    w!("还没有准备好：第 4 步的准备工作全部完成后才能重启部署。\n现在重启不会发生任何事。"),
                    w!("Palingenesis"),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        Action::CheckUpdate => {
            let channel = super::update::UpdateChannel::from_dd_index(
                app.dd_sel[state::DD_SET_UPDATE as usize],
            );
            let _ = super::update::request_update_check(hwnd, channel);
        }

        Action::UpdateDialogOpen => {
            if let Some(notice) = app.update_dialog.take() {
                app.focus = None;
                app.kbd = false;
                app.hover = None;
                if let Ok(super::update::CheckOutcome::DownloadReady { zip_path, .. }) = &notice.outcome {
                    let params = format!("/select,\"{zip_path}\"");
                    let wide: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
                    ShellExecuteW(
                        hwnd,
                        w!("open"),
                        w!("explorer.exe"),
                        windows::core::PCWSTR(wide.as_ptr()),
                        None,
                        SW_SHOWNORMAL,
                    );
                } else {
                    let url = notice.open_url();
                    let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
                    ShellExecuteW(
                        hwnd,
                        w!("open"),
                        windows::core::PCWSTR(wide.as_ptr()),
                        None,
                        None,
                        SW_SHOWNORMAL,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        Action::UpdateDialogDownload => {
            if let Some(notice) = app.update_dialog.take() {
                let channel = notice.channel;
                match notice.outcome {
                    Ok(super::update::CheckOutcome::Newer(rel))
                        if rel.asset_url.is_some() && rel.asset_digest.is_some() =>
                    {
                        app.update_dialog = Some(super::update::UpdateNotice {
                            channel,
                            outcome: Ok(super::update::CheckOutcome::Downloading {
                                release: rel.clone(),
                                downloaded: 0,
                                total: rel.asset_size.unwrap_or(0),
                                speed: 0,
                            }),
                        });
                        if !super::update::start_update_download(hwnd, channel, rel) {
                            app.update_dialog = Some(super::update::UpdateNotice {
                                channel,
                                outcome: Err("已有更新包正在下载，请稍候。".to_string()),
                            });
                        }
                    }
                    other => {
                        app.update_dialog = Some(super::update::UpdateNotice { channel, outcome: other });
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        Action::UpdateDialogCancelDownload => {
            super::update::cancel_update_download();
            let _ = InvalidateRect(hwnd, None, false);
        }
        Action::UpdateDialogInstall => {
            if let Some(notice) = app.update_dialog.take() {
                if app.active_tasks().any() {
                    MessageBoxW(
                        hwnd,
                        w!("当前有任务正在进行，请先等待任务完成后再更新。"),
                        w!("Palingenesis"),
                        MB_OK | MB_ICONWARNING,
                    );
                    app.update_dialog = Some(notice);
                    return;
                }
                let msg = "即将关闭程序并替换当前安装目录中的程序文件。\n\n用户数据（Drivers\\User、镜像、备份等）不会删除。\n更新失败会自动尝试回滚。\n\n确定继续吗？";
                let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                let answer = MessageBoxW(
                    hwnd,
                    windows::core::PCWSTR(wide.as_ptr()),
                    w!("Palingenesis"),
                    MB_YESNO | MB_ICONWARNING,
                );
                if answer != IDYES {
                    app.update_dialog = Some(notice);
                    return;
                }
                match super::update::prepare_install_update(&notice) {
                    Ok(()) => {
                        app.update_dialog = None;
                        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    Err(e) => {
                        app.update_dialog = Some(super::update::UpdateNotice {
                            channel: notice.channel,
                            outcome: Err(e),
                        });
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        Action::OpenPeLog => {
            let path = app
                .pe_prog_snapshot()
                .map(|p| p.log_path)
                .unwrap_or_default();
            if path.is_empty() || !std::path::Path::new(&path).is_file() {
                MessageBoxW(
                    hwnd,
                    w!("还没生成日志文件（部署尚未开始，或存储分区不可写）。"),
                    w!("Palingenesis"),
                    MB_OK | MB_ICONINFORMATION,
                );
                return;
            }
            let mut c = std::process::Command::new(palingenesis_core::system32("notepad.exe"));
            palingenesis_core::hide_console(&mut c);
            let _ = c.arg(&path).spawn();
        }
        Action::Browse => {
            // 对话框在独立 STA 线程跑；选完的文件再交给探测线程，最后经 WM_APP_PICK_MANY 回传
            let owner = hwnd.0 as isize;
            let page = app.page;
            std::thread::spawn(move || {
                let paths = unsafe { pick_images_on_sta(HWND::default()) };
                start_pick_batch(owner, page, paths);
            });
        }
        Action::OpenImageDir(i) => {
            let list = if app.page == state::PAGE_PEWRITE {
                &app.pe_images
            } else {
                &app.images
            };
            if let Some(path) = list.as_ref().and_then(|l| l.get(i)).map(|s| s.path.clone()) {
                open_image_dir(hwnd, &path);
            }
        }
        Action::OpenUrl(i) => {
            let url = match i {
                0 => "https://www.gnu.org/licenses/gpl-3.0.html",
                1 => "https://github.com/RainTinged/Palingenesis",
                2 => "https://github.com/RainTinged/Palingenesis/issues",
                3 => "https://github.com/RainTinged/Palingenesis/blob/main/README.md",
                4 => "https://github.com/RainTinged/Palingenesis/issues",
                5 => "https://github.com/RainTinged/Palingenesis/releases",
                6 => "https://github.com/RainTinged/Palingenesis/graphs/contributors",
                7 => "https://firpe.cn/page-247",
                8 => "https://winnew.cn/",
                9 => "https://letrecovery.net/",
                10 => "https://ai.sysvp.cn/index.html",
                _ => "https://github.com/RainTinged/Palingenesis/issues",
            };
            let wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
            ShellExecuteW(hwnd, w!("open"), windows::core::PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
        }
        Action::DlOpenFile(sys, pick) => {
            if let Some(v) = palingenesis_core::mock::DL_SYSTEMS
                .get(sys)
                .and_then(|s| s.versions.get(pick))
            {
                let path = format!("{}{}", app.task_dir(sys, pick), v.file);
                let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                let r = ShellExecuteW(
                    hwnd,
                    w!("open"),
                    windows::core::PCWSTR(wide.as_ptr()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                );
                if (r.0 as isize) <= 32 {
                    MessageBoxW(
                        hwnd,
                        w!("无法打开这个文件（系统没有关联程序，或文件已被删除）。"),
                        w!("打开文件"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
        }
        Action::DlOpenDir(sys, pick) => {
            if let Some(v) = palingenesis_core::mock::DL_SYSTEMS
                .get(sys)
                .and_then(|s| s.versions.get(pick))
            {
                let path = format!("{}{}", app.task_dir(sys, pick), v.file);
                let params = format!("/select,\"{path}\"");
                let wide: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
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
        Action::OpenBackupDir => {
            let dir = app.bk_dir.clone();
            // 目标目录还没建（演示版刚完成 / QA 直进完成态）时先补建，
            // 让「打开所在文件夹」真的能打开，而不是弹一句“还不存在”。
            let exists = std::path::Path::new(&dir).is_dir()
                || std::fs::create_dir_all(&dir).is_ok();
            if exists {
                let wide: Vec<u16> = dir.encode_utf16().chain(std::iter::once(0)).collect();
                ShellExecuteW(
                    hwnd,
                    w!("open"),
                    windows::core::PCWSTR(wide.as_ptr()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                );
            } else {
                MessageBoxW(
                    hwnd,
                    w!("无法打开备份位置：目录不存在或没有权限。"),
                    w!("打开所在文件夹"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        Action::PickSaveDir => pick_folder_async(hwnd, "选择镜像保存位置", WM_APP_SAVE_DIR),
        Action::PickScanDir => pick_folder_async(hwnd, "选择镜像扫描目录", WM_APP_SCAN_DIR),
        Action::PickRegBackupDir => {
            pick_folder_async(hwnd, "选择注册表备份位置", WM_APP_REG_BK_DIR)
        }
        Action::AdvDriverOpenDir => {
            let dir = app.active_driver_dir();
            let _ = std::fs::create_dir_all(&dir);
            let wide: Vec<u16> = dir.encode_utf16().chain(std::iter::once(0)).collect();
            ShellExecuteW(
                hwnd,
                w!("open"),
                windows::core::PCWSTR(wide.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
        Action::AdvDriverPickDir => {
            pick_folder_async(hwnd, "选择其他驱动文件夹", WM_APP_DRIVER_DIR)
        }
        Action::AdvPickReg => {
            let owner = hwnd.0 as isize;
            std::thread::spawn(move || {
                let files = unsafe {
                    pick_files_on_sta(
                        HWND::default(),
                        "选择注册表文件（可多选）",
                        "注册表文件 (*.reg)",
                        "*.reg",
                        true,
                    )
                };
                let ptr = Box::into_raw(Box::new(files));
                unsafe {
                    let _ = PostMessageW(
                        HWND(owner as *mut std::ffi::c_void),
                        WM_APP_REG_FILES,
                        WPARAM(0),
                        LPARAM(ptr as isize),
                    );
                }
            });
        }
        Action::AdvPickHook(id) => {
            let owner = hwnd.0 as isize;
            std::thread::spawn(move || {
                let files = unsafe {
                    pick_files_on_sta(
                        HWND::default(),
                        "选择要执行的命令或脚本",
                        "命令 / 脚本 / 程序 (*.cmd;*.bat;*.exe;*.ps1)",
                        "*.cmd;*.bat;*.exe;*.ps1",
                        false,
                    )
                };
                let ptr = match files.into_iter().next() {
                    Some(p) => Box::into_raw(Box::new(p)),
                    None => std::ptr::null_mut(),
                };
                unsafe {
                    let _ = PostMessageW(
                        HWND(owner as *mut std::ffi::c_void),
                        WM_APP_HOOK_FILE,
                        WPARAM(id as usize),
                        LPARAM(ptr as isize),
                    );
                }
            });
        }
        Action::StPickIso => pick_pe_iso_async(hwnd),
        Action::PeGetPickLocal => pick_peget_local_async(hwnd),
        Action::PickBackupDir | Action::RetryBackupDir => {
            // 备份目标：同一个系统文件夹选择器。只有失败态的「换个位置重试」会在选完后立即重开。
            app.bk_pick_retry = matches!(a, Action::RetryBackupDir);
            pick_folder_async(hwnd, "选择备份保存位置", WM_APP_BK_DIR);
        }
        _ => {}
    }
}

/// 离开守卫（统一口径在 AppState::leave_guard）：PE 准备进行中离开安装页 / 从第 5 步跳走
/// 需要确认（后台线程继续写盘，HANDOFF §2 导航锁定语义）。拖放也走这里。
pub(crate) unsafe fn confirm_leave(hwnd: HWND, app: &AppState, next_page: usize) -> bool {
    if app.leave_guard(next_page) != state::LeaveGuard::PeSetupPreparing {
        return true;
    }
    let r = MessageBoxW(
        hwnd,
        w!("正在准备独立 PE 引导。离开后任务将在后台继续，期间请勿断电或关机。\n确定离开此页？"),
        w!("Palingenesis"),
        MB_OKCANCEL | MB_ICONWARNING,
    );
    r == IDOK
}

/// 导航类元素 / 动作的目标页；非导航返回 None（Nav / GoPage / GoDownload 共用离开守卫）。
pub(crate) fn nav_target(kind: Option<state::ElemKind>) -> Option<usize> {
    match kind? {
        state::ElemKind::Nav(i) => Some(i),
        state::ElemKind::Act(Action::GoPage(i)) => Some(i),
        state::ElemKind::Act(Action::GoDownload) => Some(state::PAGE_DOWNLOAD),
        _ => None,
    }
}

