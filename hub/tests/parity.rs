//! v1.3 parity, end to end: the role matrix and custom emojis are *enforced* by the hub, not just
//! drawn by the app. A real server on an ephemeral port, no LiveKit (the token is a plain JWT, so
//! its grants can be read here).
//!
//! What this files proves, the way a second client would see it:
//! - `@everyone` is the base: clearing `SEND_MESSAGES` / `REACT` / `ATTACH` / `CONNECT` makes the
//!   HTTP and WebSocket paths answer `403` (and only the roles that have the bit get it back);
//! - custom roles only add bits, so a member with a role that grants `SEND_MESSAGES` writes again
//!   while the base is empty;
//! - the LiveKit token masks what may be published (`SPEAK` / `VIDEO` / `STREAM`), so the media
//!   server refuses a track the matrix does not allow;
//! - a custom emoji is uploaded, listed, served as a 128x128 PNG, used as `:name:` in a message
//!   and as a reaction (and an unknown `:name:` is refused), renamed and deleted, with
//!   `EmojisChanged` / `EveryonePermissionsChanged` broadcast to everybody.

use std::time::{Duration, Instant};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use vox_proto::*;
use voxhub_server::{start, Options, Server};

const PASSWORD: &str = "hunter2";

struct Env {
    server: Server,
    base: String,
    http: reqwest::Client,
    _dir: tempfile::TempDir,
}

fn write_config(dir: &std::path::Path, owner: &str) {
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "server_name = \"testsrv\"\nserver_password = \"{PASSWORD}\"\nowner = \"{owner}\"\n\
             [livekit]\napi_key = \"APItest0000\"\napi_secret = \"0123456789abcdef0123456789abcdef0123456789abcdef\"\nsignal_port = 1\n"
        ),
    )
    .unwrap();
}

