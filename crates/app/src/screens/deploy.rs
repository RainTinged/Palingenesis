//! 第 4 步确认页 + 第 5 步部署页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 负责确认/部署页布局、命中区和只读阶段模型。

use super::*;

// ============ 第 4 步 · 确认 ============

/// 键值行：标签与值**共用同一条基线**（不同字号各按顶部排会错 1–2px）。
pub(super) unsafe fn sum_row(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    key: &str,
    val: &str,
    mono: bool,
) -> i32 {
    let row_h = t.px(26);
    let lh = c.measure("汉", t.font_body, W_BODY).cy;
    let base = c.baseline_of(
        c.vcenter_y(y, row_h, t.font_body, W_BODY, false),
        t.font_body,
        W_BODY,
    );
    c.text_baseline(x, base, key, t.ink3, t.font_caption, W_BODY, false);
    let vx = x + t.px(84);
    let r = rc(vx, base - lh, w - vx - 15, lh);
    if mono {
        c.text_baseline_ellipsis(&r, base, val, t.ink, t.font_body, W_MEDIUM, true);
    } else {
        c.text_baseline_ellipsis(&r, base, val, t.ink, t.font_body, W_STRONG, false);
    }
    row_h
}

/// 第 4 步：确认。摘要两栏（含 PE 来源 / PE 状态）→ 删除警告 → 检查 → 过程描述 → 备份建议。
/// 勾选与按钮在页脚（`footer`），未勾选时「开始部署」不可点。
pub(super) unsafe fn step4_confirm(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    mut y: i32,
) -> i32 {
    let px = |v: i32| t.px(v);
    let Some(p) = app.parts.get(app.part_sel).cloned() else {
        return scan_card(app, c, t, w, y, "还没有可用的安装分区", None, None, &[]);
    };
    let os = app.os();
    let edition_name = app.edition_name();
    let (img_path, os_label) = match (app.img_moved_to, app.selected_source()) {
        (Some(i), Some(s)) => {
            let vol = app.parts.get(i).map(|p| p.vol.clone()).unwrap_or_default();
            (
                format!("{}\\Palingenesis\\ISO\\{}", vol, s.file_name),
                s.os_label.clone(),
            )
        }
        (None, Some(s)) => (s.path.clone(), s.os_label.clone()),
        _ => ("—".to_string(), None),
    };
    let boot = if p.gpt {
        "UEFI / GPT · Secure Boot 兼容"
    } else if os == OsVer::Win7 {
        "MBR / Legacy · bootsect"
    } else {
        "MBR / Legacy · BIOS 引导"
    };
    let boot_shown = if app.opt_add_boot {
        boot.to_string()
    } else {
        "不添加引导（保留现有）".to_string()
    };
    let lh_mini = c.measure("汉", t.font_mini, W_BODY).cy;
    let lh_big = c.measure("汉", t.font_body + 4, W_STRONG).cy;
    let pad = px(20);

    // ── 摘要卡：左边「装什么」，右边「装到哪」 ──
    let card_h = px(152);
    c.sprite(SpriteId::Card, &rc(0, y, w, card_h));
    let mid = w / 2;
    c.fill(&rc(mid, y + px(20), 1, card_h - px(40)), t.line);

    let col_w = mid - pad * 2;
    let mut ly = y + px(16);
    c.text(pad, ly, "即将安装", t.ink3, t.font_mini, W_STRONG);
    ly += lh_mini + px(4);
    c.text_ellipsis(
        &rc(pad, ly, col_w, lh_big),
        &edition_name,
        t.ink,
        t.font_body + 4,
        W_STRONG,
        false,
    );
    ly += lh_big + px(4);
    c.text_ellipsis(
        &rc(pad, ly, col_w, lh_mini),
        &img_path,
        t.ink3,
        t.font_mini,
        W_BODY,
        true,
    );
    ly += lh_mini + px(10);
    let ver = os_label.unwrap_or_else(|| format!("Windows {}", os.num()));
    c.text(pad, ly, "版本号", t.ink3, t.font_mini, W_BODY);
    let vw = c.measure(&ver, t.font_mini, W_STRONG).cx;
    c.text(pad + col_w - vw, ly, &ver, t.ink, t.font_mini, W_STRONG);
    ly += lh_mini + px(8);
    // WinPE 启动盘里的全新安装没有“获取 PE”这一步，也不该再显示 PE 来源。
    if app.ctx != Ctx::PeFresh {
        let pe_source = app.pe_source_text();
        c.text(pad, ly, "PE 来源", t.ink3, t.font_mini, W_BODY);
        let plabel_w = c.measure("PE 来源", t.font_mini, W_BODY).cx;
        let psw = c
            .measure(&pe_source, t.font_mini, W_STRONG)
            .cx
            .min((col_w - plabel_w - px(8)).max(0));
        c.text_ellipsis(
            &rc(pad + col_w - psw, ly, psw, lh_mini),
            &pe_source,
            t.ink,
            t.font_mini,
            W_STRONG,
            false,
        );
    }

    let rx = mid + px(18);
    let rw = w - rx - pad;
    let mut ty = y + px(16);
    c.text(rx, ty, "安装到", t.ink3, t.font_mini, W_STRONG);
    ty += lh_mini + px(4);
    let target = format!(
        "{} · {}（{}）",
        p.disk_name,
        p.vol,
        if p.current {
            "当前系统"
        } else {
            p.status.as_str()
        }
    );
    c.text_ellipsis(
        &rc(rx, ty, rw, lh_big),
        &target,
        t.ink,
        t.font_body + 4,
        W_STRONG,
        false,
    );
    ty += lh_big + px(4);
    let policy = if app.opt_format_partition {
        "仅格式化目标分区"
    } else {
        "不格式化目标分区"
    };
    c.text(
        rx,
        ty,
        &format!("{policy} · 其余分区保持原样"),
        t.ink3,
        t.font_mini,
        W_BODY,
    );
    ty += lh_mini + px(10);
    c.text(rx, ty, "引导方式", t.ink3, t.font_mini, W_BODY);
    let bw = c.measure(&boot_shown, t.font_mini, W_STRONG).cx;
    c.text(rx + rw - bw, ty, &boot_shown, t.ink, t.font_mini, W_STRONG);
    ty += lh_mini + px(8);
    if app.ctx != Ctx::PeFresh {
        let pe_state = "第 3 步已获取 · 格式校验通过";
        c.text(rx, ty, "PE 状态", t.ink3, t.font_mini, W_BODY);
        let pst_w = c.measure(pe_state, t.font_mini, W_STRONG).cx;
        c.text(rx + rw - pst_w, ty, pe_state, t.ink, t.font_mini, W_STRONG);
    }
    y += card_h + px(10);

    // ── 后果警告：按「格式化分区 / 添加引导」两个选项写实际后果 ──
    let used = match (p.size_bytes, p.free_bytes) {
        (s, Some(f)) if s > f => format!("约 {} GB", (s - f) / 1_000_000_000),
        _ => String::new(),
    };
    let destructive = app.opt_format_partition;
    let (box_bg, box_line, box_ink) = if destructive {
        (t.danger_soft, t.danger_line, t.danger)
    } else {
        (t.warn_soft, t.warn_soft, t.warn)
    };
    let dh = px(62);
    c.round_rect(&rc(0, y, w, dh), box_bg, box_line, t.radius_lg);
    c.round_rect(
        &rc(px(14), y + px(14), px(4), dh - px(28)),
        box_ink,
        box_ink,
        px(2),
    );
    let title = if destructive {
        if app.opt_add_boot {
            format!("会删除：{} 上的全部数据", p.vol)
        } else {
            format!("会删除：{} 上的全部数据 · 不添加引导", p.vol)
        }
    } else if app.opt_add_boot {
        format!("覆盖安装：{} 不会格式化", p.vol)
    } else {
        format!("覆盖安装：{} 不会格式化 · 不添加引导", p.vol)
    };
    c.text(px(28), y + px(12), &title, box_ink, t.font_body, W_STRONG);
    let note = match (destructive, app.opt_add_boot) {
        (true, true) => {
            if used.is_empty() {
                format!(
                    "{} 将被格式化，其上数据无法恢复；其余分区与恢复分区不动。",
                    p.vol
                )
            } else {
                format!(
                    "{} 上的{}数据（系统、软件、桌面与文档）将无法恢复；其余分区与恢复分区不动。",
                    p.vol, used
                )
            }
        }
        (true, false) => format!(
            "{} 将被格式化；未添加引导，新系统可能无法启动。其余分区与恢复分区不动。",
            p.vol
        ),
        (false, true) => format!(
            "{} 不格式化，原有文件保留；Windows 与系统目录会被覆盖，建议先备份。",
            p.vol
        ),
        (false, false) => format!(
            "{} 不格式化，系统目录会被覆盖；且未添加引导，新系统可能无法启动。",
            p.vol
        ),
    };
    c.text_ellipsis(
        &rc(px(28), y + px(34), w - px(56), lh_mini),
        &note,
        t.ink2,
        t.font_mini,
        W_BODY,
        false,
    );
    y += dh + px(10);

    // ── 检查：全部通过折成一行；有失败项才展开明细 + 纠正条 ──
    let checks = app.preflight_shared();
    let all_ok = !checks.is_empty() && checks.iter().all(|c| c.ok);
    if all_ok {
        let ch = px(44);
        c.round_rect(&rc(0, y, w, ch), t.card, t.line, t.radius_md);
        let mut x = px(16);
        let cy = y + (ch - px(16)) / 2;
        for _ in 0..checks.len() {
            c.round_rect(&rc(x, cy, px(16), px(16)), t.ok_soft, t.ok_soft, px(8));
            let ick = px(10);
            icons::state_icon(
                c,
                StateIcon::Check,
                app.origin_x + x + (px(16) - ick) / 2,
                app.origin_y + cy + (px(16) - ick) / 2,
                ick,
                t.ok,
            );
            x += px(20);
        }
        x += px(2);
        let label = format!("{} 项检查全部通过", checks.len());
        let row_y = y + (ch - lh_mini) / 2;
        c.text(x, row_y, &label, t.ink, t.font_mini, W_STRONG);
        x += c.measure(&label, t.font_mini, W_STRONG).cx + px(10);
        let mut names = String::new();
        for (i, chk) in checks.iter().enumerate() {
            if i > 0 {
                names.push_str(" · ");
            }
            names.push_str(chk.title);
        }
        let eta = "约 8–12 分钟";
        let eta_w = c.measure(eta, t.font_mini, W_BODY).cx;
        c.text_ellipsis(
            &rc(x, row_y, (w - x - eta_w - px(34)).max(0), lh_mini),
            &names,
            t.ink3,
            t.font_mini,
            W_BODY,
            false,
        );
        c.text(w - px(16) - eta_w, row_y, eta, t.ink3, t.font_mini, W_BODY);
        y += ch + px(12);
    } else {
        // 部署前检查（有失败项：逐条列出原因，并给出纠正入口）
        let title_h = t.px(32);
        let mut body_h = 0;
        let lh = c.measure("汉", t.font_mini, W_BODY).cy;
        let note_w = w - 32 - t.px(112) - 28 - 16;
        for chk in checks.iter() {
            let lines = widgets::wrap_lines(c, &chk.note, t.font_mini, W_BODY, note_w);
            body_h += (lines.len() as i32 * lh + 12).max(t.px(30));
            if !chk.ok && chk.title == "镜像安全" {
                body_h += t.px(44);
            }
            if !chk.ok && chk.title == "WinRE" {
                body_h += t.px(44);
            }
        }
        let card = rc(0, y, w, title_h + body_h + 6);
        c.sprite(SpriteId::Card, &card);
        c.text(
            16,
            y + 9,
            "部署前检查 · 全部通过才能开始",
            t.ink3,
            t.font_caption,
            W_STRONG,
        );
        c.fill(&rc(1, y + title_h - 1, w - 2, 1), t.line);
        let mut ry = y + title_h;
        let badge_w = t.px(112);
        let name_w = (w - 32 - badge_w - 28) * 40 / 100;
        for chk in checks.iter() {
            let lines = widgets::wrap_lines(c, &chk.note, t.font_mini, W_BODY, note_w);
            let rh = (lines.len() as i32 * lh + 12).max(t.px(30));
            c.text_ellipsis(
                &rc(16, ry + 6, name_w, rh - 12),
                chk.title,
                t.ink,
                t.font_body,
                W_MEDIUM,
                false,
            );
            let bx = 16 + name_w + 14;
            widgets::badge_fixed(
                c,
                t,
                &rc(bx, ry + 5, badge_w, 22),
                if chk.ok { "通过" } else { "阻止" },
                if chk.ok {
                    BadgeKind::Good
                } else {
                    BadgeKind::Bad
                },
            );
            let nx = bx + badge_w + 14;
            let mut ny = ry + 7;
            for ln in &lines {
                c.text(nx, ny, ln, t.ink3, t.font_mini, W_BODY);
                ny += lh;
            }
            ry += rh;
            c.fill(&rc(1, ry - 1, w - 2, 1), t.line);
            // 纠正通栏条
            if !chk.ok && chk.title == "镜像安全" {
                ry += move_bar(app, c, t, w, ry);
            }
            if !chk.ok && chk.title == "WinRE" {
                ry += correct_bar(
                    app,
                    c,
                    t,
                    w,
                    ry,
                    "出路：用「制作启动盘」做一张启动 U 盘，在 PE 里直接部署，同样安全且不需要 WinRE",
                    "去制作启动盘 →",
                    Action::GoPage(PAGE_PEWRITE),
                );
            }
        }
        y += title_h + body_h + 6 + px(14);
    }

    // ── 过程描述：三步 ──
    c.text(0, y, "过程描述", t.ink3, t.font_mini, W_STRONG);
    y += lh_mini + px(8);
    let aw = px(16);
    let cw = (w - aw * 2) / 3;
    let sh = px(44);
    let apply_title = if app.opt_format_partition {
        "格式化并应用映像"
    } else {
        "应用映像（不格式化）"
    };
    // 桌面：先落 PE 负载 → 重启进独立 PE → 再格式化应用；
    // PE：已经在维护环境里，直接检查目标 → 应用映像 → 重建引导并重启，不能再提「写负载 / 重启进 PE」。
    let steps: [(&str, &str, &str, bool); 3] = if app.ctx == Ctx::Desktop {
        [
            ("1", "写入 PE 负载", "程序与任务文件", false),
            ("2", "重启进独立 PE", "自动进入并开始部署", true),
            ("3", apply_title, "约 8–12 分钟", false),
        ]
    } else {
        [
            ("1", "检查目标分区", "空间与分区表", false),
            (
                "2",
                "应用映像",
                if app.opt_format_partition {
                    "格式化 · 约 8–12 分钟"
                } else {
                    "不格式化 · 约 8–12 分钟"
                },
                true,
            ),
            ("3", "重建引导并重启", "完成后自动重启", false),
        ]
    };
    let mut sx = 0;
    for (i, (n, title, sub, hot)) in steps.iter().enumerate() {
        if i > 0 {
            c.text_center(&rc(sx - aw, y, aw, sh), "→", t.ink3, t.font_mini, W_BODY);
        }
        let (bg, border, ink) = if *hot {
            (t.danger_soft, t.danger_line, t.danger)
        } else {
            (t.card, t.line, t.ink)
        };
        c.round_rect(&rc(sx, y, cw, sh), bg, border, t.radius_md);
        let ck = px(20);
        let cyy = y + (sh - ck) / 2;
        let (nb, nf) = if *hot {
            (t.danger, t.card)
        } else {
            (t.bg, t.ink2)
        };
        c.round_rect(&rc(sx + px(10), cyy, ck, ck), nb, nb, px(10));
        c.text_center(
            &rc(sx + px(10), cyy, ck, ck),
            n,
            nf,
            t.font_mini - 1,
            W_STRONG,
        );
        let tx = sx + px(10) + ck + px(8);
        let tw = c.measure(title, t.font_mini, W_STRONG).cx;
        c.text(
            tx,
            y + (sh - lh_mini) / 2,
            title,
            ink,
            t.font_mini,
            W_STRONG,
        );
        let avail = sx + cw - px(10) - (tx + tw) - px(6);
        c.text_ellipsis(
            &rc(
                tx + tw + px(6),
                y + (sh - lh_mini) / 2,
                avail.max(0),
                lh_mini,
            ),
            sub,
            if *hot { t.danger } else { t.ink3 },
            t.font_mini,
            W_BODY,
            false,
        );
        sx += cw + aw;
    }
    y += sh + px(10);

    // ── 备份建议 ──
    let th = px(36);
    c.round_rect(&rc(0, y, w, th), t.warn_soft, t.warn_soft, t.radius_md);
    let lead = "建议：";
    // 目标分区可能是 D:/E:（尤其 PE 下），不能写死 C:，更不能建议备份到
    // 即将被格式化的目标卷；只给“移动硬盘 / 其他非目标分区”的安全建议。
    let target_vol = p.vol.as_str();
    let tip = if app.opt_format_partition {
        format!(
            "现在就把桌面、文档、下载里的重要文件复制到移动硬盘或其他非目标分区；{target_vol} 上的内容无法找回。"
        )
    } else {
        format!(
            "不格式化 {target_vol}：原有文件会保留，但系统目录会被覆盖；仍建议先把重要文件备份到移动硬盘或非目标分区。"
        )
    };
    let lead_w = c.measure(lead, t.font_mini, W_STRONG).cx;
    let tip_y = y + (th - lh_mini) / 2;
    c.text(px(14), tip_y, lead, t.warn, t.font_mini, W_STRONG);
    c.text_ellipsis(
        &rc(px(14) + lead_w, tip_y, w - px(28) - lead_w, lh_mini),
        &tip,
        t.ink2,
        t.font_mini,
        W_BODY,
        false,
    );
    y + th
}

