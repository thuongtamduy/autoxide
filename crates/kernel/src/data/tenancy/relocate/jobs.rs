//! Work a module queued for a later time (a publication, a reminder, a retry): the freeze step waits for due work only,
//! so what is not due yet travels with the record it is about ([`Relocation::follow_jobs`](super::Relocation::follow_jobs))
//! and runs once, at the tenant that has the record. A job is copied in the transaction of its record and deleted at the
//! source with it; no worker runs it in between: the source is `moving` or `merged`, the new tenant `provisioning`
//! (`job/execute.rs`).

use std::collections::{BTreeMap, HashMap, HashSet};

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query, Value};
use uuid::Uuid;

use super::policy::{Policies, Resolved, Treatment};
use super::{RelocationContext, RelocationKind, RelocationWarning};
use crate::error::Error;
use crate::time::Timestamp;
use crate::transfer::{CopiedTable, Row, TableKind, TenantTables, TransferError, tenant_is};

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

/// What a split / merge does with the jobs of one kind that wait for a later time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobPolicy {
    /// They go with the row of `table` whose `id` is in the payload's `field`. `copies`: a row that is copied takes a copy
    /// of its jobs along, the source tenant keeps its own.
    Follow { field: &'static str, table: &'static str, copies: bool },
    /// Work of the whole tenant: stays on a split, goes on a merge.
    Stay,
    /// Work each tenant needs on its own data: a split gives the new tenant a copy, a merge takes it along.
    Both,
    /// Work on data that goes nowhere: stays on a split, never runs after a merge.
    Ephemeral,
}

/// The jobs of one queue that wait, and what is known of them.
#[derive(Debug, Default)]
pub(super) struct Waiting {
    pub(super) queue: String,
    /// Jobs that travel.
    pub(super) going: Vec<Uuid>,
    /// Of those, the ones the source tenant keeps too.
    copied: HashSet<Uuid>,
    /// Jobs by kind that no module says anything about.
    undeclared: BTreeMap<String, u64>,
    /// Jobs by kind whose payload does not name the record the module says it does.
    unnamed: BTreeMap<String, u64>,
    /// Merge: jobs by kind on data that does not come (the kernel's own upkeep aside).
    left_out: BTreeMap<String, u64>,
}

/// The UUID in `field` of `payload` (`a.b`: the field `b` of the object `a`), alone or at the end of a record key.
fn named_record(payload: &str, field: &str) -> Option<Uuid> {
    let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
    let found = field.split('.').try_fold(&payload, |value, part| value.get(part))?;
    super::records::record_id(found.as_str()?)
}

/// Every unfinished job of tenant `context.source_tenant()`.
fn unfinished(context: &RelocationContext) -> Condition {
    tenant_is(context.source_tenant())
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).is_null())
}

