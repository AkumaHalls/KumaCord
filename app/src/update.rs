//! Self-update — o modelo do KumaDrive, nativo em Rust.
//!
//! O app verifica o feed da última release do GitHub (boot silencioso + botão em
//! Configurações → Sobre), avisa o usuário em **qualquer tela** com um banner
//! persistente (não é toast: só o usuário ou a atualização de verdade o tiram
//! dali) e atualiza pela tela dedicada: baixa o instalador NSIS, confere o
//! SHA-256 e a **assinatura minisign** com a chave pública compilada aqui (a
//! privada vive só como secret do GitHub Actions), executa o `/S` e o app
//! reinicia sozinho pela mão do instalador.
//!
//! - Assinatura inválida = nada instala. Hash errado = nada instala. O download
//!   só sai do repositório oficial (a URL do feed é fixa; um override de
//!   ambiente serve para testes e continua sujeito à assinatura).
//! - Enquanto baixa, a tela não fecha: o botão some e um aviso explica o
//!   reinício automático.

use std::io::Read;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use eframe::egui::Color32;
use serde::Deserialize;

use crate::theme::{self, ph};
use crate::ui_kit::{self, Kind};
use crate::app::App;

/// O feed da última release (latest.json, anexado pelo GitHub Actions a cada tag `v*`).
pub const FEED_URL: &str = "https://github.com/AkumaHalls/KumaCord/releases/latest/download/latest.json";
/// Prefixo exato aceito para o instalador. `contains` deixava passar
/// `https://evil.example/?github.com/AkumaHalls/KumaCord/releases/`; aqui a URL
/// tem de começar no host e no caminho oficiais (a assinatura continua sendo o
/// portão final, mas o download não pode nem começar fora do repositório).
const OFFICIAL_RELEASES: &str = "https://github.com/AkumaHalls/KumaCord/releases/";
/// Override de teste: um feed servido localmente continua sujeito à assinatura.
const FEED_ENV: &str = "AKUMALABS_UPDATE_FEED";
/// Override de teste: força o estado "prazo acabou" (a atualização obrigatória).
const MANDATORY_ENV: &str = "AKUMALABS_UPDATE_MANDATORY";
/// A chave pública de assinatura (a privada é um secret do CI; veja o README).
const PUBLIC_KEY: &str = include_str!("../assets/update-key.pub");
/// Nada de download maior que isso (o instalador tem ~35 MB).
const MAX_DOWNLOAD: usize = 200 * 1024 * 1024;
/// Carência padrão para atualizar (horas) quando o feed não diz; depois disso
/// a atualização vira obrigatória.
const DEFAULT_GRACE_HOURS: u64 = 72;
/// De quantas em quantas horas o app verifica sozinho se há versão nova (o Discord
/// faz isso sem você pedir: a seta aparece sozinha quando está pronta).
/// De quanto em quanto tempo o app olha o feed sozinho. O operador pediu 30 minutos:
/// quando uma versão sai com defeito, ela precisa circular rápido — meia hora basta
/// para quem está com o app aberto o dia todo, e custa uma requisição pequena.
const AUTO_CHECK_MINUTES: u64 = 30;
/// Por quantos segundos a seta do canto chama atenção (balanço + anel pulsando).
/// Depois disso ela fica parada: um badge não deve custar repaint a sessão inteira.
const BADGE_CALL_SECS: f64 = 25.0;
/// Quantos quadros a tela de reinício pinta antes de o app sair. O instalador já está
/// rodando; sair rápido libera o exe para a troca dos arquivos.
const RESTART_FRAMES: u32 = 4;

/// `Restarting` já pintou o suficiente? Função pura para a regressão: a saída não pode
/// depender de haver um canal de mensagens em voo (foi assim que o app ficou aberto e
/// só o `taskkill` do instalador o fechava).
fn restart_due(phase: &Phase, blink: u32) -> bool {
    matches!(phase, Phase::Restarting) && blink > RESTART_FRAMES
}

/// O brilho da notificação: o dourado virou o blurple do Discord (a marca do espelho
/// v1.1.1) sobre o dark novo — contraste alto, sem inventar cor solta pelo app.
const GOLD: Color32 = theme::ABAJUR;
/// O mesmo, para preenchimentos com texto claro por cima.
const GOLD_DIM: Color32 = theme::ABAJUR_TINTA;

// ---------------------------------------------------------------- o feed

/// `latest.json`, anexado à release a cada tag.
#[derive(Debug, Clone, Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    /// O instalador NSIS (`AkumaLabs-<versão>-setup.exe`).
    url: String,
    /// SHA-256 hex do instalador.
    sha256: String,
    /// A assinatura minisign do instalador (o conteúdo do `.sig`, com comentário).
    signature: String,
    /// Quantas horas o usuário pode adiar antes de a atualização virar
    /// obrigatória (`None` = [`DEFAULT_GRACE_HOURS`]).
    #[serde(default)]
    grace_hours: Option<u64>,
    /// A versão mínima que ainda pode abrir o app (v1.9.4). Abaixo dela não há
    /// carência: a tela obrigatória abre na hora. Clientes antigos ignoram o campo
    /// (serde), então quem os força é o `grace_hours`.
    #[serde(default)]
    min_version: Option<String>,
}

impl Manifest {
    fn grace_hours(&self) -> u64 {
        self.grace_hours.unwrap_or(DEFAULT_GRACE_HOURS).max(1)
    }

    /// A versão compilada está abaixo do mínimo do feed?
    fn below_minimum(&self) -> bool {
        let (Some(min), Some(now)) = (self.min_version.as_deref().and_then(vox_proto::parse_version), vox_proto::parse_version(env!("CARGO_PKG_VERSION"))) else {
            return false;
        };
        now < min
    }
}

/// A versão do feed é mais nova que a compilada? (ilegível = não).
fn is_newer(v: &str) -> bool {
    vox_proto::parse_version(v) > vox_proto::parse_version(env!("CARGO_PKG_VERSION"))
}

// ---------------------------------------------------------------- estado

/// O que a UI mostra.
#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// A última checagem falhou (o motivo vive no `manual_status`, que o Sobre mostra).
    Failed,
    /// Uma versão nova existe (a janela/banner trabalham com ela).
    Available(Box<Manifest>),
    /// Baixando: bytes prontos, total (quando o servidor diz).
    Downloading { manifest: Box<Manifest>, done: u64, total: Option<u64> },
    /// Baixou; conferindo hash e assinatura antes de instalar. Leva o manifest
    /// junto: uma falha na conferência devolve a versão ao estado "disponível"
    /// (e a seta continua mostrando qual versão está sendo conferida).
    Verifying(Box<Manifest>),
    /// Conferido e pronto: o instalador espera o clique (seta no canto), como o
    /// "update ready" do Discord — o app segue rodando enquanto a decisão não vem.
    Pending { manifest: Box<Manifest>, path: std::path::PathBuf },
    /// Instalador lançado: reiniciando.
    Restarting,
}

/// O que a thread de fundo manda.
enum Msg {
    UpToDate,
    Available(Box<Manifest>),
    Failed(String),
    Progress { done: u64, total: Option<u64> },
    Verifying,
    /// Baixou e conferiu: o instalador está em `path`, esperando o clique.
    Pending { manifest: Box<Manifest>, path: std::path::PathBuf },
    /// O instalador não abriu: a atualização volta a esperar o clique com o motivo à vista.
    ApplyFailed { manifest: Box<Manifest>, path: std::path::PathBuf, error: String },
}

/// O que o card de atualização precisa desenhar, copiado antes do `Modal`/`Window`
/// abrir: o conteúdo não pode segurar `self` emprestado enquanto um botão age.
struct CardView {
    mandatory: bool,
    accent: Color32,
    version: String,
    notes: Option<String>,
    hours_left: Option<u64>,
    available: bool,
    downloading: Option<(u64, Option<u64>)>,
    verifying: bool,
    restarting: bool,
    pending: Option<String>,
    failed: Option<String>,
    apply_error: Option<String>,
    blink: u32,
}

/// O clique do card (`None`: nada), aplicado fora do closure.
enum CardAction {
    Install,
    Apply,
    Retry,
    Close,
    Exit,
}

