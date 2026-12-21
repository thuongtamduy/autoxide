//! Một đường tải lên cho mọi nơi lưu: máy chủ cấp đích (URL), client tự gửi nội dung tới đó, rồi báo hoàn tất.
//! Client viết một lần — nơi lưu là ổ đĩa, S3 hay R2 thì hình dạng request và trả lời như nhau. Không nhận nội dung
//! file trong thân request của API thường.
//!
//! - **Bắt đầu** (`POST /files/uploads`): kiểm tên, loại khai, cỡ, SHA-256 nếu khai (mọi lỗi báo một lần); GIỮ CHỖ
//!   hạn mức dung lượng theo cỡ khai (mã `files.file:<id lượt>`: file sẽ thành mang đúng ID của lượt) — nội dung tải
//!   dở cũng chiếm nơi lưu; ghi dòng lượt. File tới [`Uploads::part_bytes`](crate::config::Uploads) byte gửi bằng
//!   MỘT PUT; lớn hơn thì từng phần cỡ cố định (tối đa [`MAX_PARTS`] phần), đích của từng phần lấy ở
//!   `GET /files/uploads/{id}/parts` (cũng là cách lấy đích mới khi đích cũ hết hạn, và xem phần nào đã tới).
//! - **Đích**: nơi lưu cấp được link ký sẵn (S3: `PutObject`, hay multipart upload với `UploadPart` từng phần) thì
//!   client gửi thẳng lên đó, vào một object TẠM `files-parts/<id>/<…>`; không (ổ đĩa) thì đích là endpoint của chính
//!   máy chủ (`links.rs`, `receive.rs`) với token ký HMAC gắn khách + lượt + số phần + cỡ + hạn, không cần đăng nhập
//!   — với client y như link ký sẵn của S3.
//! - **Hoàn tất** (`complete.rs`): kiểm đủ nội dung, đổi lượt sang `completing` (một lệnh duy nhất nhận việc) cùng
//!   transaction với job dự phòng; đọc lại nội dung, đo cỡ, băm, đọc loại thật (`sniff.rs`) trong lúc chép sang chỗ
//!   cuối `files/<id>`; đạt thì tạo `files_file` + event cùng transaction rồi vào hàng quét virus. Lượt một phần xong
//!   ngay trong request; lượt nhiều phần do job làm (ghép hàng GiB không vừa một request).
//! - **Huỷ / dọn** (`cleanup.rs`): xoá dòng, trả chỗ giữ, job xoá nội dung tạm (và huỷ multipart upload trên S3);
//!   job mỗi giờ dọn lượt quá hạn.
//!
//! Vì sao nội dung luôn qua chỗ TẠM rồi mới chép sang chỗ cuối: link ký sẵn không thu hồi được, còn dùng được tới hạn
//! kể cả sau khi hoàn tất, nên nó không bao giờ được trỏ vào nội dung đã kiểm (nơi lưu không kiểm hash sẽ nhận PUT lại
//! nội dung khác). Chỗ cuối chỉ nhận đúng những byte vừa đo và băm.
//!
//! Theo khách: dòng ở database của khách, handle `tenant.db()` tự lọc `tenant_id`; nội dung ở nơi lưu của khách
//! (`TenantStorage`, khoá có tiền tố khách).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{Storage as _, UploadConstraints};
use uuid::Uuid;

use crate::entity::{
    FileRow, PartRow, TARGET_SERVER, TARGET_STORAGE, UPLOAD_COMPLETED, UPLOAD_COMPLETING,
    UPLOAD_FAILED, UPLOAD_PENDING, UploadRow, part_key,
};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::{FileRecord, FileService, STORAGE_LIMIT, check_name, storage_reference};

mod cleanup;
mod complete;
pub(crate) mod http;
mod inline;
mod links;
mod receive;
pub(crate) mod tools;

pub(crate) use cleanup::{
    REMOVE_CONTENT, RemoveContent, SWEEP, Sweep, erase_user_uploads, export_uploads,
};
pub(crate) use complete::{COMPLETE_UPLOAD, COMPLETION_DEADLINE, CompleteUpload};
pub(crate) use links::{LINK_REASON, Links};

/// Số phần tối đa của một lượt (như S3 multipart).
pub(crate) const MAX_PARTS: u64 = 10_000;

/// Lượt xin bắt đầu.
#[derive(Debug, Clone)]
pub(crate) struct StartUpload {
    pub name: String,
    pub content_type: String,
    pub size: u64,
    pub sha256: Option<String>,
}

