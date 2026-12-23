//! Direct messages ("Mensagens diretas"): storage and HTTP handlers. The wire contract is in
//! `vox_proto::dm`; private calls are in `calls.rs`.
//!
//! **Privacy rule**: a conversation, its history and every event about it reach only its two
//! people. Every handler resolves the conversation through [`conversation_of`], which answers
//! `404` to anybody else (the same answer as a conversation that does not exist, so ids cannot be
//! probed); events go out with `send_to_many` / `send_to` to the two ids only. Roles do not
//! matter here at all: no moderation, admin or audit path reads or deletes DMs, and the audit log
//! never records their content. (The host can read the database file; see "DMs e E2E" in
//! `docs/ROADMAP-v0.2.md`.)
//!
//! Storage (additive, `CREATE TABLE IF NOT EXISTS`, so v0.5.2 and older hubs still run on a
//! migrated file and simply never read these tables):
//! - `dm_conversations`: one row per pair (`user_lo < user_hi`, unique), the last activity (list
//!   order), each side's read pointer (unread counts survive restarts and agree across devices)
//!   and whether each side opened it (an opened, still empty DM is listed only for the opener).
//! - `dm_messages`: their own id space (channel moderation, `POST /api/messages/{id}/delete`,
//!   can never reach them). `format` is `plain` today; it is the hook for end-to-end encryption
//!   (another format = `body` is ciphertext the hub cannot read).
//! - `dm_blocks`: who blocked whom.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use vox_proto::*;

use crate::api::{ApiErr, AuthUser};
use crate::db::{self, UserRow};
use crate::state::AppState;
use crate::util::now_ms;

type ApiResult<T> = Result<Json<T>, ApiErr>;

/// Message `format` of a readable (not end-to-end encrypted) message.
const FORMAT_PLAIN: &str = "plain";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dms", get(list))
        .route("/api/dms/people", get(people))
        .route("/api/dms/blocks/{user_id}", post(block))
        .route("/api/dms/{id}", post(open))
        .route("/api/dms/{id}/messages", get(messages).post(send))
        .route("/api/dms/{id}/messages/{message_id}/delete", post(delete))
        .route("/api/dms/{id}/messages/{message_id}/edit", post(edit))
        .route("/api/dms/{id}/messages/{message_id}/pin", post(pin))
        .route("/api/dms/{id}/messages/{message_id}/reactions", post(react))
        .route("/api/dms/{id}/pins", get(pins))
        .route("/api/dms/{id}/read", post(read))
        .route("/api/dms/{id}/close", post(close))
        .route("/api/dms/{id}/delete", post(delete_conversation))
        .route("/api/dms/{id}/call", post(crate::calls::call))
        .route("/api/dms/{id}/call/accept", post(crate::calls::accept))
        .route("/api/dms/{id}/call/decline", post(crate::calls::decline))
        .route("/api/dms/{id}/call/end", post(crate::calls::end))
}

