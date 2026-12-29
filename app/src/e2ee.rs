//! End-to-end encryption on the app side (v1.9).
//!
//! What lives where:
//! - `keys.json` (next to `settings.json`) holds this installation's X25519 identity. The private
//!   half is never sent anywhere and is protected with DPAPI (or the macOS Keychain); the file
//!   only ever stores the protected form. Losing it means a new identity: the hub re-wraps the
//!   hub key for it on the next login.
//! - The **hub key** is a random 32-byte key that seals channel messages and the media frames of
//!   voice/Go Live. The owner creates it once; the hub stores one copy wrapped for each member
//!   (only that member's private key opens it). `keys.json` also keeps a local copy per server, so
//!   a member who received the key as a `kc1s.` code keeps it across restarts.
//! - **Direct messages** use a key derived from the two identities (X25519 + HKDF): nothing is
//!   distributed, and nobody else — the hub included — can derive it.
//!
//! Everything degrades safely: a hub without the key directory (an older server) leaves
//! encryption off (`supported == false`) and the app says so instead of pretending.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};
use vox_client_core::crypto;
use vox_client_core::hub::{HttpStatusError, HubClient};
use vox_proto::{ChannelId, DmId, UserId};

/// What an unreadable sealed line shows instead of ciphertext.
pub const LOCKED_TEXT: &str = "🔒 Mensagem criptografada — a chave não está neste computador";

/// The state the UI needs to draw the lock badge and the server settings page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct E2eeInfo {
    /// The hub has the key directory endpoints (v1.9 or newer).
    pub supported: bool,
    /// The hub key exists: channel messages are sealed.
    pub enabled: bool,
    /// This installation holds the hub key.
    pub has_key: bool,
    /// Direct messages are sealed (only with a hub that publishes the public keys).
    pub dms: bool,
    /// The people whose public key this installation knows: their DMs go sealed.
    pub peers: Vec<UserId>,
    /// People whose published key disagrees with the one this installation pinned (a reinstalled
    /// app, or somebody trying to pass a new key off as theirs). Their DMs stay sealed to the
    /// pinned key until the person accepts the change in the settings.
    pub key_conflicts: Vec<UserId>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeysFile {
    #[serde(default)]
    version: u32,
    /// The identity secret, DPAPI-protected (the hex of the protected bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    /// Fallback for systems without an OS secret store (plain hex, file permissions only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_plain: Option<String>,
    /// Hub keys by server id (DPAPI-protected hex of the 32 bytes).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    hubs: BTreeMap<String, String>,
    /// Hub keys this installation used before a rotation, newest first (same protection as
    /// `hubs`). Messages sealed before the change still open with them; the hub has no copy.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    old_hubs: BTreeMap<String, Vec<String>>,
    /// Which generation of the hub key each of those came from (`E2eeStatus::epoch`): a hub whose
    /// database was reset creates a new key, and the copy kept here is dead from that moment on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    epochs: BTreeMap<String, u64>,
    /// Public keys of the people this installation has talked to: `server` -> user id (as text)
    /// -> the code the first time it was seen. First seen wins — a hub (or a stolen session) that
    /// publishes a different key for that person afterwards cannot make this side seal to it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pins: BTreeMap<String, BTreeMap<String, String>>,
    /// Servers this installation removed the key of ("Remover a chave"): with the key handed
    /// out automatically, a plain removal would be undone by the next online holder and by this
    /// app's own round, so the choice has to be remembered until a key is installed again.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    forgotten: BTreeSet<String>,
}

struct Inner {
    /// The server we are logged in to (`None` while logged out).
    server: Option<String>,
    /// Our user id on that server.
    me: Option<UserId>,
    supported: bool,
    enabled: bool,
    /// The hub key generation the hub reported last (`0`: a hub without the field).
    epoch: u64,
    /// The hub key, when this installation holds it.
    hub_key: Option<[u8; 32]>,
    /// The key was typed here (a `kc1s.` code): the person's explicit instruction. The automatic
    /// hand-out must not replace it on the same round (see [`E2ee::epoch_unrecorded`]).
    explicit_key: bool,
    /// Public keys of the people we talk to in DMs.
    peers: HashMap<UserId, [u8; 32]>,
    /// Which person is on the other side of each open conversation.
    dm_peers: HashMap<DmId, UserId>,
    /// A different public key the hub handed out for somebody we already pinned (see
    /// `KeysFile::pins`). Kept out of `peers`: messages stay sealed to the key we know, and the
    /// settings page offers to accept the new one.
    conflicts: HashMap<UserId, [u8; 32]>,
    /// Hub keys from before a rotation, newest first: messages sealed with them still open.
    old_hub_keys: Vec<[u8; 32]>,
}

/// The encryption state of the session (shared by the backend and its tasks).
pub struct E2ee {
    secret: [u8; 32],
    public: [u8; 32],
    path: Option<PathBuf>,
    file: Mutex<KeysFile>,
    inner: Mutex<Inner>,
}

