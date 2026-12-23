//! 关于页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责 About 页的布局与命中区；业务状态仍来自 AppState。

use super::*;

// ============ 关于 ============

/// 关于页「特别感谢」：外部项目名称、说明 + OpenUrl 编号。
const ABOUT_THANKS: [(&str, &str, u8); 4] = [
    ("FirPE", "感谢 FirPE 的支持与帮助 · 访问官网", 7),
    ("WinNew", "感谢 WinNew 的支持与帮助 · 访问官网", 8),
    ("LetRecovery", "感谢 LetRecovery 的支持与帮助 · 访问官网", 9),
    ("温鑫系统", "感谢温鑫系统的支持与帮助 · 访问官网", 10),
];

const ABOUT_LIBS: [(&str, &str, &str, &str, bool, usize); 9] = [
    (
        "aria2",
        "1.37.0",
        "内置工具 · 下载引擎",
        "GPL-2.0+",
        true,
        7,
    ),
    (
        "wimlib",
        "1.14.5",
        "内置工具 · WIM 映像",
        "LGPL-2.1+ / GPL-3.0+",
        true,
        8,
    ),
    (
        "windows",
        "0.58.0",
        "Cargo 依赖 · Win32 API",
        "MIT/Apache",
        false,
        9,
    ),
    (
        "serde_json",
        "1.0",
        "Cargo 依赖 · JSON",
        "MIT/Apache",
        false,
        10,
    ),
    ("os_info", "3.15", "Cargo 依赖 · 系统信息", "MIT", false, 11),
    (
        "smbios-lib",
        "0.9",
        "Cargo 依赖 · 硬件信息",
        "MIT",
        false,
        12,
    ),
    (
        "tiny-skia",
        "0.11",
        "Cargo 依赖 · 2D 渲染",
        "BSD-3",
        false,
        13,
    ),
    (
        "swash",
        "0.2",
        "Cargo 依赖 · 字体排版",
        "MIT/Apache",
        false,
        14,
    ),
    (
        "embed-manifest",
        "1.5.1",
        "构建工具 · 清单嵌入",
        "MIT",
        false,
        15,
    ),
];

/// 关于页品牌头：logo 标记 + 字标 + 标语 + 版本。
unsafe fn about_brand(c: &Canvas, t: &Theme, y: i32) -> i32 {
    let logo = pxv(t, 56);
    let name_size = pxv(t, 32);
    let name = c.measure("Palingenesis", name_size, W_TITLE);
    let name_y = y + (logo - name.cy) / 2 - pxv(t, 12);

    // 品牌标记：与设计稿同一份位图。无底板，按 56 行内 40px 光学尺寸左对齐。
    // 左边缘贴住内容左边距（圆形外缘正好落在 x=0），与下方文字同一根轴线。
    let mark = pxv(t, 40);
    crate::brand::mark(c, 0, y + (logo - mark) / 2, mark, t.ink);

    let nx = mark + pxv(t, 14);
    c.text(nx, name_y, "Palingenesis", t.ink, name_size, W_TITLE);
    // 描述基线贴住图标底边；中文无下伸部，视觉底部即对齐。
    c.text_baseline(
        nx,
        y + logo,
        "系统重装工具 · 干净、可回滚、值得信任",
        t.ink2,
        t.font_caption,
        W_BODY,
        false,
    );
    logo
}

/// 关于页规格条：版本 / 构建 / 许可 / 平台。
unsafe fn about_meta(c: &Canvas, t: &Theme, w: i32, y: i32) {
    let h = pxv(t, 52);
    let card = rc(0, y, w, h);
    c.round_rect(&card, t.accent_soft, t.accent_line, t.radius_lg);
    let cw = w / 4;
    let items = [
        ("版本", crate::APP_VERSION),
        ("构建", "2026.11"),
        ("许可", "PolyForm NC 1.0.0"),
        ("平台", "Win 7–11 · x64"),
    ];
    for (i, (label, value)) in items.iter().enumerate() {
        let cx = i as i32 * cw;
        if i > 0 {
            c.fill(&rc(cx, y + pxv(t, 8), 1, h - pxv(t, 16)), t.accent_line);
        }
        c.text(
            cx + pxv(t, 15),
            y + pxv(t, 8),
            label,
            t.ink2,
            t.font_mini,
            W_STRONG,
        );
        c.mono_text(
            cx + pxv(t, 15),
            y + pxv(t, 26),
            value,
            t.ink,
            t.font_caption,
            W_STRONG,
        );
    }
}

