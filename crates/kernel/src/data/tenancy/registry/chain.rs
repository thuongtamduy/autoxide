//! The parent-child chain of tenants: ancestors and descendants of a tenant in the register. Moved out
//! of `registry.rs` (split by responsibility).

use super::*;
use crate::pagination::{Page, PageRequest};

/// A descendant tenant (see [`DatabaseRegistry::tenant_descendants`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChildTenant {
    pub id: TenantId,
    pub parent_id: TenantId,
    /// Levels below the tenant asked about: 1 for a child, 2 for a grandchild…
    pub depth: u32,
    pub slug: String,
    pub name: String,
    /// `provisioning`, `active`, `suspended`, `maintenance` hay `moving`.
    pub status: String,
}

impl DatabaseRegistry {
    /// The ancestor tenants of tenant `id` (the parent-child tenant chain): the parent first, up to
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

    /// Every descendant tenant of tenant `id` (child, grandchild…), depth first by tenant id (see
    /// [`tenant_descendants_page`](Self::tenant_descendants_page)): one statement over the register's path index.
    pub async fn tenant_descendants(&self, id: TenantId) -> Result<Vec<ChildTenant>, Error> {
        use crate::db::Queries as _;
        use crate::tenancy::admin::{TenantRow, below, path_of, plane};
        let plane = plane(self.control());
        // `read_latest`: bước chuẩn bị gộp dùng kết quả để chặn vòng trước một lần ghi — không đọc bản sao trễ.
        let read = plane.read_latest();
        let Some(path) = path_of(&read, id.as_uuid()).await? else { return Ok(Vec::new()) };
        let rows =
            read.find::<TenantRow>().filter(below(&path)).order_asc(TenantRow::PATH).all().await?;
        Ok(rows.into_iter().map(|row| ChildTenant::of(row, id, &path)).collect())
    }

    /// One page of the descendant tenants of tenant `id`, in tree order: each tenant right after its parent, the
    /// children of one parent by tenant id (`order=desc` reverses the whole list). Keyset on the register's
    /// `(path, id)` index, so a page costs the same however deep or wide the tree is. Empty when there is no such
    /// tenant.
    pub async fn tenant_descendants_page(
        &self,
        id: TenantId,
        page: &PageRequest,
    ) -> Result<Page<ChildTenant>, Error> {
        use crate::db::Queries as _;
        use crate::tenancy::admin::{TenantRow, below, path_of, plane};
        let plane = plane(self.control());
        let read = plane.read();
        let Some(path) = path_of(&read, id.as_uuid()).await? else {
            return Ok(Page {
                data: Vec::new(),
                pagination: crate::pagination::Pagination::new(page.limit(), None),
            });
        };
        let rows = read
            .find::<TenantRow>()
            .filter(below(&path))
            .page_by(TenantRow::PATH, |row| row.path.clone(), TenantRow::ID, page)
            .await?;
        Ok(rows.map(|row| ChildTenant::of(row, id, &path)))
    }
}

impl ChildTenant {
    // Dòng sổ khách nằm dưới khách `top` (đường dẫn `top_path`): tầng = số đoạn id (32 ký tự) nằm sau đường dẫn của `top`.
    fn of(row: crate::tenancy::admin::TenantRow, top: TenantId, top_path: &str) -> Self {
        let depth = row.path.len().saturating_sub(top_path.len()) / 32;
        ChildTenant {
            id: TenantId::from_uuid(row.id),
            parent_id: row.parent_id.map(TenantId::from_uuid).unwrap_or(top),
            depth: u32::try_from(depth).unwrap_or(u32::MAX),
            slug: row.slug,
            name: row.name,
            status: row.status,
        }
    }
}
