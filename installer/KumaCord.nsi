; KumaCord - instalador NSIS (per-user, sem administrador).
;
; Build (veja installer\release-assets.ps1, que passa os /D; rode o makensis
; a partir da RAIZ do repositorio, que os caminhos relativos daqui dependem disso):
;   makensis /DVERSION=1.2.0 /DINPUT_EXE=target/release/KumaCord.exe /DOUT_FILE=dist\KumaCord-1.2.0-setup.exe installer\KumaCord.nsi
;
; UI classica do NSIS (a MUI2 trava o makensis do Linux com ICOs modernos, e
; quase toda instalacao aqui e silenciosa: /S no fluxo do auto-update).
; Atualizacao silenciosa: setup.exe /S - instala e REABRE o app.
; Instalacao interativa: pasta + progresso + pergunta de abrir no fim.
;
; v1.9.3 - a troca do exe deixou de ser um "File" por cima do arquivo em uso.
; O payload e extraido como .new, o app e esperado/morto, o exe antigo e movido
; para .old e o novo assume o nome final com dois Rename (que o Windows aceita
; mesmo com a imagem antiga mapeada). O registro so e atualizado depois que o
; exe novo esta no lugar. Falha nao reabre a versao antiga como se tivesse dado
; certo: mostra o motivo e grava o log em install.log.
;
; OBS: os caminhos completos dos arquivos de entrada chegam PRONTOS via /D (o
; PowerShell do release-assets.ps1 monta cada um no separador nativo do OS) -
; nao se junta separador nenhum aqui, que o NSIS do Windows rejeita path
; misto (backslash + "/") no comando File.

Unicode true
ManifestDPIAware true

!ifndef VERSION
  !error "passe /DVERSION=<a.b.c>"
!endif
!ifndef INPUT_EXE
  !error "passe /DINPUT_EXE=<caminho absoluto do KumaCord.exe>"
!endif
!ifndef OUT_FILE
  !error "passe /DOUT_FILE=<caminho absoluto do setup.exe>"
!endif
!ifndef ICON_FILE
  !error "passe /DICON_FILE=<caminho absoluto do akumalabs-setup.ico>"
!endif
!ifndef LEIAME_FILE
  !error "passe /DLEIAME_FILE=<caminho absoluto do LEIA-ME.txt>"
!endif
!ifndef INTRO_PACK
  !error "passe /DINTRO_PACK=<caminho absoluto do intro.pack>"
!endif
!ifndef INTRO_MP3
  !error "passe /DINTRO_MP3=<caminho absoluto do intro.mp3>"
!endif

; The app is KumaCord; the community (and its server) kept the AkumaLabs name.
; APPNAME/INSTDIR_DEFAULT/LOGFILE podem ser trocados so para o teste local do
; proprio instalador (nao afetam o build de producao).
!ifndef APPNAME
  !define APPNAME "KumaCord"
!endif
!ifndef OLDAPP
  !define OLDAPP "AkumaLabs"
!endif
!ifndef INSTDIR_DEFAULT
  !define INSTDIR_DEFAULT "$LOCALAPPDATA\Programs\KumaCord"
!endif
!ifndef LOGDIR
  !define LOGDIR "$LOCALAPPDATA\KumaCord"
!endif
!ifndef LOGFILE
  !define LOGFILE "$LOCALAPPDATA\KumaCord\install.log"
!endif

!define APP_EXE "${APPNAME}.exe"
!define APP_EXE_NEW "${APPNAME}.exe.new"
!define APP_EXE_OLD "${APPNAME}.exe.old"
!define COMPANY "AkumaLabs"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}"

Name "${APPNAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "${INSTDIR_DEFAULT}"
; O /D da linha de comando (o updater passa a pasta atual do app) e o registro
; mandam; o padrao acima so vale quando nenhum dos dois existe.
!ifndef TEST_MODE
  InstallDirRegKey HKCU "Software\${APPNAME}" "InstallDir"
!endif
RequestExecutionLevel user
SetCompressor /SOLID lzma

Icon "${ICON_FILE}"
UninstallIcon "${ICON_FILE}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APPNAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "${COMPANY}"
VIAddVersionKey "FileDescription" "Instalador do ${APPNAME}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Uso privado AkumaLabs - todos os direitos reservados. Marca e logo AkumaLabs."