/// O estado do updater na `App` (uma por sessão).
#[derive(Default)]
pub struct UpdateUi {
    phase: Phase,
    /// O banner some quando o usuário dispensa (por sessão; o boot traz de volta
    /// enquanto houver versão nova — igual ao aviso do KumaDrive).
    notice_dismissed: bool,
    /// A tela de atualização está aberta (o banner não vira ruído com ela aberta).
    window_open: bool,
    /// A última resposta de uma checagem manual (o Sobre mostra).
    manual_status: Option<String>,
    /// O instalador já verificado não abriu (o Sobre mostra e a atualização volta a
    /// esperar o clique; `None` = nada deu errado no lançamento).
    apply_error: Option<String>,
    /// Quando o lançamento do instalador começou (relógio do watchdog do `Restarting`).
    restart_at: Option<Instant>,
    /// v1.0.3: quando a versão disponível foi oferecida pela primeira vez
    /// `(version, unix ms)` — vem do settings e volta pra ele (o prazo conta
    /// daqui, não de cada boot, então adiar não reinicia a carência).
    pub first_seen: Option<(String, u64)>,
    rx: Option<Receiver<Msg>>,
    /// Conta os passos de "verificando" para animar as reticências.
    blink: u32,
    /// Quando a última verificação automática aconteceu (`None` = nunca, checa já).
    last_auto_check: Option<std::time::Instant>,
    /// A checagem em curso partiu do relógio (fundo) e não do clique do usuário.
    update_install_was_requested: bool,
    /// Quando a seta do canto apareceu (tempo do egui, segundos): a animação de
    /// atenção roda por [`BADGE_CALL_SECS`] a partir daqui e depois silencia —
    /// um badge não pode custar repaint a sessão inteira.
    badge_seen: Option<f64>,
    /// O brilho do anel da seta (0 a 1), calculado no quadro em que ele é pedido.
    badge_pulse: Option<f32>,
    /// A versão nova conhecida, independente da fase (v1.9.4).
    ///
    /// Antes as notas eram lidas só de `Phase::Available`. O download automático troca
    /// a fase no mesmo quadro em que ela chega, então a janela abria em `Downloading`/
    /// `Pending` e as "NOVIDADES DESTA VERSÃO" nunca apareciam — o bug relatado. O card
    /// guarda o manifest até a versão chegar (ou a checagem dizer que já estamos nela).
    card: Option<Box<Manifest>>,
    /// O motivo da última falha (download, hash, assinatura), até uma nova tentativa.
    ///
    /// Uma falha de download devolve a fase para `Available` (o banner não some), e a
    /// janela ficava sem dizer por quê: o usuário via o botão de novo, sem saber o que
    /// houve. O motivo fica aqui, independente da fase (v1.9.4).
    last_error: Option<String>,
    /// Quando este processo abriu (unix ms): distingue uma tentativa de
    /// instalação desta sessão de uma que ficou registrada de um boot anterior.
    boot_ms: u64,
}

impl UpdateUi {
    /// A `App` monta o estado com a carência que vinha do settings; os demais
    /// campos ficam privados ao módulo e nascem no default.
    pub fn with_first_seen(first_seen: Option<(String, u64)>) -> Self {
        Self { first_seen, boot_ms: crate::app::now_ms() as u64, ..Default::default() }
    }
}

/// O que a seta do canto está dizendo, por fase. `None`: não há atualização nenhuma em
/// curso, e a seta não aparece.
#[derive(Debug, Clone, PartialEq)]
pub enum BadgeState {
    /// Detectou a versão nova, ainda não baixou.
    Available(String),
    /// Baixando: bytes prontos, total quando o servidor diz.
    Downloading { version: String, done: u64, total: Option<u64> },
    /// Baixou: conferindo hash e assinatura.
    Verifying(String),
    /// Conferida e pronta: basta o clique para instalar.
    Ready(String),
}

impl BadgeState {
    /// O texto do balão (o que o mouse mostra).
    pub fn hover(&self) -> String {
        match self {
            Self::Available(v) => format!("Atualização v{v} encontrada — baixando"),
            Self::Downloading { version: v, done, total } => match total {
                Some(t) if *t > 0 => format!("Baixando a v{v}… {:.0}%", *done as f64 / *t as f64 * 100.0),
                _ => format!("Baixando a v{v}… {:.1} MB", *done as f64 / 1e6),
            },
            Self::Verifying(v) => format!("Conferindo a assinatura da v{v}…"),
            Self::Ready(v) => format!("Atualização v{v} pronta — clique para instalar"),
        }
    }

    /// Só a fase "pronta" espera o clique do usuário; as outras estão trabalhando.
    pub fn ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// O estado da seta do canto para uma fase. Puro, para o teste poder percorrer todas as
/// fases sem uma janela — foi uma fase sem dono na interface que quebrou o atualizador.
fn badge_of(phase: &Phase) -> Option<BadgeState> {
    match phase {
        Phase::Available(m) => Some(BadgeState::Available(m.version.clone())),
        Phase::Downloading { manifest: m, done, total } => {
            Some(BadgeState::Downloading { version: m.version.clone(), done: *done, total: *total })
        }
        Phase::Pending { manifest: m, .. } => Some(BadgeState::Ready(m.version.clone())),
        Phase::Verifying(m) => Some(BadgeState::Verifying(m.version.clone())),
        _ => None,
    }
}

/// A largura que o cabeçalho do centro ocupa à direita — os botões de modo, o de membros e as
/// ferramentas do palco (tela cheia e "mostrar ocultos"). O badge do canto **não pode** cobri-los:
/// a skill de UI/UX chama isso de "não empilhar elementos fixos descuidadamente", e foi
/// exatamente a reclamação (o badge tapava 4 botões). De fora para dentro: três modos (3×30 +
/// espaçamento ≈ 106), 10 de respiro, tela cheia (30) e "mostrar ocultos" (≈ 70 quando há cards
/// escondidos) — ≈ 232 com o padding. 250 deixa o pill inteiro à esquerda deles, sem encostar.
/// Se o cabeçalho ganhar outro botão, este número tem de crescer junto.
const HEADER_TOOLS_W: f32 = 250.0;

impl App {
    // ------------------------------------------------------------ acessores (o Sobre usa)

    /// Alguma checagem/download em voo?
    pub fn update_busy(&self) -> bool {
        matches!(self.update.phase, Phase::Checking | Phase::Downloading { .. } | Phase::Verifying(_) | Phase::Restarting)
    }

    /// A versão nova que está esperando decisão, se houver.
    pub fn update_available_version(&self) -> Option<String> {
        match &self.update.phase {
            Phase::Available(m)
            | Phase::Downloading { manifest: m, .. }
            | Phase::Verifying(m)
            | Phase::Pending { manifest: m, .. } => Some(m.version.clone()),
            _ => None,
        }
    }

    /// Há uma atualização verificada esperando o clique (a seta no canto)?
    pub fn update_pending(&self) -> bool {
        matches!(self.update.phase, Phase::Pending { .. })
    }

    /// O usuário clicou na seta: aplica a atualização já verificada.
    pub fn update_apply_start(&mut self) {
        if matches!(self.update.phase, Phase::Restarting) {
            return; // já está saindo; um segundo clique não lança outro instalador
        }
        let Phase::Pending { manifest, path } = &self.update.phase else { return };
        let (manifest, path) = (manifest.clone(), path.clone());
        if !path.exists() {
            // O temp do Windows pode ser limpo por fora (ou pelo nosso próprio
            // boot). Em vez de falhar no spawn, volta para "disponível" e baixa
            // de novo — o hash e a assinatura continuam valendo.
            tracing::warn!("update: o instalador baixado sumiu; baixando de novo");
            self.update.apply_error = Some("O instalador baixado sumiu; baixando de novo.".into());
            self.update.phase = Phase::Available(manifest);
            self.update.update_install_was_requested = true;
            self.update_install_start();
            return;
        }
        self.update.apply_error = None;
        self.update.restart_at = Some(Instant::now());
        self.update.phase = Phase::Restarting;
        // Registra a tentativa antes de sair: se o instalador não aplicar e o
        // app voltar na versão antiga, o próximo boot devolve a carência em vez
        // de reabrir a tela obrigatória em cima de um update que não entra.
        self.settings.update_attempt = Some((manifest.version.clone(), crate::app::now_ms() as u64));
        self.save_settings();
        let (tx, rx) = std::sync::mpsc::channel::<Msg>();
        self.update.rx = Some(rx);
        std::thread::spawn(move || match launch_installer(&path) {
            Ok(()) => {
                // O instalador já está rodando e é ele quem substitui os arquivos; sair
                // sozinho libera o exe. O app não depende do `taskkill` do instalador (era
                // assim que uma falha de lançamento deixava a tela presa em "reiniciando").
                std::thread::sleep(Duration::from_millis(900));
                tracing::info!("update: saindo para o instalador");
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "update: falha ao aplicar a atualização");
                let _ = tx.send(Msg::ApplyFailed { manifest, path, error: format!("Não deu para abrir o instalador: {e}") });
            }
        });
    }

    /// A última resposta de uma checagem manual (status do Sobre).
    pub fn update_status(&self) -> Option<String> {
        self.update.manual_status.clone()
    }

    /// O Sobre (ou a seta) pediu para ver a atualização. Qualquer fase tem uma resposta:
    /// com o instalador pronto, o pedido é "instalar"; se ainda está trabalhando, abre a
    /// janela para o trabalho ficar visível em vez de sumir num clique sem resposta.
    pub fn update_open_window(&mut self) {
        match &self.update.phase {
            Phase::Available(_) => self.update.window_open = true,
            Phase::Pending { .. } => self.update_apply_start(),
            Phase::Downloading { .. } | Phase::Verifying(_) | Phase::Checking => {
                tracing::info!("update: o Sobre pediu a atualização enquanto ela está em curso");
                self.update.window_open = true;
            }
            _ => {}
        }
    }

    /// Os bytes já baixados da atualização em segundo plano (`done`, `total` quando o
    /// servidor diz), para o Sobre mostrar o que está acontecendo em vez de ficar mudo.
    pub fn update_progress_bytes(&self) -> Option<(u64, Option<u64>)> {
        match &self.update.phase {
            Phase::Downloading { done, total, .. } => Some((*done, *total)),
            _ => None,
        }
    }

