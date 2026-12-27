//! Links that outlive a split or a merge of tenants: the token in a mail sent before names the tenant that sent it, while
//! the data it is about may be with another one now ([`TenantDirectory::link_tenants`]).

use std::collections::VecDeque;

use super::directory::{CrossTenant, Kind, TenantDirectory};
use super::link_token::{MAX_TOKEN_LEN, split_link_token};
use super::relocate::received_from;
use super::{DEFAULT_TENANT, TenantContext, TenantId, ensure_serving};
use crate::error::{Error, ErrorKind};
use crate::time::Timestamp;

/// At most this many tenants are followed from one token: a wrong token costs one lookup in each of them.
const MAX_FOLLOWED: usize = 32;

/// The tenants that may hold what a link is about, one at a time: the tenant that issued the token, then, only when asked
/// for more, those its rows went to in a split or merge ([`TenantDirectory::link_tenants`]).
#[derive(Debug)]
pub struct LinkTenants<'t> {
    directory: TenantDirectory,
    reason: CrossTenant,
    request: Option<TenantContext>,
    raw: &'t str,
    issuer: TenantId,
    issued_at: Option<Timestamp>,
    step: Step,
    passed_over: Option<Error>,
    moved: bool,
}

#[derive(Debug)]
enum Step {
    /// The issuer was not given yet. `follow`: the token names it, so its rows can be followed.
    Issuer {
        follow: bool,
    },
    /// The tenants its rows went to, still to be looked up.
    Moved,
    Given(VecDeque<TenantId>),
}

