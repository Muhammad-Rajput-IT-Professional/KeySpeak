Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "WinVer.nsh"
!include "WinMessages.nsh"
!include "x64.nsh"
!include "WordFunc.nsh"
!include "FileFunc.nsh"

!define APP_NAME "KeySpeak"
!define APP_KEY "Software\SpeakaloudRust"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SpeakaloudRust"
!define SOURCE_ROOT "${__FILEDIR__}\..\.."

Name "${APP_NAME}"
OutFile "${OUTPUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\SpeakaloudRust"
InstallDirRegKey HKCU "${APP_KEY}" "InstallDir"
BrandingText "${APP_NAME}"
VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "FileDescription" "${APP_NAME} Setup (${ARCH})"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "LegalCopyright" "KeySpeak contributors"
Icon "${SOURCE_ROOT}\assets\icon.ico"
UninstallIcon "${SOURCE_ROOT}\assets\icon.ico"

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\KeySpeak.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${APP_NAME}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
    SetShellVarContext current
    SetRegView 64
    ${IfNot} ${AtLeastWin10}
        MessageBox MB_ICONSTOP "KeySpeak requires Windows 10 or later." /SD IDOK
        Abort
    ${EndIf}
!if "${ARCH}" == "arm64"
    ${IfNot} ${IsNativeARM64}
        MessageBox MB_ICONSTOP "This installer requires an ARM64 PC. Use the x64 installer on Intel/AMD PCs." /SD IDOK
        Abort
    ${EndIf}
!else
    ${IfNot} ${IsNativeAMD64}
    ${AndIfNot} ${IsNativeARM64}
        MessageBox MB_ICONSTOP "This installer requires 64-bit Windows." /SD IDOK
        Abort
    ${EndIf}
!endif
FunctionEnd

!macro CLOSE_APP PREFIX
Function ${PREFIX}CloseApp
    FindWindow $0 "SpeakaloudRust" ""
    ${If} $0 != 0
        MessageBox MB_OKCANCEL|MB_ICONINFORMATION "KeySpeak must close to continue. Your library, rules and reading progress will be preserved." /SD IDOK IDCANCEL cancelled
        StrCpy $1 0
        loop:
            FindWindow $0 "SpeakaloudRust" ""
            ${If} $0 == 0
                Return
            ${EndIf}
            System::Call 'user32::GetWindowThreadProcessId(p r0, *i.r2)'
            System::Call 'kernel32::OpenProcess(i 0x100000, i 0, i r2)p.r3'
            ${If} $3 == 0
                MessageBox MB_ICONSTOP "Close KeySpeak manually and try again." /SD IDOK
                Abort
            ${EndIf}
            ; New versions hide on WM_CLOSE; old versions ignore the explicit Exit command.
            System::Call 'user32::PostMessageW(p r0, i ${WM_COMMAND}, p 177, p 0)i.r4'
            System::Call 'user32::PostMessageW(p r0, i ${WM_CLOSE}, p 0, p 0)i.r5'
            ${If} $4 == 0
            ${AndIf} $5 == 0
                System::Call 'kernel32::CloseHandle(p r3)'
                MessageBox MB_ICONSTOP "Close KeySpeak manually and try again. Windows may block Setup from closing an app running as administrator." /SD IDOK
                Abort
            ${EndIf}
            System::Call 'kernel32::WaitForSingleObject(p r3, i 10000)i.r4'
            System::Call 'kernel32::CloseHandle(p r3)'
            ${If} $4 != 0
                MessageBox MB_ICONSTOP "KeySpeak is still closing. Try Setup again after it exits." /SD IDOK
                Abort
            ${EndIf}
            IntOp $1 $1 + 1
            ${If} $1 < 50
                Goto loop
            ${EndIf}
        MessageBox MB_ICONSTOP "Close KeySpeak and try again." /SD IDOK
        cancelled:
        Abort
    ${EndIf}
