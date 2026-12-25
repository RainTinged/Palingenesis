//! screens 共享 UI helper、硬件 chip、绘制分发/底栏/重启弹窗（由 screens.rs 最后拆出）。

use super::*;

pub(crate) fn rc(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// 第 1 步「空态卡片」与下方「导流条」共用的图标块规格（逻辑 px）。
/// 两卡上下叠放，左内边距 / 图标边长 / 图标-文字间距必须一致，
/// 否则图标块与文字列会各差几像素，看上去不齐（2026-12-14 修）。
pub(crate) const INFO_PAD: i32 = 16;
pub(crate) const INFO_ICON: i32 = 40;
pub(crate) const INFO_ICON_GAP: i32 = 12;

/// 按钮：绘制 + 注册命中区；返回宽度。small = 高 30 字 13。
pub(crate) unsafe fn btn(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    label: &str,
    variant: BtnVariant,
    enabled: bool,
    action: Action,
    small: bool,
) -> i32 {
    let size = if small { t.font_caption } else { t.font_body };
    let h = if small { t.px(30) } else { t.btn_h };
    let pad = if small { t.px(13) } else { t.btn_pad };
    let w = c.measure(label, size, W_STRONG).cx + pad * 2;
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
    w
}

pub(crate) unsafe fn btn_w(c: &Canvas, t: &Theme, label: &str, small: bool) -> i32 {
    let size = if small { t.font_caption } else { t.font_body };
    let pad = if small { t.px(13) } else { t.btn_pad };
    c.measure(label, size, W_STRONG).cx + pad * 2
}

/// 页标题 + 导语（从 y0 起画）。
pub(crate) unsafe fn head(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y0: i32,
    title: &str,
    lede: &str,
) -> i32 {
    let _ = w;
    c.text(0, y0, title, t.ink, t.font_title, W_TITLE);
    let th = c.measure(title, t.font_title, W_TITLE).cy;
    let mut y = y0 + th + t.sp1;
    if !lede.is_empty() {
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
    }
    y
}

// ---- 列表容器（第 1 步镜像列表 / 版本列表 / PE 写入共用）----

/// 容器几何：高 = min(内容高 + 上下内衬, max_h)，超高内滚。
pub(crate) struct ListBox {
    pub(crate) y: i32,
    pub(crate) h: i32,
    pub(crate) pad: i32,
    pub(crate) gap: i32,
    pub(crate) row_h: i32,
    pub(crate) scroll: i32,
    pub(crate) max_scroll: i32,
    /// 行块可用宽度（内滚时右侧让出滚动条车道）。
    pub(crate) content_w: i32,
    /// 滚动可视区（内容盒内缩内衬），滚动的行只在这块里出现。
    pub(crate) view: RECT,
}

impl ListBox {
    pub(crate) fn row_top(&self, i: i32) -> i32 {
        self.y + self.pad - self.scroll + i * (self.row_h + self.gap)
    }
}

/// 计算容器几何并夹紧滚动量（内衬 4、行距 4，随 DPI 缩放）。
pub(crate) fn list_box(
    t: &Theme,
    y: i32,
    w: i32,
    n: i32,
    row_h: i32,
    max_h: i32,
    scroll: &mut i32,
) -> ListBox {
    let pad = t.sp1;
    let gap = t.sp1;
    let content = if n > 0 { n * row_h + (n - 1) * gap } else { 0 };
    let h = (content + pad * 2).min(max_h);
    let max_scroll = (content + pad * 2 - h).max(0);
    *scroll = (*scroll).clamp(0, max_scroll);
    // 内滚时右侧留 8px 滚动条车道：滚动条不压行块，也不碰右侧 chip。
    let lane = if max_scroll > 0 { t.px(8) } else { 0 };
    let content_w = w - pad * 2 - lane;
    ListBox {
        y,
        h,
        pad,
        gap,
        row_h,
        scroll: *scroll,
        max_scroll,
        content_w,
        view: rc(pad, y + pad, content_w, h - pad * 2),
    }
}

/// 4px 悬浮滚动条：落在行块右侧让出的车道里（仅内容超高时出现，可拖动）。
pub(crate) unsafe fn list_scrollbar(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    l: &ListBox,
    x0: i32,
    w: i32,
    kind: SbarKind,
) {
    let set = |app: &mut AppState, g: Option<SbarGeom>| match kind {
        SbarKind::ImgList => app.sbar_img = g,
        SbarKind::EdList => app.sbar_ed = g,
        SbarKind::PeList => app.sbar_pe = g,
        _ => {}
    };
    if l.max_scroll <= 0 {
        set(app, None);
        return;
    }
    let sbw = t.sp1;
    let view = l.h - l.pad * 2;
    let track_top = l.y + l.pad;
    let thumb_h = (view * view / (l.h + l.max_scroll)).max(t.px(24)).min(view);
    let thumb_y = track_top + (view - thumb_h) * l.scroll / l.max_scroll;
    let x = x0 + w - sbw - t.sp1;
    let thumb = rc(x, thumb_y, sbw, thumb_h);
    c.round_rect(&thumb, t.sbar, t.sbar, sbw / 2);
    let (ox, oy) = (app.origin_x, app.origin_y);
    let track = rc(x, track_top, sbw, view);
    let g = SbarGeom {
        track: rc(
            track.left + ox,
            track.top + oy,
            track.right - track.left,
            track.bottom - track.top,
        ),
        thumb: rc(
            thumb.left + ox,
            thumb.top + oy,
            thumb.right - thumb.left,
            thumb.bottom - thumb.top,
        ),
        max: l.max_scroll,
    };
    set(app, Some(g));
}

/// 两行文本块基线：行间按字形墨迹（d + gap + a），整块按视觉字面高在行内居中。
/// `s1` 标题字号、`s2` 说明字号（与上方卡片同字号时传 `t.font_caption`）。
pub(crate) fn two_line_baselines(
    c: &Canvas,
    top: i32,
    h: i32,
    s1: i32,
    w1: i32,
    gap: i32,
    s2: i32,
) -> (i32, i32) {
    let (_, d1) = c.ink_metrics(s1, w1);
    let (a2, _) = c.ink_metrics(s2, W_BODY);
    let step = d1 + gap as f32 + a2;
    // 字面高≈0.74em（cap / CJK 上沿），下沿≈0.20em：按 ascent 居中会让整块偏低约 2px。
    let va1 = s1 as f32 * 0.74;
    let vd2 = s2 as f32 * 0.20;
    let b1 = top as f32 + (h as f32 - (va1 + step + vd2)) / 2.0 + va1;
    (b1.round() as i32, (b1 + step).round() as i32)
}

/// 镜像/版本大小（文件与镜像都用它）：B / KB / MB / GB（≥1 GB 保留一位小数）。
pub(crate) fn file_size_text(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if bytes >= 1 << 30 {
        format!("{:.1} GB", b / (K * K * K))
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", b / (K * K))
    } else if bytes >= 1024 {
        format!("{:.0} KB", b / K)
    } else {
        format!("{bytes} B")
    }
}

/// 目录部分（保留结尾反斜杠），用于副行路径显示。
pub(crate) fn dir_of(path: &str) -> String {
    match path.rfind('\\') {
        Some(i) => path[..=i].to_string(),
        None => String::new(),
    }
}

/// 副行路径：程序目录内显示相对路径（`ISO\sub\` / `PE\`）；外部显示完整目录；
/// 仅盘符根（`D:\`）这种没有信息量的返回 `None`，界面上直接省略该段。
pub(crate) fn display_dir(path: &str, exe_dir: &str) -> Option<String> {
    let dir = dir_of(path);
    let b = dir.as_bytes();
    if b.len() == 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return None;
    }
    if !exe_dir.is_empty() && dir.len() > exe_dir.len() && starts_with_ci(&dir, exe_dir) {
        return Some(dir[exe_dir.len()..].to_string());
    }
    Some(dir)
}

