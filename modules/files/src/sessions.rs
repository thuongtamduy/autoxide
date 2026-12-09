//! Upload chia phần nối lại được (upload session): file lớn gửi thành nhiều phần, rớt mạng thì hỏi server đã
//! nhận tới đâu rồi gửi tiếp — chạy y hệt khi file lưu trên ổ đĩa hay trên S3.
//!
//! Cách làm theo mô hình "upload session" quen thuộc (S3 multipart, Box chunked upload): phần có số thứ tự và cỡ cố
//! định, gửi theo thứ tự nào cũng được (song song được), mỗi phần kèm SHA-256 của nó, gửi lại một phần thì thay
//! phần cũ. Không dùng tus 1.0: tus nối theo offset (không gửi song song được), trả lời bằng header không theo
//! envelope / `Problem` chung, và không có bước hoàn tất riêng để kiểm hạn mức.
//!
//! - **Bắt đầu**: kiểm tên, loại, cỡ, cỡ phần, SHA-256 cả file nếu khai (mọi lỗi báo một lần); GIỮ CHỖ hạn mức
//!   dung lượng theo cỡ khai (mã `files.file:<id phiên>`: file sẽ thành mang đúng ID của phiên) — phần đang tải dở
//!   cũng chiếm chỗ, không ai mở vô số phiên để chiếm nơi lưu ngoài hạn mức; ghi dòng phiên.
//! - **Gửi phần**: ghi nội dung vào khoá RIÊNG của lần gửi (`files-parts/<phiên>/<id phần>`), vừa ghi vừa đo cỡ và
//!   băm; sai cỡ hay sai SHA-256 thì xoá và báo. Đạt thì một transaction khoá dòng phiên, thay dòng phần cùng số
//!   (nếu có), gia hạn phiên (không quá [`LIFETIME_FACTOR`] lần hạn kể từ lúc tạo); xong mới xoá nội dung của phần
//!   cũ. Hai lần gửi cùng một phần chồng nhau: khoá dòng phiên xếp chúng nối tiếp, lần sau thay lần trước.
//! - **Hoàn tất** (`complete.rs`): request chỉ kiểm đủ phần, đổi phiên sang `completing` và đẩy job hoàn tất
//!   trong cùng transaction (trả 202) — nối hàng GiB không vừa thời gian của một request. Job nối phần vào chỗ
//!   cuối `files/<id phiên>`, tạo bản ghi + event, xác nhận chỗ đã giữ, đẩy job xoá nội dung phần theo lô.
//! - **Huỷ**: xoá dòng phiên và phần, trả chỗ đã giữ, đẩy job xoá nội dung phần (`cleanup.rs`).
//! - **Dọn** (`cleanup.rs`): job mỗi giờ dọn phiên `pending` quá hạn như huỷ; dòng của phiên đã kết thúc xoá sau
//!   một tuần; nội dung phần không còn phiên sống nào (sót do lỗi giữa chừng) do job dọn mồ côi hằng ngày xoá.
//!
//! Theo khách: dòng ở database của khách, handle `tenant.db()` tự lọc `tenant_id`; nội dung ở nơi lưu của khách
//! (`TenantStorage`, khoá có tiền tố khách).

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, count, sum};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _, TenantStorage};
use autoxide_kernel::unstable::upload::{hex, parse_sha256};
use futures_util::StreamExt as _;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::entity::{
    PartRow, SESSION_COMPLETED, SESSION_COMPLETING, SESSION_FAILED, SESSION_PENDING, SessionRow,
    part_key,
};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::{FileService, STORAGE_LIMIT, check_name, now, storage_reference};
use crate::uploads::forget;

mod cleanup;
mod complete;
pub(crate) mod http;
pub(crate) mod tools;

pub(crate) use cleanup::{
    PURGE_SESSIONS, PurgeSessions, REMOVE_PARTS, RemoveParts, erase_user_sessions, export_sessions,
};
pub(crate) use complete::{COMPLETE_SESSION, CompleteSession};
/// Số phần tối đa của một phiên (như S3 multipart).
pub(crate) const MAX_PARTS: u64 = 10_000;
/// Cỡ phần khi client không chọn (nhỏ hơn cỡ phần lớn nhất của cấu hình thì lấy cỡ đó).
const DEFAULT_PART_SIZE: u64 = 8 * 1024 * 1024;
/// Phiên sống tối đa chừng này lần hạn chờ phần (`AUTOXIDE_FILES_SESSION_HOURS`) kể từ lúc tạo, dù phần vẫn tới:
/// chỗ giữ trong hạn mức không bị gia hạn mãi bằng cách gửi lại một phần.
pub(crate) const LIFETIME_FACTOR: i64 = 7;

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

