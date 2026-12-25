//! 系统安装五步向导主体（安装入口、第 1/2 步、镜像列表/版本详情/扫描卡/下拉菜单）——由 screens.rs 拆出。

use super::*;

// ============ 系统安装 · 五步向导 ============

pub(crate) unsafe fn install(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    app.ensure_part();
    let mut y = 0;
    // 环境名（桌面环境 / WinPE）已经移到窗口标题栏末尾；横幅只描述接下来的动作，不再重复环境名。
    if app.ctx == Ctx::PeFresh {
        let r = rc(0, y, w, 0);
        y += super::peflow::info_banner(c, t, &r, "选镜像后直接部署，完成后重启进入新系统") + t.sp3;
    } else if app.ctx == Ctx::Desktop {
        let r = rc(0, y, w, 0);
        y += widgets::envbanner(c, t, &r, "装当前系统盘会重启进独立 PE，自动完成部署") + t.sp3;
    }
    let step_no = install_step_no(app.ctx, app.step);
    let lede = match app.step {
        1 => {
            let (any, none_yet) = match &app.images {
                None => (false, true),
                Some(l) => (l.iter().any(|s| s.ok()), false),
            };
            if none_yet {
                format!("第 {step_no} 步 · 正在扫描本机镜像…")
            } else if any {
                format!("第 {step_no} 步 · 已识别到镜像，确认要装的版本后继续")
            } else {
                format!("第 {step_no} 步 · 选择一个系统镜像")
            }
        }
        2 => {
            if app.opt_format_partition {
                format!("第 {step_no} 步 · 选择目标分区；只格式化选中的分区，其余原样保留")
            } else {
                format!("第 {step_no} 步 · 选择目标分区；不格式化，原有文件保留")
            }
        }
        3 => format!("第 {step_no} 步 · 获取 PE 镜像"),
        4 => format!("第 {step_no} 步 · 最后确认，以下操作不可逆"),
        _ => {
            if app.ctx == Ctx::PeFresh {
                format!("第 {step_no} 步 · 正在安装系统，完成后重启进入新系统")
            } else if app.prepare_mode() {
                format!("第 {step_no} 步 · 写入负载并注册一次性引导，重启后自动完成部署。")
            } else {
                format!("第 {step_no} 步 · 当前版本只支持重装「当前系统」分区。")
            }
        }
    };
    y = head(app, c, t, w, y, "系统安装", &lede);
    if app.ctx == Ctx::PeFresh {
        // 启动盘里已经运行在 WinPE 中：不显示“PE 获取”这一段，四步流程与编号对应。
        let names = ["镜像", "目标", "确认", "部署"];
        y += widgets::step_indicator_named(c, t, 0, y, w, &names, step_no);
    } else {
        y += widgets::step_indicator(c, t, 0, y, w, app.step);
    }
    match app.step {
        1 => step1(app, c, t, w, y),
        2 => step2(app, c, t, w, y),
        3 => peget::step3_peget(app, c, t, w, y),
        4 => deploy::step4_confirm(app, c, t, w, y),
        _ => deploy::step5_deploy(app, c, t, w, y),
    }
}

pub(crate) unsafe fn step1(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, y: i32) -> i32 {
    // 先给「选择版本」区预留整块高度：镜像列表吃掉剩余空间，保证整页不自带滚动、
    // 版本列表底部不会贴住/被底栏裁掉（4 个版本全部首屏可见）。
    let px = |v: i32| t.px(v);
    // 版本区高度锁 4 行（超出后容器内滚 + 滚动条），这样页内布局不随版本数量变化。
    let ed_h = (4 * px(40) + t.px(12) + px(8)).min(px(190));
    let sect_h = c.measure("选择版本", t.font_caption, W_STRONG).cy + t.sp2 + 1;
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let list_top = y + px(30) + t.sp2;
    let img_max = if app.broken_view.is_some() {
        px(190)
    } else {
        (bottom - list_top - t.sp3 - sect_h - ed_h).clamp(px(150), px(190))
    };

    // 固定两栏几何：左 62%（卡片 / 列表 / 导流条）+ 右 38%（版本详情）。
    // 所有状态共用这一组宽度 —— 不能出现「有下载条时卡片变宽」的跳动。
    let gap = t.sp3;
    let wl = (w - gap) * 62 / 100;
    let wr = (w - gap) - wl;
    let rx = wl + gap;

    // 真实扫描结果：None = 线程还在跑；空 = 目录里没有镜像
    let root = app.scan_root.clone();
    let Some(list) = app.images.clone() else {
        // 扫描中：给「停止扫描」；万一不是扫描态（异常），退回「浏览…」
        let btns: &[(&str, Action)] = if app.images_pending {
            &[("停止扫描", Action::CancelScan)]
        } else {
            &[("浏览…", Action::Browse)]
        };
        return scan_card(app, c, t, w, y, "正在扫描镜像…", None, Some(&root), btns);
    };
    if !palingenesis_core::wim::available() {
        return scan_card(
            app,
            c,
            t,
            w,
            y,
            "程序文件不完整",
            Some("缺少镜像读取组件。请重新解压完整程序包后再试。"),
            None,
            &[],
        );
    }
    if list.is_empty() {
        let yl = scan_card(
            app,
            c,
            t,
            w,
            y,
            "还没有找到系统镜像",
            Some("支持 ISO / WIM / ESD。放进来会自动识别，也可以直接选择文件。"),
            Some(&root),
            &[("浏览…", Action::Browse)],
        );
        // 空态导流：紧贴卡片下方，与卡片同宽
        return dl_bridge(app, c, t, w, yl + t.sp1);
    }

    let views = app.img_rows();
    let top = y;

    // 左栏：镜像列表 +（可用的）版本列表
    let mut yl = image_list(
        app,
        c,
        t,
        y,
        wl,
        views.as_slice(),
        app.img_sel,
        false,
        img_max,
    );
    // 损坏镜像错误卡
    if let Some(bi) = app.broken_view {
        if let Some(s) = list.get(bi) {
            let bullets = vec![
                s.error.clone().unwrap_or_default(),
                "工具不会猜测、修改或尝试修复镜像内容；损坏条目保留在列表中供你核对".to_string(),
            ];
            let r = rc(0, yl, wl, 0);
            let h = widgets::danger_card(c, t, &r, "该文件无法作为安装源", &bullets);
            let by = yl + h + t.sp2;
            let w1 = btn(
                app,
                c,
                t,
                0,
                by,
                "从列表改选其他镜像",
                BtnVariant::Ghost,
                true,
                Action::GotoStep(1),
                true,
            );
            btn(
                app,
                c,
                t,
                w1 + t.sp2,
                by,
                "打开所在文件夹",
                BtnVariant::Ghost,
                true,
                Action::OpenImageDir(bi),
                true,
            );
            yl = by + t.px(30) + t.sp3;
        }
    }
    let imgs = list
        .get(app.img_sel)
        .map(|s| s.images.as_slice())
        .unwrap_or(&[]);
    let any_ok = list.iter().any(|s| s.ok());
    if any_ok {
        // 版本列表（与镜像列表同一套「容器 + 行块」语言），数据来自所选 WIM 的镜像元数据
        yl += widgets::section(c, t, 0, yl, wl, "选择版本", true);
        // 重扫 / 换镜像后原版本不存在、或刚下载的镜像没扫到：明确提示用户。
        if let Some(note) = app.img_notice.clone() {
            let lh = c.measure("汉", t.font_mini, W_BODY).cy;
            c.text_ellipsis(
                &rc(0, yl, wl, lh),
                &note,
                t.warn,
                t.font_mini,
                W_BODY,
                false,
            );
            yl += lh + t.sp1;
        }
        yl = edition_list(app, c, t, wl, yl, imgs);
    } else {
        // 全是坏文件：不画空的版本区，改成导流条（同宽 62%）
        yl = dl_bridge(app, c, t, wl, yl + t.sp2);
    }

    // 右栏：版本详情（与镜像列表顶部对齐，Dism++ 式）
    let yd = version_details(app, c, t, rx, top, wr, imgs);
    // 右栏：版本详情下方的「选项」卡（新手可完全不碰；默认值已经可用）
    let yo = if imgs.get(app.edition).is_some() {
        install_options(app, c, t, rx, yd, wr)
    } else {
        yd
    };
    yl.max(yo)
}

