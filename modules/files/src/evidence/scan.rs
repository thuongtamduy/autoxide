//! Quét virus chứng cứ (`evidence.rs`). File gốc còn thì mỗi kết quả quét của nó đi theo mọi bản giữ. File gốc đã mất thì job quét chính nội
//! dung một bản giữ ([`scanned_alone`]): "nhiễm" áp cho mọi bản, vì cùng một nội dung; "sạch" chỉ mở bản đang chờ đúng lần quét đó
//! (`EvidenceRow::scan_id`). Mỗi lần yêu cầu quét một mã mới, nên kết quả sạch của lần cũ, về muộn tới đâu, không mở bản đã bị báo nhiễm
//! rồi được yêu cầu quét lại.

use std::collections::BTreeSet;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{Storage as _, StoredFile};
use uuid::Uuid;

use super::SWEEP_BATCH;
use crate::entity::{EvidenceRow, FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING};
use crate::service::FileService;
use crate::uploads::cleanup::{Swept, open_to_sweep};

/// Kết quả chưa cho biết nội dung sạch hay nhiễm: chứng cứ đóng, và có thể trước đó đã bị báo nhiễm.
const UNRESOLVED: [&str; 2] = [SCAN_PENDING, SCAN_FAILED];

impl FileService {
    /// Nội dung một bản giữ bất kỳ của file `file` (mọi bản cùng nội dung); `None`: không giữ bản nào. Bản mất nội dung ở nơi lưu không
    /// che bản còn nguyên.
    pub(crate) async fn held_content(
        &self,
        tenant: &TenantContext,
        file: Uuid,
    ) -> Result<Option<StoredFile>, Error> {
        let read = tenant.db().read_latest();
        let rows = read.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
        let rows = rows.order_asc(EvidenceRow::ID).all().await?;
        for row in &rows {
            if let Some(content) = self.store(tenant).get(&row.storage_key()).await? {
                return Ok(Some(content));
            }
        }
        if rows.is_empty() {
            return Ok(None);
        }
        Err(Error::internal(format!("the evidence held of file {file} is missing from storage")))
    }

    /// Quét lại hàng loạt (`scan/bulk.rs`): một lô chứng cứ mang `status`, sau `after`, mà file gốc không còn dòng về `pending_scan`, mỗi
    /// file một job quét. File gốc còn thì kết quả của nó đi theo. Trả ID cuối của lô nếu còn lô nữa.
    pub(crate) async fn rescan_evidence(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        status: &str,
        (after, limit): (Option<Uuid>, u64),
    ) -> Result<Option<Uuid>, Error> {
        let rows = transaction
            .find::<EvidenceRow>()
            .filter(EvidenceRow::SCAN_STATUS.eq(status.to_owned()))
            // `Uuid::nil()` nhỏ hơn mọi ID thật.
            .filter(EvidenceRow::ID.gt(after.unwrap_or_default()))
            .order_asc(EvidenceRow::ID)
            .limit(limit)
            // Khoá cả lô theo ID, như lệnh bỏ giữ (`end_evidence`), trước khi sửa theo từng file: hai lệnh không khoá chéo nhau trên Postgres.
            .for_update()
            .all()
            .await?;
        let rows: Vec<(Uuid, Uuid)> = rows.into_iter().map(|row| (row.id, row.file_id)).collect();
        let lone = without_file(transaction, rows.iter().map(|(_, file)| *file)).await?;
        for file in lone {
            let mine = rows.iter().filter(|(_, of)| *of == file).map(|(id, _)| *id);
            let mine = Cond::all()
                .with(EvidenceRow::ID.is_in(mine))
                .with(EvidenceRow::SCAN_STATUS.eq(status.to_owned()));
            self.scan_evidence(transaction, tenant, file, mine).await?;
        }
        Ok(rows.last().filter(|_| rows.len() as u64 == limit).map(|(id, _)| *id))
    }

