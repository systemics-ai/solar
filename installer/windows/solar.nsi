; Solar Browser — NSIS 3 Windows Installer (Modern UI 2)
;
; Parameters (passed via -D flags from scripts/package_windows.ps1):
;   -DVERSION=0.1.0
;   -DARCH=x64
;   -DDIST_DIR=..\..\target\solar-windows\Solar
;   -DOUT_FILE=..\..\target\solar-windows\Solar-0.1.0-x64-setup.exe
;   -DICON_FILE=..\..\crates\solar-app\Resources\AppIcon.ico
;   -DLICENSE_FILE=..\..\LICENSE

Unicode true

!ifndef VERSION
  !define VERSION "0.1.2"
!endif
!ifndef ARCH
  !define ARCH "x64"
!endif
!ifndef DIST_DIR
  !define DIST_DIR "../../target/solar-windows/Solar"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "../../target/solar-windows/Solar-${VERSION}-${ARCH}-setup.exe"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "../../crates/solar-app/Resources/AppIcon.ico"
!endif
!ifndef LICENSE_FILE
  !define LICENSE_FILE "../../LICENSE"
!endif

!define APP_NAME "Solar"
!define APP_DISPLAY_NAME "Solar Browser"
!define APP_PUBLISHER "Systemics AI"
!define APP_EXE "solar.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Solar"

Name "${APP_DISPLAY_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Solar"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
SetCompressorDictSize 32

BrandingText "${APP_DISPLAY_NAME} ${VERSION} (${ARCH})"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Install Solar ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Solar is a native Rust agent-first browser with embedded Chromium 158 rendering, AI provider OAuth & multi-agent swarms, Windows Credential Manager autofill, and the 17-tool solar-mcp server.$\r$\n$\r$\nThis installer installs Solar for the current user without requiring administrator privileges."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Solar"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${LICENSE_FILE}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Solar Browser" SecMain
  SectionIn RO

  SetOutPath "$INSTDIR"
  File /r "${DIST_DIR}\*"

  ; Create uninstaller
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Start Menu & Desktop shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  ; Register solar:// custom protocol handler
  WriteRegStr HKCU "Software\Classes\solar" "" "URL:Solar Protocol"
  WriteRegStr HKCU "Software\Classes\solar" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\solar\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\solar\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  ; Register Solar as an available Windows Default Apps browser
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar" "" "Solar"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\shell\open\command" "" '"$INSTDIR\${APP_EXE}"'
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities" "ApplicationName" "Solar"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities" "ApplicationDescription" "Native Rust agent-first browser with embedded Chromium 158"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities" "ApplicationIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities\URLAssociations" "http" "SolarHTML"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities\URLAssociations" "https" "SolarHTML"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities\URLAssociations" "solar" "SolarHTML"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities\FileAssociations" ".htm" "SolarHTML"
  WriteRegStr HKCU "Software\Clients\StartMenuInternet\Solar\Capabilities\FileAssociations" ".html" "SolarHTML"
  WriteRegStr HKCU "Software\Classes\SolarHTML" "" "Solar Web Document"
  WriteRegStr HKCU "Software\Classes\SolarHTML\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\SolarHTML\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'
  WriteRegStr HKCU "Software\RegisteredApplications" "Solar" "Software\Clients\StartMenuInternet\Solar\Capabilities"

  ; Add/Remove Programs metadata
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_DISPLAY_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/systemics-ai/solar"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; Remove shortcuts
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; Remove registry entries
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegValue HKCU "Software\RegisteredApplications" "Solar"
  DeleteRegKey HKCU "Software\Clients\StartMenuInternet\Solar"
  DeleteRegKey HKCU "Software\Classes\SolarHTML"
  DeleteRegKey HKCU "Software\Classes\solar"

  ; Remove installed application files (preserve user profile under %LOCALAPPDATA%\Solar)
  RMDir /r "$INSTDIR"
SectionEnd
