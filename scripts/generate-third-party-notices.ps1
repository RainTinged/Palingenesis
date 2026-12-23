#requires -Version 5.1
<#
.SYNOPSIS
  Generate THIRD-PARTY-NOTICES.txt (Rust / Cargo dependency licenses).

.DESCRIPTION
  Reads the Windows x64 dependency graph through cargo metadata (locked to
  Cargo.lock) and concatenates every LICENSE / LICENCE / COPYING / NOTICE
  file shipped with those crates into one plain-text file.
#>
[CmdletBinding()]
param(
    [string]$OutFile = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location -LiteralPath $root

if (-not $OutFile) {
    $OutFile = Join-Path $root "THIRD-PARTY-NOTICES.txt"
}

$raw = & cargo metadata --locked --filter-platform x86_64-pc-windows-msvc --format-version 1 2>$null
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed (exit $LASTEXITCODE)"
}
$meta = (($raw | Out-String) | ConvertFrom-Json)

$packages = @($meta.packages |
    Where-Object { $_.source -and ($_.source -like "registry+*") } |
    Sort-Object name, version)

$sb = New-Object System.Text.StringBuilder
[void]$sb.AppendLine("Palingenesis - Third-Party Notices")
[void]$sb.AppendLine("Rust / Cargo dependencies for the Windows x64 build")
[void]$sb.AppendLine("================================================================")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("Palingenesis itself is licensed under the PolyForm Noncommercial")
[void]$sb.AppendLine("License 1.0.0. The Rust crates listed below are independent third-party")
[void]$sb.AppendLine("components retained under their own permissive licenses (MIT, Apache-2.0,")
[void]$sb.AppendLine("BSD, Zlib, 0BSD, Unlicense, Unicode-3.0).")
[void]$sb.AppendLine("")
[void]$sb.AppendLine("Generated from Cargo.lock with:")
[void]$sb.AppendLine("  cargo metadata --locked --filter-platform x86_64-pc-windows-msvc")
[void]$sb.AppendLine("Packages: $($packages.Count)")
[void]$sb.AppendLine("")

foreach ($p in $packages) {
    $dir = Split-Path -Parent $p.manifest_path
    $licenseFiles = @(Get-ChildItem -LiteralPath $dir -File |
        Where-Object { $_.Name -match '^(?i)(LICENSE|LICENCE|COPYING|NOTICE)' } |
        Sort-Object Name)
    if ($licenseFiles.Count -eq 0) {
        throw "crate has no license file: $($p.name)@$($p.version) ($dir)"
    }

    [void]$sb.AppendLine("================================================================")
    [void]$sb.AppendLine("$($p.name) $($p.version)")
    [void]$sb.AppendLine("License: $($p.license)")
    [void]$sb.AppendLine("Source:  https://crates.io/crates/$($p.name)/$($p.version)")
    foreach ($f in $licenseFiles) {
        $text = [IO.File]::ReadAllText($f.FullName, [Text.Encoding]::UTF8)
        $text = $text.Replace("`r`n", "`n").TrimEnd()
        [void]$sb.AppendLine("----------------------------------------------------------------")
        [void]$sb.AppendLine("[$($f.Name)]")
        [void]$sb.AppendLine($text)
    }
    [void]$sb.AppendLine("")
}

$outPath = [IO.Path]::GetFullPath($OutFile)
[IO.File]::WriteAllText($outPath, $sb.ToString(), (New-Object System.Text.UTF8Encoding($false)))
Write-Host ("Wrote {0} ({1} packages, {2:N0} bytes)" -f $outPath, $packages.Count, (Get-Item -LiteralPath $outPath).Length)
