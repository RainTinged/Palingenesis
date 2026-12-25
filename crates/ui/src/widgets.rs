//! 控件层：按 docs/design/CONTROL-SPEC.md 实现。
//! 绘制全部走 Canvas（tiny-skia 抗锯齿）；仅带阴影容器用烘焙 9-slice 位图。

use windows::Win32::Foundation::RECT;

use crate::canvas::Canvas;
use crate::icons::{state_icon, StateIcon};
use crate::sprites::SpriteId;
use crate::theme::{brighten, Theme, W_BODY, W_STRONG};

#[derive(Clone, Copy, PartialEq)]
pub enum BtnVariant {
    Primary,
    Ghost,
    Danger,
    /// 软底强调（浅蓝底 + 强调字，hover 转实心）——用于「继续」这类次级主动作
    Soft,
}

#[derive(Clone, Copy)]
pub struct BtnState {
    pub hovered: bool,
    pub pressed: bool,
    pub enabled: bool,
}

impl Default for BtnState {
    /// `BtnState::default()` 是「普通可用按钮」。派生 Default 会把 enabled 设为 false，
    /// 任何 `..Default::default()` 的调用点都会在无提示的情况下画出禁用态/不可点。
    fn default() -> Self {
        Self {
            hovered: false,
            pressed: false,
            enabled: true,
        }
    }
}

/// Button（CONTROL-SPEC §1）：高 33 · 圆角 6 · 文字 14/600 居中。
pub unsafe fn button(
    c: &Canvas,
    t: &Theme,
    rc: &RECT,
    label: &str,
    variant: BtnVariant,
    st: BtnState,
) {
    let (fill, border, text_color) = if !st.enabled {
        (t.line, t.line, t.ink3)
    } else {
        match variant {
            BtnVariant::Primary | BtnVariant::Danger => {
                let base = if variant == BtnVariant::Primary {
                    t.accent
                } else {
                    t.danger
                };
                let f = if st.pressed {
                    brighten(base, 0.94)
                } else if st.hovered {
                    brighten(base, 1.08)
                } else {
                    base
                };
                let fg = if variant == BtnVariant::Danger {
                    t.danger_ink
                } else {
                    t.accent_ink
                };
                (f, f, fg)
            }
            BtnVariant::Ghost => {
                let f = if st.pressed { t.bg } else { t.card };
                let b = if st.hovered || st.pressed {
                    t.ink3
                } else {
                    t.line_strong
                };
                (f, b, t.ink)
            }
            BtnVariant::Soft => {
                if st.hovered || st.pressed {
                    (t.accent, t.accent, t.accent_ink)
                } else {
                    (t.accent_soft, t.accent_soft, t.accent)
                }
            }
        }
    };
    c.round_rect(rc, fill, border, t.radius_md);
    let sz = c.measure(label, t.font_body, W_STRONG);
    let x = rc.left + (rc.right - rc.left - sz.cx) / 2;
    let y = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
    c.text(x, y, label, text_color, t.font_body, W_STRONG);
}

/// Card（CONTROL-SPEC §3）：圆角 8 + shadow-1（烘焙 9-slice）。
pub unsafe fn card(c: &Canvas, t: &Theme, rc: &RECT, title: &str, subtitle: &str) {
    c.sprite(SpriteId::Card, rc);
    let pad = t.sp4;
    c.text(
        rc.left + pad,
        rc.top + pad,
        title,
        t.ink,
        t.font_strong,
        W_STRONG,
    );
    let sz = c.measure(title, t.font_strong, W_STRONG);
    c.text(
        rc.left + pad,
        rc.top + pad + sz.cy + t.sp2,
        subtitle,
        t.ink2,
        t.font_caption,
        W_BODY,
    );
}

#[derive(Clone, Copy, PartialEq)]
pub enum BadgeKind {
    Good,
    Bad,
    Warn,
    Neutral,
    Accent,
}

impl BadgeKind {
    fn colors(self, t: &Theme) -> (u32, u32, u32) {
        match self {
            BadgeKind::Good => (t.ok_soft, t.ok, t.ok_soft),
            BadgeKind::Bad => (t.danger_soft, t.danger, t.danger_soft),
            BadgeKind::Warn => (t.warn_soft, t.warn, t.warn_soft),
            BadgeKind::Neutral => (t.bg, t.ink2, t.line),
            BadgeKind::Accent => (t.accent_soft, t.accent, t.accent_line),
        }
    }
}

