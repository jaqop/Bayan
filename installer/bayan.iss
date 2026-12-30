; Bayan's installer (Inno Setup 6). scripts/package-release.ps1 compiles it from
; the same verified folder it zips, so both downloads hold the same files:
;   ISCC /DAppVersion=0.1.0 /DSourceDir=<folder> /DOutputDir=<folder> bayan.iss
; Per user and without an administrator prompt. ~/.bayan (settings, session,
; plugins) belongs to the user: neither install nor uninstall touches it.

#ifndef AppVersion
  #error Pass /DAppVersion
#endif
#ifndef SourceDir
  #error Pass /DSourceDir
#endif
#ifndef OutputDir
  #error Pass /DOutputDir
#endif

[Setup]
; Never change AppId: an update finds the installed copy by it.
AppId={{8E0B6C52-6E0F-4C0B-9A53-5B8C1D7A42F6}
AppName=Bayan
AppVersion={#AppVersion}
AppVerName=Bayan {#AppVersion}
AppPublisher=jaqop
AppPublisherURL=https://github.com/jaqop/Bayan
DefaultDirName={localappdata}\Programs\Bayan
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=bayan-setup
SetupIconFile=..\assets\bayan-latin.ico
UninstallDisplayIcon={app}\bayan.exe,1
UninstallDisplayName=Bayan (بيان)
LicenseFile=..\LICENSE
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; Only bayan.exe can be asked to close. OpenConsole.exe, one per tab, has no
; window to ask: with it on the list Windows refuses to close any of them. It
; ends with the Bayan that started it.
CloseApplicationsFilter=bayan.exe

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
#if FileExists(CompilerPath + "Languages\Arabic.isl")
Name: "ar"; MessagesFile: "compiler:Languages\Arabic.isl"
#endif

; Windows cannot replace bayan.exe while it runs, so an update ends every
; Bayan, one whose window is closed included. Say that before the choice.
[Messages]
en.ApplicationsFound=These applications use files that Setup has to update. If one of them is Bayan, closing it also ends the programs running in it, even if its window is hidden. Save your work there first.
en.ApplicationsFound2=These applications use files that Setup has to update. If one of them is Bayan, closing it also ends the programs running in it, even if its window is hidden. Save your work there first.
#if FileExists(CompilerPath + "Languages\Arabic.isl")
ar.ApplicationsFound=تستخدم هذه التطبيقات ملفات يحتاج المثبّت إلى تحديثها. إن كان بيان منها فإغلاقه ينهي البرامج التي تعمل داخله أيضًا، حتى لو كانت نافذته مخفية. احفظ عملك فيها أولًا.
ar.ApplicationsFound2=تستخدم هذه التطبيقات ملفات يحتاج المثبّت إلى تحديثها. إن كان بيان منها فإغلاقه ينهي البرامج التي تعمل داخله أيضًا، حتى لو كانت نافذته مخفية. احفظ عملك فيها أولًا.
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; Icon 1 in bayan.exe is the blackletter B; icon 0, the default, is the Arabic
; letter. A shortcut cannot follow the interface language.
Name: "{autoprograms}\Bayan — بيان"; Filename: "{app}\bayan.exe"; WorkingDir: "{%USERPROFILE}"; IconFilename: "{app}\bayan.exe"; IconIndex: 1
Name: "{autodesktop}\Bayan — بيان"; Filename: "{app}\bayan.exe"; WorkingDir: "{%USERPROFILE}"; IconFilename: "{app}\bayan.exe"; IconIndex: 1; Tasks: desktopicon

[Run]
Filename: "{app}\bayan.exe"; WorkingDir: "{%USERPROFILE}"; Description: "{cm:LaunchProgram,Bayan}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; a hidden Bayan would hold its files open and stay behind
Filename: "{app}\bayan.exe"; Parameters: "--end-kept"; RunOnceId: "EndKept"; Flags: runhidden

[Code]
// "Open Bayan here" is written by bayan.exe itself. Remove it only when it
// points at the copy being uninstalled, not at another one the user keeps.
procedure RemoveVerb(Key: String);
var
  Command: String;
begin
  if RegQueryStringValue(HKCU, Key + '\command', '', Command) then
    if Pos(Lowercase(ExpandConstant('{app}\bayan.exe')), Lowercase(Command)) > 0 then
      RegDeleteKeyIncludingSubkeys(HKCU, Key);
end;

// The name Windows puts on alerts, written by bayan.exe for its own path.
procedure RemoveAlertName();
var
  Ids: TArrayOfString;
  Key, Exe: String;
  I: Integer;
begin
  if RegGetSubkeyNames(HKCU, 'Software\Classes\AppUserModelId', Ids) then
    for I := 0 to GetArrayLength(Ids) - 1 do
    begin
      Key := 'Software\Classes\AppUserModelId\' + Ids[I];
      if (Pos('Bayan.Terminal.', Ids[I]) = 1) and RegQueryStringValue(HKCU, Key, 'Exe', Exe) then
        if CompareText(Exe, ExpandConstant('{app}\bayan.exe')) = 0 then
          RegDeleteKeyIncludingSubkeys(HKCU, Key);
    end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveVerb('Software\Classes\Directory\shell\Bayan');
    RemoveVerb('Software\Classes\Directory\Background\shell\Bayan');
    RemoveAlertName();
  end;
end;
