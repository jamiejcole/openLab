# SPDX-License-Identifier: GPL-3.0-or-later
<#
.SYNOPSIS
Checks a staged openLab for Windows folder before it is packaged (build.ps1 runs it).

.DESCRIPTION
    verify.ps1 -Folder <staged folder> -Version <version>

The three programs are there and are release builds: no test-only code (the virtual audio device,
the test requests, test displays), and the engine and stage host refuse the test-only options. Each
carries the release's version and the manifest; the app has its icon. None needs a runtime a clean
Windows 10 lacks: every DLL it imports is on a list of system ones. The licence and the third-party notices
are there, and the notices name every crate the programs link.
#>
param(
    [Parameter(Mandatory = $true)][string]$Folder,
    [Parameter(Mandatory = $true)][string]$Version
)
$ErrorActionPreference = "Stop"
$failures = @()
function Bad([string]$why) {
    Write-Host "verify: $why"
    $script:failures += $why
}

$app = Join-Path $Folder "openLab.exe"
$engine = Join-Path $Folder "openlab-engine.exe"
$stage = Join-Path $Folder "openlab-stage.exe"
$programs = @($app, $engine, $stage)
foreach ($f in $programs + @((Join-Path $Folder "LICENSE.txt"), (Join-Path $Folder "THIRD-PARTY-NOTICES.txt"))) {
    if (-not (Test-Path $f) -or (Get-Item $f).Length -eq 0) { Bad "$f is missing or empty" }
}
if ($failures.Count -gt 0) { exit 1 }

# Test-only code is built only with the test-support feature; its names never reach a release.
$markers = @("openLab Virtual Output", "--virtual-device", "--virtual-displays", "lose_device",
    "restore_device", "set_default_device")
foreach ($p in $programs) {
    $text = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($p))
    foreach ($m in $markers) {
        if ($text.Contains($m)) { Bad "$p contains test-only code ('$m')" }
    }
    # The manifest is embedded as plain text: no elevation; the app also per-monitor DPI, long
    # paths and UTF-8.
    $wanted = @("asInvoker", "longPathAware", "PerMonitorV2", "activeCodePage")
    foreach ($w in $wanted) {
        if (-not $text.Contains($w)) { Bad "$p has no manifest with '$w'" }
    }
}

