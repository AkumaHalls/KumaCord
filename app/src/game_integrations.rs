//! The install side of the game events: the files each game reads to send its match state to
//! KumaCord, and where those files live on this machine.
//!
//! Discord's Auto Clips and Medal both need a per-game handshake: Valve's Game State Integration
//! for CS2 and Dota 2, Rocket League's Stats API `ini`. The files point at `127.0.0.1` only; no
//! match data leaves the machine. League of Legends needs nothing installed (its Live Client Data
//! API is already local), so it is reported as ready. Arena Breakout: Infinite has no API at all:
//! the watcher follows the game's own log under `%LOCALAPPDATA%`, so what this module reports is
//! whether that log exists.
//!
//! Nothing here starts a listener: `vox_client_core::clips::events` owns the endpoint.

use std::path::{Path, PathBuf};

use vox_client_core::clips::events::{arena_log_path, Game, GSI_PORT, ROCKET_LEAGUE_PORT};
use vox_client_core::clips::{GameEventsConfig, IntegrationStatus};

const CS2_CFG: &str = "gamestate_integration_kumacord.cfg";
const DOTA_CFG: &str = "gamestate_integration_kumacord.cfg";

/// Install (or refresh) the integration file of every enabled game. Games that are not installed
/// come back as `missing`; the settings page says so instead of pretending the switch works.
pub fn sync(cfg: &GameEventsConfig) -> Vec<IntegrationStatus> {
    let roots = steam_roots();
    vec![
        sync_cs2(cfg, &roots),
        sync_dota(cfg, &roots),
        sync_league(cfg),
        sync_rocket_league(cfg),
        sync_arena(cfg),
    ]
}

fn sync_cs2(cfg: &GameEventsConfig, roots: &[PathBuf]) -> IntegrationStatus {
    if !cfg.enabled || !cfg.cs2 {
        return IntegrationStatus::missing(Game::Cs2);
    }
    let Some(dir) = roots
        .iter()
        .map(|r| r.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg"))
        .find(|p| p.is_dir())
    else {
        return IntegrationStatus::missing(Game::Cs2);
    };
    write_integration(Game::Cs2, &dir.join(CS2_CFG), &cs2_cfg())
}

fn sync_dota(cfg: &GameEventsConfig, roots: &[PathBuf]) -> IntegrationStatus {
    if !cfg.enabled || !cfg.dota2 {
        return IntegrationStatus::missing(Game::Dota2);
    }
    let Some(dir) = roots
        .iter()
        .map(|r| r.join("steamapps/common/dota 2 beta/game/dota/cfg/gamestate_integration"))
        .find(|p| p.is_dir())
    else {
        return IntegrationStatus::missing(Game::Dota2);
    };
    write_integration(Game::Dota2, &dir.join(DOTA_CFG), &dota_cfg())
}

fn sync_league(cfg: &GameEventsConfig) -> IntegrationStatus {
    if !cfg.enabled || !cfg.league {
        return IntegrationStatus::missing(Game::League);
    }
    // The Live Client Data API is served by the game itself; nothing to write.
    IntegrationStatus {
        game: Game::League,
        path: None,
        installed: true,
        error: None,
    }
}

fn sync_rocket_league(cfg: &GameEventsConfig) -> IntegrationStatus {
    if !cfg.enabled || !cfg.rocket_league {
        return IntegrationStatus::missing(Game::RocketLeague);
    }
    let Some(home) = home_dir() else {
        return IntegrationStatus {
            game: Game::RocketLeague,
            path: None,
            installed: false,
            error: Some("pasta do usuário não encontrada".into()),
        };
    };
    let dir = home.join("Documents/My Games/Rocket League/TAGame/Config");
    if !dir.is_dir() {
        return IntegrationStatus::missing(Game::RocketLeague);
    }
    let path = dir.join("DefaultStatsAPI.ini");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let body = merge_rl_ini(&existing);
    write_integration(Game::RocketLeague, &path, &body)
}

/// Arena Breakout writes its own log; there is nothing to install. The switch only works after
/// the game has run once on this machine, so "installed" here means "the log exists".
fn sync_arena(cfg: &GameEventsConfig) -> IntegrationStatus {
    if !cfg.enabled || !cfg.arena_breakout {
        return IntegrationStatus::missing(Game::ArenaBreakoutInfinite);
    }
    let Some(path) = arena_log_path() else {
        return IntegrationStatus {
            game: Game::ArenaBreakoutInfinite,
            path: None,
            installed: false,
            error: Some("pasta do usuário não encontrada".into()),
        };
    };
    if path.is_file() {
        IntegrationStatus {
            game: Game::ArenaBreakoutInfinite,
            path: Some(path),
            installed: true,
            error: None,
        }
    } else {
        // The game has not written its log yet: the watcher waits for it and the page says so.
        IntegrationStatus::missing(Game::ArenaBreakoutInfinite)
    }
}

fn write_integration(game: Game, path: &Path, body: &str) -> IntegrationStatus {
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // The game reads these files at startup. Rewriting the same bytes every launch is
        // pointless (and can race a running game), so only a change touches the disk.
        if std::fs::read_to_string(path).is_ok_and(|old| old == body) {
            return Ok(());
        }
        std::fs::write(path, body)
    })();
    IntegrationStatus {
        game,
        path: Some(path.to_path_buf()),
        installed: result.is_ok(),
        error: result.err().map(|e| e.to_string()),
    }
}

