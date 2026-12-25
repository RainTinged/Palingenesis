//! 仅 debug 构建的截图 / 演示钩子。
//!
//! 这些函数靠环境变量把界面直接推到某个状态（下载中、准备好、已写入、失败…），
//! 只用于本地截图与回归验收：`#[cfg(debug_assertions)]` 控制，release 里不会编译。
//! 之所以单独成文件，是为了不把演示逻辑混进真实的业务流程（state.rs）。

#![allow(dead_code)]

use crate::state::{
    AppState, Backup, BkLast, PeSetup, Prog, BK_DONE, BK_FAIL, BK_RUN, BK_VERIFY, ST_ERR_DL,
    ST_ERR_WRITE,
};
use palingenesis_core::images::ImageSource;
use palingenesis_core::target::Part;
/// QA：`PAL_START=dl|ready|confirm|write|done|reboot|werr|dlerr|vlist`
/// 直接跳到「制作启动盘」某个状态。仅 debug 构建编译，release 不生效。
#[cfg(debug_assertions)]
pub fn qa_start(s: &mut AppState) {
    let Ok(v) = std::env::var("PAL_START") else {
        return;
    };
    // 任何 PAL_START 都是 QA 视觉模拟：倒计时只显示，不触发真实写盘 / 重启。
    s.qa_sim = true;
    match v.as_str() {
        "dl" => {
            s.st_dl = Some(Prog {
                pct: 61.0,
                done: false,
            });
            s.st_paused = true;
        }
        "ready" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            })
        }
        "confirm" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_step = 2;
        }
        "write" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_step = 2;
            s.st_ok = true;
            s.st_wr = Some(Prog {
                pct: 42.0,
                done: false,
            });
            s.st_paused = true;
        }
        "done" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_step = 2;
            s.st_ok = true;
            s.st_wr = Some(Prog {
                pct: 100.0,
                done: true,
            });
        }
        "reboot" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_step = 3;
            s.st_ok = true;
            s.st_wr = Some(Prog {
                pct: 100.0,
                done: true,
            });
        }
        "werr" => {
            s.st_dl = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_step = 2;
            s.st_ok = true;
            s.st_wr = Some(Prog {
                pct: 42.0,
                done: false,
            });
            s.st_paused = true;
            s.st_err = ST_ERR_WRITE;
        }
        "dlerr" => {
            s.st_dl = Some(Prog {
                pct: 61.0,
                done: false,
            });
            s.st_paused = true;
            s.st_err = ST_ERR_DL;
        }
        "vlist" => {
            s.st_ver_open = true;
            s.pe_list_reveal = true;
        }
        "opts0" => {
            // 两项「选项」都关：用于核对第 2/4 步的文案与实际后果
            s.opt_format_partition = false;
            s.opt_add_boot = false;
            s.step = 4;
        }
        "prepready" => {
            // 桌面模式第 5 步：PE 准备就绪（截图 60 秒倒计时用；不要真重启）
            s.step = 5;
            s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
                crate::state::PeSetup {
                    phase: 4,
                    msg: "PE 引导已就绪".into(),
                    ..Default::default()
                },
            )));
        }
        "deploydone" => {
            // 部署完成 + 60 秒重启倒计时（截图/验收用，不碰磁盘）
            s.step = 5;
            s.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(
                palingenesis_core::deploy::PeProgress {
                    phase: 3,
                    pct: 100.0,
                    done: true,
                    msg: "部署完成，60 秒后自动重启".into(),
                    image_name: "Windows11_Client_x64_zh-cn_26300_9457.iso".into(),
                    target: "磁盘 0 · 分区 3 · C:".into(),
                    store: "E:".into(),
                    reboot_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
                    ..Default::default()
                },
            )));
        }
        "prepcanceled" => {
            // 桌面模式第 5 步：准备就绪但用户已点「取消自动重启」
            s.step = 5;
            s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(
                crate::state::PeSetup {
                    phase: 4,
                    msg: "PE 引导已就绪".into(),
                    ..Default::default()
                },
            )));
            s.prep_restart_canceled = true;
        }
        "deploycanceled" => {
            // 部署完成但自动重启已取消（reboot_at = None）
            s.step = 5;
            s.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(
                palingenesis_core::deploy::PeProgress {
                    phase: 3,
                    pct: 100.0,
                    done: true,
                    msg: "部署完成".into(),
                    image_name: "Windows11_Client_x64_zh-cn_26300_9457.iso".into(),
                    target: "磁盘 0 · 分区 3 · C:".into(),
                    store: "E:".into(),
                    ..Default::default()
                },
            )));
        }
        "deploydemo" => {
            // PE 桌面态部署进度（直接写分区）的界面演示：只造进度，不碰磁盘
            s.step = 5;
            s.pe_log_open = true;
            s.pe_prog = Some(std::sync::Arc::new(std::sync::Mutex::new(
                palingenesis_core::deploy::PeProgress {
                    phase: 1,
                    pct: 37.0,
                    msg: "Applying image 1 (0/1) 37% done".into(),
                    image_name: "Win11_24H2_Chinese_Simplified_x64.iso".into(),
                    target: "磁盘 0 · 分区 3 · D:".into(),
                    store: "E:".into(),
                    log: vec![
                        "已格式化 D:".into(),
                        "应用映像…".into(),
                        "wimlib: opening WIM".into(),
                        "wimlib: applying image 1".into(),
                        "Applying image 1 (0/1) 12% done".into(),
                        "Applying image 1 (0/1) 24% done".into(),
                        "Applying image 1 (0/1) 31% done".into(),
                        "Applying image 1 (0/1) 37% done".into(),
                    ],
                    ..Default::default()
                },
            )));
        }
        _ => {}
    }
}

