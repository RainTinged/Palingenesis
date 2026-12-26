//! AppState 的动作分发（Action → 状态转换）子模块（由 state.rs 的 impl 拆出，P3 结构整理）。
//! 纯状态处理，平台层效果仍由 main.rs 的 platform_action 执行。

use super::*;

impl AppState {
    pub(crate) fn do_action(&mut self, a: Action) -> bool {
        let r = self.do_action_inner(a);
        // 下载列表变化 → 立刻落盘（重启后恢复）
        if matches!(
            a,
            Action::DlQueue(_)
                | Action::DlQueueRemove(_)
                | Action::DlQueueResume(_)
                | Action::DlQueuePause(_)
                | Action::DlQueueClear
        ) {
            self.save_dl();
        }
        r
    }

    fn do_action_inner(&mut self, a: Action) -> bool {
        if self.pt_busy || self.bl_busy() {
            return false;
        }
        if !matches!(a, Action::AdvField(_)) {
            self.adv_text_focus = None;
        }
        match a {
            Action::Next => {
                match self.step {
                    STEP_IMAGE => {
                        self.step = STEP_TARGET;
                        self.ensure_part();
                    }
                    STEP_TARGET => {
                        if self
                            .target()
                            .map(|p| self.part_lock(p).is_none())
                            .unwrap_or(false)
                        {
                            if self.ctx == Ctx::PeFresh {
                                // 已经运行在 WinPE 启动盘里：没有“获取 PE”步骤，直接去确认。
                                self.step = STEP_CONFIRM;
                            } else {
                                self.step = STEP_PE_GET;
                                self.scroll = 0;
                                self.peget_begin();
                            }
                        }
                    }
                    STEP_PE_GET => {
                        if self.peget_ready() {
                            self.peget.auto_at = None;
                            self.peget_cancel_bg();
                            self.step = STEP_CONFIRM;
                        }
                    }
                    STEP_CONFIRM if self.confirmed && !self.preflight_bad() => {
                        self.start_deploy_flow();
                    }
                    _ => {}
                }
                self.scroll = 0;
            }
            Action::Back => match self.step {
                STEP_IMAGE => {}
                STEP_DEPLOY => {
                    // 已撤销 PE 引导才能离开第 5 步；回到确认页后必须重新确认，
                    // 不能用 Back 绕过“准备中/待重启”的锁定。
                    if self.pe_revoked && !self.pe_cancel_pending {
                        self.step = STEP_CONFIRM;
                        self.confirmed = false;
                        self.scroll = 0;
                    }
                }
                STEP_TARGET => {
                    self.step = STEP_IMAGE;
                    self.scroll = 0;
                }
                STEP_PE_GET => {
                    self.peget_cancel_bg();
                    self.peget.auto_at = None;
                    self.peget.scan_pending = false;
                    self.peget.phase = PeGetPhase::Idle;
                    self.step = STEP_TARGET;
                    self.scroll = 0;
                }
                STEP_CONFIRM => {
                    if self.ctx == Ctx::PeFresh {
                        // WinPE 全新安装：确认页的“上一步”回到目标分区，不去 PE 获取。
                        self.step = STEP_TARGET;
                        self.scroll = 0;
                    } else {
                        self.step = STEP_PE_GET;
                        self.scroll = 0;
                        if self.peget.phase == PeGetPhase::Ready && self.peget.chosen.is_some() {
                            self.peget.auto_at = Some(
                                std::time::Instant::now()
                                    + std::time::Duration::from_secs(PEGET_COUNTDOWN_SECS as u64),
                            );
                        } else {
                            self.peget_begin();
                        }
                    }
                }
                _ => {}
            },
            Action::GotoStep(n) => {
                let n = n.clamp(1, STEP_COUNT);
                // 已运行在 WinPE 时没有 PE 获取步骤；即使旧调用点传 3 也直接到确认。
                let n = if self.ctx == Ctx::PeFresh && n == STEP_PE_GET {
                    STEP_CONFIRM
                } else {
                    n
                };
                if n == self.step && n == STEP_PE_GET {
                    // 兼容旧 screens 的「重新检查」写法
                    self.peget_begin();
                    self.scroll = 0;
                } else {
                    if self.step == STEP_PE_GET {
                        self.peget_cancel_bg();
                        self.peget.auto_at = None;
                        self.peget.scan_pending = false;
                        if !self.peget_ready() {
                            self.peget.phase = PeGetPhase::Idle;
                        }
                    }
                    self.step = n;
                    self.scroll = 0;
                    if n == STEP_PE_GET {
                        if self.peget_ready() {
                            if self.peget.auto_at.is_none() {
                                self.peget.auto_at = Some(
                                    std::time::Instant::now()
                                        + std::time::Duration::from_secs(
                                            PEGET_COUNTDOWN_SECS as u64,
                                        ),
                                );
                            }
                        } else {
                            self.peget_begin();
                        }
                    }
                }
            }
            Action::ToggleOptFormat => self.opt_format_partition = !self.opt_format_partition,
            Action::ToggleOptAddBoot => self.opt_add_boot = !self.opt_add_boot,
            Action::OpenAdvanced => {
                self.adv_open = true;
                self.adv_cat = 0;
                self.adv_text_focus = None;
                self.clear_adv_confirm();
                self.refresh_driver_snapshot();
                self.adv_initial = Some(self.capture_adv());
                self.scroll = 0;
            }
            Action::AdvClose => {
                // 保存并返回：校验与 G9/全盘护航确认都在按钮层拦截，这里再兜底一次。
                let blocked = self.adv_confirmation_blocked();
                if !blocked && self.adv_validation_error().is_none() {
                    if self
                        .adv_changed_items(self.driver_snapshot.as_ref())
                        .is_empty()
                    {
                        self.adv_open = false;
                        self.adv_initial = None;
                        self.clear_adv_confirm();
                    } else {
                        self.adv_confirm = true;
                        self.adv_confirm_scroll = 0;
                        self.adv_confirm_max = 0;
                        self.hover = None;
                        self.pressed = None;
                        self.focus = None;
                        self.kbd = false;
                    }
                }
                self.adv_text_focus = None;
                self.scroll = 0;
            }
            Action::AdvConfirmSave => {
                // 弹窗打开期间背景状态被锁定，这里仍复核一次，避免状态异常时误保存。
                let blocked = self.adv_confirmation_blocked();
                if !blocked && self.adv_validation_error().is_none() {
                    self.adv_open = false;
                    self.adv_initial = None;
                }
                self.clear_adv_confirm();
                self.adv_text_focus = None;
                self.scroll = 0;
                self.hover = None;
                self.pressed = None;
                self.focus = None;
                self.kbd = false;
            }
            Action::AdvConfirmBack => {
                self.clear_adv_confirm();
                self.hover = None;
                self.pressed = None;
                self.focus = None;
                self.kbd = false;
            }
            Action::AdvCancel => {
                if let Some(snap) = self.adv_initial.take() {
                    self.restore_adv(snap);
                    self.refresh_driver_snapshot();
                }
                self.adv_open = false;
                self.adv_text_focus = None;
                self.scroll = 0;
                self.clear_adv_confirm();
            }
            Action::AdvCat(i) => {
                self.adv_cat = i.min(3);
                self.adv_text_focus = None;
                self.scroll = 0;
                if self.driver_snapshot.is_none() {
                    self.refresh_driver_snapshot();
                }
            }
            Action::AdvDriverRescan => self.refresh_driver_snapshot(),
            Action::AdvDriverDefault => {
                self.opt_driver_dir = None;
                self.refresh_driver_snapshot();
            }
            Action::AdvDriverOpenDir | Action::AdvDriverPickDir => {}
            Action::AdvToggle(k) => {
                self.kbd = false;
                match k {
                    ADV_T_UNATTENDED => {
                        self.adv_unattended = !self.adv_unattended;
                        if self.adv_unattended {
                            // 无人值守与「跳过 Win11 联网账户要求」二选一：
                            // 打开无人值守时自动关掉原开关，避免两者同时生效；
                            // 若此前已勾选则记录冲突（计划显示“跳过 · 二选一”，不计失败）。
                            if self.adv_e10 {
                                self.adv_e10_conflict = true;
                            }
                            self.adv_e10 = false;
                        } else {
                            self.adv_e10_conflict = false;
                            // 关闭后相关输入项立即失去焦点，避免继续编辑被锁定的字段。
                            self.adv_text_focus = None;
                        }
                    }
                    ADV_T_C15 => self.adv_c15 = !self.adv_c15,
                    ADV_T_E5 => self.adv_e5 = !self.adv_e5,
                    ADV_T_E9 => self.adv_e9 = !self.adv_e9,
                    ADV_T_E10 => {
                        if self.is_win11_target() && !self.adv_unattended {
                            self.adv_e10 = !self.adv_e10;
                            self.adv_e10_conflict = false;
                        }
                    }
                    ADV_T_E11 => {
                        if self.is_win11_target() {
                            self.adv_e11 = !self.adv_e11;
                        }
                    }
                    ADV_T_G9 => {
                        if self.g9_available() {
                            self.adv_g9 = !self.adv_g9;
                            if !self.adv_g9 {
                                self.adv_g9_ok = false;
                            }
                        }
                    }
                    ADV_T_G9OK => {
                        if self.adv_g9 && self.g9_available() {
                            self.adv_g9_ok = !self.adv_g9_ok;
                        }
                    }
                    ADV_T_PE_RESCUE => {
                        // PE 修复箱仅面向桌面模式；WinPE 直接部署模式不开放。
                        if self.ctx == Ctx::Desktop {
                            self.adv_pe_rescue = !self.adv_pe_rescue;
                        }
                    }
                    ADV_T_FULL_WIPE => {
                        if self.full_wipe_available() {
                            self.adv_full_wipe = !self.adv_full_wipe;
                            if !self.adv_full_wipe {
                                self.adv_full_wipe_ok = false;
                            }
                        }
                    }
                    ADV_T_FULL_WIPE_OK => {
                        if self.adv_full_wipe && self.full_wipe_available() {
                            self.adv_full_wipe_ok = !self.adv_full_wipe_ok;
                        }
                    }
                    ADV_T_F1_HIDDEN => self.adv_f1.hidden = !self.adv_f1.hidden,
                    ADV_T_F1_WAIT => self.adv_f1.wait = !self.adv_f1.wait,
                    ADV_T_F1_ABORT => self.adv_f1.fail_abort = !self.adv_f1.fail_abort,
                    ADV_T_FORCE_NVME => {
                        let (major, arch) = self.driver_target_info();
                        if major == 6 && arch.eq_ignore_ascii_case("amd64") {
                            self.adv_force_nvme = !self.adv_force_nvme;
                            self.adv_force_nvme_touched = true;
                        }
                    }
                    ADV_T_FORCE_USB3 => {
                        let (major, arch) = self.driver_target_info();
                        if major == 6 && arch.eq_ignore_ascii_case("amd64") {
                            self.adv_force_usb3 = !self.adv_force_usb3;
                            self.adv_force_usb3_touched = true;
                        }
                    }
                    ADV_T_FORCE_STORAGE => {
                        self.adv_force_storage = !self.adv_force_storage;
                        self.adv_force_storage_touched = true;
                    }
                    _ => {}
                }
            }
            Action::AdvField(id) => {
                self.kbd = false;
                if self.adv_field_enabled(id) {
                    self.adv_text_focus = Some(id);
                }
            }
            Action::AdvRemoveReg(i) => {
                if i < self.adv_reg_files.len() {
                    self.adv_reg_files.remove(i);
                }
            }
            Action::AdvClearHook(id) => match id {
                1 => self.adv_f1.cmd.clear(),
                2 => self.adv_f2.cmd.clear(),
                3 => self.adv_f3.cmd.clear(),
                _ => {}
            },
            Action::AdvResetOptions => self.adv_reset_options(),
            Action::AdvPickReg | Action::AdvPickHook(_) => {}
            Action::CancelPrepRestart => self.cancel_prep_restart(),
            Action::PeGetRecheck => {
                self.peget_begin();
            }
            Action::PeGetRetry => {
                self.peget_retry();
            }
            Action::PeGetPickLocal => {}
            Action::PeGetToUsb => {
                self.peget_cancel_bg();
                self.peget.auto_at = None;
                self.peget.scan_pending = false;
                if matches!(
                    self.peget.phase,
                    PeGetPhase::Checking
                        | PeGetPhase::Downloading
                        | PeGetPhase::Verifying
                        | PeGetPhase::LocalChecking
                ) {
                    self.peget.phase = PeGetPhase::Idle;
                }
                self.enter_page(PAGE_PEWRITE);
                self.pe_disks = None;
                self.pe_scanning = false;
            }
            Action::PeGetChoose => {
                if self.peget.phase == PeGetPhase::Fail {
                    if !self.peget.scan.is_empty() {
                        self.peget.choices = self.peget.scan.clone();
                        self.peget.choice_sel = None;
                        self.peget.phase = PeGetPhase::Choose;
                    } else {
                        self.peget_start_scan();
                    }
                }
            }
            Action::PeGetChoicePick(i) => {
                if self.peget.phase == PeGetPhase::Choose && i < self.peget.choices.len() {
                    self.peget.choice_sel = Some(i);
                }
            }
            Action::PeGetUseChoice => {
                if self.peget.phase == PeGetPhase::Choose {
                    if let Some(i) = self.peget.choice_sel {
                        if let Some(c) = self.peget.choices.get(i).cloned() {
                            self.peget.chosen = Some(c);
                            self.peget.source = PeSource::Folder;
                            self.peget.phase = PeGetPhase::Ready;
                            self.peget.err_kind = PeGetErr::None;
                            self.peget.error.clear();
                            self.peget.reason.clear();
                            self.peget.pct = 100.0;
                            self.peget.auto_at = Some(
                                std::time::Instant::now()
                                    + std::time::Duration::from_secs(PEGET_COUNTDOWN_SECS as u64),
                            );
                        }
                    }
                }
            }
            Action::PeGetCancelChoose => {
                if self.peget.phase == PeGetPhase::Choose {
                    self.peget.phase = PeGetPhase::Fail;
                    self.peget.choice_sel = None;
                    self.peget.choices.clear();
                    if self.peget.error.is_empty() {
                        self.peget.error = "下载失败：服务器暂时不可用".into();
                        self.peget.reason = "服务器暂时不可用".into();
                    }
                }
            }
            Action::StartDeploy => {
                if self.confirmed && !self.preflight_bad() {
                    self.start_deploy_flow();
                }
            }
            Action::CancelPeSetup => self.cancel_pe_setup(),
            Action::CancelPeTask => {
                if self
                    .pe_prog_view()
                    .is_some_and(|p| !p.done && p.err.is_none())
                {
                    palingenesis_core::deploy::request_pe_cancel();
                    if let Some(p) = &self.pe_prog {
                        if let Ok(mut g) = p.lock() {
                            g.msg = "正在取消部署：当前步骤完成后停止…".into();
                        }
                    }
                }
            }
            Action::PeAdvCancel => {
                if self
                    .pe_prog_view()
                    .is_some_and(|p| p.adv_state == palingenesis_core::deploy::AdvFlowState::Confirm)
                {
                    palingenesis_core::deploy::request_pe_adv_cancel();
                }
            }
            Action::PeAdvConfirm => {
                if self
                    .pe_prog_view()
                    .is_some_and(|p| p.adv_state == palingenesis_core::deploy::AdvFlowState::Confirm)
                {
                    palingenesis_core::deploy::request_pe_adv_confirm();
                }
            }
            Action::RetryPeSetup => {
                if self.pe_cancel_pending {
                    return true;
                }
                self.pe_setup = None;
                self.prep_restart_at = None;
                self.prep_restart_due = false;
                self.prep_restart_canceled = false;
                self.pe_revoked = false;
                self.pe_restarting = false;
                self.pe_logs_keep.clear();
                self.start_pe_setup();
            }
            Action::StartBackup => {
                if self.qa_sim {
                    palingenesis_core::log::info("qa", "模拟环境：忽略真实备份开始");
                    return true;
                }
                // 只在待开始态、目标可写、且剩余空间读得到并 ≥20 GB 时才真正开跑
                //（画面上按钮也是这么禁用的）。
                let free_ok = self
                    .bk_free_bytes()
                    .map(|b| (b / (1 << 30)) >= BK_MIN_FREE_GB as u64)
                    .unwrap_or(false);
                let ready = free_ok
                    && !self.bk_dir.trim().is_empty()
                    && !matches!(
                        self.bk_dir_state(),
                        palingenesis_core::dl::DirState::Denied
                            | palingenesis_core::dl::DirState::Unreachable
                    );
                if self.backup.is_none() && ready {
                    let source = self.bk_source_path();
                    let snapshot = Self::bk_needs_snapshot(&source);
                    if snapshot && !palingenesis_core::is_admin() {
                        let (_, name) = self.bk_output_path();
                        self.backup = Some(Backup {
                            ph: BK_FAIL,
                            pct: 0.0,
                            file: name,
                            size_gb: self.bk_estimate_gb(),
                            started: std::time::Instant::now(),
                            stage_t0: std::time::Instant::now(),
                            err: "需要管理员权限才能创建卷影快照并备份 C:".to_string(),
                            written_bytes: 0,
                            total_bytes: 0,
                            size_bytes: 0,
                            sha256: String::new(),
                        });
                        return true;
                    }
                    if palingenesis_core::backup::wimlib_exe().is_none() {
                        let (_, name) = self.bk_output_path();
                        self.backup = Some(Backup {
                            ph: BK_FAIL,
                            pct: 0.0,
                            file: name,
                            size_gb: self.bk_estimate_gb(),
                            started: std::time::Instant::now(),
                            stage_t0: std::time::Instant::now(),
                            err: "wimlib-imagex.exe 不可用".to_string(),
                            written_bytes: 0,
                            total_bytes: 0,
                            size_bytes: 0,
                            sha256: String::new(),
                        });
                        return true;
                    }
                    let (path, file) = self.bk_output_path();
                    let est = self.bk_estimate_gb();
                    let _ = std::fs::create_dir_all(&self.bk_dir);
                    palingenesis_core::log::info(
                        "backup",
                        &format!(
                            "开始备份 {} → {path}（预计 {est} GB，快照={snapshot}）",
                            source
                        ),
                    );
                    let live = std::sync::Arc::new(std::sync::Mutex::new(
                        palingenesis_core::backup::BkProgress::default(),
                    ));
                    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let child = std::sync::Arc::new(std::sync::Mutex::new(None));
                    let req = palingenesis_core::backup::BackupRequest {
                        source,
                        wim_path: path,
                        image_name: "C: system backup".to_string(),
                        snapshot,
                    };
                    let live_job = live.clone();
                    let cancel_job = cancel.clone();
                    let child_job = child.clone();
                    let worker = std::thread::spawn(move || {
                        let _ =
                            palingenesis_core::backup::run(req, live_job, cancel_job, child_job);
                    });
                    self.bk_job = Some(BkJob {
                        live,
                        cancel,
                        child,
                        worker: Some(worker),
                    });
                    self.backup = Some(Backup {
                        ph: BK_RUN,
                        pct: 0.0,
                        file,
                        size_gb: est,
                        started: std::time::Instant::now(),
                        stage_t0: std::time::Instant::now(),
                        err: String::new(),
                        written_bytes: 0,
                        total_bytes: 0,
                        size_bytes: 0,
                        sha256: String::new(),
                    });
                    self.bk_cancelled = false;
                }
            }
            Action::CancelBackup => {
                // 真实任务：置取消位并杀掉 wimlib 子进程；哈希阶段没有子进程，靠取消位。
                if let Some(mut job) = self.bk_job.take() {
                    job.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    if let Some(c) = job.child.lock().unwrap().as_mut() {
                        let _ = c.kill();
                    }
                    // 等备份 worker 退出（取消后它只做清理 / 收尾，不会写最终 WIM）。
                    if let Some(h) = job.worker.take() {
                        let _ = h.join();
                    }
                }
                self.backup = None;
                self.bk_cancelled = true;
                palingenesis_core::log::warn("backup", "用户取消了备份");
            }
            Action::BkReset => self.backup = None,
            // ---- 开始页 ----
            Action::StDownload => {
                self.slide(1);
                self.st_err = 0;
                self.st_exited = false;
                // 已下好 / 正在下：不重来；PE 文件夹里已有这个文件就直接当就绪
                if self.st_dl.is_none() {
                    if self.pe_selected_ready() {
                        self.st_dl = Some(Prog {
                            pct: 100.0,
                            done: true,
                        });
                        self.st_dl_verified = None;
                    } else {
                        self.st_dl_begin();
                    }
                }
            }
            Action::StPauseDl => {
                if let Some(d) = &self.st_dl {
                    if !d.done {
                        if self.st_paused {
                            // 继续：重新起 aria2，从 .aria2 控制文件续传
                            self.st_paused = false;
                            if let Some(l) = &self.st_dl_live {
                                if let Ok(mut g) = l.lock() {
                                    g.err = None;
                                    g.done = false;
                                }
                            }
                            self.st_dl_queue_worker();
                        } else {
                            // 暂停：杀掉 aria2，保留半成品与控制文件
                            self.st_paused = true;
                            self.st_dl_stop();
                        }
                    }
                }
            }
            Action::StCancelDl => {
                self.slide(-1);
                self.st_dl_stop();
                self.st_dl = None;
                self.st_dl_live = None;
                self.st_dl_job = None;
                self.st_dl_sha.clear();
                self.st_dl_verified = None;
                self.st_dl_err = None;
                self.st_paused = false;
                self.st_err = 0;
            }
            Action::StRetryDl => {
                self.slide(1);
                self.st_err = 0;
                self.st_dl_err = None;
                self.st_paused = false;
                if self.st_dl.is_none() {
                    self.st_dl = Some(Prog {
                        pct: 0.0,
                        done: false,
                    });
                }
                if let Some(l) = &self.st_dl_live {
                    if let Ok(mut g) = l.lock() {
                        g.err = None;
                        g.done = false;
                        g.checking = false;
                    }
                }
                self.st_dl_queue_worker();
            }
            Action::PeLogToggle => {
                self.pe_log_open = !self.pe_log_open;
                if self.pe_log_open {
                    // 展开日志是“进入日志盒查看”：页面回到顶部，盒内直接滚到最新一条。
                    self.scroll = 0;
                    self.log_view.scroll = i32::MAX;
                    self.pe_adv_open = false;
                    self.sbar_log = None;
                } else {
                    // 收起日志：清理滚动激活与滑块，避免隐藏区域继续拦截滚轮/残留滑块。
                    self.log_view.scroll = 0;
                    self.log_view.active = false;
                    self.sbar_log = None;
                }
            }
            Action::PeAdvToggle => {
                self.pe_adv_open = !self.pe_adv_open;
                if self.pe_adv_open {
                    self.scroll = 0;
                    self.pe_log_open = false;
                    // 高级选项面板复用 log_view 的滚动状态：展开时从顶部开始。
                    self.log_view.scroll = 0;
                    self.log_view.max = 0;
                    self.log_view.active = false;
                    self.sbar_log = None;
                } else {
                    self.log_view.scroll = 0;
                    self.log_view.max = 0;
                    self.log_view.active = false;
                    self.sbar_log = None;
                }
            }
            Action::CloseWindow => {
                // 窗口关闭由平台层执行（PostMessageW WM_CLOSE）；状态层不做事。
            }
            Action::RetryPeDeploy => {
                // 只有旧部署 worker 真正退出后才允许重新部署，避免两个 worker 同时写盘。
                if !self.pe_deploy_running() {
                    if let Some(h) = self.pe_task_worker.take() {
                        let _ = h.join();
                    }
                    self.pe_reboot_due = false;
                    self.pe_reboot_attempted = false;
                    self.pe_log_open = false;
                    self.pe_adv_open = false;
                    self.log_view = ScrollArea::default();
                    self.sbar_log = None;
                    self.scroll = 0;
                    if self.ctx == Ctx::PeTask {
                        self.start_pe_task();
                    } else if self.ctx == Ctx::PeFresh {
                        self.start_pe_direct_deploy();
                    }
                }
            }
            Action::StVerToggle => {
                let dir = if self.st_ver_open { -1 } else { 1 };
                self.slide(dir);
                if self.st_ver_open {
                    // 关闭 = 放弃未提交的待选
                    self.st_ver_open = false;
                    self.st_ver_pending = None;
                } else {
                    // 打开时以当前版本为待选起点
                    self.st_ver_open = true;
                    self.st_ver_pending =
                        self.pe_entries().get(self.st_ver).map(|e| e.path.clone());
                    self.pe_list_reveal = true;
                }
            }
            Action::StVerPick(i) => {
                // 只记“待选”，按「用这个版本」才真正生效
                if let Some(e) = self.pe_entries().get(i) {
                    self.st_ver_pending = Some(e.path.clone());
                }
            }
            Action::StVerUse => {
                self.st_ver_touched = true;
                if let Some(path) = self.st_ver_pending.take() {
                    let entries = self.pe_entries();
                    // 使用前按稳定路径重新定位并校验：刷新后列表顺序变了也不会选错 PE。
                    let found = entries
                        .iter()
                        .position(|e| e.path.eq_ignore_ascii_case(&path));
                    if let Some(i) = found {
                        if i >= entries.len() || !entries[i].path.eq_ignore_ascii_case(&path) {
                            palingenesis_core::log::warn(
                                "pe",
                                "待选 PE 在列表中已失效，忽略本次选择",
                            );
                        } else if self.st_ver != i {
                            self.st_ver = i;
                            // 换版本 = 旧镜像作废（与列表底部那句提示一致）
                            self.st_dl_stop();
                            self.st_dl = None;
                            self.st_dl_live = None;
                            self.st_dl_job = None;
                            self.st_dl_sha.clear();
                            self.st_dl_verified = None;
                            self.st_dl_err = None;
                            self.st_wr = None;
                            self.st_ok = false;
                            self.st_err = 0;
                            self.st_step = 1;
                            self.st_exited = false;
                            // 选中的版本 PE 文件夹里已经有 → 直接显示“已就绪”
                            if self.pe_selected_ready() {
                                self.st_dl = Some(Prog {
                                    pct: 100.0,
                                    done: true,
                                });
                            }
                        }
                    } else {
                        palingenesis_core::log::warn(
                            "pe",
                            "待选 PE 已不在列表中（文件被删除或重命名），忽略本次选择",
                        );
                    }
                }
                if self.st_ver_open {
                    self.slide(-1);
                }
                self.st_ver_open = false;
            }
            Action::StNext => {
                if self.st_dl.as_ref().map(|d| d.done).unwrap_or(false)
                    && self.st_step == 1
                    && self.st_dl_verified != Some(false)
                {
                    self.slide(1);
                    self.st_step = 2;
                    self.st_ok = false;
                    self.st_exited = false;
                }
            }
            Action::StToggleOk => self.st_ok = !self.st_ok,
            Action::StPickDisk(i) => {
                if let Some(list) = &self.pe_disks {
                    if i < list.len() && self.st_wr.is_none() {
                        self.pe_disk = i;
                    }
                }
            }
            Action::StPickFs(i) => {
                if i <= 1 && self.st_wr.is_none() {
                    self.pe_data_fs = i;
                }
            }
            Action::StRescan => {
                if self.st_wr.is_none() {
                    self.pe_disks = None;
                    self.pe_scanning = false;
                    self.pe_scan_last = None;
                    self.pe_disk = 0;
                }
            }
            Action::StElevate => {}
            Action::StStartWrite => {
                if self.qa_sim {
                    return true;
                }
                if self.st_step == 2
                    && self.st_ok
                    && self.st_wr.is_none()
                    && self.st_dl_verified != Some(false)
                {
                    self.slide(1);
                    self.st_err = 0;
                    // 下载页的“暂停”不能带进写入
                    self.st_paused = false;
                    self.pe_wr_err = None;
                    self.pe_ctl = Some(palingenesis_core::usb::Ctl::new());
                    self.st_wr = Some(Prog {
                        pct: 0.0,
                        done: false,
                    });
                }
            }
            Action::StCancelWrite => {
                self.slide(-1);
                self.st_wr = None;
                self.st_err = 0;
                self.pe_ctl = None;
                self.pe_wr_err = None;
            }
            Action::StCancelWriteRun => {
                if let Some(ctl) = &self.pe_ctl {
                    ctl.cancel();
                    palingenesis_core::log::info("usb", "用户请求取消写入");
                }
            }
            Action::StCancelRestoreRun => {
                if let Some(ctl) = &self.st_r_ctl {
                    ctl.cancel();
                    palingenesis_core::log::info("usb", "用户请求取消还原空间");
                }
            }
            Action::StRetryWrite => {
                if self.qa_sim {
                    return true;
                }
                self.slide(1);
                self.st_err = 0;
                self.st_paused = false;
                self.pe_wr_err = None;
                self.pe_ctl = Some(palingenesis_core::usb::Ctl::new());
                self.st_wr = Some(Prog {
                    pct: 0.0,
                    done: false,
                });
            }
            Action::StToReboot => {
                if self.st_wr.as_ref().map(|p| p.done).unwrap_or(false) {
                    self.slide(1);
                    self.st_step = 3;
                }
            }
            Action::StReset => {
                // 回到第 1 步，但保留已下载镜像：写完的盘/选错盘不该逼用户重下 730 MB
                self.slide(-1);
                self.st_step = 1;
                self.st_wr = None;
                self.st_err = 0;
                self.st_ok = false;
                self.st_paused = false;
                self.st_ver_open = false;
                self.st_ver_pending = None;
                self.st_exited = false;
            }
            Action::StExit => {
                // 退出制作流程回首页：已下载的镜像留着，下次打开可直接继续
                self.slide(-1);
                self.st_step = 1;
                self.st_wr = None;
                self.st_err = 0;
                self.st_ok = false;
                self.st_paused = false;
                self.st_ver_open = false;
                self.st_ver_pending = None;
                self.st_exited = true;
            }
            Action::StRedownload => {
                // 明确要求重来：停旧任务 + 删磁盘上的镜像 / .aria2 + 清验证状态 + 真新起下载。
                match self.redownload_pe() {
                    Ok(()) => {
                        self.slide(-1);
                    }
                    Err(e) => {
                        // 删除/停旧任务失败要明确报错（ST_ERR_DL 页显示原因），不能假报已重下。
                        palingenesis_core::log::error("dl", &format!("重新下载失败：{e}"));
                        self.st_err = ST_ERR_DL;
                        self.st_dl_err = Some(format!("重新下载失败：{e}"));
                        self.st_paused = true;
                    }
                }
            }
            Action::StRestoreOpen => {
                // 还原空间：从首页进确认屏。每次进来都重新勾选，避免沿用上一次的同意状态。
                self.st_r_open = true;
                self.st_r_ok = false;
                self.st_r = None;
                self.st_r_err = None;
                self.st_r_letter = None;
                self.st_r_target = None;
                // 还原默认 exFAT（不分平台、无 4 GB 单文件限制），用户还能改成 NTFS
                self.st_r_fs = 1;
                self.slide(1);
            }
            Action::StRestoreToggleOk => {
                if self.st_r.is_none() && self.st_r_ctl.is_none() {
                    self.st_r_ok = !self.st_r_ok;
                }
            }
            Action::StRestorePickFs(i) => {
                if i <= 1 && self.st_r.is_none() && self.st_r_ctl.is_none() {
                    self.st_r_fs = i;
                }
            }
            Action::StRestoreStart => {
                if self.qa_sim {
                    return true;
                }
                // 只有勾选 + 有目标盘 + 没在跑时才真正动手（画面上按钮同条件禁用）
                let has_disk = self
                    .pe_disks
                    .as_ref()
                    .map(|l| l.get(self.pe_disk).is_some())
                    .unwrap_or(false);
                if self.st_r_ok && has_disk && self.st_r.is_none() && self.st_r_ctl.is_none() {
                    // 还原成功后会清空磁盘列表，先把盘名记下来给结果页用
                    self.st_r_target = self
                        .pe_disks
                        .as_ref()
                        .and_then(|l| l.get(self.pe_disk))
                        .map(|d| d.label());
                    self.st_r_err = None;
                    self.st_r_letter = None;
                    self.st_r_ctl = Some(palingenesis_core::usb::Ctl::new());
                    self.st_r = Some(Prog {
                        pct: 0.0,
                        done: false,
                    });
                }
            }
            Action::StRestoreClose => {
                // 返回首页 / 完成后收尾：清掉还原相关的全部状态
                self.slide(-1);
                self.st_r_open = false;
                self.st_r = None;
                self.st_r_ctl = None;
                self.st_r_err = None;
                self.st_r_ok = false;
                self.st_r_letter = None;
                self.st_r_target = None;
            }
            Action::CancelScan => {
                if let Some(c) = self.img_scan_cancel.as_ref() {
                    c.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            Action::RescanImages => {
                self.cancel_scan();
                self.broken_view = None;
                self.img_want_path = None;
                self.img_list.scroll = 0;
                self.scroll = 0;
            }
            Action::HwRescan => {
                if self.hw.is_some() && !self.hw_pending && self.hw_anim_t0.is_none() {
                    self.hw_auto_cancel();
                    self.hw = None;
                    self.hw_pending = false;
                    self.hw_gen = self.hw_gen.wrapping_add(1);
                    self.hw_hover = None;
                    self.hw_hits.clear();
                    self.reset_hw_sys_state();
                }
            }
            Action::HwSysOpen => {
                let n = self.hw.as_ref().map(|s| s.installed.len()).unwrap_or(0);
                if self.page == PAGE_HARDWARE && n >= 2 {
                    self.hw_sys_sel = self.hw_sys_sel.min(n - 1);
                    self.hw_sys_draft = self.hw_sys_sel;
                    self.hw_sys_scroll = 0;
                    self.hw_sys_max = 0;
                    self.hw_sys_reveal = true;
                    self.hw_sys_open = true;
                    self.hw_auto_cancel();
                    self.hw_hover = None;
                    self.hw_hits.clear();
                    return true;
                }
                return false;
            }
            Action::HwSysDraft(i) => {
                let n = self.hw.as_ref().map(|s| s.installed.len()).unwrap_or(0);
                if self.hw_sys_open && i < n {
                    self.hw_sys_draft = i;
                    self.hw_sys_reveal = true;
                    return true;
                }
                return false;
            }
            Action::HwSysCancel => {
                self.clear_hw_sys_modal();
            }
            Action::HwSysConfirm => {
                let n = self.hw.as_ref().map(|s| s.installed.len()).unwrap_or(0);
                if self.hw_sys_open && n >= 2 {
                    self.hw_sys_sel = self.hw_sys_draft.min(n - 1);
                    self.clear_hw_sys_modal();
                    self.hw_hover = None;
                    return true;
                }
                return false;
            }
            Action::GoPage(p) => {
                self.navigate_page(p);
            }
            Action::GoDownload => {
                // 定位到 Windows 11 · 推荐版本，直接去挑
                self.dl_sys = 0;
                self.dl_pick = mock::DL_SYSTEMS
                    .first()
                    .and_then(|s| s.versions.iter().position(|v| v.rec))
                    .unwrap_or(0);
                self.queue_open = false;
                self.enter_page(PAGE_DOWNLOAD);
            }
            Action::DlQueue(i) => {
                // Edge 规则：点下载就开始（可多个同时下），不排队
                let sys = self.dl_sys;
                let has_url = mock::DL_SYSTEMS
                    .get(sys)
                    .and_then(|s| s.versions.get(i))
                    .map(|v| !v.url.is_empty())
                    .unwrap_or(false);
                if !has_url {
                    return true;
                }
                if let Some(k) = self.dl_queued(sys, i) {
                    if self.dl_queue[k].done {
                        // 已完成的记录：重新下载 → 清掉旧记录，重建一条
                        self.dl_queue.remove(k);
                        self.clamp_queue_scroll();
                    } else if self.dl_queue[k].failed {
                        self.start_task_at(k);
                        self.save_dl();
                        return true;
                    } else {
                        // 已经在列表里（下载中 / 已暂停）：不重复入队，避免两个 aria2 抢同一文件
                        return true;
                    }
                }
                self.dl_queue.push(DlTask {
                    sys,
                    pick: i,
                    dir: self.job_dir(sys),
                    paused: false,
                    done: false,
                    failed: false,
                    missing: false,
                    pct: 0.0,
                    bytes: 0,
                    err: None,
                    verified: None,
                    checking: false,
                    live: None,
                    cancel: None,
                    pid: None,
                    req: None,
                    worker: None,
                });
                let k = self.dl_queue.len() - 1;
                self.dl_pick = i;
                self.queue_scroll = 0;
                self.start_task_at(k);
                self.save_dl();
            }
            // 打开文件 / 在文件夹中显示：由平台层执行（这里不改状态）
            Action::DlOpenFile(_, _) | Action::DlOpenDir(_, _) => {}
            Action::DlQueueToggle => {
                if !self.queue_open {
                    self.queue_scroll = 0;
                    self.refresh_done_files();
                }
                self.queue_open = !self.queue_open;
            }
            Action::DlQueuePause(i) => {
                if i < self.dl_queue.len() {
                    if self.dl_queue[i].paused || self.dl_queue[i].failed {
                        self.start_task_at(i);
                    } else if !self.dl_queue[i].done {
                        self.pause_task(i);
                    }
                    self.save_dl();
                }
            }
            Action::DlQueueRemove(i) => {
                if i < self.dl_queue.len() {
                    if self.dl_queue[i].done {
                        // Edge「从列表移除」：只删记录，不动磁盘（镜像要留着）
                        self.dl_queue.remove(i);
                        self.after_list_change();
                    } else {
                        // Edge 的 ✕：停止下载 + 删半成品（含失败项）+ 从列表移除
                        self.cancel_task(i);
                    }
                    self.save_dl();
                }
            }
            Action::DlQueueResume(i) => {
                // 「继续 / 重试」：直接启动这一条
                self.start_task_at(i);
                self.save_dl();
            }
            Action::DlQueueClear => {
                // Edge「全部清除」：清掉所有已结束记录（完成 / 失败），进行中 / 暂停保留。
                // 失败项的半成品随记录一起删（Edge 语义）；已完成项的镜像保留。
                let failed: Vec<(usize, usize, String)> = self
                    .dl_queue
                    .iter()
                    .filter(|t| t.failed && !t.done)
                    .map(|t| (t.sys, t.pick, self.task_dir(t.sys, t.pick)))
                    .collect();
                for (sys, pick, dir) in failed {
                    self.delete_partial_in(&dir, pick, sys);
                }
                self.dl_queue.retain(|t| !t.done && !t.failed);
                self.after_list_change();
                self.queue_scroll = 0;
                self.save_dl();
            }
            Action::DlInstallAt(sys, pick) => {
                if !self.done_ok(sys, pick) {
                    self.save_dl();
                    return true;
                }
                let Some(v) = mock::DL_SYSTEMS.get(sys).and_then(|s| s.versions.get(pick)) else {
                    return true;
                };
                let file = v.file.to_string();
                let dir = self.task_dir(sys, pick);
                let want = std::path::Path::new(&dir)
                    .join(&file)
                    .to_string_lossy()
                    .to_string();
                // 不再硬编码 img_sel 下标 / 直接跳第 2 步：记下明确路径，回第 1 步
                // 走统一的重扫流程，扫描完成后再按路径选中（见 finish_image_scan_selection）。
                self.downloaded = true;
                self.img_want_path = Some(want);
                self.img_rescan_on_install = true;
                self.goto_install_step1();
                palingenesis_core::log::info(
                    "scan",
                    &format!("下载完成 → 安装第 1 步：等待重扫并选中 {file}"),
                );
            }
            Action::DlPeWrite(sys, pick) => {
                if !self.done_ok(sys, pick) {
                    self.save_dl();
                    return true;
                }
                if mock::DL_SYSTEMS
                    .get(sys)
                    .and_then(|s| s.versions.get(pick))
                    .is_some()
                    && self.st_dl.is_none()
                {
                    // P3：这里完成状态转换，不让绘制函数去做。旧的 pe_pending 在 start() 绘制时
                    // 被 take() 并改 st_dl/st_step，重绘次数会决定业务状态，已移除。
                    self.st_dl = Some(Prog {
                        pct: 100.0,
                        done: true,
                    });
                    self.st_step = 1;
                }
                // 刚下的文件可能不在旧扫描结果里 → 强制重扫
                self.pe_images = None;
                self.pe_images_pending = false;
                self.img_list.scroll = 0;
                self.page = PAGE_PEWRITE;
                self.scroll = 0;
            }
            Action::DlConnStep(d) => {
                let v = self.dl_conn as i32 + d;
                let nv = v.clamp(1, 16) as u32;
                if nv != self.dl_conn {
                    self.dl_conn = nv;
                    // 连接数改完立即落盘，不必等下一次下载动作
                    self.save_dl();
                    palingenesis_core::log::info("settings", &format!("下载连接数 → {nv}"));
                }
            }
            Action::UpdateDialogClose => {
                self.update_dialog = None;
                self.update_confirm = None;
                self.focus = None;
                self.kbd = false;
                self.hover = None;
            }
            Action::UpdateDialogInstall => {
                let ready = self.update_dialog.as_ref().is_some_and(|n| {
                    matches!(
                        n.outcome,
                        Ok(crate::platform::update::CheckOutcome::DownloadReady { .. })
                    )
                });
                if ready && self.update_confirm.is_none() {
                    self.update_confirm = Some(if self.active_tasks().any() {
                        crate::platform::update::UpdateConfirm::Busy
                    } else {
                        crate::platform::update::UpdateConfirm::Install
                    });
                    self.hover = None;
                    self.focus = None;
                    self.kbd = false;
                }
            }
            Action::UpdateDialogConfirmCancel => {
                self.update_confirm = None;
                self.hover = None;
                self.focus = None;
                self.kbd = false;
            }
            Action::ResetSettings => {
                // 只重置「偏好」，不碰下载队列，也不删已下好的文件
                self.dl_save_dir = format!("{}\\ISO\\", self.exe_dir.trim_end_matches('\\'));
                self.dl_save_custom = false;
                self.scan_root = palingenesis_core::images::default_root();
                self.scan_root_custom = false;
                self.dl_conn = 8;
                self.reg_backup_dir.clear();
                self.dd_sel[DD_SET_LANG as usize] = 0;
                self.dd_sel[DD_SET_LOG as usize] = 0;
                self.dd_sel[DD_SET_UPDATE_SOURCE as usize] = 0;
                self.dd_sel[DD_SET_UPDATE as usize] = 1;
                self.dd_sel[DD_SET_THEME as usize] = 0;
                self.theme_window_dirty = true;
                palingenesis_core::log::set_verbosity(0);
                self.cancel_scan();
                self.save_dl();
                palingenesis_core::log::info("settings", "恢复默认设置");
            }
            Action::ConfirmMove => {
                if let Some(to) = self.move_pick {
                    self.move_pick = None;
                    self.img_move = Some(MoveProg { to, pct: 0.0 });
                }
            }
            Action::CancelMovePick => self.move_pick = None,
            Action::RetryMove => {
                self.img_move = None;
                // 取第一个合法候选（自动排除被格式化盘、可移动盘），不写死盘符。
                self.move_pick = target::move_candidates(&self.parts, self.part_sel)
                    .first()
                    .map(|(i, _)| *i);
            }
            Action::PtEnter => return self.pt_enter(),
            Action::PtBack => return self.pt_back(),
            Action::PtSelect(k) => return self.pt_select(k),
            Action::PtRefresh => return self.pt_refresh(true),
            Action::PtOpen(op, k) => return self.pt_open_modal(op, k),
            Action::PtUnletterOpen => return self.pt_open_unletter(),
            Action::PtCloseModal => return self.pt_close_modal(),
            Action::PtModalBack => return self.pt_modal_back(),
            Action::PtConfirm => return self.pt_confirm(),
            Action::PtRun => return self.pt_run(),
            Action::PtChoice(st) => return self.pt_choice(st),
            Action::PtDdOpen(dd) => return self.pt_dd(dd),
            Action::PtDdPick(dd, i) => return self.pt_dd_pick(dd, i),
            Action::PtFocus(f) => return self.pt_focus(f),
            Action::PtToggle(c) => return self.pt_toggle(c),
            Action::PtBannerClose => return self.pt_banner_close(),
            Action::PtBannerLog => return self.pt_banner_log(),
            Action::BlEnter => return self.bl_enter(),
            Action::BlBack => return self.bl_back(),
            Action::BlSelectDisk(d) => return self.bl_select_disk(d),
            Action::BlRefresh => return self.bl_refresh(),
            Action::BlDirectUnlock(d) => return self.bl_direct_unlock(d),
            Action::BlRetryUnlock(d) => return self.bl_direct_unlock(d),
            Action::BlDismissError => return self.bl_dismiss_error(),
            Action::BlOpenCred(d) => return self.bl_open_cred(d),
            Action::BlCloseModal => return self.bl_close_modal(),
            Action::BlCredTab(t) => return self.bl_cred_tab(t),
            Action::BlTogglePwdShow => return self.bl_toggle_pwd(),
            Action::BlSubmitCred => return self.bl_submit_cred(),
            Action::BlRetryDetect(d) => return self.bl_retry_detect(d),
            Action::BlPickBek => return false,
            _ if a.is_platform() => {
                return false; // 平台层：MessageBox / ShellExecute / 文件夹选择器
            }
            _ => {}
        }
        true
    }
}

// WinPE 启动盘里的“全新安装”已经在 PE 运行环境内：向导不再有“获取 PE”步骤。
#[cfg(test)]
mod pe_fresh_navigation_tests {
    use super::*;

    fn installable_part() -> Part {
        Part {
            vol: "Z:".into(),
            letter: Some('Z'),
            disk_name: String::new(),
            disk_index: 0,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: "300 GB".into(),
            size_bytes: 300_000_000_000,
            free: "200 GB".into(),
            free_gb: 200,
            free_bytes: Some(200_000_000_000),
            label: String::new(),
            fs: Some("NTFS".into()),
            gpt: true,
            disk_has_esp: true,
            encrypted: false,
            locked: false,
            status: String::new(),
            current: false,
            old_system: false,
            removable: false,
        }
    }

    #[test]
    fn pe_fresh_next_from_target_goes_straight_to_confirm_without_peget() {
        let mut s = AppState::new(Ctx::PeFresh);
        s.page = PAGE_INSTALL;
        s.step = STEP_TARGET;
        s.parts = vec![installable_part()];
        s.part_sel = 0;
        s.hw = Some(std::sync::Arc::new(
            palingenesis_core::hw::Snapshot::default(),
        ));
        assert!(s.part_lock(&s.parts[0]).is_none(), "测试目标应当可继续");
        s.do_action(Action::Next);
        assert_eq!(
            s.step, STEP_CONFIRM,
            "WinPE 下目标分区的下一步直接到确认，不经过 PE 获取"
        );
        assert!(
            matches!(s.peget.phase, PeGetPhase::Idle),
            "不应启动 PE 获取流程"
        );
        assert_eq!(install_step_no(Ctx::PeFresh, STEP_CONFIRM), 3);
        assert_eq!(install_step_no(Ctx::PeFresh, STEP_DEPLOY), 4);
        assert_eq!(
            install_step_no(Ctx::Desktop, STEP_CONFIRM),
            4,
            "桌面五步流程编号不变"
        );
    }

    #[test]
    fn pe_fresh_back_and_goto_never_reenter_pe_get() {
        let mut s = AppState::new(Ctx::PeFresh);
        s.step = STEP_CONFIRM;
        s.do_action(Action::Back);
        assert_eq!(
            s.step, STEP_TARGET,
            "WinPE 确认页返回目标分区，不回 PE 获取"
        );
        s.step = STEP_TARGET;
        s.do_action(Action::GotoStep(STEP_PE_GET));
        assert_eq!(s.step, STEP_CONFIRM, "旧调用点传入第 3 步也应直接到确认");
        assert!(matches!(s.peget.phase, PeGetPhase::Idle));
    }
}

#[cfg(test)]
mod update_confirm_tests {
    use super::*;
    use crate::platform::update::{
        CheckOutcome, ReleaseInfo, UpdateChannel, UpdateConfirm, UpdateNotice, UpdateSource,
    };

    fn ready_notice() -> UpdateNotice {
        UpdateNotice {
            source: UpdateSource::GitHub,
            channel: UpdateChannel::Preview,
            outcome: Ok(CheckOutcome::DownloadReady {
                release: ReleaseInfo {
                    tag: "v9.9.9".into(),
                    ..Default::default()
                },
                zip_path: r"C:\missing\Palingenesis-test.zip".into(),
            }),
        }
    }

    fn app_with_ready_update() -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        s.update_dialog = Some(ready_notice());
        s
    }

    #[test]
    fn ready_update_opens_in_app_confirm_not_platform_messagebox() {
        assert!(
            !Action::UpdateDialogInstall.is_platform(),
            "打开确认框必须是状态动作，不能走系统 MessageBox 的平台分支"
        );
        assert!(
            Action::UpdateDialogConfirmInstall.is_platform(),
            "确认后由平台层执行更新助手"
        );
        let mut s = app_with_ready_update();
        s.do_action(Action::UpdateDialogInstall);
        assert_eq!(s.update_confirm, Some(UpdateConfirm::Install));
        assert!(s.update_dialog.is_some(), "确认框下仍保留已下载结果");
    }

    #[test]
    fn active_task_shows_self_drawn_busy_prompt() {
        let mut s = app_with_ready_update();
        s.peget_busy
            .store(true, std::sync::atomic::Ordering::SeqCst);
        s.do_action(Action::UpdateDialogInstall);
        assert_eq!(s.update_confirm, Some(UpdateConfirm::Busy));
        assert!(s.update_dialog.is_some());
    }

    #[test]
    fn confirm_cancel_returns_to_ready_dialog_and_close_clears_all() {
        let mut s = app_with_ready_update();
        s.do_action(Action::UpdateDialogInstall);
        s.do_action(Action::UpdateDialogConfirmCancel);
        assert!(s.update_confirm.is_none());
        assert!(s.update_dialog.is_some());
        s.do_action(Action::UpdateDialogClose);
        assert!(s.update_dialog.is_none());
        assert!(s.update_confirm.is_none());
    }

    #[test]
    fn only_download_ready_opens_confirm() {
        let mut s = app_with_ready_update();
        s.update_dialog = Some(UpdateNotice {
            source: UpdateSource::GitHub,
            channel: UpdateChannel::Preview,
            outcome: Ok(CheckOutcome::Newer(ReleaseInfo::default())),
        });
        s.do_action(Action::UpdateDialogInstall);
        assert!(s.update_confirm.is_none());
    }
}

#[cfg(test)]
mod adv_confirm_tests {
    use super::*;

