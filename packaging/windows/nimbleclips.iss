; Inno Setup script for the Windows installer. Built by .github/workflows/release.yml:
;   ISCC /DVersion=x.y.z packaging\windows\nimbleclips.iss
; The dist-windows folder holds nimbleclips.exe, ffmpeg.exe and their text files.

[Setup]
AppId={{6C0D5F0E-3B7A-4C55-9E0B-6B1F6A2D9C41}
AppName=NimbleClips
AppVersion={#Version}
AppPublisher=nimblebrisk
AppPublisherURL=https://github.com/nimblebrisk/nimbleclips
; Per-user install: no administrator prompt.
PrivilegesRequired=lowest
DefaultDirName={autopf}\NimbleClips
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..
OutputBaseFilename=nimbleclips-windows-x86_64-setup
UninstallDisplayIcon={app}\nimbleclips.exe
SetupIconFile=..\..\assets\nimbleclips.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\dist-windows\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The AppUserModelID must match src/appid.rs.
Name: "{autoprograms}\NimbleClips"; Filename: "{app}\nimbleclips.exe"; AppUserModelID: "io.github.nimblebrisk.nimbleclips"
Name: "{autodesktop}\NimbleClips"; Filename: "{app}\nimbleclips.exe"; AppUserModelID: "io.github.nimblebrisk.nimbleclips"; Tasks: desktopicon

[Registry]
; Remove the "launch at login" entry (created from the app's settings) on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "NimbleClips"; Flags: dontcreatekey uninsdeletevalue

; The name shown on notifications.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\io.github.nimblebrisk.nimbleclips"; ValueType: string; ValueName: "DisplayName"; ValueData: "NimbleClips"; Flags: uninsdeletekey

[Run]
Filename: "{app}\nimbleclips.exe"; Description: "Start NimbleClips"; Flags: nowait postinstall skipifsilent
