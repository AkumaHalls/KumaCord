//! Game events: the per-game integrations that tell the clip service when something worth
//! saving happened.
//!
//! Four games expose their match state locally, the way Medal and Discord listen to them:
//! - **CS2** and **Dota 2** push JSON to a local HTTP endpoint (Valve's Game State Integration);
//! - **League of Legends** serves a local HTTPS API while a match runs;
//! - **Rocket League** pushes JSON over UDP (its Stats API).
//!
//! **Arena Breakout: Infinite** is the fifth, and the only one without an API: its launcher is a
//! WebView2 shell with no local stats endpoint, so the only local trace of a match is the game's
//! own log, `%LOCALAPPDATA%\ABInfinite\Saved\Logs\ABInfinite.log`. That log is obfuscated (every
//! letter is written XOR 0x43, digits and punctuation are remapped), so [`ArenaLogParser`] matches
//! the kill records in the raw bytes with just the letter transform — see its comment.
//!
//! Everything here is local: the endpoint binds to `127.0.0.1`, no game data leaves the
//! machine, and the parsers are pure functions over the JSON so they can be tested without a
//! game. The service turns a [`GameEvent`] into a save after its post-roll (see
//! `service::pump_loop`). Games without an integration keep the voice detector and the keybind.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use vox_capture::clips::SignalKind;

/// The local HTTP endpoint every GSI file points at.
pub const GSI_PORT: u16 = 41_652;
/// The UDP port written into Rocket League's `DefaultStatsAPI.ini`.
pub const ROCKET_LEAGUE_PORT: u16 = 49_122;
/// How long a save waits after the event so the clip does not end on the kill itself.
pub const POST_ROLL_MS: u64 = 5_000;
/// The minimum gap between two clips saved by game events (a busy round cannot fill the folder).
pub const GAME_COOLDOWN_US: i64 = 12_000_000;

const CS2_BIT: u32 = 1 << 0;
const DOTA_BIT: u32 = 1 << 1;
const LEAGUE_BIT: u32 = 1 << 2;
const ROCKET_BIT: u32 = 1 << 3;
const ARENA_BIT: u32 = 1 << 4;

/// Which integrations the user turned on. `enabled` is the page's master switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameEventsConfig {
    pub enabled: bool,
    pub cs2: bool,
    pub dota2: bool,
    pub league: bool,
    pub rocket_league: bool,
    pub arena_breakout: bool,
}

impl Default for GameEventsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cs2: true,
            dota2: true,
            league: true,
            rocket_league: true,
            arena_breakout: true,
        }
    }
}

impl GameEventsConfig {
    pub fn any(self) -> bool {
        self.enabled
            && (self.cs2 || self.dota2 || self.league || self.rocket_league || self.arena_breakout)
    }

    pub fn allows(self, game: Game) -> bool {
        self.enabled
            && match game {
                Game::Cs2 => self.cs2,
                Game::Dota2 => self.dota2,
                Game::League => self.league,
                Game::RocketLeague => self.rocket_league,
                Game::ArenaBreakoutInfinite => self.arena_breakout,
            }
    }

    /// The bits the listeners read, updated live from the settings page.
    pub fn mask(self) -> u32 {
        if !self.enabled {
            return 0;
        }
        let mut m = 0;
        if self.cs2 {
            m |= CS2_BIT;
        }
        if self.dota2 {
            m |= DOTA_BIT;
        }
        if self.league {
            m |= LEAGUE_BIT;
        }
        if self.rocket_league {
            m |= ROCKET_BIT;
        }
        if self.arena_breakout {
            m |= ARENA_BIT;
        }
        m
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game {
    Cs2,
    Dota2,
    League,
    RocketLeague,
    ArenaBreakoutInfinite,
}

impl Game {
    pub fn label(self) -> &'static str {
        match self {
            Game::Cs2 => "Counter-Strike 2",
            Game::Dota2 => "Dota 2",
            Game::League => "League of Legends",
            Game::RocketLeague => "Rocket League",
            Game::ArenaBreakoutInfinite => "Arena Breakout: Infinite",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Game::Cs2 => "cs2",
            Game::Dota2 => "dota2",
            Game::League => "league",
            Game::RocketLeague => "rocket-league",
            Game::ArenaBreakoutInfinite => "arena-breakout-infinite",
        }
    }
}

/// One thing worth clipping, on the capture clock (`vox_capture::monotonic_now_us`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameEvent {
    pub game: Game,
    pub kind: SignalKind,
    pub at_us: i64,
}

/// A discovered game install and whether its integration file is in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationStatus {
    pub game: Game,
    /// `None` when the game is not installed on this machine.
    pub path: Option<PathBuf>,
    /// The file was written (or was already current).
    pub installed: bool,
    /// Why the install failed, for the settings page.
    pub error: Option<String>,
}

impl IntegrationStatus {
    pub fn missing(game: Game) -> Self {
        Self {
            game,
            path: None,
            installed: false,
            error: None,
        }
    }
}

// ---------------------------------------------------------------- CS2 / Dota 2 parsers

/// The CS2 Game State Integration payload, distilled. The GSI sends the full state on every
/// update (with `previously`/`added` as an extra), so the parser keeps just what it compares.
#[derive(Debug, Default)]
pub struct Cs2Parser {
    kills: u32,
    round_kills: u32,
    round: i64,
    bomb: String,
    win_round: i64,
}

