//! SQLite storage. One connection behind a mutex; calls run on the blocking pool.
//!
//! Schema history (`PRAGMA user_version`):
//! - 0: v0.1 to v0.4.1 (users, sessions, channels, messages, link previews).
//! - 1: item 12, roles and identity. Purely additive: new columns on `users` (all with defaults,
//!   so an older hub still works on a migrated database) and the new `device_tokens` and
//!   `audit_log` tables. The migration checks every column before adding it, so it is safe to run
//!   any number of times and on a half-migrated file.
//! - 2: "quem hospeda vira dono". One new table, `server_meta` (key/value; `owner_user_id` is the
//!   owner when `config.toml` does not pin one). Nothing existing changes, so v0.4.1 and v0.5.0
//!   hubs still run on a migrated database (they never read it).
//! - 3: profiles. One new nullable column, `users.display_name`, and one new table, `profiles`
//!   (bio, colour, custom status, chosen presence). A v0.5.2 hub never reads either, so it still
//!   runs on a migrated database; the column check keeps the migration repeatable.
//! - 4: chat images. Three new tables (`attachment_blobs`, `attachments`, `attachment_uploads`,
//!   see `attachments.rs`); the files themselves are on disk. Nothing existing changes, so a
//!   v0.6.0 hub still runs on a migrated database (it never reads them).
//! - 5: rollback safety. `sessions.auth_epoch` (default 0): this hub writes [`SESSION_EPOCH`] and
//!   accepts nothing older, so a session an older hub created while the server was rolled back
//!   (pre-v0.5 hubs never ask for personal passwords) stops working once this version is back.
//!   When the column is added, sessions of names protected by a personal password are not
//!   carried over (nobody can tell which hub made them; those people log in again once, which the
//!   app does by itself with its remembered device). Plus two triggers that drop a message's
//!   images with it whichever hub deletes it (`attachments::init_links`). Older hubs still run on
//!   the file: their `INSERT INTO sessions` names its columns and gets the default.
//!
//! Mentions, replies and reactions (v0.8, `chat::init`) need no version number of their own: new
//! columns with defaults on `messages` / `dm_messages` (each checked before it is added), two new
//! tables and two triggers, all repeatable. A v0.7.0 hub still runs on the file (it never reads
//! them, its `INSERT`s name their columns, and the triggers clean up after its deletes).
//!
//! Ids that are never reused (v0.8.2, `ids.rs`) need no version number either: one new table,
//! `id_high_water`, and inserts that name their id. Older hubs never read the table and keep
//! inserting with SQLite's own `MAX(id) + 1`, which can never collide with an id this hub hands
//! out.
//!
//! Private channels (v0.9, `access.rs`) need no version number either: `channels.private`
//! (default 0), two new tables of access lists and a trigger, all repeatable. But an older hub
//! must **not** run on a file with private channels (it would show them to everybody), so while
//! one exists `channels` holds a guard row that every older hub fails to read at start (its
//! `position` is text): it refuses to start instead. Without private channels the guard is gone
//! and older hubs run on the file as before. Every query here skips the guard (`id > 0`).
//!
//! Channel extras (2026-11-11: topic, bitrate, user limit) need no version number either, for the
//! same reason as the categories below: three columns on `channels` with defaults, each checked
//! before it is added, so the migration is repeatable and a v1.2 hub still runs on the file (its
//! `INSERT INTO channels` names its columns and gets the defaults, and its `Channel` rows simply
//! have no topic and no bitrate).
//!
//! Channel overwrites (v1.3, Discord parity) need no version number either: one new table,
//! `channel_overrides` — one allow/deny mask pair per (channel, role-or-member) — created with
//! `IF NOT EXISTS` inside `migrate`, so it is repeatable and an older hub never reads it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use vox_proto::{AuditEntry, Channel, ChannelCategory, ChannelId, ChannelKind, ChannelOverride, CustomEmoji, CustomRole, Message, MessageId, OverwriteTarget, Role, User, UserId, badge};

use crate::util::now_ms;

const SESSION_TTL_MS: i64 = 30 * 24 * 3600 * 1000;
/// A remembered device stays valid this long after it was last used.
pub const DEVICE_TOKEN_TTL_MS: i64 = 180 * 24 * 3600 * 1000;
pub const SCHEMA_VERSION: i64 = 6;
/// What [`login`] writes in `sessions.auth_epoch`; [`user_for_session`] accepts nothing less.
pub const SESSION_EPOCH: i64 = 1;

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Db> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
        )?;
        init(&mut conn)?;
        Ok(Db(Arc::new(Mutex::new(conn))))
    }

    /// Run `f` on the blocking pool with the connection locked.
    pub async fn call<T, F>(&self, f: F) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = db.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut conn)
        })
        .await?
        .map_err(Into::into)
    }

    /// Run `f` right here (the command-line tools, which have no runtime).
    pub fn call_now<T>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        let mut conn = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut conn).map_err(Into::into)
    }
}

fn init(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS users (
            id INTEGER PRIMARY KEY,
            username TEXT NOT NULL UNIQUE COLLATE NOCASE,
            created_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sessions (
            token_hash TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL REFERENCES users(id),
            created_at_ms INTEGER NOT NULL,
            expires_at_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS channels (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('text','voice')),
            position INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY,
            channel_id INTEGER NOT NULL REFERENCES channels(id),
            user_id INTEGER NOT NULL REFERENCES users(id),
            content TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS messages_channel_id ON messages(channel_id, id);",
    )?;
    crate::linkpreview::store::init(conn)?;
    migrate(conn)?;
    crate::sounds::init(conn)?;
    crate::dms::init(conn)?;
    crate::chat::init(conn)?;
    // ---- v0.8 invites (feature D): two new tables, `IF NOT EXISTS`, nothing existing changes
    // (a v0.7.0 hub never reads them). See `invites.rs`.
    crate::invites::init(conn)?;
    // ---- end invites
    crate::attachments::init_links(conn)?;
    // ---- v0.8.2: ids are never handed out twice (`ids.rs`); after every table exists.
    crate::ids::init(conn)?;
    // ---- v0.9: private channels (`access.rs`): one column, two tables, a trigger, and the
    // downgrade guard row while a channel is private.
    crate::access::init(conn)?;
    // ---- v1.9: end-to-end encryption directory (`e2ee.rs`): two tables, `IF NOT EXISTS`.
    crate::e2ee::init(conn)?;
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM channels WHERE id > 0", [], |r| r.get(0))?;
    if n == 0 {
        for (name, kind) in [("geral", ChannelKind::Text), ("Sala 1", ChannelKind::Voice), ("Sala 2", ChannelKind::Voice)] {
            create_channel(conn, name, kind)?;
        }
    }
    let now = now_ms();
    conn.execute("DELETE FROM sessions WHERE expires_at_ms < ?", [now])?;
    conn.execute("DELETE FROM device_tokens WHERE expires_at_ms < ?", [now])?;
    // Timeouts (Discord parity): one that already ended is no one's business anymore.
    sweep_expired_timeouts(conn)?;
    Ok(())
}

pub(crate) fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = st.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|n| n.eq_ignore_ascii_case(column)))
}

