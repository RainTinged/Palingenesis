//! 进入系统后的桌面优化通知条（权威预览：postboot-optimize-toast-c2d7.html）。
//!
//! 由 SYSTEM worker 通过 WTSQueryUserToken + CreateProcessAsUser 注入当前交互用户会话启动；
//! UI 只读 `C:\ProgramData\Palingenesis\state\postboot.json` 显示状态，点击按钮只写
//! 白名单指令文件（带当前用户 SID / Session / attempt），实际特权动作全在 SYSTEM worker。
//!
//! 绘制使用与主程序相同的 CPU 光栅画布（tiny-skia + swash），保证抗锯齿圆角、字体与
//! 分层配色和预览一致；窗口按系统 DPI 缩放，不拉伸位图。

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use palingenesis_core::postboot::{self, PostbootState, ToastModel, ToastTone};
use palingenesis_ui::canvas::Canvas;
use palingenesis_ui::theme::{rgb, W_BODY, W_STRONG, W_TITLE};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
/// 软件应用图标（与 exe/任务栏同一份 256px 资产）。
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");
/// 状态文件轮询间隔；动画本身按 16ms 定时器以约 60fps 重绘。
const STATE_POLL_MS: u64 = 80;

// 权威预览色板（COLORREF 0x00BBGGRR）。
const C_BG: u32 = rgb(0xFF, 0xFF, 0xFF);
const C_BORDER: u32 = rgb(0xD5, 0xD7, 0xDA);
const C_INK: u32 = rgb(0x20, 0x20, 0x20);
const C_INK2: u32 = rgb(0x5D, 0x60, 0x66);
const C_MUTED: u32 = rgb(0x71, 0x75, 0x7C);
const C_MUTED2: u32 = rgb(0x8A, 0x90, 0x99);
const C_LINE: u32 = rgb(0xE5, 0xE6, 0xE8);
const C_ROW_SEP: u32 = rgb(0xEE, 0xF0, 0xF2);
const C_LIST_BG: u32 = rgb(0xF9, 0xF9, 0xF9);
const C_SKIP_BG: u32 = rgb(0xFA, 0xFA, 0xFB);
const C_TRACK: u32 = rgb(0xE5, 0xE6, 0xE8);
const C_PRIMARY: u32 = rgb(0x00, 0x67, 0xC0);
const C_PRIMARY_HOVER: u32 = rgb(0x00, 0x5B, 0xA8);
const C_LINK_HOVER: u32 = rgb(0x00, 0x56, 0x9F);
const C_ACCENT_SOFT: u32 = rgb(0xEA, 0xF3, 0xFB);
const C_ACCENT_LINE: u32 = rgb(0xB9, 0xD7, 0xF0);
const C_OK: u32 = rgb(0x0F, 0x7B, 0x0F);
const C_OK_SOFT: u32 = rgb(0xEA, 0xF6, 0xEA);
const C_OK_LINE: u32 = rgb(0xCD, 0xE7, 0xCD);
const C_WARN: u32 = rgb(0x9A, 0x67, 0x00);
const C_WARN_SOFT: u32 = rgb(0xFF, 0xF4, 0xE5);
const C_WARN_LINE: u32 = rgb(0xF0, 0xD8, 0xA7);
const C_DANGER: u32 = rgb(0xC4, 0x2B, 0x1C);
const C_DANGER_SOFT: u32 = rgb(0xFD, 0xEC, 0xEA);
const C_DANGER_LINE: u32 = rgb(0xF0, 0xB9, 0xB2);
const C_MARK_BORDER: u32 = rgb(0xC8, 0xCC, 0xD2);
const C_GHOST_HOVER_BG: u32 = rgb(0xF3, 0xF4, 0xF6);
const C_GHOST_HOVER_BORDER: u32 = rgb(0xC8, 0xCC, 0xD2);

fn state_path() -> PathBuf {
    if let Ok(p) = std::env::var("PAL_POSTBOOT_STATE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(postboot::STATE_FILE)
}

fn cmd_dir() -> PathBuf {
    if let Ok(p) = std::env::var("PAL_POSTBOOT_IPC") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(postboot::PROGRAM_DATA_DIR).join("ipc")
}

struct UiState {
    hwnd: usize,
    expanded: bool,
    hits: Vec<(RECT, &'static str)>,
    hover: Option<&'static str>,
    state: Option<PostbootState>,
    dpi: u32,
    cur_w: i32,
    cur_h: i32,
    tracking_mouse: bool,
    last_poll: Option<Instant>,
    last_raw: Option<Vec<u8>>,
}

fn ui() -> &'static Mutex<UiState> {
    static S: OnceLock<Mutex<UiState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(UiState {
            hwnd: 0,
            expanded: true,
            hits: Vec::new(),
            hover: None,
            state: None,
            dpi: 96,
            cur_w: 0,
            cur_h: 0,
            tracking_mouse: false,
            last_poll: None,
            last_raw: None,
        })
    })
}

fn reload_state() -> Option<PostbootState> {
    postboot::load_state(&state_path()).ok()
}

fn model_of(st: &PostbootState) -> ToastModel {
    st.toast_model(st.elapsed_secs())
}

/// 当前是否有需要连续重绘的动画（spinner / 进度扫光 / 倒计时秒数变化）。
fn has_running_animation(m: &ToastModel) -> bool {
    m.progress_running
        || m.rows.iter().any(|r| r.state == "run")
        || m.countdown_secs.is_some()
}

/// 96 DPI 设计像素 → 当前 DPI 设备像素。
fn s(v: f32, dpi: u32) -> i32 {
    (v * dpi as f32 / 96.0).round() as i32
}

fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let ch = |c: u32, sh: u32| ((c >> sh) & 0xFF) as f32;
    let mix = |sh: u32| -> u8 {
        (ch(fg, sh) * a + ch(bg, sh) * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    rgb(mix(0), mix(8), mix(16))
}

struct Geom {
    dpi: u32,
    w: i32,
    h: i32,
    pad_x: i32,
    pad_top: i32,
    icon: RECT,
    text_x: i32,
    kicker_top: i32,
    kicker_lh: i32,
    title_top: i32,
    title_lh: i32,
    pill_top: i32,
    progress: RECT,
    meta_top: i32,
    meta_h: i32,
    list: Option<RECT>,
    row_h: i32,
    list_border: i32,
    footer_top: i32,
    footer_content_top: i32,
    btn_h: i32,
    footer_pad_x: i32,
}

fn geom_for(dpi: u32, m: &ToastModel, expanded: bool) -> Geom {
    let w = s(392.0, dpi);
    let pad_x = s(15.0, dpi);
    let pad_top = s(14.0, dpi);
    let pad_bottom = s(12.0, dpi);
    let icon_d = s(34.0, dpi);
    let icon = RECT {
        left: pad_x,
        top: pad_top,
        right: pad_x + icon_d,
        bottom: pad_top + icon_d,
    };
    let text_x = pad_x + icon_d + s(11.0, dpi);
    let kicker_lh = s(14.175, dpi);
    let title_lh = s(18.225, dpi);
    let head_h = icon_d.max(kicker_lh + s(1.0, dpi) + title_lh);
    let kicker_top = pad_top;
    let title_top = kicker_top + kicker_lh + s(1.0, dpi);
    let pill_top = pad_top + s(1.0, dpi);

    let progress_top = pad_top + head_h + s(12.0, dpi);
    let progress_h = s(5.0, dpi);
    let progress = RECT {
        left: pad_x,
        top: progress_top,
        right: w - pad_x,
        bottom: progress_top + progress_h,
    };
    let meta_top = progress.bottom + s(6.0, dpi);
    let meta_h = s(14.0, dpi);

    let show_list = (expanded || !m.progress_running) && !m.rows.is_empty();
    let list_border = s(1.0, dpi).max(1);
    let row_h = s(28.0, dpi);
    let list = if show_list {
        let top = meta_top + meta_h + s(10.0, dpi);
        let bottom = top + list_border * 2 + row_h * m.rows.len() as i32;
        Some(RECT {
            left: pad_x,
            top,
            right: w - pad_x,
            bottom,
        })
    } else {
        None
    };
    let body_bottom = match list {
        Some(r) => r.bottom + pad_bottom,
        None => meta_top + meta_h + s(6.0, dpi) + pad_bottom,
    };
    let footer_border = s(1.0, dpi).max(1);
    let footer_pad_top = s(10.0, dpi);
    let footer_pad_bottom = s(12.0, dpi);
    let btn_h = s(29.0, dpi);
    let footer_top = body_bottom;
    let footer_content_top = footer_top + footer_border + footer_pad_top;
    let h = footer_top + footer_border + footer_pad_top + btn_h + footer_pad_bottom;

    Geom {
        dpi,
        w,
        h,
        pad_x,
        pad_top,
        icon,
        text_x,
        kicker_top,
        kicker_lh,
        title_top,
        title_lh,
        pill_top,
        progress,
        meta_top,
        meta_h,
        list,
        row_h,
        list_border,
        footer_top,
        footer_content_top,
        btn_h,
        footer_pad_x: pad_x,
    }
}

fn toast_height(dpi: u32, m: &ToastModel, expanded: bool) -> i32 {
    geom_for(dpi, m, expanded).h
}

unsafe fn apply_shape(hwnd: HWND, w: i32, h: i32, dpi: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = s(10.0, dpi).max(1);
    // 圆角窗口区域：Win10 也可裁掉四角（Win11 同样生效）。
    let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
    if !rgn.is_invalid() {
        let _ = SetWindowRgn(hwnd, rgn, true);
    }
}

unsafe fn reposition(hwnd: HWND, w: i32, h: i32, dpi: u32) {
    let mut wa = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut wa as *mut RECT as *mut std::ffi::c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    // 预览：right 16px、bottom 62px；系统工作区已扣掉 48px 任务栏 → 底边距 14px。
    let x = wa.right - w - s(16.0, dpi);
    let y = wa.bottom - h - s(14.0, dpi);
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x.max(wa.left),
        y.max(wa.top),
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    apply_shape(hwnd, w, h, dpi);
}

/// CSS 字号/行高对应的字体像素（Canvas 文本大小必须是整数）。
fn line_font(base_font: f32, dpi: u32) -> i32 {
    s(base_font, dpi).max(8)
}

fn ellipsize(c: &Canvas, text: &str, size: i32, weight: i32, max_w: i32) -> String {
    if max_w <= 0 {
        return String::new();
    }
    if c.measure(text, size, weight).cx <= max_w {
        return text.to_string();
    }
    let ell = "…";
    let ell_w = c.measure(ell, size, weight).cx;
    if ell_w > max_w {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let cs = ch.encode_utf8(&mut buf);
        let w = c.measure(cs, size, weight).cx;
        if used + w + ell_w > max_w {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push_str(ell);
    out
}

fn stroke_rounded(c: &Canvas, rc: &RECT, radius: i32, color: u32, width: f32) {
    let half = width / 2.0;
    let x = (rc.left as f32) + half;
    let y = (rc.top as f32) + half;
    let w = (rc.right - rc.left) as f32 - width;
    let h = (rc.bottom - rc.top) as f32 - width;
    if w > 0.0 && h > 0.0 {
        c.round_stroke_f(
            x,
            y,
            w,
            h,
            (radius as f32 - half).max(0.0),
            color,
            width,
        );
    }
}

fn circle_border(c: &Canvas, cx: f32, cy: f32, d: f32, fill: u32, border: u32, lw: f32) {
    c.dot_f(cx, cy, d, fill);
    if border != fill {
        let r = (d / 2.0 - lw / 2.0).max(0.0);
        if r > 0.0 {
            c.round_stroke_f(cx - r, cy - r, r * 2.0, r * 2.0, r, border, lw);
        }
    }
}

fn pill_layout(c: &Canvas, m: &ToastModel, g: &Geom) -> (RECT, bool, i32, i32, i32) {
    let dpi = g.dpi;
    let show_dot = m.progress_running;
    let font = line_font(10.5, dpi);
    let text_w = c.measure(&m.pill, font, W_STRONG).cx;
    let dot = if show_dot { s(5.0, dpi) } else { 0 };
    let dot_gap = if show_dot { s(5.0, dpi) } else { 0 };
    let pad_x = s(8.0, dpi);
    let border = s(1.0, dpi).max(1);
    let lh = s(14.175, dpi);
    let h = lh + s(4.0, dpi) + border * 2;
    let w = text_w + dot + dot_gap + pad_x * 2 + border * 2;
    let left = g.w - g.pad_x - w;
    let top = g.pill_top;
    let rc = RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    };
    (rc, show_dot, font, pad_x, border)
}

unsafe fn draw_pill(c: &Canvas, m: &ToastModel, g: &Geom, hovered: bool) {
    let (rc, show_dot, font, pad_x, border) = pill_layout(c, m, g);
    let (fill, border_c, fg) = match m.tone {
        ToastTone::Normal => (C_ACCENT_SOFT, C_ACCENT_LINE, C_PRIMARY),
        ToastTone::Ok => (C_OK_SOFT, C_OK_LINE, C_OK),
        ToastTone::Warn => (C_WARN_SOFT, C_WARN_LINE, C_WARN),
        ToastTone::Danger => (C_DANGER_SOFT, C_DANGER_LINE, C_DANGER),
    };
    let _ = hovered;
    let radius = (rc.bottom - rc.top) / 2;
    c.round_rect(&rc, fill, fill, radius);
    stroke_rounded(c, &rc, radius, border_c, border as f32);
    let cy = (rc.top + rc.bottom) as f32 / 2.0;
    let mut tx = rc.left + border + pad_x;
    if show_dot {
        let d = s(5.0, g.dpi) as f32;
        let cx = tx as f32 + d / 2.0;
        let dot_c = match m.tone {
            ToastTone::Normal => C_PRIMARY,
            ToastTone::Ok => C_OK,
            ToastTone::Warn => C_WARN,
            ToastTone::Danger => C_DANGER,
        };
        // box-shadow 0 0 0 3px 的同色 12% 光晕
        let outer = d + 6.0 * g.dpi as f32 / 96.0;
        c.dot_f(cx, cy, outer, blend(dot_c, fill, 0.12));
        c.dot_f(cx, cy, d, dot_c);
        tx += s(5.0, g.dpi) + s(5.0, g.dpi);
    }
    let sz = c.measure(&m.pill, font, W_STRONG);
    let ty = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
    c.text(tx, ty, &m.pill, fg, font, W_STRONG);
}

fn draw_mark(c: &Canvas, dpi: u32, cx: f32, cy: f32, state: &str, time_ms: u64) {
    let d = s(15.0, dpi) as f32;
    let lw = (1.5 * dpi as f32 / 96.0).max(1.0);
    let icon_lw = (1.35 * dpi as f32 / 96.0).max(1.0);
    match state {
        "done" => {
            circle_border(c, cx, cy, d, C_OK_SOFT, C_OK, lw);
            let u = d * 0.75 / 12.0;
            c.polyline_f(
                &[
                    (cx + (2.4 - 6.0) * u, cy + (6.2 - 6.0) * u),
                    (cx + (4.7 - 6.0) * u, cy + (8.5 - 6.0) * u),
                    (cx + (9.6 - 6.0) * u, cy + (3.5 - 6.0) * u),
                ],
                C_OK,
                icon_lw,
            );
        }
        "fail" => {
            circle_border(c, cx, cy, d, C_DANGER_SOFT, C_DANGER, lw);
            let u = d * 0.75 / 12.0;
            c.polyline_f(
                &[
                    (cx + (3.0 - 6.0) * u, cy + (3.0 - 6.0) * u),
                    (cx + (9.0 - 6.0) * u, cy + (9.0 - 6.0) * u),
                ],
                C_DANGER,
                icon_lw,
            );
            c.polyline_f(
                &[
                    (cx + (9.0 - 6.0) * u, cy + (3.0 - 6.0) * u),
                    (cx + (3.0 - 6.0) * u, cy + (9.0 - 6.0) * u),
                ],
                C_DANGER,
                icon_lw,
            );
        }
        "run" => {
            circle_border(c, cx, cy, d, C_BG, C_ACCENT_LINE, lw);
            let r = (d / 2.0 - lw / 2.0).max(1.0);
            let rot = (time_ms % 1000) as f32 / 1000.0 * 360.0;
            c.arc(
                cx.round() as i32,
                cy.round() as i32,
                r.round() as i32,
                lw,
                rot,
                90.0,
                C_PRIMARY,
                255,
            );
        }
        "skip" => {
            c.dot_f(cx, cy, d, C_BG);
            let r = (d / 2.0 - lw / 2.0).max(1.0);
            let r_i = r.round() as i32;
            for i in 0..8 {
                c.arc(
                    cx.round() as i32,
                    cy.round() as i32,
                    r_i,
                    lw,
                    i as f32 * 45.0,
                    27.0,
                    C_MARK_BORDER,
                    255,
                );
            }
            let half = s(3.0, dpi) as f32;
            c.line_f(cx - half, cy, cx + half, cy, C_MUTED2, icon_lw);
        }
        _ => {
            circle_border(c, cx, cy, d, C_BG, C_MARK_BORDER, lw);
        }
    }
}

fn text_color_for_state(state: &str) -> (u32, u32, i32) {
    match state {
        "run" => (C_INK, C_PRIMARY, W_STRONG),
        "done" => (C_INK, C_OK, W_BODY),
        "fail" => (C_INK, C_DANGER, W_BODY),
        "skip" => (C_MUTED, C_MUTED2, W_BODY),
        _ => (C_MUTED, C_MUTED, W_BODY),
    }
}

/// 绘制单行“名称 + · 详情”富文本，返回实际绘制宽度。详情使用弱化色，名称按行状态着色。
fn draw_row_label(
    c: &Canvas,
    dpi: u32,
    row: &postboot::ToastRow,
    x: i32,
    y: i32,
    max_w: i32,
    name_color: u32,
    name_weight: i32,
) -> f32 {
    let font = line_font(11.5, dpi);
    let detail_color = blend(C_INK, if row.state == "skip" { C_SKIP_BG } else if row.state == "run" { C_ACCENT_SOFT } else { C_BG }, 0.42);
    if max_w <= 0 {
        return 0.0;
    }
    let name_w = c.measure(&row.name, font, name_weight).cx;
    let detail = row
        .detail
        .as_deref()
        .filter(|d| !d.is_empty())
        .map(|d| format!(" · {d}"))
        .unwrap_or_default();
    let detail_w = if detail.is_empty() {
        0
    } else {
        c.measure(&detail, font, W_BODY).cx
    };
    if name_w + detail_w <= max_w {
        c.text(x, y, &row.name, name_color, font, name_weight);
        if !detail.is_empty() {
            c.text(x + name_w, y, &detail, detail_color, font, W_BODY);
        }
        return (name_w + detail_w) as f32;
    }
    let ell = ellipsize(c, &row.name, font, name_weight, max_w);
    if !ell.is_empty() {
        let w = c.measure(&ell, font, name_weight).cx;
        c.text(x, y, &ell, name_color, font, name_weight);
        // 名称被截断时不显示详情（与预览的省略优先级一致）。
        if ell == row.name && !detail.is_empty() {
            let rem = max_w - w;
            if rem > s(12.0, dpi) {
                let fitted = ellipsize(c, &detail, font, W_BODY, rem);
                let w2 = c.measure(&fitted, font, W_BODY).cx;
                c.text(x + w, y, &fitted, detail_color, font, W_BODY);
                return (w + w2) as f32;
            }
        }
        return w as f32;
    }
    0.0
}

/// 元信息左侧：数字（含 `0 / 5`）用正文墨色加粗，其余用弱化色，对齐预览 `<strong>`。
fn meta_segments(text: &str) -> Vec<(bool, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut normal = String::new();
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            if !normal.is_empty() {
                out.push((false, std::mem::take(&mut normal)));
            }
            let mut strong = String::new();
            while i < chars.len() && chars[i].is_ascii_digit() {
                strong.push(chars[i]);
                i += 1;
            }
            // 形如 "0 / 5" 的计数整体加粗。
            let save = i;
            let mut j = i;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j < chars.len() && chars[j] == '/' {
                let mut k = j + 1;
                while k < chars.len() && chars[k] == ' ' {
                    k += 1;
                }
                if k < chars.len() && chars[k].is_ascii_digit() {
                    while k < chars.len() && chars[k].is_ascii_digit() {
                        k += 1;
                    }
                    for &ch in &chars[save..k] {
                        strong.push(ch);
                    }
                    i = k;
                }
            }
            out.push((true, strong));
        } else {
            normal.push(chars[i]);
            i += 1;
        }
    }
    if !normal.is_empty() {
        out.push((false, normal));
    }
    out
}

