//! Test của module `tax` qua REST (cả SQLite và Postgres): nhập gói "vn", thuế suất theo ngày (8%
//! tới hết 2026 rồi 10%), tách thuế từ giá đã gồm khớp từng đồng, TTĐB rồi GTGT, khấu trừ thay của
//! sàn, hồ sơ thuế kế thừa theo cây và theo phạm vi, chế độ hộ kinh doanh, gói cũ bị từ chối, doctor.

mod bundled;
mod doctor;
mod engine_api;
mod farm_produce;
mod listing;
mod migrations;
mod pages;
mod tenants;
mod vn_2026;

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{DEFAULT_TENANT, OrgId, OrgTree};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

struct Tree {
    root: OrgId,
    north: OrgId,
    store: OrgId,
    south: OrgId,
}

async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(uuid::Uuid::now_v7());
    let (north, store, south) = (org(), org(), org());
    let app = TestApp::builder(test)
        .user("ops", 1, &["tax.read", "tax.profiles_manage", "tax.packs_manage"])
        .member(
            "north-admin",
            2,
            north,
            &[("tax.read", Scope::Subtree), ("tax.profiles_manage", Scope::Subtree)],
        )
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = app.database().begin_write().await.unwrap();
    let root =
        OrgTree::insert_root(&autoxide_kernel::db::executor_for_tests(&write), DEFAULT_TENANT)
            .await
            .unwrap();
    OrgTree::insert(
        &autoxide_kernel::db::executor_for_tests(&write),
        DEFAULT_TENANT,
        north,
        root,
        8,
    )
    .await
    .unwrap();
    OrgTree::insert(
        &autoxide_kernel::db::executor_for_tests(&write),
        DEFAULT_TENANT,
        store,
        north,
        8,
    )
    .await
    .unwrap();
    OrgTree::insert(
        &autoxide_kernel::db::executor_for_tests(&write),
        DEFAULT_TENANT,
        south,
        root,
        8,
    )
    .await
    .unwrap();
    write.commit().await.unwrap();
    let pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
    let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    (app, Tree { root, north, store, south })
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/tax{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

fn line(id: &str, category: &str, amount: i64) -> Value {
    json!({"line_id": id, "category": category, "amount": {"amount": amount.to_string(), "currency": "VND"}})
}

async fn quote(app: &TestApp, who: &str, body: Value) -> Value {
    let (status, answer) = call(app, "POST", "/quote", who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["data"].clone()
}

/// Số tiền (đơn vị nhỏ nhất, VND) của một `Money`, hay của trường `amount` của một thành phần thuế.
fn amount(value: &Value) -> i64 {
    let money = if value["amount"].is_object() { &value["amount"] } else { value };
    money["amount"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn vn_gtgt_8_toi_het_2026_roi_10() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = |day: &str| {
            json!({"jurisdiction": "VN", "tax_point": day, "price_mode": "exclusive", "currency": "VND",
                   "lines": [line("a", "vat.standard_reducible", 1_000_000)]})
        };
        let before = quote(&app, "ops", body("2026-12-31")).await;
        assert_eq!(before["lines"][0]["taxes"][0]["rate_percent"], "8");
        assert_eq!(amount(&before["tax"]), 80_000);
        assert_eq!(before["invoice_type"], "vat_invoice");
        let after = quote(&app, "ops", body("2027-01-01")).await;
        assert_eq!(after["lines"][0]["taxes"][0]["rate_percent"], "10");
        assert_eq!(amount(&after["gross"]), 1_100_000);
        assert!(after["snapshot"]["rates"][0]["rate_id"].is_string());
        // Trước khi có thuế suất: không đoán.
        let (status, missing) = call(&app, "POST", "/quote", "ops", Some(body("2020-01-01"))).await;
        assert_eq!((status, missing["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("tax.rate_missing")));
        let mut unknown = body("2026-01-01");
        unknown["lines"][0]["category"] = json!("vat.nope");
        let (_, refused) = call(&app, "POST", "/quote", "ops", Some(unknown)).await;
        assert_eq!(refused["code"], "tax.category_unknown");
    })
    .await
    .unwrap();
}

/// Loại người mua được ghi vào ảnh chụp; với nhóm thuế không có quy tắc theo loại người mua (mọi nhóm trừ
/// `vat.farm_produce_trade`, xem `tests/farm_produce.rs`) thuế và loại hoá đơn y hệt nhau.
#[tokio::test]
async fn loai_nguoi_mua_chi_ghi_vao_anh_chup() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = |kind: Option<&str>| {
            let mut body = json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "exclusive",
                   "currency": "VND", "lines": [line("a", "vat.reduced_5", 1_000_000), line("b", "vat.standard", 3)]});
            if let Some(kind) = kind {
                body["buyer_kind"] = json!(kind);
            }
            body
        };
        let unspecified = quote(&app, "ops", body(None)).await;
        let consumer = quote(&app, "ops", body(Some("consumer"))).await;
        let business = quote(&app, "ops", body(Some("business"))).await;
        assert_eq!(unspecified["snapshot"]["buyer_kind"], "consumer");
        assert_eq!(consumer["snapshot"]["buyer_kind"], "consumer");
        assert_eq!(business["snapshot"]["buyer_kind"], "business");
        for field in ["lines", "totals", "net", "tax", "gross", "invoice_type", "regime"] {
            assert_eq!(consumer[field], business[field], "{field}");
            assert_eq!(consumer[field], unspecified[field], "{field}");
        }
        assert_eq!(amount(&business["tax"]), 50_000);
        let (status, refused) = call(&app, "POST", "/quote", "ops", Some(body(Some("household")))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tach_thue_gia_da_gom_va_ttdb_roi_gtgt() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let inclusive = quote(
            &app,
            "ops",
            json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "inclusive", "currency": "VND",
                   "lines": [line("a", "vat.standard", 99_999), line("b", "vat.standard", 1), line("c", "vat.exempt", 5_000)]}),
        )
        .await;
        for found in inclusive["lines"].as_array().unwrap() {
            let taxes: i64 = found["taxes"].as_array().unwrap().iter().map(amount).sum();
            assert_eq!(amount(&found["net"]) + taxes, amount(&found["gross"]), "{found}");
        }
        assert_eq!(amount(&inclusive["gross"]), 105_000);
        assert!(inclusive["lines"][2]["taxes"][0]["exempt"].as_bool().unwrap());
        let beer = quote(
            &app,
            "ops",
            json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "exclusive", "currency": "VND",
                   "lines": [line("beer", "excise.beer", 100_000)]}),
        )
        .await;
        let taxes: Vec<i64> = beer["lines"][0]["taxes"].as_array().unwrap().iter().map(amount).collect();
        assert_eq!(taxes, [65_000, 16_500]);
        // Thuế suất TTĐB bia tăng theo năm (Luật 66/2025/QH15 Điều 8, gói `vn` bản 8): 70% năm 2027, 90% từ 2031.
        for (tax_point, excise, vat) in [("2027-06-01", 70_000, 17_000), ("2031-02-01", 90_000, 19_000)] {
            let later = quote(
                &app,
                "ops",
                json!({"jurisdiction": "VN", "tax_point": tax_point, "price_mode": "exclusive", "currency": "VND",
                       "lines": [line("beer", "excise.beer", 100_000)]}),
            )
            .await;
            let taxes: Vec<i64> = later["lines"][0]["taxes"].as_array().unwrap().iter().map(amount).collect();
            assert_eq!(taxes, [excise, vat], "{tax_point}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khau_tru_thay_cua_san_chi_cho_ho_kinh_doanh() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = |regime: &str| {
            json!({"jurisdiction": "VN", "on": "2026-03-01", "payer_kind": "marketplace", "payee_regime": regime,
                   "business_line": "goods", "amount": {"amount": "1000000", "currency": "VND"}})
        };
        let (status, household) = call(&app, "POST", "/withholding", "ops", Some(body("household"))).await;
        assert_eq!(status, StatusCode::OK, "{household}");
        let parts: Vec<(String, i64)> = household["data"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| (part["tax_kind"].as_str().unwrap().to_owned(), amount(part)))
            .collect();
        assert_eq!(parts, [("pit".to_owned(), 5_000), ("vat".to_owned(), 10_000)]);
        let (_, business) = call(&app, "POST", "/withholding", "ops", Some(body("vat_credit"))).await;
        assert!(business["data"]["components"].as_array().unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ho_so_thue_ke_thua_theo_cay_va_pham_vi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let household = json!({"jurisdiction": "VN", "tax_code": "0101234567", "regime": "household",
                               "business_lines": ["goods"], "annual_revenue": {"amount": "1500000000", "currency": "VND"}});
        let (status, body) =
            call(&app, "PUT", &format!("/profiles/{}", tree.north.as_uuid()), "north-admin", Some(household)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Cửa hàng dưới nhánh Bắc kế thừa.
        let (status, inherited) = call(&app, "GET", &format!("/profiles/{}", tree.store.as_uuid()), "north-admin", None).await;
        assert_eq!(status, StatusCode::OK, "{inherited}");
        assert_eq!((inherited["data"]["own"].as_bool(), inherited["data"]["regime"].as_str()), (Some(false), Some("household")));
        // Hộ kinh doanh: hoá đơn bán hàng, không tách GTGT.
        let sale = quote(
            &app,
            "north-admin",
            json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "seller_org_id": tree.store.as_uuid(),
                   "price_mode": "exclusive", "currency": "VND", "lines": [line("a", "vat.standard", 100_000)]}),
        )
        .await;
        assert_eq!((sale["invoice_type"].as_str(), amount(&sale["tax"])), (Some("sales_invoice"), 0));
        // Ngoài phạm vi: nhánh Nam không thấy, không sửa được.
        let (status, hidden) = call(&app, "GET", &format!("/profiles/{}", tree.south.as_uuid()), "north-admin", None).await;
        assert_eq!((status, hidden["code"].as_str()), (StatusCode::NOT_FOUND, Some("tax.profile_not_found")));
        let other = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let (status, _) = call(&app, "PUT", &format!("/profiles/{}", tree.south.as_uuid()), "north-admin", Some(other)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Sai dữ liệu: báo một lần.
        let bad = json!({"jurisdiction": "XX", "tax_code": "123", "regime": "nope", "business_lines": ["x"]});
        let (status, refused) = call(&app, "PUT", &format!("/profiles/{}", tree.root.as_uuid()), "ops", Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused["errors"].as_array().unwrap().len(), 4, "{refused}");
        // Yêu cầu hoá đơn: hộ có doanh thu từ 1 tỷ đ / năm dùng máy tính tiền.
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let day = Date::new(2026, 6, 1).unwrap();
        let needs = engine.invoice_requirements(&tenant, tree.store, day).await.unwrap();
        assert!(needs.cash_register_required);
        let none = engine.invoice_requirements(&tenant, tree.south, day).await.unwrap();
        assert!(!none.cash_register_required);
        let (_, listed) = call(&app, "GET", "/profiles", "north-admin", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn goi_cu_bi_tu_choi_goi_trung_khong_doi_va_doctor() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        // Cùng gói lần nữa: không đổi gì.
        let (status, _) =
            call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack.clone()}))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, packs) = call(&app, "GET", "/packs", "ops", None).await;
        assert_eq!(packs["data"].as_array().unwrap().len(), 1);
        // Khác nội dung, cùng phiên bản: từ chối.
        pack["source_note"] = json!("changed");
        let (status, refused) =
            call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack.clone()}))).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("tax.pack_outdated"))
        );
        // Doctor: thuế suất hết hạn trong cửa sổ cảnh báo mà không có bản nối tiếp → cảnh báo.
        let soon = Timestamp::now()
            .date_utc()
            .checked_add_days(10)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        let next = pack["version"].as_i64().unwrap() + 1;
        pack["version"] = json!(next);
        let rates: Vec<Value> = pack["rates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|rate| {
                !(rate["category_code"] == "vat.standard_reducible"
                    && rate["effective_from"] == "2027-01-01")
            })
            .cloned()
            .map(|mut rate| {
                if rate["category_code"] == "vat.standard_reducible" {
                    rate["effective_to"] = json!(soon);
                }
                rate
            })
            .collect();
        pack["rates"] = json!(rates);
        let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["version"], next);
        let checks = app.modules().checks();
        let (_, check) = checks.iter().find(|(module, _)| *module == "tax").unwrap();
        let text = format!("{:?}", check.run().await);
        assert!(text.contains("vat.standard_reducible"), "{text}");
        // Không phải nhân sự nền tảng thì không nhập gói được.
        let (status, _) =
            call(&app, "POST", "/packs", "north-admin", Some(json!({"pack": {}}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lan_sua_cung_phien_ban_chi_mot_lan_qua() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let uri = format!("/api/v1/tax/profiles/{}", tree.north.as_uuid());
        let first = json!({"jurisdiction": "VN", "regime": "household"});
        let (status, body) = call(
            &app,
            "PUT",
            &format!("/profiles/{}", tree.north.as_uuid()),
            "north-admin",
            Some(first),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for round in 0..3 {
            let read = app.get(&uri).token("north-admin").send().await.unwrap();
            let etag = read.header("etag").to_owned();
            // Hai lần sửa cùng `If-Match`. Trước đây so phiên bản không khoá: Postgres cho cả hai
            // cùng qua, bản sau đè mất bản trước.
            let put = |regime: &'static str| {
                let etag = etag.clone();
                let app = &app;
                let uri = &uri;
                async move {
                    app.request(Method::PUT, uri)
                        .token("north-admin")
                        .header("If-Match", &etag)
                        .json(json!({"jurisdiction": "VN", "regime": regime}))
                        .send()
                        .await
                        .unwrap()
                        .status_code()
                }
            };
            let (one, two) = tokio::join!(put("vat_credit"), put("household"));
            let mut statuses = [one, two];
            statuses.sort();
            assert_eq!(
                statuses,
                [StatusCode::OK, StatusCode::PRECONDITION_FAILED],
                "round {round}"
            );
        }
    })
    .await
    .unwrap();
}

