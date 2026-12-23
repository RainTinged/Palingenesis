# aria2（第三方下载器，外部进程调用）

- 版本：**1.37.0**（win-64bit-build1）
- 来源：<https://github.com/aria2/aria2/releases/download/release-1.37.0/aria2-1.37.0-win-64bit-build1.zip>
- 源码：<https://github.com/aria2/aria2/releases/tag/release-1.37.0>
- 文件：`aria2c.exe`（x64，5,649,408 B）
- SHA-256：`BE2099C214F63A3CB4954B09A0BECD6E2E34660B886D4C898D260FEBFE9D70C2`
- 许可：**GPL-2.0-or-later**（`COPYING`）；OpenSSL 例外见 `LICENSE.OpenSSL`

## 用法

`crates/core/src/dl.rs` 以**外部进程**方式启动，不链接、不常驻：

- 构建时 `crates/app/build.rs` 把 `aria2c.exe` 复制到 exe 同目录；
- 运行时查找顺序：exe 同目录 → 开发目录 `vendor/aria2/` → PATH；
- 下载参数固定：`--file-allocation=none --continue=true --allow-overwrite=true
  --max-connection-per-server=8 --split=8 --min-split-size=1M --summary-interval=1`；
- 进度来自 aria2 控制台读数（`[#gid 1.2GiB/6.0GiB(20%) CN:5 DL:8.0MiB ETA:8m]`）。

## 分发注意

Palingenesis 主程序采用 PolyForm Noncommercial 1.0.0，与 aria2 的 GPL-2.0-or-later 许可相互独立；aria2 仅作为外部进程运行，不与主程序链接或合并，主程序许可不改变 aria2 自身的授权。
分发时：

- 随包附 `COPYING`、`LICENSE.OpenSSL` 与本说明（包含源码获取方式）；
- 保留 `aria2c.exe` 原样（可替换），不要改名嵌入资源；
- 若对 aria2 有修改，需按 GPL 提供对应源码。

### 对应源码与书面要约

- 本项目分发的是 aria2 1.37.0 官方预编译的 `aria2c.exe`（win-64bit-build1），**未做任何修改**；
- 对应源码（GPL-2.0-or-later）可从上游发布页获取：
  <https://github.com/aria2/aria2/releases/tag/release-1.37.0>
  （源码包 `aria2-1.37.0.tar.gz`）；
- 依据 GPL-2.0 §3，本项目随每个发布包向任何第三方提供**书面要约**，有效期至该发布包发布之日起至少三年：
  如因任何原因无法从上游获取源码，可通过
  <https://github.com/RainTinged/Palingenesis/issues> 提出请求，我们将在合理期限内免费提供
  aria2 1.37.0 的完整对应源码（或提供同等可访问的镜像下载地址）。

## 备注

- 默认 `--file-allocation=none`：写多少占多少，避免 aria2 默认预分配直接把 6 GB ISO 的位置全占掉；
- 断点：`.aria2` 控制文件保留在同目录，重跑同一任务会自动续传。