//! AppState 的 PE 获取（第 3 步）方法（由 state.rs 的 impl 拆出，P3 结构整理）。

use super::*;

impl AppState {
    // ===== 第 3 步 PE 获取：读取辅助（CONTRACT §2.3）=====

    pub fn peget_ready(&self) -> bool {
        self.peget.phase == PeGetPhase::Ready && self.peget.chosen.is_some()
    }

    pub fn peget_can_continue(&self) -> bool {
        self.peget_ready()
    }

    pub fn peget_auto_secs(&self) -> Option<u32> {
        if self.peget.phase != PeGetPhase::Ready {
            return None;
        }
        self.peget.auto_at.map(|t| {
            let d = t.saturating_duration_since(std::time::Instant::now());
            let s = d.as_secs() as u32 + u32::from(d.subsec_millis() > 0);
            s.min(PEGET_COUNTDOWN_SECS)
        })
    }

    pub fn peget_progress_meta(&self) -> String {
        if self.peget.phase == PeGetPhase::Verifying {
            return String::new();
        }
        if self.peget.phase != PeGetPhase::Downloading {
            return String::new();
        }
        let mut s = String::new();
        if self.peget.done_bytes > 0 || self.peget.total_bytes > 0 {
            if self.peget.total_bytes > 0 {
                s = format!(
                    "{} / {}",
                    bytes_text(self.peget.done_bytes),
                    bytes_text(self.peget.total_bytes)
                );
            } else {
                s = bytes_text(self.peget.done_bytes);
            }
        }
        if self.peget.speed_bps > 0 {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&format!("{}/s", bytes_text(self.peget.speed_bps)));
        }
        if !self.peget.eta.is_empty() {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&format!("剩余 {}", self.peget.eta));
        }
        s
    }

    pub fn peget_size_text(&self) -> String {
        if let Some(c) = &self.peget.chosen {
            return bytes_text(c.size);
        }
        if self.peget.total_bytes > 0 {
            return bytes_text(self.peget.total_bytes);
        }
        let path = format!("{}FirPE-V1.9.3.iso", palingenesis_core::images::pe_root());
        std::fs::metadata(&path)
            .map(|m| bytes_text(m.len()))
            .unwrap_or_default()
    }

    pub fn peget_name(&self) -> Option<String> {
        self.peget.chosen.as_ref().map(pe_display_name)
    }

    #[allow(dead_code)]
    pub fn peget_source_label(&self) -> &'static str {
        match self.peget.source {
            PeSource::Server => "服务器下载 · 已校验",
            PeSource::Folder => "软件 PE 文件夹",
            PeSource::Local => "用户选择的本地镜像",
            PeSource::None => "",
        }
    }

    #[allow(dead_code)]
    pub fn peget_detail_meta(&self) -> String {
        let Some(c) = &self.peget.chosen else {
            return String::new();
        };
        match self.peget.source {
            PeSource::Folder => c.path_text(),
            _ => format!("{} · 已校验", bytes_text(c.size)),
        }
    }

    pub fn peget_has_detected(&self) -> bool {
        self.peget.phase == PeGetPhase::Fail && !self.peget.scan.is_empty()
    }

    #[allow(dead_code)]
    pub fn peget_detected_line(&self) -> String {
        let n = self.peget.scan.len();
        if n == 0 {
            String::new()
        } else if n == 1 {
            format!("检测到 {}，校验通过", self.peget.scan[0].file_name)
        } else {
            format!("检测到 {n} 个可用 PE")
        }
    }

    pub fn peget_needs_tick(&self) -> bool {
        matches!(
            self.peget.phase,
            PeGetPhase::Checking
                | PeGetPhase::Downloading
                | PeGetPhase::Verifying
                | PeGetPhase::LocalChecking
        ) || self.peget.scan_pending
            || self.peget.phase == PeGetPhase::Fail
            || self.peget_busy.load(std::sync::atomic::Ordering::SeqCst)
            || self.peget_bg.is_some()
            || (self.peget.phase == PeGetPhase::Ready && self.peget.auto_at.is_some())
    }

    #[allow(dead_code)]
    pub fn peget_auto_at(&self) -> Option<std::time::Instant> {
        self.peget.auto_at
    }

    /// 第 4 步确认页 PE 来源：`<名称> · 已校验`；无则 "—"。
    pub fn pe_source_text(&self) -> String {
        match &self.peget.chosen {
            Some(c) => format!("{} · 已校验", pe_display_name(c)),
            None => "—".to_string(),
        }
    }

    // ===== 第 3 步 PE 获取：环境检查 / 后台下载 / 扫描 / 手选本地校验 =====

    /// 只读环境检查：管理员、bcdedit、目标分区、hw、ESP、磁盘签名、存储分区与空间。
    pub(super) fn peget_preflight(&self) -> Result<(), String> {
        if !palingenesis_core::is_admin() {
            return Err("需要管理员权限：请右键 palingenesis.exe →「以管理员身份运行」".into());
        }
        if !std::path::Path::new(&palingenesis_core::system32("bcdedit.exe")).is_file() {
            return Err("系统里找不到 bcdedit.exe（不是标准 Windows？）".into());
        }
        let p = self.target().ok_or("没有选中目标分区")?;
        let hw = self.hw.as_ref().ok_or("还没读到磁盘信息")?;
        let disk = hw
            .disks
            .iter()
            .find(|d| d.index == p.disk_index)
            .ok_or("找不到目标磁盘")?;
        let uefi = self.firmware_kind() == Some(palingenesis_core::hw::FirmKind::Uefi);
        let has_esp = disk
            .parts
            .iter()
            .any(|x| matches!(x.kind, palingenesis_core::hw::PartKind::Esp));
        if uefi && !has_esp {
            return Err("目标磁盘没有 EFI 分区（UEFI 启动需要 ESP）".into());
        }
        palingenesis_core::hw::disk_signature(p.disk_index).ok_or("读不到目标磁盘签名")?;
        let store = pick_store_part(&self.parts, p)
            .ok_or("没有可用的 PE 存储分区：需要非目标、≥4 GB、未加密的 NTFS/exFAT 普通分区")?;
        let store_c = store.letter.ok_or("存储分区没有盘符")?;
        if let Some(img) = self.selected_source() {
            let prefix = format!("{}:", store_c.to_ascii_lowercase());
            if !img.path.to_ascii_lowercase().starts_with(&prefix) {
                let need = std::fs::metadata(&img.path).map(|m| m.len()).unwrap_or(0);
                if need > 0 && store.free_bytes.unwrap_or(0) < need + 1_500_000_000 {
                    return Err("存储分区空间不足以复制系统镜像".into());
                }
            }
        }
        Ok(())
    }

    /// 取消第 3 步后台任务（下载保留 `.aria2` 可续传）；旧线程结果丢弃。
    pub fn peget_cancel_bg(&mut self) {
        self.peget_gen = self.peget_gen.wrapping_add(1);
        if let Some(c) = self.peget_cancel.take() {
            c.cancel();
        }
        self.peget_bg = None;
        self.peget_bg_done = None;
        self.peget_busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.peget.scan_pending = false;
    }

    /// 进入第 3 步：清空状态 → 只读环境检查 → 复用已下载 FirPE，否则开始下载。
    pub fn peget_begin(&mut self) {
        self.peget_begin_inner(false);
    }

    fn peget_begin_inner(&mut self, skip_existing_reuse: bool) {
        self.peget_cancel_bg();
        self.peget_dir_sig = 0;
        self.peget_watch_sig = 0;
        self.peget_watch_hits = 0;
        self.peget = PeGetState {
            phase: PeGetPhase::Checking,
            ..Default::default()
        };
        self.peget.logs.push("开始检查安装环境".into());
        if let Err(e) = self.peget_preflight() {
            self.peget.phase = PeGetPhase::PreflightFail;
            self.peget.err_kind = PeGetErr::Preflight;
            self.peget.error = e.clone();
            self.peget.reason = e;
            return;
        }
        self.peget.logs.push("安装环境检查通过".into());
        if !skip_existing_reuse {
            if let Some(path) = self.peget_existing_firpe() {
                self.peget
                    .logs
                    .push(format!("检测到已下载的 FirPE，复用：{path}"));
                self.peget_check_candidate(Some(path), PeSource::Folder);
                return;
            }
        }
        self.peget_start_download();
    }

    /// 第 3 步进入时查“已有 FirPE”：当前 exe 的 PE 目录优先，其次镜像下载页的完成记录
    /// （旧解压副本的完成记录也复用，避免为了换目录再下一份 1.1 GB）。只返回完整文件；
    /// `.aria2` 还在的半成品不碰，留给下载流程真正续传。
    pub(super) fn peget_existing_firpe(&self) -> Option<String> {
        let (file, _) = peget_firpe()?;
        let current = format!("{}{}", palingenesis_core::images::pe_root(), file);
        let complete = |p: &std::path::Path| {
            p.is_file()
                && !std::path::PathBuf::from(format!("{}.aria2", p.display())).exists()
                && !std::path::PathBuf::from(format!("{}.curldl", p.display())).exists()
        };
        let cur = std::path::Path::new(&current);
        if complete(cur) {
            return Some(current);
        }
        for t in self.dl_queue.iter().rev() {
            if !t.done {
                continue;
            }
            let Some(v) = mock::DL_SYSTEMS
                .get(t.sys)
                .and_then(|s| s.versions.get(t.pick))
            else {
                continue;
            };
            if v.file != file {
                continue;
            }
            let p = std::path::Path::new(&t.dir).join(v.file);
            if complete(&p) {
                return Some(p.to_string_lossy().to_string());
            }
        }
        None
    }

    /// 重试 / 重新下载：Verify 失败先删坏文件（其它保留半成品续传），再重走检查 → 下载。
    pub(super) fn peget_retry(&mut self) {
        // 自动复用的已下载 FirPE 若校验失败，点「重新下载」后不能再复用同一个坏文件。
        let skip_existing_reuse =
            self.peget.phase == PeGetPhase::LocalBad && self.peget.source == PeSource::Folder;
        self.peget_cancel_bg();
        if self.peget.phase == PeGetPhase::Fail && self.peget.err_kind == PeGetErr::Verify {
            if let Some(f) = peget_firpe() {
                let root = palingenesis_core::images::pe_root();
                let _ = std::fs::remove_file(format!("{root}{}", f.0));
                let _ = std::fs::remove_file(format!("{root}{}.aria2", f.0));
                let _ = std::fs::remove_file(format!("{root}{}.curldl", f.0));
            }
        }
        self.peget_begin_inner(skip_existing_reuse);
    }

    pub(super) fn peget_start_download(&mut self) {
        let Some((file, url)) = peget_firpe() else {
            self.peget.phase = PeGetPhase::Fail;
            self.peget.err_kind = PeGetErr::Server;
            self.peget.error = "下载失败：服务器暂时不可用".into();
            self.peget.reason = "服务器暂时不可用".into();
            return;
        };
        self.peget.phase = PeGetPhase::Downloading;
        self.peget.err_kind = PeGetErr::None;
        self.peget.error.clear();
        self.peget.reason.clear();
        self.peget.chosen = None;
        self.peget.source = PeSource::None;
        self.peget.scan.clear();
        self.peget.scan_rejected.clear();
        self.peget.choices.clear();
        self.peget.choice_sel = None;
        self.peget.pct = 0.0;
        self.peget.done_bytes = 0;
        self.peget.total_bytes = 0;
        self.peget.speed_bps = 0;
        self.peget.eta.clear();
        self.peget.auto_at = None;
        self.peget.logs.push(format!("开始下载 FirPE 1.9.3：{url}"));

        let shared = std::sync::Arc::new(std::sync::Mutex::new(self.peget.clone()));
        let cancel = palingenesis_core::dl::Cancel::new();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        self.peget_busy = busy.clone();
        self.peget_cancel = Some(cancel.clone());
        self.peget_bg = Some(shared.clone());
        self.peget_bg_done = Some(done.clone());
        std::thread::spawn(move || {
            peget_download_worker(shared, cancel, done, busy, file, url);
        });
    }

    /// 失败后后台重新扫描 `<exe>\PE\`（PeGetChoose 在 scan 为空时用）。
    pub(super) fn peget_start_scan(&mut self) {
        self.peget_cancel_bg();
        // 记录触发本次扫描时的目录签名；扫描结果出来后 watcher 以它为基线。
        self.peget_dir_sig =
            palingenesis_core::images::dir_signature(&palingenesis_core::images::pe_root());
        self.peget_watch_sig = 0;
        self.peget_watch_hits = 0;
        self.peget.scan_pending = true;
        let shared = std::sync::Arc::new(std::sync::Mutex::new(self.peget.clone()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        self.peget_busy = busy.clone();
        self.peget_bg = Some(shared.clone());
        self.peget_bg_done = Some(done.clone());
        std::thread::spawn(move || {
            let root = palingenesis_core::images::pe_root();
            let scan = palingenesis_core::peboot::scan_pe_dir(std::path::Path::new(&root));
            if let Ok(mut g) = shared.lock() {
                if g.phase != PeGetPhase::Fail {
                    g.phase = PeGetPhase::Fail;
                }
                if g.error.is_empty() {
                    g.error = "下载失败：服务器暂时不可用".into();
                    g.reason = "服务器暂时不可用".into();
                }
                peget_apply_scan(&mut g, scan);
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            busy.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }

    /// 第 3 步失败页常驻监测 `<exe>\PE\`：用户把 PE 复制回来后，目录签名连续两次
    /// 一致（复制完成）就自动重扫并更新失败页下的候选，但不自动选定或进入下一步。
    pub(super) fn watch_peget_folder(&mut self) -> bool {
        if self.peget.phase != PeGetPhase::Fail
            || self.peget.scan_pending
            || self.peget_bg.is_some()
        {
            return false;
        }
        let sig = palingenesis_core::images::dir_signature(&palingenesis_core::images::pe_root());
        if peget_watch_step(
            &mut self.peget_dir_sig,
            &mut self.peget_watch_sig,
            &mut self.peget_watch_hits,
            sig,
        ) {
            self.peget_start_scan();
            return true;
        }
        false
    }

    /// 手选本地 PE 镜像结果（None / 空 = 用户取消，不改状态）。
    pub fn peget_accept_local_pick(&mut self, path: Option<String>) {
        self.peget_check_candidate(path, PeSource::Local);
    }

    /// 后台校验一个候选 PE。source 决定成功后的来源标签：手选 = Local，复用已下载 = Folder。
    fn peget_check_candidate(&mut self, path: Option<String>, source: PeSource) {
        let Some(path) = path.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
            return;
        };
        self.peget_cancel_bg();
        self.peget = PeGetState {
            phase: PeGetPhase::LocalChecking,
            bad_path: path.clone(),
            ..Default::default()
        };
        if source == PeSource::Folder {
            self.peget
                .logs
                .push("校验已下载的 FirPE（复用，不重新下载）".into());
        } else {
            self.peget.logs.push("用户选择本地 PE 镜像".into());
        }
        self.peget.logs.push(format!("校验：{path}"));
        let shared = std::sync::Arc::new(std::sync::Mutex::new(self.peget.clone()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        self.peget_busy = busy.clone();
        self.peget_bg = Some(shared.clone());
        self.peget_bg_done = Some(done.clone());
        std::thread::spawn(move || {
            let res = palingenesis_core::peboot::validate_pe_candidate(std::path::Path::new(&path));
            if let Ok(mut g) = shared.lock() {
                match res {
                    Ok(c) => {
                        g.phase = PeGetPhase::Ready;
                        g.err_kind = PeGetErr::None;
                        g.error.clear();
                        g.reason.clear();
                        g.chosen = Some(c);
                        g.source = source;
                        g.pct = 100.0;
                        g.done_bytes = g.chosen.as_ref().map(|c| c.size).unwrap_or(0);
                        g.total_bytes = g.done_bytes;
                        g.auto_at = Some(
                            std::time::Instant::now()
                                + std::time::Duration::from_secs(PEGET_COUNTDOWN_SECS as u64),
                        );
                        g.logs.push("校验通过，PE 已就绪".into());
                    }
                    Err(r) => {
                        g.phase = PeGetPhase::LocalBad;
                        g.err_kind = PeGetErr::LocalBad;
                        let no64 = matches!(
                            r,
                            palingenesis_core::peboot::PeReject::NotX64(_)
                                | palingenesis_core::peboot::PeReject::UnsupportedName
                        );
                        let reason = r.reason();
                        if no64 {
                            g.logs
                                .push("校验失败：只有 32 位镜像，没有 64 位启动镜像".into());
                            g.error = "所选文件里没有 64 位可启动镜像".to_string();
                            g.reason = "没有 64 位可启动镜像".to_string();
                        } else {
                            g.logs.push(format!("校验失败：{reason}"));
                            g.error = format!("所选文件不是可用的 PE：{reason}");
                            g.reason = reason;
                        }
                        g.chosen = None;
                        g.source = source;
                        g.auto_at = None;
                    }
                }
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            busy.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }
}

/// 目录签名稳定两次后才触发重扫：第一次只是把候选签名记下（复制可能还在进行）。
pub(super) fn peget_watch_step(
    dir_sig: &mut u64,
    watch_sig: &mut u64,
    hits: &mut u8,
    sig: u64,
) -> bool {
    if *dir_sig == 0 {
        *dir_sig = sig;
        *watch_sig = 0;
        *hits = 0;
        return false;
    }
    if sig == *dir_sig {
        *watch_sig = 0;
        *hits = 0;
        return false;
    }
    if sig == *watch_sig {
        *hits = hits.saturating_add(1);
        if *hits >= 2 {
            *watch_sig = 0;
            *hits = 0;
            return true;
        }
    } else {
        *watch_sig = sig;
        *hits = 1;
    }
    false
}
