//! Các bản sao lưu `upgrade-…` đã nằm trong thư mục `backups/` (chỗ mặc định của `autoxide upgrade`): đếm để cảnh báo
//! khi database trống mà thư mục này đã có bản cũ, và dọn bản cũ khi người vận hành đặt `--keep`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use autoxide_host::backup::MANIFEST;

/// Thư mục mặc định chứa bản sao lưu của `upgrade`, tính từ thư mục làm việc.
pub(super) const DIRECTORY: &str = "backups";
const PREFIX: &str = "upgrade-";

/// Bản sao lưu của `upgrade` trong `parent`, mới nhất trước. Chỉ tính thư mục thật (không symlink) tên `upgrade-…` có
/// `backup.json`: thư mục khác người vận hành để chung chỗ không bao giờ bị đụng tới.
pub(super) fn existing(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            if !name.to_str()?.starts_with(PREFIX) {
                return None;
            }
            let path = entry.path();
            // `symlink_metadata`: một symlink không được tính là thư mục (xoá nó có thể đụng chỗ khác).
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            (metadata.is_dir() && path.join(MANIFEST).is_file())
                .then(|| Some((metadata.modified().ok()?, path)))?
        })
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found.into_iter().map(|(_, path)| path).collect()
}

/// Xoá các bản cũ của `upgrade` trong `parent`, giữ `keep` bản mới nhất và luôn giữ `current` (bản vừa làm). Trả về các
/// thư mục đã xoá; thư mục không xoá được thì bỏ qua (ghi log), để lần sau thử lại.
pub(super) fn prune(parent: &Path, keep: usize, current: Option<&Path>) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for path in existing(parent).into_iter().skip(keep) {
        if current.is_some_and(|current| current == path) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed.push(path),
            Err(error) => {
                tracing::warn!(path = %path.display(), error = %error, "upgrade: cannot remove an old backup");
            }
        }
    }
    removed
}

/// Lời cảnh báo khi một database trống sắp được cài mới mà `parent` đã có bản sao lưu của lần nâng cấp trước.
pub(super) fn fresh_install_warning(parent: &Path) -> Option<String> {
    let earlier = existing(parent);
    (!earlier.is_empty()).then(|| {
        format!(
            "the database is empty, so this is a NEW INSTALL (nothing to upgrade) — yet `{}` holds {} backup(s) \
             from earlier upgrades. If this is not a first install, the database is probably the wrong one (a \
             new database after a PostgreSQL major version change, an unmounted volume or a wrong DATABASE_URL): \
             stop the server and fix that, or restore the newest backup with `{program} restore`",
            parent.display(),
            earlier.len(), program = autoxide_kernel::program::name()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thư mục tạm riêng cho một test (xoá khi hết test).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("autoxide-backups-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn backup(parent: &Path, name: &str) -> PathBuf {
        let path = parent.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(MANIFEST), "{}").unwrap();
        path
    }

    #[test]
    fn chi_tinh_thu_muc_upgrade_co_backup_json() {
        let root = Scratch::new();
        backup(root.path(), "upgrade-0.0.7-to-0.0.8-20261201T000000");
        std::fs::create_dir(root.path().join("upgrade-no-manifest")).unwrap();
        backup(root.path(), "2026-12-01");

        assert_eq!(existing(root.path()).len(), 1);
        assert_eq!(existing(&root.path().join("missing")).len(), 0);
    }

    #[test]
    fn prune_giu_so_ban_moi_nhat_va_khong_dung_thu_muc_la() {
        let root = Scratch::new();
        let old = backup(root.path(), "upgrade-a");
        std::thread::sleep(std::time::Duration::from_millis(30));
        let middle = backup(root.path(), "upgrade-b");
        std::thread::sleep(std::time::Duration::from_millis(30));
        let newest = backup(root.path(), "upgrade-c");
        let other = backup(root.path(), "2026-12-01");

        let removed = prune(root.path(), 2, Some(&newest));

        assert_eq!(removed, vec![old.clone()]);
        assert!(!old.exists() && middle.exists() && newest.exists() && other.exists());
    }

    #[test]
    fn canh_bao_chi_khi_da_co_ban_cu() {
        let root = Scratch::new();
        assert!(fresh_install_warning(root.path()).is_none());
        backup(root.path(), "upgrade-a");
        assert!(fresh_install_warning(root.path()).unwrap().contains("NEW INSTALL"));
    }
}
