//! Hai lần sửa endpoint cùng lúc không đưa token của địa chỉ cũ sang địa chỉ mới; sửa / xoá theo phiên bản (REST `If-Match`,
//! MCP `version`); endpoint bắt đầu hỏng ghi event đúng một lần mỗi chuỗi hỏng. Chạy trên SQLite và Postgres.

use std::collections::BTreeMap;

use autoxide_testkit::tool;

use super::*;
use crate::health::FAILING_AFTER;

async fn endpoint_row(database: &Database, id: Uuid) -> EndpointRow {
    let read = all_tenants(database).read_latest();
    read.find::<EndpointRow>().filter(EndpointRow::ID.eq(id)).one().await.unwrap().unwrap()
}

async fn endpoint(setup: &Setup, url: String) -> Uuid {
    let input = NewEndpoint {
        org_id: None,
        url,
        description: String::new(),
        events: vec![DEMO_EVENT.to_owned()],
        headers: BTreeMap::new(),
    };
    setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint.id
}

const OLD: &str = "https://old.example.com/hook";
const NEW: &str = "https://new.example.com/hook";

/// Đặt token cho bên nhận cũ chạy đua với đổi địa chỉ sang máy mới. Thứ tự nào thì cũng như hai lệnh chạy lần lượt: token còn
/// trên endpoint chỉ khi lệnh đặt token chạy SAU lệnh đổi địa chỉ — không bao giờ vì lệnh đổi địa chỉ đọc bản cũ chưa có token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lan_sua_cung_luc_khong_dua_token_cu_sang_dia_chi_moi() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        for _ in 0..12 {
            let id = endpoint(&setup, OLD.to_owned()).await;
            let token = BTreeMap::from([("x-token".to_owned(), "for-the-old-one".to_owned())]);
            let with_token = EndpointChanges { headers: Some(token), ..Default::default() };
            let moved = EndpointChanges { url: Some(NEW.to_owned()), ..Default::default() };
            let admin = admin();
            let (first, second) = tokio::join!(
                setup.service.update(&setup.tenant, &admin, id, with_token, None),
                setup.service.update(&setup.tenant, &admin, id, moved, None),
            );
            let (first, second) = (first.unwrap(), second.unwrap());
            let row = endpoint_row(&setup.database, id).await;
            assert_eq!(row.url, NEW);
            // Lệnh đặt token trả về địa chỉ nó đã ghi lên: địa chỉ cũ thì lệnh đổi địa chỉ chạy sau, phải bỏ token.
            if first.url == OLD {
                assert_eq!(row.header_names, "[]", "the token of {OLD} would reach {NEW}");
                assert_eq!(row.headers, None);
                assert!(second.header_names.is_empty());
            } else {
                assert_eq!(first.header_names, ["x-token"]);
            }
        }
    })
    .await
    .unwrap();
}

/// Bản tất định của bài trên: lệnh đổi địa chỉ bắt đầu trong lúc lệnh đặt token chưa commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_dia_chi_cho_lan_ghi_token_dang_do() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let id = endpoint(&setup, OLD.to_owned()).await;
        let holding = setup.tenant.db().begin_write().await.unwrap();
        holding
            .update::<EndpointRow>()
            .set(EndpointRow::HEADER_NAMES, r#"["x-token"]"#.to_owned())
            .set(EndpointRow::HEADERS, Some("sealed-for-the-old-one".to_owned()))
            .filter(EndpointRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        let (service, tenant) = (setup.service.clone(), setup.tenant.clone());
        let moving = tokio::spawn(async move {
            let moved = EndpointChanges { url: Some(NEW.to_owned()), ..Default::default() };
            service.update(&tenant, &admin(), id, moved, None).await
        });
        // Cho lệnh kia tới chỗ chờ (có tới hay chưa thì kết quả đúng vẫn phải như nhau).
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!moving.is_finished());
        holding.commit().await.unwrap();
        let after = moving.await.unwrap().unwrap();
        assert!(after.header_names.is_empty());
        let row = endpoint_row(&setup.database, id).await;
        assert_eq!((row.url.as_str(), row.headers), (NEW, None));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_va_xoa_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let created = app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/webhooks/{id}");
        let read = app.get(&path).token("admin").send().await.unwrap();
        let stale_tag = read.header("etag").to_owned();
        let stale = read.json()["data"]["version"].as_str().unwrap().to_owned();
        assert_eq!(stale_tag, format!("\"{stale}\""));

        // Tool MCP: `version` đúng thì đổi được, cũ thì bị từ chối và không ghi gì; thiếu thì ghi đè như trước.
        let mcp = app.mcp("admin").await.unwrap();
        let change = |description: &str, version: Option<&str>| {
            let mut input = json!({"id": id, "description": description});
            if let Some(version) = version {
                input["version"] = json!(version);
            }
            mcp.call_tool(tool("webhooks.update_endpoint", input))
        };
        let changed = change("one", Some(&stale)).await.unwrap().structured_content.unwrap();
        assert_eq!(changed["data"]["description"], "one", "{changed}");
        let refused = format!("{:?}", change("two", Some(&stale)).await);
        assert!(refused.contains("precondition_failed"), "{refused}");
        let forced = change("three", None).await.unwrap().structured_content.unwrap();
        assert_eq!(forced["data"]["description"], "three", "{forced}");

        // Xoá: phiên bản cũ → 412 (REST) / `precondition_failed` (MCP), endpoint còn nguyên.
        let delete = |tag: String| app.delete(&path).token("admin").header("if-match", &tag).send();
        let answer = delete(stale_tag).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::PRECONDITION_FAILED, "{}", answer.text());
        assert_eq!(answer.json()["code"], "precondition_failed");
        let input = json!({"id": id, "version": stale});
        let refused = format!("{:?}", mcp.call_tool(tool("webhooks.delete_endpoint", input)).await);
        assert!(refused.contains("precondition_failed"), "{refused}");
        let read = app.get(&path).token("admin").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        let answer = delete(read.header("etag").to_owned()).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());
        let answer = delete("*".to_owned()).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Payload của các event `webhooks.endpoint_failing`.