/// 关于页顶部并排链接卡（项目主页 / 使用文档）。
unsafe fn about_topcard(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    icon_id: usize,
    title: &str,
    sub: &str,
    url: u8,
) {
    let id = app.elems.len();
    let hovered = app.hover == Some(id);
    c.sprite(SpriteId::Card, r);
    if hovered {
        c.round_stroke(r, t.accent_line, t.radius_lg, 1);
    }
    let ic = pxv(t, 26);
    let ix = r.left + pxv(t, 16);
    let iy = r.top + (r.bottom - r.top - ic) / 2;
    icons::about_icon(
        c,
        icon_id,
        ix + app.origin_x,
        iy + app.origin_y,
        ic,
        if hovered { t.ink } else { t.ink2 },
    );
    let tx = ix + ic + pxv(t, 12);
    c.text(tx, r.top + pxv(t, 20), title, t.ink, t.font_body, W_STRONG);
    c.text_ellipsis(
        &rc(
            tx,
            r.top + pxv(t, 41),
            r.right - tx - pxv(t, 40),
            pxv(t, 18),
        ),
        sub,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );
    let arrow = "↗";
    let a_sz = c.measure(arrow, pxv(t, 14), W_BODY);
    c.text(
        r.right - pxv(t, 16) - a_sz.cx,
        r.top + (r.bottom - r.top - a_sz.cy) / 2,
        arrow,
        if hovered { t.accent } else { t.ink3 },
        pxv(t, 14),
        W_BODY,
    );
    app.push(ElemKind::Act(Action::OpenUrl(url)), *r, true, true);
}

/// 关于页 56px 行卡：支持与交流 / 更多信息。
unsafe fn about_row(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    icon_id: usize,
    title: &str,
    sub: &str,
    url: u8,
    external: bool,
) {
    let id = app.elems.len();
    let hovered = app.hover == Some(id);
    c.sprite(SpriteId::Card, r);
    if hovered {
        c.round_stroke(r, t.accent_line, t.radius_lg, 1);
    }
    let ic = pxv(t, 21);
    let ix = r.left + pxv(t, 15);
    let iy = r.top + (r.bottom - r.top - ic) / 2;
    icons::about_icon(
        c,
        icon_id,
        ix + app.origin_x,
        iy + app.origin_y,
        ic,
        if hovered { t.ink } else { t.ink2 },
    );
    let tx = ix + ic + pxv(t, 12);
    c.text(tx, r.top + pxv(t, 9), title, t.ink, t.font_body, W_STRONG);
    c.text_ellipsis(
        &rc(
            tx,
            r.top + pxv(t, 30),
            r.right - tx - pxv(t, 40),
            pxv(t, 18),
        ),
        sub,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );
    let arrow = if external { "↗" } else { "›" };
    let a_sz = c.measure(arrow, pxv(t, if external { 14 } else { 16 }), W_BODY);
    c.text(
        r.right - pxv(t, 16) - a_sz.cx,
        r.top + (r.bottom - r.top - a_sz.cy) / 2,
        arrow,
        if hovered { t.accent } else { t.ink3 },
        pxv(t, if external { 14 } else { 16 }),
        W_BODY,
    );
    app.push(ElemKind::Act(Action::OpenUrl(url)), *r, true, true);
}

