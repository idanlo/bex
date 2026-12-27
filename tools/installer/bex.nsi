; BexSetup.exe: puts bex.exe into the person's own programs. tools/build-installer makes it from this script.
; What it may and may not do: docs/architecture.md, "The installer". Its words: docs/design/ux-spec.md, section 22.
;
;   BexSetup.exe /S [/WIN-E] [/FOLDERS]     without a window. 0 done, 2 nothing was changed, 3 installed, but a switch was refused
;   "...\Bex\uninstall.exe" /S _?=...\Bex   the same for removing it. Without _?= it answers before it is done
;
; From outside: EXE, NOTICES, ICON, VERSION, OUT.

; Whether the two boxes are ticked when Bex is installed for the first time: 1 or 0. An installation over another one shows
; what is switched on now.
!define WIN_E_TICKED 1
!define FOLDERS_TICKED 1

Unicode true
!getdllversion "${EXE}" EXE_
!if "${VERSION}" != "${EXE_1}.${EXE_2}.${EXE_3}"
  !error "this bex.exe is version ${EXE_1}.${EXE_2}.${EXE_3}, and the workspace is ${VERSION}"
!endif

; Unpacking needs as much memory as the dictionary, in MB. bex.exe 0.1.6 gives 15.0 MB with 8, 14.6 with 16, 14.5 with 32.
SetCompressor /SOLID lzma
SetCompressorDictSize 16

Name "Bex"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\Bex"
RequestExecutionLevel user
ManifestDPIAware true
ManifestSupportedOS Win10
AllowSkipFiles off
ShowInstDetails nevershow
ShowUninstDetails nevershow
SetFont "Segoe UI" 9
BrandingText " "
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Bex"
VIAddVersionKey "FileDescription" "Bex Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
; bex.exe names no owner either. NSIS warns when the key is missing.
VIAddVersionKey "LegalCopyright" ""

!include MUI2.nsh
!include FileFunc.nsh
!include WinVer.nsh
!include x64.nsh

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Bex"
; Where bex.exe keeps the two switches (bex_platform::win_e). Only read here.
!define WIN_E_KEY "Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command"
!define FOLDERS_KEY "Software\Classes\Directory\shell\open\command"
!define WIN_E_NAME "Open Bex with Win+E"
!define FOLDERS_NAME "Open folders from other apps in Bex"