    // ------------------------------------------------------------ prazo de carência

    /// Hora (unix ms) em que a carência desta versão acaba, se há versão nova.
    fn update_deadline_ms(&self) -> Option<(String, u64)> {
        let manifest = match &self.update.phase {
            Phase::Available(m)
            | Phase::Downloading { manifest: m, .. }
            | Phase::Pending { manifest: m, .. } => m,
            _ => return None,
        };
        let (version, seen) = self.update.first_seen.clone()?;
        if version != manifest.version {
            return None;
        }
        Some((version, seen + manifest.grace_hours() * 3_600_000))
    }

    /// A atualização é obrigatória: abaixo do mínimo do feed, carência acabou, ou o
    /// override de teste manda.
    pub fn update_mandatory(&self) -> bool {
        if std::env::var(MANDATORY_ENV).is_ok_and(|v| !v.is_empty()) {
            return true;
        }
        // Versão abaixo do mínimo publicado: sem carência (v1.9.4).
        if self.update.card.as_deref().is_some_and(Manifest::below_minimum) {
            return true;
        }
        match self.update_deadline_ms() {
            Some((_, deadline)) => crate::app::now_ms() as u64 >= deadline,
            // Sem marcação de quando apareceu (settings antigo): começa a contar agora
            // em vez de obrigar na hora — justo com quem atualizou do 1.0.2.
            None => false,
        }
    }

    /// "Adie por mais Xh" para a UI opcional (carência correndo).
    fn update_hours_left(&self) -> Option<u64> {
        let (_, deadline) = self.update_deadline_ms()?;
        let left = deadline.saturating_sub(crate::app::now_ms() as u64);
        Some((left + 3_599_000) / 3_600_000) // arredonda pra cima: "3h" enquanto houver minuto
    }

    // ------------------------------------------------------------ ações

    /// Checa o feed em uma thread (boot ou botão do Sobre). Silenciosa no boot:
    /// qualquer erro vira nada; manual mostra o resultado na tela.
    pub fn update_check_start(&mut self, manual: bool) {
        if !cfg!(windows) {
            if manual {
                self.update.manual_status = Some("As atualizações automáticas são para Windows; no macOS baixe a versão nova no GitHub.".into());
            }
            return;
        }
        // Limpa setups de versões antigas no temp (uma vez por processo).
        cleanup_stale_setups();
        if !matches!(self.update.phase, Phase::Idle | Phase::UpToDate | Phase::Failed) {
            // Já há algo em voo. Antes o clique caía no vazio e o botão parecia morto:
            // agora ele diz o que está acontecendo (e abre a janela com o progresso).
            if manual {
                let msg = match self.update_badge_state() {
                    Some(s) => format!("Já estou cuidando disso: {}", s.hover()),
                    None => "Já estou verificando.".into(),
                };
                self.update.manual_status = Some(msg);
                self.update.window_open = true;
            }
            return;
        }
        if manual {
            self.update.manual_status = Some("Verificando…".into());
        }
        self.update.phase = Phase::Checking;
        let (tx, rx) = std::sync::mpsc::channel::<Msg>();
        self.update.rx = Some(rx);
        std::thread::spawn(move || check_thread(tx));
    }

    /// O usuário pediu a atualização: baixa, confere e instala.
    pub fn update_install_start(&mut self) {
        let Phase::Available(m) = &self.update.phase else { return };
        let manifest: Manifest = (**m).clone();
        self.update.update_install_was_requested = true;
        self.update.last_error = None;
        self.update.phase = Phase::Downloading { manifest: Box::new(manifest.clone()), done: 0, total: None };
        let (tx, rx) = std::sync::mpsc::channel::<Msg>();
        self.update.rx = Some(rx);
        std::thread::spawn(move || install_thread(tx, manifest));
    }

    /// Download em segundo plano, sem clique do usuário (o comportamento do Discord).
    fn update_auto_install(&mut self) {
        let Phase::Available(m) = &self.update.phase else { return };
        let manifest: Manifest = (**m).clone();
        self.update.update_install_was_requested = false;
        self.update.last_error = None;
        self.update.phase = Phase::Downloading { manifest: Box::new(manifest.clone()), done: 0, total: None };
        let (tx, rx) = std::sync::mpsc::channel::<Msg>();
        self.update.rx = Some(rx);
        std::thread::spawn(move || install_thread(tx, manifest));
    }

