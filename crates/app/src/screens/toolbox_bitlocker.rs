//! 工具箱 · BitLocker 解锁页面：顶部磁盘标签 + 整宽详情、凭证弹窗、4 阶段解密进度。
//!
//! 所有状态来自 `AppState::bl`（由 `state/bitlocker.rs` 驱动真实 core 调用），
//! 本模块只负责绘制、登记命中区与把弹窗矩形回写给平台层。

use super::*;
use crate::state::{
    detail_info, disk_ui_state, modal_subtitle, part_ui_state, BlCredTab, BlDisk, BlDiskUiState,
    BlErrorView, BlModal, BlOpOutcome, BlPart, BlPartUiState,
};
use palingenesis_ui::theme::{brighten, rgb};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------- 小工具

fn bl_line_h(c: &Canvas, size: i32, weight: i32) -> i32 {
    c.measure("汉", size, weight).cy
}

unsafe fn bl_fit(c: &Canvas, s: &str, size: i32, weight: i32, max_w: i32) -> String {
    if max_w <= 0 {
        return String::new();
    }
    if c.measure(s, size, weight).cx <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut cand = out.clone();
        cand.push(ch);
        cand.push('…');
        if c.measure(&cand, size, weight).cx > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

unsafe fn bl_wrap(c: &Canvas, s: &str, size: i32, weight: i32, max_w: i32) -> Vec<String> {
    widgets::wrap_lines(c, s, size, weight, max_w.max(1))
}

unsafe fn bl_spinner(c: &Canvas, cx: i32, cy: i32, r: i32, color: u32) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f32 % 360.0)
        .unwrap_or(0.0);
    c.arc(cx, cy, r, 2.0, ms, 260.0, color, 255);
}

// ---------------------------------------------------------------- 矢量图标（24 网格）

const IC_LOCK: u8 = 0;
const IC_UNLOCK: u8 = 1;
const IC_DRIVE: u8 = 2;
const IC_WARN: u8 = 3;
const IC_SHIELD: u8 = 4;
const IC_KEY: u8 = 5;
const IC_FILE: u8 = 6;
const IC_EYE: u8 = 7;
const IC_EYEOFF: u8 = 8;
const IC_CLOSE: u8 = 9;
const IC_BACK: u8 = 10;
const IC_INFO: u8 = 11;
const IC_REFRESH: u8 = 12;
const IC_CHECK: u8 = 13;

pub(super) unsafe fn bl_lock_icon(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    bl_icon(c, IC_LOCK, x, y, s, color);
}

unsafe fn bl_icon(c: &Canvas, kind: u8, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 24.0;
    // `_f` 图元按设备像素绘制，不会自动叠加滚动原点；这里统一补上，
    // 而 `arc` 会自动叠加原点，所以下面仍传内容坐标 x/y。
    let (ox, oy) = c.origin();
    let gx = |v: f32| x as f32 + ox as f32 + v * k;
    let gy = |v: f32| y as f32 + oy as f32 + v * k;
    let w = (1.8 * k).max(1.0);
    match kind {
        IC_LOCK | IC_UNLOCK => {
            c.round_stroke_f(gx(5.0), gy(10.5), 14.0 * k, 9.5 * k, 2.0 * k, color, w);
            if kind == IC_LOCK {
                c.polyline_f(
                    &[
                        (gx(8.2), gy(10.5)),
                        (gx(8.2), gy(8.0)),
                        (gx(9.1), gy(5.5)),
                        (gx(12.0), gy(4.2)),
                        (gx(14.9), gy(5.5)),
                        (gx(15.8), gy(8.0)),
                        (gx(15.8), gy(10.5)),
                    ],
                    color,
                    w,
                );
            } else {
                c.polyline_f(
                    &[
                        (gx(8.2), gy(10.5)),
                        (gx(8.2), gy(8.0)),
                        (gx(9.1), gy(5.5)),
                        (gx(12.0), gy(4.2)),
                        (gx(14.7), gy(5.2)),
                    ],
                    color,
                    w,
                );
            }
            c.dot_f(gx(12.0), gy(15.2), 2.4 * k, color);
        }
        IC_DRIVE => {
            c.round_stroke_f(gx(4.0), gy(5.0), 16.0 * k, 14.0 * k, 2.2 * k, color, w);
            c.line_f(gx(4.0), gy(12.5), gx(20.0), gy(12.5), color, w);
            c.dot_f(gx(8.0), gy(15.6), 1.8 * k, color);
            c.line_f(gx(15.0), gy(15.6), gx(17.0), gy(15.6), color, w);
        }
        IC_WARN => {
            c.polyline_f(
                &[
                    (gx(12.0), gy(3.6)),
                    (gx(21.2), gy(19.7)),
                    (gx(2.8), gy(19.7)),
                    (gx(12.0), gy(3.6)),
                ],
                color,
                w,
            );
            c.line_f(gx(12.0), gy(9.2), gx(12.0), gy(14.0), color, w);
            c.dot_f(gx(12.0), gy(16.9), 2.2 * k, color);
        }
        IC_SHIELD => {
            c.polyline_f(
                &[
                    (gx(12.0), gy(3.0)),
                    (gx(19.0), gy(5.7)),
                    (gx(19.0), gy(11.0)),
                    (gx(16.8), gy(15.2)),
                    (gx(12.0), gy(18.3)),
                    (gx(7.2), gy(15.2)),
                    (gx(5.0), gy(11.0)),
                    (gx(5.0), gy(5.7)),
                    (gx(12.0), gy(3.0)),
                ],
                color,
                w,
            );
            c.polyline_f(
                &[
                    (gx(8.8), gy(12.1)),
                    (gx(11.0), gy(14.3)),
                    (gx(15.3), gy(9.6)),
                ],
                color,
                w,
            );
        }
        IC_KEY => {
            c.arc(x + (8.0 * k) as i32, y + (12.0 * k) as i32, (3.6 * k).round() as i32, w, 0.0, 359.9, color, 255);
            c.line_f(gx(11.6), gy(12.0), gx(21.0), gy(12.0), color, w);
            c.line_f(gx(17.2), gy(12.0), gx(17.2), gy(15.6), color, w);
            c.line_f(gx(20.2), gy(12.0), gx(20.2), gy(14.6), color, w);
        }
        IC_FILE => {
            c.polyline_f(
                &[
                    (gx(7.0), gy(3.5)),
                    (gx(13.0), gy(3.5)),
                    (gx(17.0), gy(7.5)),
                    (gx(17.0), gy(20.5)),
                    (gx(7.0), gy(20.5)),
                    (gx(7.0), gy(3.5)),
                ],
                color,
                w,
            );
            c.polyline_f(
                &[(gx(13.0), gy(3.5)), (gx(13.0), gy(7.5)), (gx(17.0), gy(7.5))],
                color,
                w,
            );
            c.line_f(gx(9.5), gy(12.0), gx(14.5), gy(12.0), color, w);
            c.line_f(gx(9.5), gy(15.5), gx(14.5), gy(15.5), color, w);
        }
        IC_EYE | IC_EYEOFF => {
            c.polyline_f(
                &[
                    (gx(2.8), gy(12.0)),
                    (gx(6.2), gy(7.8)),
                    (gx(12.0), gy(6.0)),
                    (gx(17.8), gy(7.8)),
                    (gx(21.2), gy(12.0)),
                    (gx(17.8), gy(16.2)),
                    (gx(12.0), gy(18.0)),
                    (gx(6.2), gy(16.2)),
                    (gx(2.8), gy(12.0)),
                ],
                color,
                w,
            );
            c.arc(
                x + (12.0 * k) as i32,
                y + (12.0 * k) as i32,
                (2.6 * k).round() as i32,
                w,
                0.0,
                359.9,
                color,
                255,
            );
            if kind == IC_EYEOFF {
                c.line_f(gx(4.0), gy(4.0), gx(20.0), gy(20.0), color, w);
            }
        }
        IC_CLOSE => {
            c.line_f(gx(6.0), gy(6.0), gx(18.0), gy(18.0), color, w);
            c.line_f(gx(18.0), gy(6.0), gx(6.0), gy(18.0), color, w);
        }
        IC_BACK => {
            c.polyline_f(
                &[(gx(14.5), gy(5.5)), (gx(8.0), gy(12.0)), (gx(14.5), gy(18.5))],
                color,
                w,
            );
        }
        IC_INFO => {
            c.arc(
                x + (12.0 * k) as i32,
                y + (12.0 * k) as i32,
                (8.5 * k).round() as i32,
                w,
                0.0,
                359.9,
                color,
                255,
            );
            c.line_f(gx(12.0), gy(11.0), gx(12.0), gy(16.5), color, w);
            c.dot_f(gx(12.0), gy(7.8), 2.0 * k, color);
        }
        IC_REFRESH => {
            c.arc(
                x + (12.0 * k) as i32,
                y + (12.0 * k) as i32,
                (7.5 * k).round() as i32,
                w,
                300.0,
                290.0,
                color,
                255,
            );
            c.polyline_f(
                &[
                    (gx(15.3), gy(4.5)),
                    (gx(19.5), gy(4.5)),
                    (gx(19.5), gy(8.7)),
                ],
                color,
                w,
            );
        }
        IC_CHECK => {
            c.polyline_f(
                &[(gx(5.0), gy(12.5)), (gx(10.0), gy(17.3)), (gx(19.0), gy(7.2))],
                color,
                w,
            );
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- 标签 / 按钮 / 说明框

/// 状态色三元组：(前景, 浅底, 描边)。
fn bl_tone(t: &Theme, kind: u8) -> (u32, u32, u32) {
    match kind {
        1 => (t.ok, t.ok_soft, t.ok_line),
        2 => (t.warn, t.warn_soft, t.warn_line),
        3 => (t.danger, t.danger_soft, t.danger_line),
        4 => (t.accent, t.accent_soft, t.accent_line),
        _ => (t.ink3, t.bg, t.line_strong),
    }
}

unsafe fn bl_tag(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str, kind: u8) -> (i32, i32) {
    let (fg, bg, bd) = bl_tone(t, kind);
    let size = t.px(11);
    let m = c.measure(label, size, W_STRONG);
    let w = m.cx + t.px(14);
    let h = t.px(20);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(4));
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(x + t.px(7), ty, label, fg, size, W_STRONG);
    (w, h)
}

unsafe fn bl_tag_w(c: &Canvas, t: &Theme, label: &str) -> i32 {
    c.measure(label, t.px(11), W_STRONG).cx + t.px(14)
}

/// 盘内分区用的紧凑标签：比页头标签更轻，避免小卡片里出现「框中框」。
unsafe fn bl_mini_tag_w(c: &Canvas, t: &Theme, label: &str) -> i32 {
    c.measure(label, t.px(10), W_STRONG).cx + t.px(12)
}

unsafe fn bl_mini_tag(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str, kind: u8) -> (i32, i32) {
    let (fg, bg, bd) = bl_tone(t, kind);
    let size = t.px(10);
    let m = c.measure(label, size, W_STRONG);
    let w = m.cx + t.px(12);
    let h = t.px(18);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(4));
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(x + t.px(6), ty, label, fg, size, W_STRONG);
    (w, h)
}

unsafe fn bl_pill(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str, kind: u8) -> (i32, i32) {
    let (fg, bg, bd) = bl_tone(t, kind);
    let size = t.px(11);
    let m = c.measure(label, size, W_STRONG);
    let w = m.cx + t.px(14);
    let h = t.px(20);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(10));
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(x + t.px(7), ty, label, fg, size, W_STRONG);
    (w, h)
}