pub(crate) fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// 镜像列表副行里的「· 文本」段：放得下才画并把 `x` 右移，返回是否画上了。
pub(crate) unsafe fn sub_seg(
    c: &Canvas,
    t: &Theme,
    x: &mut i32,
    b2: i32,
    right: i32,
    sep: i32,
    text: &str,
    color: u32,
    small: i32,
) -> bool {
    let tw = c.measure(text, small, W_BODY).cx;
    let dot_w = c.measure("·", small, W_BODY).cx;
    if *x + sep + dot_w + sep + tw > right {
        return false;
    }
    *x += sep;
    c.text_baseline(*x, b2, "·", t.ink3, small, W_BODY, false);
    *x += dot_w + sep;
    c.text_baseline(*x, b2, text, color, small, W_BODY, false);
    *x += tw;
    true
}

/// 镜像单选列表（第 1 步 / PE 写入共用）：容器 + 行块，超高内滚。
pub(crate) unsafe fn image_list(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    y0: i32,
    w: i32,
    images: &[ImgRowView],
    sel: usize,
    pe: bool,
    max_h: i32,
) -> i32 {
    let px = |v: i32| t.px(v);
    let small = px(11);
    let mut y = y0;

    // 标题行：镜像文件 + 自动识别 ✓ + [浏览…]，三者共一条墨迹中线（不再用 y-6 凑）。
    let head_h = px(30);
    let base = c.baseline_of(
        c.vcenter_y(y, head_h, t.font_caption, W_STRONG, false),
        t.font_caption,
        W_STRONG,
    );
    let label = if pe { "① PE 镜像" } else { "镜像文件" };
    c.text_baseline(0, base, label, t.ink3, t.font_caption, W_STRONG, false);
    let lw = c.measure(label, t.font_caption, W_STRONG).cx;
    // 标题右侧计数：扫描中显示进度；手动加入的镜像单独标出
    let scanning = if pe {
        app.pe_images_pending
    } else {
        app.images_pending
    };
    let auto_n = images.iter().filter(|i| !i.manual).count();
    let manual_n = images.len().saturating_sub(auto_n);
    let (sub, sub_color) = if scanning {
        (format!("正在扫描… 已找到 {} 个", images.len()), t.accent)
    } else if manual_n == 0 {
        (format!("{auto_n} 个 · 自动识别"), t.ink3)
    } else {
        (
            format!("{} 个 · 自动 {auto_n} · 手动 {manual_n}", images.len()),
            t.ink3,
        )
    };
    c.text_baseline(lw + t.sp3, base, &sub, sub_color, small, W_STRONG, false);
    // 手动重扫：文字链接，扫描中不显示（那时有「停止扫描」）
    if !scanning && !pe {
        let sub_w = c.measure(&sub, small, W_STRONG).cx;
        let lx = lw + t.sp3 + sub_w + t.sp4;
        let lw2 = c.measure("重新扫描", small, W_BODY).cx;
        let link = rc(lx, y + (head_h - px(20)) / 2, lw2 + px(8), px(20));
        let id = app.push(ElemKind::Act(Action::RescanImages), link, true, true);
        if app.hover == Some(id) {
            c.fill(&rc(lx, base + px(2), lw2, 1), t.accent_line);
        }
        c.text_baseline(lx, base, "重新扫描", t.accent, small, W_BODY, false);
    }
    let bw = btn_w(c, t, "浏览…", true);
    btn(
        app,
        c,
        t,
        w - bw,
        y,
        "浏览…",
        BtnVariant::Ghost,
        true,
        Action::Browse,
        true,
    );
    // 扫描中给一个「停止扫描」（已扫到的条目保留）
    if scanning && !pe {
        let sw = btn_w(c, t, "停止扫描", true);
        btn(
            app,
            c,
            t,
            w - bw - t.sp2 - sw,
            y,
            "停止扫描",
            BtnVariant::Ghost,
            true,
            Action::CancelScan,
            true,
        );
    }
    y += head_h + t.sp2;

    let row_h = px(50);
    let mut scroll = app.img_list.scroll;
    let l = list_box(
        t,
        y,
        w,
        images.len() as i32,
        row_h,
        max_h.min(px(190)),
        &mut scroll,
    );
    app.img_list.scroll = scroll;
    app.img_list.rect = l.view;
    app.img_list.max = l.max_scroll;
    app.img_list.active = l.max_scroll > 0;
    c.sprite(SpriteId::Card, &rc(0, y, w, l.h));

    let row_r = px(6);
    let rd = px(16);
    let tx = l.pad + px(10) + rd + px(10);
    let lh_name = c.measure("汉", t.font_caption, W_STRONG).cy;
    let lh_sub = c.measure("汉", small, W_BODY).cy;
    let sep = t.sp1;
    // 行内裁剪：滚出容器的行填充与文字一起裁，容器圆角/描边不受影响。
    let clip = if l.max_scroll > 0 {
        Some(c.clip(&l.view))
    } else {
        None
    };
    for (i, im) in images.iter().enumerate() {
        let rt = l.row_top(i as i32);
        if rt + row_h <= l.view.top || rt >= l.view.bottom {
            continue;
        }
        let r = rc(l.pad, rt, l.content_w, row_h);
        let selected = im.src_index == sel && im.broken.is_none();
        let broken = im.broken.is_some();
        let kind = if pe {
            ElemKind::PeRow(im.src_index)
        } else {
            ElemKind::ImgRow(im.src_index)
        };
        // 命中区裁到可视盒：滚出去的行不可点。
        let vt = rt.max(l.view.top);
        let vb = (rt + row_h).min(l.view.bottom);
        let id = app.push(kind, rc(r.left, vt, r.right - r.left, vb - vt), true, true);
        let hovered = app.hover == Some(id);
        if broken {
            c.round_rect(&r, t.danger_soft, t.danger_soft, row_r);
        } else if selected || hovered {
            c.round_rect(&r, t.accent_soft, t.accent_soft, row_r);
        }

        let (b1, b2) = two_line_baselines(c, rt, row_h, t.font_caption, W_STRONG, t.sp1, t.px(11));
        // radio 在行内垂直居中（两行文字整体居中，指示器跟随行中心）
        widgets::radio(c, t, l.pad + px(10), rt + (row_h - rd) / 2, selected);

        // 右侧 chip：损坏 / 校验失败 / 已选（同尺寸、同基线规则）
        let bad_label = if im.hash == Some(false) {
            "校验失败"
        } else {
            "损坏"
        };
        let (chip_w, chip_h) = if broken {
            chip_size(c, t, bad_label)
        } else if selected {
            chip_size(c, t, "已选")
        } else {
            (0, 0)
        };
        let chip_x = l.pad + l.content_w - px(10) - chip_w;
        // Win11 + Legacy 固件：状态 chip 左边加一个 warn chip
        let warn_label = "需要 UEFI";
        let (warn_w, warn_h) = if im.need_uefi {
            chip_size(c, t, warn_label)
        } else {
            (0, 0)
        };
        // 每行右侧都有「⋯」：在资源管理器里选中这个文件
        let dots_w = px(24);
        let g6 = px(6);
        let dots_x = chip_x - (if chip_w > 0 { g6 } else { 0 }) - dots_w;
        let warn_x = dots_x - (if warn_w > 0 { g6 } else { 0 }) - warn_w;
        let text_right = if warn_w > 0 {
            warn_x - px(8)
        } else {
            dots_x - px(8)
        };

        let name_rc = rc(tx, b1 - lh_name, (text_right - tx).max(0), lh_name);
        c.text_baseline_ellipsis(
            &name_rc,
            b1,
            &im.name,
            t.ink,
            t.font_caption,
            W_STRONG,
            true,
        );

        // 副行：仅路径等宽，分隔符 / 大小 / 版本数用比例字体；无路径（盘符根）时直接省略该段
        let path = im.path.clone();
        let mut x = tx;
        if !path.is_empty() {
            let avail = (text_right - tx - px(110)).max(px(60));
            let path_w = c.measure_mono(&path, small, W_BODY).cx.min(avail);
            c.text_baseline_ellipsis(
                &rc(tx, b2 - lh_sub, avail, lh_sub),
                b2,
                &path,
                t.ink3,
                small,
                W_BODY,
                true,
            );
            x += path_w;
            x += sep;
            c.text_baseline(x, b2, "·", t.ink3, small, W_BODY, false);
            x += c.measure("·", small, W_BODY).cx + sep;
        }
        // 系统版本（从 WIM 元数据推出来）：Win11 25H2 (26200)
        let mut drew_os = false;
        if let Some(os) = &im.os_label {
            let ow = c.measure(os, small, W_BODY).cx;
            if x + ow <= text_right {
                c.text_baseline(x, b2, os, t.ink2, small, W_BODY, false);
                x += ow;
                drew_os = true;
            }
        }
        if let Some(reason) = &im.broken {
            let err = format!("不可用：{reason}");
            c.text_baseline_ellipsis(
                &rc(x, b2 - lh_sub, (text_right - x).max(0), lh_sub),
                b2,
                &err,
                t.danger,
                small,
                W_BODY,
                false,
            );
        } else {
            if drew_os {
                x += sep;
                c.text_baseline(x, b2, "·", t.ink3, small, W_BODY, false);
                x += c.measure("·", small, W_BODY).cx + sep;
            }
            c.text_baseline(x, b2, &im.size, t.ink3, small, W_BODY, false);
            x += c.measure(&im.size, small, W_BODY).cx;
            if im.editions > 1 {
                let ed = format!("{} 个版本", im.editions);
                x += sep;
                c.text_baseline(x, b2, "·", t.ink3, small, W_BODY, false);
                x += c.measure("·", small, W_BODY).cx + sep;
                c.text_baseline_ellipsis(
                    &rc(x, b2 - lh_sub, (text_right - x).max(0), lh_sub),
                    b2,
                    &ed,
                    t.ink3,
                    small,
                    W_BODY,
                    false,
                );
                x += c.measure(&ed, small, W_BODY).cx;
            }
            // 来源 / 已校验 / 副本数：都按「放得下才画」追加到副行末尾
            let src = if im.manual {
                "手动选择"
            } else {
                "自动识别"
            };
            sub_seg(
                c,
                t,
                &mut x,
                b2,
                text_right,
                sep,
                src,
                if im.manual { t.ink3 } else { t.ok },
                small,
            );
            if im.hash == Some(true) {
                sub_seg(
                    c,
                    t,
                    &mut x,
                    b2,
                    text_right,
                    sep,
                    "SHA-256 已校验",
                    t.ok,
                    small,
                );
            }
            if im.dup > 0 {
                let dl = format!("另有 {} 个相同", im.dup);
                sub_seg(c, t, &mut x, b2, text_right, sep, &dl, t.ink3, small);
            }
        }

        if broken {
            chip(c, t, chip_x, rt + (row_h - chip_h) / 2, bad_label, 3);
        } else if selected {
            chip(c, t, chip_x, rt + (row_h - chip_h) / 2, "已选", 4);
        }
        if warn_w > 0 {
            chip(c, t, warn_x, rt + (row_h - warn_h) / 2, warn_label, 2);
        }
        // 每行固定「⋯」：在资源管理器里选中该文件（hover 才显边框）
        let dot_top = rt + (row_h - px(24)) / 2;
        let dvt = dot_top.max(l.view.top);
        let dvb = (dot_top + px(24)).min(l.view.bottom);
        if dvb > dvt {
            let did = app.push(
                ElemKind::Act(Action::OpenImageDir(im.src_index)),
                rc(dots_x, dvt, dots_w, dvb - dvt),
                true,
                true,
            );
            let hot = app.hover == Some(did);
            if hot {
                c.round_rect(
                    &rc(dots_x, dot_top, dots_w, px(24)),
                    t.bg,
                    t.line_strong,
                    px(6),
                );
            }
            let cx = dots_x + dots_w / 2;
            let cy = rt + row_h / 2;
            let ink = if hot { t.ink } else { t.ink2 };
            for k in -1..=1 {
                c.round_rect(
                    &rc(cx + k * px(5) - px(1), cy - px(1), px(2), px(2)),
                    ink,
                    ink,
                    px(1),
                );
            }
        }
    }
    if let Some(cl) = clip {
        c.restore_clip(cl);
    }
    list_scrollbar(app, c, t, &l, 0, w, SbarKind::ImgList);
    y + l.h + t.sp3
}