# A release engine and stage host refuse the test-only options (exit 2) without starting.
$empty = Join-Path $env:TEMP "openlab-verify.in"
Set-Content -Path $empty -Value $null
function Exit-Code([string]$program, [string[]]$arguments) {
    $ErrorActionPreference = "Continue"
    $p = Start-Process -FilePath $program -ArgumentList $arguments -NoNewWindow -PassThru `
        -RedirectStandardInput $empty -RedirectStandardOutput (Join-Path $env:TEMP "openlab-verify.out") `
        -RedirectStandardError (Join-Path $env:TEMP "openlab-verify.err")
    if (-not $p.WaitForExit(30000)) {
        $p.Kill()
        return -1
    }
    return $p.ExitCode
}
$support = Join-Path $env:TEMP ("openlab-verify-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $support | Out-Null
$code = Exit-Code $engine @("--virtual-device", "stepped", "--app-support", "`"$support`"", "--watch-stdin")
if ($code -ne 2) { Bad "$engine did not refuse --virtual-device (exit $code, expected 2)" }
$code = Exit-Code $engine @("--virtual-displays", "V1:8x8", "--app-support", "`"$support`"", "--watch-stdin")
if ($code -ne 2) { Bad "$engine did not refuse --virtual-displays (exit $code, expected 2)" }
$code = Exit-Code $stage @("--virtual-displays", "V1:8x8")
if ($code -ne 2) { Bad "$stage did not refuse --virtual-displays (exit $code, expected 2)" }
Remove-Item -Recurse -Force $support -ErrorAction SilentlyContinue

# One version: the engine's own, each program's version resource and the release's.
$said = (& $engine --version 2>$null | Out-String).Trim()
if ($said -ne "openlab-engine $Version") { Bad "the engine says '$said', expected 'openlab-engine $Version'" }
foreach ($p in $programs) {
    $info = (Get-Item $p).VersionInfo
    if ($info.ProductVersion -ne $Version) { Bad "$p has version '$($info.ProductVersion)', expected '$Version'" }
}
# The resources themselves: each program's manifest (type 24, id 1), the app's icon (group icon,
# type 14, id 1).
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class OpenLabResources {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr LoadLibraryExW(string file, IntPtr reserved, uint flags);
    [DllImport("kernel32.dll")]
    static extern bool FreeLibrary(IntPtr module);
    [DllImport("kernel32.dll")]
    static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
    public static bool Has(string file, int type, int id) {
        IntPtr module = LoadLibraryExW(file, IntPtr.Zero, 0x2);
        if (module == IntPtr.Zero) { return false; }
        try { return FindResourceW(module, (IntPtr)id, (IntPtr)type) != IntPtr.Zero; }
        finally { FreeLibrary(module); }
    }
}
"@
foreach ($p in $programs) {
    if (-not [OpenLabResources]::Has($p, 24, 1)) { Bad "$p has no embedded manifest" }
}
if (-not [OpenLabResources]::Has($app, 14, 1)) { Bad "$app has no icon" }

# What each program loads: only DLLs every Windows 10 has, never a C runtime to install. The list is
# what the release programs import now; a new import fails here until it is checked and added.
$systemDlls = @(
    "advapi32.dll", "api-ms-win-core-synch-l1-2-0.dll", "api-ms-win-core-winrt-error-l1-1-0.dll",
    # The time the computer has been awake (Windows 10 and later).
    "api-ms-win-core-realtime-l1-1-1.dll",
    # Random numbers for the collaboration link's encryption (every Windows since Vista).
    "bcrypt.dll",
    "bcryptprimitives.dll", "combase.dll", "dwmapi.dll", "dxgi.dll", "gdi32.dll", "imm32.dll", "iphlpapi.dll",
    "kernel32.dll", "mmdevapi.dll", "ntdll.dll", "ole32.dll", "oleaut32.dll", "opengl32.dll",
    "setupapi.dll", "shell32.dll", "uiautomationcore.dll", "user32.dll", "uxtheme.dll", "winmm.dll", "ws2_32.dll",
    # The request for the list of releases (every Windows since XP).
    "winhttp.dll",
    # The stage host's graphics and text (Direct3D 11, its shader compiler, Direct2D,
    # DirectComposition, DirectWrite) and the property store its movie reading uses: all in
    # System32 on every Windows 10.
    "d2d1.dll", "d3d11.dll", "d3dcompiler_47.dll", "dcomp.dll", "dwrite.dll", "propsys.dll"
)
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$dumpbin = $null
if (Test-Path $vswhere) {
    $dumpbin = & $vswhere -latest -products * -find "VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe" | Select-Object -First 1
}
if (-not $dumpbin) {
    Bad "dumpbin.exe (Visual Studio's C++ tools) was not found: the programs' DLLs cannot be checked"
} else {
    foreach ($p in $programs) {
        $deps = & $dumpbin /nologo /dependents $p | Where-Object { $_ -match '^\s+\S+\.dll\s*$' } | ForEach-Object { $_.Trim() }
        Write-Host "verify: $(Split-Path -Leaf $p) loads: $($deps -join ', ')"
        if ($deps.Count -eq 0) { Bad "dumpbin listed no DLLs for $p" }
        foreach ($d in $deps) {
            # -notcontains compares without case, as Windows names DLLs.
            if ($systemDlls -notcontains $d) { Bad "$p loads $d, which is not a DLL every Windows 10 has" }
        }
    }
}

# The licences require their notices: every crate the programs link is named, at its version.
$python = Get-Command python -ErrorAction SilentlyContinue
if (-not $python) { $python = Get-Command py -ErrorAction SilentlyContinue }
if (-not $python) {
    Bad "Python was not found: the third-party notices cannot be checked"
} else {
    $script = Join-Path (Split-Path -Parent $PSScriptRoot) "scripts\third-party-notices.py"
    $ErrorActionPreference = "Continue"
    & $python.Source -I $script check (Join-Path $Folder "THIRD-PARTY-NOTICES.txt") 2>&1 | Out-Host
    if ($LASTEXITCODE -ne 0) { Bad "THIRD-PARTY-NOTICES.txt does not name every crate the programs link" }
    $ErrorActionPreference = "Stop"
}

if ($failures.Count -gt 0) {
    Write-Host "verify: $($failures.Count) problem(s)"
    exit 1
}
Write-Host "verify: $Folder ok (openLab $Version)"
exit 0
