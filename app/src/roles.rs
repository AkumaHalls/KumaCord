//! Item 12 in the app: roles, the personal password, moderation and "Configurações do servidor".
//!
//! The hub enforces every permission; this module only shows what the user's role allows (the
//! matrix lives in `vox_proto::Role`). On a hub without roles (`Ready` has no `account`), none of
//! it is shown: no badges, no moderation menus, no message deletion, no server dialog.

use eframe::egui::{self, Color32, RichText, Sense, Vec2};
use std::sync::mpsc as std_mpsc;
use vox_client_core::hub::HubClient;
use vox_proto::{
    Account, AuditEntry, ChannelId, ChannelKind, ChannelOverride, ClaimOwnerResponse, CustomRole, MemberInfo, MessageId, ModAction, OverwriteTarget, PrivateAccess,
    ResetPasswordResponse, Role, ServerEvent, SetPasswordRequest, SetPasswordResponse, User, UserId, perm,
    PERSONAL_PASSWORD_MAX, PERSONAL_PASSWORD_MIN,
};

use crate::app::{App, Center};
use crate::backend::Cmd;
use crate::theme::{self, ph, radius, size, space};
use crate::ui_kit::{self, IconState, Kind, Size};

// v1.0: the role colours stay away from the lamp (gold = speaking / main action / mentions) and
// from "ao vivo" red: lavender, rose and teal, soft enough for the night-room palette. v1.5: the
// light theme needs the darker inks of the same hues, so they are palette tokens.
/// Audit log page size.
const AUDIT_PAGE: u32 = 100;
/// The colour a new category gets when the field is left blank: the same one the hub's own
/// default uses, so a blank field never becomes a 400 ("a cor precisa ser #rrggbb").
const DEFAULT_CATEGORY_COLOR: &str = "#5865F2";

pub fn role_label(role: Role) -> &'static str {
    match role {
        Role::Owner => "Dono",
        Role::Admin => "Admin",
        Role::Moderator => "Moderador",
        Role::Member => "Membro",
    }
}

/// Staff names are drawn in their role's color (members keep their usual color).
pub fn role_color(role: Role) -> Option<Color32> {
    match role {
        Role::Owner => Some(theme::CARGO_DONO()),
        Role::Admin => Some(theme::CARGO_ADMIN()),
        Role::Moderator => Some(theme::CARGO_MOD()),
        Role::Member => None,
    }
}

/// The colour of a member's highest custom role (v1.3) — the one with the biggest `position`,
/// ties by id, exactly the ordering the hub uses for the ladder. `None` for a member with no
/// custom role, so the caller's fallback applies; Discord's rule, where only the highest role
/// that has a colour paints the name.
pub fn custom_color(user: &User, roles: &[vox_proto::CustomRole]) -> Option<Color32> {
    roles
        .iter()
        .filter(|r| user.role_ids.contains(&r.id))
        .max_by_key(|r| (r.position, r.id))
        .and_then(|r| Color32::from_hex(&r.color).ok())
}

/// The fixed ladder's rank, for sorting the member list the way Discord does (top roles first).
fn fixed_rank(role: Role) -> u8 {
    match role {
        Role::Owner => 3,
        Role::Admin => 2,
        Role::Moderator => 1,
        Role::Member => 0,
    }
}

/// One role's own colour (`#rrggbb` from the hub; a neutral grey if it is garbled).
pub fn role_color_of(role: &vox_proto::CustomRole) -> Color32 {
    Color32::from_hex(&role.color).unwrap_or(theme::NEVOA())
}

/// v1.3: the app's copy of the hub's composition (`hub/src/perms.rs::compose`) — the fixed
/// ladder, the editable `@everyone` base and the custom roles OR-ed; any `ADMINISTRATOR`
/// means every grantable bit. The hub is the authority; this only decides what the UI offers.
pub fn compose_mask(role: Role, everyone: u64, custom: u64) -> u64 {
    use vox_proto::perm;
    let fixed = match role {
        Role::Owner | Role::Admin => perm::GRANTABLE,
        Role::Moderator => perm::MODERATOR_BASE,
        Role::Member => 0,
    };
    let bits = fixed | (everyone & perm::GRANTABLE) | (custom & perm::GRANTABLE);
    if bits & perm::ADMINISTRATOR != 0 {
        perm::GRANTABLE
    } else {
        bits
    }
}

/// v1.3: may somebody whose ceiling is `top` create or edit a role at `position`? The hub's
/// rule (`admin.rs::hierarchy_ceiling`) is strict: the role must sit *below* the actor's own
/// highest custom role; an actor with no custom role has nothing below them. Admin/Owner are
/// off the custom scale and reach everything.
pub fn may_touch_position(admin: bool, top: Option<i64>, position: i64) -> bool {
    admin || top.is_some_and(|t| position < t)
}

pub(crate) fn role_icon(role: Role) -> Option<&'static str> {
    match role {
        Role::Owner => Some(crate::theme::ph::CROWN),
        Role::Admin => Some(crate::theme::ph::SHIELD),
        Role::Moderator => Some(crate::theme::ph::GAVEL),
        Role::Member => None,
    }
}

/// A small icon after a staff member's name (nothing for members).
pub fn role_badge(ui: &mut egui::Ui, role: Role) {
    if let (Some(icon), Some(color)) = (role_icon(role), role_color(role)) {
        ui.label(RichText::new(icon).small().color(color)).on_hover_text(role_label(role));
    }
}

/// `name` in its role's color, or `fallback` for members.
pub fn role_name(name: &str, role: Role, fallback: Option<Color32>) -> RichText {
    let t = RichText::new(name);
    match role_color(role).or(fallback) {
        Some(c) => t.color(c),
        None => t,
    }
}

/// `name` in the colour every surface with a `User` at hand uses (v1.3): the fixed ladder
/// first, then the member's highest custom role, then `fallback`.
pub fn role_name_with(name: &str, user: &User, roles: &[vox_proto::CustomRole], fallback: Option<Color32>) -> RichText {
    let t = RichText::new(name);
    match role_color(user.role).or_else(|| custom_color(user, roles)).or(fallback) {
        Some(c) => t.color(c),
        None => t,
    }
}

fn audit_action_pt(action: &str) -> String {
    match action {
        vox_proto::AUDIT_SERVER_MUTE => "silenciou no servidor".into(),
        vox_proto::AUDIT_SERVER_UNMUTE => "liberou o microfone de".into(),
        vox_proto::AUDIT_DISCONNECT => "desconectou da voz".into(),
        vox_proto::AUDIT_MOVE => "moveu".into(),
        vox_proto::AUDIT_STOP_STREAM => "encerrou a transmissão de".into(),
        vox_proto::AUDIT_DELETE_MESSAGE => "apagou uma mensagem de".into(),
        vox_proto::AUDIT_SET_ROLE => "mudou o cargo de".into(),
        vox_proto::AUDIT_RESET_PASSWORD => "redefiniu a senha pessoal de".into(),
        vox_proto::AUDIT_CHANNEL_CREATE => "criou o canal".into(),
        vox_proto::AUDIT_CHANNEL_RENAME => "renomeou o canal".into(),
        vox_proto::AUDIT_CHANNEL_DELETE => "apagou o canal".into(),
        vox_proto::AUDIT_CHANNEL_REORDER => "reordenou os canais".into(),
        vox_proto::AUDIT_CHANNEL_ACCESS => "mudou o acesso do canal".into(),
        vox_proto::AUDIT_REMOVE_AVATAR => "removeu a foto de perfil de".into(),
        vox_proto::AUDIT_CLEAR_PROFILE => "limpou o perfil de".into(),
        vox_proto::AUDIT_CLAIM_OWNER => "virou o Dono do servidor".into(),
        vox_proto::AUDIT_TRANSFER_OWNER => "transferiu a posse do servidor para".into(),
        vox_proto::AUDIT_RESET_OWNER => "tirou o dono do servidor (linha de comando), que era".into(),
        vox_proto::AUDIT_SOUND_DELETE => "apagou um som do soundboard de".into(),
        vox_proto::AUDIT_SOUND_RENAME => "renomeou um som do soundboard de".into(),
        vox_proto::AUDIT_INVITE_CREATE => "criou o convite".into(),
        vox_proto::AUDIT_INVITE_REVOKE => "revogou o convite".into(),
        vox_proto::AUDIT_INVITE_JOIN => "entrou com o convite".into(),
        vox_proto::AUDIT_SET_BADGES => "mudou as badges de".into(),
        vox_proto::AUDIT_BAN => "baniu".into(),
        vox_proto::AUDIT_UNBAN => "removeu o banimento de".into(),
        vox_proto::AUDIT_KICK => "expulsou".into(),
        vox_proto::AUDIT_TIMEOUT => "silenciou por tempo".into(),
        vox_proto::AUDIT_ROLE_CREATE => "criou o cargo".into(),
        vox_proto::AUDIT_ROLE_UPDATE => "editou o cargo".into(),
        vox_proto::AUDIT_ROLE_DELETE => "apagou o cargo".into(),
        vox_proto::AUDIT_ROLE_ASSIGN => "mudou os cargos de".into(),
        other => other.to_string(),
    }
}

/// The hub's "#3 86400s 5x" ("sem prazo" / "ilimitado" when there is no limit) -> "#3 · vale 24
/// horas · até 5 pessoas".
fn invite_detail_pt(detail: &str) -> String {
    let detail = detail.replace("sem prazo", "sem-prazo");
    let mut out = Vec::new();
    for p in detail.split_whitespace() {
        let secs = p.strip_suffix('s').and_then(|n| n.parse::<u64>().ok());
        let uses = p.strip_suffix('x').and_then(|n| n.parse::<u32>().ok());
        out.push(match (secs, uses, p) {
            (Some(secs), _, _) => match crate::host::EXPIRY.iter().find(|(e, _)| *e == Some(secs)) {
                Some((_, label)) => format!("vale {label}"),
                None if secs % 3600 == 0 => format!("vale {} h", secs / 3600),
                None => format!("vale {secs} s"),
            },
            (_, Some(1), _) => "1 pessoa".to_string(),
            (_, Some(n), _) => format!("até {n} pessoas"),
            (_, _, "sem-prazo") => "sem prazo".to_string(),
            (_, _, "ilimitado") => "sem limite de pessoas".to_string(),
            (_, _, other) => other.to_string(),
        });
    }
    out.join(" · ")
}

/// "member -> moderator" -> "de Membro para Moderador" (the font has no arrow glyph).
fn audit_detail_pt(action: &str, detail: &str) -> String {
    if action == vox_proto::AUDIT_CLAIM_OWNER {
        return match detail {
            "pc-do-servidor" => "entrando pelo próprio PC do servidor".into(),
            "codigo" => "com o código do servidor".into(),
            other => other.to_string(),
        };
    }
    if action == vox_proto::AUDIT_INVITE_CREATE {
        return invite_detail_pt(detail);
    }
    if action == vox_proto::AUDIT_SET_ROLE {
        if let Some((a, b)) = detail.split_once(" -> ") {
            return format!("de {} para {}", role_label(Role::from_wire(a)), role_label(Role::from_wire(b)));
        }
    }
    match detail.split_once(" -> ") {
        Some((a, b)) => format!("de {a} para {b}"),
        None => detail.to_string(),
    }
}

// ---------------------------------------------------------------- backend side

/// The item-12 HTTP calls, run by the backend ([`Cmd::Admin`]); the answer comes back as
/// `Ev::Admin` with the same command.
#[derive(Debug, Clone)]
pub enum AdminCmd {
    SetPassword(SetPasswordRequest),
    Mute { user: UserId, muted: bool },
    Disconnect { user: UserId },
    Move { user: UserId, channel: ChannelId },
    StopStream { user: UserId },
    DeleteMessage { id: MessageId },
    /// v2.1: edit a message of my own (the content is sealed on the way out, like a send).
    EditMessage { channel: ChannelId, id: MessageId, content: String },
    /// v2.1: pin or unpin a channel message (`DELETE_MESSAGES`; the hub answers `too many pins`).
    PinMessage { id: MessageId, pinned: bool },
    /// v2.1: the channel's pinned messages, newest pin first.
    ChannelPins { channel: ChannelId },
    ListUsers,
    SetRole { user: UserId, role: Role },
    /// v1.1: replace the member's manual badge grants (the whole mask at once).
    SetBadges { user: UserId, flags: u64 },
    /// v1.1: ban with a reason (what the login refusal and the audit row tell).
    Ban { user: User, reason: String },
    /// v1.1: remove the ban.
    Unban { user: UserId },
    /// v1.1: kick with a reason (Discord parity): the person is out, the account stays — a new
    /// invite brings them back. `KICK_MEMBERS`.
    KickUser(UserId, String),
    /// v1.1: timeout — silence for a number of minutes (Discord parity); the cut ends by itself.
    /// `MODERATE_MEMBERS`, `TIMEOUT_MINUTES_MIN..=TIMEOUT_MINUTES_MAX`.
    TimeoutUser(UserId, u64, String),
    /// v2.0: erase the account for good (the name stays reserved as a tombstone). Admin+ only,
    /// and only somebody the caller outranks.
    DeleteAccount { user: User },
    /// v1.1: create a role (the reply carries it with the id). v1.3: the whole draft, so the
    /// editor's display fields (`hoist`, `mentionable`, the emoji) travel with it.
    CreateCustomRole { role: CustomRole },
    /// v1.1: edit everything about one role.
    UpdateCustomRole { role: CustomRole },
    /// v1.1: delete a role (the memberships go with it).
    DeleteCustomRole { id: i64 },
    /// v1.1: a member's whole set of custom roles at once.
    SetMemberCustomRoles { user: UserId, role_ids: Vec<i64> },
    ResetPassword { user: User },
    Audit { before: Option<i64> },
    /// v0.9: `private` makes it private from the start.
    /// v0.9: `private` makes it private from the start. v1.1: created inside `category` when given.
    CreateChannel { name: String, kind: ChannelKind, private: Option<PrivateAccess>, category: Option<ChannelId> },
    /// "Canal privado" (v0.9): private with this list, or public again (`None`).
    SetChannelAccess { id: ChannelId, private: Option<PrivateAccess> },
    /// v1.3 (Discord parity): the channel's (or category's) permission overwrites, the whole set.
    GetChannelOverrides(ChannelId),
    /// v1.3: replaces the channel's whole overwrite set.
    SetChannelOverrides(ChannelId, Vec<ChannelOverride>),
    RenameChannel { id: ChannelId, name: String },
    /// v1.2: edit one channel's extras — the topic (text) and the bitrate and the user limit
    /// (voice). `None` fields are left alone, so the request only carries what moved.
    EditChannel { id: ChannelId, req: vox_proto::EditChannelRequest },
    DeleteChannel { id: ChannelId },
    ReorderChannels { ids: Vec<ChannelId> },
    /// v1.2: the sidebar's categories in their new order (every category id exactly once).
    ReorderCategories { ids: Vec<ChannelId> },
    /// v1.2: the sidebar's whole order in ONE batch — the top level (standalone channels and
    /// categories) plus each category's channels. The old pair (reorder-channels then
    /// reorder-categories) numbered the two lists apart, so dragging one standalone channel
    /// renumbered the categories and the whole sidebar jumped; one transaction keeps the
    /// interleaving by construction.
    ReorderStructure(vox_proto::StructureReorderRequest),
    /// v1.1: put a channel in a category (`None` = standalone again).
    SetChannelCategory { id: ChannelId, category: Option<ChannelId> },
    /// v1.1: create a channel category (Discord-style collapsible group in the sidebar).
    CreateCategory { name: String, color: String, position: i32 },
    /// v1.1: delete a channel category (its channels become standalone).
    DeleteCategory { id: ChannelId },
    /// v1.2: edit one category's name and colour (the context menu's "Editar categoria"). The
    /// `position` goes along untouched: the sidebar's drag & drop owns the order, so the caller
    /// reads the category's current one and passes it back.
    EditCategory { id: ChannelId, name: String, color: String, position: i32 },
    /// "Reivindicar servidor": take a server with no owner with the code its console shows.
    ClaimOwner { code: String },
    /// "Transferir posse do servidor" (owner only).
    TransferOwner { user: User },
    /// v1.3: upload a custom emoji (the reply carries it with the id).
    UploadEmoji { name: String, file: Vec<u8> },
    /// v1.3: rename a custom emoji.
    RenameEmoji { id: i64, name: String },
    /// v1.3: delete a custom emoji.
    DeleteEmoji { id: i64 },
    /// v1.3: the `@everyone` base mask (the server's floor, editable).
    SetEveryonePermissions { allow: u64 },
}

#[derive(Debug)]
pub enum AdminReply {
    Done,
    Password(SetPasswordResponse),
    Users(Vec<MemberInfo>),
    Audit(Vec<AuditEntry>),
    ResetCode(ResetPasswordResponse),
    Claimed(ClaimOwnerResponse),
    /// v1.1: the freshly created custom role (with its id).
    CustomRole(CustomRole),
    /// v1.3: the freshly uploaded custom emoji (with its id).
    Emoji(vox_proto::CustomEmoji),
    /// v2.1: the message the hub edited or pinned (content still sealed on the wire).
    Message(vox_proto::Message),
    /// v2.1: the channel's pinned messages (content still sealed on the wire).
    Pins(Vec<vox_proto::Message>),
    /// v1.3: the channel's permission overwrites (the `GetChannelOverrides` answer).
    Overrides(Vec<ChannelOverride>),
}

/// v1.3: the editor's draft as the wire request (the id lives in the URL).
fn role_request(role: &CustomRole) -> vox_proto::CustomRoleRequest {
    vox_proto::CustomRoleRequest {
        name: role.name.clone(),
        color: role.color.clone(),
        position: role.position,
        allow: role.allow,
        hoist: role.hoist,
        mentionable: role.mentionable,
        emoji: role.emoji.clone(),
    }
}

pub async fn run_admin(hub: &HubClient, cmd: &AdminCmd) -> Result<AdminReply, String> {
    use AdminCmd as C;
    let r = match cmd.clone() {
        C::SetPassword(req) => hub.set_password(&req).await.map(AdminReply::Password),
        C::Mute { user, muted } => hub.mod_mute(user, muted).await.map(|_| AdminReply::Done),
        C::Disconnect { user } => hub.mod_disconnect(user).await.map(|_| AdminReply::Done),
        C::Move { user, channel } => hub.mod_move(user, channel).await.map(|_| AdminReply::Done),
        C::StopStream { user } => hub.mod_stop_stream(user).await.map(|_| AdminReply::Done),
        C::DeleteMessage { id } => hub.delete_message(id).await.map(|_| AdminReply::Done),
        C::EditMessage { id, content, .. } => hub.edit_message(id, &content).await.map(AdminReply::Message),
        C::PinMessage { id, pinned } => hub.pin_message(id, pinned).await.map(AdminReply::Message),
        C::ChannelPins { channel } => hub.channel_pins(channel).await.map(AdminReply::Pins),
        C::ListUsers => hub.admin_users().await.map(AdminReply::Users),
        C::SetRole { user, role } => hub.set_role(user, role).await.map(|_| AdminReply::Done),
        C::SetBadges { user, flags } => hub.set_badges(user, flags).await.map(|_| AdminReply::Done),
        C::Ban { user, reason } => hub.ban_user(user.id, &reason).await.map(|_| AdminReply::Done),
        C::Unban { user } => hub.unban_user(user).await.map(|_| AdminReply::Done),
        C::KickUser(id, reason) => hub.kick_user(id, &reason).await.map(|_| AdminReply::Done),
        C::TimeoutUser(id, minutes, reason) => hub.timeout_user(id, minutes, &reason).await.map(|_| AdminReply::Done),
        C::DeleteAccount { user } => hub.delete_user(user.id).await.map(|_| AdminReply::Done),
        C::CreateCustomRole { role } => hub.create_custom_role(&role_request(&role)).await.map(AdminReply::CustomRole),
        C::UpdateCustomRole { role } => hub.update_custom_role(role.id, &role_request(&role)).await.map(|_| AdminReply::Done),
        C::DeleteCustomRole { id } => hub.delete_custom_role(id).await.map(|_| AdminReply::Done),
        C::SetMemberCustomRoles { user, role_ids } => hub.set_custom_roles(user, &role_ids).await.map(|_| AdminReply::Done),
        C::ResetPassword { user } => hub.reset_password(user.id).await.map(AdminReply::ResetCode),
        C::Audit { before } => hub.audit_log(before, AUDIT_PAGE).await.map(AdminReply::Audit),
        C::CreateChannel { name, kind, private, category } => hub.create_channel(&name, kind, private, category).await.map(|_| AdminReply::Done),
        C::SetChannelAccess { id, private } => hub.set_channel_access(id, private).await.map(|_| AdminReply::Done),
        C::GetChannelOverrides(id) => hub.channel_overrides(id).await.map(AdminReply::Overrides),
        C::SetChannelOverrides(id, overrides) => hub.set_channel_overrides(id, &overrides).await.map(|_| AdminReply::Done),
        C::RenameChannel { id, name } => hub.rename_channel(id, &name).await.map(|_| AdminReply::Done),
        C::EditChannel { id, req } => hub.edit_channel(id, &req).await.map(|_| AdminReply::Done),
        C::DeleteChannel { id } => hub.delete_channel(id).await.map(|_| AdminReply::Done),
        C::SetChannelCategory { id, category } => hub.set_channel_category(id, category).await.map(|_| AdminReply::Done),
        C::CreateCategory { name, color, position } => hub.create_category(&name, &color, position).await.map(|_| AdminReply::Done),
        C::DeleteCategory { id } => hub.delete_category(id).await.map(|_| AdminReply::Done),
        C::EditCategory { id, name, color, position } => {
            hub.update_category(&vox_proto::ChannelCategory { id, name, color, position }).await.map(|_| AdminReply::Done)
        }
        C::ReorderChannels { ids } => hub.reorder_channels(ids).await.map(|_| AdminReply::Done),
        C::ReorderCategories { ids } => hub.reorder_categories(ids).await.map(|_| AdminReply::Done),
        C::ReorderStructure(req) => hub.reorder_structure(&req).await.map(|_| AdminReply::Done),
        C::ClaimOwner { code } => hub.claim_owner(&code).await.map(AdminReply::Claimed),
        C::TransferOwner { user } => hub.transfer_owner(user.id).await.map(|_| AdminReply::Done),
        C::UploadEmoji { name, file } => hub.upload_emoji(&name, file).await.map(AdminReply::Emoji),
        C::RenameEmoji { id, name } => hub.rename_emoji(id, &name).await.map(|_| AdminReply::Done),
        C::DeleteEmoji { id } => hub.delete_emoji(id).await.map(|_| AdminReply::Done),
        C::SetEveryonePermissions { allow } => hub.set_everyone_permissions(allow).await.map(|_| AdminReply::Done),
    };
    r.map_err(|e| {
        // Passwords and codes never go to the log: only which call failed.
        let what = match cmd {
            C::SetPassword(_) => "SetPassword".to_string(),
            C::ClaimOwner { .. } => "ClaimOwner".to_string(),
            other => format!("{other:?}"),
        };
        tracing::warn!(error = %format!("{e:#}"), cmd = %what, "admin action failed");
        admin_error(&e)
    })
}