unsafe fn bl_button(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: Option<i32>,
    h: i32,
    label: &str,
    variant: u8,
    enabled: bool,
    action: Action,
    in_content: bool,
) -> i32 {
    let size = if h >= t.px(32) {
        t.px(13)
    } else {
        t.px(12)
    };
    let pad = t.px(12);
    let tw = c.measure(label, size, W_STRONG).cx;
    let bw = w.unwrap_or(tw + pad * 2);
    let r = rc(x, y, bw, h);
    let id = app.elems.len();
    let hover = enabled && app.hover == Some(id);
    let (bg, bd, fg) = if !enabled {
        (t.line, t.line, t.ink3)
    } else {
        match variant {
            1 => {
                let bg = if hover { brighten(t.accent, 1.10) } else { t.accent };
                (bg, bg, t.accent_ink)
            }
            2 => {
                if hover {
                    (t.accent, t.accent, t.accent_ink)
                } else {
                    (t.accent_soft, t.accent_line, t.accent)
                }
            }
            _ => {
                if hover {
                    (t.bg, t.line_strong, t.ink)
                } else {
                    (t.card, t.line_strong, t.ink)
                }
            }
        }
    };
    c.round_rect(&r, bg, bd, t.px(6));
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(x + (bw - tw) / 2, ty, label, fg, size, W_STRONG);
    app.push(ElemKind::Act(action), r, enabled, in_content);
    bw
}

unsafe fn bl_box(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    kind: u8,
    title: &str,
    body: &str,
) -> i32 {
    let (bg, bd, tc) = match kind {
        1 => (t.ok_soft, t.ok_line, t.ok),
        2 => (t.warn_soft, t.warn_line, t.warn),
        3 => (t.danger_soft, t.danger_line, t.danger),
        4 => (t.accent_soft, t.accent_line, t.accent),
        _ => (t.surface, t.line, t.ink2),
    };
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2).max(1);
    let ts = t.px(12);
    let bs = t.px(12);
    let th = if title.is_empty() {
        0
    } else {
        bl_line_h(c, ts, W_STRONG)
    };
    let lines = if body.is_empty() {
        Vec::new()
    } else {
        bl_wrap(c, body, bs, W_BODY, inner_w)
    };
    let lh = t.px(17);
    let h = pad_y * 2 + th + if title.is_empty() || lines.is_empty() { 0 } else { t.px(2) } + lines.len() as i32 * lh;
    let r = rc(x, y, w, h.max(t.px(24)));
    c.round_rect(&r, bg, bd, t.px(6));
    let mut cy = y + pad_y;
    if !title.is_empty() {
        c.text(x + pad_x, cy, title, tc, ts, W_STRONG);
        cy += th + t.px(2);
    }
    for line in lines {
        c.text(x + pad_x, cy, &line, t.ink2, bs, W_BODY);
        cy += lh;
    }
    h
}

unsafe fn bl_note_with_icon(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    kind: u8,
    icon: u8,
    title: &str,
    body: &str,
) -> i32 {
    let (bg, bd, ic, tc) = match kind {
        1 => (t.ok_soft, t.ok_line, t.ok, t.ok),
        2 => (t.warn_soft, t.warn_line, t.warn, t.warn),
        3 => (t.danger_soft, t.danger_line, t.danger, t.danger),
        4 => (t.accent_soft, t.accent_line, t.accent, t.ink),
        _ => (t.surface, t.line, t.ink3, t.ink),
    };
    let pad_x = t.px(11);
    let pad_y = t.px(8);
    let isz = t.px(15);
    let icon_w = isz + t.px(8);
    let inner_w = (w - pad_x * 2 - icon_w).max(1);
    let ts = t.px(12);
    let bs = t.px(12);
    let body_lines = if body.is_empty() {
        Vec::new()
    } else {
        bl_wrap(c, body, bs, W_BODY, inner_w)
    };
    let title_lines = if title.is_empty() {
        Vec::new()
    } else {
        bl_wrap(c, title, ts, W_STRONG, inner_w)
    };
    let lh_t = t.px(17);
    let lh_b = t.px(17);
    let h = pad_y * 2 + title_lines.len() as i32 * lh_t + body_lines.len() as i32 * lh_b;
    let r = rc(x, y, w, h.max(t.px(32)));
    c.round_rect(&r, bg, bd, t.px(6));
    bl_icon(c, icon, x + pad_x, y + pad_y + 1, isz, ic);
    let mut cy = y + pad_y;
    for line in title_lines {
        c.text(x + pad_x + icon_w, cy, &line, tc, ts, W_STRONG);
        cy += lh_t;
    }
    for line in body_lines {
        c.text(x + pad_x + icon_w, cy, &line, t.ink2, bs, W_BODY);
        cy += lh_b;
    }
    h
}

/// 普通权限下的说明卡：不展示不可信的部分磁盘数据，提供真正的提权入口。
unsafe fn bl_permission_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
) -> i32 {
    let pad_x = t.px(16);
    let pad_y = t.px(16);
    let ico_box = t.px(36);
    let tx = x + pad_x + ico_box + t.px(12);
    let text_w = (x + w - pad_x - tx).max(1);
    let title = "需要管理员权限才能读取磁盘";
    let body = "当前以普通权限运行，无法读取物理磁盘布局和 BitLocker 保护状态，也不能执行解锁。请点击「以管理员身份重启」，在系统提示中允许管理员权限后，重新进入这个页面。";
    let title_size = t.px(14);
    let body_size = t.px(12);
    let title_lh = bl_line_h(c, title_size, W_STRONG);
    let body_lh = t.px(19);
    let body_lines = bl_wrap(c, body, body_size, W_BODY, text_w);
    let text_h = title_lh + t.px(5) + body_lines.len() as i32 * body_lh;
    let btn_label = "以管理员身份重启";
    let btn_h = t.px(32);
    let btn_size = if btn_h >= t.px(32) {
        t.px(13)
    } else {
        t.px(12)
    };
    let btn_w = c.measure(btn_label, btn_size, W_STRONG).cx + t.px(24);
    let top_h = ico_box.max(text_h);
    let gap_btn = t.px(14);
    let h = pad_y * 2 + top_h + gap_btn + btn_h;
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.warn_soft, t.warn_line, t.px(8));

    let ico_rc = rc(x + pad_x, y + pad_y, ico_box, ico_box);
    c.round_rect(&ico_rc, t.card, t.warn_line, t.px(8));
    bl_icon(
        c,
        IC_WARN,
        ico_rc.left + t.px(9),
        ico_rc.top + t.px(9),
        t.px(18),
        t.warn,
    );

    let mut ty = y + pad_y;
    c.text(tx, ty, title, t.warn, title_size, W_STRONG);
    ty += title_lh + t.px(5);
    for line in &body_lines {
        c.text(tx, ty, line, t.ink2, body_size, W_BODY);
        ty += body_lh;
    }

    let bx = x + w - pad_x - btn_w;
    let by = y + h - pad_y - btn_h;
    let _ = bl_button(
        app,
        c,
        t,
        bx,
        by,
        Some(btn_w),
        btn_h,
        btn_label,
        1,
        true,
        Action::StElevate,
        true,
    );
    h
}

// ---------------------------------------------------------------- 页面：列表 / 进度

pub(crate) unsafe fn toolbox_bitlocker(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
) -> i32 {
    if app.bl_progress_active() {
        return bl_progress_page(app, c, t, w);
    }
    bl_list_page(app, c, t, w)
}

