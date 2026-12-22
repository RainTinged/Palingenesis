//! AppState 的镜像/PE 版本选择、缓存与 preflight 方法（由 state.rs 的 impl 拆出，P3 结构整理）。

use super::*;

impl AppState {
    /// 当前选中的镜像条目（读不了 / 哈希不匹配的不算）。
    pub fn selected_source(&self) -> Option<&ImageSource> {
        let s = self.images.as_ref()?.get(self.img_sel).filter(|s| s.ok())?;
        if self.hash_of_path(&s.path) == Some(false) {
            return None;
        }
        Some(s)
    }

    /// 某个镜像路径的 SHA-256 状态：Some(true)=与官方哈希一致，Some(false)=不一致，
    /// None=没有官方哈希或还没校验（本地扫描到的镜像通常走 None）。
    pub(super) fn dl_hash_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.exe_dir.hash(&mut h);
        self.dl_save_dir.hash(&mut h);
        for t in &self.dl_queue {
            t.sys.hash(&mut h);
            t.pick.hash(&mut h);
            t.dir.hash(&mut h);
            t.done.hash(&mut h);
            t.verified.hash(&mut h);
        }
        h.finish()
    }

    pub fn hash_of_path(&self, path: &str) -> Option<bool> {
        let key = self.dl_hash_key();
        let low = path.to_ascii_lowercase();
        {
            let cache = self.hash_cache.borrow();
            if let Some((k, m)) = cache.as_ref() {
                if *k == key {
                    return m.get(&low).copied().flatten();
                }
            }
        }
        let mut m: std::collections::HashMap<String, Option<bool>> =
            std::collections::HashMap::new();
        for t in &self.dl_queue {
            if !t.done {
                continue;
            }
            let Some(v) = mock::DL_SYSTEMS
                .get(t.sys)
                .and_then(|s| s.versions.get(t.pick))
            else {
                continue;
            };
            let p = std::path::Path::new(&self.task_dir(t.sys, t.pick)).join(v.file);
            m.entry(p.to_string_lossy().to_ascii_lowercase())
                .or_insert(t.verified);
        }
        let out = m.get(&low).copied().flatten();
        *self.hash_cache.borrow_mut() = Some((key, m));
        out
    }

    /// 第 1 步视图模型的缓存键：覆盖镜像内容、固件、下载校验状态与显示用 exe_dir。
    pub(super) fn img_rows_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.exe_dir.hash(&mut h);
        let fw = match self.hw.as_ref().and_then(|x| x.firmware.kind) {
            Some(palingenesis_core::hw::FirmKind::Uefi) => 1u8,
            Some(palingenesis_core::hw::FirmKind::Bios) => 2u8,
            None => 0u8,
        };
        fw.hash(&mut h);
        match &self.images {
            None => 0u8.hash(&mut h),
            Some(list) => {
                1u8.hash(&mut h);
                list.len().hash(&mut h);
                for s in list.iter() {
                    s.file_name.hash(&mut h);
                    s.path.hash(&mut h);
                    s.file_bytes.hash(&mut h);
                    s.manual.hash(&mut h);
                    s.os_family.hash(&mut h);
                    s.os_label.hash(&mut h);
                    s.error.hash(&mut h);
                    s.images.len().hash(&mut h);
                    for im in &s.images {
                        im.bytes.hash(&mut h);
                    }
                }
            }
        }
        self.dl_save_dir.hash(&mut h);
        for t in &self.dl_queue {
            t.sys.hash(&mut h);
            t.pick.hash(&mut h);
            t.dir.hash(&mut h);
            t.done.hash(&mut h);
            t.verified.hash(&mut h);
        }
        h.finish()
    }

    /// 第 1 步镜像列表行视图：输入不变时直接复用缓存，不再每帧 clone 字符串/重查下载队列。
    pub fn img_rows(&self) -> Rc<Vec<ImgRowView>> {
        let key = self.img_rows_key();
        if let Some((k, rows)) = self.img_rows_cache.borrow().as_ref() {
            if *k == key {
                return rows.clone();
            }
        }
        let rows = Rc::new(self.build_img_rows());
        *self.img_rows_cache.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    pub(super) fn build_img_rows(&self) -> Vec<ImgRowView> {
        let Some(list) = &self.images else {
            return Vec::new();
        };
        let legacy_fw = self
            .hw
            .as_ref()
            .and_then(|h| h.firmware.kind)
            .map(|k| k == palingenesis_core::hw::FirmKind::Bios)
            .unwrap_or(false);
        let mut views: Vec<ImgRowView> = Vec::new();
        for (i, s) in list.iter().enumerate() {
            // 同名 + 同大小 = 同一份文件的副本：只留一行，记数量
            if let Some(v) = views
                .iter_mut()
                .find(|v| v.bytes == s.file_bytes && v.name.eq_ignore_ascii_case(&s.file_name))
            {
                v.dup += 1;
                continue;
            }
            let hash = self.hash_of_path(&s.path);
            views.push(ImgRowView {
                name: s.file_name.clone(),
                path: crate::screens::display_dir(&s.path, &self.exe_dir).unwrap_or_default(),
                size: crate::screens::file_size_text(s.file_bytes),
                editions: s.images.len(),
                broken: s.error.clone().or_else(|| {
                    if hash == Some(false) {
                        Some("SHA-256 与官方哈希不一致，文件可能损坏".to_string())
                    } else {
                        None
                    }
                }),
                manual: s.manual,
                hash,
                os_label: s.os_label.clone(),
                need_uefi: s.os_family == Some(11) && legacy_fw,
                src_index: i,
                bytes: s.file_bytes,
                dup: 0,
            });
        }
        views
    }

    /// 当前选中的版本（WIM 里的第 N 个 image）。
    pub fn selected_image(&self) -> Option<&palingenesis_core::wim::WimImage> {
        self.selected_source()?.images.get(self.edition)
    }

    /// 默认选「专业版」（没有就第一项），并复位版本列表滚动。
    #[allow(dead_code)]
    pub fn select_default_edition(&mut self) {
        let images = self
            .selected_source()
            .map(|s| s.images.as_slice())
            .unwrap_or(&[]);
        let idx = default_edition_index(images);
        let key = images.get(idx).map(wim_edition_key);
        self.edition = idx;
        self.edition_key = key;
        self.ed_list.scroll = 0;
    }

    /// 以稳定身份重新选中当前镜像的 Windows 版本：同一 EditionID / 名称还在就保留
    /// （并同步新下标）；原版本确实不存在才回退到默认版本并提示。
    /// 返回 true = 发生了回退。
    pub fn restore_edition(&mut self) -> bool {
        let Some(src) = self.selected_source() else {
            self.edition = 0;
            self.edition_key = None;
            return false;
        };
        // 版本列表很小（通常 < 10 项）；克隆后避免同时借用 self 与修改 self。
        let images = src.images.clone();
        let want = self.edition_key.clone();
        let (idx, fell_back) = resolve_edition(&images, want.as_deref());
        self.edition = idx;
        self.edition_key = images.get(idx).map(wim_edition_key);
        if fell_back {
            let new_name = images
                .get(idx)
                .map(|im| {
                    im.display_name
                        .clone()
                        .or_else(|| im.name.clone())
                        .unwrap_or_else(|| format!("镜像 {}", im.index))
                })
                .unwrap_or_default();
            let old = want.as_deref().map(edition_key_label).unwrap_or("?");
            self.push_img_notice(format!(
                "原选择的版本「{old}」在当前镜像中不存在，已回退到「{new_name}」。"
            ));
        }
        fell_back
    }

    /// 往第 1 步提示条追加一句话（保留本轮扫描已产生的其他提示）。
    pub(super) fn push_img_notice(&mut self, msg: String) {
        if msg.is_empty() {
            return;
        }
        match &mut self.img_notice {
            Some(s) if !s.is_empty() => {
                s.push(' ');
                s.push_str(&msg);
            }
            _ => self.img_notice = Some(msg),
        }
    }

    /// 「浏览…」/拖放：一批镜像入列。
    /// 规则：扩名过滤在调用方做；这里按路径去重、保留原有位置（重复的只更新探测结果）、
    /// 落在扫描根里的仍算「自动识别」、选中第一个可读的、默认专业版。
    pub fn add_picked_images(&mut self, page: usize, items: &[ImageSource]) {
        if items.is_empty() {
            return;
        }
        let pe = page == PAGE_PEWRITE;
        let root = if pe {
            palingenesis_core::images::pe_root()
        } else {
            self.scan_root.clone()
        };
        let mut flagged: Vec<ImageSource> = items.to_vec();
        for it in &mut flagged {
            it.manual = !path_under(&it.path, &root);
        }
        {
            let slot = if pe {
                &mut self.pe_images
            } else {
                &mut self.images
            };
            let list = std::sync::Arc::make_mut(
                slot.get_or_insert_with(|| std::sync::Arc::new(Vec::new())),
            );
            // 倒序插到最前：最终顺序与传入一致（第一个在最上）
            for it in flagged.iter().rev() {
                match list
                    .iter()
                    .position(|s| s.path.eq_ignore_ascii_case(&it.path))
                {
                    Some(i) => {
                        let manual = it.manual;
                        list[i] = it.clone();
                        list[i].manual = manual;
                    }
                    None => list.insert(0, it.clone()),
                }
            }
        }
        if pe {
            if let Some(l) = &self.pe_images {
                self.pe_img = flagged
                    .iter()
                    .find_map(|s| l.iter().position(|x| x.path.eq_ignore_ascii_case(&s.path)))
                    .unwrap_or(0);
            }
            self.img_list.scroll = 0;
        } else {
            let list = self.images.clone().unwrap_or_default();
            let sel = flagged
                .iter()
                .find(|s| s.ok())
                .and_then(|s| {
                    list.iter()
                        .position(|x| x.path.eq_ignore_ascii_case(&s.path))
                })
                .or_else(|| {
                    flagged.first().and_then(|s| {
                        list.iter()
                            .position(|x| x.path.eq_ignore_ascii_case(&s.path))
                    })
                })
                .unwrap_or(0);
            self.img_sel = sel;
            self.img_sel_path = list.get(sel).map(|s| s.path.clone()).unwrap_or_default();
            self.broken_view = if list.get(sel).map(|s| s.ok()).unwrap_or(false) {
                None
            } else {
                Some(sel)
            };
            self.downloaded = false;
            self.img_notice = None;
            self.img_list.scroll = 0;
            self.restore_edition();
        }
        // 选中的镜像或版本变化后，驱动快照立即跟随目标系统更新。
        self.refresh_driver_snapshot();
    }

    /// 版本行的显示名（真实镜像用 DISPLAYNAME；没有则退回 Windows N + 版本名）。
    pub fn edition_name(&self) -> String {
        if let Some(im) = self.selected_image() {
            return im
                .display_name
                .clone()
                .or_else(|| im.name.clone())
                .unwrap_or_else(|| format!("镜像 {}", im.index));
        }
        let os = self.os();
        let e = os.editions().get(self.edition).copied().unwrap_or("");
        format!("Windows {} {}", os.num(), e)
    }

    /// 镜像实际所在盘符（移动后 = 目标盘）。
    pub fn img_drive(&self) -> String {
        if let Some(i) = self.img_moved_to {
            if let Some(p) = self.parts.get(i) {
                return p.vol.clone();
            }
        }
        if let Some(s) = self.selected_source() {
            let p = &s.path;
            if p.len() >= 2 && p.as_bytes()[1] == b':' {
                return p[..2].to_string();
            }
        }
        self.exe_drive.clone()
    }

    /// 目录内置版本 + PE 文件夹里的本地文件，合并成一份可选列表。
    /// 本地文件如果和内置版本同名，就以内置版本那一条为准（不重复）。
    pub fn pe_entries(&self) -> Rc<Vec<PeEntry>> {
        let root = palingenesis_core::images::pe_root();
        if let Some(c) = self.pe_entries_cache.borrow().as_ref() {
            if c.root == root && c.custom == self.pe_custom_path && c.files == self.pe_files {
                return c.entries.clone();
            }
        }
        let entries = Rc::new(self.build_pe_entries(&root));
        *self.pe_entries_cache.borrow_mut() = Some(PeEntriesCache {
            root,
            custom: self.pe_custom_path.clone(),
            files: self.pe_files.clone(),
            entries: entries.clone(),
        });
        entries
    }

    pub(super) fn build_pe_entries(&self, root: &str) -> Vec<PeEntry> {
        let mut out: Vec<PeEntry> = crate::screens::st_vers()
            .iter()
            .map(|v| PeEntry {
                name: v.name.to_string(),
                file: v.file.to_string(),
                size: v.size.to_string(),
                mb: v.mb,
                desc: v.desc.to_string(),
                meta: v.meta.to_string(),
                rec: v.rec,
                url: v.url.to_string(),
                sha256: v.sha256.to_string(),
                local: false,
                custom: false,
                path: format!("{root}{}", v.file),
            })
            .collect();
        for f in &self.pe_files {
            if out.iter().any(|e| e.file.eq_ignore_ascii_case(&f.file)) {
                continue;
            }
            out.push(PeEntry {
                name: f.stem.clone(),
                file: f.file.clone(),
                size: f.size_text.clone(),
                mb: f.mb,
                desc: "本地 PE 镜像（PE 文件夹）".to_string(),
                meta: format!("{} · 本地已存在", f.size_text),
                rec: false,
                url: String::new(),
                sha256: String::new(),
                local: true,
                custom: false,
                path: f.path.clone(),
            });
        }
        // 用户手动从任意位置选择的镜像：不在 PE 文件夹里也加入列表；同一路径不重复
        if let Some(f) = self
            .pe_custom_path
            .as_deref()
            .and_then(|p| pe_file_from_path(std::path::Path::new(p)))
        {
            if !out.iter().any(|e| e.path.eq_ignore_ascii_case(&f.path)) {
                out.push(PeEntry {
                    name: f.stem.clone(),
                    file: f.file.clone(),
                    size: f.size_text.clone(),
                    mb: f.mb,
                    desc: "自定义本地镜像".to_string(),
                    meta: format!("{} · 本地已存在", f.size_text),
                    rec: false,
                    url: String::new(),
                    sha256: String::new(),
                    local: false,
                    custom: true,
                    path: f.path.clone(),
                });
            }
        }
        out
    }

    /// 当前选中的 PE（越界时退回第一条）。
    pub fn pe_sel(&self) -> PeEntry {
        let list = self.pe_entries();
        list.get(self.st_ver)
            .or_else(|| list.first())
            .cloned()
            .unwrap_or_default()
    }

    /// 版本列表里「待选」项的当前下标：按稳定路径在当前列表重新定位；
    /// 文件被删除 / 改名（路径找不到）时返回 None，界面回退显示当前已选版本。
    pub fn st_ver_pending_index(&self) -> Option<usize> {
        let p = self.st_ver_pending.as_deref()?;
        self.pe_entries()
            .iter()
            .position(|e| e.path.eq_ignore_ascii_case(p))
    }

    /// 当前选中的 PE 是否已经在本地（PE 文件夹里真的有这个文件，且不是未完成的下载）。
    pub fn pe_selected_ready(&self) -> bool {
        let sel = self.pe_sel();
        let p = std::path::Path::new(&sel.path);
        if !p.is_file() {
            return false;
        }
        // 有 .aria2 控制文件 = 还没下完，不能当成就绪去写盘（手动选择的镜像看它自己所在目录）
        let dir = p
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(palingenesis_core::images::pe_root);
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| sel.file.clone());
        !palingenesis_core::dl::resumable(&dir, &name)
    }

    /// 当前 PE 对应的本地镜像路径。
    pub fn pe_iso_path(&self) -> String {
        self.pe_sel().path
    }

    /// 桌面安装准备要用的 PE 源：优先当前选中的本地 PE（.wim / .iso）；
    /// 否则在 PE 目录里递归找可用的 .wim，再退到 .iso（FirPE 下载项就是 ISO）。
    pub(super) fn resolve_pe_source(&self, pe_root: &str) -> Result<String, String> {
        // 第 3 步选定的 PE 优先（文件还在时）
        if let Some(c) = &self.peget.chosen {
            let p = c.path_text();
            if std::path::Path::new(&p).is_file() {
                return Ok(p);
            }
        }
        let sel = self.pe_sel();
        let sel_low = sel.path.to_ascii_lowercase();
        if self.pe_selected_ready() && (sel_low.ends_with(".wim") || sel_low.ends_with(".iso")) {
            return Ok(sel.path);
        }
        let mut wims = Vec::new();
        let mut isos = Vec::new();
        collect_pe_candidates(std::path::Path::new(pe_root), 0, &mut wims, &mut isos);
        wims.sort();
        isos.sort();
        for w in wims {
            let s = w.to_string_lossy().to_string();
            if let Ok(f) = palingenesis_core::wim::probe(&s) {
                if f.image_count > 0 {
                    return Ok(s);
                }
            }
        }
        if let Some(i) = isos.into_iter().next() {
            return Ok(i.to_string_lossy().to_string());
        }
        Err("没找到可用的 PE（.wim 或 FirPE .iso）：请先在「镜像下载」下载 PE".into())
    }

    /// 手动选择一个本地 PE 镜像（任意位置，ISO / IMG / RAW）：
    /// 记录下来并立即选中，之后会出现在版本列表里（带「自选」标记），下次打开仍然记得。
    pub fn pe_set_custom(&mut self, path: &str) -> Result<(), &'static str> {
        let p = std::path::Path::new(path);
        if !p.is_file() {
            return Err("找不到这个镜像文件，可能已被移动或删除。");
        }
        let Some(f) = pe_file_from_path(p) else {
            return Err("只支持可原样写入 U 盘的 PE 镜像（ISO / IMG）。");
        };
        let dir = p
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_default();
        if palingenesis_core::dl::resumable(&dir, &f.file) {
            return Err("这个镜像还没下载完（存在 .aria2 控制文件），不能用作启动盘。");
        }
        self.pe_custom_path = Some(f.path.clone());
        let entries = self.pe_entries();
        let Some(i) = entries
            .iter()
            .position(|e| e.path.eq_ignore_ascii_case(&f.path))
        else {
            return Err("无法读取这个镜像文件。");
        };
        self.st_ver = i;
        self.st_ver_touched = true;
        self.st_ver_pending = None;
        if self.st_ver_open {
            self.slide(-1);
            self.st_ver_open = false;
        }
        // 换镜像 = 旧下载 / 写入状态作废（与列表里「用这个版本」一致）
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
        self.st_paused = false;
        self.save_dl();
        Ok(())
    }

    /// 扫 PE 文件夹：iso / wim / esd 都收，自动出现在版本列表里。
    pub(super) fn refresh_pe_files(&mut self) {
        let prev_path = self.pe_sel().path;
        let root = palingenesis_core::images::pe_root();
        let mut list: Vec<PeFile> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let p = e.path();
                let ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .map(|x| x.to_ascii_lowercase())
                    .unwrap_or_default();
                if !matches!(ext.as_str(), "iso" | "wim" | "esd") {
                    continue;
                }
                let Some(name) = p
                    .file_name()
                    .and_then(|x| x.to_str())
                    .map(|x| x.to_string())
                else {
                    continue;
                };
                let bytes = e.metadata().map(|m| m.len()).unwrap_or(0);
                let mb = bytes as f32 / (1024.0 * 1024.0);
                let size_text = if mb >= 1024.0 {
                    format!("{:.1} GB", mb / 1024.0)
                } else {
                    format!("{:.1} MB", mb)
                };
                let stem = p
                    .file_stem()
                    .and_then(|x| x.to_str())
                    .unwrap_or(&name)
                    .to_string();
                list.push(PeFile {
                    file: name,
                    stem,
                    path: p.to_string_lossy().to_string(),
                    mb,
                    size_text,
                });
            }
        }
        list.sort_by_key(|a| a.file.to_lowercase());
        self.pe_files = list;
        let entries = self.pe_entries();
        let n = entries.len();
        // 选择项可能因为文件增删越界：回到第一条，别指向不存在的下标
        if self.st_ver >= n {
            self.st_ver = 0;
        }
        // PE 文件夹里新增/删除文件会改变下标：按路径保持当前选中的仍是同一个镜像
        if !prev_path.is_empty() {
            if let Some(i) = entries
                .iter()
                .position(|e| e.path.eq_ignore_ascii_case(&prev_path))
            {
                self.st_ver = i;
            }
        }
        // 待选版本同样按路径校验：对应文件已不在列表里就清掉，避免之后误用。
        if let Some(p) = self.st_ver_pending.as_deref() {
            if !entries.iter().any(|e| e.path.eq_ignore_ascii_case(p)) {
                self.st_ver_pending = None;
            }
        }
        // 没手动选过、当前版本又不在本地时，自动切到 PE 文件夹里的第一个本地镜像。
        // 这样把 PE 丢进 PE\ 就能直接用，不用去下载。
        if !self.st_ver_touched && self.st_dl.is_none() && !self.pe_selected_ready() {
            if let Some(i) = entries.iter().position(|e| e.local) {
                self.st_ver = i;
            }
        }
        // 本地文件被删掉：如果不是真实下载留下的完成态，回到“未就绪”
        if self.st_dl_live.is_none()
            && self.st_dl.as_ref().map(|d| d.done).unwrap_or(false)
            && !self.pe_selected_ready()
        {
            self.st_dl = None;
            self.st_dl_verified = None;
        }
    }

    pub fn ensure_part(&mut self) {
        if self.parts.is_empty() {
            return;
        }
        let old_key = self.target_key();
        let need = self.install_need_bytes();
        let os = self.os();
        let firm = self.firmware_kind();
        if self
            .parts
            .get(self.part_sel)
            .map(|p| self.part_lock_full(p, need, os, firm).is_none())
            .unwrap_or(false)
        {
            return;
        }
        if let Some(i) = self
            .parts
            .iter()
            .position(|p| self.part_lock_full(p, need, os, firm).is_none())
        {
            self.part_sel = i;
        }
        if old_key != self.target_key() {
            self.confirmed = false;
        }
    }

    /// 固件类型（还没探测到就是 None；规则里按「未知」处理，不做固件相关拦截）。
    pub fn firmware_kind(&self) -> Option<palingenesis_core::hw::FirmKind> {
        self.hw.as_ref().and_then(|h| h.firmware.kind)
    }

    /// 安装这套镜像大概需要多少空间（目标分区可用空间必须 ≥ 它）。
    /// WIM 元数据里有无压缩大小就直接用；没有就按镜像文件的 2.5 倍估算，再加 2 GB 余量。
    pub fn install_need_bytes(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.img_rows_key().hash(&mut h);
        self.img_sel.hash(&mut h);
        self.edition.hash(&mut h);
        let key = h.finish();
        if let Some((k, v)) = self.need_cache.borrow().as_ref().copied() {
            if k == key {
                return v;
            }
        }
        const GB: u64 = 1 << 30;
        let need = if let Some(b) = self.selected_image().and_then(|i| i.bytes) {
            b.saturating_add(2 * GB)
        } else if let Some(s) = self.selected_source() {
            if s.file_bytes > 0 {
                s.file_bytes.saturating_mul(5) / 2 + 2 * GB
            } else {
                20 * GB
            }
        } else {
            20 * GB
        };
        *self.need_cache.borrow_mut() = Some((key, need));
        need
    }

    pub fn install_need_gb(&self) -> u64 {
        self.install_need_bytes().div_ceil(1 << 30)
    }

    /// 目标分区能不能装：先走固件/分区表规则，再看可用空间够不够。
    pub fn part_lock(&self, p: &Part) -> Option<String> {
        let need = self.install_need_bytes();
        self.part_lock_with_need(p, need)
    }

    /// 使用调用方算好的需求字节数做行锁判断（step2 每帧只取一次需求值）。
    pub fn part_lock_with_need(&self, p: &Part, need: u64) -> Option<String> {
        self.part_lock_full(p, need, self.os(), self.firmware_kind())
    }

    /// 调用方已算好 need / os / 固件类型时复用，避免逐分区重复解析镜像版本与扫描下载队列。
    pub fn part_lock_full(
        &self,
        p: &Part,
        need: u64,
        os: OsVer,
        firm: Option<palingenesis_core::hw::FirmKind>,
    ) -> Option<String> {
        if let Some(r) = target::row_lock(p, os, self.ctx, firm) {
            return Some(r.to_string());
        }
        // PE 桌面态：程序自己所在分区不能作为目标（格式化会把正在运行的程序删掉）
        if self.ctx == Ctx::PeFresh && p.vol.eq_ignore_ascii_case(&self.exe_drive) {
            return Some("程序所在分区，不能作为安装目标".to_string());
        }
        // 勾选「格式化分区」看总容量；不勾选则原有文件保留，必须看可用空间。
        let space_ok = if self.opt_format_partition {
            p.size_bytes >= need
        } else {
            p.free_bytes.unwrap_or(p.size_bytes) >= need
        };
        if space_ok {
            None
        } else {
            let need_gb = need.div_ceil(1 << 30);
            if self.opt_format_partition {
                Some(format!("容量不足：需约 {need_gb} GB，分区 {}", p.size))
            } else {
                Some(format!(
                    "可用空间不足：需约 {need_gb} GB，分区 {} 可用 {}",
                    p.size, p.free
                ))
            }
        }
    }

    /// 确认页 preflight 的输入指纹：覆盖目标分区/镜像位置/需求值/选项/高级输入/下载校验状态。
    pub(super) fn preflight_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let ctx = match self.ctx {
            Ctx::Desktop => 0u8,
            Ctx::PeFresh => 1u8,
            Ctx::PeTask => 2u8,
        };
        ctx.hash(&mut h);
        self.part_sel.hash(&mut h);
        self.exe_drive.hash(&mut h);
        self.img_moved_to.hash(&mut h);
        self.img_sel.hash(&mut h);
        self.edition.hash(&mut h);
        self.img_rows_key().hash(&mut h);
        self.install_need_bytes().hash(&mut h);
        self.parts.len().hash(&mut h);
        for p in &self.parts {
            p.vol.hash(&mut h);
            p.disk_index.hash(&mut h);
        }
        if let Some(p) = self.parts.get(self.part_sel) {
            p.gpt.hash(&mut h);
            p.current.hash(&mut h);
            p.size_bytes.hash(&mut h);
            p.free_bytes.hash(&mut h);
            p.size.hash(&mut h);
            p.free.hash(&mut h);
        }
        self.opt_format_partition.hash(&mut h);
        self.opt_add_boot.hash(&mut h);
        self.adv_unattended.hash(&mut h);
        self.adv_a1.hash(&mut h);
        self.adv_a2_user.hash(&mut h);
        h.finish()
    }

    /// 绘制路径用 preflight：输入不变时复用缓存（不改变动作门禁的实时 `preflight_bad`）。
    pub fn preflight_shared(&self) -> Rc<Vec<mock::Check>> {
        let key = self.preflight_key();
        if let Some((k, v)) = self.preflight_cache.borrow().as_ref() {
            if *k == key {
                return v.clone();
            }
        }
        let v = Rc::new(self.preflight());
        *self.preflight_cache.borrow_mut() = Some((key, v.clone()));
        v
    }

    pub fn preflight_bad_shared(&self) -> bool {
        self.preflight_shared().iter().any(|c| !c.ok)
    }

    pub fn preflight(&self) -> Vec<mock::Check> {
        match self.parts.get(self.part_sel) {
            Some(p) => {
                let img = self.img_drive();
                // 镜像与目标是否同盘（不同分区）：只影响提示文案，不阻止
                let same_disk = self
                    .parts
                    .iter()
                    .find(|x| x.vol.eq_ignore_ascii_case(&img))
                    .map(|x| x.disk_index == p.disk_index)
                    .unwrap_or(false);
                let mut v = target::preflight(self.ctx, p, &img, same_disk);
                if self.ctx == Ctx::PeFresh && p.vol.eq_ignore_ascii_case(&self.exe_drive) {
                    v.push(mock::Check {
                        title: "程序位置",
                        ok: false,
                        note: "程序正在这个分区运行，格式化会中断部署；请从 X: 或 U 盘启动程序"
                            .into(),
                    });
                }
                let need = self.install_need_bytes();
                let free = p.free_bytes.unwrap_or(p.size_bytes);
                let ok = if self.opt_format_partition {
                    p.size_bytes >= need
                } else {
                    free >= need
                };
                v.push(mock::Check {
                    title: "目标容量",
                    ok,
                    note: if ok && self.opt_format_partition {
                        format!("分区 {}，安装约需 {} GB", p.size, self.install_need_gb())
                    } else if ok {
                        format!(
                            "分区 {}，可用 {}，安装约需 {} GB（不格式化）",
                            p.size,
                            p.free,
                            self.install_need_gb()
                        )
                    } else if self.opt_format_partition {
                        format!(
                            "容量不足：分区 {}，至少需要约 {} GB",
                            p.size,
                            self.install_need_gb()
                        )
                    } else {
                        format!(
                            "可用空间不足：分区 {} 可用 {}，至少需要约 {} GB",
                            p.size,
                            p.free,
                            self.install_need_gb()
                        )
                    },
                });
                if let Some(err) = self.adv_validation_error() {
                    v.push(mock::Check {
                        title: "高级选项",
                        ok: false,
                        note: err,
                    });
                }
                // Win7 / MBR：部署会接管活动分区（清掉其他 active、写 MBR/VBR）。
                // 桌面只装当前系统盘，不会遇到"多盘启动顺序"；PE 下需要用户配合 BIOS。
                if !p.gpt && self.opt_add_boot {
                    v.push(mock::Check {
                        title: "MBR 引导",
                        ok: true,
                        note: if self.ctx == Ctx::Desktop {
                            "接管 MBR：目标分区设为唯一活动分区，旧引导被替换".into()
                        } else {
                            "接管目标盘 MBR：多硬盘请在 BIOS 把目标盘设为第一启动项；旧系统将不再可启动"
                                .into()
                        },
                    });
                }
                v
            }
            None => Vec::new(),
        }
    }

    pub fn preflight_bad(&self) -> bool {
        self.preflight().iter().any(|c| !c.ok)
    }
}
