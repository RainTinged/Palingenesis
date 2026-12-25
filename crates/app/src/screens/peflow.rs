//! PE 部署五阶段进度卡、第 3 张卡高级选项进度面板、60 秒最后确认弹窗。
//! S5c（PE 续跑屏）与 S5b（WinPE 全新安装最后一步）共用。

use super::petask::log_scroll_box;
use super::*;

use palingenesis_core::deploy::AdvFlowState;
use palingenesis_core::options::{AdvItem, AdvPhase, AdvStatus};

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
        // 第 3 张卡的特殊状态（无需执行 / 已取消）优先于普通完成/等待。
        if i == 2 {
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
    let gap = sc(6);
    let cw = (w - 4 * gap) / 5;
    let ch = sc(50);
    let rd = sc(18);
    for (i, cell) in cells.iter().enumerate() {
        let r = rc(i as i32 * (cw + gap), y, cw, ch);
        let is_done = cell.state == "done";
        let is_run = cell.state == "active";
        let is_fail = cell.state == "failed";
        let is_skip = cell.state == "skipped" || cell.state == "cancelled";
        c.round_rect(
            &r,
            if is_run {
                t.accent_soft
            } else if is_fail {
                t.danger_soft
            } else {
                t.card
            },
            if is_run {
                t.accent_line
            } else if is_fail {
                t.danger_line
            } else {
                t.line
            },
            sc(6),
        );
        let circle_x = r.left + sc(10);
        let circle_y = r.top + (ch - rd) / 2;
        if is_done {
            c.round_rect(&rc(circle_x, circle_y, rd, rd), t.ok_soft, t.ok, rd / 2);
            c.polyline(
                &[
                    (circle_x + sc(4), circle_y + sc(10)),
                    (circle_x + sc(7), circle_y + sc(13)),
                    (circle_x + sc(14), circle_y + sc(5)),
                ],
                t.ok,
                sc(2),
            );
        } else if is_fail {
            c.round_rect(&rc(circle_x, circle_y, rd, rd), t.danger_soft, t.danger, rd / 2);
            let s = "×";
            let sz = c.measure(s, t.font_mini, W_STRONG);
            c.text(
                circle_x + (rd - sz.cx) / 2,
                circle_y + (rd - sz.cy) / 2,
                s,
                t.danger,
                t.font_mini,
                W_STRONG,
            );
        } else if is_skip {
            c.round_rect(&rc(circle_x, circle_y, rd, rd), t.card, t.line_strong, rd / 2);
            let s = "–";
            let sz = c.measure(s, t.font_mini, W_STRONG);
            c.text(
                circle_x + (rd - sz.cx) / 2,
                circle_y + (rd - sz.cy) / 2,
                s,
                t.ink3,
                t.font_mini,
                W_STRONG,
            );
        } else {
            c.round_rect(
                &rc(circle_x, circle_y, rd, rd),
                if is_run { t.accent } else { t.card },
                if is_run { t.accent } else { t.line_strong },
                rd / 2,
            );
            let s = (i + 1).to_string();
            let sz = c.measure(&s, t.font_mini, W_STRONG);
            c.text(
                circle_x + (rd - sz.cx) / 2,
                circle_y + (rd - sz.cy) / 2,
                &s,
                if is_run { t.accent_ink } else { t.ink2 },
                t.font_mini,
                W_STRONG,
            );
        }
        let name_x = circle_x + rd + sc(6);
        let name_w = (r.right - sc(8) - name_x).max(0);
        let name_h = c.measure("汉", t.font_mini, W_STRONG).cy;
        c.text_ellipsis(
            &rc(name_x, r.top + sc(5), name_w, name_h),
            STAGE_NAMES[i],
            if is_run || is_done { t.ink } else { t.ink3 },
            t.font_mini,
            if is_run || is_done { W_STRONG } else { W_BODY },
            true,
        );
        let rh = c.measure("汉", t.font_mini, W_BODY).cy;
        c.text_ellipsis(
            &rc(name_x, r.top + ch - rh - sc(5), name_w, rh),
            &cell.right,
            if is_fail {
                t.danger
            } else if is_done {
                t.ok
            } else if is_run {
                t.accent
            } else {
                t.ink3
            },
            t.font_mini,
            W_BODY,
            true,
        );
    }
    y + ch
}

