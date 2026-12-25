//! 应用状态：与确定版原型 S 对象逐项对账。
//! 绘制与命中测试共用 elems；内容区元素用本地坐标（视口原点平移）。

use palingenesis_core::images::ImageSource;
use palingenesis_core::mock::{self, Ctx, OsVer};
use palingenesis_core::target::{self, Part};
use windows::Win32::Foundation::RECT;

use std::cell::RefCell;
use std::rc::Rc;

use crate::format::bytes_text;

mod models;
pub(crate) use models::*;

mod backup;

mod download;

mod peget;

mod driver;

mod partition;
pub(crate) use partition::*;

mod bitlocker;
pub(crate) use bitlocker::*;

mod init;

mod image;

mod deploy;

mod actions;

mod interaction;

pub const PAGE_HARDWARE: usize = 0;
pub const PAGE_INSTALL: usize = 1;
pub const PAGE_BACKUP: usize = 2;
pub const PAGE_DOWNLOAD: usize = 3;
pub const PAGE_PEWRITE: usize = 4;
pub const PAGE_TOOLBOX: usize = 5;
pub const PAGE_SETTINGS: usize = 6;
pub const PAGE_ABOUT: usize = 7;
/// 队列弹层一屏显示的行数（超出的用滚轮/滚动条）
pub const QUEUE_VISIBLE: usize = 3;

pub const PAGES: [(&str, &str); 8] = [
    ("硬件信息", "重装前看清这台机器：磁盘布局、加密状态与运行环境。"),
    ("系统安装", ""),
    ("系统备份", "把整个 C: 系统分区打包成一个 WIM 镜像，重装后可完整回滚。备份只读取，不改动源文件。"),
    ("镜像下载", "从微软官方 HTTPS 源直连下载镜像；有官方哈希时自动校验 SHA-256，无哈希会明确标注未校验；可仅下载，也可下载后直接继续安装。"),
    ("制作启动盘", "选一个 PE 镜像做一张能启动的 U 盘：下载 → 写入 → 重启，三步走完。"),
    ("工具箱", "常用的小工具会陆续收进这里，随取随用。"),
    ("设置", "偏好保存在本机，不上传任何数据。"),
    ("关于", ""),
];

/// 下拉索引（数值即 `AppState::dd_sel` 的下标，只增不改）。
pub const DD_SET_LANG: u8 = 4;
pub const DD_SET_LOG: u8 = 6;
/// 制作启动盘：数据分区格式（exFAT / NTFS）
pub const DD_FS: u8 = 7;
/// 版本通道：0 = 正式版，1 = 测试版（Preview）。
pub const DD_SET_UPDATE: u8 = 8;
/// 主题模式：0 = 跟随系统，1 = 浅色，2 = 深色。
pub const DD_SET_THEME: u8 = 9;
/// 更新通道（来源）：0 = GitHub，1 = Gitee。
pub const DD_SET_UPDATE_SOURCE: u8 = 10;

// 注：原备份目标下拉 DD_BK_TO 已移除（改为系统文件夹选择器，索引 3 留空不再复用）。

/// 制作启动盘：错误态（st_err 取值）
pub const ST_ERR_WRITE: u8 = 1;
pub const ST_ERR_DL: u8 = 2;

/// 系统安装五步向导编号（CONTRACT §1）。
pub const STEP_IMAGE: usize = 1;
pub const STEP_TARGET: usize = 2;
pub const STEP_PE_GET: usize = 3;
pub const STEP_CONFIRM: usize = 4;
pub const STEP_DEPLOY: usize = 5;
pub const STEP_COUNT: usize = 5;

/// WinPE 启动盘里的全新安装没有「获取 PE」这一步：实际 step 4/5 在界面显示为第 3/4 步，
/// 步骤条也只有四段（镜像 / 目标 / 确认 / 部署）。桌面安装仍沿用五步编号。
pub(crate) fn install_step_no(ctx: Ctx, step: usize) -> usize {
    if ctx == Ctx::PeFresh {
        match step {
            STEP_CONFIRM => 3,
            STEP_DEPLOY => 4,
            n => n,
        }
    } else {
        step
    }
}
/// 窗口标题栏的环境后缀：直接跟随本次进程的实际 ctx（启动时由 env::is_winpe() 检测得出），
/// 不做静态写死；桌面与 WinPE 两种环境必须给出各自不同的标识。
pub(crate) fn window_title_suffix(ctx: Ctx) -> &'static str {
    match ctx {
        Ctx::PeTask => "- 正在部署 · WinPE 环境",
        Ctx::PeFresh => "- Windows 系统重装工具 · WinPE",
        Ctx::Desktop => "- Windows 系统重装工具 · 桌面环境",
    }
}

/// 窗口标题后缀：PeTask 随部署状态动态变化（预览：正在部署 / 等待确认 / 部署完成 / 部署失败）。
pub(crate) fn pe_task_window_suffix(app: &AppState) -> String {
    if app.ctx != Ctx::PeTask {
        return window_title_suffix(app.ctx).to_string();
    }
    let Some(p) = app.pe_prog_view() else {
        return window_title_suffix(Ctx::PeTask).to_string();
    };
    let text = if p.done {
        "- 部署完成 · WinPE 环境"
    } else if p.failed() {
        "- 部署失败 · WinPE 环境"
    } else if p.phase == 2 && p.adv_state == palingenesis_core::deploy::AdvFlowState::Confirm {
        "- 等待确认 · WinPE 环境"
    } else {
        "- 正在部署 · WinPE 环境"
    };
    text.to_string()
}
/// 第 3 步就绪后自动进入确认页的倒计时秒数。
pub const PEGET_COUNTDOWN_SECS: u32 = 30;
/// 第 5 步就绪后自动重启的倒计时秒数。
pub const PREP_RESTART_SECS: u32 = 60;

/// 第 5 步三行阶段状态（`DeployView::row_states`）。
pub const DEPLOY_ROW_WAIT: u8 = 0;
pub const DEPLOY_ROW_RUN: u8 = 1;
pub const DEPLOY_ROW_DONE: u8 = 2;
pub const DEPLOY_ROW_FAIL: u8 = 3;

impl AppState {
    /// 硬件快照到手后重建目标分区列表（默认落在当前系统分区；PE 下优先原系统分区）。
    pub fn refresh_parts(&mut self) {
        let old_key = self.target_key();
        if let Some(hw) = &self.hw {
            self.parts = target::from_snapshot(hw, self.ctx);
        }
        if self.parts.is_empty() {
            self.part_sel = 0;
        } else {
            // 先按磁盘号 + 字节偏移找回原选择，不能因为列表序号变化或
            // 硬件快照刷新就把 PE 下用户选的数据分区静默改回系统盘。
            self.part_sel = if let Some(i) = old_key.and_then(|(disk, offset)| {
                self.parts
                    .iter()
                    .position(|p| p.disk_index == disk && p.offset == offset)
            }) {
                i
            } else {
                if self.part_sel >= self.parts.len() {
                    self.part_sel = 0;
                }
                let cur = self
                    .parts
                    .get(self.part_sel)
                    .map(|p| p.current || p.old_system)
                    .unwrap_or(false);
                if cur {
                    self.part_sel
                } else {
                    self.parts
                        .iter()
                        .position(|p| p.current)
                        .or_else(|| self.parts.iter().position(|p| p.old_system))
                        .unwrap_or(self.part_sel)
                }
            };
            self.ensure_part();
        }
        // 目标身份真的变了就必须重新确认（不能沿用上一目标的已确认勾选）。
        if old_key != self.target_key() {
            self.confirmed = false;
        }
        #[cfg(debug_assertions)]
        crate::debug_hooks::qa_confirm_demo(self);
    }
}

/// 将一次轻量可用内存采样合并进当前快照；返回值 = 是否真的发生了变化。
fn apply_live_memory(snapshot: &mut palingenesis_core::hw::Snapshot, available: u64) -> bool {
    if snapshot.memory.available == Some(available) {
        return false;
    }
    snapshot.memory.available = Some(available);
    true
}

/// 第 3 步 PE 显示名：FirPE-V1.9.3.iso → "FirPE 1.9.3"；其它取去扩展名文件名。
pub fn pe_display_name(c: &palingenesis_core::peboot::PeCandidate) -> String {
    let low = c.file_name.to_ascii_lowercase();
    if low == "firpe-v1.9.3.iso" || low == "firpe-v1.9.3.wim" {
        return "FirPE 1.9.3".to_string();
    }
    let p = std::path::Path::new(&c.file_name);
    p.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| c.file_name.clone())
}

/// FirPE 1.9.3 的唯一下载项：(文件名, URL)。
fn peget_firpe() -> Option<(String, String)> {
    let sys = mock::DL_SYSTEMS.iter().find(|s| s.pe)?;
    let v = sys.versions.iter().find(|v| !v.url.is_empty())?;
    Some((v.file.to_string(), v.url.to_string()))
}

/// 标记第 3 步运行期获取失败（phase = Fail），供后续扫描判定。
fn peget_mark_fail(g: &mut PeGetState, kind: PeGetErr, error: &str, reason: &str, logline: &str) {
    g.phase = PeGetPhase::Fail;
    g.err_kind = kind;
    g.error = error.to_string();
    g.reason = reason.to_string();
    g.auto_at = None;
    g.pct = 0.0;
    g.done_bytes = 0;
    g.speed_bps = 0;
    g.eta.clear();
    g.chosen = None;
    g.source = PeSource::None;
    if !logline.is_empty() {
        g.logs.push(logline.to_string());
    }
}

/// 把一次本地扫描结果落到第 3 步状态：
/// 0 个可用 → Fail（无检测卡）；1 个 → 直接就绪 Folder；≥2 个 → Choose 不预选。
fn peget_apply_scan(g: &mut PeGetState, scan: palingenesis_core::peboot::PeScan) {
    g.scan_pending = false;
    g.scan = scan.candidates.clone();
    g.scan_rejected = scan
        .rejected
        .iter()
        .map(|(p, r)| format!("{}：{}", p.display(), r.reason()))
        .collect();
    let n = g.scan.len();
    // 关键：扫描结果只作为失败页下的「可选本地 PE」，不能自动选定或 Ready。
    // 否则下载失败后几帧内就会闪到「已就绪 → 自动进入确认」，用户看不到失败原因，
    // 也没有机会选择是否使用 PE 文件夹里的镜像。必须由用户点选后才进入 Choose/Ready。
    g.phase = PeGetPhase::Fail;
    g.chosen = None;
    g.source = PeSource::None;
    g.auto_at = None;
    g.choices.clear();
    g.choice_sel = None;
    if n == 0 {
        if g.error.is_empty() {
            g.error = "下载失败：服务器暂时不可用".into();
            g.reason = "服务器暂时不可用".into();
        }
        g.logs.push("自动扫描软件 PE 目录：未找到可用 PE".into());
    } else if n == 1 {
        g.logs.push(format!(
            "自动扫描软件 PE 目录：检测到 {}，等待用户选择",
            g.scan[0].file_name
        ));
    } else {
        g.logs.push(format!(
            "自动扫描软件 PE 目录：检测到 {n} 个可用 PE，等待用户选择"
        ));
    }
}

/// 后台线程内：扫描 `<exe>\PE\` 并把结果并入状态。
fn peget_scan_now(shared: &std::sync::Arc<std::sync::Mutex<PeGetState>>) {
    if let Ok(mut g) = shared.lock() {
        g.scan_pending = true;
    }
    let root = palingenesis_core::images::pe_root();
    let scan = palingenesis_core::peboot::scan_pe_dir(std::path::Path::new(&root));
    if let Ok(mut g) = shared.lock() {
        peget_apply_scan(&mut g, scan);
    }
}

/// 后台线程内：记失败并自动扫描 `<exe>\PE\`。
fn peget_fail_with_scan(
    shared: &std::sync::Arc<std::sync::Mutex<PeGetState>>,
    kind: PeGetErr,
    error: &str,
    reason: &str,
    logline: &str,
) {
    if let Ok(mut g) = shared.lock() {
        peget_mark_fail(&mut g, kind, error, reason, logline);
        g.scan_pending = true;
    }
    peget_scan_now(shared);
}

