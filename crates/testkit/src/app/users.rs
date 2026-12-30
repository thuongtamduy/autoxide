// Người dùng giả của `TestApp` (khai bằng `user` / `principal` / `user_in`…): bộ xác thực giả đọc chúng, và test
// đổi được giữa chừng (khoá người, hạ quyền, thu hồi key, kết thúc phiên đăng nhập) để thử việc chạy sau thay người
// dùng.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::tenancy::TenantHint;
use uuid::Uuid;

/// The fake users of a [`TestApp`](crate::TestApp): token → caller, plus the credentials revoked and the sign-in
/// sessions ended since. Cloning shares the same users. Changes take effect on the next request, and on the next
/// check of work that runs later as a user (`PrincipalSnapshot::recheck`) when the users were published to the
/// modules ([`TestAppBuilder::publish_users`](crate::TestAppBuilder::publish_users)).
#[derive(Clone, Default)]
pub struct FakeUsers(Arc<Inner>);

#[derive(Default)]
struct Inner {
    // `RwLock` của thư viện chuẩn: chỉ giữ trong lúc chép một `Principal`, không qua `await`.
    people: RwLock<HashMap<String, Principal>>,
    revoked: RwLock<HashSet<Uuid>>,
    ended: RwLock<HashSet<Uuid>>,
    // token → (người đã đăng nhập, phiên). Cất ngoài `people` vì chỉ người gọi của request mang phiên: `principal_of`
    // không mang, như module tài khoản thật.
    sessions: RwLock<HashMap<String, (Uuid, Uuid)>>,
}

/// `principal` as signed in long ago: every action that needs a recent sign-in now answers `step_up_required`
/// (401) — using a permission whose risk is destructive or money, or one named in `marked` (what a tenant lists as
/// sensitive, `auth.step_up_permissions`), and `Principal::require_fresh`. Give it to
/// [`TestAppBuilder::principal`](crate::TestAppBuilder::principal) or [`FakeUsers::set`]; a fake user without this is
/// never asked.
pub fn signed_in_long_ago(principal: Principal, marked: &[&str]) -> Principal {
    // Không ghi lúc xác thực = không biết, coi là đã cũ: không phụ thuộc đồng hồ. Cửa sổ chỉ cần là một giá trị.
    let marked = marked.iter().map(|name| (*name).to_owned());
    principal.with_step_up(StepUp::new(None, Duration::from_mins(15)).with_marked(marked))
}

impl FakeUsers {
    /// Sets the caller of `token` (a new user, or changed permissions — e.g. a demoted user). It stays in the tenant
    /// of the caller it replaces; a new token is in `principal`'s own tenant. Changing the
    /// permissions of a signed-in user ([`sign_in`](Self::sign_in)) does not sign them out; a token handed to another
    /// user, or turned into an API key or OAuth client, carries no session.
    pub fn set(&self, token: &str, principal: Principal) {
        let mut people = self.0.people.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        let principal = match people.get(token) {
            Some(old) => principal.in_tenant(old.tenant_id()),
            None => principal,
        };
        people.insert(token.to_owned(), principal);
    }

    /// Removes the caller of `token`, as when the account is deleted or locked: the token no longer authenticates,
    /// and lookups of that user find nobody (unless another token holds the same user).
    pub fn remove(&self, token: &str) {
        let mut people = self.0.people.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        people.remove(token);
        let mut sessions = self.0.sessions.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.remove(token);
    }

    /// Revokes credential `credential` (an API key or OAuth grant: `Principal::credential_id`): a token whose caller
    /// carries it no longer authenticates, and `credential_active` answers `false`.
    pub fn revoke(&self, credential: Uuid) {
        let mut revoked = self.0.revoked.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        revoked.insert(credential);
    }

    /// Signs the caller of `token` in: attaches a new sign-in session and returns its ID. Requests made with `token`
    /// from now on carry it, so work they start stops once [`end_session`](Self::end_session) ends it. Without this,
    /// a fake user has no session and only removal, lost permissions or a revoked credential stop their work.
    /// `None`: no fake user has this token, or the caller is an API key or OAuth client (those carry no session).
    pub fn sign_in(&self, token: &str) -> Option<Uuid> {
        let people = self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let principal =
            people.get(token).filter(|principal| principal.credential_id().is_none())?;
        let session = Uuid::now_v7();
        let mut sessions = self.0.sessions.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.insert(token.to_owned(), (principal.user_id(), session));
        Some(session)
    }