/// Ngày thuế theo giờ Việt Nam, không theo UTC (LG-2): 00:00–07:00 giờ Việt Nam ngày 01/01/2027 là
/// 17:00–24:00 UTC ngày 31/12/2026 — vẫn phải ra ngày 01/01/2027 và thuế suất 10%.
#[tokio::test]
async fn ngay_thue_theo_gio_viet_nam_o_ranh_gioi_het_giam_thue() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let (status, body) =
            call(&app, "PUT", &format!("/profiles/{}", tree.root.as_uuid()), "ops", Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let at = |text: &str| Timestamp::parse_rfc3339(text).unwrap();
        let cases = [
            // 23:30 giờ Việt Nam ngày 31/12/2026: còn 8%.
            ("2026-12-31T16:30:00Z", Date::new(2026, 12, 31).unwrap(), "8"),
            // 23:59:59 giờ Việt Nam ngày 31/12/2026: giây cuối còn 8%.
            ("2026-12-31T16:59:59Z", Date::new(2026, 12, 31).unwrap(), "8"),
            // 00:00 giờ Việt Nam ngày 01/01/2027 (17:00 UTC ngày 31/12): hết giảm thuế.
            ("2026-12-31T17:00:00Z", Date::new(2027, 1, 1).unwrap(), "10"),
            // 00:30 và 06:59 giờ Việt Nam ngày 01/01/2027: vẫn ngày 31/12 theo UTC.
            ("2026-12-31T17:30:00Z", Date::new(2027, 1, 1).unwrap(), "10"),
            ("2026-12-31T23:59:00Z", Date::new(2027, 1, 1).unwrap(), "10"),
        ];
        for (instant, expected, rate) in cases {
            let day = engine.tax_date(&tenant, tree.store, at(instant)).await.unwrap();
            assert_eq!(day, expected, "{instant}");
            let quoted = quote(
                &app,
                "ops",
                json!({"jurisdiction": "VN", "tax_point": day, "price_mode": "exclusive", "currency": "VND",
                       "lines": [line("a", "vat.standard_reducible", 100_000)]}),
            )
            .await;
            assert_eq!(quoted["totals"][0]["rate_percent"].as_str(), Some(rate), "{instant}: {quoted}");
        }
        // Nút không có hồ sơ thuế, không có `organizations`: ngày UTC.
        let outside = OrgId::from_uuid(uuid::Uuid::now_v7());
        let day = engine.tax_date(&tenant, outside, at("2026-12-31T17:30:00Z")).await.unwrap();
        assert_eq!(day, Date::new(2026, 12, 31).unwrap());
    })
    .await
    .unwrap();
}

