//! Cài đặt kế thừa theo cây: nút gần nhất có đặt thắng, xoá thì kế thừa lại, giá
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
            ["organizations.currency", "organizations.language", "organizations.timezone"]
        );
        // Mỗi cài đặt nói dạng giá trị (JSON Schema) để giao diện dựng ô nhập đúng loại.
        let types: Vec<&str> = catalog["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["schema"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["string", "string", "string"]);
        assert_eq!(catalog["data"][1]["schema"]["enum"], json!(["en", "vi"]));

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

/// Module giả khai một cài đặt nới kiểm soát (một bước duyệt bật / tắt theo nút).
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
/// phiên mới thì được; cài đặt thường không bị hỏi. Dời nhánh chỉ bị hỏi khi giá trị kế thừa thật sự đổi — API key dời
/// được nhánh không chạm cài đặt như vậy, chạm thì bị từ chối.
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
                .principal(
                    "key",
                    Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
                        .via_api_key(Uuid::now_v7()),
                )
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
        let tree = tree(&app).await;
        let uri = format!("/units/{}/move", tree.s1);
        // Hai nút cha cùng giá trị: dời không đổi gì, phiên cũ và API key dời được (rồi dời về chỗ cũ).
        let (status, body) =
            call(&app, "POST", &uri, "key", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&app, "POST", &uri, "stale", Some(json!({"parent_id": tree.r1}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Dời nhánh đổi giá trị kế thừa của cài đặt nới kiểm soát: phiên cũ bị hỏi, API key bị từ chối.
        let (status, body) = put(&app, "fresh", &tree.r2, key, json!(true)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&app, "POST", &uri, "key", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_not_delegable")),
            "{body}"
        );
        let (status, body) =
            call(&app, "POST", &uri, "stale", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{body}"
        );
        // Luật tự động không dời được nhánh như vậy (dời không làm được qua luật điều lưu thẳng không làm được).
        let (status, body) =
            call(&app, "POST", &uri, "rule", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_not_automatable")),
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

/// Dời nút quyết step-up theo giá trị vừa commit (đọc trong transaction ghi sau khoá cài đặt), không theo bản sao đọc
/// trễ hay cache: đặt cài đặt nới kiểm soát ở cha mới khi bản sao còn bản cũ thì API key vẫn bị từ chối dời.
#[tokio::test]
async fn doi_nut_xet_buoc_xac_nhan_theo_ban_vua_commit() {
    use autoxide_kernel::access::Principal;

    TestDatabase::run(async |test| {
        let fresh = Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned)).with_step_up(
            autoxide_kernel::unstable::access::StepUp::new(
                Some(Timestamp::now()),
                autoxide_kernel::time::Duration::from_mins(15),
            ),
        );
        let key =
            Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned)).via_api_key(Uuid::now_v7());
        let app = build(test, |builder| {
            builder.module(Controls).principal("fresh", fresh).principal("key", key)
        })
        .await;
        let tree = tree(&app).await;
        // Bản sao đọc đứng ở lúc chưa ai đặt cài đặt; cache của khách được nạp từ bản đó.
        test.freeze_reads(app.database()).await.unwrap();
        at(&app, &tree.r2).await;
        let (status, body) =
            put(&app, "fresh", &tree.r2, "controls.second_person", json!(true)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        at(&app, &tree.r2).await;
        let uri = format!("/units/{}/move", tree.s1);
        let (status, body) =
            call(&app, "POST", &uri, "key", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_not_delegable")),
            "{body}"
        );
    })
    .await
    .unwrap();
}

const GUARD: autoxide_kernel::access::Permission = autoxide_kernel::access::ScopedPermission::new(
    "guarded.approve",
    "A unit set or cleared a setting; units below that do not set it themselves follow.",
)
.permission();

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

const LIMIT: autoxide_kernel::unstable::tenancy::OrgSetting =
    autoxide_kernel::unstable::tenancy::OrgSetting::new("capped.limit", "Items per order.")
        .with_default("0")
        .with_schema(r#"{"type":"integer"}"#);
const CAP: autoxide_kernel::unstable::tenancy::OrgSetting =
    autoxide_kernel::unstable::tenancy::OrgSetting::new("capped.cap", "Most items per order.")
        .with_default("0")
        .with_schema(r#"{"type":"integer"}"#);

/// Module thử: hai cài đặt theo nút và luật chéo "mức tại nút không vượt trần hiệu lực tại nút đó".
struct Capped;

impl autoxide_kernel::module::Module for Capped {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("capped", "").org_settings([LIMIT, CAP])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        use autoxide_kernel::unstable::tenancy::{SettingRule, SettingSystem};
        let system = context.require::<SettingSystem>()?;
        system.rule(SettingRule::new(&[LIMIT.key(), CAP.key()], |view| {
            let number = |key| view.value(key).and_then(Value::as_i64).unwrap_or(0);
            if number(LIMIT.key()) <= number(CAP.key()) {
                Ok(())
            } else {
                Err(autoxide_kernel::error::FieldError::new(
                    "value",
                    "invalid",
                    "the limit must not be above the cap",
                ))
            }
        }))
    }
}

/// Dời nhánh chạy luật chéo của cài đặt theo nút như lưu thẳng: nhánh mang mức 5 không dời được sang dưới nút có trần 3
/// (nút dời kế thừa trần mới); nút tự đặt trần của mình thì dời được.
#[tokio::test]
async fn doi_nut_chay_luat_cheo_cua_cai_dat() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.module(Capped)).await;
        let tree = tree(&app).await;
        for (unit, key, value) in
            [(&tree.r1, CAP.key(), 10), (&tree.r2, CAP.key(), 3), (&tree.s1, LIMIT.key(), 5)]
        {
            let (status, body) = put(&app, "admin", unit, key, json!(value)).await;
            assert_eq!(status, StatusCode::OK, "{key} at {unit}: {body}");
        }
        let uri = format!("/units/{}/move", tree.s1);
        let (status, body) =
            call(&app, "POST", &uri, "admin", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        // Không dời gì: nút vẫn dưới cha cũ.
        let unit =
            expect(&app, "GET", &format!("/units/{}", tree.s1), "admin", None, StatusCode::OK)
                .await;
        assert_eq!(unit["data"]["parent_id"], json!(tree.r1), "{unit}");
        // Nút tự đặt trần: dời được.
        let (status, body) = put(&app, "admin", &tree.s1, CAP.key(), json!(5)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&app, "POST", &uri, "admin", Some(json!({"parent_id": tree.r2}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

const DESK: autoxide_kernel::unstable::tenancy::OrgSetting =
    autoxide_kernel::unstable::tenancy::OrgSetting::new("desks.default", "Unit that takes orders.")
        .with_schema(r#"{"type":"string"}"#);

/// Module thử: bộ kiểm cài đặt theo nút đọc dữ liệu của khách — giá trị phải là một nút có thật, trong nhánh đang đặt.
struct Desks;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::tenancy::SettingGuard for Desks {
    fn settings(&self) -> Vec<&'static str> {
        vec![DESK.key()]
    }

    async fn check(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        proposed: &autoxide_kernel::tenancy::ProposedSetting<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        use autoxide_kernel::tenancy::{OrgId, OrgTree};
        let (Some(at), Some(value)) = (proposed.unit(), proposed.json()) else { return Ok(()) };
        assert_eq!(value.as_str(), proposed.text());
        let desk = proposed.text().and_then(|text| text.parse().ok()).map(OrgId::from_uuid);
        let fits = match desk {
            Some(desk) => OrgTree::is_within(transaction, tenant.id(), desk, &[at]).await?,
            None => false,
        };
        if fits {
            return Ok(());
        }
        // Lỗi có sẵn của module: test chỉ xét nó tới người gọi nguyên vẹn.
        Err(crate::settings::setting_unknown(proposed.name()))
    }
}

impl autoxide_kernel::module::Module for Desks {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("desks", "").org_settings([DESK])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.contribute::<dyn autoxide_kernel::tenancy::SettingGuard>(std::sync::Arc::new(Desks))
    }
}

/// Bộ kiểm của module (`SettingGuard`) chạy cả khi lưu cài đặt theo nút: từ chối thì không lưu gì, gỡ thì vẫn được.
#[tokio::test]
async fn bo_kiem_cua_module_chay_khi_luu_cai_dat_theo_nut() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.module(Desks)).await;
        let tree = tree(&app).await;
        let key = DESK.key();
        let (status, body) = put(&app, "admin", &tree.r1, key, json!(tree.s1)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Nút của nhánh khác, và chữ không phải nút nào.
        for wrong in [json!(tree.r2), json!("nowhere")] {
            let (status, body) = put(&app, "admin", &tree.r1, key, wrong).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["code"], "organizations.setting_unknown", "{body}");
        }
        let uri = format!("/units/{}/settings/{key}", tree.r1);
        let (status, body) = call(&app, "DELETE", &uri, "admin", None).await;
        assert!(status.is_success(), "{status}: {body}");
    })
    .await
    .unwrap();
}

/// Dời nút (khoá cây rồi khoá cài đặt) và lưu cài đặt theo nút (khoá theo cùng thứ tự) chạy cùng lúc, nhiều lượt: không
/// lượt nào hỏng vì khoá chéo (Postgres huỷ một bên bằng lỗi deadlock → 500); bên dời quyết step-up theo giá trị đã
/// commit nên chỉ có 200 hay 403 `step_up_not_delegable`.
#[tokio::test]
async fn doi_nut_va_luu_cai_dat_cung_luc_khong_khoa_cheo() {
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let fresh = Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
            .with_step_up(StepUp::new(Some(Timestamp::now()), Duration::from_mins(15)));
        let key =
            Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned)).via_api_key(Uuid::now_v7());
        let app = build(test, |builder| {
            builder.module(Controls).principal("fresh", fresh).principal("key", key)
        })
        .await;
        let tree = tree(&app).await;
        let uri = format!("/units/{}/move", tree.s1);
        for round in 0..6 {
            let parent = if round % 2 == 0 { &tree.r2 } else { &tree.r1 };
            let value = json!(round % 3 == 0);
            let (moved, saved) = tokio::join!(
                call(&app, "POST", &uri, "key", Some(json!({"parent_id": parent}))),
                put(&app, "fresh", &tree.r2, "controls.second_person", value),
            );
            assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
            assert!(
                moved.0 == StatusCode::OK
                    || (moved.0 == StatusCode::FORBIDDEN
                        && moved.1["code"] == "step_up_not_delegable"),
                "{}: {}",
                moved.0,
                moved.1
            );
        }
    })
    .await
    .unwrap();
}