/// 第 1 步右栏「选项」卡：格式化分区 / 添加引导。
/// 标题就叫「选项」，不放「更多」；两项是方形勾选，默认都开。
pub(crate) unsafe fn install_options(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y0: i32,
    w: i32,
) -> i32 {
    let px = |v: i32| t.px(v);
    let pad = px(14);
    let header_h = px(30);
    let row_h = px(40);
    let adv_h = px(38);
    let card_h = header_h + row_h * 2 + adv_h + px(2);
    let r = rc(x, y0, w, card_h);
    c.sprite(SpriteId::Card, &r);

    let active = app.opt_format_partition as i32 + app.opt_add_boot as i32;
    let title = "选项";
    let ty = y0 + (header_h - c.measure(title, t.font_strong, W_STRONG).cy) / 2;
    c.text(x + pad, ty, title, t.ink, t.font_strong, W_STRONG);
    let active_chip = format!("{} 项已开", active);
    let chip_w = c.measure(&active_chip, t.font_mini, W_STRONG).cx + 14;
    let chip_h = c.measure(&active_chip, t.font_mini, W_STRONG).cy + 4;
    let chip_x = x + w - pad - chip_w;
    let chip_y = y0 + (header_h - chip_h) / 2;
    widgets::badge(c, t, chip_x, chip_y, &active_chip, BadgeKind::Accent);

    let line_x = x + pad;
    let line_w = w - pad * 2;
    let cb = px(17);
    let cb_x = x + pad;
    let tx = cb_x + cb + px(10);
    let mut ry = y0 + header_h;

    let row = |app: &mut AppState, y: i32, label: &str, on: bool, act: Action| {
        c.fill(&rc(line_x, y, line_w, 1), t.line);
        let b = c.baseline_of(
            c.vcenter_y(y, row_h, t.font_body, W_BODY, false),
            t.font_body,
            W_BODY,
        );
        c.text_baseline(tx, b, label, t.ink, t.font_body, W_STRONG, false);
        widgets::checkbox(c, t, cb_x, y + (row_h - cb) / 2, on, false);
        app.push(ElemKind::Act(act), rc(x, y, w, row_h), true, true);
    };

    let fmt = app.opt_format_partition;
    let add = app.opt_add_boot;
    row(app, ry, "格式化分区", fmt, Action::ToggleOptFormat);
    ry += row_h;
    row(app, ry, "添加引导", add, Action::ToggleOptAddBoot);
    ry += row_h;

    // 高级选项入口（随包驱动自动匹配 / F5 用户驱动目录）
    c.fill(&rc(line_x, ry, line_w, 1), t.line);
    let adv_id = app.elems.len();
    let hov = app.hover == Some(adv_id);
    let base = c.baseline_of(
        c.vcenter_y(ry, adv_h, t.font_body, W_STRONG, false),
        t.font_body,
        W_STRONG,
    );
    let adv_label = "高级选项…";
    c.text_baseline(
        line_x,
        base,
        adv_label,
        if hov { t.accent } else { t.ink },
        t.font_body,
        W_STRONG,
        false,
    );
    let adv_sz = c.measure(adv_label, t.font_body, W_STRONG);
    let (_, beta_h) = chip_size(c, t, "Beta");
    let beta_x = line_x + adv_sz.cx + px(6);
    let beta_y = ry + (adv_h - beta_h) / 2;
    let _ = chip(c, t, beta_x, beta_y, "Beta", 4);
    app.push(
        ElemKind::Act(Action::OpenAdvanced),
        rc(x, ry, w, adv_h),
        true,
        true,
    );

    // 这是右栏最后一个元素：返回卡片底边，不再追加段后间距。
    y0 + card_h
}

// ============ 高级选项（驱动自动匹配 / F5 用户目录） ============

pub(crate) const ADV_CATS: [&str; 4] = ["基础定制", "桌面与系统设置", "安装钩子", "硬件修复"];

