//! Test phát hành và sửa sai chứng từ chạy riêng `invoices` (cả SQLite và Postgres): engine thuế giả (10%), sổ cái giả
//! (`FakeLedger`) và nhà cung cấp hoá đơn điện tử giả. Điều chỉnh giảm gửi số âm; một hoá đơn điều chỉnh được nhiều lần;
//! chưa có kết quả của cơ quan thuế thì chưa sửa sai được; hạn lưu tính từ ngày lập thật.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::decimal::{Decimal, Rounding};
use autoxide_kernel::unstable::einvoice::EInvoiceProvider;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_ledger::api::Ledger;
use autoxide_ledger::api::testing::FakeLedger;
use autoxide_tax::api::{
    InvoiceRequirements, InvoiceType, TaxEngine, TaxProfile, TaxQuote, TaxQuoteRequest,
    WithholdingQuote, WithholdingRequest,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakeEInvoiceProvider, TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::api::{Buyer, Document, Invoices, NewDocument, NewDocumentLine};

/// Engine giả: mọi dòng chịu 10%, giá chưa thuế, làm tròn từng dòng; người bán không có hồ sơ thuế. `excise.beer`: hai
/// tầng như gói `vn` — TTĐB 65% trên giá, rồi GTGT 10% trên giá đã có TTĐB.
struct Vat10;

#[autoxide_kernel::async_trait]
impl TaxEngine for Vat10 {
    async fn quote(&self, _: &TenantContext, request: TaxQuoteRequest) -> Result<TaxQuote, Error> {
        let mut lines = Vec::new();
        let (mut net_sum, mut tax_sum) = (0, 0);
        for line in &request.lines {
            let net = line.amount.minor();
            let excise = if line.category == "excise.beer" {
                vnd(net).apply_rate(Decimal::new(65, 2), Rounding::HalfUp)?.minor()
            } else {
                0
            };
            let tax = vnd(net + excise).apply_rate(Decimal::new(10, 2), Rounding::HalfUp)?.minor();
            net_sum += net;
            tax_sum += excise + tax;
            let mut taxes = Vec::new();
            if excise > 0 {
                taxes.push(json!({"tax_kind": "excise", "rate_percent": "65", "exempt": false,
                                  "not_declared": false, "amount": vnd(excise)}));
            }
            taxes.push(json!({"tax_kind": "vat", "rate_percent": "10", "exempt": false,
                              "not_declared": false, "amount": vnd(tax)}));
            lines.push(json!({
                "line_id": line.line_id, "category": line.category, "net": vnd(net),
                "taxes": taxes, "gross": vnd(net + excise + tax),
            }));
        }
        let quote = json!({
            "lines": lines, "totals": [], "net": vnd(net_sum), "tax": vnd(tax_sum),
            "gross": vnd(net_sum + tax_sum), "invoice_type": InvoiceType::VatInvoice,
            "regime": "vat_credit", "snapshot": {},
        });
        serde_json::from_value(quote).map_err(|error| Error::internal(error.to_string()))
    }
    async fn withholding(
        &self,
        _: &TenantContext,
        _: WithholdingRequest,
    ) -> Result<WithholdingQuote, Error> {
        Err(Error::internal("not used by this test"))
    }
    async fn profile(&self, _: &TenantContext, _: OrgId) -> Result<Option<TaxProfile>, Error> {
        Ok(None)
    }
    async fn invoice_requirements(
        &self,
        _: &TenantContext,
        _: OrgId,
        _: Date,
    ) -> Result<InvoiceRequirements, Error> {
        Err(Error::internal("not used by this test"))
    }
}

const PERMISSIONS: [&str; 5] = [
    "invoices.read",
    "invoices.write",
    "invoices.issue",
    "invoices.correct",
    "invoices.series_manage",
];

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

struct Setup {
    app: TestApp,
    provider: Arc<FakeEInvoiceProvider>,
    ledger: Arc<FakeLedger>,
}

async fn setup(test: &TestDatabase) -> Setup {
    let provider = Arc::new(FakeEInvoiceProvider::new());
    let ledger = Arc::new(FakeLedger::new());
    let app = TestApp::builder(test)
        .user("clerk", 1, &PERMISSIONS)
        .contribute::<dyn EInvoiceProvider>(provider.clone())
        .provide::<dyn TaxEngine>(Arc::new(Vat10))
        .provide::<dyn Ledger>(ledger.clone())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    Setup { app, provider, ledger }
}

async fn series(app: &TestApp, year: i32, provider: Option<&str>) {
    let answer = app
        .post("/api/v1/invoices/series")
        .token("clerk")
        .json(json!({"kind": "vat_invoice", "symbol": format!("1C{}TAA", year % 100),
                     "year": year, "einvoice_provider": provider}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
}

fn this_year() -> i32 {
    i32::from(Timestamp::now().date_utc().year())
}

fn invoices(app: &TestApp) -> Arc<dyn Invoices> {
    app.api::<dyn Invoices>().unwrap()
}

fn line(price: i64) -> NewDocumentLine {
    NewDocumentLine::new("Service fee", rust_decimal::Decimal::ONE, vnd(price))
        .service()
        .tax_category("vat.standard")
}

async fn issued_sale(app: &TestApp, reference: &str, price: i64) -> Document {
    let tenant = app.default_tenant();
    let draft = NewDocument::new(
        root_of(DEFAULT_TENANT),
        "vat_invoice",
        Currency::VND,
        Buyer::business("Buyer Co", "0101234567"),
        vec![line(price)],
        "demo",
        reference,
    );
    let created = invoices(app).create_document(&tenant, Actor::system(), draft).await.unwrap();
    invoices(app).issue(&tenant, Actor::system(), created.into_inner().id).await.unwrap()
}

async fn adjust(
    app: &TestApp,
    original: Uuid,
    price: i64,
    reference: &str,
) -> Result<Document, Error> {
    let tenant = app.default_tenant();
    let draft = invoices(app)
        .adjust(
            &tenant,
            Actor::system(),
            original,
            "decrease",
            vec![line(price)],
            reference.to_owned(),
        )
        .await?;
    let draft = match draft {
        Submitted::Created(found) | Submitted::Replayed(found) => found,
    };
    invoices(app).issue(&tenant, Actor::system(), draft.id).await
}

async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    for _ in 0..5 {
        if worker.run_once().await.unwrap() == 0 {
            break;
        }
    }
}

async fn status(app: &TestApp, id: Uuid) -> String {
    invoices(app).document(&app.default_tenant(), id).await.unwrap().unwrap().status
}

/// Điều chỉnh giảm tới nhà cung cấp mang số âm (tiền dòng, thuế, đơn giá), để bộ nối biết đó là điều chỉnh giảm —
/// hợp đồng hoá đơn điện tử không có trường hướng, bộ nối SePay chọn `increase` / `decrease` theo dấu.
#[tokio::test]
async fn dieu_chinh_giam_gui_so_am_toi_nha_cung_cap() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        series(&app, this_year(), Some("fake")).await;
        let original = issued_sale(&app, "S-1", 100_000).await;
        drain(&app).await;
        assert_eq!(status(&app, original.id).await, "accepted");
        let adjusted = adjust(&app, original.id, 20_000, "A-1").await.unwrap();
        drain(&app).await;
        let sent = provider.issued.lock().unwrap().clone();
        let last = sent.iter().find(|invoice| invoice.document_id == adjusted.id).unwrap();
        let first = &last.lines[0];
        assert_eq!((first.net.minor(), first.tax.minor()), (-20_000, -2_000), "{last:?}");
        assert!(first.total.is_negative() && !first.unit_price.is_positive(), "{last:?}");
        assert_eq!(last.totals[0].net.minor(), -20_000);
    })
    .await
    .unwrap();
}

