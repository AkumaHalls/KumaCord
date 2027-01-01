//! Wire types shared by the hub (server) and the desktop client.
//!
//! Transport:
//! - HTTP JSON under `/api/*` for request/response calls.
//! - One WebSocket per client at `/ws?token=<session token>` carrying [`ClientEvent`] /
//!   [`ServerEvent`] as JSON text frames (tagged by `"type"`).
//! - Voice/video never goes through the hub: the client asks the hub for a LiveKit token
//!   ([`VoiceJoinResponse`]) and connects to the LiveKit server directly.
//!
//! Every authenticated HTTP call sends `Authorization: Bearer <session token>`.

use serde::{Deserialize, Serialize};

mod attachment;
mod chat;
mod dm;
mod e2ee;
mod ids;
mod invite;
mod names;
mod profile;
mod sound;
mod stream_preview;
pub use attachment::*;
pub use chat::*;
pub use dm::*;
pub use e2ee::*;
pub use ids::*;
pub use invite::*;
pub use names::*;
pub use profile::*;
pub use sound::*;
pub use stream_preview::*;

/// Bump when a breaking change is made to any type in this crate.
pub const PROTOCOL_VERSION: u32 = 1;

/// `a.b.c` (with an optional leading `v`) as numbers. Shared by the hub's
/// `min_client_version` gate and the client's update feed, so both sides read a
/// version the same way. A missing patch ("1.9") counts as zero.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let t = v.trim().trim_start_matches(['v', 'V']);
    let mut parts = t.split('.');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let raw = parts.next().unwrap_or("0");
    let c = raw.split(['-', '+']).next().unwrap_or("0").parse().unwrap_or(0);
    Some((a, b, c))
}

// ---------- HTTP ----------

/// `POST /api/login`
///
/// Identity (item 12, no protocol bump): a name can be protected by a *personal password*. Then
/// logging in as that name needs, besides the server password, either `password` or a valid
/// `device_token` (from an earlier login with `remember_device`). A hub that predates this
/// ignores the new fields. Errors a new hub can answer (`ApiError::error`, HTTP 401 unless noted):
/// [`ERR_PERSONAL_PASSWORD_REQUIRED`], [`ERR_WRONG_PERSONAL_PASSWORD`], [`ERR_RESET_CODE_EXPIRED`],
/// and `429` "too many attempts ..." while a name or an address is being slowed down.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    /// Shared server password set by the host (TeamSpeak-style). Empty if the server has none.
    pub server_password: String,
    pub protocol_version: u32,
    /// The personal password of this name (or a one-time reset code), if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// A long-lived per-device token from an earlier [`LoginResponse::device_token`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_token: Option<String>,
    /// Ask for a [`LoginResponse::device_token`] so the personal password is not typed again on
    /// this computer.
    #[serde(default, skip_serializing_if = "is_false")]
    pub remember_device: bool,
    /// An invite token (hex, from a `vox1-` code) in place of the server password (v0.8, see
    /// [`InviteCode`]). The login uses up one of the invite's uses and, with `remember_device`,
    /// answers a device token: from then on that token (with the same name) lets this computer
    /// in without the server password too. Errors: [`ERR_INVITE_INVALID`],
    /// [`ERR_INVITE_EXPIRED`], [`ERR_INVITE_USED_UP`], [`ERR_INVITE_REVOKED`]. An older hub
    /// ignores the field and answers "wrong server password".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    /// The app version (`CARGO_PKG_VERSION`), v1.9.4. A hub with `min_client_version`
    /// set refuses anything below it (and anything that does not say its version, which
    /// means a client older than this field). Older hubs ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
}

/// Login answer: this name has a personal password and none was sent (or the device token is no
/// longer valid). The client asks for the personal password.
pub const ERR_PERSONAL_PASSWORD_REQUIRED: &str = "personal password required";
/// Login / password change answer: the personal password (or reset code) is wrong.
pub const ERR_WRONG_PERSONAL_PASSWORD: &str = "wrong personal password";
/// Login answer: the name was reset with a one-time code that has expired.
pub const ERR_RESET_CODE_EXPIRED: &str = "reset code expired";
/// Start of the `429` answer while logins for a name or from an address are being slowed down.
pub const ERR_TOO_MANY_ATTEMPTS: &str = "too many attempts";
/// Password change answer (`403`): the owner's name has no personal password yet, and the first
/// one may only be chosen with proof of being the host: from the server PC itself (`127.0.0.1`),
/// from the session that claimed the server, or with the code the server's window shows
/// ([`SetPasswordRequest::owner_code`]). Added after v0.6.1 (older apps show the text).
pub const ERR_OWNER_PROOF_REQUIRED: &str =
    "owner proof required: set the owner's first personal password from the server PC (127.0.0.1) or with the code shown in the server window";

// ---- v1.3: the role matrix, enforced (403 answers; the app shows them in Portuguese)

/// `403`: the account's roles do not allow sending messages in that channel.
pub const ERR_NO_SEND_MESSAGES: &str = "no permission: send messages";
/// `403`: the account's roles do not allow attaching images/files.
pub const ERR_NO_ATTACH: &str = "no permission: attach files";
/// `403`: the account's roles do not allow adding reactions.
pub const ERR_NO_REACT: &str = "no permission: add reactions";
/// `403`: the account's roles do not allow joining voice channels.
pub const ERR_NO_CONNECT: &str = "no permission: connect";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub user: User,
    pub server_name: String,
    /// Present when `remember_device` was asked for and the name has a personal password: keep it
    /// (encrypted) and send it as [`LoginRequest::device_token`] next time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_token: Option<String>,
}

/// `GET /api/health` (no auth)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
    pub protocol_version: u32,
    pub livekit_ok: bool,
    /// The hub's identity (v1.0.1, no protocol bump): 32 hex digits, made once per server and
    /// never changed ([`is_server_id`]). An app keeps it with what it saved for the server (its
    /// password, this computer's login token) and sends those only to an address that answers
    /// with the same id. Absent from older hubs; older apps ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
}

/// A well-formed [`HealthResponse::server_id`]: exactly 32 lowercase hex digits (128 bits).
pub fn is_server_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub username: String,
    /// Server role (item 12). Added after v0.4.1 with no protocol bump: `default` keeps older
    /// hubs' JSON parsing (everyone is a member), `skip_serializing_if` keeps a member's JSON
    /// byte-identical to before, and older clients ignore the unknown field.
    #[serde(default, skip_serializing_if = "Role::is_member")]
    pub role: Role,
    /// Profile picture version (a short hash of the stored image), `None` = no picture. The
    /// image itself is `GET /api/users/{id}/avatar?size=64|256` (see [`AvatarResponse`]); a
    /// client caches it by `(user, version)`. Added after v0.4.1 with no protocol bump, same
    /// rules as `role`: `default` for older hubs, absent from the JSON when there is no picture
    /// (so it is byte-identical to before), ignored by older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Profile badges (v1.1, Discord-style): a bitfield computed by the hub — automatic
    /// badges (staff = the owner, tenure tier by account age, first members by creation
    /// order) OR-ed with the grants an admin sets by hand (`badge_grants`). Added with no
    /// protocol bump, same rules as `role`: `default` keeps older hubs' JSON parsing
    /// (everybody starts with none), `skip_serializing_if` keeps a badge-less user
    /// byte-identical to before, older clients ignore the unknown field. The bit meanings
    /// live in [`badge`]; the app renders from its catalog, the hub is the only writer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flags: u64,
    /// v1.1: this member's custom roles (the [`CustomRole`] ids assigned to them). Empty
    /// everywhere a custom role was never assigned (the field stays out of the JSON, so
    /// old hubs and old clients parse byte-identical to before); the definitions come in
    /// `Ready` (and `CustomRolesChanged`), the assignment rides the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_ids: Vec<i64>,
    /// What people see instead of the username (profiles, v0.6): optional, at most
    /// [`DISPLAY_NAME_MAX`] characters. The username stays the login identity. Same
    /// compatibility rules as `avatar`: `default` for older hubs, absent from the JSON when unset
    /// (so a user without one is byte-identical to before), ignored by older clients. Use
    /// [`User::shown_name`] to pick what to display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Banner picture version (a short hash of the stored image), `None` = no banner. The
    /// image itself is `GET /api/users/{id}/banner[?anim=1][&v=<version>]` — one size only
    /// (a banner is drawn in one place, so there is no `?size=` to ask for); a client caches
    /// it by `(user, version)`. Added after v1.1 with no protocol bump, same rules as
    /// `avatar`: `default` for older hubs, absent from the JSON when there is no banner
    /// (byte-identical to before), ignored by older clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<String>,
    /// The stored avatar is an animation (GIF / animated WebP / APNG), so the client should ask
    /// for `?anim=1` and play the frames instead of drawing one still. `false` is the normal
    /// case and stays out of the JSON entirely — `Not::not` omits it — so a user with a plain
    /// picture serialises byte-identical to before, an older hub parses as `false` (and the
    /// client just draws the still), and an older client ignores the unknown field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub avatar_animated: bool,
    /// The same, for the banner. One flag per picture because they are independent uploads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub banner_animated: bool,
}

impl User {
    /// A plain member without a picture or a display name (what everybody was before items 12,
    /// "foto de perfil" and profiles).
    pub fn new(id: UserId, username: impl Into<String>) -> Self {
        User { id, username: username.into(), role: Role::Member, flags: 0, role_ids: Vec::new(), avatar: None, display_name: None, banner: None, avatar_animated: false, banner_animated: false }
    }
}

/// Permissions (v1.1, Discord-style): what a custom role grants. The fixed roles keep
/// their matrix untouched — a custom role only ever ADDS powers on top of them (and the
/// Owner/Admin matrix always wins). The hub is the only enforcer; the app gates its UI
/// with the same bits. ADMINISTRATOR means every bit below it.
pub mod perm {
    // Bits sit at Discord's EXACT positions (its "Bitwise Permission Flags") so a Discord bit is
    // the same bit here — auditable 1:1 parity. The v1.1 KumaCord positions survive only as the
    // aliases below and in [`LEGACY_TO_DISCORD`], which the one-shot DB migration uses.

    // ---- Discord-exact.
    /// Create invites.
    pub const CREATE_INVITE: u64 = 1 << 0;
    /// Kick members.
    pub const KICK_MEMBERS: u64 = 1 << 1;
    /// Ban (and unban) members.
    pub const BAN_MEMBERS: u64 = 1 << 2;
    /// Every bit, and overwrites are ignored.
    pub const ADMINISTRATOR: u64 = 1 << 3;
    /// Create, rename, reorder, make private and delete channels.
    pub const MANAGE_CHANNELS: u64 = 1 << 4;
    /// Edit the server (and revoke invites).
    pub const MANAGE_GUILD: u64 = 1 << 5;
    /// React to messages.
    pub const ADD_REACTIONS: u64 = 1 << 6;
    /// Read the moderation log.
    pub const VIEW_AUDIT_LOG: u64 = 1 << 7;
    /// Speak with priority in a stage.
    pub const PRIORITY_SPEAKER: u64 = 1 << 8;
    /// Go Live (share the screen).
    pub const STREAM: u64 = 1 << 9;
    /// See the channel at all (without it the channel is hidden, like a private one).
    pub const VIEW_CHANNEL: u64 = 1 << 10;
    /// Write in text channels.
    pub const SEND_MESSAGES: u64 = 1 << 11;
    /// Send /tts messages.
    pub const SEND_TTS_MESSAGES: u64 = 1 << 12;
    /// Delete anybody's message.
    pub const MANAGE_MESSAGES: u64 = 1 << 13;
    /// Auto-embed links.
    pub const EMBED_LINKS: u64 = 1 << 14;
    /// Send attachments.
    pub const ATTACH_FILES: u64 = 1 << 15;
    /// Read the message history.
    pub const READ_MESSAGE_HISTORY: u64 = 1 << 16;
    /// Send `@todos` / `@here`.
    pub const MENTION_EVERYONE: u64 = 1 << 17;
    /// Use emojis from other servers.
    pub const USE_EXTERNAL_EMOJIS: u64 = 1 << 18;
    /// Read the server's insights.
    pub const VIEW_GUILD_INSIGHTS: u64 = 1 << 19;
    /// Join a voice room.
    pub const CONNECT: u64 = 1 << 20;
    /// Talk in a voice room.
    pub const SPEAK: u64 = 1 << 21;
    /// Server-mute someone.
    pub const MUTE_MEMBERS: u64 = 1 << 22;
    /// Server-deafen someone.
    pub const DEAFEN_MEMBERS: u64 = 1 << 23;
    /// Move someone between voice rooms.
    pub const MOVE_MEMBERS: u64 = 1 << 24;
    /// Use voice activity detection.
    pub const USE_VAD: u64 = 1 << 25;
    /// Change their own nickname.
    pub const CHANGE_NICKNAME: u64 = 1 << 26;
    /// Change other people's nicknames.
    pub const MANAGE_NICKNAMES: u64 = 1 << 27;
    /// Create, edit, delete custom roles and assign them.
    pub const MANAGE_ROLES: u64 = 1 << 28;
    /// Manage webhooks.
    pub const MANAGE_WEBHOOKS: u64 = 1 << 29;
    /// Rename and delete the server's custom emojis/stickers.
    pub const MANAGE_EXPRESSIONS: u64 = 1 << 30;
    /// Use application (slash) commands.
    pub const USE_APPLICATION_COMMANDS: u64 = 1 << 31;
    /// Timeout a member (they keep `VIEW_CHANNEL` and `READ_MESSAGE_HISTORY`).
    pub const MODERATE_MEMBERS: u64 = 1 << 40;
    /// Use the soundboard.
    pub const USE_SOUNDBOARD: u64 = 1 << 42;
    /// Upload new custom emojis/stickers.
    pub const CREATE_EXPRESSIONS: u64 = 1 << 43;
    /// Send voice messages.
    pub const SEND_VOICE_MESSAGES: u64 = 1 << 46;
    /// Set a voice channel's status.
    pub const SET_VOICE_CHANNEL_STATUS: u64 = 1 << 48;
    /// Send polls.
    pub const SEND_POLLS: u64 = 1 << 49;
    /// Pin and unpin messages.
    pub const PIN_MESSAGES: u64 = 1 << 51;
    /// Post while a channel is in slowmode.
    pub const BYPASS_SLOWMODE: u64 = 1 << 52;

    // ---- KumaCord-exclusive, in the bit space Discord leaves free.
    /// Turn the camera on (Discord has no camera bit).
    pub const VIDEO: u64 = 1 << 58;
    /// End someone's Go Live.
    pub const STOP_STREAMS: u64 = 1 << 59;
    /// Disconnect someone from voice.
    pub const DISCONNECT: u64 = 1 << 60;
    /// Grant badges by hand.
    pub const MANAGE_BADGES: u64 = 1 << 61;
    /// Reset personal passwords (and see the one-time codes).
    pub const RESET_PASSWORDS: u64 = 1 << 62;

