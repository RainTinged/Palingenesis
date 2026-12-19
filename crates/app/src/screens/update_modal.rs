//! 更新检查结果弹窗（自绘，沿用重启弹窗的遮罩/卡片/按钮样式）。

use super::*;
use crate::platform::update::{CheckOutcome, UpdateChannel};

fn clipped_lines(lines: Vec<String>, max: usize) -> Vec<String> {
    if lines.len() <= max {
        return lines;
    }
    let mut out: Vec<String> = lines.into_iter().take(max).collect();
    if let Some(last) = out.last_mut() {
        last.push('…');
    }
    out
}

pub(crate) unsafe fn update_notice_modal(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    area: &RECT,
) {
    let Some(notice) = app.update_dialog.clone() else { return };
    let px = |v: i32| t.px(v);
    c.fill_alpha(area, 0x0B0D12, 54);

    let card_w = px(480);
    let pad = px(24);
    let heading_size = t.font_title * 3 / 4;

    let (heading, body, accept): (String, String, &str) = match &notice.outcome {
        Ok(CheckOutcome::Newer(rel)) => {
            let mut parts: Vec<String> = Vec::new();
            let name = rel.name.trim();
            if !name.is_empty() && !name.eq_ignore_ascii_case(&rel.tag) {
                parts.push(name.to_string());
            }
            let notes = rel.notes_preview();
            if !notes.trim().is_empty() {
                parts.push(notes);
            }
            let body = if parts.is_empty() {
                "GitHub 上有比当前版本更新的 Release。".to_string()
            } else {
                parts.join("\n\n")
            };
            (format!("发现新版本 {}", rel.tag), body, "打开 GitHub Release")
        }
        Ok(CheckOutcome::UpToDate(rel)) => (
            "已是最新版本".to_string(),
            format!("{} 是当前通道的最新版本。", rel.tag),
            "打开 Releases 页面",
        ),
        Ok(CheckOutcome::NoRelease) => {
            let body = if notice.channel == UpdateChannel::Stable {
                "正式版通道还没有正式 Release。\n可以切换到测试版（Preview），或稍后再检查。".to_string()
            } else {
                "暂时还没有已发布的 Release，请稍后再检查。".to_string()
            };
            ("当前通道暂无已发布版本".to_string(), body, "打开 Releases 页面")
        }
        Err(err) => (
            "检查更新失败".to_string(),
            format!("{err}\n\n请检查网络后重试，或打开 GitHub Releases 页面手动查看。"),
            "打开 Releases 页面",
        ),
    };

    let meta = format!(
        "当前版本 {}  ·  更新通道 {}",
        crate::APP_VERSION_TAG,
        notice.channel.label(),
    );
    let body_lines = clipped_lines(
        widgets::wrap_lines(c, &body, t.font_body, W_BODY, card_w - pad * 2),
        6,
    );
    let heading_h = c.measure("汉", heading_size, W_STRONG).cy;
    let meta_h = c.measure("汉", t.font_mini, W_BODY).cy;
    let line_h = c.measure("汉", t.font_body, W_BODY).cy;
    let gap_y = px(16);
    let btn_h = t.btn_h;
    let card_h = pad * 2
        + heading_h
        + px(8)
        + meta_h
        + px(14)
        + body_lines.len() as i32 * line_h
        + gap_y
        + btn_h;

    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);

    // 全屏遮罩：吞掉后方内容/底栏的点击；按钮最后登记，保持最高命中优先级。
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);

    let mut y = card.top + pad;
    let heading_color = match &notice.outcome {
        Ok(CheckOutcome::Newer(_)) => t.accent,
        Ok(CheckOutcome::UpToDate(_)) => t.ok,
        Ok(CheckOutcome::NoRelease) => t.ink,
        Err(_) => t.danger,
    };
    c.text(card.left + pad, y, &heading, heading_color, heading_size, W_STRONG);
    y += heading_h + px(8);
    c.text(card.left + pad, y, &meta, t.ink3, t.font_mini, W_BODY);
    y += meta_h + px(14);
    for line in &body_lines {
        c.text(card.left + pad, y, line, t.ink2, t.font_body, W_BODY);
        y += line_h;
    }

    let btn_y = card.bottom - pad - btn_h;
    c.fill(
        &rc(card.left + pad, btn_y - gap_y, card_w - pad * 2, 1),
        t.line,
    );
    let gap = px(10);
    let bw = (card_w - pad * 2 - gap) / 2;
    let close = rc(card.left + pad, btn_y, bw, btn_h);
    let open = rc(close.right + gap, btn_y, bw, btn_h);

    let id = app.elems.len();
    widgets::button(
        c,
        t,
        &close,
        "关闭",
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(id),
            pressed: app.pressed == Some(id),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::UpdateDialogClose), close, true, false);

    let id2 = app.elems.len();
    widgets::button(
        c,
        t,
        &open,
        accept,
        BtnVariant::Primary,
        BtnState {
            hovered: app.hover == Some(id2),
            pressed: app.pressed == Some(id2),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::UpdateDialogOpen), open, true, false);
}
