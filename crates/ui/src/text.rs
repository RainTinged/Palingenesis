//! 文本引擎：swash 字形光栅化 + 逐字形字体回退。
//! 性能要点：字体数据与字形/度量缓存**进程级只建一次**（thread_local 单例），
//! 每帧复用，避免重复读盘与重复光栅化。UI 单线程，故用 Rc + RefCell。

use std::cell::RefCell;
use std::rc::Rc;

use swash::scale::image::Image;
use swash::scale::{Render, ScaleContext, Source};
use swash::{FontRef, GlyphId};

use crate::cache::BoundedCache;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Body,
    Strong,
    Title,
    Mono,
    MonoStrong,
}

impl Role {
    fn weight(self) -> u16 {
        match self {
            Role::Body | Role::Mono => 400,
            Role::Strong | Role::MonoStrong => 600,
            Role::Title => 650,
        }
    }
    fn mono(self) -> bool {
        matches!(self, Role::Mono | Role::MonoStrong)
    }
    fn id(self) -> u8 {
        match self {
            Role::Body => 0,
            Role::Strong => 1,
            Role::Title => 2,
            Role::Mono => 3,
            Role::MonoStrong => 4,
        }
    }
}

struct Face {
    data: Vec<u8>,
    index: usize,
    cjk: bool,
    symbol: bool,
    /// 真实字重（400 Regular / 600 Semibold / 700 Bold）。
    /// 拉丁有 400/600/700，中文只有 400/700 —— 中文没有的半粗不硬造。
    weight: u16,
    mono: bool,
}

struct Cached {
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    /// 每个像素的通道数：1=灰阶覆盖，4=RGB 子像素覆盖（R,G,B,unused）。
    channels: u8,
    data: Vec<u8>,
}

const GLYPH_CACHE_LIMIT: usize = 4096;
const METRIC_CACHE_LIMIT: usize = 256;
const CHAR_CACHE_LIMIT: usize = 4096;
const GDI_RES_CACHE_LIMIT: usize = 4096;
const GDI_MASK_CACHE_LIMIT: usize = 2048;
const GDI_ADV_CACHE_LIMIT: usize = 4096;
const GDI_METRIC_CACHE_LIMIT: usize = 256;

type GlyphCache = BoundedCache<(u8, u16, u16, u8, u8), Rc<Cached>>;
type MetricCache = BoundedCache<(u8, u16), (f32, f32)>;
/// (角色, 字符) → (面索引, 字形, 每个 em 的步进) —— 避免每字符重复解析字体表。
type CharCache = BoundedCache<(u8, char), Option<(u8, u16, f32)>>;
/// GDI 路径：(字体族, 字重, 字号, 字符) → 覆盖率位图 / 步进。
type GdiMaskCache = BoundedCache<(u8, u16, u16, char), Option<Rc<Cached>>>;
type GdiAdvCache = BoundedCache<(u8, u16, u16, char), f32>;
/// (字体族, 字重, 字号) → (ascent, ascent+descent)
type GdiMetricCache = BoundedCache<(u8, u16, u16), (f32, f32)>;

pub struct TextEngine {
    faces: Vec<Face>,
    ctx: RefCell<ScaleContext>,
    glyphs: RefCell<GlyphCache>,
    metrics: RefCell<MetricCache>,
    chars: RefCell<CharCache>,
    image: RefCell<Image>,
    /// GDI 字形来源（默认）：字形与系统原生完全一致。
    /// `PALINGENESIS_TEXT_SWASH=1` 时退回 swash（保留作对照/兜底）。
    gdi: RefCell<Option<crate::gdi::Gdi>>,
    gdi_on: bool,
    /// 是否使用带 hinting 的字形（环境变量只在启动时读一次，避免每个新字形都查环境）。
    hint: bool,
    /// (角色, 字符) → 选中的字体族
    gdi_res: RefCell<BoundedCache<(u8, char), Option<u8>>>,
    /// (字体族, 字重, 字号, 字符) → 覆盖率位图
    gdi_masks: RefCell<GdiMaskCache>,
    gdi_adv: RefCell<GdiAdvCache>,
    gdi_metrics: RefCell<GdiMetricCache>,
}