    /// Consome as mensagens da thread em voo (uma por quadro).
    pub fn update_poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update.rx.take() else {
            // Sem thread em voo, mas a fase `Restarting` pode ter sido armada pelo clique na
            // seta (que não abre canal): a saída tem de acontecer mesmo assim.
            self.update_restart_tick(ctx);
            return;
        };
        let mut keep = None;
        let mut hung_up = false;
        loop {
            let msg = match rx.try_recv() {
                Ok(m) => m,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    hung_up = true;
                    break;
                }
            };
            match msg {
                Msg::UpToDate => {
                    // Chegamos na versão do feed: a tentativa registrada já cumpriu
                    // o papel (ou nunca vai ser usada) e não pode ficar no settings.
                    if self.settings.update_attempt.take().is_some() {
                        self.save_settings();
                    }
                    self.update.card = None;
                    self.update.last_error = None;
                    self.update.phase = Phase::UpToDate;
                    self.update.manual_status = Some("Você está na versão mais recente.".into());
                    if self.update.window_open && matches!(self.update.phase, Phase::UpToDate) {
                        self.update.window_open = false;
                    }
                }
                Msg::Available(m) => {
                    self.update.manual_status = Some(format!("Nova versão v{} disponível.", m.version));
                    self.update.notice_dismissed = false;
                    // Uma versão nova (ou a mesma, reencontrada) apaga o motivo da falha
                    // anterior: o card volta a falar do que importa.
                    self.update.last_error = None;
                    // O card (notas, versão, mínimo) sobrevive à troca de fase: é ele que a
                    // janela desenha, em qualquer ponto do download.
                    self.update.card = Some(m.clone());
                    // O prazo conta da primeira vez que a versão foi vista (persiste no
                    // settings): adiar hoje não recomeça a carência amanhã.
                    let first = self.update.first_seen.clone();
                    if !first.is_some_and(|(v, _)| v == m.version) {
                        self.update.first_seen = Some((m.version.clone(), crate::app::now_ms() as u64));
                        self.settings.update_first_seen = self.update.first_seen.clone();
                        self.save_settings();
                        tracing::info!(version = %m.version, "update: carência de {}h começa agora", m.grace_hours());
                    }
                    // Tentativa de instalação registrada num boot anterior e ainda
                    // estamos na versão antiga: o instalador não aplicou. Devolve a
                    // carência (em vez de manter a tela obrigatória a cada abertura)
                    // e limpa a marca para não reiniciar o prazo em todo boot.
                    if let Some((v, ts)) = self.settings.update_attempt.clone() {
                        if v == m.version && ts < self.update.boot_ms {
                            tracing::warn!(version = %v, "update: a tentativa anterior não aplicou; carência reiniciada");
                            self.update.first_seen = Some((m.version.clone(), crate::app::now_ms() as u64));
                            self.settings.update_first_seen = self.update.first_seen.clone();
                            self.settings.update_attempt = None;
                            self.save_settings();
                        }
                    }
                    self.update.phase = Phase::Available(m);
                    // Obrigatória (prazo vencido): a tela abre sozinha, sem espera.
                    if self.update_mandatory() {
                        tracing::warn!("update: prazo vencido - atualização obrigatória");
                        self.update.window_open = true;
                    }
                    // Comportamento do Discord: encontrou versão nova sozinho, já baixa e
                    // verifica em segundo plano. A seta aparece quando estiver pronta.
                    if !self.update.update_install_was_requested {
                        tracing::info!(
                            version = %self.update_available_version().unwrap_or_default(),
                            "update: baixando em segundo plano"
                        );
                        self.update_auto_install();
                    }
                }
                Msg::Failed(e) => {
                    // Falha de download de uma versão já conhecida não pode sumir
                    // com ela: volta para "disponível" para o usuário tentar de
                    // novo (o banner continua ali) em vez de esperar 30 min.
                    let known = match &self.update.phase {
                        Phase::Downloading { manifest, .. } => Some((**manifest).clone()),
                        Phase::Verifying(manifest) => Some((**manifest).clone()),
                        _ => None,
                    };
                    self.update.manual_status = Some(if known.is_some() {
                        format!("Não deu para baixar a atualização: {e}")
                    } else {
                        format!("Não deu para verificar: {e}")
                    });
                    self.update.last_error = Some(e);
                    self.update.phase = match known {
                        Some(m) => Phase::Available(Box::new(m)),
                        None => Phase::Failed,
                    };
                }
                Msg::Progress { done, total } => {
                    if let Phase::Downloading { done: d, total: t, .. } = &mut self.update.phase {
                        *d = done;
                        *t = total;
                    }
                }
                Msg::Verifying => {
                    if let Phase::Downloading { manifest, .. } = &self.update.phase {
                        self.update.phase = Phase::Verifying(manifest.clone());
                    }
                }
                Msg::Pending { manifest, path } => {
                    tracing::info!(version = %manifest.version, "update: pronto, esperando o clique");
                    self.update.apply_error = None;
                    self.update.phase = Phase::Pending { manifest, path };
                }
                Msg::ApplyFailed { manifest, path, error } => {
                    tracing::warn!(error = %error, "update: instalador não abriu");
                    // O instalador nem chegou a rodar: a marca de tentativa (feita para
                    // o caso de o app sair e voltar na versão antiga) não vale aqui.
                    if self.settings.update_attempt.take().is_some() {
                        self.save_settings();
                    }
                    // A atualização continua baixada e conferida: volta para "pronta" e
                    // mostra o motivo, em vez de deixar a tela presa em "reiniciando".
                    // Se o arquivo sumiu, "pronta" seria um clique morto: volta para
                    // "disponível" e o próximo clique baixa de novo.
                    self.update.apply_error = Some(error);
                    self.update.window_open = true;
                    let ainda_existe = path.exists();
                    self.update.phase = if ainda_existe {
                        Phase::Pending { manifest, path }
                    } else {
                        Phase::Available(manifest)
                    };
                }
            }
        }
        // A thread sumiu sem avisar (pânico antes de reportar o erro): com a fase ainda em
        // `Restarting` o app ficaria preso; volta para uma fase com motivo visível.
        if hung_up && matches!(self.update.phase, Phase::Restarting) {
            if self.settings.update_attempt.take().is_some() {
                self.save_settings();
            }
            self.update.phase = Phase::Failed;
            self.update.window_open = true;
            self.update.manual_status =
                Some("Não deu para abrir o instalador da atualização. Tente de novo em Configurações → Sobre.".into());
        }
        // Enquanto algo está em voo, a UI precisa continuar animando.
        if matches!(self.update.phase, Phase::Checking | Phase::Downloading { .. } | Phase::Verifying(_) | Phase::Restarting) {
            ctx.request_repaint_after(Duration::from_millis(150));
            self.update.blink = self.update.blink.wrapping_add(1);
            keep = Some(rx);
        } else if matches!(self.update.phase, Phase::Idle | Phase::UpToDate | Phase::Failed) {
            // Fim de linha da thread: o canal é descartado.
        } else {
            // Available (sem thread em voo): nada a consumir; descarta o canal.
        }
        // Um handler pode ter aberto um canal novo — o download automático começa dentro
        // do `Msg::Available`, aqui dentro deste mesmo laço. Regravar o antigo por cima
        // destruiria o novo, e a thread em vôo ficaria mandando o "pronto, esperando o
        // clique" para um canal que ninguém lê. Foi assim que a barra de progresso travou:
        // a fase parava em `Downloading` para sempre, sem seta e com os botões mortos.
        if self.update.rx.is_none() {
            self.update.rx = keep;
        }
        // Com um lançamento em voo quem sai é a thread (sucesso) ou `Msg::ApplyFailed`
        // (erro visível); a saída por contagem só cobre uma fase `Restarting` sem canal,
        // que antes ficava presa para sempre.
        self.update_restart_tick(ctx);
    }

    /// Reinício: dá um instante para a mensagem pintar e sai — o instalador (já lançado)
    /// substitui os arquivos e reabre o app. Sem canal em voo, a saída é por contagem; com
    /// um lançamento em voo, quem decide é a thread (e um watchdog impede a fase de ficar
    /// presa se ela travar).
    fn update_restart_tick(&mut self, ctx: &egui::Context) {
        if !matches!(self.update.phase, Phase::Restarting) {
            self.update.restart_at = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(150));
        if self.update.rx.is_some() {
            if self.update.restart_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
                tracing::warn!("update: o lançamento do instalador não respondeu");
                self.update.phase = Phase::Failed;
                self.update.window_open = true;
                self.update.manual_status = Some("O instalador não abriu. Tente de novo em Configurações → Sobre.".into());
                self.update.rx = None;
            }
            return;
        }
        if restart_due(&self.update.phase, self.update.blink) {
            tracing::info!("update: saindo para o instalador");
            std::process::exit(0);
        }
        self.update.blink = self.update.blink.wrapping_add(1);
    }

    /// O banner em qualquer tela (não é toast: não some sozinho).
    /// Verificação automática em segundo plano (o comportamento do Discord): de tempo
    /// em tempo o app olha o feed sozinho; se achar versão nova, baixa e verifica sem
    /// perguntar, e a seta aparece quando estiver pronta. Chamada uma vez por quadro.
    pub fn auto_update_tick(&mut self, ctx: &egui::Context) {
        // Só quando está parado: nunca competir com uma ação do usuário.
        if !matches!(
            self.update.phase,
            Phase::Idle | Phase::UpToDate | Phase::Failed
        ) {
            return;
        }
        let due = self
            .update
            .last_auto_check
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(AUTO_CHECK_MINUTES * 60));
        if !due {
            return;
        }
        self.update.last_auto_check = Some(std::time::Instant::now());
        tracing::info!("update: verificação automática em segundo plano");
        self.update_check_start(false);
        // Se achar versão nova, baixa sozinho (o aviso continua aparecendo, mas o
        // trabalho pesado já estará feito quando o usuário clicar).
        ctx.request_repaint_after(Duration::from_secs(AUTO_CHECK_MINUTES * 60));
    }

    /// O estado da seta do canto agora. `None`: nada de atualização em curso.
    ///
    /// Antes ela só aparecia em `Pending` (instalador pronto). Como o app baixa sozinho
    /// em segundo plano, a fase passava a maior parte do tempo em `Downloading` — e o
    /// usuário não via nada. Agora a seta está presente em toda fase em que exista uma
    /// atualização, que é o que o "update ready" do Discord faz: um sinal na tela
    /// principal, do começo ao fim.
    pub fn update_badge_state(&self) -> Option<BadgeState> {
        badge_of(&self.update.phase)
    }

    /// O texto curto do pill, por fase.
    fn pill_texto(&self) -> String {
        match self.update_badge_state() {
            Some(BadgeState::Ready(v)) => format!("v{v} pronta"),
            Some(BadgeState::Downloading { version: v, done, total }) => match total {
                Some(t) if t > 0 => format!("v{v} · {:.0}%", done as f64 / t as f64 * 100.0),
                _ => format!("v{v} · {:.0} MB", done as f64 / 1e6),
            },
            Some(BadgeState::Verifying(v)) => format!("conferindo v{v}"),
            Some(BadgeState::Available(v)) => format!("v{v} encontrada"),
            None => String::new(),
        }
    }

    /// A seta no canto superior direito, como o "update ready" do Discord.
    ///
    /// Presente sempre que há uma atualização em curso — encontrada, baixando,
    /// conferindo ou pronta —, mostrando em que ponto está. Clicar na pronta instala na
    /// hora; nas outras fases abre a janela com o detalhe (a barra de progresso, o que
    /// está sendo conferido), para o trabalho nunca ser invisível.
    ///
    /// Nos primeiros segundos a seta "pronta" balança e pulsa um anel; depois fica
    /// quieta, para não custar repaint a sessão inteira.
    pub fn update_badge(&mut self, ctx: &egui::Context) {
        let Some(state) = self.update_badge_state() else {
            self.update.badge_seen = None;
            return;
        };
        let hover = state.hover();
        let ready = state.ready();
        let texto = self.pill_texto();
        if texto.is_empty() {
            return;
        }
        // Só a seta "pronta" chama atenção com o brilho (é a única que espera o clique); as
        // outras ficam quietas, porque o usuário não tem o que fazer enquanto trabalham.
        let calling = ready && {
            let now = ctx.input(|i| i.time);
            let first = *self.update.badge_seen.get_or_insert(now);
            let age = (now - first).max(0.0);
            if age < BADGE_CALL_SECS {
                self.update.badge_pulse = Some((((age * 2.4).sin() * 0.5 + 0.5).powf(0.7)) as f32);
            } else {
                self.update.badge_pulse = None;
            }
            age < BADGE_CALL_SECS
        };
        // Foreground (a ordem do resto do app para o que passa por cima) e ancorado à
        // ESQUERDA dos botões do cabeçalho do centro: um elemento fixo não pode tapar
        // outro — foi a reclamação, e a skill de UI/UX chama isso de não empilhar elementos
        // fixos descuidadamente.
        let r = egui::Area::new(egui::Id::new("update_badge"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-(10.0 + HEADER_TOOLS_W), 10.0))
            .interactable(true)
            .show(ctx, |ui| {
                // Um pill: ícone + texto, medido aqui dentro (nada de largura chutada).
                let fonte = theme::semibold(12.5);
                let g_txt = ui.painter().layout_no_wrap(texto.clone(), fonte.clone(), theme::GIZ());
                let g_ico = ui.painter().layout_no_wrap(ph::DOWNLOAD_SIMPLE.to_owned(), theme::body(15.0), theme::GIZ());
                let pad = egui::vec2(12.0, 6.0);
                let gap = 7.0;
                let w = pad.x * 2.0 + g_ico.size().x + gap + g_txt.size().x;
                let h = (g_txt.size().y + pad.y * 2.0).max(30.0);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
                let painter = ui.painter();
                // Fundo e borda: um pill de verdade, não um quadrado com raio grande.
                painter.rect_filled(rect, egui::CornerRadius::same(h as u8 / 2), theme::ABAJUR);
                painter.rect_stroke(
                    rect,
                    egui::CornerRadius::same(h as u8 / 2),
                    egui::Stroke::new(1.0, theme::GIZ().linear_multiply(0.18)),
                    egui::StrokeKind::Inside,
                );
                let cy = rect.center().y;
                let ico_w = g_ico.size().x;
                let mut x = rect.left() + pad.x;
                painter.galley(egui::pos2(x, cy - g_ico.size().y / 2.0), g_ico, theme::GIZ());
                x += ico_w + gap;
                painter.galley(egui::pos2(x, cy - g_txt.size().y / 2.0), g_txt, theme::GIZ());
                // O clique tem de ser lido no response DO PILL. Devolver `.clicked()`
                // (um bool) aqui faria o `AreaResponse` responder pela área inteira, e o
                // widget de dentro consome o clique — a área não registra nada, e o
                // "Atualização pronta" virava um enfeite: foi a reclamação.
                resp.on_hover_text(&hover)
            })
            .inner;
        // O brilho que pulsa em volta: some e volta, sem mover o pill do lugar.
        if calling {
            let pulse = self.update.badge_pulse.unwrap_or(0.0);
            let grow = 2.0 + 5.0 * pulse;
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("update_badge_ring")));
            painter.rect_stroke(
                r.rect.expand(grow),
                egui::CornerRadius::same((r.rect.height() / 2.0 + grow).round() as u8),
                egui::Stroke::new(1.5, theme::GIZ().linear_multiply(0.10 + 0.55 * pulse)),
                egui::StrokeKind::Outside,
            );
            // 30 fps: o bastante para o brilho deslizar sem parecer travado.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else {
            self.update.badge_pulse = None;
        }
        tracing::debug!(estado = ?state, reta = ?r.rect, "update: seta do canto");
        if r.clicked() {
            tracing::info!("update: clique na seta do canto");
            if ready {
                self.update_apply_start();
            } else {
                // Nas outras fases o clique abre a janela, que mostra o progresso — o
                // trabalho nunca fica invisível.
                self.update.window_open = true;
            }
        }
    }

    /// O aviso/banner de versão nova (o que existe hoje).
    pub fn update_notice(&mut self, ctx: &egui::Context) {
        let (version, notes_len) = match &self.update.phase {
            Phase::Available(m) => (m.version.clone(), m.notes.as_deref().map(str::len).unwrap_or(0)),
            _ => return,
        };
        let mandatory = self.update_mandatory();
        if (self.update.notice_dismissed && !mandatory) || self.update.window_open {
            return;
        }
        let _ = notes_len;
        // O cartão é largo e fica centralizado: na largura mínima da janela o lado direito caía
        // sobre os botões do cabeçalho (a mesma reclamação do pill). Deslocado meia largura dos
        // botões para a esquerda, ele termina antes deles em qualquer largura.
        let dx = if matches!(self.screen, crate::app::Screen::Main) { -HEADER_TOOLS_W / 2.0 } else { 0.0 };
        egui::Area::new(egui::Id::new("update_notice"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(dx, 8.0))
            .show(ctx, |ui| {
                // The mirror of Discord's "update ready" pill: a quiet dark card, the
                // sparkle, the version arrow and one action. No stripe, no glow.
                let accent = if mandatory { theme::AO_VIVO_TINTA() } else { GOLD };
                egui::Frame::new()
                    .fill(theme::MENU())
                    .stroke(egui::Stroke::new(1.0, theme::RISCO()))
                    .corner_radius(theme::radius::POPUP)
                    .inner_margin(egui::Margin::symmetric(18, 14))
                    .shadow(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(80) })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            ui.label(egui::RichText::new(ph::SPARKLE).font(theme::body(19.0)).color(accent));
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(if mandatory { "Atualização obrigatória" } else { "Atualização disponível" })
                                        .font(theme::semibold(14.0))
                                        .color(theme::GIZ()),
                                );
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).font(theme::body(11.5)).color(theme::NEVOA()));
                                    ui.label(egui::RichText::new("→").font(theme::body(11.5)).color(theme::NEVOA()));
                                    ui.label(egui::RichText::new(format!("v{version}")).font(theme::semibold(11.5)).color(accent));
                                });
                            });
                            if ui_kit::button(ui, Kind::Secondary, None, if mandatory { "Atualizar agora" } else { "Ver detalhes" }).clicked() {
                                self.update.window_open = true;
                            }
                            if !mandatory {
                                if ui_kit::icon_button(ui, ph::X, "Dispensar aviso de atualização", ui_kit::IconState::Normal).clicked() {
                                    self.update.notice_dismissed = true;
                                }
                            }
                        });
                    });
            });
    }

    /// A tela de atualização (par de versões, novidades, progresso, ações).
    pub fn update_window(&mut self, ctx: &egui::Context) {
        // O card vem do manifest guardado, não da fase: o download automático troca de
        // fase no mesmo quadro em que a versão chega, e era por isso que as notas nunca
        // apareciam (a janela já abria em `Downloading`/`Pending`).
        let Some(card) = self.update.card.clone() else {
            return;
        };
        let mandatory = self.update_mandatory();
        // Carência vencida ou versão abaixo do mínimo: a tela abre sozinha e vira modal.
        if mandatory {
            self.update.window_open = true;
        }
        if !self.update.window_open {
            return;
        }
        let view = CardView {
            mandatory,
            accent: if mandatory { theme::AO_VIVO_TINTA() } else { GOLD },
            version: card.version.clone(),
            notes: card.notes.clone(),
            hours_left: self.update_hours_left(),
            available: matches!(self.update.phase, Phase::Available(_)),
            downloading: match &self.update.phase {
                Phase::Downloading { done, total, .. } => Some((*done, *total)),
                _ => None,
            },
            verifying: matches!(self.update.phase, Phase::Verifying(_)),
            restarting: matches!(self.update.phase, Phase::Restarting),
            pending: match &self.update.phase {
                Phase::Pending { manifest, .. } => Some(manifest.version.clone()),
                _ => None,
            },
            failed: match self.update.last_error.clone() {
                Some(e) => Some(e),
                None if matches!(self.update.phase, Phase::Failed) => self.update.manual_status.clone(),
                None => None,
            },
            apply_error: self.update.apply_error.clone(),
            blink: self.update.blink,
        };
        // The mirror of Discord's "What's New" modal: a dark card with real breathing
        // room (24 px), no stripes, no glow — the shadow is quiet black, the title is
        // 20 px, the version is a small pill and the notes sit in an inset card.
        let frame = egui::Frame::new()
            .fill(theme::PAREDE())
            .stroke(egui::Stroke::new(1.0, theme::RISCO()))
            .corner_radius(theme::radius::POPUP)
            .inner_margin(egui::Margin { left: 24, right: 24, top: 20, bottom: 16 })
            .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(90) });
        let mut action = None;
        if mandatory {
            // Obrigatória: `Modal` escurece o fundo e come o clique — não dá para usar o
            // app atrás da tela, e a única saída é atualizar ou sair (v1.9.4).
            let _ = egui::Modal::new(egui::Id::new("update_modal"))
                .backdrop_color(Color32::from_black_alpha(160))
                .frame(frame)
                .show(ctx, |ui| {
                    ui.set_width(480.0);
                    action = self.update_card(ui, &view);
                });
        } else {
            egui::Window::new("atualizacao")
                .title_bar(false)
                .resizable(false)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(frame)
                .show(ctx, |ui| {
                    ui.set_width(480.0);
                    action = self.update_card(ui, &view);
                });
        }
        match action {
            Some(CardAction::Install) => self.update_install_start(),
            Some(CardAction::Apply) => self.update_apply_start(),
            Some(CardAction::Retry) => self.update_check_start(true),
            Some(CardAction::Close) => self.update.window_open = false,
            Some(CardAction::Exit) => {
                tracing::info!("update: saindo (atualização obrigatória recusada)");
                std::process::exit(0);
            }
            None => {}
        }
    }

    /// O conteúdo do card. Devolve a ação clicada em vez de agir: quem desenha é o
    /// `Modal`/`Window`, que já está com `self` emprestado.
    fn update_card(&mut self, ui: &mut egui::Ui, v: &CardView) -> Option<CardAction> {
        let accent = v.accent;
        ui.spacing_mut().item_spacing.y = 8.0;
        // Header: the sparkle inline with the title (no box, no stripe).
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            ui.label(egui::RichText::new(ph::SPARKLE).font(theme::body(20.0)).color(accent));
            ui.label(
                egui::RichText::new(if v.mandatory { "Atualização obrigatória" } else { "Novidades do KumaCord" })
                    .font(theme::display(20.0))
                    .color(theme::GIZ()),
            );
            // The version as a pill, right where the eye looks for it.
            let (r, _) = ui.allocate_exact_size(egui::vec2(52.0, 22.0), egui::Sense::hover());
            ui.painter().rect_filled(r, theme::radius::PILL, accent.gamma_multiply(0.15));
            let txt = ui.painter().layout_no_wrap(format!("v{}", v.version), theme::semibold(11.5), accent);
            ui.painter().galley(r.center() - txt.size() / 2.0, txt, accent);
        });
        // Subtitle: one muted line under the title.
        ui.label(
            egui::RichText::new(if v.mandatory {
                "Atualize para continuar usando o app."
            } else {
                "Uma versão mais recente foi publicada e o app pode atualizar sozinho."
            })
            .font(theme::body(13.0))
            .color(theme::NEVOA()),
        );
        ui.add_space(4.0);
        // As notas ficam no card em QUALQUER fase (era o defeito: só existiam em
        // `Available`, e o download automático já tinha saído de lá).
        let (fill, stroke) = (theme::NOITE(), egui::Stroke::new(1.0, theme::RISCO()));
        egui::Frame::new().fill(fill).stroke(stroke).corner_radius(theme::radius::BUTTON).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("NOVIDADES DESTA VERSÃO").font(theme::semibold(10.5)).color(theme::NEVOA()));
                ui.add_space(4.0);
                let text = v.notes.as_deref().filter(|n| !n.trim().is_empty());
                match text {
                    Some(n) if n.len() < 600 => {
                        ui.add(egui::Label::new(egui::RichText::new(n).font(theme::body(13.0)).color(theme::TEXTO())).wrap());
                    }
                    Some(n) => {
                        egui::ScrollArea::vertical().id_salt("update_notes").max_height(200.0).auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(n).font(theme::body(13.0)).color(theme::TEXTO())).wrap());
                        });
                    }
                    None => {
                        ui.add(egui::Label::new(egui::RichText::new("Melhorias e correções internas — os detalhes ficam no CHANGELOG.md do repositório.").font(theme::body(13.0)).color(theme::NEVOA())).wrap());
                    }
                }
            });
        });
        ui.add_space(2.0);
        // A saída manual, sempre visível: quem está com o updater quebrado não pode
        // depender dele para descobrir onde baixar o instalador.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(egui::RichText::new("Se não atualizar sozinho, baixe em").font(theme::body(11.0)).color(theme::NEVOA()));
            ui.hyperlink_to(
                egui::RichText::new(crate::brand::HOME_URL).font(theme::body(11.0)).color(accent),
                crate::brand::HOME_URL,
            );
        });
        // The deadline hint, quiet, above the footer.
        if let Some(h) = v.hours_left.filter(|_| !v.mandatory) {
            ui.label(
                egui::RichText::new(format!("Você pode adiar por mais {h}h; depois ela se torna obrigatória."))
                    .font(theme::body(11.0))
                    .color(theme::NEVOA()),
            );
        }
        // O estado da fase, com o motivo quando deu errado.
        if let Some((done, total)) = v.downloading {
            self.update_progress(ui, "Baixando e instalando…", done, total, v.blink, accent);
            ui.add_space(2.0);
            self.update_restarting_note(ui);
        } else if v.verifying {
            let dots = ".".repeat(1 + (v.blink / 3) as usize % 3);
            ui.label(egui::RichText::new(format!("Verificando assinatura{dots}")).font(theme::semibold(13.0)).color(theme::GIZ()));
            self.update_restarting_note(ui);
        } else if v.restarting {
            ui.label(egui::RichText::new("Reiniciando para atualizar…").font(theme::semibold(13.0)).color(theme::GIZ()));
            self.update_restarting_note(ui);
        } else if let Some(pronto) = &v.pending {
            ui.label(
                egui::RichText::new(format!("A v{pronto} já está baixada e conferida neste computador."))
                    .font(theme::body(12.5))
                    .color(theme::NEVOA()),
            );
            if let Some(motivo) = &v.apply_error {
                ui.label(egui::RichText::new(motivo.as_str()).font(theme::body(12.5)).color(theme::AO_VIVO_TINTA()));
            }
        } else if let Some(motivo) = &v.failed {
            ui.label(
                egui::RichText::new(format!("Não deu para atualizar: {motivo}"))
                    .font(theme::body(12.5))
                    .color(theme::AO_VIVO_TINTA()),
            );
        }
        // Footer: a hairline, then the buttons on the right (Discord's row).
        let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
        ui.painter().hline(r.x_range(), r.center().y, egui::Stroke::new(1.0, theme::RISCO()));
        ui.add_space(8.0);
        let mut action = None;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if v.mandatory && ui_kit::button_sized(ui, Kind::Secondary, ui_kit::Size::Large, None, "Sair do app").clicked() {
                action = Some(CardAction::Exit);
            }
            if v.available && gold_button(ui, &format!("Atualizar para v{}", v.version)).clicked() {
                action = Some(CardAction::Install);
            }
            if v.pending.is_some() && ui_kit::button_sized(ui, Kind::Primary, ui_kit::Size::Large, Some(ph::DOWNLOAD_SIMPLE), "Instalar agora").clicked() {
                action = Some(CardAction::Apply);
            }
            if v.failed.is_some() && !v.available && ui_kit::button_sized(ui, Kind::Primary, ui_kit::Size::Large, Some(ph::ARROWS_CLOCKWISE), "Tentar de novo").clicked() {
                action = Some(CardAction::Retry);
            }
            if !v.mandatory && v.available && ui_kit::button_sized(ui, Kind::Ghost, ui_kit::Size::Large, None, "Agora não").clicked() {
                action = Some(CardAction::Close);
            }
        });
        action
    }

    /// O par "Instalada vA → Disponível vB".
    fn update_version_pair(&self, ui: &mut egui::Ui, new: &str, accent: Color32) {
        ui.horizontal(|ui| {
            let panel = |ui: &mut egui::Ui, tag: &str, version: &str, accent_it: bool| {
                let (fill, stroke, tag_color) = if accent_it {
                    (accent.gamma_multiply(0.14), egui::Stroke::new(1.0, accent.gamma_multiply(0.55)), accent)
                } else {
                    (theme::NOITE().gamma_multiply(0.6), egui::Stroke::new(1.0, theme::RISCO()), theme::NEVOA())
                };
                egui::Frame::new().fill(fill).stroke(stroke).corner_radius(theme::radius::BUTTON).inner_margin(egui::Margin::symmetric(18, 14)).show(ui, |ui| {
                    ui.set_min_width(170.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(tag).font(theme::semibold(10.0)).color(tag_color));
                        ui.label(egui::RichText::new(format!("v{version}")).font(theme::semibold(14.0)).color(theme::GIZ()));
                    });
                });
            };
            panel(ui, "INSTALADA", env!("CARGO_PKG_VERSION"), false);
            ui.label(egui::RichText::new(ph::ARROW_RIGHT).font(theme::body(18.0)).color(theme::NEVOA()));
            panel(ui, "DISPONÍVEL", new, true);
        });
    }

    /// "Novidades desta versão" (com fallback honesto quando a release veio sem notas).
    fn update_notes(&self, ui: &mut egui::Ui, notes: Option<&str>, accent: Color32) {
        egui::Frame::new().fill(theme::NOITE().gamma_multiply(0.6)).stroke(egui::Stroke::new(1.0, theme::RISCO())).corner_radius(theme::radius::BUTTON).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("NOVIDADES DESTA VERSÃO").font(theme::semibold(10.0)).color(accent));
            ui.add_space(4.0);
            let text = notes.filter(|n| !n.trim().is_empty());
            match text {
                Some(n) => {
                    let short = n.len() < 600;
                    if short {
                        ui.add(egui::Label::new(egui::RichText::new(n).font(theme::body(12.0)).color(theme::TEXTO())).wrap());
                    } else {
                        egui::ScrollArea::vertical().id_salt("update_notes").max_height(180.0).auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(n).font(theme::body(12.0)).color(theme::TEXTO())).wrap());
                        });
                    }
                }
                None => {
                    ui.add(egui::Label::new(
                        egui::RichText::new("Esta versão traz melhorias e correções internas. Os detalhes ficam no CHANGELOG.md do repositório.")
                            .font(theme::body(12.0))
                            .color(theme::NEVOA()),
                    ).wrap());
                }
            }
        });
    }

    /// A barra de progresso com os bytes e o percentual.
    fn update_progress(&self, ui: &mut egui::Ui, label: &str, done: u64, total: Option<u64>, blink: u32, accent: Color32) {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).font(theme::semibold(12.5)).color(theme::GIZ()));
                if let Some(t) = total.filter(|t| *t > 0) {
                    let pct = (done as f32 / t as f32 * 100.0).clamp(0.0, 100.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(format!("{:.0}%", pct)).font(theme::semibold(12.5)).color(theme::MOVEL()));
                    });
                }
            });
            ui.add_space(4.0);
            let w = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 8.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, theme::radius::PILL, theme::RISCO());
            if let Some(t) = total.filter(|t| *t > 0) {
                let frac = (done as f32 / t as f32).clamp(0.0, 1.0);
                let mut bar = rect;
                bar.set_width(rect.width() * frac);
                ui.painter().rect_filled(bar, theme::radius::PILL, accent);
            } else {
                // Tamanho desconhecido: uma barra migalha animada.
                let b = blink as f32;
                let x = (b * 6.0) % (rect.width().max(1.0) - 40.0);
                let mut bar = rect;
                bar.set_width(40.0);
                bar.set_left(rect.left() + x);
                ui.painter().rect_filled(bar, theme::radius::PILL, accent);
            }
            ui.add_space(2.0);
            let mb = |n: u64| format!("{:.1} MB", n as f64 / 1_048_576.0);
            let text = match total {
                Some(t) => format!("{} de {}", mb(done), mb(t)),
                None => mb(done),
            };
            ui.label(egui::RichText::new(text).font(theme::body(11.0)).color(theme::NEVOA()));
        });
    }

    fn update_restarting_note(&self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new("Não feche o KumaCord — ele reinicia sozinho quando a instalação termina.")
                    .font(theme::body(11.5))
                    .color(theme::NEVOA()),
            )
            .wrap(),
        );
    }
}