/// 在 [top, top+h) 内按主字号垂直居中，返回**共用基线**（混排不同字体/字号时用它对齐）。
pub(crate) unsafe fn center_baseline(
    c: &Canvas,
    t: &Theme,
    top: i32,
    h: i32,
    size: i32,
    weight: i32,
) -> i32 {
    let _ = t;
    c.baseline_of(c.vcenter_y(top, h, size, weight, false), size, weight)
}

// ============ 硬件信息 ============

/// chip 尺寸（11/600 + 内边距 1×6）。
pub(crate) unsafe fn chip_size(c: &Canvas, t: &Theme, label: &str) -> (i32, i32) {
    let sz = c.measure(label, t.px(11), W_STRONG);
    (sz.cx + t.px(12), sz.cy + t.px(2))
}

/// 小徽章（chip）：11/600 + 圆角 4 + 内边距 1×6。返回宽度。
/// 0 中性 / 1 正常 / 2 警告 / 3 危险 / 4 强调（带 accent-line 描边）。
pub(crate) unsafe fn chip(c: &Canvas, t: &Theme, x: i32, y: i32, label: &str, kind: u8) -> i32 {
    let (fg, bg) = match kind {
        1 => (t.ok, t.ok_soft),
        2 => (t.warn, t.warn_soft),
        3 => (t.danger, t.danger_soft),
        4 => (t.accent, t.accent_soft),
        _ => (t.ink2, t.bg),
    };
    let (bw, bh) = chip_size(c, t, label);
    let border = if kind == 4 { t.accent_line } else { bg };
    c.round_rect(&rc(x, y, bw, bh), bg, border, t.radius_sm);
    // 文字按字形墨迹在 chip 内居中（与所在行块中心对齐）
    let (a, d) = c.ink_metrics(t.px(11), W_STRONG);
    let base = y + bh / 2 + ((a - d) / 2.0).round() as i32;
    c.text_baseline(x + t.px(6), base, label, fg, t.px(11), W_STRONG, false);
    bw
}

