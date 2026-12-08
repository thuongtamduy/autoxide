//! Xuất dữ liệu khách — độ bền của lượt xuất: hai lần xin cùng lúc thành một lượt, job hỏng hẳn (kể cả worker chết ở
//! lượt thử cuối) thì lượt thành `failed`, khách đang dời thì lượt chờ và không ghi event vào nguồn cũ. Chạy trên cả
//! SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::TenantExports;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::tenant_exports::{actors, app_with, call};

/// Số lượt chưa xong (`pending` / `running`) của khách `tenant`.
async fn unfinished(app: &TestApp, tenant: TenantId) -> usize {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_tenant_exports"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("status")).is_in(["pending", "running"]))
        .to_owned();
    app.database().write().query_all(&select).await.unwrap().len()
}

/// Đặt trạng thái của khách `tenant` trong sổ điều khiển rồi bỏ bản cache.
async fn set_tenant_status(app: &TestApp, tenant: TenantId, status: &str) {
    let update = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new("status"), status)
        .and_where(Expr::col(Alias::new("id")).eq(tenant.as_uuid()))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
    app.registry().invalidate(tenant);
}

/// Nhiều lần xin cùng lúc (Postgres chạy song song thật) chỉ tạo một lượt; mọi lần xin nhận cùng lượt đó. Trước bản vá,
/// trên Postgres hai lần xin cùng lúc đều không thấy lượt nào và tạo hai lượt.
#[tokio::test]
async fn nhieu_lan_xin_dong_thoi_chi_mot_luot() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let requests = (0..8).map(|_| exports.request(Actor::system(), acme.id(), "manual"));
        let answers = futures_util::future::join_all(requests).await;
        let ids: Vec<Uuid> = answers.into_iter().map(|answer| answer.unwrap().id).collect();
        assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
        assert_eq!(unfinished(&app, acme.id()).await, 1);

        // Unique index một phần: chèn thẳng lượt chưa xong thứ hai bị database từ chối.
        let second = Query::insert()
            .into_table(Alias::new("kernel_tenant_exports"))
            .columns(
                ["id", "tenant_id", "status", "reason", "tables", "created_at", "updated_at"]
                    .map(Alias::new),
            )
            .values_panic([
                Uuid::now_v7().into(),
                acme.id().as_uuid().into(),
                "running".into(),
                "manual".into(),
                "[]".into(),
                Timestamp::now().into(),
                Timestamp::now().into(),
            ])
            .to_owned();
        assert!(app.database().write().execute(&second).await.is_err());

        // Lượt xong (ở đây: huỷ) thì xin được lượt mới.
        exports.cancel(Actor::system(), true, acme.id(), ids[0]).await.unwrap();
        let next = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        assert_ne!(next.id, ids[0]);
        assert_eq!(unfinished(&app, acme.id()).await, 1);
    })
    .await
    .unwrap();
}

/// Worker chết giữa lượt thử cuối của job xuất (không ghi được kết quả): lượt dọn của hàng đợi đưa job vào
/// dead-letter queue và móc `gave_up` đặt lượt xuất `failed`. Trước bản vá, lượt kẹt `running` mãi và chặn mọi lần
/// xin sau (lần xin trả lại lượt kẹt).
#[tokio::test]
async fn worker_chet_o_luot_thu_cuoi_thi_luot_xuat_that_bai() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let (status, export) = call(&app, Method::POST, &base, "owner", None).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();

        // Như worker đã lấy lượt thử cuối, đặt lượt `running`, rồi chết: hết hạn giữ từ lâu (quá ân hạn của lượt
        // dead-letter), không có kết quả.
        let crashed = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("attempts"), Expr::col(Alias::new("max_attempts")))
            .value(Alias::new("claimed_by"), "dead-worker")
            .value(Alias::new("claimed_until"), Timestamp::now() - SignedDuration::from_mins(10))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .to_owned();
        app.database().write().execute(&crashed).await.unwrap();
        let running = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(Alias::new("status"), "running")
            .and_where(Expr::col(Alias::new("id")).eq(id.parse::<Uuid>().unwrap()))
            .to_owned();
        app.database().write().execute(&running).await.unwrap();

        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "failed", "{after}");
        assert!(after["data"]["error"].as_str().unwrap().contains("worker stopped"), "{after}");

        // Không còn lượt kẹt: lần xin mới tạo lượt mới.
        let (_, again) = call(&app, Method::POST, &base, "owner", None).await;
        assert_ne!(again["data"]["id"], id.as_str(), "{again}");
    })
    .await
    .unwrap();
}

/// Khách đang dời: job xuất không chạy (hàng đợi trả về, không tính lượt thử), không ghi event xin xuất vào nguồn cũ
/// (event ghi lúc đó sẽ mất sau khi dữ liệu đã chép), không tạo link tải; dời xong thì lượt chạy và ghi bù event.
#[tokio::test]
async fn khach_dang_doi_thi_luot_xuat_cho_va_khong_ghi_event_vao_nguon_cu() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let ready = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(exports.get(acme.id(), ready.id).await.unwrap().status, "ready");

        set_tenant_status(&app, acme.id(), "moving").await;
        // Lần xin vẫn tạo lượt (bản ghi ở database điều khiển), nhưng event không ghi vào khách đang dời.
        let export = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        assert_eq!(actors(&acme, "kernel.tenant_export_requested").await.len(), 1);
        let link = exports.link(Actor::system(), acme.id(), ready.id).await.unwrap_err();
        assert_eq!(link.code(), "tenant_moving");

        // Job tới hạn nhưng khách đang dời: trả về hàng đợi, không tính lượt thử, lượt vẫn `pending`.
        let due_now = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("run_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        assert!(worker.run_once().await.unwrap() > 0);
        let attempts = Query::select()
            .column(Alias::new("attempts"))
            .from(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        let row = app.database().write().query_one(&attempts).await.unwrap().unwrap();
        assert_eq!(row.try_get::<i32>("", "attempts").unwrap(), 0);
        assert_eq!(exports.get(acme.id(), export.id).await.unwrap().status, "pending");
        assert_eq!(actors(&acme, "kernel.tenant_export_requested").await.len(), 1);

        // Dời xong: lượt chạy, event được ghi bù đúng một lần.
        set_tenant_status(&app, acme.id(), "active").await;
        app.database().write().execute(&due_now).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(exports.get(acme.id(), export.id).await.unwrap().status, "ready");
        assert_eq!(actors(&acme, "kernel.tenant_export_requested").await.len(), 2);
    })
    .await
    .unwrap();
}