unsafe fn draw_meta_left(c: &Canvas, g: &Geom, text: &str, max_w: i32) {
    let font = line_font(10.5, g.dpi);
    let segs = meta_segments(text);
    let mut x = g.pad_x;
    let mut remaining = max_w;
    let mut first = true;
    for (bold, seg) in segs {
        if remaining <= 0 {
            break;
        }
        let wt = if bold { W_STRONG } else { W_BODY };
        let color = if bold { C_INK } else { C_MUTED };
        let fitted = if first {
            ellipsize(c, &seg, font, wt, remaining)
        } else if c.measure(&seg, font, wt).cx <= remaining {
            seg.clone()
        } else {
            ellipsize(c, &seg, font, wt, remaining)
        };
        let w = c.measure(&fitted, font, wt).cx;
        let y = c.vcenter_y(g.meta_top, g.meta_h, font, wt, false);
        c.text(x, y, &fitted, color, font, wt);
        x += w;
        remaining -= w;
        first = false;
    }
}

unsafe fn draw_meta_right(c: &Canvas, g: &Geom, text: &str, max_w: i32) {
    let font = line_font(10.5, g.dpi);
    let fitted = ellipsize(c, text, font, W_BODY, max_w);
    let w = c.measure(&fitted, font, W_BODY).cx;
    let y = c.vcenter_y(g.meta_top, g.meta_h, font, W_BODY, false);
    c.text(g.w - g.pad_x - w, y, &fitted, C_MUTED, font, W_BODY);
}

