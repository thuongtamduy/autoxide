//! File giữ làm chứng cứ cho một bản ghi của module khác (`api::RecordFiles::hold_evidence`…, bảng `files_evidence`).
//!
//! - Chứng cứ là một BẢN RIÊNG: dòng riêng, nội dung riêng (`files-evidence/<id>`), chép lúc module yêu cầu. File gốc sống
//!   và chết như mọi file: người tải lên xoá thì nó biến khỏi mọi danh sách, địa chỉ công khai, thùng rác theo đúng đường
//!   thường, không đường nào phải biết còn chứng cứ; chứng cứ không bao giờ mở lại file, không đổi trạng thái công khai và
//!   không tính là "bản ghi khác đang dùng" (`takedown.rs`). Đánh đổi: thêm một bản nội dung ở nơi lưu.
//! - Chỉ module chủ bản ghi đọc, bỏ giữ được (`RecordFiles` nêu tên module). Không route, không tool MCP.
//! - Lấy từ file đang gắn vào một bản ghi CỦA module: gắn thật thì module vốn đọc được nội dung (kể cả khi file vừa vào
//!   thùng rác); mượn thì chỉ khi chủ còn để công khai (`AttachmentRow::still_lent`) — nội dung của một ID không bao giờ
//!   đổi, nên giữ bản ai cũng tải được không lộ thêm gì. Module chưa từng được cho xem bản gốc
//!   (`AttachmentRow::sees_original`) thì bản giữ là bản sạch của ảnh (`cleaned.rs`), như mọi đường đọc khác của nó.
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
use crate::downloads::Copy;
use crate::entity::{
    AttachmentRow, EvidenceRow, FileRow, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING,
};
use crate::events;
use crate::service::{FileService, STORAGE_LIMIT, file_not_found};
use crate::takedown::missing;
use crate::uploads::cleanup::{Swept, open_to_sweep};