/// Nơi gửi nội dung (một phần, hay cả file khi chỉ một phần): gửi đúng `method`, `url`, `headers`, trước `expires_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub expires_at: Timestamp,
}

/// Đích của một phần, kèm phần đó đã tới chưa.
#[derive(Debug, Clone)]
pub(crate) struct PartTarget {
    pub number: u64,
    pub size: u64,
    pub received: bool,
    pub target: Target,
}

/// Một lượt, và file của nó khi đã xong (còn sống, người gọi xem được).
#[derive(Debug, Clone)]
pub(crate) struct UploadState {
    pub upload: UploadRow,
    pub file: Option<FileRecord>,
    /// Đích gửi cả file: chỉ có ngay khi bắt đầu một lượt một phần.
    pub target: Option<Target>,
}

/// Cỡ đúng của phần `number` (từ 1) của lượt: phần cuối nhận phần còn lại.
pub(crate) fn part_length(upload: &UploadRow, number: u64) -> u64 {
    let (size, part) = (as_u64(upload.size), as_u64(upload.part_size));
    let start = number.saturating_sub(1).saturating_mul(part);
    part.min(size.saturating_sub(start))
}

pub(crate) fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

pub(crate) fn as_i64(value: u64) -> Result<i64, Error> {
    i64::try_from(value).map_err(Error::internal)
}

/// Cỡ phần của file `size` byte với ngưỡng một phần `threshold`: tới ngưỡng thì một phần (cả file); lớn hơn thì phần
/// cỡ ngưỡng, lớn hơn nữa khi file sẽ quá [`MAX_PARTS`] phần.
pub(crate) fn part_size_for(size: u64, threshold: u64) -> u64 {
    if size <= threshold { size } else { threshold.max(size.div_ceil(MAX_PARTS)) }
}

