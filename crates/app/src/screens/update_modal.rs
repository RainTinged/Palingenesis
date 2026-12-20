//! 更新检查结果弹窗（自绘，沿用重启弹窗的遮罩/卡片/按钮样式）。
//! 版式取自 docs/design/previews/update-modal-round2/13-infobar.html。

use super::*;
use crate::platform::update::{CheckOutcome, UpdateChannel};
use palingenesis_ui::theme::{brighten, rgb};

/// InfoBar 语义色：成功横幅描边（设计稿 13）。
const OK_LINE: u32 = rgb(0xCD, 0xE7, 0xCD);
/// InfoBar 语义色：警告横幅描边。
const WARN_LINE: u32 = rgb(0xF0, 0xD8, 0xA7);

enum NoticeIcon {
    Check,
    Info,
    Warn,
    Cross,
}

/// 16 单位网格状态图标（与 `icons::state_icon` 同一笔触语言）。
unsafe fn notice_icon(c: &Canvas, kind: NoticeIcon, x: i32, y: i32, s: i32, color: u32) {
    match kind {
        NoticeIcon::Check => icons::state_icon(c, StateIcon::Check, x, y, s, color),
        NoticeIcon::Warn => icons::state_icon(c, StateIcon::Warn, x, y, s, color),
        NoticeIcon::Cross => icons::state_icon(c, StateIcon::Cross, x, y, s, color),
        NoticeIcon::Info => {
            let k = s as f32 / 16.0;
            let gx = |v: f32| x as f32 + v * k;
            let gy = |v: f32| y as f32 + v * k;
            let w = (1.8 * k).max(1.0);
            c.round_stroke_f(gx(2.0), gy(2.0), 12.0 * k, 12.0 * k, 6.0 * k, color, w);
            c.line_f(gx(8.0), gy(7.2), gx(8.0), gy(11.2), color, w);
            c.dot_f(gx(8.0), gy(5.0), (2.0 * k).max(1.5), color);
        }
    }
}

/// 外链箭头（14px 视觉尺寸，16 视框）。
fn external_arrow(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let gx = |v: f32| x as f32 + v * k;
    let gy = |v: f32| y as f32 + v * k;
    let w = (1.7 * k).max(1.0);
    c.polyline_f(
        &[(gx(6.0), gy(3.0)), (gx(13.0), gy(3.0)), (gx(13.0), gy(10.0))],
        color,
        w,
    );
    c.line_f(gx(13.0), gy(3.0), gx(6.5), gy(9.5), color, w);
}

