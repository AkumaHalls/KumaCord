//! `<data-dir>/config.toml`: created with defaults on first run.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::util::random_hex;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server_name: String,
    /// Shared password clients must send on login. Empty = open server.
    pub server_password: String,
    /// Where the hub listens. `[::]:7890` (the default since v1.0.2) and `0.0.0.0:7890` (older
    /// configs) both mean every interface, IPv4 and IPv6 (see [`Config::ipv6`]); a specific
    /// address (`192.168.0.10:7890`, `127.0.0.1:7890`, `[2001:db8::1]:7890`) is used exactly as
    /// written. See `listen.rs`.
    pub bind: String,
    /// v1.0.2: with an every-interface `bind`, also take IPv6 connections (default `true`).
    /// `false` keeps the old IPv4-only behaviour (`0.0.0.0`).
    pub ipv6: bool,
    /// Host/IP clients use to reach LiveKit (the host's public IP or DDNS name).
    pub public_host: String,
    /// The owner ("Dono", item 12): this username has every permission. Compared
    /// case-insensitively. Empty (the usual case) = "quem hospeda vira dono": the first login from
    /// the server PC itself (or whoever uses the claim code the console shows) becomes the owner,
    /// stored in the database. Set, it pins the owner and nothing can claim or transfer it.
    pub owner: String,
    /// Chat images: total storage cap, in GB (default 5). When it is reached new images are
    /// refused with a friendly message (or, with `attachment_retention_days`, the oldest images
    /// older than a day make room).
    pub max_attachment_storage_gb: f64,
    /// Chat images each person may upload per day (UTC), in MB (default 200).
    pub attachment_daily_mb: u64,
    /// Delete chat images older than this many days (the messages stay, with "[imagem]").
    /// 0 (the default) keeps them forever.
    pub attachment_retention_days: u32,
    /// v2 (clips): total storage cap for uploaded clips, in GB (default 20). Clips have their own
    /// room, so a big clip library never eats the space for chat pictures.
    pub max_clip_storage_gb: f64,
    /// v2 (clips): clips each person may upload per day (UTC), in MB (default 500).
    pub clip_daily_mb: u64,
    /// v1.9.4: the oldest app version allowed to log in (e.g. `"1.9.4"`). Empty (the
    /// default) = any version. Below it, login is refused with a message pointing to the
    /// download page; clients older than the `app_version` field count as below.
    pub min_client_version: String,
    /// v2.0: refuse nicknames that carry slurs or heavy profanity (see `vox_proto::names`).
    /// On by default; accounts that already exist are not touched — the owner can ban or
    /// delete them. `false` turns the check off for servers that want no filter at all.
    pub block_offensive_names: bool,
    pub livekit: LiveKitConfig,
}

impl Config {
    /// [`Config::max_attachment_storage_gb`] in bytes.
    pub fn attachment_storage_cap(&self) -> u64 {
        let gb = if self.max_attachment_storage_gb.is_finite() { self.max_attachment_storage_gb.max(0.0) } else { 5.0 };
        (gb * 1024.0 * 1024.0 * 1024.0) as u64
    }

    /// [`Config::attachment_daily_mb`] in bytes.
    pub fn attachment_daily_bytes(&self) -> u64 {
        self.attachment_daily_mb.saturating_mul(1024 * 1024)
    }

    /// [`Config::max_clip_storage_gb`] in bytes.
    pub fn clip_storage_cap(&self) -> u64 {
        let gb = if self.max_clip_storage_gb.is_finite() { self.max_clip_storage_gb.max(0.0) } else { 20.0 };
        (gb * 1024.0 * 1024.0 * 1024.0) as u64
    }

    /// [`Config::clip_daily_mb`] in bytes.
    pub fn clip_daily_bytes(&self) -> u64 {
        self.clip_daily_mb.saturating_mul(1024 * 1024)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LiveKitConfig {
    pub api_key: String,
    pub api_secret: String,
    /// Signal (HTTP/WebSocket) port.
    pub signal_port: u16,
    /// The address clients use for signaling when it is not `ws://<hub host>:<signal_port>` —
    /// normally a `wss://` name in front of a TLS terminator. Empty (the usual case) keeps the
    /// derived `ws://` URL, which means the LiveKit token travels unencrypted: only leave it empty
    /// on a LAN or behind a tunnel that encrypts the whole path.
    pub public_signal: String,
    /// RTC over TCP (fallback when UDP is blocked).
    pub rtc_tcp_port: u16,
    /// RTC over UDP, single-port mux.
    pub rtc_udp_port: u16,
    /// Let LiveKit discover its public IP via STUN. Needed for remote peers behind port forwarding.
    pub use_external_ip: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server_name: "AkumaLabs".into(),
            server_password: String::new(),
            bind: "[::]:7890".into(),
            ipv6: true,
            public_host: "127.0.0.1".into(),
            owner: String::new(),
            max_attachment_storage_gb: 5.0,
            attachment_daily_mb: 200,
            attachment_retention_days: 0,
            max_clip_storage_gb: 20.0,
            clip_daily_mb: 500,
            min_client_version: String::new(),
            block_offensive_names: true,
            livekit: LiveKitConfig::default(),
        }
    }
}