    fn open_advanced() -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_INSTALL;
        s.adv_open = true;
        s.adv_initial = Some(s.capture_adv());
        s
    }

    #[test]
    fn close_without_changes_saves_directly_without_modal() {
        let mut s = open_advanced();
        s.do_action(Action::AdvClose);
        assert!(!s.adv_open, "没有改动时应直接关闭高级选项页");
        assert!(!s.adv_confirm, "没有改动时不应弹出确认框");
        assert!(s.adv_initial.is_none());
    }

    #[test]
    fn close_with_changes_opens_confirm_and_back_keeps_editing() {
        let mut s = open_advanced();
        s.adv_unattended = true;
        s.adv_a1 = "DESKTOP-8K2M1A".into();
        s.adv_c15 = true;
        s.adv_e5 = true;
        s.adv_e9 = true;
        s.do_action(Action::AdvClose);
        assert!(s.adv_open, "有改动时先不离开编辑页");
        assert!(s.adv_confirm, "有改动时应打开保存确认弹窗");
        assert_eq!(s.adv_confirm_scroll, 0);
        assert_eq!(s.adv_confirm_max, 0);
        assert!(s.adv_initial.is_some(), "确认前仍保留进入时的快照");

        s.adv_confirm_scroll = 48;
        s.do_action(Action::AdvConfirmBack);
        assert!(!s.adv_confirm, "返回修改只关闭弹窗");
        assert!(s.adv_open, "返回修改后仍停留在高级选项页");
        assert!(s.adv_unattended && s.adv_c15 && s.adv_e5 && s.adv_e9);
        assert_eq!(s.adv_a1, "DESKTOP-8K2M1A");
        assert_eq!(s.adv_confirm_scroll, 0);
        assert!(s.adv_initial.is_some());
    }