/// Hub answers in Portuguese, for the people.
pub fn admin_error(e: &anyhow::Error) -> String {
    let full = format!("{e:#}");
    let l = full.to_lowercase();
    if l.contains("owner proof required") {
        "Por segurança, a primeira senha pessoal do dono só pode ser definida no app do próprio PC do servidor \
         (endereço 127.0.0.1) ou com o código que a janela do servidor mostra. Digite esse código no campo \
         \"Código do servidor\" e salve de novo."
            .into()
    } else if l.contains("wrong claim code") {
        "Código incorreto. Confira o que a janela do servidor mostra.".into()
    } else if l.contains("already has an owner") {
        "Este servidor já tem dono.".into()
    } else if l.contains("config.toml") {
        "O dono deste servidor está fixado no config.toml (owner = ...): para trocar, quem hospeda edita esse arquivo e reinicia o servidor.".into()
    } else if l.contains("ownership changed meanwhile") {
        "A posse do servidor mudou enquanto você pedia. Abra a lista de novo.".into()
    } else if l.contains("you are already the owner") {
        "Você já é o dono.".into()
    } else if l.contains("personal password first") {
        "A pessoa precisa definir uma senha pessoal antes (em Configurações > Senha pessoal).".into()
    } else if l.contains(vox_proto::ERR_WRONG_PERSONAL_PASSWORD) {
        "A senha atual está incorreta.".into()
    } else if l.contains(vox_proto::ERR_TOO_MANY_ATTEMPTS) {
        "Muitas tentativas seguidas. Aguarde alguns segundos e tente de novo.".into()
    } else if l.contains("personal password must be") {
        format!("A senha pessoal precisa ter de {PERSONAL_PASSWORD_MIN} a {PERSONAL_PASSWORD_MAX} caracteres.")
    } else if l.contains("your role needs a personal password") {
        "Seu cargo exige uma senha pessoal: ela não pode ser removida.".into()
    } else if l.contains("not in voice") {
        "A pessoa não está em um canal de voz.".into()
    } else if l.contains("not streaming") {
        "A pessoa não está transmitindo.".into()
    } else if l.contains("no access to that private channel") {
        "A pessoa não tem acesso a esse canal privado.".into()
    } else if l.contains("already in that channel") {
        "A pessoa já está nesse canal.".into()
    } else if l.contains("last text channel") {
        "O último canal de texto não pode ser apagado.".into()
    } else if l.contains("channel name must be") {
        format!("O nome do canal precisa ter de 1 a {} caracteres.", vox_proto::CHANNEL_NAME_MAX)
    } else if l.contains("a cor precisa ser") {
        // The hub's own wording (`check_category` / the role editor). The category field is
        // optional in the UI, so reaching this means somebody typed something that is not
        // `#rrggbb` — say that instead of the generic refusal.
        "A cor precisa ser no formato #rrggbb (ex.: #5865F2). Deixe em branco para a cor padrão.".into()
    } else if l.contains("o nome da categoria precisa") {
        "O nome da categoria precisa ter de 1 a 32 caracteres.".into()
    } else if l.contains("o nome do cargo precisa") {
        "O nome do cargo precisa ter de 1 a 24 caracteres.".into()
    } else if l.contains("too many pins") {
        format!("Este canal já tem {} mensagens fixadas. Desafixe uma para fixar outra.", vox_proto::PINS_MAX)
    } else if l.contains("only the author can edit this message") || l.contains("only your own messages") {
        "Você só pode editar as suas próprias mensagens.".into()
    } else if l.contains("only text messages can be edited") {
        "Só dá para editar mensagens de texto.".into()
    } else if l.contains("message not found") {
        "Essa mensagem não existe mais (talvez tenha sido apagada).".into()
    } else if l.contains("message must be 1-") {
        "A mensagem precisa ter de 1 a 4000 caracteres.".into()
    } else if l.contains("minutes must be") {
        format!("O tempo precisa ser de {} a {} minutos.", vox_proto::TIMEOUT_MINUTES_MIN, vox_proto::TIMEOUT_MINUTES_MAX)
    } else if l.contains("no permission: pin messages") {
        "Seu cargo não permite fixar mensagens.".into()
    } else if l.contains("their role is not below yours") || l.contains("não está abaixo do seu") {
        // The hierarchy refusal of a person-targeted action (kick, timeout, ban): the fixed
        // ladder comes in English, the custom-role rule already in PT — one line for both.
        "O cargo deles não está abaixo do seu.".into()
    } else if l.contains("http 403") && l.contains(&format!(": {}", vox_proto::ERR_DM_BLOCKED)) {
        "Não dá: um de vocês bloqueou o outro.".into()
    } else if l.contains("http 403") {
        "Seu cargo não permite isso.".into()
    } else if l.contains("http 404") || l.contains("http 405") {
        "Não encontrado: talvez já tenha sido apagado, ou o servidor é de uma versão antiga.".into()
    } else {
        crate::backend::friendly(e)
    }
}

// ---------------------------------------------------------------- UI state

/// The pages of the server window ("Servidor").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerTab {
    /// "Membros e cargos".
    #[default]
    Members,
    /// v1.1: the custom roles editor ("Cargos").
    Roles,
    /// v1.3: the server's custom emojis (upload, rename, delete).
    Emojis,
    Channels,
    /// v1.3: "Permissões" — per-channel overwrites ("ver sala por cargo", Discord parity). Only
    /// offered where the hub would accept the call (`MANAGE_ROLES`).
    Permissions,
    /// v0.8 (`host.rs`).
    Invites,
    /// "Registro de moderação".
    Audit,
    /// "Configurações do servidor": about the server, its ownership, my password.
    Settings,
}

#[derive(Default)]
pub struct RolesUi {
    /// The hub knows roles (its `Ready` carried an account).
    pub supported: bool,
    pub account: Option<Account>,
    /// Our voice session says LiveKit does not accept our microphone.
    pub session_server_muted: bool,
    /// The server window ("Servidor").
    pub server_open: bool,
    pub tab: ServerTab,
    pub members: Vec<MemberInfo>,
    /// "Membros e cargos": the search box.
    pub members_search: String,
    /// "Configurações do servidor": who "Transferir posse" would go to.
    pub transfer_pick: Option<UserId>,
    pub members_loaded: bool,
    pub audit: Vec<AuditEntry>,
    pub audit_loaded: bool,
    pub audit_more: bool,
    pub new_channel: String,
    pub new_voice: bool,
    /// v1.1: the categories editor ("Nova categoria" form + the list).
    pub new_category: String,
    pub new_category_color: String,
    /// v1.1: the category each new channel is created in (the editor's picker).
    pub new_channel_category: Option<ChannelId>,
    pub renaming: Option<(ChannelId, String)>,
    /// "Canal privado" of the new channel (v0.9).
    pub new_access: AccessDraft,
    /// The access editor open under one channel (v0.9).
    pub editing_access: Option<(ChannelId, AccessDraft)>,
    /// v1.1: the badge editor open for one member — the draft manual mask. It commits
    /// on "Salvar" (the popup stays open so several can be flipped before saving).
    pub badge_draft: Option<(UserId, u64)>,
    /// v1.1: the server's custom roles (`Ready` and `CustomRolesChanged` keep it fresh).
    pub custom: Vec<CustomRole>,
    /// v1.3: the `@everyone` base mask, as the hub's `Ready` / `EveryonePermissionsChanged`
    /// carried it. Every gate in the UI composes this with the fixed ladder and the custom roles.
    pub everyone_allow: u64,
    /// v1.3: the "Emojis" tab's upload form.
    pub emoji_name: String,
    /// v1.3: the file dialog is open on its own thread (the picked bytes come back).
    pub emoji_picking: Option<std::sync::mpsc::Receiver<Option<(String, Vec<u8>)>>>,
    /// v1.3: the emoji being renamed, and the draft name.
    pub emoji_rename: Option<(i64, String)>,
    /// v1.3: "Excluir emoji..." asks first.
    pub confirm_delete_emoji: Option<i64>,
    /// v1.3: which mask the `@everyone` editor shows and edits (a draft, saved on "Salvar").
    pub everyone_draft: Option<u64>,
    /// v1.3: the emoji upload/rename error, under the form.
    pub emoji_msg: Option<String>,
    /// v1.1: the member whose cargo assignment editor is open (the draft id set).
    pub cargo_draft: Option<(UserId, Vec<i64>)>,
    /// v1.1: the role being created/edited (a new one starts with id = 0).
    pub role_edit: Option<CustomRole>,
    pub confirm_delete: Option<ChannelId>,
    /// v1.2: "Excluir categoria..." of the category's context menu (the channels tab asks first).
    pub confirm_delete_category: Option<ChannelId>,
    /// v1.2: the category being edited in the categories list — the name draft (the colour is
    /// `editing_category_color`). Commits on "Salvar" (`AdminCmd::EditCategory`).
    pub editing_category: Option<(ChannelId, String)>,
    /// v1.2: the colour draft of the category being edited.
    pub editing_category_color: String,
    /// v1.2: the channel whose extras editor is open (the sliders icon on its row): the topic of
    /// a text channel, the bitrate and the user limit of a voice room.
    pub editing_channel: Option<ChannelId>,
    /// v1.2: the extras draft of that channel. Empty means "unchanged" — the hub answers 400
    /// "nothing to change" for a body with no applicable field, so only what moved is sent.
    pub channel_draft: ChannelDraft,
    /// v1.3: "Permissões" — the channel (or category) whose overwrites are open.
    pub override_channel: Option<ChannelId>,
    /// v1.3: the overwrite list as the hub sent it (the unsaved-changes mark compares against it)
    /// and the edited draft the tri-state cells mutate. "Salvar" sends the whole set (`PUT`).
    pub override_base: Option<Vec<ChannelOverride>>,
    pub override_draft: Option<Vec<ChannelOverride>>,
    /// v1.3: "Trocar de canal com alterações não salvas" — the channel being switched to while a
    /// dirty draft waits for the answer.
    pub confirm_switch_override: Option<ChannelId>,
    pub confirm_reset: Option<User>,
    /// v1.1: "Banir..." of this person, open as a dialog (the reason is typed inside).
    pub confirm_ban: Option<User>,
    /// v1.1: "Expulsar..." of this person, open as a dialog (the reason is typed inside).
    pub confirm_kick: Option<User>,
    /// v1.1: "Silenciar por tempo..." of this person, open as a dialog (minutes + reason).
    pub confirm_timeout: Option<User>,
    /// v2.0: "Excluir conta..." of this person, open as a dialog (the last word, no undo).
    pub confirm_delete_account: Option<User>,
    /// "Transferir posse do servidor": waiting for the owner's confirmation for this person.
    pub confirm_transfer: Option<User>,
    // "Reivindicar servidor" (a server with no owner).
    pub claim_open: bool,
    pub claim_code: String,
    pub claim_busy: bool,
    pub claim_msg: Option<String>,
    /// The last reset code to pass on: (username, code).
    pub reset_code: Option<(String, ResetPasswordResponse)>,
    pub server_error: Option<String>,
    // The personal password form (Settings, and the prompt after login).
    pub pw_current: String,
    pub pw_new: String,
    pub pw_confirm: String,
    pub pw_busy: bool,
    pub pw_msg: Option<(bool, String)>,
    /// The code the server's window shows, for the owner's first password from another PC.
    pub pw_owner_code: String,
    /// "Agora não" on the prompt (it comes back at the next login).
    pub prompt_later: bool,
    /// Moderation notices received (for the autotest), newest last.
    pub moderated: Vec<ModAction>,
}

/// What the "Canal privado" fields show (v0.9): the new channel's, or one channel's being edited.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessDraft {
    pub private: bool,
    pub moderator: bool,
    pub member: bool,
    pub users: Vec<UserId>,
    /// The member picker's search box.
    pub search: String,
}

/// v1.2: what the channel's extras editor holds while it is open (the sliders icon on its row).
///
/// The topic is a text field, so it carries what the person typed; the bitrate and the user limit
/// are numbers in a text field too, because an empty box is the natural "leave it alone" (the hub
/// answers 400 "nothing to change" when nothing applicable is sent). Only what actually differs
/// from the channel goes on the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChannelDraft {
    pub topic: String,
    pub bitrate: String,
    pub user_limit: String,
}

impl AccessDraft {
    pub fn of(p: Option<&PrivateAccess>) -> Self {
        match p {
            None => AccessDraft::default(),
            Some(p) => AccessDraft {
                private: true,
                moderator: p.roles.contains(&Role::Moderator),
                member: p.roles.contains(&Role::Member),
                users: p.users.clone(),
                search: String::new(),
            },
        }
    }

    /// What to send to the hub (`None`: public).
    pub fn to_access(&self) -> Option<PrivateAccess> {
        if !self.private {
            return None;
        }
        let roles = [(self.moderator, Role::Moderator), (self.member, Role::Member)].into_iter().filter(|(on, _)| *on).map(|(_, r)| r).collect();
        Some(PrivateAccess { roles, users: self.users.clone() }.normalized())
    }
}

/// v1.2: the voice quality the hub accepts, in the unit the editor shows (kbps) — the wire takes
/// bits per second, and [`channel_extras_req`] does the ×1000. The same bounds the hub validates
/// (`hub/src/admin.rs`), kept here so a number outside them never becomes a 400.
const BITRATE_KBPS_MIN: i32 = 8;
const BITRATE_KBPS_MAX: i32 = 384;
/// v1.2: the people a voice room holds (0 = no limit). Same bounds as the hub.
const USER_LIMIT_MIN: i32 = 0;
const USER_LIMIT_MAX: i32 = 99;

/// v1.2: what the extras editor sends for channel `c` with draft `d`, or `None` when nothing
/// moved — the hub answers 400 "nothing to change" for a body with no applicable field, so an
/// untouched editor is not sent at all.
///
/// The topic goes whenever the text differs (empty clears it, which is a real change). The
/// bitrate and the user limit only exist on a voice room and only when their box holds a number:
/// an empty box is "leave it alone", and a text channel never carries them even when typed.
/// A number that does not parse is dropped rather than sent as a 400 — the box stays editable and
/// nothing is written.
///
/// The bitrate is typed in **kbps** (what Discord shows and what the label says) and goes on the
/// wire in bits per second (what the hub validates, 8000..=384000): ×1000 here, so nobody reads
/// "64" in a box labelled kbps and gets back "bitrate must be 8000-384000". The range is checked in
/// kbps first, for the same reason — a 400 the person cannot act on is worse than a dropped field.
fn channel_extras_req(c: &vox_proto::Channel, d: &ChannelDraft) -> Option<vox_proto::EditChannelRequest> {
    let topic = d.topic.trim();
    let voice = c.kind == ChannelKind::Voice;
    let bitrate = voice
        .then(|| d.bitrate.trim().parse::<i32>().ok())
        .flatten()
        .filter(|kbps| (BITRATE_KBPS_MIN..=BITRATE_KBPS_MAX).contains(kbps))
        .map(|kbps| kbps * 1000);
    let user_limit = voice
        .then(|| d.user_limit.trim().parse::<i32>().ok())
        .flatten()
        .filter(|n| (USER_LIMIT_MIN..=USER_LIMIT_MAX).contains(n));
    let req = vox_proto::EditChannelRequest { name: None, topic: (topic != c.topic.trim()).then(|| topic.to_string()), bitrate, user_limit };
    (req.topic.is_some() || req.bitrate.is_some() || req.user_limit.is_some()).then_some(req)
}

/// People the picker offers for `query`: Moderador and Membro (Dono and Admin always have access),
/// not already chosen, by username or display name, at most eight.
fn pick_candidates<'a>(members: &'a [MemberInfo], chosen: &[UserId], query: &str) -> Vec<&'a MemberInfo> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    members
        .iter()
        .filter(|m| m.user.role < Role::Admin && !chosen.contains(&m.user.id))
        .filter(|m| m.user.username.to_lowercase().contains(&q) || m.user.display_name.as_deref().is_some_and(|d| d.to_lowercase().contains(&q)))
        .take(8)
        .collect()
}

/// The "Canal privado" fields (v0.9): the switch, "Cargos com acesso", "Pessoas com acesso" (a
/// member picker with search) and the reminder that Dono and Admin always have access.
fn access_fields(ui: &mut egui::Ui, d: &mut AccessDraft, members: &[MemberInfo], loaded: bool, salt: (&str, ChannelId)) {
    ui.checkbox(&mut d.private, format!("{}  Canal privado", crate::app::ICON_PRIVATE))
        .on_hover_text("Só quem tem acesso vê o canal, o histórico e as imagens dele, e entra na voz. Quem perde o acesso sai na hora.");
    if !d.private {
        return;
    }
    ui.indent(salt, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui_kit::hint(ui, "Dono e Admin sempre têm acesso.");
        ui_kit::field_label(ui, "Cargos com acesso");
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.moderator, "Moderador");
            ui.checkbox(&mut d.member, "Membro");
        });
        ui_kit::field_label(ui, "Pessoas com acesso");
        let name_of = |id: UserId| members.iter().find(|m| m.user.id == id).map(|m| m.user.shown_name().to_string()).unwrap_or_else(|| format!("#{id}"));
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if d.users.is_empty() {
                ui_kit::hint(ui, "Ninguém escolhido.");
            }
            for &id in &d.users {
                let chip = ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::X), &name_of(id));
                if chip.on_hover_text("Tirar o acesso desta pessoa").clicked() {
                    remove = Some(id);
                }
            }
        });
        if let Some(id) = remove {
            d.users.retain(|u| *u != id);
        }
        ui.add(ui_kit::field(&mut d.search).hint_text("Buscar pessoa para dar acesso").desired_width(240.0).id_salt(salt));
        if !loaded {
            ui_kit::hint(ui, "Carregando membros...");
            return;
        }
        let found = pick_candidates(members, &d.users, &d.search);
        if found.is_empty() && !d.search.trim().is_empty() {
            ui_kit::hint(ui, "Ninguém encontrado (Dono e Admin já têm acesso).");
        }
        let mut add = None;
        for m in found {
            ui.horizontal(|ui| {
                ui.label(role_name(m.user.shown_name(), m.user.role, Some(theme::GIZ())));
                if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::PLUS), "Adicionar").clicked() {
                    add = Some(m.user.id);
                }
            });
        }
        if let Some(id) = add {
            d.users.push(id);
            d.search.clear();
        }
    });
}

impl App {
    /// The role permissions are checked against: Membro on a hub without roles, and while a
    /// needed personal password is not set.
    pub fn my_role(&self) -> Role {
        if !self.roles.supported || self.roles.account.is_some_and(|a| a.must_set_password) {
            return Role::Member;
        }
        self.me.as_ref().map(|u| u.role).unwrap_or_default()
    }

    /// Someone's current role, as far as we know.
    pub fn role_of(&self, id: UserId) -> Role {
        if let Some(me) = self.me.as_ref().filter(|m| m.id == id) {
            return me.role;
        }
        self.online
            .iter()
            .find(|u| u.id == id)
            .map(|u| u.role)
            .or_else(|| self.voice_members.get(&id).map(|m| m.user.role))
            .unwrap_or_default()
    }

    /// A moderator server-muted us: the hub says so, or our own voice session noticed.
    pub fn i_am_server_muted(&self) -> bool {
        let hub = self.my_id().and_then(|id| self.voice_members.get(&id)).is_some_and(|m| m.server_muted);
        hub || (self.voice.channel.is_some() && self.roles.session_server_muted)
    }

    pub fn admin(&mut self, cmd: AdminCmd) {
        self.backend.send(Cmd::Admin(cmd));
    }

    /// The hub's snapshot: whether it knows roles, and my account.
    pub fn on_roles_ready(&mut self, account: Option<Account>) {
        self.roles.supported = account.is_some();
        self.roles.account = account;
        // v1.3: a fresh session starts from the default base until `Ready` says otherwise (the
        // `Ready` handler overwrites this right after).
        if self.roles.everyone_allow == 0 {
            self.roles.everyone_allow = vox_proto::perm::DEFAULT_EVERYONE;
        }
        if !self.roles.supported || !self.my_role().can_admin() {
            self.roles.server_open = false;
        }
        tracing::info!(supported = self.roles.supported, ?account, role = ?self.me.as_ref().map(|u| u.role), "roles");
    }

    pub fn reset_roles(&mut self) {
        let later = self.roles.prompt_later;
        self.roles = RolesUi { prompt_later: later, ..Default::default() };
    }

    fn update_user(&mut self, user: &User) {
        if let Some(me) = self.me.as_mut().filter(|m| m.id == user.id) {
            *me = user.clone();
        }
        for u in self.online.iter_mut().filter(|u| u.id == user.id) {
            *u = user.clone();
        }
        if let Some(m) = self.voice_members.get_mut(&user.id) {
            m.user = user.clone();
        }
        for log in self.logs.values_mut() {
            for m in log.msgs.iter_mut().filter(|m| m.author.id == user.id) {
                m.author = user.clone();
            }
        }
        for m in self.roles.members.iter_mut().filter(|m| m.user.id == user.id) {
            m.user = user.clone();
        }
        if user.role == Role::Owner {
            // The server has an owner now: nobody needs to claim it any more.
            if let Some(a) = self.roles.account.as_mut() {
                a.no_owner = false;
            }
            self.roles.claim_open = false;
        }
        if Some(user.id) == self.my_id() && user.role > Role::Member {
            // A role above Membro needs a personal password; the powers stay off until it is set.
            if let Some(a) = self.roles.account.as_mut().filter(|a| !a.has_password) {
                a.must_set_password = true;
            }
        }
        if Some(user.id) == self.my_id() && !self.my_role().can_admin() {
            self.roles.server_open = false;
        }
    }

    /// The item-12 events from the hub.
    pub fn on_roles_event(&mut self, ev: ServerEvent) {
        match ev {
            ServerEvent::MessageDeleted { channel_id, message_id } => {
                let gone = self.logs.get_mut(&channel_id).and_then(|log| log.msgs.iter().position(|m| m.id == message_id).map(|i| log.msgs.remove(i)));
                tracing::info!(channel = %channel_id, message = %message_id, had_it = gone.is_some(), "message deleted");
                // Its images, chips, unread count and a reply being written to it go; replies to
                // it now quote "mensagem apagada" (v0.8).
                let atts = gone.map(|m| m.attachments).unwrap_or_default();
                self.forget_message(crate::chat_images::Target::Channel(channel_id), message_id.into_inner(), &atts);
            }
            ServerEvent::ChannelsChanged { mut channels } => {
                channels.sort_by_key(|c| (c.position, c.id));
                self.channels = channels;
                // A channel that went takes all its client state with it (v0.8.2).
                self.prune_channels();
                let chans = self.channels.clone();
                let alive = |id: ChannelId, kind: ChannelKind| chans.iter().any(|c| c.id == id && c.kind == kind);
                if self.selected.is_some_and(|s| !alive(s, ChannelKind::Text)) {
                    self.selected = None;
                    if let Some(first) = chans.iter().find(|c| c.kind == ChannelKind::Text).map(|c| c.id) {
                        self.select_text(first);
                    }
                }
                if self.voice.channel.is_some_and(|v| !alive(v, ChannelKind::Voice)) {
                    self.leave_voice();
                    self.notice = Some("O canal de voz em que você estava foi apagado, ou você não tem mais acesso a ele.".into());
                }
            }
            ServerEvent::UserUpdated { user } => {
                self.chatx.note_user(&user);
                self.update_user(&user);
            }
            ServerEvent::CustomRolesChanged { roles } => {
                // v1.1: the whole list swaps at once (created, edited, deleted, reordered).
                self.roles.custom = roles;
                // v1.3: the chat paints `@role` chips and offers mentionable roles in the `@`
                // list from the same list.
                self.sync_chat_roles();
            }
            ServerEvent::CategoriesChanged { categories } => {
                // v1.1: categories changed - update the sidebar categories.
                self.categories = categories;
            }
            ServerEvent::MessageEdited { message } => {
                // v2.1: the edit replaces the line under the same id (order and counters stay).
                // The chip cache is keyed by the text fingerprint, so its chips rebuild alone.
                if let Some(slot) = self.logs.get_mut(&message.channel_id).and_then(|log| log.msgs.iter_mut().find(|m| m.id == message.id)) {
                    *slot = message;
                }
            }
            ServerEvent::MessagePinned { channel_id, message_id, pinned } => {
                if let Some(m) = self.logs.get_mut(&channel_id).and_then(|log| log.msgs.iter_mut().find(|m| m.id == message_id)) {
                    m.pinned = pinned;
                }
                // An open "Fixadas" panel reloads from the hub (the pin order lives there).
                self.refresh_pins(crate::chat_images::Target::Channel(channel_id));
            }
            ServerEvent::Moderated { action, by } => self.on_moderated(action, &by),
            _ => {}
        }
    }