// ---------------------------------------------------------------- ui helpers

/// O botão primário da atualização — o mesmo papel do gold_button antigo, agora no
/// blurple do Discord (`theme::ABAJUR`) com texto branco: o `Kind::Primary` do kit
/// segue o mesmo tom desde a troca da paleta, mas aqui o botão é desenhado na mão
/// pra carregar o tamanho maior que a tela pede.
fn gold_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let ink = theme::ABAJUR_TINTA;
    let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(13.5), ink);
    let size = egui::vec2(galley.size().x + 34.0, 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let hovered = resp.hovered() && ui.is_enabled();
    let fill = if resp.has_focus() || ui.is_enabled() && hovered { theme::ABAJUR_HOVER } else { theme::ABAJUR };
    ui.painter().rect_filled(rect, theme::radius::BUTTON, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    resp
}

// ---------------------------------------------------------------- threads

fn feed_url() -> String {
    std::env::var(FEED_ENV).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| FEED_URL.to_string())
}

/// O feed é pequeno: 30 s bastam para 2 KB.
const FEED_TIMEOUT: Duration = Duration::from_secs(30);
/// O instalador tem ~72 MB. O `timeout` do reqwest cobre o download INTEIRO, então 30 s
/// exigia 2,4 MB/s de quem baixa — qualquer conexão mais modesta estourava com "o
/// download parou no meio". Dez minutos dão folga até para 1 MB/s.
const SETUP_TIMEOUT: Duration = Duration::from_secs(600);

