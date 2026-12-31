; cvEvth Sticker Maker 安装程序（Inno Setup 6）
; 由 scripts\package.ps1 调用：ISCC /DAppVersion=x.y.z /DSourceDir=<打包目录> /DOutputDir=<输出目录> installer.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #error SourceDir is required
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

#define AppName "cvEvth Sticker Maker"
#define AppExe "cvEvthStickerMaker.exe"
#define SiteUrl "https://sticker.cvevth.top/new"

[Setup]
AppId={{6F3C2B9E-4D1A-4E7B-9C55-2A8F1D7E3B60}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=cvEvth
AppPublisherURL={#SiteUrl}
AppSupportURL={#SiteUrl}
DefaultDirName={autopf}\cvEvthStickerMaker
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; 默认为当前用户安装，不需要管理员权限；安装时可改为所有用户
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\resources\icons\app.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputDir={#OutputDir}
OutputBaseFilename=cvEvthStickerMaker-{#AppVersion}-win64-setup
Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern
CloseApplications=yes
; 按系统界面语言自动选择，匹配不到时才弹出语言选择框
ShowLanguageDialog=auto

[Languages]
; 第一项是系统语言都不匹配时的默认语言
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimp"; MessagesFile: "ChineseSimplified.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[CustomMessages]
english.VisitSite=Create a Telegram sticker pack at sticker.cvevth.top
chinesesimp.VisitSite=在 sticker.cvevth.top 创建 Telegram 贴纸包
russian.VisitSite=Создать набор стикеров Telegram на sticker.cvevth.top

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
; 覆盖安装前先清掉上一版的运行库和插件目录（0.3 及以前是 Qt 版），避免旧 DLL 残留或被误加载
; 只列出本程序会放的文件和目录，不用 {app}\*，以免误删安装目录里的其他文件
Type: files; Name: "{app}\*.dll"
Type: files; Name: "{app}\ffprobe.exe"
Type: filesandordirs; Name: "{app}\generic"
Type: filesandordirs; Name: "{app}\iconengines"
Type: filesandordirs; Name: "{app}\imageformats"
Type: filesandordirs; Name: "{app}\multimedia"
Type: filesandordirs; Name: "{app}\networkinformation"
Type: filesandordirs; Name: "{app}\platforms"
Type: filesandordirs; Name: "{app}\styles"
Type: filesandordirs; Name: "{app}\tls"
Type: filesandordirs; Name: "{app}\translations"
Type: filesandordirs; Name: "{app}\licenses"
; 0.4 及以前叫 Telegram Sticker Maker：覆盖安装时去掉旧程序和旧快捷方式
Type: files; Name: "{app}\TelegramStickerMaker.exe"
Type: files; Name: "{autoprograms}\Telegram Sticker Maker.lnk"
Type: files; Name: "{autodesktop}\Telegram Sticker Maker.lnk"
; 0.1.0 附带过、之后已移除的说明文件
Type: files; Name: "{app}\使用说明.txt"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; 软件内更新时静默安装，完成后重新打开
Filename: "{app}\{#AppExe}"; Flags: nowait skipifnotsilent runasoriginaluser; Check: Relaunch
Filename: "{#SiteUrl}"; Description: "{cm:VisitSite}"; Flags: shellexec nowait postinstall skipifsilent unchecked

; 覆盖安装和卸载都不动 {app}\data（列表、转换结果）、{app}\output（输出的贴纸）
; 和 %LOCALAPPDATA%\cvEvthStickerMaker（设置），重新安装后可继续使用

[Code]
function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;
