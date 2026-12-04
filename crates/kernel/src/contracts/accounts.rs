//! Events about user accounts that other modules react to without depending on the module that owns accounts
//! (`auth`), like [`crate::privacy::USER_DELETED`].
//!
//! [`ACCESS_REVOKED`]: every way into an account was cut — the account was locked out (a stranger may have had it,
//! e.g. the owner said "this was not me", or the email changed through SCIM), recovered by email, had every session
//! revoked with a password change, was disabled, or was deleted. Something the account set up to act on its behalf
//! later (an automation rule, a token) must stop until a person checks it.
//!
//! [`API_KEY_REVOKED`] and [`OAUTH_REVOKED`]: one credential that acts for an account was revoked; what it set up
//! (an automation rule saved with an API key) must stop. [`revoked_credential`] reads its id.

use uuid::Uuid;

use crate::event::Delivered;

/// Name of the event emitted when every way into a user account was cut. `payload.after.user_id` is the
/// account's id and `payload.after.reason` says why (`locked_out`, `recovered`, `sessions_revoked`, `disabled`,
/// `deleted`).
pub const ACCESS_REVOKED: &str = "auth.access_revoked";

/// User id of an [`ACCESS_REVOKED`] event; `None` if the event is different or has the wrong shape.
pub fn revoked_user(event: &Delivered) -> Option<Uuid> {
    if event.name != ACCESS_REVOKED {
        return None;
    }
    event.payload.get("after")?.get("user_id")?.as_str()?.parse().ok()
}

/// Name of the event emitted when an API key was revoked; its subject is `auth.api_key:<id>`.
pub const API_KEY_REVOKED: &str = "auth.api_key_revoked";

/// Name of the event emitted when an OAuth grant (an approved MCP / OAuth client) was revoked; its subject is
/// `auth.oauth_grant:<id>`.
pub const OAUTH_REVOKED: &str = "auth.oauth_revoked";

/// Id of the credential (API key or OAuth grant, as [`Principal::credential_id`](crate::access::Principal::credential_id)
/// gives it) an [`API_KEY_REVOKED`] or [`OAUTH_REVOKED`] event names; `None` for another event or a wrong subject.
pub fn revoked_credential(event: &Delivered) -> Option<Uuid> {
    let prefix = match event.name.as_str() {
        API_KEY_REVOKED => "auth.api_key:",
        OAUTH_REVOKED => "auth.oauth_grant:",
        _ => return None,
    };
    event.subject.as_deref()?.strip_prefix(prefix)?.parse().ok()
}
