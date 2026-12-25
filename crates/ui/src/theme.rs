//! 设计令牌：全站唯一的颜色/圆角/间距/字号来源。
//! 与 docs/design/design-tokens.md 对账：浅色为 Fluent 原生蓝，
//! 深色采用文档 §2 存档的 dark-cyan 色板；强调色可在运行时跟随 Windows 强调色。
//! 纪律：所有控件只从 Theme 取值，不允许私自绘制。

/// GDI COLORREF 布局为 0x00BBGGRR。
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (b as u32) << 16 | (g as u32) << 8 | r as u32
}

/// 亮度调整（hover/pressed 变体；正式实现为烘焙位图，运行时计算为过渡方案）。
pub fn brighten(c: u32, f: f32) -> u32 {
    let ch = |v: u32| ((v as f32 * f).round() as u32).min(255);
    let r = ch(c & 0xFF);
    let g = ch((c >> 8) & 0xFF);
    let b = ch((c >> 16) & 0xFF);
    b << 16 | g << 8 | r
}

// 字重（GDI 数值字重）
pub const W_TITLE: i32 = 650;
pub const W_STRONG: i32 = 600;
pub const W_MEDIUM: i32 = 500;
pub const W_BODY: i32 = 400;

#[derive(Clone, Copy)]
pub struct Theme {
    /// 生成这份主题的界面 DPI（基准 96）。`px` 与 `scaled` 共用同一取整规则，
    /// 非标准 DPI（110/125/150/175%…）不再靠 `sp1 / 4` 二次截断。
    pub dpi: u32,
    /// 是否为深色主题（供画布选择烘焙的深色精灵变体等）。
    pub is_dark: bool,
    // §1 色板 light
    pub bg: u32,
    pub surface: u32,
    pub card: u32,
    pub ink: u32,
    pub ink2: u32,
    pub ink3: u32,
    pub line: u32,
    pub line_strong: u32,
    pub accent: u32,
    pub accent_ink: u32,
    pub accent_soft: u32,
    pub accent_line: u32,
    pub danger: u32,
    /// 危险色实底上的前景色：浅色用白，深色亮红用深色（保证对比度）。
    pub danger_ink: u32,
    pub danger_soft: u32,
    pub danger_line: u32,
    pub ok: u32,
    pub ok_soft: u32,
    pub ok_line: u32,
    pub warn: u32,
    pub warn_soft: u32,
    pub warn_line: u32,
    /// 滚动条拇指（列表内滚 / 整页滚动共用）。
    pub sbar: u32,
    // §4 字号（4 档 + mini）
    pub font_title: i32,
    pub font_strong: i32,
    pub font_body: i32,
    pub font_caption: i32,
    pub font_mini: i32,
    // §5 间距（4px 基数）
    pub sp1: i32,
    pub sp2: i32,
    pub sp3: i32,
    pub sp4: i32,
    pub sp6: i32,
    pub sp8: i32,
    // §6 圆角
    pub radius_sm: i32,
    pub radius_md: i32,
    pub radius_lg: i32,
    pub radius_nav: i32,
    // §8 控件尺寸
    pub btn_h: i32,
    pub btn_pad: i32,
    pub nav_h: i32,
    pub nav_w: i32,
    pub nav_pad: i32,
    pub nav_gap: i32,
    pub content_top: i32,
    pub content_side: i32,
    pub footer_pad: i32,
}

