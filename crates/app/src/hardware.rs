//! 硬件信息页：「硬件护照」紧凑版。
//!
//! 版式按真实外壳 1000×680（内容区 768 逻辑 px）设计，卡片圆角 / 阴影 / 强调色沿用全站令牌。
//! 顶部一张深色本机系统主卡 + 四张浅色事实卡；下方仍是每块磁盘一张卡，字段与语义不变。
//! 只用 Canvas 现有软件光栅化能力：渐变、半透明、圆弧、裁剪都由 Canvas 提供；无 GPU / WebView。

use windows::Win32::Foundation::RECT;

use crate::format::{cap_text, gib1};

use palingenesis_core::hw::{
    CpuInfo, InstalledOs, MemoryInfo, OsInfo, PartInfo, PartKind, PartStyle, Snapshot, VolumeRef,
};
use palingenesis_ui::canvas::Canvas;
use palingenesis_ui::sprites::SpriteId;
use palingenesis_ui::theme::{brighten, rgb, Theme, W_BODY, W_MEDIUM, W_STRONG, W_TITLE};
use palingenesis_ui::widgets::{self, BtnState, BtnVariant};

use crate::sem;
use crate::state::{Action, AppState, ElemKind, HwHit};

const HERO_TOP: u32 = rgb(0x0D, 0x1F, 0x32);
const HERO_BOTTOM: u32 = rgb(0x13, 0x42, 0x5C);
const HERO_CARD_BORDER: u32 = rgb(0x28, 0x47, 0x5D);
const HERO_INK: u32 = rgb(0xF4, 0xFA, 0xFF);
const HERO_EDITION: u32 = rgb(0xDD, 0xEA, 0xF5);
const HERO_KICKER: u32 = rgb(0xC1, 0xD5, 0xE5);
const HERO_FAINT: u32 = rgb(0x8C, 0xA8, 0xBD);
const HERO_VALUE: u32 = rgb(0xD2, 0xE4, 0xF1);
const HERO_DIVIDER: u32 = rgb(0x2B, 0x47, 0x5E);
const HERO_BADGE_BG: u32 = rgb(0x21, 0x41, 0x59);
const HERO_BADGE_LINE: u32 = rgb(0x3D, 0x5C, 0x73);
const HERO_CHIP_BG: u32 = rgb(0x1C, 0x3C, 0x54);
const HERO_ACCENT_BG: u32 = rgb(0x0E, 0x2A, 0x33);
const HERO_ACCENT_LINE: u32 = rgb(0x15, 0x5E, 0x6E);
const HERO_ACCENT_INK: u32 = rgb(0x22, 0xD3, 0xEE);
const HERO_WARN_BG: u32 = rgb(0x3A, 0x2A, 0x0E);
const HERO_WARN_LINE: u32 = rgb(0x6B, 0x4A, 0x12);
const HERO_WARN_INK: u32 = rgb(0xFB, 0xBF, 0x24);
const ARC_CYAN: u32 = rgb(0x5A, 0xC3, 0xDF);
const ARC_TRACK: u32 = rgb(0x43, 0x7E, 0x97);
const ARC_INK: u32 = rgb(0x9F, 0xD4, 0xE6);
const ARC_CYAN_DIM: u32 = rgb(0x4E, 0x7B, 0x8E);
const ARC_TRACK_DIM: u32 = rgb(0x2E, 0x46, 0x56);
const ARC_INK_DIM: u32 = rgb(0x6E, 0x88, 0x98);
const SYS_ROW_BG: u32 = rgb(0x10, 0x13, 0x1C);
const SYS_RADIO_LINE: u32 = rgb(0x52, 0x6D, 0x82);
const SYS_TAG_LINE_SEL: u32 = rgb(0x1F, 0x6F, 0x80);

const CPU_BG: u32 = rgb(0xEA, 0xF2, 0xFF);
const CPU_FG: u32 = rgb(0x2A, 0x67, 0xD8);
const FW_BG: u32 = rgb(0xE5, 0xF6, 0xF0);
const FW_FG: u32 = rgb(0x0C, 0x7D, 0x61);
const MEM_BG: u32 = rgb(0xEE, 0xF1, 0xFF);
const MEM_FG: u32 = rgb(0x51, 0x64, 0xD9);
const STORAGE_BG: u32 = rgb(0xEA, 0xF2, 0xF7);
const STORAGE_FG: u32 = rgb(0x3B, 0x67, 0x87);

const NEUTRAL_BG: u32 = rgb(0xF2, 0xF5, 0xF6);
const RING_TRACK: u32 = rgb(0xE8, 0xEE, 0xF3);
const RING_A: u32 = rgb(0x64, 0x79, 0xED);
const RING_B: u32 = rgb(0x2D, 0x91, 0xD9);

const TABLE_BG: u32 = rgb(0xFA, 0xFC, 0xFC);
const TABLE_SEP: u32 = rgb(0xED, 0xF2, 0xF2);
const TABLE_HEAD: u32 = rgb(0x5D, 0x71, 0x82);
const TABLE_CELL: u32 = rgb(0x43, 0x5B, 0x70);
const FS_BG: u32 = rgb(0xEF, 0xF3, 0xF5);
const FS_LINE: u32 = rgb(0xE2, 0xE9, 0xEC);
const FS_TXT: u32 = rgb(0x46, 0x5E, 0x73);

const SYSTEM_BORDER: u32 = rgb(0xE8, 0xDF, 0xCF);
const WARM_ICON_BG: u32 = rgb(0xFF, 0xF8, 0xEB);
const WARM_ICON_LINE: u32 = rgb(0xF1, 0xDF, 0xC0);
const WARM_ICON_FG: u32 = rgb(0xA1, 0x6C, 0x17);
const WARM_TINT: u32 = rgb(0xFB, 0xEF, 0xDC);
const DRIVE_BLUE_A: u32 = rgb(0x9D, 0xB6, 0xCB);
const DRIVE_BLUE_B: u32 = rgb(0x78, 0x98, 0xB3);
const DRIVE_GREY_A: u32 = rgb(0xC3, 0xC7, 0xCA);
const DRIVE_GREY_B: u32 = rgb(0xA8, 0xAF, 0xB5);

const TIP_BG: u32 = rgb(0x13, 0x26, 0x3A);
const TIP_INK: u32 = rgb(0xF2, 0xF8, 0xFC);
const TIP_META: u32 = rgb(0xB9, 0xCD, 0xDC);

const SHEEN_BLUE: u32 = rgb(0x77, 0xAE, 0xFF);
const SHEEN_CYAN: u32 = rgb(0xC4, 0xEF, 0xFA);

const GI: f64 = 1024.0 * 1024.0 * 1024.0;
const SCAN_MS: f32 = 1180.0;

fn rc(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

#[inline]
fn z(t: &Theme, v: i32) -> i32 {
    t.px(v)
}

/// 硬件页专用的分类色/面板色：浅色主题保持原稿色值，深色主题换成同色相的深底变体。
/// 通用的语义/中性色（正文、描边、提示条等）仍直接取自 `Theme` 令牌。
#[inline]
fn pick(t: &Theme, light: u32, dark: u32) -> u32 {
    if t.is_dark {
        dark
    } else {
        light
    }
}

fn cpu_bg(t: &Theme) -> u32 {
    pick(t, CPU_BG, rgb(0x16, 0x2A, 0x42))
}
fn cpu_fg(t: &Theme) -> u32 {
    pick(t, CPU_FG, rgb(0x7C, 0xB6, 0xFF))
}
fn fw_bg(t: &Theme) -> u32 {
    pick(t, FW_BG, rgb(0x12, 0x2E, 0x28))
}
fn fw_fg(t: &Theme) -> u32 {
    pick(t, FW_FG, rgb(0x5C, 0xD6, 0xB4))
}
fn mem_bg(t: &Theme) -> u32 {
    pick(t, MEM_BG, rgb(0x1D, 0x22, 0x40))
}
fn mem_fg(t: &Theme) -> u32 {
    pick(t, MEM_FG, rgb(0x9C, 0xA8, 0xFF))
}
fn storage_bg(t: &Theme) -> u32 {
    pick(t, STORAGE_BG, rgb(0x18, 0x2A, 0x36))
}
fn storage_fg(t: &Theme) -> u32 {
    pick(t, STORAGE_FG, rgb(0x7C, 0xB0, 0xD0))
}
fn neutral_bg(t: &Theme) -> u32 {
    pick(t, NEUTRAL_BG, rgb(0x1C, 0x21, 0x2E))
}
fn table_bg(t: &Theme) -> u32 {
    pick(t, TABLE_BG, rgb(0x10, 0x13, 0x1D))
}
fn table_head(t: &Theme) -> u32 {
    pick(t, TABLE_HEAD, rgb(0x8D, 0x96, 0xAB))
}
fn table_cell(t: &Theme) -> u32 {
    pick(t, TABLE_CELL, rgb(0xB6, 0xBF, 0xCE))
}
fn fs_bg(t: &Theme) -> u32 {
    pick(t, FS_BG, rgb(0x20, 0x26, 0x36))
}
fn fs_line(t: &Theme) -> u32 {
    pick(t, FS_LINE, rgb(0x2E, 0x36, 0x4A))
}
fn fs_txt(t: &Theme) -> u32 {
    pick(t, FS_TXT, rgb(0xB6, 0xC3, 0xD4))
}
fn system_border(t: &Theme) -> u32 {
    pick(t, SYSTEM_BORDER, rgb(0x5A, 0x46, 0x24))
}
fn warm_tint(t: &Theme) -> u32 {
    pick(t, WARM_TINT, rgb(0x3A, 0x2C, 0x16))
}
fn warm_icon_bg(t: &Theme) -> u32 {
    pick(t, WARM_ICON_BG, rgb(0x33, 0x28, 0x12))
}
fn warm_icon_line(t: &Theme) -> u32 {
    pick(t, WARM_ICON_LINE, rgb(0x55, 0x42, 0x20))
}
fn warm_icon_fg(t: &Theme) -> u32 {
    pick(t, WARM_ICON_FG, rgb(0xE0, 0xA9, 0x3A))
}
fn drive_blue(t: &Theme) -> (u32, u32) {
    (
        pick(t, DRIVE_BLUE_A, rgb(0x5A, 0x7A, 0x99)),
        pick(t, DRIVE_BLUE_B, rgb(0x44, 0x62, 0x80)),
    )
}
fn drive_grey(t: &Theme) -> (u32, u32) {
    (
        pick(t, DRIVE_GREY_A, rgb(0x7A, 0x83, 0x8E)),
        pick(t, DRIVE_GREY_B, rgb(0x60, 0x69, 0x74)),
    )
}

#[inline]
fn ease(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.and_then(|v| {
        let v = v.trim().to_string();
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    })
}

// ---------- 容量 / 名称格式化（与旧硬件页同口径） ----------

fn compact_gb(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        let v = bytes as f64 / GI;
        if bytes.is_multiple_of(1 << 30) {
            format!("{} GB", bytes >> 30)
        } else {
            format!("{v:.1} GB")
        }
    } else {
        format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn total_text(bytes: u64) -> String {
    let g = bytes as f64 / GI;
    if g >= 1024.0 {
        format!("{:.2} TB", g / 1024.0)
    } else {
        format!("{g:.0} GB")
    }
}

fn split_num_unit(text: &str) -> (&str, &str) {
    match text.find(' ') {
        Some(i) => (&text[..i], text[i + 1..].trim()),
        None => (text, ""),
    }
}

fn part_color(kind: PartKind) -> u32 {
    match kind {
        PartKind::Esp => sem::ESP,
        PartKind::Msr => sem::MSR,
        PartKind::System => sem::SYS,
        PartKind::Data => sem::DATA,
        PartKind::Recovery => sem::REC,
        PartKind::Other => sem::OTH,
    }
}

fn part_name_kind(p: &PartInfo, kind: PartKind) -> String {
    if let Some(c) = p.letter {
        return format!("{c}:");
    }
    match kind {
        PartKind::Esp => "ESP".to_string(),
        PartKind::Msr => "MSR".to_string(),
        PartKind::Recovery => "恢复".to_string(),
        PartKind::System => "系统".to_string(),
        PartKind::Data => "数据".to_string(),
        PartKind::Other => "分区".to_string(),
    }
}

/// 版本胶囊的统一口径：Build + UBR（桌面与 PE 共用）。缺少 Build 时不显示。
fn build_badge_text(os: &OsInfo) -> Option<String> {
    let b = os
        .build
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())?;
    Some(match os.ubr {
        Some(u) => format!("Build {b}.{u}"),
        None => format!("Build {b}"),
    })
}

fn disk_letter_text(disk: u32, letter: Option<char>) -> String {
    match letter {
        Some(c) => format!("磁盘 {disk} · {c}:"),
        None => format!("磁盘 {disk}"),
    }
}

fn volume_disk_text(v: &VolumeRef) -> String {
    disk_letter_text(v.disk, v.letter)
}

fn os_secondary(title: &str, os: &OsInfo) -> Option<String> {
    os.edition
        .as_deref()
        .map(|e| edition_text(e, title))
        .filter(|e| !e.is_empty() && !title.eq_ignore_ascii_case(e))
}

fn installed_title(item: &InstalledOs) -> String {
    if item.partial {
        return "Windows".to_string();
    }
    let title = os_title(&item.os);
    match os_secondary(&title, &item.os) {
        Some(ed) => format!("{title} {ed}"),
        None => title,
    }
}

fn installed_meta(item: &InstalledOs) -> String {
    let mut parts = Vec::new();
    if item.partial {
        parts.push("版本信息读取失败".to_string());
    } else if let Some(v) = item
        .os
        .display_version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        parts.push(format!("版本 {v}"));
    }
    if let Some(b) = build_badge_text(&item.os) {
        parts.push(b);
    }
    if let Some(a) = item.os.arch {
        parts.push(a.label().to_string());
    }
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(" · ")
    }
}

fn sys_row_bg(t: &Theme) -> u32 {
    pick(t, rgb(0xF7, 0xF9, 0xFB), SYS_ROW_BG)
}

struct SysListMetrics {
    rows_h: i32,
    view_h: i32,
    max_scroll: i32,
}

/// 多系统切换弹层的列表可视高度：最多 4 行（含 8px 行距），其余在列表内滚动。
fn sys_list_metrics(n: usize, row_h: i32, row_gap: i32, max_view_h: i32) -> SysListMetrics {
    let n_i = n as i32;
    let rows_h = n_i * row_h + (n_i - 1).max(0) * row_gap;
    let view_h = rows_h.min(max_view_h);
    SysListMetrics {
        rows_h,
        view_h,
        max_scroll: (rows_h - view_h).max(0),
    }
}

fn sys_radio_line(t: &Theme) -> u32 {
    pick(t, rgb(0x8A, 0x93, 0xA0), SYS_RADIO_LINE)
}