/// Một hoá đơn điều chỉnh được nhiều lần (vd hai lần trả hàng của một đơn): gốc đã `adjusted` vẫn nhận điều chỉnh mới.
#[tokio::test]
async fn hoa_don_dieu_chinh_duoc_nhieu_lan() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, this_year(), None).await;
        let original = issued_sale(&app, "S-1", 100_000).await;
        adjust(&app, original.id, 20_000, "A-1").await.unwrap();
        assert_eq!(status(&app, original.id).await, "adjusted");
        let second = adjust(&app, original.id, 30_000, "A-2").await.unwrap();
        assert_eq!(second.status, "issued");
        assert_eq!(status(&app, original.id).await, "adjusted");
    })
    .await
    .unwrap();
}

/// Gốc gửi qua nhà cung cấp mà chưa có kết quả (`issued` chờ gửi, `submitting`): chưa sửa sai được — đánh dấu gốc
/// `adjusted` lúc đó làm job không bao giờ gửi gốc tới cơ quan thuế. Lỗi tạm `invoices.correction_pending`; có kết quả
/// rồi thì điều chỉnh được.
#[tokio::test]
async fn chua_co_ket_qua_cua_co_quan_thue_thi_chua_sua_sai() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, .. } = setup(test).await;
        series(&app, this_year(), Some("fake")).await;
        let original = issued_sale(&app, "S-1", 100_000).await;
        assert_eq!(original.status, "issued");
        // Lỗi tạm (khác `not_correctable`, vĩnh viễn): bên gọi — vd `plans` khi huỷ kỳ — thử lại sau.
        let refused = adjust(&app, original.id, 20_000, "A-1").await.unwrap_err();
        assert_eq!(refused.code(), "invoices.correction_pending");
        drain(&app).await;
        assert!(provider.issued.lock().unwrap().iter().any(|sent| sent.document_id == original.id));
        assert_eq!(status(&app, original.id).await, "accepted");
        adjust(&app, original.id, 20_000, "A-2").await.unwrap();
        assert_eq!(status(&app, original.id).await, "adjusted");
    })
    .await
    .unwrap();
}

