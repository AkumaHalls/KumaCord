<p align="center">
  <img src="app/assets/logo/akumalabs-logo-256.png" width="112" alt="logo AkumaLabs">
</p>

<h1 align="center">KumaCord</h1>

<p align="center"><b>Voz, tela e chat para a comunidade AkumaLabs — servidor self-hosted em Docker.</b></p>

KumaCord é o app + servidor da **AkumaLabs**: canais de texto, salas de voz, webcam e compartilhamento de tela (Go Live), no estilo Discord, mas rodando no **seu próprio servidor** — nada passa por terceiros.

> KumaCord é software de **uso privado da AkumaLabs** — todos os direitos
> reservados (veja `LICENSE`; as bibliotecas e assets de terceiros seguem em
> `THIRD-PARTY-NOTICES.md`). O client é **travado para conectar apenas no
> servidor oficial**: não há campo de endereço nem opção de hospedar pelo app.

## O que tem aqui

| Pasta | O que é |
|---|---|
| `app/` | Client Windows/macOS (egui) — gera `KumaCord.exe` |
| `hub/` | Servidor (axum + SQLite + LiveKit supervisor) — gera `kumacord-server` |
| `crates/` | Protocolo, núcleo do client, captura, logging |
| `Dockerfile` + `docker-compose.yml` | Deploy do servidor em container (Portainer-friendly) |

## Servidor (Docker / Portainer)

Requisitos: Docker (BuildKit ativo) e as portas livres — **TCP 7890, 7880, 7881 + UDP 7882**.

```bash
git clone https://github.com/AkumaHalls/KumaCord.git
cd KumaCord
mkdir -p data          # o container roda como o uid de KUMACORD_UID (padrão 1000):
                         # a pasta precisa ser gravável por ele
docker compose up -d --build   # se seu usuário não for uid 1000, crie um .env com
                               # KUMACORD_UID=1001 (o seu `id -u`) e KUMACORD_GID, ou exporte-os
```

Na primeira subida o servidor **gera uma senha e imprime no console** (`docker logs kumacord`). Veja-a, depois ajuste o que quiser em `data/config.toml`:

```toml
server_name = "AkumaLabs"
server_password = "uma senha forte"   # gerada na 1a subida; VAZIO = servidor aberto (opt-in)
public_host = "kumacord.seudominio.org"  # o NOME público do servidor (nunca um IP)
owner = "Akuma"                          # nickname fixo como Dono (recomendado em VPS)

[livekit]
use_external_ip = true                   # atrás de NAT (VPS em nuvem), deixe true
public_signal = "wss://livekit.seudominio.org"  # sinalização atrás do proxy TLS
```

**Grupo fechado de amigos (o caso padrão do KumaCord):** deixe `server_password = ""` — servidor *aberto*. Quem instala o app só digita o **nome** e clica em entrar; ninguém precisa saber senha nenhuma. Depois: `docker compose restart`. (Se um dia quiser trancar de novo, escreva uma senha aí e o app passa a pedi-la na entrada.)

Depois: `docker compose restart`. Os dados (config, `voxhub.db`, `livekit.yaml`, imagens) ficam em `./data` — **nunca compartilhe essa pasta** (e o `.gitignore` já a mantém fora do git).

No **Portainer**: *Stacks → Add stack → Repository* apontando para este repositório (compose já incluso), ou use *Images/Containers* com a imagem `kumacord:latest` construída acima.

Abrindo portas no provedor da VPS (security group / firewall): TCP 7890, 7880, 7881 e UDP 7882.

### Dono (Owner) do servidor

Em VPS não existe "PC do servidor" para reivindicar a propriedade no primeiro login, então:

- **Recomendado:** fixe `owner = "seu-nick"` no `config.toml` — esse nome é o Dono para sempre.
- Alternativa: sem dono definido, o console do container imprime um código único (`docker logs kumacord`); entre com qualquer nome e use o código em *Configurações* para virar Dono.

