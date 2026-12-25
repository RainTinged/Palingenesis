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
                if t.is_dark { t.ok_soft } else { 0xF8FCF8 },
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
            "failed" => (t.danger, t.danger, 0xFFFFFF),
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
}

pub(crate) fn adv_item_row(it: &AdvItem) -> ItemRowView {
    let kind = kind_of(it.status);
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
    ItemRowView {
        kind,
        name: it.name.clone(),
        status,
        detail,
        irreversible: it.irreversible,
        pct: None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RescueView {
    pub parent: ItemRowView,
    pub children: Vec<ItemRowView>,
    pub cleanup: ItemRowView,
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

/// 从 adv_items 推导 PE 修复箱的分组卡片与子步骤状态（不伪造成功）。
pub(crate) fn rescue_view(p: &PeProgView) -> Option<RescueView> {
    let rescue = p.adv_items.iter().find(|i| i.id == "pe_rescue")?;
    let clean = p.adv_items.iter().find(|i| i.id == "pe_rescue_clean");
    let kind = kind_of(rescue.status);
    let (pstatus, mut pdetail) = split_item_detail(&rescue.detail, rescue.status);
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
    }
    let mut parent = ItemRowView {
        kind,
        name: rescue.name.clone(),
        status: pstatus.clone(),
        detail: pdetail.clone(),
        irreversible: rescue.irreversible,
        pct: None,
    };
    if rescue.status == AdvStatus::Running {
        let n = p.pct.max(0.0).round() as u32;
        parent.status = format!("进行中 {n}%");
        parent.detail.clear();
        parent.pct = Some(n);
    } else if matches!(rescue.status, AdvStatus::Pending | AdvStatus::Waiting) {
        parent.status = "等待确认".into();
        parent.detail.clear();
    }
    let clean_row: Option<ItemRowView> = match clean {
        Some(c) => Some(adv_item_row(c)),
        None if rescue.status == AdvStatus::Done => Some(ItemRowView {
            kind: "wait",
            name: "首次启动后自清理".into(),
            status: "待首次启动".into(),
            detail: "进入新系统后自动执行".into(),
            irreversible: false,
            pct: None,
        }),
        None => None,
    };

    let mut children = Vec::with_capacity(5);
    match rescue.status {
        AdvStatus::Done => {
            for name in RESCUE_CHILDREN {
                children.push(ItemRowView {
                    kind: "done",
                    name: name.into(),
                    status: "完成".into(),
                    detail: String::new(),
                    irreversible: false,
                    pct: None,
                });
            }
            if let Some(c) = clean_row {
                children.push(c);
            }
        }
        AdvStatus::Failed => {
            let fail_idx = rescue_fail_index(rescue);
            let err = rescue
                .error
                .as_deref()
                .map(first_error_summary)
                .filter(|s| !s.is_empty())
                .or_else(|| (!pdetail.is_empty()).then(|| pdetail.clone()))
                .unwrap_or_else(|| "依赖项失败".into());
            for (i, name) in RESCUE_CHILDREN.iter().enumerate() {
                let (k, st, det) = if i < fail_idx {
                    ("done", "完成".to_string(), String::new())
                } else if i == fail_idx {
                    ("fail", "失败".to_string(), err.clone())
                } else {
                    ("skip", "跳过".to_string(), "依赖失败".to_string())
                };
                children.push(ItemRowView {
                    kind: k,
                    name: (*name).into(),
                    status: st,
                    detail: det,
                    irreversible: false,
                    pct: None,
                });
            }
            if let Some(c) = clean_row {
                children.push(c);
            }
        }
        AdvStatus::Running => {
            let n = p.pct.max(0.0).round() as u32;
            for (i, name) in RESCUE_CHILDREN.iter().enumerate() {
                if i == 0 {
                    children.push(ItemRowView {
                        kind: "run",
                        name: (*name).into(),
                        status: format!("{n}%"),
                        detail: String::new(),
                        irreversible: false,
                        pct: Some(n),
                    });
                } else {
                    children.push(ItemRowView {
                        kind: "wait",
                        name: (*name).into(),
                        status: "等待".into(),
                        detail: String::new(),
                        irreversible: false,
                        pct: None,
                    });
                }
            }
            if let Some(c) = clean_row {
                children.push(c);
            }
        }
        AdvStatus::Skipped => {
            let det = split_item_detail(&rescue.detail, rescue.status).1;
            for name in RESCUE_CHILDREN {
                children.push(ItemRowView {
                    kind: "skip",
                    name: name.into(),
                    status: "跳过".into(),
                    detail: det.clone(),
                    irreversible: false,
                    pct: None,
                });
            }
            if let Some(c) = clean_row {
                children.push(c);
            }
        }
        AdvStatus::Pending | AdvStatus::Waiting => {
            for name in RESCUE_CHILDREN {
                children.push(ItemRowView {
                    kind,
                    name: name.into(),
                    status: "等待确认".into(),
                    detail: String::new(),
                    irreversible: false,
                    pct: None,
                });
            }
            if let Some(c) = clean_row {
                children.push(c);
            }
        }
    }

    let cleanup = if p.done {
        ItemRowView {
            kind: "done",
            name: "清理 PE 引导项".into(),
            status: "完成".into(),
            detail: String::new(),
            irreversible: false,
            pct: None,
        }
    } else if p.failed() && p.phase >= 3 {
        ItemRowView {
            kind: "skip",
            name: "清理 PE 引导项".into(),
            status: "跳过".into(),
            detail: "引导重建未完成".into(),
            irreversible: false,
            pct: None,
        }
    } else if p.phase < 3 {
        ItemRowView {
            kind: "wait",
            name: "清理 PE 引导项".into(),
            status: "等待".into(),
            detail: "等待引导重建完成后执行".into(),
            irreversible: false,
            pct: None,
        }
    } else {
        ItemRowView {
            kind: "run",
            name: "清理 PE 引导项".into(),
            status: "进行中".into(),
            detail: String::new(),
            irreversible: false,
            pct: None,
        }
    };

    Some(RescueView {
        parent,
        children,
        cleanup,
    })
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

/// 主卡片 meta 行：`版本 · 版本号 → 磁盘 N · C: · 状态`（失败用错误文本）。
pub(crate) fn meta_line(p: &PeProgView) -> String {
    if p.failed() {
        return p.err.clone().unwrap_or_else(|| "未知错误".into());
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

/// 完成态 msg-row 左侧动态摘要。
pub(crate) fn done_summary(p: &PeProgView) -> String {
    if p.adv_items.is_empty() {
        return "部署完成 · 未选择任何高级选项：第 3 步无需执行，重建引导已完成；必做收尾（日志整合回写、清理残留、报告）仍将执行".into();
    }
    let pe_failed = p
        .adv_items
        .iter()
        .filter(|i| i.is_pe_item() && i.status == AdvStatus::Failed)
        .count();
    let waits: Vec<&str> = p
        .adv_items
        .iter()
        .filter(|i| i.phase == AdvPhase::Postboot && i.status == AdvStatus::Waiting)
        .map(postboot_label)
        .collect();
    let tail = if waits.is_empty() {
        if pe_failed > 0 {
            "新系统可正常使用".to_string()
        } else {
            "系统端任务等待，新系统可正常使用".to_string()
        }
    } else {
        format!("{}将在新系统执行", waits.join("、"))
    };
    if pe_failed > 0 {
        format!("部署完成 · PE 内 {pe_failed} 项未生效（已记录，不影响重启）；{tail}")
    } else {
        format!("部署完成 · PE 内项全部生效；{tail}")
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
            count: 2, // 注入 PE 修复箱 + 清理 PE 引导项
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Neutral,
    Ok,
    Danger,
    Accent,
    Muted,
}

fn tone_colors(t: &Theme, tone: Tone) -> (u32, u32, u32) {
    match tone {
        Tone::Ok => (t.ok, t.ok_soft, t.ok_line),
        Tone::Danger => (t.danger, t.danger_soft, t.danger_line),
        Tone::Accent => (t.accent, t.accent_soft, t.accent_line),
        Tone::Muted => (t.ink3, t.bg, t.line),
        Tone::Neutral => (t.ink2, t.bg, t.line),
    }
}

fn status_tone(kind: &str) -> Tone {
    match kind {
        "done" => Tone::Ok,
        "fail" => Tone::Danger,
        "run" | "wait" => Tone::Accent,
        "skip" => Tone::Muted,
        _ => Tone::Neutral,
    }
}

unsafe fn tag_size(c: &Canvas, t: &Theme, label: &str) -> (i32, i32) {
    let px = |v: i32| t.px(v);
    let m = c.measure(label, t.font_mini, W_STRONG);
    (m.cx + px(16), m.cy + px(4))
}

unsafe fn draw_tag(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    tone: Tone,
    pill: bool,
) -> (i32, i32) {
    let px = |v: i32| t.px(v);
    let (fg, bg, border) = tone_colors(t, tone);
    let m = c.measure(label, t.font_mini, W_STRONG);
    let w = m.cx + px(16);
    let h = m.cy + px(4);
    let radius = if pill { h / 2 } else { t.radius_sm };
    c.round_rect(&rc(x, y, w, h), bg, border, radius);
    c.text_ellipsis(
        &rc(x + px(8), y, m.cx.max(1), h),
        label,
        fg,
        t.font_mini,
        W_STRONG,
        false,
    );
    (w, h)
}

unsafe fn draw_item_icon(c: &Canvas, t: &Theme, x: i32, cy: i32, kind: &str) {
    let px = |v: i32| t.px(v);
    let d = px(18);
    let r = rc(x, cy - d / 2, d, d);
    let (fg, bg, border) = tone_colors(t, status_tone(kind));
    match kind {
        "done" => {
            c.round_rect(&r, bg, border, d / 2);
            c.polyline(
                &[
                    (x + d * 28 / 100, cy),
                    (x + d * 45 / 100, cy + d * 18 / 100),
                    (x + d * 73 / 100, cy - d * 18 / 100),
                ],
                fg,
                px(2).max(1),
            );
        }
        "fail" => {
            c.round_rect(&r, bg, border, d / 2);
            let m = px(5);
            let w = px(2).max(1);
            c.polyline(&[(x + m, cy - m), (x + d - m, cy + m)], fg, w);
            c.polyline(&[(x + d - m, cy - m), (x + m, cy + m)], fg, w);
        }
        "skip" => {
            c.round_rect(&r, bg, border, d / 2);
            c.line(x + px(5), cy, x + d - px(5), cy, fg, px(2).max(1));
        }
        "run" => {
            c.round_rect(&r, t.card, t.accent_line, d / 2);
            let dot = px(6);
            c.round_rect(&rc(x + (d - dot) / 2, cy - dot / 2, dot, dot), t.accent, t.accent, dot / 2);
        }
        _ => {
            c.round_rect(&r, t.card, t.line_strong, d / 2);
        }
    }
}

unsafe fn row_lh_name(c: &Canvas, t: &Theme) -> i32 {
    c.measure("汉", t.font_caption, W_STRONG).cy
}

unsafe fn row_lh_detail(c: &Canvas, t: &Theme) -> i32 {
    c.measure("汉", t.font_mini, W_BODY).cy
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
) -> i32 {
    let px = |v: i32| t.px(v);
    let h = item_row_height(c, t, row, sub);
    let name_h = row_lh_name(c, t);
    let det_h = row_lh_detail(c, t);
    let icon_d = px(18);
    let pill_h = c.measure("汉", t.font_mini, W_STRONG).cy + px(4);
    let pill_w = if row.status.is_empty() {
        0
    } else {
        c.measure(&row.status, t.font_mini, W_STRONG).cx + px(16)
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
    let name_weight = match row.kind {
        "run" => W_STRONG,
        "fail" | "done" => W_MEDIUM,
        _ => W_BODY,
    };
    let name_color = match row.kind {
        "skip" => t.ink3,
        "wait" | "pending" => t.ink2,
        _ => t.ink,
    };
    if row.irreversible {
        let chip_label = "不可恢复";
        let (cw, ch) = tag_size(c, t, chip_label);
        let name_avail = (main_w - cw - px(5)).max(1);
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
        draw_tag(
            c,
            t,
            main_x + drawn + px(5),
            top + (name_h - ch) / 2,
            chip_label,
            Tone::Danger,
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
        let det_color = if row.kind == "fail" { t.danger } else { t.ink3 };
        c.text_ellipsis(
            &rc(main_x, top + name_h + px(1), main_w, det_h),
            &row.detail,
            det_color,
            t.font_mini,
            W_BODY,
            false,
        );
    }
    if pill_w > 0 {
        let (fg, bg, border) = tone_colors(t, status_tone(row.kind));
        let py = y + (h - pill_h) / 2;
        c.round_rect(&rc(pill_x, py, pill_w, pill_h), bg, border, pill_h / 2);
        c.text_ellipsis(
            &rc(pill_x + px(8), py, (pill_w - px(16)).max(1), pill_h),
            &row.status,
            fg,
            t.font_mini,
            W_STRONG,
            false,
        );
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
        ry += draw_item_row(c, t, inner_x, ry, inner_w, row, false);
    }
    h
}

unsafe fn stage_metrics(c: &Canvas, t: &Theme, r: &RescueView) -> (i32, Vec<i32>, i32) {
    let parent_h = item_row_height(c, t, &r.parent, false);
    let child_hs: Vec<i32> = r
        .children
        .iter()
        .map(|ch| item_row_height(c, t, ch, true))
        .collect();
    let cleanup_h = item_row_height(c, t, &r.cleanup, false);
    (parent_h, child_hs, cleanup_h)
}

unsafe fn stage_list_height(c: &Canvas, t: &Theme, r: &RescueView) -> i32 {
    let px = |v: i32| t.px(v);
    let (parent_h, child_hs, cleanup_h) = stage_metrics(c, t, r);
    let children_h: i32 = child_hs.iter().sum();
    px(3) + parent_h + children_h + px(3) + 1 + px(3) + cleanup_h + px(3)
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
    let (parent_h, child_hs, cleanup_h) = stage_metrics(c, t, r);
    let children_h: i32 = child_hs.iter().sum();
    let h = px(3) + parent_h + children_h + px(3) + 1 + px(3) + cleanup_h + px(3);
    c.round_rect(&rc(x, y, w, h), t.card, t.line, t.radius_lg);
    let inner_x = x + px(10);
    let inner_w = (w - px(20)).max(1);
    let mut ry = y + px(3);
    ry += draw_item_row(c, t, inner_x, ry, inner_w, &r.parent, false);
    let line_x = inner_x + px(8);
    let child_x = line_x + px(13);
    let child_w = (inner_w - px(8) - px(13)).max(1);
    let children_top = ry;
    for (ch, ch_h) in r.children.iter().zip(child_hs.iter()) {
        draw_item_row(c, t, child_x, ry, child_w, ch, true);
        ry += *ch_h;
    }
    if !r.children.is_empty() {
        let ltop = children_top + px(2);
        let lbot = (children_top + children_h - px(2)).max(ltop);
        c.line(line_x, ltop, line_x, lbot, t.line_strong, 1);
    }
    ry += px(3);
    c.line(x + 1, ry, x + w - 1, ry, t.line, 1);
    ry += 1 + px(3);
    draw_item_row(c, t, inner_x, ry, inner_w, &r.cleanup, false);
    h
}

unsafe fn section_header_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    let lh = c.measure("汉", t.font_caption, W_STRONG).cy;
    let tag_h = c.measure("汉", t.font_mini, W_STRONG).cy + px(4);
    lh.max(tag_h) + px(6)
}

unsafe fn footer_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    c.measure("汉", t.font_mini, W_BODY).cy + px(16)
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
    h + footer_height(c, t)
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
    let tag_h = c.measure("汉", t.font_mini, W_STRONG).cy + px(4);
    let content_h = lh.max(tag_h);
    let bar_w = px(3);
    let bar_h = px(11);
    c.round_rect(
        &rc(x, y + (content_h - bar_h) / 2, bar_w, bar_h),
        t.accent,
        t.accent,
        px(2),
    );
    let mut tx = x + bar_w + px(7);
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
    draw_tag(
        c,
        t,
        tx,
        y + (content_h - tag_h) / 2,
        s.tag,
        tag_tone,
        false,
    );
    let count = format!("{} 项", s.count);
    let cw = c.measure(&count, t.font_mini, W_BODY).cx;
    c.text_ellipsis(
        &rc(x + w - cw, y + (content_h - lh) / 2, cw.max(1), lh),
        &count,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );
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
    c.round_rect(&rc(x, y, w, fh), t.bg, t.line, t.radius_md);
    let lh = c.measure("汉", t.font_mini, W_BODY).cy;
    let ty = y + (fh - lh) / 2;
    let left = "已写入的部署报告：Palingenesis\\advanced-report.txt";
    let right = adv_footer_summary(&p.adv_items);
    let rw = c.measure(&right, t.font_mini, W_STRONG).cx;
    let right_x = x + w - px(11) - rw;
    let left_w = (right_x - px(11) - (x + px(11)) - px(12)).max(1);
    c.text_ellipsis(
        &rc(x + px(11), ty, left_w, lh),
        left,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );
    let fail = p
        .adv_items
        .iter()
        .any(|i| i.is_pe_item() && i.status == AdvStatus::Failed);
    c.text_ellipsis(
        &rc(right_x, ty, rw.max(1), lh),
        &right,
        if fail { t.danger } else { t.ok },
        t.font_mini,
        W_STRONG,
        false,
    );
    fh
}

/// 面板头部高度（收起时面板总高 = 头部高度）。
pub(crate) unsafe fn adv_head_height(c: &Canvas, t: &Theme) -> i32 {
    let px = |v: i32| t.px(v);
    let ph = c.measure("汉", t.font_mini, W_STRONG).cy + px(4);
    (ph + px(16)).max(px(38))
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
    let pill_h = c.measure("汉", t.font_mini, W_STRONG).cy + px(4);
    let left_x0 = panel.left + px(12);
    let right_edge = panel.right - px(12);

    // 右侧：分组提示 + 展开/收起明细
    let toggle_label = if open { "收起明细" } else { "展开明细" };
    let tw = c.measure(toggle_label, t.font_mini, W_STRONG).cx;
    let chev_w = px(8);
    let chev_gap = px(3);
    let toggle_w = tw + chev_gap + chev_w;
    let toggle_x = right_edge - toggle_w;
    let hint = "按 PE 内 / 进入系统后分组";
    let hw = c.measure(hint, t.font_mini, W_BODY).cx;
    let hint_x = toggle_x - px(10) - hw;
    let left_limit = if hint_x - px(10) > left_x0 + px(120) {
        hint_x - px(10)
    } else {
        toggle_x - px(12)
    };
    c.text_ellipsis(
        &rc(toggle_x, mid_y - pill_h / 2, tw.max(1), pill_h),
        toggle_label,
        t.accent,
        t.font_mini,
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
    if hint_x - px(10) > left_x0 + px(120) {
        c.text_ellipsis(
            &rc(hint_x, mid_y - pill_h / 2, hw.max(1), pill_h),
            hint,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
    }

    // 左侧：标题 + 徽章 + 计数 chips
    let title = "高级选项进度";
    let title_w = c.measure(title, t.font_caption, W_STRONG).cx;
    c.text_ellipsis(
        &rc(left_x0, mid_y - pill_h / 2, title_w.max(1), pill_h),
        title,
        t.ink,
        t.font_caption,
        W_STRONG,
        false,
    );
    let mut x = left_x0 + title_w + px(7);
    let counts = adv_counts(&p.adv_items);
    let badge = format!("已勾选 {} 项", counts.total);
    let (bw, _) = tag_size(c, t, &badge);
    if x + bw <= left_limit {
        draw_tag(c, t, x, mid_y - pill_h / 2, &badge, Tone::Accent, true);
        x += bw + px(5);
    }
    let mut chips: Vec<(String, Tone)> = Vec::new();
    if counts.done > 0 {
        chips.push((format!("完成 {}", counts.done), Tone::Ok));
    }
    if counts.fail > 0 {
        chips.push((format!("失败 {}", counts.fail), Tone::Danger));
    }
    if counts.skip > 0 {
        chips.push((format!("跳过 {}", counts.skip), Tone::Neutral));
    }
    if counts.wait > 0 {
        chips.push((format!("进入系统后 {}", counts.wait), Tone::Accent));
    }
    if counts.pending > 0 {
        chips.push((format!("待确认 {}", counts.pending), Tone::Neutral));
    }
    for (label, tone) in chips {
        let (w, _) = tag_size(c, t, &label);
        if x + w > left_limit {
            break;
        }
        draw_tag(c, t, x, mid_y - pill_h / 2, &label, tone, true);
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
    // 外框 + 底色（打开时头部铺浅灰底）
    c.round_rect(panel, t.card, t.line, radius);
    if open {
        let hdr = rc(panel.left, panel.top, panel.right - panel.left, head_h);
        c.round_rect(&hdr, t.surface, t.surface, radius);
        c.fill(
            &rc(
                hdr.left + 1,
                hdr.top + radius,
                (hdr.right - hdr.left - 2).max(0),
                (head_h - radius).max(0),
            ),
            t.surface,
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
    }
    c.round_stroke(panel, t.line, radius, 1);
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
    let pad_x = px(22);
    let pad_y = px(16);
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;
    let mh = c.measure("汉", t.font_body, W_BODY).cy;
    let big_size = t.font_title * 4 / 3;
    let label_h = c.measure("汉", t.font_caption, W_STRONG).cy;
    let bh = c.measure("100", big_size, W_STRONG).cy;
    let bar_h = px(6);
    let msg_h = lh_mini.max(px(20));
    let head_h = adv_head_height(c, t);
    let base_h = pad_y * 2 + label_h + px(4) + bh + px(6) + mh + px(8) + bar_h + px(8) + msg_h;
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let min_card_h = if adv_available {
        base_h + px(10) + head_h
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
    if failed {
        c.round_rect(&card, t.danger_soft, t.danger_line, t.radius_lg);
    } else if done {
        c.round_rect(&card, t.ok_soft, t.ok, t.radius_lg);
    }
    let mut cy = y + pad_y;

    // 标题行：仅阶段名（日志开关移到 msg-row 右侧，高级选项开关在面板头部）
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
    c.text(pad_x, cy, &label, label_color, t.font_caption, W_STRONG);
    cy += label_h + px(4);

    // 大数字 + 灰色 %
    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    c.text(
        pad_x,
        cy,
        &big,
        if failed { t.danger } else { t.ink },
        big_size,
        W_STRONG,
    );
    if !failed {
        let bw = c.measure(&big, big_size, W_STRONG).cx;
        let pct_size = t.font_title * 3 / 4;
        let ph = c.measure("%", pct_size, W_STRONG).cy;
        c.text(
            pad_x + bw + px(3),
            cy + bh - ph,
            "%",
            t.ink3,
            pct_size,
            W_STRONG,
        );
    }
    cy += bh + px(6);

    // meta 行：版本 · 版本号 → 磁盘 N · C: · 状态
    let meta = meta_line(&p);
    c.text_ellipsis(
        &rc(pad_x, cy, w - pad_x * 2, mh),
        &meta,
        if failed { t.danger } else { t.ink2 },
        t.font_body,
        if failed { W_MEDIUM } else { W_BODY },
        false,
    );
    cy += mh + px(8);

    // 进度条
    let bar = rc(pad_x, cy, w - pad_x * 2, bar_h);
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
    cy += bar_h + px(8);

    // msg-row：左侧摘要/当前动作，右侧「展开日志 ∨ / 收起日志 ∧」
    let msg_y = cy;
    let log_label = if open_log { "收起日志" } else { "展开日志" };
    let toggle_w = c.measure(log_label, t.font_mini, W_MEDIUM).cx;
    let chev_w = px(8);
    let chev_gap = px(3);
    let toggle_total = toggle_w + chev_gap + chev_w;
    let toggle_x = w - pad_x - toggle_total;
    let msg_text = if failed {
        String::new()
    } else if done {
        done_summary(&p)
    } else if p.msg.is_empty() {
        "正在部署…".to_string()
    } else {
        p.msg.clone()
    };
    let msg_w = (toggle_x - px(12) - pad_x).max(1);
    if !msg_text.is_empty() {
        c.text_ellipsis(
            &rc(pad_x, msg_y + (msg_h - lh_mini) / 2, msg_w, lh_mini),
            &msg_text,
            if done { t.ink2 } else { t.ink3 },
            t.font_mini,
            if done { W_MEDIUM } else { W_BODY },
            false,
        );
    }
    let tog_y = msg_y + (msg_h - lh_mini) / 2;
    c.text_ellipsis(
        &rc(toggle_x, tog_y, toggle_w.max(1), lh_mini),
        log_label,
        t.accent,
        t.font_mini,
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
            msg_y + (msg_h - (lh_mini + px(8))) / 2,
            toggle_total + px(8),
            lh_mini + px(8),
        ),
        true,
        true,
    );
    cy += msg_h;

    if open_log {
        let log_top = cy + px(10);
        let box_h = (y + card_h - pad_y - log_top).max(3 * lh_mini + px(20));
        let lbox = rc(pad_x, log_top, w - pad_x * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, t.radius_md);
        log_scroll_box(app, c, t, lbox, logs.as_slice(), lh_mini, px(10));
    } else if adv_available {
        let panel_top = cy + px(10);
        let panel_w = w - pad_x * 2;
        let panel = if open_adv {
            let h = (y + card_h - pad_y - panel_top).max(head_h);
            rc(pad_x, panel_top, panel_w, h)
        } else {
            rc(pad_x, panel_top, panel_w, head_h)
        };
        draw_adv_panel(app, c, t, &panel, &p, open_adv);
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
        f.err = Some("应用映像失败：wimlib 返回非 0".into());
        assert_eq!(meta_line(&f), "应用映像失败：wimlib 返回非 0");

        // 未填任务信息时的保守回退。
        let d = PeProgView::default();
        assert_eq!(meta_line(&d), "Windows → 磁盘 0 · C: · 正在检查与格式化");
    }

    #[test]
    fn done_summary_tracks_failures_waits_and_zero_options() {
        let mut p = full_view();
        p.done = true;
        p.phase = 3;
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
        assert!(good.contains("F2、F3、自动登录清理、PE 首次启动清理、G9 清空其他硬盘将在新系统执行"));

        p.adv_items[0].status = AdvStatus::Failed;
        let bad = done_summary(&p);
        assert!(bad.contains("PE 内 1 项未生效（已记录，不影响重启）"));
        assert!(bad.contains("将在新系统执行"));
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
    }

    #[test]
    fn rescue_view_derives_children_and_cleanup_without_faking_success() {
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
        assert_eq!(v.children.len(), 5);
        assert!(v.children[..4].iter().all(|c| c.kind == "done"));
        assert_eq!(v.children[4].status, "待首次启动");
        assert_eq!(v.children[4].detail, "进入新系统后自动执行");
        assert_eq!(v.cleanup.kind, "done");
        assert_eq!(v.cleanup.status, "完成");

        // 失败定位到写入引导菜单项：第一项完成、失败项失败、后续跳过。
        let mut p = full_view();
        p.phase = 2;
        p.adv_items = vec![AdvItem {
            error: Some("bcdedit.exe 拒绝访问".into()),
            ..item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Failed, "失败 · 已回退本项")
        }];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.kind, "fail");
        assert_eq!(v.children[0].kind, "done");
        assert_eq!(v.children[1].kind, "fail");
        assert_eq!(v.children[1].status, "失败");
        assert!(v.children[1].detail.contains("bcdedit.exe 拒绝访问"));
        assert!(v.children[2..].iter().all(|c| c.kind == "skip"));
        assert_eq!(v.cleanup.kind, "wait");
        assert_eq!(v.cleanup.status, "等待");

        // 第 4 步重建引导覆盖：前三项完成、第四项失败。
        let mut p = full_view();
        p.phase = 3;
        p.adv_items = vec![AdvItem {
            error: Some("PE 修复箱引导项被第 4 步重建引导覆盖".into()),
            ..item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Failed, "未生效 · 引导已重建")
        }];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.children[0].kind, "done");
        assert_eq!(v.children[2].kind, "done");
        assert_eq!(v.children[3].kind, "fail");
        assert_eq!(v.cleanup.kind, "run");
        assert_eq!(v.cleanup.status, "进行中");

        // 进行中：第一项进行中，其余等待，父项显示总进度。
        let mut p = full_view();
        p.phase = 2;
        p.pct = 45.0;
        p.adv_items = vec![item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Running, "等待确认")];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.status, "进行中 45%");
        assert_eq!(v.children[0].kind, "run");
        assert_eq!(v.children[0].status, "45%");
        assert!(v.children[1..4].iter().all(|c| c.kind == "wait"));
        assert_eq!(v.cleanup.kind, "wait");

        // 取消高级选项：全部跳过，保留原因。
        let mut p = full_view();
        p.phase = 2;
        p.adv_state = AdvFlowState::Cancelled;
        p.adv_items = vec![item("pe_rescue", "注入 PE 修复箱", AdvPhase::PeAux, AdvStatus::Skipped, "跳过 · 用户取消高级选项")];
        let v = rescue_view(&p).unwrap();
        assert_eq!(v.parent.kind, "skip");
        assert!(v.children[..4].iter().all(|c| c.kind == "skip" && c.detail == "用户取消高级选项"));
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
        assert_eq!(secs[0].count, 2);
        assert!(matches!(secs[0].body, AdvBodyView::Stage(_)));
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

        // 少于 4 项时单列；空分组整块隐藏。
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
