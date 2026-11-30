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
//! - handing a wrap out needs a wrap: a member without the key cannot enrol others;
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
    )
}

fn bad(msg: impl Into<String>) -> ApiErr {
    ApiErr::new(StatusCode::BAD_REQUEST, msg)
}

/// `GET /api/e2ee`: is the hub encrypted, and does this installation hold the key?
pub async fn status(State(s): State<AppState>, me: Authed) -> ApiResult<E2eeStatus> {
    let uid = me.user.id;
    let (enabled, has_share) = s
        .db
        .call(move |c| {
            let enabled = c
                .query_row("SELECT value FROM server_meta WHERE key = ?1", [META_ENABLED], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|v| v == "1");
            let has_share = c
                .query_row("SELECT 1 FROM e2ee_shares WHERE user_id = ?1", [uid.0], |r| r.get::<_, i64>(0))
                .is_ok();
            Ok((enabled, has_share))
        })
        .await?;
    Ok(Json(E2eeStatus { enabled, has_share }))
}

/// `PUT /api/e2ee/me`: publish (or replace) my public identity key.
pub async fn put_key(State(s): State<AppState>, me: Authed, Json(req): Json<E2eeKey>) -> ApiResult<E2eeStatus> {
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
    let uid = me.user.id.0;
    s.db.call(move |c| {
        c.execute("DELETE FROM e2ee_shares WHERE user_id = ?1", [uid])?;
        Ok(())
    })
    .await?;
    status(State(s), me).await
}

/// `GET /api/e2ee/users/{id}`: that person's public key (`404` if they never uploaded one).
pub async fn user_key(State(s): State<AppState>, _: Authed, Path(id): Path<i64>) -> ApiResult<E2eeUserKey> {    let key = s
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
pub async fn keys(State(s): State<AppState>, _: Authed) -> ApiResult<E2eeKeys> {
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
    if !vox_proto::looks_like_wrapped(&req.wrapped) {
        return Err(bad("invalid wrapped key"));
    }
    let uid = me.user.id.0;
    let wrapped = req.wrapped.clone();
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

/// `PUT /api/e2ee/share/{id}`: hand a wrap to another member.
pub async fn put_share(State(s): State<AppState>, me: Authed, Path(id): Path<i64>, Json(req): Json<E2eeWrapped>) -> ApiResult<E2eeStatus> {
    if !vox_proto::looks_like_wrapped(&req.wrapped) {
        return Err(bad("invalid wrapped key"));
    }
    let me_id = me.user.id.0;
    let wrapped = req.wrapped.clone();
    let ok = s
        .db
        .call(move |c| {
            // The caller must already hold the key, and the target must be able to open the wrap.
            let mine = c.query_row("SELECT 1 FROM e2ee_shares WHERE user_id = ?1", [me_id], |r| r.get::<_, i64>(0)).is_ok();
            if !mine {
                return Ok(false);
            }
            let target_known = c.query_row("SELECT 1 FROM e2ee_public WHERE user_id = ?1", [id], |r| r.get::<_, i64>(0)).is_ok();
            let target_exists = c.query_row("SELECT 1 FROM users WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).is_ok();
            if !(target_known && target_exists) {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO e2ee_shares (user_id, by_user_id, wrapped, created_at_ms) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(user_id) DO UPDATE SET by_user_id = excluded.by_user_id, wrapped = excluded.wrapped, created_at_ms = excluded.created_at_ms",
                rusqlite::params![id, me_id, wrapped, now_ms()],
            )?;
            Ok(true)
        })
        .await?;
    if !ok {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "a member without the key cannot hand it out"));
    }
    status(State(s), me).await
}

/// `GET /api/e2ee/pending`: members with a public key and no wrap yet.
pub async fn pending(State(s): State<AppState>, me: Authed) -> ApiResult<E2eePending> {
    if !me.role.can_admin() {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "only an administrator can list pending members"));
    }
    let users = s
        .db
        .call(|c| {
            let mut st = c.prepare(
                "SELECT p.user_id, p.key FROM e2ee_public p
                 LEFT JOIN e2ee_shares s ON s.user_id = p.user_id
                 WHERE s.user_id IS NULL
                 ORDER BY p.user_id",
            )?;
            let rows = st.query_map([], |r| Ok(E2eeUserKey { user_id: UserId(r.get(0)?), key: r.get(1)? }))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(E2eePending { users }))
}
