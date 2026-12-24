; Installer for Windows (Inno Setup 6). package.ps1 calls it.
; Installs for the current user only, so it never asks for an administrator.

#ifndef Version
  #error Pass /DVersion=x.y.z
#endif

[Setup]
; Never change AppId: Windows uses it to recognize an update of the same app.
AppId={{6B6E2F0B-6E0B-4B57-9A52-6C1D3E1B7A54}
AppName=ru-flow
AppVersion={#Version}
AppPublisher=The ru-flow authors
AppPublisherURL=https://github.com/cecinuga/ru-flow
AppSupportURL=https://github.com/cecinuga/ru-flow/issues
PrivilegesRequired=lowest
DefaultDirName={autopf}\ru-flow
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesEnvironment=yes
WizardStyle=modern
SetupIconFile=..\..\assets\logo\ru-flow.ico
UninstallDisplayIcon={app}\ruflow.exe
OutputDir=..\..\dist
OutputBaseFilename=ruflow-{#Version}-windows-x64-setup

[Tasks]
Name: path; Description: "Let me type ""ruflow"" in any terminal (adds it to PATH)"
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\dist\ruflow\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The app keeps its default database, mlflow.db, in the folder it starts in.
Name: "{autoprograms}\ru-flow"; Filename: "{app}\ruflow.exe"; Parameters: "ui"; WorkingDir: "{%USERPROFILE}"
Name: "{autodesktop}\ru-flow"; Filename: "{app}\ruflow.exe"; Parameters: "ui"; WorkingDir: "{%USERPROFILE}"; Tasks: desktopicon

[Run]
Filename: "{app}\ruflow.exe"; Parameters: "ui"; WorkingDir: "{%USERPROFILE}"; Description: "{cm:LaunchProgram,ru-flow}"; Flags: nowait postinstall skipifsilent

[Code]
function UserPath: String;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Result) then
    Result := '';
end;

{ Position of our folder in PATH, 0 if it isn't there. }
function PosInPath: Integer;
begin
  Result := Pos(';' + Uppercase(ExpandConstant('{app}')) + ';', ';' + Uppercase(UserPath) + ';');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Path: String;
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('path') and (PosInPath = 0) then
  begin
    Path := UserPath;
    if (Path <> '') and (Path[Length(Path)] <> ';') then
      Path := Path + ';';
    RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path + ExpandConstant('{app}'));
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path: String;
begin
  if (CurUninstallStep = usUninstall) and (PosInPath > 0) then
  begin
    Path := UserPath;
    Delete(Path, PosInPath, Length(ExpandConstant('{app}')) + 1);
    RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
  end;
end;
