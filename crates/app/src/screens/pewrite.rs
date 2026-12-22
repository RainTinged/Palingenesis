//! “制作启动盘”页及 PE 写入专用常量/辅助（由 screens.rs 拆出，P3 结构整理）。

use super::*;

// ============ 开始（制作启动盘）============
//
// 定稿结构：960×660 面板居中 + 左右两栏（左 480 操作 / 右 380 设备）+ 底部三点。
// 右上角无步骤文字；第几步只由三个圆点表达。
// 下载走 aria2（真实进度，见 state.rs 的 st_dl_*）；写入走 usb::flash。

pub(crate) const ST_IDLE: u8 = 0;
pub(crate) const ST_VLIST: u8 = 1;
pub(crate) const ST_DL: u8 = 2;
pub(crate) const ST_READY: u8 = 3;
pub(crate) const ST_CONFIRM: u8 = 4;
pub(crate) const ST_WRITE: u8 = 5;
pub(crate) const ST_DONE: u8 = 6;
pub(crate) const ST_REBOOT: u8 = 7;
pub(crate) const ST_WERR: u8 = 8;
pub(crate) const ST_DLERR: u8 = 9;
/// 还原空间：确认屏
pub(crate) const ST_RSPACE: u8 = 10;
/// 还原空间：正在清盘 + 格式化
pub(crate) const ST_RSPACE_RUN: u8 = 11;
/// 还原空间：完成
pub(crate) const ST_RSPACE_DONE: u8 = 12;
/// 还原空间：中断
pub(crate) const ST_RSPACE_ERR: u8 = 13;

pub(crate) fn st_kind(app: &AppState) -> u8 {
    // 还原空间属于独立流程（不需要镜像，也不占三步进度），优先级放在最前面：
    // 从其它屏点「还原 U 盘空间」时，版本列表之类的子视图状态不参与判断。
    if app.st_r_ctl.is_some() || app.st_r.is_some() || app.st_r_err.is_some() {
        if app.st_r_err.is_some() {
            return ST_RSPACE_ERR;
        }
        if app.st_r.as_ref().map(|p| p.done).unwrap_or(false) {
            return ST_RSPACE_DONE;
        }
        return ST_RSPACE_RUN;
    }
    if app.st_r_open {
        return ST_RSPACE;
    }
    // 版本列表是子视图：只要打开就先显示它（包括在“已下载但已退出”的首页上打开）
    if app.st_ver_open {
        return ST_VLIST;
    }
    if app.st_exited {
        return ST_IDLE;
    }
    if app.st_step >= 3 {
        return ST_REBOOT;
    }
    if app.st_err == ST_ERR_WRITE {
        return ST_WERR;
    }
    if let Some(w) = &app.st_wr {
        return if w.done { ST_DONE } else { ST_WRITE };
    }
    if app.st_step == 2 {
        return ST_CONFIRM;
    }
    if app.st_err == ST_ERR_DL {
        return ST_DLERR;
    }
    if let Some(d) = &app.st_dl {
        return if d.done { ST_READY } else { ST_DL };
    }
    ST_IDLE
}

/// 设备插图（100% DPI 单位，内部按 DPI 缩放）。state 与 st_kind 同值。
pub(crate) unsafe fn st_device(c: &Canvas, t: &Theme, x: i32, y: i32, w: i32, state: u8, pct: f32) {
    let k = w as f32 / 229.0;
    let u = |v: f32| (v * k).round() as i32;
    let fx = |v: f32| (x as f32 + v * k).round() as i32;
    let fy = |v: f32| (y as f32 + v * k).round() as i32;
    let sw = ((2.0 * k) as i32).max(1);

    // 上/下箭头
    if state == ST_WRITE || state == ST_WERR {
        // 写入中/失败：不画箭头
    } else if state == ST_DONE || state == ST_REBOOT {
        let mut yy = 350.0f32;
        while yy > 338.0 {
            c.line(
                fx(114.0),
                fy(yy),
                fx(114.0),
                fy((yy - 5.0).max(338.0)),
                t.ok,
                sw,
            );
            yy -= 9.0;
        }
        c.polyline(
            &[
                (fx(105.0), fy(340.0)),
                (fx(114.0), fy(331.0)),
                (fx(123.0), fy(340.0)),
            ],
            t.ok,
            sw,
        );
    } else {
        let col = if state == ST_READY || state == ST_CONFIRM {
            t.accent_line
        } else {
            t.line_strong
        };
        let mut yy = 4.0f32;
        while yy < 20.0 {
            c.line(fx(114.0), fy(yy), fx(114.0), fy(yy + 5.0), col, sw);
            yy += 9.0;
        }
        c.polyline(
            &[
                (fx(105.0), fy(22.0)),
                (fx(114.0), fy(31.0)),
                (fx(123.0), fy(22.0)),
            ],
            col,
            sw,
        );
    }

    // 插头 + 本体
    c.round_rect(
        &rc(x + u(83.0), y + u(35.0), u(62.0), u(25.0)),
        0x00FF_FFFF,
        t.ink3,
        u(5.0),
    );
    c.round_rect(
        &rc(x + u(69.0), y + u(60.0), u(91.0), u(260.0)),
        0x00FF_FFFF,
        t.ink2,
        u(17.0),
    );

    // 盘内屏
    let inner = rc(x + u(83.0), y + u(87.0), u(62.0), u(125.0));
    let (fill, line, label, tcol) = match state {
        ST_READY => (t.accent_soft, t.accent_line, "PE 已就绪", t.accent),
        ST_CONFIRM => (t.danger_soft, t.danger_line, "待写入", t.danger),
        ST_DONE | ST_REBOOT => (t.ok_soft, t.ink3, "", t.ok),
        ST_WERR => (t.danger_soft, t.danger_line, "中断", t.danger),
        _ => (t.bg, t.line, "空", t.ink3),
    };
    c.round_rect(&inner, fill, line, u(8.0));

    if state == ST_WRITE {
        let h = ((inner.bottom - inner.top) as f32 * pct / 100.0) as i32;
        if h > 2 {
            let bar = rc(
                inner.left + 1,
                inner.bottom - h,
                inner.right - inner.left - 2,
                h,
            );
            c.round_rect(&bar, t.accent, t.accent, u(7.0));
        }
        let s = format!("{}%", pct.round() as i32);
        let sz = c.measure(&s, t.font_mini, W_STRONG);
        let in_fill = pct >= 25.0;
        let ty = if in_fill {
            inner.bottom - u(22.0) - sz.cy
        } else {
            inner.top + u(22.0)
        };
        c.text(
            inner.left + (inner.right - inner.left - sz.cx) / 2,
            ty,
            &s,
            if in_fill { 0x00FF_FFFF } else { t.accent },
            t.font_mini,
            W_STRONG,
        );
        // 覆盖掉底部矩形边缘的圆角溢出
        c.round_stroke(&inner, line, u(8.0), 1);
    } else if state == ST_DONE || state == ST_REBOOT {
        c.polyline(
            &[
                (inner.left + u(20.0), inner.top + u(52.0)),
                (inner.left + u(27.0), inner.top + u(60.0)),
                (inner.left + u(42.0), inner.top + u(44.0)),
            ],
            t.ok,
            u(3.0),
        );
        let sz = c.measure("启动盘", t.font_mini, W_BODY);
        c.text(
            inner.left + (inner.right - inner.left - sz.cx) / 2,
            inner.top + u(76.0),
            "启动盘",
            t.ok,
            t.font_mini,
            W_BODY,
        );
    } else if state == ST_WERR {
        let cx = inner.left + (inner.right - inner.left) / 2;
        c.line(
            cx - u(7.0),
            inner.top + u(46.0),
            cx + u(7.0),
            inner.top + u(60.0),
            t.danger,
            u(3.0),
        );
        c.line(
            cx + u(7.0),
            inner.top + u(46.0),
            cx - u(7.0),
            inner.top + u(60.0),
            t.danger,
            u(3.0),
        );
        let sz = c.measure("中断", t.font_mini, W_BODY);
        c.text(
            cx - sz.cx / 2,
            inner.top + u(74.0),
            "中断",
            t.danger,
            t.font_mini,
            W_BODY,
        );
    } else {
        let sz = c.measure(label, t.font_mini, W_BODY);
        if label.contains(' ') {
            // 两行：PE 已就绪 / 整盘抹除
            let (a, b) = label.split_once(' ').unwrap_or((label, ""));
            c.text(
                cx_text(inner, a, c, t),
                inner.top + u(26.0),
                a,
                tcol,
                t.font_mini,
                W_STRONG,
            );
            c.text(
                cx_text(inner, b, c, t),
                inner.top + u(46.0),
                b,
                tcol,
                t.font_mini,
                W_STRONG,
            );
        } else {
            c.text(
                cx_text(inner, label, c, t),
                inner.top + u(52.0),
                label,
                tcol,
                t.font_mini,
                W_BODY,
            );
        }
        let _ = sz;
    }

    // LED + 铭牌线
    let led = rc(x + u(107.0), y + u(227.0), u(14.0), u(14.0));
    c.round_rect(
        &led,
        if state == ST_WRITE {
            t.accent_soft
        } else {
            t.bg
        },
        if state == ST_WRITE {
            t.accent
        } else {
            t.line_strong
        },
        u(7.0),
    );
    c.round_rect(
        &rc(x + u(89.0), y + u(256.0), u(50.0), u(6.0)),
        t.line,
        t.line,
        u(3.0),
    );
    c.round_rect(
        &rc(x + u(89.0), y + u(270.0), u(31.0), u(6.0)),
        t.bg,
        t.bg,
        u(3.0),
    );
}

pub(crate) fn cx_text(r: RECT, s: &str, c: &Canvas, t: &Theme) -> i32 {
    r.left + (r.right - r.left - c.measure(s, t.font_mini, W_STRONG).cx) / 2
}

