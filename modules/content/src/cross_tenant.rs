//! Mọi lý do `content` chạm dữ liệu của khách khác khách nó được trao (G20), khai một chỗ trong
//! `Manifest::cross_tenant` để người kiểm thấy trọn bề mặt xuyên khách của module. Kernel từ chối lý do không có ở đây;
//! mỗi khoá cũng nằm trong `xtask/cross-tenant-baseline.txt`.
//!
//! Lịch định kỳ chạy một lần cho cả database (không có khách): tìm việc rải ở mọi khách bằng một lượt quét
//! (`JobContext::sweep_all_tenants`), rồi làm từng phần trong ngữ cảnh của đúng khách
//! (`TenantDirectory::open_other_tenant`, cùng lý do).

use autoxide_kernel::tenancy::CrossTenant;

/// Lịch hằng ngày bớt revision cũ của mọi khách trên một database.
pub(crate) const PRUNE_REVISIONS: CrossTenant = CrossTenant::new(
    "content.prune_revisions",
    "The daily schedule (one job per database) finds the entries of every tenant that keep more revisions than \
     allowed, then deletes the oldest ones in the tenant each entry belongs to.",
);

/// Lịch hằng ngày kiểm sức khoẻ website của mọi khách trên một database.
pub(crate) const SITE_HEALTH: CrossTenant = CrossTenant::new(
    "content.site_health",
    "The daily schedule (one job per database) finds the websites of every tenant that have entries or missed \
     paths, then checks each website and deletes old missed-path counts in the tenant it belongs to.",
);

/// Lịch mỗi giờ xếp job lập index tìm kiếm còn thiếu cho mọi khách trên một database.
pub(crate) const SEARCH_CATCH_UP: CrossTenant = CrossTenant::new(
    "content.search_catch_up",
    "The hourly schedule (one job per database) finds the tenants that have entries, then queues search index jobs \
     for the entries still missing an index with the current model in each tenant.",
);

/// Link xem trước bản nháp mang khách của nó: request chưa nêu khách thì mở khách ghi trong token.
pub(crate) const PREVIEW_LINK: CrossTenant = CrossTenant::new(
    "content.preview_link",
    "A draft preview link names its tenant (or, for a link without one, the platform tenant): when the request does \
     not name the tenant, the tenant is opened from the link, whose signature is then checked with that tenant's key.",
);

/// Lệnh sinh dữ liệu đo (chỉ khi bật cargo feature `bench-seed`): người vận hành nêu khách bằng tên ngắn.
pub(crate) const BENCH_SEED: CrossTenant = CrossTenant::new(
    "content.bench_seed",
    "The load-test seeding command (built only with the `bench-seed` feature) opens the tenant the operator names \
     by its short name.",
);

/// Mọi lý do, theo thứ tự khoá (khai trong `Manifest::cross_tenant`).
pub(crate) fn all() -> Vec<CrossTenant> {
    vec![BENCH_SEED, PREVIEW_LINK, PRUNE_REVISIONS, SEARCH_CATCH_UP, SITE_HEALTH]
}

impl crate::service::ContentService {
    /// Ngữ cảnh của khách `id` mà một lịch vừa quét được (`reason`: lý do của lượt quét đó). Không mở được: `None`
    /// kèm một dòng log — lượt quét làm tiếp khách khác.
    pub(crate) async fn open_swept(
        &self,
        id: uuid::Uuid,
        reason: &CrossTenant,
    ) -> Result<Option<autoxide_kernel::tenancy::TenantContext>, autoxide_kernel::error::Error>
    {
        match self
            .tenants
            .open_other_tenant(autoxide_kernel::tenancy::TenantId::from_uuid(id), reason)
            .await
        {
            Ok(tenant) => Ok(Some(tenant)),
            // Khách không còn trong sổ (đã xoá), hay không mở được lúc này (database của nó không trả lời): bỏ qua,
            // không dừng lượt quét của các khách khác; lượt sau thử lại. Lý do chưa khai không tới được đây:
            // `sweep_all_tenants` đã từ chối cùng lý do trước khi quét.
            Err(error) => {
                tracing::warn!(tenant_id = %id, reason = reason.key(), error = %error, "content sweep skipped a tenant");
                Ok(None)
            }
        }
    }
}