/// Đường chậm khi móc `gave_up` không chạy được (tiến trình dừng ngay trước nó): job đã vào dead-letter queue mà lượt
/// vẫn `running`. Lượt dọn hằng ngày đặt `failed` cho lượt chưa xong quá 7 ngày, khách xin được lượt mới.
#[tokio::test]
async fn luot_don_dong_luot_ket_qua_bay_ngay() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap();
        let exports = app.api::<TenantExports>().unwrap();
        let stuck = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        let dead = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("failed_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .to_owned();
        app.database().write().execute(&dead).await.unwrap();
        let old = Timestamp::now() - SignedDuration::from_hours(24 * 8);
        let aged = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(Alias::new("status"), "running")
            .value(Alias::new("created_at"), old)
            .and_where(Expr::col(Alias::new("id")).eq(stuck.id))
            .to_owned();
        app.database().write().execute(&aged).await.unwrap();
        // Lượt kẹt chặn lần xin mới.
        let again = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        assert_eq!(again.id, stuck.id);

        // Vòng đầu của worker xếp lịch dọn và chạy nó.
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let after = exports.get(acme.id(), stuck.id).await.unwrap();
        assert_eq!(after.status, "failed");
        let next = exports.request(Actor::system(), acme.id(), "manual").await.unwrap();
        assert_ne!(next.id, stuck.id);
    })
    .await
    .unwrap();
}

/// Chèn một lượt xuất của khách `tenant` với trạng thái `status`; trả id (UUIDv7: lượt chèn sau có id lớn hơn).
async fn insert_export(app: &TestApp, tenant: TenantId, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_tenant_exports"))
        .columns(
            ["id", "tenant_id", "status", "reason", "tables", "created_at", "updated_at"]
                .map(Alias::new),
        )
        .values_panic([
            id.into(),
            tenant.as_uuid().into(),
            status.into(),
            "manual".into(),
            "[]".into(),
            Timestamp::now().into(),
            Timestamp::now().into(),
        ])
        .to_owned();
    app.database().write().execute(&insert).await.unwrap();
    id
}

/// Trạng thái của lượt xuất `id`.
async fn status_of(app: &TestApp, id: Uuid) -> String {
    let select = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_tenant_exports"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get::<String>("", "status").unwrap()
}

/// Bước dữ liệu của `k0009` trên dữ liệu trùng có sẵn (bản cũ, chưa có unique index, đã có hai lượt chưa xong): mỗi khách
/// giữ lượt chưa xong cũ nhất, lượt chưa xong khác thành `failed`, lượt đã xong không đổi; sau đó index chặn lượt thứ hai.
#[tokio::test]
async fn k0009_don_luot_chua_xong_trung_co_san() {
    TestDatabase::run(async |test| {
        let app = app_with(test, Arc::new(MemoryStorage::new())).await;
        let acme = app.tenant("acme").await.unwrap().id();
        let beta = app.tenant("beta").await.unwrap().id();
        let migrator = app.modules().migrator().unwrap();
        // Lùi kernel tới trước `k0009` (lùi từng migration, dừng khi đã lùi nó).
        loop {
            let reverted = migrator.down(app.database(), "kernel", 1).await.unwrap();
            assert!(!reverted.is_empty(), "k0009 not found");
            if reverted.iter().any(|state| state.name == "k0009_tenant_export_unfinished") {
                break;
            }
        }
        let oldest = insert_export(&app, acme, "pending").await;
        let running = insert_export(&app, acme, "running").await;
        let newer = insert_export(&app, acme, "pending").await;
        let done = insert_export(&app, acme, "ready").await;
        let other = insert_export(&app, beta, "running").await;

        migrator.up(app.database()).await.unwrap();
        assert_eq!(status_of(&app, oldest).await, "pending");
        assert_eq!(status_of(&app, running).await, "failed");
        assert_eq!(status_of(&app, newer).await, "failed");
        assert_eq!(status_of(&app, done).await, "ready");
        assert_eq!(status_of(&app, other).await, "running");
        assert_eq!(unfinished(&app, acme).await, 1);
        // Index đã có: lượt chưa xong thứ hai của cùng khách bị database từ chối.
        let second = Query::insert()
            .into_table(Alias::new("kernel_tenant_exports"))
            .columns(
                ["id", "tenant_id", "status", "reason", "tables", "created_at", "updated_at"]
                    .map(Alias::new),
            )
            .values_panic([
                Uuid::now_v7().into(),
                beta.as_uuid().into(),
                "pending".into(),
                "manual".into(),
                "[]".into(),
                Timestamp::now().into(),
                Timestamp::now().into(),
            ])
            .to_owned();
        assert!(app.database().write().execute(&second).await.is_err());
    })
    .await
    .unwrap();
}
