//! Bên xử lý dữ liệu: file người dùng tải lên (ảnh, tài liệu, có thể chứa dữ liệu cá nhân) lưu ở dịch
//! vụ lưu trữ (S3, dịch vụ S3-compatible) là gửi cho nhà cung cấp đó. Lưu trên ổ đĩa của máy chủ thì không có bên nhận.
//!
//! Khai theo nơi lưu THẬT của khách, đọc từ chính kho (`Storage::place`, không có khoá): khách trên placement có kho
//! riêng (`autoxide placement storage`) chỉ ghi vào kho đó, nên khai kho đó; không thì kho chung. Tên bên nhận gồm nhà
//! cung cấp và vùng: đổi kho (nhà cung cấp, tên máy, vùng) là đổi bên nhận, khai báo cũ của khách hết hiệu lực. Nước:
//! người vận hành khai (`AUTOXIDE_FILES_S3_COUNTRY`, `--s3-country`), không khai thì Amazon S3 tính `US`, dịch vụ
//! khác chưa biết (`None`, tính như nước ngoài).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{Storage, StoragePlace};

const PURPOSE: &str = "Keeping the files people upload (pictures, documents)";

pub(crate) struct FileProcessors {
    /// Kho chung (khách không có kho riêng).
    shared: Arc<dyn Storage>,
}

impl FileProcessors {
    pub(crate) fn new(shared: Arc<dyn Storage>) -> Self {
        FileProcessors { shared }
    }
}

/// Bên nhận của một kho: ổ đĩa của máy chủ → không có; dịch vụ → tên kèm vùng và nước; kho không tự mô tả được
/// (cài đặt khác của `Storage`) → bên chưa biết, nước chưa biết.
fn processor(place: Option<StoragePlace>) -> Option<Processor> {
    let (name, country) = match place {
        Some(StoragePlace::Disk) => return None,
        Some(StoragePlace::Service { name, region, country }) => {
            (region.map_or_else(|| name.clone(), |region| format!("{name} ({region})")), country)
        }
        // `StoragePlace` là `#[non_exhaustive]`: loại kernel thêm sau cũng tính như chưa biết.
        Some(_) | None => ("file storage (unknown)".to_owned(), None),
    };
    Some(
        Processor::new("files.storage", name, ProcessorService::Storage)
            .data([data_kind::IMAGE, data_kind::FREE_TEXT])
            .subjects(["customers", "staff"])
            .country(country.as_deref())
            .purpose(PURPOSE),
    )
}

#[autoxide_kernel::async_trait]
impl DataProcessors for FileProcessors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let store = tenant.own_storage().unwrap_or(&self.shared);
        Ok(processor(store.place()).into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Backend, S3Config};

    fn s3(endpoint: Option<&str>, region: &str, country: Option<&str>) -> Backend {
        Backend::S3(Box::new(S3Config {
            bucket: "files".to_owned(),
            prefix: None,
            region: region.to_owned(),
            endpoint: endpoint.map(str::to_owned),
            access_key_id: Some("key".to_owned()),
            secret_access_key: Some("secret".to_owned()),
            session_token: None,
            ambient: Default::default(),
            country: country.map(str::to_owned),
        }))
    }

    #[test]
    fn ten_ben_nhan_co_vung_khong_mang_thong_tin_dang_nhap() {
        let found = processor(Some(crate::store::place_of(&s3(
            Some("https://key:secret@S3.Example.com:9000/bucket"),
            "hn-1",
            None,
        ))))
        .unwrap();
        assert_eq!((found.name.as_str(), found.country), ("s3.example.com (hn-1)", None));
        // Cùng máy, đổi vùng: bên nhận khác.
        let moved = processor(Some(crate::store::place_of(&s3(
            Some("https://s3.example.com"),
            "sg-1",
            Some("SG"),
        ))))
        .unwrap();
        assert_eq!(
            (moved.name.as_str(), moved.country.as_deref()),
            ("s3.example.com (sg-1)", Some("SG"))
        );
        let pasted = processor(Some(crate::store::place_of(&s3(
            Some("https://sk-abc/def@s3.example.com"),
            "hn-1",
            None,
        ))))
        .unwrap();
        assert_eq!(pasted.name, "S3-compatible storage (hn-1)");
        assert!(processor(Some(StoragePlace::Disk)).is_none());
        assert!(processor(None).unwrap().country.is_none());
    }
}