/// Badge：12/600 · 圆角 4 · 内边距 1×7。
pub unsafe fn badge(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str, kind: BadgeKind) -> i32 {
    let (bg, fg, border) = kind.colors(t);
    let sz = c.measure(label, t.font_mini, W_STRONG);
    let w = sz.cx + 14;
    let h = sz.cy + 4;
    let rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    c.round_rect(&rc, bg, border, t.radius_sm);
    c.text(x + 7, y + 2, label, fg, t.font_mini, W_STRONG);
    w
}

pub unsafe fn badge_fixed(c: &Canvas, t: &Theme, rc: &RECT, label: &str, kind: BadgeKind) {
    let (bg, fg, _) = kind.colors(t);
    c.round_rect(rc, bg, bg, t.radius_sm + 1);
    c.text_center(rc, label, fg, t.font_mini, 700);
}

/// Radio：真圆环（抗锯齿），选中内点。
pub unsafe fn radio(c: &Canvas, t: &Theme, x: i32, y: i32, selected: bool) {
    let d = t.px(16);
    let rc = RECT {
        left: x,
        top: y,
        right: x + d,
        bottom: y + d,
    };
    let border = if selected { t.accent } else { t.line_strong };
    c.round_rect(&rc, t.card, border, d / 2);
    if selected {
        let inset = t.px(4);
        let inner = RECT {
            left: x + inset,
            top: y + inset,
            right: x + d - inset,
            bottom: y + d - inset,
        };
        c.round_rect(&inner, t.accent, t.accent, d / 2);
    }
}

/// Checkbox：17×17 圆角 4；勾选态实底 + 白勾。
pub unsafe fn checkbox(c: &Canvas, t: &Theme, x: i32, y: i32, checked: bool, danger: bool) {
    let d = t.px(17);
    let rc = RECT {
        left: x,
        top: y,
        right: x + d,
        bottom: y + d,
    };
    if checked {
        let base = if danger { t.danger } else { t.accent };
        c.round_rect(&rc, base, base, t.radius_sm);
        let pts = [
            (x + d * 3 / 10, y + d / 2),
            (x + d * 45 / 100, y + d * 7 / 10),
            (x + d * 72 / 100, y + d * 3 / 10),
        ];
        // 复选框实底上的勾：普通强调色和危险色分别取各自实底前景。
        let fg = if danger { t.danger_ink } else { t.accent_ink };
        c.polyline(&pts, fg, t.px(2));
    } else {
        c.round_rect(&rc, t.card, t.line_strong, t.radius_sm);
    }
}

/// ProgressBar track：高 6 · 圆角 3。
pub unsafe fn progress(c: &Canvas, t: &Theme, rc: &RECT, pct: f32, color: u32) {
    c.round_rect(rc, t.line, t.line, rc.bottom - rc.top);
    let w = ((rc.right - rc.left) as f32 * pct.clamp(0.0, 100.0) / 100.0) as i32;
    if w > 2 {
        let fill = RECT {
            left: rc.left,
            top: rc.top,
            right: rc.left + w,
            bottom: rc.bottom,
        };
        c.round_rect(&fill, color, color, rc.bottom - rc.top);
    }
}

/// 区块标题：13/600 ink3 + 右延分隔线。
pub unsafe fn section(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    right: i32,
    label: &str,
    line: bool,
) -> i32 {
    let sz = c.measure(label, t.font_caption, W_STRONG);
    c.text(x, y, label, t.ink3, t.font_caption, W_STRONG);
    if line {
        let ly = y + sz.cy / 2;
        c.fill(
            &RECT {
                left: x + sz.cx + t.sp2,
                top: ly,
                right,
                bottom: ly + 1,
            },
            t.line,
        );
    }
    sz.cy + t.sp2 + 1
}

/// 琥珀说明条。
pub unsafe fn sysnote(c: &Canvas, t: &Theme, rc: &RECT, text: &str) -> i32 {
    banner(
        c,
        t,
        rc,
        text,
        t.px(11),
        t.px(8),
        t.warn_soft,
        t.warn_soft,
        t.radius_md,
        t.warn,
    )
}

