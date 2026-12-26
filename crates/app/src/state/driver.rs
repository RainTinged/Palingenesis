//! AppState 的驱动目标/高级选项/部署准备相关方法（由 state.rs 的 impl 拆出，P3 结构整理）。

use super::*;

fn full_wipe_disk_model(d: &palingenesis_core::hw::DiskInfo) -> String {
    d.model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("未知型号")
        .to_string()
}

fn full_wipe_disk_drives(d: &palingenesis_core::hw::DiskInfo) -> String {
    let letters: Vec<String> = d
        .parts
        .iter()
        .filter_map(|x| x.letter)
        .map(|c| format!("{}:", c.to_ascii_uppercase()))
        .collect();
    if letters.is_empty() {
        "无盘符分区".to_string()
    } else {
        letters.join("、")
    }
}

impl AppState {
    /// 当前选中目标镜像的 Windows 版本（主版本、build、架构）；未知返回 (0, 0, "")。
    pub fn driver_target_version(&self) -> (u32, u32, String) {
        let mut major = 0u32;
        let mut build = 0u32;
        let mut arch = "";
        if let Some(img) = self.selected_image() {
            if let Some(v) = img.version.as_deref() {
                let mut it = v.split('.');
                major = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                let _minor = it.next();
                build = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            }
            arch = match img.arch {
                Some(0) => "x86",
                Some(5) => "arm",
                Some(9) => "amd64",
                Some(12) => "arm64",
                _ => "",
            };
        }
        if major == 0 {
            if let Some(src) = self.selected_source() {
                major = match src.os_family {
                    Some(7) | Some(8) => 6,
                    Some(10) | Some(11) => 10,
                    _ => 0,
                };
                if build == 0 {
                    build = src.build.unwrap_or(0);
                }
            }
        }
        // 只知道系统家族、没有 build 时补齐代表值，避免 Win10 被当成 Win11（build=0）。
        if build == 0 {
            build = match self.selected_source().and_then(|s| s.os_family) {
                Some(7) => 7601,
                Some(10) => 19045,
                Some(11) => 22000,
                _ => 0,
            };
        }
        (major, build, arch.to_string())
    }

    /// 目标镜像是否明确为 Windows 11（10.0 build ≥ 22000）。
    pub fn is_win11_target(&self) -> bool {
        let (major, build, _) = self.driver_target_version();
        major == 10 && build >= 22000
    }

    /// 无人值守生效时的用户名：留空按 Windows 内置管理员账户名 Administrator 处理。
    /// 未开启无人值守时返回空串（相关输入不生效）。
    pub fn adv_effective_username(&self) -> &str {
        let u = self.adv_a2_user.trim();
        if !u.is_empty() {
            u
        } else if self.adv_unattended {
            "Administrator"
        } else {
            ""
        }
    }

    /// 高级选项输入项当前是否可编辑。计算机名、用户名、密码受无人值守总开关约束。
    pub fn adv_field_enabled(&self, id: u8) -> bool {
        match id {
            ADV_F_A1 | ADV_F_A2USER | ADV_F_A2PASS => self.adv_unattended,
            _ => true,
        }
    }

    /// 高级选项输入校验；有问题时阻止保存与部署。
    pub fn adv_validation_error(&self) -> Option<String> {
        if let Err(e) = palingenesis_core::options::validate_computer_name(&self.adv_a1) {
            return Some(e);
        }
        if let Err(e) = palingenesis_core::options::validate_username(&self.adv_a2_user) {
            return Some(e);
        }
        None
    }

    /// 关闭高级选项保存确认弹窗并重置清单滚动状态。
    pub(crate) fn clear_adv_confirm(&mut self) {
        self.adv_confirm = false;
        self.adv_confirm_scroll = 0;
        self.adv_confirm_max = 0;
    }

    /// 关闭硬件页多系统切换弹层并重置列表滚动状态（不改变已选系统）。
    pub(crate) fn clear_hw_sys_modal(&mut self) {
        self.hw_sys_open = false;
        self.hw_sys_draft = self.hw_sys_sel;
        self.hw_sys_scroll = 0;
        self.hw_sys_max = 0;
        self.hw_sys_reveal = false;
    }

    /// 重置硬件页系统选择与弹层状态（重扫 / 快照到达 / 离页 / 设备变化）。
    pub(crate) fn reset_hw_sys_state(&mut self) {
        self.hw_sys_sel = 0;
        self.clear_hw_sys_modal();
    }

