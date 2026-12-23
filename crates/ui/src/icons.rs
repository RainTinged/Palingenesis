use windows::Win32::Foundation::RECT;

use crate::canvas::Canvas;
use crate::sprites::SpriteId;
use crate::theme::{Theme, W_MEDIUM, W_STRONG};

/// 导航图标（16 单位网格，**亚像素**绘制：线宽 = 1.5 单位 × 缩放，不取整）。
/// 不用字体图标，保证 Win7/PE 一致；坐标为设备像素。
pub unsafe fn nav_icon(c: &Canvas, id: usize, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let gx = |v: f32| x as f32 + v * k;
    let gy = |v: f32| y as f32 + v * k;
    let w = (1.5 * k).max(1.0);

    match id {
        // 0 硬件信息：芯片（本体 + 每边两根引脚）
        0 => {
            c.round_stroke_f(gx(3.2), gy(3.2), 9.6 * k, 9.6 * k, 2.0 * k, color, w);
            for v in [6.0f32, 10.0] {
                c.line_f(gx(v), gy(1.8), gx(v), gy(3.2), color, w);
                c.line_f(gx(v), gy(12.8), gx(v), gy(14.2), color, w);
                c.line_f(gx(1.8), gy(v), gx(3.2), gy(v), color, w);
                c.line_f(gx(12.8), gy(v), gx(14.2), gy(v), color, w);
            }
        }
        // 1 系统安装：四宫格（撑满光学盒，与相邻图标同重）
        1 => {
            for (dx, dy) in [(2.4f32, 2.4f32), (8.6, 2.4), (2.4, 8.6), (8.6, 8.6)] {
                c.round_stroke_f(gx(dx), gy(dy), 5.0 * k, 5.0 * k, 1.2 * k, color, w);
            }
        }
        // 2 系统备份：盾牌 + 勾（盾形带曲线肩腰，不是六边形）
        2 => {
            let mut pb = tiny_skia::PathBuilder::new();
            pb.move_to(gx(8.0), gy(2.0));
            pb.line_to(gx(13.4), gy(4.1));
            pb.line_to(gx(13.4), gy(7.8));
            pb.cubic_to(gx(13.4), gy(11.0), gx(11.2), gy(13.4), gx(8.0), gy(14.4));
            pb.cubic_to(gx(4.8), gy(13.4), gx(2.6), gy(11.0), gx(2.6), gy(7.8));
            pb.line_to(gx(2.6), gy(4.1));
            pb.close();
            if let Some(path) = pb.finish() {
                c.stroke_path_f(&path, color, w);
            }
            c.polyline_f(
                &[(gx(5.6), gy(8.0)), (gx(7.2), gy(9.7)), (gx(10.6), gy(6.1))],
                color,
                w,
            );
        }
        // 3 镜像下载：下箭头 + 底座（箭头与底座同宽，视觉重量对齐邻居）
        3 => {
            c.line_f(gx(8.0), gy(2.4), gx(8.0), gy(10.4), color, w);
            c.polyline_f(
                &[(gx(4.4), gy(6.8)), (gx(8.0), gy(10.4)), (gx(11.6), gy(6.8))],
                color,
                w,
            );
            c.line_f(gx(2.8), gy(13.6), gx(13.2), gy(13.6), color, w);
        }
        // 4 制作启动盘：U 盘。插头必须是**方角开口 + 两个触点**——
        // 圆角闭合矩形会被看成挂锁锁环（旧版就是这个问题）。
        4 => {
            // 金属插头：三面开口（底边与本体共用），方角
            c.polyline_f(
                &[
                    (gx(5.6), gy(5.4)),
                    (gx(5.6), gy(1.8)),
                    (gx(10.4), gy(1.8)),
                    (gx(10.4), gy(5.4)),
                ],
                color,
                w,
            );
            // 插头里的两个触点
            c.line_f(gx(7.2), gy(2.9), gx(7.2), gy(4.1), color, w);
            c.line_f(gx(8.8), gy(2.9), gx(8.8), gy(4.1), color, w);
            // 本体
            c.round_stroke_f(gx(4.2), gy(5.4), 7.6 * k, 8.8 * k, 1.6 * k, color, w);
            // 工作指示灯
            c.line_f(gx(6.6), gy(11.6), gx(9.4), gy(11.6), color, w);
        }
        // 5 工具箱：带提手和锁扣的工具箱
        5 => {
            c.round_stroke_f(gx(2.4), gy(5.2), 11.2 * k, 8.4 * k, 1.6 * k, color, w);
            c.polyline_f(
                &[
                    (gx(5.6), gy(5.2)),
                    (gx(5.6), gy(3.2)),
                    (gx(10.4), gy(3.2)),
                    (gx(10.4), gy(5.2)),
                ],
                color,
                w,
            );
            c.line_f(gx(2.4), gy(8.8), gx(13.6), gy(8.8), color, w);
            c.round_stroke_f(gx(7.0), gy(7.8), 2.0 * k, 2.4 * k, 0.6 * k, color, w);
        }
        // 6 设置：三档滑杆（滑块错位分布）
        6 => {
            for (ly, kx) in [(4.6f32, 10.4f32), (8.0, 5.6), (11.4, 9.2)] {
                c.line_f(gx(2.6), gy(ly), gx(13.4), gy(ly), color, w);
                c.dot_f(gx(kx), gy(ly), 3.2 * k, color);
            }
        }
        // 7 关于：信息圆（必须显式匹配：未知 id 不能再冒充「关于」图标）
        7 => {
            let d = 12.4 * k;
            c.round_stroke_f(
                gx(8.0) - d / 2.0,
                gy(8.0) - d / 2.0,
                d,
                d,
                d / 2.0,
                color,
                w,
            );
            c.line_f(gx(8.0), gy(7.4), gx(8.0), gy(11.4), color, w);
            c.dot_f(gx(8.0), gy(4.9), 1.7 * k, color);
        }
        // 未知 id：不画（调用方传错/新增页面未配图标时不应错误显示成信息圆）。
        _ => {}
    }
}