unsafe fn bl_list_page(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let elem_start = app.elems.len();
    let env = app.bl.env;
    let pe = env == palingenesis_core::bitlocker::RuntimeEnv::WinPe;
    let loading = app.bl.loading;
    let busy = app.bl_busy();
    let mut y = 0;

    // 返回工具箱
    let back_label = "返回工具箱";
    let back_size = t.px(13);
    let back_id = app.elems.len();
    let back_hover = app.hover == Some(back_id);
    let back_color = if back_hover {
        brighten(t.accent, 1.12)
    } else {
        t.accent
    };
    let back_icon = t.px(14);
    // 图标在 24 网格内自带约 8/24 的左边距；向左补偿，让箭头视觉左缘与标题左缘对齐。
    let back_icon_x = -t.px(4);
    bl_icon(
        c,
        IC_BACK,
        back_icon_x,
        y + (t.px(20) - back_icon) / 2,
        back_icon,
        back_color,
    );
    let back_tw = c.measure(back_label, back_size, W_STRONG).cx;
    let back_ty = c.vcenter_y(y, t.px(20), back_size, W_STRONG, false);
    let back_text_x = t.px(10);
    c.text(back_text_x, back_ty, back_label, back_color, back_size, W_STRONG);
    app.push(
        ElemKind::Act(Action::BlBack),
        rc(0, y, back_text_x + back_tw + t.px(6), t.px(20)),
        !busy,
        true,
    );
    y += t.px(20) + t.px(3);

    // 标题 + 计数 / 环境 chip + 刷新
    let title_size = t.px(24);
    c.text(0, y, "BitLocker 解锁", t.ink, title_size, W_TITLE);
    y += bl_line_h(c, title_size, W_TITLE) + t.px(2);
    let lede = bl_counts_text(app);
    let lede_size = t.px(12);
    c.text(0, y, &lede, t.ink3, lede_size, W_BODY);

    let show_refresh = !app.bl.needs_admin;
    let refresh_label = if loading { "刷新中…" } else { "刷新" };
    let rw = c.measure(refresh_label, t.px(12), W_STRONG).cx + t.px(26);
    let rx = w - rw;
    let row_y = y - t.px(24);
    if show_refresh {
        let _ = bl_button(
            app,
            c,
            t,
            rx,
            row_y,
            Some(rw),
            t.px(30),
            refresh_label,
            0,
            !busy && !loading,
            Action::BlRefresh,
            true,
        );
    }
    let env_label = if pe { "WinPE 环境" } else { "桌面环境" };
    let ew = bl_tag_w(c, t, env_label);
    let ex = if show_refresh {
        rx - t.px(8) - ew
    } else {
        w - ew
    };
    let _ = bl_tag(c, t, ex, row_y + (t.px(30) - t.px(20)) / 2, env_label, if pe { 2 } else { 0 });
    y += bl_line_h(c, lede_size, W_BODY) + t.px(8);

    // 普通权限：不显示拼凑出来的假磁盘数据，直接给出提权入口。
    if app.bl.needs_admin {
        y += bl_permission_card(app, c, t, 0, y, w);
        app.bl.sub_elem_range = Some((elem_start, app.elems.len()));
        return y + t.px(24);
    }

    // 环境不支持（WinPE 缺少组件 / 桌面组件不可用）
    if let Some(issue) = app.bl.env_issue.clone() {
        let title = if pe {
            "这个 WinPE 缺少 BitLocker 组件"
        } else {
            "BitLocker 组件不可用"
        };
        let body = if pe {
            format!(
                "当前镜像里没有 FVE API / manage-bde，读不到磁盘状态，也无法执行解锁。请换用支持 BitLocker 的 Palingenesis PE，也可以回到 Windows 里处理，或者把镜像和驱动改放到 D:。{}",
                if issue.trim().is_empty() { String::new() } else { format!("（{}）", issue.trim()) }
            )
        } else {
            format!(
                "当前系统无法加载 BitLocker 所需的 FVE API，读不到磁盘状态，也无法执行解锁。请确认系统 BitLocker 服务正常后重试。{}",
                if issue.trim().is_empty() { String::new() } else { format!("（{}）", issue.trim()) }
            )
        };
        y += bl_note_with_icon(c, t, 0, y, w, 3, IC_WARN, title, &body);
        y += t.px(8);
    }

    // 环境说明条
    if app.bl.env_issue.is_none() {
        let (nt, nb) = if pe {
            (
                "WinPE 环境：需要验证凭证后才能解锁",
                "WinPE 从内存盘 X: 运行，磁盘上的 BitLocker 分区默认都是锁定的。输入恢复密码、BitLocker 密码或 .bek 外部密钥，验证通过后会关闭保护并完整解密，文件保留，完成后重启或再次进入 WinPE 仍保持未加密，不会自动重新加密。盘符可能变化，但解锁按磁盘本身识别。",
            )
        } else {
            (
                "桌面环境：不需要凭证，可以直接解锁",
                "点击「解锁磁盘」会关闭这块磁盘的 BitLocker 保护并完整解密全部分区，文件不会删除，完成后重启电脑或进入 WinPE，磁盘都保持未加密，不会自动重新加密。",
            )
        };
        let note_icon = if pe { IC_KEY } else { IC_UNLOCK };
        y += bl_note_with_icon(c, t, 0, y, w, 4, note_icon, nt, nb);
        y += t.px(8);
    }

    // 顶部磁盘标签（单行横向滚动）
    let disks = app.bl.disks.clone();
    let unlocked_disks = app.bl.unlocked_disks.clone();
    let unlocked_vols = app.bl.unlocked_vols.clone();
    if disks.is_empty() {
        let msg = if loading {
            "正在读取磁盘与 BitLocker 状态…"
        } else {
            "未发现可用的磁盘。请检查磁盘连接后点击「刷新」。"
        };
        y += bl_box(c, t, 0, y, w, 0, "", msg);
        y += t.px(12);
    } else {
        let gap = t.px(8);
        let min_w = t.px(190);
        let n = disks.len() as i32;
        let fit_w = (w - gap * (n - 1).max(0)) / n.max(1);
        let tab_w = fit_w.max(min_w);
        let total_w = tab_w * n + gap * (n - 1).max(0);
        // 等分后的 1~2px 余数补到末张卡，保证行末与下方卡片右缘严格对齐。
        let last_extra = if total_w <= w { w - total_w } else { 0 };
        let max_scroll = (total_w - w).max(0);
        app.bl.tabs_max = max_scroll;
        app.bl.tab_scroll = app.bl.tab_scroll.clamp(0, max_scroll);
        let scroll = app.bl.tab_scroll;
        let tab_h = t.px(68);
        let tabs_rc = rc(0, y, w, tab_h);
        app.bl.tabs_rect = Some(tabs_rc);
        let clip = c.clip(&tabs_rc);
        for (i, d) in disks.iter().enumerate() {
            let tx = i as i32 * (tab_w + gap) - scroll;
            let card_w = if i as i32 + 1 == n {
                tab_w + last_extra
            } else {
                tab_w
            };
            if tx + card_w <= 0 || tx >= w {
                continue;
            }
            let selected = app.bl.selected == Some(d.index);
            let ui = disk_ui_state(d, unlocked_disks.contains(&d.index));
            let r = rc(tx, y, card_w, tab_h);
            let id = app.elems.len();
            let hover = app.hover == Some(id);
            let bg = if selected { t.accent_soft } else { t.card };
            let bd = if selected {
                t.accent
            } else if hover {
                t.line_strong
            } else {
                t.line
            };
            // 先填充再用内缩描边：居中的 1px 描边会跨在边框内外各半个像素上，
            // 选中态的高对比强调色容易发虚、拐角起锯齿。
            let radius = t.px(8);
            c.round_rect(&r, bg, bg, radius);
            c.round_stroke(&r, bd, radius, 1);
            let pad = t.px(10);
            c.text(
                tx + pad,
                y + t.px(7),
                &d.display_name(),
                t.ink,
                t.px(13),
                W_TITLE,
            );
            let tag = ui.tag();
            let tw = bl_tag_w(c, t, tag);
            let _ = bl_tag(
                c,
                t,
                tx + card_w - pad - tw,
                y + t.px(6),
                tag,
                ui.kind(),
            );
            let letters: Vec<String> = d
                .parts
                .iter()
                .filter(|p| p.letter.is_some())
                .map(|p| p.display_letter())
                .collect();
            let meta = if letters.is_empty() {
                format!("{} · {}", d.bus, crate::format::cap_text(d.size))
            } else {
                format!(
                    "{} · {} · {}",
                    d.bus,
                    crate::format::cap_text(d.size),
                    letters.join("、")
                )
            };
            c.text_ellipsis(
                &rc(
                    tx + pad,
                    y + t.px(27),
                    (card_w - pad * 2).max(1),
                    t.px(16),
                ),
                &meta,
                t.ink3,
                t.px(10),
                W_BODY,
                false,
            );
            // 容量条：按分区大小比例着色
            let bar = rc(tx + pad, y + tab_h - t.px(12), (card_w - pad * 2).max(1), t.px(4));
            c.round_rect(&bar, t.line, t.line, t.px(2));
            bl_cap_strip(c, t, &bar, d, ui, env, &unlocked_vols);
            // 命中区（只登记可视部分）
            let vis_l = tx.max(0);
            let vis_r = (tx + card_w).min(w);
            if vis_r > vis_l {
                app.push(
                    ElemKind::Act(Action::BlSelectDisk(d.index)),
                    rc(vis_l, y, vis_r - vis_l, tab_h),
                    !busy,
                    true,
                );
            }
        }
        c.restore_clip(clip);
        y += tab_h + t.px(9);
    }

    // 整宽详情卡
    let selected = app
        .bl
        .selected
        .and_then(|idx| disks.iter().find(|d| d.index == idx))
        .cloned();
    if let Some(disk) = selected {
        let ui = disk_ui_state(&disk, unlocked_disks.contains(&disk.index));
        let err = app
            .bl
            .direct_error
            .as_ref()
            .filter(|(idx, _)| *idx == disk.index)
            .map(|(_, e)| e.clone());
        let success_note = app
            .bl
            .success_note
            .as_ref()
            .filter(|(idx, _)| *idx == disk.index)
            .map(|(_, s)| s.clone());
        let h = bl_detail_card(
            app,
            c,
            t,
            0,
            y,
            w,
            &disk,
            env,
            ui,
            &unlocked_vols,
            err.as_ref(),
            success_note.as_deref(),
            busy || loading,
        );
        y += h;
    }

    app.bl.sub_elem_range = Some((elem_start, app.elems.len()));
    y + t.px(24)
}

unsafe fn bl_cap_strip(
    c: &Canvas,
    t: &Theme,
    bar: &RECT,
    disk: &BlDisk,
    ui: BlDiskUiState,
    env: palingenesis_core::bitlocker::RuntimeEnv,
    unlocked_vols: &[char],
) {
    let parts: Vec<&BlPart> = disk
        .parts
        .iter()
        .filter(|p| p.letter.is_some() && p.size > 0)
        .collect();
    if parts.is_empty() {
        return;
    }
    let total: u64 = parts.iter().map(|p| p.size).sum::<u64>().max(1);
    let gap = 3;
    let avail = (bar.right - bar.left - gap * (parts.len() as i32 - 1)).max(1);
    let mut x = bar.left;
    for (i, p) in parts.iter().enumerate() {
        let w = ((avail as f64) * (p.size as f64) / (total as f64)).round() as i32;
        let w = if i + 1 == parts.len() {
            (bar.right - x).max(2)
        } else {
            w.max(3)
        };
        let st = part_ui_state(p, ui, env, unlocked_vols);
        let color = match st {
            BlPartUiState::Locked | BlPartUiState::Encrypting => t.warn,
            BlPartUiState::SystemRunning
            | BlPartUiState::EncryptedAccessible
            | BlPartUiState::Decrypting => t.accent,
            BlPartUiState::Unlocked => t.ok,
            BlPartUiState::Unknown => t.danger,
            BlPartUiState::NotEncrypted => t.ok,
            BlPartUiState::NoLetter => t.line_strong,
        };
        let seg = rc(x, bar.top, w, bar.bottom - bar.top);
        c.round_rect(&seg, color, color, t.px(2));
        x += w + gap;
    }
}

unsafe fn bl_counts_text(app: &AppState) -> String {
    if app.bl.needs_admin {
        return "当前以普通权限运行".to_string();
    }
    let disk_count = app.bl.disks.len();
    let vol_count: usize = app.bl.disks.iter().map(|d| d.lettered_parts().len()).sum();
    let base = format!("{disk_count} 块磁盘 · {vol_count} 个卷");
    if app.bl.env_issue.is_some() {
        return format!("{base} · WinPE 缺少 BitLocker 组件");
    }
    let unlocked = app.bl.unlocked_disks.clone();
    let mut locked = 0;
    let mut readfail = 0;
    for d in &app.bl.disks {
        match disk_ui_state(d, unlocked.contains(&d.index)) {
            BlDiskUiState::Locked | BlDiskUiState::PartialLocked | BlDiskUiState::TpmOnly => {
                locked += 1;
            }
            BlDiskUiState::Unknown => readfail += 1,
            _ => {}
        }
    }
    let mut out = base;
    if locked > 0 {
        out.push_str(&format!(" · {locked} 块磁盘已锁定"));
    }
    if readfail > 0 {
        out.push_str(&format!(" · {readfail} 块磁盘读取失败"));
    }
    out
}

fn part_display_name(p: &BlPart) -> String {
    let l = p.label.trim();
    if !l.is_empty() {
        return l.to_string();
    }
    match p.kind {
        palingenesis_core::hw::PartKind::Esp => "EFI 系统分区".to_string(),
        palingenesis_core::hw::PartKind::Msr => "MSR 分区".to_string(),
        palingenesis_core::hw::PartKind::Recovery => "恢复分区".to_string(),
        palingenesis_core::hw::PartKind::System => "系统分区".to_string(),
        palingenesis_core::hw::PartKind::Data => "数据分区".to_string(),
        palingenesis_core::hw::PartKind::Other => "未命名分区".to_string(),
    }
}

unsafe fn bl_note_box_h(c: &Canvas, t: &Theme, w: i32, title: &str, body: &str) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2).max(1);
    let ts = t.px(12);
    let bs = t.px(12);
    let th = if title.is_empty() {
        0
    } else {
        bl_wrap(c, title, ts, W_STRONG, inner_w).len() as i32 * t.px(17)
    };
    let bl = if body.is_empty() {
        0
    } else {
        bl_wrap(c, body, bs, W_BODY, inner_w).len() as i32 * t.px(17)
    };
    (pad_y * 2 + th + if th > 0 && bl > 0 { t.px(2) } else { 0 } + bl).max(t.px(24))
}

unsafe fn bl_note_box(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    kind: u8,
    title: &str,
    body: &str,
) -> i32 {
    let (bg, bd, tc) = match kind {
        1 => (t.ok_soft, t.ok_line, t.ok),
        2 => (t.warn_soft, t.warn_line, t.warn),
        3 => (t.danger_soft, t.danger_line, t.danger),
        4 => (t.accent_soft, t.accent_line, t.accent),
        _ => (t.surface, t.line, t.ink2),
    };
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2).max(1);
    let ts = t.px(12);
    let bs = t.px(12);
    let h = bl_note_box_h(c, t, w, title, body);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(6));
    let mut cy = y + pad_y;
    for line in bl_wrap(c, title, ts, W_STRONG, inner_w) {
        c.text(x + pad_x, cy, &line, tc, ts, W_STRONG);
        cy += t.px(17);
    }
    if !title.is_empty() && !body.is_empty() {
        cy += t.px(2);
    }
    for line in bl_wrap(c, body, bs, W_BODY, inner_w) {
        c.text(x + pad_x, cy, &line, t.ink2, bs, W_BODY);
        cy += t.px(17);
    }
    h
}

