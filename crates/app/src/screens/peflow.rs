//! PE 部署五阶段进度卡、第 3 张卡高级选项进度面板、60 秒最后确认弹窗。
//! S5c（PE 续跑屏）与 S5b（WinPE 全新安装最后一步）共用。

use super::*;

use palingenesis_core::deploy::AdvFlowState;
use palingenesis_core::options::{AdvItem, AdvPhase, AdvStatus};
use palingenesis_ui::theme::rgb;

pub(crate) const STAGE_NAMES: [&str; 5] = [
    "检查与格式化",
    "应用映像",
    "高级选项进度",
    "重建引导",
    "重启",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StageCell {
    /// waiting / active / done / failed / skipped / cancelled
    pub(crate) state: &'static str,
    pub(crate) right: String,
}

fn adv_pe_counts(items: &[AdvItem]) -> (usize, usize) {
    let pe: Vec<&AdvItem> = items.iter().filter(|i| i.is_pe_item()).collect();
    let terminal = pe
        .iter()
        .filter(|i| {
            matches!(
                i.status,
                AdvStatus::Done | AdvStatus::Skipped | AdvStatus::Failed
            )
        })
        .count();
    (terminal, pe.len())
}

/// 计算五张卡的视觉状态与右侧文案（与权威预览 47 场景一致）。
pub(crate) fn stage_cells(p: &PeProgView) -> [StageCell; 5] {
    let failed = p.failed();
    let done = p.done;
    let cur = if done { 4 } else { p.phase.min(4) as usize };
    let mut out: Vec<StageCell> = Vec::with_capacity(5);
    for i in 0..5 {
        let state;
        let right;
        // 第 3 张卡的特殊状态（无需执行 / 已取消）在完成态仍要保留；
        // 但检查/应用阶段失败（cur < 2）时第 3/4/5 张必须保持「等待」，
        // 不能被残留的旧高级选项状态覆盖。
        if i == 2 && !(failed && cur < 2) {
            match p.adv_state {
                AdvFlowState::NoOptions => {
                    state = "skipped";
                    right = "无需执行".into();
                    out.push(StageCell { state, right });
                    continue;
                }
                AdvFlowState::Cancelled => {
                    state = "cancelled";
                    right = "已取消".into();
                    out.push(StageCell { state, right });
                    continue;
                }
                _ => {}
            }
        }
        if done {
            if i == 4 {
                if p.reboot_at.is_some() {
                    state = "active";
                    let secs = p.reboot_secs_left().unwrap_or(0);
                    right = format!("{secs} 秒");
                } else {
                    state = "cancelled";
                    right = "已取消".into();
                }
            } else {
                state = "done";
                right = "完成".into();
            }
            out.push(StageCell { state, right });
            continue;
        }
        if failed {
            if i < cur {
                state = "done";
                right = "完成".into();
            } else if i == cur {
                state = "failed";
                right = "失败".into();
            } else {
                state = "waiting";
                right = "等待".into();
            }
            out.push(StageCell { state, right });
            continue;
        }
        if i < cur {
            state = "done";
            right = "完成".into();
        } else if i == cur {
            state = "active";
            right = match i {
                0 | 1 => format!("{}%", p.pct.round() as i32),
                2 => match p.adv_state {
                    AdvFlowState::Confirm => "待确认".into(),
                    AdvFlowState::Running => {
                        let (t, n) = adv_pe_counts(&p.adv_items);
                        format!("{t}/{n}")
                    }
                    AdvFlowState::Done => "完成".into(),
                    _ => "0/0".into(),
                },
                3 => format!("{}%", p.pct.round() as i32),
                4 => format!("{} 秒", 60),
                _ => String::new(),
            };
        } else {
            state = "waiting";
            right = "等待".into();
        }
        out.push(StageCell { state, right });
    }
    let mut arr = out.try_into().ok().unwrap_or_else(|| {
        std::array::from_fn(|_| StageCell {
            state: "waiting",
            right: "等待".into(),
        })
    });
    // 第 4 张失败时第 3 张保持完成；第 1/2 步失败时第 3、4 张保持等待（上面已满足）。
    if failed && cur >= 3 && arr[2].state != "skipped" && arr[2].state != "cancelled" {
        arr[2] = StageCell {
            state: "done",
            right: "完成".into(),
        };
    }
    arr
}

#[allow(dead_code)]
pub(crate) fn stage_names() -> [&'static str; 5] {
    STAGE_NAMES
}

unsafe fn draw_stage_cards(
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    cells: &[StageCell; 5],
) -> i32 {
    let sc = |v: i32| t.px(v);
    // 与权威预览 .stage-strip 对齐：5 等分、8px 间距、50px 高，单行「圆标 + 名称 + 右侧状态」。
    let gap = sc(8);
    let cw = (w - 4 * gap) / 5;
    let ch = sc(50);
    let rd = sc(18);
    let lh = c.measure("汉", t.font_mini, W_STRONG).cy;
    for (i, cell) in cells.iter().enumerate() {
        let r = rc(i as i32 * (cw + gap), y, cw, ch);
        // 卡片底/描边按状态：done=极浅绿+绿边，active=蓝软底+蓝边，failed=红软底+红边，
        // cancelled=黄软底+黄边，skipped=surface+强边，waiting=普通卡面。
        let (fill, border) = match cell.state {
            "done" => (
                if t.is_dark { t.ok_soft } else { rgb(0xF8, 0xFC, 0xF8) },
                t.ok_line,
            ),
            "active" => (t.accent_soft, t.accent_line),
            "failed" => (t.danger_soft, t.danger_line),
            "cancelled" => (t.warn_soft, t.warn_line),
            "skipped" => (t.surface, t.line_strong),
            _ => (t.card, t.line),
        };
        c.round_rect(&r, fill, border, sc(6));

        // 预览：.stage-card padding 0 6px 0 7px，gap 5px；skipped 用小间距 3px/4px/5px。
        let pad_l = if cell.state == "skipped" { sc(5) } else { sc(7) };
        let pad_r = if cell.state == "skipped" { sc(4) } else { sc(6) };
        let inner_gap = if cell.state == "skipped" { sc(3) } else { sc(5) };
        let circle_x = r.left + pad_l;
        let circle_y = r.top + (ch - rd) / 2;
        let (c_fill, c_border, c_ink) = match cell.state {
            "done" => (t.ok_soft, t.ok, t.ok),
            "active" => (t.accent, t.accent, t.accent_ink),
            "failed" => (t.danger, t.danger, t.danger_ink),
            "cancelled" => (t.warn_soft, t.warn, t.warn),
            "skipped" => (t.surface, t.line_strong, t.ink3),
            _ => (t.card, t.line_strong, t.ink2),
        };
        let circle = rc(circle_x, circle_y, rd, rd);
        c.round_rect(&circle, c_fill, c_border, rd / 2);
        match cell.state {
            "done" => {
                c.polyline(
                    &[
                        (circle_x + sc(4), circle_y + sc(10)),
                        (circle_x + sc(7), circle_y + sc(13)),
                        (circle_x + sc(14), circle_y + sc(5)),
                    ],
                    c_ink,
                    sc(2),
                );
            }
            "failed" => {
                let s = "×";
                let sz = c.measure(s, t.font_mini, W_STRONG);
                c.text(
                    circle_x + (rd - sz.cx) / 2,
                    circle_y + (rd - sz.cy) / 2,
                    s,
                    c_ink,
                    t.font_mini,
                    W_STRONG,
                );
            }
            "cancelled" | "skipped" => {
                let s = "–";
                let sz = c.measure(s, t.font_mini, W_STRONG);
                c.text(
                    circle_x + (rd - sz.cx) / 2,
                    circle_y + (rd - sz.cy) / 2,
                    s,
                    c_ink,
                    t.font_mini,
                    W_STRONG,
                );
            }
            _ => {
                let s = (i + 1).to_string();
                let sz = c.measure(&s, t.font_mini, W_STRONG);
                c.text(
                    circle_x + (rd - sz.cx) / 2,
                    circle_y + (rd - sz.cy) / 2,
                    &s,
                    c_ink,
                    t.font_mini,
                    W_STRONG,
                );
            }
        }

        // 单行布局：名称占中间可变宽（省略号截断），状态固定在最右并垂直居中。
        let name_x = circle_x + rd + inner_gap;
        let right_edge = r.right - pad_r;
        let state_weight = match cell.state {
            "done" | "waiting" => W_BODY,
            _ => W_STRONG,
        };
        let state_w = c.measure(&cell.right, t.font_mini, state_weight).cx;
        let state_x = (right_edge - state_w).max(name_x);
        let name_w = (state_x - sc(4) - name_x).max(0);
        let (name_color, name_weight) = match cell.state {
            "done" | "active" | "failed" | "cancelled" => (t.ink, W_STRONG),
            "skipped" => (t.ink2, W_STRONG),
            _ => (t.ink3, W_BODY),
        };
        let text_y = r.top + (ch - lh) / 2;
        c.text_ellipsis(
            &rc(name_x, text_y, name_w, lh),
            STAGE_NAMES[i],
            name_color,
            t.font_mini,
            name_weight,
            false,
        );
        let state_color = match cell.state {
            "done" => t.ok,
            "active" => t.accent,
            "failed" => t.danger,
            "cancelled" => t.warn,
            _ => t.ink3,
        };
        c.text_ellipsis(
            &rc(state_x, text_y, state_w.max(1), lh),
            &cell.right,
            state_color,
            t.font_mini,
            state_weight,
            true,
        );
    }
    y + ch
}

// ============ 状态环境横幅 ============

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BannerKind {
    Warn,
    Ok,
    Danger,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Neutral,
    Ok,
    Danger,
    Accent,
    Muted,
    Warn,
}

fn tone_colors(t: &Theme, tone: Tone) -> (u32, u32, u32) {
    match tone {
        Tone::Ok => (t.ok, t.ok_soft, t.ok_line),
        Tone::Danger => (t.danger, t.danger_soft, t.danger_line),
        Tone::Accent => (t.accent, t.accent_soft, t.accent_line),
        Tone::Warn => (t.warn, t.warn_soft, t.warn_line),
        Tone::Muted => (
            t.ink3,
            if t.is_dark {
                t.surface
            } else {
                rgb(0xF1, 0xF2, 0xF4)
            },
            t.line,
        ),
        Tone::Neutral => (
            t.ink2,
            if t.is_dark {
                t.surface
            } else {
                rgb(0xF7, 0xF8, 0xFA)
            },
            t.line,
        ),
    }
}

/// 部署状态横幅：琥珀警告（running / confirm）、绿色（done）、红色（fail）、蓝色信息（info）。
pub(crate) fn deploy_banner(p: &PeProgView, fresh: bool) -> (BannerKind, String) {
    let err = p
        .err
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "未知错误".into());
    if p.failed() {
        if p.phase == 0 {
            let vol = {
                let v = p.target_vol.trim();
                if v.is_empty() {
                    "C:".to_string()
                } else if v.ends_with(':') {
                    v.to_ascii_uppercase()
                } else {
                    format!("{}:", v.to_ascii_uppercase())
                }
            };
            return (
                BannerKind::Danger,
                format!(
                    "部署失败：{err} · 未格式化 {vol}、未写入映像、未修改引导，可安全重启回到原系统"
                ),
            );
        }
        if fresh {
            return (
                BannerKind::Danger,
                format!("部署失败：{err} · 目标分区可能只写了一半，请不要重启"),
            );
        }
        return (
            BannerKind::Danger,
            format!("部署失败：{err} · 不会自动重启"),
        );
    }
    if p.done {
        if p.reboot_at.is_none() {
            return (
                BannerKind::Ok,
                "部署完成 · 自动重启已取消，可手动重启进入新系统".into(),
            );
        }
        if p.adv_items.is_empty() {
            return (
                BannerKind::Ok,
                "部署完成 · 未选择高级选项（无需执行），重启后执行必做收尾并进入新系统".into(),
            );
        }
        let pe_failed = pe_failed_count(&p.adv_items);
        if pe_failed > 0 {
            return (
                BannerKind::Ok,
                format!(
                    "部署完成 · {} · {pe_failed} 项高级选项未生效（已记录，不影响使用）",
                    if fresh {
                        "重启进入新系统"
                    } else {
                        "重启进入全新 Windows"
                    }
                ),
            );
        }
        return (
            BannerKind::Ok,
            format!(
                "部署完成 · {} · 全部执行项成功",
                if fresh {
                    "重启进入新系统"
                } else {
                    "重启进入全新 Windows"
                }
            ),
        );
    }
    if is_confirm(p) {
        return (
            BannerKind::Warn,
            "等待确认：映像已应用，高级选项尚未开始 · 倒计时结束后自动执行，取消则跳过第 3 步并继续重建引导"
                .into(),
        );
    }
    if fresh {
        (
            BannerKind::Warn,
            "正在安装系统，窗口已锁定：请勿关闭软件、断电或强制关机".into(),
        )
    } else {
        (
            BannerKind::Warn,
            "正在部署，窗口已锁定：请勿关闭软件、断电或强制关机".into(),
        )
    }
}

fn banner_colors(t: &Theme, kind: BannerKind) -> (u32, u32, u32) {
    match kind {
        BannerKind::Warn => (t.warn, t.warn_soft, t.warn_line),
        BannerKind::Ok => (t.ok, t.ok_soft, t.ok_line),
        BannerKind::Danger => (t.danger, t.danger_soft, t.danger_line),
        BannerKind::Info => (t.ink, t.accent_soft, t.accent_line),
    }
}

unsafe fn draw_banner_icon(c: &Canvas, t: &Theme, x: i32, y: i32, kind: BannerKind, color: u32) {
    let px = |v: i32| t.px(v);
    let d = px(15);
    let sw = px(1).max(1);
    match kind {
        BannerKind::Ok => {
            let cx = x + d / 2;
            let cy = y + d / 2;
            let r = d / 2 - px(1);
            c.arc(cx, cy, r, px(1) as f32, 0.0, 360.0, color, 255);
            c.polyline(
                &[
                    (x + d * 30 / 100, y + d * 52 / 100),
                    (x + d * 44 / 100, y + d * 67 / 100),
                    (x + d * 72 / 100, y + d * 36 / 100),
                ],
                color,
                px(2).max(1),
            );
        }
        BannerKind::Danger => {
            let cx = x + d / 2;
            let cy = y + d / 2;
            let r = d / 2 - px(1);
            c.arc(cx, cy, r, px(1) as f32, 0.0, 360.0, color, 255);
            let m = px(5);
            c.line(cx - m, cy - m, cx + m, cy + m, color, sw);
            c.line(cx + m, cy - m, cx - m, cy + m, color, sw);
        }
        BannerKind::Warn | BannerKind::Info => {
            // 盾牌轮廓 + 感叹号。
            let pts = [
                (x + d / 2, y + d * 6 / 100),
                (x + d * 94 / 100, y + d * 22 / 100),
                (x + d * 94 / 100, y + d * 55 / 100),
                (x + d * 84 / 100, y + d * 74 / 100),
                (x + d * 68 / 100, y + d * 88 / 100),
                (x + d / 2, y + d * 94 / 100),
                (x + d * 32 / 100, y + d * 88 / 100),
                (x + d * 16 / 100, y + d * 74 / 100),
                (x + d * 6 / 100, y + d * 55 / 100),
                (x + d * 6 / 100, y + d * 22 / 100),
                (x + d / 2, y + d * 6 / 100),
            ];
            c.polyline(&pts, color, sw);
            c.line(
                x + d / 2,
                y + d * 32 / 100,
                x + d / 2,
                y + d * 58 / 100,
                color,
                px(2).max(1),
            );
            let dot = px(2).max(1);
            c.round_rect(
                &rc(x + d / 2 - dot / 2, y + d * 70 / 100, dot, dot),
                color,
                color,
                dot / 2,
            );
        }
    }
}

