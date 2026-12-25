//! 工具箱 · 磁盘分区：入口页、分区页与两级确认模态。
//!
//! 所有状态变化都经 `AppState::pt_*` / `Action::Pt*`；本模块只负责绘制、
//! 命中区登记与把屏幕矩形回写给平台层。

use super::*;
use crate::sem;
use crate::state::data_actions;
use palingenesis_core::partition::{FsKind, InitStyle};
use palingenesis_ui::theme::{brighten, rgb};

// ---------------------------------------------------------------- 派生色 / 小工具

fn pt_pick(t: &Theme, light: u32, dark: u32) -> u32 {
    if t.is_dark { dark } else { light }
}

fn pt_storage_bg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xEA, 0xF2, 0xF7), rgb(0x18, 0x2A, 0x36))
}
fn pt_storage_fg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x3B, 0x67, 0x87), rgb(0x7C, 0xB0, 0xD0))
}
fn pt_warm_icon_bg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xFF, 0xF8, 0xEB), rgb(0x33, 0x28, 0x12))
}
fn pt_warm_icon_line(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xF1, 0xDF, 0xC0), rgb(0x55, 0x42, 0x20))
}
fn pt_warm_icon_fg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xA1, 0x6C, 0x17), rgb(0xE0, 0xA9, 0x3A))
}
fn pt_warm_tint(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xFB, 0xEF, 0xDC), rgb(0x3A, 0x2C, 0x16))
}
fn pt_system_border(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xE8, 0xDF, 0xCF), rgb(0x5A, 0x46, 0x24))
}
fn pt_table_bg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xFA, 0xFC, 0xFC), rgb(0x10, 0x13, 0x1D))
}
fn pt_table_sep(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xED, 0xF2, 0xF2), rgb(0x26, 0x2D, 0x3D))
}
fn pt_table_head(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x5D, 0x71, 0x82), rgb(0x8D, 0x96, 0xAB))
}
fn pt_table_cell(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x43, 0x5B, 0x70), rgb(0xB6, 0xBF, 0xCE))
}
fn pt_fs_bg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xEF, 0xF3, 0xF5), rgb(0x20, 0x26, 0x36))
}
fn pt_fs_line(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xE2, 0xE9, 0xEC), rgb(0x2E, 0x36, 0x4A))
}
fn pt_fs_txt(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x46, 0x5E, 0x73), rgb(0xB6, 0xC3, 0xD4))
}
fn pt_cap_ink(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x1F, 0x35, 0x49), rgb(0xD7, 0xE1, 0xF0))
}
fn pt_sep2(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xDC, 0xE5, 0xE8), rgb(0x33, 0x3D, 0x4C))
}
fn pt_track(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xED, 0xF1, 0xF3), rgb(0x24, 0x2B, 0x38))
}
fn pt_unalloc(t: &Theme) -> u32 {
    pt_pick(t, rgb(0xD5, 0xD7, 0xDA), rgb(0x4A, 0x51, 0x5C))
}
fn pt_log_bg(t: &Theme) -> u32 {
    pt_pick(t, rgb(0x13, 0x26, 0x3A), rgb(0x0B, 0x14, 0x20))
}
const PT_LOG_INK: u32 = rgb(0xDC, 0xE8, 0xF2);

fn pt_line_h(c: &Canvas, size: i32, weight: i32) -> i32 {
    c.measure("汉", size, weight).cy
}

unsafe fn pt_fit(
    c: &Canvas,
    s: &str,
    size: i32,
    weight: i32,
    mono: bool,
    max_w: i32,
) -> String {
    if max_w <= 0 {
        return String::new();
    }
    let m = |x: &str| {
        if mono {
            c.measure_mono(x, size, weight).cx
        } else {
            c.measure(x, size, weight).cx
        }
    };
    if m(s) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut cand = out.clone();
        cand.push(ch);
        cand.push('…');
        if m(&cand) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

unsafe fn pt_wrap_with(
    c: &Canvas,
    s: &str,
    size: i32,
    weight: i32,
    max_w: i32,
    mono: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let max_w = max_w.max(1);
    let measure = |x: &str| {
        if mono {
            c.measure_mono(x, size, weight).cx
        } else {
            c.measure(x, size, weight).cx
        }
    };
    for para in s.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for ch in para.chars() {
            let mut cand = cur.clone();
            cand.push(ch);
            if !cur.is_empty() && measure(&cand) > max_w {
                out.push(cur);
                cur = String::new();
                cur.push(ch);
            } else {
                cur = cand;
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

unsafe fn pt_wrap(
    c: &Canvas,
    s: &str,
    size: i32,
    weight: i32,
    max_w: i32,
) -> Vec<String> {
    pt_wrap_with(c, s, size, weight, max_w, false)
}

/// 最多返回 `max_lines` 行；超出时在最后一行末尾加省略号。
unsafe fn pt_wrap_max(
    c: &Canvas,
    s: &str,
    size: i32,
    weight: i32,
    max_w: i32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines = pt_wrap_with(c, s, size, weight, max_w, false);
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let extra = format!("{last}…");
            *last = pt_fit(c, &extra, size, weight, false, max_w);
        }
    }
    lines
}

/// 32px 说明条（`.dnote`）：1px 边框、圆角 8、底色，单行省略。
unsafe fn pt_dnote(c: &Canvas, t: &Theme, x: i32, y: i32, w: i32, text: &str) {
    let h = t.px(32);
    let r = rc(x, y, w, h);
    c.round_rect(&r, pt_table_bg(t), t.line, t.px(8));
    c.text_ellipsis(
        &rc(x + t.px(12), y, (w - t.px(24)).max(1), h),
        text,
        t.ink2,
        t.px(12),
        W_BODY,
        false,
    );
}

unsafe fn pt_chip_size(c: &Canvas, t: &Theme, label: &str) -> (i32, i32) {
    let m = c.measure(label, t.px(11), W_STRONG);
    (m.cx + t.px(12), m.cy + t.px(2))
}

/// 小徽章：11/600，kind 0 中性 / 1 ok / 2 warn / 3 danger / 4 accent。
unsafe fn pt_chip(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    kind: u8,
) -> (i32, i32) {
    let (fg, bg, bd) = match kind {
        1 => (t.ok, t.ok_soft, t.ok_line),
        2 => (t.warn, t.warn_soft, t.warn_line),
        3 => (t.danger, t.danger_soft, t.danger_line),
        4 => (t.accent, t.accent_soft, t.accent_line),
        _ => (t.ink2, t.bg, t.line),
    };
    let (w, h) = pt_chip_size(c, t, label);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(4));
    let ty = c.vcenter_y(y, h, t.px(11), W_STRONG, false);
    c.text(x + t.px(6), ty, label, fg, t.px(11), W_STRONG);
    (w, h)
}

/// 角色徽章：高 25，12/600，可带 6px 圆点。
unsafe fn pt_role_badge(
    c: &Canvas,
    t: &Theme,
    right: i32,
    y: i32,
    label: &str,
    warn: bool,
    dot: bool,
) {
    let size = t.px(12);
    let tw = c.measure(label, size, W_STRONG).cx;
    let pad_l = t.px(9);
    let pad_r = if dot { t.px(8) } else { t.px(9) };
    let dot_w = if dot { t.px(6) + t.px(4) } else { 0 };
    let h = t.px(25);
    let w = pad_l + dot_w + tw + pad_r;
    let x = right - w;
    let (fg, bg, bd) = if warn {
        (t.warn, t.warn_soft, t.warn_line)
    } else {
        (t.ink2, t.bg, t.line)
    };
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(6));
    let mut tx = x + pad_l;
    if dot {
        let d = t.px(6);
        let dr = rc(tx, y + (h - d) / 2, d, d);
        c.round_rect(&dr, t.warn, t.warn, d / 2);
        tx += d + t.px(4);
    }
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(tx, ty, label, fg, size, W_STRONG);
}

/// 24 单位网格的磁盘图标（对应原型 drive SVG）。
unsafe fn pt_drive_icon(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    let u = s as f32 / 24.0;
    let px = |v: f32| (v * u).round() as i32;
    let w = (u * 1.8).max(1.2);
    let body = rc(x + px(3.0), y + px(5.0), px(18.0), px(14.0));
    c.round_stroke(&body, color, px(2.5).max(1), (w.round() as i32).max(1));
    let cr = px(4.0).max(2);
    let circ = rc(x + px(16.0) - cr / 2, y + px(12.0) - cr / 2, cr, cr);
    c.round_stroke(&circ, color, (cr / 2).max(1), (w.round() as i32).max(1));
    c.line(
        x + px(7.0),
        y + px(9.5),
        x + px(12.0),
        y + px(9.5),
        color,
        (w.round() as i32).max(1),
    );
    c.line(
        x + px(7.0),
        y + px(14.5),
        x + px(11.0),
        y + px(14.5),
        color,
        (w.round() as i32).max(1),
    );
}

unsafe fn pt_lock_icon(c: &Canvas, x: i32, y: i32, locked: bool, color: u32, bg: u32) {
    // 13×13 小锁，内容坐标：先画锁梁，再用底色盖住锁体外的下半段。
    let shackle = if locked {
        rc(x + 3, y + 1, 7, 8)
    } else {
        rc(x + 6, y + 1, 6, 8)
    };
    c.round_stroke(&shackle, color, 3, 1);
    let body = rc(x + 1, y + 6, 11, 7);
    c.round_rect(&body, bg, color, 2);
}

// ---------------------------------------------------------------- 入口页

unsafe fn toolbox_home(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let title_y = 0;
    let title_size = t.px(24);
    let title = "工具箱";
    c.text(0, title_y, title, t.ink, title_size, W_TITLE);
    let mut y = title_y + pt_line_h(c, title_size, W_TITLE) + t.px(4);

    let lede_size = t.px(13);
    let lede = "常用的小工具会陆续收进这里，随取随用。";
    c.text(0, y, lede, t.ink2, lede_size, W_BODY);
    y += pt_line_h(c, lede_size, W_BODY) + t.px(14);

    // 磁盘分区卡（整卡可点）。
    let card_h = t.px(66);
    let card = rc(0, y, w, card_h);
    let card_id = app.elems.len();
    let hover = app.hover == Some(card_id);
    c.sprite(SpriteId::Card, &card);
    if hover {
        c.round_rect_alpha(&card, t.accent_soft, t.px(8), 155);
        c.round_stroke(&card, t.accent_line, t.px(8), 1);
    }
    let tile = t.px(40);
    let tx = card.left + t.px(14);
    let ty = card.top + (card_h - tile) / 2;
    let tile_rc = rc(tx, ty, tile, tile);
    c.round_rect(&tile_rc, t.accent_soft, t.accent_line, t.px(10));
    let isz = t.px(24);
    pt_drive_icon(
        c,
        tx + (tile - isz) / 2,
        ty + (tile - isz) / 2,
        isz,
        t.accent,
    );

    let text_x = tx + tile + t.px(12);
    let title_size2 = t.px(15);
    c.text(
        text_x,
        card.top + t.px(11),
        "磁盘分区",
        t.ink,
        title_size2,
        W_STRONG,
    );
    let name_w = c.measure("磁盘分区", title_size2, W_STRONG).cx;
    pt_chip(
        c,
        t,
        text_x + name_w + t.px(8),
        card.top + t.px(12),
        "基础",
        4,
    );
    c.text_ellipsis(
        &rc(
            text_x,
            card.top + t.px(35),
            card.right - t.px(34) - text_x,
            t.px(18),
        ),
        "初始化磁盘，新建、格式化、扩展、压缩、删除卷与更改驱动器号和路径",
        t.ink3,
        t.px(13),
        W_BODY,
        false,
    );
    // 右侧 chevron
    let chev_size = t.px(18);
    let chev_y = c.vcenter_y(card.top, card_h, chev_size, W_BODY, false);
    c.text_right(
        card.right - t.px(14),
        chev_y,
        "›",
        t.ink3,
        chev_size,
        W_BODY,
        false,
    );
    app.push(ElemKind::Act(Action::PtEnter), card, true, true);
    y += card_h + t.px(10);

    // BitLocker 解锁卡（整块磁盘关闭保护并完整解密）。
    let bl_card = rc(0, y, w, card_h);
    let bl_id = app.elems.len();
    let bl_hover = app.hover == Some(bl_id);
    c.sprite(SpriteId::Card, &bl_card);
    if bl_hover {
        c.round_rect_alpha(&bl_card, t.accent_soft, t.px(8), 155);
        c.round_stroke(&bl_card, t.accent_line, t.px(8), 1);
    }
    let bl_tile_rc = rc(
        bl_card.left + t.px(14),
        bl_card.top + (card_h - tile) / 2,
        tile,
        tile,
    );
    c.round_rect(&bl_tile_rc, t.accent_soft, t.accent_line, t.px(10));
    {
        // 锁图标（24 网格）
        let bx = bl_tile_rc.left + (tile - isz) / 2;
        let by = bl_tile_rc.top + (tile - isz) / 2;
        let k = isz as f32 / 24.0;
        let gx = |v: f32| bx as f32 + v * k;
        let gy = |v: f32| by as f32 + v * k;
        let lw = (1.8 * k).max(1.0);
        c.round_stroke_f(gx(5.0), gy(10.5), 14.0 * k, 9.5 * k, 2.0 * k, t.accent, lw);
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
            t.accent,
            lw,
        );
        c.dot_f(gx(12.0), gy(15.2), 2.4 * k, t.accent);
    }
    c.text(
        text_x,
        bl_card.top + t.px(11),
        "BitLocker 解锁",
        t.ink,
        title_size2,
        W_STRONG,
    );
    let bl_name_w = c.measure("BitLocker 解锁", title_size2, W_STRONG).cx;
    pt_chip(
        c,
        t,
        text_x + bl_name_w + t.px(8),
        bl_card.top + t.px(12),
        "安全",
        4,
    );
    c.text_ellipsis(
        &rc(
            text_x,
            bl_card.top + t.px(35),
            bl_card.right - t.px(34) - text_x,
            t.px(18),
        ),
        "解锁整块磁盘：关闭 BitLocker 保护并完整解密，永久保持未加密，桌面无需凭证，WinPE 需输入凭证",
        t.ink3,
        t.px(13),
        W_BODY,
        false,
    );
    let bl_chev_y = c.vcenter_y(bl_card.top, card_h, chev_size, W_BODY, false);
    c.text_right(
        bl_card.right - t.px(14),
        bl_chev_y,
        "›",
        t.ink3,
        chev_size,
        W_BODY,
        false,
    );
    app.push(ElemKind::Act(Action::BlEnter), bl_card, true, true);
    y += card_h + t.px(10);

    // 更多工具（soon 占位，不注册动作）。
    let soon_h = t.px(66);
    let soon = rc(0, y, w, soon_h);
    c.round_rect(&soon, t.surface, t.line, t.px(8));
    let s_tile = t.px(40);
    let sx = soon.left + t.px(14);
    let sy = soon.top + (soon_h - s_tile) / 2;
    let s_rc = rc(sx, sy, s_tile, s_tile);
    c.round_rect(&s_rc, t.bg, t.line, t.px(10));
    let cx = sx + s_tile / 2;
    let cy = sy + s_tile / 2;
    let plus = t.px(7);
    c.line(cx - plus, cy, cx + plus, cy, t.ink3, 1);
    c.line(cx, cy - plus, cx, cy + plus, t.ink3, 1);
    let stx = sx + s_tile + t.px(12);
    c.text(stx, soon.top + t.px(10), "更多工具", t.ink3, t.px(15), W_STRONG);
    c.text(
        stx,
        soon.top + t.px(33),
        "后续版本陆续加入，敬请期待",
        t.ink3,
        t.px(13),
        W_BODY,
    );
    y += soon_h + t.px(14);

    // 页脚说明
    let foot_size = t.px(12);
    let foot_h = pt_line_h(c, foot_size, W_BODY).max(t.px(16));
    let pe = matches!(app.ctx, Ctx::PeFresh | Ctx::PeTask);
    let env_label = if pe { "WinPE 环境" } else { "桌面环境" };
    let (fw, _) = pt_chip(
        c,
        t,
        0,
        y + (foot_h - pt_chip_size(c, t, env_label).1) / 2,
        env_label,
        0,
    );
    let foot_text = if pe {
        "WinPE 从 X: 内存盘运行，解锁需输入凭证，关闭保护并完整解密后永久生效，盘符可能变化，按磁盘编号识别。"
    } else {
        "桌面直接解锁整块磁盘：关闭 BitLocker 保护并完整解密，永久保持未加密，不修改安装任务。"
    };
    c.text_ellipsis(
        &rc(fw + t.px(8), y, w - fw - t.px(8), foot_h),
        foot_text,
        t.ink3,
        foot_size,
        W_BODY,
        false,
    );
    y += foot_h;
    y + t.px(16)
}

