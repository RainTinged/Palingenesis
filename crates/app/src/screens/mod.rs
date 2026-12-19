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

mod peget;

mod deploy;
use deploy::{deploy_restarting, flash_phase_text, flash_write_row_states, sum_row};

mod adv;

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
        assert_eq!(flash_write_row_states(None, 0.0), [(false, true), (false, false), (false, false)]);
    }

    #[test]
    fn st_vers_is_derived_from_mock_pe_versions() {
        let versions = st_vers();
        let mock_pe: Vec<_> = mock::DL_SYSTEMS
            .iter()
            .filter(|s| s.pe)
            .flat_map(|s| s.versions.iter())
            .collect();
        assert_eq!(versions.len(), mock_pe.len(), "PE 列表应与 mock 下载清单一一对应");
        for (v, m) in versions.iter().zip(mock_pe) {
            assert_eq!(v.file, m.file);
            assert_eq!(v.size, m.size);
            assert_eq!(v.url, m.url);
            assert_eq!(v.sha256, m.sha256);
            assert_eq!(v.rec, m.rec);
            assert_eq!(v.name, format!("{} {}", m.v, m.build.trim_start_matches('V')));
            assert!((v.mb - st_size_mb(m.size)).abs() < 0.001);
        }
        assert!(std::ptr::eq(st_vers(), versions), "再次调用应命中同一份缓存");
    }
}
