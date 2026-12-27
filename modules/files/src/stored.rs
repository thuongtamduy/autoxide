//! File module tự lưu từ byte nó có sẵn (`api::RecordFiles::store`): hoá đơn PDF vừa dựng, ảnh lấy về từ đối tác, bản xuất.
//!
//! - Không phải lượt tải lên: không dòng `files_uploads`, không người dùng nào phải gửi nội dung. Còn lại đi đúng đường của
//!   lượt tải lên: cùng luật tên, cùng trần cỡ và loại nội dung của máy chủ và của khách (`limits_for`), loại thật đọc từ nội
//!   dung (`sniff.rs`), cùng hạn mức dung lượng, cùng hàng quét virus và ảnh thu nhỏ, cùng nơi lưu theo khách, cùng event.
//! - File luôn thuộc MỘT bản ghi của module, gắn trong cùng transaction với dòng file: bản ghi quyết ai xem được, đi đâu khi
//!   tách / gộp khách (nên file không cần đơn vị tổ chức riêng), và lúc nào nó hết việc — không bao giờ có file không ai dọn.
//!   Người tải lên (`NewFile::uploaded_by`) là tuỳ chọn; không có thì file không chủ như file của tài khoản đã xoá.
//! - `key` của module trên bản ghi (`files_attachments.stored_key`) chống lưu hai lần: gọi lại (job thử lại, hai máy chủ) trả
//!   file đã lưu. Khoá theo tên (`lock_key`) xếp hàng hai lần gọi trên cùng bản ghi và khoá.
//! - Thứ tự ghi như tải lên: nội dung trước, dòng sau. Chết giữa chừng để lại nội dung không dòng, job dọn mồ côi xoá.
//! - Hạn tự xoá (`expires_at`): job dọn mỗi giờ xoá hẳn dòng, nội dung, liên kết, kể cả khi file đang nằm trong thùng rác —
//!   trừ khi một bản ghi phải giữ nó (`keep.rs`).

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::module::Later;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::Storage as _;
use autoxide_kernel::unstable::tenancy::ensure_serving;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::api::{FileInfo, ModuleFiles, NewFile, RecordFiles, RecordKey};
use crate::entity::{AttachmentRow, FileRow, NO_OWNER, storage_key};
use crate::events;
use crate::service::{FileService, STORAGE_LIMIT, check_name, details, info, storage_reference};
use crate::sniff::Sniffer;

/// Số dòng đọc mỗi lượt khi dọn file quá hạn.
const SWEEP_BATCH: u64 = 100;
/// Độ dài tối đa của khoá module đặt cho file, theo byte (cột `varchar(100)`).
const KEY_MAX: usize = 100;

