//! Moderation of accounts that should not be on the hub: offensive nicknames refused at the door,
//! banning (socket cut, login refused), unbanning, and deleting the account for good. Real server
//! on an ephemeral port, no LiveKit.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use vox_proto::*;
use voxhub_server::{start, Options, Server};

const PASSWORD: &str = "hunter2";

struct Env {
    _server: Server,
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
    let server = start(Options {
        data_dir: dir.path().to_path_buf(),
        no_livekit: true,
        livekit_bin: "unused".into(),
        bind_override: Some("127.0.0.1:0".into()),
    })
    .await
    .unwrap();
    let base = format!("127.0.0.1:{}", server.addr.port());
    Env {
        _server: server,
        base,
        http: reqwest::Client::new(),
        _dir: dir,
    }
}

#[derive(Clone)]
struct Who {
    token: String,
    user: User,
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
        self.http
            .post(self.url("/api/login"))
            .json(&req)
            .send()
            .await
            .unwrap()
    }

    async fn login_with(&self, name: &str, password: &str) -> reqwest::Response {
        let req = LoginRequest {
            username: name.into(),
            server_password: PASSWORD.into(),
            password: Some(password.into()),
            protocol_version: PROTOCOL_VERSION,
            ..Default::default()
        };
        self.http
            .post(self.url("/api/login"))
            .json(&req)
            .send()
            .await
            .unwrap()
    }

    async fn who(&self, name: &str) -> Who {
        let r = self.login_raw(name).await;
        let status = r.status();
        let text = r.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "login {name}: {text}");
        let l: LoginResponse = serde_json::from_str(&text).unwrap();
        Who {
            token: l.token,
            user: l.user,
        }
    }

    async fn post(&self, who: &Who, path: &str, body: Value) -> reqwest::Response {
        self.http
            .post(self.url(path))
            .bearer_auth(&who.token)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn get(&self, who: &Who, path: &str) -> reqwest::Response {
        self.http
            .get(self.url(path))
            .bearer_auth(&who.token)
            .send()
            .await
            .unwrap()
    }

    async fn members(&self, who: &Who) -> Vec<MemberInfo> {
        let r = self.get(who, "/api/admin/users").await;
        assert_eq!(r.status(), reqwest::StatusCode::OK);
        r.json().await.unwrap()
    }

    /// Log in again with the owner's personal password (the first login, read-only claims it).
    async fn relogin(&self, name: &str) -> Who {
        let r = self.login_with(name, "segredo-do-dono").await;
        let status = r.status();
        let text = r.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "login {name}: {text}");
        let l: LoginResponse = serde_json::from_str(&text).unwrap();
        Who {
            token: l.token,
            user: l.user,
        }
    }

    /// The owner's first personal password: without one, `effective_role` demotes them to
    /// `Member` for every permission check (anybody with the name could impersonate them).
    async fn owner_password(&self, who: &Who) {
        let r = self
            .post(
                who,
                "/api/account/password",
                json!({ "current": null, "new": "segredo-do-dono", "remember_device": true }),
            )
            .await;
        assert_eq!(
            r.status(),
            reqwest::StatusCode::OK,
            "{}",
            r.text().await.unwrap()
        );
    }

    async fn channels(&self, who: &Who) -> Vec<Channel> {
        self.get(who, "/api/channels").await.json().await.unwrap()
    }

    async fn audit(&self, who: &Who) -> Vec<AuditEntry> {
        self.get(who, "/api/admin/audit")
            .await
            .json()
            .await
            .unwrap()
    }

    async fn ws(&self, who: &Who) -> Ws {
        let (ws, _) =
            tokio_tungstenite::connect_async(format!("ws://{}/ws?token={}", self.base, who.token))
                .await
                .unwrap();
        let mut ws = Ws(ws);
        ws.ready().await;
        ws
    }
}