/// 信息栏单列宽度：1px 分隔线之外把余数分给左侧列，保证最右列贴齐外框。
fn bl_info_col_w(inner_w: i32, cols: i32, ci: i32) -> i32 {
    let usable = (inner_w - (cols - 1)).max(cols);
    let base = usable / cols;
    let rem = usable - base * cols;
    base + if ci < rem { 1 } else { 0 }
}

unsafe fn bl_info_grid_measure(
    c: &Canvas,
    t: &Theme,
    inner_w: i32,
    rows: &[(&'static str, String)],
) -> (i32, Vec<i32>, i32) {
    if rows.is_empty() {
        return (1, Vec::new(), 0);
    }
    let cols = rows.len().min(3) as i32;
    let pad_x = t.px(10);
    let pad_y = t.px(7);
    let vs = t.px(11);
    let mut heights = Vec::new();
    let mut total = 0;
    for chunk in rows.chunks(cols as usize) {
        let mut max_lines = 1;
        for (ci, (_, v)) in chunk.iter().enumerate() {
            let cell_w = bl_info_col_w(inner_w, cols, ci as i32);
            let lines = bl_wrap(c, v, vs, W_STRONG, (cell_w - pad_x * 2).max(1)).len() as i32;
            max_lines = max_lines.max(lines);
        }
        let h = pad_y * 2 + t.px(14) + t.px(1) + max_lines * t.px(16);
        heights.push(h);
        total += h;
    }
    (cols, heights, total)
}

unsafe fn bl_info_grid(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    inner_w: i32,
    rows: &[(&'static str, String)],
) -> i32 {
    if rows.is_empty() {
        return 0;
    }
    let (cols, heights, total) = bl_info_grid_measure(c, t, inner_w, rows);
    let pad_x = t.px(10);
    let pad_y = t.px(7);
    let vs = t.px(11);
    c.round_rect(
        &rc(x, y, inner_w, total),
        t.surface,
        t.line,
        t.px(6),
    );
    let mut cy = y;
    for (ri, chunk) in rows.chunks(cols as usize).enumerate() {
        let rh = heights[ri];
        let mut cx = x;
        for (ci, (k, v)) in chunk.iter().enumerate() {
            let cell_w = bl_info_col_w(inner_w, cols, ci as i32);
            if ci > 0 {
                c.fill(&rc(cx - 1, cy, 1, rh), t.line);
            }
            c.text(cx + pad_x, cy + pad_y, k, t.ink3, t.px(10), W_BODY);
            let mut ty = cy + pad_y + t.px(14) + t.px(1);
            for line in bl_wrap(c, v, vs, W_STRONG, (cell_w - pad_x * 2).max(1)) {
                c.text(cx + pad_x, ty, &line, t.ink, vs, W_STRONG);
                ty += t.px(16);
            }
            cx += cell_w + 1;
        }
        if ri + 1 < heights.len() {
            c.fill(&rc(x, cy + rh - 1, inner_w, 1), t.line);
        }
        cy += rh;
    }
    total
}

unsafe fn bl_error_box_h(
    c: &Canvas,
    t: &Theme,
    w: i32,
    err: &BlErrorView,
) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2).max(1);
    let title_h = t.px(17);
    let body_lines = bl_wrap(c, &err.body, t.px(12), W_BODY, inner_w).len() as i32;
    let body_h = body_lines * t.px(17);
    pad_y * 2 + title_h + t.px(2) + body_h + t.px(7) + t.px(29)
}

unsafe fn bl_error_box(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    err: &BlErrorView,
    disk: &BlDisk,
    env: palingenesis_core::bitlocker::RuntimeEnv,
    busy: bool,
) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2).max(1);
    let h = bl_error_box_h(c, t, w, err);
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.danger_soft, t.danger_line, t.px(6));
    let mut ty = y + pad_y;
    let title_size = t.px(12);
    let title_w = c.measure(&err.title, title_size, W_STRONG).cx;
    c.text(x + pad_x, ty, &err.title, t.danger, title_size, W_STRONG);
    if let Some(code) = &err.code {
        let cw = c.measure(code, t.px(11), W_STRONG).cx + t.px(12);
        let cx = (x + pad_x + title_w + t.px(7)).min(x + w - pad_x - cw);
        let cr = rc(cx, ty - t.px(1), cw, t.px(19));
        c.round_rect(&cr, t.danger_soft, t.danger_line, t.px(4));
        c.text(cx + t.px(6), c.vcenter_y(cr.top, t.px(19), t.px(11), W_STRONG, false), code, t.danger, t.px(11), W_STRONG);
    }
    ty += t.px(17) + t.px(2);
    for line in bl_wrap(c, &err.body, t.px(12), W_BODY, inner_w) {
        c.text(x + pad_x, ty, &line, t.ink2, t.px(12), W_BODY);
        ty += t.px(17);
    }
    ty += t.px(7);
    let bh = t.px(29);
    let mut bx = x + pad_x;
    let pe = env == palingenesis_core::bitlocker::RuntimeEnv::WinPe;
    if pe {
        let label = format!("继续解锁磁盘 {}", disk.index);
        let bw = bl_button(
            app,
            c,
            t,
            bx,
            ty,
            None,
            bh,
            &label,
            2,
            !busy,
            Action::BlOpenCred(disk.index),
            true,
        );
        bx += bw + t.px(8);
    } else {
        let bw = bl_button(
            app,
            c,
            t,
            bx,
            ty,
            None,
            bh,
            "重试解锁",
            2,
            !busy,
            Action::BlRetryUnlock(disk.index),
            true,
        );
        bx += bw + t.px(8);
        let bw = bl_button(
            app,
            c,
            t,
            bx,
            ty,
            None,
            bh,
            "改用凭证解锁…",
            0,
            !busy,
            Action::BlOpenCred(disk.index),
            true,
        );
        bx += bw + t.px(8);
    }
    let _ = bl_button(
        app,
        c,
        t,
        bx,
        ty,
        None,
        bh,
        "关闭提示",
        0,
        !busy,
        Action::BlDismissError,
        true,
    );
    h
}

