//! 品牌标记渲染预览（仅本地验收用）：
//! 用内存 DC 起一帧 Canvas，把标记按 16/26/40/56/112 画出来并存成 BMP，
//! 另出一张 256×256 白底图，用来和设计稿原图做像素比对。
//!
//! 运行：cargo run -p palingenesis --example brand_preview

#[path = "../src/brand.rs"]
mod brand;

use palingenesis_ui::canvas::Canvas;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;

fn render(w: i32, h: i32, path: &str, draw: impl FnOnce(&Canvas)) {
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            HDC(std::ptr::null_mut()),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
        .expect("CreateDIBSection");
        let mdc = CreateCompatibleDC(HDC(std::ptr::null_mut()));
        let old = SelectObject(mdc, dib);

        let c = Canvas::begin(mdc, w, h, 96);
        draw(&c);
        c.present();

        SelectObject(mdc, old);
        let data = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        write_bmp(&std::env::temp_dir().join(path), w, h, data);
        println!("saved {}", path);
    }
}

fn main() {
    let ink = 0x202020u32;
    // 各目标尺寸（浅底 + accent_soft 底板模拟关于页）
    render(760, 200, "brand-preview.bmp", |c| {
        c.clear(0xFFFFFF);
        c.round_rect(
            &RECT {
                left: 470,
                top: 30,
                right: 590,
                bottom: 150,
            },
            0xFBF3EA,
            0xF0D7B9,
            20,
        );
        c.round_rect(
            &RECT {
                left: 620,
                top: 30,
                right: 740,
                bottom: 150,
            },
            0xEA,
            0xD7,
            20,
        );
        brand::mark(c, 20, 40, 16, ink);
        brand::mark(c, 80, 30, 26, ink);
        brand::mark(c, 470 + 8, 30 + 8, 40, ink);
        brand::mark(c, 620 + 8, 30 + 8, 40, ink);
        brand::mark(c, 180, 30, 56, ink);
        brand::mark(c, 280, 20, 112, ink);
    });
    // 256 白底（与设计稿同尺寸，做像素比对）
    render(256, 256, "brand-preview-256.bmp", |c| {
        c.clear(0xFFFFFF);
        brand::mark(c, 0, 0, 256, ink);
    });
}

fn write_bmp(path: &std::path::Path, w: i32, h: i32, bgra: &[u8]) {
    let px = (w * h * 4) as u32;
    let mut out = Vec::with_capacity(54 + px as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + px).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&(-h).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&px.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(bgra);
    std::fs::write(path, out).expect("write bmp");
}