// ---------------------------------------------------------------- 锁提示 / 小按钮

unsafe fn pt_lockbox_h(c: &Canvas, t: &Theme, w: i32, text: &str) -> i32 {
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let inner_w = (w - pad_x * 2 - t.px(1)).max(1);
    let title_h = pt_line_h(c, t.px(12), W_STRONG);
    let lines = pt_wrap(c, text, t.px(12), W_BODY, inner_w).len() as i32;
    let line_h = t.px(18);
    pad_y * 2 + title_h + t.px(1) + lines * line_h
}

unsafe fn pt_lockbox(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    kind: PtLockKind,
    title: &str,
    text: &str,
) -> i32 {
    let (bg, bd, bold, body) = match kind {
        PtLockKind::Warn => (t.warn_soft, t.warn_line, t.warn, t.ink2),
        PtLockKind::Info => (t.accent_soft, t.accent_line, t.accent, t.ink2),
        PtLockKind::Neutral => (t.bg, t.line, t.ink2, t.ink2),
    };
    let h = pt_lockbox_h(c, t, w, text);
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(6));
    let pad_x = t.px(10);
    let pad_y = t.px(8);
    let mut ty = y + pad_y;
    let title_size = t.px(12);
    c.text(x + pad_x, ty, title, bold, title_size, W_STRONG);
    ty += pt_line_h(c, title_size, W_STRONG) + t.px(1);
    let inner_w = (w - pad_x * 2 - t.px(1)).max(1);
    for line in pt_wrap(c, text, t.px(12), W_BODY, inner_w) {
        c.text(x + pad_x, ty, &line, body, t.px(12), W_BODY);
        ty += t.px(18);
    }
    h
}

