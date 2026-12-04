//! Mục chờ kẹt `resolving`: lệnh khớp / nhận số thực thu đã nhận mục rồi hỏng trước khi đóng mục (lỗi ở transaction
//! cuối, tiến trình dừng). Gọi lại cùng cách xử lý hoàn tất mục — không trả mục kẹt như đã xong —, lịch
//! `ledger.finish_resolving` hoàn tất mục đứng yên; ghi thu và bút toán đúng một lần.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::entity::Exception;
use crate::payments_tests::{app, call, clearing, drain, exceptions, pay, status, vnd, webhook};

/// Thanh toán 100.000 mà đối tác báo thu 90.000: mục `amount_mismatch` mở; trả (ID thanh toán, ID mục).
async fn short_paid(
    app: &autoxide_testkit::TestApp,
    gateway: &autoxide_testkit::FakePaymentGateway,
) -> (Uuid, Uuid) {
    let short = pay(app, 100_000, "S").await;
    assert_eq!(webhook(app, gateway.paid(short.id, vnd(90_000), "evt-s")).await, StatusCode::OK);
    drain(app).await;
    let open = exceptions(app).await;
    assert_eq!(open.len(), 1, "{open:?}");
    (short.id, open[0]["id"].as_str().unwrap().parse().unwrap())
}

/// Mục `id` như lúc một lệnh `accept_received` cho thanh toán `payment` đã nhận mục rồi dừng, `minutes` phút trước.
async fn stuck(app: &autoxide_testkit::TestApp, id: Uuid, payment: Uuid, minutes: i64) {
    let write = app.default_tenant().db().begin_write().await.unwrap();
    write
        .update::<Exception>()
        .set(Exception::STATUS, "resolving".to_owned())
        .set(Exception::RESOLUTION, Some("accept_received".to_owned()))
        .set(Exception::CLAIMED_PAYMENT_ID, Some(payment))
        .set(Exception::CLAIM_ID, Some(Uuid::from_u128(7)))
        .set(Exception::RESOLVED_BY, Some(Uuid::from_u128(1)))
        .set(Exception::UPDATED_AT, Timestamp::now() - Duration::from_mins(minutes))
        .filter(Exception::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

async fn item(app: &autoxide_testkit::TestApp, id: Uuid) -> Exception {
    app.default_tenant()
        .db()
        .read()
        .find::<Exception>()
        .filter(Exception::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct FinishResolvingNow {}

impl autoxide_kernel::job::Job for FinishResolvingNow {
    const KIND: &'static str = crate::reconcile::FINISH_RESOLVING;
}

async fn run_finish_job(app: &autoxide_testkit::TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    autoxide_kernel::job::JobQueue::new("ledger")
        .enqueue_database(
            &write_tx,
            &FinishResolvingNow {},
            autoxide_kernel::job::EnqueueOptions::default(),
        )
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    drain(app).await;
}

#[tokio::test]
async fn goi_lai_hoan_tat_muc_ket_resolving_ghi_thu_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let (payment, id) = short_paid(&app, &gateway).await;
        stuck(&app, id, payment, 0).await;
        let uri = format!("/exceptions/{id}/resolve");
        let body = json!({"action": "accept_received", "payment_id": payment});
        let (code, resolved) = call(&app, "POST", &uri, Some(body.clone())).await;
        assert_eq!(code, StatusCode::OK, "{resolved}");
        assert_eq!(resolved["data"]["status"], "resolved", "{resolved}");
        assert_eq!(status(&app, payment).await, "succeeded");
        assert_eq!(clearing(&app).await, 90_000);
        // Gọi lại lần nữa: như đã xong, không ghi thêm.
        let (code, again) = call(&app, "POST", &uri, Some(body)).await;
        assert_eq!((code, &again["data"]["status"]), (StatusCode::OK, &json!("resolved")));
        assert_eq!(clearing(&app).await, 90_000);
        // Lệnh khác (thanh toán khác) không chiếm được mục đang do lệnh khác giữ.
        stuck(&app, id, payment, 0).await;
        let other = pay(&app, 90_000, "O").await;
        let body = json!({"action": "accept_received", "payment_id": other.id});
        let (_, kept) = call(&app, "POST", &uri, Some(body)).await;
        assert_eq!(kept["data"]["status"], "resolving", "{kept}");
        assert_eq!(status(&app, other.id).await, "pending");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lich_hoan_tat_muc_resolving_dung_yen() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let (payment, id) = short_paid(&app, &gateway).await;
        // Vừa nhận mục (lệnh có thể còn chạy): lịch không đụng tới.
        stuck(&app, id, payment, 0).await;
        run_finish_job(&app).await;
        assert_eq!(item(&app, id).await.status, "resolving");
        stuck(&app, id, payment, 10).await;
        let (first, second) = tokio::join!(run_finish_job(&app), run_finish_job(&app));
        let ((), ()) = (first, second);
        let done = item(&app, id).await;
        assert_eq!(done.status, "resolved");
        assert_eq!(done.resolution.as_deref(), Some("accept_received"));
        assert_eq!(status(&app, payment).await, "succeeded");
        assert_eq!(clearing(&app).await, 90_000);
        run_finish_job(&app).await;
        assert_eq!(clearing(&app).await, 90_000);
    })
    .await
    .unwrap();
}

/// Kẹt SAU khi đã ghi thu (hỏng ở bước đóng mục): gọi lại và lịch cùng lúc đóng mục, không mở lại mục (mở lại thì
/// khớp được sang thanh toán khác), không ghi thu thêm.
#[tokio::test]
async fn ket_sau_khi_da_ghi_thu_thi_dong_muc_khong_mo_lai() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let (payment, id) = short_paid(&app, &gateway).await;
        let uri = format!("/exceptions/{id}/resolve");
        let body = json!({"action": "accept_received", "payment_id": payment});
        let (code, resolved) = call(&app, "POST", &uri, Some(body.clone())).await;
        assert_eq!(code, StatusCode::OK, "{resolved}");
        assert_eq!(clearing(&app).await, 90_000);
        // Như lúc transaction đóng mục hỏng sau khi đã ghi thu.
        stuck(&app, id, payment, 10).await;
        let ((code, again), ()) =
            tokio::join!(call(&app, "POST", &uri, Some(body.clone())), run_finish_job(&app));
        assert_eq!(code, StatusCode::OK, "{again}");
        let done = item(&app, id).await;
        assert_eq!(done.status, "resolved");
        assert_eq!(done.claimed_payment_id, Some(payment));
        assert_eq!(status(&app, payment).await, "succeeded");
        assert_eq!(clearing(&app).await, 90_000);
        // Lịch gặp mục kẹt sau khi đã thu cũng chỉ đóng mục.
        stuck(&app, id, payment, 10).await;
        run_finish_job(&app).await;
        assert_eq!(item(&app, id).await.status, "resolved");
        assert_eq!(clearing(&app).await, 90_000);
    })
    .await
    .unwrap();
}

