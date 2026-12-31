#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{7C1B5E0A-3F62-4B8E-9D4A-E1A1A0B5C2D7}
AppName=elainahub
AppVersion={#AppVersion}
AppPublisher=silverwolf-x
DefaultDirName={localappdata}\Programs\elainahub
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
SetupArchitecture=x64
OutputDir=..\dist
OutputBaseFilename=elainahub-setup-x64
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\elainahub.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
chinesesimplified.RemoveData=是否同时删除用户数据（渠道配置和请求日志）？%n%n%1
english.RemoveData=Also delete your data (channel settings and request logs)?%n%n%1
chinesesimplified.RemoveFailed=部分数据无法删除，请手动删除：%n%n%1
english.RemoveFailed=Some data could not be deleted. Please delete it manually:%n%n%1

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\dist\app\elainahub.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\app\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\app\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\app\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\app\ui\*"; DestDir: "{app}\ui"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist\app\tray\*"; DestDir: "{app}\tray"; Flags: ignoreversion recursesubdirs createallsubdirs
; 外部插件放进数据目录，装好后都没启用。文件换过之后，用过它的人要在插件页再确认一次。
Source: "..\dist\app\data\plugins\*.dll"; DestDir: "{localappdata}\elainahub\plugins"; Flags: ignoreversion

; 界面文件名带哈希，升级时先删旧的，不然越积越多。
[InstallDelete]
Type: filesandordirs; Name: "{app}\ui"
Type: filesandordirs; Name: "{app}\tray"

; 托盘菜单里打开过“开机启动”就有这一项。
[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "elainahub"; Flags: uninsdeletevalue

[UninstallDelete]
; 程序运行时复制出来的那份。配置和日志由下面的提问决定。
Type: filesandordirs; Name: "{localappdata}\elainahub\plugins\.loaded"
; Left behind when the app was running. It would make the next install start with external plugins paused.
Type: files; Name: "{localappdata}\elainahub\plugins\.running"
Type: dirifempty; Name: "{localappdata}\elainahub\plugins"
Type: dirifempty; Name: "{localappdata}\elainahub"

[Icons]
Name: "{autoprograms}\elainahub"; Filename: "{app}\elainahub.exe"
Name: "{autodesktop}\elainahub"; Filename: "{app}\elainahub.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\elainahub.exe"; Description: "{cm:LaunchProgram,elainahub}"; Flags: nowait postinstall skipifsilent

[Code]
var
  { 静默安装（程序内更新）结束后要重新打开的程序。空的是不用打开。 }
  Relaunch: String;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  { 从这里往后程序会被关掉。只认静默安装：手动安装由向导最后一页打开。 }
  if WizardSilent then
    Relaunch := ExpandConstant('{app}\elainahub.exe');
  Result := '';
end;

{ 装没装成都会走到这里。ELAINAHUB_RELAUNCH 是重开时的参数，由 crates/base/src/update.rs 给。 }
procedure DeinitializeSetup;
var
  Args: String;
  Code: Integer;
begin
  Args := GetEnv('ELAINAHUB_RELAUNCH');
  if (Relaunch <> '') and (Args <> '') then
    if not Exec(Relaunch, Args, '', SW_SHOWNORMAL, ewNoWait, Code) then
      Log('Could not reopen ' + Relaunch + ': ' + SysErrorMessage(Code));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  I: Integer;
  DataDir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    { wParam 1 asks every running window to quit; see src/shell.rs. }
    PostBroadcastMessage(RegisterWindowMessage('elainahub.control'), 1, 0);
    for I := 1 to 100 do
    begin
      if not CheckForMutexes('elainahub-running') then
        Break;
      Sleep(100);
    end;
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{localappdata}\elainahub');
    if DirExists(DataDir) then
      if SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveData'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
        if not DelTree(DataDir, True, True, True) then
          SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveFailed'), [DataDir]), mbError, MB_OK, IDOK);
  end;
end;