/// 自绘按钮（内容区 / 屏幕坐标皆可）。
/// kind: 0 ghost / 1 primary / 2 danger / 3 danger-ghost。
unsafe fn pt_button(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: Option<i32>,
    h: i32,
    label: &str,
    kind: u8,
    enabled: bool,
    action: Action,
    in_content: bool,
) {
    let size = t.px(13);
    let pad = t.px(17);
    let tw = c.measure(label, size, W_STRONG).cx;
    let bw = w.unwrap_or(tw + pad * 2);
    let r = rc(x, y, bw, h);
    let id = app.elems.len();
    let hover = enabled && app.hover == Some(id);
    let (bg, bd, fg) = if !enabled {
        // 与原型 .btn.disabled / [disabled] 一致：灰底无描边对比，而不是描边幽灵按钮。
        (t.line, t.line, t.ink3)
    } else {
        match kind {
            1 => {
                let bg = if hover { brighten(t.accent, 1.10) } else { t.accent };
                (bg, bg, t.accent_ink)
            }
            2 => {
                let bg = if hover { brighten(t.danger, 1.10) } else { t.danger };
                (bg, bg, t.danger_ink)
            }
            3 => {
                if hover {
                    (t.danger_soft, t.danger, t.danger)
                } else {
                    (t.card, t.danger_line, t.danger)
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
    c.text_center(
        &rc(x + t.px(4), y, (bw - t.px(8)).max(1), h),
        label,
        fg,
        size,
        W_STRONG,
    );
    app.push(ElemKind::Act(action), r, enabled, in_content);
}

// ---------------------------------------------------------------- 分区页骨架 / 横幅

fn pt_screen_rect(app: &AppState, r: RECT) -> RECT {
    RECT {
        left: r.left + app.origin_x,
        top: r.top + app.origin_y,
        right: r.right + app.origin_x,
        bottom: r.bottom + app.origin_y,
    }
}

unsafe fn pt_small_btn(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    size: i32,
    h: i32,
    pad: i32,
    action: Action,
    in_content: bool,
) {
    let tw = c.measure(label, size, W_STRONG).cx;
    let w = tw + pad * 2;
    let r = rc(x, y, w, h);
    let id = app.elems.len();
    let hover = app.hover == Some(id);
    let (bg, bd, fg) = if hover {
        (t.bg, t.line, t.ink)
    } else {
        (t.card, t.line_strong, t.ink)
    };
    c.round_rect(&r, bg, bd, t.px(5));
    let ty = c.vcenter_y(y, h, size, W_STRONG, false);
    c.text(x + pad, ty, label, fg, size, W_STRONG);
    app.push(ElemKind::Act(action), r, true, in_content);
}

unsafe fn pt_banner(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
) -> (i32, bool) {
    let Some(banner) = app.pt_banner.clone() else {
        return (0, false);
    };
    match banner {
        PtBanner::Ok { text } => {
            let h = t.px(38);
            let r = rc(x, y, w, h);
            c.round_rect(&r, t.ok_soft, t.ok_line, t.px(8));
            let size = t.px(11);
            let close_w = c.measure("关闭", size, W_STRONG).cx + t.px(14);
            let close_x = r.right - t.px(12) - close_w;
            let ty = c.vcenter_y(y, h, t.px(13), W_STRONG, false);
            c.text(x + t.px(12), ty, "✓", t.ok, t.px(13), W_STRONG);
            c.text(x + t.px(29), ty, "完成", t.ok, t.px(13), W_STRONG);
            let done_w = c.measure("完成", t.px(13), W_STRONG).cx;
            let text_x = x + t.px(29) + done_w + t.px(8);
            let max_w = (close_x - t.px(8) - text_x).max(1);
            c.text_ellipsis(
                &rc(text_x, y, max_w, h),
                &text,
                t.ink,
                t.px(13),
                W_BODY,
                false,
            );
            pt_small_btn(
                app,
                c,
                t,
                close_x,
                y + (h - t.px(22)) / 2,
                "关闭",
                size,
                t.px(22),
                t.px(7),
                Action::PtBannerClose,
                true,
            );
            app.pt_banner_rect = Some(pt_screen_rect(app, r));
            (h, false)
        }
        PtBanner::Busy { title } => {
            let h = t.px(40);
            let r = rc(x, y, w, h);
            c.round_rect(&r, t.card, t.line, t.px(8));
            // 不确定进度条（右侧固定 130px）
            let bw = t.px(130);
            let bh = t.px(6);
            let bx = r.right - t.px(12) - bw;
            let by = y + (h - bh) / 2;
            // 同一行：加粗标题 + 12px 副提示；窗口过窄时标题省略、副提示让位。
            let t1 = format!("正在执行：{title}");
            let tsize = t.px(13);
            let sub = "请勿关闭窗口或拔出磁盘";
            let ssize = t.px(12);
            let sub_w = c.measure(sub, ssize, W_BODY).cx;
            let text_x = x + t.px(12);
            let title_max = (bx - t.px(10) - text_x - t.px(10) - sub_w).max(1);
            let fit_title = pt_fit(c, &t1, tsize, W_STRONG, false, title_max);
            let ty = c.vcenter_y(y, h, tsize, W_STRONG, false);
            c.text(text_x, ty, &fit_title, t.ink, tsize, W_STRONG);
            let tw = c.measure(&fit_title, tsize, W_STRONG).cx;
            let sub_x = text_x + tw + t.px(10);
            if sub_x + sub_w <= bx - t.px(10) {
                let sy = c.vcenter_y(y, h, ssize, W_BODY, false);
                c.text(sub_x, sy, sub, t.ink2, ssize, W_BODY);
            }
            c.round_rect(&rc(bx, by, bw, bh), t.line, t.line, bh / 2);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let seg = t.px(46);
            let span = (bw - seg).max(1) as i64;
            let sx = bx + ((now_ms / 12) % span) as i32;
            c.round_rect_alpha(&rc(sx, by, seg, bh), t.accent, bh / 2, 110);
            app.pt_banner_rect = Some(pt_screen_rect(app, r));
            (h, false)
        }
        PtBanner::Fail { title, detail, .. } => {
            let h = t.px(64);
            let r = rc(x, y, w, h);
            c.round_rect(&r, t.danger_soft, t.danger_line, t.px(8));
            let bsize = t.px(12);
            let bpad = t.px(8);
            let log_label = if app.pt_banner_log_open { "收起日志" } else { "查看日志" };
            let lw = c.measure(log_label, bsize, W_STRONG).cx + bpad * 2;
            let cw = c.measure("关闭", bsize, W_STRONG).cx + bpad * 2;
            let close_x = r.right - t.px(12) - cw;
            let log_x = close_x - t.px(8) - lw;
            let main_x = x + t.px(32);
            let avail = (log_x - t.px(8) - main_x).max(1);
            c.text(x + t.px(12), y + t.px(12), "⚠", t.danger, t.px(14), W_STRONG);
            c.text_ellipsis(
                &rc(main_x, y + t.px(9), avail, t.px(18)),
                &title,
                t.danger,
                t.px(13),
                W_STRONG,
                false,
            );
            if !detail.is_empty() {
                let dlines = pt_wrap_max(c, &detail, t.px(12), W_BODY, avail, 2);
                for (i, line) in dlines.iter().enumerate() {
                    let ly = c.vcenter_y(y + t.px(28) + i as i32 * t.px(16), t.px(16), t.px(12), W_BODY, false);
                    c.text(main_x, ly, line, t.ink2, t.px(12), W_BODY);
                }
            }
            let by = y + (h - t.px(24)) / 2;
            pt_small_btn(
                app,
                c,
                t,
                log_x,
                by,
                log_label,
                bsize,
                t.px(24),
                bpad,
                Action::PtBannerLog,
                true,
            );
            pt_small_btn(
                app,
                c,
                t,
                close_x,
                by,
                "关闭",
                bsize,
                t.px(24),
                bpad,
                Action::PtBannerClose,
                true,
            );
            app.pt_banner_rect = Some(pt_screen_rect(app, r));
            let open = app.pt_banner_log_open;
            (h, open)
        }
    }
}

unsafe fn pt_banner_log(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
) -> i32 {
    let Some(PtBanner::Fail { log, .. }) = app.pt_banner.clone() else {
        return 0;
    };
    if !app.pt_banner_log_open {
        return 0;
    }
    let line_h = t.px(17);
    let pad = t.px(10);
    let size = t.px(11);
    let inner_w = (w - t.px(24)).max(1);
    // 日志按等宽字体 pre-wrap：先折行再按行滚动，保留完整原始输出。
    let lines = pt_wrap_with(c, &log, size, W_BODY, inner_w, true);
    let content_h = lines.len() as i32 * line_h + pad * 2;
    let max_box = t.px(140);
    let box_h = content_h.min(max_box).max(t.px(40));
    let max_scroll = (content_h - box_h).max(0);
    let scroll = app.pt_banner_log_scroll.clamp(0, max_scroll);
    app.pt_banner_log_scroll = scroll;
    app.pt_log_max = max_scroll;
    let r = rc(x, y, w, box_h);
    c.round_rect(&r, pt_log_bg(t), pt_log_bg(t), t.px(6));
    let clip = c.clip(&r);
    let inner = rc(x + t.px(12), y, inner_w, line_h);
    let mut ly = y + pad - scroll;
    for line in &lines {
        if ly + line_h >= y && ly < y + box_h {
            let ty = c.vcenter_y(ly, line_h, size, W_BODY, true);
            c.mono_text(inner.left, ty, line, PT_LOG_INK, size, W_BODY);
        }
        ly += line_h;
    }
    c.restore_clip(clip);
    app.pt_banner_log_rect = Some(pt_screen_rect(app, r));
    box_h + t.px(8)
}

unsafe fn pt_envnote(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    pe: bool,
) -> i32 {
    let (bg, bd) = if pe {
        (t.accent_soft, t.accent_line)
    } else {
        (t.warn_soft, t.warn_line)
    };
    let text = if pe {
        "任意数据卷都可操作（含原系统卷）；BitLocker 加密卷仍需先解锁，PE 启动盘受保护。"
    } else {
        "与 Windows 磁盘管理一致：当前系统卷可压缩/扩展，不能格式化/删除/改驱动器号；其他卷不受限；BitLocker 卷需先解锁。"
    };
    let pad_x = t.px(10);
    let pad_y = t.px(7);
    let size = t.px(12);
    let line_h = t.px(18);
    let lines = pt_wrap(c, text, size, W_BODY, (w - pad_x * 2).max(1));
    let h = pad_y * 2 + lines.len() as i32 * line_h;
    let r = rc(x, y, w, h);
    c.round_rect(&r, bg, bd, t.px(6));
    let mut ty = y + pad_y;
    for line in lines {
        c.text(x + pad_x, ty, &line, t.ink2, size, W_BODY);
        ty += line_h;
    }
    h
}

/// 盘头：图标 + 名称/型号/容量/样式 + 角色徽章。返回头部高度 38。
unsafe fn pt_disk_head(
    c: &Canvas,
    t: &Theme,
    disk: &PtDisk,
    card: &RECT,
    head_top: i32,
    role: &str,
    role_warn: bool,
    role_dot: bool,
) -> i32 {
    let head_h = t.px(38);
    let dico = t.px(34);
    let dx = card.left + t.px(16);
    let dy = head_top;
    let warm = disk.current && !disk.layout_failed;
    let (ibg, ibd, ifg) = if warm {
        (pt_warm_icon_bg(t), pt_warm_icon_line(t), pt_warm_icon_fg(t))
    } else {
        (pt_storage_bg(t), pt_storage_bg(t), pt_storage_fg(t))
    };
    c.round_rect(&rc(dx, dy, dico, dico), ibg, ibd, t.px(9));
    let isz = t.px(20);
    pt_drive_icon(c, dx + (dico - isz) / 2, dy + (dico - isz) / 2, isz, ifg);

    // 角色徽章先量宽，文字区避开它。
    let bsize = t.px(12);
    let tw = c.measure(role, bsize, W_STRONG).cx;
    let dot_w = if role_dot { t.px(10) } else { 0 };
    let bw = t.px(9) + t.px(8) + dot_w + tw;
    let badge_x = card.right - t.px(16) - bw;
    pt_role_badge(
        c,
        t,
        card.right - t.px(16),
        head_top + (head_h - t.px(25)) / 2,
        role,
        role_warn,
        role_dot,
    );

    let text_x = dx + dico + t.px(10);
    let avail = (badge_x - t.px(8) - text_x).max(1);
    let main = format!("磁盘 {}", disk.index);
    c.text(text_x, head_top, &main, t.ink, t.px(16), W_STRONG);

    let sub_y = head_top + t.px(22);
    let sub_size = t.px(12);
    let suffix = format!(" · {} · {}", fmt_size(disk.cap_mb), disk.style_text);
    let suffix_w = c.measure(&suffix, sub_size, W_BODY).cx;
    let model = if disk.model.is_empty() {
        "—".to_string()
    } else {
        disk.model.clone()
    };
    let model_w = (avail - suffix_w).max(0);
    let fit_model = pt_fit(c, &model, sub_size, W_BODY, true, model_w);
    let fit_w = c.measure_mono(&fit_model, sub_size, W_BODY).cx;
    c.mono_text(text_x, sub_y, &fit_model, pt_table_cell(t), sub_size, W_BODY);
    c.text(
        text_x + fit_w,
        sub_y,
        &suffix,
        t.ink2,
        sub_size,
        W_BODY,
    );
    head_h
}

// ---------------------------------------------------------------- 普通磁盘卡

fn pt_scaled_f(t: &Theme, v: f32) -> i32 {
    (v * t.dpi.max(1) as f32 / 96.0).round().max(1.0) as i32
}

fn pt_mix(c1: u32, c2: u32, k: f32) -> u32 {
    let ch = |c: u32, sh: u32| ((c >> sh) & 0xFF) as f32;
    let mix = |sh: u32| {
        (ch(c1, sh) * (1.0 - k) + ch(c2, sh) * k)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    // 颜色是 GDI COLORREF（0x00BBGGRR），与 rgb(r, g, b) 参数顺序一致。
    rgb(mix(0), mix(8), mix(16))
}

fn pt_seg_color(t: &Theme, kind: PtKind) -> u32 {
    match kind {
        PtKind::Unalloc => pt_unalloc(t),
        PtKind::Esp => sem::ESP,
        PtKind::Msr => sem::MSR,
        PtKind::System => sem::SYS,
        PtKind::Data | PtKind::Bitlocker | PtKind::Logical => sem::DATA,
        PtKind::Recovery => sem::REC,
        PtKind::Extended => sem::OTH,
        PtKind::Other => sem::OTH,
    }
}

unsafe fn pt_legend_height(c: &Canvas, t: &Theme, segs: &[PtSeg], max_w: i32) -> i32 {
    if segs.is_empty() {
        return 0;
    }
    let size = t.px(12);
    let row_h = t.px(17);
    let gap = t.px(3);
    let cgap = t.px(14);
    let mut x = 0;
    let mut rows = 1;
    for s in segs {
        let nw = c.measure(&s.name, size, W_STRONG).cx;
        let cw = c.measure(&fmt_size(s.mb), size, W_BODY).cx;
        let iw = t.px(7) + t.px(4) + nw + t.px(4) + cw;
        if x > 0 && x + iw > max_w {
            rows += 1;
            x = 0;
        }
        x += iw + cgap;
    }
    rows * row_h + (rows - 1) * gap
}

unsafe fn pt_legend(
    c: &Canvas,
    t: &Theme,
    segs: &[PtSeg],
    x: i32,
    y: i32,
    max_w: i32,
) {
    if segs.is_empty() {
        return;
    }
    let size = t.px(12);
    let row_h = t.px(17);
    let gap = t.px(3);
    let cgap = t.px(14);
    let mut cx = x;
    let mut cy = y;
    for s in segs {
        let nw = c.measure(&s.name, size, W_STRONG).cx;
        let cap = fmt_size(s.mb);
        let cw = c.measure(&cap, size, W_BODY).cx;
        let iw = t.px(7) + t.px(4) + nw + t.px(4) + cw;
        if cx > x && cx + iw > x + max_w {
            cx = x;
            cy += row_h + gap;
        }
        let col = pt_seg_color(t, s.kind);
        let sq = t.px(7);
        c.round_rect(&rc(cx, cy + (row_h - sq) / 2, sq, sq), col, col, t.px(2));
        let nx = cx + sq + t.px(4);
        let ty = c.vcenter_y(cy, row_h, size, W_STRONG, false);
        c.text(nx, ty, &s.name, t.ink2, size, W_STRONG);
        let ty2 = c.vcenter_y(cy, row_h, size, W_BODY, false);
        c.text(nx + nw + t.px(4), ty2, &cap, t.ink3, size, W_BODY);
        cx += iw + cgap;
    }
}

fn pt_cols(t: &Theme, x: i32, y: i32, w: i32, h: i32) -> [RECT; 6] {
    // 固定列按实际内容收紧，名称列占用剩余宽度。
    let gap = t.px(6);
    let widths_fixed = [t.px(52), t.px(46), t.px(56), t.px(70), t.px(50)];
    let fixed_sum: i32 = widths_fixed.iter().sum();
    let first = (w - fixed_sum - gap * 5).max(0);
    let widths = [first, widths_fixed[0], widths_fixed[1], widths_fixed[2], widths_fixed[3], widths_fixed[4]];
    let mut out = [rc(0, 0, 0, 0); 6];
    let mut cx = x;
    for i in 0..6 {
        out[i] = rc(cx, y, widths[i], h);
        cx += widths[i] + gap;
    }
    out
}

unsafe fn pt_disk_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    disk: &PtDisk,
    x: i32,
    y: i32,
) -> i32 {
    let card_w = t.px(495);
    let segs = disk.visible_segs();
    let pad_x = t.px(16);
    // border-box：495 含左右各 1px 边框与 16px 内边距，内容宽 461。
    let inner_w = card_w - pad_x * 2 - t.px(2);
    let legend_h = if segs.is_empty() {
        0
    } else {
        t.px(9) + pt_legend_height(c, t, &segs, inner_w)
    };
    let rows_h = t.px(30) + disk.parts.len() as i32 * t.px(38);
    let h = t.px(15) + t.px(38) + t.px(12) + t.px(16) + legend_h + t.px(11) + rows_h + t.px(14);
    let card = rc(x, y, card_w, h);
    let is_current = disk.current && !disk.layout_failed;
    c.sprite(SpriteId::Card, &card);
    if is_current {
        c.round_rect_alpha(&card, pt_warm_tint(t), t.px(8), 36);
        c.round_stroke(&card, pt_system_border(t), t.px(8), 1);
    }

    let head_top = y + t.px(15);
    let role = if disk.layout_failed {
        "布局未知"
    } else if disk.current {
        "当前系统盘"
    } else if disk.parts.is_empty() {
        "空盘"
    } else {
        "数据盘"
    };
    let role_warn = disk.current && !disk.layout_failed;
    let role_dot = role_warn;
    let head_h = pt_disk_head(c, t, disk, &card, head_top, role, role_warn, role_dot);

    // 分段条
    let seg_y = head_top + head_h + t.px(12);
    let seg_x = x + pad_x;
    let seg_w = inner_w;
    let bar_h = t.px(16);
    let norm_h = t.px(13);
    let norm_y = seg_y + (bar_h - norm_h) / 2;
    let seg_gap = ((2 * t.dpi.max(1) + 48) / 96) as i32;
    let extra_gap = (seg_gap - 2) * (segs.len() as i32 - 1);
    let track = rc(seg_x, norm_y, seg_w, norm_h);
    c.round_rect(&track, pt_track(t), pt_track(t), t.px(6));
    let widths = seg_widths(&segs, (seg_w - extra_gap).max(1));
    let mut cur_x = seg_x;
    for (i, s) in segs.iter().enumerate() {
        let wid = *widths.get(i).unwrap_or(&5);
        let selected = app.pt_key == Some(s.key);
        let hovered = app.pt_hover == Some((s.key, PtSrc::Seg));
        let base = pt_seg_color(t, s.kind);
        let tall = selected || hovered;
        let sh = if tall { bar_h } else { norm_h };
        let sy = if tall { seg_y } else { norm_y };
        let sr = rc(cur_x, sy, wid, sh);
        let col = if selected {
            brighten(base, 1.20)
        } else if hovered {
            brighten(base, 1.07)
        } else {
            base
        };
        // 顶部白高光在 65% 处淡出到基色。
        let top_col = pt_mix(col, rgb(0xFF, 0xFF, 0xFF), 0.22);
        c.round_rect_gradient(&sr, t.px(4), top_col, col, (0.0, 0.0), (0.0, 0.65));
        // 与硬件信息页一致：选中色段仅描 2px accent 内描边（无白色间隙外环）。
        if selected {
            c.round_stroke(&sr, t.accent, t.px(4), pt_scaled_f(t, 2.0));
        }
        app.pt_hits.push(PtHit {
            key: s.key,
            rc: rc(cur_x, seg_y, wid, bar_h),
            src: PtSrc::Seg,
        });
        cur_x += wid + seg_gap;
    }

    // 图例
    let mut after_seg = seg_y + t.px(16);
    if !segs.is_empty() {
        let lh = pt_legend_height(c, t, &segs, inner_w);
        pt_legend(c, t, &segs, seg_x, after_seg + t.px(9), inner_w);
        after_seg += t.px(9) + lh;
    }

    // 分区表格
    let list_x = x + pad_x;
    let list_y = after_seg + t.px(11);
    let list_w = inner_w;
    let list = rc(list_x, list_y, list_w, rows_h);
    c.round_rect(&list, pt_table_bg(t), t.line, t.px(8));
    let head_h2 = t.px(30);
    let hx = list_x + t.px(10);
    let hw = list_w - t.px(20);
    let hcols = pt_cols(t, hx, list_y, hw, head_h2);
    let head_size = t.px(12);
    let head_ty = c.vcenter_y(list_y, head_h2, head_size, W_STRONG, false);
    let head_color = pt_table_head(t);
    let labels = ["分区", "容量", "可用", "文件系统", "BitLocker", "状态"];
    for i in 0..6 {
        match i {
            0 => c.text(hcols[i].left, head_ty, labels[i], head_color, head_size, W_STRONG),
            1 | 2 | 5 => c.text_right(
                hcols[i].right,
                head_ty,
                labels[i],
                head_color,
                head_size,
                W_STRONG,
                false,
            ),
            _ => c.text(hcols[i].left, head_ty, labels[i], head_color, head_size, W_STRONG),
        }
    }
    c.line(
        list_x + t.px(8),
        list_y + head_h2 - 1,
        list_x + list_w - t.px(8),
        list_y + head_h2 - 1,
        t.line,
        1,
    );

    for (i, p) in disk.parts.iter().enumerate() {
        let row_y = list_y + head_h2 + i as i32 * t.px(38) + t.px(1);
        let row_x = list_x + t.px(2);
        let row_w = list_w - t.px(4);
        let row_h = t.px(36);
        if i > 0 {
            let sep_y = list_y + head_h2 + i as i32 * t.px(38);
            c.line(
                list_x + t.px(8),
                sep_y,
                list_x + list_w - t.px(8),
                sep_y,
                pt_table_sep(t),
                1,
            );
        }
        let row = rc(row_x, row_y, row_w, row_h);
        let selected = app.pt_key == Some(p.key);
        let hovered = app.pt_hover == Some((p.key, PtSrc::Row)) && !selected;
        let col = pt_seg_color(t, p.kind);
        if selected {
            c.round_rect(&row, t.accent_soft, t.accent_line, t.px(6));
            c.round_rect(
                &rc(row.left + 1, row.top + t.px(5), t.px(4), row_h - t.px(10)),
                t.accent,
                t.accent,
                t.px(2),
            );
        } else if hovered {
            c.round_rect(&row, t.card, t.line, t.px(6));
            c.round_rect(
                &rc(row.left - 1, row.top + t.px(5), t.px(3), row_h - t.px(10)),
                col,
                col,
                t.px(2),
            );
        }

        // 与表头共用同一左右内边距，六列在表头和数据行之间严格对齐。
        let cols = pt_cols(t, list_x + t.px(10), row_y, list_w - t.px(20), row_h);
        let name_size = t.px(13);
        if p.is_unalloc() {
            let sq = t.px(8);
            let sq_rc = rc(cols[0].left, row_y + (row_h - sq) / 2, sq, sq);
            c.round_rect(&sq_rc, pt_unalloc(t), t.line_strong, t.px(2));
            let tx = cols[0].left + sq + t.px(6);
            c.text_ellipsis(
                &rc(tx, row_y, (cols[0].right - tx).max(0), row_h),
                "未分配空间",
                t.ink2,
                name_size,
                W_STRONG,
                false,
            );
        } else {
            let dot = t.px(8);
            let dr = rc(cols[0].left, row_y + (row_h - dot) / 2, dot, dot);
            c.round_rect(&dr, col, col, dot / 2);
            let name = p.row_name();
            let tx = cols[0].left + dot + t.px(6);
            let avail_w = (cols[0].right - tx).max(0);
            let label = p.label_text();
            let label_size = t.px(12);
            let name_w = c.measure(&name, name_size, W_STRONG).cx;
            let sep_total = t.px(7) + 1 + t.px(7);
            let label_w = if label.is_empty() {
                0
            } else {
                c.measure(label, label_size, W_BODY).cx
            };
            if label.is_empty() || name_w + sep_total + label_w <= avail_w {
                c.text(
                    tx,
                    c.vcenter_y(row_y, row_h, name_size, W_STRONG, false),
                    &name,
                    t.ink,
                    name_size,
                    W_STRONG,
                );
                if !label.is_empty() {
                    let sep_x = tx + name_w + t.px(7);
                    c.line(
                        sep_x,
                        row_y + (row_h - t.px(11)) / 2,
                        sep_x,
                        row_y + (row_h + t.px(11)) / 2,
                        pt_sep2(t),
                        1,
                    );
                    let lx = sep_x + t.px(7);
                    c.text(
                        lx,
                        c.vcenter_y(row_y, row_h, label_size, W_BODY, false),
                        label,
                        t.ink3,
                        label_size,
                        W_BODY,
                    );
                }
            } else {
                // 放不下：名称与卷标按各自预留宽度省略，卷标最多分到 1/3，
                // 优先保证分区名可读。
                let ell_w = c.measure("…", label_size, W_BODY).cx;
                let label_enabled = avail_w >= sep_total + ell_w + t.px(24);
                let label_room = if label_enabled {
                    label_w.min((avail_w / 3).max(ell_w))
                } else {
                    0
                };
                let name_room = if label_enabled {
                    (avail_w - sep_total - label_room).max(0)
                } else {
                    avail_w
                };
                c.text_ellipsis(
                    &rc(tx, row_y, name_room, row_h),
                    &name,
                    t.ink,
                    name_size,
                    W_STRONG,
                    false,
                );
                if label_enabled {
                    let sep_x = tx + name_room + t.px(7);
                    c.line(
                        sep_x,
                        row_y + (row_h - t.px(11)) / 2,
                        sep_x,
                        row_y + (row_h + t.px(11)) / 2,
                        pt_sep2(t),
                        1,
                    );
                    let lx = sep_x + t.px(7);
                    let label_room = (avail_w - name_room - sep_total).max(0);
                    c.text_ellipsis(
                        &rc(lx, row_y, label_room, row_h),
                        label,
                        t.ink3,
                        label_size,
                        W_BODY,
                        false,
                    );
                }
            }
        }

        let low = p.is_low();
        let cap_color = if low { t.warn } else { pt_cap_ink(t) };
        let cap_ty = c.vcenter_y(row_y, row_h, t.px(12), W_STRONG, false);
        c.text_right(
            cols[1].right,
            cap_ty,
            &fmt_size(p.mb),
            cap_color,
            t.px(12),
            W_STRONG,
            false,
        );
        let free_s = p.free_mb.map(fmt_size).unwrap_or_else(|| "—".to_string());
        let free_color = if low { t.warn } else { t.ink2 };
        let free_w = if low { W_STRONG } else { W_BODY };
        let free_ty = c.vcenter_y(row_y, row_h, t.px(12), free_w, false);
        c.text_right(
            cols[2].right,
            free_ty,
            &free_s,
            free_color,
            t.px(12),
            free_w,
            false,
        );

        // 文件系统 chip（左对齐，与原型 .prow .cell 一致）
        if p.fs == "—" {
            let ty = c.vcenter_y(row_y, row_h, t.px(12), W_BODY, false);
            c.text(cols[3].left, ty, "—", pt_table_head(t), t.px(12), W_BODY);
        } else {
            let fsize = t.px(12);
            let tw = c.measure_mono(&p.fs, fsize, W_STRONG).cx;
            let cw = tw + t.px(14);
            let ch = t.px(23);
            let cx = cols[3].left;
            let cy = row_y + (row_h - ch) / 2;
            let cr = rc(cx, cy, cw, ch);
            c.round_rect(&cr, pt_fs_bg(t), pt_fs_line(t), t.px(4));
            let ty = c.vcenter_y(cy, ch, fsize, W_STRONG, true);
            c.mono_text(cx + t.px(7), ty, &p.fs, pt_fs_txt(t), fsize, W_STRONG);
        }

        // BitLocker chip
        match p.bl {
            Some(locked) => {
                let (fg, bg, bd) = if locked {
                    (t.warn, t.warn_soft, t.warn_line)
                } else {
                    (t.ok, t.ok_soft, t.ok_line)
                };
                let label = if locked { "已加密" } else { "未加密" };
                let csize = t.px(12);
                let tw = c.measure(label, csize, W_STRONG).cx;
                let icon_w = t.px(11);
                let gap = t.px(4);
                let cw = t.px(8) * 2 + icon_w + gap + tw;
                let ch = t.px(23);
                let cx = cols[4].left;
                let cy = row_y + (row_h - ch) / 2;
                let cr = rc(cx, cy, cw, ch);
                c.round_rect(&cr, bg, bd, t.px(4));
                pt_lock_icon(
                    c,
                    cx + t.px(8),
                    cy + (ch - t.px(13)) / 2,
                    locked,
                    fg,
                    bg,
                );
                let ty = c.vcenter_y(cy, ch, csize, W_STRONG, false);
                c.text(cx + t.px(8) + icon_w + gap, ty, label, fg, csize, W_STRONG);
            }
            None => {
                let ty = c.vcenter_y(row_y, row_h, t.px(12), W_BODY, false);
                c.text(cols[4].left, ty, "—", pt_table_head(t), t.px(12), W_BODY);
            }
        }

        // 状态
        let st = p.status_text(disk);
        if !st.is_empty() {
            let (sc, sw) = match p.status_cls(disk) {
                PtStatus::System | PtStatus::Go => (t.accent, W_STRONG),
                PtStatus::Warn => (t.warn, W_STRONG),
                PtStatus::Dim => (t.ink3, W_BODY),
            };
            let st_ty = c.vcenter_y(row_y, row_h, t.px(12), sw, false);
            c.text_right(cols[5].right, st_ty, st, sc, t.px(12), sw, false);
        }

        app.pt_hits.push(PtHit {
            key: p.key,
            rc: row,
            src: PtSrc::Row,
        });
        // 分区行进入 Tab 顺序（视觉顺序：返回 → 刷新 → 磁盘卡内行 → 右栏动作）。
        app.push(ElemKind::Act(Action::PtSelect(p.key)), row, true, true);
    }
    h
}

// ---------------------------------------------------------------- 特殊磁盘卡 / 空态

unsafe fn pt_layout_failed_card(
    c: &Canvas,
    t: &Theme,
    disk: &PtDisk,
    x: i32,
    y: i32,
) -> i32 {
    let card_w = t.px(495);
    let pad_x = t.px(16);
    let inner_w = card_w - pad_x * 2 - t.px(2);
    let title = "无法操作 · 动态磁盘或存储池，暂不支持";
    let text = "本工具只支持基本磁盘（MBR / GPT）。";
    let lock_h = pt_lockbox_h(c, t, inner_w, text);
    let dnote_h = t.px(32);
    let h = t.px(15) + t.px(38) + t.px(12) + dnote_h + t.px(10) + lock_h + t.px(14);
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);
    let head_top = y + t.px(15);
    let head_h = pt_disk_head(c, t, disk, &card, head_top, "布局未知", false, false);
    let dy = head_top + head_h + t.px(12);
    pt_dnote(c, t, x + pad_x, dy, inner_w, "可能为动态磁盘或存储池");
    let ly = dy + dnote_h + t.px(10);
    pt_lockbox(c, t, x + pad_x, ly, inner_w, PtLockKind::Neutral, title, text);
    h
}

unsafe fn pt_uninit_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    disk: &PtDisk,
    x: i32,
    y: i32,
) -> i32 {
    let card_w = t.px(495);
    let pad_x = t.px(16);
    let inner_w = card_w - pad_x * 2 - t.px(2);
    let dnote_h = t.px(32);
    let btn_h = t.px(30);
    let h = t.px(15) + t.px(38) + t.px(12) + dnote_h + t.px(10) + btn_h + t.px(14);
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);
    let head_top = y + t.px(15);
    let head_h = pt_disk_head(c, t, disk, &card, head_top, "空盘", false, false);
    let dy = head_top + head_h + t.px(12);
    pt_dnote(
        c,
        t,
        x + pad_x,
        dy,
        inner_w,
        "不划分区 · 需先分区请用 Windows 官方安装器",
    );
    let label = "初始化磁盘…";
    let bw = c.measure(label, t.px(13), W_STRONG).cx + t.px(13) * 2;
    let bx = card.right - pad_x - bw;
    let by = dy + dnote_h + t.px(10);
    let enabled = !app.pt_busy() && !app.pt_loading;
    let _ = btn(
        app,
        c,
        t,
        bx,
        by,
        label,
        BtnVariant::Ghost,
        enabled,
        Action::PtOpen(PtOpKind::Init, PtKey::init(disk.index)),
        true,
    );
    h
}

unsafe fn pt_removable_card(
    c: &Canvas,
    t: &Theme,
    disk: &PtDisk,
    x: i32,
    y: i32,
) -> i32 {
    let card_w = t.px(495);
    let pad_x = t.px(14);
    let inner_w = card_w - pad_x * 2;
    let is_pboot = disk.pboot;
    let (lk_kind, lk_title, lk_text) = if is_pboot {
        (
            PtLockKind::Warn,
            "无法操作 · PE 启动盘受保护",
            "PE 启动盘用于维护环境，不可在此修改分区。",
        )
    } else {
        (
            PtLockKind::Neutral,
            "无法操作 · 可移动磁盘不在此处理",
            "请使用「制作启动盘」页或 Windows 磁盘管理处理 U 盘。",
        )
    };
    let lock_h = pt_lockbox_h(c, t, inner_w, lk_text);
    let row_h = t.px(32);
    let h = pad_x + row_h + t.px(10) + lock_h + pad_x;
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);
    let row_y = y + pad_x;
    let dico = t.px(32);
    let dx = x + pad_x;
    let d_rc = rc(dx, row_y, dico, dico);
    c.round_rect(&d_rc, pt_storage_bg(t), pt_storage_bg(t), t.px(7));
    let isz = t.px(18);
    pt_drive_icon(
        c,
        dx + (dico - isz) / 2,
        row_y + (dico - isz) / 2,
        isz,
        pt_storage_fg(t),
    );

    let role = if is_pboot { "PE 启动盘" } else { "可移动" };
    let rsize = t.px(12);
    let rw_text = c.measure(role, rsize, W_STRONG).cx;
    let rw = t.px(18) + rw_text;
    let badge_x = card.right - pad_x - rw;

    // 原型只取第一个存在 freeMB 的分区；没有可用空间数据时整个「可用」元素不渲染。
    let free_mb = disk
        .parts
        .iter()
        .filter(|p| !p.is_unalloc())
        .find_map(|p| p.free_mb);
    let glyph_x = if let Some(free_mb) = free_mb {
        let free_txt = format!("可用 {}", fmt_size(free_mb));
        let free_color = if free_mb < 20480 { t.warn } else { t.ink2 };
        let free_w = c.measure(&free_txt, t.px(12), W_STRONG).cx;
        let free_x = badge_x - t.px(10) - free_w;
        let free_ty = c.vcenter_y(row_y, row_h, t.px(12), W_STRONG, false);
        c.text(free_x, free_ty, &free_txt, free_color, t.px(12), W_STRONG);
        free_x
    } else {
        badge_x
    };
    pt_role_badge(
        c,
        t,
        card.right - pad_x,
        row_y + (row_h - t.px(25)) / 2,
        role,
        is_pboot,
        false,
    );

    let text_x = dx + dico + t.px(10);
    let avail = (glyph_x - t.px(8) - text_x).max(1);
    let letter = disk
        .has_letter()
        .and_then(|p| p.letter)
        .map(|c| format!("U 盘 {c}:"))
        .unwrap_or_else(|| format!("可移动介质 {}", disk.index));
    c.text_ellipsis(
        &rc(text_x, row_y - t.px(1), avail, t.px(20)),
        &letter,
        t.ink,
        t.px(15),
        W_STRONG,
        false,
    );
    let model = if disk.model.is_empty() {
        "—".to_string()
    } else {
        disk.model.clone()
    };
    let meta = format!("{model} · {} · 可移动", fmt_size(disk.cap_mb));
    c.text_ellipsis(
        &rc(text_x, row_y + t.px(18), avail, t.px(16)),
        &meta,
        t.ink2,
        t.px(12),
        W_BODY,
        false,
    );
    let ly = row_y + row_h + t.px(10);
    pt_lockbox(c, t, x + pad_x, ly, inner_w, lk_kind, lk_title, lk_text);
    h
}

