//! Vòng đời đơn: nhân viên chuyển trạng thái (`If-Match`), người mua huỷ theo chính sách, hoàn tiền
//! khi huỷ đơn đã thu, yêu cầu vận đơn, event của `shipping`, bút toán doanh thu cân, hoàn tất khi
//! hết hạn đổi trả (trừ khi bị hoãn), huỷ đơn cửa hàng không nhận kịp.

use super::CatalogExt as _;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::Duration as Span;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_ledger::api::Side;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::checkout::{body, checkout, ready_cart};
use super::{
    Call, CodCollected, PaymentSucceeded, ShipmentDelivered, Shop, drain, emit, emit_from,
    keyed_shipment_event, run_job, shop,
};
use crate::entity::order::Model as Order;

/// Đơn COD của `buyer1` ở cửa hàng A (2 món × 100.000 + phí giao 30.000); trả ID.
pub(super) async fn cod_order(shop: &Shop) -> Uuid {
    let shirt = shop.catalog.add(shop.tree.a, 100_000);
    shop.inventory.stock(shop.tree.a, shirt, 10);
    cod_order_of(shop, shirt).await
}

/// Đơn COD của `buyer1` với 2 đơn vị biến thể `shirt` (đã có tồn); trả ID.
pub(super) async fn cod_order_of(shop: &Shop, shirt: Uuid) -> Uuid {
    let buyer = Call::as_user(shop, "buyer1");
    let (cart, _, quote) = ready_cart(&buyer, shop.tree.a, shirt, 2).await;
    let (status, placed) =
        checkout(&buyer, Some(&Uuid::now_v7().to_string()), body(&cart, &quote, "cod")).await;
    assert_eq!(status, StatusCode::CREATED, "{placed}");
    placed["data"]["orders"][0]["id"].as_str().unwrap().parse().unwrap()
}