fn clipped_lines(lines: Vec<String>, max: usize) -> (Vec<String>, bool) {
    if lines.len() <= max {
        return (lines, false);
    }
    let mut out: Vec<String> = lines.into_iter().take(max).collect();
    // 如果刚好截在段落空行上，别把最后一行浪费成空白：去掉尾部空行再挂省略号。
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    if let Some(last) = out.last_mut() {
        last.push('…');
    }
    (out, true)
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

    // 卡片外框：560 宽、上 22 / 左右 24 / 下 20 内边距（设计稿 13）。
    let card_w = px(560);
    let pad_top = px(22);
    let pad_x = px(24);
    let pad_bottom = px(20);
    let inner_w = card_w - pad_x * 2;
    let border = px(1).max(1);

    let mut rich_body: Option<(String, String)> = None;
    let (heading, body, accept, icon, ib_bg, ib_border, ib_fg): (
        String,
        String,
        &str,
        NoticeIcon,
        u32,
        u32,
        u32,
    ) = match &notice.outcome {
        Ok(CheckOutcome::Newer(rel)) => {
            let mut parts: Vec<String> = Vec::new();
            let name = rel.name.trim();
            if !name.is_empty() && !name.eq_ignore_ascii_case(&rel.tag) {
                parts.push(name.to_string());
            }
            // 完整 body 交给 wrap_lines 再按“最终显示行数”截断；避免先截原始行导致换行后内容更短。
            let notes = rel.body.trim();
            if !notes.is_empty() {
                parts.push(notes.to_string());
            }
            let body = if parts.is_empty() {
                "GitHub 上有比当前版本更新的 Release。".to_string()
            } else {
                parts.join("\n\n")
            };
            (
                format!("发现新版本 {}", rel.tag),
                body,
                "打开 GitHub Release",
                NoticeIcon::Info,
                t.accent_soft,
                t.accent_line,
                t.accent,
            )
        }
        Ok(CheckOutcome::UpToDate(rel)) => {
            let tag = rel.tag.trim().to_string();
            let rest = " 是当前通道的最新版本。".to_string();
            let body = format!("{tag}{rest}");
            rich_body = Some((tag, rest));
            (
                "已是最新版本".to_string(),
                body,
                "打开 Releases 页面",
                NoticeIcon::Check,
                t.ok_soft,
                OK_LINE,
                t.ok,
            )
        }
        Ok(CheckOutcome::NoRelease) => {
            let body = if notice.channel == UpdateChannel::Stable {
                "正式版通道还没有正式 Release。\n可以切换到测试版（Preview），或稍后再检查。".to_string()
            } else {
                "暂时还没有已发布的 Release，请稍后再检查。".to_string()
            };
            (
                "当前通道暂无已发布版本".to_string(),
                body,
                "打开 Releases 页面",
                NoticeIcon::Warn,
                t.warn_soft,
                WARN_LINE,
                t.warn,
            )
        }
        Ok(CheckOutcome::Downloading { release, downloaded, total, speed }) => {
            let body = if *total > 0 {
                let pct = (*downloaded as f64 / *total as f64 * 100.0).clamp(0.0, 100.0);
                format!(
                    "已下载 {} / {} · {pct:.0}%\n当前速度：{}/s",
                    crate::format::bytes_text(*downloaded),
                    crate::format::bytes_text(*total),
                    crate::format::bytes_text(*speed),
                )
            } else {
                format!(
                    "已下载 {}\n正在下载更新包，完成后会自动校验 SHA-256。",
                    crate::format::bytes_text(*downloaded),
                )
            };
            (
                format!("正在下载更新 {}", release.tag),
                body,
                "正在下载…",
                NoticeIcon::Info,
                t.accent_soft,
                t.accent_line,
                t.accent,
            )
        }
        Ok(CheckOutcome::DownloadReady { release, zip_path }) => {
            let file = std::path::Path::new(zip_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Palingenesis-update.zip");
            (
                "更新包已下载并校验通过".to_string(),
                format!("版本：{}\n文件：{file}\nSHA-256 校验通过。\n点击「立即更新」后将关闭程序并替换当前安装目录。", release.tag),
                "立即更新",
                NoticeIcon::Check,
                t.ok_soft,
                OK_LINE,
                t.ok,
            )
        }
        Err(err) => (
            {
                let op = ["更新包", "下载", "解压", "更新助手", "新版程序", "SHA-256"].iter().any(|k| err.contains(k));
                if op { "更新未完成".to_string() } else { "检查更新失败".to_string() }
            },
            format!("{err}\n\n请稍后重试，或打开 GitHub Releases 页面手动查看。"),
            "打开 Releases 页面",
            NoticeIcon::Cross,
            t.danger_soft,
            t.danger_line,
            t.danger,
        ),
    };

    let busy = matches!(&notice.outcome, Ok(CheckOutcome::Downloading { .. }));
    let accept = match &notice.outcome {
        Ok(CheckOutcome::Newer(rel)) if rel.asset_url.is_some() && rel.asset_digest.is_some() => "下载并校验更新",
        Ok(CheckOutcome::Downloading { .. }) => "正在下载…",
        Ok(CheckOutcome::DownloadReady { .. }) => "立即更新",
        _ => accept,
    };
    let primary_action = match &notice.outcome {
        Ok(CheckOutcome::Newer(rel)) if rel.asset_url.is_some() && rel.asset_digest.is_some() => Action::UpdateDialogDownload,
        Ok(CheckOutcome::DownloadReady { .. }) => Action::UpdateDialogInstall,
        _ => Action::UpdateDialogOpen,
    };

    // ── InfoBar 文案与尺寸 ──
    let ib_pad_x = px(16);
    let ib_pad_y = px(14);
    let ib_gap = px(12);
    let icon_sz = px(21);
    let title_size = px(17); // 组件特例：成功卡标题 17/650
    let body_size = t.font_caption; // 13
    let text_w = (inner_w - border * 2 - ib_pad_x * 2 - icon_sz - ib_gap).max(0);
    let title_h = c.measure("汉", title_size, W_TITLE).cy;
    let body_line_h = c.measure("汉", body_size, W_BODY).cy;

    let mut rich: Option<(String, String)> = None;
    let mut wrapped: Vec<String> = Vec::new();
    let mut truncated = false;
    match rich_body {
        Some((tag, rest)) => {
            let rich_w = c.measure_mono(&tag, body_size, W_STRONG).cx
                + c.measure(&rest, body_size, W_BODY).cx;
            if rich_w <= text_w {
                rich = Some((tag, rest));
            } else {
                let (lines, cut) = clipped_lines(
                    widgets::wrap_lines(c, &body, body_size, W_BODY, text_w),
                    6,
                );
                wrapped = lines;
                truncated = cut;
            }
        }
        None => {
            let (lines, cut) = clipped_lines(
                widgets::wrap_lines(c, &body, body_size, W_BODY, text_w),
                6,
            );
            wrapped = lines;
            truncated = cut;
        }
    }
    // 空行只留短段距，不再按整行字高吃掉一整行；红/蓝 InfoBar 的段间距都走这里。
    let para_gap = px(6);
    let body_h = if rich.is_some() {
        body_line_h
    } else {
        wrapped
            .iter()
            .map(|line| if line.is_empty() { para_gap } else { body_line_h })
            .sum::<i32>()
    };
    let hint = truncated.then(|| "更新说明较长，仅显示前 6 行；完整内容请点击下方按钮查看。".to_string());
    let hint_h = if hint.is_some() {
        c.measure("汉", t.font_mini, W_BODY).cy + px(4)
    } else {
        0
    };
    let ib_h = border * 2 + ib_pad_y * 2 + title_h + px(5) + body_h + hint_h;

    // ── 两列键值 ──
    let kv_label_size = t.font_mini; // 12
    let kv_value_size = t.font_caption; // 13
    let kv_label_h = c.measure("汉", kv_label_size, W_BODY).cy;
    let kv_value_h = c.measure("汉", kv_value_size, W_MEDIUM).cy;
    let kv_h = kv_label_h + px(3) + kv_value_h;

    let rule_h = px(1).max(1);
    let btn_h = t.btn_h;
    let card_h = pad_top
        + ib_h
        + px(16)
        + kv_h
        + px(16)
        + rule_h
        + px(14)
        + btn_h
        + pad_bottom;

    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);

    // 全屏遮罩：吞掉后方内容/底栏的点击；按钮最后登记，保持最高命中优先级。
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);

    // ── 内嵌状态横幅（InfoBar）──
    let ib = rc(card.left + pad_x, card.top + pad_top, inner_w, ib_h);
    c.round_rect(&ib, ib_bg, ib_border, t.radius_lg);
    let ix = ib.left + border + ib_pad_x;
    let iy = ib.top + border + ib_pad_y + px(1);
    notice_icon(c, icon, ix, iy, icon_sz, ib_fg);
    let tx = ix + icon_sz + ib_gap;
    let ty = ib.top + border + ib_pad_y;
    c.text_ellipsis(&rc(tx, ty, text_w, title_h), &heading, t.ink, title_size, W_TITLE, false);
    let body_y = ty + title_h + px(5);
    if let Some((tag, rest)) = &rich {
        let base = c.baseline_of(body_y, body_size, W_BODY);
        c.text_baseline(tx, base, tag, t.ink, body_size, W_STRONG, true);
        let tag_w = c.measure_mono(tag, body_size, W_STRONG).cx;
        c.text_baseline(tx + tag_w, base, rest, t.ink2, body_size, W_BODY, false);
    } else {
        let mut by = body_y;
        for line in &wrapped {
            if line.is_empty() {
                by += para_gap;
                continue;
            }
            c.text(tx, by, line, t.ink2, body_size, W_BODY);
            by += body_line_h;
        }
        if let Some(hint_text) = &hint {
            c.text(tx, by + px(4), hint_text, t.ink3, t.font_mini, W_BODY);
        }
    }

    // ── 两列键值：当前版本 / 更新通道 ──
    let kv_y = ib.bottom + px(16);
    // 标签与 InfoBar / 分隔线共用同一条左边界，避免肉眼可见的 2px 偏移。
    let kv_x = card.left + pad_x;
    let kv_gap = px(28);
    let col_w = (inner_w - kv_gap) / 2;
    let lx = kv_x;
    let rx = kv_x + col_w + kv_gap;
    let value_y = kv_y + kv_label_h + px(3);
    c.text(lx, kv_y, "当前版本", t.ink3, kv_label_size, W_BODY);
    c.text_ellipsis(
        &rc(lx, value_y, col_w, kv_value_h),
        crate::APP_VERSION_TAG,
        t.ink,
        kv_value_size,
        W_MEDIUM,
        true,
    );
    c.text(rx, kv_y, "更新通道", t.ink3, kv_label_size, W_BODY);
    c.text_ellipsis(
        &rc(rx, value_y, col_w, kv_value_h),
        notice.channel.label(),
        t.ink,
        kv_value_size,
        W_MEDIUM,
        false,
    );

    // ── 分隔线 + 右对齐按钮 ──
    let btn_y = card.bottom - pad_bottom - btn_h;
    let rule_y = btn_y - px(14) - rule_h;
    c.fill(&rc(card.left + pad_x, rule_y, inner_w, rule_h), t.line);

    let btn_size = t.font_body;
    let btn_gap = px(10);
    let ghost_pad = px(16);
    let primary_pad = px(18);
    let icon_gap = px(7);
    let arrow_sz = px(14);
    let (close_label, close_action) = if busy {
        ("取消下载", Action::UpdateDialogCancelDownload)
    } else {
        ("关闭", Action::UpdateDialogClose)
    };
    let close_w = c.measure(close_label, btn_size, W_STRONG).cx + ghost_pad * 2;
    let open_label_w = c.measure(accept, btn_size, W_STRONG).cx;
    let open_w = open_label_w + icon_gap + arrow_sz + primary_pad * 2;
    let open = rc(card.right - pad_x - open_w, btn_y, open_w, btn_h);
    let close = rc(open.left - btn_gap - close_w, btn_y, close_w, btn_h);

    let id = app.elems.len();
    widgets::button(
        c,
        t,
        &close,
        close_label,
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(id),
            pressed: app.pressed == Some(id),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(close_action), close, true, false);

    let id2 = app.elems.len();
    let hovered = app.hover == Some(id2);
    let pressed = app.pressed == Some(id2);
    let fill = if busy {
        t.line_strong
    } else if pressed {
        brighten(t.accent, 0.94)
    } else if hovered {
        brighten(t.accent, 1.08)
    } else {
        t.accent
    };
    c.round_rect(&open, fill, fill, t.radius_md);
    let label_sz = c.measure(accept, btn_size, W_STRONG);
    let content_w = label_sz.cx + icon_gap + arrow_sz;
    let content_x = open.left + ((open_w - content_w) / 2).max(0);
    let label_y = open.top + (btn_h - label_sz.cy) / 2;
    c.text(content_x, label_y, accept, if busy { t.ink3 } else { t.accent_ink }, btn_size, W_STRONG);
    let arrow_x = content_x + label_sz.cx + icon_gap;
    let arrow_y = open.top + (btn_h - arrow_sz) / 2;
    if !busy {
        external_arrow(c, arrow_x, arrow_y, arrow_sz, t.accent_ink);
    }
    app.push(ElemKind::Act(primary_action), open, !busy, false);
}

#[cfg(test)]
mod tests {
    use super::clipped_lines;

    #[test]
    fn clipped_lines_marks_cut_and_trims_trailing_blank() {
        let (same, cut) = clipped_lines(vec!["a".into(), "b".into()], 6);
        assert_eq!(same, vec!["a".to_string(), "b".to_string()]);
        assert!(!cut);

        let (short, cut) = clipped_lines(vec!["a".into(), "b".into(), "".into(), "c".into()], 3);
        assert!(cut);
        assert_eq!(short.len(), 2);
        assert_eq!(short.last().unwrap(), "b…");

        let (lines, cut) = clipped_lines((0..8).map(|i| i.to_string()).collect(), 6);
        assert!(cut);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines.last().unwrap(), "5…");
    }
}