fn adv_icon(it: &AdvItem) -> (&'static str, u32) {
    match it.status {
        AdvStatus::Done => ("✓", 0),
        AdvStatus::Skipped => ("–", 0),
        AdvStatus::Failed => ("×", 0),
        AdvStatus::Running => ("…", 0),
        AdvStatus::Waiting => ("◷", 0),
        AdvStatus::Pending => ("○", 0),
    }
}

unsafe fn draw_adv_panel(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT, items: &[AdvItem]) {
    let px = |v: i32| t.px(v);
    let clip = c.clip(area);
    let mut y = area.top;
    let lh = c.measure("汉", t.font_mini, W_BODY).cy;
    let row_h = lh + px(8);
    let group_h = lh + px(6);
    let groups: [(&str, &[AdvPhase]); 3] = [
        ("高级选项（PE 内执行/写入）", &[AdvPhase::Pe]),
        ("PE 内附加操作（第 3 张卡）", &[AdvPhase::PeAux]),
        ("进入系统后执行（不占 PE 进度、不阻塞重启）", &[AdvPhase::Postboot]),
    ];
    for (title, phases) in groups {
        let rows: Vec<&AdvItem> = items.iter().filter(|i| phases.contains(&i.phase)).collect();
        if rows.is_empty() {
            continue;
        }
        if y + group_h > area.bottom {
            break;
        }
        let cnt = rows.len();
        c.text(
            area.left,
            y,
            &format!("{title} · {cnt} 项"),
            t.ink3,
            t.font_mini,
            W_STRONG,
        );
        y += group_h;
        for it in rows {
            if y + row_h > area.bottom {
                break;
            }
            let (icon, _) = adv_icon(it);
            let color = match it.status {
                AdvStatus::Done => t.ok,
                AdvStatus::Failed => t.danger,
                AdvStatus::Running => t.accent,
                AdvStatus::Skipped => t.ink3,
                AdvStatus::Waiting | AdvStatus::Pending => t.ink3,
            };
            c.text(area.left + px(2), y, icon, color, t.font_mini, W_STRONG);
            let name_x = area.left + px(20);
            let status = if it.is_failed() {
                if let Some(e) = &it.error {
                    format!("{} · {}", it.detail, e)
                } else {
                    it.detail.clone()
                }
            } else {
                it.detail.clone()
            };
            let name = if it.irreversible {
                format!("{} · 不可恢复 · {}", it.name, status)
            } else {
                format!("{} · {}", it.name, status)
            };
            c.text_ellipsis(
                &rc(name_x, y, area.right - name_x, lh),
                &name,
                if it.is_failed() || it.irreversible {
                    t.danger
                } else {
                    t.ink2
                },
                t.font_mini,
                W_BODY,
                true,
            );
            y += row_h;
        }
        y += px(4);
    }
    c.restore_clip(clip);
    let _ = app;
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
    let p = app.pe_prog_view().unwrap_or_default();
    let failed = p.failed();
    let done = p.done;
    let cells = stage_cells(&p);
    let cur = if done { 4 } else { p.phase.min(4) as usize };
    let px = |v: i32| t.px(v);

    // 顶部环境横幅
    let banner = if failed {
        if fresh {
            format!(
                "部署失败：{} · 目标分区可能只写了一半，请不要重启",
                p.err.clone().unwrap_or_else(|| "未知错误".into())
            )
        } else {
            "部署失败 · 原因见下方，机器不会自动重启".to_string()
        }
    } else if done {
        if p.reboot_secs_left().is_some() {
            if fresh {
                "部署完成 · 重启后进入新系统".to_string()
            } else {
                "部署完成 · 重启进入全新 Windows".to_string()
            }
        } else {
            "部署完成 · 自动重启已取消，可手动重启".to_string()
        }
    } else if fresh {
        "正在安装系统，窗口已锁定：请勿关闭软件、断电或强制关机".to_string()
    } else {
        "正在部署，窗口已锁定：请勿关闭软件、断电或强制关机".to_string()
    };
    let r = rc(0, y, w, 0);
    y += widgets::envbanner(c, t, &r, &banner) + t.sp3;

    // 五张进度卡
    y = draw_stage_cards(c, t, w, y, &cells) + t.sp3;

    // 主卡片
    let open_log = app.pe_log_open;
    let adv_available = !p.adv_items.is_empty()
        && p.adv_state != AdvFlowState::NoOptions
        && !(failed && p.phase < 2)
        && !(failed && p.phase >= 3);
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
    let pad = px(18);
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;
    let mh = c.measure("汉", t.font_body, W_BODY).cy;
    let big_size = t.font_title * 4 / 3;
    let label_h = c.measure("汉", t.font_caption, W_STRONG).cy;
    let bh = c.measure("100", big_size, W_STRONG).cy;
    let base_h = pad * 2 + label_h + px(4) + bh + px(6) + mh + px(6) + px(8) + px(10) + mh;
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let card_h = if open_log || open_adv {
        (bottom - y).max(base_h + px(80))
    } else {
        base_h
    };
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    if failed {
        c.round_rect(&card, t.danger_soft, t.danger_line, t.radius_lg);
    } else if done {
        c.round_rect(&card, t.ok_soft, t.ok, t.radius_lg);
    }
    let mut cy = y + pad;

    // 标题行：阶段名 + 右侧「高级选项 / 日志」互斥展开开关
    let label = if failed {
        if cur == 2 {
            "高级选项".to_string()
        } else {
            STAGE_NAMES[cur].to_string()
        }
    } else if done {
        "部署完成".to_string()
    } else if cur == 2 {
        match p.adv_state {
            AdvFlowState::NoOptions => "高级选项进度".into(),
            AdvFlowState::Cancelled => "高级选项进度".into(),
            _ => "高级选项".into(),
        }
    } else {
        STAGE_NAMES[cur].to_string()
    };
    let label_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else {
        t.accent
    };
    c.text(pad, cy, &label, label_color, t.font_caption, W_STRONG);
    // 右侧开关：日志（始终）+ 高级选项（有 PE 内条目且未隐藏时）
    let mut link_x = w - pad;
    let log_label = if open_log { "收起日志" } else { "展开日志" };
    let lw = c.measure(log_label, t.font_mini, W_MEDIUM).cx;
    link_x -= lw;
    c.text(link_x, cy + px(1), log_label, t.accent, t.font_mini, W_MEDIUM);
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(link_x - px(4), cy - px(3), lw + px(8), label_h + px(6)),
        true,
        true,
    );
    if adv_available && !(failed && cur >= 2) {
        let adv_label = if open_adv {
            "收起高级选项"
        } else {
            "展开高级选项"
        };
        let aw = c.measure(adv_label, t.font_mini, W_MEDIUM).cx;
        link_x -= px(14) + aw;
        c.text(link_x, cy + px(1), adv_label, t.accent, t.font_mini, W_MEDIUM);
        app.push(
            ElemKind::Act(Action::PeAdvToggle),
            rc(link_x - px(4), cy - px(3), aw + px(8), label_h + px(6)),
            true,
            true,
        );
    }
    cy += label_h + px(4);

    // 大数字
    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    c.text(pad, cy, &big, t.ink, big_size, W_STRONG);
    if !failed && !done {
        let bw = c.measure(&big, big_size, W_STRONG).cx;
        let pct_size = t.font_title * 3 / 4;
        let ph = c.measure("%", pct_size, W_STRONG).cy;
        c.text(
            pad + bw + px(3),
            cy + bh - ph,
            "%",
            t.ink3,
            pct_size,
            W_STRONG,
        );
    }
    cy += bh + px(6);

    // 说明行
    let meta = if failed {
        p.err.clone().unwrap_or_else(|| "未知错误".into())
    } else if done {
        if p.adv_state == AdvFlowState::NoOptions && p.adv_items.is_empty() {
            format!("系统已写入 {} · 引导已重建 · 第 3 张卡无需执行", p.store)
        } else {
            format!("系统已写入 {} · 引导已重建", p.store)
        }
    } else if cur == 2 {
        match p.adv_state {
            AdvFlowState::Confirm => {
                let secs = p.adv_confirm_secs_left().unwrap_or(60);
                format!("高级选项待确认：{secs} 秒后自动执行，可取消高级选项")
            }
            AdvFlowState::NoOptions => "无需执行（未选择高级选项，不生成计划）".into(),
            AdvFlowState::Cancelled => "已取消高级选项 · 仅跳过第 3 步与系统端登记任务".into(),
            _ => {
                let (t, n) = adv_pe_counts(&p.adv_items);
                let failed_n = p
                    .adv_items
                    .iter()
                    .filter(|i| i.is_pe_item() && i.is_failed())
                    .count();
                let wait_n = p
                    .adv_items
                    .iter()
                    .filter(|i| i.phase == AdvPhase::Postboot && i.status == AdvStatus::Waiting)
                    .count();
                if failed_n > 0 {
                    format!("PE 内高级选项 {t}/{n} · {failed_n} 项未生效（不影响重装与重启）· 进入系统后等待 {wait_n} 项")
                } else {
                    format!("PE 内高级选项 {t}/{n} · 进入系统后等待 {wait_n} 项")
                }
            }
        }
    } else if p.target.is_empty() {
        "正在准备…".to_string()
    } else {
        format!("{} → {}", p.image_name, p.target)
    };
    c.text_ellipsis(
        &rc(pad, cy, w - pad * 2, mh),
        &meta,
        if failed { t.danger } else { t.ink2 },
        t.font_body,
        if failed { W_MEDIUM } else { W_BODY },
        false,
    );
    cy += mh + px(6);

    // 进度条
    let bar = rc(pad, cy, w - pad * 2, px(8));
    let pct = if done { 100.0 } else { p.pct.max(0.0) };
    widgets::progress(
        c,
        t,
        &bar,
        pct,
        if failed {
            t.danger
        } else if done {
            t.ok
        } else {
            t.accent
        },
    );
    cy += px(8) + px(10);

    // 当前动作
    let msg = if failed || done {
        String::new()
    } else if p.msg.is_empty() {
        "正在部署…".to_string()
    } else {
        p.msg.clone()
    };
    if !msg.is_empty() {
        c.text_ellipsis(
            &rc(pad, cy, w - pad * 2, lh_mini),
            &msg,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
    }
    cy += lh_mini;

    if open_log {
        let log_top = cy + px(10);
        let box_h = (y + card_h - pad - log_top).max(3 * lh_mini + px(20));
        let lbox = rc(pad, log_top, w - pad * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, t.radius_md);
        log_scroll_box(app, c, t, lbox, logs.as_slice(), lh_mini, px(10));
    } else if open_adv {
        let adv_top = cy + px(10);
        let box_h = (y + card_h - pad - adv_top).max(3 * lh_mini + px(20));
        let panel = rc(pad, adv_top, w - pad * 2, box_h);
        c.round_rect(&panel, t.bg, t.line, t.radius_md);
        let inner = rc(panel.left + px(12), panel.top + px(8), panel.right - panel.left - px(24), panel.bottom - panel.top - px(16));
        draw_adv_panel(app, c, t, &inner, &p.adv_items);
    } else if cur == 2 && p.adv_state == AdvFlowState::NoOptions && !failed && !done {
        // 零高级选项：第 3 张卡标「无需执行」，不显示空的进度面板。
    }

    y + card_h + t.sp3
}

