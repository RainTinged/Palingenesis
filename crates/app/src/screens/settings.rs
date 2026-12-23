//! 设置页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责设置页布局与命中区；偏好/状态仍来自 AppState。

use super::*;

// ============ 设置 ============

/// 设置行底板：卡片 + 标题；返回说明文字的顶边 y。
fn set_row(c: &Canvas, t: &Theme, y: i32, w: i32, row_h: i32, pad: i32, title: &str) -> i32 {
    c.sprite(SpriteId::Card, &rc(0, y, w, row_h));
    // 以「标题 + 副标题行盒」整块垂直居中，避免顶部留白明显大于底部。
    let title_h = c.measure(title, t.font_body, W_STRONG).cy;
    let title_gap = pxv(t, 2);
    let sub_h = pxv(t, 20);
    let top = ((row_h - title_h - title_gap - sub_h) / 2).max(0);
    c.text(pad, y + top, title, t.ink, t.font_body, W_STRONG);
    y + top + title_h + title_gap
}

/// 设置行说明：单行省略；给右侧控件留位后剩余过窄则不画。
fn set_sub(c: &Canvas, t: &Theme, x: i32, y: i32, w: i32, text: &str) {
    if w < pxv(t, 40) {
        return;
    }
    c.text_ellipsis(
        &rc(x, y, w, pxv(t, 20)),
        text,
        t.ink2,
        t.font_mini,
        W_BODY,
        false,
    );
}

/// 路径中间省略：等宽字按字宽估算，保留头尾；估算落空时回退逐字收缩。
fn elide_middle(c: &Canvas, s: &str, size: i32, weight: i32, max_w: i32) -> String {
    if c.measure_mono(s, size, weight).cx <= max_w {
        return s.to_string();
    }
    let ch: Vec<char> = s.chars().collect();
    let adv = c.measure_mono("M", size, weight).cx.max(1);
    let n = (max_w / adv).max(5) as usize;
    if ch.len() <= n {
        return s.to_string();
    }
    let keep = n - 1;
    let mut head = (keep * 55 / 100).max(1);
    loop {
        let tail = keep.saturating_sub(head).max(1);
        let mut out: String = ch[..head].iter().collect();
        out.push('…');
        out.extend(ch[ch.len() - tail..].iter());
        if head <= 1 || c.measure_mono(&out, size, weight).cx <= max_w {
            return out;
        }
        head -= 1;
    }
}

/// 下载连接数步进器：三联控件（− / 值 / ＋），右侧对齐；返回总宽。
unsafe fn stepper(app: &mut AppState, c: &Canvas, t: &Theme, right: i32, y: i32, val: u32) -> i32 {
    let cell = pxv(t, 28);
    let numw = pxv(t, 36);
    let total = cell * 2 + numw;
    let x = right - total;
    let ctrl = rc(x, y, total, t.btn_h);
    c.round_rect(&ctrl, t.card, t.line_strong, t.radius_md);
    c.fill(&rc(x + cell, y + 1, 1, t.btn_h - 2), t.line);
    c.fill(&rc(x + cell + numw, y + 1, 1, t.btn_h - 2), t.line);

    let lr = rc(x, y, cell, t.btn_h);
    let lon = app.hover == Some(app.elems.len()) && val > 1;
    let lc = if lon {
        t.accent
    } else if val > 1 {
        t.ink
    } else {
        t.ink3
    };
    c.text_center(&lr, "−", lc, t.font_body, W_BODY);
    app.push(ElemKind::StepBtn(-1, ctrl), lr, val > 1, true);

    let num = val.to_string();
    c.text_center(
        &rc(x + cell, y, numw, t.btn_h),
        &num,
        t.ink,
        t.font_caption,
        W_STRONG,
    );

    let rr = rc(x + cell + numw, y, cell, t.btn_h);
    let ron = app.hover == Some(app.elems.len()) && val < 16;
    let rc2 = if ron {
        t.accent
    } else if val < 16 {
        t.ink
    } else {
        t.ink3
    };
    c.text_center(&rr, "+", rc2, t.font_body, W_BODY);
    app.push(ElemKind::StepBtn(1, ctrl), rr, val < 16, true);
    total
}

