//! Thuộc tính bắt buộc là dữ liệu có ngày hiệu lực, hàng cấm không mở bán được, hàng có điều kiện
//! cần giấy tờ còn hạn, `readiness` và số liệu đầu trang.

use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{app, call, create_product};

/// Chạy `autoxide task catalog.load_restrictions` (gói `vn` phát hành kèm).
async fn load_pack(app: &TestApp) {
    let tasks = app.modules().tasks().unwrap();
    let (_, task) = tasks.iter().find(|(name, _)| name == "catalog.load_restrictions").unwrap();
    let out = task.run(&task.parse(&[]).unwrap()).await.unwrap();
    assert!(out.contains("restricted-goods rules"), "{out}");
}

/// Gói có căn cứ dài hơn cột `varchar(300)`: cả hai database trả cùng lỗi rõ, không ghi gì (trước đây Postgres báo
/// `internal_error`, SQLite lặng lẽ lưu).
#[tokio::test]
async fn goi_co_chuoi_qua_dai_bi_tu_choi_tren_ca_hai_database() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut pack: Value =
            serde_json::from_str(include_str!("../../data/vn/restrictions.json")).unwrap();
        pack["rules"][0]["legal_basis"] = "ệ".repeat(301).into();
        let path =
            std::env::temp_dir().join(format!("autoxide-catalog-{}.json", uuid::Uuid::now_v7()));
        std::fs::write(&path, pack.to_string()).unwrap();
        let tasks = app.modules().tasks().unwrap();
        let (_, task) = tasks.iter().find(|(name, _)| name == "catalog.load_restrictions").unwrap();
        let arguments = [format!("path={}", path.display())];
        let error = task.run(&task.parse(&arguments).unwrap()).await.unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(error.code(), "catalog.restriction_pack_too_long", "{}", error.message());
        // Lỗi xảy ra trước khi ghi: gói đi kèm nạp sau vẫn chạy bình thường.
        load_pack(&app).await;
    })
    .await
    .unwrap();
}