fn cs2_cfg() -> String {
    format!(
        r#""KumaCord Integration"
{{
    "uri" "http://127.0.0.1:{GSI_PORT}/cs2"
    "timeout" "5.0"
    "buffer" "0.1"
    "throttle" "0.1"
    "heartbeat" "10.0"
    "data"
    {{
        "provider" "1"
        "map" "1"
        "round" "1"
        "player_id" "1"
        "player_state" "1"
        "player_match_stats" "1"
        "bomb" "1"
    }}
}}
"#
    )
}

fn dota_cfg() -> String {
    format!(
        r#""KumaCord Integration"
{{
    "uri" "http://127.0.0.1:{GSI_PORT}/dota2"
    "timeout" "5.0"
    "buffer" "0.1"
    "throttle" "0.1"
    "heartbeat" "10.0"
    "data"
    {{
        "provider" "1"
        "map" "1"
        "player" "1"
        "hero" "1"
    }}
}}
"#
    )
}

/// The `[StatsAPI]` block Rocket League reads. Other sections and keys the player chose are left
/// alone; only the three values the integration needs are enforced.
pub fn merge_rl_ini(existing: &str) -> String {
    const KEYS: [&str; 3] = ["Port", "PacketSendRate", "State"];
    let mut out = String::new();
    let mut in_stats = false;
    let mut wrote_stats = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_stats {
                out.push_str(&rl_block());
                wrote_stats = true;
                in_stats = false;
            }
            if trimmed.eq_ignore_ascii_case("[StatsAPI]") {
                in_stats = true;
                out.push_str("[StatsAPI]\n");
                continue;
            }
        }
        if in_stats {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if KEYS.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_stats {
        out.push_str(&rl_block());
        wrote_stats = true;
    }
    if !wrote_stats {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[StatsAPI]\n");
        out.push_str(&rl_block());
    }
    out
}

fn rl_block() -> String {
    format!("Port={ROCKET_LEAGUE_PORT}\nPacketSendRate=30\nState=Playing\n")
}

/// Every Steam library on this machine: the install from the registry (or the default folder)
/// plus every `path` in its `libraryfolders.vdf`.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = steam_home() {
        roots.push(home);
    }
    #[cfg(windows)]
    {
        let fallback = PathBuf::from(r"C:\Program Files (x86)\Steam");
        if fallback.is_dir() && !roots.iter().any(|p| p == &fallback) {
            roots.push(fallback);
        }
    }
    // The vdf lists the libraries; read it from each root found so far (the first Steam install
    // usually has the master copy).
    let vdfs: Vec<PathBuf> = roots
        .iter()
        .map(|r| r.join("steamapps/libraryfolders.vdf"))
        .filter(|p| p.is_file())
        .collect();
    for vdf in vdfs {
        if let Ok(text) = std::fs::read_to_string(&vdf) {
            for p in parse_library_vdf(&text) {
                if p.is_dir() && !roots.iter().any(|r| r == &p) {
                    roots.push(p);
                }
            }
        }
    }
    roots
}

