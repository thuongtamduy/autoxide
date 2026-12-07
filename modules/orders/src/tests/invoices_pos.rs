//! Hoá đơn điện tử của đơn theo `invoice_timing`, hoá đơn điều chỉnh khi trả hàng, chứng từ của
//! người mua, thư xác nhận / trạng thái qua `notifications`, và bán tại quầy (ca, bán, đóng ca có
//! chênh lệch, duyệt).

use super::CatalogExt as _;
use autoxide_kernel::time::Timestamp;
use autoxide_notifications::api::testing::FakeNotifier;
use std::sync::{Arc, Mutex};

use autoxide_invoices::api::{
    Buyer, Document, Invoices, NewDocument, NewDocumentLine, RenderFormat, Rendered,
};
use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_ledger::api::AccountKey;
use autoxide_notifications::api::{Notifier, Recipient};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use futures_util::future::join_all;
use serde_json::{Value, json};
use uuid::Uuid;

use super::lifecycle::{cod_order, count_events, status_of};
use super::returns::{delivered_order, return_body, step};
use super::{Call, Shop, drain, minor, money, shop_with, vnd};

/// `invoices` giả: giữ chứng từ đã lập (nháp → phát hành), lập điều chỉnh, in PDF.
#[derive(Default)]
struct FakeInvoices {
    /// (chứng từ, nháp đã nhận); điều chỉnh: `relation = adjustment`.
    documents: Mutex<Vec<(Document, NewDocument)>>,
}

pub(super) fn document(draft: &NewDocument, relation: Option<(&str, Uuid, &str)>) -> Document {
    let total: i64 = draft
        .lines
        .iter()
        .map(|line| {
            let unit = line.unit_price.map_or(0, |price| price.minor());
            let quantity: i64 = line
                .quantity
                .as_ref()
                .map_or(1, |quantity| quantity.0.to_string().parse().unwrap_or(1));
            unit * quantity - line.discount.map_or(0, |discount| discount.minor())
        })
        .sum();
    let at = Timestamp::now();
    serde_json::from_value::<Document>(serde_json::json!({
        "id": Uuid::now_v7(),
        "org_id": draft.org.as_uuid(),
        "kind": draft.kind.clone(),
        "relation": relation.map(|(relation, _, _)| relation.to_owned()),
        "related_document_id": relation.map(|(_, original, _)| original),
        "direction": relation.map_or("increase", |(_, _, direction)| direction).to_owned(),
        "status": "draft".to_owned(),
        "prices_include_tax": draft.prices_include_tax,
        "currency": "VND".to_owned(),
        "subtotal": money(total),
        "tax": money(0),
        "total": money(total),
        "buyer": draft.buyer.clone(),
        "seller": json!({}),
        "lines": [],
        "source_module": draft.source_module.clone(),
        "source_id": draft.source_id.clone(),
        "reference": draft.reference.clone(),
        "created_at": at,
        "updated_at": at,
    }))
    .unwrap()
}

#[autoxide_kernel::async_trait]
impl Invoices for FakeInvoices {
    async fn create_document(
        &self,
        _: &TenantContext,
        _: Actor,
        draft: NewDocument,
    ) -> Result<Submitted<Document>, Error> {
        let mut documents = self.documents.lock().unwrap();
        if let Some((found, _)) =
            documents.iter().find(|(found, _)| found.reference == draft.reference)
        {
            return Ok(Submitted::Replayed(found.clone()));
        }
        let made = document(&draft, None);
        documents.push((made.clone(), draft));
        Ok(Submitted::Created(made))
    }

    async fn issue(&self, _: &TenantContext, _: Actor, id: Uuid) -> Result<Document, Error> {
        let mut documents = self.documents.lock().unwrap();
        let count = documents.iter().filter(|(found, _)| found.number.is_some()).count();
        let (found, _) = documents.iter_mut().find(|(found, _)| found.id == id).unwrap();
        if found.number.is_none() {
            found.number = Some(count as i64 + 1);
            found.status = "issued".to_owned();
            found.symbol = Some("1C26TAA".to_owned());
        }
        Ok(found.clone())
    }