mod scan;
pub(crate) use scan::{await_scan, record_scan, scanned_alone};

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
    /// still found. One `record` only borrowed is held as long as its uploader has not ended its publication; a picture is
    /// then held as the public sees it, without where it was taken, or not held when that cannot be removed. Holding again
    /// for the same `case` only sets the new `until` (a later or an earlier one); the copy stays as first held. [`Held::not_held`] names every file that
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
        // Việc nền của cả máy chủ mở khách được cả khi database của nó đang nâng cấp hay khách đã xoá: không ghi, để module
        // không nhận `Ok` cho thứ sẽ mất. Khách tạm khoá thì ghi được, như mọi việc nền của nó. Request và job của khách thì
        // kernel đã chặn trước.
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
        scan_id: file.scan_id,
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
            let Some(link) = link.filter(|link| link.still_lent(file)) else { continue };
            let copy = if link.sees_original() { Copy::Original } else { Copy::Cleaned };
            let known = already.contains(&file.id);
            match self.hold_one(tenant, actor, (file, copy), case, known, until).await {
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
    /// như mới. `false`: file vừa bị xoá hẳn, hay chỉ được giữ bản sạch mà ảnh này không làm sạch được.
    async fn hold_one(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        (file, content): (&FileRow, Copy),
        case: &RecordKey,
        known: bool,
        until: Option<Timestamp>,
    ) -> Result<bool, Error> {
        if known && self.save_evidence(tenant, actor, (file.id, case), None, until).await? {
            return Ok(true);
        }
        let Some(copy) = self.copy_content(tenant, file, content, case).await? else {
            return Ok(false);
        };
        self.save_evidence(tenant, actor, (file.id, case), Some(copy), until).await
    }

    /// Chép nội dung `file` (bản gốc hay bản sạch) sang chỗ riêng của một dòng chứng cứ mới. `None`: nội dung không còn (file
    /// vừa bị xoá hẳn), hay không có bản sạch.
    async fn copy_content(
        &self,
        tenant: &TenantContext,
        file: &FileRow,
        copy: Copy,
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
        let mut row = copy_of(tenant, file, case);
        let mut content = content.content;
        if copy == Copy::Cleaned {
            match self.cleaned(tenant, file).await {
                Ok(Some(plan)) => {
                    row.size = i64::try_from(plan.size()).map_err(Error::internal)?;
                    row.sha256 = self.cleaned_sha256(tenant, file, &plan).await?;
                    content = plan.clone().stream(self.reader(tenant, file)?, 0..plan.size());
                }
                Ok(None) => {}
                // Thử lại không đổi gì: nêu trong `Held::not_held` thay vì lỗi.
                Err(error) if error.code() == "files.location_not_removable" => {
                    tracing::warn!(file_id = %file.id, error = %error, "cannot hold a file as evidence");
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        // Chứng cứ là việc bắt buộc: hết hạn mức thì vẫn giữ (bộ đếm đối soát vẫn cộng nó, `StorageCounter`).
        let reserved = self
            .entitlements
            .reserve(tenant.id(), &STORAGE_LIMIT, row.size.max(1), &reference(row.id))
            .await;
        match reserved {
            Ok(()) => {}
            Err(error) if error.code() == "limit_exceeded" => {
                tracing::warn!(file_id = %file.id, "evidence held over the storage quota");
            }
            Err(error) => return Err(error),
        }
        let written = store.put(&row.storage_key(), content).await;
        let whole = |bytes: &u64| i64::try_from(*bytes).is_ok_and(|bytes| bytes == row.size);
        match written {
            Ok(bytes) if whole(&bytes) => Ok(Some(row)),
            Ok(bytes) => {
                self.forget_evidence(tenant, &row).await;
                Err(Error::internal(format!(
                    "the stored content of file {} is {bytes} bytes, not {}",
                    file.id, row.size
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
        // Khoá mọi bản giữ của file, không chỉ của hồ sơ này: kết quả quét ghi bên dưới sửa cả các bản kia, và mọi lệnh khoá theo ID.
        let mut known = transaction
            .find::<EvidenceRow>()
            .filter(EvidenceRow::FILE_ID.eq(file))
            .order_asc(EvidenceRow::ID)
            .for_update()
            .all()
            .await?;
        known.retain(|row| row.record == case.as_str());
        // File đã bị báo nhiễm thì bản đã giữ cũng vậy, nếu lần ghi kết quả ấy không tới được nó. Kết quả sạch thì không mở bản còn chờ
        // quét: bản đó có thể đã bị báo nhiễm rồi được yêu cầu quét lại.
        if current.as_ref().is_some_and(|current| current.scan_status == SCAN_INFECTED)
            && known.iter().any(|row| row.scan_status != SCAN_INFECTED)
        {
            record_scan(&transaction, file, SCAN_INFECTED).await?;
        }
        let mut unused = None;
        let mut saved = None;
        let held = if let Some(mut first) = known.first().cloned() {
            unused = copy;
            // Mọi dòng, không chỉ dòng đầu: dữ liệu từ bản 0.9 có thể có hai dòng của cùng file cho một hồ sơ.
            if known.iter().any(|row| row.held_until != until) {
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
            if let Some(current) = &current {
                row.scan_status.clone_from(&current.scan_status);
                row.scan_id = current.scan_id;
            } else {
                // File vừa bị xoá hẳn trong lúc ta chép: không còn biết kết quả quét mới nhất của nó. Bản giữ khác của cùng file nhớ nó nhiễm thì bản
                // này cũng vậy; không thì quét bản này. Máy chủ không có máy quét chỉ đóng khi có bản khác chưa rõ: file chưa ai quét vẫn mở được.
                let others =
                    transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
                let others = others.select((EvidenceRow::SCAN_STATUS,)).all().await?;
                let says = |status: &str| others.iter().any(|(other,)| other == status);
                if says(SCAN_INFECTED) {
                    row.scan_status = SCAN_INFECTED.to_owned();
                } else if row.scan_status != SCAN_INFECTED
                    && (self.scanning.is_some() || says(SCAN_PENDING) || says(SCAN_FAILED))
                {
                    row.scan_status = SCAN_PENDING.to_owned();
                }
            }
            let alone = current.is_none() && row.scan_status == SCAN_PENDING;
            transaction.insert(row.clone()).exec().await?;
            if alone {
                let this = Cond::all().with(EvidenceRow::ID.eq(row.id));
                self.scan_evidence(&transaction, tenant, file, this).await?;
            }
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
    /// thử lại.
    pub(crate) async fn sweep_evidence(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Swept, Error> {
        let read = sweep.read_latest();
        let (mut swept, mut after) = (Swept::default(), None);
        loop {
            // tenant-scope: job dọn quét chứng cứ quá ngày giữ của mọi khách trên database này.
            let due: Vec<(TenantKey, Uuid)> = read
                .find::<EvidenceRow>()
                .filter(EvidenceRow::HELD_UNTIL.lte(Some(now)))
                .filter(past(after))
                .order_asc(EvidenceRow::ID)
                .order_asc(EvidenceRow::TENANT_ID)
                .select((EvidenceRow::TENANT_ID, EvidenceRow::ID))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            let full = due.len() as u64 == SWEEP_BATCH;
            for (tenant, id) in due {
                after = Some((tenant, id));
                let tenant = TenantId::from_uuid(tenant.as_uuid());
                // Module vừa gia hạn thì dòng không còn khớp.
                let which = Cond::all()
                    .with(EvidenceRow::ID.eq(id))
                    .with(EvidenceRow::HELD_UNTIL.lte(Some(now)));
                let ended = async {
                    let Some(tenant) = open_to_sweep(tenants, tenant).await? else {
                        return Ok(false);
                    };
                    Ok(self.end_evidence(&tenant, Actor::system(), which).await? > 0)
                };
                if let Err(error) = swept.count(ended.await) {
                    tracing::warn!(evidence_id = %id, error = %error, "cannot delete evidence past its date");
                }
            }
            if !full {
                return Ok(swept);
            }
        }
    }
}

/// Các dòng sau dòng `after` khi duyệt chứng cứ của mọi khách trên một database theo ID rồi theo khách. ID một mình chưa đủ:
/// khoá chính là (khách, ID), và dữ liệu từ bản 0.9 có thể có hai khách giữ cùng một ID, nên ranh giới trang rơi giữa hai dòng cùng ID thì
/// sót một dòng.
fn past(after: Option<(TenantKey, Uuid)>) -> Cond<EvidenceRow> {
    let Some((tenant, id)) = after else { return Cond::all() };
    let same = Cond::all().with(EvidenceRow::ID.eq(id)).with(EvidenceRow::TENANT_ID.gt(tenant));
    Cond::any().with(EvidenceRow::ID.gt(id)).with(same)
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
    let ids = || EvidenceRow::ID.is_in(rows.iter().map(|row| row.id));
    // Khoá theo ID như mọi lệnh sửa chứng cứ (`end_evidence`).
    let gone = transaction.find::<EvidenceRow>().filter(ids());
    gone.order_asc(EvidenceRow::ID).for_update().all().await?;
    transaction.delete::<EvidenceRow>().filter(ids()).exec().await?;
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
