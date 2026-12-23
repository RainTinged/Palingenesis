//! 系统主题探测与窗口深色标题栏适配（Win10/11）。
//!
//! 约束：
//! - 所有 Win8+/Win10+ API（RtlGetVersion / DwmSetWindowAttribute / DwmGetColorizationColor）
//!   都必须运行时 `LoadLibraryW` + `GetProcAddress` 动态解析，绝不能静态导入，保持 Win7 兼容。
//! - Windows 7 上不支持深浅色模式与系统强调色，统一返回浅色 / 无强调色。
//! - 仅在主线程调用；不缓存，调用方把结果存入 `AppState::sys_theme`。

use palingenesis_ui::theme;

use windows::core::{PCWSTR, s};
use windows::Win32::Foundation::{BOOL, FreeLibrary, HWND};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};

/// 系统当前的外观信息。`accent` 为 COLORREF 布局（0x00BBGGRR）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SystemTheme {
    /// 系统「应用模式」是否为深色（Win10 1903+ 起才有意义）。
    pub dark: bool,
    /// 系统强调色；Win7 / 读不到 / 纯黑时为 None（使用主题默认强调色）。
    pub accent: Option<u32>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 读取 HKCU 下某个 DWORD 值。
fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    let sk = wide(subkey);
    let mut h = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sk.as_ptr()),
            0,
            KEY_READ,
            &mut h,
        )
    };
    if r.is_err() {
        return None;
    }
    let nw = wide(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut data = [0u8; 4];
    let mut len = data.len() as u32;
    let r = unsafe {
        RegQueryValueExW(
            h,
            PCWSTR(nw.as_ptr()),
            None,
            Some(&mut ty),
            Some(data.as_mut_ptr()),
            Some(&mut len),
        )
    };
    let _ = unsafe { RegCloseKey(h) };
    if r.is_ok() && ty == REG_DWORD && len >= 4 {
        Some(u32::from_le_bytes(data))
    } else {
        None
    }
}

/// 当前 Windows 构建号；取不到返回 0。
unsafe fn os_build() -> u32 {
    #[repr(C)]
    struct RtlOsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        csd: [u16; 128],
    }
    let (ntdll, owned) = match GetModuleHandleW(windows::core::w!("ntdll.dll")) {
        Ok(h) => (h, false),
        Err(_) => match LoadLibraryW(windows::core::w!("ntdll.dll")) {
            Ok(h) => (h, true),
            Err(_) => return 0,
        },
    };
    let Some(f) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
        if owned {
            let _ = FreeLibrary(ntdll);
        }
        return 0;
    };
    let f: unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32 = std::mem::transmute(f);
    let mut info = RtlOsVersionInfoW {
        size: std::mem::size_of::<RtlOsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        csd: [0; 128],
    };
    let build = if f(&mut info) == 0 { info.build } else { 0 };
    if owned {
        let _ = FreeLibrary(ntdll);
    }
    build
}

/// 注册表 AccentColor 是 ABGR（0xAABBGGRR），转成主题使用的 COLORREF（0x00BBGGRR）。
fn accent_registry_colorref(v: u32) -> Option<u32> {
    let r = (v & 0xFF) as u8;
    let g = ((v >> 8) & 0xFF) as u8;
    let b = ((v >> 16) & 0xFF) as u8;
    if r == 0 && g == 0 && b == 0 {
        None
    } else {
        Some(theme::rgb(r, g, b))
    }
}

/// DwmGetColorizationColor 返回 0xAARRGGBB（部分系统 A=0），忽略 alpha、取低 24 位 RGB。
fn colorization_argb_to_colorref(v: u32) -> Option<u32> {
    let r = ((v >> 16) & 0xFF) as u8;
    let g = ((v >> 8) & 0xFF) as u8;
    let b = (v & 0xFF) as u8;
    if r == 0 && g == 0 && b == 0 {
        None
    } else {
        Some(theme::rgb(r, g, b))
    }
}

