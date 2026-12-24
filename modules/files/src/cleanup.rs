//! Job dọn hằng ngày: nội dung dưới `files/` mà không còn dòng nào trong `files_file` trỏ tới
//! — request bị huỷ giữa lúc ghi nội dung và lúc lưu dòng, xoá nội dung hỏng sau khi
//! dòng đã xoá, upload kết thúc sau khi tài khoản đã bị xoá; và nội dung phần dưới `files-parts/<lượt>/` mà
//! lượt không còn sống (`pending` / `completing`) — sót lại khi xoá nội dung lỗi giữa chừng. `files/<id>` của
//! một lượt đang nối (`completing`, cùng ID) chưa có dòng file nhưng không bị đụng tới.
//!
//! Theo khách: nội dung của khách mặc định ở `files/<id>`, của khách khác ở
//! `tenants/<khách>/files/<id>`. Mỗi khoá được đối chiếu với **database của chính khách đó**
//! (mở qua `TenantDirectory::open_other_tenant`, lý do `files.clean_orphans`): một khoá không bao giờ bị coi là mồ côi chỉ vì job đang chạy trên database
//! khác. Khoá của khách không còn trong sổ thì để nguyên.
//!
//! Job quét mọi nơi lưu: nơi lưu chung và nơi lưu riêng của từng placement
//! (`TenantDirectory::every_file_store`); ở mỗi nơi chỉ xét khách đang lưu file ở đó (bản sao còn sót
//! sau khi dời khách không phải việc của job này — `autoxide tenant purge-copy`). Chạy một lần mỗi
//! ngày trên database điều khiển.

use autoxide_kernel::time::{Duration, Timestamp};
use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use uuid::Uuid;

use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::tenancy::{FileStore, TenantStatus};

use crate::entity::{FileRow, UPLOAD_COMPLETING, UPLOAD_PENDING, UploadRow};
use crate::service::FileService;

pub(crate) const CLEAN_ORPHANS: &str = "files.clean_orphans";
/// Nội dung mới hơn chừng này không bị đụng tới: có thể đang được tải lên, chưa kịp lưu dòng.
const GRACE_HOURS: i64 = 24;
/// Số khoá kiểm mỗi câu truy vấn.
const BATCH: usize = 200;
const PREFIX: &str = "files/";
/// Nội dung tạm của lượt tải lên (`uploads.rs`): phần gửi về máy chủ, object tạm trên S3.
const PARTS_PREFIX: &str = "files-parts/";
/// Ảnh thu nhỏ (`variants.rs`): `files-variants/<file>/<cỡ>-<id dòng>`, mồ côi khi dòng không còn.
const VARIANTS_PREFIX: &str = "files-variants/";
/// Chứng cứ (`evidence.rs`): `files-evidence/<id dòng>`, mồ côi khi dòng không còn.
const EVIDENCE_PREFIX: &str = "files-evidence/";

/// Khách mà dòng và nội dung file không đang được chép đi đâu hay từ đâu tới.
fn settled(status: TenantStatus) -> bool {
    matches!(status, TenantStatus::Active | TenantStatus::Suspended | TenantStatus::Maintenance)
}

/// Một khoá có thể mồ côi: nội dung file `files/<id>`, hay phần `files-parts/<lượt>/<id phần>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Candidate {
    File(Uuid),
    Part {
        upload: Uuid,
        part: Uuid,
    },
    /// Ảnh thu nhỏ `files-variants/<file>/<cỡ>-<dòng>`: mồ côi khi không còn dòng `files_variants` mang ID đó.
    Variant {
        file: Uuid,
        row: Uuid,
    },
    Evidence(Uuid),
}

impl Candidate {
    /// ID mang thời điểm tạo của nội dung.
    fn created_id(self) -> Uuid {
        match self {
            Candidate::File(id)
            | Candidate::Evidence(id)
            | Candidate::Part { part: id, .. }
            | Candidate::Variant { row: id, .. } => id,
        }
    }
}

pub(crate) struct CleanOrphans {
    pub service: Arc<FileService>,
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl JobHandler for CleanOrphans {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.service.clean_orphans(&self.tenants, Timestamp::now()).await.map(|_| ())
    }
}

/// Khách và nội dung của khoá `key` ở nơi lưu chung; `None` khi không phải khoá nội dung file hay phần.
fn parse_key(key: &str) -> Option<(TenantId, Candidate)> {
    let (tenant, own) = match key.strip_prefix("tenants/") {
        Some(rest) => {
            let (tenant, own) = rest.split_once('/')?;
            (TenantId::from_uuid(Uuid::parse_str(tenant).ok()?), own)
        }
        None => (autoxide_kernel::unstable::tenancy::DEFAULT_TENANT, key),
    };
    if let Some(id) = own.strip_prefix(PREFIX) {
        return Some((tenant, Candidate::File(Uuid::parse_str(id).ok()?)));
    }
    if let Some(id) = own.strip_prefix(EVIDENCE_PREFIX) {
        return Some((tenant, Candidate::Evidence(Uuid::parse_str(id).ok()?)));
    }
    if let Some(rest) = own.strip_prefix(VARIANTS_PREFIX) {
        let (file, name) = rest.split_once('/')?;
        let (_, row) = name.split_once('-')?;
        let (file, row) = (Uuid::parse_str(file).ok()?, Uuid::parse_str(row).ok()?);
        return Some((tenant, Candidate::Variant { file, row }));
    }
    let (upload, part) = own.strip_prefix(PARTS_PREFIX)?.split_once('/')?;
    let (upload, part) = (Uuid::parse_str(upload).ok()?, Uuid::parse_str(part).ok()?);
    Some((tenant, Candidate::Part { upload, part }))
}

