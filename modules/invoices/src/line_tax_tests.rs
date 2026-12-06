//! Test của cách tính thuế theo nhóm dòng (kiểm độc lập #733): chia nhóm và thứ
//! tự nhóm, ảnh chụp gộp, chứng từ một nhóm giữ nguyên số và ảnh chụp của engine, thuế cố định chỉ giữ khi khớp, đơn
//! giá chưa thuế gửi nhà cung cấp hoá đơn điện tử. Engine thuế giả ở đây: thuế suất theo mã loại thuế.

use autoxide_kernel::error::Error;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::decimal::{Decimal, DecimalString, Rounding};
use autoxide_tax::api::{
    BuyerKind, InvoiceRequirements, InvoiceType, PriceMode, TaxEngine, TaxProfile, TaxQuote,
    TaxQuoteRequest, WithholdingQuote, WithholdingRequest,
};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{Request, invoiced_unit_price, tax_lines};
use crate::api::NewDocumentLine;
use crate::documents::ComputedLine;

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

/// Engine giả: `vat.10` → 10%, `vat.zero` → 0%, `vat.exempt` → không chịu thuế; làm tròn từng dòng. Ảnh chụp ghi
/// chế độ giá và các dòng của lần hỏi, để test thấy được mỗi nhóm hỏi một lần.
struct Engine;