    // ---- KumaCord aliases: the v1.1 names the existing code still uses.
    /// React to messages.
    pub const REACT: u64 = ADD_REACTIONS;
    /// Delete anybody's message.
    pub const DELETE_MESSAGES: u64 = MANAGE_MESSAGES;
    /// Send attachments.
    pub const ATTACH: u64 = ATTACH_FILES;
    /// Read the moderation log.
    pub const VIEW_AUDIT: u64 = VIEW_AUDIT_LOG;
    /// Rename and delete the server's custom emojis.
    pub const MANAGE_EMOJIS: u64 = MANAGE_EXPRESSIONS;
    /// Upload new custom emojis.
    pub const CREATE_EMOJIS: u64 = CREATE_EXPRESSIONS;
    /// Create and revoke invites.
    pub const MANAGE_INVITES: u64 = CREATE_INVITE;

    /// Every bit a hand may grant (the owner/admin matrix is above all of it).
    pub const GRANTABLE: u64 = CREATE_INVITE | KICK_MEMBERS | BAN_MEMBERS | MANAGE_CHANNELS | MANAGE_GUILD
        | ADD_REACTIONS | VIEW_AUDIT_LOG | STREAM | VIEW_CHANNEL | SEND_MESSAGES | SEND_TTS_MESSAGES
        | MANAGE_MESSAGES | EMBED_LINKS | ATTACH_FILES | READ_MESSAGE_HISTORY | MENTION_EVERYONE
        | USE_EXTERNAL_EMOJIS | VIEW_GUILD_INSIGHTS | PRIORITY_SPEAKER | CONNECT | SPEAK | MUTE_MEMBERS | DEAFEN_MEMBERS
        | MOVE_MEMBERS | USE_VAD | CHANGE_NICKNAME | MANAGE_NICKNAMES | MANAGE_ROLES | MANAGE_WEBHOOKS
        | MANAGE_EXPRESSIONS | USE_APPLICATION_COMMANDS | MODERATE_MEMBERS | USE_SOUNDBOARD
        | CREATE_EXPRESSIONS | SEND_VOICE_MESSAGES | SET_VOICE_CHANNEL_STATUS | SEND_POLLS | PIN_MESSAGES
        | BYPASS_SLOWMODE | VIDEO | STOP_STREAMS | DISCONNECT | MANAGE_BADGES | RESET_PASSWORDS
        | ADMINISTRATOR;

    /// What `@everyone` starts with. The old fixed member matrix plus the one power Discord's own
    /// `@everyone` role carries and this hub enforces (`MENTION_EVERYONE`). An admin can clear any
    /// of these and hand them back through custom roles, which is Discord's allow model.
    /// `CREATE_EXPRESSIONS` is deliberately *not* here: Discord gives `Create Expressions` to staff
    /// roles, not to `@everyone` by default.
    pub const DEFAULT_EVERYONE: u64 =
        VIEW_CHANNEL | SEND_MESSAGES | ATTACH_FILES | ADD_REACTIONS | CONNECT | SPEAK | VIDEO | STREAM | MENTION_EVERYONE;

    /// The bits the fixed Moderador ladder adds on top of `@everyone`.
    pub const MODERATOR_BASE: u64 = MANAGE_MESSAGES | MUTE_MEMBERS | MOVE_MEMBERS | STOP_STREAMS | DISCONNECT;

    /// `(v1.1 position, Discord position)`. The only place the pre-parity positions still exist;
    /// the hub's one-shot DB migration remaps every stored mask through it.
    pub const LEGACY_TO_DISCORD: &[(u64, u64)] = &[
        (1 << 0, VIEW_CHANNEL),
        (1 << 1, SEND_MESSAGES),
        (1 << 2, ATTACH_FILES),
        (1 << 3, ADD_REACTIONS),
        (1 << 4, CONNECT),
        (1 << 5, SPEAK),
        (1 << 6, VIDEO),
        (1 << 7, STREAM),
        (1 << 8, MANAGE_MESSAGES),
        (1 << 9, MUTE_MEMBERS),
        (1 << 10, MOVE_MEMBERS),
        (1 << 11, STOP_STREAMS),
        (1 << 12, DISCONNECT),
        (1 << 13, BAN_MEMBERS),
        (1 << 14, MANAGE_CHANNELS),
        (1 << 15, CREATE_INVITE),
        (1 << 16, MANAGE_ROLES),
        (1 << 17, MANAGE_BADGES),
        (1 << 18, VIEW_AUDIT_LOG),
        (1 << 19, RESET_PASSWORDS),
        (1 << 20, ADMINISTRATOR),
        (1 << 21, MANAGE_EXPRESSIONS),
        (1 << 22, CREATE_EXPRESSIONS),
        (1 << 23, MENTION_EVERYONE),
    ];

    /// Remap a stored v1.1 mask to the Discord positions. **Only ever called on a pre-remap mask**:
    /// the legacy positions it reads overlap some Discord positions, so running it twice would
    /// mis-assign. The migration marker guarantees a single run.
    pub fn remap_legacy(mask: u64) -> u64 {
        let mut out = 0u64;
        for &(old, new) in LEGACY_TO_DISCORD {
            if mask & old != 0 {
                out |= new;
            }
        }
        out
    }
}

/// One custom role (v1.1): a name, a colour, a rank and the permissions it grants.
/// Positions order them for display (the highest paints the member's name); they have
/// nothing to do with the fixed `Role` ladder, which stays above them.
///
/// v1.3 follows Discord's own role shape with three display fields (`hoist`, `mentionable`,
/// `unicode_emoji`). They are all `#[serde(default)]`, so a role written by an older hub still
/// parses here and a role written here still parses in an older client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomRole {
    pub id: i64,
    /// 1-24 characters, unique.
    pub name: String,
    /// A `#rrggbb` colour for the name and the pill.
    pub color: String,
    /// Display order; the member's name takes the colour of their highest role.
    pub position: i64,
    /// The permissions it grants ([`perm`] bits).
    pub allow: u64,
    /// Discord's `hoist`: the member list gives this role its own heading and groups its
    /// members there instead of leaving them all in one flat list.
    #[serde(default)]
    pub hoist: bool,
    /// Discord's `mentionable`: anybody may write `@<role name>` and notify its members.
    /// Without it only the people with [`perm::MANAGE_ROLES`] can mention the role.
    #[serde(default)]
    pub mentionable: bool,
    /// Discord's `unicode_emoji`: one emoji drawn before the role's name in the member list
    /// and in the role picker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}


/// One custom emoji of the server (Discord-style): a name (the `:name:` token used in text
/// and reactions) and the stored image, fetched from `GET /api/emojis/{id}`. The hub
/// normalises every upload to a square PNG, so clients can cache it by id forever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEmoji {
    pub id: i64,
    /// 2-32 characters, lowercase `[a-z0-9_]`, unique in the server.
    pub name: String,
    /// Kept for protocol parity with Discord; this hub stores a still PNG.
    #[serde(default)]
    pub animated: bool,
    /// Who uploaded it (`None`: the host console / a deleted account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader: Option<UserId>,
}

/// `POST /api/emojis/{id}/rename`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmojiRenameRequest {
    pub name: String,
}

/// The badge bits of [`User::flags`] (v1.1). The classic Discord badges whose art we
/// ship (`app/assets/badges/`), plus the tenure ladder and the "first members" award.
/// The hub is the only writer (automatic rules OR-ed with the admin's grants); the app
/// renders the bits with this catalog. Bits not known to a client are ignored (and a
/// client that knows a bit the hub never sets just never shows it).
pub mod badge {
    /// The owner (and whoever the owner marks as staff).
    pub const STAFF: u64 = 1 << 0;
    /// A partner of the community.
    pub const PARTNER: u64 = 1 << 1;
    /// A certified moderator.
    pub const MODERATOR: u64 = 1 << 2;
    /// The HypeSquad events badge.
    pub const HYPESQUAD: u64 = 1 << 3;
    /// HypeSquad houses (the fun quiz can pick one).
    pub const BRAVERY: u64 = 1 << 4;
    pub const BRILLIANCE: u64 = 1 << 5;
    pub const BALANCE: u64 = 1 << 6;
    /// Bug hunters of the AkumaLabs app.
    pub const BUG_HUNTER: u64 = 1 << 7;
    pub const BUG_HUNTER_GOLD: u64 = 1 << 8;
    /// Verified / active developers of the app.
    pub const VERIFIED_DEV: u64 = 1 << 9;
    pub const ACTIVE_DEV: u64 = 1 << 10;
    /// The first members of the server (hub rule: the first 100 accounts).
    pub const FIRST_MEMBERS: u64 = 1 << 11;
    /// Completed a quest (awarded by hand for events).
    pub const QUEST: u64 = 1 << 12;
    /// The tenure ladder (time in the server, from `users.created_at_ms`): one bit per
    /// reached tier, so the client shows the highest and knows the whole history.
    pub const TENURE_1M: u64 = 1 << 13;
    pub const TENURE_3M: u64 = 1 << 14;
    pub const TENURE_6M: u64 = 1 << 15;
    pub const TENURE_12M: u64 = 1 << 16;
    pub const TENURE_24M: u64 = 1 << 17;
    pub const TENURE_36M: u64 = 1 << 18;
    pub const TENURE_60M: u64 = 1 << 19;
    pub const TENURE_72M: u64 = 1 << 20;

    /// All the manually grantable bits (everything except the automatic rules; the
    /// admin UI offers exactly these).
    pub const GRANTABLE: u64 = STAFF | PARTNER | MODERATOR | HYPESQUAD | BRAVERY | BRILLIANCE | BALANCE
        | BUG_HUNTER | BUG_HUNTER_GOLD | VERIFIED_DEV | ACTIVE_DEV | FIRST_MEMBERS | QUEST
        | TENURE_1M | TENURE_3M | TENURE_6M | TENURE_12M | TENURE_24M | TENURE_36M | TENURE_60M | TENURE_72M;

    /// The months of each tenure tier, aligned with the ladder bits above.
    pub const TENURE_MONTHS: [(u64, u64); 8] = [
        (TENURE_1M, 1),
        (TENURE_3M, 3),
        (TENURE_6M, 6),
        (TENURE_12M, 12),
        (TENURE_24M, 24),
        (TENURE_36M, 36),
        (TENURE_60M, 60),
        (TENURE_72M, 72),
    ];

    /// The cumulative tenure bits for an age in whole months.
    pub fn tenure_bits(months: u64) -> u64 {
        let mut bits = 0;
        for &(bit, m) in TENURE_MONTHS.iter() {
            if months >= m {
                bits |= bit;
            }
        }
        bits
    }
}

/// Serde helper: a user with no badges serialises without the field (byte-identical to
/// the pre-flags JSON, the same trick `role` and `avatar` use).
fn is_zero(f: &u64) -> bool {
    *f == 0
}

/// Server roles (item 12), ordered `Member < Moderator < Admin < Owner`. The permission matrix
/// is fixed (no custom roles) and lives here, so the hub enforces exactly what the app shows.
/// An unknown role from a newer hub reads as `Member`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// "Membro": chat, voice, Go Live; may delete their own messages.
    #[default]
    Member,
    /// "Moderador": server-mute, disconnect / move someone in voice, stop someone's stream,
    /// delete any message.
    Moderator,
    /// "Admin": everything a moderator does, plus channels, roles below Admin and the audit log.
    Admin,
    /// "Dono": the single owner of the server (whoever hosts it claims it, see "server owner"
    /// below, or `owner` in the hub's `config.toml`); everything, Admins included.
    Owner,
}

impl<'de> Deserialize<'de> for Role {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = std::borrow::Cow::<'de, str>::deserialize(d)?;
        Ok(Role::from_wire(&s))
    }
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Member, Role::Moderator, Role::Admin, Role::Owner];

    /// The wire / database name (`"member"`, `"moderator"`, `"admin"`, `"owner"`).
    pub fn wire_name(self) -> &'static str {
        match self {
            Role::Member => "member",
            Role::Moderator => "moderator",
            Role::Admin => "admin",
            Role::Owner => "owner",
        }
    }

    /// Inverse of [`Role::wire_name`]; anything unknown is a member.
    pub fn from_wire(s: &str) -> Role {
        match s {
            "moderator" => Role::Moderator,
            "admin" => Role::Admin,
            "owner" => Role::Owner,
            _ => Role::Member,
        }
    }

    pub fn is_member(&self) -> bool {
        *self == Role::Member
    }

    /// Server-mute, disconnect, move, stop the stream of someone this role outranks; delete any
    /// chat message.
    pub fn can_moderate(self) -> bool {
        self >= Role::Moderator
    }

    /// Create, rename, delete and reorder channels.
    pub fn can_manage_channels(self) -> bool {
        self >= Role::Admin
    }

    /// The "Configurações do servidor" dialog: members and roles, and the moderation log.
    pub fn can_admin(self) -> bool {
        self >= Role::Admin
    }

    /// "Redefinir senha pessoal" of someone else (the owner only).
    pub fn can_reset_passwords(self) -> bool {
        self == Role::Owner
    }

    /// Person-targeted actions (mute, disconnect, move, stop stream) need a strictly higher role
    /// than the target's.
    pub fn outranks(self, target: Role) -> bool {
        self.can_moderate() && self > target
    }

    /// May `self` change the role of someone who is `target` into `to`? Nobody makes or unmakes
    /// the owner (that is claiming / transferring ownership); the owner sets anything else; an admin moves people
    /// below Admin between Membro and Moderador.
    pub fn can_set_role(self, target: Role, to: Role) -> bool {
        if target == Role::Owner || to == Role::Owner || target == to {
            return false;
        }
        match self {
            Role::Owner => true,
            Role::Admin => target < Role::Admin && to < Role::Admin,
            _ => false,
        }
    }

    /// The roles `self` may hand out, in dropdown order.
    pub fn assignable(self) -> Vec<Role> {
        match self {
            Role::Owner => vec![Role::Member, Role::Moderator, Role::Admin],
            Role::Admin => vec![Role::Member, Role::Moderator],
            _ => Vec::new(),
        }
    }
}

// ---------- profile pictures ----------
//
// - `PUT    /api/me/avatar`   body = the image file as it is (PNG / JPEG / WebP / GIF — animated
//   or not), any `Content-Type`), at most [`AVATAR_MAX_UPLOAD_BYTES`]  -> [`AvatarResponse`]. The
//   *hub* validates it (dimension caps, no decompression bombs, every frame of an animation
//   inside the pixel budget), centre-crops the first frame to a square, resizes it to
//   [`AVATAR_SIZES`] and re-encodes it (JPEG, or PNG when it has transparency) without any
//   metadata. When the upload is an animation it also keeps the container with every metadata
//   chunk cut out, at most [`AVATAR_MAX_ANIMATED_BYTES`], and sets [`User::avatar_animated`].
//   `400` not an image, `413` too big, `429` too many changes
//   ([`AVATAR_RATE_LIMIT`] per [`AVATAR_RATE_WINDOW_SECS`]).
// - `DELETE /api/me/avatar`                                       -> [`AvatarResponse`]
// - `GET    /api/users/{id}/avatar?size=64|256[&v=<version>]`  the stored image (authenticated).
//   With `v` equal to the current version it is `Cache-Control: ... immutable` (the version is
//   the cache key); a different `v` is `404`, and so is a user without a picture.
//   `?anim=1` answers the animation instead, and `404` when the picture is not animated — which
//   is how a client knows to draw the still.
// - `POST   /api/mod/users/{id}/remove-avatar`  (Moderador+, above the target's role)  -> [`OkResponse`]
//
// Every change broadcasts [`ServerEvent::UserUpdated`] with the new [`User::avatar`]. A hub older
// than this answers `404` / `405` to all of it, and its users never have an `avatar`.