impl Cs2Parser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, v: &Value, at_us: i64) -> Vec<GameEvent> {
        let mut out = Vec::new();
        let map_phase = v
            .pointer("/map/phase")
            .and_then(Value::as_str)
            .unwrap_or("");
        // Warm-up and the menu are not a match; nothing there is a highlight.
        if !map_phase.is_empty() && map_phase != "live" {
            return out;
        }
        let round = v
            .pointer("/map/round")
            .and_then(Value::as_i64)
            .unwrap_or(self.round);
        if round != self.round {
            self.round = round;
            self.round_kills = 0;
            self.bomb.clear();
        }
        let phase = v
            .pointer("/round/phase")
            .and_then(Value::as_str)
            .unwrap_or("");
        if phase == "freezetime" {
            self.round_kills = 0;
            self.bomb.clear();
        }

        // Kills: the player's match total, so a missed packet still yields the right delta.
        if let Some(kills) = v
            .pointer("/player/match_stats/kills")
            .and_then(Value::as_i64)
        {
            let kills = kills.max(0) as u32;
            if kills < self.kills {
                // A new match (or a reconnect) reset the counter.
                self.kills = 0;
                self.round_kills = 0;
            }
            while self.kills < kills {
                self.kills += 1;
                self.round_kills += 1;
                out.push(GameEvent {
                    game: Game::Cs2,
                    kind: SignalKind::Kill,
                    at_us,
                });
                if self.round_kills == 2 {
                    out.push(GameEvent {
                        game: Game::Cs2,
                        kind: SignalKind::Multikill,
                        at_us,
                    });
                }
                if self.round_kills == 5 {
                    out.push(GameEvent {
                        game: Game::Cs2,
                        kind: SignalKind::Ace,
                        at_us,
                    });
                }
            }
        }

        // The bomb: `round.bomb` is the usual field; `bomb.state` is the long form.
        let bomb = v
            .pointer("/round/bomb")
            .and_then(Value::as_str)
            .or_else(|| v.pointer("/bomb/state").and_then(Value::as_str))
            .unwrap_or("");
        if !bomb.is_empty() && bomb != self.bomb {
            let kind = match bomb {
                "planted" => Some(SignalKind::BombPlanted),
                "defused" => Some(SignalKind::BombDefused),
                "exploded" => Some(SignalKind::BombExploded),
                _ => None,
            };
            if let Some(kind) = kind {
                out.push(GameEvent {
                    game: Game::Cs2,
                    kind,
                    at_us,
                });
            }
            self.bomb = bomb.to_string();
        }

        // The round is over: its winner is worth a clip (the ace already went out above).
        if phase == "over" && self.win_round != round {
            let winner = v
                .pointer("/round/win_team")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !winner.is_empty() && winner != "none" {
                self.win_round = round;
                out.push(GameEvent {
                    game: Game::Cs2,
                    kind: SignalKind::RoundWin,
                    at_us,
                });
            }
        }
        out
    }
}

/// Dota 2's GSI: the player's kill/death/assist counters and the end of the match.
#[derive(Debug, Default)]
pub struct DotaParser {
    kills: u32,
    deaths: u32,
    assists: u32,
    win_sent: bool,
}

impl DotaParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, v: &Value, at_us: i64) -> Vec<GameEvent> {
        let mut out = Vec::new();
        let state = v
            .pointer("/map/game_state")
            .and_then(Value::as_str)
            .unwrap_or("");
        if state.starts_with("DOTA_GAMERULES_STATE_HERO_SELECTION")
            || state.starts_with("DOTA_GAMERULES_STATE_PRE_GAME")
        {
            self.kills = 0;
            self.deaths = 0;
            self.assists = 0;
            self.win_sent = false;
        }
        let live = state.starts_with("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || state.starts_with("DOTA_GAMERULES_STATE_POST_GAME")
            || state.starts_with("DOTA_GAMERULES_STATE_GAME_OVER");
        if live {
            let get = |p: &str| v.pointer(p).and_then(Value::as_i64).unwrap_or(0).max(0) as u32;
            let (kills, deaths, assists) = (
                get("/player/kills"),
                get("/player/deaths"),
                get("/player/assists"),
            );
            if kills < self.kills {
                self.kills = 0;
            }
            while self.kills < kills {
                self.kills += 1;
                out.push(GameEvent {
                    game: Game::Dota2,
                    kind: SignalKind::Kill,
                    at_us,
                });
            }
            while self.deaths < deaths {
                self.deaths += 1;
                out.push(GameEvent {
                    game: Game::Dota2,
                    kind: SignalKind::Death,
                    at_us,
                });
            }
            // Assists are frequent; one clip per assist would fill the folder. The service's
            // grouping keeps a fight together, so each assist is a candidate like a kill.
            while self.assists < assists {
                self.assists += 1;
                out.push(GameEvent {
                    game: Game::Dota2,
                    kind: SignalKind::Assist,
                    at_us,
                });
            }
        }
        let won = state.starts_with("DOTA_GAMERULES_STATE_POST_GAME")
            || state.starts_with("DOTA_GAMERULES_STATE_GAME_OVER");
        if won && !self.win_sent {
            let winner = v
                .pointer("/map/win_team")
                .and_then(Value::as_str)
                .unwrap_or("none");
            if winner != "none" && !winner.is_empty() {
                self.win_sent = true;
                out.push(GameEvent {
                    game: Game::Dota2,
                    kind: SignalKind::RoundWin,
                    at_us,
                });
            }
        }
        out
    }
}

