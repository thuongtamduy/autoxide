//! Tải xuống: nội dung một file (hay một ảnh thu nhỏ của nó), cả file hay từng đoạn (`range.rs`), qua ba cửa cùng
//! một đường [`FileService::serve`]:
//!
//! - `GET /api/v1/files/{id}/content`: người đã đăng nhập (`files.upload` file của mình, `files.manage` mọi file);
//! - link tải ký sẵn có hạn ngắn (`GET /api/v1/files/{id}/download-url`): nơi lưu cấp được link (S3, R2…) thì client
//!   tải thẳng từ đó, không qua máy chủ (S3 tự xử lý `Range`); ổ đĩa thì link trỏ về
//!   `GET /api/v1/files/{id}/download?token=…` của chính máy chủ — với client y như nhau, như đường tải lên;
//! - link chia sẻ công khai (`share.rs`);
//! - địa chỉ công khai (`public.rs`).
//!
//! Đường nào người chưa đăng nhập mở được (ba đường sau) thì ảnh được phát bản đã bỏ metadata, vì trong đó có nơi chụp
//! (`cleaned.rs`, [`Copy::Cleaned`]); người có quyền tải trong hệ thống nhận đúng từng byte.
//!
//! Cửa nào cũng chỉ cho file đã quét sạch hay không quét (`scan::ensure_downloadable`), đọc trạng thái mới nhất.
//!
//! Token link về máy chủ = `<hạn, giây Unix>-<HMAC-SHA256, hex>` kèm tiền tố khách (`link_token`), HMAC ký (file, cỡ
//! ảnh thu nhỏ, hạn) bằng khoá RIÊNG của khách cho việc này: không đổi sang file, cỡ, hạn hay khách khác được. Không
//! thu hồi được (như link ký sẵn của S3), nên hạn ngắn (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, mặc định 5 phút); file
//! vào thùng rác hay bị cách ly thì link về máy chủ thôi tải được ngay (kiểm lúc tải), link S3 thì tới hết hạn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Disposition;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::link_token;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::content_disposition;
use autoxide_kernel::unstable::storage::{DownloadHeaders, Storage as _};
use hmac::Mac as _;
use std::sync::Arc;
use uuid::Uuid;

use crate::api::OpenedFile;
use crate::cleaned::{Plan, Reader};
use crate::entity::{FileRow, VariantRow};
use crate::range::{RangeRequest, Wanted};
use crate::service::{FileRecord, FileService, file_not_found};

/// Nhãn của khoá ký link tải xuống (mỗi khách một khoá).
const PURPOSE: &str = "files.download_link";

/// Link tải xuống về máy chủ mang khách của nó: mở từ đâu cũng đúng khách.
pub(crate) const DOWNLOAD_LINK_REASON: CrossTenant = CrossTenant::new(
    "files.download_link",
    "A download address for disk storage carries its tenant, like a presigned S3 link: whoever holds it \
     downloads the file without signing in, from wherever they call, until it expires.",
);

/// Thứ được gửi: file gốc hay một ảnh thu nhỏ.
pub(crate) struct Served {
    pub content_type: String,
    /// Tên gửi trong `Content-Disposition`.
    pub name: String,
    pub size: u64,
    pub etag: String,
    /// Khoá ở nơi lưu của khách.
    pub key: String,
    /// Bản sạch của nội dung ở `key` ([`Copy::Cleaned`]); `size` và `etag` là của bản này. `None`: gửi đúng nội dung đó.
    pub cleaned: Option<Arc<Plan>>,
}

/// Bản nào của file gốc được gửi (ảnh thu nhỏ luôn sạch: nó được mã hoá lại từ điểm ảnh).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Copy {
    /// Đúng từng byte đã tải lên: cho người có quyền tải file trong hệ thống.
    Original,
    /// Ảnh đã bỏ metadata, cho mọi đường mà người chưa đăng nhập (hay chưa được xem file) mở được.
    Cleaned,
}

/// Một lần tải xuống: file, thứ được gửi, phần client muốn và nội dung phần đó (`None` khi `Unsatisfiable`).
pub(crate) struct Download {
    pub file: FileRecord,
    pub served: Served,
    pub wanted: Wanted,
    pub content: Option<ByteStream>,
}

