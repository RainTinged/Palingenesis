//! 高级选项全量页面独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责高级选项页布局、输入/命中区与只读摘要。

use super::*;

// ============ 高级选项（全量页面） ============

unsafe fn adv_draw_switch(c: &Canvas, t: &Theme, right: i32, cy: i32, on: bool, enabled: bool) {
    let px = |v: i32| t.px(v);
    let w = px(38);
    let h = px(21);
    let r = rc(right - w, cy - h / 2, w, h);
    let bg = if !enabled {
        t.line
    } else if on {
        t.accent
    } else {
        t.line_strong
    };
    c.round_rect(&r, bg, bg, h / 2);
    let d = h - px(4);
    let kx = if enabled && on {
        right - px(2) - d
    } else {
        right - w + px(2)
    };
    let kr = rc(kx, cy - d / 2, d, d);
    let knob = if !enabled {
        t.ink3
    } else if on {
        t.accent_ink
    } else if t.is_dark {
        t.ink
    } else {
        t.card
    };
    c.round_rect(&kr, knob, knob, d / 2);
}

unsafe fn adv_toggle_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    desc: &str,
    chip_text: &str,
    chip_kind: u8,
    on: bool,
    key: u8,
    enabled: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let pad = px(14);
    let inner_w = w - pad * 2;
    let lines = if desc.is_empty() {
        Vec::new()
    } else {
        widgets::wrap_lines(c, desc, t.font_caption, W_BODY, inner_w)
    };
    let lh = c.measure("国", t.font_caption, W_BODY).cy;
    let th = c.measure(title, t.font_body, W_STRONG).cy;
    let h = pad
        + th
        + px(4)
        + if lines.is_empty() {
            0
        } else {
            lh * lines.len() as i32 + px(6)
        }
        + px(10);
    let card = rc(x, y, w, h);
    c.sprite(SpriteId::Card, &card);
    c.text(x + pad, y + pad, title, t.ink, t.font_body, W_STRONG);
    if !chip_text.is_empty() {
        let tx = x + pad + c.measure(title, t.font_body, W_STRONG).cx + px(8);
        let _ = chip(c, t, tx, y + pad + (th - px(18)) / 2, chip_text, chip_kind);
    }
    adv_draw_switch(c, t, x + w - pad, y + pad + th / 2, on, enabled);
    let mut dy = y + pad + th + px(4);
    for ln in &lines {
        c.text(x + pad, dy, ln, t.ink2, t.font_caption, W_BODY);
        dy += lh;
    }
    app.push(ElemKind::Act(Action::AdvToggle(key)), card, enabled, true);
    y + h + px(10)
}

unsafe fn adv_mini_check(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    on: bool,
    key: u8,
) -> i32 {
    let px = |v: i32| t.px(v);
    let id = app.elems.len();
    let hov = app.hover == Some(id);
    let ck = px(17);
    widgets::checkbox(c, t, x, y + (px(24) - ck) / 2, on, false);
    let tx = x + ck + px(7);
    let tw = c
        .measure(label, t.font_caption, if hov { W_STRONG } else { W_BODY })
        .cx;
    let cy = y + (px(24) - c.measure(label, t.font_caption, W_BODY).cy) / 2;
    c.text(
        tx,
        cy,
        label,
        if hov { t.accent } else { t.ink2 },
        t.font_caption,
        if hov { W_STRONG } else { W_BODY },
    );
    app.push(
        ElemKind::Act(Action::AdvToggle(key)),
        rc(x - px(2), y, tw + ck + px(12), px(24)),
        true,
        true,
    );
    tw + ck + px(14)
}

unsafe fn adv_input_height(c: &Canvas, t: &Theme, label: &str) -> i32 {
    let px = |v: i32| t.px(v);
    if label.is_empty() {
        px(30)
    } else {
        c.measure(label, t.font_mini, W_BODY).cy + px(4) + px(30)
    }
}

unsafe fn adv_draw_input(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    label: &str,
    value: &str,
    placeholder: &str,
    field_id: u8,
    password: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let mut iy = y;
    if !label.is_empty() {
        let lh = c.measure(label, t.font_mini, W_BODY).cy;
        c.text(x, iy, label, t.ink3, t.font_mini, W_BODY);
        iy += lh + px(4);
    }
    let ih = px(30);
    let focused = app.adv_text_focus == Some(field_id);
    let r = rc(x, iy, w, ih);
    let fill = if focused { t.card } else { t.bg };
    let border = if focused { t.accent } else { t.line_strong };
    c.round_rect(&r, fill, border, t.radius_sm);
    let shown = if password {
        "•".repeat(value.chars().count())
    } else {
        value.to_string()
    };
    let (txt, color) = if shown.is_empty() {
        (placeholder.to_string(), t.ink3)
    } else {
        (shown.clone(), t.ink)
    };
    let sz = c.measure(&txt, t.font_body, W_BODY);
    c.text_ellipsis(
        &rc(x + px(8), iy + (ih - sz.cy) / 2, w - px(16), sz.cy),
        &txt,
        color,
        t.font_body,
        W_BODY,
        false,
    );
    if focused {
        let cw = c.measure(&shown, t.font_body, W_BODY).cx.min(w - px(18));
        c.line(
            x + px(8) + cw,
            iy + px(6),
            x + px(8) + cw,
            iy + ih - px(6),
            t.accent,
            1,
        );
    }
    app.push(ElemKind::Act(Action::AdvField(field_id)), r, true, true);
    y + adv_input_height(c, t, label)
}

unsafe fn adv_draw_inline_input(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    label: &str,
    value: &str,
    placeholder: &str,
    field_id: u8,
    password: bool,
    enabled: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let ih = px(30);
    let lw = px(48);
    let lh = c.measure(label, t.font_caption, W_BODY).cy;
    c.text(x, y + (ih - lh) / 2, label, t.ink2, t.font_caption, W_BODY);
    let ix = x + lw + px(8);
    let iw = w - lw - px(8);
    let focused = enabled && app.adv_text_focus == Some(field_id);
    let r = rc(ix, y, iw, ih);
    let fill = if focused { t.card } else { t.bg };
    let border = if focused { t.accent } else { t.line };
    c.round_rect(&r, fill, border, t.radius_sm);
    let shown = if password {
        "•".repeat(value.chars().count())
    } else {
        value.to_string()
    };
    let (txt, color) = if shown.is_empty() {
        (placeholder.to_string(), t.ink3)
    } else {
        (shown.clone(), if enabled { t.ink } else { t.ink3 })
    };
    let sz = c.measure(&txt, t.font_body, W_BODY);
    c.text_ellipsis(
        &rc(ix + px(8), y + (ih - sz.cy) / 2, iw - px(16), sz.cy),
        &txt,
        color,
        t.font_body,
        W_BODY,
        false,
    );
    if focused {
        let cw = c.measure(&shown, t.font_body, W_BODY).cx.min(iw - px(18));
        c.line(
            ix + px(8) + cw,
            y + px(6),
            ix + px(8) + cw,
            y + ih - px(6),
            t.accent,
            1,
        );
    }
    if enabled {
        app.push(ElemKind::Act(Action::AdvField(field_id)), r, true, true);
    }
    y + ih
}