/// 设置页「路径 + 更改」行（下载位置 / 镜像扫描目录共用）：返回本行占用的高度。
unsafe fn path_set_row(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    pad: i32,
    y: i32,
    row_h: i32,
    pv: i32,
    ctrl_gap: i32,
    title: &str,
    sub: &str,
    value: &str,
    action: Action,
) {
    let bw = btn_w(c, t, "更改", false);
    let gap2 = pxv(t, 8);
    // 固定宽度：保证各路径行的输入框左右边缘互相对齐
    let pw = (w * 46 / 100).clamp(pxv(t, 240), pxv(t, 400));
    let sy = set_row(c, t, y, w, row_h, pad, title);
    set_sub(c, t, pad, sy, w - pad * 2 - pw - bw - gap2 - ctrl_gap, sub);
    let bx = w - pad - bw;
    let f = rc(bx - gap2 - pw, y + pv, pw, t.btn_h);
    c.round_rect(&f, t.card, t.line_strong, t.radius_md);
    let shown = elide_middle(c, value, t.font_mini, W_BODY, pw - pxv(t, 18));
    let sc = c.measure_mono(&shown, t.font_mini, W_BODY);
    c.mono_text(
        f.left + pxv(t, 9),
        y + pv + (t.btn_h - sc.cy) / 2,
        &shown,
        t.ink,
        t.font_mini,
        W_BODY,
    );
    btn(
        app,
        c,
        t,
        bx,
        y + pv,
        "更改",
        BtnVariant::Ghost,
        true,
        action,
        false,
    );
}

