//! GDI 字形光栅：字形由系统 GDI 绘制（ClearType + TrueType hinting），
//! 我们只取回覆盖率自己合成——布局、颜色、裁剪仍然完全可控。
//!
//! 为什么不用 swash 直接画：同字号下 swash 的网格拟合与 ClearType 都和系统有差距，
//! 96 DPI 的小字号会明显发虚。GDI 是系统自己在用的那条路，字形完全一致。

use std::ptr::null_mut;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HANDLE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, ExtTextOutW,
    GetCharWidth32W, GetGlyphIndicesW, GetTextMetricsW, SelectObject, SetBkColor, SetBkMode,
    SetTextColor, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, ETO_OPTIONS, HBITMAP, HDC, HFONT,
    HGDIOBJ, OPAQUE, TEXTMETRICW,
};

use crate::cache::BoundedCache;

/// 字体族：与 `text.rs` 的 Role 映射配合使用。
/// 中文用 `Microsoft YaHei UI`（系统界面同款），不是印刷版 `Microsoft YaHei`。
pub const FAMILIES: [&str; 4] = [
    "Segoe UI",
    "Consolas",
    "Microsoft YaHei UI",
    "Segoe UI Symbol",
];
pub const FAM_SEGOE: u8 = 0;
pub const FAM_CONSOLAS: u8 = 1;
pub const FAM_YAHEI: u8 = 2;
pub const FAM_SYMBOL: u8 = 3;

/// 离屏位图初始大小（最小复用尺寸）。实际按字形字号动态增长，高 DPI 不再裁字。
const DIB_W: i32 = 192;
const DIB_H: i32 = 160;
/// 字号×字重×族组合有界缓存；满时淘汰最老的 HFONT。
const FONT_CACHE_LIMIT: usize = 256;

/// 一个字形位图：RGBA 覆盖率（A 未使用，恒 255）。
pub struct Mask {
    pub w: u32,
    pub h: u32,
    /// 相对笔位的左偏移（可为负）
    pub left: i32,
    /// 相对基线的上偏移（正数 = 在上方）
    pub top: i32,
    pub data: Vec<u8>,
}

/// 覆盖率 gamma：灰阶 / 无 hinting 的渲染会比 GDI 淡一截。
/// 对覆盖率做 γ=0.75，墨量回到 GDI ClearType 的水平，但没有彩色边。
pub(crate) fn cov_lut() -> &'static [u8; 256] {
    static LUT: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0u8; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *v = (c.powf(0.75) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        t
    })
}

pub struct Gdi {
    dc: HDC,
    dib: windows::Win32::Graphics::Gdi::HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    dib_w: i32,
    dib_h: i32,
    fonts: BoundedCache<(u8, u16, u16), HFONT>,
    /// 被淘汰但此刻还选中在 DC 里的 HFONT：等下一次成功换入新字体后再删除。
    retired_fonts: Vec<HFONT>,
    cur: Option<(u8, u16, u16)>,
    ascent: i32,
    descent: i32,
}