// ---------------------------------------------------------------- storage

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS dm_conversations (
            id INTEGER PRIMARY KEY,
            user_lo INTEGER NOT NULL REFERENCES users(id),
            user_hi INTEGER NOT NULL REFERENCES users(id),
            created_at_ms INTEGER NOT NULL,
            last_activity_ms INTEGER NOT NULL,
            lo_read_id INTEGER NOT NULL DEFAULT 0,
            hi_read_id INTEGER NOT NULL DEFAULT 0,
            lo_open INTEGER NOT NULL DEFAULT 0,
            hi_open INTEGER NOT NULL DEFAULT 0,
            lo_closed INTEGER NOT NULL DEFAULT 0,
            hi_closed INTEGER NOT NULL DEFAULT 0,
            lo_cleared_id INTEGER NOT NULL DEFAULT 0,
            hi_cleared_id INTEGER NOT NULL DEFAULT 0,
            CHECK (user_lo < user_hi),
            UNIQUE (user_lo, user_hi)
        );
        CREATE TABLE IF NOT EXISTS dm_messages (
            id INTEGER PRIMARY KEY,
            dm_id INTEGER NOT NULL REFERENCES dm_conversations(id),
            author_id INTEGER NOT NULL REFERENCES users(id),
            kind TEXT NOT NULL DEFAULT 'text',
            format TEXT NOT NULL DEFAULT 'plain',
            body TEXT NOT NULL,
            call_secs INTEGER NOT NULL DEFAULT 0,
            created_at_ms INTEGER NOT NULL,
            edited_at_ms INTEGER,
            pinned INTEGER NOT NULL DEFAULT 0,
            pinned_at_ms INTEGER
        );
        CREATE INDEX IF NOT EXISTS dm_messages_dm ON dm_messages(dm_id, id);
        CREATE TABLE IF NOT EXISTS dm_blocks (
            blocker_id INTEGER NOT NULL REFERENCES users(id),
            blocked_id INTEGER NOT NULL REFERENCES users(id),
            created_at_ms INTEGER NOT NULL,
            PRIMARY KEY (blocker_id, blocked_id)
        );",
    )?;
    // v2.1: close-a-conversation flags, edit/pin columns and (v2.2) each side's delete mark,
    // additive on older files.
    for (table, column, decl) in [
        ("dm_conversations", "lo_closed", "INTEGER NOT NULL DEFAULT 0"),
        ("dm_conversations", "hi_closed", "INTEGER NOT NULL DEFAULT 0"),
        ("dm_conversations", "lo_cleared_id", "INTEGER NOT NULL DEFAULT 0"),
        ("dm_conversations", "hi_cleared_id", "INTEGER NOT NULL DEFAULT 0"),
        ("dm_messages", "edited_at_ms", "INTEGER"),
        ("dm_messages", "pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("dm_messages", "pinned_at_ms", "INTEGER"),
    ] {
        if !db::has_column(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

/// One conversation row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvRow {
    pub id: DmId,
    pub lo: UserId,
    pub hi: UserId,
    pub last_activity_ms: i64,
    pub lo_read: DmMessageId,
    pub hi_read: DmMessageId,
    /// v2.2: the newest line id each side erased with "Excluir conversa" — lines up to it are
    /// invisible to that side only (history, pins, preview and unread count).
    pub lo_cleared: DmMessageId,
    pub hi_cleared: DmMessageId,
}

impl ConvRow {
    pub fn has(&self, user: UserId) -> bool {
        user == self.lo || user == self.hi
    }

    pub fn peer_of(&self, me: UserId) -> UserId {
        if me == self.lo { self.hi } else { self.lo }
    }

    pub fn members(&self) -> [UserId; 2] {
        [self.lo, self.hi]
    }

    fn read_of(&self, me: UserId) -> DmMessageId {
        if me == self.lo { self.lo_read } else { self.hi_read }
    }

    fn cleared_of(&self, me: UserId) -> DmMessageId {
        if me == self.lo { self.lo_cleared } else { self.hi_cleared }
    }
}

const CONV_COLS: &str = "id, user_lo, user_hi, last_activity_ms, lo_read_id, hi_read_id, lo_cleared_id, hi_cleared_id";

fn conv_row(r: &rusqlite::Row) -> rusqlite::Result<ConvRow> {
    Ok(ConvRow {
        id: r.get(0)?,
        lo: r.get(1)?,
        hi: r.get(2)?,
        last_activity_ms: r.get(3)?,
        lo_read: r.get(4)?,
        hi_read: r.get(5)?,
        lo_cleared: r.get(6)?,
        hi_cleared: r.get(7)?,
    })
}

pub fn get_conv(conn: &Connection, id: DmId) -> rusqlite::Result<Option<ConvRow>> {
    conn.query_row(&format!("SELECT {CONV_COLS} FROM dm_conversations WHERE id = ?"), [id], conv_row).optional()
}

/// The conversation of `a` and `b`, created when there is none; `opener` marks it open on their side.
pub fn open_conv(conn: &Connection, a: UserId, b: UserId, opener: UserId) -> rusqlite::Result<ConvRow> {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    let now = now_ms();
    let exists = conn.query_row("SELECT 1 FROM dm_conversations WHERE user_lo = ? AND user_hi = ?", params![lo, hi], |_| Ok(())).optional()?.is_some();
    if !exists {
        crate::ids::insert_with(conn, crate::ids::Seq::DmConversations, |id| {
            conn.execute(
                "INSERT OR IGNORE INTO dm_conversations (id, user_lo, user_hi, created_at_ms, last_activity_ms) VALUES (?, ?, ?, ?, ?)",
                params![id, lo, hi, now, now],
            )
        })?;
    }
    let (side, closed) = if opener == lo { ("lo_open", "lo_closed") } else { ("hi_open", "hi_closed") };
    conn.execute(&format!("UPDATE dm_conversations SET {side} = 1, {closed} = 0 WHERE user_lo = ? AND user_hi = ?"), params![lo, hi])?;
    conn.query_row(&format!("SELECT {CONV_COLS} FROM dm_conversations WHERE user_lo = ? AND user_hi = ?"), params![lo, hi], conv_row)
}

/// My conversations: those with at least one line, plus the empty ones I opened myself; a
/// conversation I closed (v2.1) stays out of my list until a new line arrives or I open it again.
fn my_convs(conn: &Connection, me: UserId) -> rusqlite::Result<Vec<ConvRow>> {
    let mut st = conn.prepare(&format!(
        "SELECT {CONV_COLS} FROM dm_conversations c
         WHERE (c.user_lo = ?1 AND c.lo_closed = 0 AND (c.lo_open = 1 OR EXISTS (SELECT 1 FROM dm_messages m WHERE m.dm_id = c.id)))
            OR (c.user_hi = ?1 AND c.hi_closed = 0 AND (c.hi_open = 1 OR EXISTS (SELECT 1 FROM dm_messages m WHERE m.dm_id = c.id)))
         ORDER BY c.last_activity_ms DESC, c.id DESC"
    ))?;
    let rows = st.query_map([me], conv_row)?;
    rows.collect()
}

/// Has `blocker` blocked `blocked`?
pub fn is_blocked(conn: &Connection, blocker: UserId, blocked: UserId) -> rusqlite::Result<bool> {
    conn.query_row("SELECT 1 FROM dm_blocks WHERE blocker_id = ? AND blocked_id = ?", params![blocker, blocked], |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
}

/// Either of the two blocked the other.
pub fn blocked_between(conn: &Connection, a: UserId, b: UserId) -> rusqlite::Result<bool> {
    Ok(is_blocked(conn, a, b)? || is_blocked(conn, b, a)?)
}

pub fn set_block(conn: &Connection, blocker: UserId, blocked: UserId, on: bool) -> rusqlite::Result<()> {
    if on {
        conn.execute("INSERT OR IGNORE INTO dm_blocks (blocker_id, blocked_id, created_at_ms) VALUES (?, ?, ?)", params![blocker, blocked, now_ms()])?;
    } else {
        conn.execute("DELETE FROM dm_blocks WHERE blocker_id = ? AND blocked_id = ?", params![blocker, blocked])?;
    }
    Ok(())
}

/// The two people of a conversation as everybody sees them now (role, picture, display name).
struct Pair {
    lo: User,
    hi: User,
}

impl Pair {
    fn load(conn: &Connection, c: &ConvRow, owner: &str) -> rusqlite::Result<Pair> {
        let user = |id: UserId| -> rusqlite::Result<User> {
            Ok(db::get_user(conn, id)?.map(|r| r.user(owner)).unwrap_or_else(|| User::new(id, format!("#{id}"))))
        };
        Ok(Pair { lo: user(c.lo)?, hi: user(c.hi)? })
    }

    fn get(&self, id: UserId) -> User {
        if id == self.lo.id { self.lo.clone() } else { self.hi.clone() }
    }
}

const MSG_COLS: &str = "id, dm_id, author_id, kind, body, call_secs, created_at_ms, reply_to, edited_at_ms, pinned";

fn msg_row(pair: &Pair) -> impl Fn(&rusqlite::Row) -> rusqlite::Result<DmMessage> + '_ {
    move |r| {
        Ok(DmMessage {
            id: r.get(0)?,
            dm_id: r.get(1)?,
            author: pair.get(r.get(2)?),
            kind: DmMessageKind::from_wire(&r.get::<_, String>(3)?),
            content: r.get(4)?,
            call_secs: r.get::<_, i64>(5)?.clamp(0, u32::MAX as i64) as u32,
            created_at_ms: r.get(6)?,
            attachments: Vec::new(),
            // (A placeholder until `chat::fill_dm_lines`.)
            reply: r.get::<_, Option<DmMessageId>>(7)?.map(|id| ReplyRef::gone(MessageId(id.into_inner()))),
            reactions: Vec::new(),
            edited_at_ms: r.get(8)?,
            pinned: r.get::<_, i64>(9)? != 0,
        })
    }
}

/// One DM line as history shows it (attachments, quote, reactions), or `None`.
fn full_line(conn: &Connection, id: i64, pair: &Pair, owner: &str) -> rusqlite::Result<Option<DmMessage>> {
    let Some(mut m) = conn.query_row(&format!("SELECT {MSG_COLS} FROM dm_messages WHERE id = ?"), [id], msg_row(pair)).optional()? else {
        return Ok(None);
    };
    crate::attachments::fill_dm_messages(conn, std::slice::from_mut(&mut m))?;
    crate::chat::fill_dm_lines(conn, std::slice::from_mut(&mut m), owner)?;
    Ok(Some(m))
}

/// Add a line (a message, or a call line written by the hub) and move the conversation up; the
/// author has read their own line.
pub fn insert_line(conn: &mut Connection, c: &ConvRow, author: UserId, kind: DmMessageKind, body: &str, call_secs: u32, owner: &str) -> rusqlite::Result<DmMessage> {
    insert_line_with(conn, c, author, kind, body, call_secs, owner, &[], None).map(|r| r.expect("no attachments to check"))
}

/// [`insert_line`] with images: `attachments` must be the author's pending uploads (checked in the
/// same transaction); the stored text gets the `[imagem]` marker. `reply_to` must be a text line of
/// the same conversation, otherwise the line is not a reply.
#[allow(clippy::too_many_arguments)]
pub fn insert_line_with(
    conn: &mut Connection,
    c: &ConvRow,
    author: UserId,
    kind: DmMessageKind,
    body: &str,
    call_secs: u32,
    owner: &str,
    attachments: &[AttachmentId],
    reply_to: Option<DmMessageId>,
) -> rusqlite::Result<Result<DmMessage, crate::attachments::LinkError>> {
    let tx = conn.transaction()?;
    if let Err(e) = crate::attachments::check_pending(&tx, author, attachments)? {
        return Ok(Err(e));
    }
    let reply = crate::chat::resolve_dm_reply(&tx, c.id, reply_to, owner)?;
    let (images, clips) = crate::attachments::count_kinds(&tx, attachments)?;
    let body = &with_markers(body, images, clips);
    let now = now_ms();
    // A fresh id: a deleted line's id never comes back (read pointers and the apps' caches use it).
    let id = crate::ids::insert_with(&tx, crate::ids::Seq::DmMessages, |id| {
        tx.execute(
            "INSERT INTO dm_messages (id, dm_id, author_id, kind, format, body, call_secs, created_at_ms, reply_to) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![id, c.id, author, kind.wire_name(), FORMAT_PLAIN, body, call_secs as i64, now, reply.as_ref().map(|r| r.id)],
        )?;
        Ok(id)
    })?;
    let side = if author == c.lo { "lo_read_id" } else { "hi_read_id" };
    // v2.1: a new line brings the conversation back into both people's lists.
    tx.execute(
        &format!("UPDATE dm_conversations SET last_activity_ms = ?, {side} = MAX({side}, ?), lo_closed = 0, hi_closed = 0 WHERE id = ?"),
        params![now, id, c.id],
    )?;
    let pair = Pair::load(&tx, c, owner)?;
    let linked = crate::attachments::link(&tx, attachments, crate::attachments::Owner::Dm(Some(DmMessageId(id))))?;
    let msg = DmMessage { id: DmMessageId(id), dm_id: c.id, author: pair.get(author), content: body.to_string(), created_at_ms: now, kind, call_secs, attachments: linked, reply, reactions: Vec::new(), edited_at_ms: None, pinned: false };
    tx.commit()?;
    Ok(Ok(msg))
}

/// Newest first; `before` is an exclusive id cursor. Lines erased for `me` by "Excluir
/// conversa" (v2.2: id up to `cleared_of(me)`) are not returned.
pub fn list_lines(conn: &Connection, c: &ConvRow, me: UserId, before: Option<DmMessageId>, limit: i64, owner: &str) -> rusqlite::Result<Vec<DmMessage>> {
    let pair = Pair::load(conn, c, owner)?;
    let cleared = c.cleared_of(me).into_inner();
    let mut st = conn.prepare(&format!("SELECT {MSG_COLS} FROM dm_messages WHERE dm_id = ?1 AND id > ?2 AND id < ?3 ORDER BY id DESC LIMIT ?4"))?;
    let rows = st.query_map(params![c.id, cleared, before.map(|b| b.into_inner()).unwrap_or(i64::MAX), limit], msg_row(&pair))?;
    let mut lines = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    crate::attachments::fill_dm_messages(conn, &mut lines)?;
    crate::chat::fill_dm_lines(conn, &mut lines, owner)?;
    Ok(lines)
}

/// The pinned text lines of a conversation, newest pin first (at most [`PINS_MAX`]); pins erased
/// for `me` are left out.
fn pinned_lines(conn: &Connection, c: &ConvRow, me: UserId, owner: &str) -> rusqlite::Result<Vec<DmMessage>> {
    let pair = Pair::load(conn, c, owner)?;
    let cleared = c.cleared_of(me).into_inner();
    let mut st = conn.prepare(&format!("SELECT {MSG_COLS} FROM dm_messages WHERE dm_id = ?1 AND pinned = 1 AND id > ?2 ORDER BY pinned_at_ms DESC, id DESC"))?;
    let mut lines = st.query_map(params![c.id, cleared], msg_row(&pair))?.collect::<rusqlite::Result<Vec<_>>>()?;
    crate::attachments::fill_dm_messages(conn, &mut lines)?;
    crate::chat::fill_dm_lines(conn, &mut lines, owner)?;
    Ok(lines)
}

/// What a DM edit did.
#[derive(Debug)]
enum DmEdited {
    NoMessage,
    NotMine,
    NotText,
    Done(Box<DmMessage>),
}

/// What a DM pin request did.
#[derive(Debug)]
enum DmPinned {
    NoMessage,
    TooMany,
    Unchanged(Box<DmMessage>),
    Changed(Box<DmMessage>),
}

/// Replace the text of DM text line `id` of conversation `c` in one transaction: the
/// `[imagem]` / `[clipe]` markers come back from the attachments already linked to it, and
/// `edited_at_ms` moves to now.
fn edit_line(conn: &mut Connection, c: &ConvRow, id: i64, me: UserId, caption: &str, owner: &str) -> rusqlite::Result<DmEdited> {
    let tx = conn.transaction()?;
    let found: Option<(UserId, String)> = tx
        .query_row("SELECT author_id, kind FROM dm_messages WHERE id = ? AND dm_id = ?", params![id, c.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((author, kind)) = found else { return Ok(DmEdited::NoMessage) };
    if author != me {
        return Ok(DmEdited::NotMine);
    }
    if !DmMessageKind::from_wire(&kind).is_text() {
        return Ok(DmEdited::NotText);
    }
    let (images, clips): (i64, i64) = tx.query_row(
        "SELECT COALESCE(SUM(CASE WHEN duration_ms = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN duration_ms > 0 THEN 1 ELSE 0 END), 0)
         FROM attachments WHERE dm_message_id = ? AND uploader_id = ?",
        params![id, me],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let body = with_markers(caption, images.max(0) as usize, clips.max(0) as usize);
    tx.execute("UPDATE dm_messages SET body = ?, edited_at_ms = ? WHERE id = ?", params![body, now_ms(), id])?;
    let pair = Pair::load(&tx, c, owner)?;
    let Some(message) = full_line(&tx, id, &pair, owner)? else { return Ok(DmEdited::NoMessage) };
    tx.commit()?;
    Ok(DmEdited::Done(Box::new(message)))
}

/// Pin (`want: true`) or unpin a text line of the conversation (either of the two; at most
/// [`PINS_MAX`] pinned lines per conversation). Idempotent.
fn set_pin(conn: &mut Connection, c: &ConvRow, id: i64, want: bool, owner: &str) -> rusqlite::Result<DmPinned> {
    let tx = conn.transaction()?;
    let found: Option<bool> = tx
        .query_row("SELECT pinned FROM dm_messages WHERE id = ? AND dm_id = ? AND kind = 'text'", params![id, c.id], |r| Ok(r.get::<_, i64>(0)? != 0))
        .optional()?;
    let Some(pinned) = found else { return Ok(DmPinned::NoMessage) };
    let pair = Pair::load(&tx, c, owner)?;
    if pinned == want {
        let Some(message) = full_line(&tx, id, &pair, owner)? else { return Ok(DmPinned::NoMessage) };
        return Ok(DmPinned::Unchanged(Box::new(message)));
    }
    if want {
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM dm_messages WHERE dm_id = ? AND pinned = 1 AND id != ?", params![c.id, id], |r| r.get(0))?;
        if count >= PINS_MAX as i64 {
            return Ok(DmPinned::TooMany);
        }
    }
    tx.execute("UPDATE dm_messages SET pinned = ?, pinned_at_ms = ? WHERE id = ?", params![want as i64, want.then(now_ms), id])?;
    let Some(message) = full_line(&tx, id, &pair, owner)? else { return Ok(DmPinned::NoMessage) };
    tx.commit()?;
    Ok(DmPinned::Changed(Box::new(message)))
}

/// The conversation as `me` sees it.
fn view(conn: &Connection, c: &ConvRow, me: UserId, owner: &str) -> rusqlite::Result<DmConversation> {
    let pair = Pair::load(conn, c, owner)?;
    let cleared = c.cleared_of(me).into_inner();
    let mut last_message = conn
        .query_row(&format!("SELECT {MSG_COLS} FROM dm_messages WHERE dm_id = ? AND id > ? ORDER BY id DESC LIMIT 1"), params![c.id, cleared], msg_row(&pair))
        .optional()?;
    if let Some(m) = last_message.as_mut() {
        crate::attachments::fill_dm_messages(conn, std::slice::from_mut(m))?;
        crate::chat::fill_dm_lines(conn, std::slice::from_mut(m), owner)?;
    }
    let read = c.read_of(me);
    let unread: i64 = conn.query_row(
        "SELECT COUNT(*) FROM dm_messages WHERE dm_id = ? AND id > ? AND id > ? AND author_id != ?",
        params![c.id, read, cleared, me],
        |r| r.get(0),
    )?;
    let peer = c.peer_of(me);
    Ok(DmConversation {
        id: c.id,
        peer: pair.get(peer),
        last_message,
        last_activity_ms: c.last_activity_ms,
        unread: unread.clamp(0, u32::MAX as i64) as u32,
        read_up_to: read,
        blocked: is_blocked(conn, me, peer)?,
    })
}

// ---------------------------------------------------------------- shared checks

fn not_found() -> ApiErr {
    ApiErr::new(StatusCode::NOT_FOUND, "conversation not found")
}

pub fn blocked_err() -> ApiErr {
    ApiErr::new(StatusCode::FORBIDDEN, ERR_DM_BLOCKED)
}

/// The conversation `id` if `me` is one of its two people; `404` otherwise (whoever asks, any role).
pub async fn conversation_of(s: &AppState, me: UserId, id: DmId) -> Result<ConvRow, ApiErr> {
    match s.db.call(move |c| get_conv(c, id)).await? {
        Some(c) if c.has(me) => Ok(c),
        _ => Err(not_found()),
    }
}

async fn user_row(s: &AppState, id: UserId) -> Result<UserRow, ApiErr> {
    s.db.call(move |c| db::get_user(c, id)).await?.ok_or_else(|| ApiErr::new(StatusCode::NOT_FOUND, "user not found"))
}

/// Tell the two people of `c` (and nobody else).
pub fn tell_both(s: &AppState, c: &ConvRow, ev: &ServerEvent) {
    s.send_to_many(&c.members(), ev);
}

/// Write a line and tell both people about it.
pub async fn add_line(s: &AppState, c: &ConvRow, author: UserId, kind: DmMessageKind, body: String, call_secs: u32) -> Result<DmMessage, ApiErr> {
    let (conv, owner) = (c.clone(), s.owner());
    let message = s.db.call(move |db| insert_line(db, &conv, author, kind, &body, call_secs, &owner)).await?;
    tell_both(s, c, &ServerEvent::DmMessageCreated { message: message.clone() });
    Ok(message)
}

// ---------------------------------------------------------------- handlers

/// `GET /api/dms`
async fn list(State(s): State<AppState>, AuthUser(me): AuthUser) -> ApiResult<Vec<DmConversation>> {
    let owner = s.owner();
    let list = s
        .db
        .call(move |c| {
            let convs = my_convs(c, me.id)?;
            convs.iter().map(|conv| view(c, conv, me.id, &owner)).collect::<rusqlite::Result<Vec<_>>>()
        })
        .await?;
    Ok(Json(list))
}

/// `GET /api/dms/people`: everybody but me, by name.
async fn people(State(s): State<AppState>, AuthUser(me): AuthUser) -> ApiResult<Vec<User>> {
    let owner = s.owner();
    let rows = s.db.call(|c| db::list_users(c)).await?;
    Ok(Json(rows.into_iter().filter(|r| r.id != me.id).map(|r| r.user(&owner)).collect()))
}

/// `POST /api/dms/{user_id}`: my conversation with that person (created if needed).
async fn open(State(s): State<AppState>, AuthUser(me): AuthUser, Path(other): Path<UserId>) -> ApiResult<DmConversation> {
    if other == me.id {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, "that is you"));
    }
    user_row(&s, other).await?;
    let owner = s.owner();
    let conv = s
        .db
        .call(move |c| {
            let row = open_conv(c, me.id, other, me.id)?;
            view(c, &row, me.id, &owner)
        })
        .await?;
    tracing::info!(user = %me.username, dm = %conv.id, "dm opened");
    Ok(Json(conv))
}

#[derive(Deserialize)]
struct PageQuery {
    before: Option<DmMessageId>,
    limit: Option<i64>,
}

/// `GET /api/dms/{id}/messages?before=&limit=`
async fn messages(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>, Query(q): Query<PageQuery>) -> ApiResult<Vec<DmMessage>> {
    let conv = conversation_of(&s, me.id, id).await?;
    let limit = q.limit.unwrap_or(50).clamp(1, DM_PAGE_MAX as i64);
    let owner = s.owner();
    Ok(Json(s.db.call(move |c| list_lines(c, &conv, me.id, q.before, limit, &owner)).await?))
}

/// `POST /api/dms/{id}/messages`
async fn send(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>, body: Result<Json<DmSendRequest>, JsonRejection>) -> ApiResult<DmMessage> {
    let Json(req) = body?;
    let conv = conversation_of(&s, me.id, id).await?;
    let content = req.content.trim().to_string();
    let n = content.chars().count();
    if (n == 0 && req.attachments.is_empty()) || n > DM_MESSAGE_MAX_CHARS {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, format!("message must be 1-{DM_MESSAGE_MAX_CHARS} characters")));
    }
    let (a, b) = (me.id, conv.peer_of(me.id));
    if s.db.call(move |c| blocked_between(c, a, b)).await? {
        return Err(blocked_err());
    }
    // The same bucket as the channels: ~5 messages a second per person, wherever they go.
    if !s.allow_message(me.id) {
        return Err(ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "rate limited: slow down"));
    }
    let (c2, owner, me_id, ids, reply_to) = (conv.clone(), s.owner(), me.id, req.attachments.clone(), req.reply_to);
    let message = s
        .db
        .call(move |db| insert_line_with(db, &c2, me_id, DmMessageKind::Text, &content, 0, &owner, &ids, reply_to))
        .await?
        .map_err(crate::attachments::link_err)?;
    tell_both(&s, &conv, &ServerEvent::DmMessageCreated { message: message.clone() });
    Ok(Json(message))
}

