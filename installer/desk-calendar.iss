; 桌面行事曆的安裝精靈。用 installer\build.ps1 產生安裝檔。
#define Exe "..\target\release\desk-calendar.exe"
#define Work "..\target\installer"
; 下面幾項可以用 ISCC /D 改掉，做出不會碰到正式安裝的測試版。
#ifndef AppName
  #define AppName "桌面行事曆"
  #define Id "{46DBAF29-0D39-45D2-B6B3-C0469C90738D}"
  #define Folder "DeskCalendar"
  #define Args ""
#endif
#ifndef AppVersion
  #define AppVersion GetStringFileInfo(Exe, "ProductVersion")
#endif
#define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\" + Id + "_is1"
; 加 /DUpdateSource=<檔案> 會一起裝進去，讓程式先問那裡有沒有新版（公司版用）。
; 留一份安裝檔在程式資料夾，「設定 → 應用程式」的「修改」才能拿來修復。
#define Cached "DeskCalendar-Setup.exe"

[Setup]
AppId={{#Id}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
VersionInfoVersion={#AppVersion}
OutputDir={#Work}
OutputBaseFilename={#Folder}-Setup-{#AppVersion}
SetupIconFile={#Work}\app.ico
WizardStyle=modern dynamic
WizardSmallImageFile={#Work}\icon-58.png,{#Work}\icon-116.png
UninstallDisplayIcon={app}\desk-calendar.exe
; 預設裝給自己，不必系統管理員；加 /ALLUSERS 才裝到 Program Files。
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
DefaultDirName={autopf}\{#Folder}
; 後面要接參數，外層的引號才會留著（資料夾名稱可能有空白）。
AppModifyPath="{app}\{#Cached}" /SP-
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupMutex={#Folder}Setup
RestartApplications=no
SetupLogging=yes
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "cht"; MessagesFile: "ChineseTraditional.isl"

[Messages]
SetupWindowTitle=安裝 %1
WizardSelectDir=安裝位置
SelectDirDesc=要把[name]安裝在哪裡？
SelectDirLabel3=會安裝到下面的資料夾。
SelectDirBrowseLabel=按「下一步」繼續；要換資料夾請按「瀏覽」。
ReadyLabel1=即將把[name]安裝到這台電腦。
ReadyLabel2a=按「安裝」開始；要修改設定請按「上一步」。
ReadyLabel2b=按「安裝」開始。
InstallingLabel=正在安裝[name]，請稍候。
PreparingDesc=正在準備安裝[name]。
ReadyMemoDir=安裝位置：
ReadyMemoTasks=其他選項：
ClickFinish=按「完成」結束。
WizardSelectTasks=其他選項
SelectTasksDesc=要一併設定哪些項目？
ConfirmUninstall=確定要移除%1嗎？
UninstalledAll=%1已經移除。
SelectTasksLabel2=勾選需要的項目，然後按「下一步」。
FinishedLabel=[name]已經安裝好了。之後可以從「開始」功能表開啟。

[Tasks]
; 升級時不出現，沿用使用者在程式裡的設定。
Name: "autostart"; Description: "登入 Windows 時自動啟動"; Check: OfferAutostart
Name: "desktopicon"; Description: "建立桌面捷徑"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{srcexe}"; DestDir: "{app}"; DestName: "{#Cached}"; Flags: external ignoreversion; Check: not FromCache
#ifdef UpdateSource
Source: "{#UpdateSource}"; DestDir: "{app}"; DestName: "update-source.txt"; Flags: ignoreversion
#endif

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\desk-calendar.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\desk-calendar.exe"; Tasks: desktopicon

[Registry]
; 與程式內「自動啟動」寫的是同一個值；解除安裝時由下方程式碼移除。
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#Folder}"; ValueData: """{app}\desk-calendar.exe"" --startup"; Tasks: autostart

[Run]
Filename: "{app}\desk-calendar.exe"; Parameters: "{#Args}"; Description: "立即開啟{#AppName}"; Flags: nowait postinstall skipifsilent
; 無人值守升級：原本開著的才重新打開。
Filename: "{app}\desk-calendar.exe"; Parameters: "{#Args}"; Flags: nowait runasoriginaluser skipifnotsilent; Check: WasOpen

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

type
  TAction = (acInstall, acUpgrade, acRepair);

var
  Closed, Leaving: Boolean;
  Action: TAction;
  OldVersion: String;
  Choice: TInputOptionWizardPage;

function WasOpen: Boolean;
begin
  Result := Closed;
end;

function FromCache: Boolean;
begin
  Result := CompareText(ExpandConstant('{srcexe}'), ExpandConstant('{app}\{#Cached}')) = 0;
end;

function OfferAutostart: Boolean;
begin
  Result := not IsAdminInstallMode and (Action = acInstall);
end;

function HasParam(Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Name) = 0 then
      Result := True;
end;

{ 看這台電腦裝了哪一版，決定這次是安裝、升級還是修復。 }
function InitializeSetup: Boolean;
var
  Old, New: Int64;
  Order: Integer;
begin
  Result := True;
  Action := acInstall;
  if RegQueryStringValue(HKA, '{#UninstallKey}', 'DisplayVersion', OldVersion) then
  begin
    Order := -1;
    if StrToVersion(OldVersion, Old) and StrToVersion('{#AppVersion}', New) then
      Order := ComparePackedVersion(Old, New);
    if Order > 0 then
    begin
      Log('已安裝較新的版本：' + OldVersion);
      SuppressibleMsgBox('這台電腦裝的是較新的 ' + OldVersion + '，所以不會換成這個安裝檔的 {#AppVersion}。' + #13#10#13#10 +
        '真的要換回舊版，請先從「設定 → 應用程式」移除，再重新安裝。', mbError, MB_OK, IDOK);
      Result := False;
    end
    else if Order = 0 then
      Action := acRepair
    else
      Action := acUpgrade;
  end
  else if HasParam('/REPAIR') then
  begin
    Log('還沒有安裝，無法修復');
    SuppressibleMsgBox('這台電腦還沒有安裝{#AppName}，沒有東西可以修復。請直接執行安裝檔來安裝。', mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

procedure InitializeWizard;
begin
  if Action <> acRepair then
    Exit;
  Choice := CreateInputOptionPage(wpWelcome, '已經安裝了 {#AppVersion}', '這台電腦裝的就是這一版，要做什麼？',
    '修復會把程式檔、捷徑與登錄資料重新放好，行程、待辦與設定都不會變動。', True, False);
  Choice.Add('修復{#AppName}');
  Choice.Add('移除{#AppName}');
  Choice.SelectedValueIndex := 0;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (Action <> acInstall) and ((PageID = wpSelectDir) or (PageID = wpSelectTasks));
  if (Action = acRepair) and ((PageID = wpReady) or ((PageID = Choice.ID) and HasParam('/REPAIR'))) then
    Result := True;
end;

procedure CurPageChanged(PageID: Integer);
begin
  if Action = acUpgrade then
  begin
    if PageID = wpReady then
    begin
      WizardForm.PageNameLabel.Caption := '準備升級';
      WizardForm.PageDescriptionLabel.Caption := '會從 ' + OldVersion + ' 升級到 {#AppVersion}。';
      WizardForm.ReadyLabel.Caption := '行程、待辦與設定都會保留。行事曆如果開著，會先存檔關閉。';
      WizardForm.NextButton.Caption := '升級(&U)';
    end
    else if PageID = wpFinished then
    begin
      WizardForm.FinishedHeadingLabel.Caption := '升級完成';
      WizardForm.FinishedLabel.Caption := '{#AppName}已經升級到 {#AppVersion}，行程、待辦與設定都保留著。';
    end;
  end
  else if (Action = acRepair) and (PageID = wpFinished) then
  begin
    WizardForm.FinishedHeadingLabel.Caption := '修復完成';
    WizardForm.FinishedLabel.Caption := '{#AppName}已經修復，行程、待辦與設定都沒有變動。';
  end;
end;

{ 選了移除就交給解除安裝程式，這個精靈直接關掉。 }
function NextButtonClick(PageID: Integer): Boolean;
var
  Command: String;
  Code: Integer;
begin
  Result := True;
  if (Action <> acRepair) or (PageID <> Choice.ID) or (Choice.SelectedValueIndex <> 1) then
    Exit;
  Result := False;
  if RegQueryStringValue(HKA, '{#UninstallKey}', 'UninstallString', Command) and
    Exec(RemoveQuotes(Command), '', '', SW_SHOW, ewNoWait, Code) then
  begin
    Leaving := True;
    WizardForm.Close;
  end
  else
    MsgBox('找不到解除安裝程式。請先選「修復」，再移除一次。', mbError, MB_OK);
end;

procedure CancelButtonClick(PageID: Integer; var Cancel, Confirm: Boolean);
begin
  if Leaving then
    Confirm := False;
end;

{ 請程式存檔後結束：0＝沒在執行，10＝已結束，1＝結束不了。執行檔壞掉、打不開時當作沒在執行。 }
function CloseCalendar: Integer;
var
  Exe: String;
begin
  Exe := ExpandConstant('{app}\desk-calendar.exe');
  if not FileExists(Exe) or not Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := 0;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  Code := CloseCalendar;
  Closed := Code = 10;
  if Code = 1 then
    Result := '行事曆沒有關閉。請在右下角的圖示上按右鍵選「結束」，再試一次。';
end;

function IsOwnAutostart(Value: String): Boolean;
begin
  Result := Pos(Lowercase('"' + ExpandConstant('{app}\desk-calendar.exe') + '"'), Lowercase(Value)) = 1;
end;

{ 自動啟動有開才重寫成正確的內容；使用者關掉的不會被打開。 }
procedure CurStepChanged(Step: TSetupStep);
var
  Value: String;
begin
  if (Step = ssPostInstall) and (Action <> acInstall) and not IsAdminInstallMode and
    RegQueryStringValue(HKCU, RunKey, '{#Folder}', Value) and (IsOwnAutostart(Value) or (Action = acRepair)) then
    RegWriteStringValue(HKCU, RunKey, '{#Folder}', ExpandConstant('"{app}\desk-calendar.exe" --startup'));
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Data, Value: String;
begin
  if Step = usUninstall then
  begin
    CloseCalendar;
    if RegQueryStringValue(HKCU, RunKey, '{#Folder}', Value) and IsOwnAutostart(Value) then
      RegDeleteValue(HKCU, RunKey, '{#Folder}');
  end;
  { 個人資料預設保留；無人值守與全機安裝一律不動。 }
  Data := ExpandConstant('{userappdata}\{#Folder}');
  if (Step = usPostUninstall) and not UninstallSilent and not IsAdminInstallMode and DirExists(Data) then
    if MsgBox('要一併刪除你的行程、待辦與設定嗎？刪除後無法復原。' + #13#10#13#10 + Data,
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(Data, True, True, True);
end;
