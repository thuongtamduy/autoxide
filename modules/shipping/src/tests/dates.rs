//! Ngày giao dự kiến và ước tính công khai (bước 44 mục 6, 7, 9): lịch giao với ngày nghỉ và giờ
//! chốt riêng, `eta` trong báo giá, giờ sẵn sàng và hạn giữ hàng của nhận tại cửa hàng, ước tính
//! công khai bằng đúng báo giá của giỏ một dòng. Cả SQLite và Postgres.

use autoxide_catalog::api::testing::FakeCatalog;
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::{Date, Timestamp};

use autoxide_catalog::api::Catalog;
use autoxide_kernel::tenancy::OrgId;

use super::rates::{Tree, method, rates, zone};
use super::*;

fn vnd(amount: i64) -> Value {
    json!({"amount": amount.to_string(), "currency": "VND"})
}

/// Catalog giả: một biến thể 300 g của cửa hàng `org` (SKU `TEE-1`), giá 200 000đ.
fn tee_shop(org: OrgId) -> FakeCatalog {
    let catalog = FakeCatalog::new();
    let id = Uuid::from_u128(0xA1);
    let mut variant = autoxide_catalog::api::testing::variant(id, org);
    variant.product_id = Uuid::from_u128(0xB1);
    variant.sku = "TEE-1".to_owned();
    variant.name = "Ao".to_owned();
    variant.weight_grams = Some(300);
    catalog.insert_variant(variant);
    catalog.set_price(
        id,
        autoxide_kernel::money::Money::new(200_000, autoxide_kernel::money::Currency::VND),
    );
    catalog
}

/// Cửa hàng có catalog giả, phương thức "standard" 20 000đ toàn quốc, giao 1–2 ngày, miễn phí từ
/// 300 000đ, gắn lịch có giờ chốt 11:00 và cả tuần làm việc.
async fn dated_shop(test: &TestDatabase) -> (TestApp, Tree, String, String) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { chain: org(), a: org(), b: org() };
    let staff = ["shipping.settings.manage", "shipping.read", "shipping.carriers.manage"]
        .map(|name| (name, autoxide_kernel::access::Scope::Tenant));
    let app = TestApp::builder(test)
        .member(
            "boss",
            1,
            autoxide_kernel::tenancy::root_of(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT),
            &staff,
        )
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .provide::<dyn Catalog>(Arc::new(tee_shop(tree.a)))
        .module(crate::module())
        .build()
        .await
        .unwrap();
    super::rates::insert_tree(&app, &tree).await;
    let body = json!({"org_id": tree.chain.as_uuid(), "name": "Kho", "working_days": [1, 2, 3, 4, 5, 6, 7]});
    let (status, calendar) = call(&app, "POST", "/calendars", "boss", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{calendar}");
    let calendar = calendar["data"]["id"].as_str().unwrap().to_owned();
    let all = zone(&app, "boss", tree.chain, "VN", json!([{"country": "VN"}])).await;
    let id = method(
        &app,
        "boss",
        tree.chain,
        "standard",
        json!({"free_over": vnd(300_000), "estimated_days": {"min": 1, "max": 2},
               "calendar_id": calendar, "cutoff_minute": 1439}),
    )
    .await;
    rates(
        &app,
        "boss",
        &id,
        json!([{"zone_id": all, "min_weight_grams": 0, "amount": vnd(20_000)}]),
    )
    .await;
    (app, tree, id, calendar)
}