impl RecordFiles {
    /// Stores `file`, made of bytes the module already has, on `record`: an invoice it printed, a picture it fetched from a
    /// partner. Nobody uploads anything; otherwise it is a file like any other, under the same rules as an upload: the size
    /// and type limits of the server and of the tenant, the real type read from the content, the storage quota, the virus
    /// scan (not downloadable until cleared, when a scanner is set up), thumbnails, and the event `files.file_uploaded`.
    ///
    /// **It belongs to the record**, attached from the start: read it with
    /// [`Attachments::list`](crate::api::Attachments::list) and [`open`](crate::api::Attachments::open). So there is no
    /// organization unit to give: the record has one, the module checks access to it, and the file goes where the record goes
    /// when tenants are split or merged. It is not in anyone's own files unless [`NewFile::uploaded_by`] says so. Withdraw or
    /// delete the record and the file goes to the trash; [`NewFile::delete_after`] deletes it at a date.
    ///
    /// **Calling again is safe**: with the same `key` on the same record it answers with the file stored first, whatever the
    /// new content is, for as long as that file stays attached to the record. So call it from a job and let the job retry. Past
    /// its [`delete_after`](NewFile::delete_after) date the file no longer counts, and the new one is stored. A file someone
    /// moved to the trash still counts ([`open`](crate::api::Attachments::open) then answers `files.file_not_found`): use another
    /// key to store it anew. Detached, then attached again, it is no longer known by its key.
    ///
    /// The file of a record whose id is a user's own id (`hr.employee:<user id>`) is personal data and goes with the account:
    /// once that account of the tenant is deleted it is deleted for good, content included, without waiting in the trash, whatever
    /// [`keep`](Self::keep) says on that record. It stays only while another record holds it: put what the law makes you
    /// keep about a person on a record with its own id. A file stored as someone else's
    /// ([`uploaded_by`](NewFile::uploaded_by)) stays that person's. Read the record again after storing, as after
    /// [`attach`](crate::api::Attachments::attach): deleted meanwhile, `withdraw`.
    ///
    /// Writes to the storage and commits a transaction of its own: never call it inside a write transaction of the module.
    /// Refused content: a validation error, `files.type_not_allowed` or `files.type_mismatch`; an uploader without an account:
    /// `files.uploader_unknown`; storage full:
    /// `limit_exceeded`. When the `files` module is turned off: `503 files.not_running`. While the tenant is being split, merged
    /// or moved: `503 tenant_maintenance`; try again. Only work that is not a request or a job of the tenant can meet this, and
    /// it must open the tenant right before calling: a [`TenantContext`] kept from before the split does not know of it.
    ///
    /// ```no_run
    /// # use autoxide_files::api::{NewFile, RecordFiles, RecordKey};
    /// # use autoxide_kernel::{error::Error, event::Actor, tenancy::TenantContext};
    /// # async fn example(files: &RecordFiles, tenant: &TenantContext, id: uuid::Uuid, pdf: Vec<u8>) -> Result<(), Error> {
    /// let invoice = RecordKey::new("shop.invoice", id)?;
    /// let file = NewFile::new("pdf", "invoice.pdf", "application/pdf", pdf);
    /// let stored = files.store(tenant, Actor::system(), &invoice, file).await?;
    /// // Accounting needs it: nobody deletes it until the module says so.
    /// files.keep(tenant, Actor::system(), &invoice, autoxide_files::api::Which::Only(&[stored.id])).await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn store(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        file: NewFile,
    ) -> Result<FileInfo, Error> {
        self.running(tenant, record).await?.module_files.store(tenant, actor, record, file).await
    }
}

#[autoxide_kernel::async_trait]
impl ModuleFiles for FileService {
    async fn store(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        new: NewFile,
    ) -> Result<FileInfo, Error> {
        check_key(&new.key)?;
        loop {
            // Đã lưu từ lần gọi trước (đường thường của job thử lại): không ghi gì xuống nơi lưu.
            if let Some(file) = self.stored_before(tenant, record, &new.key).await? {
                return Ok(info(&file));
            }
            // `None`: lần gọi khác lưu trước. Hỏi lại từ đầu, vì file đó có thể đã quá hạn trong lúc ta ghi nội dung.
            if let Some(file) = self.store_new(tenant, actor, record, &new).await? {
                return Ok(info(&file));
            }
        }
    }
}

