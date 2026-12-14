//! Test của `notifications.bench_seed` (file riêng: luật `raw-database` của `cargo xtask check` miễn file `*_tests.rs`).

use autoxide_testkit::bench_seed::CONFIRM;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use super::*;

async fn get(app: &TestApp, uri: &str) -> Value {
    let answer = app
        .request(Method::GET, &format!("/api/v1/notifications{uri}"))
        .token("admin")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}");
    answer.json()
}

fn ids_of(page: &Value) -> Vec<Uuid> {
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| Uuid::parse_str(row["id"].as_str().unwrap()).unwrap())
        .collect()
}

#[tokio::test]
async fn sinh_hop_thu_doc_duoc_qua_rest_roi_tu_choi_lan_hai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
        let admin = Uuid::from_u128(1);
        let users: Vec<Uuid> = (10..60).map(Uuid::from_u128).collect();
        bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[admin]).unwrap();
        bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
        let task = task(
            app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
        );
        let raw = [
            format!("confirm={CONFIRM}"),
            "count=1500".to_owned(),
            format!("ids={}", ids.display()),
        ];
        let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
        assert!(report.starts_with("Made 1500 inbox notifications (750 for 1"), "{report}");
        let all = autoxide_testkit::all_tenants(app.database());
        assert_eq!(all.read().find::<Inbox>().count().await.unwrap(), 1500);
        let mine = all.read().find::<Inbox>().filter(Inbox::USER_ID.eq(admin)).all().await;
        let mine = mine.unwrap();
        assert_eq!(mine.len(), 750);
        // Mọi dòng trong cửa sổ dọn: một lần dọn ngay lúc này không xoá gì.
        let now = Timestamp::now();
        assert!(mine.iter().all(|row| row.created_at > now - Duration::from_days(SPAN_DAYS)
            && row.done_at.is_none_or(|at| at > now - Duration::from_days(DONE_SPAN_DAYS))
            && row.done == row.done_at.is_some()
            && row.read_at.is_some() >= row.done));

        // Trang đầu hộp thư (mặc định: chưa xong), mới nhất trước; trang sau theo `next_cursor` không trùng.
        let first = get(&app, "/me/inbox?limit=50").await;
        let first_ids = ids_of(&first);
        assert_eq!(first_ids.len(), 50);
        assert!(first_ids.windows(2).all(|pair| pair[0] > pair[1]));
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let second = get(&app, &format!("/me/inbox?limit=50&cursor={cursor}")).await;
        let second_ids = ids_of(&second);
        assert_eq!(second_ids.len(), 50);
        assert!(first_ids.last().unwrap() > second_ids.first().unwrap());
        let not_done = mine.iter().filter(|row| !row.done).count();
        let unread = mine.iter().filter(|row| !row.done && row.read_at.is_none()).count();
        let unread_page = get(&app, "/me/inbox?unread=true&limit=50").await;
        assert_eq!(ids_of(&unread_page).len(), 50.min(unread));
        assert!(not_done > unread && unread > 0);
        let count = get(&app, "/me/inbox/unread-count").await;
        assert_eq!(count["data"]["unread"], unread);

        // ID mẫu: tin chưa đọc của quản trị viên; đánh dấu đã đọc thì số chưa đọc giảm một.
        let samples = bench_seed::read_ids(&ids, ADMIN_UNREAD_KEY).unwrap();
        assert_eq!(samples.len(), ADMIN_UNREAD_SAMPLES.min(unread));
        let answer = app
            .request(Method::POST, &format!("/api/v1/notifications/me/inbox/{}/read", samples[0]))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let count = get(&app, "/me/inbox/unread-count").await;
        assert_eq!(count["data"]["unread"], unread - 1);

        // Lần hai: hộp thư đã có dữ liệu → từ chối.
        let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
        assert_eq!(error.code(), "task_refused");
        std::fs::remove_file(ids).unwrap();
    })
    .await
    .unwrap();
}