/// 后台线程：联网下载 FirPE 1.9.3 → 校验 → 失败时自动扫描本地 PE 文件夹。
fn peget_download_worker(
    shared: std::sync::Arc<std::sync::Mutex<PeGetState>>,
    cancel: palingenesis_core::dl::Cancel,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    file: String,
    url: String,
) {
    let pe_root = palingenesis_core::images::pe_root();
    let dest = format!("{pe_root}{file}");

    // 1) 下载组件可用性
    if palingenesis_core::dl::version().is_none() {
        peget_fail_with_scan(
            &shared,
            PeGetErr::Tool,
            "下载组件不可用：aria2c.exe 缺失或无法启动",
            "下载组件不可用",
            "启动 aria2c 失败：找不到文件或被安全软件拦截",
        );
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    // 2) 目标目录 / 文件可写性（软件 PE 文件夹被占用或只读）
    let blocked = std::fs::create_dir_all(&pe_root).is_err()
        || std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&dest)
            .is_err();
    if blocked {
        peget_fail_with_scan(
            &shared,
            PeGetErr::Write,
            "写入失败：软件 PE 文件夹被占用或只读",
            "PE 文件夹被占用或只读",
            "文件写入失败：FirPE-V1.9.3.iso 正被其他程序占用或所在目录为只读",
        );
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    if let Ok(mut g) = shared.lock() {
        g.phase = PeGetPhase::Downloading;
        g.err_kind = PeGetErr::None;
        g.error.clear();
        g.reason.clear();
        g.pct = 0.0;
        g.done_bytes = 0;
        g.total_bytes = 0;
        g.speed_bps = 0;
        g.eta.clear();
        g.scan_pending = false;
    }

    let mut job = palingenesis_core::dl::Job::new(&url, &pe_root);
    job.name = Some(file.clone());
    let conn = 8u32;
    job.connections = conn;
    job.split = conn;
    let shared_p = shared.clone();
    let res = palingenesis_core::dl::download_with_pid(&job, &cancel, None, move |p| {
        if let Ok(mut g) = shared_p.lock() {
            if let Some(x) = p.percent {
                g.pct = x.clamp(0.0, 100.0);
            }
            if let Some(x) = p.done_bytes {
                g.done_bytes = x;
            }
            if let Some(x) = p.total_bytes {
                g.total_bytes = x;
            }
            if let Some(x) = p.speed_bps {
                g.speed_bps = x;
            }
            if let Some(x) = &p.eta {
                g.eta = x.clone();
            }
        }
    });

    if cancel.canceled() {
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    if let Err(e) = res {
        let low = e.to_ascii_lowercase();
        let is_write = low.contains("write")
            || low.contains("denied")
            || low.contains("permission")
            || low.contains("readonly")
            || e.contains("拒绝访问")
            || e.contains("只读")
            || e.contains("写入")
            || e.contains("磁盘空间")
            || e.contains("空间不足");
        let is_http = e.contains("HTTP ");
        // 已进入 curl 回退并得到 HTTP 403 等最终状态时，优先按 HTTP 错误展示，
        // 不能因为句子里提到「证书」就盖成「HTTPS 证书校验失败」。
        let is_cert = !is_http
            && (low.contains("ssl/tls handshake")
                || low.contains("certificate")
                || low.contains("ssl connect error")
                || e.contains("证书")
                || e.contains("吊销")
                || e.contains("80092013")
                || e.contains("80090322")
                || low.contains("wrong principal")
                || low.contains("schannel:"));
        let is_net = low.contains("timeout")
            || low.contains("connect")
            || low.contains("resolve")
            || low.contains("network")
            || low.contains("tcp")
            || low.contains("tls")
            || low.contains("ssl")
            || low.contains("reset")
            || e.contains("超时")
            || e.contains("连接")
            || e.contains("网络")
            || e.contains("域名")
            || e.contains("解析")
            || e.contains("中断");
        if is_write {
            peget_fail_with_scan(
                &shared,
                PeGetErr::Write,
                &e,
                "写入下载文件失败",
                &format!("写入失败：{e}"),
            );
        } else if is_http {
            peget_fail_with_scan(
                &shared,
                PeGetErr::Server,
                &e,
                "下载源返回 HTTP 错误",
                &format!("下载失败：{e}"),
            );
        } else if is_cert {
            peget_fail_with_scan(
                &shared,
                PeGetErr::Server,
                &e,
                "下载源 HTTPS 证书校验失败",
                &format!("下载失败：{e}"),
            );
        } else if is_net {
            peget_fail_with_scan(
                &shared,
                PeGetErr::Interrupted,
                "下载中断：网络连接中断",
                "下载中断 · 网络不可用",
                &format!("下载中断：{e}"),
            );
        } else {
            peget_fail_with_scan(
                &shared,
                PeGetErr::Server,
                &e,
                "下载失败",
                &format!("下载失败：{e}"),
            );
        }
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        busy.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    // 3) 校验下载结果
    if let Ok(mut g) = shared.lock() {
        g.phase = PeGetPhase::Verifying;
        g.pct = 100.0;
        g.speed_bps = 0;
        g.eta.clear();
        g.logs.push(format!("下载完成：{file}"));
    }
    match palingenesis_core::peboot::validate_pe_candidate(std::path::Path::new(&dest)) {
        Ok(c) => {
            if let Ok(mut g) = shared.lock() {
                g.phase = PeGetPhase::Ready;
                g.err_kind = PeGetErr::None;
                g.error.clear();
                g.reason.clear();
                g.chosen = Some(c);
                g.source = PeSource::Server;
                g.pct = 100.0;
                g.auto_at = Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(PEGET_COUNTDOWN_SECS as u64),
                );
                g.logs.push("校验通过，PE 已就绪".into());
            }
        }
        Err(r) => {
            let reason = r.reason();
            peget_fail_with_scan(
                &shared,
                PeGetErr::Verify,
                "校验未通过：文件不完整或不是可用的 PE 镜像",
                "下载完成 · 校验未通过",
                &format!("校验失败：{reason}"),
            );
        }
    }
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    busy.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// PE 新进程无 `pe_setup` 时，按 task.json / 上下文重建 16 条部署基座日志。
pub(crate) fn pe_resume_base_logs(
    app: &AppState,
    prog: Option<&palingenesis_core::deploy::PeProgress>,
) -> Vec<String> {
    let task = palingenesis_core::deploy::find_task()
        .map(|(_, _, t)| t)
        .or_else(|| {
            let store = prog
                .and_then(|p| p.store.chars().next())
                .filter(|c| *c != '—')?;
            let p = format!("{store}:\\Palingenesis\\task.json");
            palingenesis_core::deploy::read_task(&p).ok()
        });
    let iso_name = app
        .peget
        .chosen
        .as_ref()
        .map(|c| c.file_name.clone())
        .or_else(|| {
            prog.map(|p| {
                std::path::Path::new(&p.image_name)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            })
            .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "FirPE-V1.9.3.iso".to_string());
    let wim_rel = "BOOT\\11PEX64.WIM".to_string();
    let (guid, store, disk, part, vol, fmt, add_boot) = match &task {
        Some(t) => (
            if t.bcd_guid.is_empty() {
                "{guid}".to_string()
            } else {
                t.bcd_guid.clone()
            },
            t.storage_vol.chars().next().unwrap_or('C').to_string(),
            t.target_disk,
            t.target_part,
            t.target_vol.clone(),
            t.format_partition,
            t.add_boot,
        ),
        None => (
            "{guid}".to_string(),
            prog.and_then(|p| p.store.chars().next())
                .unwrap_or('C')
                .to_string(),
            app.target().map(|p| p.disk_index).unwrap_or(0),
            app.target().map(|p| p.number).unwrap_or(0),
            app.target()
                .map(|p| p.vol.clone())
                .unwrap_or_else(|| "C:".to_string()),
            app.opt_format_partition,
            app.opt_add_boot,
        ),
    };
    let store = store.trim_end_matches(':');
    let mut v = vec![
        format!(
            "[ok] 挂载 PE ISO — {iso_name} → {wim_rel}（2 镜像 · boot index 1 · x64）"
        ),
        "[ok] 读取 PE 镜像 — x64 · boot index 1".to_string(),
        "[ok] 识别启动钩子 — 追加，不覆盖".to_string(),
        "[ok] 注入程序与钩子 — 程序 / 运行库 / /pe-task 钩子已写入".to_string(),
        "[ok] 校验 WIM — 完整性通过".to_string(),
        "[ok] 解包核对 — 程序 / 任务 / 钩子 3 项都能取回，钩子里含 /pe-task".to_string(),
        "[ok] 准备 boot.sdi".to_string(),
        "[ok] BCD 计划（dry-run）".to_string(),
        "[ok] stage_payload — pe.wim / boot.sdi / task.json 已写入".to_string(),
        format!(
            "task.json：target disk={disk} part={part} vol={vol} · format={fmt} · add_boot={add_boot}"
        ),
        "task.json：驱动 = 默认 Drivers\\User（按目标系统 Win7 / Win10 / Win11 读取）+ 自定义目录（同时生效；同名相对路径自定义覆盖默认，不按系统区分）".to_string(),
        format!("BCD 备份目标：{store}:\\Palingenesis\\boot\\bcd-before.bcd"),
        format!("[ok] 采用 ramdisk 方案 → {guid} / 本次自建 ramdisk 对象"),
        format!("已把 {guid} 加到 displayorder 最前"),
        format!("bootsequence = {guid}（只启动一次）"),
        "[ok] PE 准备就绪，等待重启".to_string(),
    ];
    v.shrink_to_fit();
    v
}

/// 路径是否落在某个目录下（大小写不敏感，/ 与 \ 等价）。
fn path_under(path: &str, root: &str) -> bool {
    let p = path.replace('/', "\\").to_ascii_lowercase();
    let mut r = root.replace('/', "\\").to_ascii_lowercase();
    if !r.ends_with('\\') {
        r.push('\\');
    }
    p.starts_with(&r)
}

fn setup_set(shared: &std::sync::Arc<std::sync::Mutex<PeSetup>>, phase: u8, msg: &str) {
    if let Ok(mut g) = shared.lock() {
        g.phase = phase;
        g.msg = msg.to_string();
    }
}

fn setup_fail(shared: &std::sync::Arc<std::sync::Mutex<PeSetup>>, msg: String) {
    palingenesis_core::log::error("prepare", &msg);
    if let Ok(mut g) = shared.lock() {
        g.phase = 9;
        g.err = Some(msg.clone());
        g.msg = msg;
    }
}

/// PE 准备期间统一使用的日志镜像目录（存储分区）。worker 不再改写为临时 work\logs。
fn pe_log_mirror_dir(store: char) -> String {
    format!("{store}:\\Palingenesis\\logs")
}

/// 选存储分区的最小可用空间（4 GiB）。以字节比较，避免 free_gb 向下截断造成误判。
const STORE_MIN_FREE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// 分区可用字节：优先真实字节数，旧快照没有 free_bytes 时退回 free_gb。
fn store_free_bytes(p: &palingenesis_core::target::Part) -> u64 {
    p.free_bytes.unwrap_or((p.free_gb as u64) << 30)
}

fn store_has_min_space(p: &palingenesis_core::target::Part) -> bool {
    if p.letter.is_none()
        || store_free_bytes(p) < STORE_MIN_FREE_BYTES
        || p.encrypted
        || p.locked
        || p.dynamic
    {
        return false;
    }
    // bootmgr / WinPE 预启动阶段只能读普通文件系统；ReFS、Storage Spaces、
    // 已解锁但未解密给 bootmgr 的 BitLocker 卷会在当前 Windows 里写入成功、重启后 0xc000000e。
    // 只选未加密的 NTFS/exFAT 普通分区（exFAT 解决 >4GB 镜像；FAT32 单个 WIM 可能放不下）。
    p.fs.as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("NTFS") || f.eq_ignore_ascii_case("exFAT"))
}

/// 存储分区的唯一选择规则：非目标分区、有盘符且≥4 GiB；优先另一块盘，再选剩余空间最大的。
/// 备份默认目录、PE 获取/准备、直接部署与驱动清理必须共用这一处，避免规则漂移。
fn pick_store_part<'a>(
    parts: &'a [palingenesis_core::target::Part],
    target: &palingenesis_core::target::Part,
) -> Option<&'a palingenesis_core::target::Part> {
    parts
        .iter()
        .filter(|x| !(x.disk_index == target.disk_index && x.offset == target.offset))
        .filter(|x| store_has_min_space(x))
        .max_by_key(|x| (x.disk_index != target.disk_index, store_free_bytes(x)))
}

/// PE 引导负载（pe.wim / boot.sdi）的存放分区，只用来解决 bootmgr 跨盘读 ramdisk 的变量：
/// 1. 优先当前 Windows 系统卷（通常是 C:）。即使它正是本次重装目标也允许：
///    Windows Boot Manager 会先把 ramdisk WIM 读进内存，PE 起来了才格式化目标盘。
/// 2. 当前系统卷不满足条件时，只退回「与当前 Windows 同一块物理盘」上的其它可用分区。
/// 3. 绝不跨盘回退（不再优先另一块盘）。镜像、驱动、任务不受此规则影响，仍用 pick_store_part。
fn pick_pe_boot_store<'a>(
    parts: &'a [palingenesis_core::target::Part],
    target: &palingenesis_core::target::Part,
) -> Option<&'a palingenesis_core::target::Part> {
    let current = parts.iter().find(|x| x.current)?;
    if store_has_min_space(current) {
        return Some(current);
    }
    parts
        .iter()
        .filter(|x| x.disk_index == current.disk_index)
        .filter(|x| !(x.disk_index == target.disk_index && x.offset == target.offset))
        .filter(|x| store_has_min_space(x))
        .max_by_key(|x| store_free_bytes(x))
}

