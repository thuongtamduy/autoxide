//! Trả trước một phần cho hàng đặt trước: công bố trên giỏ, thu `upfront` lúc đặt, đơn
//! `partially_paid`, hàng về đủ → mời trả phần còn lại, chưa trả thì chưa giao, quá hạn → huỷ và giữ
//! lại theo điều kiện đã chụp, người mua huỷ trước mốc chốt → hoàn đủ.

use super::CatalogExt as _;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::money::Currency;
use autoxide_kernel::time::Duration as Span;
use autoxide_kernel::time::Timestamp;
use autoxide_ledger::api::AccountKey;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::checkout::{body, checkout};
use super::lifecycle::count_events;
use super::preorders::{cart_of, preorder_item, ship};
use super::{
    Call, PaymentSucceeded, PreorderAllocated, Shop, drain, emit, emit_from, minor, run_job, shop,
};
use crate::entity::{advance_plan, line};

/// Đặt bằng thẻ và báo `ledger` đã thu khoản vừa tạo; trả ID đơn và số tiền của khoản đó.
async fn place_paid(shop: &Shop, items: &[(Uuid, i64)]) -> (Uuid, i64) {
    let (cart, quote) = cart_of(shop, items).await;
    let mut request = body(&cart, &quote, "card");
    request["accept_preorder_terms"] = json!(true);
    let buyer = Call::as_user(shop, "buyer1");
    let (status, placed) = checkout(&buyer, Some(&Uuid::now_v7().to_string()), request).await;
    assert_eq!(status, StatusCode::CREATED, "{placed}");
    let id = placed["data"]["orders"][0]["id"].as_str().unwrap().parse().unwrap();
    let amount = pay_last(shop).await;
    (id, amount)
}

/// Báo `ledger` đã thu khoản mới nhất; trả số tiền.
async fn pay_last(shop: &Shop) -> i64 {
    let payment = shop.ledger.last_payment().unwrap();
    emit(
        shop,
        &PaymentSucceeded(
            json!({"payment_id": payment.id, "source_module": "orders", "amount": payment.amount}),
        ),
    )
    .await;
    drain(shop).await;
    payment.amount.minor()
}

/// Hàng đặt trước của đơn `id` đã về đủ.
async fn allocate(shop: &Shop, id: Uuid, variant: Uuid) {
    let row = shop
        .default_tenant()
        .db()
        .read()
        .find::<line::Model>()
        .filter(line::Model::ORDER_ID.eq(id))
        .filter(line::Model::VARIANT_ID.eq(variant))
        .one()
        .await
        .unwrap()
        .unwrap();
    let allocated = json!({"after": {"order_id": id, "line_key": row.line_key, "variant_id": variant,
        "warehouse_org_id": shop.tree.a, "quantity": row.quantity, "allocated_quantity": row.quantity}});
    emit_from(shop, &shop.inventory_outbox, &PreorderAllocated(allocated)).await;
    drain(shop).await;
}