/// NavItem（S2 软底）：高 38 · 圆角 7 · 图标 16 + 文字 14/500。
pub unsafe fn nav_item(
    c: &Canvas,
    t: &Theme,
    rc: &RECT,
    icon: usize,
    label: &str,
    active: bool,
    hovered: bool,
    pressed: bool,
) {
    let icon_sz = t.px(16);
    let icon_x = rc.left + 12;
    let icon_y = rc.top + (rc.bottom - rc.top - icon_sz) / 2;
    let text_x = icon_x + icon_sz + t.px(9);
    if active {
        c.round_rect(rc, t.accent_soft, t.accent_line, t.radius_nav);
        let bar = RECT {
            left: rc.left - t.nav_pad + 2,
            top: rc.top + 9,
            right: rc.left - t.nav_pad + 5,
            bottom: rc.bottom - 9,
        };
        c.round_rect(&bar, t.accent, t.accent, 2);
        nav_icon(c, icon, icon_x, icon_y, icon_sz, t.accent);
        let sz = c.measure(label, t.font_body, W_STRONG);
        let y = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
        c.text(text_x, y, label, t.accent, t.font_body, W_STRONG);
    } else {
        if hovered && !pressed {
            // 带阴影浮起的烘焙位图。
            c.sprite(SpriteId::NavHover, rc);
        }
        let color = if hovered { t.ink } else { t.ink2 };
        nav_icon(c, icon, icon_x, icon_y, icon_sz, color);
        let sz = c.measure(label, t.font_body, W_MEDIUM);
        let y = rc.top + (rc.bottom - rc.top - sz.cy) / 2;
        c.text(text_x, y, label, color, t.font_body, W_MEDIUM);
    }
}

