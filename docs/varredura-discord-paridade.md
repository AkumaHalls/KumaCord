# Varredura Discord × AkumaLabs — inventário completo de paridade

> Gerado em 27/10/2026 a partir da engenharia reversa do Discord instalado (bundles
> do client 1.0.9265, com o tool REA), do meowcord (fork AGPL de referência) e do
> nosso código. **Meta: clone do Discord, mas nosso.** A ÚNICA exceção sagrada:
> **compartilhamentoamento de tela (Go Live) — nosso é melhor e fica intacto.**
>
> Status: ✅ temos · 🔨 em andamento · ❌ falta. Esforço: P (pequeno) · M (médio) · G (grande).

## 1. Canais e salas

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Canais de texto e voz | ✅ | — | Completo (criar/renomear/reordenar/apagar/pública-privada) |
| **Categorias de canais** (os headers colapsáveis do Discord) | ✅ | — | Desde a v1.1; colapso consertado na v1.5 (id estável do egui), persistido em settings, e na v1.6 a **intercalação real**: categoria entre dois canais soltos, arrastando nos dois sentidos |
| **Tópico do canal** (descrição em cima) | ✅ | — | Editável no editor de canal; uma linha cinza no header do chat |
| Overwrites por canal (permissão diferente num canal só) | ❌ | G | Depende do S4 (cargos) estar fechado |
| Slowmode (intervalo entre mensagens) | ❌ | P | `rate_limit_per_user` no canal + enforcement no hub |
| Canal NSFW / bloqueio por idade | ❌ | P | Flag + confirmação |
| Eventos do canal (o "events" do Discord) | ❌ | G | Fora do escopo comunitário? Avaliar |

## 2. Mensagens

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Markdown (negrito/itálico/spoiler/citação/`code`) | ✅ | — | v2.1: spoiler `\|\|...\|\|` (placa escondida até o clique, estado no egui temp) e citação `> ` (linhas `> ` com barra contínua, recuo e tinta de citação; spans no `Palette`); parser puro em `app/src/markdown.rs`, pintura em `chat_extras.rs::message_text` — o básico (emoji colorido, links, menções) veio junto |
| **Editar mensagem** (com a tag "(editada)") | ✅ | — | v2.1: `ServerFeatures::edit`/`ChatFeatures::edit`; hub com `POST /api/messages/{id}/edit` e `POST /api/dms/{id}/messages/{id}/edit` (só o autor, 1–4000 caracteres no DM, recriptografa se selado), evento `MessageEdited`/`DmMessageEdited`; UI com "Editar mensagem" no menu/hover, barra "Editando mensagem" com ✖, Enter salva (sem `/calladex`), Esc cancela, tag "(editada)" no header |
| **Fixar mensagem** (pin) | ✅ | — | v2.1: `ServerFeatures::pin`/`ChatFeatures::pin`; `POST /api/messages/{id}/pin` (exige `DELETE_MESSAGES`) e `POST /api/dms/{id}/messages/{id}/pin`, `GET .../pins`, máximo 50 (`PINS_MAX`, 409), eventos `MessagePinned`/`DmMessagePinned`; botão 📌 no header abre o painel "Mensagens fixadas" (clique salta para a mensagem), "Fixar/Desafixar mensagem" no menu e no hover, 📌 nas fixadas |
| Apagar a própria mensagem | ✅ | — | Canais e DMs |
| Apagar mensagem de outro (moderação) | ✅ | — | Moderador+ |
| Responder (quote) | ✅ | — | v0.8 |
| Menções @user e @everyone | ✅ | — | v0.8 |
| Reações | ✅ | — | v1.0 + picker novo (1.0.5) |
| Anexos (imagens/arquivos) | ✅ | — | Com compressão própria |
| **Emoji picker colorido + categorias + frecency** | ✅ | — | 1.0.5 (Twemoji, 271) |
| **Emojis do servidor** (custom, a galera usa o que você subiu) | ✅ | — | v1.8: upload/rename/delete no admin, PNG 128×128, `:nome:` no texto e nas reações, aba "Servidor" no picker |
| **GIFs no chat** (busca embutida) | ❌ | M | Proxy no hub (key opcional) + aba no picker |
| Stickers | ❌ | M | Packs do servidor |
| Threads (ramos de conversa) | ❌ | G | Avaliar se a comunidade pede |

## 3. Mensagens diretas

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| DM 1:1 + chamada de voz/vídeo | ✅ | — | Completo |
| **Remover conversa da lista** ("Fechar conversa") | ✅ | — | v2.1: `ServerFeatures::dm_close`; `POST /api/dms/{id}/close` grava `lo_closed`/`hi_closed` (a lista do hub omite o lado fechado; nova mensagem ou abrir de novo zera); "Fechar conversa" no menu do header da DM (`context_menu.rs::Id::CloseDm`) |
| **Excluir conversa (só a minha cópia)** | ✅ | — | v2.2: `ServerFeatures::dm_delete`; `POST /api/dms/{id}/delete` sobe `lo_cleared_id`/`hi_cleared_id` até o último id, zera a lista do meu lado e filtra histórico, fixadas, prévia e não lidas; a outra pessoa mantém tudo; "Excluir conversa..." no mesmo menu com confirmação (`context_menu.rs::Id::DeleteDm`) |
| Bloquear pessoa | ✅ | — | v0.8 |
| DM em grupo (3+) | ❌ | G | Protocolo novo (multi-participante) |

