#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef PayloadDir
  #error PayloadDir is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif
#ifndef AppIdSuffix
  #define AppIdSuffix ""
#endif

[Setup]
AppId=Alphacode.Desktop{#AppIdSuffix}
AppName=Alphacode
AppVersion={#AppVersion}
AppPublisher=Ali Essam
AppPublisherURL=https://github.com/dragonked2/alphacode
AppSupportURL=https://github.com/dragonked2/alphacode/issues
DefaultDirName={localappdata}\Programs\alphacode
DefaultGroupName=Alphacode
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=Alphacode-Setup-{#AppVersion}-x64
SetupIconFile={#PayloadDir}\alphacode.ico
UninstallDisplayIcon={app}\bin\alphacode.ico
LicenseFile={#PayloadDir}\LICENSE.txt
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
ChangesEnvironment=no
#ifdef SignedUninstallerDir
SignedUninstaller=yes
SignedUninstallerDir={#SignedUninstallerDir}
#endif

[Files]
Source: "{#PayloadDir}\alphacode.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#PayloadDir}\AlphaCode.Desktop.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#PayloadDir}\alphacode.ico"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#PayloadDir}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Alphacode"; Filename: "{app}\bin\AlphaCode.Desktop.exe"; WorkingDir: "{userdocs}"; IconFilename: "{app}\bin\alphacode.ico"

[Run]
Filename: "{app}\bin\AlphaCode.Desktop.exe"; Description: "Launch Alphacode"; WorkingDir: "{userdocs}"; Flags: nowait postinstall skipifsilent