unsafe fn pt_empty_state(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
) -> i32 {
    // 无磁盘时左右两栏合并，空态卡占满整个内容宽，避免右侧留空。
    let card_w = w;
    let desc = "无法枚举本机物理磁盘：可能是 WMI / IOCTL 被拦截，或运行在无磁盘的虚拟机中。";
    let desc_size = t.px(13);
    let desc_lh = t.px(19);
    let lines = pt_wrap(c, desc, desc_size, W_BODY, card_w - t.px(64));
    let title_h = pt_line_h(c, t.px(15), W_STRONG);
    let h = t.px(32) * 2
        + t.px(44)
        + t.px(12)
        + title_h
        + t.px(5)
        + lines.len() as i32 * desc_lh
        + t.px(14)
        + t.px(30);
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);
    let tile = t.px(44);
    let tx = x + (card_w - tile) / 2;
    let ty = y + t.px(32);
    let tr = rc(tx, ty, tile, tile);
    c.round_rect(&tr, t.bg, t.line, t.px(10));
    let isz = t.px(24);
    pt_drive_icon(
        c,
        tx + (tile - isz) / 2,
        ty + (tile - isz) / 2,
        isz,
        t.ink3,
    );
    let mut cy = ty + tile + t.px(12);
    c.text_center(
        &rc(x, cy, card_w, title_h),
        "未检测到磁盘",
        t.ink,
        t.px(15),
        W_STRONG,
    );
    cy += title_h + t.px(5);
    for line in lines {
        c.text_center(
            &rc(x, cy, card_w, desc_lh),
            &line,
            t.ink3,
            desc_size,
            W_BODY,
        );
        cy += desc_lh;
    }
    cy += t.px(14);
    let label = if app.pt_loading { "正在刷新…" } else { "刷新" };
    let bw = c.measure(label, t.px(13), W_STRONG).cx + t.px(13) * 2;
    let bx = x + (card_w - bw) / 2;
    let enabled = !app.pt_busy() && !app.pt_loading;
    let _ = btn(
        app,
        c,
        t,
        bx,
        cy,
        label,
        BtnVariant::Ghost,
        enabled,
        Action::PtRefresh,
        true,
    );
    h
}

// ---------------------------------------------------------------- 详情卡 / 空态概览

