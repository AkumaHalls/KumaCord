//! End-to-end encryption key directory (v1.9).
//!
//! The hub is a *bulletin board*, never a key holder: it stores each installation's public
//! identity key, and one sealed copy of the hub key per member. A sealed copy is made by a member
//! who already holds the key, using the recipient's public key; only the recipient's private key
//! (which never leaves their computer) opens it. The hub cannot read messages, keys or wraps.
//!
//! See `vox_proto::e2ee` for the wire shapes and `vox-client-core::crypto` for the sealing.
//!
//! Rules the endpoints below enforce:
//! - a public key is the caller's own, always (there is no "publish for somebody else");
//! - turning encryption on is an administrator's call (the first wrap is theirs);
//! - a wrap can be handed out by any member who already holds one (the hub never needs to trust a
//!   role for this: a member without the key cannot enrol others, and the wrap only opens with the
//!   recipient's private key);
//! - wrapping for somebody needs that person's public key (an old client that never uploaded one
//!   cannot be enrolled, and simply keeps sending plain text).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use vox_proto::{E2eeKey, E2eeKeys, E2eePending, E2eeShare, E2eeStatus, E2eeUserKey, E2eeWrapped, UserId};

use crate::api::{ApiErr, ApiResult, Authed};
use crate::state::AppState;
use crate::util::now_ms;

/// `server_meta` key that says the hub key exists.
pub const META_ENABLED: &str = "e2ee";

/// Whether the server's end-to-end encryption is on (`server_meta['e2ee'] = "1"`). On a database
/// error, assume it is on: a clear picture is never kept by accident.
pub async fn enabled(s: &AppState) -> bool {
    s.db
        .call(|c| {
            match c.query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0)) {
                Ok(v) => Ok(v == "1"),
                // Genuinely off: the row does not exist. Any other query error (corruption, disk
                // full) propagates, so the `unwrap_or(true)` below fails CLOSED — on an E2EE server
                // a clear picture is never kept by accident.
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
                Err(e) => Err(e),
            }
        })
        .await
        .unwrap_or(true)
}

/// `server_meta` key with the generation of that key: a random number drawn when encryption was
/// turned on. It is not derived from the key (the hub never sees the key): it only lets a client
/// that kept a key from an older life of this hub notice that the key it holds is dead.
pub const META_EPOCH: &str = "e2ee_epoch";

/// `server_meta` key with the fingerprint of the hub key (the first 8 bytes of its SHA-256), as
/// reported by the member who created it. The hub cannot verify it; it only refuses to pass out a
/// wrap that claims a different key, and the recipient checks the fingerprint again after opening
/// the wrap. Written once (`enable`) and rewritten only by `rotate`.
pub const META_KEY_ID: &str = "e2ee_key_id";

/// Creates the three tables (idempotent; a hub that predates this simply never reads them).
pub fn init(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS e2ee_public (
            user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
            key TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS e2ee_shares (
            user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
            by_user_id INTEGER NOT NULL,
            wrapped TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );",
    )?;
    // A hub that was already encrypted before the generation field existed gets one now. The keys
    // in the field keep working: clients that hold one just learn the generation on the next round
    // (and verify their copy against the hub's own wrap). Idempotent.
    let enabled = conn
        .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0))
        .ok()
        .is_some_and(|v| v == "1");
    let has_epoch = conn
        .query_row("SELECT 1 FROM server_meta WHERE key = ?1", [META_EPOCH], |r| r.get::<_, i64>(0))
        .is_ok();
    if enabled && !has_epoch {
        let epoch = new_epoch();
        conn.execute(
            "INSERT INTO server_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO NOTHING",
            rusqlite::params![META_EPOCH, epoch.to_string()],
        )?;
    }
    Ok(())
}

/// A random, non-zero generation number for a new hub key.
fn new_epoch() -> u64 {
    loop {
        let n = u64::from_le_bytes(crate::util::random_bytes::<8>());
        if n != 0 {
            return n;
        }
    }
}

fn bad(msg: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, msg)
}

fn too_many() -> ApiErr {
    ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "too many key directory requests")
}

/// A per-member ceiling on the key directory. The app's background round is four requests every
/// 15 s; anything far above that is a client hammering the directory, and every call here ends in
/// a SQLite write or a full scan. One shared window, reset a minute after the first request.
#[derive(Default)]
pub struct Gate {
    hits: std::sync::Mutex<std::collections::HashMap<i64, (std::time::Instant, u32)>>,
}

impl Gate {
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
    const MAX: u32 = 150;