struct Ws(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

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

    async fn wait_for(
        &mut self,
        what: &str,
        mut pred: impl FnMut(&ServerEvent) -> bool,
    ) -> ServerEvent {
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

/// `Alt+C`-style proof that the ban does what the button promises: the person is cut right away
/// and the next login is refused with the reason.
#[tokio::test]
async fn a_ban_cuts_the_socket_and_refuses_the_next_login() {
    let env = setup().await;
    let owner = env.who("Dono").await;
    env.owner_password(&owner).await;
    let owner = env.relogin("Dono").await;
    let target = env.who("Zeca").await;
    let mut ws = env.ws(&target).await;

    let r = env
        .post(
            &owner,
            &format!("/api/admin/users/{}/ban", target.user.id.0),
            json!({ "reason": "quebrou as regras" }),
        )
        .await;
    assert_eq!(
        r.status(),
        reqwest::StatusCode::OK,
        "{}",
        r.text().await.unwrap()
    );

    // The target hears why (while the socket still exists) and is cut.
    let ev = ws
        .wait_for("Moderated", |e| matches!(e, ServerEvent::Moderated { .. }))
        .await;
    match ev {
        ServerEvent::Moderated {
            action: ModAction::Banned { reason },
            ..
        } => assert_eq!(reason, "quebrou as regras"),
        other => panic!("expected Banned, got {other:?}"),
    }
    assert!(ws.closed().await, "the banned socket stayed open");

    // The reason travels with the refusal, and the ban shows up in the member list.
    let r = env.login_raw("Zeca").await;
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
    let text = r.text().await.unwrap();
    assert!(text.contains("banido"), "{text}");
    assert!(text.contains("quebrou as regras"), "{text}");
    let list = env.members(&owner).await;
    let row = list
        .iter()
        .find(|m| m.user.id == target.user.id)
        .expect("the banned person is still listed");
    assert!(
        row.banned.is_some(),
        "the list does not say they are banned"
    );

    // Unban: back in, no ban pill.
    let r = env
        .post(
            &owner,
            &format!("/api/admin/users/{}/unban", target.user.id.0),
            json!({}),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::OK);
    let list = env.members(&owner).await;
    assert!(list
        .iter()
        .find(|m| m.user.id == target.user.id)
        .unwrap()
        .banned
        .is_none());
    let back = env.who("Zeca").await;
    assert_eq!(back.user.id, target.user.id);
}

/// A member cannot ban anybody and cannot ban the owner; the owner cannot ban themselves.
#[tokio::test]
async fn only_moderators_outranking_the_target_can_ban() {
    let env = setup().await;
    let owner = env.who("Dono").await;
    env.owner_password(&owner).await;
    let owner = env.relogin("Dono").await;
    let member = env.who("Tati").await;
    let other = env.who("Bia").await;

    let r = env
        .post(
            &member,
            &format!("/api/admin/users/{}/ban", other.user.id.0),
            json!({ "reason": "" }),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

    let r = env
        .post(
            &member,
            &format!("/api/admin/users/{}/ban", owner.user.id.0),
            json!({ "reason": "" }),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

    let r = env
        .post(
            &owner,
            &format!("/api/admin/users/{}/ban", owner.user.id.0),
            json!({ "reason": "" }),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::BAD_REQUEST);
}

/// The nickname filter runs before an account is created: every spelling of the same slur is
/// refused, and ordinary names carrying those letters still get in.
#[tokio::test]
async fn offensive_nicknames_are_refused_at_the_door() {
    let env = setup().await;
    for name in [
        "@cuzao",
        "Cuzão",
        "c.u.z.a.o",
        "cuuuzao",
        "cuz4o",
        "ViAdInHo",
        "n1gger",
        "cu123",
    ] {
        let r = env.login_raw(name).await;
        assert_eq!(
            r.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{name} was accepted"
        );
        let text = r.text().await.unwrap();
        assert!(text.contains("não é permitido"), "{name}: {text}");
    }
    for name in ["Curitiba", "Marcus", "Paulo", "Cauã"] {
        let who = env.who(name).await;
        assert_eq!(who.user.username, name);
    }
}

/// `DELETE /api/admin/users/{id}`: the person is cut, the login is refused, the name stays
/// reserved, the member list drops them, and the messages they wrote keep a tombstone author.
#[tokio::test]
async fn deleting_an_account_erases_it_and_reserves_the_name() {
    let env = setup().await;
    let owner = env.who("Dono").await;
    env.owner_password(&owner).await;
    let owner = env.relogin("Dono").await;
    let target = env.who("Zeca").await;
    let member = env.who("Tati").await;

    // Something they wrote, to prove the history survives.
    let sala = env
        .channels(&owner)
        .await
        .into_iter()
        .find(|c| c.kind == ChannelKind::Text)
        .expect("no text channel");
    let r = env
        .post(
            &target,
            &format!("/api/channels/{}/messages", sala.id.0),
            json!({ "content": "oi, pessoal" }),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::OK);

    let mut ws = env.ws(&target).await;

    // A plain member cannot delete anybody, and the deletion is Admin+ only.
    let r = env
        .http
        .delete(env.url(&format!("/api/admin/users/{}", target.user.id.0)))
        .bearer_auth(&member.token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
    // Nobody deletes themselves.
    let r = env
        .http
        .delete(env.url(&format!("/api/admin/users/{}", owner.user.id.0)))
        .bearer_auth(&owner.token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), reqwest::StatusCode::BAD_REQUEST);

    let r = env
        .http
        .delete(env.url(&format!("/api/admin/users/{}", target.user.id.0)))
        .bearer_auth(&owner.token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        reqwest::StatusCode::OK,
        "{}",
        r.text().await.unwrap()
    );

    // Told why, then cut.
    let ev = ws
        .wait_for("Moderated", |e| matches!(e, ServerEvent::Moderated { .. }))
        .await;
    match ev {
        ServerEvent::Moderated {
            action: ModAction::Banned { reason },
            ..
        } => assert!(reason.contains("excluída"), "{reason}"),
        other => panic!("expected Banned, got {other:?}"),
    }
    assert!(
        ws.closed().await,
        "the deleted account's socket stayed open"
    );

    // Out of the list, refused at the door with the reason, old token gone.
    assert!(
        !env.members(&owner)
            .await
            .iter()
            .any(|m| m.user.id == target.user.id),
        "the deleted account is still listed"
    );
    let r = env.login_raw("Zeca").await;
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);
    let text = r.text().await.unwrap();
    assert!(text.contains("excluída"), "{text}");
    assert_eq!(
        env.get(&target, "/api/channels").await.status(),
        reqwest::StatusCode::UNAUTHORIZED
    );

    // The name is a tombstone: a newcomer cannot take it, an invite cannot revive it.
    let r = env.login_raw("zeca").await;
    assert_eq!(r.status(), reqwest::StatusCode::FORBIDDEN);

    // What they wrote is still there, under the name the hub gives a deleted account.
    let r = env
        .get(
            &owner,
            &format!("/api/channels/{}/messages?limit=50", sala.id.0),
        )
        .await;
    assert_eq!(r.status(), reqwest::StatusCode::OK);
    let msgs: Vec<Message> = r.json().await.unwrap();
    let mine = msgs
        .iter()
        .find(|m| m.author.id == target.user.id)
        .expect("their message vanished with the account");
    assert_eq!(mine.content, "oi, pessoal");
    assert_eq!(mine.author.username, "Conta excluída");

    // The audit keeps the trail.
    assert!(env
        .audit(&owner)
        .await
        .iter()
        .any(|e| e.action == AUDIT_DELETE_ACCOUNT));
}