impl E2ee {
    /// Load (or create) this installation's identity.
    pub fn load(path: Option<PathBuf>) -> Self {
        let mut file = path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<KeysFile>(&t).ok())
            .unwrap_or_default();
        let mut secret = file
            .secret
            .as_deref()
            .and_then(crate::settings::unprotect)
            .and_then(|hex| decode_secret(&hex))
            .or_else(|| file.secret_plain.as_deref().and_then(decode_secret));
        let mut dirty = false;
        let secret = match secret.take() {
            Some(s) => s,
            None => {
                let s = crypto::Identity::generate().secret();
                dirty = true;
                s
            }
        };
        // Store the protected form; keep the plain fallback only when the OS has no store.
        match crate::settings::protect(&encode_hex(&secret)) {
            Some(protected) => {
                if file.secret.as_deref() != Some(protected.as_str()) {
                    file.secret = Some(protected);
                    dirty = true;
                }
                if file.secret_plain.take().is_some() {
                    dirty = true;
                }
            }
            None => {
                let plain = encode_hex(&secret);
                if file.secret_plain.as_deref() != Some(plain.as_str()) {
                    warn!("no OS secret store: the encryption identity is stored in plain text in keys.json");
                    file.secret_plain = Some(plain);
                    dirty = true;
                }
            }
        }
        if file.version == 0 {
            file.version = 1;
            dirty = true;
        }
        let e2ee = Self {
            secret,
            public: crypto::Identity::from_secret(secret).public(),
            path,
            file: Mutex::new(file),
            inner: Mutex::new(Inner {
                server: None,
                me: None,
                supported: false,
                enabled: false,
                epoch: 0,
                hub_key: None,
                explicit_key: false,
                peers: HashMap::new(),
                dm_peers: HashMap::new(),
                conflicts: HashMap::new(),
                old_hub_keys: Vec::new(),
            }),
        };
        if dirty {
            e2ee.save();
        }
        info!(key = %e2ee.public_code(), "encryption identity ready");
        e2ee
    }

    /// The public half, as it goes to the hub (base64url, 43 characters).
    pub fn public_code(&self) -> String {
        encode_key(&self.public)
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_string_pretty(&*self.file.lock().unwrap_or_else(|e| e.into_inner())) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// A new session: forget the previous server's state, load the local hub key for this one.
    pub fn begin_session(&self, server: &str, me: UserId) {
        let (local, old, pinned) = {
            let file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            let local = file.hubs.get(server).and_then(|s| open_stored(s));
            let old = file
                .old_hubs
                .get(server)
                .map(|v| v.iter().filter_map(|s| open_stored(s)).collect::<Vec<_>>())
                .unwrap_or_default();
            let pinned = file
                .pins
                .get(server)
                .map(|m| {
                    m.iter()
                        .filter_map(|(u, code)| Some((UserId(u.parse().ok()?), decode_key(code)?)))
                        .collect::<HashMap<UserId, [u8; 32]>>()
                })
                .unwrap_or_default();
            (local, old, pinned)
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *inner = Inner {
            server: Some(server.to_string()),
            me: Some(me),
            supported: false,
            enabled: false,
            epoch: 0,
            hub_key: local,
            explicit_key: false,
            peers: pinned,
            dm_peers: HashMap::new(),
            conflicts: HashMap::new(),
            old_hub_keys: old,
        };
    }

    pub fn end_session(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *inner = Inner {
            server: None,
            me: None,
            supported: false,
            enabled: false,
            epoch: 0,
            hub_key: None,
            explicit_key: false,
            peers: HashMap::new(),
            dm_peers: HashMap::new(),
            conflicts: HashMap::new(),
            old_hub_keys: Vec::new(),
        };
    }

    pub fn me(&self) -> Option<UserId> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).me
    }

    /// The hub answered the key directory endpoints.
    pub fn set_supported(&self, supported: bool) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).supported = supported;
    }

    /// What the hub says about encryption, keeping the key we already hold — unless the hub is on
    /// a newer key generation and can hand us the current one: a reset hub makes a new key, and
    /// the old copy would seal messages nobody can open. The stale key is dropped (without the
    /// "Remover a chave" mark) so the same round fetches the new wrap. Without a wrap on the hub
    /// there is nothing to fetch, so the local key is kept.
    pub fn set_status(&self, enabled: bool, has_share: bool, epoch: u64) {
        let (server, dropped) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.supported = true;
            inner.enabled = enabled;
            inner.epoch = epoch;
            let server = inner.server.clone();
            let recorded = server
                .as_ref()
                .and_then(|s| self.file.lock().unwrap_or_else(|e| e.into_inner()).epochs.get(s).copied());
            let stale = enabled && has_share && epoch != 0 && inner.hub_key.is_some() && recorded.is_some_and(|r| r != epoch);
            let dropped = if stale { inner.hub_key.take() } else { None };
            (server, dropped)
        };
        let Some(server) = server else { return };
        let Some(dropped) = dropped else { return };
        {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(stored) = file.hubs.remove(&server) {
                archive_key(&mut file.old_hubs, &server, stored);
            }
            file.epochs.remove(&server);
        }
        {
            // The key from before the rotation stays usable for the messages sealed with it.
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            keep_old_key(&mut inner.old_hub_keys, dropped);
        }
        self.save();
        info!(server = %crate::brand::show_address(&server, false), "e2ee: the hub is on a new key; the old local copy was dropped");
    }

    /// Remember which generation of the hub key the local key belongs to. Called once the hub's
    /// own wrap confirmed the key (or when this installation created it).
    pub fn record_epoch(&self) {
        let (server, epoch) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.server.clone(), inner.epoch)
        };
        let Some(server) = server else { return };
        if epoch == 0 {
            return;
        }
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if file.epochs.insert(server, epoch) != Some(epoch) {
            drop(file);
            self.save();
        }
    }

    /// The held key was never matched against the hub's current generation (an installation from
    /// before this field, a key from a `kc1s.` code): the wrap on the hub has to confirm it. A key
    /// typed by the person is not "unconfirmed": it is an explicit instruction to use that key,
    /// and the automatic hand-out must not overwrite it on the same round.
    fn epoch_unrecorded(&self) -> bool {
        let (server, check) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.server.clone(), inner.hub_key.is_some() && !inner.explicit_key)
        };
        let Some(server) = server else { return false };
        check && self.file.lock().unwrap_or_else(|e| e.into_inner()).epochs.get(&server).is_none()
    }

    /// A `kc1s.` code was typed here: mark the installed key as the person's own choice.
    pub fn mark_explicit_key(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).explicit_key = true;
    }

    pub fn info(&self) -> E2eeInfo {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers: Vec<UserId> = inner.peers.keys().copied().collect();
        peers.sort_unstable_by_key(|u| u.0);
        let mut key_conflicts: Vec<UserId> = inner.conflicts.keys().copied().collect();
        key_conflicts.sort_unstable_by_key(|u| u.0);
        E2eeInfo {
            supported: inner.supported,
            enabled: inner.enabled,
            has_key: inner.hub_key.is_some(),
            dms: inner.supported,
            peers,
            key_conflicts,
        }
    }

    pub fn has_key(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).hub_key.is_some()
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).enabled
    }

    /// The hub publishes public keys (v1.9 or newer): DMs can be sealed with the peer's key.
    pub fn is_supported(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).supported
    }

    /// The hub key, when this installation holds it.
    pub fn hub_key(&self) -> Option<[u8; 32]> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).hub_key
    }

    /// Install the hub key for this session and remember it locally for this server. A different
    /// key that was here before (a previous generation, a code the person typed) moves to the old
    /// keys, so the messages sealed with it keep opening.
    pub fn set_hub_key(&self, key: [u8; 32]) {
        let (server, old) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let old = inner.hub_key.filter(|k| *k != key);
            inner.hub_key = Some(key);
            inner.explicit_key = false;
            if let Some(old) = old {
                keep_old_key(&mut inner.old_hub_keys, old);
            }
            (inner.server.clone(), old)
        };
        let Some(server) = server else { return };
        let stored = match crate::settings::protect(&encode_hex(&key)) {
            Some(protected) => Some(protected),
            None => Some(encode_hex(&key)),
        };
        if let Some(stored) = stored {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            let was_forgotten = file.forgotten.remove(&server);
            let prev = if old.is_some() { file.hubs.remove(&server) } else { None };
            let moved = prev.is_some();
            if let Some(prev) = prev {
                archive_key(&mut file.old_hubs, &server, prev);
            }
            if file.hubs.get(&server) != Some(&stored) || was_forgotten || moved {
                file.hubs.insert(server, stored);
                drop(file);
                self.save();
            }
        }
    }

    /// This installation removed the key of the current server ("Remover a chave") and must not
    /// take it back by itself: with the key handed out automatically, the next online holder and
    /// this app's own round would undo the removal within seconds. Only installing a key again
    /// (`set_hub_key`, from "Ligar", a code or a wrap) clears the mark.
    pub fn forgotten(&self) -> bool {
        let server = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.server.clone()
        };
        let Some(server) = server else { return false };
        self.file.lock().unwrap_or_else(|e| e.into_inner()).forgotten.contains(&server)
    }

    /// Wrap the hub key for `peer` (their public code). Only they can open it.
    pub fn wrap_for(&self, peer: &str) -> Option<String> {
        self.wrap_with(&self.hub_key()?, peer)
    }

    /// Wrap `key` for `peer` (their public code).
    pub fn wrap_with(&self, key: &[u8; 32], peer: &str) -> Option<String> {
        let peer = decode_key(peer)?;
        let shared = crypto::dh(&self.secret, &peer)?;
        let wrap_key = crypto::derive_wrap_key(&shared, &self.public, &peer);
        Some(crypto::seal(&wrap_key, &crypto::wrap_aad(peer), &encode_hex(key)))
    }

    /// Drop the local copy of the hub key for this server and remember the choice: the automatic
    /// hand-out would put a fresh wrap on the hub (and this app would fetch it) within seconds.
    pub fn forget_local_key(&self) {
        let server = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.hub_key = None;
            inner.old_hub_keys.clear();
            inner.server.clone()
        };
        let Some(server) = server else { return };
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let removed = file.hubs.remove(&server).is_some()
            | file.epochs.remove(&server).is_some()
            | file.old_hubs.remove(&server).is_some();
        if file.forgotten.insert(server) || removed {
            drop(file);
            self.save();
        }
    }

    /// Open the wrap the hub handed us.
    pub fn unwrap_from(&self, by_public: &str, wrapped: &str) -> Option<[u8; 32]> {
        let by = decode_key(by_public)?;
        let shared = crypto::dh(&self.secret, &by)?;
        let wrap_key = crypto::derive_wrap_key(&shared, &by, &self.public);
        let hex = crypto::open(&wrap_key, &crypto::wrap_aad(self.public), wrapped)?;
        decode_secret(&hex)
    }

    /// A brand-new hub key.
    pub fn new_hub_key(&self) -> [u8; 32] {
        crypto::new_server_key()
    }

    /// The `kc1s.` code for the current hub key (the owner hands it out of band).
    pub fn server_code(&self) -> Option<String> {
        Some(crypto::server_code(&self.hub_key()?))
    }

    pub fn peer_key(&self, user: UserId) -> Option<[u8; 32]> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).peers.get(&user).copied()
    }

    pub fn set_peer_key(&self, user: UserId, key: [u8; 32]) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).peers.insert(user, key);
    }

    /// Learn a contact's public key from the hub. The first key seen for somebody is pinned: a
    /// later key that differs is *not* installed, because a hub (or a session token somebody
    /// stole) that publishes a new key for a contact would otherwise read every message sealed
    /// to it. The person can accept the change in the encryption settings.
    pub fn learn_peer_code(&self, user: UserId, code: &str) -> bool {
        let Some(key) = decode_key(code) else { return false };
        let server = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.server.clone()
        };
        let Some(server) = server else { return false };
        let pinned = self
            .file
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pins
            .get(&server)
            .and_then(|m| m.get(&user.0.to_string()).cloned());
        match pinned {
            Some(pinned) => {
                if decode_key(&pinned) == Some(key) {
                    self.inner.lock().unwrap_or_else(|e| e.into_inner()).peers.insert(user, key);
                    true
                } else {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.conflicts.insert(user, key);
                    debug!(user = %user, "e2ee: a different public key was offered for a contact; keeping the pinned one");
                    false
                }
            }
            None => {
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).peers.insert(user, key);
                let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
                if file.pins.entry(server).or_default().insert(user.0.to_string(), encode_key(&key)).is_none() {
                    drop(file);
                    self.save();
                }
                true
            }
        }
    }

    /// Accept the keys the hub published for the contacts whose pinned key changed (a
    /// reinstalled app is the usual reason). Their DMs go back to sealed with the new key.
    pub fn accept_peer_keys(&self) {
        let (server, conflicts) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let conflicts = std::mem::take(&mut inner.conflicts);
            inner.peers.extend(conflicts.iter().map(|(u, k)| (*u, *k)));
            (inner.server.clone(), conflicts)
        };
        let Some(server) = server else { return };
        if conflicts.is_empty() {
            return;
        }
        {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            let pins = file.pins.entry(server).or_default();
            for (user, key) in &conflicts {
                pins.insert(user.0.to_string(), encode_key(key));
            }
        }
        self.save();
        info!(contacts = conflicts.len(), "e2ee: new public keys accepted");
    }

    pub fn set_dm_peer(&self, dm: DmId, peer: UserId) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).dm_peers.insert(dm, peer);
    }

    pub fn dm_peer(&self, dm: DmId) -> Option<UserId> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).dm_peers.get(&dm).copied()
    }

    // ------------------------------------------------------------ channel text

    /// Seal a channel message. `Err` when encryption is on and this installation has no key: the
    /// caller must not fall back to plain text (that would be a silent downgrade).
    pub fn seal_channel(&self, channel: ChannelId, text: &str) -> Result<String, String> {
        if !self.is_enabled() {
            return Ok(text.to_string());
        }
        let Some(key) = self.hub_key() else {
            return Err("Este servidor usa criptografia de ponta a ponta e a chave ainda não chegou neste computador. Peça ao dono para distribuir a chave.".into());
        };
        let Some(me) = self.me() else {
            return Err("Sessão sem usuário: não dá para criptografar agora.".into());
        };
        if text.len() > crypto::SEALED_PLAINTEXT_MAX {
            return Err(format!(
                "Com a criptografia ligada, a mensagem cabe em até {} bytes (o texto fica ~33% maior). Esta ficou com {}. Divida em duas.",
                crypto::SEALED_PLAINTEXT_MAX,
                text.len()
            ));
        }
        Ok(crypto::seal(&key, &crypto::channel_aad(channel.0, me.0), text))
    }

    /// Decrypt one channel message (an unsealed line passes through). `images` / `clips` are the
    /// attachment counts of the message, whose clear-text markers sit after the sealed body.
    pub fn open_channel(&self, channel: ChannelId, author: UserId, content: &str, images: usize, clips: usize) -> String {
        if !crypto::is_sealed(content) {
            return content.to_string();
        }
        // The current key first, then the ones from before a rotation: messages sealed under an
        // older generation still open for whoever kept it.
        let mut keys = Vec::with_capacity(3);
        if let Some(key) = self.hub_key() {
            keys.push(key);
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            keys.extend(inner.old_hub_keys.iter().copied());
        }
        if keys.is_empty() {
            return LOCKED_TEXT.into();
        }
        let body = vox_proto::strip_markers(content, images, clips);
        for key in keys {
            if let Some(text) = crypto::open(&key, &crypto::channel_aad(channel.0, author.0), body) {
                return vox_proto::with_markers(&text, images, clips);
            }
        }
        LOCKED_TEXT.into()
    }

    // ------------------------------------------------------------ direct messages

    fn dm_key_with(&self, peer: UserId) -> Option<[u8; 32]> {
        let peer_key = self.peer_key(peer)?;
        crypto::dm_key(&self.secret, &peer_key)
    }

    /// The person on the other side of the key used by a message in `dm`: the author, unless the
    /// author is me (my own messages are sealed with the same two-person key).
    fn dm_counterpart(&self, dm: DmId, author: UserId) -> Option<UserId> {
        let me = self.me()?;
        if author == me {
            self.dm_peer(dm)
        } else {
            Some(author)
        }
    }

    /// Seal a direct message (`Err` while the other side's public key is unknown: the caller
    /// starts the key exchange instead of sending).
    pub fn seal_dm(&self, dm: DmId, peer: UserId, text: &str) -> Result<String, String> {
        let Some(key) = self.dm_key_with(peer) else {
            return Err("crypto: peer key unknown".into());
        };
        let me = self.me().ok_or_else(|| "crypto: no session".to_string())?;
        if text.len() > crypto::SEALED_PLAINTEXT_MAX {
            return Err("crypto: message too long to seal".into());
        }
        Ok(crypto::seal(&key, &crypto::dm_aad(dm.0, me.0), text))
    }

    pub fn open_dm(&self, dm: DmId, author: UserId, content: &str, images: usize, clips: usize) -> String {
        if !crypto::is_sealed(content) {
            return content.to_string();
        }
        let Some(key) = self.dm_counterpart(dm, author).and_then(|peer| self.dm_key_with(peer)) else {
            return LOCKED_TEXT.into();
        };
        let body = vox_proto::strip_markers(content, images, clips);
        match crypto::open(&key, &crypto::dm_aad(dm.0, author.0), body) {
            Some(text) => vox_proto::with_markers(&text, images, clips),
            None => LOCKED_TEXT.into(),
        }
    }

    pub fn can_seal_dm(&self, peer: UserId) -> bool {
        self.dm_key_with(peer).is_some()
    }

    /// The LiveKit frame key of a channel's voice room (the same hub key, derived separately).
    pub fn channel_media_key(&self) -> Option<[u8; 32]> {
        self.hub_key().map(|k| crypto::media_key(&k))
    }

    /// The LiveKit frame key of a private call.
    pub fn dm_media_key(&self, peer: UserId) -> Option<[u8; 32]> {
        self.dm_key_with(peer).map(|k| crypto::media_key(&k))
    }

    // ------------------------------------------------------------ images (v1.9.1)

    /// Seal a picture and its thumbnail for upload (one random salt for both). `Ok(None)` when
    /// encryption is off (the file goes as it is); `Err` when it is on and this installation has
    /// no key — the caller must not upload the picture in the clear.
    pub fn seal_image(&self, main: &[u8], thumb: Option<&[u8]>) -> Result<Option<SealedImage>, String> {
        if !self.is_enabled() {
            return Ok(None);
        }
        let Some(key) = self.hub_key() else {
            return Err("Este servidor usa criptografia de ponta a ponta e a chave ainda não chegou neste computador. Peça ao dono para distribuir a chave.".into());
        };
        let nonce = crypto::new_attachment_nonce();
        Ok(Some(SealedImage {
            nonce: crypto::attachment_nonce_code(&nonce),
            key_id: crypto::key_id(&key),
            main: crypto::seal_attachment(&key, &nonce, b"main", main),
            thumb: thumb.map(|t| crypto::seal_attachment(&key, &nonce, b"thumb", t)),
        }))
    }

    /// Open a downloaded picture (or its thumbnail). The generation written on the attachment
    /// picks the key: after a rotation the files of the old generation still open with the copy
    /// kept here.
    pub fn open_image(&self, key_id: u64, nonce: &[u8; 12], part: &[u8], body: &[u8]) -> Option<Vec<u8>> {
        let mut keys = Vec::with_capacity(3);
        if let Some(key) = self.hub_key() {
            keys.push(key);
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            keys.extend(inner.old_hub_keys.iter().copied());
        }
        keys.into_iter()
            .filter(|k| crypto::key_id(k) == key_id)
            .find_map(|k| crypto::open_attachment(&k, &nonce, part, body))
    }

    // ------------------------------------------------------------ stream previews (v1.1)

    /// Seal the still picture of my live in `channel` for the hub's hover previews. The picture
    /// goes under the channel media key, bound to the room and the streamer (`stream_preview_aad`):
    /// the hub keeps the envelope verbatim and cannot open it; a viewer holding the hub key can.
    /// `Ok(None)` when encryption is off (the picture goes in clear); `Err` when it is on and this
    /// installation has no key — the caller must not upload the picture in clear.
    pub fn seal_stream_preview(&self, channel: ChannelId, user: UserId, jpeg: &[u8]) -> Result<Option<String>, String> {
        if !self.is_enabled() {
            return Ok(None);
        }
        let Some(key) = self.hub_key() else {
            return Err("Este servidor usa criptografia de ponta a ponta e a chave ainda não chegou neste computador. Peça ao dono para distribuir a chave.".into());
        };
        Ok(Some(crypto::seal_bytes(&key, &crypto::stream_preview_aad(channel.0, user.0), jpeg)))
    }

    /// Open a sealed Go Live hover picture of `user`'s live in `channel`. Tries the current hub
    /// key and the ones kept from before a rotation; `None` when no key held here opens it.
    pub fn open_stream_preview(&self, channel: ChannelId, user: UserId, sealed: &str) -> Option<Vec<u8>> {
        let mut keys = Vec::with_capacity(3);
        if let Some(key) = self.hub_key() {
            keys.push(key);
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            keys.extend(inner.old_hub_keys.iter().copied());
        }
        let aad = crypto::stream_preview_aad(channel.0, user.0);
        keys.into_iter().find_map(|k| crypto::open_bytes(&k, &aad, sealed))
    }
}

