//! Đính kèm: file của module `files`, chỉ giữ ID trong hàng đợi; đọc qua trait công khai `autoxide_files::api::Files`
//! (không đọc bảng của `files`), bằng QUYỀN CỦA NGƯỜI GỬI (`Mail::on_behalf_of`).
//!
//! Bất biến:
//! - Người gửi chỉ đính kèm được file chính họ xem được; không xem được thì lỗi như file không tồn tại
//!   (`mail.attachment_not_found`) — không lộ file của người khác có hay không.
//! - Quyền được kiểm HAI lần: lúc xếp hàng và lúc gửi, bằng cơ chế chung của kernel (`PrincipalSnapshot::recheck`):
//!   bản chụp lúc xếp hàng thu hẹp theo quyền HIỆN TẠI của người đó — quyền bị thu hồi giữa chừng thì thư thất bại,
//!   quyền được nới sau đó không tới thư. Tài khoản xoá / khoá: thư thất bại `access_revoked`; key / OAuth đã thu hồi: `credential_revoked`.
//! - Đóng khi không chắc: không có bộ xác thực (module tài khoản), bản chụp của khách khác hay người đi vào từ khách khác
//!   → lúc xếp hàng coi như không xem được; lúc gửi thì `access_revoked`.
//! - Đọc nội dung file NGOÀI transaction ghi (luật: transaction ghi không làm IO dài).
//! - Tên file đặt trong header đã làm sạch (không ký tự điều khiển, không xuống dòng, không dấu nháy); Content-Type
//!   không đọc được thì `application/octet-stream`.

use autoxide_files::api::{FileInfo, Files};
use autoxide_kernel::access::{Principal, PrincipalSnapshot};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::module::Later;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::{
    ACCESS_REVOKED, Authenticator, CREDENTIAL_REVOKED, PERMISSION_REVOKED, PermissionCatalog,
    Rights,
};
use futures_util::StreamExt as _;
use uuid::Uuid;

use crate::config::Limits;

/// Mã lỗi khi đính kèm không đọc được lúc gửi (ghi vào `failure` của nhật ký thư).
pub(crate) const UNAVAILABLE: &str = "mail.attachment_unavailable";

/// Một file đã đọc, sẵn để đặt vào thư.
pub(crate) struct Loaded {
    pub(crate) name: String,
    pub(crate) content_type: String,
    pub(crate) bytes: Vec<u8>,
}

/// Lỗi lúc gửi: vĩnh viễn (thư thất bại, không thử lại) hay tạm thời (job thử lại).
pub(crate) enum LoadError {
    Permanent(Error),
    Temporary(Error),
}

pub(crate) struct Attachments {
    files: Later<dyn Files>,
    authenticator: Later<dyn Authenticator>,
    permissions: PermissionCatalog,
    limits: Limits,
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found(
        "mail.attachment_not_found",
        "There is no file `{id}` to attach, or you may not view it.",
    )
    .with_param("id", id.to_string())
}

fn unavailable() -> Error {
    Error::unavailable(
        "mail.attachments_unavailable",
        "Attachments need the `files` module, which is not running on this server.",
    )
}

impl Attachments {
    pub(crate) fn new(
        files: Later<dyn Files>,
        authenticator: Later<dyn Authenticator>,
        permissions: PermissionCatalog,
        limits: Limits,
    ) -> Self {
        Attachments { files, authenticator, permissions, limits }
    }

    /// Người gửi với quyền HIỆN TẠI, không rộng hơn bản chụp `snapshot` — cơ chế chung của kernel cho việc chạy sau thay
    /// người dùng (`PrincipalSnapshot::recheck`): người không còn (xoá, khoá), key / grant đã thu hồi, bản chụp của khách
    /// khác hay người đi vào từ khách khác, không có bộ xác thực → lỗi `access_revoked` / `credential_revoked`.
    async fn caller(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
    ) -> Result<Principal, Error> {
        let authenticator = self.authenticator.get()?;
        snapshot
            .recheck(tenant, authenticator.as_deref(), &self.permissions, Rights::Acting, &[])
            .await
    }

