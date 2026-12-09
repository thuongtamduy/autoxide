//! Upload chia phần nối lại được (upload session): file lớn gửi thành nhiều phần, rớt mạng thì hỏi server đã
//! nhận tới đâu rồi gửi tiếp — chạy y hệt khi file lưu trên ổ đĩa hay trên S3.
//!
//! Cách làm theo mô hình "upload session" quen thuộc (S3 multipart, Box chunked upload): phần có số thứ tự và cỡ cố
//! định, gửi theo thứ tự nào cũng được (song song được), mỗi phần kèm SHA-256 của nó, gửi lại một phần thì thay
//! phần cũ. Không dùng tus 1.0: tus nối theo offset (không gửi song song được), trả lời bằng header không theo
//! envelope / `Problem` chung, và không có bước hoàn tất riêng để kiểm hạn mức.
//!
//! - **Bắt đầu**: kiểm tên, loại, cỡ, cỡ phần, SHA-256 cả file nếu khai (mọi lỗi báo một lần); thử giữ chỗ hạn mức
//!   dung lượng rồi trả lại ngay (báo sớm khi chắc chắn không đủ chỗ, chưa giữ gì); ghi dòng phiên.
//! - **Gửi phần**: ghi nội dung vào khoá RIÊNG của lần gửi (`files-parts/<phiên>/<id phần>`), vừa ghi vừa đo cỡ và
//!   băm; sai cỡ hay sai SHA-256 thì xoá và báo. Đạt thì một transaction khoá dòng phiên, thay dòng phần cùng số
//!   (nếu có), gia hạn phiên; xong mới xoá nội dung của phần cũ. Hai lần gửi cùng một phần chồng nhau: khoá dòng
//!   phiên xếp chúng nối tiếp, lần sau thay lần trước, không bao giờ mất hay lẫn nội dung.
//! - **Hoàn tất**: đọc danh sách phần (đủ mọi số thứ tự), nối nội dung các phần theo thứ tự vào chỗ cuối của MỘT
//!   file mới (`files/<id mới>`), vừa ghi vừa băm; khớp SHA-256 đã khai; giữ chỗ hạn mức theo cỡ thật (như upload
//!   thường). Rồi một transaction khoá dòng phiên, kiểm phiên còn `pending` và danh sách phần không đổi, tạo bản
//!   ghi `files_file` + event `files.file_uploaded`, đánh dấu phiên xong, xoá dòng phần; sau đó xoá nội dung phần.
//!   Hai lệnh hoàn tất chồng nhau: mỗi lệnh ghi vào file mới của riêng nó, chỉ lệnh commit trước thắng; lệnh sau
//!   xoá bản của nó, trả hạn mức và trả cùng file của lệnh thắng. Không có trạng thái "đang hoàn tất" nào có thể
//!   kẹt lại khi máy chủ chết giữa chừng.
//! - **Huỷ**: xoá dòng phiên và phần, rồi nội dung phần.
//! - **Dọn**: job mỗi giờ xoá phiên `pending` quá hạn (mỗi phần nhận được gia hạn phiên) cùng phần của nó, và dòng
//!   của phiên đã xong sau một tuần.
//!
//! Theo khách: dòng ở database của khách, handle `tenant.db()` tự lọc `tenant_id`; nội dung ở nơi lưu của khách
//! (`TenantStorage`, khoá có tiền tố khách).

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, count, sum};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _, TenantStorage};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_kernel::unstable::upload::{hex, parse_sha256};
use futures_util::{StreamExt as _, TryStreamExt as _};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::entity::{
    FileRow, PartRow, SESSION_COMPLETED, SESSION_PENDING, SessionRow, part_key, parts_prefix,
};
use crate::events;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::{FileService, STORAGE_LIMIT, check_name, details, now, storage_reference};
use crate::uploads::{Completed, forget};

pub(crate) mod http;
pub(crate) mod tools;

/// Job dọn phiên bỏ dở (mỗi giờ, trên mọi database: bảng nằm ở database của từng khách).
pub(crate) const PURGE_SESSIONS: &str = "files.purge_upload_sessions";
/// Số phần tối đa của một phiên (như S3 multipart).
pub(crate) const MAX_PARTS: u64 = 10_000;
/// Cỡ phần khi client không chọn (nhỏ hơn cỡ phần lớn nhất của cấu hình thì lấy cỡ đó).
const DEFAULT_PART_SIZE: u64 = 8 * 1024 * 1024;
/// Dòng của phiên đã xong được giữ chừng này (hoàn tất gọi lại trả cùng file).
const KEEP_COMPLETED: Duration = Duration::from_hours(24 * 7);
/// Số phiên dọn mỗi lần chạy.
const PURGE_BATCH: u64 = 100;