/// 环境横幅（严格按预览 `.env-banner`：9×12 padding、radius 6、15px 图标 + 8px 间距、13/500）。
pub(crate) unsafe fn status_banner(
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    text: &str,
    kind: BannerKind,
) -> i32 {
    let px = |v: i32| t.px(v);
    let (fg, bg, border) = banner_colors(t, kind);
    let pad_x = px(12);
    let pad_y = px(9);
    let icon = px(15);
    let gap = px(8);
    let radius = px(6);
    let font = t.font_caption;
    let inner_w = (r.right - r.left - pad_x * 2 - icon - gap).max(1);
    let lines = widgets::wrap_lines(c, text, font, W_MEDIUM, inner_w);
    let lh = c.measure("汉", font, W_MEDIUM).cy;
    let h = pad_y * 2 + lh * lines.len().max(1) as i32;
    let full = rc(r.left, r.top, r.right - r.left, h);
    c.round_rect(&full, bg, border, radius);
    let icon_y = r.top + pad_y + (lh - icon) / 2;
    draw_banner_icon(c, t, r.left + pad_x, icon_y, kind, fg);
    let tx = r.left + pad_x + icon + gap;
    let mut ty = r.top + pad_y;
    for ln in &lines {
        c.text(tx, ty, ln, fg, font, W_MEDIUM);
        ty += lh;
    }
    h
}

/// PeFresh 顶部蓝色信息横幅（`.env-banner.info` + shield 图标）。
pub(crate) unsafe fn info_banner(c: &Canvas, t: &Theme, r: &RECT, text: &str) -> i32 {
    status_banner(c, t, r, text, BannerKind::Info)
}

fn is_confirm(p: &PeProgView) -> bool {
    !p.done && !p.failed() && p.adv_state == AdvFlowState::Confirm
}

fn pe_failed_count(items: &[AdvItem]) -> usize {
    items
        .iter()
        .filter(|i| i.is_pe_item() && i.status == AdvStatus::Failed)
        .count()
}

fn waiting_labels(items: &[AdvItem]) -> Vec<String> {
    let waiting = |id: &str| {
        items
            .iter()
            .any(|i| i.id == id && i.status == AdvStatus::Waiting)
    };
    let mut out = Vec::new();
    let f2 = waiting("hook_f2");
    let f3 = waiting("hook_f3");
    match (f2, f3) {
        (true, true) => out.push("F2/F3".to_string()),
        (true, false) => out.push("F2".to_string()),
        (false, true) => out.push("F3".to_string()),
        _ => {}
    }
    if waiting("auto_logon_clean") {
        out.push("自动登录清理".to_string());
    }
    if waiting("clear_disks") {
        out.push("G9 清空其他硬盘".to_string());
    }
    if waiting("pe_rescue_clean") {
        out.push("PE 首次启动清理".to_string());
    }
    for i in items {
        if i.phase != AdvPhase::Postboot || i.status != AdvStatus::Waiting {
            continue;
        }
        if matches!(
            i.id.as_str(),
            "hook_f2" | "hook_f3" | "auto_logon_clean" | "clear_disks" | "pe_rescue_clean"
        ) {
            continue;
        }
        out.push(postboot_label(i).to_string());
    }
    out
}

fn join_cn(labels: &[String]) -> String {
    match labels.len() {
        0 => String::new(),
        1 => labels[0].clone(),
        n => {
            let last = &labels[n - 1];
            let sep = if last
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                "与 "
            } else {
                "与"
            };
            format!("{}{sep}{last}", labels[..n - 1].join("、"))
        }
    }
}

fn join_slash(labels: &[String]) -> String {
    labels.join("/")
}

// ============ 高级选项进度面板：视图模型（纯数据，可单测） ============

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AdvCounts {
    pub total: usize,
    pub done: usize,
    pub fail: usize,
    pub skip: usize,
    pub wait: usize,
    pub pending: usize,
}

pub(crate) fn adv_counts(items: &[AdvItem]) -> AdvCounts {
    let mut c = AdvCounts {
        total: items.len(),
        ..Default::default()
    };
    for it in items {
        match it.status {
            AdvStatus::Done => c.done += 1,
            AdvStatus::Failed => c.fail += 1,
            AdvStatus::Skipped => c.skip += 1,
            AdvStatus::Waiting => {
                if it.phase == AdvPhase::Postboot {
                    c.wait += 1;
                }
            }
            AdvStatus::Pending => c.pending += 1,
            AdvStatus::Running => {}
        }
    }
    c
}

fn kind_of(status: AdvStatus) -> &'static str {
    match status {
        AdvStatus::Done => "done",
        AdvStatus::Failed => "fail",
        AdvStatus::Skipped => "skip",
        AdvStatus::Running => "run",
        AdvStatus::Waiting => "wait",
        AdvStatus::Pending => "pending",
    }
}

fn status_fallback(status: AdvStatus) -> &'static str {
    match status {
        AdvStatus::Done => "完成",
        AdvStatus::Failed => "失败",
        AdvStatus::Skipped => "跳过",
        AdvStatus::Running => "进行中",
        AdvStatus::Waiting => "待进入系统后执行",
        AdvStatus::Pending => "等待确认",
    }
}

fn parse_pct(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b'%' {
            continue;
        }
        let mut j = i;
        while j > 0 && bytes[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < i {
            if let Ok(n) = text[j..i].parse::<u32>() {
                return Some(n.min(100));
            }
        }
    }
    None
}

/// 把 `status · detail` 拆成 (状态 pill 文案, 名称下方小字)。
pub(crate) fn split_status_detail(detail: &str) -> (String, String) {
    let d = detail.trim();
    if let Some(i) = d.find(" · ") {
        (
            d[..i].trim().to_string(),
            d[i + " · ".len()..].trim().to_string(),
        )
    } else {
        (d.to_string(), String::new())
    }
}

fn first_error_summary(err: &str) -> String {
    let line = err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut out: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        out.push('…');
    }
    out
}

pub(crate) fn split_item_detail(detail: &str, status: AdvStatus) -> (String, String) {
    let (mut st, mut sub) = split_status_detail(detail);
    if status == AdvStatus::Waiting && st == "待新系统首次启动" {
        st = "待首次启动".into();
        sub = "进入新系统后自动执行".into();
    }
    if st.is_empty() {
        st = status_fallback(status).into();
    }
    if status == AdvStatus::Running && (st == "等待确认" || st == "进行中") {
        st = "进行中".into();
        sub.clear();
    }
    (st, sub)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemRowView {
    /// done / fail / skip / run / wait / pending
    pub kind: &'static str,
    pub name: String,
    pub status: String,
    pub detail: String,
    pub irreversible: bool,
    pub pct: Option<u32>,
    /// 聚合父项的总进度 pill（实心 accent 白字 + 58×4 白色 mini-bar）。
    pub total: bool,
}

pub(crate) fn adv_item_row(it: &AdvItem) -> ItemRowView {
    let kind = kind_of(it.status);
    // 百分比要在 split_item_detail 清理 detail 之前从原始文本里解析。
    let run_pct = if it.status == AdvStatus::Running {
        parse_pct(&it.detail)
    } else {
        None
    };
    let (mut status, mut detail) = split_item_detail(&it.detail, it.status);
    if it.status == AdvStatus::Running && (status == "等待确认" || status.is_empty()) {
        status = "进行中".into();
        detail.clear();
    }
    if it.status == AdvStatus::Failed {
        if let Some(err) = it.error.as_deref() {
            let e = first_error_summary(err);
            if !e.is_empty() {
                detail = if detail.is_empty() {
                    e
                } else {
                    format!("{detail} · {e}")
                };
            }
        }
    }
    let pct = if it.status == AdvStatus::Running {
        parse_pct(&status).or(run_pct)
    } else {
        None
    };
    ItemRowView {
        kind,
        name: it.name.clone(),
        status,
        detail,
        irreversible: it.irreversible,
        pct,
        total: false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RescueView {
    pub parent: ItemRowView,
    pub children: Vec<ItemRowView>,
}

const RESCUE_CHILDREN: [&str; 4] = [
    "复制 PE 救援文件",
    "写入引导菜单项",
    "设置 3 秒倒计时并默认新系统",
    "校验救援引导",
];

fn rescue_fail_index(it: &AdvItem) -> usize {
    let text = format!("{} {}", it.error.as_deref().unwrap_or(""), it.detail);
    let low = text.to_ascii_lowercase();
    if text.contains("校验")
        || text.contains("覆盖")
        || text.contains("未生效")
        || text.contains("引导已重建")
    {
        3
    } else if text.contains("倒计时") || text.contains("超时") {
        2
    } else if low.contains("bcd") || low.contains("bcdedit") || text.contains("引导菜单") {
        1
    } else {
        0
    }
}

fn child_row(kind: &'static str, name: &str, status: &str, detail: &str, pct: Option<u32>) -> ItemRowView {
    ItemRowView {
        kind,
        name: name.to_string(),
        status: status.to_string(),
        detail: detail.to_string(),
        irreversible: false,
        pct,
        total: false,
    }
}

/// 从 adv_items 推导 PE 修复箱的分组卡片与子步骤状态（不伪造成功；不生成清理行）。
pub(crate) fn rescue_view(p: &PeProgView) -> Option<RescueView> {
    let rescue = p.adv_items.iter().find(|i| i.id == "pe_rescue")?;
    let kind = kind_of(rescue.status);
    let (pstatus_raw, mut pdetail) = split_item_detail(&rescue.detail, rescue.status);
    if rescue.status == AdvStatus::Failed {
        if let Some(err) = rescue.error.as_deref() {
            let e = first_error_summary(err);
            if !e.is_empty() {
                pdetail = if pdetail.is_empty() {
                    e
                } else {
                    format!("{pdetail} · {e}")
                };
            }
        }
        if pdetail.is_empty() {
            pdetail = "已回退并清理".into();
        }
    }
    let mut parent = ItemRowView {
        kind,
        name: rescue.name.clone(),
        status: pstatus_raw,
        detail: pdetail,
        irreversible: rescue.irreversible,
        pct: None,
        total: false,
    };
    if rescue.status == AdvStatus::Running {
        let n = p.pct.max(0.0).round() as u32;
        parent.status = format!("总进度 {n}%");
        parent.detail.clear();
        parent.pct = Some(n);
        parent.total = true;
    } else if matches!(rescue.status, AdvStatus::Pending | AdvStatus::Waiting) {
        parent.status = "等待确认".into();
        parent.detail.clear();
    } else if rescue.status == AdvStatus::Done {
        parent.status = "完成".into();
        parent.detail.clear();
    }

    let mut children = Vec::with_capacity(5);
    match rescue.status {
        AdvStatus::Done => {
            for name in RESCUE_CHILDREN {
                children.push(child_row("done", name, "完成", "", None));
            }
            children.push(child_row(
                "wait",
                "首次启动后自清理",
                "待首次启动",
                "进入新系统后自动执行",
                None,
            ));
        }
        AdvStatus::Failed => {
            let fail_idx = rescue_fail_index(rescue);
            let err = rescue
                .error
                .as_deref()
                .map(first_error_summary)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let d = split_item_detail(&rescue.detail, rescue.status).1;
                    (!d.is_empty()).then_some(d)
                })
                .unwrap_or_else(|| "依赖失败".into());
            for (i, name) in RESCUE_CHILDREN.iter().enumerate() {
                if i < fail_idx {
                    children.push(child_row("done", name, "完成", "", None));
                } else if i == fail_idx {
                    children.push(child_row("fail", name, "失败", &err, None));
                } else {
                    children.push(child_row("skip", name, "跳过", "依赖失败", None));
                }
            }
        }
        AdvStatus::Running => {
            let n = p.pct.max(0.0).round() as u32;
            for (i, name) in RESCUE_CHILDREN.iter().enumerate() {
                if i == 0 {
                    children.push(child_row("run", name, &format!("{n}%"), "", Some(n)));
                } else {
                    children.push(child_row("wait", name, "等待", "", None));
                }
            }
        }
        AdvStatus::Skipped => {
            let det = split_item_detail(&rescue.detail, rescue.status).1;
            for name in RESCUE_CHILDREN {
                children.push(child_row("skip", name, "跳过", &det, None));
            }
        }
        AdvStatus::Pending | AdvStatus::Waiting => {
            for name in RESCUE_CHILDREN {
                children.push(child_row("pending", name, "等待确认", "", None));
            }
        }
    }

    Some(RescueView { parent, children })
}

fn edition_head(p: &PeProgView) -> String {
    let ed = p.edition_name.trim();
    let ed = if ed.is_empty() { "Windows" } else { ed };
    let rel = p.release_label.trim();
    if rel.is_empty() {
        ed.to_string()
    } else {
        format!("{ed} · {rel}")
    }
}

fn target_tail(p: &PeProgView) -> String {
    let vol = p.target_vol.trim();
    let vol = if vol.is_empty() { "C:" } else { vol };
    format!("磁盘 {} · {}", p.target_disk, vol)
}

fn fail_meta_status(p: &PeProgView) -> &'static str {
    match p.phase {
        0 => "检查与格式化失败",
        1 => "应用映像中断",
        2 => "高级选项执行失败",
        _ => "高级选项已完成，核心引导重建失败",
    }
}

/// 主卡片 meta 行：`版本 · 版本号 → 磁盘 N · C: · 状态`（失败用阶段状态，原因在横幅/消息行）。
pub(crate) fn meta_line(p: &PeProgView) -> String {
    if p.failed() {
        return format!("{} → {} · {}", edition_head(p), target_tail(p), fail_meta_status(p));
    }
    let status = if p.done {
        if p.adv_items.is_empty() {
            "未选择高级选项，新系统引导已就绪"
        } else {
            "新系统引导已就绪"
        }
    } else {
        match p.phase {
            0 => "正在检查与格式化",
            1 => "正在应用映像",
            2 => match p.adv_state {
                AdvFlowState::Confirm => "映像已应用，等待高级选项最后确认",
                AdvFlowState::NoOptions => {
                    if p.adv_items.is_empty() {
                        "映像已应用，未选择高级选项，第 3 卡无需执行"
                    } else {
                        "映像已应用，高级选项将在进入系统后执行"
                    }
                }
                AdvFlowState::Cancelled => "高级选项已取消，准备重建引导",
                AdvFlowState::Running => "高级选项执行中",
                AdvFlowState::Done => "高级选项已完成，准备重建引导",
                AdvFlowState::None => "高级选项执行中",
            },
            3 => "正在重建引导",
            _ => "新系统引导已就绪",
        }
    };
    format!("{} → {} · {status}", edition_head(p), target_tail(p))
}