/// P1 纠正条：下拉选目标 → 确认条 → 单行进度。
unsafe fn move_bar(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, y: i32) -> i32 {
    let h = t.px(44);
    let strip = rc(1, y, w - 2, h);
    c.fill(&strip, t.bg);
    c.fill(&rc(1, y, w - 2, 1), t.line);
    let cy = y + (h - t.btn_h) / 2;
    let parts = app.parts.clone();
    if let Some(m) = &app.img_move {
        let to = parts.get(m.to).map(|p| p.vol.clone()).unwrap_or_default();
        let label = format!("复制 → {to}\\Palingenesis\\ISO\\");
        c.text_ellipsis(
            &rc(16, y + 6, w * 40 / 100, h - 12),
            &label,
            t.ink2,
            t.font_caption,
            W_BODY,
            false,
        );
        let tx = 16 + w * 42 / 100;
        let track = rc(tx, y + h / 2 - 3, w - tx - 150, 6);
        widgets::progress(c, t, &track, m.pct, t.accent);
        c.text_right(
            w - 100,
            y + h / 2 - 8,
            &format!("{}%", m.pct as i32),
            t.ink,
            t.font_caption,
            W_STRONG,
            true,
        );
        c.text_ellipsis(
            &rc(w - 92, y + h / 2 - 8, 84, 18),
            "校验通过后删除原件",
            t.ink3,
            t.px(11),
            W_BODY,
            false,
        );
    } else if let Some(pick) = app.move_pick {
        let vol = parts.get(pick).map(|p| p.vol.clone()).unwrap_or_default();
        let label = format!("复制后删除原件，确认移到 {}\\？", vol);
        c.text(16, y + (h - 18) / 2, &label, t.ink2, t.font_caption, W_BODY);
        let w2 = btn_w(c, t, "取消", true);
        let w1 = btn_w(c, t, "确认移动", true);
        btn(
            app,
            c,
            t,
            w - 16 - w2,
            cy,
            "取消",
            BtnVariant::Ghost,
            true,
            Action::CancelMovePick,
            true,
        );
        btn(
            app,
            c,
            t,
            w - 16 - w2 - t.sp2 - w1,
            cy,
            "确认移动",
            BtnVariant::Primary,
            true,
            Action::ConfirmMove,
            true,
        );
    } else {
        // 下拉选目标
        let cands = palingenesis_core::target::move_candidates(&parts, app.part_sel);
        let label = "移动镜像到其他磁盘…";
        let tw = c.measure(label, t.font_caption, W_BODY).cx;
        let bw = tw + 22 + 19;
        let r = rc(16, cy, bw, t.btn_h);
        let id = app.elems.len();
        let hovered = app.hover == Some(id);
        let border = if hovered || app.move_menu {
            t.accent_line
        } else {
            t.line_strong
        };
        c.round_rect(&r, t.card, border, t.radius_md);
        c.text(
            27,
            cy + (t.btn_h - 17) / 2,
            label,
            t.ink,
            t.font_caption,
            W_BODY,
        );
        app.push(ElemKind::MoveBtn, r, true, true);
        if app.move_menu {
            app.menu = Some(MenuDraw {
                anchor: r,
                items: cands.iter().map(|(_, l)| l.clone()).collect(),
                sel: usize::MAX,
                kind: MenuKind::Move,
                indices: cands.iter().map(|(i, _)| *i).collect(),
                up: false,
            });
        }
    }
    h
}