    pub fn allow(&self, user: i64) -> bool {
        let now = std::time::Instant::now();
        let mut map = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        // A hub with many accounts must not keep an entry per account forever.
        if map.len() > 4096 {
            map.retain(|_, (start, _)| now.duration_since(*start) < Self::WINDOW);
        }
        let entry = map.entry(user).or_insert((now, 0));
        if now.duration_since(entry.0) >= Self::WINDOW {
            *entry = (now, 0);
        }
        entry.1 += 1;
        entry.1 <= Self::MAX
    }
}

/// `GET /api/e2ee`: is the hub encrypted, and does this installation hold the key?
pub async fn status(State(s): State<AppState>, me: Authed) -> ApiResult<E2eeStatus> {
    let uid = me.user.id;
    let (enabled, epoch, key_id, has_share) = s
        .db
        .call(move |c| {
            let enabled = c
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|v| v == "1");
            let epoch = c
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_EPOCH], |r| r.get::<_, String>(0))
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let key_id = c
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_KEY_ID], |r| r.get::<_, String>(0))
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let has_share = c
                .query_row("SELECT 1 FROM e2ee_shares WHERE user_id = ?1", [uid.0], |r| r.get::<_, i64>(0))
                .is_ok();
            Ok((enabled, epoch, key_id, has_share))
        })
        .await?;
    Ok(Json(E2eeStatus { enabled, has_share, epoch, key_id }))
}

/// `PUT /api/e2ee/me`: publish (or replace) my public identity key.
pub async fn put_key(State(s): State<AppState>, me: Authed, Json(req): Json<E2eeKey>) -> ApiResult<E2eeStatus> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    if !vox_proto::looks_like_key(&req.key) {
        return Err(bad("invalid public key"));
    }
    let uid = me.user.id.0;
    let key = req.key.clone();
    let changed = s
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let changed = tx.execute(
                "INSERT INTO e2ee_public (user_id, key, updated_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET key = excluded.key, updated_at_ms = excluded.updated_at_ms
                 WHERE e2ee_public.key <> excluded.key",
                rusqlite::params![uid, key, now_ms()],
            )?;
            if changed > 0 {
                // A new identity cannot open the wrap the old one had: the owner must wrap again.
                tx.execute("DELETE FROM e2ee_shares WHERE user_id = ?1", [uid])?;
            }
            tx.commit()?;
            Ok(changed > 0)
        })
        .await?;
    if changed {
        tracing::info!(user = uid, "a new encryption identity was published");
    }
    status(State(s), me).await
}

/// `DELETE /api/e2ee/share`: drop my wrap (a shared computer goes back to not holding the key).
pub async fn forget_my_share(State(s): State<AppState>, me: Authed) -> ApiResult<E2eeStatus> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    let uid = me.user.id.0;
    s.db.call(move |c| {
        c.execute("DELETE FROM e2ee_shares WHERE user_id = ?1", [uid])?;
        Ok(())
    })
    .await?;
    status(State(s), me).await
}

/// `GET /api/e2ee/users/{id}`: that person's public key (`404` if they never uploaded one).
pub async fn user_key(State(s): State<AppState>, me: Authed, Path(id): Path<i64>) -> ApiResult<E2eeUserKey> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    let key = s
        .db
        .call(move |c| {
            Ok(c.query_row("SELECT key FROM e2ee_public WHERE user_id = ?1", [id], |r| r.get::<_, String>(0)).ok())
        })
        .await?;
    match key {
        Some(key) => Ok(Json(E2eeUserKey { user_id: UserId(id), key })),
        None => Err(ApiErr::new(StatusCode::NOT_FOUND, "no public key from this user")),
    }
}

/// `GET /api/e2ee/keys`: every published public key (a public directory; no secret in it).
pub async fn keys(State(s): State<AppState>, me: Authed) -> ApiResult<E2eeKeys> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    let users = s
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT user_id, key FROM e2ee_public ORDER BY user_id")?;
            let rows = st.query_map([], |r| Ok(E2eeUserKey { user_id: UserId(r.get(0)?), key: r.get(1)? }))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(E2eeKeys { users }))
}