/// A sealed picture ready for [`vox_client_core::HubClient::upload_attachment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedImage {
    pub nonce: String,
    pub key_id: u64,
    pub main: Vec<u8>,
    pub thumb: Option<Vec<u8>>,
}

// ---------------------------------------------------------------- backend calls

/// Publish this installation's public key and pull the hub's encryption state: whether the hub
/// key exists, the wrap meant for us, and the public directory (so a DM can be opened the moment
/// it arrives). A hub without the key directory answers `404`: encryption stays off and the UI
/// says so.
pub async fn sync(hub: &HubClient, e2ee: &E2ee) -> E2eeInfo {
    let Some(me) = e2ee.me() else { return e2ee.info() };
    let status = match hub.e2ee_put_key(&e2ee.public_code()).await {
        Ok(Some(status)) => status,
        Ok(None) => {
            e2ee.set_supported(false);
            return e2ee.info();
        }
        Err(e) => {
            warn!(error = %format!("{e:#}"), "e2ee: the key directory did not answer");
            e2ee.set_supported(false);
            return e2ee.info();
        }
    };
    e2ee.set_status(status.enabled, status.has_share, status.epoch);
    if let Ok(Some(keys)) = hub.e2ee_keys().await {
        for k in keys.users {
            if k.user_id != me {
                e2ee.learn_peer_code(k.user_id, &k.key);
            }
        }
    }
    reconcile_share(hub, e2ee, &status).await;
    info!(enabled = status.enabled, has_share = status.has_share, key = e2ee.has_key(), "e2ee: state synced");
    e2ee.info()
}

