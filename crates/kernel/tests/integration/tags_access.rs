//! Pentest hộp đen 2026-11: nhãn là ghi chú nội bộ của nhân sự; tài khoản người mua của cửa hàng
//! không liệt kê được (`kernel.tags_staff_only`), nhân sự không permission nào vẫn đọc được.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::access::Principal;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn nguoi_dung_cuoi_khong_doc_duoc_nhan_noi_bo() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("boss", 1, &["kernel.tags.manage"])
            .user("clerk", 2, &[])
            .principal("end_user", Principal::end_user(Uuid::from_u128(3)))
            .build()
            .await
            .unwrap();
        let made = app
            .post("/api/v1/kernel/tags")
            .token("boss")
            .json(json!({"name": "Fraud suspect"}))
            .send()
            .await
            .unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());

        let staff = app.get("/api/v1/kernel/tags").token("clerk").send().await.unwrap();
        assert_eq!(staff.status_code(), StatusCode::OK);
        assert_eq!(staff.json()["data"][0]["name"], "Fraud suspect");

        let end_user = app.get("/api/v1/kernel/tags").token("end_user").send().await.unwrap();
        assert_eq!(end_user.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(end_user.json()["code"], "kernel.tags_staff_only");
        assert!(!end_user.text().contains("Fraud suspect"));
    })
    .await
    .unwrap();
}

// Danh sách nhãn phân trang keyset trong database theo tên đã chuẩn hoá (bỏ dấu, chữ thường): nhiều nhãn hơn
// `limit`, theo `next_cursor` tới hết không trùng / sót, `order=desc` đảo; con trỏ hỏng là 422.
#[tokio::test]
async fn danh_sach_nhan_phan_trang_theo_ten() {
    TestDatabase::run(async |test| {
        let app =
            TestApp::builder(test).user("boss", 1, &["kernel.tags.manage"]).build().await.unwrap();
        for name in ["Đỏ", "banana", "Apple", "cherry", "Ếch"] {
            let made = app
                .post("/api/v1/kernel/tags")
                .token("boss")
                .json(json!({"name": name}))
                .send()
                .await
                .unwrap();
            assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
        }
        let walk = async |order: &str| -> Vec<String> {
            let mut names = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut path = format!("/api/v1/kernel/tags?limit=2&order={order}");
                if let Some(cursor) = &cursor {
                    path.push_str(&format!("&cursor={cursor}"));
                }
                let page = app.get(&path).token("boss").send().await.unwrap().json();
                names.extend(
                    page["data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|tag| tag["name"].as_str().unwrap().to_owned()),
                );
                match page["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => return names,
                }
            }
        };
        let ascending = walk("asc").await;
        assert_eq!(ascending, ["Apple", "banana", "cherry", "Đỏ", "Ếch"]);
        let mut descending = walk("desc").await;
        descending.reverse();
        assert_eq!(descending, ascending);
        let broken = app.get("/api/v1/kernel/tags?cursor=abc").token("boss").send().await.unwrap();
        assert_eq!(broken.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(broken.json()["errors"][0]["field"], "cursor");
    })
    .await
    .unwrap();
}