    async fn document(&self, _: &TenantContext, id: Uuid) -> Result<Option<Document>, Error> {
        let documents = self.documents.lock().unwrap();
        Ok(documents.iter().find(|(found, _)| found.id == id).map(|(found, _)| found.clone()))
    }

    async fn adjust(
        &self,
        _: &TenantContext,
        _: Actor,
        original: Uuid,
        direction: &str,
        lines: Vec<NewDocumentLine>,
        reference: String,
    ) -> Result<Submitted<Document>, Error> {
        let mut documents = self.documents.lock().unwrap();
        if let Some((found, _)) = documents.iter().find(|(found, _)| found.reference == reference) {
            return Ok(Submitted::Replayed(found.clone()));
        }
        let (_, base) = documents.iter().find(|(found, _)| found.id == original).unwrap().clone();
        let mut draft = NewDocument::new(
            base.org,
            base.kind.clone(),
            vnd(),
            base.buyer.clone(),
            lines,
            "invoices",
            reference,
        );
        draft.booked_by_source = base.booked_by_source;
        let made = document(&draft, Some(("adjustment", original, direction)));
        documents.push((made.clone(), draft));
        Ok(Submitted::Created(made))
    }

    async fn cancel(
        &self,
        _: &TenantContext,
        _: Actor,
        _: Uuid,
        _: String,
    ) -> Result<Document, Error> {
        Err(Error::internal("not used by orders"))
    }

    async fn render(
        &self,
        _: &TenantContext,
        id: Uuid,
        _: RenderFormat,
        _: &str,
    ) -> Result<Rendered, Error> {
        Ok(Rendered::new("application/pdf", format!("{id}.pdf"), b"%PDF-1.7 fake".to_vec()))
    }

    async fn archive(&self, _: &TenantContext, _: Actor) -> Result<Uuid, Error> {
        Err(Error::internal("not used by orders"))
    }
}

struct World {
    shop: Shop,
    invoices: Arc<FakeInvoices>,
    notifier: Arc<FakeNotifier>,
}

async fn world(test: &TestDatabase) -> World {
    let invoices = Arc::new(FakeInvoices::default());
    let notifier = Arc::new(FakeNotifier::default());
    let (invoices_in, notifier_in) = (invoices.clone(), notifier.clone());
    let shop = shop_with(test, move |builder, tree| {
        builder
            .provide::<dyn Invoices>(invoices_in)
            .provide::<dyn Notifier>(notifier_in)
            .principal("boss2", Principal::with_all_permissions(Uuid::from_u128(3)))
            .member("cashier_a", 4, tree.a, &[("orders.pos.sell", Scope::Unit)])
            .member(
                "shift_lead",
                5,
                tree.a,
                &[("orders.pos.shift", Scope::Unit), ("orders.pos.sell", Scope::Unit)],
            )
    })
    .await;
    World { shop, invoices, notifier }
}

fn kinds_of(world: &World) -> Vec<String> {
    world.invoices.documents.lock().unwrap().iter().map(|(found, _)| found.kind.clone()).collect()
}

