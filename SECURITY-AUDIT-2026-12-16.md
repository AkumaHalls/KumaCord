# SECURITY AUDIT — KumaCord 2.1.0

**Data:** 16/12/2026
**Escopo:** árvore completa — commit `670a58f` + worktree 2.1.0 (16 arquivos modificados: catálogo de jogos ampliado, integração do log do Arena Breakout Infinite, `clips/events.rs`, docs/CHANGELOG/whats_new, bump de versão). Cobre hub, cliente, crates (`vox-proto`, `vox-client-core`, `vox-capture`, `vox-log`), instalador e pipeline de release.
**Versão:** 2.1.0 (em preparação)
**Método:** auditoria estática **source-only** — nenhum sandbox de execução de SO foi provisionado neste host, nenhum código-alvo foi executado e não houve contato de rede. 30 unidades de cobertura (13 covered, 17 candidate), 15 hunters em 4 ondas, 5 críticos de cobertura, 21 verificadores de candidatos + 21 verificadores finais de registro. Artefatos completos (traces, evidências, planos): `security-audit-skill/KumaCord/run-2/` (`REPORT.md`, `FINDINGS-DETAIL.md`, `NEEDS-VALIDATION.md`, `findings.json`, `coverage-ledger.json`).

---

## 1. RESUMO

**1 achado confirmado (HIGH)** e **20 leads `needs_validation`** (não confirmados, sem severidade).

O achado confirmado é um overflow aritmético no walker de caixas MP4 do cliente (`crates/vox-capture/src/clips/mp4.rs`): um clipe selado de 24 bytes derruba o processo do cliente que abre o cartão do clipe (`panic = "abort"`). É alcancável por qualquer membro que tenha a chave E2EE do hub, porque o hub armazena anexos selados como ciphertext opaco e a validação estrutural só acontece no cliente. Impacto é **disponibilidade apenas** — sem execução de código, sem divulgação de dados.

Os 20 leads restantes são lacunas em pontos únicos de confiança (E2EE e identidade, claim de owner e segredos, parsers/alocações do cliente, fatos de deploy/rede) cujos fatos decisivos estão fora do código-fonte: exigem execução local, estado do banco/deploy ou decisão de política do dono. Nenhum deles é chamado de vulnerabilidade neste relatório.

Da run-1 (delta do rebrand, 14 unidades, 9 registros), 7 dos 9 registros foram resolvidos e revalidados contra o código atual. O único reencontrado — transporte HTTP plaintext atrás de proxy externo — segue como lead `needs_validation`.

---

## 2. ACHADO CONFIRMADO — HIGH

### `vox-capture/clips/mp4.rs:walk:largesize-add-overflow`

**Status: CONFIRMADO (source-level) · Severidade: HIGH (likelihood high × impact high) · Confiança high**

| Item | Detalhe |
|------|---------|
| Local | `crates/vox-capture/src/clips/mp4.rs:764` (largesize lido em `usize`), `:768` (checagem `i + size > data.len()` sem `checked_add`), `:774` (`payload: &data[i + header..i + size]`), `:11` (invariante do módulo: arquivo malformado é recusado, nunca panique); perfil release em `Cargo.toml:30-35` sem `overflow-checks` e com `panic = "abort"` |
| Caminho de entrada | `hub/src/attachments.rs:956` (rota de clipe selado) → `app/src/clips_share.rs:421` (download/decrypt) → `app/src/clips_share.rs:430` (`read_meta_bytes` → `walk`) |
| Atacante / vítima | Membro autenticado com a chave E2EE do hub envia clipe `sealed=true`; vítima é qualquer membro que abre o cartão do clipe |
| Payload (24 bytes, hex) | `00000008667265650000000166726565fffffffffffffff8` — caixa `free` de tamanho 8 seguida de caixa `free` com largesize 64-bit `0xFFFFFFFFFFFFFFF8` |
| Resultado | Em `i = 8`, `8 + 0xFFFFFFFFFFFFFFF8` faz wrap para `0`; `0 > 24` é falso; o slice `&data[24..0]` panica; `panic = "abort"` encerra o processo do cliente |
| Impacto | Queda do processo do cliente (sessão, chamada em andamento, estado não enviado); recuperação = reabrir o app. Sem execução de código, sem vazamento, sem corrupção além do próprio panic |
| Por que passa | O hub valida o clipe não selado com `checked_add` (`hub/src/video.rs:88`), mas no caminho selado só checa nonce/key_id/forma (`check_sealed`) e nunca inspeciona o conteúdo — o cliente é o único parser |
| Condições | Membro com a chave E2EE do hub; upload `sealed=true`; vítima clica no cartão; build release com `panic = "abort"` |
| Correção | Calcular o fim da caixa com `checked_add`, recusar `Mp4Error::Bad("box out of bounds")` quando o fim for `None` ou exceder `data.len()`, e fatiar `i + header..end` |
| Regressão | Estender `walker_refuses_truncated_and_out_of_bounds` (`mp4.rs:1114-1118`) com o buffer de 24 bytes: `walk` devolve `Err(Bad("box out of bounds"))` e `read_meta_bytes` devolve `None` (hoje panica) |

