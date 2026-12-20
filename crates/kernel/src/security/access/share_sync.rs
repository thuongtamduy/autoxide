//! The share-aware scope as a raw condition, for the change feed of offline sync (`crate::sync`), which reads a
//! module's change table by hand. Kept out of `share.rs` by responsibility.

use sea_orm::sea_query::{
    Alias, Asterisk, Condition, Expr, ExprTrait as _, Order, Query, SelectStatement, UnionType,
};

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

    /// Runs [`shares_ended_after`](Self::shares_ended_after) on `connection` and merges its statements: at most `take`
    /// shares as `(record, (end, share id))`, in keyset order. Empty when nothing can match.
    pub(crate) async fn shares_ended<C: sea_orm::ConnectionTrait>(
        &self,
        connection: &C,
        (tenant, permission, kind): (TenantId, &Permission, &ShareKind),
        (after, until): ((Timestamp, uuid::Uuid), Timestamp),
        take: u64,
    ) -> Result<Vec<(uuid::Uuid, (Timestamp, uuid::Uuid))>, Error> {
        let Some(statements) =
            self.shares_ended_after(tenant, permission, kind, after, until, take)
        else {
            return Ok(Vec::new());
        };
        let mut ended = Vec::new();
        for statement in statements {
            for row in connection.query_all(&statement).await? {
                let record = row.try_get_by_index::<uuid::Uuid>(0)?;
                let at = row.try_get_by_index::<Timestamp>(1)?;
                ended.push((record, (at, row.try_get_by_index::<uuid::Uuid>(2)?)));
            }
        }
        // Nhiều câu (rất nhiều người nhận): mỗi câu đã là top `take` của phần nó; gộp lại rồi cắt.
        ended.sort_by_key(|(_, position)| *position);
        ended.truncate(usize::try_from(take).unwrap_or(usize::MAX));
        Ok(ended)
    }

    /// The shares of kind `kind` to the caller (giving `permission`) that ended or expired after position `after`
    /// (the end time and the share's id, keyset order) and before `until`, at most `limit` per statement: the change
    /// feed of offline sync re-checks their records, so the devices of a former subject drop a record that is no
    /// longer shared with them (a share's end writes no change row of the module). One statement (more only for
    /// very many subjects) giving `(object_id, end, id)` in keyset order, two branches per subject (the person, each role,
    /// unit and API key): shares ended (revoked, withdrawn, record deleted), and shares still standing whose expiry
    /// passed. `None` when nothing can match.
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
        // Mỗi người nhận hai nhánh (`subject_kind = ? AND subject_id = ?`), không một điều kiện OR / IN mọi người nhận: mỗi
        // nhánh là một khoảng index đã đúng thứ tự `(end, id)` nên dừng sau `limit` dòng (OR không chứa cột đầu index thì
        // SQLite không dùng index; IN nhiều id thì phải đọc hết rồi sắp). Mọi nhánh gửi chung MỘT câu `UNION ALL` (mỗi
        // nhánh bọc `SELECT * FROM (…)` vì SQLite không nhận ORDER BY / LIMIT trên một vế), câu ngoài chỉ sắp phần gộp
        // (tối đa `limit` dòng mỗi nhánh) — như `db::split`. Số câu không tăng theo số người nhận.
        let (at, id) = after;
        // Keyset `(end, id) > (at, id)`, end < `until` (mốc ổn định là `(until, nil)`: mục đúng mốc thuộc phần sau
        // mốc), theo `(end, id)`: index (tenant_id, subject_kind, subject_id, object_kind, end, id).
        let branch = |end: &str, extra: Condition, subject: &ShareSubject| {
            let past = Condition::any().add(column(end).gt(sea_orm::Value::from(at))).add(
                Condition::all()
                    .add(column(end).eq(sea_orm::Value::from(at)))
                    .add(column("id").gt(id)),
            );
            Query::select()
                .column((Alias::new(TABLE), Alias::new("object_id")))
                .expr_as(column(end), Alias::new(ENDS))
                .column((Alias::new(TABLE), Alias::new("id")))
                .from(Alias::new(TABLE))
                .and_where(column("tenant_id").eq(tenant.as_uuid()))
                .and_where(column("object_kind").eq(kind.name()))
                .and_where(column("relation").is_in(relations.clone()))
                .and_where(column("subject_kind").eq(subject.kind()))
                .and_where(column("subject_id").eq(subject.id()))
                .cond_where(extra)
                .cond_where(past)
                // Cận dưới riêng (như `db::page`): index bắt đầu quét từ vị trí, không từ dòng cũ nhất của khách — OR
                // ở trên không dùng làm điểm bắt đầu được.
                .and_where(column(end).gte(sea_orm::Value::from(at)))
                .and_where(column(end).lt(sea_orm::Value::from(until)))
                .order_by_expr(column(end), Order::Asc)
                .order_by_expr(column("id"), Order::Asc)
                .limit(limit)
                .to_owned()
        };
        // Rất nhiều người nhận: chia câu theo số giá trị bind (mỗi nhánh 10 + số quan hệ), không vượt trần tham số của
        // SQLite (32 766) — cùng trần với `db::newest`; người dùng bình thường một câu.
        let per_subject = 2 * (10 + relations.len());
        let size = (crate::db::BINDS_PER_STATEMENT / per_subject).clamp(1, SUBJECTS_PER_STATEMENT);
        let statements = subjects
            .chunks(size)
            .filter_map(|chunk| {
                let mut branches = Vec::with_capacity(chunk.len() * 2);
                for subject in chunk {
                    let ended = Condition::all().add(column("ended_at").is_not_null());
                    branches.push(branch("ended_at", ended, subject));
                    let standing = Condition::all().add(column("ended_at").is_null());
                    branches.push(branch("expires_at", standing, subject));
                }
                merged(branches, limit)
            })
            .collect();
        Some(statements)
    }
}

