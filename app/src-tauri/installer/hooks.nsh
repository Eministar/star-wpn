; Advertise "Open with" for this user without overriding file defaults.
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe" "FriendlyAppName" "STAR Weapon Manager"
  WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  !insertmacro StarOpenWith "ydr"
  !insertmacro StarOpenWith "ytd"
  !insertmacro StarOpenWith "zip"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro StarOpenWith EXT
  WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe\SupportedTypes" ".${EXT}" ""
  WriteRegStr HKCU "Software\Classes\.${EXT}\OpenWithProgids" "STAR.Weapon.${EXT}" ""
  WriteRegStr HKCU "Software\Classes\STAR.Weapon.${EXT}" "" "STAR Weapon Manager"
  WriteRegStr HKCU "Software\Classes\STAR.Weapon.${EXT}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe"
  !insertmacro StarRemoveOpenWith "ydr"
  !insertmacro StarRemoveOpenWith "ytd"
  !insertmacro StarRemoveOpenWith "zip"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro StarRemoveOpenWith EXT
  DeleteRegValue HKCU "Software\Classes\.${EXT}\OpenWithProgids" "STAR.Weapon.${EXT}"
  DeleteRegKey HKCU "Software\Classes\STAR.Weapon.${EXT}"
!macroend