fn postboot_label(it: &AdvItem) -> &str {
    match it.id.as_str() {
        "hook_f2" => "F2",
        "hook_f3" => "F3",
        "auto_logon_clean" => "自动登录清理",
        "pe_rescue_clean" => "PE 首次启动清理",
        "clear_disks" => "G9 清空其他硬盘",
        "merge_d" => "方案② D 融回 C",
        "escort" => "全盘清理软件护航",
        _ => it.name.as_str(),
    }
}

const CONFIRM_MSG: &str =
    "映像已应用 · 高级选项尚未开始：60 秒最后确认倒计时中，可取消高级选项或等待自动执行";

/// 完成态 msg-row 左侧动态摘要。
pub(crate) fn done_summary(p: &PeProgView) -> String {
    if p.done && p.reboot_at.is_none() {
        return "部署完成 · 自动重启已取消，可手动重启；高级选项结果不受影响".into();
    }
    if p.adv_items.is_empty() {
        return "部署完成 · 未选择任何高级选项：第 3 步无需执行，重建引导已完成；必做收尾（日志整合回写、清理残留、报告）仍将执行".into();
    }
    if p.adv_state == AdvFlowState::Cancelled {
        return "用户取消高级选项：跳过 PE 内高级选项并取消系统端登记任务（含 G9）；第 4 步重建引导已完成，写入报告后进入 60 秒重启倒计时".into();
    }
    let pe_failed = pe_failed_count(&p.adv_items);
    if pe_failed > 0 {
        return format!(
            "部署完成 · {pe_failed} 项高级选项未生效，均已回退并记录；新系统可正常使用"
        );
    }
    let waits = waiting_labels(&p.adv_items);
    if waits.is_empty() {
        "部署完成 · PE 内项全部生效".into()
    } else {
        format!(
            "部署完成 · PE 内项全部生效；{}将在新系统执行",
            join_cn(&waits)
        )
    }
}

/// S5b（WinPE 全新安装）完成/运行/失败态消息行文案。
pub(crate) fn fresh_msg(p: &PeProgView) -> String {
    let vol = {
        let v = p.target_vol.trim();
        if v.is_empty() { "C:" } else { v }
    };
    if p.failed() {
        return p
            .err
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "部署失败".into());
    }
    if p.done {
        if p.reboot_at.is_none() {
            return format!("已写入 {vol} · 引导已重建；用户取消自动重启，可稍后手动重启");
        }
        if p.adv_items.is_empty() {
            return format!(
                "已写入 {vol} · 未选择任何高级选项，第 3 步无需执行；已完成重建引导，必做收尾（日志整合回写、清理残留、报告）仍将执行"
            );
        }
        if p.adv_state == AdvFlowState::Cancelled {
            return "用户取消高级选项：跳过 PE 内高级选项并取消系统端登记任务（含 G9）；第 4 步重建引导已完成，直接进入 60 秒重启倒计时".into();
        }
        let pe_failed = pe_failed_count(&p.adv_items);
        let waits = waiting_labels(&p.adv_items);
        if pe_failed > 0 {
            return format!(
                "已写入 {vol} · 引导已重建；{pe_failed} 项 PE 内高级项未生效，均已回退并记录；{} 项进入系统后任务等待执行",
                waits.len()
            );
        }
        if waits.is_empty() {
            return format!("已写入 {vol} · 引导已重建；PE 内项全部成功");
        }
        return format!(
            "已写入 {vol} · 引导已重建；PE 内项全部成功，{}将在新系统执行",
            join_slash(&waits)
        );
    }
    if is_confirm(p) {
        return CONFIRM_MSG.into();
    }
    if !p.msg.trim().is_empty() {
        return p.msg.clone();
    }
    "正在安装系统…".into()
}

fn task_msg(p: &PeProgView) -> String {
    if p.done {
        return done_summary(p);
    }
    if p.failed() {
        // 失败卡片优先显示真实失败原因（如 BitLocker 检查未通过 / 状态未知），
        // 不能被失败前的阶段提示（“核对目标磁盘与分区身份…”）盖住。
        if let Some(e) = p.err.as_deref().filter(|s| !s.trim().is_empty()) {
            return e.to_string();
        }
        if !p.msg.trim().is_empty() {
            return p.msg.clone();
        }
        return "部署失败".into();
    }
    if is_confirm(p) {
        return CONFIRM_MSG.into();
    }
    if p.msg.trim().is_empty() {
        "正在部署…".into()
    } else {
        p.msg.clone()
    }
}

/// PeFresh 主卡片标题 + 右侧 badge 映射。
pub(crate) fn fresh_head(p: &PeProgView) -> (&'static str, &'static str, Tone) {
    if p.done {
        return ("部署完成", "完成", Tone::Ok);
    }
    if p.failed() {
        return ("部署失败", "失败", Tone::Danger);
    }
    if is_confirm(p) {
        return ("等待确认", "待确认", Tone::Warn);
    }
    match p.phase {
        0 => ("检查与格式化", "进行中", Tone::Accent),
        1 => ("应用映像", "进行中", Tone::Accent),
        2 => match p.adv_state {
            AdvFlowState::NoOptions => ("高级选项进度", "无需执行", Tone::Neutral),
            AdvFlowState::Cancelled => ("高级选项进度", "已取消", Tone::Warn),
            _ => ("高级选项", "进行中", Tone::Accent),
        },
        _ => ("重建引导", "进行中", Tone::Accent),
    }
}

pub(crate) fn adv_footer_summary(items: &[AdvItem]) -> String {
    let c = adv_counts(items);
    if c.fail > 0 {
        return format!("{} 项未生效 · 重装仍成功", c.fail);
    }
    let mut parts = vec!["全部已执行项成功".to_string()];
    if c.skip > 0 {
        parts.push(format!("{} 项按规则跳过", c.skip));
    }
    if c.wait > 0 {
        parts.push(format!("{} 项进入系统后", c.wait));
    }
    parts.join(" · ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AdvBodyView {
    Stage(Box<RescueView>),
    Opts { columns: Vec<Vec<ItemRowView>> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdvSectionView {
    pub title: &'static str,
    pub tag: &'static str,
    pub tag_core: bool,
    pub count: usize,
    pub body: AdvBodyView,
}

/// 按「部署附加操作 / 已勾选的高级选项 / 进入系统后执行」分组；空分组整块隐藏。
pub(crate) fn build_adv_sections(p: &PeProgView) -> Vec<AdvSectionView> {
    let mut out = Vec::new();
    if let Some(r) = rescue_view(p) {
        out.push(AdvSectionView {
            title: "部署附加操作",
            tag: "PE 内执行",
            tag_core: true,
            count: 1, // 仅「注入 PE 修复箱」；清理 PE 引导项不在此分组显示
            body: AdvBodyView::Stage(Box::new(r)),
        });
    }
    let pe_items: Vec<ItemRowView> = p
        .adv_items
        .iter()
        .filter(|i| i.phase == AdvPhase::Pe && i.id != "pe_rescue")
        .map(adv_item_row)
        .collect();
    if !pe_items.is_empty() {
        let count = pe_items.len();
        let columns = if count >= 4 {
            let mid = count.div_ceil(2);
            vec![pe_items[..mid].to_vec(), pe_items[mid..].to_vec()]
        } else {
            vec![pe_items]
        };
        out.push(AdvSectionView {
            title: "已勾选的高级选项",
            tag: "PE 内离线写入 / 注入",
            tag_core: true,
            count,
            body: AdvBodyView::Opts { columns },
        });
    }
    let post_items: Vec<ItemRowView> = p
        .adv_items
        .iter()
        .filter(|i| i.phase == AdvPhase::Postboot)
        .map(adv_item_row)
        .collect();
    if !post_items.is_empty() {
        let count = post_items.len();
        out.push(AdvSectionView {
            title: "进入系统后执行",
            tag: "等待 · 不阻塞重启",
            tag_core: false,
            count,
            body: AdvBodyView::Opts {
                columns: vec![post_items],
            },
        });
    }
    out
}

// ============ 高级选项进度面板：绘制 ============

fn status_tone(kind: &str) -> Tone {
    match kind {
        "done" => Tone::Ok,
        "fail" => Tone::Danger,
        "run" | "wait" => Tone::Accent,
        "skip" => Tone::Muted,
        _ => Tone::Neutral,
    }
}

unsafe fn draw_pill(
    c: &Canvas,
    _t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    fg: u32,
    bg: u32,
    border: u32,
    font: i32,
    weight: i32,
    pad_x: i32,
    h: i32,
) -> i32 {
    let m = c.measure(label, font, weight);
    let w = m.cx + pad_x * 2;
    c.round_rect(&rc(x, y, w, h), bg, border, h / 2);
    let ty = y + (h - m.cy) / 2;
    c.text_ellipsis(&rc(x + pad_x, ty, m.cx.max(1), m.cy), label, fg, font, weight, false);
    w
}

unsafe fn draw_small_tag(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    tone: Tone,
) -> (i32, i32) {
    let px = |v: i32| t.px(v);
    let (fg, bg, border) = tone_colors(t, tone);
    let font = px(11);
    let m = c.measure(label, font, W_MEDIUM);
    let h = px(17).max(m.cy);
    let w = m.cx + px(10);
    c.round_rect(&rc(x, y, w, h), bg, border, px(4));
    c.text_ellipsis(
        &rc(x + px(5), y + (h - m.cy) / 2, m.cx.max(1), m.cy),
        label,
        fg,
        font,
        W_MEDIUM,
        false,
    );
    (w, h)
}

unsafe fn draw_item_icon(c: &Canvas, t: &Theme, x: i32, cy: i32, kind: &str) {
    let px = |v: i32| t.px(v);
    let d = px(18);
    let r0 = rc(x, cy - d / 2, d, d);
    let cx = x + d / 2;
    match kind {
        "done" => {
            c.round_rect(&r0, t.ok_soft, t.ok_line, d / 2);
            c.polyline(
                &[
                    (x + d * 28 / 100, cy),
                    (x + d * 45 / 100, cy + d * 18 / 100),
                    (x + d * 73 / 100, cy - d * 18 / 100),
                ],
                t.ok,
                px(2).max(1),
            );
        }
        "fail" => {
            c.round_rect(&r0, t.danger_soft, t.danger_line, d / 2);
            let m = px(5);
            let w = px(2).max(1);
            c.line(cx - m, cy - m, cx + m, cy + m, t.danger, w);
            c.line(cx + m, cy - m, cx - m, cy + m, t.danger, w);
        }
        "skip" => {
            c.round_rect(&r0, t.bg, t.line_strong, d / 2);
            c.line(cx - px(5), cy, cx + px(5), cy, t.ink3, px(2).max(1));
        }
        "run" => {
            // 预览：1.5px accent-line 圆环 + 顶部 accent 弧（静态代替旋转动画）。
            c.round_rect(&r0, t.card, t.card, d / 2);
            let r = (d / 2 - px(1)).max(1);
            let w = (px(2) as f32 * 0.75).max(1.5);
            c.arc(cx, cy, r, w, 0.0, 360.0, t.accent_line, 255);
            c.arc(cx, cy, r, w, -45.0, 90.0, t.accent, 255);
        }
        "pending" => {
            // 虚线圆边框。
            c.round_rect(&r0, t.card, t.card, d / 2);
            let r = (d / 2 - px(1)).max(1);
            let w = px(1).max(1) as f32;
            for k in 0..10 {
                c.arc(cx, cy, r, w, k as f32 * 36.0, 18.0, t.line_strong, 255);
            }
        }
        _ => {
            c.round_rect(&r0, t.card, t.line_strong, d / 2);
        }
    }
}

unsafe fn row_lh_name(c: &Canvas, t: &Theme) -> i32 {
    c.measure("汉", t.font_caption, W_STRONG).cy
}

unsafe fn row_lh_detail(c: &Canvas, t: &Theme) -> i32 {
    c.measure("汉", t.px(12), W_BODY).cy
}

unsafe fn item_row_height(c: &Canvas, t: &Theme, row: &ItemRowView, sub: bool) -> i32 {
    let px = |v: i32| t.px(v);
    let name_h = row_lh_name(c, t);
    let det_h = if row.detail.is_empty() {
        0
    } else {
        px(1) + row_lh_detail(c, t)
    };
    let raw = px(6) + name_h + det_h;
    raw.max(px(if sub { 27 } else { 30 }))
}

unsafe fn draw_item_row(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    row: &ItemRowView,
    sub: bool,
    group_parent: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let h = item_row_height(c, t, row, sub);
    let name_h = row_lh_name(c, t);
    let det_h = row_lh_detail(c, t);
    let icon_d = px(18);

    // 右侧状态 pill（可带 mini-bar / 实心总进度 pill）。
    let (pill_font, pill_pad, pill_h) = if row.total {
        (px(12), px(9), px(20))
    } else {
        (px(11), px(8), px(20))
    };
    let status_m = c.measure(&row.status, pill_font, W_STRONG);
    let bar_size = row.pct.map(|_| {
        if row.total {
            (px(58), px(4))
        } else {
            (px(32), px(3))
        }
    });
    let bar_gap = px(5);
    let pill_w = if row.status.is_empty() {
        0
    } else {
        pill_pad * 2
            + status_m.cx
            + bar_size.map(|(bw, _)| bar_gap + bw).unwrap_or(0)
    };
    let pill_x = x + w - pill_w;
    let main_x = x + icon_d + px(9);
    let main_right = if pill_w > 0 { pill_x - px(9) } else { x + w };
    let main_w = (main_right - main_x).max(1);
    let content_h = name_h
        + if row.detail.is_empty() {
            0
        } else {
            px(1) + det_h
        };
    let top = y + (h - content_h) / 2;
    draw_item_icon(c, t, x, y + h / 2, row.kind);

    let (name_color, name_weight) = if group_parent {
        let color = match row.kind {
            "skip" => t.ink3,
            "wait" | "pending" => t.ink2,
            _ => t.ink,
        };
        (color, W_STRONG)
    } else {
        match row.kind {
            "run" => (t.ink, W_STRONG),
            "done" => (t.ink, W_BODY),
            "fail" => (t.ink, W_MEDIUM),
            "skip" => (t.ink3, W_BODY),
            "wait" | "pending" => (t.ink2, W_BODY),
            _ => (t.ink, W_BODY),
        }
    };

    if row.irreversible {
        let chip_label = "不可恢复";
        let chip_font = px(11);
        let chip_m = c.measure(chip_label, chip_font, W_MEDIUM);
        let chip_h = px(16).max(chip_m.cy);
        let chip_w = chip_m.cx + px(10);
        let name_avail = (main_w - chip_w - px(5)).max(1);
        c.text_ellipsis(
            &rc(main_x, top, name_avail, name_h),
            &row.name,
            name_color,
            t.font_caption,
            name_weight,
            false,
        );
        let drawn = c
            .measure(&row.name, t.font_caption, name_weight)
            .cx
            .min(name_avail);
        let cx0 = main_x + drawn + px(5);
        let cy0 = top + (name_h - chip_h) / 2;
        c.round_rect(
            &rc(cx0, cy0, chip_w, chip_h),
            t.danger_soft,
            t.danger_line,
            px(4),
        );
        c.text_ellipsis(
            &rc(cx0 + px(5), cy0 + (chip_h - chip_m.cy) / 2, chip_m.cx.max(1), chip_m.cy),
            chip_label,
            t.danger,
            chip_font,
            W_MEDIUM,
            false,
        );
    } else {
        c.text_ellipsis(
            &rc(main_x, top, main_w, name_h),
            &row.name,
            name_color,
            t.font_caption,
            name_weight,
            false,
        );
    }
    if !row.detail.is_empty() {
        let det_color = if row.kind == "fail" {
            if t.is_dark {
                t.danger
            } else {
                rgb(0xA6, 0x43, 0x35)
            }
        } else {
            t.ink3
        };
        c.text_ellipsis(
            &rc(main_x, top + name_h + px(1), main_w, det_h),
            &row.detail,
            det_color,
            px(12),
            W_BODY,
            false,
        );
    }
    if pill_w > 0 {
        let py = y + (h - pill_h) / 2;
        let (fg, bg, border) = if row.total {
            (0xFFFFFF, t.accent, t.accent)
        } else {
            tone_colors(t, status_tone(row.kind))
        };
        c.round_rect(&rc(pill_x, py, pill_w, pill_h), bg, border, pill_h / 2);
        let tx = pill_x + pill_pad;
        c.text_ellipsis(
            &rc(tx, py + (pill_h - status_m.cy) / 2, status_m.cx.max(1), status_m.cy),
            &row.status,
            fg,
            pill_font,
            W_STRONG,
            false,
        );
        if let (Some(pct), Some((bw, bh))) = (row.pct, bar_size) {
            let bx = tx + status_m.cx + bar_gap;
            let by = py + (pill_h - bh) / 2;
            let frac = pct.min(100) as i32;
            if row.total {
                c.round_rect_alpha(&rc(bx, by, bw, bh), 0xFFFFFF, bh / 2, 82);
                let fw = bw * frac / 100;
                if fw > 0 {
                    c.round_rect(&rc(bx, by, fw, bh), 0xFFFFFF, 0xFFFFFF, bh / 2);
                }
            } else {
                c.round_rect_alpha(&rc(bx, by, bw, bh), t.accent, bh / 2, 46);
                let fw = bw * frac / 100;
                if fw > 0 {
                    c.round_rect(&rc(bx, by, fw, bh), t.accent, t.accent, bh / 2);
                }
            }
        }
    }
    h
}

unsafe fn opt_card_rows_height(c: &Canvas, t: &Theme, rows: &[ItemRowView]) -> i32 {
    let px = |v: i32| t.px(v);
    let mut h = px(3) * 2;
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            h += 1;
        }
        h += item_row_height(c, t, r, false);
    }
    h
}

unsafe fn draw_opt_card(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    min_h: i32,
    rows: &[ItemRowView],
) -> i32 {
    let px = |v: i32| t.px(v);
    let h = min_h.max(opt_card_rows_height(c, t, rows));
    c.round_rect(&rc(x, y, w, h), t.card, t.line, t.radius_lg);
    let inner_x = x + px(10);
    let inner_w = (w - px(20)).max(1);
    let mut ry = y + px(3);
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            c.line(inner_x, ry, inner_x + inner_w, ry, t.line, 1);
            ry += 1;
        }
        ry += draw_item_row(c, t, inner_x, ry, inner_w, row, false, false);
    }
    h
}