!include "LogicLib.nsh"
!include "FileFunc.nsh"

LoadLanguageFile "${NSISDIR}\Contrib\Language files\PortugueseBR.nlf"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Var InstallOk
Var RestartOk
Var FailReason
Var LogHandle

; Registradores usados pelas funcoes (contrato documentado em cada uma):
;   $R0 = caminho/origem ou nome da imagem
;   $R1 = destino ou numero de tentativas
;   $R2 = resultado (1 ok / 0 falhou)
;   $R5 = 1 rodando / 0 parado
;   $R6 = numero maximo de tentativas (Rename/Delete)
;   $0..$4 = rascunho (as funcoes salvam/restauram o que precisam)

!macro LogLine text
  ${If} $LogHandle != ""
    FileWrite $LogHandle "${text}$\r$\n"
  ${EndIf}
!macroend

; ---------------------------------------------------------------- log

Function KcLogStart
  CreateDirectory "${LOGDIR}"
  FileOpen $LogHandle "${LOGFILE}" a
  ${If} ${Errors}
    StrCpy $LogHandle ""
    Return
  ${EndIf}
  FileWrite $LogHandle "=== ${APPNAME} ${VERSION} ===$\r$\n"
FunctionEnd

; ---------------------------------------------------------------- checagens

; $R2 = 1 se da para escrever em $INSTDIR, 0 se nao.
Function KcCheckWritable
  ClearErrors
  FileOpen $0 "$INSTDIR\.kc-write-test" w
  ${If} ${Errors}
    StrCpy $R2 "0"
    Return
  ${EndIf}
  FileClose $0
  Delete "$INSTDIR\.kc-write-test"
  StrCpy $R2 "1"
FunctionEnd

; $R2 = 1 se ha espaco, 0 se nao.
Function KcCheckSpace
  ; 350 MB de folga. DriveSpace devolve MB num inteiro de 32 bits (cabe em
  ; qualquer disco realista) e funciona no alvo x86; Int64Cmp/Int64Op so
  ; existem no alvo amd64, e o setup e 32 bits para rodar em qualquer Windows.
  ${DriveSpace} "$INSTDIR" "/D=F /S=M" $0
  ${If} ${Errors}
  ${OrIf} $0 == ""
    ; Nao deu para consultar (unidade de rede exotica): nao bloqueia; o File
    ; avisa se faltar espaco de verdade.
    StrCpy $R2 "1"
    Return
  ${EndIf}
  IntCmpU $0 350 kc_space_ok kc_space_low kc_space_ok
  kc_space_low:
    StrCpy $R2 "0"
    Return
  kc_space_ok:
    StrCpy $R2 "1"
FunctionEnd

; ---------------------------------------------------------------- processo

; $R0 = nome da imagem (ex.: KumaCord.exe); $R5 = 1 se esta rodando.
Function KcIsRunning
  Push $0
  nsExec::Exec 'cmd /c tasklist /FI "IMAGENAME eq $R0" /FO CSV /NH | findstr /I /C:"$R0" >nul'
  Pop $0
  ${If} $0 == "0"
    StrCpy $R5 "1"
  ${Else}
    StrCpy $R5 "0"
  ${EndIf}
  Pop $0
FunctionEnd

; $R0 = imagem, $R1 = tentativas (250 ms cada); $R2 = 1 se saiu, 0 se continua.
Function KcWaitExit
  Push $0
  Push $3
  StrCpy $R2 "0"
  StrCpy $3 "0"
  ${Do}
    Call KcIsRunning
    ${If} $R5 == "0"
      StrCpy $R2 "1"
      ${ExitDo}
    ${EndIf}
    IntOp $3 $3 + 1
    ${If} $3 >= $R1
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $3
  Pop $0
FunctionEnd

; $R0 = imagem; mata a arvore e devolve o codigo do taskkill em $R5.
Function KcKill
  nsExec::Exec 'taskkill /IM $R0 /F /T'
  Pop $R5
  !insertmacro LogLine "taskkill $R0 -> $R5"
FunctionEnd

; ---------------------------------------------------------------- arquivos

; $R0 = caminho, $R1 = tentativas; $R2 = 1 sumiu, 0 continua.
Function KcDelete
  Push $0
  StrCpy $R2 "0"
  StrCpy $0 "0"
  ${Do}
    ClearErrors
    Delete "$R0"
    ${IfNot} ${Errors}
      StrCpy $R2 "1"
      ${ExitDo}
    ${EndIf}
    IntOp $0 $0 + 1
    ${If} $0 >= $R1
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $0
FunctionEnd

