//! UI 层：设计令牌（Theme）+ GDI 画布抽象 + 控件。
//! 纪律：所有控件只从 Theme 取颜色/圆角/间距/字号，不允许私自绘制。

mod cache;
pub mod canvas;
pub mod gdi;
pub mod icons;
pub mod sprites;
pub mod text;
pub mod theme;
pub mod widgets;
