//! File giữ làm chứng cứ cho một bản ghi của module khác (`api::RecordFiles::hold_evidence`…, bảng `files_evidence`).
//!
//! - Chứng cứ là một BẢN RIÊNG: dòng riêng, nội dung riêng (`files-evidence/<id>`), chép lúc module yêu cầu. File gốc sống
//!   và chết như mọi file: người tải lên xoá thì nó biến khỏi mọi danh sách, địa chỉ công khai, thùng rác theo đúng đường
//!   thường, không đường nào phải biết còn chứng cứ; chứng cứ không bao giờ mở lại file, không đổi trạng thái công khai và
//!   không tính là "bản ghi khác đang dùng" (`takedown.rs`). Đánh đổi: thêm một bản nội dung ở nơi lưu.
//! - Chỉ module chủ bản ghi đọc, bỏ giữ được (`RecordFiles` nêu tên module). Không route, không tool MCP.
//! - Lấy từ file đang gắn vào một bản ghi CỦA module: gắn thật thì module vốn đọc được nội dung (kể cả khi file vừa vào
//!   thùng rác); mượn thì chỉ khi chủ còn để công khai (`AttachmentRow::still_lent`) — nội dung của một ID không bao giờ
//!   đổi, nên giữ bản ai cũng tải được không lộ thêm gì.
//! - Tới `held_until` thì job dọn mỗi giờ xoá; đọc bị từ chối đúng từ lúc đó.
//! - Không giữ ID người tải lên. Xoá tài khoản: chứng cứ ở lại (lưu theo mục đích của module, module chịu căn cứ và hạn),
//!   trừ chứng cứ của bản ghi mang chính ID người đó — khoá sẽ giữ lại ID ([`erase_about`]).
//! - Hạn mức dung lượng: tính như mọi nội dung, nhưng hết hạn mức không làm hỏng việc giữ chứng cứ.
//! - Thứ tự ghi như tải lên: nội dung trước, dòng sau; xoá: dòng trước, nội dung sau. Dở giữa chừng để lại nội dung không
//!   dòng, job dọn mồ côi xoá.

use std::collections::HashSet;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Event};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
use uuid::Uuid;

use crate::api::{
    Evidence, EvidenceStore, FileInfo, Held, OpenedFile, RecordFiles, RecordKey, Which,
};
use crate::entity::{
    AttachmentRow, EvidenceRow, FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING,
};
use crate::events;
use crate::service::{FileService, STORAGE_LIMIT, file_not_found};
use crate::takedown::missing;

/// Số dòng đọc mỗi lượt khi dọn chứng cứ quá ngày.
const SWEEP_BATCH: u64 = 100;

impl RecordFiles {
    /// Holds a copy of `files` of `record` as evidence for `case` until `until`, or (`None`) until
    /// [`release_evidence`](Self::release_evidence). Both records belong to this module; they may be the same one.
    ///
    /// The copy is separate from the file: whoever deletes the file, it leaves every list and its public address as usual,
    /// and only this module still reads the copy ([`open_evidence`](Self::open_evidence)). Holding changes nothing about
    /// the file, public or not, and never brings it back.
    ///
    /// Hold **before** [`withdraw`](Self::withdraw): it finds the file through its link to `record`. A file in the trash is
    /// still found. One `record` only borrowed is held as long as its uploader has not ended its publication. Holding again
    /// for the same `case` only sets the new `until` (a later or an earlier one). [`Held::not_held`] names every file that
    /// was not held, for [`Which::All`] too.
    ///
    /// Not for a `case` whose id is the id of a user being deleted: `files` deletes such evidence with the account, but
    /// cannot stop evidence held after.
    ///
    /// Copies the content, which takes time for a large file: call it from a job, retried until it succeeds. An error means
    /// some file could not be copied; the others are held.
    ///
    /// Needs the `files` module running, like every call about evidence: `503 files.not_running` otherwise.
    pub async fn hold_evidence(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
        case: &RecordKey,
        until: Option<Timestamp>,
    ) -> Result<Held, Error> {
        let running = self.running(tenant, record).await?;
        self.ready(tenant, case, true).await?;
        if until.is_some_and(|until| until <= Timestamp::now()) {
            return Err(Error::validation(vec![FieldError::new(
                "until",
                "invalid",
                "must be in the future",
            )]));
        }
        running.evidence.hold(tenant, actor, (record, files), case, until).await
    }

