//! Chứng từ (bước 36) trên chương trình thật — `invoices` cùng `tax` và `ledger` — qua REST, MCP và
//! `dyn Invoices` (cả SQLite và Postgres): phát hành đồng
//! thời không nhảy số, phát hành lại cùng số, nháp không số và xoá được, đã phát hành không xoá được,
//! bị từ chối gửi lại cùng số, lập thay cần uỷ nhiệm, hoá đơn máy tính tiền, ghi sổ và huỷ đảo sổ,
//! điều chỉnh / thay thế.

use autoxide_kernel::time::{Date, Timestamp};
use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{DEFAULT_TENANT, OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::einvoice::EInvoiceProvider;
use autoxide_ledger::api::{AccountKey, Ledger};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeEInvoiceProvider, TestApp, TestAppBuilder, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use autoxide_invoices::api::{Buyer, Document, Invoices, NewDocument, NewDocumentLine};

const PERMISSIONS: [&str; 10] = [
    "invoices.read",
    "invoices.write",
    "invoices.issue",
    "invoices.correct",
    "invoices.series_manage",
    "invoices.mandates_manage",
    "tax.read",
    "tax.packs_manage",
    "tax.profiles_manage",
    "ledger.read",
];

pub(super) struct Setup {
    pub(super) app: TestApp,
    provider: Arc<FakeEInvoiceProvider>,
    pub(super) seller: OrgId,
    market: OrgId,
}

pub(super) async fn setup(test: &TestDatabase) -> Setup {
    setup_with(test, |builder, _| builder).await
}

/// Như [`setup`]; `extra` thêm người dùng vào chương trình trước khi dựng (nhận nút `seller`, nút con của gốc).
pub(super) async fn setup_with(
    test: &TestDatabase,
    extra: impl FnOnce(TestAppBuilder<'_>, OrgId) -> TestAppBuilder<'_>,
) -> Setup {
    let provider = Arc::new(FakeEInvoiceProvider::new());
    let (seller, market) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let mut builder = TestApp::builder(test)
        .user("clerk", 1, &PERMISSIONS)
        .contribute::<dyn EInvoiceProvider>(provider.clone());
    builder = extra(builder, seller);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let write = app.database().begin_write().await.unwrap();
    // Module `organizations` có thể đã tạo nút gốc.
    let _ = OrgTree::insert_root(&autoxide_kernel::db::executor_for_tests(&write), DEFAULT_TENANT)
        .await;
    let root = root_of(DEFAULT_TENANT);
    OrgTree::insert(
        &autoxide_kernel::db::executor_for_tests(&write),
        DEFAULT_TENANT,
        seller,
        root,
        8,
    )
    .await
    .unwrap();
    OrgTree::insert(
        &autoxide_kernel::db::executor_for_tests(&write),
        DEFAULT_TENANT,
        market,
        root,
        8,
    )
    .await
    .unwrap();
    write.commit().await.unwrap();
    let pack: Value =
        serde_json::from_str(include_str!("../../../../modules/tax/packs/vn.json")).unwrap();
    let answer = app
        .post("/api/v1/tax/packs")
        .token("clerk")
        .json(json!({"pack": pack}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    Setup { app, provider, seller, market }
}

pub(super) async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/invoices{uri}")).token("clerk");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

fn year() -> i32 {
    i32::from(Timestamp::now().date_utc().year())
}

pub(super) async fn series(
    app: &TestApp,
    kind: &str,
    symbol: &str,
    provider: Option<&str>,
) -> String {
    let (status, created) = call(
        app,
        "POST",
        "/series",
        Some(
            json!({"kind": kind, "symbol": symbol, "year": year(), "einvoice_provider": provider}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

fn invoices(app: &TestApp) -> Arc<dyn Invoices> {
    app.api::<dyn Invoices>().unwrap()
}

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

fn sale(reference: &str, price: i64) -> NewDocument {
    let line = NewDocumentLine::new("Service fee", rust_decimal::Decimal::ONE, vnd(price))
        .service()
        .tax_category("vat.standard");
    NewDocument::new(
        root_of(DEFAULT_TENANT),
        "vat_invoice",
        Currency::VND,
        Buyer::business("Buyer Co", "0101234567"),
        vec![line],
        "demo",
        reference,
    )
}

async fn draft(app: &TestApp, reference: &str, price: i64) -> Document {
    let tenant = app.default_tenant();
    invoices(app)
        .create_document(&tenant, Actor::system(), sale(reference, price))
        .await
        .unwrap()
        .into_inner()
}

async fn balance(app: &TestApp, tenant: &TenantContext, purpose: &str) -> i64 {
    let ledger = app.api::<dyn Ledger>().unwrap();
    let key = AccountKey::new(root_of(DEFAULT_TENANT), purpose, Currency::VND);
    ledger.balance(tenant, key, None).await.unwrap().minor()
}

/// Chạy hết job đang chờ (gửi hoá đơn điện tử…).
async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    for _ in 0..5 {
        if worker.run_once().await.unwrap() == 0 {
            break;
        }
    }
}

#[tokio::test]
async fn phat_hanh_dong_thoi_khong_nhay_so() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let mut ids = Vec::new();
        for index in 0..20 {
            ids.push(draft(&app, &format!("D-{index}"), 100_000).await.id);
        }
        let tenant = app.default_tenant();
        let tasks: Vec<_> = ids
            .iter()
            .map(|id| {
                let (service, tenant, id) = (invoices(&app), tenant.clone(), *id);
                tokio::spawn(async move { service.issue(&tenant, Actor::system(), id).await })
            })
            .collect();
        let mut numbers = Vec::new();
        for task in tasks {
            numbers.push(task.await.unwrap().unwrap().number.unwrap());
        }
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=20).collect::<Vec<i64>>());
        // Phát hành lại: cùng số, không ghi sổ thêm.
        let again = invoices(&app).issue(&tenant, Actor::system(), ids[0]).await.unwrap();
        let first = invoices(&app).document(&tenant, ids[0]).await.unwrap().unwrap();
        assert_eq!(again.number, first.number);
        // 20 hoá đơn 100.000 đ + GTGT 10% (hoặc 8% theo ngày): phải thu = tổng các hoá đơn.
        let total: i64 = 20 * first.total.minor();
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, total);
        assert_eq!(balance(&app, &tenant, "revenue.sales").await, 20 * 100_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_khong_so_xoa_duoc_da_phat_hanh_thi_khong() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": "R-1",
            "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
            "lines": [{"description": "Consulting", "kind": "service", "quantity": "2",
                       "unit_price": {"amount": "500000", "currency": "VND"}, "tax_category": "vat.standard"}]});
        let (status, created) = call(&app, "POST", "/documents", Some(body.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["number"], Value::Null);
        assert_eq!(created["data"]["subtotal"]["amount"], "1000000");
        let (status, again) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["data"]["id"], created["data"]["id"]);
        let id = created["data"]["id"].as_str().unwrap();
        let (status, _) = call(&app, "DELETE", &format!("/documents/{id}"), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        // Đã phát hành: giữ ít nhất 10 năm.
        let issued = draft(&app, "R-2", 100_000).await;
        let (status, done) = call(&app, "POST", &format!("/documents/{}/issue", issued.id), None).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["data"]["number"], 1);
        let until = done["data"]["retention_until"].as_str().unwrap();
        assert_eq!(until, format!("{}-12-31", year() + 10));
        let (status, kept) = call(&app, "DELETE", &format!("/documents/{}", issued.id), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{kept}");
        assert_eq!(kept["code"], "invoices.retention_hold");
        let (status, _) = call(&app, "PATCH", &format!("/documents/{}", issued.id), Some(json!({"lines": []}))).await;
        assert_eq!(status, StatusCode::CONFLICT);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bi_tu_choi_gui_lai_cung_so_roi_duoc_chap_nhan() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", Some("fake")).await;
        let found = draft(&app, "R-1", 200_000).await;
        provider.reject_next("buyer tax code does not exist");
        let (status, issued) =
            call(&app, "POST", &format!("/documents/{}/issue", found.id), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        drain(&app).await;
        let (_, rejected) = call(&app, "GET", &format!("/documents/{}", found.id), None).await;
        assert_eq!(rejected["data"]["status"], "rejected", "{rejected}");
        assert_eq!(rejected["data"]["rejection_reason"], "buyer tax code does not exist");
        // Chỉ sửa được người mua.
        let (status, _) = call(
            &app,
            "PATCH",
            &format!("/documents/{}", found.id),
            Some(json!({"issue_date": null})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let fixed =
            json!({"buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0109999999"}});
        let (status, _) =
            call(&app, "PATCH", &format!("/documents/{}", found.id), Some(fixed)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, again) =
            call(&app, "POST", &format!("/documents/{}/issue", found.id), None).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        drain(&app).await;
        let (_, accepted) = call(&app, "GET", &format!("/documents/{}", found.id), None).await;
        assert_eq!(accepted["data"]["status"], "accepted", "{accepted}");
        assert_eq!(accepted["data"]["number"], 1);
        assert!(accepted["data"]["authority_code"].as_str().is_some());
        let sent = provider.issued.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|invoice| invoice.number == Some(1)));
        assert_eq!(sent[1].buyer.tax_code.as_deref(), Some("0109999999"));
        let answer = app
            .get(&format!("/api/v1/invoices/documents/{}/einvoice?format=xml", found.id))
            .token("clerk")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.header("content-type"), "application/xml");
        assert_eq!(answer.header("cache-control"), "no-store");
        let disposition = answer.header("content-disposition");
        assert!(disposition.starts_with("attachment;"), "{disposition}");
        assert!(disposition.contains(&format!("einvoice-{}.xml", found.id)), "{disposition}");
        assert!(answer.text().starts_with("<invoice"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lap_thay_can_uy_nhiem_va_hoa_don_may_tinh_tien() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, seller, market } = setup(test).await;
        let tenant = app.default_tenant();
        // Sàn lập hoá đơn máy tính tiền thay người bán.
        let (status, _) = call(
            &app,
            "POST",
            "/series",
            Some(json!({"org_id": market.as_uuid(), "kind": "cash_register_invoice", "symbol": "1C26MTT",
                        "year": year(), "einvoice_provider": "fake"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let line = NewDocumentLine::new("Coffee", rust_decimal::Decimal::from(2), vnd(30_000)).tax_category("vat.standard");
        let draft = NewDocument::new(market, "cash_register_invoice", Currency::VND, Buyer::consumer(None), vec![line], "demo", "POS-1")
            .on_behalf_of(seller)
            .prices_include_tax();
        let created = invoices(&app).create_document(&tenant, Actor::system(), draft).await.unwrap().into_inner();
        assert_eq!(created.total.minor(), 60_000);
        let refused = invoices(&app).issue(&tenant, Actor::system(), created.id).await.unwrap_err();
        assert_eq!(refused.code(), "invoices.mandate_missing");
        let (status, mandate) = call(
            &app,
            "POST",
            "/mandates",
            Some(json!({"principal_org_id": seller.as_uuid(), "agent_org_id": market.as_uuid(),
                        "kinds": ["cash_register_invoice"], "valid_from": "2020-01-01"})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mandate}");
        let issued = invoices(&app).issue(&tenant, Actor::system(), created.id).await.unwrap();
        assert_eq!(issued.number, Some(1));
        drain(&app).await;
        let sent = provider.issued.lock().unwrap().clone();
        assert_eq!(sent[0].kind, autoxide_kernel::unstable::einvoice::EInvoiceKind::CashRegister);
        assert!(sent[0].on_behalf_of.is_some());
        // Doanh thu vào sổ của người bán, không phải sổ của sàn.
        let ledger = app.api::<dyn Ledger>().unwrap();
        let in_seller = ledger.balance(&tenant, AccountKey::new(seller, "receivable.customer", Currency::VND), None).await.unwrap();
        assert_eq!(in_seller.minor(), 60_000);
        let in_market = ledger.balance(&tenant, AccountKey::new(market, "receivable.customer", Currency::VND), None).await.unwrap();
        assert_eq!(in_market.minor(), 0);
        // Thu hồi uỷ nhiệm thì không lập thay được nữa.
        let id = mandate["data"]["id"].as_str().unwrap();
        let (status, _) = call(&app, "POST", &format!("/mandates/{id}/revoke"), None).await;
        assert_eq!(status, StatusCode::OK);
        let line = NewDocumentLine::new("Tea", rust_decimal::Decimal::ONE, vnd(20_000)).tax_category("vat.standard");
        let next = NewDocument::new(market, "cash_register_invoice", Currency::VND, Buyer::consumer(None), vec![line], "demo", "POS-2")
            .on_behalf_of(seller);
        let next = invoices(&app).create_document(&tenant, Actor::system(), next).await.unwrap().into_inner();
        let refused = invoices(&app).issue(&tenant, Actor::system(), next.id).await.unwrap_err();
        assert_eq!(refused.code(), "invoices.mandate_missing");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn huy_dao_so_thay_the_va_dieu_chinh() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", Some("fake")).await;
        let tenant = app.default_tenant();
        let first = draft(&app, "R-1", 100_000).await;
        let issued = invoices(&app).issue(&tenant, Actor::system(), first.id).await.unwrap();
        drain(&app).await;
        let total = issued.total.minor();
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, total);
        // Thay thế: hoá đơn gốc `replaced`, bút toán gốc bị đảo, bút toán mới theo số mới.
        let (status, replacement) = call(
            &app,
            "POST",
            &format!("/documents/{}/replace", first.id),
            Some(json!({"reference": "REPL-1", "lines": [{"description": "Service fee", "kind": "service",
                "unit_price": {"amount": "150000", "currency": "VND"}, "tax_category": "vat.standard"}]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{replacement}");
        let replacement_id = replacement["data"]["id"].as_str().unwrap().parse().unwrap();
        let replaced = invoices(&app).issue(&tenant, Actor::system(), replacement_id).await.unwrap();
        assert_eq!(replaced.number, Some(2));
        let original = invoices(&app).document(&tenant, first.id).await.unwrap().unwrap();
        assert_eq!(original.status, "replaced");
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, replaced.total.minor());
        drain(&app).await;
        assert_eq!(provider.issued.lock().unwrap().last().unwrap().related.as_ref().unwrap().number, 1);
        // Điều chỉnh giảm 50.000 đ trước thuế.
        let (status, adjustment) = call(
            &app,
            "POST",
            &format!("/documents/{replacement_id}/adjust"),
            Some(json!({"reference": "ADJ-1", "direction": "decrease", "lines": [{"description": "Discount",
                "kind": "service", "unit_price": {"amount": "50000", "currency": "VND"}, "tax_category": "vat.standard"}]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{adjustment}");
        let adjustment_id = adjustment["data"]["id"].as_str().unwrap().parse().unwrap();
        let adjusted = invoices(&app).issue(&tenant, Actor::system(), adjustment_id).await.unwrap();
        drain(&app).await;
        assert_eq!(
            balance(&app, &tenant, "receivable.customer").await,
            replaced.total.minor() - adjusted.total.minor()
        );
        // Huỷ hoá đơn điều chỉnh: đảo bút toán của nó.
        let (status, cancelled) = call(
            &app,
            "POST",
            &format!("/documents/{adjustment_id}/cancel"),
            Some(json!({"reason": "Wrong amount"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, replaced.total.minor());
        assert_eq!(provider.cancelled.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_mcp_lap_nhap_va_phat_hanh() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "sales_invoice", "2C26TBB", None).await;
        let client = app.mcp("clerk").await.unwrap();
        let answer = client
            .call_tool(tool(
                "invoices.create_draft",
                json!({"kind": "sales_invoice", "currency": "VND", "reference": "M-1",
                       "lines": [{"description": "Book", "unit_price": "120000", "tax_category": "vat.reduced_5"}]}),
            ))
            .await
            .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let created = answer.structured_content.clone().unwrap_or_else(|| panic!("{answer:?}"));
        let id = created["data"]["id"].as_str().unwrap_or_else(|| panic!("{created}"));
        let answer = client.call_tool(tool("invoices.issue", json!({"document_id": id}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content.unwrap()["data"]["number"], 1);
        let answer = client.call_tool(tool("invoices.documents", json!({"status": "issued"}))).await.unwrap();
        let text = serde_json::to_string(&answer.structured_content).unwrap();
        assert!(text.contains(id), "{text}");
    })
    .await
    .unwrap();
}

/// Kind sai, tiền tệ sai và giá sai cùng lúc: một câu trả lời nêu cả ba (luật gom lỗi một lượt).
#[tokio::test]
async fn tool_mcp_lap_nhap_gom_het_loi_dau_vao() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let client = app.mcp("clerk").await.unwrap();
        let answer = client
            .call_tool(tool(
                "invoices.create_draft",
                json!({"kind": "nope", "currency": "XXL", "reference": "M-2",
                       "lines": [{"description": "Book", "unit_price": "12,5"}]}),
            ))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        let text = answer.content[0]["text"].as_str().unwrap().to_owned();
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        let fields: Vec<&str> = body["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["kind", "currency", "lines[0].unit_price"], "{body}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoi_lai_nha_cung_cap_hoa_don_ngay() {
    use sea_orm::ConnectionTrait as _;
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", Some("fake")).await;
        let found = draft(&app, "R-1", 200_000).await;
        let refresh = format!("/documents/{}/refresh", found.id);
        // Nháp: không có gì để hỏi, trả nguyên.
        let (status, same) = call(&app, "POST", &refresh, None).await;
        assert_eq!(status, StatusCode::OK, "{same}");
        assert_eq!(same["data"]["status"], "draft");

        let (status, _) = call(&app, "POST", &format!("/documents/{}/issue", found.id), None).await;
        assert_eq!(status, StatusCode::OK);
        drain(&app).await;
        // Giả như lần hỏi định kỳ chưa tới: chứng từ còn chờ cơ quan thuế.
        let write = app.database().write();
        let backend = write.get_database_backend();
        write
            .execute_raw(autoxide_kernel::database::statement(
                backend,
                "UPDATE invoices_documents SET status = 'submitting', authority_code = NULL \
                 WHERE id = $1",
                [found.id.into()],
            ))
            .await
            .unwrap();

        provider.fail_next(1);
        let (status, problem) = call(&app, "POST", &refresh, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{problem}");
        assert_eq!(problem["code"], "einvoice.provider_unavailable");
        let (status, accepted) = call(&app, "POST", &refresh, None).await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        assert_eq!(accepted["data"]["status"], "accepted");
        assert!(accepted["data"]["authority_code"].as_str().is_some());

        let missing = format!("/documents/{}/refresh", Uuid::now_v7());
        let (status, _) = call(&app, "POST", &missing, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tong_hop_gtgt_dau_ra_theo_ky() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let tenant = app.default_tenant();
        series(&app, "vat_invoice", "1C26TAA", Some("fake")).await;
        let kept = draft(&app, "V-1", 200_000).await;
        let kept = invoices(&app).issue(&tenant, Actor::system(), kept.id).await.unwrap();
        let dropped = draft(&app, "V-2", 100_000).await;
        invoices(&app).issue(&tenant, Actor::system(), dropped.id).await.unwrap();
        drain(&app).await;
        let (status, _) = call(
            &app,
            "POST",
            &format!("/documents/{}/cancel", dropped.id),
            Some(json!({"reason": "Wrong buyer"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Điều chỉnh giảm 50.000 đ trước thuế cho chứng từ còn lại.
        let (status, adjustment) = call(
            &app,
            "POST",
            &format!("/documents/{}/adjust", kept.id),
            Some(json!({"reference": "ADJ-V", "direction": "decrease", "lines": [{"description": "Discount",
                "kind": "service", "unit_price": {"amount": "50000", "currency": "VND"}, "tax_category": "vat.standard"}]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{adjustment}");
        let adjustment_id = adjustment["data"]["id"].as_str().unwrap().parse().unwrap();
        let adjusted = invoices(&app).issue(&tenant, Actor::system(), adjustment_id).await.unwrap();
        drain(&app).await;

        let today = Timestamp::now().date_utc();
        let uri = format!("/vat-summary?from={}&to={today}", today.first_of_month());
        let (status, summary) = call(&app, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        let rows = summary["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{summary}");
        let row = &rows[0];
        assert_eq!(row["kind"], "vat_invoice");
        assert_eq!(row["rate_percent"], "10");
        let net = kept.subtotal.minor() - adjusted.subtotal.minor();
        let tax = kept.tax.minor() - adjusted.tax.minor();
        assert_eq!(row["net"], json!({"amount": net.to_string(), "currency": "VND"}));
        assert_eq!(row["tax"], json!({"amount": tax.to_string(), "currency": "VND"}));
        assert_eq!(row["documents"], 2);

        let (status, problem) =
            call(&app, "GET", "/vat-summary?from=2026-01-01&to=2025-01-01", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let (status, _) = call(&app, "GET", "/vat-summary", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_lap_tu_ghi_so_thi_phat_hanh_khong_ghi_lan_hai_va_dieu_chinh_qua_trait() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let tenant = app.default_tenant();
        // `orders` đã ghi doanh thu khi giao: hoá đơn của nó mang `booked_by_source`.
        let draft = sale("ORD-1", 200_000).booked_by_source();
        let created = invoices(&app)
            .create_document(&tenant, Actor::system(), draft)
            .await
            .unwrap()
            .into_inner();
        let issued = invoices(&app).issue(&tenant, Actor::system(), created.id).await.unwrap();
        assert_eq!(issued.status, "issued");
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, 0);
        assert_eq!(balance(&app, &tenant, "revenue.sales").await, 0);
        // Hoá đơn điều chỉnh qua `dyn Invoices::adjust` (trả hàng): kế thừa cờ, không ghi sổ.
        let line = NewDocumentLine::new("Service fee", rust_decimal::Decimal::ONE, vnd(50_000))
            .service()
            .tax_category("vat.standard");
        let adjustment = invoices(&app)
            .adjust(
                &tenant,
                Actor::system(),
                created.id,
                "decrease",
                vec![line.clone()],
                "ORD-1-R1".to_owned(),
            )
            .await
            .unwrap();
        assert!(matches!(adjustment, autoxide_kernel::reference::Submitted::Created(_)));
        let adjustment = adjustment.into_inner();
        assert_eq!(adjustment.relation.as_deref(), Some("adjustment"));
        assert_eq!(adjustment.direction, "decrease");
        // Gọi lại cùng mã: chứng từ cũ.
        let again = invoices(&app)
            .adjust(
                &tenant,
                Actor::system(),
                created.id,
                "decrease",
                vec![line],
                "ORD-1-R1".to_owned(),
            )
            .await
            .unwrap();
        assert_eq!(again.into_inner().id, adjustment.id);
        invoices(&app).issue(&tenant, Actor::system(), adjustment.id).await.unwrap();
        let original = invoices(&app).document(&tenant, created.id).await.unwrap().unwrap();
        assert_eq!(original.status, "adjusted");
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_nhap_thay_the_cung_mot_hoa_don_chi_phat_hanh_mot() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", Some("fake")).await;
        let tenant = app.default_tenant();
        let first = draft(&app, "R-1", 100_000).await;
        invoices(&app).issue(&tenant, Actor::system(), first.id).await.unwrap();
        drain(&app).await;
        let mut drafts = Vec::new();
        for reference in ["REPL-1", "REPL-2", "REPL-3"] {
            let (status, replacement) = call(
                &app,
                "POST",
                &format!("/documents/{}/replace", first.id),
                Some(json!({"reference": reference, "lines": [{"description": "Service fee", "kind": "service",
                    "unit_price": {"amount": "150000", "currency": "VND"}, "tax_category": "vat.standard"}]})),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{replacement}");
            drafts.push(replacement["data"]["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap());
        }
        // Hai nháp thay thế phát hành cùng lúc: chỉ một được (Postgres từng cho cả hai, doanh thu
        // ghi hai lần).
        let service = invoices(&app);
        let (one, two) = tokio::join!(
            service.issue(&tenant, Actor::system(), drafts[0]),
            service.issue(&tenant, Actor::system(), drafts[1]),
        );
        let (issued, refused) = match (one, two) {
            (Ok(issued), Err(error)) | (Err(error), Ok(issued)) => (issued, error),
            (one, two) => panic!("exactly one replacement must issue: {one:?} / {two:?}"),
        };
        assert_eq!(refused.code(), "invoices.not_correctable");
        // Nháp thứ ba, phát hành sau: cũng bị từ chối.
        let refused = service.issue(&tenant, Actor::system(), drafts[2]).await.unwrap_err();
        assert_eq!(refused.code(), "invoices.not_correctable");
        drain(&app).await;
        // Bút toán gốc đảo một lần, chỉ bút toán của một hoá đơn thay thế còn lại.
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, issued.total.minor());
        let current = service.document(&tenant, first.id).await.unwrap().unwrap();
        assert_eq!(current.status, "replaced");
    })
    .await
    .unwrap();
}

/// Ngày lập theo giờ Việt Nam khi người bán thuộc vùng thuế `VN`, không theo UTC (LG-2): hoá đơn lập lúc
/// 00:30 giờ Việt Nam mang ngày hôm đó, không mang ngày hôm trước.
#[tokio::test]
async fn ngay_lap_theo_gio_viet_nam() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let answer = app
            .request(Method::PUT, &format!("/api/v1/tax/profiles/{root}"))
            .token("clerk")
            .json(profile)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let before = Timestamp::now().date_in(&vietnam);
        let body = json!({"kind": "vat_invoice", "symbol": "1C26TAA", "year": before.year()});
        let (status, created) = call(&app, "POST", "/series", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let found = draft(&app, "VN-1", 100_000).await;
        let tenant = app.default_tenant();
        let issued = invoices(&app).issue(&tenant, Actor::system(), found.id).await.unwrap();
        // Hai lần đọc giờ có thể vắt qua nửa đêm giờ Việt Nam: nhận một trong hai ngày.
        let after = Timestamp::now().date_in(&vietnam);
        let day = issued.issue_date.unwrap();
        assert!(day == before || day == after, "{day} not in [{before}, {after}]");
    })
    .await
    .unwrap();
}

/// Nháp tính thuế theo ngày khác ngày lập (vd tạo 31/12/2026, lập 02/01/2027): lúc lập tính lại theo ngày
/// lập, không giữ thuế suất của ngày tạo nháp (kiểm độc lập #560, điểm 1).
#[tokio::test]
async fn nhap_tinh_lai_thue_theo_ngay_lap() {
    use sea_orm::ConnectionTrait as _;
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let answer = app
            .request(Method::PUT, &format!("/api/v1/tax/profiles/{root}"))
            .token("clerk")
            .json(profile)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let year = Timestamp::now().date_in(&vietnam).year();
        let body = json!({"kind": "vat_invoice", "symbol": "1C26TAA", "year": year});
        let (status, created) = call(&app, "POST", "/series", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let line = NewDocumentLine::new("Service fee", rust_decimal::Decimal::ONE, vnd(100_000))
            .service()
            .tax_category("vat.standard");
        let draft = NewDocument::new(
            root_of(DEFAULT_TENANT),
            "vat_invoice",
            Currency::VND,
            Buyer::business("Buyer Co", "0101234567"),
            vec![line],
            "demo",
            "T-1",
        );
        let tenant = app.default_tenant();
        let found = invoices(&app)
            .create_document(&tenant, Actor::system(), draft)
            .await
            .unwrap()
            .into_inner();
        assert_eq!(found.tax.minor(), 10_000);
        // Giả như nháp được tính vào một ngày khác, với thuế khác (8%).
        let write = app.database().write();
        let backend = write.get_database_backend();
        write
            .execute_raw(autoxide_kernel::database::statement(
                backend,
                "UPDATE invoices_documents SET tax_minor = $1, total_minor = $2, tax_snapshot = $3 WHERE id = $4",
                [8000_i64.into(), 108_000_i64.into(), r#"{"tax_point": "2026-01-01"}"#.into(), found.id.into()],
            ))
            .await
            .unwrap();
        let issued = invoices(&app).issue(&tenant, Actor::system(), found.id).await.unwrap();
        assert_eq!((issued.tax.minor(), issued.total.minor()), (10_000, 110_000));
        assert_eq!(issued.lines.iter().map(|line| line.tax.minor()).sum::<i64>(), 10_000);

        // Sửa dòng cùng lúc với lập (kiểm độc lập #560, điểm A): PATCH ghi lại ĐÚNG ảnh chụp thuế cũ (cùng ngày
        // thuế D) nên so ảnh chụp không thấy; so `updated_at` thì thấy. Kết quả hợp lệ: lập báo `draft_changed`,
        // PATCH bị từ chối `invoices.not_draft` (lập xong trước), hoặc hoá đơn mang dòng mới — không bao giờ
        // hoá đơn mang dòng cũ sau khi PATCH đã thành công.
        let day = Date::new(year, 1, 1).unwrap();
        let day = if day == Timestamp::now().date_in(&vietnam) { Date::new(year, 1, 2).unwrap() } else { day };
        let line_of = |price: i64| {
            json!({"description": "Service fee", "kind": "service", "quantity": "1",
                   "unit_price": {"amount": price.to_string(), "currency": "VND"}, "tax_category": "vat.standard"})
        };
        let (mut changed, mut refused, mut new_lines) = (0, 0, 0);
        for round in 0..8 {
            let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": format!("R-{round}"),
                "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"}, "lines": [line_of(100_000)]});
            let (status, created) = call(&app, "POST", "/documents", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id: Uuid = created["data"]["id"].as_str().unwrap().parse().unwrap();
            let path = format!("/documents/{id}");
            // a. Ảnh chụp thật S, ngày thuế D.
            let (status, patched) =
                call(&app, "PATCH", &path, Some(json!({"issue_date": day, "lines": [line_of(100_000)]}))).await;
            assert_eq!(status, StatusCode::OK, "{patched}");
            // b. Bỏ ngày lập, giữ S: lúc lập sẽ tính lại theo hôm nay.
            write
                .execute_raw(autoxide_kernel::database::statement(
                    backend,
                    "UPDATE invoices_documents SET issue_date = NULL WHERE id = $1",
                    [id.into()],
                ))
                .await
                .unwrap();
            // c. Chạy đua: PATCH ghi lại đúng S (cùng D) với dòng 200.000.
            let change = json!({"issue_date": day, "lines": [line_of(200_000)]});
            let service = invoices(&app);
            let (patched, issued) =
                tokio::join!(call(&app, "PATCH", &path, Some(change)), service.issue(&tenant, Actor::system(), id));
            match issued {
                Ok(issued) if patched.0 == StatusCode::OK => {
                    assert_eq!(issued.lines[0].unit_price.minor(), 200_000, "round {round}: {issued:?}");
                    new_lines += 1;
                }
                Ok(issued) => {
                    assert_eq!(patched.0, StatusCode::CONFLICT, "round {round}: {:?}", patched.1);
                    assert_eq!(patched.1["code"], "invoices.not_draft", "round {round}");
                    assert_eq!(issued.lines[0].unit_price.minor(), 100_000, "round {round}");
                    refused += 1;
                }
                Err(error) => {
                    assert_eq!(error.code(), "invoices.draft_changed", "round {round}");
                    assert_eq!(patched.0, StatusCode::OK, "round {round}");
                    changed += 1;
                }
            }
        }
        assert!(changed + new_lines > 0, "draft_changed {changed}, new lines {new_lines}, refused {refused}");
    })
    .await
    .unwrap();
}

/// Nháp điều chỉnh bị sửa cùng lúc với lập (kiểm độc lập #560, F3): thuế luôn theo ngày của hoá đơn gốc — lập
/// báo `invoices.draft_changed`, hoặc hoá đơn mang thuế suất của gốc; không bao giờ thuế suất của hôm nay.
#[tokio::test]
async fn nhap_dieu_chinh_sua_cung_luc_voi_lap_giu_thue_suat_goc() {
    use sea_orm::ConnectionTrait as _;
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let answer =
            app.request(Method::PUT, &format!("/api/v1/tax/profiles/{root}")).token("clerk").json(profile).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let today = Timestamp::now().date_in(&vietnam);
        // Ngày của gốc ở phía kia mốc hết giảm GTGT so với hôm nay.
        let (original_day, original_rate) = if today < Date::new(2027, 1, 1).unwrap() {
            (Date::new(2027, 1, 5).unwrap(), "10")
        } else {
            (Date::new(2025, 8, 1).unwrap(), "8")
        };
        let body = json!({"kind": "vat_invoice", "symbol": "1C26TAA", "year": today.year()});
        let (status, created) = call(&app, "POST", "/series", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let line = |price: i64| {
            json!({"description": "Goods", "kind": "goods", "quantity": "1",
                   "unit_price": {"amount": price.to_string(), "currency": "VND"}, "tax_category": "vat.standard_reducible"})
        };
        let tenant = app.default_tenant();
        let write = app.database().write();
        let backend = write.get_database_backend();
        for round in 0..6 {
            let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": format!("O-{round}"),
                "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"}, "lines": [line(100_000)]});
            let (status, created) = call(&app, "POST", "/documents", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            let (status, issued) = call(&app, "POST", &format!("/documents/{id}/issue"), None).await;
            assert_eq!(status, StatusCode::OK, "{issued}");
            write
                .execute_raw(autoxide_kernel::database::statement(
                    backend,
                    "UPDATE invoices_documents SET issue_date = $1 WHERE id = $2",
                    [original_day.into(), id.parse::<Uuid>().unwrap().into()],
                ))
                .await
                .unwrap();
            let adjust = json!({"direction": "decrease", "reference": format!("A-{round}"), "lines": [line(50_000)]});
            let (status, adjusted) = call(&app, "POST", &format!("/documents/{id}/adjust"), Some(adjust)).await;
            assert_eq!(status, StatusCode::CREATED, "{adjusted}");
            let draft: Uuid = adjusted["data"]["id"].as_str().unwrap().parse().unwrap();
            let path = format!("/documents/{draft}");
            let service = invoices(&app);
            let (patched, issued) = tokio::join!(
                call(&app, "PATCH", &path, Some(json!({"lines": [line(60_000)]}))),
                service.issue(&tenant, Actor::system(), draft)
            );
            // PATCH thắng (200) hay thua vì nháp đã lập (409 `invoices.not_draft`) — không kết quả nào khác.
            assert!(
                patched.0 == StatusCode::OK
                    || (patched.0 == StatusCode::CONFLICT && patched.1["code"] == "invoices.not_draft"),
                "round {round}: {:?} {}",
                patched.0,
                patched.1
            );
            match issued {
                Ok(issued) => {
                    assert_eq!(issued.lines[0].rate_percent.as_deref(), Some(original_rate), "round {round}: {issued:?}");
                    if patched.0 == StatusCode::OK {
                        assert_eq!(issued.lines[0].unit_price.minor(), 60_000, "round {round}");
                    }
                }
                Err(error) => assert_eq!(error.code(), "invoices.draft_changed", "round {round}"),
            }
        }
    })
    .await
    .unwrap();
}

/// Người bán vùng thuế `VN`: hoá đơn điện tử đã gửi cơ quan thuế không huỷ được (NĐ 70/2025, LG-9) — lỗi
/// nêu căn cứ, hướng sang điều chỉnh / thay thế, không gọi nhà cung cấp; hoá đơn bị cơ quan thuế từ chối
/// thì huỷ được mà không báo nhà cung cấp.
#[tokio::test]
async fn hoa_don_dien_tu_da_gui_khong_huy_duoc_o_viet_nam() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let answer = app
            .request(Method::PUT, &format!("/api/v1/tax/profiles/{root}"))
            .token("clerk")
            .json(profile)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let year = Timestamp::now().date_in(&vietnam).year();
        let body = json!({"kind": "vat_invoice", "symbol": "1C26TAA", "year": year, "einvoice_provider": "fake"});
        let (status, created) = call(&app, "POST", "/series", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let reason = json!({"reason": "Wrong amount"});

        let sent = draft(&app, "C-1", 100_000).await;
        let (status, _) = call(&app, "POST", &format!("/documents/{}/issue", sent.id), None).await;
        assert_eq!(status, StatusCode::OK);
        drain(&app).await;
        let (status, refused) =
            call(&app, "POST", &format!("/documents/{}/cancel", sent.id), Some(reason.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["code"], "invoices.einvoice_not_cancellable");
        assert!(refused["detail"].as_str().unwrap().contains("70/2025"), "{refused}");
        assert!(provider.cancelled.lock().unwrap().is_empty());
        // Điều chỉnh giảm vẫn làm được.
        let decrease = json!({"direction": "decrease", "reference": "ADJ-1", "lines": [{"description": "Service fee", "kind": "service",
            "quantity": "1", "unit_price": {"amount": "100000", "currency": "VND"}, "tax_category": "vat.standard"}]});
        let (status, adjusted) =
            call(&app, "POST", &format!("/documents/{}/adjust", sent.id), Some(decrease)).await;
        assert_eq!(status, StatusCode::CREATED, "{adjusted}");

        let bounced = draft(&app, "C-2", 100_000).await;
        provider.reject_next("buyer tax code does not exist");
        let (status, _) = call(&app, "POST", &format!("/documents/{}/issue", bounced.id), None).await;
        assert_eq!(status, StatusCode::OK);
        drain(&app).await;
        let (status, cancelled) =
            call(&app, "POST", &format!("/documents/{}/cancel", bounced.id), Some(reason)).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        assert!(provider.cancelled.lock().unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Điều chỉnh tính thuế theo ngày của hoá đơn gốc, kể cả khi sửa nháp điều chỉnh (kiểm độc lập #575, B và C):
/// hoá đơn gốc đặt ở phía kia mốc hết giảm GTGT (01/01/2027) so với hôm nay — điều chỉnh theo thuế suất của gốc.
#[tokio::test]
async fn dieu_chinh_theo_thue_suat_cua_hoa_don_goc() {
    use sea_orm::ConnectionTrait as _;
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let root = root_of(DEFAULT_TENANT).as_uuid();
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let answer = app
            .request(Method::PUT, &format!("/api/v1/tax/profiles/{root}"))
            .token("clerk")
            .json(profile)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let today = Timestamp::now().date_in(&vietnam);
        // Ngày của hoá đơn gốc ở phía kia mốc hết giảm thuế so với hôm nay: thuế suất của nó khác hôm nay.
        let (original_day, today_rate, original_rate) = if today < Date::new(2027, 1, 1).unwrap() {
            (Date::new(2027, 1, 5).unwrap(), "8", "10")
        } else {
            (Date::new(2025, 8, 1).unwrap(), "10", "8")
        };
        let symbol = format!("1C{:02}TAA", today.year() % 100);
        let body = json!({"kind": "vat_invoice", "symbol": symbol, "year": today.year()});
        let (status, created) = call(&app, "POST", "/series", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let line = |price: i64| {
            json!({"description": "Goods", "kind": "goods", "quantity": "1",
                   "unit_price": {"amount": price.to_string(), "currency": "VND"}, "tax_category": "vat.standard_reducible"})
        };
        let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": "G-1",
            "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"}, "lines": [line(100_000)]});
        let (status, created) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, issued) = call(&app, "POST", &format!("/documents/{id}/issue"), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["data"]["lines"][0]["rate_percent"], today_rate);
        let write = app.database().write();
        write
            .execute_raw(autoxide_kernel::database::statement(
                write.get_database_backend(),
                "UPDATE invoices_documents SET issue_date = $1 WHERE id = $2",
                [original_day.into(), id.parse::<Uuid>().unwrap().into()],
            ))
            .await
            .unwrap();
        let adjust = json!({"direction": "decrease", "reference": "ADJ-G-1", "lines": [line(50_000)]});
        let (status, adjusted) = call(&app, "POST", &format!("/documents/{id}/adjust"), Some(adjust)).await;
        assert_eq!(status, StatusCode::CREATED, "{adjusted}");
        assert_eq!(adjusted["data"]["lines"][0]["rate_percent"], original_rate, "{adjusted}");
        // Sửa nháp điều chỉnh: vẫn theo ngày của hoá đơn gốc.
        let path = format!("/documents/{}", adjusted["data"]["id"].as_str().unwrap());
        let (status, edited) = call(&app, "PATCH", &path, Some(json!({"lines": [line(60_000)]}))).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["data"]["lines"][0]["rate_percent"], original_rate, "{edited}");
        let tax = if original_rate == "10" { "6000" } else { "4800" };
        assert_eq!(edited["data"]["tax"]["amount"], tax);
        // Gốc khác năm (dãy số của gốc mang năm của gốc): phát hành tự chọn dãy của năm lập.
        let (status, issued) = call(&app, "POST", &format!("{path}/issue"), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["data"]["symbol"], symbol.as_str());
        // Gọi lại cùng điều chỉnh sau khi gốc đã `adjusted`: trả lại đúng điều chỉnh đó, không lỗi.
        let again = json!({"direction": "decrease", "reference": "ADJ-G-1", "lines": [line(50_000)]});
        let (status, replayed) = call(&app, "POST", &format!("/documents/{id}/adjust"), Some(again)).await;
        assert!(status.is_success(), "{status} {replayed}");
        assert_eq!(replayed["data"]["id"], adjusted["data"]["id"]);
    })
    .await
    .unwrap();
}

/// Hoá đơn gốc năm trước (dãy số năm trước), điều chỉnh lập năm nay: phát hành tự chọn dãy của năm nay, không lỗi
/// lệch năm (kiểm độc lập #575 — vd huỷ sau 01/01 một kỳ đã xuất hoá đơn tháng 12).
#[tokio::test]
async fn dieu_chinh_nam_sau_tu_chon_day_so_dung_nam() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let vietnam = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let today = Timestamp::now().date_in(&vietnam);
        let last = today.year() - 1;
        let old = json!({"kind": "vat_invoice", "symbol": format!("1C{:02}TAA", last % 100), "year": last});
        let (status, old_series) = call(&app, "POST", "/series", Some(old)).await;
        assert_eq!(status, StatusCode::CREATED, "{old_series}");
        let new_symbol = format!("1C{:02}TAA", today.year() % 100);
        let line = json!({"description": "Service", "kind": "service", "quantity": "1",
            "unit_price": {"amount": "100000", "currency": "VND"}, "tax_category": "vat.standard"});
        let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": "Y-1", "issue_date": format!("{last}-12-20"),
            "series_id": old_series["data"]["id"], "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
            "lines": [line.clone()]});
        let (status, created) = call(&app, "POST", "/documents", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let (status, issued) = call(&app, "POST", &format!("/documents/{id}/issue"), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        let adjust = json!({"direction": "decrease", "reference": "Y-1-ADJ", "lines": [line]});
        let (status, adjusted) = call(&app, "POST", &format!("/documents/{id}/adjust"), Some(adjust)).await;
        assert_eq!(status, StatusCode::CREATED, "{adjusted}");
        let draft = adjusted["data"]["id"].as_str().unwrap();
        // Chưa có dãy của năm lập: lỗi nêu năm thiếu dãy.
        let (status, refused) = call(&app, "POST", &format!("/documents/{draft}/issue"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["code"], "invoices.no_active_series");
        assert!(refused["detail"].as_str().unwrap().contains(&today.year().to_string()), "{refused}");
        let new = json!({"kind": "vat_invoice", "symbol": new_symbol, "year": today.year()});
        let (status, _) = call(&app, "POST", "/series", Some(new)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, issued) = call(&app, "POST", &format!("/documents/{draft}/issue"), None).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["data"]["symbol"], new_symbol.as_str(), "{issued}");
    })
    .await
    .unwrap();
}

/// Huỷ ghi `cancelled` rồi đảo bút toán SAU commit; đảo hỏng (lỗi tạm của sổ cái) thì gọi huỷ lại phải đảo
/// (kiểm độc lập #575, M1) — đúng một bút toán đảo dù gọi bao nhiêu lần.
#[tokio::test]
async fn huy_lai_sau_khi_dao_but_toan_hong_van_dao_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(autoxide_ledger::api::testing::FakeLedger::new());
        let mut builder =
            TestApp::builder(test).user("clerk", 1, &PERMISSIONS).module(ledger.module());
        for module in crate::modules::all() {
            if module.manifest().name() != "ledger" {
                builder = builder.boxed_module(module);
            }
        }
        let app = builder.build().await.unwrap();
        let pack: Value =
            serde_json::from_str(include_str!("../../../../modules/tax/packs/vn.json")).unwrap();
        let answer = app
            .post("/api/v1/tax/packs")
            .token("clerk")
            .json(json!({"pack": pack}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let tenant = app.default_tenant();
        let first = draft(&app, "C-1", 100_000).await;
        invoices(&app).issue(&tenant, Actor::system(), first.id).await.unwrap();
        let reference = format!("invoices:{}:cancelled", first.id);
        ledger.fail_next_posts(1);
        let failed = invoices(&app)
            .cancel(&tenant, Actor::system(), first.id, "Wrong buyer".to_owned())
            .await;
        assert!(failed.is_err(), "{failed:?}");
        let found = invoices(&app).document(&tenant, first.id).await.unwrap().unwrap();
        assert_eq!(found.status, "cancelled");
        assert!(ledger.entry_by_reference(&reference).is_none(), "chưa đảo");
        for _ in 0..2 {
            let again = invoices(&app)
                .cancel(&tenant, Actor::system(), first.id, "Wrong buyer".to_owned())
                .await
                .unwrap();
            assert_eq!(again.status, "cancelled");
        }
        let reversals = ledger.references().iter().filter(|found| **found == reference).count();
        assert_eq!(reversals, 1, "{:?}", ledger.references());
    })
    .await
    .unwrap();
}

/// Huỷ gọi đồng thời rồi gọi lại với sổ cái thật (kiểm độc lập #575, M1): mọi lần gọi trả `cancelled`, bút toán
/// phát hành bị đảo đúng một lần — đảo hai lần thì công nợ âm, bỏ sót thì công nợ còn nguyên.
#[tokio::test]
async fn huy_dong_thoi_va_goi_lai_dao_but_toan_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, "vat_invoice", "1C26TAA", None).await;
        let tenant = app.default_tenant();
        let first = draft(&app, "CC-1", 100_000).await;
        let issued = invoices(&app).issue(&tenant, Actor::system(), first.id).await.unwrap();
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, issued.total.minor());
        let tasks: Vec<_> = (0..6)
            .map(|_| {
                let (service, tenant) = (invoices(&app), tenant.clone());
                tokio::spawn(async move {
                    service
                        .cancel(&tenant, Actor::system(), first.id, "Wrong buyer".to_owned())
                        .await
                })
            })
            .collect();
        for task in tasks {
            let cancelled = task.await.unwrap().unwrap();
            assert_eq!(cancelled.status, "cancelled");
        }
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, 0);
        assert_eq!(balance(&app, &tenant, "revenue.sales").await, 0);
        // Gọi lại sau khi đã xong: không đảo thêm.
        let again = invoices(&app)
            .cancel(&tenant, Actor::system(), first.id, "Wrong buyer".to_owned())
            .await
            .unwrap();
        assert_eq!(again.status, "cancelled");
        assert_eq!(balance(&app, &tenant, "receivable.customer").await, 0);
    })
    .await
    .unwrap();
}
