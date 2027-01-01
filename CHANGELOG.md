# Changelog

## [2.3.0] - 2026-12-31

### Voz e atalhos

- **Atalhos globais de teclado e mouse**: os atalhos funcionam com o KumaCord em segundo plano via
  *raw input* (imune a hooks de terceiros que cegam o hook de baixo nível) e, na gravação da tecla,
  pela própria janela. Botões laterais do mouse (4/5) e o do meio são teclas de atalho válidas.
- **Troca de microfone ao vivo**: a saída de áudio pode ser trocada durante uma chamada sem sair da
  voz, com aviso quando o dispositivo cai no padrão.
- **Indicador de quem fala**: o anel de "falando" usa a detecção local (RMS) com fallback para a
  lista do servidor, e o som do soundboard identifica quem tocou.
- **Parar som**: o botão de parar interrompe o som que está tocando na sala (janela de 5s por
  reprodução, um parar por reprodução).

### Servidor (paridade com o Discord)

- **Permissões na posição exata do Discord**: os bits de permissão ocupam as mesmas posições do
  Discord (auditável 1:1), com migração única do banco.
- **Permissões por canal**: overwrites *allow/deny* por cargo e por membro em cada canal/categoria,
  com a matriz "Permissões" nas configurações do servidor (toggle ✓/✗/— por alvo × bit) e a
  resolução nos oito passos do Discord sobre a base do servidor.
- **Expulsar e silenciar (timeout)**: kick e timeout fim-a-fim no hub, com hierarquia (alvo
  estritamente abaixo, dono intocável) e expiração automática do silêncio no login.

### Interface

- **Paridade visual com o Discord**: a caixa de mensagem usa a cor do compositor do Discord, a
  escala tipográfica sobe (corpo 15.5), os azuis-marinho residuais dão lugar aos valores do tema
  escuro do Discord e as colunas (rail 72, canais 240, membros 240, cabeçalho 48) acompanham o
  cliente. O chip de menção fica acima do contraste AA.

## [2.2.0] - 2026-12-22

### Mensagens

- **Editar mensagem**: no menu ou no hover de uma mensagem sua, "Editar mensagem" abre a barra de
  edição (Enter salva, Esc cancela); o texto é re-selado quando a criptografia de ponta a ponta está
  ligada e a mensagem ganha a tag "(editada)". Vale para canais e para DMs.
- **Fixar mensagem**: "Fixar mensagem" no menu/hover e o botão de fixadas no cabeçalho do canal ou
  da conversa. O painel "Mensagens fixadas" lista até 50 pins por canal/DM, e clicar numa fixada
  salta para a mensagem no histórico. Exige a permissão de apagar mensagens em canais.
- **Mensagens diretas mais completas**: a lista "Mensagens diretas" abre conversa com qualquer
  membro; "Fechar conversa" esconde a DM da sua lista (ela volta ao receber mensagem nova ou ao
  abrir de novo), "Excluir conversa" (no menu da conversa, com confirmação) apaga o histórico e as
  fixadas só para você e tira a conversa da lista — a outra pessoa mantém tudo — e o menu da
  mensagem ganhou as ações de editar e fixar.
- **Rail e botão de Mensagens diretas**: a lateral ganhou o rail à esquerda no estilo Discord, com
  o botão "Mensagens diretas" (contador de não lidas) acima do ícone do servidor. As conversas
  privadas saem da lista de canais do servidor e ficam só na visão de DMs, com cabeçalho próprio,
  tela inicial com as conversas recentes e "Nova mensagem" tanto no cabeçalho quanto na lista.
- **Markdown**: spoiler `||...||` (coberto até o clique) e citação `> ` (linhas com barra contínua,
  recuo e tinta de citação), com parser puro em `app/src/markdown.rs`.

### Clipes e interface

- **Clipes fora da lista de salas**: o card "Clipes" agora fica num lugar próprio na barra lateral,
  acima do seu painel, com o ícone, a contagem do computador e a seta de abrir — e não se mistura
  mais com os canais e DMs.
- **Selo Beta**: a tag "Beta" brilhante marca o recurso em todas as superfícies: card da barra
  lateral, página de Clipes, painel de fixadas, player, diálogos de compartilhar/renomear, toast e
  balões da bandeja.
- **Modal "O que há de novo"**: layout refeito — hero mais curto, coluna de texto única para cards,
  legenda e notas, rodapé com a versão e o botão "Começar" — e o conteúdo passou a ser o desta
  versão.

### Servidor

- **Rotas novas**: `POST /api/messages/{id}/edit`, `POST /api/messages/{id}/pin`,
  `GET /api/channels/{id}/pins`, `POST /api/dms/{id}/messages/{message_id}/edit`,
  `POST /api/dms/{id}/messages/{message_id}/pin`, `GET /api/dms/{id}/pins`,
  `POST /api/dms/{id}/close` e `POST /api/dms/{id}/delete` (apaga o histórico só do meu lado,
  colunas `lo_cleared_id`/`hi_cleared_id`), com migração aditiva das tabelas (colunas
  `edited_at_ms`, `pinned`, `lo_closed`/`hi_closed` e `lo_cleared_id`/`hi_cleared_id`).
- **Compatibilidade**: apps antigos ignoram os campos e eventos novos; o hub só anuncia
  `edit`/`pin` nos `ChatFeatures` quando a versão suporta.

### Correções

- **Clipe malformado não derruba mais o app**: o walker de caixas MP4 agora calcula o fim da caixa
  com `checked_add`; uma caixa `largesize` com tamanho que estourava o `usize` (24 bytes bastavam)
  era aceita pelo teste de limites e o slice entrava em pânico com `panic = "abort"`. Agora é
  recusada como `box out of bounds`, com teste de regressão para o buffer de 24 bytes.

## [2.1.0] - 2026-12-14

### Presença e Clipes

- **Muito mais jogos contam como "Jogando"**: o catálogo de executáveis passou de ~70 para mais de
  450 jogos — shooters modernos (Battlefield, Call of Duty, Escape from Tarkov, Squad), extração e
  battle royale (NARAKA, Dark and Darker, ARC Raiders), RTS/4X (Age of Empires, StarCraft II,
  Crusader Kings III), survival (ARK, Project Zomboid, 7 Days to Die), RPG/AAA (Elden Ring, God of
  War, Persona, Final Fantasy), corrida (Forza, F1, iRacing), esporte e luta (EA SPORTS FC, TEKKEN
  8), gacha/anime, MMO, card, party/VR, indie, terror e simulação. Launchers continuam fora: Steam,
  Epic, Battle.net, Riot Client, Ubisoft Connect e navegadores nunca viram "Jogando".
- **Arena Breakout: Infinite entra nos clipes automáticos**: como o jogo não tem API local de
  estatísticas, o app acompanha o log do próprio jogo e salva o clipe no abate — com multiabate e
  ace quando a sequência encadeia. O interruptor e o status do log ficam em Configurações > Clipes.
  O clipe guarda os 5 s depois do lance, como nos outros jogos.
- **Status honesto**: quando o log do Arena Breakout ainda não existe nesta máquina, a página diz
  que o jogo não foi encontrado em vez de fingir que a integração está pronta.

## [2.0.0] - 2026-12-13

Baixe em https://kumacord.akuma-labs.duckdns.org — o instalador roda por cima da versão antiga
e mantém suas conversas, canais e configurações.

### Clipes

- **Clipes chegaram**: `Alt+C` (ou o botão na barra lateral) grava os últimos instantes da tela e
  do áudio e abre um toast com a miniatura. A gravação guarda o vídeo e três trilhas de áudio
  separadas — microfone, voz dos outros e som dos apps — para ajustar cada uma depois.
- **A galeria é sua, na sua máquina**: os clipes ficam numa pasta local (dá para trocar o caminho
  em Configurações > Clipes) e a galeria abre no centro do app, com busca, favoritos, filtro por
  jogo e as ações de abrir pasta, renomear, exportar e apagar. Nada sobe sem você mandar.
- **Player e editor**: o player toca o clipe com controles de tempo, volume por trilha e corte de
  entrada/saída. O corte e o mixdown são aplicados na exportação, sem tocar no arquivo original.
- **Autoclipping**: com a opção ligada, o app detecta risada e grito no áudio e marca o momento
  sozinho — o clipe aparece na galeria com o selo "AUTO", sem interromper a conversa. Cada sessão
  tem limite e espera entre capturas para não virar uma pilha de arquivos.
- **Clipes automáticos dos jogos**: como o Auto Clips do Discord, o app ouve o jogo pela API local
  — CS2 e Dota 2 (Game State Integration), League of Legends (Live Client Data) e Rocket League
  (Stats API) — e salva o clipe sozinho em um abate, multiabate/ace, bomba plantada ou defusada,
  round vencido, gol e defesa épica. O selo do card diz o que aconteceu, o clipe inclui 5 s depois
  do lance e cada jogo tem seu interruptor em Configurações > Clipes. As integrações são instaladas
  sozinhas na primeira gravação (o `.cfg` do CS2/Dota e o `DefaultStatsAPI.ini` do Rocket League).
- **A duração escolhida é a duração do clipe**: o gravador pede um keyframe ao encoder a cada 2 s,
  então o corte começa no keyframe certo e um clipe de 2 minutos tem 2 minutos — não os 6 minutos
  que o buffer tinha até o começo da sessão. O mesmo keyframe deixa o player pular para qualquer
  ponto do arquivo.
- **Player sem slideshow**: o preview decodifica o H.264 no formato nativo (`NV12`) e converte
  direto para o tamanho da tela, com a matriz de cor certa (BT.709 em HD). Um clipe de 1080p que
  andava a 3,6 fps agora toca a 30 fps sem travar a interface.
- **Som do jogo nos clipes**: no Windows 10 anterior ao build 20348 não existe o loopback por
  processo (o do Windows 11) e a gravação saía muda. O gravador agora cai para o loopback do
  dispositivo de reprodução padrão e devolve as três trilhas na ordem certa — microfone, voz e
  apps: o Media Foundation lia as trilhas de trás para a frente e o som do jogo aparecia como se
  fosse o microfone. Um clipe de 2 minutos tem 2 minutos de vídeo e de áudio (121,0 s medidos).
- **Compartilhar no chat**: "Compartilhar clipe" envia o vídeo pelo mesmo caminho criptografado das
  imagens. O arquivo enviado é uma cópia sem os metadados locais, o download é feito em streaming
  (com retomada por `Range`) e o limite é de 64 MiB / 3 minutos por clipe.
