//! Nhận một phần gửi về máy chủ này qua link có token (`links.rs`), khi nơi lưu là ổ đĩa.
//!
//! Ghi nội dung vào khoá RIÊNG của lần gửi (`files-parts/<lượt>/<id phần>`), vừa ghi vừa đo cỡ và băm, dừng ngay khi
//! vượt cỡ đúng của phần; sai cỡ thì xoá và báo. Đạt thì một transaction khoá dòng lượt, thay dòng phần cùng số (nếu
//! có); xong mới xoá nội dung của phần cũ. Hai lần gửi cùng một phần chồng nhau: khoá dòng lượt xếp chúng nối tiếp,
//! lần sau thay lần trước. Lệnh hoàn tất chỉ đọc phần đã có dòng, và đổi lượt sang `completing` trước khi đọc — phần
//! tới sau đó bị từ chối, nên nội dung đang ghép không đổi.

use autoxide_kernel::time::Timestamp;
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
use futures_util::StreamExt as _;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::links::link_invalid;
use super::{as_i64, as_u64, hex, part_length, part_mismatch, still_open};
use crate::entity::{PartRow, TARGET_SERVER, UploadRow, part_key};
use crate::service::FileService;

impl FileService {
    /// Lượt `id` của khách `tenant` (lấy từ token) khi phần `raw` của token đúng cho phần `number`. Chỉ đọc: bên gọi kiểm
    /// "khách chỉ đọc" (`TenantDirectory::ensure_writable`) SAU bước này — người không có token đúng không dò được khách
    /// nào đang chỉ đọc — rồi mới [`receive_part`](Self::receive_part).
    pub(crate) async fn linked_upload(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        number: u64,
        raw: &str,
    ) -> Result<UploadRow, Error> {
        let found = tenant
            .db()
            .read_latest()
            .find::<UploadRow>()
            .filter(UploadRow::ID.eq(id))
            .one()
            .await?;
        // Lượt không có, không gửi về máy chủ, số phần ngoài khoảng: không token nào được cấp cho nó — trả lời như
        // token sai, không để lộ lượt nào tồn tại.
        let upload = found
            .filter(|upload| upload.target == TARGET_SERVER)
            .filter(|upload| (1..=as_u64(upload.part_count)).contains(&number))
            .ok_or_else(|| link_invalid(id))?;
        self.check_link(tenant, &upload, number, raw).await?;
        Ok(upload)
    }

    /// Nhận phần `number` của lượt `upload` ([`linked_upload`](Self::linked_upload)): `content` phải đúng cỡ của phần đó.
    /// Gửi lại một phần đã có thì thay nó.
    pub(crate) async fn receive_part(
        &self,
        tenant: &TenantContext,
        upload: UploadRow,
        number: u64,
        content: ByteStream,
    ) -> Result<PartRow, Error> {
        let id = upload.id;
        let upload = still_open(Some(upload), id)?;
        let expected = part_length(&upload, number);
        self.store_part(tenant, id, number, expected, content).await
    }

    /// Ghi nội dung của phần `number` (đúng `expected` byte) và dòng của nó; dùng chung cho link có token và cho tool
    /// `upload_file` (nội dung đã nằm trong request, không có link).
    pub(crate) async fn store_part(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        number: u64,
        expected: u64,
        content: ByteStream,
    ) -> Result<PartRow, Error> {
        let part_id = Uuid::now_v7();
        let key = part_key(id, part_id);
        let store = self.store(tenant);
        let (written, size, sha256) = write_measured(&store, &key, content, expected).await;
        if let Err(error) = written {
            forget(&store, &key).await;
            if size > expected {
                return Err(part_mismatch(number, &format!("it is more than {expected} bytes")));
            }
            return Err(error);
        }
        if size != expected {
            forget(&store, &key).await;
            return Err(part_mismatch(number, &format!("it is {size} bytes, not {expected}")));
        }
        let part = PartRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: part_id,
            upload_id: id,
            number: as_i64(number)?,
            size: as_i64(size)?,
            sha256,
            created_at: Timestamp::now(),
        };
        let replaced = match self.save_part(tenant, &part).await {
            Ok(replaced) => replaced,
            Err(error) => {
                forget(&store, &key).await;
                return Err(error);
            }
        };
        if let Some(old) = replaced {
            forget(&store, &part_key(id, old)).await;
        }
        tracing::debug!(upload_id = %id, number, size, "upload part received");
        metrics::counter!("files_upload_parts_received_total").increment(1);
        Ok(part)
    }

    /// Ghi dòng phần `part` (thay phần cùng số nếu có) trong một transaction khoá dòng lượt. Trả ID của phần bị thay.
    async fn save_part(
        &self,
        tenant: &TenantContext,
        part: &PartRow,
    ) -> Result<Option<Uuid>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<UploadRow>()
            .for_update()
            .filter(UploadRow::ID.eq(part.upload_id))
            .one()
            .await?;
        // Lượt có thể vừa sang hoàn tất, bị huỷ hay hết hạn trong lúc ta ghi nội dung.
        if let Err(error) = still_open(locked, part.upload_id) {
            transaction.rollback().await?;
            return Err(error);
        }
        let old = transaction
            .find::<PartRow>()
            .filter(PartRow::UPLOAD_ID.eq(part.upload_id))
            .filter(PartRow::NUMBER.eq(part.number))
            .one()
            .await?;
        if let Some(old) = &old {
            transaction.delete::<PartRow>().filter(PartRow::ID.eq(old.id)).exec().await?;
        }
        transaction.insert(part.clone()).exec().await?;
        transaction.commit().await?;
        Ok(old.map(|old| old.id))
    }
}

/// Ghi `content` vào `key`, vừa ghi vừa đo cỡ và băm SHA-256; dừng bằng lỗi khi vượt `limit` byte (cỡ trả về khi
/// đó lớn hơn `limit`). Trả kết quả ghi, cỡ đã đọc và SHA-256 (hex).
async fn write_measured(
    store: &TenantStorage,
    key: &str,
    content: ByteStream,
    limit: u64,
) -> (Result<(), Error>, u64, String) {
    // `Arc<Mutex<…>>`: closure của luồng bị `put` giữ (có thể chạy ở thread khác), còn ta đọc kết quả sau khi `put`
    // xong — hai chủ cùng một trạng thái nên phải chia sẻ có khoá, không mượn được như biến thường.
    let state = Arc::new(Mutex::new((Sha256::new(), 0u64)));
    let counted = state.clone();
    let measured = content
        .map(move |chunk| {
            let chunk = chunk?;
            let mut guard = counted.lock().map_err(|_| Error::internal("upload hash lock"))?;
            guard.1 += chunk.len() as u64;
            if guard.1 > limit {
                return Err(Error::internal("upload content is larger than expected"));
            }
            guard.0.update(&chunk);
            Ok(chunk)
        })
        .boxed();
    let written = store.put(key, measured).await.map(drop);
    let (hasher, size) = match state.lock() {
        Ok(mut guard) => std::mem::replace(&mut *guard, (Sha256::new(), 0)),
        Err(_) => return (Err(Error::internal("upload hash lock")), 0, String::new()),
    };
    (written, size, hex(&hasher.finalize()))
}

/// Xoá nội dung tạm `key`, lỗi chỉ ghi log: không dòng nào trỏ tới nó nên job dọn mồ côi xoá sau.
pub(crate) async fn forget(store: &TenantStorage, key: &str) {
    if let Err(error) = store.delete(key).await {
        tracing::warn!(key, error = %error, "cannot remove temporary upload content");
    }
}
