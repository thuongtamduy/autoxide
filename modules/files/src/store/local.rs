//! Nơi lưu trên ổ đĩa (thư mục `AUTOXIDE_FILES_DIR`), tự viết trên `tokio::fs`: mỗi
//! khoá là một file dưới thư mục gốc, thư mục con theo `/` của khoá.
//!
//! Ghi an toàn như S3: ghi vào file tạm cùng thư mục, `fsync`, rồi đổi tên — người đọc không bao giờ thấy file
//! ghi dở, mất điện không mất file đã báo là lưu xong. Ghi hỏng hay bị huỷ giữa chừng thì file tạm bị xoá; tiến trình chết
//! đột ngột thì file tạm còn lại, lượt dọn hằng ngày xoá ([`LocalStore::remove_abandoned`], `abandoned.rs`). Bên ghi giữ khoá
//! file (`flock`) từ lúc tạo tới sau khi đổi tên: khoá mất cùng tiến trình, nên file tạm còn khoá là đang được ghi.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::unstable::storage::{ObjectInfo, StoredFile};
use bytes::Bytes;
use futures_util::StreamExt as _;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

pub(super) mod abandoned;

/// Đọc file theo từng đoạn chừng này byte.
const CHUNK: usize = 64 * 1024;

/// Đuôi của file tạm khi đang ghi. Khoá chỉ có chữ, số, `-`, `_`, `.` nên không bao giờ trùng.
const STAGING_MARK: &str = "#staging-";

pub(super) struct LocalStore {
    root: PathBuf,
}

fn io_error(what: &str, error: std::io::Error) -> Error {
    Error::internal(format!("file storage: {what}: {error}"))
}

impl LocalStore {
    pub(super) fn new(root: PathBuf) -> Self {
        LocalStore { root }
    }

    fn path(&self, key: &str) -> PathBuf {
        // `key` đã được kiểm (chỉ chữ, số, `-`, `_`, `.`, không `..`): nối thẳng an toàn.
        key.split('/').fold(self.root.clone(), |path, part| path.join(part))
    }

    pub(super) async fn put(&self, key: &str, mut content: ByteStream) -> Result<u64, Error> {
        let path = self.path(key);
        let parent = path.parent().unwrap_or(&self.root).to_path_buf();
        let (staging, mut file) = stage(&path, &parent).await?;
        let mut written: u64 = 0;
        while let Some(chunk) = content.next().await {
            // Lỗi của luồng (vd quá lớn) trả lại nguyên vẹn; `staging` bị bỏ thì file tạm bị xoá.
            let chunk = chunk?;
            written += chunk.len() as u64;
            file.write_all(&chunk).await.map_err(|error| io_error("write", error))?;
        }
        file.sync_all().await.map_err(|error| io_error("sync", error))?;
        // Đóng file (nhả khoá) SAU khi đổi tên: nhả trước thì lượt dọn có thể xoá file tạm đúng lúc này.
        staging.commit(&path).await?;
        drop(file);
        // Đổi tên chỉ bền khi thư mục cha cũng được ghi xuống đĩa (POSIX). Windows không mở được thư mục:
        // bỏ qua ở đó.
        if let Ok(directory) = tokio::fs::File::open(&parent).await {
            let _ = directory.sync_all().await;
        }
        Ok(written)
    }