unsafe fn adv_draw_input_counter(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    value: &str,
    placeholder: &str,
    counter: &str,
    field_id: u8,
    enabled: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let ih = px(30);
    let focused = enabled && app.adv_text_focus == Some(field_id);
    let r = rc(x, y, w, ih);
    let fill = if focused { t.card } else { t.bg };
    let border = if focused { t.accent } else { t.line };
    c.round_rect(&r, fill, border, t.radius_sm);
    let (txt, color) = if value.is_empty() {
        (placeholder.to_string(), t.ink3)
    } else {
        (value.to_string(), if enabled { t.ink } else { t.ink3 })
    };
    let cw = c.measure(counter, t.font_caption, W_BODY).cx + px(18);
    let sz = c.measure(&txt, t.font_body, W_BODY);
    c.text_ellipsis(
        &rc(x + px(8), y + (ih - sz.cy) / 2, w - px(16) - cw, sz.cy),
        &txt,
        color,
        t.font_body,
        W_BODY,
        false,
    );
    let ch = c.measure(counter, t.font_caption, W_BODY).cy;
    c.text(
        x + w - px(10) - c.measure(counter, t.font_caption, W_BODY).cx,
        y + (ih - ch) / 2,
        counter,
        t.ink3,
        t.font_caption,
        W_BODY,
    );
    if focused {
        let tw = c
            .measure(value, t.font_body, W_BODY)
            .cx
            .min(w - px(18) - cw);
        c.line(
            x + px(8) + tw,
            y + px(6),
            x + px(8) + tw,
            y + ih - px(6),
            t.accent,
            1,
        );
    }
    if enabled {
        app.push(ElemKind::Act(Action::AdvField(field_id)), r, true, true);
    }
    y + ih
}

unsafe fn adv_draw_file_input(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    label: &str,
    value: &str,
    pick_action: Action,
    clear_action: Option<Action>,
) -> i32 {
    let px = |v: i32| t.px(v);
    let mut iy = y;
    if !label.is_empty() {
        let lh = c.measure(label, t.font_mini, W_BODY).cy;
        c.text(x, iy, label, t.ink3, t.font_mini, W_BODY);
        iy += lh + px(4);
    }
    let bh = t.px(30);
    let bw = btn_w(c, t, "选择…", true);
    let cw = if clear_action.is_some() {
        btn_w(c, t, "清除", true) + px(6)
    } else {
        0
    };
    let iw = (w - bw - cw - px(12)).max(px(80));
    let r = rc(x, iy, iw, bh);
    c.round_rect(&r, t.bg, t.line_strong, t.radius_sm);
    let (txt, color) = if value.trim().is_empty() {
        ("未选择".to_string(), t.ink3)
    } else {
        (value.to_string(), t.ink)
    };
    let sz = c.measure(&txt, t.font_caption, W_BODY);
    // 长脚本/命令路径只允许占输入框内部，不能一路压到右侧「选择… / 清除」按钮上。
    // 用单行省略（与其余路径字段一致），并为左右内边距预留宽度。
    let text_w = (iw - px(16)).max(0);
    c.text_ellipsis(
        &rc(x + px(8), iy + (bh - sz.cy) / 2, text_w, sz.cy),
        &txt,
        color,
        t.font_caption,
        W_BODY,
        true,
    );
    let _ = btn(
        app,
        c,
        t,
        x + iw + px(6),
        iy,
        "选择…",
        BtnVariant::Ghost,
        true,
        pick_action,
        true,
    );
    if let Some(ca) = clear_action {
        let _ = btn(
            app,
            c,
            t,
            x + iw + px(6) + bw + px(6),
            iy,
            "清除",
            BtnVariant::Ghost,
            !value.trim().is_empty(),
            ca,
            true,
        );
    }
    y + adv_input_height(c, t, label)
}

unsafe fn adv_hook_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    id: u8,
    title: &str,
    desc: &str,
) -> i32 {
    let px = |v: i32| t.px(v);
    let pad = px(14);
    let inner_w = w - pad * 2;
    let desc_lines = widgets::wrap_lines(c, desc, t.font_caption, W_BODY, inner_w);
    let lh = c.measure("国", t.font_caption, W_BODY).cy;
    let title_h = c.measure(title, t.font_body, W_STRONG).cy;
    let (cmd, args, hidden, wait, abort) = match id {
        1 => (
            &app.adv_f1.cmd,
            &app.adv_f1.args,
            Some(app.adv_f1.hidden),
            Some(app.adv_f1.wait),
            Some(app.adv_f1.fail_abort),
        ),
        2 => (&app.adv_f2.cmd, &app.adv_f2.args, None, None, None),
        _ => (&app.adv_f3.cmd, &app.adv_f3.args, None, None, None),
    };
    let cmd_val = cmd.clone();
    let args_val = args.clone();
    let file_h = adv_input_height(c, t, "选择要运行的命令或脚本");
    let args_h = adv_input_height(c, t, "启动参数（可选）");
    let mini_h = if id == 1 { px(28) } else { 0 };
    let h = pad
        + title_h
        + px(4)
        + desc_lines.len() as i32 * lh
        + px(8)
        + file_h
        + px(8)
        + args_h
        + if mini_h > 0 { px(6) + mini_h } else { 0 }
        + px(12);
    c.sprite(SpriteId::Card, &rc(x, y, w, h));
    let mut cy = y + pad;
    c.text(x + pad, cy, title, t.ink, t.font_body, W_STRONG);
    cy += title_h + px(4);
    for ln in &desc_lines {
        c.text(x + pad, cy, ln, t.ink2, t.font_caption, W_BODY);
        cy += lh;
    }
    cy += px(8);
    cy = adv_draw_file_input(
        app,
        c,
        t,
        x + pad,
        cy,
        inner_w,
        "选择要运行的命令或脚本",
        &cmd_val,
        Action::AdvPickHook(id),
        if cmd_val.trim().is_empty() {
            None
        } else {
            Some(Action::AdvClearHook(id))
        },
    );
    cy += px(8);
    let args_id = match id {
        1 => ADV_F_F1ARGS,
        2 => ADV_F_F2ARGS,
        _ => ADV_F_F3ARGS,
    };
    cy = adv_draw_input(
        app,
        c,
        t,
        x + pad,
        cy,
        inner_w,
        "启动参数（可选）",
        &args_val,
        "不需要可留空",
        args_id,
        false,
    );
    if id == 1 {
        cy += px(6);
        let mut mx = x + pad;
        mx += adv_mini_check(
            app,
            c,
            t,
            mx,
            cy,
            "后台静默运行",
            hidden.unwrap_or(true),
            ADV_T_F1_HIDDEN,
        ) + px(8);
        mx += adv_mini_check(
            app,
            c,
            t,
            mx,
            cy,
            "等待运行结束（最长 30 分钟）",
            wait.unwrap_or(true),
            ADV_T_F1_WAIT,
        ) + px(8);
        let _ = adv_mini_check(
            app,
            c,
            t,
            mx,
            cy,
            "失败时停止部署",
            abort.unwrap_or(true),
            ADV_T_F1_ABORT,
        );
    }
    y + h + px(10)
}

