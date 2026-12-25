//! 镜像下载页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责下载页布局与命中区；下载状态仍来自 AppState。

use super::*;

// ============ 镜像下载（三栏：系统 / 版本 / 详情 + 常驻悬浮下载条）============

/// 尺寸档位（4px 基数，随 DPI 缩放）。
pub(super) fn pxv(t: &Theme, v: i32) -> i32 {
    t.px(v)
}

/// 选中行：浅蓝 pill + 左强调条（留 1px 描边余量，不压面板圆角）。
/// 镜像下载的版本列表与系统安装的 Windows 版本列表共用这套选中语言。
pub(super) fn sel_pill(c: &Canvas, t: &Theme, row: &RECT) {
    c.round_rect(row, t.accent_soft, t.accent_soft, pxv(t, 6));
    let bar = RECT {
        left: row.left,
        top: row.top + pxv(t, 9),
        right: row.left + pxv(t, 3),
        bottom: row.bottom - pxv(t, 9),
    };
    c.round_rect(&bar, t.accent, t.accent, pxv(t, 2));
}

/// 生命周期状态点（6px 实心 + 同色淡晕）。
fn life_dot(c: &Canvas, t: &Theme, x: i32, cy: i32, life: u8) {
    let d = pxv(t, 6);
    let color = match life {
        0 => t.ok,
        1 => t.warn,
        _ => t.ink3,
    };
    // 状态点 6px 实心 + 3px 同色 14% 光晕（预览规范；不要再画白色圆底，
    // 否则在浅色模式选中行/浅色底上会出现突兀的白圈）。
    let halo = pxv(t, 12);
    let cx = x + d / 2;
    c.round_rect_alpha(
        &rc(cx - halo / 2, cy - halo / 2, halo, halo),
        color,
        halo / 2,
        36,
    );
    c.round_rect(&rc(x, cy - d / 2, d, d), color, color, d / 2);
}

/// 面板：烘焙卡片（圆角 8 + shadow-1）+ 表头 + 下分隔线。返回内容区顶部 y。
fn dl_pane(c: &Canvas, t: &Theme, r: &RECT, title: &str, right: &str) -> i32 {
    c.sprite(SpriteId::Card, r);
    let pad = pxv(t, 14);
    let head_h = pxv(t, 38);
    let m = c.measure(title, t.font_body, W_STRONG);
    c.text(
        r.left + pad,
        r.top + (head_h - m.cy) / 2,
        title,
        t.ink,
        t.font_body,
        W_STRONG,
    );
    if !right.is_empty() {
        let mm = c.measure(right, t.font_mini, W_BODY);
        c.text(
            r.right - pad - mm.cx,
            r.top + (head_h - mm.cy) / 2,
            right,
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    }
    c.fill(
        &RECT {
            left: r.left + 1,
            top: r.top + head_h,
            right: r.right - 1,
            bottom: r.top + head_h + 1,
        },
        t.line,
    );
    r.top + head_h + 1
}

/// 行内「下载」：软底蓝字 + 1px 蓝边（选中行底色也是浅蓝，没有边框就"没轮廓"了）；
/// hover 转实心；`enabled=false` 时灰底且不注册命中。
unsafe fn dl_soft_btn(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x_right: i32,
    y: i32,
    label: &str,
    kind: ElemKind,
    enabled: bool,
    on_tint: bool,
) {
    let pad = pxv(t, 12);
    let h = pxv(t, 26);
    let m = c.measure(label, t.font_mini, W_STRONG);
    let w = m.cx + pad * 2;
    let r = rc(x_right - w, y, w, h);
    let id = app.elems.len();
    let hovered = enabled && app.hover == Some(id);
    let (bg, border, fg) = if !enabled {
        (t.bg, t.line, t.ink3)
    } else if hovered {
        (t.accent, t.accent, t.accent_ink)
    } else if on_tint {
        // 选中行：按钮直接实心强调蓝（浅蓝底上「白底」会糊成一片）
        (t.accent, t.accent, t.accent_ink)
    } else {
        (t.accent_soft, t.accent_line, t.accent)
    };
    c.round_rect(&r, bg, border, pxv(t, 6));
    c.text(
        r.left + pad,
        y + (h - m.cy) / 2,
        label,
        fg,
        t.font_mini,
        W_STRONG,
    );
    app.push(kind, r, enabled, true);
}

/// 行内「暂无」：与「下载」同高同圆角的灰 pill（无命中，不是按钮）。
fn dl_miss_pill(c: &Canvas, t: &Theme, x_right: i32, y: i32, label: &str) {
    let pad = pxv(t, 12);
    let h = pxv(t, 26);
    let m = c.measure(label, t.font_mini, W_STRONG);
    let w = m.cx + pad * 2;
    let r = rc(x_right - w, y, w, h);
    c.round_rect(&r, t.bg, t.line, pxv(t, 6));
    c.text(
        r.left + pad,
        y + (h - m.cy) / 2,
        label,
        t.ink3,
        t.font_mini,
        W_STRONG,
    );
}

/// 百分比文案：小于 10% 保留一位小数（大文件 1% 要几十秒，整数会像卡住）。
fn pct_text(p: f32) -> String {
    if p >= 99.95 {
        "100%".to_string()
    } else if p < 10.0 {
        format!("{:.1}%", p)
    } else {
        format!("{}%", p.floor() as i32)
    }
}

/// aria2 的 ETA（`28m25s` / `1h2m3s` / `45s`）→ 定宽 `HH:MM:SS`；解析不出就原样返回。
/// 定宽 + 补零：秒数变化不会改变字符串宽度，读数行不会左右跳。
pub(super) fn eta_text(s: &str) -> String {
    let (mut h, mut m, mut sec) = (0i32, 0i32, 0i32);
    let mut num = String::new();
    let mut ok = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else {
            let v: i32 = num.parse().unwrap_or(0);
            num.clear();
            match ch {
                'h' => {
                    h = v;
                    ok = true;
                }
                'm' => {
                    m = v;
                    ok = true;
                }
                's' => {
                    sec = v;
                    ok = true;
                }
                _ => {}
            }
        }
    }
    if !ok {
        return s.to_string();
    }
    format!("{h:02}:{m:02}:{sec:02}")
}

