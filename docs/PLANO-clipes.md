# Plano — Clipes no KumaCord (porte do Discord Clips)

- **Operação:** `orch-add-feature` (feature net-new, tamanho **large**)
- **Fase:** 1 (Research) concluída → 2 (Plan) — **GATE 1**
- **Alvo de referência:** Discord 1.0.9273 (webapp + main process), engenharia reversa registrada em `scratch/`
- **Versão do plano:** 2

> **Ordem do operador (v2):** copiar o sistema do Discord **igual** — menus, painéis, páginas de
> configuração, galeria, editor — mudando apenas os nomes/textos para pt-BR. Nada de layout
> inventado onde o Discord já tem referência.
>
> **Entrega:** construir tudo e **testar localmente antes de qualquer commit/push**. O repositório
> remoto só recebe depois do "ok" do operador (Gate 2).

---

## 1. Objetivo

Portar o recurso **Clipes** do Discord para o KumaCord de ponta a ponta:

1. gravar um buffer contínuo da tela/janela do jogo (e da transmissão, quando houver Go Live);
2. salvar os últimos 30/60/120 s com um atalho (padrão `Alt+C`), com áudio do jogo, da call e do microfone;
3. biblioteca local (galeria, favoritos, busca, filtros, exclusão, auto-exclusão);
4. editor não destrutivo (corte, proporção, faixas de áudio) e exportação;
5. compartilhamento em canal/DM (upload, E2EE quando a conversa for privada, player no chat);
6. clipes automáticos por sinais de áudio (risada/grito/pico de voz), com recap;
7. tela pós-atualização **"O que há de novo"**, exibida uma vez por versão, com o card de Clipes.

Fora do escopo (declarado no §9): integração com eventos de jogo via SDK (o Discord usa telemetria proprietária), overlay in-game (o KumaCord não tem overlay) e tradução das strings oficiais do Discord (a copy é nossa, em pt-BR).

---

## 2. O que o Discord faz (fidelidade do porte)

| Peça | Comportamento mapeado | Origem (RE) |
|---|---|---|
| Buffer | 30 s / 1 min / 2 min; 30 fps padrão; ~4500 kbps; classificador de hardware (NVENC/AMF/QSV) | `clipsSettings`, `LX`, `hardwareClassification` |
| Atalho | `Alt+C` salva o buffer; `SAVE_CLIP` no keybind global | `SAVE_CLIP`, `clip_save` |
| Tipos | `clip` / `screenshot` / `voice_clip`; método `manual` / `auto` | `nQ`, `EF` |
| Fontes | transmissão ativa (streamer) ou janela de jogo visível (decoupled) | `getVisibleGame`, `hasClipsSource` |
| Metadados | JSON dentro do MP4 (box `uuid`) / comentário JPEG; reescrita sem reencode | módulo `disclip://` |
| Editor | corte inicial/final, crop `original`/`9:16`/`16:9`, áudio app/voz/soundboard | `editMetadata`, `CLIP_EDITED` |
| Galeria | grid, filtros todos/auto/manual, favoritos, "postado", badge de novo | `clips-gallery`, `CLIPS_FILTER_CHANGED` |
| Auto-clipes | sinais de risada/grito/evento, máx. 20 por sessão, recap do primeiro lote | `ClipDecider`, `AUTOCLIPPING_..._RECAP` |
| Auto-exclusão | 7/14/30 dias, escopo auto/manual/todos; nunca apaga favorito/postado/pendente | `autoDeleteScope`, `rG` |
| Compartilhar | upload + card na mensagem + player | `CLIPS_POSTED`, `clips/upload` |
| Pós-atualização | tela "What's New" com hero e cards, uma vez por versão | `WHATS_NEW`, `CHANGELOG` |

O que **não** copiamos: `disclip://` (protocolo interno do Electron), o módulo nativo `discord_clips.exe`, a telemetria e o ML proprietário. O contrato funcional é preservado; a implementação é nativa do KumaCord.

---

## 3. Decisões de arquitetura

### 3.1 Contêiner e codecs

- **MP4 (ISO BMFF)** com **H.264** (o encoder de hardware já usado pelo Go Live) + **AAC-LC**.
- Muxer próprio, sem dependência nova: `ftyp` + `moov` + `mdat` + box `uuid` de metadados **por último** (permite reescrever/remover truncando o arquivo, sem mexer em offsets).
- **Faststart**: `moov` antes de `mdat`; o muxer grava em arquivo temporário, move o `moov` e corrige `stco`.
- Áudio: PCM 48 kHz estéreo nos rings; AAC codificado **no salvamento** (custo de CPU só no save). Windows: MFT AAC Encoder (Media Foundation, já no tree). macOS: AudioToolbox (FFI pequena).
- Os AUs do encoder são Annex-B com SPS/PPS antes dos IDR (confirmado em `vox-capture/src/win/encode/`); o muxer converte para AVCC e monta o `avcC`.

### 3.2 Captura e buffer

- **Vídeo**: `vox_capture::start_video_encoded` na janela do jogo (ou no monitor). Quando há Go Live ativo, um **tap** no encoder existente (`golive/publish.rs`) evita uma segunda sessão de GPU.
- **Áudio em 3 trilhas** (permite os toggles do editor):
  1. `mic` — tap no `MicSink` (pós-APM), no `voice.rs`;
  2. `voice` — tap na saída do `Mixer` (vozes remotas + soundboard + áudio de transmissão), no `audio/mixer.rs`;
  3. `app` — loopback WASAPI `SystemExcludingProcessTree(pid do KumaCord)` via `vox_capture::start_audio`.
- Todos os carimbos usam `monotonic_now_us()`; o corte é feito nesse relógio comum.
- Rings limitados pelo comprimento configurado + 5 s de margem (30 s ≈ 6 MB de PCM; 120 s ≈ 23 MB).
- Recorder ocioso: para 30 s depois que a fonte some (janela fechou / stream acabou).

### 3.3 Onde cada coisa mora