    /// Forget every text channel the hub no longer lists (messages, counters, drafts, replies,
    /// scroll), so nothing of it can show up again under the same id.
    pub(crate) fn prune_channels(&mut self) {
        let alive: Vec<ChannelId> = self.channels.iter().map(|c| c.id).collect();
        let mut gone: Vec<ChannelId> = self
            .logs
            .keys()
            .chain(self.unread.keys())
            .chain(self.chatx.mention_unread.keys())
            .chain(self.chatx.unread_ids.keys())
            .copied()
            .chain(self.chatx.replying.keys().filter_map(|t| match t {
                crate::chat_images::Target::Channel(c) => Some(*c),
                crate::chat_images::Target::Dm(_) => None,
            }))
            .chain(self.selected)
            .filter(|id| !alive.contains(id))
            .collect();
        gone.sort_unstable();
        gone.dedup();
        for ch in gone {
            self.forget_channel(ch);
        }
    }

    fn on_moderated(&mut self, action: ModAction, by: &User) {
        tracing::info!(?action, by = %by.username, "moderated");
        self.roles.moderated.push(action.clone());
        let who = by.shown_name();
        match action {
            ModAction::ServerMute => {
                self.notice = Some(format!("{who} silenciou você no servidor: os outros não ouvem seu microfone até alguém liberar."));
            }
            ModAction::ServerUnmute => {
                self.notice = Some(format!("{who} liberou seu microfone."));
            }
            ModAction::Disconnect => {
                if self.voice.channel.is_some() || self.voice.joining.is_some() {
                    self.leave_voice();
                }
                self.voice.error = None;
                self.notice = Some(format!("{who} desconectou você da voz."));
            }
            ModAction::Move { channel_id } => {
                let name = self.channels.iter().find(|c| c.id == channel_id).map(|c| c.name.clone()).unwrap_or_default();
                if self.voice.channel.is_some() || self.voice.joining.is_some() {
                    // Keep whatever the center shows (chat or call).
                    let center: Center = self.center;
                    self.join_voice(channel_id);
                    self.center = center;
                }
                self.notice = Some(format!("{who} moveu você para {name}."));
            }
            ModAction::StopStream => {
                if self.my_share_live() {
                    self.stop_share();
                }
                self.notice = Some(format!("{who} encerrou sua transmissão."));
            }
            ModAction::Banned { ref reason } => {
                // The hub cuts the socket right after this. Drop the voice at once and
                // say why — the login screen tells the rest when they try to return.
                if self.voice.channel.is_some() || self.voice.joining.is_some() {
                    self.leave_voice();
                }
                let why = if reason.trim().is_empty() { String::new() } else { format!(" Motivo: {}.", reason.trim()) };
                self.notice = Some(format!("{who} baniu você deste servidor.{why}"));
            }
            ModAction::Kicked { ref reason, .. } => {
                // Same cut as the ban: the hub kills the socket right after. The account stays —
                // a new invite brings the person back.
                if self.voice.channel.is_some() || self.voice.joining.is_some() {
                    self.leave_voice();
                }
                let why = if reason.trim().is_empty() { String::new() } else { format!(" Motivo: {}.", reason.trim()) };
                self.notice = Some(format!("{who} expulsou você deste servidor.{why} Um convite novo traz você de volta."));
            }
            ModAction::TimedOut { ref reason, .. } => {
                if self.voice.channel.is_some() || self.voice.joining.is_some() {
                    self.leave_voice();
                }
                let why = if reason.trim().is_empty() { String::new() } else { format!(" Motivo: {}.", reason.trim()) };
                self.notice = Some(format!("{who} silenciou você neste servidor até o tempo acabar.{why}"));
            }
        }
    }

    /// The answer to an [`AdminCmd`].
    pub fn on_admin_reply(&mut self, cmd: AdminCmd, result: Result<AdminReply, String>) {
        let err = match result {
            Ok(reply) => {
                self.on_admin_ok(cmd, reply);
                return;
            }
            Err(e) => e,
        };
        match cmd {
            AdminCmd::SetPassword(_) => {
                self.roles.pw_busy = false;
                self.roles.pw_msg = Some((false, err));
            }
            AdminCmd::ClaimOwner { .. } => {
                self.roles.claim_busy = false;
                self.roles.claim_msg = Some(err);
            }
            // v1.3: the emoji form owns its errors (they sit under the fields that caused them).
            AdminCmd::UploadEmoji { .. } | AdminCmd::RenameEmoji { .. } => self.roles.emoji_msg = Some(err),
            // v2.1: edit and pin answer in the chat's notice (the server window may be open on
            // another tab); a pins panel open for the channel shows its own error.
            AdminCmd::EditMessage { channel, id, .. } => self.edit_failed(crate::chat_images::Target::Channel(channel), id.into_inner(), err),
            AdminCmd::PinMessage { .. } => self.notice = Some(err),
            AdminCmd::ChannelPins { channel } => {
                let shown = self.chatx.pins_failed(crate::chat_images::Target::Channel(channel), err.clone());
                if !shown {
                    self.notice = Some(err);
                }
            }
            _ if self.roles.server_open => self.roles.server_error = Some(err),
            _ => self.notice = Some(err),
        }
    }

    fn on_admin_ok(&mut self, cmd: AdminCmd, reply: AdminReply) {
        self.roles.server_error = None;
        match (cmd, reply) {
            (AdminCmd::SetPassword(req), AdminReply::Password(resp)) => {
                self.roles.account = Some(resp.account);
                self.roles.pw_busy = false;
                self.roles.pw_current.clear();
                self.roles.pw_new.clear();
                self.roles.pw_confirm.clear();
                self.roles.pw_owner_code.clear();
                let text = if req.new.is_some() { "Senha pessoal salva." } else { "Senha pessoal removida: seu nome não está mais protegido." };
                self.roles.pw_msg = Some((true, text.into()));
                if let Some(me) = self.me.clone() {
                    let server = self.session_url.clone();
                    self.settings.set_device_token(&server, &me.username, resp.device_token.as_deref());
                    // v1.0.1: the new token belongs to this server.
                    let id = self.session_server_id.clone();
                    self.settings.set_device_token_server(&server, &me.username, id.as_deref());
                    // v0.9.1: the saved entry knows whether the name is protected.
                    self.settings.set_server_personal(&server, &me.username, req.new.is_some());
                    self.save_settings();
                }
            }
            (AdminCmd::EditMessage { channel, id, .. }, AdminReply::Message(m)) => {
                // The HTTP answer arrives already opened by the backend (the hub keeps it sealed
                // like a send), so it can replace the line in the log as it is.
                if let Some(slot) = self.logs.get_mut(&m.channel_id).and_then(|log| log.msgs.iter_mut().find(|x| x.id == m.id)) {
                    *slot = m;
                }
                self.finish_edit(crate::chat_images::Target::Channel(channel), id.into_inner());
            }
            (AdminCmd::PinMessage { .. }, AdminReply::Message(_)) => {
                // The channel's `MessagePinned` broadcast (sent to everybody, me included) is
                // what marks the line and reloads an open "Fixadas" panel.
            }
            (AdminCmd::ChannelPins { channel }, AdminReply::Pins(list)) => {
                let items = self.channel_pin_items(&list);
                self.chatx.pins_loaded(crate::chat_images::Target::Channel(channel), items);
            }
            (_, AdminReply::Users(mut list)) => {
                list.sort_by(|a, b| b.user.role.cmp(&a.user.role).then_with(|| a.user.username.to_lowercase().cmp(&b.user.username.to_lowercase())));
                self.roles.members = list;
                self.roles.members_loaded = true;
            }
            (AdminCmd::ClaimOwner { .. }, AdminReply::Claimed(resp)) => {
                // The server is mine: the hub wants a personal password right away (the prompt).
                self.roles.account = Some(resp.account);
                if let Some(me) = self.me.as_mut() {
                    *me = resp.user.clone();
                }
                self.roles.claim_busy = false;
                self.roles.claim_open = false;
                self.roles.claim_code.clear();
                self.roles.claim_msg = None;
                self.roles.prompt_later = false;
                self.notice = Some("Agora você é o Dono deste servidor. Defina sua senha pessoal para ligar as permissões.".into());
            }
            (AdminCmd::TransferOwner { user }, _) => {
                self.roles.confirm_transfer = None;
                self.notice = Some(format!("Posse do servidor transferida para {}. Você agora é Admin.", user.username));
                self.admin(AdminCmd::ListUsers);
            }
            (AdminCmd::Audit { before }, AdminReply::Audit(entries)) => {
                self.roles.audit_more = entries.len() as u32 >= AUDIT_PAGE;
                if before.is_none() {
                    self.roles.audit = entries;
                } else {
                    self.roles.audit.extend(entries);
                }
                self.roles.audit_loaded = true;
            }
            (AdminCmd::ResetPassword { user }, AdminReply::ResetCode(code)) => {
                self.roles.reset_code = Some((user.username, code));
                self.admin(AdminCmd::ListUsers);
            }
            // v2.0: Ban/Unban/DeleteAccount change a row of the list (the ban pill, the name);
            // without the refresh the member stayed listed as if nothing had happened.
            (AdminCmd::SetRole { .. } | AdminCmd::Mute { .. } | AdminCmd::Ban { .. } | AdminCmd::Unban { .. }, _) if self.roles.server_open => self.admin(AdminCmd::ListUsers),
            (AdminCmd::DeleteAccount { user }, _) => {
                self.notice = Some(format!("Conta de {} excluída. O nome fica reservado e não pode ser usado de novo.", user.username));
                self.roles.confirm_delete_account = None;
                self.admin(AdminCmd::ListUsers);
            }
            (AdminCmd::CreateChannel { .. }, _) => {
                self.roles.new_channel.clear();
                self.roles.new_access = AccessDraft::default();
            }
            (AdminCmd::SetChannelAccess { id, .. }, _) if self.roles.editing_access.as_ref().is_some_and(|(e, _)| *e == id) => self.roles.editing_access = None,
            // v1.3: a late answer for a channel already left never lands (the guard); the new
            // channel's own GET is in flight. A successful save makes the draft the new truth.
            (AdminCmd::GetChannelOverrides(id), AdminReply::Overrides(list)) if self.roles.override_channel == Some(id) => {
                self.roles.override_base = Some(list.clone());
                self.roles.override_draft = Some(list);
            }
            (AdminCmd::SetChannelOverrides(id, overrides), _) if self.roles.override_channel == Some(id) => {
                self.roles.override_base = Some(overrides);
            }
            (AdminCmd::RenameChannel { .. }, _) => self.roles.renaming = None,
            (AdminCmd::EditChannel { id, .. }, _) if self.roles.editing_channel == Some(id) => self.roles.editing_channel = None,
            (AdminCmd::UploadEmoji { .. }, AdminReply::Emoji(e)) => {
                self.roles.emoji_name.clear();
                self.pending_emoji_file = None;
                self.roles.emoji_msg = None;
                self.notice = Some(format!(":{}: agora é um emoji do servidor.", e.name));
            }
            (AdminCmd::RenameEmoji { .. }, _) => self.roles.emoji_rename = None,
            (AdminCmd::SetEveryonePermissions { allow }, _) => self.roles.everyone_draft = Some(allow),
            _ => {}
        }
        if self.roles.server_open && self.roles.tab == ServerTab::Audit {
            self.admin(AdminCmd::Audit { before: None });
        }
    }

    // ------------------------------------------------------------ menus

    /// Would the person menu offer me a moderation action on this person (enabled)?
    pub fn moderation_available(&self, user: &User) -> bool {
        use crate::context_menu::{enabled_ids, Id, Lead, Origin};
        let rows = self.menu_rows(user, Origin::Sidebar, Lead::None);
        enabled_ids(&rows).iter().any(|i| {
            matches!(i, Id::ModServerMute | Id::ModServerUnmute | Id::ModDisconnect | Id::ModMove | Id::ModStopStream | Id::ModSetRole | Id::ModRemovePhoto | Id::ModClearProfile)
        })
    }

    // ------------------------------------------------------------ personal password

    /// Set (or change) the personal password; `new = None` removes it (members only).
    pub fn set_personal_password(&mut self, current: Option<String>, new: Option<String>) {
        self.roles.pw_busy = true;
        self.roles.pw_msg = None;
        let code = self.roles.pw_owner_code.trim();
        let owner_code = (self.owner_first_password() && !code.is_empty()).then(|| code.to_string());
        self.admin(AdminCmd::SetPassword(SetPasswordRequest { current, new, remember_device: true, owner_code }));
    }

    /// I am the owner and my name has no personal password yet: the first one needs proof of
    /// being the host (this PC is the server, or the code its window shows).
    fn owner_first_password(&self) -> bool {
        self.my_role() == Role::Owner && self.roles.account.is_some_and(|a| !a.has_password)
    }

    /// The "Código do servidor" field, for the owner's first password from another PC.
    fn owner_code_field(&mut self, ui: &mut egui::Ui) {
        if !self.owner_first_password() {
            return;
        }
        ui_kit::hint(
            ui,
            "Dono: se você não está no PC do servidor, digite também o código que a janela do servidor mostra \
             (protege o cargo de dono de quem entrar com o seu nome antes de você).",
        );
        ui_kit::field_label(ui, "Código do servidor");
        ui.add(ui_kit::field(&mut self.roles.pw_owner_code).hint_text("XXXX-XXXX").font(egui::TextStyle::Monospace).desired_width(140.0));
        ui.add_space(space::S);
    }

    /// Checks the form; `Some(error)` when it cannot be sent.
    fn pw_form_error(&self) -> Option<String> {
        let n = self.roles.pw_new.chars().count();
        if !(PERSONAL_PASSWORD_MIN..=PERSONAL_PASSWORD_MAX).contains(&n) {
            return Some(format!("A senha pessoal precisa ter de {PERSONAL_PASSWORD_MIN} a {PERSONAL_PASSWORD_MAX} caracteres."));
        }
        if self.roles.pw_new != self.roles.pw_confirm {
            return Some("As duas senhas não são iguais.".into());
        }
        None
    }

    /// The fields; returns true when "Salvar senha" was pressed with a valid form.
    fn pw_fields(&mut self, ui: &mut egui::Ui, has_password: bool) -> bool {
        let mut submit = false;
        let w = 260.0;
        if has_password {
            ui_kit::field_label(ui, "Senha atual");
            ui.add(ui_kit::field(&mut self.roles.pw_current).password(true).desired_width(w));
        }
        ui_kit::field_label(ui, if has_password { "Nova senha" } else { "Senha pessoal" });
        ui.add(ui_kit::field(&mut self.roles.pw_new).password(true).desired_width(w));
        ui_kit::field_label(ui, "Repita a senha");
        let r = ui.add(ui_kit::field(&mut self.roles.pw_confirm).password(true).desired_width(w));
        submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(space::S);
        let label = if self.roles.pw_busy { "Salvando..." } else { "Salvar senha" };
        submit |= ui.add_enabled_ui(!self.roles.pw_busy, |ui| ui_kit::button(ui, Kind::Primary, None, label)).inner.clicked();
        if submit {
            if let Some(e) = self.pw_form_error() {
                self.roles.pw_msg = Some((false, e));
                return false;
            }
        }
        submit
    }

    fn pw_message(&self, ui: &mut egui::Ui) {
        if let Some((ok, msg)) = &self.roles.pw_msg {
            ui_kit::result_text(ui, *ok, msg);
        }
    }