fn intersect_rect(a: &RECT, b: &RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

fn part_id(disk: u32, idx: usize) -> u64 {
    ((disk as u64) << 32) | idx as u64
}

fn line_h(c: &Canvas, s: &str, size: i32, weight: i32) -> i32 {
    c.measure(s, size, weight).cy
}

/// 在一个行盒内让不同字号共享同一基线。
fn box_base(c: &Canvas, top: i32, h: i32, size: i32, weight: i32, mono: bool) -> i32 {
    let y = c.vcenter_y(top, h, size, weight, mono);
    if mono {
        c.baseline_of_mono(y, size, weight)
    } else {
        c.baseline_of(y, size, weight)
    }
}

// ---------- 拓扑图标（全部走 Canvas，不依赖字体 / PNG，PE 可用） ----------

enum Icon {
    Monitor,
    Chip,
    Shield,
    Memory,
    Stack,
    Drive,
    Check,
    LockOpen,
    LockClosed,
}

fn icon(c: &Canvas, kind: Icon, x: i32, y: i32, s: i32, color: u32) {
    let lw = (s / 11).max(1);
    let mid = s / 2;
    match kind {
        Icon::Monitor => {
            let body = rc(
                x + s * 7 / 100,
                y + s * 10 / 100,
                s * 86 / 100,
                s * 60 / 100,
            );
            c.round_stroke(&body, color, (s / 7).max(2), lw);
            c.line(
                x + mid,
                y + s * 70 / 100,
                x + mid,
                y + s * 86 / 100,
                color,
                lw,
            );
            c.line(
                x + s * 32 / 100,
                y + s * 86 / 100,
                x + s * 68 / 100,
                y + s * 86 / 100,
                color,
                lw,
            );
        }
        Icon::Chip => {
            let body = rc(
                x + s * 26 / 100,
                y + s * 26 / 100,
                s * 48 / 100,
                s * 48 / 100,
            );
            c.round_stroke(&body, color, (s / 7).max(2), lw);
            let inner = rc(
                x + s * 40 / 100,
                y + s * 40 / 100,
                s * 20 / 100,
                s * 20 / 100,
            );
            c.round_stroke(&inner, color, (s / 10).max(1), lw);
            for k in [35, 50, 65] {
                let p = s * k / 100;
                c.line(x + p, y + s * 10 / 100, x + p, y + s * 26 / 100, color, lw);
                c.line(x + p, y + s * 74 / 100, x + p, y + s * 90 / 100, color, lw);
                c.line(x + s * 10 / 100, y + p, x + s * 26 / 100, y + p, color, lw);
                c.line(x + s * 74 / 100, y + p, x + s * 90 / 100, y + p, color, lw);
            }
        }
        Icon::Shield => {
            c.polyline(
                &[
                    (x + mid, y + s * 8 / 100),
                    (x + s * 82 / 100, y + s * 22 / 100),
                    (x + s * 82 / 100, y + s * 49 / 100),
                    (x + s * 68 / 100, y + s * 72 / 100),
                    (x + mid, y + s * 90 / 100),
                    (x + s * 32 / 100, y + s * 72 / 100),
                    (x + s * 18 / 100, y + s * 49 / 100),
                    (x + s * 18 / 100, y + s * 22 / 100),
                    (x + mid, y + s * 8 / 100),
                ],
                color,
                lw,
            );
            c.polyline(
                &[
                    (x + s * 33 / 100, y + s * 51 / 100),
                    (x + s * 46 / 100, y + s * 63 / 100),
                    (x + s * 70 / 100, y + s * 37 / 100),
                ],
                color,
                lw,
            );
        }
        Icon::Memory => {
            let body = rc(
                x + s * 8 / 100,
                y + s * 30 / 100,
                s * 84 / 100,
                s * 40 / 100,
            );
            c.round_stroke(&body, color, (s / 9).max(2), lw);
            for k in [25, 50, 75] {
                let p = s * k / 100;
                c.line(x + p, y + s * 15 / 100, x + p, y + s * 30 / 100, color, lw);
                c.line(x + p, y + s * 70 / 100, x + p, y + s * 85 / 100, color, lw);
            }
            for k in [38, 62] {
                let p = s * k / 100;
                c.line(x + p, y + s * 43 / 100, x + p, y + s * 57 / 100, color, lw);
            }
        }
        Icon::Stack => {
            for k in [16, 42, 68] {
                let r = rc(
                    x + s * 13 / 100,
                    y + s * k / 100,
                    s * 74 / 100,
                    s * 17 / 100,
                );
                c.round_stroke(&r, color, (s / 9).max(2), lw);
                c.line(
                    x + s * 24 / 100,
                    y + s * (k + 8) / 100,
                    x + s * 29 / 100,
                    y + s * (k + 8) / 100,
                    color,
                    lw,
                );
            }
        }
        Icon::Drive => {
            let body = rc(
                x + s * 10 / 100,
                y + s * 22 / 100,
                s * 80 / 100,
                s * 56 / 100,
            );
            c.round_stroke(&body, color, (s / 8).max(2), lw);
            c.line(
                x + s * 10 / 100,
                y + s * 62 / 100,
                x + s * 90 / 100,
                y + s * 62 / 100,
                color,
                lw,
            );
            c.line(
                x + s * 24 / 100,
                y + s * 75 / 100,
                x + s * 33 / 100,
                y + s * 75 / 100,
                color,
                lw,
            );
            c.line(
                x + s * 50 / 100,
                y + s * 38 / 100,
                x + s * 72 / 100,
                y + s * 38 / 100,
                color,
                lw,
            );
            c.line(
                x + s * 38 / 100,
                y + s * 48 / 100,
                x + s * 72 / 100,
                y + s * 48 / 100,
                color,
                lw,
            );
        }
        Icon::Check => {
            c.polyline(
                &[
                    (x + s * 18 / 100, y + s * 52 / 100),
                    (x + s * 40 / 100, y + s * 74 / 100),
                    (x + s * 82 / 100, y + s * 25 / 100),
                ],
                color,
                lw,
            );
        }
        Icon::LockOpen => {
            let body = rc(
                x + s * 20 / 100,
                y + s * 43 / 100,
                s * 60 / 100,
                s * 40 / 100,
            );
            c.round_stroke(&body, color, (s / 8).max(2), lw);
            c.arc(
                x + s * 50 / 100,
                y + s * 42 / 100,
                s * 24 / 100,
                lw as f32,
                180.0,
                150.0,
                color,
                255,
            );
        }
        Icon::LockClosed => {
            let body = rc(
                x + s * 20 / 100,
                y + s * 43 / 100,
                s * 60 / 100,
                s * 40 / 100,
            );
            c.round_stroke(&body, color, (s / 8).max(2), lw);
            c.arc(
                x + s * 50 / 100,
                y + s * 43 / 100,
                s * 21 / 100,
                lw as f32,
                180.0,
                180.0,
                color,
                255,
            );
        }
    }
}

fn draw_refresh(c: &Canvas, cx: i32, cy: i32, s: i32, color: u32, angle: f32) {
    let r = s * 36 / 100;
    let lw = (s * 10 / 100).max(1) as f32;
    c.arc(cx, cy, r, lw, angle, 286.0, color, 255);
    let end = (angle + 286.0 - 90.0).to_radians();
    let ex = cx as f32 + r as f32 * end.cos();
    let ey = cy as f32 + r as f32 * end.sin();
    let tail = end + 90f32.to_radians();
    let len = s * 24 / 100;
    let tx = ex as i32 - (len as f32 * tail.cos()) as i32;
    let ty = ey as i32 - (len as f32 * tail.sin()) as i32;
    c.polyline(
        &[
            (tx, ty),
            (ex as i32, ey as i32),
            (tx + s * 18 / 100, ty + s * 10 / 100),
        ],
        color,
        (s * 10 / 100).max(1),
    );
}

// ---------- 页头：状态胶囊 + 重新扫描 ----------

unsafe fn draw_scan_cluster(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, title_h: i32) {
    let anim_on = app.hw_anim_t0.is_some();
    let busy = app.hw_pending || app.hw.is_none() || anim_on;
    let limited = app
        .hw
        .as_ref()
        .map(|s| {
            s.cpu.brand.is_none()
                || s.board.product.is_none()
                || (s.disks.is_empty() && s.diag.iter().any(|d| d.contains("权限")))
        })
        .unwrap_or(false);
    let (main_txt, meta_txt, dot_col) = if busy {
        (
            "正在读取…",
            if limited { "只读探测" } else { "请稍候" },
            t.warn,
        )
    } else if limited {
        ("部分信息不可用", "PE 精简环境", t.warn)
    } else {
        // 就绪态只保留主状态；快照/实时刷新属于实现细节，不占界面文案。
        ("读取完成", "", t.ok)
    };
    let fm = z(t, 12);
    let fs = z(t, 11);
    let fb = z(t, 12);
    let h = z(t, 36);
    let dot = z(t, 7);
    let pad_l = z(t, 12);
    let pad_r = z(t, 13);
    let gap = z(t, 6);
    let main_w = c.measure(main_txt, fm, W_STRONG).cx;
    let meta_w = c.measure(meta_txt, fs, W_BODY).cx;
    let has_meta = !meta_txt.is_empty();
    let label = if busy { "读取中" } else { "重新扫描" };
    let btn_text_w = c.measure(label, fb, W_STRONG).cx;
    let icon_s = z(t, 15);
    let btn_pad_l = z(t, 10);
    let btn_pad_r = z(t, 12);
    let btn_gap = z(t, 6);
    let btn_w = btn_pad_l + icon_s + btn_gap + btn_text_w + btn_pad_r;
    let meta_block = if has_meta { z(t, 4) + meta_w } else { 0 };
    let total = pad_l + dot + gap + main_w + meta_block + pad_r + 1 + btn_w;
    let x = w - total;
    let top = ((title_h - h) / 2).max(0);
    let cluster = rc(x, top, total, h);
    c.round_rect(&cluster, t.card, t.line, t.radius_lg);
    // 状态点
    let dy = top + (h - dot) / 2;
    c.round_rect(&rc(x + pad_l, dy, dot, dot), dot_col, dot_col, dot / 2);
    // 状态文案
    let main_x = x + pad_l + dot + gap;
    let base = box_base(c, top, h, fm, W_STRONG, false);
    c.text_baseline(
        main_x,
        base,
        main_txt,
        if busy || limited { t.ink2 } else { t.ink },
        fm,
        W_STRONG,
        false,
    );
    if has_meta {
        let meta_x = main_x + main_w + z(t, 4);
        c.text_baseline(meta_x, base, meta_txt, t.ink3, fs, W_BODY, false);
    }
    let sep_x = main_x + main_w + meta_block + pad_r;
    c.fill(&rc(sep_x, top + z(t, 9), 1, h - z(t, 18)), t.line);
    // 刷新按钮
    let bx = sep_x + 1;
    let btn_rc = rc(bx, top + 1, btn_w - 1, h - 2);
    let id = app.elems.len();
    let enabled = !busy;
    let hovered = enabled && app.hover == Some(id);
    let pressed = enabled && app.pressed == Some(id);
    if hovered {
        c.round_rect(
            &rc(
                btn_rc.left + z(t, 2),
                btn_rc.top + z(t, 1),
                btn_rc.right - btn_rc.left - z(t, 4),
                btn_rc.bottom - btn_rc.top - z(t, 2),
            ),
            if pressed {
                t.accent_line
            } else {
                t.accent_soft
            },
            if pressed {
                t.accent_line
            } else {
                t.accent_soft
            },
            z(t, 6),
        );
    }
    let fg = if enabled {
        if pressed {
            brighten(t.accent, 0.86)
        } else {
            t.accent
        }
    } else {
        t.ink3
    };
    let icx = bx + btn_pad_l + icon_s / 2;
    let icy = top + h / 2;
    let angle = if anim_on {
        if let Some(t0) = app.hw_anim_t0 {
            (t0.elapsed().as_millis() % 650) as f32 / 650.0 * 360.0
        } else {
            0.0
        }
    } else {
        0.0
    };
    draw_refresh(c, icx, icy, icon_s, fg, angle);
    let tail_base = box_base(c, top, h, fb, W_STRONG, false);
    c.text_baseline(
        icx + icon_s / 2 + btn_gap,
        tail_base,
        label,
        fg,
        fb,
        W_STRONG,
        false,
    );
    app.push(ElemKind::Act(Action::HwRescan), btn_rc, enabled, true);
}

// ---------- 顶部 Bento ----------

fn bento_rects(t: &Theme, w: i32, y: i32) -> (RECT, RECT, RECT, RECT, RECT) {
    let gap = z(t, 8);
    let card_h = z(t, 118);
    let hero_h = card_h * 2 + gap;
    let unit = w - gap * 2;
    let hero_w = unit * 122 / 322;
    let rest = unit - hero_w;
    let small_w = rest / 2;
    let small2_w = rest - small_w;
    let hero = rc(0, y, hero_w, hero_h);
    let x2 = hero_w + gap;
    let x3 = x2 + small_w + gap;
    let y2 = y + card_h + gap;
    (
        hero,
        rc(x2, y, small_w, card_h),
        rc(x3, y, small2_w, card_h),
        rc(x2, y2, small_w, card_h),
        rc(x3, y2, small2_w, card_h),
    )
}

unsafe fn tint_card(c: &Canvas, t: &Theme, r: &RECT, color: u32, alpha: u8) {
    // 极浅的右上角 tint：用一块圆角渐隐太重，这里用低透明度叠色，保持卡片主色仍是白色。
    let inner = rc(
        r.left + 1,
        r.top + 1,
        r.right - r.left - 2,
        r.bottom - r.top - 2,
    );
    c.round_rect_alpha(&inner, color, t.radius_lg - 1, alpha);
}

unsafe fn draw_hero(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    s: &Snapshot,
    item: Option<&InstalledOs>,
    r: &RECT,
    anim: bool,
    p: f32,
    scan_delay: f32,
    orbit_deg: f32,
) {
    let pe = s.pe;
    let empty = pe && item.is_none();
    c.sprite(SpriteId::CardDark, r);
    let inner = rc(
        r.left + 1,
        r.top + 1,
        r.right - r.left - 2,
        r.bottom - r.top - 2,
    );
    c.round_rect_gradient(
        &inner,
        t.radius_lg.saturating_sub(1),
        HERO_TOP,
        HERO_BOTTOM,
        (0.0, 0.0),
        (1.0, 1.0),
    );
    if pe {
        c.round_stroke(r, HERO_CARD_BORDER, t.radius_lg, z(t, 1).max(1));
    }
    // 背景只使用整卡斜向渐变（左上深 -> 右下浅）。此前右侧额外叠了一块硬边半透明
    // 矩形，左缘没有羽化，看起来像把卡片切成一半，已移除。

    let pad = z(t, 14);
    let px = r.left + pad;
    let top = r.top + pad;
    let right = r.right - pad;
    let inner_w = right - px;
    // 顶部标题行所有元素（图标 / 标题 / 胶囊）共用同一条垂直中轴。
    let row_cy = top + z(t, 12);
    // 角落的「硬件护照」装饰：轨道 + 芯片 + 少量点阵，全部落在右侧，不压文字。
    let ocx = r.right - z(t, 51);
    let ocy = r.top + z(t, 120);
    let (arc_track, arc_cyan, arc_ink) = if empty {
        (ARC_TRACK_DIM, ARC_CYAN_DIM, ARC_INK_DIM)
    } else {
        (ARC_TRACK, ARC_CYAN, ARC_INK)
    };
    let (track_a, cyan_a) = if empty { (38u8, 88u8) } else { (80u8, 200u8) };
    c.arc(
        ocx,
        ocy,
        z(t, 43),
        z(t, 1) as f32,
        0.0,
        360.0,
        arc_track,
        track_a,
    );
    c.arc(
        ocx,
        ocy,
        z(t, 30),
        z(t, 1) as f32,
        12.0,
        76.0,
        arc_track,
        track_a,
    );
    c.arc(
        ocx,
        ocy,
        z(t, 30),
        z(t, 1) as f32,
        192.0,
        72.0,
        arc_track,
        track_a,
    );
    // 高亮弧按时间持续旋转（18°/s），不再随扫描动效结束而跳回起点。
    c.arc(
        ocx,
        ocy,
        z(t, 35),
        z(t, 2) as f32,
        -78.0 + orbit_deg,
        206.0,
        arc_cyan,
        cyan_a,
    );
    let chip = rc(ocx - z(t, 8), ocy - z(t, 8), z(t, 16), z(t, 16));
    c.round_stroke(
        &chip,
        arc_ink,
        z(t, 4),
        (z(t, 2) as f32 / 1.5).max(1.0) as i32,
    );
    for u in [-4, 0, 4] {
        let dx = ocx + z(t, u);
        let dy = ocy + z(t, u);
        c.line(dx, ocy - z(t, 10), dx, ocy - z(t, 8), arc_ink, 1);
        c.line(dx, ocy + z(t, 8), dx, ocy + z(t, 10), arc_ink, 1);
        c.line(ocx - z(t, 10), dy, ocx - z(t, 8), dy, arc_ink, 1);
        c.line(ocx + z(t, 8), dy, ocx + z(t, 10), dy, arc_ink, 1);
    }
    let (sat_a, sat_b, sat_c) = if empty {
        (55u8, 38u8, 29u8)
    } else {
        (130, 90, 70)
    };
    c.round_rect_alpha(
        &rc(ocx + z(t, 34), ocy - z(t, 34), z(t, 4), z(t, 4)),
        arc_cyan,
        z(t, 2),
        sat_a,
    );
    c.round_rect_alpha(
        &rc(ocx - z(t, 51), ocy + z(t, 25), z(t, 3), z(t, 3)),
        arc_cyan,
        z(t, 2),
        sat_b,
    );
    c.round_rect_alpha(
        &rc(ocx - z(t, 39), ocy - z(t, 52), z(t, 3), z(t, 3)),
        arc_cyan,
        z(t, 2),
        sat_c,
    );

    // 标题行
    let kick_fs = z(t, 16);
    let icon_s = z(t, 18);
    let kick_icon_col = if pe { HERO_INK } else { ARC_INK };
    let icon_y = row_cy - (icon_s as f32 * 0.48).round() as i32;
    icon(c, Icon::Monitor, px, icon_y, icon_s, kick_icon_col);
    let kick_text = if pe {
        "磁盘上的系统"
    } else {
        "本机系统"
    };
    let title_optical = (kick_fs as f32 * 0.10).round() as i32;
    let base = box_base(c, top, z(t, 24), kick_fs, W_STRONG, false) - title_optical;
    let kick_x = px + z(t, 21);
    c.text_baseline(
        kick_x,
        base,
        kick_text,
        HERO_KICKER,
        kick_fs,
        W_STRONG,
        false,
    );
    if pe {
        let text_w = c.measure(kick_text, kick_fs, W_STRONG).cx;
        let pill_fs = z(t, 10).max(1);
        let (pill_txt, pbg, pbd, pfg) = if item.is_none() {
            (
                "未识别".to_string(),
                HERO_WARN_BG,
                HERO_WARN_LINE,
                HERO_WARN_INK,
            )
        } else if s.installed.len() >= 2 {
            (
                format!("{} 个系统", s.installed.len()),
                HERO_ACCENT_BG,
                HERO_ACCENT_LINE,
                HERO_ACCENT_INK,
            )
        } else {
            (
                "离线读取".to_string(),
                HERO_CHIP_BG,
                HERO_BADGE_LINE,
                HERO_KICKER,
            )
        };
        let ph = z(t, 13);
        let pw = c.measure(&pill_txt, pill_fs, W_STRONG).cx + z(t, 12);
        let pill_x = kick_x + text_w + z(t, 6) + z(t, 1);
        let pill_y = row_cy - ph / 2;
        let pill_rc = rc(pill_x, pill_y, pw, ph);
        c.round_rect(&pill_rc, pbg, pbd, ph / 2);
        c.text_center(&pill_rc, &pill_txt, pfg, pill_fs, W_STRONG);
    }
    let arch_label: Option<&'static str> = if pe {
        item.and_then(|it| it.os.arch).map(|a| a.label())
    } else {
        Some("64 位")
    };
    if let Some(arch) = arch_label {
        let arch_fs = z(t, 10);
        let aw = c.measure(arch, arch_fs, W_STRONG).cx + z(t, 16);
        let ah = z(t, 14);
        let arch_rc = rc(right - aw, row_cy - ah / 2, aw, ah);
        c.round_rect(&arch_rc, HERO_CHIP_BG, HERO_BADGE_LINE, z(t, 6));
        c.text_center(&arch_rc, arch, HERO_VALUE, arch_fs, W_STRONG);
    }

    // 主标题（两行；版本号与版名分行，窄卡片内也不挤）
    let t1_fs = z(t, 24);
    let t2_fs = z(t, 20);
    let after_title = if empty {
        let e_fs = z(t, 22);
        let e_lh = z(t, 28);
        let ty = top + z(t, 29);
        c.text_ellipsis(
            &rc(px, ty, inner_w, e_lh),
            "未检测到",
            HERO_INK,
            e_fs,
            W_TITLE,
            false,
        );
        c.text_ellipsis(
            &rc(px, ty + e_lh, inner_w, e_lh),
            "已安装系统",
            HERO_INK,
            e_fs,
            W_TITLE,
            false,
        );
        let desc_fs = z(t, 12);
        let desc_lh = z(t, 18);
        let desc_w = (inner_w - z(t, 82)).max(0);
        let dy = ty + e_lh * 2 + z(t, 3);
        c.text_ellipsis(
            &rc(px, dy, desc_w, desc_lh),
            "磁盘上可能尚未安装 Windows，",
            HERO_KICKER,
            desc_fs,
            W_BODY,
            false,
        );
        c.text_ellipsis(
            &rc(px, dy + desc_lh, desc_w, desc_lh),
            "或系统卷已加密、无法读取。",
            HERO_KICKER,
            desc_fs,
            W_BODY,
            false,
        );
        0
    } else {
        let (title_txt, second): (String, Option<String>) =
            if pe && item.is_some_and(|it| it.partial) {
                ("Windows".to_string(), Some("版本信息读取失败".to_string()))
            } else {
                let os = if pe {
                    &item.expect("PE hero with installed system").os
                } else {
                    &s.os
                };
                let title = os_title(os);
                let ed = os_secondary(&title, os);
                (title, ed)
            };
        let t1_y = top + z(t, 26);
        let t1_h = line_h(c, &title_txt, t1_fs, W_TITLE);
        c.text_ellipsis(
            &rc(px, t1_y, inner_w - z(t, 12), t1_h),
            &title_txt,
            HERO_INK,
            t1_fs,
            W_TITLE,
            false,
        );
        let mut after_title = t1_y + t1_h;
        if let Some(ed) = second {
            let t2_y = after_title - z(t, 4);
            let t2_h = line_h(c, &ed, t2_fs, W_STRONG);
            c.text_ellipsis(
                &rc(px, t2_y, inner_w - z(t, 12), t2_h),
                &ed,
                HERO_EDITION,
                t2_fs,
                W_STRONG,
                false,
            );
            after_title = t2_y + t2_h;
        }
        after_title
    };
    // 版本胶囊
    if !empty {
        let mut bx = px;
        let mut by = after_title + z(t, 7);
        let bh = z(t, 22);
        let bfs = z(t, 11);
        let badge_gap = z(t, 7);
        let row_gap = z(t, 5);
        // 版本 / Build 胶囊右侧要给英雄卡动画留出空间，放不下就换行。
        let max_x = r.right - z(t, 102);
        let badge_bg = if pe { HERO_CHIP_BG } else { HERO_BADGE_BG };
        let mut badge = |c: &Canvas, text: &str| {
            let bw = c.measure(text, bfs, W_MEDIUM).cx + z(t, 16);
            if bx > px && bx + bw > max_x {
                bx = px;
                by += bh + row_gap;
            }
            let br = rc(bx, by, bw, bh);
            c.round_rect(&br, badge_bg, HERO_BADGE_LINE, z(t, 5));
            let base = box_base(c, by, bh, bfs, W_MEDIUM, false);
            c.text_baseline(bx + z(t, 8), base, text, HERO_VALUE, bfs, W_MEDIUM, false);
            bx += bw + badge_gap;
        };
        let (os, partial) = match (pe, item) {
            (true, Some(it)) => (Some(&it.os), it.partial),
            (false, _) => (Some(&s.os), false),
            (true, None) => (None, false),
        };
        if let Some(os) = os {
            if !partial {
                let ver = if pe {
                    os.display_version.as_deref().map(str::trim)
                } else {
                    os.display_version.as_deref()
                };
                if let Some(v) = ver.filter(|v| !v.is_empty()) {
                    badge(c, &format!("版本 {v}"));
                }
            }
            if let Some(b) = build_badge_text(os) {
                badge(c, &b);
            }
        }
    }

    // 底部两行：主板 / 当前系统盘
    let foot_f = z(t, 12);
    let row_h = z(t, 18);
    let disk_txt = if pe {
        item.map(|it| volume_disk_text(&it.volume))
            .unwrap_or_default()
    } else {
        current_disk_text(s)
    };
    let board_txt = board_text(&s.board);
    let foot_rows_h = row_h * 2 + z(t, 4);
    let foot_top = r.bottom - pad - foot_rows_h;
    let divider_y = foot_top - z(t, 9);
    c.fill(&rc(px, divider_y, inner_w, 1), HERO_DIVIDER);
    let base1 = box_base(c, foot_top, row_h, foot_f, W_BODY, false);
    c.text_baseline(px, base1, "主板", HERO_FAINT, foot_f, W_BODY, false);
    let label_gap = z(t, 6);
    let board_x = px + c.measure("主板", foot_f, W_BODY).cx + label_gap;
    c.text_ellipsis(
        &rc(board_x, foot_top, right - board_x, row_h),
        &board_txt,
        HERO_VALUE,
        foot_f,
        W_BODY,
        false,
    );
    let row2 = foot_top + row_h + z(t, 4);
    let base2 = box_base(c, row2, row_h, foot_f, W_BODY, false);
    c.text_baseline(px, base2, "系统盘", HERO_FAINT, foot_f, W_BODY, false);
    let sys_x = px + c.measure("系统盘", foot_f, W_BODY).cx + label_gap;

    let show_switch = pe && item.is_some() && s.installed.len() >= 2;
    let sw_w = z(t, 52);
    let sw_h = z(t, 18);
    let sw_rc = rc(right - sw_w, row2, sw_w, sw_h);
    let sys_text_right = if show_switch {
        sw_rc.left - z(t, 6)
    } else {
        right
    };

    if !disk_txt.is_empty() {
        let dot = z(t, 5);
        let (asc, desc) = c.ink_metrics(foot_f, W_BODY);
        let ink_cy = base2 as f32 + (desc - asc) / 2.0;
        let dot_y = (ink_cy - dot as f32 / 2.0).round() as i32;
        let dot_r = ((dot as f32) / 2.0).round() as i32;
        c.round_rect(&rc(sys_x, dot_y, dot, dot), ARC_CYAN, ARC_CYAN, dot_r);
        let txt_x = sys_x + dot + label_gap;
        c.text_ellipsis(
            &rc(txt_x, row2, (sys_text_right - txt_x).max(0), row_h),
            &disk_txt,
            HERO_VALUE,
            foot_f,
            W_MEDIUM,
            false,
        );
    } else {
        let empty_col = if pe { HERO_FAINT } else { HERO_VALUE };
        c.text_ellipsis(
            &rc(sys_x, row2, (sys_text_right - sys_x).max(0), row_h),
            "—",
            empty_col,
            foot_f,
            W_BODY,
            false,
        );
    }

    if show_switch {
        let sid = app.elems.len();
        let hovered = app.hover == Some(sid);
        let pressed = app.pressed == Some(sid);
        let (sbg, sbd) = if pressed {
            (rgb(0x0A, 0x20, 0x27), HERO_ACCENT_INK)
        } else if hovered {
            (rgb(0x11, 0x33, 0x3F), HERO_ACCENT_INK)
        } else {
            (HERO_ACCENT_BG, HERO_ACCENT_LINE)
        };
        c.round_rect(&sw_rc, sbg, sbd, z(t, 4));
        let sw_text = "切换";
        let sw_fs = ((z(t, 10) + z(t, 11)) / 2).max(1);
        let tw = c.measure(sw_text, sw_fs, W_STRONG).cx;
        let chev = z(t, 8);
        let gap = z(t, 2);
        let content_w = tw + gap + chev;
        let tx = sw_rc.left + (sw_w - content_w).max(0) / 2;
        let sb = box_base(c, sw_rc.top, sw_h, sw_fs, W_STRONG, false);
        c.text_baseline(tx, sb, sw_text, HERO_ACCENT_INK, sw_fs, W_STRONG, false);
        let chx = tx + tw + gap;
        let chy = sw_rc.top + (sw_h - chev) / 2 + z(t, 1) / 2;
        let k = t.dpi as f32 / 96.0;
        let pts = [
            (
                chx + (1.4 * k).round() as i32,
                chy + (2.6 * k).round() as i32,
            ),
            (
                chx + (4.0 * k).round() as i32,
                chy + (5.2 * k).round() as i32,
            ),
            (
                chx + (6.6 * k).round() as i32,
                chy + (2.6 * k).round() as i32,
            ),
        ];
        c.polyline(&pts, HERO_ACCENT_INK, ((1.4 * k).round() as i32).max(1));
        app.push(ElemKind::Act(Action::HwSysOpen), sw_rc, true, true);
    }

    draw_sheen(c, t, r, anim, p, scan_delay, SHEEN_CYAN, 34);
}

