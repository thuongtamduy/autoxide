//! Dọn thùng rác theo hạn lưu (`AUTOXIDE_MEDIA_TRASH_DAYS`): xoá hẳn item đã nằm trong thùng rác quá hạn, cả dòng
//! lẫn nội dung. Cùng một đoạn code chạy khi module bật (job của service) và khi module tắt (chế độ nghỉ, bước 70
//! P9; `DormantContext::retention_job`) — ảnh có thể chụp người, không được giữ quá hạn chỉ vì module tắt.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{Storage, TenantStorage};
use autoxide_kernel::unstable::tenancy::TenantDirectory;

use crate::cross_tenant::PURGE_TRASH;
use crate::entity::item::Model as Item;
use crate::events;
use crate::service::{MediaService, now, snapshot};

/// Số dòng xử lý mỗi lượt.
const BATCH: usize = 200;

/// Thứ việc dọn thùng rác cần: của service khi module bật, của phần "nghỉ" khi tắt.
pub(crate) struct Trash {
    pub trash_days: u32,
    /// Ghi event `media.item_purged`; module tắt thì không (không ai giao event của module tắt).
    pub outbox: Option<Outbox>,
    /// Nơi lưu nội dung. Thiếu mà còn item quá hạn thì báo lỗi (job thử lại), không xoá dòng khi nội dung còn.
    pub storage: Option<Arc<dyn Storage>>,
}

impl MediaService {
    /// Bộ dọn thùng rác của module đang bật.
    pub(crate) fn trash_sweep(&self) -> Trash {
        Trash {
            trash_days: self.config.trash_days,
            outbox: Some(self.outbox.clone()),
            storage: Some(self.storage.clone()),
        }
    }
}

/// Job dọn thùng rác khi module đang tắt: không có service; kho file đọc lúc chạy qua cửa sang khách khác (kho của
/// `files` đang bật hay `files` "nghỉ").
pub(crate) struct DormantPurgeTrash {
    pub trash_days: u32,
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurgeTrash {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let trash = Trash {
            trash_days: self.trash_days,
            outbox: None,
            storage: self.tenants.shared_file_store(&PURGE_TRASH)?,
        };
        let all = job.sweep_all_tenants(&PURGE_TRASH)?;
        trash.purge_expired(&self.tenants, all, now()).await.map(|_| ())
    }
}

impl Trash {
    /// Xoá hẳn item vào thùng rác trước `now - trash_days` trên database của `all`, theo từng
    /// khách. Trả số item đã xoá.
    pub(crate) async fn purge_expired(
        &self,
        directory: &TenantDirectory,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let before = now - Duration::from_hours(24 * (i64::from(self.trash_days)));
        // Khách có item quá hạn trên database này (quét cả database qua index `_sweep_idx`). `read_latest()`: bản sao
        // đọc trễ có thể bỏ sót khách vừa có item quá hạn, job sẽ tưởng hết việc.
        let tenants: Vec<(TenantKey,)> = all
            .read_latest()
            .find::<Item>()
            .filter(Item::TRASHED_AT.lt(Some(before)))
            .select((Item::TENANT_ID,))
            .group_by(Item::TENANT_ID)
            .all()
            .await?;
        let mut purged = 0;
        for (key,) in tenants {
            let id = key.as_uuid();
            match directory.open_other_tenant(TenantId::from_uuid(id), &PURGE_TRASH).await {
                Ok(tenant) => purged += self.purge_expired_of(&tenant, before).await?,
                // Khách đã bị xoá khỏi sổ: dữ liệu còn lại do việc xoá khách lo, không đoán ở đây.
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "media trash purge skipped a tenant");
                }
            }
        }
        if purged > 0 {
            tracing::info!(items = purged, "expired media items purged from the trash");
        }
        Ok(purged)
    }

    /// Phần của khách `tenant`: xoá hẳn item vào thùng rác trước `before`.
    async fn purge_expired_of(
        &self,
        tenant: &TenantContext,
        before: Timestamp,
    ) -> Result<u64, Error> {
        let mut purged = 0;
        loop {
            // Kết nối ghi như trước: lượt sau thấy ngay các dòng vừa xoá.
            let transaction = tenant.db().begin_write().await?;
            let items = transaction
                .find::<Item>()
                .filter(Item::TRASHED_AT.lt(Some(before)))
                .order_asc(Item::TRASHED_AT)
                .limit(BATCH as u64)
                .all()
                .await?;
            transaction.commit().await?;
            if items.is_empty() {
                break;
            }
            for item in &items {
                if self.purge_item(tenant, Actor::system(), item).await? {
                    purged += 1;
                }
            }
            if items.len() < BATCH {
                break;
            }
        }
        Ok(purged)
    }

    /// Xoá dòng (kèm event) rồi nội dung của `item` nếu nó còn trong thùng rác. `false`:
    /// không còn gì để xoá (một request khác vừa xoá, hay vừa khôi phục).
    pub(crate) async fn purge_item(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        item: &Item,
    ) -> Result<bool, Error> {
        // Kho riêng của placement trước (`TenantStorage::new` cũng chọn nó), không thì kho chung.
        let storage = tenant.own_storage().cloned().or_else(|| self.storage.clone()).ok_or_else(|| {
            Error::internal(
                "no file storage is available (module `files` and AUTOXIDE_FILES_*): the expired \
                 trash of the turned-off module `media` cannot be deleted yet",
            )
        })?;
        use crate::entity::{item_tag, variant};
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<Item>()
            .filter(Item::ID.eq(item.id))
            .filter(Item::TRASHED_AT.is_not_null())
            .exec()
            .await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction
            .delete::<item_tag::Model>()
            .filter(item_tag::Model::ITEM_ID.eq(item.id))
            .exec()
            .await?;
        crate::images::alts::delete_alts(&transaction, item.id).await?;
        let copies = transaction
            .find::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(item.id))
            .all()
            .await?;
        transaction
            .delete::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(item.id))
            .exec()
            .await?;
        let event = events::ItemPurged(Change::deleted(snapshot(item)));
        if let Some(outbox) = &self.outbox {
            outbox
                .record(&transaction, tenant, actor, events::item_subject(item.id), &event)
                .await?;
        }
        transaction.commit().await?;
        let keys =
            std::iter::once(item.storage_key()).chain(copies.iter().map(|copy| copy.storage_key()));
        let store = TenantStorage::new(storage, tenant);
        for key in keys {
            if let Err(error) = store.delete(&key).await {
                // Job dọn mồ côi sẽ xoá sau.
                tracing::warn!(media_item_id = %item.id, error = %error, "media item purged but its content remains");
            }
        }
        tracing::info!(media_item_id = %item.id, "media item purged");
        metrics::counter!("media_items_purged_total").increment(1);
        Ok(true)
    }
}
