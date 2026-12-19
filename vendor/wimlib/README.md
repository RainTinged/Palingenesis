# wimlib（第三方）

- 版本：**1.14.5**（2026-01-29 发布）
- 来源：<https://wimlib.net/downloads/wimlib-1.14.5-windows-x86_64-bin.zip>
- 文件：
  - `libwim-15.dll`（x64，497,678 B，SHA-256 `BA853EE1E3FC5F5798581F02E8E066BA07A0A2375F0BF444FE981431FD508495`）
  - `wimlib-imagex.exe`（x64，112,654 B，SHA-256 `34C0C4165591AD1F592837ED99D08273C58D6ED3FE0ED6360CF34E7B0739B353`）
- 许可：
  - `libwim` 为 **LGPL-2.1-or-later**（见 `COPYING.LGPL.txt`；`COPYING.txt` 为总说明）
  - `wimlib-imagex` 为 **GPL-3.0-or-later**（见 `COPYING.GPLv3.txt`）

## 用法

由 `crates/app/build.rs` 在构建时复制到 exe 同目录：

1. `libwim-15.dll`：`crates/core/src/wim.rs` 用 `LoadLibraryW` + `GetProcAddress` 动态加载，只读 WIM/ESD 元数据；
2. `wimlib-imagex.exe`：`crates/core/src/backup.rs` 作为真实捕获/应用引擎，支持 `--snapshot`（VSS）与真实进度输出。
3. 开发期也回退到仓库的 `vendor/wimlib/`。

## 分发注意

本项目为 GPL-3.0-or-later，与 LGPL-2.1 / GPL-3.0 兼容。分发时：

- 把 `libwim-15.dll` 和 `wimlib-imagex.exe` 放在 exe 同目录（**动态链接**，用户可自行替换，满足 LGPL「可重链接」要求）；
- 随包附 `COPYING.LGPL.txt` 与 `COPYING.GPLv3.txt`；
- 不要静态链接或把 DLL 改名嵌入资源。

## 不支持

- **加密 ESD**：wimlib 自己解不开（MediaCreationTool 的部分加密 ESD 需要先解密）。
