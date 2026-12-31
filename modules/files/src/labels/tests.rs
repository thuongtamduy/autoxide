//! Nhãn qua REST và MCP (cả hai database): gắn, gỡ, một dạng viết, trần; lọc danh sách và liệt kê nhãn đang dùng đúng phạm vi người
//! gọi và khách; gắn đồng thời không mất nhãn, không vượt trần; nhãn theo file qua thùng rác và mất khi xoá hẳn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::edit::tests::{library, picture, tool};
use crate::testing::{no_limits, service, upload};

async fn change(app: &TestApp, who: &str, id: &str, body: Value) -> (StatusCode, Value) {
    let path = format!("/api/v1/files/{id}/labels");
    let answer = app.patch(&path).token(who).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn get(app: &TestApp, who: &str, path: &str) -> (StatusCode, Value) {
    let answer = app.get(&format!("/api/v1/files{path}")).token(who).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// ID các file của một trang danh sách.
fn ids(page: &Value) -> Vec<&str> {
    page["data"].as_array().unwrap().iter().map(|file| file["id"].as_str().unwrap()).collect()
}

/// (nhãn, số file) của một trang nhãn.
fn counts(page: &Value) -> Vec<(&str, u64)> {
    let read = |one: &'_ Value| one["files"].as_u64().unwrap();
    let rows = page["data"].as_array().unwrap();
    rows.iter().map(|one| (one["label"].as_str().unwrap(), read(one))).collect()
}

async fn stored(tenant: &TenantContext) -> usize {
    tenant.db().read_latest().find::<LabelRow>().all().await.unwrap().len()
}

#[test]
fn mot_nhan_mot_cach_viet() {
    assert_eq!(check_label("  Ảnh BÌA ").as_deref(), Some("ảnh bìa"));
    // Dấu viết rời (NFD) là cùng nhãn.
    assert_eq!(check_label("a\u{0309}nh"), check_label("Ảnh"));
    assert_ne!(check_label("anh"), check_label("ảnh"));
    assert!(check_label(&"x".repeat(50)).is_some());
    for bad in ["", "   ", "a\nb", "a\u{0}", "a\u{200B}b", &"x".repeat(51)] {
        assert_eq!(check_label(bad), None, "{bad:?}");
    }
}

#[tokio::test]
async fn gan_go_loc_va_liet_ke() {
    TestDatabase::run(async |test| {
        let app = library(test).await;
        let (one, two) = (picture(&app, "ada", "1.png").await, picture(&app, "ada", "2.png").await);
        let eves = picture(&app, "eve", "3.png").await;
        let cats = picture(&app, "cat", "4.png").await;

        let (status, body) =
            change(&app, "ada", &one, json!({"add": ["Logo", " logo ", "Ảnh bìa"]})).await;
        assert_eq!(
            (status, &body["data"]["labels"]),
            (StatusCode::OK, &json!(["logo", "ảnh bìa"])),
            "{body}"
        );
        // Gửi lại: không đổi gì, kể cả phiên bản.
        let (_, again) =
            change(&app, "ada", &one, json!({"add": ["LOGO"], "remove": ["không có"]})).await;
        assert_eq!(again["data"], body["data"]);
        let input = json!({"id": two, "add": ["logo", "nháp"]});
        let done = tool(&app, "ada", "change_file_labels", input).await.unwrap();
        assert_eq!(done["data"]["labels"], json!(["logo", "nháp"]));
        let (_, done) =
            change(&app, "ada", &two, json!({"remove": ["Nháp"], "add": ["banner"]})).await;
        assert_eq!(done["data"]["labels"], json!(["banner", "logo"]));
        change(&app, "eve", &eves, json!({"add": ["logo", "riêng của eve"]})).await;
        change(&app, "cat", &cats, json!({"add": ["logo", "khách khác"]})).await;

        // Lọc: trong số file mình thấy, không phân biệt hoa thường; cùng kết quả ở tool.
        let (_, mine) = get(&app, "ada", "?label=LOGO").await;
        assert_eq!(ids(&mine), [&two[..], &one]);
        let by_tool = tool(&app, "ada", "list_files", json!({"label": "Logo"})).await.unwrap();
        assert_eq!(ids(&by_tool), ids(&mine));
        let (_, page) = get(&app, "ada", "?label=logo&limit=1&count=true").await;
        assert_eq!((ids(&page), &page["pagination"]["total"]), (vec![&two[..]], &json!(2)));
        let cursor = page["pagination"]["next_cursor"].as_str().unwrap();
        let (_, rest) = get(&app, "ada", &format!("?label=logo&limit=1&cursor={cursor}")).await;
        assert_eq!(ids(&rest), [&one[..]]);
        let (_, all) = get(&app, "boss", "?label=logo").await;
        assert_eq!(ids(&all), [&eves[..], &two, &one]);
        let (_, none) = get(&app, "ada", "?label=ri%C3%AAng%20c%E1%BB%A7a%20eve").await;
        assert!(ids(&none).is_empty());
        let long = format!("?label={}", "x".repeat(51));
        assert_eq!(get(&app, "ada", &long).await.0, StatusCode::UNPROCESSABLE_ENTITY);

        // Nhãn đang dùng: của mình; người quản lý thấy của cả khách, không thấy khách khác. Nhiều file nhất trước.
        let (_, mine) = get(&app, "ada", "/labels").await;
        assert_eq!(counts(&mine), [("logo", 2), ("banner", 1), ("ảnh bìa", 1)]);
        let by_tool = tool(&app, "ada", "list_labels", json!({})).await.unwrap();
        assert_eq!(by_tool["data"], mine["data"]);
        let (_, all) = get(&app, "boss", "/labels?count=true").await;
        assert_eq!(counts(&all)[0], ("logo", 3));
        assert_eq!(all["pagination"]["total"], 4, "{all}");
        let mut walked = Vec::new();
        let mut path = "/labels?limit=1".to_owned();
        loop {
            let (_, page) = get(&app, "boss", &path).await;
            walked.extend(page["data"].as_array().unwrap().clone());
            let Some(next) = page["pagination"]["next_cursor"].as_str() else { break };
            path = format!("/labels?limit=1&cursor={next}");
        }
        assert_eq!(json!(walked), all["data"]);

        // Thùng rác: không tính, không lọc ra; khôi phục thì trở lại; xoá hẳn thì mất.
        let tenant = app.tenant("a").await.unwrap();
        let before = stored(&tenant).await;
        app.delete(&format!("/api/v1/files/{two}")).token("ada").send().await.unwrap();
        assert_eq!(counts(&get(&app, "ada", "/labels").await.1), [("logo", 1), ("ảnh bìa", 1)]);
        assert_eq!(ids(&get(&app, "ada", "?label=logo").await.1), [&one[..]]);
        let (status, _) = change(&app, "ada", &two, json!({"add": ["x"]})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        app.post(&format!("/api/v1/files/{two}/restore")).token("ada").send().await.unwrap();
        assert_eq!(ids(&get(&app, "ada", "?label=banner").await.1), [&two[..]]);
        app.delete(&format!("/api/v1/files/{two}")).token("ada").send().await.unwrap();
        app.delete(&format!("/api/v1/files/trash/{two}")).token("ada").send().await.unwrap();
        assert_eq!(stored(&tenant).await, before - 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_va_gioi_han() {
    TestDatabase::run(async |test| {
        let app = library(test).await;
        let id = picture(&app, "ada", "1.png").await;
        // Người khác và khách khác: như không có file; không quyền nào: 403, kể cả khi tham số cũng sai.
        for who in ["eve", "cat"] {
            let (status, body) = change(&app, who, &id, json!({"add": ["x"]})).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("files.file_not_found"))
            );
            let input = json!({"id": id, "add": ["x"]});
            assert_eq!(
                tool(&app, who, "change_file_labels", input).await.unwrap_err(),
                "files.file_not_found"
            );
        }
        assert_eq!(
            change(&app, "nobody", &id, json!({"add": ["x"]})).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(get(&app, "nobody", "/labels?limit=0").await.0, StatusCode::FORBIDDEN);
        assert!(tool(&app, "nobody", "list_labels", json!({})).await.is_err());
        assert_eq!(
            change(&app, "boss", &id, json!({"add": ["của quản lý"]})).await.0,
            StatusCode::OK
        );

        for (body, fields) in [
            (json!({}), vec!["add"]),
            (json!({"add": ["", "ok"], "remove": ["a\nb"]}), vec!["add[0]", "remove[0]"]),
            (json!({"add": ["Một"], "remove": ["một"]}), vec!["remove"]),
        ] {
            let (status, bad) = change(&app, "ada", &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
            let errors = bad["errors"].as_array().unwrap();
            let told: Vec<&str> = errors.iter().map(|one| one["field"].as_str().unwrap()).collect();
            assert_eq!(told, fields);
        }
        let many: Vec<String> = (0..20).map(|n| format!("nhãn {n}")).collect();
        let (status, full) = change(&app, "ada", &id, json!({"add": many})).await;
        assert_eq!(
            (status, full["code"].as_str()),
            (StatusCode::CONFLICT, Some("files.too_many_labels"))
        );
        // Gỡ bớt trong cùng lệnh thì vừa.
        let (status, full) =
            change(&app, "ada", &id, json!({"add": many, "remove": ["của quản lý"]})).await;
        assert_eq!(status, StatusCode::OK, "{full}");
        assert_eq!(full["data"]["labels"].as_array().unwrap().len(), LABELS_MAX);
        assert_eq!(change(&app, "ada", &id, json!({"add": ["nữa"]})).await.0, StatusCode::CONFLICT);
    })
    .await
    .unwrap();
}

/// Nhiều người gắn cùng lúc: không nhãn nào mất, bảng tìm và dòng file luôn khớp, trần không bị vượt, mỗi lần đổi một event.
#[tokio::test]
async fn gan_dong_thoi_khong_mat_nhan() {
    TestDatabase::run(async |test| {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let file = upload(&files, &tenant, &ada, "a.txt", "text/plain", b"x").await;
        let rows = async || {
            let read = tenant.db().read_latest();
            let rows = read.find::<LabelRow>().order_asc(LabelRow::LABEL).all().await.unwrap();
            let mut labels: Vec<String> = rows.into_iter().map(|row| row.label).collect();
            labels.sort();
            labels
        };
        let changed = async || {
            let events = crate::attachments::tests::events(&database).await;
            events.iter().filter(|name| *name == "files.file_updated").count()
        };
        let label = |n: usize| [format!("n{n:02}")];
        let adds: Vec<[String; 1]> = (0..8).map(label).collect();
        let calls = adds.iter().map(|one| files.change_labels(&tenant, &ada, file.id, one, &[]));
        for result in futures_util::future::join_all(calls).await {
            result.unwrap();
        }
        let now = files.get(&tenant, &ada, file.id).await.unwrap();
        assert_eq!((labels_of(&now).len(), changed().await), (8, 8));
        assert_eq!(rows().await, labels_of(&now));

        // Cùng một nhãn từ nhiều phía: gắn một lần.
        let calls = (0..6).map(|_| files.change_labels(&tenant, &ada, file.id, &adds[0], &adds[1]));
        for result in futures_util::future::join_all(calls).await {
            result.unwrap();
        }
        assert_eq!(changed().await, 9);

        // Còn chỗ cho 13 nhãn, 20 lệnh tranh nhau.
        let more: Vec<[String; 1]> = (20..40).map(label).collect();
        let calls = more.iter().map(|one| files.change_labels(&tenant, &ada, file.id, one, &[]));
        let results = futures_util::future::join_all(calls).await;
        assert_eq!(results.iter().filter(|one| one.is_ok()).count(), 13);
        for error in results.into_iter().filter_map(Result::err) {
            assert_eq!(error.code(), "files.too_many_labels");
        }
        let now = files.get(&tenant, &ada, file.id).await.unwrap();
        assert_eq!(labels_of(&now).len(), LABELS_MAX);
        assert_eq!(rows().await, labels_of(&now));
    })
    .await
    .unwrap();
}