/// Có huỷ được hoá đơn điện tử đã gửi cơ quan thuế không (LG-9): theo vùng thuế của hồ sơ gần nhất và ngày —
/// trước 01/6/2025 được, từ đó Việt Nam cấm; nút không có hồ sơ thuế thì không cấm; nút con kế thừa hồ sơ.
#[tokio::test]
async fn huy_hoa_don_dien_tu_theo_vung_thue_va_ngay() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let profile = json!({"jurisdiction": "VN", "regime": "vat_credit"});
        let (status, body) =
            call(&app, "PUT", &format!("/profiles/{}", tree.north.as_uuid()), "ops", Some(profile))
                .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let before = Date::new(2025, 5, 31).unwrap();
        let after = Date::new(2025, 6, 1).unwrap();
        assert_eq!(
            engine.einvoice_cancel_forbidden(&tenant, tree.store, before).await.unwrap(),
            None
        );
        let basis = engine.einvoice_cancel_forbidden(&tenant, tree.store, after).await.unwrap();
        assert!(basis.is_some_and(|basis| basis.contains("70/2025")));
        // Từ 01/7/2026 TT 91/2026 Điều 10 khoản 1 (gồm cả hoá đơn đã cấp mã chưa gửi người mua): vẫn cấm, căn cứ mới.
        for on in [Date::new(2026, 6, 30).unwrap(), Date::new(2026, 7, 1).unwrap()] {
            let basis = engine.einvoice_cancel_forbidden(&tenant, tree.store, on).await.unwrap();
            let basis = basis.unwrap_or_default();
            let circular =
                basis.contains("Circular 91/2026/TT-BTC") && basis.contains("Article 10 clause 1");
            assert_eq!(circular, on >= Date::new(2026, 7, 1).unwrap(), "{on}: {basis}");
            assert!(!basis.is_empty(), "{on}");
        }
        // Nhánh không có hồ sơ thuế: không cấm.
        assert_eq!(
            engine.einvoice_cancel_forbidden(&tenant, tree.south, after).await.unwrap(),
            None
        );
    })
    .await
    .unwrap();
}

