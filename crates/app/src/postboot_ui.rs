//! 进入系统后的桌面优化收尾通知条（08 Bento 卡片设计稿）。
//!
//! 由 SYSTEM worker 通过 WTSQueryUserToken + CreateProcessAsUser 注入当前交互用户会话启动；
//! UI 只读 `C:\ProgramData\Palingenesis\state\postboot.json` 显示状态，点击按钮只写
//! 白名单指令文件（带当前用户 SID / Session / attempt），实际特权动作全在 SYSTEM worker。
//!
//! 绘制使用与主程序相同的 CPU 光栅画布（tiny-skia + swash），保证抗锯齿圆角、字体与
//! 分层配色和设计稿一致；窗口按系统 DPI 缩放，不拉伸位图。

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use palingenesis_core::postboot::{self, PostbootState, ToastModel, ToastRow, ToastTone};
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

// 08 Bento 设计稿色板（COLORREF 0x00BBGGRR）。
const C_CARD_BG: u32 = rgb(0xF1, 0xF4, 0xF8);
const C_CARD_BORDER: u32 = rgb(0xD8, 0xDE, 0xE6);
const C_TILE_BG: u32 = rgb(0xFF, 0xFF, 0xFF);
const C_TILE_BORDER: u32 = rgb(0xE1, 0xE5, 0xEA);
const C_INK: u32 = rgb(0x20, 0x20, 0x20);
const C_INK2: u32 = rgb(0x5D, 0x60, 0x66);
const C_ROW_INK: u32 = rgb(0x4A, 0x4D, 0x52);
const C_TITLE_INK: u32 = rgb(0x3A, 0x3D, 0x42);
const C_MUTED: u32 = rgb(0x71, 0x75, 0x7C);
const C_MUTED2: u32 = rgb(0x8A, 0x90, 0x99);
const C_TITLE_SEP: u32 = rgb(0xED, 0xF0, 0xF3);
const C_ROW_SEP: u32 = rgb(0xF2, 0xF4, 0xF6);
const C_CHIP_BG: u32 = rgb(0xEF, 0xF2, 0xF6);
const C_TRACK: u32 = rgb(0xE8, 0xED, 0xF2);
const C_BORDER: u32 = rgb(0xD5, 0xD7, 0xDA);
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