/// QA：`PAL_DEMO_CONFIRM=1` 时塞一条演示镜像 + 一个 C: 分区，方便截图确认页。
/// `=bad` 时空间故意不足，用来检查「失败项 + 纠正条」的样子（仅 debug）。
#[cfg(debug_assertions)]
pub fn qa_confirm_demo(s: &mut AppState) {
    let Ok(mode) = std::env::var("PAL_DEMO_CONFIRM") else {
        return;
    };
    // 演示镜像 / 演示分区只用于截图；后续真实部署入口会被 qa_sim 拦住，不写盘。
    s.qa_sim = true;
    let bad = mode == "bad";
    if mode == "opts" {
        // 选项卡的另一种状态：只保留添加引导。
        s.opt_format_partition = false;
        s.opt_add_boot = true;
    }
    use palingenesis_core::images::SourceKind;
    use palingenesis_core::wim::WimImage;

    let mk_im = |index: u32, disp: &str, edition: &str, bytes: u64| WimImage {
        index,
        name: Some(format!("Windows 11 {}", edition)),
        display_name: Some(disp.to_string()),
        edition: Some(edition.to_string()),
        arch: Some(9),
        version: Some("10.0.26300.9457".to_string()),
        created: Some("2026/09/14 02:47".to_string()),
        bytes: Some(bytes),
    };

    let src = ImageSource {
        path: "D:\\Windows11_Client_x64_zh-cn_26300_9457.iso".to_string(),
        file_name: "Windows11_Client_x64_zh-cn_26300_9457.iso".to_string(),
        kind: Some(SourceKind::Iso),
        file_bytes: 6_400_000_000,
        os_family: Some(11),
        build: Some(26300),
        os_label: Some("Win11 25H2 (26300)".to_string()),
        images: vec![
            mk_im(1, "Windows 11 家庭版", "Core", 24_600_000_000),
            mk_im(
                2,
                "Windows 11 家庭单语言版",
                "CoreSingleLanguage",
                24_600_000_000,
            ),
            mk_im(3, "Windows 11 教育版", "Education", 25_600_000_000),
            mk_im(4, "Windows 11 专业版", "Professional", 25_600_000_000),
        ],
        ..Default::default()
    };
    s.images = Some(std::sync::Arc::new(vec![src]));
    s.img_sel = 0;
    s.edition = 3;
    s.images_pending = false;
    // 演示镜像不是从 ISO\ 扫出来的；把监看基线对齐当前目录，
    // 否则 800ms 定时器会把它当成目录变化并重扫清空（QA 截图会闪一下就没）。
    s.img_sig = palingenesis_core::images::dir_signature(&s.scan_root);

    // 演示分区：`step2` = 桌面 4 个可用/不可用分区；`pe` = PE 下全部可选（一个 BitLocker 锁）
    let mk = |vol: &str,
              disk: u32,
              gb: u64,
              free: u64,
              label: &str,
              current: bool,
              enc: bool,
              esp: bool| Part {
        vol: vol.to_string(),
        letter: vol.chars().next(),
        disk_name: format!("磁盘 {disk}"),
        disk_index: disk,
        offset: 0,
        number: 0,
        primary: true,
        active: false,
        dynamic: false,
        size: format!("{gb} GB"),
        size_bytes: gb << 30,
        free: format!("{free} GB"),
        free_gb: free as u32,
        free_bytes: Some(free << 30),
        label: label.to_string(),
        fs: Some("NTFS".to_string()),
        gpt: true,
        disk_has_esp: esp,
        encrypted: enc,
        locked: false,
        status: if current {
            "当前系统"
        } else {
            "数据分区"
        }
        .to_string(),
        current,
        old_system: false,
        removable: false,
    };

    s.parts = match mode.as_str() {
        "step2" => vec![
            mk("C:", 1, 300, 96, "系统", true, false, true),
            mk("E:", 1, 631, 104, "软件", false, false, true),
            mk("D:", 0, 931, 900, "数据", false, false, true),
            mk("F:", 2, 931, 284, "游戏", false, false, true),
        ],
        "pe" => {
            let mut v = vec![
                mk("C:", 1, 300, 96, "系统", false, false, true),
                mk("E:", 1, 631, 104, "软件", false, false, true),
                mk("D:", 0, 931, 900, "数据", false, false, true),
                mk("F:", 2, 931, 284, "游戏", false, true, true),
            ];
            v[0].old_system = true;
            v[0].status = "原系统".to_string();
            v
        }
        "noesp" => vec![mk("C:", 1, 300, 96, "系统", true, false, false)],
        // QA：空间不足（模拟用户截图：D: 11 GB / 可用 3 GB）
        "step2low" => vec![
            mk("C:", 1, 47, 18, "系统", true, false, true),
            mk("D:", 0, 11, 3, "新加卷", false, false, true),
            mk("E:", 0, 59, 45, "数据", false, false, true),
        ],
        _ => vec![Part {
            vol: "C:".to_string(),
            letter: Some('C'),
            disk_name: "磁盘 1".to_string(),
            disk_index: 1,
            offset: 0,
            number: 0,
            primary: true,
            active: false,
            dynamic: false,
            size: "120 GB".to_string(),
            size_bytes: 120_000_000_000,
            free: if bad {
                "40 GB".to_string()
            } else {
                "96 GB".to_string()
            },
            free_gb: if bad { 40 } else { 96 },
            free_bytes: Some(if bad { 40_000_000_000 } else { 96_000_000_000 }),
            label: "系统".to_string(),
            fs: Some("NTFS".to_string()),
            gpt: true,
            disk_has_esp: true,
            encrypted: false,
            locked: false,
            status: "系统".to_string(),
            current: true,
            old_system: false,
            removable: false,
        }],
    };
    s.part_sel = 0;

    // UI 演示：注入一个假的准备状态，方便截图第 5 步（仅 debug）
    if let Ok(v) = std::env::var("PAL_DEMO_SETUP") {
        if v == "live" {
            // 后台线程逐步推进阶段：用来验证「界面会自己刷新」，不要滚鼠标
            let shared = std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
                phase: 0,
                msg: "检查目标与存储…".into(),
                storage: "D:".into(),
                ..Default::default()
            }));
            s.pe_setup = Some(shared.clone());
            std::thread::spawn(move || {
                let msgs = [
                    "检查目标与存储…",
                    "准备 PE：注入程序、运行库与启动钩子…",
                    "写入 PE 负载与任务…",
                    "注册一次性 PE 引导项…",
                    "已就绪：重启会自动进入 PE 完成部署",
                ];
                for (i, m) in msgs.iter().enumerate() {
                    std::thread::sleep(std::time::Duration::from_millis(900));
                    if let Ok(mut g) = shared.lock() {
                        g.phase = i as u8;
                        g.msg = (*m).to_string();
                        g.log.push(format!("[demo] {m}"));
                        if i == 4 {
                            g.guid = "{0e1f2a3b-4c5d-6e7f-8091-a2b3c4d5e6f7}".into();
                            g.rd_guid = "{ramdiskoptions}".into();
                        }
                    }
                }
            });
            s.step = 5;
            return;
        }
        let fail = v == "fail";
        s.pe_setup = Some(std::sync::Arc::new(std::sync::Mutex::new(PeSetup {
            phase: if fail { 9 } else { 4 },
            msg: if fail {
                "注册引导失败：拒绝访问".into()
            } else {
                "已就绪：重启会自动进入 PE 完成部署".into()
            },
            guid: "{0e1f2a3b-4c5d-6e7f-8091-a2b3c4d5e6f7}".into(),
            rd_guid: "{ramdiskoptions}".into(),
            storage: "D:".into(),
            err: if fail {
                Some("注册引导失败：拒绝访问".into())
            } else {
                None
            },
            ..Default::default()
        })));
        s.step = 5;
    }
}

