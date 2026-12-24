//! Lệnh ghi có điều kiện (`If-Match`, tham số `version` của tool): bản ghi đã đổi thì 412 và không có gì được ghi.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, DPO, app, purpose, rest};

async fn send(
    app: &TestApp,
    (method, uri): (&str, &str),
    etag: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let uri = format!("/api/v1/privacy{uri}");
    let answer = app
        .request(Method::from_name(method).unwrap(), &uri)
        .token("dpo")
        .header("if-match", etag)
        .json(body.clone())
        .send()
        .await
        .unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), json)
}

/// `ETag` của `uri`; thân mang cùng giá trị ở trường `field`.
async fn etag(app: &TestApp, uri: &str, field: &str) -> String {
    let answer = app.get(&format!("/api/v1/privacy{uri}")).token("dpo").send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    assert_eq!(answer.json()["data"][field].as_str().unwrap(), etag.trim_matches('"'), "{uri}");
    etag
}

/// `command` với phiên bản cũ bị từ chối, với phiên bản vừa đọc thì chạy.
async fn stale_then_fresh(
    app: &TestApp,
    (read, field): (&str, &str),
    command: (&str, &str),
    body: Value,
) {
    let (status, refused) = send(app, command, "\"1\"", &body).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (StatusCode::PRECONDITION_FAILED, Some("precondition_failed")),
        "{command:?}: {refused}"
    );
    let etag = etag(app, read, field).await;
    let (status, done) = send(app, command, &etag, &body).await;
    assert!(status.is_success(), "{command:?}: {status} {done}");
}

#[tokio::test]
async fn yeu_cau_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "restrict"});
        let (_, made) = rest(&app, "POST", "/me/requests", "ada", Some(body)).await;
        let uri = format!("/requests/{}", made["data"]["id"].as_str().unwrap());
        let read = (uri.as_str(), "version");
        let dpo = Uuid::from_u128(DPO);
        for (method, path, body) in [
            ("PATCH", "", json!({"assignee_id": dpo})),
            ("POST", "/extend", json!({"days": 3, "reason": "Two systems"})),
            ("POST", "/close", json!({"outcome": "completed", "resolution": "Done"})),
            ("POST", "/lift", json!({"reason": "Withdrawn"})),
        ] {
            stale_then_fresh(&app, read, (method, &format!("{uri}{path}")), body).await;
        }
        // Đã gỡ rồi: gọi lại với phiên bản cũ vẫn trả yêu cầu, không ghi gì.
        let body = json!({"reason": "Withdrawn"});
        let (status, _) = send(&app, ("POST", &format!("{uri}/lift")), "\"1\"", &body).await;
        assert_eq!(status, StatusCode::OK);

        // Địa chỉ của người gửi thay chờ xác nhận.
        let ada = Uuid::from_u128(ADA);
        let body = json!({"kind": "user", "value": ada.to_string()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let body = json!({"basis": "court decision 1"});
        rest(&app, "PUT", &format!("/subjects/{ada}/representative"), "dpo", Some(body)).await;
        let body = json!({
            "user_id": ada, "kind": "access", "channel": "paper", "contact_email": "rep@example.com",
            "guardian": {"relation": "guardian", "name": "Representative"},
        });
        let (status, made) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let uri = format!("/requests/{}", made["data"]["id"].as_str().unwrap());
        let command = format!("{uri}/contact/confirm");
        let body = json!({"reason": "Called back"});
        stale_then_fresh(&app, (&uri, "version"), ("POST", &command), body).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ho_so_va_muc_dich_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let uri = format!("/purposes/{}", created["id"].as_str().unwrap());
        let read = (uri.as_str(), "etag");
        stale_then_fresh(&app, read, ("PATCH", &uri), json!({"name": "News"})).await;
        let notices = format!("{uri}/notices");
        let body = json!({"text": "New text", "data_kinds": ["email"]});
        stale_then_fresh(&app, read, ("POST", &notices), body).await;

        let content = super::dossiers::complete_content(&app, "processing_impact").await;
        let body = json!({"kind": "processing_impact", "title": "One", "content": content});
        let (_, made) = rest(&app, "POST", "/dossiers", "dpo", Some(body.clone())).await;
        let uri = format!("/dossiers/{}", made["data"]["id"].as_str().unwrap());
        let read = (uri.as_str(), "etag");
        for (method, path, body) in [
            ("PATCH", "", json!({"title": "Two"})),
            ("POST", "/finalize", json!({})),
            ("POST", "/submission", json!({"reference": "R1"})),
        ] {
            stale_then_fresh(&app, read, (method, &format!("{uri}{path}")), body).await;
        }
        let (_, made) = rest(&app, "POST", "/dossiers", "dpo", Some(body)).await;
        let uri = format!("/dossiers/{}", made["data"]["id"].as_str().unwrap());
        stale_then_fresh(&app, (&uri, "etag"), ("DELETE", &uri), json!({})).await;
        let (status, _) = rest(&app, "GET", &uri, "dpo", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_nhan_version() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, made) =
            rest(&app, "PUT", "/controller", "dpo", Some(json!({"name": "Example Co."}))).await;
        let version = made["data"]["version"].as_str().unwrap();
        let client = app.mcp("dpo").await.unwrap();
        let set = async |name: &str, version: &str| {
            let input = json!({"name": name, "version": version});
            let answer = client.call_tool(tool("privacy.set_controller_profile", input)).await;
            answer.unwrap()
        };
        let done = set("Example Trading Co.", version).await;
        assert_ne!(done.is_error, Some(true), "{done:?}");
        // Bản vừa đọc đã cũ: không ghi, và lỗi mang bản hiện tại.
        let refused = set("Other name", version).await;
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        let text = format!("{refused:?}");
        assert!(
            text.contains("precondition_failed") && text.contains("Example Trading Co."),
            "{text}"
        );
        let (_, kept) = rest(&app, "GET", "/controller", "dpo", None).await;
        assert_eq!(kept["data"]["name"], "Example Trading Co.");

        let body = json!({"kind": "access"});
        let (_, made) = rest(&app, "POST", "/me/requests", "ada", Some(body)).await;
        let input = json!({
            "id": made["data"]["id"], "outcome": "completed", "resolution": "Sent", "version": "1",
        });
        let refused = client.call_tool(tool("privacy.close_request", input)).await.unwrap();
        assert!(format!("{refused:?}").contains("precondition_failed"), "{refused:?}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Giao yêu cầu cho ai đó ghi `privacy.request_assigned` nêu người mới, người cũ; lệnh không đổi người thì không ghi.
#[tokio::test]
async fn giao_yeu_cau_ghi_event() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, made) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let id = made["data"]["id"].as_str().unwrap();
        let (dpo, clerk) = (Uuid::from_u128(DPO), Uuid::from_u128(0xc1e));
        for body in [
            json!({"assignee_id": dpo}),
            json!({"assignee_id": dpo, "responded": true}),
            json!({"assignee_id": clerk}),
        ] {
            let (status, body) =
                rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let sql =
            "SELECT payload FROM privacy_events WHERE name = 'privacy.request_assigned' ORDER BY id";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let people: Vec<(Value, Value)> = rows
            .iter()
            .map(|(payload,)| serde_json::from_str::<Value>(payload).unwrap())
            .inspect(|event| assert_eq!(event["request_id"], id))
            .map(|event| (event["previous_assignee_id"].clone(), event["assignee_id"].clone()))
            .collect();
        assert_eq!(people, [(Value::Null, json!(dpo)), (json!(dpo), json!(clerk))]);
    })
    .await
    .unwrap();
}
