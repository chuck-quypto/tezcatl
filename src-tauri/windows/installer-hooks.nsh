; Coding agents keep `tezcatl-cli.exe mcp` running, which locks the file. Windows lets a running
; program be renamed, so move it aside before copying the new one; agents keep the old server until
; their sessions restart, and a later install or the uninstaller removes copies no longer in use.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\tezcatl-cli.replaced-*.exe"
  ${If} ${FileExists} "$INSTDIR\tezcatl-cli.exe"
    System::Call 'kernel32::GetTickCount() i .r0'
    Rename "$INSTDIR\tezcatl-cli.exe" "$INSTDIR\tezcatl-cli.replaced-$0.exe"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\tezcatl-cli.replaced-*.exe"
!macroend