    pub(super) async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        let Some((file, size)) = self.open(key).await? else {
            return Ok(None);
        };
        Ok(Some(StoredFile::new(size, read_stream(file, size))))
    }

    pub(super) async fn get_range(
        &self,
        key: &str,
        range: std::ops::Range<u64>,
    ) -> Result<Option<StoredFile>, Error> {
        let Some((mut file, size)) = self.open(key).await? else {
            return Ok(None);
        };
        let end = range.end.min(size);
        let start = range.start.min(end);
        file.seek(SeekFrom::Start(start)).await.map_err(|error| io_error("seek", error))?;
        Ok(Some(StoredFile::new(end - start, read_stream(file, end - start))))
    }

    pub(super) async fn head(&self, key: &str) -> Result<Option<ObjectInfo>, Error> {
        match tokio::fs::metadata(self.path(key)).await {
            Ok(metadata) if metadata.is_file() => Ok(Some(ObjectInfo::new(metadata.len()))),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error("read metadata", error)),
        }
    }

    pub(super) async fn delete(&self, key: &str) -> Result<(), Error> {
        match tokio::fs::remove_file(self.path(key)).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error("delete", error)),
        }
    }

    /// Khoá của mọi file dưới thư mục `directory` của khoá (rỗng: mọi file), theo thứ tự tên.
    pub(super) async fn list_under(&self, directory: &str) -> Result<Vec<String>, Error> {
        let start = if directory.is_empty() { self.root.clone() } else { self.path(directory) };
        let mut keys = Vec::new();
        let mut pending = vec![(start, directory.to_owned())];
        // Duyệt bằng ngăn xếp thay vì đệ quy: hàm `async` đệ quy phải đóng hộp từng tầng.
        while let Some((dir, key_prefix)) = pending.pop() {
            let mut entries = match tokio::fs::read_dir(&dir).await {
                Ok(entries) => entries,
                // Thư mục chưa có (chưa ghi file nào): không có file.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error("list", error)),
            };
            while let Some(entry) =
                entries.next_entry().await.map_err(|error| io_error("list", error))?
            {
                let Ok(name) = entry.file_name().into_string() else { continue };
                if name.contains(STAGING_MARK) {
                    continue;
                }
                let key = if key_prefix.is_empty() { name } else { format!("{key_prefix}/{name}") };
                let kind = match entry.file_type().await {
                    Ok(kind) => kind,
                    // Vừa bị xoá (hay đổi tên) sau khi thư mục được đọc.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(io_error("list", error)),
                };
                if kind.is_dir() {
                    pending.push((entry.path(), key));
                } else if kind.is_file() {
                    keys.push(key);
                }
            }
        }
        keys.sort();
        Ok(keys)
    }

    /// Tối đa `limit` khoá bắt đầu bằng `prefix`, lớn hơn `after`, theo thứ tự tên; và `true` nếu còn khoá nữa.
    ///
    /// Duyệt cây thư mục từng mục một nhưng chỉ giữ `limit + 1` khoá nhỏ nhất đã gặp (đống tối đa `BinaryHeap`):
    /// bộ nhớ không phụ thuộc số file. Đổi lại mỗi trang duyệt lại cây — đĩa không có chỉ mục để nhảy tới `after`.
    pub(super) async fn list_page(
        &self,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<String>, bool), Error> {
        // Thư mục chứa `prefix` (`media/ab` → `media`): chỉ duyệt từ đó.
        let directory = prefix.rsplit_once('/').map_or("", |(directory, _)| directory);
        let start = if directory.is_empty() { self.root.clone() } else { self.path(directory) };
        let mut smallest: std::collections::BinaryHeap<String> =
            std::collections::BinaryHeap::new();
        let mut pending = vec![(start, directory.to_owned())];
        while let Some((dir, key_prefix)) = pending.pop() {
            let mut entries = match tokio::fs::read_dir(&dir).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error("list", error)),
            };
            while let Some(entry) =
                entries.next_entry().await.map_err(|error| io_error("list", error))?
            {
                let Ok(name) = entry.file_name().into_string() else { continue };
                if name.contains(STAGING_MARK) {
                    continue;
                }
                let key = if key_prefix.is_empty() { name } else { format!("{key_prefix}/{name}") };
                let kind = match entry.file_type().await {
                    Ok(kind) => kind,
                    // Vừa bị xoá (hay đổi tên) sau khi thư mục được đọc.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(io_error("list", error)),
                };
                if kind.is_dir() {
                    pending.push((entry.path(), key));
                } else if kind.is_file()
                    && key.starts_with(prefix)
                    && after.is_none_or(|after| key.as_str() > after)
                {
                    smallest.push(key);
                    if smallest.len() > limit + 1 {
                        smallest.pop();
                    }
                }
            }
        }
        let mut keys = smallest.into_sorted_vec();
        let more = keys.len() > limit;
        keys.truncate(limit);
        Ok((keys, more))
    }

    async fn open(&self, key: &str) -> Result<Option<(tokio::fs::File, u64)>, Error> {
        let file = match tokio::fs::File::open(self.path(key)).await {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("open", error)),
        };
        let metadata = file.metadata().await.map_err(|error| io_error("read metadata", error))?;
        if !metadata.is_file() {
            return Ok(None);
        }
        Ok(Some((file, metadata.len())))
    }
}

/// Tạo thư mục (và các thư mục cha còn thiếu) với quyền `0700` trên unix: chỉ người chạy máy chủ vào được. Quyền
/// đặt ngay lúc tạo (không `chmod` sau) nên không có khoảng hở nào thư mục mở cho người khác; thư mục đã có giữ nguyên.
/// Windows dùng quyền thừa kế của thư mục cha.
async fn create_directories(path: &Path) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).await
}

/// Số lần tạo lại thư mục khi nó biến mất ngay trước lúc tạo file.
const STAGE_ATTEMPTS: u32 = 5;