- `crates/vox-capture/src/clips/` — muxer, box de metadados, AAC, thumbnail JPEG, decodificação/exportação por plataforma (`media` trait). Puro, testável, sem UI.
- `crates/vox-client-core/src/clips/` — serviço de gravação (rings, taps, ciclo de vida), biblioteca (scan + índice), compartilhamento/upload.
- `app/src/clips*.rs` — estado, galeria, player, editor, quick bar, configurações, onboarding.
- `hub/src/video.rs` — validação e armazenamento de MP4 (extensão do módulo de anexos).
- `app/src/whats_new.rs` + `app/assets/whats_new.json` — tela pós-atualização.

### 3.4 Compartilhamento

- Reutiliza o endpoint de anexos: `POST /api/attachments?thumb_len=&duration_ms=` com o MP4; o hub detecta vídeo pelos magic bytes (`ftyp`), valida a estrutura e guarda conteúdo endereçado por hash.
- **E2EE**: em DM/canal privado o clipe é selado com o mesmo `SealedUpload` das imagens; o hub guarda opaco e só os participantes abrem.
- Metadados locais (`uuid`) **não** vão no upload: o app envia a variante "limpa" (box truncado). O hub também remove `uuid`/`free` finais por defesa.
- O hub ganha cotas próprias de vídeo (não consome a cota de imagens) e `Range`/`206` em `GET /api/attachments/{id}` para o player.
- Compatibilidade: cliente antigo mostra o marcador `[clipe]` e ignora o card; hub antigo não anuncia `max_video_bytes` e o app desabilita "Compartilhar clipe".

### 3.5 Reprodução e edição

- Windows: Media Foundation Source Reader (H.264 → NV12 → textura egui; AAC → PCM no dispositivo de saída), com relógio guiado pelo áudio.
- macOS: reprodução pelo player do sistema; exportação via `AVAssetExportSession`; gravação e biblioteca funcionam.
- Edição é **não destrutiva**: `edit.start_ms/end_ms/crop/audio` ficam no box de metadados; o corte é aplicado na exportação/compartilhamento por reencode no Windows (MF) ou AVFoundation no macOS.
- Trim por reencode garante corte exato (não trava em keyframe).

### 3.6 Clipes automáticos (equivalente funcional)

- Sem o ML proprietário do Discord. Duas fontes, independentes:
  - **Eventos de jogo** (T13/T17): CS2 e Dota 2 por Game State Integration (HTTP local), League of Legends pela Live Client Data API, Rocket League pela Stats API e Arena Breakout: Infinite pelo log do próprio jogo. Cada jogo tem interruptor próprio e o clipe sai 5 s depois do lance.
  - **Detector de áudio** como fallback para todo jogo sem API: pico de RMS + voz ativa (risada/grito aproximados por envelope espectral e duração).
- Candidato é salvo ao fim da janela com `method=auto`; limite `max_auto_clips` (padrão 20/sessão); recap "Você salvou N clipes" no topo da galeria na primeira sessão.
- Documentado na UI como "detecção por áudio", sem prometer ML.

### 3.7 Segurança e privacidade

- **IP da VPS nunca aparece**: nenhuma string nova de UI/log com host/URL; todo erro voltado ao usuário passa por `vox_log::scrub_ips`; metadados de clipe não guardam servidor, URL ou token.
- Teste automatizado varre `whats_new.json`, rótulos de clipe e o JSON de metadados por `http://`, `https://` e IPv4.
- Upload valida tamanho/estrutura; download exige login e respeita a mesma autorização das imagens.
- Nenhuma dependência externa nova de rede; parser de MP4 é defensivo (bounds, profundidade, tamanho de caixa, nº de trilhas).

---

## 4. Contratos

### 4.1 Box de metadados (`uuid`)

- User type fixo: `4b554d41 434c4950 53310000 00000001` (`KUMACLIPS1`).
- Payload JSON UTF-8, sempre o **último** box do arquivo.

```json
{
  "v": 1,
  "id": "8f0c…",
  "created_at_ms": 1766000000000,
  "app": "Counter-Strike 2",
  "width": 1920, "height": 1080, "fps": 60,
  "duration_ms": 30000,
  "method": "manual",
  "signals": [{ "at_ms": 12000, "kind": "laughter" }],
  "edit": { "start_ms": 0, "end_ms": 30000, "crop": "original",
            "app_audio": true, "voice_audio": true, "mic_audio": true },
  "favorite": false,
  "posted": false,
  "title": null
}
```

Operações: `read`, `write` (append), `update` (truncar no offset do box + append). Arquivo sem box é aceito na biblioteca com metadados derivados do `moov` + data do arquivo.

### 4.2 Anexos de vídeo (hub)

- `Attachment` ganha `duration_ms` (default 0) e passa a aceitar `mime = video/mp4`.
- `AttachmentLimits` ganha `max_video_bytes`, `video_max_duration_secs`, `daily_video_bytes_left` (todos `#[serde(default)]`).
- Constantes: `CLIP_MAX_BYTES = 64 MiB`, `CLIP_MAX_DURATION_SECS = 180`, `CLIP_MAX_SIDE = 4096`.
- Validação: `ftyp` com brand conhecida, caminhada de boxes com limites, `moov ≤ 8 MiB`, `mdat` presente, `avc1`/`h264` no `stsd`, duração do `mvhd ≤ 180 s`, dimensões ≤ 4096, até 4 trilhas; recusa `uuid` final (truncado) e qualquer caixa truncada.
- Armazenamento: `<data-dir>/attachments/<aa>/<sha256>.mp4`, mesma tabela, cotas separadas por `mime` de vídeo.
- `GET /api/attachments/{id}`: `Accept-Ranges: bytes`, `Range` simples → `206` + `Content-Range`; `ETag`/`Cache-Control` como hoje.

### 4.3 Configurações (`ClipsSettings`, no `settings.json`)