/// Các điều chỉnh giảm cộng dồn không vượt chứng từ gốc cộng các điều chỉnh tăng: gốc 110.000 (100.000 + GTGT), giảm
/// 66.000 rồi xin giảm thêm 55.000 (còn 44.000) bị từ chối ngay lúc lập nháp; giảm đúng 44.000 thì được.
#[tokio::test]
async fn dieu_chinh_giam_cong_don_khong_vuot_goc() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, this_year(), None).await;
        let original = issued_sale(&app, "S-1", 100_000).await;
        adjust(&app, original.id, 60_000, "A-1").await.unwrap();
        let refused = adjust(&app, original.id, 50_000, "A-2").await.unwrap_err();
        assert_eq!(refused.code(), "invoices.adjustment_exceeds_original");
        adjust(&app, original.id, 40_000, "A-3").await.unwrap();
        // Đã giảm hết: còn nới vài đồng cho làm tròn từng lần, không hơn.
        let refused = adjust(&app, original.id, 1_000, "A-4").await.unwrap_err();
        assert_eq!(refused.code(), "invoices.adjustment_exceeds_original");
    })
    .await
    .unwrap();
}

/// Hạn lưu (Luật Kế toán 88/2015 Điều 41) tính từ ngày lập thật, không từ `issue_date` người gọi tự khai: chứng từ
/// ghi ngày lùi 20 năm vẫn giữ tới hết năm nay + 10.
#[tokio::test]
async fn han_luu_tinh_tu_ngay_lap_that() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        series(&app, 2005, None).await;
        let tenant = app.default_tenant();
        let mut draft = NewDocument::new(
            root_of(DEFAULT_TENANT),
            "vat_invoice",
            Currency::VND,
            Buyer::business("Buyer Co", "0101234567"),
            vec![line(100_000)],
            "demo",
            "OLD-1",
        );
        draft.issue_date = Some(Date::new(2005, 6, 1).unwrap());
        let created =
            invoices(&app).create_document(&tenant, Actor::system(), draft).await.unwrap();
        let issued =
            invoices(&app).issue(&tenant, Actor::system(), created.into_inner().id).await.unwrap();
        let kept = issued.retention_until.unwrap();
        assert!(i32::from(kept.year()) >= this_year() + 10, "{kept}");
    })
    .await
    .unwrap();
}

/// Hàng chịu TTĐB (bia 100.000, TTĐB 65%, GTGT 10%): thành tiền chưa thuế của dòng là giá đã có TTĐB (165.000), tiền
/// thuế chỉ là GTGT (16.500), tổng phải trả không đổi (181.500) — Luật Thuế GTGT 48/2024/QH15 Điều 7 khoản 1. Sổ cái:
/// GTGT vào `tax.vat_output`, TTĐB vào `tax.excise_payable`, doanh thu là giá chưa có TTĐB; hoá đơn điện tử gửi cùng số.
#[tokio::test]
async fn ttdb_thuoc_thanh_tien_chua_thue_khong_thuoc_tien_thue() {
    TestDatabase::run(async |test| {
        let Setup { app, provider, ledger } = setup(test).await;
        series(&app, this_year(), Some("fake")).await;
        let tenant = app.default_tenant();
        let beer = NewDocumentLine::new("Beer", rust_decimal::Decimal::ONE, vnd(100_000))
            .tax_category("excise.beer");
        let draft = NewDocument::new(
            root_of(DEFAULT_TENANT),
            "vat_invoice",
            Currency::VND,
            Buyer::business("Buyer Co", "0101234567"),
            vec![beer],
            "demo",
            "BEER-1",
        );
        let created =
            invoices(&app).create_document(&tenant, Actor::system(), draft).await.unwrap();
        let issued =
            invoices(&app).issue(&tenant, Actor::system(), created.into_inner().id).await.unwrap();
        let line = &issued.lines[0];
        assert_eq!(
            (line.net.minor(), line.tax.minor(), line.excise.minor(), line.total.minor()),
            (165_000, 16_500, 65_000, 181_500),
            "{issued:?}"
        );
        assert_eq!(line.rate_percent.as_deref(), Some("10"));
        assert_eq!(
            (issued.subtotal.minor(), issued.tax.minor(), issued.total.minor()),
            (165_000, 16_500, 181_500)
        );
        let book = root_of(DEFAULT_TENANT);
        let key =
            |purpose: &str| autoxide_ledger::api::AccountKey::new(book, purpose, Currency::VND);
        assert_eq!(ledger.net_debit(&key("receivable.customer")), 181_500);
        assert_eq!(ledger.net_debit(&key("revenue.sales")), -100_000);
        assert_eq!(ledger.net_debit(&key("tax.excise_payable")), -65_000);
        assert_eq!(ledger.net_debit(&key("tax.vat_output")), -16_500);
        drain(&app).await;
        let sent = provider.issued.lock().unwrap().clone();
        let sent = sent.iter().find(|invoice| invoice.document_id == issued.id).unwrap();
        let first = &sent.lines[0];
        assert_eq!(
            (first.unit_price.minor(), first.net.minor(), first.tax.minor()),
            (165_000, 165_000, 16_500),
            "{sent:?}"
        );
    })
    .await
    .unwrap();
}