/// `POST /api/dms/{id}/messages/{message_id}/delete`: only my own messages (call lines stay).
async fn delete(State(s): State<AppState>, AuthUser(me): AuthUser, Path((id, message_id)): Path<(DmId, DmMessageId)>) -> ApiResult<OkResponse> {
    let conv = conversation_of(&s, me.id, id).await?;
    let found = s
        .db
        .call(move |c| {
            c.query_row("SELECT author_id, kind FROM dm_messages WHERE id = ? AND dm_id = ?", params![message_id, id], |r| {
                Ok((r.get::<_, UserId>(0)?, DmMessageKind::from_wire(&r.get::<_, String>(1)?)))
            })
            .optional()
        })
        .await?;
    let Some((author, kind)) = found else {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "message not found"));
    };
    if author != me.id || !kind.is_text() {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, "only your own messages"));
    }
    let dir = s.attachments.dir.clone();
    s.db
        .call(move |c| {
            crate::attachments::unlink_dm_message(c, message_id)?;
            c.execute("DELETE FROM dm_messages WHERE id = ?", [message_id])?;
            crate::attachments::collect_garbage(c, &dir)
        })
        .await?;
    tell_both(&s, &conv, &ServerEvent::DmMessageDeleted { dm_id: id, message_id });
    Ok(Json(OkResponse { ok: true }))
}

