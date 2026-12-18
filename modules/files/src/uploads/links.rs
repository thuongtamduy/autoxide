//! Đích tải về chính máy chủ này, khi nơi lưu (ổ đĩa) không cấp được link ký sẵn: link
//! `PUT /api/v1/files/uploads/{id}/parts/{number}?token=…` — với client y như link ký sẵn của S3: có hạn, không cần
//! đăng nhập, gửi đúng header đã cho.
//!
//! Token = `<hạn, giây Unix>-<HMAC-SHA256, hex>`, và tiền tố khách của kernel (`t<khách>.`, `link_token`) cho khách
//! khác khách mặc định: link mở từ đâu cũng tìm ra khách. HMAC ký (lượt, số phần, cỡ đúng của phần, hạn) bằng khoá
//! RIÊNG của khách cho việc này (`SecretKey::derive_for`; kiểm bằng mọi khoá còn giữ, `verification_keys_for`, nên link
//! cấp trước khi đổi khoá gốc vẫn dùng được tới hạn): token không đổi sang lượt, phần, cỡ, hạn khác được, và token
//! của khách A ghép tiền tố khách B thì không mở được ở B. Sai hay hết hạn đều trả `403` như S3.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::public_url::PublicUrl;
use autoxide_kernel::unstable::tenancy::link_token;
use hmac::{Hmac, KeyInit, Mac as _};
use sha2::Sha256;

use super::{Target, part_length};
use crate::entity::UploadRow;
use crate::service::FileService;

/// Nhãn của khoá ký link tải (mỗi khách một khoá).
const PURPOSE: &str = "files.upload_link";

/// Link tải về máy chủ mang khách của nó: request tới từ đâu (tên miền chính, không header khách) cũng mở đúng khách.
pub(crate) const LINK_REASON: CrossTenant = CrossTenant::new(
    "files.upload_link",
    "An upload address for disk storage carries its tenant, like a presigned S3 link: the client sends \
     the content there without signing in, from wherever it calls.",
);

/// Thứ cần để ký và kiểm link tải về máy chủ.
#[derive(Clone, Default)]
pub(crate) struct Links {
    /// Khoá gốc của kernel; `None` chỉ trong test không cần link về máy chủ.
    pub secrets: Option<Arc<SecretKey>>,
    /// Địa chỉ công khai của API (`AUTOXIDE_HTTP_PUBLIC_URL`): có thì link tuyệt đối, không thì link tương đối
    /// (`/api/v1/…`, client ghép với địa chỉ nó đang gọi).
    pub public_url: PublicUrl,
}

impl FileService {
    /// Đích về máy chủ này cho phần `number` của `upload`.
    pub(crate) async fn server_target(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        number: u64,
    ) -> Result<Target, Error> {
        let issued = Timestamp::now();
        let ttl = self.link_ttl(issued, upload.expires_at);
        let ttl_secs = i64::try_from(ttl.as_secs()).map_err(Error::internal)?;
        let expires = issued.as_unix_seconds() + ttl_secs;
        let size = part_length(upload, number);
        let mac = self.link_mac(tenant, upload, number, size, expires).await?;
        let raw = format!("{expires}-{}", super::hex(&mac));
        let token = link_token(tenant, &raw);
        let path = format!("/api/v1/files/uploads/{}/parts/{number}?token={token}", upload.id);
        let url = match self.links.public_url.base() {
            Ok(base) => format!("{base}{path}"),
            Err(_) => path,
        };
        let expires_at = Timestamp::from_unix_seconds(expires)
            .ok_or_else(|| Error::internal("the upload link lifetime is out of range"))?;
        Ok(Target {
            method: "PUT".to_owned(),
            url,
            headers: vec![("content-length".to_owned(), size.to_string())],
            expires_at,
        })
    }

