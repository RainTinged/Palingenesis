<div align="center">
  <img src="crates/app/assets/brand-mark.png" width="96" alt="Palingenesis logo" />
  <h1>Palingenesis</h1>
  <p><strong>从硬件检查到系统部署，一处完成的 Windows 重装工具。</strong></p>
  <p>
    <img src="https://img.shields.io/badge/Platform-Windows%2010%20%7C%2011-0078D4?style=flat-square" alt="Platform: Windows 10/11" />
    <img src="https://img.shields.io/badge/Rust-1.100.1-000000?style=flat-square&logo=rust" alt="Rust 1.100.1" />
    <img src="https://img.shields.io/badge/Status-Preview-f59e0b?style=flat-square" alt="Status: Preview" />
    <img src="https://img.shields.io/badge/Tests-240%20passing-2ea44f?style=flat-square" alt="Tests: 240 passing" />
  </p>
  <p>
    <a href="#功能">功能</a> · <a href="#使用流程">使用流程</a> · <a href="#系统要求">系统要求</a> · <a href="#构建">构建</a> · <a href="#项目结构">项目结构</a>
  </p>
</div>

![Palingenesis 硬件信息页](assets/screenshots/hardware.png)

<p align="center"><sub>硬件信息页：打开即可看到系统版本、处理器、内存、固件、磁盘与分区状态。</sub></p>

Palingenesis 是一个用 **Rust** 编写的 Windows 系统重装工具。它把硬件检查、镜像准备、系统备份、PE 启动盘和实际的系统部署放在同一个本地应用里，尽量减少在多份命令行工具之间来回切换的麻烦。

## 功能

| 模块 | 能做什么 |
| --- | --- |
| **硬件信息** | 查看系统、处理器、内存、固件、磁盘与分区布局，提前发现不兼容或加密分区。 |
| **系统安装** | 五步向导：选择镜像 → 选择目标 → 获取 PE → 确认 → 部署，支持 Windows 7 SP1 到 Windows 11。 |
| **系统备份** | 把 C: 系统分区打包为 WIM，重装后可回滚；备份只读取源分区。 |
| **镜像下载** | 从 HTTPS 镜像源下载；有官方哈希时校验 SHA-256，没有哈希时明确标注“未校验”。 |
| **制作启动盘** | 用 PE 镜像制作可启动 U 盘，支持重启进入 PE 并在 PE 内继续部署。 |
| **高级选项** | 驱动自动匹配、自定义驱动、无人值守账户、安装后清理其他磁盘等。 |
| **PE 内续跑** | 重启进入 PE 后，按任务文件继续完成剩余部署步骤。 |

## 使用流程

1. 从 Release 解压发布包（或按[构建](#构建)自行编译），以管理员身份运行 `palingenesis.exe`。
2. 在「硬件信息」确认机器、磁盘和分区状态。
3. 在「系统安装」按向导选择镜像和目标分区，准备 PE。
4. 核对确认页的选项后开始部署；按提示重启进入 PE 完成剩余步骤。
5. 完成后重启进入新系统。

> **注意**：部署会清空目标分区上的数据。开始前请确认重要资料已有备份；第一次使用建议先在一个测试虚拟机或可清空的测试盘上走一遍完整流程。

## 系统要求

- 默认发布的程序面向 **Windows 10 / 11** 宿主环境。
- 安装目标覆盖 **Windows 7 SP1 到 Windows 11**。
- 需要管理员权限；写盘、挂载镜像和修改启动项都依赖管理员权限。
- Windows 7 宿主需要使用下方“Windows 7 宿主构建”的专门产物。

## 构建

```powershell
cargo build --workspace
cargo run -p palingenesis
```

正式构建：

```powershell
cargo build --locked --release -p palingenesis
```

产物在 `target\release\palingenesis.exe`。仓库固定使用 `rust-toolchain.toml` 中的 Rust 版本。

运行检查：

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

### 发布打包

```powershell
.\scripts\package.ps1
# 可选参数：-Tag test-xxx / -SkipBuild / -NoZip
```

输出到 `dist\Palingenesis-win64-<tag>\` 及同名 `.zip`。脚本会校验 `Drivers\manifest.json` 中随包驱动的大小与 SHA-256。完整打包还需要本地 `docs\release` 素材（当前未随本仓库上传）。

<details>
<summary><b>Windows 7 宿主构建</b></summary>

默认构建包含 Windows 8/10 才有的 API，不能直接在 Windows 7 上启动。Windows 7 宿主需要使用 tier-3 目标构建：

```powershell
$env:RUSTC_BOOTSTRAP = 1
cargo build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
```

产物在 `target\x86_64-win7-windows-msvc\release\`；工具文件需放在 exe 同级目录。Windows 7 SP1 还需要安装 VC++ 2015–2022 运行库。

</details>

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

项目处于 **Preview** 阶段。核心流程已可运行，但仍在真实环境验证中；Windows 7 宿主、U 盘写入和 PE 启动等组合请先在测试环境中验证。反馈问题时，请尽量附上系统版本、操作步骤和相关日志。

第三方组件（aria2、wimlib 等）的许可文本保留在 `vendor/` 目录，随包驱动的说明与许可保留在 `drivers/` 目录。
