//! Dọn thứ một tiến trình chết đột ngột để lại trên ổ đĩa: file tạm (`#staging-`) ghi dở, và thư mục rỗng của lượt tải lên
//! đã xong. Không khoá nào trỏ tới chúng nên phần liệt kê không thấy.
//!
//! Không bao giờ xoá file đang được ghi. Hai điều kiện cùng phải đúng, vì mỗi cái một mình đều có chỗ hở:
//!
//! - không ai giữ khoá của file: bên ghi giữ `flock` từ lúc tạo tới sau khi đổi tên, tiến trình khác trên cùng máy cũng thấy.
//!   Hở: ổ mạng có thể không chuyển khoá giữa hai máy — không xin được khoá thì không xoá;
//! - lần ghi CUỐI (`mtime`) đã quá `grace`: lượt tải lên lâu tới đâu cũng ghi đều nên luôn mới. Tuổi so với `mtime` của một
//!   file vừa tạo trên chính ổ đó, nên đồng hồ máy này lệch với máy chủ file không làm sai.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use autoxide_kernel::error::Error;

use super::{LocalStore, STAGING_MARK, Staging, io_error};

/// Thư mục mà mỗi thư mục con là của một lượt tải lên (`entity::parts_prefix`).
const PARTS: &str = "files-parts";

/// Số thứ đã dọn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Abandoned {
    pub files: u64,
    pub directories: u64,
}

impl LocalStore {
    /// Xoá file tạm không ai đang ghi và thư mục rỗng của lượt tải lên, cũ hơn `grace`.
    pub(in crate::store) async fn remove_abandoned(
        &self,
        grace: Duration,
    ) -> Result<Abandoned, Error> {
        let root = self.root.clone();
        // Duyệt cả cây bằng `std::fs`: chạy ở thread cho việc chặn, không giữ thread của async.
        let swept = tokio::task::spawn_blocking(move || sweep(&root, grace));
        swept.await.map_err(Error::internal)?.map_err(|error| io_error("clean up", error))
    }
}

fn sweep(root: &Path, grace: Duration) -> Result<Abandoned, IoError> {
    let mut removed = Abandoned::default();
    let now = match clock(root) {
        Ok(now) => now,
        // Chưa ghi file nào: không có gì để dọn.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(removed),
        Err(error) => return Err(error),
    };
    // `mtime` ở tương lai (đồng hồ vừa bị chỉnh lùi): coi như mới.
    let old = |modified: SystemTime| now.duration_since(modified).is_ok_and(|age| age > grace);
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let uploads = directory.file_name() == Some(OsStr::new(PARTS));
        for entry in entries {
            let entry = entry?;
            // `file_type` không đi theo symlink: không bao giờ ra ngoài thư mục lưu.
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                if uploads && remove_empty(&path, &old)? {
                    removed.directories += 1;
                } else {
                    pending.push(path);
                }
            } else if kind.is_file() && is_staging(&path) && remove_unused(&path, &old)? {
                removed.files += 1;
            }
        }
    }
    Ok(removed)
}

/// Giờ của ổ đĩa: `mtime` của một file vừa tạo ở đó (mang dấu file tạm, nên sót lại cũng được dọn).
fn clock(root: &Path) -> Result<SystemTime, IoError> {
    let probe = Staging::new(&root.join("clock"));
    let file = OpenOptions::new().write(true).create_new(true).open(&probe.path)?;
    file.metadata()?.modified()
    // `probe` bị bỏ ở đây: file bị xoá.
}

/// `path` là file tạm do [`Staging`] đặt tên: dấu rồi một UUID.
fn is_staging(path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    name.rsplit_once(STAGING_MARK).is_some_and(|(_, id)| uuid::Uuid::try_parse(id).is_ok())
}