impl Policies {
    /// The waiting jobs of every queue of `tables` that has some, read at the source as last committed. `later`: only
    /// those not due yet (a plan made while the tenant serves: due ones run before anything is copied), those of
    /// turned-off modules aside, whose work does not run.
    pub(super) async fn waiting_jobs(
        &self,
        tables: &TenantTables,
        resolved: &[Resolved],
        context: &RelocationContext,
        later: bool,
    ) -> Result<Vec<Waiting>, Error> {
        let connection = context.source().fresh_connection();
        let backend = connection.get_database_backend();
        let columns = ["id", "kind", "payload"].map(str::to_owned);
        let mut queues = Vec::new();
        for (queue, _) in tables.queues().into_iter().filter(|(_, kind)| *kind == TableKind::Jobs) {
            let mut wanted = unfinished(context);
            if later && !self.is_dormant(queue) {
                wanted = wanted.add(Expr::col(Alias::new("run_at")).gt(Timestamp::now()));
            }
            let rows =
                tables.values(connection, queue, &columns, wanted).await.map_err(transfer)?;
            if rows.is_empty() {
                continue;
            }
            let mut waiting = Waiting { queue: queue.to_owned(), ..Waiting::default() };
            // Theo bảng: (bản ghi, job) của các job đi theo bản ghi.
            let mut following: HashMap<(&'static str, bool), Vec<(Uuid, Uuid)>> = HashMap::new();
            for row in rows {
                let [Some(id), Some(kind), payload] = row.as_slice() else { continue };
                let job: Uuid = id.parse().map_err(Error::internal)?;
                match self.job_policy(kind) {
                    // Việc của module tắt mà không ai khai: đánh dấu hỏng, kế hoạch đã nêu (`relocation_dormant_queue`).
                    None if self.is_dormant(queue) => {}
                    None => *waiting.undeclared.entry(kind.clone()).or_default() += 1,
                    Some(JobPolicy::Ephemeral) => {
                        if context.kind() == RelocationKind::Merge
                            && queue != crate::job::table_name(crate::builtin::NAME)
                        {
                            *waiting.left_out.entry(kind.clone()).or_default() += 1;
                        }
                    }
                    Some(JobPolicy::Stay) => {
                        if context.kind() == RelocationKind::Merge {
                            waiting.going.push(job);
                        }
                    }
                    Some(JobPolicy::Both) => {
                        waiting.going.push(job);
                        if context.kind() == RelocationKind::Split {
                            waiting.copied.insert(job);
                        }
                    }
                    Some(JobPolicy::Follow { field, table, copies }) => {
                        match named_record(payload.as_deref().unwrap_or_default(), field) {
                            Some(record) => {
                                let jobs = following.entry((table, copies)).or_default();
                                jobs.push((record, job));
                            }
                            None => *waiting.unnamed.entry(kind.clone()).or_default() += 1,
                        }
                    }
                }
            }
            for ((table, copies), jobs) in following {
                let Some(entry) = resolved.iter().find(|entry| entry.table == table) else {
                    continue;
                };
                // Tách: chỉ khi khách nguồn không còn bản ghi (bản ghi được chép thì việc vẫn chạy ở khách nguồn, một
                // lần). Gộp: khi bản ghi sang (bản ghi bị bỏ lại hay thay bằng dòng của khách nhận thì việc không sang).
                // Việc chỉ chuẩn bị bản riêng của mỗi khách (`copies`) thì bản chép cũng cần việc của nó.
                let Treatment::Select { condition, .. } = &entry.treatment else { continue };
                let records: Vec<Uuid> = jobs.iter().map(|(record, _)| *record).collect();
                let among = async |rows: &Condition| {
                    let rows = Condition::all()
                        .add(rows.clone())
                        .add(crate::db::uuids_in(backend, "id", &records));
                    let ids = ["id".to_owned()];
                    let rows =
                        tables.values(connection, table, &ids, rows).await.map_err(transfer)?;
                    let ids = rows.into_iter().filter_map(|row| row[0].as_deref()?.parse().ok());
                    Ok::<HashSet<Uuid>, Error>(ids.collect())
                };
                let split = context.kind() == RelocationKind::Split;
                let gone = match entry.treatment.leaving() {
                    Some(leaving) if split => among(leaving).await?,
                    _ if split => HashSet::new(),
                    _ => among(condition).await?,
                };
                let copied = if split && copies { among(condition).await? } else { HashSet::new() };
                for (record, job) in jobs {
                    if gone.contains(&record) {
                        waiting.going.push(job);
                    } else if copied.contains(&record) {
                        waiting.going.push(job);
                        waiting.copied.insert(job);
                    }
                }
            }
            waiting.going.sort_unstable();
            queues.push(waiting);
        }
        Ok(queues)
    }
}

impl Waiting {
    /// The condition "one of the jobs that go", at the source.
    pub(super) fn condition(&self, context: &RelocationContext) -> Condition {
        let backend = context.source().write().get_database_backend();
        tenant_is(context.source_tenant()).add(crate::db::uuids_in(backend, "id", &self.going))
    }

    /// The jobs to delete at the source once they are at the target.
    pub(super) fn leaving(&self, context: &RelocationContext) -> Condition {
        let backend = context.source().write().get_database_backend();
        let gone: Vec<Uuid> =
            self.going.iter().copied().filter(|job| !self.copied.contains(job)).collect();
        tenant_is(context.source_tenant()).add(crate::db::uuids_in(backend, "id", &gone))
    }

