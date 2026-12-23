# Palingenesis

用 Rust 编写的 Windows 系统重装工具，提供从硬件检查、镜像准备、备份到系统部署的本地图形化流程。

> 当前版本：v0.1.0-preview.6。部署会清空目标分区，请先在测试虚拟机或测试盘验证后再用于重要数据。

![硬件信息页](assets/screenshots/hardware.png)

## 功能

- **硬件信息**：查看系统、处理器、内存、固件、磁盘与分区布局。
- **系统安装**：五步向导——选择镜像 → 选择目标 → 获取 PE → 确认 → 部署，支持 Windows 7 SP1 到 Windows 11。
- **系统备份**：把 C: 系统分区打包为 WIM，重装后可回滚；备份只读取源分区。
- **镜像下载**：从 HTTPS 镜像源下载；有官方哈希时校验 SHA-256，没有哈希时明确标注“未校验”。
- **制作启动盘**：用 PE 镜像制作可启动 U 盘，支持重启进入 PE 并在 PE 内继续部署。
- **高级选项**：驱动自动匹配、自定义驱动、无人值守、安装后清理其他磁盘等。
- **无人值守**：高级选项中的总开关；开启后自动跳过 OOBE 首次设置并一次性自动登录（用户名留空或填 `Administrator` 时按该账户创建本地管理员）。关闭时计算机名、用户名、密码不可用。与「跳过 Win11 联网账户要求」二选一。
- **PE 内续跑**：重启进入 PE 后，按任务文件继续完成剩余部署步骤。

## 使用流程

1. 下载并解压发布包（或按下方说明从源码构建），以管理员身份运行 `palingenesis.exe`。
2. 在「硬件信息」确认机器、磁盘和分区状态。
3. 在「系统安装」按向导选择镜像和目标分区，准备 PE。
4. 核对确认页选项后开始部署；按提示重启进入 PE 完成剩余步骤。
5. 完成后重启进入新系统。

> 部署会清空目标分区上的数据。开始前请确认重要资料已有备份，并先在测试环境中验证。

## 系统要求

- 默认发布的程序面向 Windows 10 / 11 宿主环境。
- 安装目标覆盖 Windows 7 SP1 到 Windows 11。
- 发布包不要求预装 VC++ 运行库：主程序静态链接 MSVC CRT，wimlib 仅依赖 Windows 自带的 `msvcrt.dll` 等系统组件。
- 需要管理员权限；写盘、挂载镜像和修改启动项都依赖管理员权限。

## 构建

```powershell
cargo build --workspace
cargo run -p palingenesis
```

正式构建：

```powershell
cargo build --locked --release -p palingenesis
```

产物在 `target\release\palingenesis.exe`。项目使用 `rust-toolchain.toml` 中固定的 Rust 版本。
`.cargo/config.toml` 为 MSVC 目标开启 `+crt-static`。发布前运行 `scripts\check-runtime-deps.ps1` 检查 PE 导入表，防止重新引入 VCRUNTIME/UCRT 依赖。