async fn category(app: &TestApp, name: &str) -> String {
    let body = json!({"texts": {"vi": {"name": name}}});
    let (status, made) = call(app, "POST", "/categories", "boss", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

async fn in_category(app: &TestApp, product: &str, category: &str) {
    let body = json!({"category_ids": [category]});
    let (status, body) =
        call(app, "PUT", &format!("/products/{product}/categories"), "boss", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn publish(app: &TestApp, product: &str) -> (StatusCode, Value) {
    let body = json!({"status": "active"});
    call(app, "POST", &format!("/products/{product}/status"), "boss", Some(body)).await
}

async fn readiness(app: &TestApp, product: &str) -> String {
    let (_, got) = call(app, "GET", &format!("/products/{product}"), "boss", None).await;
    got["data"]["readiness"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn chuyen_trang_thai_kiem_thuoc_tinh_bat_buoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        load_pack(&app).await;
        // Gói nạp thuộc tính nhãn hàng hoá mẫu cho khách.
        let (_, attributes) = call(&app, "GET", "/attributes", "boss", None).await;
        let origin = attributes["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["code"] == "origin")
            .unwrap()["id"]
            .clone();
        let food = category(&app, "Thực phẩm").await;
        let today = Timestamp::now().date_utc();
        let body = json!({"attributes": [{"attribute_id": origin, "required": true, "effective_from": today}]});
        let (status, saved) =
            call(&app, "PUT", &format!("/categories/{food}/attributes"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");

        let (product, _) = create_product(&app, "boss", tree.a, "FOOD-1", "Bánh quy").await;
        in_category(&app, &product, &food).await;
        assert_eq!(readiness(&app, &product).await, "missing_attributes");
        let (status, problem) = publish(&app, &product).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["code"], "catalog.required_attributes_missing");
        assert!(problem["detail"].as_str().unwrap().contains("origin"), "{problem}");

        // Số liệu đầu trang theo `readiness`.
        let (_, counts) = call(&app, "GET", "/products/counts?group_by=readiness", "boss", None).await;
        let missing = counts["data"].as_array().unwrap().iter().find(|c| c["key"] == "missing_attributes").unwrap();
        assert_eq!(missing["count"], 1);

        let body = json!({"attributes": [{"attribute_id": origin, "value": "Việt Nam"}]});
        let (status, values) =
            call(&app, "PUT", &format!("/products/{product}/attributes"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{values}");
        assert_eq!(readiness(&app, &product).await, "ready");
        // Event của lần sửa mang `readiness` vừa tính lại, không phải bản đọc trước đó.
        assert_eq!(last_updated_readiness(&app).await, "ready");
        let (status, sold) = publish(&app, &product).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
        let (_, filtered) = call(&app, "GET", "/products?readiness=ready&status=active", "boss", None).await;
        assert_eq!(filtered["data"].as_array().unwrap().len(), 1);
        // Sai kiểu giá trị: báo theo ô.
        let body = json!({"attributes": [{"attribute_id": origin, "value": 42}]});
        let (status, _) =
            call(&app, "PUT", &format!("/products/{product}/attributes"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Thuộc tính bắt buộc theo ngày hiệu lực: quy tắc chưa tới ngày hay đã hết hạn không chặn.
#[tokio::test]
async fn thuoc_tinh_bat_buoc_theo_ngay_hieu_luc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let body = json!({"code": "material", "data_type": "option", "names": {"vi": "Chất liệu"}});
        let (status, made) = call(&app, "POST", "/attributes", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let material = made["data"]["id"].as_str().unwrap().to_owned();
        let options = json!({"options": [{"code": "cotton", "labels": {"vi": "Cotton"}}]});
        let (status, _) =
            call(&app, "PUT", &format!("/attributes/{material}/options"), "boss", Some(options)).await;
        assert_eq!(status, StatusCode::OK);

        let parent = category(&app, "Thời trang").await;
        let child = {
            let body = json!({"parent_id": parent, "texts": {"vi": {"name": "Áo"}}});
            let (_, made) = call(&app, "POST", "/categories", "boss", Some(body)).await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let today = Timestamp::now().date_utc();
        let rule = |from: Date, to: Option<Date>| {
            json!({"attributes": [{"attribute_id": material, "required": true, "applies_to_descendants": true, "effective_from": from, "effective_to": to}]})
        };
        let (product, _) = create_product(&app, "boss", tree.a, "SHIRT-X", "Áo").await;
        in_category(&app, &product, &child).await;
        let uri = format!("/categories/{parent}/attributes");
        // Hiệu lực từ tuần sau: chưa chặn.
        let (status, _) = call(&app, "PUT", &uri, "boss", Some(rule(today.checked_add_days(7).unwrap(), None))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readiness(&app, &product).await, "ready");
        // Đã hết hạn hôm qua: không chặn.
        let (status, _) = call(
            &app,
            "PUT",
            &uri,
            "boss",
            Some(rule(today.checked_sub_days(30).unwrap(), Some(today.checked_sub_days(1).unwrap()))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readiness(&app, &product).await, "ready");
        // Đang hiệu lực, áp cho danh mục con: chặn tới khi có giá trị.
        let (status, _) = call(&app, "PUT", &uri, "boss", Some(rule(today, None))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readiness(&app, &product).await, "missing_attributes");
        let body = json!({"attributes": [{"attribute_id": material, "value": "cotton"}]});
        let (status, _) =
            call(&app, "PUT", &format!("/products/{product}/attributes"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(readiness(&app, &product).await, "ready");
        // Bỏ giá trị chọn đang được dùng: chặn.
        let (status, problem) = call(
            &app,
            "PUT",
            &format!("/attributes/{material}/options"),
            "boss",
            Some(json!({"options": []})),
        )
        .await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("catalog.attribute_option_in_use")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_cam_khong_mo_ban_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        load_pack(&app).await;
        let (_, rules) = call(&app, "GET", "/restriction-rules", "boss", None).await;
        assert!(
            rules["data"].as_array().unwrap().iter().any(|rule| rule["code"] == "firecrackers")
        );
        let banned = category(&app, "Pháo").await;
        let body = json!({"rule_codes": ["firecrackers"]});
        let (status, _) =
            call(&app, "PUT", &format!("/categories/{banned}/restrictions"), "boss", Some(body))
                .await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) = call(
            &app,
            "PUT",
            &format!("/categories/{banned}/restrictions"),
            "boss",
            Some(json!({"rule_codes": ["no_such_rule"]})),
        )
        .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("catalog.restriction_rule_not_found"))
        );
        let (product, _) = create_product(&app, "boss", tree.a, "BANG-1", "Pháo hoa").await;
        in_category(&app, &product, &banned).await;
        assert_eq!(readiness(&app, &product).await, "restricted");
        let (status, problem) = publish(&app, &product).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("catalog.prohibited_goods"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_co_dieu_kien_can_giay_to_con_han() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        load_pack(&app).await;
        let drugs = category(&app, "Thuốc").await;
        let body = json!({"rule_codes": ["medicines"]});
        let (status, _) =
            call(&app, "PUT", &format!("/categories/{drugs}/restrictions"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let (product, _) = create_product(&app, "boss", tree.a, "DRUG-1", "Thuốc ho").await;
        in_category(&app, &product, &drugs).await;
        assert_eq!(readiness(&app, &product).await, "missing_documents");
        let (status, problem) = publish(&app, &product).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::CONFLICT, Some("catalog.documents_required")));

        let today = Timestamp::now().date_utc();
        let documents = format!("/products/{product}/documents");
        // Giấy phép đã hết hạn: vẫn thiếu.
        let expired = json!({
            "document_type": "pharmacy_business_certificate", "number": "01/ĐKKDD", "issued_by": "Sở Y tế",
            "issued_on": today.checked_sub_days(400).unwrap(), "expires_on": today.checked_sub_days(1).unwrap(),
        });
        let (status, _) = call(&app, "POST", &documents, "boss", Some(expired)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(readiness(&app, &product).await, "missing_documents");
        let valid = json!({
            "document_type": "pharmacy_business_certificate", "number": "02/ĐKKDD", "issued_by": "Sở Y tế",
            "issued_on": today.checked_sub_days(10).unwrap(), "expires_on": today.checked_add_days(365).unwrap(),
        });
        let (status, made) = call(&app, "POST", &documents, "boss", Some(valid)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(readiness(&app, &product).await, "ready");
        let (status, sold) = publish(&app, &product).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
        // Nhân viên cửa hàng B không thấy giấy tờ của cửa hàng A.
        let (status, _) = call(&app, "GET", &documents, "store_b", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, listed) = call(&app, "GET", &documents, "boss", None).await;
        assert_eq!((status, listed["data"].as_array().unwrap().len()), (StatusCode::OK, 2));
        let id = made["data"]["id"].as_str().unwrap();
        let (status, _) = call(&app, "DELETE", &format!("{documents}/{id}"), "boss", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(readiness(&app, &product).await, "missing_documents");

        // Rượu: từ 01/7/2026 không còn giấy phép bán lẻ (NQ 66.18/2026/NQ-CP, rồi Luật 24/2026/QH16) — mở bán được
        // mà không cần giấy tờ.
        let wine = category(&app, "Rượu").await;
        let body = json!({"rule_codes": ["alcohol"]});
        let (status, _) =
            call(&app, "PUT", &format!("/categories/{wine}/restrictions"), "boss", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let (bottle, _) = create_product(&app, "boss", tree.a, "WINE-1", "Rượu vang").await;
        in_category(&app, &bottle, &wine).await;
        assert_eq!(readiness(&app, &bottle).await, "ready");
    })
    .await
    .unwrap();
}

/// Hàng đang bán trở thành không đạt SAU khi mở bán (danh mục bị gắn quy tắc hàng cấm, giấy tờ bị gỡ): hệ thống
/// dừng bán (`inactive`) trong cùng lệnh — không còn ở website, `dyn Catalog` không còn báo `active` nên đơn hàng
/// không bán được.
#[tokio::test]
async fn hang_dang_ban_thanh_khong_dat_thi_dung_ban() {
    use super::public::{drain, names, on_sale, price_list, public};
    use crate::api::{Catalog, ProductStatus};

    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        load_pack(&app).await;
        let list = price_list(&app, tree.chain).await;
        let fireworks = category(&app, "Pháo").await;
        let (product, variant) =
            on_sale(&app, &list, tree.chain, "BANG-2", "Pháo hoa", 100_000).await;
        in_category(&app, &product, &fireworks).await;
        drain(&app).await;
        let site = tree.chain.as_uuid();
        let uri = format!("/products?locale=vi&site={site}");
        let (_, listed, _) = public(&app, &uri, None).await;
        assert_eq!(names(&listed), vec!["Pháo hoa"]);

        // Danh mục bị gắn quy tắc hàng cấm khi sản phẩm đang bán.
        let body = json!({"rule_codes": ["firecrackers"]});
        let (status, _) =
            call(&app, "PUT", &format!("/categories/{fireworks}/restrictions"), "boss", Some(body))
                .await;
        assert_eq!(status, StatusCode::OK);
        let (_, got) = call(&app, "GET", &format!("/products/{product}"), "boss", None).await;
        assert_eq!(
            (got["data"]["readiness"].as_str(), got["data"]["status"].as_str()),
            (Some("restricted"), Some("inactive")),
            "{got}"
        );
        drain(&app).await;
        let (_, listed, _) = public(&app, &uri, None).await;
        assert_eq!(names(&listed), Vec::<String>::new());
        let (status, _, _) =
            public(&app, &format!("/products/by-slug/phao-hoa?locale=vi&site={site}"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let catalog = app.api::<dyn Catalog>().unwrap();
        let id: uuid::Uuid = variant.parse().unwrap();
        let snapshot = catalog.variants(&app.default_tenant(), &[id], None).await.unwrap();
        assert_eq!(snapshot[0].status, ProductStatus::Inactive);
        // Mở bán lại vẫn bị chặn.
        let (status, problem) = publish(&app, &product).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("catalog.prohibited_goods"))
        );

        // Hàng có điều kiện đang bán mà giấy tờ bị gỡ: cũng dừng bán.
        let drugs = category(&app, "Thuốc").await;
        let body = json!({"rule_codes": ["medicines"]});
        let (status, _) =
            call(&app, "PUT", &format!("/categories/{drugs}/restrictions"), "boss", Some(body))
                .await;
        assert_eq!(status, StatusCode::OK);
        let (medicine, _) = create_product(&app, "boss", tree.a, "DRUG-2", "Thuốc ho").await;
        in_category(&app, &medicine, &drugs).await;
        let today = Timestamp::now().date_utc();
        let documents = format!("/products/{medicine}/documents");
        let valid = json!({
            "document_type": "pharmacy_business_certificate", "number": "03/ĐKKDD", "issued_by": "Sở Y tế",
            "issued_on": today.checked_sub_days(10).unwrap(), "expires_on": today.checked_add_days(365).unwrap(),
        });
        let (status, made) = call(&app, "POST", &documents, "boss", Some(valid)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, sold) = publish(&app, &medicine).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
        let id = made["data"]["id"].as_str().unwrap();
        let (status, _) = call(&app, "DELETE", &format!("{documents}/{id}"), "boss", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, got) = call(&app, "GET", &format!("/products/{medicine}"), "boss", None).await;
        assert_eq!(
            (got["data"]["readiness"].as_str(), got["data"]["status"].as_str()),
            (Some("missing_documents"), Some("inactive")),
            "{got}"
        );
    })
    .await
    .unwrap();
}

/// `after.readiness` của event `catalog.product_updated` ghi sau cùng.
async fn last_updated_readiness(app: &autoxide_testkit::TestApp) -> String {
    let sql = "SELECT payload FROM catalog_events WHERE name = 'catalog.product_updated' \
               ORDER BY id DESC LIMIT 1";
    let rows = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql(sql)
        .all::<(String,)>()
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&rows[0].0).unwrap();
    payload["after"]["readiness"].as_str().unwrap_or_default().to_owned()
}

/// Gói `vn` theo ngày (rà 03/12/2026): mỗi mã không chồng ngày; Luật Đầu tư 143/2025 thêm thuốc lá điện tử từ
/// 01/3/2026, Luật 24/2026 thêm khí N2O từ 01/01/2027; NQ 66.18/2026 bỏ giấy phép bán lẻ rượu từ 01/7/2026 và tạm bỏ giấy
/// phép bán thuốc lá 20/5/2026–28/02/2027 (sau đó đòi lại).
#[test]
fn goi_vn_chia_theo_ngay_hieu_luc() {
    let pack: Value =
        serde_json::from_str(include_str!("../../data/vn/restrictions.json")).unwrap();
    let rules = pack["rules"].as_array().unwrap();
    // Bản đúng ngày `on` của mã `code` (ngày `YYYY-MM-DD` so theo chuỗi đúng thứ tự).
    let at = |code: &str, on: &str| -> Vec<&Value> {
        rules
            .iter()
            .filter(|rule| rule["code"] == code)
            .filter(|rule| rule["effective_from"].as_str().unwrap() <= on)
            .filter(|rule| rule["effective_to"].as_str().is_none_or(|to| to > on))
            .collect()
    };
    for rule in rules {
        let code = rule["code"].as_str().unwrap();
        let from = rule["effective_from"].as_str().unwrap();
        assert_eq!(at(code, from).len(), 1, "{code} chồng ngày ở {from}");
        // Cột `legal_basis`, `source_url` là varchar(300): Postgres từ chối chuỗi dài hơn, SQLite thì không.
        let basis = rule["legal_basis"].as_str().unwrap();
        assert!(!basis.is_empty() && basis.chars().count() <= 300, "{code} {from}");
        assert!(rule["source_url"].as_str().unwrap().chars().count() <= 300, "{code}");
    }
    let documents = |code: &str, on: &str| -> Vec<String> {
        let found = at(code, on);
        assert_eq!(found.len(), 1, "{code} {on}");
        found[0]["required_documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|document| document.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(at("e_cigarettes", "2026-03-01")[0]["level"], "prohibited");
    assert!(at("nitrous_oxide", "2026-12-31").is_empty());
    assert_eq!(at("nitrous_oxide", "2027-01-01")[0]["level"], "prohibited");
    assert!(
        at("firecrackers", "2026-03-01")[0]["legal_basis"].as_str().unwrap().contains("143/2025")
    );
    assert_eq!(documents("alcohol", "2026-06-30"), ["alcohol_retail_licence"]);
    assert!(documents("alcohol", "2026-07-01").is_empty());
    assert!(documents("alcohol", "2027-03-01").is_empty());
    assert_eq!(documents("tobacco", "2026-05-19"), ["tobacco_retail_licence"]);
    assert!(documents("tobacco", "2026-05-20").is_empty());
    assert!(documents("tobacco", "2027-02-28").is_empty());
    assert_eq!(documents("tobacco", "2027-03-01"), ["tobacco_retail_licence"]);
    // Luật sửa Luật Phòng, chống tác hại của thuốc lá (hiệu lực 01/7/2027) cấm bán qua sàn thương mại điện tử.
    assert_eq!(at("tobacco", "2027-07-01")[0]["level"], "prohibited");
    assert_eq!(at("e_cigarettes", "2025-01-01")[0]["level"], "prohibited");
    assert_eq!(at("antiques_export", "2026-03-01")[0]["level"], "prohibited");
    assert_eq!(documents("medicines", "2026-07-01"), ["pharmacy_business_certificate"]);
}

/// Nạp gói: bản cũ của mã được đóng ngày (`effective_to`), bản mới thêm dòng; nạp lại không thêm gì.
#[tokio::test]
async fn nap_goi_dong_ban_cu_them_ban_moi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        load_pack(&app).await;
        load_pack(&app).await;
        let (_, rules) = call(&app, "GET", "/restriction-rules?limit=100", "boss", None).await;
        let rows = |code: &str| -> Vec<(String, Value)> {
            rules["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|rule| rule["code"] == code)
                .map(|rule| {
                    (
                        rule["effective_from"].as_str().unwrap().to_owned(),
                        rule["effective_to"].clone(),
                    )
                })
                .collect()
        };
        assert_eq!(
            rows("tobacco"),
            [
                ("2013-08-15".to_owned(), json!("2026-05-20")),
                ("2026-05-20".to_owned(), json!("2027-03-01")),
                ("2027-03-01".to_owned(), json!("2027-07-01")),
                ("2027-07-01".to_owned(), Value::Null),
            ]
        );
        assert_eq!(
            rows("e_cigarettes"),
            [
                ("2025-01-01".to_owned(), json!("2026-03-01")),
                ("2026-03-01".to_owned(), Value::Null)
            ]
        );
    })
    .await
    .unwrap();
}