/// Keep the local key matched with the hub's own copy: fetch the wrap when there is no key, and
/// when a key exists but the hub is on a generation this installation never matched (an
/// installation from before that field, a key from a code, or a hub whose database was reset).
/// A wrap that does not open is dropped, so the next round makes a new one; a local key that does
/// open is never replaced by a wrap alone (any member can plant one).
async fn reconcile_share(hub: &HubClient, e2ee: &E2ee, status: &vox_proto::E2eeStatus) {
    if !status.enabled || !status.has_share || e2ee.forgotten() {
        return;
    }
    let needs_check = !e2ee.has_key() || (status.epoch != 0 && e2ee.epoch_unrecorded());
    if !needs_check {
        return;
    }
    let share = match hub.e2ee_share().await {
        Ok(Some(share)) => share,
        Ok(None) => return,
        Err(e) => {
            warn!(error = %format!("{e:#}"), "e2ee: could not fetch my wrapped key");
            return;
        }
    };
    match e2ee.unwrap_from(&share.by_key, &share.wrapped) {
        Some(key) => {
            // The hub advertises the fingerprint of the key it is on. A wrap that opens to a
            // *different* key is somebody handing a key of their own under the server's name: it
            // would seal the next messages into a key only that person knows.
            if status.key_id != 0 && crypto::key_id(&key) != status.key_id {
                warn!(by = %share.by, "e2ee: the wrap does not open to the key the hub advertises; dropped");
                let _ = hub.e2ee_forget_share().await;
                return;
            }
            if e2ee.hub_key() != Some(key) {
                if e2ee.has_key() {
                    info!("e2ee: the hub is on a new key; replacing the stale local copy");
                }
                e2ee.set_hub_key(key);
            }
            e2ee.record_epoch();
        }
        None => {
            warn!(by = %share.by, "e2ee: the wrap on the hub did not open; asking for a new one");
            // A wrap that does not open (a broken or planted one) would otherwise stay forever:
            // nobody re-wraps a member who already has a row. Dropping it puts this installation
            // back in the pending list, and the next round heals it. A local key that still opens
            // the messages stays (it is not replaced by an envelope that proves nothing).
            let _ = hub.e2ee_forget_share().await;
        }
    }
}

/// v1.9.1: pull the directory again while the session lasts. `sync` runs only at login, and a
/// public key only appears in the directory when its owner turns encryption on; the person who
/// turned it on first is already online and would never see the second key until a relogin. This
/// is `sync` without the public-key upload — but the upload is idempotent and cheap, so it runs
/// here too: a login whose `PUT` failed (a brief network error) would otherwise leave this
/// installation out of the directory until the next login. A failed round keeps the state we
/// have.
pub async fn refresh(hub: &HubClient, e2ee: &E2ee) -> Option<E2eeInfo> {
    let me = e2ee.me()?;
    let status = match hub.e2ee_put_key(&e2ee.public_code()).await {
        Ok(Some(status)) => status,
        Ok(None) => {
            e2ee.set_supported(false);
            return Some(e2ee.info());
        }
        Err(e) => {
            // A background round every 15 s: a hub that is briefly unreachable must not fill the
            // log at warn level. `sync` (a login) still warns.
            debug!(error = %format!("{e:#}"), "e2ee: the key directory did not answer");
            return None;
        }
    };
    e2ee.set_status(status.enabled, status.has_share, status.epoch);
    if let Ok(Some(keys)) = hub.e2ee_keys().await {
        for k in keys.users {
            if k.user_id != me {
                e2ee.learn_peer_code(k.user_id, &k.key);
            }
        }
    }
    reconcile_share(hub, e2ee, &status).await;
    let info = e2ee.info();
    debug!(enabled = status.enabled, key = info.has_key, peers = info.peers.len(), "e2ee: directory refreshed");
    Some(info)
}