; $R0 = origem, $R1 = destino (NAO pode existir), $R6 = tentativas;
; $R2 = 1 ok, 0 falhou.
Function KcRename
  Push $0
  StrCpy $R2 "0"
  StrCpy $0 "0"
  ${Do}
    ClearErrors
    Rename "$R0" "$R1"
    ${IfNot} ${Errors}
      StrCpy $R2 "1"
      ${ExitDo}
    ${EndIf}
    IntOp $0 $0 + 1
    ${If} $0 >= $R6
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $0
FunctionEnd

; $R0 = origem (.new), $R1 = destino, $R6 = tentativas; $R2 = 1 ok, 0 falhou.
; Substitui arquivo que NAO esta em uso (intro, LEIA-ME, Uninstall): apaga o
; destino e renomeia o .new. Para o exe em uso ha um caminho separado (renomear
; o antigo para .old), porque apagar o exe antes seria perigoso.
; So usa comandos do proprio NSIS, cujo flag de erro e confiavel. O retorno do
; System::Call nao grava em $R4 nesta versao do NSIS - foi exatamente isso que
; mascarou a falha do lock e fazia o instalador "achar" que tinha trocado o exe.
Function KcReplaceFile
  Push $0
  StrCpy $R2 "0"
  StrCpy $0 "0"
  ${Do}
    ClearErrors
    Delete "$R1"
    ${IfNot} ${Errors}
      ClearErrors
      Rename "$R0" "$R1"
      ${IfNot} ${Errors}
        StrCpy $R2 "1"
        ${ExitDo}
      ${EndIf}
    ${EndIf}
    IntOp $0 $0 + 1
    ${If} $0 >= $R6
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $0
FunctionEnd

; ---------------------------------------------------------------- instalacao