/// Xoá file tạm `path` nếu đã cũ và không ai giữ khoá của nó. `false`: để lại.
fn remove_unused(path: &PathBuf, old: &impl Fn(SystemTime) -> bool) -> Result<bool, IoError> {
    let file = match OpenOptions::new().write(true).open(path) {
        Ok(file) => file,
        // Vừa ghi xong (đã đổi tên) hay vừa bị huỷ.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !old(file.metadata()?.modified()?) {
        return Ok(false);
    }
    // Khoá bận: đang được ghi. Lỗi khác: ổ này không có khoá file, không chắc thì không xoá.
    if file.try_lock().is_err() {
        return Ok(false);
    }
    // Hỏi lại khi đã giữ khoá: bên ghi có thể vừa ghi thêm trước khi nhả.
    if !old(file.metadata()?.modified()?) {
        return Ok(false);
    }
    // Tên file tạm là duy nhất: xoá theo tên không bao giờ trúng file khác, kể cả khi nó vừa được đổi tên.
    absent_is_fine(fs::remove_file(path))
}

/// Xoá thư mục `path` nếu đã cũ và rỗng. Hệ điều hành chỉ xoá thư mục rỗng, nên không mất file nào; bên ghi vừa tạo thư mục
/// mà mất nó thì tạo lại (`stage`).
fn remove_empty(path: &Path, old: &impl Fn(SystemTime) -> bool) -> Result<bool, IoError> {
    let modified = match fs::metadata(path) {
        Ok(metadata) => metadata.modified()?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !old(modified) {
        return Ok(false);
    }
    match fs::remove_dir(path) {
        Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(false),
        outcome => absent_is_fine(outcome),
    }
}

fn absent_is_fine(outcome: Result<(), IoError>) -> Result<bool, IoError> {
    match outcome {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::sync::Arc;

    use bytes::Bytes;
    use futures_util::StreamExt as _;

    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 3600);

    fn root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&root).unwrap();
        root
    }

    /// Đặt lần ghi cuối của `path` lùi `age`.
    fn age(path: &Path, age: Duration) {
        File::open(path).unwrap().set_modified(SystemTime::now() - age).unwrap();
    }

    fn staging_in(directory: &Path) -> Vec<PathBuf> {
        let entries = fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path());
        entries.filter(|path| is_staging(path)).collect()
    }

    fn text(content: &'static str) -> autoxide_kernel::stream::ByteStream {
        futures_util::stream::iter([Ok(Bytes::from_static(content.as_bytes()))]).boxed()
    }

    /// Chỉ file tạm cũ, đúng tên, không ai giữ khoá bị xoá; nội dung thật cũ tới đâu cũng còn.
    #[tokio::test]
    async fn chi_xoa_file_tam_cu_khong_ai_ghi() {
        let root = root();
        let store = LocalStore::new(root.clone());
        store.put("files/kept", text("kept")).await.unwrap();
        let name = |id: &str| root.join("files").join(format!("a{STAGING_MARK}{id}"));
        let id = || uuid::Uuid::now_v7().simple().to_string();
        let (dead, fresh, held, odd) = (name(&id()), name(&id()), name(&id()), name("note"));
        for path in [&dead, &fresh, &held, &odd] {
            File::create(path).unwrap();
        }
        for path in [&dead, &held, &odd, &root.join("files/kept")] {
            age(path, 2 * DAY);
        }
        let writer = File::open(&held).unwrap();
        writer.try_lock().unwrap();

        let removed = store.remove_abandoned(DAY).await.unwrap();
        assert_eq!(removed, Abandoned { files: 1, directories: 0 });
        assert!(!dead.exists());
        for path in [&fresh, &held, &odd, &root.join("files/kept")] {
            assert!(path.exists(), "{}", path.display());
        }
        // Tiến trình ghi chết (khoá mất theo): lượt sau dọn.
        drop(writer);
        assert_eq!(store.remove_abandoned(DAY).await.unwrap().files, 1);
        assert!(staging_in(&root).is_empty(), "file dò giờ không được để lại");
        fs::remove_dir_all(root).unwrap();
    }

    /// Lượt ghi đang chạy mà `mtime` trông rất cũ (đồng hồ vừa nhảy): khoá giữ nó lại, ghi xong bình thường.
    #[tokio::test]
    async fn luot_ghi_dang_chay_khong_bao_gio_bi_xoa() {
        let root = root();
        let store = Arc::new(LocalStore::new(root.clone()));
        let (send, receive) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
        let content = futures_util::stream::unfold(receive, |mut receive| async move {
            receive.recv().await.map(|bytes| (Ok(bytes), receive))
        });
        let writing = store.clone();
        let task = tokio::spawn(async move { writing.put("files/slow", content.boxed()).await });
        send.send(Bytes::from_static(b"one ")).unwrap();
        let staging = loop {
            let found = root.join("files").exists().then(|| staging_in(&root.join("files")));
            // Đã có byte trên đĩa: khoá đã được giữ từ trước lần ghi đầu.
            match found.unwrap_or_default().pop() {
                Some(path) if fs::metadata(&path).is_ok_and(|file| file.len() > 0) => break path,
                _ => tokio::task::yield_now().await,
            }
        };
        age(&staging, 30 * DAY);
        assert_eq!(store.remove_abandoned(DAY).await.unwrap(), Abandoned::default());
        send.send(Bytes::from_static(b"two")).unwrap();
        drop(send);
        assert_eq!(task.await.unwrap().unwrap(), 7);
        assert_eq!(fs::read(root.join("files/slow")).unwrap(), b"one two");
        fs::remove_dir_all(root).unwrap();
    }

    /// Thư mục rỗng cũ của lượt tải lên bị xoá, ở khách mặc định và khách khác; thư mục mới, còn file, hay ở chỗ khác thì còn.
    #[tokio::test]
    async fn thu_muc_rong_cua_luot_tai_len() {
        let root = root();
        let store = LocalStore::new(root.clone());
        let make = |path: &str, old: bool| {
            let path = root.join(path);
            fs::create_dir_all(&path).unwrap();
            if old {
                age(&path, 2 * DAY);
            }
            path
        };
        store.put("files-parts/used/part", text("part")).await.unwrap();
        age(&root.join("files-parts/used"), 2 * DAY);
        let gone = [make("files-parts/old", true), make("tenants/t/files-parts/old", true)];
        let kept = [
            make("files-parts/new", false),
            make("files-variants/old", true),
            root.join("files-parts/used/part"),
        ];
        let removed = store.remove_abandoned(DAY).await.unwrap();
        assert_eq!(removed, Abandoned { files: 0, directories: 2 });
        assert!(gone.iter().all(|path| !path.exists()));
        assert!(kept.iter().all(|path| path.exists()));
        fs::remove_dir_all(root).unwrap();
    }

    /// Nhiều lượt ghi vào cùng một thư mục trong lúc lượt dọn xoá nó liên tục: không lượt nào hỏng.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn don_thu_muc_khong_lam_hong_luot_dang_ghi() {
        let root = root();
        let store = Arc::new(LocalStore::new(root.clone()));
        let writers: Vec<_> = (0..4)
            .map(|writer| {
                let store = store.clone();
                tokio::spawn(async move {
                    for round in 0..50 {
                        let key = format!("files-parts/shared/{writer}-{round}");
                        store.put(&key, text("part")).await.unwrap();
                        store.delete(&key).await.unwrap();
                    }
                })
            })
            .collect();
        let directory = root.join("files-parts/shared");
        while !writers.iter().all(|writer| writer.is_finished()) {
            // Mọi thư mục đều "đủ cũ": chỉ còn luật "rỗng mới xoá".
            let _ = remove_empty(&directory, &|_| true).unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        for writer in writers {
            writer.await.unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn chua_co_thu_muc_thi_khong_lam_gi() {
        let root = root();
        let missing = root.join("missing");
        let store = LocalStore::new(missing.clone());
        assert_eq!(store.remove_abandoned(DAY).await.unwrap(), Abandoned::default());
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