    /// Ends sign-in session `session` (sign-out, revoke-all, password change): a token whose caller carries it no
    /// longer authenticates, and work started in it is refused when checked again
    /// (`PrincipalSnapshot::recheck` with `Rights::Acting`: `actor_revoked`). [`sign_in`](Self::sign_in) again gives
    /// the token a new session.
    pub fn end_session(&self, session: Uuid) {
        let mut ended = self.0.ended.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        ended.insert(session);
    }

    fn ended(&self, session: Option<Uuid>) -> bool {
        let ended = self.0.ended.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        session.is_some_and(|session| ended.contains(&session))
    }

    /// The authenticator answering from these users.
    #[cfg(feature = "unstable")]
    pub fn authenticator(&self) -> Arc<dyn Authenticator> {
        Arc::new(FakeAuthenticator { users: self.clone(), fallback: None })
    }

    /// The authenticator answering from these users; a token, user or credential these users do not know goes to
    /// `fallback` (the authenticator a module publishes, e.g. `auth` in an end-to-end test: its real sign-ins work
    /// next to the fake users).
    pub(super) fn authenticator_over(
        &self,
        fallback: Option<Arc<dyn Authenticator>>,
    ) -> Arc<dyn Authenticator> {
        Arc::new(FakeAuthenticator { users: self.clone(), fallback })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty()
    }

    fn revoked(&self, credential: Option<Uuid>) -> bool {
        let revoked = self.0.revoked.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        credential.is_some_and(|credential| revoked.contains(&credential))
    }

    /// Adds the caller of `token` as declared on the builder (its own tenant).
    pub(super) fn insert(&self, token: String, principal: Principal) {
        let mut people = self.0.people.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        people.insert(token, principal);
    }

    /// Whether `user_id` is a fake user (in any tenant).
    fn knows(&self, user_id: Uuid) -> bool {
        let people = self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        people.values().any(|principal| principal.user_id() == user_id)
    }

    /// Whether some fake user carries credential `credential`.
    fn carries(&self, credential: Uuid) -> bool {
        let people = self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        people.values().any(|principal| principal.credential_id() == Some(credential))
    }

    fn by_token(&self, token: &str) -> Option<Principal> {
        let people = self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let principal = people.get(token).cloned()?;
        let sessions = self.0.sessions.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        Some(match sessions.get(token) {
            Some(&(user, session))
                if user == principal.user_id() && principal.credential_id().is_none() =>
            {
                principal.with_session(session)
            }
            _ => principal,
        })
    }

    /// User `user_id` of `tenant`: the caller signed in without a credential if there is one (the user themself),
    /// otherwise the first by token — a fixed choice, so a test does not depend on map order.
    fn by_user(&self, tenant: &TenantContext, user_id: Uuid) -> Option<Principal> {
        let people = self.0.people.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut found: Vec<(&String, &Principal)> = people
            .iter()
            .filter(|(_, principal)| {
                principal.user_id() == user_id && principal.tenant_id() == tenant.id()
            })
            .collect();
        found.sort_by_key(|(token, principal)| (principal.credential_id().is_some(), *token));
        found.first().map(|(_, principal)| (*principal).clone())
    }
}

/// Fake authenticator: token → the caller declared with [`TestAppBuilder::user`](crate::TestAppBuilder::user) or
/// [`TestAppBuilder::principal`](crate::TestAppBuilder::principal); what they do not know goes to `fallback` if any.
/// Entry into another tenant: a fake user has no way in (the kernel's platform staff rule applies to them, as
/// [`decides_entry`](Authenticator::decides_entry) stays `false`); a caller `fallback` authenticated enters by
/// `fallback`'s routes. A test of entry rules for real accounts (support grants) builds its app without fake users,
/// where the module's own `decides_entry` holds.
struct FakeAuthenticator {
    users: FakeUsers,
    fallback: Option<Arc<dyn Authenticator>>,
}

impl FakeAuthenticator {
    fn known_user(&self, tenant: &TenantContext, user_id: Uuid) -> Option<Principal> {
        self.users.by_user(tenant, user_id)
    }
}

