//! Events about user accounts that other modules react to without depending on the module that owns accounts
//! (`auth`), like [`crate::privacy::USER_DELETED`].
//!
//! [`ACCESS_REVOKED`]: every way into an account was cut — the account was locked out (a stranger may have had it,
//! e.g. the owner said "this was not me", or the email changed through SCIM), recovered by email, had every session
//! revoked with a password change, was disabled, or was deleted. Something the account set up to act on its behalf
//! later (an automation rule, a token) must stop until a person checks it.
//!
//! [`AccountLockOut`]: what another module does in the very transaction that locks an account out, when the order against
//! its own writes matters.
//!
//! [`AccountPresence`]: whether a person still has an account, here or in another tenant, and whether a caller's way in is
//! still open.
//!
//! [`API_KEY_REVOKED`] and [`OAUTH_REVOKED`]: one credential that acts for an account was revoked; what it set up
//! (an automation rule saved with an API key) must stop. [`revoked_credential`] reads its id.

use uuid::Uuid;

use crate::access::Principal;
use crate::db::TenantTx;
use crate::error::Error;
use crate::event::Delivered;
use crate::tenancy::TenantContext;

/// Called by the module that owns accounts inside the transaction that locks an account out because a stranger may have
/// had it (an [`ACCESS_REVOKED`] event with reason `locked_out` follows). For what must be undone up to exactly that
/// point: a write committed before the lock-out is seen here, one committed after it is not. One module publishes it
/// (`privacy`: consents recorded until then are void); anything else reacts to the event.
//
// Trong transaction chứ không qua event: event chỉ mang giờ của máy đã ghi nó, so với giờ của máy khác thì có thể ngược thứ tự.
#[async_trait::async_trait]
pub trait AccountLockOut: Send + Sync {
    /// Account `user_id` of `tenant` is being locked out in `transaction`. An error undoes the lock-out: only write to
    /// the module's own tables here, call nothing outside the database.
    async fn locked_out(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<(), Error>;
}

/// Where a person still has an account, answered by the module that owns accounts. For a module that keeps data about
/// people under their user id and must know whether that person is still there: an account may live in another tenant
/// than the data (staff of a parent tenant or of the platform, who work here through a delegation or a support grant, and
/// staff of the tenant a sandbox was copied from).
#[async_trait::async_trait]
pub trait AccountPresence: Send + Sync {
    /// Which of `user_ids` have no account in any tenant of the installation. Reads the last commit of every database a
    /// tenant lives on: one that does not answer is an error, never "gone", and so is a tenant being moved, split or merged
    /// meanwhile (`503 kernel.tenants_moving`: ask again later). Ask in batches (up to about a thousand), outside a
    /// transaction.
    async fn gone(&self, tenant: &TenantContext, user_ids: &[Uuid]) -> Result<Vec<Uuid>, Error>;

    /// Has every module of `tenant` delete what it keeps about those of `user_ids` who have no account in any tenant any
    /// more, and returns them: records [`USER_DELETED`](crate::privacy::USER_DELETED) in `tenant` for each, exactly as
    /// when an account of `tenant` itself is deleted. That event reaches only the tenant that had the account; this is for
    /// the other tenants the person worked in. The modules delete when the event reaches them, after this returns
    /// (`unstable::event::finished_everywhere` tells when all are done). Fails like [`gone`](Self::gone), then nothing is
    /// recorded.
    async fn forget_gone(
        &self,
        tenant: &TenantContext,
        user_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error>;

    /// Fails (401) when the way in `principal` came by (its session, API key or OAuth grant) was cut since the request
    /// was let in. Read inside `transaction`, the caller's write: after taking the lock that
    /// [`AccountLockOut::locked_out`] takes too, a lock-out that committed before is always seen, and one that commits
    /// later sees what the caller wrote. A caller whose account is in another tenant is not checked: a lock-out there
    /// takes no lock here.
    async fn still_signed_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error>;

    /// Whether `user_id` belongs in `tenant` now: they have an account in it, or may enter it with an account of another
    /// tenant (a delegation or a support grant in force).
    async fn belongs(&self, tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error>;
}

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