impl Gdi {
    pub fn new() -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let Some((dib, bits)) = create_dib(dc, DIB_W, DIB_H) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old_bmp = SelectObject(dc, HGDIOBJ(dib.0));
            // SelectObject 失败返回 NULL（空对象）或 HGDI_ERROR(-1)。失败绝不能继续
            // 保留 DC/DIB：旧实现直接 Some(...)，Drop 时会把非法状态当正常清理。
            if old_bmp.0.is_null() || old_bmp.0 as isize == -1 {
                let _ = DeleteObject(HGDIOBJ(dib.0));
                let _ = DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                dib,
                old_bmp,
                bits: bits as *mut u8,
                dib_w: DIB_W,
                dib_h: DIB_H,
                fonts: BoundedCache::new(FONT_CACHE_LIMIT),
                retired_fonts: Vec::new(),
                cur: None,
                ascent: 0,
                descent: 0,
            })
        }
    }

    /// 按需扩大（只增不减）离屏 DIB。创建或选中失败返回 false，调用方不得继续度量/绘制。
    unsafe fn ensure_dib(&mut self, want_w: i32, want_h: i32) -> bool {
        let w = want_w.max(DIB_W);
        let h = want_h.max(DIB_H);
        if self.dib_w >= w && self.dib_h >= h {
            return true;
        }
        let nw = w.max(self.dib_w);
        let nh = h.max(self.dib_h);
        let Some((ndib, nbits)) = create_dib(self.dc, nw, nh) else {
            return false;
        };
        let old = SelectObject(self.dc, HGDIOBJ(ndib.0));
        if old.0.is_null() || old.0 as isize == -1 {
            let _ = DeleteObject(HGDIOBJ(ndib.0));
            return false;
        }
        // 新 DIB 已被选中，旧 DIB 已脱离 DC，可以安全删除。
        let _ = DeleteObject(HGDIOBJ(self.dib.0));
        self.dib = ndib;
        self.bits = nbits as *mut u8;
        self.dib_w = nw;
        self.dib_h = nh;
        true
    }

    unsafe fn font(&mut self, family: u8, weight: u16, px: u16) -> Option<HFONT> {
        let key = (family, weight, px);
        if let Some(&f) = self.fonts.get(&key) {
            return Some(f);
        }
        // 先按 FIFO 淘汰一个 HFONT。若它正是当前选中的对象，不能立刻
        // DeleteObject（GDI 不允许删除选入 DC 的对象），等 select 成功换字体后清理。
        while self.fonts.len() >= FONT_CACHE_LIMIT {
            let Some((old_key, old_hf)) = self.fonts.pop_oldest() else {
                break;
            };
            if self.cur == Some(old_key) {
                self.retired_fonts.push(old_hf);
            } else {
                let _ = DeleteObject(HGDIOBJ(old_hf.0));
            }
        }
        let name: Vec<u16> = FAMILIES[family as usize]
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let hf = CreateFontW(
            -(px as i32),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0, // OUT_TT_PRECIS
            0, // CLIP_DEFAULT_PRECIS
            // 4 = ANTIALIASED_QUALITY：灰阶抗锯齿。
            // 不用 ClearType(5)：R/B 子像素偏移会在 125% 下把笔画横向抹开，
            // 观感是"扁 + 花"。Windows 11 的界面（WinUI/DWrite）本身也是灰阶。
            4,
            0, // DEFAULT_PITCH
            PCWSTR(name.as_ptr()),
        );
        if hf.is_invalid() {
            // 失败结果不入缓存：下次仍有重新创建的机会。
            return None;
        }
        self.fonts.insert(key, hf);
        Some(hf)
    }

    /// 选中字体（同 key 不重复 SelectObject）。
    unsafe fn select(&mut self, family: u8, weight: u16, px: u16) -> bool {
        let key = (family, weight, px);
        if self.cur == Some(key) {
            return true;
        }
        let Some(hf) = self.font(family, weight, px) else {
            return false;
        };
        let old = SelectObject(self.dc, HGDIOBJ(hf.0));
        if old.0.is_null() || old.0 as isize == -1 {
            // 选中失败：DC 未改变，原有 cur/度量仍然有效，不能写入新 key。
            return false;
        }
        let mut tm = TEXTMETRICW::default();
        if !GetTextMetricsW(self.dc, &mut tm).as_bool() {
            // 度量失败：回退到旧字体（恢复 DC 原状态），cur/度量保持原值。
            let _ = SelectObject(self.dc, old);
            return false;
        }
        self.ascent = tm.tmAscent;
        self.descent = tm.tmDescent;
        self.cur = Some(key);
        // 新字体已经成功选入且度量成功，旧 HFONT 已脱离 DC，可以安全释放。
        for retired in self.retired_fonts.drain(..) {
            let _ = DeleteObject(HGDIOBJ(retired.0));
        }
        true
    }

    /// 这个字体族里有没有这个字符（GDI 侧判定，等价于系统回退规则）。
    /// `None` = 字体选择/查询失败（不是“缺这个字”，不能缓存为 None）。
    pub fn has_glyph(&mut self, family: u8, weight: u16, ch: char) -> Option<bool> {
        if (ch as u32) > 0xFFFF {
            return Some(false);
        }
        unsafe {
            if !self.select(family, weight, 12) {
                return None;
            }
            let s = [ch as u16];
            let mut gid: u16 = 0;
            let n = GetGlyphIndicesW(self.dc, PCWSTR(s.as_ptr()), 1, &mut gid, 0x0001);
            if n == u32::MAX {
                return None;
            }
            Some(gid != 0xFFFF)
        }
    }

    /// 整像素步进（GDI 的 hinted 宽度，和原生完全一致）。
    pub fn advance(&mut self, family: u8, weight: u16, px: u16, ch: char) -> Option<f32> {
        if (ch as u32) > 0xFFFF {
            return None;
        }
        unsafe {
            if !self.select(family, weight, px) {
                return None;
            }
            let mut w: i32 = 0;
            if GetCharWidth32W(self.dc, ch as u32, ch as u32, &mut w).as_bool() {
                Some(w as f32)
            } else {
                None
            }
        }
    }

    /// 该字号下的 (ascent, descent)，用于排版基线。
    pub fn metrics(&mut self, family: u8, weight: u16, px: u16) -> Option<(f32, f32)> {
        unsafe {
            if !self.select(family, weight, px) {
                return None;
            }
            Some((self.ascent as f32, self.descent as f32))
        }
    }

    /// 诊断：DC 的 DPI、13px 雅黑的真实度量、几个字的步进。
    /// 用来判断字体有没有被系统「DPI 虚拟化」缩放。
    pub fn diag(&mut self) -> Option<String> {
        use windows::Win32::Graphics::Gdi::{GetDeviceCaps, LOGPIXELSX, LOGPIXELSY};
        unsafe {
            let dx = GetDeviceCaps(self.dc, LOGPIXELSX);
            let dy = GetDeviceCaps(self.dc, LOGPIXELSY);
            self.select(FAM_YAHEI, 400, 13);
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(self.dc, &mut tm);
            let mut w1: i32 = 0;
            let _ = GetCharWidth32W(self.dc, '外' as u32, '外' as u32, &mut w1);
            let mut w2: i32 = 0;
            let _ = GetCharWidth32W(self.dc, 'M' as u32, 'M' as u32, &mut w2);
            Some(format!(
                "GDI DC {dx}x{dy} DPI · 雅黑13px h={} asc={} desc={} · 外={w1}px M={w2}px",
                tm.tmHeight, tm.tmAscent, tm.tmDescent
            ))
        }
    }

    /// 光栅化单个字形，返回覆盖率（白底黑字取反）。
    pub fn raster(&mut self, family: u8, weight: u16, px: u16, ch: char) -> Option<Mask> {
        if (ch as u32) > 0xFFFF {
            return None;
        }
        unsafe {
            if !self.select(family, weight, px) {
                return None;
            }
            let mut adv: i32 = 0;
            if !GetCharWidth32W(self.dc, ch as u32, ch as u32, &mut adv).as_bool() {
                return None;
            }
            let adv = adv.max(1);
            // 边距随字号增长：高 DPI 的 40~72px 字形上下溢出远大于 12px。
            let pad = (px as i32 / 3 + 8).max(12);
            let origin_x = pad;
            let origin_y = self.ascent + pad;
            // 与旧布局同口径：上方留 ascent+pad，下方留 ascent+descent+pad，
            // 但 DIB 尺寸按需增长而不是固定 192×160。
            let need_w = origin_x + adv + pad;
            let need_h = origin_y + self.ascent + self.descent + pad;
            if !self.ensure_dib(need_w, need_h) {
                return None;
            }
            let dib_w = self.dib_w;
            let dib_h = self.dib_h;
            let x0 = 0;
            let x1 = need_w.min(dib_w);
            let y0 = 0;
            let y1 = need_h.min(dib_h);

            // 清白
            for y in y0..y1 {
                let start = ((y * dib_w + x0) * 4) as isize;
                std::ptr::write_bytes(self.bits.offset(start), 0xFF, ((x1 - x0) * 4) as usize);
            }

            SetBkMode(self.dc, OPAQUE);
            SetBkColor(self.dc, COLORREF(0x00FF_FFFF));
            SetTextColor(self.dc, COLORREF(0));
            let s = [ch as u16];
            if ExtTextOutW(
                self.dc,
                origin_x,
                origin_y,
                ETO_OPTIONS(0),
                None,
                PCWSTR(s.as_ptr()),
                1,
                None,
            )
            .as_bool()
            {
            } else {
                return None;
            }

            // 找墨迹包围盒
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = -1;
            let mut max_y = -1;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * dib_w + x) * 4) as usize;
                    let b = *self.bits.add(i);
                    let g = *self.bits.add(i + 1);
                    let r = *self.bits.add(i + 2);
                    if r != 255 || g != 255 || b != 255 {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                }
            }
            if max_x < 0 {
                return None;
            }
            let w = (max_x - min_x + 1) as usize;
            let h = (max_y - min_y + 1) as usize;
            let mut data = vec![0u8; w * h * 4];
            let lut = cov_lut();
            for y in 0..h {
                for x in 0..w {
                    let s = ((min_y as usize + y) * dib_w as usize + min_x as usize + x) * 4;
                    let d = (y * w + x) * 4;
                    // DIB 是 BGRA：R 在 +2；覆盖率再走一次 gamma
                    data[d] = lut[(255 - *self.bits.add(s + 2)) as usize];
                    data[d + 1] = lut[(255 - *self.bits.add(s + 1)) as usize];
                    data[d + 2] = lut[(255 - *self.bits.add(s)) as usize];
                    data[d + 3] = 255;
                }
            }
            Some(Mask {
                w: w as u32,
                h: h as u32,
                left: min_x - origin_x,
                top: origin_y + self.ascent - min_y,
                data,
            })
        }
    }
}