/// 系统字体目录：桌面是 `C:\Windows\Fonts`，PE 是 `X:\Windows\Fonts`。
/// 用 %SystemRoot% 而不是硬编码 `C:`，否则 PE 里一个字体都读不到（界面会整片空白）。
fn font_dir() -> std::path::PathBuf {
    let root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("WINDIR"))
        .unwrap_or_else(|_| "C:\\Windows".to_string());
    std::path::Path::new(root.trim_end_matches('\\')).join("Fonts")
}

fn load(name: &str) -> Option<Vec<u8>> {
    std::fs::read(font_dir().join(name)).ok()
}

impl TextEngine {
    pub fn load() -> Self {
        // 先决定是否走 GDI：GDI 模式只用系统 GDI 字体，不再读盘加载 4 族 swash
        // TTF/TTC（几十 MB 的内存与启动 IO 全白花）。只有 GDI 创建失败才退回 swash。
        let want_gdi = std::env::var_os("PALINGENESIS_TEXT_GDI").is_some();
        let gdi = if want_gdi {
            crate::gdi::Gdi::new()
        } else {
            None
        };
        let gdi_on = gdi.is_some();
        let mut faces = Vec::new();
        if !gdi_on {
            // 拉丁：Segoe UI 400 / Semibold 600 / Bold 700。
            for (file, weight) in [
                ("segoeui.ttf", 400),
                ("seguisb.ttf", 600),
                ("segoeuib.ttf", 700),
            ] {
                if let Some(data) = load(file) {
                    faces.push(Face {
                        data,
                        index: 0,
                        cjk: false,
                        symbol: false,
                        weight,
                        mono: false,
                    });
                }
            }
            // 等宽：Consolas 400 / 700（没有 600，Strong 会落到 700）。
            for (file, weight) in [("consola.ttf", 400), ("consolab.ttf", 700)] {
                if let Some(data) = load(file) {
                    faces.push(Face {
                        data,
                        index: 0,
                        cjk: false,
                        symbol: false,
                        weight,
                        mono: true,
                    });
                }
            }
            // 中文：雅黑只有 Regular(400) 和 Bold(700)。
            // TTC 里 index 1 是 Microsoft YaHei UI —— 系统界面用的就是它（行距更贴 UI）；
            // index 0 是印刷版 Microsoft YaHei。优先取 1，非 TTC 文件再退回 0。
            for (file, weight) in [
                ("msyh.ttc", 400),
                ("msyhbd.ttc", 700),
                ("msyh.ttf", 400),
                ("msyhbd.ttf", 700),
            ] {
                if let Some(data) = load(file) {
                    let already = faces.iter().any(|f: &Face| f.cjk && f.weight == weight);
                    if !already {
                        let index = if FontRef::from_index(&data, 1).is_some() {
                            1
                        } else {
                            0
                        };
                        faces.push(Face {
                            data,
                            index,
                            cjk: true,
                            symbol: false,
                            weight,
                            mono: false,
                        });
                    }
                }
            }
            // 符号兜底（✓ / ✕ / ▸ 等）：雅黑与 Segoe UI 均无这些字形。
            if let Some(data) = load("seguisym.ttf") {
                faces.push(Face {
                    data,
                    index: 0,
                    cjk: false,
                    symbol: true,
                    weight: 400,
                    mono: false,
                });
            }
        }
        let hint = !gdi_on && std::env::var_os("PALINGENESIS_TEXT_HINT").is_some();
        Self {
            faces,
            ctx: RefCell::new(ScaleContext::new()),
            glyphs: RefCell::new(BoundedCache::new(GLYPH_CACHE_LIMIT)),
            metrics: RefCell::new(BoundedCache::new(METRIC_CACHE_LIMIT)),
            chars: RefCell::new(BoundedCache::new(CHAR_CACHE_LIMIT)),
            image: RefCell::new(Image::new()),
            gdi: RefCell::new(gdi),
            gdi_on,
            hint,
            gdi_res: RefCell::new(BoundedCache::new(GDI_RES_CACHE_LIMIT)),
            gdi_masks: RefCell::new(BoundedCache::new(GDI_MASK_CACHE_LIMIT)),
            gdi_adv: RefCell::new(BoundedCache::new(GDI_ADV_CACHE_LIMIT)),
            gdi_metrics: RefCell::new(BoundedCache::new(GDI_METRIC_CACHE_LIMIT)),
        }
    }

