//! Xuất dữ liệu khách — file của lượt xuất: lượt bị đánh dấu thất bại trong lúc đang ghi thì không để lại file; lượt
//! dọn hằng ngày quét kho và xoá file không còn lượt nào cần (file mồ côi). Huỷ lúc đang ghi: `tenant_exports`. Chạy trên
//! cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_kernel::unstable::tenancy::TenantExports;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use tokio::sync::Notify;
use uuid::Uuid;

use super::tenant_exports::{app_with, app_with_store};

/// Nơi lưu chặn lần ghi file xuất kế tiếp (khi `armed`): báo `started` rồi chờ `release` mới ghi.
#[derive(Default)]
struct Gated {
    inner: MemoryStorage,
    armed: AtomicBool,
    started: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl Storage for Gated {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        if key.contains("exports/") && self.armed.swap(false, Ordering::SeqCst) {
            self.started.notify_one();
            self.release.notified().await;
        }
        self.inner.put(key, content).await
    }

    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
}

/// Khoá của file xuất `id` của khách `tenant` trong nơi lưu chung.
fn file_key(tenant: &TenantContext, id: Uuid) -> String {
    format!("{}exports/{id}.jsonl", tenant.storage_prefix())
}

/// Đặt trạng thái của lượt xuất `id`.
async fn set_status(app: &TestApp, id: Uuid, status: &str) {
    let update = Query::update()
        .table(Alias::new("kernel_tenant_exports"))
        .value(Alias::new("status"), status)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
}

/// Lượt bị đánh dấu `failed` trong lúc lần chạy này còn ghi (worker mất lease, job hết lượt thử ở chỗ khác và `give_up`
/// đã xoá file): lần chạy ghi nốt rồi phải xoá file của mình. Trước bản vá, file nằm lại mãi (lượt dọn không quét lại
/// lượt `failed` cũ).
#[tokio::test]
async fn luot_that_bai_trong_luc_dang_ghi_khong_de_lai_file() {
    TestDatabase::run(async |test| {
        let gated = Arc::new(Gated::default());
        let app = app_with_store(test, gated.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        gated.armed.store(true, Ordering::SeqCst);
        let export = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        let control = async {
            gated.started.notified().await;
            set_status(&app, export.id, "failed").await;
            gated.release.notify_one();
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(worker.run_once(), control)
        })
        .await
        .expect("the run ends")
        .0
        .unwrap();
        assert_eq!(exports.get(acme.id(), export.id).await.unwrap().status, "failed");
        assert!(gated.inner.bytes(&file_key(&acme, export.id)).is_none(), "orphan export file");
    })
    .await
    .unwrap();
}

/// Lượt dọn hằng ngày quét kho của khách: xoá file xuất không có lượt, file của lượt `failed`; giữ file của lượt
/// `ready` và file không phải file xuất.
#[tokio::test]
async fn luot_don_xoa_file_xuat_mo_coi() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = app_with(test, storage.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let worker = app.modules().worker(4).unwrap();
        let ready = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(exports.get(acme.id(), ready.id).await.unwrap().status, "ready");
        assert!(storage.bytes(&file_key(&acme, ready.id)).is_some());

        let failed = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        set_status(&app, failed.id, "failed").await;
        storage.put_presigned(&file_key(&acme, failed.id), "left over");
        let orphan = Uuid::now_v7();
        storage.put_presigned(&file_key(&acme, orphan), "left over");
        let other = format!("{}notes/{orphan}.jsonl", acme.storage_prefix());
        storage.put_presigned(&other, "not an export");

        // Chạy lại lượt dọn của hôm nay: xoá job đã chạy, worker mới xếp lại lịch.
        let forget = Query::delete()
            .from_table(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.clean_exports"))
            .to_owned();
        app.database().write().execute(&forget).await.unwrap();
        let fresh = app.modules().worker(4).unwrap();
        while fresh.run_once().await.unwrap() > 0 {}

        assert!(storage.bytes(&file_key(&acme, orphan)).is_none(), "orphan kept");
        assert!(storage.bytes(&file_key(&acme, failed.id)).is_none(), "failed export's file kept");
        assert!(storage.bytes(&file_key(&acme, ready.id)).is_some(), "ready export's file deleted");
        assert!(storage.bytes(&other).is_some(), "a file that is not an export was deleted");
    })
    .await
    .unwrap();
}

