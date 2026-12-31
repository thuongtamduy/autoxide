//! Cài đặt `Storage` (kernel): hai nơi lưu — thư mục trên ổ đĩa (`local.rs`) và S3 hay dịch vụ tương thích
//! S3 (`s3.rs`, qua `rusty-s3`; thay `object_store`).

mod local;
mod s3;

use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::unstable::storage::{
    DownloadHeaders, KeyPage, ObjectInfo, PresignedDownload, PresignedUpload, Storage,
    StoragePlace, StoredFile, UploadConstraints, UploadedPart,
};

use self::local::LocalStore;
pub(crate) use self::local::abandoned::Abandoned;
use self::s3::S3Store;
use crate::config::Backend;

pub(crate) struct ObjectStorage {
    backend: Place,
    /// Thêm vào đầu mọi khoá trong bucket (thư mục con), chỉ với S3.
    prefix: Option<String>,
    /// Nơi lưu cho sổ bên xử lý (không có khoá).
    place: StoragePlace,
}

/// Nơi lưu của `backend` cho sổ bên xử lý: ổ đĩa của máy chủ, hay dịch vụ (Amazon S3 / tên máy của dịch vụ
/// S3-compatible, vùng, nước). Tên máy lấy bằng trình phân tích URL — không bao giờ mang `user:pass@`.
pub(crate) fn place_of(backend: &Backend) -> StoragePlace {
    match backend {
        Backend::Local { .. } => StoragePlace::Disk,
        Backend::S3(s3) => StoragePlace::Service {
            name: match &s3.endpoint {
                None => "Amazon S3".to_owned(),
                // Chỉ nhận tên có dấu chấm, IP hay `localhost`: khoá dán nhầm vào chỗ tên máy
                // (`https://sk-abc/def@s3.example.com`) không lọt vào sổ.
                Some(endpoint) => url::Url::parse(endpoint)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
                    .filter(|host| {
                        host.contains('.') || host.starts_with('[') || host == "localhost"
                    })
                    .unwrap_or_else(|| "S3-compatible storage".to_owned()),
            },
            region: Some(s3.region.clone()).filter(|region| !region.is_empty()),
            country: s3.country.clone(),
        },
    }
}

enum Place {
    Local(LocalStore),
    S3(S3Store),
}

impl ObjectStorage {
    /// Mở nơi lưu theo cấu hình. Thư mục cục bộ chưa có thì được tạo khi ghi file đầu
    /// tiên (khởi động không tạo gì).
    pub(crate) fn open(backend: &Backend) -> Result<Self, Error> {
        match backend {
            Backend::Local { dir } => {
                let absolute = std::path::absolute(dir).map_err(|error| {
                    Error::internal(format!("file directory {}: {error}", dir.display()))
                })?;
                Ok(ObjectStorage {
                    backend: Place::Local(LocalStore::new(absolute)),
                    prefix: None,
                    place: place_of(backend),
                })
            }
            Backend::S3(s3) => Ok(ObjectStorage {
                backend: Place::S3(S3Store::open(s3)?),
                prefix: s3.prefix.clone().filter(|prefix| !prefix.is_empty()),
                place: place_of(backend),
            }),
        }
    }

    /// Xoá thứ một tiến trình chết giữa lúc ghi để lại ở nơi lưu, cũ hơn `grace` ([`local`]). S3 không có gì như vậy: nội dung
    /// ghi dở không thành object, phần của multipart upload do luật vòng đời của bucket dọn.
    pub(crate) async fn remove_abandoned(
        &self,
        grace: std::time::Duration,
    ) -> Result<Abandoned, Error> {
        match &self.backend {
            Place::Local(local) => local.remove_abandoned(grace).await,
            Place::S3(_) => Ok(Abandoned::default()),
        }
    }

    /// Khoá đã kiểm (chỉ chữ, số, `-`, `_`, `.`, các đoạn nối bằng `/`, không `.` hay `..`).
    fn checked(key: &str) -> Result<&str, Error> {
        let valid = !key.is_empty()
            && key.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            });
        if valid { Ok(key) } else { Err(Error::internal(format!("invalid storage key `{key}`"))) }
    }

    /// Tên đối tượng trong bucket của khoá `key` (thêm tiền tố nếu có).
    fn object(&self, key: &str) -> Result<String, Error> {
        let key = Self::checked(key)?;
        Ok(match &self.prefix {
            Some(prefix) => format!("{prefix}/{key}"),
            None => key.to_owned(),
        })
    }

    /// Khoá của mọi file trong thư mục `directory` (rỗng: mọi file), theo thứ tự tên.
    async fn list_under(&self, directory: &str) -> Result<Vec<String>, Error> {
        match &self.backend {
            Place::Local(local) => local.list_under(directory).await,
            Place::S3(s3) => {
                // Liệt kê theo thư mục (kết thúc bằng `/`): `media` không lẫn `media2/…`.
                let full: Vec<&str> = [self.prefix.as_deref().unwrap_or_default(), directory]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect();
                let listed = if full.is_empty() {
                    s3.list("").await?
                } else {
                    s3.list(&format!("{}/", full.join("/"))).await?
                };
                let start = self.prefix.as_ref().map_or(0, |prefix| prefix.len() + 1);
                Ok(listed
                    .into_iter()
                    .filter_map(|object| object.get(start..).map(str::to_owned))
                    .filter(|key| !key.is_empty())
                    .collect())
            }
        }
    }
}

