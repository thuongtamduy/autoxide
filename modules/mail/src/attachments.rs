//! Đính kèm: file của module `files`, chỉ giữ ID trong hàng đợi; đọc qua trait công khai `autoxide_files::api::Files`
//! (không đọc bảng của `files`), bằng QUYỀN CỦA NGƯỜI GỬI (`Mail::on_behalf_of`).
//!
//! Bất biến:
//! - Người gửi chỉ đính kèm được file chính họ xem được; không xem được thì lỗi như file không tồn tại
//!   (`mail.attachment_not_found`) — không lộ file của người khác có hay không.
//! - Quyền được kiểm HAI lần: lúc xếp hàng và lúc gửi, bằng cơ chế chung của kernel (`PrincipalSnapshot::recheck`):
//!   bản chụp lúc xếp hàng thu hẹp theo quyền HIỆN TẠI của người đó — quyền bị thu hồi giữa chừng thì thư thất bại,
//!   quyền được nới sau đó không tới thư. Tài khoản xoá / khoá: thư thất bại `actor_revoked`; key / OAuth đã thu hồi: `credential_revoked`.
//! - Đóng khi không chắc: không có bộ xác thực (module tài khoản), bản chụp của khách khác hay người đi vào từ khách khác
//!   → lúc xếp hàng coi như không xem được; lúc gửi thì `actor_revoked`.
//! - Thư đi ra ngoài nên ảnh đi kèm là bản đã bỏ metadata, trong đó có nơi chụp (`Files::open_cleaned`). Ảnh không bỏ được
//!   thì không bao giờ gửi bản gốc thay: từ chối lúc người gửi yêu cầu, thư đã nhận rồi thì thất bại, cùng mã
//!   [`LOCATION_NOT_REMOVABLE`].
//! - Nơi lưu file lỗi tạm (hay không trả lời) đúng lúc xếp hàng thì thư vẫn được nhận (cỡ tính theo file gốc); lúc gửi kiểm lại đủ, và thử lại
//!   tới khi đọc được hay hết lượt. Lỗi nào là tạm: một chỗ quyết, [`classify`].
//! - Đọc nội dung file NGOÀI transaction ghi (luật: transaction ghi không làm IO dài).
//! - Tên file đặt trong header đã làm sạch (không ký tự điều khiển, không xuống dòng, không dấu nháy); Content-Type
//!   không đọc được thì `application/octet-stream`.

use std::time::Duration;

use autoxide_files::api::{FileInfo, Files};
use autoxide_kernel::access::{
    ACTOR_REVOKED, CREDENTIAL_REVOKED, PERMISSION_REVOKED, Principal, PrincipalSnapshot, Recheck,
    Rights,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::module::Later;
use autoxide_kernel::tenancy::TenantContext;
use futures_util::StreamExt as _;
use uuid::Uuid;

use crate::config::Limits;

/// Mã lỗi khi đính kèm không đọc được lúc gửi (ghi vào `failure` của nhật ký thư).
pub(crate) const UNAVAILABLE: &str = "mail.attachment_unavailable";

/// Ảnh không bỏ được metadata nên không gửi: mã của lỗi, của ô `attachments[i]` trong lỗi đó, và `failure` của thư đã nhận.
pub(crate) const LOCATION_NOT_REMOVABLE: &str = "mail.attachment_location_not_removable";
/// Mã cùng việc của module `files`.
const FILES_NOT_REMOVABLE: &str = "files.location_not_removable";

/// Một file đã đọc, sẵn để đặt vào thư.
pub(crate) struct Loaded {
    pub(crate) name: String,
    pub(crate) content_type: String,
    pub(crate) bytes: Vec<u8>,
}

/// Lỗi khi đọc đính kèm: vĩnh viễn (lúc xếp hàng thì từ chối, lúc gửi thì thư thất bại, không thử lại) hay tạm thời (thư vẫn
/// được nhận, job thử lại).
pub(crate) enum LoadError {
    Permanent(Error),
    Temporary(Error),
}

pub(crate) struct Attachments {
    files: Later<dyn Files>,
    recheck: Recheck,
    limits: Limits,
    /// Lúc xếp hàng chờ nơi lưu chừng này.
    patience: Duration,
}

/// Nơi lưu treo thì không trả lỗi: chờ quá mức này coi như lỗi tạm. Ngắn hơn hẳn hạn của request (30 giây), để người yêu cầu
/// nhận được câu trả lời "đã nhận" chứ không phải quá hạn.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found(
        "mail.attachment_not_found",
        "There is no file `{id}` to attach, or you may not view it.",
    )
    .with_param("id", id.to_string())
}

/// Lỗi của thư có ảnh không bỏ được metadata; `fields`: mỗi ảnh một mục ([`not_removable`]).
fn refused(fields: Vec<FieldError>) -> Error {
    let error = Error::new(
        ErrorKind::Validation,
        // Viết thẳng, không qua hằng [`LOCATION_NOT_REMOVABLE`]: danh mục mã lỗi được đọc từ chỗ tạo lỗi.
        "mail.attachment_location_not_removable",
        "An attached image may record where it was taken, and that cannot be removed from it, so the mail is not \
         sent. `errors` names each such file.",
    );
    fields.into_iter().fold(error, Error::with_field)
}

