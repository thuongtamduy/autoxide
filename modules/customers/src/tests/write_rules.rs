//! Luật ghi theo nút (G20 B5a): mọi lệnh ghi lên hồ sơ, nhóm, thành viên nhóm và điểm kiểm `require_write_at` — nút
//! đang khoá thì `org_frozen`, đọc vẫn được.

use autoxide_kernel::tenancy::OrgTree;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use super::{call, shop};

fn id(body: &Value) -> String {
    body["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn nut_khoa_thi_lenh_ghi_tra_org_frozen_doc_van_duoc() {
    TestDatabase::run(async |test| {
        let shop = shop(test).await;
        let a = shop.tree.a;
        let (status, rule) = call(&shop, "POST", "/loyalty/rules", "boss", Some(json!({
            "earn_per_minor": 10000, "points_per_unit": 1, "point_value_minor": 1000, "currency": "VND",
            "points_valid_months": 12, "min_redeem_points": 10, "max_redeem_ratio_bp": 5000,
        })))
        .await;
        assert_eq!(status, StatusCode::CREATED, "{rule}");
        let (status, profile) =
            call(&shop, "POST", "", "boss", Some(json!({"phone": "0911111111", "org_id": a}))).await;
        assert_eq!(status, StatusCode::CREATED, "{profile}");
        let profile = id(&profile);
        let (status, group) =
            call(&shop, "POST", "/groups", "boss", Some(json!({"name": "Sỉ", "org_id": a}))).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        let group = id(&group);
        let member = format!("/groups/{group}/members/{profile}");
        let (status, _) = call(&shop, "POST", &member, "boss", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let write = autoxide_testkit::all_tenants(shop.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, a, false).await.unwrap();
        write.commit().await.unwrap();

        let adjust = json!({"points": 5, "reference": "r1", "reason": "điều chỉnh"});
        let cases: Vec<(&str, String, &str, Option<Value>)> = vec![
            ("PUT", format!("/{profile}"), "staff_a", Some(json!({"full_name": "An"}))),
            ("PUT", format!("/{profile}"), "boss", Some(json!({"full_name": "An"}))),
            ("POST", format!("/{profile}/points/adjustments"), "boss", Some(adjust)),
            ("PUT", format!("/groups/{group}"), "boss", Some(json!({"name": "Lẻ"}))),
            ("DELETE", member.clone(), "boss", None),
            ("POST", member.clone(), "boss", None),
            ("DELETE", format!("/groups/{group}"), "boss", None),
        ];
        for (method, uri, who, body) in cases {
            let (status, problem) = call(&shop, method, &uri, who, body).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{method} {uri} ({who}): {problem}"
            );
        }
        let (status, _) = call(&shop, "GET", &format!("/{profile}"), "staff_a", None).await;
        assert_eq!(status, StatusCode::OK, "đọc vẫn được");
        let (_, one) = call(&shop, "GET", &format!("/groups/{group}"), "boss", None).await;
        assert_eq!((one["data"]["name"].as_str(), one["data"]["members"].as_i64()), (Some("Sỉ"), Some(1)));
    })
    .await
    .unwrap();
}
