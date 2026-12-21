//! Đọc và kiểm `backup.json` của một bản backup: số phiên bản định dạng là hợp đồng (`docs/COMPATIBILITY.md`, "Backup
//! and export files"). Bản 1.x đọc được bản backup của mọi 1.y trước nó; bản do Autoxide mới hơn ghi thì báo rõ.

use std::path::Path;

use autoxide_host::backup::{FORMAT, MANIFEST};
use serde_json::Value;

pub(crate) async fn read_manifest(directory: &Path) -> Result<Value, String> {
    let path = directory.join(MANIFEST);
    let text = tokio::fs::read_to_string(&path).await.map_err(|error| {
        format!(
            "{} is not a backup made by `{program} backup`: {error}",
            directory.display(),
            program = autoxide_kernel::program::name()
        )
    })?;
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is damaged: {error}", path.display()))?;
    check_format(&manifest).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(manifest)
}

/// Số phiên bản định dạng (`format` của `backup.json`) là hợp đồng: bản này đọc mọi định dạng từ 1 tới [`FORMAT`]
/// (bản 1.x đọc được bản backup của mọi 1.y trước nó); bản backup do một Autoxide mới hơn ghi bằng định dạng sau thì
/// từ chối, nêu bản đã ghi nó.
pub(crate) fn check_format(manifest: &Value) -> Result<u64, String> {
    match manifest["format"].as_u64() {
        Some(format) if (1..=FORMAT).contains(&format) => Ok(format),
        Some(format) if format > FORMAT => Err(format!(
            "the backup has format {format}, written by Autoxide {}; this Autoxide ({}) reads backup formats 1 to \
             {FORMAT}. Restore it with that release or a newer one",
            manifest["autoxide"].as_str().unwrap_or("(unknown version)"),
            env!("CARGO_PKG_VERSION"),
        )),
        _ => Err(format!(
            "`format` is {}, not a backup format number; this is not a backup made by `{program} backup`",
            manifest["format"],
            program = autoxide_kernel::program::name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use autoxide_auth::api::{Accounts, NewAccount};
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_kernel::unstable::storage::Storage;
    use autoxide_testkit::TestDatabase;
    use futures_util::TryStreamExt as _;
    use serde_json::json;

    use super::*;
    use crate::commands::backup::run_restore;
    use crate::runtime::{self, Migrations};

    /// Bản backup mẫu của mỗi định dạng, commit trong repo (`crates/app/fixtures/backup-v<N>/`). Bản đã phát hành
    /// KHÔNG bao giờ sửa: đổi định dạng thì thêm thư mục mới, giữ thư mục cũ — mọi bản sau vẫn phải restore được
    /// chúng (bản 1.x đọc được bản backup của mọi 1.y trước nó).
    ///
    /// `backup-v1` làm bằng binary 0.0.1 (sau khi gộp migration), mọi module mặc định: `autoxide migrate up`,
    /// `autoxide user create --email owner@example.com --name Owner --admin` (mật khẩu `fixture-password-1234`), một
    /// file `fixture/hello.txt` trong `AUTOXIDE_FILES_DIR`, rồi `autoxide backup`. Migration chưa phát hành đổi tên
    /// ("migration(s) this Autoxide does not know") hay được sửa thẳng thêm bảng ("table … exists in the target but not
    /// in the source") làm test này đỏ: làm lại thư mục đúng các bước trên.
    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name)
    }

    #[test]
    fn dinh_dang_tu_1_toi_ban_nay_thi_doc() {
        assert_eq!(check_format(&json!({"format": 1})), Ok(1));
        assert_eq!(check_format(&json!({"format": FORMAT})), Ok(FORMAT));
    }

    #[test]
    fn dinh_dang_moi_hon_bao_ro_ban_da_ghi() {
        let error = check_format(&json!({"format": FORMAT + 1, "autoxide": "9.1.0"})).unwrap_err();
        assert!(error.contains(&format!("format {}", FORMAT + 1)), "{error}");
        assert!(error.contains("written by Autoxide 9.1.0"), "{error}");
        assert!(error.contains("Restore it with that release or a newer one"), "{error}");
        for wrong in [json!({}), json!({"format": 0}), json!({"format": "1"})] {
            let error = check_format(&wrong).unwrap_err();
            assert!(error.contains("not a backup made by `autoxide backup`"), "{error}");
        }
    }

    #[tokio::test]
    async fn doc_manifest_moi_hon_thi_tu_choi_truoc_khi_cham_dich() {
        let directory =
            std::env::temp_dir().join(format!("autoxide-backup-format-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&directory).unwrap();
        let mut manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(fixture("backup-v1").join(MANIFEST)).unwrap(),
        )
        .unwrap();
        manifest["format"] = json!(FORMAT + 1);
        std::fs::write(directory.join(MANIFEST), manifest.to_string()).unwrap();
        let error = read_manifest(&directory).await.unwrap_err();
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(error.contains("this Autoxide"), "{error}");
    }

    /// Hợp đồng: bản backup định dạng 1 (file mẫu) restore được vào database trống của cả SQLite và Postgres, dữ liệu
    /// và file về đủ.
    #[tokio::test]
    async fn restore_duoc_ban_backup_mau_dinh_dang_1() {
        TestDatabase::run(async |test| {
            let files = std::env::temp_dir()
                .join(format!("autoxide-backup-format-files-{}", uuid::Uuid::now_v7()));
            let settings = |url: &str| {
                let files = files.display().to_string();
                let source = ConfigSource::from_pairs([
                    ("DATABASE_URL", url),
                    ("AUTOXIDE_FILES_DIR", files.as_str()),
                ]);
                crate::settings::read(&source).unwrap()
            };
            let report = run_restore(settings(test.url()), fixture("backup-v1")).await.unwrap();
            assert!(report.starts_with("Restored "), "{report}");
            assert!(report.contains(" and 1 files "), "{report}");

            let runtime =
                runtime::start(settings(test.url()), Migrations::RequireApplied).await.unwrap();
            let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
            let again = NewAccount::new("owner@example.com", "Owner")
                .password(Some("correct horse battery staple".to_owned()));
            let duplicate = accounts
                .create(&TenantContext::default_on(runtime.database.clone()), again)
                .await
                .unwrap_err();
            assert_eq!(duplicate.code(), "auth.email_taken");
            let storage = runtime.modules.api::<dyn Storage>().unwrap();
            let file = storage.get("fixture/hello.txt").await.unwrap().unwrap();
            let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
            assert_eq!(chunks.concat(), b"hello backup format 1\n");
            runtime.database.close().await.unwrap();
            let _ = std::fs::remove_dir_all(&files);
        })
        .await
        .unwrap();
    }
}