pub(super) unsafe fn settings(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let mut y = head(app, c, t, w, 0, "设置", PAGES[PAGE_SETTINGS].1);
    let row_h = pxv(t, 58);
    let pad = pxv(t, 16);
    let right = w - pad;
    let gap = pxv(t, 5);
    let ctrl_gap = pxv(t, 20);
    let pv = (row_h - t.btn_h) / 2;

    // ---- 外观 ----
    y += t.sp3;
    y += widgets::section(c, t, 0, y, w, "外观", false);

    // 界面语言
    {
        let dw = dd_w(c, t, DD_SET_LANG).max(pxv(t, 176));
        let sy = set_row(c, t, y, w, row_h, pad, "界面语言");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - dw - ctrl_gap,
            "当前版本仅支持简体中文",
        );
        dropdown_right(app, c, t, right, y + pv, DD_SET_LANG, pxv(t, 176));
        y += row_h + gap;
    }

    // 主题模式（跟随系统时跟随 Windows 浅色/深色与强调色）
    {
        let dw = dd_w(c, t, DD_SET_THEME).max(pxv(t, 176));
        let sy = set_row(c, t, y, w, row_h, pad, "主题模式");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - dw - ctrl_gap,
            "跟随系统时随 Windows 深浅色与强调色自动切换",
        );
        dropdown_right(app, c, t, right, y + pv, DD_SET_THEME, pxv(t, 176));
        y += row_h + gap;
    }

    // ---- 系统安装 ----
    y += t.sp3;
    y += widgets::section(c, t, 0, y, w, "系统安装", false);

    // 注册表备份位置（默认跟存储分区走，重装格式化目标盘不会丢）
    {
        let v = app.reg_backup_preview_dir();
        path_set_row(
            app,
            c,
            t,
            w,
            pad,
            y,
            row_h,
            pv,
            ctrl_gap,
            "注册表备份位置",
            "安装时备份原注册表，默认随存储分区保存",
            &v,
            Action::PickRegBackupDir,
        );
        y += row_h + gap;
    }

    // ---- 下载与维护 ----
    y += t.sp3;
    y += widgets::section(c, t, 0, y, w, "下载与维护", false);

    // 默认下载位置（真实路径 + 更改按钮）
    {
        let v = app.dl_save_dir.clone();
        path_set_row(
            app,
            c,
            t,
            w,
            pad,
            y,
            row_h,
            pv,
            ctrl_gap,
            "默认下载位置",
            "默认保存到软件目录 \\ISO\\，可随时更改",
            &v,
            Action::PickSaveDir,
        );
        y += row_h + gap;
    }

    // 镜像扫描目录（自动识别 / 重扫的根目录）
    {
        let v = app.scan_root.clone();
        path_set_row(
            app,
            c,
            t,
            w,
            pad,
            y,
            row_h,
            pv,
            ctrl_gap,
            "镜像扫描目录",
            "默认跟随软件目录 \\ISO\\；手动更改后固定为该目录",
            &v,
            Action::PickScanDir,
        );
        y += row_h + gap;
    }

    // 下载连接数（aria2 单服务器上限 16）
    {
        let st_w = pxv(t, 92);
        let sy = set_row(c, t, y, w, row_h, pad, "下载连接数");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - st_w - ctrl_gap,
            "同时连接服务器下载的分片数；默认 8，aria2 单服务器上限 16（过高易被限速）",
        );
        stepper(app, c, t, right, y + pv, app.dl_conn);
        y += row_h + gap;
    }

    // 日志级别
    {
        let dw = dd_w(c, t, DD_SET_LOG).max(pxv(t, 176));
        let sy = set_row(c, t, y, w, row_h, pad, "日志级别");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - dw - ctrl_gap,
            "部署日志的详细程度",
        );
        dropdown_right(app, c, t, right, y + pv, DD_SET_LOG, pxv(t, 176));
        y += row_h + gap;
    }

    // 恢复默认设置：同样做成设置行卡片；只重置偏好，不动下载队列和已下载文件。
    {
        let def_dir = format!("{}\\ISO\\", app.exe_dir.trim_end_matches('\\'));
        let rb = app.reg_backup_dir.trim();
        let rb_dirty = !rb.is_empty() && !rb.eq_ignore_ascii_case(&app.reg_backup_default_dir());
        let dirty = app.dl_conn != 8
            || app.dl_save_dir != def_dir
            || app.scan_root != palingenesis_core::images::default_root()
            || rb_dirty
            || app.dd_sel[DD_SET_LANG as usize] != 0
            || app.dd_sel[DD_SET_LOG as usize] != 0
            || app.dd_sel[DD_SET_UPDATE_SOURCE as usize] != 0
            || app.dd_sel[DD_SET_UPDATE as usize] != 1
            || app.dd_sel[DD_SET_THEME as usize] != 0;
        let title = "恢复默认设置";
        let sub = "将偏好恢复为默认值，不会删除下载队列和已下载文件";
        let sy = set_row(c, t, y, w, row_h, pad, title);
        if dirty {
            let bw = btn_w(c, t, "恢复默认设置", false);
            set_sub(c, t, pad, sy, w - pad * 2 - bw - ctrl_gap, sub);
            btn(
                app,
                c,
                t,
                right - bw,
                y + pv,
                "恢复默认设置",
                BtnVariant::Ghost,
                true,
                Action::ResetSettings,
                false,
            );
        } else {
            let status = "当前均为默认值";
            let sw = c.measure(status, t.font_mini, W_BODY).cx;
            let sh = c.measure(status, t.font_mini, W_BODY).cy;
            set_sub(c, t, pad, sy, w - pad * 2 - sw - ctrl_gap, sub);
            c.text(
                right - sw,
                y + (row_h - sh) / 2,
                status,
                t.ink3,
                t.font_mini,
                W_BODY,
            );
        }
        y += row_h + gap;
    }

    // ---- 软件更新 ----
    y += t.sp3;
    y += widgets::section(c, t, 0, y, w, "软件更新", false);

    // 更新通道（来源）：GitHub 已接入；Gitee 目前仅占位待接入
    let source = crate::platform::update::UpdateSource::from_dd_index(
        app.dd_sel[DD_SET_UPDATE_SOURCE as usize],
    );
    {
        let dw = dd_w(c, t, DD_SET_UPDATE_SOURCE).max(pxv(t, 176));
        let sy = set_row(c, t, y, w, row_h, pad, "更新通道");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - dw - ctrl_gap,
            source.description(),
        );
        dropdown_right(app, c, t, right, y + pv, DD_SET_UPDATE_SOURCE, pxv(t, 176));
        y += row_h + gap;
    }

    // 版本通道（独立于更新通道，只决定 Release 筛选规则）
    {
        let channel = crate::platform::update::UpdateChannel::from_dd_index(
            app.dd_sel[DD_SET_UPDATE as usize],
        );
        let dw = dd_w(c, t, DD_SET_UPDATE).max(pxv(t, 176));
        let sy = set_row(c, t, y, w, row_h, pad, "版本通道");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - dw - ctrl_gap,
            if source.is_available() {
                channel.description()
            } else {
                "Gitee 更新通道尚未接入，版本通道暂不生效"
            },
        );
        dropdown_right(app, c, t, right, y + pv, DD_SET_UPDATE, pxv(t, 176));
        y += row_h + gap;
    }

    // 检查更新
    {
        let bw = btn_w(c, t, "检查更新", false);
        let ver = crate::APP_VERSION_TAG;
        let vw = c.measure_mono(ver, t.font_mini, W_BODY).cx;
        let sy = set_row(c, t, y, w, row_h, pad, "检查更新");
        set_sub(
            c,
            t,
            pad,
            sy,
            w - pad * 2 - bw - vw - ctrl_gap * 2,
            if source.is_available() {
                "仅连接 GitHub Releases，不收集设备信息"
            } else {
                "Gitee 通道待接入；不会回退到 GitHub，也不会发起网络请求"
            },
        );
        btn(
            app,
            c,
            t,
            right - bw,
            y + pv,
            "检查更新",
            BtnVariant::Ghost,
            true,
            Action::CheckUpdate,
            false,
        );
        c.mono_text(
            right - bw - ctrl_gap - vw,
            y + (row_h - c.measure_mono(ver, t.font_mini, W_BODY).cy) / 2,
            ver,
            t.ink3,
            t.font_mini,
            W_BODY,
        );
        y += row_h;
    }

    y + t.sp2
}