/// Bring an older database up to [`SCHEMA_VERSION`]. Additive and idempotent (see the module docs).
pub fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (column, decl) in [
        ("role", "TEXT NOT NULL DEFAULT 'member'"),
        ("password_hash", "TEXT"),
        ("reset_hash", "TEXT"),
        ("reset_expires_ms", "INTEGER"),
        ("server_muted", "INTEGER NOT NULL DEFAULT 0"),
        // Profile pictures: the version of the stored picture (the images are in `avatars`).
        ("avatar_version", "TEXT"),
        // Profiles: what people see instead of the username (the rest is in `profiles`).
        ("display_name", "TEXT"),
        // Badges (v1.1): the materialized effective flags — the automatic rules
        // (`badge_grants` is the manual half) recompute them; see [`recompute_badges`].
        ("badges", "INTEGER NOT NULL DEFAULT 0"),
        // Banners (v1.1): the version of the profile banner (the image is in `banner_blobs`).
        ("banner_version", "TEXT"),
        // Whether the stored picture is an animation. Materialized here (rather than read back
        // from `avatars`) because `UserRow::user()` has no connection to join with, and the flag
        // rides on every `User` — see `avatar::store`, the only writer.
        ("avatar_animated", "INTEGER NOT NULL DEFAULT 0"),
        ("banner_animated", "INTEGER NOT NULL DEFAULT 0"),
        // v2.0: the account was deleted by the owner. The row stays as a tombstone so the name
        // can never be used again and the messages keep an author ("Conta excluída").
        ("deleted", "INTEGER NOT NULL DEFAULT 0"),
        // Timeouts (Discord parity): a timed-out member is silent until this epoch-milliseconds
        // instant; `NULL` means never (or no longer) timed out.
        ("timeout_until_ms", "INTEGER"),
    ] {
        if !has_column(&tx, "users", column)? {
            tx.execute_batch(&format!("ALTER TABLE users ADD COLUMN {column} {decl}"))?;
        }
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS device_tokens (
            token_hash TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL REFERENCES users(id),
            created_at_ms INTEGER NOT NULL,
            last_used_ms INTEGER NOT NULL,
            expires_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS device_tokens_user ON device_tokens(user_id);
        CREATE TABLE IF NOT EXISTS server_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS voice_revocations (
            user_id INTEGER PRIMARY KEY REFERENCES users(id),
            revoked_at_ms INTEGER,
            issued_at_ms INTEGER
        );
        CREATE TABLE IF NOT EXISTS audit_log (
            id INTEGER PRIMARY KEY,
            at_ms INTEGER NOT NULL,
            actor_id INTEGER,
            action TEXT NOT NULL,
            target_id INTEGER,
            detail TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS badge_grants (
            user_id INTEGER PRIMARY KEY REFERENCES users(id),
            flags INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS banned (
            user_id INTEGER PRIMARY KEY REFERENCES users(id),
            banned_by INTEGER,
            at_ms INTEGER NOT NULL,
            reason TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS custom_roles (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            color TEXT NOT NULL DEFAULT '#5865F2',
            position INTEGER NOT NULL DEFAULT 0,
            allow INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS custom_role_members (
            role_id INTEGER NOT NULL REFERENCES custom_roles(id),
            user_id INTEGER NOT NULL REFERENCES users(id),
            PRIMARY KEY (role_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS custom_role_members_user ON custom_role_members(user_id);
        CREATE TABLE IF NOT EXISTS categories (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            color TEXT NOT NULL DEFAULT '#5865F2',
            position INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS categories_position ON categories(position);
        CREATE TABLE IF NOT EXISTS channel_overrides (
            channel_id INTEGER NOT NULL,
            target_type TEXT NOT NULL,      -- 'role' | 'member'
            target_id INTEGER NOT NULL,
            allow INTEGER NOT NULL DEFAULT 0,
            deny INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (channel_id, target_type, target_id)
        );",
    )?;
    crate::avatar::init(&tx)?;
    crate::banner::init(&tx)?;
    crate::profile::init(&tx)?;
    crate::attachments::init(&tx)?;
    crate::emoji::init(&tx)?;
    // v1.3 (from the Discord client's own role shape): a role groups the member list
    // (`hoist`), anybody may ping it (`mentionable`) and it can carry one emoji. Additive and
    // repeatable, like every other column added here: an older hub's rows read back as false.
    for (column, decl) in [
        ("hoist", "INTEGER NOT NULL DEFAULT 0"),
        ("mentionable", "INTEGER NOT NULL DEFAULT 0"),
        ("emoji", "TEXT"),
    ] {
        if !has_column(&tx, "custom_roles", column)? {
            tx.execute_batch(&format!("ALTER TABLE custom_roles ADD COLUMN {column} {decl}"))?;
        }
    }
    // The power Discord's `@everyone` carries that this hub only now enforces
    // (`MENTION_EVERYONE`) is switched on once for a base mask an older hub already stored, so
    // an upgraded server behaves like a fresh one. The marker makes it idempotent; from then on
    // the admin's own choice wins.
    let upgraded: bool = tx
        .query_row("SELECT EXISTS (SELECT 1 FROM server_meta WHERE key = ?1)", [EVERYONE_DEFAULT_V13_KEY], |r| r.get(0))?;
    if !upgraded {
        let stored: Option<String> = tx
            .query_row("SELECT value FROM server_meta WHERE key = ?1", [EVERYONE_ALLOW_KEY], |r| r.get(0))
            .optional()?;
        if let Some(stored) = stored {
            let bits = stored.trim().parse::<u64>().unwrap_or(0) | EVERYONE_DEFAULT_V13_BITS;
            tx.execute("UPDATE server_meta SET value = ?1 WHERE key = ?2", params![bits.to_string(), EVERYONE_ALLOW_KEY])?;
        }
        tx.execute(
            "INSERT INTO server_meta (key, value) VALUES (?1, '1')",
            [EVERYONE_DEFAULT_V13_KEY],
        )?;
    }
    // 2026-12-31: permission bits move to Discord's exact positions (`vox_proto::perm`). One-shot,
    // marker-based: every stored mask — the custom roles' `allow` and the `@everyone` base in
    // `server_meta` — is remapped once from the v1.1 positions to the Discord positions. The legacy
    // positions overlap some Discord ones, so this must run exactly once (the marker guarantees it).
    const PERM_REMAP_KEY: &str = "perm_remap_discord_v1";
    let remapped: bool = tx
        .query_row("SELECT EXISTS (SELECT 1 FROM server_meta WHERE key = ?1)", [PERM_REMAP_KEY], |r| r.get(0))?;
    if !remapped {
        let mut rows = 0u32;
        let roles: Vec<(i64, i64)> = tx
            .prepare("SELECT id, allow FROM custom_roles")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, allow) in roles {
            let new = vox_proto::perm::remap_legacy(allow as u64) as i64;
            if new != allow {
                tx.execute("UPDATE custom_roles SET allow = ?1 WHERE id = ?2", params![new, id])?;
                rows += 1;
            }
        }
        if let Some(stored) = tx
            .query_row("SELECT value FROM server_meta WHERE key = ?1", [EVERYONE_ALLOW_KEY], |r| r.get::<_, String>(0))
            .optional()?
        {
            let bits = stored.trim().parse::<u64>().unwrap_or(0);
            let new = vox_proto::perm::remap_legacy(bits);
            if new != bits {
                tx.execute("UPDATE server_meta SET value = ?1 WHERE key = ?2", params![new.to_string(), EVERYONE_ALLOW_KEY])?;
                rows += 1;
            }
        }
        tx.execute("INSERT INTO server_meta (key, value) VALUES (?1, '1')", [PERM_REMAP_KEY])?;
        tracing::info!(rows, "permission bits remapped to Discord positions");
    }
    if !has_column(&tx, "sessions", "auth_epoch")? {
        tx.execute_batch("ALTER TABLE sessions ADD COLUMN auth_epoch INTEGER NOT NULL DEFAULT 0")?;
        // Sessions of unprotected names prove nothing either way: keep them. Protected names log
        // in again (a session made by a rolled-back older hub would skip their password).
        let kept = tx.execute(
            "UPDATE sessions SET auth_epoch = ?1 WHERE user_id IN (SELECT id FROM users WHERE password_hash IS NULL AND reset_hash IS NULL)",
            [SESSION_EPOCH],
        )?;
        tracing::info!(kept, "sessions: auth epoch added");
    }
    if !has_column(&tx, "channels", "category_id")? {
        tx.execute_batch("ALTER TABLE channels ADD COLUMN category_id INTEGER REFERENCES categories(id)")?;
    }
    // 2026-11-11: the channel extras (Discord's topic, bitrate and user limit). Purely additive,
    // like `category_id` above: an older hub's rows read back with an empty topic and no bitrate.
    for (column, decl) in [
        ("topic", "TEXT NOT NULL DEFAULT ''"),
        ("bitrate", "INTEGER"),
        ("user_limit", "INTEGER"),
    ] {
        if !has_column(&tx, "channels", column)? {
            tx.execute_batch(&format!("ALTER TABLE channels ADD COLUMN {column} {decl}"))?;
        }
    }
    // 2026-11-11: a category and a channel must never carry the same id. The unified structure
    // reorder names them by id alone — one `top` list holding a category and a loose channel side by
    // side — so an id has to mean exactly one row of one table. v1.1 minted the two tables from
    // separate counters, so an existing server's first category shares its id with its first channel;
    // move every category above every channel, once. Additive and idempotent (afterwards no category
    // id is at or below a channel's, so a second run finds nothing to do), and from then on
    // `ids::insert_with` mints the two tables from one shared counter.
    //
    // Compatibility: category ids reach the apps (the sidebar rows, `channels.category_id`), so this
    // renumbers them once, at the first start of this hub — an older hub running against the same
    // database in between would just see the new ids. Nothing else stores a category id: messages,
    // the audit log and the voice rooms only ever name channels and users.
    let top_channel_id: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM channels WHERE id > 0", [], |r| r.get(0))?;
    let collides: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM categories WHERE id <= ?1)", [top_channel_id], |r| r.get(0))?;
    if collides {
        let shift = top_channel_id + 1;
        // `channels.category_id` references `categories(id)` with SQLite's default NO ACTION, so a
        // parent key cannot be moved while children point at it. Deferring pushes every foreign key
        // check to the COMMIT, by which point parents and children have moved together. (The pragma
        // switches itself back off at COMMIT, so nothing after this runs deferred.)
        tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
        tx.execute("UPDATE categories SET id = id + ?1", [shift])?;
        tx.execute("UPDATE channels SET category_id = category_id + ?1 WHERE category_id IS NOT NULL", [shift])?;
        let top_category_id: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM categories", [], |r| r.get(0))?;
        // `migrate` runs before `ids::init`, so the mark table may not be there yet.
        crate::ids::ensure_table(&tx)?;
        crate::ids::raise(&tx, crate::ids::Seq::Categories, top_category_id)?;
        tracing::info!(shift, "category ids moved above the channel ids");
    }
    if version < SCHEMA_VERSION {
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        tracing::info!(from = version, to = SCHEMA_VERSION, "database migrated");
    }
    tx.commit()
}

// ---------------------------------------------------------------- users and identity

/// Everything the hub keeps about one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: UserId,
    pub username: String,
    /// The role stored in the database (never `Owner`: that comes from `config.toml`).
    pub stored_role: Role,
    /// argon2id PHC string.
    pub password_hash: Option<String>,
    /// sha256 of a one-time reset code, and when it stops working.
    pub reset_hash: Option<String>,
    pub reset_expires_ms: Option<i64>,
    pub server_muted: bool,
    pub created_at_ms: i64,
    /// Version of the profile picture, if there is one.
    pub avatar: Option<String>,
    /// What people see instead of the username, if the person chose one.
    pub display_name: Option<String>,
    /// Version of the profile banner image, if there is one.
    pub banner_version: Option<String>,
    /// The stored avatar is an animation (GIF / animated WebP / APNG): the client asks for
    /// `?anim=1` and plays the frames instead of drawing one still.
    pub avatar_animated: bool,
    /// The same, for the banner.
    pub banner_animated: bool,
    /// The effective badge flags (automatic rules OR the admin's grants), materialized in
    /// the `users.badges` column by [`recompute_badges`] — the wire reads them from here.
    pub badges: u64,
    /// The owner deleted the account (v2.0): a tombstone. The name stays reserved, the profile is
    /// gone and the login never gets past the refusal in `api::login`.
    pub deleted: bool,
}

/// `owner` is `config.toml`'s owner name (empty = none); it is compared like SQLite's NOCASE.
pub fn is_owner(username: &str, owner: &str) -> bool {
    !owner.is_empty() && username.eq_ignore_ascii_case(owner)
}

impl UserRow {
    /// The role everyone sees (the owner named in the config is `Owner`).
    pub fn role(&self, owner: &str) -> Role {
        if is_owner(&self.username, owner) {
            Role::Owner
        } else {
            self.stored_role.min(Role::Admin)
        }
    }

    pub fn has_password(&self) -> bool {
        self.password_hash.is_some()
    }

    /// Reset by the owner / the host and no new password chosen yet.
    pub fn reset_pending(&self) -> bool {
        self.password_hash.is_none() && self.reset_hash.is_some()
    }

    /// A personal password is needed but not set: the role's powers stay off until it is.
    pub fn must_set_password(&self, owner: &str) -> bool {
        !self.has_password() && (self.role(owner) > Role::Member || self.reset_pending())
    }

    /// The role used for permission checks.
    pub fn effective_role(&self, owner: &str) -> Role {
        if self.must_set_password(owner) { Role::Member } else { self.role(owner) }
    }

    pub fn user(&self, owner: &str) -> User {
        // v2.0: a deleted account is the tombstone the rest of the hub already shows: no name,
        // no picture, no role. The messages written before keep this author.
        if self.deleted {
            return User { id: self.id, username: "Conta excluída".into(), role: vox_proto::Role::Member, flags: 0, role_ids: Vec::new(), avatar: None, display_name: None, banner: None, avatar_animated: false, banner_animated: false };
        }
        // v1.1: `role_ids` is filled by the callers that know the database (login, the
        // admin lists); a bare row keeps the default of none.
        User { id: self.id, username: self.username.clone(), role: self.role(owner), flags: self.badges, role_ids: Vec::new(), avatar: self.avatar.clone(), display_name: self.display_name.clone(), banner: self.banner_version.clone(), avatar_animated: self.avatar_animated, banner_animated: self.banner_animated }
    }

    pub fn account(&self, owner: &str) -> vox_proto::Account {
        vox_proto::Account { has_password: self.has_password(), must_set_password: self.must_set_password(owner), ..Default::default() }
    }
}

const USER_COLS: &str = "u.id, u.username, u.role, u.password_hash, u.reset_hash, u.reset_expires_ms, u.server_muted, u.created_at_ms, u.avatar_version, u.display_name, u.banner_version, u.badges, u.avatar_animated, u.banner_animated, u.deleted";

fn user_row(r: &rusqlite::Row) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        id: r.get(0)?,
        username: r.get(1)?,
        stored_role: Role::from_wire(&r.get::<_, String>(2)?),
        password_hash: r.get(3)?,
        reset_hash: r.get(4)?,
        reset_expires_ms: r.get(5)?,
        server_muted: r.get::<_, i64>(6)? != 0,
        created_at_ms: r.get(7)?,
        avatar: r.get(8)?,
        display_name: r.get(9)?,
        banner_version: r.get(10)?,
        badges: r.get::<_, i64>(11)?.max(0) as u64,
        // Last, so the indices above never shift when a column is added here.
        avatar_animated: r.get::<_, i64>(12)? != 0,
        banner_animated: r.get::<_, i64>(13)? != 0,
        deleted: r.get::<_, i64>(14)? != 0,
    })
}

pub fn find_user(conn: &Connection, username: &str) -> rusqlite::Result<Option<UserRow>> {
    conn.query_row(&format!("SELECT {USER_COLS} FROM users u WHERE u.username = ?"), [username], user_row).optional()
}

pub fn get_user(conn: &Connection, id: UserId) -> rusqlite::Result<Option<UserRow>> {
    conn.query_row(&format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?"), [id], user_row).optional()
}

pub fn list_users(conn: &Connection) -> rusqlite::Result<Vec<UserRow>> {
    // v2.0: deleted accounts are tombstones, not members.
    let mut st = conn.prepare(&format!("SELECT {USER_COLS} FROM users u WHERE u.deleted = 0 ORDER BY u.username COLLATE NOCASE"))?;
    let rows = st.query_map([], user_row)?;
    rows.collect()
}

/// Find or create the user, then open a session. Returns the user's row (canonical username).
pub fn login(conn: &mut Connection, username: &str, token_hash: &str) -> rusqlite::Result<UserRow> {
    login_inner(conn, username, token_hash, false)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

/// [`login`] for a name that must be new (an invite only creates accounts, v1.0.1): `None`, and no
/// session, when the name already has an account (somebody took it since the check).
pub fn login_new(conn: &mut Connection, username: &str, token_hash: &str) -> rusqlite::Result<Option<UserRow>> {
    login_inner(conn, username, token_hash, true)
}

fn login_inner(conn: &mut Connection, username: &str, token_hash: &str, only_new: bool) -> rusqlite::Result<Option<UserRow>> {
    let tx = conn.transaction()?;
    let now = now_ms();
    let created = tx.execute("INSERT OR IGNORE INTO users (username, created_at_ms) VALUES (?, ?)", params![username, now])? == 1;
    if only_new && !created {
        return Ok(None);
    }
    let user = tx.query_row(&format!("SELECT {USER_COLS} FROM users u WHERE u.username = ?"), [username], user_row)?;
    tx.execute(
        "INSERT INTO sessions (token_hash, user_id, created_at_ms, expires_at_ms, auth_epoch) VALUES (?, ?, ?, ?, ?)",
        params![token_hash, user.id, now, now + SESSION_TTL_MS, SESSION_EPOCH],
    )?;
    tx.commit()?;
    Ok(Some(user))
}

pub fn user_for_session(conn: &Connection, token_hash: &str) -> rusqlite::Result<Option<UserRow>> {
    conn.query_row(
        &format!("SELECT {USER_COLS} FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.expires_at_ms > ? AND s.auth_epoch >= ?"),
        params![token_hash, now_ms(), SESSION_EPOCH],
        user_row,
    )
    .optional()
}

/// Remember a device for `user_id` (the token's sha256 is stored, never the token).
pub fn add_device_token(conn: &Connection, user_id: UserId, token_hash: &str) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO device_tokens (token_hash, user_id, created_at_ms, last_used_ms, expires_at_ms) VALUES (?, ?, ?, ?, ?)",
        params![token_hash, user_id, now, now, now + DEVICE_TOKEN_TTL_MS],
    )?;
    Ok(())
}

/// Is this a live device token of `user_id`? A valid one is refreshed (sliding expiry).
pub fn use_device_token(conn: &Connection, user_id: UserId, token_hash: &str) -> rusqlite::Result<bool> {
    let now = now_ms();
    let n = conn.execute(
        "UPDATE device_tokens SET last_used_ms = ?1, expires_at_ms = ?2
         WHERE token_hash = ?3 AND user_id = ?4 AND expires_at_ms > ?1",
        params![now, now + DEVICE_TOKEN_TTL_MS, token_hash, user_id],
    )?;
    Ok(n > 0)
}

/// New personal password (or none), clearing any reset code. Revokes every device token and
/// every session but `keep_session`.
pub fn set_password(conn: &mut Connection, user_id: UserId, hash: Option<&str>, keep_session: Option<&str>) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE users SET password_hash = ?, reset_hash = NULL, reset_expires_ms = NULL WHERE id = ?",
        params![hash, user_id],
    )?;
    tx.execute("DELETE FROM device_tokens WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM sessions WHERE user_id = ? AND token_hash IS NOT ?", params![user_id, keep_session])?;
    tx.commit()
}