Código corrigido e reprodução passo a passo estão em `findings.json` e `FINDINGS-DETAIL.md` (`run-2`).

---

## 3. NEEDS VALIDATION — 20 leads

Registros `needs_validation` do `findings.json`; **sem severidade, não confirmados**. Cada linha traz o resumo do bloqueio exato e o próximo passo local; trace/evidência completos em `NEEDS-VALIDATION.md`.

| # | Fingerprint | Lead | Bloqueio decisivo | Próximo passo |
|---|---|---|---|---|
| 1 | `kumacord/hub/owner-log-code-credential` | Código de claim/setup de owner gravado em log sem restrição e exportável pelo cliente | Falta rodar hub/host mode e confirmar a emissão no arquivo + ACL efetiva da pasta de logs | Rodar hub com `--log-dir` temporário, fazer claim e ler o log; `icacls` na pasta |
| 2 | `hub:api:login-owner-claim-host-pc-header-trust` | Auto-claim de owner no login confia em peer/Host, que um proxy reverso local controla | Falta a config real do proxy (rewrite de Host/`X-Forwarded-*`), o bind real e se o owner já existe/pinado | Baseline com bind `127.0.0.1` e login vetado por `X-Forwarded-For`; testar claim depois de limpar os headers |
| 3 | `voxhub:hub:host-mode-loopback-owner-claim-any-local-process` | Host mode aceita qualquer processo local em loopback como o app do host | Falta fato de SO (outra conta Windows alcança o loopback?), janela real da corrida e posse da senha compartilhada | VM com duas contas: usuário B faz login antes do app de A e lê `server_meta` |
| 4 | `app/src/update.rs/check_thread:unauthenticated-manifest-and-rollback` | Manifesto do updater autentica os bytes do instalador mas não a versão (rollback assinado / update forçado) | Falta permissão real do GitHub (quem troca `latest.json` sem a chave), comportamento do endpoint `releases/latest/download` e execução do app | Feed local via `AKUMALABS_UPDATE_FEED` com instalador antigo assinado + JSON com versão nova — ver a versão exibida vs instalada |
| 5 | `app/src/e2ee.rs/learn_peer_code:first-seen-peer-key-trusted` | DM confia na primeira chave pública que o diretório do hub entrega (substituição na inscrição) | Falta execução (chave trocada em `e2ee_public` → envelope abre?), decisão de trust model do dono e UX de verificação | Estender teste in-process do hub em `app/src/e2ee.rs` trocando a linha de B e abrindo o envelope com a chave do atacante |
| 6 | `app/src/e2ee.rs/seal_channel:hub-enabled-flag-trust-downgrade` | Texto/anexos E2EE caem para plaintext se o hub responder `enabled=false` | Falta execução e fato de deploy (editar `voxhub.db`, restaurar snapshot ou rollback); decisão de política do dono | No harness do hub: habilitar E2EE, setar `server_meta e2ee='0'`, observar o cliente enviando plaintext |
| 7 | `hub-e2ee-wrap-carries-unverifiable-key-without-registered-fingerprint` | Wrap de chave pode carregar chave diferente no estado legado sem fingerprint registrado no hub | Falta fato do banco de produção (`server_meta` com `e2ee='1'` e sem `e2ee_key_id`) e execução | `sqlite3` em cópia do banco consultando `server_meta`; reproduzir com identidades dummy em temp dir |
| 8 | `hub/src/serve.rs:plain-http-transport.credentials-cleartext-public-ip` | Hub só fala HTTP/WebSocket plaintext; TLS fica por conta de proxy externo ausente do repo (portas 7890 e 7880) | Falta o estado real do deploy: proxy, certificado, `livekit.public_signal`, firewall | `curl -sv` no host descartável sem proxy; conferir no VPS o listener/terminação TLS e a exposição da 7880 |
| 9 | `voxhub:hub:host-config-toml-without-restrict-mode` | `config.toml` do host mode é escrito sem `restrict_mode` (ACL herdada vs. `livekit.yaml` restrito) | Falta a ACL efetiva no Windows e a tentativa de leitura por outro principal | Criar servidor hospedado, comparar `icacls` de `config.toml` e `livekit.yaml` |
| 10 | `kumacord:voice-e2ee-join-gate-unconfirmed-state` | Gate de join da voz E2EE confia em estado local ainda não confirmado no login | Falta rodar app + hub + LiveKit na janela pré-sync; comportamento do libwebrtc | Teste unitário de `join_target` com estado não inicializado (mostra `e2ee_key None`) + teste real |
| 11 | `kumacord:voice-e2ee-no-require-sealed-tracks` | Voz E2EE não exige tracks seladas no recebimento; publicação `None` é aceita | Falta observação com dois clientes e LiveKit rodando; política do LiveKit do deploy | Predicado `initialized && encryption_type() != None` + teste; conferir config do LiveKit |
| 12 | `vox-client-core/clips/events.rs:rocket-league-udp-bind-all-interfaces` | Listener do Rocket League bindava `0.0.0.0` e aceitava datagrama de qualquer origem | Falta alcançabilidade da UDP 49122 (firewall/NAT) e execução do clipe forçado | Testes com socket UDP livre e datagrama remoto; checar regra de firewall; corrigir bind para `127.0.0.1` |
| 13 | `client.image.decode_full.frame-count-unbounded` | Animação selada aberta no viewer decodifica todos os frames sem cap, uma textura por frame | Falta o número real de frames de um GIF selado de ~10 MiB, o efeito no egui/wgpu e o alcance no deploy | Teste com GIF de ~870k descritores em `chat_images`, medir frames e consumo |
| 14 | `client.clip.download.partial-file-leak` | Clipe que falha ao abrir deixa o `.mp4.part` do tamanho cheio em disco | Falta observar o arquivo remanescente em execução | Harness local servindo clipe selado de 64 MiB com nonce/chave ausentes no cliente; checar disco |
| 15 | `client-soundboard-ingest/symphonia-isomp4-aac-panic-with-panic-abort` | MP4/M4A/AAC pode dar panic dentro do symphonia 0.5.5 e `panic=abort` derruba o processo | Falta executar input crafted (o próprio módulo relata ~1 panic em 5000 corrupções aleatórias) | Fuzz de bit-flip em fixtures M4A/AAC via `soundboard_decode.rs` com `catch_unwind` no build debug |
| 16 | `client-soundboard-ingest/resample-unbounded-filter-width` | Largura do filtro de resample vem da taxa de amostra declarada, sem teto | Falta alocação/execução (tabela `1024 × 2*half` f32) | Teste com taxa absurda no `prepare()` e medir alocação |
| 17 | `client-soundboard-cache/soundid-path-traversal` | `SoundCache` monta o caminho do arquivo com `SoundId` vindo do hub sem sanitizar | Falta efeito de filesystem (escrita/remoção fora do cache) | Harness com resposta de hub crafted chamando `SoundCache` |
| 18 | `hub-linkpreview-own-address-deny-refresh-skipped-in-flight` | Preview de link pode buscar endereços próprios enquanto o refresh da deny-list ainda está em voo | Falta observar o request chegando ao resolver antes da lista aplicada | Teste com duas requisições concorrentes, a segunda durante o refresh |
| 19 | `hub/src/sounds.rs.upload.no-permission-bit` | Upload de som só exige autenticação; sem bit de permissão nem checagem de voz | Falta rodar hub e observar membro com máscara efetiva zerada/sem voz criando som | Subir hub de teste, usuário com máscara efetiva zero, POST de som |
| 20 | `hub/src/sounds.rs.upload.no-per-member-quota-share` | Um membro pode ocupar toda a cota do soundboard (50 slots) e negar aos demais | Falta observar um login ocupando os 50 e o segundo recebendo 409 | Teste HTTP com dois usuários no hub de teste |

