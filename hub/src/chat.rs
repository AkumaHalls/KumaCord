//! Mentions, replies and reactions (v0.8), edits and pins (v2.1): storage, the checks on a new
//! message, and the reaction/edit/pin handlers. The wire contract is in `vox_proto::chat`.
//!
//! Storage (additive and idempotent, so a v0.7.0 hub still runs on a migrated file and simply
//! never reads any of it):
//! - `messages.mentions` (comma-separated user ids, `''` = none), `messages.mention_everyone` and
//!   `messages.reply_to`; `dm_messages.reply_to`. All with defaults, and older hubs' `INSERT`s name
//!   their columns, so they keep working.
//! - v2.1: `messages.edited_at_ms`, `messages.pinned` and `messages.pinned_at_ms` (the last one
//!   orders the pins list and is `NULL` while not pinned); `dm_messages` carries the same three
//!   column names in `dms::init`.
//! - `reactions` / `dm_reactions`: one row per (message, person, emoji). Triggers drop a message's
//!   reactions with it whichever hub deletes it (SQLite reuses the newest id after a delete, so a
//!   left-over row would land on somebody else's new message).
//!
//! History pages get their reply quotes and reactions with one query each per page (never one per
//! message).

use std::collections::HashMap;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use rusqlite::{params, Connection, OptionalExtension};
use vox_proto::*;

use crate::api::{ApiErr, AuthUser};
use crate::db;
use crate::state::AppState;
use crate::util::now_ms;

type ApiResult<T> = Result<Json<T>, ApiErr>;

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    for (table, column, decl) in [
        ("messages", "mentions", "TEXT NOT NULL DEFAULT ''"),
        ("messages", "mention_everyone", "INTEGER NOT NULL DEFAULT 0"),
        ("messages", "reply_to", "INTEGER"),
        ("messages", "edited_at_ms", "INTEGER"),
        ("messages", "pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("messages", "pinned_at_ms", "INTEGER"),
        ("dm_messages", "reply_to", "INTEGER"),
    ] {
        if !db::has_column(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS reactions (
            id INTEGER PRIMARY KEY,
            message_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            emoji TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            UNIQUE (message_id, user_id, emoji)
        );
        CREATE TABLE IF NOT EXISTS dm_reactions (
            id INTEGER PRIMARY KEY,
            message_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            emoji TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            UNIQUE (message_id, user_id, emoji)
        );
        CREATE TRIGGER IF NOT EXISTS reactions_follow_message AFTER DELETE ON messages
         BEGIN DELETE FROM reactions WHERE message_id = OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS reactions_follow_dm_message AFTER DELETE ON dm_messages
         BEGIN DELETE FROM dm_reactions WHERE message_id = OLD.id; END;",
    )
}

// ---------------------------------------------------------------- a new message

/// What a sender asked for besides the text.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub mentions: Vec<UserId>,
    pub reply_to: Option<MessageId>,
    pub reply_mention: bool,
    /// v1.9: the sender (whose text the hub cannot read) says it carries `@todos`. The permission
    /// check still applies below, so this only ever skips the text scan, never the bit.
    pub mention_everyone: bool,
    /// Who may see the channel right now (v0.9): only they can be mentioned. `None`: everybody
    /// (unit tests).
    pub access: Option<std::sync::Arc<crate::access::Rules>>,
}

impl Draft {
    fn may_see(&self, user: UserId, channel: ChannelId) -> bool {
        self.access.as_ref().is_none_or(|r| r.can_see(user, channel))
    }
}

/// What a new channel message really carries, after the checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub mentions: Vec<UserId>,
    pub everyone: bool,
    pub reply: Option<ReplyRef>,
}