    /// 当前高级选项相对推荐值的改动清单（label, value）。
    /// 编辑页摘要、标题芯片与保存确认弹窗共用同一份口径。
    pub fn adv_changed_items(
        &self,
        snap: Option<&palingenesis_core::drivers::DriverSnapshot>,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut add = |k: &str, v: String| out.push((k.to_string(), v));
        if self.adv_unattended {
            add("无人值守", "开".into());
            if !self.adv_a1.trim().is_empty() {
                add("计算机名", self.adv_a1.trim().to_string());
            }
            add("本地账户", self.adv_effective_username().to_string());
        }
        if !self.adv_reg_files.is_empty() {
            add("注册表文件", format!("{} 个", self.adv_reg_files.len()));
        }
        if self.adv_c15 {
            add("桌面「此电脑」图标", "开".into());
        }
        if self.adv_e5 {
            add("关闭 UAC", "开".into());
        }
        if self.adv_e9 {
            add("关闭 BitLocker 自动加密", "开".into());
        }
        if self.adv_e10 && self.is_win11_target() && !self.adv_unattended {
            add("跳过 Win11 联网账户", "开".into());
        }
        if self.adv_e11 && self.is_win11_target() {
            add("跳过 Win11 硬件检查", "开".into());
        }
        let fname = |p: &str| {
            std::path::Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(p)
                .to_string()
        };
        if !self.adv_f1.cmd.trim().is_empty() {
            add("重启前运行命令", fname(self.adv_f1.cmd.trim()));
        }
        if !self.adv_f2.cmd.trim().is_empty() {
            add("首次配置时运行命令", fname(self.adv_f2.cmd.trim()));
        }
        if !self.adv_f3.cmd.trim().is_empty() {
            add("首次进桌面运行命令", fname(self.adv_f3.cmd.trim()));
        }
        if let Some(snap) = snap {
            if snap.user_inf_count > 0 {
                add(
                    "自定义驱动",
                    if !snap.user_custom_dir.is_empty() {
                        if snap.user_default_count > 0 {
                            format!("默认 + 自定义 {} 个", snap.user_inf_count)
                        } else {
                            format!("自定义 {} 个", snap.user_inf_count)
                        }
                    } else {
                        format!("默认目录 {} 个", snap.user_inf_count)
                    },
                );
            }
            let (major, arch) = self.driver_target_info();
            let win7_x64 = major == 6 && arch.eq_ignore_ascii_case("amd64");
            // 未手动改过时开关跟随自动识别结果；只有与自动结果不同才算“改动”。
            if win7_x64 && self.adv_force_nvme != snap.nvme.active {
                add(
                    "Win7 NVMe 驱动",
                    if self.adv_force_nvme {
                        "强制"
                    } else {
                        "关闭"
                    }
                    .into(),
                );
            }
            if win7_x64 && self.adv_force_usb3 != snap.usb3.active {
                add(
                    "Win7 USB3 驱动",
                    if self.adv_force_usb3 {
                        "全部注入"
                    } else {
                        "关闭"
                    }
                    .into(),
                );
            }
            if self.adv_force_storage != snap.storage.active {
                add(
                    "存储控制器驱动",
                    if self.adv_force_storage {
                        "两个都试"
                    } else {
                        "关闭"
                    }
                    .into(),
                );
            }
        }
        if self.adv_g9 && self.adv_g9_ok && self.g9_available() {
            add("清空其他硬盘", "已确认".into());
        }
        if self.ctx == Ctx::Desktop && self.adv_pe_rescue {
            add("注入 PE 修复箱", "开".into());
        }
        if self.adv_full_wipe && self.adv_full_wipe_ok && self.full_wipe_available() {
            add("全盘清理软件护航", "已确认".into());
        }
        out
    }

    /// 单 C 盘方案②自动检测结果：
    /// - `Some(true)`：桌面重装当前系统盘，且当前没有任何可用的非目标存储分区（仅 C 盘场景）；
    /// - `Some(false)`：已检测到可用存储分区，直接使用现有分区，不启用方案②；
    /// - `None`：尚未选择目标或磁盘信息未就绪。
    ///
    /// 方案②不是用户开关：由部署准备阶段按同一规则自动判断并执行，失败即停止。
    pub fn single_c_plan2_status(&self) -> Option<bool> {
        if !self.prepare_mode() {
            return None;
        }
        let p = self.target()?;
        if self.parts.is_empty() {
            return None;
        }
        Some(pick_store_part(&self.parts, p).is_none())
    }

    /// 当前是否会自动启用单 C 盘方案②（信息未就绪时返回 false）。
    pub fn single_c_plan2_auto(&self) -> bool {
        self.single_c_plan2_status().unwrap_or(false)
    }

    /// 当前能否使用 G9（磁盘信息已知且存在可清空的其他非保护磁盘）。
    pub fn g9_available(&self) -> bool {
        let Some(p) = self.target() else {
            return false;
        };
        let Some(hw) = self.hw.as_ref() else {
            return false;
        };
        let store = pick_store_part(&self.parts, p).and_then(|x| x.letter);
        let sys = std::env::var("SystemDrive")
            .ok()
            .and_then(|s| s.chars().next());
        let exe = palingenesis_core::exe_drive().chars().next();
        !palingenesis_core::options::clearable_other_disks(hw, store, p.disk_index, exe, sys)
            .is_empty()
    }