#[autoxide_kernel::async_trait]
impl TaxEngine for Engine {
    async fn quote(&self, _: &TenantContext, request: TaxQuoteRequest) -> Result<TaxQuote, Error> {
        let inclusive = request.price_mode == PriceMode::Inclusive;
        let mut lines = Vec::new();
        let (mut net_sum, mut tax_sum) = (0, 0);
        for line in &request.lines {
            // `vat.farm`: 5%, người mua `enterprise` thì không kê khai (như quy tắc `vat.not_declared` của gói `vn`).
            let not_declared =
                line.category == "vat.farm" && request.buyer_kind == BuyerKind::Enterprise;
            let (rate, exempt) = match line.category.as_str() {
                "vat.10" => (10, false),
                "vat.zero" => (0, false),
                "vat.farm" if not_declared => (0, false),
                "vat.farm" => (5, false),
                _ => (0, true),
            };
            let amount = line.amount.minor();
            let tax = if inclusive {
                vnd(amount).apply_rate(
                    Decimal::new(rate, 0) / Decimal::new(100 + rate, 0),
                    Rounding::HalfUp,
                )?
            } else {
                vnd(amount).apply_rate(Decimal::new(rate, 2), Rounding::HalfUp)?
            }
            .minor();
            let net = if inclusive { amount - tax } else { amount };
            net_sum += net;
            tax_sum += tax;
            lines.push(json!({
                "line_id": line.line_id,
                "category": line.category,
                "net": vnd(net),
                "taxes": [{"tax_kind": "vat", "rate_percent": rate.to_string(), "exempt": exempt,
                           "not_declared": not_declared, "amount": vnd(tax)}],
                "gross": vnd(net + tax),
            }));
        }
        let ids: Vec<&str> = request.lines.iter().map(|line| line.line_id.as_str()).collect();
        let quote = json!({
            "lines": lines,
            "totals": [],
            "net": vnd(net_sum),
            "tax": vnd(tax_sum),
            "gross": vnd(net_sum + tax_sum),
            "invoice_type": InvoiceType::VatInvoice,
            "regime": "vat_credit",
            "snapshot": {"mode": if inclusive { "inclusive" } else { "exclusive" }, "lines": ids},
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
        Err(Error::internal("not used by this test"))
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

/// Dòng `amount` đồng (số lượng 1) loại thuế `category`, như `documents` đưa vào trước khi tính thuế.
fn line(amount: i64, category: &str) -> NewDocumentLine {
    NewDocumentLine::new("Item", Decimal::ONE, vnd(amount)).tax_category(category)
}

fn computed(input: NewDocumentLine) -> ComputedLine {
    let quantity = input.quantity.map_or(Decimal::ONE, |DecimalString(quantity)| quantity);
    let unit_price = input.unit_price.unwrap_or(vnd(0));
    let net = unit_price.apply_rate(quantity, Rounding::HalfUp).unwrap();
    ComputedLine {
        input,
        quantity,
        unit_price,
        discount: vnd(0),
        net,
        rate_percent: None,
        vat_not_declared: false,
        tax: vnd(0),
        excise: vnd(0),
        total: net,
    }
}

/// Tính `inputs` trên chứng từ theo chế độ `inclusive`; trả các dòng đã tính và tổng.
async fn compute(
    tenant: &TenantContext,
    inclusive: bool,
    inputs: Vec<NewDocumentLine>,
) -> (Vec<ComputedLine>, super::Taxed) {
    compute_for(tenant, inclusive, BuyerKind::Consumer, inputs).await
}

async fn compute_for(
    tenant: &TenantContext,
    inclusive: bool,
    buyer: BuyerKind,
    inputs: Vec<NewDocumentLine>,
) -> (Vec<ComputedLine>, super::Taxed) {
    let request = Request {
        jurisdiction: "VN",
        on: Date::new(2026, 12, 1).unwrap(),
        seller: OrgId::from_uuid(uuid::Uuid::now_v7()),
        currency: Currency::VND,
        prices_include_tax: inclusive,
        buyer,
    };
    let mut lines: Vec<ComputedLine> = inputs.into_iter().map(computed).collect();
    let taxed = tax_lines(&Engine, tenant, &request, &mut lines).await.unwrap();
    (lines, taxed)
}

/// Mỗi test một tenant thật của testkit (engine giả không đọc database), trên cả SQLite và Postgres.
async fn with_tenant(check: impl AsyncFnOnce(TenantContext)) {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).build().await.unwrap();
        check(app.default_tenant()).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chung_tu_khong_dung_truong_moi_giu_nguyen_so_va_anh_chup_cua_engine() {
    with_tenant(async |tenant| {
        let (lines, taxed) =
            compute(&tenant, false, vec![line(10_005, "vat.10"), line(20_004, "vat.10")]).await;
        // Một nhóm, một lần hỏi: tổng và ảnh chụp đúng như engine trả, không có khoá `groups`.
        assert_eq!(taxed.snapshot, json!({"mode": "exclusive", "lines": ["0", "1"]}));
        assert_eq!(
            (taxed.subtotal, taxed.tax, taxed.total),
            (vnd(30_009), vnd(3_001), vnd(33_010))
        );
        assert_eq!(lines[0].tax, vnd(1_001));
        assert_eq!(lines[1].tax, vnd(2_000));
        assert_eq!(lines[0].rate_percent.as_deref(), Some("10"));
    })
    .await;
}

#[tokio::test]
async fn chia_nhom_theo_che_do_va_thue_co_dinh_nhom_cua_chung_tu_dung_dau() {
    with_tenant(async |tenant| {
        let inputs = vec![
            line(11_000, "vat.10").prices_include_tax(true),
            line(20_000, "vat.10"),
            line(33_000, "vat.10").prices_include_tax(true).fixed_tax(vnd(3_000)),
            line(5_000, "vat.10"),
        ];
        let (lines, taxed) = compute(&tenant, false, inputs).await;
        let snapshot = &taxed.snapshot;
        // Ảnh chụp chính là ảnh của nhóm theo chế độ của chứng từ (dòng 1 và 3), rồi các nhóm theo dòng đầu tiên.
        assert_eq!(snapshot["mode"], "exclusive");
        assert_eq!(snapshot["lines"], json!(["1", "3"]));
        let groups: Vec<(Value, Value, Value)> = snapshot["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| {
                (
                    group["price_mode"].clone(),
                    group["fixed_tax"].clone(),
                    group["snapshot"]["lines"].clone(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            vec![
                (json!("exclusive"), json!(false), json!(["1", "3"])),
                (json!("inclusive"), json!(false), json!(["0"])),
                (json!("inclusive"), json!(true), json!(["2"])),
            ]
        );
        // Tổng chứng từ = tổng các dòng.
        assert_eq!(
            (lines[0].net, lines[0].tax, lines[0].total),
            (vnd(10_000), vnd(1_000), vnd(11_000))
        );
        assert_eq!(
            (lines[2].net, lines[2].tax, lines[2].total),
            (vnd(30_000), vnd(3_000), vnd(33_000))
        );
        assert_eq!(taxed.subtotal, vnd(10_000 + 20_000 + 30_000 + 5_000));
        assert_eq!(taxed.tax, vnd(1_000 + 2_000 + 3_000 + 500));
        assert_eq!(taxed.total, vnd(11_000 + 22_000 + 33_000 + 5_500));
    })
    .await;
}

#[tokio::test]
async fn thue_co_dinh_lech_mot_dong_duoc_giu() {
    with_tenant(async |tenant| {
        // Engine: 30.005 × 10% = 3.001 (làm tròn); đơn đã thu 3.000 — trong dung sai, giữ số đơn.
        let inputs = vec![line(30_005, "vat.10").fixed_tax(vnd(3_000))];
        let (lines, taxed) = compute(&tenant, false, inputs).await;
        assert_eq!(
            (lines[0].net, lines[0].tax, lines[0].total),
            (vnd(30_005), vnd(3_000), vnd(33_005))
        );
        assert_eq!(taxed.total, vnd(33_005));
    })
    .await;
}

#[tokio::test]
async fn dong_mien_thue_hay_0_phan_tram_khong_bao_gio_mang_thue_co_dinh() {
    with_tenant(async |tenant| {
        let inputs = vec![
            line(10_000, "vat.exempt").fixed_tax(vnd(1)),
            line(10_000, "vat.zero").fixed_tax(vnd(1)),
        ];
        let (lines, taxed) = compute(&tenant, false, inputs).await;
        for line in &lines {
            assert_eq!((line.tax, line.total), (vnd(0), vnd(10_000)));
        }
        assert_eq!(lines[0].rate_percent, None);
        assert_eq!(taxed.tax, vnd(0));
    })
    .await;
}

#[tokio::test]
async fn lech_tung_dong_mot_dong_khong_cong_don_qua_dung_sai() {
    with_tenant(async |tenant| {
        // Ba dòng, mỗi dòng engine 1.000, thuế cố định 1.001: từng dòng trong dung sai nhưng tổng lệch 3 → cả thuế
        // suất dùng số engine.
        let inputs = (0..3).map(|_| line(10_000, "vat.10").fixed_tax(vnd(1_001))).collect();
        let (lines, taxed) = compute(&tenant, false, inputs).await;
        assert!(lines.iter().all(|line| line.tax == vnd(1_000)));
        assert_eq!(taxed.tax, vnd(3_000));
        // Một dòng lệch 1, dòng kia lệch −1: tổng khớp → giữ cả hai.
        let inputs = vec![
            line(10_000, "vat.10").fixed_tax(vnd(1_001)),
            line(10_000, "vat.10").fixed_tax(vnd(999)),
        ];
        let (lines, taxed) = compute(&tenant, false, inputs).await;
        assert_eq!((lines[0].tax, lines[1].tax), (vnd(1_001), vnd(999)));
        assert_eq!(taxed.tax, vnd(2_000));
    })
    .await;
}

#[test]
fn don_gia_gui_di_la_gia_chua_thue() {
    let price =
        |unit: i64, quantity: &str, discount: i64, net: i64, total: i64, inclusive: bool| {
            let quantity = autoxide_kernel::unstable::decimal::parse(quantity).unwrap();
            invoiced_unit_price(
                vnd(unit),
                quantity,
                vnd(discount),
                vnd(net),
                vnd(total),
                vnd(0),
                inclusive,
            )
                .unwrap()
                .minor()
        };
    // Giá chưa thuế: nguyên đơn giá.
    assert_eq!(price(100_000, "2", 10_000, 190_000, 209_000, false), 100_000);
    // Phí giao 30.000 gồm thuế 8% (thuế 2.222): đơn giá chưa thuế đúng bằng tiền chưa thuế.
    assert_eq!(price(30_000, "1", 0, 27_778, 30_000, true), 27_778);
    // Ba đơn vị 10.001 gồm thuế 10% (30.003, thuế 2.728 → chưa thuế 27.275): 27.275 ÷ 3 làm tròn lên 9.092;
    // 9.092 × 3 − 27.275 = 1 đồng là chiết khấu nhà cung cấp nhận — không bao giờ âm.
    assert_eq!(price(10_001, "3", 0, 27_275, 30_003, true), 9_092);
    // Có chiết khấu gồm thuế 1.100 trên 22.000 (thuế 1.900 → chưa thuế 19.000): chiết khấu chưa thuế 1.000, đơn giá
    // chưa thuế (19.000 + 1.000) ÷ 1.
    assert_eq!(price(22_000, "1", 1_100, 19_000, 20_900, true), 20_000);
    // Dòng không chịu thuế (chưa thuế = tổng): nguyên đơn giá.
    assert_eq!(price(50_000, "1.5", 0, 75_000, 75_000, true), 50_000);
}

/// Loại người mua của chứng từ đi tới engine; dòng engine trả "không kê khai" thì dòng chứng từ không có thuế suất và
/// mang cờ `vat_not_declared` (KKKNT), khác dòng không chịu thuế.
#[tokio::test]
async fn nguoi_mua_doanh_nghiep_dong_khong_ke_khai() {
    with_tenant(async |tenant| {
        let inputs = || vec![line(1_000_000, "vat.farm"), line(1_000, "vat.exempt")];
        let (lines, taxed) = compute_for(&tenant, false, BuyerKind::Enterprise, inputs()).await;
        assert_eq!(taxed.tax, vnd(0));
        assert!(lines[0].vat_not_declared);
        assert_eq!(lines[0].rate_percent, None);
        assert!(!lines[1].vat_not_declared, "không chịu thuế không phải không kê khai");
        let (lines, taxed) = compute_for(&tenant, false, BuyerKind::Business, inputs()).await;
        assert_eq!(taxed.tax, vnd(50_000));
        assert!(!lines[0].vat_not_declared);
        assert_eq!(lines[0].rate_percent.as_deref(), Some("5"));
    })
    .await;
}
