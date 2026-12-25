//! 屏幕层：六功能页 + 五步向导 + PE 续跑屏（与确定版原型对账）。
//! 坐标 = 内容区本地坐标（视口原点由平台层设置）；返回内容总高供滚动。

use palingenesis_core::mock::{self, Ctx, OsVer};
use palingenesis_core::usb::Phase as UsbPhase;
use windows::Win32::Foundation::RECT;

use crate::format::{bytes_text, cap_text, gib1};

use palingenesis_ui::canvas::Canvas;
use palingenesis_ui::icons::{self, StateIcon};
use palingenesis_ui::sprites::SpriteId;
use palingenesis_ui::theme::{Theme, W_BODY, W_MEDIUM, W_STRONG, W_TITLE};
use palingenesis_ui::widgets::{self, BadgeKind, BtnState, BtnVariant, PhaseState};

use crate::state::*;

mod about;

mod settings;

#[allow(dead_code)]
mod toolbox;
mod toolbox_bitlocker;
mod toolbox_partition;
pub(crate) use toolbox_bitlocker::{bl_modal, toolbox_bitlocker as bitlocker_page};
pub(crate) use toolbox_partition::pt_modal;

mod backup;
pub(crate) use backup::BK_SIZE_GB;

mod download;
use download::{dl_glyph, eta_text, fit_path_px, pxv};

mod pewrite;
pub(crate) use pewrite::*;

mod install;
pub(crate) use install::*;

mod petask;
pub(crate) use petask::*;

mod peflow;
pub(crate) use peflow::adv_confirm_modal as pe_adv_confirm_modal;

mod peget;

mod deploy;
use deploy::{deploy_restarting, flash_phase_text, flash_write_row_states, sum_row};

mod adv;
pub(crate) use adv::adv_confirm_modal;

mod chrome;
pub(crate) use chrome::*;

mod update_modal;
pub(crate) use update_modal::*;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_write_rows_follow_real_phase_not_percent_gates() {
        // Locking 阶段即便 pct 已经涨到 8%，也只能是第一行进行中：
        // 旧阈值会在刚开始复制/还没开始复制时就把前面的行标成完成。
        let rows = flash_write_row_states(Some(UsbPhase::Locking), 8.0);
        assert_eq!(rows, [(false, true), (false, false), (false, false)]);
        let rows = flash_write_row_states(Some(UsbPhase::Writing), 8.0);
        assert_eq!(rows, [(true, false), (false, true), (false, false)]);
        let rows = flash_write_row_states(Some(UsbPhase::Writing), 91.0);
        assert_eq!(rows, [(true, false), (false, true), (false, false)]);
        let rows = flash_write_row_states(Some(UsbPhase::Verifying), 94.0);
        assert_eq!(rows, [(true, false), (true, false), (false, true)]);
        let rows = flash_write_row_states(Some(UsbPhase::Done), 100.0);
        assert_eq!(rows, [(true, false), (true, false), (true, false)]);
        // 原始镜像写盘（flash）使用同一组 Locking/Writing/Verifying/Done，
        // 文案必须通用：不能写「分区与格式化 / 复制 PE 文件 / 写入引导」。
        assert_eq!(flash_phase_text(Some(UsbPhase::Locking)), "准备目标盘");
        assert_eq!(flash_phase_text(Some(UsbPhase::Writing)), "写入镜像内容");
        assert_eq!(flash_phase_text(Some(UsbPhase::Verifying)), "校验写入结果");
        assert_eq!(flash_phase_text(None), "准备中");
    }

    #[test]
    fn usb_write_rows_fallback_without_phase_is_monotonic() {
        // 线程尚未回报 phase 时，按 pct 兜底但不能出现后面的行先完成、前面的还空着。
        for pct in [0.0, 7.9, 8.0, 91.9, 92.0, 99.9, 100.0] {
            let rows = flash_write_row_states(None, pct);
            // 已完成的行必须是前缀；进行中最多一行且紧跟在已完成行之后。
            let done = rows.iter().filter(|r| r.0).count();
            for (i, r) in rows.iter().enumerate() {
                assert_eq!(r.0, i < done, "pct={pct} rows={rows:?}");
                assert!(!(r.0 && r.1));
                assert_eq!(r.1, i == done && done < 3, "pct={pct} rows={rows:?}");
            }
        }
        assert_eq!(
            flash_write_row_states(None, 0.0),
            [(false, true), (false, false), (false, false)]
        );
    }

    #[test]
    fn st_vers_is_derived_from_mock_pe_versions() {
        let versions = st_vers();
        let mock_pe: Vec<_> = mock::DL_SYSTEMS
            .iter()
            .filter(|s| s.pe)
            .flat_map(|s| s.versions.iter())
            .collect();
        assert_eq!(
            versions.len(),
            mock_pe.len(),
            "PE 列表应与 mock 下载清单一一对应"
        );
        for (v, m) in versions.iter().zip(mock_pe) {
            assert_eq!(v.file, m.file);
            assert_eq!(v.size, m.size);
            assert_eq!(v.url, m.url);
            assert_eq!(v.sha256, m.sha256);
            assert_eq!(v.rec, m.rec);
            assert_eq!(
                v.name,
                format!("{} {}", m.v, m.build.trim_start_matches('V'))
            );
            assert!((v.mb - st_size_mb(m.size)).abs() < 0.001);
        }
        assert!(
            std::ptr::eq(st_vers(), versions),
            "再次调用应命中同一份缓存"
        );
    }
}