/// Mỗi ô của danh sách nêu ảnh `id` (`indexes`) một mục lỗi: ảnh nêu hai lần thì phải sửa cả hai ô. `error`: lỗi
/// [`FILES_NOT_REMOVABLE`] của `files`, có loại và lý do.
fn not_removable(indexes: &[usize], id: Uuid, error: &Error) -> Vec<FieldError> {
    let param = |name: &str| {
        error.params().find(|(known, _)| *known == name).map(|(_, value)| value.to_owned())
    };
    let mut problems = Vec::new();
    for index in indexes {
        let problem = FieldError::new(
            format!("attachments[{index}]"),
            LOCATION_NOT_REMOVABLE,
            "image `{id}` ({type}) may record where it was taken, and that cannot be removed from this file ({reason}): save \
             it as JPEG, PNG, WebP or AVIF, upload that and attach it instead",
        )
        .with_param("id", id)
        .with_param("type", param("type").unwrap_or_default())
        .with_param("reason", param("reason").unwrap_or_default());
        problems.push(problem);
    }
    problems
}

/// Nơi lưu file không trả lời kịp ([`PATIENCE`]); không bao giờ tới người gọi, chỉ vào log.
fn silent() -> Error {
    Error::internal("the file storage did not answer in time")
}

fn unavailable() -> Error {
    Error::unavailable(
        "mail.attachments_unavailable",
        "Attachments need the `files` module, which is not running on this server.",
    )
}

impl Attachments {
    pub(crate) fn new(files: Later<dyn Files>, recheck: Recheck, limits: Limits) -> Self {
        Attachments { files, recheck, limits, patience: PATIENCE }
    }

    /// Chờ nơi lưu `patience`, để test không phải chờ thật.
    #[cfg(test)]
    pub(crate) fn waiting(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Người gửi với quyền HIỆN TẠI, không rộng hơn bản chụp `snapshot` — cơ chế chung của kernel cho việc chạy sau thay
    /// người dùng (`PrincipalSnapshot::recheck`): người không còn (xoá, khoá), key / grant đã thu hồi, bản chụp của khách
    /// khác hay người đi vào từ khách khác, không có bộ xác thực → lỗi `actor_revoked` / `credential_revoked`.
    async fn caller(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
    ) -> Result<Principal, Error> {
        snapshot.recheck(tenant, &self.recheck, Rights::Acting, &[]).await
    }

    /// Lúc xếp hàng: mọi file tồn tại và người gửi xem được, tổng dung lượng gửi đi trong giới hạn. Trả lỗi đầu tiên gặp
    /// (không xem được → `mail.attachment_not_found`), hay một lỗi nêu mọi ảnh không bỏ được metadata
    /// ([`LOCATION_NOT_REMOVABLE`]) và giới hạn bị vượt. File xem được mà nơi lưu đang lỗi không phải lý do từ chối.
    ///
    /// `named`: danh sách như bên gọi viết (`ids` là bản đã bỏ trùng), để lỗi trỏ đúng ô (mọi ô) của họ. `promised`: thư đã được nhận
    /// (`send_in`), không còn ai để từ chối: vượt giới hạn mà mới chỉ biết cỡ file gốc thì để lúc gửi quyết.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        snapshot: &PrincipalSnapshot,
        ids: &[Uuid],
        named: &[Uuid],
        promised: bool,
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
        let mut problems = Vec::new();
        let mut total: u64 = 0;
        let mut estimated = false;
        // Hỏi mọi file cùng lúc: một file mà nơi lưu im lặng không lấy mất phần chờ của file khác.
        let asked = ids.iter().map(|id| {
            tokio::time::timeout(self.patience, files.cleaned_size(tenant, &caller, *id))
        });
        let answers = futures_util::future::join_all(asked).await;
        for (id, answer) in ids.iter().zip(answers) {
            let size = match answer.unwrap_or_else(|_| Err(silent())) {
                Ok(size) => size,
                Err(error) => {
                    let at = named.iter().enumerate().filter(|(_, one)| *one == id);
                    let indexes: Vec<usize> = at.map(|(index, _)| index).collect();
                    match classify(error, &indexes, *id) {
                        LoadError::Permanent(error) if error.code() == LOCATION_NOT_REMOVABLE => {
                            problems.extend(error.fields().iter().cloned());
                            continue;
                        }
                        LoadError::Permanent(error) => return Err(error),
                        // Chưa tính được cỡ bản gửi đi: lấy cỡ file gốc. `find` kiểm lại quyền xem, và lỗi của chính database
                        // thì vẫn là lỗi: thư cũng không xếp hàng được.
                        LoadError::Temporary(error) => {
                            let found = files.find(tenant, &caller, *id).await;
                            let info = found.map_err(|error| hide(error, *id))?;
                            estimated = true;
                            tracing::warn!(file_id = %id, error = %error, "mail accepted before its attachment could be read");
                            info.size
                        }
                    }
                }
            };
            total = total.saturating_add(size);
        }
        let undecided = promised && estimated;
        if total > self.limits.attachment_bytes
            && !undecided
            && !self.fits_as_uploaded(files.as_ref(), tenant, &caller, ids).await?
        {
            if problems.is_empty() {
                return Err(too_large(self.limits.attachment_bytes));
            }
            problems.push(too_large_field(self.limits.attachment_bytes));
        }
        if problems.is_empty() { Ok(()) } else { Err(refused(problems)) }
    }

