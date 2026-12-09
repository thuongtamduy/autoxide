//! Contract of the `auth` module for other modules: only what is here may be used from
//! outside (`autoxide_auth::api::…`).
//!
//! Other modules obtain the trait at startup:
//!
//! ```text
//! let users = context.require::<dyn autoxide_auth::api::Users>()?;
//! ```
//!
//! That module must be registered AFTER `auth` in `crates/app/src/modules.rs`.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// A user account. Never carries a password or its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct User {
    pub id: Uuid,
    /// Normalized email (surrounding whitespace removed, lowercased). Unique.
    pub email: String,
    /// Display name.
    pub name: String,
    /// When the account was locked; `None` means active.
    pub disabled_at: Option<Timestamp>,
    /// When the account owner confirmed (by mail) that `email` is theirs; `None`: not verified.
    pub email_verified_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Staff (has roles) or a tenant's buyer (no permissions) — step 34.
    pub realm: autoxide_kernel::access::Realm,
    /// Preferred language (`en`, `vi`) for mail and deferred notifications; `None`: follow the request.
    pub locale: Option<String>,
    /// Preferred IANA time zone; `None`: not set.
    pub time_zone: Option<String>,
}

impl User {
    /// An active account, created and last updated at `created_at`, with no verified email and no preferred
    /// language or time zone; set those with the `with_*` methods.
    pub fn new(
        id: Uuid,
        email: impl Into<String>,
        name: impl Into<String>,
        realm: autoxide_kernel::access::Realm,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            email: email.into(),
            name: name.into(),
            disabled_at: None,
            email_verified_at: None,
            created_at,
            updated_at: created_at,
            realm,
            locale: None,
            time_zone: None,
        }
    }

    /// Sets [`disabled_at`](Self::disabled_at).
    #[must_use]
    pub const fn disabled_at(mut self, disabled_at: Option<Timestamp>) -> Self {
        self.disabled_at = disabled_at;
        self
    }

    /// Sets [`email_verified_at`](Self::email_verified_at).
    #[must_use]
    pub const fn email_verified_at(mut self, verified_at: Option<Timestamp>) -> Self {
        self.email_verified_at = verified_at;
        self
    }

    /// Sets [`locale`](Self::locale).
    #[must_use]
    pub fn locale(mut self, locale: Option<String>) -> Self {
        self.locale = locale;
        self
    }

    /// Sets [`time_zone`](Self::time_zone).
    #[must_use]
    pub fn time_zone(mut self, time_zone: Option<String>) -> Self {
        self.time_zone = time_zone;
        self
    }
}

impl User {
    /// The account is still active (not locked).
    pub fn is_active(&self) -> bool {
        self.disabled_at.is_none()
    }
}

/// Looks up users. Other modules use this trait to check that a user ID exists
/// (no cross-module foreign key) and to display names.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`; macro
// này đổi hàm `async` thành hàm trả về `Box<dyn Future>` để gọi được.
#[autoxide_kernel::async_trait]
pub trait Users: Send + Sync {
    /// The user with ID `id` of tenant `tenant`, or `None` if there is none.
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error>;
}

/// A tenant's administrator: an active user with a role carrying every permission (role `admin`).
/// The `notifications` module uses it to send platform notifications (overdue subscription, nearing a limit…)
/// to the administrators of every tenant (step 35).
#[autoxide_kernel::async_trait]
pub trait TenantAdmins: Send + Sync {
    /// Active administrators of tenant `tenant`, ordered by ID.
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error>;
}

/// Data to create an account.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewAccount {
    pub email: String,
    pub name: String,
    /// `None`: the account has no password yet and cannot sign in with a password.
    pub password: Option<String>,
    /// Assign the `admin` role (every permission).
    pub admin: bool,
}

impl NewAccount {
    /// An account with no password yet and no admin role.
    pub fn new(email: impl Into<String>, name: impl Into<String>) -> Self {
        Self { email: email.into(), name: name.into(), password: None, admin: false }
    }

    /// Sets [`password`](Self::password).
    #[must_use]
    pub fn password(mut self, password: Option<String>) -> Self {
        self.password = password;
        self
    }

    /// Sets [`admin`](Self::admin).
    #[must_use]
    pub const fn admin(mut self, admin: bool) -> Self {
        self.admin = admin;
        self
    }
}

/// Creates an account. The binary uses this trait for the `autoxide user create` command; it does not
/// check permissions — the caller is responsible (the CLI command runs with the authority of the
/// server operator).
#[autoxide_kernel::async_trait]
pub trait Accounts: Send + Sync {
    /// Creates an account. Errors: invalid or already used email (`auth.email_taken`), password that
    /// fails the length rules (`validation_failed`).
    async fn create(&self, tenant: &TenantContext, account: NewAccount) -> Result<User, Error>;
}