/// Gói `vn` theo NĐ 68/2026 (LG-7): hộ kinh doanh doanh thu dưới 500 triệu đ / năm không bắt buộc hoá đơn điện tử
/// (từ 05/3/2026); từ 1 tỷ, bán tại quầy dùng hoá đơn máy tính tiền; người bán không theo phương pháp khấu trừ lập
/// hoá đơn bán hàng; người bán khấu trừ tự chọn; không hồ sơ thuế thì không có lời khuyên.
#[tokio::test]
async fn loi_khuyen_hoa_don_theo_nghi_dinh_68() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let profile = |regime: &str, revenue: i64| {
            json!({"jurisdiction": "VN", "tax_code": "0101234567", "regime": regime, "business_lines": ["goods"],
                   "annual_revenue": {"amount": revenue.to_string(), "currency": "VND"}})
        };
        let put = async |org: OrgId, body: Value| {
            let uri = format!("/profiles/{}", org.as_uuid());
            let (status, saved) = call(&app, "PUT", &uri, "ops", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
        };
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let day = |y, m, d| Date::new(y, m, d).unwrap();
        let advice = async |org: OrgId, on: Date, counter: bool| {
            engine.invoice_advice(&tenant, org, on, counter).await.unwrap()
        };
        assert_eq!(advice(tree.south, day(2026, 6, 1), false).await, None);

        put(tree.north, profile("household", 300_000_000)).await;
        let small = advice(tree.store, day(2026, 6, 1), false).await.unwrap();
        assert!(!small.einvoice_required, "{small:?}");
        assert!(small.legal_basis.iter().any(|basis| basis.contains("68/2026")), "{small:?}");
        assert_eq!(small.kind.as_deref(), Some("sales_invoice"));
        // Trước ngày nghị định có hiệu lực: chưa có ngưỡng.
        assert!(advice(tree.store, day(2026, 3, 4), false).await.unwrap().einvoice_required);

        put(tree.north, profile("household", 1_500_000_000)).await;
        let large = advice(tree.store, day(2026, 6, 1), true).await.unwrap();
        assert!(large.einvoice_required);
        assert_eq!(large.kind.as_deref(), Some("cash_register_invoice"));

        put(tree.south, profile("vat_credit", 300_000_000)).await;
        let company = advice(tree.south, day(2026, 6, 1), false).await.unwrap();
        assert!(company.einvoice_required);
        assert_eq!(company.kind, None);
        // Người bán không chịu thuế: hoá đơn bán hàng, không để `orders` rơi về hoá đơn GTGT mặc định.
        put(tree.south, profile("exempt", 300_000_000)).await;
        let exempt = advice(tree.south, day(2026, 6, 1), false).await.unwrap();
        assert_eq!(exempt.kind.as_deref(), Some("sales_invoice"), "{exempt:?}");
        // Ngưỡng không chịu thuế là dữ liệu có ngày hiệu lực, đọc được qua `/rules`.
        let (_, rules) = call(&app, "GET", "/rules", "ops", None).await;
        assert!(rules.to_string().contains("household.tax_free_revenue"), "{rules}");
    })
    .await
    .unwrap();
}

