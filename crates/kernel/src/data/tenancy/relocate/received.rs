//! Where the rows of a tenant went: the splits and merges after it, in the order they ran (links in mails already sent,
//! `TenantDirectory::link_tenants`); and where they came from (`TenantDirectory::tenant_sources`).

use std::collections::hash_map::Entry as Known;
use std::collections::{HashMap, HashSet, VecDeque};

use sea_orm::sea_query::Condition;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::RelocationKind;
use super::store::{self, Column, Entity, Model};
use crate::database::Database;
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::admin::{TenantRow, plane};
use crate::tenancy::{TenantId, TenantStatus};
use crate::time::Timestamp;

/// The tenants that received rows of `tenant` in a split or merge, those they went on to included, nearest first and
/// newest run first, at most `limit`. `after`: a split finished before that moment is not followed. Nor is a split that a
/// receiving tenant went through before the rows reached it: what left then cannot be theirs.
pub(crate) async fn received_from(
    control: &Database,
    tenant: TenantId,
    after: Option<Timestamp>,
    limit: usize,
) -> Result<Vec<TenantId>, Error> {
    let mut found: Vec<TenantId> = Vec::new();
    // Lượt sớm nhất đưa dữ liệu tới từng khách đã thấy. Một khách nhận dữ liệu qua nhiều đường thì đường sớm nhất gồm mọi
    // lượt tách mà đường muộn hơn cho đi theo.
    let mut arrived = HashMap::new();
    let mut from = VecDeque::from([tenant]);
    while let Some(current) = from.pop_front() {
        let since = arrived.get(&current).copied();
        let mut runs = Entity::find()
            .filter(Column::SourceTenantId.eq(current.as_uuid()))
            .filter(Column::State.is_in([store::SWITCHED, store::CLEANED, store::DONE]))
            .all(control.fresh_connection())
            .await?;
        runs.sort_by_key(|run| std::cmp::Reverse(run.moved_at()));
        for run in runs {
            let Some(to) = run.target_tenant_id.map(TenantId::from_uuid) else { continue };
            // Gộp là lượt cuối của một khách: luôn sau mọi thứ từng tới nó, nên chỉ lượt tách mới phải xét thứ tự.
            let left_before = run.kind == RelocationKind::Split.as_str()
                && match since {
                    Some(since) => run.moved_at() < since,
                    // Khách cấp token: token cấp sau khi nhánh đã rời đi thì không nói về thứ đã rời.
                    None => {
                        matches!((run.finished_at, after), (Some(done), Some(after)) if done < after)
                    }
                };
            // Tách rồi gộp ngược: quay lại khách cấp token, đã xét từ đầu.
            if left_before || to == tenant {
                continue;
            }
            match arrived.entry(to) {
                Known::Occupied(mut known) => {
                    // Tới lại, sớm hơn lần đã xét: xét lại các lượt của khách đó từ mốc sớm hơn.
                    if run.moved_at() < *known.get() {
                        known.insert(run.moved_at());
                        from.push_back(to);
                    }
                }
                Known::Vacant(unknown) => {
                    if found.len() == limit {
                        tracing::warn!(tenant_id = %tenant, limit, "a link names a tenant whose rows went to more tenants than are followed");
                        return Ok(found);
                    }
                    unknown.insert(run.moved_at());
                    found.push(to);
                    from.push_back(to);
                }
            }
        }
    }
    Ok(found)
}

/// The tenants whose rows a tenant received in splits and merges, those they had received before included. From
/// [`TenantDirectory::tenant_sources`](crate::tenancy::TenantDirectory::tenant_sources).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantSources {
    /// Every tenant a row here may come from, erased and merged ones included, in no order. A tenant that split off a branch and
    /// took it back is a source of itself.
    pub tenants: HashSet<TenantId>,
    /// When rows last arrived: nothing recorded elsewhere after it can have come along. `None` when `tenants` is empty.
    pub last_arrival: Option<Timestamp>,
    /// When a merge last brought rows that may be here now: to this tenant, or to one of `tenants` before the rows went on from
    /// there. What was recorded before it was said without those rows. `None` when there was no such merge.
    pub last_merge: Option<Timestamp>,
    /// When a split or merge last took rows from this tenant or brought rows to it. Until then a row with the ID of one here
    /// (an account whose roles were on both sides of a split) may have come to be in another tenant. `None`: never.
    pub last_relocation: Option<Timestamp>,
}

impl TenantSources {
    /// Whether rows of tenant `here` (these are its sources) and rows of `other` may have been together once: one came
    /// from the other, or both from a third tenant.
    pub fn shared_with(&self, here: TenantId, others: &TenantSources, other: TenantId) -> bool {
        let known = |id: &TenantId| *id == here || self.tenants.contains(id);
        known(&other) || others.tenants.iter().any(known)
    }
}

