//! Item 12 autotest roles (a child module of `autotest`, so it drives the same `Auto` steps).
//!
//! - `mod-a`: the server owner: the hub's `owner` from `config.toml`, or, on a hub with no owner
//!   configured ("quem hospeda vira dono"), the first login from 127.0.0.1, which must therefore
//!   happen before B's (the launcher starts A first and waits for its "logged in" line). It
//!   logs in, sets its personal password the way
//!   the prompt does, opens "Configurações do servidor", then server-mutes member B, moves B to
//!   another voice channel and unmutes B, each time waiting for B's confirmation in the chat; at
//!   the end it checks the moderation log.
//! - `mod-b` (`--mode` of `mod-a` is B's name): a member in voice. It checks that its own UI
//!   follows: "Silenciado pelo servidor" (mic button disabled, red icon, the notice, and the voice
//!   session holding the mic back), the move into the other channel, and the unmute.
//!
//! v2.0 roles:
//! - `modx-a`: the owner bans B (`--mode` names B) with a reason and checks the "Banido" pill
//!   appears in the member list without reopening it (the fix: `Ban`/`Unban` re-list), unbans,
//!   waits for B to log in again, then deletes B's account and checks the row disappears and the
//!   moderation log has `ban`, `unban` and `delete_account`.
//! - `modx-b`: a member that says it is ready, watches its own client be kicked by the ban (the
//!   login reason carries the ban), logs in again after the unban, and is kicked for good when
//!   the account is deleted — the name stays refused on a fresh attempt.
//!
//! Silent: no sound is played (`VOX_NO_PLAYBACK=1`); B's microphone is only captured.

use std::time::{Duration, Instant};

use vox_proto::{ModAction, Role, UserId, AUDIT_MOVE, AUDIT_SERVER_MUTE, AUDIT_SERVER_UNMUTE};

use super::Auto;
use crate::app::App;
use crate::roles::AdminCmd;

/// The owner's personal password in these runs (fresh dev data dir each time).
const OWNER_PW: &str = "autotest-dono-12";

/// What `modx-a` types into the ban reason (B reads it back in the refusal).
const MODX_REASON: &str = "teste de moderação";

#[derive(Default)]
pub struct State {
    target: Option<UserId>,
    from: Option<i64>,
    to: Option<i64>,
    mic_checked: bool,
}

/// v2.0 moderation roles (`modx-a` / `modx-b`).
#[derive(Default)]
pub struct ModxState {
    /// B's id, found in the owner's member list.
    pub target: Option<UserId>,
    /// When `modx-b` last tried to log in again after the unban / deletion.
    pub last_try: Option<Instant>,
    /// When `modx-a` first saw the ban pill (it holds the unban so B is refused once).
    pub ban_seen: Option<Instant>,
}

fn log(what: &str) {
    tracing::info!(target: "autotest", "AUTOTEST item12: {what}");
}

impl Auto {
    fn tag(&self, what: &str) -> String {
        format!("modtest {what} {}", self.args.run_id)
    }

    fn login_step(&mut self, app: &mut App) -> Option<Option<i32>> {
        if self.logged_in(app) {
            return Some(None);
        }
        if self.waited(30) || (app.form.error.is_some() && !app.form.busy) {
            return Some(self.fail(&format!("could not log in: {}", app.form.error.clone().unwrap_or_default())));
        }
        None
    }