    #[test]
    fn confirm_save_applies_changes_and_leaves_advanced_page() {
        let mut s = open_advanced();
        s.adv_unattended = true;
        s.adv_c15 = true;
        s.adv_e5 = true;
        s.do_action(Action::AdvClose);
        assert!(s.adv_confirm);
        s.do_action(Action::AdvConfirmSave);
        assert!(!s.adv_confirm);
        assert!(!s.adv_open, "确认保存后关闭高级选项页");
        assert!(s.adv_initial.is_none());
        assert!(s.adv_unattended && s.adv_c15 && s.adv_e5, "确认后改动保留");
    }

    #[test]
    fn changed_items_are_complete_not_limited_to_sidebar_preview() {
        let mut s = AppState::new(Ctx::Desktop);
        s.adv_unattended = true;
        s.adv_a1 = "DESKTOP-8K2M1A".into();
        s.adv_reg_files = vec![r"C:\a.reg".into(), r"C:\b.reg".into()];
        s.adv_c15 = true;
        s.adv_e5 = true;
        s.adv_e9 = true;
        let items = s.adv_changed_items(None);
        assert_eq!(items.len(), 7, "全部改动项都应返回，不截断为 3 项");
        let labels: Vec<&str> = items.iter().map(|(k, _)| k.as_str()).collect();
        assert!(labels.contains(&"计算机名"));
        assert!(labels.contains(&"关闭 BitLocker 自动加密"));
        assert!(items.iter().any(|(k, v)| k == "注册表文件" && v == "2 个"));
    }

