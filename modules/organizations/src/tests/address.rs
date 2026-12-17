//! Địa chỉ tuỳ chọn của nút qua `AdministrativeUnits` (module `address`): kiểm mã tỉnh / xã, điền tên, báo lỗi cùng các
//! trường khác, bỏ địa chỉ; app không có module `address` thì nút không nhận địa chỉ (lỗi riêng). Cả SQLite và Postgres.

use super::*;

const HANOI: &str = "01";
const BA_DINH: &str = "00004";
const SAIGON: &str = "26734";

fn address(province: &str, commune: &str) -> Value {
    json!({"country": "VN", "province_code": province, "commune_code": commune, "line": "12 Trang Tien"})
}

fn fields(problem: &Value) -> Vec<(String, String)> {
    problem["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["field"].as_str().unwrap().to_owned(), e["code"].as_str().unwrap().to_owned()))
        .collect()
}

#[tokio::test]
async fn nut_co_dia_chi_kiem_qua_module_address() {
    TestDatabase::run(async |test| {
        // Danh mục giả dùng chung của module `address` (chỉ qua `api`), công bố như module `address` công bố trait.
        let units = std::sync::Arc::new(autoxide_address::api::testing::FakeAdministrativeUnits::sample());
        let app = TestApp::builder(test)
            .user("admin", 1, &ALL)
            .provide::<dyn autoxide_address::api::AdministrativeUnits>(units)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree(&app).await;

        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store Ba Đình", "address": address(HANOI, BA_DINH)});
        let created = expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await;
        let unit = id(&created);
        assert_eq!(created["data"]["address"]["commune_code"], BA_DINH, "{created}");
        assert_eq!(created["data"]["address"]["province_name"], "Thanh pho Ha Noi");
        assert_eq!(created["data"]["address"]["line"], "12 Trang Tien");

        // Xã không thuộc tỉnh và tên rỗng: mọi lỗi báo một lần, không đổi gì.
        let bad = json!({"name": "", "address": address(HANOI, SAIGON)});
        let problem =
            expect(&app, "PATCH", &format!("/units/{unit}"), "admin", Some(bad), StatusCode::UNPROCESSABLE_ENTITY)
                .await;
        let found = fields(&problem);
        assert!(found.contains(&("name".to_owned(), "length".to_owned())), "{problem}");
        assert!(
            found.contains(&("address.commune_code".to_owned(), "address.commune_not_in_province".to_owned())),
            "{problem}"
        );
        // Cùng lúc đặt và bỏ địa chỉ: lỗi.
        let both = json!({"address": address(HANOI, BA_DINH), "remove_address": true});
        let problem =
            expect(&app, "PATCH", &format!("/units/{unit}"), "admin", Some(both), StatusCode::UNPROCESSABLE_ENTITY)
                .await;
        assert_eq!(fields(&problem), [("remove_address".to_owned(), "conflict".to_owned())]);
        // Bỏ địa chỉ.
        let removed = json!({"remove_address": true});
        let after = expect(&app, "PATCH", &format!("/units/{unit}"), "admin", Some(removed), StatusCode::OK).await;
        assert_eq!(after["data"]["address"], Value::Null, "{after}");

        // Tool MCP đặt lại địa chỉ như REST.
        let client = app.mcp("admin").await.unwrap();
        let result = client
            .call_tool(tool("organizations.update_unit", json!({"id": unit, "address": address(HANOI, BA_DINH)})))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(result.structured_content.unwrap()["data"]["address"]["commune_name"], "Phuong Ba Dinh");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_module_address_thi_nut_khong_nhan_dia_chi() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store", "address": address(HANOI, BA_DINH)});
        let problem = expect(&app, "POST", "/units", "admin", Some(body), StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(
            fields(&problem),
            [("address".to_owned(), "organizations.address_unsupported".to_owned())],
            "{problem}"
        );
        // Không nêu địa chỉ thì vẫn như thường.
        let plain = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store"});
        let created = expect(&app, "POST", "/units", "admin", Some(plain), StatusCode::CREATED).await;
        assert_eq!(created["data"]["address"], Value::Null);
    })
    .await
    .unwrap();
}