```rust
pub struct ClipsSettings {
    pub enabled: bool,                 // padrão: false até o onboarding
    pub resolution: ClipResolution,    // 720p | 1080p
    pub fps: u32,                      // 30 | 60
    pub bitrate_pct: u32,              // 50..100 (padrão 75)
    pub length: ClipLength,            // 30 s | 60 s | 120 s
    pub storage_dir: Option<PathBuf>,  // None = Vídeos/KumaCord Clipes
    pub hotkey: Hotkey,                // padrão Alt+C
    pub reminders: bool,
    pub auto_delete: AutoDelete,       // enabled, scope, days
    pub autoclipping: AutoClip,        // Off | Auto, max_auto_clips, signals
    pub show_pov: bool,
    pub last_seen_version: Option<String>, // usado pela tela "O que há de novo"
}
```

Tudo com `#[serde(default)]`; arquivos antigos ganham os padrões.

---

## 5. Task list (fatias verticais, ordem de execução)

Cada tarefa é um chunk de commit próprio (Gate 2 no fim).

### T1 — Protocolo e anexos de vídeo no hub
- **Estado:** concluída (vox-proto, `hub/src/video.rs`, cotas, Range/206, marcadores, E2EE; suíte verde).
- **Arquivos:** `crates/vox-proto/src/attachment.rs`, `hub/src/video.rs` (novo), `hub/src/attachments.rs`, `hub/src/api.rs`, `hub/src/config.rs`, `hub/src/state.rs`
- **Entrega:** `Attachment::duration_ms`, limites de vídeo, sniff/validação de MP4, cotas separadas, `Range`/206, integração na mensagem e no DM, marcador `[clipe]`.
- **Testes:** unidade do validador (MP4 válido/truncado/oversize/duração/track count), upload→mensagem→download 200/206, cota diária, E2EE selado sem sniff, autorização de DM.
- **Aceite:** `cargo test -p voxhub-server` verde; um MP4 de 30 s sobe, aparece na mensagem e baixa por partes.

### T2 — Muxer MP4 + box de metadados + AAC + thumbnail
- **Estado:** concluída (muxer/leitor, box `uuid`, AAC por MFT, thumbnail; 83 testes em `vox-capture`).
- **Arquivos:** `crates/vox-capture/src/clips/{mod,mp4,meta,aac,thumb}.rs`, `crates/vox-capture/Cargo.toml`
- **Entrega:** escrita/leitura do MP4 (avcC, stts, stss, stsc, stsz, stco, ctts), faststart, box `uuid` append/update/truncate, AAC (MFT no Windows; AudioToolbox no macOS), thumbnail JPEG de NV12.
- **Testes:** round-trip do próprio arquivo (parse independente no teste), offsets do faststart, update de metadados preservando o vídeo, AAC com 0/1/2 s de silêncio, thumbnail 16:9/9:16.
- **Aceite:** arquivo abre no player do sistema e no ffprobe; duração/trilhas corretas; metadados sobrescritos sem corromper.

### T3 — Recorder: rings, taps e salvamento
- **Estado:** concluída (`clips/service.rs` no `vox-client-core`, pump `clips-mux`, taps de mic/voz, fallback de áudio do sistema, watchdog de vídeo; 7 testes novos em `vox-client-core` e 83 em `vox-capture`, clippy limpo).
- **Arquivos:** `crates/vox-capture/src/clips/recorder.rs`, `crates/vox-client-core/src/clips/{mod,service}.rs`, `audio/mixer.rs`, `voice.rs`, `audio/device.rs`
- **Entrega:** rings de vídeo/áudio, tap de mic e de mix, loopback de app, corte por timestamp, mix das 3 trilhas com toggles, salvamento atômico (`.part` → rename), thumbnail sidecar.
- **Testes:** ring descarta GOP antigo preservando keyframe; corte 30/60/120 s; sincronia A/V (±40 ms); save com frames sintéticos Annex-B → MP4 válido; cancelamento/erro de disco.
- **Aceite:** gravar 35 s de uma janela e salvar os últimos 30 s com áudio das 3 fontes.

### T4 — Ciclo de vida no app: jogo visível, atalho, save e toast
- **Estado:** concluída (detecção por PID, `hotkey.rs` com `Alt+C`, toast com thumbnail e ações, autoteste `clips-a` verde 3x; `stop()` devolve o encoder em ~100 ms).
- **Arquivos:** `app/src/clips.rs` (novo), `app/src/hotkey.rs` (novo), `app/src/games.rs`, `app/src/settings.rs`, `app/src/backend.rs`, `app/src/app.rs`, `app/src/main.rs`, `app/src/autotest.rs`, `app/src/autotest_clips.rs` (novo)
- **Entrega:** detecção da janela do jogo (PID → HWND visível, maior área), início/parada do recorder, hotkey global `Alt+C` (thread própria, só com clipes ligados), `Cmd::ClipSave`/`ClipConfig`/`ClipStop`, evento de sucesso/erro, toast com thumbnail e ações "Abrir" / "Na pasta". O botão "Compartilhar" entra na T7, junto com o upload (nada de botão morto).
- **Testes:** unidade de escolha de janela e do título do toast; autotest `clips-a` (salva 4 s do monitor primário, confere MP4, metadados, thumbnail e toast) — PASS.
- **Aceite:** com um jogo aberto, `Alt+C` gera o MP4 e o toast abre o arquivo/a pasta.

### T5 — Biblioteca local + galeria
- **Estado:** concluída (índice refazível, galeria com filtros/busca/ordenação, multiseleção, favoritar/renomear/excluir gravando no box do MP4; autoteste `clips-g` PASS, 6 testes de UI + 15 do núcleo de clipes).
- **Arquivos:** `crates/vox-client-core/src/clips/{library,index}.rs`, `app/src/clips_ui.rs` (novo), `app/src/sidebar.rs`, `app/src/shell.rs`
- **Entrega:** scan da pasta + índice (`index.json`), grid com thumbnail/duração/app, filtros (todos/auto/manual/favoritos), busca, ordenação, multiseleção, ações (abrir, favoritar, renomear, revelar na pasta, excluir), auto-exclusão, migração ao trocar a pasta.
- **Testes:** índice reconstruído após apagar `index.json`; auto-exclusão não toca favorito/postado/pendente; autotest abre a galeria e exclui um clipe.
- **Aceite:** 50 clipes abrem sem travar; trocar a pasta move os arquivos e mantém a biblioteca.

