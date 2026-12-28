; The installer for Windows, made with Inno Setup.
;
; `kedge install` and `kedge uninstall` do nearly all of the work: they know how one version takes the
; place of another while agents work, and how to end everything. This adds what belongs to Windows:
; the Start menu, the PATH and the list of apps. Nothing in here needs an administrator.
;
;     ISCC.exe /DNumber=0.1.0 /DRelease=<folder of the release> /O<folder for the result> kedge.iss

#ifndef Number
  #error What is the number of the version? Use /DNumber=0.1.0
#endif
#ifndef Release
  #error Where is the folder with the release? Use /DRelease=...
#endif

; What Windows calls the app. It's the same in kedge-desktop.
#define AppUserModel "Kedge.Desktop"
; Windows only knows numbers, and not "0.2.0-beta.1".
#define Plain Copy(Number, 1, Pos("-", Number + "-") - 1)

[Setup]
AppId=Kedge
AppName=Kedge
AppVersion={#Number}
AppVerName=Kedge {#Number}
AppPublisher=Kedge contributors
AppPublisherURL=https://github.com/rumukh/kedge
AppSupportURL=https://github.com/rumukh/kedge/issues
VersionInfoVersion={#Plain}
OutputBaseFilename=kedge-windows-x86_64-setup
SetupIconFile=..\crates\kedge-desktop\assets\kedge.ico
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
; Only the uninstaller goes there. All of Kedge is in a folder of its own, see KedgeFolder.
DefaultDirName={autopf}\Kedge
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName=Kedge
UninstallDisplayIcon={code:KedgeFolder}\bin\kedge-desktop.exe
UninstallDisplaySize=300000000
SetupMutex=Kedge-Setup
ChangesEnvironment=yes
; Kedge changes to another version while it runs.
CloseApplications=no
; Kedge would inherit this from the installer. Then its agents couldn't open the folders that pnpm
; makes, for example.
RedirectionGuard=no
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dynamic

[Files]
Source: "{#Release}\*"; DestDir: "{tmp}\kedge"; Flags: dontcopy recursesubdirs

[Icons]
Name: "{autoprograms}\Kedge"; Filename: "{code:KedgeFolder}\bin\kedge-desktop.exe"; WorkingDir: "{%USERPROFILE}"; AppUserModelID: "{#AppUserModel}"

[Registry]
; Kedge and Windows make these when there's something to notify the user of.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppUserModel}"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{#AppUserModel}"; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{code:KedgeFolder}\bin\kedge-desktop.exe"; WorkingDir: "{%USERPROFILE}"; Description: "Open Kedge"; Flags: nowait postinstall skipifsilent

[Messages]
FinishedLabelNoIcons=Kedge is on this computer now.
FinishedLabel=Kedge is on this computer now. You find it in the Start menu, and as "kedge" in every new terminal.
ConfirmUninstall=This ends Kedge with all of its agents, and removes it from this computer. Do you want that?

[Code]
var
  { The new version waits until the agents of the last one have come to rest. }
  IsWaiting: Boolean;

{ The same as in `kedge_link::place`. }
function KedgeFolder(Unused: String): String;
begin
  Result := GetEnv('KEDGE_FOLDER');
  if Result = '' then
    Result := ExpandConstant('{localappdata}\Kedge');
end;

{ The value with this name in what `kedge --json` has said, or nothing. }
function Answer(const Output: TExecOutput; const Name: String): String;
var
  I, First: Integer;
  Line, Start: String;
begin
  Result := '';
  Start := '"' + Name + '": "';
  for I := 0 to GetArrayLength(Output.StdOut) - 1 do
  begin
    Line := Trim(Output.StdOut[I]);
    First := Pos(Start, Line);
    if First = 1 then
    begin
      Delete(Line, 1, Length(Start));
      if Copy(Line, Length(Line), 1) = ',' then
        Delete(Line, Length(Line), 1);
      Delete(Line, Length(Line), 1);
      StringChangeEx(Line, '\"', '"', True);
      StringChangeEx(Line, '\\', '\', True);
      Result := Line;
    end;
  end;
end;

{ Runs `kedge` without a window. Returns why it doesn't work, or nothing. }
function RunKedge(const Kedge, Arguments: String; var Output: TExecOutput): String;
var
  Code, I: Integer;
begin
  Result := '';
  Log('Running ' + Kedge + ' ' + Arguments);
  { The current folder mustn't be one that has to go afterwards. }
  if not ExecAndCaptureOutput(Kedge, Arguments, GetEnv('USERPROFILE'), SW_HIDE,
    ewWaitUntilTerminated, Code, Output) then
  begin
    Result := 'Kedge doesn''t start here: ' + SysErrorMessage(Code);
    Exit;
  end;
  for I := 0 to GetArrayLength(Output.StdOut) - 1 do
    Log('kedge says: ' + Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr) - 1 do
  begin
    Log('kedge notes: ' + Output.StdErr[I]);
    if Code <> 0 then
      Result := Result + Output.StdErr[I] + #13#10;
  end;
  if (Code <> 0) and (Result = '') then
    Result := 'Kedge has ended with the code ' + IntToStr(Code) + '.';
end;

{ This comes before anything else is changed. If it returns something, that's the reason why nothing
  is installed, and Setup shows it. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Output: TExecOutput;
  Kedge, Refusal: String;
begin
  WizardForm.PreparingLabel.Caption := 'Unpacking Kedge...';
  WizardForm.Refresh;
  ExtractTemporaryFiles('{tmp}\kedge\*');
  WizardForm.PreparingLabel.Caption := 'Looking whether this version works here...';
  WizardForm.Refresh;
  Kedge := ExpandConstant('{tmp}\kedge\kedge.exe');
  Result := RunKedge(Kedge, 'install --no-wait --json', Output);
  Refusal := Answer(Output, 'refused');
  if Refusal <> '' then
  begin
    Result := Refusal;
    if SuppressibleMsgBox(Refusal + #13#10#13#10 + 'Do you want to install this version all the same?',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      Result := RunKedge(Kedge, 'install --no-wait --json --anyway', Output);
  end;
  IsWaiting := Answer(Output, 'state') = 'requested';
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  { Then the window says how it goes on. }
  if (CurPageID = wpFinished) and IsWaiting then
    WizardForm.FinishedLabel.Caption := 'Kedge changes to this version as soon as its agents have ' +
      'finished what they''re doing. You can go on working.';
end;

{ Whether this part of a PATH, with or without what ends it, is the folder. }
function IsFolder(Part: String; const Folder: String): Boolean;
begin
  StringChangeEx(Part, ';', '', True);
  Result := CompareText(RemoveBackslash(Trim(Part)), Folder) = 0;
end;

{ Puts Kedge's programs into the PATH of this user, or takes them out. }
procedure ChangePath(IsIn: Boolean);
var
  Path, Rest, Part, Bin: String;
  Place: Integer;
begin
  Bin := KedgeFolder('') + '\bin';
  Path := '';
  if RegValueExists(HKCU, 'Environment', 'Path')
    and not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
  begin
    Log('The PATH isn''t a text, so it stays as it is.');
    Exit;
  end;
  { Everything else stays exactly the same. }
  Rest := Path;
  Path := '';
  while Rest <> '' do
  begin
    Place := Pos(';', Rest);
    if Place = 0 then
      Place := Length(Rest);
    Part := Copy(Rest, 1, Place);
    Delete(Rest, 1, Place);
    if not IsFolder(Part, Bin) then
      Path := Path + Part;
  end;
  if IsIn then
  begin
    if (Path <> '') and (Path[Length(Path)] <> ';') then
      Path := Path + ';';
    Path := Path + Bin;
  end;
  if Path = '' then
    RegDeleteValue(HKCU, 'Environment', 'Path')
  else if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path) then
    Log('The PATH can''t be changed.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    ChangePath(True);
end;

function WantsDataToGo: Boolean;
var
  I: Integer;
begin
  if not UninstallSilent then
  begin
    Result := MsgBox('Your sessions, drafts and settings stay in' + #13#10 + KedgeFolder('') + #13#10#13#10 +
      'They''re there again if you ever install Kedge once more. Do you want to delete them instead? ' +
      'Nobody can bring them back.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
    Exit;
  end;
  Result := False;
  for I := 1 to ParamCount do
    Result := Result or (CompareText(ParamStr(I), '/WITHDATA') = 0);
end;

procedure DeleteFolder(const Folder: String);
var
  Tries: Integer;
begin
  { Windows needs a moment to clean up after a program. }
  for Tries := 1 to 20 do
  begin
    if not DirExists(Folder) or DelTree(Folder, True, True, True) then
      Exit;
    Sleep(500);
  end;
  Log(Folder + ' can''t be deleted.');
end;

procedure RemoveKedge;
var
  Output: TExecOutput;
  Kedge, Arguments, Problem: String;
begin
  Kedge := KedgeFolder('') + '\bin\kedge.exe';
  Arguments := 'uninstall --yes';
  if WantsDataToGo then
    Arguments := Arguments + ' --with-data';
  if FileExists(Kedge) then
  begin
    Problem := RunKedge(Kedge, Arguments, Output);
    if (Problem <> '') and (SuppressibleMsgBox(Problem + #13#10 + 'Do you want to remove Kedge all the same?',
      mbError, MB_YESNO or MB_DEFBUTTON2, IDYES) = IDNO) then
      Abort;
  end;
  { These two couldn't delete themselves. }
  DeleteFolder(KedgeFolder('') + '\bin');
  DeleteFolder(KedgeFolder('') + '\versions');
  { Only if nothing is left in there. }
  RemoveDir(KedgeFolder(''));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RemoveKedge;
  if CurUninstallStep = usPostUninstall then
    ChangePath(False);
end;