/// 版本详情（Dism++ 同款字段）：名称/标志/体系/版本/创建日期/展开空间。
pub(crate) unsafe fn version_details(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y0: i32,
    w: i32,
    imgs: &[palingenesis_core::wim::WimImage],
) -> i32 {
    let Some(im) = imgs.get(app.edition) else {
        return y0;
    };
    let arch = match im.arch {
        Some(0) => "x86".to_string(),
        Some(5) => "ARM".to_string(),
        Some(9) => "x64".to_string(),
        Some(12) => "ARM64".to_string(),
        Some(n) => format!("未知（{n}）"),
        None => "—".to_string(),
    };
    let rows: Vec<(&str, String)> = vec![
        ("映像名称", im.name.clone().unwrap_or_else(|| "—".into())),
        (
            "显示名称",
            im.display_name.clone().unwrap_or_else(|| "—".into()),
        ),
        ("映像标志", im.edition.clone().unwrap_or_else(|| "—".into())),
        ("系统体系", arch),
        ("系统版本", im.version.clone().unwrap_or_else(|| "—".into())),
        ("创建日期", im.created.clone().unwrap_or_else(|| "—".into())),
        (
            "展开空间",
            im.bytes.map(file_size_text).unwrap_or_else(|| "—".into()),
        ),
    ];
    let row_h = t.px(26);
    let pad = t.px(12);
    let card_h = pad * 2 + rows.len() as i32 * row_h;
    let y = y0 + widgets::section(c, t, x, y0, w, "版本详情", false);
    let card = rc(x, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    let mut ry = y + pad;
    for (k, v) in rows {
        ry += sum_row(c, t, x + 15, ry, x + w, k, &v, false);
    }
    y + card_h + t.sp3
}

/// 扫描中 / 空目录 / 组件缺失的说明卡（不画假数据）。
/// 结构：标题 + 说明（自动换行）+ 可选路径行（等宽、超宽省略）+ 可选按钮（右对齐）。
pub(crate) unsafe fn scan_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y0: i32,
    title: &str,
    body: Option<&str>,
    path: Option<&str>,
    buttons: &[(&str, Action)],
) -> i32 {
    let px = |v: i32| t.px(v);
    let pad = px(INFO_PAD);
    let ic = px(INFO_ICON);
    let gx = px(INFO_ICON_GAP);
    let tx = pad + ic + gx;
    let bh = t.px(30);
    let (a_t, _) = c.ink_metrics(t.font_strong, W_STRONG);
    let (a_b, _) = c.ink_metrics(t.font_caption, W_BODY);
    let lh_t = c.measure("汉", t.font_strong, W_STRONG).cy;
    let lh_b = c.measure("汉", t.font_caption, W_BODY).cy;
    let text_w_max = w - tx - pad;

    let lines = body
        .map(|b| widgets::wrap_lines(c, b, t.font_caption, W_BODY, text_w_max))
        .unwrap_or_default();

    // 底部一行：`扫描目录` 标签 + 目录胶囊 + 右侧按钮（同一行，竖向居中）
    let path_h = px(26);
    let has_action = !buttons.is_empty();
    let row3_h = if has_action { bh } else { path_h };
    let mut h = pad * 2 + lh_t;
    if !lines.is_empty() {
        h += px(4) + lh_b * lines.len() as i32;
    }
    if path.is_some() || has_action {
        h += px(12) + row3_h;
    }
    let h = h.max(pad * 2 + ic);

    let r = rc(0, y0, w, h);
    c.sprite(SpriteId::Card, &r);

    // 左：图标块（文件夹）
    let iy = y0 + pad;
    c.round_rect(&rc(pad, iy, ic, ic), t.accent_soft, t.accent_line, px(10));
    let (cx, cy) = (pad + ic / 2, iy + ic / 2);
    c.round_rect(
        &rc(cx - px(9), cy - px(5), px(18), px(11)),
        t.accent,
        t.accent,
        px(2),
    );
    c.round_rect(
        &rc(cx - px(9), cy - px(8), px(8), px(4)),
        t.accent,
        t.accent,
        px(2),
    );

    // 标题 + 说明：与图标右缘对齐
    let b1 = y0 + pad + a_t.round() as i32;
    c.text_baseline(tx, b1, title, t.ink, t.font_strong, W_STRONG, false);
    let mut ty = y0 + pad + lh_t;
    if !lines.is_empty() {
        ty += px(4);
        for line in &lines {
            c.text_baseline(
                tx,
                ty + a_b.round() as i32,
                line,
                t.ink3,
                t.font_caption,
                W_BODY,
                false,
            );
            ty += lh_b;
        }
    }

    // 底部行：标签 + 目录胶囊（+ 右侧按钮）
    let ry = y0 + h - pad - row3_h;
    let mut cap_right = w - pad;
    let mut placed: Vec<(&str, Action, i32)> = Vec::new();
    if has_action {
        let mut right = w - pad;
        for (label, act) in buttons.iter().rev() {
            let bw = btn_w(c, t, label, true);
            right -= bw;
            placed.push((label, *act, right));
            right -= t.sp2;
        }
        cap_right = right + t.sp2 - px(12);
        let by = ry + (row3_h - bh) / 2;
        for (label, act, x) in placed {
            btn(app, c, t, x, by, label, BtnVariant::Ghost, true, act, true);
        }
    }
    if let Some(p) = path {
        let label = "扫描目录";
        let lw = c.measure(label, px(11), W_BODY).cx;
        let ly = ry + (row3_h - lh_b) / 2;
        c.text_baseline(
            tx,
            ly + a_b.round() as i32,
            label,
            t.ink3,
            px(11),
            W_BODY,
            false,
        );
        let cap_left = tx + lw + px(10);
        let cap = rc(
            cap_left,
            ry + (row3_h - path_h) / 2,
            (cap_right - cap_left).max(px(120)),
            path_h,
        );
        c.round_rect(&cap, t.bg, t.line, px(6));
        let base = c.baseline_of_mono(
            c.vcenter_y(cap.top, path_h, px(11), W_BODY, true),
            px(11),
            W_BODY,
        );
        c.text_baseline_ellipsis(
            &rc(
                cap.left + px(8),
                cap.top,
                cap.right - cap.left - px(16),
                path_h,
            ),
            base,
            p,
            t.ink2,
            px(11),
            W_BODY,
            true,
        );
    }
    y0 + h + t.sp3
}