/// Một link tải xuống có hạn.
pub(crate) struct DownloadLink {
    pub url: String,
    pub expires_at: Timestamp,
}

impl FileService {
    /// Nội dung file `id` (hay ảnh thu nhỏ cỡ `variant`) cho người gọi. `unchanged(etag)` trả `true` (client đã có
    /// đúng bản này, `If-None-Match`) thì trả `None` mà KHÔNG mở nội dung — với S3, mở là một lần GET tính tiền.
    /// `range.head` (request `HEAD`): kiểm và chọn phần gửi như `GET` nhưng không mở nội dung (chỉ header).
    pub(crate) async fn download(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        variant: Option<u32>,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        let file = self.latest(tenant, principal, id).await?;
        self.serve(tenant, file, variant, Copy::Original, range, unchanged).await
    }

    /// File `id` người gọi được xem, đọc bản MỚI NHẤT: quyết định cho tải dựa trên trạng thái quét mới nhất (bản sao
    /// đọc trễ có thể còn `clean` của trước một lần quét lại ra nhiễm).
    pub(crate) async fn latest(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        let file =
            tenant.db().read_latest().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        crate::service::visible(principal, file, id)
    }

    /// Phần chung của mọi cửa tải xuống: [`prepare`](Self::prepare) rồi [`open`](Self::open) — trừ `HEAD` (`range.head`):
    /// chỉ header, không mở nội dung.
    pub(crate) async fn serve(
        &self,
        tenant: &TenantContext,
        file: FileRecord,
        variant: Option<u32>,
        copy: Copy,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        match self.prepare(tenant, file, variant, copy, range, unchanged).await? {
            Some(prepared) if range.head => Ok(Some(prepared)),
            Some(prepared) => self.open(tenant, prepared).await.map(Some),
            None => Ok(None),
        }
    }

    /// `file` (đã kiểm quyền) phải tải được; chọn thứ gửi và phần gửi, chưa mở nội dung. `None`: client đã có đúng
    /// bản này (`unchanged`).
    pub(crate) async fn prepare(
        &self,
        tenant: &TenantContext,
        file: FileRecord,
        variant: Option<u32>,
        copy: Copy,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        // Chưa quét sạch thì không ai tải được, kể cả người quản lý (trước cả 304: không xác nhận bản đã có là tốt).
        crate::scan::ensure_downloadable(&file)?;
        let mut served = self.served(tenant, &file, variant).await?;
        let cleaned = copy == Copy::Cleaned
            && variant.is_none()
            && crate::cleaned::may_hold_location(&file.content_type);
        if cleaned {
            served.etag = crate::cleaned::etag(&file);
        }
        // Bản sạch suy ra hoàn toàn từ nội dung gốc nên phiên bản của nó cũng vậy: client đã có thì khỏi đọc nội dung.
        if unchanged(&served.etag) {
            return Ok(None);
        }
        if cleaned && let Some(plan) = self.cleaned(tenant, &file).await? {
            served.size = plan.size();
            served.cleaned = Some(plan);
        }
        let wanted = range.resolve(&served.etag, served.size);
        Ok(Some(Download { file, served, wanted, content: None }))
    }

    /// Mở nội dung của phần `prepared.wanted` (khoảng ngoài file: không mở gì).
    pub(crate) async fn open(
        &self,
        tenant: &TenantContext,
        mut prepared: Download,
    ) -> Result<Download, Error> {
        let store = self.store(tenant);
        let key = &prepared.served.key;
        if let Some(plan) = &prepared.served.cleaned {
            let part = match prepared.wanted {
                Wanted::Whole => 0..plan.size(),
                Wanted::Part { start, end } => start..end,
                Wanted::Unsatisfiable => return Ok(prepared),
            };
            let size = u64::try_from(prepared.file.size).map_err(Error::internal)?;
            let source = Reader::stored(store, key.clone(), size);
            prepared.content = Some(plan.clone().stream(source, part));
            return Ok(prepared);
        }
        let stored = match prepared.wanted {
            Wanted::Whole => store.get(key).await?,
            Wanted::Part { start, end } => store.get_range(key, start..end).await?,
            Wanted::Unsatisfiable => return Ok(prepared),
        };
        let stored = stored.ok_or_else(|| {
            // Có dòng mà không có nội dung: nơi lưu bị đổi từ bên ngoài.
            Error::internal(format!(
                "the content of file {} is missing from storage",
                prepared.file.id
            ))
        })?;
        prepared.content = Some(stored.content);
        Ok(prepared)
    }