/// Reads [`TenantSources`] of `tenant` on the control database.
//
// `tenants` không xét thứ tự các lượt (nguồn nhận dữ liệu SAU khi đã tách khách này đi cũng tính): bên hỏi dùng câu trả lời để KHÔNG xoá, thừa
// một nguồn thì an toàn, thiếu thì mất dữ liệu. `last_merge` thì có xét: nó làm hết tính cả lần xoá của chính khách này.
pub(crate) async fn sources_of(
    control: &Database,
    tenant: TenantId,
) -> Result<TenantSources, Error> {
    let mut sources = TenantSources::default();
    let mut to = vec![tenant.as_uuid()];
    let mut asked = HashSet::from([tenant.as_uuid()]);
    let mut arrivals = Vec::new();
    while !to.is_empty() {
        let runs = Entity::find()
            .filter(Column::TargetTenantId.is_in(to.iter().copied()))
            .filter(Column::State.is_in(ARRIVED))
            .all(control.fresh_connection())
            .await?;
        to.clear();
        for run in runs {
            sources.tenants.insert(TenantId::from_uuid(run.source_tenant_id));
            if asked.insert(run.source_tenant_id) {
                to.push(run.source_tenant_id);
            }
            arrivals.push(run);
        }
    }
    let here = arrivals.iter().filter(|run| run.target_tenant_id == Some(tenant.as_uuid()));
    sources.last_arrival = here.map(|run| run.moved_at().0).max();
    sources.last_merge = last_merge(&arrivals, tenant.as_uuid());
    let left = Entity::find()
        .filter(Column::SourceTenantId.eq(tenant.as_uuid()))
        .filter(Column::State.is_in(ARRIVED))
        .all(control.fresh_connection())
        .await?;
    sources.last_relocation =
        left.iter().map(|run| run.moved_at().0).max().max(sources.last_arrival);
    Ok(sources)
}

/// The tenants whose rows were once together with those of a tenant, by splits and merges in either direction and any number of steps,
/// that no longer answer for their rows. From
/// [`TenantDirectory::tenant_relatives`](crate::tenancy::TenantDirectory::tenant_relatives).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantRelatives {
    /// When the last of them was erased for good, with whatever only it held. `None`: none was. A tenant that was merged into another
    /// does not count: its rows went on.
    pub last_erased: Option<Timestamp>,
    /// Those suspended now. An erasure starts there: its rows are gone some time before it counts as erased.
    pub suspended: Vec<TenantId>,
}

/// Reads [`TenantRelatives`] of `tenant` on the control database.
pub(crate) async fn relatives_of(
    control: &Database,
    tenant: TenantId,
) -> Result<TenantRelatives, Error> {
    let mut known = HashSet::from([tenant.as_uuid()]);
    let mut merged_away = HashSet::new();
    let mut from = vec![tenant.as_uuid()];
    while !from.is_empty() {
        let either = Condition::any()
            .add(Column::SourceTenantId.is_in(from.iter().copied()))
            .add(Column::TargetTenantId.is_in(from.iter().copied()));
        let runs = Entity::find()
            .filter(either)
            .filter(Column::State.is_in(ARRIVED))
            .all(control.fresh_connection())
            .await?;
        from.clear();
        for run in runs {
            if run.kind == RelocationKind::Merge.as_str() {
                merged_away.insert(run.source_tenant_id);
            }
            for id in [Some(run.source_tenant_id), run.target_tenant_id].into_iter().flatten() {
                if known.insert(id) {
                    from.push(id);
                }
            }
        }
    }
    let mut relatives = TenantRelatives::default();
    known.remove(&tenant.as_uuid());
    if known.is_empty() {
        return Ok(relatives);
    }
    let gone = [TenantStatus::Deleted, TenantStatus::Suspended].map(|status| status.as_str());
    let rows = plane(control)
        .read_latest()
        .find::<TenantRow>()
        .filter(TenantRow::ID.is_in(known.difference(&merged_away).copied()))
        .filter(TenantRow::STATUS.is_in(gone.map(str::to_owned)))
        .select((TenantRow::ID, TenantRow::STATUS, TenantRow::UPDATED_AT))
        .all()
        .await?;
    for (id, status, at) in rows {
        if status == TenantStatus::Deleted.as_str() {
            // `updated_at` của bia mộ là lúc xoá hẳn, hay muộn hơn (khách cha của nó gộp đi): muộn hơn thì bên hỏi chỉ giữ thừa.
            relatives.last_erased = relatives.last_erased.max(Some(at));
        } else {
            relatives.suspended.push(TenantId::from_uuid(id));
        }
    }
    Ok(relatives)
}

/// States of a run whose rows are at the target.
const ARRIVED: [&str; 3] = [store::SWITCHED, store::CLEANED, store::DONE];

/// The latest merge among `arrivals` whose rows may have reached `tenant`.
fn last_merge(arrivals: &[Model], tenant: Uuid) -> Option<Timestamp> {
    let mut latest = None;
    // Khách nào đưa dữ liệu tới `tenant`, và lần muộn nhất nó làm thế: thứ tới khách đó sau lúc ấy không sang đây. `None`: chính `tenant`.
    let mut left = HashMap::from([(tenant, None)]);
    let mut from = vec![tenant];
    while let Some(current) = from.pop() {
        let until = left.get(&current).copied().flatten();
        for run in arrivals.iter().filter(|run| run.target_tenant_id == Some(current)) {
            let at = run.moved_at();
            if until.is_some_and(|until| at >= until) {
                continue;
            }
            if run.kind == RelocationKind::Merge.as_str() {
                latest = latest.max(Some(at.0));
            }
            let source = run.source_tenant_id;
            let later = match left.get(&source) {
                None => true,
                Some(known) => known.is_some_and(|known| at > known),
            };
            if later {
                left.insert(source, Some(at));
                from.push(source);
            }
        }
    }
    latest
}
