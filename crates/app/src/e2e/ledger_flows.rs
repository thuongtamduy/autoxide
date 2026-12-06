//! Dòng tiền của `ledger` cùng `tax` trên chương trình thật (cả SQLite và Postgres): khấu trừ thay
//! theo NĐ 117/2025 (cần đối chiếu) chỉ cho hộ / cá nhân kinh doanh, tỉ lệ đọc từ gói thuế "vn";
//! doanh nghiệp tự kê khai thì không sinh bút toán; mã số thuế 12 số (TT 86/2024 — cần đối chiếu)
//! được nhận ở hồ sơ thuế; giảm 30% TNCN khấu trừ thay (NQ 43/2026/QH16, NĐ 398/2026/NĐ-CP) theo doanh thu năm của
//! người bán trên sổ của sàn: trong trần 10 tỷ thì giảm, lần làm vượt trần và sau đó đủ mức, năm mới tính lại, người
//! không cư trú không giảm, gửi lại không cộng hai lần, hai lần đồng thời không cùng được giảm quá trần.

use std::sync::Arc;

use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::payment::{PaymentGateway, PayoutGateway};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_ledger::api::{
    AccountKey, Collection, Counterparty, FlowEvent, Ledger, SaleAmounts, Settlement,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakePaymentGateway, FakePayoutGateway, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const PERMISSIONS: [&str; 5] = [
    "tax.read",
    "tax.packs_manage",
    "tax.profiles_manage",
    "ledger.read",
    "ledger.settings_manage",
];

async fn call(app: &TestApp, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token("ops");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

async fn held(app: &TestApp, market: OrgId, seller: OrgId) -> i64 {
    let key = AccountKey::new(market, "payable.seller_held", Currency::VND)
        .with_counterparty(Counterparty::new("org", seller.as_uuid().to_string()));
    let ledger = app.api::<dyn Ledger>().unwrap();
    ledger.balance(&app.default_tenant(), key, None).await.unwrap().minor()
}

#[tokio::test]
async fn khau_tru_thay_chi_cho_ho_kinh_doanh() {
    TestDatabase::run(async |test| {
        let mut builder = TestApp::builder(test)
            .user("ops", 1, &PERMISSIONS)
            .contribute::<dyn PaymentGateway>(Arc::new(FakePaymentGateway::new()))
            .contribute::<dyn PayoutGateway>(Arc::new(FakePayoutGateway::new()));
        for module in crate::modules::all() {
            builder = builder.boxed_module(module);
        }
        let app = builder.build().await.unwrap();
        let ids = || OrgId::from_uuid(Uuid::now_v7());
        let (market, household, company) = (ids(), ids(), ids());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, DEFAULT_TENANT).await;
        OrgTree::insert(&write, DEFAULT_TENANT, market, root_of(DEFAULT_TENANT), 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, household, market, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, company, market, 8).await.unwrap();
        write.commit().await.unwrap();
        let pack: Value =
            serde_json::from_str(include_str!("../../../../modules/tax/packs/vn.json")).unwrap();
        let (status, answer) = call(&app, "POST", "/tax/packs", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // Hộ kinh doanh dùng số định danh cá nhân 12 số làm mã số thuế.
        let profile = json!({"jurisdiction": "VN", "tax_code": "001234567890", "regime": "household",
                             "business_lines": ["goods"]});
        let (status, answer) =
            call(&app, "PUT", &format!("/tax/profiles/{household}"), Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let profile = json!({"jurisdiction": "VN", "tax_code": "0101234567", "regime": "vat_credit",
                             "business_lines": ["goods"]});
        let (status, answer) =
            call(&app, "PUT", &format!("/tax/profiles/{company}"), Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, answer) = call(
            &app,
            "PUT",
            &format!("/ledger/flow-settings/{market}"),
            Some(json!({"mode": "partner_collect", "payment_provider": "fake", "payout_provider": "fake"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let ledger = app.api::<dyn Ledger>().unwrap();
        let tenant = app.default_tenant();
        let sale = SaleAmounts::new(vnd(1_000_000), vnd(909_091), vnd(90_909));
        for (seller, order) in [(household, "O-1"), (company, "O-2")] {
            let collected = FlowEvent::Collected {
                amounts: sale,
                via: Collection::Gateway { provider: "fake".to_owned() },
                operator_share: None,
            };
            let settlement =
                Settlement::new(seller, collected, "orders", order, format!("{order}:collected"));
            ledger.settle(&tenant, Actor::system(), settlement).await.unwrap();
        }
        // Trước 29/10/2026 (mức giảm TNCN của NĐ 398/2026 chưa áp): đủ mức.
        let withhold = |seller: OrgId, order: &str| {
            Settlement::new(
                seller,
                FlowEvent::TaxWithheld { revenue: vnd(1_000_000), business_line: "goods".to_owned() },
                "orders",
                order,
                format!("{order}:withheld"),
            )
            .on(Date::new(2026, 10, 1).unwrap())
        };
        // Hộ kinh doanh, hàng hoá: 1% GTGT + 0,5% TNCN theo gói "vn".
        let done = ledger.settle(&tenant, Actor::system(), withhold(household, "O-1")).await.unwrap();
        let done = done.into_inner();
        assert_eq!(done.entry.as_ref().unwrap().lines.len(), 3);
        assert_eq!(done.hold.unwrap().amount.minor(), 985_000);
        assert_eq!(held(&app, market, household).await, 985_000);
        let vat = AccountKey::new(market, "tax.withheld_vat", Currency::VND);
        let pit = AccountKey::new(market, "tax.withheld_pit", Currency::VND);
        let found = ledger.balances(&tenant, &[vat, pit], None).await.unwrap();
        assert_eq!((found[0].minor(), found[1].minor()), (10_000, 5_000));
        // Doanh nghiệp tự kê khai: không khấu trừ, không bút toán.
        let skipped = ledger.settle(&tenant, Actor::system(), withhold(company, "O-2")).await.unwrap();
        assert!(skipped.into_inner().entry.is_none());
        assert_eq!(held(&app, market, company).await, 1_000_000);
    })
    .await
    .unwrap();
}

/// Sàn thu hộ với gói "vn"; trả (app, sàn, ba hộ kinh doanh: cư trú, không cư trú, cư trú cho test đồng thời).
async fn market_with_households(test: &TestDatabase) -> (TestApp, OrgId, [OrgId; 3]) {
    let mut builder = TestApp::builder(test)
        .user("ops", 1, &PERMISSIONS)
        .contribute::<dyn PaymentGateway>(Arc::new(FakePaymentGateway::new()))
        .contribute::<dyn PayoutGateway>(Arc::new(FakePayoutGateway::new()));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let ids = || OrgId::from_uuid(Uuid::now_v7());
    let (market, sellers) = (ids(), [ids(), ids(), ids()]);
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let _ = OrgTree::insert_root(&write, DEFAULT_TENANT).await;
    OrgTree::insert(&write, DEFAULT_TENANT, market, root_of(DEFAULT_TENANT), 8).await.unwrap();
    for seller in sellers {
        OrgTree::insert(&write, DEFAULT_TENANT, seller, market, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    let pack: Value =
        serde_json::from_str(include_str!("../../../../modules/tax/packs/vn.json")).unwrap();
    let (status, answer) = call(&app, "POST", "/tax/packs", Some(json!({"pack": pack}))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for (seller, resident) in [(sellers[0], true), (sellers[1], false), (sellers[2], true)] {
        let profile = json!({"jurisdiction": "VN", "tax_code": "001234567890", "regime": "household",
                             "business_lines": ["goods"], "tax_resident": resident});
        let (status, answer) =
            call(&app, "PUT", &format!("/tax/profiles/{seller}"), Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let (status, answer) = call(
        &app,
        "PUT",
        &format!("/ledger/flow-settings/{market}"),
        Some(json!({"mode": "partner_collect", "payment_provider": "fake", "payout_provider": "fake"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    (app, market, sellers)
}

fn withholding(seller: OrgId, reference: &str, revenue: i64, day: Date) -> Settlement {
    Settlement::new(
        seller,
        FlowEvent::TaxWithheld { revenue: vnd(revenue), business_line: "goods".to_owned() },
        "orders",
        reference,
        format!("{reference}:withheld"),
    )
    .on(day)
}

/// TNCN đã khấu trừ trên sổ của sàn (mọi người bán).
async fn pit_withheld(app: &TestApp, market: OrgId) -> i64 {
    let key = AccountKey::new(market, "tax.withheld_pit", Currency::VND);
    let ledger = app.api::<dyn Ledger>().unwrap();
    ledger.balance(&app.default_tenant(), key, None).await.unwrap().minor()
}

#[tokio::test]
async fn giam_30_phan_tram_tncn_theo_doanh_thu_nam() {
    TestDatabase::run(async |test| {
        let (app, market, [resident, foreign, _]) = market_with_households(test).await;
        let ledger = app.api::<dyn Ledger>().unwrap();
        let tenant = app.default_tenant();
        let november = Date::new(2026, 11, 10).unwrap();
        // (người bán, chứng từ, doanh thu, ngày, TNCN phải khấu trừ). Hàng hoá: TNCN 0,5%.
        let steps = [
            // 4 tỷ: 20 triệu, giảm 30% → 14 triệu.
            (resident, "R-1", 4_000_000_000, november, 14_000_000),
            // Luỹ kế đúng 10 tỷ (còn trong trần): 30 triệu → 21 triệu.
            (resident, "R-2", 6_000_000_000, november, 21_000_000),
            // Vượt trần: đủ mức, kể cả lần sau.
            (resident, "R-3", 1_000_000, november, 5_000),
            (resident, "R-4", 1_000_000, Date::new(2026, 12, 31).unwrap(), 5_000),
            // Năm 2027 tính lại từ 0.
            (resident, "R-5", 1_000_000, Date::new(2027, 1, 5).unwrap(), 3_500),
            // Không cư trú: đủ mức.
            (foreign, "F-1", 1_000_000, november, 5_000),
        ];
        for (seller, reference, revenue, day, pit) in steps {
            let before = pit_withheld(&app, market).await;
            let done = ledger
                .settle(&tenant, Actor::system(), withholding(seller, reference, revenue, day))
                .await
                .unwrap()
                .into_inner();
            assert_eq!(pit_withheld(&app, market).await - before, pit, "{reference}");
            // Mức giảm ghi trong mô tả bút toán và tổng năm trả về cho sàn.
            let year = done.withholding_year.unwrap();
            let reduced = done.entry.unwrap().description.contains("reduced by");
            assert_eq!(reduced, year.reduced_now.is_positive(), "{reference}");
            if reference == "R-4" {
                assert_eq!((year.year, year.revenue.minor()), (2026, 10_002_000_000));
                // Người bán đã được giảm 6 + 9 triệu trong năm, phải tự nộp lại khi vượt trần.
                assert_eq!(year.reduced.minor(), 15_000_000);
            }
        }
        // Gửi lại chứng từ đã ghi: trả bút toán cũ, không cộng doanh thu lần nữa (lần sau năm 2027 vẫn được giảm).
        let before = pit_withheld(&app, market).await;
        let again = ledger
            .settle(
                &tenant,
                Actor::system(),
                withholding(resident, "R-5", 1_000_000, Date::new(2027, 1, 5).unwrap()),
            )
            .await
            .unwrap();
        assert!(matches!(again, autoxide_kernel::unstable::reference::Submitted::Replayed(_)));
        assert_eq!(pit_withheld(&app, market).await, before);
        // GTGT không giảm: 1% của mọi doanh thu.
        let vat = AccountKey::new(market, "tax.withheld_vat", Currency::VND);
        let vat = ledger.balance(&tenant, vat, None).await.unwrap().minor();
        assert_eq!(vat, (10_000_000_000 + 4 * 1_000_000) / 100);
    })
    .await
    .unwrap();
}

/// Hai lần khấu trừ đồng thời của cùng người bán, mỗi lần 6 tỷ: chỉ một lần còn trong trần 10 tỷ được giảm.
#[tokio::test]
async fn khau_tru_dong_thoi_khong_giam_qua_tran() {
    TestDatabase::run(async |test| {
        let (app, market, [_, _, seller]) = market_with_households(test).await;
        let ledger = app.api::<dyn Ledger>().unwrap();
        let tenant = app.default_tenant();
        let day = Date::new(2026, 11, 20).unwrap();
        let (first, second) = tokio::join!(
            ledger.settle(&tenant, Actor::system(), withholding(seller, "C-1", 6_000_000_000, day)),
            ledger.settle(&tenant, Actor::system(), withholding(seller, "C-2", 6_000_000_000, day)),
        );
        first.unwrap();
        second.unwrap();
        // 30 triệu mỗi lần; một lần giảm 30% (21 triệu), lần kia đủ mức.
        assert_eq!(pit_withheld(&app, market).await, 21_000_000 + 30_000_000);
        // Cùng chứng từ gửi đồng thời hai lần (sự kiện giao lại): một bút toán, doanh thu năm cộng một lần.
        let next = Date::new(2027, 2, 1).unwrap();
        let (first, second) = tokio::join!(
            ledger.settle(
                &tenant,
                Actor::system(),
                withholding(seller, "D-1", 6_000_000_000, next)
            ),
            ledger.settle(
                &tenant,
                Actor::system(),
                withholding(seller, "D-1", 6_000_000_000, next)
            ),
        );
        let outcomes = [first.unwrap(), second.unwrap()];
        let replayed = outcomes
            .iter()
            .filter(|done| {
                matches!(done, autoxide_kernel::unstable::reference::Submitted::Replayed(_))
            })
            .count();
        assert_eq!(replayed, 1);
        let after = ledger
            .settle(&tenant, Actor::system(), withholding(seller, "D-2", 1_000_000, next))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(after.withholding_year.unwrap().revenue.minor(), 6_001_000_000);
    })
    .await
    .unwrap();
}

/// Người bán đã có khấu trừ thay trong năm trước khi sổ cộng doanh thu năm (dữ liệu trước khi nâng cấp — mô phỏng bằng
/// xoá bảng doanh thu năm): doanh thu năm thật không biết → cả năm không giảm; năm sau giảm lại bình thường.
#[tokio::test]
async fn khau_tru_truoc_nang_cap_khong_giam_ca_nam() {
    TestDatabase::run(async |test| {
        let (app, market, [resident, _, other]) = market_with_households(test).await;
        let ledger = app.api::<dyn Ledger>().unwrap();
        let tenant = app.default_tenant();
        let november = Date::new(2026, 11, 10).unwrap();
        ledger
            .settle(&tenant, Actor::system(), withholding(resident, "P-1", 1_000_000, november))
            .await
            .unwrap();
        // Người bán khác chỉ có khấu trừ năm 2025: không ảnh hưởng năm 2026 của họ.
        ledger
            .settle(
                &tenant,
                Actor::system(),
                withholding(other, "P-0", 1_000_000, Date::new(2025, 12, 1).unwrap()),
            )
            .await
            .unwrap();
        {
            use sea_orm::ConnectionTrait;
            let write = app.database().write();
            write
                .execute_raw(autoxide_kernel::database::statement(
                    write.get_database_backend(),
                    "DELETE FROM ledger_withholding_years",
                    [],
                ))
                .await
                .unwrap();
        }
        let before = pit_withheld(&app, market).await;
        let done = ledger
            .settle(&tenant, Actor::system(), withholding(resident, "P-2", 1_000_000, november))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(pit_withheld(&app, market).await - before, 5_000);
        assert!(done.withholding_year.unwrap().revenue_unknown);
        let fresh = ledger
            .settle(&tenant, Actor::system(), withholding(other, "P-3", 1_000_000, november))
            .await
            .unwrap()
            .into_inner();
        let fresh = fresh.withholding_year.unwrap();
        assert!(!fresh.revenue_unknown);
        assert_eq!(fresh.reduced_now.minor(), 1_500);
        let next_year = Date::new(2027, 1, 5).unwrap();
        let next = ledger
            .settle(&tenant, Actor::system(), withholding(resident, "P-4", 1_000_000, next_year))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(next.withholding_year.unwrap().reduced_now.minor(), 1_500);
    })
    .await
    .unwrap();
}

/// `Ledger::check_return_url` của module thật (trait không còn cài mặc định "nhận mọi địa chỉ"): địa chỉ lạ bị từ chối.
#[tokio::test]
async fn kiem_dia_chi_quay_ve_qua_trait() {
    TestDatabase::run(async |test| {
        let (app, _, _) = market_with_households(test).await;
        let ledger = app.api::<dyn Ledger>().unwrap();
        let refused =
            ledger.check_return_url(&app.default_tenant(), "https://evil.example/done").await;
        assert_eq!(refused.unwrap_err().code(), "validation_failed");
    })
    .await
    .unwrap();
}