/// 镜像格式：直接取文件名后缀（ISO / ESD / WIM），不额外存一份、不会和文件名不一致。
fn file_ext(name: &str) -> String {
    name.rsplit('.')
        .next()
        .filter(|e| !e.is_empty() && *e != name)
        .map(|e| e.to_ascii_uppercase())
        .unwrap_or_else(|| "—".to_string())
}

/// 内部版本的主版本号（`26300.9457` → `26300`）：列表里只显示这一段，精确版本在详情里。
fn build_major(build: &str) -> &str {
    build.split('.').next().unwrap_or(build)
}

/// 路径拆成「根前缀 + 各段」：`D:\` / `\\server\share\` / 空（相对路径）。
/// 单独拆出来是为了省略时**不丢掉盘符和服务器名**（否则 `D:\` 会缩成 `…\D:`）。
fn path_split(path: &str) -> (String, Vec<String>) {
    let p = path.trim_end_matches('\\');
    if p.is_empty() {
        return (String::new(), Vec::new());
    }
    if let Some(body) = p.strip_prefix("\\\\") {
        // UNC：\\server\share\rest...
        let mut it = body.splitn(3, '\\');
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        let rest = it.next().unwrap_or("");
        let prefix = if share.is_empty() {
            format!("\\\\{server}\\")
        } else {
            format!("\\\\{server}\\{share}\\")
        };
        let segs = if rest.is_empty() {
            Vec::new()
        } else {
            rest.split('\\').map(|s| s.to_string()).collect()
        };
        return (prefix, segs);
    }
    if p.len() >= 2 && p.as_bytes()[1] == b':' {
        let prefix = format!("{}\\", &p[..2]);
        let rest = p[2..].trim_start_matches('\\');
        let segs = if rest.is_empty() {
            Vec::new()
        } else {
            rest.split('\\').map(|s| s.to_string()).collect()
        };
        return (prefix, segs);
    }
    let segs = p
        .split('\\')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    (String::new(), segs)
}

/// 从长到短的候选写法：原样 → 根+…+末两段 → 根+…+末段 → 末段。
fn path_candidates(path: &str) -> Vec<String> {
    let (prefix, segs) = path_split(path);
    let join = |v: &[String]| v.join("\\");
    let mut out = vec![format!("{}{}", prefix, join(&segs))];
    for keep in [2usize, 1] {
        if segs.len() > keep {
            let tail = join(&segs[segs.len() - keep..]);
            out.push(format!("{prefix}…\\{tail}"));
        }
    }
    if let Some(last) = segs.last() {
        out.push(format!("{prefix}…\\{last}"));
        out.push(last.clone());
    }
    if !prefix.is_empty() {
        out.push(prefix);
    }
    out.dedup();
    out
}

/// 保存位置显示（等宽小字）：整条放得下就原样，放不下按候选逐级省略。
fn fit_path(c: &Canvas, t: &Theme, path: &str, max_w: i32) -> String {
    for cand in path_candidates(path) {
        if c.measure_mono(&cand, t.font_mini, W_BODY).cx <= max_w {
            return cand;
        }
    }
    path.to_string()
}

/// 大字号路径：同上，只是量的是标题字号。
pub(super) fn fit_path_px(c: &Canvas, path: &str, size: i32, weight: i32, max_w: i32) -> String {
    for cand in path_candidates(path) {
        if c.measure(&cand, size, weight).cx <= max_w {
            return cand;
        }
    }
    path.to_string()
}

/// 详情右列的小 pill（good = 绿底、pend = 灰底）。
fn dt_pill(c: &Canvas, t: &Theme, r: &RECT, label: &str, good: bool, h: i32) -> i32 {
    let pw = c.measure(label, t.font_mini, W_STRONG).cx + pxv(t, 16);
    let pr = rc(r.right - pw, r.top + (h - pxv(t, 20)) / 2, pw, pxv(t, 20));
    let (bg, fg) = if good {
        (t.ok_soft, t.ok)
    } else {
        (t.bg, t.ink3)
    };
    c.round_rect(&pr, bg, bg, pxv(t, 5));
    let cy = c.measure(label, t.font_mini, W_STRONG).cy;
    c.text(
        pr.left + pxv(t, 8),
        pr.top + (pxv(t, 20) - cy) / 2,
        label,
        fg,
        t.font_mini,
        W_STRONG,
    );
    h
}

/// 详情键值行（标签灰小字 / 值右对齐加粗 + 行底细分隔线）。
fn dt_row(c: &Canvas, t: &Theme, r: &RECT, k: &str, v: &str, h: i32) -> i32 {
    let km = c.measure(k, t.font_mini, W_BODY);
    let ty = r.top + (h - km.cy) / 2;
    c.text(r.left, ty, k, t.ink3, t.font_mini, W_BODY);
    let vmax = (r.right - r.left - km.cx - pxv(t, 12)).max(pxv(t, 40));
    let vw = c.measure(v, t.font_mini, W_STRONG).cx;
    if vw <= vmax {
        c.text_right(r.right, ty, v, t.ink, t.font_mini, W_STRONG, false);
    } else {
        c.text_ellipsis(
            &rc(r.right - vmax, ty, vmax, km.cy),
            v,
            t.ink,
            t.font_mini,
            W_STRONG,
            false,
        );
    }
    c.fill(
        &RECT {
            left: r.left,
            top: r.top + h,
            right: r.right,
            bottom: r.top + h + 1,
        },
        t.line,
    );
    h
}