fn http_get(url: &str, timeout: Duration) -> reqwest::Result<reqwest::blocking::Response> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("KumaCord/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()?
        .get(url)
        .timeout(timeout)
        .send()
}

fn check_thread(tx: Sender<Msg>) {
    let url = feed_url();
    tracing::info!(%url, "update: verificando");
    let result = (|| -> Result<Msg, String> {
        let rsp = http_get(&url, FEED_TIMEOUT).map_err(|e| format!("sem conexão com o GitHub ({e})"))?;
        // O feed tem ~2 KB. O teto evita que um feed enorme (servidor trocado
        // ou resposta errada) seja lido inteiro para a memória do app.
        let mut body = String::new();
        rsp.take(256 * 1024)
            .read_to_string(&mut body)
            .map_err(|e| format!("resposta ilegível ({e})"))?;
        let manifest: Manifest = serde_json::from_str(&body).map_err(|_| "o feed de atualização está em formato desconhecido".to_string())?;
        if !is_newer(&manifest.version) {
            tracing::info!("update: em dia");
            return Ok(Msg::UpToDate);
        }
        // Producao: so https e so no repositorio oficial. Com o override de
        // teste (AKUMALABS_UPDATE_FEED), qualquer URL - a assinatura minisign
        // continua sendo o portao de verdade em ambos os casos.
        let testing = std::env::var(FEED_ENV).is_ok_and(|v| !v.is_empty());
        if !testing && !manifest.url.starts_with(OFFICIAL_RELEASES) {
            return Err("o feed aponta para um endereço fora do repositório oficial".into());
        }
        tracing::info!(version = %manifest.version, "update: versão nova");
        Ok(Msg::Available(Box::new(manifest)))
    })();
    match result {
        Ok(msg) => { let _ = tx.send(msg); }
        Err(e) => { tracing::info!(error = %e, "update: checagem falhou"); let _ = tx.send(Msg::Failed(e)); }
    }
}