Section "Instalar"
  StrCpy $InstallOk "0"
  StrCpy $RestartOk "1"
  StrCpy $FailReason ""
  StrCpy $LogHandle ""
  Call KcLogStart

  !insertmacro LogLine "inicio; INSTDIR=$INSTDIR"
  !insertmacro LogLine "setup=$EXEPATH"

  ${If} $INSTDIR == ""
    StrCpy $FailReason "a pasta de instalacao ficou vazia"
    Goto kc_fail
  ${EndIf}

  CreateDirectory "$INSTDIR"
  Call KcCheckWritable
  ${If} $R2 == "0"
    StrCpy $FailReason "sem permissao para gravar em $INSTDIR (pasta protegida ou bloqueio do antivirus)"
    Goto kc_fail
  ${EndIf}

  Call KcCheckSpace
  ${If} $R2 == "0"
    StrCpy $FailReason "pouco espaco em disco: menos de 350 MB livres; a atualizacao precisa de cerca de 350 MB"
    Goto kc_fail
  ${EndIf}

  ; ---------------------------------------------------------- layout antigo
  ; v1.2: the app was renamed. Remove the old install in place (the user data
  ; in %APPDATA% and %LOCALAPPDATA% is NOT touched) so no stale 1.1.9 binary,
  ; shortcut or "Apps & features" entry is left behind. Nunca toca na pasta
  ; atual do KumaCord, mesmo que a chave antiga aponte para ela.
  !ifndef TEST_MODE
  StrCpy $R0 "${OLDAPP}.exe"
  StrCpy $R1 "8"
  Call KcWaitExit
  ${If} $R2 == "0"
    Call KcKill
  ${EndIf}
  ReadRegStr $0 HKCU "Software\${OLDAPP}" "InstallDir"
  ${If} $0 != ""
  ${AndIf} $0 != "$INSTDIR"
    Delete "$0\${OLDAPP}.exe"
    Delete "$0\Uninstall.exe"
    Delete "$0\LEIA-ME.txt"
    Delete "$0\intro\intro.pack"
    Delete "$0\intro\intro.mp3"
    RMDir "$0\intro"
    RMDir "$0"
  ${EndIf}
  ${If} $INSTDIR != "$LOCALAPPDATA\Programs\${OLDAPP}"
    Delete "$LOCALAPPDATA\Programs\${OLDAPP}\${OLDAPP}.exe"
    Delete "$LOCALAPPDATA\Programs\${OLDAPP}\Uninstall.exe"
    Delete "$LOCALAPPDATA\Programs\${OLDAPP}\LEIA-ME.txt"
    Delete "$LOCALAPPDATA\Programs\${OLDAPP}\intro\intro.pack"
    Delete "$LOCALAPPDATA\Programs\${OLDAPP}\intro\intro.mp3"
    RMDir "$LOCALAPPDATA\Programs\${OLDAPP}\intro"
    RMDir "$LOCALAPPDATA\Programs\${OLDAPP}"
  ${EndIf}
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${OLDAPP}"
  DeleteRegKey HKCU "Software\${OLDAPP}"
  Delete "$SMPROGRAMS\${OLDAPP}\${OLDAPP}.lnk"
  Delete "$SMPROGRAMS\${OLDAPP}\Desinstalar ${OLDAPP}.lnk"
  RMDir "$SMPROGRAMS\${OLDAPP}"
  Delete "$DESKTOP\${OLDAPP}.lnk"
  !endif

  ; ---------------------------------------------------------- o app atual
  ; 1.9.2+ sai sozinho ~900 ms depois de abrir o setup. A 1.9.1 nao sai: o
  ; taskkill e a espera cobrem as duas. Se o processo estiver elevado e o
  ; taskkill nao puder mata-lo, o rename abaixo ainda funciona.
  StrCpy $R0 "${APP_EXE}"
  StrCpy $R1 "8"
  Call KcWaitExit
  ${If} $R2 == "0"
    !insertmacro LogLine "app ainda aberto; taskkill"
    Call KcKill
    StrCpy $R1 "40"
    Call KcWaitExit
    ${If} $R2 == "0"
      !insertmacro LogLine "app ainda rodando; tentando mover o exe em uso"
    ${EndIf}
  ${EndIf}

  ; ---------------------------------------------------------- payload .new
  ; Nada do app atual e tocado antes de o payload inteiro estar no disco. O
  ; .new nao esta mapeado por ninguem: o "File" nao disputa com o exe aberto.
  StrCpy $R0 "$INSTDIR\${APP_EXE_NEW}"
  StrCpy $R1 "40"
  Call KcDelete
  ${If} $R2 == "0"
    StrCpy $FailReason "nao deu para limpar o arquivo temporario $INSTDIR\${APP_EXE_NEW}. Feche o KumaCord pelo icone da bandeja (Sair) e tente de novo."
    Goto kc_fail
  ${EndIf}

  SetOutPath "$INSTDIR"
  ClearErrors
  File /oname=${APP_EXE_NEW} "${INPUT_EXE}"
  ${If} ${Errors}
    StrCpy $FailReason "nao deu para gravar o novo ${APP_EXE} em $INSTDIR (disco cheio, antivirus ou pasta sem permissao)."
    Goto kc_fail
  ${EndIf}
  IfFileExists "$INSTDIR\${APP_EXE_NEW}" 0 kc_payload_missing
  Goto kc_payload_ok

  kc_payload_missing:
    StrCpy $FailReason "o novo ${APP_EXE} nao apareceu no disco depois da extracao"
    Goto kc_fail

  kc_payload_ok:
  !insertmacro LogLine "payload extraido: $INSTDIR\${APP_EXE_NEW}"

  ; A abertura tambem entra como .new; se falhar, o app continua com a antiga
  ; (aviso, nao falha: o exe novo ja e o que importa).
  CreateDirectory "$INSTDIR\intro"
  SetOutPath "$INSTDIR\intro"
  StrCpy $R0 "$INSTDIR\intro\intro.pack.new"
  StrCpy $R1 "20"
  Call KcDelete
  ClearErrors
  File /oname=intro.pack.new "${INTRO_PACK}"
  ${If} ${Errors}
    !insertmacro LogLine "aviso: intro.pack.new nao foi extraido"
  ${EndIf}
  StrCpy $R0 "$INSTDIR\intro\intro.mp3.new"
  StrCpy $R1 "20"
  Call KcDelete
  ClearErrors
  File /oname=intro.mp3.new "${INTRO_MP3}"
  ${If} ${Errors}
    !insertmacro LogLine "aviso: intro.mp3.new nao foi extraido"
  ${EndIf}
  SetOutPath "$INSTDIR"

  StrCpy $R0 "$INSTDIR\LEIA-ME.txt.new"
  StrCpy $R1 "20"
  Call KcDelete
  ClearErrors
  File /oname=LEIA-ME.txt.new "${LEIAME_FILE}"
  ${If} ${Errors}
    !insertmacro LogLine "aviso: LEIA-ME.txt.new nao foi extraido"
  ${EndIf}

  ; ---------------------------------------------------------- troca do exe
  ; Nunca sobrescrever o exe em uso: o Windows deixa RENOMEAR um exe em
  ; execucao (o loader abre a imagem com FILE_SHARE_DELETE), mas gravar por
  ; cima pode falhar. Entao o antigo vira .old e o .new assume o nome final.
  ; Se o rename do antigo falhar (bloqueio duro de antivirus/outro processo),
  ; aborta com o exe atual intacto, em vez de fingir que atualizou.
  IfFileExists "$INSTDIR\${APP_EXE}" 0 kc_exe_no_current
  Goto kc_exe_present

  kc_exe_no_current:
    ; Sobra de uma tentativa interrompida entre os dois renames: devolve o
    ; antigo ao lugar antes de qualquer coisa.
    IfFileExists "$INSTDIR\${APP_EXE_OLD}" 0 kc_exe_direct
    !insertmacro LogLine "recuperando: exe ausente, backup .old presente"
    Rename "$INSTDIR\${APP_EXE_OLD}" "$INSTDIR\${APP_EXE}"
    IfFileExists "$INSTDIR\${APP_EXE}" 0 kc_exe_stuck
    Goto kc_exe_present

  kc_exe_stuck:
    StrCpy $FailReason "o ${APP_EXE} sumiu e o backup ${APP_EXE_OLD} nao pode ser restaurado. Feche o KumaCord pelo icone da bandeja (Sair) e rode o instalador de novo."
    Goto kc_fail

  kc_exe_direct:
    ; Sem exe e sem backup (pasta apagada pela metade): o .new entra direto,
    ; sem inventar um .old que nao existe.
    StrCpy $R6 "40"
    StrCpy $R0 "$INSTDIR\${APP_EXE_NEW}"
    StrCpy $R1 "$INSTDIR\${APP_EXE}"
    Call KcRename
    ${If} $R2 == "0"
      StrCpy $FailReason "nao deu para instalar o ${APP_EXE} em $INSTDIR. Verifique o antivirus e o espaco em disco."
      Goto kc_fail
    ${EndIf}
    !insertmacro LogLine "exe instalado (nao havia versao anterior)"
    Goto kc_exe_checked

  kc_exe_present:
  ; .old de tentativa anterior: se ainda estiver mapeado por um processo
  ; antigo, nao da para reutilizar o nome; falha clara em vez de overwrite.
  StrCpy $R0 "$INSTDIR\${APP_EXE_OLD}"
  StrCpy $R1 "40"
  Call KcDelete
  ${If} $R2 == "0"
    StrCpy $FailReason "o ${APP_EXE_OLD} ficou preso de uma tentativa anterior. Feche o KumaCord pelo icone da bandeja (Sair) e tente de novo."
    Goto kc_fail
  ${EndIf}

  SetFileAttributes "$INSTDIR\${APP_EXE}" NORMAL
  StrCpy $R6 "40"
  StrCpy $R0 "$INSTDIR\${APP_EXE}"
  StrCpy $R1 "$INSTDIR\${APP_EXE_OLD}"
  Call KcRename
  ${If} $R2 == "0"
    StrCpy $FailReason "o ${APP_EXE} esta em uso e nao pude move-lo. Feche o KumaCord pelo icone da bandeja (Sair) e tente de novo."
    Goto kc_fail
  ${EndIf}

  StrCpy $R6 "40"
  StrCpy $R0 "$INSTDIR\${APP_EXE_NEW}"
  StrCpy $R1 "$INSTDIR\${APP_EXE}"
  Call KcRename
  ${If} $R2 == "0"
    ; Devolve o antigo: o app nao pode ficar sem exe.
    StrCpy $R6 "40"
    StrCpy $R0 "$INSTDIR\${APP_EXE_OLD}"
    StrCpy $R1 "$INSTDIR\${APP_EXE}"
    Call KcRename
    IfFileExists "$INSTDIR\${APP_EXE}" 0 kc_restore_failed
    StrCpy $FailReason "nao deu para colocar o novo ${APP_EXE} no lugar; o antigo foi restaurado."
    Goto kc_fail

    kc_restore_failed:
      StrCpy $FailReason "nao deu para colocar o novo ${APP_EXE} no lugar nem restaurar o antigo. Feche o KumaCord pelo icone da bandeja (Sair), confira o antivirus e rode o instalador de novo."
      Goto kc_fail
  ${EndIf}
  !insertmacro LogLine "exe trocado (antigo -> .old, novo -> final)"

  ; O .old ainda pode estar mapeado pelo processo que resistiu ao taskkill;
  ; se nao sair agora, a proxima instalacao limpa antes de comecar.
  StrCpy $R0 "$INSTDIR\${APP_EXE_OLD}"
  StrCpy $R1 "40"
  Call KcDelete
  ${If} $R2 == "0"
    !insertmacro LogLine "aviso: ${APP_EXE_OLD} ficou para tras (sera limpo na proxima atualizacao)"
  ${EndIf}

  IfFileExists "$INSTDIR\${APP_EXE}" 0 kc_exe_missing
  Goto kc_exe_checked

  kc_exe_missing:
    StrCpy $FailReason "o ${APP_EXE} sumiu depois da troca; nada foi registrado"
    Goto kc_fail

  kc_exe_checked:
  ; Se o processo antigo sobreviveu, nao adianta abrir o novo (o mutex de
  ; instancia unica faria a nova instancia sair). Tenta mais uma vez.
  StrCpy $R0 "${APP_EXE}"
  StrCpy $R1 "20"
  Call KcWaitExit
  ${If} $R2 == "0"
    Call KcKill
    StrCpy $R1 "20"
    Call KcWaitExit
  ${EndIf}
  ${If} $R2 == "0"
    StrCpy $RestartOk "0"
    !insertmacro LogLine "aviso: processo antigo ainda vivo; nao vou reabrir sozinho"
  ${EndIf}

  ; ---------------------------------------------------------- registro e atalhos
  ; So aqui o "Apps & features" passa a dizer a versao nova: o exe novo ja
  ; esta no lugar. Se algo abaixo falhar, e aviso; a atualizacao ja valeu.
  !ifndef TEST_MODE
    WriteRegStr HKCU "Software\${APPNAME}" "InstallDir" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${APPNAME}"
    WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${COMPANY}"
    WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
    WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
    WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
  !endif

  ; ---------------------------------------------------------- abertura e extras
  StrCpy $R6 "20"
  StrCpy $R0 "$INSTDIR\intro\intro.pack.new"
  StrCpy $R1 "$INSTDIR\intro\intro.pack"
  ${If} ${FileExists} "$R0"
    SetFileAttributes "$R1" NORMAL
    Call KcReplaceFile
    ${If} $R2 == "0"
      !insertmacro LogLine "aviso: intro.pack nao trocou; mantendo o antigo"
    ${EndIf}
  ${EndIf}

  StrCpy $R6 "20"
  StrCpy $R0 "$INSTDIR\intro\intro.mp3.new"
  StrCpy $R1 "$INSTDIR\intro\intro.mp3"
  ${If} ${FileExists} "$R0"
    SetFileAttributes "$R1" NORMAL
    Call KcReplaceFile
    ${If} $R2 == "0"
      !insertmacro LogLine "aviso: intro.mp3 nao trocou; mantendo o antigo"
    ${EndIf}
  ${EndIf}

  StrCpy $R6 "20"
  StrCpy $R0 "$INSTDIR\LEIA-ME.txt.new"
  StrCpy $R1 "$INSTDIR\LEIA-ME.txt"
  ${If} ${FileExists} "$R0"
    SetFileAttributes "$R1" NORMAL
    Call KcReplaceFile
    ${If} $R2 == "0"
      !insertmacro LogLine "aviso: LEIA-ME.txt nao trocou"
    ${EndIf}
  ${EndIf}

  StrCpy $R0 "$INSTDIR\Uninstall.exe.new"
  StrCpy $R1 "20"
  Call KcDelete
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall.exe.new"
  ${If} ${Errors}
    !insertmacro LogLine "aviso: WriteUninstaller falhou"
  ${Else}
    StrCpy $R6 "20"
    StrCpy $R0 "$INSTDIR\Uninstall.exe.new"
    StrCpy $R1 "$INSTDIR\Uninstall.exe"
    SetFileAttributes "$R1" NORMAL
    Call KcReplaceFile
    ${If} $R2 == "0"
      !insertmacro LogLine "aviso: Uninstall.exe nao trocou"
    ${EndIf}
  ${EndIf}

  !ifndef TEST_MODE
    ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
    IfErrors +2
    WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" "$0"

    CreateDirectory "$SMPROGRAMS\${APPNAME}"
    CreateShortCut "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\${APP_EXE}"
    CreateShortCut "$SMPROGRAMS\${APPNAME}\Desinstalar ${APPNAME}.lnk" "$INSTDIR\Uninstall.exe"
    CreateShortCut "$DESKTOP\${APPNAME}.lnk" "$INSTDIR\${APP_EXE}"
  !endif

  ; Limpa o .new que nao virou nada (extracao parcial/aviso) e o LEIA-ME antigo
  ; nao e critico. O .old fica para o app limpar se ainda estiver mapeado.
  StrCpy $R0 "$INSTDIR\${APP_EXE_NEW}"
  Delete "$R0"

  StrCpy $InstallOk "1"
  !insertmacro LogLine "OK: ${VERSION} instalado em $INSTDIR"
  Goto kc_done

  kc_fail:
    StrCpy $InstallOk "0"
    !insertmacro LogLine "FALHOU: $FailReason"
    ; Um .new parcial nao serve para nada e nao pode confundir a proxima
    ; tentativa. O exe antigo segue intacto (ou foi restaurado acima).
    StrCpy $R0 "$INSTDIR\${APP_EXE_NEW}"
    Delete "$R0"
    StrCpy $R0 "$INSTDIR\intro\intro.pack.new"
    Delete "$R0"
    StrCpy $R0 "$INSTDIR\intro\intro.mp3.new"
    Delete "$R0"
    StrCpy $R0 "$INSTDIR\LEIA-ME.txt.new"
    Delete "$R0"

  kc_done:
SectionEnd

; ---------------------------------------------------------------- fim

Function .onInstSuccess
  ${If} $InstallOk == "1"
    !insertmacro LogLine "fim: sucesso"
    ${If} $RestartOk == "1"
      ${If} ${Silent}
        Exec '"$INSTDIR\${APP_EXE}"'
      ${Else}
        MessageBox MB_YESNO|MB_ICONQUESTION "O ${APPNAME} foi atualizado para ${VERSION}.$\nAbrir agora?" /SD IDYES IDNO kc_no_open
        Exec '"$INSTDIR\${APP_EXE}"'
        kc_no_open:
      ${EndIf}
    ${Else}
      MessageBox MB_OK|MB_ICONINFORMATION "O ${APPNAME} ${VERSION} foi instalado, mas o app antigo ainda esta aberto.$\nFeche o KumaCord pelo icone da bandeja (Sair) e abra de novo." /SD IDOK
    ${EndIf}
    SetErrorLevel 0
  ${Else}
    !insertmacro LogLine "fim: falha"
    ; Sem /SD no build de producao: o erro aparece mesmo no /S. E melhor uma
    ; janela chata do que um loop silencioso que reabre a versao antiga.
    !ifdef TEST_MODE
      MessageBox MB_OK|MB_ICONSTOP|MB_TOPMOST "Falha ao atualizar:$\n$FailReason$\n$\nLog: ${LOGFILE}" /SD IDOK
    !else
      MessageBox MB_OK|MB_ICONSTOP|MB_TOPMOST "A atualizacao do ${APPNAME} nao foi concluida.$\n$\n$FailReason$\n$\nO app atual continua funcionando. Registro: ${LOGFILE}"
    !endif
    StrCpy $R0 "${APP_EXE}"
    Call KcIsRunning
    ${If} $R5 == "0"
      IfFileExists "$INSTDIR\${APP_EXE}" 0 +2
        Exec '"$INSTDIR\${APP_EXE}"'
    ${EndIf}
    SetErrorLevel 2
  ${EndIf}
  ${If} $LogHandle != ""
    FileClose $LogHandle
    StrCpy $LogHandle ""
  ${EndIf}
