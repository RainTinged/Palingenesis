# Palingenesis

从零用 Rust 开发的 Windows 系统重装工具。单 exe，覆盖 Windows 7 SP1 → Windows 11 宿主机及 WinPE/WinRE。

## 技术路线

- **Win32 自绘界面**：windows-rs + tiny-skia/swash CPU 光栅（抗锯齿圆角、阴影、亚像素文字），无 UI 框架依赖，无 GPU 依赖
- 单代码库双模式：启动时检测环境（`MiniNT` 注册表键），桌面模式跑完整向导，PE 模式读任务文件直接部署
- 文字逐字形回退系统字体（默认 swash 光栅；`PALINGENESIS_TEXT_GDI=1` 可切到系统 GDI 字形），兼容精简 WinPE

## 结构

```
crates/
├── core/   核心逻辑：环境检测、任务模型、部署引擎接口（不依赖 UI）
├── ui/     UI 层：设计令牌 Theme + CPU 光栅画布 + 控件
└── app/    应用入口：Win32 平台层 + 向导界面
drivers/    驱动资源：Builtin\（Win7 NVMe/USB3 + Win10/11 Intel VMD，manifest.json 锁定）与 User\（用户自备 Win7/10/11）
scripts/    发布打包脚本 package.ps1
docs/       设计规范与交接文档、待办、使用说明
```

## 构建

```powershell
cargo build --workspace
cargo run -p palingenesis
```

### 发布打包

```powershell
.\scripts\package.ps1
# 可选：-Tag test-xxx / -SkipBuild / -NoZip
```

输出到 `dist\Palingenesis-win64-<tag>\` 及同名 `.zip`。包内根目录**只有** `palingenesis.exe`，
其余全部在首字母大写的子目录：`Tools\`（aria2c / wimlib / libwim）、
`Drivers\`（`Builtin\Win7|Win10|Win11` 随包驱动 + `User\Win7|Win10|Win11` 用户自备目录）、
`Licenses\`、`Docs\`（使用说明 + `SHA256SUMS.txt`）、`ISO\`、`PE\`、`Debug\`。
打包脚本会逐个校验 `Drivers\manifest.json` 中 `Builtin\` 文件的大小与 SHA-256。

### UI 验收开关（仅演示上下文，真实环境由 MiniNT 检测决定）

```powershell
cargo run -p palingenesis -- --pe        # 模拟 WinPE·无任务界面（不会自动开始部署）
cargo run -p palingenesis -- --pe-task   # 进入 PE 续跑部署：会读取 task.json 并真实分区/写入/重启，仅测试机使用
```

当前进度：UI 与外围能力已接真实实现 —— 磁盘枚举、镜像扫描（含 `ISO\` 目录自动识别）、
镜像下载（aria2）、系统备份（wimlib）、PE 启动盘写入、硬件信息与硬件降级都已可用；
部署引擎（分区/格式化 → 应用映像 → 离线驱动与高级选项 → bcdboot、PE 一次性引导与 PE 内续跑）已接入真实实现。
部署会清空目标分区，请先在测试虚拟机/测试盘验证；Win7 宿主、分卷 SWM 等边界路径仍需专项验收。

## Win7 宿主（必须单独构建）

默认 `cargo build` 出来的 exe **只能跑 Windows 10+**：Rust 标准库在
`x86_64-pc-windows-msvc` 上静态引用了 `ProcessPrng`（bcryptprimitives.dll，Win10 1903+）、
`WaitOnAddress`（Win8+）和 `GetSystemTimePreciseAsFileTime`（Win8+）——
Win7 的加载器会直接报「缺少 DLL / 无法定位程序输入点」，main 都进不去。

Win7 要用 tier-3 目标 + build-std 单独构建（不需要 nightly，靠 `RUSTC_BOOTSTRAP`）：

```powershell
$env:RUSTC_BOOTSTRAP = 1
cargo build --release -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc
# 产物：target\x86_64-win7-windows-msvc\release\palingenesis.exe
# 工具在 target\x86_64-win7-windows-msvc\release\Tools\（aria2c / wimlib / libwim），
# 发布时放到 exe 同级的 Tools\ 目录即可
```

- Win7 SP1 需装 **VC++ 2015–2022 运行库**（UCRT / KB2999226），否则会缺 `VCRUNTIME140.dll`。
- Win7 没有系统级 ISO 挂载（`virtdisk.dll` 的 ISO 支持从 Win8 才有），
  所以「制作启动盘」的分区写入在 Win7 宿主上不可用；整盘原样写入（`usb::flash`）不受影响。
- DPI：Win7 的 user32 没有 `SetProcessDpiAwarenessContext` /
  `GetAwarenessFromDpiAwarenessContext` 这一组（Win10 1607 才加）。
  程序里改成运行时 `GetProcAddress` + 回退 `SetProcessDPIAware`，
  否则静态引用会让 Win7 在加载阶段就报「无法定位程序输入点」。新增平台 API 时同理，
  别直接静态调用 Win8/Win10 才有的入口。
