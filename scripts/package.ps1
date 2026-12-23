#requires -Version 5.1
<#
.SYNOPSIS
  生成可直接分发的 Palingenesis 便携包（zip + 解压目录）。

.DESCRIPTION
  目录约定：根目录只放 palingenesis.exe，其余全部收进子目录：
    Tools\      aria2c.exe / libwim-15.dll / wimlib-imagex.exe
    Drivers\    Builtin\（自带驱动，按 Win7/Win10/Win11 分类）+ User\（用户自备驱动，按 Win7/Win10/Win11 分类）+ manifest.json
    Licenses\   本项目许可与第三方组件许可文本
    Docs\       使用说明 + SHA256SUMS.txt
    ISO\ PE\    镜像放置目录
    Debug\      可选 PDB

.EXAMPLE
  .\scripts\package.ps1
  .\scripts\package.ps1 -Tag test-fca72c0-vmfix5
  .\scripts\package.ps1 -SkipBuild -NoZip
#>
[CmdletBinding()]
param(
    [string]$Tag = "",
    [switch]$SkipBuild,
    [switch]$NoZip
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location -LiteralPath $root

function Copy-One([string]$srcRel, [string]$dstPath) {
    $src = Join-Path $root $srcRel
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
        throw "缺少文件：$srcRel"
    }
    $parent = Split-Path -Parent $dstPath
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    Copy-Item -LiteralPath $src -Destination $dstPath -Force
}

if (-not $SkipBuild) {
    Write-Host "[1/6] cargo build --locked --release -p palingenesis"
    & cargo build --locked --release -p palingenesis
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build 失败（exit $LASTEXITCODE）"
    }
} else {
    Write-Host "[1/6] 跳过构建（-SkipBuild）"
}

$exe = Join-Path $root "target\release\palingenesis.exe"
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw "找不到构建产物：$exe。请先运行 cargo build --release -p palingenesis，或去掉 -SkipBuild。"
}

Write-Host "[1.5/6] 校验运行库自包含（主程序 + wimlib）"
& (Join-Path $PSScriptRoot "check-runtime-deps.ps1") -Path @(
    $exe,
    (Join-Path $root "vendor\wimlib\libwim-15.dll"),
    (Join-Path $root "vendor\wimlib\wimlib-imagex.exe")
)

