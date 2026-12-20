; Inno Setup 6 script for agent-browser (Windows x64)
;
; Full installer (bundles the Chromium kernel, ~400 MB):
;   ISCC.exe installer\agent-browser.iss
; Lite installer (agent-browser.exe only, uses system Chrome/Edge):
;   ISCC.exe /DLITE installer\agent-browser.iss
;
; Or simply: powershell -File installer\build.ps1 [-Lite]

#define AppName "agent-browser"
#define AppVersion "0.1.0"
#define AppPublisher "agent-browser"
#define AppURL "https://github.com/yudian0707-bot/agent-browser"
#define AppExeName "agent-browser.exe"

[Setup]
AppId={{5B0F2C7E-9D14-4B3A-8E62-7A1C4F0D9B21}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}/releases
DefaultDirName={localappdata}\Programs\agent-browser
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
#ifdef LITE
OutputBaseFilename=agent-browser-setup-{#AppVersion}-lite
#else
OutputBaseFilename=agent-browser-setup-{#AppVersion}
#endif
SetupIconFile=..\crates\ab-gui\icon.ico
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
Name: "addtopath"; Description: "Add agent-browser to the user PATH"; Flags: checkedonce

[Files]
#ifdef LITE
Source: "..\dist\stage\agent-browser-win-x64\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\agent-browser-win-x64\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\agent-browser-win-x64\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\agent-browser-win-x64\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\agent-browser-win-x64\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\stage\agent-browser-win-x64\SKILL.md"; DestDir: "{app}"; Flags: ignoreversion
#else
Source: "..\dist\stage\agent-browser-win-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath('{app}')
#ifndef LITE
Root: HKCU; Subkey: "Environment"; ValueType: string; ValueName: "AGENT_BROWSER_KERNEL"; ValueData: "{app}\kernel\chrome.exe"; Flags: uninsdeletevalue
#endif

[UninstallDelete]
; Chromium creates runtime files (Dictionaries/, caches) inside its own folder; drop the whole tree.
Type: filesandordirs; Name: "{app}"

[Run]
; Chromium's sandbox needs read+execute access for "ALL RESTRICTED APPLICATION PACKAGES" (S-1-15-2-1).
; Without this the bundled chrome.exe fails with "Sandbox cannot access executable".
#ifndef LITE
Filename: "icacls.exe"; Parameters: """{app}\kernel"" /grant *S-1-15-2-1:(OI)(CI)(RX) /T /Q"; Flags: runhidden; StatusMsg: "Configuring kernel permissions..."
#endif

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
