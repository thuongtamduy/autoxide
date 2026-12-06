//! Cài đặt kế thừa theo cây (bước 34 mục 4): nút gần nhất có đặt thắng, xoá thì kế thừa lại, giá
//! trị sai bị từ chối, người ở nhánh khác không đặt được. Chạy trên SQLite và Postgres.

use super::*;

const WRITE: &str = "organizations.settings.write";

fn settings_of<'a>(body: &'a Value, key: &str) -> &'a Value {
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["key"] == key)
        .unwrap_or_else(|| panic!("không có {key}: {body}"))
}

async fn put(app: &TestApp, who: &str, unit: &str, key: &str, value: Value) -> (StatusCode, Value) {
    let uri = format!("/units/{unit}/settings/{key}");
    call(app, "PUT", &uri, who, Some(json!({"value": value}))).await
}

async fn at(app: &TestApp, unit: &str) -> Value {
    expect(app, "GET", &format!("/units/{unit}/settings"), "admin", None, StatusCode::OK).await
}

#[tokio::test]
async fn cai_dat_ke_thua_theo_cay() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;

        let catalog = expect(&app, "GET", "/settings", "admin", None, StatusCode::OK).await;
        let keys: Vec<&str> = catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "organizations.brand_icon",
                "organizations.brand_logo",
                "organizations.brand_name",
                "organizations.contact_email",
                "organizations.contact_phone",
                "organizations.currency",
                "organizations.language",
                "organizations.languages",
                "organizations.social_links",
                "organizations.timezone"
            ]
        );
        // Mỗi cài đặt nói dạng giá trị (JSON Schema) để giao diện dựng ô nhập đúng loại.
        let types: Vec<&str> = catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["schema"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            types,
            [
                "string", "string", "string", "string", "string", "string", "string", "array",
                "array", "string"
            ]
        );
        assert_eq!(catalog["data"][6]["schema"]["enum"], json!(["en", "vi"]));

        // Chưa ai đặt: mặc định, không có nút nguồn.
        let fresh = at(&app, &tree.s1).await;
        let zone = settings_of(&fresh, "organizations.timezone");
        assert_eq!(
            (zone["value"].as_str(), zone["inherited"].as_bool()),
            (Some("UTC"), Some(true))
        );
        assert_eq!(zone["source_unit_id"], Value::Null);
        assert_eq!(settings_of(&fresh, "organizations.currency")["value"], Value::Null);

        // Gốc dùng VND, vùng R1 dùng USD: S1 (dưới R1) theo R1, R2 theo gốc.
        let (status, body) =
            put(&app, "admin", &root(), "organizations.currency", json!("vnd")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["value"], "VND", "giá trị được chuẩn hoá");
        assert_eq!(body["data"]["inherited"], false);
        put(&app, "admin", &tree.r1, "organizations.currency", json!("USD")).await;
        let s1 = at(&app, &tree.s1).await;
        let currency = settings_of(&s1, "organizations.currency");
        assert_eq!(currency["value"], "USD");
        assert_eq!(currency["source_unit_id"], tree.r1.as_str());
        assert_eq!(currency["inherited"], true);
        let r2 = at(&app, &tree.r2).await;
        assert_eq!(settings_of(&r2, "organizations.currency")["source_unit_id"], root().as_str());

        // S1 tự đặt múi giờ: của riêng nó, không kế thừa.
        let (status, body) =
            put(&app, "admin", &tree.s1, "organizations.timezone", json!("Asia/Ho_Chi_Minh")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["source_unit_id"], tree.s1.as_str());
        assert_eq!(body["data"]["inherited"], false);

        // Xoá cài đặt của R1: S1 quay về VND của gốc. Xoá lần nữa không đổi gì.
        let uri = format!("/units/{}/settings/organizations.currency", tree.r1);
        for _ in 0..2 {
            let cleared = expect(&app, "DELETE", &uri, "admin", None, StatusCode::OK).await;
            assert_eq!(cleared["data"]["value"], "VND");
            assert_eq!(cleared["data"]["inherited"], true);
        }
        let s1 = at(&app, &tree.s1).await;
        assert_eq!(settings_of(&s1, "organizations.currency")["value"], "VND");

        // Qua MCP: cùng service.
        let client = app.mcp("admin").await.unwrap();
        let listed = client
            .call_tool(tool("organizations.get_settings", json!({"id": tree.s1})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let zone = listed["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|setting| setting["key"] == "organizations.timezone")
            .unwrap()
            .clone();
        assert_eq!(zone["value"], "Asia/Ho_Chi_Minh");
        let set = client
            .call_tool(tool(
                "organizations.set_setting",
                json!({"id": tree.s1, "key": "organizations.language", "value": "vi"}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(set["data"]["value"], "vi");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cai_dat_sai_va_ngoai_pham_vi_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app =
            build(test, |builder| builder.user("reader", 2, &["organizations.units.read"])).await;
        let tree = tree(&app).await;

        let (status, problem) =
            put(&app, "admin", &tree.s1, "organizations.timezone", json!("Mars/Olympus")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "organizations.setting_invalid");
        let (status, problem) =
            put(&app, "admin", &tree.s1, "organizations.currency", json!(42)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("organizations.setting_invalid"))
        );
        let (status, problem) = put(&app, "admin", &tree.s1, "shop.colour", json!("red")).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("organizations.setting_unknown")),
            "{problem}"
        );
        let (status, problem) =
            put(&app, "reader", &tree.s1, "organizations.timezone", json!("UTC")).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied")),
            "{problem}"
        );
        // Đọc được cài đặt thì cần quyền đọc nút.
        expect(
            &app,
            "GET",
            &format!("/units/{}/settings", tree.s1),
            "reader",
            None,
            StatusCode::OK,
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_dat_cai_dat_ngoai_nhanh_va_nut_khoa() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        // Người quản lý vùng R2: đọc toàn khách, chỉ đặt cài đặt trong nhánh R2.
        let r2 = org(&tree.r2);
        let manager = autoxide_kernel::access::Principal::with_grants(
            Uuid::from_u128(7),
            [
                (
                    "organizations.units.read".to_owned(),
                    autoxide_kernel::access::Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant),
                ),
                (WRITE.to_owned(), autoxide_kernel::access::Grant::new(r2, Scope::Subtree)),
            ],
        );
        // Dựng app thứ hai trên CÙNG database: membership cần ID của R2, có sau khi dựng cây.
        let app = build(test, move |builder| builder.principal("south", manager)).await;

        let (status, body) =
            put(&app, "south", &tree.r2, "organizations.timezone", json!("Asia/Bangkok")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, problem) =
            put(&app, "south", &tree.s1, "organizations.timezone", json!("Asia/Bangkok")).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
            "{problem}"
        );

        // Nút tạm khoá: không đặt được, nhưng vẫn đọc được.
        let suspend = json!({"status": "suspended", "reason": "Audit"});
        let uri = format!("/units/{}/status", tree.r2);
        expect(&app, "POST", &uri, "admin", Some(suspend), StatusCode::OK).await;
        let (status, problem) =
            put(&app, "south", &tree.r2, "organizations.timezone", json!("UTC")).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{problem}"
        );
        let r2 = at(&app, &tree.r2).await;
        assert_eq!(settings_of(&r2, "organizations.timezone")["value"], "Asia/Bangkok");
    })
    .await
    .unwrap();
}

