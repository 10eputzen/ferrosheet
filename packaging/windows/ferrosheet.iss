; Windows installer, built by .github/workflows/release.yml with Inno Setup 6:
;   ISCC /DAppVersion=0.9.0 packaging\windows\ferrosheet.iss   (exe from target\release)
;
; Installs for the current user only (no admin rights) to %LOCALAPPDATA%\Programs\ferrosheet,
; so the built-in updater can still replace the exe. The file association is written by
; ferrosheet itself (`--register --quiet`) and removed again on uninstall.

#ifndef AppVersion
  #error Pass the version: /DAppVersion=x.y.z
#endif
#ifndef BinDir
  #define BinDir "..\..\target\release"
#endif

[Setup]
; Never change the AppId: Windows and winget find the installed app by it.
AppId={{DB3DA891-F9FB-4BDE-84A1-DF7CDA9CBBFB}
AppName=ferrosheet
AppVersion={#AppVersion}
AppVerName=ferrosheet {#AppVersion}
AppPublisher=10eputzen
AppPublisherURL=https://github.com/10eputzen/ferrosheet
AppSupportURL=https://github.com/10eputzen/ferrosheet/issues
AppUpdatesURL=https://github.com/10eputzen/ferrosheet/releases
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={userpf}\ferrosheet
DisableDirPage=yes
DefaultGroupName=ferrosheet
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
CloseApplications=yes
RestartApplications=no
SetupIconFile=..\..\crates\ferrosheet\assets\icon.ico
UninstallDisplayIcon={app}\ferrosheet.exe
UninstallDisplayName=ferrosheet
WizardStyle=modern
ShowLanguageDialog=no
Compression=lzma2/max
SolidCompression=yes
OutputBaseFilename=ferrosheet-windows-x86_64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
english.SetDefault=Set ferrosheet as the default app for spreadsheets
german.SetDefault=ferrosheet als Standard-App für Tabellen festlegen

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\ferrosheet.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\ferrosheet"; Filename: "{app}\ferrosheet.exe"
Name: "{autodesktop}\ferrosheet"; Filename: "{app}\ferrosheet.exe"; Tasks: desktopicon

[Run]
; Adds ferrosheet to "Open with" and to the default-apps settings, without a window.
Filename: "{app}\ferrosheet.exe"; Parameters: "--register --quiet"; Flags: runhidden waituntilterminated
; Windows only lets the user pick the default app: this opens the settings page for it.
Filename: "{app}\ferrosheet.exe"; Parameters: "--register"; Description: "{cm:SetDefault}"; Flags: postinstall unchecked skipifsilent
Filename: "{app}\ferrosheet.exe"; Description: "{cm:LaunchProgram,ferrosheet}"; Flags: postinstall nowait skipifsilent

[UninstallRun]
Filename: "{app}\ferrosheet.exe"; Parameters: "--unregister --quiet"; Flags: runhidden waituntilterminated; RunOnceId: "Unregister"

[UninstallDelete]
; What the updater leaves next to the exe: the previous version, a pending download, notes.
Type: files; Name: "{app}\ferrosheet.*"
