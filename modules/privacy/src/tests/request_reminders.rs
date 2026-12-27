//! Lời nhắc nói về hạn nào: hạn đổi giữa chừng, job chạy trễ.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, app, rest};
use crate::entity::Request;
use crate::service::{Due, reminder_after};

/// Chạy hết job; trả (hạn, đã quá hạn) của mọi lời nhắc từ đầu, theo thứ tự.
async fn announced(app: &TestApp) -> Vec<(Timestamp, bool)> {
    while app.run_jobs().await.unwrap() > 0 {}
    let read = autoxide_testkit::all_tenants(app.database());
    let sql =
        "SELECT payload FROM privacy_events WHERE name = 'privacy.request_deadline' ORDER BY id";
    let rows: Vec<(String,)> = read.read_latest().sql(sql).all().await.unwrap();
    rows.iter()
        .map(|(payload,)| {
            let payload: Value = serde_json::from_str(payload).unwrap();
            (instant(&payload["due_at"]), payload["overdue"].as_bool().unwrap())
        })
        .collect()
}

fn instant(value: &Value) -> Timestamp {
    Timestamp::parse_rfc3339(value.as_str().unwrap()).unwrap()
}

/// Yêu cầu xoá của Ada: đường dẫn, hạn phản hồi, hạn thực hiện (20 ngày).
async fn request(app: &TestApp) -> (String, Timestamp, Timestamp) {
    let body = json!({"user_id": Uuid::from_u128(ADA), "kind": "delete", "channel": "paper", "details": "Please."});
    let (status, created) = rest(app, "POST", "/requests", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    let path = format!("/requests/{}", data["id"].as_str().unwrap());
    (path, instant(&data["respond_by"]), instant(&data["due_at"]))
}

async fn change(app: &TestApp, path: &str, body: Value) -> Timestamp {
    let (status, answer) = rest(app, "PATCH", path, "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    instant(&answer["data"]["due_at"])
}

async fn days(app: &TestApp, days: i64) {
    for _ in 0..days {
        app.clock().advance(Duration::from_days(1));
        announced(app).await;
    }
}

/// Chưa phản hồi, hạn thực hiện rút từ 30 còn 20 ngày khi chỉ còn một ngày: lời nhắc nêu hạn thực hiện sắp tới, không lặp
/// lại hạn phản hồi đã nhắc.
#[tokio::test]
async fn han_rut_ngan_sap_toi_thi_nhac_dung_han_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (path, respond_by, _) = request(&app).await;
        change(&app, &path, json!({"third_parties": true})).await;
        days(&app, 19).await;
        let told = vec![(respond_by, false), (respond_by, true)];
        assert_eq!(announced(&app).await, told);
        let due = change(&app, &path, json!({"third_parties": false})).await;
        assert!(due > Timestamp::now());
        app.clock().advance(Duration::from_hours(2));
        assert_eq!(announced(&app).await[2..], [(due, false)]);
        days(&app, 2).await;
        assert_eq!(announced(&app).await[2..], [(due, false), (due, true)]);
    })
    .await
    .unwrap();
}

/// Bật tắt bên thứ ba khi hạn thực hiện còn xa: không thêm lời nhắc nào.
#[tokio::test]
async fn doi_han_con_xa_thi_khong_nhac_lai_han_cu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (path, ..) = request(&app).await;
        days(&app, 5).await;
        assert_eq!(announced(&app).await.len(), 2, "hạn phản hồi: sắp tới, đã qua");
        for _ in 0..3 {
            for third_parties in [true, false] {
                change(&app, &path, json!({"third_parties": third_parties})).await;
                app.clock().advance(Duration::from_hours(2));
                assert_eq!(announced(&app).await.len(), 2);
            }
        }
    })
    .await
    .unwrap();
}

/// Job nhắc nghỉ ba tuần (module tắt, máy chủ dừng): khi chạy lại thì cả hạn phản hồi và hạn thực hiện đều được nhắc.
#[tokio::test]
async fn job_nghi_lau_thi_nhac_moi_han_da_qua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, respond_by, due) = request(&app).await;
        assert!(announced(&app).await.is_empty());
        app.clock().advance(Duration::from_days(21));
        let told = vec![(respond_by, true), (due, true)];
        assert_eq!(announced(&app).await, told);
        days(&app, 3).await;
        assert_eq!(announced(&app).await, told, "mỗi hạn một lần");
    })
    .await
    .unwrap();
}

