//! 第 3 步 · PE 获取页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责 PE 获取页的布局/命中区与只读显示模型。

use super::*;

// ============ 第 3 步 · PE 获取 ============

#[derive(Clone)]
struct PeBtn {
    label: String,
    variant: BtnVariant,
    enabled: bool,
    action: Action,
}

#[derive(Clone)]
struct PeChoice {
    name: String,
    meta: String,
    action: Action,
}

#[derive(Clone)]
struct PeExtra {
    title: String,
    sub: String,
    badge: Option<(String, BadgeKind)>,
    buttons: Vec<PeBtn>,
}

#[derive(Clone, Default)]
struct PeGetView {
    banner: String,
    title: String,
    sub: String,
    badge: Option<(String, BadgeKind)>,
    error: String,
    progress: Option<f32>,
    tone_fail: bool,
    progress_meta: String,
    choices: Vec<PeChoice>,
    pick: Option<usize>,
    buttons: Vec<PeBtn>,
    extra: Option<PeExtra>,
}

/// 第 3 步：PE 获取（新手极简）。只显示标题、副标题（如有）、错误条、进度条与进度信息、
/// 选择列表（多候选时）、按钮行；不显示技术细节、来源清单、日志折叠或文字链接。
unsafe fn draw_pe_get(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y0: i32,
    v: &PeGetView,
) -> i32 {
    let px = |v: i32| t.px(v);
    let mut y = y0;
    if !v.banner.is_empty() {
        let r = rc(0, y, w, 0);
        y += widgets::envbanner(c, t, &r, &v.banner) + px(12);
    }
    let pad = px(20);
    let inner_w = w - pad * 2;
    let lh_sub = c.measure("汉", t.font_caption, W_BODY).cy;
    let sub_lines = if v.sub.is_empty() {
        Vec::new()
    } else {
        widgets::wrap_lines(c, &v.sub, t.font_caption, W_BODY, inner_w)
    };
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;
    let pct_h = px(25) + px(6);
    let err_lines = if v.error.is_empty() {
        Vec::new()
    } else {
        widgets::wrap_lines(c, &v.error, t.font_caption, W_STRONG, inner_w - px(24))
    };
    let err_lh = c.measure("汉", t.font_caption, W_STRONG).cy;
    let err_h = if v.error.is_empty() {
        0
    } else {
        err_lines.len() as i32 * err_lh + px(16) + px(10)
    };

    // 所有出口统一为按钮：主操作保持原 variant，其余 ghost；按标签去重，超宽自动换行。
    let mut items: Vec<PeBtn> = Vec::new();
    for b in &v.buttons {
        if b.label.is_empty() || items.iter().any(|x| x.label == b.label) {
            continue;
        }
        items.push(b.clone());
    }
    let gap = px(8);
    let mut btn_rows: Vec<Vec<usize>> = Vec::new();
    {
        let mut row: Vec<usize> = Vec::new();
        let mut rw = 0;
        for (i, it) in items.iter().enumerate() {
            let bw = btn_w(c, t, &it.label, false);
            if !row.is_empty() && rw + bw + gap > inner_w {
                btn_rows.push(std::mem::take(&mut row));
                rw = 0;
            }
            row.push(i);
            rw += bw + gap;
        }
        if !row.is_empty() {
            btn_rows.push(row);
        }
    }
    let btn_block_h = if btn_rows.is_empty() {
        0
    } else {
        btn_rows.len() as i32 * px(33) + (btn_rows.len() as i32 - 1) * gap + px(10)
    };
    let pick_block_h = if v.choices.is_empty() {
        0
    } else {
        v.choices.len() as i32 * px(44) + (v.choices.len() as i32 - 1) * gap + px(12)
    };

    // 附加卡片（获取失败时下方「检测到文件夹中已有可用 PE」）
    let mut ex_sub_lines: Vec<String> = Vec::new();
    let mut ex_items: Vec<PeBtn> = Vec::new();
    let mut ex_rows: Vec<Vec<usize>> = Vec::new();
    let mut ex_h = 0;
    if let Some(ex) = &v.extra {
        if !ex.sub.is_empty() {
            ex_sub_lines = widgets::wrap_lines(c, &ex.sub, t.font_caption, W_BODY, inner_w);
        }
        for b in &ex.buttons {
            if b.label.is_empty() || ex_items.iter().any(|x| x.label == b.label) {
                continue;
            }
            ex_items.push(b.clone());
        }
        let mut row: Vec<usize> = Vec::new();
        let mut rw = 0;
        for (i, it) in ex_items.iter().enumerate() {
            let bw = btn_w(c, t, &it.label, false);
            if !row.is_empty() && rw + bw + gap > inner_w {
                ex_rows.push(std::mem::take(&mut row));
                rw = 0;
            }
            row.push(i);
            rw += bw + gap;
        }
        if !row.is_empty() {
            ex_rows.push(row);
        }
        let ex_btn_h = if ex_rows.is_empty() {
            0
        } else {
            ex_rows.len() as i32 * px(33) + (ex_rows.len() as i32 - 1) * gap + px(10)
        };
        ex_h = pad + px(25) + px(6)
            + if ex_sub_lines.is_empty() {
                0
            } else {
                ex_sub_lines.len() as i32 * lh_sub + px(12)
            }
            + ex_btn_h
            + pad
            - px(8);
    }

    // 无副标题时收紧标题下方留白，避免标题与错误条/按钮之间出现大块空白。
    let has_body = !v.error.is_empty()
        || v.progress.is_some()
        || !v.progress_meta.is_empty()
        || !v.choices.is_empty()
        || !btn_rows.is_empty();
    let title_gap = if !sub_lines.is_empty() {
        px(6)
    } else if has_body {
        px(4)
    } else {
        0
    };
    let after_sub = if sub_lines.is_empty() { 0 } else { px(12) };
    let h = pad
        + px(25)
        + title_gap
        + sub_lines.len() as i32 * lh_sub
        + after_sub
        + err_h
        + if v.progress.is_some() { pct_h + px(10) } else { 0 }
        + if !v.progress_meta.is_empty() {
            lh_mini + px(8)
        } else {
            0
        }
        + pick_block_h
        + btn_block_h
        + pad
        - px(8);

    let top = y;
    let card = rc(0, top, w, h);
    c.sprite(SpriteId::Card, &card);
    let mut cy = top + pad;

    // 标题 + 右侧状态 badge
    let title_size = px(16);
    let mut title_max = inner_w;
    if let Some((label, kind)) = &v.badge {
        let bw = c.measure(label, t.font_mini, W_STRONG).cx + 14;
        title_max -= bw + px(12);
        widgets::badge(c, t, w - pad - bw, cy + px(1), label, *kind);
    }
    c.text_ellipsis(
        &rc(pad, cy, title_max.max(0), px(25)),
        &v.title,
        t.ink,
        title_size,
        700,
        false,
    );
    cy += px(25) + title_gap;
    for ln in &sub_lines {
        c.text(pad, cy, ln, t.ink2, t.font_caption, W_BODY);
        cy += lh_sub;
    }
    cy += after_sub;

    if !v.error.is_empty() {
        let eh = err_lines.len() as i32 * err_lh + px(16);
        c.round_rect(&rc(pad, cy, inner_w, eh), t.danger_soft, t.danger_line, t.radius_md);
        let mut ey = cy + px(8);
        for ln in &err_lines {
            c.text(pad + px(12), ey, ln, t.danger, t.font_caption, W_STRONG);
            ey += err_lh;
        }
        cy += eh + px(10);
    }

    if let Some(progress) = v.progress {
        let pct = progress.clamp(0.0, 100.0);
        let bcol = if v.tone_fail { t.danger } else { t.accent };
        let pct_s = format!("{}%", pct as i32);
        let pct_size = px(20);
        c.text(pad, cy, &pct_s, t.ink, pct_size, 650);
        let pw = c.measure(&pct_s, pct_size, 650).cx;
        widgets::progress(
            c,
            t,
            &rc(pad + pw + px(14), cy + px(12), inner_w - pw - px(14), px(7)),
            pct,
            bcol,
        );
        cy += pct_h + px(10);
    }

    if !v.progress_meta.is_empty() {
        c.text_ellipsis(
            &rc(pad, cy, inner_w, lh_mini),
            &v.progress_meta,
            t.ink3,
            t.font_mini,
            W_BODY,
            true,
        );
        cy += lh_mini + px(8);
    }

    let pad_in = px(18);
    let rd = px(14);
    for (i, ch) in v.choices.iter().enumerate() {
        let on = v.pick == Some(i);
        let boxr = rc(pad, cy, inner_w, px(44));
        c.round_rect(
            &boxr,
            if on { t.accent_soft } else { t.card },
            if on { t.accent_line } else { t.line },
            t.radius_md,
        );
        let rx = pad + pad_in;
        let ry = cy + px(22);
        c.round_rect(
            &rc(rx - rd / 2, ry - rd / 2, rd, rd),
            t.card,
            if on { t.accent } else { t.line_strong },
            rd / 2,
        );
        if on {
            let d = px(6);
            c.round_rect(&rc(rx - d / 2, ry - d / 2, d, d), t.accent, t.accent, d / 2);
        }
        c.text_ellipsis(
            &rc(pad + px(38), cy + px(5), inner_w - px(52), px(20)),
            &ch.name,
            if on { t.accent } else { t.ink },
            t.font_body,
            W_STRONG,
            false,
        );
        c.text_ellipsis(
            &rc(pad + px(38), cy + px(24), inner_w - px(52), px(17)),
            &ch.meta,
            t.ink3,
            t.font_mini,
            W_BODY,
            true,
        );
        app.push(
            ElemKind::Act(ch.action),
            rc(pad, cy, inner_w, px(44)),
            true,
            true,
        );
        cy += px(44) + gap;
    }
    if !v.choices.is_empty() {
        cy += px(4);
    }

    for row in &btn_rows {
        let mut bx = pad;
        for &i in row {
            let b = &items[i];
            let bw = btn_w(c, t, &b.label, false);
            btn(
                app,
                c,
                t,
                bx,
                cy,
                &b.label,
                b.variant,
                b.enabled,
                b.action,
                false,
            );
            bx += bw + gap;
        }
        cy += px(33) + gap;
    }

    // 下方附加卡片：与主卡片形成上下层
    if let Some(ex) = &v.extra {
        let y2 = top + h + px(10);
        c.sprite(SpriteId::Card, &rc(0, y2, w, ex_h));
        let mut ey = y2 + pad;
        let mut ex_title_max = inner_w;
        if let Some((label, kind)) = &ex.badge {
            let bw = c.measure(label, t.font_mini, W_STRONG).cx + 14;
            ex_title_max -= bw + px(12);
            widgets::badge(c, t, w - pad - bw, ey + px(1), label, *kind);
        }
        c.text_ellipsis(
            &rc(pad, ey, ex_title_max.max(0), px(25)),
            &ex.title,
            t.ink,
            title_size,
            700,
            false,
        );
        ey += px(25) + px(6);
        for ln in &ex_sub_lines {
            c.text(pad, ey, ln, t.ink2, t.font_caption, W_BODY);
            ey += lh_sub;
        }
        if !ex_sub_lines.is_empty() {
            ey += px(12);
        }
        for row in &ex_rows {
            let mut bx = pad;
            for &i in row {
                let b = &ex_items[i];
                let bw = btn_w(c, t, &b.label, false);
                btn(
                    app,
                    c,
                    t,
                    bx,
                    ey,
                    &b.label,
                    b.variant,
                    b.enabled,
                    b.action,
                    false,
                );
                bx += bw + gap;
            }
            ey += px(33) + gap;
        }
        return y2 + ex_h + px(12);
    }
    top + h + px(12)
}

