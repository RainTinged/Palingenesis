# wimlib（第三方）

- 版本：**1.14.5**（2026-01-29 发布）
- 许可：
  - `libwim` 为 **LGPL-2.1-or-later**（见 `COPYING.LGPL.txt`，`COPYING.txt` 为总说明）
  - `wimlib-imagex` 为 **GPL-3.0-or-later**（见 `COPYING.GPLv3.txt`）

## 本项目重建

上游 Windows 预编译包的 `libwim-15.dll` 与 `wimlib-imagex.exe` 依赖 UCRT
（`api-ms-win-crt-*.dll`）。当前随包产物已用官方源码重建，去除了 UCRT/VC++
运行库依赖；不再使用上游预编译二进制。

- 官方源码：<https://wimlib.net/downloads/wimlib-1.14.5.tar.gz>
  （SHA-256 `84221A3ABD5B91228F15F8E6065C335A336237B5738197B75BF419EEA561A194`）
- 构建环境：MSYS2 基础环境 20261216，MinGW-w64 GCC 16.2.0（MINGW64）
- 构建参数：`CC="x86_64-w64-mingw32-gcc -mcrtdll=msvcrt -static-libgcc"`；
  `./configure --host=x86_64-w64-mingw32 --disable-static CFLAGS="-O2"
  LDFLAGS="-static-libgcc -Wl,-Bstatic -lwinpthread -Wl,-Bdynamic"`；
  `make -j8`，再用 `strip` 去符号。
- 重建产物只依赖 Windows 自带系统 DLL（`msvcrt.dll`、`kernel32.dll`、
  `advapi32.dll`、`user32.dll`、`ntdll.dll` 等），不依赖
  `VCRUNTIME140.dll`、`ucrtbase.dll` 或 `api-ms-win-crt-*`。
- 产物 SHA-256：
  - `libwim-15.dll`（507,530 B）：`7AC29989299F434854B393662B7E4C5CB4E38E41CE56239EC6D3A2A4698EDB2C`
  - `wimlib-imagex.exe`（131,584 B）：`36A95DBFE6401365A733046596F467175CF510574BC00F905574A51A24A9E949`

## 用法

由 `crates/app/build.rs` 在构建时复制到 exe 同目录的 `Tools\`：

1. `libwim-15.dll`：`crates/core/src/wim.rs` 用 `LoadLibraryW` + `GetProcAddress` 动态加载，只读 WIM/ESD 元数据；
2. `wimlib-imagex.exe`：`crates/core/src/backup.rs` 作为真实捕获/应用引擎，支持 `--snapshot`（VSS）与真实进度输出；
   它动态加载同目录的 `libwim-15.dll`。
3. 开发期也回退到仓库的 `vendor/wimlib/`。

## 分发注意

- Palingenesis 主程序采用 PolyForm Noncommercial 1.0.0；wimlib 为独立第三方组件，按自身 LGPL-2.1-or-later / GPL-3.0-or-later 许可授权，不被主程序许可覆盖。
- `libwim-15.dll` 必须保持为独立、可替换的 DLL；不要把它静态链接进主程序、改名或嵌入资源。
  主程序通过 `LoadLibraryW` 动态加载它，以满足 LGPL-2.1 「可重链接」要求。
  重建只改变 wimlib 自身链接系统运行库的方式，不改变 libwim 与主程序的分发边界。
- `wimlib-imagex.exe` 作为独立外部进程运行，不与主程序链接。
- 随包附 `COPYING.LGPL.txt` 与 `COPYING.GPLv3.txt`；重新分发时保留本说明与源码获取方式。
- 后续升级 wimlib 后，运行 `scripts\check-runtime-deps.ps1`，不得重新引入 VC++/UCRT 依赖。

## 不支持

- **加密 ESD**：wimlib 自己解不开（MediaCreationTool 的部分加密 ESD 需要先解密）。