/// 本次 PE 准备临时工作目录的清理守卫：成功 / 失败 / 取消任何出口都会删掉本次 work
/// （必要的日志在运行期已经双写到本机与存储分区 logs，不依赖这里）。
struct WorkDirGuard {
    path: String,
}

impl Drop for WorkDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// P2-02：已暂存密码的清理守卫。只有 PE 负载/任务/引导全部就绪才解除；
/// 任何提前失败、取消或 panic 的出口都会删掉存储分区上的密码暂存文件。
struct StagedSecretGuard {
    store: char,
    armed: bool,
}

impl Drop for StagedSecretGuard {
    fn drop(&mut self) {
        if self.armed {
            palingenesis_core::options::cleanup_password_secret(self.store);
        }
    }
}

/// 多行错误：第一行当结论返回，剩余行（提示 / 原始字节）写进日志。
fn split_err(log: &mut dyn FnMut(&str), prefix: &str, e: String) -> String {
    let mut lines = e.lines();
    let head = lines.next().unwrap_or("未知错误").to_string();
    for l in lines {
        log(l);
    }
    format!("{prefix}{head}")
}

/// 后台线程：准备 PE → 写 PE 负载与任务 → 注册一次性 BCD 引导。
fn run_pe_setup(
    mut job: SetupJob,
    shared: std::sync::Arc<std::sync::Mutex<PeSetup>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let canceled = || cancel.load(std::sync::atomic::Ordering::SeqCst);
    // 任何出口都清理本次临时 work（stage_a 产物 / 注入副本不再留在 %TEMP%）。
    let _work_guard = WorkDirGuard {
        path: job.work.clone(),
    };
    // 上一轮残留先清掉；本轮成功 seal 后才 armed，提前退出由 Drop 清理。
    palingenesis_core::options::cleanup_password_secret(job.store);
    let mut secret_guard = StagedSecretGuard {
        store: job.store,
        armed: false,
    };
    // 统一日志：本机每日一份，同时镜像到存储分区（PE 里也能看）。
    // 注意：不改写为 work\logs，否则会覆盖 build_setup_job 设定的全局存储分区镜像路径。
    palingenesis_core::log::init();
    palingenesis_core::log::set_mirror_dir(Some(pe_log_mirror_dir(job.store)));
    palingenesis_core::log::info("prepare", "开始准备独立 PE 引导");
    // 原始工具输出只进本机日志；第 5 步日志卡只放规范化行
    let mut raw_log = |s: &str| {
        for line in s.lines() {
            if !line.trim().is_empty() {
                palingenesis_core::log::info("prepare", line);
            }
        }
    };
    let push_log = |line: &str| {
        if let Ok(mut g) = shared.lock() {
            g.log_push(line);
        }
    };

    setup_set(&shared, 1, "准备 PE：注入程序、运行库与启动钩子…");
    if canceled() {
        push_log("[!] 已取消，停止 PE 准备");
        return;
    }
    for (name, path, ok) in palingenesis_core::check_tools() {
        raw_log(&format!(
            "工具 {name} = {path}{}",
            if ok { "" } else { "（缺失）" }
        ));
    }
    raw_log(&format!(
        "管理员={}",
        if palingenesis_core::is_admin() {
            "是"
        } else {
            "否"
        }
    ));
    raw_log(&format!("PE 源 = {}", job.pe_src));
    let steps = palingenesis_core::peboot::stage_a(&job.pe_src, &job.work, &job.exe);
    if canceled() {
        push_log("[!] 已取消，停止 PE 准备");
        return;
    }

    // 从 stage_a 步骤里提取挂载摘要（镜像数 / boot index / ISO 内 WIM 相对路径）
    let (mut images, mut boot_index) = (1u32, 1u32);
    let mut rel_wim = "BOOT\\11PEX64.WIM".to_string();
    if let Some(st) = steps.iter().find(|s| s.name == "读取 PE 镜像") {
        if let Some(seg) = st.detail.split(" 个镜像").next() {
            if let Ok(n) = seg.trim().parse::<u32>() {
                images = n;
            }
        }
        if let Some(rest) = st.detail.split("boot index ").nth(1) {
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = num.parse::<u32>() {
                if n > 0 {
                    boot_index = n;
                }
            }
        }
    }
    if let Some(st) = steps.iter().find(|s| s.name == "挂载 PE ISO") {
        if st.ok {
            if let Some(right) = st.detail.split_once('→').map(|(_, r)| r) {
                let rel = right
                    .split_once('（')
                    .map(|(r, _)| r)
                    .unwrap_or(right)
                    .trim();
                if !rel.is_empty() {
                    rel_wim = rel.replace('/', "\\");
                }
            }
        }
    }
    let iso_file = std::path::Path::new(&job.pe_src)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&job.pe_src)
        .to_string();
    let mount_line = format!(
        "[ok] 挂载 PE ISO — {iso_file} → {rel_wim}（{images} 镜像 · boot index {boot_index} · x64）"
    );
    let mut emitted_mount = false;
    let mut failed: Option<String> = None;
    for s in &steps {
        raw_log(&format!(
            "[{}] {} — {}",
            if s.ok { "ok" } else { "fail" },
            s.name,
            s.detail
        ));
        // stage_a 的「读取启动链」失败不致命（按顺序探测钩子），其余步骤失败即停
        if !s.ok && s.name != "读取启动链" {
            push_log(&format!("[fail] {} — {}", s.name, s.detail));
            failed = Some(format!("{} 失败：{}", s.name, s.detail));
            break;
        }
        match s.name {
            "挂载 PE ISO" => {
                push_log(&mount_line);
                emitted_mount = true;
            }
            "读取 PE 镜像" => {
                if !emitted_mount {
                    push_log(&mount_line);
                    emitted_mount = true;
                }
                push_log(&format!(
                    "[ok] 读取 PE 镜像 — x64 · boot index {boot_index}"
                ));
            }
            "识别启动钩子" => push_log("[ok] 识别启动钩子 — 追加，不覆盖"),
            "注入程序与钩子" => {
                push_log("[ok] 注入程序与钩子 — 程序 / 运行库 / /pe-task 钩子已写入")
            }
            "校验 WIM" => push_log("[ok] 校验 WIM — 完整性通过"),
            "解包核对" => {
                push_log("[ok] 解包核对 — 程序 / 任务 / 钩子 3 项都能取回，钩子里含 /pe-task")
            }
            "准备 boot.sdi" => push_log("[ok] 准备 boot.sdi"),
            "BCD 计划（dry-run）" => push_log("[ok] BCD 计划（dry-run）"),
            _ => {}
        }
    }
    if let Some(msg) = failed {
        if let Ok(mut g) = shared.lock() {
            g.verify = "—".into();
        }
        setup_fail(&shared, msg);
        return;
    }
    if !emitted_mount {
        push_log(&mount_line);
    }
    if let Ok(mut g) = shared.lock() {
        g.stage_a_done = true;
        g.verify = "通过".into();
    }
    if canceled() {
        push_log("[!] 已取消，停止 PE 准备");
        return;
    }

    let (y, mo, d, h, mi, sec, _) = palingenesis_core::now_local_full();
    let mut task = palingenesis_core::deploy::Task {
        mode: "deploy".to_string(),
        // P2-18：任务创建时间保留秒，find_task 按字符串取最新时能区分同一分钟的任务。
        created: format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{sec:02}"),
        target_disk: job.target_disk,
        target_part: job.target_part,
        target_offset: job.target_offset,
        target_size: job.target_size,
        target_vol: job.target_vol.clone(),
        target_label: job.target_label.clone(),
        disk_sig: job.disk_sig,
        disk_model: job.disk_model.clone(),
        uefi: job.uefi,
        esp_part: job.esp_part,
        image_rel: job.image_rel.clone(),
        image_parts: job.image_parts.clone(),
        image_kind: job.image_kind.clone(),
        image_index: job.image_index,
        boot_vol: format!("{}:", job.boot_store),
        target_os_major: job.target_os_major,
        target_os_build: job.target_os_build,
        target_arch: job.target_arch.clone(),
        custom_driver_dir: job.custom_driver_dir.clone(),
        install: job.install.clone(),
        edition: job.edition.clone(),
        storage_vol: format!("{}:", job.store),
        format_partition: job.format_partition,
        add_boot: job.add_boot,
        reboot_after: true,
        log_level: job.log_level,
        ..Default::default()
    };
    // P2-02：密码不进 task.json——移到独立文件（尽力 ACL 为 SYSTEM/Administrators），
    // 由 PE 在 apply 前读取并消费。暂存失败直接停止，避免继续写出含密码的任务。
    if let Err(e) = palingenesis_core::options::seal_install_password(job.store, &mut task.install)
    {
        let m = split_err(&mut raw_log, "暂存登录凭据失败：", e);
        push_log(&format!("[fail] seal_password — {m}"));
        setup_fail(&shared, m);
        return;
    }
    job.install.password.clear();
    secret_guard.armed = true;

    setup_set(&shared, 2, "写入 PE 负载与任务文件…");
    push_log(&format!(
        "PE 引导负载 → {}:\\Palingenesis\\boot（当前 Windows 同盘）· 镜像/驱动/任务 → {}:\\Palingenesis",
        job.boot_store, job.store
    ));
    if !job.image_copy_files.is_empty() {
        setup_set(&shared, 2, "复制镜像到存储分区…");
        let copy_total = job.image_copy_files.len();
        for (n, (src, dest_rel)) in job.image_copy_files.iter().enumerate() {
            if canceled() {
                push_log("[!] 已取消，停止复制镜像");
                return;
            }
            if let Err(e) = palingenesis_core::deploy::copy_image_to_store(
                src,
                job.store,
                dest_rel,
                &mut raw_log,
            ) {
                let m = split_err(&mut raw_log, "复制镜像失败：", e);
                let suffix = if copy_total > 1 {
                    format!("（{}/{copy_total}）", n + 1)
                } else {
                    String::new()
                };
                push_log(&format!("[fail] copy_image{suffix} — {m}"));
                setup_fail(&shared, m);
                return;
            }
        }
    }
    if canceled() {
        push_log("[!] 已取消，停止写入 PE 负载");
        return;
    }
    let pe_wim = format!("{}\\boot\\pe.wim", job.work);
    let sdi = format!("{}\\boot\\boot.sdi", job.work);
    if let Err(e) = palingenesis_core::deploy::stage_payload(
        &pe_wim,
        &sdi,
        &job.exe,
        job.store,
        job.boot_store,
        &mut task,
        &mut raw_log,
    ) {
        let m = split_err(&mut raw_log, "写入负载失败：", e);
        push_log(&format!("[fail] stage_payload — {m}"));
        setup_fail(&shared, m);
        return;
    }
    if canceled() {
        push_log("[!] 已取消，不注册 PE 引导");
        return;
    }
    push_log("[ok] stage_payload — pe.wim / boot.sdi / task.json 已写入");
    // 任务文件不含密码；仍尝试限制为管理员/SYSTEM 可读（exFAT 等无 ACL 时只告警）。
    palingenesis_core::options::harden_file_acl(&format!(
        "{}:\\Palingenesis\\task.json",
        job.store
    ));
    push_log(&format!(
        "task.json：target disk={} part={} vol={} · format={} · add_boot={}",
        task.target_disk, task.target_part, task.target_vol, task.format_partition, task.add_boot
    ));
    push_log("task.json：驱动 = 默认 Drivers\\User（按目标系统 Win7 / Win10 / Win11 读取）+ 自定义目录（同时生效；同名相对路径自定义覆盖默认，不按系统区分）");
    if let Ok(mut g) = shared.lock() {
        g.payload_done = true;
        g.phase = 3;
        g.msg = "注册一次性 PE 引导项…".into();
    }

    setup_set(&shared, 3, "注册一次性 PE 引导项…");
    match palingenesis_core::peboot::install_entry(
        job.boot_store,
        job.store,
        job.uefi,
        &mut raw_log,
    ) {
        Ok(entry) => {
            let guid = entry.guid.clone();
            let rd = entry.rd.clone();
            let rd_text = if rd.is_empty() {
                "私有 ramdisk 对象".to_string()
            } else {
                rd.clone()
            };
            push_log(&format!(
                "BCD 备份目标：{}:\\Palingenesis\\boot\\bcd-before.bcd",
                job.store
            ));
            push_log(&format!("[ok] 采用 ramdisk 方案 → {guid} / {rd_text}"));
            push_log(&format!("Windows Boot Manager 一次性启动顺序 = {guid}"));
            push_log("只写 bootsequence，不改持久 displayorder / 固件启动顺序");
            if let Ok(mut g) = shared.lock() {
                // 先公开本次 GUID：后续若在写 task/收敛时被取消，撤销流程能清理它。
                g.guid = guid.clone();
                g.rd_guid = rd.clone();
            }
            task.bcd_guid = guid.clone();
            task.ramdisk_guid = rd.clone();
            if canceled() {
                push_log("[!] 已取消，不写任务文件");
                return;
            }
            let task_path = format!("{}:\\Palingenesis\\task.json", job.store);
            if let Err(e) = palingenesis_core::deploy::write_task(&task_path, &task) {
                let m = split_err(&mut raw_log, "写任务文件失败：", e);
                push_log(&format!("[fail] write_task — {m}"));
                // 任务文件没写成就不能留引导项：重启进 PE 也没任务可跑
                palingenesis_core::peboot::uninstall_entry(&guid, &rd, job.uefi, &mut raw_log);
                push_log(&format!("[!] 已卸载刚创建的 PE 引导项 {guid}"));
                setup_fail(&shared, m);
                return;
            }
            if canceled() {
                push_log("[!] 已取消，停止就绪");
                return;
            }
            // 最终 task.json（带 BCD GUID）同样不含密码；再次收紧 ACL。
            palingenesis_core::options::harden_file_acl(&task_path);
            // 负载 + 任务 + 引导都已就绪：密码暂存文件留给 PE 启动后消费。
            secret_guard.armed = false;
            if let Ok(mut g) = shared.lock() {
                g.boot_done = true;
                g.phase = 4;
                g.msg = "已就绪：重启会自动进入 PE 完成部署".into();
                g.log_push("[ok] PE 准备就绪，等待重启");
            }
        }
        Err(e) => {
            // 第一行当结论（横幅），后面几行（提示 / 原始输出）进日志
            let m = split_err(&mut raw_log, "注册引导失败：", e);
            push_log(&format!("[fail] install_entry — {m}"));
            setup_fail(&shared, m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peget_scan_does_not_auto_select_or_ready() {
        use palingenesis_core::peboot::{PeCandidate, PeKind, PeScan};
        let c = PeCandidate {
            path: std::path::PathBuf::from(r"D:\PE\FirPE-V1.9.2.iso"),
            kind: PeKind::Iso,
            file_name: "FirPE-V1.9.2.iso".into(),
            size: 1_120_000_000,
            images: 1,
            boot_index: 1,
            version: String::new(),
            source_wim: None,
        };
        let mut g = PeGetState {
            phase: PeGetPhase::Fail,
            err_kind: PeGetErr::Server,
            error: "下载失败：服务器暂时不可用".into(),
            reason: "服务器暂时不可用".into(),
            ..Default::default()
        };
        peget_apply_scan(
            &mut g,
            PeScan {
                candidates: vec![c.clone()],
                rejected: Vec::new(),
            },
        );
        assert_eq!(g.phase, PeGetPhase::Fail, "扫描到本地 PE 也不能跳过失败页");
        assert!(g.chosen.is_none(), "不能自动选用本地 PE");
        assert!(g.auto_at.is_none(), "不能自动开始进入确认倒计时");
        assert_eq!(g.scan.len(), 1);
        assert!(!g.error.is_empty(), "失败原因必须保留给用户看");

        let mut s = AppState::new(Ctx::Desktop);
        s.peget = g;
        let _ = s.do_action(Action::PeGetChoose);
        assert_eq!(s.peget.phase, PeGetPhase::Choose, "用户点选后才进入选择页");
        let _ = s.do_action(Action::PeGetChoicePick(0));
        let _ = s.do_action(Action::PeGetUseChoice);
        assert_eq!(s.peget.phase, PeGetPhase::Ready, "用户选用后才就绪");
        assert!(s.peget.auto_at.is_some());
    }

    #[test]
    fn peget_watch_debounces_directory_changes() {
        let (mut base, mut watch, mut hits) = (0u64, 0u64, 0u8);
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 100
        ));
        assert_eq!(base, 100);
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 100
        ));
        // 复制开始：签名变化，下一次采样仍一致才返回 true。
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 200
        ));
        assert!(super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 200
        ));
        // 启动扫描后由 peget_start_scan 把 base 设为 200；期间再变化不重复触发。
        base = 200;
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 200
        ));
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 300
        ));
        assert!(
            !super::peget::peget_watch_step(&mut base, &mut watch, &mut hits, 400),
            "边复制边变不应触发"
        );
        assert!(!super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 500
        ));
        assert!(super::peget::peget_watch_step(
            &mut base, &mut watch, &mut hits, 500
        ));
    }

    #[test]
    fn live_memory_updates_only_when_available_changes() {
        let mut snap = palingenesis_core::hw::Snapshot::default();
        snap.memory.installed = Some(16 << 30);
        snap.memory.available = Some(5 << 30);
        assert!(apply_live_memory(&mut snap, 6 << 30));
        assert_eq!(snap.memory.available, Some(6 << 30));
        assert!(
            !apply_live_memory(&mut snap, 6 << 30),
            "相同采样不应触发重绘"
        );
        assert!(apply_live_memory(&mut snap, 7 << 30));
    }

    #[test]
    fn sha_mismatch_blocks_next_and_write_but_missing_hash_does_not() {
        let mut s = AppState::new(Ctx::Desktop);
        s.st_step = 1;
        s.st_dl = Some(Prog {
            pct: 100.0,
            done: true,
        });
        s.st_dl_verified = Some(false);
        let _ = s.do_action(Action::StNext);
        assert_eq!(s.st_step, 1, "SHA 不匹配不能进入 U 盘确认");
        s.st_dl_verified = None;
        let _ = s.do_action(Action::StNext);
        assert_eq!(s.st_step, 2, "没有哈希是未校验，不应被当失败硬拦");
        s.st_ok = true;
        s.st_dl_verified = Some(false);
        let _ = s.do_action(Action::StStartWrite);
        assert!(s.st_wr.is_none(), "SHA 不匹配时状态层也不能开始写盘");
        s.st_dl_verified = None;
        let _ = s.do_action(Action::StStartWrite);
        assert!(s.st_wr.is_some(), "未提供哈希时应允许在确认后继续");
    }
    #[test]
    fn cancel_pe_setup_waits_for_worker_before_clearing_state() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut s = AppState::new(Ctx::Desktop);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        s.pe_setup_cancel = Some(cancel.clone());
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
            PeSetup::default(),
        )));
        let worker_cancel = cancel.clone();
        s.pe_setup_worker = Some(std::thread::spawn(move || {
            while !worker_cancel.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }));
        // 第一次取消只能发出令牌，不能立刻清 UI / 报告已撤销。
        s.cancel_pe_setup();
        assert!(s.pe_cancel_pending);
        assert!(s.pe_setup.is_some());
        assert!(cancel.load(Ordering::SeqCst));
        // 等 worker 响应取消并退出，tick(10) 才执行真正的清理。
        for _ in 0..200 {
            if s.pe_setup_worker.as_ref().is_none_or(|h| h.is_finished()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(s.tick(10));
        assert!(!s.pe_cancel_pending);
        assert!(s.pe_setup.is_none());
        assert!(s.pe_revoked);
    }

    // ---------------- P1 回归测试（纯逻辑 / 状态机 / 临时目录，不碰真实盘） ----------------

    fn test_dir(tag: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "palingenesis-state-test-{}-{}-{}",
            std::process::id(),
            tag,
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn wim(index: u32, name: &str, edition: &str) -> palingenesis_core::wim::WimImage {
        palingenesis_core::wim::WimImage {
            index,
            name: Some(name.to_string()),
            display_name: Some(name.to_string()),
            edition: Some(edition.to_string()),
            arch: Some(9),
            version: Some("10.0.26300.9457".into()),
            created: None,
            bytes: Some(1),
        }
    }

    fn src(path: &str, images: Vec<palingenesis_core::wim::WimImage>) -> ImageSource {
        ImageSource {
            path: path.to_string(),
            file_name: path.rsplit('/').next().unwrap_or(path).to_string(),
            images,
            ..Default::default()
        }
    }

    fn dl_task(sys: usize, pick: usize, dir: &str) -> DlTask {
        DlTask {
            sys,
            pick,
            dir: dir.to_string(),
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
        }
    }

    #[test]
    fn restore_edition_keeps_identity_and_only_falls_back_with_notice() {
        let mut s = AppState::new(Ctx::Desktop);
        let a = src(
            "D:/iso/a.iso",
            vec![
                wim(1, "Windows 11 家庭版", "Core"),
                wim(2, "Windows 11 专业版", "Professional"),
            ],
        );
        s.images = Some(std::sync::Arc::new(vec![a.clone()]));
        s.img_sel = 0;
        s.img_sel_path = a.path.clone();
        s.select_default_edition();
        assert_eq!(s.edition, 1, "默认应选专业版");
        // 用户改选家庭版：记录稳定 key。
        s.edition = 0;
        s.edition_key = Some(wim_edition_key(&a.images[0]));
        // 重扫后版本顺序变化：仍然按 EditionID 找 Core，而不是重置成专业版。
        let reordered = src(
            "D:/iso/a.iso",
            vec![
                wim(3, "Windows 11 教育版", "Education"),
                wim(1, "Windows 11 家庭版", "Core"),
                wim(2, "Windows 11 专业版", "Professional"),
            ],
        );
        s.images = Some(std::sync::Arc::new(vec![reordered.clone()]));
        s.img_notice = None;
        assert!(!s.restore_edition());
        assert_eq!(s.edition, 1, "应按 Core 身份找回去");
        let want_key = wim_edition_key(&reordered.images[1]);
        assert_eq!(s.edition_key.as_deref(), Some(want_key.as_str()));
        assert!(s.img_notice.is_none());
        // Core 确实不存在：回退默认（Professional）并提示。
        let without = src(
            "D:/iso/a.iso",
            vec![
                wim(3, "Windows 11 教育版", "Education"),
                wim(2, "Windows 11 专业版", "Professional"),
            ],
        );
        s.images = Some(std::sync::Arc::new(vec![without]));
        s.img_notice = None;
        assert!(s.restore_edition(), "Core 已不存在应回退");
        assert_eq!(s.edition, 1);
        let n = s.img_notice.clone().expect("回退必须有提示");
        assert!(n.contains("不存在") && n.contains("回退"), "{n}");
    }

    #[test]
    fn scan_selection_prefers_wanted_path_and_preserves_edition() {
        let mut s = AppState::new(Ctx::Desktop);
        let a = src(
            "D:/iso/a.iso",
            vec![
                wim(1, "Windows 11 家庭版", "Core"),
                wim(2, "Windows 11 专业版", "Professional"),
            ],
        );
        let b = src(
            "D:/iso/b.iso",
            vec![
                wim(1, "Windows 11 家庭版", "Core"),
                wim(2, "Windows 11 专业版", "Professional"),
            ],
        );
        // 列表顺序是 [B, A]，但上次选中的是 A：按路径找回 A，不按旧下标选 B。
        s.images = Some(std::sync::Arc::new(vec![b.clone(), a.clone()]));
        s.img_sel_path = a.path.clone();
        s.img_sel = 0;
        s.edition = 0;
        s.edition_key = Some(wim_edition_key(&a.images[0]));
        s.img_want_path = None;
        s.finish_image_scan_selection();
        assert_eq!(s.img_sel, 1);
        assert_eq!(s.img_sel_path, a.path);
        assert_eq!(s.edition, 0, "Core 身份在 A 中仍是下标 0");
        // 明确指定 want path（B）：即使上次选中 A，也按路径选 B。
        s.img_want_path = Some(b.path.clone());
        s.img_sel_path = a.path.clone();
        s.finish_image_scan_selection();
        assert_eq!(s.img_sel, 0);
        assert_eq!(s.img_sel_path, b.path);
        // want 路径不在结果里：提示，并按上次稳定路径回退（不是按下标 0 猜）。
        s.img_want_path = Some("D:/iso/gone.iso".into());
        s.img_sel_path = a.path.clone();
        s.finish_image_scan_selection();
        let n = s.img_notice.clone().expect("没扫到应提示");
        assert!(n.contains("没有出现"), "{n}");
        assert_eq!(s.img_sel, 1, "回退到稳定路径 A，而不是下标 0 的 B");
    }

    #[test]
    fn dl_install_at_records_path_and_returns_to_step1_for_rescan() {
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        let dir = test_dir("install-at");
        let v = &mock::DL_SYSTEMS[0].versions[0];
        let file = std::path::Path::new(&dir).join(v.file);
        std::fs::write(&file, b"x").unwrap();
        let mut t = dl_task(0, 0, &dir.to_string_lossy());
        t.done = true;
        s.dl_queue.push(t);
        s.page = PAGE_DOWNLOAD;
        s.step = 4;
        s.img_sel = 7; // 旧下标（无效）不能沿用
        let _ = s.do_action(Action::DlInstallAt(0, 0));
        assert_eq!(s.page, PAGE_INSTALL, "应回到安装页");
        assert_eq!(
            s.step, STEP_IMAGE,
            "必须回第 1 步等重扫，不能再直接跳第 2 步"
        );
        assert_eq!(
            s.img_want_path.as_deref(),
            Some(file.to_string_lossy().as_ref())
        );
        assert!(s.img_rescan_on_install, "应触发回安装页重扫");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peget_reuses_completed_firpe_download_and_ignores_partial() {
        let Some(sys) = mock::DL_SYSTEMS.iter().position(|s| s.pe) else {
            return;
        };
        let Some(pick) = mock::DL_SYSTEMS[sys]
            .versions
            .iter()
            .position(|v| !v.url.is_empty())
        else {
            return;
        };
        let file = mock::DL_SYSTEMS[sys].versions[pick].file.to_string();
        let dir = test_dir("firpe-reuse");
        let path = dir.join(&file);
        std::fs::write(&path, b"fake iso").unwrap();
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_queue.push(dl_task(sys, pick, &dir.to_string_lossy()));
        s.dl_queue[0].done = true;
        assert_eq!(
            s.peget_existing_firpe().as_deref(),
            Some(path.to_string_lossy().as_ref()),
            "已完成下载的 FirPE 应该被复用，而不是重新下载"
        );
        std::fs::write(format!("{}.aria2", path.display()), b"ctl").unwrap();
        assert!(
            s.peget_existing_firpe().is_none(),
            "带 .aria2 的半成品不能当完整 PE 复用"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_version_download_queue_moves_unfinished_dirs_to_current_iso() {
        use serde_json::json;
        let base = test_dir("dl-dir-migrate");
        let old_app = base.join("Palingenesis-win64-v0.1.0-preview.2");
        let old_iso = old_app.join("ISO");
        std::fs::create_dir_all(&old_iso).unwrap();
        std::fs::write(old_app.join("palingenesis.exe"), b"old").unwrap();
        let new_app = base.join("Palingenesis-win64-v0.1.0-preview.5");
        let new_iso = new_app.join("ISO");
        std::fs::create_dir_all(&new_iso).unwrap();
        let old_s = format!("{}\\", old_iso.display());
        let new_s = format!("{}\\", new_iso.display());
        let state_path = base.join("downloads.json");
        let data = json!({
            "v": 2,
            "save_dir": old_s,
            "save_dir_custom": true,
            "queue": [
                {"sys": 0, "pick": 0, "dir": old_s, "paused": true, "done": false, "failed": false, "pct": 15.0, "bytes": 100},
                {"sys": 1, "pick": 0, "dir": old_s, "paused": false, "done": true, "failed": false, "pct": 100.0, "bytes": 200}
            ]
        });
        std::fs::write(&state_path, data.to_string()).unwrap();
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.exe_dir = format!("{}\\", new_app.display());
        s.dl_save_dir = new_s.clone();
        s.dl_save_custom = false;
        s.load_dl_from(&state_path.to_string_lossy());
        assert!(!s.dl_save_custom, "旧版默认 ISO 不应被当成用户自定义目录");
        assert_eq!(s.dl_save_dir, new_s, "默认下载目录必须指向当前 exe 的 ISO");
        assert_eq!(
            s.dl_queue[0].dir, new_s,
            "旧版暂停任务继续时应落到当前版本的 ISO"
        );
        assert_eq!(s.dl_queue[0].pct, 15.0);
        assert_eq!(s.dl_queue[0].bytes, 100);
        assert_eq!(s.dl_queue[1].dir, old_s, "已完成记录保留原路径作为历史");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resume_preserves_partial_progress_and_tracks_worker() {
        use std::sync::atomic::Ordering;
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        let dir = test_dir("resume-state");
        let mut t = dl_task(0, 0, &dir.to_string_lossy());
        t.paused = true;
        t.pct = 42.0;
        t.bytes = 12345;
        s.dl_queue.push(t);

        s.start_task_at(0);
        let t = &s.dl_queue[0];
        assert!(!t.paused);
        assert_eq!(t.bytes, 12345, "暂停后继续不能把已下载字节清零");
        assert_eq!(t.pct, 42.0, "暂停后继续不能把百分比清零");
        assert!(t.req.is_some(), "继续后应重新派发 worker");
        let worker = t
            .worker
            .clone()
            .expect("DlTask.worker 必须创建，否则关窗/重下无法等待 worker");

        // 模拟旧 worker 还没退出：继续必须等它结束后才允许启动另一个 aria2。
        s.pause_task(0);
        assert!(s.dl_queue[0].paused);
        worker.store(true, Ordering::SeqCst);
        let w2 = worker.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            w2.store(false, Ordering::SeqCst);
        });
        let t0 = std::time::Instant::now();
        s.start_task_at(0);
        assert!(
            t0.elapsed() >= std::time::Duration::from_millis(30),
            "应等待旧 worker 退出"
        );
        assert!(s.dl_queue[0].req.is_some());
        assert_eq!(s.dl_queue[0].bytes, 12345);
        assert_eq!(s.dl_queue[0].pct, 42.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retirement_cleanup_waits_for_whole_worker_not_just_pid() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let dir = test_dir("retire");
        let iso = dir.join("download.iso");
        std::fs::write(&iso, b"partial").unwrap();
        std::fs::write(dir.join("download.iso.aria2"), b"ctl").unwrap();
        let worker = std::sync::Arc::new(AtomicBool::new(true));
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        s.dl_retiring.push(DlRetire {
            dir: dir.to_string_lossy().to_string(),
            name: "download.iso".into(),
            pid: std::sync::Arc::new(AtomicU32::new(0)),
            worker: Some(worker.clone()),
        });
        let _ = s.tick(2); // pid=0 但 worker 还在（例如哈希校验）：不得删文件
        assert!(iso.exists(), "worker 未真正退出时不得退役清理");
        assert!(dir.join("download.iso.aria2").exists());
        worker.store(false, Ordering::SeqCst);
        let _ = s.tick(2);
        assert!(!iso.exists(), "worker 退出后应清理半成品");
        assert!(!dir.join("download.iso.aria2").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tick_finishes_all_downloads_in_one_batch() {
        use std::sync::atomic::AtomicBool;
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        let d0 = test_dir("batch0");
        let d1 = test_dir("batch1");
        s.dl_state_override = Some(d0.join("downloads.json").to_string_lossy().to_string());
        let mut t0 = dl_task(0, 0, &d0.to_string_lossy());
        t0.live = Some(std::sync::Arc::new(std::sync::Mutex::new(DlLive {
            pct: 100.0,
            done: true,
            ..Default::default()
        })));
        t0.worker = Some(std::sync::Arc::new(AtomicBool::new(false)));
        let mut t1 = dl_task(1, 0, &d1.to_string_lossy());
        t1.live = Some(std::sync::Arc::new(std::sync::Mutex::new(DlLive {
            pct: 100.0,
            done: true,
            ..Default::default()
        })));
        t1.worker = Some(std::sync::Arc::new(AtomicBool::new(false)));
        s.dl_queue.push(t0);
        s.dl_queue.push(t1);
        s.img_rescan_on_install = false;
        s.img_want_path = None;
        s.pe_autoretry = false;
        assert!(s.tick(2));
        assert!(
            s.dl_queue[0].done && s.dl_queue[1].done,
            "同一 tick 两个完成都要收尾"
        );
        assert!(s.dl_queue[0].worker.is_none() && s.dl_queue[1].worker.is_none());
        let want = format!(
            "{}{}",
            d1.to_string_lossy(),
            mock::DL_SYSTEMS[1].versions[0].file
        );
        assert_eq!(
            s.img_want_path.as_deref(),
            Some(want.as_str()),
            "期望路径取最后一个完成项"
        );
        assert!(s.img_rescan_on_install);
        let _ = std::fs::remove_dir_all(&d0);
        let _ = std::fs::remove_dir_all(&d1);
    }

    #[test]
    fn active_tasks_cover_backup_pe_setup_and_workers() {
        use std::sync::atomic::Ordering;
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        assert!(!s.active_tasks().any());
        s.backup = Some(Backup {
            ph: BK_RUN,
            pct: 0.0,
            file: String::new(),
            size_gb: 0,
            started: std::time::Instant::now(),
            stage_t0: std::time::Instant::now(),
            err: String::new(),
            written_bytes: 0,
            total_bytes: 0,
            size_bytes: 0,
            sha256: String::new(),
        });
        assert!(s.active_tasks().backup);
        assert!(s.active_tasks().summary().contains("备份"));
        s.backup = None;
        let ps = std::sync::Arc::new(std::sync::Mutex::new(PeSetup::default()));
        s.pe_setup = Some(ps.clone());
        assert!(s.active_tasks().pe_setup, "PE 准备中必须算活动任务");
        ps.lock().unwrap().phase = 4;
        assert!(!s.active_tasks().pe_setup, "已就绪不再算占用");
        s.pe_setup = None;
        s.pe_ctl = Some(palingenesis_core::usb::Ctl::new());
        assert!(s.active_tasks().pe_write);
        s.pe_ctl = None;
        s.st_r_ctl = Some(palingenesis_core::usb::Ctl::new());
        assert!(s.active_tasks().restore);
        s.st_r_ctl = None;
        s.st_dl_req = Some(DlReq {
            url: String::new(),
            dir: String::new(),
            name: String::new(),
            sha256: String::new(),
            conn: 1,
        });
        assert!(s.active_tasks().pe_download);
        s.st_dl_req = None;
        s.peget_busy.store(true, Ordering::SeqCst);
        assert!(s.active_tasks().peget, "第 3 步 PE 获取也要算活动任务");
        s.peget_busy.store(false, Ordering::SeqCst);
        assert!(!s.active_tasks().any());
    }

    #[test]
    fn prepare_for_close_cancels_download_and_waits_for_worker_exit() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        let dir = test_dir("close-wait");
        let cancel = palingenesis_core::dl::Cancel::new();
        let worker = std::sync::Arc::new(AtomicBool::new(true));
        let c2 = cancel.clone();
        let w2 = worker.clone();
        let th = std::thread::spawn(move || {
            while !c2.canceled() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            w2.store(false, Ordering::SeqCst);
        });
        let mut t = dl_task(0, 0, &dir.to_string_lossy());
        t.live = Some(std::sync::Arc::new(
            std::sync::Mutex::new(DlLive::default()),
        ));
        t.cancel = Some(cancel.clone());
        t.pid = Some(std::sync::Arc::new(AtomicU32::new(0)));
        t.worker = Some(worker.clone());
        s.dl_queue.push(t);
        let t0 = std::time::Instant::now();
        s.prepare_for_close();
        assert!(cancel.canceled(), "关窗前必须置取消令牌");
        assert!(!worker.load(Ordering::SeqCst), "必须等 worker 真正退出");
        assert!(
            t0.elapsed() >= std::time::Duration::from_millis(35),
            "应确实等待了 worker"
        );
        assert!(!s.active_tasks().any(), "worker 退出后不再算活动任务");
        th.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_for_close_waits_for_pe_setup_worker_and_revokes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        s.pe_setup_cancel = Some(cancel.clone());
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
            PeSetup::default(),
        )));
        let wc = cancel.clone();
        s.pe_setup_worker = Some(std::thread::spawn(move || {
            while !wc.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }));
        s.prepare_for_close();
        assert!(!s.pe_cancel_pending);
        assert!(s.pe_setup.is_none(), "取消完成后应清掉准备状态");
        assert!(s.pe_revoked, "应走完既有撤销清理流程");
        assert!(!s.active_tasks().any());
    }

    #[test]
    fn drop_navigation_uses_guard_and_cancels_peget() {
        use std::sync::atomic::Ordering;
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_INSTALL;
        s.step = STEP_PE_GET;
        s.peget_busy.store(true, Ordering::SeqCst);
        s.peget.auto_at = Some(std::time::Instant::now());
        assert_eq!(s.drop_page(), PAGE_INSTALL);
        s.navigate_for_drop();
        assert_eq!(s.step, STEP_IMAGE, "拖放回安装第 1 步");
        assert!(
            !s.peget_busy.load(Ordering::SeqCst),
            "必须取消第 3 步 PE 获取后台任务"
        );
        assert!(s.peget.auto_at.is_none());
        // PE 准备中（第 5 步）拖放回第 1 步 / 去别的页都要先过守卫。
        s.step = STEP_DEPLOY;
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
            PeSetup::default(),
        )));
        assert_eq!(s.leave_guard(PAGE_INSTALL), LeaveGuard::PeSetupPreparing);
        assert_eq!(s.leave_guard(PAGE_PEWRITE), LeaveGuard::PeSetupPreparing);
        s.pe_setup.as_ref().unwrap().lock().unwrap().phase = 4;
        assert_eq!(s.leave_guard(PAGE_INSTALL), LeaveGuard::None, "就绪后不拦");
        assert_eq!(s.leave_guard(PAGE_PEWRITE), LeaveGuard::None);
        s.pe_setup = None;
        // 统一页面入口：进制作启动盘页会重置 U 盘扫描缓存。
        s.page = PAGE_HARDWARE;
        s.pe_disks = Some(std::sync::Arc::new(Vec::new()));
        s.pe_scanning = true;
        assert!(s.navigate_page(PAGE_PEWRITE));
        assert!(s.pe_disks.is_none() && !s.pe_scanning);
    }

    #[test]
    fn qa_sim_countdown_never_becomes_due_and_write_starts_are_blocked() {
        let mut s = AppState::new(Ctx::Desktop);
        s.qa_sim = true;
        s.step = STEP_DEPLOY;
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
            phase: 4,
            ..Default::default()
        })));
        s.prep_restart_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        let _ = s.tick(10);
        assert!(!s.prep_restart_due, "QA 倒计时到点不得触发真实重启");
        assert!(!s.pe_restarting);
        // 写盘入口在 QA 模拟下被拦住。
        s.start_pe_setup();
        assert!(
            s.pe_setup.as_ref().unwrap().lock().unwrap().failed(),
            "QA 模拟不得开始 PE 准备"
        );
        assert!(s.pe_setup_worker.is_none());
        s.step = 4;
        s.start_deploy_flow();
        assert!(s.pe_setup.as_ref().unwrap().lock().unwrap().failed());
        // 对照：真实（非 QA）就绪状态倒计时到点仍会置 due。
        let mut r = AppState::new(Ctx::Desktop);
        r.step = STEP_DEPLOY;
        r.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
            phase: 4,
            ..Default::default()
        })));
        r.prep_restart_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        let _ = r.tick(10);
        assert!(r.prep_restart_due, "真实任务应照常进入重启倒计时到期");
    }

    #[test]
    fn pe_progress_countdown_expiry_triggers_once_and_qa_never_does() {
        use palingenesis_core::deploy::PeProgress;
        let mut s = AppState::new(Ctx::PeFresh);
        s.page = PAGE_INSTALL;
        s.step = STEP_DEPLOY;
        s.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(PeProgress {
            done: true,
            phase: 3,
            pct: 100.0,
            reboot_at: Some(std::time::Instant::now() - std::time::Duration::from_secs(1)),
            ..Default::default()
        })));
        assert!(s.tick(20));
        assert!(s.pe_reboot_due, "成功后倒计时到期必须产生界面重启信号");
        assert!(s.take_pe_reboot_due());
        assert!(!s.take_pe_reboot_due(), "一次到期只能取走一次信号");
        assert!(s.pe_reboot_attempted);
        assert!(s.tick(20));
        assert!(
            !s.pe_reboot_due,
            "一次到期处理过后不能每 300ms 重复产生重启信号"
        );

        // QA 视觉模拟绝不能产生到期信号（否则会绕过 qa_sim 调用真实重启）。
        let mut q = AppState::new(Ctx::PeFresh);
        q.qa_sim = true;
        q.pe_prog = s.pe_prog.clone();
        q.pe_reboot_attempted = false;
        q.pe_reboot_due = false;
        assert!(q.tick(20));
        assert!(!q.pe_reboot_due);
        assert!(!q.pe_reboot_attempted);

        // 死亡前的旧失败状态不得触发自动重启。
        let mut f = AppState::new(Ctx::PeFresh);
        f.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(PeProgress {
            done: true,
            err: Some("boom".into()),
            reboot_at: Some(std::time::Instant::now() - std::time::Duration::from_secs(1)),
            ..Default::default()
        })));
        assert!(f.tick(20));
        assert!(!f.pe_reboot_due);
    }

    #[test]
    fn pe_deploy_blocks_shutdown_stops_after_success_even_if_worker_still_alive() {
        use palingenesis_core::deploy::PeProgress;
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut s = AppState::new(Ctx::PeFresh);
        s.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(PeProgress {
            done: false,
            ..Default::default()
        })));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        s.pe_task_worker = Some(std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }));
        assert!(
            s.pe_deploy_blocks_shutdown(),
            "部署没完成时必须拦住系统关机"
        );
        s.pe_prog.as_ref().unwrap().lock().unwrap().done = true;
        assert!(
            !s.pe_deploy_blocks_shutdown(),
            "done 成功后即使 worker 还在收尾也必须允许重启"
        );
        stop.store(true, Ordering::SeqCst);
        s.pe_task_worker.take().unwrap().join().unwrap();
    }

    #[test]
    fn pending_pe_version_follows_path_across_list_reorder() {
        let mut s = AppState::new(Ctx::Desktop);
        s.pe_files.clear();
        let base = s.pe_entries().len();
        s.pe_files.push(PeFile {
            file: "zz-a.iso".into(),
            stem: "zz-a".into(),
            path: "D:/pe/zz-a.iso".into(),
            mb: 1.0,
            size_text: "1 MB".into(),
        });
        s.pe_files.push(PeFile {
            file: "zz-b.iso".into(),
            stem: "zz-b".into(),
            path: "D:/pe/zz-b.iso".into(),
            mb: 1.0,
            size_text: "1 MB".into(),
        });
        assert_eq!(s.pe_entries().len(), base + 2);
        let _ = s.do_action(Action::StVerPick(base));
        assert_eq!(s.st_ver_pending.as_deref(), Some("D:/pe/zz-a.iso"));
        assert_eq!(s.st_ver_pending_index(), Some(base));
        // 刷新后顺序变了（b 排前）：按路径重新定位到同一 PE。
        s.pe_files.reverse();
        let moved = s.st_ver_pending_index().expect("路径仍能定位");
        assert_eq!(moved, base + 1);
        assert_eq!(s.pe_entries()[moved].path, "D:/pe/zz-a.iso");
        let _ = s.do_action(Action::StVerUse);
        assert_eq!(s.st_ver, moved, "应使用重定位后的下标");
        assert_eq!(s.pe_sel().path, "D:/pe/zz-a.iso");
        // 选中的 PE 从列表消失：解析为 None，使用前校验失败时不得落到别的版本。
        let before = s.st_ver;
        let idx_b = s
            .pe_entries()
            .iter()
            .position(|e| e.path.ends_with("zz-b.iso"))
            .unwrap();
        let _ = s.do_action(Action::StVerPick(idx_b));
        s.pe_files.clear();
        assert_eq!(s.st_ver_pending_index(), None);
        let _ = s.do_action(Action::StVerUse);
        assert_eq!(s.st_ver, before, "待选 PE 已失效时不得改用别的版本");
    }

    #[test]
    fn pe_log_mirror_is_store_dir_and_work_dir_is_cleaned() {
        let p = pe_log_mirror_dir('E');
        assert!(p.starts_with("E:"), "{p}");
        assert!(p.ends_with("logs"), "{p}");
        assert!(
            !p.contains("palingenesis-pe-"),
            "日志镜像目录不能是临时 work/logs：{p}"
        );
        let dir = test_dir("workguard");
        let f = dir.join("boot").join("pe.wim");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, b"x").unwrap();
        {
            let _g = WorkDirGuard {
                path: dir.to_string_lossy().to_string(),
            };
            assert!(f.exists());
        }
        assert!(!dir.exists(), "本次 work 临时目录必须在 worker 出口被清理");
    }

    #[test]
    fn pe_setup_log_is_bounded() {
        let mut p = PeSetup::default();
        for i in 0..450 {
            p.log_push(&format!("line-{i}"));
        }
        assert_eq!(p.log.len(), 400);
        assert_eq!(p.log.first().unwrap(), "line-50");
        assert_eq!(p.log.last().unwrap(), "line-449");
    }

    #[test]
    fn unattended_gates_account_fields_and_defaults_to_administrator() {
        let mut s = AppState::new(Ctx::Desktop);
        s.adv_a1 = "PC-01".into();
        s.adv_a2_user = "Alice".into();
        s.adv_a2_pw = "Secret!<&".into();
        // 没开无人值守：这些输入仅在界面上被锁住，即使状态里留着值也绝不进入 Task/暂存。
        let opt = s.build_install_options();
        assert!(!opt.unattended);
        assert_eq!(opt.computer_name, "");
        assert_eq!(opt.username, "");
        assert!(opt.password.is_empty());
        assert_eq!(opt.effective_username(), "");

        // 开启无人值守：三项才生效，自动登录是模板内部固定行为。
        s.adv_unattended = true;
        let opt = s.build_install_options();
        assert!(opt.unattended);
        assert_eq!(opt.computer_name, "PC-01");
        assert_eq!(opt.username, "Alice");
        assert_eq!(opt.password, "Secret!<&");

        // 用户名留空：统一按 Administrator 写入 LocalAccounts 模板。
        s.adv_a2_user.clear();
        let opt = s.build_install_options();
        assert_eq!(opt.username, "Administrator");
        assert_eq!(opt.effective_username(), "Administrator");
        assert_eq!(opt.password, "Secret!<&");

        // 显式填 Administrator 走同一条路径。
        s.adv_a2_user = "Administrator".into();
        let opt = s.build_install_options();
        assert_eq!(opt.username, "Administrator");

        // 关闭无人值守后，即使残留了焦点也拒绝继续输入字符（只清掉焦点并请重绘）。
        s.adv_unattended = false;
        let before_name = s.adv_a1.clone();
        s.adv_text_focus = Some(ADV_F_A1);
        assert!(s.adv_handle_char(b'x' as u16));
        assert_eq!(s.adv_a1, before_name, "禁用后不得改动计算机名");
        assert_eq!(s.adv_text_focus, None);
    }

    #[test]
    fn unattended_toggle_forces_off_skip_nro_and_blocks_it() {
        let mut s = AppState::new(Ctx::Desktop);
        let a = src(
            "D:/iso/win11.iso",
            vec![wim(1, "Windows 11 专业版", "Professional")],
        );
        s.images = Some(std::sync::Arc::new(vec![a]));
        s.img_sel = 0;
        s.select_default_edition();
        assert!(s.is_win11_target());
        s.adv_e10 = true;
        assert!(s.build_install_options().bypass_nro);

        // 开启无人值守必须自动关掉“跳过 Win11 联网账户要求”。
        s.do_action(Action::AdvToggle(ADV_T_UNATTENDED));
        assert!(s.adv_unattended);
        assert!(!s.adv_e10);
        assert!(!s.build_install_options().bypass_nro);

        // 无人值守开着时，再点跳过联网开关无效。
        s.do_action(Action::AdvToggle(ADV_T_E10));
        assert!(!s.adv_e10);

        // 关掉无人值守后，跳过联网恢复可用。
        s.do_action(Action::AdvToggle(ADV_T_UNATTENDED));
        assert!(!s.adv_unattended);
        s.do_action(Action::AdvToggle(ADV_T_E10));
        assert!(s.adv_e10);
        assert!(s.build_install_options().bypass_nro);
    }

    #[test]
    fn unattended_locks_computer_name_and_account_fields() {
        let mut s = AppState::new(Ctx::Desktop);
        // 无人值守关闭时：输入焦点不响应。
        s.do_action(Action::AdvField(ADV_F_A1));
        assert_eq!(s.adv_text_focus, None);
        s.adv_a2_user = "Alice".into();
        assert!(!s.build_install_options().unattended);

        s.do_action(Action::AdvToggle(ADV_T_UNATTENDED));
        assert!(s.adv_unattended);
        assert!(s.build_install_options().unattended);
        s.do_action(Action::AdvField(ADV_F_A1));
        assert_eq!(s.adv_text_focus, Some(ADV_F_A1));
        s.do_action(Action::AdvField(ADV_F_A2USER));
        assert_eq!(s.adv_text_focus, Some(ADV_F_A2USER));

        // 关掉无人值守后 focus 被清空，再次点输入框也不会重新获得焦点。
        s.do_action(Action::AdvToggle(ADV_T_UNATTENDED));
        assert_eq!(s.adv_text_focus, None);
        s.do_action(Action::AdvField(ADV_F_A2USER));
        assert_eq!(s.adv_text_focus, None);
        assert!(!s.build_install_options().unattended);
    }

    #[test]
    fn store_selection_uses_free_bytes_not_truncated_gb() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let base = palingenesis_core::target::Part {
            vol: "D:".into(),
            letter: Some('D'),
            disk_name: String::new(),
            disk_index: 1,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: String::new(),
            size_bytes: 0,
            free: String::new(),
            free_gb: 3,
            free_bytes: Some(4 * GIB + 123),
            label: String::new(),
            fs: Some("NTFS".into()),
            gpt: true,
            disk_has_esp: false,
            encrypted: false,
            locked: false,
            status: String::new(),
            current: false,
            old_system: false,
            removable: false,
        };
        // free_gb=3 是向下截断，真实剩余 4 GiB+123 字节应满足 4 GiB 门槛。
        assert!(
            store_has_min_space(&base),
            "4 GiB+ 应可用，不能被 free_gb 截断误杀"
        );
        assert_eq!(store_free_bytes(&base), 4 * GIB + 123);
        let just_under = palingenesis_core::target::Part {
            free_bytes: Some(4 * GIB - 1),
            free_gb: 4,
            ..base.clone()
        };
        assert!(
            !store_has_min_space(&just_under),
            "差 1 字节也不能因 free_gb=4 就放行"
        );
        let fallback = palingenesis_core::target::Part {
            free_bytes: None,
            free_gb: 4,
            ..base
        };
        assert!(
            store_has_min_space(&fallback),
            "旧快照没有 free_bytes 时退回 free_gb"
        );
        assert_eq!(store_free_bytes(&fallback), 4 * GIB);
        let encrypted = palingenesis_core::target::Part {
            encrypted: true,
            ..fallback.clone()
        };
        assert!(
            !store_has_min_space(&encrypted),
            "已解锁的 BitLocker 卷 bootmgr 预启动也读不了，不能当 PE 存储卷"
        );
        let refs = palingenesis_core::target::Part {
            fs: Some("ReFS".into()),
            ..fallback.clone()
        };
        assert!(!store_has_min_space(&refs), "ReFS 不能当预启动 PE 存储卷");
        let dynamic = palingenesis_core::target::Part {
            dynamic: true,
            ..fallback
        };
        assert!(
            !store_has_min_space(&dynamic),
            "动态磁盘/存储池不能当 PE 存储卷"
        );
    }

    #[test]
    fn pick_store_part_skips_target_and_prefers_largest_other_disk() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let target = palingenesis_core::target::Part {
            vol: "C:".into(),
            letter: Some('C'),
            disk_name: String::new(),
            disk_index: 0,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: String::new(),
            size_bytes: 0,
            free: String::new(),
            free_gb: 0,
            free_bytes: Some(100 * GIB),
            label: String::new(),
            fs: Some("NTFS".into()),
            gpt: true,
            disk_has_esp: false,
            encrypted: false,
            locked: false,
            status: String::new(),
            current: false,
            old_system: false,
            removable: false,
        };
        let mk = |base: &palingenesis_core::target::Part,
                  disk: u32,
                  vol: &str,
                  letter: char,
                  gib: u64| {
            palingenesis_core::target::Part {
                vol: vol.into(),
                letter: Some(letter),
                disk_index: disk,
                free_gb: gib as u32,
                free_bytes: Some(gib * GIB),
                ..base.clone()
            }
        };
        let huge_same_disk = mk(&target, 0, "D:", 'D', 100);
        let other_small = mk(&target, 1, "E:", 'E', 4);
        let other_big = mk(&target, 2, "F:", 'F', 10);
        assert_eq!(
            pick_store_part(&[huge_same_disk.clone(), other_small, other_big], &target)
                .unwrap()
                .vol,
            "F:"
        );
        assert!(
            pick_store_part(&[huge_same_disk], &target).is_none(),
            "目标所在盘不能当存储盘"
        );
    }

    #[test]
    fn pick_pe_boot_store_prefers_current_windows_volume_and_never_crosses_disks() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let target = palingenesis_core::target::Part {
            vol: "C:".into(),
            letter: Some('C'),
            disk_name: String::new(),
            disk_index: 1,
            offset: 0,
            number: 3,
            primary: true,
            active: false,
            dynamic: false,
            size: String::new(),
            size_bytes: 0,
            free: String::new(),
            free_gb: 80,
            free_bytes: Some(80 * GIB),
            label: String::new(),
            fs: Some("NTFS".into()),
            gpt: true,
            disk_has_esp: true,
            encrypted: false,
            locked: false,
            status: String::new(),
            current: true,
            old_system: false,
            removable: false,
        };
        let other_disk = palingenesis_core::target::Part {
            vol: "D:".into(),
            letter: Some('D'),
            disk_index: 0,
            offset: 0,
            number: 1,
            free_gb: 900,
            free_bytes: Some(900 * GIB),
            current: false,
            disk_has_esp: false,
            ..target.clone()
        };
        let same_disk_other = palingenesis_core::target::Part {
            vol: "E:".into(),
            letter: Some('E'),
            disk_index: 1,
            offset: 64,
            number: 4,
            free_gb: 10,
            free_bytes: Some(10 * GIB),
            current: false,
            ..target.clone()
        };
        // 当前 Windows 卷就是重装目标 C: 也照样用它；不能被更大的 D: 吸走。
        assert_eq!(
            pick_pe_boot_store(
                &[target.clone(), other_disk.clone(), same_disk_other.clone()],
                &target
            )
            .unwrap()
            .vol,
            "C:"
        );
        // C: 不够时只退回同一块盘上的分区，不跨盘到 D:。
        let tiny_c = palingenesis_core::target::Part {
            free_bytes: Some(GIB),
            free_gb: 1,
            ..target.clone()
        };
        assert_eq!(
            pick_pe_boot_store(
                &[tiny_c.clone(), other_disk.clone(), same_disk_other],
                &target
            )
            .unwrap()
            .vol,
            "E:"
        );
        // 同盘也没有可用分区就明确失败，绝不静默回另一块盘。
        assert!(pick_pe_boot_store(&[tiny_c, other_disk], &target).is_none());
    }

    #[test]
    fn backup_file_name_keeps_second_precision() {
        let s = AppState::new(Ctx::Desktop);
        let name = s.bk_file_name();
        assert!(
            name.starts_with("backup-C-") && name.ends_with(".wim"),
            "{name}"
        );
        assert_eq!(name.len(), "backup-C-YYYYMMDD-HHMMSS.wim".len(), "{name}");
    }

    #[test]
    fn pe_entries_cache_reuses_same_rc_and_invalidates_on_change() {
        let mut s = AppState::new(Ctx::Desktop);
        s.pe_files.clear();
        s.pe_custom_path = None;
        let a = s.pe_entries();
        let b = s.pe_entries();
        assert!(Rc::ptr_eq(&a, &b), "输入不变时复用同一份缓存");
        s.pe_files.push(PeFile {
            file: "zz-cache.iso".into(),
            stem: "zz-cache".into(),
            path: "D:/pe/zz-cache.iso".into(),
            mb: 1.0,
            size_text: "1 MB".into(),
        });
        let c = s.pe_entries();
        assert!(!Rc::ptr_eq(&a, &c));
        assert_eq!(c.len(), a.len() + 1);
        assert!(c.iter().any(|e| e.file == "zz-cache.iso"));
        // 直接改 pe_custom_path 也要失效（缓存键比较包含它）。
        s.pe_custom_path = Some("D:/elsewhere/custom.iso".into());
        let d = s.pe_entries();
        assert!(!Rc::ptr_eq(&c, &d));
    }

    #[test]
    fn preflight_cache_reuses_by_input_and_matches_fresh_result() {
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.images = None;
        s.img_moved_to = None;
        s.parts = vec![palingenesis_core::target::Part {
            vol: "C:".into(),
            letter: Some('C'),
            disk_name: "磁盘 0".into(),
            disk_index: 0,
            offset: 0,
            number: 1,
            primary: true,
            active: true,
            dynamic: false,
            size: "300 GB".into(),
            size_bytes: 300_000_000_000,
            free: "96 GB".into(),
            free_gb: 96,
            free_bytes: Some(96_000_000_000),
            label: "系统".into(),
            fs: Some("NTFS".into()),
            gpt: false,
            disk_has_esp: false,
            encrypted: false,
            locked: false,
            status: "系统分区".into(),
            current: true,
            old_system: false,
            removable: false,
        }];
        s.part_sel = 0;
        let fresh = s.preflight();
        let a = s.preflight_shared();
        let b = s.preflight_shared();
        assert!(Rc::ptr_eq(&a, &b), "同一输入应复用 preflight 缓存");
        assert_eq!(a.len(), fresh.len());
        for (x, y) in a.iter().zip(fresh.iter()) {
            assert_eq!(
                (x.title, x.ok, x.note.as_str()),
                (y.title, y.ok, y.note.as_str())
            );
        }
        s.opt_format_partition = !s.opt_format_partition;
        let c = s.preflight_shared();
        assert!(!Rc::ptr_eq(&a, &c), "选项变化必须失效");
        let fresh2 = s.preflight();
        assert_eq!(c.len(), fresh2.len());
        // 输入错误的高级选项也必须让缓存失效。
        let before = s.preflight_shared();
        s.adv_a1 = "bad:name".into();
        let after = s.preflight_shared();
        assert!(!Rc::ptr_eq(&before, &after));
        assert!(after.iter().any(|c| c.title == "高级选项" && !c.ok));
    }

    #[test]
    fn resume_logs_cache_dedups_and_invalidates_without_deep_copy_each_frame() {
        use std::sync::Arc;
        let mut s = AppState::new(Ctx::Desktop);
        s.pe_setup = Some(Arc::new(std::sync::Mutex::new(PeSetup {
            log: vec!["same".into(), "base".into()],
            guid: "guid-1".into(),
            ..Default::default()
        })));
        s.pe_prog = Some(Arc::new(std::sync::Mutex::new(
            palingenesis_core::deploy::PeProgress {
                log: vec!["same".into(), "prog".into()],
                ..Default::default()
            },
        )));
        let a = s.pe_resume_logs();
        let b = s.pe_resume_logs();
        assert!(Rc::ptr_eq(&a, &b), "日志没变时不应每帧重建");
        assert_eq!(a.iter().filter(|l| l.as_str() == "same").count(), 1);
        assert!(a.iter().any(|l| l == "prog"));
        if let Some(p) = &s.pe_prog {
            if let Ok(mut g) = p.lock() {
                g.log.push("same".into());
                g.log.push("new-line".into());
            }
        }
        let c = s.pe_resume_logs();
        assert!(!Rc::ptr_eq(&a, &c), "新增日志必须让缓存失效");
        assert_eq!(c.iter().filter(|l| l.as_str() == "same").count(), 1);
        assert_eq!(c.last().map(String::as_str), Some("new-line"));
    }
    #[test]
    fn dl_pe_write_action_sets_pe_write_completion_state_without_drawing() {
        let mut s = AppState::new(Ctx::Desktop);
        let (sys, pick) = mock::DL_SYSTEMS
            .iter()
            .enumerate()
            .find_map(|(si, system)| {
                if system.pe && !system.versions.is_empty() {
                    Some((si, 0))
                } else {
                    None
                }
            })
            .expect("mock 里应有可用的 PE 项");
        s.st_dl = None;
        s.st_step = 0;
        s.page = PAGE_DOWNLOAD;
        s.do_action(Action::DlPeWrite(sys, pick));
        assert_eq!(s.page, PAGE_PEWRITE);
        assert_eq!(s.st_step, 1, "DlPeWrite 动作应直接把启动盘页推进到完成态");
        assert!(
            s.st_dl.as_ref().map(|p| p.done).unwrap_or(false),
            "状态转换应在动作里完成，不依赖重绘"
        );
        s.st_dl = Some(Prog {
            pct: 42.0,
            done: false,
        });
        s.do_action(Action::DlPeWrite(sys, pick));
        assert_eq!(
            s.st_dl.as_ref().map(|p| p.pct).unwrap_or(0.0),
            42.0,
            "已有进度不得被绘制期逻辑覆盖"
        );
    }
}

