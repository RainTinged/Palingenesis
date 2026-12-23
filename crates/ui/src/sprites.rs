//! 内嵌 9-slice 位图（仅带阴影的容器用：卡片 / 导航 hover）。
//! 阴影需要模糊，运行时逐帧做太贵 → 离线烘焙（build.rs, tiny-skia）后九宫格贴图。
//! 其余圆角/按钮/图标改由 Canvas 直接抗锯齿绘制。
//! 位图格式：头(w,h,corner,bleed 各 u32 LE) + 预乘 BGRA。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::{FilterQuality, Paint, Pattern, Pixmap, Rect, SpreadMode, Transform};
use windows::Win32::Foundation::RECT;

macro_rules! table {
    ($tier:literal; $($name:ident),* $(,)?) => {
        [ $( include_bytes!(concat!(env!("OUT_DIR"), "/sprites/", stringify!($name), "_", $tier, ".bin")) as &[u8] ),* ]
    };
}

macro_rules! table_dark {
    ($tier:literal; $($name:ident),* $(,)?) => {
        [ $( include_bytes!(concat!(env!("OUT_DIR"), "/sprites/", stringify!($name), "_", $tier, "_dark.bin")) as &[u8] ),* ]
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpriteId {
    Card,
    CardSel,
    NavHover,
    /// 悬浮底栏（圆角 12 + 大阴影）
    Bar,
    /// 深色主机卡（硬件页本机系统）：同 Card 的圆角与阴影，仅底色 / 描边不同。
    CardDark,
}

const N: usize = 5;
const T0: [&[u8]; N] = table!("0"; card, card_sel, nav_hover, bar, card_dark);
const T1: [&[u8]; N] = table!("1"; card, card_sel, nav_hover, bar, card_dark);
const T2: [&[u8]; N] = table!("2"; card, card_sel, nav_hover, bar, card_dark);
const T3: [&[u8]; N] = table!("3"; card, card_sel, nav_hover, bar, card_dark);
const D0: [&[u8]; N] = table_dark!("0"; card, card_sel, nav_hover, bar, card_dark);
const D1: [&[u8]; N] = table_dark!("1"; card, card_sel, nav_hover, bar, card_dark);
const D2: [&[u8]; N] = table_dark!("2"; card, card_sel, nav_hover, bar, card_dark);
const D3: [&[u8]; N] = table_dark!("3"; card, card_sel, nav_hover, bar, card_dark);

fn bytes(id: SpriteId, tier: usize, dark: bool) -> &'static [u8] {
    let t = if dark {
        match tier {
            0 => &D0,
            1 => &D1,
            2 => &D2,
            _ => &D3,
        }
    } else {
        match tier {
            0 => &T0,
            1 => &T1,
            2 => &T2,
            _ => &T3,
        }
    };
    t[id as usize]
}

/// 烘焙档位对应的 DPI（与 build.rs 的 scale 一一对应）。
pub const TIER_DPI: [u32; 4] = [96, 120, 144, 192];

/// DPI → 最近烘焙档位（96/120/144/192）。
pub fn tier_for(dpi: u32) -> usize {
    let tiers = TIER_DPI;
    let mut best = 0;
    let mut bd = u32::MAX;
    for (i, t) in tiers.iter().enumerate() {
        let d = dpi.abs_diff(*t);
        if d < bd {
            bd = d;
            best = i;
        }
    }
    best
}

/// 把烘焙档位里的 corner/bleed（档位像素）换算到当前精确 DPI（设计稿像素 × dpi/96）。
/// 9-slice 的四个角与阴影外扩必须和 Theme::px 的输出几何一致；
/// 仅按
/// 最近档位原样贴图会让 110%/125%/150% 的圆角、阴影与 Theme 圆角错位。
fn slice_metrics(tier: usize, dpi: u32, corner: f32, bleed: f32) -> (f32, f32) {
    let tier_dpi = TIER_DPI[tier.min(TIER_DPI.len() - 1)] as f32;
    let k = dpi.max(1) as f32 / tier_dpi;
    (corner * k, bleed * k)
}

struct Sliced {
    pm: Pixmap,
    /// 从整张烘焙图按整数边界预裁的 9 块。
    /// 每块用独立 Pattern 采样，Bilinear 在块边缘只能 clamp/取本块像素，
    /// 不会再跨到相邻角/边中块造成渗色。
    parts: Vec<Pixmap>,
    corner: f32,
    bleed: f32,
}

impl Sliced {
    fn from_pixmap(pm: Pixmap, corner: f32, bleed: f32) -> Self {
        let parts = crop_nine(&pm, corner as u32).unwrap_or_default();
        Self {
            pm,
            parts,
            corner,
            bleed,
        }
    }
}

/// 按烘焙源的整数 corner 切成 3×3 子图。源太小无法切时返回 None，走整图缩放兜底。
fn crop_nine(src: &Pixmap, corner: u32) -> Option<Vec<Pixmap>> {
    let (w, h) = (src.width(), src.height());
    if corner == 0 || corner.saturating_mul(2) >= w || corner.saturating_mul(2) >= h {
        return None;
    }
    let c = corner as i32;
    let xs = [0, c, w as i32 - c, w as i32];
    let ys = [0, c, h as i32 - c, h as i32];
    let mut parts = Vec::with_capacity(9);
    for j in 0..3 {
        for i in 0..3 {
            let rect = tiny_skia::IntRect::from_ltrb(xs[i], ys[j], xs[i + 1], ys[j + 1])?;
            parts.push(src.clone_rect(rect)?);
        }
    }
    Some(parts)
}

thread_local! {
    static CACHE: RefCell<HashMap<(usize, SpriteId, bool), Rc<Sliced>>> =
        RefCell::new(HashMap::new());
}

fn load(id: SpriteId, tier: usize, dark: bool) -> Rc<Sliced> {
    let data = bytes(id, tier, dark);
    let rd = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let (w, h, corner, bleed) = (rd(0), rd(4), rd(8), rd(12));
    let mut pm = Pixmap::new(w, h).unwrap();
    for i in 0..(w * h) as usize {
        let s = 16 + i * 4;
        let d = i * 4;
        // BGRA → RGBA（预乘不变）
        pm.data_mut()[d] = data[s + 2];
        pm.data_mut()[d + 1] = data[s + 1];
        pm.data_mut()[d + 2] = data[s];
        pm.data_mut()[d + 3] = data[s + 3];
    }
    Rc::new(Sliced::from_pixmap(pm, corner as f32, bleed as f32))
}

/// 把整张 `src`（已裁切成单块）铺到目标矩形 `d`。
fn blit(dst: &mut Pixmap, src: &Pixmap, d: Rect) {
    if src.width() == 0 || src.height() == 0 || d.width() <= 0.0 || d.height() <= 0.0 {
        return;
    }
    let kx = d.width() / src.width() as f32;
    let ky = d.height() / src.height() as f32;
    let t = Transform::from_scale(kx, ky).post_translate(d.x(), d.y());
    let paint = Paint {
        shader: Pattern::new(
            src.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.0,
            t,
        ),
        anti_alias: false,
        ..Default::default()
    };
    dst.fill_rect(d, &paint, Transform::identity(), None);
}

fn draw_loaded(dst: &mut Pixmap, s: &Sliced, tier: usize, dpi: u32, rc: &RECT) {
    let (cs, bleed) = slice_metrics(tier, dpi, s.corner, s.bleed);
    let dx = rc.left as f32 - bleed;
    let dy = rc.top as f32 - bleed;
    let dw = (rc.right - rc.left) as f32 + bleed * 2.0;
    let dh = (rc.bottom - rc.top) as f32 + bleed * 2.0;
    let sw = s.pm.width() as f32;
    if s.parts.len() != 9 || cs * 2.0 >= sw || dw < cs * 2.0 || dh < cs * 2.0 {
        if let Some(d) = Rect::from_xywh(dx, dy, dw, dh) {
            blit(dst, &s.pm, d);
        }
        return;
    }
    let (dmw, dmh) = (dw - cs * 2.0, dh - cs * 2.0);
    let xs = [dx, dx + cs, dx + dw - cs];
    let ws = [cs, dmw, cs];
    let ys = [dy, dy + cs, dy + dh - cs];
    let hs = [cs, dmh, cs];
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            if let Some(d) = Rect::from_xywh(x, y, ws[i], hs[j]) {
                // parts 按行优先顺序裁切，与 (j, i) 一一对应；每块各自采样。
                blit(dst, &s.parts[j * 3 + i], d);
            }
        }
    }
}

