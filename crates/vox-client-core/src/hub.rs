//! Hub API client: HTTP calls from `vox-proto` plus a self-reconnecting WebSocket that yields
//! [`ServerEvent`]s and accepts [`ClientEvent`]s.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, Message};
use tracing::{debug, info, warn};
use url::Url;
use vox_proto::{
    ApiError, AuditEntry, AvatarResponse, Channel, ChannelAccessRequest, ChannelCategory, ChannelCreateRequest, ChannelId, ChannelKind, ChannelOverride, ChannelRenameRequest, ChannelReorderRequest, CategoryReorderRequest, ClaimOwnerRequest, CustomEmoji, EditChannelRequest, EmojiRenameRequest, EveryonePermissionsRequest, SetActivityRequest, SetChannelCategoryRequest, StructureReorderRequest,
    ClaimOwnerResponse, ClientEvent, E2eeKey, E2eeKeys, E2eePending, E2eeShare, E2eeStatus, E2eeUserKey, E2eeWrapped, HealthResponse, LinkPreview, LoginRequest, LoginResponse, MemberInfo, Message as ChatMessage, MessageId, ModMoveRequest, ModMuteRequest,
    OkResponse, PrivateAccess, BanRequest, KickRequest, CustomRole, CustomRoleRequest, ResetPasswordResponse, Role, ServerEvent, SetBadgesRequest, SetPasswordRequest, SetPasswordResponse, SetRoleRequest, SetUserCustomRolesRequest, TimeoutRequest, TransferOwnerRequest, UserId,
    VoiceJoinResponse, PROTOCOL_VERSION,
};

mod attachments;
mod dms;
mod invites;
mod profile;
mod sounds;
mod stream_preview;
pub use attachments::{AttachmentsReply, SealedUpload, MAX_ATTACHMENT_DOWNLOAD_BYTES, MAX_CLIP_DOWNLOAD_BYTES};
pub use dms::DmsReply;
pub use profile::ProfileReply;
pub use sounds::{HttpStatusError, SoundsReply, MAX_SOUND_DOWNLOAD_BYTES};
pub use stream_preview::{PreviewPicture, StreamPreviewData, StreamPreviewReply, UploadReply, MAX_STREAM_PREVIEW_ANSWER};

/// A thumbnail is at most 400x225 JPEG (a few tens of KB); anything much bigger is not from a
/// hub that follows the contract, and is not loaded.
pub const MAX_PREVIEW_IMAGE_BYTES: usize = 512 * 1024;

/// How the hub answered a link-preview lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewReply {
    /// May be empty (nothing worth showing): see [`LinkPreview::is_empty`].
    Ready(LinkPreview),
    /// `404`: a hub older than link previews has no such route. Quietly means "no previews".
    Unsupported,
    /// `429`: too many fresh lookups just now; try again in a few seconds.
    Busy,
    Failed(String),
}

/// A profile picture is at most a few tens of KB (256x256 JPEG / PNG); a bigger answer is not from a
/// hub that follows the contract, and is not loaded.
pub const MAX_AVATAR_IMAGE_BYTES: usize = 512 * 1024;

/// How the hub answered a profile-picture download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarReply {
    /// The JPEG / PNG bytes.
    Image(Vec<u8>),
    /// `404`: no such picture (an older hub, a removed picture, or a stale version). Not an
    /// error: the client keeps the coloured initial.
    NotFound,
    Failed(String),
}

/// A custom emoji is a 128x128 PNG; anything much bigger is not from a hub that follows the
/// contract, and is not loaded.
pub const MAX_EMOJI_IMAGE_BYTES: usize = 512 * 1024;

/// How the hub answered a custom-emoji image download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmojiReply {
    /// The PNG bytes.
    Image(Vec<u8>),
    /// `404`: the emoji was deleted (messages keep the `:name:` text).
    NotFound,
    Failed(String),
}

/// HTTP client for the hub. Cheap to clone the inner `reqwest::Client`; keep one per server.
pub struct HubClient {
    base: Url,
    http: reqwest::Client,
    token: RwLock<Option<String>>,
}