FunctionEnd

Function .onInstFailed
  !insertmacro LogLine "cancelado pelo usuario"
  ; O usuario cancelou: se o app foi fechado no meio, devolve a janela.
  StrCpy $R0 "${APP_EXE}"
  Call KcIsRunning
  ${If} $R5 == "0"
    IfFileExists "$INSTDIR\${APP_EXE}" 0 +2
      Exec '"$INSTDIR\${APP_EXE}"'
  ${EndIf}
  SetErrorLevel 3
FunctionEnd

Function .onGUIEnd
  ${If} $LogHandle != ""
    FileClose $LogHandle
    StrCpy $LogHandle ""
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------- desinstalar

Function un.KcIsRunning
  Push $0
  nsExec::Exec 'cmd /c tasklist /FI "IMAGENAME eq $R0" /FO CSV /NH | findstr /I /C:"$R0" >nul'
  Pop $0
  ${If} $0 == "0"
    StrCpy $R5 "1"
  ${Else}
    StrCpy $R5 "0"
  ${EndIf}
  Pop $0
FunctionEnd

Function un.KcWaitExit
  Push $0
  Push $3
  StrCpy $R2 "0"
  StrCpy $3 "0"
  ${Do}
    Call un.KcIsRunning
    ${If} $R5 == "0"
      StrCpy $R2 "1"
      ${ExitDo}
    ${EndIf}
    IntOp $3 $3 + 1
    ${If} $3 >= $R1
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $3
  Pop $0