unsafe fn correct_bar(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    label: &str,
    btn_label: &str,
    action: Action,
) -> i32 {
    let h = t.px(44);
    c.fill(&rc(1, y, w - 2, h), t.bg);
    c.fill(&rc(1, y, w - 2, 1), t.line);
    let cy = y + (h - t.px(30)) / 2;
    let bw = btn_w(c, t, btn_label, true);
    let rw = btn_w(c, t, "重新检查", true);
    c.text_ellipsis(
        &rc(16, y + 6, w - bw - rw - 60, h - 12),
        label,
        t.ink2,
        t.font_caption,
        W_BODY,
        false,
    );
    btn(
        app,
        c,
        t,
        w - 16 - rw,
        cy,
        "重新检查",
        BtnVariant::Primary,
        true,
        Action::GotoStep(4),
        true,
    );
    btn(
        app,
        c,
        t,
        w - 16 - rw - t.sp2 - bw,
        cy,
        btn_label,
        BtnVariant::Ghost,
        true,
        action,
        true,
    );
    h
}

// ============ 第 5 步 · 部署 ============

/// PE 桌面态部署进度（直接写选中分区，不经过 task.json）。
unsafe fn pe_direct_step(app: &mut AppState, c: &Canvas, t: &Theme, w: i32, mut y: i32) -> i32 {
    let p = app.pe_prog_view().unwrap_or_default();
    let failed = p.failed();
    let done = p.done;
    let cur = p.phase.min(2) as usize;
    let names = ["检查与格式化", "应用映像", "重建引导"];

    let banner = if failed {
        format!(
            "部署失败：{} · 目标分区可能只写了一半，请不要重启",
            p.err.clone().unwrap_or_else(|| "未知错误".into())
        )
    } else if done {
        if p.reboot_secs_left().is_some() {
            "部署完成 · 重启后进入新系统".to_string()
        } else {
            "部署完成 · 自动重启已取消，可手动重启".to_string()
        }
    } else {
        "正在安装系统，窗口已锁定：请勿关闭软件、断电或强制关机".to_string()
    };
    let r = rc(0, y, w, 0);
    y += widgets::envbanner(c, t, &r, &banner) + t.sp3;

    let titles = ["检查与格式化", "应用映像", "重建引导"];
    let sc = |v: i32| t.px(v);
    let gap = sc(8);
    let cw = (w - 2 * gap) / 3;
    let ch = sc(52);
    let rd = sc(20);
    for (i, title) in titles.iter().enumerate() {
        let r = rc(i as i32 * (cw + gap), y, cw, ch);
        let is_done = done || cur > i;
        let is_run = !is_done && cur == i;
        let is_fail = failed && cur == i;
        c.round_rect(
            &r,
            if is_run { t.accent_soft } else { t.card },
            if is_run { t.accent_line } else { t.line },
            sc(6),
        );
        let circle_x = r.left + sc(12);
        let circle_y = r.top + (ch - rd) / 2;
        if is_done {
            c.round_rect(&rc(circle_x, circle_y, rd, rd), t.ok_soft, t.ok, rd / 2);
            c.polyline(
                &[
                    (circle_x + sc(5), circle_y + sc(11)),
                    (circle_x + sc(8), circle_y + sc(14)),
                    (circle_x + sc(15), circle_y + sc(6)),
                ],
                t.ok,
                sc(2),
            );
        } else {
            c.round_rect(
                &rc(circle_x, circle_y, rd, rd),
                if is_run { t.accent } else { t.card },
                if is_run { t.accent } else { t.line_strong },
                rd / 2,
            );
            let s = (i + 1).to_string();
            let sz = c.measure(&s, t.font_mini, W_STRONG);
            c.text(
                circle_x + (rd - sz.cx) / 2,
                circle_y + (rd - sz.cy) / 2,
                &s,
                if is_run { t.accent_ink } else { t.ink2 },
                t.font_mini,
                W_STRONG,
            );
        }
        let name_x = circle_x + rd + sc(8);
        let name_h = c.measure(title, t.font_mini, W_STRONG).cy;
        c.text(
            name_x,
            r.top + (ch - name_h) / 2,
            title,
            if is_run || is_done { t.ink } else { t.ink3 },
            t.font_mini,
            if is_run { W_STRONG } else { W_BODY },
        );
        let right = if is_fail {
            "失败".to_string()
        } else if is_done {
            "完成".to_string()
        } else if is_run {
            format!("{}%", p.pct.round() as i32)
        } else {
            "等待".to_string()
        };
        let rh = c.measure("汉", t.font_mini, W_BODY).cy;
        c.text_right(
            r.right - sc(10),
            r.top + (ch - rh) / 2,
            &right,
            if is_fail {
                t.danger
            } else if is_done {
                t.ok
            } else if is_run {
                t.accent
            } else {
                t.ink3
            },
            t.font_mini,
            W_BODY,
            false,
        );
    }
    y += ch + t.sp3;
    let pad = t.px(18);
    let bar_h = t.px(8);
    let g1 = t.px(4);
    let g2 = t.px(6);
    let big_size = t.font_title * 4 / 3;
    let label_h = c.measure("汉", t.font_caption, W_STRONG).cy;
    let big_h = c.measure("37", big_size, W_STRONG).cy;
    let msg_h = c.measure("汉", t.font_mini, W_BODY).cy;
    let log_open = app.pe_log_open;
    let log_lh = c.measure("汉", t.font_mini, W_BODY).cy;
    let log_pad = t.px(8);
    let log_gap = t.px(6);
    let base_h = pad * 2 + label_h + g1 + big_h + g2 + msg_h + g2 + bar_h;
    // 展开日志时把卡片铺到内容区底部，日志面板吃掉全部剩余高度
    let bottom = app.viewport.bottom - app.origin_y - t.sp3;
    let card_h = if log_open {
        (bottom - y).max(base_h + log_gap + log_pad * 2 + 3 * log_lh)
    } else {
        base_h
    };
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    let label = if failed {
        "部署失败".to_string()
    } else if done {
        "部署完成".to_string()
    } else {
        names[cur].to_string()
    };
    let color = if failed {
        t.danger
    } else if done {
        t.ok
    } else {
        t.accent
    };
    let (chip, kind) = if failed {
        ("失败", BadgeKind::Bad)
    } else if done {
        ("完成", BadgeKind::Good)
    } else {
        ("进行中", BadgeKind::Accent)
    };
    let mut cy = y + pad;
    c.text(pad, cy, &label, color, t.font_caption, W_STRONG);
    let cw = c.measure(chip, t.font_mini, W_STRONG).cx + 14;
    widgets::badge(c, t, w - pad - cw, cy - 2, chip, kind);
    //「展开日志 / 收起日志」：和桌面→PE 流程一样能看实时输出
    let log_link = if log_open {
        "收起日志"
    } else {
        "展开日志"
    };
    let llw = c.measure(log_link, t.font_mini, W_STRONG).cx;
    let llx = w - pad - cw - t.px(10) - llw;
    c.text(llx, cy, log_link, t.accent, t.font_mini, W_STRONG);
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(llx - 4, cy - 2, llw + 8, label_h + 4),
        true,
        true,
    );
    cy += label_h + g1;

    let big = if failed {
        "失败".to_string()
    } else if done {
        "100".to_string()
    } else {
        format!("{}", p.pct.max(0.0) as i32)
    };
    c.text(pad, cy, &big, t.ink, big_size, W_STRONG);
    if !failed {
        let bw = c.measure(&big, big_size, W_STRONG).cx;
        let pct_size = t.font_title * 3 / 4;
        let pct_h = c.measure("%", pct_size, W_STRONG).cy;
        c.text(
            pad + bw + t.px(3),
            cy + big_h - pct_h,
            "%",
            t.ink3,
            pct_size,
            W_STRONG,
        );
    }
    cy += big_h + g2;

    let msg = if failed {
        p.err.clone().unwrap_or_else(|| "未知错误".into())
    } else if done {
        format!("已写入 {} · 引导已重建", p.store)
    } else {
        p.msg.clone()
    };
    c.text_ellipsis(
        &rc(pad, cy, w - pad * 2, msg_h),
        &msg,
        if failed { t.danger } else { t.ink3 },
        t.font_mini,
        W_BODY,
        false,
    );
    cy += msg_h + g2;
    widgets::progress(
        c,
        t,
        &rc(pad, cy, w - pad * 2, bar_h),
        p.pct.min(100.0),
        if failed { t.danger } else { t.accent },
    );
    if log_open {
        let log_top = cy + bar_h + log_gap;
        let avail = (y + card_h - pad - log_top).max(0);
        let fit = ((avail - log_pad * 2) / log_lh).max(1);
        let box_h = fit * log_lh + log_pad * 2;
        let lbox = rc(pad, log_top, w - pad * 2, box_h);
        c.round_rect(&lbox, t.bg, t.line, sc(6));
        // 只有展开日志时才取实时日志（不随每帧进度快照深拷贝）。
        let live_log = app.pe_prog_log_lines();
        let lines: Vec<String> = live_log
            .iter()
            .rev()
            .take(fit as usize)
            .rev()
            .map(|s| format!("· {s}"))
            .collect();
        let mut ly = lbox.top + log_pad;
        if lines.is_empty() {
            c.text(
                lbox.left + log_pad,
                ly,
                "· 等待输出…",
                t.ink3,
                t.font_mini,
                W_BODY,
            );
        } else {
            for ln in lines {
                c.text_ellipsis(
                    &rc(
                        lbox.left + log_pad,
                        ly,
                        lbox.right - lbox.left - log_pad * 2,
                        log_lh,
                    ),
                    &ln,
                    t.ink3,
                    t.font_mini,
                    W_BODY,
                    true,
                );
                ly += log_lh;
            }
        }
    }
    y += card_h + t.sp3;
    y
}

