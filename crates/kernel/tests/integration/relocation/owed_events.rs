//! Event của khách còn nợ ở database điều khiển (`kernel.record_tenant_event`) khi khách bị gộp: dữ liệu và nhật ký của
//! khách sang khách nhận, nên event cũng sang đó.

use super::*;
use crate::control_events::{payload_owed, run_again};

const WHO: &str = "WHO-AND-WHY";

/// `(khách, chủ thể)` của event mang lý do [`WHO`] ở `database`.
async fn found(database: &Database) -> Vec<(Uuid, Option<String>)> {
    autoxide_testkit::all_tenants(database)
        .read_latest()
        .sql("SELECT tenant_id, subject FROM kernel_events WHERE payload LIKE :who")
        .bind("who", format!("%{WHO}%"))
        .all()
        .await
        .unwrap()
}

/// Placement của khách hỏng đúng lúc khách bị đổi, rồi sống lại và khách bị gộp trước khi job tới giờ thử lại.
#[tokio::test]
async fn event_con_no_theo_khach_sang_khach_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let branch = split(seeded.north);
        let started = service.start(Actor::system(), &branch, None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        let north = tenant(&app, "a-north").await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}

        let away = "ALTER TABLE kernel_events RENAME TO kernel_events_away";
        north.database().write().execute_unprepared(away).await.unwrap();
        let url = format!("/api/v1/kernel/tenants/{}", north.id());
        let answer = app
            .request(autoxide_testkit::http::Method::PATCH, &url)
            .token("operator")
            .json(json!({"name": "Renamed", "reason": WHO}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200);
        let worker = app.modules().worker(8).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let back = "ALTER TABLE kernel_events_away RENAME TO kernel_events";
        north.database().write().execute_unprepared(back).await.unwrap();

        let payload = payload_owed(a.database()).await;
        let into = merge(OrgId::from_uuid(a.id().as_uuid()));
        let started = service.start(Actor::system(), &into, None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        assert_eq!(found(a.database()).await, []);

        // Tới giờ thử lại; chạy hai lần vẫn một event.
        for _ in 0..2 {
            run_again(a.database(), &payload).await;
            while worker.run_once().await.unwrap() > 0 {}
        }
        let done = "SELECT COUNT(*) FROM kernel_jobs \
                    WHERE kind = 'kernel.record_tenant_event' AND completed_at IS NOT NULL";
        let all = autoxide_testkit::all_tenants(a.database());
        assert_eq!(all.read_latest().sql(done).all::<(i64,)>().await.unwrap(), [(1,)]);
        let subject = format!("kernel.tenant:{}", north.id());
        assert_eq!(found(a.database()).await, [(a.id().as_uuid(), Some(subject))]);
        assert_eq!(found(north.database()).await, []);
    })
    .await
    .unwrap();
}
