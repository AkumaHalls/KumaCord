//! Kick and timeout, the two person-targeted moderation actions Discord has that this hub did
//! not have until now: `POST /api/mod/users/{id}/kick` and `POST /api/mod/users/{id}/timeout`.
//!
//! Both gate on a permission bit ([`perm::KICK_MEMBERS`], [`perm::MODERATE_MEMBERS`]) and on the
//! hierarchy ([`crate::admin::moderation_target`]: somebody strictly below the caller, never the
//! owner), and both go in the moderation log ([`AUDIT_KICK`], [`AUDIT_TIMEOUT`]).
//!
//! Kick removes the person from the server — voice and every session die, like a ban's — but the
//! account stays (the name, the history, the badges), so a new invite brings them back. Timeout
//! is the ban's cut with an end date: `users.timeout_until_ms` carries the instant, the login is
//! refused while it runs, and the minute it passes everything works again by itself.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use vox_proto::*;

use crate::admin;
use crate::api::{ApiErr, ApiResult, Authed};
use crate::db;
use crate::state::AppState;
use crate::util::now_ms;
use crate::voice_guard;

/// How much of a kick reason is kept (the ban keeps the same room).
const KICK_REASON_MAX: usize = 512;
/// How much of a timeout reason is kept.
const TIMEOUT_REASON_MAX: usize = 512;

/// `POST /api/mod/users/{id}/kick` (v1.1, Discord parity): the person is out — told why while
/// their socket can still hear it, cut from voice and from every session — but the account is
/// not erased: a new invite (or the server password) brings them back.
pub async fn kick_user(State(s): State<AppState>, me: Authed, Path(id): Path<UserId>, body: Result<Json<KickRequest>, JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    if !admin::may(&s, &me, perm::KICK_MEMBERS).await {
        return Err(admin::forbidden());
    }
    let t = admin::moderation_target(&s, &me, id).await?;
    let reason: String = req.reason.trim().chars().take(KICK_REASON_MAX).collect();
    // Tell them first, while their socket can still hear it; then cut everything.
    s.send_to(id, &ServerEvent::Moderated { action: ModAction::Kicked { by: me.user.id, reason: reason.clone() }, by: me.user.clone() });
    s.db.call(move |c| db::kick(c, id)).await?;
    s.kick(id, None);
    voice_guard::revoke(&s, id).await;
    s.force_leave(id);
    admin::audit(&s, Some(me.user.id), AUDIT_KICK, Some(t.id), reason).await;
    Ok(admin::ok())
}