- **Configurações e primeira vez**: a página "Clipes" no grupo App tem os interruptores de
  gravação, qualidade, taxa, atalho, autoclipping, pasta e espaço em disco. Na primeira gravação
  aparece um lembrete curto explicando onde o arquivo fica e como ele sai da máquina.

### O que há de novo

- **Tela pós-atualização**: na primeira abertura depois de atualizar, o app mostra as novidades da
  2.0.0 — hero, quatro cards e as notas da versão — com "Começar" e o X para fechar. A tela
  aparece uma vez por versão e continua acessível em Configurações > Sobre > "Ver novidades".
- **Instalação nova não vê a tela**: sem histórico de versão anterior, o app abre direto no login.

### Servidor

- **Vídeos no chat**: o hub aceita clipes como anexo, valida o MP4 antes de guardar (caixas
  `ftyp`/`moov`/`mdat`, tamanho e contagem de caixas limitados) e serve por `Range`/`206`, então o
  player do outro lado começa a tocar sem baixar o arquivo inteiro.
- **Cotas separadas**: clipes têm cota diária e total próprias (`clip_daily_mb`,
  `max_clip_storage_gb`), independentes das imagens e dos demais anexos.

### Moderação

- **Nick ofensivo não entra**: o hub recusa nomes com xingamentos e palavras pesadas antes de criar
  a conta, inclusive disfarçados — `@cuzao`, `Cuzão`, `c.u.z.a.o`, `cuuuzao`, `cuz4o`, `cu123`. A
  checagem dobra acentos, decifra leetspeak, trata pontuação como separador e junta letras
  repetidas; nomes comuns com as mesmas letras (`Curitiba`, `Marcus`, `Paulo`) continuam passando.
  O mesmo filtro vale para o nome de exibição do perfil. Contas que já existem não são tocadas: o
  dono decide (banir ou excluir). Dá para desligar com `block_offensive_names = false` no
  `config.toml`.
- **Banir mostra o resultado na hora**: a lista de membros recarregava depois de cargo e silêncio,
  mas não depois de banir — a pessoa continuava aparecendo como se nada tivesse acontecido. Agora
  o selo "Banido" (com o motivo no hover) e o botão "Remover banimento" aparecem no mesmo instante.
- **O motivo do ban chega a quem tentou entrar**: o login recusado com 403 (banido ou conta
  excluída) caía na mensagem genérica "Seu cargo não permite isso." e escondia o que o servidor
  tinha dito. Agora a tela de entrada mostra "Você foi banido deste servidor. Motivo: …" e, na
  conta excluída, "Esta conta foi excluída pelo dono do servidor. Escolha outro nome.".
- **Excluir conta**: novo item no menu da pessoa (Admin+ e só abaixo de você). Apaga senha, foto,
  banner, perfil, cargos, selos, chaves do E2EE, sessões, dispositivos e convites, corta a pessoa do
  servidor e recusa o login seguinte com "Esta conta foi excluída pelo dono do servidor". As
  mensagens antigas ficam, assinadas como "Conta excluída" (como no Discord), e o nome fica
  reservado para sempre — ninguém registra de novo. O registro de moderação guarda a ação.

### Segurança

- **Endereço da VPS fora da vista**: nem a interface, nem os logs, nem os metadados dos clipes
  mostram o IP do servidor — só o domínio público.
- **Download limitado no cliente**: o cliente corta o download de um clipe acima do limite durante
  o streaming, sem esperar o arquivo inteiro chegar à memória.

## [1.9.4] - 2026-12-03

Baixe em https://kumacord.akuma-labs.duckdns.org — o instalador roda por cima da versão antiga
e mantém suas conversas, canais e configurações.

### Corrigido

- **A barra lateral voltou a rolar**: em janelas baixas (ou com muitos canais e categorias), a
  lista media 0×0 e a roda do mouse não movia nada. A causa era o `ScrollArea` não receber a
  altura do conteúdo filho; o conteúdo agora é medido de verdade e a barra fica 8 px para dentro,
  sem cair na alça de redimensionar o painel.
- **As "novidades desta versão" aparecem de novo**: a janela de atualização lia o `latest.json`
  só na fase "disponível", mas o app baixa sozinho no mesmo quadro — a tela já abria em
  "baixando" e as notas nunca renderizavam. O manifest agora é guardado à parte da fase e as
  notas (com este endereço) aparecem em qualquer ponto do download, inclusive quando falha.

### Atualização

- **Atualização obrigatória de verdade**: a tela vira um modal — fundo escurecido, o app atrás
  bloqueado — com "Atualizar agora", "Sair do app" e o link manual do instalador sempre visível,
  para quem estiver com o updater quebrado. Antes era uma janela comum, dava para usar o app e
  fechá-la sem atualizar.
- **O feed manda atualizar em 1 hora**: a versão 1.9.4 publica `grace_hours = 1` e
  `min_version = 1.9.4`. Quem estiver em 1.9.3 ou menos recebe a tela obrigatória na hora, e
  quem já tem 1.9.4 tem uma hora de carência para instalar a próxima.
- **Quem não consegue baixar tem caminho manual**: o mesmo endereço do site aparece nas notas,
  no card obrigatório e na resposta do servidor.
- **O cliente não entra sem atualizar**: quando a atualização é obrigatória, o botão de login vira
  "Atualize para entrar" e o comando é recusado mesmo se vier do Enter ou do auto-login — a tela
  modal já cobre o app, e a guarda fecha a janela em que a checagem chega.

### Servidor

- **`min_client_version` no `config.toml`**: nesta publicação o servidor oficial sobe com
  `min_client_version = "1.9.4"`. O login de um cliente abaixo do mínimo é recusado com `426` e a
  mensagem "Versão desatualizada. Baixe a nova em https://kumacord.akuma-labs.duckdns.org".
  Clientes anteriores à 1.9.4 não enviam a versão e contam como abaixo. O log não registra IP.
- **`/download` no hub**: redireciona para o instalador de nome fixo
  (`KumaCord-setup.exe`) da release mais recente. O botão da página inicial usa essa rota, então
  a página não expõe mais o endereço do GitHub.

### Testes

- Regressão da barra lateral (conteúdo medido × janela), do card de notas sobrevivendo a todas as
  fases do download, do mínimo do feed forçando a atualização, do parser de versão compartilhado
  entre hub e cliente, e do portão `min_client_version` (versão ausente, abaixo, igual, acima).

## [1.9.3] - 2026-12-02

### Corrigido (atualização)

- **O instalador não tenta mais gravar por cima do exe em uso**: era essa a causa do "erro ao abrir o
  arquivo pra gravação" e do app voltar na versão antiga. O setup agora extrai o binário novo como
  `KumaCord.exe.new`, espera o app sair (e mata a árvore se a versão antiga não sair sozinha), move o
  exe atual para `.old` e só então renomeia o `.new` para o nome final. O Windows permite renomear
  uma imagem em execução; gravar por cima dela, não. Se o nome não puder ser trocado (antivírus ou
  bloqueio duro), o setup **falha com o exe antigo intacto**, mostra o motivo e sai com código 2 —
  em vez de continuar e registrar a versão nova como se tivesse atualizado.
- **Registro só depois da troca**: "Aplicativos e recursos" passa a dizer 1.9.3 apenas quando o
  executável novo já está no lugar. Antes, o registro era gravado mesmo quando o `File` falhava, e o
  app reabria a versão velha com a tela dizendo que estava atualizado.
- **Desinstalador com o app aberto**: espera o app sair, mata se preciso e renomeia o exe em uso
  antes de apagar. Cancelar a desinstalação não fecha mais o KumaCord (o kill saiu do `un.onInit` e
  só acontece depois da confirmação).
- **Log da instalação**: cada etapa e o motivo de qualquer falha ficam em
  `%LOCALAPPDATA%\KumaCord\install.log`, para diagnosticar sem adivinhação.
- **Instalador não reabre a versão antiga como sucesso**: em falha, o app só é reaberto se não
  estiver rodando, e a janela de erro explica que a versão atual continua funcionando.
- **Atualização baixada que sumiu não trava mais o clique**: se o arquivo temporário for apagado
  (limpeza do Windows ou reinício), o app baixa e confere de novo em vez de falhar ao abrir.
- **Falha de download não esconde a atualização**: o banner volta para "disponível" com o motivo,
  em vez de sumir por 30 minutos até a próxima checagem automática.
- **Atualização obrigatória não prende em laço**: o app registra quando dispara uma instalação. Se
  voltar na versão antiga, entende que o instalador não aplicou, devolve a carência e mostra o
  banner normal — em vez de abrir a tela obrigatória a cada boot sobre uma atualização que não entra.
- **Endereço do instalador conferido pelo prefixo exato**: o feed só é aceito se apontar para
  `https://github.com/AkumaHalls/KumaCord/releases/`; antes, um `contains` deixava passar URLs com o
  repositório no meio do caminho. A assinatura minisign continua sendo o portão final.
- **Setups velhos no temp são limpos**: arquivos `KumaCord-*-setup.exe` com mais de meia hora são
  apagados no boot; o download recém-feito (de outra instância viva) fica.

### Testes

- Instalador NSIS 3.9.9 de teste: instalação limpa, atualização com o app aberto, lock duro
  (exit 2, hash antigo intacto, sem `.new`/`.old` residual), recuperação de `.old` órfão, reparo sem
  exe e desinstalação com o app aberto. Renomear um exe em execução foi verificado isoladamente.

## [1.9.2] - 2026-12-01

### Corrigido (compartilhamento de tela)

- **Tela preta para quem assistia (só com criptografia ponta a ponta)**: o pedido dos eventos de
  tempo de publicação era feito **depois** de o stream ir ao ar. O handler de tempo instala um
  *frame transformer* no mesmo `video_sender` que o `FrameCryptor` já ocupava, e essa instalação
  sobrescrevia o cifrador: o quadro saía do encoder, era marcado como pronto e morria ali. A
  chamada agora acontece **antes** do publish, então o gerenciador de E2EE encadeia
  cifrador → trailer no mesmo sender (`golive/publish.rs`, `golive/camera.rs`). O caminho sem
  criptografia (Raw) nem pede os eventos, e a câmera passou a seguir a mesma ordem — o mesmo
  defeito existia nela.
- **Moldura amarela em volta da janela compartilhada**: no Windows 10 o sistema não deixa remover
  a borda de captura de janela (o `SetIsBorderRequired` é do Windows 11), e o frame que o Windows
  Graphics Capture entrega inclui a moldura invisível de 8 px. A captura de janela passou a
  comparar `DWMWA_EXTENDED_FRAME_BOUNDS` com o retângulo da janela e recorta a diferença antes de
  converter e escalar o quadro, então o que chega ao outro lado é só o conteúdo do app.

