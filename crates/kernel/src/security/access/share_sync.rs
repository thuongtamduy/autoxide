//! The share-aware scope as a raw condition, for the change feed of offline sync (`crate::sync`), which reads a
//! module's change table by hand. Kept out of `share.rs` by responsibility.

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};

use super::share::{TABLE, shared_ids};
use super::{Permission, Principal, ShareKind, ShareSubject};
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::time::Timestamp;

impl Principal {
    /// `scope_on` over raw columns, for a query the kernel writes by hand on the tenant's database
    /// (the change feed of offline sync): `id` is the record id column, `org` / `owner` its unit and owner columns.
    /// The same rule: the caller's scope OR a live share of the record, within the unit fence; for an API key for
    /// selected records, only what is shared with the key.
    pub(crate) fn scope_condition_on_shared(
        &self,
        tenant: TenantId,
        permission: &Permission,
        kind: &ShareKind,
        id: Expr,
        org: Expr,
        owner: Option<Expr>,
    ) -> Result<Condition, Error> {
        let reach = self.reach(permission).ok_or_else(|| self.refuse(permission))?;
        self.fresh_for(permission)?;
        let relations = kind.relations_giving(permission);
        let now = Timestamp::now();
        // Câu con đọc `kernel_shares` của đúng khách (cùng database với bảng của module).
        let shared = |subjects: &[ShareSubject]| {
            let mut statement = shared_ids(kind, &relations, subjects, now);
            statement.and_where(
                Expr::col((Alias::new(TABLE), Alias::new("tenant_id"))).eq(tenant.as_uuid()),
            );
            statement
        };
        let base = reach.condition_on(org.clone(), owner);
        let mut condition = if reach.everywhere() || relations.is_empty() {
            Condition::all().add(base)
        } else {
            Condition::all().add(
                Condition::any()
                    .add(base)
                    .add(id.clone().in_subquery(shared(&self.share_subjects()))),
            )
        };
        if let Some(fence) = self.fence() {
            condition = condition.add(super::branch::condition_on(self.tenant_id(), &[fence], org));
        }
        if self.has_record_fence() {
            let key: Vec<ShareSubject> =
                self.api_key_id().map(ShareSubject::ApiKey).into_iter().collect();
            condition = if relations.is_empty() {
                Condition::any()
            } else {
                condition.add(id.in_subquery(shared(&key)))
            };
        }
        Ok(condition)
    }
}
