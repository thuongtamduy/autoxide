//! Sửa nháp chứng từ (`PATCH /api/v1/invoices/documents/{id}`) không ghi đè lượt sửa khác (G15): `ETag` /
//! `If-Match`, và hai PATCH đồng thời — mỗi lượt hoặc được giữ trọn, hoặc trả 412; không lượt nào âm thầm mất
//! (cả SQLite và Postgres).

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::{Value, json};

use super::invoices::{Setup, call, setup};

fn line_of(price: i64) -> Value {
    json!({"description": "Service fee", "kind": "service", "quantity": "1",
           "unit_price": {"amount": price.to_string(), "currency": "VND"}, "tax_category": "vat.standard"})
}

fn buyer(name: &str) -> Value {
    json!({"kind": "business", "name": name, "tax_code": "0101234567"})
}

async fn new_draft(app: &autoxide_testkit::TestApp, reference: &str) -> String {
    let body = json!({"kind": "vat_invoice", "currency": "VND", "reference": reference,
        "buyer": buyer("Buyer A"), "lines": [line_of(100_000)]});
    let (status, created) = call(app, "POST", "/documents", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// `GET` trả `ETag`; `PATCH` kèm `If-Match` cũ trả 412 và không đổi gì, kèm `ETag` hiện tại thì sửa và trả `ETag`
/// mới.
#[tokio::test]
async fn sua_nhap_theo_etag() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let id = new_draft(&app, "E-1").await;
        let path = format!("/api/v1/invoices/documents/{id}");
        let read = app.get(&path).token("clerk").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK, "{}", read.text());
        let first = read.header("etag").to_owned();
        assert!(first.starts_with('"'), "{first}");

        let changed = app
            .request(Method::PATCH, &path)
            .token("clerk")
            .header("if-match", &first)
            .json(json!({"buyer": buyer("Buyer B")}))
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK, "{}", changed.text());
        let second = changed.header("etag").to_owned();
        assert_ne!(first, second);

        // `ETag` cũ: 412, nháp giữ nguyên.
        let stale = app
            .request(Method::PATCH, &path)
            .token("clerk")
            .header("if-match", &first)
            .json(json!({"lines": [line_of(300_000)]}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED, "{}", stale.text());
        assert_eq!(stale.json()["code"], "precondition_failed");
        let (_, now) = call(&app, "GET", &format!("/documents/{id}"), None).await;
        assert_eq!(now["data"]["lines"][0]["unit_price"]["amount"], "100000", "{now}");
        assert_eq!(now["data"]["buyer"]["name"], "Buyer B");

        // `ETag` mà PATCH trước vừa trả: sửa được.
        let fresh = app
            .request(Method::PATCH, &path)
            .token("clerk")
            .header("if-match", &second)
            .json(json!({"lines": [line_of(300_000)]}))
            .send()
            .await
            .unwrap();
        assert_eq!(fresh.status_code(), StatusCode::OK, "{}", fresh.text());
        assert_eq!(fresh.json()["data"]["lines"][0]["unit_price"]["amount"], "300000");
    })
    .await
    .unwrap();
}

/// Hai PATCH đồng thời trên cùng nháp — một đổi người mua (giữ dòng cũ, tính lại), một đổi dòng. Trước G15 lượt đổi
/// người mua ghi lại dòng cũ đè lên dòng mới của lượt kia mà cả hai cùng trả 200. Giờ: lượt nào trả 200 thì thay đổi
/// của nó còn trong nháp; lượt thua trả 412 `precondition_failed`. Test chạy tới khi thấy ít nhất một lượt thua (tối đa
/// 40 vòng): không có tranh chấp thật thì test không chứng minh gì.
#[tokio::test]
async fn hai_patch_dong_thoi_khong_ghi_de_nhau() {
    TestDatabase::run(async |test| {
        let Setup { app, .. } = setup(test).await;
        let mut refused = 0;
        for round in 0..40 {
            if round >= 8 && refused > 0 {
                break;
            }
            let id = new_draft(&app, &format!("C-{round}")).await;
            let path = format!("/documents/{id}");
            let (by_buyer, by_lines) = tokio::join!(
                call(&app, "PATCH", &path, Some(json!({"buyer": buyer("Buyer B")}))),
                call(&app, "PATCH", &path, Some(json!({"lines": [line_of(200_000)]}))),
            );
            for (status, body) in [&by_buyer, &by_lines] {
                assert!(
                    *status == StatusCode::OK
                        || (*status == StatusCode::PRECONDITION_FAILED
                            && body["code"] == "precondition_failed"),
                    "round {round}: {status:?} {body}"
                );
            }
            assert!(
                by_buyer.0 == StatusCode::OK || by_lines.0 == StatusCode::OK,
                "round {round}: both refused"
            );
            refused += usize::from(by_buyer.0 != StatusCode::OK)
                + usize::from(by_lines.0 != StatusCode::OK);
            let (status, now) = call(&app, "GET", &path, None).await;
            assert_eq!(status, StatusCode::OK, "{now}");
            let expected_buyer = if by_buyer.0 == StatusCode::OK { "Buyer B" } else { "Buyer A" };
            let expected_price = if by_lines.0 == StatusCode::OK { "200000" } else { "100000" };
            assert_eq!(now["data"]["buyer"]["name"], expected_buyer, "round {round}: {now}");
            assert_eq!(
                now["data"]["lines"][0]["unit_price"]["amount"], expected_price,
                "round {round}: {now}"
            );
            // Tổng khớp dòng đang lưu (không lẫn tổng của lượt kia).
            let total = if expected_price == "200000" { "220000" } else { "110000" };
            assert_eq!(now["data"]["total"]["amount"], total, "round {round}: {now}");
        }
        assert!(refused > 0, "no concurrent change was ever refused: the race was not exercised");
    })
    .await
    .unwrap();
}
