//! Che người đăng ký (bước 54 P8, rủi ro còn lại): thiếu `newsletter.read_personal` thì không chỉ email mà cả tên và giá
//! trị của `attributes` (quản trị / file nhập ghi số điện thoại, địa chỉ… vào đó) bị che.

use autoxide_kernel::unstable::db::SqlQueries as _;

use super::*;

#[tokio::test]
async fn che_ten_va_attributes_nguoi_dang_ky() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let http = &app.http;
        let list = send(http, "POST", "/newsletter/lists", Some("admin"), &[], Some(list_body())).await;
        assert_eq!(list.status_code(), StatusCode::CREATED, "{}", list.json());
        let list_id = list.json()["data"]["id"].as_str().unwrap().to_owned();
        let import = json!({
            "subscribers": [{"email": "ada@example.com", "name": "Ada Lovelace", "attributes": {"phone": "0901234567", "tier": "gold"}}],
            "list_ids": [list_id],
            "consent_source": "shop-checkout-2025",
        });
        let imported = send(http, "POST", "/newsletter/subscribers/import", Some("admin"), &[], Some(import)).await;
        assert!(imported.status_code().is_success(), "{}", imported.json());

        // Bằng chứng đồng ý ghi lúc đăng ký công khai mang vân tay mạng: đặt thẳng để thử phần che.
        let proof = json!({"text": "Yes", "source": "form", "ip_fingerprint": "fp-ada-123"}).to_string();
        let write = autoxide_testkit::all_tenants(http.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE newsletter_subscriptions SET consent = :consent")
            .bind("consent", proof)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let masked = send(http, "GET", "/newsletter/subscribers", Some("reader"), &[], None).await;
        let row = &masked.json()["data"][0];
        assert_eq!(row["email"], "a•••@example.com", "{row}");
        assert_eq!(row["name"], "•••", "{row}");
        assert_eq!(row["attributes"], json!({"phone": "•••", "tier": "•••"}), "{row}");
        let id = row["id"].as_str().unwrap().to_owned();
        let one = send(http, "GET", &format!("/newsletter/subscribers/{id}"), Some("reader"), &[], None).await;
        assert!(!one.text().contains("0901234567") && !one.text().contains("Lovelace"), "{}", one.text());
        assert!(!one.text().contains("fp-ada-123"), "{}", one.text());
        assert_eq!(one.json()["data"]["subscriptions"][0]["consent"]["ip_fingerprint"], "•••");

        let full = send(http, "GET", &format!("/newsletter/subscribers/{id}"), Some("admin"), &[], None).await;
        assert_eq!(full.json()["data"]["name"], "Ada Lovelace");
        assert_eq!(full.json()["data"]["attributes"]["phone"], "0901234567");
        assert_eq!(full.json()["data"]["subscriptions"][0]["consent"]["ip_fingerprint"], "fp-ada-123");
        // Bản che và bản đầy đủ là hai biểu diễn khác nhau: ETag khác nhau (cache không trả nhầm bản này cho bản kia).
        assert_ne!(one.header("etag"), full.header("etag"));
    })
    .await
    .unwrap();
}