impl FileService {
    /// Bắt đầu một lượt tải lên. Cần `files.upload`.
    pub(crate) async fn start_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StartUpload,
    ) -> Result<UploadState, Error> {
        principal.require(&FILES_UPLOAD)?;
        let mut problems: Vec<FieldError> = Vec::new();
        let name = check_name(&input.name)
            .map_err(|error| problems.extend(error.fields().iter().cloned()))
            .ok();
        let limits = self.limits_for(tenant).await?;
        let content_type = Self::declared_type(&limits, &input.content_type, &mut problems);
        let max = limits.max_bytes;
        if !(1..=max).contains(&input.size) {
            problems.push(
                FieldError::new("size", "out_of_range", "must be 1 to {max} bytes")
                    .with_param("max", max),
            );
        }
        let sha256 = match input.sha256.as_deref().map(parse_sha256) {
            None => Some(None),
            Some(Some(digest)) => Some(Some(digest)),
            Some(None) => {
                problems.push(sha256_invalid());
                None
            }
        };
        let (Some(name), Some(content_type), Some(sha256), true) =
            (name, content_type, sha256, problems.is_empty())
        else {
            return Err(Error::validation(problems));
        };

        let id = Uuid::now_v7();
        let part_size = part_size_for(input.size, self.uploads.part_bytes);
        let part_count = input.size.div_ceil(part_size);
        let created_at = Timestamp::now();
        let expires_at = created_at + self.uploads.ttl;
        let link_ttl = self.link_ttl(created_at, expires_at);
        // Hạn mức dung lượng: giữ chỗ theo cỡ khai (kiểm còn chỗ), dưới mã của file sẽ thành; ghi xong dòng lượt thì
        // xác nhận ngay — nội dung tải dở chiếm nơi lưu như một file, và bộ đếm đối soát (`StorageCounter`) cũng cộng
        // lượt chưa xong. Chỗ chỉ "giữ" thì kernel cộng thêm vào số đếm khi đối soát và tự trả sau ít phút: để giữ suốt
        // lượt (24 giờ) sẽ vừa đếm hai lần vừa hết hạn giữa chừng. Trả lại khi huỷ, dọn hay hỏng; xong thì để nguyên.
        let reference = storage_reference(id);
        let amount = as_i64(input.size)?;
        self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await?;

        // Nơi lưu cấp được link ký sẵn thì client gửi thẳng lên đó (object tạm); không thì gửi về máy chủ này.
        let store = self.store(tenant);
        let staging = part_key(id, Uuid::now_v7());
        let direct = self
            .storage_target(
                &store,
                &staging,
                part_count,
                &content_type,
                input.size,
                sha256,
                link_ttl,
            )
            .await;
        let (storage_link, multipart_id) = match direct {
            Ok(direct) => direct,
            Err(error) => {
                self.release_hold(tenant, id).await;
                return Err(error);
            }
        };
        let direct = storage_link.is_some() || multipart_id.is_some();
        let upload = UploadRow {
            tenant_id: TenantKey::new(tenant.id()),
            id,
            owner_id: principal.user_id(),
            name,
            content_type,
            size: amount,
            part_size: as_i64(part_size)?,
            part_count: as_i64(part_count)?,
            sha256: sha256.map(|digest| hex(&digest)),
            target: if direct { TARGET_STORAGE } else { TARGET_SERVER }.to_owned(),
            storage_key: direct.then_some(staging.clone()),
            multipart_id: multipart_id.clone(),
            status: UPLOAD_PENDING.to_owned(),
            file_id: None,
            error: None,
            created_at,
            expires_at,
            completed_at: None,
        };
        let inserted = async {
            let transaction = tenant.db().begin_write().await?;
            transaction.insert(upload.clone()).exec().await?;
            transaction.commit().await
        };
        if let Err(error) = inserted.await {
            self.release_hold(tenant, id).await;
            if let Some(multipart_id) = &multipart_id
                && let Err(abort) = store.abort_multipart_upload(&staging, multipart_id).await
            {
                tracing::warn!(upload_id = %id, error = %abort, "cannot abort a multipart upload");
            }
            return Err(error);
        }
        if let Err(error) = self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await
        {
            // Chỗ giữ tự hết hạn sau ít phút; bộ đếm đối soát vẫn cộng lượt này nên số dùng được sửa lại.
            tracing::warn!(upload_id = %id, error = %error, "cannot confirm the storage held by an upload");
        }
        let target = match (part_count, storage_link) {
            (1, Some(link)) => Some(Target {
                method: link.method,
                url: link.url,
                headers: link.headers,
                expires_at: link.expires_at,
            }),
            (1, None) => Some(self.server_target(tenant, &upload, 1).await?),
            _ => None,
        };
        tracing::info!(upload_id = %id, size = input.size, part_count, target = %upload.target, "upload started");
        metrics::counter!("files_uploads_started_total").increment(1);
        Ok(UploadState { upload, file: None, target })
    }

    /// Đích trên nơi lưu cho một lượt mới `part_count` phần có object tạm `staging`: link `PUT` ký sẵn (một phần),
    /// hay ID multipart upload vừa tạo (nhiều phần). Cả hai `None`: nơi lưu không cấp link (ổ đĩa).
    #[allow(clippy::too_many_arguments)]
    async fn storage_target(
        &self,
        store: &autoxide_kernel::unstable::storage::TenantStorage,
        staging: &str,
        part_count: u64,
        content_type: &str,
        size: u64,
        sha256: Option<[u8; 32]>,
        link_ttl: std::time::Duration,
    ) -> Result<(Option<autoxide_kernel::unstable::storage::PresignedUpload>, Option<String>), Error>
    {
        if part_count == 1 {
            let constraints = UploadConstraints::new(size, content_type, sha256);
            return Ok((store.presign_upload(staging, &constraints, link_ttl).await?, None));
        }
        Ok((None, store.create_multipart_upload(staging, content_type).await?))
    }

    /// Cỡ lớn nhất một phần có thể có (cỡ phần của file lớn nhất được nhận): giới hạn thân request của endpoint nhận
    /// phần về máy chủ.
    pub(crate) fn max_part_bytes(&self) -> u64 {
        part_size_for(self.limits().max_bytes, self.uploads.part_bytes)
    }

    /// Lượt `id` và file của nó (khi đã xong). `files.upload` (lượt của mình) hay `files.manage` (của mọi người).
    pub(crate) async fn upload_state(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadState, Error> {
        let upload = self.visible_upload(tenant, principal, id).await?;
        self.state_of(tenant, principal, upload).await
    }

    /// Trạng thái của `upload` đã đọc: kèm file khi lượt đã xong và file còn (có thể đã bị xoá từ đó).
    pub(crate) async fn state_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        upload: UploadRow,
    ) -> Result<UploadState, Error> {
        let file = match upload.file_id.filter(|_| upload.status == UPLOAD_COMPLETED) {
            // `read_latest()`: file vừa tạo bởi lệnh hoàn tất / job vẫn thấy.
            Some(file_id) => {
                let found = tenant
                    .db()
                    .read_latest()
                    .find::<FileRow>()
                    .filter(FileRow::ID.eq(file_id))
                    .one()
                    .await?;
                found.filter(|file| {
                    principal.has(&FILES_MANAGE)
                        || (file.owner_id == principal.user_id() && principal.has(&FILES_UPLOAD))
                })
            }
            None => None,
        };
        Ok(UploadState { upload, file, target: None })
    }

    /// Một trang đích của các phần của lượt `id` (đang nhận nội dung), theo số thứ tự (mặc định tăng dần): link mới
    /// ký (hạn mới), và phần đó đã tới chưa.
    pub(crate) async fn part_targets(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<PartTarget>, Error> {
        let upload = self.open_upload(tenant, principal, id).await?;
        // Số thứ tự đệm 0 (`00042`): `page_of` sắp theo chữ.
        let numbers: Vec<u64> = (1..=as_u64(upload.part_count)).collect();
        let page = page_of(numbers, |number| format!("{number:05}"), page)?;
        let received = self.received_parts(tenant, &upload).await?;
        let mut items = Vec::with_capacity(page.data.len());
        for &number in &page.data {
            items.push(PartTarget {
                number,
                size: part_length(&upload, number),
                received: received.contains(&number),
                target: self.part_target(tenant, &upload, number).await?,
            });
        }
        Ok(Page { data: items, pagination: page.pagination })
    }

    /// Số thứ tự các phần đã tới (đúng cỡ) của `upload`.
    async fn received_parts(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
    ) -> Result<std::collections::BTreeSet<u64>, Error> {
        if upload.target == TARGET_SERVER {
            let numbers: Vec<(i64,)> = tenant
                .db()
                .read_latest()
                .find::<PartRow>()
                .filter(PartRow::UPLOAD_ID.eq(upload.id))
                .select((PartRow::NUMBER,))
                .all()
                .await?;
            return Ok(numbers.into_iter().map(|(number,)| as_u64(number)).collect());
        }
        let store = self.store(tenant);
        let staging = staging_key(upload)?;
        match &upload.multipart_id {
            Some(multipart_id) => {
                let parts =
                    store.list_upload_parts(staging, multipart_id).await?.unwrap_or_default();
                Ok(parts
                    .into_iter()
                    .map(|part| (u64::from(part.number), part.size))
                    .filter(|(number, size)| *size == part_length(upload, *number))
                    .map(|(number, _)| number)
                    .collect())
            }
            None => {
                let head = store.head(staging).await?;
                let arrived = head.is_some_and(|info| info.size == as_u64(upload.size));
                Ok(if arrived { [1].into() } else { Default::default() })
            }
        }
    }

    /// Đích của phần `number` của `upload`: link ký sẵn của nơi lưu, hay link về máy chủ này.
    async fn part_target(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        number: u64,
    ) -> Result<Target, Error> {
        if upload.target == TARGET_SERVER {
            return self.server_target(tenant, upload, number).await;
        }
        let store = self.store(tenant);
        let staging = staging_key(upload)?;
        let ttl = self.link_ttl(Timestamp::now(), upload.expires_at);
        let size = part_length(upload, number);
        let link = match &upload.multipart_id {
            Some(multipart_id) => {
                let number = u32::try_from(number).map_err(Error::internal)?;
                store.presign_upload_part(staging, multipart_id, number, size, ttl).await?
            }
            None => {
                let sha256 = upload.sha256.as_deref().and_then(parse_sha256);
                let constraints = UploadConstraints::new(size, upload.content_type.clone(), sha256);
                store.presign_upload(staging, &constraints, ttl).await?
            }
        };
        let link = link.ok_or_else(|| {
            Error::internal("the storage of this upload no longer issues upload links")
        })?;
        Ok(Target {
            method: link.method,
            url: link.url,
            headers: link.headers,
            expires_at: link.expires_at,
        })
    }

    /// Hạn của link cấp lúc `issued` cho lượt hết hạn lúc `expires_at`: hạn link cấu hình, không quá hạn của lượt (ít
    /// nhất một giây, để S3 không từ chối hạn 0).
    pub(crate) fn link_ttl(&self, issued: Timestamp, expires_at: Timestamp) -> std::time::Duration {
        let left = u64::try_from(expires_at.since(issued).as_secs()).unwrap_or(0).max(1);
        self.uploads.link_ttl.min(std::time::Duration::from_secs(left))
    }

    /// Lượt `id` người gọi được thấy: của mình (`files.upload`) hay của mọi người (`files.manage`). Không được thấy thì
    /// báo "không có" — không để lộ lượt của người khác có tồn tại.
    pub(crate) async fn visible_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadRow, Error> {
        principal.require_any(&[&FILES_UPLOAD, &FILES_MANAGE])?;
        // `read_latest()`: client hỏi ngay sau khi bắt đầu hay gửi nội dung — bản sao đọc trễ sẽ trả lời sai.
        let upload = tenant
            .db()
            .read_latest()
            .find::<UploadRow>()
            .filter(UploadRow::ID.eq(id))
            .one()
            .await?;
        upload
            .filter(|upload| {
                principal.has(&FILES_MANAGE)
                    || (upload.owner_id == principal.user_id() && principal.has(&FILES_UPLOAD))
            })
            .ok_or_else(|| upload_not_found(id))
    }

    /// Như [`visible_upload`](Self::visible_upload), và lượt còn nhận nội dung.
    async fn open_upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UploadRow, Error> {
        still_open(Some(self.visible_upload(tenant, principal, id).await?), id)
    }
}