    /// One page of the evidence held for `case`, by the time it was first held (`desc`: newest first).
    pub async fn evidence(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<Evidence>, Error> {
        self.running(tenant, case).await?.evidence.list(tenant, case, page).await
    }

    /// The content of file `file_id` as held for `case`, whatever became of the file. Not held for `case`, or its date has
    /// passed: `files.file_not_found`. Not cleared by the virus scanner: `files.scan_pending`, `files.infected` or
    /// `files.scan_failed`.
    ///
    /// The caller needs no permission on the file: **check first that they may read the evidence of `case`**.
    pub async fn open_evidence(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.running(tenant, case).await?.evidence.open(tenant, case, file_id).await
    }

    /// Deletes the evidence held for `case` of `files`, content included. The files themselves, if they still exist, are
    /// untouched. Not held: changes nothing.
    ///
    /// Nothing else does it before its date: neither [`withdraw`](Self::withdraw) nor the `Removed` event of `case`.
    pub async fn release_evidence(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        case: &RecordKey,
        files: Which<'_>,
    ) -> Result<(), Error> {
        self.running(tenant, case).await?.evidence.release(tenant, actor, case, files).await
    }

    /// `files` đang chạy và `record` là của module này. Chứng cứ và file module tự lưu cần nơi lưu, nên `files` tắt thì không
    /// làm được gì.
    pub(crate) async fn running(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
    ) -> Result<std::sync::Arc<crate::api::RunningFiles>, Error> {
        // Việc nền của cả máy chủ mở khách được cả khi khách đang tách, gộp, dời: ghi lúc đó thì dòng nằm lại chỗ sắp bị xoá mà
        // module vẫn nhận `Ok`. Khách đã gộp đi hay đã xoá cũng vậy. Khách tạm khoá thì ghi được, như mọi việc nền của nó. Request
        // và job của khách thì kernel đã chặn trước.
        if let Err(error) = autoxide_kernel::unstable::tenancy::ensure_serving(tenant)
            && error.kind() != ErrorKind::Forbidden
        {
            return Err(error);
        }
        let running = self.files.get()?;
        self.ready(tenant, record, true).await?;
        running.ok_or_else(|| {
            Error::unavailable(
                "files.not_running",
                "This needs the `files` module, which is not running on this server.",
            )
        })
    }
}

/// Một dòng mới đã chép nội dung, chưa ghi vào database.
fn copy_of(tenant: &TenantContext, file: &FileRow, case: &RecordKey) -> EvidenceRow {
    EvidenceRow {
        tenant_id: TenantKey::new(tenant.id()),
        id: Uuid::now_v7(),
        record: case.as_str().to_owned(),
        file_id: file.id,
        name: file.name.clone(),
        content_type: file.content_type.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
        scan_status: file.scan_status.clone(),
        file_created_at: file.created_at,
        created_at: Timestamp::now(),
        held_until: None,
    }
}

fn info(row: &EvidenceRow) -> FileInfo {
    FileInfo::new(
        row.file_id,
        row.name.clone(),
        row.content_type.clone(),
        u64::try_from(row.size).unwrap_or_default(),
        row.sha256.clone(),
        row.file_created_at,
    )
}

fn reference(id: Uuid) -> String {
    format!("files.evidence:{id}")
}

fn snapshot(row: &EvidenceRow) -> events::EvidenceSnapshot {
    events::EvidenceSnapshot {
        file_id: row.file_id,
        record: row.record.clone(),
        until: row.held_until,
    }
}

/// Chưa quá ngày giữ lúc `now`.
fn held_at(now: Timestamp) -> Cond<EvidenceRow> {
    Cond::any().with(EvidenceRow::HELD_UNTIL.is_null()).with(EvidenceRow::HELD_UNTIL.gt(Some(now)))
}

#[autoxide_kernel::async_trait]
impl EvidenceStore for FileService {
    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        (record, files): (&RecordKey, Which<'_>),
        case: &RecordKey,
        until: Option<Timestamp>,
    ) -> Result<Held, Error> {
        // Các file sẽ giữ, đọc bản mới nhất; không giữ transaction trong lúc chép (nơi lưu có thể ở xa).
        let read = tenant.db().read_latest();
        let links = read
            .find::<AttachmentRow>()
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
            .all()
            .await?;
        let links: Vec<AttachmentRow> =
            links.into_iter().filter(|link| files.includes(link.file_id)).collect();
        let rows = read
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(links.iter().map(|link| link.file_id)))
            .order_asc(FileRow::ID)
            .all()
            .await?;
        let already: Vec<(Uuid,)> = read
            .find::<EvidenceRow>()
            .filter(EvidenceRow::RECORD.eq(case.as_str().to_owned()))
            .select((EvidenceRow::FILE_ID,))
            .all()
            .await?;
        let already: HashSet<Uuid> = already.into_iter().map(|(id,)| id).collect();
        let mut held = Vec::new();
        // Một file hỏng (nơi lưu lỗi) không chặn file khác: giữ hết những gì giữ được rồi mới báo lỗi đầu tiên.
        let mut failure = None;
        for file in &rows {
            let link = links.iter().find(|link| link.file_id == file.id);
            if !link.is_some_and(|link| link.still_lent(file)) {
                continue;
            }
            let known = already.contains(&file.id);
            match self.hold_one(tenant, actor, file, case, known, until).await {
                Ok(true) => held.push(file.id),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(file_id = %file.id, error = %error, "cannot hold a file as evidence");
                    failure.get_or_insert(error);
                }
            }
        }
        // Đã giữ từ trước mà nay không chép mới được (file hay liên kết không còn, chủ đã rút lại): vẫn đổi được ngày giữ.
        {
            let mut named: HashSet<Uuid> = crate::takedown::named(files).into_iter().collect();
            named.extend(links.iter().map(|link| link.file_id));
            let rest: Vec<Uuid> =
                named.intersection(&already).filter(|id| !held.contains(id)).copied().collect();
            for id in rest {
                if self.save_evidence(tenant, actor, (id, case), None, until).await? {
                    held.push(id);
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        held.sort_unstable();
        // Cả với `Which::All`: file đang gắn mà không giữ được thì nêu ra.
        let mut not_held = missing(files, &held);
        not_held.extend(links.iter().map(|link| link.file_id).filter(|id| !held.contains(id)));
        not_held.sort_unstable();
        not_held.dedup();
        Ok(Held { held, not_held })
    }

    async fn list(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<Evidence>, Error> {
        let read = tenant.db().read_latest();
        let rows = read
            .find::<EvidenceRow>()
            .filter(EvidenceRow::RECORD.eq(case.as_str().to_owned()))
            .filter(held_at(Timestamp::now()))
            .page(EvidenceRow::ID, page)
            .await?;
        Ok(rows.map(|row| Evidence {
            file: info(&row),
            held_at: row.created_at,
            until: row.held_until,
        }))
    }

    async fn open(
        &self,
        tenant: &TenantContext,
        case: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        let read = tenant.db().read_latest();
        let row = read
            .find::<EvidenceRow>()
            .filter(EvidenceRow::RECORD.eq(case.as_str().to_owned()))
            .filter(EvidenceRow::FILE_ID.eq(file_id))
            .filter(held_at(Timestamp::now()))
            .order_asc(EvidenceRow::ID)
            .limit(1)
            .one()
            .await?
            .ok_or_else(|| file_not_found(file_id))?;
        crate::scan::ensure_cleared(file_id, &row.scan_status)?;
        let stored = self.store(tenant).get(&row.storage_key()).await?.ok_or_else(|| {
            Error::internal(format!("the evidence {} is missing from storage", row.id))
        })?;
        Ok(OpenedFile::new(info(&row), stored.content))
    }

    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        case: &RecordKey,
        files: Which<'_>,
    ) -> Result<(), Error> {
        let mut which = Cond::all().with(EvidenceRow::RECORD.eq(case.as_str().to_owned()));
        if let Which::Only(ids) = files {
            which = which.with(EvidenceRow::FILE_ID.is_in(ids.iter().copied()));
        }
        self.end_evidence(tenant, actor, which).await.map(drop)
    }
}

impl FileService {
    /// Giữ `file` cho `case`. `known`: đã giữ từ trước, chỉ đổi ngày — trừ khi bản đó vừa được bỏ giữ xen vào giữa thì chép
    /// như mới. `false`: file vừa bị xoá hẳn.
    async fn hold_one(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        file: &FileRow,
        case: &RecordKey,
        known: bool,
        until: Option<Timestamp>,
    ) -> Result<bool, Error> {
        if known && self.save_evidence(tenant, actor, (file.id, case), None, until).await? {
            return Ok(true);
        }
        let Some(copy) = self.copy_content(tenant, file, case).await? else { return Ok(false) };
        self.save_evidence(tenant, actor, (file.id, case), Some(copy), until).await
    }

    /// Chép nội dung `file` sang chỗ riêng của một dòng chứng cứ mới. `None`: nội dung không còn (file vừa bị xoá hẳn).
    async fn copy_content(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        case: &RecordKey,
    ) -> Result<Option<EvidenceRow>, Error> {
        let store = self.store(tenant);
        let Some(content) = store.get(&file.storage_key()).await? else {
            let read = tenant.db().read_latest();
            let row = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file.id));
            if row.exists().await? {
                return Err(Error::internal(format!(
                    "the content of file {} is missing from storage",
                    file.id
                )));
            }
            return Ok(None);
        };
        let row = copy_of(tenant, file, case);
        // Chứng cứ là việc bắt buộc: hết hạn mức thì vẫn giữ (bộ đếm đối soát vẫn cộng nó, `StorageCounter`).
        let reserved = self
            .entitlements
            .reserve(tenant.id(), &STORAGE_LIMIT, file.size.max(1), &reference(row.id))
            .await;
        match reserved {
            Ok(()) => {}
            Err(error) if error.code() == "limit_exceeded" => {
                tracing::warn!(file_id = %file.id, "evidence held over the storage quota");
            }
            Err(error) => return Err(error),
        }
        let written = store.put(&row.storage_key(), content.content).await;
        let whole = |bytes: &u64| i64::try_from(*bytes).is_ok_and(|bytes| bytes == file.size);
        match written {
            Ok(bytes) if whole(&bytes) => Ok(Some(row)),
            Ok(bytes) => {
                self.forget_evidence(tenant, &row).await;
                Err(Error::internal(format!(
                    "the stored content of file {} is {bytes} bytes, not {}",
                    file.id, file.size
                )))
            }
            Err(error) => {
                self.forget_evidence(tenant, &row).await;
                Err(error)
            }
        }
    }