/// 明色主题（默认）。
pub const LIGHT: Theme = Theme {
    dpi: 96,
    is_dark: false,
    bg: rgb(0xF3, 0xF4, 0xF6),
    surface: rgb(0xF9, 0xF9, 0xF9),
    card: rgb(0xFF, 0xFF, 0xFF),
    ink: rgb(0x20, 0x20, 0x20),
    ink2: rgb(0x5D, 0x60, 0x66),
    // 三级文字：按设计规范 / 各页预览稿保持 #8A8D93（浅色辅助文字层级）。
    ink3: rgb(0x8A, 0x8D, 0x93),
    line: rgb(0xE5, 0xE6, 0xE8),
    line_strong: rgb(0xD5, 0xD7, 0xDA),
    accent: rgb(0x00, 0x67, 0xC0),
    accent_ink: rgb(0xFF, 0xFF, 0xFF),
    accent_soft: rgb(0xEA, 0xF3, 0xFB),
    accent_line: rgb(0xB9, 0xD7, 0xF0),
    danger: rgb(0xC4, 0x2B, 0x1C),
    danger_ink: rgb(0xFF, 0xFF, 0xFF),
    danger_soft: rgb(0xFD, 0xEC, 0xEA),
    danger_line: rgb(0xF0, 0xB9, 0xB2),
    ok: rgb(0x0F, 0x7B, 0x0F),
    ok_soft: rgb(0xEA, 0xF6, 0xEA),
    ok_line: rgb(0xCD, 0xE7, 0xCD),
    warn: rgb(0x9A, 0x67, 0x00),
    warn_soft: rgb(0xFF, 0xF4, 0xE5),
    warn_line: rgb(0xF0, 0xD8, 0xA7),
    sbar: rgb(0xA9, 0xAC, 0xB3),
    font_title: 24,
    font_strong: 15,
    font_body: 14,
    font_caption: 13,
    font_mini: 12,
    sp1: 4,
    sp2: 8,
    sp3: 12,
    sp4: 16,
    sp6: 24,
    sp8: 32,
    radius_sm: 4,
    radius_md: 6,
    radius_lg: 8,
    radius_nav: 7,
    btn_h: 33,
    btn_pad: 17,
    nav_h: 38,
    nav_w: 184,
    nav_pad: 10,
    nav_gap: 4,
    content_top: 18,
    content_side: 24,
    footer_pad: 10,
};

/// 深色主题（文档 §2 存档的 dark-cyan 色板）。
pub const DARK: Theme = Theme {
    dpi: 96,
    is_dark: true,
    bg: rgb(0x0B, 0x0D, 0x12),
    surface: rgb(0x0B, 0x0D, 0x12),
    card: rgb(0x15, 0x18, 0x23),
    ink: rgb(0xE8, 0xEA, 0xF0),
    ink2: rgb(0xA6, 0xAB, 0xBB),
    ink3: rgb(0x6E, 0x73, 0x85),
    line: rgb(0x23, 0x27, 0x38),
    line_strong: rgb(0x2E, 0x33, 0x48),
    accent: rgb(0x22, 0xD3, 0xEE),
    accent_ink: rgb(0x06, 0x22, 0x2A),
    accent_soft: rgb(0x0E, 0x2A, 0x33),
    accent_line: rgb(0x15, 0x5E, 0x6E),
    danger: rgb(0xF8, 0x71, 0x71),
    danger_ink: rgb(0x0B, 0x0D, 0x12),
    danger_soft: rgb(0x3A, 0x15, 0x12),
    // 存档色板未列 danger-line；由 danger / danger-soft 之间的深红派生。
    danger_line: rgb(0x6E, 0x2D, 0x28),
    ok: rgb(0x4A, 0xDE, 0x80),
    ok_soft: rgb(0x0E, 0x2A, 0x1A),
    ok_line: rgb(0x1F, 0x5C, 0x38),
    warn: rgb(0xFB, 0xBF, 0x24),
    warn_soft: rgb(0x3A, 0x2A, 0x0E),
    warn_line: rgb(0x6B, 0x4A, 0x12),
    // 存档色板未列 sbar；取偏蓝的中灰，在深底上保持可见。
    sbar: rgb(0x43, 0x4A, 0x62),
    font_title: 24,
    font_strong: 15,
    font_body: 14,
    font_caption: 13,
    font_mini: 12,
    sp1: 4,
    sp2: 8,
    sp3: 12,
    sp4: 16,
    sp6: 24,
    sp8: 32,
    radius_sm: 4,
    radius_md: 6,
    radius_lg: 8,
    radius_nav: 7,
    btn_h: 33,
    btn_pad: 17,
    nav_h: 38,
    nav_w: 184,
    nav_pad: 10,
    nav_gap: 4,
    content_top: 18,
    content_side: 24,
    footer_pad: 10,
};

/// COLORREF(0x00BBGGRR) → (r, g, b)。
fn channels(c: u32) -> (u8, u8, u8) {
    (c as u8, (c >> 8) as u8, (c >> 16) as u8)
}