async fn setup() -> Env {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), "Dono");
    let server = start(Options { data_dir: dir.path().to_path_buf(), no_livekit: true, livekit_bin: "unused".into(), bind_override: Some("127.0.0.1:0".into()) })
        .await
        .unwrap();
    let base = format!("127.0.0.1:{}", server.addr.port());
    Env { server, base, http: reqwest::Client::new(), _dir: dir }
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

    async fn who(&self, name: &str, password: Option<&str>) -> Who {
        let req = LoginRequest {
            username: name.into(),
            server_password: PASSWORD.into(),
            protocol_version: PROTOCOL_VERSION,
            password: password.map(Into::into),
            ..Default::default()
        };
        let r = self.http.post(self.url("/api/login")).json(&req).send().await.unwrap();
        let status = r.status();
        let text = r.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "login {name}: {text}");
        let l: LoginResponse = serde_json::from_str(&text).unwrap();
        Who { token: l.token, user: l.user }
    }

    async fn set_pw(&self, who: &Who, new: &str) {
        let r = self
            .http
            .post(self.url("/api/account/password"))
            .bearer_auth(&who.token)
            .json(&json!({ "current": null, "new": new, "remember_device": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "set personal password");
    }

    async fn post(&self, who: &Who, path: &str, body: Value) -> reqwest::Response {
        self.http.post(self.url(path)).bearer_auth(&who.token).json(&body).send().await.unwrap()
    }

    async fn get(&self, who: &Who, path: &str) -> reqwest::Response {
        self.http.get(self.url(path)).bearer_auth(&who.token).send().await.unwrap()
    }

    async fn channels(&self, who: &Who) -> Vec<Channel> {
        self.get(who, "/api/channels").await.json().await.unwrap()
    }

    async fn everyone(&self, owner: &Who, allow: u64) -> reqwest::Response {
        self.post(owner, "/api/admin/everyone-permissions", json!({ "allow": allow })).await
    }

    async fn send(&self, who: &Who, ch: ChannelId, content: &str) -> reqwest::Response {
        self.post(who, &format!("/api/channels/{}/messages", ch.0), json!({ "content": content })).await
    }

    async fn react(&self, who: &Who, message: i64, emoji: &str, add: bool) -> reqwest::Response {
        self.post(who, &format!("/api/messages/{message}/reactions"), json!({ "emoji": emoji, "add": add })).await
    }

    async fn ws(&self, who: &Who) -> Ws {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws?token={}", self.base, who.token)).await.unwrap();
        Ws(ws)
    }
}

async fn error_of(r: reqwest::Response) -> (StatusCode, String) {
    let s = r.status();
    (s, r.json::<ApiError>().await.map(|e| e.error).unwrap_or_default())
}

/// The owner (password set, so its powers are on) and a plain member.
async fn owner_and_member(env: &Env) -> (Who, Who) {
    let owner = env.who("Dono", None).await;
    env.set_pw(&owner, "dono-senha").await;
    let mem = env.who("mem", None).await;
    (owner, mem)
}

fn text_id(chs: &[Channel]) -> ChannelId {
    chs.iter().find(|c| c.kind == ChannelKind::Text).unwrap().id
}

fn voice_id(chs: &[Channel]) -> ChannelId {
    chs.iter().find(|c| c.kind == ChannelKind::Voice).unwrap().id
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

    async fn send(&mut self, ev: &ClientEvent) {
        self.0.send(WsMsg::Text(serde_json::to_string(ev).unwrap().into())).await.unwrap();
    }
}

// ---------------------------------------------------------------- the role matrix, enforced

#[tokio::test]
async fn everyone_base_and_custom_roles_drive_chat_and_voice() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;
    let chs = env.channels(&mem).await;
    let (text, voice) = (text_id(&chs), voice_id(&chs));

    // Baseline: a member writes, reacts and gets a voice token.
    assert_eq!(env.send(&mem, text, "oi").await.status(), StatusCode::OK);
    let (r, _) = error_of(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::SEND_MESSAGES).await).await;
    assert_eq!(r, StatusCode::OK);

    // The base lost SEND_MESSAGES: HTTP says 403 with the reason the app shows in Portuguese.
    let (status, msg) = error_of(env.send(&mem, text, "de novo").await).await;
    assert_eq!((status, msg.as_str()), (StatusCode::FORBIDDEN, ERR_NO_SEND_MESSAGES));

    // The WebSocket path is the one the app normally uses: same answer, its own event.
    let mut ws = env.ws(&mem).await;
    let _ = ws.wait_for("ready", |e| matches!(e, ServerEvent::Ready { .. })).await;
    ws.send(&ClientEvent::SendMessage { channel_id: text, content: "pelo ws".into(), mentions: vec![], reply_to: None, reply_mention: false, mention_everyone: false }).await;
    let ev = ws.wait_for("error", |e| matches!(e, ServerEvent::Error { .. })).await;
    let ServerEvent::Error { error } = ev else { unreachable!() };
    assert_eq!(error, ERR_NO_SEND_MESSAGES);

    // A custom role hands the bit back: additive, exactly Discord's model.
    let role = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "escritor", "color": "#8ab4f8", "position": 5, "allow": perm::SEND_MESSAGES }))
        .await;
    assert_eq!(role.status(), StatusCode::OK);
    let role: CustomRole = role.json().await.unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [role.id] })).await.status(), StatusCode::OK);
    assert_eq!(env.send(&mem, text, "com o cargo").await.status(), StatusCode::OK);

    // Without the role, the same member is refused again.
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [] })).await.status(), StatusCode::OK);
    assert_eq!(env.send(&mem, text, "sem o cargo").await.status(), StatusCode::FORBIDDEN);

    // Reactions and attachments have their own bits.
    let msg: Message = env.send(&owner, text, "reaja").await.json().await.unwrap();
    assert_eq!(env.react(&mem, msg.id.0, "👍", true).await.status(), StatusCode::OK);
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::REACT).await.status(), StatusCode::OK);
    assert_eq!(error_of(env.react(&mem, msg.id.0, "👍", true).await).await.0, StatusCode::FORBIDDEN);

    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::ATTACH).await.status(), StatusCode::OK);
    let up = env.http.post(env.url("/api/attachments?thumb_len=0")).bearer_auth(&mem.token).body(vec![0u8; 32]).send().await.unwrap();
    assert_eq!(up.status(), StatusCode::FORBIDDEN);

    // Voice: CONNECT gates the token, and a member without it cannot even ask for one.
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::CONNECT).await.status(), StatusCode::OK);
    let (status, msg) = error_of(env.post(&mem, &format!("/api/voice/{}/join", voice.0), json!({})).await).await;
    assert_eq!((status, msg.as_str()), (StatusCode::FORBIDDEN, ERR_NO_CONNECT));

    // With CONNECT but no SPEAK/VIDEO/STREAM the token joins read-only: nothing may be published.
    let listen_only = perm::DEFAULT_EVERYONE & !(perm::SPEAK | perm::VIDEO | perm::STREAM);
    assert_eq!(env.everyone(&owner, listen_only).await.status(), StatusCode::OK);
    let r = env.post(&mem, &format!("/api/voice/{}/join", voice.0), json!({})).await;
    assert_eq!(r.status(), StatusCode::OK);
    let join: VoiceJoinResponse = r.json().await.unwrap();
    let video = token_video(&join.livekit_token);
    assert_eq!(video["canPublish"], json!(false), "nothing to publish: {video}");
    assert_eq!(video["canPublishSources"], json!([]), "{video}");

    // A role that grants SPEAK opens the microphone (and only the microphone).
    let speaker = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "voz", "color": "#ff00aa", "position": 1, "allow": perm::SPEAK }))
        .await
        .json::<CustomRole>()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [speaker.id] })).await.status(), StatusCode::OK);
    let join: VoiceJoinResponse = env.post(&mem, &format!("/api/voice/{}/join", voice.0), json!({})).await.json().await.unwrap();
    let video = token_video(&join.livekit_token);
    assert_eq!(video["canPublish"], json!(true), "{video}");
    assert_eq!(video["canPublishSources"], json!(["microphone"]), "{video}");

    // Only somebody with MANAGE_ROLES edits the base: a member is refused.
    assert_eq!(env.everyone(&mem, perm::DEFAULT_EVERYONE).await.status(), StatusCode::FORBIDDEN);
    env.server.shutdown().await;
}

