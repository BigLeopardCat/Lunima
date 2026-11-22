; Branded interactive pages. Silent and passive installs keep Tauri's native lifecycle.
!macro SetupColor control light dark
  ${If} $SetupDark = 1
    SetCtlColors ${control} ${dark} 0x252527
  ${Else}
    SetCtlColors ${control} ${light} 0xFAF9FB
  ${EndIf}
!macroend

; Dialog units follow the same DPI and font metrics as the start and finish pages.
!macro SetupMove control x y width height
  System::Call '*(i ${x}, i ${y}, i ${width}, i ${height}) p .r0'
  System::Call 'user32::MapDialogRect(p $HWNDPARENT, p r0)'
  System::Call '*$0(i .r1, i .r2, i .r3, i .r4)'
  System::Free $0
  System::Call 'user32::SetWindowPos(p ${control}, p 0, i r1, i r2, i r3, i r4, i 16)'
!macroend

; The other wizard pages use the same buttons and change their labels.
!macro RestoreSetupButton button
  SendMessage ${button} ${BM_SETIMAGE} ${IMAGE_BITMAP} 0 $0
  ${If} $0 != 0
    System::Call 'gdi32::DeleteObject(p r0)'
    System::Call 'user32::GetWindowLongW(p ${button}, i -16) i .r1'
    IntOp $1 $1 & 0xFFFF7F7F ; clear BS_FLAT and BS_BITMAP
    System::Call 'user32::SetWindowLongW(p ${button}, i -16, i r1)'
  ${EndIf}
!macroend

!macro LUNIMA_SETUP_FUNCTIONS
Var SetupPage
Var SetupDark
Var SetupTitleFont
Var SetupBodyFont
Var SetupSmallFont
Var SetupIcon
Var SetupTitle
Var SetupMeta
Var SetupPath

Function SetupTheme
  StrCpy $SetupDark 0
  ClearErrors
  ReadRegDWORD $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme"
  ${IfNot} ${Errors}
  ${AndIf} $0 == 0
    StrCpy $SetupDark 1
    System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 20, *i 1, i 4)'
    System::Call 'uxtheme::SetWindowTheme(p $mui.Button.Next, w "DarkMode_Explorer", p 0)'
    System::Call 'uxtheme::SetWindowTheme(p $mui.Button.Cancel, w "DarkMode_Explorer", p 0)'
  ${EndIf}
  CreateFont $SetupTitleFont "Microsoft YaHei UI" 19 600
  CreateFont $SetupBodyFont "Microsoft YaHei UI" 10 400
  CreateFont $SetupSmallFont "Microsoft YaHei UI" 9 400
  System::Call 'shell32::ExtractIconExW(w "$EXEPATH", i 0, *p .r0, p 0, i 1)'
  StrCpy $SetupIcon $0
  !insertmacro SetupColor $HWNDPARENT 0x242429 0xF3F2F4
FunctionEnd

