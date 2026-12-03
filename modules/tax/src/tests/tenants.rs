//! Cách ly hồ sơ thuế giữa hai khách: lọc khách nằm ở handle `tenant.db()` của kernel (không còn `.scoped`), nên
//! khách B không đọc, không liệt kê và không ghi đè được hồ sơ của khách A.

use super::*;

const MANAGE: [&str; 2] = ["tax.read", "tax.profiles_manage"];

#[tokio::test]
async fn khach_khac_khong_thay_khong_ghi_de_ho_so_thue() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user("ops", 1, &["tax.read", "tax.packs_manage"])
            .user_in("a", "boss-a", 2, &MANAGE)
            .user_in("b", "boss-b", 3, &MANAGE)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap().id(), app.tenant("b").await.unwrap().id());
        let write = app.database().begin_write().await.unwrap();
        let root_a = OrgTree::insert_root(&autoxide_kernel::db::executor_for_tests(&write), a)
            .await
            .unwrap();
        let root_b = OrgTree::insert_root(&autoxide_kernel::db::executor_for_tests(&write), b)
            .await
            .unwrap();
        write.commit().await.unwrap();
        let pack: Value = serde_json::from_str(crate::pack::BUNDLED_VN).unwrap();
        let (status, body) = call(&app, "POST", "/packs", "ops", Some(json!({"pack": pack}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let mine = format!("/profiles/{}", root_a.as_uuid());
        let profile =
            json!({"jurisdiction": "VN", "tax_code": "0101234567", "regime": "vat_credit"});
        let (status, body) = call(&app, "PUT", &mine, "boss-a", Some(profile)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let theirs = format!("/profiles/{}", root_b.as_uuid());
        let other = json!({"jurisdiction": "VN", "regime": "household"});
        let (status, body) = call(&app, "PUT", &theirs, "boss-b", Some(other)).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Khách B không đọc được hồ sơ của nút thuộc khách A.
        let (status, body) = call(&app, "GET", &mine, "boss-b", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(!body.to_string().contains("0101234567"), "{body}");
        // Danh sách của mỗi khách chỉ có hồ sơ của khách đó.
        for (who, root) in [("boss-a", root_a), ("boss-b", root_b)] {
            let (status, body) = call(&app, "GET", "/profiles", who, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let orgs: Vec<&str> = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["org_id"].as_str().unwrap())
                .collect();
            assert_eq!(orgs, vec![root.as_uuid().to_string().as_str()], "{who}: {body}");
        }
        // Khách B không ghi đè được hồ sơ của khách A.
        let overwrite = json!({"jurisdiction": "VN", "tax_code": "0309999999", "regime": "exempt"});
        let (status, body) = call(&app, "PUT", &mine, "boss-b", Some(overwrite)).await;
        assert!(status.is_client_error(), "{status:?}: {body}");
        let (status, body) = call(&app, "GET", &mine, "boss-a", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["tax_code"], "0101234567", "{body}");
        assert_eq!(body["data"]["regime"], "vat_credit", "{body}");
    })
    .await
    .unwrap();
}