unsafe fn stage_list_height(c: &Canvas, t: &Theme, r: &RescueView) -> i32 {
    let px = |v: i32| t.px(v);
    let parent_h = item_row_height(c, t, &r.parent, false);
    let children_h: i32 = r
        .children
        .iter()
        .map(|ch| item_row_height(c, t, ch, true))
        .sum();
    px(3) + parent_h + children_h + px(2)
}

unsafe fn draw_stage_list(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    r: &RescueView,
) -> i32 {
    let px = |v: i32| t.px(v);
    let parent_h = item_row_height(c, t, &r.parent, false);
    let child_hs: Vec<i32> = r
        .children
        .iter()
        .map(|ch| item_row_height(c, t, ch, true))
        .collect();
    let children_h: i32 = child_hs.iter().sum();
    let h = px(3) + parent_h + children_h + px(2);
    c.round_rect(&rc(x, y, w, h), t.card, t.line, t.radius_lg);
    let inner_x = x + px(10);
    let inner_w = (w - px(20)).max(1);
    let mut ry = y + px(3);
    ry += draw_item_row(c, t, inner_x, ry, inner_w, &r.parent, false, true);
    let line_x = inner_x + px(8);
    let child_x = line_x + px(13);
    let child_w = (inner_w - px(8) - px(13)).max(1);
    let children_top = ry;
    for (ch, ch_h) in r.children.iter().zip(child_hs.iter()) {
        draw_item_row(c, t, child_x, ry, child_w, ch, true, false);
        ry += *ch_h;
    }
    if !r.children.is_empty() {
        let ltop = children_top + px(2);
        let lbot = (children_top + children_h - px(2)).max(ltop);
        c.line(line_x, ltop, line_x, lbot, t.line_strong, 1);
    }
    h
}

unsafe fn section_header_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    let lh = c.measure("汉", t.font_caption, W_STRONG).cy;
    let tag_lh = c.measure("汉", px(11), W_MEDIUM).cy;
    lh.max(px(17)).max(tag_lh) + px(6)
}

unsafe fn footer_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    c.measure("汉", px(12), W_BODY).cy + px(16)
}

unsafe fn section_body_height(c: &Canvas, t: &Theme, s: &AdvSectionView) -> i32 {
    match &s.body {
        AdvBodyView::Stage(r) => stage_list_height(c, t, r),
        AdvBodyView::Opts { columns } => {
            if columns.len() <= 1 {
                columns
                    .first()
                    .map(|rows| opt_card_rows_height(c, t, rows))
                    .unwrap_or(0)
            } else {
                let mut m = 0;
                for col in columns {
                    m = m.max(opt_card_rows_height(c, t, col));
                }
                m
            }
        }
    }
}

unsafe fn adv_content_height(c: &Canvas, t: &Theme, sections: &[AdvSectionView]) -> i32 {
    let px = |v: i32| t.px(v);
    let mut h = 0;
    for s in sections {
        h += section_header_height(c, t) + section_body_height(c, t, s) + px(10);
    }
    h + px(10) + footer_height(c, t)
}

unsafe fn draw_section_head(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    s: &AdvSectionView,
) -> i32 {
    let px = |v: i32| t.px(v);
    let hh = section_header_height(c, t);
    let lh = c.measure("汉", t.font_caption, W_STRONG).cy;
    let tag_lh = c.measure("汉", px(11), W_MEDIUM).cy;
    let count_lh = c.measure("汉", px(12), W_BODY).cy;
    let content_h = lh.max(px(17)).max(tag_lh).max(count_lh);
    let head_x = x + px(2);
    let bar_w = px(3);
    let bar_h = px(11);
    // 预览：左侧竖条使用 accent-line（较浅），不是实心 accent。
    c.round_rect(
        &rc(head_x, y + (content_h - bar_h) / 2, bar_w, bar_h),
        t.accent_line,
        t.accent_line,
        px(2),
    );
    let mut tx = head_x + bar_w + px(7);
    let title_w = c.measure(s.title, t.font_caption, W_STRONG).cx;
    c.text_ellipsis(
        &rc(tx, y + (content_h - lh) / 2, title_w.max(1), lh),
        s.title,
        t.ink2,
        t.font_caption,
        W_STRONG,
        false,
    );
    tx += title_w + px(7);
    let tag_tone = if s.tag_core {
        Tone::Accent
    } else {
        Tone::Neutral
    };
    let (_, tag_h) = draw_small_tag(c, t, tx, y + (content_h - px(17).max(tag_lh)) / 2, s.tag, tag_tone);
    let count = format!("{} 项", s.count);
    let cw = c.measure(&count, px(12), W_BODY).cx;
    c.text_ellipsis(
        &rc(
            x + w - px(2) - cw,
            y + (content_h - count_lh) / 2,
            cw.max(1),
            count_lh,
        ),
        &count,
        t.ink3,
        px(12),
        W_BODY,
        false,
    );
    let _ = tag_h;
    hh
}

unsafe fn draw_section_body(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    s: &AdvSectionView,
) -> i32 {
    let px = |v: i32| t.px(v);
    match &s.body {
        AdvBodyView::Stage(r) => draw_stage_list(c, t, x, y, w, r),
        AdvBodyView::Opts { columns } => {
            if columns.len() <= 1 {
                let rows = columns.first().map(|v| v.as_slice()).unwrap_or(&[]);
                let h = opt_card_rows_height(c, t, rows);
                draw_opt_card(c, t, x, y, w, h, rows);
                h
            } else {
                let gap = px(8);
                let col_w = (w - gap) / columns.len() as i32;
                let mut max_h = 0;
                for col in columns {
                    max_h = max_h.max(opt_card_rows_height(c, t, col));
                }
                for (i, col) in columns.iter().enumerate() {
                    let cx = x + i as i32 * (col_w + gap);
                    let cw = if i + 1 == columns.len() {
                        x + w - cx
                    } else {
                        col_w
                    };
                    draw_opt_card(c, t, cx, y, cw, max_h, col);
                }
                max_h
            }
        }
    }
}

unsafe fn draw_adv_footer(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    p: &PeProgView,
) -> i32 {
    let px = |v: i32| t.px(v);
    let fh = footer_height(c, t);
    let font = px(12);
    c.round_rect(&rc(x, y, w, fh), t.bg, t.line, px(7));
    let lh = c.measure("汉", font, W_BODY).cy;
    let ty = y + (fh - lh) / 2;
    let prefix = "结果已写入部署日志与目标盘 ";
    let path = "Palingenesis\\advanced-report.txt";
    let right = adv_footer_summary(&p.adv_items);
    let rw = c.measure(&right, font, W_STRONG).cx;
    let right_x = x + w - px(11) - rw;
    let lx = x + px(11);
    let left_w = (right_x - px(12) - lx).max(1);
    let pw = c.measure(prefix, font, W_BODY).cx;
    let path_w = c.measure(path, font, W_STRONG).cx;
    if pw + path_w <= left_w {
        c.text_ellipsis(
            &rc(lx, ty, pw.max(1), lh),
            prefix,
            t.ink3,
            font,
            W_BODY,
            false,
        );
        c.text_ellipsis(
            &rc(lx + pw, ty, path_w.max(1), lh),
            path,
            t.ink2,
            font,
            W_STRONG,
            false,
        );
    } else {
        let combined = format!("{prefix}{path}");
        c.text_ellipsis(
            &rc(lx, ty, left_w, lh),
            &combined,
            t.ink3,
            font,
            W_BODY,
            false,
        );
    }
    let fail = adv_counts(&p.adv_items).fail > 0;
    c.text_ellipsis(
        &rc(right_x, ty, rw.max(1), lh),
        &right,
        if fail { t.danger } else { t.ok },
        font,
        W_STRONG,
        false,
    );
    fh
}

/// 面板头部高度（收起时面板总高 = 头部高度）。
pub(crate) unsafe fn adv_head_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    let chip_h = px(19).max(c.measure("汉", px(11), W_STRONG).cy);
    (chip_h + px(16)).max(px(38))
}

unsafe fn draw_adv_header(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    panel: &RECT,
    head_h: i32,
    p: &PeProgView,
    open: bool,
) {
    let px = |v: i32| t.px(v);
    let mid_y = panel.top + head_h / 2;
    let chip_font = px(11);
    let chip_h = px(19).max(c.measure("汉", chip_font, W_STRONG).cy);
    let left_x0 = panel.left + px(12);
    let right_edge = panel.right - px(12);

    // 右侧：分组提示 + 展开/收起明细
    let toggle_label = if open { "收起明细" } else { "展开明细" };
    let toggle_font = px(12);
    let tw = c.measure(toggle_label, toggle_font, W_STRONG).cx;
    let chev_w = px(8);
    let chev_gap = px(4);
    let toggle_w = tw + chev_gap + chev_w;
    let toggle_x = right_edge - toggle_w;
    let hint = "按 PE 内 / 进入系统后分组";
    let hint_font = px(12);
    let hw = c.measure(hint, hint_font, W_BODY).cx;
    let hint_x = toggle_x - px(10) - hw;
    let show_hint = hint_x - px(10) > left_x0 + px(120);
    let left_limit = if show_hint {
        hint_x - px(10)
    } else {
        toggle_x - px(12)
    };
    let toggle_lh = c.measure("汉", toggle_font, W_STRONG).cy;
    c.text_ellipsis(
        &rc(toggle_x, mid_y - toggle_lh / 2, tw.max(1), toggle_lh),
        toggle_label,
        t.accent,
        toggle_font,
        W_STRONG,
        false,
    );
    let chev_cx = toggle_x + tw + chev_gap + chev_w / 2;
    let ch = px(4);
    let pts = if open {
        vec![
            (chev_cx - chev_w / 2, mid_y + ch / 2),
            (chev_cx, mid_y - ch / 2),
            (chev_cx + chev_w / 2, mid_y + ch / 2),
        ]
    } else {
        vec![
            (chev_cx - chev_w / 2, mid_y - ch / 2),
            (chev_cx, mid_y + ch / 2),
            (chev_cx + chev_w / 2, mid_y - ch / 2),
        ]
    };
    c.polyline(&pts, t.accent, px(1).max(1));
    if show_hint {
        let hint_lh = c.measure("汉", hint_font, W_BODY).cy;
        c.text_ellipsis(
            &rc(hint_x, mid_y - hint_lh / 2, hw.max(1), hint_lh),
            hint,
            t.ink3,
            hint_font,
            W_BODY,
            false,
        );
    }

    // 左侧：标题 + 徽章 + 计数 chips
    let title = "高级选项进度";
    let title_lh = c.measure("汉", t.font_caption, W_STRONG).cy;
    let title_w = c.measure(title, t.font_caption, W_STRONG).cx;
    c.text_ellipsis(
        &rc(left_x0, mid_y - title_lh / 2, title_w.max(1), title_lh),
        title,
        t.ink,
        t.font_caption,
        W_STRONG,
        false,
    );
    let mut x = left_x0 + title_w + px(7);
    let counts = adv_counts(&p.adv_items);
    let badge = format!("已勾选 {} 项", counts.total);
    let badge_w = c.measure(&badge, chip_font, W_STRONG).cx + px(16);
    if x + badge_w <= left_limit {
        let (fg, bg, border) = tone_colors(t, Tone::Accent);
        draw_pill(
            c,
            t,
            x,
            mid_y - chip_h / 2,
            &badge,
            fg,
            bg,
            border,
            chip_font,
            W_STRONG,
            px(8),
            chip_h,
        );
        x += badge_w + px(4);
    }
    let mut chips: Vec<(String, Tone)> = Vec::new();
    if counts.done > 0 {
        chips.push((format!("完成 {}", counts.done), Tone::Ok));
    }
    if counts.fail > 0 {
        chips.push((format!("失败 {}", counts.fail), Tone::Danger));
    }
    if counts.skip > 0 {
        chips.push((format!("跳过 {}", counts.skip), Tone::Muted));
    }
    if counts.wait > 0 {
        chips.push((format!("进入系统后 {}", counts.wait), Tone::Accent));
    }
    if counts.pending > 0 {
        chips.push((format!("待确认 {}", counts.pending), Tone::Neutral));
    }
    for (label, tone) in chips {
        let w = c.measure(&label, chip_font, W_STRONG).cx + px(16);
        if x + w > left_limit {
            break;
        }
        let (fg, bg, border) = tone_colors(t, tone);
        draw_pill(
            c,
            t,
            x,
            mid_y - chip_h / 2,
            &label,
            fg,
            bg,
            border,
            chip_font,
            W_STRONG,
            px(8),
            chip_h,
        );
        x += w + px(4);
    }

    app.push(
        ElemKind::Act(Action::PeAdvToggle),
        rc(panel.left, panel.top, panel.right - panel.left, head_h),
        true,
        true,
    );
}

