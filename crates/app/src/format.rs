//! 容量 / 字节数的统一展示文案（screens、hardware、state 共用，避免三份漂移）。

const GI: f64 = 1024.0 * 1024.0 * 1024.0;

/// 容量文案：`<1 GB` 用 MB，`≥1 GB` 用整数 GB（与资源管理器一致，GiB 口径）。
pub fn cap_text(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.0} GB", bytes as f64 / GI)
    } else if bytes >= 1 << 20 {
        format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{bytes} B")
    }
}

/// 下载/写入字节数：GB、MB 都保留一位小数（1.1 GB 不再显示成 1 GB）。
pub fn bytes_text(bytes: u64) -> String {
    let one = |v: f64| {
        let s = format!("{v:.1}");
        s.strip_suffix(".0").map(|x| x.to_string()).unwrap_or(s)
    };
    if bytes >= 1 << 30 {
        format!("{} GB", one(bytes as f64 / GI))
    } else if bytes >= 1 << 20 {
        format!("{} MB", one(bytes as f64 / (1024.0 * 1024.0)))
    } else {
        format!("{bytes} B")
    }
}

/// 内存/合计用一位小数。
pub fn gib1(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GI)
}