/// 第 1 步镜像列下方的导流条：没镜像 → 去下载页；下载中 → 就地显示进度，并可在条上暂停/继续/重试。
/// 宽度始终 = 左列宽（与镜像列表同宽），任何状态都不改变卡片宽度；高度只有 66（两行）和 78（带进度）两种。
pub(crate) unsafe fn dl_bridge(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, y0: i32) -> i32 {
    let pad = pxv(t, INFO_PAD);
    let ic = pxv(t, INFO_ICON);
    let px = |v: i32| t.px(v);

    let active_i = app.dl_queue.iter().position(|x| !x.done && !x.failed);
    let failed_i = app.dl_queue.iter().rposition(|x| x.failed && !x.done);
    let active_n = app.dl_active_count();
    let all_broken = app
        .images
        .as_ref()
        .map(|l| !l.is_empty() && !l.iter().any(|s| s.ok()))
        .unwrap_or(false);

    let name_of = |sys: usize, pick: usize| -> String {
        mock::DL_SYSTEMS
            .get(sys)
            .and_then(|s| s.versions.get(pick).map(|v| format!("{} {}", s.name, v.v)))
            .unwrap_or_else(|| "镜像".to_string())
    };

    // 高度恒定 78：下载中多出的进度条不会把卡片撑高，空态也预留同样大小
    let h = pxv(t, 78);
    let r = rc(0, y0, w, h);
    c.sprite(SpriteId::Card, &r);

    let mut title: String;
    let meta: String;
    let mut prog: Option<f32> = None;
    // (文案, 动作)
    let mut extra: Vec<(&str, Action)> = Vec::new();

    if let Some(i) = active_i {
        let x = &app.dl_queue[i];
        let (sys, pick, paused, pct, bytes) = (x.sys, x.pick, x.paused, x.pct, x.bytes);
        let (speed, eta) = match &x.live {
            Some(l) => match l.lock() {
                Ok(g) => (g.speed, g.eta.clone()),
                Err(_) => (0, None),
            },
            None => (0, None),
        };
        let name = name_of(sys, pick);
        let size = mock::DL_SYSTEMS
            .get(sys)
            .and_then(|s| s.versions.get(pick))
            .map(|v| v.size.to_string())
            .unwrap_or_default();
        let got = if bytes >= 1 << 30 {
            gib1(bytes)
        } else {
            cap_text(bytes)
        };
        if paused {
            title = format!("已暂停 · {name} · {pct:.0}%");
            meta = format!("{got} / {size} · 继续后从断点接着下");
            extra.push(("继续", Action::DlQueueResume(i)));
        } else if bytes == 0 {
            title = format!("{name} 准备中…");
            meta = format!("正在连接下载服务器 · {size}");
            extra.push(("暂停", Action::DlQueuePause(i)));
        } else {
            let left = eta
                .as_deref()
                .map(eta_text)
                .unwrap_or_else(|| "—".to_string());
            title = format!("正在下载 {name} · {pct:.0}%");
            meta = format!("{got} / {size} · {} · 剩 {left}", speed_text(speed));
            extra.push(("暂停", Action::DlQueuePause(i)));
        }
        prog = Some(pct);
    } else if let Some(i) = failed_i {
        let x = &app.dl_queue[i];
        title = format!("{} 下载中断", name_of(x.sys, x.pick));
        meta = x
            .err
            .clone()
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| "回到下载页可以继续或重试".to_string());
        extra.push(("重试", Action::DlQueueResume(i)));
    } else if all_broken {
        title = "找到的镜像都读不出来".to_string();
        meta = "文件可能复制时损坏，或缺少 sources\\install.wim · 建议重新下载一个".to_string();
    } else {
        title = "本机没有镜像？去「镜像下载」页挑一个版本".to_string();
        meta = "Windows 11 26H2 / 25H2 / 24H2、Windows 10 22H2".to_string();
    }
    if active_n > 1 {
        title.push_str(&format!("（等 {active_n} 个）"));
    }
    let nav_label = if active_i.is_some() || failed_i.is_some() {
        "回到下载页"
    } else {
        "去下载镜像 →"
    };
    extra.push((nav_label, Action::GoDownload));

    // 有进度时三行（标题/明细/进度条）；空态与失败态两行，整体垂直居中 → 78 高也等比
    let tall = prog.is_some();
    let bh = t.px(30);

    // 图标：整条垂直居中（三行/两行都一样），失败用感叹号
    let iy = y0 + (h - ic) / 2;
    let bad = failed_i.is_some() || all_broken;
    let (ibg, ibd, ifg) = if bad {
        (t.danger_soft, t.danger_line, t.danger)
    } else {
        (t.accent_soft, t.accent_line, t.accent)
    };
    c.round_rect(&rc(pad, iy, ic, ic), ibg, ibd, pxv(t, 10));
    if bad {
        let cy = iy + ic / 2;
        c.text_center(
            &rc(pad, cy - px(9), ic, px(18)),
            "!",
            ifg,
            t.font_body,
            W_STRONG,
        );
    } else {
        dl_glyph(c, t, 0, pad + ic / 2, iy + ic / 2 - pxv(t, 2), ifg, 1.25);
    }

    // 右侧按钮：从右往左排，按钮区宽随文案变，但卡片宽度不变
    let by = y0 + (h - bh) / 2;
    let mut right = w - pad;
    let mut placed: Vec<(&str, Action, i32)> = Vec::new();
    for (label, act) in extra.iter().rev() {
        let bw = btn_w(c, t, label, true);
        right -= bw;
        placed.push((label, *act, right));
        right -= t.sp2;
    }
    let text_right = right + t.sp2 - pxv(t, 4);

    let tx = pad + ic + pxv(t, INFO_ICON_GAP);
    let tw = (text_right - tx).max(pxv(t, 90));
    // 有进度：标题 / 明细 / 进度条三行；否则两行整块垂直居中
    if tall {
        let b1 = y0 + px(25);
        let b2 = y0 + px(46);
        c.text_baseline_ellipsis(
            &rc(tx, y0, tw, px(30)),
            b1,
            &title,
            t.ink,
            t.font_strong,
            W_STRONG,
            false,
        );
        c.text_baseline_ellipsis(
            &rc(tx, y0, tw, px(30)),
            b2,
            &meta,
            t.ink3,
            t.font_caption,
            W_BODY,
            false,
        );
        if let Some(p) = prog {
            // 进度条铺满文字列（到按钮左侧），不让中间留一大块空白
            let bw = tw;
            let bar_y = y0 + px(57);
            let bh_ = px(6);
            c.round_rect(
                &rc(tx, bar_y, bw, bh_),
                t.line_strong,
                t.line_strong,
                bh_ / 2,
            );
            let fl = (bw as f32 * (p / 100.0).clamp(0.0, 1.0)).round() as i32;
            if fl > 0 {
                let fg = if app
                    .dl_queue
                    .iter()
                    .any(|x| !x.done && !x.failed && x.paused)
                {
                    t.warn
                } else {
                    t.accent
                };
                c.round_rect(&rc(tx, bar_y, fl.max(bh_), bh_), fg, fg, bh_ / 2);
            }
        }
    } else {
        // 两行：标题 + 说明共用基线，整块在 78 高里垂直居中（与图标、按钮同轴）
        let (b1, b2) = two_line_baselines(c, y0, h, t.font_strong, W_STRONG, px(4), t.font_caption);
        c.text_baseline_ellipsis(
            &rc(tx, y0, tw, h),
            b1,
            &title,
            t.ink,
            t.font_strong,
            W_STRONG,
            false,
        );
        c.text_baseline_ellipsis(
            &rc(tx, y0, tw, h),
            b2,
            &meta,
            t.ink3,
            t.font_caption,
            W_BODY,
            false,
        );
    }

    // 整条可点（先登记整条，再画按钮 → 按钮后登记，命中优先）
    app.push(ElemKind::Act(Action::GoDownload), r, true, true);
    for (label, act, x) in placed {
        btn(app, c, t, x, by, label, BtnVariant::Ghost, true, act, true);
    }
    y0 + h + t.sp3
}