// ---------------------------------------------------------------- League of Legends

/// The Live Client Data API, polled while a match runs. `allgamedata` names the local player;
/// `eventdata` is the ordered list of champions killed, objectives and the game's end.
#[derive(Debug, Default)]
pub struct LeagueParser {
    last_event: i64,
    me: String,
    my_team: String,
}

impl LeagueParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, all: &Value, events: &Value, at_us: i64) -> Vec<GameEvent> {
        let mut out = Vec::new();
        let name = all
            .pointer("/activePlayer/riotIdGameName")
            .and_then(Value::as_str)
            .or_else(|| {
                all.pointer("/activePlayer/summonerName")
                    .and_then(Value::as_str)
            })
            .unwrap_or("");
        if !name.is_empty() {
            self.me = name.to_string();
        }
        if self.my_team.is_empty() && !self.me.is_empty() {
            if let Some(players) = all.get("allPlayers").and_then(Value::as_array) {
                for p in players {
                    let who = p
                        .get("riotIdGameName")
                        .and_then(Value::as_str)
                        .or_else(|| p.get("summonerName").and_then(Value::as_str));
                    if who == Some(self.me.as_str()) {
                        if let Some(t) = p.get("team").and_then(Value::as_str) {
                            self.my_team = t.to_string();
                        }
                    }
                }
            }
        }
        let Some(list) = events.get("Events").and_then(Value::as_array) else {
            return out;
        };
        for e in list {
            let id = e.get("EventID").and_then(Value::as_i64).unwrap_or(0);
            if id <= self.last_event {
                continue;
            }
            self.last_event = id;
            let name = e.get("EventName").and_then(Value::as_str).unwrap_or("");
            let me = self.me.as_str();
            let killer = e.get("KillerName").and_then(Value::as_str).unwrap_or("");
            let victim = e.get("VictimName").and_then(Value::as_str).unwrap_or("");
            let kind = match name {
                "ChampionKill" | "FirstBlood" => {
                    if !me.is_empty() && killer == me {
                        Some(SignalKind::Kill)
                    } else if !me.is_empty() && victim == me {
                        Some(SignalKind::Death)
                    } else if e
                        .get("Assisters")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a.iter().any(|n| n.as_str() == Some(me)))
                    {
                        Some(SignalKind::Assist)
                    } else {
                        None
                    }
                }
                "Ace" => {
                    let team = e.get("AcingTeam").and_then(Value::as_str).unwrap_or("");
                    Some(if !self.my_team.is_empty() && team != self.my_team {
                        SignalKind::Death
                    } else {
                        SignalKind::Ace
                    })
                }
                "DragonKill" | "BaronKill" | "HeraldKill" | "TurretKilled" | "InhibKilled" => {
                    Some(SignalKind::Objective)
                }
                "GameEnd" => {
                    let result = e.get("Result").and_then(Value::as_str).unwrap_or("");
                    if result == "Win" {
                        Some(SignalKind::RoundWin)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(kind) = kind {
                out.push(GameEvent {
                    game: Game::League,
                    kind,
                    at_us,
                });
            }
        }
        out
    }
}

// ---------------------------------------------------------------- Rocket League

/// Rocket League's Stats API: one JSON packet per state change, with `Event` naming the play.
#[derive(Debug, Default)]
pub struct RocketLeagueParser {
    last: String,
    last_at: i64,
}

impl RocketLeagueParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, v: &Value, at_us: i64) -> Option<GameEvent> {
        let event = v.get("Event").and_then(Value::as_str)?;
        let kind = match event {
            "Goal" => SignalKind::Goal,
            "Assist" => SignalKind::Assist,
            "Save" => SignalKind::EpicSave,
            "Demolish" => SignalKind::Demolition,
            "MatchEnded" => SignalKind::RoundWin,
            _ => return None,
        };
        // The API repeats a packet at its own send rate; the same play is one clip.
        if self.last == event && at_us - self.last_at < 1_500_000 {
            return None;
        }
        self.last = event.to_string();
        self.last_at = at_us;
        Some(GameEvent {
            game: Game::RocketLeague,
            kind,
            at_us,
        })
    }
}

// ---------------------------------------------------------------- Arena Breakout: Infinite

/// The one local trace Arena Breakout leaves: the game writes this log while it runs and appends
/// to it during a raid. `KUMA_ARENA_LOG` overrides the path (a replay of a copy, a moved install).
pub fn arena_log_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("KUMA_ARENA_LOG") {
        return Some(PathBuf::from(p));
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    Some(base.join("ABInfinite").join("Saved").join("Logs").join("ABInfinite.log"))
}

/// The record that marks a kill in the Arena Breakout log, cut down to the part that survives the
/// log's encoding.
///
/// The file is written with a per-character substitution: every letter comes out XOR 0x43 (a real
/// 5.7 MB log holds 1552 matches of `PlatformFilePak` under that transform), while digits and
/// punctuation use their own mapping, and the two letters that would encode to CR/LF (`N` and
/// `I`) are escaped by the writer. That is why the needle is all letters and deliberately drops
/// the leading uppercase `I`: `nsertPlayerKill` matches `[debugreplay] InsertPlayerKillInfo %llu`
/// — the line the game emits once per kill — without needing the digit table at all.
const ARENA_KILL_NEEDLES: [&[u8]; 2] = [b"nsertPlayerKill", b"ddPlayerKill"];
/// Two kill records closer than this are the same kill seen twice (the replay line and the team
/// counter), not two kills.
const ARENA_DEDUPE_US: i64 = 300_000;
/// A kill streak that keeps growing inside this window escalates to multikill and then ace.
const ARENA_STREAK_US: i64 = 15_000_000;