/// 环境横幅。
pub unsafe fn envbanner(c: &Canvas, t: &Theme, rc: &RECT, text: &str) -> i32 {
    banner(
        c,
        t,
        rc,
        text,
        t.px(14),
        t.px(9),
        t.accent_soft,
        t.accent_line,
        t.radius_lg,
        t.ink,
    )
}

/// 折行说明条的共享骨架（配色/内边距由 sysnote 与 envbanner 传入）。
unsafe fn banner(
    c: &Canvas,
    t: &Theme,
    rc: &RECT,
    text: &str,
    pad_x: i32,
    pad_y: i32,
    fill: u32,
    border: u32,
    radius: i32,
    ink: u32,
) -> i32 {
    let inner_w = rc.right - rc.left - pad_x * 2;
    let lines = wrap_lines(c, text, t.font_caption, W_BODY, inner_w);
    let lh = c.measure("汉", t.font_caption, W_BODY).cy;
    let h = pad_y * 2 + lh * lines.len() as i32;
    let full = RECT {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.top + h,
    };
    c.round_rect(&full, fill, border, radius);
    let mut y = rc.top + pad_y;
    for ln in &lines {
        c.text(rc.left + pad_x, y, ln, ink, t.font_caption, W_BODY);
        y += lh;
    }
    h
}

/// 简易折行（中文避头尾 + 英文单词不拆）。
/// - 拉丁单词/路径按整段处理，不从中间断开；
/// - 中文按字断行，但 `，。）」` 这类收尾标点不会被挤到行首；
/// - 单个片段比整行还宽时才退化为按字符硬切。
pub unsafe fn wrap_lines(
    c: &Canvas,
    text: &str,
    size: i32,
    weight: i32,
    max_w: i32,
) -> Vec<String> {
    fn flush(cur: &mut String, tokens: &mut Vec<String>) {
        if !cur.is_empty() {
            tokens.push(std::mem::take(cur));
        }
    }
    // 显式换行必须先拆段（去掉 CRLF 的尾随 CR）；否则 `\n` 会被当作普通非词字符
    // 塞进当前行，绘制时没有字形，所有多行错误说明都被压成一行。
    if text.contains('\n') {
        let mut out = Vec::new();
        for part in text.split('\n') {
            let part = part.strip_suffix('\r').unwrap_or(part);
            out.extend(wrap_lines(c, part, size, weight, max_w));
        }
        return out;
    }
    if max_w <= 0 {
        return vec![text.to_string()];
    }

    // 1) 切成「不可拆片段」：连续 ASCII 单词算一个，其余（中文、标点、空格）各自一个
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        let word = ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '-' | '_' | '\'' | '.' | '/' | '\\' | ':' | '+' | '%' | '@' | '#'
            );
        if word {
            cur.push(ch);
        } else {
            flush(&mut cur, &mut tokens);
            tokens.push(ch.to_string());
        }
    }
    flush(&mut cur, &mut tokens);

    // 2) 行首禁则：收尾标点并回前一个片段，避免出现在行首
    const NO_START: &[char] = &[
        '，', '。', '、', '；', '：', '？', '！', '）', '】', '》', '」', '』', '〕', '…', '·',
        ',', '.', ';', ':', '?', '!', ')', ']', '}', '%',
    ];
    let mut merged: Vec<String> = Vec::new();
    for tok in tokens {
        if let Some(f) = tok.chars().next() {
            if NO_START.contains(&f) {
                if let Some(last) = merged.last_mut() {
                    last.push_str(&tok);
                    continue;
                }
            }
        }
        merged.push(tok);
    }

    // 3) 贪心填行
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut line_w = 0;
    for tok in merged {
        let w = c.measure(&tok, size, weight).cx;
        // 行首的空格丢掉
        if line.is_empty() && tok.trim().is_empty() {
            continue;
        }
        if line_w + w > max_w && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            line_w = 0;
            if tok.trim().is_empty() {
                continue;
            }
        }
        // 单片段比整行还宽：按字符硬切
        if w > max_w && line.is_empty() {
            for ch in tok.chars() {
                let cw = c.measure(&ch.to_string(), size, weight).cx;
                if line_w + cw > max_w && !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                    line_w = 0;
                }
                line.push(ch);
                line_w += cw;
            }
            continue;
        }
        line.push_str(&tok);
        line_w += w;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// 向导小条（StepIndicator）：分段进度条 + 段下标签。