/// `POST /api/dms/{id}/messages/{message_id}/reactions`: a reaction on a text line of my
/// conversation (not while either of us blocked the other). Only the two people are told.
async fn react(
    State(s): State<AppState>,
    AuthUser(me): AuthUser,
    Path((id, message_id)): Path<(DmId, DmMessageId)>,
    body: Result<Json<ReactionRequest>, JsonRejection>,
) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    let conv = conversation_of(&s, me.id, id).await?;
    let emoji = crate::chat::check_request(&s, me.id, &req)?;
    if !crate::emoji::exists(&s, &emoji).await? {
        return Err(crate::emoji::unknown());
    }
    let (a, b) = (me.id, conv.peer_of(me.id));
    if s.db.call(move |c| blocked_between(c, a, b)).await? {
        return Err(blocked_err());
    }
    let (e, add, me_id) = (emoji.clone(), req.add, me.id);
    let t = s
        .db
        .call(move |c| {
            let text_line = c.query_row("SELECT 1 FROM dm_messages WHERE id = ? AND dm_id = ? AND kind = 'text'", params![message_id, id], |_| Ok(())).optional()?.is_some();
            if !text_line {
                return Ok(crate::chat::Toggled::NoMessage);
            }
            crate::chat::toggle(c, true, *message_id, me_id, &e, add)
        })
        .await?;
    if let Some(err) = crate::chat::toggled_err(t) {
        return Err(err);
    }
    if t == crate::chat::Toggled::Changed {
        tell_both(&s, &conv, &ServerEvent::DmReactionChanged { dm_id: id, message_id, emoji, user_id: me.id, added: add });
    }
    Ok(Json(OkResponse { ok: true }))
}