/// 96 DPI 设计线宽 → 当前 DPI 设备线宽（至少 1 设备像素）。
fn stroke_w(v: f32, dpi: u32) -> f32 {
    (v * dpi as f32 / 96.0).max(1.0)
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

fn tone_accent(tone: ToastTone) -> u32 {
    match tone {
        ToastTone::Normal => C_PRIMARY,
        ToastTone::Ok => C_OK,
        ToastTone::Warn => C_WARN,
        ToastTone::Danger => C_DANGER,
    }
}

fn tone_soft(tone: ToastTone) -> u32 {
    match tone {
        ToastTone::Normal => C_ACCENT_SOFT,
        ToastTone::Ok => C_OK_SOFT,
        ToastTone::Warn => C_WARN_SOFT,
        ToastTone::Danger => C_DANGER_SOFT,
    }
}

fn tone_line(tone: ToastTone) -> u32 {
    match tone {
        ToastTone::Normal => C_ACCENT_LINE,
        ToastTone::Ok => C_OK_LINE,
        ToastTone::Warn => C_WARN_LINE,
        ToastTone::Danger => C_DANGER_LINE,
    }
}

/// 当前任务高亮条（live tile）的渐变起止色与边框色。
fn tone_live(tone: ToastTone) -> (u32, u32, u32) {
    match tone {
        ToastTone::Normal => (
            rgb(0xF4, 0xFA, 0xFF),
            rgb(0xEA, 0xF4, 0xFD),
            rgb(0xC7, 0xDF, 0xF4),
        ),
        ToastTone::Ok => (
            rgb(0xF5, 0xFC, 0xF5),
            rgb(0xEA, 0xF6, 0xEA),
            rgb(0xCD, 0xE7, 0xCD),
        ),
        ToastTone::Warn => (
            rgb(0xFF, 0xFB, 0xF4),
            rgb(0xFF, 0xF4, 0xE5),
            rgb(0xF0, 0xD8, 0xA7),
        ),
        ToastTone::Danger => (
            rgb(0xFF, 0xF7, 0xF6),
            rgb(0xFD, 0xEC, 0xEA),
            rgb(0xF0, 0xB9, 0xB2),
        ),
    }
}

#[derive(Clone, Copy)]
struct Geom {
    dpi: u32,
    w: i32,
    h: i32,
    head: RECT,
    stat_l: RECT,
    stat_r: RECT,
    live: Option<RECT>,
    next: Option<RECT>,
    /// 列表卡顶部的逻辑坐标（用于按设计稿逐行累加后统一取整，避免 DPI 取整漂移）。
    next_top_logical: f32,
    foot: RECT,
}

fn live_row(m: &ToastModel) -> Option<&ToastRow> {
    m.live_index.and_then(|i| m.rows.get(i))
}

fn live_has_mini(m: &ToastModel, row: &ToastRow) -> bool {
    m.can_retry_admin && row.state == "fail"
}

/// live 高度（逻辑像素）：与设计稿 `tile padding 10px + border 1px`、
/// 20px 图标、两行文字 / 带 mini 按钮的右侧列取最大一致。
fn live_height(row: &ToastRow, m: &ToastModel) -> f32 {
    let has_detail = row
        .detail
        .as_deref()
        .is_some_and(|d| !d.is_empty());
    let main_h = 15.525 + if has_detail { 3.0 + 14.0 } else { 0.0 };
    let side_h = if live_has_mini(m, row) {
        14.0 + 5.0 + 20.0
    } else {
        14.0
    };
    let content_h = 20.0_f32.max(main_h).max(side_h);
    content_h + 22.0
}

/// 左统计卡高度（含 4px 进度条）；右卡无进度条，永远不高于左卡。
fn stat_tile_height(small: bool) -> f32 {
    let value_lh = if small {
        2.0 + 16.675
    } else {
        21.85
    };
    13.5 + 3.0 + value_lh + 7.0 + 4.0 + 6.0 + 14.0 + 22.0
}

fn geom_for(dpi: u32, m: &ToastModel, expanded: bool) -> Geom {
    let w = s(392.0, dpi);
    // 容器 border 1 + padding 8 = 9；内容宽 374；两列 gap 7。
    let inner_l = 9.0_f32;
    let inner_r = 383.0_f32;
    let col_w = (inner_r - inner_l - 7.0) / 2.0;
    let col1_r = inner_l + col_w;
    let col2_l = col1_r + 7.0;

    let live = live_row(m);
    let list_rows = m
        .rows
        .len()
        .saturating_sub(usize::from(m.live_index.is_some_and(|i| i < m.rows.len())));
    let show_next = (expanded || !m.progress_running) && list_rows > 0;

    let stat_h = stat_tile_height(m.stat_left_small).max(stat_tile_height(m.stat_right_small));
    let live_h = live.map(|r| live_height(r, m)).unwrap_or(0.0);
    let next_h = if show_next {
        48.0 + 26.0 * list_rows as f32
    } else {
        0.0
    };

    let mut y = 9.0_f32;
    let head_top = y;
    let head_bot = y + 54.0;
    y = head_bot + 7.0;
    let stat_top = y;
    let stat_bot = y + stat_h;
    y = stat_bot + 7.0;
    let live_bounds = if live.is_some() {
        let t = y;
        let b = y + live_h;
        y = b + 7.0;
        Some((t, b))
    } else {
        None
    };
    let next_bounds = if show_next {
        let t = y;
        let b = y + next_h;
        y = b + 7.0;
        Some((t, b))
    } else {
        None
    };
    let foot_top = y;
    let foot_bot = y + 34.0;
    let total_h = foot_bot + 9.0;

    let h = s(total_h, dpi).max(1);
    let rect = |l: f32, t: f32, r: f32, b: f32| RECT {
        left: s(l, dpi),
        top: s(t, dpi),
        right: s(r, dpi),
        bottom: s(b, dpi),
    };
    Geom {
        dpi,
        w,
        h,
        head: rect(inner_l, head_top, inner_r, head_bot),
        stat_l: rect(inner_l, stat_top, col1_r, stat_bot),
        stat_r: rect(col2_l, stat_top, inner_r, stat_bot),
        live: live_bounds.map(|(t, b)| rect(inner_l, t, inner_r, b)),
        next: next_bounds.map(|(t, b)| rect(inner_l, t, inner_r, b)),
        next_top_logical: next_bounds.map(|(t, _)| t).unwrap_or(0.0),
        foot: rect(inner_l, foot_top, inner_r, foot_bot),
    }
}

fn placeholder_geom(dpi: u32) -> Geom {
    let w = s(392.0, dpi);
    let h = s(72.0, dpi);
    let rect = |l: f32, t: f32, r: f32, b: f32| RECT {
        left: s(l, dpi),
        top: s(t, dpi),
        right: s(r, dpi),
        bottom: s(b, dpi),
    };
    let head = rect(9.0, 9.0, 383.0, 63.0);
    Geom {
        dpi,
        w,
        h,
        head,
        stat_l: RECT::default(),
        stat_r: RECT::default(),
        live: None,
        next: None,
        next_top_logical: 0.0,
        foot: RECT::default(),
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
}

/// CSS 字号/行高对应的字体像素（Canvas 文本大小必须是整数）。
fn line_font(base_font: f32, dpi: u32) -> i32 {
    s(base_font, dpi).max(8)
}

/// 向下取整字号（仅用于标题 13.5px：四舍五入到 14px 会让长标题比浏览器更早省略）。
fn line_font_floor(base_font: f32, dpi: u32) -> i32 {
    ((base_font * dpi as f32 / 96.0).floor() as i32).max(8)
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

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

fn tile_shell(c: &Canvas, rc: &RECT, dpi: u32, fill: u32, border: u32) {
    let r = s(9.0, dpi);
    c.round_rect(rc, fill, fill, r);
    stroke_rounded(c, rc, r, border, stroke_w(1.0, dpi));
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

fn draw_mark(
    c: &Canvas,
    cx: f32,
    cy: f32,
    d: f32,
    state: &str,
    tone: ToastTone,
    time_ms: u64,
    lw: f32,
) {
    match state {
        "run" => {
            let (base, active) = match tone {
                ToastTone::Normal => (C_ACCENT_LINE, C_PRIMARY),
                ToastTone::Ok => (C_OK_LINE, C_OK),
                ToastTone::Warn => (C_WARN_LINE, C_WARN),
                ToastTone::Danger => (C_DANGER_LINE, C_DANGER),
            };
            let r = (d / 2.0 - lw / 2.0).max(1.0);
            let ri = r.round() as i32;
            let cxi = cx.round() as i32;
            let cyi = cy.round() as i32;
            c.arc(cxi, cyi, ri, lw, 0.0, 360.0, base, 255);
            let rot = (time_ms % 1000) as f32 / 1000.0 * 360.0;
            c.arc(cxi, cyi, ri, lw, rot - 45.0, 90.0, active, 255);
        }
        "done" => {
            circle_border(c, cx, cy, d, C_OK_SOFT, C_OK, lw);
            let u = d * 0.75 / 12.0;
            let icon_lw = (d * 0.095).max(1.2);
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
            let icon_lw = (d * 0.095).max(1.2);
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
        "skip" => {
            c.dot_f(cx, cy, d, C_TILE_BG);
            let r = (d / 2.0 - lw / 2.0).max(1.0);
            let ri = r.round() as i32;
            let cxi = cx.round() as i32;
            let cyi = cy.round() as i32;
            for i in 0..8 {
                c.arc(cxi, cyi, ri, lw, i as f32 * 45.0, 27.0, C_MUTED2, 255);
            }
            let half = (d * 0.21).max(2.0);
            let icon_lw = (d * 0.11).max(1.2);
            c.line_f(cx - half, cy, cx + half, cy, C_MUTED2, icon_lw);
        }
        _ => {
            circle_border(c, cx, cy, d, C_TILE_BG, C_MARK_BORDER, lw);
        }
    }
}

fn draw_pill(c: &Canvas, m: &ToastModel, g: &Geom) {
    let dpi = g.dpi;
    let show_dot = m.progress_running;
    let font = line_font(10.5, dpi);
    let text_w = c.measure(&m.pill, font, W_STRONG).cx;
    let dot = if show_dot { s(5.0, dpi) } else { 0 };
    let dot_gap = if show_dot { s(5.0, dpi) } else { 0 };
    let pad_x = s(8.0, dpi);
    let border = stroke_w(1.0, dpi);
    let h = s(21.0, dpi);
    let w = text_w + dot + dot_gap + pad_x * 2 + s(2.0, dpi);
    let right = g.head.right - s(12.0, dpi);
    let rc = RECT {
        left: right - w,
        top: g.head.top + (g.head.bottom - g.head.top - h) / 2,
        right,
        bottom: g.head.top + (g.head.bottom - g.head.top - h) / 2 + h,
    };
    let fill = tone_soft(m.tone);
    let border_c = tone_line(m.tone);
    let fg = tone_accent(m.tone);
    let radius = h / 2;
    c.round_rect(&rc, fill, fill, radius);
    stroke_rounded(c, &rc, radius, border_c, border);
    let cy = (rc.top + rc.bottom) as f32 / 2.0;
    let mut tx = rc.left + s(9.0, dpi);
    if show_dot {
        let d = s(5.0, dpi) as f32;
        let cx = tx as f32 + d / 2.0;
        let outer = d + 6.0 * dpi as f32 / 96.0;
        c.dot_f(cx, cy, outer, blend(fg, fill, 0.12));
        c.dot_f(cx, cy, d, fg);
        tx += s(5.0, dpi) + s(5.0, dpi);
    }
    let y = c.vcenter_y(rc.top, h, font, W_STRONG, false);
    c.text(tx, y, &m.pill, fg, font, W_STRONG);
}

fn header_logo_rect(g: &Geom) -> RECT {
    let dpi = g.dpi;
    let d = s(34.0, dpi);
    let left = g.head.left + s(12.0, dpi);
    let top = g.head.top + (g.head.bottom - g.head.top - d) / 2;
    RECT {
        left,
        top,
        right: left + d,
        bottom: top + d,
    }
}

fn draw_header(c: &Canvas, g: &Geom, m: &ToastModel) {
    let dpi = g.dpi;
    tile_shell(c, &g.head, dpi, C_TILE_BG, C_TILE_BORDER);
    let logo = header_logo_rect(g);
    c.image_png(APP_ICON_PNG, &logo);

    // pill 宽度与 draw_pill 保持一致，用于给标题让位。
    let pill_font = line_font(10.5, dpi);
    let pill_text_w = c.measure(&m.pill, pill_font, W_STRONG).cx;
    let pill_dot = if m.progress_running {
        s(5.0, dpi) + s(5.0, dpi)
    } else {
        0
    };
    let pill_w = pill_text_w + pill_dot + s(16.0, dpi) + s(2.0, dpi);
    let main_left = logo.right + s(10.0, dpi);
    let main_right = (g.head.right - s(12.0, dpi) - pill_w - s(10.0, dpi)).max(main_left + 1);

    let inner_top = g.head.top + s(10.0, dpi);
    let kicker_lh = s(14.175, dpi);
    let kicker_rc = RECT {
        left: main_left,
        top: inner_top,
        right: main_right,
        bottom: inner_top + kicker_lh,
    };
    c.text_ellipsis(
        &kicker_rc,
        "Palingenesis · 系统优化收尾器",
        C_MUTED,
        line_font(10.5, dpi),
        W_BODY,
        false,
    );
    let title_top = inner_top + kicker_lh + s(1.0, dpi);
    let title_rc = RECT {
        left: main_left,
        top: title_top,
        right: main_right,
        bottom: title_top + s(18.225, dpi),
    };
    c.text_ellipsis(
        &title_rc,
        &m.title,
        C_INK,
        line_font_floor(13.5, dpi),
        W_TITLE,
        false,
    );
    draw_pill(c, m, g);
}

/// 右统计卡（无进度条，仅标签 + 主值 + 说明）。
#[allow(clippy::too_many_arguments)]
fn draw_stat_tile(
    c: &Canvas,
    dpi: u32,
    rc: &RECT,
    label: &str,
    value: &str,
    unit: Option<&str>,
    small: bool,
    sub: &str,
) {
    tile_shell(c, rc, dpi, C_TILE_BG, C_TILE_BORDER);
    let inner_l = rc.left + s(12.0, dpi);
    let inner_r = rc.right - s(12.0, dpi);
    let inner_w = (inner_r - inner_l).max(0);
    if inner_w <= 0 {
        return;
    }
    let content_top = rc.top + s(11.0, dpi);

    let label_lh = s(13.5, dpi);
    let label_rc = RECT {
        left: inner_l,
        top: content_top,
        right: inner_r,
        bottom: content_top + label_lh,
    };
    c.text_ellipsis(&label_rc, label, C_MUTED, line_font(10.0, dpi), W_BODY, false);

    let extra = if small { s(2.0, dpi) } else { 0 };
    let value_top = content_top + label_lh + s(3.0, dpi) + extra;
    let value_lh = s(if small { 16.675 } else { 21.85 }, dpi);
    if small {
        let rc_v = RECT {
            left: inner_l,
            top: value_top,
            right: inner_r,
            bottom: value_top + value_lh,
        };
        c.text_ellipsis(
            &rc_v,
            value,
            C_INK,
            line_font(14.5, dpi),
            W_TITLE,
            false,
        );
    } else {
        let big_font = line_font(19.0, dpi);
        let fitted = ellipsize(c, value, big_font, W_TITLE, inner_w);
        let big_w = c.measure(&fitted, big_font, W_TITLE).cx;
        let y = c.vcenter_y(value_top, value_lh, big_font, W_TITLE, false);
        c.text(inner_l, y, &fitted, C_INK, big_font, W_TITLE);
        if let Some(unit) = unit {
            let rem = inner_w - big_w - s(4.0, dpi);
            if rem > 0 {
                let ufont = line_font(11.0, dpi);
                let ufit = ellipsize(c, unit, ufont, W_BODY, rem);
                if !ufit.is_empty() {
                    let gap = c.measure(" ", big_font, W_TITLE).cx.max(s(3.0, dpi));
                    let base = c.baseline_of(y, big_font, W_TITLE);
                    c.text_baseline(
                        inner_l + big_w + gap,
                        base,
                        &ufit,
                        C_MUTED2,
                        ufont,
                        W_BODY,
                        false,
                    );
                }
            }
        }
    }

    let sub_top = value_top + value_lh + s(6.0, dpi);
    let sub_lh = s(14.0, dpi);
    let sub_rc = RECT {
        left: inner_l,
        top: sub_top,
        right: inner_r,
        bottom: sub_top + sub_lh,
    };
    c.text_ellipsis(
        &sub_rc,
        sub,
        C_MUTED,
        line_font(10.0, dpi),
        W_BODY,
        false,
    );
}

/// 左统计卡（含 4px 进度条与运行态扫光）。
#[allow(clippy::too_many_arguments)]
fn draw_stat_tile_progress(
    c: &Canvas,
    dpi: u32,
    rc: &RECT,
    label: &str,
    value: &str,
    unit: Option<&str>,
    small: bool,
    sub: &str,
    pct: u32,
    tone: ToastTone,
    progress_running: bool,
    time_ms: u64,
) {
    tile_shell(c, rc, dpi, C_TILE_BG, C_TILE_BORDER);
    let inner_l = rc.left + s(12.0, dpi);
    let inner_r = rc.right - s(12.0, dpi);
    let inner_w = (inner_r - inner_l).max(0);
    if inner_w <= 0 {
        return;
    }
    let content_top = rc.top + s(11.0, dpi);

    let label_lh = s(13.5, dpi);
    let label_rc = RECT {
        left: inner_l,
        top: content_top,
        right: inner_r,
        bottom: content_top + label_lh,
    };
    c.text_ellipsis(&label_rc, label, C_MUTED, line_font(10.0, dpi), W_BODY, false);

    let extra = if small { s(2.0, dpi) } else { 0 };
    let value_top = content_top + label_lh + s(3.0, dpi) + extra;
    let value_lh = s(if small { 16.675 } else { 21.85 }, dpi);
    if small {
        let rc_v = RECT {
            left: inner_l,
            top: value_top,
            right: inner_r,
            bottom: value_top + value_lh,
        };
        c.text_ellipsis(&rc_v, value, C_INK, line_font(14.5, dpi), W_TITLE, false);
    } else {
        let big_font = line_font(19.0, dpi);
        let fitted = ellipsize(c, value, big_font, W_TITLE, inner_w);
        let big_w = c.measure(&fitted, big_font, W_TITLE).cx;
        let y = c.vcenter_y(value_top, value_lh, big_font, W_TITLE, false);
        c.text(inner_l, y, &fitted, C_INK, big_font, W_TITLE);
        if let Some(unit) = unit {
            let rem = inner_w - big_w - s(4.0, dpi);
            if rem > 0 {
                let ufont = line_font(11.0, dpi);
                let ufit = ellipsize(c, unit, ufont, W_BODY, rem);
                if !ufit.is_empty() {
                    let gap = c.measure(" ", big_font, W_TITLE).cx.max(s(3.0, dpi));
                    let base = c.baseline_of(y, big_font, W_TITLE);
                    c.text_baseline(
                        inner_l + big_w + gap,
                        base,
                        &ufit,
                        C_MUTED2,
                        ufont,
                        W_BODY,
                        false,
                    );
                }
            }
        }
    }

    // 进度条
    let track_top = value_top + value_lh + s(7.0, dpi);
    let track_h = s(4.0, dpi).max(2);
    let track = RECT {
        left: inner_l,
        top: track_top,
        right: inner_r,
        bottom: track_top + track_h,
    };
    let radius = track_h / 2;
    c.round_rect(&track, C_TRACK, C_TRACK, radius);
    let fill_w = (inner_w * pct.min(100) as i32 / 100).max(0);
    if fill_w > 0 {
        let fill = RECT {
            left: inner_l,
            top: track_top,
            right: inner_l + fill_w,
            bottom: track_top + track_h,
        };
        let accent = tone_accent(tone);
        c.round_rect(&fill, accent, accent, radius);
        if progress_running && fill_w > s(8.0, dpi) {
            let band_w = (fill_w as f32 * 0.42).max(4.0);
            let phase = (time_ms % 1800) as f32 / 1800.0;
            let band_cx = -band_w / 2.0 + phase * (fill_w as f32 + band_w);
            c.round_rect_sheen(&fill, radius, band_cx, band_w, C_TILE_BG, 148);
        }
    }

    let sub_top = track_top + track_h + s(6.0, dpi);
    let sub_lh = s(14.0, dpi);
    let sub_rc = RECT {
        left: inner_l,
        top: sub_top,
        right: inner_r,
        bottom: sub_top + sub_lh,
    };
    c.text_ellipsis(&sub_rc, sub, C_MUTED, line_font(10.0, dpi), W_BODY, false);
}

fn draw_live_tile(
    c: &Canvas,
    g: &Geom,
    rc: &RECT,
    row: &ToastRow,
    m: &ToastModel,
    time_ms: u64,
    hover: Option<&'static str>,
    hits: &mut Vec<(RECT, &'static str)>,
) {
    let dpi = g.dpi;
    let radius = s(9.0, dpi);
    let (c1, c2, border) = tone_live(m.tone);
    // CSS linear-gradient(155deg, c1, c2)：按实际宽高计算渐变方向端点。
    let rw = (rc.right - rc.left) as f32;
    let rh = (rc.bottom - rc.top) as f32;
    let dir_x = 155.0_f32.to_radians().sin();
    let dir_y = -155.0_f32.to_radians().cos();
    let len = (rw * dir_x.abs() + rh * dir_y.abs()).max(1.0);
    let from = (
        0.5 - dir_x * len / (2.0 * rw),
        0.5 - dir_y * len / (2.0 * rh),
    );
    let to = (1.0 - from.0, 1.0 - from.1);
    c.round_rect_gradient(rc, radius, c1, c2, from, to);
    stroke_rounded(c, rc, radius, border, stroke_w(1.0, dpi));

    let inner_l = rc.left + s(12.0, dpi);
    let inner_r = rc.right - s(12.0, dpi);
    let content_top = rc.top + s(11.0, dpi);
    let content_bottom = rc.bottom - s(11.0, dpi);
    let content_h = (content_bottom - content_top).max(1);

    let mark_d = s(20.0, dpi);
    let mark_lw = stroke_w(2.0, dpi);
    let mark_cx = inner_l as f32 + mark_d as f32 / 2.0;
    let mark_cy = content_top as f32 + content_h as f32 / 2.0;
    draw_mark(c, mark_cx, mark_cy, mark_d as f32, &row.state, m.tone, time_ms, mark_lw);

    let state_font = line_font(10.5, dpi);
    let (state_color, state_weight) = match row.state.as_str() {
        "run" => (tone_accent(m.tone), W_STRONG),
        "done" => (C_OK, W_BODY),
        "fail" => (C_DANGER, W_BODY),
        "skip" => (C_MUTED2, W_BODY),
        _ => (C_MUTED, W_BODY),
    };
    let mut state_text = row.state_text.clone();
    if row.state == "run" && row.name == "180 秒重启倒计时" {
        if let Some(secs) = m.countdown_secs {
            state_text = format!("倒计时中 · {secs} 秒");
        }
    }
    let state_max = (inner_r - inner_l - mark_d - s(18.0, dpi) - s(70.0, dpi)).max(s(70.0, dpi));
    let state_fit = ellipsize(c, &state_text, state_font, state_weight, state_max);
    let state_w = c.measure(&state_fit, state_font, state_weight).cx;
    let state_lh = s(14.0, dpi);

    let mini = live_has_mini(m, row);
    let mini_font = line_font(10.0, dpi);
    let mini_label = "以管理员重试";
    let mini_w = if mini {
        c.measure(mini_label, mini_font, W_STRONG).cx + s(14.0, dpi) + s(2.0, dpi)
    } else {
        0
    };
    let mini_h = s(20.0, dpi);
    let side_w = state_w.max(mini_w);
    let side_h = if mini {
        state_lh + s(5.0, dpi) + mini_h
    } else {
        state_lh
    };
    let side_top = content_top + (content_h - side_h) / 2;

    // 右侧状态 + 可选 mini 按钮
    let state_x = inner_r - state_w;
    let state_y = c.vcenter_y(side_top, state_lh, state_font, state_weight, false);
    c.text(state_x, state_y, &state_fit, state_color, state_font, state_weight);
    if mini {
        let mini_top = side_top + state_lh + s(5.0, dpi);
        let mini_rc = RECT {
            left: inner_r - mini_w,
            top: mini_top,
            right: inner_r,
            bottom: mini_top + mini_h,
        };
        let fill = if hover == Some("retry_admin") {
            C_ACCENT_SOFT
        } else {
            C_TILE_BG
        };
        let r = s(5.0, dpi);
        c.round_rect(&mini_rc, fill, fill, r);
        stroke_rounded(c, &mini_rc, r, C_ACCENT_LINE, stroke_w(1.0, dpi));
        c.text_center(&mini_rc, mini_label, C_PRIMARY, mini_font, W_STRONG);
        hits.push((mini_rc, "retry_admin"));
    }

    // 主文案
    let main_x = inner_l + mark_d + s(9.0, dpi);
    let main_right = inner_r - side_w - s(9.0, dpi);
    if main_right <= main_x {
        return;
    }
    let has_detail = row
        .detail
        .as_deref()
        .is_some_and(|d| !d.is_empty());
    let name_lh = s(15.525, dpi);
    let detail_lh = s(14.0, dpi);
    let main_h = name_lh + if has_detail { s(3.0, dpi) + detail_lh } else { 0 };
    let main_top = content_top + (content_h - main_h) / 2;
    let name_rc = RECT {
        left: main_x,
        top: main_top,
        right: main_right,
        bottom: main_top + name_lh,
    };
    c.text_ellipsis(
        &name_rc,
        &row.name,
        C_INK,
        line_font(11.5, dpi),
        W_TITLE,
        false,
    );
    if let Some(detail) = row.detail.as_deref().filter(|d| !d.is_empty()) {
        let detail_rc = RECT {
            left: main_x,
            top: main_top + name_lh + s(3.0, dpi),
            right: main_right,
            bottom: main_top + name_lh + s(3.0, dpi) + detail_lh,
        };
        c.text_ellipsis(
            &detail_rc,
            detail,
            C_INK2,
            line_font(10.0, dpi),
            W_BODY,
            false,
        );
    }
}

fn row_state_style(row: &ToastRow, tone: ToastTone) -> (u32, i32) {
    match row.state.as_str() {
        "run" => (tone_accent(tone), W_STRONG),
        "done" => (C_OK, W_STRONG),
        "fail" => (C_DANGER, W_STRONG),
        "skip" => (C_MUTED2, W_BODY),
        _ if row.state_text == "退出后执行" => (C_MUTED2, W_BODY),
        _ => (C_ROW_INK, W_BODY),
    }
}

fn row_name_style(row: &ToastRow) -> (u32, i32) {
    match row.state.as_str() {
        "done" | "fail" | "run" => (C_INK, if row.state == "run" { W_STRONG } else { W_BODY }),
        "skip" => (C_MUTED2, W_BODY),
        _ => (C_ROW_INK, W_BODY),
    }
}

/// 列表行详情是否显示：与 08 Bento 全流程设计稿一致，只保留辅助理解的短详情，
/// 避免长路径/说明在小卡片里挤占主任务名（live 当前任务条始终显示详情）。
fn list_detail_visible(m: &ToastModel, row: &ToastRow) -> bool {
    if row.detail.as_deref().is_none_or(|d| d.is_empty()) {
        return false;
    }
    match row.name.as_str() {
        "更新最终报告（保留日志）"
        | "180 秒重启倒计时"
        | "自销毁软件（保留日志）"
        | "PE 修复箱首次启动自清理" => false,
        "清理任务残留" => {
            m.progress_running && m.footer_right == "强制收尾 · 不阻塞使用"
        }
        "自动登录清理" => !m.progress_running && m.tone == ToastTone::Ok,
        "F2 系统部署中命令" | "F3 首次登录命令" => m.tone != ToastTone::Warn,
        "G9 清空其他硬盘" => !m.progress_running && m.tone == ToastTone::Ok,
        "日志整合与回写" => row.state == "done",
        _ => true,
    }
}

/// 行内「名称（11px）+ · 详情（10px 弱化色）」按基线对齐并省略。
#[allow(clippy::too_many_arguments)]
fn draw_row_label(
    c: &Canvas,
    dpi: u32,
    name: &str,
    detail: Option<&str>,
    text_x: i32,
    row_top: i32,
    row_h: i32,
    max_w: i32,
    name_color: u32,
    name_weight: i32,
) -> f32 {
    if max_w <= 0 {
        return 0.0;
    }
    let name_font = line_font(11.0, dpi);
    let detail_font = line_font(10.0, dpi);
    let name_w = c.measure(name, name_font, name_weight).cx;
    if name_w > max_w {
        let fitted = ellipsize(c, name, name_font, name_weight, max_w);
        if fitted.is_empty() {
            return 0.0;
        }
        let w = c.measure(&fitted, name_font, name_weight).cx;
        let y = c.vcenter_y(row_top, row_h, name_font, name_weight, false);
        c.text(text_x, y, &fitted, name_color, name_font, name_weight);
        return w as f32;
    }
    let y_name = c.vcenter_y(row_top, row_h, name_font, name_weight, false);
    let baseline = c.baseline_of(y_name, name_font, name_weight);
    c.text(text_x, y_name, name, name_color, name_font, name_weight);
    let mut drawn = name_w;
    if let Some(detail) = detail.filter(|d| !d.is_empty()) {
        let detail_text = format!(" · {detail}");
        let rem = max_w - name_w;
        if rem > s(8.0, dpi) {
            let fitted = ellipsize(c, &detail_text, detail_font, name_weight, rem);
            if !fitted.is_empty() {
                let w = c.measure(&fitted, detail_font, name_weight).cx;
                c.text_baseline(
                    text_x + name_w,
                    baseline,
                    &fitted,
                    C_MUTED2,
                    detail_font,
                    name_weight,
                    false,
                );
                drawn += w;
            }
        }
    }
    drawn as f32
}

fn draw_next_tile(c: &Canvas, g: &Geom, rc: &RECT, m: &ToastModel, time_ms: u64) {
    let dpi = g.dpi;
    tile_shell(c, rc, dpi, C_TILE_BG, C_TILE_BORDER);
    let content_l = rc.left + s(13.0, dpi);
    let content_r = rc.right - s(13.0, dpi);
    let content_top = rc.top + s(10.0, dpi);

    // 标题行（padding 1px 1px 7px + border-bottom + margin-bottom 2px）
    let title_top = content_top + s(1.0, dpi);
    let title_h = s(18.0, dpi);
    let title_rc = RECT {
        left: content_l + s(1.0, dpi),
        top: title_top,
        right: content_r - s(1.0, dpi),
        bottom: title_top + title_h,
    };
    let chip_font = line_font(9.5, dpi);
    let chip_text_w = c.measure(&m.list_count, chip_font, W_STRONG).cx;
    let chip_w = chip_text_w + s(14.0, dpi);
    let chip_rc = RECT {
        left: content_r - s(1.0, dpi) - chip_w,
        top: title_top,
        right: content_r - s(1.0, dpi),
        bottom: title_top + title_h,
    };
    let title_text_r = (chip_rc.left - s(8.0, dpi)).max(title_rc.left + 1);
    let title_only = RECT {
        left: title_rc.left,
        top: title_rc.top,
        right: title_text_r,
        bottom: title_rc.bottom,
    };
    c.text_ellipsis(
        &title_only,
        &m.list_title,
        C_TITLE_INK,
        line_font(11.0, dpi),
        W_TITLE,
        false,
    );
    let chip_radius = title_h / 2;
    c.round_rect(&chip_rc, C_CHIP_BG, C_CHIP_BG, chip_radius);
    c.text_center(&chip_rc, &m.list_count, C_MUTED, chip_font, W_STRONG);

    // 标题下分隔线
    let sep_y = s(g.next_top_logical + 36.0, dpi);
    let sep_h = s(1.0, dpi).max(1);
    c.fill(
        &RECT {
            left: content_l,
            top: sep_y,
            right: content_r,
            bottom: sep_y + sep_h,
        },
        C_TITLE_SEP,
    );

    let row_inner_l = rc.left + s(14.0, dpi);
    let row_inner_r = rc.right - s(14.0, dpi);
    let mark_d = s(14.0, dpi);
    let mark_lw = stroke_w(1.25, dpi);
    let gap = s(8.0, dpi);
    let state_font = line_font(10.0, dpi);
    let state_max = s(132.0, dpi).min((row_inner_r - row_inner_l) / 2);

    let mut out_idx = 0usize;
    for (i, row) in m.rows.iter().enumerate() {
        if Some(i) == m.live_index {
            continue;
        }
        let top = s(g.next_top_logical + 39.0 + out_idx as f32 * 26.0, dpi);
        let bottom = s(g.next_top_logical + 39.0 + (out_idx as f32 + 1.0) * 26.0, dpi);
        let row_h = (bottom - top).max(1);
        if out_idx > 0 {
            let sep_h = s(1.0, dpi).max(1);
            c.fill(
                &RECT {
                    left: content_l,
                    top,
                    right: content_r,
                    bottom: top + sep_h,
                },
                C_ROW_SEP,
            );
        }
        let mark_cx = row_inner_l as f32 + mark_d as f32 / 2.0;
        let mark_cy = top as f32 + row_h as f32 / 2.0;
        draw_mark(
            c,
            mark_cx,
            mark_cy,
            mark_d as f32,
            &row.state,
            m.tone,
            time_ms,
            mark_lw,
        );

        let (state_color, state_weight) = row_state_style(row, m.tone);
        let state_fit = ellipsize(c, &row.state_text, state_font, state_weight, state_max);
        let state_w = c.measure(&state_fit, state_font, state_weight).cx;
        let state_x = row_inner_r - state_w;
        let state_y = c.vcenter_y(top, row_h, state_font, state_weight, false);
        c.text(state_x, state_y, &state_fit, state_color, state_font, state_weight);

        let (name_color, name_weight) = row_name_style(row);
        let text_x = row_inner_l + mark_d + gap;
        let label_max = (state_x - gap - text_x).max(0);
        let detail = if list_detail_visible(m, row) {
            row.detail.as_deref()
        } else {
            None
        };
        let _ = draw_row_label(
            c,
            dpi,
            &row.name,
            detail,
            text_x,
            top,
            row_h,
            label_max,
            name_color,
            name_weight,
        );
        out_idx += 1;
    }
}

fn draw_button(
    c: &Canvas,
    dpi: u32,
    rc: &RECT,
    label: &str,
    primary: bool,
    hovered: bool,
) {
    let radius = s(6.0, dpi);
    let font = line_font(11.5, dpi);
    if primary {
        let fill = if hovered { C_PRIMARY_HOVER } else { C_PRIMARY };
        c.round_rect(rc, fill, fill, radius);
        stroke_rounded(c, rc, radius, fill, stroke_w(1.0, dpi));
        c.text_center(rc, label, C_TILE_BG, font, W_STRONG);
    } else {
        let fill = if hovered { C_GHOST_HOVER_BG } else { C_TILE_BG };
        let border = if hovered {
            C_GHOST_HOVER_BORDER
        } else {
            C_BORDER
        };
        c.round_rect(rc, fill, fill, radius);
        stroke_rounded(c, rc, radius, border, stroke_w(1.0, dpi));
        c.text_center(rc, label, C_INK, font, W_STRONG);
    }
}

fn draw_link(
    c: &Canvas,
    g: &Geom,
    label: &str,
    hovered: bool,
    chevron: bool,
    expanded: bool,
) -> (RECT, i32) {
    let dpi = g.dpi;
    let content_top = g.foot.top + s(4.0, dpi);
    let content_h = s(29.0, dpi);
    let font = line_font(11.0, dpi);
    let color = if hovered { C_LINK_HOVER } else { C_PRIMARY };
    let sz = c.measure(label, font, W_STRONG);
    let x = g.foot.left + s(3.0, dpi);
    let y = c.vcenter_y(content_top, content_h, font, W_STRONG, false);
    c.text(x, y, label, color, font, W_STRONG);
    let mut total_w = sz.cx;
    if chevron {
        let icon = s(10.0, dpi);
        let ix = x + sz.cx + s(4.0, dpi);
        let iy = content_top + (content_h - icon) / 2;
        let u = icon as f32 / 10.0;
        let pts: [(f32, f32); 3] = if expanded {
            [
                (ix as f32 + 2.0 * u, iy as f32 + 3.6 * u),
                (ix as f32 + 5.0 * u, iy as f32 + 6.6 * u),
                (ix as f32 + 8.0 * u, iy as f32 + 3.6 * u),
            ]
        } else {
            [
                (ix as f32 + 2.0 * u, iy as f32 + 6.4 * u),
                (ix as f32 + 5.0 * u, iy as f32 + 3.4 * u),
                (ix as f32 + 8.0 * u, iy as f32 + 6.4 * u),
            ]
        };
        c.polyline_f(&pts, color, stroke_w(1.4, dpi));
        total_w += s(4.0, dpi) + icon;
    }
    let pad = s(4.0, dpi);
    let hit = RECT {
        left: x - pad,
        top: content_top - pad,
        right: x + total_w + pad,
        bottom: content_top + content_h + pad,
    };
    (hit, total_w)
}

fn draw_footer(
    c: &Canvas,
    g: &Geom,
    m: &ToastModel,
    hover: Option<&'static str>,
    expanded: bool,
    hits: &mut Vec<(RECT, &'static str)>,
) {
    let dpi = g.dpi;
    let content_top = g.foot.top + s(4.0, dpi);
    let btn_h = s(29.0, dpi);
    let left_edge = g.foot.left + s(3.0, dpi);
    let right_edge = g.foot.right - s(3.0, dpi);

    let left_link = if m.can_view_logs {
        Some(("view_logs", m.footer_left.as_str(), false))
    } else if m.can_view_report {
        Some(("view_report", m.footer_left.as_str(), false))
    } else if m.progress_running {
        Some(("toggle", "查看详情", true))
    } else {
        None
    };
    let mut link_end = left_edge;
    if let Some((action, label, chevron)) = left_link {
        let (hit, drawn_w) = draw_link(c, g, label, hover == Some(action), chevron, expanded);
        hits.push((hit, action));
        link_end = left_edge + drawn_w;
    }

    if m.can_restart_now {
        let font = line_font(11.5, dpi);
        let gap_btn = s(7.0, dpi);
        let btn_w = |label: &str| {
            c.measure(label, font, W_STRONG).cx + s(24.0, dpi) + s(2.0, dpi)
        };
        let primary_label = match m.countdown_secs {
            Some(secs) => format!("立即重启 · {secs} 秒"),
            None => "立即重启".to_string(),
        };
        let primary_w = btn_w(&primary_label);
        let primary_rc = RECT {
            left: right_edge - primary_w,
            top: content_top,
            right: right_edge,
            bottom: content_top + btn_h,
        };
        if m.can_later {
            let ghost_label = "稍后重启";
            let ghost_w = btn_w(ghost_label);
            let ghost_rc = RECT {
                left: primary_rc.left - gap_btn - ghost_w,
                top: content_top,
                right: primary_rc.left - gap_btn,
                bottom: content_top + btn_h,
            };
            draw_button(c, dpi, &ghost_rc, ghost_label, false, hover == Some("restart_later"));
            hits.push((ghost_rc, "restart_later"));
        }
        draw_button(c, dpi, &primary_rc, &primary_label, true, hover == Some("restart_now"));
        hits.push((primary_rc, "restart_now"));
    } else if m.can_retry_logs {
        let font = line_font(11.5, dpi);
        let label = "重试日志回写";
        let w = c.measure(label, font, W_STRONG).cx + s(24.0, dpi) + s(2.0, dpi);
        let rc = RECT {
            left: right_edge - w,
            top: content_top,
            right: right_edge,
            bottom: content_top + btn_h,
        };
        draw_button(c, dpi, &rc, label, true, hover == Some("retry_logs"));
        hits.push((rc, "retry_logs"));
    } else {
        let font = line_font(10.5, dpi);
        let avail = (right_edge - link_end - s(12.0, dpi)).max(0);
        if avail > 0 {
            let fitted = ellipsize(c, &m.footer_right, font, W_STRONG, avail);
            if !fitted.is_empty() {
                let w = c.measure(&fitted, font, W_STRONG).cx;
                let y = c.vcenter_y(content_top, btn_h, font, W_STRONG, false);
                c.text(right_edge - w, y, &fitted, C_INK2, font, W_STRONG);
            }
        }
    }
}

fn draw_placeholder(c: &Canvas, g: &Geom) {
    let dpi = g.dpi;
    let card = RECT {
        left: 0,
        top: 0,
        right: g.w,
        bottom: g.h,
    };
    let r = s(13.0, dpi);
    c.round_rect(&card, C_CARD_BG, C_CARD_BG, r);
    stroke_rounded(c, &card, r, C_CARD_BORDER, stroke_w(1.0, dpi));
    tile_shell(c, &g.head, dpi, C_TILE_BG, C_TILE_BORDER);
    let logo = header_logo_rect(g);
    c.image_png(APP_ICON_PNG, &logo);
    let text_x = logo.right + s(10.0, dpi);
    let rc = RECT {
        left: text_x,
        top: g.head.top + s(10.0, dpi),
        right: g.head.right - s(12.0, dpi),
        bottom: g.head.bottom - s(10.0, dpi),
    };
    c.text_ellipsis(
        &rc,
        "Palingenesis · 等待收尾状态…",
        C_INK2,
        line_font(13.5, dpi),
        W_BODY,
        false,
    );
}

fn draw_frame(
    c: &Canvas,
    g: &Geom,
    m: &ToastModel,
    expanded: bool,
    hover: Option<&'static str>,
    hits: &mut Vec<(RECT, &'static str)>,
) {
    let dpi = g.dpi;
    let time_ms = now_ms();
    c.set_dark_theme(false);
    // 分层窗口：卡片外保持 alpha=0，由 UpdateLayeredWindow 按逐像素 alpha 与桌面合成，
    // 圆角边缘和 1px 描边才不会像 SetWindowRgn 那样出现锯齿。
    c.clear_transparent();
    let card = RECT {
        left: 0,
        top: 0,
        right: g.w,
        bottom: g.h,
    };
    let card_r = s(13.0, dpi);
    c.round_rect(&card, C_CARD_BG, C_CARD_BG, card_r);
    stroke_rounded(c, &card, card_r, C_CARD_BORDER, stroke_w(1.0, dpi));

    draw_header(c, g, m);
    draw_stat_tile_progress(
        c,
        dpi,
        &g.stat_l,
        &m.stat_left_label,
        &m.stat_left_value,
        m.stat_left_unit.as_deref(),
        m.stat_left_small,
        &m.stat_left_sub,
        m.progress_pct,
        m.tone,
        m.progress_running,
        time_ms,
    );
    draw_stat_tile(
        c,
        dpi,
        &g.stat_r,
        &m.stat_right_label,
        &m.stat_right_value,
        m.stat_right_unit.as_deref(),
        m.stat_right_small,
        &m.stat_right_sub,
    );
    if let (Some(live_rc), Some(row)) = (g.live, live_row(m)) {
        draw_live_tile(c, g, &live_rc, row, m, time_ms, hover, hits);
    }
    if let Some(next_rc) = g.next {
        draw_next_tile(c, g, &next_rc, m, time_ms);
    }
    draw_footer(c, g, m, hover, expanded, hits);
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
        draw_frame(&c, &g, m, expanded, hover, &mut hits);
        c.present_layered(hwnd);
    } else {
        // 状态文件尚未落盘：只显示占位卡片，不闪烁。
        let g = placeholder_geom(dpi);
        let c = Canvas::begin(hdc, g.w, g.h, dpi);
        c.set_dark_theme(false);
        c.clear_transparent();
        draw_placeholder(&c, &g);
        c.present_layered(hwnd);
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
                    let h = g
                        .state
                        .as_ref()
                        .map(|s| geom_for(dpi, &model_of(s), expanded).h)
                        .unwrap_or_else(|| placeholder_geom(dpi).h);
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
            .map(|st| geom_for(dpi, &model_of(st), true).h)
            .unwrap_or_else(|| placeholder_geom(dpi).h);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PalingenesisPostbootToast");
        // 同一交互会话已有通知条时直接退出，避免 SYSTEM 跨会话检查漏掉时重复注入。
        if FindWindowW(class_name, PCWSTR::null()).is_ok() {
            return 0;
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(hinst.0),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(COLORREF(C_CARD_BG)),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        // WS_EX_LAYERED + UpdateLayeredWindow：圆角外缘逐像素 alpha 抗锯齿。
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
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
        let _ = InvalidateRect(hwnd, None, false);
        let _ = UpdateWindow(hwnd);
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

#[cfg(test)]
mod tests {
    use super::*;
    use palingenesis_core::postboot::{PostbootPlan, TaskKind, TaskStatus};

    fn zero_plan() -> PostbootPlan {
        PostbootPlan {
            attempt: 1,
            ..Default::default()
        }
    }

    fn all_open_plan() -> PostbootPlan {
        PostbootPlan {
            attempt: 1,
            hook_f2: true,
            hook_f3: true,
            unattended: true,
            pe_rescue: true,
            g9: true,
            has_advanced: true,
            ..Default::default()
        }
    }

    fn finish_core_ok(st: &mut PostbootState) {
        st.log_verified = true;
        st.final_report_written = true;
        let kinds: Vec<TaskKind> = st
            .tasks
            .iter()
            .map(|t| t.kind)
            .filter(|k| !matches!(k, TaskKind::RestartCountdown | TaskKind::SelfDelete))
            .collect();
        for k in kinds {
            st.set_task(k, TaskStatus::Done, "完成", None);
        }
    }

    fn fullflow_models() -> Vec<(&'static str, ToastModel)> {
        let mut out = Vec::new();

        let st = PostbootState::new(zero_plan());
        out.push(("A1-0of5-log", st.toast_model(0)));

        let mut st = PostbootState::new(zero_plan());
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        out.push(("A2-1of5-cleanup", st.toast_model(0)));

        let mut st = PostbootState::new(zero_plan());
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::CleanupResidue, TaskStatus::Done, "完成", None);
        out.push(("A3-2of5-report", st.toast_model(0)));

        let mut st = PostbootState::new(zero_plan());
        finish_core_ok(&mut st);
        st.begin_countdown();
        out.push(("B1-done-countdown", st.toast_model(38)));

        let mut st = PostbootState::new(zero_plan());
        finish_core_ok(&mut st);
        st.begin_countdown();
        st.cancel_countdown();
        out.push(("B2-done-cancelled", st.toast_model(38)));

        let mut st = PostbootState::new(all_open_plan());
        finish_core_ok(&mut st);
        st.begin_countdown();
        out.push(("B3-done-10", st.toast_model(38)));

        let mut st = PostbootState::new(zero_plan());
        st.mark_log_failure("拒绝访问");
        st.log_errors.push("空间不足".into());
        out.push(("C1-log-failed", st.toast_model(10)));

        let plan = PostbootPlan {
            attempt: 1,
            unattended: true,
            g9: true,
            has_advanced: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        st.final_report_written = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::AutoLogonClean, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::FinalReport, TaskStatus::Done, "完成", None);
        st.mark_permission_skipped("任务注册被策略阻止");
        out.push(("C2-permission", st.toast_model(10)));

        let mut st = PostbootState::new(all_open_plan());
        st.set_task(TaskKind::HookF2, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::HookF3, TaskStatus::Running, "", None);
        out.push(("D1-f3-running", st.toast_model(4)));

        let plan = PostbootPlan {
            attempt: 1,
            g9: true,
            has_advanced: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::G9ClearDisks, TaskStatus::Running, "", None);
        out.push(("D2-g9", st.toast_model(4)));

        let plan = PostbootPlan {
            attempt: 1,
            merge_d: true,
            d_letter: "D".into(),
            has_advanced: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::MergeD, TaskStatus::Running, "", None);
        out.push(("D3-merge-d", st.toast_model(4)));

        let plan = PostbootPlan {
            attempt: 1,
            escort: true,
            has_advanced: true,
            ..Default::default()
        };
        let mut st = PostbootState::new(plan);
        st.log_verified = true;
        st.set_task(TaskKind::LogArchive, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::EscortCopy, TaskStatus::Done, "完成", None);
        st.set_task(TaskKind::EscortWipe, TaskStatus::Running, "", None);
        out.push(("D4-escort", st.toast_model(4)));

        out
    }

    #[test]
    fn bento_geometry_covers_fullflow_states() {
        for (name, m) in fullflow_models() {
            let g = geom_for(96, &m, true);
            assert_eq!(g.w, 392, "{name}");
            assert_eq!(g.head.left, 9, "{name}");
            assert_eq!(g.head.right, 383, "{name}");
            assert!(g.h > 200, "{name}");
            assert!(g.live.is_some(), "{name} 应有当前任务条");
            assert!(g.next.is_some(), "{name} 应有任务列表卡");
            let live = live_row(&m).unwrap();
            assert!(!live.name.is_empty(), "{name}");
            // 列表卡高度必须容纳除 live 外的所有行。
            let list_rows = m
                .rows
                .len()
                .saturating_sub(usize::from(m.live_index.is_some()));
            let next = g.next.unwrap();
            assert_eq!(next.bottom - next.top, 48 + 26 * list_rows as i32, "{name}");
            // 运行中折叠详情会隐藏列表卡并整体变矮；完成/异常态仍显示列表。
            let collapsed = geom_for(96, &m, false);
            if m.progress_running {
                assert!(collapsed.next.is_none(), "{name}");
                assert!(collapsed.h < g.h, "{name}");
            } else {
                assert!(collapsed.next.is_some(), "{name}");
                assert_eq!(collapsed.h, g.h, "{name}");
            }
        }
    }

    #[test]
    #[ignore]
    fn layered_present_updates_hidden_window() {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                64,
                64,
                None,
                None,
                HINSTANCE(hinst.0),
                None,
            )
            .expect("create hidden layered window");
            let m = &fullflow_models()[0].1;
            let g = geom_for(96, m, true);
            let c = Canvas::begin(HDC(std::ptr::null_mut()), g.w, g.h, 96);
            let mut hits = Vec::new();
            draw_frame(&c, &g, m, true, None, &mut hits);
            assert!(c.present_layered(hwnd), "UpdateLayeredWindow 应成功");
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn bento_hits_wire_every_footer_and_retry_action() {
        for (name, m) in fullflow_models() {
            let g = geom_for(96, &m, true);
            let c = unsafe { Canvas::begin(HDC(std::ptr::null_mut()), g.w, g.h, 96) };
            let mut hits = Vec::new();
            draw_frame(&c, &g, &m, true, None, &mut hits);
            let actions: Vec<&str> = hits.iter().map(|(_, a)| *a).collect();
            match name {
                n if n.starts_with('A') || n.starts_with('D') => {
                    assert!(actions.contains(&"toggle"), "{name}: {actions:?}");
                }
                "B1-done-countdown" => {
                    assert!(actions.contains(&"view_report"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_later"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_now"), "{name}: {actions:?}");
                }
                "B2-done-cancelled" => {
                    assert!(actions.contains(&"view_report"), "{name}: {actions:?}");
                    assert!(!actions.contains(&"restart_later"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_now"), "{name}: {actions:?}");
                }
                "B3-done-10" => {
                    assert!(actions.contains(&"view_report"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_later"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_now"), "{name}: {actions:?}");
                }
                "C1-log-failed" => {
                    assert!(actions.contains(&"view_logs"), "{name}: {actions:?}");
                    assert!(actions.contains(&"retry_logs"), "{name}: {actions:?}");
                    assert!(!actions.contains(&"restart_now"), "{name}: {actions:?}");
                }
                "C2-permission" => {
                    assert!(actions.contains(&"view_report"), "{name}: {actions:?}");
                    assert!(actions.contains(&"retry_admin"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_later"), "{name}: {actions:?}");
                    assert!(actions.contains(&"restart_now"), "{name}: {actions:?}");
                }
                _ => {}
            }
        }
    }
}