impl Default for LiveKitConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            api_secret: String::new(),
            signal_port: 7880,
            public_signal: String::new(),
            rtc_tcp_port: 7881,
            rtc_udp_port: 7882,
            use_external_ip: false,
        }
    }
}

/// Load `config.toml` from `dir`, writing a fresh one (with random LiveKit keys and a random
/// server password) if missing. The first-boot password is printed to the console so the operator
/// can share it; setting `server_password = ""` afterwards is the explicit open-server opt-in.
pub fn load_or_create(dir: &Path) -> Result<Config> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("config.toml");
    if !path.exists() {
        let password = random_hex::<12>();
        let text = default_file(&random_hex::<8>(), &random_hex::<32>(), &password);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        restrict_mode(&path);
        eprintln!();
        eprintln!("==============================================================================");
        eprintln!("  Created {} with a generated server_password:", path.display());
        eprintln!("      {password}");
        eprintln!("  Share it privately. To run an open server instead, set server_password = \"\"");
        eprintln!("  in config.toml and restart (anyone who reaches the server may then join).");
        eprintln!("==============================================================================");
        eprintln!();
        tracing::info!(path = %path.display(), "created default config.toml with a generated server_password");
    }
    let text = std::fs::read_to_string(&path)?;
    let mut cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if cfg.livekit.api_key.is_empty() || cfg.livekit.api_secret.len() < 32 {
        anyhow::bail!("{}: livekit.api_key must be set and livekit.api_secret must be at least 32 chars", path.display());
    }
    if cfg.server_password.is_empty() {
        // The default is closed; an empty password is the operator's explicit opt-in to an open
        // server. Say it loudly, because on a public deployment this is the door itself.
        tracing::warn!("server_password is empty: anyone who can reach this hub may join");
        eprintln!("  AVISO: server_password vazio - qualquer pessoa que alcançar este servidor entra.");
    }
    cfg.public_host = cfg.public_host.trim().to_string();
    cfg.owner = cfg.owner.trim().to_string();
    cfg.min_client_version = cfg.min_client_version.trim().to_string();
    if !cfg.min_client_version.is_empty() && vox_proto::parse_version(&cfg.min_client_version).is_none() {
        anyhow::bail!("{}: min_client_version must look like \"1.9.4\"", path.display());
    }
    if !cfg.min_client_version.is_empty() {
        tracing::warn!(min = %cfg.min_client_version, "min_client_version is set: older clients cannot log in");
    }
    Ok(cfg)
}

/// A file this hub owns that carries secrets (the config with the server password and the LiveKit
/// keys, the generated livekit.yaml) is created readable only by the service account on unix.
/// On Windows, uses icacls to set ACL to current user only.
#[cfg(unix)]
pub fn restrict_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(windows)]
pub fn restrict_mode(path: &Path) {
    use std::process::Command;
    // icacls: /inheritance:r (remove inherited), /grant:r "USERNAME:(R,W)" (grant read/write to current user only)
    let username = whoami::username();
    if !username.is_empty() {
        let _ = Command::new("icacls")
            .args([path.to_string_lossy().as_ref(), "/inheritance:r", "/grant:r", &format!("{username}:(R,W)")])
            .output();
    }
}

#[cfg(all(not(unix), not(windows)))]
pub fn restrict_mode(_path: &Path) {}

