//! Việc tới hạn đúng lúc lượt tách / gộp đang chạy: worker của cả hai database nhận việc giữa mọi bước, bước nào cũng chạy
//! lại như sau một lần chết. Mỗi việc vẫn chạy đúng một lần, ở khách giữ bản ghi, sau khi khách đó phục vụ.

use super::*;

/// Worker chạy hết việc tới hạn. Mỗi lần một giờ sau: việc bị trả về hàng đợi (khách đang dời) lại tới hạn.
async fn work(app: &TestApp) {
    app.clock().advance(Duration::from_hours(1));
    while app.run_jobs().await.unwrap() > 0 {}
}

/// Chạy hết lượt `run`: sau mỗi bước worker chạy hết việc tới hạn, trạng thái lùi về trước bước đó, bước chạy lại, worker
/// chạy lần nữa. Tới bước đóng băng xong thì `due` làm việc hẹn giờ tới hạn.
async fn step_while_workers_run(app: &TestApp, run: Uuid, due: impl Fn()) {
    let service = app.api::<TenantRelocations>().unwrap();
    let mut state = service.get(run).await.unwrap().state;
    while state != "done" {
        let next = service.step(run, "first").await.unwrap().state;
        if state == "planned" {
            // Bài này tự chạy từng bước: job chạy tiếp lượt khi lệnh bị đóng thì không được chen vào.
            super::super::planned::without_job(app).await;
            due();
            work(app).await;
        } else {
            work(app).await;
            // Bước chuyển đổi trạng thái khách và lượt trong cùng một transaction: không có lúc nào chỉ một bên đổi.
            if state != "verified" {
                docs::rewind(app, run, &state).await;
                assert_eq!(service.step(run, "second").await.unwrap().state, next);
                work(app).await;
            }
        }
        state = next;
    }
}

#[tokio::test]
async fn work_that_comes_due_during_a_run_runs_once_after_it() {
    TestDatabase::run(async |test| {
        let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
        test.clock().set(start);
        let (library, runs) = Library::new();
        let app = library_app(test, library).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let (north, south) = (seeded.north.as_uuid(), seeded.south.as_uuid());
        let going = row(&a, "library_book", "going", &[("org_id", north)]).await;
        let staying = row(&a, "library_book", "staying", &[("org_id", south)]).await;
        let at = start + Duration::from_hours(9);
        for book in [going, staying] {
            queue(&a, &Publish { book: Book { id: book } }, at, None).await;
        }
        let ran = |expected: &[Uuid]| {
            let mut found: Vec<Uuid> =
                runs.lock().unwrap().drain(..).map(|(_, tenant, _)| tenant).collect();
            found.sort_unstable();
            let mut expected = expected.to_vec();
            expected.sort_unstable();
            assert_eq!(found, expected);
        };
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        step_while_workers_run(&app, started.id, || test.clock().set(at)).await;
        work(&app).await;
        ran(&[a.id().as_uuid(), north]);

        // Gộp ngược: việc tới hạn trong lúc gộp chạy ở khách nhận.
        let moved = tenant(&app, "a-north").await;
        let later = Timestamp::now() + Duration::from_hours(9);
        queue(&moved, &Publish { book: Book { id: going } }, later, None).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let root = OrgId::from_uuid(a.id().as_uuid());
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        step_while_workers_run(&app, started.id, || test.clock().set(later)).await;
        work(&app).await;
        ran(&[a.id().as_uuid()]);
    })
    .await
    .unwrap();
}