impl FileService {
    /// Lưu `new` thành file mới; `None`: lần gọi khác đã lưu file mang khoá này trước, không gì của lần này còn lại.
    async fn store_new(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        new: &NewFile,
    ) -> Result<Option<FileRow>, Error> {
        let (file, content) = self.checked(tenant, new.clone()).await?;
        self.require_uploader(tenant, new.uploaded_by).await?;
        let reference = storage_reference(file.id);
        self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, file.size, &reference).await?;
        let key = storage_key(file.id);
        let stream: ByteStream = Box::pin(futures_util::stream::iter([Ok(content)]));
        let saved = match self.store(tenant).put(&key, stream).await {
            Ok(_) => self.save_stored(tenant, actor, record, new, &file).await,
            Err(error) => Err(error),
        };
        match saved {
            Ok(true) => {}
            // Lần gọi khác đã lưu trước, hay hỏng: bỏ nội dung vừa ghi, trả chỗ.
            other => {
                self.forget_stored(tenant, file.id).await;
                return other.map(|_| None);
            }
        }
        if let Err(error) = self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await
        {
            // Chỗ giữ tự hết hạn; bộ đếm đối soát cộng dòng file nên số dùng được sửa lại.
            tracing::warn!(file_id = %file.id, error = %error, "cannot confirm the storage used by a stored file");
        }
        tracing::info!(file_id = %file.id, record = %record, size = file.size, "file stored by a module");
        metrics::counter!("files_stored_total").increment(1);
        Ok(Some(file))
    }

    /// File đã lưu với khoá `key` trên `record`. File quá hạn mà job dọn chưa xoá thì xoá luôn rồi tìm tiếp (hai file cùng khoá sau
    /// một lượt gộp thì xoá cả hai): trả nó thì module tưởng đã lưu file mới, và lượt dọn kế xoá nó. Còn bản ghi phải giữ thì nó
    /// vẫn là file của khoá này.
    async fn stored_before(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        key: &str,
    ) -> Result<Option<FileRow>, Error> {
        let row = async |id: Uuid| {
            let read = tenant.db().read_latest();
            read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await
        };
        // Mỗi vòng một file biến mất, nên vòng lặp dừng; liên kết không có dòng file mà lần sau vẫn thế là dữ liệu hỏng.
        let mut missing = None;
        loop {
            let read = tenant.db().read_latest();
            // Bản ghi dùng chung hai khách, mỗi khách lưu một file cùng khoá, rồi gộp: có hai. Luôn trả một, file cũ hơn.
            let links = read.find::<AttachmentRow>().filter(stored_as(record, key));
            let Some(link) = links.order_asc(AttachmentRow::FILE_ID).one().await? else {
                return Ok(None);
            };
            // Liên kết còn mà dòng file vừa mất: lượt khác xoá giữa hai câu đọc, tìm lại.
            let Some(file) = row(link.file_id).await? else {
                if missing.replace(link.file_id) == Some(link.file_id) {
                    return Err(Error::internal("a stored file has a link but no row"));
                }
                continue;
            };
            let now = Timestamp::now();
            if file.expires_at.is_none_or(|at| at > now) {
                return Ok(Some(file));
            }
            // `false`: bản ghi phải giữ nó, hay lượt dọn / lần gọi khác vừa xoá mất. Chỉ dòng còn đó mới là file để trả.
            if !self.expire(tenant, file.id, now).await?
                && let Some(kept) = row(file.id).await?
            {
                return Ok(Some(kept));
            }
        }
    }

    /// Người tải lên mà module nêu phải là tài khoản thuộc khách này (có ở đây, hay đang có quyền vào từ khách khác). `files` nêu chủ
    /// file cho lượt quét người đã mất tài khoản: một ID gõ sai sẽ bị coi là tài khoản đã xoá, và MỌI module xoá thứ mang ID đó.
    async fn require_uploader(
        &self,
        tenant: &TenantContext,
        user: Option<Uuid>,
    ) -> Result<(), Error> {
        let Some(user) = user else { return Ok(()) };
        let accounts = self.accounts.as_ref().map(Later::get).transpose()?.flatten();
        let Some(accounts) = accounts else { return Ok(()) };
        if accounts.belongs(tenant, user).await? {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Validation,
            "files.uploader_unknown",
            "User `{user}` has no account that belongs to this tenant, so the file cannot be stored as theirs. Store it without \
             an uploader.",
        )
        .with_param("user", user))
    }

    /// Dòng file mới và nội dung của `new`, sau khi kiểm như một lượt tải lên; mọi lỗi của các trường báo một lần.
    async fn checked(
        &self,
        tenant: &TenantContext,
        new: NewFile,
    ) -> Result<(FileRow, bytes::Bytes), Error> {
        let mut problems: Vec<FieldError> = Vec::new();
        let name = check_name(&new.name)
            .map_err(|error| problems.extend(error.fields().iter().cloned()))
            .unwrap_or_default();
        let limits = self.limits_for(tenant).await?;
        let declared = Self::declared_type(&limits, &new.content_type, &mut problems);
        let size = new.content.len() as u64;
        if !(1..=limits.max_bytes).contains(&size) {
            problems.push(
                FieldError::new("size", "out_of_range", "must be 1 to {max} bytes")
                    .with_param("max", limits.max_bytes),
            );
        }
        let now = Timestamp::now();
        problems.extend(past_date(new.expires_at, now));
        let Some(declared) = declared.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let mut sniffer = Sniffer::new();
        sniffer.feed(&new.content);
        let content_type =
            sniffer.judge(&declared, &limits).map_err(crate::uploads::type_refused)?;
        let file = FileRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: new.uploaded_by.unwrap_or(NO_OWNER),
            search_text: autoxide_kernel::search::word_key(&name),
            name,
            content_type,
            size: crate::uploads::as_i64(size)?,
            sha256: crate::uploads::hex(&Sha256::digest(&new.content)),
            created_at: now,
            updated_at: now,
            scan_status: self.initial_scan_status(),
            scan_threat: None,
            scanned_at: None,
            scan_id: self.initial_scan_id(),
            deleted_at: None,
            deleted_by: None,
            published_at: None,
            withheld_at: None,
            copied_from: None,
            width: None,
            height: None,
            expires_at: new.expires_at,
        };
        Ok((file, new.content))
    }

    /// Một transaction: dòng file, liên kết với `record`, hàng quét, event. `false`: lần gọi khác đã lưu file mang khoá này
    /// trước, không ghi gì.
    async fn save_stored(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        new: &NewFile,
        file: &FileRow,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction.lock_key(&format!("files.stored:{record}:{}", new.key)).await?;
        if transaction.find::<AttachmentRow>().filter(stored_as(record, &new.key)).exists().await? {
            transaction.rollback().await?;
            return Ok(false);
        }
        // Ghi nội dung lâu hơn hạn: lưu bây giờ thì lượt dọn kế xoá ngay, mà module tưởng đã có file.
        if let Some(problem) = past_date(file.expires_at, Timestamp::now()) {
            transaction.rollback().await?;
            return Err(Error::validation(vec![problem]));
        }
        transaction.insert(file.clone()).exec().await?;
        let link = AttachmentRow {
            tenant_id: TenantKey::new(tenant.id()),
            record: record.as_str().to_owned(),
            file_id: file.id,
            created_at: file.created_at,
            hidden: None,
            kept: None,
            borrowed: None,
            lent_elsewhere: None,
            stored_key: Some(new.key.clone()),
        };
        transaction.insert(link).exec().await?;
        self.queue_scan(&transaction, tenant, file).await?;
        if crate::scan::ensure_downloadable(file).is_ok() {
            self.queue_variants(&transaction, tenant, file).await?;
        }
        let subject = || events::file_subject(file.id);
        let uploaded = events::FileUploaded(Change::created(details(file)));
        self.outbox.record(&transaction, tenant, actor, subject(), &uploaded).await?;
        let attached = events::FileAttached(crate::attachments::snapshot(record.as_str(), file.id));
        self.outbox.record(&transaction, tenant, actor, subject(), &attached).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Bỏ nội dung đã ghi của một file không có dòng, trả chỗ trong hạn mức. Chỉ khi chắc chắn không có dòng: lỗi ở lệnh
    /// commit có thể là mất câu trả lời của một commit đã xong.
    async fn forget_stored(&self, tenant: &TenantContext, id: Uuid) {
        let latest = tenant.db().read_latest();
        let saved = latest.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await;
        if !matches!(saved, Ok(None)) {
            return;
        }
        if let Err(error) = self.store(tenant).delete(&storage_key(id)).await {
            tracing::warn!(file_id = %id, error = %error, "unsaved file content remains");
        }
        self.release_hold(tenant, id).await;
    }

    /// Xoá hẳn file quá hạn tự xoá trên database của `sweep` (mọi khách), từng lô theo ID tới hết. Một file lỗi không chặn
    /// file khác; lượt sau thử lại. Trả số file đã xoá.
    pub(crate) async fn sweep_expired(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let read = sweep.read_latest();
        let (mut removed, mut after) = (0, None::<Uuid>);
        loop {
            let mut page =
                read.find::<FileRow>().with_deleted().filter(FileRow::EXPIRES_AT.lte(Some(now)));
            if let Some(after) = after {
                page = page.filter(FileRow::ID.gt(after));
            }
            // tenant-scope: job dọn quét file quá hạn tự xoá của mọi khách trên database này.
            let due: Vec<(TenantKey, Uuid)> = page
                .order_asc(FileRow::ID)
                .select((FileRow::TENANT_ID, FileRow::ID))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            let full = due.len() as u64 == SWEEP_BATCH;
            for (tenant, id) in due {
                after = Some(id);
                let tenant = TenantId::from_uuid(tenant.as_uuid());
                let opened = tenants.open_other_tenant(tenant, &crate::SWEEP_UPLOADS_REASON).await;
                // Khách không còn trong sổ, chưa mở được database của nó, hay đang tách, gộp, dời (xoá lúc đó làm số dòng hai bên
                // lệch nhau): để lần sau.
                let Ok(tenant) = opened else { continue };
                if ensure_serving(&tenant).is_err_and(|error| error.kind().status() >= 500) {
                    continue;
                }
                match self.expire(&tenant, id, now).await {
                    Ok(true) => removed += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(file_id = %id, error = %error, "cannot delete a file past its date");
                    }
                }
            }
            if !full {
                return Ok(removed);
            }
        }
    }

    /// Xoá hẳn file `id` nếu nó vẫn quá hạn và không bản ghi nào phải giữ nó.
    async fn expire(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        now: Timestamp,
    ) -> Result<bool, Error> {
        // File quá hạn mà một bản ghi còn giữ được lượt dọn gặp lại mỗi giờ: thấy dấu giữ thì thôi, không mở transaction ghi.
        // Chưa thấy thì kiểm lại dưới khoá.
        let read = tenant.db().read_latest();
        let kept = read.find::<AttachmentRow>().filter(AttachmentRow::FILE_ID.eq(id));
        if kept.filter(AttachmentRow::KEPT.eq(Some(true))).exists().await? {
            return Ok(false);
        }
        let transaction = tenant.db().begin_write().await?;
        let due = FileRow::EXPIRES_AT.lte(Some(now));
        let locked = transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.eq(id))
            .filter(due)
            .for_update()
            .one()
            .await?;
        let Some(file) = locked else {
            transaction.rollback().await?;
            return Ok(false);
        };
        if !crate::keep::kept_among(&transaction, &[id]).await?.is_empty() {
            transaction.rollback().await?;
            return Ok(false);
        }
        let variants = self.delete_row(&transaction, tenant, &file).await?;
        transaction.commit().await?;
        self.forget_variants(tenant, &variants).await;
        self.forget_content(tenant, &file).await?;
        Ok(true)
    }

    async fn delete_row(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: &FileRow,
    ) -> Result<Vec<crate::entity::VariantRow>, Error> {
        // `delete` xoá cả dòng còn sống lẫn trong thùng rác.
        transaction.delete::<FileRow>().filter(FileRow::ID.eq(file.id)).exec().await?;
        let variants = crate::variants::drop_dependents(transaction, &[file.id]).await?;
        crate::attachments::drop_links(transaction, &[file.id]).await?;
        self.record_purged(transaction, tenant, Actor::system(), file).await?;
        Ok(variants)
    }

    /// Event của file vừa xoá hẳn — trừ file về một người đã xoá tài khoản ([`is_erased`]).
    pub(crate) async fn record_purged(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        file: &FileRow,
    ) -> Result<(), Error> {
        if is_erased(file) {
            return Ok(());
        }
        let event = events::FilePurged(Change::deleted(details(file)));
        self.outbox
            .record(transaction, tenant, actor, events::file_subject(file.id), &event)
            .await?;
        Ok(())
    }
}