async fn mine(shop: &Shop, id: Uuid) -> Value {
    let (status, found) =
        Call::as_user(shop, "buyer1").send("GET", &format!("/me/orders/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    found["data"].clone()
}

#[tokio::test]
async fn tra_truoc_mot_phan_tu_luc_dat_toi_tra_phan_con_lai() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"rate_bp": 3000, "balance_due_hours": 48}),
        );
        let shirt = shop.catalog.add(shop.tree.a, 100_000);
        shop.inventory.stock(shop.tree.a, shirt, 10);
        let phone = preorder_item(&shop, 300_000);

        // Công bố trước khi đặt: tổng 430.000 (gồm phí giao 30.000 chia theo tiền hàng: 7.500 /
        // 22.500) → phần đặt trước 322.500, trả trước 30% = 96.750.
        let (cart, _) = cart_of(&shop, &[(shirt, 1), (phone, 1)]).await;
        let (_, seen) =
            Call::as_user(&shop, "buyer1").send("GET", &format!("/carts/{cart}"), None).await;
        let advance = &seen["data"]["advance"];
        assert_eq!(minor(&advance["upfront"]), 204_250, "{advance}");
        assert_eq!(minor(&advance["balance"]), 225_750);
        assert_eq!(advance["balance_due_hours"], 48);
        assert_eq!(advance["lines"].as_array().unwrap().len(), 1);
        assert_eq!(minor(&advance["lines"][0]["amount"]), 96_750);

        let (id, paid) = place_paid(&shop, &[(shirt, 1), (phone, 1)]).await;
        assert_eq!(paid, 204_250, "lúc đặt chỉ thu hàng sẵn + phần trả trước");
        let order = mine(&shop, id).await;
        assert_eq!(order["status"], "confirmed");
        assert_eq!(order["payment_status"], "partially_paid");
        assert_eq!(order["advance"]["status"], "advance_paid");
        assert_eq!(minor(&order["advance"]["balance"]), 225_750);

        // Chưa có gì để trả thêm trước khi hàng về.
        let buyer = Call::as_user(&shop, "buyer1");
        let (status, problem) =
            buyer.send("POST", &format!("/me/orders/{id}/payments"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "orders.balance_not_requested");

        // Hàng sẵn đi trước.
        let (status, first) = ship(&shop, id).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{first}");

        // Hàng về → mời trả phần còn lại; event giao lại không mở link thứ hai.
        allocate(&shop, id, phone).await;
        allocate(&shop, id, phone).await;
        assert_eq!(count_events(&shop, "orders.preorder_balance_requested").await, 1);
        assert_eq!(shop.ledger.payments().len(), 2);
        let order = mine(&shop, id).await;
        assert_eq!(order["advance"]["status"], "balance_requested");
        assert!(order["advance"]["balance_due_at"].is_string());
        let (status, link) = buyer.send("POST", &format!("/me/orders/{id}/payments"), None).await;
        assert_eq!(status, StatusCode::OK, "{link}");
        assert_eq!(minor(&link["data"]["amount"]), 225_750);
        assert_eq!(link["data"]["kind"], "redirect");
        assert_eq!(shop.ledger.payments().len(), 2, "link còn hạn: dùng lại");

        // Trả xong → `paid`, hàng đặt trước giao được.
        assert_eq!(pay_last(&shop).await, 225_750);
        let order = mine(&shop, id).await;
        assert_eq!(order["payment_status"], "paid");
        assert_eq!(order["advance"]["status"], "balance_paid");
        assert_eq!(minor(&order["totals"]["paid"]), 430_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chua_tra_phan_con_lai_thi_chua_giao_qua_han_thi_huy_va_giu_lai() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        // Mốc chốt = ngày có hàng (sau 10 ngày) trừ 20 ngày: đã qua → giữ lại 50% phần trả trước.
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"rate_bp": 3000, "commit_days": 20, "retention_bp": 5000}),
        );
        let phone = preorder_item(&shop, 300_000);
        // 300.000 + phí giao 30.000 → trả trước 99.000.
        let (id, paid) = place_paid(&shop, &[(phone, 1)]).await;
        assert_eq!(paid, 99_000);
        allocate(&shop, id, phone).await;
        let (status, problem) = ship(&shop, id).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "orders.balance_unpaid");

        // Quá hạn trả phần còn lại.
        let transaction = shop.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<advance_plan::Model>()
            .set(advance_plan::Model::BALANCE_DUE_AT, Some(Timestamp::now() - Span::from_hours(1)))
            .filter(advance_plan::Model::ORDER_ID.eq(id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, problem) = Call::as_user(&shop, "buyer1")
            .send("POST", &format!("/me/orders/{id}/payments"), None)
            .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("orders.balance_overdue"))
        );
        run_job(&shop, crate::jobs::EXPIRE_PREORDER_BALANCES).await;
        run_job(&shop, crate::jobs::EXPIRE_PREORDER_BALANCES).await;
        assert_eq!(count_events(&shop, "orders.preorder_balance_overdue").await, 1);
        let order = mine(&shop, id).await;
        assert_eq!(order["status"], "cancelled");
        assert_eq!(order["advance"]["status"], "cancelled");
        let refunds = super::refund_rows(&shop.ledger);
        assert_eq!(refunds.len(), 1, "{refunds:?}");
        assert_eq!(refunds[0].1, 49_500, "hoàn phần trả trước trừ phần giữ lại");
        let income =
            AccountKey::new(shop.tree.a, crate::advance_cancel::CANCELLATION_INCOME, Currency::VND);
        assert_eq!(shop.ledger.net_debit(&income), -49_500, "Có thu nhập huỷ đơn");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_mua_huy_truoc_moc_chot_duoc_hoan_du() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        // Mốc chốt sau 9 ngày: huỷ bây giờ là trước mốc → hoàn đủ dù có tỉ lệ giữ lại.
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"rate_bp": 3000, "commit_days": 1, "retention_bp": 5000}),
        );
        let phone = preorder_item(&shop, 300_000);
        let (id, paid) = place_paid(&shop, &[(phone, 1)]).await;
        assert_eq!(paid, 99_000);
        let (status, cancelled) = Call::as_user(&shop, "buyer1")
            .send("POST", &format!("/me/orders/{id}/cancel"), Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        drain(&shop).await;
        let refunds = super::refund_rows(&shop.ledger);
        assert_eq!(refunds.iter().map(|refund| refund.1).sum::<i64>(), 99_000);
        // Trả bằng COD: không trả trước một phần.
        let (cart, quote) = cart_of(&shop, &[(phone, 1)]).await;
        let mut request = body(&cart, &quote, "cod");
        request["accept_preorder_terms"] = json!(true);
        let (status, placed) =
            checkout(&Call::as_user(&shop, "buyer1"), Some("cod-1"), request).await;
        assert_eq!(status, StatusCode::CREATED, "{placed}");
        let cod = placed["data"]["orders"][0]["id"].as_str().unwrap().parse().unwrap();
        assert!(mine(&shop, cod).await.get("advance").is_none());
    })
    .await
    .unwrap();
}

