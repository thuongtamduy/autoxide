//! Việc tới với khách nguồn SAU khi hàng đợi đã rút mà trước khi mọi máy chủ thấy khách `moving` (ở đây: một job hẹn
//! giờ tới hạn trong lúc chờ settle): bước đóng băng kiểm hàng đợi lần nữa sau settle, trả khách về `maintenance` để
//! rút tiếp, không chép khi hàng đợi chưa rỗng. Không ai chạy job đó thì lượt tách hết giờ chờ và thất bại rõ ràng
//! (khách phục vụ lại); việc xong thì chạy lại lượt tách tới `done`. Lượt gộp chờ như vậy cả việc của khách nhận.

use super::*;

#[derive(serde::Serialize)]
struct Late;

impl autoxide_kernel::job::Job for Late {
    const KIND: &'static str = "kernel.late_test";
}

#[tokio::test]
async fn viec_toi_sau_khi_rut_hang_doi_thi_rut_lai_truoc_khi_chep() {
    TestDatabase::run(async |test| {
        // Không bỏ thời gian chờ settle: TTL cache 1 giây + thời gian tối đa của request 1 giây.
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "4")
            .module(Shop::default())
            .tenant("a")
            .tenant("b")
            .placement("spare")
            .user("platform", 1, &PLATFORM)
            .build()
            .await
            .unwrap();
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        // Job của `a` tới hạn sau 1 giây: lúc rút hàng đợi chưa tới hạn, trong lúc chờ settle thì tới.
        let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        let mut options = autoxide_kernel::job::EnqueueOptions::default();
        options.run_at =
            Some(autoxide_kernel::time::Timestamp::now() + jiff::SignedDuration::from_secs(1));
        autoxide_kernel::job::JobQueue::new("kernel")
            .enqueue(&write, &a, &Late, options)
            .await
            .unwrap();
        write.commit().await.unwrap();

        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let ended = service.run(started.id, "test").await.unwrap();
        assert_eq!(ended.state, "failed", "the late job must be drained before copying: {ended:?}");
        assert!(
            ended.error.clone().unwrap_or_default().contains("relocation_drain_timeout"),
            "{ended:?}"
        );
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");

        // Job đã chạy xong: tách lại được tới cuối.
        let done = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        done.sql("UPDATE kernel_jobs SET completed_at = :now WHERE kind = 'kernel.late_test'")
            .bind("now", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        done.commit().await.unwrap();
        // Event `kernel.relocation_failed` ghi ở khách nguồn: giao trước (lượt mới cũng rút hàng đợi).
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let ended = service.run(started.id, "test").await.unwrap();
        assert_eq!(ended.state, "done", "{ended:?}");
    })
    .await
    .unwrap();
}

/// Việc còn chờ ở khách NHẬN nói về dữ liệu của riêng nó: chạy sau khi gộp thì áp lên dữ liệu vừa sang. Lượt gộp chờ nó xong; không xong thì
/// thất bại trước khi chép gì, cả hai khách phục vụ lại.
#[tokio::test]
async fn gop_cho_ca_viec_cua_khach_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let dispatcher = app.modules().dispatcher().unwrap();
        let deliver = async || while dispatcher.run_once().await.unwrap() > 0 {};
        let run = async |input: RelocationInput| {
            let started = service.start(Actor::system(), &input, None, false).await.unwrap();
            deliver().await;
            service.run(started.id, "test").await.unwrap()
        };
        assert_eq!(run(split(seeded.north)).await.state, "done");
        deliver().await;
        let a = tenant(&app, "a").await;
        let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        autoxide_kernel::job::JobQueue::new("kernel")
            .enqueue(&write, &a, &Late, autoxide_kernel::job::EnqueueOptions::default())
            .await
            .unwrap();
        write.commit().await.unwrap();

        let ended = run(merge(OrgId::from_uuid(a.id().as_uuid()))).await;
        assert_eq!(ended.state, "failed", "{ended:?}");
        assert!(
            ended.error.clone().unwrap_or_default().contains("relocation_drain_timeout"),
            "{ended:?}"
        );
        for slug in ["a", "a-north"] {
            assert_eq!(tenant(&app, slug).await.status().as_str(), "active", "{slug}");
        }

        let done = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        done.sql("UPDATE kernel_jobs SET completed_at = :now WHERE kind = 'kernel.late_test'")
            .bind("now", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        done.commit().await.unwrap();
        deliver().await;
        let ended = run(merge(OrgId::from_uuid(a.id().as_uuid()))).await;
        assert_eq!(ended.state, "done", "{ended:?}");
    })
    .await
    .unwrap();
}

/// Job đã hỏng hẳn mà chưa ai chạy xong phần kết thúc (móc `gave_up`): sau khi gộp thì khách của nó không còn, nên lượt gộp
/// chờ phần đó như chờ việc tới hạn. Worker kết thúc nó rồi thì gộp được.
#[tokio::test]
async fn gop_cho_job_hong_han_chua_ket_thuc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let dispatcher = app.modules().dispatcher().unwrap();
        let run = async |input: RelocationInput| {
            let started = service.start(Actor::system(), &input, None, false).await.unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
            let ended = service.run(started.id, "test").await.unwrap();
            while dispatcher.run_once().await.unwrap() > 0 {}
            ended
        };
        assert_eq!(run(split(seeded.north)).await.state, "done");
        let north = tenant(&app, "a-north").await;
        let jobs = autoxide_testkit::all_tenants(north.database());
        let write = jobs.begin_write().await.unwrap();
        autoxide_kernel::job::JobQueue::new("kernel")
            .enqueue(&write, &north, &Late, autoxide_kernel::job::EnqueueOptions::default())
            .await
            .unwrap();
        let past = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(5);
        write
            .sql(
                "UPDATE kernel_jobs SET attempts = max_attempts, failed_at = :past, \
                 claimed_by = 'dead-worker', claimed_until = :past WHERE kind = 'kernel.late_test'",
            )
            .bind("past", past)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let root = OrgId::from_uuid(tenant(&app, "a").await.id().as_uuid());
        let ended = run(merge(root)).await;
        assert_eq!(ended.state, "failed", "{ended:?}");
        let error = ended.error.unwrap_or_default();
        assert!(error.contains("relocation_drain_timeout"), "{error}");
        app.modules().worker(1).unwrap().run_once().await.unwrap();
        let ended = run(merge(root)).await;
        assert_eq!(ended.state, "done", "{ended:?}");
    })
    .await
    .unwrap();
}