unsafe fn bl_detail_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    disk: &BlDisk,
    env: palingenesis_core::bitlocker::RuntimeEnv,
    ui: BlDiskUiState,
    unlocked_vols: &[char],
    err: Option<&BlErrorView>,
    success_note: Option<&str>,
    busy: bool,
) -> i32 {
    let info = detail_info(disk, env, ui, unlocked_vols, success_note);
    let pad_x = t.px(14);
    let pad_y = t.px(12);
    let inner_w = (w - pad_x * 2).max(1);
    let pe = env == palingenesis_core::bitlocker::RuntimeEnv::WinPe;

    // 头部按钮宽度（预留给标题省略）
    let show_actions = err.is_none()
        && ui.needs_action()
        && app.bl.env_issue.is_none()
        && app.bl.op.is_none();
    let primary_label = if matches!(
        ui,
        BlDiskUiState::Decrypting | BlDiskUiState::Encrypting
    ) {
        format!("继续解锁磁盘 {}", disk.index)
    } else {
        format!("解锁磁盘 {}", disk.index)
    };
    let secondary_label = "改用凭证解锁…";
    let action_size = t.px(12);
    let btn_h = t.px(31);
    let btn_pad = t.px(12);
    let (mut actions_w, primary_w, secondary_w) = if show_actions {
        let pw = c.measure(&primary_label, action_size, W_STRONG).cx + btn_pad * 2;
        let sw = c.measure(secondary_label, action_size, W_STRONG).cx + btn_pad * 2;
        if pe {
            (pw, pw, 0)
        } else {
            (pw + t.px(7) + sw, pw, sw)
        }
    } else if err.is_none() && ui == BlDiskUiState::Unknown && app.bl.env_issue.is_none() {
        let rw = c.measure("重新检测", action_size, W_STRONG).cx + btn_pad * 2;
        (rw, rw, 0)
    } else {
        (0, 0, 0)
    };
    let _ = &mut actions_w;

    // 先算整体高度
    let header_h = t.px(40);
    let parts_label_h = t.px(14);
    let parts_gap = t.px(8);
    let part_min_w = t.px(190);
    let max_cols = ((inner_w + parts_gap) / (part_min_w + parts_gap)).max(1);
    let part_count = disk.parts.len() as i32;
    // 少于满行时让卡片铺满可用宽度（只有 1 个分区时保持原栅格，避免单卡过宽）。
    let part_cols = if part_count == 1 {
        max_cols
    } else {
        max_cols.min(part_count.max(1))
    };
    let parts_total_gap = parts_gap * (part_cols - 1).max(0);
    let part_cell_w = ((inner_w - parts_total_gap) / part_cols).max(1);
    let part_last_extra = (inner_w - parts_total_gap - part_cell_w * part_cols).max(0);
    let part_cell_h = t.px(48);
    let part_rows = if disk.parts.is_empty() {
        1
    } else {
        (part_count + part_cols - 1) / part_cols
    };
    let parts_h = part_rows * part_cell_h + (part_rows - 1).max(0) * parts_gap;
    let (_, _, info_h) = bl_info_grid_measure(c, t, inner_w, &info.rows);
    let error_h = err.map(|e| bl_error_box_h(c, t, inner_w, e)).unwrap_or(0);
    let note_h = if err.is_none() {
        bl_note_box_h(c, t, inner_w, &info.note_title, &info.note_body)
    } else {
        0
    };
    let hint_lines = bl_wrap(c, &info.hint, t.px(10), W_BODY, inner_w).len() as i32;
    let hint_h = if info.hint.is_empty() {
        0
    } else {
        t.px(7) + hint_lines * t.px(15)
    };
    let total_h = pad_y * 2
        + header_h
        + t.px(9)
        + parts_label_h
        + t.px(5)
        + parts_h
        + t.px(9)
        + info_h
        + error_h
        + note_h
        + hint_h;

    let card = rc(x, y, w, total_h);
    c.sprite(SpriteId::Card, &card);
    c.round_stroke(&card, t.line, t.px(8), 1);

    let mut cy = y + pad_y;
    // 图标
    let ico_box = t.px(36);
    let (ico_kind, ico_fg, ico_bg, ico_bd) = match ui {
        BlDiskUiState::Unlocked => (IC_UNLOCK, t.ok, t.ok_soft, t.ok_line),
        BlDiskUiState::Locked | BlDiskUiState::PartialLocked | BlDiskUiState::TpmOnly => {
            (IC_LOCK, t.warn, t.warn_soft, t.warn_line)
        }
        BlDiskUiState::NotEncrypted => (IC_DRIVE, t.ok, t.ok_soft, t.ok_line),
        BlDiskUiState::Unknown | BlDiskUiState::ComponentUnavailable => {
            (IC_WARN, t.danger, t.danger_soft, t.danger_line)
        }
        BlDiskUiState::Decrypting | BlDiskUiState::Encrypting => {
            (IC_UNLOCK, t.accent, t.accent_soft, t.accent_line)
        }
    };
    let ico_rc = rc(
        x + pad_x,
        cy + (header_h - ico_box) / 2,
        ico_box,
        ico_box,
    );
    c.round_rect(&ico_rc, ico_bg, ico_bd, t.px(8));
    bl_icon(
        c,
        ico_kind,
        ico_rc.left + t.px(9),
        ico_rc.top + t.px(9),
        t.px(18),
        ico_fg,
    );
    let tx = x + pad_x + ico_box + t.px(10);
    let title_size = t.px(16);
    c.text(tx, cy, &disk.display_name(), t.ink, title_size, W_TITLE);
    let title_w = c.measure(&disk.display_name(), title_size, W_TITLE).cx;
    let _ = bl_pill(
        c,
        t,
        tx + title_w + t.px(7),
        cy + t.px(1),
        info.pill,
        info.pill_kind,
    );
    let sub_max = (w - pad_x * 2 - ico_box - t.px(10) - actions_w - t.px(12)).max(t.px(120));
    let sub = format!("{} · 解锁范围：整块磁盘", disk.sub());
    c.text_ellipsis(
        &rc(tx, cy + t.px(25), sub_max, t.px(16)),
        &sub,
        t.ink3,
        t.px(12),
        W_BODY,
        false,
    );

    // 操作按钮（右对齐）
    if show_actions {
        let bx = x + w - pad_x - actions_w;
        let _ = bl_button(
            app,
            c,
            t,
            bx,
            cy + t.px(4),
            Some(primary_w),
            btn_h,
            &primary_label,
            1,
            !busy,
            if pe {
                Action::BlOpenCred(disk.index)
            } else {
                Action::BlDirectUnlock(disk.index)
            },
            true,
        );
        if !pe {
            let _ = bl_button(
                app,
                c,
                t,
                bx + primary_w + t.px(7),
                cy + t.px(4),
                Some(secondary_w),
                btn_h,
                secondary_label,
                0,
                !busy,
                Action::BlOpenCred(disk.index),
                true,
            );
        }
    } else if err.is_none() && ui == BlDiskUiState::Unknown && app.bl.env_issue.is_none() {
        let bx = x + w - pad_x - actions_w;
        let _ = bl_button(
            app,
            c,
            t,
            bx,
            cy + t.px(4),
            Some(primary_w),
            btn_h,
            "重新检测",
            0,
            !busy,
            Action::BlRetryDetect(disk.index),
            true,
        );
    }
    cy += header_h + t.px(9);

    // 盘内分区
    c.text(
        x + pad_x,
        cy,
        "盘内分区",
        t.ink3,
        t.px(10),
        W_STRONG,
    );
    cy += parts_label_h + t.px(5);
    if disk.parts.is_empty() {
        c.text(
            x + pad_x,
            cy,
            "没有可识别的分区",
            t.ink3,
            t.px(12),
            W_BODY,
        );
    } else {
        for (i, p) in disk.parts.iter().enumerate() {
            let row = i as i32 / part_cols;
            let col = i as i32 % part_cols;
            let px = x + pad_x + col * (part_cell_w + parts_gap);
            let py = cy + row * (part_cell_h + parts_gap);
            let cell_w = part_cell_w
                + if col + 1 == part_cols {
                    part_last_extra
                } else {
                    0
                };
            let r = rc(px, py, cell_w, part_cell_h);
            c.round_rect(&r, t.surface, t.line, t.px(6));
            let cell_pad = t.px(10);
            let letter = p
                .letter()
                .map(|ch| ch.to_string())
                .unwrap_or_else(|| "—".to_string());
            let name = part_display_name(p);
            let pst = part_ui_state(p, ui, env, unlocked_vols);
            let (lf, lbg, lbd) = bl_tone(t, pst.kind());
            // 盘符做成与状态同色的小圆角块，名称成为卡片的第一视觉层级。
            let letter_box = t.px(26);
            let tile = rc(
                px + cell_pad,
                py + (part_cell_h - letter_box) / 2,
                letter_box,
                letter_box,
            );
            c.round_rect(&tile, lbg, lbd, t.px(6));
            let ls = t.px(12);
            let lw = c.measure(&letter, ls, W_TITLE).cx;
            let lx = tile.left + ((tile.right - tile.left - lw) / 2).max(0);
            let ly = c.vcenter_y(tile.top, letter_box, ls, W_TITLE, false);
            c.text(lx, ly, &letter, lf, ls, W_TITLE);

            let name_x = tile.right + t.px(8);
            let tag = pst.tag();
            let tw = bl_mini_tag_w(c, t, tag);
            let name_w = (px + cell_w - cell_pad - tw - t.px(8) - name_x).max(1);
            let name_size = t.px(13);
            let sub_size = t.px(10);
            let name_lh = bl_line_h(c, name_size, W_STRONG);
            let sub_lh = bl_line_h(c, sub_size, W_BODY);
            let block_h = name_lh + t.px(1) + sub_lh;
            let block_y = py + ((part_cell_h - block_h) / 2).max(0);
            c.text_ellipsis(
                &rc(name_x, block_y, name_w, name_lh),
                &name,
                t.ink,
                name_size,
                W_STRONG,
                false,
            );
            let sub = format!(
                "{} · {}",
                if p.size > 0 {
                    crate::format::cap_text(p.size)
                } else {
                    "容量未知".to_string()
                },
                p.fs
            );
            c.text_ellipsis(
                &rc(
                    name_x,
                    block_y + name_lh + t.px(1),
                    name_w,
                    sub_lh,
                ),
                &sub,
                t.ink3,
                sub_size,
                W_BODY,
                false,
            );
            let tag_h = t.px(18);
            let _ = bl_mini_tag(
                c,
                t,
                px + cell_w - cell_pad - tw,
                py + (part_cell_h - tag_h) / 2,
                tag,
                pst.kind(),
            );
        }
    }
    cy += parts_h + t.px(9);

    // 信息栏
    if info_h > 0 {
        cy += bl_info_grid(c, t, x + pad_x, cy, inner_w, &info.rows) + t.px(9);
    }

    // 错误框 / 说明框
    if let Some(e) = err {
        cy += bl_error_box(app, c, t, x + pad_x, cy, inner_w, e, disk, env, busy);
    } else {
        cy += bl_note_box(
            c,
            t,
            x + pad_x,
            cy,
            inner_w,
            info.note_kind,
            &info.note_title,
            &info.note_body,
        );
    }

    // 底部提示
    if !info.hint.is_empty() {
        cy += t.px(7);
        for line in bl_wrap(c, &info.hint, t.px(10), W_BODY, inner_w) {
            c.text(x + pad_x, cy, &line, t.ink3, t.px(10), W_BODY);
            cy += t.px(15);
        }
    }
    let _ = cy;
    total_h
}

// ---------------------------------------------------------------- 解密进度页（4 阶段，不可取消）