    /// 诊断用：GDI 侧的真实字体度量（判断有没有被系统缩放）。
    pub fn diag(&self) -> Option<String> {
        self.gdi.borrow_mut().as_mut()?.diag()
    }

    /// 每个角色尝试的 GDI 字体族顺序，和 swash 的 `pick` 保持同一条回退规则：
    /// - 拉丁 → 中文 → 符号（等宽先 Consolas，再雅黑）；
    /// - `·` / `•` / `●` 这类中日韩语境符号先轮到雅黑，避免 Segoe UI 的小点；
    /// - 等宽同样允许符号兜底（PE 没有 Segoe UI Symbol 时它只是缺字，不会命中）。
    fn families(role: Role, ch: char) -> &'static [u8] {
        use crate::gdi::{FAM_CONSOLAS, FAM_SEGOE, FAM_SYMBOL, FAM_YAHEI};
        const LATIN: [u8; 3] = [FAM_SEGOE, FAM_YAHEI, FAM_SYMBOL];
        const MONO: [u8; 3] = [FAM_CONSOLAS, FAM_YAHEI, FAM_SYMBOL];
        const LATIN_CJK_FIRST: [u8; 3] = [FAM_YAHEI, FAM_SEGOE, FAM_SYMBOL];
        const MONO_CJK_FIRST: [u8; 3] = [FAM_YAHEI, FAM_CONSOLAS, FAM_SYMBOL];
        let cjk_first = matches!(ch, '\u{00B7}' | '\u{2022}' | '\u{25CF}');
        if cjk_first {
            return if role.mono() {
                &MONO_CJK_FIRST
            } else {
                &LATIN_CJK_FIRST
            };
        }
        if role.mono() {
            &MONO
        } else {
            &LATIN
        }
    }

    /// 该字符最终由哪个字体族出（结果缓存；`None` = 都缺这个字）。
    fn gdi_family(&self, role: Role, ch: char) -> Option<u8> {
        let key = (role.id(), ch);
        if let Some(v) = self.gdi_res.borrow().get(&key) {
            return *v;
        }
        let mut found = None;
        if let Some(g) = self.gdi.borrow_mut().as_mut() {
            for &fam in Self::families(role, ch) {
                match g.has_glyph(fam, role.weight(), ch) {
                    Some(true) => {
                        found = Some(fam);
                        break;
                    }
                    Some(false) => continue,
                    // 字体选择/查询失败：不能当“缺字”写进缓存（否则一次瞬时失败
                    // 会让后续每帧都退到 px*0.5 的假步进）。
                    None => return None,
                }
            }
        }
        self.gdi_res.borrow_mut().insert(key, found);
        found
    }

    fn gdi_advance(&self, role: Role, ch: char, px: f32) -> Option<f32> {
        let px = (px.round() as u16).max(1);
        let fam = self.gdi_family(role, ch)?;
        let key = (fam, role.weight(), px, ch);
        if let Some(&w) = self.gdi_adv.borrow().get(&key) {
            return Some(w);
        }
        let w = self
            .gdi
            .borrow_mut()
            .as_mut()?
            .advance(fam, role.weight(), px, ch)?;
        self.gdi_adv.borrow_mut().insert(key, w);
        Some(w)
    }

    fn gdi_mask(&self, role: Role, ch: char, px: f32) -> Option<Rc<Cached>> {
        let px = (px.round() as u16).max(1);
        let fam = self.gdi_family(role, ch)?;
        let key = (fam, role.weight(), px, ch);
        if let Some(v) = self.gdi_masks.borrow().get(&key) {
            return v.clone();
        }
        let made = {
            let mut g = self.gdi.borrow_mut();
            g.as_mut().and_then(|g| {
                g.raster(fam, role.weight(), px, ch).map(|m| {
                    Rc::new(Cached {
                        w: m.w,
                        h: m.h,
                        left: m.left,
                        top: m.top,
                        channels: 4,
                        data: m.data,
                    })
                })
            })
        };
        // 只有成功结果入缓存：select / DIB 分配 / ExtTextOut 的瞬时失败不能永久
        // 记成“缺字”（否则后面每帧都少这个字）。真正的缺字在 gdi_family 已返回 None。
        if let Some(m) = &made {
            self.gdi_masks.borrow_mut().insert(key, Some(m.clone()));
        }
        made
    }

    /// 选面：同一字族里取「不低于目标字重的最小字重」，都没有就退到最重的那个。
    /// 拉丁 400/600/700 齐全，中文只有 400/700 —— 所以 600 的中文会落到 700。
    fn face_idx(&self, role: Role, cjk: bool) -> Option<u8> {
        let want_mono = role.mono();
        let want = role.weight();
        let mut hit: Option<(u8, u16)> = None;
        let mut heaviest: Option<(u8, u16)> = None;
        for (i, f) in self.faces.iter().enumerate() {
            if f.symbol || f.cjk != cjk || f.mono != (want_mono && !cjk) {
                continue;
            }
            if f.weight >= want && hit.is_none_or(|(_, w)| f.weight < w) {
                hit = Some((i as u8, f.weight));
            }
            if heaviest.is_none_or(|(_, w)| f.weight > w) {
                heaviest = Some((i as u8, f.weight));
            }
        }
        hit.or(heaviest).map(|(i, _)| i)
    }

    /// 缓存版：字符 → (面, 字形, 每 em 步进)。第一次解析后全帧复用。
    #[inline]
    fn glyph_of(&self, role: Role, ch: char) -> Option<(u8, u16, f32)> {
        let key = (role.id(), ch);
        if let Some(v) = self.chars.borrow().get(&key) {
            return *v;
        }
        let v = self.pick(role, ch).map(|(face, gid)| {
            let f = &self.faces[face as usize];
            // 以 1px em 记录步进，绘制时按 px 缩放。
            let adv1 = FontRef::from_index(&f.data, f.index)
                .map(|font| font.glyph_metrics(&[]).scale(1.0).advance_width(gid))
                .unwrap_or(0.0);
            (face, gid, adv1)
        });
        self.chars.borrow_mut().insert(key, v);
        v
    }

    /// 为单个字符选面（无分配：固定候选顺序）。
    #[inline]
    fn pick(&self, role: Role, ch: char) -> Option<(u8, GlyphId)> {
        let mut cands = [u8::MAX; 4];
        let mut n = 0usize;
        let push = |v: Option<u8>, cands: &mut [u8; 4], n: &mut usize| {
            if let Some(i) = v {
                if !cands[..*n].contains(&i) {
                    cands[*n] = i;
                    *n += 1;
                }
            }
        };
        // 中文语境里的间隔号 / 项目符号要优先用 CJK 面：
        // Segoe UI 的 `·` 只有 0.22em，夹在中文里会被画成一个又小又高的小点。
        let cjk_first = matches!(ch, '\u{00B7}' | '\u{2022}' | '\u{25CF}');
        if cjk_first {
            push(self.face_idx(role, true), &mut cands, &mut n);
        }
        push(self.face_idx(role, false), &mut cands, &mut n);
        push(self.face_idx(role, true), &mut cands, &mut n);
        for (i, f) in self.faces.iter().enumerate() {
            if f.symbol {
                push(Some(i as u8), &mut cands, &mut n);
                break;
            }
        }
        for &i in &cands[..n] {
            let f = &self.faces[i as usize];
            if let Some(font) = FontRef::from_index(&f.data, f.index) {
                let gid = font.charmap().map(ch);
                if gid != 0 {
                    return Some((i, gid));
                }
            }
        }
        None
    }

    /// (ascent, ascent+descent)：字形墨迹度量（不含半行距）。
    pub fn ink_metrics(&self, px: f32, role: Role) -> (f32, f32) {
        self.vmetrics(role, px)
    }

    /// (ascent, line_height)，按面与字号缓存。
    fn vmetrics(&self, role: Role, px: f32) -> (f32, f32) {
        // GDI 路径：用系统字体的真实 ascent/descent，基线和系统一致。
        if self.gdi_on {
            use crate::gdi::{FAM_CONSOLAS, FAM_SEGOE};
            let fam = if role.mono() { FAM_CONSOLAS } else { FAM_SEGOE };
            let px_u = (px.round() as u16).max(1);
            let key = (fam, role.weight(), px_u);
            if let Some(&v) = self.gdi_metrics.borrow().get(&key) {
                return v;
            }
            let got = self
                .gdi
                .borrow_mut()
                .as_mut()
                .and_then(|g| g.metrics(fam, role.weight(), px_u));
            if let Some((a, d)) = got {
                let v = (a, a + d);
                self.gdi_metrics.borrow_mut().insert(key, v);
                return v;
            }
        }
        let Some(face) = self
            .face_idx(role, false)
            .or_else(|| self.face_idx(role, true))
            .or_else(|| self.faces.iter().position(|f| !f.symbol).map(|i| i as u8))
        else {
            return (px * 0.8, px * 1.4);
        };
        let key = (face, (px * 16.0).round() as u16);
        if let Some(v) = self.metrics.borrow().get(&key) {
            return *v;
        }
        let f = &self.faces[face as usize];
        let v = FontRef::from_index(&f.data, f.index)
            .map(|font| {
                let m = font.metrics(&[]).scale(px);
                (m.ascent, m.ascent + m.descent)
            })
            .unwrap_or((px * 0.8, px * 1.4));
        self.metrics.borrow_mut().insert(key, v);
        v
    }

    pub fn measure(&self, s: &str, px: f32, role: Role) -> f32 {
        if self.gdi_on {
            let mut w = 0.0;
            for ch in s.chars() {
                w += self.gdi_advance(role, ch, px).unwrap_or(px * 0.5);
            }
            return w;
        }
        let mut w = 0.0;
        for ch in s.chars() {
            match self.glyph_of(role, ch) {
                Some((_, _, adv1)) => w += adv1 * px,
                None => w += px * 0.5,
            }
        }
        w
    }

    /// CSS 行高系数（prototype body: line-height 1.55）。
    const LINE_HEIGHT: f32 = 1.55;

    /// 行盒高度（CSS line-height 语义）。
    pub fn line_height(&self, px: f32, role: Role) -> f32 {
        let _ = role;
        px * Self::LINE_HEIGHT
    }

    /// 字体 ascent（不含半行距）。
    pub fn ascent(&self, px: f32, role: Role) -> f32 {
        self.vmetrics(role, px).0
    }

    /// 基线偏移：半行距 + ascent（CSS 行盒居中语义）。
    pub fn baseline_offset(&self, px: f32, role: Role) -> f32 {
        let (asc, box_h) = self.vmetrics(role, px);
        (px * Self::LINE_HEIGHT - box_h) / 2.0 + asc
    }

    fn raster(&self, face: u8, gid: GlyphId, px: f32, sub_x: u8) -> Option<Rc<Cached>> {
        // 默认走「不做 hinting 的灰阶」：DirectWrite natural 的几何，笔画不会被
        // 网格拟合扭到不同列上。`PALINGENESIS_TEXT_HINT=1` 可开回 hinting。
        let hint = self.hint;
        let key = (face, gid, (px * 16.0).round() as u16, sub_x, hint as u8);
        if let Some(c) = self.glyphs.borrow().get(&key) {
            return Some(c.clone());
        }
        let f = &self.faces[face as usize];
        let font = FontRef::from_index(&f.data, f.index)?;
        let mut ctx = self.ctx.borrow_mut();
        let mut scaler = ctx.builder(font).size(px).hint(hint).build();
        let mut img = self.image.borrow_mut();
        img.clear();
        let dx = sub_x as f32 / 4.0;
        let ok = Render::new(&[Source::Outline])
            .format(swash::zeno::Format::Alpha)
            .offset(swash::zeno::Vector::new(dx, 0.0))
            // 轻度 stem darkening，补回 hinting 关掉后偏细的笔画
            .embolden(0.012)
            .render_into(&mut scaler, gid, &mut img);
        if !ok {
            return None;
        }
        // 覆盖率 γ=0.75：灰阶 + 无 hinting 会比 GDI 淡，压一下边缘
        let luts = crate::gdi::cov_lut();
        let mut data = img.data.clone();
        for v in data.iter_mut() {
            *v = luts[*v as usize];
        }
        let p = img.placement;
        let cached = Rc::new(Cached {
            w: p.width,
            h: p.height,
            left: p.left,
            top: p.top,
            channels: 1,
            data,
        });
        self.glyphs.borrow_mut().insert(key, cached.clone());
        Some(cached)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        pixmap: &mut tiny_skia::Pixmap,
        x: f32,
        y: f32,
        s: &str,
        rgb: (u8, u8, u8),
        px: f32,
        role: Role,
    ) -> f32 {
        let base = y as i32 + self.baseline_offset(px, role).round() as i32;
        let snap = self.gdi_on;
        let mut pen = x;
        let wd = pixmap.width() as i32;
        let ht = pixmap.height() as i32;
        let data = pixmap.data_mut();
        for ch in s.chars() {
            // 步进 + 字形：GDI 路径直接用系统宽度与系统字形
            let (adv, glyph) = if self.gdi_on {
                let adv = self.gdi_advance(role, ch, px).unwrap_or(px * 0.5);
                let g = if ch == ' ' {
                    None
                } else {
                    self.gdi_mask(role, ch, px)
                };
                (adv, g)
            } else {
                match self.glyph_of(role, ch) {
                    Some((face, gid, adv1)) => {
                        let adv = adv1 * px;
                        let g = if ch == ' ' {
                            None
                        } else {
                            let pos = if snap { pen.round() } else { pen };
                            let sub = if snap {
                                0
                            } else {
                                ((pos.fract() * 4.0) as u8).min(3)
                            };
                            self.raster(face, gid, px, sub)
                        };
                        (adv, g)
                    }
                    None => (px * 0.5, None),
                }
            };
            if ch == ' ' {
                pen += adv;
                continue;
            }
            // 小字号吸附到整像素：竖笔画才不会摊成两个半透明像素（发虚的根源）。
            let pos = if snap { pen.round() } else { pen };
            if let Some(g) = glyph {
                let gx = pos.floor() as i32 + g.left;
                let gy = base - g.top;
                let ch = g.channels as i32;
                if gx + g.w as i32 > 0 && gx < wd && gy + g.h as i32 > 0 && gy < ht {
                    for row in 0..g.h as i32 {
                        let py = gy + row;
                        if py < 0 || py >= ht {
                            continue;
                        }
                        let srow = (row * g.w as i32) as usize * ch as usize;
                        let drow = (py * wd) as usize * 4;
                        for col in 0..g.w as i32 {
                            let px_x = gx + col;
                            if px_x < 0 || px_x >= wd {
                                continue;
                            }
                            let i = drow + px_x as usize * 4;
                            let src = srow + col as usize * ch as usize;
                            let cov = if ch == 4 {
                                [g.data[src], g.data[src + 1], g.data[src + 2]]
                            } else {
                                [g.data[src], g.data[src], g.data[src]]
                            };
                            if cov[0] == 0 && cov[1] == 0 && cov[2] == 0 {
                                continue;
                            }
                            let cur = [data[i], data[i + 1], data[i + 2], data[i + 3]];
                            let out = blend_pixel(cur, rgb, cov, ch == 4);
                            data[i..i + 4].copy_from_slice(&out);
                        }
                    }
                }
            }
            pen += adv;
        }
        pen - x
    }
}