/// Phiên xin bắt đầu.
#[derive(Debug, Clone)]
pub(crate) struct NewSession {
    pub name: String,
    pub content_type: String,
    pub size: u64,
    pub part_size: Option<u64>,
    pub sha256: Option<String>,
}

/// Một phiên và phần đã nhận của nó.
#[derive(Debug, Clone)]
pub(crate) struct SessionState {
    pub session: SessionRow,
    pub received_parts: u64,
    pub received_bytes: u64,
}

/// Mã thử giữ chỗ hạn mức lúc bắt đầu phiên `id` (giữ rồi trả ngay).
fn session_reference(id: Uuid) -> String {
    format!("files.upload_session:{id}")
}

/// Cỡ đúng của phần `number` (từ 1) trong phiên: phần cuối nhận phần còn lại.
fn part_length(session: &SessionRow, number: u64) -> u64 {
    let (size, part) = (as_u64(session.size), as_u64(session.part_size));
    let start = (number - 1) * part;
    part.min(size.saturating_sub(start))
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

fn as_i64(value: u64) -> Result<i64, Error> {
    i64::try_from(value).map_err(Error::internal)
}

impl FileService {
    /// Bắt đầu một upload session. Cần `files.upload`.
    pub(crate) async fn start_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewSession,
    ) -> Result<SessionState, Error> {
        principal.require(&FILES_UPLOAD)?;
        let mut problems: Vec<FieldError> = Vec::new();
        let name = check_name(&input.name)
            .map_err(|error| problems.extend(error.fields().iter().cloned()))
            .ok();
        let content_type = self.declared_type(&input.content_type, &mut problems);
        let max = self.sessions.max_bytes;
        let size_ok = (1..=max).contains(&input.size);
        if !size_ok {
            problems.push(
                FieldError::new("size", "out_of_range", "must be 1 to {max} bytes")
                    .with_param("max", max),
            );
        }
        // Cỡ phần nhỏ nhất để file vừa `MAX_PARTS` phần.
        let part_max = self.sessions.part_max_bytes;
        let fewest = if size_ok { input.size.div_ceil(MAX_PARTS).max(1) } else { 1 };
        let part_size =
            input.part_size.unwrap_or_else(|| DEFAULT_PART_SIZE.max(fewest).min(part_max));
        if !(fewest..=part_max).contains(&part_size) {
            problems.push(
                FieldError::new(
                    "part_size",
                    "out_of_range",
                    "must be {min} to {max} bytes (a file has at most 10000 parts)",
                )
                .with_param("min", fewest)
                .with_param("max", part_max),
            );
        }
        let sha256 = match input.sha256.as_deref().map(parse_sha256) {
            None => Some(None),
            Some(Some(digest)) => Some(Some(hex(&digest))),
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
        // Hạn mức dung lượng: chỉ thử (giữ rồi trả ngay) — báo sớm khi chắc chắn không đủ chỗ, không giữ chỗ suốt
        // phiên (có thể kéo dài nhiều ngày). Giữ thật khi hoàn tất, theo cỡ thật, như upload thường.
        let reference = session_reference(id);
        let amount = as_i64(input.size)?;
        self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await?;
        self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await?;

        let created_at = now();
        let session = SessionRow {
            tenant_id: TenantKey::new(tenant.id()),
            id,
            owner_id: principal.user_id(),
            name,
            content_type,
            size: amount,
            part_size: as_i64(part_size)?,
            part_count: as_i64(input.size.div_ceil(part_size))?,
            sha256,
            status: SESSION_PENDING.to_owned(),
            file_id: None,
            created_at,
            expires_at: created_at + self.sessions.ttl,
            completed_at: None,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(session.clone()).exec().await?;
        transaction.commit().await?;
        tracing::info!(session_id = %id, size = input.size, part_size, "upload session started");
        metrics::counter!("files_upload_sessions_started_total").increment(1);
        Ok(SessionState { session, received_parts: 0, received_bytes: 0 })
    }

    /// Phiên `id` và phần đã nhận. `files.upload` (phiên của mình) hay `files.manage` (của mọi người).
    pub(crate) async fn session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SessionState, Error> {
        // `read_latest()`: client hỏi "đã nhận tới đâu" ngay sau khi gửi một phần — bản sao đọc trễ sẽ trả thiếu
        // phần vừa nhận, client gửi lại vô ích.
        let session = self.visible_session(tenant, principal, id).await?;
        let totals: Vec<(i64, i64)> = tenant
            .db()
            .read_latest()
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(id))
            .select((count(), sum(PartRow::SIZE)))
            .all()
            .await?;
        let (parts, bytes) = totals.first().copied().unwrap_or_default();
        Ok(SessionState { session, received_parts: as_u64(parts), received_bytes: as_u64(bytes) })
    }

    /// Một trang phần đã nhận của phiên `id`, theo số thứ tự (mặc định tăng dần).
    pub(crate) async fn parts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<PartRow>, Error> {
        self.visible_session(tenant, principal, id).await?;
        tenant
            .db()
            .read_latest()
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(id))
            .page_by(PartRow::NUMBER, |part| part.number, PartRow::ID, page)
            .await
    }

    /// Nhận phần `number` của phiên `id`: `content` phải đúng cỡ của phần đó và có SHA-256 là `sha256`. Gửi lại
    /// một phần đã có thì thay nó.
    pub(crate) async fn put_part(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        number: u64,
        sha256: &str,
        content: ByteStream,
    ) -> Result<PartRow, Error> {
        let session = self.open_session(tenant, principal, id).await?;
        let count = as_u64(session.part_count);
        let mut problems = Vec::new();
        if !(1..=count).contains(&number) {
            problems.push(
                FieldError::new("number", "out_of_range", "must be 1 to {count}")
                    .with_param("count", count),
            );
        }
        let digest = parse_sha256(sha256).map(|digest| hex(&digest));
        if digest.is_none() {
            problems.push(sha256_invalid());
        }
        let (Some(digest), true) = (digest, problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let expected = part_length(&session, number);

        let part_id = Uuid::now_v7();
        let key = part_key(id, part_id);
        let store = self.store(tenant);
        let (written, size, sha) = write_measured(&store, &key, content, expected).await;
        if let Err(error) = written {
            forget(&store, &key).await;
            if size > expected {
                return Err(part_mismatch(number, &format!("it is more than {expected} bytes")));
            }
            return Err(error);
        }
        let wrong = if size != expected {
            Some(format!("it is {size} bytes, not {expected}"))
        } else if sha != digest {
            Some(format!("its SHA-256 is {sha}, not {digest}"))
        } else {
            None
        };
        if let Some(wrong) = wrong {
            forget(&store, &key).await;
            return Err(part_mismatch(number, &wrong));
        }

        let part = PartRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: part_id,
            session_id: id,
            number: as_i64(number)?,
            size: as_i64(size)?,
            sha256: digest,
            created_at: now(),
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
        tracing::debug!(session_id = %id, number, size, "upload part received");
        metrics::counter!("files_upload_parts_received_total").increment(1);
        Ok(part)
    }

    /// Ghi dòng phần `part` (thay phần cùng số nếu có) và gia hạn phiên, trong một transaction khoá dòng phiên.
    /// Trả ID của phần bị thay.
    async fn save_part(
        &self,
        tenant: &TenantContext,
        part: &PartRow,
    ) -> Result<Option<Uuid>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(part.session_id))
            .one()
            .await?;
        // Phiên có thể vừa hoàn tất, bị huỷ hay hết hạn trong lúc ta ghi nội dung.
        if let Err(error) = still_open(locked, part.session_id) {
            transaction.rollback().await?;
            return Err(error);
        }
        let old = transaction
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(part.session_id))
            .filter(PartRow::NUMBER.eq(part.number))
            .one()
            .await?;
        if let Some(old) = &old {
            transaction.delete::<PartRow>().filter(PartRow::ID.eq(old.id)).exec().await?;
        }
        transaction.insert(part.clone()).exec().await?;
        transaction
            .update::<SessionRow>()
            .set(SessionRow::EXPIRES_AT, now() + self.sessions.ttl)
            .filter(SessionRow::ID.eq(part.session_id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(old.map(|old| old.id))
    }

    /// Hoàn tất phiên `id`: nối các phần thành file. `files.upload` (phiên của mình) hay `files.manage`.
    pub(crate) async fn complete_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Completed, Error> {
        let session = self.visible_session(tenant, principal, id).await?;
        if let Some(file_id) = session.file_id {
            return self.existing(tenant, principal, file_id).await.map(Completed::Existing);
        }
        if Timestamp::now() > session.expires_at {
            return Err(session_expired(id));
        }
        // `read_latest()`: phần vừa nhận chưa tới bản sao đọc vẫn thấy.
        let parts = tenant
            .db()
            .read_latest()
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(id))
            .order_asc(PartRow::NUMBER)
            .all()
            .await?;
        let count = as_u64(session.part_count);
        if parts.len() as u64 != count {
            // Lệnh hoàn tất khác có thể vừa xong giữa lúc ta đọc phiên và đọc phần (nó xoá dòng phần).
            if let Some(file) = self.finished(tenant, principal, id).await? {
                return Ok(Completed::Existing(file));
            }
            let first = (1..=count)
                .zip(parts.iter().map(|part| as_u64(part.number)).chain(std::iter::repeat(0)))
                .find(|(want, have)| want != have)
                .map_or(1, |(want, _)| want);
            return Err(session_incomplete(id, count - parts.len() as u64, first));
        }

        // Nối các phần vào chỗ cuối của một file MỚI (của riêng lệnh này), vừa ghi vừa băm.
        let file_id = Uuid::now_v7();
        let final_key = crate::entity::storage_key(file_id);
        let store = Arc::new(self.store(tenant));
        let joined = join_parts(store.clone(), id, &parts);
        let size = as_u64(session.size);
        let (written, written_size, sha256) =
            write_measured(&store, &final_key, joined, size).await;
        let outcome = match written {
            Ok(()) if written_size != size => Err(Error::internal(format!(
                "the parts of upload session {id} add up to {written_size} bytes, not {size}"
            ))),
            Ok(()) => match &session.sha256 {
                Some(declared) if *declared != sha256 => Err(session_mismatch(declared, &sha256)),
                _ => Ok(()),
            },
            Err(error) => Err(error),
        };
        if let Err(error) = outcome {
            forget(&*store, &final_key).await;
            // Phần biến mất giữa lúc đọc: thường là một lệnh hoàn tất khác vừa xong (nó xoá phần).
            return match self.finished(tenant, principal, id).await? {
                Some(file) => Ok(Completed::Existing(file)),
                None => Err(error),
            };
        }

        // Hạn mức dung lượng: theo cỡ thật, giữ chỗ trước khi lưu bản ghi (như upload thường).
        let reference = storage_reference(file_id);
        let amount = as_i64(size)?;
        if let Err(error) =
            self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await
        {
            forget(&*store, &final_key).await;
            return Err(error);
        }
        let file = FileRow {
            id: file_id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: session.owner_id,
            name: session.name.clone(),
            content_type: session.content_type.clone(),
            size: amount,
            sha256,
            created_at: now(),
        };
        let parts: Vec<Uuid> = parts.iter().map(|part| part.id).collect();
        let saved = self.save_session_file(tenant, principal, id, &file, &parts).await;
        if !matches!(saved, Ok(true)) {
            forget(&*store, &final_key).await;
            self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await?;
            saved?;
            // Lệnh hoàn tất khác commit trước, hay phần bị gửi lại giữa chừng.
            return match self.finished(tenant, principal, id).await? {
                Some(file) => Ok(Completed::Existing(file)),
                None => Err(session_changed(id)),
            };
        }
        self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await?;
        for part in parts {
            forget(&*store, &part_key(id, part)).await;
        }
        tracing::info!(session_id = %id, file_id = %file_id, size, "upload session completed");
        metrics::counter!("files_uploaded_total").increment(1);
        Ok(Completed::Created(file))
    }

    /// Một transaction khoá dòng phiên `session_id`: còn `pending` và danh sách phần đúng là `parts` thì tạo bản
    /// ghi `file` (+ event), đánh dấu phiên xong, xoá dòng phần. `false`: phiên đã đổi (xong, huỷ, hay phần bị gửi
    /// lại giữa chừng).
    async fn save_session_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        session_id: Uuid,
        file: &FileRow,
        parts: &[Uuid],
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(session_id))
            .one()
            .await?;
        let mut current: Vec<Uuid> = transaction
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(session_id))
            .select((PartRow::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        current.sort_unstable();
        let mut expected = parts.to_vec();
        expected.sort_unstable();
        if !locked.is_some_and(|session| session.status == SESSION_PENDING) || current != expected {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.insert(file.clone()).exec().await?;
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_COMPLETED.to_owned())
            .set(SessionRow::FILE_ID, Some(file.id))
            .set(SessionRow::COMPLETED_AT, Some(now()))
            .filter(SessionRow::ID.eq(session_id))
            .exec()
            .await?;
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(session_id)).exec().await?;
        let event = events::FileUploaded(Change::created(details(file)));
        let actor = Actor::from(principal);
        let subject = events::file_subject(file.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// File của phiên `id` nếu phiên đã xong (lệnh hoàn tất khác vừa thắng).
    async fn finished(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<crate::service::FileRecord>, Error> {
        let session = tenant
            .db()
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        match session.and_then(|session| session.file_id) {
            Some(file_id) => self.existing(tenant, principal, file_id).await.map(Some),
            None => Ok(None),
        }
    }

    /// Huỷ phiên `id`: xoá phiên và mọi phần đã nhận.
    pub(crate) async fn cancel_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let session = self.visible_session(tenant, principal, id).await?;
        if session.status == SESSION_COMPLETED {
            return Err(session_completed(id));
        }
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        match locked {
            None => {
                transaction.rollback().await?;
                return Err(session_not_found(id));
            }
            Some(locked) if locked.status == SESSION_COMPLETED => {
                transaction.rollback().await?;
                return Err(session_completed(id));
            }
            Some(_) => {}
        }
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(id)).exec().await?;
        transaction.delete::<SessionRow>().filter(SessionRow::ID.eq(id)).exec().await?;
        transaction.commit().await?;
        remove_parts(&self.store(tenant), id).await?;
        tracing::info!(session_id = %id, "upload session cancelled");
        Ok(())
    }

    /// Phiên `id` người gọi được thấy: của mình (`files.upload`) hay của mọi người (`files.manage`). Không được
    /// thấy thì báo "không có" — không để lộ phiên của người khác có tồn tại.
    async fn visible_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SessionRow, Error> {
        principal.require_any(&[&FILES_UPLOAD, &FILES_MANAGE])?;
        let session = tenant
            .db()
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        session
            .filter(|session| {
                principal.has(&FILES_MANAGE)
                    || (session.owner_id == principal.user_id() && principal.has(&FILES_UPLOAD))
            })
            .ok_or_else(|| session_not_found(id))
    }

    /// Như [`visible_session`](Self::visible_session), và phiên còn nhận phần (chưa xong, chưa hết hạn).
    async fn open_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SessionRow, Error> {
        still_open(Some(self.visible_session(tenant, principal, id).await?), id)
    }

    /// Dọn phiên `pending` quá hạn trên database của `sweep` (mọi khách): xoá dòng phiên, dòng phần, rồi nội dung
    /// phần; xoá dòng của phiên đã xong cũ. Chạy lại được. Trả số phiên bỏ dở đã dọn.
    pub(crate) async fn purge_sessions(
        &self,
        databases: &DatabaseRegistry,
        sweep: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let mut removed = 0;
        // tenant-scope: job dọn quét phiên quá hạn của mọi khách trên database này.
        let expired: Vec<(TenantKey, Uuid)> = sweep
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::STATUS.eq(SESSION_PENDING.to_owned()))
            .filter(SessionRow::EXPIRES_AT.lt(now))
            .order_asc(SessionRow::EXPIRES_AT)
            .select((SessionRow::TENANT_ID, SessionRow::ID))
            .limit(PURGE_BATCH)
            .all()
            .await?;
        for (tenant_id, id) in expired {
            let Ok(tenant) = databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await
            else {
                // Khách không còn trong sổ: để nguyên, không đoán.
                continue;
            };
            let transaction = tenant.db().begin_write().await?;
            // Khoá rồi kiểm lại: một phần vừa tới có thể đã gia hạn phiên.
            let locked = transaction
                .find::<SessionRow>()
                .for_update()
                .filter(SessionRow::ID.eq(id))
                .one()
                .await?;
            if !locked.is_some_and(|session| {
                session.status == SESSION_PENDING && session.expires_at < now
            }) {
                transaction.rollback().await?;
                continue;
            }
            transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(id)).exec().await?;
            transaction.delete::<SessionRow>().filter(SessionRow::ID.eq(id)).exec().await?;
            transaction.commit().await?;
            remove_parts(&self.store(&tenant), id).await?;
            removed += 1;
        }
        let transaction = sweep.begin_write().await?;
        transaction
            .delete::<SessionRow>()
            .filter(SessionRow::STATUS.eq(SESSION_COMPLETED.to_owned()))
            .filter(SessionRow::EXPIRES_AT.lt(now - KEEP_COMPLETED))
            .exec()
            .await?;
        transaction.commit().await?;
        if removed > 0 {
            tracing::info!(sessions = removed, "abandoned upload sessions removed");
        }
        Ok(removed)
    }
}