/// 开源致谢区标题 + 数量 + 全部开源。
unsafe fn about_libhead(c: &Canvas, t: &Theme, w: i32, y: i32) -> i32 {
    let size = pxv(t, 15);
    let title = c.measure("开源致谢", size, W_STRONG);
    let baseline = c.baseline_of(y, size, W_STRONG);
    c.text(0, y, "开源致谢", t.ink, size, W_STRONG);
    let num = "9";
    let ns = c.measure(num, pxv(t, 10), W_STRONG);
    let nw = ns.cx + pxv(t, 14);
    let nh = pxv(t, 20);
    let nx = title.cx + pxv(t, 8);
    c.round_rect(
        &rc(nx, y + (title.cy - nh) / 2, nw, nh),
        t.accent_soft,
        t.accent_line,
        nh / 2,
    );
    c.text_center(
        &rc(nx, y + (title.cy - nh) / 2, nw, nh),
        num,
        t.accent,
        pxv(t, 10),
        W_STRONG,
    );
    let sub_x = nx + nw + pxv(t, 8);
    let sub_sz = pxv(t, 11);
    c.text_baseline_ellipsis(
        &rc(sub_x, 0, (w - pxv(t, 112) - sub_x).max(0), 0),
        baseline,
        "不含 Rust 标准库与传递依赖",
        t.ink3,
        sub_sz,
        W_BODY,
        false,
    );
    let all = "全部开源";
    let all_size = pxv(t, 11);
    let all_sz = c.measure(all, all_size, W_STRONG);
    let ax = w - all_sz.cx;
    // 勾选图标与右侧文字共用同一基线行盒的垂直中心。
    let all_top = baseline - c.baseline_of(0, all_size, W_STRONG);
    let cy = all_top + all_sz.cy / 2;
    c.polyline(
        &[
            (ax - pxv(t, 14), cy - pxv(t, 1)),
            (ax - pxv(t, 11), cy + pxv(t, 2)),
            (ax - pxv(t, 5), cy - pxv(t, 5)),
        ],
        t.ok,
        2,
    );
    c.text_baseline(ax, baseline, all, t.ok, all_size, W_STRONG, false);
    title.cy + pxv(t, 8)
}

/// 开源致谢 60px 库卡。
unsafe fn about_libcard(
    c: &Canvas,
    t: &Theme,
    r: &RECT,
    ox: i32,
    oy: i32,
    name: &str,
    ver: &str,
    sub: &str,
    license: &str,
    copyleft: bool,
    icon_id: usize,
) {
    c.sprite(SpriteId::Card, r);
    let ic = pxv(t, 26);
    let ix = r.left + pxv(t, 18);
    let iy = r.top + (r.bottom - r.top - ic) / 2;
    icons::about_icon(c, icon_id, ix + ox, iy + oy, ic, t.ink2);

    let name_size = t.font_body;
    let nx = ix + ic + pxv(t, 13);
    let name_y = r.top + pxv(t, 9);
    c.text(nx, name_y, name, t.ink, name_size, W_STRONG);
    let n_sz = c.measure(name, name_size, W_STRONG);
    c.mono_text(
        nx + n_sz.cx + pxv(t, 6),
        name_y + pxv(t, 2),
        ver,
        t.ink3,
        pxv(t, 10),
        W_BODY,
    );

    // 许可证徽章（静态信息，整行不可点击）
    let lsize = pxv(t, 9);
    let l_sz = c.measure(license, lsize, W_STRONG);
    let lw = l_sz.cx + pxv(t, 12);
    let lh = pxv(t, 17);
    let lx = r.right - pxv(t, 16) - lw;
    let ly = r.top + (r.bottom - r.top - lh) / 2;
    let (bg, fg, border) = if copyleft {
        (t.warn_soft, t.warn, t.warn_soft)
    } else {
        (t.bg, t.ink2, t.line)
    };
    c.round_rect(&rc(lx, ly, lw, lh), bg, border, pxv(t, 3));
    c.text(
        lx + pxv(t, 6),
        ly + (lh - l_sz.cy) / 2,
        license,
        fg,
        lsize,
        W_STRONG,
    );

    c.text_ellipsis(
        &rc(
            nx,
            r.top + pxv(t, 32),
            (lx - nx - pxv(t, 10)).max(0),
            pxv(t, 17),
        ),
        sub,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );
}