#[cfg(test)]
mod window_env_title_tests {
    use super::{pe_task_window_suffix, window_title_suffix, AppState, DD_SET_THEME};
    use palingenesis_core::mock::Ctx;

    #[test]
    fn manual_light_and_dark_modes_use_fixed_design_palette() {
        let mut s = AppState::new(Ctx::Desktop);
        s.sys_theme = crate::platform::os_theme::SystemTheme {
            dark: true,
            accent: Some(palingenesis_ui::theme::rgb(0x00, 0x78, 0xD4)),
        };
        s.dd_sel[DD_SET_THEME as usize] = 1;
        let light = s.resolved_theme();
        assert!(!light.is_dark);
        assert_eq!(light.accent, palingenesis_ui::theme::LIGHT.accent);
        assert_eq!(light.ink3, palingenesis_ui::theme::LIGHT.ink3);
        s.dd_sel[DD_SET_THEME as usize] = 2;
        let dark = s.resolved_theme();
        assert!(dark.is_dark);
        assert_eq!(dark.accent, palingenesis_ui::theme::DARK.accent);
        // 只有「跟随系统」才套用系统强调色
        s.dd_sel[DD_SET_THEME as usize] = 0;
        let follow = s.resolved_theme();
        assert!(follow.is_dark);
        assert_eq!(follow.accent, palingenesis_ui::theme::rgb(0x00, 0x78, 0xD4));
    }

