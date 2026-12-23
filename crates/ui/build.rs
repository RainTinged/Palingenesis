//! 9-slice 位图烘焙器（仅带阴影的容器）。
//! tiny-skia 软件光栅化离线烘出抗锯齿圆角 + 高斯阴影，按 100/125/150/200% 四档 DPI。
//! 产物 = 头(w,h,corner,bleed 各 u32 LE) + 预乘 BGRA 像素。

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Shader, Stroke, Transform};

struct Spec {
    name: &'static str,
    radius: f32,
    fill: (u8, u8, u8),
    border: Option<(u8, u8, u8)>,
    /// 深色主题变体的底色 / 描边（阴影默认更重一点，深底上才看得出层次）。
    dark_fill: (u8, u8, u8),
    dark_border: Option<(u8, u8, u8)>,
    shadow: bool,
    /// 阴影参数：外扩(px) / 模糊半径(px) / 不透明度 / 下移(px)
    bleed: f32,
    blur: f32,
    alpha: f32,
    dy: f32,
}

fn specs() -> Vec<Spec> {
    vec![
        // shadow-1 = 0 1px 2px rgba(0,0,0,.05)
        Spec {
            name: "card",
            radius: 8.0,
            fill: (0xFF, 0xFF, 0xFF),
            border: Some((0xE5, 0xE6, 0xE8)),
            dark_fill: (0x15, 0x18, 0x23),
            dark_border: Some((0x23, 0x27, 0x38)),
            shadow: true,
            bleed: 8.0,
            blur: 2.5,
            alpha: 0.07,
            dy: 1.0,
        },
        Spec {
            name: "card_sel",
            radius: 8.0,
            fill: (0xFF, 0xFF, 0xFF),
            border: Some((0xB9, 0xD7, 0xF0)),
            dark_fill: (0x15, 0x18, 0x23),
            dark_border: Some((0x15, 0x5E, 0x6E)),
            shadow: true,
            bleed: 8.0,
            blur: 2.5,
            alpha: 0.07,
            dy: 1.0,
        },
        Spec {
            name: "nav_hover",
            radius: 7.0,
            fill: (0xFF, 0xFF, 0xFF),
            border: Some((0xE5, 0xE6, 0xE8)),
            dark_fill: (0x15, 0x18, 0x23),
            dark_border: Some((0x23, 0x27, 0x38)),
            shadow: true,
            bleed: 8.0,
            blur: 2.5,
            alpha: 0.07,
            dy: 1.0,
        },
        // 悬浮底栏：0 10px 30px rgba(16,24,40,.10) + 1px 描边
        Spec {
            name: "bar",
            radius: 12.0,
            fill: (0xFF, 0xFF, 0xFF),
            border: Some((0xDD, 0xE1, 0xE7)),
            dark_fill: (0x15, 0x18, 0x23),
            dark_border: Some((0x2E, 0x33, 0x48)),
            shadow: true,
            bleed: 26.0,
            blur: 9.0,
            alpha: 0.10,
            dy: 5.0,
        },
        // 硬件页深色主机卡：沿用同一圆角 / 阴影，仅换底色与描边（全站同一张 Card 的深色变体）。
        Spec {
            name: "card_dark",
            radius: 8.0,
            fill: (0x10, 0x26, 0x3C),
            border: Some((0x10, 0x26, 0x3C)),
            dark_fill: (0x10, 0x26, 0x3C),
            dark_border: Some((0x1B, 0x3A, 0x56)),
            shadow: true,
            bleed: 8.0,
            blur: 2.5,
            alpha: 0.09,
            dy: 1.0,
        },
    ]
}

fn rounded_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> tiny_skia::Path {
    let k = 0.552_284_7_f32 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

fn paint(c: (u8, u8, u8), a: u8) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(Color::from_rgba8(c.0, c.1, c.2, a)),
        anti_alias: true,
        ..Default::default()
    }
}

/// 三次盒式模糊近似高斯（仅 alpha 通道）。
fn box_blur(alpha: &mut [u8], w: usize, h: usize, r: usize) {
    if r == 0 {
        return;
    }
    let mut tmp = vec![0u8; alpha.len()];
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut n) = (0u32, 0u32);
                for k in x.saturating_sub(r)..=(x + r).min(w - 1) {
                    sum += alpha[y * w + k] as u32;
                    n += 1;
                }
                tmp[y * w + x] = (sum / n) as u8;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut n) = (0u32, 0u32);
                for k in y.saturating_sub(r)..=(y + r).min(h - 1) {
                    sum += tmp[k * w + x] as u32;
                    n += 1;
                }
                alpha[y * w + x] = (sum / n) as u8;
            }
        }
    }
}

fn bake(spec: &Spec, scale: f32, dir: &str, tier: usize, dark: bool) {
    let fill = if dark { spec.dark_fill } else { spec.fill };
    let border = if dark { spec.dark_border } else { spec.border };
    // 深底上黑色阴影本来就不明显，适当加重避免卡片与背景糊成一片。
    let shadow_alpha = if dark {
        (spec.alpha * 2.4).min(0.45)
    } else {
        spec.alpha
    };

    let bleed = spec.bleed * scale;
    let corner = spec.radius * scale + bleed;
    let base = (2.0 * corner + 2.0).ceil();
    let w = base as u32;
    let h = base as u32;
    let mut pm = Pixmap::new(w, h).unwrap();

    let inner = base - bleed * 2.0;

    if spec.shadow {
        let mut mask = Pixmap::new(w, h).unwrap();
        let sp = rounded_path(
            bleed,
            bleed + spec.dy * scale,
            inner,
            inner,
            spec.radius * scale,
        );
        mask.fill_path(
            &sp,
            &paint((0, 0, 0), 255),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let mut alpha: Vec<u8> = mask.data().chunks(4).map(|p| p[3]).collect();
        box_blur(
            &mut alpha,
            w as usize,
            h as usize,
            (spec.blur * scale).round() as usize,
        );
        let data = pm.data_mut();
        for (i, a) in alpha.iter().enumerate() {
            let a = (*a as f32 * shadow_alpha) as u8;
            data[i * 4 + 3] = a; // 预乘黑：RGB = 0
        }
    }

    let path = rounded_path(bleed, bleed, inner, inner, spec.radius * scale);
    pm.fill_path(
        &path,
        &paint(fill, 255),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    if let Some(b) = border {
        pm.stroke_path(
            &path,
            &paint(b, 255),
            &Stroke {
                width: 1.0 * scale,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }

    let mut out = Vec::with_capacity(16 + (w * h * 4) as usize);
    for v in [w, h, corner.ceil() as u32, bleed.ceil() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for px in pm.data().chunks(4) {
        out.extend_from_slice(&[px[2], px[1], px[0], px[3]]); // RGBA → BGRA
    }
    let name = if dark {
        format!("{dir}/{}_{}_dark.bin", spec.name, tier)
    } else {
        format!("{dir}/{}_{}.bin", spec.name, tier)
    };
    std::fs::write(name, out).unwrap();
}

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let dir = format!("{out}/sprites");
    std::fs::create_dir_all(&dir).unwrap();
    for (tier, scale) in [1.0f32, 1.25, 1.5, 2.0].iter().enumerate() {
        for spec in specs() {
            bake(&spec, *scale, &dir, tier, false);
            bake(&spec, *scale, &dir, tier, true);
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
