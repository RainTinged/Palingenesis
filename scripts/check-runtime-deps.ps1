#requires -Version 5.1
<#
.SYNOPSIS
  校验 PE 导入表不含 VC++ 运行库 / UCRT 依赖。

.DESCRIPTION
  主要覆盖 VCRUNTIME140*.dll、MSVCP*.dll、UCRT（ucrtbase / api-ms-win-crt-*）等
  需要安装 VC++ Redistributable 才能提供的 DLL。系统自带的 kernel32.dll、
  msvcrt.dll 等不在此列。发布构建或打包前运行；发现依赖即以非零状态失败。
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string[]]$Path = @(
        "target\release\palingenesis.exe",
        "vendor\wimlib\libwim-15.dll",
        "vendor\wimlib\wimlib-imagex.exe"
    )
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Convert-RvaToOffset([byte[]]$bytes, [object[]]$sections, [uint32]$rva) {
    foreach ($sec in $sections) {
        $start = [uint64]$sec.VirtualAddress
        $span = [Math]::Max([uint64]$sec.VirtualSize, [uint64]$sec.RawSize)
        if ([uint64]$rva -ge $start -and [uint64]$rva -lt ($start + $span)) {
            $delta = [uint64]$rva - $start
            if ($delta -ge [uint64]$sec.RawSize) { return -1 }
            $offset = [uint64]$sec.RawPtr + $delta
            if ($offset -ge [uint64]$bytes.Length) { return -1 }
            return [int]$offset
        }
    }
    return -1
}

function Read-AsciiZ([byte[]]$bytes, [int]$offset) {
    if ($offset -lt 0 -or $offset -ge $bytes.Length) { return "" }
    $end = $offset
    while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
    return [Text.Encoding]::ASCII.GetString($bytes, $offset, $end - $offset)
}

function Get-PeImportedDlls([string]$file) {
    $bytes = [IO.File]::ReadAllBytes($file)
    if ($bytes.Length -lt 64 -or [BitConverter]::ToUInt16($bytes, 0) -ne 0x5A4D) {
        throw "不是 PE 文件：$file"
    }
    $pe = [int][BitConverter]::ToUInt32($bytes, 0x3C)
    if ($pe -lt 0 -or $pe + 24 -gt $bytes.Length -or
        [BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) {
        throw "PE 头无效：$file"
    }
    $sectionCount = [int][BitConverter]::ToUInt16($bytes, $pe + 6)
    $optSize = [int][BitConverter]::ToUInt16($bytes, $pe + 20)
    $opt = $pe + 24
    if ($optSize -lt 112 -or $opt + $optSize -gt $bytes.Length) { throw "PE 可选头无效：$file" }
    $magic = [BitConverter]::ToUInt16($bytes, $opt)
    if ($magic -eq 0x20B) { $dataDirs = $opt + 112 }
    elseif ($magic -eq 0x10B) { $dataDirs = $opt + 96 }
    else { throw "未知的 PE 可选头：$file" }
    $sectionTable = $opt + $optSize
    $sections = @()
    for ($i = 0; $i -lt $sectionCount; $i++) {
        $s = $sectionTable + $i * 40
        if ($s + 40 -gt $bytes.Length) { throw "PE 节表越界：$file" }
        $sections += [pscustomobject]@{
            VirtualAddress = [uint32][BitConverter]::ToUInt32($bytes, $s + 12)
            VirtualSize = [uint32][BitConverter]::ToUInt32($bytes, $s + 8)
            RawSize = [uint32][BitConverter]::ToUInt32($bytes, $s + 16)
            RawPtr = [uint32][BitConverter]::ToUInt32($bytes, $s + 20)
        }
    }
    $names = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)

    # 常规导入表（数据目录索引 1）
    $importRva = [BitConverter]::ToUInt32($bytes, $dataDirs + 8)
    if ($importRva -ne 0) {
        $p = Convert-RvaToOffset $bytes $sections $importRva
        if ($p -lt 0) { throw "导入表 RVA 无效：$file" }
        while ($p + 20 -le $bytes.Length) {
            $nameRva = [BitConverter]::ToUInt32($bytes, $p + 12)
            if ($nameRva -eq 0) { break }
            $nameOff = Convert-RvaToOffset $bytes $sections $nameRva
            if ($nameOff -lt 0) { throw "导入 DLL 名 RVA 无效：$file" }
            [void]$names.Add((Read-AsciiZ $bytes $nameOff))
            $p += 20
        }
    }

    # 延迟导入表（数据目录索引 13），只处理 RVA 形式的描述符。
    $delayRva = [BitConverter]::ToUInt32($bytes, $dataDirs + 13 * 8)
    if ($delayRva -ne 0) {
        $p = Convert-RvaToOffset $bytes $sections $delayRva
        if ($p -lt 0) { throw "延迟导入表 RVA 无效：$file" }
        while ($p + 32 -le $bytes.Length) {
            $attrs = [BitConverter]::ToUInt32($bytes, $p)
            $nameRva = [BitConverter]::ToUInt32($bytes, $p + 4)
            if ($nameRva -eq 0) { break }
            if (($attrs -band 1) -ne 0) {
                $nameOff = Convert-RvaToOffset $bytes $sections $nameRva
                if ($nameOff -ge 0) { [void]$names.Add((Read-AsciiZ $bytes $nameOff)) }
            }
            $p += 32
        }
    }
    return @($names)
}

$forbidden = @(
    '^vcruntime\d+(_\d+)?\.dll$',
    '^msvcp\d+.*\.dll$',
    '^msvcr\d+\.dll$',
    '^mfc\d+.*\.dll$',
    '^vcomp\d+\.dll$',
    '^concrt\d+\.dll$',
    '^vccorlib\d+\.dll$',
    '^ucrtbase.*\.dll$',
    '^api-ms-win-crt-.*\.dll$'
) -join '|'

$failures = New-Object 'System.Collections.Generic.List[string]'
foreach ($item in $Path) {
    $display = $item
    $file = if ([IO.Path]::IsPathRooted($item)) { $item } else { Join-Path $root $item }
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "找不到待检查文件：$file" }
    $bad = @(Get-PeImportedDlls $file | Where-Object { $_ -match $forbidden } | Sort-Object -Unique)
    if ($bad.Count -gt 0) {
        $failures.Add(($display + " -> " + ($bad -join ", ")))
    } else {
        Write-Host ("[ok] " + $display + " - 无 VC/UCRT 运行库依赖")
    }
}
if ($failures.Count -gt 0) {
    throw ("发现 VC/UCRT 运行库依赖（发布物必须自包含）：`n" + ($failures -join "`n"))
}