/// 状态小图标。全部矢量绘制，不依赖任何字体——
/// PE 里没有 `seguisym.ttf`，用字符画 ✓ / ✕ 会直接变空白。
#[derive(Clone, Copy)]
pub enum StateIcon {
    Check,
    Cross,
    Warn,
    Lock,
}

/// 16 单位网格，线性笔触（与导航图标同一套语言）。
pub unsafe fn state_icon(c: &Canvas, kind: StateIcon, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 16.0;
    let gx = |v: f32| x as f32 + v * k;
    let gy = |v: f32| y as f32 + v * k;
    let w = (1.8 * k).max(1.0);
    match kind {
        StateIcon::Check => c.polyline_f(
            &[(gx(3.4), gy(8.4)), (gx(6.6), gy(11.6)), (gx(12.8), gy(4.6))],
            color,
            w,
        ),
        StateIcon::Cross => {
            c.line_f(gx(4.6), gy(4.6), gx(11.4), gy(11.4), color, w);
            c.line_f(gx(11.4), gy(4.6), gx(4.6), gy(11.4), color, w);
        }
        StateIcon::Warn => {
            c.polyline_f(
                &[
                    (gx(8.0), gy(2.6)),
                    (gx(14.2), gy(13.4)),
                    (gx(1.8), gy(13.4)),
                    (gx(8.0), gy(2.6)),
                ],
                color,
                w,
            );
            c.line_f(gx(8.0), gy(6.8), gx(8.0), gy(10.2), color, w);
            c.dot_f(gx(8.0), gy(12.0), (1.6 * k).max(1.0), color);
        }
        StateIcon::Lock => {
            c.round_stroke_f(gx(3.6), gy(7.0), 8.8 * k, 6.6 * k, 1.4 * k, color, w);
            c.polyline_f(
                &[
                    (gx(5.4), gy(7.0)),
                    (gx(5.4), gy(4.8)),
                    (gx(8.0), gy(3.2)),
                    (gx(10.6), gy(4.8)),
                    (gx(10.6), gy(7.0)),
                ],
                color,
                w,
            );
        }
    }
}