/// Tên pháp lý của hồ sơ thuế: cắt khoảng trắng hai đầu, chỉ khoảng trắng thì như không khai, tối đa 200
/// ký tự (đếm ký tự, không đếm byte — tên tiếng Việt có dấu).
#[tokio::test]
async fn ten_phap_ly_cat_khoang_trang_va_toi_da_200_ky_tu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let uri = format!("/profiles/{}", tree.root.as_uuid());
        let put = |legal_name: Value| {
            json!({"jurisdiction": "VN", "regime": "vat_credit", "legal_name": legal_name})
        };
        let (status, body) = call(&app, "PUT", &uri, "ops", Some(put(json!("  Công ty Ánh Dương  ")))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["legal_name"], "Công ty Ánh Dương");

        let (status, body) = call(&app, "PUT", &uri, "ops", Some(put(json!("   ")))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["data"]["legal_name"].is_null(), "{body}");

        // 200 ký tự có dấu (400 byte) vẫn hợp lệ; 201 thì bị từ chối ở đúng trường.
        let longest = "Đ".repeat(200);
        let (status, body) = call(&app, "PUT", &uri, "ops", Some(put(json!(longest)))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["legal_name"], longest.as_str());
        let (status, body) =
            call(&app, "PUT", &uri, "ops", Some(put(json!("Đ".repeat(201))))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "legal_name", "{body}");
    })
    .await
    .unwrap();
}