### Corrigido (atualização)

- **O pill fechava o app sem atualizar**: o lançamento do instalador não reportava de volta e a
  fase `Restarting` ficava presa para sempre — a janela dizia "reiniciando" e nada acontecia.
  Agora o canal da thread continua aberto durante a fase; ao lançar o instalador, o app espera um
  instante e sai (quem troca os arquivos é o instalador), e uma falha de lançamento volta para
  "pronta para instalar" com o motivo escrito na janela de atualização, em vez de morrer calado.
  Um vigia de 10 s cobre a thread que travar no meio.
- **Log do hub sem pedaço de IP**: o resumo de uma linha do LiveKit era cortado em 200 bytes
  **antes** de o mascaramento de IP rodar, e um endereço partido no meio do corte deixava um
  fragmento legível no arquivo. Agora o mascaramento acontece antes do corte, na linha inteira.

### Testes

- `crop_insets` (moldura da janela maximizada, janela solta, quadro já recortado, coordenadas de
  outro espaço e dimensões degeneradas), `restarting_sai_sem_canal`, e os dois casos do resumo do
  LiveKit (`ips=[ip]` e o IP que atravessa o corte de 200 bytes).

## [1.9.1] - 2026-12-01

### Corrigido (segurança, achados da auditoria da 1.9.0)

- **Token da sessão fora da URL do WebSocket**: o app passou a mandar o token no cabeçalho
  `Authorization: Bearer` da conexão do evento, não mais em `?token=`. O hub ainda aceita a query
  para apps antigos; sem token, segue 401. O token não aparece mais em log de proxy, histórico ou
  `Referer`.
- **Freio no diretório de chaves**: `/api/e2ee/*` ganhou um limite por membro (150 chamadas por
  minuto, janela fixa). A rodada de fundo do app fica bem abaixo disso; um cliente que martela o
  diretório recebe `429` em vez de forçar varredura e escrita no SQLite a cada requisição.
- **Chave pública do par fixada (TOFU)**: a primeira chave publicada por alguém fica guardada por
  servidor no `keys.json`. Se o hub entregar outra depois (sessão roubada, hub adulterado,
  reinstalação), o app não instala: mantém a conversa selada com a chave conhecida e mostra "Chave
  trocada" na página Criptografia, com um botão para aceitar a nova depois de confirmar por fora.
- **Pacote de chave amarrado à chave do servidor**: o hub passou a guardar a impressão digital
  (8 bytes do SHA-256) da chave do servidor, e cada pacote diz a qual chave pertence. O hub recusa
  um pacote que diga outra chave; quem abre o pacote confere a impressão de novo. Um detentor da
  chave não consegue mais entregar uma chave *diferente* no lugar da do servidor.
- **Troca da chave do servidor**: nova ação em Configurações → Criptografia ("Trocar"). O hub
  descarta todos os pacotes antigos e a nova chave se espalha sozinha para quem está no servidor;
  quem saiu deixa de ler as mensagens novas. As mensagens antigas continuam abrindo neste
  computador (até 8 gerações ficam guardadas localmente, por servidor).
- **Anexos selados de ponta a ponta**: fotos e arquivos agora saem já cifrados deste computador
  (ChaCha20-Poly1305 com chave derivada por HKDF da chave do servidor; nonce aleatório por arquivo,
  com a imagem e a miniatura seladas em partes separadas). O hub guarda o envelope e o devolve
  intacto: não decodifica, não gera miniatura e não sabe o formato. Cada anexo aponta a geração da
  chave usada, então mensagens antigas continuam abrindo com a chave antiga. Sem a chave do par, a
  imagem não sobe.
- **Aviso de voz sem TLS**: `livekit.public_signal` no `config.toml` permite apontar o sinal para
  um endereço `wss://` atrás de um proxy TLS. Sem ele, um hub público sobe com aviso no log de que
  o token de entrada da chamada viaja sem cifra (a voz em si continua selada de ponta a ponta); o
  `docker-compose.yml` traz o passo a passo do proxy.
- **Nenhum endereço de VPS no binário nem no repositório**: a constante com o IP antigo do servidor
  de produção saiu do app (e do script de diagnóstico, que agora lê o host do ambiente). Entradas
  antigas salvas com IP continuam funcionando e aparecem como "servidor", nunca pelo número.

### Corrigido (criptografia de ponta a ponta)

- **A chave pública de quem entra depois chega sem relogin**: o app agora atualiza o diretório de
  chaves a cada 15 s enquanto a sessão dura. Antes, quem já estava online quando a outra pessoa
  abria o app pela primeira vez nunca aprendia a chave dela: a conversa privada ficava em texto
  puro para um dos lados e o cabeçalho dizia "a outra pessoa ainda não abriu esta versão".
- **Criptografia liga sozinha**: quando o servidor ainda não tem a chave, o app de um administrador
  a cria e liga na primeira rodada (sem apertar "Ligar"). Quem não é administrador não liga nada.
- **Chave do servidor distribuída automaticamente**: qualquer membro que já tem a chave a entrega
  sozinho (a cada rodada) a todo membro que publicou uma chave pública e ainda não recebeu a sua.
  O dono/administrador deixou de ser o único gargalo: membros que entram depois recebem assim que
  qualquer pessoa com a chave estiver com o app aberto — sem apertar "Distribuir".
- **Aviso do cabeçalho mais preciso**: quando falta a chave pública do par, o texto explica que a
  mensagem fica retida até a chave chegar, em vez de afirmar que a pessoa não atualizou.
- **Mensagem direta não cai mais para texto puro**: sem a chave pública do par, o envio é retido
  com um aviso (o app busca a chave sozinho a cada 15 s) em vez de sair legível. A chamada privada
  também é recusada nesse estado, em vez de abrir sem selo.
- **Legenda de imagem segue a mesma regra**: a legenda é selada antes do upload; sem a chave do
  par, a imagem não sobe e a mensagem é retida (antes a legenda saía em texto puro). Se o envio
  não pode ser selado, as imagens também não ficam órfãs no servidor.
- **Configurações dizem o que o selo cobre**: a página Criptografia agora diz que o texto, a voz e
  as fotos e os arquivos são selados (antes ela avisava que os anexos ficavam em claro).
- **Um pacote de chave não pode ser trocado por outro detentor**: o hub passou a manter o primeiro
  wrap entregue a cada membro; antes, qualquer membro com a chave podia substituir o wrap alheio
  por um que não abre. Se o wrap guardado não abrir (quebrado ou plantado), o próprio app o
  descarta e a rodada seguinte entrega outro.
- **Servidor recriado não deixa mais ninguém com a chave morta**: o hub agora marca a geração da
  chave, e o app que ainda guarda a chave de um servidor recriado descarta a cópia velha e instala
  a nova sozinho na mesma rodada. Antes, a chave antiga ficava no computador para sempre e o app
  selava mensagens que ninguém — nem ele — conseguia abrir.
- **A chave pública é republicada em toda rodada**: se o envio no login falhar (rede instável), a
  rodada de 15 s tenta de novo; antes a instalação ficava fora do diretório até o próximo login.
- **Código `kc1s.` digitado não é trocado sozinho**: a chave que a pessoa instalou por código é
  mantida mesmo que o hub ainda tenha um pacote antigo para a conta; a geração do hub continua
  sendo registrada, então um servidor recriado depois ainda derruba a cópia morta.
- **"Remover a chave" vale mesmo sem o hub responder**: a remoção local (e a marca que impede a
  distribuição automática de devolvê-la) acontece primeiro; só depois o app pede ao hub para
  apagar o pacote.
- O hub passou a permitir que qualquer membro com a chave consulte quem ainda falta recebê-la (a
  rota continua recusando quem não tem a chave).
- O nome do instalador baixado é montado só com caracteres seguros (a versão vem do feed).
- **Nenhum endereço nos logs nem na tela**: o app registra o servidor pelo nome (ou
  "rede local"/"servidor" quando é um IP) em vez da URL crua; o hub registra o tipo de host, e a
  falha de voz não escreve mais o endereço do servidor de mídia. Os textos de erro que ainda
  podiam trazer a URL (login, voz, fotos, tela) agora mascaram o endereço. O diagnóstico continua
  com porta e etapa.
- **Ordem estável das fontes de mídia**: o token de entrada da voz lista câmera, microfone e tela
  na mesma ordem do token sem restrições (correção de um teste que comparava a lista posicional).

### Interface

- **Cadeado pulsante**: o selo de criptografia do cabeçalho do chat e da chamada (e o da dock de
  voz) agora pulsa devagar quando a chave está presente; sem a chave ele fica parado, em vermelho.
- **Aviso de atualização fora dos botões**: o pill "Atualização pronta" do canto superior direito
  foi movido mais para a esquerda, deixando de cobrir os botões de modo do cabeçalho. O cartão
  "Atualização disponível" também foi deslocado, para não cobrir os mesmos botões em janelas
  estreitas.

## [1.9.0] - 2026-11-30

### Adicionado (criptografia de ponta a ponta)

- **Mensagens de canal e DM seladas no cliente**: identidade X25519 por instalação (segredo
  protegido pelo DPAPI em `keys.json`), HKDF-SHA256 + ChaCha20-Poly1305 (`ring`) e envelope
  `kc1.` em base64url, com o autor e a conversa amarrados no AAD. O hub guarda o envelope,
  nunca o texto.
- **Chave do servidor distribuída por membro**: a chave do hub (32 bytes) é enrolada para a
  chave pública de cada pessoa (código manual `kc1s.`) pelas rotas `/api/e2ee/*`; trocar a
  chave pública apaga o enrolamento antigo, e um hub antigo (404) faz o cliente voltar a texto
  puro em vez de quebrar.
- **Voz e Go Live com a mesma chave**: `E2eeOptions` do LiveKit com AES-GCM. Canal com
  criptografia ligada e sem a chave local recusa entrar na voz (nada de downgrade); DM sem a
  chave do par segue em claro.
- **Página "Criptografia"** nas Configurações: ligar, distribuir, copiar/importar o código
  `kc1s.` e remover a chave com confirmação em dois passos; cadeado no cabeçalho do canal, da
  DM e do palco (verde quando selado, vermelho quando falta a chave).

### Adicionado (tema claro e escala da interface)

