//! PE 续跑屏（隐藏外壳）与第 3 步就绪/倒计时读取辅助——由 screens.rs 拆出。

use super::*;

// ============ 展开日志盒：内部滚动 ============

/// 日志内滚的新 scroll/max：原在底部（或刚展开 scroll=MAX）时跟到最新；用户向上翻后保持。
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

/// 在已画好底框的日志盒里绘制行内容 + 盒内滚动条。
/// 只裁剪在盒内：内容高度不再计入页面高度，滚轮/拖动也只动这个盒子。
pub(crate) unsafe fn log_scroll_box(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    lbox: RECT,
    lines: &[String],
    lh: i32,
    pad_in: i32,
) {
    let px = |v: i32| t.px(v);
    let view = rc(
        lbox.left + px(12),
        lbox.top + pad_in,
        (lbox.right - lbox.left - px(24)).max(1),
        (lbox.bottom - lbox.top - pad_in * 2).max(1),
    );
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

    let sbw = t.sp1;
    let lane = if max > 0 { sbw + px(8) } else { 0 };
    let text_w = (view.right - view.left - lane).max(1);
    let clip = c.clip(&view);
    if lines.is_empty() {
        c.text(
            view.left,
            view.top,
            "· 等待输出…",
            t.ink3,
            t.font_mini,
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
                t.font_mini,
                W_BODY,
                true,
            );
        }
    }
    c.restore_clip(clip);

    if max > 0 {
        let track_top = view.top;
        let thumb_h = (view_h * view_h / (view_h + max).max(1))
            .max(px(24))
            .min(view_h);
        let thumb_y = track_top + (view_h - thumb_h) * scroll / max;
        let x = view.right - sbw;
        // 淡轨道 + 滑块：明确这是日志盒自己的滚动条。
        c.round_rect(&rc(x, track_top, sbw, view_h), t.line, t.line, sbw / 2);
        c.round_rect(&rc(x, thumb_y, sbw, thumb_h), t.sbar, t.sbar, sbw / 2);
        let (ox, oy) = (app.origin_x, app.origin_y);
        app.sbar_log = Some(SbarGeom {
            track: rc(x + ox, track_top + oy, sbw, view_h),
            thumb: rc(x + ox, thumb_y + oy, sbw, thumb_h),
            max,
        });
    } else {
        app.sbar_log = None;
    }
}

// ============ PE 续跑屏（隐藏外壳） ============