/// `POST /api/v1/orders/{id}/transitions` của `boss` với `If-Match`.
pub(super) async fn transition(
    shop: &Shop,
    id: Uuid,
    to: &str,
    if_match: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = shop
        .post(&format!("/api/v1/orders/{id}/transitions"))
        .token("boss")
        .json(json!({"to": to}));
    if let Some(etag) = if_match {
        request = request.header("If-Match", etag);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

pub(super) async fn etag(shop: &Shop, id: Uuid) -> String {
    let answer = shop.get(&format!("/api/v1/orders/{id}")).token("boss").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.header("etag").to_owned()
}

async fn order_row(shop: &Shop, id: Uuid) -> Order {
    shop.default_tenant()
        .db()
        .read_latest()
        .find::<Order>()
        .filter(Order::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn status_of(shop: &Shop, id: Uuid) -> String {
    let (_, found) = Call::as_user(shop, "boss").send("GET", &format!("/{id}"), None).await;
    found["data"]["status"].as_str().unwrap().to_owned()
}

pub(super) async fn count_events(shop: &Shop, name: &str) -> i64 {
    let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(shop.database())
        .read()
        .sql("SELECT COUNT(*) FROM orders_events WHERE name = :name")
        .bind("name", name.to_owned())
        .all()
        .await
        .unwrap();
    rows[0].0
}

#[tokio::test]
async fn staff_moves_order_with_if_match_and_table_rejects_others() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let id = cod_order(&shop).await;
        let (status, error) = transition(&shop, id, "preparing", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{error}");
        let stale = etag(&shop, id).await;
        let placed = order_row(&shop, id).await;
        let (status, moved) = transition(&shop, id, "preparing", Some(&stale)).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["status"], "preparing");
        // Mỗi lần chuyển tăng phiên bản đúng một; mốc xác nhận của đơn mới giữ nguyên.
        let after = order_row(&shop, id).await;
        assert_eq!(after.version, placed.version + 1);
        assert!(placed.confirmed_at.is_some(), "COD xác nhận ngay khi đặt");
        assert_eq!(after.confirmed_at, placed.confirmed_at);
        // Lịch sử: dòng tạo đơn (không có trạng thái trước) rồi dòng chuyển của nhân viên.
        let history: Vec<(Option<String>, String, String)> =
            autoxide_testkit::all_tenants(shop.database())
                .read()
                .sql(
                    "SELECT from_status, to_status, cause FROM orders_status_history \
                     WHERE order_id = :order ORDER BY id",
                )
                .bind("order", id)
                .all()
                .await
                .unwrap();
        assert_eq!(history.len(), 2, "{history:?}");
        assert_eq!(history[0].0, None);
        assert_eq!(history[0].1, placed.status);
        assert_eq!(
            history[1],
            (Some(placed.status.clone()), "preparing".to_owned(), "staff".to_owned())
        );
        // Bản đã đọc cũ rồi: 412.
        let (status, _) = transition(&shop, id, "shipping", Some(&stale)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        // Không có trong bảng chuyển: 409.
        let (status, error) = transition(&shop, id, "completed", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["code"], "orders.invalid_transition");
        let (status, error) = transition(&shop, id, "pending_payment", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        // Không có `orders.manage`: 403.
        let answer = shop
            .post(&format!("/api/v1/orders/{id}/transitions"))
            .token("staff_a")
            .header("If-Match", "*")
            .json(json!({"to": "shipping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn buyer_cancels_per_policy_and_paid_order_is_refunded() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let buyer = Call::as_user(&shop, "buyer1");
        // COD đã xác nhận: chính sách mặc định cho huỷ tới `confirmed`.
        let id = cod_order(&shop).await;
        let (status, cancelled) = buyer.send("POST", &format!("/me/orders/{id}/cancel"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        drain(&shop).await;
        // Cửa hàng đã nhận đơn (`preparing`): người mua không tự huỷ được nữa…
        let second = cod_order(&shop).await;
        // AI agent chuyển đơn chưa trả tiền được như thường.
        let accepted = shop
            .post(&format!("/api/v1/orders/{second}/transitions"))
            .token("bot")
            .header("If-Match", "*")
            .json(json!({"to": "preparing"}))
            .send()
            .await
            .unwrap();
        assert_eq!(accepted.status_code(), StatusCode::OK);
        let (status, error) = buyer.send("POST", &format!("/me/orders/{second}/cancel"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["code"], "orders.cancel_not_allowed");
        // …trừ khi chính sách của cửa hàng cho tới `preparing`.
        shop.orgs.set(shop.tree.a, "orders.buyer_cancel_until", json!("preparing"));
        let (status, _) = buyer.send("POST", &format!("/me/orders/{second}/cancel"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK);
        // Người khác không huỷ được đơn của mình.
        let third = cod_order(&shop).await;
        let (status, _) = Call::as_user(&shop, "buyer2").send("POST", &format!("/me/orders/{third}/cancel"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Đơn đã trả qua cổng, nhân viên huỷ: hoàn toàn bộ qua `ledger`.
        let shirt = shop.catalog.add(shop.tree.a, 100_000);
        shop.inventory.stock(shop.tree.a, shirt, 5);
        let (cart, _, quote) = ready_cart(&buyer, shop.tree.a, shirt, 1).await;
        let (_, placed) = checkout(&buyer, Some("pay"), body(&cart, &quote, "card")).await;
        let paid: Uuid = placed["data"]["orders"][0]["id"].as_str().unwrap().parse().unwrap();
        let payment = shop.ledger.last_payment().unwrap();
        emit(&shop, &PaymentSucceeded(json!({"payment_id": payment.id, "source_module": "orders", "amount": payment.amount}))).await;
        drain(&shop).await;
        // AI agent không huỷ được đơn còn tiền (huỷ là hoàn tiền; lệnh hoàn tiền riêng chờ người duyệt).
        let by_agent = shop
            .post(&format!("/api/v1/orders/{paid}/transitions"))
            .token("bot")
            .header("If-Match", "*")
            .json(json!({"to": "cancelled"}))
            .send()
            .await
            .unwrap();
        assert_eq!(by_agent.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(by_agent.json()["code"], "orders.agent_cannot_refund");
        assert_eq!(status_of(&shop, paid).await, "confirmed");
        let (status, moved) = transition(&shop, paid, "cancelled", Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["payment_status"], "refunded");
        assert_eq!(super::minor(&moved["data"]["totals"]["refunded"]), payment.amount.minor());
        let refunds = super::refund_rows(&shop.ledger);
        assert_eq!(refunds, vec![(payment.id, payment.amount.minor(), "order_cancelled".to_owned())]);
        assert_eq!(count_events(&shop, "orders.refund_completed").await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shipment_request_and_carrier_events_drive_the_order_and_post_balanced_revenue() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let id = cod_order(&shop).await;
        let (status, requested) = Call::as_user(&shop, "boss")
            .send("POST", &format!("/{id}/shipments"), Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{requested}");
        assert_eq!(super::minor(&requested["data"]["cod_amount"]), 230_000);
        assert_eq!(status_of(&shop, id).await, "preparing");
        assert_eq!(count_events(&shop, "orders.fulfillment_requested").await, 1);
        // `after.shipment` đọc được thành `ShipmentRequest` của `shipping`.
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(shop.database())
            .read()
            .sql("SELECT payload FROM orders_events WHERE name = :name")
            .bind("name", "orders.fulfillment_requested".to_owned())
            .all()
            .await
            .unwrap();
        let payload: Value = serde_json::from_str(&rows[0].0).unwrap();
        let shipment: autoxide_shipping::api::ShipmentRequest =
            serde_json::from_value(payload["after"]["shipment"].clone()).unwrap();
        assert_eq!(shipment.order_id, id);
        assert_eq!(shipment.items[0].quantity, 2);
        assert_eq!(shipment.recipient_phone, "0901234567");

        // Hãng báo đã giao tới trước "đã lấy hàng", giao hai lần: đơn `delivered` một lần.
        let key = requested["data"]["request_key"].as_str().unwrap().to_owned();
        let delivered = keyed_shipment_event(id, &key, "delivered", None);
        emit_from(&shop, &shop.shipping_outbox, &ShipmentDelivered(delivered.clone())).await;
        emit_from(&shop, &shop.shipping_outbox, &ShipmentDelivered(delivered)).await;
        emit_from(
            &shop,
            &shop.shipping_outbox,
            &CodCollected(keyed_shipment_event(id, &key, "delivered", Some(230_000))),
        )
        .await;
        drain(&shop).await;
        assert_eq!(status_of(&shop, id).await, "delivered");
        assert_eq!(count_events(&shop, "orders.order_delivered").await, 1);
        let (_, found) = Call::as_user(&shop, "boss").send("GET", &format!("/{id}"), None).await;
        assert_eq!(found["data"]["payment_status"], "paid");
        assert_eq!(super::minor(&found["data"]["totals"]["paid"]), 230_000);
        // Bút toán doanh thu: một lần, Nợ = Có.
        let entries = shop.ledger.entries();
        let revenue: Vec<_> = entries
            .iter()
            .filter(|entry| entry.reference == format!("orders:{id}:revenue"))
            .collect();
        assert_eq!(revenue.len(), 1);
        let debit = revenue[0].total(Side::Debit);
        let credit = revenue[0].total(Side::Credit);
        assert_eq!((debit, credit), (230_000, 230_000));

        // Hết hạn đổi trả: hoàn tất — trừ khi đang bị hoãn (tranh chấp, trả hàng).
        use crate::api::OrderHolds;
        let holds = shop.api::<dyn OrderHolds>().unwrap();
        let tenant = shop.default_tenant();
        holds.hold_completion(&tenant, id, "dispute:1").await.unwrap();
        holds.hold_completion(&tenant, id, "dispute:1").await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Order>()
            .set(Order::DELIVERED_AT, Some(Timestamp::now() - Span::from_hours(24 * 8)))
            .filter(Order::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_job(&shop, crate::jobs::COMPLETE_DELIVERED).await;
        assert_eq!(status_of(&shop, id).await, "delivered");
        holds.release_completion(&tenant, id, "dispute:1").await.unwrap();
        run_job(&shop, crate::jobs::COMPLETE_DELIVERED).await;
        assert_eq!(status_of(&shop, id).await, "completed");
        assert_eq!(count_events(&shop, "orders.order_completed").await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn unaccepted_order_is_cancelled_after_acceptance_hours() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let id = cod_order(&shop).await;
        // Mặc định 0 giờ: không có bước nhận đơn, job không đụng tới.
        let transaction = shop.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<Order>()
            .set(Order::CONFIRMED_AT, Some(Timestamp::now() - Span::from_hours(5)))
            .filter(Order::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_job(&shop, crate::jobs::EXPIRE_UNACCEPTED).await;
        assert_eq!(status_of(&shop, id).await, "confirmed");
        shop.orgs.set(shop.tree.a, "orders.acceptance_hours", json!(4));
        run_job(&shop, crate::jobs::EXPIRE_UNACCEPTED).await;
        let (_, found) = Call::as_user(&shop, "boss").send("GET", &format!("/{id}"), None).await;
        assert_eq!(found["data"]["status"], "cancelled");
        assert_eq!(found["data"]["cancel_reason"], "seller_not_accepted");
        // COD không cho ở cửa hàng tắt COD.
        shop.orgs.set(shop.tree.a, "orders.cod_enabled", json!(false));
        let shirt = shop.catalog.add(shop.tree.a, 100_000);
        shop.inventory.stock(shop.tree.a, shirt, 5);
        let buyer = Call::as_user(&shop, "buyer2");
        let (cart, _, quote) = ready_cart(&buyer, shop.tree.a, shirt, 1).await;
        let (status, error) = checkout(&buyer, Some("cod"), body(&cart, &quote, "cod")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error["code"], "orders.cod_not_allowed");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cod_khong_ung_lan_giao_nao_gui_lai_khong_cong_hai_lan() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let id = cod_order(&shop).await;
        // Hãng thu thiếu (100.000 / 230.000) cho vận đơn không ứng với lần giao nào, rồi event tới
        // lại (mỗi lần một event mới): chỉ cộng một lần.
        for _ in 0..2 {
            emit_from(
                &shop,
                &shop.shipping_outbox,
                &CodCollected(keyed_shipment_event(id, "unknown-key", "delivered", Some(100_000))),
            )
            .await;
        }
        drain(&shop).await;
        let (_, found) = Call::as_user(&shop, "boss").send("GET", &format!("/{id}"), None).await;
        assert_eq!(super::minor(&found["data"]["totals"]["paid"]), 100_000);
        assert_eq!(found["data"]["payment_status"], "partially_paid");
    })
    .await
    .unwrap();
}

/// Đơn chưa tới hạn (nút khác có hạn đổi trả / hạn nhận đơn dài hơn) không được chặn job: trước đây job chỉ đọc
/// `BATCH` (100) đơn cũ nhất, nên 100 đơn cũ của một nút hạn 30 ngày làm đơn đã quá hạn của nút khác không bao
/// giờ được hoàn tất / huỷ.
#[tokio::test]
async fn job_khong_bi_ket_boi_don_chua_toi_han_cua_nut_khac() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let tenant = shop.default_tenant();
        shop.orgs.set(shop.tree.a, "orders.return_window_days", json!(7));
        shop.orgs.set(shop.tree.b, "orders.return_window_days", json!(30));
        shop.orgs.set(shop.tree.a, "orders.acceptance_hours", json!(4));
        shop.orgs.set(shop.tree.b, "orders.acceptance_hours", json!(0));
        let delivered = cod_order(&shop).await;
        super::returns::deliver(&shop, delivered).await;
        let waiting = cod_order(&shop).await;
        let template = tenant
            .db()
            .read()
            .find::<Order>()
            .filter(Order::ID.eq(delivered))
            .one()
            .await
            .unwrap()
            .unwrap();
        // 2 × 101 đơn cũ hơn ở nút B: đã giao 20 ngày (hạn 30), đã xác nhận 20 ngày (B tắt hạn nhận).
        let old = Timestamp::now() - Span::from_hours(24 * 20);
        let transaction = tenant.db().begin_write().await.unwrap();
        for index in 0..202 {
            let mut copy = template.clone();
            copy.id = Uuid::now_v7();
            copy.number = format!("X-{index:06}");
            copy.org_id = shop.tree.b.as_uuid();
            if index % 2 == 0 {
                copy.status = "delivered".to_owned();
                copy.delivered_at = Some(old);
            } else {
                copy.status = "confirmed".to_owned();
                copy.delivered_at = None;
                copy.confirmed_at = Some(old);
            }
            transaction.insert(copy).exec().await.unwrap();
        }
        transaction
            .update::<Order>()
            .set(Order::DELIVERED_AT, Some(Timestamp::now() - Span::from_hours(24 * 10)))
            .filter(Order::ID.eq(delivered))
            .exec()
            .await
            .unwrap();
        transaction
            .update::<Order>()
            .set(Order::CONFIRMED_AT, Some(Timestamp::now() - Span::from_hours(10)))
            .filter(Order::ID.eq(waiting))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        run_job(&shop, crate::jobs::COMPLETE_DELIVERED).await;
        assert_eq!(status_of(&shop, delivered).await, "completed");
        run_job(&shop, crate::jobs::EXPIRE_UNACCEPTED).await;
        assert_eq!(status_of(&shop, waiting).await, "cancelled");
    })
    .await
    .unwrap();
}

/// Doanh thu của đơn có TTĐB: GTGT ghi `tax.vat_output`, TTĐB ghi `tax.excise_payable` (cùng quy ước với hoá đơn của
/// `invoices`); trước đây cả hai gộp vào `tax.vat_output`.
#[tokio::test]
async fn doanh_thu_tach_ttdb_khoi_gtgt() {
    use autoxide_kernel::money::Currency;
    use autoxide_ledger::api::AccountKey;
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let tenant = shop.default_tenant();
        let id = cod_order(&shop).await;
        let read = tenant.db().read();
        let row = read.find::<Order>().filter(Order::ID.eq(id)).one().await.unwrap().unwrap();
        let first = read
            .find::<crate::entity::line::Model>()
            .filter(crate::entity::line::Model::ORDER_ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        // Thêm 10 000đ TTĐB vào dòng đầu (như engine thuế tính cho hàng chịu TTĐB).
        let excise = 10_000;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .insert(crate::entity::line_tax::Model {
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                line_id: first.id,
                tax_code: "excise".to_owned(),
                rate: "65".to_owned(),
                exempt: false,
                not_declared: false,
                base_minor: first.net_minor,
                amount_minor: excise,
            })
            .exec()
            .await
            .unwrap();
        transaction
            .update::<crate::entity::line::Model>()
            .set(crate::entity::line::Model::TAX_MINOR, first.tax_minor + excise)
            .filter(crate::entity::line::Model::ID.eq(first.id))
            .exec()
            .await
            .unwrap();
        transaction
            .update::<Order>()
            .set(Order::TAX_MINOR, row.tax_minor + excise)
            .filter(Order::ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        super::returns::deliver(&shop, id).await;
        let key = |purpose: &str| AccountKey::new(shop.tree.a, purpose, Currency::VND);
        assert_eq!(shop.ledger.net_debit(&key("tax.excise_payable")), -excise);
        assert_eq!(shop.ledger.net_debit(&key("tax.vat_output")), -row.tax_minor);
    })
    .await
    .unwrap();
}