/// 已走过/当前段用 accent，未来段用 line；当前段标签加粗 accent，已完成 ink2，未来 ink3。
pub unsafe fn step_indicator(c: &Canvas, t: &Theme, x: i32, y: i32, w: i32, step: usize) -> i32 {
    let names = ["镜像", "目标", "PE 获取", "确认", "部署"];
    step_indicator_named(c, t, x, y, w, &names, step)
}

/// 同 step_indicator，但标签由调用方给定（例如 WinPE 全新安装没有「PE 获取」这一步）。
pub unsafe fn step_indicator_named(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    names: &[&str],
    step: usize,
) -> i32 {
    let gap = t.px(6);
    let n = names.len() as i32;
    // 不铺满整页：最长 520（按 DPI 缩放），左边对齐标题
    let w = w.min(t.px(520));
    let seg_w = step_segment_width(w, gap, n);
    let bh = t.px(3);
    for (i, name) in names.iter().enumerate() {
        let sx = x + (seg_w + gap) * i as i32;
        let done = i + 1 < step;
        let cur = i + 1 == step;
        let track = if done || cur { t.accent } else { t.line };
        c.round_rect(
            &RECT {
                left: sx,
                top: y,
                right: sx + seg_w,
                bottom: y + bh,
            },
            track,
            track,
            bh / 2,
        );
        let (color, weight) = if cur {
            (t.accent, W_STRONG)
        } else if done {
            (t.ink2, W_BODY)
        } else {
            (t.ink3, W_BODY)
        };
        c.text(sx, y + bh + t.px(7), name, color, t.font_mini, weight);
    }
    bh + t.px(7) + c.measure("汉", t.font_mini, W_STRONG).cy + t.sp4
}

/// 分段进度条的每段宽度：`w` 已是可用总宽，绝不能再减起点 `x`（旧实现会重复扣 x，
/// 右侧露出大片空白，窗口变窄时提前截断）。保证 5 段 + 4 个 gap 不超出 w。
fn step_segment_width(w: i32, gap: i32, n: i32) -> i32 {
    if n <= 0 {
        return 0;
    }
    ((w - gap.max(0) * (n - 1)) / n).max(1)
}

/// 部署阶段行。
pub unsafe fn phase_row(
    c: &Canvas,
    t: &Theme,
    rc: &RECT,
    idx: usize,
    title: &str,
    sub: &str,
    state: PhaseState,
    right_label: &str,
) -> i32 {
    let pad_x = t.px(14);
    let pad_y = t.px(11);
    let th = c.measure(title, t.font_body, W_STRONG).cy;
    let has_sub = !sub.is_empty();
    let sh = if has_sub {
        c.measure(sub, t.font_mini, W_BODY).cy
    } else {
        0
    };
    let h = pad_y * 2 + th + if has_sub { 2 + sh } else { 0 };
    let full = RECT {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.top + h,
    };
    let (bg, border) = match state {
        PhaseState::Fail => (t.danger_soft, t.danger_line),
        _ => (t.card, t.line),
    };
    c.round_rect(&full, bg, border, t.radius_lg);
    let d = t.px(28);
    let dot = RECT {
        left: rc.left + pad_x,
        top: rc.top + (h - d) / 2,
        right: rc.left + pad_x + d,
        bottom: rc.top + (h - d) / 2 + d,
    };
    let (dbg, dborder, dfg, mark) = match state {
        PhaseState::Done => (t.ok_soft, t.ok, t.ok, String::new()),
        PhaseState::Run => (t.accent, t.accent, t.accent_ink, (idx + 1).to_string()),
        PhaseState::Fail => (t.danger, t.danger, t.danger_ink, String::new()),
        PhaseState::Wait => (t.bg, t.line_strong, t.ink3, (idx + 1).to_string()),
    };
    c.round_rect(&dot, dbg, dborder, d / 2);
    match state {
        // 勾 / 叉用矢量画：PE 没有 Segoe UI Symbol，画字符会变空白
        PhaseState::Done => {
            let is = d * 10 / 16;
            state_icon(
                c,
                StateIcon::Check,
                dot.left + (d - is) / 2,
                dot.top + (d - is) / 2,
                is,
                dfg,
            );
        }
        PhaseState::Fail => {
            let is = d * 9 / 16;
            state_icon(
                c,
                StateIcon::Cross,
                dot.left + (d - is) / 2,
                dot.top + (d - is) / 2,
                is,
                dfg,
            );
        }
        _ => c.text_center(&dot, &mark, dfg, t.font_caption, W_STRONG),
    }
    let tx = rc.left + pad_x + d + 11;
    let ty = rc.top + pad_y + if has_sub { 0 } else { (h - pad_y * 2 - th) / 2 };
    c.text(tx, ty, title, t.ink, t.font_body, W_STRONG);
    if has_sub {
        c.mono_text(tx, ty + th + 2, sub, t.ink3, t.font_mini, W_BODY);
    }
    let rcolor = if state == PhaseState::Fail {
        t.danger
    } else {
        t.ink2
    };
    c.text_right(
        rc.right - pad_x,
        ty + (h - pad_y * 2 - th) / 2,
        right_label,
        rcolor,
        t.font_caption,
        W_BODY,
        true,
    );
    h
}