impl HubClient {
    pub fn new(base: &str) -> Result<Self> {
        let mut base = Url::parse(base).with_context(|| format!("invalid hub url {base:?}"))?;
        if !base.path().ends_with('/') {
            let p = format!("{}/", base.path());
            base.set_path(&p);
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            // The hub closes connections idle for 20 s (v0.6.2+): drop ours first, so a request
            // never goes out on a socket the hub is closing.
            .pool_idle_timeout(Duration::from_secs(15))
            .build()
            .context("build http client")?;
        Ok(Self { base, http, token: RwLock::new(None) })
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn token(&self) -> Option<String> {
        self.token.read().clone()
    }

    pub fn set_token(&self, token: Option<String>) {
        *self.token.write() = token;
    }

    fn url(&self, path: &str) -> Result<Url> {
        self.base.join(path).with_context(|| format!("bad path {path}"))
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder> {
        let token = self.token().ok_or_else(|| anyhow!("not logged in"))?;
        Ok(req.bearer_auth(token))
    }

    async fn parse<T: DeserializeOwned>(what: &str, resp: reqwest::Response) -> Result<T> {
        let status = resp.status();
        if status.is_success() {
            return resp.json::<T>().await.with_context(|| format!("{what}: invalid response body"));
        }
        let body = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<ApiError>(&body).map(|e| e.error).unwrap_or(body);
        bail!("{what} failed: HTTP {status}: {msg}")
    }

    /// `GET /api/health`
    pub async fn health(&self) -> Result<HealthResponse> {
        let resp = self.http.get(self.url("api/health")?).send().await.context("health request")?;
        Self::parse("health", resp).await
    }

    /// `POST /api/login`; stores the session token for later calls.
    pub async fn login(&self, username: &str, server_password: &str) -> Result<LoginResponse> {
        self.login_with(&LoginRequest { username: username.to_string(), server_password: server_password.to_string(), ..Default::default() })
            .await
    }

    /// `POST /api/login` with the item-12 identity fields (personal password, device token).
    /// `protocol_version` is filled in. A name that needs its personal password fails with an
    /// error containing [`vox_proto::ERR_PERSONAL_PASSWORD_REQUIRED`].
    pub async fn login_with(&self, req: &LoginRequest) -> Result<LoginResponse> {
        let mut req = req.clone();
        req.protocol_version = PROTOCOL_VERSION;
        let resp = self.http.post(self.url("api/login")?).json(&req).send().await.context("login request")?;
        let login: LoginResponse = Self::parse("login", resp).await?;
        self.set_token(Some(login.token.clone()));
        info!(
            user = %login.user.username,
            user_id = %login.user.id,
            role = ?login.user.role,
            server = %login.server_name,
            device_token = login.device_token.is_some(),
            "logged in to hub"
        );
        Ok(login)
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, what: &str, path: &str, body: &B) -> Result<T> {
        let resp = self.auth(self.http.post(self.url(path)?))?.json(body).send().await.with_context(|| format!("{what} request"))?;
        Self::parse(what, resp).await
    }

    async fn put<B: Serialize, T: DeserializeOwned>(&self, what: &str, path: &str, body: &B) -> Result<T> {
        let resp = self.auth(self.http.put(self.url(path)?))?.json(body).send().await.with_context(|| format!("{what} request"))?;
        Self::parse(what, resp).await
    }

    async fn get<T: DeserializeOwned>(&self, what: &str, url: Url) -> Result<T> {
        let resp = self.auth(self.http.get(url))?.send().await.with_context(|| format!("{what} request"))?;
        Self::parse(what, resp).await
    }

    /// Like [`Self::parse`], but a `404` is an answer (`None`) instead of an error: it is how an
    /// older hub says it has no such route, and how the key directory says "nothing stored".
    async fn parse_opt<T: DeserializeOwned>(what: &str, resp: reqwest::Response) -> Result<Option<T>> {
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::parse(what, resp).await.map(Some)
    }

    async fn get_opt<T: DeserializeOwned>(&self, what: &str, path: &str) -> Result<Option<T>> {
        let resp = self.auth(self.http.get(self.url(path)?))?.send().await.with_context(|| format!("{what} request"))?;
        Self::parse_opt(what, resp).await
    }

    async fn put_opt<B: Serialize, T: DeserializeOwned>(&self, what: &str, path: &str, body: &B) -> Result<Option<T>> {
        let resp = self.auth(self.http.put(self.url(path)?))?.json(body).send().await.with_context(|| format!("{what} request"))?;
        Self::parse_opt(what, resp).await
    }

    // ---- v1.9: end-to-end encryption key directory (see `vox_proto::e2ee`)

    /// `GET /api/e2ee` (`None` on an older hub).
    pub async fn e2ee_status(&self) -> Result<Option<E2eeStatus>> {
        self.get_opt("e2ee status", "api/e2ee").await
    }

    /// `PUT /api/e2ee/me`
    pub async fn e2ee_put_key(&self, key: &str) -> Result<Option<E2eeStatus>> {
        self.put_opt("e2ee key", "api/e2ee/me", &E2eeKey { key: key.to_string() }).await
    }

    /// `GET /api/e2ee/users/{id}` (`None`: that person never uploaded a key, or an older hub).
    pub async fn e2ee_user_key(&self, user: UserId) -> Result<Option<E2eeUserKey>> {
        self.get_opt("e2ee user key", &format!("api/e2ee/users/{}", user.0)).await
    }

    /// `GET /api/e2ee/share` (`None`: no wrap for us yet).
    pub async fn e2ee_share(&self) -> Result<Option<E2eeShare>> {
        self.get_opt("e2ee share", "api/e2ee/share").await
    }

    /// `PUT /api/e2ee/enable`
    pub async fn e2ee_enable(&self, wrapped: &str, key_id: u64) -> Result<Option<E2eeStatus>> {
        let body = E2eeWrapped { wrapped: wrapped.to_string(), key_id };
        self.put_opt("e2ee enable", "api/e2ee/enable", &body).await
    }

    /// `PUT /api/e2ee/rotate`: a new key generation (drops every wrap; the caller's starts it).
    pub async fn e2ee_rotate(&self, wrapped: &str, key_id: u64) -> Result<Option<E2eeStatus>> {
        let body = E2eeWrapped { wrapped: wrapped.to_string(), key_id };
        self.put_opt("e2ee rotate", "api/e2ee/rotate", &body).await
    }

    /// `PUT /api/e2ee/share/{id}`
    pub async fn e2ee_put_share(&self, user: UserId, wrapped: &str, key_id: u64) -> Result<Option<E2eeStatus>> {
        let body = E2eeWrapped { wrapped: wrapped.to_string(), key_id };
        self.put_opt("e2ee share", &format!("api/e2ee/share/{}", user.0), &body).await
    }

    /// `GET /api/e2ee/pending` (`None` without permission or on an older hub).
    pub async fn e2ee_pending(&self) -> Result<Option<E2eePending>> {
        self.get_opt("e2ee pending", "api/e2ee/pending").await
    }

    /// `GET /api/e2ee/keys` (`None` on an older hub).
    pub async fn e2ee_keys(&self) -> Result<Option<E2eeKeys>> {
        self.get_opt("e2ee keys", "api/e2ee/keys").await
    }

    /// `DELETE /api/e2ee/share`: drop the wrap of this account (`None` on an older hub).
    pub async fn e2ee_forget_share(&self) -> Result<Option<E2eeStatus>> {
        let resp = self.auth(self.http.delete(self.url("api/e2ee/share")?))?.send().await.context("e2ee forget request")?;
        Self::parse_opt("e2ee forget", resp).await
    }

    // ---- item 12: my account, moderation, administration (see `vox_proto` for the rules)

    /// `POST /api/account/password`
    pub async fn set_password(&self, req: &SetPasswordRequest) -> Result<SetPasswordResponse> {
        self.post("set password", "api/account/password", req).await
    }

    /// `POST /api/mod/users/{id}/mute`
    pub async fn mod_mute(&self, user: UserId, muted: bool) -> Result<()> {
        self.post::<_, OkResponse>("server mute", &format!("api/mod/users/{user}/mute"), &ModMuteRequest { muted, stream_muted: false }).await.map(|_| ())
    }

    /// `POST /api/mod/users/{id}/disconnect`
    pub async fn mod_disconnect(&self, user: UserId) -> Result<()> {
        self.post::<_, OkResponse>("disconnect", &format!("api/mod/users/{user}/disconnect"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `POST /api/mod/users/{id}/move`
    pub async fn mod_move(&self, user: UserId, channel_id: ChannelId) -> Result<()> {
        self.post::<_, OkResponse>("move", &format!("api/mod/users/{user}/move"), &ModMoveRequest { channel_id }).await.map(|_| ())
    }

    /// `POST /api/mod/users/{id}/stop-stream`
    pub async fn mod_stop_stream(&self, user: UserId) -> Result<()> {
        self.post::<_, OkResponse>("stop stream", &format!("api/mod/users/{user}/stop-stream"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `POST /api/messages/{id}/delete`
    pub async fn delete_message(&self, id: MessageId) -> Result<()> {
        self.post::<_, OkResponse>("delete message", &format!("api/messages/{id}/delete"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `GET /api/admin/users`
    pub async fn admin_users(&self) -> Result<Vec<MemberInfo>> {
        self.get("members", self.url("api/admin/users")?).await
    }

    /// `POST /api/admin/users/{id}/role`
    pub async fn set_role(&self, user: UserId, role: Role) -> Result<()> {
        self.post::<_, OkResponse>("set role", &format!("api/admin/users/{user}/role"), &SetRoleRequest { role }).await.map(|_| ())
    }

    /// `PUT /api/admin/users/{id}/badges` (v1.1): replace their manual badge grants. The
    /// hub drops bits it does not know and keeps the automatic rules on top.
    pub async fn set_badges(&self, user: UserId, flags: u64) -> Result<()> {
        self.put::<_, OkResponse>("set badges", &format!("api/admin/users/{user}/badges"), &SetBadgesRequest { flags }).await.map(|_| ())
    }

    /// `POST /api/admin/users/{id}/ban` (v1.1): out until an unban.
    pub async fn ban_user(&self, user: UserId, reason: &str) -> Result<()> {
        self.post::<_, OkResponse>("ban", &format!("api/admin/users/{user}/ban"), &BanRequest { reason: reason.to_owned() }).await.map(|_| ())
    }

    /// `POST /api/admin/users/{id}/unban` (v1.1).
    pub async fn unban_user(&self, user: UserId) -> Result<()> {
        self.post::<_, OkResponse>("unban", &format!("api/admin/users/{user}/unban"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `POST /api/mod/users/{id}/kick` (v1.1, Discord parity): the person is out — told why while
    /// their socket can still hear it — but the account stays: a new invite brings them back.
    pub async fn kick_user(&self, user: UserId, reason: &str) -> Result<()> {
        self.post::<_, OkResponse>("kick", &format!("api/mod/users/{user}/kick"), &KickRequest { reason: reason.to_owned() }).await.map(|_| ())
    }

    /// `POST /api/mod/users/{id}/timeout` (v1.1, Discord parity): silence for `minutes` minutes
    /// ([`vox_proto::TIMEOUT_MINUTES_MIN`] to [`vox_proto::TIMEOUT_MINUTES_MAX`]); the cut ends by
    /// itself when the time passes. The call's label says "silence" on purpose: the app's error
    /// mapper reads the word "timeout" as "the link gave up", and a transport failure here is a
    /// dead hub, not a slow one — the HTTP status branches answer before the label is ever shown.
    pub async fn timeout_user(&self, user: UserId, minutes: u64, reason: &str) -> Result<()> {
        self.post::<_, OkResponse>("silence", &format!("api/mod/users/{user}/timeout"), &TimeoutRequest { minutes, reason: reason.to_owned() }).await.map(|_| ())
    }

    /// `DELETE /api/admin/users/{id}` (v2.0): erase the account for good. The name stays
    /// reserved (nobody registers it again) and the messages keep their author.
    pub async fn delete_user(&self, user: UserId) -> Result<()> {
        let resp = self.auth(self.http.delete(self.url(&format!("api/admin/users/{user}"))?))?.send().await.context("delete account request")?;
        Self::parse("delete account", resp).await.map(|_: OkResponse| ())
    }

    /// `GET /api/admin/custom-roles` (v1.1): the editor's list.
    pub async fn custom_roles(&self) -> Result<Vec<CustomRole>> {
        self.get("custom roles", self.url("api/admin/custom-roles")?).await
    }

    /// `POST /api/admin/custom-roles` (v1.1): create, returns it with the id.
    pub async fn create_custom_role(&self, req: &CustomRoleRequest) -> Result<CustomRole> {
        self.post("create custom role", "api/admin/custom-roles", req).await
    }

    /// `POST /api/admin/custom-roles/{id}` (v1.1): edit everything about one role.
    pub async fn update_custom_role(&self, id: i64, req: &CustomRoleRequest) -> Result<()> {
        self.post::<_, OkResponse>("update custom role", &format!("api/admin/custom-roles/{id}"), req).await.map(|_| ())
    }

    /// `DELETE /api/admin/custom-roles/{id}` (v1.1).
    pub async fn delete_custom_role(&self, id: i64) -> Result<()> {
        let resp = self.auth(self.http.delete(self.url(&format!("api/admin/custom-roles/{id}"))?))?.send().await.context("delete custom role request")?;
        Self::parse("delete custom role", resp).await.map(|_: OkResponse| ())
    }

    /// `POST /api/admin/users/{id}/custom-roles` (v1.1): the member's whole set at once.
    pub async fn set_custom_roles(&self, user: UserId, role_ids: &[i64]) -> Result<()> {
        self.post::<_, OkResponse>("set custom roles", &format!("api/admin/users/{user}/custom-roles"), &SetUserCustomRolesRequest { role_ids: role_ids.to_vec() }).await.map(|_| ())
    }

    // ---- custom emojis and the `@everyone` base (v1.2)

    /// `GET /api/emojis`: the server's emoji list.
    pub async fn list_emojis(&self) -> Result<Vec<CustomEmoji>> {
        self.get("emojis", self.url("api/emojis")?).await
    }

    /// `POST /api/emojis?name=...`: the image file as it is. The hub crops to 128x128 PNG.
    pub async fn upload_emoji(&self, name: &str, file: Vec<u8>) -> Result<CustomEmoji> {
        let mut url = self.url("api/emojis")?;
        url.query_pairs_mut().append_pair("name", name);
        let req = self.auth(self.http.post(url))?.timeout(Duration::from_secs(60)).body(file);
        let resp = req.send().await.context("emoji upload request")?;
        Self::parse("upload emoji", resp).await
    }

    /// `POST /api/emojis/{id}/rename`.
    pub async fn rename_emoji(&self, id: i64, name: &str) -> Result<()> {
        self.post::<_, OkResponse>("rename emoji", &format!("api/emojis/{id}/rename"), &EmojiRenameRequest { name: name.to_owned() }).await.map(|_| ())
    }

    /// `DELETE /api/emojis/{id}`.
    pub async fn delete_emoji(&self, id: i64) -> Result<()> {
        let resp = self.auth(self.http.delete(self.url(&format!("api/emojis/{id}"))?))?.send().await.context("delete emoji request")?;
        Self::parse("delete emoji", resp).await.map(|_: OkResponse| ())
    }

    /// `GET /api/emojis/{id}`: the stored PNG.
    pub async fn emoji_image(&self, id: i64) -> EmojiReply {
        let url = match self.url(&format!("api/emojis/{id}")) {
            Ok(u) => u,
            Err(e) => return EmojiReply::Failed(format!("{e:#}")),
        };
        let req = match self.auth(self.http.get(url)) {
            Ok(r) => r,
            Err(e) => return EmojiReply::Failed(format!("{e:#}")),
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return EmojiReply::Failed(format!("emoji request: {e}")),
        };
        match resp.status().as_u16() {
            404 => EmojiReply::NotFound,
            s if (200..300).contains(&s) => {
                if resp.content_length().is_some_and(|n| n > MAX_EMOJI_IMAGE_BYTES as u64) {
                    return EmojiReply::Failed("emoji too large".into());
                }
                match resp.bytes().await {
                    Ok(b) if b.len() <= MAX_EMOJI_IMAGE_BYTES => EmojiReply::Image(b.to_vec()),
                    Ok(_) => EmojiReply::Failed("emoji too large".into()),
                    Err(e) => EmojiReply::Failed(format!("emoji body: {e}")),
                }
            }
            s => EmojiReply::Failed(format!("emoji: HTTP {s}")),
        }
    }

    /// `POST /api/admin/everyone-permissions`: the new `@everyone` base mask.
    pub async fn set_everyone_permissions(&self, allow: u64) -> Result<()> {
        self.post::<_, OkResponse>("everyone permissions", "api/admin/everyone-permissions", &EveryonePermissionsRequest { allow }).await.map(|_| ())
    }

    /// `POST /api/admin/users/{id}/reset-password` (owner only)
    pub async fn reset_password(&self, user: UserId) -> Result<ResetPasswordResponse> {
        self.post("reset password", &format!("api/admin/users/{user}/reset-password"), &serde_json::json!({})).await
    }

    /// `POST /api/owner/claim`: take a server that has no owner with the code its console shows.
    pub async fn claim_owner(&self, code: &str) -> Result<ClaimOwnerResponse> {
        self.post("claim server", "api/owner/claim", &ClaimOwnerRequest { code: code.to_string() }).await
    }

    /// `POST /api/admin/transfer-owner` (owner only)
    pub async fn transfer_owner(&self, user: UserId) -> Result<()> {
        self.post::<_, OkResponse>("transfer ownership", "api/admin/transfer-owner", &TransferOwnerRequest { user_id: user }).await.map(|_| ())
    }

    /// `GET /api/admin/audit?before=&limit=` (newest first)
    pub async fn audit_log(&self, before: Option<i64>, limit: u32) -> Result<Vec<AuditEntry>> {
        let mut url = self.url("api/admin/audit")?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(b) = before {
                q.append_pair("before", &b.to_string());
            }
            q.append_pair("limit", &limit.clamp(1, 200).to_string());
        }
        self.get("audit log", url).await
    }

    /// `POST /api/admin/channels` (v0.9: `private` makes it private from the start; v1.1: created
    /// inside `category` when given).
    pub async fn create_channel(&self, name: &str, kind: ChannelKind, private: Option<PrivateAccess>, category: Option<ChannelId>) -> Result<Channel> {
        self.post("create channel", "api/admin/channels", &ChannelCreateRequest { name: name.to_string(), kind, private, category_id: category }).await
    }

    /// `POST /api/admin/channels/{id}/access` (v0.9): private with this list, or public (`None`).
    pub async fn set_channel_access(&self, id: ChannelId, private: Option<PrivateAccess>) -> Result<()> {
        self.post::<_, OkResponse>("channel access", &format!("api/admin/channels/{id}/access"), &ChannelAccessRequest { private }).await.map(|_| ())
    }

    /// `GET /api/admin/channels/{id}/overrides` (v1.3, Discord parity): the channel's permission
    /// overwrites — the `@everyone` / role / member entries that change the server-wide base on one
    /// channel. Works for categories too (they share the id counter). Needs `MANAGE_ROLES`.
    pub async fn channel_overrides(&self, id: ChannelId) -> Result<Vec<ChannelOverride>> {
        self.get("channel overrides", self.url(&format!("api/admin/channels/{id}/overrides"))?).await
    }

    /// `PUT /api/admin/channels/{id}/overrides` (v1.3): replaces the channel's whole overwrite set.
    /// The hub refuses a bit the caller does not have, so the editor only offers what `my_mask` grants.
    pub async fn set_channel_overrides(&self, id: ChannelId, overrides: &[ChannelOverride]) -> Result<()> {
        // `put` wants a sized body; the slice is copied into a Vec for the wire.
        let body: Vec<ChannelOverride> = overrides.to_vec();
        self.put::<_, OkResponse>("channel overrides", &format!("api/admin/channels/{id}/overrides"), &body).await.map(|_| ())
    }

    /// `POST /api/admin/channels/{id}/rename`
    pub async fn rename_channel(&self, id: ChannelId, name: &str) -> Result<()> {
        self.post::<_, OkResponse>("rename channel", &format!("api/admin/channels/{id}/rename"), &ChannelRenameRequest { name: name.to_string() })
            .await
            .map(|_| ())
    }

    /// `POST /api/admin/channels/{id}/delete`
    pub async fn delete_channel(&self, id: ChannelId) -> Result<()> {
        self.post::<_, OkResponse>("delete channel", &format!("api/admin/channels/{id}/delete"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `POST /api/admin/channels/reorder`
    pub async fn reorder_channels(&self, ids: Vec<ChannelId>) -> Result<()> {
        self.post::<_, OkResponse>("reorder channels", "api/admin/channels/reorder", &ChannelReorderRequest { ids }).await.map(|_| ())
    }

    /// v1.1: `POST /api/admin/channels/{id}/category` — put a channel in a category
    /// (`None` = standalone again).
    pub async fn set_channel_category(&self, id: ChannelId, category: Option<ChannelId>) -> Result<()> {
        self.post::<_, OkResponse>("channel category", &format!("api/admin/channels/{id}/category"), &SetChannelCategoryRequest { category_id: category }).await.map(|_| ())
    }

    /// v1.2: `POST /api/admin/channels/{id}` — edit a channel. Every field is optional and only
    /// what is present changes, so a request that carries just the topic leaves the name alone.
    /// `bitrate` and `user_limit` mean something on a voice channel only (an older hub ignores
    /// them everywhere).
    pub async fn edit_channel(&self, id: ChannelId, req: &EditChannelRequest) -> Result<()> {
        self.post::<_, OkResponse>("edit channel", &format!("api/admin/channels/{id}"), req).await.map(|_| ())
    }

    /// v1.2: `POST /api/admin/structure` — the whole sidebar order in one batch: the top level
    /// (categories and standalone channels, interleaved) plus the channels inside each category.
    /// This is what the drag & drop sends: one transaction, so moving a standalone channel no
    /// longer rewrites every category's position.
    pub async fn reorder_structure(&self, req: &StructureReorderRequest) -> Result<()> {
        self.post::<_, OkResponse>("reorder structure", "api/admin/structure", req).await.map(|_| ())
    }

    /// v1.1: `POST /api/admin/categories` — create a channel category.
    pub async fn create_category(&self, name: &str, color: &str, position: i32) -> Result<ChannelCategory> {
        self.post::<_, ChannelCategory>("create category", "api/admin/categories", &serde_json::json!({ "name": name, "color": color, "position": position })).await
    }

    /// v1.2: `POST /api/admin/categories/{id}` — edit one category's name and colour (the
    /// context menu's "Editar categoria"). The position goes along untouched: the sidebar's
    /// drag & drop owns the order, and the hub's own `update_category` keeps what it is given.
    pub async fn update_category(&self, cat: &ChannelCategory) -> Result<()> {
        self.post::<_, OkResponse>("update category", &format!("api/admin/categories/{}", cat.id), cat).await.map(|_| ())
    }

    /// v1.2: `PUT /api/me/activity` — "I am playing `name`". The hub stamps `started_at_ms`
    /// (every viewer reads the same clock) and tells everybody through `PresenceChanged`, but
    /// only when the name actually changes.
    pub async fn set_activity(&self, name: &str) -> Result<()> {
        self.put::<_, OkResponse>("set activity", "api/me/activity", &SetActivityRequest { name: name.to_string() }).await.map(|_| ())
    }

    /// v1.2: `DELETE /api/me/activity` — the game was closed: nothing playing anymore.
    pub async fn clear_activity(&self) -> Result<()> {
        let resp = self.auth(self.http.delete(self.url("api/me/activity")?))?.send().await.context("clear activity request")?;
        Self::parse("clear activity", resp).await.map(|_: OkResponse| ())
    }

    /// v1.1: `DELETE /api/admin/categories/{id}` — its channels become standalone.
    pub async fn delete_category(&self, id: ChannelId) -> Result<()> {
        let resp = self.auth(self.http.delete(self.url(&format!("api/admin/categories/{id}"))?))?.send().await.context("delete category request")?;
        Self::parse("delete category", resp).await.map(|_: OkResponse| ())
    }

    /// v1.2: `POST /api/admin/categories/reorder` — the sidebar's categories in their new
    /// order (every category id exactly once).
    pub async fn reorder_categories(&self, ids: Vec<ChannelId>) -> Result<()> {
        self.post::<_, OkResponse>("reorder categories", "api/admin/categories/reorder", &CategoryReorderRequest { ids }).await.map(|_| ())
    }

    /// `GET /api/channels`
    pub async fn channels(&self) -> Result<Vec<Channel>> {
        let resp = self.auth(self.http.get(self.url("api/channels")?))?.send().await.context("channels request")?;
        Self::parse("channels", resp).await
    }

    /// `GET /api/channels/{id}/messages?before=&limit=` (newest first).
    pub async fn messages(&self, channel: ChannelId, before: Option<MessageId>, limit: u32) -> Result<Vec<ChatMessage>> {
        let mut url = self.url(&format!("api/channels/{channel}/messages"))?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(b) = before {
                q.append_pair("before", &b.to_string());
            }
            q.append_pair("limit", &limit.min(100).to_string());
        }
        let resp = self.auth(self.http.get(url))?.send().await.context("messages request")?;
        Self::parse("messages", resp).await
    }

    /// `GET /api/link-preview?url=`
    pub async fn link_preview(&self, page_url: &str) -> PreviewReply {
        let req = match self.url("api/link-preview").and_then(|mut u| {
            u.query_pairs_mut().append_pair("url", page_url);
            self.auth(self.http.get(u))
        }) {
            Ok(r) => r,
            Err(e) => return PreviewReply::Failed(format!("{e:#}")),
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return PreviewReply::Failed(format!("link preview request: {e}")),
        };
        match resp.status().as_u16() {
            404 => PreviewReply::Unsupported,
            429 => PreviewReply::Busy,
            s if (200..300).contains(&s) => match resp.json::<LinkPreview>().await {
                Ok(p) => PreviewReply::Ready(p),
                Err(e) => PreviewReply::Failed(format!("link preview: invalid response body: {e}")),
            },
            s => PreviewReply::Failed(format!("link preview: HTTP {s}")),
        }
    }

    /// `GET /api/link-preview/image?url=`: the thumbnail's JPEG bytes (`None`: there is none, or
    /// it could not be loaded).
    pub async fn link_preview_image(&self, page_url: &str) -> Option<Vec<u8>> {
        let mut u = self.url("api/link-preview/image").ok()?;
        u.query_pairs_mut().append_pair("url", page_url);
        let resp = self.auth(self.http.get(u)).ok()?.send().await.ok()?;
        if !resp.status().is_success() || resp.content_length().is_some_and(|n| n > MAX_PREVIEW_IMAGE_BYTES as u64) {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        (bytes.len() <= MAX_PREVIEW_IMAGE_BYTES).then(|| bytes.to_vec())
    }

    // ---- profile pictures (see `vox_proto` for the rules)

    /// `PUT /api/me/avatar`: the picture file as it is. The hub crops, resizes and re-encodes it.
    pub async fn set_avatar(&self, file: Vec<u8>) -> Result<AvatarResponse> {
        let req = self.auth(self.http.put(self.url("api/me/avatar")?))?.timeout(Duration::from_secs(60)).body(file);
        let resp = req.send().await.context("set avatar request")?;
        Self::parse("set avatar", resp).await
    }

    /// `DELETE /api/me/avatar`
    pub async fn clear_avatar(&self) -> Result<AvatarResponse> {
        let resp = self.auth(self.http.delete(self.url("api/me/avatar")?))?.send().await.context("clear avatar request")?;
        Self::parse("clear avatar", resp).await
    }

    /// `POST /api/mod/users/{id}/remove-avatar`
    pub async fn mod_remove_avatar(&self, user: UserId) -> Result<()> {
        self.post::<_, OkResponse>("remove avatar", &format!("api/mod/users/{user}/remove-avatar"), &serde_json::json!({})).await.map(|_| ())
    }

    /// `GET /api/users/{id}/avatar?size=&v=`: `size` is 64 or 256, `version` is `User::avatar`.
    pub async fn avatar_image(&self, user: UserId, size: u32, version: &str) -> AvatarReply {
        let url = match self.url(&format!("api/users/{user}/avatar")) {
            Ok(mut u) => {
                u.query_pairs_mut().append_pair("size", &size.to_string()).append_pair("v", version);
                u
            }
            Err(e) => return AvatarReply::Failed(format!("{e:#}")),
        };
        let req = match self.auth(self.http.get(url)) {
            Ok(r) => r,
            Err(e) => return AvatarReply::Failed(format!("{e:#}")),
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return AvatarReply::Failed(format!("avatar request: {e}")),
        };
        match resp.status().as_u16() {
            404 => AvatarReply::NotFound,
            s if (200..300).contains(&s) => {
                if resp.content_length().is_some_and(|n| n > MAX_AVATAR_IMAGE_BYTES as u64) {
                    return AvatarReply::Failed("avatar too large".into());
                }
                match resp.bytes().await {
                    Ok(b) if b.len() <= MAX_AVATAR_IMAGE_BYTES => AvatarReply::Image(b.to_vec()),
                    Ok(_) => AvatarReply::Failed("avatar too large".into()),
                    Err(e) => AvatarReply::Failed(format!("avatar body: {e}")),
                }
            }
            s => AvatarReply::Failed(format!("avatar: HTTP {s}")),
        }
    }

    /// `POST /api/voice/{channel_id}/join`
    pub async fn voice_join(&self, channel: ChannelId) -> Result<VoiceJoinResponse> {
        let url = self.url(&format!("api/voice/{channel}/join"))?;
        let resp = self.auth(self.http.post(url))?.send().await.context("voice join request")?;
        Self::parse("voice join", resp).await
    }

    /// `ws(s)://host/ws` — no query string. The session token goes in the opening handshake's
    /// `Authorization` header (see [`HubClient::ws_request`]), so it never lands in a URL, a
    /// proxy access log or a `Referer`.
    pub fn ws_url(&self) -> Result<Url> {
        self.token().ok_or_else(|| anyhow!("not logged in"))?;
        let mut url = self.url("ws")?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| anyhow!("cannot convert hub url to websocket url"))?;
        url.set_query(None);
        Ok(url)
    }

    /// The WebSocket opening handshake: [`HubClient::ws_url`] plus
    /// `Authorization: Bearer <session token>`.
    pub fn ws_request(&self) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::{header, HeaderValue};
        let token = self.token().ok_or_else(|| anyhow!("not logged in"))?;
        let mut req = self.ws_url()?.as_str().into_client_request()?;
        let bearer = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| anyhow!("session token has characters a header cannot carry"))?;
        req.headers_mut().insert(header::AUTHORIZATION, bearer);
        Ok(req)
    }

    /// Start the event WebSocket (reconnects with exponential backoff until the returned
    /// receiver or sender is dropped).
    pub fn connect_events(&self) -> Result<(HubSender, mpsc::Receiver<HubEvent>)> {
        let req = self.ws_request()?;
        let (out_tx, out_rx) = mpsc::channel::<ClientEvent>(64);
        let (ev_tx, ev_rx) = mpsc::channel::<HubEvent>(256);
        tokio::spawn(ws_loop(req, out_rx, ev_tx));
        Ok((HubSender { tx: out_tx }, ev_rx))
    }
}

/// What the WS task reports. (`Server` is big since v0.8's message fields; events are handled one
/// at a time, never kept in bulk, so it is not boxed.)
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum HubEvent {
    Connected,
    Disconnected { reason: String },
    /// The hub rejected our session token; the caller must log in again.
    AuthFailed,
    Server(ServerEvent),
}

/// Sends [`ClientEvent`]s over the (re)connecting socket. Events queue while disconnected.
#[derive(Clone)]
pub struct HubSender {
    tx: mpsc::Sender<ClientEvent>,
}

impl HubSender {
    pub fn send(&self, ev: ClientEvent) -> Result<()> {
        self.tx.try_send(ev).map_err(|e| anyhow!("hub send queue: {e}"))
    }
}

/// Exponential backoff with jitter: base * 2^n capped at max, +0..25% jitter.
#[derive(Debug, Clone)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
    seed: u64,
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            | 1;
        Self { base, max, attempt: 0, seed }
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn next_delay(&mut self) -> Duration {
        let exp = self.base.saturating_mul(1u32 << self.attempt.min(16));
        let capped = exp.min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        // xorshift64
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let jitter = capped.mul_f64((self.seed % 1000) as f64 / 4000.0);
        capped + jitter
    }
}

const PING_EVERY: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(65);

async fn ws_loop(
    req: tokio_tungstenite::tungstenite::http::Request<()>,
    mut out_rx: mpsc::Receiver<ClientEvent>,
    ev_tx: mpsc::Sender<HubEvent>,
) {
    let mut backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
    let safe_url = {
        let mut u = req.uri().to_string();
        if let Some(i) = u.find('?') {
            u.truncate(i);
        }
        u
    };
    loop {
        let attempt = tokio::select! {
            r = tokio_tungstenite::connect_async(req.clone()) => r,
            _ = ev_tx.closed() => return,
        };
        match attempt {
            Ok((ws, _resp)) => {
                info!(url = %safe_url, "hub websocket connected");
                if ev_tx.send(HubEvent::Connected).await.is_err() {
                    return;
                }
                let started = Instant::now();
                let outcome = run_session(ws, &mut out_rx, &ev_tx).await;
                match outcome {
                    SessionEnd::Shutdown => return,
                    SessionEnd::Lost(reason) => {
                        warn!(reason = %reason, connected_for_s = started.elapsed().as_secs(), "hub websocket lost");
                        if started.elapsed() > Duration::from_secs(30) {
                            backoff.reset();
                        }
                        if ev_tx.send(HubEvent::Disconnected { reason }).await.is_err() {
                            return;
                        }
                    }
                }
            }
            Err(tungstenite::Error::Http(resp)) if resp.status().as_u16() == 401 || resp.status().as_u16() == 403 => {
                warn!(status = %resp.status(), "hub rejected websocket session token");
                let _ = ev_tx.send(HubEvent::AuthFailed).await;
                return;
            }
            Err(e) => {
                debug!(error = %e, "hub websocket connect failed");
            }
        }
        let delay = backoff.next_delay();
        info!(retry_in_ms = delay.as_millis() as u64, "hub websocket reconnecting");
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = ev_tx.closed() => return,
        }
    }
}

enum SessionEnd {
    Shutdown,
    Lost(String),
}

async fn run_session<S>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    out_rx: &mut mpsc::Receiver<ClientEvent>,
    ev_tx: &mpsc::Sender<HubEvent>,
) -> SessionEnd
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = ws.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut nonce = 0u64;
    let mut last_rx = Instant::now();
    loop {
        tokio::select! {
            msg = stream.next() => {
                let Some(msg) = msg else { return SessionEnd::Lost("stream ended".into()) };
                let msg = match msg {
                    Ok(m) => m,
                    Err(e) => return SessionEnd::Lost(format!("read error: {e}")),
                };
                last_rx = Instant::now();
                match msg {
                    Message::Text(text) => match serde_json::from_str::<ServerEvent>(text.as_str()) {
                        Ok(ev) => {
                            if ev_tx.send(HubEvent::Server(ev)).await.is_err() {
                                return SessionEnd::Shutdown;
                            }
                        }
                        Err(e) => warn!(error = %e, len = text.len(), "unparseable hub event"),
                    },
                    Message::Close(frame) => {
                        return SessionEnd::Lost(format!("closed by hub: {frame:?}"));
                    }
                    _ => {}
                }
            }
            out = out_rx.recv() => {
                let Some(ev) = out else {
                    let _ = sink.send(Message::Close(None)).await;
                    return SessionEnd::Shutdown;
                };
                let json = match serde_json::to_string(&ev) {
                    Ok(j) => j,
                    Err(e) => { warn!(error = %e, "cannot serialise client event"); continue; }
                };
                if let Err(e) = sink.send(Message::text(json)).await {
                    return SessionEnd::Lost(format!("write error: {e}"));
                }
            }
            _ = ping.tick() => {
                if last_rx.elapsed() > IDLE_TIMEOUT {
                    return SessionEnd::Lost("no traffic from hub (timeout)".into());
                }
                nonce += 1;
                let json = serde_json::to_string(&ClientEvent::Ping { nonce }).unwrap_or_default();
                if let Err(e) = sink.send(Message::text(json)).await {
                    return SessionEnd::Lost(format!("ping write error: {e}"));
                }
            }
            _ = ev_tx.closed() => return SessionEnd::Shutdown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        let mut b = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
        let d0 = b.next_delay();
        assert!(d0 >= Duration::from_millis(500) && d0 <= Duration::from_millis(625));
        let d1 = b.next_delay();
        assert!(d1 >= Duration::from_millis(1000) && d1 <= Duration::from_millis(1250));
        // 2 s, 4 s, 8 s, 16 s, then capped at 30 s.
        for want in [2_000u64, 4_000, 8_000, 16_000] {
            let d = b.next_delay();
            assert!(d >= Duration::from_millis(want) && d <= Duration::from_millis(want * 5 / 4));
        }
        for _ in 0..20 {
            let d = b.next_delay();
            assert!(d >= Duration::from_secs(30) && d <= Duration::from_millis(37_500));
        }
        b.reset();
        assert!(b.next_delay() <= Duration::from_millis(625));
    }

    #[test]
    fn the_websocket_token_travels_in_the_header_not_the_url() {
        let c = HubClient::new("http://127.0.0.1:7890").unwrap();
        assert!(c.ws_url().is_err());
        c.set_token(Some("abc def".into()));
        assert_eq!(c.ws_url().unwrap().as_str(), "ws://127.0.0.1:7890/ws");
        let req = c.ws_request().unwrap();
        assert_eq!(req.uri().to_string(), "ws://127.0.0.1:7890/ws", "no token in the URL");
        assert_eq!(req.headers()["authorization"], "Bearer abc def");
        let c = HubClient::new("https://hub.example/base").unwrap();
        c.set_token(Some("t".into()));
        assert_eq!(c.ws_url().unwrap().as_str(), "wss://hub.example/base/ws");
        assert_eq!(c.ws_request().unwrap().headers()["authorization"], "Bearer t");
    }

    /// A one-connection-per-request HTTP server that answers every request with `raw`.
    async fn serve(raw: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else { return };
                let raw = raw.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock.write_all(&raw).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn http(status: &str, ctype: &str, body: &[u8]) -> Vec<u8> {
        let mut v = format!("HTTP/1.1 {status}
Content-Type: {ctype}
Content-Length: {}
Connection: close

", body.len()).into_bytes();
        v.extend(body);
        v
    }

    async fn client(raw: Vec<u8>) -> HubClient {
        let c = HubClient::new(&serve(raw).await).unwrap();
        c.set_token(Some("t".into()));
        c
    }

    #[tokio::test]
    async fn link_preview_replies_are_classified() {
        // A hub that predates the feature has no route: 404 means "no previews", not an error.
        let old = client(http("404 Not Found", "text/plain", b"")).await;
        assert_eq!(old.link_preview("https://example.com/").await, PreviewReply::Unsupported);
        assert_eq!(old.link_preview_image("https://example.com/").await, None);

        let busy = client(http("429 Too Many Requests", "application/json", br#"{"error":"slow down"}"#)).await;
        assert_eq!(busy.link_preview("https://example.com/").await, PreviewReply::Busy);

        let broken = client(http("500 Internal Server Error", "text/plain", b"x")).await;
        assert!(matches!(broken.link_preview("https://example.com/").await, PreviewReply::Failed(_)));
        let junk = client(http("200 OK", "application/json", b"not json")).await;
        assert!(matches!(junk.link_preview("https://example.com/").await, PreviewReply::Failed(_)));

        let body = br#"{"url":"https://example.com/","title":"T","site_name":"S","has_image":true,"image_w":400,"image_h":225}"#;
        let good = client(http("200 OK", "application/json", body)).await;
        match good.link_preview("https://example.com/").await {
            PreviewReply::Ready(p) => assert_eq!((p.title.as_str(), p.description.as_str(), p.has_image, p.image_w), ("T", "", true, 400)),
            other => panic!("{other:?}"),
        }
        // Not logged in: a failure, no request made.
        let anon = HubClient::new("http://127.0.0.1:1").unwrap();
        assert!(matches!(anon.link_preview("https://example.com/").await, PreviewReply::Failed(_)));
    }

    #[tokio::test]
    async fn link_preview_image_is_size_capped() {
        let ok = client(http("200 OK", "image/jpeg", &[0xff, 0xd8, 0xff, 0xd9])).await;
        assert_eq!(ok.link_preview_image("https://example.com/").await, Some(vec![0xff, 0xd8, 0xff, 0xd9]));
        let huge = client(http("200 OK", "image/jpeg", &vec![0u8; MAX_PREVIEW_IMAGE_BYTES + 1])).await;
        assert_eq!(huge.link_preview_image("https://example.com/").await, None);
    }

    /// A one-connection server that records the raw request (headers + body, read to the end of
    /// what `Content-Length` promises — the two can arrive in separate reads) and answers it
    /// with `raw`. Returns its base URL and the recorded bytes.
    async fn serve_capturing(raw: Vec<u8>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = l.accept().await else { return };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let head_end = loop {
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4) {
                    break p;
                }
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
            };
            let len: usize = String::from_utf8_lossy(&buf[..head_end])
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|l| l.split_once(':').map(|(_, v)| v.trim()))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            while buf.len() < head_end + len {
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            *sink.lock().unwrap() = buf;
            let _ = sock.write_all(&raw).await;
            let _ = sock.shutdown().await;
        });
        (format!("http://{addr}"), seen)
    }

    /// v1.1 (kick/timeout parity): the two calls POST to the hub's mod routes with the JSON
    /// bodies the routes expect — the path carries the id, the body carries the reason and the
    /// minutes.
    #[tokio::test]
    async fn kick_and_timeout_hit_the_mod_routes() {
        let ok = http("200 OK", "application/json", b"{\"ok\":true}");
        let (base, seen) = serve_capturing(ok).await;
        let c = HubClient::new(&base).unwrap();
        c.set_token(Some("t".into()));
        c.kick_user(UserId(7), "briga").await.unwrap();
        let req = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert!(req.starts_with("POST /api/mod/users/7/kick HTTP/1.1"), "{req}");
        assert!(req.contains(r#""reason":"briga""#), "{req}");

        let (base, seen) = serve_capturing(ok).await;
        let c = HubClient::new(&base).unwrap();
        c.set_token(Some("t".into()));
        c.timeout_user(UserId(7), 30, "flood").await.unwrap();
        let req = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert!(req.starts_with("POST /api/mod/users/7/timeout HTTP/1.1"), "{req}");
        assert!(req.contains(r#""minutes":30"#), "{req}");
        assert!(req.contains(r#""reason":"flood""#), "{req}");
    }

    /// A refusal from either route must carry the status, so the app's error mapper answers it in
    /// Portuguese ("Seu cargo não permite isso.") instead of blaming the connection.
    #[tokio::test]
    async fn a_refused_kick_or_timeout_carries_the_status() {
        let refused = http("403 Forbidden", "application/json", b"{\"error\":\"your role does not allow this\"}");
        let (base, _seen) = serve_capturing(refused).await;
        let c = HubClient::new(&base).unwrap();
        c.set_token(Some("t".into()));
        let e = c.kick_user(UserId(7), "").await.unwrap_err();
        assert!(format!("{e:#}").contains("HTTP 403"), "{e:#}");
        let (base, _seen) = serve_capturing(refused).await;
        let c = HubClient::new(&base).unwrap();
        c.set_token(Some("t".into()));
        let e = c.timeout_user(UserId(7), 30, "").await.unwrap_err();
        assert!(format!("{e:#}").contains("HTTP 403"), "{e:#}");
    }
}
