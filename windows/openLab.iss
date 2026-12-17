; SPDX-License-Identifier: GPL-3.0-or-later
; The openLab installer for Windows (Inno Setup 6). build.ps1 compiles it with
;   /DAppVersion=<version> /DAppNumber=<x.y.z.0> /DSource=<staged folder> /DOutput=<folder>
;   /DIcon=<openLab.ico>
; It installs for the user who runs it (no administrator), under %LOCALAPPDATA%\Programs\openLab,
; with a Start menu entry, the .openlab file type and an uninstaller.

#ifndef AppVersion
  #error AppVersion is not defined
#endif
#ifndef AppNumber
  #error AppNumber is not defined
#endif
#ifndef Source
  #error Source is not defined
#endif
#ifndef Output
  #define Output "."
#endif
#ifndef Icon
  #define Icon "openLab.ico"
#endif

[Setup]
; Never change: Windows knows the installed app by it (upgrades and the uninstaller).
AppId={{231F0382-F717-4FB1-94AD-C9347CE3EB15}
AppName=openLab
AppVersion={#AppVersion}
AppVerName=openLab {#AppVersion}
AppPublisher=openLab
VersionInfoVersion={#AppNumber}
DefaultDirName={autopf}\openLab
DisableDirPage=auto
DefaultGroupName=openLab
DisableProgramGroupPage=yes
; Per user: no administrator and no elevation prompt.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#Output}
OutputBaseFilename=openLab-{#AppVersion}-windows-x64-setup
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\openLab.exe
UninstallDisplayName=openLab
ChangesAssociations=yes
; An app or engine still running from an earlier install is asked to close first.
CloseApplications=yes
RestartApplications=no
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#Source}\openLab.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\openlab-engine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\openlab-stage.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\openLab"; Filename: "{app}\openLab.exe"

; The .openlab file type, for this user: a show opened from Explorer starts the app with its path
; (an app already running is handed the file). Removed again by the uninstaller.
[Registry]
Root: HKA; Subkey: "Software\Classes\.openlab"; ValueType: string; ValueName: ""; ValueData: "openLab.Workspace"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\openLab.Workspace"; ValueType: string; ValueName: ""; ValueData: "openLab Workspace"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\openLab.Workspace\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\openLab.exe,0"
Root: HKA; Subkey: "Software\Classes\openLab.Workspace\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\openLab.exe"" ""%1"""

[Run]
Filename: "{app}\openLab.exe"; Description: "{cm:LaunchProgram,openLab}"; Flags: nowait postinstall skipifsilent

; The engine plays on when the app goes away: one still running from this folder is ended, or its
; program could not be removed. The app goes first, so the engine has no app to start again and no
; new engine is started for the app.
[UninstallRun]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -Command ""foreach ($n in 'openLab','openlab-engine','openlab-stage') {{ Get-Process $n -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -and $_.Path.StartsWith('{code:QuotedApp}\', [StringComparison]::OrdinalIgnoreCase) } | Stop-Process -Force }"""; Flags: runhidden waituntilterminated; RunOnceId: "EndOpenLab"

[Code]
// The install folder for a single-quoted PowerShell string, where a quote is written twice: a
// folder such as C:\Users\O'Brien\... would otherwise end the string early. (A folder name cannot
// hold a double quote.)
function QuotedApp(Param: String): String;
begin
  Result := ExpandConstant('{app}');
  StringChangeEx(Result, '''', '''''', True);
end;
