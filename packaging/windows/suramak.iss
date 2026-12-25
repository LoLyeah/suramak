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
  #define MyAppVersion "0.13.0"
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
ChangesAssociations=yes
AppMutex=Local\Suramak-SingleInstance
CloseApplications=yes
RestartApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "associatefiles"; Description: "Register Suramak in ""Open with"" for audio and video files"; GroupDescription: "File associations:"; Flags: unchecked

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

; Opt-in per-user "Open with Suramak" registration for supported audio/video formats (M30.1).
; Never overrides the user's existing default media player; cleaned up on uninstall.
Root: HKCU; Subkey: "Software\Classes\Suramak.MediaFile"; ValueType: string; ValueName: ""; ValueData: "Suramak Audio/Video File"; Flags: uninsdeletekey; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\Suramak.MediaFile\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\Suramak.MediaFile\shell\open"; ValueType: string; ValueName: ""; ValueData: "Transcribe with Suramak"; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\Suramak.MediaFile\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\Applications\{#MyAppExeName}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\Applications\{#MyAppExeName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles
Root: HKCU; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "Suramak.MediaFile"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatefiles

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

; User data in %LOCALAPPDATA%\Suramak\ (suramak.db, settings.toml, models\,
; recordings\, suramak.log) is intentionally preserved across upgrades and
; uninstalls so transcripts and downloaded models are never lost silently.
; To remove user data manually (or customize an uninstall), see docs/windows.md.
; [UninstallDelete]
; Type: filesandordirs; Name: "{localappdata}\Suramak"
