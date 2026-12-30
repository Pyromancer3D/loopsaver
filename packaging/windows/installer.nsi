; Per-user installer: no administrator rights, nothing outside the user's profile.
; makensis -DEXE=path\loopsaver.exe -DOUT=setup.exe -DVERSION=0.3.0 installer.nsi
Unicode true
!include MUI2.nsh
!include x64.nsh
!include WinVer.nsh

Name "Loopsaver"
OutFile "${OUT}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Loopsaver"
SetCompressor /SOLID lzma
BrandingText "Loopsaver ${VERSION}"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Loopsaver"
!define MUI_ICON "loopsaver.ico"
!define MUI_UNICON "loopsaver.ico"

VIProductVersion "0.3.0.10"
VIAddVersionKey "ProductName" "Loopsaver"
VIAddVersionKey "FileDescription" "Loopsaver installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GNU GPL version 3"

!define MUI_WELCOMEPAGE_TEXT "Loopsaver loops a video or GIF silently on every display.$\r$\n$\r$\nWhile it plays, the keyboard and mouse are blocked. ESC locks the PC, so make sure you know your Windows password or PIN.$\r$\n$\r$\nThis installs for your account only and doesn't need administrator rights."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\loopsaver.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open Loopsaver"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; A program that is running can't be replaced, so ask for it to be closed.
!macro CloseFirst un
Function ${un}CloseFirst
  again:
  IfFileExists "$INSTDIR\loopsaver.exe" 0 done
  ClearErrors
  Delete "$INSTDIR\loopsaver.exe"
  IfErrors 0 done
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Loopsaver is still open. Close it, then choose Retry." /SD IDCANCEL IDRETRY again
  Abort "Loopsaver is still open."
  done:
FunctionEnd
!macroend
!insertmacro CloseFirst ""
!insertmacro CloseFirst "un."

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "Loopsaver needs 64-bit Windows 10 or 11." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Section "Loopsaver" SecMain
  SectionIn RO
  Call CloseFirst
  SetOutPath "$INSTDIR"
  File "/oname=loopsaver.exe" "${EXE}"
  File "/oname=README.md" "..\..\README.md"
  File "/oname=CHANGELOG.md" "..\..\CHANGELOG.md"
  File "/oname=LICENSE.txt" "..\..\LICENSE"
  SetOutPath "$INSTDIR\licences"
  File "..\licences\*.txt"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateDirectory "$SMPROGRAMS\Loopsaver"
  CreateShortcut "$SMPROGRAMS\Loopsaver\Loopsaver.lnk" "$INSTDIR\loopsaver.exe"
  CreateShortcut "$SMPROGRAMS\Loopsaver\Loopsaver - start playing.lnk" "$INSTDIR\loopsaver.exe" "--start"
  WriteRegStr HKCU "${KEY}" "DisplayName" "Loopsaver"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\loopsaver.exe"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
  SectionGetSize ${SecMain} $0
  WriteRegDWORD HKCU "${KEY}" "EstimatedSize" $0
SectionEnd

Section /o "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\Loopsaver.lnk" "$INSTDIR\loopsaver.exe"
SectionEnd

Section "Uninstall"
  Call un.CloseFirst
  Delete "$SMPROGRAMS\Loopsaver\Loopsaver.lnk"
  Delete "$SMPROGRAMS\Loopsaver\Loopsaver - start playing.lnk"
  RMDir "$SMPROGRAMS\Loopsaver"
  Delete "$DESKTOP\Loopsaver.lnk"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\CHANGELOG.md"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\licences\*.txt"
  RMDir "$INSTDIR\licences"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${KEY}"
  MessageBox MB_YESNO|MB_ICONQUESTION "Remove your Loopsaver settings too?" /SD IDNO IDNO keep
  Delete "$APPDATA\Loopsaver\config.json"
  RMDir "$APPDATA\Loopsaver"
  keep:
SectionEnd
