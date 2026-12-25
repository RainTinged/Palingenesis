//! PE 续跑屏（隐藏外壳）与第 3 步就绪/倒计时读取辅助——由 screens.rs 拆出。

use super::*;

// ============ 展开日志盒：内部滚动 ============

/// 日志内滚的新 scroll/max：原在底部（或刚展开 scroll=MAX）时跟到最新；用户向上翻后保持。
fn log_scroll_after(len: usize, lh: i32, view_h: i32, scroll: i32, old_max: i32) -> (i32, i32) {
    let content_h = len.max(1) as i32 * lh.max(1);
    let max = (content_h - view_h.max(1)).max(0);
    let next = if scroll >= old_max {
        max
    } else {
        scroll.clamp(0, max)
    };
    (next, max)
}

/// 在已画好底框的日志盒里绘制行内容 + 盒内滚动条。
/// 只裁剪在盒内：内容高度不再计入页面高度，滚轮/拖动也只动这个盒子。
pub(crate) unsafe fn log_scroll_box(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    lbox: RECT,
    lines: &[String],
    lh: i32,
    pad_in: i32,
) {
    let px = |v: i32| t.px(v);
    let view = rc(
        lbox.left + px(12),
        lbox.top + pad_in,
        (lbox.right - lbox.left - px(24)).max(1),
        (lbox.bottom - lbox.top - pad_in * 2).max(1),
    );
    let view_h = (view.bottom - view.top).max(1);
    let (scroll, max) = log_scroll_after(
        lines.len(),
        lh,
        view_h,
        app.log_view.scroll,
        app.log_view.max,
    );
    app.log_view.rect = view;
    app.log_view.scroll = scroll;
    app.log_view.max = max;
    app.log_view.active = max > 0;

    let sbw = t.sp1;
    let lane = if max > 0 { sbw + px(8) } else { 0 };
    let text_w = (view.right - view.left - lane).max(1);
    let clip = c.clip(&view);
    if lines.is_empty() {
        c.text(
            view.left,
            view.top,
            "· 等待输出…",
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    } else {
        for (i, s) in lines.iter().enumerate() {
            let ly = view.top - scroll + i as i32 * lh;
            if ly + lh <= view.top || ly >= view.bottom {
                continue;
            }
            let ln = format!("· {s}");
            c.text_ellipsis(
                &rc(view.left, ly, text_w, lh),
                &ln,
                t.ink3,
                t.font_mini,
                W_BODY,
                true,
            );
        }
    }
    c.restore_clip(clip);

    if max > 0 {
        let track_top = view.top;
        let thumb_h = (view_h * view_h / (view_h + max).max(1))
            .max(px(24))
            .min(view_h);
        let thumb_y = track_top + (view_h - thumb_h) * scroll / max;
        let x = view.right - sbw;
        // 淡轨道 + 滑块：明确这是日志盒自己的滚动条。
        c.round_rect(&rc(x, track_top, sbw, view_h), t.line, t.line, sbw / 2);
        c.round_rect(&rc(x, thumb_y, sbw, thumb_h), t.sbar, t.sbar, sbw / 2);
        let (ox, oy) = (app.origin_x, app.origin_y);
        app.sbar_log = Some(SbarGeom {
            track: rc(x + ox, track_top + oy, sbw, view_h),
            thumb: rc(x + ox, thumb_y + oy, sbw, thumb_h),
            max,
        });
    } else {
        app.sbar_log = None;
    }
}

// ============ PE 续跑屏（隐藏外壳，五阶段进度） ============

pub(crate) unsafe fn pe_task(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    super::peflow::deploy_body(app, c, t, w, 0, false)
}

/// 第 3 步 PE 获取：是否已就绪可进入确认。
pub(crate) fn pe_get_can_continue(app: &AppState) -> bool {
    app.peget_can_continue()
}

/// 第 3 步 PE 获取：就绪后 30 秒自动确认的剩余秒数（0 = 无倒计时）。
pub(crate) fn pe_get_countdown_secs(app: &AppState) -> u32 {
    app.peget_auto_secs().unwrap_or(0)
}

#[cfg(test)]
mod log_scroll_tests {
    use super::log_scroll_after;

    #[test]
    fn log_scroll_follows_bottom_until_user_scrolls_up() {
        // 内容超过视口：刚展开 (scroll >= old_max) 直接贴最新底部。
        assert_eq!(log_scroll_after(50, 18, 100, i32::MAX, 0), (800, 800));
        // 已在底部时来了新日志：仍跟随到底部。
        assert_eq!(log_scroll_after(60, 18, 100, 800, 800), (980, 980));
        // 用户往上翻了：新日志到达不抢滚动位置。
        assert_eq!(log_scroll_after(60, 18, 100, 40, 800), (40, 980));
        // 内容变少：夹到新 max。
        assert_eq!(log_scroll_after(5, 18, 100, 40, 800), (0, 0));
        // 不溢出时 max=0，绝不出现无意义滚动条。
        assert_eq!(log_scroll_after(3, 18, 100, 0, 0), (0, 0));
    }
}
