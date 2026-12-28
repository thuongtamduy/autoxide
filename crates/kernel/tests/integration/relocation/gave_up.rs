//! Job tách / gộp chạy hết lượt thử: lỗi được ghi vào lượt, và khi đích chưa nhận gì thì lượt kết thúc `failed`, các khách
//! phục vụ lại — không để khách trả 503 mãi mà không ai biết vì sao. Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::time::Timestamp;

/// Bắt đầu lượt `input` kèm job nền; trả ID của lượt và của job.
async fn started(app: &TestApp, input: &RelocationInput) -> (Uuid, Uuid) {
    let service = app.api::<TenantRelocations>().unwrap();
    let id = service.start(Actor::system(), input, None, true).await.unwrap().id;
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_jobs"))
        .and_where(Expr::col(Alias::new("kind")).eq("kernel.relocate"))
        .and_where(Expr::col(Alias::new("completed_at")).is_null())
        // Job thứ hai của lượt chỉ xem lại sau một ngày.
        .order_by(Alias::new("run_at"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    let job = app.database().write().query_one(&select).await.unwrap().unwrap();
    (id, job.try_get("", "id").unwrap())
}

/// Như worker đã nhận lượt thử cuối của job, giành lease của lượt rồi chết: hạn giữ job hết từ lâu, lease còn.
async fn crash(app: &TestApp, id: Uuid, job: Uuid) {
    let control = app.database().write();
    let gone = Timestamp::now() - jiff::SignedDuration::from_mins(10);
    let crashed = Query::update()
        .table(Alias::new("kernel_jobs"))
        .value(Alias::new("attempts"), Expr::col(Alias::new("max_attempts")))
        .value(Alias::new("claimed_by"), "dead-worker")
        .value(Alias::new("claimed_until"), gone)
        .and_where(Expr::col(Alias::new("id")).eq(job))
        .to_owned();
    control.execute(&crashed).await.unwrap();
    let leased = Query::update()
        .table(Alias::new("kernel_relocations"))
        .value(Alias::new("runner"), format!("job-{job}"))
        .value(Alias::new("runner_until"), Timestamp::now() + jiff::SignedDuration::from_mins(1))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    control.execute(&leased).await.unwrap();
}

async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap();
    while worker.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn job_tach_bo_cuoc_thi_luot_that_bai_va_khach_phuc_vu_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let (id, job) = started(&app, &split(seeded.north)).await;
        assert_eq!(service.step(id, "test").await.unwrap().state, "frozen");
        assert_ne!(tenant(&app, "a").await.status().as_str(), "active");
        crash(&app, id, job).await;
        drain(&app).await;
        let ended = service.get(id).await.unwrap();
        assert_eq!(ended.state, "failed", "{ended:?}");
        assert!(ended.error.is_some(), "{ended:?}");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        // Làm lại từ đầu được, tới xong (bộ phát của máy chủ giao event của lượt trước).
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let again =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let again = service.run(again.id, "test").await.unwrap();
        assert_eq!(again.state, "done", "{again:?}");
        let north = tenant(&app, "a-north").await;
        assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
    })
    .await
    .unwrap();
}

/// Bên khác (lệnh `--resume`) đang giữ lượt: job bỏ cuộc không đụng vào.
#[tokio::test]
async fn job_bo_cuoc_khong_dung_luot_ben_khac_dang_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let (id, job) = started(&app, &split(seeded.north)).await;
        assert_eq!(service.step(id, "test").await.unwrap().state, "frozen");
        crash(&app, id, job).await;
        let other = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("runner"), "someone-else")
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        app.database().write().execute(&other).await.unwrap();
        drain(&app).await;
        assert_eq!(service.get(id).await.unwrap().state, "frozen");

        // Móc chạy lại đúng lúc bên khác vừa trả lượt giữa hai bước của nó: vẫn không đụng vào.
        assert_eq!(service.step(id, "someone-else").await.unwrap().state, "copied");
        let lapsed = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(
                Alias::new("claimed_until"),
                Timestamp::now() - jiff::SignedDuration::from_secs(1),
            )
            .and_where(Expr::col(Alias::new("id")).eq(job))
            .to_owned();
        app.database().write().execute(&lapsed).await.unwrap();
        drain(&app).await;
        assert_eq!(service.get(id).await.unwrap().state, "copied");
        assert_eq!(service.run(id, "someone-else").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}
