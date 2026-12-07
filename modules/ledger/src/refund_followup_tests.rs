//! Test của các lượt hoàn module nguồn không tính và lượt hoàn treo, với `ledger` thật,
//! cả SQLite và Postgres: huỷ lượt thu của một nguồn, `refund_unclaimed` / `report_unclaimed`, lịch gửi lại lượt hoàn treo,
//! kết quả hoàn mơ hồ (`unknown`), kiểm loại tiền trước khả năng hoàn của cổng. Tách khỏi `payments_tests.rs` theo trách
//! nhiệm (chỉ di chuyển code).

use autoxide_kernel::time::Timestamp;

use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::{NewPayment, NewRefund};
use crate::entity::Refund as RefundRow;
use crate::payments_tests::{app, drain, exceptions, ledger, pay, status, vnd, webhook};

/// `cancel_payments` đưa mọi lượt thu `pending` của một nguồn về `failed` (lượt của
/// nguồn khác, lượt đã thu giữ nguyên; gọi lại vô hại); tiền vẫn về cho lượt đã huỷ thì là tiền về muộn — mục
/// `late_payment` mở, như thông báo hỏng đến trước.
#[tokio::test]
async fn huy_luot_thu_cua_nguon_tien_ve_sau_la_ve_muon() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let of_source = |reference: &str, source: &str| {
            NewPayment::new(
                root_of(DEFAULT_TENANT),
                "card",
                vnd(100_000),
                "Period",
                "demo",
                reference,
            )
            .source_id(source.to_owned())
        };
        let mut made = Vec::new();
        for (reference, source) in [("C-1", "period-1"), ("C-2", "period-1"), ("C-3", "period-2")] {
            let payment = ledger(&app)
                .create_payment(&tenant, Actor::system(), of_source(reference, source))
                .await
                .unwrap()
                .into_inner();
            made.push(payment);
        }
        // Lượt thứ hai đã thu: không đổi.
        let paid = gateway.paid(made[1].id, vnd(100_000), "evt-c2");
        assert_eq!(webhook(&app, paid).await, StatusCode::OK);
        drain(&app).await;
        for _ in 0..2 {
            ledger(&app)
                .cancel_payments(&tenant, "demo", "period-1", "period_voided")
                .await
                .unwrap();
        }
        assert_eq!(status(&app, made[0].id).await, "failed");
        assert_eq!(status(&app, made[1].id).await, "succeeded");
        assert_eq!(status(&app, made[2].id).await, "pending");
        assert!(exceptions(&app).await.is_empty());

        // Đối tác vẫn thu lượt đã huỷ: tiền về muộn, mục `late_payment` cho người vận hành (module nguồn hoàn).
        let late = gateway.paid(made[0].id, vnd(100_000), "evt-c1");
        assert_eq!(webhook(&app, late).await, StatusCode::OK);
        drain(&app).await;
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
        assert_eq!(open[0]["subject"], format!("ledger.payment:{}", made[0].id));
    })
    .await
    .unwrap();
}