/// 第 2 步后 60 秒「高级选项最后确认」弹窗（470px 卡片，两个按钮）。
pub(crate) unsafe fn adv_confirm_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    let Some((secs, items)) = app.adv_confirm_prompt() else {
        return;
    };
    let px = |v: i32| t.px(v);
    c.fill_alpha(area, 0x0B0D12, 54);
    let card_w = px(470);
    let pad = px(22);
    let title_size = t.font_title * 3 / 4;
    let lh_t = c.measure("汉", title_size, 700).cy;
    let title = "即将执行高级选项";
    let body = "映像已应用，高级选项尚未开始，尚未重建引导。倒计时结束前可取消高级选项；到期将按当前勾选执行，随后继续第 4 步重建引导；取消则只跳过第 3 步，仍会重建引导，完成后进入重启倒计时。";
    let lines = widgets::wrap_lines(c, body, t.font_body, W_BODY, card_w - pad * 2);
    let lh_b = c.measure("汉", t.font_body, W_BODY).cy;
    let pe_pending = items
        .iter()
        .filter(|i| i.is_pe_item() && i.status == AdvStatus::Pending)
        .count();
    let skipped = items.iter().filter(|i| i.is_skipped()).count();
    let post_wait = items
        .iter()
        .filter(|i| i.phase == AdvPhase::Postboot && i.status == AdvStatus::Waiting)
        .count();
    let irreversible = items.iter().filter(|i| i.irreversible).count();
    let summary = format!(
        "已勾选 {} 项 · PE 内待确认 {pe_pending} · 跳过 {skipped} · 进入系统后 {post_wait}{}",
        items.len(),
        if irreversible > 0 {
            format!(" · 含 {irreversible} 项不可恢复")
        } else {
            String::new()
        }
    );
    let sub = "G9 清空其他硬盘改为进入新系统后执行（不可恢复）；F2/F3 与自动登录清理也在进入系统后执行。";
    let sub_lines = widgets::wrap_lines(c, sub, t.font_mini, W_BODY, card_w - pad * 2);
    let lh_s = c.measure("汉", t.font_mini, W_BODY).cy;
    let btn_h = t.btn_h;
    let gap_y = px(16);
    let card_h = pad * 2
        + lh_s
        + px(4)
        + lh_t
        + px(10)
        + lines.len() as i32 * lh_b
        + px(10)
        + lh_s
        + px(4)
        + sub_lines.len() as i32 * lh_s
        + gap_y
        + btn_h;
    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);
    let mut ty = card.top + pad;
    c.text(
        card.left + pad,
        ty,
        &format!("最后确认 · 自动执行倒计时 {secs} 秒"),
        t.accent,
        t.font_mini,
        W_STRONG,
    );
    ty += lh_s + px(4);
    c.text(card.left + pad, ty, title, t.ink, title_size, 700);
    ty += lh_t + px(10);
    for line in &lines {
        c.text(card.left + pad, ty, line, t.ink2, t.font_body, W_BODY);
        ty += lh_b;
    }
    ty += px(10);
    c.text_ellipsis(
        &rc(card.left + pad, ty, card_w - pad * 2, lh_s),
        &summary,
        t.ink,
        t.font_mini,
        W_STRONG,
        false,
    );
    ty += lh_s + px(4);
    for line in &sub_lines {
        c.text(card.left + pad, ty, line, t.ink3, t.font_mini, W_BODY);
        ty += lh_s;
    }
    let gap = px(10);
    let bw = (card_w - pad * 2 - gap) / 2;
    let by = card.bottom - pad - btn_h;
    let cancel = rc(card.left + pad, by, bw, btn_h);
    let confirm = rc(cancel.right + gap, by, bw, btn_h);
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