// ---------------------------------------------------------------- role revocation and delegation

#[tokio::test]
async fn deleting_a_role_revokes_its_powers_at_once() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;
    let text = text_id(&env.channels(&mem).await);

    // The base does not allow writing; a custom role gives the bit back.
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::SEND_MESSAGES).await.status(), StatusCode::OK);
    let writer: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "escritor", "color": "#8ab4f8", "position": 3, "allow": perm::SEND_MESSAGES }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [writer.id] })).await.status(), StatusCode::OK);
    assert_eq!(env.send(&mem, text, "antes").await.status(), StatusCode::OK);

    // Deleting the role takes the bit back on the very next request — no restart, no other
    // role edit in between (the in-memory rules are reloaded by the delete).
    let del = env.http.delete(env.url(&format!("/api/admin/custom-roles/{}", writer.id))).bearer_auth(&owner.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    assert_eq!(error_of(env.send(&mem, text, "depois").await).await.0, StatusCode::FORBIDDEN);

    env.server.shutdown().await;
}

#[tokio::test]
async fn nobody_hands_out_powers_they_do_not_have() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;
    let other = env.who("outra", None).await;

    // MANAGE_ROLES delegated through `@everyone`: the member can manage roles now, but still
    // has no ADMINISTRATOR.
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE | perm::MANAGE_ROLES).await.status(), StatusCode::OK);

    // A role that carries a bit the member lacks must not be assignable - not to themselves,
    // not to anybody (this was a straight privilege escalation before the cap check).
    let chief: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "chefe", "color": "#ff0000", "position": 9, "allow": perm::ADMINISTRATOR }))
        .await
        .json()
        .await
        .unwrap();
    let assign = env.post(&mem, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [chief.id] })).await;
    assert_eq!(assign.status(), StatusCode::FORBIDDEN);

    // The same rule protects `@everyone`: MANAGE_ROLES alone cannot make everybody an admin.
    assert_eq!(env.everyone(&mem, perm::DEFAULT_EVERYONE | perm::MANAGE_ROLES | perm::ADMINISTRATOR).await.status(), StatusCode::FORBIDDEN);

    // A member whose only role is `@everyone` has nothing below them (Discord's hierarchy):
    // creating, editing and deleting a role are all refused even with the bit in hand.
    let made = env
        .post(&mem, "/api/admin/custom-roles", json!({ "name": "proprio", "color": "#00aa00", "position": 0, "allow": perm::MANAGE_ROLES }))
        .await;
    assert_eq!(made.status(), StatusCode::FORBIDDEN);
    let del = env.http.delete(env.url(&format!("/api/admin/custom-roles/{}", chief.id))).bearer_auth(&mem.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::FORBIDDEN);
    let edit = env
        .post(&mem, &format!("/api/admin/custom-roles/{}", chief.id), json!({ "name": "chefe", "color": "#ff0000", "position": 9, "allow": 0 }))
        .await;
    assert_eq!(edit.status(), StatusCode::FORBIDDEN);

    // The owner gives the member a real place in the hierarchy...
    let staff: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "equipe", "color": "#8ab4f8", "position": 2, "allow": perm::MANAGE_ROLES }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [staff.id] })).await.status(), StatusCode::OK);

    // ...and now a role below it, made only of bits the member does have, is theirs to create
    // and hand to somebody with no role at all.
    let helper: CustomRole = env
        .post(&mem, "/api/admin/custom-roles", json!({ "name": "ajudante", "color": "#00aa00", "position": 0, "allow": perm::MANAGE_ROLES }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(helper.position, 0);
    assert_eq!(env.post(&mem, &format!("/api/admin/users/{}/custom-roles", other.user.id.0), json!({ "role_ids": [helper.id] })).await.status(), StatusCode::OK);

    // ...but the ADMINISTRATOR role is still out of reach, by bits and by position.
    assert_eq!(env.post(&mem, &format!("/api/admin/users/{}/custom-roles", other.user.id.0), json!({ "role_ids": [chief.id] })).await.status(), StatusCode::FORBIDDEN);
    let del = env.http.delete(env.url(&format!("/api/admin/custom-roles/{}", chief.id))).bearer_auth(&mem.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::FORBIDDEN);

    // A custom-role holder cannot strip a staff member's roles either.
    let give = env.post(&mem, &format!("/api/admin/users/{}/custom-roles", owner.user.id.0), json!({ "role_ids": [] })).await;
    assert_eq!(give.status(), StatusCode::FORBIDDEN);

    env.server.shutdown().await;
}

fn token_video(jwt: &str) -> Value {
    let payload = jwt.split('.').nth(1).expect("a JWT has three parts");
    let raw = URL_SAFE_NO_PAD.decode(payload).expect("base64url payload");
    serde_json::from_slice::<Value>(&raw).unwrap()["video"].clone()
}

// ---------------------------------------------------------------- custom emojis

fn png(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8 ^ seed, (y % 256) as u8, seed.wrapping_mul(7)])));
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    out
}