pub fn mentions_column(ids: &[UserId]) -> String {
    ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

fn parse_mentions(s: &str) -> Vec<UserId> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

/// The checks on a new channel message by `author` (run inside its insert transaction):
/// - mentions: real people (not the author) whose `@username` or `@display name` is in the text,
///   at most [`MENTIONS_MAX`];
/// - `@todos` notifies everybody only for somebody with [`vox_proto::perm::MENTION_EVERYONE`]
///   (Discord's rule; the fixed Moderador ladder does not carry it on its own — the base role and
///   the custom roles do);
/// - v1.3: `@role` notifies the members of a mentionable custom role (or of any role, for a
///   caller with [`vox_proto::perm::MANAGE_ROLES`]), exactly like Discord's role mentions;
/// - the reply must be a message of the same channel (otherwise it is dropped), and with
///   `reply_mention` its author is mentioned too;
/// - (v0.9) only people who may see the channel are mentioned: in a private channel, nobody
///   without access is ever notified (nor gets the message: `@todos` reaches only the people the
///   message goes to).
pub fn resolve_channel(conn: &Connection, author: UserId, channel_id: ChannelId, caption: &str, draft: &Draft, owner: &str) -> rusqlite::Result<Resolved> {
    let mut out = Resolved::default();
    // v1.9: a sealed caption is opaque to the hub. Its mention list comes from the client (the
    // only side that can read it), still bounded, still filtered by "may see the channel".
    let sealed = vox_proto::is_sealed(caption);
    // v1.0.1: the senders refuse longer lists; this bounds the work (and the database lookups,
    // made while the hub's one connection is held) whatever the caller, and each id counts once.
    let mut looked: Vec<UserId> = Vec::new();
    for &id in draft.mentions.iter().take(MENTIONS_WIRE_MAX) {
        if out.mentions.len() >= MENTIONS_MAX {
            break;
        }
        if id == author || looked.contains(&id) || !draft.may_see(id, channel_id) {
            continue;
        }
        looked.push(id);
        let Some(row) = db::get_user(conn, id)? else { continue };
        let named = sealed || !find_mention(caption, &row.username).is_empty() || row.display_name.as_deref().is_some_and(|d| !find_mention(caption, d).is_empty());
        if named {
            out.mentions.push(id);
        }
    }
    // v1.3: the author's own effective mask decides `@todos` and role mentions.
    let mask = match db::get_user(conn, author)? {
        Some(row) => crate::perms::compose(row.effective_role(owner), db::everyone_allow(conn), db::custom_allow(conn, author)?),
        None => 0,
    };
    if draft.mention_everyone || has_everyone_mention(caption) {
        out.everyone = mask & vox_proto::perm::MENTION_EVERYONE != 0;
    }
    // Role mentions are text too: a sealed message cannot name a role, so it never notifies one.
    let any_role = !sealed && mask & vox_proto::perm::MANAGE_ROLES != 0;
    let roles: Vec<(i64, String, bool)> = {
        let mut st = conn.prepare("SELECT id, name, mentionable FROM custom_roles ORDER BY position, id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (role_id, name, mentionable) in roles {
        if out.mentions.len() >= MENTIONS_MAX {
            break;
        }
        if !(mentionable || any_role) || find_mention(caption, &name).is_empty() {
            continue;
        }
        let members: Vec<UserId> = {
            let mut st = conn.prepare("SELECT user_id FROM custom_role_members WHERE role_id = ?1 ORDER BY user_id")?;
            let rows = st.query_map([role_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in members {
            if out.mentions.len() >= MENTIONS_MAX {
                break;
            }
            if id != author && !out.mentions.contains(&id) && draft.may_see(id, channel_id) {
                out.mentions.push(id);
            }
        }
    }
    if let Some(to) = draft.reply_to {
        let same: Option<(ChannelId, UserId)> = conn.query_row("SELECT channel_id, user_id FROM messages WHERE id = ?", [to], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if let Some((_, original_author)) = same.filter(|(ch, _)| *ch == channel_id) {
            out.reply = reply_refs(conn, &[*to], false, owner)?.remove(&to).map(|(_, r)| r);
            if draft.reply_mention && original_author != author && !out.mentions.contains(&original_author) && draft.may_see(original_author, channel_id) {
                out.mentions.push(original_author);
            }
        }
    }
    Ok(out)
}

/// The reply of a new DM line: a text line of the same conversation, or nothing.
pub fn resolve_dm_reply(conn: &Connection, dm_id: DmId, reply_to: Option<DmMessageId>, owner: &str) -> rusqlite::Result<Option<ReplyRef>> {
    let Some(to) = reply_to else { return Ok(None) };
    let ok = conn
        .query_row("SELECT 1 FROM dm_messages WHERE id = ? AND dm_id = ? AND kind = 'text'", params![to, dm_id], |_| Ok(()))
        .optional()?
        .is_some();
    if !ok {
        return Ok(None);
    }
    Ok(reply_refs(conn, &[*to], true, owner)?.remove(&to).map(|(_, r)| r))
}

// ---------------------------------------------------------------- history pages

/// The quotes of these originals (`dm`: DM lines), one query, each with the channel (or DM) it
/// is in. Missing ones are not in the map.
fn reply_refs(conn: &Connection, ids: &[i64], dm: bool, owner: &str) -> rusqlite::Result<HashMap<i64, (i64, ReplyRef)>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let marks = vec!["?"; ids.len()].join(",");
    let sql = if dm {
        format!(
            "SELECT m.id, m.body, u.id, u.username, u.role, u.avatar_version, u.banner_version, u.display_name, u.badges,
                    (SELECT COUNT(*) FROM attachments a WHERE a.dm_message_id = m.id AND a.uploader_id = m.author_id AND a.duration_ms = 0),
                    (SELECT COUNT(*) FROM attachments a WHERE a.dm_message_id = m.id AND a.uploader_id = m.author_id AND a.duration_ms > 0),
                    m.dm_id, u.avatar_animated, u.banner_animated, u.deleted
             FROM dm_messages m JOIN users u ON u.id = m.author_id WHERE m.id IN ({marks})"
        )
    } else {
        format!(
            "SELECT m.id, m.content, u.id, u.username, u.role, u.avatar_version, u.banner_version, u.display_name, u.badges,
                    (SELECT COUNT(*) FROM attachments a WHERE a.message_id = m.id AND a.uploader_id = m.user_id AND a.duration_ms = 0),
                    (SELECT COUNT(*) FROM attachments a WHERE a.message_id = m.id AND a.uploader_id = m.user_id AND a.duration_ms > 0),
                    m.channel_id, u.avatar_animated, u.banner_animated, u.deleted
             FROM messages m JOIN users u ON u.id = m.user_id WHERE m.id IN ({marks})"
        )
    };
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
        let images = r.get::<_, i64>(9)?.clamp(0, u32::MAX as i64) as u32;
        let clips = r.get::<_, i64>(10)?.clamp(0, u32::MAX as i64) as u32;
        let content: String = r.get(1)?;
        let quote = ReplyRef {
            id: r.get(0)?,
            author: Some(db::display_user(r.get(2)?, r.get(3)?, &r.get::<_, String>(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get::<_, i64>(8)?.max(0) as u64, r.get::<_, i64>(12)? != 0, r.get::<_, i64>(13)? != 0, r.get::<_, i64>(14)? != 0, owner)),
            excerpt: reply_excerpt(strip_markers(&content, images as usize, clips as usize)),
            images,
            clips,
            deleted: false,
        };
        Ok((r.get::<_, i64>(11)?, quote))
    })?;
    for r in rows {
        let (container, quote) = r?;
        out.insert(*quote.id, (container, quote));
    }
    Ok(out)
}

/// Reactions of these messages, in the order each emoji was first used. One query.
fn reactions_of(conn: &Connection, ids: &[i64], dm: bool) -> rusqlite::Result<HashMap<i64, Vec<Reaction>>> {
    let mut out: HashMap<i64, Vec<Reaction>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let table = if dm { "dm_reactions" } else { "reactions" };
    let marks = vec!["?"; ids.len()].join(",");
    let mut st = conn.prepare(&format!("SELECT message_id, emoji, user_id FROM {table} WHERE message_id IN ({marks}) ORDER BY message_id, id"))?;
    let rows = st.query_map(rusqlite::params_from_iter(ids.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, UserId>(2)?)))?;
    for r in rows {
        let (m, emoji, user) = r?;
        apply_reaction(out.entry(m).or_default(), &emoji, user, true);
    }
    Ok(out)
}

/// Turn the raw columns of a channel message into its fields (`reply` is a placeholder until
/// [`fill_messages`]).
pub fn raw_fields(m: &mut Message, mentions: &str, everyone: bool, reply_to: Option<MessageId>) {
    m.mentions = parse_mentions(mentions);
    m.mention_everyone = everyone;
    m.reply = reply_to.map(ReplyRef::gone);
}

/// The quote of `id` if it is in `container` (the message's own channel / DM: a quote never shows
/// text from anywhere else, v0.9), else "mensagem apagada".
fn quote_in(quotes: &HashMap<i64, (i64, ReplyRef)>, id: i64, container: i64) -> ReplyRef {
    quotes.get(&id).filter(|(c, _)| *c == container).map(|(_, r)| r.clone()).unwrap_or_else(|| ReplyRef::gone(MessageId(id)))
}

/// Fill the reply quotes and reactions of a page of channel messages.
pub fn fill_messages(conn: &Connection, msgs: &mut [Message], owner: &str) -> rusqlite::Result<()> {
    let ids: Vec<i64> = msgs.iter().map(|m| m.id.into_inner()).collect();
    let originals: Vec<i64> = msgs.iter().filter_map(|m| m.reply.as_ref().map(|r| r.id.into_inner())).collect();
    let quotes = reply_refs(conn, &originals, false, owner)?;
    let mut reactions = reactions_of(conn, &ids, false)?;
    for m in msgs {
        if let Some(r) = m.reply.as_mut() {
            *r = quote_in(&quotes, *r.id, *m.channel_id);
        }
        m.reactions = reactions.remove(&m.id).unwrap_or_default();
    }
    Ok(())
}

/// The same for DM lines.
pub fn fill_dm_lines(conn: &Connection, lines: &mut [DmMessage], owner: &str) -> rusqlite::Result<()> {
    let ids: Vec<i64> = lines.iter().map(|m| m.id.into_inner()).collect();
    let originals: Vec<i64> = lines.iter().filter_map(|m| m.reply.as_ref().map(|r| r.id.into_inner())).collect();
    let quotes = reply_refs(conn, &originals, true, owner)?;
    let mut reactions = reactions_of(conn, &ids, true)?;
    for m in lines {
        if let Some(r) = m.reply.as_mut() {
            *r = quote_in(&quotes, *r.id, *m.dm_id);
        }
        m.reactions = reactions.remove(&m.id).unwrap_or_default();
    }
    Ok(())
}

// ---------------------------------------------------------------- reactions

/// What a reaction request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggled {
    NoMessage,
    TooMany,
    Unchanged,
    Changed,
}

/// Put `emoji` of `user` on message `id` (`dm`: a DM line), or take it off. The caller checked
/// that the message is one the person may react to.
pub fn toggle(conn: &mut Connection, dm: bool, id: i64, user: UserId, emoji: &str, add: bool) -> rusqlite::Result<Toggled> {
    let (table, messages) = if dm { ("dm_reactions", "dm_messages") } else { ("reactions", "messages") };
    let tx = conn.transaction()?;
    if tx.query_row(&format!("SELECT 1 FROM {messages} WHERE id = ?"), [id], |_| Ok(())).optional()?.is_none() {
        return Ok(Toggled::NoMessage);
    }
    let result = if add {
        let mine = tx.query_row(&format!("SELECT 1 FROM {table} WHERE message_id = ? AND user_id = ? AND emoji = ?"), params![id, user, emoji], |_| Ok(())).optional()?.is_some();
        if mine {
            Toggled::Unchanged
        } else {
            let used = tx.query_row(&format!("SELECT 1 FROM {table} WHERE message_id = ? AND emoji = ? LIMIT 1"), params![id, emoji], |_| Ok(())).optional()?.is_some();
            let distinct: i64 = tx.query_row(&format!("SELECT COUNT(DISTINCT emoji) FROM {table} WHERE message_id = ?"), [id], |r| r.get(0))?;
            if !used && distinct as usize >= REACTIONS_MAX_PER_MESSAGE {
                Toggled::TooMany
            } else {
                tx.execute(&format!("INSERT INTO {table} (message_id, user_id, emoji, created_at_ms) VALUES (?, ?, ?, ?)"), params![id, user, emoji, now_ms()])?;
                Toggled::Changed
            }
        }
    } else {
        let n = tx.execute(&format!("DELETE FROM {table} WHERE message_id = ? AND user_id = ? AND emoji = ?"), params![id, user, emoji])?;
        if n > 0 { Toggled::Changed } else { Toggled::Unchanged }
    };
    tx.commit()?;
    Ok(result)
}

/// The checks every reaction request shares: one emoji, not too fast.
pub fn check_request(s: &AppState, user: UserId, req: &ReactionRequest) -> Result<String, ApiErr> {
    // v1.3: a unicode emoji, or one of the server's own (`:name:`), which `react` resolves.
    let emoji = clean_reaction_emoji(&req.emoji)
        .or_else(|| vox_proto::clean_custom_emoji_token(&req.emoji))
        .ok_or_else(|| ApiErr::new(StatusCode::BAD_REQUEST, "a reaction must be a single emoji"))?;
    if !s.allow_reaction(user) {
        return Err(ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "rate limited: slow down"));
    }
    Ok(emoji)
}

pub fn toggled_err(t: Toggled) -> Option<ApiErr> {
    match t {
        Toggled::NoMessage => Some(ApiErr::new(StatusCode::NOT_FOUND, "message not found")),
        Toggled::TooMany => Some(ApiErr::new(StatusCode::CONFLICT, ERR_TOO_MANY_REACTIONS)),
        Toggled::Unchanged | Toggled::Changed => None,
    }
}

/// `POST /api/messages/{id}/reactions`: anybody logged in, on any channel message they may see
/// (v0.9: a message of a private channel without access is `404`, like an unknown one).
pub async fn react(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<MessageId>, body: Result<Json<ReactionRequest>, JsonRejection>) -> ApiResult<OkResponse> {
    let Json(req) = body?;
    let emoji = check_request(&s, me.id, &req)?;
    // v1.3: reacting is `REACT` (the hub used to leave it to the UI), and a `:name:` must exist.
    if !crate::emoji::exists(&s, &emoji).await? {
        return Err(crate::emoji::unknown());
    }
    let (e, add, me_id, rules) = (emoji.clone(), req.add, me.id, s.access.rules());
    if !rules.may_anywhere(me_id, vox_proto::perm::REACT) {
        return Err(ApiErr::new(StatusCode::FORBIDDEN, vox_proto::ERR_NO_REACT));
    }
    let (t, channel_id) = s
        .db
        .call(move |c| {
            let ch: Option<ChannelId> = c.query_row("SELECT channel_id FROM messages WHERE id = ?", [id], |r| r.get(0)).optional()?;
            match ch {
                Some(ch) if rules.can_see(me_id, ch) => Ok((toggle(c, false, *id, me_id, &e, add)?, Some(ch))),
                _ => Ok((Toggled::NoMessage, None)),
            }
        })
        .await?;
    if let Some(err) = toggled_err(t) {
        return Err(err);
    }
    if let (Toggled::Changed, Some(channel_id)) = (t, channel_id) {
        s.send_channel(channel_id, &ServerEvent::ReactionChanged { channel_id, message_id: id, emoji, user_id: me.id, added: add });
    }
    Ok(Json(OkResponse { ok: true }))
}

// ---------------------------------------------------------------- edits and pins (v2.1)

/// What an edit did.
#[derive(Debug)]
pub enum Edited {
    NoMessage,
    NotMine,
    Done(Box<Message>),
}

/// What a pin request did.
#[derive(Debug)]
pub enum Pinned {
    NoMessage,
    Forbidden,
    TooMany,
    Unchanged(Box<Message>),
    Changed(Box<Message>),
}

/// Everybody whose `@username` or `@display name` sits in plain `caption`, as the client would
/// send on a new message (the edit request carries only the text, so the hub derives the
/// candidates itself): people who may see the channel, at most [`MENTIONS_MAX`].
fn named_users(conn: &Connection, author: UserId, channel_id: ChannelId, caption: &str, draft: &Draft) -> rusqlite::Result<Vec<UserId>> {
    let mut st = conn.prepare("SELECT id, username, display_name FROM users WHERE id != ?1 ORDER BY id")?;
    let rows = st.query_map([author], |r| Ok((r.get::<_, UserId>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        if out.len() >= MENTIONS_MAX {
            break;
        }
        let (id, username, display_name) = row?;
        if draft.may_see(id, channel_id) && (!find_mention(caption, &username).is_empty() || display_name.as_deref().is_some_and(|d| !find_mention(caption, d).is_empty())) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Replace the text of message `id` (the author's own) with `caption` in one transaction: the
/// `[imagem]` / `[clipe]` markers come back from the attachments already linked to the message,
/// and plain text resolves its mentions and `@todos` again. A sealed text is opaque: its
/// mentions stay as they were. `edited_at_ms` moves to now even when the text is the same.
pub fn edit_message(
    conn: &mut Connection,
    id: i64,
    me: UserId,
    caption: &str,
    access: &std::sync::Arc<crate::access::Rules>,
    owner: &str,
) -> rusqlite::Result<Edited> {
    let tx = conn.transaction()?;
    let found: Option<(i64, UserId)> = tx
        .query_row("SELECT channel_id, user_id FROM messages WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((channel_id, author)) = found else { return Ok(Edited::NoMessage) };
    // A message of a private channel without access is as unknown as a missing one (v0.9).
    if !access.can_see(me, ChannelId(channel_id)) {
        return Ok(Edited::NoMessage);
    }
    if author != me {
        return Ok(Edited::NotMine);
    }
    let (images, clips): (i64, i64) = tx.query_row(
        "SELECT COALESCE(SUM(CASE WHEN duration_ms = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN duration_ms > 0 THEN 1 ELSE 0 END), 0)
         FROM attachments WHERE message_id = ? AND uploader_id = ?",
        params![id, me],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let body = with_markers(caption, images.max(0) as usize, clips.max(0) as usize);
    let now = now_ms();
    if vox_proto::is_sealed(caption) {
        tx.execute("UPDATE messages SET content = ?, edited_at_ms = ? WHERE id = ?", params![body, now, id])?;
    } else {
        let mut draft = Draft { access: Some(access.clone()), ..Draft::default() };
        draft.mentions = named_users(&tx, me, ChannelId(channel_id), caption, &draft)?;
        let resolved = resolve_channel(&tx, me, ChannelId(channel_id), caption, &draft, owner)?;
        tx.execute(
            "UPDATE messages SET content = ?, edited_at_ms = ?, mentions = ?, mention_everyone = ? WHERE id = ?",
            params![body, now, mentions_column(&resolved.mentions), resolved.everyone as i64, id],
        )?;
    }
    let Some(message) = db::get_full_message(&tx, id, owner)? else { return Ok(Edited::NoMessage) };
    tx.commit()?;
    Ok(Edited::Done(Box::new(message)))
}

/// Pin (`want: true`) or unpin a channel message: needs `DELETE_MESSAGES` in its channel, and at
/// most [`PINS_MAX`] pinned messages per channel (`TooMany` past that). Idempotent.
pub fn set_pin(
    conn: &mut Connection,
    id: i64,
    me: UserId,
    want: bool,
    access: &std::sync::Arc<crate::access::Rules>,
    owner: &str,
) -> rusqlite::Result<Pinned> {
    let tx = conn.transaction()?;
    let found: Option<(i64, bool)> = tx
        .query_row("SELECT channel_id, pinned FROM messages WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
        .optional()?;
    let Some((channel_id, pinned)) = found.filter(|(ch, _)| access.can_see(me, ChannelId(*ch))) else {
        return Ok(Pinned::NoMessage);
    };
    if !access.may(me, ChannelId(channel_id), vox_proto::perm::DELETE_MESSAGES) {
        return Ok(Pinned::Forbidden);
    }
    if pinned == want {
        let Some(message) = db::get_full_message(&tx, id, owner)? else { return Ok(Pinned::NoMessage) };
        return Ok(Pinned::Unchanged(Box::new(message)));
    }
    if want {
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM messages WHERE channel_id = ? AND pinned = 1 AND id != ?", params![channel_id, id], |r| r.get(0))?;
        if count >= PINS_MAX as i64 {
            return Ok(Pinned::TooMany);
        }
    }
    tx.execute("UPDATE messages SET pinned = ?, pinned_at_ms = ? WHERE id = ?", params![want as i64, want.then(now_ms), id])?;
    let Some(message) = db::get_full_message(&tx, id, owner)? else { return Ok(Pinned::NoMessage) };
    tx.commit()?;
    Ok(Pinned::Changed(Box::new(message)))
}

/// `POST /api/messages/{id}/edit`: the author replaces the text of their own message (v2.1).
pub async fn edit(
    State(s): State<AppState>,
    AuthUser(me): AuthUser,
    Path(id): Path<MessageId>,
    body: Result<Json<EditMessageRequest>, JsonRejection>,
) -> ApiResult<Message> {
    let Json(req) = body?;
    let caption = req.content.trim().to_string();
    let n = caption.chars().count();
    if n == 0 || n > crate::ws::MAX_CONTENT_CHARS {
        return Err(ApiErr::new(StatusCode::BAD_REQUEST, "message must be 1-4000 characters"));
    }
    if !s.allow_message(me.id) {
        return Err(ApiErr::new(StatusCode::TOO_MANY_REQUESTS, "rate limited: slow down"));
    }
    let (access, owner, mid) = (s.access.rules(), s.owner(), id.into_inner());
    match s.db.call(move |c| edit_message(c, mid, me.id, &caption, &access, &owner)).await? {
        Edited::NoMessage => Err(ApiErr::new(StatusCode::NOT_FOUND, "message not found")),
        Edited::NotMine => Err(ApiErr::new(StatusCode::FORBIDDEN, "only the author can edit this message")),
        Edited::Done(message) => {
            s.send_channel(message.channel_id, &ServerEvent::MessageEdited { message: (*message).clone() });
            Ok(Json(*message))
        }
    }
}

/// `POST /api/messages/{id}/pin`: pin (`pinned: true`) or unpin a channel message (v2.1).
pub async fn pin(
    State(s): State<AppState>,
    AuthUser(me): AuthUser,
    Path(id): Path<MessageId>,
    body: Result<Json<PinMessageRequest>, JsonRejection>,
) -> ApiResult<Message> {
    let Json(req) = body?;
    let (access, owner, mid) = (s.access.rules(), s.owner(), id.into_inner());
    match s.db.call(move |c| set_pin(c, mid, me.id, req.pinned, &access, &owner)).await? {
        Pinned::NoMessage => Err(ApiErr::new(StatusCode::NOT_FOUND, "message not found")),
        Pinned::Forbidden => Err(ApiErr::new(StatusCode::FORBIDDEN, "no permission: pin messages")),
        Pinned::TooMany => Err(ApiErr::new(StatusCode::CONFLICT, ERR_TOO_MANY_PINS)),
        Pinned::Unchanged(message) => Ok(Json(*message)),
        Pinned::Changed(message) => {
            s.send_channel(message.channel_id, &ServerEvent::MessagePinned { channel_id: message.channel_id, message_id: message.id, pinned: message.pinned });
            Ok(Json(*message))
        }
    }
}

/// `GET /api/channels/{id}/pins`: the pinned messages of a text channel I may see, newest pin first.
pub async fn pins(State(s): State<AppState>, AuthUser(me): AuthUser, Path(id): Path<ChannelId>) -> ApiResult<Vec<Message>> {
    if !matches!(s.channel_for(me.id, id), Some(c) if c.kind == ChannelKind::Text) {
        return Err(ApiErr::new(StatusCode::NOT_FOUND, "unknown text channel"));
    }
    let (owner, ch) = (s.owner(), id.into_inner());
    Ok(Json(s.db.call(move |c| db::pinned_messages(c, ch, &owner)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, channel_id INTEGER, user_id INTEGER, content TEXT, created_at_ms INTEGER);
             CREATE TABLE dm_messages (id INTEGER PRIMARY KEY, dm_id INTEGER, author_id INTEGER, kind TEXT NOT NULL DEFAULT 'text', body TEXT, created_at_ms INTEGER);
             INSERT INTO messages (channel_id, user_id, content, created_at_ms) VALUES (1, 1, 'oi', 1), (1, 2, 'olá', 2);",
        )
        .unwrap();
        init(&c).unwrap();
        init(&c).unwrap(); // idempotent
        c
    }

    #[test]
    fn reactions_toggle_cap_and_follow_their_message() {
        let mut c = mem();
        assert_eq!(toggle(&mut c, false, 1, UserId(7), "👍", true).unwrap(), Toggled::Changed);
        assert_eq!(toggle(&mut c, false, 1, UserId(7), "👍", true).unwrap(), Toggled::Unchanged);
        assert_eq!(toggle(&mut c, false, 1, UserId(8), "👍", true).unwrap(), Toggled::Changed);
        assert_eq!(toggle(&mut c, false, 99, UserId(8), "👍", true).unwrap(), Toggled::NoMessage);
        let r = reactions_of(&c, &[1, 2], false).unwrap();
        assert_eq!(r[&1], vec![Reaction { emoji: "👍".into(), users: vec![UserId(7), UserId(8)] }]);
        assert!(!r.contains_key(&2));
        // At most REACTIONS_MAX_PER_MESSAGE distinct emoji; one already there can still be used.
        let many = ["😀", "😃", "😄", "😁", "😆", "😅", "😂", "😊", "😇", "😉", "😍", "😘", "😎", "😐", "😏", "😬", "😴", "😭", "😱"];
        for e in many {
            assert_eq!(toggle(&mut c, false, 1, UserId(7), e, true).unwrap(), Toggled::Changed);
        }
        assert_eq!(toggle(&mut c, false, 1, UserId(9), "🎉", true).unwrap(), Toggled::TooMany);
        assert_eq!(toggle(&mut c, false, 1, UserId(9), "😀", true).unwrap(), Toggled::Changed);
        assert_eq!(toggle(&mut c, false, 1, UserId(7), "👍", false).unwrap(), Toggled::Changed);
        assert_eq!(toggle(&mut c, false, 1, UserId(7), "👍", false).unwrap(), Toggled::Unchanged);
        // Deleting the message (as any hub does) takes its reactions with it.
        c.execute("DELETE FROM messages WHERE id = 1", []).unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM reactions", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn mention_ids_round_trip() {
        assert_eq!(mentions_column(&[UserId(3), UserId(12)]), "3,12");
        assert_eq!(parse_mentions("3,12"), vec![UserId(3), UserId(12)]);
        assert!(parse_mentions("").is_empty());
        assert_eq!(parse_mentions("4,x,5"), vec![UserId(4), UserId(5)]);
    }

    #[test]
    fn edits_resolve_text_and_pins_cap_at_fifty() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::Db::open(&dir.path().join("t.db")).unwrap();
        db.call_now(|c| {
            c.execute("INSERT INTO users (username, created_at_ms) VALUES ('a', 1), ('b', 2)", [])?;
            let access = crate::access::Access::default();
            let mut custom = HashMap::new();
            custom.insert(UserId(2), vox_proto::perm::DELETE_MESSAGES);
            access.set_perms(vox_proto::perm::DEFAULT_EVERYONE, custom);
            let rules = access.rules();
            let mut id = 0;
            let mut add = |c: &Connection, author: i64, content: &str| -> rusqlite::Result<i64> {
                id += 1;
                c.execute(
                    "INSERT INTO messages (id, channel_id, user_id, content, created_at_ms) VALUES (?, 1, ?, ?, ?)",
                    params![id, author, content, id],
                )?;
                Ok(id)
            };
            let first = add(c, 1, "oi")?;
            for i in 0..50 {
                add(c, 2, &format!("m{i}"))?;
            }
            let sealed = add(c, 1, "kc1.old")?;

            // Only the author edits, only a message that exists, and plain text gets its mentions resolved again.
            assert!(matches!(edit_message(c, first, UserId(2), "minha?", &rules, "owner")?, Edited::NotMine));
            assert!(matches!(edit_message(c, 999, UserId(1), "x", &rules, "owner")?, Edited::NoMessage));
            let Edited::Done(m) = edit_message(c, first, UserId(1), "oi @b", &rules, "owner")? else { panic!("edit failed") };
            assert_eq!((m.content.as_str(), m.mentions.clone(), m.edited_at_ms.is_some(), m.pinned), ("oi @b", vec![UserId(2)], true, false));
            // A sealed text is opaque: content changes, mentions stay, mentions in the ciphertext are never resolved.
            let Edited::Done(m) = edit_message(c, sealed, UserId(1), "kc1.new @b", &rules, "owner")? else { panic!("edit failed") };
            assert_eq!((m.content.as_str(), m.mentions.is_empty(), m.edited_at_ms.is_some()), ("kc1.new @b", true, true));

            // Pin needs DELETE_MESSAGES, is idempotent, and stops at 50 per channel.
            assert!(matches!(set_pin(c, first, UserId(1), true, &rules, "owner")?, Pinned::Forbidden));
            assert!(matches!(set_pin(c, 999, UserId(2), true, &rules, "owner")?, Pinned::NoMessage));
            let Pinned::Changed(m) = set_pin(c, first, UserId(2), true, &rules, "owner")? else { panic!("pin failed") };
            assert!(m.pinned);
            assert!(matches!(set_pin(c, first, UserId(2), true, &rules, "owner")?, Pinned::Unchanged(_)));
            for id in 2..=50 {
                assert!(matches!(set_pin(c, id, UserId(2), true, &rules, "owner")?, Pinned::Changed(_)), "pin {id}");
            }
            assert_eq!(db::pinned_messages(c, 1, "owner")?.len(), PINS_MAX);
            assert!(matches!(set_pin(c, 51, UserId(2), true, &rules, "owner")?, Pinned::TooMany));
            // Unpinning frees a slot.
            assert!(matches!(set_pin(c, first, UserId(2), false, &rules, "owner")?, Pinned::Changed(m) if !m.pinned));
            assert_eq!(db::pinned_messages(c, 1, "owner")?.len(), PINS_MAX - 1);
            assert!(matches!(set_pin(c, 51, UserId(2), true, &rules, "owner")?, Pinned::Changed(_)));
            // Deleting a pinned message takes it off the list.
            assert!(db::delete_message(c, 51)?);
            let pins = db::pinned_messages(c, 1, "owner")?;
            assert_eq!(pins.len(), PINS_MAX - 1);
            assert!(pins.iter().all(|p| p.id != MessageId(51) && p.pinned));
            Ok(())
        })
        .unwrap();
    }
}