/// 九宫格贴图：rc = 控件边框盒，阴影按 bleed 外扩。`dpi` 是当前界面 DPI，
/// 用于把烘焙档位精确缩放到与 Theme 相同的比例（非标准 DPI 不再错位）。
/// `dark` 选择浅色或深色主题的烘焙变体。
pub fn draw(dst: &mut Pixmap, id: SpriteId, tier: usize, dpi: u32, rc: &RECT, dark: bool) {
    CACHE.with(|cache| {
        let s = {
            let mut c = cache.borrow_mut();
            c.entry((tier, id, dark))
                .or_insert_with(|| load(id, tier, dark))
                .clone()
        };
        draw_loaded(dst, &s, tier, dpi, rc);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_tiers_keep_baked_geometry() {
        for (tier, dpi) in TIER_DPI.iter().enumerate() {
            let dpi = *dpi;
            let scale = dpi as f32 / 96.0;
            for id in [
                SpriteId::Card,
                SpriteId::CardSel,
                SpriteId::NavHover,
                SpriteId::Bar,
                SpriteId::CardDark,
            ] {
                let s = load(id, tier, false);
                let (cs, bleed) = slice_metrics(tier, dpi, s.corner, s.bleed);
                // 标准档位的档位 DPI == 当前 DPI：不应有任何额外缩放/漂移。
                assert!((cs - s.corner).abs() < 1e-4, "{id:?} tier {tier} corner");
                assert!((bleed - s.bleed).abs() < 1e-4, "{id:?} tier {tier} bleed");
                // 烘焙值按 ceil 存，至多比设计值大 1 个档位像素。
                let design_bleed = if id == SpriteId::Bar { 26.0 } else { 8.0 };
                assert!(s.bleed >= design_bleed * scale && s.bleed <= design_bleed * scale + 1.0);
            }
        }
    }

    #[test]
    fn nonstandard_dpi_scales_slices_with_theme_geometry() {
        // 110% 会选最近的 120 档；几何必须再乘 (110/120)，而不是原样用 120 档。
        let dpi = 110u32;
        let tier = tier_for(dpi);
        assert_eq!(tier, 1);
        for id in [SpriteId::Card, SpriteId::Bar, SpriteId::CardDark] {
            let s = load(id, tier, false);
            let (cs, bleed) = slice_metrics(tier, dpi, s.corner, s.bleed);
            let k = dpi as f32 / TIER_DPI[tier] as f32;
            assert!((cs - s.corner * k).abs() < 1e-4);
            assert!((bleed - s.bleed * k).abs() < 1e-4);
            // 与 Theme 的 9-slice 几何对齐：外扩约等于 8/26 设计像素 × dpi/96。
            let design_bleed = if id == SpriteId::Bar { 26.0 } else { 8.0 };
            let want = design_bleed * dpi as f32 / 96.0;
            assert!(
                (bleed - want).abs() <= 1.0,
                "{id:?}: bleed {bleed} vs {want}"
            );
        }
        // 非标准 DPI 的几何与 Theme::px 使用同一比例：Theme 圆角 8px@110dpi = 9px，
        // 烘焙 corner - bleed ≈ 8px 的设计半径，缩放后应接近 9px。
        let t = crate::theme::LIGHT.scaled(dpi);
        let s = load(SpriteId::Card, tier, false);
        let (cs, bleed) = slice_metrics(tier, dpi, s.corner, s.bleed);
        assert!(((cs - bleed) - t.px(8) as f32).abs() <= 1.01);
    }

    #[test]
    fn every_dpi_maps_to_nearest_existing_tier() {
        assert_eq!(tier_for(96), 0);
        assert_eq!(tier_for(120), 1);
        assert_eq!(tier_for(144), 2);
        assert_eq!(tier_for(192), 3);
        assert_eq!(tier_for(110), 1);
        assert_eq!(tier_for(150), 2);
    }

    #[test]
    fn slices_sample_their_own_edges_without_neighbor_bleed() {
        // 10×6 源，corner=2：左块红、中块绿、右块蓝。
        let mut src = Pixmap::new(10, 6).unwrap();
        for y in 0..6 {
            for x in 0..10 {
                let i = ((y * 10 + x) * 4) as usize;
                let px = if x < 2 {
                    [255, 0, 0, 255]
                } else if x < 8 {
                    [0, 255, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                src.data_mut()[i..i + 4].copy_from_slice(&px);
            }
        }
        let s = Sliced::from_pixmap(src, 2.0, 0.0);
        assert_eq!(s.parts.len(), 9, "9-slice 源应预裁为独立子图");

        // 目标 18×6：左右角仍 2px，中间块 6→14px 触发双线性缩放。
        let mut dst = Pixmap::new(18, 6).unwrap();
        let rc = RECT {
            left: 0,
            top: 0,
            right: 18,
            bottom: 6,
        };
        draw_loaded(&mut dst, &s, 0, 96, &rc);
        let px = |x: usize, y: usize| {
            let i = (y * 18 + x) * 4;
            [
                dst.data()[i],
                dst.data()[i + 1],
                dst.data()[i + 2],
                dst.data()[i + 3],
            ]
        };
        assert_eq!(px(1, 2), [255, 0, 0, 255], "左角内应保持纯红");
        assert_eq!(
            px(2, 2),
            [0, 255, 0, 255],
            "左边界首个中块像素不得采到左角红色"
        );
        assert_eq!(
            px(15, 2),
            [0, 255, 0, 255],
            "右边界末个中块像素不得采到右角蓝色"
        );
        assert_eq!(px(16, 2), [0, 0, 255, 255], "右角应保持纯蓝");
    }

    #[test]
    fn dark_variants_bake_same_geometry_with_dark_fill() {
        for tier in 0..TIER_DPI.len() {
            for id in [SpriteId::Card, SpriteId::CardSel, SpriteId::NavHover, SpriteId::Bar] {
                let light = load(id, tier, false);
                let dark = load(id, tier, true);
                assert_eq!(
                    light.pm.width(),
                    dark.pm.width(),
                    "{id:?} tier {tier} width"
                );
                assert_eq!(
                    light.pm.height(),
                    dark.pm.height(),
                    "{id:?} tier {tier} height"
                );
                // 中心像素：浅色为白 / 深色显著更暗，证明选对了变体。
                let lc = center_rgb(&light);
                let dc = center_rgb(&dark);
                assert!(lc.iter().all(|&c| c > 230), "{id:?} light center {lc:?}");
                assert!(dc.iter().all(|&c| c < 60), "{id:?} dark center {dc:?}");
            }
        }
    }

    fn center_rgb(s: &Sliced) -> [u8; 3] {
        let p = s.parts[4].data();
        [p[0], p[1], p[2]]
    }
}
