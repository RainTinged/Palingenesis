//! 进入系统后的桌面优化通知条（Windows 11 风格浅色主题，非模态右下角、不抢焦点）。
//!
//! 由 SYSTEM worker 通过 WTSQueryUserToken + CreateProcessAsUser 注入当前交互用户会话启动；
//! UI 只读 `C:\ProgramData\Palingenesis\state\postboot.json` 显示状态，点击按钮只写
//! 白名单指令文件（带当前用户 SID / Session / attempt），实际特权动作全在 SYSTEM worker。

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use palingenesis_core::postboot::{self, ToastModel, ToastTone};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

const WIN_W: i32 = 400;
const KICKER_H: i32 = 18;
const TITLE_H: i32 = 24;
const PROGRESS_H: i32 = 8;
const META_H: i32 = 18;
const ROW_H: i32 = 24;
const FOOT_H: i32 = 34;
const PAD: i32 = 14;

// 浅色令牌（权威规格）
const C_BG: u32 = 0xFFFFFF;
const C_BORDER: u32 = 0xD5D7DA;
const C_PRIMARY: u32 = 0x0067C0;
const C_OK: u32 = 0x0F7B0F;
const C_WARN: u32 = 0x9A6700;
const C_DANGER: u32 = 0xC42B1C;
const C_INK: u32 = 0x202020;
const C_INK2: u32 = 0x555555;
const C_INK3: u32 = 0x8A8A8A;
const C_TRACK: u32 = 0xE9EAEC;

fn rgb(rgb: u32) -> COLORREF {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    COLORREF(r | (g << 8) | (b << 16))
}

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
    state: Option<postboot::PostbootState>,
}

fn ui() -> &'static Mutex<UiState> {
    static S: OnceLock<Mutex<UiState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(UiState {
            hwnd: 0,
            expanded: true,
            hits: Vec::new(),
            state: None,
        })
    })
}

fn reload_state() -> Option<postboot::PostbootState> {
    postboot::load_state(&state_path()).ok()
}

fn model_of(st: &postboot::PostbootState) -> ToastModel {
    let elapsed = 0u64;
    st.toast_model(elapsed)
}

fn toast_height(m: &ToastModel, expanded: bool) -> i32 {
    let rows = if expanded { m.rows.len() as i32 * ROW_H } else { 0 };
    let note = if expanded && m.note.is_some() { 18 } else { 0 };
    PAD + KICKER_H + TITLE_H + 6 + PROGRESS_H + 6 + META_H + 8 + rows + note + 8 + FOOT_H + PAD
}

unsafe fn reposition(hwnd: HWND, h: i32) {
    let mut wa = RECT::default();
    let _ = SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(&mut wa as *mut RECT as *mut std::ffi::c_void),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    let x = wa.right - WIN_W - 12;
    let y = wa.bottom - h - 12;
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x.max(wa.left),
        y.max(wa.top),
        WIN_W,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

fn make_font(size: i32, bold: bool) -> HFONT {
    unsafe {
        let name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        CreateFontW(
            -size,
            0,
            0,
            0,
            if bold { 700 } else { 400 },
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            DEFAULT_PITCH.0 as u32,
            PCWSTR(name.as_ptr()),
        )
    }
}

unsafe fn draw_text(hdc: HDC, x: i32, y: i32, w: i32, h: i32, text: &str, color: u32, size: i32, bold: bool, right: bool) {
    let font = make_font(size, bold);
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, rgb(color));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT { left: x, top: y, right: x + w, bottom: y + h };
    let fmt = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | if right { DT_RIGHT } else { DT_LEFT } | DT_NOPREFIX;
    DrawTextW(hdc, &mut wide, &mut r, fmt);
    SelectObject(hdc, old);
    let _ = DeleteObject(font);
}

