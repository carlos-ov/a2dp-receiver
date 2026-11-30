# Local release build for Windows 11 x64.
#
# This script builds the application with the MSVC target and a static CRT,
# validates the embedded version resource, manifest, and CRT imports, then
# stages the executable, licenses, README, SHA256SUMS, and a ZIP under dist/.
# Uploading the staged files to a GitHub release is a separate manual step; see
# docs/RELEASE.md. The application itself never accesses the network.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Version 0.2.0
#
# The worktree must be clean unless -AllowDirty is supplied. A2DP_VERSION and
# A2DP_COMMIT override the derived values.

[CmdletBinding()]
param(
    [string]$Version,
    [switch]$AllowDirty,
    [string]$OutputRoot = "dist"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Find-Dumpbin {
    $command = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) {
        return $null
    }

    $visualStudio = & $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath | Select-Object -First 1
    if (-not $visualStudio) {
        return $null
    }

    return Get-ChildItem (Join-Path $visualStudio "VC\Tools\MSVC") -Directory |
        Sort-Object Name -Descending |
        ForEach-Object { Join-Path $_.FullName "bin\HostX64\x64\dumpbin.exe" } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    if (-not $AllowDirty) {
        $status = & git status --porcelain
        if ($LASTEXITCODE -ne 0) {
            throw "git status failed."
        }
        if ($status) {
            throw "The worktree is dirty. Commit the changes or pass -AllowDirty."
        }
    }

    if (-not $Version) {
        $Version = $env:A2DP_VERSION
    }
    if (-not $Version) {
        $metadataJson = & cargo metadata --no-deps --format-version 1 --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo metadata failed."
        }
        $metadata = $metadataJson | ConvertFrom-Json
        $app = $metadata.packages |
            Where-Object { $_.name -eq "a2dp-app" } |
            Select-Object -First 1
        if (-not $app) {
            throw "The a2dp-app package was not found."
        }
        $Version = $app.version
    }

    $commit = (& git rev-parse --short=12 HEAD).Trim()
    if ($LASTEXITCODE -ne 0 -or -not $commit) {
        throw "Could not read the git commit."
    }

    $env:A2DP_VERSION = $Version
    $env:A2DP_COMMIT = $commit
    if (-not $env:RUSTFLAGS -or $env:RUSTFLAGS -notmatch "crt-static") {
        $env:RUSTFLAGS = "$($env:RUSTFLAGS) -C target-feature=+crt-static".Trim()
    }

    $target = "x86_64-pc-windows-msvc"
    & cargo build --workspace --release --locked --target $target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed."
    }

    $exe = Join-Path $repoRoot "target\$target\release\a2dp-receiver.exe"
    if (-not (Test-Path $exe)) {
        throw "The release executable was not found: $exe"
    }

    $versionInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
    if ($versionInfo.FileDescription -ne "A2DP Receiver" -or
        $versionInfo.ProductName -ne "A2DP Receiver") {
        throw "The version resource does not identify A2DP Receiver."
    }
    if ($versionInfo.FileVersion -notlike "$Version*") {
        throw "Unexpected FileVersion '$($versionInfo.FileVersion)' (expected $Version)."
    }
    if ($versionInfo.Comments -notlike "*$commit*") {
        throw "The version resource does not contain the commit."
    }

    $bytes = [System.IO.File]::ReadAllBytes($exe)
    $text = [System.Text.Encoding]::UTF8.GetString($bytes)
    if (-not $text.Contains("PerMonitorV2") -or
        -not $text.Contains("8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a")) {
        throw "The application manifest is not embedded."
    }

    $dumpbin = Find-Dumpbin
    if (-not $dumpbin) {
        throw "dumpbin.exe was not found; cannot validate the static CRT."
    }
    $dependencies = & $dumpbin /DEPENDENTS $exe
    if ($LASTEXITCODE -ne 0) {
        throw "dumpbin failed."
    }
    $vcRuntime = $dependencies |
        Select-String -Pattern "VCRUNTIME|MSVCP|ucrtbase" -CaseSensitive:$false
    if ($vcRuntime) {
        throw "The executable imports the VC runtime: $($vcRuntime -join ', ')"
    }

    if (-not [System.IO.Path]::IsPathRooted($OutputRoot)) {
        $OutputRoot = Join-Path $repoRoot $OutputRoot
    }
    $name = "a2dp-receiver-$Version-windows-x64"
    $outDir = Join-Path $OutputRoot $name
    if (Test-Path $outDir) {
        Remove-Item -Recurse -Force $outDir
    }
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null

    Copy-Item $exe (Join-Path $outDir "a2dp-receiver.exe")
    foreach ($file in @("LICENSE", "NOTICE", "README.md")) {
        Copy-Item (Join-Path $repoRoot $file) (Join-Path $outDir $file)
    }

    $exeHash = (Get-FileHash (Join-Path $outDir "a2dp-receiver.exe") -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -Path (Join-Path $outDir "SHA256SUMS.txt") `
        -Value "$exeHash  a2dp-receiver.exe" -Encoding ascii

    $zip = Join-Path $OutputRoot "$name.zip"
    if (Test-Path $zip) {
        Remove-Item -Force $zip
    }
    Compress-Archive -Path $outDir -DestinationPath $zip -CompressionLevel Optimal
    $zipHash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()

    Set-Content -Path (Join-Path $OutputRoot "SHA256SUMS.txt") -Encoding ascii -Value @(
        "$zipHash  $name.zip",
        "$exeHash  $name/a2dp-receiver.exe"
    )

    Write-Host "Release artifacts:"
    Write-Host "  $outDir"
    Write-Host "  $zip"
    Write-Host "SHA256:"
    Write-Host "  $exeHash  a2dp-receiver.exe"
    Write-Host "  $zipHash  $name.zip"
    Write-Host "Static CRT: no VC runtime DLL imports."
    Write-Host "Publish the ZIP and SHA256SUMS.txt as a GitHub release asset."
}
finally {
    Pop-Location
}