    /// Ghi dòng chứng cứ `copy` của `file` cho `case`, hay đổi ngày giữ của dòng đã có (khi đó bỏ bản vừa chép). `false`:
    /// không có gì để giữ (dòng cũ vừa được bỏ giữ mà không có bản mới).
    async fn save_evidence(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        (file, case): (Uuid, &RecordKey),
        copy: Option<EvidenceRow>,
        until: Option<Timestamp>,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng file: hai lệnh giữ cùng lúc xếp hàng (chỉ một bản), và kết quả quét vừa ghi được thấy ở đây hay được ghi
        // vào dòng của ta (`scan.rs`). File không còn dòng thì không còn gì để xếp hàng: thừa một bản cũng vô hại, bỏ giữ
        // xoá mọi bản.
        let current = transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.eq(file))
            .for_update()
            .one()
            .await?;
        let known = transaction
            .find::<EvidenceRow>()
            .filter(EvidenceRow::RECORD.eq(case.as_str().to_owned()))
            .filter(EvidenceRow::FILE_ID.eq(file))
            .order_asc(EvidenceRow::ID)
            .for_update()
            .all()
            .await?;
        // Bản đã giữ theo kết quả quét mới nhất của file, nếu lần ghi kết quả ấy không tới được nó.
        if let Some(current) = &current
            && known.iter().any(|row| row.scan_status != current.scan_status)
        {
            catch_up(&transaction, file, &current.scan_status).await?;
        }
        let mut unused = None;
        let mut saved = None;
        let held = if let Some(mut first) = known.first().cloned() {
            unused = copy;
            if first.held_until != until {
                transaction
                    .update::<EvidenceRow>()
                    .set(EvidenceRow::HELD_UNTIL, until)
                    .filter(EvidenceRow::ID.is_in(known.iter().map(|row| row.id)))
                    .exec()
                    .await?;
                first.held_until = until;
                self.note(
                    &transaction,
                    tenant,
                    actor,
                    file,
                    &events::EvidenceHeld(snapshot(&first)),
                )
                .await?;
            }
            true
        } else if let Some(mut row) = copy {
            row.held_until = until;
            match current {
                Some(current) => row.scan_status = current.scan_status,
                // File vừa bị xoá hẳn trong lúc ta chép: job quét của nó có thể đã chạy xong mà chưa thấy dòng này.
                None if row.scan_status == SCAN_PENDING => {
                    self.queue_evidence_scan(&transaction, tenant, file).await?;
                }
                None => {}
            }
            transaction.insert(row.clone()).exec().await?;
            self.note(&transaction, tenant, actor, file, &events::EvidenceHeld(snapshot(&row)))
                .await?;
            saved = Some(row.id);
            true
        } else {
            false
        };
        transaction.commit().await?;
        if let Some(row) = unused {
            self.forget_evidence(tenant, &row).await;
        }
        if let Some(id) = saved {
            tracing::info!(file_id = %file, record = %case, "file held as evidence");
            // Chỗ giữ tự hết hạn hay chưa từng giữ được (hết hạn mức): bộ đếm đối soát sửa lại.
            if let Err(error) =
                self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference(id)).await
            {
                tracing::warn!(file_id = %file, error = %error, "cannot confirm the storage of evidence");
            }
        }
        Ok(held)
    }

    async fn note<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        file: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        self.outbox.record(transaction, tenant, actor, events::file_subject(file), event).await
    }

    /// Xoá các dòng chứng cứ khớp `which`, mỗi dòng một event, rồi xoá nội dung. Trả số dòng đã xoá.
    async fn end_evidence(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        which: Cond<EvidenceRow>,
    ) -> Result<usize, Error> {
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction
            .find::<EvidenceRow>()
            .filter(which)
            .order_asc(EvidenceRow::ID)
            .for_update()
            .all()
            .await?;
        if rows.is_empty() {
            transaction.rollback().await?;
            return Ok(0);
        }
        transaction
            .delete::<EvidenceRow>()
            .filter(EvidenceRow::ID.is_in(rows.iter().map(|row| row.id)))
            .exec()
            .await?;
        for row in &rows {
            let event = events::EvidenceReleased(snapshot(row));
            self.note(&transaction, tenant, actor, row.file_id, &event).await?;
        }
        transaction.commit().await?;
        for row in &rows {
            self.forget_evidence(tenant, row).await;
            tracing::info!(file_id = %row.file_id, record = row.record, "evidence released");
        }
        Ok(rows.len())
    }

    /// Xoá nội dung và trả hạn mức của `row` (dòng đã xoá hay chưa từng ghi). Lỗi chỉ ghi log: job dọn mồ côi xoá sau.
    async fn forget_evidence(&self, tenant: &TenantContext, row: &EvidenceRow) {
        let reference = reference(row.id);
        if let Err(error) = self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
        {
            tracing::warn!(file_id = %row.file_id, error = %error, "cannot release the quota of evidence");
        }
        if let Err(error) = self.store(tenant).delete(&row.storage_key()).await {
            tracing::warn!(file_id = %row.file_id, error = %error, "evidence deleted but its content remains");
        }
    }

    /// Xoá chứng cứ quá ngày giữ trên database của `sweep` (mọi khách). Một dòng lỗi không chặn dòng khác: lần chạy sau
    /// thử lại. Trả số dòng đã xoá.
    pub(crate) async fn sweep_evidence(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<usize, Error> {
        let read = sweep.read_latest();
        let (mut ended, mut after) = (0, None::<Uuid>);
        loop {
            let mut page =
                read.find::<EvidenceRow>().filter(EvidenceRow::HELD_UNTIL.lte(Some(now)));
            if let Some(after) = after {
                page = page.filter(EvidenceRow::ID.gt(after));
            }
            // tenant-scope: job dọn quét chứng cứ quá ngày giữ của mọi khách trên database này.
            let due: Vec<(TenantKey, Uuid)> = page
                .order_asc(EvidenceRow::ID)
                .select((EvidenceRow::TENANT_ID, EvidenceRow::ID))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            let full = due.len() as u64 == SWEEP_BATCH;
            for (tenant, id) in due {
                after = Some(id);
                let tenant = TenantId::from_uuid(tenant.as_uuid());
                let opened = tenants.open_other_tenant(tenant, &crate::SWEEP_UPLOADS_REASON).await;
                // Khách không còn trong sổ (hay chưa mở được database của nó): để lần sau.
                let Ok(tenant) = opened else { continue };
                // Module vừa gia hạn thì dòng không còn khớp.
                let which = Cond::all()
                    .with(EvidenceRow::ID.eq(id))
                    .with(EvidenceRow::HELD_UNTIL.lte(Some(now)));
                match self.end_evidence(&tenant, Actor::system(), which).await {
                    Ok(count) => ended += count,
                    Err(error) => {
                        tracing::warn!(evidence_id = %id, error = %error, "cannot delete evidence past its date");
                    }
                }
            }
            if !full {
                return Ok(ended);
            }
        }
    }
}