    #[test]
    fn invalid_advanced_input_never_opens_confirm_or_closes() {
        let mut s = open_advanced();
        s.adv_unattended = true;
        s.adv_a1 = "12345".into(); // 全数字非法
        s.adv_e5 = true;
        assert!(s.adv_validation_error().is_some());
        s.do_action(Action::AdvClose);
        assert!(s.adv_open);
        assert!(!s.adv_confirm);
    }

    #[test]
    fn cancel_and_page_leave_clear_confirm_state() {
        let mut s = open_advanced();
        s.adv_e5 = true;
        s.do_action(Action::AdvClose);
        assert!(s.adv_confirm);
        s.do_action(Action::AdvCancel);
        assert!(!s.adv_open);
        assert!(!s.adv_confirm);
        assert!(!s.adv_e5, "取消应恢复进入高级选项前的快照");

        let mut s = open_advanced();
        s.adv_e5 = true;
        s.do_action(Action::AdvClose);
        assert!(s.adv_confirm);
        s.adv_confirm_scroll = 120;
        s.enter_page(PAGE_HARDWARE);
        assert!(!s.adv_open);
        assert!(!s.adv_confirm);
        assert_eq!(s.adv_confirm_scroll, 0);
    }

    fn fake_part(
        disk_index: u32,
        letter: char,
        current: bool,
        fs: &str,
    ) -> palingenesis_core::target::Part {
        palingenesis_core::target::Part {
            vol: format!("{letter}:"),
            letter: Some(letter),
            disk_name: format!("磁盘 {disk_index}"),
            disk_index,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: "500 GB".into(),
            size_bytes: 500,
            free: "400 GB".into(),
            free_gb: 400,
            free_bytes: Some(400),
            label: "Data".into(),
            fs: Some(fs.into()),
            gpt: true,
            disk_has_esp: true,
            encrypted: false,
            locked: false,
            status: String::new(),
            current,
            old_system: false,
            removable: false,
        }
    }