pub(crate) unsafe fn st_wide_btn(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    label: &str,
    variant: BtnVariant,
    enabled: bool,
    action: Action,
) {
    let r = rc(x, y, w, h);

    let id = app.elems.len();
    widgets::button(
        c,
        t,
        &r,
        label,
        variant,
        BtnState {
            hovered: app.hover == Some(id),
            pressed: app.pressed == Some(id),
            enabled,
        },
    );
    app.push(ElemKind::Act(action), r, enabled, true);
}

/// 小号文字链（返回 / 取消之类）。带键盘焦点环；返回占用宽度。
pub(crate) unsafe fn st_link(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    arrow: bool,
    sc: &dyn Fn(i32) -> i32,
    action: Action,
) -> i32 {
    let tw = c.measure(label, t.font_mini, W_STRONG).cx;
    let lead = if arrow { sc(10) } else { 0 };
    let w = lead + tw + sc(6);
    let id = app.elems.len();
    let hov = app.hover == Some(id);
    let focused = app.kbd && app.focus == Some(id);
    if focused {
        c.round_stroke(&rc(x, y - sc(3), w, sc(20)), t.accent, sc(4), sc(1));
    }
    if arrow {
        c.polyline(
            &[
                (x + sc(4), y + sc(5)),
                (x, y + sc(9)),
                (x + sc(4), y + sc(13)),
            ],
            t.accent,
            sc(2),
        );
    }
    c.text(
        x + lead,
        y,
        label,
        if hov { t.ink } else { t.accent },
        t.font_mini,
        W_STRONG,
    );
    app.push(ElemKind::Act(action), rc(x, y, w, sc(18)), true, true);
    w
}

// (st_fs_label 已删除：PE 写入页的格式标签改由下拉项文本直接显示)

pub(crate) unsafe fn st_note(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    text: &str,
    danger: bool,
) {
    let color = if danger { t.danger } else { t.ink3 };
    let lines = widgets::wrap_lines(c, text, t.font_mini, W_BODY, w);
    let lh = c.measure("汉", t.font_mini, W_BODY).cy;
    for (i, ln) in lines.iter().enumerate() {
        c.text(x, y + i as i32 * lh, ln, color, t.font_mini, W_BODY);
    }
}

/// 一个可选的 PE 版本。`mb = 0.0` 表示体积未知（进度条只显示百分比）。
///
/// P3 单一事实源：这些值由 `mock::DL_SYSTEMS` 的 PE 项派生，
/// 不再在 screens.rs 里维护一份相同的 URL/文件/大小/SHA-256。
pub(crate) struct StVer {
    pub name: String,
    /// 下载落盘的文件名
    pub file: String,
    /// 显示用体积（"730 MB" / "—"）
    pub size: String,
    /// 进度换算用的 MB 数（0 = 未知）
    pub mb: f32,
    /// 版本列表里的说明
    pub desc: String,
    /// 首页卡片的副标题
    pub meta: String,
    pub rec: bool,
    /// 下载直链（空 = 暂无，界面禁用「下载 PE」并说明原因）
    pub url: String,
    /// 官方 SHA-256（空 = 没有官方哈希，下载后不显示「已校验」）
    pub sha256: String,
}

pub(crate) fn st_size_mb(s: &str) -> f32 {
    let mut it = s.split_whitespace();
    let n = it.next().and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
    match it.next().map(|u| u.to_ascii_uppercase()).as_deref() {
        Some("GB") => n * 1024.0,
        Some("MB") => n,
        _ => 0.0,
    }
}

/// 由下载清单里的 PE 项派生。这样「下载页」与「PE 写入 / 桌面部署」
/// 的版本、URL、大小、哈希只有一个数据源，不会改了那边忘了这边。
pub(crate) fn st_vers() -> &'static [StVer] {
    static VERS: std::sync::OnceLock<Vec<StVer>> = std::sync::OnceLock::new();
    VERS.get_or_init(|| {
        let mut out = Vec::new();
        for sys in mock::DL_SYSTEMS.iter().filter(|s| s.pe) {
            for v in sys.versions {
                let name = format!("{} {}", v.v, v.build.trim_start_matches('V'));
                let meta = if v.url.is_empty() {
                    format!("{} · 暂无直链", v.size)
                } else {
                    format!("{} · 可从镜像源下载", v.size)
                };
                out.push(StVer {
                    name,
                    file: v.file.to_string(),
                    size: v.size.to_string(),
                    mb: st_size_mb(v.size),
                    desc: format!("第三方维护盘（{}）", v.v),
                    meta,
                    rec: v.rec,
                    url: v.url.to_string(),
                    sha256: v.sha256.to_string(),
                });
            }
        }
        out
    })
}

/// 默认打开「第一个有直链的版本」，这样下载页一进来就能用。
/// 全都没有直链时退回 0。
pub(crate) fn default_st_ver() -> usize {
    st_vers()
        .iter()
        .position(|v| !v.url.is_empty())
        .unwrap_or(0)
}

/// 版本卡（闭合态）：返回高度。
pub(crate) unsafe fn st_ver_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    sc: &dyn Fn(i32) -> i32,
) -> i32 {
    let v = app.pe_sel();
    let entries = app.pe_entries();
    let (name, rec) = (v.name.clone(), v.rec);
    // PE 文件夹里已经有这个文件 → 直接显示“已就绪”，不用等本次会话下载过
    let ready = app.pe_selected_ready() || app.st_dl.as_ref().map(|d| d.done).unwrap_or(false);
    let meta_s = if app.st_dl_live.is_some() {
        match app.st_dl_verified {
            Some(true) => format!("{} · 已下载 · SHA-256 一致", v.size),
            Some(false) => format!("{} · 已下载 · SHA-256 不匹配", v.size),
            None => format!("{} · 已下载（未校验）", v.size),
        }
    } else {
        format!("{} · 本地已存在（未校验）", v.size)
    };
    let meta: String = if ready { meta_s } else { v.meta.clone() };
    let label_y = y + sc(12);
    let name_y = label_y + sc(17);
    let meta_y = name_y + sc(24);
    let div_y = meta_y + sc(21);
    let row_h = sc(38);
    let pick_h = sc(36);
    let h = div_y - y + row_h + pick_h;
    c.round_rect(&rc(x, y, w, h), t.surface, t.line, sc(6));
    c.text(x + sc(14), label_y, "镜像版本", t.ink3, t.font_mini, W_BODY);
    c.text(x + sc(14), name_y, &name, t.ink, t.font_strong, W_STRONG);
    let nw = c.measure(&name, t.font_strong, W_STRONG).cx;
    if v.custom {
        widgets::badge(
            c,
            t,
            x + sc(14) + nw + sc(7),
            name_y + sc(1),
            "自选",
            BadgeKind::Accent,
        );
    } else if v.local {
        widgets::badge(
            c,
            t,
            x + sc(14) + nw + sc(7),
            name_y + sc(1),
            "本地",
            BadgeKind::Neutral,
        );
    } else if rec {
        widgets::badge(
            c,
            t,
            x + sc(14) + nw + sc(7),
            name_y + sc(1),
            "推荐",
            BadgeKind::Accent,
        );
    }
    c.text(x + sc(14), meta_y, &meta, t.ink2, t.font_mini, W_BODY);
    c.line(x, div_y, x + w, div_y, t.line, 1);
    let row = rc(x, div_y, w, row_h);
    let id = app.elems.len();
    if app.hover == Some(id) {
        c.round_rect(&row, t.accent_soft, t.accent_soft, sc(5));
    }
    let cnt = entries.len();
    c.text(
        x + sc(14),
        div_y + (row_h - c.measure("汉", t.font_mini, W_STRONG).cy) / 2,
        &format!("全部版本（{cnt}）"),
        t.accent,
        t.font_mini,
        W_STRONG,
    );
    // chevron ›
    let cxr = x + w - sc(18);
    let cyr = div_y + row_h / 2;
    c.polyline(
        &[
            (cxr - sc(2), cyr - sc(4)),
            (cxr + sc(2), cyr),
            (cxr - sc(2), cyr + sc(4)),
        ],
        t.accent,
        sc(2),
    );
    app.push(ElemKind::Act(Action::StVerToggle), row, true, true);
    // 第二行：不依赖 PE 文件夹自动识别，自己从任意位置选 ISO 镜像
    let pick_y = div_y + row_h;
    c.line(x, pick_y, x + w, pick_y, t.line, 1);
    let prow = rc(x, pick_y, w, pick_h);
    let pid = app.elems.len();
    if app.hover == Some(pid) {
        c.round_rect(&prow, t.accent_soft, t.accent_soft, sc(5));
    }
    c.text(
        x + sc(14),
        pick_y + (pick_h - c.measure("汉", t.font_mini, W_STRONG).cy) / 2,
        "选择本地镜像…",
        t.accent,
        t.font_mini,
        W_STRONG,
    );
    let pcxr = x + w - sc(18);
    let pcyr = pick_y + pick_h / 2;
    c.polyline(
        &[
            (pcxr - sc(2), pcyr - sc(4)),
            (pcxr + sc(2), pcyr),
            (pcxr - sc(2), pcyr + sc(4)),
        ],
        t.accent,
        sc(2),
    );
    app.push(ElemKind::Act(Action::StPickIso), prow, true, true);
    h
}

pub(crate) unsafe fn st_error_text(app: &AppState) -> String {
    if let Some(e) = &app.pe_wr_err {
        e.clone()
    } else if let Some(ctl) = &app.pe_ctl {
        ctl.snapshot().err.unwrap_or_else(|| "写入中断".into())
    } else {
        "写入中断".into()
    }
}

/// 秒 → 「2 分 10 秒」/「45 秒」。
pub(crate) fn fmt_dur(secs: u64) -> String {
    if secs >= 60 {
        format!("{} 分 {} 秒", secs / 60, secs % 60)
    } else {
        format!("{secs} 秒")
    }
}