pub(super) unsafe fn about(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let mut y = head(app, c, t, w, 0, "关于", "");
    y += pxv(t, 10);

    y += about_brand(c, t, y) + pxv(t, 16);
    about_meta(c, t, w, y);
    y += pxv(t, 52) + pxv(t, 16);

    // 官方资源：两张并排卡
    let gap = pxv(t, 8);
    let card_w = (w - gap) / 2;
    let card_h = pxv(t, 84);
    about_topcard(
        app,
        c,
        t,
        &rc(0, y, card_w, card_h),
        0,
        "项目主页",
        "源代码、发布与更新日志",
        1,
    );
    about_topcard(
        app,
        c,
        t,
        &rc(card_w + gap, y, card_w, card_h),
        1,
        "使用文档",
        "安装、备份与 PE 使用说明",
        3,
    );
    y += card_h + pxv(t, 18);

    // 支持与交流
    y += widgets::section(c, t, 0, y, w, "支持与交流", true) + pxv(t, 8);
    let row_h = pxv(t, 56);
    let row_gap = pxv(t, 8);
    about_row(
        app,
        c,
        t,
        &rc(0, y, w, row_h),
        2,
        "问题反馈",
        "在 GitHub 提交 Issue",
        2,
        true,
    );
    y += row_h + row_gap;
    about_row(
        app,
        c,
        t,
        &rc(0, y, w, row_h),
        3,
        "参与讨论",
        "在 GitHub Issues 参与讨论",
        4,
        true,
    );
    y += row_h + pxv(t, 12);

    // 更多信息
    y += widgets::section(c, t, 0, y, w, "更多信息", true) + pxv(t, 8);
    about_row(
        app,
        c,
        t,
        &rc(0, y, w, row_h),
        4,
        "更新日志",
        "查看新功能与改进",
        5,
        true,
    );
    y += row_h + row_gap;
    about_row(
        app,
        c,
        t,
        &rc(0, y, w, row_h),
        5,
        "贡献者",
        "感谢所有提交代码、反馈问题与参与讨论的人",
        6,
        true,
    );
    y += row_h + row_gap;
    about_row(
        app,
        c,
        t,
        &rc(0, y, w, row_h),
        15,
        "许可证",
        "PolyForm Noncommercial License 1.0.0 · 禁止商业使用",
        0,
        true,
    );
    y += row_h + pxv(t, 18);

    // 特别感谢：FirPE / WinNew / LetRecovery / 温鑫系统（整行可点，跳官网）
    y += widgets::section(c, t, 0, y, w, "特别感谢", true) + pxv(t, 8);
    for (i, (title, sub, url)) in ABOUT_THANKS.iter().enumerate() {
        about_row(app, c, t, &rc(0, y, w, row_h), 0, title, sub, *url, true);
        y += row_h
            + if i + 1 < ABOUT_THANKS.len() {
                row_gap
            } else {
                pxv(t, 18)
            };
    }

    // 开源致谢：直接铺 9 条卡片
    y += about_libhead(c, t, w, y) + pxv(t, 10);
    let lib_h = pxv(t, 60);
    let lib_gap = pxv(t, 10);
    for (i, (name, ver, sub, license, copyleft, icon_id)) in ABOUT_LIBS.iter().enumerate() {
        about_libcard(
            c,
            t,
            &rc(0, y, w, lib_h),
            app.origin_x,
            app.origin_y,
            name,
            ver,
            sub,
            license,
            *copyleft,
            *icon_id,
        );
        y += lib_h + if i + 1 < ABOUT_LIBS.len() { lib_gap } else { 0 };
    }
    y + pxv(t, 14)
}
