//! Quản lý endpoint qua REST / MCP (không lộ secret, lần gửi mới nhất, cách ly khách, giao lại).

use super::*;

#[tokio::test]
async fn quan_ly_qua_api_khong_lo_secret() {
    TestDatabase::run(async |test| {
        // `admin`: có `webhooks.manage`; `nobody`: không có permission nào.
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .user("nobody", 1, &[])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let call = async |method: &str, path: &str, who: &str, body: Option<Value>| {
            let method = Method::from_name(method).unwrap();
            let mut request = app
                .request(method, &format!("/api/v1/webhooks{path}"))
                .token(who)
                .header("content-type", "application/json");
            if let Some(body) = body {
                request = request.bytes(body.to_string());
            }
            let answer = request.send().await.unwrap();
            let json = if answer.body().is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(answer.body()).unwrap()
            };
            (answer.status_code(), json)
        };

        let (status, _) = call("GET", "", "nobody", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, events) = call("GET", "/events", "admin", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(events["data"].as_array().unwrap().iter().any(|event| event["name"] == DEMO_EVENT));
        // Sổ event là một trang theo tên: theo `next_cursor` tới hết không trùng không sót,
        // `order=desc` ngược lại.
        let mut walked: Vec<Vec<String>> = Vec::new();
        for order in ["asc", "desc"] {
            let first = format!("/events?limit=2&order={order}");
            let mut uri = first.clone();
            let mut seen = Vec::new();
            loop {
                let (status, page) = call("GET", &uri, "admin", None).await;
                assert_eq!(status, StatusCode::OK, "{page}");
                let rows = page["data"].as_array().unwrap();
                assert!(rows.len() <= 2);
                seen.extend(rows.iter().map(|row| row["name"].as_str().unwrap().to_owned()));
                match page["pagination"]["next_cursor"].as_str() {
                    Some(cursor) => uri = format!("{first}&cursor={cursor}"),
                    None => break,
                }
            }
            walked.push(seen);
        }
        let all: Vec<String> = events["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_owned())
            .collect();
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert!(all.len() > 2);
        assert_eq!((&walked[0], &all), (&sorted, &sorted));
        assert_eq!(walked[1], sorted.iter().rev().cloned().collect::<Vec<_>>());

        let body = json!({"url": "https://example.com/h", "events": [DEMO_EVENT]});
        let (status, created) = call("POST", "", "admin", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(created["data"]["secret"].as_str().unwrap().starts_with("whsec_"));
        let id = created["data"]["id"].as_str().unwrap().to_owned();

        let (status, list) = call("GET", "", "admin", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["data"][0]["id"], id.as_str());
        assert!(list["data"][0].get("secret").is_none());
        let (status, changed) =
            call("PATCH", &format!("/{id}"), "admin", Some(json!({"disabled": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(changed["data"]["disabled_at"].is_string());
        let (status, deliveries) = call("GET", &format!("/{id}/deliveries"), "admin", None).await;
        assert_eq!((status, deliveries["data"].clone()), (StatusCode::OK, json!([])));
        let (status, secret) = call("POST", &format!("/{id}/secret"), "admin", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(secret["data"]["secret"], created["data"]["secret"]);
        let (status, _) = call("DELETE", &format!("/{id}"), "admin", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, missing) = call("GET", &format!("/{id}"), "admin", None).await;
        assert_eq!(
            (status, missing["code"].clone()),
            (StatusCode::NOT_FOUND, json!("webhooks.endpoint_not_found"))
        );
    })
    .await
    .unwrap();
}

/// Đề bài giao diện B3: mỗi endpoint kèm lần gửi mới nhất (không phải gọi `/deliveries` cho
/// từng endpoint), lọc endpoint theo trạng thái.
#[tokio::test]
async fn endpoint_kem_lan_gui_moi_nhat_va_loc_trang_thai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let post = async |url: &str| {
            let body = json!({"url": url, "events": [DEMO_EVENT]});
            let answer =
                app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED);
            answer.json()["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()
        };
        let busy = post("https://example.com/busy").await;
        let quiet = post("https://example.com/quiet").await;
        let now = Timestamp::now();
        for (minutes, status, code) in [(10, "failed", Some(500)), (1, "succeeded", Some(204))] {
            let row = DeliveryRow {
                tenant_id: TenantKey::new(app.default_tenant().id()),
                id: Uuid::now_v7(),
                endpoint_id: busy,
                event_id: Uuid::now_v7(),
                event_name: DEMO_EVENT.to_owned(),
                body: "{}".to_owned(),
                status: status.to_owned(),
                attempts: 1,
                response_status: code,
                last_error: None,
                response_body: None,
                created_at: now - Duration::from_mins(minutes),
                last_attempt_at: Some(now),
                delivered_at: None,
                retry_from: None,
                body_kept_since: None,
                event_org_id: None,
                endpoint_version: None,
            };
            let transaction = app.default_tenant().db().begin_write().await.unwrap();
            transaction.insert(row).exec().await.unwrap();
            transaction.commit().await.unwrap();
        }
        let disable = json!({"disabled": true});
        let path = format!("/api/v1/webhooks/{quiet}");
        let answer = app.patch(&path).token("admin").json(disable).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let list = app.get("/api/v1/webhooks?order=asc").token("admin").send().await.unwrap();
        let rows = list.json()["data"].clone();
        assert_eq!(rows[0]["last_delivery"]["status"], "succeeded");
        assert_eq!(rows[0]["last_delivery"]["response_status"], 204);
        assert!(rows[1]["last_delivery"].is_null(), "{rows}");
        let one = app.get(&format!("/api/v1/webhooks/{busy}")).token("admin").send().await.unwrap();
        assert_eq!(one.json()["data"]["last_delivery"]["status"], "succeeded");

        let active = app.get("/api/v1/webhooks?status=active").token("admin").send().await.unwrap();
        let ids: Vec<_> =
            active.json()["data"].as_array().unwrap().iter().map(|r| r["id"].clone()).collect();
        assert_eq!(ids, [json!(busy)]);
        let off = app.get("/api/v1/webhooks?status=disabled").token("admin").send().await.unwrap();
        assert_eq!(off.json()["data"][0]["id"], json!(quiet));
    })
    .await
    .unwrap();
}

/// event của khách `a` chỉ tạo lần gửi tới endpoint của `a` (khách `b` có
/// endpoint nghe cùng event mà không nhận gì); secret ký lưu đã mã hoá; người của `b` không đọc
/// được endpoint của `a`.
#[tokio::test]
async fn event_khach_a_khong_gui_toi_endpoint_khach_b() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &["webhooks.manage"])
            .user_in("b", "admin-b", 2, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let marker = "marker-hook-a";
        let mut ids = Vec::new();
        for (who, description) in [("admin-a", marker), ("admin-b", "b")] {
            let body = json!({"url": "https://example.com/hook", "description": description, "events": [DEMO_EVENT]});
            let answer = app.post("/api/v1/webhooks").token(who).json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
            ids.push(answer.json()["data"]["id"].as_str().unwrap().to_owned());
        }
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let stored = all_tenants(a.database()).read().find::<EndpointRow>().all().await.unwrap();
        let mine: Vec<_> = stored.iter().filter(|row| row.tenant_id == TenantKey::new(a.id())).collect();
        assert_eq!(mine.len(), 1);
        assert!(mine[0].secret.starts_with("sealed:v1:"), "the signing secret is stored encrypted");

        let event = Delivered::new(a.clone(), "demo", DEMO_EVENT.to_owned(), json!({"after": {}}));
        let owners = crate::scope::Owners::new(
            crate::tests::no_account_module(
                autoxide_kernel::unstable::access::PermissionCatalog::default(),
            ),
            &EventCatalog::default(),
        );
        let fanout = Fanout {
            owners: Arc::new(owners),
            outbox: Outbox::standalone("webhooks", crate::events::all()),
            keep_bodies_days: crate::config::DEFAULT_KEEP_BODIES_DAYS,
        };
        fanout.handle(&event).await.unwrap();
        let in_a = deliveries(a.database()).await;
        let in_a: Vec<_> = in_a.into_iter().filter(|row| row.tenant_id == TenantKey::new(a.id())).collect();
        assert_eq!(in_a.len(), 1);
        assert_eq!(in_a[0].endpoint_id.to_string(), ids[0]);
        assert!(deliveries(b.database()).await.is_empty());

        let seeded = [("id", ids[0].clone())];
        let violations = autoxide_testkit::leak_check(&app, "admin-b", marker, &seeded).await.unwrap();
        assert_eq!(violations, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Bàn kỹ thuật: lần gửi đã hỏng hẳn được gửi lại bằng tay (cùng thân, cùng
/// `webhook-id`); lần gửi đang chờ thì không; danh sách cả khách lọc theo trạng thái.
#[tokio::test]
async fn gui_lai_lan_giao_da_hong() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let receiver = Receiver::default();
        receiver.answers.lock().unwrap().push(502);
        let url = receiver.start().await;
        let input = NewEndpoint {
            org_id: None,
            headers: Default::default(),
            url,
            description: String::new(),
            events: vec!["*".to_owned()],
        };
        setup.service.create(&setup.tenant, &admin(), input).await.unwrap();
        setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
        let id = deliveries(&setup.database).await[0].id;

        // Đang chờ: không gửi lại được.
        let busy = setup.service.redeliver(&setup.tenant, &admin(), id).await.unwrap_err();
        assert_eq!(busy.code(), "webhooks.delivery_in_progress");

        let last = crate::delivery::MAX_ATTEMPTS;
        assert!(setup.sender.run(&job(&setup.database, id, last)).await.is_err());
        let page = autoxide_kernel::pagination::PageRequest::try_from(
            autoxide_kernel::pagination::PageQuery::default(),
        )
        .unwrap();
        let failed = setup
            .service
            .all_deliveries(&setup.tenant, &admin(), &status("failed"), &page)
            .await
            .unwrap();
        assert_eq!(failed.data.len(), 1);
        assert!(
            setup
                .service
                .all_deliveries(&setup.tenant, &admin(), &status("succeeded"), &page)
                .await
                .unwrap()
                .data
                .is_empty()
        );
        assert!(
            setup
                .service
                .all_deliveries(&setup.tenant, &admin(), &status("lost"), &page)
                .await
                .is_err()
        );

        let again = setup.service.redeliver(&setup.tenant, &admin(), id).await.unwrap();
        assert_eq!(again.status, "pending");
        // Job mới đã xếp: hai job (lần đầu và lần gửi lại).
        let jobs = count_rows(&setup.database, "SELECT COUNT(*) AS n FROM webhooks_jobs").await;
        assert_eq!(jobs, 2);
        setup.sender.run(&job(&setup.database, id, 1)).await.unwrap();
        let row = find_delivery(&setup.database, id).await.unwrap().unwrap();
        assert_eq!(row.status, "succeeded");
        let requests = receiver.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].0["webhook-id"], requests[1].0["webhook-id"]);
        assert_eq!(requests[0].1, requests[1].1, "cùng thân");

        let missing =
            setup.service.redeliver(&setup.tenant, &admin(), Uuid::now_v7()).await.unwrap_err();
        assert_eq!(missing.code(), "webhooks.delivery_not_found");
    })
    .await
    .unwrap();
}

/// Bộ lọc danh sách lần gửi chỉ theo `status`.
fn status(status: &str) -> crate::service::DeliveryFilter {
    crate::service::DeliveryFilter { status: Some(status.to_owned()), ..Default::default() }
}