## 4. Voz e vídeo

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Salas de voz, câmera, mute/deafen | ✅ | — | — |
| **Go Live (compartilhar tela)** | ✅ **SAGRADO** | — | **Nosso é melhor: NÃO MEXER** |
| Mover membro entre salas (drag/menu) | parcial | P | `move` existe no hub; falta o drag na UI |
| "Chamar" alguém na sala (ring) | ❌ | P | O call dos DMs tem; falta o ring no canal de voz |
| Entrar mudo por padrão (config) | ❌ | P | Uma setting + o `muteOnJoin` do fluxo de conexão |
| Salas de palco (stage) | ❌ | G | Avaliar demanda |
| Som de entrada/saída de sala | ✅ | — | Soundboard cobre parte; validar |

## 5. Perfil

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Nome de exibição, "Sobre mim", cor de destaque | ✅ | — | v0.6 |
| Status custom + presença (Ausente/Não perturbe/Invisível) | ✅ | — | — |
| **Badges de perfil (catálogo, tenure com brilho, editor admin)** | ✅ | — | 1.0.4/1.0.5 |
| **Avatar animado (GIF)** | ✅ | — | v1.6: `?anim=1` + `User::avatar_animated`; o hub guarda o container limpo (`strip`) além do still |
| **Banner de perfil** (imagem/GIF atrás do card) | ✅ | — | v1.6: `banner.rs` (tabela `banner_blobs`), caixa 600x240, mesma bifurcação de animação |
| Efeitos/nomeplate (os cosméticos animados) | ❌ | G | Pós-GIF, se rolar |

## 6. Cargos e permissões ✅ (S4 fechado na v1.8)

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Cargos fixos (Membro/Moderador/Admin/Dono) | ✅ | — | Matriz no proto, aplicada pelo hub |
| **Cargos custom com cor, ordem e permissões** | ✅ | — | v1.8: CRUD no hub (hierarquia por `position`) + editor no app |
| **`@everyone` editável (a base do servidor)** | ✅ | — | v1.8: máscara aditiva; limpar um bit vale para todos |
| Nome colorido pelo cargo mais alto (chat/lista/card) | ✅ | — | v1.8: chat, membros, painel de voz, card e menu |
| Pílulas de cargos no card do perfil | ✅ | — | Fixo + todos os custom |
| Overwrites por canal (herdado do S4) | ❌ | G | Único item restante da seção |

## 7. Moderação

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Silenciar servidor, desconectar, mover, encerrar Go Live | ✅ | — | — |
| **Banir / remover banimento (com motivo)** | ✅ | — | 1.0.5 |
| **Kick** (sai, mas pode voltar sozinho) | ❌ | P | Meio-caminho do ban: apaga sessões, sem a linha `banned` |
| **Timeout** (silêncio temporário, "MODERATE_MEMBER" deles) | ❌ | P | `until_ms` no user + enforcement |
| Registro de moderação | ✅ | — | Todas as ações acima |

## 8. Configurações do servidor

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Nome, dono, senha, convites (criar/revogar/expiração) | ✅ | — | — |
| **Ícone/verão do servidor** | ❌ | P | Uma imagem (mesma infra de avatar) |
| Region/qualidade de voz | n/a | — | Self-hosted decide sozinho |

## 9. Notificações

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Não lidas por canal, menções, alertas de som, taskbar | ✅ | — | — |
| Silenciar UM canal específico | ❌ | P | Uma lista de ids no settings |

## 10. Estética ("a cara do Discord") 🔨