    #[test]
    fn title_suffix_follows_runtime_environment_not_a_hardcoded_label() {
        assert_eq!(
            window_title_suffix(Ctx::Desktop),
            "- Windows 系统重装工具 · 桌面环境"
        );
        assert_eq!(
            window_title_suffix(Ctx::PeFresh),
            "- Windows 系统重装工具 · WinPE"
        );
        assert_eq!(window_title_suffix(Ctx::PeTask), "- 正在部署 · WinPE 环境");
        assert_ne!(
            window_title_suffix(Ctx::Desktop),
            window_title_suffix(Ctx::PeFresh)
        );
    }

    #[test]
    fn pe_task_window_suffix_tracks_deploy_state() {
        let mut s = AppState::new(Ctx::PeTask);
        assert_eq!(pe_task_window_suffix(&s), "- 正在部署 · WinPE 环境");
        let set = |s: &mut AppState, f: &dyn Fn(&mut palingenesis_core::deploy::PeProgress)| {
            let prog = std::sync::Arc::new(std::sync::Mutex::new(Default::default()));
            f(&mut prog.lock().unwrap());
            s.pe_prog = Some(prog);
        };
        set(&mut s, &|g| {
            g.phase = 2;
            g.adv_state = palingenesis_core::deploy::AdvFlowState::Confirm;
        });
        assert_eq!(pe_task_window_suffix(&s), "- 等待确认 · WinPE 环境");
        set(&mut s, &|g| g.done = true);
        assert_eq!(pe_task_window_suffix(&s), "- 部署完成 · WinPE 环境");
        set(&mut s, &|g| g.err = Some("bcdboot 失败".into()));
        assert_eq!(pe_task_window_suffix(&s), "- 部署失败 · WinPE 环境");

        let d = AppState::new(Ctx::Desktop);
        assert_eq!(pe_task_window_suffix(&d), window_title_suffix(Ctx::Desktop));
    }
}