- **Tema claro de verdade**: "Aparência" → "Tema" (Escuro/Claro) troca a paleta em tempo real,
  sem reiniciar. Os tokens de cor passaram a ser lidos de uma paleta ativa (escura ou clara);
  textos, ícones, campos, menus, barras e as páginas das Configurações seguem a mesma tabela. As
  cores de texto dos acentos (verde/vermelho/ausente) e dos cargos da equipe ganharam versões
  próprias para o fundo claro, com contraste AA medido por teste.
- **Zoom da interface corrigido**: o slider de "Tamanho" não pula mais entre os extremos — o
  `pixels_per_point` só é aplicado quando o botão é solto, em vez de a cada quadro do arrasto (o
  que movia o trilho sob o ponteiro e realimentava o arrasto).

### Mudado (privacidade e instância única)

- **O endereço do hub é um nome, nunca um IP**: `HOME_URL` virou
  `https://kumacord.akuma-labs.duckdns.org`; o IP antigo é canonicalizado no load (servidor
  salvo, endereços alternativos e tokens de dispositivo) e não aparece mais na interface.
- **Logs sem endereço**: o `vox-log` mascara IPv4/IPv6 (inclusive `ip:porta`) no arquivo e no
  console, preservando versões, horários e caminhos Rust.
- **Uma instância por sessão do Windows**: mutex nomeado; a segunda execução traz a janela
  existente para a frente e sai. Autotestes e `--settings-dir` ficam de fora da trava.

### Corrigido

- **TLS do app**: o rustls 0.23 carrega dois provedores compilados (AWS-LC via LiveKit, ring
  via WebSocket/hub) e se recusava a escolher; o app instala o ring no start, antes de qualquer
  conexão HTTPS.
- **Sino de entrada na voz com "Não perturbe"**: DND silencia notificações, não o feedback das
  suas próprias ações — entrar/sair da voz, mute e deafen voltam a tocar.
- **Teste do endereço oficial** atualizado para o domínio https.

## [1.8.0] — 2026-11-19

### Adicionado (cargos e emojis com paridade funcional, não só visual)

- **Cargos customizados de verdade**: criar, editar (nome, cor, ordem e a matriz de
  permissões), apagar e dar a cada membro. Os cargos **somam** poder em cima da escada fixa
  (Membro → Moderador → Admin → Dono), como no Discord; entre customizados vale a `position`,
  e o nome de quem tem cargo usa a cor do **cargo mais alto** no chat, na lista de membros, no
  card de perfil e no menu da pessoa.
- **`@everyone` editável**: a base do servidor virou uma máscara de verdade. Limpar
  `Enviar mensagens`, `Reagir`, `Anexar` ou `Conectar` tira o poder de todo mundo que não tenha
  um cargo que devolva o bit — e o app mostra o canal em modo somente-leitura, esconde o
  anexo, entra mudo e bloqueia a câmera sem esperar um 403.
- **O hub passou a aplicar a matriz** (antes ela era só desenho da UI): `POST` de mensagem,
  `SendMessage` do WebSocket, reações, upload de anexo, entrada na voz e remoção de
  avatar/banner/perfil agora checam o bit efetivo e respondem `403` com o motivo em português.
- **Voz obediente à matriz**: o token do LiveKit nasce com `canPublishSources` limitado ao que
  o cargo permite — sem `SPEAK` não há microfone, sem `VIDEO` não há câmera, sem `STREAM` não
  há Go Live; sem `CONNECT` nem token. *(O compartilhamento de tela em si segue intocado.)*
- **Emojis do servidor**: aba "Emojis" nas configurações para enviar (qualquer imagem vira um
  PNG 128×128), renomear e excluir; `:nome:` no texto e nas mensagens; e a aba **"Servidor"**
  no seletor de emoji do chat **e** no de reação. A lista e as imagens chegam no `Ready` e são
  atualizadas ao vivo por `EmojisChanged`.
- **Reagir com emoji do servidor**: `:nome:` é aceito como reação (o hub valida contra a lista
  e recusa nome inexistente), e a pílula da reação desenha o PNG em vez do token.

### Adicionado (paridade visual das Configurações)

- **A janela de Configurações virou a do cliente**: tela cheia com a trilha de ícones (72 px), a
  coluna de navegação (218 px) e a página em `#313338`; título de 20 px semibold e o `ESC` + `✕`
  fixos no cabeçalho. As treze páginas estão agrupadas como no Discord (Conta, Aplicativo, Voz,
  Texto, Avançado).
- **Controles do cliente**: interruptor de pílula 40 × 24 no lugar das caixas de seleção,
  sliders com trilho de 8 px, preenchimento blurple e botão branco, e selects escuros. O rótulo
  fica na coluna da esquerda e o controle encosta na direita da página, como nas linhas do
  Discord.
- **Páginas que faltavam**: Perfis, Privacidade e segurança, Dispositivos, Idioma e Sobre; o
  soundboard passou para Voz. "Escala da interface" (80–150%) e "Reduzir animações" agora têm
  efeito de verdade e ficam salvos no `settings.json`.

### Adicionado na v1.3 (engenharia reversa do cliente Discord)

- **Fonte**: o renderer do Discord instalado não está no `_app.asar` (que é o splash) — está no
  cache do Chromium (`%APPDATA%\discord\Cache\Cache_Data\f_00029a`). A tabela de 53 permissões,
  o shape do cargo e o `PermissionStore` saíram de lá (ferramentas e recortes em `scratch/`).
  O documento `docs/varredura-discord-paridade.md` (seção 13) registra fonte, algoritmo e
  divergências.
- **`@todos` agora é permissão, não escada**: o hub exige `MENTION_EVERYONE` (o bit que o
  `@everyone` do Discord traz por padrão). Limpar o bit no `@everyone` cala o `@todos` de todo
  membro; um cargo pode devolvê-lo. Antes bastava ser Moderador.
- **Menção de cargo**: `@NomeDoCargo` no texto notifica os membros do cargo. Vale para cargos
  `mentionable` (qualquer pessoa) ou para quem tem `MANAGE_ROLES`; o hub expande na hora do
  envio, com o mesmo teto e as mesmas checagens de visibilidade das menções de pessoa.
- **Cargo com a forma do Discord**: `hoist` (grupo próprio na lista de membros), `mentionable`
  e emoji unicode (`unicode_emoji`), todos opcionais no protocolo para não quebrar hub/app
  antigos. A lista de membros agrupa por cargo hoisted, com o emoji e a cor; o editor ganhou os
  três campos.
- **Lista `@` e chips de cargo**: a lista do chat separa "Cargos" de "Membros" e pinta o nome
  do cargo na cor dele; a mensagem desenha `@Cargo` como pílula na cor do cargo.
- **Criar emoji é um bit próprio**: upload aceita `CREATE_EMOJIS` **ou** `MANAGE_EMOJIS`
  (como `CREATE_GUILD_EXPRESSIONS`/`MANAGE_GUILD_EXPRESSIONS`); renomear e excluir continuam
  exigindo `MANAGE_EMOJIS`. O `@everyone` padrão **não** inclui `CREATE_EMOJIS` — é poder de
  staff, como no Discord.
- **Bits novos em 22/23** (`CREATE_EMOJIS`, `MENTION_EVERYONE`), sem renumerar as máscaras já
  gravadas; a matriz do editor passa a ter 24 linhas.

### Corrigido

- **Reação com emoji custom era recusada com 400**: `clean_reaction_emoji` rejeitava qualquer
  texto ASCII, então o token `:nome:` nunca passava. Agora há `clean_custom_emoji_token` (a
  mesma forma que o upload aceita) e a checagem de existência no hub.
- **O teste da matriz de permissões** ficou devendo os bits novos: 24 linhas (`MANAGE_EMOJIS`,
  `CREATE_EMOJIS`, `MENTION_EVERYONE`).
- **A união dos cargos somava em vez de combinar**: dois cargos com o mesmo bit (`SEND_MESSAGES`,
  por exemplo) viravam o bit seguinte (`SUM` = carry), então dois cargos podiam render um poder
  que ninguém concedeu — inclusive furando o teto de quem atribui. `custom_allow` e
  `custom_allow_all` agora fazem OR, com teste de regressão no `db.rs`.

### Segurança (auditoria da superfície nova)

- **Apagar um cargo não revogava o poder na hora**: as regras em memória continuavam com os
  bits do cargo excluído (e com os canais privados que ele abria) até a próxima mudança de
  cargo ou um reinício. `delete_custom_role` agora recarrega as regras e expulsa quem perdeu
  acesso a uma sala de voz privada.
- **Dava para conceder um cargo com poderes que o autor não tem**: `set_user_custom_roles` só
  olhava a hierarquia de posição. Quem recebesse `MANAGE_ROLES` (pelo `@everyone`, por exemplo)
  podia se dar um cargo com `ADMINISTRATOR`. A atribuição agora passa pela mesma regra de
  criar/editar: `allow` do cargo tem de caber na máscara de quem concede.
- **`@everyone` protegido pela mesma regra**: com só `MANAGE_ROLES`, ninguém consegue pôr
  `ADMINISTRATOR` na base (nem em cargo nenhum).
- **Quem não tem cargo nenhum mandava em todos**: o teto de hierarquia devolvia "sem limite"
  para quem só tinha `@everyone`, então quem recebesse `MANAGE_ROLES` pela base podia editar,
  apagar e atribuir qualquer cargo — inclusive um que carrega `ADMINISTRATOR` — e mexer nos
  cargos de um Admin. Agora esse caso equivale a "nada está abaixo de mim" (como no Discord),
  Admin/Dono seguem fora da escala, a atribuição ganhou a checagem de escalão fixo das outras
  ações sobre pessoas, e o app só oferece criar/editar/apagar dentro do teto real.
- **Admin/Dono presos pela posição de um cargo custom**: o teto usava a maior `position` mesmo
  para a escada fixa; Admin e Dono agora alcançam todos os cargos, como a escada fixa manda.

### Testes

- `hub/tests/parity.rs`: seis testes ponta a ponta com hub real — (1) `@everyone` vazio +
  cargo que devolve o bit, mensagem por HTTP e WebSocket, reação, anexo, `CONNECT`, e o
  `canPublishSources` do JWT lido e conferido; (2) upload/listagem/imagem 128×128/`:nome:` em
  mensagem e reação/rename/delete, com `EmojisChanged` e `EveryonePermissionsChanged`;
  (3) **apagar o cargo revoga o bit na requisição seguinte**, sem reiniciar; (4) **ninguém
  concede o que não tem** — inclusive contra si mesmo — e a regra vale para `@everyone`;
  (5) `CREATE_EMOJIS` abre só o upload, rename/delete seguem `MANAGE_EMOJIS`; (6) `@todos`
  segue o bit e `@cargo` mentionable notifica os membros (não mentionable cala para membro,
  mas funciona para `MANAGE_ROLES`).
