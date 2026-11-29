; CollieCut Windows x64 NSIS Installer Script (Cross-Platform Build via makensis)
; Supports bilingual English / Simplified Chinese Modern UI, per-user install (no UAC),
; .ccut.json file association, Start Menu + Desktop shortcuts, and strict-LGPL notices.

Unicode True
!include "MUI2.nsh"
!include "x64.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "2.0.0"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "..\..\target\dist\CollieCut-win64-portable"
!endif
!ifndef OUTPUT_FILE
  !define OUTPUT_FILE "..\..\target\dist\CollieCut-Setup-x64.exe"
!endif
!ifndef REPO_ROOT
  !define REPO_ROOT "..\.."
!endif

!define APP_NAME "CollieCut"
!define APP_PUBLISHER "CollieCut Contributors"
!define APP_EXE "colliecut.exe"
!define APP_UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"
!define APP_ASSOC_EXT ".ccut.json"
!define APP_ASSOC_PROGID "CollieCut.Project"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUTPUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${APP_UNINST_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "CollieCut AI Video Editor (MIT + LGPL-2.1+ FFmpeg)"

!define MUI_ABORTWARNING
!define MUI_ICON "${REPO_ROOT}/assets/colliecut.ico"
!define MUI_UNICON "${REPO_ROOT}/assets/colliecut.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"

; Installer pages
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${REPO_ROOT}/LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; Uninstaller pages
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; Languages (English & Simplified Chinese)
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "CollieCut requires 64-bit Windows (x64)."
    Abort
  ${EndIf}
FunctionEnd

Section "CollieCut Core (Required)" SecCore
  SectionIn RO
  SetOutPath "$INSTDIR"

  File "${STAGE_DIR}/${APP_EXE}"
  File "${STAGE_DIR}/*.dll"
  File "${STAGE_DIR}/colliecut.ico"
  File "${STAGE_DIR}/LICENSE"
  File "${STAGE_DIR}/THIRD_PARTY_LICENSES.md"
  File "${STAGE_DIR}/README.md"
  File "${STAGE_DIR}/README.zh-CN.md"

  ; Start Menu shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\colliecut.ico" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Third-Party Licenses (LGPL).lnk" "$INSTDIR\THIRD_PARTY_LICENSES.md"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\colliecut.ico" 0

  ; Write uninstaller & Add/Remove Programs metadata
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "DisplayName" "${APP_NAME} ${APP_VERSION}"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "DisplayIcon" "$INSTDIR\colliecut.ico"
  WriteRegStr HKCU "${APP_UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${APP_UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${APP_UNINST_KEY}" "NoRepair" 1
SectionEnd

Section "Desktop Shortcut" SecDesktop
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\colliecut.ico" 0
SectionEnd

Section "Associate .ccut.json Project Files" SecAssoc
  WriteRegStr HKCU "Software\Classes\${APP_ASSOC_EXT}\OpenWithProgids" "${APP_ASSOC_PROGID}" ""
  WriteRegStr HKCU "Software\Classes\${APP_ASSOC_PROGID}" "" "CollieCut Project"
  WriteRegStr HKCU "Software\Classes\${APP_ASSOC_PROGID}\DefaultIcon" "" "$INSTDIR\colliecut.ico,0"
  WriteRegStr HKCU "Software\Classes\${APP_ASSOC_PROGID}\shell\open\command" "" '"$INSTDIR\${APP_EXE}" --project "%1"'
  WriteRegStr HKCU "Software\Classes\Applications\${APP_EXE}\SupportedTypes" "${APP_ASSOC_EXT}" ""
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\colliecut.ico"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD_PARTY_LICENSES.md"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\README.zh-CN.md"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${APP_UNINST_KEY}"
  DeleteRegValue HKCU "Software\Classes\${APP_ASSOC_EXT}\OpenWithProgids" "${APP_ASSOC_PROGID}"
  DeleteRegKey HKCU "Software\Classes\${APP_ASSOC_PROGID}"
  DeleteRegValue HKCU "Software\Classes\Applications\${APP_EXE}\SupportedTypes" "${APP_ASSOC_EXT}"
SectionEnd
