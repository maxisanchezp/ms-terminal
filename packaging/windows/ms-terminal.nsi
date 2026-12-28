Unicode true

!include "LogicLib.nsh"
!include "MUI2.nsh"
!include "x64.nsh"

!define PRODUCT "MS Terminal"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\MS Terminal"

Name "${PRODUCT}"
OutFile "${OUTPUT_FILE}"
InstallDir "$PROGRAMFILES64\${PRODUCT}"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
AllowSkipFiles off

VIProductVersion "${PRODUCT_VERSION}.0"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "FileDescription" "MS Terminal x64 Setup"
VIAddVersionKey "LegalCopyright" "MS Terminal contributors"

!define MUI_ABORTWARNING
!define MUI_ICON "..\..\assets\branding\ms-terminal.ico"
!define MUI_UNICON "..\..\assets\branding\ms-terminal.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Open MS Terminal"
!define MUI_FINISHPAGE_RUN_FUNCTION OpenApp
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Through Explorer, so that the app does not run with the installer's elevation.
Function OpenApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\ms-terminal.exe"'
FunctionEnd

; Wait for a program that is about to be replaced to exit: an update starts
; this setup while the app is still closing.
!macro WaitForExit FILE ID
  StrCpy $1 0
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${FILE}"
      ${ExitDo}
    ${EndIf}
    ClearErrors
    ; Opening a running program for writing fails.
    FileOpen $0 "$INSTDIR\${FILE}" a
    ${IfNot} ${Errors}
      FileClose $0
      ${ExitDo}
    ${EndIf}
    IntOp $1 $1 + 1
    ${If} $1 > 60
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Close MS Terminal to continue." /SD IDCANCEL IDRETRY retry_${ID}
      Abort "MS Terminal is still running."
      retry_${ID}:
      StrCpy $1 0
    ${EndIf}
    Sleep 250
  ${Loop}
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "This installer requires Windows with x64 support." /SD IDOK
    Abort
  ${EndIf}
  SetShellVarContext all
  SetRegView 64
  ReadRegStr $0 HKLM "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${EndIf}
FunctionEnd

Section "MS Terminal"
  DetailPrint "Installing Microsoft Visual C++ Runtime (x64)"
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=vc_redist.x64.exe "${VC_REDIST}"
  ClearErrors
  ExecWait '"$PLUGINSDIR\vc_redist.x64.exe" /install /quiet /norestart' $0
  ${If} ${Errors}
    Abort "Could not start the Microsoft Visual C++ Redistributable."
  ${EndIf}
  ${Switch} $0
    ${Case} 3010
      SetRebootFlag true
      ${Break}
    ${Case} 0
    ${Case} 1638
    ${Case} -2147023258 ; HRESULT for 1638 (a newer runtime is installed)
      ${Break}
    ${Default}
      Abort "Microsoft Visual C++ Redistributable setup failed (exit code $0)."
  ${EndSwitch}

  !insertmacro WaitForExit ms-terminal.exe app
  !insertmacro WaitForExit mst.exe mst
  SetOutPath "$INSTDIR"
  File /oname=ms-terminal.exe "${APP_EXE}"
  File /oname=mst.exe "${MST_EXE}"
  File /oname=LICENSE "${LICENSE_FILE}"
  ClearErrors
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; Keep the variable in the shared shortcut so it resolves for the user launching it.
  StrCpy $OUTDIR "%USERPROFILE%"
  CreateShortCut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\ms-terminal.exe"
  ${If} ${Errors}
    Abort "Could not create the uninstaller or Start menu shortcut."
  ${EndIf}

  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayIcon" '"$INSTDIR\ms-terminal.exe",0'
  WriteRegStr HKLM "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoRepair" 1
  ${If} ${Errors}
    Abort "Could not register MS Terminal in Windows Settings."
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext all
  SetRegView 64
  ClearErrors
  Delete "$INSTDIR\ms-terminal.exe"
  Delete "$INSTDIR\mst.exe"
  ${If} ${Errors}
    Abort "Close MS Terminal and mst, then run the uninstaller again."
  ${EndIf}
  Delete "$INSTDIR\LICENSE"
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKLM "${UNINSTALL_KEY}"
SectionEnd