/// "Redefinir senha pessoal": the password is dropped, the name is protected by a one-time code
/// instead, and every session and device token of the user ends.
pub fn set_reset_code(conn: &mut Connection, user_id: UserId, code_hash: &str, expires_ms: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE users SET password_hash = NULL, reset_hash = ?, reset_expires_ms = ? WHERE id = ?",
        params![code_hash, expires_ms, user_id],
    )?;
    tx.execute("DELETE FROM device_tokens WHERE user_id = ?", [user_id])?;
    tx.execute("DELETE FROM sessions WHERE user_id = ?", [user_id])?;
    tx.commit()
}

// ---------------------------------------------------------------- the server's identity

const SERVER_ID_KEY: &str = "server_id";

/// This hub's identity (v1.0.1): 128 random bits as 32 hex digits, made once and kept in
/// `server_meta`, so it survives restarts, updates and address changes, and a copy of the data
/// folder is the same server. Apps keep it with what they saved for a server and check it
/// (`GET /api/health`) before sending a saved password or login token to an address. An older hub
/// ignores the row.
pub fn server_id(conn: &Connection) -> rusqlite::Result<String> {
    let fresh = crate::util::random_hex::<16>();
    conn.execute("INSERT OR IGNORE INTO server_meta (key, value) VALUES (?, ?)", params![SERVER_ID_KEY, fresh])?;
    let id: String = conn.query_row("SELECT value FROM server_meta WHERE key = ?", [SERVER_ID_KEY], |r| r.get(0))?;
    if vox_proto::is_server_id(&id) {
        return Ok(id);
    }
    // A hand-edited value: a fresh one (the apps then see another server, which is the truth).
    conn.execute("UPDATE server_meta SET value = ? WHERE key = ?", params![fresh, SERVER_ID_KEY])?;
    Ok(fresh)
}

/// ---------------------------------------------------------------- voice guard revocation persistence

/// Save a user's revocation timestamp to the database.
pub fn save_voice_revocation(conn: &Connection, user_id: UserId, revoked_at_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO voice_revocations (user_id, revoked_at_ms) VALUES (?, ?)",
        params![user_id.into_inner(), revoked_at_ms],
    )?;
    Ok(())
}

/// Save a user's token issuance timestamp to the database.
pub fn save_voice_issued_at(conn: &Connection, user_id: UserId, issued_at_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO voice_revocations (user_id, issued_at_ms) VALUES (?, ?)
         ON CONFLICT(user_id) DO UPDATE SET issued_at_ms = excluded.issued_at_ms",
        params![user_id.into_inner(), issued_at_ms],
    )?;
    Ok(())
}

/// Load all voice revocations into the VoiceGuard state.
pub fn load_voice_revocations(conn: &Connection) -> rusqlite::Result<Vec<(UserId, i64, Option<i64>)>> {
    let mut stmt = conn.prepare("SELECT user_id, revoked_at_ms, issued_at_ms FROM voice_revocations")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            UserId::new(r.get::<_, i64>(0)?),
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Remove a voice revocation record (e.g., when user is deleted).
pub fn remove_voice_revocation(conn: &Connection, user_id: UserId) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM voice_revocations WHERE user_id = ?", params![user_id.into_inner()])?;
    Ok(())
}

// ---------------------------------------------------------------- the server's owner

const OWNER_KEY: &str = "owner_user_id";

/// The stored owner ("quem hospeda vira dono"), if there is one. Ignored when `config.toml` pins an owner.
pub fn owner_row(conn: &Connection) -> rusqlite::Result<Option<UserRow>> {
    conn.query_row(
        &format!("SELECT {USER_COLS} FROM server_meta m JOIN users u ON u.id = CAST(m.value AS INTEGER) WHERE m.key = ?"),
        [OWNER_KEY],
        user_row,
    )
    .optional()
}

/// Make `user_id` the owner, but only if there is none: of two simultaneous claims exactly one wins.
pub fn claim_owner(conn: &Connection, user_id: UserId) -> rusqlite::Result<bool> {
    let n = conn.execute("INSERT OR IGNORE INTO server_meta (key, value) VALUES (?, ?)", params![OWNER_KEY, user_id.to_string()])?;
    Ok(n == 1)
}

/// Hand the server from `from` (who must still be the owner) to `to`; `from` becomes Admin.
pub fn transfer_owner(conn: &mut Connection, from: UserId, to: UserId) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let n = tx.execute("UPDATE server_meta SET value = ? WHERE key = ? AND value = ?", params![to.to_string(), OWNER_KEY, from.to_string()])?;
    if n == 1 {
        tx.execute("UPDATE users SET role = ? WHERE id = ?", params![Role::Admin.wire_name(), from])?;
    }
    tx.commit()?;
    Ok(n == 1)
}

/// `--reset-owner`: nobody is the owner any more. Returns whether there was one.
pub fn clear_owner(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM server_meta WHERE key = ?", [OWNER_KEY])? > 0)
}

pub fn set_role(conn: &Connection, user_id: UserId, role: Role) -> rusqlite::Result<()> {
    conn.execute("UPDATE users SET role = ? WHERE id = ?", params![role.min(Role::Admin).wire_name(), user_id])?;
    Ok(())
}

pub fn set_server_muted(conn: &Connection, user_id: UserId, muted: bool) -> rusqlite::Result<()> {
    conn.execute("UPDATE users SET server_muted = ? WHERE id = ?", params![muted as i64, user_id])?;
    Ok(())
}

pub fn server_muted_ids(conn: &Connection) -> rusqlite::Result<Vec<UserId>> {
    let mut st = conn.prepare("SELECT id FROM users WHERE server_muted != 0")?;
    let rows = st.query_map([], |r| r.get(0))?;
    rows.collect()
}

// ---------------------------------------------------------------- channels

/// Every channel (with its access list when private, v0.9), in order. `id > 0` skips the
/// downgrade guard row (`access.rs`), here and in every query on `channels`.
pub fn list_channels(conn: &Connection) -> rusqlite::Result<Vec<Channel>> {
    let mut st = conn.prepare("SELECT id, name, kind, position, category_id, topic, bitrate, user_limit FROM channels WHERE id > 0 ORDER BY position, id")?;
    let rows = st.query_map([], |r| {
        let kind: String = r.get(2)?;
        Ok(Channel {
            id: r.get(0)?,
            name: r.get(1)?,
            kind: if kind == "voice" { ChannelKind::Voice } else { ChannelKind::Text },
            position: r.get(3)?,
            private: None,
            category_id: r.get(4)?,
            topic: r.get(5)?,
            bitrate: r.get(6)?,
            user_limit: r.get(7)?,
        })
    })?;
    let mut list = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    crate::access::fill(conn, &mut list)?;
    Ok(list)
}

pub fn create_channel(conn: &Connection, name: &str, kind: ChannelKind) -> rusqlite::Result<Channel> {
    let pos: i32 = conn.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM channels WHERE id > 0", [], |r| r.get(0))?;
    let k = if kind == ChannelKind::Voice { "voice" } else { "text" };
    // A fresh id: a deleted channel's id never comes back (the apps keep per-channel state).
    let id = crate::ids::insert_with(conn, crate::ids::Seq::Channels, |id| {
        conn.execute("INSERT INTO channels (id, name, kind, position) VALUES (?, ?, ?, ?)", params![id, name, k, pos])?;
        Ok(id)
    })?;
    Ok(Channel { id: ChannelId(id), name: name.to_string(), kind, position: pos, private: None, category_id: None, topic: String::new(), bitrate: None, user_limit: None })
}

/// 2026-11-11: edit a channel — its name, its topic and (on a voice channel) its bitrate and user
/// limit. Every field is optional: `None` leaves it alone. A field that is present is written with
/// that value (writing `NULL` back is not expressible on the wire, see `EditChannelRequest`), so
/// a caller that wants the hub's defaults simply never sends the field. One transaction, so a
/// channel is never half-edited. `false`: no such channel.
pub fn update_channel(
    conn: &mut Connection,
    id: i64,
    name: Option<&str>,
    topic: Option<&str>,
    bitrate: Option<i32>,
    user_limit: Option<i32>,
) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let known = tx.query_row("SELECT 1 FROM channels WHERE id = ?1 AND id > 0", [id], |_| Ok(())).optional()?.is_some();
    if !known {
        return Ok(false);
    }
    if let Some(name) = name {
        tx.execute("UPDATE channels SET name = ?1 WHERE id = ?2", params![name, id])?;
    }
    if let Some(topic) = topic {
        tx.execute("UPDATE channels SET topic = ?1 WHERE id = ?2", params![topic, id])?;
    }
    if let Some(bitrate) = bitrate {
        tx.execute("UPDATE channels SET bitrate = ?1 WHERE id = ?2", params![bitrate, id])?;
    }
    if let Some(user_limit) = user_limit {
        tx.execute("UPDATE channels SET user_limit = ?1 WHERE id = ?2", params![user_limit, id])?;
    }
    tx.commit()?;
    Ok(true)
}