/// `POST /api/dms/{id}/messages/{message_id}/edit`: the author replaces the text of their own
/// text line (v2.1; not while either of us blocked the other).
async fn edit(
    State(s): State<AppState>,
    AuthUser(me): AuthUser,
    Path((id, message_id)): Path<(DmId, DmMessageId)>,
    body: Result<Json<DmEditRequest>, JsonRejection>,
) -> ApiResult<DmMessage> {
    let Json(req) = body?;
    let conv = conversation_of(&s, me.id, id).await?;
    let caption = req.content.trim().to_string();
    let n = caption.chars().count();
    if n == 0 || n > DM_MESSAGE_MAX_CHARS {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, format!("message must be 1-{DM_MESSAGE_MAX_CHARS} characters")));
    }
    if !s.allow_message(me.id) {
        return Err(ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "rate limited: slow down"));
    }
    let (a, b) = (me.id, conv.peer_of(me.id));
    if s.db.call(move |c| blocked_between(c, a, b)).await? {
        return Err(blocked_err());
    }
    let (c2, owner, me_id, mid) = (conv.clone(), s.owner(), me.id, message_id.into_inner());
    match s.db.call(move |db| edit_line(db, &c2, mid, me_id, &caption, &owner)).await? {
        DmEdited::NoMessage => Err(ApiErr::new(StatusCode::NOT_FOUND, "message not found")),
        DmEdited::NotMine => Err(ApiErr::new(StatusCode::FORBIDDEN, "only your own messages")),
        DmEdited::NotText => Err(ApiErr::new(StatusCode::BAD_REQUEST, "only text messages can be edited")),
        DmEdited::Done(message) => {
            tell_both(&s, &conv, &ServerEvent::DmMessageEdited { message: (*message).clone() });
            Ok(Json(*message))
        }
    }
}