// ============ 分发 ============

pub unsafe fn draw_content(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    app.menu = None;
    // 列表内滚区每帧重建：本帧没有绘制的列表不接收滚轮。
    app.img_list.active = false;
    app.ed_list.active = false;
    app.pe_list.active = false;
    app.log_view.active = false;
    let h = if app.ctx == Ctx::PeTask {
        pe_task(app, c, t, w)
    } else {
        match app.page {
            PAGE_HARDWARE => crate::hardware::draw(app, c, t, w),
            PAGE_INSTALL => {
                if app.adv_open {
                    adv::adv_page(app, c, t, w)
                } else {
                    install(app, c, t, w)
                }
            }
            PAGE_BACKUP => backup::backup(app, c, t, w),
            PAGE_DOWNLOAD => download::download(app, c, t, w),
            PAGE_PEWRITE => start(app, c, t, w),
            PAGE_TOOLBOX => toolbox_partition::toolbox(app, c, t, w),
            PAGE_SETTINGS => settings::settings(app, c, t, w),
            _ => about::about(app, c, t, w),
        }
    };
    draw_menu(app, c, t);
    h
}

/// PE 部署页（S5c 续跑屏 / S5b WinPE 全新安装）底栏模型：提示 + 按钮。
fn pe_deploy_footer(
    app: &AppState,
    fresh: bool,
    modal: bool,
    buttons: &mut Vec<(String, BtnVariant, bool, Action)>,
    hint: &mut Option<String>,
    hint_danger: &mut bool,
) {
    // 重启倒计时 / 高级选项最后确认弹窗打开时，底栏不重复放按钮或提示。
    if modal {
        return;
    }
    let p = app.pe_prog_view();
    let done = p.as_ref().map(|g| g.done).unwrap_or(false);
    let failed = p.as_ref().map(|g| g.failed()).unwrap_or(false);
    if failed {
        let phase = p.as_ref().map(|g| g.phase).unwrap_or(0);
        let target_vol = p
            .as_ref()
            .map(|g| g.target_vol.trim())
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.ends_with(':') {
                    s.to_ascii_uppercase()
                } else {
                    format!("{}:", s.to_ascii_uppercase())
                }
            })
            .unwrap_or_else(|| "C:".to_string());
        *hint_danger = true;
        *hint = Some(match (fresh, phase) {
            (_, 0) => format!(
                "先检查后格式化：BitLocker 检查未通过，未格式化 {target_vol}、未写入映像、未修改引导，可直接安全重启并回到原系统"
            ),
            (false, 1) => "未修改引导，不会进入新系统；请查看日志排查后处理".into(),
            (true, 1) => "引导未修改，但目标分区可能写了一半，请不要重启；可查看日志排查".into(),
            (_, 2) => "尚未重建引导，禁止重启进入新系统；第 3 步高级选项结果已保留记录".into(),
            _ => "核心引导未就绪，禁止重启进入新系统；第 3 步高级选项结果已保留记录".into(),
        });
        // 失败页只保留「查看日志」+「直接重启系统」：不提供重新部署 / 工具箱 / 解锁入口。
        // 复用 RestartNow 的强制重启路径（platform_action 对失败态放行并调用 force_reboot_now）。
        buttons.push((
            "查看日志".to_string(),
            BtnVariant::Ghost,
            true,
            Action::PeLogToggle,
        ));
        buttons.push((
            "直接重启系统".to_string(),
            BtnVariant::Primary,
            true,
            Action::RestartNow,
        ));
        return;
    }
    if done {
        // 自动倒计时中由弹窗覆盖（modal = true 已在上方返回）；这里只剩取消倒计时后的手动态。
        let counting = p.as_ref().is_some_and(|g| g.reboot_at.is_some());
        if counting {
            return;
        }
        *hint_danger = false;
        *hint = Some(if fresh {
            "自动重启已取消 · 可随时手动重启进入新系统".into()
        } else {
            "自动重启已取消 · 部署已完成，可随时手动重启进入新系统".into()
        });
        buttons.push((
            "关闭".to_string(),
            BtnVariant::Ghost,
            true,
            Action::CloseWindow,
        ));
        buttons.push((
            "立即重启".to_string(),
            BtnVariant::Primary,
            true,
            Action::RestartNow,
        ));
        return;
    }
    // 运行中 / 待确认：部署开始后窗口锁定，不提供「取消部署」入口。
    let phase = p.as_ref().map(|g| g.phase).unwrap_or(0);
    let confirm = p.as_ref().is_some_and(|g| {
        g.phase == 2 && g.adv_state == palingenesis_core::deploy::AdvFlowState::Confirm
    });
    if phase <= 1 {
        *hint_danger = true;
        *hint = Some(if fresh {
            "部署开始后窗口已锁定，不能取消；请勿关闭软件、断电或强制关机".into()
        } else {
            "部署已锁定，不能取消部署；请勿关闭软件、断电或强制关机".into()
        });
    } else if phase == 2 {
        *hint_danger = false;
        *hint = Some(if confirm {
            "映像已应用，高级选项尚未开始 · 60 秒倒计时结束后自动执行，也可在弹窗中取消高级选项；取消后仍会重建引导".into()
        } else {
            "正在执行第 3 张「高级选项进度」，不能取消；PE 内任务终态后继续重建引导，系统端任务不阻塞重启".into()
        });
    } else {
        *hint_danger = false;
        *hint = Some("正在重建引导，不能取消；请等待部署完成".into());
    }
    buttons.push((
        "完成后重启".to_string(),
        BtnVariant::Primary,
        false,
        Action::RestartNow,
    ));
}

