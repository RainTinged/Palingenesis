//! 运行环境检测：是否在 WinPE / WinRE 中运行。

use windows::core::w;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
};

/// 检测是否运行在 WinPE/WinRE 中。
/// 主依据：WinPE 会在 `HKLM\SYSTEM\CurrentControlSet\Control\MiniNT` 留下标记键。
/// 备选依据：部分定制 PE 会删除 MiniNT 键，但仍有 WinPE 专属的系统组件/启动脚本。
pub fn is_winpe() -> bool {
    let marked = unsafe {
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
    };
    if marked {
        return true;
    }
    // 不靠 X: 盘符或可伪造的环境变量单独判断，只认 WinPE 专属文件。
    let Some(system_root) = std::env::var_os("SystemRoot") else {
        return false;
    };
    winpe_shell_marker_in(&std::path::Path::new(&system_root).join("System32"))
}

/// System32 下是否存在 WinPE 专属的系统组件 / 启动脚本。
fn winpe_shell_marker_in(sys32: &std::path::Path) -> bool {
    [
        "winpeshl.exe",
        "winpeshl.ini",
        "pecmd.ini",
        "wpeinit.exe",
        "wpeutil.exe",
        "startnet.cmd",
    ]
    .iter()
    .any(|name| sys32.join(name).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winpe_shell_marker_only_accepts_pe_exclusive_files() {
        let base = std::env::temp_dir().join(format!("pal-env-winpe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sys32 = base.join("System32");
        std::fs::create_dir_all(&sys32).unwrap();
        assert!(
            !winpe_shell_marker_in(&sys32),
            "空的 System32 不能误判成 WinPE"
        );
        std::fs::write(sys32.join("kernel32.dll"), b"not a real dll").unwrap();
        assert!(
            !winpe_shell_marker_in(&sys32),
            "普通系统文件不能当成 PE 标记"
        );
        std::fs::write(sys32.join("pecmd.ini"), b"PE shell").unwrap();
        assert!(
            winpe_shell_marker_in(&sys32),
            "pecmd.ini 是 FirPE 等定制 PE 的专属启动脚本"
        );
        let _ = std::fs::remove_file(sys32.join("pecmd.ini"));
        std::fs::write(sys32.join("winpeshl.exe"), b"MZ").unwrap();
        assert!(
            winpe_shell_marker_in(&sys32),
            "winpeshl.exe 是标准 WinPE 的专属组件"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
