//! Lưu trữ theo cây: không lưu trữ nút còn nút con chưa lưu trữ (con của nút lưu trữ vẫn `active` sẽ tính hạn mức mà
//! không ghi được), không bỏ lưu trữ nút dưới nút cha đang lưu trữ. Cả SQLite và Postgres.

use super::*;

async fn set_status(app: &TestApp, unit: &str, status: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("/units/{unit}/status"), "admin", Some(json!({"status": status})))
        .await
}

#[tokio::test]
async fn luu_tru_nut_cha_doi_nut_con_da_luu_tru() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        // R1 còn S1 đang hoạt động: 409, R1 vẫn hoạt động.
        let (status, body) = set_status(&app, &tree.r1, "archived").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("organizations.unit_has_children")),
            "{body}"
        );
        let r1 = expect(&app, "GET", &format!("/units/{}", tree.r1), "admin", None, StatusCode::OK)
            .await;
        assert_eq!(r1["data"]["status"], "active");
        // Nút con tạm khoá cũng chặn (chưa lưu trữ).
        assert_eq!(set_status(&app, &tree.s1, "suspended").await.0, StatusCode::OK);
        assert_eq!(set_status(&app, &tree.r1, "archived").await.0, StatusCode::CONFLICT);
        // Lưu trữ S1 trước thì lưu trữ được R1.
        assert_eq!(set_status(&app, &tree.s1, "archived").await.0, StatusCode::OK);
        assert_eq!(set_status(&app, &tree.r1, "archived").await.0, StatusCode::OK);
        // Bỏ lưu trữ S1 khi R1 còn lưu trữ: 409; bỏ lưu trữ R1 trước thì được.
        let (status, body) = set_status(&app, &tree.s1, "active").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("organizations.parent_archived")),
            "{body}"
        );
        assert_eq!(set_status(&app, &tree.r1, "active").await.0, StatusCode::OK);
        assert_eq!(set_status(&app, &tree.s1, "active").await.0, StatusCode::OK);
        // Nút lá lưu trữ thẳng được.
        assert_eq!(set_status(&app, &tree.r2, "archived").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}
