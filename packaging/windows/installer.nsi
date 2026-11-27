; Drops Miner — установщик NSIS (на пользователя, без прав администратора).
; makensis /DVERSION=0.1.1 /DSRC=..\..\target\release /DOUT=DropsMiner_0.1.1_x64-setup.exe installer.nsi
Unicode true
!include "MUI2.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef SRC
  !define SRC "..\..\target\release"
!endif
!ifndef OUT
  !define OUT "DropsMiner_${VERSION}_x64-setup.exe"
!endif

!define APP "Drops Miner"
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\DropsMiner"

Name "${APP}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\Drops Miner"
InstallDirRegKey HKCU "Software\DropsMiner" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GPL-3.0-or-later"

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\drops-miner.exe"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Ukrainian"

Function .onInit
  !insertmacro MUI_LANGDLL_DISPLAY
FunctionEnd

Section "Install"
  ; закрыть запущенную копию, иначе exe занят
  nsExec::Exec 'taskkill /IM drops-miner.exe /F'
  Sleep 500
  SetOutPath "$INSTDIR"
  File "${SRC}\drops-miner.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\drops-miner.exe"
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\drops-miner.exe"
  WriteRegStr HKCU "Software\DropsMiner" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "Publisher" "ollezore"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\drops-miner.exe"
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::Exec 'taskkill /IM drops-miner.exe /F'
  Sleep 500
  Delete "$INSTDIR\drops-miner.exe"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  ; автозапуск, если включали в настройках
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "DropsMiner"
  ; папку data (настройки и вход) не трогаем — RMDir удалит каталог, только если он пуст
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
  DeleteRegKey HKCU "Software\DropsMiner"
SectionEnd