unsafe fn bl_progress_page(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let Some(handle) = app.bl.op.as_ref() else {
        return 0;
    };
    let live = handle.live_snapshot();
    let disk_index = handle.disk;
    let env = handle.env;
    let targets = handle.targets.clone();
    let skipped = handle.skipped.clone();
    let protectors = handle.protectors.clone();
    let disk = app
        .bl
        .disks
        .iter()
        .find(|d| d.index == disk_index)
        .cloned();
    let unlocked_vols = app.bl.unlocked_vols.clone();
    let pe = env == palingenesis_core::bitlocker::RuntimeEnv::WinPe;
    let pct = live.pct.min(100) as i32;
    let phase = live.phase.min(3) as i32;
    let outcome_done = matches!(live.outcome, BlOpOutcome::Done { .. });
    let phase_state = |n: i32| -> u8 {
        // 0 pending / 1 active / 2 done
        if live.phase_done[(n - 1) as usize] || phase + 1 > n {
            2
        } else if phase + 1 == n && !outcome_done {
            1
        } else if outcome_done {
            2
        } else {
            0
        }
    };
    let act_l = {
        let list: Vec<String> = targets.iter().map(|x| x.label()).collect();
        if list.is_empty() {
            "加密分区".to_string()
        } else {
            list.join("、")
        }
    };
    let mut keep_parts: Vec<String> = Vec::new();
    for s in &skipped {
        let label = s.label();
        if s.letter
            .is_some_and(|ch| unlocked_vols.contains(&ch))
        {
            keep_parts.push(format!("{label} 保持已解锁不变"));
        } else {
            keep_parts.push(format!("{label} 保持未加密不变"));
        }
    }
    let keep_desc = keep_parts.join("，");
    let lede = if skipped.is_empty() {
        format!(
            "正在关闭 BitLocker 保护并完整解密整块磁盘（{}）。文件会保留，完成后重启电脑或进入 PE 仍保持未加密，不会自动重新加密。",
            act_l
        )
    } else {
        let keep_lede = skipped
            .iter()
            .map(|s| {
                let label = s.label();
                if s.letter
                    .is_some_and(|ch| unlocked_vols.contains(&ch))
                {
                    format!("{label} 已解锁")
                } else {
                    format!("{label} 未加密")
                }
            })
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "正在关闭 BitLocker 保护并完整解密仍受保护的 {}（{}这次不会改动）。完成后重启或进入 PE 仍保持未加密。",
            act_l, keep_lede
        )
    };
    let target_line = if skipped.is_empty() {
        format!(
            "{} 解密后保持未加密，重启或进入 PE 也不会重新加密",
            act_l
        )
    } else {
        format!(
            "仍受保护的 {} 解密后保持未加密，{}",
            act_l, keep_desc
        )
    };
    let total_gb: f64 = targets.iter().map(|x| x.size).sum::<u64>() as f64 / (1024.0 * 1024.0 * 1024.0);
    let total_lines = targets.len() as i32;

    let mut y = 0;
    let title_size = t.px(24);
    c.text(0, y, &format!("正在解锁磁盘 {}", disk_index), t.ink, title_size, W_TITLE);
    y += bl_line_h(c, title_size, W_TITLE) + t.px(2);
    for line in bl_wrap(c, &lede, t.px(13), W_BODY, w) {
        c.text(0, y, &line, t.ink2, t.px(13), W_BODY);
        y += t.px(19);
    }
    y += t.px(10);

    // 进度卡
    let pad_x = t.px(24);
    let pad_y = t.px(20);
    let inner_w = (w - pad_x * 2).max(1);
    let phase_rows = 4;
    let phases_h = t.px(8) + phase_rows * t.px(36);
    let card_h = pad_y * 2 + t.px(24) + t.px(12) + t.px(50) + t.px(11) + t.px(6) + t.px(6) + t.px(16) + t.px(10) + phases_h;
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    c.round_stroke(&card, t.line, t.px(8), 1);
    let cx = pad_x;
    let mut cy = y + pad_y;

    // 顶部 pill + 状态徽章
    let pill_label = format!("正在解锁整块磁盘 · 磁盘 {}", disk_index);
    let pill_h = t.px(24);
    let pill_w = c.measure(&pill_label, t.px(12), W_STRONG).cx + t.px(18) + t.px(19);
    let pill_rc = rc(cx, cy, pill_w, pill_h);
    c.round_rect(&pill_rc, t.accent_soft, t.accent_line, t.px(6));
    bl_icon(c, IC_UNLOCK, cx + t.px(9), cy + t.px(5), t.px(13), t.accent);
    c.text(
        cx + t.px(27),
        c.vcenter_y(cy, pill_h, t.px(12), W_STRONG, false),
        &pill_label,
        t.accent,
        t.px(12),
        W_STRONG,
    );
    let (badge_text, badge_done) = if outcome_done {
        ("已完成".to_string(), true)
    } else {
        (
            match phase {
                2 => "校验中…".to_string(),
                3 => "更新状态中…".to_string(),
                _ => "解密中…".to_string(),
            },
            false,
        )
    };
    let bw = c.measure(&badge_text, t.px(12), W_STRONG).cx + t.px(16);
    let badge_rc = rc(w - pad_x - bw, cy, bw, t.px(22));
    let (bbg, bfg) = if badge_done {
        (t.ok_soft, t.ok)
    } else {
        (t.warn_soft, t.warn)
    };
    c.round_rect(&badge_rc, bbg, bbg, t.px(4));
    c.text_center(&badge_rc, &badge_text, bfg, t.px(12), W_STRONG);
    cy += t.px(24) + t.px(12);

    // 大百分比 + 右侧目标
    let pct_text = format!("{}", pct);
    let pct_size = t.px(46);
    c.text(cx, cy, &pct_text, t.ink, pct_size, W_TITLE);
    let pw = c.measure(&pct_text, pct_size, W_TITLE).cx;
    c.text(
        cx + pw + t.px(3),
        cy + t.px(20),
        "%",
        t.ink2,
        t.px(22),
        W_STRONG,
    );
    let right_w = (inner_w - pw - t.px(40)).max(t.px(180));
    let rx = cx + inner_w;
    let sub_target = disk
        .as_ref()
        .map(|d| d.sub())
        .unwrap_or_else(|| format!("磁盘 {disk_index}"));
    c.text_right(
        rx,
        cy + t.px(2),
        "正在关闭 BitLocker 保护并完整解密",
        t.ink,
        t.px(15),
        W_STRONG,
        false,
    );
    let env_label = if pe { "WinPE" } else { "桌面环境" };
    c.text_ellipsis(
        &rc(rx - right_w, cy + t.px(25), right_w, t.px(17)),
        &format!("{} · 磁盘 {} · {}", env_label, disk_index, sub_target),
        t.ink3,
        t.px(12),
        W_BODY,
        false,
    );
    cy += t.px(50) + t.px(11);

    // 进度条
    let bar = rc(cx, cy, inner_w, t.px(6));
    widgets::progress(c, t, &bar, pct as f32, t.accent);
    cy += t.px(6) + t.px(6);

    // 进度元信息
    let meta_left = if total_gb > 0.05 {
        let done = total_gb * pct as f64 / 100.0;
        format!("已处理约 {:.1} GB / {:.1} GB", done, total_gb)
    } else {
        format!("已处理 {}%", pct)
    };
    let meta_size = t.px(12);
    c.text(cx, cy, &meta_left, t.ink3, meta_size, W_BODY);
    let left_w = c.measure(&meta_left, meta_size, W_BODY).cx;
    let meta_right_w = (inner_w - left_w - t.px(12)).max(t.px(80));
    c.text_ellipsis(
        &rc(cx + inner_w - meta_right_w, cy, meta_right_w, t.px(16)),
        &target_line,
        t.ink3,
        meta_size,
        W_BODY,
        false,
    );
    cy += t.px(16) + t.px(10);

    // 4 阶段
    c.fill(&rc(cx, cy, inner_w, 1), t.line);
    cy += t.px(8);
    let phases: [(&str, String); 4] = [
        (
            "关闭 BitLocker 保护",
            format!("关闭磁盘 {} 的 BitLocker 保护：{}", disk_index, protectors),
        ),
        (
            "完整解密整块磁盘",
            if keep_parts.is_empty() {
                format!(
                    "逐分区解密 {}，文件保留，解密后这些分区不再受 BitLocker 保护",
                    act_l
                )
            } else {
                format!(
                    "逐分区解密 {}，{}，文件保留，解密后这些分区不再受 BitLocker 保护",
                    act_l, keep_desc
                )
            },
        ),
        (
            "检查是否已全部解密",
            "确认所有分区都已完成解密，没有残留的加密保护".to_string(),
        ),
        (
            "更新磁盘状态为已解锁",
            "刷新磁盘状态，以后重启或进入 PE 仍保持未加密，不会自动重新加密".to_string(),
        ),
    ];
    for (i, (ptitle, psub)) in phases.iter().enumerate() {
        let n = i as i32 + 1;
        let st = phase_state(n);
        let row_y = cy;
        let row_h = t.px(36);
        let d = t.px(20);
        let dot = rc(cx, row_y + (row_h - d) / 2, d, d);
        let (dbg, dbd, dfg) = match st {
            2 => (t.ok_soft, t.ok_line, t.ok),
            1 => (t.accent_soft, t.accent_line, t.accent),
            _ => (t.card, t.line_strong, t.ink3),
        };
        c.round_rect(&dot, dbg, dbd, d / 2);
        if st == 2 {
            bl_icon(
                c,
                IC_CHECK,
                dot.left + t.px(5),
                dot.top + t.px(5),
                t.px(10),
                dfg,
            );
        } else if st == 1 {
            bl_spinner(c, dot.left + d / 2, dot.top + d / 2, t.px(5), dfg);
        } else {
            c.text_center(&dot, &n.to_string(), dfg, t.px(11), W_STRONG);
        }
        let title_col = if st == 1 { t.ink } else if st == 2 { t.ink } else { t.ink3 };
        let title_weight = if st == 1 { W_STRONG } else { W_MEDIUM };
        let title_size = t.px(13);
        let tx = cx + d + t.px(9);
        let ty = c.vcenter_y(row_y, row_h, title_size, title_weight, false);
        let title_w = c.measure(ptitle, title_size, title_weight).cx;
        c.text(tx, ty, ptitle, title_col, title_size, title_weight);
        let sub_x = tx + title_w + t.px(8);
        let right_text = match st {
            2 => "已完成",
            1 => match n {
                3 => "校验中…",
                4 => "进行中…",
                _ => "进行中",
            },
            _ => "等待中",
        };
        let right_w = c.measure(right_text, t.px(12), W_STRONG).cx;
        let right_col = match st {
            2 => t.ok,
            1 => t.accent,
            _ => t.ink3,
        };
        c.text_right(
            cx + inner_w,
            c.vcenter_y(row_y, row_h, t.px(12), W_STRONG, false),
            right_text,
            right_col,
            t.px(12),
            if st == 1 { W_STRONG } else { W_BODY },
            false,
        );
        let sub_max = (cx + inner_w - right_w - t.px(10) - sub_x).max(1);
        c.text_ellipsis(
            &rc(sub_x, row_y + (row_h - t.px(16)) / 2, sub_max, t.px(16)),
            psub,
            t.ink3,
            t.px(12),
            W_BODY,
            false,
        );
        cy += row_h;
    }
    y += card_h + t.px(12);

    // 中断风险提示
    y += bl_note_box(
        c,
        t,
        0,
        y,
        w,
        2,
        "正在解锁，请勿关闭软件、断电或强制关机",
        "BitLocker 解密需要时间，中途断电或强制关闭可能导致部分分区仍未解密，完成前不会标记为已解锁，重启后可以重新尝试。",
    );
    let _ = total_lines;
    y + t.px(24)
}

// ---------------------------------------------------------------- 凭证弹窗（桌面回退 / WinPE 共用）

unsafe fn bl_help_box(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    body: &str,
) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let isz = t.px(14);
    let tx = x + pad_x + isz + t.px(7);
    let tw = (w - pad_x * 2 - isz - t.px(7)).max(1);
    let title_lines = bl_wrap(c, title, t.px(12), W_STRONG, tw);
    let body_lines = bl_wrap(c, body, t.px(12), W_BODY, tw);
    let lh = t.px(17);
    let h = pad_y * 2 + (title_lines.len() + body_lines.len()) as i32 * lh;
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.surface, t.line, t.px(6));
    bl_icon(c, IC_INFO, x + pad_x, y + pad_y + 1, isz, t.ink3);
    let mut cy = y + pad_y;
    for line in title_lines {
        c.text(tx, cy, &line, t.ink, t.px(12), W_STRONG);
        cy += lh;
    }
    for line in body_lines {
        c.text(tx, cy, &line, t.ink2, t.px(12), W_BODY);
        cy += lh;
    }
    h
}

unsafe fn bl_modal_error_box(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    err: &BlErrorView,
) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let isz = t.px(15);
    let tx = x + pad_x + isz + t.px(8);
    let tw = (w - pad_x * 2 - isz - t.px(8)).max(1);
    let ts = t.px(12);
    let body_lines = bl_wrap(c, &err.body, t.px(12), W_BODY, tw);
    let lh = t.px(17);
    let h = pad_y * 2 + lh + t.px(2) + body_lines.len() as i32 * lh;
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.danger_soft, t.danger_line, t.px(6));
    bl_icon(c, IC_WARN, x + pad_x, y + pad_y + 1, isz, t.danger);
    let mut cy = y + pad_y;
    c.text(tx, cy, &err.title, t.danger, ts, W_STRONG);
    if let Some(code) = &err.code {
        let title_w = c.measure(&err.title, ts, W_STRONG).cx;
        let cw = c.measure(code, t.px(11), W_STRONG).cx + t.px(12);
        let cx = (tx + title_w + t.px(6)).min(x + w - pad_x - cw);
        let cr = rc(cx, cy - t.px(1), cw, t.px(19));
        c.round_rect(&cr, t.danger_soft, t.danger_line, t.px(4));
        c.text(
            cx + t.px(6),
            c.vcenter_y(cr.top, t.px(19), t.px(11), W_STRONG, false),
            code,
            t.danger,
            t.px(11),
            W_STRONG,
        );
    }
    cy += lh + t.px(2);
    for line in body_lines {
        c.text(tx, cy, &line, t.ink2, t.px(12), W_BODY);
        cy += lh;
    }
    h
}