/// 下载速度（`DlLive::speed`，字节/秒）。
pub(crate) fn speed_text(bps: u64) -> String {
    if bps >= 1 << 20 {
        format!("{:.1} MB/s", bps as f64 / (1024.0 * 1024.0))
    } else if bps >= 1024 {
        format!("{:.0} KB/s", bps as f64 / 1024.0)
    } else if bps > 0 {
        format!("{bps} B/s")
    } else {
        "—".to_string()
    }
}

/// aria2 的 ETA（`1h2m3s` / `1m22s` / `22s`）→ 中文「1 分 22 秒」。
pub(crate) fn aria_eta_text(s: &str) -> String {
    let mut total: u64 = 0;
    let mut cur: u64 = 0;
    let mut any = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur = cur
                .saturating_mul(10)
                .saturating_add(ch as u64 - b'0' as u64);
        } else {
            let mult: u64 = match ch {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => 0,
            };
            if mult > 0 {
                total = total.saturating_add(cur.saturating_mul(mult));
                any = true;
            }
            cur = 0;
        }
    }
    if any && total > 0 {
        fmt_dur(total)
    } else {
        s.to_string()
    }
}

/// 版本单选列表：数据来自所选镜像的 WIM 元数据（DISPLAYNAME / TOTALBYTES）。
pub(crate) unsafe fn edition_list(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y0: i32,
    imgs: &[palingenesis_core::wim::WimImage],
) -> i32 {
    let px = |v: i32| t.px(v);
    let row_h = px(40);
    let mut scroll = app.ed_list.scroll;
    let l = list_box(
        t,
        y0,
        w,
        imgs.len() as i32,
        row_h,
        4 * row_h + t.px(12) + px(8),
        &mut scroll,
    );
    app.ed_list.scroll = scroll;
    app.ed_list.rect = l.view;
    app.ed_list.max = l.max_scroll;
    app.ed_list.active = l.max_scroll > 0;
    c.sprite(SpriteId::Card, &rc(0, y0, w, l.h));

    let row_r = px(6);
    let tx = l.pad + px(10);
    let size_right = l.pad + l.content_w - px(10);
    // 「推荐」= EditionID 为 Professional（或名字带「专业版」）的第一个版本
    let rec = imgs.iter().position(|im| {
        im.edition.as_deref() == Some("Professional")
            || im
                .display_name
                .as_deref()
                .map(|s| s.contains("专业版"))
                .unwrap_or(false)
    });
    let (rec_w, rec_h) = chip_size(c, t, "推荐");
    let lh = c.measure("汉", t.font_body, W_STRONG).cy;
    let clip = if l.max_scroll > 0 {
        Some(c.clip(&l.view))
    } else {
        None
    };
    for (i, im) in imgs.iter().enumerate() {
        let rt = l.row_top(i as i32);
        if rt + row_h <= l.view.top || rt >= l.view.bottom {
            continue;
        }
        let r = rc(l.pad, rt, l.content_w, row_h);
        let selected = i == app.edition;
        let vt = rt.max(l.view.top);
        let vb = (rt + row_h).min(l.view.bottom);
        let id = app.push(
            ElemKind::EdRow(i),
            rc(r.left, vt, r.right - r.left, vb - vt),
            true,
            true,
        );
        let hovered = app.hover == Some(id);
        if selected {
            // 和镜像下载页版本列表统一：浅蓝底 + 左侧 accent 竖条，不再叠外圈描边和单选圆点。
            super::download::sel_pill(c, t, &r);
        } else if hovered {
            // 悬停只用更浅的中性底，避免与选中态同样重。
            c.round_rect(&r, t.bg, t.bg, row_r);
        }
        let base = center_baseline(c, t, rt, row_h, t.font_body, W_STRONG);
        let name = im
            .display_name
            .clone()
            .or_else(|| im.name.clone())
            .unwrap_or_else(|| format!("镜像 {}", im.index));
        let size = im
            .bytes
            .map(file_size_text)
            .unwrap_or_else(|| "—".to_string());
        let size_w = c.measure(&size, t.font_mini, W_BODY).cx;
        let name_right = size_right - size_w - t.sp3;
        c.text_baseline_ellipsis(
            &rc(tx, base - lh, (name_right - tx).max(0), lh),
            base,
            &name,
            t.ink,
            t.font_body,
            W_STRONG,
            false,
        );
        let nw = c.measure(&name, t.font_body, W_STRONG).cx;
        if rec == Some(i) && tx + nw + t.sp2 + rec_w < name_right {
            chip(c, t, tx + nw + t.sp2, rt + (row_h - rec_h) / 2, "推荐", 4);
        }
        c.text_baseline(
            size_right - size_w,
            base,
            &size,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
    }
    if let Some(cl) = clip {
        c.restore_clip(cl);
    }
    list_scrollbar(app, c, t, &l, 0, w, SbarKind::EdList);
    y0 + l.h
}

/// 行内锁定标签：把完整原因压成 2–6 个字（详情卡里仍显示完整原因）。
pub(crate) fn lock_short(reason: &str) -> &'static str {
    if reason.contains("状态未知") {
        "状态未知"
    } else if reason.contains("BitLocker") {
        "已加密"
    } else if reason.contains("动态磁盘") {
        "动态磁盘"
    } else if reason.contains("主分区") {
        "仅限主分区"
    } else if reason.contains("EFI") {
        "无 EFI 分区"
    } else if reason.contains("Legacy") {
        "需要 Legacy"
    } else if reason.contains("固件") && reason.contains("UEFI") {
        "需要 UEFI"
    } else if reason.contains("MBR 磁盘") {
        "仅限 MBR"
    } else if reason.contains("需要 GPT") {
        "需要 GPT"
    } else if reason.contains("桌面") {
        "仅限当前系统"
    } else if reason.contains("容量不足") {
        "容量不足"
    } else if reason.contains("程序所在") {
        "程序占用"
    } else if reason.contains("可用空间") {
        "空间未知"
    } else {
        "不可选"
    }
}