/// Thông tin cửa hàng công khai (bước 55): chuỗi đặt thương hiệu, cửa hàng ghi đè tên; cửa hàng
/// không đặt số điện thoại thì lấy của chuỗi; giờ mở cửa theo hồ sơ của nút; "đang mở cửa" có mặt
/// khi đã khai giờ.
#[tokio::test]
async fn thong_tin_cua_hang_ke_thua() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| {
            builder.user(
                "profiler",
                3,
                &["organizations.units.read", "organizations.profile.manage"],
            )
        })
        .await;
        let tree = tree(&app).await;
        let set = async |unit: &str, key: &str, value: Value| {
            let (status, body) = put(&app, "admin", unit, key, value).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        set(&tree.r1, "organizations.brand_name", json!("Chain")).await;
        set(&tree.r1, "organizations.contact_phone", json!("+84 28 1234 5678")).await;
        set(
            &tree.r1,
            "organizations.social_links",
            json!([{"network": "facebook", "url": "https://facebook.com/chain"}]),
        )
        .await;
        set(&tree.s1, "organizations.brand_name", json!("Chain — District 1")).await;
        set(&tree.s1, "organizations.timezone", json!("Asia/Ho_Chi_Minh")).await;
        let (status, body) =
            put(&app, "admin", &tree.s1, "organizations.contact_email", json!("nope")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let hours: Vec<Value> =
            (1..=7).map(|day| json!({"day": day, "opens": "00:00", "closes": "23:59"})).collect();
        expect(
            &app,
            "PATCH",
            &format!("/units/{}/public-profile", tree.s1),
            "profiler",
            Some(json!({"opening_hours": hours})),
            StatusCode::OK,
        )
        .await;

        let read = async |site: &str| {
            let answer = app
                .get(&format!("/api/v1/organizations/public/storefront?site={site}"))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.header("cache-control"), "public, max-age=60");
            answer.json()["data"].clone()
        };
        let store = read(&tree.s1).await;
        assert_eq!(store["brand"]["name"], "Chain — District 1");
        assert_eq!(store["brand"]["phone"], "+84 28 1234 5678", "lấy của chuỗi");
        assert_eq!(store["brand"]["social_links"][0]["network"], "facebook");
        assert_eq!(store["timezone"], "Asia/Ho_Chi_Minh");
        assert_eq!(store["location"]["unit_id"], tree.s1.as_str());
        assert!(store["open_now"].is_boolean());
        let other = read(&tree.r2).await;
        assert_eq!(other["brand"]["phone"], Value::Null, "nhánh khác không kế thừa của R1");
        assert_eq!(other["open_now"], Value::Null, "chưa khai giờ");
    })
    .await
    .unwrap();
}