impl<'t> LinkTenants<'t> {
    /// The part of the token the module checks in each tenant given.
    pub fn raw(&self) -> &'t str {
        self.raw
    }

    /// The tenant that issued the token. A **signed** raw part is verified with this tenant's keys
    /// ([`SecretKey::verification_keys_for`](crate::secret::SecretKey::verification_keys_for)), once and before looking
    /// anything up: they stay valid after the tenant was merged. The signature must cover the ID of the record.
    pub fn issued_by(&self) -> TenantId {
        self.issuer
    }

    /// When the token was issued, when the raw part says so and its signature was verified: a tenant split off before that
    /// moment is left out, because what left then cannot be what the link is about.
    #[must_use]
    pub fn issued_at(mut self, at: Timestamp) -> Self {
        self.issued_at = Some(at);
        self
    }

    /// The next tenant to look in; `None` when there is none left. A tenant that does not serve right now is passed over
    /// ([`ensure_complete`](Self::ensure_complete)), and so is any tenant other than the request's when the request came
    /// from a page on that tenant's own domain.
    pub async fn next(&mut self) -> Result<Option<TenantContext>, Error> {
        while let Some(found) = self.next_in_order().await? {
            match found {
                (tenant, Ok(())) => return Ok(Some(tenant)),
                (_, Err(error)) => self.passed_over = Some(error),
            }
        }
        Ok(None)
    }

    /// Like [`next`](Self::next), without passing anyone over: a tenant that does not serve right now is given too, with the
    /// error saying why. For a caller that may not go on to a later tenant before it knows this one's answer.
    pub(crate) async fn next_in_order(
        &mut self,
    ) -> Result<Option<(TenantContext, Result<(), Error>)>, Error> {
        loop {
            let id = match &mut self.step {
                Step::Issuer { follow } => {
                    self.step = if *follow { Step::Moved } else { Step::Given(VecDeque::new()) };
                    self.issuer
                }
                Step::Moved => {
                    let control = self.directory.registry().control();
                    let moved = received_from(control, self.issuer, self.issued_at, MAX_FOLLOWED);
                    let moved = moved.await?;
                    self.moved = !moved.is_empty();
                    self.step = Step::Given(moved.into());
                    continue;
                }
                Step::Given(tenants) => match tenants.pop_front() {
                    Some(id) => id,
                    None => return Ok(None),
                },
            };
            if let Some(found) = self.open(id).await? {
                return Ok(Some(found));
            }
        }
    }

    /// `Err` when a tenant given up to now was passed over because it does not serve right now: `tenant_maintenance` (503,
    /// it is being moved, split or merged) or `tenant_suspended`. Return it after a change that must reach every tenant, such
    /// as a refusal of mail, so that the caller tries again instead of believing it is done.
    pub fn ensure_complete(self) -> Result<(), Error> {
        self.passed_over.map_or(Ok(()), Err)
    }

    /// Whether rows of the issuer went to another tenant, whether or not that one can be opened now. Known once every tenant
    /// was given.
    pub(crate) fn has_moved(&self) -> bool {
        self.moved
    }

    async fn open(
        &self,
        id: TenantId,
    ) -> Result<Option<(TenantContext, Result<(), Error>)>, Error> {
        match &self.request {
            // Khách của chính request: không xuyên khách, không đếm.
            Some(request) if request.id() == id => return Ok(Some((request.clone(), Ok(())))),
            // Trang trên tên miền của khách khác không đổi được gì của khách này, dù token của ai.
            Some(request) if request.is_from_page_origin() => return Ok(None),
            _ => {}
        }
        let kind = if id == DEFAULT_TENANT { Kind::Platform } else { Kind::Tenant };
        self.directory.admit(&self.reason, kind)?;
        match self.directory.registry().tenant(id).await {
            Ok(tenant) => match ensure_serving(&tenant) {
                // Đã gộp, đã xoá: không còn gì ở đó, không phải bỏ sót.
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                state => Ok(Some((tenant, state))),
            },
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl TenantDirectory {
    /// The tenants to look in for what a link is about, for a token made with [`link_token`](super::link_token): like
    /// [`resolve_link_token`](Self::resolve_link_token), but the link keeps working once its data went to another tenant in
    /// a split or a merge. `request`, `reason`: as there. `Ok(None)`: the token is malformed; answer it, and a token no
    /// tenant has anything for, like any wrong one.
    ///
    /// **The caller opts in, link by link.** Use it for what a person must be able to do with an old mail (unsubscribe,
    /// withdraw a consent) and for what was handed out to last (a download shared by link, a public address). Not for a
    /// token that signs someone in, resets a password or accepts an invitation: those keep `resolve_link_token` and end
    /// with the tenant that issued them.
    ///
    /// Splits and merges are followed in the order they ran: a branch that left a tenant before the data came to it (the
    /// tenant split it off, then received the issuer in a merge) is not looked in.
    ///
    /// Following widens nothing: a tenant is only where to look next, and the module finds a row there by the hash of the
    /// raw part, or verifies the signature with the keys of [`issued_by`](LinkTenants::issued_by) first. After a merge
    /// there is exactly one tenant to look in. After a split the issuer is looked in first, and the new tenant when the
    /// issuer has nothing: a row that was copied (both tenants have it) is found at the issuer. A module whose links must
    /// reach both sides, such as a refusal of mail, goes on to the last tenant instead of stopping at the first, then calls
    /// [`ensure_complete`](LinkTenants::ensure_complete).
    ///
    /// ```
    /// use autoxide_kernel::error::Error;
    /// use autoxide_kernel::secret::sha256;
    /// use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantDirectory};
    ///
    /// const UNSUBSCRIBE: CrossTenant =
    ///     CrossTenant::new("news.unsubscribe", "Open the tenant named by the token of an unsubscribe link.");
    ///
    /// # async fn end_subscription(_: &TenantContext, _: &str) -> Result<bool, Error> { Ok(true) }
    /// async fn unsubscribe(
    ///     tenants: &TenantDirectory,
    ///     request: Option<&TenantContext>,
    ///     token: &str,
    /// ) -> Result<(), Error> {
    ///     let invalid = || Error::bad_request("news.link_invalid", "This link is not valid.");
    ///     let mut link = tenants.link_tenants(&UNSUBSCRIBE, request, token)?.ok_or_else(invalid)?;
    ///     let hash = sha256(link.raw());
    ///     while let Some(tenant) = link.next().await? {
    ///         // The subscription with `hash` in `tenant.db()`, ended; `false` when there is none.
    ///         if end_subscription(&tenant, &hash).await? {
    ///             return Ok(());
    ///         }
    ///     }
    ///     Err(invalid())
    /// }
    /// ```
    pub fn link_tenants<'t>(
        &self,
        reason: &CrossTenant,
        request: Option<&TenantContext>,
        token: &'t str,
    ) -> Result<Option<LinkTenants<'t>>, Error> {
        self.check(reason)?;
        let token = token.trim();
        if token.is_empty() || token.len() > MAX_TOKEN_LEN {
            return Ok(None);
        }
        let Some((named, raw)) = split_link_token(token) else { return Ok(None) };
        let issuer = named.or_else(|| request.map(TenantContext::id)).unwrap_or(DEFAULT_TENANT);
        Ok(Some(LinkTenants {
            directory: self.clone(),
            reason: *reason,
            request: request.cloned(),
            raw,
            issuer,
            issued_at: None,
            step: Step::Issuer { follow: named.is_some() },
            passed_over: None,
            moved: false,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::tenancy::{DatabaseRegistry, MAIN_PLACEMENT, TenantStatus};

    const LINKS: CrossTenant = CrossTenant::new("notes.links", "Open the tenant a link names.");

    // Trang trên tên miền của khách khác không mở được khách nào ngoài khách của trang, dù token nêu ai.
    #[tokio::test]
    async fn trang_cua_khach_khac_chi_mo_khach_cua_no() {
        let registry = DatabaseRegistry::single(Database::detached());
        let directory = TenantDirectory::new(registry, "notes", [LINKS], Default::default());
        let other = TenantContext::new(
            TenantId::from_uuid(uuid::Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            Database::detached(),
        );
        let named = format!("t{}.raw", DEFAULT_TENANT.as_uuid().simple());
        let first = async |request: &TenantContext, token: &str| {
            let mut link = directory.link_tenants(&LINKS, Some(request), token).unwrap().unwrap();
            // Chỉ khách cấp: lần hỏi sau tra sổ tách / gộp ở database điều khiển, test này không có.
            link.step = Step::Issuer { follow: false };
            link.next().await.unwrap().map(|tenant| tenant.id())
        };
        assert_eq!(first(&other, &named).await, Some(DEFAULT_TENANT));
        let page = other.clone().reached_from_page();
        assert_eq!(first(&page, &named).await, None);
        // Token không nêu khách: khách của chính trang.
        assert_eq!(first(&page, "raw").await, Some(other.id()));
    }
}