/// DwmGetColorizationColor 兜底（动态加载，Win7 也可用但上层只在 Win10+ 才调用）。
unsafe fn dwm_fallback_accent() -> Option<u32> {
    let dwm = open_dwm()?;
    let f = GetProcAddress(dwm.0, s!("DwmGetColorizationColor"));
    let out = f.and_then(|f| {
        let f: unsafe extern "system" fn(*mut u32, *mut BOOL) -> i32 = std::mem::transmute(f);
        let mut color = 0u32;
        let mut opaque = BOOL(0);
        if f(&mut color, &mut opaque) == 0 {
            colorization_argb_to_colorref(color)
        } else {
            None
        }
    });
    if dwm.1 {
        let _ = FreeLibrary(dwm.0);
    }
    out
}

/// 打开 dwmapi.dll：优先取已加载的模块，避免反复引用计数；返回 (模块句柄, 是否由本次加载)。
unsafe fn open_dwm() -> Option<(windows::Win32::Foundation::HMODULE, bool)> {
    if let Ok(h) = GetModuleHandleW(windows::core::w!("dwmapi.dll")) {
        return Some((h, false));
    }
    let dwm_path = wide(&palingenesis_core::system32("dwmapi.dll"));
    let h = LoadLibraryW(PCWSTR(dwm_path.as_ptr())).ok()?;
    if h.is_invalid() {
        None
    } else {
        Some((h, true))
    }
}

/// 查询系统当前应用模式与强调色。Win7（build < 10240）返回浅色 / 无强调色。
pub(crate) fn system_theme() -> SystemTheme {
    unsafe {
        if os_build() < 10240 {
            return SystemTheme::default();
        }
        let dark = reg_dword(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "AppsUseLightTheme",
        )
        .map(|v| v == 0)
        .unwrap_or(false);
        let accent = reg_dword(r"Software\Microsoft\Windows\DWM", "AccentColor")
            .and_then(accent_registry_colorref)
            .or_else(|| dwm_fallback_accent());
        SystemTheme { dark, accent }
    }
}

/// 让 DWM 标题栏 / 系统边框跟随深色模式。失败静默（Win7 / WinPE 无 dwmapi）。
pub(crate) unsafe fn apply_window_theme(hwnd: HWND, dark: bool) {
    let Some((dwm, owned)) = open_dwm() else {
        return;
    };
    if let Some(f) = GetProcAddress(dwm, s!("DwmSetWindowAttribute")) {
        let f: unsafe extern "system" fn(HWND, u32, *const std::ffi::c_void, u32) -> i32 =
            std::mem::transmute(f);
        let on: u32 = if dark { 1 } else { 0 };
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE（Win10 2004+），19 = 早期 Win10 的旧编号。
        let hr = f(hwnd, 20, &on as *const u32 as *const std::ffi::c_void, 4);
        if hr != 0 {
            let _ = f(hwnd, 19, &on as *const u32 as *const std::ffi::c_void, 4);
        }
    }
    if owned {
        let _ = FreeLibrary(dwm);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_accent_is_abgr() {
        // host 实测：AccentColor=0xFFC86F4E → RGB 4E/6F/C8
        let c = accent_registry_colorref(0xFFC8_6F4E).unwrap();
        assert_eq!(c, theme::rgb(0x4E, 0x6F, 0xC8));
        assert_eq!(accent_registry_colorref(0), None);
        assert_eq!(accent_registry_colorref(0xFF00_0000), None);
    }

    #[test]
    fn colorization_color_ignores_alpha() {
        assert_eq!(
            colorization_argb_to_colorref(0x004E_6FC8),
            Some(theme::rgb(0x4E, 0x6F, 0xC8))
        );
        assert_eq!(
            colorization_argb_to_colorref(0xFF12_3456),
            Some(theme::rgb(0x12, 0x34, 0x56))
        );
        assert_eq!(colorization_argb_to_colorref(0), None);
    }
}