/// One background round: [`refresh`], turning encryption on when the server has none and this
/// session may (an administrator's, `can_admin`), and handing the hub key to the members who
/// published theirs after the last distribution. Every installation that holds the key runs the
/// last part, so the key reaches a new member as soon as any key holder is online; the hub refuses
/// it for a member without the key. A failed round keeps whatever state the installation has.
pub async fn refresh_round(hub: &HubClient, e2ee: &E2ee, can_admin: bool) -> Option<E2eeInfo> {
    let mut info = refresh(hub, e2ee).await?;
    if info.supported && !info.enabled && can_admin {
        match enable(hub, e2ee).await {
            Ok(turned_on) => {
                info!("end-to-end encryption turned on automatically");
                info = turned_on;
            }
            // Another administrator won the race, or the hub refused: the next round retries.
            Err(e) => debug!(error = %e, "e2ee: could not turn encryption on"),
        }
    }
    if info.enabled && info.has_key {
        match hub.e2ee_pending().await {
            Ok(Some(pending)) if !pending.users.is_empty() => {
                if let Some(key) = e2ee.hub_key() {
                    let key_id = crypto::key_id(&key);
                    let mut done = 0usize;
                    for member in &pending.users {
                        let Some(wrapped) = e2ee.wrap_with(&key, &member.key) else { continue };
                        match hub.e2ee_put_share(member.user_id, &wrapped, key_id).await {
                            Ok(_) => done += 1,
                            Err(e) => debug!(user = %member.user_id, error = %format!("{e:#}"), "e2ee: wrapping for a member failed"),
                        }
                    }
                    if done > 0 {
                        info!(members = done, "e2ee: key handed out automatically");
                    }
                }
            }
            Ok(_) => {}
            Err(e) => debug!(error = %format!("{e:#}"), "e2ee: the pending list did not answer"),
        }
    }
    Some(info)
}

fn status_is(e: &anyhow::Error, code: u16) -> bool {
    e.downcast_ref::<HttpStatusError>().is_some_and(|s| s.status == code)
}

/// Turn encryption on: a brand-new hub key, wrapped for the caller, registered on the hub. The
/// caller must be an administrator (the hub enforces it).
pub async fn enable(hub: &HubClient, e2ee: &E2ee) -> Result<E2eeInfo, String> {
    if e2ee.is_enabled() {
        return Ok(sync(hub, e2ee).await);
    }
    let key = e2ee.new_hub_key();
    let wrapped = e2ee.wrap_with(&key, &e2ee.public_code()).ok_or_else(|| "Não foi possível proteger a chave nova.".to_string())?;
    match hub.e2ee_enable(&wrapped, crypto::key_id(&key)).await {
        Ok(Some(status)) => {
            // The hub reports the new generation; adopting it before installing the key keeps a
            // stale copy (a reset hub) from being taken for the current one.
            e2ee.set_status(status.enabled, status.has_share, status.epoch);
            e2ee.set_hub_key(key);
            e2ee.record_epoch();
            info!("end-to-end encryption turned on for this server");
            // Everybody who published a key before the button was pressed gets it now, not on
            // the next background round.
            let _ = share_pending(hub, e2ee).await;
            Ok(sync(hub, e2ee).await)
        }
        // The hub already had a key (another admin turned it on): adopt it.
        Ok(None) => Err("Este servidor não tem criptografia de ponta a ponta (versão antiga do hub).".into()),
        Err(e) if status_is(&e, 409) => Ok(sync(hub, e2ee).await),
        Err(e) if status_is(&e, 403) => Err("Só o dono ou um administrador pode ligar a criptografia.".into()),
        Err(e) => Err(format!("Não foi possível ligar a criptografia: {}", vox_log::scrub_ips(&format!("{e:#}")))),
    }
}

/// Wrap the hub key for every member who published a key and has no wrap yet. Returns how many
/// members received it.
pub async fn share_pending(hub: &HubClient, e2ee: &E2ee) -> Result<(E2eeInfo, usize), String> {
    let Some(key) = e2ee.hub_key() else {
        return Err("Este computador ainda não tem a chave do servidor. Ela chega sozinha quando alguém que já a tem abrir o app.".into());
    };
    let pending = match hub.e2ee_pending().await {
        Ok(Some(p)) => p,
        Ok(None) => return Err("Este servidor é de uma versão antiga, sem a lista de quem falta receber a chave.".into()),
        Err(e) if status_is(&e, 403) => return Err("O servidor ainda não aceita a distribuição por este membro: atualize o servidor ou peça a um administrador.".into()),
        Err(e) => return Err(format!("Não foi possível listar quem falta: {}", vox_log::scrub_ips(&format!("{e:#}")))),
    };
    let mut done = 0;
    let key_id = crypto::key_id(&key);
    for member in &pending.users {
        let Some(wrapped) = e2ee.wrap_with(&key, &member.key) else { continue };
        match hub.e2ee_put_share(member.user_id, &wrapped, key_id).await {
            Ok(_) => done += 1,
            Err(e) => warn!(user = %member.user_id, error = %format!("{e:#}"), "e2ee: wrapping for a member failed"),
        }
    }
    info!(members = done, "e2ee: hub key handed out");
    Ok((sync(hub, e2ee).await, done))
}

/// Start a new hub key generation. Built for the case the design has to cover: somebody left the
/// server, or the key may have leaked. The hub drops every wrap of the old key, so only the
/// members who are here now receive the new one; messages sealed before the change still open
/// with the old key kept on each computer.
pub async fn rotate(hub: &HubClient, e2ee: &E2ee) -> Result<E2eeInfo, String> {
    if !e2ee.is_enabled() {
        return Err("A criptografia ainda não está ligada neste servidor.".into());
    }
    let key = e2ee.new_hub_key();
    let key_id = crypto::key_id(&key);
    let wrapped = e2ee.wrap_with(&key, &e2ee.public_code()).ok_or_else(|| "Não foi possível proteger a chave nova.".to_string())?;
    match hub.e2ee_rotate(&wrapped, key_id).await {
        Ok(Some(status)) => {
            // `set_status` sees the new generation and moves the old key to the local history, so
            // the messages sealed with it keep opening; then the new one is installed.
            e2ee.set_status(status.enabled, status.has_share, status.epoch);
            e2ee.set_hub_key(key);
            e2ee.record_epoch();
            info!("the server key was rotated");
            let _ = share_pending(hub, e2ee).await;
            Ok(sync(hub, e2ee).await)
        }
        Ok(None) => Err("Este servidor não tem criptografia de ponta a ponta (versão antiga do hub).".into()),
        Err(e) if status_is(&e, 401) || status_is(&e, 403) => Err("Só o dono ou um administrador pode trocar a chave do servidor.".into()),
        Err(e) if status_is(&e, 409) => Err("A criptografia não está ligada neste servidor.".into()),
        Err(e) => Err(format!("Não foi possível trocar a chave: {}", vox_log::scrub_ips(&format!("{e:#}")))),
    }
}

/// Install a `kc1s.` code the owner handed out of band.
pub async fn import(hub: &HubClient, e2ee: &E2ee, code: &str) -> Result<E2eeInfo, String> {
    let Some(key) = vox_client_core::crypto::parse_server_code(code) else {
        return Err("Código inválido. Ele começa com kc1s. e vem do dono do servidor.".into());
    };
    e2ee.set_hub_key(key);
    // The person typed this key: a wrap already on the hub (an older hand-out) must not replace
    // it on the same round. The generation reported by the hub is recorded after the sync, so a
    // later reset is still noticed.
    e2ee.mark_explicit_key();
    let info = sync(hub, e2ee).await;
    if e2ee.has_key() {
        e2ee.record_epoch();
    }
    Ok(info)
}