/// Trong `transaction` ghi kết quả quét `status` của file `file`: chứng cứ chép từ nó là cùng nội dung nên mang cùng kết quả,
/// sạch hay nhiễm. Quét hỏng thì không nói gì về nội dung: chỉ bản còn chờ quét mới đổi.
pub(crate) async fn record_scan(
    transaction: &TenantTx,
    file: Uuid,
    status: &str,
) -> Result<(), Error> {
    let mut update = transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file));
    if status == SCAN_FAILED {
        update = update.filter(EvidenceRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()));
    }
    update.exec().await.map(drop)
}

/// Một bản giữ từ file `file` còn chờ kết quả quét; mọi bản của một file cùng nội dung.
pub(crate) async fn unscanned(
    tenant: &TenantContext,
    file: Uuid,
) -> Result<Option<EvidenceRow>, Error> {
    let read = tenant.db().read_latest();
    read.find::<EvidenceRow>()
        .filter(EvidenceRow::FILE_ID.eq(file))
        .filter(EvidenceRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
        .order_asc(EvidenceRow::ID)
        .limit(1)
        .one()
        .await
}

/// Kết quả quét `status` của file `file` không ghi được vào dòng file: dòng đã mất thì chứng cứ còn chờ nhận nó, không thì chúng chờ
/// mãi. Dòng còn đó thì đây là kết quả của một lần quét cũ: không làm gì.
pub(crate) async fn scanned_alone(
    transaction: &TenantTx,
    file: Uuid,
    status: &str,
) -> Result<(), Error> {
    let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
    if row.exists().await? {
        return Ok(());
    }
    transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file))
        .filter(EvidenceRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
        .exec()
        .await
        .map(drop)
}