async fn failing_events(database: &Database) -> Vec<Value> {
    let sql =
        "SELECT payload FROM webhooks_events WHERE name = 'webhooks.endpoint_failing' ORDER BY id";
    let rows: Vec<(String,)> = all_tenants(database).read_latest().sql(sql).all().await.unwrap();
    rows.iter().map(|(raw,)| serde_json::from_str(raw).unwrap()).collect()
}

/// Cho mọi lần gửi được thử lại ngay (bỏ lần chờ sau chuỗi lỗi).
async fn no_wait(database: &Database) {
    let transaction = all_tenants(database).begin_write().await.unwrap();
    transaction.update::<EndpointRow>().set(EndpointRow::RETRY_AFTER, None).exec().await.unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn bat_dau_hong_bao_mot_lan_moi_chuoi() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        let id = endpoint(&setup, receiver.start().await).await;
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let delivery = deliveries(&setup.database).await[0].id;
        let limit = usize::try_from(FAILING_AFTER).unwrap();
        let fail = async |times: usize| {
            for _ in 0..times {
                receiver.answers.lock().unwrap().push(500);
                no_wait(&setup.database).await;
                assert!(setup.sender.run(&job(&setup.database, delivery, 2)).await.is_err());
            }
        };
        fail(limit - 1).await;
        assert!(failing_events(&setup.database).await.is_empty());
        fail(3).await;
        let told = failing_events(&setup.database).await;
        assert_eq!(told.len(), 1, "{told:?}");
        let after = &told[0]["after"];
        assert_eq!(
            (&after["endpoint_id"], &after["failures"]),
            (&json!(id), &json!(FAILING_AFTER))
        );
        assert!(after["org_id"].is_null() && !after["url"].as_str().unwrap().contains("/hook"));
        // Lần gửi hỏng hẳn sau đó: cùng chuỗi hỏng, không báo nữa.
        receiver.answers.lock().unwrap().push(500);
        no_wait(&setup.database).await;
        let last = job(&setup.database, delivery, crate::delivery::MAX_ATTEMPTS);
        assert!(setup.sender.run(&last).await.is_err());
        assert!(endpoint_row(&setup.database, id).await.failing_since.is_some());
        assert_eq!(failing_events(&setup.database).await.len(), 1);

        // Gửi được rồi hỏng lại: chuỗi mới, báo lần nữa.
        no_wait(&setup.database).await;
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let next = deliveries(&setup.database).await.into_iter().map(|row| row.id).max().unwrap();
        setup.sender.run(&job(&setup.database, next, 1)).await.unwrap();
        // Lần gửi hỏng hẳn ngay (hết lần thử) trước khi đủ ngưỡng: báo từ lần đó, rồi qua ngưỡng cũng không báo lại.
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let third = deliveries(&setup.database).await.into_iter().map(|row| row.id).max().unwrap();
        receiver.answers.lock().unwrap().push(500);
        let last = job(&setup.database, third, crate::delivery::MAX_ATTEMPTS);
        assert!(setup.sender.run(&last).await.is_err());
        assert_eq!(failing_events(&setup.database).await.len(), 2);
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let fourth = deliveries(&setup.database).await.into_iter().map(|row| row.id).max().unwrap();
        for _ in 0..limit {
            receiver.answers.lock().unwrap().push(500);
            no_wait(&setup.database).await;
            assert!(setup.sender.run(&job(&setup.database, fourth, 2)).await.is_err());
        }
        assert_eq!(failing_events(&setup.database).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Địa chỉ trong mạng riêng: máy chủ từ chối gửi, không có lần thử nào — vẫn báo ngay từ lần gửi đầu.
#[tokio::test]
async fn dia_chi_bi_tu_choi_bao_ngay() {
    TestDatabase::run(async |test| {
        let mut setup = setup(test, true).await;
        let id = endpoint(&setup, "http://127.0.0.1:9/hook".to_owned()).await;
        setup.sender.allow_private_networks = false;
        for _ in 0..2 {
            setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
            let newest = deliveries(&setup.database).await.into_iter().map(|row| row.id).max();
            setup.sender.run(&job(&setup.database, newest.unwrap(), 1)).await.unwrap();
        }
        let told = failing_events(&setup.database).await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            told[0]["after"],
            json!({"endpoint_id": id, "url": "http://127.0.0.1:9", "failures": 0, "org_id": null})
        );
    })
    .await
    .unwrap();
}