/// 状态盘图标：0 下载 / 1 暂停 / 2 完成 / 3 失败。
/// `scale` 只放大笔画构图（线宽不变），供 40px 图标块与 24px 队列行分别取用。
pub(super) fn dl_glyph(c: &Canvas, t: &Theme, kind: u8, cx: i32, cy: i32, color: u32, scale: f32) {
    let w = (t.px(2)).max(1);
    let px = |v: f32| (v * t.dpi as f32 / 96.0 * scale).round() as i32;
    match kind {
        0 => {
            c.line(cx, cy - px(6.0), cx, cy + px(4.0), color, w);
            c.polyline(
                &[
                    (cx - px(4.0), cy + px(1.0)),
                    (cx, cy + px(5.0)),
                    (cx + px(4.0), cy + px(1.0)),
                ],
                color,
                w,
            );
            c.line(
                cx - px(6.0),
                cy + px(8.0),
                cx + px(6.0),
                cy + px(8.0),
                color,
                w,
            );
        }
        1 => {
            let pw = (t.px(3)).max(2);
            c.line(
                cx - px(3.0),
                cy - px(5.0),
                cx - px(3.0),
                cy + px(5.0),
                color,
                pw,
            );
            c.line(
                cx + px(3.0),
                cy - px(5.0),
                cx + px(3.0),
                cy + px(5.0),
                color,
                pw,
            );
        }
        2 => {
            c.polyline(
                &[
                    (cx - px(5.0), cy),
                    (cx - px(1.0), cy + px(4.0)),
                    (cx + px(5.0), cy - px(4.0)),
                ],
                color,
                w + 1,
            );
        }
        _ => {
            c.line(cx, cy - px(5.0), cx, cy + px(1.0), color, w + 1);
            c.round_rect(
                &rc(cx - px(1.0), cy + px(4.0), px(2.0), px(2.0)),
                color,
                color,
                px(1.0),
            );
        }
    }
}