unsafe fn bl_modal_body(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    m: &BlModal,
    disk: &BlDisk,
    env: palingenesis_core::bitlocker::RuntimeEnv,
    x: i32,
    y: i32,
    content_w: i32,
) -> i32 {
    let busy = m.busy;
    let tpm_only = m.tpm_only;
    let start_y = y;
    let mut cy = y;
    let pe = env == palingenesis_core::bitlocker::RuntimeEnv::WinPe;

    // 头部：徽章 + 标题 + 副标题 + 关闭按钮
    let badge = t.px(28);
    let badge_rc = rc(x, cy, badge, badge);
    c.round_rect(&badge_rc, t.accent_soft, t.accent_line, badge / 2);
    bl_icon(
        c,
        IC_LOCK,
        badge_rc.left + t.px(7),
        badge_rc.top + t.px(7),
        t.px(14),
        t.accent,
    );
    let close_size = t.px(26);
    let close_rc = rc(x + content_w - close_size, cy - t.px(2), close_size, close_size);
    let close_id = app.elems.len();
    let close_hover = !busy && app.hover == Some(close_id);
    if close_hover {
        c.round_rect(&close_rc, t.surface, t.surface, t.px(5));
    }
    bl_icon(
        c,
        IC_CLOSE,
        close_rc.left + t.px(6),
        close_rc.top + t.px(6),
        t.px(14),
        if close_hover { t.ink } else { t.ink3 },
    );
    app.push(
        ElemKind::Act(Action::BlCloseModal),
        close_rc,
        !busy,
        false,
    );
    let text_x = x + badge + t.px(11);
    let sub_w = (content_w - badge - t.px(11) - close_size - t.px(4)).max(1);
    let title_size = t.px(15);
    c.text(
        text_x,
        cy + t.px(1),
        "解锁 BitLocker 磁盘",
        t.ink,
        title_size,
        W_TITLE,
    );
    let title_h = bl_line_h(c, title_size, W_TITLE);
    let sub_text = modal_subtitle(disk, env, tpm_only, &app.bl.unlocked_vols);
    let sub_lines = bl_wrap(c, &sub_text, t.px(13), W_BODY, sub_w);
    let sub_lh = t.px(19);
    let mut sy = cy + t.px(1) + title_h + t.px(2);
    for line in &sub_lines {
        c.text(text_x, sy, line, t.ink2, t.px(13), W_BODY);
        sy += sub_lh;
    }
    let header_h = (t.px(1) + title_h + t.px(2) + sub_lines.len() as i32 * sub_lh).max(badge);
    cy += header_h + t.px(12);

    if tpm_only {
        // 仅 TPM：单块紧凑提示，不显示无用凭证输入框。
        let pad_x = t.px(14);
        let pad_y = t.px(12);
        let isz = t.px(18);
        let tx = x + pad_x + isz + t.px(10);
        let tw = (content_w - pad_x * 2 - isz - t.px(10)).max(1);
        let body_text = m
            .error
            .as_ref()
            .map(|e| e.body.clone())
            .unwrap_or_else(|| "这块磁盘只启用了 TPM 保护，当前环境无法用凭证解锁。".to_string());
        let body_lines = bl_wrap(c, &body_text, t.px(13), W_BODY, tw);
        let lh = t.px(19);
        let box_h = pad_y * 2 + t.px(18) + t.px(4) + body_lines.len() as i32 * lh;
        let tpm_box = rc(x, cy, content_w, box_h);
        c.round_rect(&tpm_box, t.danger_soft, t.danger_line, t.px(6));
        bl_icon(c, IC_WARN, x + pad_x, cy + pad_y + 1, isz, t.danger);
        c.text(tx, cy + pad_y, "无法使用凭证解锁", t.danger, t.px(13), W_TITLE);
        let title_w = c.measure("无法使用凭证解锁", t.px(13), W_TITLE).cx;
        let code = "0x80310035";
        let cw = c.measure(code, t.px(11), W_STRONG).cx + t.px(12);
        let cr = rc(tx + title_w + t.px(6), cy + pad_y, cw, t.px(19));
        c.round_rect(&cr, t.danger_soft, t.danger_line, t.px(4));
        c.text(
            cr.left + t.px(6),
            c.vcenter_y(cr.top, t.px(19), t.px(11), W_STRONG, false),
            code,
            t.danger,
            t.px(11),
            W_STRONG,
        );
        let mut by = cy + pad_y + t.px(18) + t.px(4);
        for line in body_lines {
            c.text(tx, by, &line, t.ink2, t.px(13), W_BODY);
            by += lh;
        }
        cy += box_h + t.px(14);
        c.fill(&rc(x, cy, content_w, 1), t.line);
        cy += t.px(11);
        let btn_h = t.px(33);
        let close_label = "关闭";
        let bw = c.measure(close_label, t.px(13), W_STRONG).cx + t.px(34);
        let foot_note = "只启用了 TPM 保护，不会改动保护器或分区状态";
        let note_w = (content_w - bw - t.px(12)).max(1);
        c.text_ellipsis(
            &rc(x, cy, note_w, btn_h),
            foot_note,
            t.ink3,
            t.px(12),
            W_BODY,
            false,
        );
        let _ = bl_button(
            app,
            c,
            t,
            x + content_w - bw,
            cy,
            Some(bw),
            btn_h,
            close_label,
            1,
            !busy,
            Action::BlCloseModal,
            false,
        );
        cy += btn_h;
        return cy - start_y;
    }

    // 标签页
    let tab_h = t.px(36);
    c.fill(&rc(x, cy + tab_h - 1, content_w, 1), t.line);
    let mut tx = x;
    let tabs = [
        (0u8, BlCredTab::Recovery, "恢复密码"),
        (1, BlCredTab::Password, "BitLocker 密码"),
        (2, BlCredTab::Bek, ".bek 外部密钥"),
    ];
    for (idx, tab, label) in tabs {
        let size = t.px(13);
        let tw = c.measure(label, size, W_STRONG).cx + t.px(24);
        let r = rc(tx, cy, tw, tab_h);
        let active = m.tab == tab;
        let id = app.elems.len();
        let hover = !busy && app.hover == Some(id);
        if hover && !active {
            c.round_rect(&r, t.surface, t.surface, t.px(6));
        }
        let color = if active {
            t.accent
        } else if busy {
            t.ink3
        } else {
            t.ink3
        };
        let ty = c.vcenter_y(cy, tab_h, size, W_STRONG, false);
        c.text(tx + t.px(12), ty, label, color, size, W_STRONG);
        if active {
            c.round_rect(
                &rc(tx + t.px(8), cy + tab_h - t.px(3), tw - t.px(16), t.px(2)),
                t.accent,
                t.accent,
                t.px(1),
            );
        }
        app.push(
            ElemKind::Act(Action::BlCredTab(idx)),
            r,
            !busy,
            false,
        );
        tx += tw + t.px(2);
    }
    cy += tab_h + t.px(12);

    let err = m.error.as_ref();
    let field_err = err.is_some();
    let label_size = t.px(12);
    let field_h = t.px(38);

    match m.tab {
        BlCredTab::Recovery => {
            let digits = m.recovery_digits();
            let count = format!("{} / 48", digits.chars().count());
            let cnt_col = if digits.chars().count() == 48 { t.ok } else { t.ink3 };
            c.text(
                x,
                cy,
                "48 位 BitLocker 恢复密码",
                t.ink3,
                label_size,
                W_BODY,
            );
            let cnt_w = c.measure(&count, label_size, W_STRONG).cx;
            c.text(
                x + content_w - cnt_w,
                cy,
                &count,
                cnt_col,
                label_size,
                W_STRONG,
            );
            cy += bl_line_h(c, label_size, W_BODY) + t.px(5);
            let field = rc(x, cy, content_w, field_h);
            let (bg, bd) = if field_err {
                (t.card, t.danger)
            } else {
                (t.surface, t.line_strong)
            };
            c.round_rect(&field, bg, bd, t.px(4));
            bl_icon(c, IC_KEY, x + t.px(11), cy + t.px(11), t.px(15), t.ink3);
            let text_x = x + t.px(11) + t.px(15) + t.px(8);
            let text_w = (content_w - (text_x - x) - t.px(11)).max(1);
            let shown = if m.recovery.is_empty() {
                "例如 482913-650724-…".to_string()
            } else {
                m.recovery.clone()
            };
            let color = if m.recovery.is_empty() {
                t.ink3
            } else if busy {
                t.ink2
            } else {
                t.ink
            };
            let ty = c.vcenter_y(cy, field_h, t.px(14), W_BODY, true);
            c.mono_text(text_x, ty, &bl_fit(c, &shown, t.px(14), W_BODY, text_w), color, t.px(14), W_BODY);
            cy += field_h + t.px(5);
            // meta row
            let meta_l = "自动按 6 位分组，只接受数字";
            c.text(x, cy, meta_l, t.ink3, label_size, W_BODY);
            let secure = "仅用于校验，不保存";
            let sw = c.measure(secure, label_size, W_BODY).cx;
            let lock_sz = t.px(11);
            bl_icon(c, IC_LOCK, x + content_w - sw - t.px(4) - lock_sz, cy + t.px(1), lock_sz, t.ink3);
            c.text(x + content_w - sw, cy, secure, t.ink3, label_size, W_BODY);
            cy += bl_line_h(c, label_size, W_BODY) + t.px(10);
            cy += bl_help_box(
                c,
                t,
                x,
                cy,
                content_w,
                "不是 Windows 登录密码或 PIN。",
                "恢复密码是 48 位纯数字，通常保存在 Microsoft 账户、组织目录或打印的恢复密钥页上。",
            );
        }
        BlCredTab::Password => {
            let len = m.password_len();
            let count = if len >= 8 {
                "已满足".to_string()
            } else {
                format!("至少 8 个字符（{}）", len)
            };
            let cnt_col = if len >= 8 { t.ok } else { t.ink3 };
            c.text(x, cy, "BitLocker 密码", t.ink3, label_size, W_BODY);
            let cnt_w = c.measure(&count, label_size, W_STRONG).cx;
            c.text(
                x + content_w - cnt_w,
                cy,
                &count,
                cnt_col,
                label_size,
                W_STRONG,
            );
            cy += bl_line_h(c, label_size, W_BODY) + t.px(5);
            let field = rc(x, cy, content_w, field_h);
            let (bg, bd) = if field_err {
                (t.card, t.danger)
            } else {
                (t.surface, t.line_strong)
            };
            c.round_rect(&field, bg, bd, t.px(4));
            bl_icon(c, IC_LOCK, x + t.px(11), cy + t.px(11), t.px(15), t.ink3);
            let text_x = x + t.px(11) + t.px(15) + t.px(8);
            let eye_w = t.px(30);
            let text_w = (content_w - (text_x - x) - eye_w - t.px(8)).max(1);
            let shown = if m.password.is_empty() {
                "输入加密时设置的 BitLocker 密码".to_string()
            } else if m.show_password {
                m.password.clone()
            } else {
                "•".repeat(len)
            };
            let color = if m.password.is_empty() {
                t.ink3
            } else if busy {
                t.ink2
            } else {
                t.ink
            };
            let ty = c.vcenter_y(cy, field_h, t.px(14), W_BODY, false);
            c.text(
                text_x,
                ty,
                &bl_fit(c, &shown, t.px(14), W_BODY, text_w),
                color,
                t.px(14),
                W_BODY,
            );
            let eye_rc = rc(x + content_w - eye_w - t.px(4), cy + t.px(4), eye_w, t.px(30));
            let eye_id = app.elems.len();
            let eye_hover = !busy && app.hover == Some(eye_id);
            if eye_hover {
                c.round_rect(&eye_rc, t.line, t.line, t.px(5));
            }
            bl_icon(
                c,
                if m.show_password { IC_EYEOFF } else { IC_EYE },
                eye_rc.left + t.px(8),
                eye_rc.top + t.px(8),
                t.px(15),
                if eye_hover { t.ink } else { t.ink3 },
            );
            app.push(
                ElemKind::Act(Action::BlTogglePwdShow),
                eye_rc,
                !busy,
                false,
            );
            cy += field_h + t.px(5);
            c.text(x, cy, "区分大小写，至少 8 个字符", t.ink3, label_size, W_BODY);
            let secure = "仅用于校验，不保存";
            let sw = c.measure(secure, label_size, W_BODY).cx;
            let lock_sz = t.px(11);
            bl_icon(c, IC_LOCK, x + content_w - sw - t.px(4) - lock_sz, cy + t.px(1), lock_sz, t.ink3);
            c.text(x + content_w - sw, cy, secure, t.ink3, label_size, W_BODY);
            cy += bl_line_h(c, label_size, W_BODY) + t.px(10);
            cy += bl_help_box(
                c,
                t,
                x,
                cy,
                content_w,
                "不是 Windows 登录密码或 PIN。",
                "请输入加密该磁盘时设置的 BitLocker 密码，忘记时请改用恢复密码或 .bek 外部密钥。",
            );
        }
        BlCredTab::Bek => {
            c.text(x, cy, "外部密钥文件（.bek）", t.ink3, label_size, W_BODY);
            cy += bl_line_h(c, label_size, W_BODY) + t.px(5);
            let btn_label = "选择 .bek 文件…";
            let btn_w = c.measure(btn_label, t.px(12), W_STRONG).cx + t.px(26);
            let field_w = (content_w - btn_w - t.px(8)).max(1);
            let field = rc(x, cy, field_w, field_h);
            let (bg, bd) = if field_err {
                (t.card, t.danger)
            } else if m.bek_path.is_empty() {
                (t.surface, t.line_strong)
            } else {
                (t.card, t.line_strong)
            };
            c.round_rect(&field, bg, bd, t.px(4));
            bl_icon(c, IC_FILE, x + t.px(11), cy + t.px(11), t.px(15), t.ink3);
            let text_x = x + t.px(11) + t.px(15) + t.px(8);
            let text_w = (field_w - (text_x - x) - t.px(10)).max(1);
            let (shown, color) = if m.bek_path.is_empty() {
                ("未选择 .bek 文件".to_string(), t.ink3)
            } else {
                (m.bek_path.clone(), if busy { t.ink2 } else { t.ink })
            };
            let ty = c.vcenter_y(cy, field_h, t.px(13), W_BODY, false);
            c.text(
                text_x,
                ty,
                &bl_fit(c, &shown, t.px(13), W_BODY, text_w),
                color,
                t.px(13),
                W_BODY,
            );
            let _ = bl_button(
                app,
                c,
                t,
                x + content_w - btn_w,
                cy,
                Some(btn_w),
                field_h,
                btn_label,
                0,
                !busy,
                Action::BlPickBek,
                false,
            );
            cy += field_h + t.px(5);
            c.text(
                x,
                cy,
                "只读取外部密钥文件，不复制、不保存",
                t.ink3,
                label_size,
                W_BODY,
            );
            let secure = "仅用于校验，不保存";
            let sw = c.measure(secure, label_size, W_BODY).cx;
            let lock_sz = t.px(11);
            bl_icon(c, IC_LOCK, x + content_w - sw - t.px(4) - lock_sz, cy + t.px(1), lock_sz, t.ink3);
            c.text(x + content_w - sw, cy, secure, t.ink3, label_size, W_BODY);
            cy += bl_line_h(c, label_size, W_BODY) + t.px(10);
            cy += bl_help_box(
                c,
                t,
                x,
                cy,
                content_w,
                "只支持外部密钥保护器。",
                "该磁盘需要启用外部密钥保护器，未启用时会返回 0x80310033，仅启用 TPM 时会返回 0x80310035。",
            );
        }
    }

    // 行内错误提示
    if let Some(e) = err {
        cy += t.px(10);
        cy += bl_modal_error_box(c, t, x, cy, content_w, e);
    }

    // 分隔线 + 底部按钮
    cy += t.px(14);
    c.fill(&rc(x, cy, content_w, 1), t.line);
    cy += t.px(1) + t.px(11);
    let btn_h = t.px(33);
    let btn_size = t.px(13);
    let cancel_label = "取消";
    let primary_label = if busy {
        format!("正在解锁磁盘 {}…", m.disk)
    } else {
        format!("解锁磁盘 {}:", m.disk)
    };
    let cancel_w = c.measure(cancel_label, btn_size, W_STRONG).cx + t.px(34);
    let primary_w = c.measure(&primary_label, btn_size, W_STRONG).cx + t.px(34);
    let primary_x = x + content_w - primary_w;
    let cancel_x = primary_x - t.px(8) - cancel_w;
    let foot_note = if busy {
        format!("正在校验凭证以解锁磁盘 {}，请勿关闭软件或断电", m.disk)
    } else {
        "解锁为永久操作，凭证不会写入日志或任务文件".to_string()
    };
    let note_w = (cancel_x - x - t.px(10)).max(1);
    c.text_ellipsis(
        &rc(x, cy, note_w, btn_h),
        &foot_note,
        t.ink3,
        t.px(12),
        W_BODY,
        false,
    );
    let _ = bl_button(
        app,
        c,
        t,
        cancel_x,
        cy,
        Some(cancel_w),
        btn_h,
        cancel_label,
        0,
        !busy,
        Action::BlCloseModal,
        false,
    );
    let _ = bl_button(
        app,
        c,
        t,
        primary_x,
        cy,
        Some(primary_w),
        btn_h,
        &primary_label,
        1,
        !busy,
        Action::BlSubmitCred,
        false,
    );
    if busy {
        let lw = c.measure(&primary_label, btn_size, W_STRONG).cx;
        let sx = primary_x + (primary_w - lw) / 2 - t.px(12);
        bl_spinner(c, sx, cy + btn_h / 2, t.px(6), t.accent_ink);
    }
    let _ = pe;
    cy += btn_h;
    cy - start_y
}