pub fn rename_channel(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("UPDATE channels SET name = ? WHERE id = ?", params![name, id])? > 0)
}

/// Deletes the channel and its messages.
pub fn delete_channel(conn: &mut Connection, id: i64) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    crate::attachments::unlink_channel(&tx, ChannelId(id))?;
    tx.execute("DELETE FROM messages WHERE channel_id = ?", [id])?;
    let n = tx.execute("DELETE FROM channels WHERE id = ? AND id > 0", [id])?;
    // The last private channel gone: older hubs may run on the file again (`access.rs`).
    crate::access::sync_guard(&tx)?;
    tx.commit()?;
    Ok(n > 0)
}

/// `ids` in their new order (positions 0, 1, 2...).
pub fn reorder_channels(conn: &mut Connection, ids: &[i64]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for (pos, id) in ids.iter().enumerate() {
        tx.execute("UPDATE channels SET position = ? WHERE id = ?", params![pos as i64, id])?;
    }
    tx.commit()
}

// ---------------------------------------------------------------- messages

/// The columns [`message_from_row`] reads, in order (`m` = `messages`, `u` = `users`).
const MSG_SELECT: &str = "m.id, m.channel_id, m.content, m.created_at_ms, u.id, u.username, u.role, u.avatar_version, u.banner_version, u.display_name, u.badges,
     m.mentions, m.mention_everyone, m.reply_to, u.avatar_animated, u.banner_animated, u.deleted, m.edited_at_ms, m.pinned";

fn message_from_row(r: &rusqlite::Row, owner: &str) -> rusqlite::Result<Message> {
    let mut m = Message {
        id: r.get(0)?,
        channel_id: r.get(1)?,
        content: r.get(2)?,
        created_at_ms: r.get(3)?,
        author: display_user(
            r.get(4)?,
            r.get(5)?,
            &r.get::<_, String>(6)?,
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get::<_, i64>(10)?.max(0) as u64,
            r.get::<_, i64>(14)? != 0,
            r.get::<_, i64>(15)? != 0,
            r.get::<_, i64>(16)? != 0,
            owner,
        ),
        attachments: Vec::new(),
        mentions: Vec::new(),
        mention_everyone: false,
        reply: None,
        reactions: Vec::new(),
        edited_at_ms: r.get(17)?,
        pinned: r.get::<_, i64>(18)? != 0,
    };
    crate::chat::raw_fields(&mut m, &r.get::<_, String>(11)?, r.get::<_, i64>(12)? != 0, r.get(13)?);
    Ok(m)
}

/// Store a channel message whose extras were already checked ([`crate::chat::resolve_channel`]).
fn insert_message(conn: &Connection, channel_id: i64, user: &User, content: &str, extras: crate::chat::Resolved) -> rusqlite::Result<Message> {
    let now = now_ms();
    // A fresh id: a deleted message's id never comes back (the apps' caches, reply quotes).
    let id = crate::ids::insert_with(conn, crate::ids::Seq::Messages, |id| {
        conn.execute(
            "INSERT INTO messages (id, channel_id, user_id, content, created_at_ms, mentions, mention_everyone, reply_to) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, channel_id, user.id, content, now, crate::chat::mentions_column(&extras.mentions), extras.everyone as i64, extras.reply.as_ref().map(|r| r.id)],
        )?;
        Ok(id)
    })?;
    Ok(Message {
        id: MessageId(id),
        channel_id: ChannelId(channel_id),
        author: user.clone(),
        content: content.to_string(),
        created_at_ms: now,
        attachments: Vec::new(),
        mentions: extras.mentions,
        mention_everyone: extras.everyone,
        reply: extras.reply,
        reactions: Vec::new(),
        edited_at_ms: None,
        pinned: false,
    })
}

/// A channel message with `attachments` (my pending uploads, checked here in the same
/// transaction) and the mentions / reply of `draft` (checked too, see
/// [`crate::chat::resolve_channel`]). `caption` is what was typed; the stored content gets the
/// `[imagem]` marker.
#[allow(clippy::too_many_arguments)]
pub fn insert_message_with(
    conn: &mut Connection,
    channel_id: i64,
    user: &User,
    caption: &str,
    attachments: &[vox_proto::AttachmentId],
    draft: &crate::chat::Draft,
    owner: &str,
) -> rusqlite::Result<Result<Message, crate::attachments::LinkError>> {
    let tx = conn.transaction()?;
    if let Err(e) = crate::attachments::check_pending(&tx, user.id, attachments)? {
        return Ok(Err(e));
    }
    let extras = crate::chat::resolve_channel(&tx, user.id, ChannelId(channel_id), caption, draft, owner)?;
    let (images, clips) = crate::attachments::count_kinds(&tx, attachments)?;
    let content = vox_proto::with_markers(caption, images, clips);
    let mut msg = insert_message(&tx, channel_id, user, &content, extras)?;
    msg.attachments = crate::attachments::link(&tx, attachments, crate::attachments::Owner::Channel(Some(msg.id)))?;
    tx.commit()?;
    Ok(Ok(msg))
}

/// Newest first; `before` is an exclusive message-id cursor. Authors carry their current role.
pub fn list_messages(conn: &Connection, channel_id: i64, before: Option<i64>, limit: i64, owner: &str) -> rusqlite::Result<Vec<Message>> {
    let mut st = conn.prepare(&format!(
        "SELECT {MSG_SELECT} FROM messages m
         JOIN users u ON u.id = m.user_id
         WHERE m.channel_id = ?1 AND m.id < ?2 ORDER BY m.id DESC LIMIT ?3",
    ))?;
    let rows = st.query_map(params![channel_id, before.unwrap_or(i64::MAX), limit], |r| message_from_row(r, owner))?;
    let mut msgs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    crate::attachments::fill_messages(conn, &mut msgs)?;
    crate::chat::fill_messages(conn, &mut msgs, owner)?;
    Ok(msgs)
}

/// One channel message as history shows it (author with current role, attachments, quote and
/// reactions), or `None` when it does not exist.
pub fn get_full_message(conn: &Connection, id: i64, owner: &str) -> rusqlite::Result<Option<Message>> {
    let Some(mut m) = conn
        .query_row(
            &format!("SELECT {MSG_SELECT} FROM messages m JOIN users u ON u.id = m.user_id WHERE m.id = ?"),
            [id],
            |r| message_from_row(r, owner),
        )
        .optional()?
    else {
        return Ok(None);
    };
    crate::attachments::fill_messages(conn, std::slice::from_mut(&mut m))?;
    crate::chat::fill_messages(conn, std::slice::from_mut(&mut m), owner)?;
    Ok(Some(m))
}

/// The pinned messages of a channel, newest pin first.
pub fn pinned_messages(conn: &Connection, channel_id: i64, owner: &str) -> rusqlite::Result<Vec<Message>> {
    let mut st = conn.prepare(&format!(
        "SELECT {MSG_SELECT} FROM messages m
         JOIN users u ON u.id = m.user_id
         WHERE m.channel_id = ?1 AND m.pinned = 1 ORDER BY m.pinned_at_ms DESC, m.id DESC",
    ))?;
    let rows = st.query_map([channel_id], |r| message_from_row(r, owner))?;
    let mut msgs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    crate::attachments::fill_messages(conn, &mut msgs)?;
    crate::chat::fill_messages(conn, &mut msgs, owner)?;
    Ok(msgs)
}

pub(crate) fn display_user(id: UserId, username: String, stored_role: &str, avatar: Option<String>, banner_version: Option<String>, display_name: Option<String>, badges: u64, avatar_animated: bool, banner_animated: bool, deleted: bool, owner: &str) -> User {
    // v2.0: a deleted account keeps its messages, under the tombstone name and nothing else.
    if deleted {
        return User { id, username: "Conta excluída".into(), role: Role::Member, flags: 0, role_ids: Vec::new(), avatar: None, banner: None, display_name: None, avatar_animated: false, banner_animated: false };
    }
    let role = if is_owner(&username, owner) { Role::Owner } else { Role::from_wire(stored_role).min(Role::Admin) };
    // The animation flags ride here too: a message author from history is drawn exactly like a
    // live one, so a GIF avatar in the backlog animates as well.
    User { id, username, role, flags: badges, role_ids: Vec::new(), avatar, banner: banner_version, display_name, avatar_animated, banner_animated }
}

// ---------------------------------------------------------------- badges (v1.1)

/// The "first members" award covers the first accounts ever created (ids are row order in
/// SQLite, so the rank is the creation order).
pub const FIRST_MEMBERS_COUNT: i64 = 100;
/// A tenure tier month, for the ladder: a 30-day month is close enough at this granularity.
const MONTH_MS: i64 = 30 * 24 * 3600 * 1000;

/// One user's manual grants — the half of the flags the admin sets by hand.
pub fn badge_grant(conn: &Connection, id: UserId) -> rusqlite::Result<u64> {
    Ok(conn.query_row("SELECT flags FROM badge_grants WHERE user_id = ?1", [id], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0).max(0) as u64)
}

/// Replaces one user's manual grants (0 leaves no row). The caller refreshes the
/// materialized `users.badges` right after (see [`refresh_badges`]).
pub fn set_badge_grant(conn: &Connection, id: UserId, flags: u64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO badge_grants (user_id, flags) VALUES (?1, ?2) ON CONFLICT(user_id) DO UPDATE SET flags = ?2",
        params![id, flags as i64],
    )?;
    Ok(())
}

/// The automatic badge bits: staff for the owner, the tenure ladder by account age, and
/// the "first members" award by creation rank (1 = the first account ever).
fn auto_badges(row: &UserRow, owner: &str, rank: i64) -> u64 {
    let mut flags = 0u64;
    if is_owner(&row.username, owner) {
        flags |= badge::STAFF;
    }
    let months = ((now_ms() - row.created_at_ms).max(0) / MONTH_MS) as u64;
    flags |= badge::tenure_bits(months);
    if rank <= FIRST_MEMBERS_COUNT {
        flags |= badge::FIRST_MEMBERS;
    }
    flags
}

/// Recomputes one user's materialized `users.badges` (manual grants OR the automatic
/// rules) and returns them. Called after a grant change and on login, so a tier that
/// crossed while the hub ran shows up without a restart.
pub fn refresh_badges(conn: &Connection, id: UserId, owner: &str) -> rusqlite::Result<u64> {
    let row: Option<UserRow> = conn.query_row(
        &format!("SELECT {USER_COLS} FROM users u WHERE u.id = ?1"),
        [id],
        user_row,
    ).optional()?;
    let Some(row) = row else { return Ok(0) };
    let rank = conn.query_row("SELECT COUNT(*) FROM users WHERE id < ?1", [id], |r| r.get::<_, i64>(0))?;
    let flags = badge_grant(conn, id)? | auto_badges(&row, owner, rank);
    if row.badges != flags {
        conn.execute("UPDATE users SET badges = ?1 WHERE id = ?2", params![flags as i64, id])?;
    }
    Ok(flags)
}

