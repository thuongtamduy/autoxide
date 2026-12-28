//! Quét virus chứng cứ (`evidence.rs`). File gốc còn thì mỗi kết quả quét của nó đi theo mọi bản giữ; file gốc đã mất thì job quét
//! chính nội dung một bản giữ, và kết quả áp cho mọi bản: cùng một nội dung.

use std::collections::BTreeSet;

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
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
            .select((EvidenceRow::ID, EvidenceRow::FILE_ID))
            .all()
            .await?;
        let lone = without_file(transaction, rows.iter().map(|(_, file)| *file)).await?;
        let mine = rows.iter().filter(|(_, file)| lone.contains(file)).map(|(id, _)| *id);
        transaction
            .update::<EvidenceRow>()
            .set(EvidenceRow::SCAN_STATUS, SCAN_PENDING.to_owned())
            .filter(EvidenceRow::ID.is_in(mine))
            .filter(EvidenceRow::SCAN_STATUS.eq(status.to_owned()))
            .exec()
            .await?;
        for file in lone {
            self.queue_evidence_scan(transaction, tenant, file).await?;
        }
        Ok(rows.last().filter(|_| rows.len() as u64 == limit).map(|(id, _)| *id))
    }

    /// Trên database của `sweep` (mọi khách), xếp lượt quét cho thứ chưa rõ kết quả mà không lượt quét nào sẽ tới ([`settle_waiting`]):
    ///
    /// - file chờ quét mà chưa ai xếp job (đóng lại lúc gộp khách, `scan/merge.rs`);
    /// - chứng cứ chưa rõ ([`UNRESOLVED`]) mà file gốc có mặt với một kết quả khác, hay file gốc không có ở khách này và bản giữ có từ trước
    ///   `before`: job quét của nó đã mất (tách / gộp khách chép job theo dòng file, tiến trình chết). Job đó có thể còn: quét thừa một lần
    ///   thì vô hại.
    ///
    /// [`settle_waiting`]: Self::settle_waiting
    pub(crate) async fn sweep_unscanned(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
        before: Timestamp,
    ) -> Result<Swept, Error> {
        let mut swept = Swept::default();
        self.sweep_unasked_files(tenants, sweep, &mut swept).await?;
        self.sweep_waiting_evidence(tenants, sweep, before, &mut swept).await?;
        Ok(swept)
    }

    /// Trong `transaction`: file `file` không còn dòng mà có bản giữ chưa rõ kết quả thì xếp job quét chính bản giữ.
    pub(crate) async fn scan_evidence_again(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        file: Uuid,
    ) -> Result<(), Error> {
        let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
        let waiting = transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
        let waiting = waiting.filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)));
        if row.exists().await? || !waiting.exists().await? {
            return Ok(());
        }
        self.queue_evidence_scan(transaction, tenant, file).await
    }

    async fn sweep_unasked_files(
        &self,
        tenants: &TenantDirectory,
        sweep: &AllTenants<'_>,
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
                self.sweep_waiting(tenants, tenant, *file, swept).await;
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
        before: Timestamp,
        swept: &mut Swept,
    ) -> Result<(), Error> {
        let read = sweep.read_latest();
        let mut after = None;
        loop {
            // tenant-scope: job dọn tìm chứng cứ chờ quét của mọi khách trên database này. Không index: bảng nhỏ, mỗi giờ một lần.
            let waiting: Vec<(TenantKey, Uuid, Uuid, Timestamp, String)> = read
                .find::<EvidenceRow>()
                .filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)))
                .filter(super::past(after))
                .order_asc(EvidenceRow::ID)
                .order_asc(EvidenceRow::TENANT_ID)
                .select((
                    EvidenceRow::TENANT_ID,
                    EvidenceRow::ID,
                    EvidenceRow::FILE_ID,
                    EvidenceRow::CREATED_AT,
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
            for (tenant, id, file, held_at, status) in &waiting {
                after = Some((*tenant, *id));
                let there = files.iter().find(|(of, id, _)| of == tenant && id == file);
                let left_behind = match there {
                    Some((_, _, of_file)) => of_file != SCAN_PENDING && of_file != status,
                    // Quét hỏng thì chờ người quản lý quét lại.
                    None => status == SCAN_PENDING && *held_at < before,
                };
                if left_behind {
                    self.sweep_waiting(tenants, tenant, *file, swept).await;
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
        tenant: &TenantKey,
        file: Uuid,
        swept: &mut Swept,
    ) {
        let settled = async {
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            let Some(tenant) = open_to_sweep(tenants, tenant).await? else { return Ok(false) };
            self.settle_waiting(&tenant, file).await
        };
        if let Err(error) = swept.count(settled.await) {
            tracing::warn!(file_id = %file, error = %error, "cannot queue a virus scan nothing else asks for");
        }
    }

    /// File `file` chờ quét, hay chứng cứ của nó chưa rõ kết quả, thì có một lượt quét sẽ tới. File không còn dòng: quét bản giữ. File chưa ai
    /// xếp job, hay sạch / chưa từng quét trong lúc chứng cứ chưa rõ: quét lại chính file, chứng cứ chờ cùng và nhận cùng kết quả — kết quả cũ
    /// không mở chứng cứ, vì nó có thể đã bị báo nhiễm rồi được yêu cầu quét lại; file cũng không mở trong lúc đó, vì cùng một nội dung. Máy
    /// chủ không có máy quét thì để yên. `false`: không phải làm gì.
    pub(crate) async fn settle_waiting(
        &self,
        tenant: &TenantContext,
        file: Uuid,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng file trước chứng cứ, như lúc ghi kết quả quét.
        let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
        let row = row.for_update().one().await?;
        let waiting = transaction.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.eq(file));
        let waiting = waiting.filter(EvidenceRow::SCAN_STATUS.is_in(UNRESOLVED.map(str::to_owned)));
        let waiting = waiting.exists().await?;
        let settled = match row.as_ref().map(|row| row.scan_status.as_str()) {
            None if waiting => {
                self.queue_evidence_scan(&transaction, tenant, file).await?;
                true
            }
            Some(status @ (SCAN_INFECTED | SCAN_FAILED)) if waiting => {
                record_scan(&transaction, file, status).await?;
                true
            }
            Some(status) if self.scanning.is_some() => {
                let unasked = row.as_ref().is_some_and(|row| row.scan_id.is_none());
                let again = if status == SCAN_PENDING { unasked } else { waiting };
                again && self.scan_again(&transaction, tenant, file).await?.is_some()
            }
            _ => false,
        };
        transaction.commit().await?;
        Ok(settled)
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

/// Kết quả quét `status` của nội dung file `file` không ghi được vào dòng file. Dòng còn đó thì đây là kết quả của một lần quét cũ: không làm
/// gì. Dòng đã mất thì chỉ còn các bản giữ, cùng một nội dung: nhiễm áp cho mọi bản, sạch cho bản chưa rõ, quét hỏng cho bản đang chờ.
pub(crate) async fn scanned_alone(
    transaction: &TenantTx,
    file: Uuid,
    status: &str,
) -> Result<(), Error> {
    let row = transaction.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
    if row.exists().await? {
        return Ok(());
    }
    if status != SCAN_CLEAN {
        return record_scan(transaction, file, status).await;
    }
    // Kết quả này có thể cũ hơn của chứng cứ (mỗi khách quét một lần), nên sạch không xoá nhiễm: chỉ một lần quét lại thật làm việc đó
    // ([`record_scan`]).
    transaction
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, status.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(file))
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