/// `POST /api/dms/{id}/messages/{message_id}/pin`: pin or unpin a text line of the conversation
/// (v2.1: either of the two; at most [`PINS_MAX`] pinned lines).
async fn pin(
    State(s): State<AppState>,
    AuthUser(me): AuthUser,
    Path((id, message_id)): Path<(DmId, DmMessageId)>,
    body: Result<Json<DmPinRequest>, JsonRejection>,
) -> ApiResult<DmMessage> {
    let Json(req) = body?;
    let conv = conversation_of(&s, me.id, id).await?;
    let (a, b) = (me.id, conv.peer_of(me.id));
    if s.db.call(move |c| blocked_between(c, a, b)).await? {
        return Err(blocked_err());
    }
    let (c2, owner, mid) = (conv.clone(), s.owner(), message_id.into_inner());
    match s.db.call(move |db| set_pin(db, &c2, mid, req.pinned, &owner)).await? {
        DmPinned::NoMessage => Err(ApiErr::new(StatusCode::NOT_FOUND, "message not found")),
        DmPinned::TooMany => Err(ApiErr::new(StatusCode::CONFLICT, ERR_TOO_MANY_PINS)),
        DmPinned::Unchanged(message) => Ok(Json(*message)),
        DmPinned::Changed(message) => {
            tell_both(&s, &conv, &ServerEvent::DmMessagePinned { dm_id: id, message_id, pinned: message.pinned });
            Ok(Json(*message))
        }
    }
}

/// `GET /api/dms/{id}/pins`: the pinned text lines of the conversation, newest pin first.
async fn pins(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>) -> ApiResult<Vec<DmMessage>> {
    let conv = conversation_of(&s, me.id, id).await?;
    let owner = s.owner();
    Ok(Json(s.db.call(move |c| pinned_lines(c, &conv, me.id, &owner)).await?))
}

/// `POST /api/dms/{id}/close`: hide the conversation from my list until a new line arrives or
/// I open it again (v2.1; the other person's list is untouched).
async fn close(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>) -> ApiResult<OkResponse> {
    let conv = conversation_of(&s, me.id, id).await?;
    let side = if me.id == conv.lo { "lo_closed" } else { "hi_closed" };
    s.db.call(move |c| c.execute(&format!("UPDATE dm_conversations SET {side} = 1 WHERE id = ?"), [id]).map(|_| ())).await?;
    Ok(Json(OkResponse { ok: true }))
}

/// `POST /api/dms/{id}/delete`: erase the conversation on my side (v2.2). Every line up to now
/// leaves my view (history, pins, preview, unread), the conversation leaves my list until a new
/// line arrives or I open it again, and the other person's side is untouched. No event: only my
/// own state changes (like `close`).
async fn delete_conversation(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>) -> ApiResult<OkResponse> {
    let conv = conversation_of(&s, me.id, id).await?;
    let (clear_col, read_col, closed_col) = if me.id == conv.lo {
        ("lo_cleared_id", "lo_read_id", "lo_closed")
    } else {
        ("hi_cleared_id", "hi_read_id", "hi_closed")
    };
    s.db.call(move |c| {
        let tx = c.transaction()?;
        let up_to: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM dm_messages WHERE dm_id = ?", [id], |r| r.get(0))?;
        tx.execute(
            &format!(
                "UPDATE dm_conversations SET {clear_col} = MAX({clear_col}, ?1), {read_col} = MAX({read_col}, ?1), {closed_col} = 1 WHERE id = ?2"
            ),
            params![up_to, id],
        )?;
        tx.commit()
    })
    .await?;
    tracing::info!(user = %me.username, dm = %id, "dm deleted for one side");
    Ok(Json(OkResponse { ok: true }))
}