/// 单个字形像素的 source-over 合成（目标与输出都是**预乘 RGBA**）。
/// `cov` 为 R/G/B 三通道覆盖率；灰阶字形三值相等。旧实现把目标当不透明、
/// 强制 alpha=255，透明底的像素会变成「黑底彩字」/半透明底越写越不透明。
/// 这里对颜色与 alpha 一并按同一覆盖率合成：out = src*cov + dst*(1-cov)。
pub(crate) fn blend_pixel(
    dst: [u8; 4],
    rgb: (u8, u8, u8),
    cov: [u8; 3],
    subpixel: bool,
) -> [u8; 4] {
    let c = [rgb.0 as u32, rgb.1 as u32, rgb.2 as u32];
    let mix = |s: u32, a: u32, d: u32| -> u8 {
        let inv = 255 - a;
        ((s * a + d * inv + 127) / 255).min(255) as u8
    };
    if subpixel {
        let amax = cov[0].max(cov[1]).max(cov[2]);
        [
            mix(c[0], cov[0] as u32, dst[0] as u32),
            mix(c[1], cov[1] as u32, dst[1] as u32),
            mix(c[2], cov[2] as u32, dst[2] as u32),
            mix(255, amax as u32, dst[3] as u32),
        ]
    } else {
        let a = cov[0] as u32;
        [
            mix(c[0], a, dst[0] as u32),
            mix(c[1], a, dst[1] as u32),
            mix(c[2], a, dst[2] as u32),
            mix(255, a, dst[3] as u32),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_blend_is_source_over_on_premultiplied_destination() {
        // 透明底：覆盖率 50% 的纯红文本 → 预乘红≈128、alpha≈128（旧实现 alpha=255）。
        let out = blend_pixel([0, 0, 0, 0], (255, 0, 0), [128, 128, 128], false);
        assert_eq!(out[0], 128);
        assert_eq!(out[1], 0);
        assert_eq!(out[2], 0);
        assert_eq!(out[3], 128);
        assert!(out[0] <= out[3], "预乘存储要求 R <= A");

        // 半透明蓝底（预乘后 = [0,0,64,128]）：红色覆盖 50% 叠加，alpha 不应被写成 255。
        let out = blend_pixel([0, 0, 64, 128], (255, 0, 0), [128, 128, 128], false);
        assert_eq!(out[0], 128);
        assert_eq!(out[1], 0);
        assert_eq!(out[2], 32);
        assert_eq!(out[3], 192);

        // 不透明底：与原来的逐通道混合一致，且 alpha 仍为 255。
        let out = blend_pixel([255, 255, 255, 255], (0, 128, 0), [255, 255, 255], false);
        assert_eq!(out, [0, 128, 0, 255]);
        let out = blend_pixel([255, 255, 255, 255], (0, 128, 0), [0, 0, 0], false);
        assert_eq!(out, [255, 255, 255, 255]);

        // 全覆盖的 GDI 4 通道字形（三值相等，数据为灰阶复制）等价于灰阶覆盖。
        let gdi = blend_pixel([10, 20, 30, 100], (200, 100, 50), [200, 200, 200], true);
        let gray = blend_pixel([10, 20, 30, 100], (200, 100, 50), [200, 200, 200], false);
        assert_eq!(gdi, gray);
        assert_eq!(gdi, [159, 83, 46, 222]);
    }

    #[test]
    fn gdi_fallback_order_matches_swash_rules() {
        use crate::gdi::{FAM_CONSOLAS, FAM_SEGOE, FAM_SYMBOL, FAM_YAHEI};
        assert_eq!(
            TextEngine::families(Role::Body, 'A'),
            &[FAM_SEGOE, FAM_YAHEI, FAM_SYMBOL]
        );
        assert_eq!(
            TextEngine::families(Role::Title, '汉'),
            &[FAM_SEGOE, FAM_YAHEI, FAM_SYMBOL]
        );
        assert_eq!(
            TextEngine::families(Role::Mono, 'A'),
            &[FAM_CONSOLAS, FAM_YAHEI, FAM_SYMBOL]
        );
        assert_eq!(
            TextEngine::families(Role::MonoStrong, '汉'),
            &[FAM_CONSOLAS, FAM_YAHEI, FAM_SYMBOL]
        );
        // 中文语境点号优先中文面，与 swash pick 的 cjk_first 一致；等宽也保留符号兜底。
        for ch in ['\u{00B7}', '\u{2022}', '\u{25CF}'] {
            assert_eq!(
                TextEngine::families(Role::Body, ch),
                &[FAM_YAHEI, FAM_SEGOE, FAM_SYMBOL]
            );
            assert_eq!(
                TextEngine::families(Role::Mono, ch),
                &[FAM_YAHEI, FAM_CONSOLAS, FAM_SYMBOL]
            );
        }
    }

    #[test]
    fn text_caches_all_have_finite_limits() {
        let e = TextEngine::load();
        assert_eq!(e.glyphs.borrow().limit(), GLYPH_CACHE_LIMIT);
        assert_eq!(e.metrics.borrow().limit(), METRIC_CACHE_LIMIT);
        assert_eq!(e.chars.borrow().limit(), CHAR_CACHE_LIMIT);
        assert_eq!(e.gdi_res.borrow().limit(), GDI_RES_CACHE_LIMIT);
        assert_eq!(e.gdi_masks.borrow().limit(), GDI_MASK_CACHE_LIMIT);
        assert_eq!(e.gdi_adv.borrow().limit(), GDI_ADV_CACHE_LIMIT);
        assert_eq!(e.gdi_metrics.borrow().limit(), GDI_METRIC_CACHE_LIMIT);
    }

    #[test]
    fn draw_on_transparent_pixmap_keeps_premultiplied_pixels_consistent() {
        let eng = engine();
        let mut pm = tiny_skia::Pixmap::new(96, 64).unwrap();
        let adv = eng.draw(&mut pm, 2.0, 2.0, "M", (255, 0, 0), 24.0, Role::Body);
        if adv <= 0.0 {
            return; // 无可用字体（非 Windows 环境）时不做像素断言
        }
        let mut ink = 0usize;
        for p in pm.data().as_chunks::<4>().0.iter() {
            if p[3] == 0 {
                assert_eq!((p[0], p[1], p[2]), (0, 0, 0), "透明背景不能被写成不透明");
                continue;
            }
            ink += 1;
            // 预乘 RGBA：纯红文本每条抗锯齿像素都应满足 R==A、G==B==0。
            // 旧实现强制 alpha=255 且直接混入透明底，R<A 而 A=255，合成到任何底都偏色。
            assert_eq!(p[0], p[3], "预乘红通道必须等于 alpha");
            assert_eq!(p[1], 0);
            assert_eq!(p[2], 0);
        }
        assert!(ink > 0, "透明 Pixmap 上应确实画出了字形");
    }
}

thread_local! {
    static ENGINE: RefCell<Option<Rc<TextEngine>>> = const { RefCell::new(None) };
}

/// 进程级共享文本引擎（字体与字形缓存只初始化一次）。
pub fn engine() -> Rc<TextEngine> {
    ENGINE.with(|e| {
        let mut e = e.borrow_mut();
        if e.is_none() {
            *e = Some(Rc::new(TextEngine::load()));
        }
        e.as_ref().unwrap().clone()
    })
}