### T6 — Player, editor e exportação
- **Estado:** concluída (decoder/exportador do Media Foundation em `clips/media/win.rs`, motor de reprodução em thread própria, janela/editor `clips_player.rs`, "Salvar" no box do MP4, "Salvar como" com reencode e "Copiar arquivo" por `CF_HDROP`; 7 testes de mídia, 3 de UI do player e autoteste `clips-p` PASS com screenshot).
- **Arquivos:** `crates/vox-capture/src/clips/media.rs` (+ `media/win.rs`), `app/src/clips_player.rs` (novo), `app/src/clips_ui.rs`, `app/src/backend.rs`, `app/src/clipboard.rs`, `app/src/app.rs`
- **Entrega:** player com play/pause/seek/volume, trim handles, crop, toggles de áudio, exportar "Salvar como" (reencode) e cópia para a área de transferência do arquivo.
- **Testes:** export 5 s de um clipe de 30 s → duração 5 s ±1 frame; crop 9:16 → dimensões corretas; autotest reproduz e exporta.
- **Aceite:** play suave 1080p60, seek preciso, export abre no player do sistema.
- **Notas:** o reader novo do audio usa o índice real de cada trilha (o `MF_SOURCE_READER_FIRST_AUDIO_STREAM + n` não endereça a segunda em diante — era o `E_INVALIDARG`); o áudio do preview vai por `Mixer`/`AudioIo` e o vídeo decodifica antes de abrir o dispositivo, para o primeiro frame não esperar o WASAPI; fora do Windows a galeria continua abrindo no player do sistema.

### T7 — Compartilhar: upload, card na mensagem e download
- **Estado:** concluída (`clips_share.rs`, `hub/attachments.rs`, card no chat, modal e player; autoteste `clips-b` PASS 4×, incluindo o `posted=true` no box local). O upload mora em `app/src/clips_share.rs` (não em `vox-client-core`): o selo usa o `E2ee` da sessão, que é do app.
- **Arquivos:** `crates/vox-client-core/src/hub/{hub,attachments}.rs`, `app/src/clips_share.rs` (novo), `app/src/chat_images.rs`, `app/src/chat_view.rs`, `app/src/clips_ui.rs`, `app/src/clips_player.rs`, `app/src/app.rs`, `app/src/backend.rs`
- **Entrega:** modal "Compartilhar" (canal/DM), upload com progresso e cancelamento, selagem E2EE (MP4 + thumb + legenda), card com thumbnail/duração no chat, download com progresso para `<settings>/clips-recebidos` e play; "postado" no metadado do arquivo local.
- **Testes:** upload de clipe selado em DM (1.990.141 B no hub × 1.967.782 B locais) baixado pelos 2 participantes; terceiro recebe 404; card renderiza com thumbnail, play e badge de duração; `clips-b` abre o recebido e decodifica 5 frames; `posted` conferido no box do original.
- **Aceite:** clipe enviado em canal e em DM toca nos dois clientes; nada de host/IP na UI.

### T8 — Configurações, onboarding e lembretes
- **Estado:** concluída (página "Clipes" no grupo Aplicativo, onboarding de primeira vez na galeria, atalho configurável com captura de tecla e conflito com o PTT, pasta com seletor nativo + `Library::move_to`, auto-exclusão por escopo, lembrete por balão; 397 testes do app + 224 do núcleo verdes).
- **Arquivos:** `app/src/settings.rs`, `app/src/settings_ui.rs` (a página vive aqui, junto das demais, e não em `clips_settings.rs`), `app/src/clips.rs`, `app/src/clips_ui.rs`, `app/src/app.rs`, `app/src/filedlg.rs`, `app/src/notify.rs`, `crates/vox-client-core/src/clips/library.rs`
- **Entrega:** página "Clipes" (ativar, iniciar com o jogo, comprimento, resolução/fps/qualidade, áudio, pasta com seletor nativo e "Abrir", atalho `Alt+tecla`, lembretes, auto-exclusão), onboarding de primeira vez na galeria ("Ativar clipes" / "Agora não"), lembrete "Alt+C salva os últimos 30 s" por balão da bandeja uma vez por sessão.
- **Nota:** a seção de autoclipping ficou para a T9, junto do detector (nada de controle morto). O seletor de pasta usa `IFileOpenDialog` com `FOS_PICKFOLDERS`; a troca é feita no backend (`Cmd::ClipsMoveFolder` → `Library::move_to`) e a nova pasta vale para a próxima gravação.
- **Testes:** defaults em `settings.json` antigo e os knobs de qualidade chegando ao `ClipsConfig`; troca de atalho conflitando com PTT é recusada; escopo do prune ("todos" x "só automáticos"); `shorten_path`; o roteiro de screenshots já percorre a página nova (`settings-clipes`).
- **Aceite:** ativar clipes pela UI instala o atalho e o recorder sobe no próximo jogo; desativar para a captura e libera a GPU.

