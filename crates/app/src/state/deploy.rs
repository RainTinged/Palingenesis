//! AppState 的第 5 步部署读取、PE 准备与取消相关方法（由 state.rs 的 impl 拆出，P3 结构整理）。

use super::*;

impl AppState {
    // ===== 第 5 步部署：读取接口（CONTRACT §4.2）=====

    pub fn deploy_logs(&self) -> Vec<String> {
        if let Some(s) = &self.pe_setup {
            if let Ok(g) = s.lock() {
                return g.log.clone();
            }
        }
        self.pe_logs_keep.clone()
    }

    /// 只取日志条数（收起状态显示「N 条」时用，不克隆日志）。
    pub fn deploy_log_count(&self) -> usize {
        if let Some(s) = &self.pe_setup {
            if let Ok(g) = s.lock() {
                return g.log.len();
            }
        }
        self.pe_logs_keep.len()
    }

    /// 第 5 步 / 底栏共用的一份轻量不可变快照（一次加锁，不克隆日志）。
    pub fn deploy_view(&self) -> DeployView {
        let revoked = self.pe_revoked;
        let mut v = DeployView {
            revoked,
            row_states: [DEPLOY_ROW_WAIT; 3],
            storage: "—".to_string(),
            guid: "—".to_string(),
            verify: String::new(),
            target: String::new(),
            ..Default::default()
        };
        let Some(setup) = self.pe_setup.as_ref() else {
            return v;
        };
        let Ok(g) = setup.lock() else {
            return v;
        };
        v.ready = g.ready();
        v.failed = g.failed();
        v.log_count = g.log.len();
        if g.failed() {
            v.err = g.err.clone().unwrap_or_else(|| g.msg.clone());
        }
        if revoked {
            v.verify = "—".to_string();
            v.target = "—".to_string();
            return v;
        }
        v.row_states = if g.failed() {
            if !g.payload_done {
                [DEPLOY_ROW_FAIL, DEPLOY_ROW_WAIT, DEPLOY_ROW_WAIT]
            } else if !g.boot_done {
                [DEPLOY_ROW_DONE, DEPLOY_ROW_FAIL, DEPLOY_ROW_WAIT]
            } else {
                [DEPLOY_ROW_DONE, DEPLOY_ROW_DONE, DEPLOY_ROW_WAIT]
            }
        } else if g.ready() {
            [DEPLOY_ROW_DONE, DEPLOY_ROW_DONE, DEPLOY_ROW_RUN]
        } else {
            match g.phase {
                0..=2 => [DEPLOY_ROW_RUN, DEPLOY_ROW_WAIT, DEPLOY_ROW_WAIT],
                3 => [DEPLOY_ROW_DONE, DEPLOY_ROW_RUN, DEPLOY_ROW_WAIT],
                _ => [DEPLOY_ROW_WAIT; 3],
            }
        };
        v.storage = g.storage_root();
        if !g.guid.is_empty() {
            v.guid = g.guid.clone();
        }
        v.verify = g.verify.clone();
        v.target = g.target.clone();
        v
    }

    /// 第 5 步追加一条当步日志（写入 pe_setup.log 与保留日志，全局去重）。
    pub fn deploy_note(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        if let Some(s) = &self.pe_setup {
            if let Ok(mut g) = s.lock() {
                if !g.log_has(line) {
                    g.log_push(line);
                }
                self.pe_logs_keep = g.log.clone();
            }
        } else if !self.pe_logs_keep.iter().any(|s| s == line) {
            self.pe_logs_keep.push(line.to_string());
        }
    }

    /// 第 5 步：标记正在重启进入 PE（timeout = 倒计时归零）。
    pub fn mark_deploy_restarting(&mut self, timeout: bool) {
        let was = self.pe_restarting;
        self.pe_restarting = true;
        if !was || timeout {
            let line = if timeout {
                "倒计时结束，正在重启进入 Palingenesis PE…"
            } else {
                "正在重启进入 Palingenesis PE…"
            };
            self.deploy_note(line);
        }
    }