#[tokio::test]
async fn ngay_giao_theo_lich_va_ngay_nghi() {
    TestDatabase::run(async |test| {
        let (app, tree, _, calendar) = dated_shop(test).await;
        let tz = autoxide_kernel::time::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
        let today = Timestamp::now().date_in(&tz);
        let body = json!({"org_id": tree.a.as_uuid(),
            "destination": {"country": "VN", "province_code": "01", "commune_code": "00004", "line": "1"},
            "items": [{"variant_id": Uuid::now_v7(), "quantity": 1, "weight_grams": 300}], "order_value": vnd(1)});
        let (_, quote) = call(&app, "POST", "/quote", "boss", Some(body.clone())).await;
        let eta = &quote["data"]["options"][0]["eta"];
        assert_eq!(eta["time_zone"], "Asia/Ho_Chi_Minh", "{quote}");
        let earliest: Date = serde_json::from_value(eta["earliest_date"].clone()).unwrap();
        assert!(earliest > today && earliest <= today.checked_add_days(2).unwrap(), "{eta}");
        // Ngày mai nghỉ: ngày giao sớm nhất lùi qua ngày nghỉ.
        let tomorrow = today.succ().unwrap();
        let (status, _) = call(
            &app,
            "PUT",
            &format!("/calendars/{calendar}/days/{tomorrow}"),
            "boss",
            Some(json!({"kind": "closed", "note": "Nghi le"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, quote) = call(&app, "POST", "/quote", "boss", Some(body)).await;
        let later: Date =
            serde_json::from_value(quote["data"]["options"][0]["eta"]["earliest_date"].clone()).unwrap();
        assert!(later > tomorrow, "{quote}");
        let (_, detail) = call(&app, "GET", &format!("/calendars/{calendar}"), "boss", None).await;
        assert_eq!(detail["data"]["days"][0]["kind"], "closed");
        assert_eq!(detail["data"]["working_days"], json!([1, 2, 3, 4, 5, 6, 7]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn uoc_tinh_cong_khai_bang_bao_gia_mot_dong() {
    TestDatabase::run(async |test| {
        let (app, tree, _, _) = dated_shop(test).await;
        let variant = Uuid::from_u128(0xA1);
        let answer = app
            .get(&format!("/api/v1/shipping/public/estimate?variant_id={variant}&province_code=79&locale=vi"))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.header("cache-control").contains("max-age"));
        let estimate = answer.json();
        assert_eq!(estimate["data"]["estimate"], true);
        let option = &estimate["data"]["options"][0];
        assert_eq!(option["amount"]["amount"], "20000", "one item of 200 000 is under the free threshold");
        assert_eq!(option["free_over"]["amount"], "300000");
        // Hai món: 400 000 ≥ ngưỡng → miễn phí, như báo giá của giỏ.
        let answer = app
            .get(&format!("/api/v1/shipping/public/estimate?variant_id={variant}&quantity=2&province_code=79"))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["options"][0]["amount"]["amount"], "0");
        // Bằng đúng báo giá của giỏ một dòng cùng tỉnh.
        let body = json!({"org_id": tree.a.as_uuid(),
            "destination": {"country": "VN", "province_code": "79", "commune_code": "26734", "line": "1"},
            "items": [{"variant_id": variant, "quantity": 1, "weight_grams": 300}], "order_value": vnd(200_000)});
        let (_, quote) = call(&app, "POST", "/quote", "boss", Some(body)).await;
        assert_eq!(quote["data"]["options"][0]["amount"], option["amount"]);
        assert_eq!(quote["data"]["options"][0]["eta"], option["eta"]);
        // Biến thể không có.
        let answer = app
            .get(&format!("/api/v1/shipping/public/estimate?variant_id={}&province_code=79", Uuid::now_v7()))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_tai_cua_hang_gio_san_sang_va_han_giu() {
    TestDatabase::run(async |test| {
        let (app, tree, _, calendar) = dated_shop(test).await;
        let id = method(
            &app,
            "boss",
            tree.chain,
            "pickup",
            json!({"kind": "pickup", "hold_days": 3, "calendar_id": calendar}),
        )
        .await;
        let points = json!({"pickup_points": [{"org_id": tree.a.as_uuid(), "prep_hours": 2}]});
        call(&app, "PUT", &format!("/methods/{id}/pickup-points"), "boss", Some(points)).await;
        let body = json!({"org_id": tree.a.as_uuid(), "items": [{"variant_id": Uuid::now_v7(), "quantity": 1}],
                          "order_value": vnd(1)});
        let (_, quote) = call(&app, "POST", "/quote", "boss", Some(body)).await;
        let option = &quote["data"]["options"][0];
        assert_eq!(option["kind"], "pickup", "{quote}");
        assert_eq!(option["hold_days"], 3);
        let ready: Timestamp = serde_json::from_value(option["ready_at"].clone()).unwrap();
        assert!(ready >= Timestamp::now() + Duration::from_mins(119), "{option}");
    })
    .await
    .unwrap();
}

/// Ước tính công khai chỉ tính cho cửa hàng bán sản phẩm (nút của sản phẩm hay nút con của nó): `org_id` của
/// tổ chức khác (cửa hàng bên cạnh, nút cha) không lộ phương thức và giá của tổ chức đó.
#[tokio::test]
async fn uoc_tinh_cong_khai_khong_lo_to_chuc_khac() {
    TestDatabase::run(async |test| {
        let (app, tree, _, _) = dated_shop(test).await;
        let variant = Uuid::from_u128(0xA1);
        let ask = |org: OrgId| {
            app.get(&format!(
                "/api/v1/shipping/public/estimate?variant_id={variant}&province_code=79&org_id={}",
                org.as_uuid()
            ))
            .unchecked()
            .send()
        };
        assert_eq!(ask(tree.a).await.unwrap().status_code(), StatusCode::OK);
        // Cửa hàng con của nút sản phẩm (website của chuỗi bán ở một cửa hàng): được.
        let store = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        autoxide_kernel::tenancy::OrgTree::insert(
            &write,
            autoxide_kernel::unstable::tenancy::DEFAULT_TENANT,
            store,
            tree.a,
            8,
        )
        .await
        .unwrap();
        write.commit().await.unwrap();
        assert_eq!(ask(store).await.unwrap().status_code(), StatusCode::OK);
        for other in [tree.b, tree.chain, OrgId::from_uuid(Uuid::now_v7())] {
            let answer = ask(other).await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
            assert_eq!(answer.json()["code"], "shipping.variant_not_for_sale");
        }
    })
    .await
    .unwrap();
}

/// Ước tính công khai (không đăng nhập) không biến thành đường gọi API báo giá của hãng không giới hạn bằng tài
/// khoản của khách: cùng câu hỏi dùng lại giá vừa hỏi, và mỗi client chỉ được vài lần hỏi hãng mỗi phút — quá thì
/// phương thức của hãng báo không có, phương thức bảng giá vẫn trả.
#[tokio::test]
async fn uoc_tinh_cong_khai_khong_goi_hang_tuy_y() {
    TestDatabase::run(async |test| {
        let (app, tree, _, _) = dated_shop(test).await;
        let counting = Arc::new(super::CountingCarrier::new("count", true));
        app.api::<dyn crate::api::CarrierRegistry>().unwrap().register(counting.clone()).unwrap();
        let body = json!({"org_id": tree.chain.as_uuid(), "carrier_code": "count", "name": "Count",
                          "credentials": {"token": "t", "webhook_secret": "s"}});
        let (status, account) = call(&app, "POST", "/carrier-accounts", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{account}");
        method(
            &app,
            "boss",
            tree.chain,
            "express",
            json!({"kind": "carrier", "carrier_account_id": account["data"]["id"], "service_code": "standard"}),
        )
        .await;
        let variant = Uuid::from_u128(0xA1);
        let ask = |quantity: i64| {
            app.get(&format!(
                "/api/v1/shipping/public/estimate?variant_id={variant}&province_code=79&quantity={quantity}"
            ))
            .send()
        };
        let quoted = || counting.quoted.load(std::sync::atomic::Ordering::SeqCst);
        let first = ask(1).await.unwrap().json();
        assert!(first["data"]["options"].as_array().unwrap().iter().any(|o| o["method_code"] == "express"), "{first}");
        ask(1).await.unwrap();
        assert_eq!(quoted(), 1, "the same question reuses the carrier's answer");
        for quantity in 2..=100 {
            ask(quantity).await.unwrap();
        }
        assert!(quoted() <= 30, "{} carrier calls from one client", quoted());
        let last = ask(500).await.unwrap();
        assert_eq!(last.header("cache-control"), "public, max-age=0", "a busy answer is not cached");
        let last = last.json();
        let options = last["data"]["options"].as_array().unwrap();
        assert!(options.iter().any(|o| o["method_code"] == "standard"), "{last}");
        assert_eq!(last["data"]["unavailable"][0]["reason_code"], "shipping.estimate_busy", "{last}");
        // Báo giá lúc đặt hàng không bị giới hạn này: vẫn hỏi hãng.
        let before = quoted();
        let body = json!({"org_id": tree.a.as_uuid(),
            "destination": {"country": "VN", "province_code": "79", "commune_code": "26734", "line": "1"},
            "items": [{"variant_id": variant, "quantity": 777, "weight_grams": 300}], "order_value": vnd(1)});
        let (status, quote) = call(&app, "POST", "/quote", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{quote}");
        assert_eq!(quoted(), before + 1, "{quote}");
    })
    .await
    .unwrap();
}
