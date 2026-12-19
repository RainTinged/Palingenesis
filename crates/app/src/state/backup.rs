//! AppState 的备份相关方法（由 state.rs 的 impl 拆出，P3 结构整理）。
//! 只做状态读取/备份环境快照；真实备份仍沿用现有动作与 BkJob 流程。

use super::*;

impl AppState {
    /// 默认注册表备份目录：跟着存储分区（非目标分区）走，不写将被格式化的目标盘。
    /// 存储分区选法与 `build_setup_job` 保持一致；硬件快照未到时退回软件所在盘。
    pub fn reg_backup_default_dir(&self) -> String {
        let store = self
            .target()
            .and_then(|p| pick_store_part(&self.parts, p))
            .and_then(|x| x.letter)
            .unwrap_or_else(|| {
                self.exe_drive
                    .chars()
                    .next()
                    .unwrap_or('C')
                    .to_ascii_uppercase()
            });
        format!(
            "{store}:{}",
            palingenesis_core::options::REG_BACKUP_SUBDIR
        )
    }

    /// 设置页显示的注册表备份位置：自定义优先，否则显示当前存储分区的完整默认路径。
    pub fn reg_backup_preview_dir(&self) -> String {
        let d = self.reg_backup_dir.trim();
        if d.is_empty() {
            self.reg_backup_default_dir()
        } else {
            d.to_string()
        }
    }

    /// 本次备份的输出文件名：`backup-C-yyyymmdd-HHMM.wim`（按开始时刻生成）。
    pub fn bk_file_name(&self) -> String {
        // P2-18：备份名精确到秒，减少同一分钟内连续备份的撞名（仍有 -2/-3 后缀兜底）。
        let (y, mo, d, h, mi, sec, _) = palingenesis_core::now_local_full();
        format!("backup-C-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{sec:02}.wim")
    }

    /// 输出路径 + 文件名；重名时自动加 `-2`、`-3`，不覆盖旧备份。
    pub fn bk_output_path(&self) -> (String, String) {
        let dir = self.bk_dir.trim_end_matches('\\');
        let base = self.bk_file_name();
        let stem = base.trim_end_matches(".wim").to_string();
        let mut name = base.clone();
        let mut path = format!("{dir}\\{name}");
        let mut n = 2;
        while std::path::Path::new(&path).exists()
            || std::path::Path::new(&format!("{path}.part")).exists()
            || std::path::Path::new(&format!("{path}.sha256")).exists()
        {
            name = format!("{stem}-{n}.wim");
            path = format!("{dir}\\{name}");
            n += 1;
        }
        (path, name)
    }

    /// 预计输出大小：按 C: 已用量估算；实际大小以捕获完成后的 WIM 为准。
    pub fn bk_estimate_gb(&self) -> u32 {
        self.bk_source_gb()
            .map(|(_, used)| ((used as f32) * 0.6).round() as u32)
            .unwrap_or(crate::screens::BK_SIZE_GB)
            .max(1)
    }

    /// 真实捕获源：生产固定 C:；debug 下可用 `PAL_BK_SRC` 指到测试小目录。
    pub(super) fn bk_source_path(&self) -> String {
        #[cfg(debug_assertions)]
        {
            if let Ok(p) = std::env::var("PAL_BK_SRC") {
                let p = p.trim();
                if !p.is_empty() {
                    return p.to_string();
                }
            }
        }
        "C:\\".to_string()
    }

    /// 只有卷根（`C:\`）才需要 VSS 快照；测试目录不需要。
    pub(super) fn bk_needs_snapshot(source: &str) -> bool {
        let t = source.trim_end_matches('\\');
        t.len() == 2 && t.as_bytes().get(1) == Some(&b':')
    }

    /// 目标目录真实可用性（存在 / 缺失但可建 / 不可写 / 不可达）。
    pub fn bk_dir_state(&self) -> palingenesis_core::dl::DirState {
        palingenesis_core::dl::dir_state(&self.bk_dir)
    }

    /// 目标卷的剩余空间（字节）。目录可能还没建，所以失败时退回盘符根。
    pub fn bk_free_bytes(&self) -> Option<u64> {
        let d = self.bk_dir.trim();
        if let Some((_, free)) = palingenesis_core::dl::volume_space(d) {
            return Some(free);
        }
        let vol = d.get(0..2)?;
        if vol.as_bytes().get(1) == Some(&b':') {
            palingenesis_core::dl::volume_space(format!("{vol}\\")).map(|(_, free)| free)
        } else {
            None
        }
    }

    /// C: 分区的真实规模（总 GB, 已用 GB）。
    /// 优先用硬件快照（能拿到分区归属），快照没到（debug 非提权）时直接问卷本身——
    /// `GetDiskFreeSpaceExW` 不需要管理员权限，这样「已用 / 总量」不会是编造值。
    pub fn bk_source_gb(&self) -> Option<(u32, u32)> {
        if let Some(p) = self.parts.iter().find(|p| p.vol.eq_ignore_ascii_case("C:")) {
            let total = (p.size_bytes >> 30) as u32;
            if total > 0 {
                let free = p.free_bytes.map(|b| (b >> 30) as u32).unwrap_or(p.free_gb);
                return Some((total, total.saturating_sub(free)));
            }
        }
        let (total, free) = palingenesis_core::dl::volume_space("C:\\")?;
        let total = (total >> 30) as u32;
        if total == 0 {
            return None;
        }
        let free = (free >> 30) as u32;
        Some((total, total.saturating_sub(free)))
    }

    /// 备份页环境快照（目录可写 / 目标卷剩余 / 源分区规模）。
    /// paint 只读缓存，不再每帧在目标盘写临时探测文件；目录变化、定时器或动作时才刷新。
    /// 开始备份等真正执行动作仍走 `bk_dir_state` / `bk_free_bytes` 的实时检查。
    pub fn bk_env_snapshot(&mut self, busy: bool) -> BkEnv {
        const BK_ENV_TTL: std::time::Duration = std::time::Duration::from_millis(2000);
        let stale = self.bk_env.is_none()
            || self.bk_env_dir != self.bk_dir
            || self.bk_env_at.is_none_or(|t| t.elapsed() >= BK_ENV_TTL);
        if stale {
            let dir_state = if busy {
                // 写入/校验期间目标已锁定：保留以前的行为，不真写临时文件。
                palingenesis_core::dl::DirState::Ready
            } else {
                self.bk_dir_state()
            };
            let env = BkEnv {
                dir_state,
                free_bytes: self.bk_free_bytes(),
                source_gb: self.bk_source_gb(),
            };
            self.bk_env_dir = self.bk_dir.clone();
            self.bk_env_at = Some(std::time::Instant::now());
            self.bk_env = Some(env);
        }
        self.bk_env
            .clone()
            .unwrap_or(BkEnv {
                dir_state: palingenesis_core::dl::DirState::Missing,
                free_bytes: None,
                source_gb: None,
            })
    }

    /// 备份页空闲定时器（1s）：快照过期才探测；只在内容变化时请求重绘。
    pub fn bk_env_tick(&mut self) -> bool {
        if self.page != PAGE_BACKUP {
            return false;
        }
        let busy = self.backup.as_ref().map(|b| b.busy()).unwrap_or(false);
        let before = self.bk_env.clone();
        let after = self.bk_env_snapshot(busy);
        before.as_ref() != Some(&after)
    }

    /// 按当前目标直接开始一次备份（失败态换完位置后调用）。
    pub fn start_backup(&mut self) {
        let _ = self.do_action(Action::StartBackup);
    }

}