    /// "Senha pessoal" in Settings.
    pub fn personal_password_section(&mut self, ui: &mut egui::Ui) {
        if !self.roles.supported {
            return;
        }
        self.claim_owner_section(ui);
        ui.add_space(space::M);
        ui_kit::section(ui, "Senha pessoal");
        let account = self.roles.account.unwrap_or_default();
        let role = self.me.as_ref().map(|u| u.role).unwrap_or_default();
        ui_kit::hint(
            ui,
            if account.has_password {
                "Seu nome está protegido: entrar com ele exige esta senha (este computador fica lembrado)."
            } else if role > Role::Member {
                "Seu cargo exige uma senha pessoal. Defina uma para usar as permissões do cargo."
            } else {
                "Opcional: protege seu nome, para ninguém entrar como você."
            },
        );
        ui.add_space(space::S);
        self.owner_code_field(ui);
        if self.pw_fields(ui, account.has_password) {
            let current = account.has_password.then(|| self.roles.pw_current.clone());
            let new = self.roles.pw_new.clone();
            self.set_personal_password(current, Some(new));
        }
        if account.has_password && role == Role::Member && !self.roles.pw_busy {
            ui.add_space(space::S);
            ui.horizontal(|ui| {
                ui_kit::hint(ui, "Para remover, digite a senha atual:");
                if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Remover senha").clicked() {
                    let current = Some(self.roles.pw_current.clone());
                    self.set_personal_password(current, None);
                }
            });
        }
        self.pw_message(ui);
    }

    /// Right after logging in: the owner's first login after the update (or a login with a
    /// reset code, or a promoted role without a password) must choose a personal password.
    pub fn password_prompt_window(&mut self, ctx: &egui::Context) {
        let must = self.roles.supported && self.roles.account.is_some_and(|a| a.must_set_password);
        if !must || self.roles.prompt_later || self.me.is_none() {
            return;
        }
        let role = self.me.as_ref().map(|u| u.role).unwrap_or_default();
        let mut later = false;
        egui::Window::new("Defina sua senha pessoal")
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(ui_kit::dialog_frame(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(ui_kit::DIALOG_W);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui_kit::dialog_title(ui, "Defina sua senha pessoal");
                let why = if role > Role::Member {
                    format!(
                        "Você é {} neste servidor. Para usar as permissões do cargo, proteja seu nome com uma senha pessoal: \
                         depois dela, ninguém mais consegue entrar como você. Este computador fica lembrado.",
                        role_label(role)
                    )
                } else {
                    "Sua senha pessoal foi redefinida. Escolha uma nova para continuar protegendo seu nome.".to_string()
                };
                ui_kit::body_text(ui, why);
                ui.add_space(space::S);
                self.owner_code_field(ui);
                if self.pw_fields(ui, false) {
                    let new = self.roles.pw_new.clone();
                    self.set_personal_password(None, Some(new));
                }
                self.pw_message(ui);
                ui.add_space(space::S);
                if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Agora não")
                    .on_hover_text("As permissões do cargo ficam desligadas até a senha ser definida (em Configurações)")
                    .clicked()
                {
                    later = true;
                }
            });
        if later {
            self.roles.prompt_later = true;
        }
    }

    // ------------------------------------------------------------ claiming a server with no owner

    /// "Reivindicar servidor": the claim code the server's console shows, for a server with no owner.
    pub fn claim_owner_window(&mut self, ctx: &egui::Context) {
        if !self.roles.claim_open {
            return;
        }
        if !self.roles.supported || !self.roles.account.is_some_and(|a| a.no_owner) {
            self.roles.claim_open = false;
            return;
        }
        let mut open = !ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut submit = false;
        egui::Window::new("Reivindicar servidor")
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(ui_kit::dialog_frame(&ctx.global_style()))
            .show(ctx, |ui| {
                ui.set_width(ui_kit::DIALOG_W + 20.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui_kit::dialog_title(ui, "Reivindicar servidor");
                ui_kit::body_text(
                    ui,
                    "Este servidor ainda não tem dono. Quem hospeda vira dono sozinho ao entrar no app pelo próprio PC do servidor \
                     (endereço 127.0.0.1). Se você não está nele, digite o código que a janela do servidor mostra:",
                );
                ui_kit::field_label(ui, "Código do servidor");
                let r = ui.add(ui_kit::field(&mut self.roles.claim_code).hint_text("XXXX-XXXX").font(egui::TextStyle::Monospace).desired_width(160.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some(msg) = &self.roles.claim_msg {
                    ui_kit::result_text(ui, false, msg);
                }
                ui_kit::hint(ui, "Depois você define uma senha pessoal, que protege o seu nome e liga as permissões de Dono.");
                ui.add_space(space::L);
                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 32.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can = !self.roles.claim_busy && !self.roles.claim_code.trim().is_empty();
                    let label = if self.roles.claim_busy { "Reivindicando..." } else { "Reivindicar servidor" };
                    submit = ui.add_enabled_ui(can, |ui| ui_kit::button(ui, Kind::Primary, None, label)).inner.clicked() || (enter && can);
                    if ui_kit::button(ui, Kind::Secondary, None, "Cancelar").clicked() {
                        open = false;
                    }
                });
            });
        if submit {
            self.roles.claim_busy = true;
            self.roles.claim_msg = None;
            let code = self.roles.claim_code.trim().to_string();
            self.admin(AdminCmd::ClaimOwner { code });
        }
        if !open {
            self.roles.claim_open = false;
        }
    }

    /// Settings: a server with no owner can be claimed.
    fn claim_owner_section(&mut self, ui: &mut egui::Ui) {
        if !self.roles.account.is_some_and(|a| a.no_owner) {
            return;
        }
        ui.add_space(space::M);
        ui_kit::section(ui, "Servidor sem dono");
        ui_kit::hint(ui, "Quem hospeda vira dono entrando pelo próprio PC do servidor, ou com o código que a janela do servidor mostra.");
        if ui_kit::button(ui, Kind::Secondary, Some(ph::CROWN), "Reivindicar servidor...").clicked() {
            self.roles.claim_open = true;
            self.roles.claim_msg = None;
        }
    }

    // ------------------------------------------------------------ the server window

    pub fn open_server_settings(&mut self) {
        self.roles.server_open = true;
        self.roles.server_error = None;
        self.roles.members_loaded = false;
        self.roles.audit_loaded = false;
        self.admin(AdminCmd::ListUsers);
        self.admin(AdminCmd::Audit { before: None });
    }

    /// Any of the server window's confirmations is up.
    fn server_confirming(&self) -> bool {
        self.roles.confirm_delete.is_some() || self.roles.confirm_delete_category.is_some() || self.roles.confirm_delete_emoji.is_some() || self.roles.confirm_reset.is_some() || self.roles.confirm_transfer.is_some() || self.roles.confirm_ban.is_some() || self.roles.confirm_kick.is_some() || self.roles.confirm_timeout.is_some() || self.roles.confirm_delete_account.is_some() || self.roles.confirm_switch_override.is_some() || self.host_confirming()
    }

    /// "Servidor": the Discord-like settings of the server (Admin and Dono). A page list on the
    /// left ("Membros e cargos", "Canais", "Convites", "Registro de moderação", "Configurações do
    /// servidor"), the open page on the right; its confirmations float over it.
    pub fn server_settings_window(&mut self, ctx: &egui::Context) {
        self.server_settings_body(ctx);
        // v2.0: "Banir..." and "Excluir conta..." live in the person menu too, which is drawn
        // with this window closed — their dialogs must still appear. Drawn after the window so
        // they sit above it, as the other confirmations always did.
        self.server_confirmations(ctx);
    }

    fn server_settings_body(&mut self, ctx: &egui::Context) {
        if !self.roles.server_open {
            return;
        }
        if !self.roles.supported || !self.my_role().can_admin() {
            self.roles.server_open = false;
            return;
        }
        // v1.3: "Permissões" is offered only where the hub would accept the call (`MANAGE_ROLES`);
        // a stale tab there (the mask shrank mid-session) falls back to "Membros e cargos".
        let may_perms = self.i_allow(perm::MANAGE_ROLES);
        let mut tab = self.roles.tab;
        if tab == ServerTab::Permissions && !may_perms {
            tab = ServerTab::Members;
            self.roles.tab = tab;
        }
        let name = self.server_name.clone();
        let mut picked = None;
        let esc = !self.server_confirming() && !egui::Popup::is_any_open(ctx) && self.cmenu.open.is_none() && self.cmenu.chan_open.is_none() && self.cmenu.confirm.is_none();
        let open = ui_kit::settings_window(
            ctx,
            "Servidor",
            esc,
            |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.add_space(space::M);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(format!("{}  Servidor", ph::WRENCH)).font(theme::body(12.5)).color(theme::NEVOA()));
                        ui.add(egui::Label::new(RichText::new(&name).font(theme::display(size::TITLE)).color(theme::GIZ())).truncate().selectable(false));
                    });
                });
                ui.add_space(space::L);
                let pages: Vec<(ServerTab, &str, &str)> = SERVER_PAGES.iter().copied().filter(|(t, _, _)| *t != ServerTab::Permissions || may_perms).collect();
                let names: Vec<(&str, &str)> = pages.iter().map(|(_, icon, label)| (*icon, *label)).collect();
                let at = pages.iter().position(|(t, _, _)| *t == tab).unwrap_or(0);
                if let Some(i) = ui_kit::nav_list(ui, &names, at) {
                    picked = Some(pages[i].0);
                }
            },
            |ui| {
                if let Some(e) = self.roles.server_error.clone() {
                    ui_kit::notice_frame(ui_kit::Notice::Error).show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                if ui_kit::icon_button(ui, ph::X, "Fechar o aviso", IconState::Normal).clicked() {
                                    self.roles.server_error = None;
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| ui_kit::notice_text(ui, ui_kit::Notice::Error, &e));
                            });
                        });
                    });
                    ui.add_space(space::L);
                }
                match tab {
                    ServerTab::Members => self.members_tab(ui),
                    ServerTab::Roles => self.roles_tab(ui),
                    ServerTab::Emojis => self.emojis_tab(ui),
                    ServerTab::Channels => self.channels_tab(ui),
                    ServerTab::Permissions => self.permissions_tab(ui),
                    ServerTab::Invites => {
                        ui_kit::page_title(ui, "Convites", Some(crate::host::INVITE_HINT));
                        self.invite_tools(ui);
                    }
                    ServerTab::Audit => self.audit_tab(ui),
                    ServerTab::Settings => self.server_tab(ui),
                }
            },
        );
        if let Some(t) = picked.filter(|t| *t != tab) {
            self.roles.tab = t;
            if t == ServerTab::Audit {
                self.admin(AdminCmd::Audit { before: None });
            }
        }
        if !open {
            self.roles.server_open = false;
            self.roles.reset_code = None;
            self.roles.confirm_delete = None;
            self.roles.confirm_delete_category = None;
            self.roles.confirm_delete_emoji = None;
            self.roles.confirm_reset = None;
            self.roles.confirm_transfer = None;
            self.roles.editing_access = None;
            self.roles.editing_category = None;
            self.roles.renaming = None;
            self.roles.override_channel = None;
            self.roles.override_base = None;
            self.roles.override_draft = None;
            self.roles.confirm_switch_override = None;
        }
    }

    /// "Apagar canal", "Redefinir senha pessoal" and "Transferir posse do servidor": the kit's
    /// confirmation, over the server window.
    fn server_confirmations(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.roles.confirm_delete {
            let Some(c) = self.channels.iter().find(|c| c.id == id).cloned() else {
                self.roles.confirm_delete = None;
                return;
            };
            let (what, body) = if c.kind == ChannelKind::Text {
                (format!("Apagar #{}?", c.name), "O canal some para todo mundo, com todas as mensagens e imagens dele. Isso não pode ser desfeito.")
            } else {
                (format!("Apagar a sala {}?", c.name), "Quem estiver nela sai da voz. Isso não pode ser desfeito.")
            };
            match ui_kit::confirm(ctx, "server_delete_channel", "Apagar canal", "Apagar canal", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, what);
                ui_kit::hint(ui, body);
            }) {
                Some(true) => {
                    self.admin(AdminCmd::DeleteChannel { id });
                    self.roles.confirm_delete = None;
                }
                Some(false) => self.roles.confirm_delete = None,
                None => {}
            }
        } else if let Some(id) = self.roles.confirm_delete_category {
            let Some(cat) = self.categories.iter().find(|c| c.id == id).cloned() else {
                self.roles.confirm_delete_category = None;
                return;
            };
            match ui_kit::confirm(ctx, "server_delete_category", "Apagar categoria", "Apagar categoria", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Apagar a categoria {}?", cat.name));
                ui_kit::hint(ui, "A categoria desaparece da lateral, mas os canais dela continuam existindo (ficam soltos, no topo). Isso não pode ser desfeito.");
            }) {
                Some(true) => {
                    self.admin(AdminCmd::DeleteCategory { id });
                    self.roles.confirm_delete_category = None;
                    self.roles.editing_category = None;
                }
                Some(false) => self.roles.confirm_delete_category = None,
                None => {}
            }
        } else if let Some(id) = self.roles.confirm_delete_emoji {
            let name = self.server_emoji_name(id).unwrap_or_else(|| "?".into());
            match ui_kit::confirm(ctx, "server_delete_emoji", "Apagar emoji", "Apagar emoji", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Apagar :{name}:?"));
                ui_kit::hint(ui, "Ele some do seletor e das reações novas. As mensagens antigas ficam com o texto :nome:.");
            }) {
                Some(true) => {
                    self.admin(AdminCmd::DeleteEmoji { id });
                    self.roles.confirm_delete_emoji = None;
                }
                Some(false) => self.roles.confirm_delete_emoji = None,
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_reset.clone() {
            match ui_kit::confirm(ctx, "server_reset_password", "Redefinir senha pessoal", "Redefinir senha", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Redefinir a senha pessoal de {}?", u.shown_name()));
                ui_kit::hint(ui, "A senha atual da pessoa é apagada e um código de uso único é gerado para ela entrar e escolher outra. Fica no registro de moderação.");
            }) {
                Some(true) => {
                    self.admin(AdminCmd::ResetPassword { user: u });
                    self.roles.confirm_reset = None;
                }
                Some(false) => self.roles.confirm_reset = None,
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_transfer.clone() {
            match ui_kit::confirm(ctx, "server_transfer_owner", "Transferir posse do servidor", "Transferir posse", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Passar o servidor para {}?", u.shown_name()));
                ui_kit::hint(ui, "A pessoa vira a dona do servidor e você passa a Admin. Só ela pode devolver a posse.");
            }) {
                Some(true) => {
                    self.admin(AdminCmd::TransferOwner { user: u });
                    self.roles.confirm_transfer = None;
                }
                Some(false) => self.roles.confirm_transfer = None,
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_ban.clone() {
            // v1.1: the ban dialog — with the reason, kept in egui's memory so the
            // confirm closure borrows nothing from the app.
            let reason_id = egui::Id::new("ban_reason_field");
            match ui_kit::confirm(ctx, "server_ban", "Banir", "Banir", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Banir {} deste servidor?", u.shown_name()));
                ui_kit::hint(ui, "A pessoa sai na hora e não consegue mais entrar — nem com senha, nem com convite. Dá para desfazer com \"Remover banimento\".");
                ui.add_space(space::S);
                let mut reason = ui.ctx().data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                ui.add(ui_kit::field(&mut reason).hint_text("Motivo (opcional: aparece pra pessoa e no registro)"));
                ui.ctx().data_mut(move |d| d.insert_persisted(reason_id, reason));
            }) {
                Some(true) => {
                    let reason = ctx.data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                    ctx.data_mut(|d| d.remove::<String>(reason_id));
                    self.admin(AdminCmd::Ban { user: u, reason: reason.trim().to_owned() });
                    self.roles.confirm_ban = None;
                }
                Some(false) => {
                    let _ = ctx.data_mut(|d| d.remove::<String>(reason_id));
                    self.roles.confirm_ban = None;
                }
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_kick.clone() {
            // v1.1: the kick dialog — with the reason, kept in egui's memory so the
            // confirm closure borrows nothing from the app.
            let reason_id = egui::Id::new("kick_reason_field");
            match ui_kit::confirm(ctx, "server_kick", "Expulsar", "Expulsar", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Expulsar {} deste servidor?", u.shown_name()));
                ui_kit::hint(ui, "A pessoa sai na hora, mas a conta continua de pé: um convite novo traz ela de volta.");
                ui.add_space(space::S);
                let mut reason = ui.ctx().data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                ui.add(ui_kit::field(&mut reason).hint_text("Motivo (opcional: aparece pra pessoa e no registro)"));
                ui.ctx().data_mut(move |d| d.insert_persisted(reason_id, reason));
            }) {
                Some(true) => {
                    let reason = ctx.data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                    ctx.data_mut(|d| d.remove::<String>(reason_id));
                    self.admin(AdminCmd::KickUser(u.id, reason.trim().to_owned()));
                    self.roles.confirm_kick = None;
                }
                Some(false) => {
                    let _ = ctx.data_mut(|d| d.remove::<String>(reason_id));
                    self.roles.confirm_kick = None;
                }
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_timeout.clone() {
            // v1.1: the timeout dialog — minutes and an optional reason, kept in egui's memory
            // so the confirm closure borrows nothing from the app. The minutes are validated
            // here (the hub answers 400 "minutes must be 1-40320"); out of range the dialog
            // stays open with the typed text and the banner says why.
            let minutes_id = egui::Id::new("timeout_minutes_field");
            let reason_id = egui::Id::new("timeout_reason_field");
            match ui_kit::confirm(ctx, "server_timeout", "Silenciar por tempo", "Silenciar", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Silenciar {} por quanto tempo?", u.shown_name()));
                ui_kit::hint(ui, "A pessoa é desconectada e não consegue escrever, reagir nem falar até o tempo acabar — e depois volta sozinha, com a senha de sempre.");
                ui.add_space(space::S);
                ui_kit::field_label(ui, &format!("Minutos ({} a {} — 28 dias é o máximo)", vox_proto::TIMEOUT_MINUTES_MIN, vox_proto::TIMEOUT_MINUTES_MAX));
                let mut minutes = ui.ctx().data_mut(|d| d.get_persisted::<String>(minutes_id).unwrap_or_default());
                ui.add(ui_kit::field(&mut minutes).hint_text("ex.: 60").desired_width(140.0));
                ui.ctx().data_mut(move |d| d.insert_persisted(minutes_id, minutes));
                ui_kit::field_label(ui, "Motivo (opcional)");
                let mut reason = ui.ctx().data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                ui.add(ui_kit::field(&mut reason).hint_text("Motivo (aparece pra pessoa e no registro)"));
                ui.ctx().data_mut(move |d| d.insert_persisted(reason_id, reason));
            }) {
                Some(true) => {
                    let minutes = ctx.data_mut(|d| d.get_persisted::<String>(minutes_id).unwrap_or_default());
                    let reason = ctx.data_mut(|d| d.get_persisted::<String>(reason_id).unwrap_or_default());
                    match minutes.trim().parse::<u64>() {
                        Ok(m) if (vox_proto::TIMEOUT_MINUTES_MIN..=vox_proto::TIMEOUT_MINUTES_MAX).contains(&m) => {
                            ctx.data_mut(|d| d.remove::<String>(minutes_id));
                            ctx.data_mut(|d| d.remove::<String>(reason_id));
                            self.admin(AdminCmd::TimeoutUser(u.id, m, reason.trim().to_owned()));
                            self.roles.confirm_timeout = None;
                        }
                        _ => {
                            self.roles.server_error =
                                Some(format!("O tempo precisa ser de {} a {} minutos.", vox_proto::TIMEOUT_MINUTES_MIN, vox_proto::TIMEOUT_MINUTES_MAX));
                        }
                    }
                }
                Some(false) => {
                    let _ = ctx.data_mut(|d| d.remove::<String>(minutes_id));
                    let _ = ctx.data_mut(|d| d.remove::<String>(reason_id));
                    self.roles.confirm_timeout = None;
                }
                None => {}
            }
        } else if let Some(u) = self.roles.confirm_delete_account.clone() {
            // v2.0: the final one — no undo, so the dialog says exactly what survives.
            match ui_kit::confirm(ctx, "server_delete_account", "Excluir conta", "Excluir conta", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, format!("Excluir a conta de {} para sempre?", u.shown_name()));
                ui_kit::hint(
                    ui,
                    "Some a senha, a foto, o banner e o perfil, e a pessoa é desconectada na hora. As mensagens antigas ficam (como \"Conta excluída\") e o nome não pode ser usado de novo. Não dá para desfazer.",
                );
            }) {
                Some(true) => {
                    self.roles.confirm_delete_account = None;
                    self.admin(AdminCmd::DeleteAccount { user: u });
                }
                Some(false) => self.roles.confirm_delete_account = None,
                None => {}
            }
        } else if let Some(to) = self.roles.confirm_switch_override {
            // v1.3: switching channels in "Permissões" with unsaved overwrites asks first.
            match ui_kit::confirm(ctx, "server_switch_override", "Descartar alterações", "Descartar e trocar", Kind::Danger, true, |ui| {
                ui_kit::body_text(ui, "Você mudou as permissões do canal sem salvar. Trocar de canal descarta essas mudanças.");
                ui_kit::hint(ui, "Para guardar, volte ao canal e clique em \"Salvar\".");
            }) {
                Some(true) => {
                    self.roles.override_channel = Some(to);
                    self.roles.override_base = None;
                    self.roles.override_draft = None;
                    self.roles.confirm_switch_override = None;
                    self.admin(AdminCmd::GetChannelOverrides(to));
                }
                Some(false) => self.roles.confirm_switch_override = None,
                None => {}
            }
        }
    }

    // ------------------------------------------------------------ "Membros e cargos"

    fn members_tab(&mut self, ui: &mut egui::Ui) {
        ui_kit::page_title(ui, "Membros e cargos", Some("Quem já entrou neste servidor. O cargo decide o que cada um pode fazer; o registro de moderação guarda cada mudança."));
        if let Some((name, code)) = self.roles.reset_code.clone() {
            ui_kit::notice_frame(ui_kit::Notice::Warning).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui_kit::body_text(ui, format!("Senha pessoal de {name} redefinida. Passe este código para a pessoa (vale até ela escolher a senha nova, por no máximo 3 dias):"));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&code.code).monospace().strong().size(18.0).color(theme::GIZ()));
                    if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::COPY), "Copiar").clicked() {
                        ui.ctx().copy_text(code.code.clone());
                    }
                    if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "OK").clicked() {
                        self.roles.reset_code = None;
                    }
                });
                ui_kit::hint(ui, "Ela entra com o nome e o código no campo \"Senha pessoal\", e escolhe uma senha nova.");
            });
            ui.add_space(space::L);
        }
        if !self.roles.members_loaded {
            ui_kit::hint(ui, "Carregando...");
            return;
        }
        ui.add(ui_kit::field(&mut self.roles.members_search).hint_text(format!("{}  Buscar pelo nome", ph::MAGNIFYING_GLASS_PLUS)).desired_width(280.0));
        ui.add_space(space::M);
        let q = self.roles.members_search.trim().to_lowercase();
        let members: Vec<MemberInfo> = self
            .roles
            .members
            .iter()
            .filter(|m| q.is_empty() || m.user.username.to_lowercase().contains(&q) || m.user.display_name.as_deref().is_some_and(|d| d.to_lowercase().contains(&q)))
            .cloned()
            .collect();
        ui_kit::section(ui, &format!("Membros — {}", members.len()));
        ui.add_space(space::S);
        if members.is_empty() {
            ui_kit::hint(ui, "Ninguém encontrado.");
            return;
        }
        ui_kit::group_frame().inner_margin(egui::Margin::symmetric(6, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            // v1.3 (Discord's `hoist`): a hoisted role gets its own heading and its members sit
            // together under it, highest position first; everybody else stays in one plain list.
            let customs = self.roles.custom.clone();
            let any_hoist = customs.iter().any(|r| r.hoist);
            let top = |u: &User| customs.iter().filter(|r| r.hoist && u.role_ids.contains(&r.id)).max_by_key(|r| (r.position, r.id)).cloned();
            let mut rows: Vec<(Option<CustomRole>, MemberInfo)> = members.into_iter().map(|m| (top(&m.user), m)).collect();
            rows.sort_by(|(ra, a), (rb, b)| {
                let ka = (fixed_rank(a.user.role), ra.as_ref().map(|r| r.position).unwrap_or(i64::MIN));
                let kb = (fixed_rank(b.user.role), rb.as_ref().map(|r| r.position).unwrap_or(i64::MIN));
                kb.cmp(&ka).then_with(|| a.user.shown_name().to_lowercase().cmp(&b.user.shown_name().to_lowercase()))
            });
            let mut last: Option<Option<i64>> = None;
            for (group, m) in &rows {
                let key = group.as_ref().map(|r| r.id);
                if any_hoist && last != Some(key) {
                    let (label, color) = match group {
                        Some(r) => (format!("{} {}", r.emoji.as_deref().unwrap_or(""), r.name).trim().to_string(), role_color_of(r)),
                        None => ("Sem cargo".to_string(), theme::NEVOA()),
                    };
                    ui.add_space(space::S);
                    ui.label(RichText::new(label).font(theme::semibold(12.0)).color(color));
                    last = Some(key);
                }
                self.server_member_row(ui, m);
                // v1.1: the badge editor open under this member, like the access editor
                // under a channel ("Editar badges" in the row).
                let editing = self.roles.badge_draft.as_ref().is_some_and(|(id, _)| *id == m.user.id);
                if let Some((id, mut draft)) = self.roles.badge_draft.take_if(|_| editing) {
                    let mut keep = true;
                    let flags = m.user.flags;
                    let granted = m.granted;
                    let name = m.user.shown_name().to_owned();
                    egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).outer_margin(egui::Margin { left: 28, right: 4, top: 2, bottom: 6 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(egui::RichText::new(format!("Badges de {name}")).font(theme::semibold(13.0)).color(theme::GIZ()));
                        ui_kit::hint(ui, "Concedidas por você ficam salvas; as automáticas (tempo de casa, primeiros membros, staff) vêm por cima.");
                        // The automatic ones, shown but never editable here.
                        let auto = flags & !granted;
                        if auto != 0 {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Automáticas:").font(theme::body(11.5)).color(theme::NEVOA()));
                                self.badges.row(ui, auto, 16.0, 8);
                            });
                            ui.add_space(space::S);
                        }
                        // The catalog: one toggle per badge, art + name + story.
                        for d in crate::badges::CATALOG {
                            let on = draft & d.bit != 0;
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), egui::Sense::click());
                            if resp.clicked() {
                                draft ^= d.bit;
                            }
                            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                            row.spacing_mut().item_spacing.x = 8.0;
                            if let Some(tex) = self.badges.get(row.ctx(), d.bit) {
                                let (ir, _) = row.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                                row.painter().image(tex, ir, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)), if on { egui::Color32::WHITE } else { egui::Color32::WHITE.gamma_multiply(0.45) });
                            }
                            row.label(egui::RichText::new(d.title).font(theme::body(12.5)).color(if on { theme::GIZ() } else { theme::NEVOA() }));
                            let mark = if on { ph::CHECK } else { "" };
                            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(mark).font(theme::body(13.0)).color(theme::ABAJUR));
                            });
                            resp.on_hover_text(format!("{}\n{}", d.title, d.desc));
                        }
                        ui.add_space(space::S);
                        ui.horizontal(|ui| {
                            if ui_kit::button_sized(ui, Kind::Primary, Size::Small, None, "Salvar badges").clicked() {
                                self.admin(AdminCmd::SetBadges { user: id, flags: draft });
                                keep = false;
                            }
                            if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                    });
                    if keep && self.roles.badge_draft.is_none() {
                        self.roles.badge_draft = Some((id, draft));
                    }
                }
                // v1.1: the cargo assignment editor, the same way right under the row.
                let editing_cargo = self.roles.cargo_draft.as_ref().is_some_and(|(uid, _)| *uid == m.user.id);
                if let Some((uid, mut draft)) = self.roles.cargo_draft.take_if(|_| editing_cargo) {
                    let mut keep = true;
                    let customs = self.roles.custom.clone();
                    let name = m.user.shown_name().to_owned();
                    egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).outer_margin(egui::Margin { left: 28, right: 4, top: 2, bottom: 6 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(RichText::new(format!("Cargos de {name}")).font(theme::semibold(13.0)).color(theme::GIZ()));
                        if customs.is_empty() {
                            ui_kit::hint(ui, "Ainda não há cargos: crie um na aba \"Cargos\".");
                        } else {
                            ui_kit::hint(ui, "Marque os cargos dela; o mais alto pinta o nome.");
                        }
                        for r in &customs {
                            let mut on = draft.contains(&r.id);
                            ui.horizontal(|ui| {
                                let color = Color32::from_hex(r.color.get(1..).unwrap_or("99A7B5")).unwrap_or(theme::NEVOA());
                                let (dot, dresp) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                                ui.painter().circle_filled(dot.center(), 6.0, color);
                                dresp.on_hover_text(r.color.clone());
                                ui.label(RichText::new(format!("{} {}", r.emoji.as_deref().unwrap_or(""), r.name).trim()).font(theme::semibold(12.5)).color(if on { theme::GIZ() } else { theme::NEVOA() }));
                                let n = Self::PERMS.iter().filter(|(b, _, _)| r.allow & b != 0).count();
                                ui.label(RichText::new(format!("· {n} permissões")).font(theme::body(10.5)).color(theme::NEVOA()));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.checkbox(&mut on, "").clicked() {
                                        if on {
                                            if !draft.contains(&r.id) {
                                                draft.push(r.id);
                                            }
                                        } else {
                                            draft.retain(|x| *x != r.id);
                                        }
                                    }
                                });
                            });
                            ui.add_space(2.0);
                        }
                        ui.add_space(space::S);
                        ui.horizontal(|ui| {
                            if ui_kit::button_sized(ui, Kind::Primary, Size::Small, None, "Salvar cargos").clicked() {
                                self.admin(AdminCmd::SetMemberCustomRoles { user: uid, role_ids: draft.clone() });
                                keep = false;
                            }
                            if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                    });
                    if keep && self.roles.cargo_draft.is_none() {
                        self.roles.cargo_draft = Some((uid, draft));
                    }
                }
            }
        });
    }

    /// One person of "Membros e cargos": picture, name (in the role's colour), badges, then the
    /// role (a menu when I may change it), "Liberar microfone" when muted, and the "⋯" menu
    /// (reset the personal password, transfer the server, and the person's usual menu).
    fn server_member_row(&mut self, ui: &mut egui::Ui, m: &MemberInfo) {
        let mine = self.my_role();
        let my_top = self.my_top_position();
        let my_id = self.my_id();
        let theirs = m.user.role;
        let me = Some(m.user.id) == my_id;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
        if resp.hovered() {
            ui.painter().rect_filled(rect, radius::ROW, theme::ROW_HOVER());
        }
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let ui = &mut row;
        ui.spacing_mut().item_spacing.x = space::M;
        let user = self.known_user(m.user.id).unwrap_or_else(|| m.user.clone());
        crate::avatars::avatar_widget(&mut self.avatars.store, ui, &user, 32.0, crate::avatars::Surface::Online);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(role_name_with(user.shown_name(), &user, &self.roles.custom, Some(theme::GIZ())).font(theme::semibold(13.5)));
                role_badge(ui, theirs);
                if user.flags != 0 {
                    // v1.1: their badges, tiny, next to the name — at most three, so the
                    // row never gets wide enough to wrap (the card tells the stories).
                    self.badges.row(ui, user.flags, 14.0, 3);
                }
                // v1.1: a member (no fixed colour) may paint with their highest custom role.
                if crate::roles::role_color(theirs).is_none() {
                    if let Some(c) = self.user_custom_color(&user) {
                        ui.label(RichText::new(ph::CIRCLE).font(theme::body(9.0)).color(c)).on_hover_text("A cor é de um cargo");
                    }
                }
                if m.has_password {
                    ui.label(RichText::new(ph::LOCK_SIMPLE).font(theme::body(13.0)).color(theme::NEVOA())).on_hover_text("Nome protegido por senha pessoal");
                }
                if me {
                    ui.label(RichText::new("(você)").font(theme::body(12.0)).color(theme::NEVOA()));
                }
            });
            ui.label(RichText::new(format!("@{}", user.username)).font(theme::body(12.0)).color(theme::NEVOA()));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // "⋯": the admin's own items, then the person's usual menu (moderation included).
            let more = ui_kit::icon_button(ui, ph::DOTS_THREE, "Mais opções", IconState::Normal);
            egui::Popup::menu(&more).frame(ui_kit::popup_frame(ui.style())).style(ui_kit::menu_style).show(|ui| {
                ui.set_min_width(250.0);
                let mut any = false;
                if mine.can_reset_passwords() && !me {
                    any = true;
                    if ui_kit::menu_item(ui, ph::LOCK_SIMPLE, "Redefinir senha pessoal...", false, None) {
                        self.roles.confirm_reset = Some(m.user.clone());
                        ui.close();
                    }
                }
                // v1.1: the badge editor, in the menu (an inline button used to wrap below
                // the row and vanish under the next one's hover).
                if self.i_allow(perm::MANAGE_BADGES) {
                    any = true;
                    if ui_kit::menu_item(ui, ph::MEDAL, "Badges...", false, None) {
                        self.roles.badge_draft = Some((m.user.id, m.granted));
                        ui.close();
                    }
                }
                // v1.1: this person's custom roles. v1.3: only where the hierarchy can place
                // something — with no custom role of my own there is nothing below me.
                if self.i_allow(perm::MANAGE_ROLES) && (mine.can_admin() || my_top.is_some()) {
                    any = true;
                    if ui_kit::menu_item(ui, ph::GAVEL, "Cargos...", false, None) {
                        self.roles.cargo_draft = Some((m.user.id, m.user.role_ids.clone()));
                        ui.close();
                    }
                }
                // v1.1: the ban (Discord keeps it in the member's menu too).
                if self.i_allow(perm::BAN_MEMBERS) && !me && theirs != Role::Owner && mine.outranks(theirs) && m.banned.is_none() {
                    any = true;
                    if ui_kit::menu_item(ui, ph::PROHIBIT, "Banir...", true, None) {
                        self.roles.confirm_ban = Some(m.user.clone());
                        ui.close();
                    }
                }
                // v1.1 (Discord parity): kick — out of the server now, the account stays; a new
                // invite brings the person back. The hub enforces the same bit and the hierarchy.
                if self.i_allow(perm::KICK_MEMBERS) && !me && theirs != Role::Owner && mine.outranks(theirs) && m.banned.is_none() {
                    any = true;
                    if ui_kit::menu_item(ui, ph::SIGN_OUT, "Expulsar...", true, None) {
                        self.roles.confirm_kick = Some(m.user.clone());
                        ui.close();
                    }
                }
                // v1.1 (Discord parity): timeout — cut like a ban, but it ends by itself.
                if self.i_allow(perm::MODERATE_MEMBERS) && !me && theirs != Role::Owner && mine.outranks(theirs) && m.banned.is_none() {
                    any = true;
                    if ui_kit::menu_item(ui, ph::PAUSE, "Silenciar por tempo...", true, None) {
                        self.roles.confirm_timeout = Some(m.user.clone());
                        ui.close();
                    }
                }
                // v2.0: erase the account for good (Admin+ only, and only somebody below me).
                if mine.can_admin() && !me && theirs != Role::Owner && mine.outranks(theirs) {
                    any = true;
                    if ui_kit::menu_item(ui, ph::TRASH, "Excluir conta...", true, None) {
                        self.roles.confirm_delete_account = Some(m.user.clone());
                        ui.close();
                    }
                }
                if mine == Role::Owner && !me {
                    any = true;
                    let pinned = self.roles.account.is_some_and(|a| a.owner_pinned);
                    let why = if pinned {
                        Some("O dono está fixado no config.toml do servidor (owner = ...): para trocar, quem hospeda edita o arquivo e reinicia.")
                    } else if !m.has_password {
                        Some("A pessoa precisa definir uma senha pessoal antes.")
                    } else {
                        None
                    };
                    if ui_kit::menu_item(ui, ph::CROWN, "Transferir posse do servidor...", true, why) {
                        self.roles.confirm_transfer = Some(m.user.clone());
                        ui.close();
                    }
                }
                if any {
                    ui_kit::menu_separator(ui);
                }
                let pos = ui.min_rect().left_top();
                self.person_menu_ui(ui, &user, crate::context_menu::Origin::Online, crate::context_menu::Lead::None, pos);
            });
            if m.server_muted && mine.outranks(theirs) {
                if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, Some(ph::MICROPHONE), "Liberar microfone").on_hover_text("Está silenciada no servidor").clicked() {
                    self.admin(AdminCmd::Mute { user: m.user.id, muted: false });
                }
            } else if m.server_muted {
                ui_kit::pill(ui, &format!("{} silenciada", crate::app::ICON_MUTED), theme::PERIGO_FUNDO(), theme::AO_VIVO_TINTA());
            }
            let editable = !me && theirs != Role::Owner && (mine == Role::Owner || theirs < mine) && mine.can_admin();
            if let Some(b) = &m.banned {
                // v1.1: banned — the pill with the reason on hover, and the way back in.
                let why = if b.reason.trim().is_empty() { "Banido".to_string() } else { format!("Banido: {}", b.reason.trim()) };
                ui_kit::pill(ui, &why, theme::PERIGO_FUNDO(), theme::AO_VIVO_TINTA());
                if self.i_allow(perm::BAN_MEMBERS) && ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Remover banimento").clicked() {
                    self.admin(AdminCmd::Unban { user: m.user.id });
                }
            } else if editable {
                let mut pick = theirs;
                egui::ComboBox::from_id_salt(("role", m.user.id)).width(120.0).selected_text(role_label(theirs)).show_ui(ui, |ui| {
                    for r in mine.assignable() {
                        let enabled = r == Role::Member || m.has_password;
                        ui.add_enabled_ui(enabled, |ui| {
                            ui.selectable_value(&mut pick, r, role_label(r)).on_disabled_hover_text("A pessoa precisa definir uma senha pessoal antes");
                        });
                    }
                });
                if pick != theirs {
                    self.admin(AdminCmd::SetRole { user: m.user.id, role: pick });
                }
            } else {
                ui_kit::pill(ui, role_label(theirs), theme::MOVEL(), role_color(theirs).unwrap_or(theme::NEVOA()));
            }
        });
    }

    // ------------------------------------------------------------ "Cargos" (v1.1)

    /// One permission of the editor matrix: its bit, its PT name and the story.
    const PERMS: &[(u64, &str, &str)] = &[
        (perm::VIEW_CHANNEL, "Ver canais", "Sem isto, os canais somem pra quem tem o cargo."),
        (perm::SEND_MESSAGES, "Enviar mensagens", "Escrever nos canais de texto."),
        (perm::ATTACH, "Enviar anexos", "Imagens e arquivos junto com a mensagem."),
        (perm::REACT, "Reagir", "Os emojis embaixo das mensagens."),
        (perm::CONNECT, "Entrar na voz", "Entrar nas salas."),
        (perm::SPEAK, "Falar", "O microfone na voz."),
        (perm::VIDEO, "Câmera", "Ligar a webcam."),
        (perm::STREAM, "Go Live", "Compartilhar a tela."),
        (perm::DELETE_MESSAGES, "Apagar mensagens", "As dos outros também (moderação)."),
        (perm::MUTE_MEMBERS, "Silenciar no servidor", "O muting que vale pra todos."),
        (perm::MOVE_MEMBERS, "Mover na voz", "Levar alguém pra outra sala."),
        (perm::STOP_STREAMS, "Encerrar Go Live", "Parar a transmissão de alguém."),
        (perm::DISCONNECT, "Desconectar da voz", "Tirar alguém da sala."),
        (perm::CREATE_EMOJIS, "Criar emojis", "Enviar emojis novos (sem poder renomear ou apagar os dos outros)."),
        (perm::MANAGE_EMOJIS, "Gerenciar emojis", "Renomear e apagar os emojis do servidor."),
        (perm::MENTION_EVERYONE, "Mencionar @todos", "Avisar o servidor inteiro com @todos."),
        (perm::BAN_MEMBERS, "Banir", "E também remover banimentos."),
        (perm::MANAGE_CHANNELS, "Gerenciar canais", "Criar, renomear, reordenar, apagar."),
        (perm::MANAGE_INVITES, "Gerenciar convites", "Criar e revogar convites."),
        (perm::MANAGE_ROLES, "Gerenciar cargos", "Criar, editar e dar cargos."),
        (perm::MANAGE_BADGES, "Gerenciar badges", "Conceder badges na mão."),
        (perm::VIEW_AUDIT, "Registro de moderação", "Ler o registro."),
        (perm::RESET_PASSWORDS, "Redefinir senhas", "Gerar os códigos de uso único."),
        (perm::ADMINISTRATOR, "Administrador", "Tudo acima; não dá pra tirar de alguém com cargo menor."),
        (perm::KICK_MEMBERS, "Expulsar", "Tirar o membro do servidor (a conta volta com um convite)."),
        (perm::MANAGE_GUILD, "Gerenciar servidor", "Editar o servidor e revogar convites."),
        (perm::PRIORITY_SPEAKER, "Falar com prioridade", "Subir ao palco na frente da fila."),
        (perm::SEND_TTS_MESSAGES, "Mandar /tts", "Mensagem que o cliente fala em voz alta."),
        (perm::EMBED_LINKS, "Links em cartão", "O link vira cartãozinho automático."),
        (perm::READ_MESSAGE_HISTORY, "Ler o histórico", "Ver as mensagens anteriores a você."),
        (perm::USE_EXTERNAL_EMOJIS, "Emojis de outros servidores", "Usar emoji de outro servidor que você está."),
        (perm::VIEW_GUILD_INSIGHTS, "Insights do servidor", "Ver as métricas do servidor."),
        (perm::DEAFEN_MEMBERS, "Ensurdecer no servidor", "O deafening que vale pra todos."),
        (perm::USE_VAD, "Detecção de voz", "Falar sem apertar nada (voice activity)."),
        (perm::CHANGE_NICKNAME, "Trocar o próprio apelido", "Mudar o próprio nickname."),
        (perm::MANAGE_NICKNAMES, "Trocar apelidos", "Mudar o nickname dos outros."),
        (perm::MANAGE_WEBHOOKS, "Gerenciar webhooks", "Criar e apagar webhooks."),
        (perm::USE_APPLICATION_COMMANDS, "Comandos de aplicativo", "Usar /comandos."),
        (perm::MODERATE_MEMBERS, "Silenciar por tempo", "Aplicar timeout num membro."),
        (perm::USE_SOUNDBOARD, "Soundboard", "Tocar os sons do servidor."),
        (perm::SEND_VOICE_MESSAGES, "Mensagens de voz", "Enviar áudio no chat."),
        (perm::SET_VOICE_CHANNEL_STATUS, "Status do canal de voz", "Colocar um status na sala de voz."),
        (perm::SEND_POLLS, "Enquetes", "Criar enquetes no chat."),
        (perm::PIN_MESSAGES, "Fixar mensagens", "Fixar e desafixar mensagens."),
        (perm::BYPASS_SLOWMODE, "Ignorar slowmode", "Falar mesmo com o canal em slowmode."),
    ];

    /// v1.3: the permission bits the "Permissões" editor shows — the ones that change what a
    /// person may do *inside* one channel (Discord's overwrite table covers these too). Titles
    /// and stories come from `PERMS`, in that order; the columns follow.
    const OVERRIDE_BITS: [u64; 8] = [
        perm::VIEW_CHANNEL,
        perm::SEND_MESSAGES,
        perm::ATTACH,
        perm::CONNECT,
        perm::SPEAK,
        perm::VIDEO,
        perm::STREAM,
        perm::MENTION_EVERYONE,
    ];

    /// The colour swatches of the editor (Discord's role palette, roughly).
    const ROLE_SWATCHES: [Color32; 10] = [
        Color32::from_rgb(0x99, 0xA7, 0xB5), Color32::from_rgb(0x1E, 0x21, 0x44),
        Color32::from_rgb(0xE9, 0x1B, 0x62), Color32::from_rgb(0xD3, 0x83, 0x0C),
        Color32::from_rgb(0xE6, 0x71, 0x0B), Color32::from_rgb(0x24, 0x80, 0x4A),
        Color32::from_rgb(0x28, 0x9B, 0x11), Color32::from_rgb(0x1F, 0x8A, 0x71),
        Color32::from_rgb(0x29, 0xA3, 0xA6), Color32::from_rgb(0x1D, 0x6F, 0xC9),
    ];

    fn roles_tab(&mut self, ui: &mut egui::Ui) {
        let may_edit = self.i_allow(perm::MANAGE_ROLES);
        // Discord's hierarchy, the one the hub enforces: an Admin/Owner reaches every role;
        // everybody else only the positions below their own highest custom role — and with no
        // role at all there is nothing below them. Admin/Owner are off the custom scale.
        let admin = self.my_role().can_admin();
        let top = self.my_top_position();
        let may_touch = |r: &CustomRole| may_touch_position(admin, top, r.position);
        // The editor's order picker is -3..=3; a role holder with no position left in it cannot
        // create one (the hub would refuse every choice).
        let may_create = admin || top.is_some_and(|t| t > -3);
        ui_kit::page_title(ui, "Cargos", Some("Cargos seus, com cor, ordem e permissões — eles somam poder em cima dos cargos fixos (Membro, Moderador, Admin, Dono)."));
        ui.add_space(space::S);

        // v1.3: `@everyone` — the server's base. Everything here is what a member has before any
        // custom role; the fixed ladder (Moderador/Admin/Dono) is added on top for those people.
        self.everyone_editor(ui, may_edit);
        ui.add_space(space::M);
        // The editor: creating (id = 0) or editing an existing one.
        if let Some(mut role) = self.roles.role_edit.take() {
            let creating = role.id == 0;
            let mut keep = true;
            egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new(if creating { "Novo cargo" } else { "Editando cargo" }).font(theme::semibold(13.5)).color(theme::GIZ()));
                ui.add(ui_kit::field(&mut role.name).hint_text("Nome do cargo (1 a 24)"));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Cor").font(theme::body(12.5)).color(theme::NEVOA()));
                    for sw in Self::ROLE_SWATCHES {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                        ui.painter().rect_filled(r, 4, sw);
                        let mine = format!("#{:02X}{:02X}{:02X}", sw.r(), sw.g(), sw.b());
                        if role.color != mine {
                            ui.painter().rect_stroke(r, 4, egui::Stroke::new(1.0, theme::PAREDE()), egui::StrokeKind::Inside);
                        }
                        if resp.clicked() {
                            role.color = mine;
                        }
                        resp.on_hover_text(role.color.clone());
                    }
                });
                egui::ComboBox::from_id_salt("role_position").width(120.0).selected_text(format!("Ordem: {}", role.position)).show_ui(ui, |ui| {
                    for p in -3..=3i64 {
                        // Only what the hierarchy allows; a higher position is a 403 from the hub.
                        if may_touch_position(admin, top, p) {
                            ui.selectable_value(&mut role.position, p, p.to_string());
                        }
                    }
                });
                // v1.3 (from Discord's own role shape): the emoji, the member-list grouping and
                // the right to be mentioned.
                let mut face = role.emoji.clone().unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Emoji").font(theme::body(12.5)).color(theme::NEVOA()));
                    ui.add(ui_kit::field(&mut face).hint_text("🔥").desired_width(56.0));
                    ui.checkbox(&mut role.hoist, "Grupo na lista de membros")
                        .on_hover_text("Discord: hoist — o cargo ganha um título próprio na lista de membros.");
                    ui.checkbox(&mut role.mentionable, "Mencionável")
                        .on_hover_text("Qualquer pessoa pode escrever @NomeDoCargo e avisar quem o tem.");
                });
                role.emoji = (!face.trim().is_empty()).then(|| face.trim().to_string());
                ui.add_space(space::S);
                ui.label(RichText::new("Permissões").font(theme::semibold(12.5)).color(theme::NEVOA()));
                ui.add_space(space::XS);
                // Discord's roles editor layout: one full-width row per permission — the
                // name and the story on the left, a native checkbox on the right. Native
                // widgets only: the theme paints them, hover and keyboard just work.
                egui::ScrollArea::vertical().id_salt("perm_matrix").max_height(320.0).auto_shrink([false, false]).show(ui, |ui| {
                    for (bit, title, desc) in Self::PERMS {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_min_width(ui.available_width() - 34.0);
                                ui.label(RichText::new(*title).font(theme::body(13.0)).color(theme::GIZ()));
                                ui.label(RichText::new(*desc).font(theme::body(11.0)).color(theme::NEVOA()));
                            });
                            let mut on = role.allow & bit != 0;
                            let resp = ui.checkbox(&mut on, "");
                            if resp.clicked() {
                                role.allow = if on { role.allow | bit } else { role.allow & !bit };
                            }
                            resp.on_hover_text(if on { format!("{title}: concedida") } else { format!("{title}: não concedida") });
                        });
                        ui.add_space(2.0);
                    }
                });
                ui.add_space(space::S);
                if may_edit {
                    ui.horizontal(|ui| {
                        if ui_kit::button(ui, Kind::Primary, None, if creating { "Criar cargo" } else { "Salvar" }).clicked() {
                            if creating {
                                self.admin(AdminCmd::CreateCustomRole { role: role.clone() });
                            } else {
                                self.admin(AdminCmd::UpdateCustomRole { role: role.clone() });
                            }
                            keep = false;
                        }
                        if ui_kit::button(ui, Kind::Ghost, None, "Cancelar").clicked() {
                            keep = false;
                        }
                    });
                }
            });
            if keep {
                self.roles.role_edit = Some(role);
            }
            ui.add_space(space::M);
        }
        // The list.
        ui_kit::section(ui, &format!("Cargos do servidor — {}", self.roles.custom.len()));
        ui.add_space(space::S);
        if self.roles.custom.is_empty() {
            ui_kit::hint(ui, "Nenhum cargo seu ainda. \"Criar cargo\" monta um com cor e permissões.");
        }
        if may_edit && may_create && self.roles.role_edit.is_none() && ui_kit::button(ui, Kind::Secondary, Some(ph::PLUS), "Criar cargo").clicked() {
            // The new role lands under my highest one, inside the picker's range.
            let position = if admin { 0 } else { top.map_or(-3, |t| (t - 1).min(3)) };
            self.roles.role_edit = Some(CustomRole {
                id: 0,
                name: String::new(),
                color: "#99A7B5".into(),
                position,
                allow: 0,
                hoist: false,
                mentionable: false,
                emoji: None,
            });
        }
        ui.add_space(space::S);
        let customs = self.roles.custom.clone();
        egui::Grid::new("custom_roles").spacing(egui::vec2(8.0, 4.0)).show(ui, |ui| {
            for r in &customs {
                let color = Color32::from_hex(r.color.get(1..).unwrap_or("99A7B5")).unwrap_or(theme::NEVOA());
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 6.0, color);
                ui.label(RichText::new(format!("{} {}", r.emoji.as_deref().unwrap_or(""), r.name).trim()).font(theme::semibold(13.0)).color(theme::GIZ()));
                let n = Self::PERMS.iter().filter(|(b, _, _)| r.allow & b != 0).count();
                let marks = match (r.hoist, r.mentionable) {
                    (true, true) => " · grupo · mencionável",
                    (true, false) => " · grupo",
                    (false, true) => " · mencionável",
                    (false, false) => "",
                };
                ui.label(RichText::new(format!("{n} permissões{marks}")).font(theme::body(11.5)).color(theme::NEVOA()));
                if may_edit && may_touch(r) {
                    if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Editar").clicked() {
                        self.roles.role_edit = Some(r.clone());
                    }
                    if ui_kit::button_sized(ui, Kind::Danger, Size::Small, None, "Apagar").on_hover_text("Os membros que o têm ficam sem ele (e sem o que ele dava).").clicked() {
                        self.admin(AdminCmd::DeleteCustomRole { id: r.id });
                    }
                }
                ui.end_row();
            }
        });
        ui.add_space(space::L);
        ui_kit::hint(ui, "A ordem pinta: o cargo mais alto de alguém decide a cor do nome. Dar cargos a alguém é no \"⋯\" da pessoa, em \"Membros e cargos\".");
    }

    /// v1.3: "Emojis" — the server's own emoji catalog: upload (a PNG/JPEG/WebP/GIF is cropped to
    /// 128×128 PNG by the hub), rename and delete. Uploaded ones show up in the picker's
    /// "Servidor" tab and in every `:name:` in the chat.
    fn emojis_tab(&mut self, ui: &mut egui::Ui) {
        // Discord separates creating an expression from managing the existing ones: uploading is
        // `CREATE_EMOJIS` *or* `MANAGE_EMOJIS`; renaming and deleting is `MANAGE_EMOJIS` alone.
        let may_create = self.i_allow(perm::CREATE_EMOJIS | perm::MANAGE_EMOJIS);
        let may_manage = self.i_allow(perm::MANAGE_EMOJIS);
        ui_kit::page_title(ui, "Emojis", Some("Os emojis do servidor. Escreva :nome: numa mensagem e o desenho aparece; no seletor eles ficam na aba \"Servidor\"."));
        ui.add_space(space::S);

        // The file dialog answers on its own thread.
        if let Some(rx) = self.roles.emoji_picking.as_ref() {
            match rx.try_recv() {
                Ok(Some((name, bytes))) => {
                    self.roles.emoji_name = name;
                    self.roles.emoji_msg = None;
                    self.roles.emoji_picking = None;
                    self.pending_emoji_file = Some(bytes);
                }
                Ok(None) | Err(std_mpsc::TryRecvError::Disconnected) => self.roles.emoji_picking = None,
                Err(std_mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.roles.emoji_picking.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
        }

        if may_create {
            // The form works on locals: a closure may borrow `self.roles` fields *or* call a
            // `&mut self` method, never both.
            let mut name = std::mem::take(&mut self.roles.emoji_name);
            let has_file = self.pending_emoji_file.is_some();
            let busy = self.roles.emoji_picking.is_some();
            let msg = self.roles.emoji_msg.clone();
            let mut pick = false;
            let mut send = false;
            egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new("Novo emoji").font(theme::semibold(13.5)).color(theme::GIZ()));
                ui.horizontal(|ui| {
                    ui.add(ui_kit::field(&mut name).hint_text("nome (2 a 32: a-z, 0-9 e _)").desired_width(220.0));
                    if ui.add_enabled_ui(!busy, |ui| ui_kit::button(ui, Kind::Secondary, Some(ph::FOLDER_OPEN), "Escolher imagem")).inner.clicked() {
                        pick = true;
                    }
                    let ready = has_file && !name.trim().is_empty();
                    if ui.add_enabled_ui(ready, |ui| ui_kit::button(ui, Kind::Primary, Some(ph::UPLOAD_SIMPLE), "Enviar")).inner.clicked() {
                        send = true;
                    }
                });
                if has_file {
                    ui.label(RichText::new("Imagem escolhida. Dê um nome e clique em \"Enviar\".").font(theme::body(11.5)).color(theme::NEVOA()));
                }
                if let Some(e) = msg {
                    ui_kit::notice_text(ui, ui_kit::Notice::Error, &e);
                }
            });
            self.roles.emoji_name = name;
            if pick {
                self.pick_emoji_file(ui.ctx());
            }
            if send {
                if let Some(file) = self.pending_emoji_file.take() {
                    self.roles.emoji_msg = None;
                    self.admin(AdminCmd::UploadEmoji { name: self.roles.emoji_name.trim().to_owned(), file });
                }
            }
            ui.add_space(space::M);
        }

        let list = self.emoji_textures.custom().to_vec();
        ui_kit::section(ui, &format!("Emojis do servidor — {}", list.len()));
        ui.add_space(space::S);
        if list.is_empty() {
            ui_kit::hint(ui, "Nenhum emoji do servidor ainda. O Discord chama de \"emoji do servidor\" o que qualquer pessoa do servidor pode usar em qualquer canal.");
            return;
        }
        // The rename editor, when open, sits above the grid.
        if let Some((id, mut name)) = self.roles.emoji_rename.take() {
            let mut keep = true;
            egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).outer_margin(egui::Margin { left: 0, right: 4, top: 2, bottom: 6 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new("Renomear emoji").font(theme::semibold(13.0)).color(theme::GIZ()));
                ui.add(ui_kit::field(&mut name).hint_text("nome novo").desired_width(220.0));
                ui.horizontal(|ui| {
                    if ui_kit::button(ui, Kind::Primary, None, "Salvar").clicked() {
                        self.admin(AdminCmd::RenameEmoji { id, name: name.trim().to_owned() });
                        keep = false;
                    }
                    if ui_kit::button(ui, Kind::Ghost, None, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });
            if keep {
                self.roles.emoji_rename = Some((id, name));
            }
            ui.add_space(space::S);
        }

        let mut rename_to: Option<(i64, String)> = None;
        let mut delete: Option<i64> = None;
        egui::Grid::new("server_emojis").spacing(egui::vec2(10.0, 6.0)).show(ui, |ui| {
            for e in &list {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
                crate::emoji::draw_custom_preview(ui, r, self.emoji_textures.custom_id(ui.ctx(), e.id));
                resp.on_hover_text(format!(":{}:", e.name));
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!(":{}:", e.name)).font(theme::semibold(13.0)).color(theme::GIZ()));
                    let who = e
                        .uploader
                        .and_then(|id| self.online.iter().find(|u| u.id == id).map(|u| u.shown_name().to_owned()))
                        .unwrap_or_else(|| "enviado por alguém que saiu".to_owned());
                    ui.label(RichText::new(who).font(theme::body(11.0)).color(theme::NEVOA()));
                });
                if may_manage {
                    if ui_kit::button_sized(ui, Kind::Secondary, Size::Small, None, "Renomear").clicked() {
                        rename_to = Some((e.id, e.name.clone()));
                    }
                    if ui_kit::button_sized(ui, Kind::Danger, Size::Small, None, "Apagar").clicked() {
                        delete = Some(e.id);
                    }
                }
                ui.end_row();
            }
        });
        if let Some((id, name)) = rename_to {
            self.roles.emoji_rename = Some((id, name));
        }
        if let Some(id) = delete {
            self.roles.confirm_delete_emoji = Some(id);
        }
        ui.add_space(space::L);
        ui_kit::hint(ui, "Apagar um emoji não apaga o histórico: as mensagens antigas ficam com o texto :nome:.");
    }

    /// v1.3: the native file dialog, on its own thread; the answer comes back as
    /// `roles.emoji_picking`, already read and named after the file.
    fn pick_emoji_file(&mut self, ctx: &egui::Context) {
        if self.roles.emoji_picking.is_some() {
            return;
        }
        let (tx, rx) = std_mpsc::channel();
        let owner = self.video.parent;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = crate::filedlg::open(owner, "Escolher a imagem do emoji", crate::filedlg::IMAGE_FILTER, false)
                .ok()
                .and_then(|v| v.into_iter().next())
                .and_then(|p| {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                    let bytes = std::fs::read(&p).ok()?;
                    Some((emoji_name_hint(&name), bytes))
                });
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.roles.emoji_picking = Some(rx);
    }

    /// v1.3: the `@everyone` editor — the base mask every member starts with. The same checkbox
    /// matrix as a custom role, saved with `AdminCmd::SetEveryonePermissions`.
    fn everyone_editor(&mut self, ui: &mut egui::Ui, may_edit: bool) {
        let mut mask = self.roles.everyone_draft.unwrap_or(self.roles.everyone_allow);
        let before = mask;
        let mut save = false;
        let mut reset = false;
        egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("@everyone").font(theme::semibold(13.5)).color(theme::GIZ()));
                ui.label(RichText::new("a base do servidor").font(theme::body(11.5)).color(theme::NEVOA()));
            });
            ui.label(
                RichText::new(
                    "Todo mundo começa com isto, tenha cargo ou não. Os cargos fixos (Moderador, Admin, Dono) somam a \
                     escada deles por cima; os cargos seus só acrescentam.",
                )
                .font(theme::body(11.5))
                .color(theme::NEVOA()),
            );
            ui.add_space(space::XS);
            egui::ScrollArea::vertical().id_salt("everyone_matrix").max_height(260.0).auto_shrink([false, false]).show(ui, |ui| {
                for (bit, title, desc) in Self::PERMS {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_min_width(ui.available_width() - 34.0);
                            ui.label(RichText::new(*title).font(theme::body(13.0)).color(theme::GIZ()));
                            ui.label(RichText::new(*desc).font(theme::body(11.0)).color(theme::NEVOA()));
                        });
                        let mut on = mask & bit != 0;
                        let resp = ui.add_enabled(may_edit, egui::Checkbox::new(&mut on, ""));
                        if resp.clicked() {
                            mask = if on { mask | bit } else { mask & !bit };
                        }
                        resp.on_hover_text(if on { format!("{title}: concedida") } else { format!("{title}: não concedida") });
                    });
                    ui.add_space(2.0);
                }
            });
            if may_edit {
                ui.add_space(space::S);
                let saved = self.roles.everyone_allow;
                ui.horizontal(|ui| {
                    if ui.add_enabled_ui(mask != saved, |ui| ui_kit::button(ui, Kind::Primary, None, "Salvar @everyone")).inner.clicked() {
                        save = true;
                    }
                    if ui.add_enabled_ui(mask != vox_proto::perm::DEFAULT_EVERYONE, |ui| ui_kit::button(ui, Kind::Ghost, None, "Restaurar o padrão")).inner.clicked() {
                        reset = true;
                    }
                });
            } else {
                ui.add_space(space::XS);
                ui_kit::hint(ui, "Só quem pode gerenciar cargos edita o @everyone.");
            }
        });
        if reset {
            mask = vox_proto::perm::DEFAULT_EVERYONE;
        }
        if save || reset {
            self.roles.everyone_draft = Some(mask);
            self.admin(AdminCmd::SetEveryonePermissions { allow: mask });
        } else if mask != before {
            self.roles.everyone_draft = Some(mask);
        }
    }

    /// v1.3: the name of a server emoji, if the list still has it.
    fn server_emoji_name(&self, id: i64) -> Option<String> {
        self.emoji_textures.custom().iter().find(|e| e.id == id).map(|e| e.name.clone())
    }

    /// Whether I have a permission — the same composition the hub does (`hub/src/perms.rs`):
    /// the fixed ladder, the editable `@everyone` base and the custom roles, OR-ed; any
    /// `ADMINISTRATOR` means the whole matrix.
    pub fn i_allow(&self, bit: u64) -> bool {
        self.my_mask() & bit != 0
    }

    /// My effective mask, as `i_allow` sees it. On a hub without roles (or before the personal
    /// password is set) it is the old fixed Member matrix, so nothing regresses.
    pub fn my_mask(&self) -> u64 {
        if !self.roles.supported || self.roles.account.is_some_and(|a| a.must_set_password) {
            return vox_proto::perm::DEFAULT_EVERYONE;
        }
        let custom = self
            .me
            .as_ref()
            .map(|me| {
                me.role_ids
                    .iter()
                    .filter_map(|id| self.roles.custom.iter().find(|r| r.id == *id))
                    .fold(0u64, |acc, r| acc | r.allow)
            })
            .unwrap_or(0);
        compose_mask(self.my_role(), self.roles.everyone_allow, custom)
    }

    /// v1.3: my highest custom-role position — the ceiling the hub applies to role management.
    /// `None` means "only `@everyone`": nothing is below me, so no role can be created, edited
    /// or deleted (Admin/Owner are outside the scale; the caller checks `can_admin`).
    pub fn my_top_position(&self) -> Option<i64> {
        self.me.as_ref().and_then(|me| {
            me.role_ids
                .iter()
                .filter_map(|id| self.roles.custom.iter().find(|r| r.id == *id))
                .map(|r| r.position)
                .max()
        })
    }

    /// Someone's custom-role colour: the paint of their highest role, if any (the fixed
    /// role colour wins over it in the UI, matching how Discord paints).
    pub fn user_custom_color(&self, user: &User) -> Option<Color32> {
        custom_color(user, &self.roles.custom)
    }

    /// v1.3: mirrors the server's roles into the chat's chip painter and `@` list (the role
    /// emoji is drawn by the member list, not here).
    pub(crate) fn sync_chat_roles(&mut self) {
        let roles = self.roles.custom.iter().map(|r| (r.id, r.name.clone(), role_color_of(r))).collect();
        self.chatx.set_roles(roles);
    }

    // ------------------------------------------------------------ "Canais"

    fn channels_tab(&mut self, ui: &mut egui::Ui) {
        ui_kit::page_title(ui, "Canais", Some("A ordem daqui é a da lateral. Apagar um canal de texto leva as mensagens dele junto."));
        // v1.1: the categories of the sidebar (Discord-style groups) — list, create, delete.
        self.categories_group(ui);
        ui.add_space(space::L);
        let mut chans = self.channels.clone();
        chans.sort_by_key(|c| (c.position, c.id));
        let ids: Vec<ChannelId> = chans.iter().map(|c| c.id).collect();
        let mut reorder: Option<Vec<ChannelId>> = None;
        for (kind, title) in [(ChannelKind::Text, "Canais de texto"), (ChannelKind::Voice, "Canais de voz")] {
            let of_kind: Vec<&vox_proto::Channel> = chans.iter().filter(|c| c.kind == kind).collect();
            if of_kind.is_empty() {
                continue;
            }
            ui_kit::section(ui, title);
            ui.add_space(space::S);
            ui_kit::group_frame().inner_margin(egui::Margin::symmetric(6, 6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, c) in of_kind.iter().enumerate() {
                    // Up / down swap with the neighbour of the same kind (what the sidebar shows).
                    let swap = |other: ChannelId| {
                        let mut v = ids.clone();
                        let (a, b) = (v.iter().position(|x| *x == c.id), v.iter().position(|x| *x == other));
                        if let (Some(a), Some(b)) = (a, b) {
                            v.swap(a, b);
                        }
                        v
                    };
                    let up = (i > 0).then(|| of_kind[i - 1].id);
                    let down = of_kind.get(i + 1).map(|n| n.id);
                    if let Some(v) = self.channel_row(ui, c, up.map(swap), down.map(swap)) {
                        reorder = Some(v);
                    }
                }
            });
            ui.add_space(space::L);
        }
        if let Some(ids) = reorder {
            self.admin(AdminCmd::ReorderChannels { ids });
        }
        self.new_channel_group(ui);
    }

    /// v1.2: the channel's extras editor commits here. Only what actually moved is sent: the
    /// topic when the text changed, and — on a voice room — the bitrate and the user limit when
    /// their boxes hold a number (an empty box means "leave it alone"). `None` when nothing
    /// changed, so no pointless 400 "nothing to change" comes back.
    fn save_channel(&mut self, c: &vox_proto::Channel, d: &ChannelDraft) {
        if let Some(req) = channel_extras_req(c, d) {
            self.admin(AdminCmd::EditChannel { id: c.id, req });
        } else {
            self.roles.editing_channel = None;
        }
    }

    /// One channel: its icon and name (or the rename field), then up, down, rename, "Acesso"
    /// (v0.9) and delete; the access editor opens right under it. Returns a new order.
    fn channel_row(&mut self, ui: &mut egui::Ui, c: &vox_proto::Channel, up: Option<Vec<ChannelId>>, down: Option<Vec<ChannelId>>) -> Option<Vec<ChannelId>> {
        let mut reorder = None;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
        if resp.hovered() {
            ui.painter().rect_filled(rect, radius::ROW, theme::ROW_HOVER());
        }
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if self.channel_row_line(&mut row, c, up, down, &mut reorder) {
            return None;
        }
        // "Canal privado" of this channel (v0.9), right under its row.
        let mine = self.roles.editing_access.as_ref().is_some_and(|(id, _)| *id == c.id);
        if let Some((id, mut draft)) = self.roles.editing_access.take_if(|_| mine) {
            let mut keep = true;
            egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).outer_margin(egui::Margin { left: 28, right: 4, top: 2, bottom: 6 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                access_fields(ui, &mut draft, &self.roles.members, self.roles.members_loaded, ("access", id));
                ui.add_space(space::S);
                // (One lamp button per view: a rename open at the same time keeps it.)
                let kind = if self.roles.renaming.is_some() { Kind::Secondary } else { Kind::Primary };
                ui.horizontal(|ui| {
                    if ui_kit::button_sized(ui, kind, Size::Small, None, "Salvar acesso").clicked() {
                        self.admin(AdminCmd::SetChannelAccess { id, private: draft.to_access() });
                    }
                    if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });
            if keep && self.roles.editing_access.is_none() {
                self.roles.editing_access = Some((id, draft));
            }
        }
        // v1.2: the extras of this channel (topic / bitrate / limit), right under its row.
        if self.roles.editing_channel == Some(c.id) {
            let mut draft = std::mem::take(&mut self.roles.channel_draft);
            let mut close = false;
            egui::Frame::new().fill(theme::NOITE()).corner_radius(radius::ROW).inner_margin(egui::Margin::symmetric(14, 10)).outer_margin(egui::Margin { left: 28, right: 4, top: 2, bottom: 6 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                let voice = c.kind == ChannelKind::Voice;
                if voice {
                    ui_kit::field_label(ui, "Qualidade (kbps) — de 8 a 384; 64 já dá para conversar, 128 sobra para música");
                    ui.add(ui_kit::field(&mut draft.bitrate).desired_width(120.0));
                    ui_kit::field_label(ui, "Limite de pessoas — 0 é sem limite");
                    ui.add(ui_kit::field(&mut draft.user_limit).desired_width(120.0));
                } else {
                    ui_kit::field_label(ui, "Tópico — uma linha, aparece no topo do canal");
                    ui.add(ui_kit::field(&mut draft.topic).desired_width(ui.available_width()));
                    if c.topic.trim().is_empty() {
                        ui_kit::hint(ui, "Sem tópico: o topo do canal mostra só o nome.");
                    }
                }
                ui.add_space(space::S);
                // (One lamp button per view: a rename open at the same time keeps it.)
                let kind = if self.roles.renaming.is_some() { Kind::Secondary } else { Kind::Primary };
                ui.horizontal(|ui| {
                    if ui_kit::button_sized(ui, kind, Size::Small, None, "Salvar").clicked() {
                        self.save_channel(c, &draft);
                        close = true;
                    }
                    if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.roles.editing_channel = None;
            } else {
                self.roles.channel_draft = draft;
            }
        }
        reorder
    }

    /// The line of [`App::channel_row`]; true while it shows the rename field.
    fn channel_row_line(&mut self, ui: &mut egui::Ui, c: &vox_proto::Channel, up: Option<Vec<ChannelId>>, down: Option<Vec<ChannelId>>, reorder: &mut Option<Vec<ChannelId>>) -> bool {
        let private_ok = self.chatx.features.private_channels;
        ui.spacing_mut().item_spacing.x = 4.0;
        let icon = match (c.kind, c.private.is_some()) {
            (_, true) => crate::app::ICON_PRIVATE,
            (ChannelKind::Text, false) => ph::HASH,
            (ChannelKind::Voice, false) => ph::SPEAKER_HIGH,
        };
        ui.label(RichText::new(icon).font(theme::body(size::ICON)).color(theme::NEVOA()));
        let renaming = matches!(&self.roles.renaming, Some((id, _)) if *id == c.id);
        if renaming {
            if let Some((id, name)) = self.roles.renaming.as_mut() {
                let r = ui.add(ui_kit::field(name).desired_width(200.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let (id, text) = (*id, name.trim().to_string());
                if ui_kit::button_sized(ui, Kind::Primary, Size::Small, None, "Salvar").clicked() || enter {
                    self.admin(AdminCmd::RenameChannel { id, name: text });
                }
                if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                    self.roles.renaming = None;
                }
            }
            return true;
        }
        ui.add(egui::Label::new(RichText::new(&c.name).color(theme::GIZ())).truncate().selectable(false));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let hover = if c.kind == ChannelKind::Text { "Apagar canal (e todas as mensagens dele)" } else { "Apagar sala (quem estiver nela sai da voz)" };
            if ui_kit::icon_button(ui, ph::TRASH, hover, IconState::Normal).clicked() {
                self.roles.confirm_delete = Some(c.id);
            }
            let editing = self.roles.editing_access.as_ref().is_some_and(|(id, _)| *id == c.id);
            if private_ok {
                let state = if editing { IconState::On } else { IconState::Normal };
                if ui_kit::icon_button(ui, ph::LOCK_SIMPLE, "Acesso: quem vê e entra neste canal (canal privado)", state).clicked() {
                    self.roles.editing_access = if editing { None } else { Some((c.id, AccessDraft::of(c.private.as_ref()))) };
                }
            }
            if ui_kit::icon_button(ui, ph::PENCIL_SIMPLE, "Renomear", IconState::Normal).clicked() {
                self.roles.renaming = Some((c.id, c.name.clone()));
            }
            // v1.2: the extras (topic on a text channel, bitrate and limit on a voice room). An
            // older hub has no such endpoint, so the button is not offered at all.
            if self.chatx.server_features.channel_extras {
                let what = if c.kind == ChannelKind::Text { "Editar o tópico do canal" } else { "Editar a qualidade e o limite de pessoas da sala" };
                if ui_kit::icon_button(ui, ph::SLIDERS_HORIZONTAL, what, IconState::Normal).clicked() {
                    self.roles.editing_channel = Some(c.id);
                    self.roles.channel_draft = ChannelDraft {
                        topic: c.topic.clone(),
                        // The room's quality comes back in bits per second; the editor speaks kbps.
                        bitrate: c.bitrate.map(|b| (b / 1000).to_string()).unwrap_or_default(),
                        user_limit: c.user_limit.map(|l| l.to_string()).unwrap_or_default(),
                    };
                }
            }
            // v1.1: which category the channel belongs to (Discord-style groups in the sidebar).
            let cat_button = ui_kit::icon_button(ui, ph::FOLDER_OPEN, "Categoria: onde o canal fica agrupado na barra lateral", IconState::Normal);
            let cats = self.categories.clone();
            egui::Popup::menu(&cat_button).id(egui::Id::new(("channel_category", c.id))).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_min_width(220.0);
                ui_kit::section(ui, "Categoria do canal");
                if ui_kit::menu_row(ui, ph::FOLDER_OPEN, "Sem categoria", false).on_hover_text("O canal fica solto no fim da lista").clicked() {
                    self.admin(AdminCmd::SetChannelCategory { id: c.id, category: None });
                    ui.close();
                }
                for cat in &cats {
                    let current = c.category_id == Some(cat.id);
                    let mark = if current { " ✓" } else { "" };
                    if ui_kit::menu_row(ui, ph::FOLDER_OPEN, &format!("{}{mark}", cat.name), false).on_hover_text(format!("Mover para a categoria {}", cat.name)).clicked() {
                        self.admin(AdminCmd::SetChannelCategory { id: c.id, category: Some(cat.id) });
                        ui.close();
                    }
                }
            });
            if ui.add_enabled_ui(down.is_some(), |ui| ui_kit::icon_button(ui, ph::CARET_DOWN, "Descer na lista", IconState::Normal)).inner.clicked() {
                *reorder = down.clone();
            }
            if ui.add_enabled_ui(up.is_some(), |ui| ui_kit::icon_button(ui, ph::CARET_UP, "Subir na lista", IconState::Normal)).inner.clicked() {
                *reorder = up.clone();
            }
            if c.private.is_some() {
                ui_kit::pill(ui, "privado", theme::MOVEL(), theme::NEVOA());
            }
        });
        false
    }

    /// "Novo canal": text or voice, the name and (v0.9) private from the start.
    /// v1.1 (Discord-style): the categories of the sidebar — the list (with "apagar") and the
    /// "Nova categoria" form (name + colour). Channels are assigned in their rows (the 📁 icon).
    fn categories_group(&mut self, ui: &mut egui::Ui) {
        ui_kit::section(ui, "Categorias");
        ui.add_space(space::S);
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            if self.categories.is_empty() {
                ui_kit::hint(ui, "Nenhuma categoria ainda: os canais ficam soltos, no topo da barra lateral.");
            }
            for cat in self.categories.clone() {
                let color = egui::Color32::from_hex(cat.color.get(1..).unwrap_or("5865F2")).unwrap_or(theme::NEVOA());
                // v1.2: this one is being edited (the context menu's "Editar categoria") — the
                // name and the colour become fields, with "Salvar".
                let editing = matches!(&self.roles.editing_category, Some((id, _)) if *id == cat.id);
                if editing {
                    if let Some((id, mut name)) = self.roles.editing_category.take_if(|_| true) {
                        let mut keep = true;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = space::S;
                            let (dot, _) = ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.0, color);
                            ui.add(ui_kit::field(&mut name).hint_text("Nome").desired_width(160.0));
                            ui.add(ui_kit::field(&mut self.roles.editing_category_color).hint_text("#5865F2").desired_width(90.0));
                            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui_kit::button_sized(ui, Kind::Primary, Size::Small, None, "Salvar").clicked() || enter {
                                self.save_category(id, &name);
                                keep = false;
                            }
                            if ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                        if keep && self.roles.editing_category.is_none() {
                            self.roles.editing_category = Some((id, name));
                        }
                    }
                    continue;
                }
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.0, color);
                    ui.label(egui::RichText::new(&cat.name).color(theme::GIZ()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(egui::RichText::new(format!("ordem {}", cat.position)).small().color(theme::NEVOA()));
                        if ui_kit::icon_button(ui, ph::TRASH, "Apagar categoria (os canais dela ficam soltos)", IconState::Normal).clicked() {
                            self.roles.confirm_delete_category = Some(cat.id);
                        }
                    });
                });
            }
            ui.separator();
            ui_kit::field_label(ui, "Nova categoria");
            ui.horizontal(|ui| {
                ui.add(ui_kit::field(&mut self.roles.new_category).hint_text("ex.: Jogos").desired_width(180.0));
                ui.add(ui_kit::field(&mut self.roles.new_category_color).hint_text("#5865F2").desired_width(90.0));
            });
            ui.add_space(space::S);
            let name = self.roles.new_category.trim().to_string();
            if ui.add_enabled_ui(!name.is_empty(), |ui| ui_kit::button(ui, Kind::Secondary, Some(ph::PLUS), "Criar categoria")).inner.clicked() {
                // A blank colour used to send a bare "#", which the hub answers with a 400
                // ("a cor precisa ser #rrggbb") — and that 400 was then reported as "não foi
                // possível conectar ao servidor", so creating a category looked like a dead hub.
                // The field is optional in the UI, so it falls back to the hub's own default.
                let typed = self.roles.new_category_color.trim();
                let color = if typed.is_empty() {
                    DEFAULT_CATEGORY_COLOR.to_string()
                } else if typed.starts_with('#') {
                    typed.to_string()
                } else {
                    format!("#{typed}")
                };
                let position = self.categories.len() as i32;
                self.admin(AdminCmd::CreateCategory { name, color, position });
                self.roles.new_category.clear();
                self.roles.new_category_color.clear();
            }
        });
    }

    /// v1.2: "Salvar" of the category being edited. The name is required (an empty one just
    /// closes the editor); the colour gets its `#` back when the person left it out, and a
    /// blank one falls back to the default instead of a bare "#".
    fn save_category(&mut self, id: ChannelId, name: &str) {
        self.roles.editing_category = None;
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        // Same rule as the create form above: a blank field means the hub's default colour,
        // not a bare "#" (which the hub refuses with a 400).
        let typed = self.roles.editing_category_color.trim();
        let color = if typed.is_empty() {
            DEFAULT_CATEGORY_COLOR.to_string()
        } else if typed.starts_with('#') {
            typed.to_string()
        } else {
            format!("#{typed}")
        };
        self.roles.editing_category_color.clear();
        // The order is the sidebar's business (the drag & drop), so this category's current
        // position goes back untouched — the hub writes what it is given.
        let position = self.categories.iter().find(|c| c.id == id).map_or(0, |c| c.position);
        self.admin(AdminCmd::EditCategory { id, name, color, position });
    }

    fn new_channel_group(&mut self, ui: &mut egui::Ui) {
        let private_ok = self.chatx.features.private_channels;
        ui_kit::section(ui, "Novo canal");
        ui.add_space(space::S);
        let mut create = false;
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.roles.new_voice, false, format!("{}  Texto", ph::HASH));
                ui.radio_value(&mut self.roles.new_voice, true, format!("{}  Voz", ph::SPEAKER_HIGH));
            });
            ui_kit::field_label(ui, "Nome do canal");
            let r = ui.add(ui_kit::field(&mut self.roles.new_channel).hint_text(if self.roles.new_voice { "ex.: Sala 3" } else { "ex.: jogatina" }).desired_width(280.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            // v1.1: which category the new channel starts in (Discord creates it inside the group).
            if !self.categories.is_empty() {
                ui_kit::field_label(ui, "Categoria");
                ui.horizontal(|ui| {
                    let current = self.roles.new_channel_category;
                    if ui.selectable_label(current.is_none(), "Sem categoria").clicked() {
                        self.roles.new_channel_category = None;
                    }
                    for cat in &self.categories {
                        if ui.selectable_label(current == Some(cat.id), &cat.name).clicked() {
                            self.roles.new_channel_category = Some(cat.id);
                        }
                    }
                });
            }
            if private_ok {
                let mut draft = std::mem::take(&mut self.roles.new_access);
                access_fields(ui, &mut draft, &self.roles.members, self.roles.members_loaded, ("access", ChannelId(-1)));
                self.roles.new_access = draft;
            }
            ui.add_space(space::S);
            let name = self.roles.new_channel.trim().to_string();
            // (One lamp button per view: while a channel's rename or access editor is open, its
            // "Salvar" is the main action.)
            let kind = if self.roles.renaming.is_some() || self.roles.editing_access.is_some() { Kind::Secondary } else { Kind::Primary };
            create = (ui.add_enabled_ui(!name.is_empty(), |ui| ui_kit::button(ui, kind, Some(ph::PLUS), "Criar canal")).inner.clicked() || enter) && !name.is_empty();
        });
        if create {
            let name = self.roles.new_channel.trim().to_string();
            let kind = if self.roles.new_voice { ChannelKind::Voice } else { ChannelKind::Text };
            let private = if private_ok { self.roles.new_access.to_access() } else { None };
            let category = self.roles.new_channel_category;
            self.admin(AdminCmd::CreateChannel { name, kind, private, category });
        }
    }

    // ------------------------------------------------------------ "Permissões" (v1.3)

    /// v1.3: "Permissões" — per-channel overwrites ("ver sala por cargo", Discord parity). Pick a
    /// channel (or a category), then one row per target (@everyone, every custom role, every
    /// person the hub applies overwrites to) with a tri-state cell per bit: ✓ allow, ✗ deny, —
    /// no entry (the server-wide base decides). "Salvar" sends the whole set with one `PUT`, the
    /// draft/confirm pattern the cargo and badge editors use.
    fn permissions_tab(&mut self, ui: &mut egui::Ui) {
        ui_kit::page_title(
            ui,
            "Permissões",
            Some("Quem vê e fala em cada canal — por cargo ou por pessoa, por cima da base do @everyone. Dono e Admin sempre têm acesso a tudo."),
        );
        // ---- the picker: categories and channels share the id space (the hub's overwrites work
        // on both). A channel that went takes the open editor with it.
        let mut channels = self.channels.clone();
        channels.sort_by_key(|c| (c.position, c.id));
        let categories = self.categories.clone();
        let label_of = |id: ChannelId| -> Option<String> {
            if let Some(cat) = categories.iter().find(|c| c.id == id) {
                return Some(format!("{}  {}", ph::FOLDER_OPEN, cat.name));
            }
            channels.iter().find(|c| c.id == id).map(|c| {
                let icon = if c.kind == ChannelKind::Voice { ph::SPEAKER_HIGH } else { ph::HASH };
                format!("{}  {}", icon, c.name)
            })
        };
        if self.roles.override_channel.is_some_and(|id| label_of(id).is_none()) {
            self.roles.override_channel = None;
            self.roles.override_base = None;
            self.roles.override_draft = None;
        }
        ui_kit::field_label(ui, "Canal ou categoria");
        let mut pick = self.roles.override_channel;
        let current = self.roles.override_channel.and_then(label_of).unwrap_or_else(|| "Escolha um canal...".to_string());
        egui::ComboBox::from_id_salt("override_channel_pick")
            .width(300.0)
            .selected_text(current)
            .show_ui(ui, |ui| {
                ui.set_min_width(280.0);
                if categories.is_empty() && channels.is_empty() {
                    ui.label(RichText::new("Nenhum canal ainda: crie um na aba \"Canais\".").color(theme::NEVOA()));
                }
                for cat in &categories {
                    ui.selectable_value(&mut pick, Some(cat.id), format!("{}  {}", ph::FOLDER_OPEN, cat.name));
                }
                for c in &channels {
                    let icon = if c.kind == ChannelKind::Voice { ph::SPEAKER_HIGH } else { ph::HASH };
                    ui.selectable_value(&mut pick, Some(c.id), format!("{}  {}", icon, c.name));
                }
            });
        if pick != self.roles.override_channel {
            let dirty = self.roles.override_draft.is_some() && self.roles.override_draft != self.roles.override_base;
            if dirty {
                // Unsaved changes: ask before dropping them (the confirmation floats over the window).
                if let Some(id) = pick {
                    self.roles.confirm_switch_override = Some(id);
                }
            } else {
                self.roles.override_channel = pick;
                self.roles.override_base = None;
                self.roles.override_draft = None;
                if let Some(id) = pick {
                    self.admin(AdminCmd::GetChannelOverrides(id));
                }
            }
        }
        ui.add_space(space::M);
        let Some(channel) = self.roles.override_channel else {
            ui_kit::hint(ui, "Escolha um canal (ou uma categoria) acima para editar quem vê e fala nele.");
            return;
        };
        let Some(mut draft) = self.roles.override_draft.clone() else {
            ui_kit::hint(ui, "Carregando as permissões deste canal...");
            return;
        };
        // ---- the grid: one row per target, one tri-state cell per bit.
        let cols: Vec<(u64, &'static str, &'static str, &'static str)> = Self::PERMS
            .iter()
            .filter(|(bit, _, _)| Self::OVERRIDE_BITS.contains(bit))
            .map(|(bit, title, desc)| (*bit, *title, *desc, override_icon(*bit)))
            .collect();
        // The rows: @everyone, every custom role, then the people the hub actually applies
        // overwrites to (`perms::channel_permissions` hands Admin and Owner the whole matrix, so
        // they are not offered; an entry they already carry goes back untouched on save).
        let mut targets: Vec<(OverwriteTarget, String, Option<Color32>, bool)> = Vec::new();
        targets.push((OverwriteTarget::Role(vox_proto::EVERYONE_ROLE), "@everyone".into(), None, true));
        for r in &self.roles.custom {
            let name = format!("{} {}", r.emoji.as_deref().unwrap_or(""), r.name).trim().to_string();
            targets.push((OverwriteTarget::Role(r.id), name, Some(role_color_of(r)), false));
        }
        if self.roles.members_loaded {
            for m in self.roles.members.iter().filter(|m| m.user.role < Role::Admin) {
                targets.push((OverwriteTarget::Member(m.user.id), m.user.shown_name().to_string(), None, false));
            }
        } else {
            ui_kit::hint(ui, "Carregando a lista de pessoas...");
        }
        const TARGET_W: f32 = 230.0;
        const CELL: f32 = 26.0;
        let my_mask = self.my_mask();
        ui_kit::group_frame()
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                // The header: one icon per column; the hover tells the whole story. Every row (and
                // the header) lays out the same prefix — 12 px dot slot, 4 px, then the name — so
                // the columns line up whether or not the row carries a role colour.
                ui.horizontal(|ui| {
                    ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                    ui.add_space(space::S);
                    ui.add_sized(
                        Vec2::new(TARGET_W - 16.0, 20.0),
                        egui::Label::new(RichText::new("Cargo / pessoa").font(theme::semibold(11.0)).color(theme::NEVOA())),
                    );
                    for (_, title, desc, icon) in &cols {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CELL), egui::Sense::hover());
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *icon, theme::body(13.0), theme::GIZ());
                        resp.on_hover_text(format!("{title} — {desc}"));
                    }
                });
                ui.add_space(space::XS);
                for (target, name, color, strong) in &targets {
                    ui.horizontal(|ui| {
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                        if let Some(c) = color {
                            ui.painter().circle_filled(dot.center(), 5.0, *c);
                        }
                        ui.add_space(space::S);
                        let text = RichText::new(name.clone())
                            .font(if *strong { theme::semibold(13.0) } else { theme::body(12.5) })
                            .color(color.unwrap_or(theme::GIZ()));
                        ui.add_sized(Vec2::new(TARGET_W - 16.0, 22.0), egui::Label::new(text).truncate());
                        for (bit, title, desc, _) in &cols {
                            let state = override_cell(&draft, *target, *bit);
                            // The hub refuses to grant a bit the caller does not have: the cell
                            // then cycles — (no entry) → ✗ → (no entry), never through ✓.
                            let grant_ok = my_mask & bit != 0;
                            let next = if grant_ok { (state + 1) % 3 } else if state == 0 { 2 } else { 0 };
                            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CELL), egui::Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, radius::BUTTON, theme::ROW_HOVER());
                            }
                            let (icon, tint) = match state {
                                1 => (ph::CHECK, theme::ONLINE),
                                2 => (ph::X, theme::AO_VIVO),
                                _ => (ph::MINUS, theme::NEVOA()),
                            };
                            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, theme::body(13.0), tint);
                            let now = match state {
                                1 => "liberada neste canal",
                                2 => "bloqueada neste canal",
                                _ => "sem entrada (a base do servidor decide)",
                            };
                            let to = match next {
                                1 => "liberar",
                                2 => "bloquear",
                                _ => "tirar a entrada",
                            };
                            if resp.clicked() {
                                set_override_cell(&mut draft, *target, *bit, next);
                            }
                            // `on_hover_text` consumes the response, so it goes last.
                            resp.on_hover_text(format!("{title}\n{desc}\n\nAgora: {now}. Clique para: {to}."));
                        }
                    });
                }
            });
        self.roles.override_draft = Some(draft);
        let dirty = self.roles.override_draft.as_ref() != self.roles.override_base.as_ref();
        ui.add_space(space::S);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S;
            if ui.add_enabled_ui(dirty, |ui| ui_kit::button_sized(ui, Kind::Primary, Size::Small, None, "Salvar")).inner.clicked() {
                if let Some(list) = self.roles.override_draft.clone() {
                    self.admin(AdminCmd::SetChannelOverrides(channel, list));
                }
            }
            if ui.add_enabled_ui(dirty, |ui| ui_kit::button_sized(ui, Kind::Ghost, Size::Small, None, "Descartar")).inner.clicked() {
                self.roles.override_draft = self.roles.override_base.clone();
            }
            let n = self.roles.override_draft.as_ref().map_or(0, |v| v.len());
            let note = if n == 0 {
                "Sem entradas: a base do @everyone decide tudo neste canal.".to_string()
            } else {
                format!("{n} {}", if n == 1 { "entrada neste canal" } else { "entradas neste canal" })
            };
            ui.label(RichText::new(note).font(theme::body(11.0)).color(theme::NEVOA()));
        });
        ui.add_space(space::M);
        ui_kit::hint(
            ui,
            "✓ libera no canal, ✗ bloqueia no canal, — não tem entrada (a base do @everyone e os cargos decidem). \
             Ninguém libera uma permissão que não tem. Dono e Admin ignoram permissões de canal e não aparecem na lista.",
        );
    }

    // ------------------------------------------------------------ "Registro de moderação"

    fn audit_tab(&mut self, ui: &mut egui::Ui) {
        ui_kit::page_title(ui, "Registro de moderação", Some("Cada ação de moderação e de cargo, da mais recente para a mais antiga."));
        if !self.roles.audit_loaded {
            ui_kit::hint(ui, "Carregando...");
            return;
        }
        if self.roles.audit.is_empty() {
            ui_kit::hint(ui, "Nenhuma ação de moderação ainda.");
            return;
        }
        let now = crate::app::now_ms();
        let offset = crate::app::local_offset_min();
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            for e in &self.roles.audit {
                ui.horizontal_top(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(92.0, 18.0), Sense::hover());
                    ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, crate::app::format_time(e.at_ms, now, offset), theme::body(12.0), theme::NEVOA());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        match &e.actor {
                            Some(a) => ui.label(role_name_with(&a.username, a, &self.roles.custom, Some(theme::GIZ())).font(theme::semibold(13.5))),
                            None => ui.label(RichText::new("Host (linha de comando)").font(theme::semibold(13.5)).color(theme::GIZ())),
                        };
                        ui.label(RichText::new(audit_action_pt(&e.action)).color(theme::TEXTO()));
                        if let Some(t) = &e.target {
                            ui.label(role_name_with(&t.username, t, &self.roles.custom, Some(theme::GIZ())).font(theme::semibold(13.5)));
                        }
                        let d = audit_detail_pt(&e.action, &e.detail);
                        if !d.is_empty() {
                            ui.label(RichText::new(d).color(theme::NEVOA()));
                        }
                    });
                });
            }
        });
        if self.roles.audit_more {
            ui.add_space(space::M);
            if ui_kit::button(ui, Kind::Secondary, None, "Mais antigos").clicked() {
                let before = self.roles.audit.last().map(|e| e.id);
                self.admin(AdminCmd::Audit { before });
            }
        }
    }

    // ------------------------------------------------------------ "Configurações do servidor"

    fn server_tab(&mut self, ui: &mut egui::Ui) {
        ui_kit::page_title(ui, "Configurações do servidor", None);
        let mine = self.my_role();
        let account = self.roles.account.unwrap_or_default();
        let label_w = 150.0;
        ui_kit::section(ui, "Sobre este servidor");
        ui.add_space(space::S);
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui_kit::info_row(ui, label_w, "Nome", |ui| ui.label(RichText::new(&self.server_name).color(theme::GIZ())));
            let address = crate::brand::show_address(&self.session_url, true);
            ui_kit::info_row(ui, label_w, "Endereço", |ui| ui.label(RichText::new(address).monospace().color(theme::GIZ())));
            ui_kit::info_row(ui, label_w, "Seu cargo", |ui| ui_kit::pill(ui, role_label(mine), theme::MOVEL(), role_color(mine).unwrap_or(theme::GIZ())));
            if self.roles.members_loaded {
                let n = self.roles.members.len();
                ui_kit::info_row(ui, label_w, "Membros", |ui| ui.label(RichText::new(n.to_string()).color(theme::GIZ())));
            }
            ui_kit::info_row(ui, label_w, "Online agora", |ui| ui.label(RichText::new(self.online.len().to_string()).color(theme::GIZ())));
        });
        if self.host.runner.is_some() {
            ui.add_space(space::S);
            if ui_kit::button(ui, Kind::Secondary, Some(ph::HARD_DRIVES), "Meu servidor (portas, roteador, desligar)").clicked() {
                self.host.panel_open = true;
            }
        }
        ui.add_space(space::L);
        ui_kit::section(ui, "Posse do servidor");
        ui.add_space(space::S);
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            let owner = self.roles.members.iter().find(|m| m.user.role == Role::Owner).map(|m| m.user.shown_name().to_string());
            if account.no_owner {
                ui_kit::body_text(ui, "Este servidor ainda não tem dono.");
                ui_kit::hint(ui, "Quem hospeda vira dono entrando pelo próprio PC do servidor, ou com o código que a janela do servidor mostra.");
                if ui_kit::button(ui, Kind::Secondary, Some(ph::CROWN), "Reivindicar servidor...").clicked() {
                    self.roles.claim_open = true;
                    self.roles.claim_msg = None;
                }
            } else if let Some(o) = &owner {
                ui_kit::info_row(ui, label_w, "Dono", |ui| ui.label(role_name(o, Role::Owner, None).font(theme::semibold(13.5))));
            }
            if account.owner_pinned {
                ui_kit::hint(ui, "O dono está fixado no config.toml do servidor (owner = ...): para trocar, quem hospeda edita esse arquivo e reinicia o servidor.");
            } else if mine == Role::Owner {
                ui_kit::field_label(ui, "Transferir posse do servidor");
                ui_kit::hint(ui, "A pessoa vira a dona e você passa a Admin. Só aparece quem já tem senha pessoal.");
                let my_id = self.my_id();
                let candidates: Vec<MemberInfo> = self.roles.members.iter().filter(|m| Some(m.user.id) != my_id && m.has_password).cloned().collect();
                ui.horizontal(|ui| {
                    let chosen = self.roles.transfer_pick.and_then(|id| candidates.iter().find(|m| m.user.id == id));
                    let text = chosen.map(|m| m.user.shown_name().to_string()).unwrap_or_else(|| "Escolha uma pessoa".into());
                    egui::ComboBox::from_id_salt("transfer_owner_pick").width(220.0).selected_text(text).show_ui(ui, |ui| {
                        for m in &candidates {
                            ui.selectable_value(&mut self.roles.transfer_pick, Some(m.user.id), format!("{} ({})", m.user.shown_name(), role_label(m.user.role)));
                        }
                        if candidates.is_empty() {
                            ui.label(RichText::new("Ninguém com senha pessoal ainda.").color(theme::NEVOA()));
                        }
                    });
                    let pick = self.roles.transfer_pick.and_then(|id| candidates.iter().find(|m| m.user.id == id)).map(|m| m.user.clone());
                    if ui.add_enabled_ui(pick.is_some(), |ui| ui_kit::button(ui, Kind::Danger, Some(ph::CROWN), "Transferir posse...")).inner.clicked() {
                        self.roles.confirm_transfer = pick;
                    }
                });
            }
        });
        ui.add_space(space::L);
        ui_kit::section(ui, "Sua senha pessoal");
        ui.add_space(space::S);
        ui_kit::group_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui_kit::hint(
                ui,
                if account.has_password {
                    "Seu nome está protegido por uma senha pessoal. Para trocá-la, abra as Configurações."
                } else {
                    "Seu cargo exige uma senha pessoal. Defina uma nas Configurações para usar as permissões."
                },
            );
            ui.add_space(space::S);
            if ui_kit::button(ui, Kind::Secondary, Some(ph::GEAR_SIX), "Abrir configurações").clicked() {
                self.open_settings();
            }
        });
    }
}

