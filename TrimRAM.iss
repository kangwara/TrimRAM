; TrimRAM Inno Setup Script

#define MyAppName "TrimRAM"
#define MyAppVersion "1.0.0"
#define MyAppPublisher "kangwara"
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
ShowLanguageDialog=yes
LanguageDetectionMethod=uilanguage
DisableWelcomePage=no
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=no
LicenseFile=assets\installer\LICENSE_INSTALLER.txt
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
WizardStyle=modern dynamic
WizardSizePercent=105,105
WizardImageFile=assets\installer\wizard_large.bmp,assets\installer\wizard_large_200.bmp
WizardSmallImageFile=assets\installer\wizard_small.bmp,assets\installer\wizard_small_200.bmp
WizardImageFileDynamicDark=assets\installer\wizard_large.bmp,assets\installer\wizard_large_200.bmp
WizardSmallImageFileDynamicDark=assets\installer\wizard_small.bmp,assets\installer\wizard_small_200.bmp
WizardImageStretch=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "id"; MessagesFile: "assets\installer\Indonesian.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "ko"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "ptBR"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "zhCN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "zhTW"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"

[Messages]
en.WelcomeLabel1=Welcome to [name]
en.WelcomeLabel2=This will install [name/ver] on your computer.%n%nTrimRAM is a lightweight, native Windows utility that keeps browser memory usage under control without slowing you down.
en.FinishedHeadingLabel=TrimRAM is ready
en.FinishedLabelNoIcons=TrimRAM has been installed on your computer.

id.WelcomeLabel1=Selamat datang di [name]
id.WelcomeLabel2=Proses ini akan memasang [name/ver] di komputer Anda.%n%nTrimRAM adalah utilitas Windows ringan yang menjaga pemakaian memori browser tetap terkendali tanpa memperlambat kinerja.
id.FinishedHeadingLabel=TrimRAM siap digunakan
id.FinishedLabelNoIcons=TrimRAM telah terpasang di komputer Anda.

[CustomMessages]
en.AutoStartTask=Start TrimRAM automatically with Windows (minimized to tray)
id.AutoStartTask=Jalankan TrimRAM otomatis saat Windows menyala (minimize ke tray)
de.AutoStartTask=TrimRAM automatisch mit Windows starten (im Infobereich minimiert)
es.AutoStartTask=Iniciar TrimRAM automáticamente con Windows (minimizado en la bandeja)
fr.AutoStartTask=Démarrer TrimRAM automatiquement avec Windows (réduit dans la barre d'état)
ja.AutoStartTask=Windows 起動時に TrimRAM を自動起動する（トレイに最小化）
ko.AutoStartTask=Windows 시작 시 TrimRAM 자동 실행 (트레이로 최소화)
ptBR.AutoStartTask=Iniciar o TrimRAM automaticamente com o Windows (minimizado na bandeja)
zhCN.AutoStartTask=随 Windows 自动启动 TrimRAM（最小化到托盘）
zhTW.AutoStartTask=隨 Windows 自動啟動 TrimRAM（最小化至系統匣）

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:AutoStartTask}"; GroupDescription: "{cm:AutoStartProgramGroupDescription}"; Flags: unchecked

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

[Code]
var
  GitHubButton: TNewButton;
  ReportBugButton: TNewButton;

procedure GitHubButtonClick(Sender: TObject);
var
  ErrorCode: Integer;
begin
  ShellExec('open', 'https://github.com/kangwara/TrimRAM', '', '', SW_SHOWNORMAL, ewNoWait, ErrorCode);
end;

procedure ReportBugButtonClick(Sender: TObject);
var
  ErrorCode: Integer;
begin
  ShellExec('open', 'https://github.com/kangwara/TrimRAM/issues', '', '', SW_SHOWNORMAL, ewNoWait, ErrorCode);
end;

procedure InitializeWizard;
begin
  GitHubButton := TNewButton.Create(WizardForm);
  GitHubButton.Parent := WizardForm;
  GitHubButton.Caption := 'GitHub';
  GitHubButton.Left := ScaleX(16);
  GitHubButton.Top := WizardForm.CancelButton.Top;
  GitHubButton.Width := ScaleX(74);
  GitHubButton.Height := WizardForm.CancelButton.Height;
  GitHubButton.Anchors := [akLeft, akBottom];
  GitHubButton.OnClick := @GitHubButtonClick;

  ReportBugButton := TNewButton.Create(WizardForm);
  ReportBugButton.Parent := WizardForm;
  ReportBugButton.Caption := 'Report Bug';
  ReportBugButton.Left := GitHubButton.Left + GitHubButton.Width + ScaleX(8);
  ReportBugButton.Top := WizardForm.CancelButton.Top;
  ReportBugButton.Width := ScaleX(88);
  ReportBugButton.Height := WizardForm.CancelButton.Height;
  ReportBugButton.Anchors := [akLeft, akBottom];
  ReportBugButton.OnClick := @ReportBugButtonClick;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigPath: string;
  LangCode: string;
  JsonContent: string;
begin
  if CurStep = ssPostInstall then
  begin
    ConfigPath := ExpandConstant('{app}\trimram.json');
    if not FileExists(ConfigPath) then
    begin
      LangCode := ActiveLanguage;
      if LangCode = 'ptBR' then
        LangCode := 'pt-BR'
      else if LangCode = 'zhCN' then
        LangCode := 'zh-CN'
      else if LangCode = 'zhTW' then
        LangCode := 'zh-TW';

      JsonContent := '{"language": "' + LangCode + '"}' + #13#10;
      SaveStringToFile(ConfigPath, JsonContent, False);
    end;
  end;
end;