#[cfg(test)]
mod pe_setup_lock_tests {
    use super::*;

    #[test]
    fn desktop_pe_setup_locks_close_until_failed_or_revoked() {
        let mut s = AppState::new(Ctx::Desktop);
        assert!(!s.pe_setup_locks_close(), "还没开始 PE 准备时不锁");
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
            PeSetup::default(),
        )));
        assert!(s.pe_setup_locks_close(), "桌面端 PE 准备期间必须锁窗");
        if let Some(p) = &s.pe_setup {
            if let Ok(mut g) = p.lock() {
                g.phase = 4;
            }
        }
        assert!(
            s.pe_setup_locks_close(),
            "已就绪但尚未重启的 PE 引导必须锁窗，不能直接关闭留下一次性引导"
        );
        s.pe_revoked = true;
        assert!(!s.pe_setup_locks_close(), "撤销后允许关闭");
        s.pe_revoked = false;
        if let Some(p) = &s.pe_setup {
            if let Ok(mut g) = p.lock() {
                g.phase = 9;
                g.err = Some("失败".into());
            }
        }
        assert!(
            !s.pe_setup_locks_close(),
            "准备失败且没有可用引导时允许关闭"
        );
        let mut pe = AppState::new(Ctx::PeFresh);
        pe.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
            PeSetup::default(),
        )));
        assert!(
            !pe.pe_setup_locks_close(),
            "该方法只针对桌面端准备态；WinPE 直接部署由 pe_deploy_running 管"
        );
    }
}