/// Drop the local key and the wrap on the hub (this computer stops reading sealed messages).
pub async fn forget(hub: &HubClient, e2ee: &E2ee) -> Result<E2eeInfo, String> {
    // The local removal comes first: it also writes the "don't take it back" mark. If the hub
    // request then fails, the computer still stops using the key (which is what the person asked
    // for) and the next round will not fetch it again.
    e2ee.forget_local_key();
    if let Err(e) = hub.e2ee_forget_share().await {
        warn!(error = %format!("{e:#}"), "e2ee: the hub did not confirm the removal");
    }
    Ok(e2ee.info())
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A key as a `kc1s.`-style code body (base64url, no padding).
fn encode_key(key: &[u8; 32]) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    URL_SAFE_NO_PAD.encode(key)
}

/// A stored key: DPAPI-encrypted hex, or the plain hex of a system without a secret store.
fn open_stored(stored: &str) -> Option<[u8; 32]> {
    crate::settings::unprotect(stored).and_then(|hex| decode_secret(&hex)).or_else(|| decode_secret(stored))
}

/// Keep an old hub key for opening the messages sealed before a rotation (newest first, capped).
fn keep_old_key(list: &mut Vec<[u8; 32]>, key: [u8; 32]) {
    list.retain(|k| *k != key);
    list.insert(0, key);
    list.truncate(8);
}

/// The same, on the file side (the protected form).
fn archive_key(old: &mut BTreeMap<String, Vec<String>>, server: &str, stored: String) {
    let list = old.entry(server.to_string()).or_default();
    if !list.contains(&stored) {
        list.insert(0, stored);
        list.truncate(8);
    }
}

fn decode_secret(hex: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

/// A public key as the hub sends it (base64url, 32 bytes).
fn decode_key(code: &str) -> Option<[u8; 32]> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let bytes = URL_SAFE_NO_PAD.decode(code.trim()).ok()?;
    bytes.try_into().ok()
}

