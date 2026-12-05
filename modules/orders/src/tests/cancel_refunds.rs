//! Huỷ đơn đã thu mà cổng hoàn lỗi tạm (409 / 429 / 5xx): tiền vẫn chắc chắn được hoàn — gọi huỷ lại hay job
//! `orders.resend_refunds` gửi lại lượt hoàn `pending`; `ledger` đã giữ chỗ lượt hoàn thì chỉ ghi mã của nó và chờ
//! `ledger.payment_refunded` (lịch của `ledger` gửi lại tới đối tác) — và không bao giờ hoàn hai lần, kể cả khi lượt
//! gọi lại và job chạy cùng lúc.

use super::CatalogExt as _;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::Duration as Span;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::checkout::{body, checkout, ready_cart};
use super::lifecycle::{count_events, status_of, transition};
use super::{Call, PaymentRefunded, PaymentSucceeded, Shop, drain, emit, run_job, shop};
use crate::entity::refund::Model as Refund;

/// Đơn trả bằng thẻ của `buyer1`, `ledger` giả đã báo thu; trả (ID đơn, ID khoản, số tiền).
async fn paid_order(shop: &Shop) -> (Uuid, Uuid, i64) {
    let buyer = Call::as_user(shop, "buyer1");
    let shirt = shop.catalog.add(shop.tree.a, 100_000);
    shop.inventory.stock(shop.tree.a, shirt, 5);
    let (cart, _, quote) = ready_cart(&buyer, shop.tree.a, shirt, 1).await;
    let (status, placed) =
        checkout(&buyer, Some(&Uuid::now_v7().to_string()), body(&cart, &quote, "card")).await;
    assert_eq!(status, StatusCode::CREATED, "{placed}");
    let id = placed["data"]["orders"][0]["id"].as_str().unwrap().parse().unwrap();
    let payment = shop.ledger.last_payment().unwrap();
    emit(
        shop,
        &PaymentSucceeded(
            json!({"payment_id": payment.id, "source_module": "orders", "amount": payment.amount}),
        ),
    )
    .await;
    drain(shop).await;
    (id, payment.id, payment.amount.minor())
}

/// Đơn `id` đã được hoàn đủ đúng một lần: một lượt hoàn ở cổng (đã xong), tiền đã hoàn của đơn bằng tiền đã thu,
/// một event `orders.refund_completed`.
async fn refunded_once(shop: &Shop, id: Uuid, payment: Uuid, amount: i64) {
    let refunds = super::refund_rows(&shop.ledger);
    assert_eq!(refunds, vec![(payment, amount, "order_cancelled".to_owned())]);
    let (_, found) = Call::as_user(shop, "boss").send("GET", &format!("/{id}"), None).await;
    assert_eq!(found["data"]["payment_status"], "refunded", "{found}");
    assert_eq!(super::minor(&found["data"]["totals"]["refunded"]), amount);
    assert_eq!(count_events(shop, "orders.refund_completed").await, 1);
}

/// Lượt hoàn của đơn `id` đã nằm ở `ledger` (mã của `ledger` đã ghi, đúng lượt hoàn duy nhất ở `ledger`), chưa xong.
async fn left_to_ledger(shop: &Shop, id: Uuid) {
    let rows = refunds_of(shop, id).await;
    let ledger = shop.ledger.refunds();
    assert_eq!(ledger.len(), 1, "{ledger:?}");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].status, "pending");
    assert_eq!(rows[0].ledger_refund_id, Some(ledger[0].id));
}

/// `ledger` báo đã hoàn xong mọi lượt hoàn của nó (lịch `ledger.retry_refunds` đã gửi lại được).
async fn ledger_completes(shop: &Shop) {
    for refund in shop.ledger.refunds() {
        let body = json!({"refund_id": refund.id, "payment_id": refund.payment_id, "source_module": "orders"});
        emit(shop, &PaymentRefunded(body)).await;
    }
    drain(shop).await;
}

async fn refunds_of(shop: &Shop, id: Uuid) -> Vec<Refund> {
    shop.default_tenant()
        .db()
        .read()
        .find::<Refund>()
        .filter(Refund::ORDER_ID.eq(id))
        .all()
        .await
        .unwrap()
}