/// `autoxide doctor`: gói "vn" khai múi giờ cho vùng VN; nhập thêm một vùng không khai múi giờ thì kiểm tra
/// `tax_time_zones` cảnh báo đúng vùng đó.
#[tokio::test]
async fn doctor_bao_vung_thue_thieu_mui_gio() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let time_zones = async || {
            let checks = app.modules().checks();
            let (_, check) = checks
                .iter()
                .find(|(module, check)| *module == "tax" && check.name == "tax_time_zones")
                .unwrap();
            check.run().await
        };
        let finding = time_zones().await;
        assert_eq!(finding.status, autoxide_kernel::doctor::Status::Ok, "{finding:?}");

        let mut pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        pack["version"] = json!(pack["version"].as_i64().unwrap() + 1);
        pack["jurisdictions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"code": "XX", "name": "Test land", "default_currency": "VND"}));
        let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let finding = time_zones().await;
        assert_eq!(finding.status, autoxide_kernel::doctor::Status::Warning, "{finding:?}");
        assert!(finding.message.contains(": XX."), "{finding:?}");
    })
    .await
    .unwrap();
}

/// Báo giá thuế cho một nút bán: người gọi phải có `tax.read` ở chính nút đó (REST và tool MCP cùng kiểm);
/// nút ngoài phạm vi, hay nút gốc mặc định khi không nêu người bán, bị từ chối.
#[tokio::test]
async fn bao_gia_cho_nut_ban_ngoai_pham_vi_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let body = |seller: Option<OrgId>| {
            let mut body = json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "exclusive",
                                  "currency": "VND", "lines": [line("a", "vat.standard", 100_000)]});
            if let Some(seller) = seller {
                body["seller_org_id"] = json!(seller.as_uuid());
            }
            body
        };
        let inside = quote(&app, "north-admin", body(Some(tree.store))).await;
        assert_eq!(amount(&inside["tax"]), 10_000);
        for seller in [Some(tree.south), None] {
            let (status, refused) = call(&app, "POST", "/quote", "north-admin", Some(body(seller))).await;
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
                "{seller:?} {refused}"
            );
        }
    })
    .await
    .unwrap();
}