/// Biggest accepted upload (bytes). An animation needs the room a still never did: a 5 MB GIF is
/// a real profile picture, and the stills are still what everybody downloads.
pub const AVATAR_MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Biggest animation kept after the metadata is cut out (bytes). Smaller than the upload cap
/// because stripping is what removes the junk, and what is left is what everybody downloads.
pub const AVATAR_MAX_ANIMATED_BYTES: usize = 6 * 1024 * 1024;
/// The sizes the hub stores and serves (square, pixels).
pub const AVATAR_SIZES: [u32; 2] = [64, 256];
/// At most this many picture changes per person...
pub const AVATAR_RATE_LIMIT: usize = 5;
/// ...in this many seconds.
pub const AVATAR_RATE_WINDOW_SECS: u64 = 600;

/// Answer of `PUT` / `DELETE /api/me/avatar`: the new version (`None` after a removal) and whether
/// the hub kept an animation for it (`false` after a removal, and on any hub that predates
/// animations — hence the `default`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarResponse {
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub animated: bool,
}

// ---------- profile banners ----------
//
// - `PUT    /api/me/banner`   body = the image file as it is (PNG / JPEG / WebP / GIF — animated
//   or not), any `Content-Type`), at most [`BANNER_MAX_UPLOAD_BYTES`]  -> [`BannerResponse`]. The
//   *hub* validates it the same way an avatar is validated, fits the first frame inside a 600x240
//   box keeping the aspect (a banner is never cropped away) and re-encodes it without any metadata.
//   When the upload is an animation it also keeps the container with every metadata chunk cut out,
//   at most [`BANNER_MAX_ANIMATED_BYTES`], and sets [`User::banner_animated`].  `400` not an image,
//   `413` too big, `429` too many changes ([`BANNER_RATE_LIMIT`] per [`BANNER_RATE_WINDOW_SECS`]).
// - `DELETE /api/me/banner`                                      -> [`BannerResponse`]
// - `GET    /api/users/{id}/banner[&v=<version>]`               the stored image (authenticated).
//   With `v` equal to the current version it is `Cache-Control: ... immutable`; a different `v` is
//   `404`, and so is a user without a banner. `?anim=1` answers the animation instead, and `404`
//   when the banner is not animated — which is how a client knows to draw the still.
// - `POST   /api/mod/users/{id}/remove-banner`  (Moderador+, above the target's role)  -> [`OkResponse`]
//
// Every change broadcasts [`ServerEvent::UserUpdated`] with the new [`User::banner`].

/// Biggest accepted banner upload (bytes). The same room an avatar gets, and for the same
/// reason: an animation needs what a still never did, and the still is what everybody downloads.
pub const BANNER_MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Biggest banner animation kept after the metadata is cut out (bytes).
pub const BANNER_MAX_ANIMATED_BYTES: usize = 6 * 1024 * 1024;
/// At most this many banner changes per person...
pub const BANNER_RATE_LIMIT: usize = 5;
/// ...in this many seconds.
pub const BANNER_RATE_WINDOW_SECS: u64 = 600;

/// Answer of `PUT` / `DELETE /api/me/banner`: the new version (`None` after a removal) and whether
/// the hub kept an animation for it (`false` after a removal, and on any hub that predates
/// animations — hence the `default`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannerResponse {
    #[serde(default)]
    pub banner: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub animated: bool,
}

/// The connecting user's own identity state (item 12), only in [`ServerEvent::Ready`]. Its
/// presence tells a client that the hub knows roles and personal passwords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Account {
    /// This name is protected by a personal password.
    #[serde(default)]
    pub has_password: bool,
    /// A personal password is needed and not set yet (the owner's first login after the update,
    /// a promoted role without one, or a login with a reset code): the app asks for one, and the
    /// role's powers stay off until it is set.
    #[serde(default)]
    pub must_set_password: bool,
    /// The server has no owner yet ("quem hospeda vira dono"): whoever logs in from the server
    /// PC itself becomes the owner, and anybody with the claim code the hub prints can claim it
    /// ([`ClaimOwnerRequest`]). The app shows a "Reivindicar servidor" entry while this is set.
    /// Absent (false) from hubs that predate it, so an old hub never shows the entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_owner: bool,
    /// The owner is fixed by `owner = "..."` in the hub's `config.toml`: ownership cannot be
    /// claimed or transferred from the app.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_pinned: bool,
}

/// `POST /api/account/password` (item 12): set, change or (members only) remove my personal
/// password; `current` is needed when one is set. Answer: [`SetPasswordResponse`]. Every other
/// session and device token of the name is revoked.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SetPasswordRequest {
    #[serde(default)]
    pub current: Option<String>,
    /// `None` removes the password (members only).
    #[serde(default)]
    pub new: Option<String>,
    /// Also hand this computer a new device token.
    #[serde(default)]
    pub remember_device: bool,
    /// The code the server's window shows, for the owner's *first* personal password when it is
    /// not set from the server PC itself ([`ERR_OWNER_PROOF_REQUIRED`]). Added after v0.6.1:
    /// skipped when empty, ignored by older hubs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetPasswordResponse {
    pub account: Account,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_token: Option<String>,
}

/// Personal password length limits (characters).
pub const PERSONAL_PASSWORD_MIN: usize = 6;
pub const PERSONAL_PASSWORD_MAX: usize = 128;

// ---------- moderation and administration (item 12) ----------
//
// All with `Authorization: Bearer` and JSON bodies; `403` when the role does not allow it, `404`
// for an unknown user / channel / message. A hub older than item 12 answers `404` / `405`.
//
// - `POST /api/mod/users/{id}/mute`             [`ModMuteRequest`]  server-mute / unmute
// - `POST /api/mod/users/{id}/disconnect`                           disconnect from voice
// - `POST /api/mod/users/{id}/move`             [`ModMoveRequest`]  move to another voice channel
// - `POST /api/mod/users/{id}/stop-stream`                          end their Go Live
// - `POST /api/mod/users/{id}/kick`             [`KickRequest`]     remove from the server (the account stays)
// - `POST /api/mod/users/{id}/timeout`          [`TimeoutRequest`]  silence for a number of minutes
// - `POST /api/messages/{id}/delete`                                own message, or any (Moderador+)
// - `POST /api/admin/users/{id}/role`           [`SetRoleRequest`]
// - `POST /api/admin/users/{id}/reset-password` -> [`ResetPasswordResponse`] (owner only)
// - `GET  /api/admin/users`                     -> `Vec<MemberInfo>`
// - `GET  /api/admin/audit?before=&limit=`      -> `Vec<AuditEntry>` (newest first)
// - `POST /api/admin/channels`                  [`ChannelCreateRequest`] -> [`Channel`]
// - `POST /api/admin/channels/{id}/rename`      [`ChannelRenameRequest`]
// - `POST /api/admin/channels/{id}/delete`
// - `POST /api/admin/channels/reorder`          [`ChannelReorderRequest`]
// - `POST /api/admin/channels/{id}/access`      [`ChannelAccessRequest`]  private / public (v0.9)
// - `POST /api/admin/categories/reorder`        [`CategoryReorderRequest`]  (v1.2)
//
// Calls with nothing to return answer [`OkResponse`].
//
// ---------- server owner ("quem hospeda vira dono") ----------
//
// The owner is stored by the hub (SQLite), unless `owner` in `config.toml` pins it. While there
// is none, [`Account::no_owner`] is set and:
// - the first login (or authenticated connection) whose TCP peer is the loopback address, i.e.
//   the app running on the server PC itself, becomes the owner on the spot;
// - anyone logged in can claim it with the one-time code the hub prints in its console:
//   `POST /api/owner/claim` [`ClaimOwnerRequest`] -> [`ClaimOwnerResponse`] (`403` wrong code,
//   `409` the server already has an owner, `429` too many wrong codes).
// A new owner must set a personal password right away (`Account::must_set_password`). The owner
// hands the server over with `POST /api/admin/transfer-owner` [`TransferOwnerRequest`] -> [`OkResponse`]
// (`403` not the owner, `409` pinned by `config.toml` / the target has no personal password yet).
// All three are in the moderation log ([`AUDIT_CLAIM_OWNER`], [`AUDIT_TRANSFER_OWNER`],
// [`AUDIT_RESET_OWNER`]). `concord-server --reset-owner` clears the owner from the host's console.
// A hub that predates it answers `404` / `405` and never sets `no_owner`.

/// `POST /api/owner/claim`: the code the hub printed (case, dashes and spaces do not matter).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimOwnerRequest {
    pub code: String,
}

/// The new owner and their account (a personal password is needed before the powers turn on).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimOwnerResponse {
    pub user: User,
    pub account: Account,
}

/// `POST /api/admin/transfer-owner`: make this user (who has a personal password) the owner; the
/// current owner becomes Admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferOwnerRequest {
    pub user_id: UserId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModMuteRequest {
    pub muted: bool,
    #[serde(default)]
    pub stream_muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModMoveRequest {
    pub channel_id: ChannelId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetRoleRequest {
    pub role: Role,
}

/// `PUT /api/admin/users/{id}/badges` (v1.1): replace the member's manual badge grants.
/// Bits outside [`badge::GRANTABLE`] are ignored by the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetBadgesRequest {
    pub flags: u64,
}

/// `POST /api/admin/users/{id}/ban` (v1.1): the reason shows on the ban list and to the
/// person when they try to come back. Empty is allowed (no reason given).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanRequest {
    #[serde(default)]
    pub reason: String,
}

/// `POST /api/mod/users/{id}/kick` (v1.1, Discord parity): kick this member from the server.
/// Empty is allowed (no reason given), same as [`BanRequest`]. The account stays — a new invite
/// brings the person back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KickRequest {
    #[serde(default)]
    pub reason: String,
}

/// A timeout lasts at least this many minutes...
pub const TIMEOUT_MINUTES_MIN: u64 = 1;
/// ...and at most this many (Discord's own maximum: 28 days).
pub const TIMEOUT_MINUTES_MAX: u64 = 28 * 24 * 60;

/// `POST /api/mod/users/{id}/timeout` (v1.1, Discord parity): silence this member for `minutes`
/// minutes ([`TIMEOUT_MINUTES_MIN`] to [`TIMEOUT_MINUTES_MAX`]). Empty `reason` is allowed, same
/// as [`BanRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutRequest {
    pub minutes: u64,
    #[serde(default)]
    pub reason: String,
}

/// `POST /api/messages/{id}/edit` (v1.1): edit a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditMessageRequest {
    pub content: String,
}

/// `POST /api/messages/{id}/pin` (v1.1; v2.1: implemented, and reused by the DM route):
/// pin (`pinned: true`) or unpin a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinMessageRequest {
    #[serde(default)]
    pub pinned: bool,
}

/// One ban as the admin list tells it (part of [`MemberInfo`], v1.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanInfo {
    pub at_ms: i64,
    #[serde(default)]
    pub reason: String,
    /// Who banned (`None`: the host console).
    #[serde(default)]
    pub by: Option<UserId>,
}

/// `POST /api/admin/custom-roles` (create) and `POST /api/admin/custom-roles/{id}`
/// (update): everything a [`CustomRole`] is, minus the id (the update's URL carries it).
/// The three v1.3 display fields default, so an older client's request stays valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomRoleRequest {
    pub name: String,
    pub color: String,
    pub position: i64,
    pub allow: u64,
    #[serde(default)]
    pub hoist: bool,
    #[serde(default)]
    pub mentionable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

/// `POST /api/admin/everyone-permissions` (v1.2): the new `@everyone` mask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EveryonePermissionsRequest {
    pub allow: u64,
}

/// `POST /api/admin/users/{id}/custom-roles` (v1.1): the member's whole set of custom
/// roles at once (empty clears it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetUserCustomRolesRequest {
    pub role_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetPasswordResponse {
    /// One-time code the person types as their personal password; then they choose a new one.
    pub code: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCreateRequest {
    pub name: String,
    pub kind: ChannelKind,
    /// v0.9: create it private right away, with this access list (see [`PrivateAccess`]). Absent
    /// when public, so the JSON is byte-identical to before. An older hub ignores the field and
    /// creates a *public* channel: a client only offers it when the hub says it knows private
    /// channels ([`ChatFeatures::private_channels`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<PrivateAccess>,
    /// v1.1: create it inside a category (Discord creates channels inside groups). Absent when
    /// standalone; an older hub ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_id: Option<ChannelId>,
}

/// `POST /api/admin/channels/{id}/access` (Admin and Dono, v0.9): make the channel private with
/// this access list, change the list, or (`private: None`) make it public again. Answer:
/// [`OkResponse`]. `403` not an admin, `404` unknown channel. Roles above Moderador in the list
/// and unknown accounts are dropped (Admin and Dono always have access). Every change is in the
/// moderation log ([`AUDIT_CHANNEL_ACCESS`]) and goes out at once: people who gain access get the
/// channel in their `ChannelsChanged`, people who lose it stop seeing it (and are taken out of its
/// voice room).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChannelAccessRequest {
    #[serde(default)]
    pub private: Option<PrivateAccess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRenameRequest {
    pub name: String,
}

/// The new order: every channel id exactly once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelReorderRequest {
    pub ids: Vec<ChannelId>,
}

/// v1.2: `POST /api/admin/categories/reorder` — the new order of the sidebar's channel
/// categories: every category id exactly once (channels are ordered by
/// [`ChannelReorderRequest`], categories by this).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryReorderRequest {
    pub ids: Vec<ChannelId>,
}

/// v1.1: `POST /api/admin/channels/{id}/category` — put a channel in a category
/// (`None` makes it standalone again).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetChannelCategoryRequest {
    pub category_id: Option<ChannelId>,
}

/// 2026-11-11: `POST /api/admin/channels/{id}` — edit a channel (Admin and Dono). Every field is
/// optional: only what is present changes. `name` follows the same rules as at creation
/// ([`CHANNEL_NAME_MAX`]); `topic` is the text channel's description (Discord's "Tópico", at most
/// [`CHANNEL_TOPIC_MAX`] characters); `bitrate` (bits per second) and `user_limit` (0 = unlimited)
/// only mean something on a voice channel and are ignored on a text one. Answer: [`OkResponse`].
/// `403` not an admin, `404` unknown channel, `400` an empty name or an out-of-range value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EditChannelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_limit: Option<i32>,
}