unsafe fn draw_button(
    c: &Canvas,
    dpi: u32,
    rc: &RECT,
    label: &str,
    primary: bool,
    hovered: bool,
) {
    let radius = s(6.0, dpi);
    let border_w = (dpi as f32 / 96.0).max(1.0);
    let font = line_font(11.5, dpi);
    if primary {
        let fill = if hovered { C_PRIMARY_HOVER } else { C_PRIMARY };
        c.round_rect(rc, fill, fill, radius);
        stroke_rounded(c, rc, radius, fill, border_w);
        c.text_center(rc, label, C_BG, font, W_STRONG);
    } else {
        let fill = if hovered { C_GHOST_HOVER_BG } else { C_BG };
        let border = if hovered {
            C_GHOST_HOVER_BORDER
        } else {
            C_BORDER
        };
        c.round_rect(rc, fill, fill, radius);
        stroke_rounded(c, rc, radius, border, border_w);
        c.text_center(rc, label, C_INK, font, W_STRONG);
    }
}

/// 绘制左侧文字链接（预览 `.link-btn`），`chevron` 为 true 时追加展开箭头。
/// 返回命中矩形。
unsafe fn draw_link(
    c: &Canvas,
    g: &Geom,
    label: &str,
    hovered: bool,
    chevron: bool,
    expanded: bool,
) -> RECT {
    let dpi = g.dpi;
    let font = line_font(11.5, dpi);
    let color = if hovered { C_LINK_HOVER } else { C_PRIMARY };
    let sz = c.measure(label, font, W_STRONG);
    let x = g.footer_pad_x + s(2.0, dpi);
    let content_h = g.btn_h;
    let y = g.footer_content_top + (content_h - sz.cy) / 2;
    c.text(x, y, label, color, font, W_STRONG);
    let mut total_w = sz.cx;
    if chevron {
        let icon = s(10.0, dpi);
        let ix = x + sz.cx + s(4.0, dpi);
        let iy = g.footer_content_top + (content_h - icon) / 2;
        let u = icon as f32 / 10.0;
        let pts: [(f32, f32); 3] = if expanded {
            [
                (ix as f32 + 2.0 * u, iy as f32 + 3.6 * u),
                (ix as f32 + 5.0 * u, iy as f32 + 6.6 * u),
                (ix as f32 + 8.0 * u, iy as f32 + 3.6 * u),
            ]
        } else {
            [
                (ix as f32 + 3.6 * u, iy as f32 + 2.0 * u),
                (ix as f32 + 6.6 * u, iy as f32 + 5.0 * u),
                (ix as f32 + 3.6 * u, iy as f32 + 8.0 * u),
            ]
        };
        c.polyline_f(&pts, color, (1.4 * dpi as f32 / 96.0).max(1.0));
        total_w += s(4.0, dpi) + icon;
    }
    let pad_h = s(4.0, dpi);
    let pad_v = s(4.0, dpi);
    RECT {
        left: x - s(2.0, dpi),
        top: g.footer_content_top - pad_v,
        right: x + total_w + pad_h,
        bottom: g.footer_content_top + content_h + pad_v,
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut ui_g = match ui().lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
    };
    let dpi = ui_g.dpi;
    let expanded = ui_g.expanded;
    let hover = ui_g.hover;
    // 状态由 WM_TIMER 按 ~80ms 轮询更新；paint 只读内存，不在 60fps 动画帧里读盘。
    let m = ui_g.state.as_ref().map(model_of);
    let mut hits: Vec<(RECT, &'static str)> = Vec::new();

    if let Some(m) = m.as_ref() {
        let g = geom_for(dpi, m, expanded);
        let c = Canvas::begin(hdc, g.w, g.h, dpi);
        c.set_dark_theme(false);
        c.clear(C_BG);

        // 外框（1px，圆角 10）
        let outer = RECT {
            left: 0,
            top: 0,
            right: g.w,
            bottom: g.h,
        };
        let outer_w = (dpi as f32 / 96.0).max(1.0);
        stroke_rounded(&c, &outer, s(10.0, dpi), C_BORDER, outer_w);

        // 软件应用图标（与 exe / 任务栏同一份图标资产）
        c.image_png(APP_ICON_PNG, &g.icon);

        // 标题区右侧状态 pill
        let (pill_rc, ..) = pill_layout(&c, m, &g);
        let main_right = pill_rc.left - s(11.0, dpi);
        let kicker_font = line_font(10.5, dpi);
        let title_font = line_font(13.5, dpi);
        let kicker_rc = RECT {
            left: g.text_x,
            top: g.kicker_top,
            right: main_right.max(g.text_x + 1),
            bottom: g.kicker_top + g.kicker_lh,
        };
        c.text_ellipsis(
            &kicker_rc,
            "Palingenesis · 系统优化收尾器",
            C_MUTED,
            kicker_font,
            W_BODY,
            false,
        );
        let title_rc = RECT {
            left: g.text_x,
            top: g.title_top,
            right: main_right.max(g.text_x + 1),
            bottom: g.title_top + g.title_lh,
        };
        c.text_ellipsis(&title_rc, &m.title, C_INK, title_font, W_TITLE, false);
        draw_pill(&c, m, &g, hover == Some("pill"));

        // 进度条（5px 圆角）+ 运行态扫光
        let radius = g.progress.bottom - g.progress.top;
        c.round_rect(&g.progress, C_TRACK, C_TRACK, radius / 2);
        let track_w = g.progress.right - g.progress.left;
        let fill_w = (track_w * m.progress_pct.min(100) as i32 / 100).max(0);
        if fill_w > 0 {
            let fill = RECT {
                left: g.progress.left,
                top: g.progress.top,
                right: g.progress.left + fill_w,
                bottom: g.progress.bottom,
            };
            let accent = match m.tone {
                ToastTone::Ok => C_OK,
                ToastTone::Warn => C_WARN,
                ToastTone::Danger => C_DANGER,
                ToastTone::Normal => C_PRIMARY,
            };
            c.round_rect(&fill, accent, accent, radius / 2);
            if m.progress_running && fill_w > s(18.0, dpi) {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let band_w = (fill_w as f32 * 0.36).max(8.0);
                let phase = (now_ms % 1800) as f32 / 1800.0;
                let cx = -band_w / 2.0 + phase * (fill_w as f32 + band_w);
                c.round_rect_sheen(&fill, radius / 2, cx, band_w, C_BG, 120);
            }
        }

        // 元信息
        let meta_font = line_font(10.5, dpi);
        let right_fitted = ellipsize(&c, &m.meta_right, meta_font, W_BODY, g.progress.right - g.progress.left);
        let right_w = c.measure(&right_fitted, meta_font, W_BODY).cx;
        let left_max = (g.progress.right - g.progress.left - right_w - s(12.0, dpi)).max(0);
        draw_meta_left(&c, &g, &m.meta_left, left_max);
        draw_meta_right(&c, &g, &m.meta_right, g.progress.right - g.progress.left);
        // 权限不足时，点右侧“可手动管理员重试”触发重试。
        if m.can_retry_admin {
            hits.push((
                RECT {
                    left: g.progress.right - right_w - s(4.0, dpi),
                    top: g.meta_top - s(2.0, dpi),
                    right: g.progress.right + s(2.0, dpi),
                    bottom: g.meta_top + g.meta_h + s(2.0, dpi),
                },
                "retry_admin",
            ));
        }

        // 任务列表
        if let Some(list) = g.list {
            let list_r = s(8.0, dpi);
            c.round_rect(&list, C_LIST_BG, C_LIST_BG, list_r);
            let lb = g.list_border;
            let row_font = line_font(11.5, dpi);
            let state_font = line_font(10.5, dpi);
            let state_lw = (dpi as f32 / 96.0).max(1.0);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let row_left = list.left + lb;
            let row_right = list.right - lb;
            let row_w = row_right - row_left;
            let mark_d = s(15.0, dpi) as f32;
            let pad_l = s(8.0, dpi);
            let pad_r = s(9.0, dpi);
            let gap = s(8.0, dpi);
            for (i, row) in m.rows.iter().enumerate() {
                let top = list.top + lb + i as i32 * g.row_h;
                let bottom = top + g.row_h;
                let bg = match row.state.as_str() {
                    "run" => C_ACCENT_SOFT,
                    "skip" => C_SKIP_BG,
                    _ => C_BG,
                };
                c.fill(
                    &RECT {
                        left: row_left,
                        top,
                        right: row_right,
                        bottom,
                    },
                    bg,
                );
                if i > 0 {
                    let sep = s(1.0, dpi).max(1);
                    c.fill(
                        &RECT {
                            left: row_left,
                            top,
                            right: row_right,
                            bottom: top + sep,
                        },
                        C_ROW_SEP,
                    );
                }
                if row.state == "run" {
                    let bar = s(2.0, dpi).max(1);
                    c.fill(
                        &RECT {
                            left: row_left,
                            top,
                            right: row_left + bar,
                            bottom,
                        },
                        C_PRIMARY,
                    );
                }
                let mark_cx = row_left as f32 + pad_l as f32 + mark_d / 2.0;
                let mark_cy = (top + bottom) as f32 / 2.0;
                draw_mark(&c, dpi, mark_cx, mark_cy, &row.state, now_ms);

                let (name_color, state_color, state_weight) = text_color_for_state(&row.state);
                let name_weight = if row.state == "run" { W_STRONG } else { W_BODY };
                let text_x = row_left + pad_l + mark_d as i32 + gap;
                let state_pad_r = pad_r;
                let max_state_w = (row_w - pad_l - pad_r - mark_d as i32 - gap * 2 - s(38.0, dpi)).max(0);
                let state_fit = ellipsize(&c, &row.state_text, state_font, state_weight, max_state_w.max(s(20.0, dpi)));
                let state_w = c.measure(&state_fit, state_font, state_weight).cx;
                let state_x = row_right - state_pad_r - state_w;
                let label_max = (state_x - text_x - gap).max(0);
                let line_h = c.measure("汉", row_font, W_BODY).cy;
                let ty = top + (g.row_h - line_h) / 2;
                let drawn_w = draw_row_label(
                    &c,
                    dpi,
                    row,
                    text_x,
                    ty,
                    label_max,
                    name_color,
                    name_weight,
                );
                if row.state == "skip" && drawn_w > 0.0 {
                    let strike = blend(C_MUTED, C_SKIP_BG, 0.35);
                    let sy = ty as f32 + line_h as f32 * 0.54;
                    c.line_f(
                        text_x as f32,
                        sy,
                        text_x as f32 + drawn_w,
                        sy,
                        strike,
                        (1.0 * dpi as f32 / 96.0).max(1.0),
                    );
                }
                let state_y = c.vcenter_y(top, g.row_h, state_font, state_weight, false);
                c.text(state_x, state_y, &state_fit, state_color, state_font, state_weight);
                if m.can_retry_admin && row.state == "fail" {
                    hits.push((
                        RECT {
                            left: state_x - s(4.0, dpi),
                            top,
                            right: row_right,
                            bottom,
                        },
                        "retry_admin",
                    ));
                }
            }
            // 列表外框最后画，保证圆角与分隔不遮边。
            stroke_rounded(&c, &list, list_r, C_LINE, state_lw);
        }

        // 底部操作区
        let foot_top = g.footer_top;
        let border_h = s(1.0, dpi).max(1);
        c.fill(
            &RECT {
                left: 0,
                top: foot_top,
                right: g.w,
                bottom: foot_top + border_h,
            },
            C_LINE,
        );

        // 左下：运行态是“查看详情”折叠按钮；完成/失败/权限态是报告/日志链接。
        let left_link = if m.can_view_logs {
            Some(("view_logs", m.footer_left.as_str(), false))
        } else if m.can_view_report {
            Some(("view_report", m.footer_left.as_str(), false))
        } else if m.progress_running {
            Some(("toggle", "查看详情", true))
        } else {
            None
        };
        if let Some((action, label, chevron)) = left_link {
            let hov = hover == Some(action);
            let rc = draw_link(&c, &g, label, hov, chevron, expanded);
            hits.push((rc, action));
        }

        // 右下：完成态/权限态为重启按钮；日志失败为提示文字（点击可重试日志）；
        // 运行态为“不阻塞使用”类提示。
        let right = g.w - g.footer_pad_x;
        if m.can_restart_now {
            let btn_font = line_font(11.5, dpi);
            let gap_btn = s(7.0, dpi);
            let btn_w = |label: &str| c.measure(label, btn_font, W_STRONG).cx + s(24.0, dpi) + s(2.0, dpi);
            let primary_label = match m.countdown_secs {
                Some(secs) => format!("立即重启 · {secs} 秒"),
                None => "立即重启".to_string(),
            };
            let primary_w = btn_w(&primary_label);
            let primary_rc = RECT {
                left: right - primary_w,
                top: g.footer_content_top,
                right,
                bottom: g.footer_content_top + g.btn_h,
            };
            if m.can_later {
                let ghost_label = "稍后重启";
                let ghost_w = btn_w(ghost_label);
                let ghost_rc = RECT {
                    left: primary_rc.left - gap_btn - ghost_w,
                    top: g.footer_content_top,
                    right: primary_rc.left - gap_btn,
                    bottom: g.footer_content_top + g.btn_h,
                };
                draw_button(&c, dpi, &ghost_rc, ghost_label, false, hover == Some("restart_later"));
                hits.push((ghost_rc, "restart_later"));
            }
            draw_button(&c, dpi, &primary_rc, &primary_label, true, hover == Some("restart_now"));
            hits.push((primary_rc, "restart_now"));
        } else if m.can_retry_logs {
            let text = &m.footer_right;
            let font = line_font(11.0, dpi);
            let fitted = ellipsize(&c, text, font, W_BODY, (g.w - g.footer_pad_x * 2 - s(150.0, dpi)).max(s(80.0, dpi)));
            let w = c.measure(&fitted, font, W_BODY).cx;
            let y = c.vcenter_y(g.footer_content_top, g.btn_h, font, W_BODY, false);
            let x = right - w;
            c.text(x, y, &fitted, if hover == Some("retry_logs") { C_DANGER } else { C_WARN }, font, W_BODY);
            hits.push((
                RECT {
                    left: x - s(4.0, dpi),
                    top: g.footer_content_top,
                    right,
                    bottom: g.footer_content_top + g.btn_h,
                },
                "retry_logs",
            ));
        } else {
            let is_run = m.progress_running;
            let weight = if is_run { W_STRONG } else { W_BODY };
            let color = if is_run { C_INK2 } else { C_MUTED };
            let font = line_font(11.0, dpi);
            let fitted = ellipsize(&c, &m.footer_right, font, weight, (g.w - g.footer_pad_x * 2 - s(120.0, dpi)).max(s(80.0, dpi)));
            let w = c.measure(&fitted, font, weight).cx;
            let y = c.vcenter_y(g.footer_content_top, g.btn_h, font, weight, false);
            c.text(right - w, y, &fitted, color, font, weight);
        }
        c.present();
    } else {
        // 状态文件尚未落盘：只显示占位卡片，不闪烁。
        let g = geom_for(dpi, &ToastModel {
            title: "系统优化进行中".into(),
            pill: "进行中".into(),
            tone: ToastTone::Normal,
            progress_pct: 0,
            progress_running: false,
            meta_left: String::new(),
            meta_right: String::new(),
            rows: Vec::new(),
            footer_left: String::new(),
            footer_right: String::new(),
            note: None,
            countdown_secs: None,
            can_restart_now: false,
            can_later: false,
            can_retry_logs: false,
            can_retry_admin: false,
            can_view_logs: false,
            can_view_report: false,
        }, false);
        let c = Canvas::begin(hdc, g.w, g.h, dpi);
        c.set_dark_theme(false);
        c.clear(C_BG);
        let outer = RECT {
            left: 0,
            top: 0,
            right: g.w,
            bottom: g.h,
        };
        stroke_rounded(&c, &outer, s(10.0, dpi), C_BORDER, (dpi as f32 / 96.0).max(1.0));
        c.text(
            g.pad_x,
            g.pad_top + s(14.0, dpi),
            "Palingenesis · 等待收尾状态…",
            C_INK2,
            line_font(13.5, dpi),
            W_BODY,
        );
        c.present();
    }
    let _ = EndPaint(hwnd, &ps);
    ui_g.hits = hits;
    if ui_g
        .hover
        .is_some_and(|a| !ui_g.hits.iter().any(|(_, x)| *x == a))
    {
        ui_g.hover = None;
    }
}

fn current_session() -> u32 {
    unsafe { WTSGetActiveConsoleSessionId() }
}

fn send_command(action: &str) {
    let sid = palingenesis_core::postboot_runtime::current_user_sid().unwrap_or_default();
    let attempt = ui()
        .lock()
        .ok()
        .and_then(|g| g.state.as_ref().map(|s| s.attempt))
        .unwrap_or(1);
    let cmd = postboot::UiCommand {
        action: action.to_string(),
        attempt,
        sid,
        session: current_session(),
        created: String::new(),
    };
    let _ = postboot::write_ui_command(&cmd_dir(), &cmd);
}

fn open_path(path: &std::path::Path) {
    unsafe {
        let wide: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn hit_at(hits: &[(RECT, &'static str)], x: i32, y: i32) -> Option<(&'static str, RECT)> {
    hits.iter()
        .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
        .map(|(r, a)| (*a, *r))
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            let now = Instant::now();
            let mut need_invalidate = false;
            let mut resize: Option<(i32, i32, u32)> = None;
            let mut animating = false;
            if let Ok(mut g) = ui().lock() {
                let poll_due = g
                    .last_poll
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(STATE_POLL_MS));
                if poll_due {
                    g.last_poll = Some(now);
                    let raw = std::fs::read(state_path()).ok();
                    if raw != g.last_raw {
                        g.last_raw = raw;
                        g.state = reload_state();
                        need_invalidate = true;
                    }
                }
                let dpi = g.dpi;
                let expanded = g.expanded;
                if let Some(st) = g.state.as_ref() {
                    let m = model_of(st);
                    let geo = geom_for(dpi, &m, expanded);
                    if geo.w != g.cur_w || geo.h != g.cur_h {
                        resize = Some((geo.w, geo.h, dpi));
                        g.cur_w = geo.w;
                        g.cur_h = geo.h;
                    }
                    animating = has_running_animation(&m);
                }
            }
            if let Some((w, h, dpi)) = resize {
                reposition(hwnd, w, h, dpi);
            }
            if need_invalidate || animating || resize.is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(mut g) = ui().lock() {
                if !g.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    g.tracking_mouse = true;
                }
                let next = g
                    .hits
                    .iter()
                    .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
                    .map(|(_, a)| *a);
                if next != g.hover {
                    g.hover = next;
                    drop(g);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut g) = ui().lock() {
                g.tracking_mouse = false;
                if g.hover.take().is_some() {
                    drop(g);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hit = ui().lock().ok().is_some_and(|g| g.hover.is_some());
            if hit {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            let hit = {
                let mut g = match ui().lock() {
                    Ok(g) => g,
                    Err(_) => return LRESULT(0),
                };
                let hit = hit_at(&g.hits, x, y).map(|(a, _)| a);
                if hit == Some("toggle") {
                    g.expanded = !g.expanded;
                    let expanded = g.expanded;
                    let dpi = g.dpi;
                    let st = postboot::load_state(&state_path()).ok().or_else(|| g.state.clone());
                    let h = st
                        .as_ref()
                        .map(|s| toast_height(dpi, &model_of(s), expanded))
                        .unwrap_or(s(160.0, dpi));
                    let w = s(392.0, dpi);
                    g.cur_w = w;
                    g.cur_h = h;
                    drop(g);
                    reposition(hwnd, w, h, dpi);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                hit
            };
            match hit {
                Some("view_logs") => {
                    let dir = ui()
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.state
                                .as_ref()
                                .and_then(|s| s.log_files.first())
                                .and_then(|f| PathBuf::from(&f.target).parent().map(|p| p.to_path_buf()))
                        })
                        .filter(|p| p.is_dir())
                        .unwrap_or_else(|| PathBuf::from(postboot::LOGS_DIR));
                    open_path(&dir);
                }
                Some("view_report") => {
                    let p = ui()
                        .lock()
                        .ok()
                        .and_then(|g| g.state.as_ref().map(|s| PathBuf::from(&s.final_report_path)))
                        .unwrap_or_else(|| PathBuf::from(postboot::FINAL_REPORT));
                    open_path(&p);
                }
                Some(a) if a != "toggle" => send_command(a),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 通知条 UI 进程入口（`--postboot-ui`）。
pub fn run_postboot_ui() -> i32 {
    unsafe {
        let dpi = crate::platform::system_dpi().max(96);
        let w = s(392.0, dpi);
        let initial_raw = std::fs::read(state_path()).ok();
        let initial_state = reload_state();
        let h0 = initial_state
            .as_ref()
            .map(|st| toast_height(dpi, &model_of(st), true))
            .unwrap_or(s(150.0, dpi));
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PalingenesisPostbootToast");
        // 同一交互会话已有通知条时直接退出，避免 SYSTEM 跨会话检查漏掉时重复注入。
        if FindWindowW(class_name, PCWSTR::null()).is_ok() {
            return 0;
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(hinst.0),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(rgb(0xFF, 0xFF, 0xFF))),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Palingenesis · 系统优化收尾"),
            WS_POPUP,
            0,
            0,
            w,
            h0,
            None,
            None,
            HINSTANCE(hinst.0),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return 1,
        };
        if let Ok(mut g) = ui().lock() {
            g.hwnd = hwnd.0 as usize;
            g.dpi = dpi;
            g.cur_w = w;
            g.cur_h = h0;
            g.state = initial_state;
            g.last_raw = initial_raw;
            g.last_poll = Some(Instant::now());
        }
        reposition(hwnd, w, h0, dpi);
        // 16ms 定时器（约 60fps）：spinner 旋转 / 进度扫光 / 倒计时秒数平滑刷新；
        // 状态文件读取与解析仍限频到 STATE_POLL_MS，避免每帧读盘。
        let _ = SetTimer(hwnd, 1, 16, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}