/// 关于页线性图标（24 视框，按 s 缩放；与导航图标同一笔触）。
pub unsafe fn about_icon(c: &Canvas, id: usize, x: i32, y: i32, s: i32, color: u32) {
    let k = s as f32 / 24.0;
    let gx = |v: f32| x as f32 + v * k;
    let gy = |v: f32| y as f32 + v * k;
    let w = (1.6 * k).max(1.0);
    match id {
        // globe
        0 => {
            c.round_stroke_f(gx(3.0), gy(3.0), 18.0 * k, 18.0 * k, 9.0 * k, color, w);
            c.round_stroke_f(gx(8.5), gy(3.0), 7.0 * k, 18.0 * k, 3.5 * k, color, w);
            c.line_f(gx(3.0), gy(12.0), gx(21.0), gy(12.0), color, w);
        }
        // book / docs
        1 => {
            c.polyline_f(
                &[
                    (gx(4.0), gy(5.0)),
                    (gx(4.0), gy(19.0)),
                    (gx(9.0), gy(19.0)),
                    (gx(12.0), gy(17.0)),
                    (gx(15.0), gy(19.0)),
                    (gx(20.0), gy(19.0)),
                    (gx(20.0), gy(5.0)),
                    (gx(15.0), gy(5.0)),
                    (gx(12.0), gy(7.0)),
                    (gx(9.0), gy(5.0)),
                    (gx(4.0), gy(5.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(12.0), gy(7.0), gx(12.0), gy(17.0), color, w);
        }
        // feedback
        2 => {
            c.round_stroke_f(gx(3.0), gy(4.0), 18.0 * k, 12.0 * k, 2.0 * k, color, w);
            c.polyline_f(
                &[
                    (gx(7.0), gy(16.0)),
                    (gx(7.0), gy(20.0)),
                    (gx(11.0), gy(16.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(7.0), gy(9.0), gx(17.0), gy(9.0), color, w);
            c.line_f(gx(7.0), gy(12.0), gx(13.0), gy(12.0), color, w);
        }
        // discussion
        3 => {
            c.round_stroke_f(gx(2.5), gy(4.0), 13.0 * k, 10.0 * k, 2.0 * k, color, w);
            c.polyline_f(
                &[
                    (gx(6.0), gy(14.0)),
                    (gx(6.0), gy(17.0)),
                    (gx(9.0), gy(14.0)),
                ],
                color,
                w,
            );
            c.round_stroke_f(gx(8.5), gy(9.0), 13.0 * k, 10.0 * k, 2.0 * k, color, w);
            c.polyline_f(
                &[
                    (gx(16.0), gy(19.0)),
                    (gx(16.0), gy(22.0)),
                    (gx(13.0), gy(19.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(12.0), gy(13.0), gx(18.0), gy(13.0), color, w);
        }
        // changelog / clock
        4 => {
            c.round_stroke_f(gx(3.0), gy(3.0), 18.0 * k, 18.0 * k, 9.0 * k, color, w);
            c.line_f(gx(12.0), gy(7.0), gx(12.0), gy(12.0), color, w);
            c.line_f(gx(12.0), gy(12.0), gx(15.5), gy(14.0), color, w);
        }
        // contributors
        5 => {
            c.round_stroke_f(gx(7.0), gy(4.0), 6.0 * k, 6.0 * k, 3.0 * k, color, w);
            c.polyline_f(
                &[
                    (gx(3.0), gy(20.0)),
                    (gx(3.0), gy(16.0)),
                    (gx(6.0), gy(14.0)),
                    (gx(10.0), gy(14.0)),
                    (gx(13.0), gy(16.0)),
                    (gx(13.0), gy(20.0)),
                ],
                color,
                w,
            );
            c.round_stroke_f(gx(15.0), gy(5.0), 5.0 * k, 5.0 * k, 2.5 * k, color, w);
            c.polyline_f(
                &[
                    (gx(14.0), gy(14.0)),
                    (gx(18.0), gy(14.0)),
                    (gx(21.0), gy(17.0)),
                    (gx(21.0), gy(20.0)),
                ],
                color,
                w,
            );
        }
        // brackets
        6 | 10 => {
            c.polyline_f(
                &[
                    (gx(10.0), gy(3.0)),
                    (gx(6.0), gy(3.0)),
                    (gx(6.0), gy(9.0)),
                    (gx(4.0), gy(12.0)),
                    (gx(6.0), gy(15.0)),
                    (gx(6.0), gy(21.0)),
                    (gx(10.0), gy(21.0)),
                ],
                color,
                w,
            );
            c.polyline_f(
                &[
                    (gx(14.0), gy(3.0)),
                    (gx(18.0), gy(3.0)),
                    (gx(18.0), gy(9.0)),
                    (gx(20.0), gy(12.0)),
                    (gx(18.0), gy(15.0)),
                    (gx(18.0), gy(21.0)),
                    (gx(14.0), gy(21.0)),
                ],
                color,
                w,
            );
        }
        // download
        7 => {
            c.line_f(gx(12.0), gy(3.0), gx(12.0), gy(15.0), color, w);
            c.polyline_f(
                &[
                    (gx(8.0), gy(11.0)),
                    (gx(12.0), gy(15.0)),
                    (gx(16.0), gy(11.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(4.0), gy(20.0), gx(20.0), gy(20.0), color, w);
        }
        // archive
        8 => {
            c.round_stroke_f(gx(3.0), gy(6.0), 18.0 * k, 14.0 * k, 2.0 * k, color, w);
            c.line_f(gx(3.0), gy(10.0), gx(21.0), gy(10.0), color, w);
            c.line_f(gx(9.0), gy(6.0), gx(9.0), gy(3.5), color, w);
            c.line_f(gx(15.0), gy(6.0), gx(15.0), gy(3.5), color, w);
            c.line_f(gx(9.0), gy(15.0), gx(15.0), gy(15.0), color, w);
        }
        // window
        9 => {
            c.round_stroke_f(gx(3.5), gy(4.5), 17.0 * k, 15.0 * k, 1.5 * k, color, w);
            c.line_f(gx(3.5), gy(9.0), gx(20.5), gy(9.0), color, w);
            c.line_f(gx(9.0), gy(9.0), gx(9.0), gy(19.5), color, w);
        }
        // info
        11 => {
            c.round_stroke_f(gx(3.0), gy(3.0), 18.0 * k, 18.0 * k, 9.0 * k, color, w);
            c.line_f(gx(12.0), gy(11.0), gx(12.0), gy(16.0), color, w);
            c.dot_f(gx(12.0), gy(8.0), 2.0 * k, color);
        }
        // chip
        12 => {
            c.round_stroke_f(gx(7.0), gy(7.0), 10.0 * k, 10.0 * k, 1.5 * k, color, w);
            for v in [9.0f32, 15.0] {
                c.line_f(gx(v), gy(4.0), gx(v), gy(7.0), color, w);
                c.line_f(gx(v), gy(17.0), gx(v), gy(20.0), color, w);
                c.line_f(gx(4.0), gy(v), gx(7.0), gy(v), color, w);
                c.line_f(gx(17.0), gy(v), gx(20.0), gy(v), color, w);
            }
        }
        // pen / vector
        13 => {
            c.polyline_f(
                &[
                    (gx(4.0), gy(20.0)),
                    (gx(6.0), gy(14.0)),
                    (gx(16.0), gy(4.0)),
                    (gx(20.0), gy(8.0)),
                    (gx(10.0), gy(18.0)),
                    (gx(4.0), gy(20.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(14.0), gy(6.0), gx(18.0), gy(10.0), color, w);
        }
        // type
        14 => {
            c.line_f(gx(5.0), gy(6.0), gx(19.0), gy(6.0), color, w);
            c.line_f(gx(12.0), gy(6.0), gx(12.0), gy(19.0), color, w);
            c.line_f(gx(8.0), gy(19.0), gx(16.0), gy(19.0), color, w);
        }
        // file
        15 => {
            c.polyline_f(
                &[
                    (gx(6.0), gy(3.0)),
                    (gx(14.0), gy(3.0)),
                    (gx(19.0), gy(8.0)),
                    (gx(19.0), gy(21.0)),
                    (gx(6.0), gy(21.0)),
                    (gx(6.0), gy(3.0)),
                ],
                color,
                w,
            );
            c.polyline_f(
                &[
                    (gx(14.0), gy(3.0)),
                    (gx(14.0), gy(8.0)),
                    (gx(19.0), gy(8.0)),
                ],
                color,
                w,
            );
            c.line_f(gx(9.0), gy(12.0), gx(16.0), gy(12.0), color, w);
            c.line_f(gx(9.0), gy(16.0), gx(16.0), gy(16.0), color, w);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::HDC;

    fn render_nav(id: usize) -> Vec<u8> {
        unsafe {
            let c = Canvas::begin(HDC(std::ptr::null_mut()), 32, 32, 96);
            c.fill(
                &RECT {
                    left: 0,
                    top: 0,
                    right: 32,
                    bottom: 32,
                },
                0xFFFFFF,
            );
            nav_icon(&c, id, 4, 4, 24, 0x000000);
            c.test_rgba()
        }
    }

    #[test]
    fn only_id_7_renders_the_about_nav_icon() {
        let about = render_nav(7);
        assert!(about
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] != 255 || p[1] != 255 || p[2] != 255));
        for unknown in [8usize, 9, 42, usize::MAX] {
            let px = render_nav(unknown);
            assert!(
                px.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| p[0] == 255 && p[1] == 255 && p[2] == 255),
                "未知 nav id {unknown} 不应回退成关于图标"
            );
        }
    }
}