/// 过程日志卡片（第 5 步部署与 PE 续跑屏共用）：始终显示，可展开/收起；
/// 默认收起只显示标题「日志」+「N 条」；展开后日志盒有固定最大高度，盒内独立滚动（不撑高整页）。
unsafe fn process_log_card(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    logs: &[String],
    log_count: usize,
    open: bool,
) -> i32 {
    let px = |v: i32| t.px(v);
    let lh = c.measure("汉", t.font_mini, W_BODY).cy;
    let head_h = px(38);
    let pad_in = px(10);
    let min_box_h = 3 * lh + pad_in * 2;
    let full_box_h = log_count.max(1) as i32 * lh + pad_in * 2;
    // 展开后日志盒最多到视口底部；日志再多也在盒内滚动，不把整页撑长。
    let bottom = app.viewport.bottom - app.origin_y - t.sp3 - px(4);
    let cap_box_h = (bottom - (y + head_h + px(8)) - px(12)).max(min_box_h);
    let box_h = if open { full_box_h.min(cap_box_h) } else { 0 };
    let card_h = head_h + if open { px(8) + box_h + px(12) } else { 0 };
    c.sprite(SpriteId::Card, &rc(0, y, w, card_h));
    let lh_head = c.measure("汉", t.font_caption, W_STRONG).cy;
    let hcy = y + (head_h - lh_head) / 2;
    c.text(px(16), hcy, "日志", t.ink, t.font_caption, W_STRONG);
    if !open && log_count > 0 {
        let cnt = format!("{} 条", log_count);
        let lw = c.measure("日志", t.font_caption, W_STRONG).cx;
        c.text(
            px(16) + lw + px(8),
            hcy + px(1),
            &cnt,
            t.ink3,
            t.font_mini,
            W_BODY,
        );
    }
    let tl = if open { "收起" } else { "展开" };
    let tw = c.measure(tl, t.font_mini, W_MEDIUM).cx;
    let chev = px(8);
    let total = tw + px(6) + chev;
    let tx = w - px(16) - total;
    c.text(tx, hcy + px(1), tl, t.accent, t.font_mini, W_MEDIUM);
    let cx0 = w - px(16) - chev;
    let cym = y + head_h / 2;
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
    // 命中区为整行标题（点击任意位置切换展开/收起）
    app.push(
        ElemKind::Act(Action::PeLogToggle),
        rc(0, y, w, head_h),
        true,
        true,
    );
    if open {
        let box_top = y + head_h + px(8);
        let lbox = rc(px(16), box_top, w - px(32), box_h);
        c.round_rect(&lbox, t.bg, t.line, t.radius_md);
        log_scroll_box(app, c, t, lbox, logs, lh, pad_in);
    }
    y + card_h
}

