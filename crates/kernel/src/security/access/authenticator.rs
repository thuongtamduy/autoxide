//! The [`Authenticator`] trait: how the kernel asks a module who is calling.

use uuid::Uuid;

use super::Principal;
use crate::error::Error;
use crate::tenancy::{TenantContext, TenantHint};

/// Authenticates a request: reads the value of the `Authorization` header and returns the calling party. A
/// module publishes this trait at startup (`context.provide::<dyn Authenticator>(…)`); the kernel attaches it
/// to every request.
///
/// Work that runs later as a person (a bulk import, a mail sent on their behalf, a unit's webhook) asks it again
/// through [`PrincipalSnapshot::recheck`](super::PrincipalSnapshot::recheck), with
/// [`acting_principal_of`](Self::acting_principal_of) / [`principal_of`](Self::principal_of) and
/// [`credential_active`](Self::credential_active). An authenticator that keeps the default `principal_of` (`None`)
/// refuses that work (`access_revoked`); so does one that keeps the default `credential_active` / `session_active`
/// (`false`) for work started with an API key, an OAuth grant or a sign-in session: an authenticator that issues such
/// credentials or keeps such sessions answers them, or nothing it started can run later. A server where no module
/// publishes this trait refuses that work too: nothing could check that the person may still act.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait Authenticator: Send + Sync {
    /// `authorization` is the whole header value (`None` when absent); `hint` is the tenant the request
    /// targets (domain, `Autoxide-Tenant` header) — credentials issued before tenancy existed do not carry a tenant,
    /// and the authenticator uses it to know which database to look in. The returned error is usually 401
    /// (missing, wrong, expired) or 403 (account locked).
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        hint: &TenantHint,
    ) -> Result<Principal, Error>;

    /// A user authenticated in the home tenant (`principal.tenant_id()`) asks to enter tenant `target` (header
    /// `Autoxide-Tenant`): delegation from the parent tenant, or time-limited support access. Returns
    /// a new `Principal` in tenant `target` (permissions by route of entry, [`Principal::with_access`]) or
    /// `None` when there is no route in. Recomputed on every request: revocation and expiry take effect
    /// on the next request. `hint` is the request's own hint (its caller address decides conditions on the
    /// route in). Default: no route in.
    ///
    /// When the caller has no grant or delegation naming `target`, read only the home or platform tenant, never
    /// `target`'s data: the kernel also calls this for a tenant that does not exist (with a fresh ID), and the
    /// result or error must not tell the two apart.
    async fn enter(
        &self,
        principal: &Principal,
        target: &TenantContext,
        hint: &TenantHint,
    ) -> Result<Option<Principal>, Error> {
        let _ = (principal, target, hint);
        Ok(None)
    }

    /// `true`: only [`enter`](Self::enter) decides who enters another tenant — platform staff with
    /// `kernel.tenants.operate` must also have a support access grant. Default
    /// `false`: the kernel's platform staff rule still applies.
    fn decides_entry(&self) -> bool {
        false
    }

    /// Current permissions of the user `user_id` in tenant `tenant`, without a request: to
    /// check that the person assigned a task has the source's permission, and to list people who can be
    /// granted a permission. `None`: there is no such active user (or the authenticator does not know).
    /// Default: `None`. The kernel also asks it when an AI agent uses an approval: an authenticator that keeps the
    /// default has every command that needs a permission, approved by one of the tenant's own people, refused with 409
    /// `kernel.approval_approver_revoked`.
    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        let _ = (tenant, user_id);
        Ok(None)
    }

    /// Permissions the user `user_id` of tenant `tenant` ACTS with now, without a request: something they set up that
    /// runs as them later (an automation rule). Unlike [`principal_of`](Self::principal_of) (their standing
    /// permissions, to check someone assigned or mentioned), limits on WHEN they may act — a membership's working
    /// hours — apply at the time of the run; limits on WHERE from (IP ranges) do not, as a run has no client address.
    /// Default: [`principal_of`](Self::principal_of).
    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.principal_of(tenant, user_id).await
    }

    /// Whether credential `credential` of tenant `tenant` (an API key or an OAuth grant, the value of
    /// [`Principal::credential_id`]) has not been revoked and may still be used: `false` also when the tenant's plan
    /// no longer allows that kind of credential. Something that later acts with the rights of the caller who set it up
    /// (an automation rule, a branch webhook) asks before each run and treats `false` as a revocation, so it takes
    /// effect even if its event never reached the module. A credential that merely expired still counts as active:
    /// what it set up keeps the rights it was given (bounded by the snapshot taken then). Default: `false` — an
    /// authenticator that does not say it can check a credential has its work refused rather than kept running after
    /// a revocation it cannot see.
    async fn credential_active(
        &self,
        tenant: &TenantContext,
        credential: Uuid,
    ) -> Result<bool, Error> {
        // Mặc định đóng: bộ xác thực không trả lời được thì coi như đã thu hồi, không phải "chắc còn".
        let _ = (tenant, credential);
        Ok(false)
    }

    /// Whether the sign-in session `session` of user `user_id` in tenant `tenant` is still live: not ended by signing out or by a
    /// revocation (revoke-all, password change, lock). A session that merely expired still counts as live, as for
    /// credentials: work keeps running while the person does nothing. Work that writes as the person now, started from a
    /// request that carried that session ([`PrincipalSnapshot::recheck`](super::PrincipalSnapshot::recheck) with
    /// `Rights::Acting`), asks before it starts and between its batches, and stops on `false`. Work
    /// started with an API key or an OAuth grant carries no session and asks [`credential_active`](Self::credential_active)
    /// instead. Only asked for a snapshot that carries a session ([`Principal::with_session`]), which only an
    /// authenticator that keeps sessions attaches. Default: `false` (closed, as for credentials).
    async fn session_active(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Uuid,
    ) -> Result<bool, Error> {
        let _ = (tenant, user_id, session);
        Ok(false)
    }

    /// Whether `role` is a role of tenant `tenant` (not a made-up id, nor another tenant's role): checked before
    /// something names a role to grant access with, such as a new sandbox's `role_id`, so a wrong id is refused
    /// with a clear error instead of granting nothing in silence. `None`: the authenticator does not keep roles,
    /// and the caller accepts the id as before. Default: `None`.
    async fn role_exists(&self, tenant: &TenantContext, role: Uuid) -> Result<Option<bool>, Error> {
        let _ = (tenant, role);
        Ok(None)
    }
}