; Draw the surface at the control's actual DPI. The native Button still handles
; mouse, focus, default actions, keyboard navigation and its accessible name.
; $0 is the button handle, $1 and $2 are the background and text COLORREFs.
Function SetupButtonFace
  System::Call '*(i, i, i, i) p .r3'
  System::Call 'user32::GetClientRect(p r0, p r3)'
  System::Call '*$3(i, i, i .r4, i .r5)'
  System::Call 'user32::GetDC(p r0) p .r6'
  System::Call 'gdi32::CreateCompatibleDC(p r6) p .r7'
  System::Call 'gdi32::CreateCompatibleBitmap(p r6, i r4, i r5) p .r8'
  System::Call 'user32::ReleaseDC(p r0, p r6)'
  System::Call 'gdi32::SelectObject(p r7, p r8) p .r6'
  StrCpy $4 0xFBF9FA
  ${IfThen} $SetupDark = 1 ${|} StrCpy $4 0x272525 ${|}
  System::Call 'gdi32::CreateSolidBrush(i r4) p .r4'
  System::Call 'user32::FillRect(p r7, p r3, p r4)'
  System::Call 'gdi32::DeleteObject(p r4)'
  System::Call 'gdi32::CreateSolidBrush(i r1) p .r1'
  System::Call 'gdi32::SelectObject(p r7, p r1) p .R0'
  System::Call 'gdi32::GetStockObject(i 8) p .r4' ; NULL_PEN
  System::Call 'gdi32::SelectObject(p r7, p r4)'
  System::Call '*$3(i, i, i .r4, i .r5)'
  IntOp $9 $5 / 2
  System::Call 'gdi32::RoundRect(p r7, i 0, i 0, i r4, i r5, i r9, i r9)'
  System::Call 'gdi32::SelectObject(p r7, p R0)'
  System::Call 'gdi32::DeleteObject(p r1)'
  System::Call 'gdi32::SelectObject(p r7, p $SetupBodyFont)'
  System::Call 'gdi32::SetBkMode(p r7, i 1)'
  System::Call 'gdi32::SetTextColor(p r7, i r2)'
  ${NSD_GetText} $0 $9
  System::Call 'user32::DrawTextW(p r7, w r9, i -1, p r3, i 0x825)'
  System::Call 'gdi32::SelectObject(p r7, p r6)'
  System::Call 'gdi32::DeleteDC(p r7)'
  System::Free $3
  System::Call 'user32::GetWindowLongW(p r0, i -16) i .r3'
  IntOp $3 $3 | ${BS_BITMAP}
  IntOp $3 $3 | ${BS_FLAT}
  System::Call 'user32::SetWindowLongW(p r0, i -16, i r3)'
  SendMessage $0 ${BM_SETIMAGE} ${IMAGE_BITMAP} $8
FunctionEnd

Function SetupReleaseButtons
  !insertmacro RestoreSetupButton $mui.Button.Next
  !insertmacro RestoreSetupButton $mui.Button.Cancel
FunctionEnd

; Keep real dialog buttons for keyboard navigation and screen readers.
Function SetupFooter
  System::Call 'user32::GetClientRect(p $HWNDPARENT, @r0)'
  System::Call '*$0(i, i, i .r1, i .r2)'
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT) i .r3'
  ${IfThen} $3 == 0 ${|} StrCpy $3 96 ${|}
  System::Call 'kernel32::MulDiv(i 94, i r3, i 96) i .r4'
  System::Call 'kernel32::MulDiv(i 30, i r3, i 96) i .r5'
  System::Call 'kernel32::MulDiv(i 14, i r3, i 96) i .r6'
  IntOp $1 $1 - $6
  IntOp $1 $1 - $4
  IntOp $2 $2 - $6
  IntOp $2 $2 - $5
  System::Call 'user32::SetWindowPos(p $mui.Button.Next, p 0, i r1, i r2, i r4, i r5, i 16)'
  IntOp $1 $1 - $6
  IntOp $1 $1 - $4
  System::Call 'user32::SetWindowPos(p $mui.Button.Cancel, p 0, i r1, i r2, i r4, i r5, i 16)'
  SendMessage $mui.Button.Next ${WM_SETFONT} $SetupBodyFont 1
  SendMessage $mui.Button.Cancel ${WM_SETFONT} $SetupBodyFont 1
  ${NSD_SetText} $mui.Button.Cancel "取消"
  IntOp $4 $4 + 1
  IntOp $5 $5 + 1
  System::Call 'gdi32::CreateRoundRectRgn(i 0, i 0, i r4, i r5, i r6, i r6) p .r0'
  System::Call 'user32::SetWindowRgn(p $mui.Button.Next, p r0, i 1)'
  System::Call 'gdi32::CreateRoundRectRgn(i 0, i 0, i r4, i r5, i r6, i r6) p .r0'
  System::Call 'user32::SetWindowRgn(p $mui.Button.Cancel, p r0, i 1)'
  StrCpy $0 $mui.Button.Next
  StrCpy $1 0x322A2D
  StrCpy $2 0xFFFFFF
  ${If} $SetupDark = 1
    StrCpy $1 0xF2EFF1
    StrCpy $2 0x242024
  ${EndIf}
  Call SetupButtonFace
  StrCpy $0 $mui.Button.Cancel
  StrCpy $1 0xEEEBED
  StrCpy $2 0x332F33
  ${If} $SetupDark = 1
    StrCpy $1 0x403D3F
    StrCpy $2 0xE8E4E7
  ${EndIf}
  Call SetupButtonFace