    #[test]
    fn pe_rescue_only_enabled_in_desktop_mode() {
        let mut d = AppState::new(Ctx::Desktop);
        d.do_action(Action::AdvToggle(ADV_T_PE_RESCUE));
        assert!(d.adv_pe_rescue);
        assert!(d.build_install_options().pe_rescue);

        let mut pe = AppState::new(Ctx::PeFresh);
        pe.do_action(Action::AdvToggle(ADV_T_PE_RESCUE));
        assert!(!pe.adv_pe_rescue, "WinPE 模式不应能开启 PE 修复箱");
        assert!(!pe.build_install_options().pe_rescue);
    }

    #[test]
    fn new_advanced_options_map_to_install_options_and_ui_state() {
        let mut s = AppState::new(Ctx::Desktop);
        let d = s.build_install_options();
        assert!(!d.pe_rescue && !d.single_c_plan2 && !d.full_disk_wipe);
        assert!(d.d_partition.is_empty());

        s.do_action(Action::AdvToggle(ADV_T_PE_RESCUE));
        assert!(s.adv_pe_rescue);
        let d = s.build_install_options();
        assert!(d.pe_rescue);
        assert!(!d.single_c_plan2);
        assert!(d.d_partition.is_empty());
        let items = s.adv_changed_items(None);
        assert!(items.iter().any(|(k, _)| k == "注入 PE 修复箱"));
        assert!(
            !items.iter().any(|(k, _)| k == "单 C 盘方案②"),
            "方案②是软件自动判断，不属于用户改动项"
        );

        // 让高级选项快照/重置/恢复也包含新字段。
        s.adv_initial = Some(s.capture_adv());
        s.adv_pe_rescue = false;
        s.do_action(Action::AdvCancel);
        assert!(s.adv_pe_rescue, "取消应恢复进入前的字段");
        s.adv_reset_options();
        assert!(!s.adv_pe_rescue && !s.adv_full_wipe);
    }