/// Link tải của khách đang tạm khoá: bị từ chối (`tenant_suspended`); mở lại khách thì link dùng được.
#[tokio::test]
async fn link_tai_cua_khach_tam_khoa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = app_with(test, storage.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let ready = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let link = exports.link(Actor::system(), acme.id(), ready.id).await.unwrap();
        let set_status = async |status: &str| {
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), status)
                .and_where(Expr::col(Alias::new("id")).eq(acme.id().as_uuid()))
                .to_owned();
            app.database().write().execute(&update).await.unwrap();
            app.registry().invalidate(acme.id());
        };
        set_status("suspended").await;
        let refused = app.get(&link.url).send().await.unwrap();
        assert_eq!(refused.status_code(), 403, "{}", refused.text());
        assert_eq!(refused.json()["code"], "tenant_suspended");
        set_status("active").await;
        let opened = app.get(&link.url).send().await.unwrap();
        assert_eq!(opened.status_code(), 200, "{}", opened.text());
        // Token sai (cùng độ dài) vẫn là 404 như mọi link sai.
        let (path, token) = link.url.rsplit_once('.').unwrap();
        let wrong = format!("{path}.{}", "0".repeat(token.len()));
        assert_eq!(app.get(&wrong).send().await.unwrap().status_code(), 404);
    })
    .await
    .unwrap();
}

/// Khách đang tạm khoá: quản trị của khách không xin xuất, không xem, không tải, không tạo link được (`tenant_suspended`);
/// mở lại khách thì làm được như cũ.
#[tokio::test]
async fn khach_tam_khoa_khong_xuat_duoc_qua_rest() {
    use autoxide_testkit::http::Method;
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let ready = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let calls = [
            (Method::POST, base.clone()),
            (Method::GET, base.clone()),
            (Method::GET, format!("{base}/{}", ready.id)),
            (Method::GET, format!("{base}/{}/content", ready.id)),
            (Method::POST, format!("{base}/{}/link", ready.id)),
        ];
        let set_status = async |status: &str| {
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), status)
                .and_where(Expr::col(Alias::new("id")).eq(acme.id().as_uuid()))
                .to_owned();
            app.database().write().execute(&update).await.unwrap();
            app.registry().invalidate(acme.id());
        };
        set_status("suspended").await;
        for (method, uri) in &calls {
            let answer = app.request(method.clone(), uri).token("owner").send().await.unwrap();
            assert_eq!(answer.status_code(), 403, "{method} {uri}: {}", answer.text());
            assert_eq!(answer.json()["code"], "tenant_suspended", "{method} {uri}");
        }
        set_status("active").await;
        for (method, uri) in &calls {
            let answer = app.request(method.clone(), uri).token("owner").send().await.unwrap();
            assert!(answer.status_code().is_success(), "{method} {uri}: {}", answer.text());
        }
    })
    .await
    .unwrap();
}

/// Khách tạm khoá: nhân sự nền tảng đã vào khách vẫn xin xuất, xem và tải được (trả dữ liệu cho khách trước khi xoá);
/// khách đang bảo trì thì không ai xuất được (`tenant_maintenance`).
#[tokio::test]
async fn nhan_su_da_vao_khach_xuat_duoc_khi_khach_tam_khoa() {
    use autoxide_testkit::http::{Method, StatusCode};

    use super::tenant_exports::call;
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let set_status = async |status: &str| {
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), status)
                .and_where(Expr::col(Alias::new("id")).eq(acme.id().as_uuid()))
                .to_owned();
            app.database().write().execute(&update).await.unwrap();
            app.registry().invalidate(acme.id());
        };

        set_status("suspended").await;
        let (status, export) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (status, shown) =
            call(&app, Method::GET, &format!("{base}/{id}"), "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        let content = app
            .request(Method::GET, &format!("{base}/{id}/content"))
            .token("ops")
            .header("autoxide-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(content.status_code(), StatusCode::OK, "{}", content.text());
        // Link tải không dùng được khi khách tạm khoá, nên không tạo.
        let (status, body) =
            call(&app, Method::POST, &format!("{base}/{id}/link"), "ops", Some("acme")).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_suspended")),
            "{body}"
        );
        // Quản trị của chính khách vẫn bị chặn.
        let (status, body) = call(&app, Method::GET, &base, "owner", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("tenant_suspended"))
        );

        set_status("maintenance").await;
        let (status, body) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("tenant_maintenance")),
            "{body}"
        );
    })
    .await
    .unwrap();
}
