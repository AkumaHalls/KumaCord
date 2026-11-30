//! Effective permissions (v1.2): the fixed ladder, the editable `@everyone` base and the custom
//! roles' allow bits, combined the way Discord does — additively, with `ADMINISTRATOR` meaning
//! every bit. The hub is the only authority: every endpoint and every WebSocket action that a
//! permission gates goes through [`may`], and the app merely mirrors the same mask in its UI.
//!
//! - Owner/Admin keep the whole matrix (`perm::GRANTABLE`); a custom role can never take a power
//!   from them.
//! - Moderador keeps its fixed moderation ladder ([`perm::MODERATOR_BASE`]) plus `@everyone`.
//! - Membro starts with `@everyone`; an empty base is a real "cannot send/reply/react/join"
//!   server, and a custom role hands the bits back (that is why the base is editable).
//! - Custom roles only ADD bits. There are no per-role deny bits: taking a permission away from
//!   a member means clearing it from `@everyone` and granting it to the roles that should have it.

use vox_proto::{perm, Role, User};

use crate::db;
use crate::state::AppState;

/// What the fixed ladder grants before `@everyone` and custom roles are OR-ed in.
pub fn fixed(role: Role) -> u64 {
    match role {
        Role::Owner | Role::Admin => perm::GRANTABLE,
        Role::Moderator => perm::MODERATOR_BASE,
        Role::Member => 0,
    }
}

/// Combines the three sources. `ADMINISTRATOR` in any of them means every grantable bit.
pub fn compose(role: Role, everyone: u64, custom: u64) -> u64 {
    let bits = fixed(role) | (everyone & perm::GRANTABLE) | (custom & perm::GRANTABLE);
    if bits & perm::ADMINISTRATOR != 0 {
        perm::GRANTABLE
    } else {
        bits
    }
}

/// The caller's effective mask, read fresh from the database (custom roles change at runtime).
pub async fn effective(s: &AppState, user: &User, role: Role) -> u64 {
    let everyone = s.everyone_allow();
    let id = user.id;
    let custom = s.db.call(move |c| db::custom_allow(c, id)).await.unwrap_or(0);
    compose(role, everyone, custom)
}

/// Does the caller have `bit`?
pub async fn may(s: &AppState, user: &User, role: Role, bit: u64) -> bool {
    effective(s, user, role).await & bit != 0
}

/// Does the caller have any of `bits`? (Discord's "create OR manage expressions", where
/// either power opens the same door.)
pub async fn may_any(s: &AppState, user: &User, role: Role, bits: u64) -> bool {
    effective(s, user, role).await & bits != 0
}

/// Everything the caller may hand to a custom role (nobody grants what they do not have).
pub async fn grantable(s: &AppState, user: &User, role: Role) -> u64 {
    effective(s, user, role).await & perm::GRANTABLE
}

/// The highest custom-role position one member holds (`None`: only `@everyone`). Used for the
/// role hierarchy: a custom role can only act on/assign roles below its own position.
pub async fn top_position(s: &AppState, user: vox_proto::UserId) -> Option<i64> {
    s.db.call(move |c| {
        c.query_row(
            "SELECT MAX(r.position) FROM custom_role_members m JOIN custom_roles r ON r.id = m.role_id WHERE m.user_id = ?1",
            [user],
            |r| r.get::<_, Option<i64>>(0),
        )
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn administrator_implies_every_bit() {
        assert_eq!(compose(Role::Member, 0, perm::ADMINISTRATOR), perm::GRANTABLE);
        assert_eq!(compose(Role::Owner, 0, 0), perm::GRANTABLE);
        assert_eq!(compose(Role::Admin, 0, 0), perm::GRANTABLE);
    }

    #[test]
    fn base_permissions_can_be_cleared_and_roles_give_them_back() {
        // An empty @everyone really means "no sending" for a member...
        assert_eq!(compose(Role::Member, 0, 0), 0);
        // ...and a custom role hands it back, without touching anything else.
        assert_eq!(compose(Role::Member, 0, perm::SEND_MESSAGES), perm::SEND_MESSAGES);
        // A moderator keeps the fixed ladder but loses the base bits an admin removed.
        let bits = compose(Role::Moderator, 0, 0);
        assert_eq!(bits, perm::MODERATOR_BASE);
        assert_eq!(bits & perm::SEND_MESSAGES, 0);
        // The default base is the old member matrix.
        assert_eq!(compose(Role::Member, perm::DEFAULT_EVERYONE, 0), perm::DEFAULT_EVERYONE);
    }
}