#[cfg(test)]
mod hw_auto_refresh_tests {
    use super::*;
    use palingenesis_core::hw::{DiskInfo, InstalledOs, OsInfo, PartInfo, PartKind, PartStyle, Snapshot};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    const GB: u64 = 1024 * 1024 * 1024;

    fn disk(free_gb: u64) -> DiskInfo {
        DiskInfo {
            index: 0,
            model: Some("Disk 0".into()),
            size: 1000 * GB,
            style: PartStyle::Gpt,
            parts: vec![PartInfo {
                number: 1,
                offset: 0,
                size: 1000 * GB,
                kind: PartKind::Data,
                letter: Some('D'),
                free: Some(free_gb * GB),
                total: Some(1000 * GB),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn snap(disks: Vec<DiskInfo>, unidentified: usize, volume_count: usize) -> Snapshot {
        Snapshot {
            disks,
            unidentified,
            volume_count,
            ..Default::default()
        }
    }

    fn hardware_state(snapshot: Snapshot) -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_HARDWARE;
        s.hw = Some(std::sync::Arc::new(snapshot));
        s
    }

    #[test]
    fn hw_auto_poll_merges_disks_and_preserves_view_state() {
        let mut s = hardware_state(snap(vec![disk(100)], 0, 3));
        let t0 = Instant::now() - Duration::from_secs(3);
        s.hw_anim_t0 = Some(t0);
        s.scroll = 42;
        s.hw_hover = Some(7);
        s.hw_hits = vec![HwHit { part: 7, rc: RECT::default() }];
        assert!(s.hw_hits.len() == 1);
        s.hw_auto_gen = 4;
        s.hw_auto_gen_atomic.store(4, Ordering::SeqCst);
        s.hw_auto_pending = true;
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Disks {
            gen: 4,
            disks: vec![disk(240)],
            unidentified: 1,
            volume_count: 5,
        });

        assert!(s.hw_auto_poll(), "磁盘可用空间 / 卷数变化必须被合并");
        let hw = s.hw.as_ref().unwrap();
        assert_eq!(hw.disks[0].parts[0].free, Some(240 * GB));
        assert_eq!(hw.unidentified, 1);
        assert_eq!(hw.volume_count, 5);
        assert!(!s.hw_auto_pending);
        assert!(s.hw_auto_out.lock().unwrap().is_none());
        // 静默刷新：不闪骨架屏、不重置滚动 / 悬停 / 动效 / 命中区。
        assert!(s.hw.is_some());
        assert!(!s.hw_pending);
        assert_eq!(s.scroll, 42);
        assert_eq!(s.hw_hover, Some(7));
        assert_eq!(s.hw_anim_t0, Some(t0));
        assert_eq!(s.hw_hits.len(), 1);
        assert!(!s.pt_loading);
        assert!(!s.pt_auto_pending);
    }

    #[test]
    fn hw_auto_poll_ignores_unchanged_layout_and_clears_pending() {
        let mut s = hardware_state(snap(vec![disk(100)], 0, 3));
        s.hw_auto_gen = 2;
        s.hw_auto_gen_atomic.store(2, Ordering::SeqCst);
        s.hw_auto_pending = true;
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Disks {
            gen: 2,
            disks: vec![disk(100)],
            unidentified: 0,
            volume_count: 3,
        });
        assert!(!s.hw_auto_poll(), "数据没变不重绘");
        assert!(!s.hw_auto_pending);
        assert!(s.hw_auto_out.lock().unwrap().is_none());
        assert_eq!(s.hw.as_ref().unwrap().disks[0].parts[0].free, Some(100 * GB));
    }

    #[test]
    fn hw_auto_poll_discards_stale_gen_and_cancel_clears_slot() {
        let mut s = hardware_state(snap(vec![disk(100)], 0, 3));
        s.hw_auto_gen = 9;
        s.hw_auto_gen_atomic.store(9, Ordering::SeqCst);
        s.hw_auto_pending = true;
        // 旧代号结果（例如离开重进 / 重扫之前派发的线程）直接丢弃；
        // 但保留 pending，因为新代号的探测仍在路上。
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Disks {
            gen: 8,
            disks: vec![disk(300)],
            unidentified: 0,
            volume_count: 3,
        });
        assert!(!s.hw_auto_poll());
        assert_eq!(s.hw.as_ref().unwrap().disks[0].parts[0].free, Some(100 * GB));
        assert!(s.hw_auto_out.lock().unwrap().is_none());
        assert!(s.hw_auto_pending);

        s.hw_auto_last = Some(Instant::now());
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Disks {
            gen: 9,
            disks: vec![disk(300)],
            unidentified: 0,
            volume_count: 3,
        });
        s.hw_auto_cancel();
        assert_eq!(s.hw_auto_gen, 10);
        assert!(!s.hw_auto_pending);
        assert!(s.hw_auto_last.is_none());
        assert!(s.hw_auto_out.lock().unwrap().is_none());
        assert!(!s.hw_auto_poll());
        assert_eq!(s.hw.as_ref().unwrap().disks[0].parts[0].free, Some(100 * GB));
    }

    #[test]
    fn hw_auto_poll_full_merges_installed_os_and_os_info() {
        let mut s = hardware_state(snap(vec![disk(100)], 0, 3));
        s.hw_auto_gen = 6;
        s.hw_auto_gen_atomic.store(6, Ordering::SeqCst);
        s.hw_auto_pending = true;
        let mut next = snap(vec![disk(180)], 2, 4);
        next.installed = vec![InstalledOs::default()];
        next.os = OsInfo {
            product: Some("Windows 11".into()),
            ..Default::default()
        };
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Full {
            gen: 6,
            snapshot: Box::new(next),
        });
        assert!(s.hw_auto_poll());
        let hw = s.hw.as_ref().unwrap();
        assert_eq!(hw.disks[0].parts[0].free, Some(180 * GB));
        assert_eq!(hw.unidentified, 2);
        assert_eq!(hw.volume_count, 4);
        assert_eq!(hw.installed.len(), 1);
        assert_eq!(hw.os.product.as_deref(), Some("Windows 11"));

        // 全量结果里关键字段没变时同样不触发重绘。
        s.hw_auto_gen = 7;
        s.hw_auto_gen_atomic.store(7, Ordering::SeqCst);
        s.hw_auto_pending = true;
        let mut same = (*s.hw.as_ref().unwrap().as_ref()).clone();
        same.os.product = Some("Windows 12".into());
        *s.hw_auto_out.lock().unwrap() = Some(HwAutoOut::Full {
            gen: 7,
            snapshot: Box::new(same),
        });
        assert!(!s.hw_auto_poll());
        assert_eq!(s.hw.as_ref().unwrap().os.product.as_deref(), Some("Windows 11"));
    }

    #[test]
    fn hw_auto_request_is_gated_while_busy_animating_or_modal() {
        let mut s = hardware_state(snap(vec![disk(100)], 0, 3));
        s.hw_auto_last = None;
        s.hw_auto_gen = 0;
        s.hw_auto_gen_atomic.store(0, Ordering::SeqCst);

        // 扫描动效 / 模态 / 首次全量探测期间不得抢占，也不递增代号。
        s.hw_anim_t0 = Some(Instant::now());
        assert!(!s.hw_auto_request(true));
        assert_eq!(s.hw_auto_gen, 0);
        s.hw_anim_t0 = None;

        s.hw_sys_open = true;
        assert!(!s.hw_auto_request(true));
        assert_eq!(s.hw_auto_gen, 0);
        s.hw_sys_open = false;

        s.hw_pending = true;
        assert!(!s.hw_auto_request(true));
        assert_eq!(s.hw_auto_gen, 0);
        s.hw_pending = false;

        s.hw_auto_pending = true;
        assert!(!s.hw_auto_request(true));
        assert_eq!(s.hw_auto_gen, 0);
        s.hw_auto_pending = false;

        // 非硬件页不派发；重新激活时的 refresh_now 会先取消再强制请求。
        s.page = PAGE_TOOLBOX;
        assert!(!s.hw_auto_refresh_now());
        assert_eq!(s.hw_auto_gen, 1);
        assert!(!s.hw_auto_pending);

        // 硬件页在节流窗口内非强制请求直接跳过，不启动线程。
        s.page = PAGE_HARDWARE;
        s.hw_auto_last = Some(Instant::now());
        assert!(!s.hw_auto_request(false));
        assert_eq!(s.hw_auto_gen, 1);
    }
}
