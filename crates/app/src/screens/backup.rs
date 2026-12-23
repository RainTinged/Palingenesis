//! 系统备份页独立模块（由 screens.rs 拆出，P3 结构整理）。
//! 只负责备份页布局与命中区；备份状态仍来自 AppState。

use super::*;

// ============ 系统备份（方向 09 · 大数字概览）============

const BK_NOTE: &str =
    "备份只读、不动源分区；重装后可用该 WIM 恢复整个 C:（完整回滚）。建议存到系统盘之外。";
/// 预计输出大小（GB，压缩前估值；不是硬门槛，只用来提示空间）。
pub(crate) const BK_SIZE_GB: u32 = 128;

fn bk_badge_w(c: &Canvas, t: &Theme, label: &str) -> i32 {
    c.measure(label, t.font_mini, W_STRONG).cx + 14
}

unsafe fn bk_badge_right(c: &Canvas, t: &Theme, right: i32, y: i32, label: &str, kind: BadgeKind) {
    widgets::badge(c, t, right - bk_badge_w(c, t, label), y, label, kind);
}

/// 14px 时钟（上次备份 / 校验中 / 取消回执）。图标用带滚动原点的整型原语，避免内容页坐标偏移。
unsafe fn bk_icon_clock(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let i = |v: f32| (v * k).round() as i32;
    let w = (s / 14).max(1);
    c.round_stroke(
        &rc(x + i(2.0), y + i(2.0), i(12.0), i(12.0)),
        color,
        i(6.0),
        w,
    );
    c.line(x + i(8.0), y + i(5.0), x + i(8.0), y + i(8.5), color, w);
    c.line(x + i(8.0), y + i(8.5), x + i(10.5), y + i(10.0), color, w);
}

/// 16px 文件。
unsafe fn bk_icon_file(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let i = |v: f32| (v * k).round() as i32;
    let w = (s / 14).max(1);
    c.round_stroke(
        &rc(x + i(3.0), y + i(2.0), i(10.0), i(13.0)),
        color,
        i(2.0),
        w,
    );
    c.line(x + i(9.0), y + i(2.0), x + i(13.0), y + i(6.0), color, w);
    c.line(x + i(9.0), y + i(2.0), x + i(9.0), y + i(6.0), color, w);
    c.line(x + i(9.0), y + i(6.0), x + i(13.0), y + i(6.0), color, w);
}

/// 16px 信息圆（页脚说明）。
unsafe fn bk_icon_info(c: &Canvas, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let i = |v: f32| (v * k).round() as i32;
    let w = (s / 14).max(1);
    c.round_stroke(
        &rc(x + i(2.0), y + i(2.0), i(12.0), i(12.0)),
        color,
        i(6.0),
        w,
    );
    c.line(x + i(8.0), y + i(7.0), x + i(8.0), y + i(10.5), color, w);
    c.round_rect(&rc(x + i(7.0), y + i(4.0), i(2.0), i(2.0)), color, color, 1);
}

/// 语义色实底上的前景色：浅色主题用白，深色主题用深底（亮绿/亮黄/亮红上更清晰）。
fn on_semantic(t: &Theme) -> u32 {
    if t.is_dark {
        palingenesis_ui::theme::rgb(0x0B, 0x0D, 0x12)
    } else {
        0xFFFFFF
    }
}

/// 绿色勾圆。
unsafe fn bk_dot_check(c: &Canvas, t: &Theme, cx: i32, cy: i32, d: i32) {
    c.round_rect(&rc(cx - d / 2, cy - d / 2, d, d), t.ok, t.ok, d / 2);
    let h = d as f32 / 2.0;
    c.polyline(
        &[
            (cx - (h * 0.52).round() as i32, cy),
            (
                cx - (h * 0.10).round() as i32,
                cy + (h * 0.36).round() as i32,
            ),
            (
                cx + (h * 0.55).round() as i32,
                cy - (h * 0.42).round() as i32,
            ),
        ],
        on_semantic(t),
        (d / 8).max(2),
    );
}

/// 琥珀感叹圆（目标空间不足）。
unsafe fn bk_dot_warn(c: &Canvas, t: &Theme, cx: i32, cy: i32, d: i32) {
    c.round_rect(&rc(cx - d / 2, cy - d / 2, d, d), t.warn, t.warn, d / 2);
    c.text_center(
        &rc(cx - d / 2, cy - d / 2, d, d),
        "!",
        on_semantic(t),
        t.font_mini,
        W_STRONG,
    );
}

/// 红色感叹圆（失败）。
unsafe fn bk_dot_bad(c: &Canvas, t: &Theme, cx: i32, cy: i32, d: i32) {
    c.round_rect(&rc(cx - d / 2, cy - d / 2, d, d), t.danger, t.danger, d / 2);
    c.text_center(
        &rc(cx - d / 2, cy - d / 2, d, d),
        "!",
        on_semantic(t),
        t.font_mini,
        W_STRONG,
    );
}

/// 键值行：标签 ink3 / 值右对齐。
unsafe fn bk_kv_row(
    c: &Canvas,
    t: &Theme,
    x: i32,
    y: i32,
    w: i32,
    key: &str,
    val: &str,
    tone: u32,
) {
    let h = pxv(t, 26);
    let ky = c.vcenter_y(y, h, t.font_caption, W_BODY, false);
    c.text(x, ky, key, t.ink3, t.font_caption, W_BODY);
    c.text_right(x + w, ky, val, tone, t.font_caption, W_BODY, false);
}