/// Hạn tự xoá của file về một người đã xoá tài khoản: từ lâu rồi, nên lượt dọn mỗi giờ xoá nốt nếu lượt xoá tài khoản hỏng giữa
/// chừng. Module không đặt được hạn đã qua, nên không file nào khác mang giá trị này.
pub(crate) fn erased_with_account() -> Timestamp {
    Timestamp::from_unix_seconds(0).unwrap_or(Timestamp::MIN)
}

/// File đang chờ xoá hẳn theo một người đã xoá tài khoản (`privacy.rs`; lượt xoá hỏng giữa chừng thì nó nằm lại một lúc): không event nào nêu
/// nó nữa, vì tên file là dữ liệu của người đó.
pub(crate) fn is_erased(file: &FileRow) -> bool {
    file.expires_at == Some(erased_with_account())
}

/// Lỗi của hạn tự xoá đã qua.
fn past_date(at: Option<Timestamp>, now: Timestamp) -> Option<FieldError> {
    at.filter(|at| *at <= now)
        .map(|_| FieldError::new("delete_after", "invalid", "must be in the future"))
}

fn stored_as(record: &RecordKey, key: &str) -> Cond<AttachmentRow> {
    Cond::all()
        .with(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        .with(AttachmentRow::STORED_KEY.eq(Some(key.to_owned())))
}

fn check_key(key: &str) -> Result<(), Error> {
    let valid =
        (1..=KEY_MAX).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_graphic());
    if valid {
        return Ok(());
    }
    Err(Error::validation(vec![
        FieldError::new("key", "invalid", "must be 1 to {max} visible ASCII characters")
            .with_param("max", KEY_MAX),
    ]))
}

#[cfg(test)]
#[path = "stored_tests.rs"]
mod tests;
