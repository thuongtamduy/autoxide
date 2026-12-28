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
    /// the root tenant of the chain. Empty when there is no parent or no such tenant. One statement: read from the
    /// tenant's path in the register (control database), so it is never cut short: every level the tree
    /// allows (at most 32 tenants from the root down) is there.
    pub async fn tenant_ancestors(&self, id: TenantId) -> Result<Vec<TenantId>, Error> {
        use crate::tenancy::admin::{path_ids, path_of, plane};
        let plane = plane(self.control());
        // Quyền vào khách con và việc dọn dữ liệu của người đã nghỉ dựa vào đây: không đọc bản sao trễ. Một lần tra theo khoá chính.
        let read = plane.read_latest();
        let Some(path) = path_of(&read, id.as_uuid()).await? else { return Ok(Vec::new()) };
        // Đường dẫn là các id từ gốc xuống, đoạn cuối là chính khách: bỏ đoạn cuối, đảo lại để cha đứng đầu.
        let mut found = path_ids(&path)?;
        found.pop();
        found.reverse();
        Ok(found.into_iter().map(TenantId::from_uuid).collect())
    }

    /// Which of the tenants `ids` were erased for good.
    pub(crate) async fn erased_tenants(
        &self,
        ids: &[TenantId],
    ) -> Result<std::collections::HashSet<TenantId>, Error> {
        use crate::db::Queries as _;
        use crate::tenancy::admin::{TenantRow, plane};
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let rows = plane(self.control())
            .read_latest()
            .find::<TenantRow>()
            .filter(TenantRow::ID.is_in(ids.iter().map(TenantId::as_uuid)))
            .filter(TenantRow::STATUS.eq(TenantStatus::Deleted.as_str().to_owned()))
            .select((TenantRow::ID,))
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id,)| TenantId::from_uuid(id)).collect())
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