/// 底部任务条里的「标题 + 说明」两行块。
///
/// 行盒的 leading 会叠出过大空隙，直接堆行盒会让两行像两段独立文字、
/// 视觉重心也偏上。这里按基线排：两行相对中线各取一个固定偏移，
/// 使整块墨迹的中心落在中线上，和左侧圆点/图标对齐。
unsafe fn bk_two_line(
    c: &Canvas,
    t: &Theme,
    x: i32,
    mid_y: i32,
    w: i32,
    title: &str,
    title_tone: u32,
    title_mono: bool,
    sub: &str,
    sub_tone: u32,
    sub_mono: bool,
) {
    let off1 = c.baseline_of(0, t.font_caption, W_STRONG);
    let off2 = c.baseline_of(0, t.font_mini, W_BODY);
    let h1 = c.measure("汉", t.font_caption, W_STRONG).cy;
    let h2 = c.measure("汉", t.font_mini, W_BODY).cy;
    let b1 = mid_y - pxv(t, 1);
    let b2 = mid_y + pxv(t, 13);
    c.text_ellipsis(
        &rc(x, b1 - off1, w, h1),
        title,
        title_tone,
        t.font_caption,
        W_STRONG,
        title_mono,
    );
    c.text_ellipsis(
        &rc(x, b2 - off2, w, h2),
        sub,
        sub_tone,
        t.font_mini,
        W_BODY,
        sub_mono,
    );
}

/// 「更改」按钮的命中区：不画底、只给文字，但触达高度不少于 33。
unsafe fn bk_change_link(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    x_right: i32,
    baseline: i32,
) -> i32 {
    let label = "更改";
    let tw = c.measure(label, t.font_mini, W_STRONG).cx;
    let h = pxv(t, 33);
    let hit = rc(
        x_right - tw - pxv(t, 9),
        baseline - pxv(t, 22),
        tw + pxv(t, 18),
        h,
    );
    let hovered = app.hover == Some(app.elems.len());
    if hovered {
        c.round_rect(&hit, t.accent_soft, t.accent_soft, t.radius_sm);
    }
    let text_x = hit.left + pxv(t, 9);
    c.text_baseline(
        text_x,
        baseline,
        label,
        t.accent,
        t.font_strong,
        W_STRONG,
        false,
    );
    app.push(ElemKind::Act(Action::PickBackupDir), hit, true, true);
    hit.left
}

/// 待开始态的一行「文件名 + 开始按钮」（取消回执下方复用，保持按钮位置一致）。
#[allow(clippy::too_many_arguments)]
unsafe fn bind_start_row(
    app: &mut AppState,
    c: &Canvas,
    t: &Theme,
    w: i32,
    y: i32,
    h: i32,
    bp: i32,
    file: &str,
    can_start: bool,
) {
    let bw2 = btn_w(c, t, "开始备份", false);
    let bx = w - bp - bw2;
    let tx = bp + pxv(t, 20);
    let ty = y + (h - pxv(t, 16)) / 2;
    c.text_ellipsis(
        &rc(tx, ty, (bx - tx - pxv(t, 16)).max(pxv(t, 40)), pxv(t, 16)),
        file,
        t.ink,
        t.font_caption,
        W_STRONG,
        true,
    );
    btn(
        app,
        c,
        t,
        bx,
        y + (h - t.btn_h) / 2,
        "开始备份",
        BtnVariant::Primary,
        can_start,
        Action::StartBackup,
        false,
    );
}

/// 12px 文字的墨迹中线（相对行盒顶部）。
///
/// 行盒顶到汉字墨迹之间还剩半行距，圆点若按行盒中线摆，看上去就是「点在上、字在下」。
/// 汉字墨迹大致从基线上方 0.86em 到下方 0.14em，中线落在基线上方 0.36em。
fn bk_ink_mid(c: &Canvas, t: &Theme, top: i32) -> i32 {
    let base = c.baseline_of(top, t.font_mini, W_BODY);
    base - (t.font_mini as f32 * 0.36).round() as i32
}

/// 百分比数字：整百分比不带小数，其余保留一位（校验阶段才看得出数字在动）。
fn bk_pct_trim(p: f32) -> String {
    let p = p.clamp(0.0, 100.0);
    if (p - p.round()).abs() < 0.05 {
        format!("{}", p.round() as i32)
    } else {
        format!("{p:.1}")
    }
}

fn bk_pct(p: f32) -> String {
    format!("{}%", bk_pct_trim(p))
}

/// 剩余时间文案（秒 → 「约 N 分钟」）。
///
/// 故意用「不到 5 秒」而不是「即将完成」：调用方会拼成「剩余不到 5 秒」。
fn bk_eta_text(secs: f32) -> String {
    if secs < 5.0 {
        "不到 5 秒".to_string()
    } else if secs < 60.0 {
        format!("约 {} 秒", ((secs / 5.0).round() as i32 * 5).clamp(5, 55))
    } else {
        format!("约 {} 分钟", ((secs / 60.0).round() as i32).max(1))
    }
}