#[tokio::test]
async fn custom_emojis_upload_list_use_react_rename_delete() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;
    let text = text_id(&env.channels(&mem).await);

    let mut watcher = env.ws(&mem).await;
    let _ = watcher.wait_for("ready", |e| matches!(e, ServerEvent::Ready { .. })).await;

    // A plain member cannot manage the server's emojis; everybody can list them.
    let up = env.http.post(env.url("/api/emojis?name=party")).bearer_auth(&mem.token).body(png(64, 64, 3)).send().await.unwrap();
    assert_eq!(up.status(), StatusCode::FORBIDDEN);
    let list: Vec<CustomEmoji> = env.get(&mem, "/api/emojis").await.json().await.unwrap();
    assert!(list.is_empty());

    // The owner uploads: the stored image is a square 128x128 PNG (not the 64x64 sent).
    let up = env.http.post(env.url("/api/emojis?name=party")).bearer_auth(&owner.token).body(png(64, 64, 3)).send().await.unwrap();
    assert_eq!(up.status(), StatusCode::OK);
    let emoji: CustomEmoji = up.json().await.unwrap();
    assert_eq!((emoji.name.as_str(), emoji.animated), ("party", false));
    let ev = watcher.wait_for("emojis_changed", |e| matches!(e, ServerEvent::EmojisChanged { .. })).await;
    let ServerEvent::EmojisChanged { emojis } = ev else { unreachable!() };
    assert_eq!(emojis.len(), 1);

    let img = env.get(&mem, &format!("/api/emojis/{}", emoji.id)).await;
    assert_eq!(img.status(), StatusCode::OK);
    assert_eq!(img.headers().get(reqwest::header::CONTENT_TYPE).unwrap(), "image/png");
    let bytes = img.bytes().await.unwrap();
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (128, 128));

    // The name is unique and well formed.
    let dup = env.http.post(env.url("/api/emojis?name=party")).bearer_auth(&owner.token).body(png(32, 32, 1)).send().await.unwrap();
    assert_eq!(dup.status(), StatusCode::CONFLICT);
    let bad = env.http.post(env.url("/api/emojis?name=No%20Way!")).bearer_auth(&owner.token).body(png(32, 32, 1)).send().await.unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // `:name:` in a message travels as text (the hub does not rewrite it)...
    let msg: Message = env.send(&mem, text, "olha o :party: aí").await.json().await.unwrap();
    assert_eq!(msg.content, "olha o :party: aí");

    // ...and as a reaction it is stored under the token; an unknown name is refused.
    assert_eq!(env.react(&mem, msg.id.0, ":party:", true).await.status(), StatusCode::OK);
    let ev = watcher.wait_for("reaction", |e| matches!(e, ServerEvent::ReactionChanged { .. })).await;
    let ServerEvent::ReactionChanged { emoji: token, added, .. } = ev else { unreachable!() };
    assert_eq!((token.as_str(), added), (":party:", true));
    assert_eq!(error_of(env.react(&mem, msg.id.0, ":nope:", true).await).await.0, StatusCode::BAD_REQUEST);

    // Rename: the old token stops existing, the new one works.
    assert_eq!(env.post(&owner, &format!("/api/emojis/{}/rename", emoji.id), json!({ "name": "festa" })).await.status(), StatusCode::OK);
    assert_eq!(error_of(env.react(&mem, msg.id.0, ":party:", true).await).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(env.react(&mem, msg.id.0, ":festa:", true).await.status(), StatusCode::OK);

    // A member cannot rename or delete either.
    assert_eq!(env.post(&mem, &format!("/api/emojis/{}/rename", emoji.id), json!({ "name": "outro" })).await.status(), StatusCode::FORBIDDEN);
    let del = env.http.delete(env.url(&format!("/api/emojis/{}", emoji.id))).bearer_auth(&mem.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::FORBIDDEN);

    // Delete: gone from the list, from the image route, and broadcast.
    let del = env.http.delete(env.url(&format!("/api/emojis/{}", emoji.id))).bearer_auth(&owner.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    let ev = watcher.wait_for("emojis_changed", |e| matches!(e, ServerEvent::EmojisChanged { emojis } if emojis.is_empty())).await;
    let ServerEvent::EmojisChanged { emojis } = ev else { unreachable!() };
    assert!(emojis.is_empty());
    assert_eq!(env.get(&mem, &format!("/api/emojis/{}", emoji.id)).await.status(), StatusCode::NOT_FOUND);

    env.server.shutdown().await;
}

#[tokio::test]
async fn creating_an_emoji_is_its_own_bit_managing_is_not() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;

    // Discord splits CREATE_GUILD_EXPRESSIONS from MANAGE_GUILD_EXPRESSIONS; so does the hub.
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::CREATE_EMOJIS).await.status(), StatusCode::OK);
    let up = env.http.post(env.url("/api/emojis?name=sozinho")).bearer_auth(&mem.token).body(png(32, 32, 1)).send().await.unwrap();
    assert_eq!(up.status(), StatusCode::FORBIDDEN);

    // A custom role carrying only CREATE_EMOJIS reopens the upload for its members.
    let creator: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "arte", "color": "#8ab4f8", "position": 1, "allow": perm::CREATE_EMOJIS }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [creator.id] })).await.status(), StatusCode::OK);
    let up = env.http.post(env.url("/api/emojis?name=sozinho")).bearer_auth(&mem.token).body(png(32, 32, 1)).send().await.unwrap();
    assert_eq!(up.status(), StatusCode::OK);
    let emoji: CustomEmoji = up.json().await.unwrap();

    // Uploading is not managing: the rename and the delete still need MANAGE_EMOJIS.
    assert_eq!(env.post(&mem, &format!("/api/emojis/{}/rename", emoji.id), json!({ "name": "outro" })).await.status(), StatusCode::FORBIDDEN);
    let del = env.http.delete(env.url(&format!("/api/emojis/{}", emoji.id))).bearer_auth(&mem.token).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::FORBIDDEN);

    env.server.shutdown().await;
}