## Client (app KumaCord)

**Baixe em [Releases](https://github.com/AkumaHalls/KumaCord/releases/latest):**

| Arquivo | Auto-update |
|---|---|
| `KumaCord-<versão>-setup.exe` | ✅ **recomendado** — instala sem administrador e se atualiza sozinho |
| `KumaCord-<versão>-Windows.zip` | ❌ portátil (extraia e rode `KumaCord.exe`; a pasta `intro\` vai junto) |

O app verifica atualizações na inicialização (e em **Configurações → Sobre → Verificar atualizações**), avisa em qualquer tela quando há versão nova e atualiza sozinho: baixa o instalador, valida **SHA-256 + assinatura minisign** (a chave pública vai compilada no app; a privada é um secret do CI — assinatura inválida não instala) e reinicia na versão nova.

O client conecta **apenas** no servidor oficial — o endereço é uma constante, por nome (nunca um IP):

```rust
// app/src/brand.rs
pub const HOME_URL: &str = "https://kumacord.akuma-labs.duckdns.org";
```

O nome vai atrás de um proxy TLS (Caddy/nginx) e o app fala `https://`/`wss://` de ponta a ponta. Trocar de servidor? Mude **somente** essa constante em `app/src/brand.rs` e recompile — é a única referência ao endereço em todo o repo. A interface e os logs mostram o servidor **pelo nome**, nunca pelo número: o app passou a limpar IPv4/IPv6 de tudo o que escreve (arquivo e console), e o hub mostra só o tipo de endereço (`rede local`, `público`).

Build a partir do fonte (Windows): Rust stable (MSVC) + Visual Studio Build Tools com C++.

```powershell
cargo build --release -p voxhub-app
# target\release\KumaCord.exe
# (a abertura — intro\intro.pack e intro\intro.mp3 — vem de app\assets\intro;
#  para o build local encontrar, rode tools\intro\build.ps1)
```

Build (macOS, Apple Silicon): `cargo build --release -p voxhub-app` → `target/release/KumaCord` (veja `tools/package-mac.sh`).

Entrar: **só o nome** (servidor aberto — o caso padrão do KumaCord; não existe campo de senha no fluxo) ou colar um **convite** `vox1-...` (o convite carrega só o token — o endereço continua sendo o fixo; convite de outro servidor simplesmente não autentica). Se o dono **colocar** uma `server_password` no servidor, o app passa a pedi-la na entrada (e só aí o campo aparece). Admins criam convites dentro do app (*Convidar*), com expiração, limite de usos e revogação.

### Clipes

O KumaCord guarda os últimos segundos do que aconteceu na tela e salva o clipe **nesta máquina**. A pasta é escolhida em *Configurações → Clipes* (o padrão é uma pasta `KumaCord` dentro de Vídeos). Com um jogo aberto — ou com *Iniciar com os jogos* ligado —, o atalho (padrão `Alt+C`, configurável) salva o trecho; o app recusa uma tecla que já seja o push-to-talk. Os formatos são MP4 (H.264 + AAC), com o áudio do jogo, da chamada e do microfone em faixas separadas.

- **Nada sai do PC sem você mandar.** O clipe só sobe quando é compartilhado num canal ou numa conversa.
- **Compartilhar:** o card do clipe pode ir para um canal ou uma DM. Em DM o arquivo é selado com a mesma criptografia das mensagens; o outro lado baixa direto do card e vê no player.
- **Editar:** o player abre pelo card; corte, enquadramento, título e exportação (com ou sem reencode) ficam no editor. O player/editor usa o Media Foundation no Windows; o arquivo exportado abre em qualquer player.
- **Clipes automáticos:** o detector escuta risadas e gritos no microfone e na voz da chamada (o áudio do jogo é ignorado de propósito), salva sozinho com o selo **AUTO** e mostra um resumo no fim da sessão. São no máximo 20 por sessão, com 30 s entre um e outro, e tudo pode ser desligado na mesma página.
- **O que há de novo:** depois de uma atualização, a tela com as mudanças abre uma vez; ela volta em *Configurações → Sobre → Ver novidades*. Numa instalação nova ela não aparece.

## Segurança (leia antes de expor na internet)

- **Ponha TLS na frente do hub e do LiveKit.** O app fala `https://`/`wss://`; as portas do `docker-compose.yml` são HTTP/`ws://` puro e devem ficar atrás de um proxy (Caddy, Traefik, nginx):
  ```toml
  # data/config.toml
  public_host = "kumacord.seudominio.org"      # nome, não IP
  [livekit]
  public_signal = "wss://livekit.seudominio.org"  # sem isto o token da chamada viaja sem cifra
  ```
  O hub avisa no log quando `public_signal` está vazio num servidor público. A voz e a tela continuam SRTP/DTLS além disso.
- **Mensagens e voz são seladas de ponta a ponta** (AES-GCM, chave do servidor distribuída por pacote selado a cada membro): o hub guarda texto cifrado e não tem a chave. A página *Configurações → Criptografia* mostra o cadeado, permite trocar a chave e lista quem já tem a sua chave pública. Sem TLS, porém, o token de sessão e o tráfego da chamada (o token de entrada do LiveKit) viajam em claro.
- **Nenhum IP no binário**: o cliente só conhece o nome do servidor oficial; endereços digitados aparecem como `servidor` / `rede local` / `este computador`. Logs do app e do hub passam por um filtro que apaga IPv4/IPv6.
- O IP do servidor é conhecido por quem entra — convites escondem no texto, mas não são criptografia.
- Logs do container: `docker logs kumacord` (nomes de usuário e eventos; endereços são mascarados).
- O primeiro boot **gera** a `server_password` (impressa no console) e os arquivos de segredo em `./data` nascem legíveis só pelo dono do serviço — servidor aberto é opt-in explícito (`server_password = ""`).

Antes de publicar mudanças: `git status --porcelain` limpo, `git ls-files | grep -i logo` mostrando só `akumalabs-*`, e um build a partir de um clone fresco.

## Publicando uma versão nova (o CI faz o trabalho)

O fluxo é o mesmo do KumaDrive: o GitHub Actions compila, empacota, **assina** e publica.

```
# 1. Escreva a seção "## [x.y.z]" no CHANGELOG.md
# 2. Atualize a versão em Cargo.toml ([workspace.package]) e faça o commit
git commit -am "chore: bump para x.y.z"
git tag -a vx.y.z -m "AkumaLabs vx.y.z"
git push origin main && git push origin vx.y.z
# 3. O workflow .github/workflows/release.yml cria a release com
#    setup.exe + .sig + zip + latest.json (o feed do auto-update)
```

A chave privada de assinatura vive **somente** como secret do GitHub Actions
(`AKUMALABS_SIGNING_KEY`) — nunca no computador, nunca no repositório. Só a chave
pública fica no código (`app/assets/update-key.pub`), que é pública por natureza.

## Desenvolvimento

```powershell
cargo test --workspace        # testes unitários/de integração (offline)
cargo build --release -p voxhub-app -p voxhub-server
```

Nota: parte da suíte de autotests de UI do upstream pressupõe a tela inicial original (aba "Criar servidor" + campo de endereço), removidas nesta distribuição; os testes unitários do hub e do protocolo seguem válidos.

## Licença

**Uso privado da AkumaLabs — todos os direitos reservados** (veja `LICENSE`):
usar e redistribuir o app sem alteração dentro da comunidade; modificar,
redistribuir modificado ou usar a marca sem autorização por escrito, não.
A logo AkumaLabs (`app/assets/logo/`) é arte da marca própria. Bibliotecas,
fontes e ícones de terceiros: `THIRD-PARTY-NOTICES.md`.