Var WinE    ; 1 on, 0 off, empty: nobody was asked, and it stays as it is
Var Folders
Var Refused ; sentences for the last page
Var Box1
Var Box2

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
Page custom ChoicesPage ChoicesLeave
!define MUI_PAGE_HEADER_TEXT "Installing Bex"
!define MUI_PAGE_HEADER_SUBTEXT "This takes a few seconds."
!insertmacro MUI_PAGE_INSTFILES
Page custom LastPage LastLeave
!define MUI_PAGE_HEADER_TEXT "Uninstall Bex"
!define MUI_PAGE_HEADER_SUBTEXT "Win+E and folders open again what they opened before Bex."
!define MUI_UNCONFIRMPAGE_TEXT_TOP "Your settings, tabs and pins stay on this PC, in $LOCALAPPDATA\Bex."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Into RESULT the bex.exe that a switch opens now, or nothing.
!macro SwitchedOn KEY RESULT
  SetRegView 64
  ReadRegStr ${RESULT} HKCU "${KEY}" "Bex.Exe"
  ReadRegStr $R9 HKCU "${KEY}" ""
  SetRegView lastused
  StrLen $R8 '"${RESULT}"'
  StrCpy $R9 $R9 $R8
  ${If} $R9 != '"${RESULT}"'
    StrCpy ${RESULT} ""
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${AtLeastWin10}
  ${OrIfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Bex needs Windows 10 or 11, 64-bit." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  ${IfNot} ${Silent}
    StrCpy $WinE ${WIN_E_TICKED}
    StrCpy $Folders ${FOLDERS_TICKED}
    ${If} ${FileExists} "$INSTDIR\bex.exe"
      StrCpy $WinE 0
      StrCpy $Folders 0
    ${EndIf}
    !insertmacro SwitchedOn "${WIN_E_KEY}" $0
    ${If} $0 != ""
      StrCpy $WinE 1
    ${EndIf}
    !insertmacro SwitchedOn "${FOLDERS_KEY}" $0
    ${If} $0 != ""
      StrCpy $Folders 1
    ${EndIf}
  ${EndIf}

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/WIN-E" $0
  ${IfNot} ${Errors}
    StrCpy $WinE 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/FOLDERS" $0
  ${IfNot} ${Errors}
    StrCpy $Folders 1
  ${EndIf}
FunctionEnd

Function ChoicesPage
  !insertmacro MUI_HEADER_TEXT "Install Bex" "For you only. No administrator is needed."
  nsDialogs::Create 1018
  Pop $0
  ${NSD_CreateCheckbox} 0 6u 100% 12u "Open Bex with &Win+E"
  Pop $Box1
  ${NSD_SetState} $Box1 $WinE
  ${NSD_CreateLabel} 12u 19u -12u 18u "Win+E and the File Explorer button on the taskbar open Bex. Settings in Bex switches it back."
  Pop $0
  ${NSD_CreateCheckbox} 0 44u 100% 12u "Open &folders from other apps in Bex"
  Pop $Box2
  ${NSD_SetState} $Box2 $Folders
  ${NSD_CreateLabel} 12u 57u -12u 18u "Folders that other apps open, and “Show in folder” in a browser, open in Bex. Settings in Bex switches it back."
  Pop $0
  ${NSD_CreateLabel} 0 88u 100% 18u "On a company PC, ask IT first: security software may report these two changes."
  Pop $0
  ${NSD_SetFocus} $Box1
  nsDialogs::Show
FunctionEnd

Function ChoicesLeave
  ${NSD_GetState} $Box1 $WinE
  ${NSD_GetState} $Box2 $Folders
FunctionEnd

; bex.exe does it, as this person: SWITCH is what it calls the switch, STATE is $WinE or $Folders.
!macro Switch SWITCH STATE NAME
  ${If} ${STATE} != ""
    StrCpy $1 "off"
    ${If} ${STATE} == 1
      StrCpy $1 "on"
    ${EndIf}
    StrCpy $0 ""
    ExecWait '"$INSTDIR\bex.exe" ${SWITCH}=$1' $0
    ${If} $0 != 0
      StrCpy $Refused "$Refused“${NAME}” could not be switched $1. "
      SetErrorLevel 3
    ${EndIf}
  ${EndIf}
!macroend

Section
  SetOutPath "$INSTDIR"
  ; bex.exe is replaced in one step, once the new one is whole. Until then an older one stays as it was.
  File "/oname=bex.exe.new" "${EXE}"
  replace:
  StrCpy $1 0
  ${Do}
    ; MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH. It fails while Bex runs.
    System::Call 'kernel32::MoveFileEx(t "$INSTDIR\bex.exe.new", t "$INSTDIR\bex.exe", i 9) i .r0'
    ${If} $0 != 0
      ${ExitDo}
    ${EndIf}
    ; It may only be a virus scanner that reads it.
    IntOp $1 $1 + 1
    Sleep 200
  ${LoopUntil} $1 = 5
  ${If} $0 = 0
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bex is open. Close all its windows, then try again." /SD IDCANCEL IDRETRY replace
    Delete "$INSTDIR\bex.exe.new"
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
    Abort "Bex was not installed."
  ${EndIf}
  File "/oname=Third-party notices.txt" "${NOTICES}"
  ; What unpacks here and stays as uninstall.exe is NSIS (zlib licence) with its LZMA part (Common Public License).
  File "/oname=Installer notices.txt" "${NSISDIR}/COPYING"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Bex starts in the person's folder, and nothing keeps the program's folder in use.
  SetOutPath "$PROFILE"
  CreateShortcut "$SMPROGRAMS\Bex.lnk" "$INSTDIR\bex.exe"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Bex"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\bex.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S _?=$INSTDIR'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize 0 $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  !insertmacro Switch "--win-e" $WinE "${WIN_E_NAME}"
  !insertmacro Switch "--folders" $Folders "${FOLDERS_NAME}"
  SetAutoClose true
SectionEnd

Function LastPage
  !insertmacro MUI_HEADER_TEXT "Bex is installed" "You find it in Start."
  nsDialogs::Create 1018
  Pop $0
  ${NSD_CreateCheckbox} 0 6u 100% 12u "&Start Bex"
  Pop $Box1
  ${NSD_Check} $Box1
  ${If} $Refused != ""
    ${NSD_CreateLabel} 0 28u 100% 40u "$RefusedTry it later in Bex: Settings, Startup."
    Pop $0
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 3
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 2
  ShowWindow $0 ${SW_HIDE}
  ${NSD_SetFocus} $Box1
  nsDialogs::Show
FunctionEnd

Function LastLeave
  ${NSD_GetState} $Box1 $0
  ${If} $0 = 1
    Exec '"$INSTDIR\bex.exe"'
    ; Windows gives the keyboard to the desktop when this window goes before Bex has one.
    StrCpy $1 0
    ${Do}
      Sleep 100
      FindWindow $0 "GPUI::Window"
      ${If} $0 != 0
        ${ExitDo}
      ${EndIf}
      IntOp $1 $1 + 1
    ${LoopUntil} $1 = 50
  ${EndIf}
FunctionEnd

Section Uninstall
  SetOutPath "$TEMP"
  ${If} ${FileExists} "$INSTDIR\bex.exe"
    ; Before anything is changed: a program that runs can't be opened for writing.
    running:
    ClearErrors
    FileOpen $0 "$INSTDIR\bex.exe" a
    ${If} ${Errors}
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bex is open. Close all its windows, then try again." /SD IDCANCEL IDRETRY running
      Abort "Bex was not uninstalled."
    ${EndIf}
    FileClose $0
    ; After an update, a Bex may still run from the bex.exe before it (crates/bex-update/src/swap.rs has the names), or be
    ; at an update right now.
    ClearErrors
    Delete "$INSTDIR\bex.exe.old"
    Delete "$INSTDIR\bex.exe.old?"
    Delete "$INSTDIR\bex-update.exe"
    Delete "$INSTDIR\bex.exe.updating"
    ${If} ${Errors}
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bex is open. Close all its windows, then try again." /SD IDCANCEL IDRETRY running
      Abort "Bex was not uninstalled."
    ${EndIf}
    ; Only bex.exe knows what was there before, so it goes last. If Windows still named it afterwards, no program could open
    ; a folder any more.
    StrCpy $0 ""
    ExecWait '"$INSTDIR\bex.exe" --restore-windows' $0
    ${If} $0 != 0
      MessageBox MB_OK|MB_ICONSTOP "Bex stays installed: Win+E and folders could not be given back to what opened them before. This may be locked by your company." /SD IDOK
      Abort "Bex was not uninstalled."
    ${EndIf}
  ${Else}
    !insertmacro SwitchedOn "${WIN_E_KEY}" $1
    !insertmacro SwitchedOn "${FOLDERS_KEY}" $2
    ${If} $1 == "$INSTDIR\bex.exe"
    ${OrIf} $2 == "$INSTDIR\bex.exe"
      MessageBox MB_OK|MB_ICONSTOP "bex.exe is missing, and Windows still opens it. Install Bex again, then uninstall it." /SD IDOK
      Abort "Bex was not uninstalled."
    ${EndIf}
  ${EndIf}

  gone:
  ClearErrors
  Delete "$INSTDIR\bex.exe"
  ${If} ${Errors}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bex is open. Close all its windows, then try again." /SD IDCANCEL IDRETRY gone
    Abort "Bex was not uninstalled."
  ${EndIf}
  Delete "$INSTDIR\bex.exe.new"
  Delete "$INSTDIR\Third-party notices.txt"
  Delete "$INSTDIR\Installer notices.txt"
  Delete "$SMPROGRAMS\Bex.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  ${If} $EXEDIR == $INSTDIR
    ; With _?= this very program runs there and can't delete itself. Started once more without it, it runs in a copy.
    Exec '"$INSTDIR\uninstall.exe" /S'
  ${Else}
    StrCpy $1 0
    ${Do}
      Delete "$INSTDIR\uninstall.exe"
      ${If} ${FileExists} "$INSTDIR\uninstall.exe"
        Sleep 200
      ${EndIf}
      IntOp $1 $1 + 1
    ${LoopUntil} $1 = 25
    RMDir "$INSTDIR"
  ${EndIf}
SectionEnd
