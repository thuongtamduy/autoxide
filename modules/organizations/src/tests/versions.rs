//! Sửa / xoá có điều kiện (`If-Match`, tham số `version` của tool), và đọc lại sau khi ghi không gặp bản sao trễ. Cả
//! SQLite và Postgres.

use super::*;

const GROUPS: [&str; 2] = ["organizations.units.read", "organizations.groups.manage"];

/// Gọi với `If-Match: etag` (rỗng: không gửi); trả trạng thái, `ETag`, thân.
async fn with_version(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    etag: &str,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let uri = format!("/api/v1/organizations{uri}");
    let mut request = app.request(Method::from_name(method).unwrap(), &uri).token(who);
    if !etag.is_empty() {
        request = request.header("if-match", etag);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), etag, body)
}

/// Đọc `uri` lấy `ETag`, sửa bằng `change` để bản ghi đổi, xoá bằng `ETag` cũ (412) rồi `ETag` mới (`gone`).
async fn stale_then_fresh(
    app: &TestApp,
    uri: &str,
    who: &str,
    change: (&str, Value),
    gone: StatusCode,
) {
    let (status, old, body) = with_version(app, "GET", uri, who, "", None).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    assert_eq!(body["data"]["version"].as_str().unwrap(), old.trim_matches('"'), "{uri}");
    let (status, new, body) = with_version(app, change.0, uri, who, &old, Some(change.1)).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    assert!(!new.is_empty() && new != old, "{uri}: {old} → {new}");
    let (status, _, body) = with_version(app, "DELETE", uri, who, &old, None).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (StatusCode::PRECONDITION_FAILED, Some("precondition_failed")),
        "{uri}: {body}"
    );
    let (status, _, body) = with_version(app, "DELETE", uri, who, &new, None).await;
    assert_eq!(status, gone, "{uri}: {body}");
}

#[tokio::test]
async fn xoa_theo_phien_ban_da_doc() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.user("boss", 9, &GROUPS)).await;
        let tree = tree(&app).await;

        let body = json!({"name": "North"});
        let group =
            id(&expect(&app, "POST", "/groups", "boss", Some(body), StatusCode::CREATED).await);
        let change = ("PATCH", json!({"name": "North 2"}));
        let uri = format!("/groups/{group}");
        stale_then_fresh(&app, &uri, "boss", change, StatusCode::NO_CONTENT).await;

        let body = json!({"code": "kiosk", "name": "Kiosk"});
        expect(&app, "POST", "/unit-types", "admin", Some(body), StatusCode::CREATED).await;
        let change = ("PUT", json!({"name": "Kiosk 2"}));
        stale_then_fresh(&app, "/unit-types/kiosk", "admin", change, StatusCode::NO_CONTENT).await;

        // Cài đặt: phiên bản là của giá trị chính nút đặt; kế thừa thì không có `ETag`, và `If-Match` nào cũng 412.
        let uri = format!("/units/{}/settings/organizations.currency", tree.s1);
        let (status, none, body) = with_version(&app, "GET", &uri, "admin", "", None).await;
        assert_eq!((status, none.as_str()), (StatusCode::OK, ""), "{body}");
        assert!(body["data"]["version"].is_null(), "{body}");
        let (status, _, _) = with_version(&app, "DELETE", &uri, "admin", "\"1\"", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        expect(&app, "PUT", &uri, "admin", Some(json!({"value": "VND"})), StatusCode::OK).await;
        let change = ("PUT", json!({"value": "USD"}));
        stale_then_fresh(&app, &uri, "admin", change, StatusCode::OK).await;
        let (_, etag, body) = with_version(&app, "GET", &uri, "admin", "", None).await;
        assert_eq!((etag.as_str(), &body["data"]["value"]), ("", &Value::Null), "{body}");
    })
    .await
    .unwrap();
}