    /// Trên database của `sweep` (mọi khách), xếp lượt quét cho thứ chưa rõ kết quả mà không lượt quét nào sẽ tới ([`settle_waiting`]):
    ///
    /// - file chờ quét mà chưa ai xếp job (đóng lại lúc gộp khách, `scan/merge.rs`);
    /// - chứng cứ chưa rõ ([`UNRESOLVED`]) mà file gốc có mặt với một kết quả khác;
    /// - chứng cứ chờ quét mà file gốc không có ở khách này, và không biết job nào sẽ tới ([`await_new_scans`]) hay lần quét nó chờ đã quá hạn
    ///   lúc `now` (tiến trình chết).
    ///
    /// [`settle_waiting`]: Self::settle_waiting
    pub(crate) async fn sweep_unscanned(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
    ) -> Result<Swept, Error> {
        let mut swept = Swept::default();
        self.sweep_unasked_files(tenants, sweep, now, &mut swept).await?;
        self.sweep_waiting_evidence(tenants, sweep, now, &mut swept).await?;
        Ok(swept)
    }

    /// Trong `transaction`: các bản giữ khớp `which` của file `file` (không còn dòng) chờ một lần quét mới, và job của nó. `false`: không bản
    /// nào khớp.
    pub(crate) async fn scan_evidence(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: Uuid,
        which: Cond<EvidenceRow>,
    ) -> Result<bool, Error> {
        let scan_id = Uuid::now_v7();
        let waiting = transaction
            .update::<EvidenceRow>()
            .set(EvidenceRow::SCAN_STATUS, SCAN_PENDING.to_owned())
            .set(EvidenceRow::SCAN_ID, Some(scan_id))
            .filter(EvidenceRow::FILE_ID.eq(file))
            .filter(which)
            .exec()
            .await?;
        if waiting > 0 {
            self.enqueue_scan(transaction, tenant, file, scan_id).await?;
        }
        Ok(waiting > 0)
    }