/// A channel's topic: 0 to this many characters.
pub const CHANNEL_TOPIC_MAX: usize = 1024;

/// 2026-11-11: `PUT /api/me/activity` — "I am playing `name`" (the game detection). The hub
/// stamps `started_at_ms` itself the first time it sees this name, so every viewer reads the same
/// clock; the body carries no timestamp. Answer: [`OkResponse`]. `DELETE /api/me/activity` clears
/// it (leaving the game). The activity is ephemeral — never persisted, gone with the connection —
/// and is announced to everybody through [`ServerEvent::PresenceChanged`], but only when the name
/// actually changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetActivityRequest {
    /// The game's display name, at most [`ACTIVITY_NAME_MAX`] characters.
    pub name: String,
}

/// A game's name: 1 to this many characters.
pub const ACTIVITY_NAME_MAX: usize = 128;

/// One entry of [`StructureReorderRequest::top`]: a category or a standalone channel, and where it
/// now sits in the sidebar's single top-level order (Discord's one `position` sequence per guild:
/// categories and loose channels share it, and the children of a category order among themselves).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureItem {
    pub id: ChannelId,
    pub position: i32,
}

/// The new order of the channels inside one category (by [`StructureItem`]-free id list, densest
/// first: the first id gets the smallest position).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureGroup {
    pub category_id: ChannelId,
    pub ids: Vec<ChannelId>,
}

/// 2026-11-11: `POST /api/admin/structure` — the whole sidebar order in ONE atomic batch, the way
/// the Discord client sends its single `PATCH /guilds/{id}/channels`. It replaces the pair
/// `/channels/reorder` + `/categories/reorder` for the drag-and-drop: those two rewrite their own
/// list's positions `0..n` and therefore destroy the interleaving between categories and loose
/// channels (move a loose channel and every category jumps). Here the client sends the complete
/// state and the hub rewrites it in one transaction, so the interleaving survives by construction.
///
/// The request must cover EVERYTHING: `top` holds every category and every standalone channel
/// exactly once; `groups` holds every channel that lives in a category, each in its category's
/// list exactly once. A request that misses or repeats an id is a `400` and changes nothing.
/// Answer: [`OkResponse`]. `403` not an admin. The change goes out at once as `ChannelsChanged` +
/// `CategoriesChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StructureReorderRequest {
    /// Categories and standalone channels, interleaved, in the new top-level order.
    pub top: Vec<StructureItem>,
    /// The channels inside each category (a category with no channels may be omitted).
    pub groups: Vec<StructureGroup>,
}

/// Channel names: 1 to this many characters.
pub const CHANNEL_NAME_MAX: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OkResponse {
    pub ok: bool,
}

/// One row of `GET /api/admin/users`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    pub user: User,
    pub has_password: bool,
    pub server_muted: bool,
    pub created_at_ms: i64,
    /// The manual half of the user's badges (v1.1): what an admin granted by hand, so the
    /// editor can tell them from the automatic rules (tenure, staff, first members).
    /// Older hubs do not send it: everyone reads as having no grants.
    #[serde(default)]
    pub granted: u64,
    /// v1.1: the member's ban, if any. A banned member cannot log in; the row stays so
    /// the owner can undo it ("Remover banimento").
    #[serde(default)]
    pub banned: Option<BanInfo>,
}

/// One row of the moderation log (`GET /api/admin/audit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub at_ms: i64,
    /// Who did it (`None`: the host, from the command line).
    #[serde(default)]
    pub actor: Option<User>,
    /// One of the `AUDIT_*` names (a newer hub may add more: show those raw).
    pub action: String,
    #[serde(default)]
    pub target: Option<User>,
    /// Free text: the channel, the role, an excerpt of a deleted message...
    #[serde(default)]
    pub detail: String,
}

pub const AUDIT_SERVER_MUTE: &str = "server_mute";
pub const AUDIT_SERVER_UNMUTE: &str = "server_unmute";
pub const AUDIT_DISCONNECT: &str = "disconnect";
pub const AUDIT_MOVE: &str = "move";
pub const AUDIT_STOP_STREAM: &str = "stop_stream";
pub const AUDIT_DELETE_MESSAGE: &str = "delete_message";
pub const AUDIT_SET_ROLE: &str = "set_role";
pub const AUDIT_SET_BADGES: &str = "set_badges";
pub const AUDIT_BAN: &str = "ban";
pub const AUDIT_UNBAN: &str = "unban";
/// v2.0: the owner erased the account (the name stays as a tombstone).
pub const AUDIT_DELETE_ACCOUNT: &str = "delete_account";
pub const AUDIT_KICK: &str = "kick";
pub const AUDIT_TIMEOUT: &str = "timeout";
pub const AUDIT_EDIT_MESSAGE: &str = "edit_message";
pub const AUDIT_PIN_MESSAGE: &str = "pin_message";
pub const AUDIT_UNPIN_MESSAGE: &str = "unpin_message";
pub const AUDIT_DELETE_DM_MESSAGE: &str = "delete_dm_message";
pub const AUDIT_ROLE_CREATE: &str = "role_create";
pub const AUDIT_ROLE_UPDATE: &str = "role_update";
pub const AUDIT_ROLE_DELETE: &str = "role_delete";
pub const AUDIT_ROLE_ASSIGN: &str = "role_assign";
/// v1.2: an admin edited the `@everyone` base mask.
pub const AUDIT_EVERYONE_PERMISSIONS: &str = "everyone_permissions";
/// v1.2: the server's custom emoji list changed.
pub const AUDIT_EMOJI_CREATE: &str = "emoji_create";
pub const AUDIT_EMOJI_RENAME: &str = "emoji_rename";
pub const AUDIT_EMOJI_DELETE: &str = "emoji_delete";
pub const AUDIT_RESET_PASSWORD: &str = "reset_password";
pub const AUDIT_CHANNEL_CREATE: &str = "channel_create";
pub const AUDIT_CHANNEL_RENAME: &str = "channel_rename";
pub const AUDIT_CHANNEL_DELETE: &str = "channel_delete";
pub const AUDIT_CHANNEL_REORDER: &str = "channel_reorder";
/// A channel was made private, its access list changed, or it was made public again (v0.9;
/// detail: the channel and, in Portuguese, who has access now).
pub const AUDIT_CHANNEL_ACCESS: &str = "channel_access";
/// Someone became the server's owner (detail: how, "codigo" or "pc-do-servidor").
pub const AUDIT_CLAIM_OWNER: &str = "claim_owner";
/// The owner handed the server over to the target.
pub const AUDIT_TRANSFER_OWNER: &str = "transfer_owner";
/// The host cleared the owner from the command line (`--reset-owner`).
pub const AUDIT_RESET_OWNER: &str = "reset_owner";
/// A moderator removed someone's profile picture (abuse).
pub const AUDIT_REMOVE_AVATAR: &str = "remove_avatar";
/// A moderator removed someone's profile banner (abuse).
pub const AUDIT_REMOVE_BANNER: &str = "remove_banner";

/// What a moderator did to *you* ([`ServerEvent::Moderated`], sent only to the target).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModAction {
    /// Server-muted: the voice server no longer accepts your microphone.
    ServerMute,
    ServerUnmute,
    /// Removed from the voice channel.
    Disconnect,
    /// Join this voice channel now (the hub also removes you from the old room shortly after).
    Move { channel_id: ChannelId },
    /// Your Go Live was ended: stop sharing.
    StopStream,
    /// v1.1: banned from the server (the connection dies right after this arrives).
    Banned { reason: String },
    /// v1.1 (Discord parity): kicked — removed from the server. The connection dies right after
    /// this arrives; the account stays (the name, the history), so a new invite brings the
    /// person back. `by` is who kicked (the event's own `by` carries the same person in full).
    Kicked { by: UserId, reason: String },
    /// v1.1 (Discord parity): timed out ("Timed Out") — silenced until `until_ms` (epoch
    /// milliseconds): no sending, no reacting, no speaking, and the login is refused while it
    /// runs. The connection dies right after this arrives; the minute `until_ms` passes the
    /// login works again by itself.
    TimedOut { by: UserId, until_ms: i64, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Text,
    Voice,
}

/// `GET /api/channels` -> `Vec<Channel>`: only the channels the caller may see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: ChannelId,
    pub name: String,
    pub kind: ChannelKind,
    pub position: i32,
    /// Private channel ("Canal privado", v0.9, no protocol bump): who may see it. `None` = public.
    /// Absent from the JSON when public (byte-identical to before), ignored by older apps.
    ///
    /// The hub enforces it for every person, whatever their app: somebody without access is never
    /// told the channel exists (not in `Ready` / `ChannelsChanged` / `GET /api/channels`), gets
    /// none of its events (messages, reactions, deletions, voice members, sounds), and every read
    /// of it (history, a message, an image, a reaction, a voice token) answers `404` as for an
    /// unknown id. Its voice room refuses them too (no token, and the hub removes a stray
    /// participant from LiveKit). So an older app simply never sees the private channels it has
    /// no access to; one that has access sees the channel without the lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<PrivateAccess>,
    /// v1.1: the category this channel belongs to (Discord-style categories). `None` = not in a
    /// category (standalone). Absent from the JSON when unset (byte-identical to before), ignored
    /// by older clients. The hub enforces it: you can only see channels in categories you have
    /// access to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_id: Option<ChannelId>,
    /// 2026-11-11: the text channel's topic (Discord's "Tópico"), shown under the header. Empty
    /// when unset: absent from the JSON (byte-identical to before), ignored by older clients.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub topic: String,
    /// 2026-11-11: the voice channel's bitrate in bits per second (Discord's default 64000).
    /// `None` = the hub's default. Same compatibility rules as `topic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i32>,
    /// 2026-11-11: the voice channel's user limit (0 = unlimited, Discord's semantics).
    /// `None` = unlimited. Same compatibility rules as `topic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_limit: Option<i32>,
}

impl Channel {
    /// May this person (with this role) see the channel?
    pub fn allows(&self, user: UserId, role: Role) -> bool {
        self.private.as_ref().is_none_or(|p| p.allows(user, role))
    }
}

/// One category of channels (v1.1): a collapsible group in the sidebar that holds text and/or
/// voice channels. Like Discord's categories: they have a name, a colour, a position for
/// ordering, and they can be collapsed/expanded by each user locally. The hub is the only writer;
/// the app renders from the list sent in `Ready` and `CategoriesChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChannelCategory {
    pub id: ChannelId,
    /// 1-32 characters.
    pub name: String,
    /// A `#rrggbb` colour for the category header.
    pub color: String,
    /// Display order among categories (and between categories and standalone channels).
    pub position: i32,
}

impl ChannelCategory {
    /// A new category with a generated id (the caller fills `id` from the hub's id mint).
    pub fn new(id: ChannelId, name: &str, color: &str, position: i32) -> Self {
        Self { id, name: name.to_owned(), color: color.to_owned(), position }
    }
}

/// A private channel's access list ([`Channel::private`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrivateAccess {
    /// Roles that may see it ("Cargos com acesso"): only [`Role::Moderator`] and [`Role::Member`]
    /// mean something (each on its own: Membro does not include Moderador), Admin and Dono always
    /// have access.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<Role>,
    /// Accounts that may see it whatever their role ("Pessoas com acesso").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<UserId>,
}

impl PrivateAccess {
    /// Admin and Dono always; anybody else by their role or by name. The hub checks the role
    /// permissions use (a staff member who still has to set a personal password counts as Membro).
    pub fn allows(&self, user: UserId, role: Role) -> bool {
        role >= Role::Admin || self.roles.contains(&role) || self.users.contains(&user)
    }

    /// The same list in its canonical form: only Moderador / Membro (once each, Moderador first),
    /// people sorted and once each.
    pub fn normalized(&self) -> PrivateAccess {
        let roles = [Role::Moderator, Role::Member].into_iter().filter(|r| self.roles.contains(r)).collect();
        let mut users = self.users.clone();
        users.sort_unstable();
        users.dedup();
        PrivateAccess { roles, users }
    }
}

/// The id of the implicit `@everyone` role: every member holds it, it is never deleted, and its
/// channel overwrite applies to everyone (Discord gives it the server's id; here a fixed sentinel).
pub const EVERYONE_ROLE: i64 = 0;

/// Whom a channel overwrite names: a custom role (including [`EVERYONE_ROLE`]) or one member.
/// Discord's `Permission Overwrite Object` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum OverwriteTarget {
    Role(i64),
    Member(UserId),
}

/// One channel override (Discord's `Permission Overwrite Object`): what a role or member gains and
/// loses on a single channel, on top of the server-wide base. `allow`/`deny` are [`perm`] masks.
/// Unlike a role (allow-only), an overwrite carries a deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelOverride {
    pub target: OverwriteTarget,
    #[serde(default)]
    pub allow: u64,
    #[serde(default)]
    pub deny: u64,
}

/// `GET /api/channels/{id}/messages?before=<MessageId>&limit=<n>` -> `Vec<Message>` (newest first, limit <= 100)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub channel_id: ChannelId,
    pub author: User,
    pub content: String,
    /// Unix epoch milliseconds (UTC).
    pub created_at_ms: i64,
    /// Images (added after v0.6.0, no protocol bump; see [`attachment`](crate::attachment)):
    /// absent from the JSON when there are none (byte-identical to before), ignored by older apps,
    /// which show `content` (the caption plus an `[imagem]` marker line). Show [`Message::caption`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Mentions, replies and reactions (v0.8, no protocol bump; see [`chat`](crate::chat)): all
    /// absent from the JSON when empty (byte-identical to before) and ignored by older apps.
    /// People this message mentions (user ids, checked by the hub).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<UserId>,
    /// `@todos` written by a Moderador or above: it mentions everybody.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mention_everyone: bool,
    /// The message this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyRef>,
    /// Emoji reactions, in the order they were first used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    /// When the message was last edited (v2.1): absent when never edited, ignored by older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at_ms: Option<i64>,
    /// Pinned in its channel (v2.1): absent when not pinned, ignored by older apps.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

/// `POST /api/voice/{channel_id}/join` -> [`VoiceJoinResponse`]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceJoinResponse {
    /// `ws://host:7880` style URL the client connects to.
    pub livekit_url: String,
    /// LiveKit access token for room `voice-<channel_id>`, identity = user id.
    pub livekit_token: String,
    pub room: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// `GET /api/link-preview?url=<http(s) url>` (authenticated), item 10. The *hub* fetches the page