/// The pages of the server window, in order: (tab, icon, name).
/// v1.3: the emoji name suggested by the picked file — lowercased, `a-z 0-9 _` only, 2 to 32
/// chars (the hub refuses anything else). A stem with nothing usable comes back empty, which the
/// form shows as "type a name".
fn emoji_name_hint(stem: &str) -> String {
    let mut out = String::new();
    for c in stem.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if c.is_ascii_uppercase() {
            out.push(c.to_ascii_lowercase());
        } else if c == '_' || c == '-' || c == ' ' || c == '.' {
            if !out.ends_with('_') {
                out.push('_');
            }
        }
    }
    let out = out.trim_matches('_').to_owned();
    out.chars().take(32).collect::<String>()
}

/// v1.3: the icon of one overwrite column (one per bit the editor shows).
fn override_icon(bit: u64) -> &'static str {
    match bit {
        perm::VIEW_CHANNEL => ph::EYE,
        perm::SEND_MESSAGES => ph::PAPER_PLANE_RIGHT,
        perm::ATTACH => ph::IMAGE,
        perm::CONNECT => ph::SPEAKER_HIGH,
        perm::SPEAK => ph::MICROPHONE,
        perm::VIDEO => ph::VIDEO_CAMERA,
        perm::STREAM => ph::SCREENCAST,
        _ => ph::AT,
    }
}