/// QA：`PAL_BK=run|verify|done|fail` 直接进备份页某个状态（仅 debug）。
#[cfg(debug_assertions)]
pub fn qa_backup(s: &mut AppState) {
    let Ok(v) = std::env::var("PAL_BK") else {
        return;
    };
    s.qa_sim = true;
    let (ph, pct) = match v.as_str() {
        "run" => (BK_RUN, 42.0),
        "verify" => (BK_VERIFY, 63.0),
        "done" => (BK_DONE, 100.0),
        "fail" => (BK_FAIL, 0.0),
        _ => return,
    };
    // QA 截图里的「已处理 / 已读」要和进度条对得上：
    // 写入阶段按 16 GiB 源数据，校验阶段按 9.5 GiB 的 WIM 走到 pct。
    let (total_bytes, written_bytes) = if ph == BK_VERIFY {
        let total = (9.5 * (1u64 << 30) as f64) as u64;
        (total, (total as f64 * pct as f64 / 100.0) as u64)
    } else {
        let total = 16u64 << 30;
        (total, (total as f64 * pct as f64 / 100.0) as u64)
    };
    s.backup = Some(Backup {
        ph,
        pct,
        file: s.bk_file_name(),
        size_gb: crate::screens::BK_SIZE_GB,
        started: std::time::Instant::now() - std::time::Duration::from_secs(200),
        stage_t0: std::time::Instant::now() - std::time::Duration::from_secs(120),
        err: if ph == BK_FAIL {
            "目标磁盘在写入过程中断开（设备已移除）".to_string()
        } else {
            String::new()
        },
        written_bytes,
        total_bytes,
        size_bytes: 0,
        sha256: String::new(),
    });
    if ph == BK_DONE {
        s.bk_last = Some(BkLast::now(crate::screens::BK_SIZE_GB));
    }
}