/// Cài đặt có permission canh: người duyệt không có nó thì không đổi được, tự làm hay duyệt cho agent.
#[tokio::test]
async fn nguoi_thieu_permission_canh_duyet_thi_cai_dat_con_nguyen() {
    use autoxide_kernel::access::{ActorKind, Principal};
    TestDatabase::run(async |test| {
        let mut with_guard: Vec<String> = ALL.map(str::to_owned).to_vec();
        with_guard.push(GUARD.name().to_owned());
        let id = Uuid::from_u128;
        let robot = Principal::new(id(3), with_guard.clone())
            .via_api_key(id(4))
            .with_actor_kind(ActorKind::Agent);
        let app = build(test, |builder| {
            builder
                .module(Guarded)
                .principal("editor", Principal::new(id(2), ALL.map(str::to_owned)))
                .principal("owner", Principal::new(id(3), with_guard))
                .principal("robot", robot)
        })
        .await;
        let uri = format!("/api/v1/organizations/units/{}/settings/guarded.threshold", root());
        let set = app.request(Method::PUT, &uri).token("owner").json(json!({"value": 500}));
        let set = set.send().await.unwrap();
        assert_eq!(set.status_code(), StatusCode::OK, "{}", set.text());
        let tag = set.header("etag").to_owned();
        let delete = async |who: &str, approval: Option<&str>| {
            let mut request = app.request(Method::DELETE, &uri).token(who).header("If-Match", &tag);
            if let Some(id) = approval {
                request = request.header("Autoxide-Approval", id);
            }
            request.send().await.unwrap()
        };
        for (who, done) in [("editor", false), ("owner", true)] {
            let asked = delete("robot", None).await;
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
            let id = asked.json()["data"]["id"].as_str().unwrap().to_owned();
            if !done {
                assert_eq!(delete(who, None).await.status_code(), StatusCode::FORBIDDEN);
            }
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let approved = app.post(&approve).token(who).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            let ran = delete("robot", Some(&id)).await;
            assert_eq!(ran.status_code().is_success(), done, "{who}: {}", ran.text());
        }
    })
    .await
    .unwrap();
}