/// Người mua huỷ sau mốc chốt mà cổng hoàn lỗi tạm: gọi huỷ lại hoàn đúng phần trả trước trừ phần giữ lại (phần
/// giữ lại tính lúc huỷ, ghi cùng lượt hoàn `pending`), không hoàn đủ và không hoàn hai lần.
#[tokio::test]
async fn nguoi_mua_huy_sau_moc_chot_cong_loi_tam_van_giu_dung_phan_giu_lai() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"rate_bp": 3000, "commit_days": 20, "retention_bp": 5000}),
        );
        let phone = preorder_item(&shop, 300_000);
        let (id, paid) = place_paid(&shop, &[(phone, 1)]).await;
        assert_eq!(paid, 99_000);
        shop.ledger.conflict_next_refunds(1);
        let buyer = Call::as_user(&shop, "buyer1");
        let _ = buyer.send("POST", &format!("/me/orders/{id}/cancel"), Some(json!({}))).await;
        assert_eq!(mine(&shop, id).await["status"], "cancelled");
        let (status, again) =
            buyer.send("POST", &format!("/me/orders/{id}/cancel"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        drain(&shop).await;
        let refunds = super::refund_rows(&shop.ledger);
        assert_eq!(refunds.len(), 1, "{refunds:?}");
        assert_eq!(refunds[0].1, 49_500, "hoàn phần trả trước trừ phần giữ lại");
        // `ledger` báo xong lượt hoàn nó đã giữ chỗ.
        let done = &shop.ledger.refunds()[0];
        let body =
            json!({"refund_id": done.id, "payment_id": done.payment_id, "source_module": "orders"});
        emit(&shop, &super::PaymentRefunded(body)).await;
        drain(&shop).await;
        assert_eq!(minor(&mine(&shop, id).await["totals"]["refunded"]), 49_500);
    })
    .await
    .unwrap();
}