fn default_file(key: &str, secret: &str, password: &str) -> String {
    format!(
        r#"# kumacord-server configuration. Restart the server after editing.

server_name = "AkumaLabs"
# Shared password for logging in. Generated on first run; change it freely.
# Empty = anyone who can reach the server may join (explicit opt-in to an open server).
server_password = "{password}"
# Where the server listens. "[::]:7890" = every network, IPv4 and IPv6 (friends with IPv6 can then
# join without port forwarding, even behind CGNAT). "0.0.0.0:7890" means the same; add
# `ipv6 = false` to listen on IPv4 only, as before v1.0.2.
bind = "[::]:7890"
# Host/IP that clients use to reach LiveKit: your public IP or DDNS name.
public_host = "127.0.0.1"
# The server owner ("Dono") can do everything, including making Admins. You normally do not need
# this: whoever hosts the server becomes the owner by logging in from this very PC (address
# 127.0.0.1), and the console window also shows a one-time code to claim it from anywhere.
# Writing `owner = "your-name"` here instead pins the owner by name (it can then no longer be
# claimed or transferred in the app). Either way, the owner's powers stay off until the app has
# asked for, and got, a personal password. Lost it? Run
#   kumacord-server --reset-password <name>
# and log in with the one-time code it prints. To forget the owner and start over:
#   kumacord-server --reset-owner
# owner = "seu_nome"

# Images in the chat. The app compresses them before sending (a photo is usually 200-500 KB).
# Total space for images, in GB; when it is full new images are refused.
max_attachment_storage_gb = 5
# What each person may send per day, in MB.
attachment_daily_mb = 200
# Delete images older than this many days (0 = keep forever). With it set, a full storage also
# makes room by deleting the oldest images.
attachment_retention_days = 0
# Clips (Clipes): the app records a short video and shares it in the chat. Clips have their own
# storage and daily allowance, so a busy clip library never eats the room for chat images.
# Total space for clips, in GB; when it is full new clips are refused.
max_clip_storage_gb = 20
# What each person may upload in clips per day, in MB.
clip_daily_mb = 500
# Oldest app version allowed to log in (empty = any). When set, below it the hub refuses the
# login with a message pointing to https://kumacord.akuma-labs.duckdns.org. Clients older than
# 1.9.4 do not say their version and count as below.
# min_client_version = "1.9.4"
min_client_version = ""
# Refuse nicknames with slurs and heavy profanity (accents, leetspeak and separators included).
# Accounts that already exist are not touched; false turns the filter off.
block_offensive_names = true

[livekit]
# Generated on first run. Keep secret.
api_key = "API{key}"
api_secret = "{secret}"
signal_port = 7880
# The address clients use for voice signaling when it is not ws://<this host>:<signal_port>.
# Set it to a wss:// name when a TLS proxy sits in front of LiveKit: without TLS the LiveKit
# token (which lets somebody enter the call) travels unencrypted. Empty = the derived ws:// URL.
public_signal = ""
rtc_tcp_port = 7881
rtc_udp_port = 7882
# Set to true so LiveKit advertises your public IP (needed for friends outside your LAN).
use_external_ip = false
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listen::{plan, Plan};

    fn parse(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn new_configs_listen_on_ipv4_and_ipv6() {
        let cfg = parse(&default_file("k", &"s".repeat(32), "generated"));
        assert_eq!(cfg.server_password, "generated");
        assert_eq!((cfg.bind.as_str(), cfg.ipv6), ("[::]:7890", true));
        assert_eq!(plan(&cfg.bind, cfg.ipv6), Plan::DualStack(7890));
        let cfg = Config::default();
        assert_eq!(plan(&cfg.bind, cfg.ipv6), Plan::DualStack(7890));
    }

    #[test]
    fn old_configs_get_ipv6_unless_they_opt_out() {
        // A v1.0.1 config: `0.0.0.0` and no `ipv6` key.
        let cfg = parse(r#"bind = "0.0.0.0:7890"
[livekit]
api_key = "k""#);
        assert!(cfg.ipv6);
        assert_eq!(plan(&cfg.bind, cfg.ipv6), Plan::DualStack(7890));
        // The opt-out: IPv4 only, exactly as before.
        let cfg = parse(r#"bind = "0.0.0.0:7890"
ipv6 = false"#);
        assert_eq!(plan(&cfg.bind, cfg.ipv6), Plan::Exact("0.0.0.0:7890".parse().unwrap()));
        let cfg = parse(r#"bind = "[::]:7000"
ipv6 = false"#);
        assert_eq!(plan(&cfg.bind, cfg.ipv6), Plan::Exact("0.0.0.0:7000".parse().unwrap()));
        // An explicit address stays exactly that (an IPv4 one stays IPv4-only).
        for (bind, want) in [("192.0.2.10:7890", "192.0.2.10:7890"), ("127.0.0.1:7997", "127.0.0.1:7997"), ("[2001:db8::1]:7890", "[2001:db8::1]:7890"), (" [::1]:0 ", "[::1]:0")] {
            assert_eq!(plan(bind, true), Plan::Exact(want.parse().unwrap()), "{bind}");
        }
        // A host name is left to the system, as before.
        assert_eq!(plan("localhost:7890", true), Plan::Named("localhost:7890".into()));
    }
}
