//! End-to-end encryption primitives (v1.9).
//!
//! The hub never sees a key: channel messages are sealed with a **server key** that the owner
//! generates in the app and hands to the members out of band (a `kc1s.` code), and direct
//! messages are sealed with a key derived from both people's **identity keys** (X25519), which
//! travel inside the conversation itself as a `kc1k.` announcement.
//!
//! Wire format of a sealed message (`content` stored by the hub):
//!
//! ```text
//! kc1. <base64url( version(1) | nonce(12) | ChaCha20-Poly1305 ciphertext+tag )>
//! ```
//!
//! The plaintext is never on the hub, in its database or in its logs. The associated data binds
//! the envelope to its context (`channel:<id>` / `dm:<id>` plus the author), so a ciphertext
//! copied into another conversation or re-attributed to another author fails to open.
//!
//! Limits: the hub caps `content` at 4000 characters, and base64 grows the payload by 4/3, so a
//! sealed message carries at most [`SEALED_PLAINTEXT_MAX`] bytes of UTF-8 text.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::aead;
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use x25519_dalek::{PublicKey, StaticSecret};

pub use vox_proto::{ANNOUNCE_PREFIX, SEALED_PREFIX, SERVER_CODE_PREFIX};

/// Largest UTF-8 payload that still fits the hub's 4000-character `content` after base64.
/// (4000 chars of base64 decode to 3000 bytes; minus version, nonce and the 16-byte tag.)
pub const SEALED_PLAINTEXT_MAX: usize = 2900;

const VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// A persistent X25519 identity: the private half never leaves this computer unprotected.
pub struct Identity {
    secret: StaticSecret,
    public: [u8; 32],
}

impl Identity {
    /// A fresh identity (32 random bytes from the OS).
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        SystemRandom::new().fill(&mut bytes).expect("OS randomness");
        Self::from_secret(bytes)
    }

    /// Restore an identity stored on disk.
    pub fn from_secret(bytes: [u8; 32]) -> Self {
        let secret = StaticSecret::from(bytes);
        let public = PublicKey::from(&secret).to_bytes();
        Self { secret, public }
    }

    pub fn secret(&self) -> [u8; 32] {
        self.secret.to_bytes()
    }

    pub fn public(&self) -> [u8; 32] {
        self.public
    }

    /// The public half as the `kc1k.` code that goes inside a DM.
    pub fn announcement(&self) -> String {
        format!("{ANNOUNCE_PREFIX}{}", URL_SAFE_NO_PAD.encode(self.public))
    }
}

/// `kc1k.<43 chars>` -> the peer's public key.
pub fn parse_announcement(content: &str) -> Option<[u8; 32]> {
    let rest = content.trim().strip_prefix(ANNOUNCE_PREFIX)?;
    let bytes = URL_SAFE_NO_PAD.decode(rest).ok()?;
    bytes.try_into().ok()
}

/// A 32-byte server key, as the code the owner copies to the members.
pub fn new_server_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    SystemRandom::new().fill(&mut key).expect("OS randomness");
    key
}

pub fn server_code(key: &[u8; 32]) -> String {
    format!("{SERVER_CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(key))
}

/// Accepts the code as shown (with spaces or line breaks around it).
pub fn parse_server_code(code: &str) -> Option<[u8; 32]> {
    let rest: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let rest = rest.strip_prefix(SERVER_CODE_PREFIX)?;
    let bytes = URL_SAFE_NO_PAD.decode(rest).ok()?;
    bytes.try_into().ok()
}

/// X25519 shared secret. `None` for a low-order public key (the all-zero output).
pub fn dh(secret: &[u8; 32], peer: &[u8; 32]) -> Option<[u8; 32]> {
    let secret = StaticSecret::from(*secret);
    let shared = secret.diffie_hellman(&PublicKey::from(*peer));
    shared.was_contributory().then(|| shared.to_bytes())
}

/// HKDF-SHA256.
fn derive(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, salt);
    let prk = salt.extract(ikm);
    let info = [info];
    let okm = prk.expand(&info, hkdf::HKDF_SHA256).expect("32-byte output");
    let mut out = [0u8; 32];
    okm.fill(&mut out).expect("32-byte output");
    out
}

/// The key of a direct conversation between `me` (secret) and `peer` (public): the same on both
/// sides, and only derivable by the two of them.
pub fn dm_key(secret: &[u8; 32], peer: &[u8; 32]) -> Option<[u8; 32]> {
    let shared = dh(secret, peer)?;
    Some(derive(&shared, b"kumacord dm v1", b"dm"))
}

/// The LiveKit frame key for a conversation, from the same key the text uses: voice and Go Live
/// in that channel are sealed with it (AES-256-GCM inside the media frames, see the app's
/// `e2ee` module). A separate derivation keeps the text key out of the media stack.
pub fn media_key(key: &[u8; 32]) -> [u8; 32] {
    derive(key, b"kumacord media v1", b"media")
}

/// Associated data of a hub-key wrap: the public key of the member it is meant for.
pub fn wrap_aad(to: [u8; 32]) -> Vec<u8> {
    let mut aad = b"kc1|wrap|".to_vec();
    aad.extend_from_slice(&to);
    aad
}

/// The symmetric key two identities use for one wrap: both sides derive it from the same ECDH
/// secret, and the salt binds who wrapped it for whom (so a wrap cannot be re-attributed).
pub fn derive_wrap_key(shared: &[u8; 32], from: &[u8; 32], to: &[u8; 32]) -> [u8; 32] {
    let mut salt = Vec::with_capacity(64);
    salt.extend_from_slice(from);
    salt.extend_from_slice(to);
    derive(shared, &salt, b"wrap")
}