FunctionEnd

Function SetupHeader
  !insertmacro SetupColor $SetupPage 0x242429 0xF3F2F4
  ShowWindow $mui.Line.FullWindow ${SW_HIDE}
  ShowWindow $mui.Branding.Text ${SW_HIDE}
  ShowWindow $mui.Branding.Background ${SW_HIDE}
  ShowWindow $mui.Button.Back ${SW_HIDE}
  ${NSD_CreateIcon} 20u 19u 27u 27u ""
  Pop $0
  SendMessage $0 ${STM_SETIMAGE} ${IMAGE_ICON} $SetupIcon
  !insertmacro SetupColor $0 0x242429 0xF3F2F4
  ${NSD_CreateLabel} 20u 52u 272u 29u "$SetupTitle"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $SetupTitleFont 1
  !insertmacro SetupColor $0 0x242429 0xF3F2F4
  ${NSD_CreateLabel} 21u 87u 270u 17u "$SetupMeta"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $SetupBodyFont 1
  !insertmacro SetupColor $0 0x625F69 0xBBB8C0
  Call SetupFooter
FunctionEnd

Function SetupIntro
  StrCpy $SetupPage $mui.WelcomePage
  ShowWindow $mui.WelcomePage.Image ${SW_HIDE}
  ShowWindow $mui.WelcomePage.Title ${SW_HIDE}
  ShowWindow $mui.WelcomePage.Text ${SW_HIDE}
  StrCpy $SetupTitle "安装 Lunima"
  StrCpy $SetupMeta "${VERSION}  ·  Windows ${ARCH}"
  ${NSD_SetText} $mui.Button.Next "安装"
  ${If} $UpgradeInPlace = 1
    StrCpy $SetupTitle "更新 Lunima"
    StrCpy $SetupMeta "$PreviousVersion  →  ${VERSION}"
    ${NSD_SetText} $mui.Button.Next "更新"
    ${If} $PreviousVersion == "${VERSION}"
      StrCpy $SetupTitle "修复 Lunima"
      StrCpy $SetupMeta "${VERSION}  ·  保留已有对话和设置"
      ${NSD_SetText} $mui.Button.Next "修复"
    ${EndIf}
  ${EndIf}
  Call SetupHeader
  ${NSD_CreateLabel} 21u 124u 200u 15u "安装位置"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $SetupSmallFont 1
  !insertmacro SetupColor $0 0x625F69 0xBBB8C0
  ${NSD_CreateLabel} 21u 144u 274u 30u "$INSTDIR"
  Pop $SetupPath
  System::Call 'user32::GetWindowLongW(p $SetupPath, i -16) i .r0'
  IntOp $0 $0 | 0x8000 ; SS_PATHELLIPSIS
  System::Call 'user32::SetWindowLongW(p $SetupPath, i -16, i r0)'
  SendMessage $SetupPath ${WM_SETFONT} $SetupBodyFont 1
  !insertmacro SetupColor $SetupPath 0x242429 0xF3F2F4
  ${If} $UpgradeInPlace != 1
    ${NSD_CreateLink} 246u 123u 48u 16u "更改位置"
    Pop $0
    SendMessage $0 ${WM_SETFONT} $SetupSmallFont 1
    !insertmacro SetupColor $0 0x242429 0xF3F2F4
    ${NSD_OnClick} $0 SetupBrowse
  ${EndIf}