unsafe fn adv_force_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    title: &str,
    status: &str,
    detail: &str,
    active: bool,
    applicable: bool,
    force_on: bool,
    key: u8,
    enabled: bool,
    recommend: &str,
    note: &str,
) -> i32 {
    let px = |v: i32| t.px(v);
    let pad = px(14);
    let inner_w = w - pad * 2;
    let lh = c.measure("国", t.font_caption, W_BODY).cy;
    let detail_lines = if detail.is_empty() {
        Vec::new()
    } else {
        widgets::wrap_lines(c, detail, t.font_caption, W_BODY, inner_w)
    };
    let rec_w = (inner_w - px(78)).max(px(120));
    let rec_lines = widgets::wrap_lines(c, recommend, t.font_caption, W_BODY, rec_w);
    let note_lines = if force_on {
        widgets::wrap_lines(c, note, t.font_caption, W_BODY, inner_w - px(20))
    } else {
        Vec::new()
    };
    let title_h = c.measure(title, t.font_body, W_STRONG).cy;
    let status_h = c.measure(status, t.font_body, W_STRONG).cy;
    let rec_h = rec_lines.len().max(1) as i32 * lh + px(20);
    let mut h = pad
        + title_h
        + px(8)
        + status_h
        + px(6)
        + detail_lines.len() as i32 * lh
        + px(10)
        + rec_h
        + pad;
    if force_on {
        h += px(8) + note_lines.len() as i32 * lh + px(16);
    }
    c.sprite(SpriteId::Card, &rc(x, y, w, h));

    let mut ty = y + pad;
    c.text(x + pad, ty, title, t.ink, t.font_body, W_STRONG);
    let (badge_text, badge_kind) = if !applicable {
        ("不适用", 0u8)
    } else if force_on && active {
        ("自动", 1u8)
    } else if force_on {
        ("已强制", 2u8)
    } else if active {
        ("自动", 1u8)
    } else {
        ("未匹配", 0u8)
    };
    let switch_right = x + w - pad;
    let switch_rect = rc(switch_right - px(50), ty - px(4), px(52), title_h + px(10));
    adv_draw_switch(
        c,
        t,
        switch_right,
        ty + title_h / 2,
        force_on && enabled,
        enabled,
    );
    app.push(
        ElemKind::Act(Action::AdvToggle(key)),
        switch_rect,
        enabled,
        true,
    );
    let (bw, _) = chip_size(c, t, badge_text);
    let bx = switch_right - px(44) - px(8) - bw;
    let _ = chip(
        c,
        t,
        bx,
        ty + (title_h - px(18)) / 2,
        badge_text,
        badge_kind,
    );

    ty += title_h + px(8);
    let tone = if !applicable {
        t.ink3
    } else if active || force_on {
        if force_on && !active {
            t.warn
        } else {
            t.ok
        }
    } else {
        t.ink2
    };
    c.text(x + pad, ty, status, tone, t.font_body, W_STRONG);
    ty += status_h + px(6);
    for ln in &detail_lines {
        c.text(x + pad, ty, ln, t.ink2, t.font_caption, W_BODY);
        ty += lh;
    }
    ty += px(10);
    let rec_h = rec_lines.len().max(1) as i32 * lh + px(20);
    let rr = rc(x + pad, ty, inner_w, rec_h);
    // 与 HTML 预览一致：推荐选择始终使用琥珀色高亮，不随开关变灰；随主题取 warn 令牌。
    c.round_rect(&rr, t.warn_soft, t.warn_line, t.radius_sm);
    c.text(
        rr.left + px(10),
        ty + px(10),
        "推荐选择",
        t.warn,
        t.font_caption,
        W_STRONG,
    );
    let mut ry = ty + px(10);
    for ln in &rec_lines {
        c.text(rr.left + px(72), ry, ln, t.ink2, t.font_caption, W_BODY);
        ry += lh;
    }
    ty += rec_h + px(4);
    if force_on {
        ty += px(4);
        let note_h = note_lines.len() as i32 * lh + px(16);
        let nr = rc(x + pad, ty, inner_w, note_h);
        c.round_rect(&nr, t.danger_soft, t.danger_line, t.radius_sm);
        let mut ny = ty + px(8);
        for ln in &note_lines {
            c.text(
                nr.left + px(10),
                ny,
                ln,
                t.danger,
                t.font_caption,
                W_BODY,
            );
            ny += lh;
        }
    }
    y + h + px(10)
}