/// Gộp khách, trong transaction ở khách nhận sau khi mọi dòng đã sang. `came`: chứng cứ của khách bị gộp. Bản hai bên cùng
/// có (hồ sơ được chép lúc tách) giữ dòng của khách nhận nhưng theo ngày giữ lâu hơn; và mọi chứng cứ vừa sang mang kết quả
/// quét của file cùng ID ở khách nhận, nếu có: lượt quét của khách nào chỉ ghi vào chứng cứ của khách đó.
pub(crate) async fn merge(receiving: &TenantTx, came: &[EvidenceRow]) -> Result<(), Error> {
    if came.is_empty() {
        return Ok(());
    }
    let here = receiving
        .find::<EvidenceRow>()
        .filter(EvidenceRow::ID.is_in(came.iter().map(|row| row.id)))
        .all()
        .await?;
    for row in &here {
        let Some(other) = came.iter().find(|other| other.id == row.id) else { continue };
        let until = match (row.held_until, other.held_until) {
            (Some(mine), Some(theirs)) => Some(mine.max(theirs)),
            _ => None,
        };
        if until != row.held_until {
            receiving
                .update::<EvidenceRow>()
                .set(EvidenceRow::HELD_UNTIL, until)
                .filter(EvidenceRow::ID.eq(row.id))
                .exec()
                .await?;
        }
    }
    let files = receiving
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(here.iter().map(|row| row.file_id)))
        .all()
        .await?;
    for file in &files {
        if here.iter().any(|row| row.file_id == file.id && row.scan_status != file.scan_status) {
            catch_up(receiving, file.id, &file.scan_status).await?;
        }
    }
    Ok(())
}