unsafe fn draw_adv_panel(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    panel: &RECT,
    p: &PeProgView,
    open: bool,
) {
    let px = |v: i32| t.px(v);
    let head_h = adv_head_height(c, t);
    let radius = t.radius_lg;
    c.round_rect(panel, t.card, t.line, radius);
    if open {
        let hdr = rc(panel.left, panel.top, panel.right - panel.left, head_h);
        let hdr_bg = if t.is_dark {
            t.surface
        } else {
            rgb(0xF7, 0xF9, 0xFB)
        };
        c.round_rect(&hdr, hdr_bg, hdr_bg, radius);
        c.fill(
            &rc(
                hdr.left + 1,
                hdr.top + radius,
                (hdr.right - hdr.left - 2).max(0),
                (head_h - radius).max(0),
            ),
            hdr_bg,
        );
    }
    draw_adv_header(app, c, t, panel, head_h, p, open);

    if open {
        let divider_y = panel.top + head_h;
        c.line(panel.left + 1, divider_y, panel.right - 1, divider_y, t.line, 1);
        let body_top = divider_y + 1;
        let body_h = (panel.bottom - body_top).max(0);
        let sections = build_adv_sections(p);
        let content_h = adv_content_height(c, t, &sections);
        let pad_top = px(11);
        let pad_bottom = px(11);
        let sb_lane = px(10);
        let view_x = panel.left + px(13);
        let view_y = body_top + pad_top;
        let view_w = (panel.right - panel.left - px(13) - px(7) - sb_lane).max(1);
        let view_h = (body_h - pad_top - pad_bottom).max(1);
        let max = (content_h - view_h).max(0);
        let scroll = app.log_view.scroll.clamp(0, max);
        app.log_view.rect = rc(view_x, view_y, view_w, view_h);
        app.log_view.scroll = scroll;
        app.log_view.max = max;
        app.log_view.active = max > 0;

        let clip = c.clip(&rc(view_x, view_y, view_w, view_h));
        let mut y = view_y - scroll;
        for s in &sections {
            y += draw_section_head(c, t, view_x, y, view_w, s);
            y += draw_section_body(c, t, view_x, y, view_w, s);
            y += px(10);
        }
        y += px(10);
        draw_adv_footer(c, t, view_x, y, view_w, p);
        c.restore_clip(clip);

        if max > 0 {
            let sbw = px(4);
            let thumb_h = (view_h * view_h / (view_h + max).max(1))
                .max(px(24))
                .min(view_h);
            let thumb_y = view_y + (view_h - thumb_h) * scroll / max;
            let sbx = panel.right - px(7) - sbw;
            c.round_rect(&rc(sbx, view_y, sbw, view_h), t.line, t.line, sbw / 2);
            c.round_rect(&rc(sbx, thumb_y, sbw, thumb_h), t.sbar, t.sbar, sbw / 2);
            let (ox, oy) = (app.origin_x, app.origin_y);
            app.sbar_log = Some(SbarGeom {
                track: rc(sbx + ox, view_y + oy, sbw, view_h),
                thumb: rc(sbx + ox, thumb_y + oy, sbw, thumb_h),
                max,
            });
        } else {
            app.sbar_log = None;
        }
    } else {
        // 收起后不保留滚动激活/滑块，避免隐藏区域继续拦截滚轮。
        app.log_view.active = false;
        app.sbar_log = None;
    }
    c.round_stroke(panel, t.line, radius, 1);
}

// ============ 部署日志盒 ============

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

/// 预览 `.log-box`：padding 8×10、radius 6、11px ink3 等宽行高 ≈18px、右侧 4px 滚动条。
unsafe fn draw_pe_log_box(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    lbox: RECT,
    lines: &[String],
) {
    let px = |v: i32| t.px(v);
    let pad_x = px(10);
    let pad_y = px(8);
    let font = px(11);
    let lh = px(18).max(c.measure("汉", font, W_BODY).cy);
    let view = rc(
        lbox.left + pad_x,
        lbox.top + pad_y,
        (lbox.right - lbox.left - pad_x * 2).max(1),
        (lbox.bottom - lbox.top - pad_y * 2).max(1),
    );
    let view_w = (view.right - view.left).max(1);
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

    let sbw = px(4);
    let lane = if max > 0 { sbw + px(8) } else { 0 };
    let text_w = (view_w - lane).max(1);
    let clip = c.clip(&view);
    if lines.is_empty() {
        c.text(
            view.left,
            view.top,
            "· 等待输出…",
            t.ink3,
            font,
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
                font,
                W_BODY,
                true,
            );
        }
    }
    c.restore_clip(clip);

    if max > 0 {
        let thumb_h = (view_h * view_h / (view_h + max).max(1))
            .max(px(24))
            .min(view_h);
        let thumb_y = view.top + (view_h - thumb_h) * scroll / max;
        let x = view.right - sbw;
        c.round_rect(&rc(x, view.top, sbw, view_h), t.line, t.line, sbw / 2);
        c.round_rect(&rc(x, thumb_y, sbw, thumb_h), t.sbar, t.sbar, sbw / 2);
        let (ox, oy) = (app.origin_x, app.origin_y);
        app.sbar_log = Some(SbarGeom {
            track: rc(x + ox, view.top + oy, sbw, view_h),
            thumb: rc(x + ox, thumb_y + oy, sbw, thumb_h),
            max,
        });
    } else {
        app.sbar_log = None;
    }
}

// ============ 主卡片（S5c / S5b） ============

fn card_surface(t: &Theme, p: &PeProgView) -> (u32, u32) {
    if p.failed() {
        (
            if t.is_dark {
                t.danger_soft
            } else {
                rgb(0xFF, 0xFA, 0xF9)
            },
            t.danger_line,
        )
    } else if p.done {
        (
            if t.is_dark {
                t.ok_soft
            } else {
                rgb(0xF7, 0xFC, 0xF7)
            },
            t.ok_line,
        )
    } else if is_confirm(p) {
        (
            if t.is_dark {
                t.warn_soft
            } else {
                rgb(0xFF, 0xFD, 0xF8)
            },
            t.warn_line,
        )
    } else {
        (t.card, t.line)
    }
}

/// CSS 显式 line-height 对应的行盒高度（如 big-num 1.05 / big-pct 1.6）。
fn text_line_box(size: i32, multiplier: f32) -> i32 {
    (size as f32 * multiplier).ceil() as i32
}

/// CSS `line-height: normal` 的近似行盒高度：字体 ascent + descent。
fn normal_line_box(c: &Canvas, size: i32, weight: i32) -> i32 {
    let (asc, desc) = c.ink_metrics(size, weight);
    (asc + desc).ceil() as i32
}

/// 在指定 CSS 行盒内计算基线（半行距 + ascent，和浏览器 inline 排版一致）。
fn baseline_in_line_box(c: &Canvas, top: i32, box_h: i32, size: i32, weight: i32) -> i32 {
    let (asc, desc) = c.ink_metrics(size, weight);
    top + ((box_h as f32 - (asc + desc)) * 0.5 + asc).round() as i32
}

/// 基线定位 + 可选字距的文字绘制（s 为空时返回 0）。
unsafe fn draw_text_spaced_baseline(
    c: &Canvas,
    x: i32,
    baseline: i32,
    s: &str,
    color: u32,
    size: i32,
    weight: i32,
    spacing: i32,
) -> i32 {
    if spacing <= 0 {
        c.text_baseline(x, baseline, s, color, size, weight, false);
        return c.measure(s, size, weight).cx;
    }
    let mut cx = x;
    for ch in s.chars() {
        let mut buf = [0u8; 4];
        let g = ch.encode_utf8(&mut buf);
        c.text_baseline(cx, baseline, g, color, size, weight, false);
        cx += c.measure(g, size, weight).cx + spacing;
    }
    (cx - x - spacing).max(0)
}

unsafe fn draw_task_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    p: &PeProgView,
    logs: &[String],
    open_log: bool,
    open_adv: bool,
    adv_available: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let failed = p.failed();
    let done = p.done;
    let confirm = is_confirm(p);
    let pad_x = px(22);
    let pad_top = px(16);
    let pad_bot = px(14);
    let cur = if done { 4 } else { p.phase.min(4) as usize };
    let label = if failed {
        if cur == 2 {
            "高级选项".to_string()
        } else {
            STAGE_NAMES[cur].to_string()
        }
    } else if done {
        "部署完成".to_string()
    } else if confirm {
        "高级选项待确认".to_string()
    } else if cur == 2 {
        match p.adv_state {
            AdvFlowState::NoOptions | AdvFlowState::Cancelled => "高级选项进度".into(),
            _ => "高级选项".into(),
        }
    } else {
        STAGE_NAMES[cur].to_string()
    };
    let label_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else if confirm {
        t.warn
    } else {
        t.accent
    };
    // phase-label 行高用字体本身行盒（CSS line-height: normal），
    // 避免沿用全局 1.55 行高把大数字整体往下推。
    let label_lh = normal_line_box(c, t.font_caption, W_STRONG);

    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    let (big_size, big_color, big_spacing) = if failed {
        (px(34), t.danger, px(1))
    } else if confirm {
        (px(32), t.warn, px(1))
    } else {
        (px(40), t.ink, 0)
    };
    // 预览 .big-num { font-size:40px; line-height:1.05 }：行盒约 42px，不是全局 1.55 行高。
    let big_lh = text_line_box(big_size, 1.05);
    let meta_font = px(14);
    let meta_lh = normal_line_box(c, meta_font, W_BODY);
    let msg_font = t.font_mini;
    let msg_lh = c.measure("汉", msg_font, W_BODY).cy;
    let msg_h = msg_lh.max(px(20));
    let bar_h = px(6);
    let head_h = adv_head_height(c, t);
    let adv_gap = px(10);
    let base_h = pad_top
        + label_lh
        + px(2)
        + big_lh
        + px(2)
        + meta_lh
        + px(9)
        + bar_h
        + px(8)
        + msg_h
        + pad_bot;
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let min_card_h = if adv_available {
        base_h + adv_gap + head_h
    } else {
        base_h
    };
    let card_h = if open_log || adv_available {
        (bottom - y).max(min_card_h + px(80))
    } else {
        base_h
    };
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    let (fill, border) = card_surface(t, p);
    c.round_rect(&card, fill, border, px(8));
    let mut cy = y + pad_top;

    // phase-label（13/600；confirm warn / fail danger / done ok / running accent）
    c.text_baseline(
        pad_x,
        baseline_in_line_box(c, cy, label_lh, t.font_caption, W_STRONG),
        &label,
        label_color,
        t.font_caption,
        W_STRONG,
        false,
    );
    cy += label_lh + px(2);

    // 大数字 + 18px %（底部对齐，间距 10px；confirm 32px warn + 1px 字距）
    // 大数字与 % 都按 CSS 行盒（1.05 / 1.6）定位基线，紧贴标题。
    let big_baseline = baseline_in_line_box(c, cy, big_lh, big_size, W_STRONG);
    let pw = draw_text_spaced_baseline(
        c,
        pad_x,
        big_baseline,
        &big,
        big_color,
        big_size,
        W_STRONG,
        big_spacing,
    );
    if !failed {
        let pct_size = px(18);
        let pct_lh = text_line_box(pct_size, 1.6);
        let pct_top = cy + big_lh - pct_lh;
        let pct_baseline = baseline_in_line_box(c, pct_top, pct_lh, pct_size, W_STRONG);
        c.text_baseline(
            pad_x + pw + px(10),
            pct_baseline,
            "%",
            t.ink3,
            pct_size,
            W_STRONG,
            false,
        );
    }
    cy += big_lh + px(2);

    // meta 行
    let meta = meta_line(p);
    let meta_baseline = baseline_in_line_box(c, cy, meta_lh, meta_font, W_BODY);
    c.text_baseline_ellipsis(
        &rc(pad_x, cy, w - pad_x * 2, meta_lh),
        meta_baseline,
        &meta,
        t.ink2,
        meta_font,
        W_BODY,
        false,
    );
    cy += meta_lh + px(9);

    // 进度条（margin-top 9 / height 6 / track t.line）
    let bar = rc(pad_x, cy, w - pad_x * 2, bar_h);
    let pct_val = if done { 100.0 } else { p.pct.max(0.0) };
    let bar_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else if confirm {
        t.warn
    } else {
        t.accent
    };
    widgets::progress(c, t, &bar, pct_val, bar_color);
    cy += bar_h + px(8);

    // msg-row：左侧 12px ink3/400，右侧「展开日志 ∨ / 收起日志 ∧」
    let msg_y = cy;
    let log_label = if open_log { "收起日志" } else { "展开日志" };
    let tog_font = px(12);
    let toggle_w = c.measure(log_label, tog_font, W_MEDIUM).cx;
    let chev_w = px(8);
    let chev_gap = px(4);
    let toggle_total = toggle_w + chev_gap + chev_w;
    let toggle_x = w - pad_x - toggle_total;
    let msg_text = task_msg(p);
    let msg_w = (toggle_x - px(12) - pad_x).max(1);
    if !msg_text.is_empty() {
        c.text_ellipsis(
            &rc(pad_x, msg_y + (msg_h - msg_lh) / 2, msg_w, msg_lh),
            &msg_text,
            t.ink3,
            msg_font,
            W_BODY,
            false,
        );
    }
    let tog_y = msg_y + (msg_h - msg_lh) / 2;
    c.text_ellipsis(
        &rc(toggle_x, tog_y, toggle_w.max(1), msg_lh),
        log_label,
        t.accent,
        tog_font,
        W_MEDIUM,
        false,
    );
    let chev_cx = toggle_x + toggle_w + chev_gap + chev_w / 2;
    let chev_cy = msg_y + msg_h / 2;
    let chev_h = px(4);
    let pts = if open_log {
        vec![
            (chev_cx - chev_w / 2, chev_cy + chev_h / 2),
            (chev_cx, chev_cy - chev_h / 2),
            (chev_cx + chev_w / 2, chev_cy + chev_h / 2),
        ]
    } else {
        vec![
            (chev_cx - chev_w / 2, chev_cy - chev_h / 2),
            (chev_cx, chev_cy + chev_h / 2),
            (chev_cx + chev_w / 2, chev_cy - chev_h / 2),
        ]
    };
    c.polyline(&pts, t.accent, px(1).max(1));
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(
            toggle_x - px(4),
            msg_y + (msg_h - (msg_lh + px(8))) / 2,
            toggle_total + px(8),
            msg_lh + px(8),
        ),
        true,
        true,
    );
    cy += msg_h;

    if open_log {
        let log_top = cy + px(8);
        let box_h = (y + card_h - pad_bot - log_top).max(px(88));
        let lbox = rc(pad_x, log_top, w - pad_x * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, px(6));
        draw_pe_log_box(app, c, t, lbox, logs);
    } else if adv_available {
        let panel_top = cy + adv_gap;
        let panel_w = w - pad_x * 2;
        let panel = if open_adv {
            let h = (y + card_h - pad_bot - panel_top).max(head_h);
            rc(pad_x, panel_top, panel_w, h)
        } else {
            rc(pad_x, panel_top, panel_w, head_h)
        };
        draw_adv_panel(app, c, t, &panel, p, open_adv);
    } else {
        app.log_view.active = false;
        app.sbar_log = None;
    }

    y + card_h + t.sp3
}