/// Hạn mới của phiên tạo lúc `created_at` khi nhận một phần lúc `now`: thêm một hạn chờ, không quá
/// [`LIFETIME_FACTOR`] lần hạn kể từ lúc tạo.
fn deadline(created_at: Timestamp, now: Timestamp, ttl: Duration) -> Timestamp {
    let cap = created_at + ttl.checked_mul(LIFETIME_FACTOR).unwrap_or(ttl);
    (now + ttl).min(cap)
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
        // Hạn mức dung lượng: giữ chỗ theo cỡ khai suốt phiên (phần tải dở cũng chiếm nơi lưu), dưới mã của file sẽ
        // thành — xác nhận khi hoàn tất, trả khi huỷ, dọn hay hỏng. Bộ đếm đối soát (`StorageCounter`) cũng cộng phiên
        // chưa xong, nên chỗ giữ sót (máy chủ chết giữa chừng) được sửa lại. Chỗ giữ có thể hết hạn theo luật riêng
        // của bên cung cấp gói trước khi một phiên dài xong: khi đó `confirm` lúc hoàn tất chỉ ghi log (file vẫn được
        // tạo), và con số dùng thật vẫn đúng nhờ đối soát — không dựa vào chỗ giữ còn sống.
        let reference = storage_reference(id);
        let amount = as_i64(input.size)?;
        self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await?;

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
            error: None,
            mismatches: 0,
            created_at,
            expires_at: deadline(created_at, created_at, self.sessions.ttl),
            completed_at: None,
        };
        let inserted = async {
            let transaction = tenant.db().begin_write().await?;
            transaction.insert(session.clone()).exec().await?;
            transaction.commit().await
        };
        if let Err(error) = inserted.await {
            self.release_hold(tenant, id).await;
            return Err(error);
        }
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
        // Phiên có thể vừa sang hoàn tất, bị huỷ hay hết hạn trong lúc ta ghi nội dung.
        let session = match still_open(locked, part.session_id) {
            Ok(session) => session,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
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
            .set(SessionRow::EXPIRES_AT, deadline(session.created_at, now(), self.sessions.ttl))
            .filter(SessionRow::ID.eq(part.session_id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(old.map(|old| old.id))
    }

    /// Huỷ phiên `id`: xoá phiên và dòng phần, trả chỗ đã giữ; nội dung phần do job xoá theo lô.
    pub(crate) async fn cancel_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        self.visible_session(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        let refused = match locked.as_ref().map(|session| session.status.as_str()) {
            None => Some(session_not_found(id)),
            Some(SESSION_COMPLETED) => Some(session_completed(id)),
            Some(SESSION_COMPLETING) => Some(session_completing(id)),
            Some(_) => None,
        };
        if let Some(error) = refused {
            transaction.rollback().await?;
            return Err(error);
        }
        let held = locked.is_some_and(|session| session.status == SESSION_PENDING);
        self.end_session(&transaction, tenant, id).await?;
        transaction.commit().await?;
        if held {
            self.release_hold(tenant, id).await;
        }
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
}

/// `session` còn nhận phần: có, đang `pending`, chưa hết hạn.
fn still_open(session: Option<SessionRow>, id: Uuid) -> Result<SessionRow, Error> {
    let session = session.ok_or_else(|| session_not_found(id))?;
    match session.status.as_str() {
        SESSION_COMPLETED => return Err(session_completed(id)),
        SESSION_COMPLETING => return Err(session_completing(id)),
        SESSION_FAILED => return Err(session_failed(id)),
        _ => {}
    }
    if Timestamp::now() > session.expires_at {
        return Err(session_expired(id));
    }
    Ok(session)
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

fn session_completing(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_session_completing",
        "Upload session `{id}` is being completed: it takes no more parts and cannot be cancelled. \
         Follow it with `GET /api/v1/files/upload-sessions/{id}`.",
    )
    .with_param("id", id)
}

fn session_failed(id: Uuid) -> Error {
    Error::conflict(
        "files.upload_session_failed",
        "Upload session `{id}` could not be completed because the storage kept failing; its parts were \
         removed. Start a new session.",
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