/// 底栏：无操作按钮的页面整块不渲染。返回底栏高度。
pub fn footer_model(app: &AppState) -> FooterModel {
    let mut buttons: Vec<(String, BtnVariant, bool, Action)> = Vec::new();
    let mut hint: Option<String> = None;
    let mut hint_danger = false;
    // 重启弹窗 / 高级选项最后确认弹窗打开时，倒计时/按钮都在弹窗里；底栏不再重复放主按钮。
    let modal = app.restart_prompt().is_some() || app.adv_confirm_prompt().is_some();
    if app.ctx == Ctx::PeTask {
        pe_deploy_footer(
            app,
            false,
            modal,
            &mut buttons,
            &mut hint,
            &mut hint_danger,
        );
    } else if app.adv_open && app.page == PAGE_INSTALL {
        let blocked = app.adv_confirmation_blocked();
        if let Some(err) = app.adv_validation_error() {
            hint = Some(err);
            hint_danger = true;
        } else if blocked {
            let g9_blocked = app.adv_g9 && app.g9_available() && !app.adv_g9_ok;
            hint = Some(if g9_blocked {
                "已开启清空其他硬盘，请先勾选确认".into()
            } else {
                "已开启全盘清理软件护航，请先勾选确认".into()
            });
            hint_danger = true;
        }
        buttons.push((
            "全部恢复默认".to_string(),
            BtnVariant::Ghost,
            true,
            Action::AdvResetOptions,
        ));
        buttons.push((
            "取消".to_string(),
            BtnVariant::Ghost,
            true,
            Action::AdvCancel,
        ));
        buttons.push((
            "保存并返回".to_string(),
            BtnVariant::Primary,
            !blocked && hint.is_none(),
            Action::AdvClose,
        ));
    } else if app.page == PAGE_INSTALL {
        match app.step {
            1 => {
                let ok = app.selected_source().is_some();
                buttons.push((
                    "下一步：选择目标分区".to_string(),
                    BtnVariant::Primary,
                    ok,
                    Action::Next,
                ));
            }
            2 => {
                buttons.push(("上一步".to_string(), BtnVariant::Ghost, true, Action::Back));
                let ok = app
                    .target()
                    .map(|p| app.part_lock(p).is_none())
                    .unwrap_or(false);
                buttons.push((
                    "下一步：确认".to_string(),
                    BtnVariant::Primary,
                    ok,
                    Action::Next,
                ));
            }
            3 => {
                // PE 获取进行中时，把“上一步”明确成停止获取（Back 会取消后台任务并保留可续传文件）。
                let peget_busy = matches!(
                    app.peget.phase,
                    PeGetPhase::Checking
                        | PeGetPhase::Downloading
                        | PeGetPhase::Verifying
                        | PeGetPhase::LocalChecking
                );
                buttons.push((
                    if peget_busy {
                        "停止获取并返回".to_string()
                    } else {
                        "上一步".to_string()
                    },
                    BtnVariant::Ghost,
                    true,
                    Action::Back,
                ));
                if peget_busy {
                    hint = Some("停止获取会保留已下载的临时文件，可稍后续传".into());
                }
                let can = pe_get_can_continue(app);
                let left = pe_get_countdown_secs(app);
                let label = if can && left > 0 {
                    format!("下一步 → 确认（{left} 秒）")
                } else {
                    "下一步 → 确认".to_string()
                };
                buttons.push((label, BtnVariant::Primary, can, Action::Next));
            }
            4 => {
                buttons.push(("上一步".to_string(), BtnVariant::Ghost, true, Action::Back));
                let ok = app.confirmed && !app.preflight_bad_shared();
                buttons.push((
                    "开始部署（不可逆）".to_string(),
                    BtnVariant::Danger,
                    ok,
                    Action::StartDeploy,
                ));
            }
            _ => {
                if app.ctx == Ctx::PeFresh {
                    pe_deploy_footer(
                        app,
                        true,
                        modal,
                        &mut buttons,
                        &mut hint,
                        &mut hint_danger,
                    );
                } else if app.prepare_mode() {
                    let setup = app
                        .pe_setup
                        .as_ref()
                        .and_then(|s| s.lock().ok().map(|g| (g.failed(), g.ready())));
                    let revoked = app.pe_revoked;
                    let failed = setup.map(|(f, _)| f).unwrap_or(false);
                    let ready = setup.map(|(_, r)| r).unwrap_or(false);
                    let restarting = deploy_restarting(app);
                    if !modal {
                        if app.pe_cancel_pending {
                            hint = Some("正在撤销 PE 引导，请等待清理完成".into());
                            hint_danger = true;
                        } else if restarting {
                            hint = Some("正在重启进入 PE，窗口已锁定".into());
                            hint_danger = true;
                        } else if !revoked && !failed {
                            hint = Some(if ready {
                                "退出前请先点「撤销 PE 引导」".into()
                            } else {
                                "窗口已锁定：退出请先点「撤销 PE 引导」".into()
                            });
                            hint_danger = true;
                        }
                    }
                    if revoked {
                        // 已撤销 PE 引导：可返回确认页修改选项；主按钮仍是「重新准备」
                        buttons.push(("上一步".to_string(), BtnVariant::Ghost, true, Action::Back));
                        buttons.push((
                            "重新准备".to_string(),
                            BtnVariant::Primary,
                            true,
                            Action::RetryPeSetup,
                        ));
                    } else if failed {
                        // 失败：ghost 撤销 + 主按钮重新准备；不再放禁用的「立即重启，继续部署」
                        buttons.push((
                            "撤销 PE 引导".to_string(),
                            BtnVariant::Ghost,
                            true,
                            Action::CancelPeSetup,
                        ));
                        buttons.push((
                            "重新准备".to_string(),
                            BtnVariant::Primary,
                            true,
                            Action::RetryPeSetup,
                        ));
                    } else {
                        buttons.push((
                            "撤销 PE 引导".to_string(),
                            BtnVariant::Ghost,
                            !restarting,
                            Action::CancelPeSetup,
                        ));
                        if !modal {
                            buttons.push((
                                "立即重启，继续部署".to_string(),
                                BtnVariant::Primary,
                                ready && !restarting,
                                Action::RestartNow,
                            ));
                        }
                    }
                } else {
                    hint = Some("仅支持重装「当前系统」分区".into());
                }
            }
        }
    } else if app.page == PAGE_ABOUT {
        hint = Some("© 2026 Palingenesis contributors".into());
    }
    FooterModel {
        buttons,
        hint,
        hint_danger,
    }
}

