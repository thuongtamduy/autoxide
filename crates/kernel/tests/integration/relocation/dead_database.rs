//! Database của một trong hai khách hỏng hẳn khi lượt gộp đang chạy.

use super::overtaken::{Due, create, gated, gated_draining, id_of, service, sql};
use super::planned::{settle, split, status};
use super::*;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::tenancy::NewTenant;
use std::sync::atomic::Ordering;

/// Database của `spare` hỏng hẳn: không mở lại được, tới khi trả lại URL (kết quả của hàm này).
async fn kill_spare(app: &TestApp) -> String {
    let read = autoxide_testkit::all_tenants(app.database());
    let url = "SELECT url_sealed FROM kernel_placements WHERE name = 'spare'";
    let url: Vec<(String,)> = read.read().sql(url).all().await.unwrap();
    spare_at(app, "gone").await;
    autoxide_kernel::host::tenancy::close_placements(app.registry()).await;
    url[0].0.clone()
}

async fn spare_at(app: &TestApp, url: &str) {
    let update = Query::update()
        .table(Alias::new("kernel_placements"))
        .value(Alias::new("url_sealed"), url)
        .and_where(Expr::col(Alias::new("name")).eq("spare"))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
}

/// Gộp `from` vào `into` (hai khách riêng, một ở database chính, một ở `spare`), đã đóng băng.
async fn frozen_merge(app: &TestApp, from: &str, into: &str) -> Uuid {
    let new = NewTenant::new("far", "F").placement(Some("spare".to_owned()));
    create(app, new).await;
    settle(app).await;
    let input = RelocationInput::new(RelocationKind::Merge, from, "A test.")
        .into(Some(into.to_owned()))
        .under_org(Some(id_of(app, into).await));
    let run = service(app).start(Actor::system(), &input, None, false).await.unwrap().id;
    assert_eq!(service(app).step(run, "test").await.unwrap().state, "frozen");
    run
}

/// Database của MỘT trong hai khách hỏng hẳn trước khi chép gì: sau một giờ lượt lùi, khách kia phục vụ lại.
#[tokio::test]
async fn a_dead_database_does_not_hold_the_other_tenant_of_a_merge() {
    for (from, into) in [("far", "a"), ("a", "far")] {
        TestDatabase::run(async |test| {
            let (app, _, _) = gated(test).await;
            let run = frozen_merge(&app, from, into).await;
            kill_spare(&app).await;
            service(&app).run(run, "test").await.unwrap_err();
            assert_eq!(status(&app, "a").await, "moving");
            test.clock().advance(Duration::from_mins(61));
            let ended = service(&app).run(run, "test").await;
            let row = service(&app).get(run).await.unwrap();
            assert_eq!(row.state, "failed", "{ended:?}");
            assert_eq!(status(&app, "a").await, "active");
            let marks = row.error.unwrap().contains("may stay marked failed");
            assert_eq!(marks, from == "far", "only the source tenant has marks");
            if from == "a" {
                // Tên placement và câu của database chỉ cho nhân sự nền tảng.
                let own = service(&app).get_own(&tenant(&app, "a").await, run).await.unwrap();
                assert!(!serde_json::to_string(&own).unwrap().contains("spare"), "{own:?}");
                let error = own.error.unwrap();
                assert!(error.starts_with("A database or file storage"), "{error}");
            }
        })
        .await
        .unwrap();
    }
}

/// Đích hỏng khi có thể đã nhận dòng: chưa hỏi được thì KHÔNG lùi, dữ liệu có thể đã sang; đích sống lại thì đi tiếp tới xong.
#[tokio::test]
async fn a_merge_that_may_have_copied_waits_for_its_target() {
    TestDatabase::run(async |test| {
        let (app, _, _) = gated(test).await;
        let run = frozen_merge(&app, "a", "far").await;
        assert_eq!(service(&app).step(run, "test").await.unwrap().state, "copied");
        // Tiến trình chết ngay sau khi đích commit, trước khi trạng thái được ghi.
        sql(&app, "UPDATE kernel_relocations SET state = 'frozen'").await;
        let url = kill_spare(&app).await;
        for _ in 0..3 {
            test.clock().advance(Duration::from_mins(61));
            service(&app).run(run, "test").await.unwrap_err();
        }
        assert_eq!(service(&app).get(run).await.unwrap().state, "frozen");
        assert_eq!(status(&app, "a").await, "moving");
        spare_at(&app, &url).await;
        let done = service(&app).run(run, "test").await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}

/// Lần hỏng đã qua không cộng vào lần hỏng sau: giữa hai lần, lượt chỉ chờ hàng đợi cạn.
#[tokio::test]
async fn a_failure_that_passed_does_not_count_towards_the_next() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated_draining(test, "86400").await;
        settle(&app).await;
        let a = tenant(&app, "a").await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, true).await.unwrap().id;
        door.freeze.store(true, Ordering::SeqCst);
        let breaks = async {
            let url = kill_spare(&app).await;
            // Việc mà một worker khác đang giữ: hàng đợi chưa cạn.
            let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
            let queue = JobQueue::new("kernel");
            queue.enqueue(&write, &a, &Due, EnqueueOptions::default()).await.unwrap();
            write
                .sql("UPDATE kernel_jobs SET claimed_until = :until WHERE kind = :kind")
                .bind("until", autoxide_kernel::time::Timestamp::now() + Duration::from_hours(48))
                .bind("kind", Due::KIND.to_owned())
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
            url
        };
        let mut url = String::new();
        tokio::join!(settle(&app), door.meanwhile(async { url = breaks.await }));
        let failed = service(&app).get(run).await.unwrap().error.unwrap();
        assert!(failed.starts_with("tenant_move_unreachable"), "{failed}");
        spare_at(&app, &url).await;
        for _ in 0..3 {
            test.clock().advance(Duration::from_mins(30));
            settle(&app).await;
        }
        kill_spare(&app).await;
        test.clock().advance(Duration::from_mins(1));
        settle(&app).await;
        assert_eq!(service(&app).get(run).await.unwrap().state, "planned");
        assert_eq!(status(&app, "a").await, "maintenance");
        spare_at(&app, &url).await;
        sql(&app, "DELETE FROM kernel_jobs WHERE kind = 'kernel.due_in_a_test'").await;
        test.clock().advance(Duration::from_mins(10));
        settle(&app).await;
        let done = service(&app).get(run).await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}