/// Một chứng từ có từ 1 tới 1000 dòng; ngoài khoảng đó báo lỗi ở trường `lines`.
#[tokio::test]
async fn bao_gia_tu_1_toi_1000_dong() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = |count: usize| {
            let lines: Vec<Value> =
                (0..count).map(|index| line(&format!("l{index}"), "vat.standard", 1_000)).collect();
            json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "exclusive",
                   "currency": "VND", "lines": lines})
        };
        let most = quote(&app, "ops", body(1000)).await;
        assert_eq!(amount(&most["tax"]), 100_000);
        for count in [0, 1001] {
            let (status, refused) = call(&app, "POST", "/quote", "ops", Some(body(count))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{count}: {refused}");
            assert_eq!(refused["errors"][0]["field"], "lines", "{count}: {refused}");
        }
    })
    .await
    .unwrap();
}

/// Chế độ thuế của người bán quyết định thuế trên dòng (issue #658): `exempt` (không chịu thuế) không có thuế
/// nào; `vat_direct` / `household` bỏ GTGT nhưng giữ thuế khác (TTĐB); `vat_credit` giữ cả chuỗi. Bản chụp ghi
/// phiên bản gói của đúng vùng thuế đã dùng.
#[tokio::test]
async fn bao_gia_theo_che_do_thue_cua_nguoi_ban_va_phien_ban_goi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        let uri = format!("/profiles/{}", tree.root.as_uuid());
        let body = json!({"jurisdiction": "VN", "tax_point": "2026-06-01", "price_mode": "exclusive",
                          "currency": "VND", "lines": [line("beer", "excise.beer", 100_000), line("a", "vat.standard", 100_000)]});
        let kinds = |quoted: &Value| -> Vec<Vec<String>> {
            quoted["lines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|found| {
                    found["taxes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|tax| tax["tax_kind"].as_str().unwrap().to_owned())
                        .collect()
                })
                .collect()
        };
        let profile = async |regime: &str| {
            let (status, saved) =
                call(&app, "PUT", &uri, "ops", Some(json!({"jurisdiction": "VN", "regime": regime}))).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
        };

        profile("exempt").await;
        let exempt = quote(&app, "ops", body.clone()).await;
        assert_eq!(kinds(&exempt), [Vec::<String>::new(), Vec::new()], "{exempt}");
        assert_eq!((amount(&exempt["tax"]), amount(&exempt["gross"])), (0, 200_000));
        assert_eq!(exempt["invoice_type"], "sales_invoice");
        assert_eq!(exempt["snapshot"]["rates"], json!([]));

        profile("vat_direct").await;
        let direct = quote(&app, "ops", body.clone()).await;
        assert_eq!(kinds(&direct), [vec!["excise".to_owned()], Vec::new()], "{direct}");
        assert_eq!(amount(&direct["tax"]), 65_000);

        profile("vat_credit").await;
        let credit = quote(&app, "ops", body).await;
        assert_eq!(kinds(&credit), [vec!["excise".to_owned(), "vat".to_owned()], vec!["vat".to_owned()]]);
        assert_eq!(credit["invoice_type"], "vat_invoice");
        assert_eq!(credit["snapshot"]["pack_version"], pack["version"], "{credit}");
        assert_eq!(credit["snapshot"]["regime"], "vat_credit");
    })
    .await
    .unwrap();
}

