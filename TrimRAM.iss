; TrimRAM Inno Setup Script

#define MyAppName "TrimRAM"
#define MyAppVersion "1.0.0"
#define MyAppPublisher "Tuanwara"
#define MyAppURL "https://github.com/kangwara/TrimRAM"
#define MyAppExeName "TrimRAM.exe"

[Setup]
AppId={{8E9A3F42-6C5B-4D1E-9A7C-2F4B8E1D3A90}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableWelcomePage=no
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=no
SetupIconFile=assets\trimram.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=dist
OutputBaseFilename=TrimRAM_v{#MyAppVersion}_Setup
AppMutex=Local\TrimRAM_SingleInstance_Mutex
CloseApplications=yes
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
WizardSizePercent=105,105
WizardImageFile=assets\installer\wizard_large.bmp,assets\installer\wizard_large_200.bmp
WizardSmallImageFile=assets\installer\wizard_small.bmp,assets\installer\wizard_small_200.bmp
WizardImageStretch=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
WelcomeLabel1=Welcome to [name]
WelcomeLabel2=This will install [name/ver] on your computer.%n%nTrimRAM is a lightweight, native Windows utility that keeps browser memory usage under control without slowing you down.
FinishedHeadingLabel=TrimRAM is ready
FinishedLabelNoIcons=TrimRAM has been installed on your computer.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start {#MyAppName} automatically with Windows (minimized to tray)"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
; Note: User configuration (trimram.json) is intentionally omitted here and from [UninstallDelete]
; so existing user settings and profiles are preserved across upgrades.
Source: "target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#MyAppName}"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