$date = Get-Date -Format "yyyyMMdd"
$sha = ""
try {
    $sha = (& git rev-parse --short HEAD 2>$null | Select-Object -First 1).Trim()
} catch {
    $sha = ""
}
if (-not $Tag) {
    $Tag = if ($sha) { "$sha-$date" } else { $date }
}
# Tag 会进入目录名并触发 Remove-Item -Recurse；绝不能允许路径分隔符或 `..`
# 把删除目标带出 dist。只接受单段安全名称，并再做一次解析后的包含性断言。
if ($Tag -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$' -or $Tag.Contains('..')) {
    throw "-Tag 只允许字母、数字、点、下划线和连字符（1-80 个字符，不能含 ..）：$Tag"
}
$name = "Palingenesis-win64-$Tag"
$dist = [IO.Path]::GetFullPath((Join-Path $root "dist"))
$stage = [IO.Path]::GetFullPath((Join-Path $dist $name))
$zip = [IO.Path]::GetFullPath((Join-Path $dist "$name.zip"))
$distPrefix = $dist.TrimEnd('\') + '\'
foreach ($candidate in @($stage, $zip)) {
    if (-not $candidate.StartsWith($distPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "打包输出路径越出 dist：$candidate"
    }
}
if (-not (Test-Path -LiteralPath $dist)) {
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
}
if (Test-Path -LiteralPath $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}

Write-Host "[2/6] 创建目录：$name"
foreach ($d in @("Tools", "Drivers", "Licenses", "Docs", "ISO", "PE", "Debug")) {
    New-Item -ItemType Directory -Force -Path (Join-Path $stage $d) | Out-Null
}

# 根目录只放主程序
Copy-Item -LiteralPath $exe -Destination (Join-Path $stage "palingenesis.exe") -Force

# 随包工具统一收入 Tools\
Write-Host "[3/6] 复制 Tools / Drivers / Licenses / Docs"
Copy-One "vendor\wimlib\libwim-15.dll" (Join-Path $stage "Tools\libwim-15.dll")
Copy-One "vendor\wimlib\wimlib-imagex.exe" (Join-Path $stage "Tools\wimlib-imagex.exe")
Copy-One "vendor\aria2\aria2c.exe" (Join-Path $stage "Tools\aria2c.exe")

# 随包驱动（离线）
if (-not (Test-Path -LiteralPath (Join-Path $root "drivers\manifest.json") -PathType Leaf)) {
    throw "缺少 drivers\manifest.json"
}
$driversSrc = Join-Path $root "drivers"
$driversDst = Join-Path $stage "Drivers"
Get-ChildItem -LiteralPath $driversSrc -Force | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $driversDst -Recurse -Force
}
# F5 用户自备驱动目录：默认目录按目标系统分 Win7 / Win10 / Win11，不参与 manifest 校验。
$userDrv = Join-Path $driversDst "User"
if (Test-Path -LiteralPath $userDrv) {
    Remove-Item -LiteralPath $userDrv -Recurse -Force
}
foreach ($os in @("Win7", "Win10", "Win11")) {
    $osDir = Join-Path $userDrv $os
    New-Item -ItemType Directory -Force -Path $osDir | Out-Null
    $label = if ($os -eq "Win7") { "Windows 7" } elseif ($os -eq "Win10") { "Windows 10" } else { "Windows 11" }
    $userReadme = "这里放你自己的 $label 驱动（.inf / .sys / .cat 等），可建子文件夹。`r`n安装 $label 时会自动扫描本目录并离线注入；留空则不启用。`r`n软件自带驱动在 ../../Builtin 下，请勿修改。`r`n"
    [System.IO.File]::WriteAllText((Join-Path $osDir "README.txt"), $userReadme, (New-Object System.Text.UTF8Encoding($false)))
}

# 许可文本
Copy-One "LICENSE" (Join-Path $stage "Licenses\Palingenesis-LICENSE.txt")
Copy-One "vendor\aria2\COPYING" (Join-Path $stage "Licenses\aria2-COPYING")
Copy-One "vendor\aria2\LICENSE.OpenSSL" (Join-Path $stage "Licenses\aria2-LICENSE.OpenSSL")
Copy-One "vendor\aria2\README.md" (Join-Path $stage "Licenses\aria2-README.md")
foreach ($f in @("COPYING.GPLv3.txt", "COPYING.LGPL.txt", "COPYING.txt", "README.md")) {
    Copy-One ("vendor\wimlib\" + $f) (Join-Path $stage ("Licenses\wimlib-" + $f))
}
Copy-One "THIRD-PARTY-NOTICES.txt" (Join-Path $stage "Licenses\Rust-THIRD-PARTY-NOTICES.txt")

# 说明与镜像目录占位
Copy-One "docs\release\使用说明.txt" (Join-Path $stage "Docs\使用说明.txt")
Copy-One "docs\release\ISO-README.txt" (Join-Path $stage "ISO\README.txt")
Copy-One "docs\release\PE-README.txt" (Join-Path $stage "PE\README.txt")

$pdb = Join-Path $root "target\release\palingenesis.pdb"
if (Test-Path -LiteralPath $pdb -PathType Leaf) {
    Copy-Item -LiteralPath $pdb -Destination (Join-Path $stage "Debug\palingenesis.pdb") -Force
}

# 校验 Drivers\manifest.json 里每个文件的大小与 SHA-256
Write-Host "[4/6] 校验驱动 manifest（大小 + SHA-256）"
$manifest = Get-Content -LiteralPath (Join-Path $stage "Drivers\manifest.json") -Raw -Encoding UTF8 | ConvertFrom-Json
$driversDir = Join-Path $stage "Drivers"
$script:checked = 0
$script:bad = 0
if ([int]$manifest.schema -ne 1) { throw "不支持的驱动 manifest schema：$($manifest.schema)" }
# 与 Rust drivers::verify_dir 对齐：拒绝重复/越界路径，并记录期望文件集合。
$script:expected = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

function Assert-DriverFile([string]$relPath, $expectedSize, [string]$expectedSha) {
    $full = [IO.Path]::GetFullPath((Join-Path $driversDir $relPath))
    $driversPrefix = $driversDir.TrimEnd('\') + '\'
    if (-not $full.StartsWith($driversPrefix, [System.StringComparison]::OrdinalIgnoreCase)) { throw "驱动清单路径越界：$relPath" }
    if (-not $script:expected.Add(($relPath -replace '/', '\').ToLowerInvariant())) { throw "驱动清单包含重复路径：$relPath" }
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
        Write-Host "  MISSING $relPath"
        $script:bad++
        return
    }
    $item = Get-Item -LiteralPath $full
    $hash = (Get-FileHash -LiteralPath $full -Algorithm SHA256).Hash
    if ([int64]$item.Length -ne [int64]$expectedSize -or
        $hash -ne $expectedSha.ToUpperInvariant()) {
        Write-Host "  BAD     $relPath"
        $script:bad++
        return
    }
    $script:checked++
}

foreach ($f in $manifest.win7.nvme.files) {
    Assert-DriverFile ("Builtin\Win7\nvme\" + ($f.path -replace "/", "\")) $f.size $f.sha256
}
foreach ($pkg in $manifest.win7.usb3) {
    foreach ($f in $pkg.files) {
        $rel = "Builtin\Win7\usb3\$($pkg.directory)\$($f.path)" -replace "/", "\"
        Assert-DriverFile $rel $f.size $f.sha256
    }
}
foreach ($os in @("Win10", "Win11")) {
    foreach ($pkg in $manifest.storage_controller) {
        foreach ($f in $pkg.files) {
            Assert-DriverFile ("Builtin\$os\storage_controller\$($pkg.name)\$($f.name)") $f.size $f.sha256
        }
    }
}
# 与 Rust drivers::verify_dir 对齐：不允许符号链接、未登记额外文件，清单条目必须全部校验通过。
foreach ($item in (Get-ChildItem -LiteralPath $driversDir -Recurse -Force)) {
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "驱动目录不允许符号链接：$($item.FullName)" }
    if ($item.PSIsContainer) { continue }
    $rel = $item.FullName.Substring($driversDir.Length + 1)
    $key = ($rel -replace '/', '\').ToLowerInvariant()
    if ($key.StartsWith("user\")) { continue }
    if ($script:expected.Contains($key)) { continue }
    if ($key -eq "manifest.json" -or $key -eq "readme.txt") { continue }
    if (($key.StartsWith("builtin\win10\storage_controller\") -or $key.StartsWith("builtin\win11\storage_controller\")) -and $key.EndsWith("\notice.txt") -and $key.Split('\').Count -eq 5) { continue }
    throw "驱动目录发现未登记的额外文件：$rel"
}
if ($script:bad -gt 0) {
    throw "驱动 manifest 校验失败：$($script:bad) 个文件不匹配（已通过 $script:checked 个）"
}
if ($script:checked -ne $script:expected.Count) { throw "驱动清单条目与校验通过数不一致：expected=$($script:expected.Count), checked=$($script:checked)" }
Write-Host "  驱动校验通过：$($script:checked) 个文件（含未登记额外文件/符号链接检查）"

# 校验根目录确实只有主程序
$rootFiles = @(Get-ChildItem -LiteralPath $stage -Force -File)
if ($rootFiles.Count -ne 1 -or $rootFiles[0].Name -ne "palingenesis.exe") {
    throw "根目录必须只有 palingenesis.exe，实际：" + (($rootFiles | ForEach-Object Name) -join ", ")
}

# SHA256SUMS.txt（Docs\，不包含自身）
Write-Host "[5/6] 生成 Docs\SHA256SUMS.txt"
$sumsPath = Join-Path $stage "Docs\SHA256SUMS.txt"
$files = Get-ChildItem -LiteralPath $stage -Recurse -Force -File |
    Where-Object { $_.FullName -ne $sumsPath } |
    Sort-Object FullName
$lines = foreach ($f in $files) {
    $rel = $f.FullName.Substring($stage.Length + 1)
    $h = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$h  $rel"
}
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllLines($sumsPath, [string[]]$lines, $utf8NoBom)

# 打包 zip
if (-not $NoZip) {
    Write-Host "[6/6] 压缩：$name.zip"
    if (Test-Path -LiteralPath $zip) {
        Remove-Item -LiteralPath $zip -Force
    }
    Compress-Archive -LiteralPath $stage -DestinationPath $zip -CompressionLevel Optimal
    $zipMb = [math]::Round((Get-Item -LiteralPath $zip).Length / 1MB, 2)
    Write-Host "  $zip  ($zipMb MB)"
} else {
    Write-Host "[6/6] 跳过压缩（-NoZip）"
}

$totalMb = [math]::Round(((Get-ChildItem -LiteralPath $stage -Recurse -File | Measure-Object Length -Sum).Sum) / 1MB, 2)
Write-Host ""
Write-Host "完成：$stage  ($totalMb MB)"
Get-ChildItem -LiteralPath $stage | Sort-Object Name | ForEach-Object {
    if ($_.PSIsContainer) { "  $($_.Name)\" } else { "  $($_.Name)" }
}