/// Reads the Arena Breakout log and turns its kill records into events.
///
/// Only kills are read: the log's death and scoreboard records fire for every player in the raid
/// and carry no marker that says which one is the local player, so using them would save a clip
/// on someone else's death. The parser keeps the last few bytes between calls, so a record split
/// across two reads is still one kill.
#[derive(Debug)]
pub struct ArenaLogParser {
    pending: Vec<u8>,
    scanned: usize,
    kills: u32,
    last_kill_us: i64,
    records: u64,
}

impl Default for ArenaLogParser {
    fn default() -> Self {
        Self::new()
    }
}

impl ArenaLogParser {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
            scanned: 0,
            kills: 0,
            last_kill_us: 0,
            records: 0,
        }
    }

    /// Every kill record found so far (the settings page and the logs use it to prove the watcher
    /// is reading something).
    pub fn records(&self) -> u64 {
        self.records
    }

    /// Feed raw log bytes; one event per kill record, in arrival order.
    pub fn push(&mut self, chunk: &[u8], at_us: i64) -> Vec<GameEvent> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return out;
        }
        self.pending.extend_from_slice(chunk);
        let longest = ARENA_KILL_NEEDLES.iter().map(|n| n.len()).max().unwrap_or(0);
        while self.scanned + longest <= self.pending.len() {
            if ARENA_KILL_NEEDLES
                .iter()
                .any(|n| obfuscated_starts_with(&self.pending[self.scanned..], n))
            {
                self.records += 1;
                // The replay line and the team counter describe one kill; a burst of kills inside
                // the window is one fight, and the streak decides the seal.
                if at_us - self.last_kill_us > ARENA_DEDUPE_US {
                    self.kills = if at_us - self.last_kill_us <= ARENA_STREAK_US {
                        self.kills + 1
                    } else {
                        1
                    };
                    self.last_kill_us = at_us;
                    let kind = match self.kills {
                        1 => SignalKind::Kill,
                        2..=4 => SignalKind::Multikill,
                        _ => SignalKind::Ace,
                    };
                    out.push(GameEvent {
                        game: Game::ArenaBreakoutInfinite,
                        kind,
                        at_us,
                    });
                }
            }
            self.scanned += 1;
        }
        // Nothing before `scanned` can start a new record any more.
        if self.scanned > 8 * 1024 {
            self.pending.drain(..self.scanned);
            self.scanned = 0;
        }
        out
    }
}

/// Does `hay` start with `needle` as the Arena Breakout log writes it? Every needle byte is a
/// letter, and letters are XOR 0x43 in the file.
fn obfuscated_starts_with(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len()
        && needle
            .iter()
            .zip(hay)
            .all(|(&c, &h)| h == c ^ 0x43)
}

/// Follows the Arena Breakout log. The game appends while a raid runs; a restart truncates the
/// file, which resets the read position instead of replaying the whole file and saving clips of
/// old kills.
async fn watch_arena_log(
    path: Option<PathBuf>,
    tx: mpsc::UnboundedSender<GameEvent>,
    flags: Arc<AtomicU32>,
) {
    use std::io::{Read, Seek, SeekFrom};

    let Some(path) = path else {
        debug!("clips: no LOCALAPPDATA, Arena Breakout log watcher idle");
        return;
    };
    let mut parser = ArenaLogParser::new();
    let mut pos: u64 = 0;
    let mut started = false;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Ok(meta) = std::fs::metadata(&path) else {
            // Not installed, or the game is between two files: nothing to do until it appears.
            pos = 0;
            started = false;
            continue;
        };
        let len = meta.len();
        if len < pos {
            // The game restarted and rewrote the log from the top.
            pos = 0;
        }
        if !started {
            // A 5 MB file full of launch noise: only what the game writes from now on can be a
            // kill from the raid that is about to start, so the watcher begins at the end instead
            // of replaying old kills into new clips.
            pos = len;
            started = true;
            info!(path = %path.display(), "clips: Arena Breakout log found");
        }
        if !on(&flags, ARENA_BIT) {
            // Switched off: skip whatever arrived so turning it back on cannot save an old kill.
            pos = len;
            continue;
        }
        if len <= pos {
            continue;
        }
        let want = (len - pos).min(1 << 20) as usize;
        let mut buf = vec![0u8; want];
        let read = std::fs::File::open(&path).and_then(|mut f| {
            f.seek(SeekFrom::Start(pos))?;
            f.read(&mut buf)
        });
        let Ok(n) = read else {
            continue;
        };
        if n == 0 {
            continue;
        }
        pos += n as u64;
        for ev in parser.push(&buf[..n], vox_capture::monotonic_now_us()) {
            debug!(kind = ?ev.kind, "clips: Arena Breakout kill record");
            let _ = tx.send(ev);
        }
    }
}

// ---------------------------------------------------------------- runtime

