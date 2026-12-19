//! 运行环境检测：是否在 WinPE / WinRE 中运行。

use windows::core::w;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ};

/// 检测是否运行在 WinPE/WinRE 中。
/// WinPE 会在 `HKLM\SYSTEM\CurrentControlSet\Control\MiniNT` 留下标记键。
pub fn is_winpe() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Control\\MiniNT"),
            0,
            KEY_READ,
            &mut key,
        );
        if status == ERROR_SUCCESS {
            let _ = RegCloseKey(key);
            true
        } else {
            false
        }
    }
}