/// Seal `plaintext` for `key`, binding it to `aad` (the conversation and the author).
pub fn seal(key: &[u8; 32], aad: &[u8], plaintext: &str) -> String {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).expect("OS randomness");
    let unbound = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).expect("32-byte key");
    let key = aead::LessSafeKey::new(unbound);
    let mut body = plaintext.as_bytes().to_vec();
    key.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(aad), &mut body)
        .expect("seal");
    let mut payload = Vec::with_capacity(1 + NONCE_LEN + body.len());
    payload.push(VERSION);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&body);
    format!("{SEALED_PREFIX}{}", URL_SAFE_NO_PAD.encode(payload))
}

/// Open a sealed message. `None` for a wrong key, a tampered body or another conversation.
pub fn open(key: &[u8; 32], aad: &[u8], content: &str) -> Option<String> {
    let payload = URL_SAFE_NO_PAD.decode(content.trim().strip_prefix(SEALED_PREFIX)?).ok()?;
    if payload.len() < 1 + NONCE_LEN + TAG_LEN || payload[0] != VERSION {
        return None;
    }
    let nonce: [u8; NONCE_LEN] = payload[1..1 + NONCE_LEN].try_into().ok()?;
    let unbound = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).ok()?;
    let key = aead::LessSafeKey::new(unbound);
    let mut body = payload[1 + NONCE_LEN..].to_vec();
    let plain = key.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(aad), &mut body).ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

/// `true` when the stored content is a sealed message (as opposed to old plain text).
pub fn is_sealed(content: &str) -> bool {
    content.trim_start().starts_with(SEALED_PREFIX)
}

/// `true` when the line is a hidden DM key announcement.
pub fn is_announcement(content: &str) -> bool {
    content.trim_start().starts_with(ANNOUNCE_PREFIX)
}

/// The bytes of associated data of a channel message: who wrote it, in which channel.
pub fn channel_aad(channel: i64, author: i64) -> Vec<u8> {
    format!("kc1|channel|{channel}|{author}").into_bytes()
}

/// Same for a direct message.
pub fn dm_aad(dm: i64, author: i64) -> Vec<u8> {
    format!("kc1|dm|{dm}|{author}").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aad() -> Vec<u8> {
        channel_aad(7, 3)
    }

    #[test]
    fn a_sealed_message_round_trips() {
        let key = new_server_key();
        let sealed = seal(&key, &aad(), "oi, turma 👋");
        assert!(is_sealed(&sealed));
        assert!(!sealed.contains("turma"));
        assert_eq!(open(&key, &aad(), &sealed).as_deref(), Some("oi, turma 👋"));
    }

    #[test]
    fn a_wrong_key_other_channel_or_tampering_does_not_open() {
        let key = new_server_key();
        let sealed = seal(&key, &aad(), "segredo");
        assert_eq!(open(&new_server_key(), &aad(), &sealed), None);
        assert_eq!(open(&key, &channel_aad(8, 3), &sealed), None);
        assert_eq!(open(&key, &channel_aad(7, 4), &sealed), None);
        // Flip one base64 character of the body.
        let mut chars: Vec<char> = sealed.chars().collect();
        let last = chars.len() - 3;
        chars[last] = if chars[last] == 'A' { 'B' } else { 'A' };
        assert_eq!(open(&key, &aad(), &chars.into_iter().collect::<String>()), None);
    }

    #[test]
    fn the_two_sides_of_a_dm_derive_the_same_key() {
        let alice = Identity::generate();
        let bob = Identity::generate();
        let a = dm_key(&alice.secret(), &bob.public()).unwrap();
        let b = dm_key(&bob.secret(), &alice.public()).unwrap();
        assert_eq!(a, b);
        let sealed = seal(&a, &dm_aad(5, 1), "só nós dois");
        assert_eq!(open(&b, &dm_aad(5, 1), &sealed).as_deref(), Some("só nós dois"));
    }

    #[test]
    fn a_low_order_public_key_is_rejected() {
        let secret = Identity::generate().secret();
        assert_eq!(dh(&secret, &[0u8; 32]), None);
    }

    #[test]
    fn the_server_code_survives_whitespace_and_round_trips() {
        let key = new_server_key();
        let code = server_code(&key);
        assert!(code.starts_with(SERVER_CODE_PREFIX));
        assert_eq!(parse_server_code(&format!("  {code}\n")), Some(key));
        assert_eq!(parse_server_code("kc1s.nao"), None);
    }

    #[test]
    fn an_announcement_round_trips_and_is_hidden() {
        let id = Identity::generate();
        let line = id.announcement();
        assert!(is_announcement(&line));
        assert!(!is_sealed(&line));
        assert_eq!(parse_announcement(&line), Some(id.public()));
        assert_eq!(parse_announcement("kc1k.xxx"), None);
    }

    #[test]
    fn a_maximum_message_fits_the_hub_limit() {
        let key = new_server_key();
        let text = "á".repeat(SEALED_PLAINTEXT_MAX / 2);
        assert!(text.len() <= SEALED_PLAINTEXT_MAX);
        let sealed = seal(&key, &aad(), &text);
        assert!(sealed.chars().count() < 4000, "{} chars", sealed.chars().count());
        assert_eq!(open(&key, &aad(), &sealed).as_deref(), Some(text.as_str()));
    }
}
