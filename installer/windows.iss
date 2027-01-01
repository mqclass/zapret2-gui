; Built from the same staged directory as the portable ZIP.
#ifndef PackageDir
  #error PackageDir is required
#endif
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef WebViewSetup
  #error WebViewSetup is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif

; PE fixed versions need four numbers. Keep any prerelease suffix in the text fields.
#define NumericVersion Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1) + ".0"

[Setup]
AppId={{9286B3B0-2F67-4730-B075-DA9D6F43EBC9}
AppName=zapret2-gui
AppVersion={#AppVersion}
AppVerName=zapret2-gui {#AppVersion}
VersionInfoVersion={#NumericVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoProductVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion}
AppPublisher=mqclass
AppPublisherURL=https://github.com/mqclass/zapret2-gui
AppSupportURL=https://github.com/mqclass/zapret2-gui/issues
DefaultDirName={autopf}\zapret2-gui
DefaultGroupName=zapret2-gui
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupMutex=Global\zapret2-gui-setup
MinVersion=10.0
OutputBaseFilename=zapret2-v{#AppVersion}-windows-x64-setup
OutputDir={#OutputDir}
SetupIconFile=..\src-tauri\icons\icon.ico
UninstallDisplayIcon={app}\zapret2.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
AppMutex=Global\zapret2-gui-install-running,Global\zapret2-svc-single-instance
CloseApplications=no
RestartApplications=no
SetupLogging=yes
LicenseFile=..\LICENSE

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"

[CustomMessages]
russian.DesktopShortcut=Создать ярлык на рабочем столе
english.DesktopShortcut=Create a desktop shortcut
ukrainian.DesktopShortcut=Створити ярлик на робочому столі
russian.WebViewError=Не удалось установить Microsoft WebView2. Подключись к интернету и повтори установку. Если проблема повторяется, установи WebView2 с сайта Microsoft.
english.WebViewError=Microsoft WebView2 could not be installed. Connect to the internet and retry, or install WebView2 from Microsoft.
ukrainian.WebViewError=Не вдалося встановити Microsoft WebView2. Підключись до інтернету та повтори спробу або встанови WebView2 із сайту Microsoft.
russian.UninstallNotice=Перед удалением отключи автозапуск и включённые изменения DNS/hosts в настройках программы, затем выйди через трей. Личные профили и списки останутся в папке программы. Продолжить удаление?
english.UninstallNotice=Before uninstalling, disable autostart and any DNS/hosts changes in the app, then quit from the tray. Personal profiles and lists will remain in the application folder. Continue?
ukrainian.UninstallNotice=Перед видаленням вимкни автозапуск і зміни DNS/hosts у програмі та вийди через трей. Особисті профілі й списки залишаться в папці програми. Продовжити?

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopShortcut}"; GroupDescription: "{cm:AdditionalIcons}"

[Dirs]
Name: "{app}\configs"; Flags: uninsneveruninstall

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Excludes: "\configs,logs,\unins*,*-user.txt,list-auto.txt"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#PackageDir}\configs\README.txt"; DestDir: "{app}\configs"; Flags: onlyifdoesntexist uninsneveruninstall skipifsourcedoesntexist
Source: "{#PackageDir}\*-user.txt"; DestDir: "{app}"; Flags: ignoreversion onlyifdoesntexist uninsneveruninstall recursesubdirs skipifsourcedoesntexist
Source: "{#PackageDir}\list-auto.txt"; DestDir: "{app}"; Flags: ignoreversion onlyifdoesntexist uninsneveruninstall recursesubdirs skipifsourcedoesntexist
Source: "{#WebViewSetup}"; DestName: "MicrosoftEdgeWebview2Setup.exe"; Flags: dontcopy

[Icons]
Name: "{autoprograms}\zapret2-gui"; Filename: "{app}\zapret2.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\zapret2-gui"; Filename: "{app}\zapret2.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
; The GUI requires elevation. ShellExecute handles its UAC request for the
; original user; plain CreateProcess fails with error 740.
Filename: "{app}\zapret2.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,zapret2-gui}"; Flags: shellexec nowait postinstall skipifsilent runasoriginaluser

[UninstallDelete]
Type: files; Name: "{app}\installed.txt"

[Code]
function ValidWebViewVersion(Root: Integer; Key: String): Boolean;
var
  Version: String;
begin
  Result := RegQueryStringValue(Root, Key, 'pv', Version) and
    (Version <> '') and (Version <> '0.0.0.0');
end;

function HasWebView2: Boolean;
var
  Key: String;
begin
  Key := 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  Result := ValidWebViewVersion(HKLM32, Key) or
    ValidWebViewVersion(HKLM64, Key) or ValidWebViewVersion(HKCU, Key);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExitCode: Integer;
begin
  Result := '';
  ExitCode := -1;
  if not HasWebView2 then begin
    ExtractTemporaryFile('MicrosoftEdgeWebview2Setup.exe');
    if not Exec(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe'),
        '/silent /install', '', SW_HIDE, ewWaitUntilTerminated, ExitCode) then
      Result := CustomMessage('WebViewError')
    else if ((ExitCode <> 0) and (ExitCode <> 3010)) or (not HasWebView2) then
      Result := CustomMessage('WebViewError');
    if ExitCode = 3010 then NeedsRestart := True;
  end;
end;

function InitializeUninstall: Boolean;
begin
  Result := UninstallSilent or (MsgBox(CustomMessage('UninstallNotice'), mbConfirmation, MB_YESNO) = IDYES);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    SaveStringToFile(ExpandConstant('{app}\installed.txt'), 'zapret2-gui installer v1', False);
end;