#[cfg(test)]
mod pefresh_deploy_lock_tests {
    use super::*;
    use palingenesis_core::deploy::PeProgress;
    use std::sync::{Arc, Mutex};

    fn set_progress(s: &mut AppState, phase: u8, done: bool, err: Option<&str>) {
        s.pe_prog = Some(Arc::new(Mutex::new(PeProgress {
            phase,
            pct: 10.0,
            msg: "测试部署".into(),
            done,
            err: err.map(str::to_string),
            ..Default::default()
        })));
    }

    #[test]
    fn pefresh_live_deploy_is_locked_without_cancel_button() {
        let mut s = AppState::new(Ctx::PeFresh);
        s.page = PAGE_INSTALL;
        s.step = STEP_DEPLOY;
        palingenesis_core::deploy::reset_pe_cancel();
        set_progress(&mut s, 1, false, None);
        let m = footer_model(&s);
        assert!(
            !m.buttons
                .iter()
                .any(|(_, _, _, a)| matches!(a, Action::CancelPeTask)),
            "规则：部署一旦开始窗口即锁定，不提供「取消部署」入口"
        );
        assert!(m
            .buttons
            .iter()
            .any(|(_, _, _, a)| matches!(a, Action::RestartNow)));
        assert!(
            m.hint.as_deref().unwrap_or("").contains("锁定"),
            "部署开始后要明确提示窗口已锁定"
        );
        // 第 3 张高级选项进度与第 4 张重建引导同样不提供取消部署。
        set_progress(&mut s, 2, false, None);
        let m2 = footer_model(&s);
        assert!(!m2
            .buttons
            .iter()
            .any(|(_, _, _, a)| matches!(a, Action::CancelPeTask)));
        assert!(m2.hint.as_deref().unwrap_or("").contains("正在执行第 3 张"));
        set_progress(&mut s, 3, false, None);
        let m3 = footer_model(&s);
        assert!(!m3
            .buttons
            .iter()
            .any(|(_, _, _, a)| matches!(a, Action::CancelPeTask)));
        assert!(
            m3.hint.as_deref().unwrap_or("").contains("不能取消"),
            "重建引导阶段要明确告诉用户不能取消、需等待"
        );
    }