/// Khoá object tạm của lượt gửi thẳng lên nơi lưu.
pub(crate) fn staging_key(upload: &UploadRow) -> Result<&str, Error> {
    upload
        .storage_key
        .as_deref()
        .ok_or_else(|| Error::internal(format!("upload {} has no storage key", upload.id)))
}

/// `upload` còn nhận nội dung: có, đang `pending`, chưa hết hạn.
pub(crate) fn still_open(upload: Option<UploadRow>, id: Uuid) -> Result<UploadRow, Error> {
    let upload = upload.ok_or_else(|| upload_not_found(id))?;
    if upload.status != UPLOAD_PENDING {
        return Err(upload_closed(&upload));
    }
    if Timestamp::now() > upload.expires_at {
        return Err(upload_expired(id));
    }
    Ok(upload)
}

/// 64 chữ số hex (hoa hay thường) thành 32 byte; sai dạng → `None`.
pub(crate) fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    // `from_str_radix` nhận cả dấu `+` đứng đầu (`"+f"`): kiểm từng ký tự là chữ số hex trước.
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let pair = text.get(index * 2..index * 2 + 2)?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

/// Byte thành chữ số hex thường.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn sha256_invalid() -> FieldError {
    FieldError::new("sha256", "invalid", "must be the SHA-256 of the content, as 64 hex digits")
}