/// Recomputes everybody at once (startup). Returns how many users changed.
pub fn recompute_badges(conn: &Connection, owner: &str) -> rusqlite::Result<usize> {
    let mut st = conn.prepare(
        "SELECT u.id, u.username, u.created_at_ms, u.badges, COALESCE(g.flags, 0)
         FROM users u LEFT JOIN badge_grants g ON g.user_id = u.id
         WHERE u.deleted = 0",
    )?;
    let rows = st.query_map([], |r| {
        Ok((r.get::<_, UserId>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?))
    })?;
    let mut changed = 0usize;
    for row in rows {
        let (id, username, created_at_ms, have, grant) = row?;
        let row = UserRow {
            id,
            username,
            stored_role: Role::Member,
            password_hash: None,
            reset_hash: None,
            reset_expires_ms: None,
            server_muted: false,
            created_at_ms,
            avatar: None,
            display_name: None,
            banner_version: None,
            avatar_animated: false,
            banner_animated: false,
            badges: have.max(0) as u64,
            deleted: false,
        };
        let rank = conn.query_row("SELECT COUNT(*) FROM users WHERE id < ?1", [id], |r| r.get::<_, i64>(0))?;
        let flags = grant.max(0) as u64 | auto_badges(&row, owner, rank);
        if have != flags as i64 {
            conn.execute("UPDATE users SET badges = ?1 WHERE id = ?2", params![flags as i64, id])?;
            changed += 1;
        }
    }
    Ok(changed)
}

// ---------------------------------------------------------------- bans (v1.1)

/// One ban as the wire tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanRow {
    pub user_id: UserId,
    pub banned_by: Option<UserId>,
    pub at_ms: i64,
    pub reason: String,
}

/// Whether the account is banned (with the ban itself, for the refusal message).
pub fn ban_of(conn: &Connection, id: UserId) -> rusqlite::Result<Option<BanRow>> {
    conn.query_row("SELECT user_id, banned_by, at_ms, reason FROM banned WHERE user_id = ?1", [id], |r| {
        Ok(BanRow {
            user_id: r.get(0)?,
            banned_by: r.get(1)?,
            at_ms: r.get(2)?,
            reason: r.get(3)?,
        })
    })
    .optional()
}

/// Bans the account: their sessions and remembered devices die with the ban, so no token
/// brings them back; the account row stays (badges, name, history) for an eventual unban.
pub fn ban(conn: &Connection, id: UserId, by: Option<UserId>, reason: &str) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO banned (user_id, banned_by, at_ms, reason) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id) DO UPDATE SET banned_by = ?2, at_ms = ?3, reason = ?4",
        params![id, by, now, reason],
    )?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
    conn.execute("DELETE FROM device_tokens WHERE user_id = ?1", [id])?;
    Ok(())
}

/// Removes the ban: the person can log in again (their old password still works, and
/// they still have to type the server password like anybody else).
pub fn unban(conn: &Connection, id: UserId) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM banned WHERE user_id = ?1", [id])? > 0)
}

// ---------------------------------------------------------------- timeouts (Discord parity)

/// When `id`'s timeout ends, if one is running (`None`: never timed out, or the timeout already
/// ended — an ended value reads as no timeout, and [`sweep_expired_timeouts`] clears it).
pub fn timeout_until(conn: &Connection, id: UserId) -> rusqlite::Result<Option<i64>> {
    conn.query_row("SELECT timeout_until_ms FROM users WHERE id = ?1", [id], |r| r.get::<_, Option<i64>>(0))
        .optional()
        .map(|o| o.flatten())
}

/// Whether `id` is timed out right now (`timeout_until_ms` still in the future).
pub fn is_timed_out(conn: &Connection, id: UserId) -> rusqlite::Result<bool> {
    Ok(timeout_until(conn, id)?.is_some_and(|until| until > now_ms()))
}

/// Starts (or replaces) `id`'s timeout: silent until `until_ms` (epoch milliseconds). The
/// sessions die with it — the ban's own cut — so no token reconnects them while it runs; the
/// account, the name and the history stay, and the login works again the minute it ends.
pub fn timeout_user(conn: &Connection, id: UserId, until_ms: i64) -> rusqlite::Result<()> {
    conn.execute("UPDATE users SET timeout_until_ms = ?1 WHERE id = ?2", params![until_ms, id])?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
    Ok(())
}

/// The cut a kick makes: every session and remembered device of `id` dies (the account, the
/// name and the history stay, so a new invite brings them back). The ban's cut, without the
/// login refusal.
pub fn kick(conn: &Connection, id: UserId) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
    conn.execute("DELETE FROM device_tokens WHERE user_id = ?1", [id])?;
    Ok(())
}

/// Ends `id`'s timeout ahead of time (`true` when there was one to remove).
pub fn untimed_out(conn: &Connection, id: UserId) -> rusqlite::Result<bool> {
    Ok(conn.execute("UPDATE users SET timeout_until_ms = NULL WHERE id = ?1 AND timeout_until_ms IS NOT NULL", [id])? > 0)
}

/// Clears every timeout that already ended (startup, and cheap enough to repeat): the checkers
/// compare the column with the clock, but an expired value should not linger as if it meant
/// something.
pub fn sweep_expired_timeouts(conn: &Connection) -> rusqlite::Result<u32> {
    Ok(conn.execute("UPDATE users SET timeout_until_ms = NULL WHERE timeout_until_ms IS NOT NULL AND timeout_until_ms <= ?1", [now_ms()])? as u32)
}

/// Deletes the account for good (v2.0): every personal thing goes (sessions, devices, password,
/// picture, banner, profile, roles, badges, E2EE keys, invites they made), and the `users` row
/// stays as a tombstone — the username can never be registered again and the messages already
/// written keep the author the rest of the hub renders ("Conta excluída"). Their messages stay,
/// like Discord's.
pub fn delete_account(conn: &mut Connection, id: UserId) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    for sql in [
        "DELETE FROM sessions WHERE user_id = ?1",
        "DELETE FROM device_tokens WHERE user_id = ?1",
        "DELETE FROM banned WHERE user_id = ?1",
        "DELETE FROM badge_grants WHERE user_id = ?1",
        "DELETE FROM custom_role_members WHERE user_id = ?1",
        "DELETE FROM profiles WHERE user_id = ?1",
        "DELETE FROM avatars WHERE user_id = ?1",
        "DELETE FROM banner_blobs WHERE user_id = ?1",
        "DELETE FROM voice_revocations WHERE user_id = ?1",
        "DELETE FROM dm_blocks WHERE blocker_id = ?1 OR blocked_id = ?1",
        "DELETE FROM e2ee_public WHERE user_id = ?1",
        "DELETE FROM e2ee_shares WHERE user_id = ?1",
        "DELETE FROM reactions WHERE user_id = ?1",
        "DELETE FROM dm_reactions WHERE user_id = ?1",
        "DELETE FROM channel_access_users WHERE user_id = ?1",
        "DELETE FROM invites WHERE created_by = ?1",
        "DELETE FROM invite_members WHERE user_id = ?1",
        "DELETE FROM attachment_uploads WHERE user_id = ?1",
        "DELETE FROM clip_uploads WHERE user_id = ?1",
    ] {
        tx.execute(sql, [id])?;
    }
    let changed = tx.execute(
        "UPDATE users SET deleted = 1, role = 'member', server_muted = 0, display_name = NULL, password_hash = NULL,
             reset_hash = NULL, reset_expires_ms = NULL, avatar_version = NULL, banner_version = NULL,
             avatar_animated = 0, banner_animated = 0, badges = 0, timeout_until_ms = NULL
         WHERE id = ?1 AND deleted = 0",
        [id],
    )?;
    tx.commit()?;
    Ok(changed > 0)
}

// ---------------------------------------------------------------- custom roles (v1.1)

/// Every custom role, display order.
pub fn list_custom_roles(conn: &Connection) -> rusqlite::Result<Vec<CustomRole>> {
    let mut st = conn.prepare("SELECT id, name, color, position, allow, hoist, mentionable, emoji FROM custom_roles ORDER BY position, id")?;
    let rows = st.query_map([], |r| {
        Ok(CustomRole {
            id: r.get(0)?,
            name: r.get(1)?,
            color: r.get(2)?,
            position: r.get(3)?,
            allow: r.get::<_, i64>(4)?.max(0) as u64,
            hoist: r.get::<_, i64>(5)? != 0,
            mentionable: r.get::<_, i64>(6)? != 0,
            emoji: r.get(7)?,
        })
    })?;
    rows.collect()
}

/// Creates a role and returns it. The id comes from the hub's id mint (never reused).
pub fn create_custom_role(conn: &Connection, req: &vox_proto::CustomRoleRequest, allow: u64) -> rusqlite::Result<CustomRole> {
    let name = req.name.trim();
    let emoji = req.emoji.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned);
    crate::ids::insert_with(conn, crate::ids::Seq::CustomRoles, |id| {
        conn.execute(
            "INSERT INTO custom_roles (id, name, color, position, allow, hoist, mentionable, emoji) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, name, req.color, req.position, allow as i64, req.hoist as i64, req.mentionable as i64, emoji],
        )?;
        Ok(CustomRole {
            id,
            name: name.to_owned(),
            color: req.color.clone(),
            position: req.position,
            allow,
            hoist: req.hoist,
            mentionable: req.mentionable,
            emoji,
        })
    })
}

/// Updates name, colour, order, permissions and the three display fields in one go
/// (`false`: no such role).
pub fn update_custom_role(conn: &Connection, role: &CustomRole) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "UPDATE custom_roles SET name = ?1, color = ?2, position = ?3, allow = ?4, hoist = ?5, mentionable = ?6, emoji = ?7 WHERE id = ?8",
        params![role.name, role.color, role.position, role.allow as i64, role.hoist as i64, role.mentionable as i64, role.emoji, role.id],
    )? > 0)
}

/// Deletes a role: the memberships follow it (the trigger below), the users keep going.
pub fn delete_custom_role(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.execute("DELETE FROM custom_role_members WHERE role_id = ?1", [id])?;
    Ok(conn.execute("DELETE FROM custom_roles WHERE id = ?1", [id])? > 0)
}

/// v1.1: every channel category, in display order.
pub fn list_categories(conn: &Connection) -> rusqlite::Result<Vec<ChannelCategory>> {
    let mut st = conn.prepare("SELECT id, name, color, position FROM categories ORDER BY position, id")?;
    let rows = st.query_map([], |r| {
        Ok(ChannelCategory {
            id: r.get(0)?,
            name: r.get(1)?,
            color: r.get(2)?,
            position: r.get(3)?,
        })
    })?;
    rows.collect()
}

/// v1.1: create a category. The id comes from the hub's id mint.
pub fn create_category(conn: &Connection, name: &str, color: &str, position: i64) -> rusqlite::Result<ChannelCategory> {
    crate::ids::insert_with(conn, crate::ids::Seq::Categories, |id| {
        conn.execute(
            "INSERT INTO categories (id, name, color, position) VALUES (?1, ?2, ?3, ?4)",
            params![id, name, color, position],
        )?;
        Ok(ChannelCategory { id: ChannelId(id), name: name.to_owned(), color: color.to_owned(), position: position as i32 })
    })
}

/// v1.1: update name, colour and order (`false`: no such category).
pub fn update_category(conn: &Connection, cat: &ChannelCategory) -> rusqlite::Result<bool> {
    Ok(conn.execute(
        "UPDATE categories SET name = ?1, color = ?2, position = ?3 WHERE id = ?4",
        params![cat.name, cat.color, cat.position, cat.id],
    )? > 0)
}

/// v1.1: delete a category; channels in it become standalone (`category_id` set to NULL).
pub fn delete_category(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.execute("UPDATE channels SET category_id = NULL WHERE category_id = ?1", [id])?;
    Ok(conn.execute("DELETE FROM categories WHERE id = ?1", [id])? > 0)
}

/// v1.2: `ids` in their new order (positions 0, 1, 2...). Same shape as
/// [`reorder_channels`]: one transaction, every id rewritten, so the sidebar's order is
/// exactly the list the drag dropped.
pub fn reorder_categories(conn: &mut Connection, ids: &[i64]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for (pos, id) in ids.iter().enumerate() {
        tx.execute("UPDATE categories SET position = ? WHERE id = ?", params![pos as i64, id])?;
    }
    tx.commit()
}