    #[test]
    fn pefresh_done_with_reboot_at_opens_restart_countdown_prompt() {
        let mut s = AppState::new(Ctx::PeFresh);
        s.page = PAGE_INSTALL;
        s.step = STEP_DEPLOY;
        set_progress(&mut s, 3, true, None);
        if let Some(p) = &s.pe_prog {
            if let Ok(mut g) = p.lock() {
                g.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
            }
        }
        match s.restart_prompt() {
            Some((secs, true)) => assert!(secs > 0 && secs <= 60),
            other => panic!("WinPE 直接部署完成后应显示 60 秒重启倒计时弹窗，实际 {other:?}"),
        }
    }

    #[test]
    fn restart_modal_body_has_no_semicolons() {
        for body in [restart_modal_body(true), restart_modal_body(false)] {
            assert!(
                !body.contains('；') && !body.contains(';'),
                "重启弹窗描述不能出现分号: {body}"
            );
            assert!(!body.is_empty());
        }
    }

    #[test]
    fn pe_done_and_failed_footer_restart_is_enabled_for_pe_task_and_pefresh() {
        for (ctx, tag) in [(Ctx::PeTask, "PeTask"), (Ctx::PeFresh, "PeFresh")] {
            let mut s = AppState::new(ctx);
            if ctx == Ctx::PeFresh {
                s.page = PAGE_INSTALL;
                s.step = STEP_DEPLOY;
            }
            set_progress(&mut s, 3, true, None);
            let m = footer_model(&s);
            let done = m
                .buttons
                .iter()
                .find(|(_, _, _, a)| matches!(a, Action::RestartNow))
                .unwrap_or_else(|| panic!("{tag} 完成态应有立即重启按钮"));
            assert_eq!(done.0, "立即重启");
            assert!(done.2, "{tag} 完成态立即重启必须可点击");

            set_progress(&mut s, 1, false, Some("应用映像失败"));
            let m = footer_model(&s);
            let log = m
                .buttons
                .iter()
                .find(|(_, _, _, a)| matches!(a, Action::PeLogToggle))
                .unwrap_or_else(|| panic!("{tag} 失败态应有查看日志按钮"));
            assert_eq!(log.0, "查看日志");
            assert!(log.2);
            let restart = m
                .buttons
                .iter()
                .find(|(_, _, _, a)| matches!(a, Action::RestartNow))
                .unwrap_or_else(|| panic!("{tag} 失败态应有直接重启系统按钮"));
            assert_eq!(restart.0, "直接重启系统");
            assert!(restart.2, "{tag} 失败态直接重启系统必须可点击");
            assert!(
                !m.buttons
                    .iter()
                    .any(|(_, _, _, a)| matches!(a, Action::RetryPeDeploy)),
                "{tag} 失败态不应再有重新部署按钮"
            );
            assert!(m.hint_danger, "{tag} 失败态提示为危险色");

            set_progress(&mut s, 1, false, None);
            let m = footer_model(&s);
            let running = m
                .buttons
                .iter()
                .find(|(_, _, _, a)| matches!(a, Action::RestartNow))
                .unwrap();
            assert_eq!(running.0, "完成后重启");
            assert!(!running.2, "{tag} 运行中完成后重启必须禁用");
        }
    }

    #[test]
    fn pe_task_footer_is_locked_while_deploying() {
        // “一键流程”重启进入 PE 后走的是 Ctx::PeTask：部署开始后窗口锁定，不提供取消部署。
        let mut s = AppState::new(Ctx::PeTask);
        palingenesis_core::deploy::reset_pe_cancel();
        set_progress(&mut s, 1, false, None);
        let m = footer_model(&s);
        assert!(!m
            .buttons
            .iter()
            .any(|(_, _, _, a)| matches!(a, Action::CancelPeTask)));
        assert!(m.hint.as_deref().unwrap_or("").contains("锁定"));
    }