pub(super) unsafe fn adv_page(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let px = |v: i32| t.px(v);
    if app.driver_snapshot.is_none() {
        app.refresh_driver_snapshot();
    }
    // 把快照移出 AppState 使用，避免每帧 clone 整份 DriverSnapshot（含驱动名列表）；函数末尾放回。
    let snap = app.driver_snapshot.take().unwrap_or_default();
    let _ = btn(
        app,
        c,
        t,
        0,
        px(4),
        "返回系统安装",
        BtnVariant::Ghost,
        true,
        Action::AdvCancel,
        true,
    );
    let bw = btn_w(c, t, "返回系统安装", true);
    c.text(
        bw + px(10),
        px(4) + (t.px(30) - c.measure("第 1 步 / 高级选项", t.font_caption, W_BODY).cy) / 2,
        "第 1 步 / 高级选项",
        t.ink3,
        t.font_caption,
        W_BODY,
    );
    let y0 = px(48);
    let title = "高级选项";
    c.text(0, y0, title, t.ink, t.font_title, W_TITLE);
    let th = c.measure(title, t.font_title, W_TITLE).cy;
    let tw = c.measure(title, t.font_title, W_TITLE).cx;
    let (_, beta_h) = chip_size(c, t, "Beta");
    let title_base = c.baseline_of(y0, t.font_title, W_TITLE);
    let _ = chip(c, t, tw + px(8), title_base - beta_h, "Beta", 4);
    let lede = "推荐值按目标镜像自动判断；改动只影响新系统。";
    let mut y = y0 + th + t.sp1;
    let lines = widgets::wrap_lines(
        c,
        lede,
        t.font_body,
        W_BODY,
        app.viewport.right - app.viewport.left - t.content_side * 2,
    );
    let lh = c.measure("汉", t.font_body, W_BODY).cy;
    for ln in &lines {
        c.text(0, y, ln, t.ink2, t.font_body, W_BODY);
        y += lh;
    }
    y += t.sp3;
    let (os_major, os_build, arch) = app.driver_target_version();
    let arch_label = if arch == "amd64" {
        "x64"
    } else {
        arch.as_str()
    };
    let os_label = if os_major == 6 {
        format!("安装镜像：Win7 {arch_label}")
    } else if os_major == 10 {
        if os_build >= 22000 {
            format!("安装镜像：Win11 {arch_label}")
        } else {
            format!("安装镜像：Win10 {arch_label}")
        }
    } else {
        "安装镜像：尚未选择".into()
    };
    let mut pill_x = chip(c, t, 0, y - px(2), &os_label, 0) + px(8);
    let (ver_text, ver_kind) = if snap.manifest_ok {
        (
            format!("随包驱动校验通过（{} 个文件）", snap.verified_files),
            1u8,
        )
    } else {
        ("随包驱动校验失败".to_string(), 3u8)
    };
    pill_x += chip(c, t, pill_x, y - px(2), &ver_text, ver_kind) + px(8);
    let changed = app.adv_changed_items(Some(&snap)).len();
    let ch_label = if changed > 0 {
        format!("已改 {changed} 项")
    } else {
        "全部使用推荐值".into()
    };
    let _ = chip(c, t, pill_x, y - px(2), &ch_label, 4);
    y += px(34);

    // 左侧分类
    let side_w = px(188);
    let gap = t.sp3;
    let pane_x = side_w + gap;
    let pane_w = w - pane_x;
    let mut sy = y;
    let subtitles = [
        "计算机名 / 账户 / 注册表",
        "桌面 / 安全 / 系统设置",
        "自动运行命令 / 自定义驱动",
        "硬件驱动 / 清空其他硬盘",
    ];
    let nav_title_h = c.measure("基础定制", t.font_body, W_STRONG).cy;
    let nav_sub_h = c.measure("安装前 / 账户 / 注册表", t.font_mini, W_BODY).cy;
    let nav_pad_v = px(9);
    let nav_gap = px(2);
    let nav_h = nav_pad_v * 2 + nav_title_h + nav_gap + nav_sub_h;
    for i in 0..4 {
        let h = nav_h;
        let r = rc(0, sy, side_w, h);
        let id = app.elems.len();
        let on = app.adv_cat == i;
        let hov = app.hover == Some(id);
        let fill = if on {
            t.accent_soft
        } else if hov {
            t.surface
        } else {
            t.card
        };
        let border = if on { t.accent_line } else { t.line };
        c.round_rect(&r, fill, border, t.radius_md);
        c.text(
            r.left + px(14),
            r.top + nav_pad_v,
            ADV_CATS[i],
            if on { t.accent } else { t.ink },
            t.font_body,
            W_STRONG,
        );
        c.text(
            r.left + px(14),
            r.top + nav_pad_v + nav_title_h + nav_gap,
            subtitles[i],
            t.ink3,
            t.font_mini,
            W_BODY,
        );
        app.push(ElemKind::Act(Action::AdvCat(i)), r, true, true);
        sy += h + px(8);
    }

    let mut py = y;
    match app.adv_cat {
        0 => {
            // 无人值守总开关：关闭时下方计算机名、用户名不可用。
            let unattended = app.adv_unattended;
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "无人值守",
                "开启后自动完成首次设置并进入桌面。",
                "",
                0,
                unattended,
                ADV_T_UNATTENDED,
                true,
            );

            // A1 计算机名
            let pad = px(14);
            let inner_w = pane_w - pad * 2;
            let title_h = c.measure("自定义计算机名", t.font_body, W_STRONG).cy;
            let desc = "最多 15 个字符，不能含特殊符号或全为数字。";
            let dlines = widgets::wrap_lines(c, desc, t.font_caption, W_BODY, inner_w);
            let lh = c.measure("国", t.font_caption, W_BODY).cy;
            let h = pad + title_h + px(4) + dlines.len() as i32 * lh + px(8) + px(30) + pad;
            c.sprite(SpriteId::Card, &rc(pane_x, py, pane_w, h));
            let mut cy = py + pad;
            let title_ink = if unattended { t.ink } else { t.ink3 };
            c.text(
                pane_x + pad,
                cy,
                "自定义计算机名",
                title_ink,
                t.font_body,
                W_STRONG,
            );
            let a1 = app.adv_a1.clone();
            let hint = if !unattended {
                "未开启无人值守"
            } else if a1.trim().is_empty() {
                "未设置"
            } else {
                "已设置"
            };
            let hw = c.measure(hint, t.font_caption, W_BODY).cx;
            c.text(
                pane_x + pane_w - pad - hw,
                cy + px(2),
                hint,
                t.ink3,
                t.font_caption,
                W_BODY,
            );
            cy += title_h + px(4);
            for ln in &dlines {
                c.text(
                    pane_x + pad,
                    cy,
                    ln,
                    if unattended { t.ink2 } else { t.ink3 },
                    t.font_caption,
                    W_BODY,
                );
                cy += lh;
            }
            cy += px(8);
            let _ = adv_draw_input_counter(
                app,
                c,
                t,
                pane_x + pad,
                cy,
                inner_w,
                &a1,
                "不修改",
                &format!("{} / 15", a1.chars().count()),
                ADV_F_A1,
                unattended,
            );
            py += h + px(10);

            // A2 自定义用户名（自动登录已并入无人值守，不再单独暴露）
            let user = app.adv_a2_user.clone();
            let pass = app.adv_a2_pw.clone();
            let f1h = px(30);
            let f2h = px(30);
            let desc2 = "填写后会自动创建对应的管理员账户。";
            let d2lines = widgets::wrap_lines(c, desc2, t.font_caption, W_BODY, inner_w);
            let h_total =
                pad + title_h + px(4) + d2lines.len() as i32 * lh + px(8) + f1h + px(8) + f2h + pad;
            c.sprite(SpriteId::Card, &rc(pane_x, py, pane_w, h_total));
            let mut cy = py + pad;
            c.text(
                pane_x + pad,
                cy,
                "自定义用户名",
                title_ink,
                t.font_body,
                W_STRONG,
            );
            let hint2 = if !unattended {
                "未开启无人值守"
            } else if user.trim().is_empty() {
                "使用 Administrator"
            } else {
                "已填写"
            };
            let hw2 = c.measure(hint2, t.font_caption, W_BODY).cx;
            c.text(
                pane_x + pane_w - pad - hw2,
                cy + px(2),
                hint2,
                t.ink3,
                t.font_caption,
                W_BODY,
            );
            cy += title_h + px(4);
            for ln in &d2lines {
                c.text(
                    pane_x + pad,
                    cy,
                    ln,
                    if unattended { t.ink2 } else { t.ink3 },
                    t.font_caption,
                    W_BODY,
                );
                cy += lh;
            }
            cy += px(8);
            cy = adv_draw_inline_input(
                app,
                c,
                t,
                pane_x + pad,
                cy,
                inner_w,
                "用户名",
                &user,
                "留空则使用 Administrator",
                ADV_F_A2USER,
                false,
                unattended,
            );
            cy += px(8);
            let _ = adv_draw_inline_input(
                app,
                c,
                t,
                pane_x + pad,
                cy,
                inner_w,
                "密码",
                &pass,
                "留空则无密码",
                ADV_F_A2PASS,
                true,
                unattended,
            );
            py += h_total + px(10);

            // A8 注册表文件
            let files: Vec<String> = app.adv_reg_files.clone();
            let btn_h = t.px(30);
            let list_h: i32 = if files.is_empty() {
                px(30)
            } else {
                files.len() as i32 * (px(26) + px(4))
            };
            let d3lines = widgets::wrap_lines(
                c,
                "安装时自动导入所选 .reg 文件，写入前会备份原注册表。",
                t.font_caption,
                W_BODY,
                inner_w,
            );
            let header_h = title_h.max(btn_h);
            let h3 = pad + header_h + px(6) + d3lines.len() as i32 * lh + px(10) + list_h + pad;
            c.sprite(SpriteId::Card, &rc(pane_x, py, pane_w, h3));
            let btn_label = "选择 .reg…";
            let bw = btn_w(c, t, btn_label, true);
            let btn_x = pane_x + pane_w - pad - bw;
            let status = if files.is_empty() {
                "未选择".to_string()
            } else {
                format!("{} 个文件", files.len())
            };
            let sw = c.measure(&status, t.font_caption, W_BODY).cx;
            let sh = c.measure(&status, t.font_caption, W_BODY).cy;
            c.text(
                btn_x - px(10) - sw,
                py + pad + (header_h - sh) / 2,
                &status,
                t.ink3,
                t.font_caption,
                W_BODY,
            );
            c.text(
                pane_x + pad,
                py + pad + (header_h - title_h) / 2,
                "导入注册表文件",
                t.ink,
                t.font_body,
                W_STRONG,
            );
            let _ = btn(
                app,
                c,
                t,
                btn_x,
                py + pad + (header_h - btn_h) / 2,
                btn_label,
                BtnVariant::Ghost,
                true,
                Action::AdvPickReg,
                true,
            );
            let mut cy = py + pad + header_h + px(6);
            for line in &d3lines {
                c.text(pane_x + pad, cy, line, t.ink2, t.font_caption, W_BODY);
                cy += lh;
            }
            cy += px(10);
            if files.is_empty() {
                let r = rc(pane_x + pad, cy, inner_w, px(30));
                c.round_rect(&r, t.bg, t.line, t.radius_sm);
                c.text(
                    pane_x + pad + px(10),
                    cy + (px(30) - lh) / 2,
                    "尚未选择 .reg 文件",
                    t.ink3,
                    t.font_caption,
                    W_BODY,
                );
            } else {
                for (i, f) in files.iter().enumerate() {
                    let r = rc(pane_x + pad, cy, inner_w, px(26));
                    c.round_rect(&r, t.bg, t.line, t.radius_sm);
                    let name = std::path::Path::new(f)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(f);
                    c.text_ellipsis(
                        &rc(r.left + px(8), r.top + px(6), inner_w - px(70), px(16)),
                        name,
                        t.ink,
                        t.font_caption,
                        W_BODY,
                        false,
                    );
                    let _ = btn(
                        app,
                        c,
                        t,
                        r.right - px(54),
                        r.top + px(1),
                        "移除",
                        BtnVariant::Ghost,
                        true,
                        Action::AdvRemoveReg(i),
                        true,
                    );
                    cy += px(26) + px(4);
                }
            }
            py += h3 + px(10);
        }
        1 => {
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "桌面显示「此电脑」图标",
                "新用户桌面直接显示「此电脑」。",
                "",
                0,
                app.adv_c15,
                ADV_T_C15,
                true,
            );
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "关闭用户账户控制（UAC）",
                "省去管理员确认弹窗。",
                "降低安全性",
                2,
                app.adv_e5,
                ADV_T_E5,
                true,
            );
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "关闭 BitLocker 自动加密",
                "阻止系统自动加密磁盘。",
                "",
                0,
                app.adv_e9,
                ADV_T_E9,
                true,
            );
            let win11 = app.is_win11_target();
            let skip_nro_enabled = win11 && !app.adv_unattended;
            let skip_nro_desc = if app.adv_unattended {
                "已开启无人值守，此项不可用（二选一）。"
            } else {
                "首次设置可跳过联网和微软账户。"
            };
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "跳过 Win11 联网账户要求",
                skip_nro_desc,
                "仅 Win11",
                4,
                app.adv_e10 && skip_nro_enabled,
                ADV_T_E10,
                skip_nro_enabled,
            );
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "跳过 Win11 硬件检查",
                "跳过 TPM、安全启动、内存和 CPU 限制。",
                "兼容性风险",
                2,
                app.adv_e11 && win11,
                ADV_T_E11,
                win11,
            );
        }
        2 => {
            py = adv_hook_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                1,
                "部署完成后运行命令（重启前）",
                "在新系统文件写入完成、重启前运行。",
            );
            py = adv_hook_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                2,
                "系统首次配置时运行命令",
                "系统安装完成、首次进入桌面前以 SYSTEM 权限运行。",
            );
            py = adv_hook_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                3,
                "首次进入桌面时运行命令",
                "首次登录桌面时以当前用户权限运行。",
            );
            // F5 自定义驱动（单卡片：目录、状态、操作与提醒合并）
            let pad = px(16);
            let inner_w = pane_w - pad * 2;
            let lh = c.measure("国", t.font_caption, W_BODY).cy;
            let file_lines: Vec<String> = snap
                .user_inf_names
                .iter()
                .take(4)
                .map(|s| format!("· {s}"))
                .collect();
            let status_text = if snap.user_inf_count > 0 {
                let src_label = if !snap.user_custom_dir.is_empty() {
                    if snap.user_default_count > 0 && snap.user_custom_count > 0 {
                        "（默认目录 + 自定义目录）"
                    } else if snap.user_custom_count > 0 {
                        "（自定义目录）"
                    } else {
                        "（默认目录）"
                    }
                } else {
                    "（默认目录）"
                };
                format!("已识别 {} 个驱动文件{}", snap.user_inf_count, src_label)
            } else if snap.user_custom_dir.is_empty() && snap.target_folder.is_empty() {
                "先选择要安装的系统镜像，才能确定读取哪个版本的驱动文件夹".to_string()
            } else {
                "这个文件夹里还没有驱动文件 · 放入后会自动识别".to_string()
            };
            let title_h = c.measure("我的自定义驱动", t.font_body, W_STRONG).cy;
            let status_h = c.measure(&status_text, t.font_caption, W_BODY).cy;
            let btn_h = t.px(30);
            let err_h = if snap.user_inf_error.is_some() { lh } else { 0 };
            let desc = if !snap.user_custom_dir.is_empty() {
                "同时读取默认目录和所选文件夹里的驱动。"
            } else if snap.target_folder.is_empty() {
                "默认目录按系统分 Win7 / Win10 / Win11。"
            } else {
                "把驱动放进当前文件夹，安装时会自动带进新系统。"
            };
            let desc_lines = widgets::wrap_lines(c, desc, t.font_caption, W_BODY, inner_w);
            let rem_pad = px(10);
            let rem_title = "提醒";
            let rem_title_h = c.measure(rem_title, t.font_caption, W_STRONG).cy;
            let rem_bullet = px(12);
            let rem_item_w = (inner_w - rem_pad * 2 - rem_bullet).max(px(80));
            let rem_items = [
                "Drivers\\Builtin 是软件自带驱动，请勿修改。",
                "默认目录 Drivers\\User 按系统分 Win7 / Win10 / Win11，只会读取对应安装系统版本。",
                "选择其他文件夹后会额外读取该文件夹，默认目录仍会一起读取。",
                "文件夹为空时不会启用，也不会报错。Windows 7 支持未签名驱动。",
            ];
            let rem_item_lines: Vec<Vec<String>> = rem_items
                .iter()
                .map(|s| widgets::wrap_lines(c, s, t.font_caption, W_BODY, rem_item_w))
                .collect();
            let rem_gap = px(4);
            let rem_text_h: i32 = rem_item_lines
                .iter()
                .map(|ls| ls.len() as i32 * lh)
                .sum::<i32>()
                + rem_gap * (rem_item_lines.len() as i32 - 1).max(0);
            let rem_h = rem_pad * 2 + rem_title_h + px(6) + rem_text_h;
            let extra_path_h = if snap.user_custom_dir.is_empty() {
                0
            } else {
                lh + px(6)
            };
            let box_h = pad
                + title_h
                + px(4)
                + desc_lines.len() as i32 * lh
                + px(8)
                + lh
                + px(6)
                + extra_path_h
                + file_lines.len() as i32 * (lh + px(3))
                + px(2)
                + status_h
                + err_h
                + px(12)
                + btn_h
                + px(12)
                + rem_h
                + pad;
            c.sprite(SpriteId::Card, &rc(pane_x, py, pane_w, box_h));
            let mut by = py + pad;
            c.text(
                pane_x + pad,
                by,
                "我的自定义驱动",
                t.ink,
                t.font_body,
                W_STRONG,
            );
            let has_custom = !snap.user_custom_dir.is_empty();
            let tag = if has_custom {
                "默认目录 + 自定义目录".to_string()
            } else if snap.target_folder.is_empty() {
                "默认目录 · 未选镜像".to_string()
            } else {
                format!("默认目录 · {}", snap.target_folder)
            };
            let (tw, _) = chip_size(c, t, &tag);
            chip(
                c,
                t,
                pane_x + pane_w - pad - tw,
                by - px(2),
                &tag,
                if has_custom { 2 } else { 4 },
            );
            by += title_h + px(4);
            for ln in &desc_lines {
                c.text(pane_x + pad, by, ln, t.ink2, t.font_caption, W_BODY);
                by += lh;
            }
            by += px(8);
            c.text_ellipsis(
                &rc(pane_x + pad, by, inner_w, lh),
                &format!("默认：{}", snap.user_dir),
                t.ink2,
                t.font_caption,
                W_BODY,
                true,
            );
            by += lh + px(6);
            if has_custom {
                c.text_ellipsis(
                    &rc(pane_x + pad, by, inner_w, lh),
                    &format!("自定义：{}", snap.user_custom_dir),
                    t.ink2,
                    t.font_caption,
                    W_BODY,
                    true,
                );
                by += lh + px(6);
            }
            for fl in &file_lines {
                c.text_ellipsis(
                    &rc(pane_x + pad, by, inner_w, lh),
                    fl,
                    t.ink3,
                    t.font_caption,
                    W_BODY,
                    false,
                );
                by += lh + px(3);
            }
            by += px(2);
            let tone = if snap.user_inf_count > 0 {
                t.ok
            } else {
                t.ink3
            };
            c.text(pane_x + pad, by, &status_text, tone, t.font_caption, W_BODY);
            by += status_h;
            if let Some(e) = &snap.user_inf_error {
                c.text(pane_x + pad, by, e, t.danger, t.font_mini, W_BODY);
                by += err_h;
            }
            by += px(12);
            let mut bx = pane_x + pad;
            bx += btn(
                app,
                c,
                t,
                bx,
                by,
                "打开文件夹",
                BtnVariant::Ghost,
                true,
                Action::AdvDriverOpenDir,
                true,
            ) + px(8);
            bx += btn(
                app,
                c,
                t,
                bx,
                by,
                "重新扫描",
                BtnVariant::Ghost,
                true,
                Action::AdvDriverRescan,
                true,
            ) + px(8);
            bx += btn(
                app,
                c,
                t,
                bx,
                by,
                "选择其他文件夹…",
                BtnVariant::Ghost,
                true,
                Action::AdvDriverPickDir,
                true,
            ) + px(8);
            if !snap.user_is_default {
                let _ = btn(
                    app,
                    c,
                    t,
                    bx,
                    by,
                    "清除自定义",
                    BtnVariant::Soft,
                    true,
                    Action::AdvDriverDefault,
                    true,
                );
            }
            by += btn_h + px(12);
            c.round_rect(
                &rc(pane_x + pad, by, inner_w, rem_h),
                t.accent_soft,
                t.accent_line,
                t.radius_md,
            );
            let mut ry = by + rem_pad;
            c.text(
                pane_x + pad + rem_pad,
                ry,
                rem_title,
                t.accent,
                t.font_caption,
                W_STRONG,
            );
            ry += rem_title_h + px(6);
            let rem_text_x = pane_x + pad + rem_pad + rem_bullet;
            for (i, lines) in rem_item_lines.iter().enumerate() {
                c.round_rect(
                    &rc(
                        pane_x + pad + rem_pad + px(4),
                        ry + (lh - px(4)) / 2,
                        px(4),
                        px(4),
                    ),
                    t.accent,
                    t.accent,
                    px(2),
                );
                for ln in lines {
                    c.text(rem_text_x, ry, ln, t.ink2, t.font_caption, W_BODY);
                    ry += lh;
                }
                if i + 1 < rem_item_lines.len() {
                    ry += rem_gap;
                }
            }
            py += box_h + px(10);
        }
        _ => {
            let (major, arch) = app.driver_target_info();
            let win7_x64 = major == 6 && arch.eq_ignore_ascii_case("amd64");
            py = adv_force_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "Win7：NVMe 补丁驱动",
                &snap.nvme.text,
                &snap.nvme.detail,
                snap.nvme.active,
                snap.nvme.applicable,
                app.adv_force_nvme && win7_x64,
                ADV_T_FORCE_NVME,
                win7_x64,
                "安装 KB2990941 + KB3087873 补丁，让 Win7 x64 识别 NVMe 硬盘",
                "目标盘不是原生 NVMe 也会安装补丁，校验失败会在格式化前停止。",
            );
            py = adv_force_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "Win7：USB3 驱动",
                &snap.usb3.text,
                &snap.usb3.detail,
                snap.usb3.active,
                snap.usb3.applicable,
                app.adv_force_usb3 && win7_x64,
                ADV_T_FORCE_USB3,
                win7_x64,
                "注入全部 13 个随包 USB3 驱动，避免键鼠、U 盘失灵",
                "一次注入全部 13 个随包 USB3 驱动包，不再按硬件 ID 匹配。",
            );
            py = adv_force_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "磁盘控制器驱动",
                &snap.storage.text,
                &snap.storage.detail,
                snap.storage.active,
                snap.storage.applicable,
                app.adv_force_storage,
                ADV_T_FORCE_STORAGE,
                true,
                "自动匹配 Intel VMD 控制器，避免找不到硬盘",
                "安装时把两个 Intel VMD 驱动包都注入新系统，确保进系统后能识别硬盘。",
            );
            let g9_ok = app.g9_available();
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "安装后清空其他硬盘",
                if g9_ok {
                    "安装后清空目标盘以外的硬盘，自动排除安装盘、存储盘、可移动盘和系统盘。"
                } else {
                    "当前没有可清空的其他硬盘（已排除目标盘、安装盘、存储盘和可移动盘）。"
                },
                if g9_ok {
                    "不可恢复"
                } else {
                    "无其他磁盘"
                },
                if g9_ok { 3 } else { 0 },
                app.adv_g9 && g9_ok,
                ADV_T_G9,
                g9_ok,
            );
            if app.adv_g9 && g9_ok {
                let r = rc(pane_x, py, pane_w, px(52));
                c.round_rect(&r, t.danger_soft, t.danger_line, t.radius_md);
                let chk_x = pane_x + px(14);
                let cy = py + px(16);
                widgets::checkbox(c, t, chk_x, cy, app.adv_g9_ok, true);
                c.text(
                    chk_x + px(25),
                    py + px(8),
                    "我已了解：保存并部署后，目标盘以外的其他硬盘会被清空",
                    t.danger,
                    t.font_caption,
                    W_STRONG,
                );
                c.text(
                    chk_x + px(25),
                    py + px(26),
                    "未勾选时无法保存；清空操作不可恢复，请确认已备份重要数据。",
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                );
                app.push(ElemKind::Act(Action::AdvToggle(ADV_T_G9OK)), r, true, true);
                py += px(52) + px(10);
            }
            // PE 修复箱（仅桌面模式启用；WinPE 直接部署模式不开放）
            let rescue_desktop = app.ctx == Ctx::Desktop;
            let rescue_desc = if rescue_desktop {
                "PE 内附加操作：把 PE 负载写入目标盘并注册救援入口；bcdboot 重建引导后以最终校验为准，未生效会清理并记录。"
            } else {
                "仅桌面模式可用：在 Windows 桌面发起重装时可用；当前为 WinPE 直接部署模式，此项不可用。"
            };
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "注入 PE 修复箱",
                rescue_desc,
                if rescue_desktop { "仅桌面" } else { "WinPE 不可用" },
                4,
                rescue_desktop && app.adv_pe_rescue,
                ADV_T_PE_RESCUE,
                rescue_desktop,
            );
            // 单 C 盘方案②完全由软件在部署准备阶段按当前磁盘自动判断，不在界面上暴露任何条目。
            // 全盘清理软件护航（显式确认不可恢复）
            let fw_ok = app.full_wipe_available();
            let fw_desc = if fw_ok {
                "不可恢复：清空其他磁盘/数据分区，其他数据无法恢复。"
            } else {
                "不可恢复：当前无清理目标，原因与风险见下方红色卡片。"
            };
            py = adv_toggle_card(
                app,
                c,
                t,
                pane_x,
                py,
                pane_w,
                "全盘清理软件护航",
                fw_desc,
                if fw_ok { "不可恢复" } else { "无清理目标" },
                if fw_ok { 3 } else { 0 },
                app.adv_full_wipe && fw_ok,
                ADV_T_FULL_WIPE,
                fw_ok,
            );
            if !fw_ok {
                let pad = px(12);
                let inner_w = (pane_w - pad * 2).max(px(80));
                let lh = c.measure("国", t.font_caption, W_BODY).cy;
                let mini_lh = c.measure("国", t.font_mini, W_BODY).cy;
                let title = "跳过原因与风险";
                let title_h = c.measure(title, t.font_caption, W_STRONG).cy;
                let reasons = app.full_wipe_skip_reasons();
                let mut reason_lines = Vec::new();
                if reasons.is_empty() {
                    reason_lines.extend(widgets::wrap_lines(
                        c,
                        "没有可清理的其他磁盘或 Windows 数据分区。",
                        t.font_caption,
                        W_BODY,
                        inner_w,
                    ));
                } else {
                    for rs in &reasons {
                        reason_lines.extend(widgets::wrap_lines(
                            c,
                            &format!("• {rs}"),
                            t.font_caption,
                            W_BODY,
                            inner_w,
                        ));
                    }
                }
                let risk = "风险：全盘清理不可恢复；清盘后只从 C 盘拷回软件本体，其余数据不会恢复。";
                let risk_lines =
                    widgets::wrap_lines(c, risk, t.font_mini, W_BODY, inner_w);
                let block_h = pad
                    + title_h
                    + px(4)
                    + reason_lines.len() as i32 * lh
                    + px(6)
                    + risk_lines.len() as i32 * mini_lh
                    + pad;
                let r = rc(pane_x, py, pane_w, block_h);
                c.round_rect(&r, t.danger_soft, t.danger_line, t.radius_md);
                c.text(pane_x + pad, py + pad, title, t.danger, t.font_caption, W_STRONG);
                let mut ty = py + pad + title_h + px(4);
                for ln in &reason_lines {
                    c.text(pane_x + pad, ty, ln, t.ink2, t.font_caption, W_BODY);
                    ty += lh;
                }
                ty += px(6);
                for ln in &risk_lines {
                    c.text(pane_x + pad, ty, ln, t.danger, t.font_mini, W_BODY);
                    ty += mini_lh;
                }
                py += block_h + px(10);
            }
            if app.adv_full_wipe && fw_ok {
                let candidates = app.full_wipe_candidates();
                let cands: Vec<String> = candidates
                    .iter()
                    .map(|(idx, model, id)| format!("将清理：磁盘 {idx} · {model} · {id}"))
                    .collect();
                let pad = px(12);
                let chk_gap = px(25);
                let text_x = pane_x + pad + chk_gap;
                let inner_w2 = (pane_w - pad * 2 - chk_gap).max(px(80));
                let lh = c.measure("国", t.font_caption, W_BODY).cy;
                let mini_lh = c.measure("国", t.font_mini, W_BODY).cy;
                let title_text =
                    "我已确认：清空以下磁盘与数据分区，并先从 C 护航软件（清盘后拷回）";
                let title_h = c.measure(title_text, t.font_caption, W_STRONG).cy;
                let cand_lines: Vec<String> = cands
                    .iter()
                    .flat_map(|s| widgets::wrap_lines(c, s, t.font_caption, W_BODY, inner_w2))
                    .collect();
                let note = "不可恢复：清空后仅从 C 盘拷回软件本体，其他数据不会恢复；未勾选无法保存。";
                let note_lines =
                    widgets::wrap_lines(c, note, t.font_mini, W_BODY, inner_w2);
                let block_h = pad
                    + title_h
                    + px(4)
                    + cand_lines.len() as i32 * lh
                    + px(4)
                    + note_lines.len() as i32 * mini_lh
                    + pad;
                let r = rc(pane_x, py, pane_w, block_h);
                c.round_rect(&r, t.danger_soft, t.danger_line, t.radius_md);
                let chk_x = pane_x + pad;
                let chk_y = py + pad;
                widgets::checkbox(c, t, chk_x, chk_y, app.adv_full_wipe_ok, true);
                let mut ty = py + pad;
                c.text(text_x, ty, title_text, t.danger, t.font_caption, W_STRONG);
                ty += title_h + px(4);
                for ln in &cand_lines {
                    c.text(text_x, ty, ln, t.ink2, t.font_caption, W_BODY);
                    ty += lh;
                }
                ty += px(4);
                for ln in &note_lines {
                    c.text(text_x, ty, ln, t.danger, t.font_mini, W_BODY);
                    ty += mini_lh;
                }
                app.push(
                    ElemKind::Act(Action::AdvToggle(ADV_T_FULL_WIPE_OK)),
                    r,
                    true,
                    true,
                );
                py += block_h + px(10);
            }
            let _ = btn(
                app,
                c,
                t,
                pane_x,
                py,
                "重新扫描 / 校验驱动",
                BtnVariant::Ghost,
                true,
                Action::AdvDriverRescan,
                false,
            );
            py += t.btn_h + px(8);
        }
    }
    let result = y.max(sy).max(py);
    app.driver_snapshot = Some(snap);
    result
}

