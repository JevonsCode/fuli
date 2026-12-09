; Optional Inno Setup script for a Windows installer of FULI NEXT.
; Compile with: iscc packaging\windows\fuli-installer.iss
;
; FULI NEXT installs beside a released FULI: its own folder, its own start-menu entry and
; its own sign-in entry, so neither replaces the other.

#define MyAppName "FULI NEXT"
#define MyAppVersion "1.0.0-next.11"
#define MyAppPublisher "FULI"
; The background service: it shows the tray icon and opens the window on a click.
#define MyAppExeName "fuli-daemon.exe"

[Setup]
AppId={{8F54A3F1-6A9C-4E12-A2B8-7D4C52E10A91}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\FULI NEXT
DefaultGroupName=FULI NEXT
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist-next
OutputBaseFilename=FULI-NEXT-{#MyAppVersion}-windows-x64-setup
SetupIconFile=..\..\brand\png\app-icon\fuli-app.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "..\..\target\release\fuli-daemon.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\fuli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\fuli-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\brand\png\app-icon\fuli-app.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\FULI NEXT"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\fuli-app.ico"
Name: "{autodesktop}\FULI NEXT"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\fuli-app.ico"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"
Name: "startup"; Description: "Start FULI NEXT when I sign in to Windows"; GroupDescription: "Startup:"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "FULI NEXT"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Start FULI NEXT now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\fuli.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopFuliNext"