/// với `ledger` thật: `refund_unclaimed` hoàn đúng số đã thu, mã cố định (gọi lại không
/// hoàn lần hai), không vượt phần còn lại (đã hoàn tay một phần), đóng mục `late_payment` khi hoàn đủ; lỗi của chính
/// yêu cầu (khác loại tiền) trả lỗi để event thử lại. `report_unclaimed` mở mục `late_payment` một lần.
#[tokio::test]
async fn hoan_khoan_khong_duoc_tinh_qua_ledger_that() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let paid = |payment: &crate::api::Payment, event: &str| {
            gateway.paid(payment.id, vnd(100_000), event)
        };

        // Mã cố định, gọi hai lần: hoàn một lần đúng số đã thu.
        let first = pay(&app, 100_000, "U-1").await;
        assert_eq!(webhook(&app, paid(&first, "evt-u1")).await, StatusCode::OK);
        drain(&app).await;
        for _ in 0..2 {
            crate::api::refund_unclaimed(
                ledger.as_ref(),
                &tenant,
                first.id,
                None,
                "not counted",
                "demo:1:unclaimed".to_owned(),
            )
            .await
            .unwrap();
        }
        let stored = ledger.payment(&tenant, first.id).await.unwrap().unwrap();
        assert_eq!(stored.refunded.minor(), 100_000);
        assert_eq!(stored.received.map(|money| money.minor()), Some(100_000));

        // Đã hoàn tay 30.000: chỉ hoàn phần còn lại 70.000 (không lỗi vượt số).
        let second = pay(&app, 100_000, "U-2").await;
        assert_eq!(webhook(&app, paid(&second, "evt-u2")).await, StatusCode::OK);
        drain(&app).await;
        let manual = NewRefund::new(second.id, vnd(30_000), "goodwill", "R-manual");
        ledger.refund(&tenant, Actor::system(), manual).await.unwrap();
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            second.id,
            Some(vnd(100_000)),
            "not counted",
            "demo:2:unclaimed".to_owned(),
        )
        .await
        .unwrap();
        assert_eq!(
            ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );

        // Khác loại tiền với lượt thu: lỗi của yêu cầu, trả lại (event thử lại), không mở mục.
        let third = pay(&app, 100_000, "U-3").await;
        assert_eq!(webhook(&app, paid(&third, "evt-u3")).await, StatusCode::OK);
        drain(&app).await;
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            third.id,
            Some(Money::new(100, Currency::USD)),
            "not counted",
            "demo:3:unclaimed".to_owned(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "ledger.currency_mixed");
        assert!(exceptions(&app).await.is_empty());

        // Tiền về sau khi đối tác báo hỏng (mục `late_payment`), nguồn không tính: hoàn đủ thì mục tự đóng.
        let late = pay(&app, 100_000, "U-4").await;
        let provider_ref = gateway.provider_ref(late.id).unwrap();
        let failed = gateway.webhook(&json!({
            "event_id": "evt-u4f", "kind": "payment_failed", "provider_ref": provider_ref,
            "payment_id": late.id, "amount": 100_000, "currency": "VND", "reason": "declined",
        }));
        assert_eq!(webhook(&app, failed).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(webhook(&app, paid(&late, "evt-u4p")).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(exceptions(&app).await.len(), 1);
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            late.id,
            None,
            "not counted",
            "demo:4:unclaimed".to_owned(),
        )
        .await
        .unwrap();
        drain(&app).await;
        assert!(exceptions(&app).await.is_empty(), "{:?}", exceptions(&app).await);

        // `report_unclaimed`: một mục `late_payment`, gọi lại không mở thêm.
        for _ in 0..2 {
            ledger.report_unclaimed(&tenant, third.id, "underpaid").await.unwrap();
        }
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "late_payment");
        assert_eq!(open[0]["details"]["reason"], "underpaid");
    })
    .await
    .unwrap();
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct RetryRefundsNow {}

impl autoxide_kernel::job::Job for RetryRefundsNow {
    const KIND: &'static str = crate::refund_retry::RETRY_REFUNDS;
}