### 检查

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
.\scripts\check-runtime-deps.ps1
```

### Windows 7 宿主构建

默认构建包含 Windows 8/10 才有的 API，不能在 Windows 7 上直接启动。Windows 7 宿主需使用 tier-3 目标构建：

```powershell
$env:RUSTC_BOOTSTRAP = 1
cargo build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
```

产物在 `target\x86_64-win7-windows-msvc\release\`，工具文件需放在 exe 同级目录。该目标同样静态链接 CRT，无需安装 VC++ 运行库。

### 发布打包

```powershell
.\scripts\package.ps1
# 可选参数：-Tag test-xxx / -SkipBuild / -NoZip
```

输出到 `dist\Palingenesis-win64-<tag>\` 及同名 `.zip`。脚本会校验 `Drivers\manifest.json` 中随包驱动的大小与 SHA-256。完整打包还需要本地 `docs\release` 素材（当前未随本仓库上传）。

## 项目结构

```text
crates/
├── app/      应用入口、Win32 平台层（platform/）、页面（screens/）、状态（state/）
├── core/     核心逻辑：硬件探测、镜像扫描、下载、备份、PE 引导与部署
└── ui/       设计令牌、CPU 画布、文本引擎与公共控件
drivers/      随包驱动（manifest.json 校验、Builtin 内置驱动、User 用户驱动目录）
vendor/       随包工具（aria2、wimlib）
scripts/      发布打包脚本 package.ps1
.github/      Windows CI
```

## 当前状态

项目处于 Preview 阶段，核心流程可运行，但仍在真实环境验证中。Windows 7 宿主、U 盘写入和 PE 启动等组合请先在测试环境中验证。

## 许可证

Palingenesis 采用 **PolyForm Noncommercial License 1.0.0**，许可全文与版权保留声明见 [`LICENSE`](LICENSE)。该许可属于源代码公开（source-available）许可，并非 OSI 认可的开源许可证。

- 允许个人学习、研究、测试及其他非商业用途；
- 允许修改和分发，但须保留许可条款、`Required Notice` 版权声明，并附上许可副本或许可 URL；
- 禁止任何商业用途；商业授权需另行联系版权人。

第三方组件与随包驱动不适用本项目的 PolyForm NC 许可，仍按各自的许可授权：

- `aria2c.exe`：GPL-2.0-or-later，作为独立外部进程调用，不与主程序链接；
- `wimlib`：`libwim-15.dll` 为 LGPL-2.1-or-later（运行时动态加载），`wimlib-imagex.exe` 为 GPL-3.0-or-later（独立外部进程）；
- Rust 依赖：均为 MIT / Apache-2.0 / BSD / Zlib / 0BSD / Unlicense 等宽松许可；
- `drivers/` 中的随包驱动：仍受 Microsoft / 各硬件厂商原始许可约束，详见 `drivers/README.txt` 及各包 `NOTICE.txt` / 许可证文件。

第三方组件的许可文本与来源说明保留在 `vendor/` 和 `drivers/`，发布包会随附到 `Licenses/`：

- Rust/Cargo 依赖的完整版权与许可声明见 [`THIRD-PARTY-NOTICES.txt`](THIRD-PARTY-NOTICES.txt)
  （由 `scripts/generate-third-party-notices.ps1` 依据 `Cargo.lock` 生成，覆盖 Windows x64 构建的全部 Cargo 依赖）；
- 发布包 `Licenses/` 中同时包含 `Palingenesis-LICENSE.txt`、`aria2-*`、`wimlib-*` 与
  `Rust-THIRD-PARTY-NOTICES.txt`；随包驱动保留其原始目录结构与许可/来源说明。

### 第三方源码获取（书面要约）

aria2、wimlib 均为未修改的上游版本（wimlib 仅按 `vendor/wimlib/README.md` 记录的参数重编译），
对应源码可从各自上游及本项目源码仓库获取：

- Palingenesis 完整源码：<https://github.com/RainTinged/Palingenesis>
- aria2 1.37.0 源码：<https://github.com/aria2/aria2/releases/tag/release-1.37.0>
- wimlib 1.14.5 源码：<https://wimlib.net/downloads/wimlib-1.14.5.tar.gz>
  （SHA-256 `84221A3ABD5B91228F15F8E6065C335A336237B5738197B75BF419EEA561A194`）

依据 GPL-2.0 §3、GPL-3.0 §6 与 LGPL-2.1 §6(c)，本项目随每个发布包提供有效期至少三年的书面要约：
若无法从上述地址获取，可通过 <https://github.com/RainTinged/Palingenesis/issues> 索取对应源码，
我们将在合理期限内免费提供或给出同等可访问的下载地址。`libwim-15.dll` 的 SHA-256 校验与 LGPL
源码提供方式的详细说明见 `vendor/wimlib/README.md`。