// Tên cột lúc kết thúc (`ended_at` hay `expires_at`) trong câu gộp.
const ENDS: &str = "ends_at";
// Số vế tối đa của một câu `UNION ALL` (SQLite: 500); nhiều hơn thì lồng thêm một tầng (`db::newest` thì chia câu,
// `BRANCHES_PER_STATEMENT`: ở đây một câu phải giữ được thứ tự gộp top-k).
const BRANCHES: usize = 200;
// Số người nhận tối đa của một câu, kể cả khi ít quan hệ (ít giá trị bind mỗi nhánh): giữ câu dưới 2 000 nhánh (độ dài
// câu, thời gian lập kế hoạch) — kích thước lớn nhất có test kế hoạch. Câu còn bị chia sớm hơn khi vượt trần bind.
const SUBJECTS_PER_STATEMENT: usize = 1000;

// `SELECT * FROM (<nhánh 1> UNION ALL … ) AS ended ORDER BY ends_at, id LIMIT limit`: mỗi nhánh bọc trong câu con, lồng
// theo nhóm `BRANCHES` vế. `None` khi không có nhánh nào.
fn merged(branches: Vec<SelectStatement>, limit: u64) -> Option<SelectStatement> {
    if branches.is_empty() {
        return None;
    }
    let mut level: Vec<SelectStatement> = branches;
    let mut depth = 0;
    loop {
        let wrapped: Vec<SelectStatement> = level
            .into_iter()
            .enumerate()
            .map(|(index, inner)| {
                Query::select()
                    .column(Asterisk)
                    .from_subquery(inner, Alias::new(format!("b{depth}_{index}")))
                    .to_owned()
            })
            .collect();
        let mut groups = Vec::with_capacity(wrapped.len().div_ceil(BRANCHES));
        let mut parts = wrapped.into_iter().peekable();
        while parts.peek().is_some() {
            let mut group = parts.by_ref().take(BRANCHES);
            let Some(mut first) = group.next() else { break };
            for part in group {
                first.union(UnionType::All, part);
            }
            groups.push(first);
        }
        depth += 1;
        if groups.len() <= 1 {
            let union = groups.pop()?;
            return Some(
                Query::select()
                    .column(Asterisk)
                    .from_subquery(union, Alias::new("ended"))
                    .order_by(Alias::new(ENDS), Order::Asc)
                    .order_by(Alias::new("id"), Order::Asc)
                    .limit(limit)
                    .to_owned(),
            );
        }
        level = groups;
    }
}

#[cfg(test)]
#[path = "share_sync_plan_tests.rs"]
mod plan_tests;