    async fn sweep_unasked_files(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
        swept: &mut Swept,
    ) -> Result<(), Error> {
        let read = sweep.read_latest();
        let mut after = Uuid::nil();
        loop {
            // tenant-scope: job dọn tìm file chờ quét chưa có job của mọi khách trên database này. Đi theo mỗi ID là đủ: khoá chính của bảng
            // file là `id` nên hai khách trên một database không cùng giữ một ID (khác bảng chứng cứ bên dưới, khoá có `tenant_id`).
            let waiting: Vec<(TenantKey, Uuid)> = read
                .find::<FileRow>()
                .with_deleted()
                .filter(FileRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
                .filter(FileRow::SCAN_ID.is_null())
                .filter(FileRow::ID.gt(after))
                .order_asc(FileRow::ID)
                .select((FileRow::TENANT_ID, FileRow::ID))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            for (tenant, file) in &waiting {
                after = *file;
                self.sweep_waiting(tenants, (tenant, *file), now, swept).await;
            }
            if (waiting.len() as u64) < SWEEP_BATCH {
                return Ok(());
            }
        }
    }

    async fn sweep_waiting_evidence(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        now: Timestamp,
        swept: &mut Swept,
    ) -> Result<(), Error> {
        let read = sweep.read_latest();
        let mut after = None;
        loop {
            // tenant-scope: job dọn tìm chứng cứ chờ quét của mọi khách trên database này. Không index: bảng nhỏ, mỗi giờ một lần.
            let waiting: Vec<(TenantKey, Uuid, Uuid, Option<Uuid>, String)> = read
                .find::<EvidenceRow>()
                .filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)))
                .filter(super::past(after))
                .order_asc(EvidenceRow::ID)
                .order_asc(EvidenceRow::TENANT_ID)
                .select((
                    EvidenceRow::TENANT_ID,
                    EvidenceRow::ID,
                    EvidenceRow::FILE_ID,
                    EvidenceRow::SCAN_ID,
                    EvidenceRow::SCAN_STATUS,
                ))
                .limit(SWEEP_BATCH)
                .all()
                .await?;
            // tenant-scope: dòng file của các chứng cứ đó, so theo từng khách ở dưới.
            let files: Vec<(TenantKey, Uuid, String)> = read
                .find::<FileRow>()
                .with_deleted()
                .filter(FileRow::ID.is_in(waiting.iter().map(|(_, _, file, ..)| *file)))
                .select((FileRow::TENANT_ID, FileRow::ID, FileRow::SCAN_STATUS))
                .all()
                .await?;
            for (tenant, id, file, scan_id, status) in &waiting {
                after = Some((*tenant, *id));
                let there = files.iter().find(|(of, id, _)| of == tenant && id == file);
                let left_behind = match there {
                    Some((_, _, of_file)) => of_file != SCAN_PENDING && of_file != status,
                    // Quét hỏng thì chờ người quản lý quét lại.
                    None => {
                        status == SCAN_PENDING
                            && scan_id.is_none_or(|scan_id| self.scan_overdue(scan_id, now))
                    }
                };
                if left_behind {
                    self.sweep_waiting(tenants, (tenant, *file), now, swept).await;
                }
            }
            if (waiting.len() as u64) < SWEEP_BATCH {
                return Ok(());
            }
        }
    }

    async fn sweep_waiting(
        &self,
        tenants: &TenantDirectory,
        (tenant, file): (&TenantKey, Uuid),
        now: Timestamp,
        swept: &mut Swept,
    ) {
        let settled = async {
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            let Some(tenant) = open_to_sweep(tenants, tenant).await? else { return Ok(false) };
            self.settle_waiting(&tenant, file, now).await
        };
        if let Err(error) = swept.count(settled.await) {
            tracing::warn!(file_id = %file, error = %error, "cannot queue a virus scan nothing else asks for");
        }
    }

    /// File `file` chờ quét, hay chứng cứ của nó chưa rõ kết quả, thì có một lượt quét sẽ tới. File không còn dòng: quét bản giữ mà lần quét nó
    /// chờ đã mất hay quá hạn lúc `now`. File chưa ai xếp job, hay sạch / chưa từng quét trong lúc chứng cứ chưa rõ: quét lại chính file, chứng
    /// cứ chờ cùng và nhận cùng kết quả — kết quả cũ không mở chứng cứ, vì nó có thể đã bị báo nhiễm rồi được yêu cầu quét lại; file cũng không
    /// mở trong lúc đó, vì cùng một nội dung.
    ///
    /// Máy chủ đã gỡ máy quét: thứ đang chờ không chờ mãi. File vẫn được xếp job như file thường, job bỏ cuộc thì thành `scan_failed`; file đang
    /// mở thì không bị đóng vì một bản giữ, chỉ bản giữ thành `scan_failed`. `false`: không phải làm gì.
    pub(crate) async fn settle_waiting(
        &self,
        tenant: &TenantContext,
        file: Uuid,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng file trước chứng cứ, như lúc ghi kết quả quét.
        let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
        let row = row.for_update().one().await?;
        let held = async |statuses: &[&str]| {
            let held = transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
            let statuses = statuses.iter().map(|status| (*status).to_owned());
            held.filter(EvidenceRow::SCAN_STATUS.is_in(statuses)).exists().await
        };
        let settled = match row.as_ref().map(|row| row.scan_status.as_str()) {
            None => {
                lock_held(&transaction, file).await?;
                let overdue = crate::scan::v7_bound(now - self.scan_deadline());
                let lost = Cond::any()
                    .with(EvidenceRow::SCAN_ID.is_null())
                    .with(EvidenceRow::SCAN_ID.lt(Some(overdue)));
                let which = Cond::all()
                    .with(EvidenceRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()))
                    .with(lost);
                self.scan_evidence(&transaction, tenant, file, which).await?
            }
            Some(SCAN_PENDING) => {
                row.as_ref().is_some_and(|row| row.scan_id.is_none())
                    && self.scan_again(&transaction, tenant, file).await?.is_some()
            }
            Some(status @ (SCAN_INFECTED | SCAN_FAILED)) => {
                let waiting = held(&UNRESOLVED).await?;
                if waiting {
                    record_scan(&transaction, file, status).await?;
                }
                waiting
            }
            Some(_) if self.scanning.is_some() => {
                held(&UNRESOLVED).await?
                    && self.scan_again(&transaction, tenant, file).await?.is_some()
            }
            Some(_) => {
                let waiting = held(&[SCAN_PENDING]).await?;
                if waiting {
                    record_scan(&transaction, file, SCAN_FAILED).await?;
                }
                waiting
            }
        };
        transaction.commit().await?;
        Ok(settled)
    }
}