/// 底栏模型：一次求值（按钮/提示/可用性），先测高再绘制，避免每帧画两遍。
pub struct FooterModel {
    pub buttons: Vec<(String, BtnVariant, bool, Action)>,
    pub hint: Option<String>,
    pub hint_danger: bool,
}

impl FooterModel {
    pub fn height(&self, t: &Theme) -> i32 {
        if self.buttons.is_empty() && self.hint.is_none() {
            0
        } else {
            t.btn_h + t.footer_pad * 2
        }
    }
}

/// 绘制已求值的底栏模型（只绘制一次）；返回底栏高度。
pub unsafe fn footer_draw(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    area: &RECT,
    model: &FooterModel,
) -> i32 {
    let h = model.height(t);
    if h == 0 {
        return 0;
    }
    let top = area.bottom - h;
    let mut x = area.right - t.content_side;
    for (label, variant, enabled, action) in model.buttons.iter().rev() {
        let bw = btn_w(c, t, label, false);
        x -= bw;
        let r = rc(x, top + t.footer_pad, bw, t.btn_h);
        let id = app.elems.len();
        widgets::button(
            c,
            t,
            &r,
            label,
            *variant,
            BtnState {
                hovered: app.hover == Some(id),
                pressed: app.pressed == Some(id),
                enabled: *enabled,
            },
        );
        app.push(ElemKind::Act(*action), r, *enabled, false);
        x -= 10;
    }
    if let Some(hint) = &model.hint {
        let hint = hint.as_str();
        let hh = c.measure("汉", t.font_mini, W_BODY).cy;
        let hy = top + (h - hh) / 2;
        if model.buttons.is_empty() {
            let hw = c.measure(hint, t.font_mini, W_BODY).cx;
            c.text(
                area.right - t.content_side - hw,
                hy,
                hint,
                if model.hint_danger { t.danger } else { t.ink3 },
                t.font_mini,
                W_BODY,
            );
        } else {
            // 有按钮时 hint 只能占用按钮左侧的剩余空间；原来右对齐会直接叠在按钮上。
            let hx = area.left + t.content_side;
            let maxw = (x - hx).max(0);
            c.text_ellipsis(
                &rc(hx, hy, maxw, hh),
                hint,
                if model.hint_danger { t.danger } else { t.ink3 },
                t.font_mini,
                W_BODY,
                false,
            );
        }
    }
    // 第 4 步确认页：左侧「我已备份」勾选 —— 勾上「开始部署」才可用。
    if app.page == PAGE_INSTALL && app.step == 4 {
        let target_vol = app
            .target()
            .map(|p| p.vol.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "C:".to_string());
        let label = if app.opt_format_partition {
            format!("我已备份 {target_vol} 上的重要数据，并确认格式化 {target_vol}")
        } else {
            format!("我已备份 {target_vol} 上的重要数据，并确认覆盖安装（不格式化）")
        };
        let ck = t.px(18);
        let lx = area.left + t.content_side;
        let lh = c.measure("汉", t.font_mini, W_BODY).cy;
        let cy = top + (h - ck) / 2;
        let tx = lx + ck + 8;
        let id = app.elems.len();
        let hov = app.hover == Some(id);
        widgets::checkbox(c, t, lx, cy, app.confirmed, true);
        c.text_ellipsis(
            &rc(tx, top + (h - lh) / 2, (x - tx - 10).max(0), lh),
            &label,
            if hov { t.ink } else { t.ink2 },
            t.font_mini,
            W_BODY,
            false,
        );
        app.push(
            ElemKind::ConfirmChk,
            rc(lx - 4, top, (x - lx + 4).max(0), h),
            true,
            false,
        );
    }
    h
}