/// 第 3 步页面入口。
pub(super) unsafe fn step3_peget(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, y: i32) -> i32 {
    let v = pe_get_view(app);
    draw_pe_get(app, c, t, w, y, &v)
}

fn peget_btn(label: &str, variant: BtnVariant, enabled: bool, action: Action) -> PeBtn {
    PeBtn {
        label: label.to_string(),
        variant,
        enabled,
        action,
    }
}

/// 第 3 步视图模型：按 CONTRACT §2 的 `app.peget` 状态映射为预演文案与按钮。
fn pe_get_view(app: &AppState) -> PeGetView {
    let g = &app.peget;
    let mut v = PeGetView::default();
    match g.phase {
        PeGetPhase::Idle | PeGetPhase::Checking => {
            v.title = "正在检查安装环境…".into();
            v.sub = "检查通过后才会开始下载 FirPE 1.9.3".into();
            v.badge = Some(("检查中".into(), BadgeKind::Accent));
        }
        PeGetPhase::LocalChecking => {
            v.title = "正在校验所选 PE…".into();
            v.sub = "校验通过后即可继续".into();
            v.badge = Some(("校验中".into(), BadgeKind::Accent));
        }
        PeGetPhase::PreflightFail => {
            v.title = "无法继续：安装环境检查未通过".into();
            v.badge = Some(("无法继续".into(), BadgeKind::Bad));
            v.error = if g.error.is_empty() {
                g.reason.clone()
            } else {
                g.error.clone()
            };
            v.buttons = vec![
                peget_btn("重新检查", BtnVariant::Primary, true, Action::PeGetRecheck),
                peget_btn("去制作启动盘", BtnVariant::Ghost, true, Action::PeGetToUsb),
            ];
        }
        PeGetPhase::Downloading => {
            v.title = "正在下载 FirPE 1.9.3".into();
            v.sub = "下载完成后自动校验，校验通过即可继续".into();
            v.badge = Some(("下载中".into(), BadgeKind::Accent));
            v.progress = Some(g.pct);
            v.progress_meta = app.peget_progress_meta();
        }
        PeGetPhase::Verifying => {
            v.title = "正在校验 FirPE 1.9.3…".into();
            v.sub = "校验通过后即可继续".into();
            v.badge = Some(("校验中".into(), BadgeKind::Accent));
            v.progress = Some(100.0);
            let meta = app.peget_progress_meta();
            v.progress_meta = if meta.is_empty() {
                let sz = app.peget_size_text();
                if sz.is_empty() {
                    String::new()
                } else {
                    format!("{sz} · 校验中")
                }
            } else {
                meta
            };
        }
        PeGetPhase::Ready => {
            let name = app.peget_name().unwrap_or_else(|| "FirPE 1.9.3".into());
            v.title = format!("{name} 已就绪");
            v.sub = match g.source {
                PeSource::Server => "下载完成，校验通过，即将自动进入确认".into(),
                PeSource::Folder => {
                    format!("已选用软件 PE 文件夹中的 {name}，即将自动进入确认")
                }
                PeSource::Local => "所选镜像校验通过，即将自动进入确认".into(),
                PeSource::None => "校验通过，即将自动进入确认".into(),
            };
            v.badge = Some(("已就绪".into(), BadgeKind::Good));
        }
        PeGetPhase::Choose => {
            v.title = "选择 PE 镜像".into();
            v.sub = format!(
                "检测到软件 PE 文件夹中有 {} 个可用 PE，请选择要使用的镜像",
                g.choices.len()
            );
            v.badge = Some(("请选择".into(), BadgeKind::Accent));
            v.choices = g
                .choices
                .iter()
                .enumerate()
                .map(|(i, c)| PeChoice {
                    name: pe_display_name(c),
                    meta: format!("{} · {}", c.path_text(), bytes_text(c.size)),
                    action: Action::PeGetChoicePick(i),
                })
                .collect();
            v.pick = g.choice_sel;
            v.buttons = vec![
                peget_btn(
                    "使用所选 PE",
                    BtnVariant::Primary,
                    g.choice_sel.is_some(),
                    Action::PeGetUseChoice,
                ),
                peget_btn("取消", BtnVariant::Ghost, true, Action::PeGetCancelChoose),
            ];
        }
        PeGetPhase::LocalBad => {
            v.title = "所选文件不是可用的 PE".into();
            v.badge = Some(("不可用".into(), BadgeKind::Bad));
            v.error = if g.error.is_empty() {
                g.reason.clone()
            } else {
                g.error.clone()
            };
            v.buttons = vec![
                peget_btn(
                    "重新选择本地 PE 镜像…",
                    BtnVariant::Primary,
                    true,
                    Action::PeGetPickLocal,
                ),
                peget_btn("重新下载", BtnVariant::Ghost, true, Action::PeGetRetry),
                peget_btn("去制作启动盘", BtnVariant::Ghost, true, Action::PeGetToUsb),
            ];
        }
        PeGetPhase::Fail => {
            v.title = "获取 PE 失败".into();
            v.badge = Some(("获取失败".into(), BadgeKind::Bad));
            v.tone_fail = true;
            v.error = if g.error.is_empty() {
                g.reason.clone()
            } else {
                g.error.clone()
            };
            v.buttons = match g.err_kind {
                PeGetErr::Verify => vec![
                    peget_btn("重新下载", BtnVariant::Primary, true, Action::PeGetRetry),
                    peget_btn(
                        "选择本地 PE 镜像…",
                        BtnVariant::Ghost,
                        true,
                        Action::PeGetPickLocal,
                    ),
                    peget_btn("去制作启动盘", BtnVariant::Ghost, true, Action::PeGetToUsb),
                ],
                PeGetErr::Tool => vec![
                    peget_btn(
                        "选择本地 PE 镜像…",
                        BtnVariant::Primary,
                        true,
                        Action::PeGetPickLocal,
                    ),
                    peget_btn("去制作启动盘", BtnVariant::Ghost, true, Action::PeGetToUsb),
                ],
                _ => vec![
                    peget_btn("重试", BtnVariant::Primary, true, Action::PeGetRetry),
                    peget_btn(
                        "选择本地 PE 镜像…",
                        BtnVariant::Ghost,
                        true,
                        Action::PeGetPickLocal,
                    ),
                    peget_btn("去制作启动盘", BtnVariant::Ghost, true, Action::PeGetToUsb),
                ],
            };
            if app.peget_has_detected() {
                let names: Vec<String> = g.scan.iter().map(pe_display_name).collect();
                let sub = if names.len() == 1 {
                    format!("检测到 {}，可选用它继续", names[0])
                } else {
                    format!("检测到 {} 个可用 PE：{}", names.len(), names.join("、"))
                };
                v.extra = Some(PeExtra {
                    title: "PE 文件夹里有可用的 PE".into(),
                    sub,
                    badge: Some(("可用".into(), BadgeKind::Good)),
                    buttons: vec![peget_btn(
                        if names.len() == 1 { "查看并选用…" } else { "选择 PE 文件夹中的 PE…" },
                        BtnVariant::Primary,
                        true,
                        Action::PeGetChoose,
                    )],
                });
            } else if g.scan_pending {
                v.extra = Some(PeExtra {
                    title: "正在检查 PE 文件夹…".into(),
                    sub: "把 PE 镜像放进软件 PE 文件夹后会自动识别，不会自动选定。".into(),
                    badge: None,
                    buttons: Vec::new(),
                });
            }
        }
    }
    v
}