/// `GET /api/e2ee/share`: the hub key wrapped for me.
pub async fn my_share(State(s): State<AppState>, me: Authed) -> ApiResult<E2eeShare> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    let uid = me.user.id.0;
    let row: Option<(i64, String)> = s
        .db
        .call(move |c| {
            Ok(c.query_row("SELECT by_user_id, wrapped FROM e2ee_shares WHERE user_id = ?1", [uid], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .ok())
        })
        .await?;
    let Some((by, wrapped)) = row else {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "no key for this account yet"));
    };
    let by_key = s
        .db
        .call(move |c| {
            Ok(c.query_row("SELECT key FROM e2ee_public WHERE user_id = ?1", [by], |r| r.get::<_, String>(0)).ok())
        })
        .await?;
    match by_key {
        Some(by_key) => Ok(Json(E2eeShare { by: UserId(by), by_key, wrapped })),
        None => Err(ApiErr::new(StatusCode::CONFLICT, "the member who wrapped this key is gone")),
    }
}

/// `PUT /api/e2ee/enable`: turn encryption on and store the caller's own wrap.
pub async fn enable(State(s): State<AppState>, me: Authed, Json(req): Json<E2eeWrapped>) -> ApiResult<E2eeStatus> {
    if !me.role.can_admin() {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "only an administrator can turn encryption on"));
    }
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    if !vox_proto::looks_like_wrapped(&req.wrapped) {
        return Err(bad("invalid wrapped key"));
    }
    let uid = me.user.id.0;
    let wrapped = req.wrapped.clone();
    let key_id = req.key_id;
    let turned_on = s
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let already = tx
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|v| v == "1");
            if already {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO server_meta (key, value) VALUES (?1, '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [META_ENABLED],
            )?;
            // A new key means a new generation: clients still holding the old one drop it on the
            // next round and ask for the wrap of the new one.
            let epoch = new_epoch();
            tx.execute(
                "INSERT INTO server_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![META_EPOCH, epoch.to_string()],
            )?;
            if key_id != 0 {
                tx.execute(
                    "INSERT INTO server_meta (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![META_KEY_ID, key_id.to_string()],
                )?;
            }
            tx.execute(
                "INSERT INTO e2ee_shares (user_id, by_user_id, wrapped, created_at_ms) VALUES (?1, ?1, ?2, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET by_user_id = excluded.by_user_id, wrapped = excluded.wrapped",
                rusqlite::params![uid, wrapped, now_ms()],
            )?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if !turned_on {
        return Err(ApiErr::new(StatusCode::CONFLICT, "encryption is already on"));
    }
    tracing::info!("end-to-end encryption enabled");
    status(State(s), me).await
}

/// `PUT /api/e2ee/rotate`: start a new key generation. Built for the case the design has to
/// cover — somebody left the server (or the key may have leaked): the wraps of the old key are
/// dropped, so only the members who are here now can receive the new one. Past messages stay
/// readable for those who kept the old key locally; the hub never had it.
pub async fn rotate(State(s): State<AppState>, me: Authed, Json(req): Json<E2eeWrapped>) -> ApiResult<E2eeStatus> {
    if !me.role.can_admin() {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "only an administrator can change the server key"));
    }
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    if !vox_proto::looks_like_wrapped(&req.wrapped) {
        return Err(bad("invalid wrapped key"));
    }
    let uid = me.user.id.0;
    let wrapped = req.wrapped.clone();
    let key_id = req.key_id;
    let rotated = s
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let enabled = tx
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|v| v == "1");
            if !enabled {
                return Ok(false);
            }
            let epoch = new_epoch();
            tx.execute(
                "INSERT INTO server_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![META_EPOCH, epoch.to_string()],
            )?;
            if key_id != 0 {
                tx.execute(
                    "INSERT INTO server_meta (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![META_KEY_ID, key_id.to_string()],
                )?;
            }
            // Every wrap of the old key becomes useless here: the members publish their public
            // keys again on the next round and any holder wraps the new key for them.
            tx.execute("DELETE FROM e2ee_shares", [])?;
            tx.execute(
                "INSERT INTO e2ee_shares (user_id, by_user_id, wrapped, created_at_ms) VALUES (?1, ?1, ?2, ?3)",
                rusqlite::params![uid, wrapped, now_ms()],
            )?;
            tx.commit()?;
            Ok(true)
        })
        .await?;
    if !rotated {
        return Err(ApiErr::new(StatusCode::CONFLICT, "encryption is not on"));
    }
    tracing::info!("the server key was rotated");
    status(State(s), me).await
}