    /// The ID of `job` at the target. A copy gets its own, the same each time the copy step runs: the job table has one key
    /// for every tenant of a database, and both jobs may meet in one after a merge.
    fn id_there(&self, job: Uuid, context: &RelocationContext) -> Uuid {
        if self.copied.contains(&job) {
            copy_id(job, context.target_tenant().as_uuid())
        } else {
            job
        }
    }

    /// What the operator should know: jobs nobody declared, or that do not name their record.
    pub(super) fn warnings(&self, kind: RelocationKind) -> Vec<RelocationWarning> {
        let named = |jobs: &BTreeMap<String, u64>| {
            jobs.iter()
                .map(|(kind, jobs)| format!("`{kind}` ({jobs})"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let fate = match kind {
            RelocationKind::Split => {
                "they stay with the source tenant and run there, even when the record they are about goes"
            }
            RelocationKind::Merge => {
                "they do not come and never run (dead-letter queue of the merged tenant)"
            }
        };
        let mut warnings = Vec::new();
        if !self.undeclared.is_empty() {
            warnings.push(RelocationWarning::new(
                &self.queue,
                "relocation_jobs_undeclared",
                format!(
                    "Jobs waiting for a later time whose module does not say how they travel \
                     (`Relocation::follow_jobs`, `stay_jobs`, `ephemeral_jobs`): {}; {fate}.",
                    named(&self.undeclared)
                ),
            ));
        }
        if !self.left_out.is_empty() {
            warnings.push(RelocationWarning::new(
                &self.queue,
                "relocation_jobs_left_out",
                format!(
                    "Jobs waiting for a later time on data that does not come: {}; they never run.",
                    named(&self.left_out)
                ),
            ));
        }
        if !self.unnamed.is_empty() {
            warnings.push(RelocationWarning::new(
                &self.queue,
                "relocation_jobs_unnamed",
                format!(
                    "Jobs waiting for a later time that do not name the record their module says they follow: {}; \
                     {fate}.",
                    named(&self.unnamed)
                ),
            ));
        }
        warnings
    }
}

/// Copies the jobs that go, in the copy transaction `target`, free of any hold.
pub(super) async fn copy<C: ConnectionTrait>(
    tables: &TenantTables,
    queues: &[Waiting],
    context: &RelocationContext,
    target: &C,
) -> Result<Vec<CopiedTable>, Error> {
    let mut copied = Vec::new();
    for waiting in queues.iter().filter(|waiting| !waiting.going.is_empty()) {
        let mut condition = waiting.condition(context);
        if context.kind() == RelocationKind::Merge {
            let same = free_keys(tables, waiting, context, target).await?;
            if !same.is_empty() {
                let backend = context.source().write().get_database_backend();
                condition = condition.add(crate::db::uuids_in(backend, "id", &same).not());
            }
        }
        let to = context.target_tenant().as_uuid();
        let rewrite = |row: &mut Row| {
            if let Some(job) = row.uuid("id") {
                row.set("id", Value::Uuid(Some(waiting.id_there(job, context))));
            }
            row.set("tenant_id", Value::Uuid(Some(to)));
            // Đang được giữ lúc đọc: worker vừa nhận rồi trả lại (khách `moving`), hay chết giữa chừng. Lượt đó không tính —
            // việc ở lượt cuối mà vẫn tính thì tới khách mới không ai nhận nữa.
            if row.get("claimed_until").is_some_and(|held| *held != held.as_null()) {
                let counted = match row.get("attempts") {
                    Some(Value::Int(Some(times))) => Some(Value::Int(Some(Ord::max(times - 1, 0)))),
                    Some(Value::BigInt(Some(times))) => {
                        Some(Value::BigInt(Some(Ord::max(times - 1, 0))))
                    }
                    _ => None,
                };
                if let Some(attempts) = counted {
                    row.set("attempts", attempts);
                }
            }
            for column in ["claimed_by", "claimed_until"] {
                if let Some(none) = row.get(column).map(Value::as_null) {
                    row.set(column, none);
                }
            }
            Ok(())
        };
        let rows = tables
            .copy_where(context.source(), target, &waiting.queue, condition, &rewrite, false)
            .await
            .map_err(transfer)?;
        copied.push(CopiedTable::new(waiting.queue.clone(), rows));
    }
    Ok(copied)
}

/// Merge: the jobs going whose unique key a waiting job of the receiving tenant holds: the same work, asked once. A
/// finished job there gives its key up, so that the work of the merged tenant still runs.
async fn free_keys<C: ConnectionTrait>(
    tables: &TenantTables,
    waiting: &Waiting,
    context: &RelocationContext,
    target: &C,
) -> Result<Vec<Uuid>, Error> {
    let columns = ["unique_key", "id"].map(str::to_owned);
    let keyed = waiting.condition(context).add(Expr::col(Alias::new("unique_key")).is_not_null());
    let keys: HashMap<String, Uuid> = tables
        .values(context.source().fresh_connection(), &waiting.queue, &columns, keyed)
        .await
        .map_err(transfer)?
        .into_iter()
        .filter_map(|row| Some((row[0].clone()?, row[1].as_deref()?.parse().ok()?)))
        .collect();
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let backend = target.get_database_backend();
    let held = || {
        tenant_is(context.target_tenant()).add(crate::db::texts_in(
            backend,
            "unique_key",
            keys.keys().cloned(),
        ))
    };
    let running = held()
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).is_null());
    let same = tables
        .values(target, &waiting.queue, &["unique_key".to_owned()], running)
        .await
        .map_err(transfer)?
        .into_iter()
        .filter_map(|mut row| keys.get(&row.pop()??).copied())
        .collect();
    let finished = Condition::any()
        .add(Expr::col(Alias::new("completed_at")).is_not_null())
        .add(Expr::col(Alias::new("failed_at")).is_not_null());
    let update = Query::update()
        .table(Alias::new(waiting.queue.as_str()))
        .value(Alias::new("unique_key"), Option::<String>::None)
        .cond_where(held().add(finished))
        .to_owned();
    target.execute(&update).await?;
    Ok(same)
}

/// A UUIDv7 with the time of `job` and the rest from a hash of `job` and `tenant`.
fn copy_id(job: Uuid, tenant: Uuid) -> Uuid {
    use sha2::Digest as _;
    let hash = sha2::Sha256::new().chain_update(job).chain_update(tenant).finalize();
    let mut bytes = *job.as_bytes();
    for (byte, hashed) in bytes.iter_mut().zip(hash).skip(6) {
        *byte = hashed;
    }
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    bytes[8] = 0x80 | (bytes[8] & 0x3f);
    Uuid::from_bytes(bytes)
}

/// The jobs of `waiting` that the target tenant has, by their ID there.
pub(super) async fn arrived(
    tables: &TenantTables,
    waiting: &Waiting,
    context: &RelocationContext,
) -> Result<Vec<Uuid>, Error> {
    let target = context.target().fresh_connection();
    let backend = target.get_database_backend();
    let going: Vec<Uuid> =
        waiting.going.iter().map(|job| waiting.id_there(*job, context)).collect();
    let there = tenant_is(context.target_tenant()).add(crate::db::uuids_in(backend, "id", &going));
    let rows =
        tables.values(target, &waiting.queue, &["id".to_owned()], there).await.map_err(transfer)?;
    Ok(rows.into_iter().filter_map(|row| row[0].as_deref()?.parse().ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_cua_ban_sao_co_dinh_va_rieng_moi_khach() {
        let (job, one, two) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let copy = copy_id(job, one);
        assert_eq!(copy, copy_id(job, one));
        assert_eq!(copy.get_version_num(), 7);
        assert_eq!(copy.as_bytes()[..6], job.as_bytes()[..6]);
        assert!(copy != job && copy != copy_id(job, two) && copy != copy_id(Uuid::now_v7(), one));
    }

    #[test]
    fn ban_ghi_trong_payload() {
        let id = Uuid::now_v7();
        let payload = format!(r#"{{"post_id":"{id}","post":{{"key":"blog.post:{id}"}},"n":1}}"#);
        assert_eq!(named_record(&payload, "post_id"), Some(id));
        assert_eq!(named_record(&payload, "post.key"), Some(id));
        for field in ["n", "missing", "post", "post_id.x"] {
            assert_eq!(named_record(&payload, field), None, "{field}");
        }
        assert_eq!(named_record("not json", "post_id"), None);
    }
}