unsafe fn draw_fresh_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    p: &PeProgView,
    logs: &[String],
    open_log: bool,
    open_adv: bool,
    adv_available: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let failed = p.failed();
    let done = p.done;
    let confirm = is_confirm(p);
    // S5b 独立布局：padding 13px 20px 14px，无 phase-label 顶行、无 meta 行。
    let pad_x = px(20);
    let pad_top = px(13);
    let pad_bot = px(14);
    // 标题行盒与 CSS 一致（normal），wp-head 高度取标题/徽标（18px）较大者。
    let title_lh = normal_line_box(c, t.font_caption, W_STRONG);
    let badge_font = px(11);
    let badge_lh = c.measure("汉", badge_font, W_STRONG).cy;
    let badge_h = px(18).max(badge_lh);
    let head_h = title_lh.max(badge_h);
    let big_size = if failed { px(31) } else { px(38) };
    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    // 预览 .wp-direct-card .big-num { font-size:38px; line-height:1.05 }。
    let big_lh = text_line_box(big_size, 1.05);
    let msg_font = t.font_mini;
    let msg_lh = c.measure("汉", msg_font, W_BODY).cy;
    let msg_h = msg_lh.max(px(19));
    let bar_h = px(6);
    let adv_head_h = adv_head_height(c, t);
    let adv_gap = px(9);
    let base_h = pad_top
        + head_h
        + px(3)
        + big_lh
        + px(6)
        + msg_h
        + px(8)
        + bar_h
        + pad_bot;
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let min_card_h = if adv_available {
        base_h + adv_gap + adv_head_h
    } else {
        base_h
    };
    let card_h = if open_log || adv_available {
        (bottom - y).max(min_card_h + px(80))
    } else {
        base_h
    };
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    let (fill, border) = card_surface(t, p);
    c.round_rect(&card, fill, border, px(8));
    let mut cy = y + pad_top;
    let mid = cy + head_h / 2;

    // wp-head：左侧标题 + badge，右侧「展开日志 / 收起日志」（无 chevron）
    let (title, badge, badge_tone) = fresh_head(p);
    let title_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else if confirm {
        t.warn
    } else {
        t.accent
    };
    let title_top = mid - title_lh / 2;
    c.text_baseline(
        pad_x,
        baseline_in_line_box(c, title_top, title_lh, t.font_caption, W_STRONG),
        title,
        title_color,
        t.font_caption,
        W_STRONG,
        false,
    );
    let title_w = c.measure(title, t.font_caption, W_STRONG).cx;
    let (bfg, bbg, bborder) = tone_colors(t, badge_tone);
    let bm = c.measure(badge, badge_font, W_STRONG);
    let bw = bm.cx + px(18);
    let bx = pad_x + title_w + px(8);
    let by0 = mid - badge_h / 2;
    c.round_rect(&rc(bx, by0, bw, badge_h), bbg, bborder, badge_h / 2);
    c.text_ellipsis(
        &rc(bx + px(9), by0 + (badge_h - bm.cy) / 2, bm.cx.max(1), bm.cy),
        badge,
        bfg,
        badge_font,
        W_STRONG,
        false,
    );
    let log_label = if open_log { "收起日志" } else { "展开日志" };
    let link_font = px(12);
    let link_w = c.measure(log_label, link_font, W_STRONG).cx;
    let link_lh = normal_line_box(c, link_font, W_STRONG);
    let link_x = w - pad_x - link_w;
    let link_top = mid - link_lh / 2;
    c.text_baseline_ellipsis(
        &rc(link_x, link_top, link_w.max(1), link_lh),
        baseline_in_line_box(c, link_top, link_lh, link_font, W_STRONG),
        log_label,
        t.accent,
        link_font,
        W_STRONG,
        false,
    );
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(link_x - px(4), cy, link_w + px(8), head_h),
        true,
        true,
    );
    cy += head_h + px(3);

    // big-row（38 / fail 31；% 18 ink3 底部对齐；间距 10px；按 CSS 1.05/1.6 行盒紧贴标题）
    let big_color = if failed { t.danger } else { t.ink };
    c.text_baseline(
        pad_x,
        baseline_in_line_box(c, cy, big_lh, big_size, W_STRONG),
        &big,
        big_color,
        big_size,
        W_STRONG,
        false,
    );
    if !failed {
        let big_w = c.measure(&big, big_size, W_STRONG).cx;
        let pct_size = px(18);
        let pct_lh = text_line_box(pct_size, 1.6);
        let pct_top = cy + big_lh - pct_lh;
        c.text_baseline(
            pad_x + big_w + px(10),
            baseline_in_line_box(c, pct_top, pct_lh, pct_size, W_STRONG),
            "%",
            t.ink3,
            pct_size,
            W_STRONG,
            false,
        );
    }
    cy += big_lh + px(6);

    // msg 行（margin-top 6，左右无日志开关）
    let msg_text = fresh_msg(p);
    c.text_ellipsis(
        &rc(pad_x, cy + (msg_h - msg_lh) / 2, w - pad_x * 2, msg_lh),
        &msg_text,
        t.ink3,
        msg_font,
        W_BODY,
        false,
    );
    cy += msg_h + px(8);

    // progress-track（margin-top 8）
    let bar = rc(pad_x, cy, w - pad_x * 2, bar_h);
    let pct_val = if done { 100.0 } else { p.pct.max(0.0) };
    let bar_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else if confirm {
        t.warn
    } else {
        t.accent
    };
    widgets::progress(c, t, &bar, pct_val, bar_color);
    cy += bar_h;

    if open_log {
        let log_top = cy + px(8);
        let box_h = (y + card_h - pad_bot - log_top).max(px(88));
        let lbox = rc(pad_x, log_top, w - pad_x * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, px(6));
        draw_pe_log_box(app, c, t, lbox, logs);
    } else if adv_available {
        let panel_top = cy + adv_gap;
        let panel_w = w - pad_x * 2;
        let panel = if open_adv {
            let h = (y + card_h - pad_bot - panel_top).max(adv_head_h);
            rc(pad_x, panel_top, panel_w, h)
        } else {
            rc(pad_x, panel_top, panel_w, adv_head_h)
        };
        draw_adv_panel(app, c, t, &panel, p, open_adv);
    } else {
        app.log_view.active = false;
        app.sbar_log = None;
    }

    y + card_h + t.sp3
}

/// S5c / S5b 共用的 PE 部署主体：环境横幅 + 五张进度卡 + 大卡片（进度/高级选项/日志）。
pub(crate) unsafe fn deploy_body(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    mut y: i32,
    fresh: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let p = app.pe_prog_view().unwrap_or_default();
    let failed = p.failed();
    let cells = stage_cells(&p);

    // 顶部状态环境横幅（running/confirm 琥珀、done 绿、fail 红）
    let (kind, banner_text) = deploy_banner(&p, fresh);
    let r = rc(0, y, w, 0);
    let bh = status_banner(c, t, &r, &banner_text, kind);
    y += bh + px(10);

    // 五张进度卡
    y = draw_stage_cards(c, t, w, y, &cells) + px(10);

    // 主卡片
    let open_log = app.pe_log_open;
    let adv_available =
        !p.adv_items.is_empty() && !(failed && (p.phase < 2 || p.phase >= 3));
    let open_adv = app.pe_adv_open && adv_available && !open_log;
    let logs: std::rc::Rc<Vec<String>> = if open_log {
        if fresh {
            std::rc::Rc::new(app.pe_prog_log_lines())
        } else {
            app.pe_resume_logs()
        }
    } else {
        std::rc::Rc::new(Vec::new())
    };
    if fresh {
        draw_fresh_card(app, c, t, w, y, &p, logs.as_slice(), open_log, open_adv, adv_available)
    } else {
        draw_task_card(app, c, t, w, y, &p, logs.as_slice(), open_log, open_adv, adv_available)
    }
}

/// 第 2 步后 60 秒「高级选项最后确认」弹窗（470px 卡片，kicker + 摘要框 + 两个按钮）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdvConfirmSummary {
    pub total: usize,
    pub pe_pending: usize,
    pub skipped: usize,
    pub post_wait: usize,
    pub irreversible: usize,
}

pub(crate) fn adv_confirm_summary(items: &[AdvItem]) -> AdvConfirmSummary {
    AdvConfirmSummary {
        total: items.len(),
        pe_pending: items
            .iter()
            .filter(|i| i.is_pe_item() && i.status == AdvStatus::Pending)
            .count(),
        skipped: items.iter().filter(|i| i.is_skipped()).count(),
        post_wait: items
            .iter()
            .filter(|i| i.phase == AdvPhase::Postboot && i.status == AdvStatus::Waiting)
            .count(),
        irreversible: items.iter().filter(|i| i.irreversible).count(),
    }
}

/// 供测试/兼容：确认弹窗摘要计数（total, pe_pending, skipped, post_wait）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn adv_confirm_counts(items: &[AdvItem]) -> (usize, usize, usize, usize) {
    let s = adv_confirm_summary(items);
    (s.total, s.pe_pending, s.skipped, s.post_wait)
}

#[derive(Clone)]
struct SummaryPlace {
    x: i32,
    row: i32,
    w: i32,
    h: i32,
    label: String,
    is_text: bool,
    tone: Tone,
    warn: bool,
    pad: i32,
    font: i32,
}

