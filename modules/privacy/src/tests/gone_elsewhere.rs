//! Lượt quét hằng ngày với người mà CHỈ module khác giữ dữ liệu (`PersonalData::people`): tìm ra và dọn, module này không có dòng nào về họ; một
//! module không nêu được danh sách không giữ lại người của module khác; module kẹt không làm mỗi đêm thêm một event. Chạy trên SQLite và
//! Postgres.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::accounts::{Accounts, Gate};
use super::finishing::{Shelf, ShelfModule};
use super::*;
use crate::entity::{ConsentState, Request, Subject};

async fn app_with(test: &TestDatabase) -> (TestApp, Arc<Shelf>, Arc<Gate>) {
    let (gate, shelf) = (Arc::new(Gate::default()), Arc::new(Shelf::default()));
    let app = TestApp::builder(test)
        .user("dpo", DPO, &ALL)
        .module(Accounts::new(gate.clone()))
        .module(crate::module())
        .module(ShelfModule(shelf.clone()))
        .build()
        .await
        .unwrap();
    (app, shelf, gate)
}

async fn days(app: &TestApp, days: i64) {
    for _ in 0..days * 4 {
        app.clock().advance(Duration::from_hours(6));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

/// Những người đã được báo xoá ở khách này, mỗi event một lần.
async fn told(app: &TestApp) -> Vec<String> {
    let read = autoxide_testkit::all_tenants(app.database());
    let sql = "SELECT subject FROM auth_events ORDER BY id";
    let rows: Vec<(String,)> = read.read_latest().sql(sql).all().await.unwrap();
    rows.into_iter().map(|(subject,)| subject).collect()
}

/// Hơn một lô người, chỉ module kia giữ dữ liệu: đúng những người không còn tài khoản mất dữ liệu, mỗi người một event, chạy lại không thêm.
#[tokio::test]
async fn nguoi_chi_co_du_lieu_o_module_khac() {
    TestDatabase::run(async |test| {
        let (app, shelf, gate) = app_with(test).await;
        let people: Vec<Uuid> = (0..1100).map(|n| Uuid::from_u128(0x1_0000 + n)).collect();
        shelf.items.lock().unwrap().extend(people.iter().map(|id| (*id, 1)));
        // Cả người có ID lớn nhất: job đầu chỉ đi hai trang (test), job kế phải đi nốt.
        let last = people.last().copied();
        let gone: BTreeSet<Uuid> = people.iter().copied().step_by(100).chain(last).collect();
        gate.deleted.lock().unwrap().extend(gone.iter().copied());
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        assert!(!read.find::<ConsentState>().exists().await.unwrap());
        assert!(!read.find::<Request>().exists().await.unwrap());
        assert!(!read.find::<Subject>().exists().await.unwrap());

        days(&app, 2).await;
        let empty = |shelf: &Shelf| -> BTreeSet<Uuid> {
            let items = shelf.items.lock().unwrap();
            items.iter().filter(|(_, count)| **count == 0).map(|(id, _)| *id).collect()
        };
        assert_eq!(empty(&shelf), gone);
        assert_eq!(told(&app).await.len(), gone.len());
        days(&app, 2).await;
        assert_eq!(told(&app).await.len(), gone.len(), "chạy lại");
    })
    .await
    .unwrap();
}

/// Module kia không nêu được danh sách: người của module này vẫn được dọn, job báo hỏng; nêu được rồi thì dọn nốt.
#[tokio::test]
async fn module_khong_neu_duoc_khong_giu_nguoi_cua_module_khac() {
    TestDatabase::run(async |test| {
        let (app, shelf, gate) = app_with(test).await;
        let (here, there) = (Uuid::from_u128(ADA), Uuid::from_u128(BOB));
        let body = json!({"user_id": here, "kind": "access", "channel": "paper", "details": "Called."});
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        shelf.items.lock().unwrap().insert(there, 1);
        while app.run_jobs().await.unwrap() > 0 {}
        gate.deleted.lock().unwrap().extend([here, there]);
        shelf.unlisted.store(true, Ordering::SeqCst);
        days(&app, 1).await;
        assert_eq!(told(&app).await, [format!("auth.user:{here}")]);
        let failing = "SELECT last_error FROM privacy_jobs WHERE kind = 'privacy.forget_gone' AND last_error IS NOT NULL";
        let read = autoxide_testkit::all_tenants(app.database());
        let errors: Vec<(String,)> = read.read_latest().sql(failing).all().await.unwrap();
        assert!(errors.iter().any(|(error,)| error.contains("shelf")), "{errors:?}");

        shelf.unlisted.store(false, Ordering::SeqCst);
        days(&app, 2).await;
        assert_eq!(told(&app).await.len(), 2);
        assert_eq!(shelf.items.lock().unwrap()[&there], 0);
    })
    .await
    .unwrap();
}

/// Module kia chưa dọn được suốt nhiều ngày: chờ một event, không thêm event mỗi đêm; hết kẹt thì xong.
#[tokio::test]
async fn module_ket_thi_khong_them_event_moi_dem() {
    TestDatabase::run(async |test| {
        let (app, shelf, gate) = app_with(test).await;
        let ada = Uuid::from_u128(ADA);
        shelf.items.lock().unwrap().insert(ada, 1);
        gate.deleted.lock().unwrap().insert(ada);
        *shelf.stuck.lock().unwrap() = true;
        days(&app, 4).await;
        assert_eq!(told(&app).await, [format!("auth.user:{ada}")]);
        assert_eq!(shelf.items.lock().unwrap()[&ada], 1);
        *shelf.stuck.lock().unwrap() = false;
        days(&app, 1).await;
        assert_eq!(shelf.items.lock().unwrap()[&ada], 0);
        // Xong rồi mà có dữ liệu mới (module ghi muộn): lượt sau báo lại.
        shelf.items.lock().unwrap().insert(ada, 1);
        days(&app, 2).await;
        assert_eq!(shelf.items.lock().unwrap()[&ada], 0);
        assert_eq!(told(&app).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Module giữ dữ liệu của người đó tạm thời không nêu được danh sách: chưa biết có giữ hay không, nên mời gọi lại (503), không nói "không có
/// ai" (404) với người có quyền yêu cầu. Module khác nêu ra họ thì đủ rồi.
#[tokio::test]
async fn module_khong_tra_loi_thi_moi_goi_lai() {
    TestDatabase::run(async |test| {
        let (app, shelf, gate) = app_with(test).await;
        let absent = Uuid::from_u128(BOB);
        shelf.items.lock().unwrap().insert(absent, 1);
        gate.elsewhere.lock().unwrap().insert(absent);
        shelf.unlisted.store(true, Ordering::SeqCst);
        let ask = async |id: Uuid| {
            let body = json!({"user_id": id, "kind": "delete", "channel": "paper", "details": "By letter."});
            let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            (status, body["code"].as_str().unwrap_or_default().to_owned())
        };
        let later = (StatusCode::SERVICE_UNAVAILABLE, "kernel.subject_data_failed".to_owned());
        assert_eq!(ask(absent).await, later);
        shelf.unlisted.store(false, Ordering::SeqCst);
        assert_eq!(ask(absent).await.0, StatusCode::CREATED);
        // Nay chính module này có dòng về họ.
        shelf.unlisted.store(true, Ordering::SeqCst);
        assert_eq!(ask(absent).await.0, StatusCode::CREATED);
    })
    .await
    .unwrap();
}

/// Khách tách ra từ khách khác giữ dữ liệu của người không có tài khoản ở đây, chỉ ở một module khác. Lượt quét không đụng tới họ; họ xin
/// chính khách này xoá thì nhân sự ghi được yêu cầu, xoá được mọi module, và yêu cầu tự đóng kèm bằng chứng. Người có tài khoản ở đây vẫn đi
/// đường xoá tài khoản; ID không ai giữ dữ liệu là 404.
#[tokio::test]
async fn nguoi_khong_co_tai_khoan_o_day_xin_xoa() {
    TestDatabase::run(async |test| {
        let (app, shelf, gate) = app_with(test).await;
        let (here, absent, unknown) =
            (Uuid::from_u128(ADA), Uuid::from_u128(BOB), Uuid::from_u128(0xdead));
        shelf.items.lock().unwrap().extend([(here, 1), (absent, 3)]);
        gate.elsewhere.lock().unwrap().extend([absent, unknown]);
        days(&app, 2).await;
        assert_eq!(shelf.items.lock().unwrap()[&absent], 3, "không ai xin xoá");

        let subject = |id: Uuid| json!({"kind": "user", "value": id});
        for (id, expected) in [
            (here, StatusCode::OK),
            (absent, StatusCode::OK),
            (unknown, StatusCode::NOT_FOUND),
        ] {
            let body = Some(subject(id));
            let (status, body) = rest(&app, "POST", "/subjects/resolve", "dpo", body).await;
            assert_eq!(status, expected, "{body}");
        }
        let asked = json!({"user_id": absent, "kind": "delete", "channel": "paper", "details": "By letter."});
        let (status, asked) = rest(&app, "POST", "/requests", "dpo", Some(asked)).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let erase = async |id: Uuid, body| {
            let path = format!("/subjects/{id}/erase");
            let (status, body) = rest(&app, "POST", &path, "dpo", Some(body)).await;
            (status, body["code"].as_str().unwrap_or_default().to_owned())
        };
        let refused = (StatusCode::CONFLICT, "privacy.subject_is_user".to_owned());
        assert_eq!(erase(here, json!({})).await, refused);
        let (status, _) = erase(absent, json!({"value": "x@example.com"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(erase(absent, json!({})).await.0, StatusCode::NO_CONTENT);
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        assert_eq!(told(&app).await, [format!("auth.user:{absent}")]);
        let left = shelf.items.lock().unwrap().clone();
        assert_eq!((left[&absent], left[&here]), (0, 1));
        let path = format!("/requests/{}", asked["data"]["id"].as_str().unwrap());
        let (_, closed) = rest(&app, "GET", &path, "dpo", None).await;
        assert_eq!(closed["data"]["status"], "completed", "{closed}");
        assert_eq!(closed["data"]["evidence"]["account_deleted"]["remaining"], json!({}));
        assert_eq!(erase(absent, json!({})).await.0, StatusCode::NOT_FOUND, "đã xoá");
    })
    .await
    .unwrap();
}