/// Tạo thư mục `parent` và file tạm của `path` trong đó. Lượt dọn chỉ xoá thư mục rỗng, có thể đúng giữa hai bước: tạo lại.
async fn stage(path: &Path, parent: &Path) -> Result<(Staging, tokio::fs::File), Error> {
    let mut attempt = 1;
    loop {
        let staging = Staging::new(path);
        let (what, error) = match create_directories(parent).await {
            Ok(()) => match create_private_file(staging.path.clone()).await {
                Ok(file) => return Ok((staging, file)),
                Err(error) => ("create file", error),
            },
            Err(error) => ("create directory", error),
        };
        // `AlreadyExists`: thư mục còn đó lúc tạo, mất ngay lúc hệ điều hành xem lại nó có phải thư mục không.
        let vanished = matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
        );
        if !vanished || attempt >= STAGE_ATTEMPTS {
            return Err(io_error(what, error));
        }
        attempt += 1;
    }
}

/// Tạo file tạm mới với quyền `0600` trên unix (đặt lúc tạo, không `chmod` sau) và giữ khoá của nó; `rename` giữ nguyên quyền.
/// `create_new`: file tạm có tên duy nhất, không bao giờ ghi đè file có sẵn.
async fn create_private_file(path: PathBuf) -> std::io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let file = options.open(path).await?.into_std().await;
    // `spawn_blocking`: trên ổ mạng, xin khoá là một lượt hỏi máy chủ file. Ổ không có khoá file thì vẫn ghi được; lượt dọn
    // trên ổ đó không xin được khoá nên không xoá gì.
    let locked = tokio::task::spawn_blocking(move || {
        let _ = file.try_lock();
        file
    });
    Ok(tokio::fs::File::from_std(locked.await.map_err(std::io::Error::other)?))
}

/// Đọc tối đa `remaining` byte của `file` thành luồng từng đoạn.
fn read_stream(file: tokio::fs::File, remaining: u64) -> ByteStream {
    let stream =
        futures_util::stream::unfold((file, remaining), |(mut file, remaining)| async move {
            if remaining == 0 {
                return None;
            }
            let want = usize::try_from(remaining).map_or(CHUNK, |remaining| remaining.min(CHUNK));
            let mut buffer = vec![0; want];
            match file.read(&mut buffer).await {
                // File ngắn hơn đã đọc lúc mở (bị ghi đè giữa chừng): dừng.
                Ok(0) => None,
                Ok(read) => {
                    buffer.truncate(read);
                    Some((Ok(Bytes::from(buffer)), (file, remaining - read as u64)))
                }
                Err(error) => Some((Err(io_error("read", error)), (file, 0))),
            }
        });
    Box::pin(stream)
}

/// File tạm đang ghi. Bị bỏ trước [`Staging::commit`] (lỗi, request bị huỷ) thì bị xoá.
struct Staging {
    path: PathBuf,
    committed: bool,
}

impl Staging {
    fn new(target: &Path) -> Self {
        let name = target.file_name().and_then(|name| name.to_str()).unwrap_or("file");
        let path =
            target.with_file_name(format!("{name}{STAGING_MARK}{}", uuid::Uuid::now_v7().simple()));
        Staging { path, committed: false }
    }

    async fn commit(mut self, target: &Path) -> Result<(), Error> {
        tokio::fs::rename(&self.path, target).await.map_err(|error| io_error("rename", error))?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.committed {
            // `Drop` không chờ được: xoá đồng bộ (nhanh, một file).
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Thư mục mới `0700`, file `0600`: cả thư mục con tạo dọc đường; thư mục gốc đã có không bị đổi quyền.
    #[cfg(unix)]
    #[tokio::test]
    async fn thu_muc_0700_va_file_0600() {
        let temp = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&temp).unwrap();
        let root = temp.join("files");
        let store = LocalStore::new(root.clone());
        store
            .put("a/b/c.bin", Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"hi"))])))
            .await
            .unwrap();
        for directory in [&root, &root.join("a"), &root.join("a/b")] {
            assert_eq!(mode(directory), 0o700, "{}", directory.display());
        }
        assert_eq!(mode(&root.join("a/b/c.bin")), 0o600);

        // Thư mục gốc người vận hành đã tạo với quyền khác: giữ nguyên, file mới vẫn `0600`.
        let shared = temp.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = LocalStore::new(shared.clone());
        store
            .put("x.bin", Box::pin(futures_util::stream::iter([Ok(Bytes::from_static(b"hi"))])))
            .await
            .unwrap();
        assert_eq!(mode(&shared), 0o755);
        assert_eq!(mode(&shared.join("x.bin")), 0o600);
        std::fs::remove_dir_all(&temp).unwrap();
    }
}
