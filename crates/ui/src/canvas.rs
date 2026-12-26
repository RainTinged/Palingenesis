//! CPU 光栅化画布（tiny-skia + swash）。
//! 替代 GDI 绘制：真抗锯齿圆角/路径、亚像素排版、真实合成。
//! 上屏仍用 GDI StretchDIBits（Win7 可用），保持单 exe / PE / 无 GPU 兼容。
//! 内部可变（RefCell），对外方法与旧 GDI 画布签名一致，调用方无需改动。

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapRef, Point,
    Shader, SpreadMode, Stroke, Transform,
};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Gdi::{BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::cache::BoundedCache;
use crate::text::{self, Role, TextEngine};

/// 内嵌图标的缓存键：(资产指针, 着色, 目标宽, 目标高)。
type IconKey = (usize, u32, i32, i32);
const ICON_CACHE_LIMIT: usize = 128;

thread_local! {
    /// 帧间复用的像素缓冲（避免每帧分配）。
    static POOL: RefCell<Option<Pixmap>> = const { RefCell::new(None) };
    /// 上屏用的 BGRA 缓冲。
    static BGRA: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// 单色内嵌图标：PNG 解码 + 着色后的缓存。
    static ICONS: RefCell<BoundedCache<IconKey, Rc<Pixmap>>> =
        RefCell::new(BoundedCache::new(ICON_CACHE_LIMIT));
    /// 裁剪备份缓冲复用（最多 4 份），避免每层裁剪都重新分配大 Vec。
    static CLIP_POOL: RefCell<Vec<ClipBuffers>> = const { RefCell::new(Vec::new()) };
    /// 分层窗口提交用的 DIB / 内存 DC（按尺寸复用，避免 60fps 每帧创建销毁 DIB）。
    static LAYERED: RefCell<Option<LayeredSurface>> = const { RefCell::new(None) };
}

struct LayeredSurface {
    width: i32,
    height: i32,
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.mem, self.old_bmp);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.mem);
            let _ = ReleaseDC(None, self.screen);
        }
    }
}

impl LayeredSurface {
    unsafe fn new(width: i32, height: i32) -> Option<Self> {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(screen);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = match CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) if !bits.is_null() => b,
            _ => {
                let _ = DeleteDC(mem);
                let _ = ReleaseDC(None, screen);
                return None;
            }
        };
        let old_bmp = SelectObject(mem, bmp);
        Some(Self {
            width,
            height,
            screen,
            mem,
            bmp,
            old_bmp,
            bits: bits as *mut u8,
        })
    }
}

/// COLORREF(0x00BBGGRR) → (r,g,b)
#[inline]
fn to_rgb(c: u32) -> (u8, u8, u8) {
    (
        (c & 0xFF) as u8,
        ((c >> 8) & 0xFF) as u8,
        ((c >> 16) & 0xFF) as u8,
    )
}

fn role_for(weight: i32, mono: bool) -> Role {
    if mono {
        if weight >= 600 {
            Role::MonoStrong
        } else {
            Role::Mono
        }
    } else if weight >= 650 {
        // W_TITLE = 650：和设计稿一致，不再退化成 Strong
        Role::Title
    } else if weight >= 600 {
        Role::Strong
    } else {
        Role::Body
    }
}

fn solid(c: (u8, u8, u8), a: u8) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(tiny_skia::Color::from_rgba8(c.0, c.1, c.2, a)),
        anti_alias: true,
        ..Default::default()
    }
}

fn round_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut pb = PathBuilder::new();
    if r <= 0.01 {
        pb.push_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?);
        return pb.finish();
    }
    let k = 0.552_284_7_f32 * r;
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
    pb.finish()
}

/// 一维覆盖权重：目标第 i 个像素覆盖的源像素区间及各段占比（权重和为 1）。
fn axis_weights(src: usize, dst: usize) -> Vec<Vec<(usize, f32)>> {
    let scale = src as f32 / dst as f32;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f32 * scale, (i + 1) as f32 * scale);
            let s0 = a.floor() as usize;
            let s1 = ((b.ceil() as usize).max(s0 + 1)).min(src);
            let mut out = Vec::with_capacity(s1 - s0);
            for s in s0..s1 {
                let cover = (b.min(s as f32 + 1.0) - a.max(s as f32)).max(0.0) / scale;
                if cover > 0.0 {
                    out.push((s, cover));
                }
            }
            if out.is_empty() {
                out.push((s0.min(src - 1), 1.0));
            }
            out
        })
        .collect()
}