pub(crate) fn pe_disk_label(app: &AppState) -> String {
    match app.pe_disks.as_ref().and_then(|l| l.get(app.pe_disk)) {
        Some(d) => d.label(),
        None if app.pe_scanning && app.pe_disks.is_none() => "正在扫描 U 盘…".into(),
        // 非管理员时打不开 \\.\PhysicalDriveN（错误 5），扫描结果必然是空列表。
        // 这时不能说“未插入”，要直接告诉用户原因（PE 里是 SYSTEM，不受影响）。
        None if !palingenesis_core::is_admin() => "需要管理员权限才能读取磁盘".into(),
        None => "未检测到可移动磁盘".into(),
    }
}

pub(crate) fn pe_disk_sub(app: &AppState) -> String {
    match app.pe_disks.as_ref().and_then(|l| l.get(app.pe_disk)) {
        Some(d) => d.sub_label(),
        None => "插好 U 盘后点「重新扫描」".into(),
    }
}

pub(crate) fn pe_has_disk(app: &AppState) -> bool {
    app.pe_disks
        .as_ref()
        .map(|l| !l.is_empty())
        .unwrap_or(false)
}

/// 只有 ISO / IMG 这类可引导磁盘镜像才能原样写盘；WIM/ESD 需先制作成 ISO。
pub(crate) fn pe_image_writable(app: &AppState) -> bool {
    let p = app.pe_iso_path();
    match std::path::Path::new(&p)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        Some(e) => matches!(e.as_str(), "iso" | "img" | "raw"),
        None => false,
    }
}

