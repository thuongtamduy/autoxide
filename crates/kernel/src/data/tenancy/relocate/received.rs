//! Where the rows of a tenant went: the splits and merges after it, in the order they ran (links in mails already sent,
//! `TenantDirectory::link_tenants`); and where they came from (`TenantDirectory::tenant_sources`).

use std::collections::hash_map::Entry as Known;
use std::collections::{HashMap, HashSet, VecDeque};

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use super::RelocationKind;
use super::store::{self, Column, Entity};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;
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
    /// When a merge last brought rows to this tenant, or to one of `tenants`: what was recorded before it was said without
    /// those rows. `None` when there was no merge.
    pub last_merge: Option<Timestamp>,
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
// Không xét thứ tự các lượt (nguồn nhận dữ liệu SAU khi đã tách khách này đi cũng tính): bên hỏi dùng câu trả lời để KHÔNG xoá, thừa một
// nguồn thì an toàn, thiếu thì mất dữ liệu. `last_merge` cũng vậy: muộn hơn thực tế thì an toàn.
pub(crate) async fn sources_of(
    control: &Database,
    tenant: TenantId,
) -> Result<TenantSources, Error> {
    let mut sources = TenantSources::default();
    let mut to = vec![tenant.as_uuid()];
    let mut asked = HashSet::from([tenant.as_uuid()]);
    while !to.is_empty() {
        let runs = Entity::find()
            .filter(Column::TargetTenantId.is_in(to.iter().copied()))
            .filter(Column::State.is_in([store::SWITCHED, store::CLEANED, store::DONE]))
            .all(control.fresh_connection())
            .await?;
        to.clear();
        for run in runs {
            let moved_at = Some(run.moved_at().0);
            if run.target_tenant_id == Some(tenant.as_uuid()) {
                sources.last_arrival = sources.last_arrival.max(moved_at);
            }
            if run.kind == RelocationKind::Merge.as_str() {
                sources.last_merge = sources.last_merge.max(moved_at);
            }
            sources.tenants.insert(TenantId::from_uuid(run.source_tenant_id));
            if asked.insert(run.source_tenant_id) {
                to.push(run.source_tenant_id);
            }
        }
    }
    Ok(sources)
}