impl FileService {
    /// Xoá nội dung mồ côi (của mọi khách) cũ hơn `now - GRACE_HOURS`. Trả số khoá đã xoá.
    pub(crate) async fn clean_orphans(
        &self,
        tenants: &TenantDirectory,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let mut removed = 0;
        let reason = &crate::CLEAN_ORPHANS_REASON;
        for store in tenants.every_file_store(self.storage().clone(), reason).await? {
            removed += self.clean_store(tenants, &store, now).await?;
        }
        if removed > 0 {
            tracing::info!(keys = removed, "orphaned file content removed");
        }
        Ok(removed)
    }

    /// Như [`clean_orphans`](Self::clean_orphans), ở một nơi lưu.
    async fn clean_store(
        &self,
        tenants: &TenantDirectory,
        store: &FileStore,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let storage = &store.storage;
        let cutoff = now - Duration::from_hours(GRACE_HOURS);
        let mut keys = storage.keys_with_prefix(PREFIX).await?;
        keys.extend(storage.keys_with_prefix("tenants/").await?.into_iter().filter(|key| {
            key.contains("/files/")
                || key.contains("/files-parts/")
                || key.contains("/files-variants/")
                || key.contains("/files-evidence/")
        }));
        keys.extend(storage.keys_with_prefix(PARTS_PREFIX).await?);
        keys.extend(storage.keys_with_prefix(VARIANTS_PREFIX).await?);
        keys.extend(storage.keys_with_prefix(EVIDENCE_PREFIX).await?);
        // Theo khách: (khoá, nội dung) đủ cũ.
        let mut by_tenant: std::collections::BTreeMap<TenantId, Vec<(String, Candidate)>> =
            std::collections::BTreeMap::new();
        for key in keys {
            match parse_key(&key) {
                Some((tenant, candidate))
                    if created_at(candidate.created_id()).is_some_and(|time| time < cutoff) =>
                {
                    by_tenant.entry(tenant).or_default().push((key, candidate));
                }
                Some(_) => {}
                None => tracing::warn!(key, "unexpected key under files/; left alone"),
            }
        }
        let mut removed = 0;
        for (tenant_id, candidates) in by_tenant {
            let opened = tenants.open_other_tenant(tenant_id, &crate::CLEAN_ORPHANS_REASON).await;
            let Ok(tenant) = opened else {
                // Khách không còn trong sổ (hay chưa mở được database của nó): không đoán.
                continue;
            };
            // Khách đang được tách, gộp hay dời: nội dung được chép TRƯỚC dòng của nó, có khi cả giờ. Lượt sau dọn.
            if !store.serves(&tenant) || !settled(tenant.status()) {
                continue;
            }
            for chunk in candidates.chunks(BATCH) {
                let ids: Vec<Uuid> = chunk
                    .iter()
                    .map(|(_, candidate)| match candidate {
                        Candidate::File(id)
                        | Candidate::Evidence(id)
                        | Candidate::Part { upload: id, .. }
                        | Candidate::Variant { file: id, .. } => *id,
                    })
                    .collect();
                // Thứ tự đọc là bắt buộc: lượt còn sống TRƯỚC, dòng file SAU. Một lượt chỉ đi một chiều, từ sống
                // (`pending` / `completing`) sang có file (`completed`, cùng transaction tạo dòng file cùng ID) hay sang
                // chết; nên nếu lúc đọc lượt nó đã không còn sống mà vẫn sẽ có file, thì dòng file đã commit trước lúc
                // đó và lần đọc file sau thấy nó. Đọc ngược lại thì lệnh hoàn tất commit xen giữa hai lần đọc làm ta xoá
                // nội dung của một file vừa có. `read_latest()`: dòng vừa lưu chưa tới read replica thì vẫn thấy, không
                // chiếm khoá ghi.
                let rows: Vec<(Uuid,)> = tenant
                    .db()
                    .read_latest()
                    .find::<UploadRow>()
                    .filter(UploadRow::ID.is_in(ids.clone()))
                    .filter(
                        UploadRow::STATUS
                            .is_in([UPLOAD_PENDING.to_owned(), UPLOAD_COMPLETING.to_owned()]),
                    )
                    .select((UploadRow::ID,))
                    .all()
                    .await?;
                // Lượt còn sống: phần của nó, và file nó đang nối (cùng ID), chưa phải mồ côi.
                let live: HashSet<Uuid> = rows.into_iter().map(|(id,)| id).collect();
                // File trong thùng rác vẫn giữ nội dung (khôi phục được): không phải mồ côi.
                let rows: Vec<(Uuid,)> = tenant
                    .db()
                    .read_latest()
                    .find::<FileRow>()
                    .with_deleted()
                    .filter(FileRow::ID.is_in(ids))
                    .select((FileRow::ID,))
                    .all()
                    .await?;
                let files: HashSet<Uuid> = rows.into_iter().map(|(id,)| id).collect();
                // Dòng ảnh thu nhỏ còn có của các file đó: nội dung của dòng đã bỏ (xoá lỗi) là mồ côi dù file còn.
                let variant_ids: Vec<Uuid> = chunk
                    .iter()
                    .filter_map(|(_, candidate)| match candidate {
                        Candidate::Variant { row, .. } => Some(*row),
                        _ => None,
                    })
                    .collect();
                let rows: Vec<(Uuid,)> = tenant
                    .db()
                    .read_latest()
                    .find::<crate::entity::VariantRow>()
                    .filter(crate::entity::VariantRow::ID.is_in(variant_ids))
                    .select((crate::entity::VariantRow::ID,))
                    .all()
                    .await?;
                let variants: HashSet<Uuid> = rows.into_iter().map(|(id,)| id).collect();
                let evidence_ids: Vec<Uuid> = chunk
                    .iter()
                    .filter_map(|(_, candidate)| match candidate {
                        Candidate::Evidence(id) => Some(*id),
                        _ => None,
                    })
                    .collect();
                let rows: Vec<(Uuid,)> = tenant
                    .db()
                    .read_latest()
                    .find::<crate::entity::EvidenceRow>()
                    .filter(crate::entity::EvidenceRow::ID.is_in(evidence_ids))
                    .select((crate::entity::EvidenceRow::ID,))
                    .all()
                    .await?;
                let evidence: HashSet<Uuid> = rows.into_iter().map(|(id,)| id).collect();
                for (key, candidate) in chunk {
                    let kept = match candidate {
                        Candidate::File(id) => files.contains(id) || live.contains(id),
                        Candidate::Part { upload, .. } => live.contains(upload),
                        // Dòng ảnh còn (file trong thùng rác giữ ảnh thu nhỏ như giữ nội dung).
                        Candidate::Variant { row, .. } => variants.contains(row),
                        Candidate::Evidence(id) => evidence.contains(id),
                    };
                    if kept {
                        continue;
                    }
                    storage.delete(key).await?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

/// Thời điểm tạo ghi trong UUIDv7 (ID của file cũng là tên nội dung của nó).
fn created_at(id: Uuid) -> Option<Timestamp> {
    let (seconds, nanos) = id.get_timestamp()?.to_unix();
    Timestamp::from_unix(i64::try_from(seconds).ok()?, nanos)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::time::{Duration, Timestamp};
    use autoxide_testkit::TestDatabase;
    use bytes::Bytes;
    use futures_util::StreamExt as _;

    use crate::testing::{no_limits, service};

    fn content(text: &'static str) -> autoxide_kernel::stream::ByteStream {
        futures_util::stream::iter([Ok(Bytes::from_static(text.as_bytes()))]).boxed()
    }

    /// Chỉ nội dung cũ hơn 24 giờ mà không có dòng nào trỏ tới mới bị xoá.
    #[tokio::test]
    async fn chi_xoa_noi_dung_mo_coi_da_cu() {
        TestDatabase::run(async |test| {
            let (files, database) = service(test, no_limits()).await;
            let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
            let ada = Principal::with_all_permissions(uuid::Uuid::now_v7());
            let kept =
                crate::testing::upload(&files, &tenant, &ada, "a.txt", "text/plain", b"kept").await;
            let storage = files.storage().clone();
            let orphan = format!("files/{}", uuid::Uuid::now_v7());
            storage.put(&orphan, content("orphan")).await.unwrap();
            storage.put("files/not-an-id", content("odd")).await.unwrap();

            // Mới: chưa đụng tới. Một ngày sau: chỉ nội dung mồ côi bị xoá.
            assert_eq!(
                files
                    .clean_orphans(&crate::testing::tenants(&database), Timestamp::now())
                    .await
                    .unwrap(),
                0
            );
            let later = Timestamp::now() + Duration::from_hours(25);
            assert_eq!(
                files.clean_orphans(&crate::testing::tenants(&database), later).await.unwrap(),
                1
            );
            assert!(storage.get(&orphan).await.unwrap().is_none());
            let parts =
                storage.keys_with_prefix(&crate::entity::parts_prefix(kept.id)).await.unwrap();
            assert!(parts.is_empty(), "{parts:?}");
            assert!(storage.get(&kept.storage_key()).await.unwrap().is_some());
            assert!(storage.get("files/not-an-id").await.unwrap().is_some());
        })
        .await
        .unwrap();
    }
}