    /// 续跑屏日志缓存键：覆盖所有输入；`time_sensitive` 表示结果依赖磁盘 task.json（需要短 TTL）。
    pub(super) fn pe_resume_logs_key(&self) -> (u64, bool) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut setup_has_log = false;
        let mut setup_guid = String::new();
        if let Some(s) = &self.pe_setup {
            if let Ok(g) = s.lock() {
                1u8.hash(&mut h);
                g.log.len().hash(&mut h);
                for l in &g.log {
                    l.hash(&mut h);
                }
                g.guid.hash(&mut h);
                setup_has_log = !g.log.is_empty();
                setup_guid = g.guid.clone();
            } else {
                2u8.hash(&mut h);
            }
        } else {
            0u8.hash(&mut h);
        }
        let mut done = false;
        let mut image_empty = true;
        if let Some(p) = self.pe_prog.as_ref().and_then(|p| p.try_lock().ok()) {
            1u8.hash(&mut h);
            p.phase.hash(&mut h);
            p.pct.to_bits().hash(&mut h);
            p.msg.hash(&mut h);
            p.err.hash(&mut h);
            p.done.hash(&mut h);
            p.store.hash(&mut h);
            p.target.hash(&mut h);
            p.image_name.hash(&mut h);
            p.adv_state.hash(&mut h);
            p.adv_items.len().hash(&mut h);
            for it in &p.adv_items {
                it.id.hash(&mut h);
                it.status.hash(&mut h);
                it.detail.hash(&mut h);
            }
            p.adv_confirm_at
                .map(|t| t.elapsed().as_secs() / 5)
                .hash(&mut h);
            p.log.len().hash(&mut h);
            for l in &p.log {
                l.hash(&mut h);
            }
            done = p.done || p.phase == 3;
            image_empty = p.image_name.is_empty();
        } else {
            0u8.hash(&mut h);
        }
        // 基座日志 / 完成日志可能读 task.json（磁盘），用 1s TTL 限制重读频率。
        let time_sensitive = !setup_has_log || (done && setup_guid.is_empty());
        self.peget
            .chosen
            .as_ref()
            .map(|c| c.file_name.as_str())
            .hash(&mut h);
        if let Some(t) = self.target() {
            t.disk_index.hash(&mut h);
            t.number.hash(&mut h);
            t.vol.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.opt_format_partition.hash(&mut h);
        self.opt_add_boot.hash(&mut h);
        if done && image_empty {
            self.edition_name().hash(&mut h);
        }
        (h.finish(), time_sensitive)
    }

    /// PE 续跑屏完整日志（CONTRACT §4.4）：缓存 Rc，HashSet 去重；只在展开日志时调用。
    pub fn pe_resume_logs(&self) -> Rc<Vec<String>> {
        const TIME_SENSITIVE_TTL: std::time::Duration = std::time::Duration::from_secs(1);
        let now = std::time::Instant::now();
        let (key, time_sensitive) = self.pe_resume_logs_key();
        if let Some((k, at, ts, logs)) = self.pe_resume_cache.borrow().as_ref() {
            if *k == key && (!*ts || at.elapsed() < TIME_SENSITIVE_TTL) {
                return logs.clone();
            }
        }
        let logs = Rc::new(self.build_pe_resume_logs());
        *self.pe_resume_cache.borrow_mut() = Some((key, now, time_sensitive, logs.clone()));
        logs
    }