#[derive(Clone, Copy, PartialEq)]
pub enum PhaseState {
    Wait,
    Run,
    Done,
    Fail,
}

/// 危险卡。
pub unsafe fn danger_card(
    c: &Canvas,
    t: &Theme,
    rc: &RECT,
    title: &str,
    bullets: &[String],
) -> i32 {
    let pad_x = t.px(17);
    let pad_y = t.px(15);
    let inner_w = rc.right - rc.left - pad_x * 2 - 16;
    let th = c.measure(title, t.px(16), 700).cy;
    let lh = c.measure("汉", t.font_body, W_BODY).cy + 5;
    let mut lines: Vec<String> = Vec::new();
    for b in bullets {
        let wrapped = wrap_lines(c, b, t.font_body, W_BODY, inner_w);
        for (i, ln) in wrapped.into_iter().enumerate() {
            lines.push(if i == 0 {
                format!("· {ln}")
            } else {
                format!("  {ln}")
            });
        }
    }
    let h = pad_y * 2 + th + t.sp2 + lh * lines.len() as i32;
    let full = RECT {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.top + h,
    };
    c.round_rect(&full, t.danger_soft, t.danger_line, t.radius_lg);
    c.text(
        rc.left + pad_x,
        rc.top + pad_y,
        title,
        t.danger,
        t.px(16),
        700,
    );
    let mut y = rc.top + pad_y + th + t.sp2;
    for ln in &lines {
        c.text(rc.left + pad_x + 8, y, ln, t.ink, t.font_body, W_BODY);
        y += lh;
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::HDC;

    #[test]
    fn wrap_lines_splits_explicit_newlines() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 8, 8, 96);
            let lines = wrap_lines(&c, "第一行\n第二行\n\n第四行", 13, W_BODY, 400);
            assert_eq!(lines, vec!["第一行", "第二行", "", "第四行"]);
            let crlf = wrap_lines(&c, "line one\r\nsecond line", 13, W_BODY, 400);
            assert_eq!(crlf, vec!["line one", "second line"]);
        }
    }

    #[test]
    fn button_state_default_is_enabled() {
        let st = BtnState::default();
        assert!(!st.hovered && !st.pressed);
        assert!(st.enabled, "默认 BtnState 必须是可用态，不能静默禁用按钮");
        let explicit = BtnState {
            enabled: false,
            ..Default::default()
        };
        assert!(!explicit.enabled);
    }

    #[test]
    fn step_indicator_does_not_subtract_x_twice() {
        // w 是宽度而非右边界：x=100 不应影响每段宽度。
        let gap = 6;
        let n = 5;
        let w = 520;
        let seg = step_segment_width(w, gap, n);
        assert_eq!(seg, 99);
        assert_eq!(step_segment_width(w, gap, n), step_segment_width(w, gap, n));
        assert!(seg * n + gap * (n - 1) <= w);
        assert!(
            seg * n + gap * (n - 1) >= w - n,
            "应铺满约整条可用宽度（旧实现只到 75%）"
        );
        // 窄屏：段宽仍按总宽分配并自动钳到至少 1px。
        assert_eq!(step_segment_width(100, 6, 5), 15);
        assert_eq!(step_segment_width(4, 6, 5), 1);
        assert_eq!(step_segment_width(0, 6, 5), 1);
    }
}