/// 第 5 步是否正在重启（就绪后点了立即重启或倒计时归零）。
pub(super) fn deploy_restarting(app: &AppState) -> bool {
    app.pe_restarting || app.prep_restart_due
}

/// 第 5 步三行阶段状态：直接映射 CONTRACT §4.2 `deploy_row_states()`。
fn deploy_row_view(
    state: u8,
    idx: usize,
    ready: bool,
    restarting: bool,
) -> (PhaseState, &'static str) {
    match state {
        DEPLOY_ROW_DONE => (PhaseState::Done, "完成"),
        DEPLOY_ROW_FAIL => (PhaseState::Fail, "失败"),
        DEPLOY_ROW_RUN => {
            if idx == 2 && (ready || restarting) {
                (
                    PhaseState::Run,
                    if restarting {
                        "正在重启"
                    } else {
                        "等待重启"
                    },
                )
            } else {
                (PhaseState::Run, "进行中")
            }
        }
        _ => (PhaseState::Wait, "等待"),
    }
}

/// USB 写入页三行的 (完成, 进行中)。阶段直接来自 core `usb::Live.phase`，
/// 不再用百分比阈值猜；`None`（刚点了开始、工作线程尚未回报）按整条进度兜底。
/// 0 准备/锁定、1 写入镜像内容（复制文件或逐扇区原样写盘）、2 引导与回读校验、3 完成。
pub(super) fn flash_write_row_states(phase: Option<UsbPhase>, pct: f32) -> [(bool, bool); 3] {
    let cur = match phase {
        Some(UsbPhase::Locking) | Some(UsbPhase::Formatting) => 0,
        Some(UsbPhase::Writing) => 1,
        Some(UsbPhase::Verifying) => 2,
        Some(UsbPhase::Done) => 3,
        None if pct >= 100.0 => 3,
        None if pct >= 92.0 => 2,
        None if pct >= 8.0 => 1,
        None => 0,
    };
    let mut rows = [(false, false); 3];
    for (i, row) in rows.iter_mut().enumerate() {
        // 阶段 3 = 全部完成；阶段 0 时只有第 0 行在进行。
        row.0 = i < cur;
        row.1 = i == cur;
    }
    rows
}