| Feature | Status | Esforço | Nota |
|---|---|---|---|
| Paleta dark do Discord (blurple #5865F2, cinzas #313338/#1E1F22, texto #DBDEE1) | ✅ | — | Tokens em `theme.rs`: `ABAJUR` #5865F2, `PAREDE` #313338, `NOITE` #1E1F22, `RISCO` #3F4147, `MOVEL` #4E5058, `NEVOA` #949BA4, `TEXTO` #DBDEE1, `GIZ` #F2F3F5, `MENU` #111214 |
| Superfícies na ordem do Discord (o chat é o claro, os painéis em volta são o escuro) | ✅ | — | v1.6: `CHAT` #313338 no centro, `PAINEL` #2B2D31 na sidebar/membros/aviso, `NOITE` #1E1F22 no rail e no palco. Antes estava invertido (sidebar mais clara que o chat) |
| Raios de canto medidos no bundle | ✅ | — | v1.6: `ROW` 12 (`CHANNEL_ITEM_RADIUS`), `COMPOSER` 24 (`CHAT_INPUT_BORDER_RADIUS`), controle 8 (`CONTROL_CHECKBOX_BORDER_RADIUS`) |
| Hovers, pílulas, popups no estilo | parcial | P | Kit próprio já é perto; ajustar com a paleta |
| Tooltips com delay/posição (como os deles) | parcial | P | O kit de tooltip da fila |

---

## Ordem proposta (pelos seus pedidos + impacto)

1. ✅ **S4 cargos com permissões** (fechado na v1.8; falta só overwrite por canal)
2. ✅ **Editar mensagem** + **fixar** (v2.1)
3. ✅ **Apagar conversa DM** ("Fechar conversa" v2.1; "Excluir conversa" v2.2)
4. ❌ **Kick** + **timeout** (P, completam a moderação)
5. ❌ **Tema Discord** (P visual)
6. ❌ **Categorias de canais** (M, pedido explícito)
7. ✅ **GIF avatar + banner** (v1.6)
8. ❌ **Tópico de canal** + **slowmode** + **silenciar canal** (P cada)
9. ❌ **GIFs no chat** (M) → depois **emojis do servidor** (M) → **stickers** (M)
10. ❌ **Ícone do servidor** (P) → depois o resto da lista (G: threads, DM grupo, stage)

---

## 11. Sessão 2026-11-11 — correções em execução (evidência REA, client 1.0.9267)

Nova extração do Discord instalado via REA (`npx rea-agents analyze-javascript-application`
sobre `core.asar` + renderer do cache Chromium). **Corrige o status stale da linha 15 deste
doc: categorias EXISTEM no KumaCord desde a v1.1 (`ChannelCategory` em `vox-proto`, header
colapsável em `app/src/sidebar.rs`) — o problema é que o toggle está quebrado e a ordenação
é frágil.**

### 11.1 Modelo do Discord (evidência do renderer)

- `ChannelType`: `GUILD_TEXT=0`, `GUILD_VOICE=2`, `GUILD_CATEGORY=4`, `GUILD_ANNOUNCEMENT=5`,
  `GUILD_STAGE_VOICE=13`, `GUILD_FORUM=15`.
- Categoria **é** canal (`type=4`, `parent_id=null`); canais soltos também `parent_id=null`.
- **Uma única sequência de `position`** por guild cobrindo categorias e canais; o cliente
  reordena com **um** batch: `PATCH /guilds/{id}/channels` com `[{id, position, parent_id}]`.
  Dentro de uma categoria, os filhos ordenam por `position` relativo.
- Campos de canal: `name, topic, bitrate, user_limit, rate_limit_per_user, nsfw,
  permission_overwrites, parent_id, position, rtc_region`. Criação:
  `{type, name, permission_overwrites: [], parent_id, topic}`.
- **Colapso de categoria persiste** entre sessões (`CategoryCollapseStore`,
  `persistKey: "collapsedCategories"`; categoria de voz tem store próprio).
- **Detecção de jogo**: catálogo `/games/detectable` (`executables:[{os,name}]`, `patterns`) +
  **polling nativo de processos** (win32; sem título de janela). Match por basename do
  executável, depois últimos dois segmentos do path.
- Atividade: `ActivityType PLAYING=0`; `{application_id, name, details, state, type, timestamps,
  assets, party, secrets}`; reporte `POST /activities`.

### 11.2 Nossos bugs (mapeados no código)

| Onde | Problema |
|---|---|
| `hub/src/db.rs:615` `reorder_channels` | reescreve `position 0..n` da lista de canais |
| `hub/src/db.rs:931` `reorder_categories` | reescreve `position 0..n` da lista de categorias |
| `hub/src/admin.rs` | dois endpoints separados — **cada reorder destrói a intercalação** entre categoria e canal solto |
| `app/src/sidebar.rs:274` | toggle de colapso não funciona (bug em diagnóstico ativo) |
| `app/src/app.rs:509` | `category_open` volátil — some ao reiniciar |
| `vox-proto/src/lib.rs:837` | `Channel` sem `topic/bitrate/user_limit`; `ChannelKind` só Text/Voice; sem troca de tipo |

**Resolvidos (v1.5):** os dois endpoints separados deram lugar a um único
`POST /api/admin/structure` atômico (`hub/src/admin.rs`), que reescreve as posições densas numa
transação e anuncia `ChannelsChanged` + `CategoriesChanged` juntos. O toggle de colapso usa id
estável do egui (`Rect::from_min_size` + `Id::new`), o que era a causa do clique engolido. O
`category_open` passa a ser lido/escrito em settings. `Channel` ganhou `topic`, `bitrate` e
`user_limit`. Resta de fora, por decisção: overwrite por canal e slowmode.

**Resolvidos (v1.6) — a intercalação:** o servidor já escrevia UMA sequência de `position`
compartilhada por categorias e canais soltos (`hub/src/db.rs` `reorder_structure` numera `top`
`0..n` nas duas tabelas, e uma migração garante que os ids nunca colidem), mas o cliente jogava
essa ordem fora: `SidebarPlan` carregava duas listas — todos os canais soltos primeiro, todas as
categorias depois. Uma categoria nunca podia ficar entre dois canais, não importando o que o
servidor dissesse. Agora é uma lista só (`enum TopItem { Channel, Category }`), ordenada por
essa sequência, e o arrastar aceita categoria↔canal nos dois sentidos: soltar um canal SOLTO
sobre o header de uma categoria o torna solto naquele slot; soltar sobre um canal dentro da
categoria continua entrando nela (o gesto comum do Discord). De brinde, "Colapsar/expandir todas
as categorias" no menu do servidor (atalho do Discord, um clique em vez de N).

### 11.3 Decisões de arquitetura

1. **Manter** `ChannelCategory` como entidade própria (tem `color`, feature nossa).
2. **Uma única sequência `position`** compartilhada por categorias e canais soltos; canais
   dentro de categoria ordenam por `position` relativo entre si. Espelha o Discord sem migrar
   categoria para `kind=4`.
3. **Um endpoint de reorder atômico** com a ordem completa (categorias + canais soltos +
   ordem interna de cada categoria), aplicado numa transação. Substitui os dois endpoints no
   DnD da sidebar; os antigos ficam (compat com app velho).
4. **Feature flag em `Ready`** no padrão `ChatFeatures` para clientes antigos.
5. **Atividade efêmera** (não persistida, como `auto_away`), anunciada pelo `announce_presence`
   existente; some ao desconectar.

### 11.4 Checklist de execução

Backend (proto/hub/db)
- [x] `Activity {name, started_at_ms}` em `vox-proto` + campo em `PresenceChanged`
- [x] `PresenceEntry.activity`, `set_activity`, `event`/`is_default` atualizados (hub)
- [x] `PUT|DELETE /api/me/activity` com rate limit do padrão `RateWindow`
- [x] Colunas `topic`, `bitrate`, `user_limit` em `channels` + migração
- [x] `POST /api/admin/channels/{id}` (editar: nome, tópico, bitrate, user_limit)
- [x] `POST /api/admin/structure` (reorder unificado, transação única)
- [x] Feature flags em `Ready` (`ServerFeatures`: `structure_reorder`, `channel_extras`, `activity`)

App (cliente)
- [x] Detector de jogo Windows (Toolhelp32) + catálogo enxuto; poll ~5s, só anuncia mudança;
      toggle nas settings ("Detectar o jogo aberto")
- [x] `ProfileCmd::SetActivity` + `on_presence_changed` guarda atividade
- [x] Render "Jogando X": card de perfil, membros online, painel de voz, meu card
- [x] Colapso de categoria: consertado (id estável) + persistido em settings
- [x] v1.6: UMA lista de top-level (`TopItem`), então categoria fica ENTRE canais soltos; o
      arrastar aceita categoria↔canal (canal solto sobre header = solto naquele slot)
- [x] v1.6: "Colapsar/expandir todas as categorias" no menu do servidor
- [x] v1.6: superfícies na ordem do Discord (`CHAT` no centro, `PAINEL` em volta) + raios
      medidos no bundle (`ROW` 12, `COMPOSER` 24, controle 8)
- [x] Menu de contexto em canal/categoria: editar, excluir, convidar, marcar como lido,
      criar texto/voz. **Mover** é pelo arrastar na sidebar (não há item de menu), e pelo
      submenu "Mover para" para membros de voz.
- [x] Criação rápida na sidebar ("+" por categoria, "Criar categoria..." no menu do header)
- [x] Tópico do canal no header do chat; configs de voz (user_limit/bitrate) no editor

Verificação
- [x] `cargo test -p voxhub-app --bin KumaCord` = 340 passed; hub 304; proto 77
- [x] revisão `ecc:rust-reviewer` nas mudanças de hub/proto (4 achados fechados)

### 11.5 O ponteiro que virava cursor de texto (relevado: "o ponteiro muda pra como se fosse digitar texto")

O menu de presença do painel "você" funcionava, mas ao chegar com o mouse sobre o avatar para
abri-lo o ponteiro virava I-beam. Não era o menu: era o egui.

**Causa raiz:** `egui-0.36.2` liga `interaction.selectable_labels = true` por padrão
(`style.rs:1489`), e `Label` sem `.selectable(false)` cai nisso (`widgets/label.rs:308`). Um label
selecionável, em hover, pede `CursorIcon::Text` (`text_selection/label_text_selection.rs:541`) — e
`PlatformOutput::cursor_icon` é **sticky entre frames** (`data/output.rs:246`, "sticky between
frames"). Somando: qualquer label da sidebar (um nome de canal, por exemplo) deixava o I-beam
marcado, e o ponteiro continuava com ele sobre o widget seguinte que não define cursor — o avatar
do painel "você", que é um `allocate_exact_size` cru (`avatars.rs:678`).

**Correção:** uma linha em `app/src/theme.rs` — `s.interaction.selectable_labels = false`. Nenhum
lugar do app pedia `Label::selectable(true)` (há vários `.selectable(false)` explicitos só para
escapar do I-beam), então nada se perdeu. O chat, onde copiar um treco importa, pede a seleção de
volta, explícito: `chat_extras::text_part` e a closure do `rich_line` usam
`ui.add(Label::new(t).selectable(true))`. De brinde, `Hyperlink` (`widgets/hyperlink.rs:56`) também
lia o default: links deixam de ser selecionáveis e seguem apontando com a mão, como no Discord.

Teste que trava: `theme::tests::a_label_does_not_take_the_text_cursor_and_it_does_not_outlive_the_label`
(duas frames: label sob o ponteiro, depois um widget sem cursor — nenhuma das duas pode ser `Text`).

### 11.6 Auditoria de segurança antes do push (skill `security-audit`, modo guiado)

Dois agentes de revisão focados, um por superfície nova: `hub/src/banner.rs` + as 3 rotas em
`hub/src/api.rs:79-82` + as constantes/doc em `vox-proto`, e o caminho de decodificação de bytes
não-confiáveis. Somente leitura — nada foi construído, executado ou sondado.

**Achado confirmado e corrigido (medium, memória):**
`has_transparency` era chamada antes do resize, sobre a imagem decodificada inteira. Os limites
do decoder (`linkpreview/thumb.rs:46-53`: `max_alloc = 160 MB`, `MAX_PIXELS = 20_000_000`) cobrem
só o buffer do decoder — não uma segunda cópia dele. `to_rgba8()` sobre um `ImageRgba8` é um
`clone` do buffer inteiro: 80 MB de fonte + 80 MB de clone + o corpo do upload, por decode em voo,
com `MAX_CONCURRENT_DECODES = 2` → ~336 MB de pico, a cada janela de rate limit
(`BANNER_RATE_LIMIT = 5` / `BANNER_RATE_WINDOW_SECS = 600`), por qualquer membro autenticado.
Em instância pequena é OOM que derruba o hub inteiro.

Correção, duas partes, no último ponto de decisão confiável:
1. a decisão de transparência mudou para **depois** do resize, onde o buffer é no máximo
   600x240x4 = 576 KB (banner) / 256x256x4 = 256 KB (avatar);
2. as duas layouts que já *são* a resposta (`ImageRgba8`, `ImageLumaA8`) são lidas no lugar, sem
   cópia — era exatamente o caso que pagava.

Preço aceito e documentado no código: uma imagem cuja única transparência não sobreviva ao
Lanczos3 passa a ser JPEG. Diferença cosmética num upload já degenerado, não um controle
atravessado. `avatar.rs` tinha o padrão idêntico e recebeu o mesmo par de correções.

Teste que trava: `banner::tests::a_transparent_banner_bigger_than_the_box_still_lands_as_png`
(1600x640, metade transparente → ainda PNG, ainda transparente depois de caber na caixa).

**Fechado na revisão (era `needs_validation`, virou garantia):** o hub gravava a animação sem
decodificar o que guardava. `keep_animation` verificava os bytes **crus** e armazenava a saída
limpa do `strip` sem re-verificar; o irmão (`attachments/validate.rs:119,128,134`) faz as duas.
Reestruturado: `strip` primeiro, e `verify_animation` roda sobre o container **limpo** — que é o
que chega ao banco e a cada cliente que abre o perfil. De brinde, metade do trabalho de decode
(uma decodificação em vez de duas).

**Rejeitado com motivo (não era achado):** path/traversal e injeção por id/version
(`Path<UserId>` casa um segmento, todo SQL é parametrizado, `version` sai de
`hex(&Sha256::digest[..6])` = 12 hex, `mime` só de `Kind::mime()` ou constantes — sem SVG, sem
XSS armazenado); race no rate limit (expurgo→compara→push sob um único guarda de Mutex com
recuperação de poison, sem TOCTOU); membro comum chamando `remove_banner`
(`admin::moderation_target` exige `can_moderate()` **e** `outranks` estrito, rejeita auto-alvo, e
`me.role` é `effective_role`, que colapsa para Member com senha pendente → fail-secure); falta de
auth (`Authed` / `AuthUser` em todas as rotas); `?v=` gigante (`max_buf_size(64 KB)` no builder
HTTP/1); fila ilimitada no semáforo (tetada por `max_conns = 1024` / `max_conns_per_ip = 128` +
`request_timeout` de 120 s); vazamento 404 vs 403 (`get_banner` é 404 indistinguível); EXIF
sobrevivendo (o still é re-encode do zero, `banner.rs:440-455` prova que comentário e EXIF saem,
`INSERT OR REPLACE` reescreve todas as colunas então um still depois de uma animação zera
`anim`/`anim_mime`).

**Duas notas de doc, corrigidas:** `vox-proto` documentava `?size=` no banner (o campo não
existe — um banner tem um tamanho só) e `profile.rs:140` tinha um intra-doc link quebrado
(`crate::PresenceEntry` não existe no crate).

**Não coberto (ficou registrado, não é achado):** nada foi executado — sem build sob carga, sem
fuzz dos decodificadores, sem teste de concorrência. Fora do código: TLS, proxy reverso, sidecar
LiveKit, segredos em `config.toml`, permissões e backup do SQLite, e se `Limits` é sobrescrito
abaixo dos defaults. O lado do app (`app/**`) e o fan-out do broadcast não foram auditados.

**Verificação:** hub 164 + 12 + 6 + 7 + 3 + 6 + 11 + 13 + 11 + 4 testes, 0 falhas;
`vox-proto` 77 passed, `cargo doc` sem links quebrados.

## 12. Sessão 2026-11-19 — cargos e emojis com paridade FUNCIONAL

O feedback que abriu a sessão: "tem várias funções implantadas mas nada funciona como deveria
igual ao Discord". O diagnóstico confirmou: a matriz de permissões existia **só na UI**; o hub
não checava bit nenhum, então limpar uma permissão não mudava nada de verdade. Emojis do
servidor não existiam de ponta a ponta e a reação com `:nome:` era recusada com `400`.

### 12.1 Modelo (o mesmo do Discord, sem deny)

1. A escada fixa continua acima de tudo: `Member < Moderator < Admin < Owner`; Owner/Admin já
   têm `GRANTABLE` inteiro e um cargo custom nunca tira poder deles.
2. `@everyone` é a **base editável**: todo mundo começa com ela.
3. Cargos custom só **somam** bits (`allow`), na ordem de `position` (empate pelo id).
   `ADMINISTRATOR` implica todos os bits.
4. Não há deny por cargo: tirar um poder de alguém = limpar o bit no `@everyone` e devolvê-lo
   aos cargos que devem ter. É o modelo aditivo do Discord reduzido ao que o nosso editor
   expõe; overwrite por canal fica para depois.

### 12.2 Onde o hub passou a mandar (e antes não mandava)

| Caminho | Bit | Resposta |
|---|---|---|
| `POST /api/channels/{id}/messages` | `SEND_MESSAGES` (+`ATTACH` com anexo) | `403 ERR_NO_SEND_MESSAGES` / `ERR_NO_ATTACH` |
| `ClientEvent::SendMessage` (WebSocket) | `SEND_MESSAGES` | `ServerEvent::Error` com o mesmo código |
| `POST /api/messages/{id}/reactions` e o de DM | `REACT` | `403 ERR_NO_REACT` |
| `POST /api/attachments` | `ATTACH` | `403 ERR_NO_ATTACH` |
| `POST /api/voice/{id}/join` | `CONNECT` | `403 ERR_NO_CONNECT` |
| Token LiveKit | `SPEAK` / `VIDEO` / `STREAM` | `canPublish` + `canPublishSources` mascarados |
| `remove_avatar` / `remove_banner` / `clear_profile` | `MUTE_MEMBERS` (moderação) | `403` |

O app espelha a mesma máscara (`my_mask`/`i_allow`) para não oferecer o que o hub vai negar:
composer somente-leitura, anexo escondido, reação desabilitada, entrada muda sem `SPEAK`,
câmera bloqueada sem `VIDEO`. O `403` continua sendo a autoridade.

### 12.3 Emojis do servidor

- **Upload** (`POST /api/emojis?name=...`, exige `CREATE_EMOJIS | MANAGE_EMOJIS` na v1.3; só
  `MANAGE_EMOJIS` na v1.2): a imagem é decodificada sob
  os mesmos limites de imagem não confiável dos avatares, cortada no centro e re-codificada
  como PNG **128×128** — nada do arquivo original sobrevive (sem EXIF, sem SVG, sem animação
  nesta versão).
- **Listagem** (`GET /api/emojis`, todos), **imagem** (`GET /api/emojis/{id}`, cacheável para
  sempre porque o id nunca é reutilizado), **rename** e **delete** (também `MANAGE_EMOJIS`).
- **Broadcast**: toda mudança vira `EmojisChanged` com a lista nova; o `Ready` já carrega a
  lista e o app baixa só as imagens que faltam (`Ev::EmojiImages`).
- **Uso**: `:nome:` no texto vira o PNG no chat (token desconhecido continua literal, sem
  quadrado em branco) e `:nome:` é aceito como reação — o hub confere que o emoji existe antes
  de gravar, então nunca fica um token morto.
- **Picker**: a aba "Servidor" aparece no seletor do chat e no de reação; a busca mistura
  catálogo e emojis do servidor.

### 12.4 Correções de percurso

- `clean_reaction_emoji` rejeitava qualquer ASCII (`e.is_ascii() → None`), o que matava
  `:nome:`. Entrou `clean_custom_emoji_token` (2–32 minúsculas/dígitos/`_`, normalizado) e a
  checagem `emoji::exists` no hub; DM também valida.
- O teste `the_permission_matrix_covers_every_grantable_bit` ainda esperava 21 bits; agora 22
  com `MANAGE_EMOJIS` (24 na v1.3, com `CREATE_EMOJIS` e `MENTION_EVERYONE`).
- Cor do cargo mais alto: `custom_color` (posição, empate por id) usada no chat, na lista de
  membros, no painel de voz, no card e no menu; `Color32::from_hex` aceita `#rrggbb`.

### 12.5 Verificação

- `hub/tests/parity.rs` (novo, hub real em porta efêmera, sem LiveKit):
  1. `everyone_base_and_custom_roles_drive_chat_and_voice` — baseline, `403` por HTTP e por
     WebSocket, cargo que devolve `SEND_MESSAGES`, `REACT`, `ATTACH`, `CONNECT`, JWT sem
     `canPublish`, cargo que devolve `SPEAK` (só `["microphone"]`), membro recusado no
     `@everyone`.
  2. `custom_emojis_upload_list_use_react_rename_delete` — membro `403`, upload do dono,
     imagem efetiva 128×128, nome duplicado `409`, nome inválido `400`, `:party:` no texto e na
     reação, `:nope:` `400`, rename, delete e `EmojisChanged`.
  3. `deleting_a_role_revokes_its_powers_at_once` — depois do delete, a requisição seguinte já
     volta a `403` (sem reinício nem outra edição de cargo).
  4. `nobody_hands_out_powers_they_do_not_have` — `MANAGE_ROLES` delegado permite gerenciar
     cargos, mas não conceder `ADMINISTRATOR` (nem a si mesmo, nem ao `@everyone`); um cargo
     só com bits que o autor tem continua atribuível.
- `cargo test -p voxhub-server`: 170 lib + integrações verdes (a falha
  `owner::a_login_from_a_non_loopback_address_does_not_claim` é de ambiente e reproduz igual no
  HEAD `ba455dd`).
- `cargo test -p voxhub-app`: 362; `cargo test -p vox-proto`: 78.

### 12.6 Achados da auditoria de segurança (corrigidos)

1. **Revogação atrasada**: `delete_custom_role` apagava do banco e transmitia a lista nova,
   mas não chamava `access::reload_roles`; a máscara em memória (`Rules.custom`) continuava
   concedendo os bits do cargo excluído — inclusive `VIEW_CHANNEL` em canais privados — até o
   próximo evento de cargo ou reinício. Agora o delete recarrega e chama `enforce` (quem perdeu
   acesso sai da sala privada, inclusive no LiveKit).
2. **Escalada por atribuição**: `set_user_custom_roles` checava a hierarquia de posição mas não
   o conteúdo do cargo. Quem tivesse `MANAGE_ROLES` sem `ADMINISTRATOR` (bit delegado pelo
   `@everyone`, por exemplo) podia se atribuir um cargo existente que carrega `ADMINISTRATOR`.
   A atribuição agora soma o `allow` dos cargos pedidos e exige que caiba na máscara de quem
   concede — a mesma regra que criar/editar já aplicavam.
3. **União de cargos com `SUM` (carry entre bits)**: `custom_allow`/`custom_allow_all` somavam
   os `allow` dos cargos. Dois cargos com o mesmo bit viravam o bit seguinte — dois
   `SEND_MESSAGES` (bit 1) somavam 2 e concediam o bit 2, um poder que ninguém deu, e ainda
   furavam o teto de quem atribui. As duas consultas agora fazem OR em Rust (SQLite não tem
   agregado de OR), com teste de regressão em `db::tests`.
4. **Admin fixo preso pela posição de um cargo custom**: o teto de hierarquia usava a maior
   `position` mesmo para Admin/Dono. Como a escada fixa fica acima de todo cargo custom, Admin
   e Dono não têm teto; só quem não é Admin é limitado pelo próprio cargo mais alto.
5. **Delegado sem cargo custom sem teto nenhum**: quem recebia `MANAGE_ROLES` pelo `@everyone`
   (ou por um cargo) e não tinha cargo próprio caía no `None` do teto, que significava "sem
   limite" — podia editar e apagar qualquer cargo, inclusive um que carrega `ADMINISTRATOR`, e
   atribuí-lo a si. `hierarchy_ceiling` agora devolve `Some(i64::MIN)` nesse caso (nada está
   abaixo de quem só tem `@everyone`, como no Discord), o Admin/Dono seguem fora da escala, e a
   atribuição de cargos ganhou a mesma checagem de escalão fixo das outras ações sobre pessoas
   (não se mexe nos cargos de um staff superior). O app espelha o mesmo teto: sem cargo não
   aparece "Criar cargo", e editar/apagar só aparece para posições abaixo da própria.

Os itens 2–5 têm teste de regressão no `parity.rs` (o 3 também em `db::tests`, o 5 em
`roles::tests`). Fora isso, a superfície nova
foi revisada: upload de emoji sob os mesmos limites de imagem não confiável dos avatares
(semáforo de decode compartilhado), nome normalizado e único, rotas de imagem/listagem
autenticadas, todas as consultas parametrizadas, e nenhuma permissão nova concedida por padrão.

### 12.7 Fora do escopo (registrado)

- Overwrite de permissão **por canal** (o único item que falta da seção 6).
- Emoji animado (GIF/WebP): o protocolo já tem `animated`, mas esta versão guarda PNG estático.
- Reação com emoji custom em DM: o hub valida contra a lista do servidor; um DM entre pessoas
  de servidores diferentes ainda não tem lista própria.
- Auditoria de segurança da superfície nova: ver 12.6 (dois achados corrigidos, com teste de
  regressão no `parity.rs`).

## 13. Sessão 2026-11-19 (2) — engenharia reversa do cliente e fechamento da v1.3

A cobrança: a paridade tinha de sair do cliente Discord instalado, não da memória. Foi feito.

### 13.1 De onde veio a evidência

- O `_app.asar` do Discord **não** contém o renderer (é o splash). O renderer real está no cache
  do Chromium: `%APPDATA%\discord\Cache\Cache_Data\f_00029a`, um chunk JS minificado com
  cabeçalho HTTP na frente.
- Ferramentas em `scratch/`: `asar.js` (lê o asar), `cache-scan.js` (varre o cache atrás de um
  módulo), `cache-window.js` (recorta uma janela de bytes), `find.js` (busca com contexto).
- Artefatos: `perm-table.txt` (tabela de permissões e o `Object.freeze` do cliente),
  `permstore.txt` (`PermissionStore`, `can`, `computePermissions`, `getHighestRole`,
  `isRoleHigher`, `canManageUser`), `compute-perms.txt`, `mod136722.txt`, `mod488926.txt`.

### 13.2 O que o cliente diz (e o que foi adotado)

1. **Bits reais**: `VIEW_CHANNEL=1<<10`, `SEND_MESSAGES=1<<11`, `MENTION_EVERYONE=1<<17`,
   `MANAGE_ROLES=1<<28`, `MANAGE_GUILD_EXPRESSIONS=1<<30`, `CREATE_GUILD_EXPRESSIONS=1<<43`,
   `ADMINISTRATOR=1<<3`. O hub mantém a numeração própria já gravada no SQLite (bits 0–21) e
   anexa os novos em 22/23 (`CREATE_EMOJIS`, `MENTION_EVERYONE`) — a semântica é a do Discord,
   sem renumerar máscara existente.
2. **`@everyone` padrão**: o default do Discord inclui `MENTION_EVERYONE` e **não** inclui
   `CREATE_GUILD_EXPRESSIONS` (esta é dada a cargos de staff). Por isso `DEFAULT_EVERYONE` leva
   `MENTION_EVERYONE` e não leva `CREATE_EMOJIS`; o upload é liberado por cargo.
3. **Cargos**: o shape do Discord tem `hoist`, `mentionable`, `color`, `position` e
   `unicode_emoji` (ícone de cargo como imagem é outro campo, `icon`, e ficou de fora). Os três
   primeiros entraram em `CustomRole`/`CustomRoleRequest`, com `#[serde(default)]` para não
   quebrar hub/app antigos.
4. **Hierarquia**: `ADMINISTRATOR` implica todos os bits, mas **não** fura hierarquia —
   `isRoleHigher`/`canManageUser` continuam valendo. É o que o hub já fazia; confirmado, não
   alterado.
5. **Composição**: `PermissionStore.computePermissions` = `@everyone` OR cargos, com
   `ADMINISTRATOR` elevando. O nosso `perms::compose` é o mesmo cálculo (sem deny por canal,
   que segue fora do escopo).

### 13.3 O que a v1.3 liga de verdade

| Peça | Antes | Agora |
|---|---|---|
| `@todos` | `can_moderate()` (escada fixa) | bit `MENTION_EVERYONE` (default do `@everyone`, removível; cargo devolve) |
| Menção de cargo | não existia | `@NomeDoCargo` no texto expande para os membros do cargo; exige `mentionable` ou `MANAGE_ROLES` |
| Upload de emoji | só `MANAGE_EMOJIS` | `CREATE_EMOJIS \| MANAGE_EMOJIS`; rename/delete seguem exigindo `MANAGE_EMOJIS` |
| Editor de cargo | nome/cor/ordem/bits | + `hoist`, `mentionable`, emoji unicode |
| Lista de membros | lista plana | agrupada por cargo com `hoist`, com o emoji do cargo |
| Lista `@` do chat | pessoas + `@todos` | + seção "Cargos" com a cor do cargo, e o cargo entra como texto (o hub expande) |
| Chips do chat | pessoas e `@todos` | + `Chip::Role`, pintado na cor do cargo |

O hub é a autoridade: o app só não oferece o que o `403` negaria.

### 13.4 Omissões intencionais (documentadas, não esquecidas)

- `CREATE_INSTANT_INVITE`, `CHANGE_NICKNAME`, `USE_EXTERNAL_EMOJIS`, `USE_EXTERNAL_STICKERS`,
  `EMBED_LINKS`: o hub não tem a capacidade correspondente (convites são do host, não há
  apelido por servidor, não há gate de link/emoji externo). Criar o bit sem gate seria botão
  morto — exatamente o que a sessão foi corrigir.
- Ícone de cargo como imagem (`icon`): só o emoji unicode entrou.
- Overwrite por canal, emoji animado e reação custom em DM: seguem na seção 12.7.
- `MANAGE_GUILD_EXPRESSIONS` e `CREATE_GUILD_EXPRESSIONS` não foram copiados como bits
  separados de 64 posições: `MANAGE_EMOJIS`/`CREATE_EMOJIS` são os nossos equivalentes.

### 13.5 Verificação desta rodada

- `hub/tests/parity.rs` ganhou:
  5. `creating_an_emoji_is_its_own_bit_managing_is_not` — membro sem o bit `403`, cargo só com
     `CREATE_EMOJIS` libera o upload, rename/delete continuam `403`.
  6. `mention_everyone_and_role_mentions_follow_the_bits` — `@todos` negado sem o bit e aceito
     com ele; `@cargo` mentionable notifica os membros uma vez; cargo não mentionable cala para
     membro e funciona para quem tem `MANAGE_ROLES`.
- `cargo test -p vox-proto`: 78. `cargo test -p voxhub-server --lib`: 170 (+4 ignorados).
  `--test parity`: 6. `cargo test -p voxhub-app --bins`: 361.
- A matriz do editor passou a exigir 24 linhas (21 bits antigos + `ADMINISTRATOR` +
  `CREATE_EMOJIS` + `MENTION_EVERYONE`).