    #[test]
    fn adv_confirm_prompt_exposes_countdown_and_suppresses_footer_buttons() {
        let mut s = AppState::new(Ctx::PeFresh);
        s.page = PAGE_INSTALL;
        s.step = STEP_DEPLOY;
        let items = palingenesis_core::options::build_advanced_plan(
            &palingenesis_core::deploy::Task {
                install: palingenesis_core::options::InstallOptions {
                    unattended: true,
                    disable_uac: true,
                    clear_other_disks: true,
                    ..Default::default()
                },
                target_os_major: 10,
                target_os_build: 22631,
                ..Default::default()
            },
        );
        s.pe_prog = Some(Arc::new(Mutex::new(PeProgress {
            phase: 2,
            pct: 100.0,
            adv_state: palingenesis_core::deploy::AdvFlowState::Confirm,
            adv_confirm_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
            adv_items: items,
            ..Default::default()
        })));
        let (secs, items) = s.adv_confirm_prompt().expect("待确认时必须弹出 60 秒最后确认");
        assert!(secs > 0 && secs <= 60);
        assert!(items.iter().any(|i| i.is_pe_item()));
        assert!(items.iter().any(|i| i.phase == palingenesis_core::options::AdvPhase::Postboot));
        // 弹窗打开时底栏不重复放主按钮（按钮在弹窗里）
        let m = footer_model(&s);
        assert!(m.buttons.is_empty(), "确认弹窗打开时底栏不应重复放按钮");
        // 取消高级选项后，弹窗消失
        s.pe_prog.as_ref().unwrap().lock().unwrap().adv_state =
            palingenesis_core::deploy::AdvFlowState::Cancelled;
        assert!(s.adv_confirm_prompt().is_none());
    }

    #[test]
    fn peget_busy_footer_offers_stop_and_resume_hint() {
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_INSTALL;
        s.step = STEP_PE_GET;
        s.peget.phase = PeGetPhase::Downloading;
        let m = footer_model(&s);
        assert!(m
            .buttons
            .iter()
            .any(|(label, _, _, a)| label.contains("停止获取") && matches!(a, Action::Back)));
        assert!(m.hint.as_deref().unwrap_or("").contains("续传"));
    }

    #[test]
    fn pe_deploy_worker_keeps_active_tasks_true_until_thread_exits() {
        let mut s = AppState::new(Ctx::PeFresh);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = done.clone();
        s.pe_task_worker = Some(std::thread::spawn(move || {
            while !d.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }));
        assert!(s.pe_deploy_running());
        assert!(
            s.active_tasks().pe_task,
            "直接部署也必须被当活动任务保护，关窗流程才会拦住"
        );
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        s.pe_task_worker.take().unwrap().join().unwrap();
        assert!(!s.pe_deploy_running());
    }
}

#[cfg(test)]
mod pe_deploy_footer_states_tests {
    use super::*;
    use palingenesis_core::deploy::{AdvFlowState, PeProgress};
    use std::sync::{Arc, Mutex};

    fn app(ctx: Ctx) -> AppState {
        let mut s = AppState::new(ctx);
        if ctx == Ctx::PeFresh {
            s.page = PAGE_INSTALL;
            s.step = STEP_DEPLOY;
        }
        s
    }

    fn set(s: &mut AppState, phase: u8, done: bool, err: Option<&str>, adv: AdvFlowState) {
        s.pe_prog = Some(Arc::new(Mutex::new(PeProgress {
            phase,
            pct: 40.0,
            msg: "测试部署".into(),
            done,
            err: err.map(str::to_string),
            adv_state: adv,
            ..Default::default()
        })));
    }

    fn set_reboot(s: &mut AppState, secs: Option<u64>) {
        if let Some(p) = &s.pe_prog {
            if let Ok(mut g) = p.lock() {
                g.reboot_at = secs.map(|n| std::time::Instant::now() + std::time::Duration::from_secs(n));
            }
        }
    }