/// `POST /api/dms/{id}/read`: my read pointer moves forward (never back, never past the end).
async fn read(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<DmId>, body: Result<Json<DmReadRequest>, JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    let conv = conversation_of(&s, me.id, id).await?;
    let side = if me.id == conv.lo { "lo_read_id" } else { "hi_read_id" };
    let up_to = s
        .db
        .call(move |c| {
            let last: i64 = c.query_row("SELECT COALESCE(MAX(id), 0) FROM dm_messages WHERE dm_id = ?", [id], |r| r.get(0))?;
            let to = req.up_to.clamp(DmMessageId(0), DmMessageId(last));
            c.execute(&format!("UPDATE dm_conversations SET {side} = MAX({side}, ?) WHERE id = ?"), params![to, id])?;
            c.query_row(&format!("SELECT {side} FROM dm_conversations WHERE id = ?"), [id], |r| r.get::<_, i64>(0))
        })
        .await?;
    s.send_to(me.id, &ServerEvent::DmRead { dm_id: id, up_to: DmMessageId(up_to) });
    Ok(Json(OkResponse { ok: true }))
}

/// `POST /api/dms/blocks/{user_id}`: block (or unblock) someone. Blocking also ends a call with them.
async fn block(State(s): State<AppState>, AuthUser(me): AuthUser, Path(other): Path<UserId>, body: Result<Json<DmBlockRequest>, JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    if other == me.id {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, "that is you"));
    }
    user_row(&s, other).await?;
    let me_id = me.id;
    s.db.call(move |c| set_block(c, me_id, other, req.blocked)).await?;
    tracing::info!(user = %me.username, other = %other, blocked = req.blocked, "dm block changed");
    if req.blocked {
        crate::calls::end_between(&s, me.id, other).await;
    }
    Ok(Json(OkResponse { ok: true }))
}

