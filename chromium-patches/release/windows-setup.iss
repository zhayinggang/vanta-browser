[Setup]
AppId=com.vanta.desktop
AppName=Vexel
AppVersion={#VantaVersion}
DefaultDirName={localappdata}\Programs\Vexel
DisableProgramGroupPage=yes
SetupMutex=com.vanta.desktop.setup
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
PrivilegesRequired=lowest
SetupIconFile={#VexelIcon}
UninstallDisplayIcon={app}\resources\app\assets\vexel-console.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#VantaAppDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Vexel"; Filename: "{app}\Vexel.exe"; WorkingDir: "{app}"; IconFilename: "{app}\resources\app\assets\vexel-console.ico"

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  KernelDir: String;
begin
  if CurStep = ssPostInstall then
  begin
    KernelDir := ExpandConstant('{app}\resources\kernel');
    if not Exec(ExpandConstant('{sys}\icacls.exe'),
      '"' + KernelDir + '" /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-15-2-2:(OI)(CI)(RX)" /T /Q',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
      RaiseException('Could not grant the Chromium sandbox access to the installed runtime.');
  end;
end;