/// 高级选项「保存并返回」确认弹窗：完整展示本次改动，标题与底部按钮固定，
/// 改动项过多时只滚动中间清单区域。由顶层绘制调用，覆盖标题栏以下区域。
pub(crate) unsafe fn adv_confirm_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    if !app.adv_confirm || !app.adv_open {
        return;
    }
    let items = app.adv_changed_items(app.driver_snapshot.as_ref());
    if items.is_empty() {
        // 状态已回到无改动（例如外部重置）：关闭空弹窗，下次点保存即可直接返回。
        app.clear_adv_confirm();
        return;
    }

    let px = |v: i32| t.px(v);
    c.fill_alpha(area, 0x0B0D12, 54);

    let n = items.len();
    let area_w = area.right - area.left;
    let area_h = area.bottom - area.top;
    let card_w = px(520).min((area_w - px(36)).max(px(320)));
    let pad_top = px(18);
    let pad_x = px(18);
    let pad_bottom = px(16);
    let inner_w = card_w - pad_x * 2;
    let border = px(1).max(1);

    // ---- 标题区（固定）----
    let badge_sz = px(28);
    let badge_gap = px(11);
    let head_text_w = (inner_w - badge_sz - badge_gap).max(0);
    let title_size = t.font_strong;
    let title = "确认本次改动";
    let title_h = c.measure(title, title_size, W_TITLE).cy;
    let body = format!("保存后以下 {n} 项将应用到新系统，仍可在第 4 步最终确认中核对。");
    let body_size = t.font_caption;
    let body_lines = widgets::wrap_lines(c, &body, body_size, W_BODY, head_text_w);
    let body_lh = c.measure("汉", body_size, W_BODY).cy;
    let body_h = body_lines.len() as i32 * body_lh;
    let head_text_h = title_h + px(3) + body_h;
    let head_h = badge_sz.max(head_text_h);
    let gap_list = px(14);

    // ---- 底部区（固定）----
    let note = "改动较多时可在列表内滚动查看；「返回修改」会保留当前编辑。";
    let note_size = t.font_mini;
    let note_lines = widgets::wrap_lines(c, note, note_size, W_BODY, inner_w);
    let note_lh = c.measure("汉", note_size, W_BODY).cy;
    let note_h = note_lines.len() as i32 * note_lh;
    let gap_note = px(9);
    let gap_foot = px(14);
    let rule_h = px(1).max(1);
    let gap_btn = px(12);
    let btn_h = t.btn_h;
    let foot_h = rule_h + gap_btn + btn_h;
    let fixed_h = pad_top + head_h + gap_list + gap_note + note_h + gap_foot + foot_h + pad_bottom;

    // ---- 清单区（可滚动）----
    let row_h = px(34);
    let rows_h = n as i32 * row_h;
    let list_max_h = (area_h - px(36) - fixed_h).max(row_h + border * 2);
    let list_h = (rows_h + border * 2).min(list_max_h);
    let view_h = (list_h - border * 2).max(0);
    let max_scroll = (rows_h - view_h).max(0);
    let scroll = app.adv_confirm_scroll.clamp(0, max_scroll);
    app.adv_confirm_scroll = scroll;
    app.adv_confirm_max = max_scroll;

    let card_h = fixed_h + list_h;
    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);

    // 全屏遮罩吞掉下层点击；弹窗按钮最后登记，保持最高命中优先级。
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);

    // 标题区
    let badge = rc(card.left + pad_x, card.top + pad_top, badge_sz, badge_sz);
    c.round_rect(&badge, t.accent_soft, t.accent_line, badge_sz / 2);
    let isz = c.measure("i", t.font_strong, W_STRONG);
    c.text(
        badge.left + (badge_sz - isz.cx) / 2,
        badge.top + (badge_sz - isz.cy) / 2,
        "i",
        t.accent,
        t.font_strong,
        W_STRONG,
    );
    let tx = badge.right + badge_gap;
    c.text(tx, card.top + pad_top, title, t.ink, title_size, W_TITLE);
    let mut by = card.top + pad_top + title_h + px(3);
    for line in &body_lines {
        c.text(tx, by, line, t.ink2, body_size, W_BODY);
        by += body_lh;
    }

    // 清单容器
    let list_top = card.top + pad_top + head_h + gap_list;
    let list_rect = rc(card.left + pad_x, list_top, inner_w, list_h);
    c.round_rect(&list_rect, t.surface, t.line, t.radius_md);

    let view = rc(
        list_rect.left + border,
        list_rect.top + border,
        (inner_w - border * 2).max(0),
        view_h.max(0),
    );
    let row_pad_l = px(12);
    let row_pad_r = if max_scroll > 0 { px(15) } else { px(12) };
    let dot_sz = px(15);
    let row_lh = c.measure("国", t.font_caption, W_BODY).cy;
    let row_inner_right = view.right - row_pad_r;

    if view.bottom > view.top && view.right > view.left {
        let clip = c.clip(&view);
        for (i, (label, val)) in items.iter().enumerate() {
            let row_top = view.top - scroll + i as i32 * row_h;
            if row_top + row_h <= view.top {
                continue;
            }
            if row_top >= view.bottom {
                break;
            }
            if i > 0 {
                c.fill(
                    &rc(view.left, row_top, view.right - view.left, px(1).max(1)),
                    t.line,
                );
            }
            let dot_x = view.left + row_pad_l;
            let dot_y = row_top + (row_h - dot_sz) / 2;
            let dot = rc(dot_x, dot_y, dot_sz, dot_sz);
            c.round_rect(&dot, t.ok_soft, t.ok_line, dot_sz / 2);
            let check_sz = px(11);
            icons::state_icon(
                c,
                StateIcon::Check,
                dot.left + (dot_sz - check_sz) / 2,
                dot.top + (dot_sz - check_sz) / 2,
                check_sz,
                t.ok,
            );

            let label_x = dot.right + px(8);
            let gap_v = px(14);
            let avail = (row_inner_right - label_x).max(0);
            let label_w = c.measure(label, t.font_caption, W_BODY).cx;
            let val_w = c.measure(val, t.font_caption, W_STRONG).cx;
            let ty = row_top + (row_h - row_lh) / 2;
            if label_w + gap_v + val_w <= avail {
                c.text(label_x, ty, label, t.ink2, t.font_caption, W_BODY);
                c.text(
                    row_inner_right - val_w,
                    ty,
                    val,
                    t.ink,
                    t.font_caption,
                    W_STRONG,
                );
            } else {
                let val_max = ((avail * 45) / 100).min(val_w).max(px(64)).min(avail);
                let label_max = (avail - gap_v - val_max).max(0);
                if label_max > 0 {
                    c.text_ellipsis(
                        &rc(label_x, ty, label_max, row_lh),
                        label,
                        t.ink2,
                        t.font_caption,
                        W_BODY,
                        false,
                    );
                }
                if val_w <= val_max {
                    c.text(
                        row_inner_right - val_w,
                        ty,
                        val,
                        t.ink,
                        t.font_caption,
                        W_STRONG,
                    );
                } else {
                    let vx = (row_inner_right - val_max).max(label_x);
                    c.text_ellipsis(
                        &rc(vx, ty, row_inner_right - vx, row_lh),
                        val,
                        t.ink,
                        t.font_caption,
                        W_STRONG,
                        false,
                    );
                }
            }
        }
        c.restore_clip(clip);
    }

    // 清单内滚动条：仅内容超高时显示。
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

    // 说明文字
    let mut ny = list_top + list_h + gap_note;
    for line in &note_lines {
        c.text(card.left + pad_x, ny, line, t.ink3, note_size, W_BODY);
        ny += note_lh;
    }

    // 底部固定区
    let btn_y = card.bottom - pad_bottom - btn_h;
    let rule_y = btn_y - gap_btn - rule_h;
    c.fill(&rc(card.left + pad_x, rule_y, inner_w, rule_h), t.line);
    let hint = format!("共 {n} 项改动");
    let hint_h = c.measure(&hint, t.font_mini, W_BODY).cy;
    c.text(
        card.left + pad_x,
        btn_y + (btn_h - hint_h) / 2,
        &hint,
        t.ink3,
        t.font_mini,
        W_BODY,
    );

    let accept_label = "确认保存";
    let back_label = "返回修改";
    let accept_w = btn_w(c, t, accept_label, false);
    let accept_rect = rc(card.right - pad_x - accept_w, btn_y, accept_w, btn_h);
    let back_w = btn_w(c, t, back_label, false);
    let back_rect = rc(accept_rect.left - px(10) - back_w, btn_y, back_w, btn_h);

    let bid = app.elems.len();
    widgets::button(
        c,
        t,
        &back_rect,
        back_label,
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(bid),
            pressed: app.pressed == Some(bid),
            enabled: true,
        },
    );
    app.push(
        ElemKind::Act(Action::AdvConfirmBack),
        back_rect,
        true,
        false,
    );

    let aid = app.elems.len();
    widgets::button(
        c,
        t,
        &accept_rect,
        accept_label,
        BtnVariant::Primary,
        BtnState {
            hovered: app.hover == Some(aid),
            pressed: app.pressed == Some(aid),
            enabled: true,
        },
    );
    app.push(
        ElemKind::Act(Action::AdvConfirmSave),
        accept_rect,
        true,
        false,
    );
}
