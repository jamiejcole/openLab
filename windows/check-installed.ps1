# SPDX-License-Identifier: GPL-3.0-or-later
<#
.SYNOPSIS
Installs openLab from its installer, runs the installed app's self-check, then uninstalls it and
checks only the user's data is left. CI's windows-package job runs it; it also runs by hand on a
computer without openLab installed.

.DESCRIPTION
    check-installed.ps1 -Setup <openLab-...-setup.exe> -Out <folder>

It installs into a folder whose name has a quote and a space, as a user's folder can, and the
self-check (openLab.exe --self-check <folder>) makes a workspace, adds a sound, GOes, waits for the
cue's time to move, pictures its own window (window.png), stops, saves and quits. Meanwhile this
script pictures the whole screen (screen.png). The check passes only if the cue played: run it on a
computer with an output device. Then the app is started again and the uninstaller run while it and
its engine run. Everything, with the app's and engine's logs, is left in <Out>.
#>
param(
    [Parameter(Mandatory = $true)][string]$Setup,
    [Parameter(Mandatory = $true)][string]$Out
)
$ErrorActionPreference = "Stop"
$Out = [System.IO.Path]::GetFullPath($Out)
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$failures = @()
function Bad([string]$why) {
    Write-Host "check-installed: FAIL $why"
    $script:failures += $why
}
function Wait-Until([int]$seconds, [scriptblock]$done) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) {
        if (& $done) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return (& $done)
}
function Running([string]$dir) {
    @(Get-Process openLab, openlab-engine, openlab-stage -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith("$dir\", [StringComparison]::OrdinalIgnoreCase) })
}
function Picture-Screen([string]$path) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $partial = "$path.part"
    $bitmap.Save($partial, [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose()
    $bitmap.Dispose()
    Move-Item -Force $partial $path
}

$dir = Join-Path $env:LOCALAPPDATA "Programs\openLab's check"
$appId = "{231F0382-F717-4FB1-94AD-C9347CE3EB15}_is1"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$appId"
$shortcut = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\openLab.lnk"
$classes = "HKCU:\Software\Classes"
if (Test-Path $dir) { Write-Host "check-installed: $dir is there before installing"; exit 1 }

# Install, silently, as this user.
$p = Start-Process -FilePath $Setup -PassThru -Wait -ArgumentList @(
    "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=`"$dir`"", "/LOG=`"$(Join-Path $Out 'install.log')`"")
if ($p.ExitCode -ne 0) { Bad "the installer ended with $($p.ExitCode)" }
foreach ($f in @("openLab.exe", "openlab-engine.exe", "openlab-stage.exe", "LICENSE.txt", "THIRD-PARTY-NOTICES.txt")) {
    if (-not (Test-Path (Join-Path $dir $f))) { Bad "$f was not installed in $dir" }
}
if (-not (Test-Path $shortcut)) { Bad "no Start menu entry at $shortcut" }
if (-not (Test-Path $uninstallKey)) { Bad "no uninstaller is registered ($uninstallKey)" }
# The .openlab file type opens the installed app with the file.
$ext = (Get-ItemProperty "$classes\.openlab" -ErrorAction SilentlyContinue).'(default)'
$open = (Get-ItemProperty "$classes\openLab.Workspace\shell\open\command" -ErrorAction SilentlyContinue).'(default)'
$iconAt = (Get-ItemProperty "$classes\openLab.Workspace\DefaultIcon" -ErrorAction SilentlyContinue).'(default)'
if ($ext -ne "openLab.Workspace") { Bad ".openlab is not the app's file type ('$ext')" }
if ($open -ne "`"$dir\openLab.exe`" `"%1`"") { Bad "a show opens with '$open'" }
if ($iconAt -ne "$dir\openLab.exe,0") { Bad "the file type's icon is '$iconAt'" }
if ($failures.Count -gt 0) { exit 1 }

# The self-check, with the screen pictured while the cue plays.
$check = Join-Path $Out "self-check"
$app = Start-Process -FilePath (Join-Path $dir "openLab.exe") -PassThru -ArgumentList @("--self-check", "`"$check`"")
$pictured = Wait-Until 200 { Test-Path (Join-Path $check "window.png") }
if ($pictured) {
    Picture-Screen (Join-Path $check "screen.png")
} else {
    Picture-Screen (Join-Path $Out "screen-no-window-picture.png")
    Bad "the app took no picture of its window"
}
if (-not $app.WaitForExit(200000)) {
    Picture-Screen (Join-Path $Out "screen-still-running.png")
    Bad "the app had not ended after its self-check's time"
    $app.Kill()
} elseif ($app.ExitCode -ne 0) {
    Bad "the self-check ended with $($app.ExitCode)"
}
$report = Join-Path $check "self-check.txt"
if (Test-Path $report) {
    $said = (Get-Content $report -Raw).Trim()
    Write-Host "check-installed: self-check: $said"
    # A refused GO passes the self-check where there is no device; here there must be one.
    if (-not $said.StartsWith("PASS played")) { Bad "the self-check did not see the cue play" }
} else {
    Bad "the self-check wrote no report"
}
# The app's goodbye ends the engine: nothing of openLab runs any more.
if (-not (Wait-Until 30 { (Running $dir).Count -eq 0 })) {
    Bad "still running after the app quit: $((Running $dir | ForEach-Object { $_.Name }) -join ', ')"
    Running $dir | Stop-Process -Force
}

# A failed check: what the installed engine says when started alone (its stderr is not kept when
# the app starts it), for the run's record.
if ($failures.Count -gt 0) {
    $support = Join-Path $Out "engine-alone"
    New-Item -ItemType Directory -Force -Path $support | Out-Null
    $empty = Join-Path $support "stdin.txt"
    Set-Content -Path $empty -Value $null
    $alone = Start-Process -FilePath (Join-Path $dir "openlab-engine.exe") -PassThru -NoNewWindow `
        -ArgumentList @("--app-support", "`"$support`"") -RedirectStandardInput $empty `
        -RedirectStandardOutput (Join-Path $support "stdout.txt") -RedirectStandardError (Join-Path $support "stderr.txt")
    if ($alone.WaitForExit(15000)) {
        Write-Host "check-installed: the engine alone ended with $($alone.ExitCode)"
    } else {
        Write-Host "check-installed: the engine alone was still running after 15 s"
        $alone.Kill()
    }
    Get-Content (Join-Path $support "stderr.txt") -ErrorAction SilentlyContinue | Select-Object -First 20 |
        ForEach-Object { Write-Host "check-installed: engine: $_" }
}

# The user's data: kept, and copied out for the run's record.
$data = Join-Path $env:APPDATA "openLab"
if (Test-Path $data) {
    Copy-Item -Recurse -Force $data (Join-Path $Out "user-data") -ErrorAction SilentlyContinue
}

# Uninstall while the app and its engine run: the uninstaller ends them. Its program hands over to a
# copy of itself and ends at once: wait for the folder to go.
$uninstaller = Join-Path $dir "unins000.exe"
if (-not (Test-Path $uninstaller)) {
    Bad "no uninstaller in $dir"
} else {
    $again = Start-Process -FilePath (Join-Path $dir "openLab.exe") -PassThru
    $both = Wait-Until 60 { @(Running $dir | Where-Object { $_.Name -eq "openlab-engine" }).Count -gt 0 }
    if (-not $both) { Bad "the app started again ran no engine: $((Running $dir | ForEach-Object { $_.Name }) -join ', ')" }
    Start-Process -FilePath $uninstaller -Wait -ArgumentList @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART") | Out-Null
    if (-not (Wait-Until 120 { -not (Test-Path $dir) })) {
        Bad "$dir is left after uninstalling: $((Get-ChildItem -Recurse $dir | ForEach-Object { $_.FullName }) -join ', ')"
    }
    if (-not (Wait-Until 30 { (Running $dir).Count -eq 0 })) {
        Bad "still running after uninstalling: $((Running $dir | ForEach-Object { $_.Name }) -join ', ')"
        Running $dir | Stop-Process -Force
    }
    if (-not $again.HasExited) { Bad "the app started before uninstalling still runs" ; $again.Kill() }
}
if (Test-Path $shortcut) { Bad "the Start menu entry is left" }
if (Test-Path $uninstallKey) { Bad "the uninstaller's registration is left" }
foreach ($key in @("$classes\.openlab", "$classes\openLab.Workspace")) {
    if (Test-Path $key) { Bad "$key is left" }
}
if (-not (Test-Path $data)) { Write-Host "check-installed: (the app left no user data)" }

if ($failures.Count -gt 0) {
    Write-Host "check-installed: $($failures.Count) problem(s)"
    exit 1
}
Write-Host "check-installed: installed, checked itself, uninstalled; only $data is left"
exit 0