FunctionEnd
!macroend
!insertmacro CLOSE_APP ""
!insertmacro CLOSE_APP "un."

Function HasRuntime
    ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\${ARCH}" "Installed"
    ${If} $0 != 1
        Push 0
        Return
    ${EndIf}
    ReadRegStr $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\${ARCH}" "Version"
    StrCpy $1 $0 1
    ${If} $1 == "v"
        StrCpy $0 $0 "" 1
    ${EndIf}
    ${VersionCompare} "$0" "14.40.0.0" $1
    ${If} $1 == 2
        Push 0
    ${Else}
        Push 1
    ${EndIf}
FunctionEnd

Section "${APP_NAME} (required)" Core
    SectionIn RO
    Call CloseApp
    Call HasRuntime
    Pop $0
    ${If} $0 == 0
        InitPluginsDir
        SetOutPath "$PLUGINSDIR"
        File /oname=vc_redist.x64.exe "${VC_REDIST}"
        DetailPrint "Installing the Microsoft Visual C++ runtime..."
        ClearErrors
        ExecShellWait "runas" "$PLUGINSDIR\vc_redist.x64.exe" "/install /passive /norestart" SW_SHOWNORMAL
        ${If} ${Errors}
            MessageBox MB_ICONSTOP "The Visual C++ runtime is required. Allow its installation, then run Setup again." /SD IDOK
            Abort
        ${EndIf}
        Call HasRuntime
        Pop $0
        ${If} $0 == 0
            MessageBox MB_ICONSTOP "The Visual C++ runtime could not be installed. Restart Windows if requested, then run Setup again." /SD IDOK
            Abort
        ${EndIf}
    ${EndIf}
    SetOutPath "$INSTDIR"
    File "${PACKAGE_DIR}\KeySpeak.exe"
    Delete "$INSTDIR\Speakaloud-Rust.exe"
    Delete "$SMPROGRAMS\Speakaloud Rust\Speakaloud Rust.lnk"
    Delete "$SMPROGRAMS\Speakaloud Rust\Uninstall Speakaloud Rust.lnk"
    RMDir "$SMPROGRAMS\Speakaloud Rust"
    Delete "$DESKTOP\Speakaloud Rust.lnk"
    File "${PACKAGE_DIR}\pdfium.dll"
    File "${PACKAGE_DIR}\sherpa-onnx-c-api.dll"
    File "${PACKAGE_DIR}\onnxruntime.dll"
    File "${PACKAGE_DIR}\THIRD-PARTY-NOTICES.txt"
    File "${SOURCE_ROOT}\README.md"
    SetOutPath "$INSTDIR\licenses"
    File /r "${PACKAGE_DIR}\licenses\*"
    SetOutPath "$INSTDIR"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateDirectory "$SMPROGRAMS\${APP_NAME}"
    CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\KeySpeak.exe"
    CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"
    WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "KeySpeak"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\KeySpeak.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
    ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

Section /o "Desktop shortcut" Desktop
    SetOutPath "$INSTDIR"
    CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\KeySpeak.exe"
SectionEnd

Function un.onInit
    SetShellVarContext current
    SetRegView 64
    Call un.CloseApp
FunctionEnd

Section "Uninstall"
    Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
    Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
    RMDir "$SMPROGRAMS\${APP_NAME}"
    Delete "$DESKTOP\${APP_NAME}.lnk"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    DeleteRegKey HKCU "${APP_KEY}"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "KeySpeak"
    Delete "$INSTDIR\KeySpeak.exe"
    Delete "$INSTDIR\pdfium.dll"
    Delete "$INSTDIR\sherpa-onnx-c-api.dll"
    Delete "$INSTDIR\onnxruntime.dll"
    Delete "$INSTDIR\THIRD-PARTY-NOTICES.txt"
    Delete "$INSTDIR\README.md"
    RMDir /r "$INSTDIR\licenses"
    Delete "$INSTDIR\Uninstall.exe"
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
SectionEnd