/// Đưa lượt hoàn `pending` về quá mốc "đứng yên" của lịch gửi lại.
async fn age_refunds(app: &TestApp, minutes: i64) {
    let at = Timestamp::now() - autoxide_kernel::time::Duration::from_mins(minutes);
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .update::<RefundRow>()
        .set(RefundRow::UPDATED_AT, at)
        .filter(RefundRow::STATUS.eq("pending".to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Kiểm độc lập #698, N1: đối tác không trả lời lần đầu (lượt hoàn đã giữ chỗ, `pending`, chưa mã đối tác) — gọi lại
/// `refund_unclaimed` gửi lại đúng lượt đó (không tính lại trần rồi bỏ cuộc); lượt treo không ai gọi lại thì lịch
/// `ledger.retry_refunds` gửi lại. Hai lượt chạy lịch cùng lúc chỉ gửi một lần; đối tác hoàn đúng một lần mỗi lượt.
#[tokio::test]
async fn luot_hoan_treo_duoc_gui_lai_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let sent = |id: Uuid| {
            let provider_ref = gateway.provider_ref(id).unwrap();
            gateway
                .refunds
                .lock()
                .unwrap()
                .iter()
                .filter(|intent| intent.payment_provider_ref == provider_ref)
                .count()
        };

        // Gọi lại `refund_unclaimed`.
        let first = pay(&app, 100_000, "T-1").await;
        assert_eq!(
            webhook(&app, gateway.paid(first.id, vnd(100_000), "evt-t1")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let reference = "demo:t1:unclaimed".to_owned();
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            first.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap_err();
        assert!(!crate::api::refund_refused(&error), "{}", error.code());
        let stored =
            ledger.refund_by_reference(&tenant, first.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "pending");
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            first.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        let stored =
            ledger.refund_by_reference(&tenant, first.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "succeeded");
        assert_eq!(stored.amount.minor(), 100_000);
        assert_eq!(sent(first.id), 1);

        // Lịch gửi lại, chạy hai lượt cùng lúc.
        let second = pay(&app, 100_000, "T-2").await;
        assert_eq!(
            webhook(&app, gateway.paid(second.id, vnd(100_000), "evt-t2")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let refund = NewRefund::new(second.id, vnd(100_000), "superseded", "orders:x:superseded");
        ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        assert_eq!(sent(second.id), 0);
        // Chưa đứng yên đủ lâu: lịch không gửi.
        run_retry_job(&app).await;
        assert_eq!(sent(second.id), 0);
        // Hai job của lịch trong cùng một lượt của worker (4 chỗ): không bảo đảm chạy chồng thật — tính đúng khi chồng
        // nhau do câu nhận việc có điều kiện, kiểm riêng ở `nhan_viec_gui_lai_chi_mot_ben`. Ở đây: chỉ gửi một lần.
        age_refunds(&app, 10).await;
        for _ in 0..2 {
            let write_tx =
                autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            autoxide_kernel::job::JobQueue::new("ledger")
                .enqueue_database(
                    &write_tx,
                    &RetryRefundsNow {},
                    autoxide_kernel::job::EnqueueOptions::default(),
                )
                .await
                .unwrap();
            write_tx.commit().await.unwrap();
        }
        drain(&app).await;
        let stored = ledger
            .refund_by_reference(&tenant, second.id, "orders:x:superseded")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, "succeeded");
        assert_eq!(sent(second.id), 1, "sent once");
        assert_eq!(
            ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );

        // Treo quá lâu (đối tác không nhận suốt 6 giờ, lần gửi cuối vẫn lỗi tạm): kết quả mơ hồ — `unknown`, GIỮ phần
        // giữ chỗ, mục `refund_unknown` (mã lỗi cuối), không `refund_failed` (không mời hoàn tay).
        let third = pay(&app, 100_000, "T-3").await;
        assert_eq!(
            webhook(&app, gateway.paid(third.id, vnd(100_000), "evt-t3")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(2);
        let refund = NewRefund::new(third.id, vnd(100_000), "superseded", "orders:y:superseded");
        ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        age_refunds_created(&app, 7).await;
        run_retry_job(&app).await;
        let stored = ledger
            .refund_by_reference(&tenant, third.id, "orders:y:superseded")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, "unknown");
        assert_eq!(sent(third.id), 0);
        assert_eq!(
            ledger.payment(&tenant, third.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        let open = exceptions(&app).await;
        assert!(!open.iter().any(|item| item["kind"] == "refund_failed"), "{open:?}");
        let unknown = open.iter().find(|item| item["kind"] == "refund_unknown").unwrap();
        assert_eq!(unknown["details"]["refund_id"], json!(stored.id));
        assert_eq!(unknown["details"]["code"], "payment.provider_unavailable");
        // Lịch không gửi lại lượt `unknown`.
        age_refunds_created(&app, 8).await;
        run_retry_job(&app).await;
        assert_eq!(sent(third.id), 0);
    })
    .await
    .unwrap();
}

/// Lịch `ledger.retry_refunds` chạy qua hàng đợi job như khi máy chủ chạy thật.
async fn run_retry_job(app: &TestApp) {
    let write_tx = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    autoxide_kernel::job::JobQueue::new("ledger")
        .enqueue_database(
            &write_tx,
            &RetryRefundsNow {},
            autoxide_kernel::job::EnqueueOptions::default(),
        )
        .await
        .unwrap();
    write_tx.commit().await.unwrap();
    drain(app).await;
}

/// Đặt `created_at` và `updated_at` của lượt hoàn `pending` về `hours` giờ trước.
async fn age_refunds_created(app: &TestApp, hours: i64) {
    let at = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(hours);
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .update::<RefundRow>()
        .set(RefundRow::CREATED_AT, at)
        .set(RefundRow::UPDATED_AT, at)
        .filter(RefundRow::STATUS.eq("pending".to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Câu nhận việc của lịch gửi lại: với cùng mốc "đứng yên", chỉ bên đầu tiên nhận được lượt hoàn — bên thứ hai (lượt
/// chạy lịch chồng lên) nhận `None` và không gửi. Đây là điểm quyết định khi hai lượt chạy cùng lúc.
#[tokio::test]
async fn nhan_viec_gui_lai_chi_mot_ben() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "CL").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-cl")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.fail_next(1);
        let refund = NewRefund::new(payment.id, vnd(100_000), "superseded", "R-claim");
        ledger(&app).refund(&tenant, Actor::system(), refund).await.unwrap_err();
        let stored = ledger(&app)
            .refund_by_reference(&tenant, payment.id, "R-claim")
            .await
            .unwrap()
            .unwrap();
        age_refunds(&app, 10).await;
        let stale = Timestamp::now() - crate::refund_retry::STALE_AFTER;
        let first =
            crate::service::LedgerService::claim_refund(&tenant, stored.id, stale).await.unwrap();
        let second =
            crate::service::LedgerService::claim_refund(&tenant, stored.id, stale).await.unwrap();
        assert!(first.is_some());
        assert!(second.is_none());
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 vòng 3: đối tác NHẬN lệnh hoàn rồi phản hồi bị mất. Gửi lại nhận "đã nhận rồi"
/// (`*.refund_already_sent`) → `unknown`: giữ phần giữ chỗ, mục `refund_unknown`, không `refund_failed`, đối tác hoàn đúng
/// một lần, không lượt hoàn nào khác đi qua phần giữ chỗ. Đối tác báo kết quả sau (webhook theo id lượt hoàn): ghi nhận,
/// mục tự đóng. Đối tác báo "đã hoàn" cho lượt đã ghi hỏng: mở mục để đối chiếu.
#[tokio::test]
async fn ket_qua_hoan_mo_ho_khong_bao_gio_moi_hoan_tay() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let payment = pay(&app, 100_000, "LA").await;
        let provider_ref = gateway.provider_ref(payment.id).unwrap();
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-la")).await,
            StatusCode::OK
        );
        drain(&app).await;

        gateway.lose_refund_answers(1);
        let reference = "demo:la:unclaimed".to_owned();
        let error = crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "payment.provider_unavailable");
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        let stored =
            ledger.refund_by_reference(&tenant, payment.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "unknown");
        assert_eq!(gateway.refunds.lock().unwrap().len(), 1, "the partner refunded once");
        assert_eq!(
            ledger.payment(&tenant, payment.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_unknown");
        assert_eq!(open[0]["details"]["code"], "payment.refund_already_sent");
        // Phần giữ chỗ chặn mọi lượt hoàn khác (REST / MCP).
        let other = NewRefund::new(payment.id, vnd(1_000), "goodwill", "R-other");
        let refused = ledger.refund(&tenant, Actor::system(), other).await.unwrap_err();
        assert_eq!(refused.code(), "ledger.refund_exceeds_payment");
        // Gọi lại `refund_unclaimed`: lượt `unknown` là xong, không gửi lại.
        crate::api::refund_unclaimed(
            ledger.as_ref(),
            &tenant,
            payment.id,
            None,
            "not counted",
            reference.clone(),
        )
        .await
        .unwrap();
        assert_eq!(gateway.refunds.lock().unwrap().len(), 1);

        // Đối tác báo đã hoàn, theo id lượt hoàn (lượt chưa có mã của đối tác).
        let done = json!({
            "event_id": "evt-la-r", "kind": "refund_succeeded", "payment_id": payment.id,
            "provider_ref": provider_ref, "refund_provider_ref": stored.id.to_string(),
            "amount": 100_000, "currency": "VND",
        });
        assert_eq!(webhook(&app, gateway.webhook(&done)).await, StatusCode::OK);
        drain(&app).await;
        let stored =
            ledger.refund_by_reference(&tenant, payment.id, &reference).await.unwrap().unwrap();
        assert_eq!(stored.status, "succeeded");
        assert!(exceptions(&app).await.is_empty(), "{:?}", exceptions(&app).await);

        // Lượt đã ghi hỏng (đối tác báo từ chối) rồi đối tác lại báo đã hoàn: mục để đối chiếu, sổ không tự đổi.
        let second = pay(&app, 100_000, "LB").await;
        assert_eq!(
            webhook(&app, gateway.paid(second.id, vnd(100_000), "evt-lb")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.refunds_pending(true);
        let refund = NewRefund::new(second.id, vnd(100_000), "cancelled", "R-lb");
        let made = ledger.refund(&tenant, Actor::system(), refund).await.unwrap().into_inner();
        let notice = |kind: &str, event: &str| {
            gateway.webhook(&json!({
                "event_id": event, "kind": kind, "payment_id": second.id,
                "provider_ref": gateway.provider_ref(second.id).unwrap(),
                "refund_provider_ref": format!("fake_refund_{}", made.id.simple()),
                "amount": 100_000, "currency": "VND",
            }))
        };
        assert_eq!(webhook(&app, notice("refund_failed", "evt-lb-f")).await, StatusCode::OK);
        drain(&app).await;
        assert_eq!(webhook(&app, notice("refund_succeeded", "evt-lb-s")).await, StatusCode::OK);
        drain(&app).await;
        let open = exceptions(&app).await;
        let kinds: Vec<&str> = open.iter().filter_map(|item| item["kind"].as_str()).collect();
        assert!(kinds.contains(&"refund_failed") && kinds.contains(&"refund_conflict"), "{open:?}");
        assert_eq!(ledger.payment(&tenant, second.id).await.unwrap().unwrap().refunded.minor(), 0);
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 N5: sai loại tiền là lỗi của chính yêu cầu, kiểm TRƯỚC khả năng hoàn của cổng — cổng không hoàn
/// được cũng không mở `refund_failed` với số sai loại tiền; đúng loại tiền thì mới mở mục (không đối tác nào hoàn được).
#[tokio::test]
async fn sai_loai_tien_bao_truoc_kha_nang_hoan_cua_cong() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let payment = pay(&app, 100_000, "CUR").await;
        assert_eq!(
            webhook(&app, gateway.paid(payment.id, vnd(100_000), "evt-cur")).await,
            StatusCode::OK
        );
        drain(&app).await;
        gateway.without_refunds(true);
        let usd = NewRefund::new(payment.id, Money::new(100, Currency::USD), "typo", "R-usd");
        let refused = ledger(&app).refund(&tenant, Actor::system(), usd).await.unwrap_err();
        assert_eq!(refused.code(), "ledger.currency_mixed");
        assert!(exceptions(&app).await.is_empty());
        let vnd_refund = NewRefund::new(payment.id, vnd(100_000), "cancelled", "R-vnd");
        let refused = ledger(&app).refund(&tenant, Actor::system(), vnd_refund).await.unwrap_err();
        assert_eq!(refused.code(), "payment.not_supported");
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_failed");
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 lần 4, B1 / M1: ở lần GỬI LẠI, từ chối (đối tác từ chối, hay không còn cổng) không chứng minh lần trước
/// chưa tới đối tác → `unknown`, giữ phần giữ chỗ, không `refund_failed`. Từ chối ở lần gửi đầu vẫn là từ chối dứt khoát.
#[tokio::test]
async fn tu_choi_o_lan_gui_lai_la_mo_ho() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let paid = |reference: &'static str, event: &'static str| {
            let (app, gateway) = (&app, &gateway);
            async move {
                let payment = pay(app, 100_000, reference).await;
                assert_eq!(
                    webhook(app, gateway.paid(payment.id, vnd(100_000), event)).await,
                    StatusCode::OK
                );
                drain(app).await;
                payment
            }
        };

        // Lần đầu lỗi tạm, gửi lại (cùng mã) bị từ chối → `unknown`.
        let first = paid("B-1", "evt-b1").await;
        gateway.fail_next(1);
        let refund = NewRefund::new(first.id, vnd(100_000), "superseded", "R-b1");
        ledger.refund(&tenant, Actor::system(), refund.clone()).await.unwrap_err();
        gateway.refuse_refunds(1);
        let again = ledger.refund(&tenant, Actor::system(), refund).await.unwrap().into_inner();
        assert_eq!(again.status, "unknown");
        assert_eq!(
            ledger.payment(&tenant, first.id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_unknown");
        assert_eq!(open[0]["details"]["code"], "payment.provider_rejected");

        // Lịch gửi lại khi cổng không còn (đổi đối tác của thanh toán) → `unknown`, mã `ledger.gateway_not_configured`.
        let second = paid("B-2", "evt-b2").await;
        gateway.fail_next(1);
        let refund = NewRefund::new(second.id, vnd(100_000), "superseded", "R-b2");
        ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        {
            let write = tenant.db().begin_write().await.unwrap();
            write
                .update::<crate::entity::Payment>()
                .set(crate::entity::Payment::PROVIDER, "gone".to_owned())
                .filter(crate::entity::Payment::ID.eq(second.id))
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }
        age_refunds(&app, 10).await;
        run_retry_job(&app).await;
        let stored = ledger.refund_by_reference(&tenant, second.id, "R-b2").await.unwrap().unwrap();
        assert_eq!(stored.status, "unknown");
        let open = exceptions(&app).await;
        let item = open
            .iter()
            .find(|item| item["details"]["refund_id"] == json!(stored.id))
            .unwrap_or_else(|| panic!("{open:?}"));
        assert_eq!(item["details"]["code"], "ledger.gateway_not_configured");
        assert!(!open.iter().any(|item| item["kind"] == "refund_failed"), "{open:?}");

        // Từ chối ở lần gửi ĐẦU: dứt khoát — `failed`, trả phần giữ chỗ, `refund_failed`.
        let third = paid("B-3", "evt-b3").await;
        gateway.refuse_refunds(1);
        let refund = NewRefund::new(third.id, vnd(100_000), "superseded", "R-b3");
        let refused = ledger.refund(&tenant, Actor::system(), refund).await.unwrap_err();
        assert_eq!(refused.code(), "payment.provider_rejected");
        assert_eq!(ledger.payment(&tenant, third.id).await.unwrap().unwrap().refunded.minor(), 0);
        assert!(exceptions(&app).await.iter().any(|item| item["kind"] == "refund_failed"));
    })
    .await
    .unwrap();
}

/// Kiểm độc lập #698 lần 4, S1 / M2: đối tác không báo kết quả hoàn (vd MoMo) — người vận hành kiểm ở đối tác rồi ghi:
/// `partner_refunded` → ghi như đối tác báo hoàn xong (bút toán, `succeeded`, mục đóng, người kiểm được ghi);
/// `partner_not_refunded` → trả phần giữ chỗ, `failed`, mở `refund_failed`. Lệnh chỉ cho mục `refund_unknown`, gọi lại
/// trả mục như cũ. Trong lúc `unknown`, `keep_late_payment` không đóng mục `late_payment` của khoản.
#[tokio::test]
async fn nguoi_van_hanh_ghi_ket_qua_hoan_tu_doi_tac() {
    TestDatabase::run(async |test| {
        let (app, gateway) = app(test).await;
        let tenant = app.default_tenant();
        let ledger = ledger(&app);
        let mut items = Vec::new();
        let mut payments = Vec::new();
        for (reference, event) in [("S-1", "evt-s1"), ("S-2", "evt-s2")] {
            let payment = pay(&app, 100_000, reference).await;
            assert_eq!(
                webhook(&app, gateway.paid(payment.id, vnd(100_000), event)).await,
                StatusCode::OK
            );
            drain(&app).await;
            gateway.lose_refund_answers(1);
            let refund =
                NewRefund::new(payment.id, vnd(100_000), "superseded", format!("R-{reference}"));
            ledger.refund(&tenant, Actor::system(), refund.clone()).await.unwrap_err();
            let unknown =
                ledger.refund(&tenant, Actor::system(), refund).await.unwrap().into_inner();
            assert_eq!(unknown.status, "unknown");
            payments.push(payment);
        }
        // Đang `unknown`: module nguồn báo giữ khoản không đóng gì (không có mục `late_payment` ở đây, gọi vô hại).
        ledger.keep_late_payment(&tenant, payments[0].id).await.unwrap();
        // Mục theo thứ tự của các thanh toán (danh sách mục sắp theo id của mục, không theo thanh toán).
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 2);
        for payment in &payments {
            let item = open
                .iter()
                .find(|item| item["details"]["payment_id"] == json!(payment.id))
                .unwrap();
            items.push(item["id"].as_str().unwrap().to_owned());
        }

        let settle = |id: &str, body: serde_json::Value| {
            let (app, path) = (&app, format!("/exceptions/{id}/settle-refund"));
            async move { crate::payments_tests::call(app, "POST", &path, Some(body)).await }
        };
        // `resolve` (ignore / refunded_outside) không giải được mục `refund_unknown`: 409, trỏ sang settle-refund.
        for action in ["ignore", "refunded_outside"] {
            let (status, refused) = crate::payments_tests::call(
                &app,
                "POST",
                &format!("/exceptions/{}/resolve", items[0]),
                Some(json!({"action": action})),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{refused}");
            assert_eq!(refused["code"], "ledger.refund_unknown_needs_settlement");
        }
        let (status, settled) =
            settle(&items[0], json!({"outcome": "partner_refunded", "note": "seen in the portal"}))
                .await;
        assert_eq!(status, StatusCode::OK, "{settled}");
        assert_eq!(settled["data"]["status"], "resolved");
        assert_eq!(settled["data"]["resolution"], "refunded");
        assert_eq!(settled["data"]["note"], "seen in the portal");
        assert!(settled["data"]["resolved_by"].is_string(), "{settled}");
        let done =
            ledger.refund_by_reference(&tenant, payments[0].id, "R-S-1").await.unwrap().unwrap();
        assert_eq!(done.status, "succeeded");
        assert_eq!(
            ledger.payment(&tenant, payments[0].id).await.unwrap().unwrap().refunded.minor(),
            100_000
        );
        // Gọi lại: mục như cũ.
        let (status, again) = settle(&items[0], json!({"outcome": "partner_not_refunded"})).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"]["resolution"], "refunded");

        // Mục thứ hai qua tool MCP `settle_refund`: cùng service, cùng permission với REST.
        let client = app.mcp("cashier").await.unwrap();
        let answer = client
            .call_tool(autoxide_testkit::tool(
                "ledger.settle_refund",
                json!({"exception_id": items[1], "outcome": "partner_not_refunded"}),
            ))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content.unwrap()["data"]["resolution"], "failed");
        let failed =
            ledger.refund_by_reference(&tenant, payments[1].id, "R-S-2").await.unwrap().unwrap();
        assert_eq!(failed.status, "failed");
        assert_eq!(
            ledger.payment(&tenant, payments[1].id).await.unwrap().unwrap().refunded.minor(),
            0
        );
        let open = exceptions(&app).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0]["kind"], "refund_failed");

        // Mục không phải `refund_unknown`: 409. Ô `outcome` sai: 422.
        let (status, refused) =
            settle(open[0]["id"].as_str().unwrap(), json!({"outcome": "partner_refunded"})).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("ledger.exception_not_unknown_refund"))
        );
        let (status, refused) = settle(&items[1], json!({"outcome": "maybe"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    })
    .await
    .unwrap();
}