/// UT-6 (rà #591): link trả phần còn lại hết hạn → mở link mới; link cũ bị thay (`superseded`). Đối tác
/// vẫn thu link cũ muộn: hoàn qua đối tác đúng một lần, không tính vào đơn.
#[tokio::test]
async fn link_phan_con_lai_bi_thay_thu_muon_thi_hoan() {
    TestDatabase::run(async |test| {
        use crate::entity::payment;
        let shop = shop(test).await;
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"rate_bp": 3000, "balance_due_hours": 48}),
        );
        let shirt = shop.catalog.add(shop.tree.a, 100_000);
        shop.inventory.stock(shop.tree.a, shirt, 10);
        let phone = preorder_item(&shop, 300_000);
        let (id, _) = place_paid(&shop, &[(shirt, 1), (phone, 1)]).await;
        let (status, first) = ship(&shop, id).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{first}");
        allocate(&shop, id, phone).await;
        let old = shop.ledger.last_payment().unwrap();

        // Link phần còn lại hết hạn → mở link mới.
        let transaction = shop.default_tenant().db().begin_write().await.unwrap();
        transaction
            .update::<payment::Model>()
            .set(payment::Model::EXPIRES_AT, Some(Timestamp::now() - Span::from_mins(1)))
            .filter(payment::Model::ORDER_ID.eq(id))
            .filter(payment::Model::PURPOSE.eq(crate::advance::PURPOSE_BALANCE.to_owned()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let buyer = Call::as_user(&shop, "buyer1");
        let (status, link) = buyer.send("POST", &format!("/me/orders/{id}/payments"), None).await;
        assert_eq!(status, StatusCode::OK, "{link}");
        let new = shop.ledger.last_payment().unwrap();
        assert_ne!(new.id, old.id);
        assert_eq!(pay_last(&shop).await, 225_750);
        assert_eq!(minor(&mine(&shop, id).await["totals"]["paid"]), 430_000);

        // Link cũ vẫn được thu (hai lần giao): hoàn đúng một lần, đơn không cộng thêm.
        for _ in 0..2 {
            shop.ledger.collect(old.id);
            emit(
                &shop,
                &PaymentSucceeded(
                    json!({"payment_id": old.id, "source_module": "orders", "amount": old.amount}),
                ),
            )
            .await;
            drain(&shop).await;
        }
        assert_eq!(
            super::refund_rows(&shop.ledger),
            vec![(old.id, old.amount.minor(), "superseded_payment".to_owned())]
        );
        assert_eq!(minor(&mine(&shop, id).await["totals"]["paid"]), 430_000);
    })
    .await
    .unwrap();
}

/// P17: điều khoản trả trước có số tiền khác tiền tệ của đơn không bị dùng như tiền của đơn — giỏ vẫn
/// xem được (không công bố kế hoạch), đặt bị 422 và không để lại chỗ giữ hàng.
#[tokio::test]
async fn dieu_khoan_tra_truoc_khac_tien_te_cua_don_bi_tu_choi_luc_dat() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"fixed": {"amount": "2000", "currency": "USD"}}),
        );
        let shirt = shop.catalog.add(shop.tree.a, 100_000);
        shop.inventory.stock(shop.tree.a, shirt, 10);
        let phone = preorder_item(&shop, 300_000);
        let (cart, quote) = cart_of(&shop, &[(shirt, 1), (phone, 1)]).await;
        let buyer = Call::as_user(&shop, "buyer1");
        let (status, seen) = buyer.send("GET", &format!("/carts/{cart}"), None).await;
        assert_eq!(status, StatusCode::OK, "{seen}");
        assert_eq!(seen["data"].get("advance"), Some(&Value::Null), "{seen}");

        let mut request = body(&cart, &quote, "card");
        request["accept_preorder_terms"] = json!(true);
        let (status, problem) = checkout(&buyer, Some(&Uuid::now_v7().to_string()), request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "orders.advance_currency_mismatch");
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains("are in USD") && detail.contains("order is in VND"), "{detail}");
        assert_eq!(shop.inventory.available(shop.tree.a, shirt), 10, "không giữ chỗ hàng nào");
        assert!(shop.ledger.payments().is_empty(), "không mở khoản thu nào");

        // Cửa hàng sửa điều khoản sang tiền của đơn: đặt lại được.
        shop.orgs.set(
            shop.tree.a,
            "orders.preorder_advance",
            json!({"fixed": {"amount": "50000", "currency": "VND"}}),
        );
        let (_, seen) = buyer.send("GET", &format!("/carts/{cart}"), None).await;
        assert_eq!(minor(&seen["data"]["advance"]["lines"][0]["amount"]), 50_000, "{seen}");
        // Hàng sẵn 100.000 + phần phí giao 7.500, cộng trả trước cố định 50.000.
        let (id, paid) = place_paid(&shop, &[(shirt, 1), (phone, 1)]).await;
        assert_eq!(paid, 157_500, "hàng sẵn + phần trả trước");
        assert_eq!(mine(&shop, id).await["advance"]["status"], "advance_paid");
    })
    .await
    .unwrap();
}