    #[test]
    fn single_c_plan2_is_detected_automatically_from_disk_layout() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let mut s = AppState::new(Ctx::Desktop);
        let mut c = fake_part(0, 'C', true, "NTFS");
        c.free_bytes = Some(400 * GIB);
        let mut d = fake_part(0, 'D', false, "NTFS");
        d.number = 2;
        d.offset = 800 * GIB;
        d.free_bytes = Some(400 * GIB);

        // 未选目标/无分区信息：不启用，也不误报。
        assert_eq!(s.single_c_plan2_status(), None);
        assert!(!s.single_c_plan2_auto());
        assert!(!s.build_install_options().single_c_plan2);

        // 只有 C 盘（桌面重装当前系统盘）：自动判定启用。
        s.parts = vec![c.clone()];
        s.part_sel = 0;
        assert_eq!(s.single_c_plan2_status(), Some(true));
        assert!(s.single_c_plan2_auto());
        let opt = s.build_install_options();
        assert!(opt.single_c_plan2);
        assert_eq!(opt.d_partition, "D:");
        assert!(
            !s.adv_changed_items(None)
                .iter()
                .any(|(k, _)| k.contains("单 C")),
            "自动判断不应进入用户改动清单"
        );

        // 同盘已有足够的 NTFS 存储分区：自动判定无需启用。
        s.parts.push(d.clone());
        assert_eq!(s.single_c_plan2_status(), Some(false));
        assert!(!s.single_c_plan2_auto());
        let opt = s.build_install_options();
        assert!(!opt.single_c_plan2);
        assert!(opt.d_partition.is_empty());

