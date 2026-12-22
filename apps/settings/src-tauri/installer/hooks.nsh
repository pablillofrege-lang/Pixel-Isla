; pixel-isla.exe is a bundled sidecar, not the Tauri main binary, so the
; installer stops it itself. Adapted from Muelle's installer (MIT).

; Quits Pixel Isla, gives the Windows taskbar back and waits for every
; pixel-isla.exe (app, watchdog and workers) to exit, so its file can be replaced.
!macro PIXEL_ISLA_STOP
  ${If} ${FileExists} "$INSTDIR\pixel-isla.exe"
    ExecWait '"$INSTDIR\pixel-isla.exe" --restore'
    StrCpy $R8 0
    ${Do}
      nsis_tauri_utils::FindProcessCurrentUser "pixel-isla.exe"
      Pop $R9
      ${If} $R9 <> 0
        ${Break}
      ${EndIf}
      ${If} $R8 >= 50
        ; Still running after 5 s: force it, then restore the taskbar the
        ; killed watchdog can no longer restore.
        nsis_tauri_utils::KillProcessCurrentUser "pixel-isla.exe"
        Pop $R9
        Sleep 300
        ExecWait '"$INSTDIR\pixel-isla.exe" --restore'
        ${Break}
      ${EndIf}
      Sleep 100
      IntOp $R8 $R8 + 1
    ${Loop}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro PIXEL_ISLA_STOP
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro PIXEL_ISLA_STOP
  ; Removes the logon task, which would otherwise point at a deleted file.
  ; A newer installer runs this uninstaller in place, so $EXEDIR is $INSTDIR;
  ; the user is updating then, and keeps the choice made in Settings. A real
  ; uninstall runs from a temporary copy.
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
  ${AndIf} ${FileExists} "$INSTDIR\pixel-isla.exe"
    ExecWait '"$INSTDIR\pixel-isla.exe" --autostart off'
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
    SetShellVarContext current
    DeleteRegKey HKCU "Software\PixelIsla"
    ; Settings and web sessions go only if the user ticks the box.
    ${If} $DeleteAppDataCheckboxState = 1
      RmDir /r "$APPDATA\PixelIsla"
      RmDir /r "$LOCALAPPDATA\PixelIsla"
    ${EndIf}
  ${EndIf}
!macroend