/// (one fetch serves everyone, clients never contact arbitrary sites, the result is cached), and
/// answers `200` with this even when nothing could be fetched: then `title`, `description` and
/// `has_image` are empty and the client simply shows no card (the answer is deliberately the same
/// for "blocked", "failed" and "nothing to show"). `400` = not an http(s) URL, `429` = too many
/// fresh lookups. A hub older than v0.5 has no such route and answers `404`.
///
/// Added after v0.4.1 with no protocol bump: new endpoint, new type, nothing existing changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    /// The URL that was asked for (normalised: no fragment).
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The site's own name, or its domain.
    #[serde(default)]
    pub site_name: String,
    /// A thumbnail exists: `GET /api/link-preview/image?url=<the same url>` returns it as a JPEG
    /// of at most 400x225 (authenticated; `404` when there is none).
    #[serde(default)]
    pub has_image: bool,
    /// The thumbnail's size in pixels, so a client can reserve the space before it loads.
    #[serde(default)]
    pub image_w: u32,
    #[serde(default)]
    pub image_h: u32,
}

impl LinkPreview {
    /// Nothing worth a card: no text and no image.
    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.description.is_empty() && !self.has_image
    }
}

// ---------- WebSocket ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEvent {
    /// A plain chat message. `mentions`, `reply_to` and `reply_mention` (v0.8, no protocol bump;
    /// see [`chat`](crate::chat)) are absent when unused, so the JSON is byte-identical to before;
    /// an older hub ignores them. `mention_everyone` (v1.9) says the (sealed) text carries
    /// `@todos`: only a client that can read the text knows, and the hub still requires the
    /// [`perm::MENTION_EVERYONE`](crate::perm::MENTION_EVERYONE) bit from the author.
    SendMessage {
        channel_id: ChannelId,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<UserId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageId>,
        #[serde(default, skip_serializing_if = "is_false")]
        reply_mention: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        mention_everyone: bool,
    },
    /// Client tells the hub which voice channel it is in (None = left). Hub fans it out.
    /// `camera` (added in v0.4.x, no protocol bump) says the sender's webcam is on; `default`
    /// keeps older clients' JSON parsing (camera off), and older hubs ignore the unknown field.
    VoiceState {
        channel_id: Option<ChannelId>,
        muted: bool,
        deafened: bool,
        streaming: bool,
        #[serde(default)]
        camera: bool,
        /// With `streaming`: the live is audio-only ("Só áudio", no picture). Added in v0.5.x
        /// (no protocol bump): `default` keeps older clients' JSON parsing (a screen live), and
        /// older hubs ignore the unknown field.
        #[serde(default)]
        audio_only: bool,
    },
    Ping { nonce: u64 },
    /// Added in v0.2 item 7 (no protocol bump): the full set of streamers this client is watching
    /// right now (empty = none). Sent whenever the set changes and again after every reconnect.
    /// A hub that predates it answers the unknown variant with `Error { "invalid event" }`
    /// (see [`WATCH_STATE_REJECTED`]) and keeps the socket open; the client then stops sending it.
    WatchState { watching: Vec<UserId> },
    /// Soundboard (v0.5, no protocol bump; see [`sound`](crate::sound) for the whole feature):
    /// play this sound for the voice channel I am in. A hub that predates it answers the unknown
    /// variant with `Error { "invalid event" }`; a client never sends it then, because the
    /// soundboard is hidden when `GET /api/sounds` is `404`.
    PlaySound { sound_id: SoundId },
    /// v1.1 (no protocol bump): stop the sounds I played, for my voice channel. Only sent to a
    /// hub whose `SoundPlayed` events carry `stoppable: true` (an older hub would answer the
    /// unknown variant with `Error { "invalid event" }`). The hub relays it as
    /// [`ServerEvent::SoundStopped`], at most once per play.
    StopSound,
}

/// The exact error text a v0.2.0/v0.2.1 hub sends for an event it cannot parse. A client that
/// has just sent [`ClientEvent::WatchState`] and gets this back knows the hub is too old.
pub const WATCH_STATE_REJECTED: &str = "invalid event";

/// What a hub knows beyond v1.1 (2026-11-11: "Jogando X" + channel extras + the unified
/// reorder). Sent in [`ServerEvent::Ready`]; absent from an older hub's JSON, and an older
/// client ignores it. Each flag is skipped when false, so a hub that only knows part of this
/// sends just what it has — like [`ChatFeatures::private_channels`] — and `#[serde(default)]`
/// reads the missing ones back as `false`, exactly like that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerFeatures {
    /// The hub accepts `PUT`/`DELETE /api/me/activity` and announces
    /// [`ServerEvent::PresenceChanged`]'s `activity`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub activity: bool,
    /// Channels carry `topic`/`bitrate`/`user_limit` and `POST /api/admin/channels/{id}` edits
    /// them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub channel_extras: bool,
    /// `POST /api/admin/structure` reorders categories and channels in one atomic batch (the
    /// sidebar's drag-and-drop).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub structure_reorder: bool,
    /// v2.1: `POST /api/dms/{id}/close` hides a conversation from my list until a new line arrives.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dm_close: bool,
    /// v2.2: `POST /api/dms/{id}/delete` erases the conversation on my side (history, pins and
    /// preview) and takes it off my list until a new line arrives; the other side keeps theirs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dm_delete: bool,
}