    pub(super) fn run_mod_a(&mut self, app: &mut App) -> Option<i32> {
        let target_name = self.args.mode.clone().unwrap_or_else(|| "modb".into());
        match self.step {
            0 => {
                // The personal password is sent along: ignored while the name is still open.
                // (`--show login`: first without it, to see the form ask for it.)
                if self.args.show.as_deref() != Some("login") {
                    app.form.personal = OWNER_PW.into();
                }
                self.connect(app);
            }
            1 if self.args.show.as_deref() == Some("login") && app.form.need_personal => {
                if self.waited(6) {
                    log(&format!("login form asked for the personal password: {:?}", app.form.error));
                    app.form.personal = OWNER_PW.into();
                    app.connect();
                    self.args.show = None;
                    self.goto(1, "logging in with the personal password");
                }
            }
            1 if self.args.show.as_deref() == Some("prompt") && app.roles.account.is_some_and(|a| a.must_set_password) && !self.waited(6) => {}
            1 => match self.login_step(app) {
                Some(Some(code)) => return Some(code),
                Some(None) => {
                    if !app.roles.supported {
                        return self.fail("the hub does not know roles");
                    }
                    let me = app.me.clone().unwrap_or_else(|| vox_proto::User::new(vox_proto::UserId(0), ""));
                    log(&format!("logged in as {} ({:?}), account {:?}", me.username, me.role, app.roles.account));
                    if me.role != Role::Owner {
                        return self.fail("this name is not the hub's owner");
                    }
                    if app.roles.account.is_some_and(|a| a.must_set_password) {
                        if app.my_role() != Role::Member {
                            return self.fail("owner powers must stay off until the personal password is set");
                        }
                        // What the prompt's "Salvar senha" does.
                        app.set_personal_password(None, Some(OWNER_PW.into()));
                        self.goto(2, "setting the owner's personal password");
                    } else {
                        self.goto(3, "owner already protected");
                    }
                }
                None => {}
            },
            2 => {
                if let Some((false, e)) = &app.roles.pw_msg {
                    return self.fail(&format!("setting the personal password failed: {e}"));
                }
                if app.roles.account.is_some_and(|a| a.has_password && !a.must_set_password) {
                    self.goto(3, "personal password set");
                } else if self.waited(15) {
                    return self.fail("the personal password was not confirmed");
                }
            }
            3 => {
                if app.my_role() != Role::Owner {
                    return self.fail(&format!("expected owner powers, have {:?}", app.my_role()));
                }
                app.open_server_settings();
                self.goto(4, "server settings open");
            }
            4 => {
                if app.roles.members_loaded {
                    log(&format!("server settings: {} members, {} log lines", app.roles.members.len(), app.roles.audit.len()));
                    app.roles.server_open = false;
                    self.goto(5, "waiting for B in voice");
                } else if self.waited(10) {
                    return self.fail("members list did not load");
                }
            }
            5 => {
                let b = app.voice_members.values().find(|m| m.user.username.eq_ignore_ascii_case(&target_name) && m.channel_id.is_some()).cloned();
                if let Some(b) = b.as_ref().filter(|b| b.server_muted) {
                    // Still muted from an earlier run: start clean.
                    if self.item12.target.is_none() {
                        log("B is still server-muted from an earlier run: unmuting first");
                        self.item12.target = Some(b.user.id);
                        app.admin(AdminCmd::Mute { user: b.user.id, muted: false });
                    }
                } else if let Some(b) = b.filter(|_| Self::saw_message(app, &self.tag("ready"))) {
                    // Only once B says it is in voice and ready: a mute that lands while B's
                    // client is still joining would look like one left over from an earlier run.
                    let from = b.channel_id.unwrap_or_default();
                    let Some(to) = app.channels.iter().find(|c| c.kind == vox_proto::ChannelKind::Voice && c.id != from).map(|c| c.id) else {
                        return self.fail("needs two voice channels");
                    };
                    self.item12 = State { target: Some(b.user.id), from: Some(from.into_inner()), to: Some(to.into_inner()), mic_checked: false };
                    if !app.moderation_available(&b.user) {
                        return self.fail("no moderation menu for a member");
                    }
                    app.admin(AdminCmd::Mute { user: b.user.id, muted: true });
                    self.goto(6, "server-muted B");
                } else if self.waited(90) {
                    return self.fail(&format!("{target_name} never joined voice and said it was ready"));
                }
            }
            6 => {
                let id = self.item12.target.unwrap_or_default();
                let flagged = app.voice_members.get(&id).is_some_and(|m| m.server_muted);
                if flagged && Self::saw_message(app, &self.tag("muted-ok")) {
                    app.admin(AdminCmd::Move { user: id, channel: vox_proto::ChannelId(self.item12.to.unwrap_or_default()) });
                    self.goto(7, "B confirmed the mute; moving B");
                } else if self.waited(40) {
                    return self.fail(&format!("B's mute not confirmed (flag seen: {flagged})"));
                }
            }
            7 => {
                let id = self.item12.target.unwrap_or_default();
                let there = app.voice_members.get(&id).is_some_and(|m| m.channel_id == Some(vox_proto::ChannelId(self.item12.to.unwrap_or_default())) && m.server_muted);
                if there && Self::saw_message(app, &self.tag("moved-ok")) {
                    app.admin(AdminCmd::Mute { user: id, muted: false });
                    self.goto(8, "B confirmed the move; unmuting B");
                } else if self.waited(60) {
                    return self.fail(&format!("B's move not confirmed (in the new channel, still muted: {there})"));
                }
            }
            8 => {
                let id = self.item12.target.unwrap_or_default();
                let free = app.voice_members.get(&id).is_some_and(|m| !m.server_muted);
                if free && Self::saw_message(app, &self.tag("unmuted-ok")) {
                    app.open_server_settings();
                    app.roles.tab = crate::roles::ServerTab::Audit;
                    self.goto(9, "B confirmed the unmute; reading the moderation log");
                } else if self.waited(40) {
                    return self.fail("B's unmute not confirmed");
                }
            }
            9 => {
                let me = app.my_id();
                let id = self.item12.target;
                let mine = |action: &str| {
                    app.roles.audit.iter().any(|e| e.action == action && e.actor.as_ref().map(|a| a.id) == me && e.target.as_ref().map(|t| t.id) == id)
                };
                if app.roles.audit_loaded && mine(AUDIT_SERVER_MUTE) && mine(AUDIT_MOVE) && mine(AUDIT_SERVER_UNMUTE) {
                    log(&format!("moderation log has the 3 actions ({} lines)", app.roles.audit.len()));
                    // A hub that does not pin the owner gave it to the first login from this PC,
                    // and said so in the log; one that pins it did not.
                    let pinned = app.roles.account.is_some_and(|a| a.owner_pinned);
                    let claimed = app.roles.audit.iter().any(|e| {
                        e.action == vox_proto::AUDIT_CLAIM_OWNER && e.detail == "pc-do-servidor" && e.actor.as_ref().map(|a| a.id) == me
                    });
                    if claimed == pinned {
                        return self.fail(&format!("owner claim: pinned by config = {pinned}, but the log says claimed = {claimed}"));
                    }
                    log(&format!("owner: {}", if pinned { "pinned in config.toml" } else { "claimed automatically from the server PC (audited)" }));
                    app.roles.server_open = false;
                    let done = self.tag("done");
                    Self::say(app, &done);
                    self.goto(10, "done; waiting a moment for B");
                } else if self.waited(10) {
                    return self.fail("the moderation log does not show the actions");
                } else if self.step_at.elapsed() > Duration::from_secs(2) && !app.roles.audit_loaded {
                    app.admin(AdminCmd::Audit { before: None });
                }
            }
            // `--show server`: leave "Configurações do servidor" up on each tab for a look.
            10 if self.waited(3) && self.args.show.as_deref() == Some("server") => {
                app.open_server_settings();
                app.roles.tab = crate::roles::ServerTab::Members;
                self.goto(11, "showing Membros");
            }
            10 if self.waited(3) => return self.pass(),
            11 if self.waited(6) => {
                app.roles.tab = crate::roles::ServerTab::Audit;
                self.goto(12, "showing Registro de moderação");
            }
            12 if self.waited(6) => {
                app.roles.tab = crate::roles::ServerTab::Channels;
                self.goto(13, "showing Canais");
            }
            13 if self.waited(6) => return self.pass(),
            _ => {}
        }
        None
    }