/// v1.3: the tri-state of one cell in the draft: 0 = "—" (no entry, the server-wide base decides),
/// 1 = "✓" (allow), 2 = "✗" (deny).
fn override_cell(overrides: &[ChannelOverride], target: OverwriteTarget, bit: u64) -> u8 {
    match overrides.iter().find(|o| o.target == target) {
        Some(o) if o.allow & bit != 0 => 1,
        Some(o) if o.deny & bit != 0 => 2,
        _ => 0,
    }
}

/// v1.3: moves one cell to `next`, the Discord way: allow and deny are exclusive per bit, and an
/// entry left without bits goes away ("—" = the server-wide base decides again). Bits outside the
/// editor's matrix survive — the `PUT` carries the whole set, so nothing else on the wire moves.
fn set_override_cell(overrides: &mut Vec<ChannelOverride>, target: OverwriteTarget, bit: u64, next: u8) {
    let pos = overrides.iter().position(|o| o.target == target);
    match (pos, next) {
        (Some(i), 0) => {
            let o = &mut overrides[i];
            o.allow &= !bit;
            o.deny &= !bit;
            if o.allow == 0 && o.deny == 0 {
                overrides.remove(i);
            }
        }
        (Some(i), 1) => {
            let o = &mut overrides[i];
            o.allow |= bit;
            o.deny &= !bit;
        }
        (Some(i), _) => {
            let o = &mut overrides[i];
            o.deny |= bit;
            o.allow &= !bit;
        }
        (None, 1) => overrides.push(ChannelOverride { target, allow: bit, deny: 0 }),
        (None, 2) => overrides.push(ChannelOverride { target, allow: 0, deny: bit }),
        (None, _) => {}
    }
}

