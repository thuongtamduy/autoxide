//! Đường dẫn cây khách (`kernel_tenants.path`) khi ghi đồng thời: tạo khách dưới một khách cha trong lúc một lần dời
//! cây đang giữ khoá cây thì chờ, rồi đọc đường dẫn MỚI của cha. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, NewTenant, TenantAdmin};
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

#[tokio::test]
async fn tao_khach_con_cho_khoa_cay_roi_doc_duong_dan_moi_cua_cha() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("top")
            .child_tenant("mid", "top", false)
            .build()
            .await
            .unwrap();
        let mid = app.tenant("mid").await.unwrap().id().as_uuid();
        let old = path(&app, mid).await;
        // Một "lần dời cây" giả: giữ khoá cây (dòng của khách nền tảng) và đổi đường dẫn của `mid`, chưa commit.
        let moved = format!("{}{}", Uuid::now_v7().simple(), mid.simple());
        let tree = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        tree.sql("UPDATE kernel_tenants SET updated_at = updated_at WHERE id = :id")
            .bind("id", DEFAULT_TENANT.as_uuid())
            .execute()
            .await
            .unwrap();
        tree.sql("UPDATE kernel_tenants SET path = :path WHERE id = :id")
            .bind("path", moved.clone())
            .bind("id", mid)
            .execute()
            .await
            .unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let create = tokio::spawn(async move {
            admin
                .create(
                    Actor::system(),
                    NewTenant::new("kid".to_owned(), "Kid".to_owned()).parent_id(Some(mid)),
                )
                .await
        });
        // Postgres: chờ tới khi lệnh tạo đứng chờ khoá (không đoán bằng thời gian). SQLite: transaction ghi giữ cả
        // database nên lệnh tạo chờ tới commit dù tới lúc nào.
        if app.database().backend() == DatabaseBackend::Postgres {
            let watch = autoxide_testkit::all_tenants(app.database()).read_latest();
            // Có trần số lượt hỏi: mã thiếu khoá thì lệnh tạo không bao giờ chờ — hết lượt thì đi tiếp và phép so
            // đường dẫn bên dưới báo lỗi, thay vì treo test.
            for _ in 0..2_000 {
                let waiting: Vec<(i64,)> = watch
                    .sql("SELECT COUNT(*) FROM pg_locks WHERE NOT granted")
                    .all()
                    .await
                    .unwrap();
                if waiting[0].0 > 0 || create.is_finished() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
        tree.commit().await.unwrap();
        let kid = create.await.unwrap().unwrap();
        let kid_path = path(&app, kid.id).await;
        assert_eq!(
            kid_path,
            format!("{moved}{}", kid.id.simple()),
            "đường dẫn mới của cha, không phải {old}"
        );
        let below =
            app.registry().tenant_descendants(app.tenant("mid").await.unwrap().id()).await.unwrap();
        assert_eq!(below.iter().map(|child| child.id.as_uuid()).collect::<Vec<_>>(), [kid.id]);
    })
    .await
    .unwrap();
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