/// `session` còn nhận phần: có, chưa xong, chưa hết hạn.
fn still_open(session: Option<SessionRow>, id: Uuid) -> Result<SessionRow, Error> {
    let session = session.ok_or_else(|| session_not_found(id))?;
    if session.status == SESSION_COMPLETED {
        return Err(session_completed(id));
    }
    if Timestamp::now() > session.expires_at {
        return Err(session_expired(id));
    }
    Ok(session)
}

/// Nội dung các phần `parts` (đã theo số thứ tự) nối thành một luồng; mở từng phần khi tới lượt.
fn join_parts(store: Arc<TenantStorage>, session: Uuid, parts: &[PartRow]) -> ByteStream {
    let keys: Vec<String> = parts.iter().map(|part| part_key(session, part.id)).collect();
    futures_util::stream::iter(keys)
        .then(move |key| {
            let store = store.clone();
            async move {
                match store.get(&key).await? {
                    Some(stored) => Ok(stored.content),
                    None => Err(Error::internal(format!("upload part `{key}` is missing"))),
                }
            }
        })
        .try_flatten()
        .boxed()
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

/// Xoá nội dung mọi phần của phiên `session` (cả phần không còn dòng nào trỏ tới).
async fn remove_parts(store: &TenantStorage, session: Uuid) -> Result<(), Error> {
    for key in store.keys_with_prefix(&parts_prefix(session)).await? {
        store.delete(&key).await?;
    }
    Ok(())
}

pub(crate) struct PurgeSessions {
    pub service: Arc<FileService>,
    pub databases: DatabaseRegistry,
}

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeSessions {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.service
            .purge_sessions(
                &self.databases,
                job.all_tenants("abandoned upload sessions of every tenant"),
                Timestamp::now(),
            )
            .await
            .map(drop)
    }
}