/// COLORREF 两色线性插值：`t = 0` 取 `a`，`t = 1` 取 `b`。
fn mix_color(a: u32, b: u32, t: f32) -> u32 {
    let (ar, ag, ab) = channels(a);
    let (br, bg, bb) = channels(b);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    rgb(m(ar, br), m(ag, bg), m(ab, bb))
}

fn linear_channel(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 相对亮度。
fn rel_luminance(c: u32) -> f32 {
    let (r, g, b) = channels(c);
    0.2126 * linear_channel(r) + 0.7152 * linear_channel(g) + 0.0722 * linear_channel(b)
}

/// WCAG 对比度（1.0 ~ 21.0）。
fn contrast_ratio(a: u32, b: u32) -> f32 {
    let (la, lb) = (rel_luminance(a), rel_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

impl Theme {
    /// 由深浅模式和可选系统强调色（COLORREF 布局）解析当前主题。
    pub fn resolve(dark: bool, accent: Option<u32>) -> Theme {
        let base = if dark { DARK } else { LIGHT };
        match accent {
            Some(a) => base.with_accent(a),
            None => base,
        }
    }

    /// 用系统强调色替换强调色令牌，并派生带底/描边/强调底文字。
    ///
    /// 系统强调色可能过亮或过暗；若与卡片底对比不足 3:1，会朝白（深色主题）
    /// 或黑（浅色主题）方向调整，保证强调文字/按钮始终可读。
    pub fn with_accent(mut self, accent: u32) -> Theme {
        let (r, g, b) = channels(accent);
        // 纯黑（注册表缺失 / 无效）保留主题默认强调色。
        if r == 0 && g == 0 && b == 0 {
            return self;
        }
        let base = self.card;
        let mut a = accent;
        if contrast_ratio(a, base) < 3.0 {
            let target = if self.is_dark { 0x00FF_FFFF } else { 0x0000_0000 };
            for i in 1..=24 {
                let cand = mix_color(accent, target, i as f32 / 24.0 * 0.6);
                a = cand;
                if contrast_ratio(cand, base) >= 3.0 {
                    break;
                }
            }
        }
        self.accent = a;
        let white = rgb(0xFF, 0xFF, 0xFF);
        let dark_ink = if self.is_dark {
            rgb(0x06, 0x1A, 0x20)
        } else {
            rgb(0x10, 0x14, 0x1C)
        };
        self.accent_ink = if self.is_dark {
            // 深色主题：亮强调色（默认青、系统里的亮蓝等）配深字，偏暗强调色改配白字。
            // 必须拿实际使用的深色前景去比，而不能只和纯黑比：纯黑的对比度虚高，
            // 会让中等亮度的系统强调色误配深字。
            if contrast_ratio(a, dark_ink) >= contrast_ratio(a, white) {
                dark_ink
            } else {
                white
            }
        } else if contrast_ratio(a, white) >= 3.0 {
            // 浅色主题按设计规范：强调色已压暗到与白色卡片 >= 3:1，实底按钮配白字。
            // 典型 Windows 强调色（如 #0078D4）白字对比度约 4.5:1，不能误选深字。
            white
        } else if contrast_ratio(a, dark_ink) > contrast_ratio(a, white) {
            dark_ink
        } else {
            white
        };
        self.accent_soft = mix_color(base, a, if self.is_dark { 0.18 } else { 0.12 });
        self.accent_line = mix_color(base, a, if self.is_dark { 0.45 } else { 0.32 });
        self
    }

    /// 按系统 DPI 缩放尺寸类令牌（颜色不变）。
    pub fn scaled(&self, dpi: u32) -> Theme {
        let dpi = dpi.max(1);
        let s = |v: i32| round_dpi(v, dpi);
        Theme {
            dpi,
            font_title: s(self.font_title),
            font_strong: s(self.font_strong),
            font_body: s(self.font_body),
            font_caption: s(self.font_caption),
            font_mini: s(self.font_mini),
            sp1: s(self.sp1),
            sp2: s(self.sp2),
            sp3: s(self.sp3),
            sp4: s(self.sp4),
            sp6: s(self.sp6),
            sp8: s(self.sp8),
            radius_sm: s(self.radius_sm),
            radius_md: s(self.radius_md),
            radius_lg: s(self.radius_lg),
            radius_nav: s(self.radius_nav),
            btn_h: s(self.btn_h),
            btn_pad: s(self.btn_pad),
            nav_h: s(self.nav_h),
            nav_w: s(self.nav_w),
            nav_pad: s(self.nav_pad),
            nav_gap: s(self.nav_gap),
            content_top: s(self.content_top),
            content_side: s(self.content_side),
            footer_pad: s(self.footer_pad),
            ..*self
        }
    }

    /// 把 96 DPI 设计稿像素换算成当前 DPI 的整数像素。
    /// 全站（控件、页面布局、9-slice 几何）都读这一条规则：四舍五入，
    /// 不做 `* dpi / 96` 的向下截断（例如 125% 时 14px→18、sp1→5，而 16px→21 不变，
    /// 旧实现会让字体与间距/圆角各自按不同比例截断，几何错位）。
    pub fn px(&self, v: i32) -> i32 {
        scaled_px(self.dpi, v)
    }
}

/// 不依赖 Theme 实例的同一套 DPI 取整（窗口/监视器尺寸计算也读这里）。
pub fn scaled_px(dpi: u32, v: i32) -> i32 {
    round_dpi(v, dpi.max(1))
}

fn round_dpi(v: i32, dpi: u32) -> i32 {
    let n = v as i64 * dpi as i64;
    // 对负数也按绝对值四舍五入（当前令牌均为正，保留通用性）。
    let rounded = if n >= 0 {
        (n + 48) / 96
    } else {
        -((-n + 48) / 96)
    };
    rounded.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_tokens_round_instead_of_truncating() {
        let t = LIGHT.scaled(110);
        assert_eq!(t.dpi, 110);
        assert_eq!(t.font_body, 16); // 14 * 110 / 96 = 16.04
        assert_eq!(t.sp4, 18); // 18.33
        assert_eq!(t.px(14), 16);
        assert_eq!(t.px(10), 11); // 11.46 -> 11（四舍五入）
        assert_eq!(t.px(96), 110);
        assert_eq!(t.px(0), 0);
    }

    #[test]
    fn standard_tiers_are_exact_multiples() {
        for dpi in [96u32, 120, 144, 192] {
            let t = LIGHT.scaled(dpi);
            assert_eq!(t.sp1, 4 * dpi as i32 / 96);
            assert_eq!(t.px(8), 8 * dpi as i32 / 96);
            assert_eq!(t.px(96), dpi as i32);
            assert_eq!(t.radius_lg, LIGHT.radius_lg * dpi as i32 / 96);
        }
        // LIGHT 自身保持 96 DPI 的精确值。
        assert_eq!(LIGHT.px(16), 16);
        assert_eq!(LIGHT.dpi, 96);
    }

    #[test]
    fn dark_theme_has_distinct_tokens_and_keeps_geometry() {
        const { assert!(!LIGHT.is_dark && DARK.is_dark) };
        assert_ne!(LIGHT.bg, DARK.bg);
        assert_ne!(LIGHT.card, DARK.card);
        assert_eq!(LIGHT.radius_lg, DARK.radius_lg);
        assert!(contrast_ratio(DARK.ink, DARK.card) >= 7.0);
        let scaled = DARK.scaled(144);
        assert!(scaled.is_dark);
        assert_eq!(scaled.card, DARK.card);
    }

    #[test]
    fn light_ink_tokens_match_design_tokens() {
        assert_eq!(LIGHT.ink, rgb(0x20, 0x20, 0x20));
        assert_eq!(LIGHT.ink2, rgb(0x5D, 0x60, 0x66));
        assert_eq!(LIGHT.ink3, rgb(0x8A, 0x8D, 0x93));
    }

    #[test]
    fn resolve_uses_light_without_dark_or_accent() {
        let t = Theme::resolve(false, None);
        assert!(!t.is_dark);
        assert_eq!(t.accent, LIGHT.accent);
        let t = Theme::resolve(true, None);
        assert!(t.is_dark);
        assert_eq!(t.accent, DARK.accent);
    }

    #[test]
    fn accent_override_derives_readable_tokens() {
        let accent = rgb(0x4E, 0x6F, 0xC8);
        for dark in [false, true] {
            let t = Theme::resolve(dark, Some(accent));
            assert_eq!(t.accent, accent, "正常对比度强调色应原样采用");
            assert!(
                contrast_ratio(t.accent_ink, t.accent) >= 3.0,
                "dark={dark} ink={:08X} accent={:08X}",
                t.accent_ink,
                t.accent
            );
            assert_ne!(t.accent_soft, t.card);
            assert_ne!(t.accent_line, t.card);
        }
        // 过亮的黄色在浅色卡片上必须被压暗到可读对比度。
        let yellow = rgb(0xFF, 0xEB, 0x3C);
        let light = Theme::resolve(false, Some(yellow));
        assert!(light.accent != yellow);
        assert!(contrast_ratio(light.accent, light.card) >= 3.0);
        // 无效的纯黑不覆盖默认强调色。
        assert_eq!(Theme::resolve(false, Some(0)).accent, LIGHT.accent);
    }

    #[test]
    fn light_system_accent_uses_white_ink() {
        // Windows 默认强调色：浅色主题下主按钮必须是白字（旧实现误判成深色字）。
        let win_blue = rgb(0x00, 0x78, 0xD4);
        let t = Theme::resolve(false, Some(win_blue));
        assert_eq!(t.accent, win_blue);
        assert_eq!(t.accent_ink, rgb(0xFF, 0xFF, 0xFF));
        assert!(contrast_ratio(t.accent_ink, t.accent) >= 4.5);

        // 过亮强调色被压暗后仍用白字，且对比度达标。
        let yellow = rgb(0xFF, 0xEB, 0x3C);
        let t = Theme::resolve(false, Some(yellow));
        assert_eq!(t.accent_ink, rgb(0xFF, 0xFF, 0xFF));
        assert!(contrast_ratio(t.accent_ink, t.accent) >= 3.0);

        // 深色主题：默认亮青用深字；Windows 蓝在深底上白字对比略高，用白字；均需可读。
        let cyan = Theme::resolve(true, Some(rgb(0x22, 0xD3, 0xEE)));
        assert_eq!(cyan.accent_ink, rgb(0x06, 0x1A, 0x20));
        assert!(contrast_ratio(cyan.accent_ink, cyan.accent) >= 3.0);

        let blue = Theme::resolve(true, Some(win_blue));
        assert_eq!(blue.accent_ink, rgb(0xFF, 0xFF, 0xFF));
        assert!(contrast_ratio(blue.accent_ink, blue.accent) >= 4.5);

        let dim = Theme::resolve(true, Some(rgb(0x0A, 0x1E, 0x3C)));
        assert_eq!(dim.accent_ink, rgb(0xFF, 0xFF, 0xFF));
        assert!(contrast_ratio(dim.accent_ink, dim.accent) >= 3.0);
    }

    #[test]
    fn danger_ink_is_readable_in_both_themes() {
        for t in [LIGHT, DARK] {
            assert!(
                contrast_ratio(t.danger_ink, t.danger) >= 4.5,
                "is_dark={} danger_ink={:08X} danger={:08X}",
                t.is_dark,
                t.danger_ink,
                t.danger
            );
        }
    }

    #[test]
    fn nonstandard_dpi_uses_same_rounding_for_tokens_and_px() {
        for dpi in [100u32, 110, 125, 150, 168, 175, 225, 250] {
            let t = LIGHT.scaled(dpi);
            assert_eq!(t.px(4), t.sp1);
            assert_eq!(t.px(8), t.sp2);
            assert_eq!(t.px(16), t.sp4);
            assert_eq!(t.px(LIGHT.radius_lg), t.radius_lg);
            // 相邻设计像素缩放后必须单调不降，不能像整数截断那样出现平台。
            let mut prev = 0;
            for v in 0..=96 {
                let p = t.px(v);
                assert!(p >= prev, "dpi {dpi}: px({v})={p} < {prev}");
                prev = p;
            }
        }
    }
}