/// 面积平均重采样（预乘 RGBA）：缩小不产生锯齿/振铃，等效于「覆盖率」抗锯齿。
fn area_resample(src: &Pixmap, dw: u32, dh: u32) -> Option<Pixmap> {
    let (sw, sh) = (src.width() as usize, src.height() as usize);
    let (dw, dh) = (dw as usize, dh as usize);
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return None;
    }
    let mut out = Pixmap::new(dw as u32, dh as u32)?;
    let sd = src.data();
    let xs = axis_weights(sw, dw);
    let ys = axis_weights(sh, dh);
    let od = out.data_mut();
    for (dy, yw) in ys.iter().enumerate() {
        for (dx, xw) in xs.iter().enumerate() {
            let mut acc = [0f32; 4];
            for &(sy, wy) in yw {
                for &(sx, wx) in xw {
                    let i = (sy * sw + sx) * 4;
                    let w = wy * wx;
                    acc[0] += sd[i] as f32 * w;
                    acc[1] += sd[i + 1] as f32 * w;
                    acc[2] += sd[i + 2] as f32 * w;
                    acc[3] += sd[i + 3] as f32 * w;
                }
            }
            let o = (dy * dw + dx) * 4;
            for c in 0..4 {
                od[o + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

pub struct Clip {
    spans: Vec<(usize, usize)>,
    backup: Vec<u8>,
}

/// `present` 会把整帧缓冲归还池，之后 Canvas 不再持有 Pixmap。
/// 用 Option 槽避免每帧创建 1×1 占位 Pixmap（旧实现 `Pixmap::new(1, 1)`）。
struct ActivePixmap(RefCell<Option<Pixmap>>);

impl ActivePixmap {
    fn new(pm: Pixmap) -> Self {
        Self(RefCell::new(Some(pm)))
    }

    fn borrow(&self) -> Ref<'_, Pixmap> {
        Ref::map(self.0.borrow(), |slot| {
            slot.as_ref().expect("Canvas 已 present，像素缓冲已归还池")
        })
    }

    fn borrow_mut(&self) -> RefMut<'_, Pixmap> {
        RefMut::map(self.0.borrow_mut(), |slot| {
            slot.as_mut().expect("Canvas 已 present，像素缓冲已归还池")
        })
    }

    fn take(&self) -> Option<Pixmap> {
        self.0.borrow_mut().take()
    }
}

#[derive(Default)]
struct ClipBuffers {
    spans: Vec<(usize, usize)>,
    backup: Vec<u8>,
}

pub struct Canvas {
    hdc: HDC,
    pm: ActivePixmap,
    width: i32,
    height: i32,
    ox: Cell<i32>,
    oy: Cell<i32>,
    tier: usize,
    dpi: u32,
    dark: Cell<bool>,
    text: Rc<TextEngine>,
}

impl Canvas {
    pub unsafe fn begin(hdc: HDC, w: i32, h: i32, dpi: u32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        // 复用上一帧的像素缓冲（尺寸变化才重新分配）。不在这里清零：
        // 所有调用方都会先用不透明背景铺满整帧，重复 memset 一整屏纯属浪费。
        let pm = POOL.with(|p| {
            let mut p = p.borrow_mut();
            match p.take() {
                Some(pm) if pm.width() == w as u32 && pm.height() == h as u32 => pm,
                _ => Pixmap::new(w as u32, h as u32).unwrap(),
            }
        });
        Self {
            hdc,
            pm: ActivePixmap::new(pm),
            width: w,
            height: h,
            ox: Cell::new(0),
            oy: Cell::new(0),
            tier: crate::sprites::tier_for(dpi),
            dpi,
            dark: Cell::new(false),
            text: text::engine(),
        }
    }

    /// 切换九宫格精灵的浅色 / 深色变体（由主题的 `is_dark` 决定）。
    pub fn set_dark_theme(&self, dark: bool) {
        self.dark.set(dark);
    }

    #[inline]
    fn rect_f(&self, rc: &RECT) -> (f32, f32, f32, f32) {
        (
            (rc.left + self.ox.get()) as f32,
            (rc.top + self.oy.get()) as f32,
            (rc.right - rc.left) as f32,
            (rc.bottom - rc.top) as f32,
        )
    }

    pub fn clear(&self, color: u32) {
        let (r, g, b) = to_rgb(color);
        let mut pm = self.pm.borrow_mut();
        for px in pm.data_mut().chunks_mut(4) {
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
    }

    /// 半透明覆盖（模态遮罩）：把颜色按 alpha 混到已有像素上。
    pub fn fill_alpha(&self, rc: &RECT, color: u32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let (x, y, w, h) = self.rect_f(rc);
        let (r, g, b) = to_rgb(color);
        let a = alpha as u32;
        let inv = 255 - a;
        let mut pm = self.pm.borrow_mut();
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let x0 = (x as i32).max(0);
        let y0 = (y as i32).max(0);
        let x1 = ((x + w) as i32).min(pw);
        let y1 = ((y + h) as i32).min(ph);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let data = pm.data_mut();
        for py in y0..y1 {
            let row = (py * pw) as usize * 4;
            for pxx in x0..x1 {
                let i = row + pxx as usize * 4;
                data[i] = ((r as u32 * a + data[i] as u32 * inv) / 255) as u8;
                data[i + 1] = ((g as u32 * a + data[i + 1] as u32 * inv) / 255) as u8;
                data[i + 2] = ((b as u32 * a + data[i + 2] as u32 * inv) / 255) as u8;
            }
        }
    }

    pub fn fill(&self, rc: &RECT, color: u32) {
        let (x, y, w, h) = self.rect_f(rc);
        let (r, g, b) = to_rgb(color);
        let mut pm = self.pm.borrow_mut();
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let x0 = (x as i32).max(0);
        let y0 = (y as i32).max(0);
        let x1 = ((x + w) as i32).min(pw);
        let y1 = ((y + h) as i32).min(ph);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let data = pm.data_mut();
        for py in y0..y1 {
            let row = (py * pw) as usize * 4;
            for pxx in x0..x1 {
                let i = row + pxx as usize * 4;
                data[i] = r;
                data[i + 1] = g;
                data[i + 2] = b;
                data[i + 3] = 255;
            }
        }
    }

    pub fn round_rect(&self, rc: &RECT, fill: u32, border: u32, radius: i32) {
        let (x, y, w, h) = self.rect_f(rc);
        let rr = radius as f32;
        let mut pm = self.pm.borrow_mut();
        // 描边走与填充同一条路径：同心圆弧，避免拐角出现白缝。
        let Some(path) = round_path(x, y, w, h, rr) else {
            return;
        };
        pm.fill_path(
            &path,
            &solid(to_rgb(fill), 255),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        if border != fill {
            let stroke = Stroke {
                width: 1.0,
                ..Default::default()
            };
            pm.stroke_path(
                &path,
                &solid(to_rgb(border), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    /// 圆角矩形半透明叠色（硬件页渐变卡、强调底与过渡层用）。
    pub fn round_rect_alpha(&self, rc: &RECT, color: u32, radius: i32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let (x, y, w, h) = self.rect_f(rc);
        if let Some(path) = round_path(x, y, w, h, radius as f32) {
            self.pm.borrow_mut().fill_path(
                &path,
                &solid(to_rgb(color), alpha),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// 圆角矩形的线性渐变填充。`from` / `to` 为相对 rc 宽高的 0..1 坐标。
    pub fn round_rect_gradient(
        &self,
        rc: &RECT,
        radius: i32,
        c1: u32,
        c2: u32,
        from: (f32, f32),
        to: (f32, f32),
    ) {
        let (x, y, w, h) = self.rect_f(rc);
        let (r1, g1, b1) = to_rgb(c1);
        let (r2, g2, b2) = to_rgb(c2);
        let stops = vec![
            GradientStop::new(0.0, Color::from_rgba8(r1, g1, b1, 255)),
            GradientStop::new(1.0, Color::from_rgba8(r2, g2, b2, 255)),
        ];
        let Some(shader) = LinearGradient::new(
            Point::from_xy(x + w * from.0, y + h * from.1),
            Point::from_xy(x + w * to.0, y + h * to.1),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) else {
            return;
        };
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        if let Some(path) = round_path(x, y, w, h, radius as f32) {
            self.pm.borrow_mut().fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// 在圆角矩形内画一条带柔和两端的高光带（扫描动效）。
    /// `center_x` 相对 rc 左边，`band_w` 为整条渐变带宽度；仅在扫描期间调用。
    pub fn round_rect_sheen(
        &self,
        rc: &RECT,
        radius: i32,
        center_x: f32,
        band_w: f32,
        color: u32,
        alpha: u8,
    ) {
        if alpha == 0 || band_w <= 1.0 {
            return;
        }
        let (x, y, w, h) = self.rect_f(rc);
        // 直接让圆角路径作为渐变填充的裁剪形状：渐变带以外两端的 stop
        // alpha=0，因此不再需要一张整帧 Mask（旧实现每帧分配 W×H 字节）。
        let Some(path) = round_path(x, y, w, h, radius as f32) else {
            return;
        };
        let (r, g, b) = to_rgb(color);
        let stop = |a: u8| Color::from_rgba8(r, g, b, a);
        let stops = vec![
            GradientStop::new(0.0, stop(0)),
            GradientStop::new(0.34, stop(alpha / 3)),
            GradientStop::new(0.5, stop(alpha)),
            GradientStop::new(0.66, stop(alpha / 3)),
            GradientStop::new(1.0, stop(0)),
        ];
        let bx = x + center_x - band_w / 2.0;
        let Some(shader) = LinearGradient::new(
            Point::from_xy(bx, y),
            Point::from_xy(bx + band_w, y),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) else {
            return;
        };
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        self.pm.borrow_mut().fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// 圆环 / 圆弧（内容坐标，自动叠加滚动原点）。0° 在正上方，顺时针增加。
    /// 用于硬件页的内存占用环；抗锯齿由 tiny-skia 完成。
    pub fn arc(
        &self,
        cx: i32,
        cy: i32,
        r: i32,
        width: f32,
        start_deg: f32,
        sweep_deg: f32,
        color: u32,
        alpha: u8,
    ) {
        if r <= 0 || width <= 0.0 || alpha == 0 || sweep_deg.abs() < 0.05 {
            return;
        }
        let (ax, ay) = ((cx + self.ox.get()) as f32, (cy + self.oy.get()) as f32);
        let rr = r as f32;
        let mut pb = PathBuilder::new();
        let full = sweep_deg.abs() >= 359.9;
        if full {
            if let Some(circle) = tiny_skia::PathBuilder::from_circle(ax, ay, rr) {
                let stroke = Stroke {
                    width,
                    ..Default::default()
                };
                self.pm.borrow_mut().stroke_path(
                    &circle,
                    &solid(to_rgb(color), alpha),
                    &stroke,
                    Transform::identity(),
                    None,
                );
            }
            return;
        }
        let n = ((sweep_deg.abs() / 3.0).ceil() as usize).max(4);
        for i in 0..=n {
            let deg = start_deg + sweep_deg * i as f32 / n as f32;
            let rad = (deg - 90.0).to_radians();
            let px = ax + rr * rad.cos();
            let py = ay + rr * rad.sin();
            if i == 0 {
                pb.move_to(px, py);
            } else {
                pb.line_to(px, py);
            }
        }
        if let Some(path) = pb.finish() {
            let stroke = Stroke {
                width,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &path,
                &solid(to_rgb(color), alpha),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    /// 焦点环：2px 描边 + 2px 间隙，半径随控件（CONTROL-SPEC 全局规则）。
    pub fn focus_ring(&self, rc: &RECT, radius: i32, color: u32) {
        let (x, y, w, h) = self.rect_f(rc);
        // 间隙 2px + 描边外半宽 1px。
        let pad = 3.0;
        let rr = radius as f32 + pad;
        let mut pm = self.pm.borrow_mut();
        if let Some(path) = round_path(x - pad, y - pad, w + pad * 2.0, h + pad * 2.0, rr) {
            let stroke = Stroke {
                width: 2.0,
                ..Default::default()
            };
            pm.stroke_path(
                &path,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: u32, w: i32) {
        let (ox, oy) = (self.ox.get(), self.oy.get());
        let mut pb = PathBuilder::new();
        pb.move_to((x1 + ox) as f32 + 0.5, (y1 + oy) as f32 + 0.5);
        pb.line_to((x2 + ox) as f32 + 0.5, (y2 + oy) as f32 + 0.5);
        if let Some(p) = pb.finish() {
            let stroke = Stroke {
                width: w as f32,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &p,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn polyline(&self, pts: &[(i32, i32)], color: u32, w: i32) {
        let (ox, oy) = (self.ox.get(), self.oy.get());
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            let (fx, fy) = ((x + ox) as f32 + 0.5, (y + oy) as f32 + 0.5);
            if i == 0 {
                pb.move_to(fx, fy);
            } else {
                pb.line_to(fx, fy);
            }
        }
        if let Some(p) = pb.finish() {
            let stroke = Stroke {
                width: w as f32,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &p,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    /// 仅描边（不填充）。路径内缩半个描边宽，与 CSS border-box 对齐。
    pub fn round_stroke(&self, rc: &RECT, color: u32, radius: i32, width: i32) {
        let (x, y, w, h) = self.rect_f(rc);
        let half = width as f32 / 2.0;
        let mut pm = self.pm.borrow_mut();
        if let Some(path) = round_path(
            x + half,
            y + half,
            w - width as f32,
            h - width as f32,
            (radius as f32 - half).max(0.0),
        ) {
            let stroke = Stroke {
                width: width as f32,
                ..Default::default()
            };
            pm.stroke_path(
                &path,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    /// 以获得指定行盒高度对应的顶部 y（用于块内垂直居中）。
    pub fn vcenter_y(&self, top: i32, box_h: i32, size: i32, weight: i32, mono: bool) -> i32 {
        let role = role_for(weight, mono);
        let cy = self.text.line_height(size as f32, role).ceil() as i32;
        top + (box_h - cy) / 2
    }

    /// 以基线定位绘制（同一行混排不同字体/字号时保证基线一致）。
    pub fn text_baseline(
        &self,
        x: i32,
        baseline: i32,
        s: &str,
        color: u32,
        size: i32,
        weight: i32,
        mono: bool,
    ) {
        let role = role_for(weight, mono);
        let off = self.text.baseline_offset(size as f32, role);
        let y = baseline - off.round() as i32;
        if mono {
            self.mono_text(x, y, s, color, size, weight);
        } else {
            self.text(x, y, s, color, size, weight);
        }
    }

    /// 基线定位 + 右侧省略（表格单元格用）。
    pub fn text_baseline_ellipsis(
        &self,
        rc: &RECT,
        baseline: i32,
        s: &str,
        color: u32,
        size: i32,
        weight: i32,
        mono: bool,
    ) {
        let role = role_for(weight, mono);
        let off = self.text.baseline_offset(size as f32, role);
        let y = baseline - off.round() as i32;
        let h = self.text.line_height(size as f32, role).ceil() as i32;
        let r = RECT {
            left: rc.left,
            top: y,
            right: rc.right,
            bottom: y + h,
        };
        self.text_ellipsis(&r, s, color, size, weight, mono);
    }

    /// 单行的基线位置（行盒顶 + 半行距 + ascent）。
    pub fn baseline_of(&self, y: i32, size: i32, weight: i32) -> i32 {
        self.baseline_for(y, size, weight, false)
    }

    /// 等宽字体的基线位置；等宽/比例字体 ascent 不同，不能共用 `baseline_of`。
    pub fn baseline_of_mono(&self, y: i32, size: i32, weight: i32) -> i32 {
        self.baseline_for(y, size, weight, true)
    }

    fn baseline_for(&self, y: i32, size: i32, weight: i32, mono: bool) -> i32 {
        y + self
            .text
            .baseline_offset(size as f32, role_for(weight, mono))
            .round() as i32
    }

    /// —— 亚像素绘制（图标用；坐标为设备像素，不再加滚动原点）——
    pub fn line_f(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: u32, w: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(x1, y1);
        pb.line_to(x2, y2);
        if let Some(p) = pb.finish() {
            let stroke = Stroke {
                width: w,
                line_cap: tiny_skia::LineCap::Round,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &p,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn polyline_f(&self, pts: &[(f32, f32)], color: u32, w: f32) {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 {
                pb.move_to(*x, *y);
            } else {
                pb.line_to(*x, *y);
            }
        }
        if let Some(p) = pb.finish() {
            let stroke = Stroke {
                width: w,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &p,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn round_stroke_f(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, lw: f32) {
        if let Some(path) = round_path(x, y, w, h, r) {
            let stroke = Stroke {
                width: lw,
                ..Default::default()
            };
            self.pm.borrow_mut().stroke_path(
                &path,
                &solid(to_rgb(color), 255),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }

    pub fn dot_f(&self, cx: f32, cy: f32, d: f32, color: u32) {
        let half = d / 2.0;
        if let Some(path) = round_path(cx - half, cy - half, d, d, half) {
            self.pm.borrow_mut().fill_path(
                &path,
                &solid(to_rgb(color), 255),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// 任意路径描边（图标用；坐标为设备像素）。
    pub fn stroke_path_f(&self, path: &tiny_skia::Path, color: u32, w: f32) {
        let stroke = Stroke {
            width: w,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        self.pm.borrow_mut().stroke_path(
            path,
            &solid(to_rgb(color), 255),
            &stroke,
            Transform::identity(),
            None,
        );
    }

    /// 内嵌单色图标（透明底 PNG）：整张图按 `color` 着色后缩放到 `rc`。
    ///
    /// 缩小走**面积平均**（每个目标像素按源覆盖面积加权），而不是采样器插值：
    /// 256px 资产画到 16/26px 是 10:1 的极端缩小，4 抽头的双三次在这种比例下
    /// 会退化成近似最近邻，边缘变成硬切换（实测 255→32 中间没有过渡）。
    /// 面积平均先重采样到精确目标尺寸，再 1:1 合成，边缘是真正的覆盖率灰度。
    /// 结果按 (资产, 颜色, 宽高) 缓存，只在首次绘制时算一次。
    pub fn icon_png(&self, png: &'static [u8], rc: &RECT, color: u32) {
        let (x, y, w, h) = self.rect_f(rc);
        let (dw, dh) = (w.round() as u32, h.round() as u32);
        if dw == 0 || dh == 0 {
            return;
        }
        let key: IconKey = (png.as_ptr() as usize, color, dw as i32, dh as i32);
        let cached = ICONS.with(|cache| {
            let hit = cache.borrow().get(&key).cloned();
            if let Some(hit) = hit {
                return Some(hit);
            }
            let src = Pixmap::decode_png(png).ok()?;
            let (r, g, b) = to_rgb(color);
            let mut tinted = Pixmap::new(src.width(), src.height())?;
            for (s, d) in src.data().chunks(4).zip(tinted.data_mut().chunks_mut(4)) {
                let a = s[3] as u32;
                // Pixmap 是预乘 RGBA：着色时 RGB 直接乘 alpha。
                d[0] = (r as u32 * a / 255) as u8;
                d[1] = (g as u32 * a / 255) as u8;
                d[2] = (b as u32 * a / 255) as u8;
                d[3] = a as u8;
            }
            let out = Rc::new(area_resample(&tinted, dw, dh)?);
            cache.borrow_mut().insert(key, out.clone());
            Some(out)
        });
        let Some(img) = cached else { return };
        let Some(pref) = PixmapRef::from_bytes(img.data(), img.width(), img.height()) else {
            return;
        };
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Nearest,
            ..Default::default()
        };
        // 已重采样到目标像素尺寸，这里只做整数平移的 1:1 合成。
        let ts = Transform::from_translate(x.round(), y.round());
        self.pm
            .borrow_mut()
            .draw_pixmap(0, 0, pref, &paint, ts, None);
    }

    /// 内嵌彩色图标（透明底 PNG）：保留原色与 alpha，按目标尺寸面积平均缩小后合成。
    /// 复用 `icon_png` 的缓存与 1:1 合成路径。
    pub fn image_png(&self, png: &'static [u8], rc: &RECT) {
        let (x, y, w, h) = self.rect_f(rc);
        let (dw, dh) = (w.round() as u32, h.round() as u32);
        if dw == 0 || dh == 0 {
            return;
        }
        let key: IconKey = (png.as_ptr() as usize, u32::MAX, dw as i32, dh as i32);
        let cached = ICONS.with(|cache| {
            let hit = cache.borrow().get(&key).cloned();
            if let Some(hit) = hit {
                return Some(hit);
            }
            let src = Pixmap::decode_png(png).ok()?;
            let out = Rc::new(area_resample(&src, dw, dh)?);
            cache.borrow_mut().insert(key, out.clone());
            Some(out)
        });
        let Some(img) = cached else { return };
        let Some(pref) = PixmapRef::from_bytes(img.data(), img.width(), img.height()) else {
            return;
        };
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Nearest,
            ..Default::default()
        };
        let ts = Transform::from_translate(x.round(), y.round());
        self.pm
            .borrow_mut()
            .draw_pixmap(0, 0, pref, &paint, ts, None);
    }

    /// 字形墨迹度量：(ascent, descent)，单位像素，不含半行距。
    pub fn ink_metrics(&self, size: i32, weight: i32) -> (f32, f32) {
        let role = role_for(weight, false);
        let (asc, total) = self.text.ink_metrics(size as f32, role);
        (asc, total - asc)
    }

    pub fn sprite(&self, id: crate::sprites::SpriteId, rc: &RECT) {
        let (x, y, w, h) = self.rect_f(rc);
        let rc2 = RECT {
            left: x as i32,
            top: y as i32,
            right: (x + w) as i32,
            bottom: (y + h) as i32,
        };
        crate::sprites::draw(
            &mut self.pm.borrow_mut(),
            id,
            self.tier,
            self.dpi,
            &rc2,
            self.dark.get(),
        );
    }

    pub fn set_origin(&self, x: i32, y: i32) -> POINT {
        let old = POINT {
            x: self.ox.get(),
            y: self.oy.get(),
        };
        self.ox.set(x);
        self.oy.set(y);
        old
    }

    /// 当前滚动/内容原点。`_f` 系列按设备像素绘制（不叠加原点），
    /// 内容坐标调用者需自行加上它；`arc` 等常规图元会自动叠加。
    pub fn origin(&self) -> (i32, i32) {
        (self.ox.get(), self.oy.get())
    }

    pub fn clip(&self, rc: &RECT) -> Clip {
        let (x, y, w, h) = self.rect_f(rc);
        let pm = self.pm.borrow();
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let x0 = (x as i32).clamp(0, pw);
        let x1 = ((x + w) as i32).clamp(0, pw);
        let y0 = (y as i32).clamp(0, ph);
        let y1 = ((y + h) as i32).clamp(0, ph);
        let mut buf = CLIP_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        buf.spans.clear();
        buf.backup.clear();
        let ClipBuffers {
            spans,
            backup: data,
        } = &mut buf;
        let src = pm.data();
        let row_bytes = pw as usize * 4;
        let mut save = |start: usize, len: usize| {
            if len == 0 {
                return;
            }
            spans.push((start, len));
            data.extend_from_slice(&src[start..start + len]);
        };
        for py in 0..ph {
            let row = py as usize * row_bytes;
            if py < y0 || py >= y1 || x1 <= x0 {
                save(row, row_bytes);
                continue;
            }
            let lx0 = x0 as usize * 4;
            let lx1 = x1 as usize * 4;
            save(row, lx0);
            save(row + lx1, row_bytes - lx1);
        }
        Clip {
            spans: buf.spans,
            backup: buf.backup,
        }
    }

    pub fn restore_clip(&self, clip: Clip) {
        let mut pm = self.pm.borrow_mut();
        let data = pm.data_mut();
        let Clip { spans, backup } = clip;
        let mut off = 0usize;
        for &(start, len) in &spans {
            data[start..start + len].copy_from_slice(&backup[off..off + len]);
            off += len;
        }
        drop(pm);
        // 缓冲还给线程本地池；最多留 4 份，避免长期保留过多内存。
        CLIP_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < 4 {
                pool.push(ClipBuffers { spans, backup });
            }
        });
    }

    // ---- 文本 ----

    fn measure_role(&self, s: &str, size: i32, weight: i32, mono: bool) -> SIZE {
        let role = role_for(weight, mono);
        SIZE {
            cx: self.text.measure(s, size as f32, role).ceil() as i32,
            cy: self.text.line_height(size as f32, role).ceil() as i32,
        }
    }

    pub fn measure(&self, s: &str, size: i32, weight: i32) -> SIZE {
        self.measure_role(s, size, weight, false)
    }

    pub fn measure_mono(&self, s: &str, size: i32, weight: i32) -> SIZE {
        self.measure_role(s, size, weight, true)
    }

    fn draw_text(&self, x: i32, y: i32, s: &str, color: u32, size: i32, weight: i32, mono: bool) {
        let mut pm = self.pm.borrow_mut();
        self.text.draw(
            &mut pm,
            (x + self.ox.get()) as f32,
            (y + self.oy.get()) as f32,
            s,
            to_rgb(color),
            size as f32,
            role_for(weight, mono),
        );
    }

    pub fn text(&self, x: i32, y: i32, s: &str, color: u32, size: i32, weight: i32) {
        self.draw_text(x, y, s, color, size, weight, false);
    }

    pub fn mono_text(&self, x: i32, y: i32, s: &str, color: u32, size: i32, weight: i32) {
        self.draw_text(x, y, s, color, size, weight, true);
    }

    pub fn text_center(&self, rc: &RECT, s: &str, color: u32, size: i32, weight: i32) {
        let maxw = rc.right - rc.left;
        if maxw <= 0 || rc.bottom <= rc.top {
            return;
        }
        // 旧实现超过可用宽度时直接 return（静默不画，按钮/徽标文字凭空消失）。
        // 现在先按同一规则省略，再在可见宽度内居中。
        let fitted = self.ellipsize_to(s, size, weight, false, maxw);
        if fitted.is_empty() {
            return;
        }
        let sz = self.measure_role(&fitted, size, weight, false);
        let x = rc.left + (maxw - sz.cx).max(0) / 2;
        let y = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
        self.text(x, y, &fitted, color, size, weight);
    }

    pub fn text_right(
        &self,
        right: i32,
        y: i32,
        s: &str,
        color: u32,
        size: i32,
        weight: i32,
        mono: bool,
    ) {
        let sz = if mono {
            self.measure_mono(s, size, weight)
        } else {
            self.measure(s, size, weight)
        };
        if mono {
            self.mono_text(right - sz.cx, y, s, color, size, weight);
        } else {
            self.text(right - sz.cx, y, s, color, size, weight);
        }
    }

    pub fn text_ellipsis(
        &self,
        rc: &RECT,
        s: &str,
        color: u32,
        size: i32,
        weight: i32,
        mono: bool,
    ) {
        let maxw = rc.right - rc.left;
        // 零/负宽度、或连省略号都放不下的极窄区域直接不画；旧实现仍会画出「…」并越界。
        if maxw <= 0 || rc.bottom <= rc.top {
            return;
        }
        let fitted = self.ellipsize_to(s, size, weight, mono, maxw);
        if fitted.is_empty() {
            return;
        }
        let sz = self.measure_role(&fitted, size, weight, mono);
        let y = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
        self.draw_text(rc.left, y, &fitted, color, size, weight, mono);
    }

    /// 单行按可用宽度省略：整串放得下原样返回；否则保留尽量多的前缀再加 `…`。
    /// 返回的字符串用同一 `TextEngine::measure` 口径保证 `.ceil() <= maxw`。
    /// 极窄到连省略号都放不下时返回空串（调用方不绘制）。
    fn ellipsize_to(&self, s: &str, size: i32, weight: i32, mono: bool, maxw: i32) -> String {
        if maxw <= 0 {
            return String::new();
        }
        let role = role_for(weight, mono);
        let px = size as f32;
        if self.text.measure(s, px, role).ceil() as i32 <= maxw {
            return s.to_string();
        }
        // 按字符增量测量：旧实现对每个前缀 clone 后再整段重测，长路径会 O(n²)。
        // Canvas::measure 与 TextEngine::measure 都是逐字 advance 的线性加法，
        // 所以累计到与省略号刚好超宽的前缀与整串重测结果一致。
        let ell = "…";
        let ell_w = self.text.measure(ell, px, role);
        if ell_w.ceil() as i32 > maxw {
            return String::new();
        }
        let mut out = String::with_capacity(s.len());
        let mut used = 0.0f32;
        for ch in s.chars() {
            let mut small = [0u8; 4];
            let ch_s = ch.encode_utf8(&mut small);
            let cw = self.text.measure(ch_s, px, role);
            if (used + cw + ell_w).ceil() as i32 > maxw {
                break;
            }
            out.push(ch);
            used += cw;
        }
        out.push_str(ell);
        out
    }

    /// 清空为全透明（分层窗口按逐像素 alpha 合成时，窗口外缘 / 圆角外必须保持 alpha=0）。
    pub fn clear_transparent(&self) {
        self.pm.borrow_mut().data_mut().fill(0);
    }

    /// 把当前帧以预乘 BGRA 通过 `UpdateLayeredWindow` 提交给分层窗口，保留逐像素 alpha。
    ///
    /// 用于通知条等无边框浮层：不能用 `SetWindowRgn` 的 1-bit 区域裁剪（圆角会出现锯齿），
    /// 而应让窗口本身带 `WS_EX_LAYERED`，由系统按像素 alpha 与桌面合成。
    pub unsafe fn present_layered(&self, hwnd: HWND) -> bool {
        let Some(old) = self.pm.take() else { return false };
        let w = self.width;
        let h = self.height;
        let src = old.data();
        let mut updated = false;
        LAYERED.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_none_or(|s| s.width != w || s.height != h) {
                *slot = None;
                *slot = LayeredSurface::new(w, h);
            }
            let Some(surface) = slot.as_mut() else { return };
            let dst = std::slice::from_raw_parts_mut(surface.bits, (w * h * 4) as usize);
            let src_px = src.as_chunks::<4>().0;
            let dst_px = dst.as_chunks_mut::<4>().0;
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                // tiny-skia Pixmap 是预乘 RGBA；分层窗口 DIB 要预乘 BGRA。
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
            let size = SIZE { cx: w, cy: h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            updated = UpdateLayeredWindow(
                hwnd,
                surface.screen,
                None,
                Some(&size),
                surface.mem,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok();
        });
        if old.width() == w as u32 && old.height() == h as u32 {
            POOL.with(|p| *p.borrow_mut() = Some(old));
        }
        updated
    }

    /// 整帧上屏（BGRA DIB），随后把像素缓冲归还池中复用。
    pub fn present(&self) {
        // 直接取出整帧缓冲（槽位变为 None），省掉旧实现每帧 `Pixmap::new(1, 1)` 占位分配。
        let Some(old) = self.pm.take() else { return };
        let bgra_len = (self.width * self.height * 4) as usize;
        BGRA.with(|b| {
            let mut b = b.borrow_mut();
            if b.len() != bgra_len {
                *b = vec![0u8; bgra_len];
            }
            {
                let src = old.data();
                for i in 0..(self.width * self.height) as usize {
                    let s = i * 4;
                    b[s] = src[s + 2];
                    b[s + 1] = src[s + 1];
                    b[s + 2] = src[s];
                    b[s + 3] = 255;
                }
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width,
                    biHeight: -self.height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0,
                    ..Default::default()
                },
                ..Default::default()
            };
            unsafe {
                let _ = StretchDIBits(
                    self.hdc,
                    0,
                    0,
                    self.width,
                    self.height,
                    0,
                    0,
                    self.width,
                    self.height,
                    Some(b.as_ptr() as *const std::ffi::c_void),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        });
        // 归还像素缓冲供下一帧复用。
        if old.width() == self.width as u32 && old.height() == self.height as u32 {
            POOL.with(|p| *p.borrow_mut() = Some(old));
        }
    }

    /// 单测用：拷贝当前帧 RGBA（不做上屏/不归还缓冲池）。
    #[cfg(test)]
    pub(crate) fn test_rgba(&self) -> Vec<u8> {
        self.pm.borrow().data().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    fn rgba(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let pm = c.pm.borrow();
        let i = ((y as u32 * pm.width() + x as u32) * 4) as usize;
        [
            pm.data()[i],
            pm.data()[i + 1],
            pm.data()[i + 2],
            pm.data()[i + 3],
        ]
    }

    #[test]
    fn clip_limits_drawing_and_restores_outside_pixels() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 12, 12, 96);
            let full = rc(0, 0, 12, 12);
            c.fill(&full, 0xFFFFFF);
            let outer = c.clip(&rc(2, 2, 10, 10));
            c.fill(&full, 0x000000);
            assert_eq!(rgba(&c, 2, 2), [0, 0, 0, 255]);

            let inner = c.clip(&rc(4, 4, 8, 8));
            c.fill(&full, 0xFF0000);
            c.restore_clip(inner);
            // 内层裁剪内保留刚画的蓝；内层外回到内层裁剪前（外层里的黑）。
            assert_eq!(rgba(&c, 4, 4), [0, 0, 255, 255]);
            assert_eq!(rgba(&c, 3, 3), [0, 0, 0, 255]);
            assert_eq!(rgba(&c, 8, 8), [0, 0, 0, 255]);
            // 内层恢复只回到内层裁剪前的状态，此时外层还没恢复。
            assert_eq!(rgba(&c, 0, 0), [0, 0, 0, 255]);

            c.restore_clip(outer);
            assert_eq!(rgba(&c, 0, 0), [255, 255, 255, 255]);
            assert_eq!(rgba(&c, 2, 2), [0, 0, 0, 255]);
            assert_eq!(rgba(&c, 4, 4), [0, 0, 255, 255]);
            assert_eq!(rgba(&c, 10, 10), [255, 255, 255, 255]);
        }
    }

    #[test]
    fn clip_handles_outside_and_full_frame_rects() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 8, 8, 96);
            let full = rc(0, 0, 8, 8);
            c.fill(&full, 0xFFFFFF);
            // 完全在画布外的裁剪等同于禁止绘制，结束后应原样恢复。
            let off = c.clip(&rc(20, 20, 30, 30));
            c.fill(&full, 0x000000);
            c.restore_clip(off);
            assert_eq!(rgba(&c, 0, 0), [255, 255, 255, 255]);
            assert_eq!(rgba(&c, 7, 7), [255, 255, 255, 255]);
            // 覆盖整帧的裁剪不产生任何备份跨度。
            let all = c.clip(&full);
            c.fill(&full, 0x000000);
            c.restore_clip(all);
            assert_eq!(rgba(&c, 0, 0), [0, 0, 0, 255]);
        }
    }

    fn non_white(c: &Canvas) -> usize {
        c.test_rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] != 255 || p[1] != 255 || p[2] != 255)
            .count()
    }

    #[test]
    fn ellipsis_respects_width_boundaries_and_never_draws_outside() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 96, 28, 96);
            let long = "超长路径 C:\\Users\\Administrator\\Downloads\\very-long-file-name.iso";
            let fitted = c.ellipsize_to(long, 14, 400, false, 80);
            assert!(fitted.ends_with('…'));
            assert!(fitted.chars().count() < long.chars().count());
            assert!(
                c.measure(&fitted, 14, 400).cx <= 80,
                "省略后的文本必须放得下"
            );

            // 恰好放得下：不追加省略号。
            let exact = c.measure("abc", 14, 400).cx;
            assert_eq!(c.ellipsize_to("abc", 14, 400, false, exact), "abc");
            // 零/负宽度：空串。
            assert!(c.ellipsize_to("abc", 14, 400, false, 0).is_empty());
            assert!(c.ellipsize_to("abc", 14, 400, false, -5).is_empty());
            // 连省略号都放不下：返回空串，text_ellipsis 不得硬画一个越界的「…」。
            assert!(c.ellipsize_to("abc", 14, 400, false, 1).is_empty());

            c.fill(&rc(0, 0, 96, 28), 0xFFFFFF);
            c.text_ellipsis(&rc(0, 2, 1, 24), long, 0, 14, 400, false);
            c.text_ellipsis(&rc(10, 2, 10, 24), long, 0, 14, 400, false);
            c.text_ellipsis(&rc(40, 2, 0, 24), long, 0, 14, 400, false);
            c.text_ellipsis(&rc(40, 2, -10, 24), long, 0, 14, 400, false);
            // 极窄 rect 内不画；两个 rect 的像素不能溢到各自右边界之外。
            assert_eq!(non_white(&c), 0, "放不下的省略号不应被画出");

            c.text_ellipsis(&rc(0, 2, 80, 24), long, 0, 14, 400, false);
            let data = c.test_rgba();
            let mut inside = 0;
            for y in 0..28usize {
                for x in 0..96usize {
                    let i = (y * 96 + x) * 4;
                    let ink = data[i] != 255 || data[i + 1] != 255 || data[i + 2] != 255;
                    if x < 80 {
                        inside += ink as usize;
                    } else {
                        assert!(!ink, "{x},{y} 超出 rect.right 仍被绘制");
                    }
                }
            }
            assert!(inside > 0, "能放下省略号时应画出省略后的文本");
        }
    }

    #[test]
    fn text_center_ellipsizes_instead_of_silently_dropping() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 100, 28, 96);
            let long = "一个很长的居中徽标文字，放不下时应省略而不是消失";
            let fitted = c.ellipsize_to(long, 14, 600, false, 80);
            assert!(fitted.ends_with('…'), "超宽居中文本应先省略而非返回空");
            assert!(c.measure(&fitted, 14, 600).cx <= 80);

            // 有可用字体时确认确实落墨，且不越过 rect 边界。
            c.fill(&rc(0, 0, 100, 28), 0xFFFFFF);
            c.text(0, 0, "汉", 0, 14, 400);
            let has_font = non_white(&c) > 0;
            c.fill(&rc(0, 0, 100, 28), 0xFFFFFF);
            c.text_center(&rc(10, 2, 90, 26), long, 0, 14, 600);
            let data = c.test_rgba();
            let mut inside = 0;
            let mut outside = 0;
            for y in 0..28usize {
                for x in 0..100usize {
                    let i = (y * 100 + x) * 4;
                    let ink = data[i] != 255 || data[i + 1] != 255 || data[i + 2] != 255;
                    if (10..90).contains(&x) && (2..26).contains(&y) {
                        inside += ink as usize;
                    } else {
                        outside += ink as usize;
                    }
                }
            }
            assert_eq!(outside, 0, "省略后的居中文字不能越出 rect");
            if has_font {
                assert!(inside > 0, "超宽居中文字不能再被静默丢弃");
            }
            // 零宽/空 rect 不 panic、不落墨。
            c.fill(&rc(0, 0, 100, 28), 0xFFFFFF);
            c.text_center(&rc(10, 2, 10, 26), long, 0, 14, 600);
            c.text_center(&rc(10, 2, 20, 2), long, 0, 14, 600);
            assert_eq!(non_white(&c), 0);
        }
    }

    #[test]
    fn sheen_is_clipped_to_rounded_rect_and_band() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 64, 40, 96);
            c.fill(&rc(0, 0, 64, 40), 0xFFFFFF);
            c.round_rect_sheen(&rc(4, 4, 60, 36), 8, 28.0, 20.0, 0x000000, 200);

            assert_eq!(rgba(&c, 0, 0), [255, 255, 255, 255]);
            assert_eq!(rgba(&c, 63, 39), [255, 255, 255, 255]);
            assert_eq!(rgba(&c, 4, 4), [255, 255, 255, 255], "圆角外必须保持底色");
            assert_eq!(
                rgba(&c, 4, 20),
                [255, 255, 255, 255],
                "渐变带外 alpha=0，不应铺满整矩形"
            );
            let center = rgba(&c, 32, 20);
            assert!(center[0] < 200, "sheen 中心应明显提亮/压暗底色: {center:?}");
        }
    }

    #[test]
    fn transparent_clear_and_round_rect_keep_antialiased_alpha_edges() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 40, 40, 96);
            c.clear_transparent();
            c.round_rect(&rc(0, 0, 40, 40), 0xF1F4F8, 0xF1F4F8, 12);
            c.round_stroke_f(0.5, 0.5, 39.0, 39.0, 11.5, 0xD8DEE6, 1.0);
            let data = c.test_rgba();
            assert_eq!(rgba(&c, 0, 0)[3], 0, "圆角外必须透明");
            assert_eq!(rgba(&c, 39, 0)[3], 0, "圆角外必须透明");
            assert_eq!(rgba(&c, 20, 20)[3], 255, "卡片内部必须不透明");
            let partial = data
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0 && p[3] < 255)
                .count();
            assert!(partial > 0, "圆角/描边边缘必须产生半透明抗锯齿像素");
        }
    }

    #[test]
    fn present_recycles_frame_buffer_without_placeholder() {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 16, 12, 96);
            let ptr = c.pm.borrow().data().as_ptr();
            c.fill(&rc(0, 0, 16, 12), 0xFFFFFF);
            c.present();

            assert!(
                c.pm.0.borrow().is_none(),
                "present 后槽位应清空，不再创建 1×1 占位 Pixmap"
            );
            POOL.with(|pool| {
                let pool = pool.borrow();
                let pm = pool.as_ref().expect("present 后应把整帧缓冲归还池");
                assert_eq!(pm.data().as_ptr(), ptr);
            });

            let next = Canvas::begin(HDC(std::ptr::null_mut()), 16, 12, 96);
            assert_eq!(
                next.pm.borrow().data().as_ptr(),
                ptr,
                "下一帧应直接复用池中缓冲"
            );
        }
    }

    #[test]
    fn icon_cache_evicts_oldest_when_over_limit() {
        ICONS.with(|cache| {
            while cache.borrow_mut().pop_oldest().is_some() {}
            assert_eq!(cache.borrow().limit(), ICON_CACHE_LIMIT);
        });
        let src = Pixmap::new(1, 1).unwrap();
        let png: &'static [u8] = Box::leak(src.encode_png().unwrap().into_boxed_slice());
        let ptr = png.as_ptr() as usize;
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 4, 4, 96);
            for i in 0..(ICON_CACHE_LIMIT + 8) as u32 {
                c.icon_png(png, &rc(0, 0, 1, 1), i);
            }
        }
        ICONS.with(|cache| {
            let cache = cache.borrow();
            assert_eq!(cache.len(), ICON_CACHE_LIMIT, "图标缓存不得超过上限");
            assert!(cache.get(&(ptr, 0, 1, 1)).is_none(), "最早条目应被淘汰");
            assert!(cache
                .get(&(ptr, (ICON_CACHE_LIMIT + 7) as u32, 1, 1))
                .is_some());
        });
    }
}
