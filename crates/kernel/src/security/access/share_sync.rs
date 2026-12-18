//! The share-aware scope as a raw condition, for the change feed of offline sync (`crate::sync`), which reads a
//! module's change table by hand. Kept out of `share.rs` by responsibility.

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, SelectStatement};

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

    /// The caller's unit fence as a condition on the raw unit column `org` (`None`: no fence), for entries the change
    /// feed adds outside the module's scope filter.
    pub(crate) fn fence_condition_on(&self, org: Expr) -> Option<Condition> {
        self.fence().map(|fence| super::branch::condition_on(self.tenant_id(), &[fence], org))
    }

    /// The records of kind `kind` whose share to the caller (giving `permission`) ended or expired after `from` (and no
    /// later than `to`, when given): the change feed of offline sync re-checks them, so the devices of a former subject
    /// drop a record that is no longer shared with them (a share's end writes no change row of the module).
    pub(crate) fn shares_ended_between(
        &self,
        tenant: TenantId,
        permission: &Permission,
        kind: &ShareKind,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> Option<SelectStatement> {
        let relations = kind.relations_giving(permission);
        // Key "chỉ bản ghi đã chọn" chỉ từng thấy bản ghi chia cho chính key: không báo bản ghi của chủ key.
        let key: Vec<ShareSubject> =
            self.api_key_id().map(ShareSubject::ApiKey).into_iter().collect();
        let subjects = if self.has_record_fence() {
            key
        } else {
            let mut subjects = self.share_subjects();
            subjects.extend(key);
            subjects
        };
        if relations.is_empty() || subjects.is_empty() {
            return None;
        }
        let column = |name: &str| Expr::col((Alias::new(TABLE), Alias::new(name)));
        let now = Timestamp::now();
        let until = to.map_or(now, |to| Ord::min(to, now));
        let mut anyone = Condition::any();
        for subject in &subjects {
            anyone = anyone.add(
                Condition::all()
                    .add(column("subject_kind").eq(subject.kind()))
                    .add(column("subject_id").eq(subject.id())),
            );
        }
        let mut ended = Condition::all().add(column("ended_at").gt(from));
        if let Some(to) = to {
            ended = ended.add(column("ended_at").lte(to));
        }
        let expired = Condition::all()
            .add(column("ended_at").is_null())
            .add(column("expires_at").gt(from))
            .add(column("expires_at").lte(until));
        Some(
            Query::select()
                .distinct()
                .column((Alias::new(TABLE), Alias::new("object_id")))
                .from(Alias::new(TABLE))
                .and_where(column("tenant_id").eq(tenant.as_uuid()))
                .and_where(column("object_kind").eq(kind.name()))
                .and_where(column("relation").is_in(relations))
                .cond_where(anyone)
                .cond_where(Condition::any().add(ended).add(expired))
                .to_owned(),
        )
    }
}