/// 创建 32bpp 自上而下 DIB；失败返回 None（调用方负责清理已创建的 DC）。
unsafe fn create_dib(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut core::ffi::c_void)> {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // 负数 = 自上而下
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    let mut bits: *mut core::ffi::c_void = null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE(null_mut()), 0).ok()?;
    if dib.is_invalid() || bits.is_null() {
        if !dib.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(dib.0));
        }
        return None;
    }
    Some((dib, bits))
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_bmp);
            for (_, f) in self.fonts.drain() {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
            for f in self.retired_fonts.drain(..) {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_dpi_glyph_raster_grows_dib_instead_of_clipping() {
        let Some(mut g) = Gdi::new() else { return };
        assert_eq!((g.dib_w, g.dib_h), (DIB_W, DIB_H));
        // 120px 的 W：旧固定 192×160 DIB 的 y1 只有 160，下半会被裁掉。
        let Some(m) = g.raster(FAM_SEGOE, 400, 120, 'W') else {
            return;
        };
        assert!(
            g.dib_w > DIB_W || g.dib_h > DIB_H,
            "大字号必须按需扩大离屏 DIB，而不是继续用初始 192×160"
        );
        assert!(
            m.w > 20 && m.h > 20,
            "墨迹包围盒应包含完整字形: {}×{}",
            m.w,
            m.h
        );
        assert_eq!(m.data.len(), (m.w as usize) * (m.h as usize) * 4);
        assert!(m.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert!(m.top >= 0, "墨迹应在基线之上（top={}）", m.top);
        // 连续字号仍复用同一 DIB（只增不减），小字号不再重建。
        let grown = (g.dib_w, g.dib_h);
        let _ = g.raster(FAM_SEGOE, 400, 24, 'W');
        assert_eq!((g.dib_w, g.dib_h), grown, "小字号不应缩小/重建已扩大的 DIB");
    }

    #[test]
    fn gdi_metrics_and_advances_come_from_the_selected_font() {
        unsafe {
            let Some(mut g) = Gdi::new() else { return };
            let Some((asc, desc)) = g.metrics(FAM_SEGOE, 400, 24) else {
                return;
            };
            assert!(
                asc > 5.0 && desc > 0.0,
                "24px Segoe 度量应有效: {asc}/{desc}"
            );
            let old = (g.ascent, g.descent, g.cur);
            // 同一 key 不重复 SelectObject；失败的 glyph 查询不应把 cur/度量写坏。
            assert!(g.select(FAM_SEGOE, 400, 24));
            assert_eq!((g.ascent, g.descent, g.cur), old);
            let Some(has) = g.has_glyph(FAM_SEGOE, 400, 'A') else {
                return;
            };
            assert!(has);
            let adv = g.advance(FAM_SEGOE, 400, 24, 'M').unwrap_or(0.0);
            assert!(adv > 5.0, "M 的整像素步进应有效: {adv}");
        }
    }

    #[test]
    fn font_handle_cache_is_bounded() {
        let Some(g) = Gdi::new() else { return };
        assert_eq!(g.fonts.limit(), FONT_CACHE_LIMIT);
    }

    #[test]
    fn font_cache_evicts_even_when_oldest_handle_is_selected() {
        let Some(mut g) = Gdi::new() else { return };
        let oldest = 8u16;
        let newest = 8 + FONT_CACHE_LIMIT as u16;
        unsafe {
            for i in 0..FONT_CACHE_LIMIT as u16 {
                let px = 8 + i;
                assert!(g.select(FAM_SEGOE, 400, px), "select {px}px");
            }
            // 选回最老条目：下一次插入的 FIFO 淘汰对象正是当前选入 DC 的 HFONT。
            assert!(g.select(FAM_SEGOE, 400, oldest));
            assert!(g.select(FAM_SEGOE, 400, newest));
        }

        assert_eq!(g.fonts.len(), FONT_CACHE_LIMIT);
        assert!(
            g.retired_fonts.is_empty(),
            "成功换字体后退役 HFONT 应已释放"
        );
        assert_eq!(g.cur, Some((FAM_SEGOE, 400, newest)));
        assert!(g.fonts.get(&(FAM_SEGOE, 400, oldest)).is_none());
        assert!(g.advance(FAM_SEGOE, 400, newest, 'M').is_some());
    }
}