/// 本机系统主标题：按 Build + ProductName 共同判断，不能只看 Build 阈值。
/// - Build ≥10240 并不都是客户端 Win10：Server 2016/2019/2022 共享同一区间；
/// - Build 9200(6.2)/9600(6.3) 是 Win8/Win8.1，旧实现把它们都写成 Win7；
/// - Server 产品名（`Windows Server ...`）优先按产品名保留年份，避免被写成 10/11。
///
/// 仅在信息不足时才回退到 `Windows`，绝不硬猜。
fn os_title(os: &palingenesis_core::hw::OsInfo) -> String {
    let product = os.product.as_deref().unwrap_or("").trim();
    let lower = product.to_ascii_lowercase();
    let edition = os.edition.as_deref().unwrap_or("").to_ascii_lowercase();
    let is_server =
        lower.contains("server") || edition.contains("server") || edition.contains("服务器");
    let build = os
        .build
        .as_deref()
        .and_then(|b| b.trim().parse::<u32>().ok());
    if is_server {
        // 注册表 ProductName 通常带年份（Windows Server 2019 Standard / Datacenter）。
        const SERVER_VERSIONS: [&str; 8] = [
            "2025", "2022", "2019", "2016", "2012 R2", "2012", "2008 R2", "2008",
        ];
        for v in SERVER_VERSIONS {
            if lower.contains(&v.to_ascii_lowercase()) {
                return format!("Windows Server {v}");
            }
        }
        if let Some(b) = build {
            let v = match b {
                26100.. => "2025",
                20348.. => "2022",
                17763.. => "2019",
                14393.. => "2016",
                9600.. => "2012 R2",
                9200.. => "2012",
                7601.. => "2008 R2",
                6002.. => "2008",
                _ => "",
            };
            if !v.is_empty() {
                return format!("Windows Server {v}");
            }
        }
        return "Windows Server".to_string();
    }
    if let Some(b) = build {
        let v = match b {
            22000.. => "11",
            10240.. => "10",
            9600.. => "8.1",
            9200.. => "8",
            7600.. => "7",
            6000.. => "Vista",
            _ => "",
        };
        if !v.is_empty() {
            return format!("Windows {v}");
        }
    }
    // 没有可用 Build（PE 离线读取失败等）时按产品名出一级标题，别把它当 Win7。
    for (needle, title) in [
        ("windows 11", "Windows 11"),
        ("windows 10", "Windows 10"),
        ("windows 8.1", "Windows 8.1"),
        ("windows 8", "Windows 8"),
        ("windows 7", "Windows 7"),
        ("windows vista", "Windows Vista"),
        ("windows xp", "Windows XP"),
    ] {
        if lower.contains(needle) {
            return title.to_string();
        }
    }
    if !product.is_empty() {
        product.to_string()
    } else {
        "Windows".to_string()
    }
}

