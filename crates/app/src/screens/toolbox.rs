//! 工具箱页（占位：仅展示「敬请期待」空态，不提供尚未实现的工具入口）。

use super::*;

pub(super) unsafe fn toolbox(app: &mut AppState, c: &Canvas, t: &Theme, w: i32) -> i32 {
    let mut y = head(app, c, t, w, 0, "工具箱", PAGES[PAGE_TOOLBOX].1);
    y += pxv(t, 4);

    let tile = pxv(t, 72);
    let icon = pxv(t, 34);
    let pad_top = pxv(t, 34);
    let gap_tile = pxv(t, 18);
    let gap_title = pxv(t, 8);
    let pad_bottom = pxv(t, 38);
    let title_size = pxv(t, 20);
    let desc_size = t.font_caption;
    let title = "敬请期待";
    let desc = "工具箱正在筹备中，后续会陆续加入更多实用功能。";
    let title_h = c.measure(title, title_size, W_STRONG).cy;
    let desc_h = c.measure("汉", desc_size, W_BODY).cy;
    let h = pad_top + tile + gap_tile + title_h + gap_title + desc_h + pad_bottom;

    let card = rc(0, y, w, h);
    c.sprite(SpriteId::Card, &card);

    // 居中工具箱图标：沿用左侧导航的工具箱线性图标，放在强调色软底上。
    let tile_x = (w - tile) / 2;
    let tile_y = y + pad_top;
    c.round_rect(
        &rc(tile_x, tile_y, tile, tile),
        t.accent_soft,
        t.accent_line,
        pxv(t, 20),
    );
    icons::nav_icon(
        c,
        5,
        tile_x + (tile - icon) / 2 + app.origin_x,
        tile_y + (tile - icon) / 2 + app.origin_y,
        icon,
        t.accent,
    );

    let title_y = tile_y + tile + gap_tile;
    c.text_center(
        &rc(0, title_y, w, title_h),
        title,
        t.ink,
        title_size,
        W_STRONG,
    );

    let desc_y = title_y + title_h + gap_title;
    let side = pxv(t, 32);
    c.text_center(
        &rc(side, desc_y, (w - side * 2).max(0), desc_h),
        desc,
        t.ink3,
        desc_size,
        W_BODY,
    );

    y + h
}
