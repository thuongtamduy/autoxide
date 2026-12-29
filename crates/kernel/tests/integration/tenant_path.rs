//! Độ sâu cây khách (`kernel_tenants.path`). Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

async fn path(app: &TestApp, id: Uuid) -> String {
    let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
        .read_latest()
        .sql("SELECT path FROM kernel_tenants WHERE id = :id")
        .bind("id", id)
        .all()
        .await
        .unwrap();
    rows[0].0.clone()
}

// Trần độ sâu cây khách (32 tầng, gốc tính là tầng 1): chuỗi khách thật dài đúng 32 tầng tạo được, tầng 33 bị chặn
// bằng `tenant_too_deep`; tổ tiên đọc từ đường dẫn nên đủ cả 31 tầng (không còn bị cắt ở 16).
#[tokio::test]
async fn tao_khach_toi_tran_do_sau_roi_bi_chan() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).tenant("t1").build().await.unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let mut chain = vec![app.tenant("t1").await.unwrap().id().as_uuid()];
        for level in 2..=32 {
            let parent = *chain.last().unwrap();
            let created = admin
                .create(
                    Actor::system(),
                    NewTenant::new(format!("t{level}"), format!("T{level}"))
                        .parent_id(Some(parent)),
                )
                .await
                .unwrap();
            chain.push(created.id);
        }
        let deepest = *chain.last().unwrap();
        let refused = admin
            .create(
                Actor::system(),
                NewTenant::new("t33".to_owned(), "T33".to_owned()).parent_id(Some(deepest)),
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "tenant_too_deep");
        assert_eq!(refused.kind().status(), 409);
        assert!(app.tenant("t33").await.is_err(), "không ghi dòng nào khi bị chặn");
        let ancestors = app
            .registry()
            .tenant_ancestors(autoxide_kernel::tenancy::TenantId::from_uuid(deepest))
            .await
            .unwrap();
        let mut expected: Vec<Uuid> = chain[..31].to_vec();
        expected.reverse();
        assert_eq!(
            ancestors.iter().map(|id| id.as_uuid()).collect::<Vec<_>>(),
            expected,
            "cha trước, gốc cuối"
        );
        assert_eq!(path(&app, deepest).await.len(), 32 * 32);
    })
    .await
    .unwrap();
}
