//! Gộp khách: hai khách có thể biết khác nhau về cùng một nội dung (mỗi khách quét bản của mình từ sau lượt tách), mà dòng khách nhận đã
//! có thì thắng dòng cùng ID vừa tới. Nên mọi điều hai bên biết về một file, ở dòng file hay ở bản giữ làm chứng cứ, được gom lại rồi áp cho
//! mọi bản ở khách nhận:
//!
//! - có bên báo nhiễm: file vào khu cách ly, mọi bản giữ bị chặn;
//! - không ai báo nhiễm, nhưng có bên chưa rõ (chờ quét, quét hỏng) mà bản khác đang mở: đóng hết và quét lại. Bên chưa rõ có thể đã từng
//!   báo nhiễm rồi được yêu cầu quét lại: dòng không còn nhớ, nên không để kết quả sạch của bên kia thắng;
//! - mỗi bên chờ một lần quét khác nhau: không biết lần nào được xin sau, nên bỏ cả hai và quét lại;
//! - một bên quét hỏng, bên kia còn chờ quét: cũng quét lại, vì có bên đang chờ kết quả. Mọi bản đều quét hỏng thì để yên: người quản lý quyết.
//!
//! Lượt quét lại do job của khách bị gộp vừa sang hay lượt dọn mỗi giờ xếp (`FileService::settle_waiting`): bước gộp của kernel không có
//! `TenantContext` để xếp job. Máy chủ đã gỡ máy quét cũng vậy: job bỏ cuộc và file thành `scan_failed`.

use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{
    EvidenceRow, FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED,
};

/// Điều khách bị gộp biết về nội dung của file `file`, từ một dòng của nó.
pub(crate) struct Known {
    pub file: Uuid,
    pub status: String,
    /// Lần quét mà dòng này chờ.
    pub scan: Option<Uuid>,
    /// Lý do và lúc quét, chỉ dùng khi dòng này bị báo nhiễm: không thì là của một lần quét sạch hay hỏng.
    pub threat: Option<String>,
    pub scanned_at: Option<Timestamp>,
}

impl Known {
    pub(crate) fn of_file(file: &FileRow) -> Self {
        Known {
            file: file.id,
            status: file.scan_status.clone(),
            scan: file.scan_id,
            threat: file.scan_threat.clone(),
            scanned_at: file.scanned_at,
        }
    }

    /// Bản giữ không nhớ tên virus hay lúc quét.
    pub(crate) fn of_evidence(row: &EvidenceRow) -> Self {
        Known {
            file: row.file_id,
            status: row.scan_status.clone(),
            scan: row.scan_id,
            threat: None,
            scanned_at: None,
        }
    }
}

/// Trong transaction ở khách nhận, sau khi mọi dòng đã sang: áp luật ở đầu file cho các file mà `known` nhắc tới.
pub(crate) async fn agree(receiving: &TenantTx, known: Vec<Known>) -> Result<(), Error> {
    let mut by_file: BTreeMap<Uuid, Vec<Known>> = BTreeMap::new();
    for one in known {
        by_file.entry(one.file).or_default().push(one);
    }
    let ids = || by_file.keys().copied();
    let files = receiving.find::<FileRow>().with_deleted().filter(FileRow::ID.is_in(ids()));
    let files: HashMap<Uuid, FileRow> =
        files.all().await?.into_iter().map(|file| (file.id, file)).collect();
    let held = receiving.find::<EvidenceRow>().filter(EvidenceRow::FILE_ID.is_in(ids()));
    let held: Vec<(Uuid, String)> =
        held.select((EvidenceRow::FILE_ID, EvidenceRow::SCAN_STATUS)).all().await?;
    for (id, known) in by_file {
        let file = files.get(&id);
        let any = |wanted: &[&str]| {
            known
                .iter()
                .map(|one| one.status.as_str())
                .chain(file.map(|file| file.scan_status.as_str()))
                .chain(held.iter().filter(|(of, _)| *of == id).map(|(_, status)| status.as_str()))
                .any(|status| wanted.contains(&status))
        };
        let two_scans = file.is_some_and(|file| {
            let waits = |one: &Known| one.status == SCAN_PENDING && one.scan != file.scan_id;
            file.scan_status == SCAN_PENDING && known.iter().any(waits)
        });
        if any(&[SCAN_INFECTED]) {
            let infected = known.into_iter().filter(|one| one.status == SCAN_INFECTED);
            // Dòng file biết tên virus, bản giữ thì không.
            let told = infected.max_by_key(|one| one.threat.is_some());
            let (threat, at) = told.map_or((None, None), |one| (one.threat, one.scanned_at));
            super::quarantine(receiving, id, threat, at).await?;
        } else if any(&[SCAN_PENDING, SCAN_FAILED]) && any(&[SCAN_CLEAN, SCAN_UNSCANNED])
            || any(&[SCAN_PENDING]) && any(&[SCAN_FAILED])
            || two_scans
        {
            close_until_scanned(receiving, id, two_scans).await?;
        }
    }
    Ok(())
}

/// File `id` (nếu còn dòng) và mọi bản giữ của nó về chờ quét. File không có mã lần quét, vì chưa ai xếp job cho nó
/// (`FileService::settle_waiting`), trừ khi nó chờ sẵn một lần quét và không phải `anew`.
async fn close_until_scanned(receiving: &TenantTx, id: Uuid, anew: bool) -> Result<(), Error> {
    let file = Cond::all().with(FileRow::ID.eq(id));
    let file =
        if anew { file } else { file.with(FileRow::SCAN_STATUS.ne(SCAN_PENDING.to_owned())) };
    receiving
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::SCAN_STATUS, SCAN_PENDING.to_owned())
        .set(FileRow::SCAN_THREAT, None::<String>)
        .set(FileRow::SCANNED_AT, None::<Timestamp>)
        .set(FileRow::SCAN_ID, None::<Uuid>)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(file)
        .exec()
        .await?;
    receiving
        .update::<EvidenceRow>()
        .set(EvidenceRow::SCAN_STATUS, SCAN_PENDING.to_owned())
        .filter(EvidenceRow::FILE_ID.eq(id))
        .exec()
        .await
        .map(drop)
}