unsafe fn pt_kv_rows(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    kvs: &[(&'static str, String)],
) {
    let row_h = t.px(30);
    let ksize = t.px(12);
    let right = x + w;
    let mut ry = y + t.px(2);
    for (i, (k, v)) in kvs.iter().enumerate() {
        let ty_k = c.vcenter_y(ry, row_h, ksize, W_BODY, false);
        let ty_v = c.vcenter_y(ry, row_h, ksize, W_STRONG, false);
        c.text(x, ty_k, k, t.ink3, ksize, W_BODY);
        c.text_right(right, ty_v, v, t.ink, ksize, W_STRONG, false);
        if i + 1 < kvs.len() {
            c.line(x, ry + row_h - 1, right, ry + row_h - 1, t.line, 1);
        }
        ry += row_h;
    }
}

/// 右栏空态卡：无选中分区时显示「磁盘概览」（只读、无按钮）。
/// 外壳与详情卡同宽同壳，选中任意行 / 色段后整体替换为详情卡。
unsafe fn pt_detail_overview(
    c: &Canvas,
    t: &Theme,
    view: &PtView,
    x: i32,
    y: i32,
) -> i32 {
    let card_w = t.px(261);
    let pad_x = t.px(16);
    let inner_w = card_w - pad_x * 2;
    let title_size = t.px(20);
    let title_h = pt_line_h(c, title_size, 700);
    let sub_size = t.px(12);
    let sub_h = pt_line_h(c, sub_size, W_BODY);
    let stat_num_size = t.px(16);
    let stat_num_h = pt_line_h(c, stat_num_size, W_STRONG);
    let stat_lab_size = t.px(11);
    let stat_lab_h = pt_line_h(c, stat_lab_size, W_BODY);
    let stat_pad = t.px(7);
    let stat_h = stat_pad * 2 + stat_num_h + t.px(1) + stat_lab_h;
    let stat_gap = t.px(8);
    let stat_w1 = ((inner_w - stat_gap) / 2).max(1);
    let stat_w2 = (inner_w - stat_gap - stat_w1).max(1);
    let kvs = view.overview_kvs();
    let kv_row_h = t.px(30);
    let kv_h = t.px(6) + kvs.len() as i32 * kv_row_h;
    let hint_title = "选择一项查看详情";
    let hint_text = "点击左侧分区行或色段，查看容量、文件系统与可用操作。";
    let hint_h = pt_lockbox_h(c, t, inner_w, hint_text);

    let h = t.px(14)
        + title_h
        + t.px(2)
        + sub_h
        + t.px(10)
        + stat_h
        + t.px(6)
        + kv_h
        + t.px(10)
        + hint_h
        + t.px(14);
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);

    let mut cy = y + t.px(14);
    c.text(x + pad_x, cy, "磁盘概览", t.ink, title_size, 700);
    cy += title_h + t.px(2);
    c.text(x + pad_x, cy, "未选中分区", t.ink3, sub_size, W_BODY);
    cy += sub_h + t.px(10);

    // 双列统计块：N 块磁盘 / M 个分区
    let stats = [
        (
            x + pad_x,
            stat_w1,
            view.disk_count().to_string(),
            "块磁盘",
        ),
        (
            x + pad_x + stat_w1 + stat_gap,
            stat_w2,
            view.part_count().to_string(),
            "个分区",
        ),
    ];
    for (sx, sw, num, label) in stats {
        let sr = rc(sx, cy, sw, stat_h);
        c.round_rect(&sr, t.bg, t.line, t.px(6));
        let tx = sx + t.px(10);
        c.text(tx, cy + stat_pad, &num, t.ink, stat_num_size, W_STRONG);
        c.text(
            tx,
            cy + stat_pad + stat_num_h + t.px(1),
            label,
            t.ink3,
            stat_lab_size,
            W_BODY,
        );
    }
    cy += stat_h + t.px(6);

    // KV 行：与详情卡一致的 30px 行高 + 1px 分隔线
    pt_kv_rows(c, t, x + pad_x, cy, inner_w, &kvs);
    cy += kv_h + t.px(10);

    pt_lockbox(
        c,
        t,
        x + pad_x,
        cy,
        inner_w,
        PtLockKind::Info,
        hint_title,
        hint_text,
    );
    h
}

unsafe fn pt_detail_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    view: &PtView,
    key: PtKey,
    x: i32,
    y: i32,
) -> i32 {
    let Some((disk, p)) = view.find_part(key) else {
        return 0;
    };
    let card_w = t.px(261);
    let pad_x = t.px(16);
    let inner_w = card_w - pad_x * 2;
    let title_size = t.px(20);
    let title_h = pt_line_h(c, title_size, 700);
    let sub_size = t.px(12);
    let sub_h = pt_line_h(c, sub_size, W_BODY);
    let chips = p.detail_chips(disk);
    let chip_h = chips
        .first()
        .map(|(l, _)| pt_chip_size(c, t, l).1)
        .unwrap_or(0);
    let kvs = p.detail_kvs(disk);
    let kv_row_h = t.px(30);
    let kv_h = t.px(6) + kvs.len() as i32 * kv_row_h;
    let heading_size = t.px(12);
    let heading_h = pt_line_h(c, heading_size, W_STRONG);
    // 原型 .dt-h 上下 10/6 + .actlist 上 10，普通块流外边距折叠后标题到动作列表约 10。
    let heading_block = t.px(10) + heading_h + t.px(10);
    let locked_row = p.is_row_locked(disk);
    let unalloc = p.is_unalloc();

    let mut action_sum = 0;
    let mut actions: Vec<PtDataAction> = Vec::new();
    let mut lock_meta: Option<(PtLockKind, String, String, i32)> = None;
    let mut block_reason: Option<&'static str> = None;
    if unalloc {
        block_reason = create_block_reason(disk, p);
        let (kind, title, text) = if let Some(r) = block_reason {
            (PtLockKind::Neutral, "无法新建".to_string(), r.to_string())
        } else {
            (
                PtLockKind::Info,
                "可创建新卷".to_string(),
                "将在此未分配空间上创建一个新卷，不会影响同盘其他分区。".to_string(),
            )
        };
        let lh = pt_lockbox_h(c, t, inner_w, &text);
        lock_meta = Some((kind, title, text, lh));
    } else if locked_row {
        let info = p.lock_info();
        let lh = pt_lockbox_h(c, t, inner_w, info.text);
        lock_meta = Some((
            info.kind,
            info.title.to_string(),
            info.text.to_string(),
            lh,
        ));
    } else {
        actions = data_actions(disk, p, view.pe);
        for (i, a) in actions.iter().enumerate() {
            action_sum += t.px(30);
            if !a.ok && !a.reason.is_empty() {
                let rl = pt_wrap_max(c, a.reason, t.px(11), W_BODY, inner_w, 2).len() as i32;
                action_sum += t.px(4) + rl * t.px(15);
            }
            if i + 1 < actions.len() {
                action_sum += t.px(6);
            }
        }
    }

    let tail_h = if unalloc {
        t.px(10) + heading_h + t.px(8) + lock_meta.as_ref().map(|m| m.3).unwrap_or(0)
            + t.px(10)
            + t.px(33)
    } else if locked_row {
        t.px(8) + lock_meta.as_ref().map(|m| m.3).unwrap_or(0)
    } else {
        heading_block + action_sum
    };
    let h = t.px(14) + title_h + t.px(2) + sub_h + t.px(8) + chip_h + t.px(4) + kv_h
        + tail_h + t.px(14);
    let card = rc(x, y, card_w, h);
    c.sprite(SpriteId::Card, &card);

    let mut cy = y + t.px(14);
    let title = p.detail_title();
    c.text_ellipsis(
        &rc(x + pad_x, cy, inner_w, title_h),
        &title,
        t.ink,
        title_size,
        700,
        false,
    );
    cy += title_h + t.px(2);
    let sub = p.detail_sub(disk);
    c.text_ellipsis(
        &rc(x + pad_x, cy, inner_w, sub_h),
        &sub,
        t.ink3,
        sub_size,
        W_BODY,
        false,
    );
    cy += sub_h + t.px(8);
    let mut chip_x = x + pad_x;
    for (label, kind) in &chips {
        let (cw, _) = pt_chip(c, t, chip_x, cy, label, *kind);
        chip_x += cw + t.px(6);
    }
    cy += chip_h + t.px(4);

    // 原型 .kv：无背景盒/外描边，行间 1px 线铺满详情内容宽；每行高约 30。
    pt_kv_rows(c, t, x + pad_x, cy, inner_w, &kvs);
    cy += kv_h;

    if unalloc {
        cy += t.px(10);
        c.text(
            x + pad_x,
            cy,
            "操作",
            t.ink3,
            heading_size,
            W_STRONG,
        );
        cy += heading_h + t.px(8);
        if let Some((kind, title, text, lh)) = lock_meta {
            pt_lockbox(c, t, x + pad_x, cy, inner_w, kind, &title, &text);
            cy += lh + t.px(10);
        }
        let enabled = block_reason.is_none() && !app.pt_busy() && !app.pt_loading;
        pt_button(
            app,
            c,
            t,
            x + pad_x,
            cy,
            Some(inner_w),
            t.px(33),
            "新建简单卷…",
            1,
            enabled,
            Action::PtOpen(PtOpKind::Create, p.key),
            true,
        );
    } else if locked_row {
        cy += t.px(8);
        if let Some((kind, title, text, _)) = lock_meta {
            pt_lockbox(c, t, x + pad_x, cy, inner_w, kind, &title, &text);
        }
    } else {
        cy += t.px(10);
        c.text(
            x + pad_x,
            cy,
            "操作",
            t.ink3,
            heading_size,
            W_STRONG,
        );
        cy += heading_h + t.px(10);
        let busy = app.pt_busy() || app.pt_loading;
        for (i, a) in actions.iter().enumerate() {
            let enabled = a.ok && !busy;
            let kind = if a.danger { 3 } else { 0 };
            pt_button(
                app,
                c,
                t,
                x + pad_x,
                cy,
                Some(inner_w),
                t.px(30),
                a.label,
                kind,
                enabled,
                Action::PtOpen(a.kind.op(), p.key),
                true,
            );
            cy += t.px(30);
            if !a.ok && !a.reason.is_empty() {
                cy += t.px(4);
                for line in pt_wrap_max(c, a.reason, t.px(11), W_BODY, inner_w, 2) {
                    let ly = c.vcenter_y(cy, t.px(15), t.px(11), W_BODY, false);
                    c.text(x + pad_x, ly, &line, t.ink3, t.px(11), W_BODY);
                    cy += t.px(15);
                }
            }
            if i + 1 < actions.len() {
                cy += t.px(6);
            }
        }
    }
    h
}

// ---------------------------------------------------------------- 分区页

unsafe fn toolbox_partition_page(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let elem_start = app.elems.len();
    let view = app.pt_view.clone().unwrap_or_else(|| PtView {
        pe: false,
        disks: Vec::new(),
        free_letters: Vec::new(),
        recommended_style: InitStyle::Gpt,
    });
    let pe = view.pe;
    let mut y = 0;

    // 返回链接
    let back = "← 返回工具箱";
    let back_size = t.px(13);
    let back_w = c.measure(back, back_size, W_STRONG).cx + t.px(4);
    let back_color = if app.hover == Some(app.elems.len()) {
        brighten(t.accent, 1.12)
    } else {
        t.accent
    };
    let back_ty = c.vcenter_y(y, t.px(20), back_size, W_STRONG, false);
    c.text(0, back_ty, back, back_color, back_size, W_STRONG);
    app.push(
        ElemKind::Act(Action::PtBack),
        rc(0, y, back_w, t.px(20)),
        !app.pt_busy() && !app.pt_loading,
        true,
    );
    y += t.px(20) + t.px(2);

    // 标题 + 说明
    let title_size = t.px(24);
    c.text(0, y, "磁盘分区", t.ink, title_size, W_TITLE);
    y += pt_line_h(c, title_size, W_TITLE) + t.px(3);
    let lede_size = t.px(13);
    let lede = "基础分区管理：初始化磁盘，新建、格式化、扩展、压缩、删除卷与更改驱动器号和路径。破坏性操作不可撤销。";
    c.text_ellipsis(
        &rc(0, y, w, pt_line_h(c, lede_size, W_BODY) + 2),
        lede,
        t.ink2,
        lede_size,
        W_BODY,
        false,
    );
    y += pt_line_h(c, lede_size, W_BODY) + t.px(10);

    // 工具栏
    let counts = format!(
        "{} 块磁盘 · {} 个分区",
        view.disk_count(),
        view.part_count()
    );
    let cty = c.vcenter_y(y, t.px(30), t.px(12), W_STRONG, false);
    c.text(0, cty, &counts, t.ink3, t.px(12), W_STRONG);
    let refresh_label = if app.pt_loading {
        "正在刷新…"
    } else {
        "刷新"
    };
    let rw = c.measure(refresh_label, t.font_caption, W_STRONG).cx + t.px(13) * 2;
    let rx = w - rw;
    let env_label = if pe { "PE 环境" } else { "桌面环境" };
    let (ew, eh) = pt_chip_size(c, t, env_label);
    let ex = rx - t.px(8) - ew;
    let ey = y + (t.px(30) - eh) / 2;
    pt_chip(c, t, ex, ey, env_label, if pe { 4 } else { 0 });
    let enabled_refresh = !app.pt_busy() && !app.pt_loading;
    let _ = btn(
        app,
        c,
        t,
        rx,
        y,
        refresh_label,
        BtnVariant::Ghost,
        enabled_refresh,
        Action::PtRefresh,
        true,
    );
    y += t.px(30) + t.px(10);

    // 环境说明
    let note_h = pt_envnote(c, t, 0, y, w, pe);
    y += note_h + t.px(10);

    // 横幅
    if app.pt_banner.is_some() {
        y += t.px(8);
        let (bh, log_open) = pt_banner(app, c, t, 0, y, w);
        y += bh;
        if log_open {
            y += pt_banner_log(app, c, t, 0, y, w);
        } else {
            y += t.px(8);
        }
    }
    let cols_y = y;

    if view.disks.is_empty() {
        let eh = pt_empty_state(app, c, t, 0, cols_y, w);
        app.pt_sub_elem_range = Some((elem_start, app.elems.len()));
        return cols_y + eh + t.px(24);
    }

    // 左列卡片：非可移动在前，可移动在后
    let mut ly = cols_y;
    for pass_removable in [false, true] {
        for d in &view.disks {
            if d.removable != pass_removable {
                continue;
            }
            let ch = if d.removable {
                pt_removable_card(c, t, d, 0, ly)
            } else if d.layout_failed || d.dynamic {
                pt_layout_failed_card(c, t, d, 0, ly)
            } else if d.is_empty_uninit() {
                pt_uninit_card(app, c, t, d, 0, ly)
            } else {
                pt_disk_card(app, c, t, d, 0, ly)
            };
            ly += ch + t.px(14);
        }
    }
    let left_bottom = if ly > cols_y { ly - t.px(14) } else { cols_y };

    // 右列详情 / 无选中时同宽「磁盘概览」空态卡
    let detail_x = t.px(507);
    let detail_h = match app.pt_key {
        Some(key) => {
            let h = pt_detail_card(app, c, t, &view, key, detail_x, cols_y);
            if h > 0 {
                h
            } else {
                pt_detail_overview(c, t, &view, detail_x, cols_y)
            }
        }
        None => pt_detail_overview(c, t, &view, detail_x, cols_y),
    };
    let detail_bottom = if detail_h > 0 {
        cols_y + detail_h
    } else {
        cols_y
    };

    app.pt_sub_elem_range = Some((elem_start, app.elems.len()));
    left_bottom.max(detail_bottom) + t.px(24)
}

// ---------------------------------------------------------------- 模态：绘制 helper

unsafe fn pt_m_warnbar(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    wt: &str,
    ws: &str,
) -> i32 {
    let pad_x = t.px(12);
    let pad_y = t.px(9);
    let inner_w = (w - pad_x * 2 - t.px(4)).max(1);
    let tsize = t.px(13);
    let ssize = t.px(12);
    let title_h = pt_line_h(c, tsize, W_STRONG);
    let ws_lines = pt_wrap(c, ws, ssize, W_BODY, inner_w);
    let ws_lh = t.px(16);
    let h = pad_y * 2 + title_h + t.px(2) + ws_lines.len() as i32 * ws_lh;
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.danger_soft, t.danger_line, t.px(6));
    c.round_rect(
        &rc(x, y + t.px(3), t.px(4), h - t.px(6)),
        t.danger,
        t.danger,
        t.px(2),
    );
    let mut cy = y + pad_y;
    c.text(x + pad_x, cy, wt, t.danger, tsize, W_STRONG);
    cy += title_h + t.px(2);
    for line in ws_lines {
        c.text(x + pad_x, cy, &line, t.ink2, ssize, W_BODY);
        cy += ws_lh;
    }
    h
}

unsafe fn pt_m_kv_height(t: &Theme, rows: usize) -> i32 {
    t.px(6) + rows as i32 * t.px(28)
}

unsafe fn pt_m_kv(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    rows: &[(&str, String)],
) -> i32 {
    let row_h = t.px(28);
    let h = pt_m_kv_height(t, rows.len());
    let r = rc(x, y, w, h);
    c.round_rect(&r, t.bg, t.line, t.px(6));
    let mut ry = y + t.px(3);
    for (i, (k, v)) in rows.iter().enumerate() {
        let size = t.px(12);
        let ty_k = c.vcenter_y(ry, row_h, size, W_BODY, false);
        let ty_v = c.vcenter_y(ry, row_h, size, W_STRONG, false);
        c.text(x + t.px(10), ty_k, k, t.ink3, size, W_BODY);
        c.text_right(
            x + w - t.px(10),
            ty_v,
            v,
            t.ink,
            size,
            W_STRONG,
            false,
        );
        if i + 1 < rows.len() {
            c.line(
                x + t.px(10),
                ry + row_h - t.px(3),
                x + w - t.px(10),
                ry + row_h - t.px(3),
                t.line,
                1,
            );
        }
        ry += row_h;
    }
    h
}

unsafe fn pt_m_sub(c: &Canvas, t: &Theme, x: i32, y: i32, w: i32, text: &str) -> i32 {
    let size = t.px(13);
    let lh = t.px(19);
    let lines = pt_wrap(c, text, size, W_BODY, w);
    let mut cy = y;
    for line in &lines {
        c.text(x, cy, line, t.ink2, size, W_BODY);
        cy += lh;
    }
    cy - y
}

unsafe fn pt_m_label(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str) -> i32 {
    let size = t.px(12);
    let lh = pt_line_h(c, size, W_STRONG);
    c.text(x, y, label, t.ink2, size, W_STRONG);
    lh + t.px(4)
}

unsafe fn pt_m_hint(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    msg: &str,
    is_err: bool,
) -> i32 {
    if msg.is_empty() {
        return 0;
    }
    let size = t.px(11);
    let lh = t.px(15);
    let color = if is_err { t.danger } else { t.ink3 };
    let lines = pt_wrap(c, msg, size, W_BODY, w);
    let mut cy = y;
    for line in &lines {
        c.text(x, cy, line, color, size, W_BODY);
        cy += lh;
    }
    cy - y
}