/// 去掉 os_info 在英文系统上附带的重复产品前缀（如 `Windows 10 Pro for Workstations`）。
/// 本地化由 core::hw::edition_cn 完成；这里只保证主卡第二行不再重复 `Windows 10`。
fn edition_text(raw: &str, os_title: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    for p in [
        os_title,
        "Windows 11",
        "Windows 10",
        "Windows 8.1",
        "Windows 8",
        "Windows 7",
    ] {
        if p.is_empty() {
            continue;
        }
        if lower.starts_with(&p.to_ascii_lowercase()) {
            let rest = &trimmed[p.len()..];
            let rest =
                rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_');
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn board_text(b: &palingenesis_core::hw::BoardInfo) -> String {
    let man = nonempty(b.manufacturer.clone()).map(|m| {
        let l = m.to_ascii_lowercase();
        if l.contains("asustek") || l.contains("asus") {
            "ASUS".to_string()
        } else if l.contains("micro-star") {
            "MSI".to_string()
        } else if l.contains("gigabyte") {
            "GIGABYTE".to_string()
        } else if l.contains("asrock") {
            "ASRock".to_string()
        } else if l.contains("lenovo") {
            "Lenovo".to_string()
        } else if l.contains("hewlett") || l.contains("hp") {
            "HP".to_string()
        } else if l.contains("dell") {
            "Dell".to_string()
        } else if l.contains("intel") {
            "Intel".to_string()
        } else if l.contains("vmware") {
            "VMware".to_string()
        } else if l.contains("oracle") {
            "Oracle".to_string()
        } else if l.contains("microsoft") {
            "Microsoft".to_string()
        } else if l.contains("parallels") {
            "Parallels".to_string()
        } else if l.contains("qemu") || l.contains("red hat") {
            "QEMU".to_string()
        } else {
            m
        }
    });
    // 虚拟机主板型号很长：在保持含义的前提下缩写，避免主卡底部只剩半截厂商名。
    let prod = nonempty(b.product.clone())
        .map(|p| p.replace("Desktop Reference Platform", "Desktop Ref. Platform"));
    match (man, prod) {
        (Some(m), Some(p)) => {
            if p.to_ascii_lowercase().starts_with(&m.to_ascii_lowercase()) {
                p
            } else {
                format!("{m} {p}")
            }
        }
        (_, Some(p)) => p,
        (Some(m), None) => m,
        _ => "—".to_string(),
    }
}

fn current_disk_text(s: &Snapshot) -> String {
    let Some(d) = s.current_disk() else {
        return String::new();
    };
    let letter = d.parts.iter().find(|p| p.current).and_then(|p| p.letter);
    disk_letter_text(d.index, letter)
}

unsafe fn draw_sheen(
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    anim: bool,
    p: f32,
    delay: f32,
    color: u32,
    alpha: u8,
) {
    if !anim {
        return;
    }
    let q = ((p - delay) / 0.78).clamp(0.0, 1.0);
    if q <= 0.0 || q >= 1.0 {
        return;
    }
    let band_w = z(t, 92) as f32;
    let rw = (r.right - r.left) as f32;
    let center = -band_w + (rw + band_w * 2.0) * ease(q);
    c.round_rect_sheen(
        &rc(
            r.left + 1,
            r.top + 1,
            r.right - r.left - 2,
            r.bottom - r.top - 2,
        ),
        t.radius_lg - 1,
        center,
        band_w,
        color,
        alpha,
    );
}

/// 把右对齐的 kicker 截到可用宽度内，用 … 收尾；连一个字符都放不下时返回空串，优先保住标题。
fn fit_text(c: &Canvas, text: &str, fs: i32, weight: i32, max_w: i32) -> String {
    if max_w <= 0 || text.is_empty() {
        return String::new();
    }
    if c.measure(text, fs, weight).cx <= max_w {
        return text.to_string();
    }
    let ell = "…";
    // 旧实现每加一个字都 clone 整个前缀再重测（O(n²)）；这里用二分找最长可容纳前缀。
    // `Canvas::measure` 是线性测量，二分保持与旧实现完全相同的字符边界，且不再每步 clone 前缀。
    if c.measure(ell, fs, weight).cx > max_w {
        return String::new();
    }
    let ends: Vec<usize> = std::iter::once(0)
        .chain(text.char_indices().map(|(i, ch)| i + ch.len_utf8()))
        .collect();
    let mut ok = 0usize;
    let mut bad = ends.len();
    let mut probe = String::with_capacity(text.len() + ell.len());
    while ok + 1 < bad {
        let mid = (ok + bad) / 2;
        probe.clear();
        probe.push_str(&text[..ends[mid]]);
        probe.push_str(ell);
        if c.measure(&probe, fs, weight).cx <= max_w {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    if ok == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(ends[ok] + ell.len());
    out.push_str(&text[..ends[ok]]);
    out.push_str(ell);
    out
}

unsafe fn fact_head(
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    title: &str,
    kicker: &str,
    tint: u32,
    bg: u32,
    fg: u32,
    ic: Icon,
) {
    // 轻量底色：右上角一点点分类色，不改变卡片主体白色；必须在文字之前画。
    tint_card(c, t, r, tint, 5);
    let pad = z(t, 12);
    let x = r.left + pad;
    let top = r.top + pad;
    let head = z(t, 22);
    let boxw = z(t, 22);
    c.round_rect(&rc(x, top, boxw, boxw), bg, bg, z(t, 6));
    icon(c, ic, x + z(t, 5), top + z(t, 5), z(t, 14), fg);
    let tfs = z(t, 13);
    let base = box_base(c, top, head, tfs, W_STRONG, false);
    let title_x = x + boxw + z(t, 8);
    c.text_baseline(title_x, base, title, t.ink2, tfs, W_STRONG, false);
    if !kicker.is_empty() {
        let kfs = z(t, 11);
        // 右侧 kicker 永远不能压到标题 / 图标：按剩余宽度截断，超长 BIOS 版本在 VM 里也安全。
        let title_w = c.measure(title, tfs, W_STRONG).cx;
        let max_kw = r.right - pad - (title_x + title_w + z(t, 8));
        let shown = fit_text(c, kicker, kfs, W_BODY, max_kw);
        if !shown.is_empty() {
            let kw = c.measure(&shown, kfs, W_BODY).cx;
            let kb = box_base(c, top, head, kfs, W_BODY, false);
            c.text_baseline(r.right - pad - kw, kb, &shown, t.ink3, kfs, W_BODY, false);
        }
    }
}

unsafe fn draw_cpu(c: &Canvas, t: &Theme, s: &Snapshot, r: &RECT, anim: bool, p: f32, delay: f32) {
    c.sprite(SpriteId::Card, r);
    fact_head(
        c,
        t,
        r,
        "处理器",
        &cpu_manufacturer_short(&s.cpu),
        rgb(0x4E, 0x89, 0xF4),
        cpu_bg(t),
        cpu_fg(t),
        Icon::Chip,
    );
    let pad = z(t, 12);
    let x = r.left + pad;
    let inner = r.right - r.left - pad * 2;
    let top = r.top + pad + z(t, 22);
    let brand = cpu_short(&s.cpu);
    let vs = z(t, 19);
    let vy = top + z(t, 6);
    let vh = line_h(c, &brand, vs, W_TITLE);
    c.text_ellipsis(&rc(x, vy, inner, vh), &brand, t.ink, vs, W_TITLE, false);

    let foot_h = z(t, 22);
    let foot_y = r.bottom - pad - z(t, 1) - foot_h;
    let cfs = z(t, 11);
    let core_txt = cpu_core_text(&s.cpu);
    let pill = if s.cpu.brand.is_none() {
        "处理器信息未读取"
    } else {
        core_txt.as_str()
    };
    let pwn = c.measure(pill, cfs, W_STRONG).cx + z(t, 16);
    let pill_rc = rc(x, foot_y, pwn, foot_h);
    if s.cpu.brand.is_none() {
        c.round_rect(&pill_rc, t.bg, t.line, z(t, 4));
        c.text_center(&pill_rc, pill, t.ink2, cfs, W_STRONG);
    } else {
        c.round_rect(&pill_rc, t.accent_soft, t.accent_soft, z(t, 4));
        c.text_center(&pill_rc, pill, t.accent, cfs, W_STRONG);
    }
    let speed = cpu_clock_text(&s.cpu);
    let rfs = z(t, 11);
    let rw = c.measure(&speed, rfs, W_BODY).cx;
    let rb = box_base(c, foot_y, foot_h, rfs, W_BODY, false);
    c.text_baseline(r.right - pad - rw, rb, &speed, t.ink2, rfs, W_BODY, false);
    draw_sheen(c, t, r, anim, p, delay, SHEEN_BLUE, 34);
}

unsafe fn draw_fw(c: &Canvas, t: &Theme, s: &Snapshot, r: &RECT, anim: bool, p: f32, delay: f32) {
    c.sprite(SpriteId::Card, r);
    let pad = z(t, 12);
    let x = r.left + pad;
    let top = r.top + pad;
    let ver = nonempty(s.firmware.bios_version.clone());
    let kick = match ver.as_ref() {
        Some(v) => format!("BIOS {v}"),
        None => "BIOS —".to_string(),
    };
    fact_head(
        c,
        t,
        r,
        "固件与安全",
        &kick,
        rgb(0x22, 0xA1, 0x84),
        fw_bg(t),
        fw_fg(t),
        Icon::Shield,
    );

    let mode = match s.firmware.kind {
        Some(palingenesis_core::hw::FirmKind::Uefi) => "UEFI",
        Some(palingenesis_core::hw::FirmKind::Bios) => "BIOS",
        None => "—",
    };
    let main_y = top + z(t, 25);
    let ms = z(t, 20);
    let mh = line_h(c, "UEFI", ms, W_TITLE);
    let base = c.baseline_of(main_y, ms, W_TITLE);
    c.text_baseline(x, base, mode, t.ink, ms, W_TITLE, false);
    let mw = c.measure(mode, ms, W_TITLE).cx;
    let (sb_text, sb_fg, sb_bg, sb_border, sb_icon) = match s.firmware.secure_boot {
        Some(true) => (
            "安全启动 已开启",
            t.ok,
            t.ok_soft,
            t.ok_line,
            Some(Icon::Check),
        ),
        Some(false) => ("安全启动 未开启", t.warn, t.warn_soft, t.warn_line, None),
        None => ("安全启动 —", t.ink3, neutral_bg(t), t.line, None),
    };
    let sfs = z(t, 11);
    let sw_text = c.measure(sb_text, sfs, W_STRONG).cx;
    let icon_w = if sb_icon.is_some() {
        z(t, 12) + z(t, 3)
    } else {
        0
    };
    let pill_w = sw_text + icon_w + z(t, 16);
    let pill_h = z(t, 23);
    let pill_x = x + mw + z(t, 8);
    let pill_y = main_y + (mh - pill_h) / 2;
    let pill_rc = rc(pill_x, pill_y, pill_w, pill_h);
    if pill_x + pill_w <= r.right - pad {
        c.round_rect(&pill_rc, sb_bg, sb_border, z(t, 5));
        let mut tx = pill_x + z(t, 8);
        if let Some(ic) = sb_icon {
            icon(c, ic, tx, pill_y + (pill_h - z(t, 12)) / 2, z(t, 12), sb_fg);
            tx += z(t, 15);
        }
        let pb = box_base(c, pill_y, pill_h, sfs, W_STRONG, false);
        c.text_baseline(tx, pb, sb_text, sb_fg, sfs, W_STRONG, false);
    }

    // 脚注：TPM / 分区表 / BIOS 厂商
    let foot_y = r.bottom - pad - z(t, 1) - z(t, 22);
    let ffs = z(t, 11);
    let tpm = s.firmware.tpm.clone();
    let style = s
        .current_disk()
        .map(|d| match d.style {
            PartStyle::Gpt => "GPT",
            PartStyle::Mbr => "MBR",
            PartStyle::Raw => "RAW",
            PartStyle::Unknown => "—",
        })
        .unwrap_or("—");
    let mut left_parts = Vec::new();
    left_parts.push(format!("TPM {}", tpm.unwrap_or_else(|| "—".to_string())));
    if style != "—" {
        left_parts.push(style.to_string());
    }
    let foot_left = left_parts.join(" · ");
    let foot_right = match nonempty(s.firmware.bios_vendor.clone()) {
        Some(v) => format!("BIOS · {}", vendor_short(&v)),
        None => "BIOS —".to_string(),
    };
    let fb = box_base(c, foot_y, z(t, 22), ffs, W_BODY, false);
    c.text_baseline(x, fb, &foot_left, t.ink2, ffs, W_BODY, false);
    let rw = c.measure(&foot_right, ffs, W_BODY).cx;
    c.text_baseline(
        r.right - pad - rw,
        fb,
        &foot_right,
        t.ink3,
        ffs,
        W_BODY,
        false,
    );
    draw_sheen(c, t, r, anim, p, delay, SHEEN_BLUE, 34);
}

unsafe fn draw_memory(
    c: &Canvas,
    t: &Theme,
    s: &Snapshot,
    r: &RECT,
    anim: bool,
    p: f32,
    delay: f32,
) {
    c.sprite(SpriteId::Card, r);
    let m = &s.memory;
    let total = m.installed.or(m.phys_total);
    let raw_kind = if m.modules.is_empty() {
        if total.is_some() {
            "容量可用".to_string()
        } else {
            "—".to_string()
        }
    } else {
        m.modules
            .iter()
            .find_map(|x| x.kind.clone())
            .unwrap_or_else(|| "内存".to_string())
    };
    // 部分虚拟机的 SMBIOS 只报通用 `Dram`，统一成 DRAM，和 DDR4 / DDR5 大小写一致。
    let base_kicker = if raw_kind.eq_ignore_ascii_case("dram") {
        "DRAM".to_string()
    } else if raw_kind.eq_ignore_ascii_case("sdram") {
        "SDRAM".to_string()
    } else {
        raw_kind
    };
    let kicker = if base_kicker == "—" {
        "实时".to_string()
    } else {
        format!("{base_kicker} · 实时")
    };
    fact_head(
        c,
        t,
        r,
        "内存",
        &kicker,
        rgb(0x64, 0x75, 0xE8),
        mem_bg(t),
        mem_fg(t),
        Icon::Memory,
    );
    let pad = z(t, 12);
    let x = r.left + pad;
    let top = r.top + pad + z(t, 22);
    let total_txt = total.map(gib1).unwrap_or_else(|| "—".to_string());
    let (num, unit) = split_num_unit(&total_txt);
    let vs = z(t, 19);
    let value_y = top + z(t, 6);
    let vh = line_h(c, num, vs, W_TITLE);
    let vbase = c.baseline_of(value_y, vs, W_TITLE);
    c.text_baseline(x, vbase, num, t.ink, vs, W_TITLE, false);
    let nw = c.measure(num, vs, W_TITLE).cx;
    if !unit.is_empty() {
        c.text_baseline(
            x + nw + z(t, 3),
            vbase,
            unit,
            t.ink2,
            z(t, 11),
            W_STRONG,
            false,
        );
    }
    let layout = memory_layout(m, total.is_some());
    let lfs = z(t, 11);
    let ly = value_y + vh - z(t, 2);
    c.text_ellipsis(
        &rc(x, ly, r.right - x - pad - z(t, 47), z(t, 16)),
        &layout,
        t.ink2,
        lfs,
        W_BODY,
        false,
    );

    // 使用率环（若已装容量与可用值都有）
    let ring_r = z(t, 18);
    let ring_w = z(t, 5);
    let cx = r.right - pad - z(t, 21);
    let cy = top + z(t, 23);
    let usage = total.zip(m.available).and_then(|(tot, av)| {
        if tot > 0 {
            Some(((tot.saturating_sub(av.min(tot))) as f64 * 100.0 / tot as f64) as f32)
        } else {
            None
        }
    });
    let ring_track = pick(t, RING_TRACK, rgb(0x25, 0x31, 0x42));
    c.arc(cx, cy, ring_r, ring_w as f32, 0.0, 360.0, ring_track, 255);
    let vals = if let Some(target) = usage {
        let q = if anim { ease((p - 0.12) / 0.68) } else { 1.0 };
        let sweep = target.clamp(0.0, 100.0) * 3.6 * q;
        c.arc(
            cx,
            cy,
            ring_r,
            ring_w as f32,
            0.0,
            sweep,
            if sweep > 180.0 { RING_B } else { RING_A },
            255,
        );
        format!("{target:.0}%")
    } else {
        "—".to_string()
    };
    let rfs = z(t, 11);
    let rw = c.measure(&vals, rfs, W_STRONG).cx;
    let rbase = box_base(c, cy - z(t, 8), z(t, 16), rfs, W_STRONG, false);
    c.text_baseline(
        cx - rw / 2,
        rbase,
        &vals,
        pick(t, rgb(0x28, 0x3F, 0x58), t.ink),
        rfs,
        W_STRONG,
        false,
    );

    let foot_y = r.bottom - pad - z(t, 1) - z(t, 22);
    let ffs = z(t, 11);
    let fb = box_base(c, foot_y, z(t, 22), ffs, W_BODY, false);
    let avail_txt = match m.available {
        Some(a) => format!("可用 {}", gib1(a)),
        None => "可用 —".to_string(),
    };
    c.text_baseline(x, fb, &avail_txt, t.ink2, ffs, W_BODY, false);
    let speed = m
        .modules
        .iter()
        .find_map(|x| x.speed_mts.map(|sp| (sp, x.speed_is_max)))
        .map(|(sp, is_max)| {
            if is_max {
                format!("最高 {sp}")
            } else {
                format!("{sp} MT/s")
            }
        })
        .unwrap_or_default();
    if !speed.is_empty() {
        let sw = c.measure(&speed, ffs, W_BODY).cx;
        c.text_baseline(r.right - pad - sw, fb, &speed, t.ink2, ffs, W_BODY, false);
    }
    draw_sheen(c, t, r, anim, p, delay, SHEEN_BLUE, 34);
}

fn memory_layout(m: &MemoryInfo, has_total: bool) -> String {
    if m.modules.is_empty() {
        return if has_total {
            "模块信息不可用".to_string()
        } else {
            "—".to_string()
        };
    }
    let bytes0 = m.modules[0].bytes;
    if m.modules.iter().all(|x| x.bytes == bytes0) {
        format!("{} × {}", m.modules.len(), compact_gb(bytes0))
    } else {
        format!("{} 条 · 混合容量", m.modules.len())
    }
}

unsafe fn draw_storage(
    c: &Canvas,
    t: &Theme,
    s: &Snapshot,
    r: &RECT,
    anim: bool,
    p: f32,
    delay: f32,
) {
    c.sprite(SpriteId::Card, r);
    let (disk_bytes, n_disk, n_ssd, n_hdd) = s.disk_totals();
    let n_other = n_disk.saturating_sub(n_ssd + n_hdd);
    let kicker = if n_disk == 0 {
        if s.volume_count > 0 {
            "按卷统计".to_string()
        } else {
            "—".to_string()
        }
    } else if s.unidentified > 0 {
        format!("{n_disk} 块 · {} 未识别", s.unidentified)
    } else {
        format!("{n_disk} 块")
    };
    fact_head(
        c,
        t,
        r,
        "磁盘",
        &kicker,
        rgb(0x4E, 0x87, 0xAC),
        storage_bg(t),
        storage_fg(t),
        Icon::Stack,
    );
    let pad = z(t, 12);
    let x = r.left + pad;
    let top = r.top + pad + z(t, 22);
    let value_txt = if n_disk > 0 {
        total_text(disk_bytes)
    } else if s.volume_count > 0 {
        format!("{} 个卷", s.volume_count)
    } else {
        "—".to_string()
    };
    let (num, unit) = split_num_unit(&value_txt);
    let vs = z(t, 19);
    let value_y = top + z(t, 6);
    let vh = line_h(c, num, vs, W_TITLE);
    let vbase = c.baseline_of(value_y, vs, W_TITLE);
    c.text_baseline(x, vbase, num, t.ink, vs, W_TITLE, false);
    let nw = c.measure(num, vs, W_TITLE).cx;
    if !unit.is_empty() {
        c.text_baseline(
            x + nw + z(t, 3),
            vbase,
            unit,
            t.ink2,
            z(t, 11),
            W_STRONG,
            false,
        );
    }
    // 右侧叠放的小磁盘：SSD 为蓝灰，HDD 为暖灰。纯图标，不表示容量比例。
    if n_disk > 0 {
        let bars = n_disk.min(3);
        let bw = z(t, 30);
        let bh = z(t, 6);
        let bgap = z(t, 3);
        let total_h = bars as i32 * bh + (bars as i32 - 1).max(0) * bgap;
        let bx = r.right - pad - bw - z(t, 1);
        let mut by = value_y + (vh - total_h) / 2;
        let mut left_ssd = n_ssd;
        let mut left_hdd = n_hdd;
        for i in 0..bars {
            let (a, b) = if left_ssd > 0 {
                left_ssd -= 1;
                drive_blue(t)
            } else if left_hdd > 0 {
                left_hdd -= 1;
                drive_grey(t)
            } else if i == 0 {
                drive_blue(t)
            } else {
                drive_grey(t)
            };
            c.round_rect(&rc(bx, by, bw, bh), a, a, bh / 2);
            c.round_rect(
                &rc(bx + z(t, 3), by, bw - z(t, 6), bh / 2),
                b,
                b,
                (bh / 2).max(1),
            );
            c.round_rect(
                &rc(bx + bw - z(t, 6), by + bh / 2 - z(t, 1), z(t, 2), z(t, 2)),
                pick(t, rgb(0xDF, 0xF3, 0xF6), t.ink3),
                pick(t, rgb(0xDF, 0xF3, 0xF6), t.ink3),
                1,
            );
            by += bh + bgap;
        }
    }
    // 脚注：SSD / HDD / 未知
    let foot_y = r.bottom - pad - z(t, 1) - z(t, 22);
    let ffs = z(t, 11);
    let fb = box_base(c, foot_y, z(t, 22), ffs, W_STRONG, false);
    let mut left_parts = Vec::new();
    let mut right_parts = Vec::new();
    if n_ssd > 0 {
        left_parts.push(format!("SSD × {n_ssd}"));
    }
    if n_hdd > 0 {
        right_parts.push(format!("HDD × {n_hdd}"));
    }
    if n_other > 0 {
        if left_parts.is_empty() && right_parts.is_empty() {
            left_parts.push(format!("未知 × {n_other}"));
        } else {
            right_parts.push(format!("未知 × {n_other}"));
        }
    }
    if left_parts.is_empty() && right_parts.is_empty() {
        left_parts.push("—".to_string());
    }
    let left_txt = left_parts.join(" · ");
    let right_txt = right_parts.join(" · ");
    c.text_baseline(x, fb, &left_txt, t.ink2, ffs, W_STRONG, false);
    if !right_txt.is_empty() {
        let rw = c.measure(&right_txt, ffs, W_BODY).cx;
        c.text_baseline(
            r.right - pad - rw,
            fb,
            &right_txt,
            t.ink2,
            ffs,
            W_BODY,
            false,
        );
    }
    draw_sheen(c, t, r, anim, p, delay, SHEEN_BLUE, 34);
}

fn cpu_manufacturer_short(cpu: &CpuInfo) -> String {
    let m = cpu.manufacturer.clone().unwrap_or_default();
    let l = m.to_ascii_lowercase();
    if l.contains("advanced micro devices") || l.contains("amd") {
        "AMD".to_string()
    } else if l.contains("intel") {
        "Intel".to_string()
    } else if m.is_empty() {
        "—".to_string()
    } else {
        m.split_whitespace().next().unwrap_or("—").to_string()
    }
}

fn cpu_short(cpu: &CpuInfo) -> String {
    let Some(raw) = cpu.brand.as_ref() else {
        return "—".to_string();
    };
    let mut s = raw.trim().to_string();
    // 去掉厂商前缀；SMBIOS 的 Processor Version 常见写法是
    // "AMD Ryzen 7 3700X 8-Core Processor" 或
    // "Intel(R) Core(TM) i7-10700 CPU @ 2.90GHz"。
    for _ in 0..2 {
        let sl = s.to_ascii_lowercase();
        let mut hit = false;
        for p in [
            "genuine intel(r) cpu ",
            "genuine intel(r) ",
            "advanced micro devices, inc. ",
            "advanced micro devices, ",
            "amd, inc. ",
            "amd ",
            "intel(r) ",
            "intel ",
        ] {
            if sl.starts_with(p) {
                s = s[p.len()..].trim().to_string();
                hit = true;
                break;
            }
        }
        if !hit {
            break;
        }
    }
    for junk in ["(r)", "(tm)"] {
        s = s.replace(junk, "").replace(&junk.to_uppercase(), "");
    }
    if let Some(i) = s.find(" @ ") {
        s.truncate(i);
    }
    for tail in [" CPU", " Processor"] {
        if s.to_ascii_lowercase().ends_with(&tail.to_ascii_lowercase()) {
            s.truncate(s.len() - tail.len());
            s = s.trim_end().to_string();
        }
    }
    for c in [2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 32, 40, 48, 64] {
        let needle = format!(" {c}-Core");
        if let Some(i) = s.find(&needle) {
            s.truncate(i);
            break;
        }
    }
    let s = s.trim().to_string();
    if s.is_empty() {
        "—".to_string()
    } else {
        s
    }
}

/// CPU 卡右下角的频率文案。只显示 Windows 报告的默频（`~MHz` / WMI MaxClockSpeed 同源），
/// 不拿 SMBIOS Max Speed（可能被虚拟固件夸大或报低）冒充默频；拿不到就写 —。
fn cpu_clock_text(cpu: &CpuInfo) -> String {
    let Some(v) = cpu.clock_mhz.filter(|v| *v > 0) else {
        return "—".to_string();
    };
    if v >= 1000 {
        format!("默频 {:.2} GHz", v as f32 / 1000.0)
    } else {
        format!("默频 {v} MHz")
    }
}

/// 核心 / 线程胶囊：两边的实际读取值都写全；即使 6 核 6 线程（无 SMT / vCPU 1:1）也不省略线程。
fn cpu_core_text(cpu: &CpuInfo) -> String {
    match (cpu.cores, cpu.threads) {
        (Some(c), Some(th)) => format!("{c} 核 · {th} 线程"),
        (Some(c), None) => format!("{c} 核"),
        (None, Some(th)) => format!("{th} 线程"),
        (None, None) => "处理器信息未读取".to_string(),
    }
}

fn vendor_short(v: &str) -> String {
    let l = v.to_ascii_lowercase();
    if l.contains("american megatrends") || l.contains("ami") {
        "AMI".to_string()
    } else if l.contains("insyde") {
        "Insyde".to_string()
    } else if l.contains("phoenix") {
        "Phoenix".to_string()
    } else if l.contains("lenovo") {
        "Lenovo".to_string()
    } else if l.contains("dell") {
        "Dell".to_string()
    } else if l.contains("hp") || l.contains("hewlett") {
        "HP".to_string()
    } else if l.contains("apple") {
        "Apple".to_string()
    } else if l.contains("vmware") {
        "VMware".to_string()
    } else if l.contains("microsoft") {
        "Microsoft".to_string()
    } else if l.contains("oracle") {
        "Oracle".to_string()
    } else if l.contains("qemu") || l.contains("red hat") {
        "QEMU".to_string()
    } else {
        v.chars().take(12).collect::<String>()
    }
}

// ---------- 磁盘与分区 ----------

struct SegView {
    part: u64,
    color: u32,
    name: String,
    cap: String,
    raw: u64,
    tip_title: String,
    tip_meta: String,
}

struct PartView {
    id: u64,
    color: u32,
    name: String,
    tag: String,
    size: String,
    free: String,
    low: bool,
    fs: String,
    bl: String,
    bl_kind: u8,
    status: String,
    warn: bool,
    tip_title: String,
    tip_meta: String,
}

struct DiskView {
    index: u32,
    model: String,
    style: &'static str,
    capacity: String,
    badge: (&'static str, u8),
    is_current: bool,
    note: Option<String>,
    segs: Vec<SegView>,
    rows: Vec<PartView>,
}

#[cfg(debug_assertions)]
fn current_part_sel(s: &Snapshot, item: Option<&InstalledOs>) -> Option<u64> {
    if s.pe {
        let it = item?;
        let d = s.disks.iter().find(|d| d.index == it.volume.disk)?;
        let i = d.parts.iter().position(|p| p.offset == it.volume.offset)?;
        Some(part_id(d.index, i))
    } else {
        let d = s.current_disk()?;
        let i = d.parts.iter().position(|p| p.current)?;
        Some(part_id(d.index, i))
    }
}

fn disk_views(s: &Snapshot, item: Option<&InstalledOs>) -> Vec<DiskView> {
    let pe = s.pe;
    let current_disk = if pe {
        item.map(|it| it.volume.disk)
    } else {
        s.current_disk().map(|d| d.index)
    };
    let mut out = Vec::new();
    for d in s.disks.iter().filter(|d| !d.removable) {
        let style = match d.style {
            PartStyle::Gpt => "GPT",
            PartStyle::Mbr => "MBR",
            PartStyle::Raw => "RAW",
            PartStyle::Unknown => "—",
        };
        let is_current = Some(d.index) == current_disk;
        let badge = if d.layout_failed {
            ("布局未知", 0)
        } else if is_current {
            ("当前系统盘", 1)
        } else if d.parts.is_empty() {
            ("空盘", 0)
        } else {
            ("数据盘", 0)
        };
        let mut segs = Vec::new();
        let mut rows = Vec::new();
        for (i, p) in d.parts.iter().enumerate() {
            let id = part_id(d.index, i);
            let is_cur = if pe {
                item.map(|it| it.volume.disk == d.index && it.volume.offset == p.offset)
                    .unwrap_or(false)
            } else {
                p.current
            };
            let kind = if is_cur && p.kind == PartKind::Data {
                PartKind::System
            } else {
                p.kind
            };
            let color = part_color(kind);
            let name = part_name_kind(p, kind);
            let cap = cap_text(p.size);
            let tag = p.label.clone().unwrap_or_default();
            let data_like = matches!(kind, PartKind::System | PartKind::Data);
            let low = data_like && p.free.map(|f| f < 20 * (1 << 30)).unwrap_or(false);
            let status = if is_cur {
                "当前系统".to_string()
            } else if p.locked {
                "已锁定".to_string()
            } else if low {
                "空间紧张".to_string()
            } else if kind == PartKind::Recovery {
                "WinRE".to_string()
            } else if kind == PartKind::Esp {
                "引导分区".to_string()
            } else {
                String::new()
            };
            let (bl, bl_kind) = match p.bitlocker {
                Some(true) => ("已加密".to_string(), 2),
                Some(false) => ("未加密".to_string(), 1),
                None => ("—".to_string(), 0),
            };
            let tip_title = if !tag.is_empty() {
                format!("{name} {tag}")
            } else if kind == PartKind::Esp {
                format!("{name} 引导分区")
            } else if kind == PartKind::Msr {
                "MSR 保留分区".to_string()
            } else if kind == PartKind::Recovery {
                "恢复分区".to_string()
            } else {
                name.clone()
            };
            let tip_meta = if p.locked {
                format!("{cap} · 已锁定")
            } else if let Some(f) = p.free {
                format!("{cap} · 可用 {}", cap_text(f))
            } else if let Some(fs) = p.fs.as_ref() {
                format!("{cap} · {fs}")
            } else {
                cap.clone()
            };
            rows.push(PartView {
                id,
                color,
                name: name.clone(),
                tag: tag.clone(),
                size: cap.clone(),
                free: p.free.map(cap_text).unwrap_or_else(|| "—".to_string()),
                low,
                fs: p.fs.clone().unwrap_or_else(|| "—".to_string()),
                bl: bl.clone(),
                bl_kind,
                status: status.clone(),
                warn: is_cur || p.locked || low,
                tip_title: tip_title.clone(),
                tip_meta: tip_meta.clone(),
            });
            segs.push(SegView {
                part: id,
                color,
                name,
                cap,
                raw: p.size,
                tip_title,
                tip_meta,
            });
        }
        if d.unallocated > d.size / 100 {
            let id = ((d.index as u64) << 32) | 0xFFFF_FFFEu64;
            let cap = cap_text(d.unallocated);
            segs.push(SegView {
                part: id,
                color: sem::OTH,
                name: "未分配".to_string(),
                cap: cap.clone(),
                raw: d.unallocated,
                tip_title: "未分配空间".to_string(),
                tip_meta: cap,
            });
        }
        let note = if d.layout_failed {
            Some("可能为动态磁盘或存储池".to_string())
        } else if d.parts.is_empty() {
            Some("不划分区 · 需先分区请用 Windows 官方安装器".to_string())
        } else {
            None
        };
        out.push(DiskView {
            index: d.index,
            model: d.model.clone().unwrap_or_else(|| "—".to_string()),
            style,
            capacity: cap_text(d.size),
            badge,
            is_current,
            note,
            segs,
            rows,
        });
    }
    out
}

/// 实际可用的段间距：正常情况保留调用方给的设计间距；只有段数极多/窗口极窄，
/// gap 自身就会超过 total_w 时，才把 gap 压到 `total_w / (n - 1)`。
/// 绘制与分配必须使用同一个返回值，否则分配时缩了 gap、绘制时仍按原 gap 推进会溢出。
fn fit_gap(n: usize, total_w: i32, gap: i32) -> i32 {
    if n <= 1 {
        return gap.max(0);
    }
    let gap = gap.max(0);
    let total_w = total_w.max(0) as i64;
    if gap as i64 * (n as i64 - 1) <= total_w {
        gap
    } else {
        (total_w / (n as i64 - 1)).max(0) as i32
    }
}

fn alloc_widths(segs: &[SegView], total_w: i32, gap: i32, min_w: i32) -> Vec<i32> {
    let n = segs.len();
    if n == 0 {
        return Vec::new();
    }
    if total_w <= 0 {
        return vec![0; n];
    }
    if n == 1 {
        return vec![total_w.max(0)];
    }
    let n_i = i32::try_from(n).unwrap_or(i32::MAX);
    // 先在整数域算可用宽度，避免 gap*(n-1) 溢出。gap 已由 fit_gap 保证放得下。
    let gap = fit_gap(n, total_w, gap);
    let usable = (total_w as i64 - gap as i64 * (n_i as i64 - 1)).clamp(0, total_w as i64) as i32;
    if usable <= 0 {
        return vec![0; n];
    }
    // 像素比段数还少：给占比最大的 usable 个分段各 1px，其余 0（宽/间隙总和仍 = total_w 内）。
    if (usable as usize) < n {
        let mut widths = vec![0i32; n];
        let mut idx: Vec<usize> = (0..n).collect();
        idx.sort_by(|&a, &b| segs[b].raw.cmp(&segs[a].raw).then(a.cmp(&b)));
        for &i in idx.iter().take(usable as usize) {
            widths[i] = 1;
        }
        return widths;
    }
    let total: u128 = segs.iter().map(|s| s.raw as u128).sum::<u128>().max(1);
    // min_w 是“小分区别消失”的期望下限；空间不够时先降下限（至少每段 1px），
    // 不能像旧实现那样无条件给 min_w 导致 Σwidth+gaps > total_w。
    let eff_min = min_w.max(0).min(usable / n_i).max(1);
    let mut widths = vec![0i32; n];
    let mut fixed = 0i32;
    let mut flags = vec![false; n];
    let mut flex_sum: u128 = 0;
    for (i, s) in segs.iter().enumerate() {
        if (s.raw as u128 * usable as u128) < total * eff_min as u128 {
            widths[i] = eff_min;
            flags[i] = true;
            fixed += eff_min;
        } else {
            flex_sum += s.raw as u128;
        }
    }
    if flex_sum == 0 {
        // 全是极小段：把可用宽度平均分给最后一段
        let rest = (usable - fixed).max(0);
        if let Some(last) = widths.last_mut() {
            *last += rest;
        }
        return widths;
    }
    let rem = (usable - fixed).max(0) as u128;
    let mut used = 0i32;
    let mut last_flex = None;
    for (i, s) in segs.iter().enumerate() {
        if flags[i] {
            continue;
        }
        let w = (rem * s.raw as u128 / flex_sum) as i32;
        widths[i] = w;
        used += w;
        last_flex = Some(i);
    }
    if let Some(i) = last_flex {
        widths[i] += (usable - fixed - used).max(0);
    }
    widths
}

fn role_badge(
    c: &Canvas,
    t: &Theme,
    right_x: i32,
    center_y: i32,
    label: &str,
    current: bool,
) -> i32 {
    let fs = z(t, 12);
    let th = c.measure(label, fs, W_STRONG).cy;
    let h = z(t, 25);
    let dot_gap = if current { z(t, 6) + z(t, 6) } else { 0 };
    let w = c.measure(label, fs, W_STRONG).cx + dot_gap + z(t, 19);
    let x = right_x - w;
    let y = center_y - h / 2;
    let (bg, border, fg) = if current {
        (t.warn_soft, t.warn_line, t.warn)
    } else {
        (t.bg, t.line, t.ink2)
    };
    c.round_rect(&rc(x, y, w, h), bg, border, z(t, 6));
    let mut tx = x + z(t, 9);
    if current {
        c.round_rect(
            &rc(tx, y + h / 2 - z(t, 2), z(t, 6), z(t, 6)),
            t.warn,
            t.warn,
            z(t, 3),
        );
        tx += z(t, 11);
    }
    let base = box_base(c, y, h, fs, W_STRONG, false);
    c.text_baseline(tx, base, label, fg, fs, W_STRONG, false);
    let _ = th;
    w
}

fn fill_chip(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    h: i32,
    label: &str,
    fs: i32,
    fg: u32,
    bg: u32,
    border: u32,
    mono: bool,
) -> i32 {
    let tw = if mono {
        c.measure_mono(label, fs, W_STRONG).cx
    } else {
        c.measure(label, fs, W_STRONG).cx
    };
    let w = tw + z(t, 14);
    c.round_rect(&rc(x, y, w, h), bg, border, z(t, 4));
    let base = box_base(c, y, h, fs, W_STRONG, false);
    if mono {
        c.text_baseline(x + z(t, 7), base, label, fg, fs, W_STRONG, true);
    } else {
        c.text_baseline(x + z(t, 7), base, label, fg, fs, W_STRONG, false);
    }
    w
}

fn draw_lock_chip(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    h: i32,
    label: &str,
    kind: u8,
) -> (i32, bool) {
    let fs = z(t, 12);
    if kind == 0 {
        return (0, false);
    }
    let (fg, bg, line, ic) = if kind == 2 {
        (t.warn, t.warn_soft, t.warn_line, Icon::LockClosed)
    } else {
        (t.ok, t.ok_soft, t.ok_line, Icon::LockOpen)
    };
    let text_w = c.measure(label, fs, W_STRONG).cx;
    let ic_w = z(t, 13);
    let w = z(t, 8) + ic_w + z(t, 4) + text_w + z(t, 8);
    c.round_rect(&rc(x, y, w, h), bg, line, z(t, 4));
    icon(c, ic, x + z(t, 8), y + (h - ic_w) / 2, ic_w, fg);
    let base = box_base(c, y, h, fs, W_STRONG, false);
    c.text_baseline(
        x + z(t, 8) + ic_w + z(t, 4),
        base,
        label,
        fg,
        fs,
        W_STRONG,
        false,
    );
    (w, true)
}

/// 画分段条，返回各段的完整 x 宽度（供动画用），并把每段登记成悬停命中区。
unsafe fn draw_bar(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    d: &DiskView,
    x: i32,
    y: i32,
    w: i32,
    anim: bool,
    p: f32,
    hover: Option<u64>,
    pinned: Option<u64>,
) {
    let h = z(t, 13);
    let gap = fit_gap(d.segs.len(), w, z(t, 2));
    let track = pick(t, rgb(0xED, 0xF1, 0xF3), t.line);
    c.round_rect(&rc(x, y, w, h), track, track, h / 2);
    if d.segs.is_empty() {
        return;
    }
    let min_w = z(t, 5);
    let widths = alloc_widths(&d.segs, w, gap, min_w);
    let mut sx = x;
    for (i, s) in d.segs.iter().enumerate() {
        // alloc_widths 保证 Σwidth+gaps ≤ w；0 宽分段不再被 max(1) 重新撑宽。
        let fw = widths[i].max(0);
        let full_rc = rc(sx, y, fw, h);
        // 链接行也使用同一个悬停 id；悬停段略抬高，点击固定后再加强调描边。
        let hovered = hover == Some(s.part);
        let selected = pinned == Some(s.part);
        let active = hovered || selected;
        let q = if anim {
            let delay = 0.08 + i as f32 * 0.065;
            ease((p - delay) / 0.46)
        } else {
            1.0
        };
        let aw = ((fw as f32) * q).round() as i32;
        if aw > 0 {
            let ah = if active { h + z(t, 3) } else { h };
            let ay = y - (ah - h) / 2;
            let top = brighten(
                s.color,
                if selected {
                    1.20
                } else if hovered {
                    1.18
                } else {
                    1.13
                },
            );
            c.round_rect_gradient(
                &rc(sx, ay, aw.max(1), ah),
                z(t, 4),
                top,
                s.color,
                (0.0, 0.0),
                (0.0, 1.0),
            );
            if selected {
                c.round_stroke(&rc(sx, ay, aw.max(1), ah), t.accent, z(t, 4), z(t, 2));
            }
        }
        if fw > 0 {
            let tip_rc = if active {
                rc(sx, y - z(t, 2), fw, h + z(t, 3))
            } else {
                full_rc
            };
            app.hw_hits.push(HwHit {
                part: s.part,
                rc: tip_rc,
                bar_left: x,
                bar_right: x + w,
                color: s.color,
                title: s.tip_title.clone(),
                meta: s.tip_meta.clone(),
            });
        }
        sx += fw + gap;
    }
}

fn draw_disk_head(
    c: &Canvas,
    t: &Theme,
    d: &DiskView,
    x: i32,
    top: i32,
    right: i32,
    head_h: i32,
) -> i32 {
    let iconbox = z(t, 34);
    let (bg, border, fg) = if d.is_current {
        (warm_icon_bg(t), warm_icon_line(t), warm_icon_fg(t))
    } else {
        (storage_bg(t), storage_bg(t), storage_fg(t))
    };
    c.round_rect(&rc(x, top, iconbox, iconbox), bg, border, z(t, 9));
    icon(c, Icon::Drive, x + z(t, 8), top + z(t, 7), z(t, 18), fg);
    let tx = x + iconbox + z(t, 10);
    let title = format!("磁盘 {}", d.index);
    let tfs = z(t, 16);
    let sfs = z(t, 12);
    let th = line_h(c, &title, tfs, W_TITLE);
    let model_line_h = z(t, 16);
    let block_h = th + model_line_h - z(t, 2);
    let start = top + (head_h - block_h) / 2;
    let title_base = c.baseline_of(start, tfs, W_TITLE);
    c.text_baseline(tx, title_base, &title, t.ink, tfs, W_TITLE, false);
    // 角色胶囊（当前系统盘保留暖色）
    let role_label = d.badge.0;
    let _ = role_badge(c, t, right, top + head_h / 2, role_label, d.is_current);
    // 第二行：型号 · 容量 · 分区表；右侧留出角色胶囊位置
    let role_w = c.measure(role_label, z(t, 12), W_STRONG).cx
        + z(t, 19)
        + if d.is_current { z(t, 12) } else { 0 };
    let avail_right = right - role_w - z(t, 11);
    let spec_y = start + th - z(t, 2);
    let rest = format!(" · {} · {}", d.capacity, d.style);
    let rest_w = c.measure(&rest, sfs, W_BODY).cx;
    let model_max = (avail_right - tx - rest_w - z(t, 2)).max(z(t, 30));
    let model_w = c.measure_mono(&d.model, sfs, W_BODY).cx.min(model_max);
    // 型号与后面的容量 / 分区表共用同一条基线，避免等宽型号与比例字体的分隔符上下错位。
    let spec_base = c.baseline_of(spec_y, sfs, W_BODY);
    c.text_baseline_ellipsis(
        &rc(tx, spec_y, model_w, model_line_h),
        spec_base,
        &d.model,
        table_cell(t),
        sfs,
        W_BODY,
        true,
    );
    c.text_baseline(
        tx + model_w + z(t, 3),
        spec_base,
        &rest,
        t.ink2,
        sfs,
        W_BODY,
        false,
    );
    head_h
}

fn draw_legend(c: &Canvas, t: &Theme, d: &DiskView, x: i32, y: i32, w: i32) -> i32 {
    let fs = z(t, 12);
    let h = c.measure("汉", fs, W_BODY).cy;
    let dot = z(t, 7);
    let mut lx = x;
    for s in &d.segs {
        if s.name.is_empty() {
            continue;
        }
        let name_w = c.measure(&s.name, fs, W_STRONG).cx;
        let cap_w = c.measure(&s.cap, fs, W_BODY).cx;
        let fixed = dot + z(t, 5) + z(t, 4) + z(t, 14) + cap_w;
        // 卷标很长时按剩余宽度省略，不能撑出卡片；连省略号都放不下就停止追加图例。
        let room = w - (lx - x) - fixed;
        let ell_w = c.measure("…", fs, W_STRONG).cx;
        if room < name_w.min(ell_w).max(1) {
            break;
        }
        let name_room = name_w.min(room);
        c.round_rect(
            &rc(lx, y + (h - dot) / 2, dot, dot),
            s.color,
            s.color,
            z(t, 2),
        );
        lx += dot + z(t, 5);
        let base = c.baseline_of(y, fs, W_STRONG);
        if name_room == name_w {
            c.text_baseline(lx, base, &s.name, t.ink2, fs, W_STRONG, false);
        } else {
            let name_h = c.measure("汉", fs, W_STRONG).cy;
            c.text_ellipsis(
                &rc(lx, y + (h - name_h) / 2, name_room, name_h),
                &s.name,
                t.ink2,
                fs,
                W_STRONG,
                false,
            );
        }
        lx += name_room + z(t, 4);
        c.text_baseline(lx, base, &s.cap, t.ink3, fs, W_BODY, false);
        lx += cap_w + z(t, 14);
    }
    h
}

fn col_layout(
    t: &Theme,
    inner_x: i32,
    inner_w: i32,
) -> (i32, i32, i32, i32, i32, i32, i32, i32, i32, i32, i32) {
    let size_col = z(t, 76);
    let free_col = z(t, 82);
    let fs_col = z(t, 84);
    let bl_col = z(t, 96);
    let st_col = z(t, 98);
    let gap = z(t, 16);
    let fixed = size_col + free_col + fs_col + bl_col + st_col + gap * 5;
    let x_size = inner_x + (inner_w - fixed) + gap;
    let x_free = x_size + size_col + gap;
    let x_fs = x_free + free_col + gap;
    let x_bl = x_fs + fs_col + gap;
    let x_st = x_bl + bl_col + gap;
    (
        inner_x, x_size, x_free, x_fs, x_bl, x_st, size_col, free_col, fs_col, bl_col, st_col,
    )
}

unsafe fn draw_table(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    d: &DiskView,
    x: i32,
    y: i32,
    w: i32,
    hover: Option<u64>,
    pinned: Option<u64>,
) -> i32 {
    let hdr_h = z(t, 30);
    let row_h = z(t, 38);
    let table_h = hdr_h + d.rows.len() as i32 * row_h;
    c.round_rect(&rc(x, y, w, table_h), table_bg(t), t.line, t.radius_lg);
    let inner_x = x + z(t, 12);
    let inner_w = w - z(t, 24);
    let col_gap = z(t, 16);
    let (p_x, x_size, x_free, x_fs, x_bl, x_st, size_col, free_col, _fs_col, _bl_col, st_col) =
        col_layout(t, inner_x, inner_w);
    let hfs = z(t, 12);
    let hb = box_base(c, y, hdr_h, hfs, W_STRONG, false);
    c.text_baseline(p_x, hb, "分区", table_head(t), hfs, W_STRONG, false);
    let s = c.measure("容量", hfs, W_STRONG).cx;
    c.text_baseline(
        x_size + size_col - s,
        hb,
        "容量",
        table_head(t),
        hfs,
        W_STRONG,
        false,
    );
    let s = c.measure("可用", hfs, W_STRONG).cx;
    c.text_baseline(
        x_free + free_col - s,
        hb,
        "可用",
        table_head(t),
        hfs,
        W_STRONG,
        false,
    );
    c.text_baseline(x_fs, hb, "文件系统", table_head(t), hfs, W_STRONG, false);
    c.text_baseline(x_bl, hb, "BitLocker", table_head(t), hfs, W_STRONG, false);
    let s = c.measure("状态", hfs, W_STRONG).cx;
    c.text_baseline(
        x_st + st_col - s,
        hb,
        "状态",
        table_head(t),
        hfs,
        W_STRONG,
        false,
    );
    c.fill(&rc(x + 8, y + hdr_h - 1, w - 16, 1), t.line);

    for (i, row) in d.rows.iter().enumerate() {
        let ry = y + hdr_h + i as i32 * row_h;
        if i > 0 {
            c.fill(
                &rc(x + z(t, 8), ry, w - z(t, 16), 1),
                pick(t, TABLE_SEP, rgb(0x1D, 0x22, 0x32)),
            );
        }
        let hovered = hover == Some(row.id);
        let selected = pinned == Some(row.id);
        if selected {
            // 点击固定：整行浅蓝底 + 强调描边 + 更粗的蓝条，和普通悬停明显区分。
            c.round_rect(
                &rc(x + z(t, 2), ry + 1, w - z(t, 4), row_h - 2),
                t.accent_soft,
                t.accent_line,
                z(t, 6),
            );
            c.round_rect(
                &rc(x + z(t, 4), ry + z(t, 5), z(t, 4), row_h - z(t, 10)),
                t.accent,
                t.accent,
                z(t, 2),
            );
        } else if hovered {
            c.round_rect(
                &rc(x + z(t, 2), ry + 1, w - z(t, 4), row_h - 2),
                t.card,
                t.card,
                z(t, 5),
            );
            c.round_rect(
                &rc(x + z(t, 2), ry + z(t, 5), z(t, 3), row_h - z(t, 10)),
                row.color,
                row.color,
                z(t, 2),
            );
        }
        let nfs = z(t, 13);
        let nb = box_base(c, ry, row_h, nfs, W_BODY, false);
        let dot = z(t, 8);
        c.round_rect(
            &rc(p_x + z(t, 2), ry + (row_h - dot) / 2, dot, dot),
            row.color,
            row.color,
            dot / 2,
        );
        let mut tx = p_x + z(t, 2) + dot + z(t, 6);
        // 分区名 + 卷标只能占当前列左侧的可用宽度，必须给容量列（以及选中时的
        // 「已固定」胶囊）留出空位。旧实现按实际字宽一路向右画，长卷标会压到容量列。
        let pinned_pw = if selected {
            let tag = "已固定";
            let tfs = z(t, 11);
            c.measure(tag, tfs, W_STRONG).cx + z(t, 14)
        } else {
            0
        };
        let text_right = x_size - col_gap - if selected { pinned_pw + z(t, 6) } else { 0 };
        let avail_w = (text_right - tx).max(0);
        let name_w = c.measure(&row.name, nfs, W_STRONG).cx;
        let tag_fs = z(t, 12);
        let tag_w = if row.tag.is_empty() {
            0
        } else {
            c.measure(&row.tag, tag_fs, W_BODY).cx
        };
        let sep_total = z(t, 6) + 1 + z(t, 8); // 分隔线左距 + 线宽 + 右距
        if tag_w == 0 || name_w + sep_total + tag_w <= avail_w {
            // 整行放得下：保持原先的基线排版（不改变对齐与字重）。
            c.text_baseline(tx, nb, &row.name, t.ink, nfs, W_STRONG, false);
            tx += name_w;
            if tag_w > 0 {
                let sep_x = tx + z(t, 6);
                c.fill(
                    &rc(sep_x, ry + row_h / 2 - z(t, 5), 1, z(t, 11)),
                    pick(t, rgb(0xDC, 0xE5, 0xE8), t.line_strong),
                );
                c.text_baseline(sep_x + z(t, 8), nb, &row.tag, t.ink3, tag_fs, W_BODY, false);
            }
        } else {
            // 放不下：分区名与卷标都按各自预留宽度省略。卷标最多分到 1/3，
            // 且至少留出「…」的宽度；太窄时直接不画卷标，优先保证分区名可读。
            let name_h = c.measure("汉", nfs, W_STRONG).cy;
            let ell_w = c.measure("…", tag_fs, W_BODY).cx;
            let tag_enabled = tag_w > 0 && avail_w >= sep_total + ell_w + z(t, 24);
            let tag_room = if tag_enabled {
                tag_w.min((avail_w / 3).max(ell_w))
            } else {
                0
            };
            let name_room = if tag_enabled {
                (avail_w - sep_total - tag_room).max(0)
            } else {
                avail_w
            };
            c.text_ellipsis(
                &rc(tx, ry + (row_h - name_h) / 2, name_room, name_h),
                &row.name,
                t.ink,
                nfs,
                W_STRONG,
                false,
            );
            if tag_enabled {
                let sep_x = tx + name_room + z(t, 6);
                c.fill(
                    &rc(sep_x, ry + row_h / 2 - z(t, 5), 1, z(t, 11)),
                    pick(t, rgb(0xDC, 0xE5, 0xE8), t.line_strong),
                );
                let tag_h = c.measure("汉", tag_fs, W_BODY).cy;
                let tag_room = (avail_w - name_room - sep_total).max(0);
                c.text_ellipsis(
                    &rc(sep_x + z(t, 8), ry + (row_h - tag_h) / 2, tag_room, tag_h),
                    &row.tag,
                    t.ink3,
                    tag_fs,
                    W_BODY,
                    false,
                );
            }
        }
        if selected {
            let tag = "已固定";
            let tfs = z(t, 11);
            let pw = pinned_pw;
            let ph = z(t, 20);
            let pr = rc(x_size - col_gap - pw, ry + (row_h - ph) / 2, pw, ph);
            c.round_rect(&pr, t.accent, t.accent, z(t, 6));
            let pb = box_base(c, pr.top, ph, tfs, W_STRONG, false);
            c.text_baseline(
                pr.left + z(t, 7),
                pb,
                tag,
                t.accent_ink,
                tfs,
                W_STRONG,
                false,
            );
        }
        let nfs2 = z(t, 12);
        let mini_b = box_base(c, ry, row_h, nfs2, W_BODY, false);
        let sw = c.measure_mono(&row.size, nfs2, W_STRONG).cx;
        c.text_baseline(
            x_size + size_col - sw,
            mini_b,
            &row.size,
            table_size_color(t, row),
            nfs2,
            W_STRONG,
            true,
        );
        let fw = c
            .measure_mono(&row.free, nfs2, if row.low { W_STRONG } else { W_BODY })
            .cx;
        c.text_baseline(
            x_free + free_col - fw,
            mini_b,
            &row.free,
            if row.low { t.warn } else { t.ink2 },
            nfs2,
            if row.low { W_STRONG } else { W_BODY },
            true,
        );
        // 文件系统 chip
        let chip_h = z(t, 23);
        let chip_y = ry + (row_h - chip_h) / 2;
        if row.fs == "—" {
            c.text_baseline(x_fs, mini_b, "—", table_head(t), nfs2, W_BODY, false);
        } else {
            fill_chip(
                c,
                t,
                x_fs,
                chip_y,
                chip_h,
                &row.fs,
                z(t, 12),
                fs_txt(t),
                fs_bg(t),
                fs_line(t),
                true,
            );
        }
        // BitLocker chip
        if row.bl_kind == 0 {
            c.text_baseline(x_bl, mini_b, "—", table_head(t), nfs2, W_BODY, false);
        } else {
            draw_lock_chip(c, t, x_bl, chip_y, chip_h, &row.bl, row.bl_kind);
        }
        // 状态
        if !row.status.is_empty() {
            let (sc, swt) = if row.status == "当前系统" {
                (t.accent, W_STRONG)
            } else if row.warn {
                (t.warn, W_STRONG)
            } else {
                (t.ink3, W_BODY)
            };
            let stw = c.measure(&row.status, z(t, 12), swt).cx;
            c.text_baseline(
                x_st + st_col - stw,
                mini_b,
                &row.status,
                sc,
                z(t, 12),
                swt,
                false,
            );
        }
        app.hw_hits.push(HwHit {
            part: row.id,
            rc: rc(x + z(t, 2), ry, w - z(t, 4), row_h),
            bar_left: x,
            bar_right: x + w,
            color: row.color,
            title: row.tip_title.clone(),
            meta: row.tip_meta.clone(),
        });
    }
    let _ = st_col;
    table_h
}

fn table_size_color(t: &Theme, row: &PartView) -> u32 {
    if row.low {
        t.warn
    } else {
        pick(t, rgb(0x1F, 0x35, 0x49), t.ink)
    }
}

unsafe fn draw_disk_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    d: &DiskView,
    y0: i32,
    w: i32,
    anim: bool,
    p: f32,
    hover: Option<u64>,
    pinned: Option<u64>,
) -> i32 {
    let pad_x = z(t, 16);
    let pad_top = z(t, 15);
    let pad_bottom = z(t, 14);
    let head_h = z(t, 38);
    let bar_h = z(t, 13);
    let leg_gap_top = z(t, 9);
    let leg_fs = z(t, 12);
    let leg_h = c.measure("汉", leg_fs, W_BODY).cy;
    let table_gap = z(t, 11);

    if d.rows.is_empty() {
        let note_h = z(t, 32);
        let card_h = pad_top + head_h + z(t, 12) + note_h + pad_bottom;
        let r = rc(0, y0, w, card_h);
        c.sprite(SpriteId::Card, &r);
        if d.is_current {
            c.round_stroke(&r, system_border(t), t.radius_lg, 1);
        }
        draw_disk_head(c, t, d, pad_x, y0 + pad_top, w - pad_x, head_h);
        let note = d.note.clone().unwrap_or_else(|| "—".to_string());
        let nx = pad_x;
        let ny = y0 + pad_top + head_h + z(t, 12);
        c.round_rect(
            &rc(nx, ny, w - pad_x * 2, note_h),
            table_bg(t),
            t.line,
            t.radius_lg,
        );
        let base = box_base(c, ny, note_h, z(t, 12), W_BODY, false);
        c.text_ellipsis(
            &rc(nx + z(t, 12), ny, w - pad_x * 2 - z(t, 24), note_h),
            &note,
            t.ink2,
            z(t, 12),
            W_BODY,
            false,
        );
        let _ = base;
        return card_h;
    }

    let table_h = z(t, 30) + d.rows.len() as i32 * z(t, 38);
    let bar_y = y0 + pad_top + head_h + z(t, 12);
    let leg_y = bar_y + bar_h + leg_gap_top;
    let table_y = leg_y + leg_h + table_gap;
    let card_h = pad_top
        + head_h
        + z(t, 12)
        + bar_h
        + leg_gap_top
        + leg_h
        + table_gap
        + table_h
        + pad_bottom;
    let r = rc(0, y0, w, card_h);
    c.sprite(SpriteId::Card, &r);
    if d.is_current {
        let inner = rc(
            r.left + 1,
            r.top + 1,
            r.right - r.left - 2,
            r.bottom - r.top - 2,
        );
        c.round_rect_alpha(&inner, warm_tint(t), t.radius_lg - 1, 34);
        c.round_stroke(&r, system_border(t), t.radius_lg, 1);
    }
    draw_disk_head(c, t, d, pad_x, y0 + pad_top, w - pad_x, head_h);
    draw_bar(
        app,
        c,
        t,
        d,
        pad_x,
        bar_y,
        w - pad_x * 2,
        anim,
        p,
        hover,
        pinned,
    );
    draw_legend(c, t, d, pad_x, leg_y, w - pad_x * 2);
    draw_table(app, c, t, d, pad_x, table_y, w - pad_x * 2, hover, pinned);
    draw_sheen(c, t, &r, anim, p, 0.06, SHEEN_BLUE, 28);
    card_h
}

unsafe fn draw_removable(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    s: &Snapshot,
    y0: i32,
    w: i32,
    anim: bool,
    p: f32,
) -> i32 {
    let mut y = y0;
    for d in s.disks.iter().filter(|d| d.removable) {
        let pad = z(t, 14);
        let h = z(t, 58);
        let r = rc(0, y, w, h);
        c.sprite(SpriteId::Card, &r);
        let iconbox = z(t, 32);
        c.round_rect(
            &rc(pad, y + (h - iconbox) / 2, iconbox, iconbox),
            storage_bg(t),
            storage_bg(t),
            z(t, 7),
        );
        icon(
            c,
            Icon::Drive,
            pad + z(t, 7),
            y + (h - iconbox) / 2 + z(t, 6),
            z(t, 17),
            storage_fg(t),
        );
        let tx = pad + iconbox + z(t, 10);
        let name = match d.parts.iter().find_map(|q| q.letter) {
            Some(l) => format!("U 盘 {l}:"),
            None => format!("可移动介质 {}", d.index),
        };
        let nfs = z(t, 14);
        let tb = c.baseline_of(y + z(t, 16), nfs, W_STRONG);
        c.text_baseline(tx, tb, &name, t.ink, nfs, W_STRONG, false);
        let nw = c.measure(&name, nfs, W_STRONG).cx;
        let meta = match &d.model {
            Some(m) => format!("{m} · {} · 可移动", cap_text(d.size)),
            None => format!("{} · 可移动", cap_text(d.size)),
        };
        let mfs = z(t, 12);
        c.text_baseline(tx + nw + z(t, 8), tb, &meta, t.ink2, mfs, W_BODY, true);
        let bw = role_badge(c, t, w - pad, y + h / 2, "可移动", false);
        if let Some(free) = d.parts.iter().find_map(|q| q.free) {
            let ftxt = format!("可用 {}", cap_text(free));
            let fw = c.measure(&ftxt, mfs, W_STRONG).cx;
            let fb = c.baseline_of(y + z(t, 16), mfs, W_STRONG);
            c.text_baseline(
                w - pad - bw - z(t, 10) - fw,
                fb,
                &ftxt,
                if free < 20 * (1 << 30) {
                    t.warn
                } else {
                    t.ink2
                },
                mfs,
                W_STRONG,
                false,
            );
        }
        draw_sheen(c, t, &r, anim, p, 0.08, SHEEN_BLUE, 28);
        y += h + z(t, 12);
    }
    let _ = app;
    y
}

unsafe fn draw_empty(c: &Canvas, t: &Theme, w: i32, y0: i32, denied: bool) -> i32 {
    let title = if denied {
        "无法读取磁盘与分区"
    } else {
        "未枚举到物理磁盘"
    };
    let hint = if denied {
        "请以管理员身份重新运行本程序，才能读取磁盘与分区"
    } else {
        "可能为虚拟环境，或存储驱动 / 该盘不可用"
    };
    let pad = z(t, 16);
    let h = z(t, 80);
    let r = rc(0, y0, w, h);
    c.sprite(SpriteId::Card, &r);
    let tfs = z(t, 15);
    c.text_baseline(
        pad,
        c.baseline_of(y0 + z(t, 17), tfs, W_STRONG),
        title,
        t.ink,
        tfs,
        W_STRONG,
        false,
    );
    c.text_ellipsis(
        &rc(pad, y0 + z(t, 43), w - pad * 2, z(t, 19)),
        hint,
        t.ink3,
        z(t, 12),
        W_BODY,
        false,
    );
    h + z(t, 14)
}

// ---------- 页面骨架 / 工具层 ----------

fn draw_section_head(c: &Canvas, t: &Theme, w: i32, y: i32, disks: usize, parts: usize) -> i32 {
    let fs = z(t, 16);
    let h = line_h(c, "磁盘与分区", fs, W_TITLE);
    c.text(0, y, "磁盘与分区", t.ink, fs, W_TITLE);
    let hw = c.measure("磁盘与分区", fs, W_TITLE).cx;
    let count = format!("{disks} 块磁盘 · {parts} 个分区");
    let cfs = z(t, 11);
    let cw = c.measure(&count, cfs, W_STRONG).cx + z(t, 16);
    let ch = z(t, 24);
    let cx = hw + z(t, 10);
    let cy = y + (h - ch) / 2;
    c.round_rect(
        &rc(cx, cy, cw, ch),
        pick(t, rgb(0xF2, 0xF5, 0xF4), t.bg),
        t.line,
        z(t, 6),
    );
    let cb = box_base(c, cy, ch, cfs, W_STRONG, false);
    c.text_baseline(cx + z(t, 8), cb, &count, t.ink2, cfs, W_STRONG, false);
    // 右侧四色图例
    let legend_fs = z(t, 11);
    let items = [
        ("系统", sem::SYS),
        ("数据", sem::DATA),
        ("恢复", sem::REC),
        ("引导", sem::ESP),
    ];
    let dot = z(t, 7);
    let gap = z(t, 14);
    let mut total = 0;
    for (name, _) in items {
        total += dot + z(t, 5) + c.measure(name, legend_fs, W_BODY).cx + gap;
    }
    let mut lx = w - total + gap;
    let lb = box_base(c, y, h, legend_fs, W_BODY, false);
    for (name, color) in items {
        c.round_rect(
            &rc(lx, y + h / 2 - dot / 2, dot, dot),
            color,
            color,
            dot / 2,
        );
        lx += dot + z(t, 5);
        c.text_baseline(lx, lb, name, t.ink3, legend_fs, W_BODY, false);
        lx += c.measure(name, legend_fs, W_BODY).cx + gap;
    }
    y + h + z(t, 11)
}

unsafe fn draw_skeleton(c: &Canvas, t: &Theme, w: i32, y0: i32) -> i32 {
    let (hero, cpu, fw, mem, disk) = bento_rects(t, w, y0);
    c.sprite(SpriteId::CardDark, &hero);
    let inner = rc(
        hero.left + 1,
        hero.top + 1,
        hero.right - hero.left - 2,
        hero.bottom - hero.top - 2,
    );
    c.round_rect_gradient(
        &inner,
        t.radius_lg - 1,
        HERO_TOP,
        HERO_BOTTOM,
        (0.0, 0.0),
        (1.0, 1.0),
    );
    let ph = |c: &Canvas, x: i32, y: i32, pw: i32, phgt: i32, col: u32, rad: i32| {
        c.round_rect(&rc(x, y, pw, phgt), col, col, rad);
    };
    let dline = rgb(0x27, 0x45, 0x5C);
    ph(
        c,
        hero.left + z(t, 13),
        hero.top + z(t, 16),
        z(t, 52),
        z(t, 9),
        dline,
        z(t, 3),
    );
    ph(
        c,
        hero.left + z(t, 13),
        hero.top + z(t, 46),
        z(t, 112),
        z(t, 16),
        rgb(0x3A, 0x57, 0x6E),
        z(t, 4),
    );
    ph(
        c,
        hero.left + z(t, 13),
        hero.top + z(t, 68),
        z(t, 96),
        z(t, 13),
        rgb(0x3A, 0x57, 0x6E),
        z(t, 4),
    );
    ph(
        c,
        hero.left + z(t, 13),
        hero.top + z(t, 92),
        z(t, 64),
        z(t, 13),
        dline,
        z(t, 4),
    );
    for (r, col) in [
        (cpu, cpu_bg(t)),
        (fw, fw_bg(t)),
        (mem, mem_bg(t)),
        (disk, storage_bg(t)),
    ] {
        c.sprite(SpriteId::Card, &r);
        ph(
            c,
            r.left + z(t, 11),
            r.top + z(t, 11),
            z(t, 20),
            z(t, 20),
            col,
            z(t, 6),
        );
        ph(
            c,
            r.left + z(t, 38),
            r.top + z(t, 12),
            z(t, 44),
            z(t, 8),
            t.line,
            z(t, 3),
        );
        ph(
            c,
            r.left + z(t, 11),
            r.top + z(t, 40),
            z(t, 110),
            z(t, 14),
            t.line,
            z(t, 4),
        );
        ph(
            c,
            r.left + z(t, 11),
            r.top + z(t, 70),
            z(t, 72),
            z(t, 10),
            pick(t, rgb(0xF0, 0xF2, 0xF3), t.line),
            z(t, 3),
        );
    }
    let mut y = y0 + hero.bottom - hero.top + z(t, 12);
    let fs = z(t, 15);
    let h = line_h(c, "磁盘与分区", fs, W_TITLE);
    ph(c, 0, y + z(t, 2), z(t, 96), z(t, 15), t.line, z(t, 4));
    y += h + z(t, 9);
    for i in 0..2 {
        let ch = if i == 0 { z(t, 160) } else { z(t, 230) };
        c.sprite(SpriteId::Card, &rc(0, y, w, ch));
        ph(
            c,
            z(t, 14),
            y + z(t, 14),
            z(t, 30),
            z(t, 30),
            t.line,
            z(t, 8),
        );
        ph(
            c,
            z(t, 54),
            y + z(t, 17),
            z(t, 112),
            z(t, 11),
            t.line,
            z(t, 3),
        );
        ph(
            c,
            z(t, 14),
            y + z(t, 58),
            w - z(t, 28),
            z(t, 11),
            pick(t, rgb(0xF0, 0xF2, 0xF3), t.line),
            z(t, 5),
        );
        ph(
            c,
            z(t, 14),
            y + z(t, 86),
            w - z(t, 28),
            z(t, 24),
            t.line,
            z(t, 4),
        );
        y += ch + z(t, 12);
    }
    let hint = "正在读取硬件信息…";
    let hfs = z(t, 11);
    let hw = c.measure(hint, hfs, W_BODY).cx;
    c.text((w - hw) / 2, y, hint, t.ink3, hfs, W_BODY);
    y + line_h(c, hint, hfs, W_BODY)
}

/// 浮层位置：纵向固定在分段条上方（按 `bar_top/bar_bottom`），横向以 `px` 为锚点居中。
/// 无论鼠标移动到哪里，浮层左右都不能超出该磁盘状态条的整体范围 `[bar_left, bar_right]`；
/// 分段条上方空间不足时翻到该条下方（仍与鼠标纵向位置无关）。
fn tooltip_pos(
    px: i32,
    bar_left: i32,
    bar_right: i32,
    bar_top: i32,
    bar_bottom: i32,
    tw: i32,
    th: i32,
    top_edge: i32,
    above: i32,
    below: i32,
) -> (i32, i32) {
    let max_x = (bar_right - tw).max(bar_left);
    let x = (px - tw / 2).clamp(bar_left, max_x);
    let mut y = bar_top - th - above;
    if y < top_edge {
        y = bar_bottom + below;
    }
    (x, y)
}

/// 浮层水平锚点：悬停条形段时 = 鼠标 x；悬停明细行或点击固定时 = 分段条左缘（居中后左缘对齐）。
fn tooltip_anchor_x(pointer_x: i32, follow_pointer: bool, seg_left: i32, tw: i32) -> i32 {
    if follow_pointer {
        pointer_x
    } else {
        seg_left + tw / 2
    }
}

unsafe fn draw_tooltip(
    app: &AppState,
    c: &Canvas,
    t: &Theme,
    _w: i32,
    hover: Option<u64>,
    pinned: Option<u64>,
) {
    let Some(id) = pinned.or(hover) else { return };
    let Some(h) = app.hw_hits.iter().find(|h| h.part == id) else {
        return;
    };
    let fs = z(t, 12);
    let title_w = c.measure(&h.title, fs, W_STRONG).cx;
    let meta_w = c.measure(&h.meta, fs, W_BODY).cx;
    let dot = z(t, 7);
    let pad = z(t, 10);
    let pinned_mode = pinned.is_some();
    // 普通悬停不加任何操作提示；只有真正选中固定后才显示「已固定」。
    let hint = "已固定";
    let hfs = z(t, 11);
    let hint_w = if pinned_mode {
        c.measure(hint, hfs, W_STRONG).cx
    } else {
        0
    };
    let fixed_no_text =
        pad * 2 + dot + z(t, 6) + z(t, 6) + if pinned_mode { z(t, 10) + hint_w } else { 0 };
    let full_tw = fixed_no_text + title_w + meta_w;
    // 长卷标会拼进 tip_title：浮层最大不超过所属磁盘条宽度，标题与元信息各自省略；
    // 旧实现按全文无限加宽，tooltip 会越出卡片/视口甚至盖住相邻内容。
    let max_tw = (h.bar_right - h.bar_left).max(z(t, 120));
    let tw = full_tw.min(max_tw);
    let (title_room, meta_room) = if full_tw <= max_tw {
        (title_w, meta_w)
    } else {
        let inner = (tw - fixed_no_text).max(0);
        let ell_title = c.measure("…", fs, W_STRONG).cx;
        let title_min = (ell_title + z(t, 28)).min(inner);
        let meta_room = meta_w.min((inner - title_min).max(0));
        (inner - meta_room, meta_room)
    };
    let th = z(t, 30);
    // hw_pointer 是内容坐标。h 是同一分区先登记的条形段命中项：
    // 纵向固定用它的 top/bottom；横向只有鼠标正落在条形段上、且未点击固定时才跟随鼠标，
    // 在下方明细行里左右移动或已固定时，x 固定在该分段条左缘。
    let (px, py) = app.hw_pointer;
    let valid_pointer = px > 0 || py > 0;
    let pointer_on_bar = pinned.is_none()
        && valid_pointer
        && px >= h.rc.left
        && px < h.rc.right
        && py >= h.rc.top
        && py < h.rc.bottom;
    let anchor_x = tooltip_anchor_x(px, pointer_on_bar, h.rc.left, tw);
    // 浮层与分段条贴得更近：上方 4 + 悬停段抬起的 2 逻辑 px；翻到下方时 6。
    // 横向夹紧到该磁盘状态条的左右边界，而不是整页边界。
    let (x, y) = tooltip_pos(
        anchor_x,
        h.bar_left,
        h.bar_right,
        h.rc.top,
        h.rc.bottom,
        tw,
        th,
        z(t, 3),
        z(t, 4),
        z(t, 6),
    );
    let tr = rc(x, y, tw, th);
    c.round_rect(
        &tr,
        TIP_BG,
        if pinned_mode { ARC_CYAN } else { TIP_BG },
        z(t, 6),
    );
    c.round_rect(
        &rc(x + pad, y + (th - dot) / 2, dot, dot),
        h.color,
        h.color,
        dot / 2,
    );
    let base = box_base(c, y, th, fs, W_STRONG, false);
    let mut tx = x + pad + dot + z(t, 6);
    c.text_baseline_ellipsis(
        &rc(tx, y, title_room, th),
        base,
        &h.title,
        TIP_INK,
        fs,
        W_STRONG,
        false,
    );
    tx += title_room + z(t, 6);
    if meta_room > 0 {
        c.text_baseline_ellipsis(
            &rc(tx, y, meta_room, th),
            base,
            &h.meta,
            TIP_META,
            fs,
            W_BODY,
            false,
        );
    }
    if pinned_mode {
        tx += meta_room + z(t, 10);
        // 提示用独立居中基线，比主文案小一档也仍垂直居中。
        let hb = box_base(c, y, th, hfs, W_STRONG, false);
        c.text_baseline(tx, hb, hint, ARC_CYAN, hfs, W_STRONG, false);
    }
}

/// PE 多系统切换弹层：选择要在硬件信息页查看的已安装系统。
/// 只影响本页显示，不修改启动项；由顶层绘制调用，覆盖标题栏以下区域。
pub(crate) unsafe fn hw_sys_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    if !app.hw_sys_open {
        return;
    }
    let Some(snap) = app.hw.clone() else {
        app.clear_hw_sys_modal();
        return;
    };
    let s = snap.as_ref();
    if !s.pe || s.installed.len() < 2 || app.page != crate::state::PAGE_HARDWARE {
        app.clear_hw_sys_modal();
        return;
    }
    let px = |v: i32| z(t, v);
    let n = s.installed.len();
    app.hw_sys_draft = app.hw_sys_draft.min(n - 1);
    let draft = app.hw_sys_draft;

    c.fill_alpha(area, 0x0B0D12, 54);

    let area_w = area.right - area.left;
    let card_w = px(560).min((area_w - px(36)).max(px(320)));
    let pad_top = px(22);
    let pad_x = px(24);
    let pad_bottom = px(20);
    let inner_w = card_w - pad_x * 2;
    let title_h = px(26);
    let gap_title_sub = px(4);
    let sub_h = px(20);
    let gap_list = px(14);
    let row_h = px(64);
    let row_gap = px(8);
    let max_view_h = row_h * 4 + row_gap * 3;
    let SysListMetrics {
        rows_h,
        view_h,
        max_scroll,
    } = sys_list_metrics(n, row_h, row_gap, max_view_h);
    let gap_rule = px(16);
    let rule_h = px(1).max(1);
    let gap_actions = px(14);
    let btn_h = t.btn_h;
    // 22 + 26 + 4 + 20 + 14 + rows + 16 + 1 + 14 + 33 + 20；2 行时 rows=136，合计 306。
    let card_h = pad_top
        + title_h
        + gap_title_sub
        + sub_h
        + gap_list
        + view_h
        + gap_rule
        + rule_h
        + gap_actions
        + btn_h
        + pad_bottom;
    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);

    // 全屏遮罩点击关闭；卡片本体吞掉点击（不穿透到下层）；行与按钮随后登记，命中优先。
    app.push(ElemKind::Act(Action::HwSysCancel), *area, true, false);
    c.sprite(SpriteId::Bar, &card);
    app.push(ElemKind::Blank, card, true, false);

    // 标题 / 副标题使用固定行高盒，保住样张的精确几何。
    let title_rc = rc(card.left + pad_x, card.top + pad_top, inner_w, title_h);
    c.text_ellipsis(
        &title_rc,
        "检测到多个 Windows",
        t.ink,
        px(18),
        W_TITLE,
        false,
    );
    let sub_top = title_rc.bottom + gap_title_sub;
    let sub_rc = rc(card.left + pad_x, sub_top, inner_w, sub_h);
    c.text_ellipsis(
        &sub_rc,
        "选择要在硬件信息中查看的系统。只影响此页显示，不会修改启动项。",
        t.ink2,
        px(13),
        W_BODY,
        false,
    );

    let list_top = sub_rc.bottom + gap_list;
    let view = rc(card.left + pad_x, list_top, inner_w, view_h);
    let mut scroll = app.hw_sys_scroll.clamp(0, max_scroll);
    if app.hw_sys_reveal {
        let row_step = row_h + row_gap;
        let sel_top = draft as i32 * row_step;
        let sel_bottom = sel_top + row_h;
        if sel_top < scroll {
            scroll = sel_top;
        } else if sel_bottom > scroll + view_h {
            scroll = sel_bottom - view_h;
        }
        scroll = scroll.clamp(0, max_scroll);
        app.hw_sys_reveal = false;
    }
    app.hw_sys_scroll = scroll;
    app.hw_sys_max = max_scroll;

    let row_pad_x = px(14);
    let radio_sz = px(16);
    let radio_gap = px(12);
    let title_fs = px(14);
    let title_lh = px(20);
    let meta_fs = px(12);
    let meta_lh = px(18);
    let meta_gap = px(2);
    let content_h = title_lh + meta_gap + meta_lh;
    let content_top_off = ((row_h - content_h) / 2).max(0);
    let tag_h = px(20);
    let tag_fs = px(11);
    let gap_side = px(8);
    let gap_main = px(12);
    let disk_fs = px(12);
    let disk_lh = px(18);

    let scroll_gutter = if max_scroll > 0 { px(14) } else { 0 };
    let row_w = inner_w - scroll_gutter;
    let clip = if view.bottom > view.top && view.right > view.left {
        Some(c.clip(&view))
    } else {
        None
    };

    for (i, it) in s.installed.iter().enumerate() {
        let row_top = view.top - scroll + i as i32 * (row_h + row_gap);
        let row_rc = rc(view.left, row_top, row_w, row_h);
        let visible = row_top < view.bottom && row_top + row_h > view.top;
        let selected = i == draft;
        if visible {
            let (rbg, rbd) = if selected {
                (t.accent_soft, t.accent_line)
            } else {
                (sys_row_bg(t), t.line)
            };
            c.round_rect(&row_rc, rbg, rbd, t.radius_lg);

            // 单选圈：选中为 accent 描边 + 8px 内点 + 3px 外晕。
            let radio = rc(
                row_rc.left + row_pad_x,
                row_top + (row_h - radio_sz) / 2,
                radio_sz,
                radio_sz,
            );
            if selected {
                let glow = px(3);
                let glow_rc = rc(
                    radio.left - glow,
                    radio.top - glow,
                    radio_sz + glow * 2,
                    radio_sz + glow * 2,
                );
                c.round_rect_alpha(&glow_rc, t.accent, (radio_sz + glow * 2) / 2, 26);
                c.round_rect(&radio, rbg, t.accent, radio_sz / 2);
                let dot = px(8);
                let dot_rc = rc(
                    radio.left + (radio_sz - dot) / 2,
                    radio.top + (radio_sz - dot) / 2,
                    dot,
                    dot,
                );
                c.round_rect(&dot_rc, t.accent, t.accent, dot / 2);
            } else {
                c.round_rect(&radio, rbg, sys_radio_line(t), radio_sz / 2);
            }

            // 右侧：磁盘文本 + 启动项标签（仅 BCD 默认启动项）。
            let side_right = row_rc.right - row_pad_x;
            let side_cy = row_top + row_h / 2;
            let tag_text = "当前启动项";
            let tag_w = if it.boot {
                c.measure(tag_text, tag_fs, W_STRONG).cx + px(16)
            } else {
                0
            };
            let tag_rc = rc(side_right - tag_w, side_cy - tag_h / 2, tag_w, tag_h);
            let disk_right = if it.boot {
                tag_rc.left - gap_side
            } else {
                side_right
            };
            let disk_text = volume_disk_text(&it.volume);
            let disk_w = c.measure(&disk_text, disk_fs, W_BODY).cx;

            let text_x = row_rc.left + row_pad_x + radio_sz + radio_gap;
            let text_w = (disk_right - disk_w - gap_main - text_x).max(0);
            let title_text = installed_title(it);
            let meta_text = installed_meta(it);
            c.text_ellipsis(
                &rc(text_x, row_top + content_top_off, text_w, title_lh),
                &title_text,
                t.ink,
                title_fs,
                W_STRONG,
                false,
            );
            c.text_ellipsis(
                &rc(
                    text_x,
                    row_top + content_top_off + title_lh + meta_gap,
                    text_w,
                    meta_lh,
                ),
                &meta_text,
                t.ink2,
                meta_fs,
                W_BODY,
                false,
            );
            let disk_col = if selected { HERO_KICKER } else { t.ink2 };
            c.text_ellipsis(
                &rc(disk_right - disk_w, side_cy - disk_lh / 2, disk_w, disk_lh),
                &disk_text,
                disk_col,
                disk_fs,
                W_BODY,
                false,
            );
            if it.boot {
                let tbd = if selected {
                    SYS_TAG_LINE_SEL
                } else {
                    t.accent_line
                };
                c.round_rect(&tag_rc, t.accent_soft, tbd, t.radius_sm);
                c.text_center(&tag_rc, tag_text, t.accent, tag_fs, W_STRONG);
            }
        }
        // 不可见行也登记（禁用 + 裁空），保持悬停 id 与可见行一致、不会穿透到集合外。
        let hit_rc = intersect_rect(&row_rc, &view);
        let enabled = visible && hit_rc.right > hit_rc.left && hit_rc.bottom > hit_rc.top;
        app.push(ElemKind::Act(Action::HwSysDraft(i)), hit_rc, enabled, false);
    }

    if let Some(clip) = clip {
        c.restore_clip(clip);
    }

    // 列表内滚动条：仅内容超高时显示。
    if max_scroll > 0 && view_h > 0 {
        let track_w = px(4);
        let track_x = view.right - px(5) - track_w;
        let track = rc(track_x, view.top + px(3), track_w, (view_h - px(6)).max(1));
        c.round_rect(&track, t.line, t.line, track_w / 2);
        let thumb_h = (view_h * view_h / rows_h.max(1))
            .max(px(24))
            .min(track.bottom - track.top);
        let travel = (track.bottom - track.top - thumb_h).max(0);
        let thumb_y = track.top + travel * scroll / max_scroll.max(1);
        let thumb = rc(track.left, thumb_y, track_w, thumb_h.max(1));
        c.round_rect(&thumb, t.sbar, t.sbar, track_w / 2);
    }

    let rule_y = list_top + view_h + gap_rule;
    c.fill(&rc(card.left + pad_x, rule_y, inner_w, rule_h), t.line);

    let btn_y = rule_y + rule_h + gap_actions;
    let cancel_label = "取消";
    let confirm_label = "查看此系统";
    let confirm_w = crate::screens::btn_w(c, t, confirm_label, false);
    let confirm_rc = rc(card.right - pad_x - confirm_w, btn_y, confirm_w, btn_h);
    let cancel_w = crate::screens::btn_w(c, t, cancel_label, false);
    let cancel_rc = rc(confirm_rc.left - px(10) - cancel_w, btn_y, cancel_w, btn_h);

    let cid = app.elems.len();
    widgets::button(
        c,
        t,
        &cancel_rc,
        cancel_label,
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(cid),
            pressed: app.pressed == Some(cid),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::HwSysCancel), cancel_rc, true, false);

    let kid = app.elems.len();
    widgets::button(
        c,
        t,
        &confirm_rc,
        confirm_label,
        BtnVariant::Primary,
        BtnState {
            hovered: app.hover == Some(kid),
            pressed: app.pressed == Some(kid),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::HwSysConfirm), confirm_rc, true, false);
}

// ---------- 入口 ----------

pub unsafe fn draw(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    app.hw_hits.clear();
    let title_h = c.measure("硬件信息", t.font_title, W_TITLE).cy;
    let mut y = crate::screens::head(
        app,
        c,
        t,
        w,
        0,
        "硬件信息",
        "装前先看清这台机器：磁盘布局、加密状态与运行环境。",
    );
    draw_scan_cluster(app, c, t, w, title_h);
    let Some(snap) = app.hw.clone() else {
        return draw_skeleton(c, t, w, y);
    };
    let s = snap.as_ref();
    // PE 下按界面所选已安装系统展示；devices 变化后下标越界时夹紧，空列表归零。
    if s.pe {
        let n = s.installed.len();
        if n == 0 {
            app.hw_sys_sel = 0;
        } else if app.hw_sys_sel >= n {
            app.hw_sys_sel = n - 1;
        }
        if app.hw_sys_open && n < 2 {
            app.clear_hw_sys_modal();
        }
    }
    let item: Option<&InstalledOs> = if s.pe {
        s.installed.get(app.hw_sys_sel)
    } else {
        None
    };
    #[cfg(debug_assertions)]
    let current_part = current_part_sel(s, item);
    let anim = app.hw_anim_t0.is_some();
    let p = if let Some(t0) = app.hw_anim_t0 {
        (t0.elapsed().as_secs_f32() * 1000.0 / SCAN_MS).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let orbit_deg = app
        .hw_orbit_t0
        .map(|t0| (t0.elapsed().as_secs_f32() * 18.0) % 360.0)
        .unwrap_or(0.0);
    #[cfg(debug_assertions)]
    let hover = {
        let mut h = app.hw_hover;
        // QA：--hw-hover-current 时把当前系统分区强制置为悬停态，便于截图核对条形 ↔ 行联动。
        if std::env::args().any(|a| a == "--hw-hover-current") {
            if let Some(id) = current_part {
                h = Some(id);
            }
        }
        h
    };
    #[cfg(not(debug_assertions))]
    let hover = app.hw_hover;
    #[cfg(debug_assertions)]
    let pinned = {
        let mut p = app.hw_pinned;
        // QA：--hw-pin-current 模拟“点击固定当前系统分区”，便于截图核对固定态。
        if std::env::args().any(|a| a == "--hw-pin-current") {
            if let Some(id) = current_part {
                p = Some(id);
            }
        }
        p
    };
    #[cfg(not(debug_assertions))]
    let pinned = app.hw_pinned;
    // QA：--hw-pointer X,Y 在每个 QA 帧固定鼠标内容坐标，避免实机光标移动影响截图。
    #[cfg(debug_assertions)]
    if let Some(pos) = std::env::args().position(|a| a == "--hw-pointer") {
        if let Some((x, y)) = std::env::args().nth(pos + 1).and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
        }) {
            app.hw_pointer = (x, y);
        }
    }

    let (hero, cpu, fw, mem, disk) = bento_rects(t, w, y);
    draw_hero(app, c, t, s, item, &hero, anim, p, 0.0, orbit_deg);
    draw_cpu(c, t, s, &cpu, anim, p, 0.045);
    draw_fw(c, t, s, &fw, anim, p, 0.08);
    draw_memory(c, t, s, &mem, anim, p, 0.115);
    draw_storage(c, t, s, &disk, anim, p, 0.15);
    y = y + hero.bottom - hero.top + z(t, 12);

    let views = disk_views(s, item);
    let parts: usize = s.disks.iter().map(|d| d.parts.len()).sum();
    y = draw_section_head(c, t, w, y, s.disks.len(), parts);
    if views.is_empty() {
        let denied = s.diag.iter().any(|d| d.contains("权限"));
        y += draw_empty(c, t, w, y, denied);
    } else {
        for d in &views {
            let h = draw_disk_card(app, c, t, d, y, w, anim, p, hover, pinned);
            y += h + z(t, 12);
        }
    }
    y = draw_removable(app, c, t, s, y, w, anim, p);
    // QA：--hw-pointer-bar left|right 把调试鼠标放到悬停分段条的左 / 右端内，验证横向跟随与状态条边界夹紧。
    #[cfg(debug_assertions)]
    if let Some(pos) = std::env::args().position(|a| a == "--hw-pointer-bar") {
        if let (Some(id), Some(edge)) = (hover, std::env::args().nth(pos + 1)) {
            if let Some(hit) = app.hw_hits.iter().find(|h| h.part == id) {
                let px = if edge == "right" {
                    hit.rc.right - 1
                } else {
                    hit.rc.left + 1
                };
                app.hw_pointer = (px, (hit.rc.top + hit.rc.bottom) / 2);
            }
        }
    }
    draw_tooltip(app, c, t, w, hover, pinned);
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(raw: u64) -> SegView {
        SegView {
            part: 0,
            color: 0,
            name: String::new(),
            cap: String::new(),
            raw,
            tip_title: String::new(),
            tip_meta: String::new(),
        }
    }

    #[test]
    fn segment_widths_fill_exactly_and_keep_tiny_parts_visible() {
        // Same shape as disk 1: ESP 300 MB + MSR 16 MB + C 300 GB + E 631 GB.
        let segs = vec![
            seg(300 * 1024 * 1024),
            seg(16 * 1024 * 1024),
            seg(300 * 1024 * 1024 * 1024),
            seg(631 * 1024 * 1024 * 1024),
        ];
        let widths = alloc_widths(&segs, 740, 2, 4);
        assert_eq!(widths.len(), 4);
        assert_eq!(widths[0], 4, "ESP 必须保留可见宽度");
        assert_eq!(widths[1], 4, "MSR 必须保留可见宽度");
        assert!(widths[2] > 200 && widths[3] > widths[2]);
        assert_eq!(widths.iter().sum::<i32>() + 2 * 3, 740);
    }

    #[test]
    fn segment_widths_single_part_fills_bar() {
        let widths = alloc_widths(&[seg(100)], 500, 2, 4);
        assert_eq!(widths, vec![500]);
    }

    fn sum_gaps(widths: &[i32], gap: i32) -> i64 {
        widths.iter().map(|&w| w as i64).sum::<i64>() + gap as i64 * (widths.len() as i64 - 1)
    }

    #[test]
    fn segment_widths_never_exceed_total_for_128_parts_and_narrow_bars() {
        // 128 个分区（MBR 混合扩展分区/恢复分区也会被硬件快照列出）：Σwidth+gaps 必须仍 <= total_w。
        let many: Vec<SegView> = (0..128u64)
            .map(|i| seg(16 << 20 | (i * 97 + 1) << 40))
            .collect();
        for total_w in [740, 521, 300, 200, 128, 100, 40, 4, 1, 0, -20] {
            for gap in [2, 6, 24] {
                for min_w in [4, 5, 9] {
                    let widths = alloc_widths(&many, total_w, gap, min_w);
                    assert_eq!(widths.len(), 128);
                    assert!(
                        widths.iter().all(|&w| w >= 0),
                        "不应有负宽度: total={total_w} gap={gap}"
                    );
                    let eff_gap = fit_gap(128, total_w.max(0), gap);
                    if gap as i64 * 127 <= total_w.max(0) as i64 {
                        assert_eq!(eff_gap, gap, "gap 放得下时不应被悄悄改掉");
                    }
                    assert!(
                        sum_gaps(&widths, eff_gap) <= total_w.max(0) as i64,
                        "total={total_w} gap={gap} min={min_w} sum+gaps={} exceeds",
                        sum_gaps(&widths, eff_gap)
                    );
                    assert!(widths.iter().sum::<i32>() <= total_w.max(0));
                }
            }
        }
    }

    #[test]
    fn segment_widths_tight_budget_stays_exact_and_visible() {
        // 128 段 * min_w=4 + gaps=254 > 740：旧实现会超出 total_w；现在总宽精确用满且不越界。
        let many: Vec<SegView> = (0..128u64).map(|i| seg(1 << 30 | i)).collect();
        for gap in [2, 6] {
            let widths = alloc_widths(&many, 740, gap, 4);
            let eff_gap = fit_gap(128, 740, gap);
            assert_eq!(sum_gaps(&widths, eff_gap), 740);
            if gap == 2 {
                assert_eq!(eff_gap, 2);
                assert!(widths.iter().all(|&w| w >= 1), "像素够时应保证每段至少 1px");
            }
        }
        // 常规几段仍保持原行为：小分区拿 min_w，大分区按比例分摊剩余。
        let mixed = vec![seg(1), seg(1), seg(100)];
        let widths = alloc_widths(&mixed, 100, 4, 4);
        assert_eq!(widths, vec![4, 4, 84]);
        assert_eq!(sum_gaps(&widths, 4), 100);
        // 像素少于段数：仍不超总宽，且优先给最大分区 1px，其余为 0（绘制端不再 max(1) 撑宽）。
        let w = alloc_widths(&many, 100, 2, 4);
        assert_eq!(w.iter().filter(|&&x| x == 1).count(), 100);
        assert_eq!(w.iter().sum::<i32>(), 100);
        assert_eq!(fit_gap(128, 100, 2), 0, "gap 自身超过总宽时应降为 0");
        assert_eq!(w[127], 1, "像素不够分时应优先保证最大分区可见");
        assert_eq!(w[0], 0);
    }

    fn os(product: &str, edition: &str, build: &str) -> palingenesis_core::hw::OsInfo {
        palingenesis_core::hw::OsInfo {
            product: Some(product.to_string()),
            edition: Some(edition.to_string()),
            display_version: None,
            build: Some(build.to_string()),
            ubr: None,
            arch: None,
        }
    }

    fn installed_os(
        info: palingenesis_core::hw::OsInfo,
        disk: u32,
        offset: u64,
        letter: Option<char>,
        boot: bool,
        partial: bool,
    ) -> InstalledOs {
        InstalledOs {
            os: info,
            volume: VolumeRef {
                disk,
                offset,
                letter,
            },
            boot,
            partial,
        }
    }

    #[test]
    fn installed_system_labels_use_offline_same_volume_fields() {
        let mut info = os("Windows 11 Pro for Workstations", "专业工作站版", "26200");
        info.display_version = Some("25H2".into());
        info.ubr = Some(6899);
        info.arch = Some(palingenesis_core::hw::OsArch::X64);
        let full = installed_os(info.clone(), 1, 123, Some('C'), true, false);
        assert_eq!(installed_title(&full), "Windows 11 专业工作站版");
        assert_eq!(
            installed_meta(&full),
            "版本 25H2 · Build 26200.6899 · 64 位"
        );
        assert_eq!(volume_disk_text(&full.volume), "磁盘 1 · C:");

        // 仅内核可读：不回填 PE 版本，标题退化为 Windows，保留 Build/架构。
        let mut kernel_only = os("", "", "26100");
        kernel_only.product = None;
        kernel_only.edition = None;
        kernel_only.ubr = None;
        kernel_only.arch = Some(palingenesis_core::hw::OsArch::Arm64);
        let partial = installed_os(kernel_only, 0, 0, None, false, true);
        assert_eq!(installed_title(&partial), "Windows");
        assert_eq!(
            installed_meta(&partial),
            "版本信息读取失败 · Build 26100 · ARM64"
        );
        assert_eq!(volume_disk_text(&partial.volume), "磁盘 0");
        assert_eq!(
            build_badge_text(&partial.os).as_deref(),
            Some("Build 26100")
        );

        let mut no_build = os("Windows 11", "", "");
        no_build.build = None;
        assert_eq!(build_badge_text(&no_build), None);
    }

    #[test]
    fn sys_modal_list_caps_at_four_rows_and_matches_fixed_geometry() {
        let fixed_h = 22 + 26 + 4 + 20 + 14 + 16 + 1 + 14 + 33 + 20;
        let m2 = sys_list_metrics(2, 64, 8, 280);
        assert_eq!((m2.rows_h, m2.view_h, m2.max_scroll), (136, 136, 0));
        assert_eq!(fixed_h + m2.view_h, 306);
        let m4 = sys_list_metrics(4, 64, 8, 280);
        assert_eq!((m4.rows_h, m4.view_h, m4.max_scroll), (280, 280, 0));
        let m6 = sys_list_metrics(6, 64, 8, 280);
        assert_eq!((m6.rows_h, m6.view_h, m6.max_scroll), (424, 280, 144));
        let m1 = sys_list_metrics(1, 64, 8, 280);
        assert_eq!((m1.rows_h, m1.view_h, m1.max_scroll), (64, 64, 0));
    }

    #[test]
    fn os_title_uses_real_client_versions_not_just_build_thresholds() {
        // 6.2 / 6.3 曾被 `Some(_) => 7` 误写成 Win7。
        assert_eq!(os_title(&os("Windows 8", "", "9200")), "Windows 8");
        assert_eq!(os_title(&os("Windows 8.1 Pro", "", "9600")), "Windows 8.1");
        assert_eq!(os_title(&os("Windows 7 Ultimate", "", "7601")), "Windows 7");
        assert_eq!(os_title(&os("Windows 7", "", "7600")), "Windows 7");
        assert_eq!(os_title(&os("Windows 10 Pro", "", "19045")), "Windows 10");
        assert_eq!(os_title(&os("Windows 10 Pro", "", "22000")), "Windows 11");
        assert_eq!(os_title(&os("Windows 11 Pro", "", "26100")), "Windows 11");
        // 产品名缺 Build 时按产品名判断，不能默认 Win7。
        let mut no_build = os("Windows 8.1 Pro", "", "");
        no_build.build = None;
        assert_eq!(os_title(&no_build), "Windows 8.1");
    }

    #[test]
    fn os_title_keeps_server_versions_out_of_client_10_11_buckets() {
        // Server 2016/2019/2022 的 Build 与 Win10 10/11 重叠，必须认产品名。
        assert_eq!(
            os_title(&os("Windows Server 2016 Standard", "", "14393")),
            "Windows Server 2016"
        );
        assert_eq!(
            os_title(&os("Windows Server 2019 Standard", "", "17763")),
            "Windows Server 2019"
        );
        assert_eq!(
            os_title(&os("Windows Server 2022 Datacenter", "", "20348")),
            "Windows Server 2022"
        );
        assert_eq!(
            os_title(&os("Windows Server 2025 Standard", "", "26100")),
            "Windows Server 2025"
        );
        assert_eq!(
            os_title(&os("Windows Server 2012 R2 Standard", "", "9600")),
            "Windows Server 2012 R2"
        );
        assert_eq!(
            os_title(&os("Windows Server 2008 R2 Standard", "", "7601")),
            "Windows Server 2008 R2"
        );
        assert_eq!(
            os_title(&os("Windows Server 2008 Enterprise", "", "6002")),
            "Windows Server 2008"
        );
        // 产品名被本地化/丢失但版本名含 Server：退到 Build 的 Server 表，仍不写 Win10/11。
        let mut masked = os("Windows", "", "17763");
        masked.product = Some("自定义产品".into());
        masked.edition = Some("ServerStandard".into());
        assert_eq!(os_title(&masked), "Windows Server 2019");
        // 完全没有 Server 信息时才走客户端；未知 Build 不硬猜 Win7。
        let unknown = os("Windows 10 Pro", "专业版", "not-a-number");
        assert_eq!(os_title(&unknown), "Windows 10");
    }

    #[test]
    fn cpu_names_are_readable_not_raw_smbios_strings() {
        let amd = CpuInfo {
            manufacturer: Some("Advanced Micro Devices, Inc.".into()),
            brand: Some("AMD Ryzen 7 3700X 8-Core Processor".into()),
            cores: Some(8),
            threads: Some(16),
            max_speed_mhz: Some(4400),
            clock_mhz: Some(4100),
        };
        assert_eq!(cpu_manufacturer_short(&amd), "AMD");
        assert_eq!(cpu_short(&amd), "Ryzen 7 3700X");
        // 只显示 Windows 默频；SMBIOS 的 3910 / 4400 不能作为界面的“最高”或“默频”。
        assert_eq!(cpu_clock_text(&amd), "默频 4.10 GHz");
        let vm = CpuInfo {
            max_speed_mhz: Some(3910),
            clock_mhz: Some(4100),
            ..Default::default()
        };
        assert_eq!(cpu_clock_text(&vm), "默频 4.10 GHz");
        let only_smbios = CpuInfo {
            max_speed_mhz: Some(4400),
            ..Default::default()
        };
        assert_eq!(cpu_clock_text(&only_smbios), "—");
        assert_eq!(cpu_clock_text(&CpuInfo::default()), "—");
        // 6 核 6 线程也照实写全，不省略线程。
        let six = CpuInfo {
            cores: Some(6),
            threads: Some(6),
            ..Default::default()
        };
        assert_eq!(cpu_core_text(&six), "6 核 · 6 线程");
        assert_eq!(cpu_core_text(&amd), "8 核 · 16 线程");
        let threads_only = CpuInfo {
            threads: Some(12),
            ..Default::default()
        };
        assert_eq!(cpu_core_text(&threads_only), "12 线程");
        let intel = CpuInfo {
            manufacturer: Some("Intel".into()),
            brand: Some("Intel(R) Core(TM) i7-10700 CPU @ 2.90GHz".into()),
            ..Default::default()
        };
        assert_eq!(cpu_short(&intel), "Core i7-10700");
    }

    #[test]
    fn board_vendor_is_shortened_for_the_narrow_hero() {
        let b = palingenesis_core::hw::BoardInfo {
            manufacturer: Some("ASUSTeK COMPUTER INC.".into()),
            product: Some("TUF GAMING B550M-PLUS (WI-FI)".into()),
        };
        assert_eq!(board_text(&b), "ASUS TUF GAMING B550M-PLUS (WI-FI)");
        let vm = palingenesis_core::hw::BoardInfo {
            manufacturer: Some("Intel Corporation".into()),
            product: Some("440BX Desktop Reference Platform".into()),
        };
        assert_eq!(board_text(&vm), "Intel 440BX Desktop Ref. Platform");
    }

    #[test]
    fn vm_os_edition_does_not_repeat_windows_product_name() {
        assert_eq!(
            edition_text("Windows 10 Pro for Workstations", "Windows 10"),
            "Pro for Workstations"
        );
        assert_eq!(edition_text("专业工作站版", "Windows 11"), "专业工作站版");
        assert_eq!(edition_text("Windows 11", "Windows 11"), "Windows 11");
    }

    #[test]
    fn tooltip_x_follows_pointer_while_y_stays_on_bar() {
        // 参数：锚点 x、状态条左/右、条上/下、浮层宽高、顶部边距、上/下间距。
        // 鼠标在左侧：x 居中于鼠标，y 固定在分段条上方。
        assert_eq!(
            tooltip_pos(140, 18, 750, 450, 463, 200, 30, 3, 4, 6),
            (40, 416)
        );
        // 靠左 / 靠右时只夹紧到该磁盘状态条的左右边界，不能超出条的范围。
        assert_eq!(
            tooltip_pos(10, 18, 750, 450, 463, 200, 30, 3, 4, 6),
            (18, 416)
        );
        assert_eq!(
            tooltip_pos(760, 18, 750, 450, 463, 200, 30, 3, 4, 6),
            (550, 416)
        );
        // 鼠标横向移动，x 跟着走；无论鼠标在哪个明细行（y 不同），浮层 y 都不变。
        assert_eq!(
            tooltip_pos(250, 18, 750, 450, 463, 200, 30, 3, 4, 6),
            (150, 416)
        );
        assert_eq!(
            tooltip_pos(450, 18, 750, 450, 463, 200, 30, 3, 4, 6),
            (350, 416)
        );
        // 分段条太靠上、上方放不下时，翻到该条下方，但仍与鼠标 y 无关。
        assert_eq!(
            tooltip_pos(300, 18, 750, 10, 23, 200, 30, 3, 4, 6),
            (200, 29)
        );
    }

    #[test]
    fn tooltip_x_only_follows_pointer_on_bar_without_pin() {
        // 悬停条形段且未固定：跟随鼠标 x。
        let a = tooltip_anchor_x(180, true, 59, 200);
        assert_eq!(tooltip_pos(a, 18, 750, 450, 463, 200, 30, 3, 4, 6).0, 80);
        // 悬停明细行（不跟随）与点击固定后：都固定在分段条左缘。
        let fixed = tooltip_anchor_x(180, false, 59, 200);
        assert_eq!(
            tooltip_pos(fixed, 18, 750, 450, 463, 200, 30, 3, 4, 6).0,
            59
        );
        let fixed_far = tooltip_anchor_x(620, false, 59, 200);
        assert_eq!(
            tooltip_pos(fixed_far, 18, 750, 450, 463, 200, 30, 3, 4, 6).0,
            59
        );
    }

    #[test]
    fn fit_text_matches_the_old_boundary_for_all_widths() {
        fn reference(c: &Canvas, text: &str, fs: i32, weight: i32, max_w: i32) -> String {
            if max_w <= 0 || text.is_empty() {
                return String::new();
            }
            if c.measure(text, fs, weight).cx <= max_w {
                return text.to_string();
            }
            let ell = "…";
            let mut out = String::new();
            for ch in text.chars() {
                let mut probe = out.clone();
                probe.push(ch);
                probe.push_str(ell);
                if c.measure(&probe, fs, weight).cx > max_w {
                    break;
                }
                out.push(ch);
            }
            if out.is_empty() {
                return String::new();
            }
            out.push_str(ell);
            out
        }
        unsafe {
            let c = Canvas::begin(
                windows::Win32::Graphics::Gdi::HDC(std::ptr::null_mut()),
                600,
                40,
                96,
            );
            let texts = [
                "BIOS 版本 3.2.1908 / American Megatrends Inc.",
                "Intel(R) UEFI BIOS 2025",
                "AMI",
                "超长版本号 中文与 ASCII 混排 — build 26200.1234.5678",
            ];
            for text in texts {
                for fs in [11, 13] {
                    let total = c.measure(text, fs, W_BODY).cx;
                    for max_w in [
                        0,
                        1,
                        8,
                        16,
                        24,
                        40,
                        64,
                        96,
                        128,
                        192,
                        256,
                        total - 1,
                        total,
                        total + 1,
                    ] {
                        let got = fit_text(&c, text, fs, W_BODY, max_w);
                        let want = reference(&c, text, fs, W_BODY, max_w);
                        assert_eq!(got, want, "text={text:?} fs={fs} max_w={max_w}");
                        if !got.is_empty() && got != text {
                            assert!(got.ends_with('…'));
                            assert!(c.measure(&got, fs, W_BODY).cx <= max_w);
                        }
                    }
                }
            }
            // 空串/负宽度边界。
            assert_eq!(fit_text(&c, "", 12, W_BODY, 100), "");
            assert_eq!(fit_text(&c, "abc", 12, W_BODY, 0), "");
            assert_eq!(fit_text(&c, "abc", 12, W_BODY, -5), "");
        }
    }
}