#[autoxide_kernel::async_trait]
impl Storage for ObjectStorage {
    fn place(&self) -> Option<StoragePlace> {
        Some(self.place.clone())
    }

    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(local) => local.put(&object, content).await,
            Place::S3(s3) => s3.put(&object, content).await,
        }
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(local) => local.get(&object).await,
            Place::S3(s3) => s3.get(&object).await,
        }
    }

    async fn get_range(
        &self,
        key: &str,
        range: std::ops::Range<u64>,
    ) -> Result<Option<StoredFile>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(local) => local.get_range(&object, range).await,
            Place::S3(s3) => s3.get_range(&object, range).await,
        }
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.list_under("").await
    }

    async fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, Error> {
        // Liệt kê thư mục chứa `prefix` rồi lọc tiếp (`media/ab` → thư mục `media`).
        let directory = prefix.rsplit_once('/').map_or("", |(directory, _)| directory);
        let mut keys = self.list_under(directory).await?;
        keys.retain(|key| key.starts_with(prefix));
        Ok(keys)
    }

    async fn list_keys(
        &self,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<KeyPage, Error> {
        let limit = limit.max(1);
        let (keys, more) = match &self.backend {
            Place::Local(local) => local.list_page(prefix, after, limit).await?,
            Place::S3(s3) => {
                // Tên đối tượng trong bucket có thêm tiền tố của nơi lưu; khoá trả về thì bỏ tiền tố đó.
                let lead = self.prefix.as_ref().map_or_else(String::new, |own| format!("{own}/"));
                let object_after = after.map(|after| format!("{lead}{after}"));
                let (objects, more) = s3
                    .list_page(&format!("{lead}{prefix}"), object_after.as_deref(), limit)
                    .await?;
                let keys = objects
                    .into_iter()
                    .filter_map(|object| object.strip_prefix(&lead).map(str::to_owned))
                    .filter(|key| !key.is_empty())
                    .collect();
                (keys, more)
            }
        };
        let next = if more { keys.last().cloned() } else { None };
        Ok(KeyPage::new(keys, next))
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(local) => local.delete(&object).await,
            Place::S3(s3) => s3.delete(&object).await,
        }
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(local) => local.head(&object).await,
            Place::S3(s3) => s3.head(&object).await,
        }
    }

    /// Link tải thẳng: chỉ S3 cấp được; ổ đĩa trả `None` (module `files` cấp link của chính máy chủ).
    async fn presign_upload(
        &self,
        key: &str,
        constraints: &UploadConstraints,
        ttl: std::time::Duration,
    ) -> Result<Option<PresignedUpload>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Ok(None),
            Place::S3(s3) => s3.presign_upload(&object, constraints, ttl).await.map(Some),
        }
    }

    /// Link tải xuống thẳng: chỉ S3 cấp được; ổ đĩa trả `None` (module `files` cấp link của chính máy chủ).
    async fn presign_download(
        &self,
        key: &str,
        headers: &DownloadHeaders,
        ttl: std::time::Duration,
    ) -> Result<Option<PresignedDownload>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Ok(None),
            Place::S3(s3) => s3.presign_download(&object, headers, ttl).await.map(Some),
        }
    }

    async fn create_multipart_upload(
        &self,
        key: &str,
        content_type: &str,
    ) -> Result<Option<String>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Ok(None),
            Place::S3(s3) => s3.create_multipart_upload(&object, content_type).await.map(Some),
        }
    }

    async fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        number: u32,
        size: u64,
        ttl: std::time::Duration,
    ) -> Result<Option<PresignedUpload>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Ok(None),
            Place::S3(s3) => {
                s3.presign_upload_part(&object, upload_id, number, size, ttl).await.map(Some)
            }
        }
    }

    async fn list_upload_parts(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<Option<Vec<UploadedPart>>, Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Err(Error::internal("disk storage has no multipart uploads")),
            Place::S3(s3) => s3.list_upload_parts(&object, upload_id).await,
        }
    }

    async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[UploadedPart],
    ) -> Result<(), Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Err(Error::internal("disk storage has no multipart uploads")),
            Place::S3(s3) => s3.complete_multipart_upload(&object, upload_id, parts).await,
        }
    }

    async fn abort_multipart_upload(&self, key: &str, upload_id: &str) -> Result<(), Error> {
        let object = self.object(key)?;
        match &self.backend {
            Place::Local(_) => Ok(()),
            Place::S3(s3) => s3.abort_multipart_upload(&object, upload_id).await,
        }
    }
}