/// 与 `flash_write_row_states` 同一套通用文案；不直接读 core 里面向旧分区流程的 `Phase::label()`。
pub(super) fn flash_phase_text(phase: Option<UsbPhase>) -> &'static str {
    match phase {
        Some(UsbPhase::Locking) | Some(UsbPhase::Formatting) => "准备目标盘",
        Some(UsbPhase::Writing) => "写入镜像内容",
        Some(UsbPhase::Verifying) => "校验写入结果",
        Some(UsbPhase::Done) => "完成",
        None => "准备中",
    }
}

/// 第 5 步：部署（写 PE 负载与任务 → 注册一次性引导 → 等待重启）。
/// 三行阶段只显示标题；摘要卡 + 常驻「日志」卡；失败/就绪/撤销与底栏规则按预演。
pub(super) unsafe fn step5_deploy(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    mut y: i32,
) -> i32 {
    let Some(p) = app.parts.get(app.part_sel).cloned() else {
        return scan_card(app, c, t, w, y, "还没有可用的安装分区", None, None, &[]);
    };
    if app.ctx == Ctx::PeFresh {
        return pe_direct_step(app, c, t, w, y);
    }
    if app.prepare_mode() {
        // 一次加锁取一份轻量快照（状态/阶段/摘要/错误/日志条数），不克隆整份 PeSetup 或日志。
        let dv = app.deploy_view();
        let (ready, failed) = (dv.ready, dv.failed);
        let revoked = dv.revoked;
        let restarting = deploy_restarting(app);
        let banner = if revoked {
            "已撤销 PE 引导 · 未改动系统，重启不会进入 PE".to_string()
        } else if failed {
            let err = dv.err.clone();
            format!(
                "准备失败：{} · 修正后点「重新准备」；现在重启不会部署",
                if err.is_empty() {
                    "未知错误".into()
                } else {
                    err
                }
            )
        } else if restarting {
            "正在重启进入 Palingenesis PE…".to_string()
        } else if ready {
            if app.prep_restart_canceled {
                "已就绪 · 自动重启已取消，可点「立即重启」手动继续".to_string()
            } else {
                "已就绪 · 重启后自动进入 Palingenesis PE 完成部署，无需任何操作".to_string()
            }
        } else {
            "正在写入负载并注册一次性引导 · 完成前请不要重启".to_string()
        };
        let r = rc(0, y, w, 0);
        y += widgets::envbanner(c, t, &r, &banner) + t.sp3;

        // 三行阶段：只显示标题（无副描述），无副标题时自动收紧垂直居中
        let px = |v: i32| t.px(v);
        let titles = ["写入 PE 负载与任务", "注册一次性引导", "等待重启"];
        let row_states = dv.row_states;
        for (i, title) in titles.iter().enumerate() {
            let rs = deploy_row_view(row_states[i], i, ready && !revoked, restarting);
            let r = rc(0, y, w, 0);
            y += widgets::phase_row(c, t, &r, i, title, "", rs.0, rs.1) + px(6);
        }

        let storage = dv.storage.clone();
        let guid = dv.guid.clone();
        let verify = if dv.verify.is_empty() {
            "暂无".to_string()
        } else {
            dv.verify.clone()
        };
        let target = dv.target.clone();
        let target = if app.pe_revoked || target.is_empty() || target == "—" {
            // 撤销后摘要存储/引导/校验为「—」，目标保留（与预演 emptySummary 一致）
            format!(
                "{} · {} · {}",
                p.disk_name,
                p.vol,
                if app.opt_format_partition {
                    "格式化"
                } else {
                    "不格式化"
                }
            )
        } else {
            target
        };
        let card_h = px(12) + 4 * px(26) + px(8);
        let card = rc(0, y, w, card_h);
        c.sprite(SpriteId::Card, &card);
        let mut ry = y + px(12);
        ry += sum_row(c, t, px(15), ry, w, "存储分区", &storage, true);
        ry += sum_row(c, t, px(15), ry, w, "PE 引导项", &guid, true);
        ry += sum_row(c, t, px(15), ry, w, "镜像校验", &verify, false);
        sum_row(c, t, px(15), ry, w, "目标", &target, false);
        y += card_h + px(6);

        // 常驻过程日志卡：累计整个部署流程，始终显示；收起时只取条数、不克隆日志。
        let open = app.pe_log_open;
        let (log_count, logs) = if open {
            let l = app.deploy_logs();
            (l.len(), l)
        } else {
            (app.deploy_log_count(), Vec::new())
        };
        y = process_log_card(app, c, t, w, y, &logs, log_count, open) + px(4);
        return y;
    }
    // 非「准备态」（装到非当前系统分区 / PE 桌面态）：当前版本只支持重装当前系统盘，
    // 这里如实说明，绝不放一个假的进度条。
    let r = rc(0, y, w, 0);
    y += widgets::envbanner(
        c,
        t,
        &r,
        "当前版本只支持重装「当前系统」所在分区；装到其它分区尚未接入",
    ) + t.sp3;
    let card_h = 12 + t.px(3 * 26) + 8;
    let card = rc(0, y, w, card_h);
    c.sprite(SpriteId::Card, &card);
    let mut ry = y + 12;
    ry += sum_row(
        c,
        t,
        15,
        ry,
        w,
        "目标",
        &format!("{} · {}", p.disk_name, p.vol),
        false,
    );
    ry += sum_row(
        c,
        t,
        15,
        ry,
        w,
        "分区状态",
        if p.current {
            "当前系统"
        } else {
            "非当前系统"
        },
        false,
    );
    sum_row(
        c,
        t,
        15,
        ry,
        w,
        "可用方式",
        "仅「当前系统」分区可一键重装",
        false,
    );
    y += card_h + t.sp3;
    let r = rc(0, y, w, 0);
    y += widgets::sysnote(
        c,
        t,
        &r,
        "这一页不会做任何改动：请在第 2 步选择标有「当前系统」的分区，或改用 PE 环境下的自动部署。",
    ) + t.sp4;
    y
}