        // 存储分区空间不足 4 GB：按同一存储分区规则视为不可用，自动启用方案②。
        s.parts[1].free_bytes = Some(GIB);
        assert_eq!(s.single_c_plan2_status(), Some(true));
        assert!(s.build_install_options().single_c_plan2);

        // 非当前系统盘目标 / PE 环境不走桌面方案②。
        let mut other = AppState::new(Ctx::Desktop);
        other.parts = vec![fake_part(0, 'D', false, "NTFS")];
        other.part_sel = 0;
        assert_eq!(other.single_c_plan2_status(), None);
        assert!(!other.single_c_plan2_auto());
        let mut pe = AppState::new(Ctx::PeFresh);
        pe.parts = vec![c];
        pe.part_sel = 0;
        assert_eq!(pe.single_c_plan2_status(), None);
        assert!(!pe.build_install_options().single_c_plan2);
    }

    #[test]
    fn full_wipe_requires_explicit_confirm_and_lists_safe_disks() {
        use palingenesis_core::hw::{DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};
        let mut s = AppState::new(Ctx::Desktop);
        s.parts = vec![fake_part(0, 'C', true, "NTFS")];
        s.part_sel = 0;
        s.hw = Some(std::sync::Arc::new(Snapshot {
            disks: vec![
                DiskInfo {
                    index: 0,
                    model: Some("System".into()),
                    size: 500,
                    style: PartStyle::Gpt,
                    parts: vec![PartInfo {
                        number: 1,
                        offset: 0,
                        size: 500,
                        kind: PartKind::Data,
                        letter: Some('C'),
                        current: true,
                        fs: Some("NTFS".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                DiskInfo {
                    index: 1,
                    model: Some("DataDisk".into()),
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![PartInfo {
                        number: 1,
                        offset: 0,
                        size: 1000,
                        kind: PartKind::Data,
                        letter: Some('E'),
                        fs: Some("NTFS".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }));
        assert!(s.full_wipe_available());
        let cands = s.full_wipe_candidates();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].0, 1);
        assert!(cands[0].1.contains("DataDisk"));
        assert!(cands[0].1.contains("E:"));
        assert!(!cands[0].1.contains("sig="));
        assert!(cands[0].2.contains("model=DataDisk"));
        s.do_action(Action::AdvToggle(ADV_T_FULL_WIPE));
        assert!(s.adv_full_wipe && !s.adv_full_wipe_ok);
        assert!(s.adv_confirmation_blocked());
        // 未确认时不会写入 full_disk_wipe / escort 任务
        let opt = s.build_install_options();
        assert!(!opt.full_disk_wipe);
        assert!(opt.escort_disk_ids.is_empty());
        // 保存被确认门槛拦截
        s.adv_open = true;
        s.adv_initial = Some(s.capture_adv());
        s.do_action(Action::AdvClose);
        assert!(s.adv_open && !s.adv_confirm);
        s.do_action(Action::AdvToggle(ADV_T_FULL_WIPE_OK));
        assert!(!s.adv_confirmation_blocked());
        let opt = s.build_install_options();
        assert!(opt.full_disk_wipe);
        assert_eq!(opt.escort_disk_ids.len(), 1);
        assert!(opt.escort_source_dir.ends_with("palingenesis") || !opt.escort_source_dir.is_empty());
        assert!(!opt.escort_source_dir.ends_with('\\'));
        assert!(!opt.protected_disk_ids.contains(&opt.escort_disk_ids[0]));
        // 关闭全盘清理会清空确认态
        s.do_action(Action::AdvToggle(ADV_T_FULL_WIPE));
        assert!(!s.adv_full_wipe && !s.adv_full_wipe_ok);
    }

    #[test]
    fn full_wipe_includes_extra_data_partition_on_target_disk() {
        use palingenesis_core::hw::{DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};
        let mut s = AppState::new(Ctx::Desktop);
        s.parts = vec![fake_part(0, 'C', true, "NTFS")];
        s.part_sel = 0;
        s.hw = Some(std::sync::Arc::new(Snapshot {
            disks: vec![DiskInfo {
                index: 0,
                model: Some("System".into()),
                size: 2000,
                style: PartStyle::Gpt,
                parts: vec![
                    PartInfo {
                        number: 1,
                        offset: 0,
                        size: 800,
                        kind: PartKind::System,
                        letter: Some('C'),
                        current: true,
                        fs: Some("NTFS".into()),
                        ..Default::default()
                    },
                    PartInfo {
                        number: 2,
                        offset: 900,
                        size: 1000,
                        kind: PartKind::Data,
                        letter: Some('D'),
                        label: Some("Data".into()),
                        fs: Some("NTFS".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }));
        assert!(s.full_wipe_available());
        let cands = s.full_wipe_candidates();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].0, 0);
        assert_eq!(cands[0].2, "part:0:2:900");
        assert!(cands[0].1.contains("D:"));
        s.do_action(Action::AdvToggle(ADV_T_FULL_WIPE));
        s.do_action(Action::AdvToggle(ADV_T_FULL_WIPE_OK));
        let opt = s.build_install_options();
        assert!(opt.full_disk_wipe);
        // 同盘分区不能进入整盘 clean 列表，只能由运行期原地快速格式化。
        assert!(opt.escort_disk_ids.is_empty());
        assert!(!opt.escort_source_dir.is_empty());
    }

    #[test]
    fn full_wipe_candidates_skip_foreign_os_disk() {
        use palingenesis_core::hw::{DiskInfo, PartInfo, PartKind, PartStyle, Snapshot};
        let mut s = AppState::new(Ctx::Desktop);
        s.parts = vec![fake_part(0, 'C', true, "NTFS")];
        s.part_sel = 0;
        s.hw = Some(std::sync::Arc::new(Snapshot {
            disks: vec![
                DiskInfo {
                    index: 0,
                    model: Some("System".into()),
                    size: 500,
                    style: PartStyle::Gpt,
                    parts: vec![PartInfo {
                        number: 1,
                        offset: 0,
                        size: 500,
                        kind: PartKind::System,
                        letter: Some('C'),
                        current: true,
                        fs: Some("NTFS".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                // 独立磁盘上的 Linux 分区：整盘清空必须保护，不能进候选。
                DiskInfo {
                    index: 1,
                    model: Some("LinuxDisk".into()),
                    size: 1000,
                    style: PartStyle::Gpt,
                    parts: vec![PartInfo {
                        number: 1,
                        offset: 0,
                        size: 1000,
                        kind: PartKind::Other,
                        foreign: true,
                        label: Some("Linux".into()),
                        fs: Some("ext4".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }));
        assert!(!s.full_wipe_available());
        assert!(s.full_wipe_candidates().is_empty());
    }
}