### T9 — Clipes automáticos + recap
- **Estado:** concluída (detector em `autoclip.rs`, integrado no pump com `save_with_signals`, campos de settings, seção "Clipes automáticos" na página, badge "AUTO", balão por clipe, banner de recap; 400 testes do app + 233 do núcleo verdes; `clips-g` PASS com as telas novas).
- **Arquivos:** `crates/vox-client-core/src/clips/autoclip.rs`, `crates/vox-client-core/src/clips/service.rs`, `crates/vox-capture/src/clips/recorder.rs`, `app/src/settings.rs`, `app/src/settings_ui.rs`, `app/src/clips.rs`, `app/src/clips_ui.rs`, `app/src/app.rs`, `app/src/autotest_clips.rs`
- **Entrega:** detector (RMS/dBFS + envelope em janelas de 10 ms) só nas trilhas Microfone e Voz — a trilha do jogo é ignorada de propósito; risada = 4+ rajadas de 40–400 ms com pausas de 40–320 ms dentro de 1,6 s, grito = −10 dBFS por 0,5 s com 80% de cobertura. Cooldown de 30 s, limite de 20 por sessão e só salva com 3 s de buffer. O destaque vira `ClipMethod::Auto` com `ClipMeta.signals` (`SignalKind::{Laughter, Shouting}`); o card ganha o selo "AUTO", cada save automático dispara um balão ("O detector ouviu uma risada e salvou o clipe.") e o fim da sessão deixa o banner "Você salvou N clipes automáticos" com "Ver clipes" (filtro Automáticos) na galeria.
- **Nota:** o relógio do detector é o de captura (`ts_us` do bloco), não um contador de amostras — assim um minuto sem áudio na trilha continua sendo um minuto. O app liga/desliga o detector ao vivo por `Msg::Auto`, e a sessão zera no `Started`/`Stopped`. O resumo é consumido uma vez; uma nova sessão com clipes automáticos arma outro. As linhas de switch da página passaram a usar `toggle` (rótulo na coluna da esquerda, explicação no hover): `ui_kit::switch` desenha o texto sem quebra à direita do pill e, com descrições longas, o conteúdo estourava a largura da página e a galeria de configurações abria deslocada para a esquerda. O screenshot da seção usa `SettingsUi::scroll_by` (delta vertical), porque rolar "até o fim" deixava a seção acima da dobra.
- **Testes:** silêncio e fala normal não disparam; rajadas de risada e grito sustentado disparam; trilha do app ignorada; 10 min com uma risada por minuto dão 10 candidatos; cooldown e limite de 20; o serviço salva sozinho com o sinal no box MP4 e não salva com o detector desligado; recap uma vez por sessão; `clips-g` com clipe automático e a tela do recap.
- **Aceite:** sessão de 10 min gera candidatos coerentes e o recap aparece.

### T10 — Tela pós-atualização "O que há de novo"
- **Estado:** concluída (`whats_new.rs` com `egui::Modal`, hero de Clipes e 4 cards compilados de `assets/whats_new.json`, notas e fallback do `CHANGELOG.md`; `last_seen_version` no settings; "Ver novidades" em Sobre; autoteste `clips-w` PASS com as telas e o carimbo no `settings.json`; 9 testes novos). O `put` do X flutuante voltava o cursor do modal para o topo e os cards subiam por cima do hero: o botão passou a ser só `interact` + pintura, e o hero encolheu para 164 px para as 4 notas caberem sem barra de rolagem na janela de 660 px.
- **Arquivos:** `app/src/whats_new.rs` (novo), `app/assets/whats_new.json`, `app/src/app.rs`, `app/src/settings.rs`, `app/src/settings_ui.rs`, `app/src/main.rs`, `app/src/autotest.rs`, `app/src/autotest_clips.rs`
- **Entrega:** modal após mudança de versão (uma vez), hero de Clipes + cards + notas ("Também nesta versão"), "Começar" e "Ver novidades" em Sobre; primeira instalação só grava a versão e não mostra. O conteúdo cai nas notas da release quando o asset estiver quebrado (manifest do updater, quando houver, e a seção do `CHANGELOG.md`).
- **Nota:** o asset é estático e não carrega URL nem IP (teste próprio). O `last_seen_version` é gravado no `App::new`; fechar não reabre até a próxima versão. Quem vem da 1.9.4 não tem o campo no `settings.json`, então "ausente" só conta como primeira instalação quando também não há settings nem nome salvo — um upgrade abre a tela (senão o aceite "atualizar de 1.9.4" falharia justamente para os usuários atuais). O modal é desenhado depois das Configurações, então "Ver novidades" aparece por cima da página Sobre, e só na tela principal (a intro e o login vêm antes).
- **Testes:** versão igual não mostra; versão nova mostra uma vez e grava `last_seen_version`; primeira instalação não mostra; JSON inválido cai no fallback; datas em pt-BR; varredura anti-URL/IP; `clips-w` cobre abrir, fechar, carimbo, reabrir e as telas.
- **Aceite:** atualizar de 1.9.4 para a versão nova abre a tela com o card de Clipes.

### T11 — Autotests, docs e limpeza
- **Estado:** concluída (roteiros `clips-a`/`g`/`p`/`s`/`b`/`w` em `autotest_clips.rs`; seção "Clipes" no `README`; protocolo na seção 4 deste plano; `target/debug/incremental` (24 GB) removido; suíte inteira verde — app 409, núcleo 233, hub 184 + integração, captura 92, proto 81, log 2 — exceto `stats::process_meter_reports_memory_and_sane_cpu`, que mede CPU e falha sob carga paralela; passa isolado).
- **Arquivos:** `app/src/autotest_clips.rs`, `app/src/autotest.rs`, `app/src/main.rs`, `docs/PLANO-clipes.md` (este), `README.md`
- **Entrega:** roteiros de autoteste no harness, documentação do usuário (README) e do protocolo (seção 4), limpeza de build/temp.
- **Testes:** `cargo test --workspace`, `cargo clippy --workspace` (sem warnings novos; os avisos existentes do hub são anteriores), autotests `clips-*`.
- **Aceite:** suíte completa verde (com a ressalva do teste de CPU acima); nenhum warning novo.

### T12 — Revisão de segurança e varredura anti-IP
- **Estado:** concluída (revisão dos caminhos de upload/download, validador de MP4, `Range`/206, autorização de DM/canal, selo E2EE e logs; dois endurecimentos: `video::walk` limita cada contêiner a 4096 caixas — um `moov` hostil com milhões de caixas de 8 bytes alocava ~200 MB por upload — e o download do clipe agora corta no limite de 64 MiB durante o streaming, não só no `Content-Length`; 9 testes de vídeo verdes, incluindo o novo caso).
- **Arquivos:** `hub/src/video.rs`, `app/src/clips_share.rs`, diff inteiro revisado
- **Entrega:** revisão de upload, paths, criptografia, autorização e parser; varredura `scrub_ips` (o filtro do `vox-log` cobre arquivo e console); teste de metadados sem URL/IP (`whats_new` e o box `uuid` do MP4).
- **Aceite:** nenhum achado CRITICAL/HIGH aberto; `rg` não encontra host/IP em strings de UI, logs ou metadados (só testes, comentários e o `HOME_URL` por nome em `brand.rs`).