FunctionEnd

Function SetupBrowse
  Pop $0
  nsDialogs::SelectFolderDialog "选择 Lunima 的安装目录" "$INSTDIR"
  Pop $0
  ${If} $0 == "error"
    Return
  ${EndIf}
  System::Call 'shlwapi::PathIsRootW(w r0) i .r1'
  ${If} $1 != 0
    MessageBox MB_ICONINFORMATION "请选择驱动器下的应用目录。"
    Return
  ${EndIf}
  StrCpy $INSTDIR $0
  ${NSD_SetText} $SetupPath "$INSTDIR"
FunctionEnd

Function SetupProgress
  !insertmacro SetupColor $mui.Header.Text 0x242429 0xF3F2F4
  !insertmacro SetupColor $mui.Header.Image 0x242429 0xF3F2F4
  !insertmacro SetupColor $mui.Header.SubText 0x625F69 0xBBB8C0
  !insertmacro SetupColor $mui.InstFilesPage 0x242429 0xF3F2F4
  !insertmacro SetupColor $mui.InstFilesPage.Text 0x625F69 0xBBB8C0
  ShowWindow $mui.Header.Background ${SW_HIDE}
  ShowWindow $mui.Line.Standard ${SW_HIDE}
  ShowWindow $mui.Line.FullWindow ${SW_HIDE}
  ShowWindow $mui.Branding.Text ${SW_HIDE}
  ShowWindow $mui.Branding.Background ${SW_HIDE}
  ShowWindow $mui.Button.Back ${SW_HIDE}
  ShowWindow $mui.Button.Next ${SW_HIDE}
  GetDlgItem $0 $HWNDPARENT 1036 ; separator below the standard wizard header
  ShowWindow $0 ${SW_HIDE}
  SendMessage $mui.Header.Text ${WM_SETFONT} $SetupTitleFont 1
  SendMessage $mui.Header.SubText ${WM_SETFONT} $SetupBodyFont 1
  SendMessage $mui.InstFilesPage.Text ${WM_SETFONT} $SetupSmallFont 1
  ${NSD_SetText} $mui.Header.Text "正在安装 Lunima"
  ${If} $UpgradeInPlace = 1
    ${NSD_SetText} $mui.Header.Text "正在更新 Lunima"
    ${If} $PreviousVersion == "${VERSION}"
      ${NSD_SetText} $mui.Header.Text "正在修复 Lunima"
    ${EndIf}
  ${EndIf}
  !insertmacro SetupMove $mui.Header.Image 20 19 19 20
  SendMessage $mui.Header.Image ${STM_SETIMAGE} ${IMAGE_ICON} $SetupIcon
  !insertmacro SetupMove $mui.Header.Text 20 52 272 29
  !insertmacro SetupMove $mui.Header.SubText 21 87 270 17
  !insertmacro SetupMove $mui.InstFilesPage 21 124 276 60
  !insertmacro SetupMove $mui.InstFilesPage.ProgressBar 0 0 274 4
  !insertmacro SetupMove $mui.InstFilesPage.Text 0 8 274 16
  !insertmacro SetupMove $mui.InstFilesPage.ShowLogButton 0 29 58 17
  !insertmacro SetupMove $mui.InstFilesPage.Log 0 29 274 31
  !insertmacro SetupMove $mui.Button.Cancel 263 193 59 20
  ${NSD_SetText} $mui.InstFilesPage.ShowLogButton "查看详情"
  ${NSD_SetText} $mui.Button.Cancel "取消"
  System::Call 'uxtheme::SetWindowTheme(p $mui.InstFilesPage.ProgressBar, w "", w "")'
  ${If} $SetupDark = 1
    SendMessage $mui.InstFilesPage.ProgressBar 0x2001 0 0x464244 ; PBM_SETBKCOLOR
    SendMessage $mui.InstFilesPage.ProgressBar 0x409 0 0xE1D8DF ; PBM_SETBARCOLOR
    System::Call 'uxtheme::SetWindowTheme(p $mui.InstFilesPage.Log, w "DarkMode_Explorer", p 0)'
    SendMessage $mui.InstFilesPage.Log 0x1001 0 0x272525 ; LVM_SETBKCOLOR
    SendMessage $mui.InstFilesPage.Log 0x1026 0 0x272525 ; LVM_SETTEXTBKCOLOR
    SendMessage $mui.InstFilesPage.Log 0x1024 0 0xF4F2F3 ; LVM_SETTEXTCOLOR
    StrCpy $1 0x272525
    StrCpy $2 0xE8E4E7
  ${Else}
    SendMessage $mui.InstFilesPage.ProgressBar 0x2001 0 0xE8E5E8
    SendMessage $mui.InstFilesPage.ProgressBar 0x409 0 0x5B4E59
    StrCpy $1 0xFBF9FA
    StrCpy $2 0x332F33
  ${EndIf}
  StrCpy $0 $mui.InstFilesPage.ShowLogButton
  Call SetupButtonFace
