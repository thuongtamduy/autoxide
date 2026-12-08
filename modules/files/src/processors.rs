//! Bên xử lý dữ liệu (G22 mục 5): file người dùng tải lên (ảnh, tài liệu, có thể chứa dữ liệu cá nhân) lưu ở S3 là
//! gửi cho nhà cung cấp lưu trữ. Lưu trên ổ đĩa của máy chủ thì không có bên nhận nào.
//!
//! Chỉ khai nơi lưu chung (`AUTOXIDE_FILES_S3_*`): khách trên placement có nơi lưu riêng vẫn thấy nơi lưu chung —
//! khai thừa (chặt hơn) chứ không thiếu; khách khai lại nước qua `compliance` nếu cần.

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;

use crate::config::{Backend, FilesConfig};

pub(crate) struct FileProcessors(Option<Processor>);

impl FileProcessors {
    pub(crate) fn new(config: &FilesConfig) -> Self {
        FileProcessors(match &config.backend {
            Backend::Local { .. } => None,
            Backend::S3(s3) => {
                // Tên máy của dịch vụ S3-compatible, hay "Amazon S3 (<vùng>)"; không bao giờ có khoá.
                let name = match &s3.endpoint {
                    Some(endpoint) => endpoint
                        .split_once("://")
                        .map_or(endpoint.as_str(), |(_, rest)| rest)
                        .split(['/', ':'])
                        .next()
                        .unwrap_or("S3")
                        .to_owned(),
                    None => format!("Amazon S3 ({})", s3.region),
                };
                Some(
                    Processor::new("files.storage", name, ProcessorService::Storage)
                        .data([data_kind::IMAGE, data_kind::FREE_TEXT])
                        .subjects(["customers", "staff"])
                        .country(s3.country.as_deref()),
                )
            }
        })
    }
}

#[autoxide_kernel::async_trait]
impl DataProcessors for FileProcessors {
    async fn processors(&self, _tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        Ok(self.0.clone().into_iter().collect())
    }
}
