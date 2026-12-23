//! Khai báo tách / gộp của mọi module nền đủ ở CẢ chế độ một khách lẫn nhiều khách: loại job của kernel chỉ có lịch ở chế
//! độ nhiều khách nhưng handler đăng ký ở cả hai, nên thiếu khai thì test của module ngoài (thường một khách) đỏ.

use super::*;

#[tokio::test]
async fn no_relocation_violations_with_one_tenant_or_many() {
    for many in [false, true] {
        TestDatabase::run(async |test| {
            let dir = std::env::temp_dir().join(format!("autoxide-declared-{}", Uuid::now_v7()));
            let mut builder = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
                .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
            if many {
                builder = builder.tenant("a");
            }
            let app = with_modules(builder).build().await.unwrap();
            let violations = autoxide_testkit::relocation_violations(&app).await.unwrap();
            assert_eq!(violations, Vec::<String>::new(), "many tenants: {many}");
        })
        .await
        .unwrap();
    }
}
