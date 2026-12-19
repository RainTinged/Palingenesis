# Palingenesis

用 Rust 编写的 Windows 系统重装工具，提供从硬件检查、镜像准备、备份到系统部署的本地图形化流程。

> 当前版本：**v0.1.0 Preview**。部署会清空目标分区，请先在测试虚拟机或测试盘验证后再用于重要数据。

## 功能

- **硬件信息**：查看系统、处理器、内存、固件与磁盘/分区布局，提前发现不兼容或加密分区。
- **系统安装**：五步向导——选择镜像 → 选择目标 → 获取 PE → 确认 → 部署，覆盖 Windows 7 SP1 到 Windows 11。
- **系统备份**：把整个 C: 系统分区打包为 WIM 镜像，重装后可完整回滚；备份只读取源分区。
- **镜像下载**：从 HTTPS 源下载系统镜像；有官方哈希时校验 SHA-256，无哈希时明确标注“未校验”。
- **制作启动盘**：用 PE 镜像制作可启动 U 盘，支持写入、重启进入 PE 并在 PE 内继续部署。
- **高级选项**：驱动自动匹配、自定义驱动、无人值守账户、清理其他磁盘等。
- **本地界面**：Win32 自绘窗口，CPU 光栅渲染；不依赖浏览器或 WebView。

## 使用流程

1. 以管理员身份运行 `palingenesis.exe`。
2. 在「硬件信息」确认机器、磁盘和分区状态。
3. 在「系统安装」按向导选择镜像和安装目标，准备 PE。
4. 确认选项后开始部署；程序会要求重启进入 PE 完成剩余步骤。
5. 完成后重启进入新系统。

> 目标分区上的数据会被清除。请确认重要资料已有备份；首次使用建议在测试虚拟机、可清空 U 盘和目标盘上验证。

## 系统要求

- 默认发布的程序面向 Windows 10 / 11 宿主环境。
- 安装目标覆盖 Windows 7 SP1 到 Windows 11；部分环境还需要对应的驱动或 PE。
- 需要管理员权限；写盘、挂载镜像和修改启动项都依赖管理员权限。
- 在 Windows 7 宿主上运行需要单独构建（见下方“Windows 7 宿主构建”）。

## 构建

```powershell
cargo build --workspace
cargo run -p palingenesis
```

正式构建：

```powershell
cargo build --locked --release -p palingenesis
```

产物在 `target\release\palingenesis.exe`。

### Windows 7 宿主构建

默认构建包含 Windows 8/10 才有的 API，不能直接在 Windows 7 上启动。Windows 7 宿主需要使用 tier-3 目标构建：

```powershell
$env:RUSTC_BOOTSTRAP = 1
cargo build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
```

产物在 `target\x86_64-win7-windows-msvc\release\`；工具文件需放到 exe 同级目录。Windows 7 SP1 还需安装 VC++ 2015–2022 运行库。

### 发布打包

```powershell
.\scripts\package.ps1
# 可选参数：-Tag test-xxx / -SkipBuild / -NoZip
```

输出到 `dist\Palingenesis-win64-<tag>\` 及同名 `.zip`。打包脚本会校验 `Drivers\manifest.json` 中随包驱动的大小与 SHA-256。完整发布打包还依赖本地 `docs\release` 素材（当前文档未随 GitHub 源码仓库上传）。

## 项目结构

```text
crates/
├── app/    应用入口、Win32 平台层（platform/）、页面（screens/）、状态（state/）
├── core/   核心逻辑：硬件探测、镜像扫描、下载、备份、PE 引导与部署
└── ui/     设计令牌、CPU 画布、文本引擎与公共控件
drivers/    随包驱动（manifest.json 校验、Builtin 内置驱动、User 用户驱动目录）
vendor/     随包工具（aria2、wimlib）
scripts/    发布打包脚本 package.ps1
.github/    Windows CI
```

## 当前状态

项目处于 Preview 阶段；首次使用前建议在测试虚拟机或可清空测试盘上完成完整流程验证，尤其是 Windows 7、U 盘写入和 PE 启动相关路径。