/// QA：`PAL_RSPACE=confirm|run|done|err`（或命令行 `--qa-restore <state>`）直接进
/// 「还原 U 盘空间」某个状态（仅 debug）。
///
/// 只摆界面状态，**不跑 diskpart**。命令行形式是为了让提权重启后参数还在
/// （`relaunch_as_admin` 会原样带上参数，而环境变量过不了 UAC）。
#[cfg(debug_assertions)]
pub fn qa_restore(s: &mut AppState) {
    let v = std::env::var("PAL_RSPACE").ok().or_else(|| {
        let mut it = std::env::args().skip_while(|a| a != "--qa-restore");
        it.next()?;
        it.next()
    });
    let Some(v) = v else { return };
    // 演示状态不跑 diskpart；同时禁止从此状态发起真实写入 / 重启。
    s.qa_sim = true;
    match v.as_str() {
        "confirm" => {
            s.st_r_open = true;
            s.st_r_ok = false;
        }
        "run" => {
            let ctl = palingenesis_core::usb::Ctl::new();
            ctl.demo_set(palingenesis_core::usb::Phase::Formatting, 55.0);
            s.st_r_open = true;
            s.st_r = Some(Prog {
                pct: 55.0,
                done: false,
            });
            s.st_r_ctl = Some(ctl);
        }
        "done" => {
            s.st_r_open = true;
            s.st_r = Some(Prog {
                pct: 100.0,
                done: true,
            });
            s.st_r_letter = Some('F');
        }
        "err" => {
            s.st_r_open = true;
            s.st_r_err = Some("磁盘 3 在格式化时断开（设备已移除）".to_string());
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- PE 部署界面演示

use palingenesis_core::deploy::PeProgress;
use std::sync::{Arc, Mutex};

/// `PAL_PETASK_DEMO=run|fail`：造一段 PE 部署进度，用来核对界面（不碰任何磁盘）。
/// 返回 true 表示已接管，调用方不要再跑真实部署。
pub fn demo_pe_task(prog: &Arc<Mutex<PeProgress>>) -> bool {
    let Ok(mode) = std::env::var("PAL_PETASK_DEMO") else {
        return false;
    };
    let fail = mode == "fail";
    let cancel = mode == "cancel";
    let zero = mode == "zero";
    let adv_fail = mode == "advfail";
    let shared = prog.clone();
    if let Ok(mut g) = shared.lock() {
        g.image_name = "Win11_24H2_Chinese_Simplified_x64.iso".into();
        g.target = "磁盘 0 · 分区 3 · C:".into();
        g.store = "E:".into();
    }
    if cancel {
        // 已点「取消自动重启」的完成态：done 保持，reboot_at 为空
        if let Ok(mut g) = shared.lock() {
            g.phase = 3;
            g.pct = 100.0;
            g.done = true;
            g.msg = "部署完成".into();
            g.log.push("== 部署完成 ==".into());
        }
        return true;
    }
    let demo_items = |fail_some: bool| -> Vec<palingenesis_core::options::AdvItem> {
        let opts = palingenesis_core::options::InstallOptions {
            unattended: true,
            desktop_this_pc: true,
            disable_uac: true,
            block_bitlocker_auto: true,
            bypass_nro: true,
            bypass_win11_hw: true,
            clear_other_disks: true,
            ..Default::default()
        };
        let mut task = palingenesis_core::deploy::Task {
            install: opts,
            target_os_major: 10,
            target_os_build: 22631,
            ..Default::default()
        };
        task.install.hook_setup = Some(palingenesis_core::options::HookCmd {
            cmd: "f2.cmd".into(),
            ..Default::default()
        });
        task.install.hook_first_logon = Some(palingenesis_core::options::HookCmd {
            cmd: "f3.cmd".into(),
            ..Default::default()
        });
        let mut items = palingenesis_core::options::build_advanced_plan(&task);
        for it in &mut items {
            use palingenesis_core::options::{AdvPhase, AdvStatus};
            if it.phase == AdvPhase::Postboot {
                it.status = AdvStatus::Waiting;
            } else if it.status != AdvStatus::Skipped {
                if fail_some && it.id == "reg_import" {
                    it.status = AdvStatus::Failed;
                    it.detail = "失败 · 缺少 user.reg，已回退".into();
                    it.error = Some("缺少 user.reg".into());
                } else {
                    it.status = AdvStatus::Done;
                    it.detail = "完成 · PE 离线写入".into();
                }
            }
        }
        items
    };
    std::thread::spawn(move || {
        let steps: [(u8, f32, &str); 11] = [
            (0, 20.0, "核对磁盘签名…"),
            (0, 45.0, "格式化 C: …"),
            (0, 100.0, "C: 已格式化（NTFS）"),
            (1, 0.0, "应用映像…"),
            (1, 37.0, "Applying image 1 (0/1) 37% done"),
            (1, 100.0, "映像应用完成"),
            (2, 10.0, "等待高级选项最后确认（60 秒倒计时）…"),
            (2, 55.0, "执行 PE 内高级选项…"),
            (2, 100.0, "PE 内高级选项已进入终态"),
            (3, 50.0, "bcdboot 重建引导…"),
            (3, 100.0, "引导已重建（ESP 已写入 bootmgfw.efi）"),
        ];
        for (ph, pct, msg) in steps {
            std::thread::sleep(std::time::Duration::from_millis(700));
            if let Ok(mut g) = shared.lock() {
                g.phase = ph;
                g.pct = pct;
                g.msg = msg.to_string();
                g.log.push(msg.to_string());
                if ph == 2 {
                    if zero {
                        g.adv_state = palingenesis_core::deploy::AdvFlowState::NoOptions;
                        g.adv_items.clear();
                    } else if pct <= 10.0 {
                        g.adv_state = palingenesis_core::deploy::AdvFlowState::Confirm;
                        g.adv_confirm_at =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
                        g.adv_items = demo_items(adv_fail);
                    } else if pct >= 100.0 {
                        g.adv_state = palingenesis_core::deploy::AdvFlowState::Done;
                        g.adv_confirm_at = None;
                        g.adv_items = demo_items(adv_fail);
                    } else {
                        g.adv_state = palingenesis_core::deploy::AdvFlowState::Running;
                        g.adv_items = demo_items(adv_fail);
                    }
                }
            }
            // fail 模式：停在「应用映像 37%」的失败瞬间，最贴近真实故障
            if fail && ph == 1 && pct >= 37.0 {
                std::thread::sleep(std::time::Duration::from_millis(600));
                if let Ok(mut g) = shared.lock() {
                    g.phase = 1;
                    g.err = Some(
                        "应用映像失败：wimlib 返回非 0（退出码 12）；详细日志见 E:\\Palingenesis\\logs\\pe-20261218-1200.log"
                            .into(),
                    );
                    g.log.push("wimlib 退出码 12".into());
                }
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(700));
        if let Ok(mut g) = shared.lock() {
            g.phase = 3;
            g.pct = 100.0;
            g.done = true;
            g.msg = "部署完成".into();
            g.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
            if zero {
                g.adv_state = palingenesis_core::deploy::AdvFlowState::NoOptions;
                g.adv_items.clear();
            } else {
                g.adv_state = palingenesis_core::deploy::AdvFlowState::Done;
                g.adv_items = demo_items(adv_fail);
            }
            g.log.push("== 部署完成 ==".into());
        }
    });
    true
}

/// QA：`--hw-vm-fixture` 把一次真实快照的展示字段改成截图里 VMware Windows 10 VM 的极端值，
/// 用于在宿主机复现英文版系统、超长 BIOS 版本、`Dram` 与 Intel 440BX 主板的排版。仅 debug 构建生效。
#[cfg(debug_assertions)]
pub fn qa_hw_vm_fixture(snap: &mut palingenesis_core::hw::Snapshot) {
    if !std::env::args().any(|a| a == "--hw-vm-fixture") {
        return;
    }
    snap.os.product = Some("Windows 10 Pro for Workstations".into());
    snap.os.edition = Some("Windows 10 Pro for Workstations".into());
    snap.os.display_version = Some("22H2".into());
    snap.os.build = Some("19045".into());
    snap.board.manufacturer = Some("Intel Corporation".into());
    snap.board.product = Some("440BX Desktop Reference Platform".into());
    snap.firmware.kind = Some(palingenesis_core::hw::FirmKind::Uefi);
    snap.firmware.secure_boot = Some(false);
    snap.firmware.bios_version = Some("VMW75966.B64.2603102050".into());
    snap.firmware.bios_vendor = Some("VMware, Inc.".into());
    snap.firmware.tpm = None;
    snap.cpu.manufacturer = Some("Advanced Micro Devices, Inc.".into());
    snap.cpu.brand = Some("AMD Ryzen 7 3700X 8-Core Processor".into());
    // 截图里 6 vCPU 的 VM：拓扑 6 核 / 6 线程，UI 照实写「6 核 · 6 线程」。
    snap.cpu.cores = Some(6);
    snap.cpu.threads = Some(6);
    snap.cpu.max_speed_mhz = Some(3910);
    snap.cpu.clock_mhz = Some(4100);
    if let Some(m) = snap.memory.modules.first_mut() {
        m.kind = Some("Dram".into());
    }
}

/// QA：`PAL_UPDATE_DEMO=<scenario>` 直接给自绘更新结果弹窗注入某个规则场景，
/// 只用于本地截图验收；仅 debug 构建编译，release 不生效。
#[cfg(debug_assertions)]
pub fn qa_update_demo(s: &mut AppState) {
    let Ok(v) = std::env::var("PAL_UPDATE_DEMO") else {
        return;
    };
    let scenario = match v.as_str() {
        "confirm" | "busy" => "download-ready",
        other => other,
    };
    if let Some(notice) = crate::platform::update::qa_update_notice(scenario) {
        s.update_dialog = Some(notice);
        match v.as_str() {
            "confirm" => {
                s.page = crate::state::PAGE_SETTINGS;
                s.update_confirm = Some(crate::platform::update::UpdateConfirm::Install);
            }
            "busy" => {
                s.page = crate::state::PAGE_SETTINGS;
                s.update_confirm = Some(crate::platform::update::UpdateConfirm::Busy);
            }
            _ => {}
        }
    }
}
