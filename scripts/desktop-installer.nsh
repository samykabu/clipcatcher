; Keep the hook's source directory when these macros expand inside Tauri's script.
; The CLIPPERFEED_ names and the staging folder are build-time names nobody sees.
!define CLIPPERFEED_SCRIPTS "${__FILEDIR__}"
!define CLIPPERFEED_STAGE "${CLIPPERFEED_SCRIPTS}\..\target\clipperfeed-installer"
!define CLIPPERFEED_POWERSHELL "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"

; The product was called ClipperFeed up to 0.2.1. Tauri's template takes the install folder, the
; Installed apps entry and the shortcut names from the product name, so without the steps below the
; renamed app would be installed beside the earlier one.
!define EARLIER_NAME "ClipperFeed"
!define EARLIER_UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${EARLIER_NAME}"
!define EARLIER_MANUKEY "Software\clipperfeed"
!define EARLIER_MAINBINARY "clipperfeed-desktop.exe"
!define EARLIER_PROCESS "clipperfeed-desktop"

; Folder of the earlier install, empty if there is none.
Var EarlierDir
; 1 if the earlier install had a desktop shortcut.
Var EarlierDesktopShortcut

; Closes a running copy of the earlier program. It asks the same way an update does (Tauri's
; CheckIfAppIsRunning: Restart Manager, with a question unless the installer runs silent or passive).
; Unlike that macro it does not give up when Restart Manager fails to close the app, which happens
; now and then: it then ends the processes of exactly this program file. If the program still cannot
; be removed, REMOVE_EARLIER_INSTALL stops with a message.
!macro CLOSE_EARLIER_APP
  nsis_tauri_utils::StrReplace "$(appRunningOkKill)" "{{product_name}}" "${EARLIER_NAME}"
  Pop $AppRunningPrompt
  nsis_tauri_utils::StrReplace "$(appRunning)" "{{product_name}}" "${EARLIER_NAME}"
  Pop $AppRunningMessage
  !insertmacro RestartManager_StartSession $RestartManagerSession
  ${If} $RestartManagerSession != ""
    !insertmacro RestartManager_RegisterFile $RestartManagerSession "$EarlierDir\${EARLIER_MAINBINARY}"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(p $RestartManagerSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ${If} $0 = ${ERROR_MORE_DATA}
        IfSilent earlier_close 0
        ${IfThen} $PassiveMode != 1 ${|} MessageBox MB_OKCANCEL $AppRunningPrompt IDOK earlier_close IDCANCEL earlier_cancel ${|}
        earlier_close:
          System::Call 'RSTRTMGR::RmShutdown(p $RestartManagerSession, i ${RmForceShutdown}, p 0) i .r0'
          ${If} $0 <> 0
            DetailPrint "Restart Manager could not close ${EARLIER_NAME} ($0)"
            nsExec::ExecToLog `"${CLIPPERFEED_POWERSHELL}" -NoProfile -NonInteractive -Command "Get-Process -Name '${EARLIER_PROCESS}' -ErrorAction SilentlyContinue | Where-Object { $$_.Path -eq '$EarlierDir\${EARLIER_MAINBINARY}' } | Stop-Process -Force; Start-Sleep -Milliseconds 1500"`
            Pop $0
          ${EndIf}
          Goto earlier_closed
        earlier_cancel:
          !insertmacro RestartManager_EndSession $RestartManagerSession
          Abort $AppRunningMessage
        earlier_closed:
      ${EndIf}
    ${EndIf}
    !insertmacro RestartManager_EndSession $RestartManagerSession
  ${EndIf}
!macroend

; Leave the earlier files and all launch paths intact until postinstall succeeds.
!macro NSIS_HOOK_PREINSTALL
  ; Tauri defines MAINBINARYSRCPATH after including this file, before expanding the hook.
  !system 'pwsh.exe -NoProfile -File "${CLIPPERFEED_SCRIPTS}\ci\check-imports.ps1" -Arch "${ARCH}" -Desktop "${MAINBINARYSRCPATH}"' = 0
  ${If} ${FileExists} "$INSTDIR\clipperfeed-native-host.exe"
    !insertmacro CheckIfAppIsRunning "$INSTDIR\clipperfeed-native-host.exe" "${PRODUCTNAME} browser host"
  ${EndIf}
  StrCpy $EarlierDir ""
  StrCpy $EarlierDesktopShortcut 0
  ReadRegStr $EarlierDir HKCU "${EARLIER_UNINSTKEY}" "UninstallString"
  ${If} $EarlierDir != ""
    ; "C:\...\uninstall.exe", with or without the quotes
    StrCpy $0 $EarlierDir 1
    ${If} $0 == '"'
      StrCpy $EarlierDir $EarlierDir -1 1
    ${EndIf}
    ${GetParent} $EarlierDir $EarlierDir
  ${EndIf}

  ${If} $EarlierDir != ""
    GetFullPathName $0 "$EarlierDir"
    GetFullPathName $1 "$INSTDIR"
    ${If} $0 == $1
      IfSilent +2
      MessageBox MB_ICONSTOP "Choose a different folder so the earlier ${EARLIER_NAME} install stays usable during setup."
      SetErrorLevel 1
      Abort
    ${EndIf}
    DetailPrint "Replacing the earlier ${EARLIER_NAME} install in $EarlierDir"
    ${If} ${FileExists} "$DESKTOP\${EARLIER_NAME}.lnk"
      StrCpy $EarlierDesktopShortcut 1
    ${EndIf}

    !insertmacro CLOSE_EARLIER_APP
  ${EndIf}
!macroend

!macro REMOVE_EARLIER_INSTALL
  ${If} $EarlierDir != ""
    ; The old uninstaller can unregister the shared browser host. Remove only known files.
    ${If} $EarlierDir != $INSTDIR
      Delete "$EarlierDir\${EARLIER_MAINBINARY}"
      Delete /REBOOTOK "$EarlierDir\clipperfeed-native-host.exe"
      Delete "$EarlierDir\extension-ids.json"
      Delete "$EarlierDir\THIRD-PARTY-NOTICES.txt"
      Delete "$EarlierDir\register-host.ps1"
      Delete "$EarlierDir\unregister-host.ps1"
      Delete "$EarlierDir\uninstall.exe"
      Delete "$EarlierDir\plugins\clip-to-pdf\bundle.sha256"
      Delete "$EarlierDir\plugins\clip-to-pdf\clip_to_pdf.wasm"
      Delete "$EarlierDir\plugins\clip-to-pdf\manifest.json"
      RMDir "$EarlierDir\plugins\clip-to-pdf"
      RMDir "$EarlierDir\plugins"
      RMDir /REBOOTOK "$EarlierDir"
      ${If} ${FileExists} "$EarlierDir\${EARLIER_MAINBINARY}"
        IfSilent +2
        MessageBox MB_ICONSTOP "The earlier ${EARLIER_NAME} install could not be removed. Close ${EARLIER_NAME}, then run this installer again."
        SetErrorLevel 1
        Abort "The earlier ${EARLIER_NAME} install could not be removed."
      ${EndIf}
    ${EndIf}

    !insertmacro IsShortcutTarget "$SMPROGRAMS\${EARLIER_NAME}.lnk" "$EarlierDir\${EARLIER_MAINBINARY}"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${EARLIER_NAME}.lnk"
      Delete "$SMPROGRAMS\${EARLIER_NAME}.lnk"
    ${EndIf}
    !insertmacro IsShortcutTarget "$DESKTOP\${EARLIER_NAME}.lnk" "$EarlierDir\${EARLIER_MAINBINARY}"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$DESKTOP\${EARLIER_NAME}.lnk"
      Delete "$DESKTOP\${EARLIER_NAME}.lnk"
    ${EndIf}
    Delete "$SMPROGRAMS\${EARLIER_NAME} notices.lnk"
    DeleteRegKey HKCU "${EARLIER_UNINSTKEY}"
    ; Where the earlier installer remembered its folder and language.
    DeleteRegKey HKCU "${EARLIER_MANUKEY}\${EARLIER_NAME}"
    DeleteRegKey /ifempty HKCU "${EARLIER_MANUKEY}"

  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  SetOutPath "$INSTDIR"
  File "${CLIPPERFEED_STAGE}\${ARCH}\clipperfeed-native-host.exe"
  File "${CLIPPERFEED_STAGE}\${ARCH}\extension-ids.json"
  File "${CLIPPERFEED_STAGE}\${ARCH}\THIRD-PARTY-NOTICES.txt"
  CreateShortcut "$SMPROGRAMS\${PRODUCTNAME} notices.lnk" "$INSTDIR\THIRD-PARTY-NOTICES.txt"
  File "${CLIPPERFEED_SCRIPTS}\register-host.ps1"
  File "${CLIPPERFEED_SCRIPTS}\unregister-host.ps1"
  ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    SetErrorLevel 1
    Abort "The new application is missing."
  ${EndIf}
  StrCpy $0 ""
  ${If} $EarlierDir != ""
    InitPluginsDir
    File "/oname=$PLUGINSDIR\move-autostart.ps1" "${CLIPPERFEED_SCRIPTS}\move-autostart.ps1"
    StrCpy $0 ' -AutostartScript "$PLUGINSDIR\move-autostart.ps1" -OldName "${EARLIER_NAME}" -NewName "${PRODUCTNAME}" -AppPath "$INSTDIR\${MAINBINARYNAME}.exe"'
  ${EndIf}
  nsExec::ExecToLog '"${CLIPPERFEED_POWERSHELL}" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\register-host.ps1" -Browser Both -ExePath "$INSTDIR\clipperfeed-native-host.exe"$0'
  Pop $0
  ${If} $0 != 0
    ; register-host restores both browsers before returning. Code 2 means rollback failed.
    ${If} $0 == 2
      IfSilent +2
      MessageBox MB_ICONSTOP "Setup could not restore the previous browser host settings. The extension may need repair."
      SetErrorLevel 2
      Abort
    ${EndIf}
    IfSilent +2
    MessageBox MB_ICONSTOP "${PRODUCTNAME} could not register its browser host or move the autostart entry."
    SetErrorLevel 1
    Abort
  ${EndIf}

  ; Someone who came from ClipperFeed keeps a Start menu entry, and a desktop shortcut if they had
  ; one, also in the modes where the template makes none.
  ${If} $EarlierDir != ""
    ${IfNot} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    ${EndIf}
    ${If} $EarlierDesktopShortcut = 1
    ${AndIfNot} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
      CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
    !insertmacro REMOVE_EARLIER_INSTALL
  ${EndIf}

  ; A standard user's passive update can restart directly even when Explorer is unavailable.
  ; Leave elevated launches to Tauri's RunAsUser and never start a second copy on success.
  ${If} $UpdateMode = 1
  ${AndIf} $PassiveMode = 1
    ${GetOptions} $InstallerArgs "/R" $0
    ${IfNot} ${Errors}
      UserInfo::GetAccountType
      Pop $0
      ${If} $0 == "User"
        ${GetOptions} $InstallerArgs "/ARGS" $1
        ClearErrors
        Exec '"$INSTDIR\${MAINBINARYNAME}.exe" $1'
        ${IfNot} ${Errors}
          SetErrorLevel 0
          Quit
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  IfSilent +2
  MessageBox MB_OK|MB_ICONINFORMATION "Removing ${PRODUCTNAME} leaves your vaults and clips on this PC."
  nsExec::ExecToLog '"${CLIPPERFEED_POWERSHELL}" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\unregister-host.ps1" -Browser Both -ExePath "$INSTDIR\clipperfeed-native-host.exe"'
  Pop $0
  ${If} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "${PRODUCTNAME} could not remove its browser host registration."
    SetErrorLevel 1
    Abort
  ${EndIf}
  Delete /REBOOTOK "$INSTDIR\clipperfeed-native-host.exe"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.txt"
  Delete "$SMPROGRAMS\${PRODUCTNAME} notices.lnk"
  Delete "$INSTDIR\extension-ids.json"
  Delete "$INSTDIR\register-host.ps1"
  Delete "$INSTDIR\unregister-host.ps1"
!macroend