- `vox-proto`: `clean_custom_emoji_token`; app: cor do cargo mais alto, `:nome:` no texto e a
  máscara da UI batendo com a composição do hub; proto/db: round-trip de `hoist`,
  `mentionable` e `emoji`.
- `voxhub-server` 170 + 6 de paridade verdes; `voxhub-app` 362; `vox-proto` 78.

## [1.7.2] — 2026-11-15

### Corrigido (o tile do jogo finalmente desenha)

- **O ícone não aparecia: o tile era um quadrado cinza sem logo.** Causa raiz: o
  cache de arte guardava apenas o `TextureId` e soltava o `TextureHandle` — o
  egui **libera a textura quando o último handle cai**, então o `painter.image`
  recebía um id morto (15 mil avisos de "Failed to find texture" por sessão) e
  não desenhava nada; sobrava o tile cinza do placeholder. Agora o handle
  inteiro fica guardado no estado — a arte fica viva pela sessão. Medido antes
  e depois no mesmo teste E2E: **15.093 avisos → 0**, e o logo real do jogo
  aparecendo na lista de membros (verificado em screenshot).

### Mudado (licença)

- **Rebranding completo: fora a MIT.** O `LICENSE` agora é **uso privado da
  AkumaLabs** (todos os direitos reservados): usar e redistribuir o app sem
  alteração dentro da comunidade, sim; modificar, redistribuir modificado ou
  usar a marca sem autorização, não. Todos os textos que ainda diziam "código
  aberto (MIT)" — README, LEIA-ME do instalador, metadados do instalador, o
  cartão de créditos do app — foram trocados, e um teste novo garante que o
  elogio não volte. Componentes de terceiros seguem com suas próprias licenças
  em `THIRD-PARTY-NOTICES.md` (isso não muda: são as licenças deles).

## [1.7.1] — 2026-11-15

### Corrigido (ícones dos jogos: tamanho e layout)

- **O tile do jogo estava uma caixa preta pequena.** A arte era encolhida para 11 px dentro
  de uma caixa escura de 16 px — num ícone de fundo escuro (um terço dos ícones do Discord
  tem fundo preto/escuro: Valorant, League of Legends, Sekiro...) o resultado era exatamente
  um quadrado preto. Refatorado no tamanho e no layout que o **Discord** usa:
  - a arte é o tile: **16 px borda a borda** na lista de membros (antes 11 px dentro da
    caixa) e **32 px** no cartão de perfil (antes 22 px) — os mesmos números do Discord;
  - **cantos arredondados** transparentes no pacote (raio de 25%), como o Discord desenha a
    arte da atividade — o tile encosta na fileira arredondado, não quadrado;
  - um fio de cabelo em volta do tile, garantindo o contraste mínimo de 3:1 mesmo quando o
    logo é escuro: o tile sempre se lê como tile, nunca como um buraco na fileira.
- O teste `the_embedded_pack_parses_and_carries_the_catalogue` passou a travar o formato:
  canto transparente, centro opaco, PNG válido em toda entrada.

### Corrigido (autotestes: o gate apontava para o servidor errado)