#[cfg(windows)]
fn steam_home() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    let sub = wide("Software\\Valve\\Steam");
    let name = wide("SteamPath");
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: both names are NUL-terminated UTF-16 buffers alive for the call, and `buf` is a
    // local array whose byte length is passed in `len`.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if r != 0 || len < 2 {
        return None;
    }
    let n = (len as usize / 2).saturating_sub(1);
    let s = std::ffi::OsString::from_wide(&buf[..n])
        .to_string_lossy()
        .replace('/', "\\");
    let p = PathBuf::from(s);
    p.is_dir().then_some(p)
}

#[cfg(not(windows))]
fn steam_home() -> Option<PathBuf> {
    let home = home_dir()?;
    let candidates = [
        home.join("Library/Application Support/Steam"),
        home.join(".steam/steam"),
        home.join(".local/share/Steam"),
    ];
    candidates.into_iter().find(|p| p.is_dir())
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The user's home folder, without a new dependency (`USERPROFILE` on Windows, `HOME` elsewhere).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// The `"path" "..."` values of a `libraryfolders.vdf`. VDF strings escape backslashes, so
/// `C:\\SteamLibrary` becomes `C:\SteamLibrary`.
pub fn parse_library_vdf(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim();
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = rest.rfind('"') else { continue };
        let raw = &rest[..end];
        if raw.is_empty() {
            continue;
        }
        let path = raw.replace("\\\\", "\\");
        #[cfg(windows)]
        let path = path.replace('/', "\\");
        out.push(PathBuf::from(path));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_vdf_yields_every_path() {
        let vdf = r#""libraryfolders"
{
    "0"
    {
        "path"        "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"        "D:\\SteamLibrary"
    }
}
"#;
        assert_eq!(
            parse_library_vdf(vdf),
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
        assert!(parse_library_vdf("").is_empty());
    }

    #[test]
    fn the_rocket_league_ini_keeps_other_sections_and_updates_statsapi() {
        let old = "[Other]\nFoo=1\n\n[StatsAPI]\nPort=1234\nOld=keep\n";
        let out = merge_rl_ini(old);
        assert!(out.contains("[Other]\nFoo=1"), "{out}");
        assert!(out.contains("[StatsAPI]"), "{out}");
        assert!(out.contains("Port=49122"), "{out}");
        assert!(out.contains("PacketSendRate=30"), "{out}");
        assert!(out.contains("State=Playing"), "{out}");
        assert!(!out.contains("Port=1234"), "{out}");
        // Keys the integration does not own stay untouched (the player's own settings).
        assert!(out.contains("Old=keep"), "{out}");
    }

    #[test]
    fn a_missing_ini_starts_with_the_statsapi_block() {
        let out = merge_rl_ini("");
        assert!(out.starts_with("[StatsAPI]\n"), "{out}");
        assert!(out.contains("Port=49122"), "{out}");
    }

    #[test]
    fn the_gsi_files_point_at_the_local_endpoint() {
        let cs = cs2_cfg();
        assert!(cs.contains("127.0.0.1:41652/cs2"), "{cs}");
        assert!(cs.contains("\"player_match_stats\" \"1\""), "{cs}");
        assert!(cs.contains("\"bomb\" \"1\""), "{cs}");
        let dota = dota_cfg();
        assert!(dota.contains("127.0.0.1:41652/dota2"), "{dota}");
    }

    /// Arena Breakout has no file to install: the status reports the log the watcher follows.
    #[test]
    fn the_arena_status_follows_the_log_file() {
        let cfg = |arena: bool| GameEventsConfig {
            enabled: true,
            cs2: false,
            dota2: false,
            league: false,
            rocket_league: false,
            arena_breakout: arena,
        };
        let dir = std::env::temp_dir().join(format!("kuma-arena-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("ABInfinite.log");
        let saved = std::env::var_os("KUMA_ARENA_LOG");
        std::env::set_var("KUMA_ARENA_LOG", &log);

        let missing = sync_arena(&cfg(true));
        assert!(!missing.installed);
        assert!(missing.path.is_none(), "no log, nothing to point at");

        std::fs::write(&log, b"x").unwrap();
        let found = sync_arena(&cfg(true));
        assert!(found.installed);
        assert_eq!(found.path.as_deref(), Some(log.as_path()));

        // Switched off is "Desligado", not "jogo não encontrado".
        assert!(!sync_arena(&cfg(false)).installed);

        match saved {
            Some(v) => std::env::set_var("KUMA_ARENA_LOG", v),
            None => std::env::remove_var("KUMA_ARENA_LOG"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