### T13 — Clipes automáticos por evento de jogo (estilo Auto Clips)
- **Estado:** concluída. CS2 e Dota 2 por Game State Integration (HTTP local em `127.0.0.1:41652`), League of Legends pela Live Client Data API e Rocket League pela Stats API (UDP 49122); o detector de áudio continua como fallback para todo jogo sem API. Eventos: abate, multiabate/ace, bomba plantada/defusada/explodida, round vencido, morte, gol, assistência, defesa épica, demolição e objetivo. Cada evento salva o clipe 5 s depois do lance (post-roll), com cooldown próprio e o limite de 20 clipes automáticos por sessão compartilhado com o detector de áudio. O selo do card usa o rótulo curto (`ACE`, `ABATE`, `GOL`…) e a UI tem o grupo "Eventos do jogo" com um interruptor por jogo e o botão "Reinstalar integrações".
- **Arquivos:** `crates/vox-client-core/src/clips/events.rs` (novo), `crates/vox-client-core/src/clips/service.rs`, `crates/vox-capture/src/clips/recorder.rs`, `crates/vox-capture/src/clips/signal.rs`, `app/src/game_integrations.rs` (novo), `app/src/settings.rs`, `app/src/settings_ui.rs`, `app/src/backend.rs`, `app/src/clips_ui.rs`, `app/src/autotest_clips.rs`
- **Testes:** 8 testes de parser/HTTP (incluindo um POST real ao endpoint e o save pós-roll com sinal `Ace`), 4 do instalador de integrações, autoteste `clips-e` (grava 25 s, POST do JSON do CS2, confere clipe `Auto`, sinal de jogo, tamanho, thumbnail e o box do MP4) PASS. Validado com o CS2 aberto: clipes salvos com `Kill`, `Multikill`, `Ace`, `BombPlanted` e `RoundWin`.
- **Aceite:** um evento de jogo gera clipe automaticamente sem interação; o clipe inclui o post-roll; nenhum jogo sem API fica de fora (áudio cobre); nada sobe para o servidor.

### T14 — Correções de campo: duração do clipe e fluidez do player
- **Estado:** concluída. **Duração:** o encoder do anexo de clipe é configurado para Long GOP e só emite keyframe sob demanda; sem pedido, a gravação inteira virava um único GOP, o ring nunca trimava e um clipe de 2 minutos saía com os 6 minutos da sessão (as durações cresciam 12,9 → 30,5 → … → 373 s). O watchdog `clips-watch` agora pede um keyframe a cada 2 s (`EncoderControl::request_keyframe`), o ring trima no keyframe, o save começa no keyframe ≤ `length_ms` e o seek passa a decodificar do keyframe próximo em vez do início do arquivo. **Player:** o decoder entrega `NV12` nativo e a conversão é feita aqui, direto para o tamanho do preview (1280 px), com BT.709 em HD; antes o video processor do Media Foundation convertia 1080p para `RGB32` e o preview andava a 278 ms/frame. Medido no mesmo clipe: 387 frames em 8,6 s (1080p) e em 5,4 s (720p) em build dev, contra 107,8 s antes.
- **Arquivos:** `crates/vox-client-core/src/clips/service.rs`, `crates/vox-capture/src/clips/media/win.rs`, `crates/vox-capture/src/clips/recorder.rs`, `app/src/clips_player.rs`, `app/src/autotest_clips.rs`
- **Testes:** `clips-e` agora grava 25 s com `length_ms = 10 s` e falha se o clipe passar de 14 s; PASS com 10.166 ms, 9 keyframes e sinal de jogo. `clips-p` PASS com o decoder NV12. Testes novos da conversão NV12 (chroma depois do luma padding, BT.601 × BT.709, preview sem upscale). Suítes: captura 94, núcleo 242 (4 ignorados), app 414.