/// Thêm hay bỏ nút của nhóm là đổi nhóm: `ETag` đổi theo, kẻo người đọc giữ số thành viên cũ (304) hay xoá nhóm họ thấy
/// một tập nút khác.
#[tokio::test]
async fn doi_thanh_vien_doi_phien_ban_nhom() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.user("boss", 9, &GROUPS)).await;
        let tree = tree(&app).await;
        let body = json!({"name": "North"});
        let group =
            id(&expect(&app, "POST", "/groups", "boss", Some(body), StatusCode::CREATED).await);
        let uri = format!("/groups/{group}");
        let etag = async || with_version(&app, "GET", &uri, "boss", "", None).await.1;
        let first = etag().await;
        let body = json!({"org_ids": [tree.s1]});
        let members = format!("{uri}/members");
        expect(&app, "POST", &members, "boss", Some(body.clone()), StatusCode::OK).await;
        let second = etag().await;
        expect(&app, "POST", &members, "boss", Some(body), StatusCode::OK).await;
        assert_eq!(etag().await, second, "thêm lại nút đã có không đổi gì");
        let member = format!("{members}/{}", tree.s1);
        expect(&app, "DELETE", &member, "boss", None, StatusCode::NO_CONTENT).await;
        let third = etag().await;
        assert!(first != second && second != third, "{first} {second} {third}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_nhan_version() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.user("boss", 9, &GROUPS)).await;
        let tree = tree(&app).await;
        let body = json!({"name": "North"});
        let group = expect(&app, "POST", "/groups", "boss", Some(body), StatusCode::CREATED).await;
        let tool_call = async |who: &str, name: &str, mut input: Value, version: &str| {
            input["version"] = json!(version);
            let client = app.mcp(who).await.unwrap();
            let name = format!("organizations.{name}");
            let result = client.call_tool(tool(&name, input)).await.unwrap();
            (result.is_error != Some(true), format!("{result:?}"), result.structured_content)
        };
        let fresh = group["data"]["version"].as_str().unwrap();
        let unit =
            expect(&app, "GET", &format!("/units/{}", tree.s1), "admin", None, StatusCode::OK)
                .await;
        let unit_version = unit["data"]["version"].as_str().unwrap();
        let group = json!({"id": group["data"]["id"]});
        let renamed = |input: &Value| {
            let mut input = input.clone();
            input["name"] = json!("Renamed");
            input
        };
        for (who, name, input, version) in [
            ("boss", "update_group", renamed(&group), fresh),
            ("admin", "update_unit", renamed(&json!({"id": tree.s1})), unit_version),
        ] {
            let (done, text, _) = tool_call(who, name, input.clone(), "1").await;
            assert!(!done && text.contains("precondition_failed"), "{name}: {text}");
            let (done, text, result) = tool_call(who, name, input, version).await;
            assert!(done, "{name}: {text}");
            assert_ne!(result.unwrap()["data"]["version"], version, "{name}");
        }
        let (done, text, _) = tool_call("boss", "delete_group", group, fresh).await;
        assert!(!done && text.contains("precondition_failed"), "{text}");
        let key = json!({"id": tree.s1, "key": "organizations.currency"});
        let (done, text, _) = tool_call("admin", "clear_setting", key, "1").await;
        assert!(!done && text.contains("precondition_failed"), "{text}");
        let input = json!({"code": "region"});
        let (done, text, _) = tool_call("admin", "delete_unit_type", input, "1").await;
        assert!(!done && text.contains("precondition_failed"), "{text}");
    })
    .await
    .unwrap();
}

/// Tool đọc một bản ghi đưa đúng `version` mà lệnh sửa, xoá của nó nhận; đơn vị đang kế thừa cài đặt thì chưa có `version`.
#[tokio::test]
async fn tool_doc_dua_version_cho_lenh_sua() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let client = app.mcp("admin").await.unwrap();
        let call = async |name: &str, input: Value| {
            let name = format!("organizations.{name}");
            let result = client.call_tool(tool(&name, input)).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
            result.structured_content.map_or(Value::Null, |content| content["data"].clone())
        };
        let kiosk = json!({"code": "kiosk", "name": "Kiosk"});
        expect(&app, "POST", "/unit-types", "admin", Some(kiosk), StatusCode::CREATED).await;
        let read = call("get_unit_type", json!({"code": "kiosk"})).await;
        assert_eq!(read["name"], "Kiosk");
        let change = json!({"code": "kiosk", "name": "Kiosk 2", "version": read["version"]});
        let changed = call("update_unit_type", change).await;
        assert_ne!(changed["version"], read["version"]);
        call("delete_unit_type", json!({"code": "kiosk", "version": changed["version"]})).await;

        let key = json!({"id": tree.s1, "key": "organizations.currency"});
        let inherited = call("get_unit_setting", key.clone()).await;
        assert_eq!((&inherited["inherited"], &inherited["version"]), (&json!(true), &Value::Null));
        let mut set = key.clone();
        set["value"] = json!("USD");
        call("set_setting", set).await;
        let own = call("get_unit_setting", key.clone()).await;
        assert_eq!((&own["value"], &own["inherited"]), (&json!("USD"), &json!(false)));
        let mut clear = key;
        clear["version"] = own["version"].clone();
        call("clear_setting", clear).await;
    })
    .await
    .unwrap();
}

/// Bản sao đọc đứng yên: câu trả lời của lệnh sửa vẫn là bản vừa ghi, và đặt được cài đặt cho nút vừa tạo.
#[tokio::test]
async fn tra_loi_lenh_sua_khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder.user("boss", 9, &GROUPS)).await;
        let tree = tree(&app).await;
        let body = json!({"name": "North"});
        let group =
            id(&expect(&app, "POST", "/groups", "boss", Some(body), StatusCode::CREATED).await);
        test.freeze_reads(app.database()).await.unwrap();

        let members = format!("/groups/{group}/members");
        let body = json!({"org_ids": [tree.s1]});
        expect(&app, "POST", &members, "boss", Some(body), StatusCode::OK).await;
        let body = json!({"name": "North 2"});
        let uri = format!("/groups/{group}");
        let renamed = expect(&app, "PATCH", &uri, "boss", Some(body), StatusCode::OK).await;
        assert_eq!(renamed["data"]["name"], "North 2");
        assert_eq!(renamed["data"]["member_count"], 1, "{renamed}");

        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Late"});
        let late =
            id(&expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await);
        let uri = format!("/units/{late}/settings/organizations.currency");
        for value in ["VND", "USD"] {
            let set =
                expect(&app, "PUT", &uri, "admin", Some(json!({"value": value})), StatusCode::OK)
                    .await;
            assert_eq!(set["data"]["value"], value, "{set}");
            assert_eq!(set["data"]["source_unit_id"], late.as_str());
        }
    })
    .await
    .unwrap();
}
