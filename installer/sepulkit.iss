; The installer for Windows, made with Inno Setup.
;
; `sepulkit install` and `sepulkit uninstall` do nearly all of the work: they know how one version takes the
; place of another while agents work, and how to end everything. This adds what belongs to Windows:
; the Start menu, the PATH and the list of apps. Nothing in here needs an administrator.
;
;     ISCC.exe /DNumber=0.1.0 /DRelease=<folder of the release> /O<folder for the result> sepulkit.iss

#ifndef Number
  #error What is the number of the version? Use /DNumber=0.1.0
#endif
#ifndef Release
  #error Where is the folder with the release? Use /DRelease=...
#endif

; What Windows calls the app. It's the same in sepulkit-desktop.
#define AppUserModel "Sepulkit.Desktop"
; Windows only knows numbers, and not "0.2.0-beta.1".
#define Plain Copy(Number, 1, Pos("-", Number + "-") - 1)

[Setup]
AppId=Sepulkit
AppName=Sepulkit
AppVersion={#Number}
AppVerName=Sepulkit {#Number}
AppPublisher=Sepulkit contributors
AppPublisherURL=https://github.com/rumukh/sepulkit
AppSupportURL=https://github.com/rumukh/sepulkit/issues
VersionInfoVersion={#Plain}
OutputBaseFilename=sepulkit-windows-x86_64-setup
SetupIconFile=..\crates\sepulkit-desktop\assets\sepulkit.ico
; The largest picture in there.
WizardSmallImageFile=sepulkit.png
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
; Only the uninstaller goes there. All of Sepulkit is in a folder of its own, see SepulkitFolder.
DefaultDirName={autopf}\Sepulkit
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallDisplayName=Sepulkit
UninstallDisplayIcon={code:SepulkitFolder}\bin\sepulkit-desktop.exe
UninstallDisplaySize=300000000
SetupMutex=Sepulkit-Setup
ChangesEnvironment=yes
; Sepulkit changes to another version while it runs.
CloseApplications=no
; Sepulkit would inherit this from the installer. Then its agents couldn't open the folders that pnpm
; makes, for example.
RedirectionGuard=no
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dynamic

[Files]
Source: "{#Release}\*"; DestDir: "{tmp}\sepulkit"; Flags: dontcopy recursesubdirs

[Icons]
Name: "{autoprograms}\Sepulkit"; Filename: "{code:SepulkitFolder}\bin\sepulkit-desktop.exe"; WorkingDir: "{%USERPROFILE}"; AppUserModelID: "{#AppUserModel}"

[Registry]
; Sepulkit and Windows make these when there's something to notify the user of.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppUserModel}"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{#AppUserModel}"; Flags: dontcreatekey uninsdeletekey
; The user can let Sepulkit start with Windows. `sepulkit uninstall` ends that, but maybe nothing of it
; works any more.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Sepulkit"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "Sepulkit"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{code:SepulkitFolder}\bin\sepulkit-desktop.exe"; WorkingDir: "{%USERPROFILE}"; Description: "Open Sepulkit"; Flags: nowait postinstall skipifsilent

[Messages]
FinishedLabelNoIcons=Sepulkit is on this computer now.
FinishedLabel=Sepulkit is on this computer now. You find it in the Start menu, and as "sepulkit" in every new terminal.
ConfirmUninstall=This ends Sepulkit with all of its agents, and removes it from this computer. Do you want that?

[Code]
var
  { Where all of Sepulkit is, once somebody has asked for it. }
  Folder: String;
  { The new version waits until the agents of the last one have come to rest. }
  IsWaiting: Boolean;

function SetEnvironmentVariable(Name, Value: String): Boolean;
  external 'SetEnvironmentVariableW@kernel32.dll stdcall';

{ The same as in `sepulkit_link::place`. Once Sepulkit is in a folder, it stays there. }
function SepulkitFolder(Unused: String): String;
var
  Last, Wanted: String;
begin
  if Folder = '' then
  begin
    Last := GetPreviousData('Folder', '');
    Wanted := GetEnv('SEPULKIT_FOLDER');
    if (Wanted = '') or (IsUninstaller and (Last <> '')) then
      Wanted := Last;
    if Wanted = '' then
      Wanted := ExpandConstant('{localappdata}\Sepulkit');
    Folder := RemoveBackslashUnlessRoot(Wanted);
    { For every `sepulkit` that runs from somewhere else. }
    SetEnvironmentVariable('SEPULKIT_FOLDER', Folder);
  end;
  Result := Folder;
end;

procedure RegisterPreviousData(PreviousDataKey: Integer);
begin
  SetPreviousData(PreviousDataKey, 'Folder', SepulkitFolder(''));
end;

{ The value with this name in what `sepulkit --json` has said, or nothing. }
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

{ Runs `sepulkit` without a window. Returns false if it doesn't start. Otherwise, the problem is what it
  has said, or nothing if all went well. }
function RunSepulkit(const Sepulkit, Arguments: String; var Output: TExecOutput; var Problem: String): Boolean;
var
  Code, I: Integer;
begin
  Problem := '';
  Log('Running ' + Sepulkit + ' ' + Arguments);
  { The current folder mustn't be one that has to go afterwards. }
  Result := ExecAndCaptureOutput(Sepulkit, Arguments, GetEnv('USERPROFILE'), SW_HIDE,
    ewWaitUntilTerminated, Code, Output);
  if not Result then
  begin
    Problem := 'Sepulkit doesn''t start here: ' + SysErrorMessage(Code);
    Log(Problem);
    Exit;
  end;
  for I := 0 to GetArrayLength(Output.StdOut) - 1 do
    Log('sepulkit says: ' + Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr) - 1 do
  begin
    Log('sepulkit notes: ' + Output.StdErr[I]);
    if Code <> 0 then
      Problem := Problem + Output.StdErr[I] + #13#10;
  end;
  if (Code <> 0) and (Problem = '') then
    Problem := 'Sepulkit has ended with the code ' + IntToStr(Code) + '.';
  { Windows has large numbers for programs that crash, or miss something that they need. }
  Result := (Code >= 0) and (Code < 256);
end;

{ Returns why it doesn't work, or nothing. }
function InstallSepulkit: String;
var
  Output: TExecOutput;
  Sepulkit, Refusal: String;
begin
  { `sepulkit` has to know it. }
  Log('Sepulkit''s folder is ' + SepulkitFolder(''));
  WizardForm.PreparingLabel.Caption := 'Unpacking Sepulkit...';
  WizardForm.PreparingLabel.Visible := True;
  WizardForm.Refresh;
  ExtractTemporaryFiles('{tmp}\sepulkit\*');
  WizardForm.PreparingLabel.Caption := 'Looking whether this version works here...';
  WizardForm.Refresh;
  Sepulkit := ExpandConstant('{tmp}\sepulkit\sepulkit.exe');
  RunSepulkit(Sepulkit, 'install --no-wait --json', Output, Result);
  Refusal := Answer(Output, 'refused');
  if Refusal <> '' then
  begin
    Result := Refusal;
    if SuppressibleMsgBox(Refusal + #13#10#13#10 + 'Do you want to install this version all the same?',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      RunSepulkit(Sepulkit, 'install --no-wait --json --anyway', Output, Result);
  end;
  IsWaiting := Answer(Output, 'state') = 'requested';
end;

{ This comes before anything else is changed. If it returns something, that's the reason why nothing
  is installed, and Setup shows it. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  try
    Result := InstallSepulkit;
  except
    { Such as a full disk. Setup would only show it, and then go on. }
    Result := GetExceptionMessage;
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  { Then the window says how it goes on. }
  if (CurPageID = wpFinished) and IsWaiting then
    WizardForm.FinishedLabel.Caption := 'Sepulkit changes to this version as soon as its agents have ' +
      'finished what they''re doing. You can go on working.';
end;

{ Whether this part of a PATH, with or without what ends it, is the folder. }
function IsFolder(Part: String; const Folder: String): Boolean;
begin
  StringChangeEx(Part, ';', '', True);
  Result := CompareText(RemoveBackslash(Trim(Part)), Folder) = 0;
end;

{ Puts Sepulkit's programs into the PATH of this user, or takes them out. Everything else stays exactly
  as it is. }
procedure ChangePath(IsIn: Boolean);
var
  Path, Rest, Part, Bin: String;
  Place: Integer;
  WasIn: Boolean;
begin
  Bin := SepulkitFolder('') + '\bin';
  Rest := '';
  if RegValueExists(HKCU, 'Environment', 'Path')
    and not RegQueryStringValue(HKCU, 'Environment', 'Path', Rest) then
  begin
    Log('The PATH isn''t a text, so it stays as it is.');
    Exit;
  end;
  Path := '';
  WasIn := False;
  while Rest <> '' do
  begin
    Place := Pos(';', Rest);
    if Place = 0 then
      Place := Length(Rest);
    Part := Copy(Rest, 1, Place);
    Delete(Rest, 1, Place);
    if not IsFolder(Part, Bin) then
      Path := Path + Part
    else
    begin
      WasIn := True;
      { At the end, it has come with a semicolon in front of it. }
      if (Part[Length(Part)] <> ';') and (Path <> '') then
        Delete(Path, Length(Path), 1);
    end;
  end;
  if IsIn = WasIn then
    Exit;
  if IsIn then
  begin
    if Path = '' then
      Path := Bin
    else if Path[Length(Path)] = ';' then
      Path := Path + Bin + ';'
    else
      Path := Path + ';' + Bin;
  end;
  if Path = '' then
    RegDeleteValue(HKCU, 'Environment', 'Path')
  { This keeps the kind of text that it is. }
  else if not RegWriteStringValue(HKCU, 'Environment', 'Path', Path) then
    Log('The PATH can''t be changed.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    ChangePath(True);
end;

function IsLater(const One, Other: TFileTime): Boolean;
begin
  if One.dwHighDateTime <> Other.dwHighDateTime then
    Result := One.dwHighDateTime > Other.dwHighDateTime
  else
    Result := One.dwLowDateTime > Other.dwLowDateTime;
end;

{ The `sepulkit.exe` of all versions. The one that has come last is the first one, because it knows most. }
function FindSepulkits: TArrayOfString;
var
  Found: TFindRec;
  Times: array of TFileTime;
  Versions: String;
  Count, I: Integer;
begin
  Versions := SepulkitFolder('') + '\versions\';
  Count := 0;
  if FindFirst(Versions + '*', Found) then
  try
    repeat
      if FileExists(Versions + Found.Name + '\sepulkit.exe') then
      begin
        Count := Count + 1;
        SetArrayLength(Result, Count);
        SetArrayLength(Times, Count);
        I := Count - 1;
        while (I > 0) and IsLater(Found.LastWriteTime, Times[I - 1]) do
        begin
          Result[I] := Result[I - 1];
          Times[I] := Times[I - 1];
          I := I - 1;
        end;
        Result[I] := Versions + Found.Name + '\sepulkit.exe';
        Times[I] := Found.LastWriteTime;
      end;
    until not FindNext(Found);
  finally
    FindClose(Found);
  end;
end;

{ Sepulkit itself knows best how to end and delete everything. But a program can't delete itself, so a
  copy does it. Returns false if none of them starts. }
function RunCopyOfSepulkit(const Arguments: String; var Output: TExecOutput; var Problem: String): Boolean;
var
  Sepulkits: TArrayOfString;
  Sepulkit: String;
  I: Integer;
begin
  Result := False;
  Sepulkit := ExpandConstant('{tmp}\sepulkit.exe');
  Sepulkits := FindSepulkits;
  for I := 0 to GetArrayLength(Sepulkits) - 1 do
  begin
    if CopyFile(Sepulkits[I], Sepulkit, False) then
      Result := RunSepulkit(Sepulkit, Arguments, Output, Problem)
    else
      Log(Sepulkits[I] + ' can''t be copied.');
    if Result then
      Exit;
  end;
end;

function WantsDataToGo: Boolean;
var
  I: Integer;
begin
  if not UninstallSilent then
  begin
    Result := MsgBox('Your sessions, what agents have made in chats, drafts and settings stay in' + #13#10 +
      SepulkitFolder('') + #13#10#13#10 +
      'They''re there again if you ever install Sepulkit once more. Do you want to delete them instead? ' +
      'Nobody can bring them back.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
    Exit;
  end;
  Result := False;
  for I := 1 to ParamCount do
    Result := Result or (CompareText(ParamStr(I), '/WITHDATA') = 0);
end;

procedure RemoveSepulkit;
var
  Output: TExecOutput;
  Arguments, Problem, Notes: String;
  I: Integer;
begin
  { Somebody has deleted it by hand. }
  if not DirExists(SepulkitFolder('')) then
    Exit;
  Arguments := 'uninstall --yes';
  if WantsDataToGo then
    Arguments := Arguments + ' --with-data';
  if not RunCopyOfSepulkit(Arguments, Output, Problem) then
  begin
    SuppressibleMsgBox('None of Sepulkit''s programs starts any more, so nobody can end it and delete ' +
      'what it has made. Restart Windows and delete this folder yourself:' + #13#10 + SepulkitFolder(''),
      mbError, MB_OK, IDOK);
    Exit;
  end;
  if Problem <> '' then
  begin
    { If its programs are still there, this can be tried once more. Otherwise, that's all that's left. }
    if GetArrayLength(FindSepulkits) = 0 then
      SuppressibleMsgBox(Problem, mbInformation, MB_OK, IDOK)
    else if SuppressibleMsgBox(Problem + #13#10 + 'So Sepulkit stays. Do you want to take it out of the ' +
      'Start menu and the list of apps all the same?', mbError, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDNO then
      Abort;
    Exit;
  end;
  Notes := '';
  for I := 0 to GetArrayLength(Output.StdErr) - 1 do
    if Copy(Output.StdErr[I], 1, 2) = '! ' then
      Notes := Notes + Copy(Output.StdErr[I], 3, Length(Output.StdErr[I])) + #13#10;
  if Notes <> '' then
    SuppressibleMsgBox(Notes, mbInformation, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveSepulkit;
    { Right after this, all other programs hear that the PATH has changed. }
    ChangePath(False);
  end;
end;