/// The LiveKit address for a call token (the same host the client used for the hub).
pub fn livekit_url(s: &AppState, headers: &HeaderMap) -> String {
    crate::api::livekit_url(headers, &s.cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL UNIQUE COLLATE NOCASE, created_at_ms INTEGER NOT NULL);
             INSERT INTO users (username, created_at_ms) VALUES ('a', 1), ('b', 1), ('c', 1);",
        )
        .unwrap();
        init(&c).unwrap();
        init(&c).unwrap(); // idempotent
        c
    }

    #[test]
    fn one_conversation_per_pair_whoever_opens_it() {
        let c = mem();
        let x = open_conv(&c, UserId(2), UserId(1), UserId(2)).unwrap();
        let y = open_conv(&c, UserId(1), UserId(2), UserId(1)).unwrap();
        assert_eq!(x.id, y.id);
        assert_eq!((x.lo, x.hi), (UserId(1), UserId(2)));
        assert!(x.has(UserId(1)) && x.has(UserId(2)) && !x.has(UserId(3)));
        assert_eq!(x.peer_of(UserId(1)), UserId(2));
        let z = open_conv(&c, UserId(1), UserId(3), UserId(1)).unwrap();
        assert_ne!(z.id, x.id);
    }

    #[test]
    fn an_empty_conversation_is_listed_only_for_whoever_opened_it() {
        let c = mem();
        open_conv(&c, UserId(1), UserId(2), UserId(1)).unwrap();
        assert_eq!(my_convs(&c, UserId(1)).unwrap().len(), 1);
        assert!(my_convs(&c, UserId(2)).unwrap().is_empty());
        assert!(my_convs(&c, UserId(3)).unwrap().is_empty());
    }

    #[test]
    fn blocks_go_one_way_and_undo() {
        let c = mem();
        set_block(&c, UserId(1), UserId(2), true).unwrap();
        set_block(&c, UserId(1), UserId(2), true).unwrap();
        assert!(is_blocked(&c, UserId(1), UserId(2)).unwrap() && !is_blocked(&c, UserId(2), UserId(1)).unwrap());
        assert!(blocked_between(&c, UserId(2), UserId(1)).unwrap());
        set_block(&c, UserId(1), UserId(2), false).unwrap();
        assert!(!blocked_between(&c, UserId(1), UserId(2)).unwrap());
    }

    #[test]
    fn closing_hiding_editing_and_pinning_lines() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::Db::open(&dir.path().join("t.db")).unwrap();
        db.call_now(|c| {
            c.execute("INSERT INTO users (username, created_at_ms) VALUES ('a', 1), ('b', 2)", [])?;
            let conv = open_conv(c, UserId(1), UserId(2), UserId(1))?;
            let first = insert_line(c, &conv, UserId(1), DmMessageKind::Text, "oi", 0, "owner")?;
            // Closing hides the conversation from my list only; opening it again (or a new line) brings it back.
            c.execute("UPDATE dm_conversations SET lo_closed = 1 WHERE id = ?", [conv.id])?;
            assert!(my_convs(c, UserId(1))?.is_empty());
            assert_eq!(my_convs(c, UserId(2))?.len(), 1);
            assert_eq!(open_conv(c, UserId(1), UserId(2), UserId(1))?.id, conv.id);
            assert_eq!(my_convs(c, UserId(1))?.len(), 1);
            c.execute("UPDATE dm_conversations SET lo_closed = 1, hi_closed = 1 WHERE id = ?", [conv.id])?;
            assert!(my_convs(c, UserId(1))?.is_empty() && my_convs(c, UserId(2))?.is_empty());
            insert_line(c, &conv, UserId(2), DmMessageKind::Text, "voltei", 0, "owner")?;
            assert_eq!((my_convs(c, UserId(1))?.len(), my_convs(c, UserId(2))?.len()), (1, 1));

            // Edit: author only, text only, stamped, and the markers come back from the linked attachments.
            assert!(matches!(edit_line(c, &conv, first.id.into_inner(), UserId(2), "minha?", "owner")?, DmEdited::NotMine));
            assert!(matches!(edit_line(c, &conv, 9999, UserId(1), "x", "owner")?, DmEdited::NoMessage));
            let call = insert_line(c, &conv, UserId(1), DmMessageKind::CallMissed, "", 0, "owner")?;
            assert!(matches!(edit_line(c, &conv, call.id.into_inner(), UserId(1), "x", "owner")?, DmEdited::NotText));
            c.execute(
                "INSERT INTO attachments (id, uploader_id, blob_hash, mime, size, width, height, thumb_w, thumb_h, dm_message_id, created_at_ms, duration_ms)
                 VALUES (900, 1, 'h', 'image/png', 1, 1, 1, 1, 1, ?, 1, 0)",
                [first.id.into_inner()],
            )?;
            let DmEdited::Done(m) = edit_line(c, &conv, first.id.into_inner(), UserId(1), "oi editado", "owner")? else { panic!("edit failed") };
            assert_eq!((m.content.as_str(), m.edited_at_ms.is_some(), m.pinned), ("oi editado\n[imagem]", true, false));
            assert_eq!(m.attachments.len(), 1, "the linked image stays on the line");

            // Pins: text only, idempotent, newest pin first, at most PINS_MAX.
            assert!(matches!(set_pin(c, &conv, call.id.into_inner(), true, "owner")?, DmPinned::NoMessage));
            let DmPinned::Changed(m) = set_pin(c, &conv, first.id.into_inner(), true, "owner")? else { panic!("pin failed") };
            assert!(m.pinned);
            assert!(matches!(set_pin(c, &conv, first.id.into_inner(), true, "owner")?, DmPinned::Unchanged(_)));
            let mut text_ids = vec![first.id];
            for i in 0..PINS_MAX {
                text_ids.push(insert_line(c, &conv, UserId(2), DmMessageKind::Text, &format!("p{i}"), 0, "owner")?.id);
            }
            // first + 50 lines: one over the cap. Pin lines 1..=49 of the new ones (total PINS_MAX).
            for id in &text_ids[1..PINS_MAX] {
                assert!(matches!(set_pin(c, &conv, id.into_inner(), true, "owner")?, DmPinned::Changed(_)));
            }
            assert_eq!(pinned_lines(c, &conv, UserId(1), "owner")?.len(), PINS_MAX);
            let over = text_ids[PINS_MAX];
            assert!(matches!(set_pin(c, &conv, over.into_inner(), true, "owner")?, DmPinned::TooMany));
            // Unpinning frees a slot; the list is newest pin first (and the unpinned one is gone).
            assert!(matches!(set_pin(c, &conv, first.id.into_inner(), false, "owner")?, DmPinned::Changed(m) if !m.pinned));
            assert!(matches!(set_pin(c, &conv, over.into_inner(), true, "owner")?, DmPinned::Changed(_)));
            let pins = pinned_lines(c, &conv, UserId(1), "owner")?;
            assert_eq!(pins.len(), PINS_MAX);
            assert_eq!(pins[0].id, over, "the newest pin comes first");
            assert!(pins.iter().all(|p| p.pinned && p.id != first.id));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn deleting_hides_old_lines_only_for_my_side() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::Db::open(&dir.path().join("t.db")).unwrap();
        db.call_now(|c| {
            c.execute("INSERT INTO users (username, created_at_ms) VALUES ('a', 1), ('b', 2)", [])?;
            let conv = open_conv(c, UserId(1), UserId(2), UserId(1))?;
            let old = insert_line(c, &conv, UserId(1), DmMessageKind::Text, "antiga", 0, "owner")?;
            let _ = set_pin(c, &conv, old.id.into_inner(), true, "owner")?;
            // The same UPDATE as `POST /api/dms/{id}/delete` for UserId(1).
            let up_to: i64 = c.query_row("SELECT COALESCE(MAX(id), 0) FROM dm_messages WHERE dm_id = ?", [conv.id], |r| r.get(0))?;
            c.execute(
                "UPDATE dm_conversations SET lo_cleared_id = MAX(lo_cleared_id, ?1), lo_read_id = MAX(lo_read_id, ?1), lo_closed = 1 WHERE id = ?2",
                params![up_to, conv.id],
            )?;
            let mine = get_conv(c, conv.id)?.unwrap();
            assert!(my_convs(c, UserId(1))?.is_empty(), "erased: out of my list");
            assert_eq!(my_convs(c, UserId(2))?.len(), 1, "their list is untouched");
            assert!(list_lines(c, &mine, UserId(1), None, 50, "owner")?.is_empty());
            assert!(pinned_lines(c, &mine, UserId(1), "owner")?.is_empty());
            let v1 = view(c, &mine, UserId(1), "owner")?;
            assert_eq!((v1.last_message.is_none(), v1.unread), (true, 0));
            let v2 = view(c, &mine, UserId(2), "owner")?;
            assert_eq!((v2.last_message.as_ref().map(|m| m.id), v2.unread), (Some(old.id), 1), "their preview and unread are untouched");
            assert_eq!(list_lines(c, &mine, UserId(2), None, 50, "owner")?.len(), 1);
            assert_eq!(pinned_lines(c, &mine, UserId(2), "owner")?.len(), 1);
            // Opening it again brings it back, still empty on my side.
            let reopened = open_conv(c, UserId(1), UserId(2), UserId(1))?;
            assert_eq!(my_convs(c, UserId(1))?.len(), 1);
            assert!(list_lines(c, &reopened, UserId(1), None, 50, "owner")?.is_empty());
            // A new line comes back to both; I see only the new one, unread.
            let new = insert_line(c, &reopened, UserId(2), DmMessageKind::Text, "nova", 0, "owner")?;
            let mine = get_conv(c, conv.id)?.unwrap();
            let list = list_lines(c, &mine, UserId(1), None, 50, "owner")?;
            assert_eq!(list.iter().map(|m| m.id).collect::<Vec<_>>(), [new.id]);
            let v1 = view(c, &mine, UserId(1), "owner")?;
            assert_eq!((v1.last_message.as_ref().map(|m| m.id), v1.unread), (Some(new.id), 1));
            assert_eq!(list_lines(c, &mine, UserId(2), None, 50, "owner")?.len(), 2, "they still see everything");
            Ok(())
        })
        .unwrap();
    }
}