/// 供测试：确认弹窗摘要计数。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn adv_confirm_counts(items: &[AdvItem]) -> (usize, usize, usize, usize) {
    let total = items.len();
    let pe_pending = items
        .iter()
        .filter(|i| i.is_pe_item() && i.status == AdvStatus::Pending)
        .count();
    let skipped = items.iter().filter(|i| i.is_skipped()).count();
    let post_wait = items
        .iter()
        .filter(|i| i.phase == AdvPhase::Postboot && i.status == AdvStatus::Waiting)
        .count();
    (total, pe_pending, skipped, post_wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(phase: u8, done: bool, err: Option<&str>) -> PeProgView {
        PeProgView {
            phase,
            done,
            err: err.map(str::to_string),
            pct: 42.0,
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

        // 第 2 步后高级选项待确认
        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::Confirm;
        let c = stage_cells(&p);
        assert_eq!(c[1].state, "done");
        assert_eq!(c[2].state, "active");
        assert_eq!(c[2].right, "待确认");

        // 零勾选：第 3 张无需执行
        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::NoOptions;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "skipped");
        assert_eq!(c[2].right, "无需执行");

        // 取消高级选项：第 3 张已取消，第 4 张继续
        let mut p = view(2, false, None);
        p.adv_state = AdvFlowState::Cancelled;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "cancelled");
        assert_eq!(c[2].right, "已取消");
        p.phase = 3;
        let c = stage_cells(&p);
        assert_eq!(c[2].state, "cancelled");
        assert_eq!(c[3].state, "active");

        // 完成 + 倒计时
        let mut p = view(3, true, None);
        p.reboot_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
        let c = stage_cells(&p);
        assert!(c[..4].iter().all(|x| x.state == "done"));
        assert_eq!(c[4].state, "active");
        assert!(c[4].right.contains("秒"));
        // 取消自动重启：第 5 张已取消
        p.reboot_at = None;
        let c = stage_cells(&p);
        assert_eq!(c[4].state, "cancelled");

        // 第 4 张失败：第 3 张保持完成，第 4 失败，第 5 等待
        let mut p = view(3, false, Some("bcdboot 失败"));
        p.adv_state = AdvFlowState::Done;
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "done");
        assert_eq!(c[1].state, "done");
        assert_eq!(c[2].state, "done");
        assert_eq!(c[3].state, "failed");
        assert_eq!(c[4].state, "waiting");

        // 第 1 步失败：第 3/4/5 保持等待
        let p = view(0, false, Some("格式化失败"));
        let c = stage_cells(&p);
        assert_eq!(c[0].state, "failed");
        assert!(c[1..].iter().all(|x| x.state == "waiting"));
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
    }
}
