//! End-to-end encryption key exchange (v1.9).
//!
//! The hub never sees a message key or a message in clear. It only keeps the *public* half of
//! each installation's identity (so direct messages can be sealed to it) and, per member, the
//! hub key **wrapped** for that member's identity. A wrap is a sealed box only that member can
//! open; the hub stores and hands it out but cannot read it.
//!
//! Every key here is a base64url string (no padding). The sealing itself lives in
//! `vox-client-core::crypto`; this module is only the wire shape.
//!
//! - `GET  /api/e2ee` -> [`E2eeStatus`] (anybody logged in).
//! - `PUT  /api/e2ee/me` ([`E2eeKey`]) -> my public key (idempotent; a changed key replaces it).
//! - `GET  /api/e2ee/users/{id}` -> [`E2eeUserKey`] that person's public key (`404` if never seen).
//! - `GET  /api/e2ee/share` -> [`E2eeShare`] my wrapped hub key (`404` while there is none).
//! - `PUT  /api/e2ee/enable` ([`E2eeWrapped`]) -> turns encryption on for the hub and stores the
//!   caller's own wrap (the owner/admin starts it; `409` if already on).
//! - `PUT  /api/e2ee/share/{id}` ([`E2eeWrapped`]) -> wraps the hub key for another member. Only a
//!   caller who already holds a wrap may hand one out.
//! - `PUT  /api/e2ee/rotate` ([`E2eeWrapped`]) -> a new hub key generation (an administrator's
//!   call): every wrap is dropped and the caller's own wrap starts the new one.
//! - `GET  /api/e2ee/pending` -> [`E2eePending`] members with a public key but no wrap yet (the
//!   caller wraps for them; `403` without [`crate::perm::ADMINISTRATOR`]).
//! - `GET  /api/e2ee/keys` -> [`E2eeKeys`] every published public key (public data by definition:
//!   a client caches them so a direct message can be opened the moment it arrives).
//!
//! A hub that predates this answers `404` on all of them: the app then keeps encryption off and
//! says so in the UI.

use serde::{Deserialize, Serialize};

use crate::UserId;

/// `GET /api/e2ee`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeStatus {
    /// The hub key exists: messages in the server's channels are sealed.
    pub enabled: bool,
    /// My identity has a wrap: this installation can read (and write) the sealed messages.
    pub has_share: bool,
    /// Which key the hub is on: a random number drawn when encryption was turned on. A client
    /// that holds a key from an older generation (the hub's database was reset and a new key
    /// created) drops the stale copy and asks for the new wrap instead of sealing into the void.
    /// `0` on a hub older than this field: nothing to compare, the local key is kept.
    #[serde(default)]
    pub epoch: u64,
    /// The first 8 bytes of the SHA-256 of the hub key, as the member who created it reported it.
    /// The hub stores it but cannot verify it (it never sees the key); a client that opens a wrap
    /// checks that the key it got really is the one the hub advertises, so a member who holds the
    /// key cannot hand a *different* key to somebody and pass it off as the server's. `0` on an
    /// older hub or one whose key predates this field.
    #[serde(default)]
    pub key_id: u64,
}

/// `PUT /api/e2ee/me`: the public half of this installation's identity key.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct E2eeKey {
    pub key: String,
}

/// `GET /api/e2ee/users/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeUserKey {
    pub user_id: UserId,
    pub key: String,
}

/// `GET /api/e2ee/share`: the hub key wrapped for me, and whose identity wrapped it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeShare {
    pub by: UserId,
    /// The wrapper's public key, so the wrap can be opened without another round trip.
    pub by_key: String,
    pub wrapped: String,
}

/// `PUT /api/e2ee/enable`, `PUT /api/e2ee/share/{id}` and `PUT /api/e2ee/rotate`: one sealed copy
/// of the hub key.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct E2eeWrapped {
    pub wrapped: String,
    /// The fingerprint of the key inside `wrapped` (see [`E2eeStatus::key_id`]). The hub compares
    /// it with the one the creator registered, so a different key cannot be handed out under the
    /// server's name; the recipient checks it again after opening the wrap.
    #[serde(default)]
    pub key_id: u64,
}

/// `GET /api/e2ee/pending`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eePending {
    pub users: Vec<E2eeUserKey>,
}

/// `GET /api/e2ee/keys`: the public keys of everybody who published one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeKeys {
    pub users: Vec<E2eeUserKey>,
}

/// Prefix of a sealed message (`content` stored by the hub). The hub only needs to recognise it
/// to avoid quoting ciphertext and to know it must trust the sender's mention list.
pub const SEALED_PREFIX: &str = "kc1.";
/// Prefix of a hidden direct-message key announcement (a public key, shown to nobody).
pub const ANNOUNCE_PREFIX: &str = "kc1k.";
/// Prefix of the "server key" code the owner copies to the members.
pub const SERVER_CODE_PREFIX: &str = "kc1s.";
/// What a quote of a sealed message reads as (the hub cannot quote the text it cannot read).
pub const SEALED_EXCERPT: &str = "🔒 mensagem criptografada";

/// `true` when `content` is a sealed message.
pub fn is_sealed(content: &str) -> bool {
    content.trim_start().starts_with(SEALED_PREFIX)
}

/// `true` when `content` is a hidden key announcement.
pub fn is_announcement(content: &str) -> bool {
    content.trim_start().starts_with(ANNOUNCE_PREFIX)
}

/// Longest `key`/`by_key` accepted or produced: 32 bytes in base64url without padding is 43
/// characters; the slack keeps a future encoding readable instead of a hard `400`.
pub const E2EE_KEY_MAX_CHARS: usize = 64;
/// Longest `wrapped` accepted: a sealed 32-byte key is `kc1.` + 80 base64 characters. The slack
/// leaves room for a future envelope without a schema change.
pub const E2EE_WRAPPED_MAX_CHARS: usize = 256;

/// `true` when `key` looks like a base64url key of the expected size (no decoding here: the hub
/// stores what the client sealed; the client is the one that has to open it).
pub fn looks_like_key(key: &str) -> bool {
    let n = key.len();
    (40..=E2EE_KEY_MAX_CHARS).contains(&n) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `true` when `wrapped` looks like a sealed box.
pub fn looks_like_wrapped(wrapped: &str) -> bool {
    let n = wrapped.len();
    (16..=E2EE_WRAPPED_MAX_CHARS).contains(&n) && wrapped.bytes().all(|b| b.is_ascii_graphic())
}
