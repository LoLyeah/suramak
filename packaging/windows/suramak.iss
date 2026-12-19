; Suramak - Per-user Windows installer (Inno Setup 6, M14g).
;
; Builds a per-user (non-admin) installer into %LOCALAPPDATA%\Programs\Suramak.
; Upgrading over an existing install replaces the binaries in place without
; touching user data under %LOCALAPPDATA%\Suramak\.
;
; Build from repo root after building release binaries:
;   cargo build --release -p suramak-ui -p suramak-cli
;   iscc packaging\windows\suramak.iss
; Override version if needed:
;   iscc /DMyAppVersion=0.9.0 packaging\windows\suramak.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.10.0"
#endif

#define MyAppName "Suramak"
#define MyAppPublisher "Suramak"
#define MyAppURL "https://github.com/LoLyeah/suramak"
#define MyAppExeName "suramak.exe"
#define MyAppCliName "suramak-cli.exe"
#define MyAumid "LoLyeah.Suramak"

[Setup]
AppId={{D6E9D7B2-6C5A-4B6C-9F6A-3E1F4C92B801}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={localappdata}\Programs\Suramak
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE
SetupIconFile=suramak.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
OutputDir=..\..\build\windows-installer
OutputBaseFilename=Suramak-v{#MyAppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=no
AppMutex=Local\Suramak-SingleInstance
CloseApplications=yes
RestartApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\{#MyAppCliName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\build\windows-pkg\sherpa-dlls\sherpa-onnx-c-api.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\build\windows-pkg\sherpa-dlls\onnxruntime.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\build\windows-pkg\sherpa-dlls\onnxruntime_providers_shared.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "{#MyAumid}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "{#MyAumid}"; Tasks: desktopicon

[Registry]
; Per-user AppUserModelID registration for taskbar identity and toast notifications (D5).
; Removed cleanly on uninstall; no HKLM writes.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#MyAumid}"; ValueType: string; ValueName: "DisplayName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#MyAumid}"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\{#MyAppExeName}"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

; User data in %LOCALAPPDATA%\Suramak\ (suramak.db, settings.toml, models\,
; recordings\, suramak.log) is intentionally preserved across upgrades and
; uninstalls so transcripts and downloaded models are never lost silently.
; To remove user data manually (or customize an uninstall), see docs/windows.md.
; [UninstallDelete]
; Type: filesandordirs; Name: "{localappdata}\Suramak"
