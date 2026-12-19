//! PE 续跑屏（隐藏外壳）与第 3 步就绪/倒计时读取辅助——由 screens.rs 拆出。

use super::*;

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
        "正在部署，请勿断电或强制关机".to_string()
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

    // 大卡片铺满视区，展开/收起日志在卡片内；展开后按全部日志撑高并整页滚动。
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
    let all_box_h = logs.len().max(1) as i32 * lh_mini + pad_in * 2;
    let open_min_h = pad
        + label_h
        + (bh2 + px(6))
        + (mh + px(16))
        + px(18)
        + (mh + px(12))
        + all_box_h
        + pad;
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
        c.text(pad + bw + px(3), cy + bh - ph, "%", t.ink3, pct_size, W_STRONG);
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
            &[(cx0, cym + px(2)), (cx0 + chev / 2, cym - px(2)), (cx0 + chev, cym + px(2))],
            t.accent,
            px(2),
        );
    } else {
        c.polyline(
            &[(cx0, cym - px(2)), (cx0 + chev / 2, cym + px(2)), (cx0 + chev, cym - px(2))],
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

    // 实时日志：展开时按全部日志撑高，行按正常阅读顺序从左上往下写
    if open {
        let log_top = cy + px(12);
        let box_h = all_box_h;
        let lbox = rc(pad, log_top, w - pad * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, t.radius_md);
        let mut ly = lbox.top + pad_in;
        if logs.is_empty() {
            c.text(lbox.left + px(12), ly, "· 等待输出…", t.ink3, t.font_mini, W_BODY);
        } else {
            for s in logs.iter() {
                let ln = format!("· {s}");
                c.text_ellipsis(
                    &rc(lbox.left + px(12), ly, lbox.right - lbox.left - px(24), lh_mini),
                    &ln,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                    true,
                );
                ly += lh_mini;
            }
        }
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