    /// 全盘清理软件护航可清空的磁盘（磁盘号、型号、稳定标识）。
    /// 排除目标盘、当前系统盘/C 盘、含 EFI/恢复分区的盘、可移动/动态盘；软件所在数据盘允许显式确认护航。
    pub fn full_wipe_candidates(&self) -> Vec<(u32, String, String)> {
        let Some(p) = self.target() else {
            return Vec::new();
        };
        let Some(hw) = self.hw.as_ref() else {
            return Vec::new();
        };
        let sys = std::env::var("SystemDrive")
            .ok()
            .and_then(|s| s.chars().next());
        let mut out = Vec::new();
        for d in &hw.disks {
            if d.index == p.disk_index
                || d.removable
                || d.dynamic
                || palingenesis_core::escort::disk_protected_from_full_wipe(d)
            {
                continue;
            }
            let protected = d.parts.iter().any(|x| {
                x.current
                    || x.letter
                        .map(|c| {
                            c.eq_ignore_ascii_case(&'C')
                                || sys.map(|s| c.eq_ignore_ascii_case(&s)).unwrap_or(false)
                        })
                        .unwrap_or(false)
            });
            if protected {
                continue;
            }
            let sig = palingenesis_core::hw::disk_signature(d.index);
            let id = palingenesis_core::escort::disk_stable_id(d, sig);
            out.push((
                d.index,
                format!(
                    "{}（{}）",
                    full_wipe_disk_model(d),
                    full_wipe_disk_drives(d)
                ),
                id,
            ));
        }
        // 目标物理盘上除系统/EFI/恢复/安装目标分区外的其他数据分区（例如同一块盘上的 D:）
        // 也属于“全盘格式化”应清空的范围；id 以 `part:` 开头，仅用于 UI 列出与确认，
        // 不会进入按整盘 clean 的 escort_disk_ids。
        let target_vol = p.vol.trim().chars().next();
        let extras = palingenesis_core::escort::extra_partitions_on_target_disk(
            hw,
            p.disk_index,
            Some(p.offset),
            target_vol,
            sys,
        );
        let target_model = hw
            .disks
            .iter()
            .find(|d| d.index == p.disk_index)
            .map(full_wipe_disk_model)
            .unwrap_or_else(|| "未知型号".into());
        for e in extras {
            let letter = e
                .letter
                .map(|c| format!("{}: ", c.to_ascii_uppercase()))
                .unwrap_or_default();
            let label = if e.label.trim().is_empty() {
                format!("{letter}分区 {}", e.number)
            } else {
                format!("{letter}分区 {}（{}）", e.number, e.label.trim())
            };
            out.push((
                e.disk_index,
                format!("{target_model} · {label}（目标盘其他分区）"),
                format!("part:{}:{}:{}", e.disk_index, e.number, e.offset),
            ));
        }
        out
    }

    pub fn full_wipe_available(&self) -> bool {
        !self.full_wipe_candidates().is_empty()
    }

    /// 全盘清理没有候选时，给界面显示每块盘/每个分区的完整跳过原因。
    pub fn full_wipe_skip_reasons(&self) -> Vec<String> {
        let Some(hw) = self.hw.as_ref() else {
            return vec!["硬件磁盘信息尚未扫描完成，请等待硬件页扫描完成后再打开高级选项".into()];
        };
        let Some(p) = self.target() else {
            return vec!["尚未选择安装目标分区，无法判断哪些磁盘属于“其他磁盘”".into()];
        };
        let sys = std::env::var("SystemDrive")
            .ok()
            .and_then(|s| s.chars().next());
        let target_vol = p.vol.trim().chars().next();
        let mut out = Vec::new();
        for d in &hw.disks {
            let model = full_wipe_disk_model(d);
            let drives = full_wipe_disk_drives(d);
            if d.index == p.disk_index {
                let vol = p.vol.trim();
                let mut line = format!(
                    "{model}（{}）是当前安装目标盘{}，目标盘本身不会被整盘清空",
                    drives,
                    if vol.is_empty() || drives == vol {
                        String::new()
                    } else {
                        format!("（{vol}）")
                    }
                );
                let mut prs = Vec::new();
                for part in &d.parts {
                    let rs = palingenesis_core::escort::partition_extra_wipe_protection_reasons(
                        part,
                        Some(p.offset),
                        target_vol,
                        sys,
                    );
                    if rs.is_empty() {
                        prs.push(format!("分区 {} 符合原地格式化条件", part.number));
                    } else {
                        prs.push(format!("分区 {}：{}", part.number, rs.join("、")));
                    }
                }
                if !prs.is_empty() {
                    line.push_str("；目标盘各分区判定：");
                    line.push_str(&prs.join("；"));
                }
                out.push(line);
                continue;
            }
            let mut rs = palingenesis_core::escort::disk_full_wipe_protection_reasons(d);
            for x in &d.parts {
                if x.letter.is_some_and(|c| {
                    c.eq_ignore_ascii_case(&'C')
                        || sys.map(|s| c.eq_ignore_ascii_case(&s)).unwrap_or(false)
                }) {
                    rs.push(format!("分区 {} 为 C/系统盘符", x.number));
                }
            }
            rs.sort();
            rs.dedup();
            if rs.is_empty() {
                out.push(format!("{model}（{drives}）未进入候选（候选枚举异常，请反馈日志）"));
            } else {
                out.push(format!("{model}（{drives}）：{}", rs.join("、")));
            }
        }
        out
    }