unsafe fn pt_m_input(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    text: &str,
    placeholder: &str,
    suffix: Option<&str>,
    align_right: bool,
    focused: bool,
    err: bool,
    disabled: bool,
    action: Option<Action>,
) -> i32 {
    let h = t.px(33);
    let r = rc(x, y, w, h);
    let (bg, bd) = if disabled {
        (t.bg, t.line)
    } else if err {
        (t.card, t.danger)
    } else if focused {
        (t.card, t.accent)
    } else {
        (t.card, t.line_strong)
    };
    c.round_rect(&r, bg, bd, t.px(6));
    if !disabled && (focused || err) {
        let ring = rc(x - 2, y - 2, w + 4, h + 4);
        let rc_col = if err { t.danger_line } else { t.accent_line };
        c.round_stroke(&ring, rc_col, t.px(8), 2);
    }
    let pad = t.px(10);
    let right_pad = if suffix.is_some() { t.px(40) } else { pad };
    let size = t.px(14);
    let has_text = !text.is_empty();
    let shown = if has_text { text } else { placeholder };
    let color = if disabled {
        t.ink3
    } else if has_text {
        t.ink
    } else {
        t.ink3
    };
    let max_w = (w - pad - right_pad).max(1);
    let fit = pt_fit(c, shown, size, W_BODY, false, max_w);
    let ty = c.vcenter_y(y, h, size, W_BODY, false);
    if align_right {
        let text_right = x + w - right_pad;
        c.text_right(text_right, ty, &fit, color, size, W_BODY, false);
        if focused && !disabled {
            let tw = c.measure(&fit, size, W_BODY).cx;
            let caret_x = (text_right - tw + 1).clamp(x + pad, text_right);
            c.line(caret_x, y + t.px(9), caret_x, y + h - t.px(9), t.accent, 1);
        }
    } else {
        c.text(x + pad, ty, &fit, color, size, W_BODY);
        if focused && !disabled {
            let tw = c.measure(&fit, size, W_BODY).cx;
            let caret_x = (x + pad + tw + 1).min(x + w - right_pad);
            c.line(caret_x, y + t.px(9), caret_x, y + h - t.px(9), t.accent, 1);
        }
    }
    if let Some(sfx) = suffix {
        let ssize = t.px(12);
        let sty = c.vcenter_y(y, h, ssize, W_STRONG, false);
        let sw = c.measure(sfx, ssize, W_STRONG).cx;
        c.text(x + w - pad - sw, sty, sfx, t.ink3, ssize, W_STRONG);
    }
    if !disabled {
        if let Some(act) = action {
            app.push(ElemKind::Act(act), r, true, false);
        }
    }
    h
}

unsafe fn pt_m_dd(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    dd: PtDd,
    display: &str,
    open: bool,
) -> RECT {
    let h = t.px(33);
    let r = rc(x, y, w, h);
    let bd = if open { t.accent } else { t.line_strong };
    c.round_rect(&r, t.card, bd, t.px(6));
    if open {
        let ring = rc(x - 2, y - 2, w + 4, h + 4);
        c.round_stroke(&ring, t.accent_line, t.px(8), 2);
    }
    let pad = t.px(10);
    let size = t.px(14);
    let fit = pt_fit(c, display, size, W_BODY, false, (w - pad * 2 - t.px(18)).max(1));
    let ty = c.vcenter_y(y, h, size, W_BODY, false);
    c.text(x + pad, ty, &fit, t.ink, size, W_BODY);
    let asize = t.px(11);
    let aty = c.vcenter_y(y, h, asize, W_BODY, false);
    c.text_right(x + w - pad, aty, "▾", t.ink3, asize, W_BODY, false);
    app.push(ElemKind::Act(Action::PtDdOpen(dd)), r, true, false);
    r
}

unsafe fn pt_m_check(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    label: &str,
    checked: bool,
    enabled: bool,
    action: Action,
) -> i32 {
    let h = t.px(20);
    let r = rc(x, y, w, h);
    widgets::checkbox(c, t, x, y + (h - t.px(17)) / 2, if enabled { checked } else { false }, false);
    let size = t.px(13);
    let color = if enabled { t.ink } else { t.ink3 };
    let ty = c.vcenter_y(y, h, size, W_BODY, false);
    c.text(x + t.px(17) + t.px(8), ty, label, color, size, W_BODY);
    app.push(ElemKind::Act(action), r, enabled, false);
    h
}

unsafe fn pt_m_choice(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    style: InitStyle,
    selected: bool,
    title: &str,
    desc: &str,
    rec: bool,
) -> i32 {
    let pad = t.px(10);
    let tsize = t.px(13);
    let dsize = t.px(11);
    let dlh = t.px(15);
    let inner_w = (w - pad * 2).max(1);
    let lines = pt_wrap(c, desc, dsize, W_BODY, inner_w);
    let title_h = pt_line_h(c, tsize, W_STRONG);
    let h = t.px(9) * 2 + title_h + t.px(2) + lines.len() as i32 * dlh;
    let r = rc(x, y, w, h);
    let (bg, bd) = if selected {
        (t.accent_soft, t.accent)
    } else {
        (t.card, t.line_strong)
    };
    c.round_rect(&r, bg, bd, t.px(6));
    let radio_y = y + t.px(9) + (title_h - t.px(16)) / 2;
    widgets::radio(c, t, x + pad, radio_y, selected);
    let tx = x + pad + t.px(16) + t.px(6);
    let ty = y + t.px(9);
    c.text(tx, ty, title, t.ink, tsize, W_STRONG);
    if rec {
        let tw = c.measure(title, tsize, W_STRONG).cx;
        pt_chip(c, t, tx + tw + t.px(6), ty - t.px(1), "推荐", 4);
    }
    let mut dy = y + t.px(9) + title_h + t.px(2);
    for line in lines {
        c.text(x + pad, dy, &line, t.ink3, dsize, W_BODY);
        dy += dlh;
    }
    app.push(
        ElemKind::Act(Action::PtChoice(style)),
        r,
        true,
        false,
    );
    h
}

fn pt_dd_options(
    dd: PtDd,
    m: &PtModal,
    view: &PtView,
) -> (String, String, Vec<(String, String)>) {
    match dd {
        PtDd::Letter => {
            if m.op == PtOpKind::Create {
                let opts = create_letter_options(view, &m.draft);
                let selected = m.draft.letter.clone();
                let display = opts
                    .iter()
                    .find(|(v, _)| *v == selected)
                    .map(|(_, l)| l.clone())
                    .unwrap_or_else(|| {
                        opts.first()
                            .map(|(_, l)| l.clone())
                            .unwrap_or_else(|| "无可用驱动器号".to_string())
                    });
                (display, selected, opts)
            } else {
                let opts = letter_options(view);
                let selected = m.draft.letter.clone();
                let display = if opts.is_empty() {
                    "没有可用驱动器号".to_string()
                } else {
                    opts.iter()
                        .find(|(v, _)| *v == selected)
                        .map(|(_, l)| l.clone())
                        .unwrap_or_else(|| opts[0].1.clone())
                };
                (display, selected, opts)
            }
        }
        PtDd::Fs => {
            let opts: Vec<(String, String)> = PT_FS_LIST
                .iter()
                .map(|f| (f.label().to_string(), f.label().to_string()))
                .collect();
            let selected = m.draft.fs.label().to_string();
            (selected.clone(), selected, opts)
        }
        PtDd::Cluster => {
            let opts: Vec<(String, String)> = PT_CLUSTERS
                .iter()
                .enumerate()
                .map(|(i, (l, _))| (i.to_string(), l.to_string()))
                .collect();
            let selected = m.draft.cluster.to_string();
            (m.draft.cluster_label().to_string(), selected, opts)
        }
    }
}

// ---------------------------------------------------------------- 模态：一级 / 二级内容

type PtDdOpen = (PtDd, RECT, Vec<(String, String)>, String);

unsafe fn pt_m_dd_field(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    dd: PtDd,
    m: &PtModal,
    view: &PtView,
    open_dd: Option<PtDd>,
    open_info: &mut Option<PtDdOpen>,
) -> i32 {
    let (display, selected, opts) = pt_dd_options(dd, m, view);
    let is_open = open_dd == Some(dd);
    let r = pt_m_dd(app, c, t, x, y, w, dd, &display, is_open);
    if is_open {
        *open_info = Some((dd, r, opts, selected));
    }
    t.px(33)
}

unsafe fn pt_m_quick_compress(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    m: &PtModal,
) -> i32 {
    let mut cy = y;
    cy += pt_m_check(
        app,
        c,
        t,
        x,
        cy,
        w,
        "执行快速格式化",
        m.draft.quick,
        true,
        Action::PtToggle(PtCheck::Quick),
    );
    cy += t.px(10);
    let comp_enabled = m.compress_enabled();
    cy += pt_m_check(
        app,
        c,
        t,
        x,
        cy,
        w,
        "启用文件和文件夹压缩（仅 NTFS）",
        m.draft.compress && comp_enabled,
        comp_enabled,
        Action::PtToggle(PtCheck::Compress),
    );
    let (hint, err) = m.compress_hint();
    if !hint.is_empty() {
        cy += t.px(4);
        cy += pt_m_hint(c, t, x, cy, w, &hint, err);
    }
    cy - y
}