FunctionEnd

Function un.KcRename
  Push $0
  StrCpy $R2 "0"
  StrCpy $0 "0"
  ${Do}
    ClearErrors
    Rename "$R0" "$R1"
    ${IfNot} ${Errors}
      StrCpy $R2 "1"
      ${ExitDo}
    ${EndIf}
    IntOp $0 $0 + 1
    ${If} $0 >= $R6
      ${ExitDo}
    ${EndIf}
    Sleep 250
  ${Loop}
  Pop $0
FunctionEnd

Function un.onInit
  ; Nada de matar o app aqui: o un.onInit roda antes da confirmacao, e quem
  ; cancela a desinstalacao nao pode perder a sessao. A espera/kill fica no
  ; inicio da Section "Uninstall" (so depois do "Sim").
FunctionEnd

Section "Uninstall"
  ; Se o app esta aberto, espera/sai antes de mexer nos arquivos.
  StrCpy $R0 "${APP_EXE}"
  StrCpy $R1 "8"
  Call un.KcWaitExit
  ${If} $R2 == "0"
    nsExec::Exec 'taskkill /IM ${APP_EXE} /F /T'
    Pop $0
    StrCpy $R1 "40"
    Call un.KcWaitExit
  ${EndIf}
  ; Se o processo resistiu, renomear o exe em uso libera o nome final (o
  ; Windows permite renomear imagem mapeada; apagar nao). O .old so some
  ; depois que o processo fecha; se ficar, a pasta tambem fica e uma nova
  ; desinstalacao (ou o proximo instalador) limpa.
  Delete "$INSTDIR\${APP_EXE_OLD}"
  StrCpy $R6 "20"
  StrCpy $R0 "$INSTDIR\${APP_EXE}"
  StrCpy $R1 "$INSTDIR\${APP_EXE_OLD}"
  Call un.KcRename
  ${If} $R2 == "1"
    Delete "$INSTDIR\${APP_EXE_OLD}"
  ${Else}
    Delete "$INSTDIR\${APP_EXE}"
  ${EndIf}
  Delete "$INSTDIR\${APP_EXE_NEW}"
  Delete "$INSTDIR\LEIA-ME.txt"
  Delete "$INSTDIR\LEIA-ME.txt.new"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$INSTDIR\Uninstall.exe.new"
  Delete "$INSTDIR\intro\intro.pack"
  Delete "$INSTDIR\intro\intro.pack.new"
  Delete "$INSTDIR\intro\intro.mp3"
  Delete "$INSTDIR\intro\intro.mp3.new"
  RMDir "$INSTDIR\intro"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\Desinstalar ${APPNAME}.lnk"
  RMDir "$SMPROGRAMS\${APPNAME}"
  Delete "$DESKTOP\${APPNAME}.lnk"
  DeleteRegKey HKCU "${UNINSTKEY}"
  DeleteRegKey HKCU "Software\${APPNAME}"
  ; Os dados do usuario (%APPDATA%\AkumaLabs) ficam; apague na mao se quiser.
SectionEnd
