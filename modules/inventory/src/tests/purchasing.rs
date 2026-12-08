//! Nhập hàng: nhà cung cấp (công nợ qua `ledger`), đơn đặt hàng nhận một phần, phiếu nhập ghi sổ
//! cái đúng một lần, ghi lại khi lỗi, trả hàng nhà cung cấp đảo bút toán.

use super::CatalogExt as _;
use std::sync::Arc;

use autoxide_ledger::api::Ledger;
use autoxide_ledger::api::Side;
use autoxide_ledger::api::testing::FakeLedger;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{Shop, assert_consistent, call, drain, level, shop_with};

async fn shop_with_ledger(test: &TestDatabase) -> (Shop, Arc<FakeLedger>) {
    let ledger = Arc::new(FakeLedger::new());
    let provided = ledger.clone();
    let shop = shop_with(test, move |builder, _| builder.provide::<dyn Ledger>(provided)).await;
    (shop, ledger)
}

fn vnd(minor: i64) -> Value {
    json!({"amount": minor.to_string(), "currency": "VND"})
}

async fn supplier(app: &TestApp, code: &str) -> String {
    let (status, made) = call(
        app,
        "POST",
        "/suppliers",
        "boss",
        Some(json!({"code": code, "name": "Công ty Trà Việt", "tax_code": "0101234567"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn nhap_hang_mot_phan_theo_po_va_ghi_so_cai_mot_lan() {
    TestDatabase::run(async |test| {
        let (shop, ledger) = shop_with_ledger(test).await;
        let tea = shop.catalog.item();
        let a = shop.tree.a.as_uuid();
        let supplier = supplier(&shop, "TRA-VIET").await;
        let (status, problem) = call(&shop, "POST", "/suppliers", "boss", Some(json!({"code": "TRA-VIET", "name": "Khác"}))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("inventory.supplier_code_taken")));

        let order = json!({"org_id": a, "supplier_id": supplier, "lines": [{"variant_id": tea, "quantity": 10, "unit_cost": vnd(50_000)}]});
        let (status, po) = call(&shop, "POST", "/purchase-orders", "boss", Some(order)).await;
        assert_eq!(status, StatusCode::CREATED, "{po}");
        assert_eq!(po["data"]["total"], vnd(500_000));
        let id = po["data"]["id"].as_str().unwrap().to_owned();
        let (status, ordered) = call(&shop, "POST", &format!("/purchase-orders/{id}/order"), "boss", None).await;
        assert_eq!((status, &ordered["data"]["status"]), (StatusCode::OK, &json!("ordered")));
        assert_eq!(level(&shop, shop.tree.a, tea).await["incoming"], 10);

        // P17: giá nhập khác tiền của đơn mua (USD với đơn VND) bị từ chối, không đổi gì — kể cả khi kho
        // chưa có tồn (kiểm giá vốn bình quân không bắt được).
        let foreign = json!({"org_id": a, "purchase_order_id": id, "reference": "GRN-USD",
            "lines": [{"variant_id": tea, "quantity": 4, "unit_cost": {"amount": "2", "currency": "USD"}}]});
        let (status, problem) = call(&shop, "POST", "/receipts", "boss", Some(foreign)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "inventory.purchase_order_currency_mismatch");
        assert!(problem["detail"].as_str().unwrap().contains("purchase order is in VND"), "{problem}");
        let found = level(&shop, shop.tree.a, tea).await;
        assert_eq!((found["on_hand"].as_i64(), found["incoming"].as_i64()), (Some(0), Some(10)));
        let (_, po) = call(&shop, "GET", &format!("/purchase-orders/{id}"), "boss", None).await;
        assert_eq!(po["data"]["status"], "ordered");

        // Nhận 4 rồi quá số còn lại.
        let receipt = |reference: &str, quantity: i64| {
            json!({"org_id": a, "purchase_order_id": id, "reference": reference,
                   "lines": [{"variant_id": tea, "quantity": quantity, "unit_cost": vnd(50_000)}]})
        };
        let (status, first) = call(&shop, "POST", "/receipts", "boss", Some(receipt("GRN-1", 4))).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        assert_eq!(first["data"]["ledger_status"], "pending");
        assert!(first["data"]["number"].as_str().unwrap().starts_with("PN-"));
        let (status, again) = call(&shop, "POST", "/receipts", "boss", Some(receipt("GRN-1", 4))).await;
        assert_eq!((status, &again["data"]["id"]), (StatusCode::OK, &first["data"]["id"]));
        let (status, problem) = call(&shop, "POST", "/receipts", "boss", Some(receipt("GRN-2", 7))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("inventory.over_receipt")));
        let found = level(&shop, shop.tree.a, tea).await;
        assert_eq!((found["on_hand"].as_i64(), found["incoming"].as_i64()), (Some(4), Some(6)));
        assert_eq!(found["average_cost"], vnd(50_000));
        let (_, po) = call(&shop, "GET", &format!("/purchase-orders/{id}"), "boss", None).await;
        assert_eq!(po["data"]["status"], "partially_received");

        // Job ghi sổ: chạy hai lần, ledger chỉ nhận một mã tham chiếu.
        drain(&shop).await;
        drain(&shop).await;
        let receipt_id = first["data"]["id"].as_str().unwrap();
        assert_eq!(ledger.references(), vec![format!("inventory.receipt:{receipt_id}")]);
        let (_, posted) = call(&shop, "GET", &format!("/receipts/{receipt_id}"), "boss", None).await;
        assert_eq!(posted["data"]["ledger_status"], "posted");
        // Công nợ nhà cung cấp: 4 × 50 000.
        let (_, found) = call(&shop, "GET", &format!("/suppliers/{supplier}"), "boss", None).await;
        assert_eq!(found["data"]["payable"], vnd(200_000));

        // Các danh sách nhập hàng trả về đúng chứng từ vừa tạo (cũng là test gọi thành công từng danh sách).
        for (path, key) in [("/suppliers", &supplier), ("/purchase-orders", &id), ("/receipts", &receipt_id.to_owned())] {
            let (status, listed) = call(&shop, "GET", path, "boss", None).await;
            assert_eq!(status, StatusCode::OK, "{path}: {listed}");
            let ids: Vec<_> = listed["data"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect();
            assert!(ids.contains(&key.as_str()), "{path}: {listed}");
        }

        // Đóng đơn: 6 chưa về bỏ khỏi `incoming`.
        let (status, closed) = call(&shop, "POST", &format!("/purchase-orders/{id}/close"), "boss", None).await;
        assert_eq!((status, &closed["data"]["status"]), (StatusCode::OK, &json!("closed")));
        assert_eq!(level(&shop, shop.tree.a, tea).await["incoming"], 0);
        assert_consistent(&shop).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ghi_so_loi_thi_ghi_lai_va_tra_hang_dao_but_toan() {
    TestDatabase::run(async |test| {
        let (shop, ledger) = shop_with_ledger(test).await;
        let tea = shop.catalog.item();
        let a = shop.tree.a.as_uuid();
        let supplier = supplier(&shop, "S-2").await;
        ledger.fail_next_posts(1);
        let body = json!({"org_id": a, "supplier_id": supplier, "reference": "GRN-9",
                          "lines": [{"variant_id": tea, "quantity": 5, "unit_cost": vnd(10_000)}]});
        let (status, made) = call(&shop, "POST", "/receipts", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap().to_owned();
        drain(&shop).await;
        let (_, failed) = call(&shop, "GET", &format!("/receipts/{id}"), "boss", None).await;
        assert_eq!((failed["data"]["ledger_status"].as_str(), failed["data"]["ledger_error_code"].as_str()), (Some("failed"), Some("ledger.period_closed")));
        // Ghi lại.
        let (status, retried) = call(&shop, "POST", &format!("/receipts/{id}/retry-ledger"), "boss", None).await;
        assert_eq!((status, &retried["data"]["ledger_status"]), (StatusCode::OK, &json!("pending")));
        drain(&shop).await;
        let (_, posted) = call(&shop, "GET", &format!("/receipts/{id}"), "boss", None).await;
        assert_eq!(posted["data"]["ledger_status"], "posted");

        // Trả 2 cho nhà cung cấp: giá vốn hiện tại, bút toán đảo (Nợ phải trả / Có hàng tồn kho).
        let back = json!({"org_id": a, "supplier_id": supplier, "receipt_id": id, "reference": "RET-1",
                          "lines": [{"variant_id": tea, "quantity": 2}]});
        let (status, returned) = call(&shop, "POST", "/supplier-returns", "boss", Some(back)).await;
        assert_eq!(status, StatusCode::CREATED, "{returned}");
        assert_eq!(returned["data"]["total"], vnd(20_000));
        assert!(returned["data"]["number"].as_str().unwrap().starts_with("TH-"));
        drain(&shop).await;
        assert_eq!(ledger.references().len(), 2);
        let posted = ledger.entries().last().cloned().unwrap();
        assert_eq!((posted.lines[0].side, posted.lines[0].amount), (Side::Debit, 20_000), "{posted:?}");
        let (status, listed) = call(&shop, "GET", "/supplier-returns", "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"][0]["id"], returned["data"]["id"], "{listed}");
        let (_, found) = call(&shop, "GET", &format!("/suppliers/{supplier}"), "boss", None).await;
        assert_eq!(found["data"]["payable"], vnd(30_000));
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"], 3);
        let (_, ledger_lines) = call(&shop, "GET", "/movements?kind=supplier_return", "boss", None).await;
        assert_eq!(ledger_lines["data"][0]["quantity"], -2);
        assert_consistent(&shop).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_ledger_thi_khong_ghi_so() {
    TestDatabase::run(async |test| {
        let shop = super::shop(test).await;
        let tea = shop.catalog.item();
        let supplier = supplier(&shop, "S-3").await;
        let (_, found) = call(&shop, "GET", &format!("/suppliers/{supplier}"), "boss", None).await;
        assert!(found["data"].get("payable").is_none(), "{found}");
        let body = json!({"org_id": shop.tree.a.as_uuid(), "supplier_id": supplier, "reference": "GRN-X",
                          "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1)}]});
        let (_, made) = call(&shop, "POST", "/receipts", "boss", Some(body)).await;
        assert_eq!(made["data"]["ledger_status"], "not_applicable");
        // Nhân viên kho B không thấy nhà cung cấp của nút gốc? Nhà cung cấp ở gốc: keeper_b (độ sâu
        // `unit` ở B) không thấy.
        let (status, _) = call(&shop, "GET", &format!("/suppliers/{supplier}"), "keeper_b", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// P17: công nợ của nhà cung cấp giữ theo tiền của nó; đơn mua, phiếu nhập trực tiếp và phiếu trả hàng bằng
/// tiền khác bị từ chối (trước đây thành khoản nợ USD mà công nợ VND của nhà cung cấp không thấy).
#[tokio::test]
async fn chung_tu_khac_tien_cua_nha_cung_cap_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (shop, ledger) = shop_with_ledger(test).await;
        let tea = shop.catalog.item();
        let a = shop.tree.a.as_uuid();
        let vnd_supplier = supplier(&shop, "S-VND").await;
        let usd = json!({"amount": "2", "currency": "USD"});
        let refused = |problem: &Value| {
            assert_eq!(problem["code"], "inventory.supplier_currency_mismatch", "{problem}");
            assert!(problem["detail"].as_str().unwrap().contains("kept in VND"), "{problem}");
        };

        // Đơn mua: tạo bằng USD bị từ chối; sửa đơn VND sang USD cũng vậy.
        let order = |cost: &Value| {
            json!({"org_id": a, "supplier_id": vnd_supplier,
            "lines": [{"variant_id": tea, "quantity": 3, "unit_cost": cost}]})
        };
        let (status, problem) =
            call(&shop, "POST", "/purchase-orders", "boss", Some(order(&usd))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        refused(&problem);
        let (status, po) =
            call(&shop, "POST", "/purchase-orders", "boss", Some(order(&vnd(1_000)))).await;
        assert_eq!(status, StatusCode::CREATED, "{po}");
        let po = po["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) =
            call(&shop, "PATCH", &format!("/purchase-orders/{po}"), "boss", Some(order(&usd)))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        refused(&problem);
        let (_, found) = call(&shop, "GET", &format!("/purchase-orders/{po}"), "boss", None).await;
        assert_eq!(found["data"]["total"], vnd(3_000), "đơn giữ nguyên");

        // Phiếu nhập trực tiếp bằng USD: không nhập, không ghi sổ.
        let receipt = json!({"org_id": a, "supplier_id": vnd_supplier, "reference": "GRN-USD",
            "lines": [{"variant_id": tea, "quantity": 5, "unit_cost": usd}]});
        let (status, problem) = call(&shop, "POST", "/receipts", "boss", Some(receipt)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        refused(&problem);
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"].as_i64().unwrap_or(0), 0);

        // Nhập VND rồi trả hàng bằng USD: bị từ chối, tồn và công nợ giữ nguyên.
        let receipt = json!({"org_id": a, "supplier_id": vnd_supplier, "reference": "GRN-VND",
            "lines": [{"variant_id": tea, "quantity": 5, "unit_cost": vnd(10_000)}]});
        let (status, made) = call(&shop, "POST", "/receipts", "boss", Some(receipt)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        drain(&shop).await;
        let back = json!({"org_id": a, "supplier_id": vnd_supplier, "reference": "RET-USD",
            "lines": [{"variant_id": tea, "quantity": 2, "unit_cost": usd}]});
        let (status, problem) = call(&shop, "POST", "/supplier-returns", "boss", Some(back)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        refused(&problem);
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"], 5);
        let (_, found) =
            call(&shop, "GET", &format!("/suppliers/{vnd_supplier}"), "boss", None).await;
        assert_eq!(found["data"]["payable"], vnd(50_000));
        assert_eq!(ledger.references().len(), 1, "chỉ phiếu nhập VND được ghi sổ");

        // Đã có chứng từ: không đổi tiền tệ của nhà cung cấp (công nợ VND sẽ biến khỏi `payable`).
        let path = format!("/suppliers/{vnd_supplier}");
        let (status, problem) =
            call(&shop, "PATCH", &path, "boss", Some(json!({"currency": "USD"}))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "inventory.supplier_currency_locked");
        let (status, same) =
            call(&shop, "PATCH", &path, "boss", Some(json!({"currency": "VND"}))).await;
        assert_eq!(status, StatusCode::OK, "giữ nguyên tiền tệ thì được: {same}");
        // Nhà cung cấp chưa có chứng từ thì đổi được.
        let fresh = supplier(&shop, "S-NEW").await;
        let (status, changed) = call(
            &shop,
            "PATCH",
            &format!("/suppliers/{fresh}"),
            "boss",
            Some(json!({"currency": "USD"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(changed["data"]["currency"], "USD", "{changed}");
        // Chỉ có một phiếu nhập trực tiếp (không đơn mua) cũng khoá tiền tệ.
        let direct = supplier(&shop, "S-RCV").await;
        let receipt = json!({"org_id": a, "supplier_id": direct, "reference": "GRN-RCV",
            "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(10_000)}]});
        let (status, made) = call(&shop, "POST", "/receipts", "boss", Some(receipt)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, problem) = call(
            &shop,
            "PATCH",
            &format!("/suppliers/{direct}"),
            "boss",
            Some(json!({"currency": "USD"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "inventory.supplier_currency_locked");
        assert_consistent(&shop).await;
    })
    .await
    .unwrap();
}

/// Phiếu nhập trực tiếp và trả hàng nêu thẳng nhà cung cấp: người nhập phải xem được nhà cung cấp đó
/// (`inventory.purchasing.read` ở nút của nhà cung cấp). Thiếu permission → 403; nhà cung cấp ở nhánh khác → 404
/// như khi tra thẳng (không lộ có hay không). Nhập theo đơn đặt hàng chỉ cần `inventory.receive`.
#[tokio::test]
async fn nhap_truc_tiep_can_quyen_xem_nha_cung_cap() {
    TestDatabase::run(async |test| {
        let (shop, _) = {
            let ledger = Arc::new(FakeLedger::new());
            let provided = ledger.clone();
            let shop = shop_with(test, move |builder, tree| {
                builder.provide::<dyn Ledger>(provided).member(
                    "clerk_a",
                    4,
                    tree.a,
                    &[("inventory.read", autoxide_kernel::access::Scope::Unit), ("inventory.receive", autoxide_kernel::access::Scope::Unit)],
                )
            })
            .await;
            (shop, ledger)
        };
        let tea = shop.catalog.item();
        let (a, b) = (shop.tree.a.as_uuid(), shop.tree.b.as_uuid());
        // Nhà cung cấp riêng của kho B.
        let (status, made) = call(&shop, "POST", "/suppliers", "boss",
            Some(json!({"org_id": b, "code": "S-B", "name": "Nhà cung cấp của kho B"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let of_b = made["data"]["id"].as_str().unwrap().to_owned();
        let receipt = |reference: &str, supplier: &str| {
            json!({"org_id": a, "supplier_id": supplier, "reference": reference,
                "lines": [{"variant_id": tea, "quantity": 2, "unit_cost": vnd(1_000)}]})
        };

        // keeper_a có `purchasing.read` chỉ ở kho A: nhà cung cấp kho B như không tồn tại.
        let (status, problem) = call(&shop, "POST", "/receipts", "keeper_a", Some(receipt("GRN-B", &of_b))).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("inventory.supplier_not_found")), "{problem}");
        let (status, problem) = call(&shop, "GET", &format!("/suppliers/{of_b}"), "keeper_a", None).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("inventory.supplier_not_found")), "{problem}");
        let back = json!({"org_id": a, "supplier_id": of_b, "reference": "RET-B",
            "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]});
        let (status, problem) = call(&shop, "POST", "/supplier-returns", "keeper_a", Some(back)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("inventory.supplier_not_found")), "{problem}");

        // clerk_a chỉ có `inventory.receive`: nêu thẳng nhà cung cấp → 403, kể cả nhà cung cấp của kho A.
        let (status, made) = call(&shop, "POST", "/suppliers", "boss",
            Some(json!({"org_id": a, "code": "S-A", "name": "Nhà cung cấp của kho A"}))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let of_a = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) = call(&shop, "POST", "/receipts", "clerk_a", Some(receipt("GRN-A1", &of_a))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"].as_i64().unwrap_or(0), 0, "không nhập gì");
        // ID không tồn tại cũng 403 (không dò được ID nào có thật); trả hàng nhà cung cấp cũng vậy.
        let unknown = uuid::Uuid::now_v7().to_string();
        let (status, problem) = call(&shop, "POST", "/receipts", "clerk_a", Some(receipt("GRN-X", &unknown))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        let back_a = json!({"org_id": a, "supplier_id": of_a, "reference": "RET-A",
            "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]});
        let (status, problem) = call(&shop, "POST", "/supplier-returns", "clerk_a", Some(back_a)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");

        // Người có quyền xem nhà cung cấp kho A thì nhập được; clerk_a nhập theo đơn đặt hàng được.
        let (status, made) = call(&shop, "POST", "/receipts", "keeper_a", Some(receipt("GRN-A2", &of_a))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let order = json!({"org_id": a, "supplier_id": of_a, "lines": [{"variant_id": tea, "quantity": 3, "unit_cost": vnd(1_000)}]});
        let (status, po) = call(&shop, "POST", "/purchase-orders", "boss", Some(order)).await;
        assert_eq!(status, StatusCode::CREATED, "{po}");
        let po = po["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = call(&shop, "POST", &format!("/purchase-orders/{po}/order"), "boss", None).await;
        assert_eq!(status, StatusCode::OK);
        let by_order = json!({"org_id": a, "purchase_order_id": po, "reference": "GRN-PO",
            "lines": [{"variant_id": tea, "quantity": 3, "unit_cost": vnd(1_000)}]});
        let (status, made) = call(&shop, "POST", "/receipts", "clerk_a", Some(by_order)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"], 5);

        // Đơn đặt hàng của kho B nhập vào kho A: như không có đơn (404), không lộ trạng thái của nó.
        let order = json!({"org_id": b, "supplier_id": of_b, "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]});
        let (status, po_b) = call(&shop, "POST", "/purchase-orders", "boss", Some(order)).await;
        assert_eq!(status, StatusCode::CREATED, "{po_b}");
        let po_b = po_b["data"]["id"].as_str().unwrap().to_owned();
        let into_a = json!({"org_id": a, "purchase_order_id": po_b, "reference": "GRN-POB",
            "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]});
        let (status, problem) = call(&shop, "POST", "/receipts", "boss", Some(into_a)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("inventory.purchase_order_not_found")), "{problem}");

        // Trả hàng nêu phiếu nhập gốc: phiếu phải cùng kho và cùng nhà cung cấp.
        let (status, grn_b) = call(&shop, "POST", "/receipts", "boss", Some(json!({"org_id": b, "supplier_id": of_b,
            "reference": "GRN-B2", "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]}))).await;
        assert_eq!(status, StatusCode::CREATED, "{grn_b}");
        let grn_b = grn_b["data"]["id"].as_str().unwrap().to_owned();
        let back = json!({"org_id": a, "supplier_id": of_a, "receipt_id": grn_b, "reference": "RET-WRONG",
            "lines": [{"variant_id": tea, "quantity": 1, "unit_cost": vnd(1_000)}]});
        let (status, problem) = call(&shop, "POST", "/supplier-returns", "boss", Some(back)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("inventory.receipt_not_found")), "{problem}");
        assert_consistent(&shop).await;
    })
    .await
    .unwrap();
}

/// Trả nhà cung cấp hai dòng cùng biến thể với hai giá (hai lô khác giá): mỗi dòng giữ giá của nó,
/// tổng = Σ số lượng × giá dòng (trước đây giá gom theo biến thể nên cả hai lấy giá dòng sau).
#[tokio::test]
async fn tra_nha_cung_cap_hai_dong_cung_bien_the_giu_gia_tung_dong() {
    TestDatabase::run(async |test| {
        let (shop, _ledger) = shop_with_ledger(test).await;
        let tea = shop.catalog.item();
        let a = shop.tree.a.as_uuid();
        let supplier = supplier(&shop, "S-DUP").await;
        let body = json!({"org_id": a, "supplier_id": supplier, "reference": "GRN-DUP",
                          "lines": [{"variant_id": tea, "quantity": 10, "unit_cost": vnd(150)}]});
        let (status, made) = call(&shop, "POST", "/receipts", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let back = json!({"org_id": a, "supplier_id": supplier, "reference": "RET-DUP",
                          "lines": [{"variant_id": tea, "quantity": 2, "unit_cost": vnd(100)},
                                    {"variant_id": tea, "quantity": 3, "unit_cost": vnd(200)}]});
        let (status, returned) = call(&shop, "POST", "/supplier-returns", "boss", Some(back)).await;
        assert_eq!(status, StatusCode::CREATED, "{returned}");
        assert_eq!(returned["data"]["total"], vnd(800), "{returned}");
        assert_eq!(level(&shop, shop.tree.a, tea).await["on_hand"], 5);
        assert_consistent(&shop).await;
    })
    .await
    .unwrap();
}