### T15 — Correção de campo: clipe mudo e trilhas trocadas no Windows 10
- **Estado:** concluída. **Áudio:** o Windows 10 2004 (build 19041) não tem o loopback por processo (`ActivateAudioInterfaceAsync` + `AUDIO_CLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, mínimo 20348); `Stream::open` falhava com `hr=0x80070002` a cada 250 ms e a trilha App ficava quase toda em zero. `crates/vox-capture/src/win/audio.rs` agora tenta o loopback por processo e, se a ativação falhar, abre o loopback clássico do endpoint de reprodução padrão (`IMMDeviceEnumerator` → `GetDefaultAudioEndpoint(eRender, eConsole)` → `IAudioClient` compartilhado, `LOOPBACK|EVENTCALLBACK|AUTOCONVERTPCM|SRC_DEFAULT_QUALITY`, 48 kHz/2ch/f32), logando o motivo e `whole_device=true`. Nesse modo a trilha App captura o dispositivo inteiro (inclui a voz dos outros e sons do sistema), sem separação por processo — é a única opção nesse Windows. **Ordem das trilhas:** o source reader do MPEG-4 do Media Foundation numera os streams de áudio em ordem inversa à dos `trak` (o último do arquivo é o stream 0, medido com tons distintos); `decode_audio` agora reverte a lista e entrega Microfone, Voz, App na ordem do arquivo — antes o som do jogo tocava como se fosse o microfone e os toggles do editor trocavam as faixas.
- **Arquivos:** `crates/vox-capture/src/win/audio.rs`, `crates/vox-capture/src/clips/media/win.rs`, `app/src/autotest_clips.rs`, `tools/autotest.ps1`
- **Testes:** probe temporário com um tom de 440 Hz no dispositivo padrão (pico 12.000 durante o tom, 400 blocos > 100 de 701); clipe real de `clips-e` com a trilha 2 (App) em `peak=12.796` e as trilhas 0/1 em silêncio (sem mic/voz no harness); `KUMA_AUTOTEST_CLIP_MS=120000` → **121.032 ms**, 64 keyframes, sinal `Kill` em 115.967 ms e trilha App com 120,98 s contínuos. Teste novo `the_three_audio_tracks_decode_in_file_order` (tons 300/900/1800 Hz) fixa a ordem das trilhas. Harness agora passa `--settings-dir` (não escreve nas configurações do usuário) e o `clips-s` espera o save em vez de ler o arquivo uma vez.
- **Nota:** no Windows ≥ 20348 o loopback por processo continua sendo o caminho normal; o fallback só entra quando a ativação falha. A trilha App nesse modo inclui a voz reproduzida no dispositivo — o editor permite desligá-la; documentado nas limitações.
- **Aceite:** clipe salvo com som do jogo audível na trilha App, duração igual ao seletor (30 s/1 min/2 min) e as três trilhas na ordem correta; autotests `clips-a/g/p/b/s/w/e` verdes.

### T16 — Moderação de entrada: nicks ofensivos, ban visível e exclusão de conta
- **Estado:** concluída. **Filtro de nicks:** `crates/vox-proto/src/names.rs` normaliza o nome (dobra acentos, decifra leetspeak, trata pontuação/espaço como separador e junta letras repetidas) e compara contra uma lista de xingamentos e palavras pesadas em pt-BR e inglês; a decisão é **do hub**, não do cliente. `block_offensive_names` (default `true`) no `config.toml` liga o filtro no login de **contas novas** e no `PUT /api/profile` (display name). Contas existentes não são travadas — o dono bane ou exclui. **Ban:** o hub já cortava o socket e recusava o login; o cliente é que não recarregava a lista depois de banir, então nada parecia acontecer. Agora `on_admin_ok` recarrega `ListUsers` em `SetRole | Mute | Ban | Unban`, e o selo "Banido" (motivo no hover) e "Remover banimento" aparecem no mesmo instante. **Exclusão de conta:** `DELETE /api/admin/users/{id}` (Admin+ e só abaixo na hierarquia; ninguém exclui a si mesmo) apaga senha, avatar, banner, perfil, cargos, selos, chaves E2EE, sessões, dispositivos, convites, uploads, reactions e blocks; a linha vira **tombstone** (`users.deleted = 1`) com `username`/`id` reservados para sempre. As mensagens antigas ficam, assinadas como "Conta excluída" (via `display_user`), como no Discord. O login seguinte é recusado com 403 "Esta conta foi excluída pelo dono do servidor"; o token antigo morre. O registro de moderação guarda `AUDIT_DELETE_ACCOUNT`.
- **Arquivos:** `crates/vox-proto/src/names.rs` (novo), `crates/vox-proto/src/lib.rs`, `hub/src/config.rs`, `hub/src/api.rs`, `hub/src/profile.rs`, `hub/src/db.rs` (`delete_account`, coluna `deleted`, `display_user`), `hub/src/chat.rs`, `hub/src/admin.rs`, `crates/vox-client-core/src/hub.rs` (`delete_user`), `app/src/roles.rs` (`AdminCmd::DeleteAccount`, diálogo, menu, `server_confirmations` fora da janela), `app/src/context_menu.rs`
- **Testes:** `vox-proto::names` 4 PASS (óbvios recusados; nomes comuns passam; leet/separadores não escondem; palavra curta só inteira). `hub/tests/moderation.rs` 4 PASS: `offensive_nicknames_are_refused_at_the_door`, `a_ban_cuts_the_socket_and_refuses_the_next_login`, `only_moderators_outranking_the_target_can_ban`, `deleting_an_account_erases_it_and_reserves_the_name`. Smoke contra o binário real (`kumacord-server.exe`, data dir descartável) por HTTP: 6 grafias de `cuzao` recusadas, ban com pill na lista e login 403 com motivo, unban, exclusão fora da lista, nome reservado, mensagem como "Conta excluída" e token antigo em 401 — **ALL PASS**. Autoteste de UI novo `modx-a`/`modx-b` (dois clientes no `tools/gate.ps1`) PASS: o dono bane pelo `AdminCmd::Ban`, o selo aparece sem reabrir a lista, o membro é expulso e o relogin automático recebe o motivo, o desbanimento o traz de volta, a exclusão some da lista e o log mostra `ban`/`unban`/`delete_account`; o membro vê a recusa pelo ban, volta depois do unban e é recusado de novo na exclusão. `cargo test --workspace` verde (app 415).
- **Correção achada pelo autoteste:** o cliente mapeava qualquer `403` do login para "Seu cargo não permite isso.", escondendo o motivo do ban e da conta excluída. `LoginFail::from_error` agora preserva a mensagem do hub para `HTTP 403 Forbidden` (teste `a_login_refusal_keeps_the_hubs_reason`).
- **Aceite:** `@cuzao` (e disfarces) não cria conta; banir reflete na lista e no login na hora; excluir remove a conta, reserva o nome e mantém o histórico assinado como "Conta excluída".

### T17 — Catálogo de jogos ampliado e Arena Breakout: Infinite por log
- **Estado:** implementada, pendente de validação em raid real. **Catálogo:** `app/src/games.rs` passou de ~70 para 531 chaves (456 nomes únicos), agrupadas por gênero — shooters modernos, Battlefield/CoD, extração/BR, RTS/4X, survival/co-op, RPG/AAA, corrida/esporte, luta, gacha/anime, MMO, card/auto battler, party/VR, indie/roguelike, terror, simulação/gestão e ports asiáticos. O executável real do Arena Breakout (`UAGame.exe`) entrou como `uagame` → "Arena Breakout: Infinite"; o launcher (`GameLoader.exe`, `arena_breakout_infinite_launcher.exe`) continua fora. O lookup virou tabela `OnceLock<HashMap>` (o poll de presença roda a cada 5 s sobre todos os processos) e o teste de catálogo subiu para 300–500 nomes. **Arena Breakout:** não existe API local de estatísticas (launcher WebView2, caches e `%LOCALAPPDATA%\ABInfinite` não guardam kills); o único rastro local é `%LOCALAPPDATA%\ABInfinite\Saved\Logs\ABInfinite.log`, escrito com XOR 0x43 nas letras e pontuação remapeada. `ArenaLogParser` procura as agulhas só-de-letras `nsertPlayerKill`/`ddPlayerKill` nos bytes crus (sem depender da tabela de pontuação), deduplica o par linha-de-replay/contador de equipe em 300 ms e escala sequência em multiabate/ace dentro de 15 s. `watch_arena_log` segue o arquivo a cada 500 ms, começa no fim do arquivo (não salva kill velho), reinicia a posição quando o jogo trunca o log e respeita o interruptor por jogo. `KUMA_ARENA_LOG` troca o caminho (teste e instalação movida). A UI ganhou o interruptor e o status "Log do jogo encontrado" em Configurações > Clipes.
- **Arquivos:** `app/src/games.rs`, `crates/vox-client-core/src/clips/events.rs`, `app/src/settings.rs`, `app/src/settings_ui.rs`, `app/src/game_integrations.rs`, `app/src/clips.rs`, `app/src/main.rs`, `app/src/backend.rs`, `app/src/autotest.rs`, `app/src/autotest_clips.rs`, `tools/autotest.ps1`
- **Testes:** `games::` — catálogo bem formado (300–500 nomes), lookup dos ~70 executáveis novos, launchers do Arena fora do catálogo; `clips::events` — decodificação de um registro de kill, registro partido entre duas leituras, dedupe/sequência (Kill → Multikill ×3 → Ace), ruído ignorado, expiração da sequência, caminho do log e watcher real sobre arquivo temporário (não replayed o kill antigo, kill anexado vira evento); `game_integrations` — status do Arena com e sem o log. `cargo test --workspace` verde: 48 suítes `test result: ok` (app 418, core 249, hub 185). Autoteste novo `clips-ab` (role `ClipsAb`, `tools/autotest.ps1 -Role clips-ab`) PASS: grava a tela, confere que a página de Configurações reporta o log e anexa um kill codificado ao arquivo; o clipe automático saiu com método Auto, selo `Kill`, 11.066 ms, thumbnail e o evento na caixa de metadados do MP4. `clips-e` (CS2, ABI desligado) continua PASS.
- **Limitação declarada:** a sessão de log analisada nesta máquina não teve raid e não continha `InsertPlayerKillInfo`/`ScoreLog`; os formatos vêm das strings do `UAGame.exe`. Confirmar em raid real se essas linhas chegam ao `ABInfinite.log` e em qual verbosidade; se não chegarem, o caminho é ligar a categoria de log do jogo ou trocar a agulha pelo registro `DeathServerTime…KillerName` comparando com o nick local (a decidir com evidência do raid).
- **Aceite:** Arena Breakout aparece como "Jogando" com `UAGame.exe` aberto; um kill no log gera clipe automático com selo `ABATE`/`MULTI`/`ACE`; os ~300 jogos novos alimentam a presença sem falso positivo de launcher.

---

## 6. Ordem de dependências

```
T1 ─┐
T2 ─┼─> T3 ─> T4 ─> T5 ─> T6 ─┐
    │                          ├─> T9 ─┐
    └────────────> T7 ─────────┘        ├─> T11 ─> T12
T8 (após T4) ──────────────────────────┘
T10 (após T5, independente de T6/T7)
```

T1 e T2 podem correr em paralelo. T10 não bloqueia T11.

---

## 7. Riscos e mitigação

| Risco | Mitigação |
|---|---|
| Custo de GPU do buffer contínuo | encoder de hardware; tap no Go Live quando ativo; parada ociosa; padrão 720p30 até o usuário subir |
| Drift A/V no MP4 | relógio monotônico único; teste de sincronia ±40 ms; AAC com priming tratado (`edts`/`elst` se necessário) |
| Parser de MP4 sob entrada hostil | limites de caixa/profundidade/trilhas; fuzz por casos truncados; nada de alocação pelo tamanho declarado |
| Clipe grande estourando cota | limite 64 MiB e 180 s; cotas de vídeo separadas; aviso antes do upload |
| macOS sem player embutido | player do sistema + AVFoundation no export; documentado; CI só Windows |
| Autoclipes imprecisos | rotulado como detecção por áudio; limiar configurável; usuário pode desligar |
| Vazamento de IP | `scrub_ips` obrigatório; teste automatizado; metadados sem host |

---

## 8. Critérios de aceite finais

1. `Alt+C` salva os últimos 30 s (configurável 30/60/120) com vídeo + jogo + vozes + mic.
2. Biblioteca lista, filtra, busca, favorita, renomeia, exclui e aplica auto-exclusão.
3. Player reproduz, faz seek e o editor corta/cropa/troca faixas; export gera arquivo válido.
4. Compartilhar em canal e DM funciona, com E2EE; o outro cliente vê o card e reproduz.
5. Autoclipes geram candidatos e o recap aparece uma vez.
6. Após atualizar, a tela "O que há de novo" abre com o card de Clipes e não reabre sozinha.
7. Nenhum host/IP aparece em UI, logs, metadados ou notificações.
8. `cargo test --workspace`, clippy e autotests verdes.

---

## 9. Limitações declaradas

- Sem overlay in-game: os clipes automáticos vêm das APIs locais dos jogos (CS2/Dota 2, LoL, Rocket League), do log local do Arena Breakout: Infinite e do detector de áudio como fallback.
- Sem ML proprietário: autoclipping por sinais de áudio.
- No Windows 10 anterior ao build 20348 não há loopback por processo: a trilha App captura o dispositivo de reprodução inteiro (inclui a voz dos outros e os sons do sistema), sem separar por app; o editor permite desligar a trilha.
- Reprodução embutida só no Windows (MF); no macOS abre no player do sistema.
- Sem `disclip://`: caminhos locais são resolvidos internamente.

---

## 10. Decisões pendentes para o Gate 1

1. **Padrão do recurso:** habilitado por padrão (como o Discord em várias regiões) ou desligado até o onboarding? Proposta: **desligado**, com convite na primeira vez que um jogo for detectado.
2. **Limite de upload:** 64 MiB / 180 s por clipe. Confirmar.
3. **Autoclipes:** aceitar a detecção por áudio como equivalente funcional (sem ML). Confirmar.
4. **macOS:** aceitar player do sistema em vez de player embutido. Confirmar.

Aprovado o plano, sigo para T1/T2 em TDD.
