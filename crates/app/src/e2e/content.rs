//! Mọi module của chương trình khai cách đọc từng trường nhập cho bộ quét nội dung, và không trường nào của module nền được
//! gửi ra ngoài máy chủ.

use autoxide_kernel::unstable::content::Reading;
use autoxide_testkit::{TestApp, TestDatabase};

#[tokio::test]
async fn moi_module_khai_du_va_khong_gui_gi_ra_ngoai() {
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
            // `kernel` phục vụ cả `/graphql`, `/me`: lệnh chuyển tiếp, không phải nội dung.
            assert_eq!(app.undeclared_content(module), Vec::<String>::new(), "{module}");
            for field in contents.fields_of(module).unwrap() {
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