    /// Cả nội dung bản `copy` của `file` (đã kiểm quyền; phải tải được) cho module khác đọc; cỡ và SHA-256 trả ra là của đúng
    /// nội dung đó.
    pub(crate) async fn open_copy(
        &self,
        tenant: &TenantContext,
        file: FileRecord,
        copy: Copy,
    ) -> Result<OpenedFile, Error> {
        let id = file.id;
        let whole = RangeRequest::default();
        let download = self.serve(tenant, file, None, copy, &whole, |_| false).await?;
        let download = download.ok_or_else(|| file_not_found(id))?;
        let content = download.content.ok_or_else(|| file_not_found(id))?;
        let mut opened = crate::service::info(&download.file);
        if let Some(plan) = &download.served.cleaned {
            opened.size = plan.size();
            opened.sha256 = self.cleaned_sha256(tenant, &download.file, plan).await?;
        }
        Ok(OpenedFile::new(opened, content))
    }

    /// File gốc, hay ảnh thu nhỏ cỡ `variant` của nó (đọc bản mới nhất); chưa có ảnh cỡ đó thì
    /// `files.variant_not_found`.
    async fn served(
        &self,
        tenant: &TenantContext,
        file: &FileRecord,
        variant: Option<u32>,
    ) -> Result<Served, Error> {
        let Some(size) = variant else {
            return Ok(Served {
                content_type: file.content_type.clone(),
                name: file.name.clone(),
                size: u64::try_from(file.size).map_err(Error::internal)?,
                etag: file.etag(),
                key: file.storage_key(),
                cleaned: None,
            });
        };
        let row = tenant
            .db()
            .read_latest()
            .find::<VariantRow>()
            .filter(VariantRow::FILE_ID.eq(file.id))
            .filter(VariantRow::SIZE.eq(i64::from(size)))
            .one()
            .await?
            .ok_or_else(|| variant_not_found(file.id, size))?;
        Ok(Served {
            name: crate::variants::variant_name(&file.name, &row),
            size: u64::try_from(row.bytes).map_err(Error::internal)?,
            etag: format!("\"{}\"", row.sha256),
            key: row.storage_key(),
            content_type: row.content_type,
            cleaned: None,
        })
    }

    /// Link tải file `id` (hay ảnh thu nhỏ cỡ `variant`) không cần đăng nhập, có hạn ngắn: link ký sẵn của nơi lưu
    /// nếu nó cấp được, không thì link về máy chủ này. Cùng quyền với tải xuống. Ai có link cũng mở được nên ảnh mang
    /// metadata đi qua máy chủ này để được phát bản sạch: link của nơi lưu chỉ trỏ được vào bản gốc.
    pub(crate) async fn download_url(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        variant: Option<u32>,
    ) -> Result<DownloadLink, Error> {
        let file = self.latest(tenant, principal, id).await?;
        crate::scan::ensure_downloadable(&file)?;
        let served = self.served(tenant, &file, variant).await?;
        let ttl = self.link_limits.download_ttl;
        let original = variant.is_some()
            || match self.cleaned(tenant, &file).await? {
                None => true,
                Some(plan) => plan.is_whole(served.size),
            };
        // Nơi lưu không gửi được `nosniff` / CSP như máy chủ: loại có thể chạy trong trình duyệt (HTML, SVG, XML…) đi
        // dưới loại trung tính, chỉ loại an toàn (ảnh raster, PDF, âm thanh, video, chữ thường) giữ loại thật.
        let headers = DownloadHeaders::new(
            storage_safe_type(&served.content_type),
            content_disposition(Disposition::Attachment, &served.name),
        );
        if original
            && let Some(link) =
                self.store(tenant).presign_download(&served.key, &headers, ttl).await?
        {
            return Ok(DownloadLink { url: link.url, expires_at: link.expires_at });
        }
        let issued = Timestamp::now();
        let expires =
            issued.as_unix_seconds() + i64::try_from(ttl.as_secs()).map_err(Error::internal)?;
        let mac = self.download_mac(tenant, id, variant, expires).await?;
        let raw = format!("{expires}-{}", crate::uploads::hex(&mac));
        let token = link_token(tenant, &raw);
        let variant = variant.map_or_else(String::new, |size| format!("variant={size}&"));
        let path = format!("/api/v1/files/{id}/download?{variant}token={token}");
        let url = match self.links.public_url.base() {
            Ok(base) => format!("{base}{path}"),
            Err(_) => path,
        };
        let expires_at = Timestamp::from_unix_seconds(expires)
            .ok_or_else(|| Error::internal("the download link lifetime is out of range"))?;
        Ok(DownloadLink { url, expires_at })
    }