/// Mục kẹt mà thanh toán đã nhận lại được thu bằng đường khác (webhook của chính nó) trước khi lệnh của mục ghi thu:
/// tiền của mục chưa vào sổ — mục về `open` cho người vận hành khớp đúng, không bị đóng mất.
#[tokio::test]
async fn thanh_toan_da_thu_bang_duong_khac_thi_muc_mo_lai() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let (_, id) = short_paid(&app, &gateway).await;
        let other = pay(&app, 50_000, "W").await;
        assert_eq!(
            webhook(&app, gateway.paid(other.id, vnd(50_000), "evt-w")).await,
            StatusCode::OK
        );
        drain(&app).await;
        assert_eq!(status(&app, other.id).await, "succeeded");
        stuck(&app, id, other.id, 10).await;
        run_finish_job(&app).await;
        let reopened = item(&app, id).await;
        assert_eq!(reopened.status, "open");
        assert_eq!(reopened.claimed_payment_id, None);
        assert_eq!(clearing(&app).await, 50_000, "chỉ tiền của webhook, không ghi gì cho mục");
    })
    .await
    .unwrap();
}

/// Lệnh cũ (lần nhận trước) chạy tiếp sau khi mục đã được mở lại rồi nhận lại sang thanh toán khác: không mở lại, không
/// đóng lần nhận mới.
#[tokio::test]
async fn lenh_cu_khong_dung_lan_nhan_moi() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let (payment, id) = short_paid(&app, &gateway).await;
        // Lần nhận hiện tại có mã 7 (xem `stuck`); lệnh cũ mang mã khác.
        stuck(&app, id, payment, 0).await;
        let tenant = app.default_tenant();
        let old = Some(Uuid::from_u128(8));
        let kept = crate::service::LedgerService::reopen_if_taken(&tenant, id, old).await.unwrap();
        assert_eq!(kept.map(|row| row.status), Some("resolving".to_owned()));
        let row = item(&app, id).await;
        assert_eq!((row.status.as_str(), row.claimed_payment_id), ("resolving", Some(payment)));
    })
    .await
    .unwrap();
}