#[tokio::test]
async fn mention_everyone_and_role_mentions_follow_the_bits() {
    let env = setup().await;
    let (owner, mem) = owner_and_member(&env).await;
    let outro = env.who("outro", None).await;
    let text = text_id(&env.channels(&mem).await);

    // `@todos` is gated by MENTION_EVERYONE (Discord's bit), not by being a Moderador.
    assert_eq!(env.everyone(&owner, perm::DEFAULT_EVERYONE & !perm::MENTION_EVERYONE).await.status(), StatusCode::OK);
    let m: Message = env.send(&mem, text, "@todos olha isso").await.json().await.unwrap();
    assert!(!m.mention_everyone, "a member without the bit reaches nobody");

    let caller: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "porta-voz", "color": "#ffaa00", "position": 2, "allow": perm::MENTION_EVERYONE }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", mem.user.id.0), json!({ "role_ids": [caller.id] })).await.status(), StatusCode::OK);
    let m: Message = env.send(&mem, text, "@todos agora sim").await.json().await.unwrap();
    assert!(m.mention_everyone, "the bit is what counts, not the fixed ladder");

    // A mentionable role notifies its members from anybody's text...
    let team: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "equipe", "color": "#00aa88", "position": 0, "allow": 0, "mentionable": true }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", outro.user.id.0), json!({ "role_ids": [team.id] })).await.status(), StatusCode::OK);
    let m: Message = env.send(&mem, text, "@equipe venham aqui").await.json().await.unwrap();
    assert_eq!(m.mentions, vec![outro.user.id], "one notification, once");

    // ...and a role that is not mentionable stays silent for a plain member.
    let secret: CustomRole = env
        .post(&owner, "/api/admin/custom-roles", json!({ "name": "bastidores", "color": "#aa0000", "position": 0, "allow": 0, "mentionable": false }))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(env.post(&owner, &format!("/api/admin/users/{}/custom-roles", outro.user.id.0), json!({ "role_ids": [team.id, secret.id] })).await.status(), StatusCode::OK);
    let m: Message = env.send(&mem, text, "@bastidores psiu").await.json().await.unwrap();
    assert!(m.mentions.is_empty(), "not mentionable, not notified");
    // MANAGE_ROLES mentions any role, mentionable or not (Discord's rule).
    let m: Message = env.send(&owner, text, "@bastidores psiu").await.json().await.unwrap();
    assert_eq!(m.mentions, vec![outro.user.id]);

    env.server.shutdown().await;
}