/// `PUT /api/e2ee/share/{id}`: hand a wrap to another member.
pub async fn put_share(State(s): State<AppState>, me: Authed, Path(id): Path<i64>, Json(req): Json<E2eeWrapped>) -> ApiResult<E2eeStatus> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    if !vox_proto::looks_like_wrapped(&req.wrapped) {
        return Err(bad("invalid wrapped key"));
    }
    let me_id = me.user.id.0;
    let wrapped = req.wrapped.clone();
    let key_id = req.key_id;
    let outcome = s
        .db
        .call(move |c| {
            // The wrap must be for the key the hub is on: a member who holds the key cannot pass a
            // *different* key off as the server's. The recipient checks the fingerprint again
            // after opening the wrap, so a lying caller is caught even if this check is skipped
            // (an older hub has no fingerprint).
            let stored_id = c
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_KEY_ID], |r| r.get::<_, String>(0))
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            if stored_id != 0 && key_id != 0 && key_id != stored_id {
                return Ok(Err("this wrap is for a different server key"));
            }
            // The caller must already hold the key, and the target must be able to open the wrap.
            let mine = c.query_row("SELECT 1 FROM e2ee_shares WHERE user_id = ?1", [me_id], |r| r.get::<_, i64>(0)).is_ok();
            if !mine {
                return Ok(Err("a member without the key cannot hand it out"));
            }
            let target_known = c.query_row("SELECT 1 FROM e2ee_public WHERE user_id = ?1", [id], |r| r.get::<_, i64>(0)).is_ok();
            let target_exists = c.query_row("SELECT 1 FROM users WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).is_ok();
            if !(target_known && target_exists) {
                return Ok(Err("a member without the key cannot hand it out"));
            }
            c.execute(
                // A member has one wrap and keeps it: a second holder must not be able to
                // replace a working wrap with one that does not open. A member who already
                // holds the key can always withhold it, but not silently break the copy another
                // holder made. A new identity drops the row on `put_key`, so a legitimate
                // re-wrap never needs the overwrite.
                "INSERT INTO e2ee_shares (user_id, by_user_id, wrapped, created_at_ms) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(user_id) DO NOTHING",
                rusqlite::params![id, me_id, wrapped, now_ms()],
            )?;
            Ok(Ok(()))
        })
        .await?;
    if let Err(why) = outcome {
        let code = if why.contains("different") { StatusCode::CONFLICT } else { StatusCode::FORBIDDEN };
        return Err(ApiErr::new(code, why));
    }
    status(State(s), me).await
}

/// `GET /api/e2ee/pending`: members with a public key and no wrap yet. Any member who already
/// holds the key may ask: only a holder can enrol somebody, and this is what lets the key spread
/// without an administrator's app staying open.
pub async fn pending(State(s): State<AppState>, me: Authed) -> ApiResult<E2eePending> {
    if !s.e2ee_gate.allow(me.user.id.0) {
        return Err(too_many());
    }
    let me_id = me.user.id.0;
    let users = s
        .db
        .call(move |c| {
            let mine = c.query_row("SELECT 1 FROM e2ee_shares WHERE user_id = ?1", [me_id], |r| r.get::<_, i64>(0)).is_ok();
            if !mine {
                return Ok(None);
            }
            let mut st = c.prepare(
                "SELECT p.user_id, p.key FROM e2ee_public p
                 LEFT JOIN e2ee_shares s ON s.user_id = p.user_id
                 WHERE s.user_id IS NULL
                 ORDER BY p.user_id",
            )?;
            let rows = st.query_map([], |r| Ok(E2eeUserKey { user_id: UserId(r.get(0)?), key: r.get(1)? }))?;
            Ok(Some(rows.collect::<rusqlite::Result<Vec<_>>>()?))
        })
        .await?;
    match users {
        Some(users) => Ok(Json(E2eePending { users })),
        None => Err(ApiErr::new(StatusCode::FORBIDDEN, "a member without the key cannot list pending members")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub_db(enabled: bool) -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE server_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        if enabled {
            c.execute("INSERT INTO server_meta (key, value) VALUES ('e2ee', '1')", []).unwrap();
        }
        c
    }

    fn epoch(c: &rusqlite::Connection) -> u64 {
        c.query_row("SELECT value FROM server_meta WHERE key = 'e2ee_epoch'", [], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    /// A hub that was already encrypted before this field gets a generation on the next start,
    /// without touching the key or the wraps in the field.
    #[test]
    fn an_old_encrypted_hub_gets_a_generation_once() {
        let c = hub_db(true);
        init(&c).unwrap();
        let first = epoch(&c);
        assert_ne!(first, 0, "an encrypted hub must report a generation");
        init(&c).unwrap();
        assert_eq!(epoch(&c), first, "the generation does not change on a restart");

        let off = hub_db(false);
        init(&off).unwrap();
        assert_eq!(epoch(&off), 0, "a hub without encryption has no generation to report");
    }
}