    /// Lúc xếp hàng: mọi file tồn tại và người gửi xem được, tổng dung lượng trong giới hạn. Trả lỗi đầu tiên gặp
    /// (không xem được → `mail.attachment_not_found`), hay mọi lỗi giới hạn một lần.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        let files = self.files.get()?.ok_or_else(unavailable)?;
        // Lúc xếp hàng: người gửi không kiểm lại được thì như không xem được file (không lộ file có tồn tại không).
        let caller = match self.caller(tenant, snapshot).await {
            Ok(caller) => caller,
            Err(error) if revoked(&error) => {
                return Err(ids.first().map_or_else(unavailable, |id| not_found(*id)));
            }
            Err(error) => return Err(error),
        };
        let mut total: u64 = 0;
        for id in ids {
            let info = files.find(tenant, &caller, *id).await.map_err(|error| hide(error, *id))?;
            total = total.saturating_add(info.size);
        }
        if total > self.limits.attachment_bytes {
            return Err(Error::validation(vec![
                FieldError::new("attachments", "too_large", "must be at most {max} bytes together")
                    .with_param("max", self.limits.attachment_bytes),
            ]));
        }
        Ok(())
    }

    /// Lúc gửi: đọc mọi file bằng quyền hiện tại của người gửi. File đã xoá, không còn xem được, người gửi không còn,
    /// file nhiễm virus hay vượt giới hạn: lỗi vĩnh viễn. File chưa quét xong hay kho lưu lỗi: lỗi tạm thời.
    pub(crate) async fn load(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
        ids: &[Uuid],
    ) -> Result<Vec<Loaded>, LoadError> {
        let files = match self.files.get() {
            Ok(Some(files)) => files,
            Ok(None) => return Err(LoadError::Permanent(unavailable())),
            Err(error) => return Err(LoadError::Temporary(error)),
        };
        // Lúc gửi: người gửi không còn được gửi (`access_revoked`) thì thư thất bại với chính mã đó.
        let caller = match self.caller(tenant, snapshot).await {
            Ok(caller) => caller,
            Err(error) if revoked(&error) => return Err(LoadError::Permanent(error)),
            Err(error) => return Err(LoadError::Temporary(error)),
        };
        // Giới hạn đọc lại theo cấu hình HIỆN TẠI: người vận hành hạ giới hạn khi thư còn trong hàng thì thư vượt mức
        // không đi.
        if ids.len() > self.limits.attachments {
            return Err(LoadError::Permanent(Error::validation(vec![
                FieldError::new("attachments", "too_many", "must name at most {max} files")
                    .with_param("max", self.limits.attachments),
            ])));
        }
        let mut loaded = Vec::with_capacity(ids.len());
        let mut total: u64 = 0;
        for id in ids {
            let opened =
                files.open(tenant, &caller, *id).await.map_err(|error| classify(error, *id))?;
            let info = opened.info.clone();
            let bytes =
                read_capped(opened.content, self.limits.attachment_bytes.saturating_sub(total))
                    .await
                    .map_err(LoadError::Temporary)?
                    .ok_or_else(|| LoadError::Permanent(too_large(self.limits.attachment_bytes)))?;
            total = total.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            loaded.push(Loaded { name: file_name(&info), content_type: info.content_type, bytes });
        }
        Ok(loaded)
    }
}

/// Lỗi của `PrincipalSnapshot::recheck` nói người gửi không còn được hành động thay (không phải lỗi tạm).
pub(crate) fn revoked(error: &Error) -> bool {
    matches!(error.code(), ACCESS_REVOKED | CREDENTIAL_REVOKED | PERMISSION_REVOKED)
}

fn too_large(max: u64) -> Error {
    Error::validation(vec![
        FieldError::new("attachments", "too_large", "must be at most {max} bytes together")
            .with_param("max", max),
    ])
}

/// Lỗi "không có / không xem được / không có quyền" của `files` thành MỘT lỗi của mail: không lộ file có tồn tại không,
/// không nhắc module khác.
fn hide(error: Error, id: Uuid) -> Error {
    if denied(&error) { not_found(id) } else { error }
}

fn denied(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::Forbidden | ErrorKind::Gone | ErrorKind::Unauthenticated
    )
}

/// File không còn, không xem được, nhiễm virus hay quét hỏng: gửi lại vô ích. Còn lại (chưa quét xong, kho lưu lỗi):
/// thử lại sau.
fn classify(error: Error, id: Uuid) -> LoadError {
    if denied(&error) {
        return LoadError::Permanent(not_found(id));
    }
    match error.code() {
        "files.infected" | "files.scan_failed" => LoadError::Permanent(error),
        _ => LoadError::Temporary(error),
    }
}

/// Đọc hết luồng, tối đa `max` byte; `None` khi vượt.
async fn read_capped(
    mut stream: autoxide_kernel::unstable::storage::ByteStream,
    max: u64,
) -> Result<Option<Vec<u8>>, Error> {
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if u64::try_from(bytes.len() + chunk.len()).unwrap_or(u64::MAX) > max {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

/// Tên file an toàn cho header: bỏ ký tự điều khiển (gồm xuống dòng), dấu nháy, `\`, `/`; tối đa 200 ký tự; rỗng thì
/// `attachment`. Tên của `files` vốn đã kiểm, đây là lớp chặn thứ hai chống chèn header qua tên file.
pub(crate) fn safe_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '/' | '<' | '>'))
        .take(200)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() { "attachment".to_owned() } else { trimmed.to_owned() }
}

fn file_name(info: &FileInfo) -> String {
    safe_name(&info.name)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn ten_file_khong_chen_duoc_header() {
        assert_eq!(safe_name("bao-cao.pdf"), "bao-cao.pdf");
        assert_eq!(safe_name("a\r\nBcc: eve@example.com.pdf"), "aBcc: eve@example.com.pdf");
        assert_eq!(safe_name("\"x\".txt"), "x.txt");
        assert_eq!(safe_name("  \n "), "attachment");
        assert_eq!(safe_name(&"x".repeat(300)).len(), 200);
    }

    #[test]
    fn phan_loai_loi_khi_gui() {
        let gone = Error::not_found("files.file_not_found", "x");
        assert!(
            matches!(classify(gone, Uuid::nil()), LoadError::Permanent(error) if error.code() == "mail.attachment_not_found")
        );
        let pending = Error::conflict("files.scan_pending", "x");
        assert!(matches!(classify(pending, Uuid::nil()), LoadError::Temporary(_)));
    }
}