    /// Các file đúng như lúc tải lên có vừa giới hạn không. Bỏ metadata đôi khi làm ảnh dài thêm vài byte (viết lại phần đầu,
    /// thêm dấu kết thúc bị thiếu): thư vừa giới hạn theo cỡ người gửi thấy thì vẫn đi.
    async fn fits_as_uploaded(
        &self,
        files: &dyn Files,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[Uuid],
    ) -> Result<bool, Error> {
        let mut total: u64 = 0;
        for id in ids {
            let info = files.find(tenant, caller, *id).await.map_err(|error| hide(error, *id))?;
            total = total.saturating_add(info.size);
        }
        Ok(total <= self.limits.attachment_bytes)
    }

    /// Lúc gửi: đọc mọi file bằng quyền hiện tại của người gửi. File đã xoá, không còn xem được, người gửi không còn,
    /// file nhiễm virus, ảnh không bỏ được metadata hay vượt giới hạn: lỗi vĩnh viễn. File chưa quét xong hay kho lưu lỗi:
    /// lỗi tạm thời.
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
        // Lúc gửi: người gửi không còn được gửi (`actor_revoked`) thì thư thất bại với chính mã đó.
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
        let mut oversized = false;
        for (index, id) in ids.iter().enumerate() {
            let opened = files
                .open_cleaned(tenant, &caller, *id)
                .await
                .map_err(|error| classify(error, &[index], *id))?;
            let info = opened.info;
            total = total.saturating_add(info.size);
            if total > self.limits.attachment_bytes && !oversized {
                // Lỗi ở đây là lỗi tạm: quyền đã kiểm ở trên.
                oversized = self
                    .fits_as_uploaded(files.as_ref(), tenant, &caller, ids)
                    .await
                    .map_err(LoadError::Temporary)?;
                if !oversized {
                    return Err(LoadError::Permanent(too_large(self.limits.attachment_bytes)));
                }
            }
            let bytes = read_capped(opened.content, info.size)
                .await
                .map_err(LoadError::Temporary)?
                .ok_or_else(|| {
                    let changed = "the content of an attached file is longer than recorded";
                    LoadError::Permanent(Error::internal(changed))
                })?;
            loaded.push(Loaded { name: file_name(&info), content_type: info.content_type, bytes });
        }
        Ok(loaded)
    }
}

/// Lỗi của `PrincipalSnapshot::recheck` nói người gửi không còn được hành động thay (không phải lỗi tạm).
pub(crate) fn revoked(error: &Error) -> bool {
    matches!(error.code(), ACTOR_REVOKED | CREDENTIAL_REVOKED | PERMISSION_REVOKED)
}

fn too_large(max: u64) -> Error {
    Error::validation(vec![too_large_field(max)])
}

fn too_large_field(max: u64) -> FieldError {
    FieldError::new("attachments", "too_large", "must be at most {max} bytes together")
        .with_param("max", max)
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

/// File `id`, nằm ở các ô `indexes`, không còn, không xem được, nhiễm virus, quét hỏng hay không bỏ được metadata: gửi lại vô ích. Còn lại
/// (chưa quét xong, kho lưu lỗi): thử lại sau.
fn classify(error: Error, indexes: &[usize], id: Uuid) -> LoadError {
    if denied(&error) {
        return LoadError::Permanent(not_found(id));
    }
    match error.code() {
        FILES_NOT_REMOVABLE => LoadError::Permanent(refused(not_removable(indexes, id, &error))),
        "files.infected" | "files.scan_failed" => LoadError::Permanent(error),
        _ => LoadError::Temporary(error),
    }
}

/// Đọc hết luồng, tối đa `max` byte; `None` khi vượt.
async fn read_capped(
    mut stream: autoxide_kernel::stream::ByteStream,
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
            matches!(classify(gone, &[0], Uuid::nil()), LoadError::Permanent(error) if error.code() == "mail.attachment_not_found")
        );
        let stuck = Error::conflict("files.location_not_removable", "x");
        assert!(
            matches!(classify(stuck, &[0], Uuid::nil()), LoadError::Permanent(error) if error.code() == LOCATION_NOT_REMOVABLE)
        );
        let pending = Error::conflict("files.scan_pending", "x");
        assert!(matches!(classify(pending, &[0], Uuid::nil()), LoadError::Temporary(_)));
    }
}
