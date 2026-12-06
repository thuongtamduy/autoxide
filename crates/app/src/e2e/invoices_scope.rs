//! Danh sách của `invoices` theo phạm vi quyền (cả SQLite và Postgres): người chỉ có `invoices.read` ở một nút con chỉ
//! thấy chứng từ, ký hiệu, uỷ nhiệm và số tổng hợp GTGT của nút đó — có hay không có bộ lọc. Phạm vi quyền và bộ lọc
//! nối bằng AND: bộ lọc chỉ thu hẹp, không bao giờ mở ra dữ liệu ngoài phạm vi.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::invoices::{Setup, setup_with};

async fn as_user(
    app: &TestApp,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Value {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/invoices{uri}")).token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {} {}", answer.status_code(), answer.text());
    answer.json()
}

/// `id` của mọi phần tử trong `data` của một trang.
fn ids(page: &Value) -> Vec<String> {
    page["data"]
        .as_array()
        .unwrap_or_else(|| panic!("not a page: {page}"))
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Lập và phát hành một chứng từ ở nút `org`; trả `id`.
async fn issued(app: &TestApp, org: uuid::Uuid, reference: &str) -> String {
    let body = json!({"org_id": org, "kind": "vat_invoice", "currency": "VND", "reference": reference,
        "buyer": {"kind": "business", "name": "Buyer Co", "tax_code": "0101234567"},
        "lines": [{"description": "Service fee", "kind": "service", "quantity": "1",
            "unit_price": {"amount": "100000", "currency": "VND"}, "tax_category": "vat.standard"}]});
    let created = as_user(app, "clerk", "POST", "/documents", Some(body)).await;
    let id = created["data"]["id"].as_str().unwrap().to_owned();
    as_user(app, "clerk", "POST", &format!("/documents/{id}/issue"), None).await;
    id
}

#[tokio::test]
async fn nguoi_chi_co_quyen_o_mot_nut_chi_thay_du_lieu_nut_do() {
    TestDatabase::run(async |test| {
        let Setup { app, seller, .. } = setup_with(test, |builder, seller| {
            builder.member("unit", 0x51, seller, &[("invoices.read", Scope::Unit)])
        })
        .await;
        let (root, seller) = (root_of(DEFAULT_TENANT).as_uuid(), seller.as_uuid());
        let year = Timestamp::now().date_utc().year();
        let mut series = Vec::new();
        for (org, symbol) in [(root, "1C26TRT"), (seller, "1C26TSL")] {
            let body =
                json!({"org_id": org, "kind": "vat_invoice", "symbol": symbol, "year": year});
            let created = as_user(&app, "clerk", "POST", "/series", Some(body)).await;
            series.push(created["data"]["id"].as_str().unwrap().to_owned());
        }
        let root_doc = issued(&app, root, "SC-ROOT").await;
        let seller_doc = issued(&app, seller, "SC-SELLER").await;
        let today = Timestamp::now().date_utc().format("%Y-%m-%d").to_string();
        let mut mandates = Vec::new();
        for (principal, agent) in [(root, seller), (seller, root)] {
            let body = json!({"principal_org_id": principal, "agent_org_id": agent,
                "kinds": ["vat_invoice"], "valid_from": today});
            let created = as_user(&app, "clerk", "POST", "/mandates", Some(body)).await;
            mandates.push(created["data"]["id"].as_str().unwrap().to_owned());
        }

        // Người ở gốc thấy cả hai nút.
        let all = as_user(&app, "clerk", "GET", "/documents", None).await;
        let mut both = ids(&all);
        both.sort();
        let mut expected = vec![root_doc.clone(), seller_doc.clone()];
        expected.sort();
        assert_eq!(both, expected, "{all}");

        // Người chỉ có quyền ở nút con: chỉ chứng từ của nút đó, với mọi bộ lọc.
        for uri in [
            "/documents".to_owned(),
            "/documents?kind=vat_invoice".to_owned(),
            "/documents?status=issued".to_owned(),
            "/documents?source_module=invoices".to_owned(),
            format!("/documents?org_id={seller}"),
        ] {
            let page = as_user(&app, "unit", "GET", &uri, None).await;
            assert_eq!(ids(&page), vec![seller_doc.clone()], "{uri}: {page}");
        }
        // Bộ lọc trỏ ra ngoài phạm vi: không có gì (không phải mọi chứng từ của nút đó).
        let page = as_user(&app, "unit", "GET", &format!("/documents?org_id={root}"), None).await;
        assert_eq!(ids(&page), Vec::<String>::new(), "{page}");

        let page = as_user(&app, "unit", "GET", "/series", None).await;
        assert_eq!(ids(&page), vec![series[1].clone()], "{page}");
        let page = as_user(&app, "clerk", "GET", "/series", None).await;
        assert_eq!(ids(&page).len(), 2, "{page}");

        let page = as_user(&app, "unit", "GET", "/mandates", None).await;
        assert_eq!(ids(&page), vec![mandates[1].clone()], "{page}");
        let page = as_user(&app, "clerk", "GET", "/mandates", None).await;
        assert_eq!(ids(&page).len(), 2, "{page}");

        // Tổng hợp GTGT: chỉ chứng từ của nút con, có hay không có bộ lọc nút.
        let period = format!("/vat-summary?from={today}&to={today}");
        let documents = |summary: &Value| -> i64 {
            summary["data"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["documents"].as_i64().unwrap())
                .sum()
        };
        let summary = as_user(&app, "clerk", "GET", &period, None).await;
        assert_eq!(documents(&summary), 2, "{summary}");
        for uri in [period.clone(), format!("{period}&org_id={seller}")] {
            let summary = as_user(&app, "unit", "GET", &uri, None).await;
            assert_eq!(documents(&summary), 1, "{uri}: {summary}");
        }
        let uri = format!("{period}&org_id={root}");
        let summary = as_user(&app, "unit", "GET", &uri, None).await;
        assert_eq!(summary["data"]["rows"], json!([]), "{uri}: {summary}");
    })
    .await
    .unwrap();
}
