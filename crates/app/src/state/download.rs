//! AppState 的下载相关方法（由 state.rs 的 impl 拆出，P3 结构整理）。
//! 只含状态转换与队列/退役清理；aria2 进程生命周期仍在 core::dl。

use super::*;

impl AppState {
    /// 开始页下载的实时快照（拿不到锁返回 None）。
    pub fn st_dl_snap(&self) -> Option<DlLive> {
        self.st_dl_live
            .as_ref()
            .and_then(|l| l.lock().ok().map(|g| g.clone()))
    }

    /// 让当前选中的 PE 版本开始一次真实下载（从头开始）。
    /// 没有直链的版本直接返回；按钮本身也已禁用，绝不生成假进度。
    pub(super) fn st_dl_begin(&mut self) {
        let v = self.pe_sel();
        if v.url.is_empty() {
            return;
        }
        let dir = palingenesis_core::images::pe_root();
        let conn = self.dl_conn.clamp(1, 16);
        let mut job = palingenesis_core::dl::Job::new(&v.url, &dir);
        job.name = Some(v.file.to_string());
        job.connections = conn;
        job.split = conn;
        self.st_dl = Some(Prog { pct: 0.0, done: false });
        self.st_dl_live = Some(std::sync::Arc::new(std::sync::Mutex::new(DlLive::default())));
        self.st_dl_job = Some(job);
        self.st_dl_sha = v.sha256.to_string();
        self.st_dl_verified = None;
        self.st_dl_err = None;
        self.st_paused = false;
        self.st_err = 0;
        self.st_dl_worker = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.st_dl_queue_worker();
    }

    /// 把当前任务交给主循环派发一条 aria2 线程（已有线程在跑则跳过）。
    pub(super) fn st_dl_queue_worker(&mut self) {
        if self.st_dl_worker.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let Some(job) = self.st_dl_job.clone() else {
            return;
        };
        let name = job.name.clone().unwrap_or_default();
        self.st_dl_cancel = Some(palingenesis_core::dl::Cancel::new());
        self.st_dl_pid = Some(std::sync::Arc::new(
            std::sync::atomic::AtomicU32::new(0),
        ));
        self.st_dl_req = Some(DlReq {
            url: job.url,
            dir: job.dir,
            name,
            sha256: self.st_dl_sha.clone(),
            conn: job.connections,
        });
    }

    /// 停掉当前 aria2（暂停/取消/换版本）；已下载数据与 .aria2 控制文件保留，可续传。
    pub(super) fn st_dl_stop(&mut self) {
        if let Some(c) = self.st_dl_cancel.take() {
            c.cancel();
        }
        self.st_dl_req = None;
    }

    /// 等开始页下载 worker 真正退出：取消后最多等 ~2s，仍未退则 taskkill PID 兜底再等。
    pub(super) fn wait_st_dl_worker(&mut self) {
        use std::sync::atomic::Ordering;
        let wf = self.st_dl_worker.clone();
        if !wait_until(|| !wf.load(Ordering::SeqCst), DL_WORKER_WAIT) {
            if let Some(p) = &self.st_dl_pid {
                taskkill_pid(p.load(Ordering::SeqCst));
            }
            let _ = wait_until(|| !wf.load(Ordering::SeqCst), DL_WORKER_WAIT);
        }
    }