    /// Kiểm phần `raw` của token (đã bỏ tiền tố khách) cho phần `number` của `upload` ở khách `tenant`: đúng chữ ký
    /// (so sánh thời gian hằng) rồi mới xét hạn.
    pub(crate) async fn check_link(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        number: u64,
        raw: &str,
    ) -> Result<(), Error> {
        let id = upload.id;
        let (expires, signature) = raw.split_once('-').ok_or_else(|| link_invalid(id))?;
        let expires: i64 = expires.parse().map_err(|_| link_invalid(id))?;
        let signature = super::parse_sha256(signature).ok_or_else(|| link_invalid(id))?;
        let size = part_length(upload, number);
        let signed = message(upload, number, size, expires);
        if !self.verify_keyed(tenant, PURPOSE, &signed, &signature).await? {
            return Err(link_invalid(id));
        }
        if Timestamp::now().as_unix_seconds() > expires {
            return Err(link_expired(id));
        }
        Ok(())
    }

    /// Phần `raw` của token cho phần `number` của `upload` với hạn `expires` (giây Unix) — để test dựng link hết hạn.
    #[cfg(test)]
    pub(crate) async fn signed_raw(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        number: u64,
        expires: i64,
    ) -> Result<String, Error> {
        let size = part_length(upload, number);
        let mac = self.link_mac(tenant, upload, number, size, expires).await?;
        Ok(format!("{expires}-{}", super::hex(&mac)))
    }

    async fn link_mac(
        &self,
        tenant: &TenantContext,
        upload: &UploadRow,
        number: u64,
        size: u64,
        expires: i64,
    ) -> Result<[u8; 32], Error> {
        let mut mac = self.keyed_mac(tenant, PURPOSE).await?;
        mac.update(&message(upload, number, size, expires));
        Ok(mac.finalize().into_bytes().into())
    }

    /// HMAC-SHA256 theo khoá HIỆN TẠI riêng của khách `tenant` cho việc `purpose` (link tải lên, link tải xuống): để ký.
    pub(crate) async fn keyed_mac(
        &self,
        tenant: &TenantContext,
        purpose: &str,
    ) -> Result<Hmac<Sha256>, Error> {
        let key = self.secrets()?.derive_for(tenant.id(), purpose).await?;
        hmac(&key)
    }

    /// `signature` có phải HMAC-SHA256 của `message` theo một khoá của khách `tenant` cho việc `purpose` không: khoá
    /// hiện tại, rồi khoá dẫn từ khoá gốc cũ (`AUTOXIDE_SECRET_KEY_PREVIOUS`, khoá tự sinh còn trong database) — link
    /// cấp trước khi đổi khoá gốc vẫn dùng được tới hạn của nó, trong lúc khoá cũ còn được giữ. So sánh thời gian hằng.
    pub(crate) async fn verify_keyed(
        &self,
        tenant: &TenantContext,
        purpose: &str,
        message: &[u8],
        signature: &[u8],
    ) -> Result<bool, Error> {
        for key in self.secrets()?.verification_keys_for(tenant.id(), purpose).await? {
            let mut mac = hmac(&key)?;
            mac.update(message);
            if mac.verify_slice(signature).is_ok() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn secrets(&self) -> Result<&SecretKey, Error> {
        self.links
            .secrets
            .as_deref()
            .ok_or_else(|| Error::internal("links to this server need the kernel's secret key"))
    }
}

fn hmac(key: &[u8; 32]) -> Result<Hmac<Sha256>, Error> {
    <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))
}

/// Thứ được ký: lượt, số phần, cỡ, hạn — ngăn bằng byte 0 để không ghép hai bộ khác nhau thành cùng một chuỗi.
fn message(upload: &UploadRow, number: u64, size: u64, expires: i64) -> Vec<u8> {
    format!("{}\0{number}\0{size}\0{expires}", upload.id).into_bytes()
}

/// Token sai, của lượt / phần / khách khác, hay lượt không có: cùng một câu trả lời, không để lộ lượt nào tồn tại.
pub(crate) fn link_invalid(id: uuid::Uuid) -> Error {
    Error::forbidden(
        "files.upload_link_invalid",
        "This upload address is not valid. Get a fresh one with `GET /api/v1/files/uploads/{id}/parts`.",
    )
    .with_param("id", id)
}

fn link_expired(id: uuid::Uuid) -> Error {
    Error::forbidden(
        "files.upload_link_expired",
        "This upload address has expired. Get a fresh one with `GET /api/v1/files/uploads/{id}/parts`.",
    )
    .with_param("id", id)
}