impl ServerFeatures {
    /// Everything this version knows.
    pub const ALL: ServerFeatures =
        ServerFeatures { activity: true, channel_extras: true, structure_reorder: true, dm_close: true, dm_delete: true };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    /// First event after connecting: full snapshot so the client needs no extra calls.
    /// `account` (item 12) is only sent by hubs that know roles: its absence means an older hub.
    Ready {
        user: User,
        channels: Vec<Channel>,
        online: Vec<User>,
        voice: Vec<VoiceMember>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<Account>,
        /// v0.8: the hub knows mentions, replies and reactions (absent: an older hub).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<ChatFeatures>,
        /// v1.0.1: the hub's identity, the same as [`HealthResponse::server_id`] (absent: an
        /// older hub).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_id: Option<String>,
        /// v1.1: the server's custom roles (absent: a hub without them). The assignments
        /// ride each user (`role_ids`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_roles: Option<Vec<CustomRole>>,
        /// v1.1: the channel categories (absent: a hub without them). Rendered as collapsible
        /// sections in the sidebar. An older client logs and skips it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        categories: Option<Vec<ChannelCategory>>,
        /// v1.2: the base permissions of `@everyone` (absent: a hub without editable base
        /// permissions — the client then assumes [`perm::DEFAULT_EVERYONE`]). Custom roles
        /// add to these, exactly like Discord's allow bits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        everyone_allow: Option<u64>,
        /// v1.2: the server's custom emojis (absent: a hub without them).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emojis: Option<Vec<CustomEmoji>>,
        /// 2026-11-11: what this hub knows beyond v1.1 (absent: an older hub). An older client
        /// ignores it and keeps the v1.1 behaviour.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        features: Option<ServerFeatures>,
        /// v1.1 (KumaCord): the hub keeps Go Live hover previews (`PUT /api/me/stream-preview`,
        /// `GET /api/users/{id}/stream-preview`, see [`stream_preview`]). Absent / false: an
        /// older hub, the app neither uploads nor asks.
        #[serde(default, skip_serializing_if = "is_false")]
        stream_previews: bool,
    },
    MessageCreated { message: Message },
    UserOnline { user: User },
    UserOffline { user_id: UserId },
    VoiceStateChanged { member: VoiceMember },
    Pong { nonce: u64 },
    Error { error: String },
    // ---- item 12, no protocol bump (older clients log and skip events they do not know)
    /// A chat message was deleted (by its author or a moderator).
    MessageDeleted { channel_id: ChannelId, message_id: MessageId },
    /// The channel list changed (created, renamed, deleted, reordered, made private or public, or my
    /// access to a private one changed): the full new list of the channels I may see.
    ChannelsChanged { channels: Vec<Channel> },
    /// Someone's role changed.
    UserUpdated { user: User },
    /// v1.1: the custom roles changed (created, edited, deleted, or an assignment moved):
    /// the full new list, to everybody. An older client logs and skips it, and its own
    /// fixed-role UI keeps working unchanged.
    CustomRolesChanged { roles: Vec<CustomRole> },
    /// v1.1: the channel categories changed (created, edited, deleted, reordered):
    /// the full new list, to everybody. An older client logs and skips it, and its own
    /// fixed-channel UI keeps working unchanged.
    CategoriesChanged { categories: Vec<ChannelCategory> },
    /// v1.2: the base permissions of `@everyone` changed (an admin toggled one): the new
    /// mask, to everybody. Clients recompute what they gate; the hub already enforces it.
    EveryonePermissionsChanged { everyone_allow: u64 },
    /// v1.2: the custom emojis changed (upload, rename, delete): the full new list.
    EmojisChanged { emojis: Vec<CustomEmoji> },
    /// Only to the target: a moderator acted on you.
    Moderated { action: ModAction, by: User },
    // ---- soundboard, no protocol bump (older clients log and skip events they do not know)
    /// Someone played a sound in the voice channel `channel_id`: only that channel's members get
    /// this (the player too). Each client plays the clip locally.
    SoundPlayed {
        sound_id: SoundId,
        by: User,
        channel_id: ChannelId,
        /// v1.1: this hub relays [`ClientEvent::StopSound`] (absent / false: an older hub; the
        /// player can then only stop the sound for itself).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stoppable: bool,
    },
    /// v1.1: `by` stopped the sounds they played in the voice channel `channel_id` (only that
    /// channel's members get this, the player too). Older clients log and skip it.
    SoundStopped { by: UserId, channel_id: ChannelId },
    /// The soundboard changed (upload, rename, delete): the full new list, to everybody.
    SoundsChanged { sounds: Vec<Sound> },
    // ---- direct messages and private calls (see `dm.rs`), no protocol bump. Every one of these
    // goes only to the two people of the conversation (`DmRead`: only to the reader's own
    // connections); older clients log and skip them.
    /// A new line in one of my DMs (mine too, for my other devices; call lines included).
    DmMessageCreated { message: DmMessage },
    /// A DM line was deleted by its author.
    DmMessageDeleted { dm_id: DmId, message_id: DmMessageId },
    /// I read a DM up to `up_to` (on any of my devices).
    DmRead { dm_id: DmId, up_to: DmMessageId },
    /// A call is ringing: the callee's app rings, the caller's shows "Chamando...". Also sent again
    /// to a callee who connects while it still rings.
    CallInvite { call: DmCall },
    /// The callee answered: both join the private room.
    CallAccepted { call: DmCall },
    /// The callee declined (the call is over).
    CallDeclined { dm_id: DmId, call_id: CallId },
    /// The call is over (hung up, rang out, cancelled...).
    CallEnded { dm_id: DmId, call_id: CallId, reason: CallEndReason },
    // ---- profiles (v0.6), no protocol bump (older clients log and skip events they do not know)
    /// Somebody's presence or custom status changed, or (right after `Ready`, once per person
    /// whose state is not plain "online, no status") what it is. `status: None` = no status. Never
    /// sent to others about an invisible person: they just go offline (see [`Presence`]).
    PresenceChanged {
        user_id: UserId,
        presence: Presence,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<CustomStatus>,
        /// 2026-11-11: what this person is playing ("Jogando X" — the game detection). Absent
        /// when nothing is being played (or an older hub/app: ignored by both). Ephemeral: gone
        /// when the connection dies, never persisted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<Activity>,
    },
    // ---- reactions (v0.8, see `chat.rs`), no protocol bump (older clients log and skip them)
    /// `user_id` put `emoji` on a channel message (`added`) or took it off. To everybody who may
    /// see the channel (as every channel event: messages, deletions, voice members, sounds).
    ReactionChanged { channel_id: ChannelId, message_id: MessageId, emoji: String, user_id: UserId, added: bool },
    /// The same on a DM line: only to the two people of the conversation.
    DmReactionChanged { dm_id: DmId, message_id: DmMessageId, emoji: String, user_id: UserId, added: bool },
    // ---- edits and pins (v2.1), no protocol bump (older clients log and skip them)
    /// The author edited a channel message: the message as it is now (with the new content and
    /// `edited_at_ms`). To everybody who may see the channel.
    MessageEdited { message: Message },
    /// `message_id` of `channel_id` was pinned (`pinned: true`) or unpinned. To everybody who may
    /// see the channel.
    MessagePinned { channel_id: ChannelId, message_id: MessageId, pinned: bool },
    /// The author edited a DM line: the line as it is now. Only to the two people.
    DmMessageEdited { message: DmMessage },
    /// A DM line was pinned or unpinned. Only to the two people.
    DmMessagePinned { dm_id: DmId, message_id: DmMessageId, pinned: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceMember {
    pub user: User,
    pub channel_id: Option<ChannelId>,
    pub muted: bool,
    pub deafened: bool,
    pub streaming: bool,
    /// Streamers this member is watching (only people streaming in the same voice channel are
    /// ever listed). Added in v0.2 item 7: `default` keeps older hubs' JSON parsing, and older
    /// clients ignore the unknown field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watching: Vec<UserId>,
    /// This member's webcam is on. Added after v0.3.0 (no protocol bump): `default` keeps older
    /// hubs' JSON parsing, `skip_serializing_if` keeps the camera-off JSON byte-identical to
    /// before, and older clients ignore the unknown field.
    #[serde(default, skip_serializing_if = "is_false")]
    pub camera: bool,
    /// Server-muted by a moderator (item 12): the voice server refuses this member's microphone,
    /// whatever their own mute button says. Same compatibility rules as `camera`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub server_muted: bool,
    /// This member's live (`streaming`) is audio-only ("Só áudio"): everybody can tell, not just
    /// the people in the voice room that see the LiveKit tracks. Added in v0.5.x (no protocol
    /// bump), same compatibility rules as `camera`: `default` for older hubs' JSON, skipped when
    /// false so the JSON is byte-identical to v0.5.0's, ignored by older clients.
    #[serde(default, skip_serializing_if = "is_false")]
    pub audio_only: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire types exactly as v0.2.0/v0.2.1 had them (no `watching`, no `WatchState`).
    mod v020 {
        use super::super::{ChannelId, User};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct VoiceMember {
            pub user: User,
            pub channel_id: Option<ChannelId>,
            pub muted: bool,
            pub deafened: bool,
            pub streaming: bool,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ServerEvent {
            Ready { user: User, channels: Vec<super::super::Channel>, online: Vec<User>, voice: Vec<VoiceMember> },
            VoiceStateChanged { member: VoiceMember },
            Pong { nonce: u64 },
            Error { error: String },
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ClientEvent {
            VoiceState { channel_id: Option<ChannelId>, muted: bool, deafened: bool, streaming: bool },
            Ping { nonce: u64 },
        }
    }

    fn user(id: i64) -> User {
        User::new(UserId(id), format!("u{id}"))
    }

    /// v1.9.4: o hub (`min_client_version`) e o cliente (feed de atualização) comparam
    /// versões com o MESMO parser — se os dois lados lessem diferente, um cliente novo
    /// poderia ser barrado por um hub que leu a versão de outro jeito.
    #[test]
    fn versoes_sao_lidas_igual_dos_dois_lados() {
        assert_eq!(parse_version("1.9.4"), Some((1, 9, 4)));
        assert_eq!(parse_version("v1.9.4"), Some((1, 9, 4)));
        assert_eq!(parse_version(" V1.9 "), Some((1, 9, 0)), "sem patch conta como 0");
        assert_eq!(parse_version("1.9.4-beta.1"), Some((1, 9, 4)), "o sufixo não muda a ordem");
        // Número, não texto: 1.10.0 vem DEPOIS de 1.9.9 (o erro clássico de comparar string).
        assert!(parse_version("1.10.0") > parse_version("1.9.9"));
        assert_eq!(parse_version("lixo"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn json_from_an_old_hub_has_no_watching_and_still_parses() {
        let old = v020::VoiceMember { user: user(2), channel_id: Some(ChannelId(5)), muted: false, deafened: true, streaming: true };
        let json = serde_json::to_string(&old).unwrap();
        let new: VoiceMember = serde_json::from_str(&json).unwrap();
        assert!(new.watching.is_empty());
        assert_eq!((new.user, new.channel_id, new.deafened, new.streaming), (user(2), Some(ChannelId(5)), true, true));
        // The whole event too.
        let ev = serde_json::to_string(&v020::ServerEvent::VoiceStateChanged { member: old }).unwrap();
        assert!(matches!(serde_json::from_str::<ServerEvent>(&ev), Ok(ServerEvent::VoiceStateChanged { .. })));
    }

    #[test]
    fn json_from_a_new_hub_is_ignored_by_the_old_shape() {
        let m = VoiceMember { user: user(3), channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming: false, watching: vec![UserId(2), UserId(9)], camera: false, server_muted: false, audio_only: false };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("\"watching\":[2,9]"));
        let old: v020::VoiceMember = serde_json::from_str(&json).unwrap();
        assert_eq!((old.user, old.channel_id, old.muted), (user(3), Some(ChannelId(5)), true));
        // Inside the events an old client parses.
        let ev = ServerEvent::VoiceStateChanged { member: m.clone() };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(matches!(serde_json::from_str::<v020::ServerEvent>(&json), Ok(v020::ServerEvent::VoiceStateChanged { .. })));
        let ready = ServerEvent::Ready { user: user(1), channels: vec![], online: vec![user(1)], voice: vec![m], account: None, chat: None, server_id: None, custom_roles: None, categories: None, features: None, everyone_allow: None, emojis: None, stream_previews: false };
        let json = serde_json::to_string(&ready).unwrap();
        assert!(matches!(serde_json::from_str::<v020::ServerEvent>(&json), Ok(v020::ServerEvent::Ready { .. })));
    }

    #[test]
    fn nobody_watching_serialises_exactly_as_before() {
        let m = VoiceMember { user: user(3), channel_id: None, muted: false, deafened: false, streaming: false, watching: vec![], camera: false, server_muted: false, audio_only: false };
        assert!(!serde_json::to_string(&m).unwrap().contains("watching"));
    }

    /// `ServerFeatures` is skipped flag by flag, so a hub that knows only part of it sends a partial
    /// object: every missing flag has to read back as `false`, not fail the whole event (which is
    /// what a plain derive would do, and would cost the app its `Ready`).
    #[test]
    fn a_partial_features_object_reads_the_missing_flags_as_off() {
        assert_eq!(serde_json::to_string(&ServerFeatures::ALL).unwrap(), r#"{"activity":true,"channel_extras":true,"structure_reorder":true,"dm_close":true,"dm_delete":true}"#);
        assert_eq!(serde_json::to_string(&ServerFeatures { activity: true, ..Default::default() }).unwrap(), r#"{"activity":true}"#);
        assert_eq!(serde_json::to_string(&ServerFeatures::default()).unwrap(), "{}", "nothing set: nothing sent");
        assert_eq!(serde_json::from_str::<ServerFeatures>(r#"{"activity":true}"#).unwrap(), ServerFeatures { activity: true, ..Default::default() });
        assert_eq!(serde_json::from_str::<ServerFeatures>("{}").unwrap(), ServerFeatures::default());
        // ...and inside the event an older hub's `Ready` does not carry: absent means "no features".
        let ready = ServerEvent::Ready {
            user: user(1),
            channels: vec![],
            online: vec![],
            voice: vec![],
            account: None,
            chat: None,
            server_id: None,
            custom_roles: None,
            categories: None,
            features: None,
            everyone_allow: None,
            emojis: None,
            stream_previews: false,
        };
        let json = serde_json::to_string(&ready).unwrap();
        assert!(!json.contains("features"), "{json}");
        assert!(matches!(serde_json::from_str::<ServerEvent>(&json), Ok(ServerEvent::Ready { features: None, .. })));
        // A hub that knows one flag: the app reads the rest as off and keeps the v1.1 behaviour.
        let one = r#"{"type":"ready","user":{"id":1,"username":"a"},"channels":[],"online":[],"voice":[],"features":{"activity":true}}"#;
        assert!(matches!(serde_json::from_str::<ServerEvent>(one), Ok(ServerEvent::Ready { features: Some(f), .. }) if f == ServerFeatures { activity: true, ..Default::default() }));
    }

    #[test]
    fn watch_state_wire_shape_and_old_hub_reaction() {
        let ev = ClientEvent::WatchState { watching: vec![UserId(4), UserId(7)] };
        let json = serde_json::to_string(&ev).unwrap();
        assert_eq!(json, r#"{"type":"watch_state","watching":[4,7]}"#);
        assert!(matches!(serde_json::from_str::<ClientEvent>(&json), Ok(ClientEvent::WatchState { watching }) if watching == [UserId(4), UserId(7)]));
        // The old hub's enum has no such variant: it fails to parse (and answers `Error`).
        assert!(serde_json::from_str::<v020::ClientEvent>(&json).is_err());
        // Old client events are still understood.
        let old = serde_json::to_string(&v020::ClientEvent::Ping { nonce: 3 }).unwrap();
        assert!(matches!(serde_json::from_str::<ClientEvent>(&old), Ok(ClientEvent::Ping { nonce: 3 })));
    }

    #[test]
    fn stop_sound_wire_shape_and_old_shapes() {
        let stop = serde_json::to_string(&ClientEvent::StopSound).unwrap();
        assert_eq!(stop, r#"{"type":"stop_sound"}"#);
        assert!(matches!(serde_json::from_str::<ClientEvent>(&stop), Ok(ClientEvent::StopSound)));
        // An old hub's enum has no such variant: it answers `Error { "invalid event" }`.
        assert!(serde_json::from_str::<v020::ClientEvent>(&stop).is_err());
        // A play without `stoppable` (an older hub) reads as false, and false is skipped on the wire.
        let id = SoundId("3".into());
        let old_play = r#"{"type":"sound_played","sound_id":"3","by":{"id":1,"username":"u1"},"channel_id":2}"#;
        assert_eq!(serde_json::to_string(&ServerEvent::SoundPlayed { sound_id: id.clone(), by: user(1), channel_id: ChannelId(2), stoppable: false }).unwrap(), old_play);
        assert!(matches!(serde_json::from_str::<ServerEvent>(old_play), Ok(ServerEvent::SoundPlayed { stoppable: false, .. })));
        let new_play = serde_json::to_string(&ServerEvent::SoundPlayed { sound_id: id, by: user(1), channel_id: ChannelId(2), stoppable: true }).unwrap();
        assert_eq!(new_play, r#"{"type":"sound_played","sound_id":"3","by":{"id":1,"username":"u1"},"channel_id":2,"stoppable":true}"#);
        assert!(matches!(serde_json::from_str::<ServerEvent>(&new_play), Ok(ServerEvent::SoundPlayed { stoppable: true, .. })));
        // v1.1 `SoundStopped`: v1.0 clients log and skip it.
        let stopped = serde_json::to_string(&ServerEvent::SoundStopped { by: UserId(1), channel_id: ChannelId(2) }).unwrap();
        assert_eq!(stopped, r#"{"type":"sound_stopped","by":1,"channel_id":2}"#);
        assert!(matches!(serde_json::from_str::<ServerEvent>(&stopped), Ok(ServerEvent::SoundStopped { by: UserId(1), channel_id: ChannelId(2) })));
        assert!(serde_json::from_str::<v041::ServerEvent>(&stopped).is_err());
        assert!(serde_json::from_str::<v041::ServerEvent>(&new_play).is_err(), "old client has no SoundPlayed at all");
    }

    /// The wire types exactly as v0.3.0 had them (`watching`, but no `camera`).
    mod v030 {
        use super::super::{ChannelId, User, UserId};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct VoiceMember {
            pub user: User,
            pub channel_id: Option<ChannelId>,
            pub muted: bool,
            pub deafened: bool,
            pub streaming: bool,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub watching: Vec<UserId>,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ClientEvent {
            VoiceState { channel_id: Option<ChannelId>, muted: bool, deafened: bool, streaming: bool },
            Ping { nonce: u64 },
        }
    }

    #[test]
    fn camera_off_serialises_exactly_as_v030() {
        let m = VoiceMember { user: user(3), channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming: true, watching: vec![UserId(2)], camera: false, server_muted: false, audio_only: false };
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains("camera"));
        let old = v030::VoiceMember { user: user(3), channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming: true, watching: vec![UserId(2)] };
        assert_eq!(json, serde_json::to_string(&old).unwrap());
    }

    #[test]
    fn camera_on_is_ignored_by_the_v030_and_v020_shapes() {
        let m = VoiceMember { user: user(4), channel_id: Some(ChannelId(5)), muted: false, deafened: true, streaming: false, watching: vec![], camera: true, server_muted: false, audio_only: false };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("\"camera\":true"));
        let o3: v030::VoiceMember = serde_json::from_str(&json).unwrap();
        assert_eq!((o3.user, o3.channel_id, o3.deafened), (user(4), Some(ChannelId(5)), true));
        let o2: v020::VoiceMember = serde_json::from_str(&json).unwrap();
        assert_eq!((o2.user, o2.channel_id, o2.deafened), (user(4), Some(ChannelId(5)), true));
        let ev = serde_json::to_string(&ServerEvent::VoiceStateChanged { member: m }).unwrap();
        assert!(matches!(serde_json::from_str::<v020::ServerEvent>(&ev), Ok(v020::ServerEvent::VoiceStateChanged { .. })));
    }

    #[test]
    fn json_without_camera_parses_with_camera_off() {
        let old = v030::VoiceMember { user: user(2), channel_id: Some(ChannelId(5)), muted: false, deafened: false, streaming: true, watching: vec![UserId(9)] };
        let new: VoiceMember = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert!(!new.camera);
        assert_eq!(new.watching, vec![UserId(9)]);
        let old = v020::VoiceMember { user: user(2), channel_id: None, muted: false, deafened: false, streaming: false };
        assert!(!serde_json::from_str::<VoiceMember>(&serde_json::to_string(&old).unwrap()).unwrap().camera);
    }

    #[test]
    fn voice_state_camera_is_compatible_both_ways() {
        // An old client's VoiceState (no camera) parses on a new hub with camera off.
        let old = serde_json::to_string(&v030::ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming: false }).unwrap();
        assert!(matches!(
            serde_json::from_str::<ClientEvent>(&old),
            Ok(ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: true, camera: false, .. })
        ));
        // A new client's VoiceState (with camera) is still understood by an old hub's shape.
        let new = serde_json::to_string(&ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: false, deafened: false, streaming: true, camera: true, audio_only: false }).unwrap();
        assert!(new.contains("\"camera\":true"));
        assert!(matches!(
            serde_json::from_str::<v020::ClientEvent>(&new),
            Ok(v020::ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), streaming: true, .. })
        ));
    }

    /// The wire types exactly as v0.4.1 had them (no roles, no personal passwords, no
    /// `server_muted`, none of the item-12 events).
    mod v041 {
        use super::super::{Channel, ChannelId, MessageId, UserId};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct User {
            pub id: UserId,
            pub username: String,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        pub struct LoginRequest {
            pub username: String,
            pub server_password: String,
            pub protocol_version: u32,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        pub struct LoginResponse {
            pub token: String,
            pub user: User,
            pub server_name: String,
        }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct Message {
            pub id: MessageId,
            pub channel_id: ChannelId,
            pub author: User,
            pub content: String,
            pub created_at_ms: i64,
        }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct VoiceMember {
            pub user: User,
            pub channel_id: Option<ChannelId>,
            pub muted: bool,
            pub deafened: bool,
            pub streaming: bool,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub watching: Vec<UserId>,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            pub camera: bool,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ServerEvent {
            Ready { user: User, channels: Vec<Channel>, online: Vec<User>, voice: Vec<VoiceMember> },
            MessageCreated { message: Message },
            UserOnline { user: User },
            UserOffline { user_id: UserId },
            VoiceStateChanged { member: VoiceMember },
            Pong { nonce: u64 },
            Error { error: String },
        }
    }

    fn role_user(id: i64, role: Role) -> User {
        User { id: UserId(id), username: format!("u{id}"), role, flags: 0, role_ids: Vec::new(), avatar: None, display_name: None, banner: None, avatar_animated: false, banner_animated: false }
    }

    #[test]
    fn a_member_serialises_exactly_as_v041() {
        let u = User::new(UserId(7), "Ana");
        let old = v041::User { id: UserId(7), username: "Ana".into() };
        assert_eq!(serde_json::to_string(&u).unwrap(), serde_json::to_string(&old).unwrap());
        let m = VoiceMember { user: u, channel_id: Some(ChannelId(2)), muted: true, deafened: false, streaming: false, watching: vec![], camera: true, server_muted: false, audio_only: false };
        let old = v041::VoiceMember { user: old, channel_id: Some(ChannelId(2)), muted: true, deafened: false, streaming: false, watching: vec![], camera: true };
        assert_eq!(serde_json::to_string(&m).unwrap(), serde_json::to_string(&old).unwrap());
        // A plain login request too.
        let req = LoginRequest { username: "Ana".into(), server_password: "x".into(), protocol_version: PROTOCOL_VERSION, ..Default::default() };
        let old = v041::LoginRequest { username: "Ana".into(), server_password: "x".into(), protocol_version: PROTOCOL_VERSION };
        assert_eq!(serde_json::to_string(&req).unwrap(), serde_json::to_string(&old).unwrap());
    }

    #[test]
    fn v041_json_parses_as_members_without_account() {
        let old = v041::ServerEvent::Ready {
            user: v041::User { id: UserId(1), username: "a".into() },
            channels: vec![],
            online: vec![v041::User { id: UserId(1), username: "a".into() }],
            voice: vec![v041::VoiceMember {
                user: v041::User { id: UserId(1), username: "a".into() },
                channel_id: Some(ChannelId(3)),
                muted: false,
                deafened: false,
                streaming: true,
                watching: vec![],
                camera: false,
            }],
        };
        let new: ServerEvent = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        let ServerEvent::Ready { user, voice, account, .. } = new else { panic!() };
        assert_eq!(user.role, Role::Member);
        assert_eq!(account, None, "an old hub sends no account: the client hides the role UI");
        assert!(!voice[0].server_muted);
        let resp = v041::LoginResponse { token: "t".into(), user: v041::User { id: UserId(1), username: "a".into() }, server_name: "s".into() };
        let new: LoginResponse = serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
        assert_eq!((new.user.role, new.device_token), (Role::Member, None));
        // An old client's login (no personal password) reads with nothing new set.
        let old = v041::LoginRequest { username: "a".into(), server_password: "".into(), protocol_version: 1 };
        let new: LoginRequest = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert!(new.password.is_none() && new.device_token.is_none() && !new.remember_device);
    }

    #[test]
    fn new_json_is_read_by_the_v041_shapes() {
        let admin = role_user(2, Role::Admin);
        let json = serde_json::to_string(&admin).unwrap();
        assert!(json.contains("\"role\":\"admin\""));
        assert_eq!(serde_json::from_str::<v041::User>(&json).unwrap(), v041::User { id: UserId(2), username: "u2".into() });
        let m = VoiceMember { user: admin.clone(), channel_id: Some(ChannelId(3)), muted: false, deafened: false, streaming: false, watching: vec![], camera: false, server_muted: true, audio_only: false };
        let json = serde_json::to_string(&ServerEvent::VoiceStateChanged { member: m.clone() }).unwrap();
        assert!(json.contains("\"server_muted\":true"));
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&json), Ok(v041::ServerEvent::VoiceStateChanged { .. })));
        let ready = ServerEvent::Ready {
            user: admin.clone(),
            channels: vec![],
            online: vec![admin.clone()],
            voice: vec![m],
            account: Some(Account { has_password: true, must_set_password: false, ..Default::default() }),
            chat: None,
            server_id: Some("0123456789abcdef0123456789abcdef".into()),
            custom_roles: None,
            categories: None,
            features: None,
            everyone_allow: None,
            emojis: None,
            stream_previews: false,
        };
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&serde_json::to_string(&ready).unwrap()), Ok(v041::ServerEvent::Ready { .. })));
        let msg = Message { id: MessageId(1), channel_id: ChannelId(1), author: admin.clone(), content: "oi".into(), created_at_ms: 5, attachments: vec![], mentions: vec![], mention_everyone: false, reply: None, reactions: vec![], edited_at_ms: None, pinned: false };
        let json = serde_json::to_string(&ServerEvent::MessageCreated { message: msg }).unwrap();
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&json), Ok(v041::ServerEvent::MessageCreated { .. })));
        let resp = LoginResponse { token: "t".into(), user: admin, server_name: "s".into(), device_token: Some("d".into()) };
        assert!(serde_json::from_str::<v041::LoginResponse>(&serde_json::to_string(&resp).unwrap()).is_ok());
        // The new events are unknown to an old client: it fails to parse them and skips them.
        for ev in [
            ServerEvent::MessageDeleted { channel_id: ChannelId(1), message_id: MessageId(2) },
            ServerEvent::ChannelsChanged { channels: vec![] },
            ServerEvent::UserUpdated { user: role_user(3, Role::Moderator) },
            ServerEvent::Moderated { action: ModAction::Move { channel_id: ChannelId(4) }, by: role_user(1, Role::Owner) },
        ] {
            let json = serde_json::to_string(&ev).unwrap();
            assert!(serde_json::from_str::<v041::ServerEvent>(&json).is_err(), "{json}");
            assert!(serde_json::from_str::<ServerEvent>(&json).is_ok(), "{json}");
        }
    }

    #[test]
    fn wire_names_of_the_new_types() {
        assert_eq!(serde_json::to_string(&Role::Moderator).unwrap(), "\"moderator\"");
        assert_eq!(serde_json::from_str::<Role>("\"owner\"").unwrap(), Role::Owner);
        assert_eq!(serde_json::from_str::<Role>("\"superstar\"").unwrap(), Role::Member, "unknown roles read as member");
        assert_eq!(serde_json::to_string(&ModAction::Move { channel_id: ChannelId(4) }).unwrap(), r#"{"kind":"move","channel_id":4}"#);
        assert_eq!(serde_json::to_string(&ModAction::ServerMute).unwrap(), r#"{"kind":"server_mute"}"#);
        let ev = ServerEvent::MessageDeleted { channel_id: ChannelId(1), message_id: MessageId(2) };
        assert_eq!(serde_json::to_string(&ev).unwrap(), r#"{"type":"message_deleted","channel_id":1,"message_id":2}"#);
    }

    /// v1.1 (Discord parity): kick and timeout ride `Moderated` the way the ban does, carrying
    /// who did it and (for the timeout) when it ends.
    #[test]
    fn kicked_and_timed_out_carry_who_and_when() {
        assert_eq!(
            serde_json::to_string(&ModAction::Kicked { by: UserId(2), reason: "briga".into() }).unwrap(),
            r#"{"kind":"kicked","by":2,"reason":"briga"}"#
        );
        assert!(matches!(
            serde_json::from_str::<ModAction>(r#"{"kind":"kicked","by":2,"reason":"briga"}"#).unwrap(),
            ModAction::Kicked { by, reason } if by == UserId(2) && reason == "briga"
        ));
        assert_eq!(
            serde_json::to_string(&ModAction::TimedOut { by: UserId(2), until_ms: 1700000000000, reason: String::new() }).unwrap(),
            r#"{"kind":"timed_out","by":2,"until_ms":1700000000000,"reason":""}"#
        );
        // ...and inside the event that carries them, including an empty reason.
        let ev = ServerEvent::Moderated { action: ModAction::TimedOut { by: UserId(2), until_ms: 7, reason: "flood".into() }, by: role_user(1, Role::Admin) };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(matches!(
            serde_json::from_str::<ServerEvent>(&json).unwrap(),
            ServerEvent::Moderated { action: ModAction::TimedOut { by, until_ms: 7, reason }, .. } if by == UserId(2) && reason == "flood"
        ));
    }

    #[test]
    fn permission_matrix() {
        use Role::*;
        assert!(!Member.can_moderate() && Moderator.can_moderate() && Admin.can_moderate() && Owner.can_moderate());
        assert!(!Moderator.can_manage_channels() && Admin.can_manage_channels() && Owner.can_manage_channels());
        assert!(!Moderator.can_admin() && Admin.can_admin());
        assert!(!Admin.can_reset_passwords() && Owner.can_reset_passwords());
        // Person actions: strictly above the target.
        assert!(Moderator.outranks(Member) && !Moderator.outranks(Moderator) && !Moderator.outranks(Admin));
        assert!(Admin.outranks(Moderator) && !Admin.outranks(Admin) && Owner.outranks(Admin));
        assert!(!Member.outranks(Member));
        // Roles.
        assert!(Owner.can_set_role(Member, Admin) && Owner.can_set_role(Admin, Member));
        assert!(Admin.can_set_role(Member, Moderator) && Admin.can_set_role(Moderator, Member));
        assert!(!Admin.can_set_role(Member, Admin) && !Admin.can_set_role(Admin, Member));
        assert!(!Moderator.can_set_role(Member, Moderator));
        assert!(!Owner.can_set_role(Member, Owner) && !Owner.can_set_role(Owner, Member) && !Owner.can_set_role(Admin, Admin));
        assert_eq!(Admin.assignable(), vec![Member, Moderator]);
        assert!(Moderator.assignable().is_empty());
    }

    // ---- profile pictures: compatibility with the shapes before them

    /// `User` exactly as the roles release (item 12, before profile pictures) had it.
    mod v050roles {
        use super::super::{Role, UserId};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct User {
            pub id: UserId,
            pub username: String,
            #[serde(default, skip_serializing_if = "Role::is_member")]
            pub role: Role,
        }
    }

    #[test]
    fn a_user_without_a_picture_serialises_exactly_as_before() {
        let u = User::new(UserId(7), "Ana");
        assert_eq!(serde_json::to_string(&u).unwrap(), r#"{"id":7,"username":"Ana"}"#);
        let old = v041::User { id: UserId(7), username: "Ana".into() };
        assert_eq!(serde_json::to_string(&u).unwrap(), serde_json::to_string(&old).unwrap());
        let staff = role_user(2, Role::Admin);
        let old = v050roles::User { id: UserId(2), username: "u2".into(), role: Role::Admin };
        assert_eq!(serde_json::to_string(&staff).unwrap(), serde_json::to_string(&old).unwrap());
    }

    #[test]
    fn badges_travel_the_wire_and_default_to_none() {
        // A badged user carries the field; a badge-less one stays byte-identical to before.
        let mut u = User::new(UserId(7), "Ana");
        u.flags = badge::STAFF | badge::TENURE_12M;
        let json = serde_json::to_string(&u).unwrap();
        assert!(json.contains(r#""flags":"#), "the flags field must appear: {json}");
        // Old hubs: the field is absent.
        let old: User = serde_json::from_str(r#"{"id":7,"username":"Ana"}"#).unwrap();
        assert_eq!(old.flags, 0);
        // And a round trip keeps the bits.
        let back: User = serde_json::from_str(&json).unwrap();
        assert_eq!(back.flags, badge::STAFF | badge::TENURE_12M);
    }

    #[test]
    fn the_tenure_ladder_is_cumulative_by_months() {
        assert_eq!(badge::tenure_bits(0), 0);
        assert_eq!(badge::tenure_bits(1), badge::TENURE_1M);
        assert_eq!(badge::tenure_bits(2), badge::TENURE_1M);
        assert_eq!(badge::tenure_bits(11), badge::TENURE_1M | badge::TENURE_3M | badge::TENURE_6M);
        assert_eq!(badge::tenure_bits(12), badge::TENURE_1M | badge::TENURE_3M | badge::TENURE_6M | badge::TENURE_12M);
        let all = badge::tenure_bits(u64::MAX / 2); // any huge age: every tier reached
        assert_eq!(all & badge::TENURE_72M, badge::TENURE_72M);
        // Every grantable bit is a single, distinct power of two.
        assert_eq!(badge::GRANTABLE.count_ones(), 21, "21 grantable badges");
    }

    #[test]
    fn json_from_older_hubs_parses_without_a_picture() {
        let u: User = serde_json::from_str(r#"{"id":7,"username":"Ana"}"#).unwrap();
        assert_eq!(u.avatar, None);
        let u: User = serde_json::from_str(r#"{"id":7,"username":"Ana","role":"moderator"}"#).unwrap();
        assert_eq!((u.role, u.avatar), (Role::Moderator, None));
        // Events and messages of the previous shapes.
        let old = v041::ServerEvent::UserOnline { user: v041::User { id: UserId(1), username: "a".into() } };
        let ev: ServerEvent = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert!(matches!(ev, ServerEvent::UserOnline { user } if user.avatar.is_none()));
        let msg = v041::Message { id: MessageId(1), channel_id: ChannelId(2), author: v041::User { id: UserId(1), username: "a".into() }, content: "oi".into(), created_at_ms: 3 };
        let m: Message = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
        assert_eq!(m.author.avatar, None);
    }

    #[test]
    fn a_picture_is_ignored_by_the_older_shapes() {
        let mut u = role_user(3, Role::Moderator);
        u.avatar = Some("0123abcd".into());
        let json = serde_json::to_string(&u).unwrap();
        assert!(json.contains(r#""avatar":"0123abcd""#));
        assert_eq!(serde_json::from_str::<v041::User>(&json).unwrap(), v041::User { id: UserId(3), username: "u3".into() });
        assert_eq!(serde_json::from_str::<v050roles::User>(&json).unwrap().role, Role::Moderator);
        assert_eq!(serde_json::from_str::<User>(&json).unwrap(), u);
        // Inside the events an old client understands.
        let online = serde_json::to_string(&ServerEvent::UserOnline { user: u.clone() }).unwrap();
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&online), Ok(v041::ServerEvent::UserOnline { .. })));
        let m = VoiceMember { user: u.clone(), channel_id: Some(ChannelId(3)), muted: false, deafened: false, streaming: false, watching: vec![], camera: false, server_muted: false, audio_only: false };
        let json = serde_json::to_string(&ServerEvent::VoiceStateChanged { member: m }).unwrap();
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&json), Ok(v041::ServerEvent::VoiceStateChanged { .. })));
        let msg = Message { id: MessageId(1), channel_id: ChannelId(2), author: u.clone(), content: "oi".into(), created_at_ms: 3, attachments: vec![], mentions: vec![], mention_everyone: false, reply: None, reactions: vec![], edited_at_ms: None, pinned: false };
        let json = serde_json::to_string(&ServerEvent::MessageCreated { message: msg }).unwrap();
        assert!(matches!(serde_json::from_str::<v041::ServerEvent>(&json), Ok(v041::ServerEvent::MessageCreated { .. })));
        // `UserUpdated` (the broadcast of a change) is unknown to a v0.4.1 client, which skips it.
        let upd = serde_json::to_string(&ServerEvent::UserUpdated { user: u }).unwrap();
        assert!(serde_json::from_str::<v041::ServerEvent>(&upd).is_err());
        assert!(matches!(serde_json::from_str::<ServerEvent>(&upd), Ok(ServerEvent::UserUpdated { user }) if user.avatar.as_deref() == Some("0123abcd")));
    }

    // ---- server owner: compatibility with the Account of the roles release

    #[test]
    fn account_without_owner_fields_is_byte_identical_to_v050() {
        let a = Account { has_password: true, must_set_password: false, ..Default::default() };
        assert_eq!(serde_json::to_string(&a).unwrap(), r#"{"has_password":true,"must_set_password":false}"#);
        // What a v0.5.0 hub sends reads as "an owner exists, not pinned".
        let old: Account = serde_json::from_str(r#"{"has_password":false,"must_set_password":true}"#).unwrap();
        assert_eq!(old, Account { has_password: false, must_set_password: true, no_owner: false, owner_pinned: false });
        let none: Account = serde_json::from_str("{}").unwrap();
        assert_eq!(none, Account::default());
        // The new fields are written only when set, and an old client (which ignores them) parses it.
        let a = Account { has_password: false, must_set_password: false, no_owner: true, owner_pinned: false };
        assert_eq!(serde_json::to_string(&a).unwrap(), r#"{"has_password":false,"must_set_password":false,"no_owner":true}"#);
        assert_eq!(serde_json::from_str::<Account>(&serde_json::to_string(&a).unwrap()).unwrap(), a);
        #[derive(Deserialize)]
        struct V050Account {
            has_password: bool,
            must_set_password: bool,
        }
        let json = serde_json::to_string(&Account { owner_pinned: true, no_owner: true, ..Default::default() }).unwrap();
        let old: V050Account = serde_json::from_str(&json).unwrap();
        assert!(!old.has_password && !old.must_set_password);
    }

    #[test]
    fn owner_requests_wire_shape() {
        assert_eq!(serde_json::to_string(&ClaimOwnerRequest { code: "K7QM-2XD9".into() }).unwrap(), r#"{"code":"K7QM-2XD9"}"#);
        assert_eq!(serde_json::to_string(&TransferOwnerRequest { user_id: UserId(4) }).unwrap(), r#"{"user_id":4}"#);
        assert_eq!((AUDIT_CLAIM_OWNER, AUDIT_TRANSFER_OWNER, AUDIT_RESET_OWNER), ("claim_owner", "transfer_owner", "reset_owner"));
    }

    #[test]
    fn avatar_response_wire_shape() {
        assert_eq!(serde_json::to_string(&AvatarResponse { avatar: Some("ab".into()), animated: false }).unwrap(), r#"{"avatar":"ab"}"#);
        assert_eq!(serde_json::to_string(&AvatarResponse { avatar: Some("ab".into()), animated: true }).unwrap(), r#"{"avatar":"ab","animated":true}"#);
        assert_eq!(serde_json::to_string(&AvatarResponse { avatar: None, animated: false }).unwrap(), r#"{"avatar":null}"#);
        // An old hub answers without the flag: `false`, not a parse error.
        assert_eq!(serde_json::from_str::<AvatarResponse>("{}").unwrap(), AvatarResponse { avatar: None, animated: false });
        assert_eq!(serde_json::from_str::<AvatarResponse>(r#"{"avatar":"ab"}"#).unwrap(), AvatarResponse { avatar: Some("ab".into()), animated: false });
        assert_eq!(serde_json::to_string(&BannerResponse { banner: Some("cd".into()), animated: true }).unwrap(), r#"{"banner":"cd","animated":true}"#);
        assert_eq!(serde_json::from_str::<BannerResponse>("{}").unwrap(), BannerResponse { banner: None, animated: false });
        assert_eq!(AVATAR_SIZES, [64, 256]);
    }

    /// The voice wire types exactly as v0.5.0 had them (`camera` and `server_muted`, but no
    /// `audio_only`). `User` has not changed since.
    mod v050 {
        use super::super::{ChannelId, User, UserId};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct VoiceMember {
            pub user: User,
            pub channel_id: Option<ChannelId>,
            pub muted: bool,
            pub deafened: bool,
            pub streaming: bool,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub watching: Vec<UserId>,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            pub camera: bool,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            pub server_muted: bool,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ClientEvent {
            VoiceState {
                channel_id: Option<ChannelId>,
                muted: bool,
                deafened: bool,
                streaming: bool,
                #[serde(default)]
                camera: bool,
            },
            Ping { nonce: u64 },
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ServerEvent {
            Ready { user: User, channels: Vec<crate::Channel>, online: Vec<User>, voice: Vec<VoiceMember> },
            VoiceStateChanged { member: VoiceMember },
        }
    }

    #[test]
    fn audio_only_off_serialises_exactly_as_v050() {
        // A member without the flag is byte-identical to what a v0.5.0 hub sent (streaming or not).
        for streaming in [false, true] {
            let m = VoiceMember { user: user(3), channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming, watching: vec![UserId(2)], camera: true, server_muted: true, audio_only: false };
            let old = v050::VoiceMember { user: user(3), channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming, watching: vec![UserId(2)], camera: true, server_muted: true };
            let json = serde_json::to_string(&m).unwrap();
            assert!(!json.contains("audio_only"), "{json}");
            assert_eq!(json, serde_json::to_string(&old).unwrap());
        }
        // The whole event too.
        let m = VoiceMember { user: user(3), channel_id: None, muted: false, deafened: false, streaming: false, watching: vec![], camera: false, server_muted: false, audio_only: false };
        let old = v050::VoiceMember { user: user(3), channel_id: None, muted: false, deafened: false, streaming: false, watching: vec![], camera: false, server_muted: false };
        assert_eq!(
            serde_json::to_string(&ServerEvent::VoiceStateChanged { member: m }).unwrap(),
            serde_json::to_string(&v050::ServerEvent::VoiceStateChanged { member: old }).unwrap()
        );
    }

    #[test]
    fn audio_only_on_is_ignored_by_the_v050_shapes() {
        let m = VoiceMember { user: user(4), channel_id: Some(ChannelId(5)), muted: false, deafened: false, streaming: true, watching: vec![], camera: false, server_muted: false, audio_only: true };
        let member_json = serde_json::to_string(&m).unwrap();
        assert!(member_json.contains("\"audio_only\":true"));
        let old: v050::VoiceMember = serde_json::from_str(&member_json).unwrap();
        assert_eq!((old.user, old.channel_id, old.streaming), (user(4), Some(ChannelId(5)), true));
        let ev = serde_json::to_string(&ServerEvent::VoiceStateChanged { member: m.clone() }).unwrap();
        assert!(matches!(serde_json::from_str::<v050::ServerEvent>(&ev), Ok(v050::ServerEvent::VoiceStateChanged { .. })));
        let ready = serde_json::to_string(&ServerEvent::Ready { user: user(4), channels: vec![], online: vec![user(4)], voice: vec![m], account: None, chat: None, server_id: None, custom_roles: None, categories: None, features: None, everyone_allow: None, emojis: None, stream_previews: false }).unwrap();
        assert!(matches!(serde_json::from_str::<v050::ServerEvent>(&ready), Ok(v050::ServerEvent::Ready { voice, .. }) if voice.len() == 1));
    }

    #[test]
    fn v050_member_json_parses_with_audio_only_off() {
        let old = v050::VoiceMember { user: user(2), channel_id: Some(ChannelId(5)), muted: false, deafened: false, streaming: true, watching: vec![UserId(9)], camera: true, server_muted: false };
        let new: VoiceMember = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert!(!new.audio_only);
        assert!(new.streaming && new.camera);
        assert_eq!(new.watching, vec![UserId(9)]);
    }

    #[test]
    fn voice_state_audio_only_is_compatible_both_ways() {
        // A v0.5.0 client's VoiceState (no audio_only) parses on a new hub with it off.
        let old = serde_json::to_string(&v050::ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: true, deafened: false, streaming: true, camera: true }).unwrap();
        assert!(matches!(
            serde_json::from_str::<ClientEvent>(&old),
            Ok(ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: true, streaming: true, camera: true, audio_only: false, .. })
        ));
        // A new client's VoiceState (audio-only live) is still understood by a v0.5.0 hub's shape.
        let new = serde_json::to_string(&ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), muted: false, deafened: false, streaming: true, camera: false, audio_only: true }).unwrap();
        assert!(new.contains("\"audio_only\":true"));
        assert!(matches!(
            serde_json::from_str::<v050::ClientEvent>(&new),
            Ok(v050::ClientEvent::VoiceState { channel_id: Some(ChannelId(5)), streaming: true, .. })
        ));
        assert!(matches!(
            serde_json::from_str::<ClientEvent>(&new),
            Ok(ClientEvent::VoiceState { audio_only: true, streaming: true, .. })
        ));
    }

    // ---- private channels (v0.9): compatibility with the v0.8.x shapes

    /// The channel wire types exactly as v0.8.2 (and every version since v0.1) had them.
    mod v082 {
        use super::super::{ChannelId, ChannelKind};
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct Channel {
            pub id: ChannelId,
            pub name: String,
            pub kind: ChannelKind,
            pub position: i32,
        }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub struct ChannelCreateRequest {
            pub name: String,
            pub kind: ChannelKind,
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
        #[serde(default)]
        pub struct ChatFeatures {
            pub mentions: bool,
            pub replies: bool,
            pub reactions: bool,
        }

        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum ServerEvent {
            Ready {
                user: super::super::User,
                channels: Vec<Channel>,
                online: Vec<super::super::User>,
                voice: Vec<super::super::VoiceMember>,
                #[serde(default)]
                chat: Option<ChatFeatures>,
            },
            ChannelsChanged {
                channels: Vec<Channel>,
            },
        }
    }

    fn channel(id: i64, private: Option<PrivateAccess>) -> Channel {
        Channel { id: ChannelId(id), name: format!("c{id}"), kind: ChannelKind::Text, position: id as i32, private, category_id: None, topic: String::new(), bitrate: None, user_limit: None }
    }

    #[test]
    fn a_public_channel_serialises_exactly_as_v082() {
        let old = v082::Channel { id: ChannelId(3), name: "c3".into(), kind: ChannelKind::Text, position: 3 };
        assert_eq!(serde_json::to_string(&channel(3, None)).unwrap(), serde_json::to_string(&old).unwrap());
        // v0.8 JSON reads as public.
        let new: Channel = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert_eq!(new, channel(3, None));
        let req = ChannelCreateRequest { name: "x".into(), kind: ChannelKind::Voice, private: None, category_id: None };
        let old = v082::ChannelCreateRequest { name: "x".into(), kind: ChannelKind::Voice };
        assert_eq!(serde_json::to_string(&req).unwrap(), serde_json::to_string(&old).unwrap());
    }

    #[test]
    fn a_private_channel_is_read_by_the_v082_shapes() {
        let p = PrivateAccess { roles: vec![Role::Member], users: vec![UserId(7), UserId(9)] };
        let ch = channel(4, Some(p.clone()));
        let json = serde_json::to_string(&ch).unwrap();
        assert!(json.contains(r#""private":{"roles":["member"],"users":[7,9]}"#), "{json}");
        assert_eq!(serde_json::from_str::<v082::Channel>(&json).unwrap(), v082::Channel { id: ChannelId(4), name: "c4".into(), kind: ChannelKind::Text, position: 4 });
        assert_eq!(serde_json::from_str::<Channel>(&json).unwrap(), ch);
        // An empty list (only Admin and Dono) still says "private".
        let only_staff = serde_json::to_string(&channel(5, Some(PrivateAccess::default()))).unwrap();
        assert!(only_staff.contains(r#""private":{}"#), "{only_staff}");
        assert_eq!(serde_json::from_str::<Channel>(&only_staff).unwrap().private, Some(PrivateAccess::default()));
        // Inside the events an old app parses.
        for ev in [
            ServerEvent::Ready { user: user(1), channels: vec![ch.clone()], online: vec![], voice: vec![], account: None, chat: Some(ChatFeatures::ALL), server_id: None, custom_roles: None, categories: None, features: None, everyone_allow: None, emojis: None, stream_previews: false },
            ServerEvent::ChannelsChanged { channels: vec![ch.clone(), channel(6, None)] },
        ] {
            let json = serde_json::to_string(&ev).unwrap();
            assert!(serde_json::from_str::<v082::ServerEvent>(&json).is_ok(), "{json}");
        }
        // The create request with `private` is read by an old hub (which ignores it).
        let req = ChannelCreateRequest { name: "x".into(), kind: ChannelKind::Text, private: Some(p), category_id: None };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<v082::ChannelCreateRequest>(&json).unwrap().name, "x");
        assert_eq!(serde_json::from_str::<ChannelCreateRequest>(&json).unwrap(), req);
        // The access request: `{}` and `{"private":null}` both mean public.
        assert_eq!(serde_json::from_str::<ChannelAccessRequest>("{}").unwrap(), ChannelAccessRequest { private: None });
        assert_eq!(serde_json::from_str::<ChannelAccessRequest>(r#"{"private":null}"#).unwrap(), ChannelAccessRequest { private: None });
    }

    #[test]
    fn the_private_channels_feature_flag_is_compatible_both_ways() {
        let json = serde_json::to_string(&ChatFeatures::ALL).unwrap();
        assert!(json.contains(r#""private_channels":true"#), "{json}");
        assert_eq!(serde_json::from_str::<v082::ChatFeatures>(&json).unwrap(), v082::ChatFeatures { mentions: true, replies: true, reactions: true });
        // A v0.8 hub's flags: no private channels.
        let old = serde_json::to_string(&v082::ChatFeatures { mentions: true, replies: true, reactions: true }).unwrap();
        let new: ChatFeatures = serde_json::from_str(&old).unwrap();
        assert!(!new.private_channels && new.mentions);
        // Off: the v0.8 JSON exactly.
        assert_eq!(serde_json::to_string(&ChatFeatures { private_channels: false, edit: false, pin: false, ..ChatFeatures::ALL }).unwrap(), old);
    }

    #[test]
    fn private_access_rules() {
        use Role::*;
        let p = PrivateAccess { roles: vec![Member], users: vec![UserId(7)] };
        assert!(p.allows(UserId(1), Member) && p.allows(UserId(7), Moderator), "by role, or by name");
        assert!(!p.allows(UserId(2), Moderator), "Membro does not include Moderador");
        assert!(p.allows(UserId(3), Admin) && p.allows(UserId(4), Owner), "Admin and Dono always");
        let none = PrivateAccess::default();
        assert!(!none.allows(UserId(1), Member) && !none.allows(UserId(1), Moderator) && none.allows(UserId(1), Admin));
        assert!(channel(1, None).allows(UserId(99), Member), "public: everybody");
        assert!(!channel(1, Some(none)).allows(UserId(99), Member));
        let messy = PrivateAccess { roles: vec![Member, Owner, Admin, Member, Moderator], users: vec![UserId(9), UserId(3), UserId(9)] };
        assert_eq!(messy.normalized(), PrivateAccess { roles: vec![Moderator, Member], users: vec![UserId(3), UserId(9)] });
    }
}

/// v1.0.1: the hub's identity in `/api/health` and `Ready`, additive both ways.
#[cfg(test)]
mod server_id_tests {
    use super::*;

    /// `GET /api/health` exactly as v1.0.0 has it.
    #[derive(Deserialize)]
    struct HealthV100 {
        ok: bool,
        protocol_version: u32,
    }

    #[test]
    fn the_server_id_is_additive() {
        // An older hub's answer: no id.
        let old: HealthResponse = serde_json::from_str(r#"{"ok":true,"version":"1.0.0","protocol_version":1,"livekit_ok":true}"#).unwrap();
        assert_eq!(old.server_id, None);
        // A new hub's answer still reads in an older app.
        let new = HealthResponse { ok: true, version: "1.0.1".into(), protocol_version: PROTOCOL_VERSION, livekit_ok: false, server_id: Some("00112233445566778899aabbccddeeff".into()) };
        let json = serde_json::to_string(&new).unwrap();
        assert!(json.contains(r#""server_id":"00112233445566778899aabbccddeeff""#));
        let seen: HealthV100 = serde_json::from_str(&json).unwrap();
        assert!(seen.ok && seen.protocol_version == PROTOCOL_VERSION);
        // Without an id the JSON is byte-identical to v1.0.0's.
        let none = HealthResponse { server_id: None, ..new };
        assert!(!serde_json::to_string(&none).unwrap().contains("server_id"));
    }

    #[test]
    fn server_ids_are_32_lowercase_hex_digits() {
        assert!(is_server_id("00112233445566778899aabbccddeeff"));
        assert!(!is_server_id("00112233445566778899AABBCCDDEEFF"));
        assert!(!is_server_id("0011"));
        assert!(!is_server_id("00112233445566778899aabbccddeefg"));
        assert!(!is_server_id(""));
    }
}