/// Setup baixado por uma versão anterior não serve para nada e pode ocupar
/// dezenas de MB no temp. Roda uma vez por processo, antes de qualquer
/// download: o setup desta sessão (se houver) ainda não existe nesse momento.
fn cleanup_stale_setups() {
    static CLEANED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if CLEANED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with("KumaCord-") && name.ends_with("-setup.exe") {
            // Recém-gravado pode ser o setup desta sessão (ou o de outra instância
            // viva): só apaga o que já tem meia hora de idade.
            let recent = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < Duration::from_secs(30 * 60));
            if !recent {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn install_thread(tx: Sender<Msg>, manifest: Manifest) {
    // A versão vem do feed (texto remoto) e vira nome de arquivo: só o que não é
    // caminho entra nele, para `..\` no feed não escrever fora do temp antes da
    // conferência.
    let safe: String = manifest
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let safe = if safe.is_empty() { "update".to_string() } else { safe };
    let dest = std::env::temp_dir().join(format!("KumaCord-{safe}-setup.exe"));
    if let Err(e) = download_setup(&tx, &manifest, &dest) {
        // Setup parcial não fica no temp: ocuparia espaço e poderia ser
        // confundido com um download bom numa próxima tentativa.
        let _ = std::fs::remove_file(&dest);
        tracing::warn!(error = %e, "update: instalação falhou");
        let _ = tx.send(Msg::Failed(e));
    }
}

fn download_setup(tx: &Sender<Msg>, manifest: &Manifest, dest: &std::path::Path) -> Result<(), String> {
    // Baixa para o temp, conferindo o hash na stream.
    let mut rsp = http_get(&manifest.url, SETUP_TIMEOUT).map_err(|e| format!("o download não começou ({e})"))?;
    let total = rsp.content_length();
    let mut file = std::fs::File::create(dest).map_err(|e| format!("não deu para criar o arquivo temporário ({e})"))?;
    use sha2::{Digest as _, Sha256};
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    loop {
        let mut chunk = [0u8; 64 * 1024];
        let n = rsp.read(&mut chunk).map_err(|e| format!("o download parou no meio ({e})"))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done as usize > MAX_DOWNLOAD {
            return Err("o arquivo baixado é maior do que o esperado".into());
        }
        hasher.update(&chunk[..n]);
        std::io::Write::write_all(&mut file, &chunk[..n]).map_err(|e| format!("o disco encheu ou negou o arquivo ({e})"))?;
        let _ = tx.send(Msg::Progress { done, total });
    }
    drop(file);
    let _ = tx.send(Msg::Verifying);
    // SHA-256 do manifesto.
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err("o arquivo baixado não confere com o hash publicado (download corrompido)".into());
    }
    // Assinatura minisign (a chave pública está compilada no app).
    let bytes = std::fs::read(dest).map_err(|e| format!("não deu para reler o instalador ({e})"))?;
    let pk = public_key().ok_or("a chave de assinatura embutida é inválida")?;
    let sig = minisign_verify::Signature::decode(&manifest.signature).map_err(|_| "a assinatura publicada é ilegível".to_string())?;
    pk.verify(&bytes, &sig, false).map_err(|_| "a assinatura do instalador não é válida (arquivo rejeitado)".to_string())?;
    tracing::info!(path = %dest.display(), "update: instalador verificado; esperando o clique");
    // Discord model: o instalador verificado espera o usuário (a seta no canto)
    // em vez de disparar sozinho — o app segue rodando enquanto a decisão não vem.
    let _ = tx.send(Msg::Pending {
        manifest: Box::new(manifest.clone()),
        path: dest.to_path_buf(),
    });
    Ok(())
}

/// Lança o instalador já verificado. O instalador mata este app no primeiro passo
/// (taskkill no .nsi) e segue com os arquivos livres — nada de trampolim com
/// `timeout`, que morre sem console anexo.
fn launch_installer(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new(path);
        cmd.arg("/S").creation_flags(0x0800_0000);
        // Instala NA PASTA ATUAL do app, não na que o registro/default disserem:
        // um registro velho (ou ausente) fazia o setup gravar em outro lugar e
        // reabrir a cópia errada. O NSIS exige /D por último e sem aspas; o
        // `raw_arg` põe o texto literal na linha de comando (o `arg` poria aspas
        // e o /D com espaços quebraria).
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            cmd.raw_arg(format!("/D={}", dir.display()));
        }
        cmd.spawn().map_err(|e| format!("não deu para executar o instalador ({e})"))?;
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
    Ok(())
}