pub(super) unsafe fn backup(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    // 0 待开始 / 1 写入中 / 2 校验中 / 3 完成 / 4 失败
    let (st, pct) = match &app.backup {
        None => (0usize, 0.0f32),
        Some(b) => match b.ph {
            BK_RUN => (1, b.pct.clamp(0.0, 100.0)),
            BK_VERIFY => (2, b.pct.clamp(0.0, 100.0)),
            BK_DONE => (3, 100.0),
            BK_FAIL => (4, 0.0),
            _ => (0, 0.0),
        },
    };
    let busy = matches!(st, 1 | 2);
    // 剩余时间：写入阶段按「本阶段已用时长 / 已完成比例」推，校验阶段按「剩余字节 / 实时读速」推。
    // 刚开始数据不足时先显示「正在估算」，避免第一帧给出一个靠猜的分钟数、下一帧又突然跳成 1 分钟。
    let stage_secs = app
        .backup
        .as_ref()
        .map(|b| b.stage_t0.elapsed().as_secs_f32())
        .unwrap_or(0.0);
    let eta_secs: Option<f32> = match &app.backup {
        Some(b) if b.ph == BK_RUN && b.pct >= 1.0 && stage_secs > 2.0 => {
            let frac = (b.pct / 100.0) as f64;
            Some(((stage_secs as f64 / frac) * (1.0 - frac)) as f32)
        }
        Some(b)
            if b.ph == BK_VERIFY
                && b.written_bytes > 0
                && b.total_bytes > b.written_bytes
                && stage_secs > 1.0 =>
        {
            let rate = b.written_bytes as f64 / stage_secs as f64;
            Some((((b.total_bytes - b.written_bytes) as f64 / rate) as f32).max(1.0))
        }
        _ => None,
    };
    // 实时速度（MB/s）：写入阶段是源数据吞吐，校验阶段是读盘速度。
    // 既是「有没有在动」的证据，也用来判断是不是卡住了。
    let speed_mbps = app
        .backup
        .as_ref()
        .filter(|b| b.busy() && stage_secs > 1.0)
        .map(|b| b.written_bytes as f64 / (1u64 << 20) as f64 / stage_secs as f64)
        .unwrap_or(0.0);
    let eta_txt = eta_secs.map(bk_eta_text);

    // 环境探测（目录可写/剩余空间/源分区规模）读缓存：仅目录变化、动作或定时器刷新时更新。
    let env = app.bk_env_snapshot(busy);
    let (src_total, src_used) = env.source_gb.unwrap_or((0, 0));
    let src_known = src_total > 0;
    let est = app.backup.as_ref().map(|b| b.size_gb).unwrap_or_else(|| {
        env.source_gb
            .map(|(_, used)| ((used as f32) * 0.6).round() as u32)
            .unwrap_or(BK_SIZE_GB)
            .max(1)
    });
    let file = app
        .backup
        .as_ref()
        .map(|b| b.file.clone())
        .unwrap_or_else(|| app.bk_file_name());
    let sha256 = app
        .backup
        .as_ref()
        .map(|b| b.sha256.clone())
        .unwrap_or_default();
    // 真实处理进度：捕获阶段是源数据字节，校验阶段是已读 WIM 字节。
    let written_bytes = app.backup.as_ref().map(|b| b.written_bytes).unwrap_or(0);
    let written_gb = written_bytes as f64 / (1u64 << 30) as f64;
    let run_total_gb = app
        .backup
        .as_ref()
        .map(|b| {
            if b.total_bytes > 0 {
                b.total_bytes as f64 / (1u64 << 30) as f64
            } else {
                est as f64
            }
        })
        .unwrap_or(est as f64);
    // 已用时（真实计时，便于判断卡住没有）。
    let used_min = app
        .backup
        .as_ref()
        .map(|b| b.started.elapsed().as_secs() / 60)
        .unwrap_or(0);

    let dir = app.bk_dir.clone();
    // 写入/校验期间目标已锁定，跳过真写探测，避免每帧往目标盘建删临时文件。
    let dstate = if busy {
        palingenesis_core::dl::DirState::Ready
    } else {
        env.dir_state
    };
    // Denied = 存在但写不进去（真错）；Missing = 还没建，开跑时自动建，算可用。
    let dir_bad = matches!(dstate, palingenesis_core::dl::DirState::Denied);
    let dir_gone = matches!(dstate, palingenesis_core::dl::DirState::Unreachable);
    let writable = !dir_bad && !dir_gone;
    let err_msg = app
        .backup
        .as_ref()
        .map(|b| b.err.clone())
        .unwrap_or_default();
    let fail_kind = if err_msg.contains("管理员") {
        "需要管理员权限"
    } else if err_msg.contains("wimlib") {
        "备份引擎不可用"
    } else if err_msg.contains("空间") {
        "目标磁盘空间不足"
    } else if dir_gone {
        "目标磁盘已断开"
    } else if dir_bad {
        "目标位置不可写"
    } else {
        "目标位置写入失败"
    };
    let vol = dir
        .get(0..2)
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_default();
    let free_bytes = env.free_bytes;
    let free_known = free_bytes.is_some();
    let free_gb = free_bytes
        .map(|b| (b / (1024 * 1024 * 1024)) as u32)
        .unwrap_or(0);
    // 预计大小是压缩前的估值，不能拿它当硬门槛：低于 20 GB 才判定放不下。
    let too_tight = free_known && free_gb < BK_MIN_FREE_GB;
    let may_not_fit = free_known && free_gb < est;
    let sys_disk = app
        .parts
        .iter()
        .find(|p| p.vol.eq_ignore_ascii_case("C:"))
        .map(|p| p.disk_name.clone());
    let sel_part = app.parts.iter().find(|p| p.vol.eq_ignore_ascii_case(&vol));
    // 磁盘归属只有在硬件快照回传后才可信；在此之前不做"不同盘"的承诺。
    let disk_known = sel_part.is_some() && sys_disk.is_some();
    let on_system = vol == "C:"
        || match (sel_part, sys_disk.as_ref()) {
            (Some(p), Some(s)) => p.disk_name.as_str() == s.as_str(),
            _ => false,
        };
    // 先落成拥有所有权的字符串，好让后面的 `head()` 借用 `app`。
    let disk_name = sel_part.map(|p| p.disk_name.clone()).unwrap_or_else(|| {
        if vol.is_empty() {
            "所选位置".to_string()
        } else {
            format!("{} 盘", vol)
        }
    });
    let disk_sub = match st {
        1 => format!("{} · 正在写入", disk_name),
        2 => format!("{} · 校验中", disk_name),
        3 => disk_name.clone(),
        4 => format!("{} · 已中断", disk_name),
        _ if dir_bad => format!("{} · 不可写入", disk_name),
        _ if dir_gone => format!("{} · 路径不可达", disk_name),
        _ => format!(
            "{} · {}",
            disk_name,
            if free_known {
                format!("{} GB 可用", free_gb)
            } else {
                "空间未知".to_string()
            }
        ),
    };

    let lede = match st {
        0 => "左边看规模，右边看空间。扫一眼就知道能不能备份。",
        1 => "正在备份：左边是进度，右边是目标盘写入状态。",
        2 => "写入完成，正在计算并核对 SHA-256，请稍候。",
        3 => "备份已完成，并已通过 SHA-256 校验，可用于完整回滚。",
        _ => "备份中断，没有生成可用的备份文件。源分区不受影响，换个位置可以重试。",
    };
    let mut y = head(app, c, t, w, 0, "系统备份", lede);
    y += pxv(t, 24);
    let dest_badge = match st {
        3 => {
            if on_system || !disk_known {
                "已完成"
            } else {
                "已完成 · 非系统盘"
            }
        }
        2 => "正在校验",
        1 => "正在写入",
        4 => "已中断",
        _ if dir_bad => "位置不可写",
        _ if dir_gone => "路径不可达",
        _ if too_tight => "空间不足",
        _ if on_system => "系统盘内 · 不建议",
        _ if !free_known => "空间未知",
        _ if may_not_fit => "空间偏紧",
        _ if disk_known => "空间充足 · 非系统盘",
        _ => "空间充足",
    };
    let dest_kind = match st {
        3 => BadgeKind::Good,
        1 | 2 => BadgeKind::Accent,
        4 => BadgeKind::Bad,
        _ if too_tight || !free_known || on_system || may_not_fit || !writable => BadgeKind::Warn,
        _ => BadgeKind::Good,
    };
    let occ_pct = if free_known && free_gb > 0 {
        ((est * 100) / free_gb).min(100) as i32
    } else {
        0
    };
    // 右卡进度条：写入中跟写入，校验中跟校验，失败清空，其余显示目标盘占用。
    let bar_pct = match st {
        1 | 2 => pct,
        4 => 0.0,
        _ => occ_pct as f32,
    };

    let gap = t.sp4;
    let left_w = (w - gap) * 43 / 100;
    let right_w = w - gap - left_w;
    let card_h = pxv(t, 300);
    let left = rc(0, y, left_w, card_h);
    let right = rc(left_w + gap, y, right_w, card_h);
    c.sprite(SpriteId::Card, &left);
    c.sprite(SpriteId::Card, &right);
    let outline = match st {
        3 => Some(t.ok),
        4 => Some(t.danger),
        _ => Some(t.accent_line),
    };
    if let Some(col) = outline {
        c.round_stroke(&right, col, t.radius_lg, 1);
    }

    // ---- 左：规模 / 进度 ----
    let lp = pxv(t, 18);
    let inner = left_w - lp * 2;
    let top_y = left.top + lp;
    let left_label = match st {
        0 | 4 => "本次备份",
        1 => "备份进度",
        2 => "校验进度",
        _ => "备份结果",
    };
    c.text(
        left.left + lp,
        top_y,
        left_label,
        t.ink3,
        t.font_caption,
        W_BODY,
    );
    let (left_badge, left_kind) = match st {
        3 => ("已完成", BadgeKind::Good),
        4 => ("已中断", BadgeKind::Bad),
        _ => ("C: → WIM", BadgeKind::Accent),
    };
    bk_badge_right(c, t, left.right - lp, top_y - 2, left_badge, left_kind);

    let big_sz = pxv(t, 34);
    let big_y = left.top + pxv(t, 54);
    let (big, unit, cap) = match st {
        1 | 2 => (
            bk_pct_trim(pct),
            "%".to_string(),
            if st == 1 { "已完成" } else { "已校验" },
        ),
        3 => (est.to_string(), "GB".to_string(), "输出文件"),
        4 => ("中断".to_string(), String::new(), "未通过校验"),
        _ if src_known => (src_used.to_string(), "GB".to_string(), "已用源数据"),
        _ => ("未知".to_string(), String::new(), "源分区规模"),
    };
    let base = c.baseline_of(big_y, big_sz, W_TITLE);
    let big_tone = if st == 4 { t.danger } else { t.ink };
    c.text_baseline(left.left + lp, base, &big, big_tone, big_sz, W_TITLE, false);
    let bw = c.measure(&big, big_sz, W_TITLE).cx;
    let mut ux = left.left + lp + bw + pxv(t, 7);
    if !unit.is_empty() {
        c.text_baseline(ux, base, &unit, t.ink2, t.font_body, W_BODY, false);
        let uw = c.measure(&unit, t.font_body, W_BODY).cx;
        ux += uw + pxv(t, 8);
    } else {
        ux += pxv(t, 1);
    }
    c.text_baseline(ux, base, cap, t.ink3, t.font_mini, W_BODY, false);

    let sub = match st {
        1 => {
            let speed = if speed_mbps >= 1.0 {
                format!(" · {:.0} MB/s", speed_mbps)
            } else {
                String::new()
            };
            format!(
                "已处理 {:.2} GB / 共 {:.1} GB{}",
                written_gb, run_total_gb, speed
            )
        }
        2 => {
            let speed = if speed_mbps >= 1.0 {
                format!(" · {:.0} MB/s", speed_mbps)
            } else {
                String::new()
            };
            format!("已校验 {}{}，正在核对哈希", bk_pct(pct), speed)
        }
        3 => {
            if src_known {
                format!("源分区 C: {} GB · 未改动", src_total)
            } else {
                "源分区 C: 未改动".to_string()
            }
        }
        4 => "已写入的数据会被丢弃，源分区不受影响".to_string(),
        _ if src_known => format!("源分区 C: 共 {} GB", src_total),
        _ => "源分区规模未知（需要管理员权限）".to_string(),
    };
    c.text_ellipsis(
        &rc(left.left + lp, left.top + pxv(t, 104), inner, pxv(t, 20)),
        &sub,
        t.ink3,
        t.font_caption,
        W_BODY,
        false,
    );

    // 左进度条：待开始显示「已用 / 总量」的占用，进行中显示任务进度。
    let meter_y = left.top + pxv(t, 136);
    let meter = rc(left.left + lp, meter_y, inner, pxv(t, 10));
    let left_pct = if busy {
        pct
    } else if st == 4 {
        0.0
    } else if src_known && src_total > 0 {
        (src_used as f32) * 100.0 / (src_total as f32)
    } else {
        0.0
    };
    let left_color = match st {
        4 => t.danger,
        2 => t.ok,
        _ => crate::sem::SYS,
    };
    widgets::progress(c, t, &meter, left_pct, left_color);
    let lab_y = meter_y + pxv(t, 24);
    let (ml, mr) = match st {
        1 => ("已处理".to_string(), format!("共 {:.1} GB", run_total_gb)),
        2 => (
            "校验 SHA-256".to_string(),
            format!("已读 {:.1}/{:.1} GB", written_gb, run_total_gb),
        ),
        4 => ("已中断".to_string(), "未通过校验".to_string()),
        _ if src_known => (
            format!("{} GB 已用", src_used),
            format!("{} GB 可用", src_total.saturating_sub(src_used)),
        ),
        _ => ("源分区规模".to_string(), "未知".to_string()),
    };
    c.text(left.left + lp, lab_y, &ml, t.ink3, t.font_mini, W_BODY);
    c.text_right(
        left.left + lp + inner,
        lab_y,
        &mr,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );

    let div_y = left.top + pxv(t, 184);
    c.fill(&rc(left.left + lp, div_y, inner, 1), t.line);

    let rows: Vec<(&str, String)> = match st {
        1 => vec![
            (
                "已处理",
                format!("{:.2} / 共 {:.1} GB", written_gb, run_total_gb),
            ),
            (
                "剩余",
                eta_txt.clone().unwrap_or_else(|| "正在估算".to_string()),
            ),
            ("耗时", format!("已用 {} 分钟", used_min)),
        ],
        2 => vec![
            ("写入", "已完成".to_string()),
            ("校验", format!("SHA-256 · {}", bk_pct(pct))),
            (
                "读取",
                if speed_mbps >= 1.0 {
                    format!(
                        "{:.0} MB/s · {}",
                        speed_mbps,
                        eta_txt.clone().unwrap_or_else(|| "正在估算".to_string())
                    )
                } else {
                    "正在测速".to_string()
                },
            ),
        ],
        3 => vec![
            ("源分区", "未改动".to_string()),
            ("校验", "SHA-256 通过".to_string()),
            ("恢复", "可完整回滚".to_string()),
        ],
        4 => vec![
            ("原因", fail_kind.to_string()),
            ("源分区", "未改动".to_string()),
            ("下一步", "换个位置重试".to_string()),
        ],
        _ => vec![
            ("输出大小", format!("约 {} GB", est)),
            ("预计耗时", "约 8–15 分钟".to_string()),
            ("完成后", "SHA-256 校验".to_string()),
        ],
    };
    let row_y = left.top + pxv(t, 192);
    let row_h = pxv(t, 26);
    for (i, (k, v)) in rows.iter().enumerate() {
        let tone = match (*k, st) {
            ("校验", 3) => t.ok,
            ("校验", 2) => t.accent,
            (_, 4) => t.ink2,
            _ => t.ink,
        };
        bk_kv_row(
            c,
            t,
            left.left + lp,
            row_y + i as i32 * row_h,
            inner,
            k,
            v,
            tone,
        );
    }

    // 底部一行：完成态是校验结论，其余是「上次备份」（真实记录，没有就不编）。
    // 文字与图标都按**墨迹中线**对齐（见 `bk_ink_mid`），圆点/时钟才不会浮在文字上方。
    let last_y = left.top + pxv(t, 276);
    let line_h = c.measure("汉", t.font_mini, W_BODY).cy;
    let last_mid = bk_ink_mid(c, t, last_y);
    let last_tx = left.left + lp + 22;
    let last_w = (inner - 22).max(pxv(t, 40));
    match st {
        3 => {
            bk_dot_check(c, t, left.left + lp + 7, last_mid, 15);
            c.text_ellipsis(
                &rc(last_tx, last_y, last_w, line_h),
                "SHA-256 已校验 · 可用于回滚",
                t.ok,
                t.font_mini,
                W_STRONG,
                false,
            );
        }
        2 => {
            bk_icon_clock(c, left.left + lp, last_mid - 7, 14, t.accent);
            c.text_ellipsis(
                &rc(last_tx, last_y, last_w, line_h),
                "校验只读取文件，不会改动源分区",
                t.accent,
                t.font_mini,
                W_BODY,
                false,
            );
        }
        4 => {
            bk_dot_bad(c, t, left.left + lp + 7, last_mid, 15);
            let err = if err_msg.is_empty() {
                "目标位置写入失败"
            } else {
                err_msg.as_str()
            };
            c.text_ellipsis(
                &rc(last_tx, last_y, last_w, line_h),
                err,
                t.danger,
                t.font_mini,
                W_BODY,
                false,
            );
        }
        _ => {
            bk_icon_clock(c, left.left + lp, last_mid - 7, 14, t.ink3);
            let txt = match &app.bk_last {
                Some(l) => format!("上次 {} · {} GB · 校验通过", l.stamp, l.size_gb),
                None => "还没有成功的备份记录".to_string(),
            };
            // 卡内宽度硬约束：时间戳 + 容量都不能溢出到右卡。
            c.text_ellipsis(
                &rc(last_tx, last_y, last_w, line_h),
                &txt,
                t.ink3,
                t.font_mini,
                W_BODY,
                false,
            );
        }
    }

    // ---- 右：存放位置 / 写入 ----
    let rp = pxv(t, 18);
    let rinner = right_w - rp * 2;
    let rtop = right.top + rp;
    c.text(
        right.left + rp,
        rtop,
        "存放位置",
        t.ink3,
        t.font_caption,
        W_BODY,
    );
    bk_badge_right(c, t, right.right - rp, rtop - 2, dest_badge, dest_kind);

    let path_sz = pxv(t, 20);
    let path_y = right.top + pxv(t, 46);
    let pbase = c.baseline_of(path_y, path_sz, W_STRONG);
    // 「更改」：调系统文件夹选择器（可自由浏览 / 输入路径），不是应用内下拉。
    // 只有写入 / 校验中锁住，避免写到一半换目标（完成 / 失败态换目录会重置这次结果）。
    let link_left = if busy {
        let label = "更改";
        let cw = c.measure(label, t.font_mini, W_STRONG).cx;
        let x0 = right.right - rp - cw;
        c.text_baseline(x0, pbase, label, t.ink3, t.font_mini, W_STRONG, false);
        x0
    } else {
        bk_change_link(app, c, t, right.right - rp, pbase)
    };
    let shown = fit_path_px(
        c,
        &dir,
        path_sz,
        W_STRONG,
        link_left - pxv(t, 14) - (right.left + rp),
    );
    c.text_baseline(
        right.left + rp,
        pbase,
        &shown,
        t.ink,
        path_sz,
        W_STRONG,
        false,
    );
    c.text(
        right.left + rp,
        right.top + pxv(t, 76),
        &disk_sub,
        t.ink3,
        t.font_mini,
        W_BODY,
    );

    let free_y = right.top + pxv(t, 104);
    let free_sz = pxv(t, 30);
    let fbase = c.baseline_of(free_y, free_sz, W_TITLE);
    let free_after = (free_gb as i32 - est as i32).max(0);
    let (free_txt, free_unit, cap_txt) = match st {
        1 => (
            format!("{written_gb:.2}"),
            "GB 已处理",
            eta_txt
                .as_ref()
                .map(|e| format!("剩余{e}"))
                .unwrap_or_else(|| "正在估算剩余时间".to_string()),
        ),
        2 => (
            bk_pct_trim(pct),
            "% 已校验",
            if speed_mbps >= 1.0 {
                format!(
                    "{:.0} MB/s · {}",
                    speed_mbps,
                    eta_txt
                        .as_ref()
                        .map(|e| format!("剩余{e}"))
                        .unwrap_or_else(|| "正在估算".to_string())
                )
            } else {
                "正在测速".to_string()
            },
        ),
        3 => (
            est.to_string(),
            "GB 已写入",
            format!("位置剩余 {} GB", free_gb),
        ),
        4 if !free_known => ("—".to_string(), "GB 可用", "目标盘已不可达".to_string()),
        4 => (free_gb.to_string(), "GB 可用", "本次未写入成功".to_string()),
        _ if !free_known && dir_gone => ("—".to_string(), "GB 可用", "目标路径不可达".to_string()),
        _ if !free_known => ("—".to_string(), "GB 可用", "无法读取剩余空间".to_string()),
        _ if dir_bad => ("—".to_string(), "GB 可用", "目标位置不可写".to_string()),
        _ => (
            free_gb.to_string(),
            "GB 可用",
            if too_tight {
                format!("预计写入约 {} GB", est)
            } else if may_not_fit {
                format!("预计写入约 {} GB · 偏紧", est)
            } else {
                format!("写入约 {} GB 后仍余 {} GB", est, free_after)
            },
        ),
    };
    c.text_baseline(
        right.left + rp,
        fbase,
        &free_txt,
        t.ink,
        free_sz,
        W_TITLE,
        false,
    );
    let fw = c.measure(&free_txt, free_sz, W_TITLE).cx;
    let fu = right.left + rp + fw + pxv(t, 8);
    c.text_baseline(fu, fbase, free_unit, t.ink2, t.font_body, W_BODY, false);
    let capw = c.measure(&cap_txt, t.font_mini, W_BODY).cx;
    c.text_baseline(
        right.right - rp - capw,
        fbase,
        &cap_txt,
        t.ink3,
        t.font_mini,
        W_BODY,
        false,
    );

    // 进度条与大数字之间留出呼吸位：数字的降部（“2.03 GB”里的 g）本来就贴着行底，
    // 固定写 142 会把它压在进度条上。改成跟着基线走，字号/DPI 变了也不会再挤。
    let rmeter_y = fbase + pxv(t, 18);
    let rmeter = rc(right.left + rp, rmeter_y, rinner, pxv(t, 10));
    let rcolor = match st {
        4 => t.danger,
        2 => t.ok,
        _ if too_tight || !writable => t.warn,
        _ => t.accent,
    };
    widgets::progress(c, t, &rmeter, bar_pct, rcolor);

    // 图例紧贴进度条下方；校验行锚在底部，和左卡「上次备份」同一条底线。
    let (leg_l, leg_r, leg_dot_l, leg_dot_r) = if st == 4 {
        (
            "本次写入已丢弃".to_string(),
            String::new(),
            t.danger,
            t.sbar,
        )
    } else if dir_gone {
        ("目标路径不可达".to_string(), String::new(), t.warn, t.sbar)
    } else if dir_bad {
        ("目标位置不可写".to_string(), String::new(), t.warn, t.sbar)
    } else if !free_known {
        (
            "剩余空间读取失败".to_string(),
            String::new(),
            t.sbar,
            t.sbar,
        )
    } else if too_tight {
        (
            format!("将写入约 {} GB", est),
            format!("当前仅 {} GB 可用", free_gb),
            t.warn,
            t.warn,
        )
    } else if st == 1 || st == 2 {
        (
            format!("已处理 {}", bk_pct(pct)),
            format!("剩余 {}", bk_pct(100.0 - pct)),
            if st == 2 { t.ok } else { t.accent },
            t.sbar,
        )
    } else if st == 3 {
        (
            format!("文件 {} GB", est),
            format!("位置剩余 {} GB", free_gb),
            t.accent,
            t.sbar,
        )
    } else {
        (
            format!("本次写入占用 {}%", occ_pct),
            format!("写后剩余 {}%", (100 - occ_pct).max(0)),
            t.accent,
            t.sbar,
        )
    };
    // 图例紧跟进度条：它解释的就是这根条，之前排在分隔线下面，离条隔了 90 多 px。
    let leg_y = rmeter_y + pxv(t, 24);
    let dot = pxv(t, 7);
    // 圆点圆心压到文字墨迹中线上：按行盒中线摆会明显偏高（截图里「点在上、字在下」）。
    let dy = bk_ink_mid(c, t, leg_y) - dot / 2;
    c.round_rect(
        &rc(right.left + rp, dy, dot, dot),
        leg_dot_l,
        leg_dot_l,
        dot / 2,
    );
    c.text(
        right.left + rp + pxv(t, 13),
        leg_y,
        &leg_l,
        t.ink3,
        t.font_mini,
        W_BODY,
    );
    if !leg_r.is_empty() {
        let leg_rw = c.measure(&leg_r, t.font_mini, W_BODY).cx;
        let leg_rx = right.right - rp - leg_rw;
        c.round_rect(
            &rc(leg_rx - pxv(t, 13), dy, dot, dot),
            leg_dot_r,
            leg_dot_r,
            dot / 2,
        );
        c.text(leg_rx, leg_y, &leg_r, t.ink3, t.font_mini, W_BODY);
    }

    // 分隔线夹在图例和底部校验行之间：上方是「进度 + 图例」，下方是「结论/提示」。
    let rdiv_y = right.top + pxv(t, 236);
    c.fill(&rc(right.left + rp, rdiv_y, rinner, 1), t.line);

    let (check_txt, check_tone, check_warn): (String, u32, bool) = match st {
        3 => ("SHA-256 已校验 · 可完整回滚".to_string(), t.ink2, false),
        2 => (
            "正在校验文件哈希：要从磁盘完整读一遍 WIM，请勿拔盘".to_string(),
            t.accent,
            false,
        ),
        1 => ("源分区全程只读，不会写入 C:".to_string(), t.ink2, false),
        4 if err_msg.contains("管理员") || err_msg.contains("wimlib") => {
            (err_msg.to_string(), t.danger, true)
        }
        4 => (
            format!(
                "文件不完整：{}，请换个位置重试",
                if writable {
                    "写入中断"
                } else {
                    "目标不可写"
                }
            ),
            t.danger,
            true,
        ),
        _ if dir_bad => (
            "这个位置写不进去，请点「更改」换一个可写目录".to_string(),
            t.warn,
            true,
        ),
        _ if dir_gone => (
            "这个路径不存在（磁盘可能被拔出），请点「更改」重新选择".to_string(),
            t.warn,
            true,
        ),
        _ if !free_known => (
            "读不到这个位置的剩余空间，暂时不能开始".to_string(),
            t.warn,
            true,
        ),
        _ if too_tight => (format!("剩余 {} GB，放不下备份文件", free_gb), t.warn, true),
        _ if on_system => (
            "与 C: 在同一块磁盘上，系统盘损坏时会一起丢失".to_string(),
            t.warn,
            true,
        ),
        _ if may_not_fit => (
            format!("剩余 {} GB，小于预计的 {} GB，可能不够", free_gb, est),
            t.warn,
            true,
        ),
        _ if disk_known => (
            "与 C: 不在同一块物理磁盘上，系统盘损坏也能恢复".to_string(),
            t.ink2,
            false,
        ),
        _ => (
            "建议选一块与 C: 不同的物理磁盘存放".to_string(),
            t.ink2,
            false,
        ),
    };
    let chk_y = right.top + pxv(t, 276);
    let chk_top = chk_y - pxv(t, 8);
    let chk_line = c.measure("汉", t.font_mini, W_BODY).cy;
    // 文本在 16px 行里居中，墨迹中线要按居中后的行盒顶来算（见 `bk_ink_mid`）。
    let chk_mid = bk_ink_mid(c, t, chk_top + (pxv(t, 16) - chk_line) / 2);
    if check_warn {
        if st == 4 {
            bk_dot_bad(c, t, right.left + rp + 7, chk_mid, 16);
        } else {
            bk_dot_warn(c, t, right.left + rp + 7, chk_mid, 16);
        }
    } else if st == 2 {
        bk_icon_clock(c, right.left + rp, chk_mid - 8, 16, t.accent);
    } else {
        bk_dot_check(c, t, right.left + rp + 7, chk_mid, 16);
    }
    c.text_ellipsis(
        &rc(right.left + rp + 22, chk_top, rinner - 22, pxv(t, 16)),
        &check_txt,
        check_tone,
        t.font_mini,
        W_BODY,
        false,
    );

    // ---- 底部任务条 ----
    // 空间读不到时不能开局：宁可让用户换位置，也不能在未知空间上开跑。
    let can_start = st == 0 && writable && free_known && !too_tight;
    let by = y + card_h + pxv(t, 16);
    // 取消后多一行回执，卡片跟着长高一点。
    let receipt = st == 0 && app.bk_cancelled;
    let bh = match st {
        0 if receipt => pxv(t, 84),
        // 空闲态只有图标 + 两行文字 + 按钮，比成功/失败态收窄一档，读起来更紧凑
        0 => pxv(t, 62),
        3 | 4 => pxv(t, 66),
        _ => pxv(t, 92),
    };
    let card = rc(0, by, w, bh);
    c.sprite(SpriteId::Card, &card);
    if st == 3 {
        c.round_rect(
            &rc(1, by + 1, w - 2, bh - 2),
            t.ok_soft,
            t.ok_soft,
            t.radius_lg,
        );
        c.round_stroke(&card, t.ok, t.radius_lg, 1);
    } else if st == 4 {
        c.round_rect(
            &rc(1, by + 1, w - 2, bh - 2),
            t.danger_soft,
            t.danger_soft,
            t.radius_lg,
        );
        c.round_stroke(&card, t.danger, t.radius_lg, 1);
    } else if busy {
        c.round_stroke(&card, t.accent_line, t.radius_lg, 1);
    }
    let bp = pxv(t, 18);
    if st == 0 && receipt {
        // 取消回执：明确说明「什么都没写、半成品已丢弃」，并给一条换位置的入口。
        c.round_rect(
            &rc(bp, by + pxv(t, 12), w - bp * 2, pxv(t, 26)),
            t.bg,
            t.bg,
            t.radius_sm,
        );
        bk_icon_clock(c, bp + pxv(t, 9), by + pxv(t, 20), 14, t.ink3);
        c.text(
            bp + pxv(t, 29),
            by + pxv(t, 17),
            "已取消这次备份：没有写入任何数据，源分区未改动",
            t.ink2,
            t.font_mini,
            W_BODY,
        );
        bind_start_row(
            app,
            c,
            t,
            w,
            by + pxv(t, 44),
            bh - pxv(t, 44),
            bp,
            &file,
            can_start,
        );
    } else if st == 0 {
        let bw2 = btn_w(c, t, "开始备份", false);
        let bx = w - bp - bw2;
        let tx = bp + pxv(t, 32);
        let (sub, sub_tone) = if dir_bad {
            ("目标位置不可写，请点「更改」换一个目录", t.warn)
        } else if dir_gone {
            ("目标路径不存在，请点「更改」重新选择", t.warn)
        } else if !free_known {
            ("读不到目标位置剩余空间，暂时不能开始", t.warn)
        } else if too_tight {
            ("目标位置空间不足，请点「更改」换一个磁盘", t.warn)
        } else if on_system {
            ("目标与 C: 同盘，系统盘损坏时会一起丢失", t.warn)
        } else {
            ("只读备份 · 完成后校验哈希", t.ink3)
        };
        // 两行文字按基线压在卡片中线上（见 `bk_two_line`），和左侧图标对齐。
        let tw = (bx - tx - pxv(t, 16)).max(0);
        let ic = pxv(t, 26);
        bk_icon_file(c, bp, by + (bh - ic) / 2, ic, t.ink2);
        bk_two_line(
            c,
            t,
            tx,
            by + bh / 2,
            tw,
            &file,
            t.ink,
            true,
            sub,
            sub_tone,
            false,
        );
        btn(
            app,
            c,
            t,
            bx,
            by + (bh - t.btn_h) / 2,
            "开始备份",
            BtnVariant::Primary,
            can_start,
            Action::StartBackup,
            false,
        );
    } else if busy {
        let pct_txt = bk_pct(pct);
        let head_txt = if st == 1 {
            format!("正在打包 C: → {}", file)
        } else {
            format!("正在校验 SHA-256 → {}", file)
        };
        c.text_ellipsis(
            &rc(bp, by + pxv(t, 10), w - bp * 2 - pxv(t, 74), pxv(t, 18)),
            &head_txt,
            t.ink2,
            t.font_caption,
            W_BODY,
            true,
        );
        c.text_right(
            w - bp,
            by + pxv(t, 7),
            &pct_txt,
            t.ink,
            pxv(t, 20),
            W_TITLE,
            true,
        );
        let bar = rc(bp, by + pxv(t, 36), w - bp * 2, pxv(t, 8));
        widgets::progress(c, t, &bar, pct, if st == 2 { t.ok } else { t.accent });
        let cw = btn_w(c, t, "取消备份", true);
        let bx = w - bp - cw;
        let status = if st == 1 {
            format!(
                "已处理 {:.2} GB / 共 {:.1} GB · {}",
                written_gb,
                run_total_gb,
                eta_txt
                    .clone()
                    .map(|e| format!("剩余{e}"))
                    .unwrap_or_else(|| "正在估算剩余时间".to_string())
            )
        } else if speed_mbps >= 1.0 {
            format!(
                "写入已完成 · 已校验 {} · {:.0} MB/s",
                bk_pct(pct),
                speed_mbps
            )
        } else {
            format!("写入已完成 · 已校验 {}", bk_pct(pct))
        };
        c.text(bp, by + pxv(t, 58), &status, t.ink3, t.font_mini, W_BODY);
        btn(
            app,
            c,
            t,
            bx,
            by + pxv(t, 52),
            "取消备份",
            BtnVariant::Ghost,
            true,
            Action::CancelBackup,
            true,
        );
    } else if st == 3 {
        let cy = by + bh / 2;
        bk_dot_check(c, t, bp + 11, cy, 22);
        let w1 = btn_w(c, t, "打开所在文件夹", false);
        let w2 = btn_w(c, t, "再次备份", false);
        let total = w1 + w2 + pxv(t, 10);
        let bx = w - bp - total;
        let tx = bp + 30;
        bk_two_line(
            c,
            t,
            tx,
            cy,
            bx - tx - pxv(t, 12),
            "备份完成",
            t.ok,
            false,
            &format!(
                "{} · {} GB · SHA-256 {}",
                file,
                est,
                if sha256.is_empty() {
                    "已校验".to_string()
                } else {
                    sha256.clone()
                }
            ),
            t.ink3,
            true,
        );
        btn(
            app,
            c,
            t,
            bx,
            by + (bh - t.btn_h) / 2,
            "打开所在文件夹",
            BtnVariant::Primary,
            true,
            Action::OpenBackupDir,
            false,
        );
        // 「再次备份」= 回到待开始态，让你先确认目标再开始，不直接重跑。
        btn(
            app,
            c,
            t,
            bx + w1 + pxv(t, 10),
            by + (bh - t.btn_h) / 2,
            "再次备份",
            BtnVariant::Ghost,
            true,
            Action::BkReset,
            false,
        );
    } else {
        // 失败：换位置重试 / 打开文件夹看半成品
        let cy = by + bh / 2;
        bk_dot_bad(c, t, bp + 11, cy, 22);
        let w1 = btn_w(c, t, "换个位置重试", false);
        let w2 = btn_w(c, t, "打开所在文件夹", false);
        let total = w1 + w2 + pxv(t, 10);
        let bx = w - bp - total;
        let tx = bp + 30;
        bk_two_line(
            c,
            t,
            tx,
            cy,
            bx - tx - pxv(t, 12),
            "备份中断",
            t.danger,
            false,
            "源分区未受影响；换一个可写位置可以重新备份",
            t.ink3,
            false,
        );
        btn(
            app,
            c,
            t,
            bx,
            by + (bh - t.btn_h) / 2,
            "换个位置重试",
            BtnVariant::Primary,
            true,
            Action::RetryBackupDir,
            false,
        );
        btn(
            app,
            c,
            t,
            bx + w1 + pxv(t, 10),
            by + (bh - t.btn_h) / 2,
            "打开所在文件夹",
            BtnVariant::Ghost,
            true,
            Action::OpenBackupDir,
            false,
        );
    }

    let mut ny = by + bh + pxv(t, 14);
    bk_icon_info(c, 0, ny, 16, t.ink3);
    let lines = widgets::wrap_lines(c, BK_NOTE, t.font_mini, W_BODY, w - pxv(t, 20));
    let lh = c.measure("汉", t.font_mini, W_BODY).cy;
    for ln in &lines {
        c.text(pxv(t, 20), ny, ln, t.ink3, t.font_mini, W_BODY);
        ny += lh;
    }
    ny + t.sp4
}
