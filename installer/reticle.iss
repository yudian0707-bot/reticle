; Inno Setup 6 script for reticle (Windows x64)
;
; Full installer (bundles the Chromium kernel, ~400 MB):
;   ISCC.exe installer\reticle.iss
; Lite installer (reticle.exe only, uses system Chrome/Edge):
;   ISCC.exe /DLITE installer\reticle.iss
;
; Or simply: powershell -File installer\build.ps1 [-Lite]

#define AppName "reticle"
#define AppVersion "0.7.0"
#define AppPublisher "reticle"
#define AppURL "https://github.com/yudian0707-bot/reticle"
#define AppExeName "reticle.exe"

[Setup]
AppId={{f0704cc6-06fd-4d75-b6b1-7723528abd25}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}/releases
DefaultDirName={localappdata}\Programs\reticle
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
#ifdef LITE
OutputBaseFilename=reticle-setup-{#AppVersion}-lite
#else
OutputBaseFilename=reticle-setup-{#AppVersion}
#endif
SetupIconFile=..\crates\reticle-gui\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName} {#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
ChangesEnvironment=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Add reticle to the user PATH"; Flags: checkedonce
Name: "startmenu"; Description: "Create a Start Menu shortcut for the reticle GUI"; Flags: checkedonce

[Files]
#ifdef LITE
Source: "..\dist\stage\reticle-win-x64\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\reticle-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\reticle-win-x64\SKILL.md"; DestDir: "{app}"; Flags: ignoreversion
#else
Source: "..\dist\stage\reticle-win-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath('{app}')
#ifndef LITE
Root: HKCU; Subkey: "Environment"; ValueType: string; ValueName: "RETICLE_KERNEL"; ValueData: "{app}\kernel\chrome.exe"; Flags: uninsdeletevalue
#endif

[UninstallDelete]
; Chromium creates runtime files (Dictionaries/, caches) inside its own folder; drop the whole tree.
Type: filesandordirs; Name: "{app}"

[Icons]
Name: "{userprograms}\reticle GUI"; Filename: "{app}\reticle-gui.exe"; Comment: "reticle — optical viewfinder console"; Tasks: startmenu

[Run]
; Chromium's sandbox needs read+execute access for "ALL RESTRICTED APPLICATION PACKAGES" (S-1-15-2-1).
; Without this the bundled chrome.exe fails with "Sandbox cannot access executable".
#ifndef LITE
Filename: "icacls.exe"; Parameters: """{app}\kernel"" /grant *S-1-15-2-1:(OI)(CI)(RX) /T /Q"; Flags: runhidden; StatusMsg: "Configuring kernel permissions..."
#endif
Filename: "{app}\reticle-gui.exe"; Description: "Launch reticle GUI"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsAddPath(Param: string): Boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    Exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0;
end;

procedure RemoveFromPath(Param: string);
var
  OrigPath, NewPath: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', OrigPath) then
    Exit;
  if Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0 then
    Exit;
  NewPath := OrigPath;
  StringChangeEx(NewPath, ';' + Param, '', True);
  StringChangeEx(NewPath, Param + ';', '', True);
  if Uppercase(NewPath) = Uppercase(Param) then
    NewPath := '';
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', NewPath);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveFromPath(ExpandConstant('{app}'));
  end;
end;