/// Khoá mọi bản giữ của file `file` theo ID, trước một lệnh sửa nhiều bản: mọi lệnh sửa chứng cứ khoá theo cùng thứ tự nên không khoá chéo
/// nhau trên Postgres (một `UPDATE` khoá theo thứ tự nó gặp dòng). Lượt gộp khách thì không cần: hai khách đang đóng băng, không ai khác ghi.
async fn lock_held(transaction: &TenantTx, file: Uuid) -> Result<(), Error> {
    let held = transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
    held.order_asc(EvidenceRow::ID).for_update().all().await.map(drop)
}

/// Trong `transaction` ghi kết quả quét `status` của file `file`: chứng cứ chép từ nó là cùng nội dung nên mang cùng kết quả,
/// sạch hay nhiễm. Quét hỏng thì không nói gì về nội dung: chỉ bản còn chờ quét mới đổi.
pub(crate) async fn record_scan(
    transaction: &TenantTx,
    file: Uuid,
    status: &str,
) -> Result<(), Error> {
    lock_held(transaction, file).await?;
    let mut update = transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file));
    if status == SCAN_FAILED {
        update = update.filter(EvidenceRow::SCAN_STATUS.eq(SCAN_PENDING.to_owned()));
    }
    update.exec().await.map(drop)
}

/// Kết quả `status` của lần quét `scan_id` của nội dung file `file` không ghi được vào dòng file. Dòng còn đó thì đây là kết quả của một lần quét
/// cũ: không làm gì. Dòng đã mất thì chỉ còn các bản giữ: nhiễm áp cho mọi bản, vì cùng một nội dung; sạch hay quét hỏng chỉ cho bản đang chờ
/// đúng lần quét này. Bản quét hỏng vẫn nhận kết quả sạch của lần nó đã chờ: job được chạy lại (`autoxide jobs retry`).
pub(crate) async fn scanned_alone(
    transaction: &TenantTx,
    file: Uuid,
    scan_id: Uuid,
    status: &str,
) -> Result<(), Error> {
    let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
    if row.exists().await? {
        return Ok(());
    }
    if status == SCAN_INFECTED {
        return record_scan(transaction, file, status).await;
    }
    lock_held(transaction, file).await?;
    let from = if status == SCAN_CLEAN { &UNRESOLVED[..] } else { &[SCAN_PENDING][..] };
    transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file))
        .filter(EvidenceRow::SCAN_ID.eq(Some(scan_id)))
        .filter(EvidenceRow::SCAN_STATUS.is_in(from.iter().map(|status| (*status).to_owned())))
        .exec()
        .await
        .map(drop)
}

/// Trong `transaction`: chứng cứ chưa rõ kết quả của file `file` chờ lần quét `scan_id` vừa xin cho chính file.
pub(crate) async fn await_scan(
    transaction: &TenantTx,
    file: Uuid,
    scan_id: Uuid,
) -> Result<(), Error> {
    lock_held(transaction, file).await?;
    transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_ID, Some(scan_id))
        .filter(EvidenceRow::FILE_ID.eq(file))
        .filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)))
        .exec()
        .await
        .map(drop)
}

/// Tách / gộp khách, trong transaction ở khách `side`: job quét đi theo dòng file, nên không biết chứng cứ chưa rõ kết quả còn job của nó hay
/// không; và kết quả sạch của lần quét xin trước lượt gộp không nói gì về điều khách kia biết. Bỏ mã lần quét: file gốc có ở đây thì kết quả
/// của nó đi theo, không thì lượt dọn kế tiếp xếp một lần quét mới cho bản chờ quét, còn bản quét hỏng chờ người quản lý.
pub(crate) async fn await_new_scans(side: &TenantTx) -> Result<(), Error> {
    side.update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_ID, None::<Uuid>)
        .filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)))
        .exec()
        .await
        .map(drop)
}

/// Trong `files`, những ID không còn dòng file nào ở khách này, mỗi ID một lần.
async fn without_file(
    transaction: &TenantTx,
    files: impl IntoIterator<Item = Uuid>,
) -> Result<BTreeSet<Uuid>, Error> {
    let mut lone: BTreeSet<Uuid> = files.into_iter().collect();
    let there = transaction.find::<FileRow>().with_deleted();
    let there = there.filter(FileRow::ID.is_in(lone.iter().copied())).select((FileRow::ID,));
    for (id,) in there.all().await? {
        lone.remove(&id);
    }
    Ok(lone)
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