    /// 破坏性选项未完成显式确认时阻止保存/部署。
    pub fn adv_confirmation_blocked(&self) -> bool {
        (self.adv_g9 && self.g9_available() && !self.adv_g9_ok)
            || (self.adv_full_wipe && self.full_wipe_available() && !self.adv_full_wipe_ok)
    }

    /// 目标镜像主版本 + 架构（兼容旧调用，未知返回 (0, "")）。
    pub fn driver_target_info(&self) -> (u32, String) {
        let (major, _build, arch) = self.driver_target_version();
        (major, arch)
    }

    /// 当前选中目标分区所在的物理盘总线类型。
    pub fn driver_target_bus(&self) -> Option<palingenesis_core::hw::BusKind> {
        let p = self.target()?;
        if let Some(bus) = self
            .hw
            .as_ref()
            .and_then(|h| h.disks.iter().find(|d| d.index == p.disk_index))
            .map(|d| d.bus)
        {
            return Some(bus);
        }
        palingenesis_core::hw::disk_bus(p.disk_index)
    }

    /// F5 当前生效的驱动目录：自定义文件夹直接读取 / 默认 `Drivers\User` 按目标系统进入子文件夹。
    pub fn active_driver_dir(&self) -> String {
        let custom = self.opt_driver_dir.clone().filter(|s| !s.trim().is_empty());
        if let Some(dir) = custom {
            return dir;
        }
        let root = palingenesis_core::drivers::default_user_driver_root();
        let (major, build, _) = self.driver_target_version();
        let os = palingenesis_core::drivers::TargetOs::from_version(major, build);
        palingenesis_core::drivers::user_driver_dir(&root, os)
            .to_string_lossy()
            .to_string()
    }