#[async_trait::async_trait]
impl Authenticator for FakeAuthenticator {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        hint: &TenantHint,
    ) -> Result<Principal, Error> {
        let token = authorization.and_then(|value| value.strip_prefix("Bearer "));
        match token.and_then(|token| self.users.by_token(token)) {
            // Người giả có key đã thu hồi hay phiên đã kết thúc: hết hiệu lực, không chuyển sang bộ khác.
            Some(principal)
                if !self.users.revoked(principal.credential_id())
                    && !self.users.ended(principal.session_id()) =>
            {
                Ok(principal)
            }
            Some(_) => Err(invalid_token()),
            None => match &self.fallback {
                Some(fallback) => fallback.authenticate(authorization, hint).await,
                None => Err(invalid_token()),
            },
        }
    }

    async fn enter(
        &self,
        principal: &Principal,
        target: &TenantContext,
        hint: &TenantHint,
    ) -> Result<Option<Principal>, Error> {
        match &self.fallback {
            Some(fallback) if !self.users.knows(principal.user_id()) => {
                fallback.enter(principal, target, hint).await
            }
            _ => Ok(None),
        }
    }

    async fn role_exists(&self, tenant: &TenantContext, role: Uuid) -> Result<Option<bool>, Error> {
        match &self.fallback {
            Some(fallback) => fallback.role_exists(tenant, role).await,
            None => Ok(None),
        }
    }

    // Người dùng của test theo ID (cùng khách): như bộ xác thực thật tra quyền của người khác. Người giả không có
    // khung giờ hay điều kiện, nên quyền "chạy thay" của họ là quyền thường trực.
    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        match (self.known_user(tenant, user_id), &self.fallback) {
            (Some(principal), _) => Ok(Some(principal)),
            (None, Some(fallback)) => fallback.principal_of(tenant, user_id).await,
            (None, None) => Ok(None),
        }
    }

    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Principal>, Error> {
        match (self.known_user(tenant, user_id), &self.fallback) {
            (Some(principal), _) => Ok(Some(principal)),
            (None, Some(fallback)) => fallback.acting_principal_of(tenant, user_id).await,
            (None, None) => Ok(None),
        }
    }

    async fn credential_active(
        &self,
        tenant: &TenantContext,
        credential: Uuid,
    ) -> Result<bool, Error> {
        if self.users.revoked(Some(credential)) {
            return Ok(false);
        }
        match &self.fallback {
            // Key của người giả bộ khác không biết: chỉ danh sách thu hồi ở đây quyết.
            Some(fallback) if !self.users.carries(credential) => {
                fallback.credential_active(tenant, credential).await
            }
            _ => Ok(true),
        }
    }

    // Phiên của người giả còn tới khi test kết thúc nó (`end_session`).
    async fn session_active(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        session: Uuid,
    ) -> Result<bool, Error> {
        if self.users.ended(Some(session)) {
            return Ok(false);
        }
        match (self.known_user(tenant, user_id), &self.fallback) {
            (None, Some(fallback)) => fallback.session_active(tenant, user_id, session).await,
            _ => Ok(true),
        }
    }
}

fn invalid_token() -> Error {
    Error::unauthenticated("auth.invalid_token", "The token is not valid.")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hạ quyền giữ khách cũ; xoá làm token hết hiệu lực; thu hồi key làm `credential_active` sai và token của key
    // không còn xác thực được.
    #[tokio::test]
    async fn doi_nguoi_dung_gia_giua_chung() {
        let users = FakeUsers::default();
        let ann = Uuid::from_u128(1);
        let key = Uuid::from_u128(9);
        users.set("ann", Principal::new(ann, ["notes.write".to_owned()]));
        users.set("ann-key", Principal::new(ann, ["notes.write".to_owned()]).via_api_key(key));
        let authenticator = users.authenticator_over(None);
        let hint = TenantHint::default();
        let me = authenticator.authenticate(Some("Bearer ann"), &hint).await.unwrap();
        assert!(me.credential_id().is_none());
        users.set("ann", Principal::new(ann, Vec::<String>::new()));
        let me = authenticator.authenticate(Some("Bearer ann"), &hint).await.unwrap();
        assert!(!me.has(&autoxide_kernel::access::Permission::new("notes.write", "")));
        users.revoke(key);
        assert!(authenticator.authenticate(Some("Bearer ann-key"), &hint).await.is_err());
        // Phiên: kết thúc thì token hết hiệu lực; `set` đổi sang người khác không mang phiên theo.
        users.set("bob", Principal::new(Uuid::from_u128(2), Vec::<String>::new()));
        let session = users.sign_in("bob").unwrap();
        users.set("bob", Principal::new(Uuid::from_u128(3), Vec::<String>::new()));
        users.end_session(session);
        assert!(authenticator.authenticate(Some("Bearer bob"), &hint).await.is_ok());
        users.remove("ann");
        assert!(authenticator.authenticate(Some("Bearer ann"), &hint).await.is_err());
    }
}