/// A new invitation for the `autoxide user invite` command and for tenant provisioning (step 35).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewInvitation {
    pub email: String,
    pub name: Option<String>,
    /// Names of the tenant's roles assigned when the invitee accepts.
    pub roles: Vec<String>,
    /// Branch of the roles; `None`: the root branch.
    pub org_id: Option<Uuid>,
}

impl NewInvitation {
    pub fn new(email: impl Into<String>, roles: Vec<String>) -> Self {
        NewInvitation { email: email.into(), name: None, roles, org_id: None }
    }

    pub fn at(mut self, org_id: Uuid) -> Self {
        self.org_id = Some(org_id);
        self
    }

    /// Suggested display name for the invitee.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// The invitation just created; the mail goes out within a few minutes (job).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InvitationSummary {
    pub id: Uuid,
    pub email: String,
    pub expires_at: Timestamp,
}

impl InvitationSummary {
    pub fn new(id: Uuid, email: impl Into<String>, expires_at: Timestamp) -> Self {
        InvitationSummary { id, email: email.into(), expires_at }
    }
}

/// Invites a user by email. Does not check permissions — the caller is responsible (the CLI command
/// runs with the operator's authority, platform provisioning).
#[autoxide_kernel::async_trait]
pub trait Invitations: Send + Sync {
    /// Invites `invitation.email` to tenant `tenant`. Errors: invalid email, unknown role
    /// (`validation_failed`).
    async fn invite(
        &self,
        tenant: &TenantContext,
        invitation: NewInvitation,
    ) -> Result<InvitationSummary, Error>;
}

/// Tasks for the server operator when no one can sign in to do them through the API. The binary uses it for the
/// `autoxide user reset-mfa` command; does not check permissions — the CLI command runs with the operator's
/// authority.
#[autoxide_kernel::async_trait]
pub trait AccountRecovery: Send + Sync {
    /// Turns off two-step verification (TOTP and recovery codes) of the account with email `email`, as an
    /// administrator does through `DELETE /api/v1/auth/users/{id}/mfa`: for the sole admin who lost their
    /// device. Errors: no such account (`auth.account_not_found`).
    async fn reset_mfa(&self, tenant: &TenantContext, email: &str) -> Result<User, Error>;

    /// Removes every passkey of the account with email `email`, as an administrator does through
    /// `DELETE /api/v1/auth/users/{id}/passkeys`: for the sole admin who lost their device (then signs in
    /// again with a password). Returns the account and the number of passkeys removed. Errors:
    /// `auth.account_not_found`.
    async fn remove_passkeys(
        &self,
        tenant: &TenantContext,
        email: &str,
    ) -> Result<(User, u64), Error>;
}

/// A one-time code was sent to a phone number (step 47, sign-in by phone number).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhoneCodeSent {
    /// ID of the code; the user submits back the same code they received.
    pub id: Uuid,
    pub expires_at: Timestamp,
}

impl PhoneCodeSent {
    /// A code that was sent, valid until `expires_at`.
    pub fn new(id: Uuid, expires_at: Timestamp) -> Self {
        Self { id, expires_at }
    }
}

/// Sends and verifies one-time codes over SMS for phone-number sign-in (step 47).
/// A module of yours implements it (holding the rules for accepted numbers, send limits, the SMS sender) and plugs
/// it in with [`AuthExtensions::set_phone_codes`] because it registers after `auth`. None of the foundation modules
/// does, so phone sign-in answers 503 `auth.phone_sign_in_unavailable` until one is plugged in.
#[autoxide_kernel::async_trait]
pub trait PhoneCodes: Send + Sync {
    /// Sends a code to number `phone` (not normalized). Errors when the number is not accepted, too many sends, or SMS fails.
    async fn send(
        &self,
        tenant: &TenantContext,
        phone: &str,
        ip: Option<std::net::IpAddr>,
    ) -> Result<PhoneCodeSent, Error>;

    /// Verifies code `code` of `id`: correct, unexpired, unused → the verified number (single use).
    async fn verify(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<autoxide_kernel::unstable::phone::PhoneNumber, Error>;

    /// Records the number just verified as the number of account `user_id` (so other modules learn of it
    /// through `AccountVerification`). Ignored, without error, when the tenant's rules do not allow adding an
    /// account that uses the number.
    async fn record(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        phone: &autoxide_kernel::unstable::phone::PhoneNumber,
    ) -> Result<(), Error>;
}

/// Extension point of `auth` for modules registered later (like `OrderExtensions` of `orders`).
pub trait AuthExtensions: Send + Sync {
    /// Plugs in the sender / verifier of codes for phone-number sign-in. Plugging a second time: error.
    fn set_phone_codes(&self, codes: std::sync::Arc<dyn PhoneCodes>) -> Result<(), Error>;
}