pub(crate) unsafe fn pe_task(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let p = app.pe_prog_view().unwrap_or_default();
    let failed = p.failed();
    let done = p.done;
    let px = |v: i32| t.px(v);

    let cur = p.phase.min(2) as usize;
    let names = ["检查与格式化", "应用映像", "重建引导"];
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let mut y = 0;

    // 顶部横幅
    let banner = if failed {
        "部署失败 · 原因见下方，机器不会自动重启".to_string()
    } else if done {
        if p.reboot_secs_left().is_some() {
            "部署完成 · 重启进入全新 Windows".to_string()
        } else {
            "部署完成 · 自动重启已取消，可手动重启".to_string()
        }
    } else {
        "正在部署，窗口已锁定：请勿关闭软件、断电或强制关机".to_string()
    };
    let r = rc(0, y, w, 0);
    y += widgets::envbanner(c, t, &r, &banner) + t.sp3;

    // 三段小刻度 + 「第 N 步，共 3 步」
    let mut dx = 0;
    for i in 0..3 {
        let color = if failed {
            if i < cur {
                t.ok
            } else if i == cur {
                t.danger
            } else {
                t.line
            }
        } else if done || i < cur {
            t.ok
        } else if i == cur {
            t.accent
        } else {
            t.line
        };
        c.round_rect(&rc(dx, y + px(6), px(26), px(4)), color, color, px(2));
        dx += px(26) + px(6);
    }
    let step_txt = if done {
        "全部完成".to_string()
    } else if failed {
        format!("第 {} 步失败", cur + 1)
    } else {
        format!("第 {} 步，共 3 步", cur + 1)
    };
    c.text(dx + px(8), y, &step_txt, t.ink3, t.font_caption, W_BODY);
    y += px(20) + t.sp3;

    // 大卡片铺满视区，展开/收起日志在卡片内；展开后日志盒高度固定，盒内独立滚动。
    let open = app.pe_log_open;
    let card_top = y;
    let pad = px(26);
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;
    let mh = c.measure("汉", t.font_body, W_BODY).cy;
    let big_size = t.font_title * 5 / 3;
    let bh2 = c.measure("汉", big_size, W_STRONG).cy;
    let label_h = c.measure("汉", t.font_caption, W_STRONG).cy + px(4);
    // 收起状态不需要任何日志：只在展开时构建/缓存完整去重日志。
    let logs: std::rc::Rc<Vec<String>> = if open {
        app.pe_resume_logs()
    } else {
        std::rc::Rc::new(Vec::new())
    };
    let pad_in = px(10);
    // 只保底留 3 行可视高度；日志再多也不撑高卡片/页面，改成盒内滚动。
    let min_box_h = 3 * lh_mini + pad_in * 2;
    let open_min_h =
        pad + label_h + (bh2 + px(6)) + (mh + px(16)) + px(18) + (mh + px(12)) + min_box_h + pad;
    let card_h = if open {
        (bottom - card_top).max(open_min_h)
    } else {
        (bottom - card_top).max(px(240))
    };
    let card = rc(0, card_top, w, card_h);
    c.sprite(SpriteId::Card, &card);
    if failed {
        c.round_rect(&card, t.danger_soft, t.danger_line, t.radius_lg);
    } else if done {
        c.round_rect(&card, t.ok_soft, t.ok, t.radius_lg);
    }

    let mut cy = card_top + pad;

    // 阶段名
    let label = if failed {
        names[cur].to_string()
    } else if done {
        "部署完成".to_string()
    } else {
        names[cur].to_string()
    };
    let label_color = if failed {
        t.danger
    } else if done {
        t.ok
    } else {
        t.accent
    };
    c.text(pad, cy, &label, label_color, t.font_caption, W_STRONG);
    cy += label_h;

    // 大数字（失败时显示「失败」）
    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    let bh = bh2;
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
        format!("系统已写入 {} · 引导已重建", p.store)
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
    cy += mh + px(16);

    // 阶段进度条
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

    // 速度 / 当前动作（左）+ 日志展开开关（右，同一行）
    let msg = if failed || done {
        String::new()
    } else if p.msg.is_empty() {
        "正在部署…".to_string()
    } else {
        p.msg.clone()
    };
    let tl = if open { "收起日志" } else { "展开日志" };
    let tw = c.measure(tl, t.font_mini, W_MEDIUM).cx;
    let chev = px(8);
    let total = tw + px(6) + chev;
    let tx = w - pad - total;
    if !msg.is_empty() {
        c.text_ellipsis(
            &rc(pad, cy, (tx - px(12) - pad).max(0), mh),
            &msg,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
    }
    c.text(tx, cy, tl, t.accent, t.font_mini, W_MEDIUM);
    let cx0 = w - pad - chev;
    let cym = cy + mh / 2;
    if open {
        c.polyline(
            &[
                (cx0, cym + px(2)),
                (cx0 + chev / 2, cym - px(2)),
                (cx0 + chev, cym + px(2)),
            ],
            t.accent,
            px(2),
        );
    } else {
        c.polyline(
            &[
                (cx0, cym - px(2)),
                (cx0 + chev / 2, cym + px(2)),
                (cx0 + chev, cym - px(2)),
            ],
            t.accent,
            px(2),
        );
    }
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(tx - px(6), cy - px(4), total + px(12), mh + px(8)),
        true,
        true,
    );
    cy += mh;

    // 实时日志：固定在卡片剩余高度内，由日志盒自己的滚动条控制，不再撑高整页。
    if open {
        let log_top = cy + px(12);
        let box_h = (card_top + card_h - pad - log_top).max(min_box_h);
        let lbox = rc(pad, log_top, w - pad * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, t.radius_md);
        log_scroll_box(app, c, t, lbox, logs.as_slice(), lh_mini, pad_in);
    }

    card_top + card_h + t.sp3
}

/// 第 3 步 PE 获取：是否已就绪可进入确认。
pub(crate) fn pe_get_can_continue(app: &AppState) -> bool {
    app.peget_can_continue()
}

/// 第 3 步 PE 获取：就绪后 30 秒自动确认的剩余秒数（0 = 无倒计时）。
pub(crate) fn pe_get_countdown_secs(app: &AppState) -> u32 {
    app.peget_auto_secs().unwrap_or(0)
}

#[cfg(test)]
mod log_scroll_tests {
    use super::log_scroll_after;

    #[test]
    fn log_scroll_follows_bottom_until_user_scrolls_up() {
        // 内容超过视口：刚展开 (scroll >= old_max) 直接贴最新底部。
        assert_eq!(log_scroll_after(50, 18, 100, i32::MAX, 0), (800, 800));
        // 已在底部时来了新日志：仍跟随到底部。
        assert_eq!(log_scroll_after(60, 18, 100, 800, 800), (980, 980));
        // 用户往上翻了：新日志到达不抢滚动位置。
        assert_eq!(log_scroll_after(60, 18, 100, 40, 800), (40, 980));
        // 内容变少：夹到新 max。
        assert_eq!(log_scroll_after(5, 18, 100, 40, 800), (0, 0));
        // 不溢出时 max=0，绝不出现无意义滚动条。
        assert_eq!(log_scroll_after(3, 18, 100, 0, 0), (0, 0));
    }
}