FunctionEnd

Function SetupProgressEnd
  !insertmacro RestoreSetupButton $mui.InstFilesPage.ShowLogButton
  ShowWindow $mui.Button.Next ${SW_SHOW}
FunctionEnd

Function SetupFinish
  StrCpy $SetupPage $mui.FinishPage
  ShowWindow $mui.FinishPage.Image ${SW_HIDE}
  ShowWindow $mui.FinishPage.Title ${SW_HIDE}
  ShowWindow $mui.FinishPage.Text ${SW_HIDE}
  ShowWindow $mui.FinishPage.Run ${SW_HIDE}
  ShowWindow $mui.FinishPage.ShowReadme ${SW_HIDE}
  StrCpy $SetupTitle "Lunima 已安装"
  StrCpy $SetupMeta "${VERSION}  ·  Windows ${ARCH}"
  ${If} $UpgradeInPlace = 1
    StrCpy $SetupTitle "Lunima 已更新"
    StrCpy $SetupMeta "打开后可继续原来的对话。"
    ${If} $PreviousVersion == "${VERSION}"
      StrCpy $SetupTitle "Lunima 已修复"
    ${EndIf}
  ${EndIf}
  ${NSD_SetText} $mui.Button.Next "完成"
  Call SetupHeader
  ShowWindow $mui.Button.Cancel ${SW_HIDE}
  ${NSD_GetState} $mui.FinishPage.Run $1
  ${NSD_CreateCheckbox} 21u 124u 260u 17u "打开 Lunima"
  Pop $mui.FinishPage.Run
  System::Call 'uxtheme::SetWindowTheme(p $mui.FinishPage.Run, w "", w "")'
  SendMessage $mui.FinishPage.Run ${WM_SETFONT} $SetupBodyFont 1
  ${NSD_SetState} $mui.FinishPage.Run $1
  !insertmacro SetupColor $mui.FinishPage.Run 0x242429 0xF3F2F4
  ${If} $UpgradeInPlace != 1
  ${AndIf} $NoShortcutMode != 1
    ${NSD_GetState} $mui.FinishPage.ShowReadme $1
    ${NSD_CreateCheckbox} 21u 148u 260u 17u "创建桌面快捷方式"
    Pop $mui.FinishPage.ShowReadme
    System::Call 'uxtheme::SetWindowTheme(p $mui.FinishPage.ShowReadme, w "", w "")'
    SendMessage $mui.FinishPage.ShowReadme ${WM_SETFONT} $SetupBodyFont 1
    ${NSD_SetState} $mui.FinishPage.ShowReadme $1
    !insertmacro SetupColor $mui.FinishPage.ShowReadme 0x242429 0xF3F2F4
  ${Else}
    ${NSD_Uncheck} $mui.FinishPage.ShowReadme
  ${EndIf}
FunctionEnd
!macroend