pub(crate) unsafe fn step2(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, mut y: i32) -> i32 {
    if app.parts.is_empty() {
        let msg = match &app.hw {
            None => "正在读取磁盘信息…",
            Some(hw) if hw.disks.is_empty() && hw.diag.iter().any(|d| d.contains("权限")) => {
                "需要管理员权限才能读取磁盘与分区。请以管理员身份重新运行本程序。"
            }
            Some(_) => "没有找到可安装的分区。需要至少一个带盘符或已格式化的数据/系统分区。",
        };
        return scan_card(app, c, t, w, y, msg, None, None, &[]);
    }
    let px = |v: i32| t.px(v);
    let parts = app.parts.clone();
    let ctx = app.ctx;
    // 每帧只算一次需求值 / 系统版本 / 固件；各分区的行锁结果复用，不再逐行重算。
    let need = app.install_need_bytes();
    let os = app.os();
    let firm = app.firmware_kind();
    let locks: Vec<Option<String>> = parts
        .iter()
        .map(|p| app.part_lock_full(p, need, os, firm))
        .collect();
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;

    // 顶部说明：桌面 / PE 两种口径
    let text = if ctx == Ctx::Desktop {
        match parts.iter().find(|p| p.current) {
            Some(p) => format!(
                "桌面环境只能重装当前系统分区（{} · {}）；装到其他位置请用「制作启动盘」在 PE 中进行。",
                p.disk_name, p.vol
            ),
            None => "桌面环境只能重装当前系统分区；装到其他位置请在 PE 中进行。".to_string(),
        }
    } else if app.opt_format_partition {
        "PE 环境：任意数据分区都可以安装；选中的分区会被格式化，其上数据全部丢失。".to_string()
    } else {
        "PE 环境：任意数据分区都可以安装；按第 1 步「选项」不格式化，原有文件保留。".to_string()
    };
    let r = rc(0, y, w, 0);
    y += widgets::sysnote(c, t, &r, &text) + t.sp3;

    let gap = px(16);
    let right_w = (w * 40 / 100).clamp(px(250), px(336));
    let left_w = w - right_w - gap;

    // ── 左：按磁盘分组的可选分区 ──
    let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        match groups.iter_mut().find(|(d, _)| *d == p.disk_index) {
            Some((_, v)) => v.push(i),
            None => groups.push((p.disk_index, vec![i])),
        }
    }
    let row_h = px(38);
    let head_h = px(20);
    let mut gy = y;
    for (_, idxs) in &groups {
        let first = &parts[idxs[0]];
        let boot = if first.gpt {
            if first.disk_has_esp {
                "GPT · 有 EFI 分区"
            } else {
                "GPT · 没有 EFI 分区"
            }
        } else {
            "MBR · Legacy 引导"
        };
        c.text(0, gy, &first.disk_name, t.ink2, t.font_mini, W_STRONG);
        let nw = c.measure(&first.disk_name, t.font_mini, W_STRONG).cx;
        c.text_ellipsis(
            &rc(nw + px(8), gy, left_w - nw - px(8), lh_mini),
            boot,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
        gy += head_h;
        for &i in idxs {
            let p = &parts[i];
            let lock = &locks[i];
            let selected = i == app.part_sel && lock.is_none();
            let row = rc(0, gy, left_w, row_h);
            let id = app.elems.len();
            let hot = app.hover == Some(id) && lock.is_none();
            c.round_rect(
                &row,
                if selected { t.accent_soft } else { t.card },
                if selected {
                    t.accent
                } else if hot {
                    t.line_strong
                } else {
                    t.line
                },
                t.radius_md,
            );
            widgets::radio(c, t, px(13), gy + (row_h - px(16)) / 2, selected);
            let ink = if lock.is_some() { t.ink3 } else { t.ink };
            let base = c.baseline_of(
                c.vcenter_y(gy, row_h, t.font_caption, W_STRONG, false),
                t.font_caption,
                W_STRONG,
            );
            c.text_baseline(px(38), base, &p.vol, ink, t.font_caption, W_STRONG, false);
            let vw = c.measure(&p.vol, t.font_caption, W_STRONG).cx;
            c.text_baseline(
                px(38) + vw + px(8),
                base,
                &format!("{} · 可用 {}", p.size, p.free),
                t.ink3,
                t.font_mini,
                W_BODY,
                false,
            );
            let (tag, color, weight) = if let Some(reason) = lock {
                (lock_short(reason), t.ink3, W_BODY)
            } else if p.current {
                ("当前系统", t.accent, W_STRONG)
            } else if p.old_system {
                ("原系统", t.accent, W_STRONG)
            } else {
                ("可安装", t.ink3, W_BODY)
            };
            let tw = c.measure(tag, t.font_mini, weight).cx;
            c.text_baseline(
                left_w - px(12) - tw,
                base,
                tag,
                color,
                t.font_mini,
                weight,
                false,
            );
            app.push(ElemKind::PartRow(i), row, lock.is_none(), true);
            gy += row_h + px(4);
        }
        gy += px(8);
    }

    // ── 右：选中分区的详情（容量 / 引导 / 命运 / 提醒） ──
    let dh = px(338);
    c.sprite(SpriteId::Card, &rc(left_w + gap, y, right_w, dh));
    let rx = left_w + gap + px(16);
    let rw = right_w - px(32);
    if let Some(p) = parts.get(app.part_sel) {
        let lock = &locks[app.part_sel];
        let mut dy = y + px(14);
        let title = format!("{} · {}", p.vol, p.disk_name);
        c.text(rx, dy, &title, t.ink, t.font_body + 6, W_STRONG);
        if p.old_system {
            let tw = c.measure(&title, t.font_body + 6, W_STRONG).cx;
            let label = "原系统";
            let cw2 = c.measure(label, t.font_mini, W_STRONG).cx + px(14);
            let cr = rc(rx + tw + px(8), dy + px(3), cw2, px(20));
            c.round_rect(&cr, t.accent_soft, t.accent_line, px(10));
            c.text_center(&cr, label, t.accent, t.font_mini, W_STRONG);
        }
        dy += c.measure("汉", t.font_body + 6, W_STRONG).cy + px(1);
        let fs = p.fs.clone().unwrap_or_else(|| "未知格式".to_string());
        let sub = format!(
            "卷标「{}」· {} · {} · {}",
            p.label,
            fs,
            if p.gpt { "GPT" } else { "MBR" },
            if p.bitlocker_unknown() {
                "BitLocker 状态未知"
            } else if p.encrypted {
                "BitLocker 已加密（需完整解密）"
            } else {
                "未加密"
            }
        );
        c.text_ellipsis(
            &rc(rx, dy, rw, lh_mini),
            &sub,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
        dy += lh_mini + px(10);
        let boot = if !app.opt_add_boot {
            "不添加引导（按选项）".to_string()
        } else if p.gpt {
            "UEFI / GPT".to_string()
        } else {
            "Legacy / MBR".to_string()
        };
        let esp = if !p.gpt {
            "不需要（MBR）"
        } else if p.disk_has_esp {
            "有 · 可写引导"
        } else {
            "没有 · 无法引导"
        };
        let kvs = [
            ("总容量", p.size.clone()),
            ("可用空间", p.free.clone()),
            ("引导方式", boot.clone()),
            ("EFI 分区", esp.to_string()),
        ];
        for (k, v) in kvs {
            c.text(rx, dy, k, t.ink3, t.font_mini, W_BODY);
            let vw = c.measure(&v, t.font_mini, W_STRONG).cx;
            c.text(rx + rw - vw, dy, &v, t.ink, t.font_mini, W_STRONG);
            dy += lh_mini + px(7);
        }
        dy += px(2);
        // 只有可安装时才展示「命运」；锁定分区只显示下方原因
        if lock.is_none() {
            let used = match (p.size_bytes, p.free_bytes) {
                (s, Some(f)) if s > f => format!("约 {} GB 数据", (s - f) / 1_000_000_000),
                _ => "其中的数据".to_string(),
            };
            let (box_bg, box_line, box_ink) = if app.opt_format_partition {
                (t.danger_soft, t.danger_line, t.danger)
            } else {
                (t.warn_soft, t.warn_soft, t.warn)
            };
            let fh = px(66);
            let title = if app.opt_format_partition {
                format!("选中后：将格式化 {}", p.vol)
            } else {
                format!("选中后：将覆盖安装 {}", p.vol)
            };
            let note = if app.opt_format_partition {
                format!("{used}会被清空，然后装入新系统")
            } else {
                "不格式化：原有文件保留；Windows 与系统目录会被覆盖".to_string()
            };
            c.round_rect(
                &rc(rx - px(2), dy, rw + px(4), fh),
                box_bg,
                box_line,
                t.radius_md,
            );
            // 固定高度的提示条：内容按**实际行数**在条内垂直居中；
            // 只有 1 行时不再贴着顶部（原来按 2 行的最坏情况预留高度，短文案会偏上）。
            let note_lines: Vec<String> =
                widgets::wrap_lines(c, &note, t.font_mini, W_BODY, rw - px(16))
                    .into_iter()
                    .take(2)
                    .collect();
            let n = note_lines.len() as i32;
            let block_h = px(17) + n * lh_mini;
            let top = dy + ((fh - block_h) / 2).max(px(6));
            c.text(rx + px(10), top, &title, box_ink, t.font_mini, W_STRONG);
            for (i, ln) in note_lines.iter().enumerate() {
                c.text(
                    rx + px(10),
                    top + px(17) + i as i32 * lh_mini,
                    ln,
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                );
            }
            dy += fh + px(8);
            let keep = if p.gpt {
                if app.opt_add_boot {
                    "ESP / MSR / 恢复 保留　·　同盘其他分区 保留"
                } else {
                    "ESP / MSR / 恢复 保留　·　不添加引导"
                }
            } else if app.opt_add_boot {
                "同盘其他分区保留 · 将重写 MBR 引导"
            } else {
                "同盘其他分区保留 · 不添加引导"
            };
            let keep_tone = if app.opt_add_boot { t.ok } else { t.warn };
            // 勾用矢量画（PE 里没有 Segoe UI Symbol，字符会变空白）
            let ick = px(10);
            icons::state_icon(
                c,
                StateIcon::Check,
                app.origin_x + rx,
                app.origin_y + dy + (lh_mini - ick) / 2 + px(1),
                ick,
                keep_tone,
            );
            c.text_ellipsis(
                &rc(rx + ick + px(5), dy, rw - ick - px(5), lh_mini),
                keep,
                keep_tone,
                t.font_mini,
                W_BODY,
                false,
            );
            dy += lh_mini + px(8);
        }
        // 锁定原因 / 执行方式
        let (box_bg, box_line, box_ink, msg) = if let Some(reason) = lock {
            (t.danger_soft, t.danger_line, t.danger, reason.to_string())
        } else if ctx == Ctx::Desktop && p.current {
            (
                t.warn_soft,
                t.warn_soft,
                t.warn,
                "重装会重启进独立 PE 继续，期间请勿断电；建议先备份个人文件".to_string(),
            )
        } else {
            (
                t.accent_soft,
                t.accent_soft,
                t.accent,
                "PE 内直接部署，完成后再重启进入新系统".to_string(),
            )
        };
        let bh = px(52);
        c.round_rect(
            &rc(rx - px(2), dy, rw + px(4), bh),
            box_bg,
            box_line,
            t.radius_md,
        );
        // 同理：按实际行数在 52 高的条内垂直居中，单行文案不会悬在顶部。
        let msg_lines: Vec<String> = widgets::wrap_lines(c, &msg, t.font_mini, W_BODY, rw - px(16))
            .into_iter()
            .take(2)
            .collect();
        let n = msg_lines.len() as i32;
        let block_h = n * lh_mini;
        let top = dy + ((bh - block_h) / 2).max(px(8));
        for (i, ln) in msg_lines.iter().enumerate() {
            c.text(
                rx + px(10),
                top + i as i32 * lh_mini,
                ln,
                box_ink,
                t.font_mini,
                W_BODY,
            );
        }
    } else {
        c.text(
            rx,
            y + px(14),
            "没有可用的分区",
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    }
    y += dh + t.sp2;
    y
}

/// 自绘下拉（CONTROL-SPEC §5）：按钮 33 + chevron；弹层登记到 app.menu 置顶绘制。
/// 下拉宽度：取全部选项的最大宽度，切换选项时控件不跳动。
pub(crate) unsafe fn dd_w(c: &Canvas, t: &Theme, k: u8) -> i32 {
    let opts = dd_options(k);
    let mut tw = 0;
    for o in &opts {
        tw = tw.max(c.measure(o, t.font_caption, W_BODY).cx);
    }
    tw + 11 * 2 + 10 + 9
}

/// 右对齐下拉：宽度取「内容宽度 / 最小宽度」的较大值，保证设置页控件列齐平。
pub(crate) unsafe fn dropdown_right(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    right: i32,
    y: i32,
    k: u8,
    min_w: i32,
) -> i32 {
    let bw = dd_w(c, t, k).max(min_w);
    dropdown_at(app, c, t, right - bw, y, bw, k)
}

pub(crate) unsafe fn dropdown_at(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    bw: i32,
    k: u8,
) -> i32 {
    let opts = dd_options(k);
    let sel = app.dd_sel[k as usize].min(opts.len() - 1);
    let label = &opts[sel];
    let r = rc(x, y, bw, t.btn_h);
    let id = app.elems.len();
    let hovered = app.hover == Some(id);
    let border = if hovered || app.dd_open == Some(k) {
        t.accent_line
    } else {
        t.line_strong
    };
    c.round_rect(&r, t.card, border, t.radius_md);
    c.text_ellipsis(
        &rc(x + 11, y, (bw - 11 * 2 - 10).max(8), t.btn_h),
        label,
        t.ink,
        t.font_caption,
        W_BODY,
        false,
    );
    // chevron
    let cx0 = r.right - 18;
    let cy0 = y + t.btn_h / 2 - 2;
    c.polyline(
        &[(cx0, cy0), (cx0 + 5, cy0 + 5), (cx0 + 10, cy0)],
        t.ink2,
        1,
    );
    app.push(ElemKind::DdBtn(k), r, true, true);
    if app.dd_open == Some(k) {
        app.menu = Some(MenuDraw {
            anchor: r,
            items: opts,
            sel,
            kind: MenuKind::Dd(k),
            indices: vec![],
            up: false,
        });
    }
    bw
}

/// 置顶弹层绘制（内容画完后调用）。
pub unsafe fn draw_menu(app: &mut AppState, c: &Canvas, t: &Theme) {
    let Some(m) = app.menu.clone() else { return };
    let item_h = t.px(30);
    let mut max_w = m.anchor.right - m.anchor.left;
    for it in &m.items {
        max_w = max_w.max(c.measure(it, t.font_caption, W_BODY).cx + 24);
    }
    let h = m.items.len() as i32 * item_h + 8;
    let top = if m.up {
        m.anchor.top - h - 4
    } else {
        m.anchor.bottom + 4
    };
    // 右边界钳制：菜单不能被窗口右侧截断
    let right_limit = app.viewport.right - app.origin_x - t.content_side;
    let left = m.anchor.left.min((right_limit - max_w).max(0));
    let panel = rc(left, top, max_w, h);
    c.round_rect(&panel, t.card, t.line_strong, t.radius_lg);
    // 弹层背景吞掉点击，避免点穿到后面的控件
    app.push(ElemKind::Blank, panel, true, true);
    for (i, it) in m.items.iter().enumerate() {
        let r = rc(
            panel.left + 4,
            panel.top + 4 + i as i32 * item_h,
            max_w - 8,
            item_h,
        );
        let id = app.elems.len();
        let selected = i == m.sel;
        let hovered = app.hover == Some(id);
        if selected || hovered {
            c.round_rect(&r, t.accent_soft, t.accent_soft, 5);
        }
        let color = if selected || hovered { t.accent } else { t.ink };
        let weight = if selected { W_STRONG } else { W_BODY };
        c.text(
            r.left + 12,
            r.top + (item_h - c.measure(it, t.font_caption, weight).cy) / 2,
            it,
            color,
            t.font_caption,
            weight,
        );
        let kind = match m.kind {
            MenuKind::Dd(k) => ElemKind::DdItem(k, i),
            MenuKind::Move => ElemKind::MoveItem(m.indices[i]),
        };
        app.push(kind, r, true, true);
    }
}