/// Lượt hoàn của đơn `id` coi như đã đứng yên lâu (job gửi lại lượt chưa tới `ledger` sau 5 phút, đọc lại lượt đang chờ
/// đối tác sau 30 phút).
async fn age_refunds(shop: &Shop, id: Uuid) {
    let transaction = shop.default_tenant().db().begin_write().await.unwrap();
    transaction
        .update::<Refund>()
        .set(Refund::UPDATED_AT, Timestamp::now() - Span::from_mins(40))
        .filter(Refund::ORDER_ID.eq(id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn cong_loi_tam_luc_huy_thi_goi_huy_lai_hoan_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        shop.ledger.conflict_next_refunds(1);
        // Đơn đã huỷ dù cổng chưa nhận lệnh hoàn (lượt hoàn đã ghi `pending` cùng transaction huỷ).
        let (_, first) = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status_of(&shop, id).await, "cancelled", "{first}");
        // Gọi huỷ lại: không phải "đã xong" rồi bỏ — gửi lại lượt hoàn còn `pending`, cùng mã ở cổng.
        let (status, again) = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        // `ledger` đã giữ chỗ lượt hoàn lúc đối tác lỗi: `orders` không gửi chen, chỉ ghi mã và chờ.
        left_to_ledger(&shop, id).await;
        ledger_completes(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
        // Gọi thêm lần nữa không hoàn thêm.
        let (status, _) = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_gui_lai_luot_hoan_dung_yen_khi_khong_ai_goi_lai() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        shop.ledger.conflict_next_refunds(1);
        let _ = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status_of(&shop, id).await, "cancelled");
        // Lượt hoàn vừa gửi (chưa đứng yên đủ lâu): job không gửi lại ngay.
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        assert_eq!(refunds_of(&shop, id).await[0].ledger_refund_id, None);
        age_refunds(&shop, id).await;
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        left_to_ledger(&shop, id).await;
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        ledger_completes(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_huy_lai_cung_luc_voi_job_khong_hoan_hai_lan() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        shop.ledger.conflict_next_refunds(1);
        let _ = transition(&shop, id, "cancelled", Some("*")).await;
        age_refunds(&shop, id).await;
        // Hai lượt gọi huỷ lại và hai lượt job cùng lúc.
        let ((first, _), (second, _), (), ()) = tokio::join!(
            transition(&shop, id, "cancelled", Some("*")),
            transition(&shop, id, "cancelled", Some("*")),
            run_job(&shop, crate::jobs::RESEND_REFUNDS),
            run_job(&shop, crate::jobs::RESEND_REFUNDS),
        );
        assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
        left_to_ledger(&shop, id).await;
        ledger_completes(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_luot_huy_cung_luc_chi_ghi_mot_luot_hoan() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        let ((first, _), (second, _)) = tokio::join!(
            transition(&shop, id, "cancelled", Some("*")),
            transition(&shop, id, "cancelled", Some("*")),
        );
        assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luot_hoan_dang_duoc_gui_thi_goi_lai_khong_gui_chen() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        shop.ledger.conflict_next_refunds(1);
        let _ = transition(&shop, id, "cancelled", Some("*")).await;
        // Như lúc một lời gọi khác vừa nhận việc gửi và đang chờ đối tác.
        let transaction = shop.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<Refund>()
            .set(Refund::SEND_LEASE_UNTIL, Some(Timestamp::now() + Span::from_mins(5)))
            .filter(Refund::ORDER_ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, _) = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        age_refunds(&shop, id).await;
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        assert_eq!(refunds_of(&shop, id).await[0].ledger_refund_id, None, "không ai gửi chen");
        // Hạn nhận việc qua (lời gọi kia đã chết): gọi lại gửi được.
        let transaction = shop.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<Refund>()
            .set(Refund::SEND_LEASE_UNTIL, Some(Timestamp::now() - Span::from_mins(1)))
            .filter(Refund::ORDER_ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, _) = transition(&shop, id, "cancelled", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        left_to_ledger(&shop, id).await;
        ledger_completes(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

/// `ledger` đã hoàn xong mà `orders` lỡ event `ledger.payment_refunded` (event tới trước khi mã của `ledger` kịp ghi):
/// job đọc lại kết quả ở `ledger` và ghi xong, không gửi lại.
#[tokio::test]
async fn lo_event_ledger_thi_job_doc_lai_ket_qua() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        shop.ledger.conflict_next_refunds(1);
        let _ = transition(&shop, id, "cancelled", Some("*")).await;
        let _ = transition(&shop, id, "cancelled", Some("*")).await;
        left_to_ledger(&shop, id).await;
        // Lịch của `ledger` gửi lại được (như `ledger.retry_refunds`), event bị lỡ.
        let row = refunds_of(&shop, id).await.remove(0);
        let resend = autoxide_ledger::api::NewRefund::new(
            shop.ledger.refunds()[0].payment_id,
            super::money(row.amount_minor),
            row.reason.clone(),
            format!("orders:refund:{}", row.id),
        );
        autoxide_ledger::api::Ledger::refund(
            &*shop.ledger,
            &shop.default_tenant(),
            autoxide_kernel::event::Actor::system(),
            resend,
        )
        .await
        .unwrap();
        assert_eq!(shop.ledger.refunds()[0].status, "succeeded");
        age_refunds(&shop, id).await;
        run_job(&shop, crate::jobs::RESEND_REFUNDS).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

/// Huỷ đơn đã trả tiền là hoàn tiền: nhân viên chỉ có `orders.manage` (quyền chuyển trạng thái hằng ngày) bị từ chối —
/// cần thêm `orders.refund` (rủi ro tiền, step-up). Trước đây huỷ là hoàn được mà không cần `orders.refund`.
#[tokio::test]
async fn huy_don_da_tra_tien_can_quyen_hoan_tien() {
    use autoxide_kernel::access::Scope;
    TestDatabase::run(async |test| {
        let shop = super::shop_with(test, |builder, tree| {
            builder
                .member(
                    "clerk",
                    31,
                    tree.a,
                    &[("orders.manage", Scope::Unit), ("orders.read", Scope::Unit)],
                )
                .member(
                    "cashier",
                    32,
                    tree.a,
                    &[
                        ("orders.manage", Scope::Unit),
                        ("orders.read", Scope::Unit),
                        ("orders.refund", Scope::Unit),
                    ],
                )
        })
        .await;
        let (id, payment, amount) = paid_order(&shop).await;
        let cancel = async |who: &str| {
            let answer = shop
                .post(&format!("/api/v1/orders/{id}/transitions"))
                .token(who)
                .header("If-Match", "*")
                .json(json!({"to": "cancelled"}))
                .send()
                .await
                .unwrap();
            (answer.status_code(), answer.json())
        };
        let (status, refused) = cancel("clerk").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert!(super::refund_rows(&shop.ledger).is_empty(), "không hoàn gì");
        let before = status_of(&shop, id).await;
        assert_ne!(before, "cancelled", "đơn giữ nguyên");
        let (status, cancelled) = cancel("cashier").await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        drain(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}

/// Tool MCP: `transition_order` (khai `orders.manage`) không huỷ đơn đã trả tiền — việc trả tiền đi `cancel_order`
/// (khai `orders.refund`), để người duyệt bước của luật tự động, xét theo permission khai trên tool, cũng phải có quyền
/// hoàn tiền. Đơn chưa trả thì `transition_order` vẫn huỷ được.
#[tokio::test]
async fn tool_huy_don_da_tra_tien_di_tool_rieng() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let (id, payment, amount) = paid_order(&shop).await;
        let call = |name: &str, arguments: serde_json::Value| {
            autoxide_testkit::mcp::CallToolRequestParams::new(name.to_owned())
                .with_arguments(arguments.as_object().unwrap().clone())
        };
        let client = shop.mcp("boss").await.unwrap();
        let answer = client
            .call_tool(call("orders.transition_order", json!({"id": id, "to": "cancelled"})))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content.unwrap()["code"], "orders.cancel_paid_other_tool");
        assert!(super::refund_rows(&shop.ledger).is_empty());
        let answer =
            client.call_tool(call("orders.cancel_order", json!({"id": id}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
        drain(&shop).await;
        refunded_once(&shop, id, payment, amount).await;
    })
    .await
    .unwrap();
}
