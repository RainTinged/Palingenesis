//! AppState 初始化、持久化与基础访问方法（由 state.rs 的 impl 拆出，P3 结构整理）。

use super::*;

/// 目录是否像“另一个 Palingenesis 解压副本的 ISO 文件夹”。
/// 只在加载没有 app_dir 的旧 downloads.json 时用来识别旧版默认目录，不碰用户选的普通目录。
fn is_other_package_iso_dir(dir: &str, exe_dir: &str) -> bool {
    let d = norm_dir(dir);
    let cur = norm_dir(exe_dir);
    if d.is_empty() || d.eq_ignore_ascii_case(&cur) {
        return false;
    }
    let p = std::path::Path::new(&d);
    let is_iso = p
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("ISO"));
    if !is_iso {
        return false;
    }
    let Some(parent) = p.parent() else {
        return false;
    };
    let parent_s = norm_dir(&parent.to_string_lossy());
    !parent_s.eq_ignore_ascii_case(&cur) && parent.join("palingenesis.exe").is_file()
}

impl AppState {
    pub fn new(ctx: Ctx) -> Self {
        let mut s = Self {
            ctx,
            qa_sim: false,
            pe_prog: None,
            pe_task_worker: None,
            pe_log_open: false,
            pe_adv_open: false,
            prep_restart_at: None,
            prep_restart_due: false,
            prep_restart_canceled: false,
            pe_reboot_due: false,
            pe_reboot_attempted: false,
            // 启动落在「硬件信息」：重装前先看清这台机器（PE 写入页仍可从左侧导航进入）
            page: PAGE_HARDWARE,
            step: 1,
            img_sel: 0,
            broken_view: None,
            img_rescan_on_install: false,
            img_want_path: None,
            img_sel_path: String::new(),
            edition_key: None,
            img_notice: None,
            img_scan_cancel: None,
            img_scan_gen: 0,
            img_sig: 0,
            img_watch_sig: 0,
            img_watch_hits: 0,
            edition: 0,
            part_sel: 0,
            confirmed: false,
            downloaded: false,
            opt_format_partition: true,
            opt_add_boot: true,
            adv_open: false,
            adv_cat: 0,
            opt_driver_dir: None,
            driver_snapshot: None,
            adv_text_focus: None,
            adv_unattended: false,
            adv_a1: String::new(),
            adv_a2_user: String::new(),
            adv_a2_pw: String::new(),
            adv_reg_files: Vec::new(),
            adv_c15: false,
            adv_e5: false,
            adv_e9: false,
            adv_e10: false,
            adv_e10_conflict: false,
            adv_e11: false,
            adv_f1: palingenesis_core::options::HookCmd::new(),
            adv_f2: palingenesis_core::options::HookCmd::new(),
            adv_f3: palingenesis_core::options::HookCmd::new(),
            adv_g9: false,
            adv_g9_ok: false,
            adv_pe_rescue: false,
            adv_full_wipe: false,
            adv_full_wipe_ok: false,
            adv_force_nvme: false,
            adv_force_usb3: false,
            adv_force_storage: false,
            adv_force_nvme_touched: false,
            adv_force_usb3_touched: false,
            adv_force_storage_touched: false,
            adv_initial: None,
            adv_confirm: false,
            adv_confirm_scroll: 0,
            adv_confirm_max: 0,
            scroll: 0,
            content_h: 0,
            viewport: RECT::default(),
            origin_x: 0,
            origin_y: 0,
            hw: None,
            hw_pending: false,
            hw_anim_t0: None,
            hw_orbit_t0: None,
            hw_hover: None,
            hw_hits: Vec::new(),
            hw_gen: 0,
            hw_auto_out: std::sync::Arc::new(std::sync::Mutex::new(None)),
            hw_auto_gen_atomic: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
            hw_auto_gen: 0,
            hw_auto_pending: false,
            hw_auto_last: None,
            active_timers: std::sync::atomic::AtomicU32::new(0),
            pt_sub: false,
            pt_view: None,
            pt_loading: false,
            pt_key: None,
            pt_hover: None,
            pt_hits: Vec::new(),
            pt_modal: None,
            pt_modal_dd: None,
            pt_text_focus: None,
            pt_banner: None,
            pt_banner_log_open: false,
            pt_banner_log_scroll: 0,
            pt_banner_hover: false,
            pt_banner_rect: None,
            pt_banner_log_rect: None,
            pt_log_max: 0,
            pt_modal_rect: None,
            pt_modal_scroll_rect: None,
            pt_modal_elem_start: None,
            pt_sub_elem_range: None,
            pt_focus_return: None,
            pt_modal_dd_scroll: 0,
            pt_dd_scroll_max: 0,
            pt_modal_dd_rect: None,
            pt_out: std::sync::Arc::new(std::sync::Mutex::new(None)),
            pt_gen_atomic: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
            pt_task: None,
            pt_gen: 0,
            pt_auto_out: std::sync::Arc::new(std::sync::Mutex::new(None)),
            pt_auto_gen_atomic: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)),
            pt_auto_gen: 0,
            pt_auto_pending: false,
            pt_auto_last: None,
            pt_busy: false,
            pt_ok_at: None,
            bl: BitLockerUi::new(bl_runtime_env_for_ctx(ctx)),
            hw_sys_sel: 0,
            hw_sys_open: false,
            hw_sys_draft: 0,
            hw_sys_scroll: 0,
            hw_sys_max: 0,
            hw_sys_reveal: false,
            images: None,
            images_pending: false,
            pe_images: None,
            pe_images_pending: false,
            parts: Vec::new(),
            img_list: ScrollArea::default(),
            ed_list: ScrollArea::default(),
            pe_list: ScrollArea::default(),
            log_view: ScrollArea::default(),
            pe_list_reveal: false,
            hover: None,
            pressed: None,
            focus: None,
            tracking_mouse: false,
            kbd: false,
            elems: Vec::new(),
            sep_y: 0,
            footer_h: 0,
            dd_open: None,
            dd_sel: [0; 11],
            sys_theme: crate::platform::os_theme::SystemTheme::default(),
            theme_window_dirty: false,
            move_menu: false,
            move_pick: None,
            img_move: None,
            img_moved_to: None,
            dl_sys: 0,
            dl_pick: 0,
            dl_queue: Vec::new(),
            queue_open: false,
            queue_scroll: 0,
            queue_rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dl_chip: None,
            sbar_page: None,
            sbar_queue: None,
            sbar_img: None,
            sbar_ed: None,
            sbar_pe: None,
            sbar_log: None,
            sbar_drag: None,
            dl_save_dir: format!(
                "{}\\ISO\\",
                palingenesis_core::exe_dir().trim_end_matches('\\')
            ),
            dl_save_custom: false,
            scan_root: palingenesis_core::images::default_root(),
            scan_root_custom: false,
            dl_conn: 8,
            reg_backup_dir: String::new(),
            dl_saved_at: std::time::Instant::now(),
            dl_state_override: None,
            dl_retiring: Vec::new(),
            backup: None,
            bk_job: None,
            bk_last: None,
            bk_cancelled: false,
            bk_pick_retry: false,
            bk_dir: default_bk_dir(),
            pe_img: 0,
            st_ver_open: false,
            st_ver: crate::screens::default_st_ver(),
            st_ver_pending: None,
            st_ver_touched: false,
            st_dl: None,
            st_wr: None,
            st_err: 0,
            st_ok: false,
            st_step: 1,
            st_exited: false,
            st_paused: false,
            st_dl_live: None,
            st_dl_cancel: None,
            st_dl_pid: None,
            st_dl_worker: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            st_dl_req: None,
            st_dl_job: None,
            st_dl_sha: String::new(),
            st_dl_verified: None,
            st_dl_err: None,
            pe_files: Vec::new(),
            pe_custom_path: None,
            pe_local_last: None,
            pe_disks: None,
            pe_disk: 0,
            pe_data_fs: 0,
            pe_scanning: false,
            pe_scan_last: None,
            pe_scan_out: std::sync::Arc::new(std::sync::Mutex::new(None)),
            pe_ctl: None,
            pe_wr_err: None,
            st_r_open: false,
            st_r_ok: false,
            st_r: None,
            st_r_ctl: None,
            st_r_err: None,
            st_r_letter: None,
            st_r_target: None,
            st_r_fs: 1,
            slide_dir: 0,
            slide_t0: None,
            slide_ms: std::env::var("PAL_SLIDE_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(220),
            pe_setup: None,
            pe_setup_cancel: None,
            pe_setup_worker: None,
            pe_cancel_pending: false,
            pe_autoretry: false,
            peget: PeGetState::default(),
            peget_dir_sig: 0,
            peget_watch_sig: 0,
            peget_watch_hits: 0,
            pe_revoked: false,
            pe_restarting: false,
            pe_logs_keep: Vec::new(),
            peget_bg: None,
            peget_bg_done: None,
            peget_cancel: None,
            peget_gen: 0,
            peget_busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            exe_dir: palingenesis_core::exe_dir(),
            exe_drive: palingenesis_core::exe_drive(),
            rng: 0x2026_1129,
            menu: None,
            update_dialog: None,
            update_confirm: None,
            pe_entries_cache: RefCell::new(None),
            img_rows_cache: RefCell::new(None),
            hash_cache: RefCell::new(None),
            need_cache: RefCell::new(None),
            preflight_cache: RefCell::new(None),
            pe_resume_cache: RefCell::new(None),
            bk_env: None,
            bk_env_dir: String::new(),
            bk_env_at: None,
        };
        // 当前构建是 Preview：首次启动默认走 GitHub 更新源 + 测试版通道；load_dl 有保存值时覆盖。
        s.dd_sel[DD_SET_UPDATE_SOURCE as usize] = 0;
        s.dd_sel[DD_SET_UPDATE as usize] = 1;
        s.load_dl();
        // 上次手动选过的本地 PE 镜像还在 → 启动时继续选中它
        if let Some(cp) = s.pe_custom_path.clone() {
            if let Some(i) = s
                .pe_entries()
                .iter()
                .position(|e| e.path.eq_ignore_ascii_case(&cp))
            {
                s.st_ver = i;
                s.st_ver_touched = true;
            }
        }
        // 没手动改过扫描目录：默认始终跟随软件当前位置 `<exe>\ISO\`；
        // 只有在 exe 附近（上级目录）能找到 ISO 时才自动改过去，不跨盘捡旧安装的目录。
        if !s.scan_root_custom && !palingenesis_core::images::has_images(&s.scan_root) {
            if let Some(d) = palingenesis_core::images::discover_root_near(false) {
                s.scan_root = d;
            }
        }
        // QA 钩子（仅 debug 构建；实现在 debug_hooks.rs）
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_start(&mut s);
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_backup(&mut s);
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_restore(&mut s);
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_confirm_demo(&mut s);
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_update_demo(&mut s);
        s
    }

    /// 下载列表的落盘位置（%LOCALAPPDATA%\Palingenesis\downloads.json）。
    pub(super) fn dl_state_path() -> String {
        format!("{}downloads.json", palingenesis_core::data_dir())
    }

    pub(super) fn state_path(&self) -> String {
        self.dl_state_override
            .clone()
            .unwrap_or_else(Self::dl_state_path)
    }

    /// 保存下载列表 / 保存位置 / 连接数。正在下的写成「已暂停」快照，重启后不自动开跑。
    pub fn save_dl(&self) {
        use serde_json::json;
        let queue: Vec<serde_json::Value> = self
            .dl_queue
            .iter()
            .map(|t| {
                let snap = !t.done && !t.paused && !t.failed;
                let (pct, bytes) = if snap {
                    t.live
                        .as_ref()
                        .and_then(|l| l.lock().ok())
                        .map(|g| (g.pct, g.bytes))
                        .unwrap_or((t.pct, t.bytes))
                } else {
                    (t.pct, t.bytes)
                };
                json!({
                    "sys": t.sys,
                    "pick": t.pick,
                    "dir": t.dir,
                    "paused": t.paused || snap,
                    "done": t.done,
                    "failed": t.failed,
                    "pct": pct,
                    "bytes": bytes,
                    "err": t.err,
                    "verified": t.verified,
                })
            })
            .collect();
        let v = json!({
            "v": 2,
            "app_dir": self.exe_dir,
            "save_dir": self.dl_save_dir,
            "save_dir_custom": self.dl_save_custom,
            "scan_root": self.scan_root,
            "scan_root_custom": self.scan_root_custom,
            "pe_custom_path": self.pe_custom_path,
            "conn": self.dl_conn,
            "reg_backup_dir": self.reg_backup_dir,
            "log_level": self.dd_sel[DD_SET_LOG as usize],
            "update_source": self.dd_sel[DD_SET_UPDATE_SOURCE as usize].min(1),
            "update_channel": self.dd_sel[DD_SET_UPDATE as usize].min(1),
            "theme_mode": self.dd_sel[DD_SET_THEME as usize].min(2),
            "bk_dir": self.bk_dir,
            "bk_last": self.bk_last.as_ref().map(|l| json!({
                "size_gb": l.size_gb,
                "stamp": l.stamp,
            })),
            "queue": queue,
        });
        if let Ok(s) = serde_json::to_string_pretty(&v) {
            // 先写 .tmp 再替换：这一步现在每次点步进器都会触发，
            // 直接覆盖写在断电/强杀时可能留下半截 JSON，导致设置和队列一起丢。
            let path = self.state_path();
            let tmp = format!("{path}.tmp");
            if std::fs::write(&tmp, &s).is_ok() && std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &s);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    /// 启动时恢复下载列表（只恢复列表，不自动开始任何下载）。
    pub(super) fn load_dl(&mut self) {
        self.load_dl_from(&Self::dl_state_path());
    }

    pub(super) fn load_dl_from(&mut self, path: &str) {
        let Ok(s) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else {
            return;
        };
        if let Some(c) = v.get("save_dir_custom").and_then(|x| x.as_bool()) {
            self.dl_save_custom = c;
        }
        if self.dl_save_custom {
            if let Some(d) = v.get("save_dir").and_then(|x| x.as_str()) {
                if !d.trim().is_empty() {
                    self.dl_save_dir = d.to_string();
                }
            }
        }
        // 旧版 downloads.json 没有 app_dir。若“自定义”目录其实正好是另一个解压副本的 ISO
        // 文件夹（如 preview2 的 ISO 被 preview5 沿用），把它视为旧默认而不是用户自选：
        // 恢复为当前 exe 的 ISO 目录，避免把新版本下载写回旧版本文件夹。
        let legacy_no_app_dir = v.get("app_dir").and_then(|x| x.as_str()).is_none();
        if legacy_no_app_dir
            && self.dl_save_custom
            && is_other_package_iso_dir(&self.dl_save_dir, &self.exe_dir)
        {
            self.dl_save_custom = false;
            self.dl_save_dir = format!("{}\\ISO\\", self.exe_dir.trim_end_matches('\\'));
        }
        if let Some(c) = v.get("scan_root_custom").and_then(|x| x.as_bool()) {
            self.scan_root_custom = c;
        }
        if self.scan_root_custom {
            if let Some(r) = v.get("scan_root").and_then(|x| x.as_str()) {
                if !r.trim().is_empty() {
                    self.scan_root = norm_root(r);
                }
            }
        }
        if let Some(p) = v.get("pe_custom_path").and_then(|x| x.as_str()) {
            if !p.trim().is_empty() {
                self.pe_custom_path = Some(p.to_string());
            }
        }
        if let Some(c) = v.get("conn").and_then(|x| x.as_u64()) {
            self.dl_conn = (c as i64).clamp(1, 16) as u32;
        }
        if let Some(d) = v.get("reg_backup_dir").and_then(|x| x.as_str()) {
            let d = d.trim();
            // 旧版默认（相对路径 / 写死 C 盘）迁移成「随存储分区」默认值
            self.reg_backup_dir = if d.is_empty()
                || d.eq_ignore_ascii_case("\\Palingenesis\\RegBackup")
                || d.eq_ignore_ascii_case("C:\\Palingenesis\\RegBackup")
            {
                String::new()
            } else {
                d.to_string()
            };
        }
        if let Some(l) = v.get("log_level").and_then(|x| x.as_u64()) {
            let lv = l.min(2) as u8;
            self.dd_sel[DD_SET_LOG as usize] = lv as usize;
            palingenesis_core::log::set_verbosity(lv);
        }
        // 旧版把 Gitee 混在 update_channel = 2 里；迁移为独立更新源 + 默认 Preview 版本通道。
        let mut legacy_gitee_source = false;
        if let Some(c) = v.get("update_channel").and_then(|x| x.as_u64()) {
            if c >= 2 {
                legacy_gitee_source = true;
                self.dd_sel[DD_SET_UPDATE as usize] = 1;
            } else {
                self.dd_sel[DD_SET_UPDATE as usize] = c as usize;
            }
        }
        if let Some(s) = v.get("update_source").and_then(|x| x.as_u64()) {
            self.dd_sel[DD_SET_UPDATE_SOURCE as usize] = s.min(1) as usize;
        } else if legacy_gitee_source {
            self.dd_sel[DD_SET_UPDATE_SOURCE as usize] = 1;
        }
        if let Some(m) = v.get("theme_mode").and_then(|x| x.as_u64()) {
            self.dd_sel[DD_SET_THEME as usize] = m.min(2) as usize;
        }
        if let Some(d) = v.get("bk_dir").and_then(|x| x.as_str()) {
            if !d.trim().is_empty() {
                self.bk_dir = norm_dir(d);
            }
        }
        if let Some(l) = v.get("bk_last") {
            if let (Some(size_gb), Some(stamp)) = (
                l.get("size_gb").and_then(|x| x.as_u64()),
                l.get("stamp").and_then(|x| x.as_str()),
            ) {
                if !stamp.is_empty() {
                    self.bk_last = Some(BkLast {
                        size_gb: size_gb.min(u32::MAX as u64) as u32,
                        stamp: stamp.to_string(),
                    });
                }
            }
        }
        let mut queue: Vec<DlTask> = Vec::new();
        if let Some(arr) = v.get("queue").and_then(|x| x.as_array()) {
            for it in arr {
                let (Some(sys), Some(pick)) = (
                    it.get("sys").and_then(|x| x.as_u64()),
                    it.get("pick").and_then(|x| x.as_u64()),
                ) else {
                    continue;
                };
                let (sys, pick) = (sys as usize, pick as usize);
                if mock::DL_SYSTEMS
                    .get(sys)
                    .and_then(|x| x.versions.get(pick))
                    .is_none()
                {
                    continue;
                }
                if queue.iter().any(|t| t.sys == sys && t.pick == pick) {
                    continue;
                }
                queue.push(DlTask {
                    sys,
                    pick,
                    dir: it
                        .get("dir")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    paused: it.get("paused").and_then(|x| x.as_bool()).unwrap_or(false),
                    done: it.get("done").and_then(|x| x.as_bool()).unwrap_or(false),
                    failed: it.get("failed").and_then(|x| x.as_bool()).unwrap_or(false),
                    missing: false,
                    pct: it.get("pct").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    bytes: it.get("bytes").and_then(|x| x.as_u64()).unwrap_or(0),
                    err: it
                        .get("err")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string()),
                    verified: it.get("verified").and_then(|x| x.as_bool()),
                    checking: false,
                    live: None,
                    cancel: None,
                    pid: None,
                    req: None,
                    worker: None,
                });
            }
        }
        // 换了一个解压目录（如 preview.2 → preview.5）时，旧版 downloads.json 的队列项仍带着
        // 旧 exe 的绝对路径。未完成的下载（含暂停）要改用当前 exe 的目录，否则点「继续」
        // 就会把新版本下载又写回旧版本文件夹。已完成记录保留旧路径，作为历史使用。
        let saved_app_dir = v.get("app_dir").and_then(|x| x.as_str()).map(norm_dir);
        let app_moved = saved_app_dir.as_deref() != Some(norm_dir(&self.exe_dir).as_str());
        for t in &mut queue {
            if t.done {
                continue;
            }
            let is_pe = mock::DL_SYSTEMS.get(t.sys).map(|s| s.pe).unwrap_or(false);
            if is_pe {
                // PE 永远放在当前 exe 的 PE 目录。
                t.dir = self.job_dir(t.sys);
            } else if app_moved && !self.dl_save_custom {
                t.dir = self.dl_save_dir.clone();
            }
        }
        // 完成记录保留（Edge 下载历史）；镜像文件被外部删掉的标记出来
        let exists = |dir: &str, sys: usize, pick: usize| -> bool {
            match mock::DL_SYSTEMS.get(sys).and_then(|x| x.versions.get(pick)) {
                Some(v) => std::path::Path::new(dir).join(v.file).exists(),
                None => false,
            }
        };
        for t in &mut queue {
            if t.done {
                let dir = if t.dir.is_empty() {
                    self.job_dir(t.sys)
                } else {
                    t.dir.clone()
                };
                t.missing = !exists(&dir, t.sys, t.pick);
            }
        }
        self.dl_queue = queue;
    }

    /// 确定性伪随机（演示进度用，无外部依赖）。
    pub fn next_f(&mut self, lo: f32, hi: f32) -> f32 {
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        lo + (hi - lo) * ((self.rng >> 8) & 0xFFFF) as f32 / 65535.0
    }

    pub fn os(&self) -> OsVer {
        // 真实镜像：按 XML 的 WINDOWS/VERSION/BUILD 判 7/10/11（四段版本时 build 是第 3 段）
        let build = self
            .selected_image()
            .and_then(|i| i.version.as_deref())
            .and_then(|v| v.split('.').nth(2))
            .and_then(|b| b.parse::<u32>().ok())
            .unwrap_or(0);
        if build == 0 || build >= 22000 {
            OsVer::Win11
        } else if build >= 10240 {
            OsVer::Win10
        } else {
            OsVer::Win7
        }
    }

    /// 当前生效的深浅模式：手动选择优先，否则跟随系统应用模式。
    pub fn dark_theme(&self) -> bool {
        match self.dd_sel[DD_SET_THEME as usize] {
            1 => false,
            2 => true,
            _ => self.sys_theme.dark,
        }
    }

    /// 当前生效主题：仅「跟随系统」时套用系统强调色；手动浅色/深色使用设计规范固定色板。
    pub fn resolved_theme(&self) -> palingenesis_ui::theme::Theme {
        let follow = self.dd_sel[DD_SET_THEME as usize] == 0;
        let accent = if follow { self.sys_theme.accent } else { None };
        palingenesis_ui::theme::Theme::resolve(self.dark_theme(), accent)
    }

    /// 当前选中的安装目标。
    pub fn target(&self) -> Option<&Part> {
        self.parts.get(self.part_sel)
    }

    /// 目标分区的稳定身份（磁盘号 + 字节偏移）；用于刷新后找回同一分区。
    pub(super) fn target_key(&self) -> Option<(u32, u64)> {
        self.target().map(|p| (p.disk_index, p.offset))
    }
}
