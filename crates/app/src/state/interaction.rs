//! AppState 的 UI 命中/滚动/activate/tick/路由/交互方法（由 state.rs 的 impl 拆出，P3 结构整理）。
//! 只做状态与命中数据；平台窗口/对话框效果仍由 main.rs 执行。

use super::*;

impl AppState {
    pub fn push(&mut self, kind: ElemKind, rc: RECT, enabled: bool, in_content: bool) -> usize {
        self.elems.push(Elem {
            kind,
            rc,
            enabled,
            in_content,
        });
        self.elems.len() - 1
    }

    /// 命中测试：后画的优先（弹出菜单盖在内容上）。
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let in_view = x >= self.viewport.left
            && x < self.viewport.right
            && y >= self.viewport.top
            && y < self.viewport.bottom;
        for (i, e) in self.elems.iter().enumerate().rev() {
            if !e.enabled {
                continue;
            }
            let (lx, ly) = if e.in_content {
                if !in_view {
                    continue;
                }
                (x - self.origin_x, y - self.origin_y)
            } else {
                (x, y)
            };
            if lx >= e.rc.left && lx < e.rc.right && ly >= e.rc.top && ly < e.rc.bottom {
                return Some(i);
            }
        }
        None
    }

    /// 硬件页分区条 / 明细行的悬停命中（屏幕坐标），仅用于悬停高亮。
    /// 与可点击的 `hit()` 分开，这样悬停不会让鼠标变成手型，也不会干扰按钮命中。
    pub fn hw_part_at(&self, x: i32, y: i32) -> Option<u64> {
        if self.hw_sys_open
            || self.page != PAGE_HARDWARE
            || x < self.viewport.left
            || x >= self.viewport.right
            || y < self.viewport.top
            || y >= self.viewport.bottom
        {
            return None;
        }
        let (lx, ly) = (x - self.origin_x, y - self.origin_y);
        self.hw_hits
            .iter()
            .rev()
            .find(|h| lx >= h.rc.left && lx < h.rc.right && ly >= h.rc.top && ly < h.rc.bottom)
            .map(|h| h.part)
    }

    /// 命中可拖拽滚动条（屏幕坐标）。
    pub fn sbar_at(&self, x: i32, y: i32) -> Option<(SbarKind, SbarGeom)> {
        for k in [
            SbarKind::Page,
            SbarKind::Queue,
            SbarKind::ImgList,
            SbarKind::EdList,
            SbarKind::PeList,
            SbarKind::Log,
        ] {
            let g = match k {
                SbarKind::Page => self.sbar_page,
                SbarKind::Queue => self.sbar_queue,
                SbarKind::ImgList => self.sbar_img,
                SbarKind::EdList => self.sbar_ed,
                SbarKind::PeList => self.sbar_pe,
                SbarKind::Log => self.sbar_log,
            };
            if let Some(g) = g {
                if x >= g.track.left && x < g.track.right && y >= g.track.top && y < g.track.bottom
                {
                    return Some((k, g));
                }
            }
        }
        None
    }

    /// 按滑块目标位置设置对应滚动量（拖动 / 点轨道共用）。
    pub fn sbar_scroll_to(&mut self, k: SbarKind, thumb_top: i32) {
        let g = match k {
            SbarKind::Page => self.sbar_page,
            SbarKind::Queue => self.sbar_queue,
            SbarKind::ImgList => self.sbar_img,
            SbarKind::EdList => self.sbar_ed,
            SbarKind::PeList => self.sbar_pe,
            SbarKind::Log => self.sbar_log,
        };
        let Some(g) = g else { return };
        let th = (g.thumb.bottom - g.thumb.top).max(1);
        let span = (g.track.bottom - g.track.top - th).max(1);
        let off = (thumb_top - g.track.top).clamp(0, span);
        let v = ((off as f32 / span as f32) * g.max as f32).round() as i32;
        let v = v.clamp(0, g.max);
        match k {
            SbarKind::Page => self.scroll = v,
            SbarKind::Queue => self.queue_scroll = v as usize,
            SbarKind::ImgList => self.img_list.scroll = v,
            SbarKind::EdList => self.ed_list.scroll = v,
            SbarKind::PeList => self.pe_list.scroll = v,
            SbarKind::Log => self.log_view.scroll = v,
        }
    }

    /// 点轨道：滑块以光标为中心；返回拖动用的抓取偏移。
    pub fn sbar_begin(&mut self, k: SbarKind, g: SbarGeom, y: i32) -> i32 {
        let th = (g.thumb.bottom - g.thumb.top).max(1);
        if y >= g.thumb.top && y < g.thumb.bottom {
            return y - g.thumb.top;
        }
        let top = (y - th / 2).clamp(g.track.top, g.track.bottom - th);
        self.sbar_scroll_to(k, top);
        th / 2
    }

    /// 触发元素；返回 true 表示需要重排+重绘。
    pub fn activate(&mut self, id: usize) -> bool {
        let Some(e) = self.elems.get(id).copied() else {
            return false;
        };
        if !e.enabled {
            return false;
        }
        // 点击任何非下拉元素先收起弹层；队列自己的按钮除外。
        let keep_popup = matches!(
            e.kind,
            ElemKind::DdBtn(_)
                | ElemKind::DdItem(_, _)
                | ElemKind::MoveBtn
                | ElemKind::MoveItem(_)
                | ElemKind::Blank
        ) || matches!(
            e.kind,
            ElemKind::Act(
                Action::DlQueueToggle
                    | Action::DlQueueRemove(_)
                    | Action::DlQueueResume(_)
                    | Action::DlQueuePause(_)
                    | Action::DlQueueClear
                    | Action::DlQueue(_)
                    | Action::DlOpenFile(_, _)
                    | Action::DlOpenDir(_, _)
            )
        ) || matches!(
            e.kind,
            ElemKind::Act(
                Action::PtEnter
                    | Action::PtBack
                    | Action::PtSelect(_)
                    | Action::PtRefresh
                    | Action::PtOpen(_, _)
                    | Action::PtUnletterOpen
                    | Action::PtCloseModal
                    | Action::PtModalBack
                    | Action::PtConfirm
                    | Action::PtRun
                    | Action::PtChoice(_)
                    | Action::PtDdOpen(_)
                    | Action::PtDdPick(_, _)
                    | Action::PtFocus(_)
                    | Action::PtToggle(_)
                    | Action::PtBannerClose
                    | Action::PtBannerLog
            )
        );
        if !keep_popup {
            self.dd_open = None;
            self.move_menu = false;
            self.queue_open = false;
        }
        match e.kind {
            ElemKind::Nav(i) => {
                self.navigate_page(i);
                self.focus = None;
                // 切回硬件页时重读一次真实数据
                self.hw = None;
            }
            ElemKind::Act(a) => return self.do_action(a),
            ElemKind::StepBtn(d, _) => return self.do_action(Action::DlConnStep(d)),
            ElemKind::Blank => {}
            ElemKind::ImgRow(i) => {
                let bad = self
                    .images
                    .as_ref()
                    .and_then(|l| l.get(i))
                    .map(|s| !s.ok())
                    .unwrap_or(false);
                if bad {
                    self.broken_view = Some(i);
                } else {
                    self.broken_view = None;
                    self.img_sel = i;
                    self.img_sel_path = self
                        .images
                        .as_ref()
                        .and_then(|l| l.get(i))
                        .map(|s| s.path.clone())
                        .unwrap_or_default();
                    self.img_notice = None;
                    self.ed_list.scroll = 0;
                    self.img_moved_to = None;
                    self.confirmed = false;
                    // 改选本地镜像 → 不再享受"官方哈希对照"语义（零假校验）。
                    self.downloaded = false;
                    // 换镜像时沿用同一版本身份（如 Professional），没有才回退并提示。
                    self.restore_edition();
                    self.refresh_driver_snapshot();
                }
            }
            ElemKind::EdRow(i) => {
                let n = self.selected_source().map(|s| s.images.len()).unwrap_or(0);
                if i < n {
                    self.edition = i;
                    self.edition_key = self
                        .selected_source()
                        .and_then(|s| s.images.get(i))
                        .map(wim_edition_key);
                    self.img_notice = None;
                    self.refresh_driver_snapshot();
                }
            }
            ElemKind::PartRow(i) => {
                self.part_sel = i;
                self.confirmed = false;
            }
            ElemKind::DlSys(i) => {
                if mock::DL_SYSTEMS.get(i).is_some() {
                    self.dl_sys = i;
                    self.dl_pick = 0;
                }
            }
            ElemKind::DlVer(i) => {
                let n = mock::DL_SYSTEMS
                    .get(self.dl_sys)
                    .map(|s| s.versions.len())
                    .unwrap_or(0);
                if i < n {
                    self.dl_pick = i;
                }
            }
            ElemKind::PeRow(i) => {
                let n = self.pe_images.as_ref().map(|l| l.len()).unwrap_or(0);
                if i < n {
                    self.pe_img = i;
                }
            }
            ElemKind::ConfirmChk => self.confirmed = !self.confirmed,
            ElemKind::DdBtn(k) => {
                self.dd_open = if self.dd_open == Some(k) {
                    None
                } else {
                    Some(k)
                };
            }
            ElemKind::DdItem(k, i) => {
                self.dd_sel[k as usize] = i;
                self.dd_open = None;
                if k == DD_SET_LOG {
                    let lv = (i as u8).min(2);
                    palingenesis_core::log::set_verbosity(lv);
                    self.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("日志级别 → {}", dd_options(DD_SET_LOG)[i.min(2)]),
                    );
                } else if k == DD_SET_UPDATE_SOURCE {
                    self.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("更新通道 → {}", dd_options(DD_SET_UPDATE_SOURCE)[i.min(1)]),
                    );
                } else if k == DD_SET_UPDATE {
                    self.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("版本通道 → {}", dd_options(DD_SET_UPDATE)[i.min(1)]),
                    );
                } else if k == DD_SET_THEME {
                    self.theme_window_dirty = true;
                    self.save_dl();
                    palingenesis_core::log::info(
                        "settings",
                        &format!("主题模式 → {}", dd_options(DD_SET_THEME)[i.min(2)]),
                    );
                }
            }
            ElemKind::MoveBtn => self.move_menu = !self.move_menu,
            ElemKind::MoveItem(i) => {
                self.move_pick = Some(i);
                self.move_menu = false;
            }
        }
        true
    }

    /// 以指定系统 / 版本发起下载（暂停续传、重试都走这里，避免受当前选中行影响）。
    /// 某个系统的下载落盘目录：PE → `<exe>\PE\`（PE 写入页扫这里），其余 → 用户选的目录。
    pub fn job_dir(&self, sys: usize) -> String {
        if mock::DL_SYSTEMS.get(sys).map(|s| s.pe).unwrap_or(false) {
            palingenesis_core::images::pe_root()
        } else {
            self.dl_save_dir.clone()
        }
    }

    /// 启动列表里第 i 条（新建运行时 + 挂一个待派发请求，paint 里 spawn）。
    /// 暂停 / 失败后继续时保留已下载进度，避免闪成 0%。
    pub(super) fn start_task_at(&mut self, i: usize) {
        if i >= self.dl_queue.len() {
            return;
        }
        // 已经在跑就不重复起（防双开）
        if self.dl_queue[i].live.is_some() {
            return;
        }
        // 暂停后马上点继续：旧 worker 可能还在 kill aria2 / 写旧 live。
        // 必须等它真正退出再用同目录同文件启动，否则两个 aria2 会抢同一个 .aria2；
        // 旧 worker 的 WorkerGuard 也要能证明自己已经退出。
        if let Some(w) = self.dl_queue[i].worker.clone() {
            if w.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = wait_until(
                    || !w.load(std::sync::atomic::Ordering::SeqCst),
                    DL_WORKER_WAIT,
                );
            }
            if w.load(std::sync::atomic::Ordering::SeqCst) {
                palingenesis_core::log::warn("dl", "上一轮下载 worker 尚未退出，暂不能继续");
                return;
            }
        }
        let (sys, pick) = (self.dl_queue[i].sys, self.dl_queue[i].pick);
        let Some(v) = mock::DL_SYSTEMS.get(sys).and_then(|s| s.versions.get(pick)) else {
            return;
        };
        if v.url.is_empty() {
            return;
        }
        // 目录在开始时定死：之后改默认保存位置不影响已有任务
        let dir = {
            let d = &self.dl_queue[i].dir;
            if d.is_empty() {
                self.job_dir(sys)
            } else {
                d.clone()
            }
        };
        let req = DlReq {
            url: v.url.to_string(),
            dir: dir.clone(),
            name: v.file.to_string(),
            sha256: v.sha256.to_string(),
            conn: self.dl_conn,
        };
        let t = &mut self.dl_queue[i];
        t.dir = dir;
        // 暂停 / 失败 → 断点续传，保留进度；已完成记录重下 / 文件已删除 → 从 0 开始
        let keep = t.paused || t.failed;
        if !keep {
            t.pct = 0.0;
            t.bytes = 0;
        }
        let (pct, bytes) = (t.pct, t.bytes);
        t.paused = false;
        t.done = false;
        t.failed = false;
        t.missing = false;
        t.err = None;
        t.verified = None;
        t.checking = false;
        t.live = Some(std::sync::Arc::new(std::sync::Mutex::new(DlLive {
            pct,
            bytes,
            ..DlLive::default()
        })));
        t.cancel = Some(palingenesis_core::dl::Cancel::new());
        t.pid = Some(std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0)));
        // 关键：此前 DlTask.worker 一直是 None，window.rs 的 WorkerGuard 没有可清的标志，
        // 导致关窗/重下/退回时无法等完整 worker（含下载后哈希）退出。现在在这里创建，
        // paint 派发线程时置 true，WorkerGuard 退出时置 false。
        t.worker = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )));
        let (from_pct, url, fname) = (pct, req.url.clone(), req.name.clone());
        t.req = Some(req);
        palingenesis_core::log::info(
            "dl",
            &format!("开始下载 {fname}（{url}）从 {from_pct:.0}% 续传"),
        );
    }

    /// 暂停某一条（保留断点；之后点「继续」从 .aria2 续传）。
    pub(super) fn pause_task(&mut self, i: usize) {
        if i >= self.dl_queue.len() {
            return;
        }
        let t = &mut self.dl_queue[i];
        if t.done || t.failed || t.paused {
            return;
        }
        let (pct, bytes) = t
            .live
            .as_ref()
            .and_then(|l| l.lock().ok())
            .map(|g| (g.pct, g.bytes))
            .unwrap_or((t.pct, t.bytes));
        t.pct = pct;
        t.bytes = bytes;
        t.paused = true;
        if let Some(c) = t.cancel.take() {
            c.cancel();
        }
        t.live = None;
        t.req = None;
        t.pid = None;
        palingenesis_core::log::warn("dl", &format!("暂停下载 @{pct:.0}%"));
    }

    /// 取消某一条并把它从列表移除；Edge 规则：进行中的半成品一并删掉。
    pub(super) fn cancel_task(&mut self, i: usize) {
        if i >= self.dl_queue.len() {
            return;
        }
        if self.dl_queue[i].done {
            self.dl_queue.remove(i);
            self.after_list_change();
            return;
        }
        let (sys, pick) = (self.dl_queue[i].sys, self.dl_queue[i].pick);
        let dir = self.task_dir(sys, pick);
        let running = {
            let t = &self.dl_queue[i];
            t.cancel.is_some() && t.req.is_none() && !t.paused && !t.failed
        };
        if running {
            // aria2 还活着：先停，等它退出后由 tick 删半成品（避免删到同名的新任务）
            if let Some(c) = &self.dl_queue[i].cancel {
                c.cancel();
            }
            if let (Some(pid), Some(v)) = (
                self.dl_queue[i].pid.clone(),
                mock::DL_SYSTEMS.get(sys).and_then(|s| s.versions.get(pick)),
            ) {
                self.dl_retiring.push(DlRetire {
                    dir,
                    name: v.file.to_string(),
                    pid,
                    // 只有整个 worker（含下载后的哈希校验）退出，退役清理才能删文件。
                    worker: self.dl_queue[i].worker.clone(),
                });
            }
        } else {
            self.delete_partial_in(&dir, pick, sys);
        }
        self.dl_queue.remove(i);
        self.after_list_change();
    }

    /// 某条任务实际的落盘目录（记录里存的；老数据 / 新建时为空则回落到当前设置）。
    pub fn task_dir(&self, sys: usize, pick: usize) -> String {
        if let Some(i) = self.dl_queued(sys, pick) {
            let d = &self.dl_queue[i].dir;
            if !d.is_empty() {
                return d.clone();
            }
        }
        self.job_dir(sys)
    }

    /// 最近一条「下载完成且文件还在」的镜像完整路径（回安装页时自动选中它）。
    pub(super) fn last_downloaded_path(&self) -> Option<String> {
        let t = self.dl_queue.iter().rev().find(|t| t.done && !t.missing)?;
        let v = mock::DL_SYSTEMS.get(t.sys)?.versions.get(t.pick)?;
        let dir = self.task_dir(t.sys, t.pick);
        Some(format!("{}{}", dir, v.file))
    }

    /// 切页：进下载页记一笔；回安装页由 `sync_install_rescan` 统一重扫 `ISO\`。
    pub(super) fn enter_page(&mut self, p: usize) {
        // 磁盘分区操作执行中锁定全部导航；也不允许离页触发 pt_reset_leave 破坏执行状态。
        if self.pt_busy {
            return;
        }
        if p != PAGE_INSTALL {
            self.adv_open = false;
            self.clear_adv_confirm();
        }
        if p == PAGE_DOWNLOAD {
            self.img_rescan_on_install = true;
        }
        // 离开第 3 步切页：清 30 秒定时器并取消后台任务（已下载文件保留可续传）
        if self.page == PAGE_INSTALL && p != PAGE_INSTALL {
            self.leave_peget_state();
        }
        self.hw_hover = None;
        self.hw_hits.clear();
        self.reset_hw_sys_state();
        self.hw_auto_cancel();
        if self.page == PAGE_TOOLBOX && p != PAGE_TOOLBOX {
            self.pt_reset_leave();
            self.bl_reset_leave();
        }
        if p == PAGE_TOOLBOX && self.page != PAGE_TOOLBOX {
            self.pt_reset_leave();
            self.bl_reset_leave();
        }
        if p == PAGE_HARDWARE {
            // 每次回硬件页都重读，避免显示离开期间已经变化的磁盘布局。
            self.hw = None;
            self.hw_pending = false;
            self.hw_gen = self.hw_gen.wrapping_add(1);
            self.hw_anim_t0 = None;
            self.hw_orbit_t0 = None;
        }
        self.page = p;
        self.scroll = 0;
        // 回到第 3 步且尚未获取（Idle）：重新开始「环境检查 → 联网下载」
        if p == PAGE_INSTALL && self.step == STEP_PE_GET && self.peget.phase == PeGetPhase::Idle {
            self.peget_begin();
        }
    }

    /// 离开当前页面（或从第 5 步跳到同页第 1 步）是否会被正在进行的 PE 准备影响。
    /// 所有导航入口（侧栏、页面按钮、拖放）共用这一守卫，不再各写一份判断。
    pub fn leave_guard(&self, next_page: usize) -> LeaveGuard {
        // 同页内往非部署步骤走且停留在安装页：PV 准备不属于这次跳转。
        // 从其它页回到安装页更不算离开（PE 准备若仍在跑，本来就在后台）。
        if next_page == PAGE_INSTALL && self.page != PAGE_INSTALL {
            return LeaveGuard::None;
        }
        if next_page == PAGE_INSTALL && self.step != STEP_DEPLOY {
            return LeaveGuard::None;
        }
        let preparing = self
            .pe_setup_worker
            .as_ref()
            .is_some_and(|h| !h.is_finished())
            || self.pe_cancel_pending
            || self
                .pe_setup
                .as_ref()
                .and_then(|s| s.lock().ok().map(|g| !g.ready() && !g.failed()))
                .unwrap_or(false);
        if preparing {
            LeaveGuard::PeSetupPreparing
        } else {
            LeaveGuard::None
        }
    }

    /// 第 3 步 PE 获取的瞬态清理（离开该步时调用；已下载文件 / 缓存保留）。
    pub(super) fn leave_peget_state(&mut self) {
        if self.step != STEP_PE_GET {
            return;
        }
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
    }

    /// 统一的页面切换入口：侧栏 / 页面内按钮（GoPage）都走这里。
    /// 返回 true = 页面确实变了。离开守卫由 UI 层先确认（[leave_guard]）。
    pub fn navigate_page(&mut self, p: usize) -> bool {
        // busy 期间（磁盘分区真实写盘 / BitLocker 解锁）不可切页；返回 false 让调用方/UI 保持锁定提示。
        if self.pt_busy || self.bl_busy() {
            return false;
        }
        if self.page == PAGE_TOOLBOX && self.bl.modal.is_some() {
            return false;
        }
        if p >= PAGES.len() || p == self.page {
            return false;
        }
        self.enter_page(p);
        if p == PAGE_PEWRITE {
            // 每次进页都重新扫一次 U 盘（原先只在 GoPage 里做）。
            self.pe_disks = None;
            self.pe_scanning = false;
        }
        true
    }

    /// 拖放的落点页：在「制作启动盘」页内保持原页；其它页统一去「系统安装」。
    pub fn drop_page(&self) -> usize {
        if self.page == PAGE_PEWRITE {
            PAGE_PEWRITE
        } else {
            PAGE_INSTALL
        }
    }

    /// 应用拖放的页面落点：与普通导航共用离页清理（取消 PE 获取、清悬停 / 弹层等），
    /// 并从安装页的其它步骤回到第 1 步。调用方必须先通过 [leave_guard] 确认。
    pub fn navigate_for_drop(&mut self) {
        if self.page == PAGE_PEWRITE {
            return;
        }
        if self.page == PAGE_INSTALL {
            self.leave_peget_state();
            self.step = STEP_IMAGE;
            self.scroll = 0;
            self.adv_open = false;
            self.clear_adv_confirm();
            self.hw_hover = None;
            self.hw_hits.clear();
            self.reset_hw_sys_state();
        } else {
            self.enter_page(PAGE_INSTALL);
            self.step = STEP_IMAGE;
            self.scroll = 0;
        }
    }

    /// 回到「系统安装 · 第 1 步」：同页从其它步骤回来也要按离页规则取消 PE 获取。
    pub fn goto_install_step1(&mut self) {
        if self.page == PAGE_INSTALL {
            self.leave_peget_state();
            self.step = STEP_IMAGE;
            self.scroll = 0;
        } else {
            self.navigate_page(PAGE_INSTALL);
            self.step = STEP_IMAGE;
            self.scroll = 0;
        }
    }

    /// 取消当前扫描并作废旧线程：代号 +1，迟到的消息会被丢弃；结果清空，等待重扫。
    pub fn cancel_scan(&mut self) {
        // 先记下当前选中镜像的路径（稳定身份），重扫完成后据此找回同一个镜像。
        if let Some(s) = self.images.as_ref().and_then(|l| l.get(self.img_sel)) {
            self.img_sel_path = s.path.clone();
        }
        if let Some(c) = self.img_scan_cancel.take() {
            c.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.images_pending = false;
        self.img_scan_gen = self.img_scan_gen.wrapping_add(1);
        self.images = None;
    }

    /// 进过下载页之后回到安装第 1 步：重扫 `ISO\`，并准备选中刚下完的文件。
    /// 每帧调用；返回 true 表示状态已变（需要重绘）。
    pub fn sync_install_rescan(&mut self) -> bool {
        if self.page != PAGE_INSTALL || self.step != 1 || !self.img_rescan_on_install {
            return false;
        }
        self.img_rescan_on_install = false;
        self.cancel_scan();
        self.broken_view = None;
        // 调用方（下载页「进入安装」）已按明确路径指定目标时不能被「最近一条」覆盖。
        if self.img_want_path.is_none() {
            self.img_want_path = self.last_downloaded_path();
        }
        true
    }

    /// 扫描完成后的选中逻辑（原 main 里 WM_APP_IMAGES_DONE 内联）：
    /// 刚下载的 img_want_path 优先 → 上次选中的 img_sel_path → 第一个可读镜像；
    /// 版本按 edition_key 稳定身份保留，只有原版本不存在才回退并提示。
    /// 不按旧下标猜，路径找不到时给出提示。
    pub fn finish_image_scan_selection(&mut self) {
        self.img_notice = None;
        let list: Vec<ImageSource> = self
            .images
            .as_ref()
            .map(|a| a.as_ref().clone())
            .unwrap_or_default();
        if list.is_empty() {
            self.img_sel = 0;
            self.img_sel_path.clear();
            self.broken_view = None;
            self.edition = 0;
            self.edition_key = None;
            return;
        }
        let mut want_missing: Option<String> = None;
        let want = self.img_want_path.take();
        let mut chosen: Option<usize> = None;
        if let Some(w) = want.as_deref() {
            if let Some(i) = list.iter().position(|s| s.path.eq_ignore_ascii_case(w)) {
                chosen = Some(i);
            } else {
                want_missing = Some(format!(
                    "刚下载的镜像没有出现在扫描结果中（{w}），请检查文件是否完整，或稍后重新扫描。"
                ));
            }
        }
        if chosen.is_none() && !self.img_sel_path.is_empty() {
            chosen = list
                .iter()
                .position(|s| s.path.eq_ignore_ascii_case(&self.img_sel_path));
        }
        if chosen.is_none() {
            chosen = list.iter().position(|s| s.ok()).or(Some(0));
        }
        let i = chosen.unwrap_or(0).min(list.len() - 1);
        self.img_sel = i;
        self.img_sel_path = list[i].path.clone();
        self.broken_view = if list[i].ok() { None } else { Some(i) };
        if let Some(msg) = want_missing {
            self.push_img_notice(msg);
        }
        self.ed_list.scroll = 0;
        self.restore_edition();
    }

    /// 第 1 步常驻监看 `ISO\`：目录内容变化且连续两次指纹一致（说明复制已结束）就重扫。
    /// 由 800ms 定时器驱动；返回 true = 已触发重扫（需要重绘）。
    pub fn watch_images(&mut self) -> bool {
        if self.images.is_none() || self.images_pending {
            return false;
        }
        let root = self.scan_root.clone();
        let sig = palingenesis_core::images::dir_signature(&root);
        if sig == self.img_sig {
            self.img_watch_sig = 0;
            self.img_watch_hits = 0;
            return false;
        }
        if sig == self.img_watch_sig {
            self.img_watch_hits = self.img_watch_hits.saturating_add(1);
            if self.img_watch_hits >= 2 {
                self.img_watch_sig = 0;
                self.img_watch_hits = 0;
                self.cancel_scan();
                self.broken_view = None;
                return true;
            }
        } else {
            self.img_watch_sig = sig;
            self.img_watch_hits = 1;
        }
        false
    }

    /// 取消等待中的任务：aria2 已退出且没有同名任务在跑时，删掉它的半成品。
    pub(super) fn harvest_retiring(&mut self) {
        if self.dl_retiring.is_empty() {
            return;
        }
        let mut keep: Vec<DlRetire> = Vec::new();
        let done: Vec<DlRetire> = self
            .dl_retiring
            .iter()
            .filter(|r| {
                r.pid.load(std::sync::atomic::Ordering::SeqCst) == 0
                    && r.worker
                        .as_ref()
                        .is_none_or(|w| !w.load(std::sync::atomic::Ordering::SeqCst))
            })
            .cloned()
            .collect();
        for r in &self.dl_retiring {
            if r.pid.load(std::sync::atomic::Ordering::SeqCst) != 0
                || r.worker
                    .as_ref()
                    .is_some_and(|w| w.load(std::sync::atomic::Ordering::SeqCst))
            {
                keep.push(r.clone());
            }
        }
        self.dl_retiring = keep;
        for r in done {
            // 同一个文件又有了新任务（重新下载）→ 不能删
            if self.dl_file_in_use(&r.dir, &r.name) {
                continue;
            }
            let p = std::path::Path::new(&r.dir).join(&r.name);
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(format!("{}.aria2", p.display()));
            let _ = std::fs::remove_file(format!("{}.curldl", p.display()));
        }
    }

    /// 是否有任务正在使用这个文件（运行中 / 暂停 / 已完成记录都算占用）。
    pub(super) fn dl_file_in_use(&self, dir: &str, name: &str) -> bool {
        // 开始页自己的下载（st_dl）不在 dl_queue 里，也必须算占用；
        // 否则取消下载页任务后的退役清理会把正在重下的同一个 PE 删掉。
        if let Some(job) = &self.st_dl_job {
            if let Some(n) = job.name.as_deref() {
                let same = std::path::Path::new(&job.dir)
                    .join(n)
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&std::path::Path::new(dir).join(name).to_string_lossy());
                if same && self.st_dl.as_ref().is_some_and(|d| !d.done) {
                    return true;
                }
            }
        }
        self.dl_queue.iter().any(|t| {
            mock::DL_SYSTEMS
                .get(t.sys)
                .and_then(|s| s.versions.get(t.pick))
                .map(|v| v.file == name && self.task_dir(t.sys, t.pick) == dir)
                .unwrap_or(false)
        })
    }

    /// 取消中的任务数（关窗兜底 / 定时器用）。
    pub fn dl_retiring_busy(&self) -> bool {
        !self.dl_retiring.is_empty()
    }

    /// 当前仍在进行的活动任务（统一口径，供关窗确认 / 收尾使用）。
    pub fn active_tasks(&self) -> ActiveTasks {
        use std::sync::atomic::Ordering;
        // 以「worker 还活着 / 请求还没派发」为准：取消后 worker 已退出的任务即使
        // live / st_dl 还没被 tick 清掉，也不算活动任务（否则关窗会一直被自己拦住）。
        let queue_downloads = self.dl_queue.iter().any(|t| {
            t.worker.as_ref().is_some_and(|w| w.load(Ordering::SeqCst)) || t.req.is_some()
        }) || self.dl_retiring.iter().any(|r| {
            r.pid.load(Ordering::SeqCst) != 0
                || r.worker.as_ref().is_some_and(|w| w.load(Ordering::SeqCst))
        });
        let pe_download = self.st_dl_worker.load(Ordering::SeqCst) || self.st_dl_req.is_some();
        let peget = self.peget_busy.load(Ordering::SeqCst);
        let pe_task = self.pe_deploy_running();
        let backup = self.bk_job.is_some() || self.backup.as_ref().is_some_and(|b| b.busy());
        let pe_setup = self
            .pe_setup_worker
            .as_ref()
            .is_some_and(|h| !h.is_finished())
            || self.pe_cancel_pending
            || self
                .pe_setup
                .as_ref()
                .and_then(|s| s.lock().ok().map(|g| !g.ready() && !g.failed()))
                .unwrap_or(false);
        let ctl_running = |c: &std::sync::Arc<palingenesis_core::usb::Ctl>| {
            let l = c.snapshot();
            !l.done && l.err.is_none()
        };
        let pe_write = self.pe_ctl.as_ref().is_some_and(ctl_running);
        let restore = self.st_r_ctl.as_ref().is_some_and(ctl_running);
        ActiveTasks {
            queue_downloads,
            pe_download,
            peget,
            backup,
            pe_setup,
            pe_task,
            pe_write,
            restore,
            pt_op: self.pt_busy(),
            bl_op: self.bl_busy(),
        }
    }

    /// 下载队列 + 退役清理的 worker 是否全部退出（不是只看 PID / live）。
    pub(super) fn dl_workers_idle(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.dl_queue
            .iter()
            .all(|t| !t.worker.as_ref().is_some_and(|w| w.load(Ordering::SeqCst)))
            && self.dl_retiring.iter().all(|r| {
                r.pid.load(Ordering::SeqCst) == 0
                    && r.worker.as_ref().is_none_or(|w| !w.load(Ordering::SeqCst))
            })
    }

    /// 关窗时停止 PE 准备：走现有 cancel_pe_setup 流程（置令牌 → 等 worker 退出 →
    /// finish 里卸载本次 BCD 引导并清理负载），可能耗时，但必须在 DestroyWindow 前完成。
    pub(super) fn stop_pe_setup_for_close(&mut self) {
        let worker_alive = self
            .pe_setup_worker
            .as_ref()
            .is_some_and(|h| !h.is_finished());
        if worker_alive || self.pe_cancel_pending {
            self.cancel_pe_setup();
            if self.pe_cancel_pending {
                if let Some(h) = self.pe_setup_worker.take() {
                    let _ = h.join();
                }
                self.finish_cancel_pe_setup();
            }
            return;
        }
        // 已就绪 / 已失败：不撤销（否则会把已注册的引导项删掉），只回收已结束的句柄。
        if let Some(h) = self.pe_setup_worker.take() {
            let _ = h.join();
        }
    }

    /// 关窗前统一安全收尾：取消所有可取消的后台任务并等待它们的 worker / 子进程真正退出
    /// （aria2 由 dl.rs 取消后 kill+wait；备份 kill wimlib 并 join；PE 准备走撤销流程）。
    /// 返回后可能仍有无法中断的 U 盘写入 / 还原（active_tasks 仍为真），由调用方决定。
    pub fn prepare_for_close(&mut self) {
        use std::sync::atomic::Ordering;
        // 1) 下载队列：置取消；清理由各 worker 自己 kill+wait 完成。
        for t in &mut self.dl_queue {
            if let Some(c) = &t.cancel {
                c.cancel();
            }
        }
        // 2) 第 3 步 PE 获取（下载 / 本地校验）与开始页下载。
        let peget_busy = self.peget_busy.clone();
        self.peget_cancel_bg();
        self.st_dl_stop();
        let all_idle = |s: &Self| {
            s.dl_workers_idle()
                && !s.st_dl_worker.load(Ordering::SeqCst)
                && !peget_busy.load(Ordering::SeqCst)
        };
        let mut idle = wait_until(|| all_idle(self), DL_WORKER_WAIT);
        if !idle {
            // 超时兜底：杀掉仍存活的 aria2 PID（dl.rs 会 wait 后清 PID）。
            let mut pids: Vec<u32> = Vec::new();
            for t in &self.dl_queue {
                if let Some(p) = &t.pid {
                    pids.push(p.load(Ordering::SeqCst));
                }
            }
            for r in &self.dl_retiring {
                pids.push(r.pid.load(Ordering::SeqCst));
            }
            if let Some(p) = &self.st_dl_pid {
                pids.push(p.load(Ordering::SeqCst));
            }
            for pid in pids {
                taskkill_pid(pid);
            }
            idle = wait_until(|| all_idle(self), DL_WORKER_WAIT);
        }
        let _ = idle;
        // 3) 备份：取消 + 杀 wimlib + join worker（只清本次 .part）。
        if let Some(mut job) = self.bk_job.take() {
            job.cancel.store(true, Ordering::SeqCst);
            if let Ok(mut g) = job.child.lock() {
                if let Some(c) = g.as_mut() {
                    let _ = c.kill();
                }
            }
            if let Some(h) = job.worker.take() {
                let _ = h.join();
            }
            self.backup = None;
        }
        // 4) PE 准备：走既有撤销流程，等 worker 退出并完成 BCD/负载清理。
        self.stop_pe_setup_for_close();
        // 4.4) U 盘写入/还原：请求 Ctl 取消，等 worker 看到取消并置 err（最多与保存队列相同等待）。
        if let Some(c) = &self.pe_ctl {
            c.cancel();
        }
        if let Some(c) = &self.st_r_ctl {
            c.cancel();
        }
        if self.pe_ctl.is_some() || self.st_r_ctl.is_some() {
            let _ = wait_until(
                || {
                    let ctl_busy = |c: &Option<std::sync::Arc<palingenesis_core::usb::Ctl>>| {
                        c.as_ref().is_some_and(|x| {
                            let l = x.snapshot();
                            !l.done && l.err.is_none()
                        })
                    };
                    !ctl_busy(&self.pe_ctl) && !ctl_busy(&self.st_r_ctl)
                },
                DL_WORKER_WAIT,
            );
        }
        // 4.5) PE 真实部署：请求阶段边界取消并等待线程结束；部署是高风险打断点。
        if let Some(h) = self.pe_task_worker.take() {
            palingenesis_core::deploy::request_pe_cancel();
            let _ = h.join();
        }
        // 5) 已取消的退役半成品在这里补删（worker 都已退出，不会删到正在写的文件）。
        self.harvest_retiring();
        // 落盘由调用方在确认可以关窗后统一做（避免测试/取消取消路径误写用户设置）。
    }

    /// 列表里还没结束的任务数（Edge 的工具栏计数：不含已完成 / 失败记录）。
    pub fn dl_active_count(&self) -> usize {
        self.dl_queue
            .iter()
            .filter(|t| !t.done && !t.failed)
            .count()
    }

    /// 删除指定目录下某条版本的半成品。
    pub(super) fn delete_partial_in(&self, dir: &str, pick: usize, sys: usize) {
        if let Some(v) = mock::DL_SYSTEMS.get(sys).and_then(|s| s.versions.get(pick)) {
            let p = std::path::Path::new(dir).join(v.file);
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(format!("{}.aria2", p.display()));
            let _ = std::fs::remove_file(format!("{}.curldl", p.display()));
        }
    }

    /// 列表变化后：滚动位置收回合法范围；空列表收起弹层。
    pub(super) fn after_list_change(&mut self) {
        self.clamp_queue_scroll();
        if self.dl_queue.is_empty() {
            self.queue_open = false;
        }
    }

    /// 列表里是否已有这个版本。
    pub fn dl_queued(&self, sys: usize, pick: usize) -> Option<usize> {
        self.dl_queue
            .iter()
            .position(|t| t.sys == sys && t.pick == pick)
    }

    /// 核对所有完成记录对应的镜像是否还在磁盘上；外部删除后标记「文件已删除」。
    pub(super) fn refresh_done_files(&mut self) {
        for i in 0..self.dl_queue.len() {
            if !self.dl_queue[i].done {
                continue;
            }
            let (sys, pick) = (self.dl_queue[i].sys, self.dl_queue[i].pick);
            let dir = self.task_dir(sys, pick);
            let exists = match mock::DL_SYSTEMS.get(sys).and_then(|x| x.versions.get(pick)) {
                Some(v) => std::path::Path::new(&dir).join(v.file).exists(),
                None => false,
            };
            self.dl_queue[i].missing = !exists;
        }
    }

    /// 进入安装 / 写盘前核对这一条；返回 false = 镜像已被外部删除。
    pub(super) fn done_ok(&mut self, sys: usize, pick: usize) -> bool {
        let Some(i) = self.dl_queued(sys, pick) else {
            return true;
        };
        if !self.dl_queue[i].done {
            return true;
        }
        let dir = self.task_dir(sys, pick);
        let exists = match mock::DL_SYSTEMS.get(sys).and_then(|x| x.versions.get(pick)) {
            Some(v) => std::path::Path::new(&dir).join(v.file).exists(),
            None => false,
        };
        self.dl_queue[i].missing = !exists;
        exists
    }

    /// 队列变短后把滚动位置收回到合法范围。
    pub(super) fn clamp_queue_scroll(&mut self) {
        let max = self.dl_queue.len().saturating_sub(QUEUE_VISIBLE);
        if self.queue_scroll > max {
            self.queue_scroll = max;
        }
    }

    /// 定时器推进（演示进度；真实下载由工作线程写各自的 `live`，这里只同步）。返回是否需要重绘。
    /// 开始页切屏动画：dir=+1 从右进（向左平移），-1 从左进（向右平移）。
    pub fn slide(&mut self, dir: i8) {
        self.slide_dir = dir;
        self.slide_t0 = Some(std::time::Instant::now());
    }

    pub fn tick(&mut self, timer: usize) -> bool {
        match timer {
            2 => {
                // 真实下载：把所有任务的进度同步进来（可以多个同时跑）
                let mut changed = false;
                let mut running = false;
                // 同一 tick 可能有多个任务一起完成：全部收集，逐个收尾（日志 / 期望路径）。
                let mut finished: Vec<usize> = Vec::new();
                let mut pe_dl_err: Option<String> = None;
                for i in 0..self.dl_queue.len() {
                    let Some(live) = self.dl_queue[i].live.clone() else {
                        continue;
                    };
                    let (pct, bytes, done, err, checking, verified) = match live.lock() {
                        Ok(g) => (
                            g.pct,
                            g.bytes,
                            g.done,
                            g.err.clone(),
                            g.checking,
                            g.verified,
                        ),
                        Err(_) => continue,
                    };
                    let t = &mut self.dl_queue[i];
                    if t.paused {
                        continue;
                    }
                    running = true;
                    t.pct = pct;
                    t.bytes = bytes;
                    t.checking = checking;
                    if verified.is_some() && t.verified != verified {
                        t.verified = verified;
                        changed = true;
                    }
                    if let Some(e) = err {
                        if e != palingenesis_core::dl::CANCELED && !t.failed {
                            t.failed = true;
                            t.err = Some(e.clone());
                            t.live = None;
                            t.cancel = None;
                            t.pid = None;
                            t.req = None;
                            t.worker = None;
                            changed = true;
                            palingenesis_core::log::error("dl", &format!("下载失败：{}", e));
                            if self.pe_autoretry
                                && mock::DL_SYSTEMS.get(t.sys).map(|s| s.pe).unwrap_or(false)
                            {
                                pe_dl_err = Some(e);
                            }
                        }
                    } else if done && !t.done {
                        t.done = true;
                        t.paused = false;
                        t.failed = false;
                        t.pct = 100.0;
                        t.checking = false;
                        t.verified = verified;
                        t.live = None;
                        t.cancel = None;
                        t.pid = None;
                        t.req = None;
                        t.worker = None;
                        finished.push(i);
                        changed = true;
                    }
                }
                if let Some(e) = pe_dl_err {
                    // 自动下载 PE 失败：停止等待，让第 4 步显示失败原因和「重新准备」
                    self.pe_autoretry = false;
                    self.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
                        phase: 9,
                        msg: format!("PE 下载失败：{e}"),
                        err: Some(format!("PE 下载失败：{e}")),
                        ..Default::default()
                    })));
                }
                // 刚下完：逐个记完成日志与期望路径（回到第 1 步要能立刻看到并自动选中）。
                let mut pe_ready = false;
                for &i in &finished {
                    let (sys, pick) = (self.dl_queue[i].sys, self.dl_queue[i].pick);
                    if let Some(v) = mock::DL_SYSTEMS.get(sys).and_then(|s| s.versions.get(pick)) {
                        let dir = self.task_dir(sys, pick);
                        palingenesis_core::log::info("dl", &format!("下载完成：{}{}", dir, v.file));
                        self.img_want_path = Some(format!("{}{}", dir, v.file));
                    }
                    self.img_rescan_on_install = true;
                    if self.pe_autoretry && mock::DL_SYSTEMS.get(sys).map(|s| s.pe).unwrap_or(false)
                    {
                        pe_ready = true;
                    }
                }
                // 之前因为缺 PE 自动下载的：多个完成也只触发一次重试准备。
                if pe_ready {
                    self.pe_autoretry = false;
                    self.pe_setup = None;
                    self.start_pe_setup();
                    changed = true;
                }
                if changed {
                    self.save_dl();
                } else if running && self.dl_saved_at.elapsed().as_secs() >= 5 {
                    self.dl_saved_at = std::time::Instant::now();
                    self.save_dl();
                }
                // 取消中的任务：aria2 退场后补删半成品
                let had_retiring = self.dl_retiring_busy();
                self.harvest_retiring();
                // 本帧刚清空也要返回 true，让外面把定时器关掉
                running || had_retiring
            }
            3 => {
                // 真实任务：UI timer 只轮询后台进度，不再做任何假推进。
                let Some(job) = self.bk_job.as_ref() else {
                    return self.backup.as_ref().map(|b| b.busy()).unwrap_or(false);
                };
                let snap = match job.live.lock() {
                    Ok(p) => p.clone(),
                    Err(_) => return false,
                };
                let Some(b) = &mut self.backup else {
                    self.bk_job = None;
                    return false;
                };
                match snap.stage {
                    palingenesis_core::backup::BkStage::Capture => {
                        if b.ph != BK_RUN {
                            b.stage_t0 = std::time::Instant::now();
                        }
                        b.ph = BK_RUN;
                        b.pct = snap.pct;
                        b.written_bytes = snap.written;
                        b.total_bytes = snap.total;
                        true
                    }
                    palingenesis_core::backup::BkStage::Hash => {
                        if b.ph != BK_VERIFY {
                            b.stage_t0 = std::time::Instant::now();
                        }
                        b.ph = BK_VERIFY;
                        b.pct = snap.pct;
                        b.written_bytes = snap.written;
                        b.total_bytes = snap.total;
                        if snap.size > 0 {
                            b.size_bytes = snap.size;
                            b.size_gb =
                                ((snap.size as f64) / (1u64 << 30) as f64).round().max(1.0) as u32;
                        }
                        true
                    }
                    palingenesis_core::backup::BkStage::Done => {
                        b.ph = BK_DONE;
                        b.pct = 100.0;
                        b.size_bytes = snap.size;
                        b.size_gb =
                            ((snap.size as f64) / (1u64 << 30) as f64).round().max(1.0) as u32;
                        b.sha256 = snap.sha256;
                        b.written_bytes = snap.size;
                        b.total_bytes = snap.size;
                        let (gb, sha) = (b.size_gb, b.sha256.clone());
                        let _ = std::fs::create_dir_all(&self.bk_dir);
                        self.bk_last = Some(BkLast::now(gb));
                        self.save_dl();
                        self.bk_job = None;
                        palingenesis_core::log::info(
                            "backup",
                            &format!("备份完成：{gb} GB · sha256={sha}"),
                        );
                        false
                    }
                    palingenesis_core::backup::BkStage::Failed => {
                        b.ph = BK_FAIL;
                        b.pct = 0.0;
                        b.err = snap.err;
                        let err = b.err.clone();
                        self.bk_job = None;
                        palingenesis_core::log::error("backup", &format!("备份失败：{err}"));
                        false
                    }
                }
            }
            4 => false,
            10 => {
                // 第 5 步「准备 PE」：状态由后台线程写，这里只负责让界面跟着刷新。
                // 准备就绪后开始 60 秒自动重启倒计时（桌面模式）。
                if self.pe_cancel_pending {
                    // 撤销请求已发出：worker 退出后才执行真正的 BCD/负载清理；
                    // 这期间绝不进入自动重启倒计时。
                    if self
                        .pe_setup_worker
                        .as_ref()
                        .is_none_or(|h| h.is_finished())
                    {
                        self.finish_cancel_pe_setup();
                    }
                    return true;
                }
                if self.pe_setup_ready() {
                    if !self.prep_restart_canceled {
                        let now = std::time::Instant::now();
                        let at = *self.prep_restart_at.get_or_insert(
                            now + std::time::Duration::from_secs(PREP_RESTART_SECS as u64),
                        );
                        if now >= at && !self.pe_restarting {
                            if self.qa_sim {
                                // QA 仅视觉模拟：倒计时停在 0 秒，不置 due、不调用 shutdown。
                                self.prep_restart_at = Some(now);
                            } else {
                                self.prep_restart_due = true;
                                self.mark_deploy_restarting(true);
                            }
                        }
                    }
                } else {
                    self.prep_restart_at = None;
                }
                true
            }
            14 => {
                // 第 3 步 PE 获取：同步后台任务状态；就绪后 30 秒倒计时到期自动进第 4 步。
                let mut synced = false;
                if let Some(bg) = self.peget_bg.clone() {
                    if let Ok(g) = bg.lock() {
                        self.peget = g.clone();
                        synced = true;
                    }
                    let finished = self
                        .peget_bg_done
                        .as_ref()
                        .map(|d| d.load(std::sync::atomic::Ordering::SeqCst))
                        .unwrap_or(true);
                    if finished {
                        self.peget_bg = None;
                        self.peget_bg_done = None;
                        self.peget_cancel = None;
                        self.peget_busy =
                            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        synced = true;
                    }
                }
                if self.peget.phase == PeGetPhase::Ready {
                    if let Some(at) = self.peget.auto_at {
                        if std::time::Instant::now() >= at {
                            self.peget.auto_at = None;
                            self.peget_cancel_bg();
                            if self.step == STEP_PE_GET {
                                self.step = STEP_CONFIRM;
                                self.scroll = 0;
                            }
                            return true;
                        }
                    }
                }
                // 失败页：目录里放回 PE 后自动重扫候选（只在稳定后扫描，不自动选定）。
                let _ = self.watch_peget_folder();
                // 恒返回 true：让主循环重绘并 sync_timers 在不需要时关掉本表
                let _ = synced;
                true
            }
            20 => {
                // PE 完成页的 60 秒倒计时：到期后必须由界面再次触发重启。
                // 以前只展示 reboot_at、实际重启完全依赖部署线程预排的 shutdown，预排失败时界面会永远停在 00。
                if !self.qa_sim && !self.pe_reboot_attempted {
                    let now = std::time::Instant::now();
                    let due = self
                        .pe_prog
                        .as_ref()
                        .and_then(|p| {
                            p.lock().ok().map(|g| {
                                g.done && g.err.is_none() && g.reboot_at.is_some_and(|t| now >= t)
                            })
                        })
                        .unwrap_or(false);
                    if due {
                        self.pe_reboot_due = true;
                        self.pe_reboot_attempted = true;
                    }
                }
                true
            }
            5 => {
                let inc = self.next_f(4.0, 14.0);
                let Some(m) = &mut self.img_move else {
                    return false;
                };
                m.pct = (m.pct + inc).min(100.0);
                if m.pct >= 100.0 {
                    let to = m.to;
                    self.img_move = None;
                    self.img_moved_to = Some(to);
                }
                true
            }
            6 => {
                // 还原空间：真实工作线程回传（与 PE 写入共用 timer 6）
                if let Some(ctl) = self.st_r_ctl.clone() {
                    let live = ctl.snapshot();
                    if let Some(p) = &mut self.st_r {
                        p.pct = live.pct.min(100.0);
                    }
                    if let Some(e) = &live.err {
                        self.st_r_err = Some(e.clone());
                        self.st_r = None;
                        self.st_r_ctl = None;
                        palingenesis_core::log::error("usb", &format!("还原空间失败：{e}"));
                    } else if live.done {
                        if let Some(p) = &mut self.st_r {
                            p.pct = 100.0;
                            p.done = true;
                        }
                        self.st_r_letter = live.letter;
                        self.st_r_ctl = None;
                        // 盘刚被重新分区：旧列表作废，回首页时重新枚举
                        self.pe_disks = None;
                        self.pe_scan_last = None;
                        self.pe_disk = 0;
                    }
                    return true;
                }
                // PE 写入：真实工作线程回传（有 pe_ctl 时不再跑 mock）
                if let Some(ctl) = self.pe_ctl.clone() {
                    let live = ctl.snapshot();
                    let mut finished = false;
                    let mut failed = false;
                    if let Some(w) = &mut self.st_wr {
                        if !w.done {
                            w.pct = live.pct.min(100.0);
                            if let Some(e) = &live.err {
                                self.pe_wr_err = Some(e.clone());
                                self.st_err = ST_ERR_WRITE;
                                failed = true;
                            } else if live.done {
                                w.pct = 100.0;
                                w.done = true;
                                finished = true;
                            }
                        }
                    }
                    if finished {
                        self.pe_ctl = None;
                        self.slide(1);
                    } else if failed {
                        self.pe_ctl = None;
                    }
                    return finished || failed || live.phase.is_some();
                }
                // 开始页：真实下载进度（worker 写 live，这里只同步显示）
                if let Some(done) = self.st_dl.as_ref().map(|d| d.done) {
                    if !done {
                        let snap = self.st_dl_snap();
                        if let Some(g) = snap {
                            let was_done = self.st_dl.as_ref().map(|d| d.done).unwrap_or(false);
                            if let Some(d) = &mut self.st_dl {
                                d.pct = g.pct;
                                if g.done {
                                    d.done = true;
                                }
                            }
                            self.st_dl_verified = g.verified;
                            if let Some(e) = &g.err {
                                if e != palingenesis_core::dl::CANCELED && self.st_err != ST_ERR_DL
                                {
                                    self.st_err = ST_ERR_DL;
                                    self.st_dl_err = Some(e.clone());
                                    self.st_paused = true;
                                }
                            }
                            let now_done = self.st_dl.as_ref().map(|d| d.done).unwrap_or(false);
                            if now_done && !was_done {
                                // 下载完成 → 已就绪，和其它步骤切换一样横向滑入
                                self.slide(1);
                            }
                            // 暂停恢复 / worker 刚退出时补派发；已有 req 或线程在跑就不重复起
                            if !now_done
                                && !self.st_paused
                                && self.st_err == 0
                                && self.st_dl_req.is_none()
                                && !self.st_dl_worker.load(std::sync::atomic::Ordering::SeqCst)
                            {
                                self.st_dl_queue_worker();
                            }
                            return true;
                        }
                    }
                }
                // 写入：真实进度在 pe_ctl 分支处理；仅 debug 的 PAL_START 演示态需要假进度
                #[cfg(debug_assertions)]
                {
                    let inc = self.next_f(2.0, 7.0);
                    if let Some(w) = &mut self.st_wr {
                        if !w.done && self.st_err == 0 && !self.st_paused {
                            w.pct = (w.pct + inc).min(100.0);
                            if w.pct >= 100.0 {
                                w.done = true;
                                self.slide(1);
                            }
                            return true;
                        }
                    }
                }
                false
            }
            7 => {
                // 开始页切屏动画：16ms 心跳，180ms 结束
                let Some(t0) = self.slide_t0 else {
                    return false;
                };
                if t0.elapsed().as_millis() as u32 >= self.slide_ms + 10 {
                    self.slide_t0 = None;
                    self.slide_dir = 0;
                }
                true
            }
            8 => {
                // PE 写入页：U 盘扫描。空闲时每 2s 重新枚举一次，
                // 插上 / 拔掉 U 盘都能自动反映（旧列表在扫描期间保留，不闪“正在扫描”）。
                if self.page != PAGE_PEWRITE || self.st_wr.is_some() || self.st_r.is_some() {
                    return false;
                }
                // PE 文件夹自动识别：每 2 秒重扫一次，拷进去/删掉都能反映
                let local_due = self
                    .pe_local_last
                    .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
                if local_due {
                    self.pe_local_last = Some(std::time::Instant::now());
                    self.refresh_pe_files();
                }
                if let Ok(mut slot) = self.pe_scan_out.lock() {
                    if let Some(list) = slot.take() {
                        #[allow(unused_mut)]
                        let mut list = list;
                        // QA：PAL_DEMO_USB=1 造一块假 U 盘，用来核对确认页排版（不碰真盘）。
                        // 索引故意用 99（不存在的磁盘）：万一在 QA 态点了「写入 / 还原」，
                        // 真正的磁盘操作会先撞上「找不到目标 U 盘」的安全闸门，而不是动到真盘。
                        #[cfg(debug_assertions)]
                        if list.is_empty() && std::env::var("PAL_DEMO_USB").is_ok() {
                            list.push(palingenesis_core::usb::UsbDisk {
                                index: 99,
                                model: "Kingston DataTraveler 2.0".into(),
                                size: 14_400_000_000,
                                removable: true,
                                is_system: false,
                            });
                        }
                        let n = list.len();
                        self.pe_disks = Some(std::sync::Arc::new(list));
                        self.pe_scanning = false;
                        if self.pe_disk >= n {
                            self.pe_disk = 0;
                        }
                        return true;
                    }
                }
                let due = self
                    .pe_scan_last
                    .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
                if !self.pe_scanning && due {
                    self.pe_scanning = true;
                    self.pe_scan_last = Some(std::time::Instant::now());
                    let slot = self.pe_scan_out.clone();
                    std::thread::spawn(move || {
                        let (list, _diag) = palingenesis_core::usb::list();
                        if let Ok(mut g) = slot.lock() {
                            *g = Some(list);
                        }
                    });
                }
                false
            }
            9 => self.watch_images(),
            11 => {
                // 硬件页：快照到达后的短扫描 / 条形生长动效（约 1.2s，结束即停表）。
                let Some(t0) = self.hw_anim_t0 else {
                    return false;
                };
                if t0.elapsed().as_millis() >= 1220 {
                    self.hw_anim_t0 = None;
                }
                true
            }
            12 => {
                // 硬件页：内存卡实时采样 + 静默磁盘布局刷新。只更新变化项，
                // 数值没有变化时返回 false（不重绘），但定时器继续保留。
                if self.page != PAGE_HARDWARE {
                    return false;
                }
                let mut changed = false;
                if let Some(avail) = palingenesis_core::hw::available_memory() {
                    if let Some(hw) = self.hw.as_mut() {
                        let snap = std::sync::Arc::make_mut(hw);
                        changed |= apply_live_memory(snap, avail);
                    }
                }
                if self.hw_auto_poll() {
                    changed = true;
                }
                let _ = self.hw_auto_request(false);
                changed
            }
            13 => {
                // 主卡轨道弧持续旋转（约 16fps，角度由 hw_orbit_t0 计算）。
                // 有快照且仍在硬件页才重绘；重扫导致 hw 暂时为空时由 sync_timers 停表。
                self.page == PAGE_HARDWARE && self.hw.is_some() && self.hw_orbit_t0.is_some()
            }
            15 => self.bk_env_tick(),
            21 => {
                let mut changed = self.pt_tick();
                if self.pt_auto_tick() {
                    changed = true;
                }
                changed
            }
            22 => self.bl_tick(),
            _ => false,
        }
    }

    fn hw_auto_next_gen(&mut self) -> u32 {
        self.hw_auto_gen = self.hw_auto_gen.wrapping_add(1);
        self.hw_auto_gen_atomic
            .store(self.hw_auto_gen, std::sync::atomic::Ordering::SeqCst);
        self.hw_auto_gen
    }

    fn hw_auto_clear_out(&self) {
        if let Ok(mut g) = self.hw_auto_out.lock() {
            *g = None;
        }
    }

    pub fn hw_auto_cancel(&mut self) {
        self.hw_auto_gen = self.hw_auto_gen.wrapping_add(1);
        self.hw_auto_gen_atomic
            .store(self.hw_auto_gen, std::sync::atomic::Ordering::SeqCst);
        self.hw_auto_pending = false;
        self.hw_auto_last = None;
        self.hw_auto_clear_out();
    }

    pub fn hw_auto_request(&mut self, force: bool) -> bool {
        if self.page != PAGE_HARDWARE
            || self.hw.is_none()
            || self.hw_pending
            || self.hw_anim_t0.is_some()
            || self.hw_sys_open
            || self.hw_auto_pending
        {
            return false;
        }
        if !force
            && self
                .hw_auto_last
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2))
        {
            return false;
        }
        let pe = self.hw.as_ref().is_some_and(|s| s.pe);
        let gen = self.hw_auto_next_gen();
        self.hw_auto_clear_out();
        self.hw_auto_pending = true;
        self.hw_auto_last = Some(std::time::Instant::now());
        let out = std::sync::Arc::clone(&self.hw_auto_out);
        let gen_arc = std::sync::Arc::clone(&self.hw_auto_gen_atomic);
        std::thread::spawn(move || {
            let msg = if pe {
                let snap = palingenesis_core::hw::probe();
                HwAutoOut::Full {
                    gen,
                    snapshot: Box::new(snap),
                }
            } else {
                let (disks, unidentified, _diag) = palingenesis_core::hw::probe_disks_only();
                let volume_count = palingenesis_core::hw::logical_volume_count();
                HwAutoOut::Disks {
                    gen,
                    disks,
                    unidentified,
                    volume_count,
                }
            };
            if gen_arc.load(std::sync::atomic::Ordering::SeqCst) != gen {
                return;
            }
            if let Ok(mut g) = out.lock() {
                if gen_arc.load(std::sync::atomic::Ordering::SeqCst) == gen {
                    *g = Some(msg);
                }
            }
        });
        true
    }

    /// 窗口激活 / 设备变化：丢弃旧结果并立即发起一次静默刷新。
    pub fn hw_auto_refresh_now(&mut self) -> bool {
        self.hw_auto_cancel();
        self.hw_auto_request(true)
    }

    /// 合并后台静默刷新结果；保留滚动 / 悬停 / 动效状态，不闪骨架屏。
    pub fn hw_auto_poll(&mut self) -> bool {
        let out = self.hw_auto_out.lock().ok().and_then(|g| g.clone());
        let Some(out) = out else {
            return false;
        };
        if out.gen() != self.hw_auto_gen {
            self.hw_auto_clear_out();
            return false;
        }
        self.hw_auto_clear_out();
        self.hw_auto_pending = false;
        if self.page != PAGE_HARDWARE || self.hw_sys_open {
            return false;
        }
        match out {
            HwAutoOut::Disks {
                disks,
                unidentified,
                volume_count,
                ..
            } => {
                let Some(hw) = self.hw.as_mut() else {
                    return false;
                };
                {
                    let snap = std::sync::Arc::make_mut(hw);
                    if snap.disks == disks
                        && snap.unidentified == unidentified
                        && snap.volume_count == volume_count
                    {
                        return false;
                    }
                    snap.disks = disks;
                    snap.unidentified = unidentified;
                    snap.volume_count = volume_count;
                }
                self.refresh_parts();
                true
            }
            HwAutoOut::Full { snapshot, .. } => {
                let Some(hw) = self.hw.as_mut() else {
                    return false;
                };
                let next = *snapshot;
                {
                    let snap = std::sync::Arc::make_mut(hw);
                    if snap.disks == next.disks
                        && snap.unidentified == next.unidentified
                        && snap.volume_count == next.volume_count
                        && snap.installed.len() == next.installed.len()
                    {
                        return false;
                    }
                    snap.disks = next.disks;
                    snap.unidentified = next.unidentified;
                    snap.volume_count = next.volume_count;
                    snap.installed = next.installed;
                    snap.os = next.os;
                }
                self.refresh_parts();
                true
            }
        }
    }

    pub fn cycle_focus(&mut self, forward: bool) {
        self.cycle_focus_range(0, self.elems.len(), forward);
    }

    /// 在元素下标范围 `[start, end)` 内循环移动焦点（模态 / 子页焦点锁定）。
    pub fn cycle_focus_range(&mut self, start: usize, end: usize, forward: bool) {
        let end = end.min(self.elems.len());
        if start >= end {
            return;
        }
        let enabled: Vec<usize> = (start..end)
            .filter(|&i| self.elems[i].enabled)
            .collect();
        if enabled.is_empty() {
            return;
        }
        let pos = self
            .focus
            .and_then(|f| enabled.iter().position(|&i| i == f));
        let next = match (pos, forward) {
            (None, true) => 0,
            (None, false) => enabled.len() - 1,
            (Some(p), true) => (p + 1) % enabled.len(),
            (Some(p), false) => (p + enabled.len() - 1) % enabled.len(),
        };
        self.focus = Some(enabled[next]);
    }
}