    #[test]
    fn footer_running_and_confirm_hints_and_disabled_button() {
        for (ctx, fresh) in [(Ctx::PeTask, false), (Ctx::PeFresh, true)] {
            let mut s = app(ctx);
            set(&mut s, 0, false, None, AdvFlowState::None);
            let m = footer_model(&s);
            assert!(m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("锁定"));
            if fresh {
                assert!(m.hint.as_deref().unwrap().contains("部署开始后窗口已锁定"));
            } else {
                assert!(m.hint.as_deref().unwrap().contains("部署已锁定，不能取消部署"));
            }
            assert_eq!(m.buttons.len(), 1);
            assert_eq!(m.buttons[0].0, "完成后重启");
            assert!(!m.buttons[0].2);

            set(&mut s, 2, false, None, AdvFlowState::Running);
            let m = footer_model(&s);
            assert!(!m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("正在执行第 3 张"));
            assert_eq!(m.buttons[0].0, "完成后重启");
            assert!(!m.buttons[0].2);

            // confirm 但尚未拿到倒计时时刻（例如锁竞争瞬时）：仍给出非危险提示。
            set(&mut s, 2, false, None, AdvFlowState::Confirm);
            let m = footer_model(&s);
            assert!(!m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("60 秒倒计时结束后自动执行"));
            assert_eq!(m.buttons[0].0, "完成后重启");
            assert!(!m.buttons[0].2);

            set(&mut s, 3, false, None, AdvFlowState::Running);
            let m = footer_model(&s);
            assert!(!m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("正在重建引导"));
            assert_eq!(m.buttons[0].0, "完成后重启");
            assert!(!m.buttons[0].2);
        }
    }

    #[test]
    fn footer_failed_has_log_and_retry_with_phase_specific_hint() {
        for (ctx, fresh) in [(Ctx::PeTask, false), (Ctx::PeFresh, true)] {
            let mut s = app(ctx);
            set(&mut s, 0, false, Some("格式化失败"), AdvFlowState::None);
            let m = footer_model(&s);
            assert!(m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("安全"));
            let acts: Vec<Action> = m.buttons.iter().map(|b| b.3).collect();
            assert!(matches!(
                acts.as_slice(),
                [Action::PeLogToggle, Action::RestartNow]
            ));
            assert!(matches!(m.buttons[0].1, BtnVariant::Ghost));
            assert!(matches!(m.buttons[1].1, BtnVariant::Primary));
            assert_eq!(m.buttons[0].0, "查看日志");
            assert_eq!(m.buttons[1].0, "直接重启系统");
            let hint = m.hint.as_deref().unwrap();
            assert!(hint.contains("未格式化 C:"), "{hint}");
            assert!(hint.contains("未写入映像"), "{hint}");
            assert!(hint.contains("未修改引导"), "{hint}");
            assert!(hint.contains("安全重启") && hint.contains("回到原系统"), "{hint}");

            set(&mut s, 1, false, Some("应用映像失败"), AdvFlowState::None);
            let m = footer_model(&s);
            assert!(m.hint_danger);
            if fresh {
                assert!(m.hint.as_deref().unwrap().contains("目标分区可能写了一半"));
            } else {
                assert!(m.hint.as_deref().unwrap().contains("未修改引导"));
            }

            set(&mut s, 3, false, Some("bcdboot 失败"), AdvFlowState::Done);
            let m = footer_model(&s);
            assert!(m.hint_danger);
            assert!(m
                .hint
                .as_deref()
                .unwrap()
                .contains("核心引导未就绪，禁止重启进入新系统"));
            assert!(m
                .buttons
                .iter()
                .any(|b| matches!(b.3, Action::RestartNow)));
            assert!(!m
                .buttons
                .iter()
                .any(|b| matches!(b.3, Action::RetryPeDeploy)));
        }
    }