/// Ngưỡng khấu trừ thay (nếu gói đặt): số tiền dưới ngưỡng thì không khấu trừ; đúng bằng ngưỡng trở lên thì
/// khấu trừ đủ.
#[tokio::test]
async fn khau_tru_thay_duoi_nguong_thi_khong_khau_tru() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        pack["version"] = json!(pack["version"].as_i64().unwrap() + 1);
        for found in pack["withholding_rates"].as_array_mut().unwrap() {
            found["threshold"] = json!({"amount": "100000000", "currency": "VND"});
        }
        let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let withheld = async |amount_minor: i64| -> Vec<(String, i64)> {
            let body = json!({"jurisdiction": "VN", "on": "2026-03-01", "payer_kind": "marketplace",
                              "payee_regime": "household", "business_line": "goods",
                              "amount": {"amount": amount_minor.to_string(), "currency": "VND"}});
            let (status, answer) = call(&app, "POST", "/withholding", "ops", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            answer["data"]["components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| (part["tax_kind"].as_str().unwrap().to_owned(), amount(part)))
                .collect()
        };
        assert!(withheld(99_999_999).await.is_empty());
        assert_eq!(
            withheld(100_000_000).await,
            [("pit".to_owned(), 500_000), ("vat".to_owned(), 1_000_000)]
        );
        assert_eq!(
            withheld(200_000_000).await,
            [("pit".to_owned(), 1_000_000), ("vat".to_owned(), 2_000_000)]
        );
    })
    .await
    .unwrap();
}

/// Ngưỡng doanh thu của hai quy tắc hoá đơn (gói `vn`, NĐ 68/2026 sửa bởi NĐ 141/2026): từ 1 tỷ đ trở xuống (gồm
/// đúng 1 tỷ) thì không bắt buộc hoá đơn điện tử; trên 1 tỷ đ thì bắt buộc, và hộ kinh doanh bán tại quầy dùng máy
/// tính tiền; chỉ chế độ quy tắc nêu mới chịu; doanh thu khai bằng tiền khác thì không so với ngưỡng (coi như chưa
/// khai: bắt buộc hoá đơn điện tử, không bắt máy tính tiền).
#[tokio::test]
async fn nguong_hoa_don_dung_bien_che_do_va_tien_te() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let engine = app.api::<dyn crate::api::TaxEngine>().unwrap();
        let tenant = app.default_tenant();
        let on = Date::new(2026, 6, 1).unwrap();
        let uri = format!("/profiles/{}", tree.north.as_uuid());
        let set = async |regime: &str, revenue: &str, currency: &str| {
            let body = json!({"jurisdiction": "VN", "regime": regime,
                              "annual_revenue": {"amount": revenue, "currency": currency}});
            let (status, saved) = call(&app, "PUT", &uri, "ops", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{saved}");
        };
        let register = async || engine.invoice_requirements(&tenant, tree.store, on).await.unwrap();
        let advice = async |counter: bool| {
            engine.invoice_advice(&tenant, tree.store, on, counter).await.unwrap().unwrap()
        };

        set("household", "1000000000", "VND").await;
        assert!(!advice(false).await.einvoice_required);
        assert!(!register().await.cash_register_required);
        // Bán tại quầy mà không phải dùng máy tính tiền: không có loại hoá đơn bắt buộc.
        assert_eq!(advice(true).await.kind, None);
        set("household", "1000000001", "VND").await;
        assert!(advice(false).await.einvoice_required);
        let needs = register().await;
        assert!(needs.cash_register_required);
        assert!(needs.legal_basis.is_some_and(|basis| basis.contains("141/2026")));

        set("vat_credit", "1500000000", "VND").await;
        assert!(!register().await.cash_register_required);
        assert_eq!(advice(true).await.kind, None);

        set("household", "100", "USD").await;
        assert!(advice(false).await.einvoice_required);
        set("household", "2000000000", "USD").await;
        assert!(!register().await.cash_register_required);
    })
    .await
    .unwrap();
}
