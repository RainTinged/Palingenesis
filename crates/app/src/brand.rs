//! 品牌标记（logo）：标题栏 / 侧栏 / 关于页共用同一份内嵌位图。
//!
//! 设计稿是 256×256 透明底单色标记（外环 + 内部 P/R 造型，多段曲率 + 缺口），
//! 手搓矢量难以忠实还原，因此走「内嵌 PNG → 按目标尺寸双三次重采样 → 着色」，
//! 与项目已有的位图精灵管线同一思路，高 DPI 下也不会糊。

use palingenesis_ui::canvas::Canvas;
use windows::Win32::Foundation::RECT;

/// 设计稿原图：256×256，透明底，纯黑（着色时整体替换成 Theme 颜色）。
const MARK_PNG: &[u8] = include_bytes!("../assets/brand-mark.png");

/// 在 `(x, y)` 处按边长 `size` 绘制品牌标记。
pub fn mark(c: &Canvas, x: i32, y: i32, size: i32, color: u32) {
    c.icon_png(
        MARK_PNG,
        &RECT {
            left: x,
            top: y,
            right: x + size,
            bottom: y + size,
        },
        color,
    );
}