fn sha256_invalid() -> FieldError {
    FieldError::new("sha256", "invalid", "must be the SHA-256 of the content, as 64 hex digits")
}

pub(crate) fn session_not_found(id: Uuid) -> Error {
    Error::not_found(
        "files.upload_session_not_found",
        "There is no upload session `{id}` of yours.",
    )
    .with_param("id", id)
}

fn session_expired(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_session_expired",
        "Upload session `{id}` has expired. Start a new one with `POST /api/v1/files/upload-sessions`.",
    )
    .with_param("id", id)
}

fn session_completed(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_session_completed",
        "Upload session `{id}` is already completed: it takes no more parts and cannot be cancelled. \
         Delete its file instead.",
    )
    .with_param("id", id)
}

fn session_incomplete(id: Uuid, missing: u64, first: u64) -> Error {
    Error::conflict(
        "files.upload_session_incomplete",
        "Upload session `{id}` is missing {missing} part(s), starting with part {first}. Send them, \
         then complete again.",
    )
    .with_param("id", id)
    .with_param("missing", missing)
    .with_param("first", first)
}

fn session_changed(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_session_changed",
        "A part of upload session `{id}` was sent again while it was being completed. Complete again.",
    )
    .with_param("id", id)
}

fn session_mismatch(declared: &str, actual: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "files.upload_session_mismatch",
        "The parts put together have SHA-256 {actual}, not the {declared} declared when the session \
         started. Send the right parts again (each replaces the one with its number), or cancel the \
         session.",
    )
    .with_param("declared", declared)
    .with_param("actual", actual)
}

fn part_mismatch(number: u64, detail: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "files.part_mismatch",
        "Part {number} does not match: {detail}. It was not kept; send it again.",
    )
    .with_param("number", number)
    .with_param("detail", detail)
}

#[cfg(test)]
mod tests;
