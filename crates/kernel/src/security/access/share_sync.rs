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

    /// Which of `units` (of tenant `tenant`) lie inside the caller's unit fence — all of them when there is none — with
    /// one query per 500 units.
    pub(crate) async fn units_in_fence<D: crate::db::Executor>(
        &self,
        db: &D,
        tenant: TenantId,
        units: &[crate::tenancy::OrgId],
    ) -> Result<std::collections::HashSet<crate::tenancy::OrgId>, Error> {
        match self.fence() {
            None => Ok(units.iter().copied().collect()),
            Some(fence) => super::branch::within_many(db, tenant, units, &[fence]).await,
        }
    }

    /// The caller's unit fence as a condition on the raw unit column `org` (`None`: no fence), for entries the change
    /// feed adds outside the module's scope filter.
    pub(crate) fn fence_condition_on(&self, org: Expr) -> Option<Condition> {
        self.fence().map(|fence| super::branch::condition_on(self.tenant_id(), &[fence], org))
    }

    /// The shares of kind `kind` to the caller (giving `permission`) that ended or expired after position `after`
    /// (the end time and the share's id, keyset order) and before `until`, at most `limit` of each: the change
    /// feed of offline sync re-checks their records, so the devices of a former subject drop a record that is no
    /// longer shared with them (a share's end writes no change row of the module). Statements each giving
    /// `(object_id, end, id)` in keyset order, two per kind of subject (person, role, unit, API key): shares ended
    /// (revoked, withdrawn, record deleted), and shares still standing whose expiry passed. `None` when nothing can
    /// match.
    pub(crate) fn shares_ended_after(
        &self,
        tenant: TenantId,
        permission: &Permission,
        kind: &ShareKind,
        after: (Timestamp, uuid::Uuid),
        until: Timestamp,
        limit: u64,
    ) -> Option<Vec<SelectStatement>> {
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
        // Một nhóm câu mỗi loại người nhận (`subject_kind = ? AND subject_id IN (…)`), không một câu OR mọi người nhận:
        // SQLite không dùng index cho OR không chứa cột đầu của index, nên mỗi câu phải tự khớp tiền tố index.
        let mut kinds: Vec<(&'static str, Vec<uuid::Uuid>)> = Vec::new();
        for subject in &subjects {
            match kinds.iter_mut().find(|(kind, _)| *kind == subject.kind()) {
                Some((_, ids)) => ids.push(subject.id()),
                None => kinds.push((subject.kind(), vec![subject.id()])),
            }
        }
        let (at, id) = after;
        // Keyset `(end, id) > (at, id)`, end < `until` (mốc ổn định là `(until, nil)`: mục đúng mốc thuộc phần sau
        // mốc), theo `(end, id)`: index (tenant_id, subject_kind, subject_id, object_kind, end, id) — mỗi người nhận một
        // khoảng index từ vị trí; bên gọi gộp các câu rồi sắp (top `limit`).
        let statement = |end: &str,
                         extra: Condition,
                         (kind_name, ids): &(&str, Vec<uuid::Uuid>)| {
            let past = Condition::any().add(column(end).gt(sea_orm::Value::from(at))).add(
                Condition::all()
                    .add(column(end).eq(sea_orm::Value::from(at)))
                    .add(column("id").gt(id)),
            );
            Query::select()
                .columns(["object_id", end, "id"].map(|name| (Alias::new(TABLE), Alias::new(name))))
                .from(Alias::new(TABLE))
                .and_where(column("tenant_id").eq(tenant.as_uuid()))
                .and_where(column("object_kind").eq(kind.name()))
                .and_where(column("relation").is_in(relations.clone()))
                .and_where(column("subject_kind").eq(*kind_name))
                .and_where(column("subject_id").is_in(ids.iter().copied()))
                .cond_where(extra)
                .cond_where(past)
                // Cận dưới riêng (như `db::page`): index bắt đầu quét từ vị trí, không từ dòng cũ nhất của khách — OR
                // ở trên không dùng làm điểm bắt đầu được.
                .and_where(column(end).gte(sea_orm::Value::from(at)))
                .and_where(column(end).lt(sea_orm::Value::from(until)))
                .order_by_expr(column(end), sea_orm::sea_query::Order::Asc)
                .order_by_expr(column("id"), sea_orm::sea_query::Order::Asc)
                .limit(limit)
                .to_owned()
        };
        let mut statements = Vec::with_capacity(kinds.len() * 2);
        for group in &kinds {
            let ended = Condition::all().add(column("ended_at").is_not_null());
            statements.push(statement("ended_at", ended, group));
            let standing = Condition::all().add(column("ended_at").is_null());
            statements.push(statement("expires_at", standing, group));
        }
        Some(statements)
    }
}

#[cfg(test)]
#[path = "share_sync_plan_tests.rs"]
mod plan_tests;
