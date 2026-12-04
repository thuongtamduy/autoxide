//! The parent-child chain of tenants (step 34): ancestors and descendants of a tenant in the register. Moved out
//! of `registry.rs` unchanged (split by responsibility).

use super::*;

/// A descendant tenant (see [`DatabaseRegistry::tenant_descendants`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChildTenant {
    pub id: TenantId,
    pub parent_id: TenantId,
    pub slug: String,
    pub name: String,
    /// `provisioning`, `active`, `suspended`, `maintenance` hay `moving`.
    pub status: String,
}

impl DatabaseRegistry {
    /// The ancestor tenants of tenant `id` (the parent-child tenant chain, step 34): the parent first, up to
    /// the root tenant of the chain. Empty when there is no parent or no such tenant. Read at the control
    /// database, one statement per level (short chains); stops at 16 levels so corrupt data cannot loop
    /// forever.
    pub async fn tenant_ancestors(&self, id: TenantId) -> Result<Vec<TenantId>, Error> {
        use crate::db::Queries as _;
        use crate::tenancy::admin::{TenantRow, plane};
        let plane = plane(self.control());
        let mut found = Vec::new();
        let mut current = id.as_uuid();
        for _ in 0..16 {
            let row =
                plane.read().find::<TenantRow>().filter(TenantRow::ID.eq(current)).one().await?;
            let Some(parent) = row.and_then(|row| row.parent_id) else { break };
            if parent == id.as_uuid() || found.contains(&TenantId::from_uuid(parent)) {
                break;
            }
            found.push(TenantId::from_uuid(parent));
            current = parent;
        }
        Ok(found)
    }

    /// Every descendant tenant of tenant `id` (child, grandchild…), level by level, one statement per level;
    /// stops at 16 levels like [`tenant_ancestors`](Self::tenant_ancestors). Returns `(id, parent tenant,
    /// slug, name, status)`.
    pub async fn tenant_descendants(&self, id: TenantId) -> Result<Vec<ChildTenant>, Error> {
        use crate::db::Queries as _;
        use crate::tenancy::admin::{TenantRow, plane};
        let plane = plane(self.control());
        let mut found: Vec<ChildTenant> = Vec::new();
        let mut level = vec![id.as_uuid()];
        for _ in 0..16 {
            if level.is_empty() {
                break;
            }
            let rows = plane
                .read()
                .find::<TenantRow>()
                .filter(TenantRow::PARENT_ID.is_in(level.iter().copied().map(Some)))
                .order_asc(TenantRow::SLUG)
                .all()
                .await?;
            level = rows
                .iter()
                .map(|row| row.id)
                .filter(|child| {
                    *child != id.as_uuid() && !found.iter().any(|seen| seen.id.as_uuid() == *child)
                })
                .collect();
            for row in rows.into_iter().filter(|row| level.contains(&row.id)) {
                found.push(ChildTenant {
                    id: TenantId::from_uuid(row.id),
                    parent_id: row.parent_id.map(TenantId::from_uuid).unwrap_or(id),
                    slug: row.slug,
                    name: row.name,
                    status: row.status,
                });
            }
        }
        Ok(found)
    }
}