unsafe fn pt_modal_body_l1(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    view: &PtView,
    m: &PtModal,
    x: i32,
    y0: i32,
    w: i32,
    open_dd: Option<PtDd>,
) -> (i32, Option<PtDdOpen>) {
    let mut y = y0;
    let mut od: Option<PtDdOpen> = None;
    let d = &m.draft;
    let focus = app.pt_text_focus;
    let busy = app.pt_busy;

    match m.op {
        PtOpKind::Init => {
            let name = if m.target.disk_model.is_empty() {
                format!("磁盘 {}", m.target.disk_index)
            } else {
                m.target.disk_model.clone()
            };
            y += t.px(8);
            let wt = format!(
                "将初始化：{name}（{}）",
                fmt_size(m.target.disk_cap_mb)
            );
            let ws = "磁盘上的分区信息与全部数据将被清除，无法恢复。";
            y += pt_m_warnbar(c, t, x, y, w, &wt, ws);
            y += t.px(8);

            y += pt_m_label(c, t, x, y, "分区样式");
            let gap = t.px(10);
            let cw = (w - gap) / 2;
            let gpt_sel = d.style == InitStyle::Gpt;
            let rec_gpt = m.target.recommended_style == InitStyle::Gpt;
            let h1 = pt_m_choice(
                app,
                c,
                t,
                x,
                y,
                cw,
                InitStyle::Gpt,
                gpt_sel,
                "GPT",
                "UEFI 启动，支持大于 2 TB 的磁盘",
                rec_gpt,
            );
            let h2 = pt_m_choice(
                app,
                c,
                t,
                x + cw + gap,
                y,
                cw,
                InitStyle::Mbr,
                !gpt_sel,
                "MBR",
                "Legacy BIOS 兼容，最多 4 个主分区",
                !rec_gpt,
            );
            y += h1.max(h2);
            y += t.px(6);
            let hint = "推荐项按固件决定：UEFI → GPT，Legacy → MBR，未知 → GPT";
            y += pt_m_hint(c, t, x, y, w, hint, false);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「初始化」后还会进入二次确认，避免误操作。",
                false,
            );
        }
        PtOpKind::Create => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            y += t.px(8);
            let rows = vec![
                (
                    "位置",
                    format!("磁盘 {} · 未分配空间", m.target.disk_index),
                ),
                (
                    "可用容量",
                    format!("{}（{} MB）", fmt_size(p.mb), p.mb),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);

            y += pt_m_label(c, t, x, y, "简单卷大小（MB）");
            let (shint, serr) = m.size_hint();
            y += pt_m_input(
                app,
                c,
                t,
                x,
                y,
                w,
                &d.size_text,
                "",
                Some("MB"),
                true,
                focus == Some(PtTextField::Size),
                serr,
                false,
                Some(Action::PtFocus(PtTextField::Size)),
            );
            y += t.px(4);
            y += pt_m_hint(c, t, x, y, w, &shint, serr);
            y += t.px(12);

            y += pt_m_label(c, t, x, y, "驱动器号");
            y += pt_m_dd_field(
                app,
                c,
                t,
                x,
                y,
                w,
                PtDd::Letter,
                m,
                view,
                open_dd,
                &mut od,
            );
            y += t.px(4);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "不分配驱动器号时，可在创建后通过「添加驱动器号」分配",
                false,
            );
            y += t.px(12);

            let gap = t.px(10);
            let cw = (w - gap) / 2;
            let row_y = y;
            // 左：文件系统
            let mut ly = row_y;
            ly += pt_m_label(c, t, x, ly, "文件系统");
            ly += pt_m_dd_field(
                app,
                c,
                t,
                x,
                ly,
                cw,
                PtDd::Fs,
                m,
                view,
                open_dd,
                &mut od,
            );
            ly += t.px(4);
            ly += pt_m_hint(
                c,
                t,
                x,
                ly,
                cw,
                "FAT32 最大支持 32 GB（32768 MB）",
                false,
            );
            // 右：分配单元大小
            let rx = x + cw + gap;
            let mut ry = row_y;
            ry += pt_m_label(c, t, rx, ry, "分配单元大小");
            ry += pt_m_dd_field(
                app,
                c,
                t,
                rx,
                ry,
                cw,
                PtDd::Cluster,
                m,
                view,
                open_dd,
                &mut od,
            );
            ry += t.px(4);
            ry += pt_m_hint(c, t, rx, ry, cw, "默认按卷大小自动选择", false);
            y = ly.max(ry);
            y += t.px(12);

            y += pt_m_label(c, t, x, y, "卷标");
            let lv = m.label_validation();
            let lerr = lv.is_err();
            y += pt_m_input(
                app,
                c,
                t,
                x,
                y,
                w,
                &d.label,
                "可留空",
                None,
                false,
                focus == Some(PtTextField::Label),
                lerr,
                false,
                Some(Action::PtFocus(PtTextField::Label)),
            );
            y += t.px(4);
            let lhint = match lv {
                Err(e) => (e, true),
                Ok(_) => ("最长 32 个字符；留空时卷标为空".to_string(), false),
            };
            y += pt_m_hint(c, t, x, y, w, &lhint.0, lhint.1);
            y += t.px(12);

            y += pt_m_quick_compress(app, c, t, x, y, w, m);
            y += t.px(12);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「创建」后还会进入二次确认，可核对设置，避免误操作。",
                false,
            );
        }
        PtOpKind::Format => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let tn = m.target.target_name();
            y += t.px(8);
            let wt = format!("将格式化：{tn}");
            let ws = format!(
                "此分区上的全部数据（约 {}）将被清除，无法恢复。",
                fmt_size(p.used_mb)
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);

            y += pt_m_label(c, t, x, y, "卷标");
            let lv = m.label_validation();
            let lerr = lv.is_err();
            y += pt_m_input(
                app,
                c,
                t,
                x,
                y,
                w,
                &d.label,
                "可留空",
                None,
                false,
                focus == Some(PtTextField::Label),
                lerr,
                false,
                Some(Action::PtFocus(PtTextField::Label)),
            );
            y += t.px(4);
            let lhint = match lv {
                Err(e) => (e, true),
                Ok(_) => ("最长 32 个字符；留空时卷标为空".to_string(), false),
            };
            y += pt_m_hint(c, t, x, y, w, &lhint.0, lhint.1);
            y += t.px(12);

            let gap = t.px(10);
            let cw = (w - gap) / 2;
            let row_y = y;
            let mut ly = row_y;
            ly += pt_m_label(c, t, x, ly, "文件系统");
            ly += pt_m_dd_field(
                app,
                c,
                t,
                x,
                ly,
                cw,
                PtDd::Fs,
                m,
                view,
                open_dd,
                &mut od,
            );
            ly += t.px(4);
            let (fh, ferr) = m.format_fs_hint();
            ly += pt_m_hint(c, t, x, ly, cw, &fh, ferr);
            let rx = x + cw + gap;
            let mut ry = row_y;
            ry += pt_m_label(c, t, rx, ry, "分配单元大小");
            ry += pt_m_dd_field(
                app,
                c,
                t,
                rx,
                ry,
                cw,
                PtDd::Cluster,
                m,
                view,
                open_dd,
                &mut od,
            );
            ry += t.px(4);
            ry += pt_m_hint(c, t, rx, ry, cw, "默认按卷大小自动选择", false);
            y = ly.max(ry);
            y += t.px(12);

            y += pt_m_quick_compress(app, c, t, x, y, w, m);
            y += t.px(12);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「格式化」后还会进入二次确认，避免误操作。",
                false,
            );
        }
        PtOpKind::Delete => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let tn = m.target.target_name();
            y += t.px(8);
            let wt = format!("将删除：{tn}");
            let ws = format!(
                "约 {} 数据将无法恢复；删除后该空间变为未分配。",
                fmt_size(p.used_mb)
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);
            let rows = vec![
                ("容量", fmt_size(p.mb)),
                ("已用空间", format!("约 {}", fmt_size(p.used_mb))),
                ("文件系统", p.fs.clone()),
                (
                    "位置",
                    format!("磁盘 {} · 第 {} 分区", m.target.disk_index, p.number),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「删除卷」后还会进入二次确认，避免误操作。",
                false,
            );
        }
        PtOpKind::Extend => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let tn = m.target.target_name();
            let sub = format!(
                "选择要扩展到 {tn} 的空间量。空间只能来自紧邻其后的未分配空间。"
            );
            y += pt_m_sub(c, t, x, y, w, &sub);
            y += t.px(8);
            let rows = vec![
                (
                    "当前容量",
                    format!("{}（{} MB）", fmt_size(p.mb), p.mb),
                ),
                (
                    "最大可用空间量",
                    format!("{} MB", m.extend_max_mb()),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);

            y += pt_m_label(c, t, x, y, "选择空间量（MB）");
            let (shint, serr) = m.size_hint();
            y += pt_m_input(
                app,
                c,
                t,
                x,
                y,
                w,
                &d.size_text,
                "",
                Some("MB"),
                true,
                focus == Some(PtTextField::Size),
                serr,
                false,
                Some(Action::PtFocus(PtTextField::Size)),
            );
            y += t.px(4);
            y += pt_m_hint(c, t, x, y, w, &shint, serr);
            y += t.px(12);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「扩展」后还会进入二次确认，可核对容量，避免误操作。",
                false,
            );
        }
        PtOpKind::Shrink => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let tn = m.target.target_name();
            let sub = format!(
                "输入要从 {tn} 压缩的空间量（MB）。压缩后会在卷末尾生成未分配空间。"
            );
            y += pt_m_sub(c, t, x, y, w, &sub);
            y += t.px(8);
            let rows = vec![
                (
                    "压缩前总计大小",
                    format!("{}（{} MB）", fmt_size(p.mb), p.mb),
                ),
                (
                    "可用压缩空间大小",
                    format!("{} MB", m.shrink_max),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);

            y += pt_m_label(c, t, x, y, "输入压缩空间量（MB）");
            let (shint, serr) = m.size_hint();
            y += pt_m_input(
                app,
                c,
                t,
                x,
                y,
                w,
                &d.size_text,
                "",
                Some("MB"),
                true,
                focus == Some(PtTextField::Size) && !m.shrink_querying,
                serr && !m.shrink_querying,
                m.shrink_querying,
                Some(Action::PtFocus(PtTextField::Size)),
            );
            y += t.px(4);
            y += pt_m_hint(c, t, x, y, w, &shint, serr && !m.shrink_querying);
            y += t.px(6);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "若卷上有不可移动的系统文件，实际可压缩空间可能小于上限。",
                false,
            );
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "点击「压缩」后还会进入二次确认，可核对容量，避免误操作。",
                false,
            );
        }
        PtOpKind::Letter => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let has_letter = p.letter.is_some();
            y += t.px(8);
            let vol_txt = if let Some(c) = p.letter {
                if p.label.is_empty() {
                    format!("{c}:")
                } else {
                    format!("{c}:（{}）", p.label)
                }
            } else if p.label.is_empty() {
                "本地磁盘".to_string()
            } else {
                p.label.clone()
            };
            let rows = vec![("卷", vol_txt)];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);

            y += pt_m_label(
                c,
                t,
                x,
                y,
                if has_letter {
                    "更改为以下驱动器号"
                } else {
                    "分配以下驱动器号"
                },
            );
            y += pt_m_dd_field(
                app,
                c,
                t,
                x,
                y,
                w,
                PtDd::Letter,
                m,
                view,
                open_dd,
                &mut od,
            );
            y += t.px(4);
            let (lh, lerr) = m.letter_hint(view);
            y += pt_m_hint(c, t, x, y, w, &lh, lerr);
            y += t.px(10);
            let using = if let Some(c) = p.letter {
                format!("{c}:")
            } else {
                "该卷".to_string()
            };
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                &format!("正在使用 {using} 的程序可能暂时无法访问该卷，部分程序需要重启。"),
                false,
            );
            y += t.px(6);
            let action_txt = if has_letter { "更改" } else { "添加" };
            let tail = if has_letter {
                format!(
                    "点击「{action_txt}」后还会进入二次确认；删除驱动器号也会再次确认。"
                )
            } else {
                format!("点击「{action_txt}」后还会进入二次确认。")
            };
            y += pt_m_hint(c, t, x, y, w, &tail, false);
            if has_letter {
                y += t.px(14);
                c.line(x, y, x + w, y, t.line, 1);
                y += t.px(12);
                pt_button(
                    app,
                    c,
                    t,
                    x,
                    y,
                    Some(w),
                    t.px(33),
                    "删除驱动器号…",
                    3,
                    !busy,
                    Action::PtUnletterOpen,
                    false,
                );
                y += t.px(33);
                y += t.px(6);
                y += pt_m_hint(
                    c,
                    t,
                    x,
                    y,
                    w,
                    "删除后该卷仍保留，但不再分配驱动器号。",
                    false,
                );
            }
        }
        PtOpKind::Unletter => {
            let Some(p) = m.target.part_ref() else {
                return (y, od);
            };
            let letter = p.letter.unwrap_or('?');
            let vn = if p.label.is_empty() {
                format!("{letter}:")
            } else {
                format!("{letter}:（{}）", p.label)
            };
            y += t.px(8);
            let wt = format!("将删除驱动器号：{vn}");
            let ws = format!(
                "依赖 {letter}: 的程序可能无法访问该卷；卷上的数据不会被删除。"
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);
            let rows = vec![
                ("容量", fmt_size(p.mb)),
                ("文件系统", p.fs.clone()),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "删除后可在此卷上使用「添加驱动器号」重新分配；点击「删除」后还会进入二次确认。",
                false,
            );
        }
    }
    (y, od)
}

