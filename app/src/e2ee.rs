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

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};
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
}

struct Inner {
    /// The server we are logged in to (`None` while logged out).
    server: Option<String>,
    /// Our user id on that server.
    me: Option<UserId>,
    supported: bool,
    enabled: bool,
    /// The hub key, when this installation holds it.
    hub_key: Option<[u8; 32]>,
    /// Public keys of the people we talk to in DMs.
    peers: HashMap<UserId, [u8; 32]>,
    /// Which person is on the other side of each open conversation.
    dm_peers: HashMap<DmId, UserId>,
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
                hub_key: None,
                peers: HashMap::new(),
                dm_peers: HashMap::new(),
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
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine as _;
        URL_SAFE_NO_PAD.encode(self.public)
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
        let local = {
            let file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            file.hubs.get(server).and_then(|protected| crate::settings::unprotect(protected)).and_then(|hex| decode_secret(&hex))
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *inner = Inner {
            server: Some(server.to_string()),
            me: Some(me),
            supported: false,
            enabled: false,
            hub_key: local,
            peers: HashMap::new(),
            dm_peers: HashMap::new(),
        };
    }

    pub fn end_session(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *inner = Inner {
            server: None,
            me: None,
            supported: false,
            enabled: false,
            hub_key: None,
            peers: HashMap::new(),
            dm_peers: HashMap::new(),
        };
    }