    /// 停止并移出与 target 同一落盘路径的下载队列任务（重新下载前腾空文件）。
    /// 返回 false = 旧 worker 超时仍未退出，调用方不应继续删文件。
    pub(super) fn stop_queue_tasks_for(&mut self, target: &std::path::Path) -> bool {
        use std::sync::atomic::Ordering;
        let target_s = target.to_string_lossy().to_ascii_lowercase();
        let mut matched: Vec<usize> = Vec::new();
        for (i, t) in self.dl_queue.iter().enumerate() {
            if let Some(v) = mock::DL_SYSTEMS
                .get(t.sys)
                .and_then(|s| s.versions.get(t.pick))
            {
                let p = std::path::Path::new(&self.task_dir(t.sys, t.pick)).join(v.file);
                if p.to_string_lossy().to_ascii_lowercase() == target_s {
                    matched.push(i);
                }
            }
        }
        if matched.is_empty() {
            return true;
        }
        for &i in &matched {
            if let Some(c) = &self.dl_queue[i].cancel {
                c.cancel();
            }
        }
        let workers: Vec<_> = matched
            .iter()
            .map(|&i| self.dl_queue[i].worker.clone())
            .collect();
        let pids: Vec<_> = matched
            .iter()
            .filter_map(|&i| self.dl_queue[i].pid.clone())
            .collect();
        let idle = || {
            workers
                .iter()
                .all(|w| w.as_ref().is_none_or(|w| !w.load(Ordering::SeqCst)))
                && pids.iter().all(|p| p.load(Ordering::SeqCst) == 0)
        };
        let mut exited = wait_until(idle, DL_WORKER_WAIT);
        if !exited {
            for p in &pids {
                taskkill_pid(p.load(Ordering::SeqCst));
            }
            exited = wait_until(idle, DL_WORKER_WAIT);
        }
        // 无论是否超时都先移出记录（之后即使旧 worker 迟到也只会写它自己的旧 live）。
        for &i in matched.iter().rev() {
            self.dl_queue.remove(i);
        }
        self.after_list_change();
        exited
    }

    /// 等同一目标路径的「退役清理」条目也真正退出，并移除它们（之后由本次重新下载负责删）。
    pub(super) fn wait_retiring_for(&mut self, target: &std::path::Path) -> bool {
        use std::sync::atomic::Ordering;
        let ts = target.to_string_lossy().to_ascii_lowercase();
        let same = |r: &DlRetire| {
            std::path::Path::new(&r.dir)
                .join(&r.name)
                .to_string_lossy()
                .to_ascii_lowercase()
                == ts
        };
        let idle = || {
            self.dl_retiring
                .iter()
                .filter(|r| same(r))
                .all(|r| {
                    r.pid.load(Ordering::SeqCst) == 0
                        && r.worker
                            .as_ref()
                            .is_none_or(|w| !w.load(Ordering::SeqCst))
                })
        };
        let ok = wait_until(idle, std::time::Duration::from_secs(5));
        if ok {
            self.dl_retiring.retain(|r| !same(r));
        }
        ok
    }

    /// 「重新下载」：停旧任务 → 删目标文件 + .aria2 → 清空验证状态 → 真正重新开始下载。
    /// 删除失败返回可读错误（调用方负责展示），绝不静默当成已清空。
    pub(super) fn redownload_pe(&mut self) -> Result<(), String> {
        let v = self.pe_sel();
        if v.url.is_empty() {
            return Err("这个版本没有下载直链，无法重新下载".into());
        }
        let target = std::path::PathBuf::from(&v.path);
        // 旧任务先停：开始页当前下载 + 下载列表 / 退役清理里指向同一文件的条目。
        self.st_dl_stop();
        self.wait_st_dl_worker();
        if !self.stop_queue_tasks_for(&target) {
            return Err("旧下载任务尚未退出，请稍后重试".into());
        }
        if !self.wait_retiring_for(&target) {
            return Err("旧下载任务仍在收尾，请稍后重试".into());
        }
        palingenesis_core::dl::remove_download_files(&target)?;
        // 清空验证 / 错误 / 写入状态，回到第 1 步。
        self.st_step = 1;
        self.st_dl = None;
        self.st_dl_live = None;
        self.st_dl_job = None;
        self.st_dl_sha.clear();
        self.st_dl_verified = None;
        self.st_dl_err = None;
        self.st_wr = None;
        self.st_err = 0;
        self.st_ok = false;
        self.st_paused = false;
        self.st_ver_open = false;
        self.st_ver_pending = None;
        self.st_exited = false;
        // 真正重新开始（重建 live / cancel / sha 并排队新 worker；目标文件已不存在）。
        self.st_dl_begin();
        if self.st_dl.as_ref().map(|p| p.done).unwrap_or(true) {
            return Err("无法开始新的下载任务".into());
        }
        Ok(())
    }

}