    pub(super) fn run_mod_b(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => match self.login_step(app) {
                Some(Some(code)) => return Some(code),
                Some(None) => {
                    if app.me.as_ref().is_some_and(|u| u.role == Role::Owner) {
                        return self.fail("B became the owner: on a hub with no `owner`, A (mod-a) must log in from 127.0.0.1 first");
                    }
                    let Some(vc) = Self::first_voice(app) else { return self.fail("no voice channel") };
                    self.item12.from = Some(*vc);
                    app.join_voice(vc);
                    self.goto(2, "joining voice");
                }
                None => {}
            },
            2 => {
                if app.voice.channel.is_some() {
                    if app.i_am_server_muted() {
                        // Left over from an earlier run (the mute is kept by the hub): A lifts it first.
                        if self.waited(60) {
                            return self.fail("still server-muted from before");
                        }
                        return None;
                    }
                    let ready = self.tag("ready");
                    Self::say(app, &ready);
                    self.goto(3, "in voice; told A I'm ready; waiting to be server-muted");
                } else if let Some(e) = app.voice.error.clone() {
                    return self.fail(&format!("voice join failed: {e}"));
                } else if self.waited(60) {
                    return self.fail("voice join took too long");
                }
            }
            3 => {
                let notice = app.notice.clone().unwrap_or_default();
                let told = app.roles.moderated.contains(&ModAction::ServerMute) && notice.contains("silenciou você");
                if app.i_am_server_muted() && told {
                    // With a microphone, the voice session itself holds it back (LiveKit refused it).
                    if !app.voice.no_mic && !app.roles.session_server_muted {
                        if self.waited(70) {
                            return self.fail("the voice session never reported the server mute");
                        }
                        return None;
                    }
                    log(&format!("UI shows 'Silenciado pelo servidor'; session mic held back: {} (no_mic={})", app.roles.session_server_muted, app.voice.no_mic));
                    let me = app.my_id().unwrap_or_default();
                    if !app.voice_members.get(&me).is_some_and(|m| m.server_muted) {
                        return self.fail("my member row is not marked server-muted");
                    }
                    if self.args.show.as_deref() == Some("muted") {
                        self.goto(30, "server mute seen; holding it on screen");
                        return None;
                    }
                    let tag = self.tag("muted-ok");
                    Self::say(app, &tag);
                    self.goto(4, "server mute seen; waiting to be moved");
                } else if self.waited(90) {
                    return self.fail(&format!("server mute not shown (flag={}, told={told})", app.i_am_server_muted()));
                }
            }
            4 => {
                let moved = app.voice.channel.is_some_and(|c| Some(c) != self.item12.from.map(vox_proto::ChannelId)) && app.voice.joining.is_none();
                if moved && app.roles.moderated.iter().any(|a| matches!(a, ModAction::Move { .. })) {
                    // The hub re-announces me in the new channel a moment after the room is joined.
                    if !app.i_am_server_muted() {
                        if self.waited(70) {
                            return self.fail("the server mute did not follow me into the new channel");
                        }
                        return None;
                    }
                    log(&format!("moved to channel {:?}, notice: {:?}", app.voice.channel, app.notice));
                    let tag = self.tag("moved-ok");
                    Self::say(app, &tag);
                    self.goto(5, "moved; waiting for the unmute");
                } else if let Some(e) = app.voice.error.clone().filter(|_| self.waited(20)) {
                    return self.fail(&format!("voice error after the move: {e}"));
                } else if self.waited(60) {
                    return self.fail(&format!("not moved (channel {:?}, joining {:?})", app.voice.channel, app.voice.joining));
                }
            }
            5 => {
                if !app.i_am_server_muted() && app.roles.moderated.contains(&ModAction::ServerUnmute) {
                    if !self.item12.mic_checked {
                        self.item12.mic_checked = true;
                        log(&format!("unmuted; mic button enabled again (no_mic={})", app.voice.no_mic));
                    }
                    let tag = self.tag("unmuted-ok");
                    Self::say(app, &tag);
                    self.goto(6, "unmute seen; waiting for A");
                } else if self.waited(60) {
                    return self.fail("unmute not shown");
                }
            }
            6 => {
                if Self::saw_message(app, &self.tag("done")) {
                    app.leave_voice();
                    self.goto(7, "A is done");
                } else if self.waited(60) {
                    return self.fail("A never finished");
                }
            }
            7 if self.waited(2) => return self.pass(),
            // `--show muted`: keep the muted state on screen for a while, then go on.
            30 if self.waited(8) => {
                let tag = self.tag("muted-ok");
                Self::say(app, &tag);
                self.goto(4, "server mute seen; waiting to be moved");
            }
            _ => {}
        }
        None
    }

    // ------------------------------------------------------------ v2.0: ban / unban / delete

    /// The owner: sets the personal password, bans B with a reason, checks the pill appears in
    /// the member list (the client used to keep the old row), unbans, waits for B to come back,
    /// then deletes the account and checks the list and the moderation log.
    pub(super) fn run_modx_a(&mut self, app: &mut App) -> Option<i32> {
        let target_name = self.args.mode.clone().unwrap_or_else(|| "modb".into());
        match self.step {
            0 => {
                app.form.personal = OWNER_PW.into();
                self.connect(app);
            }
            1 => match self.login_step(app) {
                Some(Some(code)) => return Some(code),
                Some(None) => {
                    let me = app.me.clone().unwrap_or_else(|| vox_proto::User::new(vox_proto::UserId(0), ""));
                    log(&format!("logged in as {} ({:?})", me.username, me.role));
                    if me.role != Role::Owner {
                        return self.fail("this name is not the hub's owner");
                    }
                    if app.roles.account.is_some_and(|a| a.must_set_password) {
                        if app.my_role() != Role::Member {
                            return self.fail("owner powers must stay off until the personal password is set");
                        }
                        app.set_personal_password(None, Some(OWNER_PW.into()));
                        self.goto(2, "setting the owner's personal password");
                    } else {
                        app.open_server_settings();
                        app.admin(AdminCmd::ListUsers);
                        self.goto(3, "owner already protected");
                    }
                }
                None => {}
            },
            2 => {
                if let Some((false, e)) = &app.roles.pw_msg {
                    return self.fail(&format!("setting the personal password failed: {e}"));
                }
                if app.roles.account.is_some_and(|a| a.has_password && !a.must_set_password) {
                    app.open_server_settings();
                    app.admin(AdminCmd::ListUsers);
                    self.goto(3, "personal password set");
                } else if self.waited(15) {
                    return self.fail("the personal password was not confirmed");
                }
            }
            3 => {
                // B logs in after A, so the list A loaded at login does not have it yet. Wait for
                // B's word, then ask for a fresh list (the same request the members page makes).
                if Self::saw_message(app, &self.tag("ready")) {
                    app.admin(AdminCmd::ListUsers);
                    self.goto(4, "B is ready; refreshing the member list");
                } else if self.waited(90) {
                    return self.fail("B never said it was ready");
                }
            }
            4 => {
                if app.roles.members_loaded {
                    match app.roles.members.iter().find(|m| m.user.username.eq_ignore_ascii_case(&target_name)) {
                        Some(m) => {
                            let user = m.user.clone();
                            self.modx.target = Some(user.id);
                            log(&format!("{target_name} is in the refreshed list (id {:?}); banning", user.id));
                            app.admin(AdminCmd::Ban { user, reason: MODX_REASON.into() });
                            self.goto(5, "banned with a reason");
                        }
                        None if self.waited(20) => return self.fail(&format!("{target_name} is not in the member list")),
                        None if self.modx.last_try.is_none() && self.step_at.elapsed() > Duration::from_secs(5) => {
                            log("B is still missing from the list: asking again");
                            app.admin(AdminCmd::ListUsers);
                            self.modx.last_try = Some(Instant::now());
                        }
                        None => {}
                    }
                } else if self.waited(10) {
                    return self.fail("the member list did not load");
                }
            }
            5 => {
                let id = self.modx.target.unwrap_or_default();
                let banned = app.roles.members.iter().find(|m| m.user.id == id).and_then(|m| m.banned.clone());
                if let Some(b) = banned {
                    if self.modx.ban_seen.is_none() {
                        log(&format!("the list shows the ban (reason {:?}, by {:?}) without reopening it", b.reason, b.by));
                        if b.reason != MODX_REASON {
                            return self.fail(&format!("the pill's reason is {:?}", b.reason));
                        }
                        self.modx.ban_seen = Some(Instant::now());
                    }
                    // Hold the unban a few seconds: B's client is kicked and tries its saved login
                    // once more, and that attempt must meet the ban (the point of the test).
                    if self.modx.ban_seen.is_some_and(|t| t.elapsed() >= Duration::from_secs(6)) {
                        app.admin(AdminCmd::Unban { user: id });
                        self.goto(6, "pill seen; B had time to be refused; unbanned");
                    }
                } else if self.waited(15) {
                    return self.fail("the member list never showed the ban (no re-list after Ban?)");
                }
            }
            6 => {
                let id = self.modx.target.unwrap_or_default();
                let row = app.roles.members.iter().find(|m| m.user.id == id);
                let unbanned = row.is_some_and(|m| m.banned.is_none());
                if unbanned && Self::saw_message(app, &self.tag("back")) {
                    let Some(user) = row.map(|m| m.user.clone()) else { return self.fail("the member vanished after the unban") };
                    app.admin(AdminCmd::DeleteAccount { user });
                    self.goto(7, "B logged in again; deleting the account");
                } else if self.waited(90) {
                    return self.fail(&format!("B did not come back after the unban (listed without ban: {unbanned})"));
                }
            }
            7 => {
                let id = self.modx.target.unwrap_or_default();
                let gone = !app.roles.members.iter().any(|m| m.user.id == id);
                let told = app.notice.as_deref().is_some_and(|n| n.contains("excluída"));
                if gone && told {
                    log(&format!("the account left the list; notice: {:?}", app.notice));
                    app.roles.tab = crate::roles::ServerTab::Audit;
                    app.admin(AdminCmd::Audit { before: None });
                    self.goto(8, "reading the moderation log");
                } else if self.waited(15) {
                    return self.fail(&format!("delete not reflected (gone: {gone}, notice: {:?})", app.notice));
                }
            }
            8 => {
                let me = app.my_id();
                let id = self.modx.target;
                let mine = |action: &str| {
                    app.roles.audit.iter().any(|e| e.action == action && e.actor.as_ref().map(|a| a.id) == me && e.target.as_ref().map(|t| t.id) == id)
                };
                if app.roles.audit_loaded && mine(vox_proto::AUDIT_BAN) && mine(vox_proto::AUDIT_UNBAN) && mine(vox_proto::AUDIT_DELETE_ACCOUNT) {
                    log(&format!("the log has ban, unban and delete_account ({} lines)", app.roles.audit.len()));
                    return self.pass();
                } else if self.waited(10) {
                    return self.fail("the moderation log does not show the three actions");
                } else if self.step_at.elapsed() > Duration::from_secs(2) && !app.roles.audit_loaded {
                    app.admin(AdminCmd::Audit { before: None });
                }
            }
            _ => {}
        }
        None
    }

    /// The member: says it is ready, watches the ban kick it (the refusal carries the reason),
    /// logs in again once the owner unbans it, then is kicked for good when the account is
    /// deleted — and a fresh attempt is refused again (the name stays reserved).
    pub(super) fn run_modx_b(&mut self, app: &mut App) -> Option<i32> {
        match self.step {
            0 => self.connect(app),
            1 => match self.login_step(app) {
                Some(Some(code)) => return Some(code),
                Some(None) => {
                    if app.me.as_ref().is_some_and(|u| u.role == Role::Owner) {
                        return self.fail("B became the owner: A (modx-a) must log in from 127.0.0.1 first");
                    }
                    let ready = self.tag("ready");
                    Self::say(app, &ready);
                    self.goto(2, "logged in; told A I'm ready; waiting for the ban");
                }
                None => {}
            },
            2 => {
                let err = app.form.error.clone().unwrap_or_default();
                if app.me.is_none() && err.to_lowercase().contains("banido") {
                    log(&format!("kicked by the ban: {err}"));
                    if !err.contains(MODX_REASON) {
                        return self.fail(&format!("the refusal does not carry the reason: {err}"));
                    }
                    self.goto(3, "ban refused with the reason; waiting for the unban");
                } else if self.waited(90) {
                    return self.fail(&format!("never saw the ban (error {:?}, logged in: {})", app.form.error, app.me.is_some()));
                }
            }
            3 => {
                if self.logged_in(app) {
                    let back = self.tag("back");
                    Self::say(app, &back);
                    self.goto(4, "logged in again after the unban; told A; waiting for the delete");
                } else {
                    // The server is refusing the login: try again every 3 s until the unban lands.
                    let due = self.modx.last_try.is_none_or(|t| t.elapsed() >= Duration::from_secs(3));
                    if due && !app.form.busy {
                        log(&format!("still out ({:?}); trying again", app.form.error));
                        app.connect();
                        self.modx.last_try = Some(Instant::now());
                    }
                    if self.waited(120) {
                        return self.fail(&format!("could not log in again after the unban ({:?})", app.form.error));
                    }
                }
            }
            4 => {
                let err = app.form.error.clone().unwrap_or_default();
                if app.me.is_none() && err.to_lowercase().contains("exclu") {
                    if self.modx.last_try.is_none() {
                        log(&format!("kicked for good: {err}"));
                        self.modx.last_try = Some(Instant::now());
                    }
                    // The backend already tried the saved login again and the hub refused it with
                    // the same name; hold a moment to be sure the client stays out.
                    if self.modx.last_try.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
                        if app.me.is_none() {
                            log("the name stays refused: the tombstone holds");
                            return self.pass();
                        }
                        return self.fail("the deleted account got back in");
                    }
                } else if self.waited(60) {
                    return self.fail(&format!("the delete did not kick (error {:?}, logged in: {})", app.form.error, app.me.is_some()));
                }
            }
            _ => {}
        }
        None
    }
}