pub(crate) unsafe fn bl_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    if !app.bl_modal_active() {
        return;
    }
    let Some(m) = app.bl.modal.clone() else {
        return;
    };
    let Some(disk) = app
        .bl
        .disks
        .iter()
        .find(|d| d.index == m.disk)
        .cloned()
    else {
        return;
    };
    let env = app.bl.env;
    let old_org = c.set_origin(0, 0);
    let area_r = *area;
    let area_w = area_r.right - area_r.left;
    let area_h = area_r.bottom - area_r.top;
    let pad_x = t.px(22);
    let pad_y = t.px(20);
    let mut panel_w = t.px(if m.tpm_only { 500 } else { 548 });
    panel_w = panel_w.min(area_w - t.px(32)).max(t.px(320));
    let max_h = (area_h - t.px(32)).max(t.px(200));
    let content_w = (panel_w - pad_x * 2).max(1);

    // 先离屏量高度（不保留探针阶段的命中元素）。
    let probe_clip = c.clip(&rc(0, 0, 1, 1));
    let probe_elems = app.elems.len();
    let need_h = bl_modal_body(app, c, t, &m, &disk, env, 0, 0, content_w);
    app.elems.truncate(probe_elems);
    c.restore_clip(probe_clip);
    let panel_h = (need_h + pad_y * 2).min(max_h).max(t.px(140));
    let px = area_r.left + (area_w - panel_w) / 2;
    let py = area_r.top + (area_h - panel_h) / 2;
    let panel = rc(px, py, panel_w, panel_h);

    let busy = m.busy;
    if busy {
        app.push(ElemKind::Blank, area_r, true, false);
    } else {
        app.push(
            ElemKind::Act(Action::BlCloseModal),
            area_r,
            true,
            false,
        );
    }
    app.push(ElemKind::Blank, panel, true, false);
    app.bl.modal_elem_start = Some(app.elems.len());
    c.fill_alpha(
        &area_r,
        if t.is_dark { rgb(3, 5, 9) } else { rgb(16, 24, 40) },
        if t.is_dark { 168 } else { 82 },
    );
    c.round_rect_alpha(
        &rc(px, py + t.px(6), panel_w, panel_h),
        rgb(0, 0, 0),
        t.px(12),
        38,
    );
    c.sprite(SpriteId::Card, &panel);
    c.round_stroke(&panel, t.line_strong, t.px(8), 1);
    app.bl.modal_rect = Some(panel);
    app.bl.modal_scroll_rect = Some(rc(panel.left, panel.top, panel_w, panel_h));

    let _ = bl_modal_body(
        app,
        c,
        t,
        &m,
        &disk,
        env,
        px + pad_x,
        py + pad_y,
        content_w,
    );
    c.set_origin(old_org.x, old_org.y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{build_disks, BlModal, BlOpHandle, BlOpLive, BlTargetInfo};
    use palingenesis_core::bitlocker::{
        DiskState, ProtectorKind, ProtectorSet, RuntimeEnv, VolumeId, VolumeInfo,
    };
    use palingenesis_core::hw::{BusKind, DiskInfo, Media, PartInfo, PartStyle};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Graphics::Gdi::HDC;

    fn fixture_app() -> AppState {
        let d = DiskInfo {
            index: 1,
            model: Some("TestDisk".into()),
            size: 2_000_000_000_000,
            style: PartStyle::Gpt,
            bus: BusKind::Nvme,
            media: Media::Ssd,
            parts: vec![
                PartInfo {
                    offset: 0,
                    size: 1_000_000_000_000,
                    kind: palingenesis_core::hw::PartKind::Data,
                    number: 1,
                    letter: Some('E'),
                    label: Some("Archive".into()),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
                PartInfo {
                    offset: 1_000_000_000_000,
                    size: 500_000_000_000,
                    kind: palingenesis_core::hw::PartKind::Data,
                    number: 2,
                    letter: Some('G'),
                    label: Some("Work".into()),
                    fs: Some("NTFS".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let prot = ProtectorSet::new([
            ProtectorKind::RecoveryPassword,
            ProtectorKind::BitLockerPassword,
            ProtectorKind::ExternalKey,
        ]);
        let vols = vec![
            VolumeInfo::not_encrypted(VolumeId::from_letter('E'), RuntimeEnv::Desktop),
            VolumeInfo::locked(VolumeId::from_letter('G'), RuntimeEnv::Desktop, prot),
        ];
        let mut s = AppState::new(Ctx::Desktop);
        s.page = PAGE_TOOLBOX;
        s.bl.open = true;
        s.bl.env = RuntimeEnv::Desktop;
        s.bl.disks = build_disks(vec![d], vols, RuntimeEnv::Desktop, None);
        s.bl.selected = Some(1);
        s.viewport = rc(208, 54, 768, 573);
        s
    }

    unsafe fn render(app: &mut AppState, t: &Theme) {
        let c = Canvas::begin(HDC(std::ptr::null_mut()), 1000, 680, 96);
        c.set_dark_theme(t.is_dark);
        app.elems.clear();
        app.bl.tabs_rect = None;
        app.bl.tabs_max = 0;
        app.bl.sub_elem_range = None;
        app.bl.modal_elem_start = None;
        app.bl.modal_rect = None;
        let _ = toolbox_bitlocker(app, &c, t, 768);
        let full = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 680,
        };
        bl_modal(app, &c, t, &full);
    }

    #[test]
    fn list_modal_and_progress_render_without_panics() {
        unsafe {
            for t in [palingenesis_ui::theme::DARK, palingenesis_ui::theme::LIGHT] {
                let mut s = fixture_app();
                render(&mut s, &t);
                assert!(!s.elems.is_empty());
                assert!(s.bl.sub_elem_range.is_some());

                // 凭证弹窗（恢复密码 + 错误提示）
                s.bl.modal = Some(BlModal::new(1, false));
                {
                    let m = s.bl.modal.as_mut().unwrap();
                    m.recovery = "482913-650724".into();
                    m.error = Some(BlErrorView::new("恢复密码不完整", "需要 48 位数字，尚未调用系统解锁。").with_code("0x80310035"));
                }
                render(&mut s, &t);
                assert!(s.bl.modal_elem_start.is_some());

                // 仅 TPM 紧凑弹窗
                s.bl.modal = Some(BlModal::new(1, true));
                s.bl.modal.as_mut().unwrap().error =
                    Some(crate::state::tpm_only_error(RuntimeEnv::WinPe));
                render(&mut s, &t);
                assert!(s.bl.modal_elem_start.is_some());

                // 进度页
                s.bl.modal = None;
                let live = Arc::new(Mutex::new(BlOpLive {
                    phase: 1,
                    pct: 38,
                    phase_done: [true, false, false, false],
                    outcome: BlOpOutcome::Running,
                    modal_stage: false,
                }));
                s.bl.op = Some(BlOpHandle {
                    disk: 1,
                    env: RuntimeEnv::Desktop,
                    live,
                    targets: vec![BlTargetInfo {
                        id: VolumeId::from_letter('G'),
                        letter: Some('G'),
                        name: "Work".into(),
                        size: 500_000_000_000,
                        is_system: false,
                    }],
                    skipped: vec![BlTargetInfo {
                        id: VolumeId::from_letter('E'),
                        letter: Some('E'),
                        name: "Archive".into(),
                        size: 1_000_000_000_000,
                        is_system: false,
                    }],
                    protectors: "恢复密码 · BitLocker 密码 · .bek 外部密钥".into(),
                    modal_stage: false,
                    progress_open: true,
                });
                render(&mut s, &t);
                assert_eq!(
                    s.bl.disks[0].state,
                    DiskState::PartialLocked
                );
            }
        }
    }
}