/// Chứng cứ của file `file` nhận kết quả `status` mà lần ghi của máy quét không tới được. Kết quả này có thể cũ hơn của chứng
/// cứ (mỗi khách quét một lần), nên sạch không xoá nhiễm: chỉ một lần quét lại thật làm việc đó ([`record_scan`]).
async fn catch_up(transaction: &TenantTx, file: Uuid, status: &str) -> Result<(), Error> {
    if status == SCAN_INFECTED {
        return record_scan(transaction, file, status).await;
    }
    if status != SCAN_CLEAN {
        return Ok(());
    }
    transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file))
        .filter(EvidenceRow::SCAN_STATUS.is_in([SCAN_PENDING.to_owned(), SCAN_FAILED.to_owned()]))
        .exec()
        .await
        .map(drop)
}

/// Tài khoản `user_id` bị xoá: xoá chứng cứ của mọi bản ghi mang chính ID người đó, như liên kết tới chúng
/// (`attachments::own_record`). Nội dung trước, dòng sau: lỗi giữa chừng thì event được giao lại và làm nốt, cả khi module
/// tắt và không có job dọn mồ côi. Không event: payload sẽ mang lại ID.
pub(crate) async fn erase_about(
    tenant: &TenantContext,
    store: &TenantStorage,
    entitlements: Option<&EntitlementsHandle>,
    user_id: Uuid,
) -> Result<(), Error> {
    let about = EvidenceRow::RECORD.ends_with_verbatim(&format!(":{}", user_id.hyphenated()));
    let rows = tenant.db().read_latest().find::<EvidenceRow>().filter(about).all().await?;
    if rows.is_empty() {
        return Ok(());
    }
    for row in &rows {
        store.delete(&row.storage_key()).await?;
    }
    let transaction = tenant.db().begin_write().await?;
    transaction
        .delete::<EvidenceRow>()
        .filter(EvidenceRow::ID.is_in(rows.iter().map(|row| row.id)))
        .exec()
        .await?;
    transaction.commit().await?;
    if let Some(entitlements) = entitlements {
        for row in &rows {
            let reference = reference(row.id);
            if let Err(error) = entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
            {
                tracing::warn!(evidence_id = %row.id, error = %error, "cannot release the quota of evidence");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