/// 重启倒计时弹窗正文：只使用句号断句，不使用分号（用户明确要求，两种模式统一）。
pub(super) fn restart_modal_body(is_pe: bool) -> &'static str {
    if is_pe {
        "系统已写入目标分区。倒计时结束后会自动重启进入全新 Windows。也可以取消，稍后手动重启。"
    } else {
        "重启后进入 Palingenesis PE 完成系统安装。倒计时结束后会自动重启。也可以取消，稍后手动继续。"
    }
}

/// 重启弹窗主按钮文案：与预览 `restartModal(60)` 一致，不补零。
pub(super) fn restart_modal_button_label(secs: u32) -> String {
    format!("立即重启（{secs} 秒）")
}

/// 重启提示弹窗：居中、半透明遮罩；左「取消自动重启」，右「立即重启（N 秒）」。
/// 弹窗打开时底栏不重复放主按钮；取消后弹窗消失，底部恢复手动按钮。
pub unsafe fn restart_modal(app: &mut AppState, c: &Canvas, t: &Theme, area: &RECT) {
    let Some((secs, is_pe)) = app.restart_prompt() else {
        return;
    };
    let px = |v: i32| t.px(v);
    c.fill_alpha(area, 0x0B0D12, 54);

    let card_w = px(430);
    let pad = px(22);
    let title = if is_pe {
        "系统安装完成，需要重启"
    } else {
        "PE 部署准备完成，需要重启"
    };
    let body = restart_modal_body(is_pe);
    let title_size = px(18);
    let lh_t = c.measure("汉", title_size, 700).cy;
    let body_size = px(14);
    let body_w = (card_w - pad * 2).max(1);
    let lines = widgets::wrap_lines(c, body, body_size, W_BODY, body_w);
    let lh_b = px(23).max(c.measure("汉", body_size, W_BODY).cy);
    let btn_h = t.btn_h;
    let gap_y = px(18);
    let card_h = pad * 2 + lh_t + px(10) + lines.len() as i32 * lh_b + gap_y + btn_h;

    let cx = (area.left + area.right) / 2;
    let cy = (area.top + area.bottom) / 2;
    let card = rc(cx - card_w / 2, cy - card_h / 2, card_w, card_h);

    // 先铺全屏遮罩（吞点击），再画卡片与按钮；按钮后注册，命中优先级更高。
    app.push(ElemKind::Blank, *area, true, false);
    c.sprite(SpriteId::Bar, &card);
    c.round_stroke(&card, t.line, px(10), 1);

    c.text(
        card.left + pad,
        card.top + pad,
        title,
        t.ink,
        title_size,
        700,
    );
    let mut ty = card.top + pad + lh_t + px(10);
    for line in &lines {
        c.text(card.left + pad, ty, line, t.ink2, body_size, W_BODY);
        ty += lh_b;
    }

    let gap = px(10);
    let bw = (card_w - pad * 2 - gap) / 2;
    let by = card.bottom - pad - btn_h;
    let cancel = rc(card.left + pad, by, bw, btn_h);
    let restart = rc(cancel.right + gap, by, bw, btn_h);

    let id = app.elems.len();
    widgets::button(
        c,
        t,
        &cancel,
        "取消自动重启",
        BtnVariant::Ghost,
        BtnState {
            hovered: app.hover == Some(id),
            pressed: app.pressed == Some(id),
            enabled: true,
        },
    );
    let cancel_action = if is_pe {
        Action::CancelPeRestart
    } else {
        Action::CancelPrepRestart
    };
    app.push(ElemKind::Act(cancel_action), cancel, true, false);

    let id2 = app.elems.len();
    let label = restart_modal_button_label(secs);
    widgets::button(
        c,
        t,
        &restart,
        &label,
        BtnVariant::Primary,
        BtnState {
            hovered: app.hover == Some(id2),
            pressed: app.pressed == Some(id2),
            enabled: true,
        },
    );
    app.push(ElemKind::Act(Action::RestartNow), restart, true, false);
}
