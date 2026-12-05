; Inno Setup script for the Rust/Tauri build of ClipTool.
; Build with rust\build.ps1 (compiles the app first).
; Same AppId as the Python build, so installing this replaces it in place.

#define AppName "ClipTool"
#define AppVersion "2.19.0"
#define AppExe "ClipTool.exe"
#ifndef FFmpegExe
  #error FFmpegExe must be passed with /DFFmpegExe=...
#endif

[Setup]
AppId={{6F0C2B7E-8E4B-4D47-9A0B-6C1D3B5E2A91}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; Per-user install by default (no admin prompt); the dialog allows "for all users".
; /CURRENTUSER and /ALLUSERS on the command line pick it without the dialog (winget scopes).
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
OutputDir=..\dist
OutputBaseFilename=ClipTool-Setup-{#AppVersion}
SetupIconFile=..\src-tauri\icons\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=force
RestartApplications=no

[Languages]
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "autostart"; Description: "Mit Windows starten (unsichtbar im Tray)"; GroupDescription: "Start:"

[InstallDelete]
; Leftovers of the Python build (1.x).
Type: filesandordirs; Name: "{app}\_internal"

[Files]
Source: "..\src-tauri\target\release\cliptool.exe"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion
Source: "{#FFmpegExe}"; DestDir: "{app}\ffmpeg"; DestName: "ffmpeg.exe"; Flags: ignoreversion
Source: "LIZENZEN.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
; (Only at the installation: an update must not bring back what the user has removed or turned off.)
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon; Check: FirstTime

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#AppName}"; \
    ValueData: """{app}\{#AppExe}"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart; Check: FirstTime

[Run]
; ffmpeg is big. Windows keeps it compressed on the disk and unpacks what is needed while it loads (as it
; does with its own programs): less than half the space, and it starts as fast. Does nothing on other
; file systems than NTFS.
Filename: "{sys}\compact.exe"; Parameters: "/c /i /q /exe:xpress16k ""{app}\ffmpeg\ffmpeg.exe"" ""{app}\{#AppExe}"""; \
    Flags: runhidden; StatusMsg: "Platz sparen …"
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; In-app update (/UPDATE=1, silent): start the new version again, as the normal user.
Filename: "{app}\{#AppExe}"; Parameters: "--updated"; Flags: nowait runasoriginaluser; Check: IsUpdate

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /T /IM {#AppExe}"; Flags: runhidden; RunOnceId: "KillClipTool"

[UninstallDelete]
; Settings, logs, thumbnails and the replay buffer. Saved clips in the Videos folder stay.
Type: filesandordirs; Name: "{userappdata}\{#AppName}"
Type: filesandordirs; Name: "{localappdata}\{#AppName}"
Type: filesandordirs; Name: "{localappdata}\app.cliptool.desktop"

[Code]
const
  WebView2Key = 'Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  WebView2Url = 'https://go.microsoft.com/fwlink/p/?LinkId=2124703';

var
  DownloadPage: TDownloadWizardPage;

{ Started by ClipTool's updater with /UPDATE=1. }
function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

{ Not an update: neither the one of ClipTool itself nor one that runs without a window (winget). }
function FirstTime: Boolean;
var
  Key: String;
begin
  Key := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0C2B7E-8E4B-4D47-9A0B-6C1D3B5E2A91}_is1';
  Result := not IsUpdate and not (WizardSilent and (RegKeyExists(HKCU, Key) or RegKeyExists(HKLM, Key)));
end;

function HasVersion(Root: Integer; Key: String): Boolean;
var
  V: String;
begin
  Result := RegQueryStringValue(Root, Key, 'pv', V) and (V <> '') and (V <> '0.0.0.0');
end;

{ ClipTool's window is a WebView2 page. Windows 11 always has the runtime,
  older Windows 10 installs may not. }
function WebView2Installed: Boolean;
begin
  Result := HasVersion(HKLM, 'SOFTWARE\WOW6432Node\' + WebView2Key)
    or HasVersion(HKLM, 'SOFTWARE\' + WebView2Key)
    or HasVersion(HKCU, 'Software\' + WebView2Key);
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), 'Microsoft WebView2 wird heruntergeladen …', nil);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (CurPageID = wpReady) and not WebView2Installed then
  begin
    DownloadPage.Clear;
    DownloadPage.Add(WebView2Url, 'MicrosoftEdgeWebview2Setup.exe', '');
    DownloadPage.Show;
    try
      try
        DownloadPage.Download;
      except
        if not DownloadPage.AbortedByUser then
          SuppressibleMsgBox('WebView2 konnte nicht geladen werden: ' + GetExceptionMessage + #13#10 +
            'ClipTool braucht WebView2. Bitte Internetverbindung prüfen.', mbCriticalError, MB_OK, IDOK);
        Result := False;
      end;
    finally
      DownloadPage.Hide;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if (CurStep = ssInstall) and FileExists(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe')) then
  begin
    WizardForm.StatusLabel.Caption := 'Microsoft WebView2 wird installiert …';
    Exec(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe'), '/silent /install', '', SW_HIDE,
      ewWaitUntilTerminated, Code);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#AppName}');
end;