    #[test]
    fn footer_done_canceled_shows_close_and_restart_and_countdown_is_empty() {
        for (ctx, fresh) in [(Ctx::PeTask, false), (Ctx::PeFresh, true)] {
            let mut s = app(ctx);
            set(&mut s, 3, true, None, AdvFlowState::Done);
            set_reboot(&mut s, None);
            let m = footer_model(&s);
            assert!(!m.hint_danger);
            assert!(m.hint.as_deref().unwrap().contains("自动重启已取消"));
            let acts: Vec<Action> = m.buttons.iter().map(|b| b.3).collect();
            assert!(matches!(
                acts.as_slice(),
                [Action::CloseWindow, Action::RestartNow]
            ));
            assert_eq!(m.buttons[0].0, "关闭");
            assert!(matches!(m.buttons[0].1, BtnVariant::Ghost));
            assert_eq!(m.buttons[1].0, "立即重启");
            assert!(matches!(m.buttons[1].1, BtnVariant::Primary));
            let _ = fresh;

            // 自动倒计时中：弹窗覆盖，底栏按钮与提示为空。
            set_reboot(&mut s, Some(60));
            assert!(s.restart_prompt().is_some());
            let m = footer_model(&s);
            assert!(m.buttons.is_empty());
            assert!(m.hint.is_none());
        }
    }

    #[test]
    fn restart_modal_button_label_has_no_zero_padding() {
        assert_eq!(chrome::restart_modal_button_label(60), "立即重启（60 秒）");
        assert_eq!(chrome::restart_modal_button_label(5), "立即重启（5 秒）");
    }
}

#[cfg(test)]
mod revoked_deploy_footer_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn desktop_revoked() -> AppState {
        let mut s = AppState::new(Ctx::Desktop);
        s.dl_queue.clear();
        s.dl_retiring.clear();
        s.parts = vec![palingenesis_core::target::Part {
            vol: "C:".into(),
            letter: Some('C'),
            disk_name: "测试系统盘".into(),
            disk_index: 0,
            offset: 0,
            number: 1,
            primary: true,
            active: false,
            dynamic: false,
            size: "100 GB".into(),
            size_bytes: 0,
            free: "50 GB".into(),
            free_gb: 50,
            free_bytes: None,
            label: "系统".into(),
            fs: Some("NTFS".into()),
            gpt: true,
            disk_has_esp: true,
            encrypted: false,
            locked: false,
            status: String::new(),
            current: true,
            old_system: false,
            removable: false,
        }];
        s.part_sel = 0;
        s.page = PAGE_INSTALL;
        s.step = STEP_DEPLOY;
        s.pe_setup = None;
        s.pe_revoked = true;
        s
    }

    #[test]
    fn revoked_deploy_footer_offers_back_and_retry() {
        let s = desktop_revoked();
        assert!(s.prepare_mode(), "测试夹具必须处于桌面重启准备态");
        let m = footer_model(&s);
        let back_at = m
            .buttons
            .iter()
            .position(|(label, _, enabled, a)| {
                label == "上一步" && *enabled && matches!(a, Action::Back)
            })
            .expect("撤销 PE 引导后必须有可用的「上一步」");
        let retry_at = m
            .buttons
            .iter()
            .position(|(_, _, _, a)| matches!(a, Action::RetryPeSetup))
            .expect("撤销 PE 引导后仍应能重新准备");
        assert!(back_at < retry_at, "「上一步」应在主按钮左侧");
    }

    #[test]
    fn revoked_deploy_back_returns_to_confirm_and_keeps_deploy_disarmed() {
        let mut s = desktop_revoked();
        s.do_action(Action::Back);
        assert_eq!(s.step, STEP_CONFIRM, "上一步应回到第 4 步确认页");
        assert!(!s.confirmed, "返回确认页后不能沿用已破坏性确认状态");
        assert_eq!(s.scroll, 0);
    }

    #[test]
    fn deploy_step_back_is_ignored_while_preparing_or_ready() {
        let mut s = desktop_revoked();
        s.pe_revoked = false;
        s.pe_setup = Some(Arc::new(Mutex::new(PeSetup {
            phase: 0,
            ..Default::default()
        })));
        let m = footer_model(&s);
        assert!(!m
            .buttons
            .iter()
            .any(|(label, _, _, a)| label == "上一步" && matches!(a, Action::Back)));
        s.do_action(Action::Back);
        assert_eq!(s.step, STEP_DEPLOY, "准备中不能用 Back 绕过第 5 步锁定");
    }
}