/// The listeners' shared switches. The settings page updates them without restarting a server.
#[derive(Debug, Clone)]
pub struct GameEventsRuntime {
    flags: Arc<AtomicU32>,
}

impl GameEventsRuntime {
    /// Start the five listeners. They stay up for the app's lifetime; the switches decide what
    /// is parsed and forwarded.
    pub fn start(tx: mpsc::UnboundedSender<GameEvent>, cfg: GameEventsConfig) -> Self {
        Self::start_on(GSI_PORT, ROCKET_LEAGUE_PORT, arena_log_path(), tx, cfg)
    }

    /// The same with explicit ports and log path (the tests pick their own; the app uses the
    /// constants and the real `%LOCALAPPDATA%` path).
    fn start_on(
        gsi_port: u16,
        rocket_port: u16,
        arena_log: Option<PathBuf>,
        tx: mpsc::UnboundedSender<GameEvent>,
        cfg: GameEventsConfig,
    ) -> Self {
        let flags = Arc::new(AtomicU32::new(cfg.mask()));
        tokio::spawn(serve_gsi(gsi_port, tx.clone(), flags.clone()));
        tokio::spawn(poll_league(tx.clone(), flags.clone()));
        tokio::spawn(listen_rocket_league(rocket_port, tx.clone(), flags.clone()));
        tokio::spawn(watch_arena_log(arena_log, tx, flags.clone()));
        Self { flags }
    }

    pub fn set_config(&self, cfg: GameEventsConfig) {
        self.flags.store(cfg.mask(), Ordering::Relaxed);
    }
}

fn on(flags: &AtomicU32, bit: u32) -> bool {
    flags.load(Ordering::Relaxed) & bit != 0
}

/// The HTTP side of GSI: CS2 posts to `/cs2`, Dota 2 to `/dota2`. One request at a time keeps
/// the parsers' state coherent; a game sends a few per second at most.
async fn serve_gsi(gsi_port: u16, tx: mpsc::UnboundedSender<GameEvent>, flags: Arc<AtomicU32>) {
    let addr = format!("127.0.0.1:{gsi_port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            warn!(%addr, error = %e, "clips: game-state endpoint unavailable (another instance?)");
            return;
        }
    };
    info!(%addr, "clips: game-state endpoint listening");
    let mut cs2 = Cs2Parser::new();
    let mut dota = DotaParser::new();
    // "Is the game talking to us?" is the first question when a switch does nothing; one line
    // every 30 s answers it without filling the log at the GSI's own rate.
    let mut last_seen: Option<std::time::Instant> = None;
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            continue;
        };
        let req = tokio::time::timeout(Duration::from_secs(2), read_request(&mut stream)).await;
        let Ok(Some((method, path, body))) = req else {
            let _ = stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        };
        let mut events = Vec::new();
        if method == "POST" {
            let value = serde_json::from_slice::<Value>(&body);
            if let Ok(v) = &value {
                let now = std::time::Instant::now();
                if last_seen.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30)) {
                    last_seen = Some(now);
                    info!(
                        path = %path,
                        bytes = body.len(),
                        map = v.pointer("/map/phase").and_then(|x| x.as_str()).unwrap_or("-"),
                        round = v.pointer("/round/phase").and_then(|x| x.as_str()).unwrap_or("-"),
                        kills = v.pointer("/player/match_stats/kills").and_then(|x| x.as_i64()).unwrap_or(-1),
                        "clips: game-state payload received"
                    );
                }
            }
            match value {
                Ok(v) if path.starts_with("/cs2") && on(&flags, CS2_BIT) => {
                    events = cs2.push(&v, vox_capture::monotonic_now_us());
                }
                Ok(v) if path.starts_with("/dota2") && on(&flags, DOTA_BIT) => {
                    events = dota.push(&v, vox_capture::monotonic_now_us());
                }
                Ok(_) => {}
                Err(e) => debug!(path = %path, error = %e, "clips: malformed game-state payload"),
            }
        }
        for ev in events {
            let _ = tx.send(ev);
        }
        let body = b"{\"ok\":true}";
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(body).await;
        let _ = stream.shutdown().await;
    }
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut tmp = [0u8; 8 * 1024];
    let head_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let len = lines
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
        .min(256 * 1024);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(len);
    Some((method, path, body))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// League's API is HTTPS on localhost with a self-signed certificate: invalid certs are the