pub(crate) fn upload_not_found(id: Uuid) -> Error {
    Error::not_found("files.upload_not_found", "There is no upload `{id}` of yours.")
        .with_param("id", id)
}

pub(crate) fn upload_expired(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_expired",
        "Upload `{id}` has expired. Start a new one with `POST /api/v1/files/uploads`.",
    )
    .with_param("id", id)
}

/// Lượt không còn nhận nội dung (đang hoàn tất, đã xong hay đã hỏng).
pub(crate) fn upload_closed(upload: &UploadRow) -> Error {
    let (id, status) = (upload.id, upload.status.as_str());
    match status {
        UPLOAD_COMPLETING => Error::conflict(
            "files.upload_completing",
            "Upload `{id}` is being completed: it takes no more content and cannot be cancelled. \
             Follow it with `GET /api/v1/files/uploads/{id}`.",
        ),
        UPLOAD_COMPLETED => Error::conflict(
            "files.upload_completed",
            "Upload `{id}` is already completed: it takes no more content and cannot be cancelled. \
             Delete its file instead.",
        ),
        UPLOAD_FAILED => upload_failed(upload),
        _ => Error::internal(format!("upload {id} is in an unknown state `{status}`")),
    }
    .with_param("id", id)
}

/// Lượt đã hỏng: nêu lỗi đã khiến nó hỏng.
pub(crate) fn upload_failed(upload: &UploadRow) -> Error {
    Error::conflict(
        "files.upload_failed",
        "Upload `{id}` failed ({error}) and its content was removed. Start a new upload.",
    )
    .with_param("id", upload.id)
    .with_param("error", upload.error.as_deref().unwrap_or("files.upload_failed"))
}

pub(crate) fn upload_incomplete(id: Uuid, missing: u64, first: u64) -> Error {
    Error::conflict(
        "files.upload_incomplete",
        "Upload `{id}` is missing {missing} part(s), starting with part {first}. Send them, then \
         complete again; `GET /api/v1/files/uploads/{id}/parts` gives their addresses.",
    )
    .with_param("id", id)
    .with_param("missing", missing)
    .with_param("first", first)
}

pub(crate) fn upload_mismatch(detail: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "files.upload_mismatch",
        "The uploaded content does not match what was declared: {detail}. The upload failed and its \
         content was removed; start a new upload with the right file.",
    )
    .with_param("detail", detail)
}

pub(crate) fn part_mismatch(number: u64, detail: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "files.part_mismatch",
        "Part {number} does not match: {detail}. Send it again to the same address.",
    )
    .with_param("number", number)
    .with_param("detail", detail)
}

#[cfg(test)]
pub(crate) mod tests;
