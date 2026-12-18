//! Xoay khoá gốc: chủ thể đăng ký trước khi xoay (mã băm theo khoá cũ) vẫn tra ra khi khoá cũ còn ở
//! `AUTOXIDE_SECRET_KEY_PREVIOUS`, và lần tra trúng ghi lại mã băm theo khoá mới — gỡ khoá cũ sau đó không mất chủ thể.
//! Chạy trên database gate đang chọn (SQLite và Postgres).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::{ALL, rest};
use crate::entity::Subject;
use crate::subjects::{EMAIL, Identifier, LOOKUP_KEY, hash_with};

const OLD: &str = "old-root-key-for-the-rotation-test-0123456789";
const NEW: &str = "new-root-key-for-the-rotation-test-0123456789";

#[tokio::test]
async fn chu_the_ghi_bang_khoa_cu_duoc_bam_lai_khi_tra_trung() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", NEW)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD)
            .user("dpo", 0xd90, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let identifier = Identifier::parse(EMAIL, "guest@example.com").unwrap();
        let hash_under = async |master: &str| {
            let key = SecretKey::new(app.database().clone(), Some(master.as_bytes().to_vec()))
                .derive_for(tenant.id(), LOOKUP_KEY)
                .await
                .unwrap();
            hash_with(&key, &identifier)
        };
        let (old, new) = (hash_under(OLD).await, hash_under(NEW).await);
        assert_ne!(old, new);

        // Chủ thể đăng ký trước khi xoay khoá: mã băm theo khoá cũ.
        let subject_id = Uuid::now_v7();
        let at = Timestamp::now();
        let tx = tenant.db().begin_write().await.unwrap();
        tx.insert(Subject {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            subject_id,
            kind: EMAIL.to_owned(),
            lookup_hash: old,
            contact_id: None,
            birth_date: None,
            representative_basis: None,
            erased_at: None,
            created_at: at,
            updated_at: at,
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // Tra trúng bằng khoá cũ: cùng chủ thể (không đăng ký chủ thể mới), mã băm ghi lại theo khoá mới.
        let body = json!({"kind": "email", "value": "Guest@Example.com"});
        let (status, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["id"], json!(subject_id.to_string()));
        let rows = tenant.db().read_latest().find::<Subject>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].lookup_hash, new, "the hash now follows the current key");
    })
    .await
    .unwrap();
}