/// `POST /api/mod/users/{id}/timeout` (v1.1, Discord parity): the person is silenced for
/// `minutes` minutes ([`TIMEOUT_MINUTES_MIN`] to [`TIMEOUT_MINUTES_MAX`]). The cut is the ban's
/// (voice, sessions) — a timed-out member cannot send, react or speak — but it ends by itself:
/// the login works again the minute `until_ms` passes, with the old password.
pub async fn timeout_user(State(s): State<AppState>, me: Authed, Path(id): Path<UserId>, body: Result<Json<TimeoutRequest>, JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    if !admin::may(&s, &me, perm::MODERATE_MEMBERS).await {
        return Err(admin::forbidden());
    }
    if !(TIMEOUT_MINUTES_MIN..=TIMEOUT_MINUTES_MAX).contains(&req.minutes) {
        return Err(ApiErr::new(
            StatusCode::BAD_REQUEST,
            format!("minutes must be {TIMEOUT_MINUTES_MIN}-{TIMEOUT_MINUTES_MAX}"),
        ));
    }
    let t = admin::moderation_target(&s, &me, id).await?;
    let until_ms = now_ms() + req.minutes as i64 * 60_000;
    let reason: String = req.reason.trim().chars().take(TIMEOUT_REASON_MAX).collect();
    // Tell them first, while their socket can still hear it; then cut everything.
    s.send_to(id, &ServerEvent::Moderated { action: ModAction::TimedOut { by: me.user.id, until_ms, reason: reason.clone() }, by: me.user.clone() });
    s.db.call(move |c| db::timeout_user(c, id, until_ms)).await?;
    s.kick(id, None);
    voice_guard::revoke(&s, id).await;
    s.force_leave(id);
    let mut detail = format!("{} min", req.minutes);
    if !reason.is_empty() {
        detail.push_str(": ");
        detail.push_str(&reason);
    }
    admin::audit(&s, Some(me.user.id), AUDIT_TIMEOUT, Some(t.id), detail).await;
    Ok(admin::ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::time::{Duration, Instant};
    use tokio_tungstenite::tungstenite::Message as WsMsg;
    use vox_proto::*;

    const PASSWORD: &str = "hunter2";

    struct Env {
        _server: crate::Server,
        base: String,
        http: reqwest::Client,
        _dir: tempfile::TempDir,
    }

    fn write_config(dir: &std::path::Path) {
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "server_name = \"testsrv\"\nserver_password = \"{PASSWORD}\"\nowner = \"Dono\"\n\
                 [livekit]\napi_key = \"APItest0000\"\napi_secret = \"0123456789abcdef0123456789abcdef0123456789abcdef\"\nsignal_port = 1\n"
            ),
        )
        .unwrap();
    }

    async fn setup() -> Env {
        let dir = tempfile::tempdir().unwrap();
        write_config(dir.path());
        let server = crate::start(crate::Options {
            data_dir: dir.path().to_path_buf(),
            no_livekit: true,
            livekit_bin: "unused".into(),
            bind_override: Some("127.0.0.1:0".into()),
        })
        .await
        .unwrap();
        let base = format!("127.0.0.1:{}", server.addr.port());
        Env { _server: server, base, http: reqwest::Client::new(), _dir: dir }
    }

    #[derive(Clone)]
    struct Who {
        token: String,
        user: User,
    }

    fn kick_path(target: &User) -> String {
        format!("/api/mod/users/{}/kick", target.id.0)
    }

    fn timeout_path(target: &User) -> String {
        format!("/api/mod/users/{}/timeout", target.id.0)
    }

    impl Env {
        fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.base)
        }

        async fn login_raw(&self, name: &str) -> reqwest::Response {
            let req = LoginRequest {
                username: name.into(),
                server_password: PASSWORD.into(),
                protocol_version: PROTOCOL_VERSION,
                ..Default::default()
            };
            self.http.post(self.url("/api/login")).json(&req).send().await.unwrap()
        }

        async fn who(&self, name: &str) -> Who {
            let r = self.login_raw(name).await;
            let status = r.status();
            let text = r.text().await.unwrap();
            assert_eq!(status, reqwest::StatusCode::OK, "login {name}: {text}");
            let l: LoginResponse = serde_json::from_str(&text).unwrap();
            Who { token: l.token, user: l.user }
        }

        /// Log in again with the owner's personal password (the first login, read-only claims it).
        async fn relogin(&self, name: &str) -> Who {
            let req = LoginRequest {
                username: name.into(),
                server_password: PASSWORD.into(),
                password: Some("segredo-do-dono".into()),
                protocol_version: PROTOCOL_VERSION,
                ..Default::default()
            };
            let r = self.http.post(self.url("/api/login")).json(&req).send().await.unwrap();
            let status = r.status();
            let text = r.text().await.unwrap();
            assert_eq!(status, reqwest::StatusCode::OK, "login {name}: {text}");
            let l: LoginResponse = serde_json::from_str(&text).unwrap();
            Who { token: l.token, user: l.user }
        }

        /// The owner's first personal password: without one, `effective_role` demotes them to
        /// `Member` for every permission check.
        async fn owner_password(&self, who: &Who) {
            let r = self
                .post(who, "/api/account/password", serde_json::json!({ "current": null, "new": "segredo-do-dono", "remember_device": true }))
                .await;
            assert_eq!(r.status(), reqwest::StatusCode::OK, "{}", r.text().await.unwrap());
        }

        async fn post(&self, who: &Who, path: &str, body: serde_json::Value) -> reqwest::Response {
            self.http.post(self.url(path)).bearer_auth(&who.token).json(&body).send().await.unwrap()
        }

        async fn get(&self, who: &Who, path: &str) -> reqwest::Response {
            self.http.get(self.url(path)).bearer_auth(&who.token).send().await.unwrap()
        }

        async fn members(&self, who: &Who) -> Vec<MemberInfo> {
            let r = self.get(who, "/api/admin/users").await;
            assert_eq!(r.status(), reqwest::StatusCode::OK);
            r.json().await.unwrap()
        }

        async fn audit(&self, who: &Who) -> Vec<AuditEntry> {
            self.get(who, "/api/admin/audit").await.json().await.unwrap()
        }

        async fn ws(&self, who: &Who) -> Ws {
            let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws?token={}", self.base, who.token)).await.unwrap();
            let mut ws = Ws(ws);
            ws.ready().await;
            ws
        }
    }

    /// A staff role needs a personal password first (`set_role` refuses otherwise); the session
    /// survives the password change, so the same token keeps working.
    async fn promote(env: &Env, owner: &Who, who: &Who, password: &str) {
        let r = env.post(who, "/api/account/password", serde_json::json!({ "current": null, "new": password })).await;
        assert_eq!(r.status(), reqwest::StatusCode::OK, "{}", r.text().await.unwrap());
        let r = env.post(owner, &format!("/api/admin/users/{}/role", who.user.id.0), serde_json::json!({ "role": "admin" })).await;
        assert_eq!(r.status(), reqwest::StatusCode::OK, "{}", r.text().await.unwrap());
    }

    struct Ws(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>);

    impl Ws {
        async fn next_within(&mut self, wait: Duration) -> Option<ServerEvent> {
            loop {
                match tokio::time::timeout(wait, self.0.next()).await.ok()?? {
                    Ok(WsMsg::Text(t)) => return Some(serde_json::from_str(&t).unwrap()),
                    Ok(WsMsg::Close(_)) | Err(_) => return None,
                    Ok(_) => {}
                }
            }
        }

        async fn ready(&mut self) {
            match self.next_within(Duration::from_secs(5)).await {
                Some(ServerEvent::Ready { .. }) => {}
                other => panic!("expected Ready, got {other:?}"),
            }
        }

        async fn wait_for(&mut self, what: &str, mut pred: impl FnMut(&ServerEvent) -> bool) -> ServerEvent {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(5) {
                match self.next_within(Duration::from_secs(5)).await {
                    Some(ev) if pred(&ev) => return ev,
                    Some(_) => {}
                    None => break,
                }
            }
            panic!("no {what} event");
        }

        async fn closed(&mut self) -> bool {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(3) {
                match tokio::time::timeout(Duration::from_secs(3), self.0.next()).await {
                    Ok(None) | Ok(Some(Ok(WsMsg::Close(_)))) | Ok(Some(Err(_))) => return true,
                    Ok(Some(Ok(_))) => {}
                    Err(_) => return false,
                }
            }
            false
        }
    }

    /// The kick does what the button promises: the person hears why, is cut (the socket dies and
    /// the old token no longer reconnects), and the account stays — the login works again and the
    /// member list still has them.
    #[tokio::test]
    async fn a_kick_cuts_the_socket_and_keeps_the_account() {
        let env = setup().await;
        let owner = env.who("Dono").await;
        env.owner_password(&owner).await;
        let owner = env.relogin("Dono").await;
        let target = env.who("Zeca").await;
        let mut ws = env.ws(&target).await;

        let r = env.post(&owner, &kick_path(&target.user), serde_json::json!({ "reason": "briga" })).await;
        assert_eq!(r.status(), reqwest::StatusCode::OK, "{}", r.text().await.unwrap());

        // Told why (while the socket still exists) and cut.
        let ev = ws.wait_for("Moderated", |e| matches!(e, ServerEvent::Moderated { .. })).await;
        match ev {
            ServerEvent::Moderated { action: ModAction::Kicked { by, reason }, by: actor } => {
                assert_eq!(reason, "briga");
                assert_eq!(by, owner.user.id);
                assert_eq!(actor.id, owner.user.id);
            }
            other => panic!("expected Kicked, got {other:?}"),
        }
        assert!(ws.closed().await, "the kicked socket stayed open");

        // The old token is dead: the socket cannot come back with it.
        let attempt = tokio_tungstenite::connect_async(format!("ws://{}/ws?token={}", env.base, target.token)).await;
        assert!(attempt.is_err(), "the kicked member reconnected with the old token");

        // The account stays: the login works again, the member list still has them, the log
        // keeps the trail.
        let back = env.who("Zeca").await;
        assert_eq!(back.user.id, target.user.id);
        assert!(env.members(&owner).await.iter().any(|m| m.user.id == target.user.id), "the kicked person vanished from the list");
        assert!(env.audit(&owner).await.iter().any(|e| e.action == AUDIT_KICK));
    }

    /// The timeout cuts like a ban and ends by itself: the login is refused while it runs and
    /// works the minute it ends (the hub's check is the clock against `timeout_until_ms`, so
    /// moving the deadline to the past is exactly the minute passing).
    #[tokio::test]
    async fn a_timeout_cuts_and_the_login_opens_again_when_it_ends() {
        let env = setup().await;
        let owner = env.who("Dono").await;
        env.owner_password(&owner).await;
        let owner = env.relogin("Dono").await;
        let target = env.who("Zeca").await;
        let mut ws = env.ws(&target).await;

        let r = env.post(&owner, &timeout_path(&target.user), serde_json::json!({ "minutes": 30, "reason": "flood" })).await;
        assert_eq!(r.status(), reqwest::StatusCode::OK, "{}", r.text().await.unwrap());

        // Told why and until when (while the socket still exists), then cut.
        let ev = ws.wait_for("Moderated", |e| matches!(e, ServerEvent::Moderated { .. })).await;
        match ev {
            ServerEvent::Moderated { action: ModAction::TimedOut { by, until_ms, reason }, .. } => {
                assert_eq!(reason, "flood");
                assert_eq!(by, owner.user.id);
                assert!(until_ms > now_ms(), "the timeout ends in the future");
            }
            other => panic!("expected TimedOut, got {other:?}"),
        }
        assert!(ws.closed().await, "the timed-out socket stayed open");

        // The login is refused while it runs.
        let r = env.login_raw("Zeca").await;
        assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
        let text = r.text().await.unwrap();
        assert!(text.contains("silenciado"), "{text}");

        // The minute it ends, the login works again with the old password.
        let conn = rusqlite::Connection::open(env._dir.path().join("voxhub.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute("UPDATE users SET timeout_until_ms = ?1 WHERE username = 'Zeca'", [now_ms() - 1]).unwrap();
        drop(conn);
        let back = env.who("Zeca").await;
        assert_eq!(back.user.id, target.user.id);
        assert!(env.audit(&owner).await.iter().any(|e| e.action == AUDIT_TIMEOUT));
    }

    /// The hierarchy: a plain member has neither bit, an Admin cannot touch the owner or another
    /// Admin, nobody touches themselves, and an out-of-range timeout is refused. The owner, above
    /// everybody, reaches a member.
    #[tokio::test]
    async fn the_hierarchy_refuses_a_target_above() {
        let env = setup().await;
        let owner = env.who("Dono").await;
        env.owner_password(&owner).await;
        let owner = env.relogin("Dono").await;
        let tati = env.who("Tati").await;
        let bia = env.who("Bia").await;

        // A plain member has neither bit: nobody, not even the owner, bends to them.
        assert_eq!(env.post(&tati, &kick_path(&owner.user), serde_json::json!({ "reason": "" })).await.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(env.post(&tati, &timeout_path(&owner.user), serde_json::json!({ "minutes": 10 })).await.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(env.post(&tati, &kick_path(&bia.user), serde_json::json!({ "reason": "" })).await.status(), reqwest::StatusCode::FORBIDDEN);

        // Tati and Bia become Admins.
        promote(&env, &owner, &tati, "senha-da-tati").await;
        promote(&env, &owner, &bia, "senha-da-bia").await;

        // An Admin cannot touch the owner...
        assert_eq!(env.post(&tati, &kick_path(&owner.user), serde_json::json!({ "reason": "" })).await.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(env.post(&tati, &timeout_path(&owner.user), serde_json::json!({ "minutes": 10 })).await.status(), reqwest::StatusCode::FORBIDDEN);
        // ...nor another Admin (not strictly below)...
        assert_eq!(env.post(&tati, &kick_path(&bia.user), serde_json::json!({ "reason": "" })).await.status(), reqwest::StatusCode::FORBIDDEN);
        // ...and nobody touches themselves.
        assert_eq!(env.post(&tati, &kick_path(&tati.user), serde_json::json!({ "reason": "" })).await.status(), reqwest::StatusCode::BAD_REQUEST);
        // An out-of-range timeout is refused before anything is written.
        assert_eq!(env.post(&owner, &timeout_path(&bia.user), serde_json::json!({ "minutes": 0 })).await.status(), reqwest::StatusCode::BAD_REQUEST);

        // The owner, above everybody (Admins included), reaches anyone below — and the log
        // keeps the trail.
        assert_eq!(env.post(&owner, &kick_path(&bia.user), serde_json::json!({ "reason": "teste" })).await.status(), reqwest::StatusCode::OK);
        assert!(env.audit(&owner).await.iter().any(|e| e.action == AUDIT_KICK));
    }
}