    pub(super) fn build_pe_resume_logs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        fn push_dedup(
            out: &mut Vec<String>,
            seen: &mut std::collections::HashSet<String>,
            line: &str,
        ) {
            if !line.is_empty() && seen.insert(line.to_string()) {
                out.push(line.to_string());
            }
        }
        let prog = self.pe_prog_snapshot();
        // 1) 部署基座：优先本轮 pe_setup.log（含撤销/重启当步日志），否则重建 16 条
        let base: Vec<String> = if let Some(s) = &self.pe_setup {
            s.lock().map(|g| g.log.clone()).unwrap_or_default()
        } else {
            Vec::new()
        };
        if !base.is_empty() {
            for l in &base {
                push_dedup(&mut out, &mut seen, l);
            }
        } else {
            for l in pe_resume_base_logs(self, prog.as_ref()) {
                push_dedup(&mut out, &mut seen, &l);
            }
        }
        // 2) PE 当步日志
        let mut done = false;
        let mut store_vol = String::new();
        let mut target_vol = String::new();
        let mut image_name = String::new();
        if let Some(p) = &prog {
            done = p.done || p.phase == 3;
            store_vol = p.store.clone();
            target_vol = p.target.clone();
            image_name = p.image_name.clone();
            for l in &p.log {
                for line in l.lines() {
                    push_dedup(&mut out, &mut seen, line.trim());
                }
            }
        }
        // 3) 完成时追加五阶段日志摘要（去重）
        if done {
            let guid = self
                .pe_setup
                .as_ref()
                .and_then(|s| s.lock().ok().map(|g| g.guid.clone()))
                .filter(|g| !g.is_empty())
                .or_else(|| palingenesis_core::deploy::find_task().map(|(_, _, t)| t.bcd_guid))
                .filter(|g| !g.is_empty())
                .unwrap_or_else(|| "{guid}".to_string());
            let vol = if target_vol.is_empty() {
                "C:".to_string()
            } else {
                target_vol.clone()
            };
            let edition = if image_name.is_empty() {
                let e = self.edition_name();
                if e.trim().is_empty() || e == "Windows" {
                    "Windows".to_string()
                } else {
                    e
                }
            } else {
                image_name.clone()
            };
            let _ = store_vol;
            let adv_items = prog
                .as_ref()
                .map(|p| p.adv_items.clone())
                .unwrap_or_default();
            let mut full = vec![
                "[ok] 读取 task.json — 按磁盘签名匹配目标磁盘".to_string(),
                "[ok] 检查与格式化 — 暂存高级选项与用户驱动".to_string(),
                format!("[ok] 检查与格式化 — 格式化目标分区 {vol} 完成"),
                format!("[ok] 应用映像 — {edition} 写入 {vol}"),
                "[ok] 驱动注入 — DISM 离线注入目标系统 DriverStore 完成".to_string(),
            ];
            if adv_items.is_empty() {
                full.push("[ok] 高级选项进度 — 无需执行（未选择高级选项，不生成计划）".into());
            } else {
                for it in adv_items.iter().filter(|i| i.is_pe_item()) {
                    let st = match it.status {
                        palingenesis_core::options::AdvStatus::Done => "ok",
                        palingenesis_core::options::AdvStatus::Skipped => "skip",
                        palingenesis_core::options::AdvStatus::Failed => "fail",
                        _ => "wait",
                    };
                    full.push(format!("[{st}] {} — {}", it.name, it.detail));
                }
            }
            full.push("[ok] 重建引导 — bcdboot 重建新 Windows 引导完成".to_string());
            full.push(format!(
                "[ok] 清理 PE 引导项 — 删除 {guid} 与本次自建 ramdisk 对象"
            ));
            full.push("[ok] SYSTEM 收尾引导 — 已写入 ProgramData\\Palingenesis（零高级选项也执行）".to_string());
            full.push(format!("系统已写入 {vol} · 引导已重建"));
            for l in full {
                push_dedup(&mut out, &mut seen, &l);
            }
        }
        out
    }

    #[allow(dead_code)]
    pub fn pe_task_logs(&self) -> Vec<String> {
        (*self.pe_resume_logs()).clone()
    }

    /// 真实部署是否已准备就绪（可以重启）。
    pub fn pe_setup_ready(&self) -> bool {
        self.pe_setup
            .as_ref()
            .and_then(|s| s.lock().ok().map(|g| g.ready()))
            .unwrap_or(false)
    }

    /// 桌面模式：距离自动重启还有几秒（60 → 1）；已取消则 None。
    pub fn prep_restart_secs_left(&self) -> Option<u32> {
        if self.prep_restart_canceled {
            return None;
        }
        self.prep_restart_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            d.as_secs() as u32 + u32::from(d.subsec_millis() > 0)
        })
    }

    /// 桌面模式：倒计时到点后由 WM_TIMER 取走一次重启信号。
    pub fn take_prep_restart(&mut self) -> bool {
        let due = self.prep_restart_due;
        self.prep_restart_due = false;
        due
    }

    /// PE 完成页：倒计时到期后由 WM_TIMER 取走一次兜底重启信号。
    pub fn take_pe_reboot_due(&mut self) -> bool {
        std::mem::take(&mut self.pe_reboot_due)
    }

    /// 部署已经成功完成（done 且无 err）。此时可能只是让出界面后仍有清理线程没收尾，
    /// 不应再用 worker 存活状态阻塞重启。
    pub fn pe_prog_done_ok(&self) -> bool {
        self.pe_prog
            .as_ref()
            .and_then(|p| p.lock().ok().map(|g| g.done && g.err.is_none()))
            .unwrap_or(false)
    }

    /// 部署已进入终态（成功完成或失败）：此时手动「立即重启」必须放行，不能静默忽略。
    pub fn pe_prog_terminal(&self) -> bool {
        self.pe_prog
            .as_ref()
            .and_then(|p| p.lock().ok().map(|g| g.done || g.err.is_some()))
            .unwrap_or(false)
    }

    /// 是否仍处于不能关机/重启的 PE 部署阶段（成功完成后即放行）。
    pub fn pe_deploy_blocks_shutdown(&self) -> bool {
        self.pe_deploy_running() && !self.pe_prog_done_ok()
    }

    /// 桌面模式：取消自动重启，保留 PE 引导，用户仍可手动「立即重启」。
    pub fn cancel_prep_restart(&mut self) {
        self.prep_restart_at = None;
        self.prep_restart_due = false;
        self.prep_restart_canceled = true;
        self.deploy_note("自动重启已取消，等待手动重启");
    }

    /// 重启提示弹窗的当前状态：Some((剩余秒数, 是否 PE 侧))。
    pub fn restart_prompt(&self) -> Option<(u32, bool)> {
        if let Some(p) = self.pe_prog_view() {
            if p.done {
                if let Some(s) = p.reboot_secs_left() {
                    return Some((s, true));
                }
            }
        }
        if self.pe_setup_ready() && !self.prep_restart_canceled {
            if let Some(s) = self.prep_restart_secs_left() {
                return Some((s, false));
            }
        }
        None
    }

    /// PE 部署（`--pe-task`）：起后台线程跑真实部署，界面按 `pe_prog` 显示。
    /// 真实 PE 部署 worker 是否仍在运行（--pe-task 与 WinPE 全新安装直接部署共用）。
    pub fn pe_deploy_running(&self) -> bool {
        self.pe_task_worker
            .as_ref()
            .is_some_and(|h| !h.is_finished())
    }

    /// 桌面端第 5 步：正在准备 PE，或已准备就绪等待重启。
    /// 这个阶段不能直接关闭窗口：必须先在界面点“撤销 PE 引导”，等待撤销/清理完成后才解锁；
    /// 准备失败（没有留下可用引导）或已撤销时不锁。
    pub fn pe_setup_locks_close(&self) -> bool {
        if self.ctx != Ctx::Desktop || self.pe_revoked {
            return false;
        }
        let Some(s) = &self.pe_setup else {
            return false;
        };
        !s.lock().map(|g| g.failed()).unwrap_or(false)
    }

    pub fn start_pe_task(&mut self) {
        palingenesis_core::deploy::reset_pe_cancel();
        let prog = std::sync::Arc::new(std::sync::Mutex::new(
            palingenesis_core::deploy::PeProgress {
                phase: 0,
                pct: 0.0,
                msg: "正在查找 task.json…".into(),
                ..Default::default()
            },
        ));
        self.pe_prog = Some(prog.clone());
        self.pe_reboot_due = false;
        self.pe_reboot_attempted = false;
        #[cfg(debug_assertions)]
        if crate::debug_hooks::demo_pe_task(&prog) {
            return;
        }
        if self.qa_sim {
            // QA 模拟进程绝不会走到真实部署（demo 钩子也不存在时只显示错误，不写盘）。
            if let Ok(mut g) = prog.lock() {
                g.phase = 0;
                g.msg = "QA 模拟环境：不会执行真实部署".into();
                g.err = Some("QA 模拟环境：不会执行真实部署".into());
            }
            return;
        }
        let worker = std::thread::spawn(move || {
            // 失败时窗口留着让用户看到原因（不重启）；成功由 shutdown 定时重启
            palingenesis_core::deploy::pe_main_ui(prog);
            // P2-02：无论成功/失败，回到 UI 线程后兜底清掉仍可能残留的密码暂存文件
            // （正常路径已在 apply 前消费；早于 apply 就失败时靠这里清理）。
            palingenesis_core::options::cleanup_password_secrets();
        });
        self.pe_task_worker = Some(worker);
    }

    /// 当前是不是 PE 部署上下文。
    pub fn is_pe_task(&self) -> bool {
        self.ctx == Ctx::PeTask
    }

    /// 取一份 PE 部署进度快照（拿不到锁就返回 None）。
    pub fn pe_prog_snapshot(&self) -> Option<palingenesis_core::deploy::PeProgress> {
        self.pe_prog
            .as_ref()
            .and_then(|p| p.try_lock().ok().map(|g| g.clone()))
    }

    /// 轻量 PE 部署进度视图：不克隆日志 Vec；供 UI 绘制/footer/倒计时每帧读取。
    pub fn pe_prog_view(&self) -> Option<PeProgView> {
        self.pe_prog.as_ref().and_then(|p| {
            p.try_lock().ok().map(|g| PeProgView {
                phase: g.phase,
                pct: g.pct,
                msg: g.msg.clone(),
                err: g.err.clone(),
                done: g.done,
                reboot_at: g.reboot_at,
                image_name: g.image_name.clone(),
                target: g.target.clone(),
                store: g.store.clone(),
                edition_name: g.edition_name.clone(),
                release_label: g.release_label.clone(),
                target_disk: g.target_disk,
                target_vol: g.target_vol.clone(),
                adv_items: g.adv_items.clone(),
                adv_state: g.adv_state,
                adv_confirm_at: g.adv_confirm_at,
                rescue_effective: g.rescue_effective,
                postboot_wait: g.postboot_wait.clone(),
            })
        })
    }

    /// 第 2 步后 60 秒高级选项最后确认弹窗：Some((剩余秒数, 动态计划项))。
    pub fn adv_confirm_prompt(
        &self,
    ) -> Option<(u32, Vec<palingenesis_core::options::AdvItem>)> {
        let v = self.pe_prog_view()?;
        let secs = v.adv_confirm_secs_left()?;
        Some((secs, v.adv_items))
    }

    /// 当前 PE 部署的实时日志（只在展开日志时调用）。
    pub fn pe_prog_log_lines(&self) -> Vec<String> {
        self.pe_prog
            .as_ref()
            .and_then(|p| p.try_lock().ok().map(|g| g.log.clone()))
            .unwrap_or_default()
    }

    /// 桌面准备：校验目标/存储/PE/镜像，组装一份一次性部署作业。
    /// 单 C 盘方案②：pick_store_part 返回 None 且用户勾选方案②时，真实执行 diskpart
    /// 压缩 C 新建 NTFS D，校验后作为存储分区继续；失败明确回退，绝不继续格式化 C。
    pub(super) fn build_setup_job(&mut self) -> Result<SetupJob, String> {
        if !palingenesis_core::is_admin() {
            return Err("需要管理员权限：请右键 palingenesis.exe →「以管理员身份运行」".into());
        }
        if !std::path::Path::new(&palingenesis_core::system32("bcdedit.exe")).is_file() {
            return Err("系统里找不到 bcdedit.exe（不是标准 Windows？）".into());
        }
        let p = self.target().ok_or("没有选中目标分区")?.clone();
        let hw = self.hw.as_ref().ok_or("还没读到磁盘信息")?.clone();
        let disk = hw
            .disks
            .iter()
            .find(|d| d.index == p.disk_index)
            .ok_or("找不到目标磁盘")?
            .clone();
        let target_part = if p.number > 0 {
            p.number
        } else {
            disk.parts
                .iter()
                .position(|x| x.offset == p.offset)
                .map(|i| i as u32 + 1)
                .ok_or("在磁盘分区表里定位不到目标分区")?
        };
        let esp_part = disk
            .parts
            .iter()
            .enumerate()
            .find(|(_, x)| matches!(x.kind, palingenesis_core::hw::PartKind::Esp))
            .map(|(i, x)| if x.number > 0 { x.number } else { i as u32 + 1 });
        let uefi = self.firmware_kind() == Some(palingenesis_core::hw::FirmKind::Uefi);
        if uefi && esp_part.is_none() {
            return Err("目标磁盘没有 EFI 分区（UEFI 启动需要 ESP）".into());
        }
        let disk_sig =
            palingenesis_core::hw::disk_signature(p.disk_index).ok_or("读不到目标磁盘签名")?;
        // 存储分区（镜像 / 驱动 / 任务）：保持原规则——非目标、≥4 GB、优先另一块盘、剩余空间最大
        let store_part: palingenesis_core::target::Part = match pick_store_part(&self.parts, &p) {
            Some(s) => s.clone(),
            None => {
                // 单 C 盘桌面预检：不在格式化后才发现；给出方案②条件校验结果与回退提示。
                let image_bytes = self
                    .selected_source()
                    .and_then(|s| std::fs::metadata(&s.path).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                let payload_bytes = 2 * 1024 * 1024 * 1024;
                let plan2 = disk
                    .parts
                    .iter()
                    .find(|x| x.offset == p.offset || x.number == p.number)
                    .ok_or_else(|| "没有可用的 PE 存储分区，且找不到目标分区信息".to_string())
                    .and_then(|part| {
                        let mut part = part.clone();
                        if part.number == 0 {
                            part.number = target_part;
                        }
                        palingenesis_core::escort::plan2_from_target(
                            &disk,
                            &part,
                            image_bytes,
                            payload_bytes,
                            'D',
                        )
                    });
                let plan = match plan2 {
                    Ok(plan) => plan,
                    Err(why) => {
                        return Err(format!(
                            "没有可用的 PE 存储分区：需要非目标、≥4 GB、未加密的 NTFS/exFAT 普通分区。方案②不可用：{why}；可改用外部 U 盘/移动硬盘（方案①）或 Palingenesis 启动 U 盘（方案④）"
                        ));
                    }
                };
                if !self.adv_single_c_plan2 {
                    return Err(format!(
                        "检测到只有 C 盘：没有可用的非目标存储分区。方案②可用（压缩 C 新建 D，约需 {} MB，部署完成后自动融回 C）；请在高级选项勾选「单 C 盘方案②」后重试，也可在工具箱磁盘分区页手动压缩 C 新建 NTFS 分区，或使用外部 U 盘/移动硬盘（方案①）",
                        plan.d_size_mb
                    ));
                }
                palingenesis_core::log::info(
                    "prepare",
                    &format!(
                        "单 C 盘方案②：压缩 C 新建 D（约 {} MB）后作为临时存储分区",
                        plan.d_size_mb
                    ),
                );
                let r = palingenesis_core::partition::run_script(&plan.script);
                if !r.ok {
                    return Err(format!(
                        "单 C 盘方案②失败：压缩 C 新建 D 未完成（{}）；已停止，不会继续格式化 C。请回退手动压缩 C 新建 NTFS D 后重试，或使用外部 U 盘/移动硬盘（方案①）",
                        r.detail
                    ));
                }
                // 重新探测并把新建 D 分区信息合入当前快照/分区列表，供后续复制镜像与写 task。
                let snap = palingenesis_core::hw::probe();
                self.hw = Some(std::sync::Arc::new(snap));
                self.refresh_parts();
                let Some(d_part) = self
                    .parts
                    .iter()
                    .find(|x| {
                        x.disk_index == p.disk_index
                            && x.letter
                                .map(|c| c.eq_ignore_ascii_case(&'D'))
                                .unwrap_or(false)
                    })
                    .cloned()
                else {
                    return Err("单 C 盘方案②失败：创建 D 后重新探测未找到 D 分区；已停止，不会继续格式化 C。请回退手动创建 NTFS D 后重试。".into());
                };
                let d_ok = d_part
                    .fs
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("NTFS"))
                    && store_free_bytes(&d_part) >= STORE_MIN_FREE_BYTES
                    && !d_part.encrypted
                    && !d_part.locked
                    && !d_part.dynamic;
                if !d_ok {
                    return Err("单 C 盘方案②失败：新建 D 分区不可用作存储分区（需未加密 NTFS 且 ≥4 GB）；已停止，不会继续格式化 C。请回退手动创建 D 后重试。".into());
                }
                palingenesis_core::log::info(
                    "prepare",
                    &format!(
                        "单 C 盘方案②：D: 已创建并校验通过（约 {} MB），部署完成后由系统端融回 C",
                        plan.d_size_mb
                    ),
                );
                d_part
            }
        };
        let store_c = store_part.letter.ok_or("存储分区没有盘符")?;
        // PE 引导负载（pe.wim / boot.sdi）单独选盘：当前 Windows 同盘，优先当前系统卷 C:。
        // 即便 C: 是本次要格式化的目标也允许——WIM 进内存后才格式化目标盘。
        let boot_part = pick_pe_boot_store(&self.parts, &p).ok_or(
            "没有可用的 PE 引导分区：需要当前 Windows 盘（或同一块盘上）的未加密 NTFS/exFAT 分区，且 ≥4 GB",
        )?;
        let boot_c = boot_part.letter.ok_or("PE 引导分区没有盘符")?;
        // 日志镜像目录：部署相关日志同时写到存储分区，PE 里也能翻
        palingenesis_core::log::set_mirror_dir(Some(pe_log_mirror_dir(store_c)));
        palingenesis_core::log::info(
            "prepare",
            &format!(
                "目标 = 磁盘{} 分区{}（{}）· 存储/镜像/驱动 = {store_c}: · PE 引导 = {boot_c}:",
                p.disk_index, p.offset, p.vol
            ),
        );
        let pe_root = {
            let r = palingenesis_core::images::pe_root();
            if palingenesis_core::images::has_images(&r) {
                r
            } else {
                palingenesis_core::images::discover_root_near(true).unwrap_or(r)
            }
        };
        let pe_src = self.resolve_pe_source(&pe_root)?;
        let img = self.selected_source().ok_or("没有可用镜像")?;
        let image_kind = match img.kind {
            Some(k) => k.label().to_ascii_lowercase(),
            None => "wim".to_string(),
        };
        let prefix = format!("{}:", store_c.to_ascii_lowercase());
        let is_swm = matches!(img.kind, Some(palingenesis_core::images::SourceKind::Swm));
        // SWM：任务和复制都以全部卷为单位，不能只处理首卷。
        let source_paths: Vec<String> = if is_swm {
            let mut v = if img.parts.is_empty() {
                palingenesis_core::images::swm_parts(&img.path)
            } else {
                img.parts.clone()
            };
            if !v.iter().any(|p| p.eq_ignore_ascii_case(&img.path)) {
                v.insert(0, img.path.clone());
            }
            v
        } else {
            vec![img.path.clone()]
        };
        let all_on_store = source_paths
            .iter()
            .all(|p| p.to_ascii_lowercase().starts_with(&prefix));
        let mut image_parts: Vec<String> = Vec::new();
        let mut image_copy_files: Vec<(String, String)> = Vec::new();
        let image_rel: String;
        if all_on_store {
            image_rel = img.path[2..].to_string();
            if is_swm {
                for part in &source_paths {
                    image_parts.push(part[2..].to_string());
                }
            }
        } else {
            // 镜像（或 SWM 的任一卷）在目标分区/别的盘：整套复制到存储分区，PE 内按相对路径读。
            let need: u64 = source_paths
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
                .sum();
            if need > 0 && store_free_bytes(&store_part) < need + 1_500_000_000 {
                return Err("存储分区空间不足以复制系统镜像".into());
            }
            for source in &source_paths {
                let name = std::path::Path::new(source)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .ok_or("镜像文件名无效")?;
                let rel = format!("\\Palingenesis\\ISO\\{name}");
                image_copy_files.push((source.clone(), rel.clone()));
                if is_swm {
                    image_parts.push(rel);
                }
            }
            image_rel = image_copy_files
                .first()
                .map(|(_, rel)| rel.clone())
                .ok_or("镜像没有可复制文件")?;
        };
        let sel_img = self.selected_image();
        let image_index = sel_img.map(|i| i.index).unwrap_or(1);
        let (target_os_major, target_os_build, target_arch) = self.driver_target_version();
        let mut install = self.build_install_options();
        // 存储盘通常在 G9/护航保护清单内；但用户显式确认全盘护航该软件/存储所在盘时，
        // 允许它留在 escort_disk_ids 中，同时仍排除目标 C/EFI/恢复/PE/可移动盘。
        if let Some(sd) = self.hw.as_ref().and_then(|h| {
            h.disks.iter().find(|d| {
                d.parts.iter().any(|x| {
                    x.letter
                        .map(|c| c.eq_ignore_ascii_case(&store_c))
                        .unwrap_or(false)
                })
            })
        }) {
            let id = palingenesis_core::escort::disk_stable_id(
                sd,
                palingenesis_core::hw::disk_signature(sd.index),
            );
            let escort_explicit =
                install.full_disk_wipe && install.escort_disk_ids.iter().any(|x| x == &id);
            if escort_explicit {
                // 明确确认护航该盘：不加入 protected，保留在 escort_disk_ids。
            } else {
                if !install.protected_disk_ids.contains(&id) {
                    install.protected_disk_ids.push(id.clone());
                }
                install.escort_disk_ids.retain(|x| x != &id);
            }
            install.g9_disk_ids.retain(|x| x != &id);
        }
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .display()
            .to_string();
        let work = format!(
            "{}palingenesis-pe-{}",
            std::env::temp_dir().display(),
            std::process::id()
        );
        Ok(SetupJob {
            pe_src,
            work,
            exe,
            store: store_c,
            boot_store: boot_c,
            uefi,
            target_disk: p.disk_index,
            target_part,
            target_offset: p.offset,
            target_size: p.size_bytes,
            target_vol: p.vol.clone(),
            target_label: p.label.clone(),
            disk_sig,
            disk_model: disk.model.clone().unwrap_or_default(),
            esp_part,
            image_rel,
            image_parts,
            image_kind,
            image_index,
            target_os_major,
            target_os_build,
            target_arch,
            custom_driver_dir: self.opt_driver_dir.clone().unwrap_or_default(),
            install,
            edition: self.edition_name(),
            image_copy_files,
            log_level: self.dd_sel[DD_SET_LOG as usize] as u8,
            format_partition: self.opt_format_partition,
            add_boot: self.opt_add_boot,
        })
    }

    /// 第 4 步「开始部署」/ 第 5 步整体流程：进入第 5 步并重置本轮状态。
    pub(super) fn start_deploy_flow(&mut self) {
        if self.qa_sim {
            self.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
                phase: 9,
                msg: "QA 模拟环境：不会执行真实部署".into(),
                err: Some("QA 模拟环境：不会执行真实部署".into()),
                ..Default::default()
            })));
            return;
        }
        self.step = STEP_DEPLOY;
        self.scroll = 0;
        self.confirmed = false;
        self.prep_restart_at = None;
        self.prep_restart_due = false;
        self.prep_restart_canceled = false;
        self.pe_revoked = false;
        self.pe_restarting = false;
        self.pe_logs_keep.clear();
        self.pe_setup = None;
        // 桌面 + 当前系统盘：准备独立 PE → 重启续跑；
        // PE 桌面态：直接写入选中分区（不需要重启进另一个 PE）。
        if self.prepare_mode() {
            self.start_pe_setup();
        } else if self.ctx == Ctx::PeFresh {
            self.start_pe_direct_deploy();
        }
    }

    /// 开始真实部署准备（准备 PE → 写负载/任务 → 注册一次性引导）。
    pub fn start_pe_setup(&mut self) {
        if self.pe_cancel_pending {
            return;
        }
        if self.qa_sim {
            self.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
                phase: 9,
                msg: "QA 模拟环境：不会执行真实部署".into(),
                err: Some("QA 模拟环境：不会执行真实部署".into()),
                ..Default::default()
            })));
            return;
        }
        if let Some(h) = self.pe_setup_worker.take() {
            if !h.is_finished() {
                self.pe_setup_worker = Some(h);
                return;
            }
            let _ = h.join();
        }
        self.pe_setup_cancel = None;
        if let Some(s) = &self.pe_setup {
            if let Ok(g) = s.lock() {
                if g.phase < 9 {
                    return; // 进行中或已就绪
                }
            }
        }
        self.prep_restart_at = None;
        self.prep_restart_due = false;
        self.prep_restart_canceled = false;
        let job = match self.build_setup_job() {
            Ok(j) => j,
            Err(e) => {
                self.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
                    phase: 9,
                    msg: e.clone(),
                    verify: "—".into(),
                    err: Some(e),
                    ..Default::default()
                })));
                return;
            }
        };
        let target_text = format!(
            "磁盘 {} · {} · {}",
            job.target_disk,
            job.target_vol,
            if job.format_partition {
                "格式化"
            } else {
                "不格式化"
            }
        );
        let shared = std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
            phase: 0,
            msg: "检查目标与存储…".into(),
            verify: "进行中".into(),
            storage: format!("{}:", job.store),
            boot_storage: format!("{}:", job.boot_store),
            target: target_text,
            ..Default::default()
        }));
        self.pe_setup = Some(shared.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.pe_setup_cancel = Some(cancel.clone());
        self.pe_setup_worker = Some(std::thread::spawn(move || {
            run_pe_setup(job, shared, cancel);
        }));
    }

    /// 撤销 PE 引导：卸载已注册引导项（如有）+ 清理存储分区负载（保留 logs）；
    /// 累积日志保留（追加两条当步日志），置 `pe_revoked = true`。幂等。
    pub fn cancel_pe_setup(&mut self) {
        if self.pe_cancel_pending {
            return;
        }
        // 后台线程还在跑时不能只清 UI：先发取消令牌，等 tick(10) 确认 worker 已结束后再做 BCD/负载清理。
        if self
            .pe_setup_worker
            .as_ref()
            .is_some_and(|h| !h.is_finished())
        {
            if let Some(c) = &self.pe_setup_cancel {
                c.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            self.pe_cancel_pending = true;
            self.prep_restart_at = None;
            self.prep_restart_due = false;
            if let Some(s) = &self.pe_setup {
                if let Ok(mut g) = s.lock() {
                    g.msg = "正在停止后台准备任务，完成后自动撤销…".into();
                }
            }
            return;
        }
        self.finish_cancel_pe_setup();
    }

    /// worker 确认退出后的真正撤销清理（只由 cancel/tick 调用）。
    pub(super) fn finish_cancel_pe_setup(&mut self) {
        if let Some(h) = self.pe_setup_worker.take() {
            let _ = h.join();
        }
        self.pe_setup_cancel = None;
        self.pe_cancel_pending = false;
        if self.pe_revoked && self.pe_setup.is_none() {
            return;
        }
        let arc = self.pe_setup.clone();
        let (guid, rd, store, boot_store, mut logs) =
            match arc.as_ref().and_then(|a| a.lock().ok().map(|g| g.clone())) {
                Some(g) => (
                    g.guid.clone(),
                    g.rd_guid.clone(),
                    g.storage.chars().next(),
                    g.boot_storage.chars().next(),
                    g.log.clone(),
                ),
                None => {
                    let t = palingenesis_core::deploy::find_task().map(|(_, _, t)| t);
                    let store = t
                        .as_ref()
                        .and_then(|t| t.storage_vol.chars().next())
                        .filter(|c| *c != '—');
                    let boot_store = t
                        .as_ref()
                        .and_then(|t| t.boot_vol.chars().next())
                        .filter(|c| c.is_ascii_alphabetic());
                    let guid = t.as_ref().map(|t| t.bcd_guid.clone()).unwrap_or_default();
                    (
                        guid,
                        String::new(),
                        store,
                        boot_store,
                        self.pe_logs_keep.clone(),
                    )
                }
            };
        if logs.is_empty() {
            logs = self.pe_logs_keep.clone();
        }
        let uefi = self.firmware_kind() == Some(palingenesis_core::hw::FirmKind::Uefi);
        // 原始工具输出只进本机日志，不污染第 5 步规范化日志
        let mut raw_log = |s: &str| {
            for line in s.lines() {
                if !line.trim().is_empty() {
                    palingenesis_core::log::info("prepare", line);
                }
            }
        };
        if !guid.is_empty() {
            palingenesis_core::peboot::uninstall_entry(&guid, &rd, uefi, &mut raw_log);
        }
        if let Some(c) = store {
            palingenesis_core::deploy::remove_payload(c, &mut raw_log);
        }
        if let Some(b) = boot_store.filter(|b| Some(*b) != store) {
            palingenesis_core::deploy::remove_boot_payload(b, &mut raw_log);
        }
        let push_unique = |logs: &mut Vec<String>, line: String| {
            if !line.is_empty() && !logs.iter().any(|s| s == &line) {
                logs.push(line);
            }
        };
        if !guid.is_empty() {
            let rd_text = if rd.is_empty() {
                "私有 ramdisk 对象".to_string()
            } else {
                rd
            };
            push_unique(
                &mut logs,
                format!("uninstall_entry — 删除 {guid}，恢复 {rd_text} 与 bootsequence"),
            );
        }
        let root = match store {
            Some(c) => format!("{c}:\\Palingenesis"),
            None => "—".to_string(),
        };
        let boot_root = match boot_store {
            Some(c) => format!("{c}:\\Palingenesis\\boot"),
            None => "—".to_string(),
        };
        push_unique(
            &mut logs,
            format!("remove_payload — 清除 {root}\\ 负载与 {boot_root} 引导负载，保留 logs"),
        );
        self.pe_logs_keep = logs;
        self.pe_setup = None;
        self.prep_restart_at = None;
        self.prep_restart_due = false;
        self.prep_restart_canceled = false;
        self.pe_revoked = true;
        self.pe_restarting = false;
    }
}
