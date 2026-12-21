//! Tải lên khi nội dung đã nằm sẵn trong request (tool MCP `upload_file`): đi đúng luồng bắt đầu → nhận nội dung →
//! hoàn tất của REST (cùng kiểm tên/loại/kích thước, hạn mức, quét), chỉ khác là máy chủ tự ghi các byte thay vì
//! phát link cho client. Nội dung nhỏ (trần của tool), nên giữ trong bộ nhớ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::Storage as _;
use bytes::Bytes;

use super::{StartUpload, UploadState, part_length, staging_key};
use crate::entity::TARGET_SERVER;
use crate::service::FileService;

impl FileService {
    /// Tạo file từ `content` (cần `files.upload`). Trả trạng thái lượt như `complete_upload`: một phần thì xong ngay
    /// (`file` có); nhiều phần (ngưỡng phần cấu hình nhỏ) thì hoàn tất chạy nền (`completing`).
    pub(crate) async fn upload_inline(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StartUpload,
        content: Bytes,
    ) -> Result<UploadState, Error> {
        let state = self.start_upload(tenant, principal, input).await?;
        let upload = state.upload;
        if let Err(error) = self.send_inline(tenant, &upload, &content).await {
            // Lượt dở giữ chỗ dung lượng: huỷ để trả lại (lỗi huỷ chỉ ghi log, job dọn lo phần còn lại).
            if let Err(cancel) = self.cancel_upload(tenant, principal, upload.id).await {
                tracing::warn!(upload_id = %upload.id, error = %cancel, "cannot cancel a failed inline upload");
            }
            return Err(error);
        }
        self.complete_upload(tenant, principal, upload.id).await
    }

    async fn send_inline(
        &self,
        tenant: &TenantContext,
        upload: &crate::entity::UploadRow,
        content: &Bytes,
    ) -> Result<(), Error> {
        let stream = |bytes: Bytes| -> ByteStream {
            Box::pin(futures_util::stream::iter([Ok::<_, Error>(bytes)]))
        };
        if upload.target == TARGET_SERVER {
            let mut start = 0usize;
            for number in 1..=super::as_u64(upload.part_count) {
                let length =
                    usize::try_from(part_length(upload, number)).map_err(Error::internal)?;
                let end = start
                    .checked_add(length)
                    .ok_or_else(|| Error::internal("part offset overflow"))?;
                let part = content
                    .get(start..end)
                    .map(|slice| content.slice_ref(slice))
                    .ok_or_else(|| Error::internal("an inline upload part beyond its content"))?;
                self.store_part(tenant, upload.id, number, length as u64, stream(part)).await?;
                start += length;
            }
            return Ok(());
        }
        // Nơi lưu có link ký sẵn (S3): phần tối thiểu của multipart lớn hơn trần của tool nên lượt luôn một phần; ghi
        // thẳng vào object tạm mà hoàn tất sẽ đọc.
        if upload.part_count != 1 {
            return Err(Error::internal("an inline upload of several parts on direct storage"));
        }
        self.store(tenant).put(staging_key(upload)?, stream(content.clone())).await.map(drop)
    }
}