/// Phản hồi đúng lúc lời nhắc của hạn phản hồi đang chờ job: hạn đó xong rồi, và hạn thực hiện còn xa nên không nhắc gì.
#[tokio::test]
async fn phan_hoi_truoc_khi_job_chay_thi_khong_nhac_han_con_xa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (path, respond_by, due) = request(&app).await;
        assert!(announced(&app).await.is_empty());
        let left = respond_by.as_unix_seconds() - Timestamp::now().as_unix_seconds();
        app.clock().advance(Duration::from_secs(left - 3600));
        change(&app, &path, json!({"responded": true})).await;
        app.clock().advance(Duration::from_hours(2));
        assert!(announced(&app).await.is_empty());
        let left = due.as_unix_seconds() - Timestamp::now().as_unix_seconds();
        app.clock().advance(Duration::from_secs(left - 3600));
        assert_eq!(announced(&app).await, [(due, false)]);
    })
    .await
    .unwrap();
}

/// Gia hạn đúng lúc lời nhắc "sắp tới hạn" đã tới mốc mà job chưa chạy: hạn cũ không còn, không nhắc lời nào — kể cả nhắc
/// lại hạn phản hồi đã nhắc từ đầu. Tới mốc của hạn mới thì nhắc đúng hạn mới.
#[tokio::test]
async fn gia_han_khi_loi_nhac_dang_cho_thi_khong_nhac_thua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (path, respond_by, due) = request(&app).await;
        days(&app, 5).await;
        let told = vec![(respond_by, false), (respond_by, true)];
        assert_eq!(announced(&app).await, told);
        let left = due.as_unix_seconds() - Timestamp::now().as_unix_seconds();
        app.clock().advance(Duration::from_secs(left - 3600));
        let extend = json!({"days": 10, "reason": "Archive on tape."});
        let (status, answer) =
            rest(&app, "POST", &format!("{path}/extend"), "dpo", Some(extend)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let extended = instant(&answer["data"]["due_at"]);
        assert!(extended > due);
        app.clock().advance(Duration::from_hours(2));
        assert_eq!(announced(&app).await, told);
        days(&app, 11).await;
        assert_eq!(announced(&app).await[2..], [(extended, false), (extended, true)]);
    })
    .await
    .unwrap();
}

/// Bản 0.8.0 đặt lần nhắc của dòng ghi trễ bằng lúc ghi, không bằng mốc của hạn: sau khi nâng cấp vẫn được nhắc.
#[tokio::test]
async fn dong_ghi_tre_cua_ban_truoc_van_duoc_nhac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let late = Timestamp::now() - Duration::from_days(25);
        let body = json!({"user_id": Uuid::from_u128(ADA), "kind": "delete", "channel": "paper", "received_at": late});
        let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<Request>()
            .set(Request::REMIND_AT, Some(Timestamp::now()))
            .filter(Request::KIND.eq("delete".to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        app.clock().advance(Duration::from_hours(2));
        let data = &created["data"];
        let told = vec![(instant(&data["respond_by"]), true), (instant(&data["due_at"]), true)];
        assert_eq!(announced(&app).await, told);
        days(&app, 2).await;
        assert_eq!(announced(&app).await, told, "mỗi hạn một lần");
    })
    .await
    .unwrap();
}

/// Dòng của bản 0.8.0 (lần nhắc đặt bằng lúc ghi, sau mọi mốc của hạn) được sửa trước khi job chạy: không biết lời nhắc đang chờ nói
/// về hạn nào thì giữ nó, không coi là của một hạn đã dời.
#[test]
fn sua_dong_cua_ban_truoc_khong_mat_loi_nhac_dang_cho() {
    let start = Timestamp::from_unix(1_800_000_000, 0).unwrap();
    let due =
        Due::new("complete", start, start + Duration::from_hours(48), Duration::from_hours(24));
    let written = start + Duration::from_hours(60);
    let now = written + Duration::from_hours(1);
    let due = [due];
    assert_eq!(reminder_after(Some(written), &due, &due, now), Some(written));
}
