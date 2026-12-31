//! Đưa vào thùng rác và khôi phục nhiều file bằng một lệnh.
//!
//! - Mỗi file đi đúng hàm của lệnh đơn (`FileService::delete`, `restore`), trong transaction riêng: cùng quyền, cùng luật file đang
//!   phải giữ hay bị cách ly, cùng event. File này bị từ chối không cản file kia, và không khoá nhiều file cùng lúc nên hai lệnh
//!   hàng loạt chồng nhau không khoá chéo.
//! - Gọi lại an toàn, không cần `Idempotency-Key`: file đã ở trạng thái được đòi là "không đổi gì", không phải lỗi. Lệnh đứt giữa
//!   chừng (máy chủ chết, database lỗi) thì gửi lại y nguyên.
//! - Lỗi của riêng một file nằm ở dòng của nó. Lỗi của người gọi (thiếu quyền, phiên phải xác nhận lại) là lỗi của cả lệnh, xét
//!   TRƯỚC khi đụng file nào: client xác nhận rồi gửi lại một lần cho mọi file.
//! - Agent không phải chờ duyệt, như lệnh đơn: vào thùng rác thì khôi phục được. Xoá hẳn không có lệnh hàng loạt.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::FileRow;
use crate::service::{FileRecord, FileService, visible};

pub(crate) mod http;

/// Số ID tối đa của một lệnh.
pub(crate) const IDS_MAX: usize = 100;

const NOT_FOUND: &str = "files.file_not_found";

/// Trạng thái muốn có.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    ToTrash,
    OutOfTrash,
}

/// Kết quả của một file: `true` vừa đổi, `false` đã ở trạng thái đó từ trước; lỗi: file không đổi.
pub(crate) type Moved = (Uuid, Result<bool, Error>);

impl FileService {
    /// Đưa từng file trong `ids` tới trạng thái `to` (xem đầu file). Trả một kết quả mỗi ID, theo thứ tự gửi, bỏ ID trùng.
    pub(crate) async fn move_files(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
        to: Move,
    ) -> Result<Vec<Moved>, Error> {
        let mut wanted: Vec<Uuid> = Vec::new();
        for id in ids.iter().take(IDS_MAX + 1) {
            if !wanted.contains(id) {
                wanted.push(*id);
            }
        }
        if wanted.is_empty() || ids.len() > IDS_MAX {
            return Err(Error::validation(vec![
                FieldError::new("ids", "length", "must list 1 to {max} files")
                    .with_param("max", IDS_MAX),
            ]));
        }
        self.may_ask(tenant, principal, &wanted).await?;
        let mut moved = Vec::with_capacity(wanted.len());
        for id in wanted {
            let done = match to {
                Move::ToTrash => self.delete(tenant, principal, id).await,
                Move::OutOfTrash => self.restore(tenant, principal, id).await.map(drop),
            };
            let outcome = match done {
                Ok(()) => Ok(true),
                Err(error) if error.code() == NOT_FOUND => {
                    let there = self.is_there(tenant, principal, id, to).await?;
                    if there { Ok(false) } else { Err(error) }
                }
                // Lỗi của máy chủ không phải câu trả lời về file này: dừng, gọi lại làm nốt.
                Err(error) if error.kind().status() >= 500 => return Err(error),
                Err(error) => Err(error),
            };
            moved.push((id, outcome));
        }
        Ok(moved)
    }

    /// Người gọi dùng được lệnh này trên các file `ids`: mọi câu từ chối không phải "không có file này" là của cả lệnh.
    async fn may_ask(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let files = read.find::<FileRow>().with_deleted().filter(FileRow::ID.is_in(ids.to_vec()));
        let mut files: Vec<Option<FileRecord>> = files.all().await?.into_iter().map(Some).collect();
        // Không file nào có thật: vẫn xét quyền của người gọi.
        files.push(None);
        for file in files {
            let id = file.as_ref().map(|file| file.id).unwrap_or_default();
            if let Err(error) = visible(principal, file, id)
                && error.code() != NOT_FOUND
            {
                return Err(error);
            }
        }
        Ok(())
    }

    /// File `id`, mà người gọi xem được, đã ở trạng thái `to`.
    async fn is_there(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: Move,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let file = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await?;
        let trashed = to == Move::ToTrash;
        Ok(visible(principal, file, id).is_ok_and(|file| file.deleted_at.is_some() == trashed))
    }
}

#[cfg(test)]
mod tests;