#[tokio::test]
async fn hoa_don_lap_khi_giao_xong_va_dieu_chinh_khi_tra_hang() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        // Chưa giao: chưa có hoá đơn (mặc định `on_delivered`).
        cod_order(shop).await;
        drain(shop).await;
        assert!(kinds_of(&world).is_empty());
        let (id, shirt) = delivered_order(shop).await;
        drain(shop).await;
        {
            let documents = world.invoices.documents.lock().unwrap();
            assert_eq!(documents.len(), 1);
            let (found, draft) = &documents[0];
            assert_eq!(found.kind, "vat_invoice");
            assert_eq!(found.status, "issued");
            // Doanh thu do `orders` đã ghi: hoá đơn không ghi lần hai.
            assert!(draft.booked_by_source);
            assert!(draft.prices_include_tax);
            assert_eq!(draft.reference, format!("orders:{id}:invoice"));
            // Áo + dòng phí giao.
            assert_eq!(draft.lines.len(), 2);
            assert_eq!(draft.buyer.kind, "consumer");
        }
        assert_eq!(count_events(shop, "orders.invoice_linked").await, 1);
        let buyer = Call::as_user(shop, "buyer1");
        let (status, docs) =
            buyer.send("GET", &format!("/me/orders/{id}/documents?order=asc"), None).await;
        assert_eq!(status, StatusCode::OK, "{docs}");
        assert_eq!(docs["data"].as_array().unwrap().len(), 1);
        assert_eq!(docs["data"][0]["kind"], "sales");
        assert_eq!(docs["data"][0]["number"], 1);
        // Hoá đơn khớp số đã chốt của đơn.
        assert_eq!(docs["data"][0]["differs_from_order"], false, "{docs}");
        // Hoá đơn tính thuế khác đơn (vd qua mốc hết giảm GTGT): báo, không lặng lẽ (LG-10). Đơn ở đây không tính
        // thuế; dòng áo trên hoá đơn mang thuế 0 thì khớp, mang 2.000 đ thì khác; lệch 1 đ (làm tròn) thì không.
        let invoice_line = |tax: i64| {
            let documents = world.invoices.documents.lock().unwrap();
            let (_, draft) = &documents[0];
            let shirt_line = &draft.lines[0];
            let price = shirt_line.unit_price.unwrap();
            serde_json::from_value::<autoxide_invoices::api::DocumentLine>(serde_json::json!({
                "line_no": 1,
                "kind": "goods".to_owned(),
                "item_ref": shirt_line.item_ref.clone(),
                "description": shirt_line.description.clone(),
                "quantity": "1".to_owned(),
                "unit_price": price,
                "discount": money(0),
                "net": price,
                "tax_category": Some("vat.standard".to_owned()),
                "rate_percent": Some("10".to_owned()),
                "tax": money(tax),
                "total": money(price.minor() + tax),
            }))
            .unwrap()
        };
        for (tax, expected) in [(0, false), (1, false), (2_000, true)] {
            let line = invoice_line(tax);
            world.invoices.documents.lock().unwrap()[0].0.lines = vec![line];
            let (_, differs) = buyer.send("GET", &format!("/me/orders/{id}/documents"), None).await;
            assert_eq!(differs["data"][0]["differs_from_order"], expected, "{tax}: {differs}");
        }
        // Tổng hoá đơn lệch tổng đơn quá ngưỡng (vd đơn trộn hai chế độ giá lập sai): khác.
        let saved = world.invoices.documents.lock().unwrap()[0].0.total;
        world.invoices.documents.lock().unwrap()[0].0.total = money(saved.minor() + 15_000);
        let (_, differs) = buyer.send("GET", &format!("/me/orders/{id}/documents"), None).await;
        assert_eq!(differs["data"][0]["differs_from_order"], true, "{differs}");
        world.invoices.documents.lock().unwrap()[0].0.total = saved;
        world.invoices.documents.lock().unwrap()[0].0.lines = Vec::new();
        let document = docs["data"][0]["document_id"].as_str().unwrap().to_owned();
        let answer = shop
            .get(&format!("/api/v1/orders/me/orders/{id}/documents/{document}"))
            .token("buyer1")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.header("content-type"), "application/pdf");
        // Người khác không xem được.
        let (status, _) = Call::as_user(shop, "buyer2")
            .send("GET", &format!("/me/orders/{id}/documents"), None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Đã có hoá đơn: xin lại → 409.
        let (status, again) =
            buyer.send("POST", &format!("/me/orders/{id}/invoice"), Some(json!({}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{again}");
        assert_eq!(again["code"], "orders.invoice_already_issued");

        // Trả 1 áo → hoàn tiền → hoá đơn điều chỉnh giảm đúng 1 đơn vị.
        shop.orgs.set(shop.tree.a, "orders.allowed_return_reasons", json!(["changed_mind"]));
        let (status, asked) = buyer
            .send(
                "POST",
                &format!("/me/orders/{id}/returns"),
                Some(return_body(shirt, 1, "changed_mind")),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let return_id = asked["data"]["id"].as_str().unwrap().to_owned();
        for action in ["approve", "receive", "refund"] {
            let (status, moved) = step(shop, &return_id, json!({"action": action})).await;
            assert_eq!(status, StatusCode::OK, "{action}: {moved}");
        }
        drain(shop).await;
        drain(shop).await;
        {
            let documents = world.invoices.documents.lock().unwrap();
            assert_eq!(
                documents.len(),
                2,
                "{:?}",
                documents.iter().map(|d| &d.0.reference).collect::<Vec<_>>()
            );
            let (adjustment, draft) = &documents[1];
            assert_eq!(adjustment.relation.as_deref(), Some("adjustment"));
            assert_eq!(adjustment.direction, "decrease");
            assert_eq!(adjustment.related_document_id, Some(documents[0].0.id));
            assert_eq!(draft.lines.len(), 1);
            assert_eq!(draft.lines[0].unit_price.map(|price| price.minor()), Some(100_000));
        }
        let (_, docs) =
            buyer.send("GET", &format!("/me/orders/{id}/documents?order=asc"), None).await;
        assert_eq!(docs["data"].as_array().unwrap().len(), 2);
        assert_eq!(docs["data"][1]["kind"], "adjustment");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoa_don_theo_yeu_cau_cho_doanh_nghiep() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        shop.orgs.set(shop.tree.a, "orders.invoice_timing", json!("on_request"));
        let (id, _) = delivered_order(shop).await;
        drain(shop).await;
        assert!(kinds_of(&world).is_empty(), "on_request: chưa xin thì chưa lập");
        let buyer = Call::as_user(shop, "buyer1");
        let uri = format!("/me/orders/{id}/invoice");
        let (status, refused) = buyer.send("POST", &uri, Some(json!({"tax_code": "12ab"}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let (status, issued) = buyer
            .send(
                "POST",
                &uri,
                Some(json!({"tax_code": "0101234567", "name": "Công ty An Bình",
                    "address": "1 Tràng Tiền, Hà Nội", "email": "ketoan@example.com"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["data"]["document"]["status"], "issued");
        let documents = world.invoices.documents.lock().unwrap();
        let buyer: &Buyer = &documents[0].1.buyer;
        assert_eq!(buyer.kind, "business");
        assert_eq!(buyer.tax_code.as_deref(), Some("0101234567"));
        assert_eq!(buyer.email.as_deref(), Some("ketoan@example.com"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_xac_nhan_va_trang_thai_gui_mot_lan() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        assert!(world.notifier.kinds().contains(&"orders.order_placed".to_owned()));
        let (id, _) = delivered_order(shop).await;
        drain(shop).await;
        drain(shop).await;
        let sent = world.notifier.sent();
        let kinds: Vec<&str> = sent.iter().map(|notification| notification.kind.as_str()).collect();
        assert!(kinds.contains(&"orders.order_placed"), "{kinds:?}");
        assert!(kinds.contains(&"orders.order_delivered"), "{kinds:?}");
        // COD: không có thư "đã thanh toán".
        assert!(!kinds.contains(&"orders.order_confirmed"), "{kinds:?}");
        let placed = sent.iter().find(|n| n.kind == "orders.order_placed").unwrap();
        assert_eq!(placed.recipient, Recipient::User(Uuid::from_u128(101)));
        let (_, found) = Call::as_user(shop, "boss").send("GET", &format!("/{id}"), None).await;
        assert_eq!(placed.params["number"], found["data"]["number"]);
        // Mỗi event một tin: chạy lại không gửi thêm.
        let before = sent.len();
        drain(shop).await;
        assert_eq!(world.notifier.sent().len(), before);
    })
    .await
    .unwrap();
}

/// Mở ca của quầy `Q1` cửa hàng A với 500.000 tiền đầu ca; trả ID ca.
async fn open_shift(shop: &Shop, who: &str) -> String {
    let (status, opened) = Call::as_user(shop, who)
        .send(
            "POST",
            "/pos/shifts",
            Some(json!({"org_id": shop.tree.a.as_uuid(), "register_code": "Q1",
                "opening_cash": {"amount": "500000", "currency": "VND"}})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    opened["data"]["id"].as_str().unwrap().to_owned()
}

fn vnd_json(minor: i64) -> Value {
    json!({"amount": minor.to_string(), "currency": "VND"})
}

#[tokio::test]
async fn ban_tai_quay_tru_kho_cua_hang_va_gui_lai_cung_ma() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        let tea = shop.catalog.add(shop.tree.a, 45_000);
        shop.inventory.stock(shop.tree.a, tea, 3);
        let shift = open_shift(shop, "boss").await;
        // Một ca mở mỗi quầy.
        let (status, twice) = Call::as_user(shop, "boss")
            .send(
                "POST",
                "/pos/shifts",
                Some(json!({"org_id": shop.tree.a.as_uuid(), "register_code": "Q1",
                    "opening_cash": vnd_json(0)})),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{twice}");
        assert_eq!(twice["code"], "orders.shift_already_open");
        // PT-8: ca ở nút không có trong cây của khách (ID bịa) bị từ chối, kể cả với quyền toàn khách.
        let (status, ghost) = Call::as_user(shop, "boss")
            .send(
                "POST",
                "/pos/shifts",
                Some(json!({"org_id": Uuid::now_v7(), "register_code": "Q9", "opening_cash": vnd_json(0)})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{ghost}");
        assert_eq!(ghost["code"], "org_out_of_scope");

        let cashier = Call::as_user(shop, "cashier_a");
        let lines = json!([{"variant_id": tea, "quantity": 2}]);
        let (status, quoted) = cashier
            .send("POST", "/pos/quote", Some(json!({"shift_id": shift, "lines": lines, "codes": ["NOPE"]})))
            .await;
        assert_eq!(status, StatusCode::OK, "{quoted}");
        assert_eq!(minor(&quoted["data"]["totals"]["total"]), 90_000);

        // Tổng khoản thu khác tổng đơn: 422.
        let sale = |payments: Value| {
            json!({"shift_id": shift, "reference": "R-1", "lines": lines, "payments": payments})
        };
        let (status, mismatch) = cashier
            .send("POST", "/pos/sales", Some(sale(json!([{"method": "cash", "amount": vnd_json(50_000)}]))))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{mismatch}");
        assert_eq!(mismatch["code"], "orders.payments_mismatch");

        // PT-5: các khoản cộng vượt `i64` là 422 `money.overflow`, không panic (500).
        let (status, overflow) = cashier
            .send("POST", "/pos/sales", Some(sale(json!([
                {"method": "card_terminal", "amount": vnd_json(i64::MAX), "approval_code": "A1"},
                {"method": "vietqr", "amount": vnd_json(1), "approval_code": "Q1"}]))))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{overflow}");
        assert_eq!(overflow["code"], "money.overflow");
        // PT-6: khoản thu khác tiền của ca (JPY ở ca VND) bị từ chối, không ghi như VND.
        let jpy = json!({"amount": "90000", "currency": "JPY"});
        for paid in [json!([{"method": "card_terminal", "amount": jpy, "approval_code": "A1"}]),
            json!([{"method": "cash", "amount": vnd_json(90_000), "tendered": {"amount": "100000", "currency": "JPY"}}])]
        {
            let (status, foreign) = cashier.send("POST", "/pos/sales", Some(sale(paid))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{foreign}");
            assert_eq!(foreign["code"], "orders.payment_currency_mismatch");
        }

        let paid = json!([{"method": "cash", "amount": vnd_json(60_000), "tendered": vnd_json(100_000)},
            {"method": "card_terminal", "amount": vnd_json(30_000), "approval_code": "A1"}]);
        let (status, sold) = cashier.send("POST", "/pos/sales", Some(sale(paid.clone()))).await;
        assert_eq!(status, StatusCode::CREATED, "{sold}");
        assert_eq!(sold["data"]["order"]["status"], "delivered");
        assert_eq!(sold["data"]["order"]["channel"], "pos");
        assert_eq!(sold["data"]["order"]["payment_status"], "paid");
        assert_eq!(minor(&sold["data"]["change"]), 40_000);
        let order = sold["data"]["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(shop.inventory.available(shop.tree.a, tea), 1);

        // Máy quầy gửi lại cùng mã (kể cả song song): cùng một đơn, không trừ kho thêm.
        let again = (0..6).map(|_| cashier.send("POST", "/pos/sales", Some(sale(paid.clone()))));
        for (status, replay) in join_all(again).await {
            assert_eq!(status, StatusCode::OK, "{replay}");
            assert_eq!(replay["data"]["order"]["id"], order.as_str());
            assert_eq!(minor(&replay["data"]["change"]), 40_000);
        }
        assert_eq!(shop.inventory.available(shop.tree.a, tea), 1);
        // Cùng mã, nội dung khác: 422.
        let other = json!([{"method": "cash", "amount": vnd_json(90_000)}]);
        let (status, reused) = cashier.send("POST", "/pos/sales", Some(sale(other))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reused}");
        assert_eq!(reused["code"], "orders.idempotency_key_reused");

        // Hoá đơn khởi tạo từ máy tính tiền khi giao (khách nhận tại chỗ).
        drain(shop).await;
        assert_eq!(kinds_of(&world), vec!["cash_register_invoice".to_owned()]);
        // Sổ: tiền mặt vào két, thẻ vào tài khoản chờ của ngân hàng.
        let cash = AccountKey::new(shop.tree.a, "cash.on_hand", vnd());
        assert_eq!(shop.ledger.net_debit(&cash), 60_000);
        assert_eq!(status_of(shop, order.parse().unwrap()).await, "delivered");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_ca_co_chenh_lech_can_ly_do_ghi_so_va_duyet_khi_vuot_nguong() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        let tea = shop.catalog.add(shop.tree.a, 45_000);
        shop.inventory.stock(shop.tree.a, tea, 10);
        let shift = open_shift(shop, "boss").await;
        let sale = json!({"shift_id": shift, "reference": "R-1",
            "lines": [{"variant_id": tea, "quantity": 1}],
            "payments": [{"method": "cash", "amount": vnd_json(45_000), "tendered": vnd_json(50_000)}]});
        let (status, sold) = Call::as_user(shop, "cashier_a").send("POST", "/pos/sales", Some(sale)).await;
        assert_eq!(status, StatusCode::CREATED, "{sold}");
        let boss = Call::as_user(shop, "boss");
        let close = format!("/pos/shifts/{shift}/close");
        // PT-6 / PT-5: tiền đếm khác tiền của ca, hay `i64::MIN` (phép trừ tràn), là 422 — không ghi, không panic.
        let (status, refused) = boss
            .send("POST", &close, Some(json!({"counted_cash": {"amount": "545000", "currency": "JPY"}})))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "orders.cash_currency_mismatch");
        let (status, refused) =
            boss.send("POST", &close, Some(json!({"counted_cash": vnd_json(i64::MIN)}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        // Dự kiến 545.000; đếm được 540.000: thiếu 5.000 → cần lý do và ghi chú.
        let (status, refused) =
            boss.send("POST", &close, Some(json!({"counted_cash": vnd_json(540_000)}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        let fields: Vec<&str> =
            refused["errors"].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap()).collect();
        assert!(fields.contains(&"variance_reason") && fields.contains(&"variance_note"), "{refused}");
        let (status, closed) = boss
            .send(
                "POST",
                &close,
                Some(json!({"counted_cash": vnd_json(540_000), "variance_reason": "wrong_change",
                    "variance_note": "Thối nhầm"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert_eq!(closed["data"]["status"], "closed");
        assert_eq!(minor(&closed["data"]["expected_cash"]), 545_000);
        assert_eq!(minor(&closed["data"]["variance"]), -5_000);
        let shortage = AccountKey::new(shop.tree.a, "orders.cash_shortage", vnd());
        assert_eq!(shop.ledger.net_debit(&shortage), 5_000);
        assert_eq!(count_events(shop, "orders.pos_shift_closed").await, 1);
        // Đã đóng: không đóng lại, không bán tiếp.
        let (status, _) = boss.send("POST", &close, Some(json!({"counted_cash": vnd_json(0)}))).await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Ca mới, thừa 300.000 (vượt ngưỡng mặc định 200.000): chờ người khác duyệt.
        let shift = open_shift(shop, "boss").await;
        let (status, pending) = boss
            .send(
                "POST",
                &format!("/pos/shifts/{shift}/close"),
                Some(json!({"counted_cash": vnd_json(800_000), "variance_reason": "unrecorded_sale",
                    "variance_note": "Bán chưa ghi"})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{pending}");
        assert_eq!(pending["data"]["status"], "pending_approval");
        let overage = AccountKey::new(shop.tree.a, "orders.cash_overage", vnd());
        assert_eq!(shop.ledger.net_debit(&overage), 0, "chưa duyệt thì chưa ghi sổ");
        let approve = format!("/pos/shifts/{shift}/approve");
        let (status, own) = boss.send("POST", &approve, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{own}");
        assert_eq!(own["code"], "orders.shift_approval_self");
        // Quyền mở / đóng ca hằng ngày không đủ duyệt: cần `orders.pos.approve` (người thứ hai, rủi ro tiền).
        let (status, refused) = Call::as_user(shop, "shift_lead").send("POST", &approve, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "permission_denied");
        let (status, approved) = Call::as_user(shop, "boss2").send("POST", &approve, None).await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["data"]["status"], "closed");
        assert_eq!(shop.ledger.net_debit(&overage), -300_000);
        // Thu ngân không có `orders.pos.shift`.
        let (status, _) = Call::as_user(shop, "cashier_a")
            .send(
                "POST",
                "/pos/shifts",
                Some(json!({"org_id": shop.tree.a.as_uuid(), "register_code": "Q2",
                    "opening_cash": vnd_json(0)})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_ca_va_ban_cung_luc_tien_ky_vong_du_luot_ban() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        let tea = shop.catalog.add(shop.tree.a, 45_000);
        shop.inventory.stock(shop.tree.a, tea, 100);
        for round in 0..3 {
            let shift = open_shift(shop, "boss").await;
            let cashier = Call::as_user(shop, "cashier_a");
            let boss = Call::as_user(shop, "boss");
            let sales = (0..4).map(|index| {
                let sale = json!({"shift_id": shift, "reference": format!("R-{round}-{index}"),
                    "lines": [{"variant_id": tea, "quantity": 1}],
                    "payments": [{"method": "cash", "amount": vnd_json(45_000)}]});
                cashier.send("POST", "/pos/sales", Some(sale))
            });
            // Đóng ca trong lúc thu ngân đang bán. Tiền kỳ vọng từng tính ngoài transaction và lượt
            // bán không kiểm lại ca còn mở: lượt bán ghi sau khi đã cộng tiền → két lệch, đơn nằm
            // trong ca đã đóng.
            let close_uri = format!("/pos/shifts/{shift}/close");
            let close = boss.send(
                "POST",
                &close_uri,
                Some(json!({"counted_cash": vnd_json(500_000), "variance_reason": "wrong_change",
                    "variance_note": "Đóng ca giữa giờ"})),
            );
            let (sold, closed) = tokio::join!(join_all(sales), close);
            assert_eq!(closed.0, StatusCode::OK, "{}", closed.1);
            let created = sold.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
            for (status, answer) in &sold {
                assert!(
                    *status == StatusCode::CREATED || answer["code"] == "orders.shift_not_open",
                    "{status} {answer}"
                );
            }
            assert_eq!(
                minor(&closed.1["data"]["expected_cash"]),
                500_000 + 45_000 * created as i64,
                "{}",
                closed.1
            );
        }
    })
    .await
    .unwrap();
}

/// P17: tiền của ca là tiền của cửa hàng (`organizations.currency`, VND khi chưa đặt), không theo tiền
/// đầu ca client gửi. Lệch → 422; cửa hàng đặt USD thì ca USD.
#[tokio::test]
async fn tien_te_cua_ca_la_tien_te_cua_cua_hang() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        let boss = Call::as_user(shop, "boss");
        let open = |register: &str, cash: Value| {
            json!({"org_id": shop.tree.a.as_uuid(), "register_code": register, "opening_cash": cash})
        };
        let usd = json!({"amount": "100", "currency": "USD"});
        // Chưa đặt tiền tệ: VND. Tiền đầu ca USD (kể cả 0 USD) bị từ chối, không mở ca USD.
        for cash in [usd.clone(), json!({"amount": "0", "currency": "USD"})] {
            let (status, refused) = boss.send("POST", "/pos/shifts", Some(open("Q1", cash))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
            assert_eq!(refused["code"], "orders.shift_currency_mismatch");
            assert!(refused["detail"].as_str().unwrap().contains("VND"), "{refused}");
        }
        let (status, opened) = boss.send("POST", "/pos/shifts", Some(open("Q1", vnd_json(0)))).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        assert_eq!(opened["data"]["opening_cash"]["currency"], "VND", "{opened}");

        // Cửa hàng đặt USD: ca USD mở được, VND bị từ chối.
        shop.orgs.set(shop.tree.a, "organizations.currency", json!("USD"));
        let (status, refused) = boss.send("POST", "/pos/shifts", Some(open("Q2", vnd_json(0)))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["code"], "orders.shift_currency_mismatch");
        assert!(refused["detail"].as_str().unwrap().contains("USD"), "{refused}");
        let (status, opened) = boss.send("POST", "/pos/shifts", Some(open("Q2", usd))).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        assert_eq!(opened["data"]["opening_cash"]["currency"], "USD", "{opened}");
        assert_eq!(minor(&opened["data"]["opening_cash"]), 100);
    })
    .await
    .unwrap();
}

/// Hai dòng POS cùng biến thể: kết quả thuế gắn theo khoá dòng (= biến thể) nên dòng sau từng mất thuế.
/// Bây giờ bị từ chối 422 (gộp số lượng vào một dòng).
#[tokio::test]
async fn ban_tai_quay_hai_dong_cung_bien_the_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let shop = &world.shop;
        let tea = shop.catalog.add(shop.tree.a, 45_000);
        shop.inventory.stock(shop.tree.a, tea, 10);
        let shift = open_shift(shop, "boss").await;
        let lines = json!([{"variant_id": tea, "quantity": 1}, {"variant_id": tea, "quantity": 1}]);
        let (status, quoted) = Call::as_user(shop, "cashier_a")
            .send("POST", "/pos/quote", Some(json!({"shift_id": shift, "lines": lines})))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{quoted}");
        assert_eq!(quoted["errors"][0]["field"], "lines[1].variant_id", "{quoted}");
    })
    .await
    .unwrap();
}

/// Lỗi tạm của `invoices` (chứng từ gốc đang gửi cơ quan thuế: `invoices.correction_pending`) phải để event thử lại,
/// không bị nuốt như lỗi "không sửa được"; điều chỉnh vượt chứng từ gốc thì coi như không sửa được (có báo).
#[test]
fn loi_tam_cua_hoa_don_de_event_thu_lai() {
    let order = Uuid::now_v7();
    let conflict = |code: &str| Err(Error::conflict(code.to_owned(), "x"));
    assert!(
        crate::invoicing::skip_unfixable(conflict("invoices.correction_pending"), order).is_err()
    );
    assert!(
        crate::invoicing::skip_unfixable(conflict("invoices.adjustment_exceeds_original"), order)
            .is_ok()
    );
    assert!(crate::invoicing::skip_unfixable(conflict("invoices.not_correctable"), order).is_ok());
}