unsafe fn fill_round_rect(hdc: HDC, r: RECT, fill: u32, border: u32) {
    let brush = CreateSolidBrush(rgb(fill));
    let pen = CreatePen(PS_SOLID, 1, rgb(border));
    let ob = SelectObject(hdc, brush);
    let op = SelectObject(hdc, pen);
    let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, 8, 8);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(brush);
    let _ = DeleteObject(pen);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let bg = CreateSolidBrush(rgb(C_BG));
    FillRect(hdc, &client, bg);
    let _ = DeleteObject(bg);

    let mut g = match ui().lock() {
        Ok(g) => g,
        Err(_) => {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
    };
    let st = reload_state();
    let Some(st) = st else {
        draw_text(hdc, PAD, PAD, WIN_W - PAD * 2, 24, "Palingenesis · 等待收尾状态…", C_INK2, 13, false, false);
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    let m = model_of(&st);
    g.state = Some(st);
    let expanded = g.expanded;
    let mut hits: Vec<(RECT, &'static str)> = Vec::new();
    let w = WIN_W;

    // 顶部强调色条 + 外框
    let accent = match m.tone {
        ToastTone::Ok => C_OK,
        ToastTone::Warn => C_WARN,
        ToastTone::Danger => C_DANGER,
        ToastTone::Normal => C_PRIMARY,
    };
    let frame = RECT { left: 0, top: 0, right: w, bottom: client.bottom };
    let pen = CreatePen(PS_SOLID, 1, rgb(C_BORDER));
    let op = SelectObject(hdc, pen);
    let null_brush = GetStockObject(NULL_BRUSH);
    let ob = SelectObject(hdc, null_brush);
    let _ = Rectangle(hdc, frame.left, frame.top, frame.right, frame.bottom);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);
    let _ = DeleteObject(pen);
    let accent_rc = RECT { left: 0, top: 0, right: 4, bottom: client.bottom };
    let ab = CreateSolidBrush(rgb(accent));
    FillRect(hdc, &accent_rc, ab);
    let _ = DeleteObject(ab);

    let mut y = PAD;
    // 图标 P
    let icon = RECT { left: PAD, top: y, right: PAD + 30, bottom: y + 30 };
    fill_round_rect(hdc, icon, C_PRIMARY, C_PRIMARY);
    draw_text(hdc, icon.left, icon.top, 30, 30, "P", C_BG, 15, true, false);
    let tx = PAD + 38;
    draw_text(hdc, tx, y, w - tx - PAD, KICKER_H, "Palingenesis · 系统优化收尾器", C_INK3, 11, false, false);
    y += KICKER_H;
    let pill_w = 96;
    draw_text(hdc, tx, y, w - tx - PAD - pill_w - 6, TITLE_H, &m.title, C_INK, 15, true, false);
    let pill_color = match m.tone {
        ToastTone::Ok => C_OK,
        ToastTone::Warn => C_WARN,
        ToastTone::Danger => C_DANGER,
        ToastTone::Normal => C_PRIMARY,
    };
    draw_text(hdc, w - PAD - pill_w, y + 2, pill_w, 20, &m.pill, pill_color, 11, true, true);
    y += TITLE_H + 6;

    // 进度条
    let track = RECT { left: PAD, top: y, right: w - PAD, bottom: y + PROGRESS_H };
    let tb = CreateSolidBrush(rgb(C_TRACK));
    FillRect(hdc, &track, tb);
    let _ = DeleteObject(tb);
    let fill_w = ((w - PAD * 2) * m.progress_pct as i32 / 100).max(0);
    let fill = RECT { left: PAD, top: y, right: PAD + fill_w, bottom: y + PROGRESS_H };
    let fb = CreateSolidBrush(rgb(accent));
    FillRect(hdc, &fill, fb);
    let _ = DeleteObject(fb);
    y += PROGRESS_H + 6;
    draw_text(hdc, PAD, y, 200, META_H, &m.meta_left, C_INK2, 11, false, false);
    draw_text(hdc, w - PAD - 200, y, 200, META_H, &m.meta_right, C_INK3, 11, false, true);
    y += META_H + 8;

    // 任务列表（展开）
    if expanded {
        for row in &m.rows {
            let (mark, mark_color) = match row.state.as_str() {
                "done" => ("✓", C_OK),
                "fail" => ("×", C_DANGER),
                "skip" => ("–", C_INK3),
                "run" => ("●", C_PRIMARY),
                _ => ("○", C_INK3),
            };
            draw_text(hdc, PAD, y, 18, ROW_H, mark, mark_color, 12, true, false);
            let name = match &row.detail {
                Some(d) if !d.is_empty() => format!("{} · {}", row.name, d),
                _ => row.name.clone(),
            };
            draw_text(hdc, PAD + 20, y, w - PAD * 2 - 20 - 110, ROW_H, &name, C_INK, 12, false, false);
            let sc = match row.state.as_str() {
                "fail" => C_DANGER,
                "done" => C_OK,
                "run" => C_PRIMARY,
                _ => C_INK3,
            };
            draw_text(hdc, w - PAD - 112, y, 112, ROW_H, &row.state_text, sc, 11, false, true);
            y += ROW_H;
        }
        if let Some(note) = &m.note {
            draw_text(hdc, PAD, y, w - PAD * 2, 18, note, C_INK3, 10, false, false);
        }
    }

    // 底部操作区
    let foot_y = client.bottom - PAD - FOOT_H + 4;
    let toggle_label = if expanded { "收起详情" } else { "查看详情" };
    let toggle_rc = RECT { left: PAD, top: foot_y, right: PAD + 76, bottom: foot_y + 26 };
    draw_text(hdc, toggle_rc.left, toggle_rc.top, 76, 26, toggle_label, C_PRIMARY, 12, true, false);
    hits.push((toggle_rc, "toggle"));

    // 右侧按钮/提示
    if m.can_restart_now {
        let later = RECT { left: w - PAD - 188, top: foot_y, right: w - PAD - 100, bottom: foot_y + 26 };
        fill_round_rect(hdc, later, C_BG, C_BORDER);
        draw_text(hdc, later.left, later.top, 88, 26, "稍后重启", C_INK, 11, true, false);
        hits.push((later, "restart_later"));
        let now = RECT { left: w - PAD - 92, top: foot_y, right: w - PAD, bottom: foot_y + 26 };
        fill_round_rect(hdc, now, C_PRIMARY, C_PRIMARY);
        // 倒计时仍在任务行/标题显示；按钮文案固定为“立即重启”。
        draw_text(hdc, now.left, now.top, 92, 26, "立即重启", C_BG, 11, true, false);
        hits.push((now, "restart_now"));
    } else if m.can_retry_logs {
        let retry = RECT { left: w - PAD - 108, top: foot_y, right: w - PAD, bottom: foot_y + 26 };
        fill_round_rect(hdc, retry, C_PRIMARY, C_PRIMARY);
        draw_text(hdc, retry.left, retry.top, 108, 26, "重试日志回写", C_BG, 11, true, false);
        hits.push((retry, "retry_logs"));
    } else if m.can_retry_admin {
        let retry = RECT { left: w - PAD - 116, top: foot_y, right: w - PAD, bottom: foot_y + 26 };
        fill_round_rect(hdc, retry, C_PRIMARY, C_PRIMARY);
        draw_text(hdc, retry.left, retry.top, 116, 26, "以管理员重试", C_BG, 11, true, false);
        hits.push((retry, "retry_admin"));
    } else {
        draw_text(hdc, w - PAD - 220, foot_y, 220, 26, &m.footer_right, C_INK3, 11, false, true);
    }
    // 日志/报告链接（footer_left 由按钮替代；失败/完成态给查看链接）
    if m.can_view_logs {
        let rc = RECT { left: PAD + 84, top: foot_y, right: PAD + 160, bottom: foot_y + 26 };
        draw_text(hdc, rc.left, rc.top, 76, 26, "查看日志", C_PRIMARY, 11, true, false);
        hits.push((rc, "view_logs"));
    } else if m.can_view_report {
        let rc = RECT { left: PAD + 84, top: foot_y, right: PAD + 160, bottom: foot_y + 26 };
        draw_text(hdc, rc.left, rc.top, 76, 26, "查看报告", C_PRIMARY, 11, true, false);
        hits.push((rc, "view_report"));
    }
    g.hits = hits;
    let _ = EndPaint(hwnd, &ps);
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
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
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

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            // 任务状态变化后行数可能变化：按最新状态重算通知条高度（仍贴右下角、不抢焦点）。
            if let Ok(st) = postboot::load_state(&state_path()) {
                let expanded = ui().lock().map(|g| g.expanded).unwrap_or(true);
                let h = toast_height(&model_of(&st), expanded);
                reposition(hwnd, h);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut g = match ui().lock() {
                Ok(g) => g,
                Err(_) => return LRESULT(0),
            };
            let hit = g
                .hits
                .iter()
                .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
                .map(|(_, a)| *a);
            match hit {
                Some("toggle") => {
                    g.expanded = !g.expanded;
                    let h = g
                        .state
                        .as_ref()
                        .map(|s| toast_height(&model_of(s), g.expanded))
                        .unwrap_or(160);
                    let hwnd = HWND(g.hwnd as *mut std::ffi::c_void);
                    drop(g);
                    reposition(hwnd, h);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                Some("view_logs") => {
                    // 根据 state.log_files 的首个归档文件父目录打开；为空再回退 LOGS_DIR。
                    let dir = g
                        .state
                        .as_ref()
                        .and_then(|s| s.log_files.first())
                        .and_then(|f| PathBuf::from(&f.target).parent().map(|p| p.to_path_buf()))
                        .filter(|p| p.is_dir())
                        .unwrap_or_else(|| PathBuf::from(postboot::LOGS_DIR));
                    drop(g);
                    open_path(&dir);
                }
                Some("view_report") => {
                    let p = ui()
                        .lock()
                        .ok()
                        .and_then(|g| g.state.as_ref().map(|s| PathBuf::from(&s.final_report_path)))
                        .unwrap_or_else(|| PathBuf::from(postboot::FINAL_REPORT));
                    drop(g);
                    open_path(&p);
                }
                Some(a) => {
                    drop(g);
                    send_command(a);
                }
                None => {}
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
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("PalingenesisPostbootToast");
        // 同一交互会话已有通知条时直接退出，避免 SYSTEM 跨会话检查漏掉时重复注入。
        if FindWindowW(class_name, PCWSTR::null()).is_ok() {
            return 0;
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(hinst.0),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(rgb(C_BG)),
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
            WIN_W,
            220,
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
        }
        let h = reload_state()
            .map(|s| toast_height(&model_of(&s), true))
            .unwrap_or(180);
        reposition(hwnd, h);
        let _ = SetTimer(hwnd, 1, 500, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}