    pub fn me(&self) -> Option<UserId> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).me
    }

    /// The hub answered the key directory endpoints.
    pub fn set_supported(&self, supported: bool) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).supported = supported;
    }

    /// What the hub says about encryption, keeping the key we already hold.
    pub fn set_status(&self, enabled: bool, has_share: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.supported = true;
        inner.enabled = enabled;
        // A wrap exists on the hub but we opened none: do not pretend we can read.
        if enabled && !has_share && inner.hub_key.is_none() {
            inner.hub_key = None;
        }
    }

    pub fn info(&self) -> E2eeInfo {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers: Vec<UserId> = inner.peers.keys().copied().collect();
        peers.sort_unstable_by_key(|u| u.0);
        E2eeInfo {
            supported: inner.supported,
            enabled: inner.enabled,
            has_key: inner.hub_key.is_some(),
            dms: inner.supported,
            peers,
        }
    }

    pub fn has_key(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).hub_key.is_some()
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).enabled
    }

    /// The hub key, when this installation holds it.
    pub fn hub_key(&self) -> Option<[u8; 32]> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).hub_key
    }

    /// Install the hub key for this session and remember it locally for this server.
    pub fn set_hub_key(&self, key: [u8; 32]) {
        let server = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.hub_key = Some(key);
            inner.server.clone()
        };
        let Some(server) = server else { return };
        let stored = match crate::settings::protect(&encode_hex(&key)) {
            Some(protected) => Some(protected),
            None => Some(encode_hex(&key)),
        };
        if let Some(stored) = stored {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            if file.hubs.get(&server) != Some(&stored) {
                file.hubs.insert(server, stored);
                drop(file);
                self.save();
            }
        }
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

    /// Drop the local copy of the hub key for this server (the wrap on the hub is untouched: a
    /// sync brings it back when the same identity is still there).
    pub fn forget_local_key(&self) {
        let server = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.hub_key = None;
            inner.server.clone()
        };
        let Some(server) = server else { return };
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if file.hubs.remove(&server).is_some() {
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

    pub fn learn_peer_code(&self, user: UserId, code: &str) -> bool {
        match decode_key(code) {
            Some(key) => {
                self.set_peer_key(user, key);
                true
            }
            None => false,
        }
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

    /// Decrypt one channel message (an unsealed line passes through).
    pub fn open_channel(&self, channel: ChannelId, author: UserId, content: &str, images: usize) -> String {
        if !crypto::is_sealed(content) {
            return content.to_string();
        }
        let Some(key) = self.hub_key() else { return LOCKED_TEXT.into() };
        let body = match images {
            0 => content,
            n => match content.strip_suffix(&vox_proto::attachment_marker(n)) {
                Some(rest) => rest.trim_end_matches('\n'),
                None => content,
            },
        };
        match crypto::open(&key, &crypto::channel_aad(channel.0, author.0), body) {
            Some(text) if images == 0 => text,
            Some(text) => vox_proto::with_attachment_marker(&text, images),
            None => LOCKED_TEXT.into(),
        }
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

    pub fn open_dm(&self, dm: DmId, author: UserId, content: &str, images: usize) -> String {
        if !crypto::is_sealed(content) {
            return content.to_string();
        }
        let Some(key) = self.dm_counterpart(dm, author).and_then(|peer| self.dm_key_with(peer)) else {
            return LOCKED_TEXT.into();
        };
        let body = match images {
            0 => content,
            n => match content.strip_suffix(&vox_proto::attachment_marker(n)) {
                Some(rest) => rest.trim_end_matches('\n'),
                None => content,
            },
        };
        match crypto::open(&key, &crypto::dm_aad(dm.0, author.0), body) {
            Some(text) if images == 0 => text,
            Some(text) => vox_proto::with_attachment_marker(&text, images),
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
    e2ee.set_status(status.enabled, status.has_share);
    if let Ok(Some(keys)) = hub.e2ee_keys().await {
        for k in keys.users {
            if k.user_id != me {
                e2ee.learn_peer_code(k.user_id, &k.key);
            }
        }
    }
    if status.enabled && status.has_share {
        match hub.e2ee_share().await {
            Ok(Some(share)) => match e2ee.unwrap_from(&share.by_key, &share.wrapped) {
                Some(key) => e2ee.set_hub_key(key),
                None => warn!(by = %share.by, "e2ee: the wrap on the hub did not open; asking for a new one"),
            },
            Ok(None) => {}
            Err(e) => warn!(error = %format!("{e:#}"), "e2ee: could not fetch my wrapped key"),
        }
    }
    info!(enabled = status.enabled, has_share = status.has_share, key = e2ee.has_key(), "e2ee: state synced");
    e2ee.info()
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
    match hub.e2ee_enable(&wrapped).await {
        Ok(Some(_)) => {
            e2ee.set_hub_key(key);
            info!("end-to-end encryption turned on for this server");
            Ok(sync(hub, e2ee).await)
        }
        // The hub already had a key (another admin turned it on): adopt it.
        Ok(None) => Err("Este servidor não tem criptografia de ponta a ponta (versão antiga do hub).".into()),
        Err(e) if status_is(&e, 409) => Ok(sync(hub, e2ee).await),
        Err(e) if status_is(&e, 403) => Err("Só o dono ou um administrador pode ligar a criptografia.".into()),
        Err(e) => Err(format!("Não foi possível ligar a criptografia: {e:#}")),
    }
}

/// Wrap the hub key for every member who published a key and has no wrap yet. Returns how many
/// members received it.
pub async fn share_pending(hub: &HubClient, e2ee: &E2ee) -> Result<(E2eeInfo, usize), String> {
    let Some(key) = e2ee.hub_key() else {
        return Err("Este computador ainda não tem a chave do servidor. Peça a um administrador.".into());
    };
    let pending = match hub.e2ee_pending().await {
        Ok(Some(p)) => p,
        Ok(None) => return Err("Só o dono ou um administrador pode distribuir a chave.".into()),
        Err(e) if status_is(&e, 403) => return Err("Só o dono ou um administrador pode distribuir a chave.".into()),
        Err(e) => return Err(format!("Não foi possível listar quem falta: {e:#}")),
    };
    let mut done = 0;
    for member in &pending.users {
        let Some(wrapped) = e2ee.wrap_with(&key, &member.key) else { continue };
        match hub.e2ee_put_share(member.user_id, &wrapped).await {
            Ok(_) => done += 1,
            Err(e) => warn!(user = %member.user_id, error = %format!("{e:#}"), "e2ee: wrapping for a member failed"),
        }
    }
    info!(members = done, "e2ee: hub key handed out");
    Ok((sync(hub, e2ee).await, done))
}

/// Install a `kc1s.` code the owner handed out of band.
pub async fn import(hub: &HubClient, e2ee: &E2ee, code: &str) -> Result<E2eeInfo, String> {
    let Some(key) = vox_client_core::crypto::parse_server_code(code) else {
        return Err("Código inválido. Ele começa com kc1s. e vem do dono do servidor.".into());
    };
    e2ee.set_hub_key(key);
    Ok(sync(hub, e2ee).await)
}

/// Drop the local key and the wrap on the hub (this computer stops reading sealed messages).
pub async fn forget(hub: &HubClient, e2ee: &E2ee) -> Result<E2eeInfo, String> {
    match hub.e2ee_forget_share().await {
        Ok(_) => {
            e2ee.forget_local_key();
            Ok(e2ee.info())
        }
        Err(e) => Err(format!("Não foi possível remover a chave deste computador: {e:#}")),
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
        e.set_status(true, true);
        let key = e.new_hub_key();
        e.set_hub_key(key);
        let sealed = e.seal_channel(ChannelId(4), "oi, turma").unwrap();
        assert!(crypto::is_sealed(&sealed));
        assert_eq!(e.open_channel(ChannelId(4), UserId(1), &sealed, 0), "oi, turma");
        assert_eq!(e.open_channel(ChannelId(5), UserId(1), &sealed, 0), LOCKED_TEXT);
        // Another installation has no key.
        let other = E2ee::load(keys_path(Some(&temp_dir("other"))));
        assert_eq!(other.open_channel(ChannelId(4), UserId(1), &sealed, 0), LOCKED_TEXT);
    }

    #[test]
    fn a_sealed_image_caption_keeps_the_marker_the_ui_strips() {
        let e = E2ee::load(keys_path(Some(&temp_dir("img"))));
        e.begin_session("srv", UserId(1));
        e.set_supported(true);
        e.set_status(true, true);
        e.set_hub_key(e.new_hub_key());
        // The hub stores the sealed envelope with the marker appended; the app seals only the
        // caption.
        let sealed = e.seal_channel(ChannelId(4), "olha isso").unwrap();
        let stored = vox_proto::with_attachment_marker(&sealed, 2);
        let shown = e.open_channel(ChannelId(4), UserId(1), &stored, 2);
        assert_eq!(vox_proto::strip_attachment_marker(&shown, 2), "olha isso");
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
        assert_eq!(bob.open_dm(DmId(9), UserId(1), &sealed, 0), "só nós");
        assert_eq!(alice.open_dm(DmId(9), UserId(1), &sealed, 0), LOCKED_TEXT, "my own line needs the conversation's other side");
        alice.set_dm_peer(DmId(9), UserId(2));
        bob.set_dm_peer(DmId(9), UserId(1));
        assert_eq!(alice.open_dm(DmId(9), UserId(1), &sealed, 0), "só nós", "my own line opens with the conversation's key");
    }

    #[test]
    fn the_media_key_differs_from_the_text_key() {
        let e = E2ee::load(keys_path(Some(&temp_dir("media"))));
        e.begin_session("srv", UserId(1));
        e.set_status(true, true);
        let key = e.new_hub_key();
        e.set_hub_key(key);
        assert_eq!(e.channel_media_key(), Some(crypto::media_key(&key)));
        assert_ne!(e.channel_media_key().unwrap(), key);
    }

    #[test]
    fn a_message_over_the_sealed_limit_is_refused_instead_of_being_truncated() {
        let e = E2ee::load(keys_path(Some(&temp_dir("too-long"))));
        e.begin_session("srv", UserId(1));
        e.set_status(true, true);
        e.set_hub_key(e.new_hub_key());
        let long = "a".repeat(crypto::SEALED_PLAINTEXT_MAX + 1);
        assert!(e.seal_channel(ChannelId(4), &long).is_err());
    }
}