pub(crate) unsafe fn adv_confirm_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    let Some((secs, items)) = app.adv_confirm_prompt() else {
        return;
    };
    let px = |v: i32| t.px(v);
    c.fill_alpha(area, 0x0B0D12, 54);
    let card_w = px(470);
    let pad = px(22);
    let inner_w = (card_w - pad * 2).max(1);
    let kicker_font = px(12);
    let kicker_h = c.measure("汉", kicker_font, W_STRONG).cy + px(4);
    let cd_font = px(12);
    let cd_lh = c.measure("汉", cd_font, W_BODY).cy;
    let kicker_row_h = kicker_h.max(cd_lh);
    let title_size = px(18);
    let lh_t = c.measure("汉", title_size, 700).cy;
    let title = "即将执行高级选项";
    let body = "映像已应用，高级选项尚未开始，尚未重建引导。倒计时结束前可取消高级选项；到期将按当前勾选执行，随后继续第 4 步重建引导；取消则只跳过第 3 步，仍会重建引导，完成后进入重启倒计时。";
    let body_font = px(14);
    let lh_b = px(23).max(c.measure("汉", body_font, W_BODY).cy);
    let lines = widgets::wrap_lines(c, body, body_font, W_BODY, inner_w);

    let s = adv_confirm_summary(&items);
    let summary_label = format!("已勾选 {} 项", s.total);
    let main_font = px(13);
    let chip_font = px(11);
    let chip_h = px(19);
    let warn_h = px(18);
    let gap = px(6);
    let row_h = px(20);

    // 第一行：已勾选 N 项 + chips（按宽度自动换行）。
    let mut places: Vec<SummaryPlace> = Vec::new();
    let main_w = c.measure(&summary_label, main_font, W_STRONG).cx;
    places.push(SummaryPlace {
        x: 0,
        row: 0,
        w: main_w.min(inner_w),
        h: row_h,
        label: summary_label.clone(),
        is_text: true,
        tone: Tone::Neutral,
        warn: false,
        pad: 0,
        font: main_font,
    });
    let mut cursor_x = main_w + gap;
    let mut row = 0i32;
    let mut raw_chips: Vec<(String, Tone, bool)> = vec![
        (format!("PE 内待确认 {}", s.pe_pending), Tone::Neutral, false),
        (format!("跳过 {}", s.skipped), Tone::Neutral, false),
        (format!("进入系统后 {}", s.post_wait), Tone::Accent, false),
    ];
    if s.irreversible > 0 {
        raw_chips.push((
            format!("含 {} 项不可恢复", s.irreversible),
            Tone::Danger,
            true,
        ));
    }
    for (label, tone, warn) in raw_chips {
        let pad_x = if warn { px(5) } else { px(8) };
        let cw = c.measure(&label, chip_font, W_STRONG).cx + pad_x * 2;
        if cursor_x > 0 && cursor_x + cw > inner_w {
            row += 1;
            cursor_x = 0;
        }
        let ch = if warn { warn_h } else { chip_h };
        places.push(SummaryPlace {
            x: cursor_x,
            row,
            w: cw.min(inner_w),
            h: ch,
            label,
            is_text: false,
            tone,
            warn,
            pad: pad_x,
            font: chip_font,
        });
        cursor_x += cw + gap;
    }
    let main_h = (row + 1) * row_h;

    let sub = "G9 清空其他硬盘改为进入新系统后执行（不可恢复）；F2/F3 与自动登录清理也在进入系统后执行。";
    let sub_font = px(12);
    let lh_s = px(18).max(c.measure("汉", sub_font, W_BODY).cy);
    let sub_inner_w = (inner_w - px(24)).max(1);
    let sub_lines = widgets::wrap_lines(c, sub, sub_font, W_BODY, sub_inner_w);
    let summary_h = px(10) * 2 + main_h + px(5) + sub_lines.len() as i32 * lh_s;

    let btn_h = t.btn_h;
    let card_h = pad * 2
        + kicker_row_h
        + px(8)
        + lh_t
        + px(10)
        + lines.len() as i32 * lh_b
        + px(12)
        + summary_h
        + px(16)
        + btn_h;
    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);
    c.round_stroke(&card, t.line, px(10), 1);

    let mut ty = card.top + pad;
    // kicker 行：左 pill「最后确认」+ 右「自动执行倒计时 N 秒」
    let kick_m = c.measure("最后确认", kicker_font, W_STRONG);
    let kw = kick_m.cx + px(16);
    let (kfg, kbg, kborder) = tone_colors(t, Tone::Accent);
    c.round_rect(&rc(card.left + pad, ty, kw, kicker_h), kbg, kborder, kicker_h / 2);
    c.text_ellipsis(
        &rc(
            card.left + pad + px(8),
            ty + (kicker_h - kick_m.cy) / 2,
            kick_m.cx.max(1),
            kick_m.cy,
        ),
        "最后确认",
        kfg,
        kicker_font,
        W_STRONG,
        false,
    );
    let cd = format!("自动执行倒计时 {secs} 秒");
    let cd_w = c.measure(&cd, cd_font, W_BODY).cx;
    c.text_ellipsis(
        &rc(
            card.right - pad - cd_w,
            ty + (kicker_row_h - cd_lh) / 2,
            cd_w.max(1),
            cd_lh,
        ),
        &cd,
        t.ink3,
        cd_font,
        W_BODY,
        false,
    );
    ty += kicker_row_h + px(8);

    c.text(card.left + pad, ty, title, t.ink, title_size, 700);
    ty += lh_t + px(10);
    for line in &lines {
        c.text(card.left + pad, ty, line, t.ink2, body_font, W_BODY);
        ty += lh_b;
    }
    ty += px(12);

    // 摘要框（bg + line + radius 8 + padding 10 12）
    let sx = card.left + pad;
    let sy = ty;
    c.round_rect(&rc(sx, sy, inner_w, summary_h), t.bg, t.line, px(8));
    let ix = sx + px(12);
    let iy = sy + px(10);
    for p in &places {
        let py = iy + p.row * row_h;
        if p.is_text {
            let m = c.measure(&p.label, p.font, W_STRONG);
            c.text_ellipsis(
                &rc(ix + p.x, py + (row_h - m.cy) / 2, p.w.max(1), m.cy),
                &p.label,
                t.ink,
                p.font,
                W_STRONG,
                false,
            );
        } else {
            let (fg, bg, border) = tone_colors(t, p.tone);
            let cy0 = py + (row_h - p.h) / 2;
            let radius = if p.warn { px(4) } else { p.h / 2 };
            c.round_rect(&rc(ix + p.x, cy0, p.w, p.h), bg, border, radius);
            let m = c.measure(&p.label, p.font, W_STRONG);
            c.text_ellipsis(
                &rc(
                    ix + p.x + p.pad,
                    cy0 + (p.h - m.cy) / 2,
                    (p.w - p.pad * 2).max(1),
                    m.cy,
                ),
                &p.label,
                fg,
                p.font,
                W_STRONG,
                false,
            );
        }
    }
    let sub_y = iy + main_h + px(5);
    for (i, line) in sub_lines.iter().enumerate() {
        c.text(ix, sub_y + i as i32 * lh_s, line, t.ink3, sub_font, W_BODY);
    }

    let gap_x = px(10);
    let bw = (card_w - pad * 2 - gap_x) / 2;
    let by = card.bottom - pad - btn_h;
    let cancel = rc(card.left + pad, by, bw, btn_h);
    let confirm = rc(cancel.right + gap_x, by, bw, btn_h);
    let id = app.elems.len();
    widgets::button(
        c,
        t,
        &cancel,
        "取消高级选项",
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(id),
            pressed: app.pressed == Some(id),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::PeAdvCancel), cancel, true, false);
    let id2 = app.elems.len();
    let label = format!("立即执行（{secs} 秒）");
    widgets::button(
        c,
        t,
        &confirm,
        &label,
        BtnVariant::Primary,
        BtnState {
            hovered: app.hover == Some(id2),
            pressed: app.pressed == Some(id2),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::PeAdvConfirm), confirm, true, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use palingenesis_ui::theme::{DARK, LIGHT};

    fn view(phase: u8, done: bool, err: Option<&str>) -> PeProgView {
        PeProgView {
            phase,
            done,
            err: err.map(str::to_string),
            pct: 42.0,
            ..Default::default()
        }
    }

    fn item(
        id: &str,
        name: &str,
        phase: AdvPhase,
        status: AdvStatus,
        detail: &str,
    ) -> AdvItem {
        AdvItem {
            id: id.into(),
            name: name.into(),
            phase,
            status,
            detail: detail.into(),
            error: None,
            irreversible: false,
        }
    }

    fn full_view() -> PeProgView {
        PeProgView {
            edition_name: "Windows 11 专业版".into(),
            release_label: "23H2".into(),
            target_disk: 0,
            target_vol: "C:".into(),
            ..Default::default()
        }
    }

    #[test]
    fn five_stage_cells_follow_authoritative_states() {
        let mut p = view(0, false, None);
        p.pct = 18.0;
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "active");
        assert_eq!(c[0].right, "18%");
        assert!(c[1..].iter().all(|x| x.state == "waiting"));

        let p = view(1, false, None);
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "done");
        assert_eq!(c[1].state, "active");

        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::Confirm;
        let c = stage_cells(&p);
        assert_eq!(c[1].state, "done");
        assert_eq!(c[2].state, "active");
        assert_eq!(c[2].right, "待确认");

        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::NoOptions;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "skipped");
        assert_eq!(c[2].right, "无需执行");

        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::Cancelled;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "cancelled");
        assert_eq!(c[2].right, "已取消");
        p.phase = 3;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "cancelled");
        assert_eq!(c[3].state, "active");

        let mut p = view(3, true, None);
        p.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
        let c = stage_cells(&p);
        assert!(c[..4].iter().all(|x| x.state == "done"));
        assert_eq!(c[4].state, "active");
        assert!(c[4].right.contains("秒"));
        p.reboot_at = None;
        let c = stage_cells(&p);
        assert_eq!(c[4].state, "cancelled");

        let mut p = view(3, false, Some("bcdboot 失败"));
        p.adv_state = AdvFlowState::Done;
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "done");
        assert_eq!(c[1].state, "done");
        assert_eq!(c[2].state, "done");
        assert_eq!(c[3].state, "failed");
        assert_eq!(c[4].state, "waiting");

        let p = view(0, false, Some("格式化失败"));
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "failed");
        assert!(c[1..].iter().all(|x| x.state == "waiting"));
    }

    #[test]
    fn banner_colors_and_copy_map_by_state() {
        // 颜色严格对应预览 `.env-banner`（默认 warn / ok / danger / info）。
        assert_eq!(
            banner_colors(&LIGHT, BannerKind::Warn),
            (LIGHT.warn, LIGHT.warn_soft, LIGHT.warn_line)
        );
        assert_eq!(
            banner_colors(&LIGHT, BannerKind::Ok),
            (LIGHT.ok, LIGHT.ok_soft, LIGHT.ok_line)
        );
        assert_eq!(
            banner_colors(&LIGHT, BannerKind::Danger),
            (LIGHT.danger, LIGHT.danger_soft, LIGHT.danger_line)
        );
        assert_eq!(
            banner_colors(&DARK, BannerKind::Warn),
            (DARK.warn, DARK.warn_soft, DARK.warn_line)
        );
        // running：琥珀警告 + 文案按 PeTask / PeFresh 区分。
        let mut p = view(0, false, None);
        p.phase = 1;
        let (k, txt) = deploy_banner(&p, false);
        assert_eq!(k, BannerKind::Warn);
        assert_eq!(txt, "正在部署，窗口已锁定：请勿关闭软件、断电或强制关机");
        let (k, txt) = deploy_banner(&p, true);
        assert_eq!(k, BannerKind::Warn);
        assert_eq!(txt, "正在安装系统，窗口已锁定：请勿关闭软件、断电或强制关机");

        // confirm：保持 warn 图标/颜色。
        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::Confirm;
        let (k, txt) = deploy_banner(&p, false);
        assert_eq!(k, BannerKind::Warn);
        assert!(txt.starts_with("等待确认：映像已应用，高级选项尚未开始"));

        // done 且取消自动重启：优先 cancelled 文案。
        let mut p = full_view();
        p.done = true;
        p.phase = 3;
        let (k, txt) = deploy_banner(&p, false);
        assert_eq!(k, BannerKind::Ok);
        assert!(txt.contains("自动重启已取消"));
        p.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));

        // 零勾选。
        let (k, txt) = deploy_banner(&p, false);
        assert_eq!(k, BannerKind::Ok);
        assert!(txt.contains("未选择高级选项（无需执行）"));

        // 全成功。
        p.adv_items = vec![item("unattended", "无人值守", AdvPhase::Pe, AdvStatus::Done, "完成")];
        let (_, task_txt) = deploy_banner(&p, false);
        let (_, fresh_txt) = deploy_banner(&p, true);
        assert!(task_txt.contains("重启进入全新 Windows · 全部执行项成功"));
        assert!(fresh_txt.contains("重启进入新系统 · 全部执行项成功"));

        // 有 PE 失败项。
        p.adv_items[0].status = AdvStatus::Failed;
        let (_, txt) = deploy_banner(&p, false);
        assert!(txt.contains("1 项高级选项未生效（已记录，不影响使用）"));

        // fail：红色 + 原因摘要。
        let mut f = full_view();
        f.phase = 1;
        f.err = Some("应用映像失败".into());
        let (k, txt) = deploy_banner(&f, false);
        assert_eq!(k, BannerKind::Danger);
        assert_eq!(txt, "部署失败：应用映像失败 · 不会自动重启");
        let (k, txt) = deploy_banner(&f, true);
        assert_eq!(k, BannerKind::Danger);
        assert!(txt.contains("目标分区可能只写了一半，请不要重启"));
        f.phase = 0;
        let (_, txt) = deploy_banner(&f, true);
        assert!(txt.contains("可安全重启"));
    }

    #[test]
    fn failed_check_stage_shows_bitlocker_reason_and_keeps_later_stages_waiting() {
        let mut p = full_view();
        p.phase = 0;
        p.msg = "核对目标磁盘与分区身份…".into();
        p.err = Some(
            "先检查后格式化：BitLocker 检查未通过（C: 仍处于加密状态），已立即停止，未格式化 C:、未写入映像、未修改引导，可安全重启回到原系统"
                .into(),
        );
        // 即使残留旧高级选项状态，检查阶段失败时第 3/4/5 张也必须等待。
        p.adv_state = AdvFlowState::NoOptions;
        let cells = stage_cells(&p);
        assert_eq!(cells[0].state, "failed");
        assert_eq!(cells[0].right, "失败");
        assert!(cells[1..].iter().all(|c| c.state == "waiting"), "{cells:?}");
        let msg = task_msg(&p);
        assert!(msg.contains("BitLocker 检查未通过"), "{msg}");
        assert!(!msg.contains("核对目标磁盘"), "失败卡片不能被旧阶段提示盖住：{msg}");
        assert!(fresh_msg(&p).contains("BitLocker 检查未通过"));
        let (k, txt) = deploy_banner(&p, false);
        assert_eq!(k, BannerKind::Danger);
        assert!(txt.contains("未格式化 C:"), "{txt}");
        assert!(txt.contains("未写入映像"), "{txt}");
        assert!(txt.contains("未修改引导"), "{txt}");
        assert!(txt.contains("可安全重启回到原系统"), "{txt}");
        let (_, fresh_txt) = deploy_banner(&p, true);
        assert!(fresh_txt.contains("未写入映像") && fresh_txt.contains("可安全重启"), "{fresh_txt}");

        // 完成态的「无需执行」仍要保留，不能被上面的失败保护误伤。
        let mut done = full_view();
        done.done = true;
        done.phase = 3;
        done.adv_state = AdvFlowState::NoOptions;
        let cells = stage_cells(&done);
        assert_eq!(cells[2].state, "skipped");
    }

    #[test]
    fn fresh_head_maps_title_badge_and_tone_for_every_phase() {
        let mut p = full_view();
        p.phase = 0;
        assert_eq!(fresh_head(&p), ("检查与格式化", "进行中", Tone::Accent));
        p.phase = 1;
        assert_eq!(fresh_head(&p), ("应用映像", "进行中", Tone::Accent));
        p.phase = 2;
        assert_eq!(fresh_head(&p), ("高级选项", "进行中", Tone::Accent));
        p.adv_state = AdvFlowState::NoOptions;
        assert_eq!(fresh_head(&p), ("高级选项进度", "无需执行", Tone::Neutral));
        p.adv_state = AdvFlowState::Cancelled;
        assert_eq!(fresh_head(&p), ("高级选项进度", "已取消", Tone::Warn));
        p.adv_state = AdvFlowState::Confirm;
        assert_eq!(fresh_head(&p), ("等待确认", "待确认", Tone::Warn));
        p.phase = 3;
        p.adv_state = AdvFlowState::Running;
        assert_eq!(fresh_head(&p), ("重建引导", "进行中", Tone::Accent));
        p.done = true;
        assert_eq!(fresh_head(&p), ("部署完成", "完成", Tone::Ok));
        p.done = false;
        p.err = Some("bcdboot 失败".into());
        assert_eq!(fresh_head(&p), ("部署失败", "失败", Tone::Danger));
    }

    #[test]
    fn adv_confirm_counts_distinguish_pe_and_postboot() {
        let task = palingenesis_core::deploy::Task {
            install: palingenesis_core::options::InstallOptions {
                unattended: true,
                disable_uac: true,
                bypass_nro: true,
                clear_other_disks: true,
                ..Default::default()
            },
            target_os_major: 10,
            target_os_build: 22631,
            ..Default::default()
        };
        let items = palingenesis_core::options::build_advanced_plan(&task);
        let (total, pe_pending, skipped, post_wait) = adv_confirm_counts(&items);
        assert!(total >= 5);
        assert_eq!(pe_pending, 2, "无人值守 + 禁用 UAC 为 PE 内待确认；BypassNRO 互斥跳过");
        assert_eq!(skipped, 1);
        assert_eq!(post_wait, 2, "自动登录清理 + G9");
        let s = adv_confirm_summary(&items);
        assert_eq!(s.total, total);
        assert_eq!(s.irreversible, 1, "G9 清空其他硬盘为不可恢复项");
    }

    #[test]
    fn meta_line_uses_edition_release_disk_volume_and_status() {
        let mut p = full_view();
        p.phase = 3;
        p.done = true;
        p.adv_state = AdvFlowState::NoOptions;
        assert_eq!(
            meta_line(&p),
            "Windows 11 专业版 · 23H2 → 磁盘 0 · C: · 未选择高级选项，新系统引导已就绪"
        );
        p.adv_items = vec![item("uac_off", "禁用 UAC", AdvPhase::Pe, AdvStatus::Done, "完成")];
        assert_eq!(
            meta_line(&p),
            "Windows 11 专业版 · 23H2 → 磁盘 0 · C: · 新系统引导已就绪"
        );

        let mut p = full_view();
        p.phase = 0;
        assert_eq!(
            meta_line(&p),
            "Windows 11 专业版 · 23H2 → 磁盘 0 · C: · 正在检查与格式化"
        );
        p.phase = 1;
        assert!(meta_line(&p).ends_with("正在应用映像"));
        p.phase = 2;
        p.adv_state = AdvFlowState::Confirm;
        assert!(meta_line(&p).ends_with("映像已应用，等待高级选项最后确认"));
        p.adv_state = AdvFlowState::Running;
        assert!(meta_line(&p).ends_with("高级选项执行中"));
        p.adv_state = AdvFlowState::Done;
        assert!(meta_line(&p).ends_with("高级选项已完成，准备重建引导"));
        p.phase = 3;
        assert!(meta_line(&p).ends_with("正在重建引导"));

        let mut f = full_view();
        f.phase = 1;
        f.err = Some("应用映像失败：wimlib 返回非 0".into());
        assert_eq!(
            meta_line(&f),
            "Windows 11 专业版 · 23H2 → 磁盘 0 · C: · 应用映像中断"
        );
        f.phase = 3;
        assert!(meta_line(&f).ends_with("高级选项已完成，核心引导重建失败"));

        let d = PeProgView::default();
        assert_eq!(meta_line(&d), "Windows → 磁盘 0 · C: · 正在检查与格式化");
    }

    #[test]
    fn done_summary_tracks_failures_waits_and_zero_options() {
        let mut p = full_view();
        p.done = true;
        p.phase = 3;
        p.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
        assert!(done_summary(&p).contains("未选择任何高级选项：第 3 步无需执行"));

        p.adv_items = vec![
            item("unattended", "无人值守", AdvPhase::Pe, AdvStatus::Done, "完成"),
            item("hook_f2", "F2", AdvPhase::Postboot, AdvStatus::Waiting, "待首次启动"),
            item("hook_f3", "F3", AdvPhase::Postboot, AdvStatus::Waiting, "待首次登录"),
            item("auto_logon_clean", "自动登录清理", AdvPhase::Postboot, AdvStatus::Waiting, "待首次登录"),
            item("pe_rescue_clean", "PE 修复箱首次启动自清理", AdvPhase::Postboot, AdvStatus::Waiting, "待新系统首次启动"),
            item("clear_disks", "清空其他硬盘", AdvPhase::Postboot, AdvStatus::Waiting, "待进入新系统后执行"),
        ];
        let good = done_summary(&p);
        assert!(good.contains("PE 内项全部生效"));
        assert!(
            good.contains("F2/F3、自动登录清理、G9 清空其他硬盘与 PE 首次启动清理将在新系统执行"),
            "actual: {good}"
        );

        p.adv_items[0].status = AdvStatus::Failed;
        let bad = done_summary(&p);
        assert_eq!(
            bad,
            "部署完成 · 1 项高级选项未生效，均已回退并记录；新系统可正常使用"
        );

        // 取消自动重启优先。
        p.reboot_at = None;
        let canceled = done_summary(&p);
        assert_eq!(canceled, "部署完成 · 自动重启已取消，可手动重启；高级选项结果不受影响");
    }

    #[test]
    fn fresh_msg_covers_done_cancelled_zero_fail_and_running() {
        let mut p = full_view();
        p.done = true;
        p.phase = 3;
        p.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
        assert!(fresh_msg(&p).contains("未选择任何高级选项，第 3 步无需执行"));
        p.adv_items = vec![
            item("unattended", "无人值守", AdvPhase::Pe, AdvStatus::Done, "完成"),
            item("hook_f2", "F2", AdvPhase::Postboot, AdvStatus::Waiting, "待首次启动"),
            item("hook_f3", "F3", AdvPhase::Postboot, AdvStatus::Waiting, "待首次登录"),
            item("auto_logon_clean", "自动登录清理", AdvPhase::Postboot, AdvStatus::Waiting, "待首次登录"),
            item("pe_rescue_clean", "PE 修复箱首次启动自清理", AdvPhase::Postboot, AdvStatus::Waiting, "待新系统首次启动"),
            item("clear_disks", "清空其他硬盘", AdvPhase::Postboot, AdvStatus::Waiting, "待进入新系统后执行"),
        ];
        let good = fresh_msg(&p);
        assert!(good.contains("已写入 C: · 引导已重建；PE 内项全部成功"));
        assert!(good.contains("F2/F3/自动登录清理/G9 清空其他硬盘/PE 首次启动清理"));
        p.adv_items[0].status = AdvStatus::Failed;
        let bad = fresh_msg(&p);
        assert!(bad.contains("1 项 PE 内高级项未生效"));
        p.reboot_at = None;
        assert!(fresh_msg(&p).contains("用户取消自动重启"));

        let mut r = full_view();
        r.phase = 1;
        r.msg = "应用映像 64%".into();
        assert_eq!(fresh_msg(&r), "应用映像 64%");
        let mut f = full_view();
        f.phase = 3;
        f.err = Some("bcdboot 失败".into());
        assert_eq!(fresh_msg(&f), "bcdboot 失败");
    }

    #[test]
    fn adv_counts_and_status_split_match_preview_chips() {
        let items = vec![
            item("a", "A", AdvPhase::Pe, AdvStatus::Done, "完成 · PE 写 unattend.xml"),
            item("b", "B", AdvPhase::Pe, AdvStatus::Failed, "失败 · 已回退本项"),
            item("c", "C", AdvPhase::Pe, AdvStatus::Skipped, "跳过 · 与无人值守二选一"),
            item("d", "D", AdvPhase::Postboot, AdvStatus::Waiting, "待新系统首次启动"),
            item("e", "E", AdvPhase::Pe, AdvStatus::Pending, "等待确认"),
        ];
        let c = adv_counts(&items);
        assert_eq!(
            c,
            AdvCounts {
                total: 5,
                done: 1,
                fail: 1,
                skip: 1,
                wait: 1,
                pending: 1
            }
        );
        assert_eq!(
            split_status_detail("完成 · PE 写 unattend.xml"),
            ("完成".into(), "PE 写 unattend.xml".into())
        );
        let wait_row = adv_item_row(&items[3]);
        assert_eq!(wait_row.kind, "wait");
        assert_eq!(wait_row.status, "待首次启动");
        assert_eq!(wait_row.detail, "进入新系统后自动执行");

        let mut failed_item = items[1].clone();
        failed_item.error = Some("缺少 user.reg\n第二行".into());
        failed_item.irreversible = true;
        let row = adv_item_row(&failed_item);
        assert_eq!(row.kind, "fail");
        assert_eq!(row.status, "失败");
        assert_eq!(row.detail, "已回退本项 · 缺少 user.reg");
        assert!(row.irreversible);

        // running 行解析百分比并挂 pct（子项 mini-bar）。
        let run = adv_item_row(&item(
            "r",
            "R",
            AdvPhase::Pe,
            AdvStatus::Running,
            "进行中 · 复制 PE 救援文件 45%",
        ));
        assert_eq!(run.kind, "run");
        assert_eq!(run.pct, Some(45));
        assert!(!run.total);
    }

    #[test]
    fn rescue_view_derives_children_with_states_without_cleanup_row() {
        // Done：4 个 done + 第 5 个「首次启动后自清理」wait；父项只显示「完成」。
        let mut p = full_view();
        p.phase = 2;
        p.done = true;
        p.adv_items = vec![
            item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Done, "完成 · 已写入 PE 修复入口"),
            item("pe_rescue_clean", "PE 修复箱首次启动自清理", AdvPhase::Postboot, AdvStatus::Waiting, "待新系统首次启动"),
        ];
        let v = rescue_view(&p).expect("有 pe_rescue 时应生成附加操作视图");
        assert_eq!(v.parent.kind, "done");
        assert_eq!(v.parent.status, "完成");
        assert!(v.parent.detail.is_empty());
        assert_eq!(v.children.len(), 5);
        assert!(v.children[..4].iter().all(|c| c.kind == "done"));
        assert_eq!(v.children[4].kind, "wait");
        assert_eq!(v.children[4].status, "待首次启动");
        assert_eq!(v.children[4].detail, "进入新系统后自动执行");

        // Failed：前 4 步定位失败；不显示第 5 个自清理；后续 skip「依赖失败」。
        let mut p = full_view();
        p.phase = 2;
        p.adv_items = vec![AdvItem {
            error: Some("bcdedit.exe 拒绝访问".into()),
            ..item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Failed, "失败 · 已回退本项")
        }];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.kind, "fail");
        assert_eq!(v.children.len(), 4, "失败态不显示第 5 个自清理步骤");
        assert_eq!(v.children[0].kind, "done");
        assert_eq!(v.children[1].kind, "fail");
        assert_eq!(v.children[1].status, "失败");
        assert!(v.children[1].detail.contains("bcdedit.exe 拒绝访问"));
        assert!(v.children[2..].iter().all(|c| c.kind == "skip"));
        assert!(v.children[2..].iter().all(|c| c.detail == "依赖失败"));

        // 第 4 步重建引导覆盖：前三项完成、第四项失败。
        let mut p = full_view();
        p.phase = 3;
        p.adv_items = vec![AdvItem {
            error: Some("PE 修复箱引导项被第 4 步重建引导覆盖".into()),
            ..item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Failed, "未生效 · 引导已重建")
        }];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.children.len(), 4);
        assert_eq!(v.children[0].kind, "done");
        assert_eq!(v.children[2].kind, "done");
        assert_eq!(v.children[3].kind, "fail");
        assert_eq!(v.parent.status, "未生效");

        // Running：第一项 run（带 pct），其余 wait；父项总进度实心 pill。
        let mut p = full_view();
        p.phase = 2;
        p.pct = 45.0;
        p.adv_items = vec![item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Running, "等待确认")];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.kind, "run");
        assert_eq!(v.parent.status, "总进度 45%");
        assert_eq!(v.parent.pct, Some(45));
        assert!(v.parent.total);
        assert_eq!(v.children.len(), 4);
        assert_eq!(v.children[0].kind, "run");
        assert_eq!(v.children[0].status, "45%");
        assert_eq!(v.children[0].pct, Some(45));
        assert!(!v.children[0].total);
        assert!(v.children[1..4].iter().all(|c| c.kind == "wait" && c.status == "等待"));

        // Pending / Waiting：4 个子项 pending「等待确认」，父项「等待确认」。
        for st in [AdvStatus::Pending, AdvStatus::Waiting] {
            let mut p = full_view();
            p.phase = 2;
            p.adv_items = vec![item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, st, "等待确认")];
            let v = rescue_view(&p).unwrap();
            assert_eq!(v.parent.status, "等待确认");
            assert_eq!(v.children.len(), 4);
            assert!(v
                .children
                .iter()
                .all(|c| c.kind == "pending" && c.status == "等待确认"));
        }

        // Skipped（取消高级选项）：全部跳过，保留原因。
        let mut p = full_view();
        p.phase = 2;
        p.adv_state = AdvFlowState::Cancelled;
        p.adv_items = vec![item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Skipped, "跳过 · 用户取消高级选项")];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.kind, "skip");
        assert_eq!(v.children.len(), 4);
        assert!(v.children.iter().all(|c| c.kind == "skip" && c.detail == "用户取消高级选项"));
    }

    #[test]
    fn adv_sections_group_by_phase_and_use_two_columns_only_when_enough_pe_items() {
        let mut p = full_view();
        p.adv_items = vec![
            item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Done, "完成"),
            item("pe_rescue_clean", "PE 修复箱首次启动自清理", AdvPhase::Postboot, AdvStatus::Waiting, "待新系统首次启动"),
            item("unattended", "无人值守", AdvPhase::Pe, AdvStatus::Done, "完成 · PE 写 unattend.xml"),
            item("uac_off", "禁用 UAC", AdvPhase::Pe, AdvStatus::Done, "完成 · PE 写 SOFTWARE hive"),
            item("bitlocker_off", "关闭 BitLocker 自动加密", AdvPhase::Pe, AdvStatus::Done, "完成 · PE 写 SYSTEM hive"),
            item("win11_bypass", "绕过 Win11 硬件限制", AdvPhase::Pe, AdvStatus::Done, "完成 · PE 写 LabConfig"),
            item("hook_f2", "F2 系统部署中运行命令", AdvPhase::Postboot, AdvStatus::Waiting, "待首次启动 · SetupComplete.cmd 已挂接"),
        ];
        let secs = build_adv_sections(&p);
        assert_eq!(secs.len(), 3);
        assert_eq!(secs[0].title, "部署附加操作");
        assert_eq!(secs[0].tag, "PE 内执行");
        assert_eq!(secs[0].count, 1, "附加操作分组固定只显示 PE 修复箱 1 项");
        match &secs[0].body {
            AdvBodyView::Stage(r) => {
                assert_eq!(r.parent.name, "注入 PE 修复箱");
                assert!(!r.children.iter().any(|c| c.name.contains("清理 PE 引导项")));
            }
            _ => panic!("附加操作应为 stage"),
        }
        assert_eq!(secs[1].title, "已勾选的高级选项");
        assert_eq!(secs[1].count, 4);
        match &secs[1].body {
            AdvBodyView::Opts { columns } => {
                assert_eq!(columns.len(), 2, "4 项及以上使用两列 grid");
                assert_eq!(columns[0].len(), 2);
                assert_eq!(columns[1].len(), 2);
            }
            _ => panic!("PE 选项应为 opts"),
        }
        assert_eq!(secs[2].title, "进入系统后执行");
        assert_eq!(secs[2].tag, "等待 · 不阻塞重启");
        assert_eq!(secs[2].count, 2);
        match &secs[2].body {
            AdvBodyView::Opts { columns } => assert_eq!(columns.len(), 1),
            _ => panic!("进入系统后应为单列 opts"),
        }

        let mut p = full_view();
        p.adv_items = vec![
            item("unattended", "无人值守", AdvPhase::Pe, AdvStatus::Done, "完成"),
            item("uac_off", "禁用 UAC", AdvPhase::Pe, AdvStatus::Done, "完成"),
        ];
        let secs = build_adv_sections(&p);
        assert_eq!(secs.len(), 1);
        match &secs[0].body {
            AdvBodyView::Opts { columns } => assert_eq!(columns.len(), 1),
            _ => panic!("PE 选项应为 opts"),
        }
        p.adv_items = vec![item("clear_disks", "清空其他硬盘", AdvPhase::Postboot, AdvStatus::Waiting, "待进入新系统后执行 · 系统端重新校验保护盘")];
        let secs = build_adv_sections(&p);
        assert_eq!(secs.len(), 1);
        assert_eq!(secs[0].title, "进入系统后执行");
    }

    #[test]
    fn adv_footer_summary_reports_failures_and_waiting() {
        let ok_items = vec![
            item("a", "A", AdvPhase::Pe, AdvStatus::Done, "完成"),
            item("b", "B", AdvPhase::Pe, AdvStatus::Skipped, "跳过 · 原因"),
            item("c", "C", AdvPhase::Postboot, AdvStatus::Waiting, "待首次启动"),
        ];
        assert_eq!(
            adv_footer_summary(&ok_items),
            "全部已执行项成功 · 1 项按规则跳过 · 1 项进入系统后"
        );
        let mut bad = ok_items;
        bad[0].status = AdvStatus::Failed;
        assert_eq!(adv_footer_summary(&bad), "1 项未生效 · 重装仍成功");
    }
}