/// 2026-11-11: the whole sidebar order in ONE transaction — the single `position` sequence the
/// categories and the standalone channels share, plus the order inside each category. This is what
/// [`reorder_channels`] + [`reorder_categories`] cannot do: each of them rewrites its own list's
/// positions `0..n`, so moving one loose channel renumbered every category and destroyed the
/// interleaving. Here the caller sends the complete state (already validated against the current
/// one) and every row is rewritten in the same transaction, so the interleaving survives by
/// construction: `top` gets `0..n` in the given order and each group's channels get `0..n`.
///
/// A row that is not there to be moved is skipped (the caller validated the lists), and the
/// downgrade guard row is never touched (`id > 0`).
pub fn reorder_structure(conn: &mut Connection, top: &[i64], groups: &[(i64, Vec<i64>)]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for (pos, id) in top.iter().enumerate() {
        let category = tx.query_row("SELECT 1 FROM categories WHERE id = ?1", [id], |_| Ok(())).optional()?.is_some();
        if category {
            tx.execute("UPDATE categories SET position = ?1 WHERE id = ?2", params![pos as i64, id])?;
        } else {
            tx.execute("UPDATE channels SET position = ?1 WHERE id = ?2 AND id > 0", params![pos as i64, id])?;
        }
    }
    for (category, ids) in groups {
        for (pos, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE channels SET position = ?1 WHERE id = ?2 AND id > 0 AND category_id = ?3",
                params![pos as i64, id, category],
            )?;
        }
    }
    tx.commit()
}

/// v1.1: put a channel in a category (`None`: standalone again). `false`: no such channel.
/// The caller checked that `category` exists when `Some`.
pub fn set_channel_category(conn: &Connection, channel: ChannelId, category: Option<i64>) -> rusqlite::Result<bool> {
    Ok(conn.execute("UPDATE channels SET category_id = ?1 WHERE id = ?2 AND id > 0", params![category, channel])? > 0)
}

/// v1.1: `GET /api/admin/categories` — the editor's list; everybody gets the same list in
/// `Ready` (and `CategoriesChanged`) for the sidebar.
pub fn list_categories_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM categories", [], |r| r.get(0))
}

/// One user's custom role ids, display order.
pub fn custom_role_ids(conn: &Connection, user: UserId) -> rusqlite::Result<Vec<i64>> {
    let mut st = conn.prepare(
        "SELECT m.role_id FROM custom_role_members m JOIN custom_roles r ON r.id = m.role_id
         WHERE m.user_id = ?1 ORDER BY r.position, r.id",
    )?;
    let rows = st.query_map([user], |r| r.get(0))?;
    rows.collect()
}

/// Replaces one user's assignments (empty clears them).
pub fn set_custom_role_ids(conn: &Connection, user: UserId, role_ids: &[i64]) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM custom_role_members WHERE user_id = ?1", [user])?;
    for &role in role_ids {
        conn.execute("INSERT OR IGNORE INTO custom_role_members (role_id, user_id) VALUES (?1, ?2)", params![role, user])?;
    }
    Ok(())
}

/// The union of the permissions of one user's custom roles.
pub fn custom_allow(conn: &Connection, user: UserId) -> rusqlite::Result<u64> {
    // OR, never SUM: two roles that share a bit must not carry into the next one. `SUM` would
    // turn two `SEND_MESSAGES` (1) into `2` (`KICK_MEMBERS`) — a role holder could mint a power
    // nobody granted. SQLite has no bitwise OR aggregate, so the rows are folded in Rust.
    let mut st = conn.prepare(
        "SELECT r.allow FROM custom_role_members m JOIN custom_roles r ON r.id = m.role_id WHERE m.user_id = ?1",
    )?;
    let rows = st.query_map([user], |r| r.get::<_, i64>(0))?;
    let mut allow = 0u64;
    for bits in rows {
        allow |= bits?.max(0) as u64;
    }
    Ok(allow)
}

/// Every user's union of custom-role permissions, for the in-memory access rules (one query,
/// not one per account). The fold is a bitwise OR for the same reason as [`custom_allow`].
pub fn custom_allow_all(conn: &Connection) -> rusqlite::Result<std::collections::HashMap<UserId, u64>> {
    let mut st = conn.prepare(
        "SELECT m.user_id, r.allow FROM custom_role_members m
         JOIN custom_roles r ON r.id = m.role_id ORDER BY m.user_id, r.id",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, UserId>(0)?, r.get::<_, i64>(1)?.max(0) as u64)))?;
    let mut out: std::collections::HashMap<UserId, u64> = std::collections::HashMap::new();
    for row in rows {
        let (user, bits) = row?;
        *out.entry(user).or_insert(0) |= bits;
    }
    Ok(out)
}

// ---------------------------------------------------------------- base permissions (v1.2)

/// `server_meta` key: the `@everyone` permission mask.
pub const EVERYONE_ALLOW_KEY: &str = "everyone_allow";
/// `server_meta` marker: the v1.3 upgrade of a stored base mask already happened.
pub const EVERYONE_DEFAULT_V13_KEY: &str = "everyone_default_v13";
/// The power v1.3 adds to the base (`perm::MENTION_EVERYONE`), applied once to a mask written by
/// an older hub. Spelled out here because `migrate` runs before the rest of the crate and only
/// needs the number.
pub const EVERYONE_DEFAULT_V13_BITS: u64 = vox_proto::perm::MENTION_EVERYONE;

/// The base permissions every member has (`@everyone`). Absent/garbled: the old fixed
/// member matrix, so a database from before v1.2 behaves exactly as it always did.
pub fn everyone_allow(conn: &Connection) -> u64 {
    conn.query_row("SELECT value FROM server_meta WHERE key = ?1", [EVERYONE_ALLOW_KEY], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(vox_proto::perm::DEFAULT_EVERYONE)
}

/// Replace the base permissions.
pub fn set_everyone_allow(conn: &Connection, bits: u64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO server_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
        params![EVERYONE_ALLOW_KEY, bits.to_string()],
    )?;
    Ok(())
}

// ---------------------------------------------------------------- channel overwrites (v1.3)

/// Discord's overwrite target split into its two stored columns: the target kind (`'role'` or
/// `'member'`) and the id it names.
fn overwrite_target_parts(target: &OverwriteTarget) -> (&'static str, i64) {
    match *target {
        OverwriteTarget::Role(id) => ("role", id),
        OverwriteTarget::Member(user) => ("member", user.into_inner()),
    }
}

/// One row of `channel_overrides` (`column 0` is the channel id, shared by every query here so
/// this mapper never shifts).
fn overwrite_from_row(r: &rusqlite::Row) -> rusqlite::Result<ChannelOverride> {
    let target: String = r.get(1)?;
    let id: i64 = r.get(2)?;
    Ok(ChannelOverride {
        target: if target == "member" { OverwriteTarget::Member(UserId(id)) } else { OverwriteTarget::Role(id) },
        // Masks reach bit 62 (`perm::RESET_PASSWORDS`); SQLite stores them as i64.
        allow: r.get::<_, i64>(3)?.max(0) as u64,
        deny: r.get::<_, i64>(4)?.max(0) as u64,
    })
}

/// One channel's overwrites, ordered by target. A channel (or category — the two share the id
/// counter) that never had any simply has none yet: empty.
pub fn channel_overrides(conn: &Connection, channel_id: ChannelId) -> rusqlite::Result<Vec<ChannelOverride>> {
    let mut st = conn.prepare(
        "SELECT channel_id, target_type, target_id, allow, deny FROM channel_overrides WHERE channel_id = ?1 ORDER BY target_type, target_id",
    )?;
    let rows = st.query_map([channel_id.into_inner()], overwrite_from_row)?;
    rows.collect()
}

/// Replaces the channel's whole overwrite set — delete + insert in one transaction, so a failed
/// insert never leaves the channel half-open. Idempotent: the same list writes the same rows, and
/// the empty list clears the channel.
pub fn set_channel_overrides(conn: &Connection, channel_id: ChannelId, overrides: &[ChannelOverride]) -> rusqlite::Result<()> {
    // The db is a single serialized connection (Mutex), so delete+insert is atomic enough here and
    // does not need `&mut` for an explicit transaction.
    conn.execute("DELETE FROM channel_overrides WHERE channel_id = ?1", [channel_id.into_inner()])?;
    for o in overrides {
        let (target_type, target_id) = overwrite_target_parts(&o.target);
        // `INSERT OR REPLACE`: a repeated target in one call keeps the last one instead of
        // failing on the primary key.
        conn.execute(
            "INSERT OR REPLACE INTO channel_overrides (channel_id, target_type, target_id, allow, deny) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![channel_id.into_inner(), target_type, target_id, o.allow as i64, o.deny as i64],
        )?;
    }
    Ok(())
}

/// Every overwrite of every channel AND category, grouped by channel id (channels and categories
/// share the id counter, so the two need no distinction here). One query, for the access rules.
pub fn channel_overrides_map(conn: &Connection) -> rusqlite::Result<HashMap<ChannelId, Vec<ChannelOverride>>> {
    let mut st = conn.prepare(
        "SELECT channel_id, target_type, target_id, allow, deny FROM channel_overrides ORDER BY channel_id, target_type, target_id",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, overwrite_from_row(r)?)))?;
    let mut out: HashMap<ChannelId, Vec<ChannelOverride>> = HashMap::new();
    for row in rows {
        let (channel_id, ov) = row?;
        out.entry(ChannelId(channel_id)).or_default().push(ov);
    }
    Ok(out)
}

/// Every member's custom role ids, from `custom_role_members` (one query, for the in-memory
/// access rules; ordered by role id for a deterministic answer).
pub fn member_role_ids_map(conn: &Connection) -> rusqlite::Result<HashMap<UserId, Vec<i64>>> {
    let mut st = conn.prepare("SELECT user_id, role_id FROM custom_role_members ORDER BY user_id, role_id")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, UserId>(0)?, r.get::<_, i64>(1)?)))?;
    let mut out: HashMap<UserId, Vec<i64>> = HashMap::new();
    for row in rows {
        let (user, role) = row?;
        out.entry(user).or_default().push(role);
    }
    Ok(out)
}

// ---------------------------------------------------------------- custom emojis (v1.2)

/// Every custom emoji, by name.
pub fn list_emojis(conn: &Connection) -> rusqlite::Result<Vec<CustomEmoji>> {
    let mut st = conn.prepare("SELECT id, name, animated, uploader_id FROM custom_emojis ORDER BY name, id")?;
    let rows = st.query_map([], |r| {
        Ok(CustomEmoji {
            id: r.get(0)?,
            name: r.get(1)?,
            animated: r.get::<_, i64>(2)? != 0,
            uploader: r.get(3)?,
        })
    })?;
    rows.collect()
}

/// The stored image (always a square PNG).
pub fn emoji_png(conn: &Connection, id: i64) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.query_row("SELECT png FROM custom_emojis WHERE id = ?1", [id], |r| r.get(0)).optional()
}

/// Whether another emoji already has this name (case-insensitive).
pub fn emoji_name_taken(conn: &Connection, name: &str, except: Option<i64>) -> rusqlite::Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM custom_emojis WHERE lower(name) = lower(?1) AND id IS NOT ?2",
            params![name, except],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// How many custom emojis the server has.
pub fn emoji_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM custom_emojis", [], |r| r.get(0))
}

/// Creates an emoji and returns it. The id comes from the hub's id mint (never reused).
pub fn create_emoji(conn: &Connection, name: &str, animated: bool, uploader: Option<UserId>, png: &[u8]) -> rusqlite::Result<CustomEmoji> {
    crate::ids::insert_with(conn, crate::ids::Seq::CustomEmojis, |id| {
        conn.execute(
            "INSERT INTO custom_emojis (id, name, animated, uploader_id, created_at_ms, png) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, animated, uploader, now_ms(), png],
        )?;
        Ok(CustomEmoji { id, name: name.to_owned(), animated, uploader })
    })
}

/// Deletes one emoji (`false`: no such id).
pub fn delete_emoji(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM custom_emojis WHERE id = ?1", [id])? > 0)
}

/// Renames one emoji (`false`: no such id).
pub fn rename_emoji(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("UPDATE custom_emojis SET name = ?1 WHERE id = ?2", params![name, id])? > 0)
}