/// 队列弹层：挂在「队列」按钮正下方（右边缘对齐），最多显示 3 条。
unsafe fn dl_queue_panel(app: &mut AppState, c: &Canvas, t: &Theme, limit_bottom: i32) {
    let pad = pxv(t, 14);
    let nm = c.measure("汉", t.font_mini, W_STRONG);
    let sm = c.measure("汉", t.font_mini, W_BODY);
    let row_h = nm.cy + sm.cy + pxv(t, 16);
    let head_h = pxv(t, 32);
    // 只有存在「已完成 / 失败」记录时才需要底部「清空记录」，否则不留空白
    let foot_h = if app.dl_queue.iter().any(|t| t.done || t.failed) {
        pxv(t, 28)
    } else {
        0
    };
    let total_n = app.dl_queue.len();
    let max_scroll = total_n.saturating_sub(QUEUE_VISIBLE);
    if app.queue_scroll > max_scroll {
        app.queue_scroll = max_scroll;
    }
    let start = app.queue_scroll;
    let shown = total_n.min(QUEUE_VISIBLE);
    let empty = total_n == 0;
    let h = head_h + if empty { row_h } else { row_h * shown as i32 } + foot_h;
    let w = pxv(t, 480);
    // 面板局部坐标从 0 开始；实际位置由「队列」按钮决定（下方、右对齐）
    let y0 = 0;
    let (dx, dy) = match app.dl_chip {
        Some(ch) => {
            let mut top = ch.bottom + pxv(t, 8);
            if top + h > limit_bottom {
                top = (limit_bottom - h).max(0);
            }
            ((ch.right - w).max(0), top - y0)
        }
        None => (0, 0),
    };
    let elem_start = app.elems.len();
    let old_org = c.set_origin(app.origin_x + dx, app.origin_y + dy);
    // 滚轮命中区（内容坐标；绘制先按本地坐标，末尾统一平移）
    app.queue_rect = rc(0, y0, w, h);
    c.sprite(SpriteId::Bar, &rc(0, y0, w, h));
    // 弹层背景吞掉点击：点空白处不会穿透到后面的「更改 / 版本行」
    app.push(ElemKind::Blank, rc(0, y0, w, h), true, true);

    // 标题（Edge 的下载气泡只有标题，不做合计）
    let hy = y0 + (head_h - nm.cy) / 2;
    c.text(pad, hy, "下载", t.ink, t.font_mini, W_STRONG);

    let mut y = y0 + head_h;

    if empty {
        let cy = y + row_h / 2;
        c.text_ellipsis(
            &rc(
                pad + pxv(t, 4),
                cy - sm.cy / 2,
                w - pad * 2 - pxv(t, 4),
                sm.cy,
            ),
            "暂无下载任务 · 在版本列表点「下载」",
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
    }

    // 任务列表（最新的在最上面；下载中的就地显示进度，完成的记录留在这里）
    // 列宽按行状态自适应：普通三按钮 / 完成三按钮 / 文件已删除两按钮；文件名尽量给足
    let bw = c.measure("暂停", t.font_mini, W_STRONG).cx + pxv(t, 16);
    let b_dir = c.measure("文件夹", t.font_mini, W_STRONG).cx + pxv(t, 16);
    let b_redo = c.measure("重新下载", t.font_mini, W_STRONG).cx + pxv(t, 16);
    let b_act = c
        .measure("进入安装", t.font_mini, W_STRONG)
        .cx
        .max(c.measure("PE 写入", t.font_mini, W_STRONG).cx)
        + pxv(t, 16);
    let done_ops = bw + b_dir + b_act + pxv(t, 12);
    let miss_ops = bw + b_redo + pxv(t, 6);
    let status_w = pxv(t, 78);
    let name_x = pad + pxv(t, 34);

    let queued = app.dl_queue.clone();
    let total_now = queued.len();
    for d in start..(start + shown).min(total_now) {
        let i = total_now - 1 - d; // 最新加入的排最上面
        let task = &queued[i];
        let cy = y + (row_h - pxv(t, 10)) / 2;
        let name_y = cy - (nm.cy + sm.cy + pxv(t, 2)) / 2;
        let sub_y = name_y + nm.cy + pxv(t, 2);
        let Some(v) = mock::DL_SYSTEMS
            .get(task.sys)
            .and_then(|x| x.versions.get(task.pick))
        else {
            y += row_h;
            continue;
        };
        let done = task.done;
        let missing = done && task.missing;
        let failed = task.failed && !done;
        let paused = task.paused && !done && !failed;
        let running = !done && !failed && !paused;
        let live_now = task
            .live
            .as_ref()
            .and_then(|l| l.lock().ok())
            .map(|g| (g.pct, g.speed, g.eta.clone()));
        let pct = if done {
            100.0
        } else {
            live_now.as_ref().map(|(p, _, _)| *p).unwrap_or(task.pct)
        };
        // 按钮区按这一行的状态取宽：普通三按钮 / 完成三按钮 / 文件已删除两按钮
        let ops_w = if missing {
            miss_ops
        } else if done {
            done_ops
        } else {
            b_dir + bw * 2 + pxv(t, 12)
        };
        let st_r = w - pad - ops_w - pxv(t, 10);
        let name_max = (w - pad - ops_w - status_w - pxv(t, 14) - name_x).max(pxv(t, 60));

        // 行悬停底色（Edge 有）：整行先登记一个不触发动作的区域，按钮后登记优先命中
        let row_rc = rc(
            pad - pxv(t, 6),
            y + pxv(t, 2),
            w - pad * 2 + pxv(t, 12),
            row_h - pxv(t, 4),
        );
        let row_id = app.elems.len();
        let row_hover = app.hover == Some(row_id);
        app.push(ElemKind::Blank, row_rc, true, true);
        if row_hover {
            c.round_rect(&row_rc, t.bg, t.bg, pxv(t, 8));
        }

        // 图标：统一 24×24，箭头 / 暂停 / 完成 / 失败同尺寸
        let ir = rc(pad, cy - pxv(t, 12), pxv(t, 24), pxv(t, 24));
        let (bg, fg, g) = if missing {
            (t.bg, t.ink3, 3u8)
        } else if done {
            (t.ok_soft, t.ok, 2u8)
        } else if failed {
            (t.danger_soft, t.danger, 3u8)
        } else if running {
            (t.accent_soft, t.accent, 0)
        } else if paused {
            (t.warn_soft, t.warn, 1)
        } else {
            (t.bg, t.ink3, 0)
        };
        c.round_rect(&ir, bg, bg, pxv(t, 7));
        dl_glyph(c, t, g, ir.left + pxv(t, 12), ir.top + pxv(t, 12), fg, 1.0);

        let sub = if missing {
            format!("{} · 文件已删除", v.size)
        } else if done {
            format!("{} · 下载完成", v.size)
        } else if failed {
            // Edge 显示失败原因
            let reason = task.err.as_deref().unwrap_or("下载中断");
            format!("{} · {}", v.size, reason)
        } else if paused {
            format!("{} · 已下载 {}", v.size, file_size_text(task.bytes))
        } else if task.checking {
            // 下载已完成、SHA-256 还在算：这段时间别显示成卡在 100%
            format!("{} · 正在校验 SHA-256…", v.size)
        } else {
            let (spd, eta) = live_now
                .as_ref()
                .map(|(_, s, e)| (*s, e.clone()))
                .unwrap_or((0, None));
            let spd = if spd > 0 {
                format!("{}/s · ", file_size_text(spd))
            } else {
                String::new()
            };
            let left = eta.map(|e| eta_text(&e)).unwrap_or_else(|| "—".to_string());
            format!("{} · {}剩余 {}", v.size, spd, left)
        };

        // 文件名（已完成的行：点文件名 = 打开镜像，悬停显示下划线）
        let name_w = c
            .measure(v.file, t.font_mini, W_STRONG)
            .cx
            .min(name_max)
            .max(pxv(t, 20));
        let name_id = app.elems.len();
        let name_hover = app.hover == Some(name_id);
        c.text_ellipsis(
            &rc(name_x, name_y, name_max, nm.cy),
            v.file,
            t.ink,
            t.font_mini,
            W_STRONG,
            false,
        );
        if done && !missing {
            if name_hover {
                c.line(
                    name_x,
                    name_y + nm.cy - pxv(t, 1),
                    name_x + name_w,
                    name_y + nm.cy - pxv(t, 1),
                    t.accent,
                    t.px(1).max(1),
                );
            }
            app.push(
                ElemKind::Act(Action::DlOpenFile(task.sys, task.pick)),
                rc(name_x, name_y, name_w, nm.cy),
                true,
                true,
            );
        }
        c.text_ellipsis(
            &rc(name_x, sub_y, name_max, sm.cy),
            &sub,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );

        // 行内细进度条（浏览器式）
        let bar_h = pxv(t, 4);
        let bar = rc(
            name_x,
            y + row_h - pxv(t, 9),
            (w - pad - name_x).max(pxv(t, 40)),
            bar_h,
        );
        c.round_rect(&bar, t.line, t.line, bar_h / 2);
        let (frac, bar_col) = if missing {
            (0.0f32, t.ink3)
        } else if done {
            (1.0f32, t.ok)
        } else if failed {
            ((task.pct / 100.0).clamp(0.0, 1.0), t.danger)
        } else if running {
            ((pct / 100.0).clamp(0.0, 1.0), t.accent)
        } else if paused {
            ((task.pct / 100.0).clamp(0.0, 1.0), t.warn)
        } else {
            (0.0, t.accent)
        };
        if frac > 0.0 {
            let fw = ((bar.right - bar.left) as f32 * frac) as i32;
            if fw > pxv(t, 6) {
                c.round_rect(
                    &rc(bar.left, bar.top, fw, bar_h),
                    bar_col,
                    bar_col,
                    bar_h / 2,
                );
            }
        }

        if missing {
            let status = "文件已删除";
            let stm = c.measure(status, t.font_mini, W_STRONG);
            c.text_right(
                st_r,
                cy - stm.cy / 2,
                status,
                t.ink3,
                t.font_mini,
                W_STRONG,
                false,
            );
        } else if done {
            let status = "已完成";
            let stm = c.measure(status, t.font_mini, W_STRONG);
            c.text_right(
                st_r,
                cy - stm.cy / 2,
                status,
                t.ok,
                t.font_mini,
                W_STRONG,
                false,
            );
        } else if failed {
            let status = "下载失败";
            let stm = c.measure(status, t.font_mini, W_STRONG);
            c.text_right(
                st_r,
                cy - stm.cy / 2,
                status,
                t.danger,
                t.font_mini,
                W_STRONG,
                false,
            );
        } else if running {
            let status = format!("下载中 {}", pct_text(pct));
            let stm = c.measure(&status, t.font_mini, W_STRONG);
            c.text_right(
                st_r,
                cy - stm.cy / 2,
                &status,
                t.accent,
                t.font_mini,
                W_STRONG,
                false,
            );
        } else {
            let status = format!("已暂停 {}", pct_text(task.pct));
            let stm = c.measure(&status, t.font_mini, W_STRONG);
            c.text_right(
                st_r,
                cy - stm.cy / 2,
                &status,
                t.warn,
                t.font_mini,
                W_STRONG,
                false,
            );
        }

        // 按钮（右→左）：完成 = 进入安装 / 文件夹 / 取消；其余 = 文件夹 / 暂停|继续|重试 / 取消
        // 文件已删除 = 重新下载 / 取消（Edge 允许对已删除文件重新下载）
        let right_x = w - pad;
        let gap = pxv(t, 6);
        if done && !missing {
            let pe = mock::DL_SYSTEMS
                .get(task.sys)
                .map(|s| s.pe)
                .unwrap_or(false);
            q_btn(
                app,
                c,
                t,
                right_x,
                cy,
                "取消",
                Action::DlQueueRemove(i),
                true,
                false,
            );
            q_btn(
                app,
                c,
                t,
                right_x - bw - gap,
                cy,
                "文件夹",
                Action::DlOpenDir(task.sys, task.pick),
                false,
                false,
            );
            let act_x = right_x - bw - gap - b_dir - gap;
            if pe {
                q_btn(
                    app,
                    c,
                    t,
                    act_x,
                    cy,
                    "PE 写入",
                    Action::DlPeWrite(task.sys, task.pick),
                    false,
                    true,
                );
            } else {
                q_btn(
                    app,
                    c,
                    t,
                    act_x,
                    cy,
                    "进入安装",
                    Action::DlInstallAt(task.sys, task.pick),
                    false,
                    true,
                );
            }
        } else if missing {
            q_btn(
                app,
                c,
                t,
                right_x,
                cy,
                "取消",
                Action::DlQueueRemove(i),
                true,
                false,
            );
            q_btn(
                app,
                c,
                t,
                right_x - bw - gap,
                cy,
                "重新下载",
                Action::DlQueueResume(i),
                false,
                false,
            );
        } else {
            q_btn(
                app,
                c,
                t,
                right_x,
                cy,
                "取消",
                Action::DlQueueRemove(i),
                true,
                false,
            );
            let (lbl, act) = if failed {
                ("重试", Action::DlQueueResume(i))
            } else if paused {
                ("继续", Action::DlQueueResume(i))
            } else {
                ("暂停", Action::DlQueuePause(i))
            };
            q_btn(app, c, t, right_x - bw - gap, cy, lbl, act, false, false);
            q_btn(
                app,
                c,
                t,
                right_x - bw - gap - bw - gap,
                cy,
                "文件夹",
                Action::DlOpenDir(task.sys, task.pick),
                false,
                false,
            );
        }
        y += row_h;
    }

    // 滚动条（列表超过一屏时；可拖动）
    if total_n > QUEUE_VISIBLE {
        let bar_x = w - pxv(t, 7);
        let top = y0 + head_h + pxv(t, 4);
        let bot = y0 + h - foot_h - pxv(t, 4);
        let track = rc(bar_x, top, pxv(t, 3), bot - top);
        c.round_rect(&track, t.line, t.line, pxv(t, 2));
        let frac = QUEUE_VISIBLE as f32 / total_n as f32;
        let th = (((bot - top) as f32 * frac) as i32)
            .max(pxv(t, 16))
            .min(bot - top);
        let ty =
            top + (((bot - top - th) as f32) * (start as f32 / max_scroll.max(1) as f32)) as i32;
        let thumb = rc(bar_x, ty, pxv(t, 3), th);
        c.round_rect(&thumb, t.sbar, t.sbar, pxv(t, 2));
        let (ox, oy) = (app.origin_x, app.origin_y);
        app.sbar_queue = Some(SbarGeom {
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
            max: max_scroll as i32,
        });
    } else {
        app.sbar_queue = None;
    }

    // 底部：只有「已完成 / 失败」记录时才出现一条紧凑的「清空记录」
    if foot_h > 0 {
        let fy = y0 + h - foot_h;
        c.fill(
            &RECT {
                left: pxv(t, 10),
                top: fy,
                right: w - pxv(t, 10),
                bottom: fy + 1,
            },
            t.line,
        );
        let cm = c.measure("清空记录", t.font_mini, W_STRONG);
        let cx = w - pad - cm.cx;
        let cy2 = fy + foot_h / 2;
        let r = rc(
            cx - pxv(t, 6),
            cy2 - pxv(t, 12),
            cm.cx + pxv(t, 12),
            pxv(t, 24),
        );
        let hovered = app.hover == Some(app.elems.len());
        if hovered {
            c.round_rect(&r, t.bg, t.bg, pxv(t, 5));
        }
        c.text(
            cx,
            cy2 - cm.cy / 2,
            "清空记录",
            t.accent,
            t.font_mini,
            W_STRONG,
        );
        app.push(ElemKind::Act(Action::DlQueueClear), r, true, true);
    }

    // 恢复画布原点，并把这一层登记的元素 / 命中区一起平移到按钮下方
    c.set_origin(old_org.x, old_org.y);
    let shifted = |r: RECT| rc(r.left + dx, r.top + dy, r.right - r.left, r.bottom - r.top);
    app.queue_rect = shifted(app.queue_rect);
    if let Some(g) = app.sbar_queue {
        app.sbar_queue = Some(SbarGeom {
            track: shifted(g.track),
            thumb: shifted(g.thumb),
            max: g.max,
        });
    }
    for e in app.elems.iter_mut().skip(elem_start) {
        e.rc = shifted(e.rc);
    }
}

/// 队列弹层里的小按钮（高 22）。
unsafe fn q_btn(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x_right: i32,
    cy: i32,
    label: &str,
    action: Action,
    danger: bool,
    accent: bool,
) -> i32 {
    let m = c.measure(label, t.font_mini, W_STRONG);
    let h = pxv(t, 22);
    let w = m.cx + pxv(t, 16);
    let r = rc(x_right - w, cy - h / 2, w, h);
    let hovered = app.hover == Some(app.elems.len());
    let (bg, bd, fg) = if hovered {
        (t.bg, t.line_strong, t.ink)
    } else if accent {
        (t.accent_soft, t.accent_line, t.accent)
    } else if danger {
        (t.card, t.line_strong, t.danger)
    } else {
        (t.card, t.line_strong, t.ink2)
    };
    c.round_rect(&r, bg, bd, pxv(t, 5));
    c.text_center(&r, label, fg, t.font_mini, W_STRONG);
    app.push(ElemKind::Act(action), r, true, true);
    w
}

pub(super) unsafe fn download(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let y0 = head(app, c, t, w, 0, "镜像下载", PAGES[PAGE_DOWNLOAD].1);
    // 撑满视口：两栏列表 + 右详情，本页不整页滚动
    let view_h = app.viewport.bottom - app.viewport.top - t.content_top;
    let cols_top = y0 + pxv(t, 12);
    let gap = pxv(t, 12);
    // 右栏按比例收；版本列表吃剩下的宽度
    let right_w = (w * 34 / 100).clamp(pxv(t, 232), pxv(t, 300));
    let mid_w = (w - right_w - gap).max(pxv(t, 260));

    // 顶部系统 tab（替代原来的左栏列表）
    let tab_h = pxv(t, 34);
    let mut tx = 0;
    for (i, s) in mock::DL_SYSTEMS.iter().enumerate() {
        let m = c.measure(s.name, t.font_body, W_STRONG);
        let tw = m.cx + pxv(t, 28);
        if tx + tw > w {
            break;
        }
        let r = rc(tx, cols_top, tw, tab_h);
        let id = app.elems.len();
        let active = app.dl_sys == i;
        let hovered = app.hover == Some(id);
        let (bg, border, fg) = if active {
            (t.accent_soft, t.accent_line, t.accent)
        } else if hovered {
            (t.card, t.line_strong, t.ink)
        } else {
            (t.card, t.line, if s.life == 2 { t.ink3 } else { t.ink2 })
        };
        c.round_rect(&r, bg, border, pxv(t, 8));
        c.text(
            tx + pxv(t, 14),
            cols_top + (tab_h - m.cy) / 2,
            s.name,
            fg,
            t.font_body,
            W_STRONG,
        );
        app.push(ElemKind::DlSys(i), r, true, true);
        tx += tw + pxv(t, 8);
    }

    // 下载队列入口：和系统 tab 同一行、同尺寸，贴最右侧（数字 = 未结束的任务数，与 Edge 工具栏一致）
    {
        let qn = app.dl_active_count();
        let chip_label = if qn > 0 {
            format!("队列 {qn}")
        } else {
            "队列".to_string()
        };
        let cm = c.measure(&chip_label, t.font_body, W_STRONG);
        // 文字 + 左右内边距 + 与文字之间的间隔 + 下拉三角的宽度。
        // 之前只有 +28px，三角贴到最后一个数字上，看起来像「队列 2→」。
        let chip_w = cm.cx + pxv(t, 40);
        let r = rc(w - chip_w, cols_top, chip_w, tab_h);
        let id = app.elems.len();
        let hovered = app.hover == Some(id);
        let (bg, bd, fg) = if hovered || app.queue_open {
            (t.accent_soft, t.accent_line, t.accent)
        } else if qn > 0 {
            (t.bg, t.line_strong, t.ink)
        } else {
            (t.bg, t.line_strong, t.ink3)
        };
        c.round_rect(&r, bg, bd, pxv(t, 8));
        c.text(
            r.left + pxv(t, 14),
            r.top + (tab_h - cm.cy) / 2,
            &chip_label,
            fg,
            t.font_body,
            W_STRONG,
        );
        let cx = r.right - pxv(t, 13);
        let cy = r.top + tab_h / 2;
        // polyline 不会自动闭合；原来三点的三角形少画了一条边，像个右箭头。
        // 补回首点形成完整向下/向上三角，明确表示可以展开/收起队列。
        let tri = if !app.queue_open {
            [
                (cx - pxv(t, 4), cy + pxv(t, 2)),
                (cx + pxv(t, 4), cy + pxv(t, 2)),
                (cx, cy - pxv(t, 3)),
                (cx - pxv(t, 4), cy + pxv(t, 2)),
            ]
        } else {
            [
                (cx - pxv(t, 4), cy - pxv(t, 2)),
                (cx + pxv(t, 4), cy - pxv(t, 2)),
                (cx, cy + pxv(t, 3)),
                (cx - pxv(t, 4), cy - pxv(t, 2)),
            ]
        };
        c.polyline(&tri, fg, t.px(1).max(1));
        app.push(ElemKind::Act(Action::DlQueueToggle), r, true, true);
        app.dl_chip = Some(r);
    }

    let panes_top = cols_top + tab_h + pxv(t, 12);
    // 列表直接吃满到视口底部（不再留常驻下载条）
    let panes_bottom = view_h - pxv(t, 16);
    let panes_h = panes_bottom - panes_top;
    if panes_h < pxv(t, 140) {
        let r = rc(0, panes_top, w, 0);
        widgets::sysnote(c, t, &r, "窗口高度不足，放大窗口后显示版本列表。");
        return view_h;
    }
    let mid = rc(0, panes_top, mid_w, panes_h);
    let right = rc(mid.right + gap, panes_top, right_w, panes_h);

    // ── 版本列表 ──
    let sys = &mock::DL_SYSTEMS[app.dl_sys.min(mock::DL_SYSTEMS.len() - 1)];
    let body = dl_pane(c, t, &mid, "版本", "");
    let row_h = pxv(t, 56);
    if sys.versions.is_empty() {
        let m1 = format!("{} 已停止公开下载。", sys.name);
        let m2 = "本地已有镜像可直接在「系统安装」里使用。";
        let cy = c.measure(&m1, t.font_body, W_STRONG).cy;
        c.text_center(
            &rc(mid.left, body + pxv(t, 26), mid.right - mid.left, cy),
            &m1,
            t.ink2,
            t.font_body,
            W_STRONG,
        );
        let cy2 = c.measure(m2, t.font_mini, W_BODY).cy;
        c.text_center(
            &rc(
                mid.left,
                body + pxv(t, 26) + cy + pxv(t, 6),
                mid.right - mid.left,
                cy2,
            ),
            m2,
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    } else {
        let act_w = pxv(t, 70);
        // 列宽自适应：窄窗口只留「版本 / 日期 / 大小 / 操作」
        let show_state = mid_w >= pxv(t, 400);
        let mut ry = body + pxv(t, 4);
        for (i, v) in sys.versions.iter().enumerate() {
            if ry + row_h > mid.bottom - pxv(t, 6) {
                break;
            }
            let row = rc(
                mid.left + pxv(t, 6),
                ry,
                mid_w - pxv(t, 12),
                row_h - pxv(t, 4),
            );
            // 先登记整行（选中），再画行内按钮 → 按钮后登记，命中优先
            app.push(ElemKind::DlVer(i), row, true, true);
            let id = app.elems.len() - 1;
            let selected = app.dl_pick == i;
            let hovered = app.hover == Some(id);
            if selected {
                sel_pill(c, t, &row);
            } else if hovered {
                c.round_rect(&row, t.bg, t.bg, pxv(t, 6));
            }
            let li = row.left + pxv(t, 10);
            let ty = row.top + pxv(t, 19);
            let act_x = row.right - pxv(t, 8) - act_w;
            // 列宽固定 + 间距均分；某项整列都是「—」就收掉该列（PE 没有日期/大小）
            let show_date = !sys.versions.iter().all(|x| x.date == "—");
            let show_size = !sys.versions.iter().all(|x| x.size == "—");
            let state_w = if show_state { pxv(t, 78) } else { 0 };
            let date_w = if show_date { pxv(t, 84) } else { 0 };
            let size_w = if show_size { pxv(t, 56) } else { 0 };
            let inner = act_x - li;
            let gaps_n = 1 + i32::from(show_state) + i32::from(show_date) + i32::from(show_size);
            let g = ((inner - state_w - date_w - size_w - pxv(t, 96)) / gaps_n)
                .clamp(pxv(t, 10), pxv(t, 52));
            let mut cur = act_x - g;
            if show_size {
                // 预览 .sz：主文字色（ink）+ 600，不是次要灰。
                c.text_right(cur, ty, v.size, t.ink, t.font_mini, W_STRONG, false);
                cur -= size_w + g;
            }
            if show_date {
                c.text_right(cur, ty, v.date, t.ink3, t.font_mini, W_BODY, false);
                cur -= date_w + g;
            }
            if show_state {
                let lm = c.measure(v.life_text, t.font_mini, W_BODY);
                let x0 = cur - lm.cx - pxv(t, 12);
                life_dot(c, t, x0 + pxv(t, 3), ty + lm.cy / 2, v.life);
                c.text(
                    x0 + pxv(t, 12),
                    ty,
                    v.life_text,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                );
                cur -= state_w + g;
            }
            let ver_w = (cur - pxv(t, 4)).max(pxv(t, 56));
            let vm = c.measure(v.v, t.font_body, W_STRONG);
            c.text_ellipsis(
                &rc(li, row.top + pxv(t, 7), ver_w, vm.cy),
                v.v,
                t.ink,
                t.font_body,
                W_STRONG,
                false,
            );
            if v.rec && ver_w > vm.cx + pxv(t, 46) {
                widgets::badge(
                    c,
                    t,
                    li + vm.cx + pxv(t, 6),
                    row.top + pxv(t, 8),
                    "推荐",
                    BadgeKind::Accent,
                );
            }
            // 列表里只显示主版本号（26300），完整内部版本（26300.9457）放到右栏详情；
            // PE 这类没有内部版本的条目就不画这一行
            let major = build_major(v.build);
            if major != "—" {
                let bm = c.measure_mono(major, t.font_mini, W_BODY);
                c.text_ellipsis(
                    &rc(li, row.top + pxv(t, 27), ver_w, bm.cy),
                    major,
                    // 预览 .bi：内部版本号用次要文字色 ink2。
                    t.ink2,
                    t.font_mini,
                    W_BODY,
                    true,
                );
            }
            // 操作列：标记只跟任务身份走
            let task = app.dl_queued(app.dl_sys, i).and_then(|q| {
                let t = &app.dl_queue[q];
                if t.done && t.missing {
                    None
                } else {
                    Some((q, t.paused, t.failed, t.done, t.pct))
                }
            });
            if let Some((qi, paused_t, failed_t, done_t, pct_t)) = task {
                let cy = row.top + (row_h - pxv(t, 4)) / 2;
                if done_t {
                    c.text(
                        row.right - pxv(t, 10) - c.measure("已完成", t.font_mini, W_STRONG).cx,
                        cy - pxv(t, 7),
                        "已完成",
                        t.ok,
                        t.font_mini,
                        W_STRONG,
                    );
                } else if failed_t {
                    // 下载失败：红字，点这块重试
                    let txt = "下载失败";
                    let tm = c.measure(txt, t.font_mini, W_STRONG);
                    let bw = tm.cx + pxv(t, 16);
                    let r = rc(row.right - pxv(t, 8) - bw, cy - pxv(t, 13), bw, pxv(t, 26));
                    let id = app.elems.len();
                    if app.hover == Some(id) {
                        c.round_rect(&r, t.danger_soft, t.danger_soft, pxv(t, 6));
                    }
                    c.text_center(&r, txt, t.danger, t.font_mini, W_STRONG);
                    app.push(ElemKind::Act(Action::DlQueueResume(qi)), r, true, true);
                } else if paused_t {
                    // 已暂停：点这块继续
                    let txt = format!("已暂停 {}", pct_text(pct_t));
                    let tm = c.measure(&txt, t.font_mini, W_STRONG);
                    let bw = tm.cx + pxv(t, 16);
                    let r = rc(row.right - pxv(t, 8) - bw, cy - pxv(t, 13), bw, pxv(t, 26));
                    let id = app.elems.len();
                    if app.hover == Some(id) {
                        c.round_rect(&r, t.warn_soft, t.warn_soft, pxv(t, 6));
                    }
                    c.text_center(&r, &txt, t.warn, t.font_mini, W_STRONG);
                    app.push(ElemKind::Act(Action::DlQueueResume(qi)), r, true, true);
                } else {
                    // 下载中：点这块暂停
                    let txt = format!("下载中 {}", pct_text(pct_t));
                    let tm = c.measure(&txt, t.font_mini, W_STRONG);
                    let bw = tm.cx + pxv(t, 16);
                    let r = rc(row.right - pxv(t, 8) - bw, cy - pxv(t, 13), bw, pxv(t, 26));
                    let id = app.elems.len();
                    if app.hover == Some(id) {
                        c.round_rect(&r, t.accent_soft, t.accent_soft, pxv(t, 6));
                    }
                    c.text_center(&r, &txt, t.accent, t.font_mini, W_STRONG);
                    app.push(ElemKind::Act(Action::DlQueuePause(qi)), r, true, true);
                }
            } else if !v.url.is_empty() {
                dl_soft_btn(
                    app,
                    c,
                    t,
                    act_x + act_w,
                    row.top + (row_h - pxv(t, 4) - pxv(t, 26)) / 2,
                    "下载",
                    ElemKind::Act(Action::DlQueue(i)),
                    true,
                    selected,
                );
            } else {
                // 没有直链：同尺寸灰色 pill（不是按钮，但形状/行高与「下载」一致）
                dl_miss_pill(
                    c,
                    t,
                    act_x + act_w,
                    row.top + (row_h - pxv(t, 4) - pxv(t, 26)) / 2,
                    "暂无",
                );
            }
            ry += row_h;
        }
    }

    // ── 右：下载详情 ──
    let v = sys.versions.get(app.dl_pick);
    let body = dl_pane(c, t, &right, "下载详情", "");
    let pad = pxv(t, 14);
    let dr = rc(right.left + pad, body + pxv(t, 2), right_w - pad * 2, 0);
    // 行高自适应：8 行详情 + 贴底保存块不能叠（面板矮时压缩行高）
    let save_h = pxv(t, 16) + pxv(t, 6) + pxv(t, 38) + pxv(t, 8) + pxv(t, 30);
    let rows_n = if v.is_some() { 8 } else { 1 };
    let avail = (right.bottom - pxv(t, 14) - save_h - pxv(t, 10) - dr.top).max(0);
    let row_h = (avail / rows_n).clamp(pxv(t, 28), pxv(t, 40));
    if let Some(v) = v {
        let mut dy = dr.top;
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "版本",
            &if sys.name == "PE" {
                v.v.to_string()
            } else {
                format!("{} · {}", sys.name, v.v)
            },
            row_h,
        );
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "内部版本",
            v.build,
            row_h,
        );
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "发布日期",
            v.date,
            row_h,
        );
        // 支持状态（带状态点，用 pill 表达）
        {
            let km = c.measure("支持状态", t.font_mini, W_BODY);
            c.text(
                dr.left,
                dy + (row_h - km.cy) / 2,
                "支持状态",
                t.ink3,
                t.font_mini,
                W_BODY,
            );
            let label = v.life_text;
            let pw = c.measure(label, t.font_mini, W_STRONG).cx + pxv(t, 22);
            let pr = rc(dr.right - pw, dy + (row_h - pxv(t, 20)) / 2, pw, pxv(t, 20));
            let (bg, fg) = if v.life == 0 {
                (t.ok_soft, t.ok)
            } else {
                (t.warn_soft, t.warn)
            };
            c.round_rect(&pr, bg, bg, pxv(t, 5));
            life_dot(c, t, pr.left + pxv(t, 8), pr.top + pxv(t, 10), v.life);
            c.text(
                pr.left + pxv(t, 16),
                pr.top + (pxv(t, 20) - km.cy) / 2,
                label,
                fg,
                t.font_mini,
                W_STRONG,
            );
            c.fill(
                &RECT {
                    left: dr.left,
                    top: dy + row_h,
                    right: dr.right,
                    bottom: dy + row_h + 1,
                },
                t.line,
            );
            dy += row_h;
        }
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "语言 / 架构",
            "简体中文 · x64",
            row_h,
        );
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "文件大小",
            v.size,
            row_h,
        );
        dy += dt_row(
            c,
            t,
            &rc(dr.left, dy, dr.right - dr.left, 0),
            "格式",
            &file_ext(v.file),
            row_h,
        );
        // 校验：pill
        {
            let r = rc(dr.left, dy, dr.right - dr.left, 0);
            let km = c.measure("校验", t.font_mini, W_BODY);
            c.text(
                r.left,
                r.top + (row_h - km.cy) / 2,
                "校验",
                t.ink3,
                t.font_mini,
                W_BODY,
            );
            dy += dt_pill(
                c,
                t,
                &r,
                if v.sha256.is_empty() {
                    "暂无"
                } else {
                    "SHA-256 可用"
                },
                !v.sha256.is_empty(),
                row_h,
            );
            c.fill(
                &RECT {
                    left: dr.left,
                    top: dy,
                    right: dr.right,
                    bottom: dy + 1,
                },
                t.line,
            );
        }
    } else {
        dt_row(
            c,
            t,
            &rc(dr.left, dr.top, dr.right - dr.left, 0),
            "状态",
            "无公开版本",
            row_h,
        );
    }

    // 保存位置：贴面板底。单行字段（路径 + 「更改」），整块可点
    let field_h = pxv(t, 34);
    let change_w = c.measure("更改", t.font_mini, W_STRONG).cx + pxv(t, 16);
    let save_path = fit_path(
        c,
        t,
        &app.dl_save_dir,
        right_w - pad * 2 - pxv(t, 18) - change_w,
    );
    let block_h = pxv(t, 16) + pxv(t, 6) + field_h;
    let sx = right.left + pad;
    let sw = right_w - pad * 2;
    let sy = right.bottom - pxv(t, 14) - block_h;
    c.text(sx, sy, "保存位置", t.ink3, t.font_mini, W_BODY);
    let field = rc(sx, sy + pxv(t, 16) + pxv(t, 6), sw, field_h);
    let id = app.elems.len();
    let hovered = app.hover == Some(id);
    c.round_rect(
        &field,
        if hovered { t.accent_soft } else { t.bg },
        if hovered { t.accent_line } else { t.line },
        pxv(t, 6),
    );
    let pc = c.measure_mono("汉", t.font_mini, W_BODY).cy;
    c.text_ellipsis(
        &rc(
            field.left + pxv(t, 9),
            field.top + (field_h - pc) / 2,
            sw - pxv(t, 18) - change_w,
            pc,
        ),
        &save_path,
        if hovered { t.accent } else { t.ink2 },
        t.font_mini,
        W_BODY,
        true,
    );
    let cw = c.measure("更改", t.font_mini, W_STRONG).cx;
    c.text(
        field.right - pxv(t, 9) - cw,
        field.top + (field_h - c.measure("更改", t.font_mini, W_STRONG).cy) / 2,
        "更改",
        t.accent,
        t.font_mini,
        W_STRONG,
    );
    app.push(ElemKind::Act(Action::PickSaveDir), field, true, true);

    // 下载队列弹层（画在最后，压在上面）
    if app.queue_open {
        dl_queue_panel(app, c, t, panes_bottom);
    }
    view_h
}
