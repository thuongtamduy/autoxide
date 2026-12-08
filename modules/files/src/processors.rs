//! Bên xử lý dữ liệu (G22 mục 5): file người dùng tải lên (ảnh, tài liệu, có thể chứa dữ liệu cá nhân) lưu ở S3 là
//! gửi cho nhà cung cấp lưu trữ. Lưu trên ổ đĩa của máy chủ thì không có bên nhận nào.
//!
//! Khai theo nơi lưu THẬT của khách: khách trên placement có kho riêng (`autoxide placement storage`) chỉ ghi vào kho
//! đó, nên khai kho đó — với nước của placement (người vận hành đặt bằng `autoxide placement country`; chưa đặt thì
//! `None`, tính như nước ngoài tới khi khách khai qua `compliance`). Kho chung chỉ khai cho khách không có kho riêng.

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;

use crate::config::Backend;

const PURPOSE: &str = "Keeping the files people upload (pictures, documents)";

pub(crate) struct FileProcessors {
    /// Kho chung khi là S3; `None`: ổ đĩa của máy chủ.
    shared: Option<Processor>,
    databases: DatabaseRegistry,
}

impl FileProcessors {
    pub(crate) fn new(backend: &Backend, databases: DatabaseRegistry) -> Self {
        let shared = match backend {
            Backend::Local { .. } => None,
            Backend::S3(s3) => {
                // Tên máy của dịch vụ S3-compatible, hay "Amazon S3 (<vùng>)"; không bao giờ có khoá hay
                // `user:pass@`.
                let name = match &s3.endpoint {
                    Some(endpoint) => host_of(endpoint).unwrap_or_else(|| "S3".to_owned()),
                    None => format!("Amazon S3 ({})", s3.region),
                };
                Some(
                    Processor::new("files.storage", name, ProcessorService::Storage)
                        .data([data_kind::IMAGE, data_kind::FREE_TEXT])
                        .subjects(["customers", "staff"])
                        .country(s3.country.as_deref())
                        .purpose(PURPOSE),
                )
            }
        };
        FileProcessors { shared, databases }
    }
}

/// Tên máy của `endpoint` (`https://user:pass@host:port/path` → `host`).
fn host_of(endpoint: &str) -> Option<String> {
    let rest = endpoint.split_once("://").map_or(endpoint, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[autoxide_kernel::async_trait]
impl DataProcessors for FileProcessors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        if tenant.own_storage().is_none() {
            return Ok(self.shared.clone().into_iter().collect());
        }
        let residency = self.databases.residency(tenant.id()).await?;
        Ok(vec![
            Processor::new(
                "files.storage",
                format!("file storage of placement `{}`", residency.placement),
                ProcessorService::Storage,
            )
            .data([data_kind::IMAGE, data_kind::FREE_TEXT])
            .subjects(["customers", "staff"])
            .country(residency.placement_country.as_deref())
            .purpose(PURPOSE),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn ten_may_khong_mang_thong_tin_dang_nhap() {
        assert_eq!(
            host_of("https://key:secret@S3.Example.com:9000/bucket").as_deref(),
            Some("s3.example.com")
        );
        assert_eq!(host_of("minio.local:9000").as_deref(), Some("minio.local"));
    }
}