/// The `keys.json` path for the current settings folder.
pub fn keys_path(dir: Option<&Path>) -> Option<PathBuf> {
    dir.map(|d| d.join("keys.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kuma-e2ee-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_installation_stores_the_identity_protected_and_reloads_it() {
        let dir = temp_dir("ident");
        let path = keys_path(Some(&dir)).unwrap();
        let a = E2ee::load(Some(path.clone()));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&encode_hex(&a.secret)), "the private key is not in clear");
        let b = E2ee::load(Some(path));
        assert_eq!(a.public, b.public, "the identity survives a restart");
        assert!(text.contains("\"version\": 1"));
    }

    #[test]
    fn the_hub_key_wrap_is_only_openable_by_its_recipient() {
        let alice = E2ee::load(keys_path(Some(&temp_dir("alice"))));
        let bob = E2ee::load(keys_path(Some(&temp_dir("bob"))));
        let eve = E2ee::load(keys_path(Some(&temp_dir("eve"))));
        let key = alice.new_hub_key();
        alice.set_hub_key(key);
        let wrap = alice.wrap_for(&bob.public_code()).unwrap();
        assert_eq!(bob.unwrap_from(&alice.public_code(), &wrap), Some(key));
        assert_eq!(eve.unwrap_from(&alice.public_code(), &wrap), None, "a third party cannot open it");
    }

    #[test]
    fn a_sealed_channel_message_round_trips_and_an_unknown_key_shows_the_lock() {
        let dir = temp_dir("chan");
        let e = E2ee::load(keys_path(Some(&dir)));
        e.begin_session("srv", UserId(1));
        e.set_supported(true);
        e.set_status(true, true, 0);
        let key = e.new_hub_key();
        e.set_hub_key(key);
        let sealed = e.seal_channel(ChannelId(4), "oi, turma").unwrap();
        assert!(crypto::is_sealed(&sealed));
        assert_eq!(e.open_channel(ChannelId(4), UserId(1), &sealed, 0, 0), "oi, turma");
        assert_eq!(e.open_channel(ChannelId(5), UserId(1), &sealed, 0, 0), LOCKED_TEXT);
        // Another installation has no key.
        let other = E2ee::load(keys_path(Some(&temp_dir("other"))));
        assert_eq!(other.open_channel(ChannelId(4), UserId(1), &sealed, 0, 0), LOCKED_TEXT);
    }

    #[test]
    fn a_sealed_image_caption_keeps_the_marker_the_ui_strips() {
        let e = E2ee::load(keys_path(Some(&temp_dir("img"))));
        e.begin_session("srv", UserId(1));
        e.set_supported(true);
        e.set_status(true, true, 0);
        e.set_hub_key(e.new_hub_key());
        // The hub stores the sealed envelope with the marker appended; the app seals only the
        // caption.
        let sealed = e.seal_channel(ChannelId(4), "olha isso").unwrap();
        let stored = vox_proto::with_attachment_marker(&sealed, 2);
        let shown = e.open_channel(ChannelId(4), UserId(1), &stored, 2, 0);
        assert_eq!(vox_proto::strip_attachment_marker(&shown, 2), "olha isso");
        // A picture and a clip: both marker lines sit after the envelope and both come back.
        let stored = vox_proto::with_markers(&sealed, 1, 2);
        let shown = e.open_channel(ChannelId(4), UserId(1), &stored, 1, 2);
        assert_eq!(vox_proto::strip_markers(&shown, 1, 2), "olha isso");
        assert_eq!(shown, format!("olha isso\n[imagem]\n[2 clipes]"));
        // A clip only.
        let stored = vox_proto::with_markers(&sealed, 0, 1);
        assert_eq!(vox_proto::strip_markers(&e.open_channel(ChannelId(4), UserId(1), &stored, 0, 1), 0, 1), "olha isso");
    }

    #[test]
    fn a_direct_message_needs_the_peer_key_and_stays_between_the_two() {
        let alice = E2ee::load(keys_path(Some(&temp_dir("dm-a"))));
        let bob = E2ee::load(keys_path(Some(&temp_dir("dm-b"))));
        alice.begin_session("srv", UserId(1));
        bob.begin_session("srv", UserId(2));
        assert!(!alice.can_seal_dm(UserId(2)));
        alice.learn_peer_code(UserId(2), &bob.public_code());
        bob.learn_peer_code(UserId(1), &alice.public_code());
        let sealed = alice.seal_dm(DmId(9), UserId(2), "só nós").unwrap();
        assert_eq!(bob.open_dm(DmId(9), UserId(1), &sealed, 0, 0), "só nós");
        assert_eq!(alice.open_dm(DmId(9), UserId(1), &sealed, 0, 0), LOCKED_TEXT, "my own line needs the conversation's other side");
        alice.set_dm_peer(DmId(9), UserId(2));
        bob.set_dm_peer(DmId(9), UserId(1));
        assert_eq!(alice.open_dm(DmId(9), UserId(1), &sealed, 0, 0), "só nós", "my own line opens with the conversation's key");
    }

    #[test]
    fn the_media_key_differs_from_the_text_key() {
        let e = E2ee::load(keys_path(Some(&temp_dir("media"))));
        e.begin_session("srv", UserId(1));
        e.set_status(true, true, 0);
        let key = e.new_hub_key();
        e.set_hub_key(key);
        assert_eq!(e.channel_media_key(), Some(crypto::media_key(&key)));
        assert_ne!(e.channel_media_key().unwrap(), key);
    }

    #[test]
    fn a_sealed_image_round_trips_and_a_rotation_keeps_the_old_one_opening() {
        let e = E2ee::load(keys_path(Some(&temp_dir("image-seal"))));
        e.begin_session("srv", UserId(1));
        e.set_supported(true);
        assert!(e.seal_image(b"foto", Some(b"mini")).unwrap().is_none(), "encryption off: plain");
        e.set_status(true, true, 0);
        assert!(e.seal_image(b"foto", None).is_err(), "on with no key: refused, never plain");
        let old = e.new_hub_key();
        e.set_hub_key(old);
        let sealed = e.seal_image(b"foto", Some(b"mini")).unwrap().unwrap();
        let nonce = crypto::parse_attachment_nonce(&sealed.nonce).unwrap();
        assert_eq!(sealed.key_id, crypto::key_id(&old));
        assert_ne!(&sealed.main[..], b"foto", "the bytes on the hub are ciphertext");
        assert_eq!(e.open_image(sealed.key_id, &nonce, b"main", &sealed.main).as_deref(), Some(&b"foto"[..]));
        assert_eq!(e.open_image(sealed.key_id, &nonce, b"thumb", sealed.thumb.as_deref().unwrap()).as_deref(), Some(&b"mini"[..]));
        // A rotation: new pictures use the new key; the old ones still open here.
        let new = e.new_hub_key();
        e.set_hub_key(new);
        let fresh = e.seal_image(b"nova", None).unwrap().unwrap();
        assert_ne!(fresh.key_id, sealed.key_id);
        assert_eq!(e.open_image(sealed.key_id, &nonce, b"main", &sealed.main).as_deref(), Some(&b"foto"[..]));
        assert_eq!(e.open_image(fresh.key_id, &crypto::parse_attachment_nonce(&fresh.nonce).unwrap(), b"main", &fresh.main).as_deref(), Some(&b"nova"[..]));
        // Another installation cannot open what it does not hold the key for.
        let other = E2ee::load(keys_path(Some(&temp_dir("image-other"))));
        assert_eq!(other.open_image(sealed.key_id, &nonce, b"main", &sealed.main), None);
    }

    #[test]
    fn a_sealed_stream_preview_rides_on_the_hub_key_and_binds_room_and_streamer() {
        let e = E2ee::load(keys_path(Some(&temp_dir("preview-seal"))));
        e.begin_session("srv", UserId(1));
        e.set_supported(true);
        assert!(e.seal_stream_preview(ChannelId(4), UserId(1), b"jpeg").unwrap().is_none(), "encryption off: plain");
        e.set_status(true, true, 0);
        assert!(e.seal_stream_preview(ChannelId(4), UserId(1), b"jpeg").is_err(), "on with no key: refused, never plain");
        let old = e.new_hub_key();
        e.set_hub_key(old);
        let sealed = e.seal_stream_preview(ChannelId(4), UserId(1), b"jpeg").unwrap().unwrap();
        assert!(crypto::is_sealed(&sealed));
        assert_ne!(sealed, "jpeg", "the bytes on the hub are an envelope");
        assert_eq!(e.open_stream_preview(ChannelId(4), UserId(1), &sealed).as_deref(), Some(&b"jpeg"[..]));
        // Another room or another streamer: the AAD does not match.
        assert_eq!(e.open_stream_preview(ChannelId(5), UserId(1), &sealed), None);
        assert_eq!(e.open_stream_preview(ChannelId(4), UserId(2), &sealed), None);
        // A rotation: new pictures use the new key; the old ones still open here.
        let new = e.new_hub_key();
        e.set_hub_key(new);
        let fresh = e.seal_stream_preview(ChannelId(4), UserId(1), b"novo").unwrap().unwrap();
        assert_ne!(fresh, sealed);
        assert_eq!(e.open_stream_preview(ChannelId(4), UserId(1), &sealed).as_deref(), Some(&b"jpeg"[..]));
        assert_eq!(e.open_stream_preview(ChannelId(4), UserId(1), &fresh).as_deref(), Some(&b"novo"[..]));
        // Another installation without the key cannot open it.
        let other = E2ee::load(keys_path(Some(&temp_dir("preview-other"))));
        other.begin_session("srv", UserId(1));
        other.set_status(true, true, 0);
        assert_eq!(other.open_stream_preview(ChannelId(4), UserId(1), &sealed), None);
    }

    #[test]
    fn a_message_over_the_sealed_limit_is_refused_instead_of_being_truncated() {
        let e = E2ee::load(keys_path(Some(&temp_dir("too-long"))));
        e.begin_session("srv", UserId(1));
        e.set_status(true, true, 0);
        e.set_hub_key(e.new_hub_key());
        let long = "a".repeat(crypto::SEALED_PLAINTEXT_MAX + 1);
        assert!(e.seal_channel(ChannelId(4), &long).is_err());
    }

    /// The live asymmetry of v1.9.0: the installation that logs in first publishes its key and
    /// pulls the directory of that moment; the second one logs in later and finds the first key,
    /// but the first never learns the second's until a relogin. The periodic round closes it,
    /// turns the server key on (an administrator) and hands it to whoever published a key.
    #[test]
    fn a_key_published_after_login_reaches_an_open_session_without_a_relogin() {
        use voxhub_server::{Options, start};

        let hub_dir = temp_dir("live-refresh-hub");
        let dir_a = temp_dir("live-refresh-a");
        let dir_b = temp_dir("live-refresh-b");
        let dir_c = temp_dir("live-refresh-c");
        std::fs::write(
            hub_dir.join("config.toml"),
            "server_name = \"testsrv\"\nserver_password = \"hunter2\"\nowner = \"Dono\"\n\
             [livekit]\napi_key = \"APItest0000\"\napi_secret = \"0123456789abcdef0123456789abcdef0123456789abcdef\"\nsignal_port = 1\n",
        )
        .unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let server = start(Options {
                data_dir: hub_dir.clone(),
                no_livekit: true,
                livekit_bin: "unused".into(),
                bind_override: Some("127.0.0.1:0".into()),
            })
            .await
            .unwrap();
            let base = format!("http://127.0.0.1:{}/", server.addr.port());
            let hub_a = HubClient::new(&base).unwrap();
            let hub_b = HubClient::new(&base).unwrap();
            let login_a = hub_a.login("Dono", "hunter2").await.unwrap();
            let login_b = hub_b.login("Beto", "hunter2").await.unwrap();

            let a = E2ee::load(keys_path(Some(&dir_a)));
            let b = E2ee::load(keys_path(Some(&dir_b)));
            a.begin_session("srv", login_a.user.id);
            b.begin_session("srv", login_b.user.id);

            // A role above Membro only has its powers once the personal password is set: the hub
            // checks permissions against Membro until then. The owner sets it from the server PC
            // (this test connects from 127.0.0.1), exactly like the app's first-password flow.
            hub_a
                .set_password(&vox_proto::SetPasswordRequest {
                    current: None,
                    new: Some("dono-123".into()),
                    remember_device: false,
                    owner_code: None,
                })
                .await
                .unwrap();

            // A is the first one in: it publishes its key, but nothing is on yet.
            let info = sync(&hub_a, &a).await;
            assert!(info.supported && !info.enabled);

            // B arrives later and publishes its key too; A has never seen it.
            let info = sync(&hub_b, &b).await;
            assert!(info.supported && !info.enabled);
            assert!(b.peer_key(login_a.user.id).is_some());
            assert!(a.peer_key(login_b.user.id).is_none(), "A logged in before B published a key");

            // A member cannot turn it on: the round just keeps the server as it is.
            let info = refresh_round(&hub_b, &b, false).await.expect("the directory answered");
            assert!(!info.enabled, "only an administrator's app activates the server key");

            // One round on the administrator's side: it learns B's key, turns encryption on by
            // itself and wraps the new key for B, all without a button.
            let info = refresh_round(&hub_a, &a, true).await.expect("the directory answered");
            assert!(info.enabled && info.has_key, "the administrator's app activated encryption");
            assert!(info.peers.contains(&login_b.user.id), "the periodic round learned B's key");
            assert!(a.peer_key(login_b.user.id).is_some());

            // B pulls its wrap on the same round and now reads what A seals.
            let info = refresh(&hub_b, &b).await.expect("the directory answered");
            assert!(info.enabled && info.has_key, "a key holder handed the hub key out automatically");
            let sealed = a.seal_dm(DmId(7), login_b.user.id, "segredo").unwrap();
            assert_eq!(b.open_dm(DmId(7), login_a.user.id, &sealed, 0, 0), "segredo");
            let sealed = a.seal_channel(ChannelId(3), "canal").unwrap();
            assert_eq!(b.open_channel(ChannelId(3), login_a.user.id, &sealed, 0, 0), "canal");

            // A member who holds the key (not an administrator) hands it to somebody who arrives
            // later: the key spreads with whoever is online, no role and no button needed.
            let hub_c = HubClient::new(&base).unwrap();
            let login_c = hub_c.login("Carla", "hunter2").await.unwrap();
            let c = E2ee::load(keys_path(Some(&dir_c)));
            c.begin_session("srv", login_c.user.id);
            let info = sync(&hub_c, &c).await;
            assert!(info.enabled && !info.has_key);
            let info = refresh_round(&hub_b, &b, false).await.expect("the directory answered");
            assert!(info.peers.contains(&login_c.user.id));
            let info = refresh(&hub_c, &c).await.expect("the directory answered");
            assert!(info.has_key, "a plain member handed the hub key out");
            let sealed = c.seal_dm(DmId(8), login_b.user.id, "oi").unwrap();
            assert_eq!(b.open_dm(DmId(8), login_c.user.id, &sealed, 0, 0), "oi");

            server.shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&hub_dir);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        let _ = std::fs::remove_dir_all(&dir_c);
    }

    /// "Remover a chave" must survive the automatic hand-out: with a wrap on the hub (another
    /// holder re-creates it right away) and the periodic round running, a plain removal would put
    /// the key back on the same computer within seconds.
    #[test]
    fn a_removed_key_is_not_taken_back_by_the_next_round() {
        let dir = temp_dir("forget-mark");
        let path = keys_path(Some(&dir));
        let e = E2ee::load(path.clone());
        e.begin_session("srv", UserId(1));
        e.set_hub_key([7u8; 32]);
        assert!(!e.forgotten());

        e.forget_local_key();
        assert!(e.forgotten() && !e.has_key(), "the removal is remembered");

        // A fresh process on the same files keeps the mark (and starts without the key).
        let again = E2ee::load(path);
        again.begin_session("srv", UserId(1));
        assert!(again.forgotten() && !again.has_key());

        // Installing a key on purpose (a code, "Ligar") clears it.
        again.set_hub_key([7u8; 32]);
        assert!(!again.forgotten() && again.has_key());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The hub's database was reset: a new key was made, and the copy this installation kept is
    /// dead. The generation reported by the hub makes that visible without any guesswork; the
    /// stale key is dropped (not marked as removed) so the next round installs the new one.
    #[test]
    fn a_key_from_before_a_hub_reset_is_dropped_and_replaced() {
        let dir = temp_dir("epoch");
        let path = keys_path(Some(&dir));
        let e = E2ee::load(path.clone());
        e.begin_session("srv", UserId(1));
        e.set_status(true, true, 11);
        let key = e.new_hub_key();
        e.set_hub_key(key);
        e.record_epoch();

        // Same generation: the local key stays and needs no verification.
        e.set_status(true, true, 11);
        assert_eq!(e.hub_key(), Some(key));

        // A reset hub is on generation 12: the old key could seal nothing anybody reads.
        e.set_status(true, true, 12);
        assert!(!e.has_key(), "a key of an older generation is dropped");
        assert!(!e.forgotten(), "dropping a dead key is not a removal");

        // The fresh wrap arrives: installed and tagged with the generation it belongs to.
        let new = e.new_hub_key();
        e.set_hub_key(new);
        e.record_epoch();

        // A restart keeps the new key.
        let again = E2ee::load(path);
        again.begin_session("srv", UserId(1));
        assert_eq!(again.hub_key(), Some(new));
        again.set_status(true, true, 13);
        assert!(!again.has_key(), "the next reset is noticed across restarts");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A public key is pinned the first time it is seen: a hub (or a stolen session) that hands a
    /// different key for the same person afterwards cannot make this side seal to it. A reinstalled
    /// app is the usual legitimate case, and the person can accept the change.
    #[test]
    fn a_changed_public_key_is_refused_until_the_person_accepts_it() {
        let dir = temp_dir("pin");
        let path = keys_path(Some(&dir));
        let e = E2ee::load(path.clone());
        e.begin_session("srv", UserId(1));
        let first = [1u8; 32];
        assert!(e.learn_peer_code(UserId(9), &encode_key(&first)));
        assert_eq!(e.peer_key(UserId(9)), Some(first));
        assert!(e.info().key_conflicts.is_empty());

        // A different key for somebody already known is not installed.
        let second = [2u8; 32];
        assert!(!e.learn_peer_code(UserId(9), &encode_key(&second)));
        assert_eq!(e.peer_key(UserId(9)), Some(first), "the pinned key stays in force");
        assert_eq!(e.info().key_conflicts, vec![UserId(9)]);

        // The pin survives a restart (the conflict, being a session note, does not).
        let again = E2ee::load(path.clone());
        again.begin_session("srv", UserId(1));
        assert_eq!(again.peer_key(UserId(9)), Some(first));
        assert!(!again.learn_peer_code(UserId(9), &encode_key(&second)));
        assert_eq!(again.peer_key(UserId(9)), Some(first));

        // Accepting (a reinstalled app) installs it and makes it the new pin.
        again.accept_peer_keys();
        assert_eq!(again.peer_key(UserId(9)), Some(second));
        assert!(again.info().key_conflicts.is_empty());
        let third = E2ee::load(path);
        third.begin_session("srv", UserId(1));
        assert_eq!(third.peer_key(UserId(9)), Some(second), "the accepted key is the new pin");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Trocar a chave": the current key moves to a local history, so the messages sealed before
    /// the change still open — on this run and after a restart — while the new key seals the next.
    #[test]
    fn messages_sealed_before_a_rotation_still_open() {
        let dir = temp_dir("rotation");
        let path = keys_path(Some(&dir));
        let e = E2ee::load(path.clone());
        e.begin_session("srv", UserId(1));
        e.set_status(true, true, 21);
        let old = e.new_hub_key();
        e.set_hub_key(old);
        e.record_epoch();
        let before = e.seal_channel(ChannelId(4), "antes da troca").unwrap();

        // The hub reports the new generation; the next wrap installs the new key.
        e.set_status(true, true, 22);
        assert!(!e.has_key(), "the old generation is no longer current");
        let new = e.new_hub_key();
        e.set_hub_key(new);
        e.record_epoch();
        let after = e.seal_channel(ChannelId(4), "depois da troca").unwrap();

        assert_eq!(e.open_channel(ChannelId(4), UserId(1), &before, 0, 0), "antes da troca");
        assert_eq!(e.open_channel(ChannelId(4), UserId(1), &after, 0, 0), "depois da troca");

        // The history survives a restart, with the current key still in force.
        let again = E2ee::load(path);
        again.begin_session("srv", UserId(1));
        assert_eq!(again.hub_key(), Some(new));
        assert_eq!(again.open_channel(ChannelId(4), UserId(1), &before, 0, 0), "antes da troca");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `kc1s.` code is the person's explicit choice: the automatic hand-out must not replace it
    /// on the same round just because the hub still has an older wrap for this account.
    #[test]
    fn a_typed_code_is_not_overwritten_by_the_automatic_wrap() {
        let dir = temp_dir("explicit-code");
        let path = keys_path(Some(&dir));
        let e = E2ee::load(path);
        e.begin_session("srv", UserId(1));
        e.set_status(true, true, 5);

        e.set_hub_key(e.new_hub_key());
        assert!(e.epoch_unrecorded(), "a key installed without a generation is checked against the hub");

        e.mark_explicit_key();
        assert!(!e.epoch_unrecorded(), "a typed code is not replaced by the hub's stored wrap");

        // Recording the generation keeps the explicit key safe across restarts.
        e.record_epoch();
        let again = E2ee::load(keys_path(Some(&dir)));
        again.begin_session("srv", UserId(1));
        assert!(!again.epoch_unrecorded());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
