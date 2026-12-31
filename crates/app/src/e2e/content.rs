//! Module nền nào khai trường cho bộ quét nội dung thì khai đủ và đúng, và không trường nào được gửi ra ngoài máy chủ.

use autoxide_kernel::content::Reading;
use autoxide_testkit::{TestApp, TestDatabase};

#[tokio::test]
async fn module_da_khai_thi_khai_du_va_khong_gui_gi_ra_ngoai() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-content-{}", uuid::Uuid::now_v7()));
        let mut builder = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
            .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let contents = app.modules().contents();
        let mut read = Vec::new();
        for module in app.module_names() {
            // Khai là tuỳ chọn; module không khai thì không trường nào được đọc.
            let Some(fields) = contents.fields_of(module) else { continue };
            assert_eq!(app.undeclared_content(module), Vec::<String>::new(), "{module}");
            for field in fields {
                assert_ne!(field.reading(), Reading::Outside, "{module}: {}", field.name());
                if !matches!(field.reading(), Reading::Never(_)) {
                    read.push(format!("{}.{}", field.kind(), field.name()));
                }
            }
        }
        read.sort();
        assert_eq!(
            read,
            [
                "files.file.alt_text",
                "files.file.labels",
                "files.file.name",
                "organizations.group.description",
                "organizations.group.name",
                "organizations.unit.code",
                "organizations.unit.name",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