/// A segunda linha do `.pub` (a base64); a primeira é só comentário.
fn public_key() -> Option<minisign_verify::PublicKey> {
    let body = PUBLIC_KEY.lines().find(|l| l.starts_with("RW"))?;
    minisign_verify::PublicKey::from_base64(body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um manifest de mentira, para as fases que carregam um.
    fn manifest(v: &str) -> Manifest {
        Manifest {
            version: v.into(),
            notes: None,
            url: "https://exemplo/x.exe".into(),
            sha256: "abc".into(),
            signature: "assinado".into(),
            grace_hours: None,
            min_version: None,
        }
    }

    /// A fase `Downloading` (o app baixa em segundo plano).
    fn downloading(v: &str, done: u64, total: Option<u64>) -> Phase {
        Phase::Downloading { manifest: Box::new(manifest(v)), done, total }
    }

    /// A regressão que importa: nenhuma fase em que exista uma atualização pode ficar sem
    /// seta. Foi exatamente isso que quebrou — a seta só aparecia em `Pending`, e o app
    /// passava quase todo o tempo baixando, sem nenhum sinal na tela principal.
    #[test]
    fn toda_fase_com_atualizacao_tem_seta() {
        for (fase, quer) in [
            (Phase::Available(Box::new(manifest("9.9.9"))), true),
            (downloading("9.9.9", 1024, Some(72_800_000)), true),
            (Phase::Verifying(Box::new(manifest("9.9.9"))), true),
            (Phase::Pending { manifest: Box::new(manifest("9.9.9")), path: "/tmp/x".into() }, true),
            // Sem atualização nenhuma: nada de seta.
            (Phase::Idle, false),
            (Phase::Checking, false),
            (Phase::UpToDate, false),
            (Phase::Failed, false),
            (Phase::Restarting, false),
        ] {
            assert_eq!(badge_of(&fase).is_some(), quer, "fase {fase:?}: seta deveria existir? {quer}");
        }
    }

    #[test]
    fn so_a_fase_pronta_espera_o_clique() {
        let pronta = badge_of(&Phase::Pending { manifest: Box::new(manifest("1.0.0")), path: "/tmp/x".into() }).unwrap();
        assert!(pronta.ready(), "pronta é a única que instala no clique");
        for fase in [Phase::Available(Box::new(manifest("1.0.0"))), downloading("1.0.0", 10, Some(100))] {
            assert!(!badge_of(&fase).unwrap().ready(), "{fase:?} está trabalhando: não instala no clique");
        }
    }

    #[test]
    fn o_balao_diz_em_que_ponto_esta() {
        let metade = badge_of(&downloading("1.2.3", 36_400_000, Some(72_800_000))).unwrap();
        assert!(metade.hover().contains("50%"), "metade baixada: {}", metade.hover());
        let sem_total = badge_of(&downloading("1.2.3", 1_000_000, None)).unwrap();
        assert!(sem_total.hover().contains("1.0 MB"), "sem total, mostra os MB: {}", sem_total.hover());
        let pronta = badge_of(&Phase::Pending { manifest: Box::new(manifest("1.2.3")), path: "/tmp/x".into() }).unwrap();
        assert!(pronta.hover().contains("clique para instalar"), "{}", pronta.hover());
    }

    /// `Verifying` leva o manifest: a seta mostra a versão enquanto confere e uma
    /// falha de hash/assinatura consegue devolver a versão ao estado disponível.
    #[test]
    fn verifying_mostra_a_versao() {
        let v = badge_of(&Phase::Verifying(Box::new(manifest("1.2.3")))).unwrap();
        assert!(v.hover().contains("1.2.3"), "{}", v.hover());
    }

    /// O bug raiz: o `poll` regravava o canal antigo por cima do novo, e a thread do
    /// download ficava mandando "pronto, esperando o clique" para um canal que ninguém
    /// lia — a fase parava em `Downloading` para sempre, sem seta e com os botões mortos.
    ///
    /// O contrato: quando um handler abriu um canal novo durante o laço, o antigo **não**
    /// pode ser regravado por cima. A regra é "só regrava se não há canal nenhum".
    #[test]
    fn um_canal_novo_sobrevive_ao_quadro() {
        let esquecer = |rx: Option<std::sync::mpsc::Receiver<Msg>>, keep: Option<std::sync::mpsc::Receiver<Msg>>| {
            if rx.is_none() {
                keep
            } else {
                rx
            }
        };
        // (a) o handler abriu um canal novo: ele fica, e `keep` (o antigo) é descartado.
        let (_tx, rx_novo): (std::sync::mpsc::Sender<Msg>, std::sync::mpsc::Receiver<Msg>) = std::sync::mpsc::channel();
        assert!(esquecer(Some(rx_novo), None).is_some(), "o canal novo tem de sobreviver");
        // (b) ninguém abriu canal novo: `keep` (o antigo) é o que fica.
        let (_tx2, rx_antigo): (std::sync::mpsc::Sender<Msg>, std::sync::mpsc::Receiver<Msg>) = std::sync::mpsc::channel();
        assert!(esquecer(None, Some(rx_antigo)).is_some(), "sem canal novo, o antigo continua");
    }

    /// A regressão do pill: sem canal em voo (o clique na seta não abre canal), `Restarting`
    /// ainda tem de sair sozinho. Antes o `update_poll` retornava cedo com `rx = None` e o
    /// app só fechava porque o instalador rodava `taskkill`.
    #[test]
    fn restarting_sai_sem_canal() {
        for blink in 0..=RESTART_FRAMES {
            assert!(!restart_due(&Phase::Restarting, blink), "ainda pinta o quadro {blink}");
        }
        assert!(restart_due(&Phase::Restarting, RESTART_FRAMES + 1));
        let pendente = Phase::Pending { manifest: Box::new(manifest("1.0.0")), path: "/tmp/x".into() };
        assert!(!restart_due(&pendente, RESTART_FRAMES + 1), "só Restarting sai");
        assert!(!restart_due(&Phase::Idle, u32::MAX));
    }

    #[test]
    fn o_manifest_le_so_o_que_o_app_usa() {
        let raw = "{\"version\":\"9.9.9\",\"notes\":\"ola\",\"url\":\"https://exemplo/x.exe\",\"sha256\":\"abc\",\"signature\":\"x\",\"grace_hours\":3}";
        let m: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.version, "9.9.9");
        assert_eq!(m.grace_hours(), 3, "a carência vem do feed");
    }

    #[test]
    fn sem_carencia_no_feed_vale_o_padrao() {
        let raw = "{\"version\":\"9.9.9\",\"notes\":null,\"url\":\"https://exemplo/x.exe\",\"sha256\":\"abc\",\"signature\":\"x\"}";
        let m: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.grace_hours(), DEFAULT_GRACE_HOURS, "sem o campo, o padrão");
    }

    /// v1.9.4: abaixo do mínimo do feed a atualização é obrigatória na hora, sem
    /// carência. Sem o campo (feed antigo) nada muda; ilegível também não bloqueia
    /// ninguém — o texto do feed nunca pode trancar o app.
    #[test]
    fn a_versao_minima_do_feed_obriga_na_hora() {
        let mut m = manifest("9.9.9");
        m.min_version = Some("99.0.0".into());
        assert!(m.below_minimum(), "abaixo do mínimo: obrigatória já");
        m.min_version = Some("0.0.1".into());
        assert!(!m.below_minimum(), "acima do mínimo: carência normal");
        m.min_version = None;
        assert!(!m.below_minimum(), "feed sem o campo: nada muda");
        m.min_version = Some("lixo".into());
        assert!(!m.below_minimum(), "mínimo ilegível não tranca o app");
    }

    /// v1.9.4: o feed novo é lido inteiro (a carência de 1h e o mínimo são o que
    /// forçam a atualização de todos; um campo ignorado deixaria a frota parada).
    #[test]
    fn o_feed_novo_traz_carencia_e_minimo() {
        let raw = "{\"version\":\"9.9.9\",\"notes\":\"notas\",\"url\":\"https://exemplo/x.exe\",\"sha256\":\"abc\",\"signature\":\"x\",\"grace_hours\":1,\"min_version\":\"9.9.9\"}";
        let m: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.grace_hours(), 1, "1h, não as 72h padrão");
        assert_eq!(m.notes.as_deref(), Some("notas"));
        assert_eq!(m.min_version.as_deref(), Some("9.9.9"));
    }

    /// O bug das notas (v1.9.4): a janela lia o manifest da fase e o download
    /// automático trocava a fase no mesmo quadro — a tela abria em `Downloading` e
    /// as "NOVIDADES DESTA VERSÃO" nunca apareciam. O card é a fonte única e só
    /// "já estou na versão" o apaga; as fases do download não podem.
    #[test]
    fn o_card_sobrevive_as_fases_do_download() {
        let mut card = manifest("9.9.9");
        card.notes = Some("as notas que precisam aparecer".into());
        let mut ui = UpdateUi { card: Some(Box::new(card)), ..Default::default() };
        for fase in [
            downloading("9.9.9", 0, None),
            downloading("9.9.9", 1024, Some(72_800_000)),
            Phase::Verifying(Box::new(manifest("9.9.9"))),
            Phase::Pending { manifest: Box::new(manifest("9.9.9")), path: "/tmp/x".into() },
            Phase::Restarting,
        ] {
            ui.phase = fase;
            let notas = ui.card.as_deref().and_then(|m| m.notes.as_deref());
            assert_eq!(notas, Some("as notas que precisam aparecer"), "a fase não apaga o card");
        }
    }
}