Notas não resolvidas registradas no ledger (não são achados): (a) o frame cryptor do libwebrtc é binário pré-compilado fora do repositório (construção de IV por frame, ratchet, `failure_tolerance` e encadeamento de frame transformer não são visíveis); (b) o contrato de fio de sons diz "qualquer um envia" (`vox-proto/src/sound.rs:4-6`, teste em `hub/tests/sounds.rs:238`) enquanto `hub/src/sounds.rs:5-7` diz "permissões vêm do cargo efetivo" — falta a fixture de config que tornaria a lacuna decisiva.

---

## 4. HARDENING NOTES (não são achados)

86 notas de hardening dos 15 hunters (texto integral em `run-2/REPORT.md` §5). Principais:

- `hub/assets/landing.html:364` injeta a versão do feed de release via `innerHTML`; `hub/src/landing.rs:130-163` sem single-flight nem cap de corpo na busca do feed.
- `release.yml:64` interpola `${{ github.ref_name }}` direto em string PowerShell (tag com aspas/`;` = template injection); actions referenciadas por tag mutável, não SHA.
- `hub/src/config.rs:144-145` só aplica `restrict_mode` na criação do `config.toml`; restaurado de backup mantém o modo antigo; `voxhub.db` e sidecars ficam no `umask 0027`.
- `hub/src/host/mod.rs:103-135` (host mode) escreve `config.toml` sem `restrict_mode`.
- `hub/src/serve.rs:161-165` loga o `SocketAddr` cru do peer no aviso de conexão recusada (o scrubber mascara depois, mas o campo é o endereço).
- `docker-compose.yml` sem `no-new-privileges`, `read_only` ou `cap_drop`.
- `hub/src/listen.rs:84-107`: fallback silencioso para IPv4-only quando o bind dual-stack falha; `ipv6 = true` explícito aceita meia-exposição.
- `hub/src/owner.rs:415-434` + `crates/vox-log`: códigos de claim/setup de owner passam pelo subscriber global (assunto do lead #1).
- `hub/src/dms.rs`: DMs não são barradas pelos bits `SEND_MESSAGES`/`REACT` do `@everyone`; bloqueio não fecha o histórico de mensagens; `hub/src/profile.rs` não compara display name contra display names alheios e o gate de nome ofensivo depende de flag.
- `hub/src/attachments/validate.rs`: um upload pode gastar todo o orçamento de animação (2000 frames / 150M pixels) do pool compartilhado de decode (2 slots).
- `hub/src/emoji.rs`: corrida entre checagem de cap/unicidade e insert; rename/delete sem entrada de auditoria; `GET /api/emojis/{id}` com `Cache-Control: immutable`.
- Cliente: `clips_share::download` grava o arquivo final direto no destino (sem rename do `.part`); `mark_posted`/`mp4::update_meta_bytes` são read-modify-write sem lock; thumb do clipe sobe sem checagem local de tamanho; escrita atômica com nome temporário previsível; `chat_images::decode_full` coleta todos os frames e só depois trunca; `ImageStore` não varre entradas vazias.
- `vox-log`: `scrub_ips` mascara IPv4/IPv6 literais, mas tokens curtos/malformados (<3 chars) passam.
- Docs desatualizadas: `README.md:14`, `SECURITY.md:8-9`, `installer/LEIA-ME.txt:31-32` ainda dizem que o cliente não tem opção de hospedar, embora `app/src/host.rs` mantenha o host mode compilado.
- `hub/src/kick_timeout.rs`: módulo morto (não declarado em `hub/src/lib.rs`, sem rota), checa bit de permissão que não existe em `vox_proto::perm`.
- E2EE: chave de mídia derivada com salt/info fixos e sem vínculo a sala/canal/participantes; após rotação, join só usa a geração atual (sem fallback de chave antiga); `E2eeInfo.dms` é só `inner.supported`; chave de mídia nunca é zerizada e é copiada para o key provider C++.
- `crates/vox-client-core/src/bin/vox-cli.rs:291` entra em sala com `e2ee_key: None` (o release workflow só compila `-p voxhub-app`).

---

## 5. PONTOS FORTES VERIFICADOS

- **Integridade do release:** `release.yml` dispara só em push de tag `v*`, `contents: write` e um job `windows-latest`; `AKUMALABS_SIGNING_KEY` escopada ao passo que precisa; minisign baixado com SHA-256 pinado; `release-assets.ps1` gera instalador, assinatura e `latest.json` da mesma transação de bytes; instalador NSIS per-user com swap `.new` → `.old` → final e rollback; updater limita o feed a 256 KiB, exige prefixo da URL oficial em produção e verifica SHA-256 + minisign contra a chave compilada antes de rodar o instalador.
- **Fixes da run-1 revalidados:** `akumalabs.icns` big-endian com tamanho igual ao arquivo; LICENSE private-use; docs sem IP literal; docs de auditoria sem dados de infraestrutura; landing sem link de GitHub nem endereço do servidor.
- **Higiene do repo:** nenhum `.env`, banco, chave privada ou dado de servidor rastreado; único arquivo de chave é `app/assets/update-key.pub` (metade pública).
- **Container:** uid/gid 1000, `/data` do mesmo dono, `umask 0027`, `--no-diag`, hashes do tarball do LiveKit pinados antes da extração; `load_or_create` e `livekit::write_config` aplicam `restrict_mode` no caminho documentado.
- **Cliente:** credenciais via DPAPI (current-user + entropia) / Keychain; settings escritos atomicamente; migração recusa symlinks; `Guard` só envia segredos salvos ao servidor cujo `/api/health` responde o `server_id` salvo.
- **Perfis e cargos:** writes derivam o alvo de `Authed`; usuários invisíveis ocultos de presença/status alheios; nomes normalizados e com gate de ofensa; moderação exige bit + hierarquia; cargos fixos vêm de `effective_role`; `can_set_role` bloqueia mudanças de owner e limita Admin; `perms::compose` aditivo sobre a escada fixa + `GRANTABLE`; cargo custom exige `MANAGE_ROLES` e limita bits pela máscara efetiva do chamador.
- **Uploads não selados:** walker do hub com `checked_add`, `MAX_BOXES` 4096, validação estrita (faststart, 1 vídeo 1..4096 px, duração ≤ 180 s, teto 64 MiB); imagem sem reencode preservando metadados removidos; dimensões finais conferidas antes da alocação; quotas, token buckets e expiração de pendentes; avatares/banners/emojis no mesmo caminho de decode.
- **Mensagens e reações:** HTTP e WebSocket exigem visibilidade do canal + `SEND_MESSAGES` (+ `ATTACH` com imagem); menções/respostas filtradas por `can_see`; entrega recheca por destinatário; canal oculto responde 404; reação exige `REACT` + `can_see` antes de carregar a mensagem, cap de 20 emojis por mensagem atômico, bucket por usuário, fan-out só para quem vê o canal.
- **Serviço de anexos:** `visible_to` exige a linha da própria mensagem do uploader e `can_see` (canal), membro da conversa (DM) ou uploader (pendente); reuso de message-id barrado por triggers, reparo no boot e checagem de autor na leitura; Range só dentro do blob resolvido pelo servidor; `Content-Type`, `Content-Range`, `ETag` e cache privado derivados no servidor; um único mount do diretório de blobs.
- **Exclusão de conta:** `delete_account` numa transação remove sessões, device tokens, perfil, cargos, bloqueios e blobs; leitores renderizam o tombstone (`Conta excluída`, Role::Member, sem avatar/banner/nome); login recusa nomes tombstoned; exclusão recusa a si mesmo, owner e alvo fora da hierarquia; exclusão por admin auditada.
- **DMs, voz e WebSocket:** rotas de conversa e tokens de chamada LiveKit restritos aos dois membros; por linha, delete só do autor, reação só em texto, resposta só na mesma conversa, ponteiros de leitura só avançam; `SendMessage` não aponta para DM; auth de WebSocket com o mesmo session bearer hasheado; fan-out redecidido por destinatário na entrega; `voice_guard` remove do LiveKit participante não listado, sem autorização ou com token vencido.

---

## 6. COBERTURA

| Subsistema | Unidades | Covered | Candidate |
|---|---|---|---|
| hub | 14 | 9 | 5 |
| client | 12 | 1 | 11 |
| deploy | 2 | 1 | 1 |
| release | 1 | 1 | 0 |
| repo | 1 | 1 | 0 |
| **Total** | **30** | **13** | **17** |

- **0 blocked, 0 deferred.** Unidades terminais: 30; fingerprints candidatos: 23 → 2 consolidações por causa raiz na fase 3 (`hub/src/sounds.rs.upload.no-permission-bit` e `kumacord/hub/owner-log-code-credential`) → 21 registros finais: 1 `confirmed` (high) + 20 `needs_validation`.
- **Críticos:** `critic-post-wave-4` e `critic-final-clean-2` terminaram com `stop: true`, `missing_units: []`, `reassign_ids: []`; 13 observações sem cobertura dispostas (10 `already_owned`, 3 `out_of_source_scope`: leitor Media Foundation, frame cryptor do libwebrtc, módulo morto `kick_timeout.rs`).
- **Validação:** 21 verificadores de candidatos (12 saídas malformadas arquivadas em `discarded/phase3-malformed/` e re-executadas em verificadores novos, nunca reparadas); 21 verificadores finais (18 `verified` + 3 `replace` não materiais: atribuição de arquivo de evidência, baseline do plano local do claim de owner, condição de `clips.enabled` no lead do Rocket League); validadores locais: `PASS: 30 coverage units valid` e `PASS: 21 findings valid` (exit 0).
- **Limites:** run source-only (sem sandbox de execução); não é teste dinâmico de hub/cliente rodando. Fatos de deploy ausentes do repositório (TLS/rewrite do proxy, firewall do Windows, bind real, estado do banco) permanecem como bloqueios em `NEEDS-VALIDATION.md`.

---

## 7. CONCLUSÃO

O núcleo do 2.1.0 mantém as fronteiras principais: visibilidade/permissão de canal nos dois planos (HTTP e WS), anexos com autor bindado e Range contido, exclusão de conta transacional, DMs/voz restritos ao par, credenciais DPAPI/Keychain, container não-root e release assinado com verificação SHA-256 + minisign antes de instalar.

O único problema confirmado é o overflow do walker MP4 no cliente (`crates/vox-capture/src/clips/mp4.rs:768`): um clipe selado de 24 bytes enviado por qualquer membro com a chave E2EE derruba o cliente de quem abre o cartão. Correção local e pequena (`checked_add` no cálculo do fim da caixa + teste de regressão). Os 20 leads `needs_validation` ficam registrados com bloqueio e próximo passo explícitos; nenhum é vulnerabilidade confirmada. Recomendação: aplicar a correção do walker e validar em runtime os leads de maior prioridade (claim de owner por headers/loopback, código de owner no log, downgrade E2EE por flag do hub) na próxima rodada.

Próxima auditoria completa recomendada: após a correção do walker e do conjunto de correções de E2EE/host mode.