unsafe fn pt_modal_body_l2(
    c: &Canvas,
    t: &Theme,
    m: &PtModal,
    x: i32,
    y0: i32,
    w: i32,
) -> i32 {
    let mut y = y0;
    let d = &m.draft;
    let p = m.target.part_ref();
    match m.op {
        PtOpKind::Create => {
            if p.is_none() {
                return y;
            }
            let sub = format!(
                "确认以下设置后，将在磁盘 {} 的未分配空间上创建新卷。",
                m.target.disk_index
            );
            y += pt_m_sub(c, t, x, y, w, &sub);
            y += t.px(8);
            let letter_disp = match d.letter.as_str() {
                "none" => "不分配".to_string(),
                "auto" => d
                    .auto_letter
                    .map(|c| format!("自动分配（{c}:）"))
                    .unwrap_or_else(|| "不分配（无可用盘符）".to_string()),
                _ => d.letter.clone(),
            };
            let compress_disp = if d.fs == FsKind::Ntfs {
                if d.compress { "启用" } else { "不启用" }
            } else {
                "不适用"
            };
            let label_disp = if d.label.is_empty() {
                "（空）".to_string()
            } else {
                d.label.clone()
            };
            let rows = vec![
                (
                    "位置",
                    format!("磁盘 {} · 未分配空间", m.target.disk_index),
                ),
                ("大小", format!("{} MB（{}）", d.mb, fmt_size(d.mb))),
                ("驱动器号", letter_disp),
                ("文件系统", d.fs.label().to_string()),
                ("分配单元大小", d.cluster_label().to_string()),
                ("卷标", label_disp),
                (
                    "格式化方式",
                    if d.quick { "快速格式化" } else { "完整格式化" }.to_string(),
                ),
                ("启用压缩", compress_disp.to_string()),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);
            y += pt_lockbox(
                c,
                t,
                x,
                y,
                w,
                PtLockKind::Info,
                "不会影响同盘其他分区",
                "创建后可在分区列表中继续管理；剩余空间会保留为未分配。",
            );
        }
        PtOpKind::Format => {
            let Some(p) = p else { return y };
            let tn = m.target.target_name();
            y += t.px(8);
            let wt = format!("将永久清除：{tn}");
            let ws = format!(
                "此分区上的全部数据（约 {}）将被清除且无法恢复，操作不可撤销。",
                fmt_size(p.used_mb)
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);
            let label_disp = if d.label.is_empty() {
                "（空）".to_string()
            } else {
                d.label.clone()
            };
            let compress_disp = if d.fs == FsKind::Ntfs {
                if d.compress { "启用" } else { "不启用" }
            } else {
                "不适用"
            };
            let rows = vec![
                ("目标", tn),
                ("容量", fmt_size(p.mb)),
                ("新卷标", label_disp),
                ("文件系统", d.fs.label().to_string()),
                ("分配单元大小", d.cluster_label().to_string()),
                (
                    "格式化方式",
                    if d.quick { "快速格式化" } else { "完整格式化" }.to_string(),
                ),
                ("启用压缩", compress_disp.to_string()),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "确认后将立即开始格式化；如需调整选项，请点「返回修改」。",
                false,
            );
        }
        PtOpKind::Delete => {
            let Some(p) = p else { return y };
            let tn = m.target.target_name();
            y += t.px(8);
            let wt = format!("将永久删除：{tn}");
            let ws = format!(
                "约 {} 数据将被清除且无法恢复；删除后该空间变为未分配。",
                fmt_size(p.used_mb)
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);
            let rows = vec![
                ("目标", tn),
                ("容量", fmt_size(p.mb)),
                ("已用空间", format!("约 {}", fmt_size(p.used_mb))),
                ("文件系统", p.fs.clone()),
                (
                    "位置",
                    format!("磁盘 {} · 第 {} 分区", m.target.disk_index, p.number),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "确认后将立即删除该卷；如需重新考虑，请点「返回修改」。",
                false,
            );
        }
        PtOpKind::Init => {
            let name = if m.target.disk_model.is_empty() {
                format!("磁盘 {}", m.target.disk_index)
            } else {
                m.target.disk_model.clone()
            };
            let style = match d.style {
                InitStyle::Gpt => "GPT",
                InitStyle::Mbr => "MBR",
            };
            y += t.px(8);
            let wt = format!(
                "将永久清除：{name}（{}）",
                fmt_size(m.target.disk_cap_mb)
            );
            let ws = "磁盘上的分区信息与全部数据将被清除且无法恢复，操作不可撤销。";
            y += pt_m_warnbar(c, t, x, y, w, &wt, ws);
            y += t.px(8);
            let model = if m.target.disk_model.is_empty() {
                "—".to_string()
            } else {
                m.target.disk_model.clone()
            };
            let rows = vec![
                ("磁盘", name),
                ("型号", model),
                ("容量", fmt_size(m.target.disk_cap_mb)),
                ("分区样式", style.to_string()),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                &format!(
                    "确认后将立即写入 {style} 分区表并初始化为未分配空间；如需更改分区样式，请点「返回修改」。"
                ),
                false,
            );
        }
        PtOpKind::Extend => {
            let Some(p) = p else { return y };
            let tn = m.target.target_name();
            let sub = format!("确认后，{tn} 将并入右侧相邻的未分配空间。");
            y += pt_m_sub(c, t, x, y, w, &sub);
            y += t.px(8);
            let max = m.extend_max_mb();
            let after = p.mb.saturating_add(d.mb);
            let remain = max.saturating_sub(d.mb);
            let rows = vec![
                ("目标", tn),
                (
                    "当前容量",
                    format!("{} MB（{}）", p.mb, fmt_size(p.mb)),
                ),
                ("扩展量", format!("{} MB", d.mb)),
                (
                    "扩展后容量",
                    format!("{after} MB（{}）", fmt_size(after)),
                ),
                (
                    "未分配空间剩余",
                    format!("{remain} MB（{}）", fmt_size(remain)),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);
            y += pt_lockbox(
                c,
                t,
                x,
                y,
                w,
                PtLockKind::Info,
                "不会删除卷内数据",
                "扩展仅使用紧邻其后的未分配空间；如需调整大小，请点「返回修改」。",
            );
        }
        PtOpKind::Shrink => {
            let Some(p) = p else { return y };
            let tn = m.target.target_name();
            let sub = format!("确认后将从 {tn} 末尾划出未分配空间。");
            y += pt_m_sub(c, t, x, y, w, &sub);
            y += t.px(8);
            let after = p.mb.saturating_sub(d.mb);
            let rows = vec![
                ("目标", tn),
                (
                    "压缩前总计大小",
                    format!("{} MB（{}）", p.mb, fmt_size(p.mb)),
                ),
                ("压缩量", format!("{} MB", d.mb)),
                (
                    "压缩后总计大小",
                    format!("{after} MB（{}）", fmt_size(after)),
                ),
                (
                    "新增未分配空间",
                    format!("{} MB（{}）", d.mb, fmt_size(d.mb)),
                ),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);
            y += pt_lockbox(
                c,
                t,
                x,
                y,
                w,
                PtLockKind::Info,
                "卷内现有文件不会被删除",
                "压缩完成后会在卷末尾生成未分配空间；如需调整大小，请点「返回修改」。",
            );
        }
        PtOpKind::Letter => {
            let Some(p) = p else { return y };
            let has_letter = p.letter.is_some();
            let sub = if has_letter {
                "确认后该卷将使用新的驱动器号。"
            } else {
                "确认后将为该卷分配驱动器号。"
            };
            y += pt_m_sub(c, t, x, y, w, sub);
            y += t.px(8);
            let vol_txt = if let Some(c) = p.letter {
                if !p.label.is_empty() {
                    format!("{c}:（{}）", p.label)
                } else {
                    format!("{c}:（{}）", p.fs)
                }
            } else if p.label.is_empty() {
                format!("本地磁盘（{}）", p.fs)
            } else {
                format!("{}（{}）", p.label, p.fs)
            };
            let cur = p
                .letter
                .map(|c| format!("{c}:"))
                .unwrap_or_else(|| "无".to_string());
            let rows = vec![
                ("卷", vol_txt),
                ("当前驱动器号", cur),
                ("新驱动器号", format!("{}:", d.letter)),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(8);
            let title = if has_letter {
                format!("正在使用 {}: 的程序可能需要重启", p.letter.unwrap_or('?'))
            } else {
                "分配后可像普通磁盘一样访问该卷".to_string()
            };
            y += pt_lockbox(
                c,
                t,
                x,
                y,
                w,
                PtLockKind::Info,
                &title,
                "如需更换驱动器号，请点「返回修改」。",
            );
        }
        PtOpKind::Unletter => {
            let Some(p) = p else { return y };
            let letter = p.letter.unwrap_or('?');
            let vn = if p.label.is_empty() {
                format!("{letter}:")
            } else {
                format!("{letter}:（{}）", p.label)
            };
            y += t.px(8);
            let wt = format!("将移除驱动器号：{vn}");
            let ws = format!(
                "依赖 {letter}: 的程序可能无法访问该卷；卷上的数据不会被删除。"
            );
            y += pt_m_warnbar(c, t, x, y, w, &wt, &ws);
            y += t.px(8);
            let vol = if !p.label.is_empty() {
                p.label.clone()
            } else {
                format!("{letter}:")
            };
            let rows = vec![
                ("卷", vol),
                ("当前驱动器号", format!("{letter}:")),
                ("容量", fmt_size(p.mb)),
                ("文件系统", p.fs.clone()),
            ];
            y += pt_m_kv(c, t, x, y, w, &rows);
            y += t.px(10);
            y += pt_m_hint(
                c,
                t,
                x,
                y,
                w,
                "确认后将立即移除驱动器号，之后可在此卷上使用「添加驱动器号」重新分配；如需保留，请点「返回修改」。",
                false,
            );
        }
    }
    y
}

// ---------------------------------------------------------------- 模态：标题 / 面板 / 下拉 / 入口

fn pt_modal_title(m: &PtModal) -> String {
    let has_letter = m.target.part_ref().and_then(|p| p.letter).is_some();
    if m.level == 1 {
        match m.op {
            PtOpKind::Init => "初始化磁盘".to_string(),
            PtOpKind::Create => "新建简单卷".to_string(),
            PtOpKind::Format => "格式化卷".to_string(),
            PtOpKind::Delete => "删除卷".to_string(),
            PtOpKind::Extend => "扩展卷".to_string(),
            PtOpKind::Shrink => "压缩卷".to_string(),
            PtOpKind::Letter => {
                if has_letter {
                    "更改驱动器号和路径".to_string()
                } else {
                    "添加驱动器号".to_string()
                }
            }
            PtOpKind::Unletter => "删除驱动器号".to_string(),
        }
    } else {
        match m.op {
            PtOpKind::Init => "再次确认初始化磁盘".to_string(),
            PtOpKind::Create => "再次确认新建简单卷".to_string(),
            PtOpKind::Format => "再次确认格式化".to_string(),
            PtOpKind::Delete => "再次确认删除卷".to_string(),
            PtOpKind::Extend => "再次确认扩展卷".to_string(),
            PtOpKind::Shrink => "再次确认压缩卷".to_string(),
            PtOpKind::Letter => {
                if has_letter {
                    "再次确认更改驱动器号".to_string()
                } else {
                    "再次确认添加驱动器号".to_string()
                }
            }
            PtOpKind::Unletter => "再次确认删除驱动器号".to_string(),
        }
    }
}

fn pt_primary_label(m: &PtModal) -> String {
    let has_letter = m.target.part_ref().and_then(|p| p.letter).is_some();
    if m.level == 1 {
        match m.op {
            PtOpKind::Init => "初始化".to_string(),
            PtOpKind::Create => "创建".to_string(),
            PtOpKind::Format => "格式化".to_string(),
            PtOpKind::Delete => "删除卷".to_string(),
            PtOpKind::Extend => "扩展".to_string(),
            PtOpKind::Shrink => "压缩".to_string(),
            PtOpKind::Letter => {
                if has_letter { "更改" } else { "添加" }.to_string()
            }
            PtOpKind::Unletter => "删除".to_string(),
        }
    } else {
        match m.op {
            PtOpKind::Init => "确认初始化".to_string(),
            PtOpKind::Create => "确认创建".to_string(),
            PtOpKind::Format => "确认格式化".to_string(),
            PtOpKind::Delete => "确认删除".to_string(),
            PtOpKind::Extend => "确认扩展".to_string(),
            PtOpKind::Shrink => "确认压缩".to_string(),
            PtOpKind::Letter => {
                if has_letter {
                    "确认更改"
                } else {
                    "确认添加"
                }
                .to_string()
            }
            PtOpKind::Unletter => "确认删除".to_string(),
        }
    }
}

unsafe fn pt_dd_overlay(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    dd: PtDd,
    boxr: RECT,
    opts: &[(String, String)],
    selected: &str,
    area: RECT,
) {
    if opts.is_empty() {
        app.pt_dd_scroll_max = 0;
        app.pt_modal_dd_scroll = 0;
        return;
    }
    let n = opts.len();
    // 选项 ≤24 项直接展开；超过 24 项固定 5 行内滚。
    let visible_rows = if n > 24 { 5 } else { n };
    let max_scroll = n.saturating_sub(visible_rows);
    let scroll = app.pt_modal_dd_scroll.min(max_scroll);
    app.pt_modal_dd_scroll = scroll;
    app.pt_dd_scroll_max = max_scroll;

    let box_w = boxr.right - boxr.left;
    let pad = t.px(4);
    let row_h = t.px(30);
    let panel_h = pad * 2 + visible_rows as i32 * row_h;
    let mut py = boxr.bottom + t.px(4);
    if py + panel_h > area.bottom - t.px(8) {
        let up = boxr.top - t.px(4) - panel_h;
        if up >= area.top + t.px(8) {
            py = up;
        } else {
            py = (area.bottom - t.px(8) - panel_h).max(area.top + t.px(8));
        }
    }
    let panel = rc(boxr.left, py, box_w, panel_h);
    app.pt_modal_dd_rect = Some(panel);
    c.round_rect_alpha(
        &rc(panel.left, panel.top + 3, box_w, panel_h),
        rgb(0, 0, 0),
        t.px(8),
        26,
    );
    c.round_rect(&panel, t.card, t.line_strong, t.px(6));

    let grow = (box_w - pad * 2 - 1).max(1);
    let list_clip = rc(panel.left + 1, panel.top + pad, grow, visible_rows as i32 * row_h);
    let clip = c.clip(&list_clip);
    let has_scroll = max_scroll > 0;
    let row_w = (grow - 1 - if has_scroll { t.px(7) } else { 0 }).max(1);
    for (row, idx) in (scroll..scroll + visible_rows).enumerate() {
        let Some((val, label)) = opts.get(idx) else {
            break;
        };
        let cx = panel.left + pad;
        let cy = panel.top + pad + row as i32 * row_h;
        let r = rc(cx + 1, cy + 1, row_w, row_h - 2);
        let id = app.elems.len();
        let hover = app.hover == Some(id);
        let is_sel = val.as_str() == selected;
        if is_sel {
            c.round_rect(&r, t.accent_soft, t.accent_soft, t.px(4));
        } else if hover {
            c.round_rect(&r, t.bg, t.bg, t.px(4));
        }
        let size = t.px(13);
        let color = if is_sel { t.accent } else { t.ink };
        let weight = if is_sel { W_STRONG } else { W_BODY };
        c.text_ellipsis(
            &rc(
                r.left + t.px(7),
                r.top,
                r.right - r.left - t.px(14),
                r.bottom - r.top,
            ),
            label,
            color,
            size,
            weight,
            false,
        );
        app.push(ElemKind::Act(Action::PtDdPick(dd, idx)), r, true, false);
    }
    c.restore_clip(clip);

    if has_scroll {
        let track_w = t.px(3);
        let track_x = panel.right - pad - track_w;
        let track_y = panel.top + pad + t.px(2);
        let track_h = (visible_rows as i32 * row_h - t.px(4)).max(1);
        let min_thumb = t.px(12).min(track_h);
        let thumb_h = (((track_h as f32) * visible_rows as f32 / n as f32).round() as i32)
            .clamp(min_thumb, track_h);
        let span = (track_h - thumb_h).max(0);
        let thumb_y = track_y
            + if max_scroll > 0 {
                (span as f32 * scroll as f32 / max_scroll as f32).round() as i32
            } else {
                0
            };
        c.round_rect(&rc(track_x, track_y, track_w, track_h), t.bg, t.bg, t.px(2));
        c.round_rect(
            &rc(track_x, thumb_y, track_w, thumb_h),
            t.line_strong,
            t.line_strong,
            t.px(2),
        );
    }
}

pub(crate) unsafe fn pt_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    if app.page != PAGE_TOOLBOX || app.pt_modal.is_none() {
        return;
    }
    let Some(view) = app.pt_view.clone() else {
        return;
    };
    let Some(m) = app.pt_modal.clone() else {
        return;
    };
    let old_org = c.set_origin(0, 0);
    let area_r = *area;
    let area_w = area_r.right - area_r.left;
    let area_h = area_r.bottom - area_r.top;
    let danger = m.op.is_danger();
    let mut panel_w = t.px(if danger { 430 } else { 420 });
    panel_w = panel_w.min(area_w - t.px(32)).max(t.px(240));
    let max_h = (area_h - t.px(32)).min(t.px(600)).max(t.px(160));
    let pad_x = t.px(20);
    let title_size = t.px(15);
    let title_h = pt_line_h(c, title_size, W_TITLE);
    let content_w = panel_w - pad_x * 2;

    // 先按最终宽度做一次离屏排版测量（裁剪到 1×1，不产生可见绘制），
    // 让面板高度贴合内容，内容超过上限时再启用内部滚动。
    let probe_clip = c.clip(&rc(0, 0, 1, 1));
    let probe_elems = app.elems.len();
    let measured_end = if m.level == 1 {
        pt_modal_body_l1(app, c, t, &view, &m, 0, 0, content_w, app.pt_modal_dd).0
    } else {
        pt_modal_body_l2(c, t, &m, 0, 0, content_w)
    };
    app.elems.truncate(probe_elems);
    c.restore_clip(probe_clip);
    let need_h = t.px(18)
        + title_h
        + t.px(6)
        + measured_end.max(0)
        + t.px(12)
        + t.px(33)
        + t.px(16);
    let panel_h = need_h.min(max_h).max(t.px(160));
    let px = area_r.left + (area_w - panel_w) / 2;
    let py = area_r.top + (area_h - panel_h) / 2;
    let panel = rc(px, py, panel_w, panel_h);

    // 模态底片：吞掉点在下方的底层内容（后画的弹窗控件优先命中）。
    // 焦点范围起点必须放在遮罩之后，否则 Tab 首焦点会落到整窗 Blank 上。
    app.push(ElemKind::Blank, area_r, true, false);
    app.pt_modal_elem_start = Some(app.elems.len());
    c.fill_alpha(&area_r, rgb(0x0B, 0x0D, 0x12), 128);
    c.round_rect_alpha(
        &rc(panel.left, panel.top + t.px(5), panel_w, panel_h),
        rgb(0, 0, 0),
        t.px(12),
        36,
    );
    c.round_rect(&panel, t.card, t.line, t.px(8));
    app.pt_modal_rect = Some(panel);

    let title = pt_modal_title(&m);
    let title_y = panel.top + t.px(18);
    let mut title_x = panel.left + pad_x;
    if danger {
        c.text(title_x, title_y, "⚠", t.danger, t.px(16), W_STRONG);
        title_x += t.px(22);
    }
    c.text_ellipsis(
        &rc(title_x, title_y, panel.right - pad_x - title_x, title_h + 2),
        &title,
        t.ink,
        title_size,
        W_TITLE,
        false,
    );

    let body_top = title_y + title_h + t.px(6);
    let foot_y = panel.bottom - t.px(16) - t.px(33);
    let body_bottom = foot_y - t.px(12);
    let body_h = (body_bottom - body_top).max(1);
    app.pt_modal_scroll_rect = Some(rc(panel.left, body_top, panel_w, body_h));

    let content_x = panel.left + pad_x;
    let scroll = m.scroll.max(0);
    let body_start = body_top - scroll;
    let clip_rc = rc(panel.left + 1, body_top, panel_w - 2, body_h);
    let clip = c.clip(&clip_rc);
    let body_elem_start = app.elems.len();

    let (end_y, dd_open) = if m.level == 1 {
        pt_modal_body_l1(
            app,
            c,
            t,
            &view,
            &m,
            content_x,
            body_start,
            content_w,
            app.pt_modal_dd,
        )
    } else {
        (
            pt_modal_body_l2(c, t, &m, content_x, body_start, content_w),
            None,
        )
    };
    c.restore_clip(clip);
    // 内滚内容区：命中区裁到可视窗口内，避免滚出窗口的控件仍被点到。
    let body_elem_end = app.elems.len();
    for e in &mut app.elems[body_elem_start..body_elem_end] {
        let r = e.rc;
        let il = r.left.max(clip_rc.left);
        let it = r.top.max(clip_rc.top);
        let ir = r.right.min(clip_rc.right);
        let ib = r.bottom.min(clip_rc.bottom);
        if ir > il && ib > it {
            e.rc = rc(il, it, ir - il, ib - it);
        } else {
            e.enabled = false;
        }
    }

    let content_h = (end_y - body_start).max(0);
    let max_scroll = (content_h - body_h).max(0);
    let new_scroll = scroll.clamp(0, max_scroll);
    if let Some(mm) = app.pt_modal.as_mut() {
        mm.max_scroll = max_scroll;
        mm.scroll = new_scroll;
    }

    // 底部按钮（固定，不随内容滚动）
    let cancel_label = if m.level == 1 { "取消" } else { "返回修改" };
    let primary_label = pt_primary_label(&m);
    let btn_size = t.px(13);
    let p_w = c.measure(&primary_label, btn_size, W_STRONG).cx + t.px(17) * 2;
    let c_w = c.measure(cancel_label, btn_size, W_STRONG).cx + t.px(17) * 2;
    let p_x = panel.right - pad_x - p_w;
    let c_x = p_x - t.px(8) - c_w;
    let cancel_action = if m.level == 1 {
        Action::PtCloseModal
    } else {
        Action::PtModalBack
    };
    pt_button(
        app,
        c,
        t,
        c_x,
        foot_y,
        Some(c_w),
        t.px(33),
        cancel_label,
        0,
        !app.pt_busy,
        cancel_action,
        false,
    );
    let primary_action = if m.level == 1 {
        Action::PtConfirm
    } else {
        Action::PtRun
    };
    let primary_enabled = m.primary_enabled(&view) && !app.pt_busy;
    pt_button(
        app,
        c,
        t,
        p_x,
        foot_y,
        Some(p_w),
        t.px(33),
        &primary_label,
        if danger { 2 } else { 1 },
        primary_enabled,
        primary_action,
        false,
    );

    match dd_open {
        Some((dd, boxr, opts, selected)) => {
            pt_dd_overlay(app, c, t, dd, boxr, &opts, &selected, area_r);
        }
        None => {
            app.pt_modal_dd_scroll = 0;
            app.pt_dd_scroll_max = 0;
        }
    }

    c.set_origin(old_org.x, old_org.y);
}

// ---------------------------------------------------------------- 入口

pub(crate) unsafe fn toolbox(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    if app.bl.open {
        bitlocker_page(app, c, t, w)
    } else if app.pt_sub {
        toolbox_partition_page(app, c, t, w)
    } else {
        toolbox_home(app, c, t, w)
    }
}