/// normal case, and the request never leaves the machine.
async fn poll_league(tx: mpsc::UnboundedSender<GameEvent>, flags: Arc<AtomicU32>) {
    let client = match reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .no_proxy()
        .timeout(Duration::from_millis(900))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "clips: League API client unavailable");
            return;
        }
    };
    let mut parser = LeagueParser::new();
    let mut idle = 0u32;
    loop {
        if !on(&flags, LEAGUE_BIT) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        let all = client
            .get("https://127.0.0.1:2999/liveclientdata/allgamedata")
            .send()
            .await;
        let Ok(all) = all else {
            // The game is not running (or still loading): back off to once every four seconds.
            idle = idle.saturating_add(1);
            tokio::time::sleep(Duration::from_secs(if idle > 1 { 4 } else { 1 })).await;
            continue;
        };
        if !all.status().is_success() {
            idle = idle.saturating_add(1);
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        let all = all.json::<Value>().await.ok();
        let events = client
            .get("https://127.0.0.1:2999/liveclientdata/eventdata")
            .send()
            .await;
        let events = match events {
            Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
            _ => None,
        };
        if let (Some(all), Some(events)) = (all, events) {
            idle = 0;
            for ev in parser.push(&all, &events, vox_capture::monotonic_now_us()) {
                let _ = tx.send(ev);
            }
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

async fn listen_rocket_league(
    rocket_port: u16,
    tx: mpsc::UnboundedSender<GameEvent>,
    flags: Arc<AtomicU32>,
) {
    let addr = format!("0.0.0.0:{rocket_port}");
    let socket = match UdpSocket::bind(&addr).await {
        Ok(s) => s,
        Err(e) => {
            warn!(%addr, error = %e, "clips: Rocket League Stats API port unavailable");
            return;
        }
    };
    info!(%addr, "clips: Rocket League Stats API listening");
    let mut parser = RocketLeagueParser::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let Ok((n, _)) = socket.recv_from(&mut buf).await else {
            continue;
        };
        if !on(&flags, ROCKET_BIT) {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf[..n]) else {
            continue;
        };
        if let Some(ev) = parser.push(&v, vox_capture::monotonic_now_us()) {
            let _ = tx.send(ev);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cs2(kills: i64, round: i64, phase: &str, bomb: &str, win: &str) -> Value {
        json!({
            "provider": {"name": "Counter-Strike: Global Offensive", "appid": 730},
            "map": {"mode": "competitive", "name": "de_mirage", "phase": "live", "round": round,
                    "team_ct": {"score": 1}, "team_t": {"score": 0}},
            "round": {"phase": phase, "bomb": bomb, "win_team": win},
            "player": {"steamid": "76561198000000000", "name": "Akuma", "team": "CT",
                       "match_stats": {"kills": kills, "assists": 0, "deaths": 1, "mvps": 0, "score": 0}},
            "bomb": {"state": bomb}
        })
    }

    #[test]
    fn cs2_kills_multikill_and_ace() {
        let mut p = Cs2Parser::new();
        let mut kinds = Vec::new();
        for (i, kills) in [1, 2, 3, 4, 5].into_iter().enumerate() {
            let out = p.push(
                &cs2(kills, 3, "live", "carried", ""),
                (i as i64 + 1) * 1_000_000,
            );
            kinds.extend(out.into_iter().map(|e| e.kind));
        }
        assert_eq!(
            kinds,
            vec![
                SignalKind::Kill,
                SignalKind::Kill,
                SignalKind::Multikill,
                SignalKind::Kill,
                SignalKind::Kill,
                SignalKind::Kill,
                SignalKind::Ace
            ]
        );
    }

    #[test]
    fn cs2_bomb_and_round_win_are_edges_not_repeats() {
        let mut p = Cs2Parser::new();
        let a = p.push(&cs2(0, 3, "live", "planted", ""), 1_000_000);
        assert_eq!(
            a.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![SignalKind::BombPlanted]
        );
        // The same planted state on the next packet is not a second event.
        assert!(p
            .push(&cs2(0, 3, "live", "planted", ""), 2_000_000)
            .is_empty());
        let b = p.push(&cs2(0, 3, "over", "defused", "CT"), 10_000_000);
        assert_eq!(
            b.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![SignalKind::BombDefused, SignalKind::RoundWin]
        );
        assert!(p
            .push(&cs2(0, 3, "over", "defused", "CT"), 11_000_000)
            .is_empty());
    }

    #[test]
    fn cs2_warmup_is_ignored() {
        let mut p = Cs2Parser::new();
        let mut warm = cs2(0, 0, "freezetime", "carried", "");
        warm["map"]["phase"] = json!("warmup");
        assert!(p.push(&warm, 1_000_000).is_empty());
    }

    #[test]
    fn dota_kills_deaths_assists_and_win() {
        let mut p = DotaParser::new();
        let v = |k: i64, d: i64, a: i64, state: &str, win: &str| {
            json!({
                "map": {"game_state": state, "win_team": win},
                "player": {"kills": k, "deaths": d, "assists": a}
            })
        };
        let a = p.push(
            &v(0, 0, 0, "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "none"),
            1_000_000,
        );
        assert!(a.is_empty());
        let b = p.push(
            &v(1, 0, 2, "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "none"),
            2_000_000,
        );
        assert_eq!(
            b.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![SignalKind::Kill, SignalKind::Assist, SignalKind::Assist]
        );
        let c = p.push(
            &v(1, 1, 2, "DOTA_GAMERULES_STATE_POST_GAME", "radiant"),
            3_000_000,
        );
        assert_eq!(
            c.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![SignalKind::Death, SignalKind::RoundWin]
        );
    }

    #[test]
    fn league_champion_kills_and_game_end() {
        let mut p = LeagueParser::new();
        let all = json!({
            "activePlayer": {"summonerName": "Akuma", "riotIdGameName": "Akuma"},
            "allPlayers": [{"summonerName": "Akuma", "team": "ORDER"}]
        });
        let events = json!({"Events": [
            {"EventID": 1, "EventName": "ChampionKill", "KillerName": "Akuma", "VictimName": "Inimigo"},
            {"EventID": 2, "EventName": "ChampionKill", "KillerName": "Inimigo", "VictimName": "Akuma"},
            {"EventID": 3, "EventName": "ChampionKill", "KillerName": "Aliado", "VictimName": "Inimigo", "Assisters": ["Akuma"]}
        ]});
        let a = p.push(&all, &events, 1_000_000);
        assert_eq!(
            a.iter().map(|e| e.kind).collect::<Vec<_>>(),
            vec![SignalKind::Kill, SignalKind::Death, SignalKind::Assist]
        );
        // Replaying the same list is not a second set of events.
        assert!(p.push(&all, &events, 2_000_000).is_empty());
        let end = json!({"Events": [{"EventID": 9, "EventName": "GameEnd", "Result": "Win"}]});
        assert_eq!(
            p.push(&all, &end, 3_000_000)
                .iter()
                .map(|e| e.kind)
                .collect::<Vec<_>>(),
            vec![SignalKind::RoundWin]
        );
    }

    #[test]
    fn rocket_league_events_are_one_clip_each() {
        let mut p = RocketLeagueParser::new();
        let goal = json!({"Event": "Goal", "Data": {"Scorer": {"Name": "Akuma"}}});
        assert_eq!(
            p.push(&goal, 1_000_000).map(|e| e.kind),
            Some(SignalKind::Goal)
        );
        assert!(
            p.push(&goal, 1_100_000).is_none(),
            "the same packet repeated"
        );
        assert_eq!(
            p.push(&json!({"Event": "Save"}), 2_000_000).map(|e| e.kind),
            Some(SignalKind::EpicSave)
        );
        assert_eq!(
            p.push(&json!({"Event": "MatchEnded"}), 3_000_000)
                .map(|e| e.kind),
            Some(SignalKind::RoundWin)
        );
    }

    #[test]
    fn the_mask_round_trips_the_toggles() {
        let all = GameEventsConfig::default();
        assert!(all.any());
        assert_eq!(
            all.mask(),
            CS2_BIT | DOTA_BIT | LEAGUE_BIT | ROCKET_BIT | ARENA_BIT
        );
        assert!(all.allows(Game::ArenaBreakoutInfinite));
        let only_cs2 = GameEventsConfig {
            enabled: true,
            cs2: true,
            dota2: false,
            league: false,
            rocket_league: false,
            arena_breakout: false,
        };
        assert_eq!(only_cs2.mask(), CS2_BIT);
        assert!(!only_cs2.allows(Game::ArenaBreakoutInfinite));
        let off = GameEventsConfig {
            enabled: false,
            ..only_cs2
        };
        assert_eq!(off.mask(), 0);
        assert!(!off.any());
    }

    /// Every byte of the Arena Breakout log is the real character with the log's transform
    /// applied: letters XOR 0x43. The tests build fixtures through this and the parser reads them
    /// through [`obfuscated_starts_with`], so a fixture that stops looking like the real file
    /// breaks the test instead of silently passing.
    fn arena_encoded(s: &str) -> Vec<u8> {
        s.bytes().map(|b| b ^ 0x43).collect()
    }

    #[test]
    fn arena_log_parser_sees_a_kill_record() {
        let mut p = ArenaLogParser::new();
        let line = "[2026.12.14-21.33.04:512][  1]LogSG: [debugreplay] InsertPlayerKillInfo 12345\r\n";
        let out = p.push(&arena_encoded(line), 1_000_000);
        assert_eq!(out.len(), 1, "one kill record, one event");
        assert_eq!(out[0].game, Game::ArenaBreakoutInfinite);
        assert_eq!(out[0].kind, SignalKind::Kill);
        assert_eq!(p.records(), 1);
    }

    #[test]
    fn arena_log_parser_handles_a_record_split_across_reads() {
        let mut p = ArenaLogParser::new();
        let line = arena_encoded("LogSG: InsertPlayerKillInfo 99\r\n");
        // Cut inside the needle: the parser must keep the tail and finish the match on the next
        // read, which is the normal case when a line lands between two polls.
        let (a, b) = line.split_at(9);
        assert!(p.push(a, 1_000_000).is_empty());
        let out = p.push(b, 1_200_000);
        assert_eq!(out.len(), 1, "the split record is still one kill");
        assert_eq!(p.records(), 1);
    }

    #[test]
    fn arena_log_parser_dedupes_the_two_records_of_one_kill() {
        let mut p = ArenaLogParser::new();
        let line = arena_encoded("LogSG: InsertPlayerKillInfo 7\r\n");
        // The replay line and the team counter for the same kill can both be written.
        let a = p.push(&line, 1_000_000);
        let b = p.push(&line, 1_050_000);
        assert_eq!(a.len(), 1);
        assert!(b.is_empty(), "the same kill seen twice is not two kills");
        assert_eq!(p.records(), 2, "both records were seen");
        // A real second kill after the dedupe window is its own event, and a streak escalates.
        let c = p.push(&line, 2_000_000);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, SignalKind::Multikill);
        let d = p.push(&line, 3_000_000);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].kind, SignalKind::Multikill);
        let e = p.push(&line, 4_000_000);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].kind, SignalKind::Multikill);
        // The fifth kill inside the 15 s streak window is the ace seal.
        let f = p.push(&line, 5_000_000);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, SignalKind::Ace);
    }

    #[test]
    fn arena_log_parser_ignores_unrelated_lines_and_streaks_expire() {
        let mut p = ArenaLogParser::new();
        let noise = arena_encoded("LogPakFile: Display: Pak 0x4 signed\r\n");
        assert!(p.push(&noise, 1_000_000).is_empty());
        assert_eq!(p.records(), 0);
        let line = arena_encoded("InsertPlayerKillInfo 1\r\n");
        assert_eq!(p.push(&line, 1_000_000).len(), 1);
        // A kill a long time later starts a fresh streak: the first kill, not a multikill.
        let out = p.push(&line, 60_000_000);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, SignalKind::Kill);
    }

    #[test]
    fn arena_log_path_points_at_the_game_log() {
        // The override exists for tests and for a moved install; the default follows the game's
        // own `Saved/Logs` layout under LOCALAPPDATA.
        let saved = std::env::var_os("KUMA_ARENA_LOG");
        std::env::set_var("KUMA_ARENA_LOG", r"C:\tmp\ABInfinite.log");
        assert_eq!(
            arena_log_path(),
            Some(PathBuf::from(r"C:\tmp\ABInfinite.log"))
        );
        match saved {
            Some(v) => std::env::set_var("KUMA_ARENA_LOG", v),
            None => std::env::remove_var("KUMA_ARENA_LOG"),
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let want = PathBuf::from(local)
                .join("ABInfinite")
                .join("Saved")
                .join("Logs")
                .join("ABInfinite.log");
            assert_eq!(arena_log_path(), Some(want));
        }
    }

    /// The watcher against a real file: it skips what was already there, picks up an appended
    /// kill record and turns it into an event on the channel.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arena_log_watcher_tails_the_file_and_forwards_a_kill() {
        let dir = std::env::temp_dir().join(format!("kuma-arena-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ABInfinite.log");
        // An old kill already in the file must not be replayed: the watcher starts at the end.
        std::fs::write(
            &path,
            arena_encoded("LogSG: InsertPlayerKillInfo 1\r\n"),
        )
        .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let flags = Arc::new(AtomicU32::new(ARENA_BIT));
        tokio::spawn(watch_arena_log(Some(path.clone()), tx, flags));
        // Let the watcher reach its first poll and fix the starting position.
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(
            rx.try_recv().is_err(),
            "the old record in the file was not replayed"
        );

        let line = arena_encoded("LogSG: InsertPlayerKillInfo 2\r\n");
        {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&line)
                .unwrap();
        }
        let ev = tokio::time::timeout(Duration::from_secs(4), rx.recv())
            .await
            .expect("the watcher did not see the appended kill")
            .expect("the channel closed");
        assert_eq!(ev.game, Game::ArenaBreakoutInfinite);
        assert_eq!(ev.kind, SignalKind::Kill);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The switch gates the watcher: with the game turned off, a new kill record is skipped (and
    /// not saved later), and the first kill after turning it on is a fresh event.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn arena_log_watcher_follows_the_game_switch() {
        let dir = std::env::temp_dir().join(format!("kuma-arena-switch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ABInfinite.log");
        std::fs::write(&path, b"").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let flags = Arc::new(AtomicU32::new(0));
        tokio::spawn(watch_arena_log(Some(path.clone()), tx, flags.clone()));
        tokio::time::sleep(Duration::from_millis(900)).await;

        let kill = arena_encoded("InsertPlayerKillInfo 1\r\n");
        let append = |bytes: &[u8]| {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(bytes)
                .unwrap();
        };
        append(&kill);
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(
            rx.try_recv().is_err(),
            "a kill while the game is switched off saved a clip"
        );

        flags.store(ARENA_BIT, Ordering::Relaxed);
        append(&arena_encoded("InsertPlayerKillInfo 2\r\n"));
        let ev = tokio::time::timeout(Duration::from_secs(4), rx.recv())
            .await
            .expect("the watcher did not pick the kill up after the switch")
            .expect("the channel closed");
        assert_eq!(ev.game, Game::ArenaBreakoutInfinite);
        assert_eq!(ev.kind, SignalKind::Kill);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn free_tcp() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    }

    async fn free_udp() -> u16 {
        let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        s.local_addr().unwrap().port()
    }

    /// The whole GSI path: a real POST on the local endpoint reaches the channel as a kill.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_gsi_endpoint_turns_a_post_into_a_game_event() {
        let gsi = free_tcp().await;
        let rocket = free_udp().await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cfg = GameEventsConfig {
            enabled: true,
            cs2: true,
            dota2: false,
            league: false,
            rocket_league: false,
            arena_breakout: false,
        };
        let _runtime = GameEventsRuntime::start_on(gsi, rocket, None, tx, cfg);

        let body = serde_json::to_vec(&cs2(1, 1, "live", "carried", "")).unwrap();
        let head = format!(
            "POST /cs2 HTTP/1.1\r\nHost: 127.0.0.1:{gsi}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut delivered = false;
        for _ in 0..40 {
            let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", gsi)).await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let ok = stream.write_all(head.as_bytes()).await.is_ok()
                && stream.write_all(&body).await.is_ok();
            let mut response = Vec::new();
            let _ = stream.read_to_end(&mut response).await;
            if ok {
                assert!(
                    String::from_utf8_lossy(&response).starts_with("HTTP/1.1 200"),
                    "{}",
                    String::from_utf8_lossy(&response)
                );
                delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(delivered, "the GSI endpoint did not accept the request");

        let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("the listener dropped the event")
            .expect("the channel closed");
        assert_eq!(ev.game, Game::Cs2);
        assert_eq!(ev.kind, SignalKind::Kill);
    }
}