    /// Tải bằng link về máy chủ: `raw` (token đã bỏ tiền tố khách) phải đúng chữ ký (so sánh thời gian hằng) cho file
    /// `id`, cỡ `variant` ở khách `tenant`, rồi mới xét hạn; file phải còn sống và tải được.
    pub(crate) async fn download_by_link(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        variant: Option<u32>,
        raw: &str,
        range: &RangeRequest,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        let (expires, signature) = raw.split_once('-').ok_or_else(|| link_invalid(id))?;
        let expires: i64 = expires.parse().map_err(|_| link_invalid(id))?;
        let signature = crate::uploads::parse_sha256(signature).ok_or_else(|| link_invalid(id))?;
        if !self.verify_keyed(tenant, PURPOSE, &message(id, variant, expires), &signature).await? {
            return Err(link_invalid(id));
        }
        if Timestamp::now().as_unix_seconds() > expires {
            return Err(link_expired(id));
        }
        let file =
            tenant.db().read_latest().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        let file = file.ok_or_else(|| file_not_found(id))?;
        self.serve(tenant, file, variant, Copy::Cleaned, range, unchanged).await
    }

    async fn download_mac(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        variant: Option<u32>,
        expires: i64,
    ) -> Result<[u8; 32], Error> {
        let mut mac = self.keyed_mac(tenant, PURPOSE).await?;
        mac.update(&message(id, variant, expires));
        Ok(mac.finalize().into_bytes().into())
    }
}

/// Loại gửi kèm link tải thẳng từ nơi lưu: loại thật nếu trình duyệt không chạy được nó, không thì
/// `application/octet-stream`.
fn storage_safe_type(content_type: &str) -> String {
    let safe = matches!(
        content_type,
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "application/pdf"
            | "text/plain"
    ) || content_type.starts_with("audio/")
        || content_type.starts_with("video/");
    if safe { content_type.to_owned() } else { "application/octet-stream".to_owned() }
}

/// Thứ được ký: file, cỡ ảnh thu nhỏ (0: file gốc), hạn — ngăn bằng byte 0.
fn message(id: Uuid, variant: Option<u32>, expires: i64) -> Vec<u8> {
    format!("{id}\0{}\0{expires}", variant.unwrap_or(0)).into_bytes()
}

pub(crate) fn variant_not_found(id: Uuid, size: u32) -> Error {
    Error::not_found(
        "files.variant_not_found",
        "File `{id}` has no thumbnail of size {size}. See `GET /api/v1/files/{id}/variants` for the sizes it has.",
    )
    .with_param("id", id)
    .with_param("size", size)
}

/// Token sai, của file / cỡ / khách khác: cùng một câu trả lời, không để lộ file nào tồn tại.
pub(crate) fn link_invalid(id: Uuid) -> Error {
    Error::forbidden(
        "files.download_link_invalid",
        "This download address is not valid. Get a fresh one with `GET /api/v1/files/{id}/download-url`.",
    )
    .with_param("id", id)
}

fn link_expired(id: Uuid) -> Error {
    Error::forbidden(
        "files.download_link_expired",
        "This download address has expired. Get a fresh one with `GET /api/v1/files/{id}/download-url`.",
    )
    .with_param("id", id)
}

#[cfg(test)]
impl FileService {
    /// Phần `raw` của token link tải file `id` với hạn `expires` (giây Unix) — để test dựng link hết hạn.
    pub(crate) async fn signed_download_raw(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        variant: Option<u32>,
        expires: i64,
    ) -> Result<String, Error> {
        let mac = self.download_mac(tenant, id, variant, expires).await?;
        Ok(format!("{expires}-{}", crate::uploads::hex(&mac)))
    }
}

#[cfg(test)]
#[path = "downloads_tests.rs"]
mod tests;