/// (channel, author id, content) of a message.
pub fn get_message(conn: &Connection, id: i64) -> rusqlite::Result<Option<(i64, UserId, String)>> {
    conn.query_row("SELECT channel_id, user_id, content FROM messages WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
}

/// Deletes the message and its attachment rows (the caller collects the unused files).
pub fn delete_message(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    crate::attachments::unlink_message(conn, MessageId(id))?;
    Ok(conn.execute("DELETE FROM messages WHERE id = ?", [id])? > 0)
}

// ---------------------------------------------------------------- audit log

/// `actor`: `None` = the host on the command line.
pub fn audit(conn: &Connection, actor: Option<UserId>, action: &str, target: Option<UserId>, detail: &str) -> rusqlite::Result<()> {
    crate::ids::insert_with(conn, crate::ids::Seq::AuditLog, |id| {
        conn.execute(
            "INSERT INTO audit_log (id, at_ms, actor_id, action, target_id, detail) VALUES (?, ?, ?, ?, ?, ?)",
            params![id, now_ms(), actor, action, target, detail],
        )
    })?;
    Ok(())
}

/// Newest first; `before` is an exclusive id cursor.
pub fn list_audit(conn: &Connection, before: Option<i64>, limit: i64, owner: &str) -> rusqlite::Result<Vec<AuditEntry>> {
    let mut st = conn.prepare(
        "SELECT a.id, a.at_ms, a.action, a.detail, au.id, au.username, au.role, au.avatar_version, au.banner_version, au.display_name, au.badges, tu.id, tu.username, tu.role, tu.avatar_version, tu.banner_version, tu.display_name, tu.badges, au.avatar_animated, au.banner_animated, tu.avatar_animated, tu.banner_animated, au.deleted, tu.deleted
         FROM audit_log a
         LEFT JOIN users au ON au.id = a.actor_id
         LEFT JOIN users tu ON tu.id = a.target_id
         WHERE a.id < ?1 ORDER BY a.id DESC LIMIT ?2",
    )?;
    let rows = st.query_map(params![before.unwrap_or(i64::MAX), limit], |r| {
        // `i` is the person's first column (4 = actor, 11 = target); `ai` their first
        // animation-flag column (18 = actor, 20 = target); `di` the deleted flag (22/23).
        let person = |i: usize, ai: usize, di: usize| -> rusqlite::Result<Option<User>> {
            let id: Option<i64> = r.get(i)?;
            Ok(match id {
                Some(id) => Some(display_user(UserId(id), r.get(i + 1)?, &r.get::<_, String>(i + 2)?, r.get(i + 3)?, r.get(i + 4)?, r.get(i + 5)?, r.get::<_, i64>(i + 6)?.max(0) as u64, r.get::<_, i64>(ai)? != 0, r.get::<_, i64>(ai + 1)? != 0, r.get::<_, i64>(di)? != 0, owner)),
                None => None,
            })
        };
        Ok(AuditEntry { id: r.get(0)?, at_ms: r.get(1)?, action: r.get(2)?, detail: r.get(3)?, actor: person(4, 18, 22)?, target: person(11, 20, 23)? })
    })?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_proto::perm;

    /// The v0.4.1 schema, exactly as `git show v0.4.1:hub/src/db.rs` creates it (plus the link
    /// preview table, unchanged since).
    fn v041_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL UNIQUE COLLATE NOCASE, created_at_ms INTEGER NOT NULL);
             CREATE TABLE sessions (token_hash TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), created_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL);
             CREATE TABLE channels (id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('text','voice')), position INTEGER NOT NULL);
             CREATE TABLE messages (id INTEGER PRIMARY KEY, channel_id INTEGER NOT NULL REFERENCES channels(id), user_id INTEGER NOT NULL REFERENCES users(id), content TEXT NOT NULL, created_at_ms INTEGER NOT NULL);
             INSERT INTO users (username, created_at_ms) VALUES ('Ana', 1), ('dono', 2);
             INSERT INTO channels (name, kind, position) VALUES ('geral', 'text', 0), ('Sala 1', 'voice', 1);
             INSERT INTO messages (channel_id, user_id, content, created_at_ms) VALUES (1, 1, 'oi', 3);
             INSERT INTO sessions VALUES ('h', 1, 1, 99999999999999);",
        )
        .unwrap();
    }

    #[test]
    fn migration_is_additive_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        v041_db(&path);
        for _ in 0..3 {
            let db = Db::open(&path).unwrap();
            db.call_now(|c| {
                assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?, SCHEMA_VERSION);
                let ana = find_user(c, "ana")?.unwrap();
                assert_eq!((ana.stored_role, ana.has_password(), ana.server_muted), (Role::Member, false, false));
                assert_eq!(ana.avatar, None, "no pictures in a v0.4.1 database, and the column exists");
                assert_eq!(c.query_row("SELECT COUNT(*) FROM avatars", [], |r| r.get::<_, i64>(0))?, 0);
                assert_eq!(ana.display_name, None, "no display names in a v0.4.1 database, and the column exists");
                assert_eq!(c.query_row("SELECT COUNT(*) FROM profiles", [], |r| r.get::<_, i64>(0))?, 0);
                assert_eq!(user_for_session(c, "h")?.unwrap().username, "Ana", "an unprotected name keeps its session");
                assert_eq!(list_messages(c, 1, None, 10, "dono")?.len(), 1);
                assert_eq!(list_messages(c, 1, None, 10, "dono")?[0].author, User::new(UserId(1), "Ana"));
                assert_eq!(find_user(c, "DONO")?.unwrap().role("dono"), Role::Owner);
                Ok(())
            })
            .unwrap();
        }
        // The v0.4.1 hub's own queries still work on the migrated file (downgrade safety).
        let conn = Connection::open(&path).unwrap();
        conn.execute("INSERT OR IGNORE INTO users (username, created_at_ms) VALUES ('Bia', 5)", []).unwrap();
        let (id, name): (i64, String) = conn.query_row("SELECT id, username FROM users WHERE username = 'bia'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((id, name.as_str()), (3, "Bia"));
    }

    /// Rollback: a pre-v0.5 hub runs on the file for a while and logs somebody in as a protected
    /// name (it never asks for personal passwords). Back on this version, that session is refused,
    /// while sessions this hub made keep working.
    #[test]
    fn sessions_from_a_rolled_back_hub_do_not_survive_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        let mine = db
            .call_now(|c| {
                let dono = login(c, "dono", "mine")?;
                set_password(c, dono.id, Some("$argon2id$fake"), Some("mine"))?;
                Ok(dono)
            })
            .unwrap();
        drop(db);
        // The older hub's own login SQL (git show v0.4.1:hub/src/db.rs), no password check.
        let conn = Connection::open(&path).unwrap();
        let now = now_ms();
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at_ms, expires_at_ms) VALUES (?, ?, ?, ?)",
            params!["legacy", mine.id, now, now + SESSION_TTL_MS],
        )
        .unwrap();
        drop(conn);
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            assert!(user_for_session(c, "legacy")?.is_none(), "made by the older hub: refused");
            assert_eq!(user_for_session(c, "mine")?.unwrap().username, "dono");
            Ok(())
        })
        .unwrap();
    }

    /// The upgrade that adds the epoch: protected names log in again, the others keep going.
    #[test]
    fn adding_the_epoch_drops_only_sessions_of_protected_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        v041_db(&path);
        // As a v0.6.1 file would be: users with passwords, sessions without the epoch column.
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN password_hash TEXT; ALTER TABLE users ADD COLUMN reset_hash TEXT;
             UPDATE users SET password_hash = '$argon2id$x' WHERE username = 'dono';
             INSERT INTO sessions VALUES ('d', 2, 1, 99999999999999);",
        )
        .unwrap();
        drop(conn);
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            assert!(user_for_session(c, "h")?.is_some(), "Ana has no personal password: kept");
            assert!(user_for_session(c, "d")?.is_none(), "dono has one: logs in again");
            Ok(())
        })
        .unwrap();
    }

    /// A v1.1 database, whose categories were minted from their own counter: the first category
    /// carries the first channel's id. Opening it with this hub moves the categories clear.
    #[test]
    fn a_category_and_a_channel_never_carry_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        v041_db(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE categories (id INTEGER PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL DEFAULT '#5865F2', position INTEGER NOT NULL DEFAULT 0);
             ALTER TABLE channels ADD COLUMN category_id INTEGER REFERENCES categories(id);
             INSERT INTO channels (name, kind, position) VALUES ('Sala 2', 'voice', 2);
             INSERT INTO categories (id, name, position) VALUES (1, 'jogos', 0), (2, 'música', 1);
             UPDATE channels SET category_id = 1 WHERE name = 'Sala 1';
             UPDATE channels SET category_id = 2 WHERE name = 'Sala 2';",
        )
        .unwrap();
        drop(conn);
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let channels: Vec<(i64, String)> = c
                .prepare("SELECT id, name FROM channels WHERE id > 0 ORDER BY position")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let categories: Vec<(i64, String)> =
                c.prepare("SELECT id, name FROM categories ORDER BY position")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (id, _) in &categories {
                assert!(!channels.iter().any(|(cid, _)| cid == id), "category {id} shares its id with a channel");
            }
            assert_eq!(categories, vec![(5, "jogos".to_string()), (6, "música".to_string())], "moved above every channel, order and names kept");
            let in_jogos: i64 = c.query_row("SELECT category_id FROM channels WHERE name = 'Sala 1'", [], |r| r.get(0))?;
            assert_eq!(in_jogos, 5, "the channels followed their category");
            let in_musica: i64 = c.query_row("SELECT category_id FROM channels WHERE name = 'Sala 2'", [], |r| r.get(0))?;
            assert_eq!(in_musica, 6);
            assert_eq!(c.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get::<_, i64>(0))?, 0, "nothing dangles");
            // The new category keeps out of the channel's way too.
            let next = create_category(c, " competitivo", "#5865F2", 2)?;
            assert!(next.id.0 > 6, "id {:?} is above every category and channel", next.id);
            Ok(())
        })
        .unwrap();
        // Idempotent: a second start moves nothing.
        drop(db);
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let ids: Vec<i64> = c.prepare("SELECT id FROM categories ORDER BY position")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            assert_eq!(ids, vec![5, 6, 7]);
            Ok(())
        })
        .unwrap();
    }

    // ------------------------------------------------------------ badges (v1.1)

    /// Inserts a user of a known age in days and returns their id.
    fn badge_user(c: &Connection, name: &str, age_days: i64) -> rusqlite::Result<UserId> {
        c.execute(
            "INSERT INTO users (username, created_at_ms) VALUES (?1, ?2)",
            params![name, now_ms() - age_days * 24 * 3600 * 1000],
        )?;
        Ok(UserId(c.last_insert_rowid()))
    }

    /// v1.3: a role request with the display fields at their defaults.
    fn role_req(name: &str, color: &str, position: i64, allow: u64) -> vox_proto::CustomRoleRequest {
        vox_proto::CustomRoleRequest {
            name: name.into(),
            color: color.into(),
            position,
            allow,
            hoist: false,
            mentionable: false,
            emoji: None,
        }
    }

    #[test]
    fn badges_start_empty_and_follow_manual_grants() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let id = badge_user(c, "Ana", 0)?;
            assert_eq!(find_user(c, "Ana")?.unwrap().badges, 0, "a fresh account has no badges");
            set_badge_grant(c, id, badge::BUG_HUNTER | badge::HYPESQUAD)?;
            let flags = refresh_badges(c, id, "")?;
            assert_eq!(flags, badge::BUG_HUNTER | badge::HYPESQUAD | badge::FIRST_MEMBERS, "grants OR the first-members rule");
            // Clearing the grants leaves only the automatic half.
            set_badge_grant(c, id, 0)?;
            assert_eq!(refresh_badges(c, id, "")?, badge::FIRST_MEMBERS);
            // And the row's copy is what the wire reads.
            assert_eq!(find_user(c, "Ana")?.unwrap().user("").flags, badge::FIRST_MEMBERS);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_tenure_ladder_follows_the_account_age() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            // 400 days ≈ 13 months: the 1, 3, 6 and 12 month tiers.
            let id = badge_user(c, "Veterana", 400)?;
            assert_eq!(refresh_badges(c, id, "")?, badge::FIRST_MEMBERS | badge::tenure_bits(13));
            assert_eq!(find_user(c, "Veterana")?.unwrap().badges & badge::TENURE_24M, 0, "24 months not yet");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_owner_is_staff_and_the_startup_pass_covers_everybody() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let owner_id = badge_user(c, "Akuma", 0)?;
            let other = badge_user(c, "Bia", 0)?;
            set_badge_grant(c, other, badge::PARTNER)?;
            // The startup pass materializes both (nothing was computed yet).
            assert_eq!(recompute_badges(c, "Akuma")?, 2, "both users changed");
            assert_eq!(find_user(c, "Akuma")?.unwrap().badges, badge::STAFF | badge::FIRST_MEMBERS);
            assert_eq!(find_user(c, "Bia")?.unwrap().badges, badge::PARTNER | badge::FIRST_MEMBERS);
            // And it is idempotent: nothing changes the second time.
            assert_eq!(recompute_badges(c, "Akuma")?, 0);
            let _ = owner_id;
            Ok(())
        })
        .unwrap();
    }

    // ------------------------------------------------------------ bans (v1.1)

    // ------------------------------------------------------------ bans (v1.1)

    #[test]
    fn a_ban_closes_the_door_and_an_unban_opens_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let id = badge_user(c, "Rebelde", 0)?;
            assert!(ban_of(c, id)?.is_none(), "nobody starts banned");
            ban(c, id, Some(UserId(42)), " desrespeito ")?;
            let b = ban_of(c, id)?.unwrap();
            assert_eq!(b.banned_by, Some(UserId(42)));
            assert_eq!(b.reason, " desrespeito ", "the reason is stored as given");
            // Their sessions and remembered devices die with the ban: no old token
            // brings them back.
            assert_eq!(c.query_row("SELECT COUNT(*) FROM sessions WHERE user_id = ?1", [id], |r| r.get::<_, i64>(0))?, 0);
            assert_eq!(c.query_row("SELECT COUNT(*) FROM device_tokens WHERE user_id = ?1", [id], |r| r.get::<_, i64>(0))?, 0);
            // Ban again (an unban followed by a new ban): the row is replaced, not doubled.
            ban(c, id, None, "de novo")?;
            assert_eq!(c.query_row("SELECT COUNT(*) FROM banned", [], |r| r.get::<_, i64>(0))?, 1);
            // And the unban opens the door — once.
            assert!(unban(c, id)?);
            assert!(ban_of(c, id)?.is_none());
            assert!(!unban(c, id)?, "unbanning twice is a no-op, not an error");
            Ok(())
        })
        .unwrap();
    }

    // ------------------------------------------------------------ timeouts (Discord parity)

    #[test]
    fn a_timeout_is_recorded_expires_and_can_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let zeca = login(c, "Zeca", "z")?.id;
            let ana = login(c, "Ana", "a")?.id;
            assert!(!is_timed_out(c, zeca)?, "nobody starts timed out");
            // A timeout in the future silences: the sessions die with it (the ban's cut)...
            let until = now_ms() + 3600 * 1000;
            timeout_user(c, zeca, until)?;
            assert_eq!(timeout_until(c, zeca)?, Some(until));
            assert!(is_timed_out(c, zeca)?);
            assert!(user_for_session(c, "z")?.is_none(), "the timed-out member's session is cut");
            assert!(user_for_session(c, "a")?.is_some(), "...and only theirs");
            // The account stays: the row is still there, with its name.
            assert_eq!(find_user(c, "Zeca")?.unwrap().username, "Zeca");
            // An ended timeout is no longer one, and the sweep clears the expired value.
            timeout_user(c, ana, now_ms() - 1)?;
            assert!(!is_timed_out(c, ana)?, "an expired timeout does not silence");
            assert_eq!(sweep_expired_timeouts(c)?, 1);
            assert_eq!(timeout_until(c, ana)?, None);
            // Removing it ahead of time reports whether there was one.
            timeout_user(c, zeca, now_ms() + 1000)?;
            assert!(untimed_out(c, zeca)?);
            assert!(!untimed_out(c, zeca)?, "nothing left to remove");
            assert!(!is_timed_out(c, zeca)?);
            Ok(())
        })
        .unwrap();
        // The value persists: a restart reads the same deadline (and the last one was removed).
        drop(db);
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let zeca = find_user(c, "Zeca")?.unwrap().id;
            assert!(!is_timed_out(c, zeca)?);
            Ok(())
        })
        .unwrap();
    }

    /// The kick's cut: sessions and remembered devices die; the account, the name and the
    /// history stay.
    #[test]
    fn a_kick_cuts_the_tokens_and_keeps_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let zeca = login(c, "Zeca", "z")?.id;
            add_device_token(c, zeca, "dev")?;
            kick(c, zeca)?;
            assert!(user_for_session(c, "z")?.is_none(), "the kicked member's session is cut");
            assert!(!use_device_token(c, zeca, "dev")?, "the kicked member's device is cut");
            let row = find_user(c, "Zeca")?.unwrap();
            assert_eq!((row.username.as_str(), row.id), ("Zeca", zeca));
            Ok(())
        })
        .unwrap();
    }

    // ------------------------------------------------------------ custom roles (v1.1)

    #[test]
    fn custom_roles_crud_and_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let owner = badge_user(c, "Akuma", 0)?;
            let member = badge_user(c, "Bia", 0)?;
            assert!(list_custom_roles(c)?.is_empty());
            // Create, assign, and the union of permissions follows.
            let vip = create_custom_role(c, &role_req("VIP", "#E91B62", 1, perm::BAN_MEMBERS | perm::VIEW_AUDIT), perm::BAN_MEMBERS | perm::VIEW_AUDIT)?;
            let modx = create_custom_role(c, &role_req("Modix", "#29A3A6", 2, perm::MUTE_MEMBERS), perm::MUTE_MEMBERS)?;
            // v1.3: the display fields survive the round trip.
            let mut hoisted = role_req("Hoisted", "#1F8A71", 3, perm::REACT);
            hoisted.hoist = true;
            hoisted.mentionable = true;
            hoisted.emoji = Some("🔥".into());
            let h = create_custom_role(c, &hoisted, perm::REACT)?;
            assert_eq!(list_custom_roles(c)?.last(), Some(&h));
            assert!(h.hoist && h.mentionable && h.emoji.as_deref() == Some("🔥"));
            set_custom_role_ids(c, member, &[vip.id, modx.id])?;
            assert_eq!(custom_role_ids(c, member)?, [vip.id, modx.id], "display order");
            assert_eq!(custom_allow(c, member)?, perm::BAN_MEMBERS | perm::VIEW_AUDIT | perm::MUTE_MEMBERS);
            assert_eq!(custom_allow(c, owner)?, 0, "nobody else gets anything");
            // Two roles with the same bit stay one bit: a SUM would carry `SEND_MESSAGES | SEND_MESSAGES`
            // into `KICK_MEMBERS`, handing out a power nobody granted.
            let twin = create_custom_role(c, &role_req("Twin", "#5865F2", 4, perm::SEND_MESSAGES), perm::SEND_MESSAGES)?;
            let twin2 = create_custom_role(c, &role_req("Twin2", "#5865F2", 5, perm::SEND_MESSAGES), perm::SEND_MESSAGES)?;
            set_custom_role_ids(c, owner, &[twin.id, twin2.id])?;
            assert_eq!(custom_allow(c, owner)?, perm::SEND_MESSAGES);
            assert_eq!(custom_allow_all(c)?.get(&owner).copied(), Some(perm::SEND_MESSAGES));
            set_custom_role_ids(c, owner, &[])?;
            assert_eq!(custom_allow_all(c)?.get(&owner), None);
            // Replacing the set clears the old ones at once.
            set_custom_role_ids(c, member, &[modx.id])?;
            assert_eq!(custom_allow(c, member)?, perm::MUTE_MEMBERS);
            // Editing keeps the memberships, deleting drops them.
            let mut edited = modx.clone();
            edited.allow = perm::MOVE_MEMBERS;
            assert!(update_custom_role(c, &edited)?);
            assert_eq!(custom_allow(c, member)?, perm::MOVE_MEMBERS);
            assert!(delete_custom_role(c, modx.id)?);
            assert!(custom_role_ids(c, member)?.is_empty());
            assert!(!delete_custom_role(c, modx.id)?, "deleting twice is a no-op");
            Ok(())
        })
        .unwrap();
    }

    // ------------------------------------------------------------ channel overwrites (v1.3)

    #[test]
    fn channel_overrides_round_trip_and_group() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let geral = ChannelId(1);
            let sala = ChannelId(2);
            // The highest grantable bit (1 << 62) must survive the i64 storage.
            let big = perm::RESET_PASSWORDS;
            let everyone = ChannelOverride { target: OverwriteTarget::Role(vox_proto::EVERYONE_ROLE), allow: perm::VIEW_CHANNEL, deny: perm::SEND_MESSAGES };
            let vip = ChannelOverride { target: OverwriteTarget::Role(7), allow: perm::VIEW_CHANNEL | big, deny: 0 };
            let ana = ChannelOverride { target: OverwriteTarget::Member(UserId(42)), allow: perm::SPEAK, deny: perm::CONNECT };
            set_channel_overrides(c, geral, &[everyone, vip, ana])?;
            set_channel_overrides(c, sala, &[ChannelOverride { target: OverwriteTarget::Role(7), allow: perm::VIEW_CHANNEL, deny: 0 }])?;
            // Round trip: role vs member targets keep their kind, allow/deny keep their bits.
            // Rows come back ordered 'member' before 'role', then by id.
            assert_eq!(channel_overrides(c, geral)?, vec![ana, everyone, vip]);
            assert_eq!(
                channel_overrides(c, sala)?,
                vec![ChannelOverride { target: OverwriteTarget::Role(7), allow: perm::VIEW_CHANNEL, deny: 0 }],
                "the two channels stay independent"
            );
            // Idempotent: writing the same set again replaces it, it never doubles.
            set_channel_overrides(c, geral, &[everyone, vip, ana])?;
            assert_eq!(channel_overrides(c, geral)?.len(), 3);
            // Every channel in one map.
            let map = channel_overrides_map(c)?;
            assert_eq!(map.get(&geral), Some(&vec![ana, everyone, vip]));
            assert_eq!(map.len(), 2);
            // An empty set clears the channel.
            set_channel_overrides(c, sala, &[])?;
            assert!(channel_overrides(c, sala)?.is_empty());
            assert_eq!(channel_overrides_map(c)?.len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn member_role_ids_map_groups_the_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxhub.db");
        let db = Db::open(&path).unwrap();
        db.call_now(|c| {
            let ana = badge_user(c, "Ana", 0)?;
            let bia = badge_user(c, "Bia", 0)?;
            let vip = create_custom_role(c, &role_req("VIP", "#E91B62", 1, perm::VIEW_CHANNEL), perm::VIEW_CHANNEL)?;
            let modx = create_custom_role(c, &role_req("Modix", "#29A3A6", 2, perm::MUTE_MEMBERS), perm::MUTE_MEMBERS)?;
            set_custom_role_ids(c, ana, &[vip.id, modx.id])?;
            set_custom_role_ids(c, bia, &[modx.id])?;
            let map = member_role_ids_map(c)?;
            assert_eq!(map.get(&ana), Some(&vec![vip.id, modx.id]));
            assert_eq!(map.get(&bia), Some(&vec![modx.id]), "a role shared by two members");
            assert_eq!(map.len(), 2);
            Ok(())
        })
        .unwrap();
    }
}
