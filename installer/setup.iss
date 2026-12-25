; Inno Setup 6 用のインストーラー定義。
; 先に cargo build --release を実行し、ISCC.exe installer\setup.iss でビルドする。
; 出力先は target\installer。/DSourceExe=<パス> で別の exe を指定できる。

#ifndef SourceExe
  #define SourceExe "..\target\release\switchbot_camera.exe"
#endif

#define AppName "SwitchBot Camera Viewer"
#define AppExe "switchbot_camera.exe"
#define AppUrl "https://github.com/LainZero/SwitchBotCameraViewer"
; バージョンは exe（元は Cargo.toml）から取り込む
#define AppVersion GetStringFileInfo(SourceExe, "ProductVersion")
#if AppVersion == ""
  #error exe からバージョンを取得できません
#endif

[Setup]
; AppId は更新時に同じアプリと判定するための ID。変更しないこと
AppId={{98ACE6CA-2356-4299-B7BC-EC11B6FFB62B}
AppName={#AppName}
; 起動中なら終了を促す。名前は src\main.rs の mark_running と合わせること
AppMutex=SwitchBotCameraViewer_Running
CloseApplications=no
AppVersion={#AppVersion}
AppPublisher=LainZero
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\SwitchBotCameraViewer
DisableProgramGroupPage=yes
; ユーザーごとのフォルダに入れるため、管理者権限は不要
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputDir=..\target\installer
OutputBaseFilename=SwitchBotCameraViewer-v{#AppVersion}-setup
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Languages]
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent
Filename: "ms-windows-store://pdp/?ProductId=9NMZLZ57R3T7"; Description: "映像の表示に必要な「HEVC ビデオ拡張機能」を Microsoft Store で開く（未導入の場合）"; Flags: shellexec nowait postinstall skipifsilent unchecked

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Dir: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  Dir := ExpandConstant('{userappdata}\SwitchBotCameraViewer');
  if FileExists(Dir + '\config.json') then
    if SuppressibleMsgBox('接続設定（カメラのパスワードや API トークンを含む）も削除しますか？' + #13#10 +
      '再インストールして使う場合は「いいえ」を選んでください。',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
    begin
      DeleteFile(Dir + '\config.json');
      RemoveDir(Dir);
    end;
end;