- **Os clientes de autoteste sempre conectavam no servidor de produção**, ignorando o
  `--server http://127.0.0.1:...`: o `effective_url` devolvia o `HOME_URL` para qualquer
  endereço digitado (regra do launcher Travado). Em modo de teste (`--autotest`) o endereço
  do hub de desenvolvimento agora é honrado — que é o que o gate sempre prometeu ("nunca
  toca o servidor vivo em 7890"). Testado ponta a ponta: hub local, dois clientes, detector
  de jogos ativo e o tile aparecendo na lista de membros.

## [1.7.0] — 2026-11-14

### Adicionado (ícones reais dos jogos)

- **"Jogando X" agora mostra o ícone REAL do jogo, igual ao Discord.** Acabou a era dos
  emojis: quem está jogando Roblox vê o logo do Roblox, CS2 o do CS2, Valorant o do
  Valorant — o mesmo desenho que o cliente oficial do Discord mostra.
- **Engenharia reversa do Discord (instalado, no PC do desenvolvedor)** para descobrir o
  caminho exato: o cliente casa o jogo com a lista pública de *detectable applications*
  (`/api/v9/applications/detectable`, a mesma que ele consulta) e desenha a arte de
  `cdn.discordapp.com/app-icons/{app_id}/{icon_hash}.png`. Achamos também **por que os
  emojis tinham voltado**: a versão anterior conferia o nome pelo endpoint
  `/applications/{id}`, que passou a exigir autenticação (401) — com ela morta, todo jogo
  caía no emoji. Agora tudo vem da própria lista, sem conta e sem chave.
- **Pacote embutido no exe** (`app/assets/game-icons.pack`, 0,7 MB): os ~97 jogos do
  catálogo do app já resolvidos em tempo de *build* (64×64). Ou seja: **não depende da API
  do Discord** para o dia a dia — o ícone aparece instantaneamente, até offline. Os poucos
  jogos fora do pacote continuam resolvidos ao vivo pela API pública do Discord (a fila
  longa, ~21 mil jogos), com cache de uma semana em disco e fallback para o cache velho
  quando estiver offline; Steam e o emoji seguem como últimas linhas.
- `tools/game_icons/` (build.ps1 + manifest.py + pack.py) regenera o pacote a partir da
  lista do Discord, e o teste `the_embedded_pack_parses_and_carries_the_catalogue` garante
  que o pacote que vai no release é um pacote válido.

## [1.6.2] — 2026-11-14

### Corrigido

- **Picker de emoji fechava ao trocar de categoria** — causa raiz: o
  `egui::Popup::menu` fecha em *qualquer* clique enquanto aberto
  (`CloseOnClick`), incluindo os cliques nas abas. Agora o picker usa
  `CloseOnClickOutside` e só fecha no clique fora ou ao escolher um emoji
  (`Popup::close_id`); a categoria escolhida continua selecionada ao reabrir.
- **Avatar voltava para a foto anterior** — o frame desenhado era casado só
  pela classe, ignorando a versão; agora casa `version + class + anim`, com
  fallback para a mesma versão.
- **GIF de avatar/banner setava mas não animava** — três lacunas: o hub
  perdia a flag `animated` no histórico (`display_user` hardcoded), o
  cliente não aplicava a flag local (`AvatarResponse`/`BannerResponse`
  ganharam `animated`), e o store de texturas ignorava a flag na chave.
- **Banner dava "não foi possível conectar ao servidor"** — HTTP 4xx era
  classificado como erro de transporte e o upload usava o timeout global de
  60s; agora status HTTP é extraído antes e uploads têm timeout próprio de
  300s com mensagem dedicada.

### Adicionado

- **Logo do jogo na atividade** — o tile agora tenta primeiro a lista
  "detectable applications" do Discord (`cdn.discordapp.com/app-assets/...`,
  com verificação por nome e fallback para o ícone do app), depois Steam,
  depois emoji temático. Tudo com fallback gracioso para o gamepad.

## [1.6.1] — 2026-11-14

Re-lançamento da 1.6.0: a release `v1.6.0` foi publicada a partir do commit
`d49e461`, antes dos últimos fixes. Esta tag (`v1.6.1`) empacota o conteúdo
completo da 1.6.0 mais:

- **Reações coloridas** — a pill "👍 3" saía cinza (glifo da fonte); agora o
  emoji vem da arte PNG do catálogo, com o glifo só como fallback.
- **Picker de emoji não fecha ao trocar de categoria** — o id do grid era
  dinâmico e cada troca de aba perdia a âncora do popup; agora é fixo.

## [1.6.0] — 2026-11-12

### Corrigido (estrutura de canais e categorias)

**Categoria no meio dos canais finalmente funciona.** O servidor já escrevia uma
única sequência de `position` para categorias e canais soltos, mas o cliente
jogava essa ordem fora: a sidebar desenhava todos os canais soltos primeiro e
todas as categorias depois. Arrastar uma categoria para o meio da lista não
grudava em lugar nenhum — era a reclamação. Agora existe uma lista só
(`TopItem`), ordenada pela mesma sequência do servidor, e o arrastar aceita os
dois sentidos:

- soltar um **canal solto sobre o header** de uma categoria → ele fica solto
  naquele slot (antes não havia como tirar um canal de categoria pela sidebar);
- soltar sobre um **canal dentro** da categoria → continua entrando nela, que é
  o gesto de sempre.

Tudo continua indo num lote único (`POST /api/admin/structure`), então as
categorias não pulam mais quando você mexe só nos canais.

### Adicionado

- **"Colapsar todas as categorias" / "Expandir todas as categorias"** no menu do
  servidor (o atalho do Discord): um clique em vez de um por categoria.

### Corrigido (estética)

- **As superfícies estavam invertidas.** A sidebar e a lista de membros eram mais
  claras que o chat; no Discord é o contrário — o chat é o cinza claro e os
  painéis em volta são os escuros. `CHAT` (#313338) no centro, `PAINEL` (#2B2D31)
  em volta, `NOITE` (#1E1F22) no rail.
- **Raios de canto medidos no bundle do cliente:** linha de canal e header de
  categoria 12 (`CHANNEL_ITEM_RADIUS`), caixa de digitar 24
  (`CHAT_INPUT_BORDER_RADIUS`), controles (checkbox/select/botão) 8
  (`CONTROL_CHECKBOX_BORDER_RADIUS`) — antes o checkbox herdava o raio da linha
  e virava círculo.
- **Reações coloridas:** a pill "👍 3" desenhava o emoji com o glifo
  monocromático da fonte (cinza). Agora o emoji da reação sai da arte PNG do
  catálogo, com o glifo só como fallback para emoji fora do catálogo.
- **Picker de emoji não fecha mais ao trocar de categoria:** o id do grid
  carregava a categoria e a busca, então cada troca de aba criava um id novo e
  o popup perdia a âncora. O id agora é fixo (`emoji_grid`); só o conteúdo
  muda.

### Adicionado (perfil)

- **Avatar animado (GIF) e banner de perfil.** O hub guarda o GIF limpo (sem
  metadados, EXEX incluído) além do still, e serve a animação em `?anim=1` quando
  o `User::avatar_animated`/`banner_animated` diz que existe uma — um avatar
  estático não paga nada por isso. O banner é novo de ponta a ponta (`banner.rs`,
  tabela `banner_blobs`, caixa 600x240), com remoção própria e pelo moderador.
- **Catálogo de emojis ampliado** para a paridade com o Discord, com a arte em
  PNG (Twemoji) em vez do glifo monocromático da fonte — o emote colorido chega
  colorido na sala, e cinza nunca mais.
- **Tile do jogo na atividade** ("Jogando X"), como no Discord: quadradinho
  escuro com raio concêntrico à linha, mostrando a arte oficial do jogo na
  Steam (appid mapeado em `game_icons.rs`, capsule 184x69 baixada uma vez da CDN
  pública e virada em textura numa thread, sem travar a UI) ou um emoji temático
  do próprio catálogo para jogos fora da Steam; jogo desconhecido ganha o
  gamepad. Aparece na lista de membros, na lista online e no painel "você", e
  no cartão de perfil ao lado de "Jogando X".

### Corrigido (ponteiro do mouse)

- **O ponteiro não vira mais cursor de texto.** O egui liga por padrão
  `selectable_labels`, o que faz qualquer rótulo pedir o cursor de texto ao ser
  tocado — e esse cursor gruda entre quadros, aparecendo sobre o avatar do painel
  "você" quando você ia mudar a presença. Agora os rótulos do app não são
  selecionáveis; o chat, onde copiar um treço importa, pede a seleção de volta.

### Corrigido (segurança, antes do push)

- **O hub não copia mais o buffer decodificado inteiro.** A decisão "tem
  transparência?" era tomada antes do resize, sobre a imagem decodificada de até
  20 MP — e o orçamento do decoder não cobria essa segunda cópia. Dois uploads
  decodificando ao mesmo tempo custavam ~336 MB de pico, a cada janela de rate
  limit, por qualquer membro: em instância pequena era o hub inteiro que caía.
  Agora a decisão é sobre a imagem já redimensionada (no máximo 576 KB) e as
  layouts que já são a resposta são lidas sem copiar. O avatar, que tinha o mesmo
  padrão, recebeu a mesma correção.
- **A animação guardada é verificada depois de limpa.** O hub conferia os bytes
  crus e gravava o container limpo sem re-verificar — que é justamente o que vai
  para o banco e para cada cliente que abre o perfil. Agora `strip` vem primeiro
  e a verificação roda sobre o que é armazenado (e o decode sai mais barato: um em
  vez de dois).

### Verificação

- `cargo test -p voxhub-app --bin KumaCord` = 340 passed, 0 failed; hub 304,
  0 failed (inclui 7 testes novos de banner e o da intercalação da sidebar).
- Auditoria de segurança (skill `security-audit`, modo guiado) antes do push:
  dois agentes de revisão focados, somente leitura, sobre `banner.rs` + as 3 rotas
  novas + as constantes do `vox-proto`, e sobre o caminho de decodificação de
  bytes não-confiáveis. Um achado medium confirmado e corrigido (acima), um
  `needs_validation` fechado em garantia, o resto rejeitado com motivo. Detalhe e
  o que ficou sem cobertura em `docs/varredura-discord-paridade.md` § 11.6.

## [1.5.0] — 2026-11-09

### Mudado (entrada sem senha)

- **Entrar no servidor agora é só o nome**: nenhuma senha é pedida no fluxo. O
  servidor oficial roda **aberto** (`server_password = ""` no `config.toml` do
  hub), que é a configuração certa para um grupo fechado de amigos — quem
  instala o app digita o nome e clica em entrar.
- O texto do instalador (`LEIA-ME.txt`) e o README não mandam mais "digite a
  senha do servidor"; explicam que não precisa e o que fazer se um dia o
  organizador colocar uma senha (o campo aparece na hora, com o aviso).
- O campo de senha, quando aparecer, agora traz uma dica clara:
  "a senha do servidor (peça ao organizador)" — antes aparecia sem explicação
  nenhuma para quem não sabia o que era.

**Para o dono do servidor:** edite `data/config.toml`, deixe
`server_password = ""` e reinicie (`docker compose restart` / reiniciar o
container `kumacord` no Portainer). O hub avisa no log que o servidor está
aberto — é o esperado. Se preferir manter uma senha, o app continua pedindo;
convites `vox1-...` entram sem senha de qualquer forma.

## [1.4.5] — 2026-11-08

### Corrigido (atualizador)

**Instalar não mudava a versão — e o aviso voltava, num loop.** A causa raiz: a
tag `v1.4.4` foi publicada sem o bump do `Cargo.toml`, então o binário dentro
dela continuava se anunciando como `1.4.3` (`env!("CARGO_PKG_VERSION")`). Depois
de instalar, o app comparava `1.4.4 (feed) > 1.4.3 (ele mesmo)` e achava que
havia versão nova de novo — o pill "pronta" reaparecia e cada clique instalava a
mesma coisa. O instalador em si estava certo; o número é que não mudava.

Agora a versão é `1.4.5` de verdade: instalar troca o número e o aviso para.

## [1.4.4] — 2026-11-08

### Corrigido (atualizador)

O clique no aviso da tela inicial não instalava: o closure da `Area` devolvia
`.clicked()` (um `bool`), e o clique era lido no response da área inteira — que
nunca registrava nada, porque o widget de dentro consumia o evento. O aviso
"Atualização pronta" era um enfeite. Agora o closure devolve o `Response` do
próprio pill e o clique é lido nele; o log registra `clique na seta do canto`.

> Obs.: esta release foi publicada com o `Cargo.toml` ainda em 1.4.3 — o que
> causou o loop corrigido na 1.4.5. Baixe a 1.4.5 direto.

## [1.4.3] — 2026-11-08

### Melhorado (landing page)

O rebranding pediu mudanças, e a página foi reescrita com a orientação da skill de
UI/UX (dark-mode-oled: preto de verdade, neon roxo, glow com parcimônia):

- **A logo entrou**: a arte "Neon Anime KumaCord Gamer" está no alto e no favicon,
  embedada no binário do hub (nada de pasta solta nem link externo).
- **O tema virou templo**: preto profundo, colunas de santuário nas laterais,
  scanlines finas, brasa subindo e os raios que já existiam — o clima de trevas que
  você pediu.
- **O monitor é de verdade**: três estados lidos do `/api/health` do hub — **Servidor
  Online** (bolinha verde pulsando), **Servidor Instável** (âmbar, quando o hub
  responde mas a voz cai) e **Servidor Offline** (cinza). Antes mostrava
  "servidor de pé · 1.4.0", que era ruído.
- **O texto não promete o que não é**: o servidor não "roda no PC de um de vocês" —
  é a comunidade AkumaLabs.
- **Saiu o "Ver no GitHub"**: o código fechou depois do rebranding.
- **O rodapé não diz mais "código aberto (MIT)"** — a licença não é mais essa.

Três testes novos garantem que nenhuma dessas promessas volte por descuido.

## [1.4.2] — 2026-11-08

### Melhorado (o aviso de atualização na tela inicial)

Duas reclamações diretas, as duas corrigidas com a orientação da skill de UI/UX:

- **O aviso ficava em cima de outros botões.** Ele era ancorado no canto superior direito
  sem contar os elementos fixos que já estavam lá — exatamente os botões de modo e o de
  membros do cabeçalho do centro (4 botões). A regra da skill é não empilhar elementos
  fixos descuidadamente; agora o aviso é ancorado à esquerda deles.
- **O botão era feio e a animação parecia travada.** O quadrado mudo de 52×52 virou um
  pill com texto — "v9.9.9 pronta", "v9.9.9 · 45%", "conferindo v9.9.9" — medido pelo
  próprio conteúdo, com borda e cantos totalmente redondos. E a animação, que mexia o
  botão de lugar a 16 fps (por isso o lag), agora é só um brilho pulsando em volta, a
  30 fps, sem mover nada.

## [1.4.1] — 2026-11-08

### Corrigido (atualização automática — o bug que deixou todo mundo preso)

**A atualização não instalava de jeito nenhum, e agora instala.** A causa raiz era um
 canal sobrescrito: quando o app achava uma versão nova, ele começava a baixar *dentro* do
 laço que estava consumindo as mensagens — e no fim do quadro o canal antigo era regravado
 por cima do novo. A thread do download ficava mandando "pronto, esperando o clique" para
 um canal que ninguém lia. Resultado: a fase parava em **`Downloading` para sempre**, com a
 barra travada, sem seta nenhuma e com os dois botões do "Sobre" mortos.

- **O canal novo sobrevive ao quadro** (`update_poll` só regrava quando não há outro).
- **A seta aparece em toda fase em que exista atualização**, não só quando está pronta:
  encontrada, baixando (com a porcentagem), conferindo a assinatura, ou pronta para
  instalar. Antes ela só existia em `Pending`, e o app passava quase todo o tempo
  baixando — por isso ninguém via nada.
- **Clicar na seta em qualquer fase faz algo**: na pronta, instala; nas outras, abre a
  janela com o progresso. Antes o clique simplesmente não existia.
- **Os botões do "Sobre" nunca mais ficam mudos**: "Verificar atualizações" agora diz o
  que está acontecendo ("Já estou cuidando disso: baixando… 50%"), e o segundo botão muda
  de texto conforme a fase — "Instalar agora", "Ver o progresso" ou "Ver a nova versão".
- **O timeout do download era de 30 s para 72 MB** — exigia 2,4 MB/s de quem baixa, e
  qualquer conexão mais modessa morria com "o download parou no meio". Agora são 10
  minutos.

### Testes

- Sete testes novos em `update.rs`, incluindo um que percorre **todas as fases** e exige
  que nenhuma fique sem seta — foi uma fase sem dono na interface que causou o estrago.

## [1.4.0] — 2026-11-08

### Adicionado

- **Landing page em `https://kumacord.akuma-labs.duckdns.org`** (o hub serve em `/`,
  atrás do Nginx Proxy Manager com certificado): a página que você manda nos links,
  com o botão "Baixar para Windows" como a do Discord. Tema escuro com céu de
  tempestade — raios procedurais em canvas, faíscas e clarão —, as três colunas de
  recursos e os três passos para entrar.
- **URL de download que nunca muda**: o CI publica, além do instalador versionado,
  uma cópia de nome fixo `KumaCord-setup.exe`. O link
  `.../releases/latest/download/KumaCord-setup.exe` aponta sempre para a release mais
  recente, então a página não precisa ser editada a cada versão.
- **`GET /api/update` no hub**: espelha o `latest.json` do GitHub com cache de 10
  minutos e devolve apenas versão e notas. O browser não consegue ler o GitHub direto
  (os assets de release não mandam CORS), então a landing pergunta aqui — mesma
  origem, sem proxy externo. Se o GitHub não responder, devolve o último conhecido; se
  nunca houve, `503`, e a página mostra "a versão mais recente no GitHub" com o botão
  funcionando (ele aponta para o GitHub, não para o hub).

### Servidor

- **A VPS foi atualizada da 1.0.6 para a 1.3.0**: o código estava 22 commits atrás.
  Rebuild da imagem, troca do container com backup do banco antes, e a migração
  (`user_version` 4 → 5) confirmida. Downtime de ~15 s; o app reconectou sozinho.

## [1.3.2] — 2026-11-08

### Corrigido (atualização automática)

- **A janela de atualização ficava muda quando o download falhava** (rede, hash, disco):
  mostrava o título e as notas, mas nenhum botão e nenhum motivo. Agora diz o que
  aconteceu e oferece "Tentar de novo". É o mesmo buraco das fases sem branch que
  quebrou a 1.3.0 — fechado nas fases `Pending` e `Failed`, que eram as duas que
  sobravam.

## [1.3.1] — 2026-11-08

### Corrigido (atualização automática)

A 1.3.0 publicou uma atualização que **não dava para instalar**: a setinha do canto
não aparecia e o botão do "Sobre" não fazia nada. Quem baixou ficou preso na versão
antiga sem nenhum aviso. Havia quatro caminhos para instalar e os quatro quebravam na
mesma fase:

- **A seta não aparecia**: o aviso usava `Order::Tooltip`, a única área do app com essa
  ordem — agora é `Order::Foreground`, como o painel de conexão, os avisos e as imagens.
- **O botão "Ver a nova versão" do Sobre não fazia nada**: ele só agia quando a versão
  tinha sido *detectada*. Como o app baixa sozinho em segundo plano, a fase já tinha
  mudado e o clique caía no vazio. Agora, com o instalador pronto, o botão instala.
- **A janela de atualização não tinha ação quando o instalador já estava pronto**:
  mostrava o título e as notas, mas nenhum botão. Agora oferece "Instalar agora".
- **Nada mostrava o download**: o instalador tem 72 MB e baixar leva minutos, mas o
  "Sobre" ficava calado sobre isso — parecia que o botão tinha morrido. Agora há barra
  de progresso com MB e porcentagem.

### Melhorado

- **A setinha chama atenção**: por 25 segundos ela balança devagar e pulsa um anel em
  volta, para o olho achar; depois fica parada e não gasta mais CPU.
- **A verificação automática passou de 2 h para 30 min**: quando uma versão sai com
  defeito, ela precisa circular rápido.

## [1.3.0] — 2026-11-08

### Adicionado

- **Arrastar canais e categorias na barra lateral**, como no Discord: pegue um canal (de texto
  ou de voz) e solte onde quiser — dentro do mesmo grupo para reordenar, ou em outro grupo
  (ou fora de todos) para mudar de lugar. Uma linha fina mostra onde vai cair, e o nome do
  canal vem junto com o ponteiro. Categorias também se arrastam, pelo cabeçalho, para trocar
  a ordem dos grupos. Quem não pode reordenar (qualquer membro) não pega nada: as linhas
  continuam normais.
  - Servidor: `POST /api/admin/categories/reorder` (nova; exige a lista de todas as
    categorias, cada id uma vez, em uma transação). O reordenamento de canais usa o
    `/api/admin/channels/reorder` que já existia.
  - Atenção: **o arraste de categorias precisa do hub atualizado**. Com um hub antigo o app
    avisa que não deu; o arraste de canais funciona com qualquer hub desde a v1.

## [1.2.2] — 2026-11-08

### Corrigido

- **Cargos criados no servidor não apareciam no perfil**: o cartão de perfil mostrava só o
  cargo do sistema (Dono/Admin/Moderador/Membro) e ignorava `User::role_ids`. Um membro com
  cargos customizados aparecia igual a um sem nenhum. O perfil agora desenha os cargos do
  servidor como pills coloridas, cada um com a cor que o cargo tem.
- **Ping da chamada era aproximação**: o card de conexão media o tempo de resposta de uma
  conexão TCP com o hub, que não é o caminho da voz. O RTT de verdade (do par ICE
  selecionado pelo LiveKit) agora é lido a cada 2 s e alimenta o "Ping médio", o "Último
  ping" e o gráfico. A medição TCP continua como reserva, e só roda quando o RTT de mídia
  não vem.

### Corrigido (desempenho)

- **A "IA máxima" caía sozinha por um falso positivo**: o primeiro quadro depois de carregar
  o DeepFilterNet é lento (aquecimento do modelo) e entrava na média de tempo por quadro.
  Com a carência de só 50 quadros, a média ainda estava envenenada quando o orçamento de
  5 ms era verificado, então a supressão mais pesada caía mesmo em máquinas que davam
  conta. Os 20 primeiros quadros de cada carregamento (e de cada reset) agora ficam fora
  da média, e a queda passou a registrar no log *quanto* o quadro levou — assim dá para
  distinguir defeito de máquina lenta.

## [1.2.1] — 2026-11-06

### Corrigido

- **`InviteId` não lia coluna SQLite `INTEGER`**: todo upload de convite falhava com
  `InvalidColumnType`. A coluna é `INTEGER PRIMARY KEY` (rowid) enquanto o id viaja como
  sua string decimal, então o `FromSql` passou a aceitar TEXT **ou** INTEGER.
- **`SoundId` com o mesmo problema**: o soundboard inteiro estava quebrado — upload de
  som falhava pelo mesmo motivo. Mesma correção no `FromSql`.

### Adicionado

- **Atualização automática, como no Discord**: o app verifica o feed sozinho a cada 2 h
  e, quando acha versão nova, baixa e verifica em segundo plano. A seta de atualização
  aparece no canto superior direito só quando o instalador já está conferido (hash +
  assinatura minisign); clicar instala. Antes a checagem só acontecia no boot e no
  clique manual, e a instalação disparava sozinha sem esperar o usuário.
- **Painel de conexão de voz**: clique no sinal ao lado de "Voz conectada" para ver a
  região, ping médio, último ping, taxa de perda de pacotes do uplink (medida a cada 2 s
  pelo LiveKit) e um gráfico de latência que rola.

### Corrigido (testes)

- Os quatro testes `ai_max_*` e `switching_across_all_three_levels_is_glitch_free`
  falhavam só em execução paralela: mediam o orçamento de CPU do worker, e a disputa
  por CPU com os outros testes fazia a cadeia cair legitimamente para "IA leve". Os
  testes agora usam `DfnShared::set_budget`, um hook que espelha o `set_slowdown` já
  existente, então julgam funcionalidade em vez de velocidade da máquina.

## [1.2.0] — 2026-11-04

### Mudado

- **O app agora se chama KumaCord**: título da janela, ícone na bandeja, atalhos, instalador
  (`KumaCord-<versão>-setup.exe` → `KumaCord.exe`) e todas as telas. O **servidor continua
  AkumaLabs** — é a comunidade que ele serve, e o cartão `OFICIAL` do launcher segue com esse nome.
  Quem já tem a versão antiga é atualizado no lugar: o instalador remove a instalação anterior
  (`AkumaLabs.exe`, atalhos e a entrada em "Aplicativos") sem tocar nos seus dados.
- **A cinemática inteira na abertura**: antes eram só 20 segundos do filme; agora a abertura toca
  **o vídeo completo (~3min50) em loop**, com a trilha inteira — e as duas param quando você clica
  em "Entrar no servidor". O filme e a música saem de dentro do exe e passam a viajar na pasta
  `intro\` ao lado do executável (instalador e `.zip` portátil já os levam), então o app em si
  continua leve para atualizar. Sem a pasta, o app abre normal, só sem a abertura.
- **O cartão do servidor não mostra mais o endereço/IP**: só o nome e o selo `OFICIAL`. O endereço
  continua fixo no código e é escolhido pelo launcher.

### Corrigido

- **A música da abertura parava nos primeiros segundos**: o vigia do dispositivo de som tratava
  uma faixa em loop (que "nunca termina", por definição) como aparelho travado e cortava o áudio
  aos 10 s. Agora ele mede o consumo real de amostras do mixer — um aparelho saudável toca a
  trilha inteira; só um aparelho que parou de consumir é fechado.

### Técnico

- Abertura entregue como frames WebP (960 px, 15 fps, filme inteiro) em `intro.pack`, lidos **sob
  demanda do disco** (o cabeçalho é lido uma vez; cada quadro é lido e decodificado na hora, numa
  thread própria), com duas texturas vivas no máximo. Nenhum decoder de vídeo novo no binário.
- `tools/intro/build.ps1` + `tools/intro/pack.py` regeneram os assets a partir do vídeo original
  (ffmpeg + Python), e `installer/release-assets.ps1` valida que eles existem antes de empacotar.
- Autotestes continuam recebendo um still do primeiro quadro (sem loop nem som).

## [1.1.9] — 2026-11-03

### Mudado

- **Launcher novo (estilo League of Legends)**: a tela de entrada virou uma abertura de verdade —
  a cinemática da comunidade roda em tela cheia ao fundo, com a marca no topo, o letreiro grande
  à esquerda e um cartão translúcido à direita. A música da abertura toca em loop (botão de som no
  canto) e **tudo para quando você clica em "Entrar no servidor"**. "Pular" deixa a abertura de
  lado na hora.
- **Um só servidor, já escolhido**: o launcher mostra o cartão do servidor oficial da AkumaLabs
  (`OFICIAL`), já preenchido — não existe mais lista de servidores nem campo de endereço na
  entrada. O campo aceita apenas um convite `vox1-...`.
- **Senha do servidor fora do fluxo**: o campo só aparece quando o servidor pede (senha errada,
  entrada salva sem senha ou convite fechado). Com ele vem o olho para mostrar a senha enquanto
  digita. Quem entra pelo convite nunca vê o campo.

### Adicionado

- Áudio da abertura com controle próprio: o alto-falante no canto silencia/liga e a escolha fica
  salva nas configurações (respeitando o volume local).
- A cinemática recomeça ao sair do servidor ("Trocar de servidor" ou logout): a abertura volta a
  tocar como na primeira vez.

### Técnico

- Vídeo entregue como 400 frames WebP (960×540, 20 fps, ~20 s) num pacote embutido no binário —
  sem decoder de vídeo novo; decode em thread própria, uma textura viva por vez.
- Música decodificada (symphonia) e tocada em loop pelo mixer, com saturação e parada limpa.
- Autotestes recebem um still do primeiro quadro (sem loop nem som) e o gate volta a aceitar os
  hubs de dev via modo de teste.
- Delta de auditoria de segurança: `SECURITY-AUDIT-2026-11-03.md`.

## [1.0.10] — 2026-10-28

### Mudado

- **Categorias de canais (Discord-style)**: canais de texto e voz agora podem ser agrupados
  em categorias colapsáveis na barra lateral, cada uma com cor própria. O dono e admins
  criam categorias em *Configurações do servidor → Cargos*; as categorias aparecem para
  todos.
- **GIF animado como avatar de perfil**: o hub armazena GIFs como estão (sem
  re-encodificar), então GIFs animados funcionam como avatar de perfil e banner de perfil.
- **Banner de perfil**: cada usuário pode ter um banner (imagem ou GIF) no topo do perfil,
  visível no popout do perfil. O dono/admin define em *Configurações do servidor →
  Membros e cargos*.

### Adicionado

- **Botão direito em uma pessoa**: agora inclui **Mencionar** (joga @nome no chat),
  **Copiar ID** (útil para devs e moderação) e **Banir...** (abre diálogo com motivo;
  banido não entra mais nem com senha/convite).
- **Pou p de atualização redesenhado**: espelho do "What's New" do Discord — modal de
  480px, margens de 24px, versão em pílula blurple, notas em card escuro com scroll,
  rodapé com botão blurple primário e fantasma discreto. O aviso-banner também trocou:
  cartão escuro `#111214` sem faixa, sem brilho.
- **Menu de contexto escuro**: fundo quase-preto `#111214`, itens com hover `#4E5058`
  arredondados como os do Discord, largura fina (~220 px).

### Corrigido

- O botão de atualização não aparecia em telas pequenas.
- A assinatura do instalador NSIS não era reconhecida no Windows 11 (caminho absoluto).

## [1.0.9] — 2026-10-27

### Mudado

- **Os menus ficaram do Discord de verdade**: fundo quase-preto `#111214` (antes um bloco
  cinza claro que parecia "quadrado" em cima do dark novo), itens com hover `#4E5058`
  arredondados como os deles, e largura fina (~220 px, a medida do menu do Discord).

- **O botão direito numa pessoa agora é o do Discord**:
  - **Perfil** (era "Ver perfil"), **Mencionar** (novo — joga o @nome no chat),
    **Mensagem** (era "Enviar mensagem"), Ligar, Copiar nome de usuário.
  - **Banir...** agora também vive aqui (com o diálogo do motivo), para quem pode banir —
    antes só existia no painel de membros.
  - **Copiar ID do usuário** no rodapé, como o modo desenvolvedor deles.
  - A ordem das seções segue a deles: perfil → voz → transmissão → câmera → moderação →
    bloqueio → ID.

## [1.0.7] — 2026-10-27

### Mudado

- **A cara do Discord**: a paleta inteira do app agora é a do client oficial — o chat
  `#313338`, a lateral `#2B2D31`, o rail `#1E1F22`, os textos `#DBDEE1`/`#949BA4`, os
  botões `#4E5058` e o **blurple `#5865F2`** de marca nos lugares de ação (falar,
  botão primário, menções), com os passos oficiais de hover `#4752C4` e pressed
  `#3C45A5`. O navy/dourado antigo fica no histórico do git.

### Corrigido

- **O editor de permissões**: cada permissão é uma linha inteira (nome e explicação à
  esquerda, caixa de marcar à direita, como no Discord), com widgets nativos — nada de
  desenho manual que quebrava o visual.
- **O editor de "Cargos..." da pessoa** ganhou o mesmo tratamento: ponto da cor, nome e
  a caixa de marcar, nativos e legíveis.
- **A tela de atualização** está mais larga (560 px) e arejada, e o botão de atualizar
  agora é o botão primário blurple com texto branco, como o resto do tema.

## [1.0.6] — 2026-10-27

### Adicionado

- **Cargos custom, estilo Discord**: a aba **"Cargos"** das Configurações do servidor cria,
  edita e apaga cargos com **cor, ordem e 21 permissões** (ver canais, enviar, anexos,
  reações, voz completa, apagar mensagens, moderar a voz, banir, gerenciar canais/convites/
  cargos/badges, registro, senhas e Administrador). Eles **somam** poder em cima dos cargos
  fixos (Membro/Moderador/Admin/Dono).
- **Dar cargos a alguém**: no menu "⋯" da pessoa, em "Membros e cargos" → "Cargos..." —
  o cargo mais alto pinta o nome dela na lista (e um pontinho da cor aparece na linha).
- Tudo sincronizado ao vivo (`CustomRolesChanged` + `UserUpdated`), e cada criação, edição,
  exclusão e atribuição entra no **registro de moderação**.
- **Ninguém concede o que não tem**: um cargo só carrega as permissões que quem o criou
  já tinha (a regra do Discord), e as permissões declaradas de badges e ban agora são
  honradas de verdade na porta do servidor — não só na interface.

### Corrigido

- Segurança (auditoria da superfície nova): os endpoints admin de badges e ban validam a
  permissão específica, e a criação/edição de cargos é limitada aos bits do criador.

## [1.0.5] — 2026-10-27

### Adicionado

- **Sistema de banimento, estilo Discord**:
  - "Banir..." no menu ⋯ de cada membro (Dono/Admin, respeitando a hierarquia: ninguém
    se bane, ninguém bane o Dono, Admin só quem está abaixo). Um diálogo pede o motivo.
  - A pessoa banida **não entra mais**: o login recusa com o motivo ("Você foi banido
    deste servidor..."), e senha, convite ou dispositivo lembrado não contornam — a
    banimento apaga sessões e tokens na hora.
  - Se estiver online, recebe o aviso ao vivo e sai (da voz também) no mesmo instante.
  - "Remover banimento" na linha da pessoa (pill vermelha "Banido" com o motivo), e
    tudo que acontece fica no registro de moderação.

### Corrigido

- **O botão de badges que sumia** no painel de membros: o editor de badges mudou para o
  menu ⋯ ("Badges..."), onde nenhum layout consegue escondê-lo, e a fileira de badges da
  linha agora mostra no máximo três (o card de perfil mostra todas).
- Compatibilidade: o campo `flags` do protocolo é aditivo — um membro sem badges
  serializa exatamente como antes, e um cliente antigo ignora o campo novo.

## [1.0.4] — 2026-10-27

### Adicionado

- **Badges de perfil, estilo Discord**:
  - O protocolo ganha `flags` por usuário: um bitfield que o servidor preenche com as
    regras automáticas (badge de **Staff** para o dono, a escada de **tempo de casa** —
    1, 3, 6, 12, 24, 36, 60 e 72 meses — e **Primeiros Membros** para as 100 primeiras
    contas) somadas às **badges que o dono concede à mão** para quem ele quiser.
  - Editor de badges no painel "Membros e cargos": botão de medalha em cada membro,
    com o catálogo completo (Staff, Parceiro, Moderador, HypeSquad e as três casas,
    Caça-Bugs, Dev verificado/ativo, Primeiros Membros, Missão e cada nível de tempo
    de casa). Toda concessão vira uma linha no registro de moderação e aparece para
    todo mundo na hora.
  - O cartão de perfil mostra a fileira de badges com nome e história em cada uma
    (o padrão do Discord: até 6 na fileira e um "+N"), e o "Membro desde" ganha o
    ícone do tempo de casa — **com brilho dourado quando o nível acabou de subir**.
  - A arte é o conjunto clássico de badges (veja `THIRD-PARTY-NOTICES.md`).

### Corrigido

- O servidor agora instala o provedor criptográfico do rustls no arranque de verdade:
  antes, uma requisição de preview de link podia derrubar o processo quando o app
  (que usa o mesmo `reqwest`) não estava no grafo de compilação.

## [1.0.3] — 2026-10-26

### Adicionado

- **Instalador e atualização automática** (o modelo do KumaDrive, nativo em Rust):
  - Novo instalador NSIS per-user (`AkumaLabs-<versão>-setup.exe`) — instala sem
    administrador, atalho no Menu Iniciar e desinstalador no "Adicionar ou remover programas".
  - O app verifica atualizações na inicialização (silencioso) e em
    **Configurações → Sobre → Verificar atualizações**.
  - Aviso de nova versão em **qualquer tela** (banner persistente, não é toast) e
    tela de atualização com par de versões, novidades da release e progresso do download.
  - Segurança do fluxo: o instalador baixado é validado por **SHA-256 + assinatura
    minisign** com a chave pública compilada no app (a privada vive só como secret do
    GitHub Actions) — assinatura inválida não instala, ponto.
  - GitHub Actions compila, empacota, assina e publica a release a cada tag `v*`
    (workflow `release.yml`), anexando `latest.json` — o feed que o app consulta.
- O zip portátil continua disponível (sem atualização automática).

### Corrigido

- `AkumaLabs.icns` (ícone macOS) regenerado com os campos de tamanho no big-endian
  exigido pelo formato Apple — o anterior era inválido e não carregava.
- Novo teste estrutural valida o `.icns` e o `.ico` a cada `cargo test` (os PNGs
  já eram validados).

## [1.0.2] — 2026-10-25

    /// KumaCord: primeira distribuição AkumaLabs

- Client rebrandado para **AkumaLabs**: logo própria (PNGs/ICO/ICNS), wordmark,
  pastas de dados (`%APPDATA%\AkumaLabs`), tray, ícones do Windows.
- Client **travado no servidor oficial**: sem campo de endereço e sem aba de
  hospedar; convites `vox1-...` carregam só o token (o endereço é sempre o fixo
  compilado em `app/src/brand.rs`).
- Servidor renomeado para `kumacord-server`; deploy em **Docker/Portainer**
  (Dockerfile multi-stage + compose), LiveKit 1.13.7 pinado com SHA-256 por arquitetura.
- Endurecimento da auditoria pré-release: `server_password` **gerada no primeiro
  boot** (vazio = opt-in explícito de servidor aberto, com aviso), segredos em
  `./data` criados `0600` + umask `0027` no container, usuário do container fixado
  (`KUMACORD_UID`), diagnóstico do servidor sem referências a scripts removidos,
  SECURITY.md/README reescritos para a realidade da distribuição.
- Arquivos de logo do concord (não cobertos pela licença MIT) removidos;
  LICENSE mantém os créditos do upstream.

## [1.0.1] — upstream (concord, de Cezar Callado)

- Rebrand de voxhub para concord, ícones, assinatura e migração de pastas.
- Convites, canais privados, senhas pessoais (item 12), proteção anti-downgrade.

## [1.0.0] — upstream (voxhub)

- Lançamento inicial: voz, tela (Go Live), chat, câmeras, convites, cargos.