    /// 重新计算高级选项页的驱动状态快照（只读，不动系统）。
    /// 未手动改过开关时，开关默认跟随自动识别结果：识别到则默认打开，否则默认关闭。
    pub fn refresh_driver_snapshot(&mut self) {
        let (major, build, arch) = self.driver_target_version();
        let bus = self.driver_target_bus();
        let user_root = self
            .opt_driver_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::Path::new);
        let snap = palingenesis_core::drivers::snapshot_for(user_root, major, build, &arch, bus);
        if !self.adv_force_nvme_touched {
            self.adv_force_nvme = snap.nvme.active;
        }
        if !self.adv_force_usb3_touched {
            self.adv_force_usb3 = snap.usb3.active;
        }
        if !self.adv_force_storage_touched {
            self.adv_force_storage = snap.storage.active;
        }
        self.driver_snapshot = Some(snap);
    }

    /// G9/护航永远排除的保护盘稳定标识：目标盘、可移动/动态盘、含 ESP/恢复/当前系统分区的盘、
    /// C 盘/系统盘；G9 还保护程序/PE 启动盘（护航时允许用户显式确认软件所在数据盘）。
    fn protected_disk_ids_for(&self, protect_exe: bool) -> Vec<String> {
        let Some(snap) = self.hw.as_ref() else {
            return Vec::new();
        };
        let target_disk = self.target().map(|p| p.disk_index);
        let exe_drive = if protect_exe {
            palingenesis_core::exe_drive().chars().next()
        } else {
            None
        };
        let sys_drive = std::env::var("SystemDrive")
            .ok()
            .and_then(|s| s.chars().next());
        let mut ids = Vec::new();
        for d in &snap.disks {
            let protected = target_disk == Some(d.index)
                || d.removable
                || d.dynamic
                || palingenesis_core::escort::disk_protected_from_full_wipe(d)
                || d.parts.iter().any(|p| {
                    p.current
                        || p.letter
                            .map(|c| {
                                c.eq_ignore_ascii_case(&'C')
                                    || exe_drive
                                        .map(|e| c.eq_ignore_ascii_case(&e))
                                        .unwrap_or(false)
                                    || sys_drive
                                        .map(|s| c.eq_ignore_ascii_case(&s))
                                        .unwrap_or(false)
                            })
                            .unwrap_or(false)
                });
            if protected {
                let sig = palingenesis_core::hw::disk_signature(d.index);
                ids.push(palingenesis_core::escort::disk_stable_id(d, sig));
            }
        }
        ids
    }

    fn protected_disk_ids_for_g9(&self) -> Vec<String> {
        self.protected_disk_ids_for(true)
    }

    /// 组装写入 task.json 的高级安装选项。
    pub fn build_install_options(&self) -> palingenesis_core::options::InstallOptions {
        use palingenesis_core::options::InstallOptions;
        let hook = |h: &palingenesis_core::options::HookCmd| {
            if h.cmd.trim().is_empty() {
                None
            } else {
                Some(h.clone())
            }
        };
        let unattended = self.adv_unattended;
        // G9：桌面阶段持久化用户确认过的磁盘稳定标识（序列号/签名+型号+容量+分区布局，
        // 不是盘符）；系统端重新枚举后校验保护盘再执行。
        let (g9_disk_ids, g9_disk_names) = if self.adv_g9 && self.adv_g9_ok && self.g9_available() {
            let mut ids = Vec::new();
            let mut names = Vec::new();
            if let Some(snap) = self.hw.as_ref() {
                let target_disk = self
                    .target()
                    .map(|p| p.disk_index)
                    .unwrap_or(u32::MAX);
                let exe_drive = palingenesis_core::exe_drive().chars().next();
                let sys_drive = std::env::var("SystemDrive")
                    .ok()
                    .and_then(|s| s.chars().next());
                let candidates = palingenesis_core::options::clearable_other_disks(
                    snap,
                    None,
                    target_disk,
                    exe_drive,
                    sys_drive,
                );
                for d in &snap.disks {
                    if !candidates.contains(&d.index) {
                        continue;
                    }
                    let sig = palingenesis_core::hw::disk_signature(d.index);
                    ids.push(palingenesis_core::escort::disk_stable_id(d, sig));
                    names.push(format!(
                        "磁盘 {} · {}",
                        d.index,
                        d.model.clone().unwrap_or_else(|| "未知型号".into())
                    ));
                }
            }
            (ids, names)
        } else {
            (Vec::new(), Vec::new())
        };
        let full_wipe = self.adv_full_wipe && self.adv_full_wipe_ok && self.full_wipe_available();
        let escort_disk_ids: Vec<String> = if full_wipe {
            self.full_wipe_candidates()
                .into_iter()
                .filter(|(_, _, id)| !id.starts_with("part:"))
                .map(|(_, _, id)| id)
                .collect()
        } else {
            Vec::new()
        };
        let escort_source_dir = if full_wipe {
            palingenesis_core::exe_dir()
                .trim_end_matches(['\\', '/'])
                .to_string()
        } else {
            String::new()
        };
        let protected_disk_ids = if full_wipe {
            // 护航允许软件所在盘在确认目标内，但仍排除目标/C/EFI/恢复/系统/可移动盘。
            self.protected_disk_ids_for(false)
        } else {
            self.protected_disk_ids_for_g9()
        };
        // 方案②由软件按当前分区情况自动判断：仅当桌面重装当前系统盘且没有可用存储分区时启用。
        // 真正执行 plan2 的 build_setup_job 会在新建 D 后再次确认写入这两个字段。
        let single_c_plan2 = self.single_c_plan2_auto();
        InstallOptions {
            // 关掉无人值守时，计算机名/账户/密码/自动登录即使还留在输入框里也不生效，
            // 更不会进入 Task 或暂存密码文件。
            computer_name: if unattended {
                self.adv_a1.trim().to_string()
            } else {
                String::new()
            },
            username: if unattended {
                self.adv_effective_username().to_string()
            } else {
                String::new()
            },
            password: if unattended {
                self.adv_a2_pw.clone()
            } else {
                String::new()
            },
            unattended,
            reg_files: self.adv_reg_files.clone(),
            reg_backup_dir: self.reg_backup_dir.trim().to_string(),
            reg_backup_store_rel: String::new(),
            reg_backup_resolved: false,
            desktop_this_pc: self.adv_c15,
            disable_uac: self.adv_e5,
            block_bitlocker_auto: self.adv_e9,
            bypass_nro: self.adv_e10 && self.is_win11_target() && !unattended,
            bypass_nro_conflict: self.adv_e10_conflict && self.is_win11_target() && unattended,
            bypass_win11_hw: self.adv_e11 && self.is_win11_target(),
            hook_after_apply: hook(&self.adv_f1),
            hook_setup: hook(&self.adv_f2),
            hook_first_logon: hook(&self.adv_f3),
            clear_other_disks: self.adv_g9 && self.adv_g9_ok && self.g9_available(),
            g9_disk_ids,
            g9_disk_names,
            // 仅桌面模式启用；WinPE 直接部署模式即使状态残留也不下发。
            pe_rescue: self.ctx == Ctx::Desktop && self.adv_pe_rescue,
            single_c_plan2,
            d_partition: if single_c_plan2 {
                "D:".into()
            } else {
                String::new()
            },
            full_disk_wipe: full_wipe,
            escort_source_dir,
            escort_disk_ids,
            protected_disk_ids,
            force_nvme: {
                let (major, arch) = self.driver_target_info();
                self.adv_force_nvme && major == 6 && arch.eq_ignore_ascii_case("amd64")
            },
            force_usb3_all: {
                let (major, arch) = self.driver_target_info();
                self.adv_force_usb3 && major == 6 && arch.eq_ignore_ascii_case("amd64")
            },
            force_storage_controller: self.adv_force_storage,
        }
    }

    pub(super) fn capture_adv(&self) -> AdvSnapshot {
        AdvSnapshot {
            opt_driver_dir: self.opt_driver_dir.clone(),
            adv_unattended: self.adv_unattended,
            adv_a1: self.adv_a1.clone(),
            adv_a2_user: self.adv_a2_user.clone(),
            adv_a2_pw: self.adv_a2_pw.clone(),
            adv_reg_files: self.adv_reg_files.clone(),
            adv_c15: self.adv_c15,
            adv_e5: self.adv_e5,
            adv_e9: self.adv_e9,
            adv_e10: self.adv_e10,
            adv_e10_conflict: self.adv_e10_conflict,
            adv_e11: self.adv_e11,
            adv_f1: self.adv_f1.clone(),
            adv_f2: self.adv_f2.clone(),
            adv_f3: self.adv_f3.clone(),
            adv_g9: self.adv_g9,
            adv_g9_ok: self.adv_g9_ok,
            adv_pe_rescue: self.adv_pe_rescue,
            adv_full_wipe: self.adv_full_wipe,
            adv_full_wipe_ok: self.adv_full_wipe_ok,
            adv_force_nvme: self.adv_force_nvme,
            adv_force_usb3: self.adv_force_usb3,
            adv_force_storage: self.adv_force_storage,
            adv_force_nvme_touched: self.adv_force_nvme_touched,
            adv_force_usb3_touched: self.adv_force_usb3_touched,
            adv_force_storage_touched: self.adv_force_storage_touched,
        }
    }

    pub(super) fn restore_adv(&mut self, s: AdvSnapshot) {
        self.opt_driver_dir = s.opt_driver_dir;
        self.adv_unattended = s.adv_unattended;
        self.adv_a1 = s.adv_a1;
        self.adv_a2_user = s.adv_a2_user;
        self.adv_a2_pw = s.adv_a2_pw;
        self.adv_reg_files = s.adv_reg_files;
        self.adv_c15 = s.adv_c15;
        self.adv_e5 = s.adv_e5;
        self.adv_e9 = s.adv_e9;
        self.adv_e10 = s.adv_e10;
        self.adv_e10_conflict = s.adv_e10_conflict;
        self.adv_e11 = s.adv_e11;
        self.adv_f1 = s.adv_f1;
        self.adv_f2 = s.adv_f2;
        self.adv_f3 = s.adv_f3;
        self.adv_g9 = s.adv_g9;
        self.adv_g9_ok = s.adv_g9_ok;
        self.adv_pe_rescue = s.adv_pe_rescue;
        self.adv_full_wipe = s.adv_full_wipe;
        self.adv_full_wipe_ok = s.adv_full_wipe_ok;
        self.adv_force_nvme = s.adv_force_nvme;
        self.adv_force_usb3 = s.adv_force_usb3;
        self.adv_force_storage = s.adv_force_storage;
        self.adv_force_nvme_touched = s.adv_force_nvme_touched;
        self.adv_force_usb3_touched = s.adv_force_usb3_touched;
        self.adv_force_storage_touched = s.adv_force_storage_touched;
    }

    pub fn adv_reset_options(&mut self) {
        self.adv_unattended = false;
        self.adv_a1.clear();
        self.adv_a2_user.clear();
        self.adv_a2_pw.clear();
        self.adv_reg_files.clear();
        self.adv_c15 = false;
        self.adv_e5 = false;
        self.adv_e9 = false;
        self.adv_e10 = false;
        self.adv_e10_conflict = false;
        self.adv_e11 = false;
        self.adv_f1 = palingenesis_core::options::HookCmd::new();
        self.adv_f2 = palingenesis_core::options::HookCmd::new();
        self.adv_f3 = palingenesis_core::options::HookCmd::new();
        self.adv_g9 = false;
        self.adv_g9_ok = false;
        self.adv_pe_rescue = false;
        self.adv_full_wipe = false;
        self.adv_full_wipe_ok = false;
        let (n, u, s) = self
            .driver_snapshot
            .as_ref()
            .map(|s| (s.nvme.active, s.usb3.active, s.storage.active))
            .unwrap_or((false, false, false));
        self.adv_force_nvme = n;
        self.adv_force_usb3 = u;
        self.adv_force_storage = s;
        self.adv_force_nvme_touched = false;
        self.adv_force_usb3_touched = false;
        self.adv_force_storage_touched = false;
        self.adv_text_focus = None;
    }

    /// 高级选项页字符输入（WM_CHAR 调用）。返回 true 表示需要重绘。
    pub fn adv_handle_char(&mut self, ch: u16) -> bool {
        let Some(id) = self.adv_text_focus else {
            return false;
        };
        if !self.adv_field_enabled(id) {
            self.adv_text_focus = None;
            return true;
        }
        if ch == 13 || ch == 27 {
            self.adv_text_focus = None;
            return true;
        }
        let mut handled = false;
        {
            let Some(slot) = (match id {
                ADV_F_A1 => Some(&mut self.adv_a1),
                ADV_F_A2USER => Some(&mut self.adv_a2_user),
                ADV_F_A2PASS => Some(&mut self.adv_a2_pw),
                ADV_F_F1ARGS => Some(&mut self.adv_f1.args),
                ADV_F_F2ARGS => Some(&mut self.adv_f2.args),
                ADV_F_F3ARGS => Some(&mut self.adv_f3.args),
                _ => None,
            }) else {
                return false;
            };
            if ch == 8 {
                slot.pop();
                handled = true;
            } else if ch >= 32 && ch != 127 {
                let max = match id {
                    ADV_F_A1 => 15,
                    ADV_F_A2USER => 20,
                    _ => 260,
                };
                if slot.chars().count() < max {
                    if let Some(c) = char::from_u32(ch as u32) {
                        let forbidden = match id {
                            ADV_F_A1 => {
                                matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                            }
                            ADV_F_A2USER => {
                                c.is_control()
                                    || matches!(
                                        c,
                                        '"' | '/'
                                            | '\\'
                                            | '['
                                            | ']'
                                            | ':'
                                            | ';'
                                            | '|'
                                            | '='
                                            | ','
                                            | '+'
                                            | '*'
                                            | '?'
                                            | '<'
                                            | '>'
                                            | '@'
                                    )
                            }
                            _ => false,
                        };
                        if !forbidden {
                            slot.push(c);
                            handled = true;
                        }
                    }
                }
            }
        }
        handled
    }

    /// 桌面 + 当前系统分区 = 重启准备态。
    pub fn prepare_mode(&self) -> bool {
        self.ctx == Ctx::Desktop
            && self
                .parts
                .get(self.part_sel)
                .map(|p| p.current)
                .unwrap_or(false)
    }

    /// PE 桌面态：直接把选中镜像写到选中分区（不重启）。
    pub(super) fn build_direct_task(
        &self,
    ) -> Result<(char, palingenesis_core::deploy::Task), String> {
        use palingenesis_core::hw::PartKind;
        let p = self.target().ok_or("没有选中目标分区")?.clone();
        let hw = self.hw.as_ref().ok_or("还没读到磁盘信息")?;
        let disk = hw
            .disks
            .iter()
            .find(|d| d.index == p.disk_index)
            .ok_or("找不到目标磁盘")?;
        let target_part = if p.number > 0 {
            p.number
        } else {
            disk.parts
                .iter()
                .position(|x| x.offset == p.offset)
                .map(|i| i as u32 + 1)
                .ok_or("在磁盘分区表里定位不到目标分区")?
        };
        let uefi = self.firmware_kind() == Some(palingenesis_core::hw::FirmKind::Uefi);
        let esp_part = if uefi {
            disk.parts
                .iter()
                .enumerate()
                .find(|(_, x)| x.kind == PartKind::Esp)
                .map(|(i, x)| if x.number > 0 { x.number } else { i as u32 + 1 })
        } else {
            None
        };
        if uefi && esp_part.is_none() {
            return Err("该磁盘没有 EFI 分区，无法重建 UEFI 引导".into());
        }
        let sig = palingenesis_core::hw::disk_signature(p.disk_index)
            .ok_or("读不到磁盘签名，已拒绝写入")?;
        let src = self.selected_source().ok_or("没有选中镜像")?;
        let img = self.selected_image().ok_or("没有选中要安装的版本")?;
        let path_bytes = src.path.as_bytes();
        if path_bytes.len() < 3 || path_bytes[1] != b':' {
            return Err("镜像必须在本机盘符上（不支持网络路径）".into());
        }
        let store = src.path.chars().next().unwrap_or('C');
        let rel = src.path[2..].to_string();
        let kind = match src.kind {
            Some(palingenesis_core::images::SourceKind::Iso) => "iso",
            Some(palingenesis_core::images::SourceKind::Wim) => "wim",
            Some(palingenesis_core::images::SourceKind::Esd) => "esd",
            Some(palingenesis_core::images::SourceKind::Swm) => "swm",
            None => "wim",
        };
        let mut image_parts: Vec<String> = Vec::new();
        if matches!(src.kind, Some(palingenesis_core::images::SourceKind::Swm)) {
            let parts = if src.parts.is_empty() {
                palingenesis_core::images::swm_parts(&src.path)
            } else {
                src.parts.clone()
            };
            for part in &parts {
                if part.len() < 3 || part.as_bytes()[1] != b':' {
                    return Err(format!("分卷路径无效：{part}"));
                }
                if !part
                    .chars()
                    .next()
                    .map(|c| c.eq_ignore_ascii_case(&store))
                    .unwrap_or(false)
                {
                    return Err("分卷镜像必须全部位于同一盘符".into());
                }
                image_parts.push(part[2..].to_string());
            }
        }

        let target_os_major = img
            .version
            .as_deref()
            .and_then(|v| v.split('.').next())
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let target_os_build = img
            .version
            .as_deref()
            .and_then(|v| v.split('.').nth(2))
            .and_then(|s| s.parse::<u32>().ok())
            .or(src.build)
            .unwrap_or(0);
        let target_arch = match img.arch {
            Some(0) => "x86",
            Some(5) => "arm",
            Some(9) => "amd64",
            Some(12) => "arm64",
            _ => "",
        }
        .to_string();
        let mut task = palingenesis_core::deploy::Task {
            mode: "deploy".into(),
            target_disk: p.disk_index,
            target_part,
            target_offset: p.offset,
            target_size: p.size_bytes,
            target_vol: p.vol.clone(),
            target_label: p.label.clone(),
            disk_sig: sig,
            disk_model: disk.model.clone().unwrap_or_default(),
            uefi,
            esp_part,
            image_rel: rel,
            image_parts,
            image_kind: kind.into(),
            image_index: img.index,
            image_sha256: String::new(),
            target_os_major,
            target_os_build,
            target_arch,
            custom_driver_dir: self.opt_driver_dir.clone().unwrap_or_default(),
            install: self.build_install_options(),
            edition: img.display_name.clone().unwrap_or_default(),
            storage_vol: format!("{store}:"),
            bcd_guid: String::new(),
            ramdisk_guid: String::new(),
            format_partition: self.opt_format_partition,
            add_boot: self.opt_add_boot,
            reboot_after: true,
            log_level: self.dd_sel[DD_SET_LOG as usize] as u8,
            ..Default::default()
        };
        // 存储/镜像盘永远在 G9/护航保护清单内。
        if let Some(sd) = self.hw.as_ref().and_then(|hw| {
            hw.disks.iter().find(|d| {
                d.parts
                    .iter()
                    .any(|x| x.letter.map(|c| c.eq_ignore_ascii_case(&store)).unwrap_or(false))
            })
        }) {
            let id = palingenesis_core::escort::disk_stable_id(
                sd,
                palingenesis_core::hw::disk_signature(sd.index),
            );
            let escort_explicit = task.install.full_disk_wipe
                && task.install.escort_disk_ids.iter().any(|x| x == &id);
            if !escort_explicit && !task.install.protected_disk_ids.contains(&id) {
                task.install.protected_disk_ids.push(id.clone());
            }
            if !escort_explicit {
                task.install.escort_disk_ids.retain(|x| x != &id);
            }
            task.install.g9_disk_ids.retain(|x| x != &id);
        }
        Ok((store, task))
    }

    /// PE 桌面态部署：后台线程跑「格式化 → 应用 → 重建引导」，界面读 pe_prog。
    pub fn start_pe_direct_deploy(&mut self) {
        if self.qa_sim {
            self.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(
                palingenesis_core::deploy::PeProgress {
                    phase: 0,
                    msg: "QA 模拟环境：不会执行真实部署".into(),
                    err: Some("QA 模拟环境：不会执行真实部署".into()),
                    ..Default::default()
                },
            )));
            return;
        }
        if self.pe_deploy_running() {
            // 同一时间只允许一个部署 worker；重复点“开始部署”不能丢出第二个。
            return;
        }
        if let Some(h) = self.pe_task_worker.take() {
            let _ = h.join(); // 已完成的上一次 worker 在这里收尾
        }
        palingenesis_core::deploy::reset_pe_cancel();
        let (store, task) = match self.build_direct_task() {
            Ok(v) => v,
            Err(e) => {
                self.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(
                    palingenesis_core::deploy::PeProgress {
                        phase: 0,
                        err: Some(e),
                        ..Default::default()
                    },
                )));
                return;
            }
        };
        let prog = std::sync::Arc::new(std::sync::Mutex::new(
            palingenesis_core::deploy::PeProgress {
                phase: 0,
                pct: 0.0,
                msg: "准备部署…".into(),
                ..Default::default()
            },
        ));
        self.pe_prog = Some(prog.clone());
        self.pe_reboot_due = false;
        self.pe_reboot_attempted = false;
        // 必须保存 JoinHandle：关窗保护 / active_tasks / 取消后等待都靠它识别部署是否还在进行。
        let worker = std::thread::spawn(move || {
            let _ = palingenesis_core::deploy::run_direct(&task, store, &prog);
        });
        self.pe_task_worker = Some(worker);
    }
}