pub unsafe fn start(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let sc = |v: i32| t.px(v);
    let view_h = app.viewport.bottom - app.viewport.top;
    let h_avail = view_h - t.content_top;

    // 灰底铺满内容区
    c.fill(
        &rc(
            -t.content_side,
            -t.content_top,
            w + t.content_side * 2,
            h_avail,
        ),
        t.bg,
    );

    // 面板（窗口小时铺满内容区；设计上限 768×448）
    let pw = sc(768).min(w - sc(12) * 2);
    let ph = sc(480).min(h_avail - sc(12) * 2);
    let px = (w - pw) / 2;
    // 在内容区 [viewport.top, viewport.bottom] 里居中：origin 已含 content_top，
    // 这里必须减掉，否则卡片会被 content_top 顶下去，上下留白不等。
    let py = ((view_h - ph) / 2 - t.content_top).max(0);
    let panel = rc(px, py, pw, ph);
    c.round_rect(&panel, t.surface, t.line, sc(11));
    c.round_stroke(&rc(px, py + 1, pw, ph - 2), 0x00F0_F0F0, sc(11), 1);

    let narrow = pw < sc(640);
    let padx = if narrow { sc(22) } else { sc(34) };
    let pady = if narrow { sc(20) } else { sc(29) };
    let gap = if narrow { sc(28) } else { sc(45) };
    let dev_w = ((pw as f32 * 0.30) as i32).clamp(sc(160), sc(229));
    let lw = (pw - padx * 2 - gap - dev_w).max(sc(280));
    let lx = px + padx;
    let in_h = ph - pady * 2;

    let kind = st_kind(app);

    // ---- 左栏内容 ----
    // 先算总高度，再垂直居中
    let title = match kind {
        ST_IDLE => "先做一个启动 U 盘",
        ST_VLIST => "",
        ST_DL => "正在下载 PE",
        ST_READY => "PE 已就绪",
        ST_CONFIRM => "写入 U 盘",
        ST_WRITE => "正在写入",
        ST_DONE => "启动盘已就绪",
        ST_REBOOT => "重启并选择 U 盘",
        ST_WERR => "写入中断",
        ST_RSPACE => "还原 U 盘空间",
        ST_RSPACE_RUN => "正在还原 U 盘",
        ST_RSPACE_DONE => "已还原为普通 U 盘",
        ST_RSPACE_ERR => "还原中断",
        _ => "下载中断",
    };
    let lead = match kind {
        ST_IDLE => "PE 会先下载到电脑，再写进这块 U 盘。",
        ST_DL => "下载完再写进这块 U 盘。",
        ST_READY => {
            if app.st_dl_live.is_some() {
                "镜像已经下载完成，可以写进 U 盘了。"
            } else {
                "镜像已在本地，可以写进 U 盘了。"
            }
        }
        ST_CONFIRM => "确认之后，这块 U 盘会被重建为启动盘。",
        ST_WRITE => "不要拔出 U 盘，也不要断电或休眠。",
        ST_DONE => "PE 已经写进这块盘。",
        ST_REBOOT => "让这台电脑从 U 盘启动，就能进入 PE。",
        ST_WERR => "写入中途断开，这块盘现在不能用来启动。",
        ST_DLERR => "下载中断了。已下载的部分还在，可以继续。",
        ST_RSPACE => "清掉启动盘结构，恢复成一块普通的空盘。",
        ST_RSPACE_RUN => "重新分区并格式化，不要拔出 U 盘。",
        ST_RSPACE_DONE => "这块盘现在可以像普通 U 盘一样存文件了。",
        ST_RSPACE_ERR => "还原中途失败，这块盘现在不可用。",
        _ => "",
    };
    let th = if title.is_empty() {
        0
    } else {
        c.measure(title, sc(27).max(t.font_title), W_TITLE).cy
    };
    let lhgt = c.measure("汉", t.font_body, W_BODY).cy;

    // 左侧固定锚点：所有步骤的标题停在同一高度，切屏不上下跳。
    // 代价是内容短的屏下方会空一些，比“标题跳动”更容易接受。
    let anchor = py + pady + sc(42) - 3;
    let mut y = anchor;

    // 切屏动画：新内容从侧边滑入（+1 向左、-1 向右），裁在面板内
    let prog = app
        .slide_t0
        .map(|t| (t.elapsed().as_millis() as f32 / app.slide_ms as f32).min(1.0))
        .unwrap_or(1.0);
    let ease = if prog < 1.0 {
        // smoothstep：两端都慢，避免第一帧就跳掉一大半（之前用 ease-out，看着像卡一下）
        let p = prog;
        p * p * (3.0 - 2.0 * p)
    } else {
        1.0
    };
    let dx = if prog < 1.0 {
        (app.slide_dir as f32 * (pw - padx * 2) as f32 * (1.0 - ease)) as i32
    } else {
        0
    };
    let clip = c.clip(&panel);
    let old_org = c.set_origin(app.origin_x + dx, app.origin_y);

    if kind != ST_VLIST {
        c.text(lx, y, title, t.ink, sc(27).max(t.font_title), W_TITLE);
        y += th;
        if !lead.is_empty() {
            y += sc(8);
            c.text(lx, y, lead, t.ink2, t.font_body, W_BODY);
            y += lhgt;
        }
    }

    let dev_h = (352.0 * dev_w as f32 / 229.0) as i32;
    let dev_x = px + pw - padx - dev_w;
    let dev_y = py + pady + (in_h - dev_h) / 2 - sc(20) - 3;

    // ---- 各屏 ----
    match kind {
        ST_IDLE => {
            y += sc(22);
            let has_img =
                app.pe_selected_ready() || app.st_dl.as_ref().map(|d| d.done).unwrap_or(false);
            let ch = st_ver_card(app, c, t, lx, y, lw, &sc);
            y += ch + sc(18);
            // 「还原 U 盘空间」放在主流程说明行的右侧：不额外占高度，也不会被挤到面板
            // 底部跟步骤点叠在一起（它是次级操作，不该和主按钮抢视觉重心）。
            let restore_lbl = "还原 U 盘空间";
            let restore_w = c.measure(restore_lbl, t.font_mini, W_STRONG).cx + sc(6);
            let note_w = (lw - restore_w - sc(18)).max(sc(140));
            if has_img {
                // 退出过流程 / PE 文件夹里已有：直接继续，不重复下载
                st_wide_btn(
                    app,
                    c,
                    t,
                    lx,
                    y,
                    lw,
                    sc(43),
                    "继续：镜像已就绪",
                    BtnVariant::Primary,
                    true,
                    Action::StDownload,
                );
                y += sc(43) + sc(18);
                st_note(
                    c,
                    t,
                    lx,
                    y,
                    note_w,
                    "镜像已在本地，继续会直接进入选盘。",
                    false,
                );
            } else {
                let v = app.pe_sel();
                let has_src = !v.url.is_empty();
                st_wide_btn(
                    app,
                    c,
                    t,
                    lx,
                    y,
                    lw,
                    sc(43),
                    "下载 PE",
                    BtnVariant::Primary,
                    has_src,
                    Action::StDownload,
                );
                y += sc(43) + sc(18);
                if has_src {
                    st_note(
                        c,
                        t,
                        lx,
                        y,
                        note_w,
                        "下载不会动 U 盘，也不会改这台电脑的设置。",
                        false,
                    );
                } else {
                    st_note(
                        c, t, lx, y, note_w,
                        "这个版本还没有下载直链，按钮已禁用。把 PE 镜像放进 PE 文件夹会自动识别，也可以点上方「选择本地镜像…」。",
                        true,
                    );
                }
            }
            // 和说明同一基线：右侧文字链，点进去是还原确认页（那页会写清会清空数据）
            let note_lh = c.measure("汉", t.font_mini, W_BODY).cy;
            st_link(
                app,
                c,
                t,
                lx + lw - restore_w,
                y + (note_lh - sc(18)) / 2,
                restore_lbl,
                false,
                &sc,
                Action::StRestoreOpen,
            );
        }
        ST_VLIST => {
            // 标题（与其它屏同一基线），版本总数放同一行右侧
            let entries = app.pe_entries();
            let tsz = sc(27).max(t.font_title);
            c.text(lx, y, "选择 PE 版本", t.ink, tsz, W_TITLE);
            let th = c.measure("选择 PE 版本", tsz, W_TITLE).cy;
            let cnt = format!("共 {} 个", entries.len());
            let ch = c.measure(&cnt, t.font_mini, W_BODY).cy;
            c.text_right(
                lx + lw,
                y + (th - ch) / 2,
                &cnt,
                t.ink3,
                t.font_mini,
                W_BODY,
                false,
            );
            y += th + sc(10);
            // 列表：最多显示 4 行，超出时内部滚动（带 4px 滚动条）
            let pitch = sc(48);
            let rh = pitch - sc(4);
            let n_rows = entries.len() as i32;
            let max_h = 4 * rh + t.px(12) + t.px(8);
            let mut scroll = app.pe_list.scroll;
            // 待选版本存的是稳定路径；每帧按当前列表重定位一次（列表刷新后下标可能变化）。
            let pending_idx = app.st_ver_pending_index();
            let mut l = list_box(t, y, lw, n_rows, rh, max_h, &mut scroll);
            if app.pe_list_reveal {
                let sel = pending_idx.unwrap_or(app.st_ver) as i32;
                let row_top = l.pad + sel * (rh + l.gap);
                let view_h = l.h - l.pad * 2;
                if row_top < scroll + l.pad {
                    scroll = row_top - l.pad;
                } else if row_top + rh > scroll + l.pad + view_h {
                    scroll = row_top + rh - l.pad - view_h;
                }
                scroll = scroll.clamp(0, l.max_scroll);
                app.pe_list_reveal = false;
            }
            l.scroll = scroll;
            app.pe_list.scroll = scroll;
            app.pe_list.rect = rc(
                lx + l.view.left,
                l.view.top,
                l.view.right - l.view.left,
                l.view.bottom - l.view.top,
            );
            app.pe_list.max = l.max_scroll;
            app.pe_list.active = l.max_scroll > 0;
            c.round_rect(&rc(lx, y, lw, l.h), t.card, t.line, sc(6));

            let rd = t.px(16);
            let nlh = c.measure("汉", t.font_caption, W_STRONG).cy;
            let dlh = c.measure("汉", t.font_mini, W_BODY).cy;
            let gap = sc(2);
            let clip = if l.max_scroll > 0 {
                Some(c.clip(&rc(
                    lx + l.view.left,
                    l.view.top,
                    l.view.right - l.view.left,
                    l.view.bottom - l.view.top,
                )))
            } else {
                None
            };
            for (i, v) in entries.iter().enumerate() {
                let rt = l.row_top(i as i32);
                if rt + rh <= l.view.top || rt >= l.view.bottom {
                    continue;
                }
                let r = rc(lx + l.pad, rt, l.content_w, rh);
                let id = app.elems.len();
                let on = pending_idx.unwrap_or(app.st_ver) == i;
                let hov = app.hover == Some(id);
                if on || hov {
                    c.round_rect(
                        &r,
                        t.accent_soft,
                        if on { t.accent_line } else { t.accent_soft },
                        sc(5),
                    );
                }
                let ty = r.top + (rh - nlh - gap - dlh) / 2;
                widgets::radio(c, t, r.left + sc(10), r.top + (rh - rd) / 2, on);
                let desc = if std::path::Path::new(&v.path).is_file() {
                    format!("{} · 已存在", v.desc)
                } else {
                    v.desc.clone()
                };
                c.text(
                    r.left + sc(34),
                    ty,
                    &v.name,
                    t.ink,
                    t.font_caption,
                    if on { W_STRONG } else { W_BODY },
                );
                c.text_right(
                    r.right - sc(10),
                    ty + (nlh - dlh) / 2,
                    &v.size,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                    true,
                );
                c.text(
                    r.left + sc(34),
                    ty + nlh + gap,
                    &desc,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                );
                // 命中区裁到可视盒：滚出去的行不可点
                let vt = rt.max(l.view.top);
                let vb = (rt + rh).min(l.view.bottom);
                app.push(
                    ElemKind::Act(Action::StVerPick(i)),
                    rc(r.left, vt, r.right - r.left, vb - vt),
                    true,
                    true,
                );
            }
            if let Some(clip) = clip {
                c.restore_clip(clip);
            }
            list_scrollbar(app, c, t, &l, lx, lw, SbarKind::PeList);
            y += l.h + sc(12);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "换版本会清空下载进度；也可在下方选择本地 ISO 镜像。",
                false,
            );
            y += sc(15) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "用这个版本",
                BtnVariant::Primary,
                true,
                Action::StVerUse,
            );
            y += sc(43) + sc(8);
            let half = (lw - sc(8)) / 2;
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                half,
                sc(40),
                "选择本地镜像…",
                BtnVariant::Ghost,
                true,
                Action::StPickIso,
            );
            st_wide_btn(
                app,
                c,
                t,
                lx + half + sc(8),
                y,
                half,
                sc(40),
                "返回",
                BtnVariant::Ghost,
                true,
                Action::StVerToggle,
            );
        }
        ST_DL => {
            let live = app.st_dl_snap().unwrap_or_default();
            let pct = app.st_dl.as_ref().map(|p| p.pct).unwrap_or(live.pct);
            let v = app.pe_sel();
            y += sc(20);
            let big = format!("{}%", pct.round() as i32);
            c.text(lx, y, &big, t.ink, sc(35), W_TITLE);
            let bw = c.measure(&big, sc(35), W_TITLE).cx;
            // 真实字节数（aria2 读数）；没有总长时才退回按版本体积估算
            let bytes = if live.total > 0 {
                format!("{} / {}", bytes_text(live.bytes), bytes_text(live.total))
            } else if v.mb > 0.0 {
                format!("{:.0} MB / {}", pct / 100.0 * v.mb, v.size)
            } else {
                "—".to_string()
            };
            c.mono_text(
                lx + bw + sc(10),
                y + sc(16),
                &bytes,
                t.ink2,
                t.font_mini,
                W_BODY,
            );
            y += sc(44) + sc(14);
            widgets::progress(c, t, &rc(lx, y, lw, sc(7)), pct, t.accent);
            y += sc(8) + sc(18);
            // 速度 / 剩余：全部来自 aria2 实时读数；暂停时不再显示旧速度
            let paused = app.st_paused;
            let speed = if paused {
                "—".to_string()
            } else {
                speed_text(live.speed)
            };
            let eta = if paused {
                "已暂停".to_string()
            } else {
                live.eta.as_deref().map(aria_eta_text).unwrap_or_else(|| {
                    if live.speed > 0 && live.total > live.bytes {
                        fmt_dur((live.total - live.bytes) / live.speed.max(1))
                    } else {
                        "—".to_string()
                    }
                })
            };
            c.text(lx, y, "速度", t.ink3, t.font_mini, W_BODY);
            c.text(lx, y + sc(16), &speed, t.ink, t.font_caption, W_STRONG);
            c.text(lx + sc(120), y, "剩余", t.ink3, t.font_mini, W_BODY);
            c.text(
                lx + sc(120),
                y + sc(16),
                &eta,
                t.ink,
                t.font_caption,
                W_STRONG,
            );
            y += sc(18) + sc(34);
            let half = (lw - sc(10)) / 2;
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                half,
                sc(43),
                if paused { "继续" } else { "暂停" },
                BtnVariant::Ghost,
                !live.done,
                Action::StPauseDl,
            );
            st_wide_btn(
                app,
                c,
                t,
                lx + half + sc(10),
                y,
                half,
                sc(43),
                "取消下载",
                BtnVariant::Ghost,
                true,
                Action::StCancelDl,
            );
            y += sc(43) + sc(16);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "关掉软件也不会丢，下次打开接着下（aria2 断点续传）。",
                false,
            );
        }
        ST_READY => {
            y += sc(20);
            // 回执：只有真的和官方 SHA-256 一致才说“校验通过”
            let (title, fg, bg) = match app.st_dl_verified {
                Some(true) => ("下载完成，SHA-256 校验通过".to_string(), t.ok, t.ok_soft),
                Some(false) => (
                    "下载完成，但 SHA-256 不匹配".to_string(),
                    t.danger,
                    t.danger_soft,
                ),
                None if app.st_dl_live.is_none() => (
                    "本地镜像（未提供官方 SHA-256，未校验）".to_string(),
                    t.warn,
                    t.warn_soft,
                ),
                None => (
                    "下载完成（未提供官方 SHA-256，未校验）".to_string(),
                    t.warn,
                    t.warn_soft,
                ),
            };
            let r = rc(lx, y, lw, sc(36));
            c.round_rect(&r, bg, bg, sc(6));
            // 圆点和文字按同一中线对齐（之前固定 y+9 / y+10，字体高度一变就歪）
            let box_h = sc(36);
            let dot = sc(18);
            let th = c.measure(&title, t.font_body, W_STRONG).cy;
            c.round_rect(
                &rc(lx + sc(12), y + (box_h - dot) / 2, dot, dot),
                fg,
                fg,
                dot / 2,
            );
            c.text_ellipsis(
                &rc(
                    lx + sc(38),
                    y + (box_h - th) / 2,
                    (lw - sc(38) - sc(12)).max(0),
                    th,
                ),
                &title,
                fg,
                t.font_body,
                W_STRONG,
                false,
            );
            y += sc(36) + sc(12);
            // 文件卡三行：文件名 / 版本名·体积 / 落盘路径（只看文件名分不清版本）
            let f = rc(lx, y, lw, sc(74));
            c.round_rect(&f, t.surface, t.line, sc(6));
            let v = app.pe_sel();
            c.mono_text(lx + sc(14), y + sc(10), &v.file, t.ink, t.font_mini, W_BODY);
            c.text(
                lx + sc(14),
                y + sc(30),
                &format!("{} · {}", v.name, v.size),
                t.ink2,
                t.font_mini,
                W_STRONG,
            );
            let dir = std::path::Path::new(&v.path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let dir_text = if dir.is_empty() || dir.ends_with('\\') {
                dir
            } else {
                format!("{dir}\\")
            };
            c.text_ellipsis(
                &rc(lx + sc(14), y + sc(50), (lw - sc(28)).max(0), sc(16)),
                &dir_text,
                t.ink3,
                t.font_mini,
                W_BODY,
                false,
            );
            y += sc(74) + sc(16);
            // 主操作 +（有下载源时）重新下载；本地镜像没得“重新下载”
            let has_url = !v.url.is_empty();
            let redo_w = sc(110);
            let main_w = if has_url {
                (lw - redo_w - sc(8)).max(sc(200))
            } else {
                lw
            };
            let can_write = app.st_dl_verified != Some(false);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                main_w,
                sc(43),
                "下一步：写入 U 盘",
                BtnVariant::Primary,
                can_write,
                Action::StNext,
            );
            if has_url {
                st_wide_btn(
                    app,
                    c,
                    t,
                    lx + lw - redo_w,
                    y,
                    redo_w,
                    sc(43),
                    "重新下载",
                    BtnVariant::Ghost,
                    true,
                    Action::StRedownload,
                );
            }
            // 退出整个流程（镜像保留，下次可继续）
            st_link(
                app,
                c,
                t,
                lx,
                y + sc(43) + sc(3),
                "取消制作",
                false,
                &sc,
                Action::StExit,
            );
        }
        ST_CONFIRM => {
            y += sc(12);
            let has = pe_has_disk(app);
            let admin = palingenesis_core::is_admin();
            if !has {
                let r = rc(lx, y, lw, sc(64));
                c.round_rect(&r, t.warn_soft, t.warn, sc(6));
                let title = if admin {
                    "未检测到可移动磁盘"
                } else {
                    "需要管理员权限才能读取磁盘"
                };
                c.text(
                    lx + sc(14),
                    y + sc(10),
                    title,
                    t.warn,
                    t.font_caption,
                    W_STRONG,
                );
                let sub = if admin {
                    "插好 U 盘后点「重新扫描」，或换一个 USB 接口。"
                } else {
                    "以管理员身份重启后，才能枚举并写入 U 盘。"
                };
                c.text(lx + sc(14), y + sc(30), sub, t.ink2, t.font_mini, W_BODY);
                y += sc(64) + sc(12);
                if admin {
                    st_wide_btn(
                        app,
                        c,
                        t,
                        lx,
                        y,
                        sc(140),
                        sc(40),
                        "重新扫描",
                        BtnVariant::Ghost,
                        true,
                        Action::StRescan,
                    );
                } else {
                    st_wide_btn(
                        app,
                        c,
                        t,
                        lx,
                        y,
                        sc(180),
                        sc(40),
                        "以管理员身份重启",
                        BtnVariant::Primary,
                        true,
                        Action::StElevate,
                    );
                }
                y += sc(40) + sc(8);
                if admin && !app.pe_scanning {
                    st_note(
                        c,
                        t,
                        lx,
                        y,
                        lw,
                        "如果 U 盘已经插好，可能是接口供电不足，换一个后置 USB 口再试。",
                        false,
                    );
                }
            } else {
                // 当前目标设备（单目标时就是唯一一块）
                c.text(lx, y + sc(1), "USB 驱动器", t.ink, t.font_body, W_STRONG);
                let nw = c.measure("USB 驱动器", t.font_body, W_STRONG).cx;
                let label = pe_disk_label(app);
                c.text(
                    lx + nw + sc(10),
                    y + sc(3),
                    &label,
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                );
                let bw = c.measure("整盘写入", t.font_mini, W_STRONG).cx + 14;
                widgets::badge(c, t, lx + lw - bw, y, "整盘写入", BadgeKind::Bad);
                let sub = pe_disk_sub(app);
                c.text(lx, y + sc(24), &sub, t.ink3, t.font_mini, W_BODY);
                y += sc(41) + sc(8);

                // 多于一块盘时给可选列表
                if let Some(list) = app.pe_disks.clone() {
                    if list.len() > 1 {
                        let rh = sc(30);
                        let boxr = rc(lx, y, lw, rh * list.len() as i32 + sc(6));
                        c.round_rect(&boxr, t.card, t.line, sc(6));
                        for (i, d) in list.iter().enumerate() {
                            let r = rc(lx + sc(4), y + sc(3) + i as i32 * rh, lw - sc(8), rh);
                            let id = app.elems.len();
                            let on = app.pe_disk == i;
                            if on || app.hover == Some(id) {
                                c.round_rect(
                                    &r,
                                    t.accent_soft,
                                    if on { t.accent_line } else { t.accent_soft },
                                    sc(5),
                                );
                            }
                            widgets::radio(c, t, r.left + sc(8), r.top + sc(7), on);
                            c.text(
                                r.left + sc(32),
                                r.top + sc(7),
                                &d.label(),
                                t.ink,
                                t.font_mini,
                                if on { W_STRONG } else { W_BODY },
                            );
                            app.push(ElemKind::Act(Action::StPickDisk(i)), r, true, true);
                        }
                        y += rh * list.len() as i32 + sc(6) + sc(10);
                    }
                }

                // 固定参数：只读
                c.line(lx, y, lx + lw, y, t.line, 1);
                y += sc(9);
                let fs_label = if app.pe_data_fs == 1 { "exFAT" } else { "NTFS" };
                for (i, (k, v)) in [
                    ("布局", "FAT32 + 数据区"),
                    ("数据区", fs_label),
                    ("引导", "UEFI + Legacy"),
                ]
                .iter()
                .enumerate()
                {
                    let cx = lx + i as i32 * sc(158);
                    c.text(cx, y, k, t.ink3, t.font_mini, W_BODY);
                    c.text(cx, y + sc(15), v, t.ink, t.font_caption, W_STRONG);
                }
                y += sc(32) + sc(12);

                // 数据分区文件系统（引导区固定 FAT32）：一行内选，避免把确认页撑高
                let fs_y = y;
                c.text(
                    lx,
                    fs_y + sc(9),
                    "数据分区文件系统",
                    t.ink2,
                    t.font_mini,
                    W_STRONG,
                );
                let opt_x = lx + sc(132);
                let opt_w = sc(90);
                let rd = t.px(16);
                for (i, lab) in ["NTFS", "exFAT"].iter().enumerate() {
                    let r = rc(opt_x + i as i32 * (opt_w + sc(8)), fs_y, opt_w, sc(32));
                    let on = app.pe_data_fs as usize == i;
                    c.round_rect(
                        &r,
                        if on { t.accent_soft } else { t.card },
                        // 未选中也用稍深的描边，否则白底盒子的边界会“看起来更小”
                        if on { t.accent_line } else { t.line_strong },
                        sc(6),
                    );
                    // 单选圆点和文字都按同一行中线居中（粗体/常规字的字高不同）
                    let row_cy = r.top + sc(32) / 2;
                    let weight = if on { W_STRONG } else { W_BODY };
                    let th = c.measure(lab, t.font_mini, weight).cy;
                    widgets::radio(c, t, r.left + sc(8), row_cy - rd / 2, on);
                    c.text(
                        r.left + sc(28),
                        row_cy - th / 2,
                        lab,
                        if on { t.ink } else { t.ink2 },
                        t.font_mini,
                        weight,
                    );
                    app.push(ElemKind::Act(Action::StPickFs(i as u8)), r, true, true);
                }
                y += sc(32) + sc(12);

                let img_ok = pe_image_writable(app);
                if !admin {
                    let r = rc(lx, y, lw, sc(38));
                    c.round_rect(&r, t.warn_soft, t.warn, sc(6));
                    c.text(
                        lx + sc(12),
                        y + sc(10),
                        "需要管理员权限才能写入磁盘",
                        t.warn,
                        t.font_mini,
                        W_STRONG,
                    );
                    let lw2 = c.measure("以管理员身份重启", t.font_mini, W_STRONG).cx;
                    st_link(
                        app,
                        c,
                        t,
                        lx + lw - sc(14) - lw2,
                        y + sc(10),
                        "以管理员身份重启",
                        true,
                        &sc,
                        Action::StElevate,
                    );
                    y += sc(38) + sc(10);
                }
                // 不可写盘的原因单独占一行，避免和右下的「上一步 / 取消制作」挤在一起
                if !img_ok {
                    let r = rc(lx, y, lw, sc(38));
                    c.round_rect(&r, t.danger_soft, t.danger_line, sc(6));
                    c.text_ellipsis(
                        &rc(lx + sc(12), y + sc(10), lw - sc(24), sc(18)),
                        "WIM/ESD 不能原样写入 U 盘；请改用可启动的 ISO",
                        t.danger,
                        t.font_mini,
                        W_STRONG,
                        false,
                    );
                    y += sc(38) + sc(10);
                }

                let row = rc(lx, y, lw, sc(42));
                let id = app.elems.len();
                c.round_rect(
                    &row,
                    t.card,
                    if app.hover == Some(id) {
                        t.danger
                    } else {
                        t.line
                    },
                    sc(6),
                );
                let chk = t.px(18);
                let row_cy = y + sc(42) / 2;
                let th = c.measure("汉", t.font_mini, W_BODY).cy;
                widgets::checkbox(c, t, lx + sc(12), row_cy - chk / 2, app.st_ok, true);
                c.text(
                    lx + sc(12) + chk + sc(8),
                    row_cy - th / 2,
                    "U 盘内数据已备份，同意整盘写入",
                    t.ink,
                    t.font_mini,
                    W_BODY,
                );
                app.push(ElemKind::Act(Action::StToggleOk), row, true, true);
                y += sc(42) + sc(16);

                let hash_ok = app.st_dl_verified != Some(false);
                let ok = app.st_ok && admin && img_ok && hash_ok;
                st_wide_btn(
                    app,
                    c,
                    t,
                    lx,
                    y,
                    sc(120),
                    sc(43),
                    "开始写入",
                    if ok {
                        BtnVariant::Danger
                    } else {
                        BtnVariant::Ghost
                    },
                    ok,
                    Action::StStartWrite,
                );
                let hint = if !admin {
                    "先以管理员身份重启"
                } else if !hash_ok {
                    "镜像 SHA-256 不匹配，禁止写入"
                } else if !app.st_ok {
                    "先勾选确认"
                } else {
                    ""
                };
                let hint_w = (lw - sc(132) - sc(150)).max(0);
                c.text_ellipsis(
                    &rc(lx + sc(132), y + sc(12), hint_w, sc(18)),
                    hint,
                    t.danger,
                    t.font_mini,
                    W_BODY,
                    false,
                );
                let by = y + (sc(43) - sc(18)) / 2;
                let exit_w = c.measure("取消制作", t.font_mini, W_STRONG).cx + sc(6);
                let back_w = c.measure("上一步", t.font_mini, W_STRONG).cx + sc(10) + sc(6);
                let gap = sc(16);
                st_link(
                    app,
                    c,
                    t,
                    lx + lw - exit_w,
                    by,
                    "取消制作",
                    false,
                    &sc,
                    Action::StExit,
                );
                st_link(
                    app,
                    c,
                    t,
                    lx + lw - exit_w - gap - back_w,
                    by,
                    "上一步",
                    true,
                    &sc,
                    Action::StReset,
                );
            }
        }
        ST_WRITE => {
            let live = app.pe_ctl.as_ref().map(|c| c.snapshot());
            let pct = app.st_wr.as_ref().map(|p| p.pct).unwrap_or(0.0);
            let phase = live.as_ref().and_then(|l| l.phase);
            y += sc(18);
            // 阶段文案按真实写入流程：生产路径（flash_pe 复制 ISO 内容）与保留的
            // 原样写盘 API（flash 逐扇区写镜像 + SHA-256 回读）共用这套通用描述。
            // 旧的「分区与格式化 / 复制 PE 文件 / 写入引导」只符合前者，且用 pct 阈值
            // 硬猜阶段（8% 才刚进入复制就被标成完成）。现在直接读 core 的 live.phase。
            let phases: [(&str, &str); 3] = [
                ("准备目标盘", "锁定卷并核对写入目标"),
                ("写入启动盘", "复制或原样写入镜像内容"),
                ("完成引导与校验", "UEFI / Legacy · 回读校验"),
            ];
            let rows = flash_write_row_states(phase, pct);
            for (i, (name, sub)) in phases.iter().enumerate() {
                let (done, run) = rows[i];
                let cy = y + i as i32 * sc(44);
                if i > 0 {
                    c.line(lx, cy, lx + lw, cy, 0x00F0_F1F3, 1);
                }
                // 编号圆点按两行整块的中线居中，标题/描述都从同一列开始
                let name_h = c.measure(name, t.font_body, W_STRONG).cy;
                let sub_h = c.measure("汉", t.font_mini, W_BODY).cy;
                let block_top = cy + sc(10);
                let block_cy = (block_top + cy + sc(28) + sub_h) / 2;
                let name_cy = block_top + name_h / 2;
                let circle = sc(21);
                let ctop = block_cy - circle / 2;
                let num = if done {
                    c.round_rect(&rc(lx, ctop, circle, circle), t.ok_soft, t.ok, circle / 2);
                    0
                } else {
                    c.round_rect(
                        &rc(lx, ctop, circle, circle),
                        if run { t.accent } else { t.card },
                        if run { t.accent } else { t.line_strong },
                        circle / 2,
                    );
                    i as i32 + 1
                };
                if done {
                    c.polyline(
                        &[
                            (lx + sc(6), ctop + sc(11)),
                            (lx + sc(9), ctop + sc(14)),
                            (lx + sc(15), ctop + sc(7)),
                        ],
                        t.ok,
                        sc(2),
                    );
                } else {
                    let s = num.to_string();
                    let sz = c.measure(&s, t.font_caption, W_STRONG);
                    c.text(
                        lx + (circle - sz.cx) / 2,
                        block_cy - sz.cy / 2,
                        &s,
                        if run { 0x00FF_FFFF } else { t.ink2 },
                        t.font_caption,
                        W_STRONG,
                    );
                }
                c.text(
                    lx + sc(30),
                    cy + sc(10),
                    name,
                    if run || done { t.ink } else { t.ink3 },
                    t.font_body,
                    if run { W_STRONG } else { W_BODY },
                );
                c.text(lx + sc(30), cy + sc(28), sub, t.ink3, t.font_mini, W_BODY);
                let right = if done {
                    "完成".to_string()
                } else if run {
                    format!("{}%", pct.round() as i32)
                } else {
                    "等待".to_string()
                };
                let rh = c.measure("汉", t.font_mini, W_BODY).cy;
                c.text_right(
                    lx + lw,
                    name_cy - rh / 2,
                    &right,
                    if done {
                        t.ok
                    } else if run {
                        t.accent
                    } else {
                        t.ink3
                    },
                    t.font_mini,
                    if run { W_STRONG } else { W_BODY },
                    false,
                );
            }
            y += sc(3 * 44) + sc(6);
            widgets::progress(c, t, &rc(lx, y, lw, sc(7)), pct, t.accent);
            y += sc(7) + sc(8);
            // 真实字节数与速度
            let total = live.as_ref().map(|l| l.total).unwrap_or(0);
            let bytes = live.as_ref().map(|l| l.bytes).unwrap_or(0);
            let speed = live.as_ref().map(|l| l.speed).unwrap_or(0);
            let text_l = format!(
                "{} / {}",
                bytes_text(bytes),
                if total > 0 {
                    bytes_text(total)
                } else {
                    "—".into()
                }
            );
            let eta = if speed > 0 && total > bytes {
                let left = (total - bytes) / speed.max(1);
                format!("{}/s · 剩 {}", bytes_text(speed), fmt_dur(left))
            } else if speed > 0 {
                format!("{}/s", bytes_text(speed))
            } else {
                flash_phase_text(phase).to_string()
            };
            c.mono_text(lx, y, &text_l, t.ink3, t.font_mini, W_BODY);
            c.text_right(lx + lw, y, &eta, t.ink3, t.font_mini, W_BODY, false);
            y += sc(16) + sc(22);
            widgets::badge(c, t, lx, y + sc(10), "期间不要拔出 U 盘", BadgeKind::Bad);
            y += sc(22);
            let cancelled = app.pe_ctl.as_ref().is_some_and(|c| c.is_cancelled());
            let label = if cancelled {
                "正在取消写入…"
            } else {
                "取消写入"
            };
            let lw2 = c.measure(label, t.font_mini, W_STRONG).cx + sc(6);
            if cancelled {
                c.text(lx + lw - lw2, y, label, t.ink3, t.font_mini, W_STRONG);
            } else {
                st_link(
                    app,
                    c,
                    t,
                    lx + lw - lw2,
                    y,
                    label,
                    false,
                    &sc,
                    Action::StCancelWriteRun,
                );
            }
        }
        ST_DONE => {
            y += sc(18);
            let r = rc(lx, y, lw, sc(36));
            c.round_rect(&r, t.ok_soft, t.ok_soft, sc(6));
            let box_h = sc(36);
            let dot = sc(18);
            let th = c.measure("写入完成", t.font_body, W_STRONG).cy;
            c.round_rect(
                &rc(lx + sc(12), y + (box_h - dot) / 2, dot, dot),
                t.ok,
                t.ok,
                dot / 2,
            );
            c.text(
                lx + sc(38),
                y + (box_h - th) / 2,
                "写入完成",
                t.ok,
                t.font_body,
                W_STRONG,
            );
            y += sc(36) + sc(14);
            let v = app.pe_sel();
            let fs_label = if app.pe_data_fs == 1 { "exFAT" } else { "NTFS" };
            let rows: [(&str, String); 4] = [
                ("镜像", format!("{} · {}", v.name, v.size)),
                ("目标盘", pe_disk_label(app)),
                ("布局", format!("FAT32 引导区 + {fs_label} 数据区")),
                ("引导", "UEFI + Legacy".into()),
            ];
            for (i, (k, val)) in rows.iter().enumerate() {
                if i > 0 {
                    c.line(lx, y, lx + lw, y, 0x00F0_F1F3, 1);
                }
                c.text(lx, y + sc(8), k, t.ink3, t.font_mini, W_BODY);
                c.text_ellipsis(
                    &rc(lx + sc(56), y + sc(7), lw - sc(56), sc(20)),
                    val,
                    t.ink,
                    t.font_caption,
                    W_STRONG,
                    false,
                );
                y += sc(28);
            }
            y += sc(12);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "下一步：重启并选择 U 盘",
                BtnVariant::Primary,
                true,
                Action::StToReboot,
            );
            y += sc(43) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(40),
                "先不重启",
                BtnVariant::Ghost,
                true,
                Action::StReset,
            );
        }
        ST_REBOOT => {
            y += sc(22);
            let steps: [(&str, &str); 3] = [
                ("重启电脑", "没保存的文档先存一下"),
                ("连按启动键", "F12 / F8 / Esc，刚亮屏时连按"),
                ("选这块盘", "别选 Windows Boot Manager"),
            ];
            for (i, (name, sub)) in steps.iter().enumerate() {
                let cy = y + i as i32 * sc(52);
                c.round_rect(&rc(lx, cy, sc(21), sc(21)), t.card, t.line_strong, sc(11));
                let s = (i + 1).to_string();
                let sz = c.measure(&s, t.font_mini, W_STRONG);
                c.text(
                    lx + (sc(21) - sz.cx) / 2,
                    cy + sc(3),
                    &s,
                    t.ink2,
                    t.font_mini,
                    W_STRONG,
                );
                c.text(lx + sc(30), cy, name, t.ink, t.font_body, W_STRONG);
                c.text(lx + sc(30), cy + sc(20), sub, t.ink2, t.font_mini, W_BODY);
            }
            y += sc(3 * 52) + sc(14);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "立即重启",
                BtnVariant::Primary,
                true,
                Action::RestartNow,
            );
            y += sc(43) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(40),
                "稍后自己重启",
                BtnVariant::Ghost,
                true,
                Action::StReset,
            );
        }
        ST_WERR => {
            let pct = app.st_wr.as_ref().map(|p| p.pct).unwrap_or(0.0);
            let err = st_error_text(app);
            y += sc(18);
            let r = rc(lx, y, lw, sc(70));
            c.round_rect(&r, t.danger_soft, t.danger_line, sc(6));
            c.text(
                lx + sc(14),
                y + sc(10),
                "写入中断",
                t.danger,
                t.font_caption,
                W_STRONG,
            );
            c.text_ellipsis(
                &rc(lx + sc(14), y + sc(30), lw - sc(28), sc(18)),
                &err,
                0x0055_2A2A,
                t.font_mini,
                W_BODY,
                false,
            );
            c.mono_text(
                lx + sc(14),
                y + sc(48),
                &format!("停在 {}% · 设备写入失败", pct.round() as i32),
                0x0068_70B0,
                t.font_mini,
                W_BODY,
            );
            y += sc(70) + sc(14);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "U 盘可能停在「写了一半」的状态，重新写入会从第 0 扇区覆盖，无需手动格式化。",
                false,
            );
            y += sc(40) + sc(18);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "重试写入",
                BtnVariant::Primary,
                true,
                Action::StRetryWrite,
            );
            y += sc(43) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(40),
                "换个 U 盘",
                BtnVariant::Ghost,
                true,
                Action::StReset,
            );
        }
        ST_DLERR => {
            let live = app.st_dl_snap().unwrap_or_default();
            let pct = app.st_dl.as_ref().map(|p| p.pct).unwrap_or(live.pct);
            let v = app.pe_sel();
            y += sc(18);
            let r = rc(lx, y, lw, sc(70));
            c.round_rect(&r, t.danger_soft, t.danger_line, sc(6));
            let title = app
                .st_dl_err
                .clone()
                .unwrap_or_else(|| "下载中断".to_string());
            c.text_ellipsis(
                &rc(lx + sc(14), y + sc(10), lw - sc(28), sc(18)),
                &format!("下载中断：{title}"),
                t.danger,
                t.font_caption,
                W_STRONG,
                false,
            );
            let kept = if live.bytes > 0 {
                format!("已下载的 {} 保留在本地。", bytes_text(live.bytes))
            } else {
                "已下载的部分保留在本地。".to_string()
            };
            c.text(
                lx + sc(14),
                y + sc(30),
                &kept,
                0x0055_2A2A,
                t.font_mini,
                W_BODY,
            );
            y += sc(70) + sc(16);
            widgets::progress(c, t, &rc(lx, y, lw, sc(7)), pct, t.danger);
            y += sc(7) + sc(8);
            let (bytes_s, left_s) = if live.total > 0 {
                (
                    format!("{} / {}", bytes_text(live.bytes), bytes_text(live.total)),
                    if live.total > live.bytes {
                        format!("还剩 {}", bytes_text(live.total - live.bytes))
                    } else {
                        String::new()
                    },
                )
            } else if v.mb > 0.0 {
                let got = (pct / 100.0 * v.mb) as i32;
                (
                    format!("{got} / {}", v.size),
                    format!("还剩 {} MB", (v.mb as i32 - got).max(0)),
                )
            } else {
                ("—".to_string(), "—".to_string())
            };
            c.mono_text(lx, y, &bytes_s, t.ink3, t.font_mini, W_BODY);
            c.text_right(lx + lw, y, &left_s, t.ink3, t.font_mini, W_BODY, false);
            y += sc(16) + sc(18);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "继续下载",
                BtnVariant::Primary,
                true,
                Action::StRetryDl,
            );
            y += sc(43) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(40),
                "重新开始",
                BtnVariant::Ghost,
                true,
                Action::StCancelDl,
            );
        }
        ST_RSPACE => {
            y += sc(4);
            let admin = palingenesis_core::is_admin();
            if !pe_has_disk(app) {
                // 没有可移动磁盘：和写入确认页同一套提示，别让用户以为按钮坏了
                let r = rc(lx, y, lw, sc(64));
                c.round_rect(&r, t.warn_soft, t.warn, sc(6));
                let t1 = if admin {
                    "未检测到可移动磁盘"
                } else {
                    "需要管理员权限才能读取磁盘"
                };
                c.text(
                    lx + sc(14),
                    y + sc(10),
                    t1,
                    t.warn,
                    t.font_caption,
                    W_STRONG,
                );
                let t2 = if admin {
                    "插好 U 盘后点「重新扫描」，或换一个 USB 接口。"
                } else {
                    "以管理员身份重启后，才能枚举并还原 U 盘。"
                };
                c.text(lx + sc(14), y + sc(30), t2, t.ink2, t.font_mini, W_BODY);
                y += sc(64) + sc(12);
                if admin {
                    st_wide_btn(
                        app,
                        c,
                        t,
                        lx,
                        y,
                        sc(140),
                        sc(40),
                        "重新扫描",
                        BtnVariant::Ghost,
                        true,
                        Action::StRescan,
                    );
                } else {
                    st_wide_btn(
                        app,
                        c,
                        t,
                        lx,
                        y,
                        sc(180),
                        sc(40),
                        "以管理员身份重启",
                        BtnVariant::Primary,
                        true,
                        Action::StElevate,
                    );
                }
                y += sc(40) + sc(16);
                st_link(app, c, t, lx, y, "返回", true, &sc, Action::StRestoreClose);
            } else {
                // 目标盘（与写入确认页同一行式样）
                c.text(lx, y + sc(1), "USB 驱动器", t.ink, t.font_body, W_STRONG);
                let nw = c.measure("USB 驱动器", t.font_body, W_STRONG).cx;
                let label = pe_disk_label(app);
                c.text(
                    lx + nw + sc(10),
                    y + sc(3),
                    &label,
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                );
                let bw = c.measure("整盘抹除", t.font_mini, W_STRONG).cx + 14;
                widgets::badge(c, t, lx + lw - bw, y, "整盘抹除", BadgeKind::Bad);
                // 磁盘超过 2 块时，把「还有几块」压进这行副标题，避免列表把面板撑爆
                let disks = app.pe_disks.clone().unwrap_or_default();
                let extra = disks.len().saturating_sub(2);
                let sub = if extra > 0 {
                    format!(
                        "{} · 还有 {extra} 块未列出，先拔掉多余再还原",
                        pe_disk_sub(app)
                    )
                } else {
                    pe_disk_sub(app)
                };
                c.text_ellipsis(
                    &rc(lx, y + sc(24), lw, sc(18)),
                    &sub,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                    false,
                );
                y += sc(39) + sc(6);

                // 多于一块盘时给可选列表：最多摆 2 行（面板高度只够这么多）
                if disks.len() > 1 {
                    let rh = sc(30);
                    let shown = disks.len().min(2);
                    let boxr = rc(lx, y, lw, rh * shown as i32 + sc(6));
                    c.round_rect(&boxr, t.card, t.line, sc(6));
                    for (i, d) in disks.iter().take(shown).enumerate() {
                        let r = rc(lx + sc(4), y + sc(3) + i as i32 * rh, lw - sc(8), rh);
                        let id = app.elems.len();
                        let on = app.pe_disk == i;
                        if on || app.hover == Some(id) {
                            c.round_rect(
                                &r,
                                t.accent_soft,
                                if on { t.accent_line } else { t.accent_soft },
                                sc(5),
                            );
                        }
                        widgets::radio(c, t, r.left + sc(8), r.top + sc(7), on);
                        c.text(
                            r.left + sc(32),
                            r.top + sc(7),
                            &d.label(),
                            t.ink,
                            t.font_mini,
                            if on { W_STRONG } else { W_BODY },
                        );
                        app.push(ElemKind::Act(Action::StPickDisk(i)), r, true, true);
                    }
                    y += rh * shown as i32 + sc(6) + sc(4);
                }

                // 还原后的文件系统（单分区，不写引导）
                let fs_y = y;
                c.text(lx, fs_y + sc(9), "文件系统", t.ink2, t.font_mini, W_STRONG);
                let opt_x = lx + sc(132);
                let opt_w = sc(90);
                let rd = t.px(16);
                for (i, lab) in ["NTFS", "exFAT"].iter().enumerate() {
                    let r = rc(opt_x + i as i32 * (opt_w + sc(8)), fs_y, opt_w, sc(32));
                    let on = app.st_r_fs as usize == i;
                    c.round_rect(
                        &r,
                        if on { t.accent_soft } else { t.card },
                        if on { t.accent_line } else { t.line_strong },
                        sc(6),
                    );
                    let row_cy = r.top + sc(32) / 2;
                    let weight = if on { W_STRONG } else { W_BODY };
                    let th = c.measure(lab, t.font_mini, weight).cy;
                    widgets::radio(c, t, r.left + sc(8), row_cy - rd / 2, on);
                    c.text(
                        r.left + sc(28),
                        row_cy - th / 2,
                        lab,
                        if on { t.ink } else { t.ink2 },
                        t.font_mini,
                        weight,
                    );
                    app.push(
                        ElemKind::Act(Action::StRestorePickFs(i as u8)),
                        r,
                        true,
                        true,
                    );
                }
                y += sc(32) + sc(10);

                // 后果说明：这一段是整个操作里唯一「不可逆」的地方，说清楚
                let r = rc(lx, y, lw, sc(48));
                c.round_rect(&r, t.danger_soft, t.danger_line, sc(6));
                c.text(
                    lx + sc(12),
                    y + sc(6),
                    "这块盘会被重新分区并格式化",
                    t.danger,
                    t.font_caption,
                    W_STRONG,
                );
                c.text_ellipsis(
                    &rc(lx + sc(12), y + sc(24), lw - sc(24), sc(18)),
                    "PE 启动文件和盘里的所有数据都会消失，无法恢复。",
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                    false,
                );
                y += sc(48) + sc(10);

                // 危险确认勾选（和写盘确认页同一个式样）
                let row = rc(lx, y, lw, sc(40));
                let id = app.elems.len();
                c.round_rect(
                    &row,
                    t.card,
                    if app.hover == Some(id) {
                        t.danger
                    } else {
                        t.line
                    },
                    sc(6),
                );
                let chk = t.px(18);
                let row_cy = y + sc(40) / 2;
                let th = c.measure("汉", t.font_mini, W_BODY).cy;
                widgets::checkbox(c, t, lx + sc(12), row_cy - chk / 2, app.st_r_ok, true);
                c.text(
                    lx + sc(12) + chk + sc(8),
                    row_cy - th / 2,
                    "盘内数据已备份，同意清空这块盘",
                    t.ink,
                    t.font_mini,
                    W_BODY,
                );
                app.push(ElemKind::Act(Action::StRestoreToggleOk), row, true, true);
                y += sc(40) + sc(12);

                let ok = app.st_r_ok && admin;
                st_wide_btn(
                    app,
                    c,
                    t,
                    lx,
                    y,
                    sc(160),
                    sc(43),
                    "还原为普通 U 盘",
                    if ok {
                        BtnVariant::Danger
                    } else {
                        BtnVariant::Ghost
                    },
                    ok,
                    Action::StRestoreStart,
                );
                let hint = if !admin {
                    "先以管理员身份重启"
                } else if !app.st_r_ok {
                    "先勾选确认"
                } else {
                    ""
                };
                if !hint.is_empty() {
                    let hy = y + (sc(43) - c.measure("汉", t.font_mini, W_BODY).cy) / 2;
                    c.text(
                        lx + sc(160) + sc(10),
                        hy,
                        hint,
                        t.danger,
                        t.font_mini,
                        W_BODY,
                    );
                }
                let by = y + (sc(43) - sc(18)) / 2;
                let back_w = c.measure("返回", t.font_mini, W_STRONG).cx + sc(10) + sc(6);
                st_link(
                    app,
                    c,
                    t,
                    lx + lw - back_w,
                    by,
                    "返回",
                    true,
                    &sc,
                    Action::StRestoreClose,
                );
            }
        }
        ST_RSPACE_RUN => {
            let live = app.st_r_ctl.as_ref().map(|c| c.snapshot());
            let pct = app.st_r.as_ref().map(|p| p.pct).unwrap_or(0.0);
            y += sc(24);
            widgets::progress(c, t, &rc(lx, y, lw, sc(9)), pct, t.accent);
            y += sc(9) + sc(10);
            let phase = live
                .as_ref()
                .and_then(|l| l.phase)
                .map(|p| p.label())
                .unwrap_or("准备中");
            let left = format!("{}% · {}", pct.round() as i32, phase);
            c.text(lx, y, &left, t.ink2, t.font_caption, W_STRONG);
            y += sc(24) + sc(20);
            widgets::badge(c, t, lx, y, "期间不要拔出 U 盘", BadgeKind::Bad);
            y += sc(30) + sc(6);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "取消会在当前磁盘操作完成后生效；U 盘可能停在未完成状态。完成后是一块普通的空盘。",
                false,
            );
            y += sc(26);
            let cancelled = app.st_r_ctl.as_ref().is_some_and(|c| c.is_cancelled());
            let label = if cancelled {
                "正在取消还原…"
            } else {
                "取消还原"
            };
            let lw2 = c.measure(label, t.font_mini, W_STRONG).cx + sc(6);
            if cancelled {
                c.text(lx + lw - lw2, y, label, t.ink3, t.font_mini, W_STRONG);
            } else {
                st_link(
                    app,
                    c,
                    t,
                    lx + lw - lw2,
                    y,
                    label,
                    false,
                    &sc,
                    Action::StCancelRestoreRun,
                );
            }
        }
        ST_RSPACE_DONE => {
            y += sc(18);
            let box_h = sc(36);
            let r = rc(lx, y, lw, box_h);
            c.round_rect(&r, t.ok_soft, t.ok_soft, sc(6));
            let dot = sc(18);
            let th = c.measure("还原完成", t.font_body, W_STRONG).cy;
            c.round_rect(
                &rc(lx + sc(12), y + (box_h - dot) / 2, dot, dot),
                t.ok,
                t.ok,
                dot / 2,
            );
            c.text(
                lx + sc(38),
                y + (box_h - th) / 2,
                "还原完成",
                t.ok,
                t.font_body,
                W_STRONG,
            );
            y += box_h + sc(14);
            let fs_label = if app.st_r_fs == 1 { "exFAT" } else { "NTFS" };
            let rows: [(&str, String); 3] = [
                (
                    "目标盘",
                    app.st_r_target
                        .clone()
                        .unwrap_or_else(|| pe_disk_label(app)),
                ),
                ("文件系统", fs_label.to_string()),
                (
                    "盘符",
                    app.st_r_letter
                        .map(|c| format!("{c}:"))
                        .unwrap_or_else(|| "—".into()),
                ),
            ];
            for (i, (k, val)) in rows.iter().enumerate() {
                if i > 0 {
                    c.line(lx, y, lx + lw, y, 0xFFF0_F1F3, 1);
                }
                c.text(lx, y + sc(8), k, t.ink3, t.font_mini, W_BODY);
                c.text_ellipsis(
                    &rc(lx + sc(56), y + sc(7), lw - sc(56), sc(20)),
                    val,
                    t.ink,
                    t.font_caption,
                    W_STRONG,
                    false,
                );
                y += sc(28);
            }
            y += sc(12);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "完成",
                BtnVariant::Primary,
                true,
                Action::StRestoreClose,
            );
            y += sc(43) + sc(10);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "现在可以像普通 U 盘一样往里存文件；需要启动盘时再来写一次。",
                false,
            );
        }
        ST_RSPACE_ERR => {
            y += sc(18);
            let r = rc(lx, y, lw, sc(70));
            c.round_rect(&r, t.danger_soft, t.danger_line, sc(6));
            c.text(
                lx + sc(14),
                y + sc(10),
                "还原中断",
                t.danger,
                t.font_caption,
                W_STRONG,
            );
            let err = app
                .st_r_err
                .clone()
                .unwrap_or_else(|| "磁盘操作失败".to_string());
            c.text_ellipsis(
                &rc(lx + sc(14), y + sc(30), lw - sc(28), sc(18)),
                &err,
                0x0055_2A2A,
                t.font_mini,
                W_BODY,
                false,
            );
            y += sc(70) + sc(14);
            st_note(
                c,
                t,
                lx,
                y,
                lw,
                "盘可能停在「清空了一半」的状态。重新插拔 U 盘后可以再试一次。",
                false,
            );
            y += sc(40) + sc(18);
            // 盘不在就点不动：否则「重试」看着能按、其实什么都不做
            let can = app.st_r_ok && pe_has_disk(app);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(43),
                "重试还原",
                BtnVariant::Primary,
                can,
                Action::StRestoreStart,
            );
            y += sc(43) + sc(10);
            st_wide_btn(
                app,
                c,
                t,
                lx,
                y,
                lw,
                sc(40),
                "返回",
                BtnVariant::Ghost,
                true,
                Action::StRestoreClose,
            );
        }
        _ => {}
    }

    // ---- 右栏：设备 ----
    let dev_state = match kind {
        ST_READY => 3u8,
        ST_CONFIRM => 4,
        ST_WRITE => 5,
        ST_DONE => 6,
        ST_REBOOT => 7,
        ST_WERR => 8,
        // 还原空间：确认时是「待抹除的空盘」，跑起来用写入的进度填充，完成后就是空盘
        ST_RSPACE_RUN => 5,
        ST_RSPACE_ERR => 8,
        _ => 0,
    };
    let pct = if matches!(
        kind,
        ST_RSPACE | ST_RSPACE_RUN | ST_RSPACE_DONE | ST_RSPACE_ERR
    ) {
        app.st_r.as_ref().map(|p| p.pct).unwrap_or(0.0)
    } else {
        app.st_wr.as_ref().map(|p| p.pct).unwrap_or(0.0)
    };
    st_device(c, t, dev_x, dev_y, dev_w, dev_state, pct);

    // 型号 + 状态
    let cap_y = dev_y + dev_h + sc(10);
    let model = if matches!(
        kind,
        ST_RSPACE | ST_RSPACE_RUN | ST_RSPACE_DONE | ST_RSPACE_ERR
    ) {
        app.st_r_target
            .clone()
            .unwrap_or_else(|| pe_disk_label(app))
    } else {
        pe_disk_label(app)
    };
    let (chip, chip_kind) = match kind {
        ST_RSPACE => ("将被抹除", BadgeKind::Bad),
        ST_RSPACE_RUN => ("还原中", BadgeKind::Accent),
        ST_RSPACE_DONE => ("普通空盘", BadgeKind::Good),
        ST_RSPACE_ERR => ("还原中断", BadgeKind::Bad),
        _ => match dev_state {
            3 => ("PE 已就绪", BadgeKind::Accent),
            4 => ("将被抹除", BadgeKind::Bad),
            5 => ("写入中", BadgeKind::Accent),
            6 | 7 => ("校验通过", BadgeKind::Good),
            8 => ("写入中断", BadgeKind::Bad),
            _ => ("等待镜像", BadgeKind::Neutral),
        },
    };
    let cw = c.measure(chip, t.font_mini, W_STRONG).cx + 14;
    let mw = c
        .measure(&model, t.font_mini, W_BODY)
        .cx
        .min((dev_w - sc(8) - cw - sc(10)).max(sc(40)));
    let total = mw.max(0) + sc(10) + cw;
    let cx0 = dev_x + (dev_w - total) / 2;
    c.text_ellipsis(
        &rc(cx0, cap_y, mw.max(sc(40)), sc(18)),
        &model,
        t.ink2,
        t.font_mini,
        W_BODY,
        false,
    );
    widgets::badge(
        c,
        t,
        cx0 + mw.max(sc(40)) + sc(10),
        cap_y - sc(4),
        chip,
        chip_kind,
    );

    // 结束切屏偏移
    c.set_origin(old_org.x, old_org.y);
    c.restore_clip(clip);

    // ---- 底部三点 ----
    let step = match kind {
        ST_REBOOT | ST_DONE => 3u8,
        ST_CONFIRM | ST_WRITE | ST_WERR => 2,
        _ => 1,
    };
    let d = sc(6);
    let gap = sc(7);
    let tw = d * 3 + gap * 2;
    let dy = py + ph - sc(15) - d;
    for i in 0..3u8 {
        let x = px + pw / 2 - tw / 2 + i as i32 * (d + gap);
        let col = if i + 1 == step {
            t.accent
        } else {
            t.line_strong
        };
        c.round_rect(&rc(x, dy, d, d), col, col, d / 2);
    }

    h_avail
}