const SERVER_PAGES: [(ServerTab, &str, &str); 8] = [
    (ServerTab::Members, ph::USERS, "Membros e cargos"),
    (ServerTab::Roles, ph::GAVEL, "Cargos"),
    (ServerTab::Emojis, ph::SMILEY, "Emojis"),
    (ServerTab::Channels, ph::HASH, "Canais"),
    (ServerTab::Permissions, ph::EYE, "Permissões"),
    (ServerTab::Invites, ph::ENVELOPE_SIMPLE, "Convites"),
    (ServerTab::Audit, ph::CLIPBOARD_TEXT, "Registro de moderação"),
    (ServerTab::Settings, ph::GEAR_SIX, "Configurações do servidor"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_errors_read_in_portuguese() {
        let e = |s: &str| anyhow::anyhow!("{s}");
        assert!(admin_error(&e("set role failed: HTTP 409 Conflict: they must set a personal password first")).contains("senha pessoal antes"));
        assert_eq!(admin_error(&e("server mute failed: HTTP 403 Forbidden: your role does not allow this")), "Seu cargo não permite isso.");
        assert!(admin_error(&e("disconnect failed: HTTP 409 Conflict: not in voice")).contains("não está em um canal de voz"));
        assert!(admin_error(&e("set password failed: HTTP 401 Unauthorized: wrong personal password")).contains("senha atual"));
        assert!(admin_error(&e("delete channel failed: HTTP 409 Conflict: the last text channel cannot be deleted")).contains("último canal"));
        assert!(admin_error(&e("members failed: HTTP 404 Not Found: ")).contains("versão antiga"));
        assert!(admin_error(&e("edit message failed: HTTP 403: blocked")).contains("um de vocês bloqueou"));
        assert!(!admin_error(&e("edit message failed: connection blocked by the firewall")).contains("bloqueou"));
    }

    /// The report that started this: a refused create-category (HTTP 400 "Bad Request") fell into
    /// the transport branch because the reason phrase contains "request", so it was shown as
    /// "não foi possível conectar ... porta 7890". A refusal must never read as a dead server.
    #[test]
    fn a_refused_category_is_not_a_dead_server() {
        let e = |s: &str| anyhow::anyhow!("{s}");
        let refused = e("create category failed: HTTP 400 Bad Request: a cor precisa ser #rrggbb");
        let msg = admin_error(&refused);
        assert!(msg.contains("#rrggbb"), "{msg}");
        assert!(!msg.contains("7890"), "{msg}");
        let msg = crate::backend::friendly(&refused);
        assert!(msg.starts_with("O servidor não aceitou"), "{msg}");
        // A real transport failure still says so, URL and all.
        let down = e("create category request: error sending request for url (http://10.0.0.2:7890/api/admin/categories)");
        assert!(crate::backend::friendly(&down).contains("porta 7890"));
    }

    #[test]
    fn audit_lines_read_in_portuguese() {
        assert_eq!(audit_action_pt(vox_proto::AUDIT_MOVE), "moveu");
        assert_eq!(audit_action_pt("something_new"), "something_new");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_SET_ROLE, "member -> moderator"), "de Membro para Moderador");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_MOVE, "Sala 1 -> Sala 2"), "de Sala 1 para Sala 2");
        assert_eq!(audit_action_pt(vox_proto::AUDIT_INVITE_CREATE), "criou o convite");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_INVITE_CREATE, "#1 86400s 5x"), "#1 · vale 24 horas · até 5 pessoas");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_INVITE_CREATE, "#2 sem prazo ilimitado"), "#2 · sem prazo · sem limite de pessoas");
    }

    /// v1.1 (kick/timeout parity): the two actions have their own words in the moderation log,
    /// and the refusals the hub answers them with read in Portuguese.
    #[test]
    fn kick_and_timeout_read_in_portuguese() {
        assert_eq!(audit_action_pt(vox_proto::AUDIT_KICK), "expulsou");
        assert_eq!(audit_action_pt(vox_proto::AUDIT_TIMEOUT), "silenciou por tempo");
        let e = |s: &str| anyhow::anyhow!("{s}");
        // The hierarchy refusal: English on the fixed ladder, PT on the custom-role rule.
        assert!(admin_error(&e("kick failed: HTTP 403 Forbidden: their role is not below yours")).contains("abaixo do seu"));
        assert!(admin_error(&e("silence failed: HTTP 403 Forbidden: o cargo deles não está abaixo do seu")).contains("abaixo do seu"));
        assert_eq!(admin_error(&e("kick failed: HTTP 403 Forbidden: your role does not allow this")), "Seu cargo não permite isso.");
        assert!(admin_error(&e("silence failed: HTTP 404 Not Found: ")).contains("versão antiga"));
        assert!(admin_error(&e("silence failed: HTTP 400 Bad Request: minutes must be 1-40320")).contains("40320"));
    }

    /// v1.1: the plumbing round-trip — `AdminCmd::KickUser`/`TimeoutUser` through `run_admin` and
    /// the `HubClient` land on the hub's mod routes with the bodies the routes expect, and the
    /// answer comes back as `AdminReply::Done`.
    #[tokio::test]
    async fn kick_and_timeout_cmds_reach_the_wire() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else { return };
                let sink = sink.clone();
                tokio::spawn(async move {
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
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}").await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        let hub = HubClient::new(&format!("http://{addr}")).unwrap();
        hub.set_token(Some("t".into()));
        let r = run_admin(&hub, &AdminCmd::KickUser(UserId(7), "briga".into())).await;
        assert!(matches!(r, Ok(AdminReply::Done)), "{r:?}");
        let req = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert!(req.starts_with("POST /api/mod/users/7/kick HTTP/1.1"), "{req}");
        assert!(req.contains(r#""reason":"briga""#), "{req}");

        let r = run_admin(&hub, &AdminCmd::TimeoutUser(UserId(7), 30, "flood".into())).await;
        assert!(matches!(r, Ok(AdminReply::Done)), "{r:?}");
        let req = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert!(req.starts_with("POST /api/mod/users/7/timeout HTTP/1.1"), "{req}");
        assert!(req.contains(r#""minutes":30"#), "{req}");
        assert!(req.contains(r#""reason":"flood""#), "{req}");
    }

    #[test]
    fn owner_messages_read_in_portuguese() {
        let e = |s: &str| anyhow::anyhow!("{s}");
        assert!(admin_error(&e("claim server failed: HTTP 403 Forbidden: wrong claim code")).starts_with("Código incorreto"));
        let proof = admin_error(&e(&format!("set password failed: HTTP 403 Forbidden: {}", vox_proto::ERR_OWNER_PROOF_REQUIRED)));
        assert!(proof.contains("127.0.0.1") && proof.contains("Código do servidor"), "{proof}");
        assert!(admin_error(&e("claim server failed: HTTP 409 Conflict: this server already has an owner")).contains("já tem dono"));
        assert!(admin_error(&e("claim server failed: HTTP 429 Too Many Requests: too many attempts, wait 2 s")).contains("Muitas tentativas"));
        assert!(admin_error(&e("transfer ownership failed: HTTP 409 Conflict: the owner is set in config.toml: change it there")).contains("config.toml"));
        assert!(admin_error(&e("transfer ownership failed: HTTP 409 Conflict: they must set a personal password first")).contains("senha pessoal antes"));
        assert_eq!(audit_action_pt(vox_proto::AUDIT_CLAIM_OWNER), "virou o Dono do servidor");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_CLAIM_OWNER, "pc-do-servidor"), "entrando pelo próprio PC do servidor");
        assert_eq!(audit_detail_pt(vox_proto::AUDIT_CLAIM_OWNER, "codigo"), "com o código do servidor");
        assert!(audit_action_pt(vox_proto::AUDIT_TRANSFER_OWNER).contains("transferiu a posse"));
    }

    #[test]
    fn private_channel_fields_round_trip() {
        assert_eq!(AccessDraft::default().to_access(), None, "public");
        let p = PrivateAccess { roles: vec![Role::Member], users: vec![UserId(9), UserId(4)] };
        let d = AccessDraft::of(Some(&p));
        assert!(d.private && d.member && !d.moderator);
        assert_eq!(d.to_access(), Some(PrivateAccess { roles: vec![Role::Member], users: vec![UserId(4), UserId(9)] }));
        let only_staff = AccessDraft { private: true, ..Default::default() };
        assert_eq!(only_staff.to_access(), Some(PrivateAccess::default()), "private with nobody: Dono and Admin only");
        assert_eq!(audit_action_pt(vox_proto::AUDIT_CHANNEL_ACCESS), "mudou o acesso do canal");
        let e = anyhow::anyhow!("move failed: HTTP 403 Forbidden: they have no access to that private channel");
        assert!(admin_error(&e).contains("canal privado"));
    }

    #[test]
    fn the_people_picker_offers_members_and_moderators_only() {
        let info = |id, name: &str, role| MemberInfo { user: User { id, username: name.into(), role, flags: 0, role_ids: Vec::new(), avatar: None, display_name: None, banner: None, avatar_animated: false, banner_animated: false }, has_password: false, server_muted: false, created_at_ms: 0, granted: 0, banned: None };
        let ms = vec![info(UserId(1), "dono", Role::Owner), info(UserId(2), "adm", Role::Admin), info(UserId(3), "ana", Role::Member), info(UserId(4), "anabela", Role::Moderator), info(UserId(5), "bia", Role::Member)];
        let names = |v: Vec<&MemberInfo>| v.iter().map(|m| m.user.username.clone()).collect::<Vec<_>>();
        assert_eq!(names(pick_candidates(&ms, &[], "an")), ["ana", "anabela"]);
        assert_eq!(names(pick_candidates(&ms, &[UserId(3)], "AN")), ["anabela"], "already chosen");
        assert!(pick_candidates(&ms, &[], "d").is_empty(), "Dono and Admin always have access: not offered");
        assert!(pick_candidates(&ms, &[], " ").is_empty());
    }

    #[test]
    fn staff_names_get_a_color_members_keep_theirs() {
        assert_eq!(role_color(Role::Member), None);
        assert!(role_color(Role::Owner).is_some() && role_color(Role::Moderator) != role_color(Role::Admin));
        assert_eq!(role_label(Role::Moderator), "Moderador");
    }

    /// v1.3: the name takes the colour of the member's highest custom role — biggest `position`,
    /// ties by id, the same ordering the hub uses. A role they do not hold never paints.
    /// v1.3: the app gates its own UI with the same math the hub enforces. If these two ever
    /// drift, the app either hides a button the hub would allow or offers one it will refuse.
    #[test]
    fn the_app_mask_is_the_hub_composition() {
        use vox_proto::perm;
        assert_eq!(compose_mask(Role::Member, perm::DEFAULT_EVERYONE, 0), perm::DEFAULT_EVERYONE);
        assert_eq!(compose_mask(Role::Member, 0, perm::SEND_MESSAGES), perm::SEND_MESSAGES);
        assert_eq!(compose_mask(Role::Member, 0, perm::ADMINISTRATOR), perm::GRANTABLE);
        assert_eq!(compose_mask(Role::Owner, 0, 0), perm::GRANTABLE);
        assert_eq!(compose_mask(Role::Moderator, 0, 0), perm::MODERATOR_BASE);
        // Bits outside GRANTABLE never leak into the UI mask, even from a malicious hub.
        assert_eq!(compose_mask(Role::Member, u64::MAX, u64::MAX), perm::GRANTABLE);
    }

    /// v1.3: the editor's hierarchy must be the hub's (`admin.rs::hierarchy_ceiling`): strict
    /// inequality, and no custom role means nothing below.
    #[test]
    fn the_hierarchy_is_the_hub_ceiling() {
        assert!(may_touch_position(true, None, 3), "Admin/Owner are off the scale");
        assert!(may_touch_position(false, Some(2), 1));
        assert!(!may_touch_position(false, Some(2), 2), "equal is not below");
        assert!(!may_touch_position(false, Some(2), 3));
        assert!(!may_touch_position(false, None, -3), "no custom role: nothing below");
    }

    #[test]
    fn the_highest_custom_role_paints_the_name() {
        let role = |id: i64, position: i64, color: &str| CustomRole { id, name: format!("r{id}"), color: color.into(), position, allow: 0, hoist: false, mentionable: false, emoji: None };
        let roles = vec![role(1, 2, "#112233"), role(2, 2, "#445566"), role(3, 9, "#778899")];
        let mut ana = User::new(UserId(1), "ana");
        ana.role_ids = vec![1, 2];
        assert_eq!(custom_color(&ana, &roles), Color32::from_hex("#445566").ok());
        ana.role_ids = vec![1];
        assert_eq!(custom_color(&ana, &roles), Color32::from_hex("#112233").ok());
        // The higher role exists, but it is not hers.
        ana.role_ids = vec![3];
        assert_eq!(custom_color(&ana, &roles), Color32::from_hex("#778899").ok());
        ana.role_ids.clear();
        assert_eq!(custom_color(&ana, &roles), None, "no role: the caller's fallback paints");
        // A broken colour never paints the wrong name.
        ana.role_ids = vec![4];
        assert_eq!(custom_color(&ana, &[role(4, 0, "not-a-colour")]), None);
    }

    /// Every permission bit has a row in the editor matrix — a bit the proto learns can
    /// never be invisible in the UI.
    #[test]
    fn the_permission_matrix_covers_every_grantable_bit() {
        let mut covered = 0u64;
        for (bit, title, desc) in App::PERMS {
            assert_eq!(bit.count_ones(), 1, "{title} é um bit único");
            assert!(!title.is_empty() && !desc.is_empty());
            covered |= bit;
        }
        assert_eq!(covered, perm::GRANTABLE, "o editor cobre exatamente as permissões concedíveis");
        assert_eq!(App::PERMS.len(), 45);
    }

    // ------------------------------------------------------------ the channel overwrites editor

    /// v1.3: the tri-state cells — allow and deny are exclusive per bit, an entry left without
    /// bits goes away ("—" = the base decides), and bits outside the editor's matrix survive the
    /// round trip (the `PUT` carries the whole set).
    #[test]
    fn override_cells_round_trip_the_draft() {
        let t = OverwriteTarget::Role(3);
        let mut d: Vec<ChannelOverride> = Vec::new();
        assert_eq!(override_cell(&d, t, perm::SPEAK), 0, "sem entrada");
        set_override_cell(&mut d, t, perm::SPEAK, 1);
        assert_eq!(d, vec![ChannelOverride { target: t, allow: perm::SPEAK, deny: 0 }]);
        set_override_cell(&mut d, t, perm::SPEAK, 2);
        assert_eq!(d, vec![ChannelOverride { target: t, allow: 0, deny: perm::SPEAK }], "deny limpa o allow do mesmo bit");
        set_override_cell(&mut d, t, perm::SEND_MESSAGES, 1);
        assert_eq!(override_cell(&d, t, perm::SPEAK), 2);
        assert_eq!(override_cell(&d, t, perm::SEND_MESSAGES), 1, "dois bits na mesma entrada");
        set_override_cell(&mut d, t, perm::SPEAK, 0);
        assert_eq!(override_cell(&d, t, perm::SEND_MESSAGES), 1, "sai só o bit pedido");
        set_override_cell(&mut d, t, perm::SEND_MESSAGES, 0);
        assert!(d.is_empty(), "entrada sem bits vai embora");
        // A member entry keeps the bits the editor does not show.
        let m = OverwriteTarget::Member(UserId(9));
        let mut d = vec![ChannelOverride { target: m, allow: perm::MANAGE_MESSAGES, deny: 0 }];
        set_override_cell(&mut d, m, perm::VIDEO, 2);
        assert_eq!(d, vec![ChannelOverride { target: m, allow: perm::MANAGE_MESSAGES, deny: perm::VIDEO }]);
    }

    // ------------------------------------------------------------ the channel's extras editor

    fn room(id: i64, kind: ChannelKind, topic: &str, bitrate: Option<i32>, limit: Option<i32>) -> vox_proto::Channel {
        vox_proto::Channel {
            id: ChannelId(id),
            name: format!("c{id}"),
            kind,
            position: id as i32,
            private: None,
            category_id: None,
            topic: topic.to_string(),
            bitrate,
            user_limit: limit,
        }
    }

    #[test]
    fn an_untouched_editor_sends_nothing() {
        let c = room(1, ChannelKind::Text, "um tópico", None, None);
        let d = ChannelDraft { topic: "um tópico".into(), bitrate: String::new(), user_limit: String::new() };
        assert!(channel_extras_req(&c, &d).is_none(), "nada mudou: o hub responderia 400 \"nothing to change\"");
    }

    #[test]
    fn the_topic_goes_when_the_text_changed() {
        let c = room(1, ChannelKind::Text, "velho", None, None);
        let d = ChannelDraft { topic: "  novo  ".into(), ..Default::default() };
        assert_eq!(channel_extras_req(&c, &d).unwrap().topic.as_deref(), Some("novo"), "vai aparado");
    }

    #[test]
    fn an_empty_topic_clears_it() {
        // Empty is a real change, not "leave it alone": the channel had a topic and now has none.
        let c = room(1, ChannelKind::Text, "some coisa", None, None);
        let d = ChannelDraft { topic: "   ".into(), ..Default::default() };
        assert_eq!(channel_extras_req(&c, &d).unwrap().topic.as_deref(), Some(""));
    }

    #[test]
    fn a_voice_room_sends_its_quality_and_limit() {
        // The boxes speak kbps (what Discord shows); the wire takes bits per second.
        let c = room(1, ChannelKind::Voice, "", None, None);
        let d = ChannelDraft { topic: String::new(), bitrate: "128".into(), user_limit: "5".into() };
        let req = channel_extras_req(&c, &d).unwrap();
        assert_eq!((req.bitrate, req.user_limit), (Some(128000), Some(5)));
    }

    #[test]
    fn the_quality_box_is_in_kbps_and_the_wire_in_bits() {
        // The number the label tells the person to type ("64") must survive: ×1000, not raw.
        let c = room(1, ChannelKind::Voice, "", None, None);
        let d = ChannelDraft { bitrate: "64".into(), ..Default::default() };
        assert_eq!(channel_extras_req(&c, &d).unwrap().bitrate, Some(64000));
        // And what the hub hands back (64000 bits/s) reads as 64 in the box, not 64000.
        let back = room(1, ChannelKind::Voice, "", Some(64000), None);
        assert_eq!(back.bitrate.map(|b| (b / 1000).to_string()).unwrap_or_default(), "64", "o valor que volta é mostrado em kbps");
    }

    #[test]
    fn a_quality_outside_the_hubs_range_is_dropped_not_refused() {
        // 4 kbps is under the hub's 8000 bits/s floor: sending it would be a 400 quoting bits per
        // second at somebody who typed kbps. The field is dropped instead and the box stays there.
        let c = room(1, ChannelKind::Voice, "", None, None);
        for typed in ["4", "500"] {
            let d = ChannelDraft { bitrate: typed.into(), user_limit: "5".into(), ..Default::default() };
            let req = channel_extras_req(&c, &d).unwrap();
            assert_eq!(req.bitrate, None, "{typed} kbps está fora de 8..=384");
            assert_eq!(req.user_limit, Some(5), "o outro campo não é perdido por causa dele");
        }
        let d = ChannelDraft { user_limit: "150".into(), ..Default::default() };
        assert_eq!(channel_extras_req(&c, &d), None, "150 pessoas está fora de 0..=99: nada a enviar");
    }

    #[test]
    fn an_empty_box_means_leave_it_alone() {
        // The boxes start with what the room has; an empty one is the person clearing it, which
        // must read as "unchanged" rather than as a 0 that would mean "unlimited".
        let c = room(1, ChannelKind::Voice, "", Some(64000), Some(3));
        let d = ChannelDraft::default();
        assert!(channel_extras_req(&c, &d).is_none());
    }

    #[test]
    fn a_voice_room_also_takes_a_topic() {
        // The topic is not text-only: a voice room keeps its own, and it is sent when it changes.
        let c = room(1, ChannelKind::Voice, "", Some(64000), None);
        let d = ChannelDraft { topic: "a sala do ranked".into(), ..Default::default() };
        let req = channel_extras_req(&c, &d).unwrap();
        assert_eq!(req.topic.as_deref(), Some("a sala do ranked"));
    }

    #[test]
    fn a_text_channel_never_carries_bitrate_or_limit() {
        // The hub ignores them on a text channel without validating, so sending them would be a
        // pointless "nothing to change" — they are not even offered there.
        let c = room(1, ChannelKind::Text, "", None, None);
        let d = ChannelDraft { topic: "fala".into(), bitrate: "128".into(), user_limit: "5".into() };
        let req = channel_extras_req(&c, &d).unwrap();
        assert_eq!((req.bitrate, req.user_limit), (None, None));
        assert_eq!(req.topic.as_deref(), Some("fala"));
    }

    #[test]
    fn a_number_that_does_not_parse_is_dropped() {
        // The box stays editable and nothing is written, rather than a 400 the person cannot act on.
        let c = room(1, ChannelKind::Voice, "", None, None);
        let d = ChannelDraft { topic: String::new(), bitrate: "muito".into(), user_limit: "5".into() };
        let req = channel_extras_req(&c, &d).unwrap();
        assert_eq!((req.bitrate, req.user_limit), (None, Some(5)));
    }

    #[test]
    fn the_name_is_never_in_the_extras_request() {
        // The rename is its own field on the row; the extras editor never rewrites the name, so a
        // channel cannot be renamed by saving a topic.
        let c = room(1, ChannelKind::Text, "", None, None);
        let d = ChannelDraft { topic: "x".into(), ..Default::default() };
        assert_eq!(channel_extras_req(&c, &d).unwrap().name, None);
    }
}