/// Module giả khai một cài đặt nới kiểm soát (như `catalog.price_change_requires_second_person`).
struct Controls;

impl autoxide_kernel::module::Module for Controls {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("controls", "").org_settings([
            autoxide_kernel::unstable::tenancy::OrgSetting::new(
                "controls.second_person",
                "Two people.",
            )
            .with_default("false")
            .with_schema(r#"{"type":"boolean"}"#)
            .needs_step_up(),
        ])
    }
}

/// Cài đặt khai `needs_step_up` (nới kiểm soát hai người): phiên cũ bị đòi xác nhận lại, luật tự động không đổi được,
/// phiên mới và người gọi không gắn `StepUp` (API key) thì được; cài đặt thường không bị hỏi (bước 54 P5).
#[tokio::test]
async fn cai_dat_noi_kiem_soat_doi_xac_nhan_lai() {
    use autoxide_kernel::access::{AccessPath, Principal};
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let window = Duration::from_mins(15);
        let person = |stamp: Option<Timestamp>| {
            Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
                .with_step_up(StepUp::new(stamp, window))
        };
        let rule = Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        let app = build(test, |builder| {
            builder
                .module(Controls)
                .principal("stale", person(None))
                .principal("fresh", person(Some(Timestamp::now())))
                .principal("rule", rule)
        })
        .await;
        let key = "controls.second_person";
        let (status, body) = put(&app, "stale", &root(), key, json!(true)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{body}"
        );
        let uri = format!("/units/{}/settings/{key}", root());
        let (status, body) = call(&app, "DELETE", &uri, "stale", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        let (status, body) = put(&app, "rule", &root(), key, json!(false)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_not_automatable")),
            "{body}"
        );
        let (status, body) = put(&app, "fresh", &root(), key, json!(true)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = put(&app, "admin", &root(), key, json!(false)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Dời nhánh đổi giá trị kế thừa của cài đặt nới kiểm soát: phiên cũ bị hỏi, người không gắn `StepUp` thì không.
        let tree = tree(&app).await;
        let uri = format!("/units/{}/move", tree.s1);
        let (status, body) =
            call(&app, "POST", &uri, "stale", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{body}"
        );
        let (status, body) =
            call(&app, "POST", &uri, "fresh", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Cài đặt thường: phiên cũ đổi được.
        let (status, body) =
            put(&app, "stale", &root(), "organizations.timezone", json!("Asia/Ho_Chi_Minh")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

const GUARD: autoxide_kernel::access::Permission = autoxide_kernel::access::Permission::new(
    "guarded.approve",
    "A unit set or cleared a setting; units below that do not set it themselves follow.",
)
.scoped();

/// Module giả khai một cài đặt module canh bằng permission riêng (như ngưỡng chênh lệch tiền két của `orders`).
struct Guarded;

impl autoxide_kernel::module::Module for Guarded {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("guarded", "").permissions([GUARD]).org_settings([
            autoxide_kernel::unstable::tenancy::OrgSetting::new("guarded.threshold", "Threshold.")
                .with_default("100")
                .with_schema(r#"{"type":"integer"}"#)
                .guarded_by(&GUARD),
        ])
    }
}

/// Cài đặt khai `guarded_by`: quyền sửa cài đặt chung (`organizations.settings.write`) không đủ đặt / xoá nó, cũng
/// không đủ dời nút khi dời đổi giá trị kế thừa của nó; có thêm permission canh thì được.
#[tokio::test]
async fn cai_dat_co_permission_canh_rieng() {
    use autoxide_kernel::access::Principal;
    TestDatabase::run(async |test| {
        let mut with_guard: Vec<String> = ALL.map(str::to_owned).to_vec();
        with_guard.push(GUARD.name().to_owned());
        let app = build(test, |builder| {
            builder
                .module(Guarded)
                .principal("editor", Principal::new(Uuid::from_u128(2), ALL.map(str::to_owned)))
                .principal("approver", Principal::new(Uuid::from_u128(3), with_guard))
        })
        .await;
        let key = "guarded.threshold";
        let (status, body) = put(&app, "editor", &root(), key, json!(500)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied")),
            "{body}"
        );
        let (status, body) = put(&app, "approver", &root(), key, json!(500)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let uri = format!("/units/{}/settings/{key}", root());
        let (status, body) = call(&app, "DELETE", &uri, "editor", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        // Cài đặt thường: người sửa cài đặt chung vẫn đổi được.
        let (status, body) =
            put(&app, "editor", &root(), "organizations.timezone", json!("Asia/Ho_Chi_Minh")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let tree = tree(&app).await;
        let uri = format!("/units/{}/move", tree.s1);
        // R1 và R2 cùng kế thừa 500 từ gốc: dời không đổi giá trị, người sửa cài đặt chung dời được.
        let (status, body) =
            call(&app, "POST", &uri, "editor", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let back = json!({"parent_id": tree.r1});
        let (status, body) = call(&app, "POST", &uri, "editor", Some(back.clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // R2 đặt giá trị khác: dời S1 sang R2 đổi ngưỡng S1 kế thừa — cần permission canh.
        let (status, body) = put(&app, "approver", &tree.r2, key, json!(9000)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&app, "POST", &uri, "editor", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) =
            call(&app, "POST", &uri, "approver", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // S1 tự đặt giá trị: dời không đổi gì của nhánh S1.
        let (status, body) = put(&app, "approver", &tree.s1, key, json!(1)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(&app, "POST", &uri, "editor", Some(back)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
