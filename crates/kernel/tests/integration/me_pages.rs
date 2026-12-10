//! Danh sách "của tôi" trả theo trang: `/me/flags` theo khoá, `/me/permissions` theo tên — theo `next_cursor` tới hết
//! không trùng không sót, hai chiều; lỗi `prefix` và lỗi tham số trang báo một lần. Cả SQLite và Postgres.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

/// Duyệt hết `uri` (đã có `?limit=…`) theo `next_cursor`; trả trường `field` của mỗi dòng.
async fn walk(app: &TestApp, uri: &str, who: &str, field: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut next = uri.to_owned();
    loop {
        let answer = app.get(&next).token(who).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{next}: {}", answer.text());
        let page = answer.json();
        let limit = page["pagination"]["limit"].as_u64().unwrap();
        let rows = page["data"].as_array().unwrap();
        assert!(rows.len() as u64 <= limit);
        found.extend(rows.iter().map(|row| row[field].as_str().unwrap().to_owned()));
        match page["pagination"]["next_cursor"].as_str() {
            Some(cursor) => next = format!("{uri}&cursor={cursor}"),
            None => return found,
        }
    }
}

fn reversed(items: &[String]) -> Vec<String> {
    items.iter().rev().cloned().collect()
}

#[tokio::test]
async fn danh_sach_cua_toi_phan_trang() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 1, &["kernel.jobs.read", "kernel.tenants.read"])
            .user("bob", 2, &[])
            .build()
            .await
            .unwrap();

        // Cờ: theo khoá, chỉ của chính mình.
        for key in ["hint.c", "hint.a", "tour", "hint.b", "hint_x"] {
            let set = app.request(Method::PUT, &format!("/api/v1/me/flags/{key}")).token("ada");
            assert_eq!(
                set.json(json!({"value": "1"})).send().await.unwrap().status_code(),
                StatusCode::OK
            );
        }
        let other = app.request(Method::PUT, "/api/v1/me/flags/hint.bob").token("bob");
        other.json(json!({"value": "1"})).send().await.unwrap();
        let keys = walk(&app, "/api/v1/me/flags?limit=2", "ada", "key").await;
        assert_eq!(keys, ["hint.a", "hint.b", "hint.c", "hint_x", "tour"]);
        assert_eq!(
            walk(&app, "/api/v1/me/flags?limit=2&order=desc", "ada", "key").await,
            reversed(&keys)
        );
        assert_eq!(
            walk(&app, "/api/v1/me/flags?prefix=hint.&limit=1", "ada", "key").await,
            ["hint.a", "hint.b", "hint.c"]
        );
        let both =
            app.get("/api/v1/me/flags?prefix=Bad&limit=0").token("ada").send().await.unwrap();
        assert_eq!(both.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let mut fields: Vec<String> = both.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        fields.sort();
        assert_eq!(fields, ["limit", "prefix"], "every problem at once");

        // Permission của tôi: theo tên.
        let names = walk(&app, "/api/v1/me/permissions?limit=1", "ada", "name").await;
        assert_eq!(names, ["kernel.jobs.read", "kernel.tenants.read"]);
        let counted =
            app.get("/api/v1/me/permissions?count=true").token("ada").send().await.unwrap();
        let counted: Value = counted.json();
        assert_eq!(counted["pagination"]["total"], 2);
    })
    .await
    .unwrap();
}
