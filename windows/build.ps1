# SPDX-License-Identifier: GPL-3.0-or-later
<#
.SYNOPSIS
Builds the openLab packages for Windows x64: a portable zip and an installer.

.DESCRIPTION
Run on Windows with Rust (the toolchain in engine/rust-toolchain.toml), the Visual Studio C++ build
tools and the Windows SDK (rc.exe) installed, and Inno Setup 6 for the installer:

    powershell -ExecutionPolicy Bypass -File windows\build.ps1 [-Out <folder>] [-NoInstaller]

It builds openLab.exe (the app), openlab-engine.exe and openlab-stage.exe in release with the C
runtime linked in (a clean Windows 10 needs nothing else), each with its version, the manifest
(per-monitor DPI, long paths, UTF-8, no elevation) and the app's icon; puts them with the licence
and the third-party notices in <Out>\openLab; checks them (verify.ps1); then writes
openLab-<version>-windows-x64.zip and openLab-<version>-windows-x64-setup.exe in <Out>.
#>
param(
    [string]$Out = "",
    [switch]$NoInstaller
)
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
$engine = Join-Path $repo "engine"
if (-not $Out) { $Out = Join-Path $engine "target\package" }
$Out = [System.IO.Path]::GetFullPath($Out)
$target = "x86_64-pc-windows-msvc"

function Fail([string]$why) {
    Write-Host "build.ps1: $why"
    exit 1
}

# Runs a program and gives its exit status, its output on the console. What it writes on stderr
# (cargo's progress) is not an error here, in Windows PowerShell as in PowerShell 7.
function Invoke-Native([scriptblock]$block) {
    $ErrorActionPreference = "Continue"
    & $block 2>&1 | Out-Host
    return $LASTEXITCODE
}

# One version for the release: the workspace's.
$line = Select-String -Path (Join-Path $engine "Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if (-not $line) { Fail "no version in engine\Cargo.toml" }
$version = $line.Matches[0].Groups[1].Value
$parts = @(($version -replace '[-+].*$', '').Split('.') | ForEach-Object { [int]$_ })
while ($parts.Count -lt 4) { $parts += 0 }
$number = ($parts[0..3] -join '.')
$commas = ($parts[0..3] -join ',')
Write-Host "openLab $version ($number) for $target"

$rc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\rc.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (-not $rc) {
    $found = Get-Command rc.exe -ErrorAction SilentlyContinue
    if ($found) { $rc = Get-Item $found.Source }
}
if (-not $rc) { Fail "rc.exe (the Windows SDK's resource compiler) was not found" }

$work = Join-Path $Out "resources"
New-Item -ItemType Directory -Force -Path $work | Out-Null

# A program's resources: its version, the manifest and, for the app, the icon. Numeric constants
# stand for winver.h's, so rc.exe needs no include path.
function New-Resources([string]$name, [string]$file, [string]$description, [bool]$icon) {
    $esc = { param($p) $p.Replace('\', '\\') }
    $manifest = & $esc (Join-Path $PSScriptRoot "openLab.manifest")
    $lines = @()
    if ($icon) {
        $lines += "1 ICON `"$(& $esc (Join-Path $PSScriptRoot 'openLab.ico'))`""
    }
    $lines += "1 24 `"$manifest`""
    $lines += @(
        "1 VERSIONINFO",
        "FILEVERSION $commas",
        "PRODUCTVERSION $commas",
        "FILEFLAGSMASK 0x3F",
        "FILEFLAGS 0",
        "FILEOS 0x40004",
        "FILETYPE 1",
        "FILESUBTYPE 0",
        "BEGIN",
        "  BLOCK `"StringFileInfo`"",
        "  BEGIN",
        "    BLOCK `"040904B0`"",
        "    BEGIN",
        "      VALUE `"CompanyName`", `"openLab`"",
        "      VALUE `"FileDescription`", `"$description`"",
        "      VALUE `"FileVersion`", `"$version`"",
        "      VALUE `"InternalName`", `"$name`"",
        "      VALUE `"LegalCopyright`", `"GPL-3.0-or-later`"",
        "      VALUE `"OriginalFilename`", `"$file`"",
        "      VALUE `"ProductName`", `"openLab`"",
        "      VALUE `"ProductVersion`", `"$version`"",
        "    END",
        "  END",
        "  BLOCK `"VarFileInfo`"",
        "  BEGIN",
        "    VALUE `"Translation`", 0x409, 1200",
        "  END",
        "END"
    )
    $script = Join-Path $work "$name.rc"
    $res = Join-Path $work "$name.res"
    Set-Content -Path $script -Value $lines -Encoding ASCII
    if ((Invoke-Native { & $rc.FullName /nologo /fo $res $script }) -ne 0) { Fail "rc.exe failed on $script" }
    return $res
}

# The C runtime is linked into every crate's code (C dependencies' too: cc reads the target
# feature), so the programs need no Visual C++ runtime installed. --target keeps the flag off build
# scripts and procedural macros.
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-feature=+crt-static"
$programs = @(
    @{ Package = "openlab-app"; Bin = "openlab-app"; File = "openLab.exe"; Description = "openLab"; Icon = $true },
    @{ Package = "openlab-engine"; Bin = "openlab-engine"; File = "openlab-engine.exe"; Description = "openLab engine"; Icon = $false },
    @{ Package = "openlab-video"; Bin = "openlab-stage"; File = "openlab-stage.exe"; Description = "openLab stage host"; Icon = $false }
)
Push-Location $engine
try {
    foreach ($p in $programs) {
        $res = New-Resources $p.Bin $p.File $p.Description $p.Icon
        # Only the program itself is linked with its resources (`cargo rustc` passes them to it alone).
        $code = Invoke-Native { cargo rustc --release --locked --target $target -p $p.Package --bin $p.Bin -- -C "link-arg=$res" }
        if ($code -ne 0) { Fail "cargo could not build $($p.Bin)" }
    }
} finally {
    Pop-Location
}

$stage = Join-Path $Out "openLab"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
$built = Join-Path $engine "target\$target\release"
foreach ($p in $programs) {
    Copy-Item (Join-Path $built "$($p.Bin).exe") (Join-Path $stage $p.File)
}
Copy-Item (Join-Path $repo "LICENSE") (Join-Path $stage "LICENSE.txt")
Copy-Item (Join-Path $repo "THIRD-PARTY-NOTICES.txt") (Join-Path $stage "THIRD-PARTY-NOTICES.txt")

$code = Invoke-Native { & (Join-Path $PSScriptRoot "verify.ps1") -Folder $stage -Version $version }
if ($code -ne 0) { Fail "the programs did not pass verify.ps1" }

$zip = Join-Path $Out "openLab-$version-windows-x64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Write-Host "portable: $zip"

if ($NoInstaller) { exit 0 }
$iscc = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
    $found = Get-Command iscc.exe -ErrorAction SilentlyContinue
    if ($found) { $iscc = $found.Source }
}
if (-not $iscc) { Fail "Inno Setup 6 (ISCC.exe) was not found; install it or pass -NoInstaller" }
$icon = Join-Path $PSScriptRoot "openLab.ico"
$script = Join-Path $PSScriptRoot "openLab.iss"
$code = Invoke-Native { & $iscc /Q "/DAppVersion=$version" "/DAppNumber=$number" "/DSource=$stage" "/DOutput=$Out" "/DIcon=$icon" $script }
if ($code -ne 0) { Fail "Inno Setup could not build the installer" }
Write-Host "installer: $(Join-Path $Out "openLab-$version-windows-x64-setup.exe")"
exit 0
