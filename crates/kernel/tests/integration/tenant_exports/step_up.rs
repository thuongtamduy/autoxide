//! Lấy bản sao toàn bộ dữ liệu của khách (xin xuất, tải về, tạo link) là việc nhạy cảm: người vừa xác nhận lại, API key
//! không làm được — REST và MCP như nhau. Xem danh sách, trạng thái, huỷ thì không đòi.

use super::*;

use autoxide_kernel::access::Principal;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::StepUp;

async fn app_step_up(test: &TestDatabase) -> TestApp {
    let window = Duration::from_mins(15);
    let person = |id: u128| Principal::new(Uuid::from_u128(id), ["kernel.data.export".to_owned()]);
    TestApp::builder(test)
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
        .tenant("acme")
        .principal_in(
            "acme",
            "fresh",
            person(11).with_step_up(StepUp::new(Some(Timestamp::now()), window)),
        )
        .principal_in(
            "acme",
            "stale",
            person(12).with_step_up(StepUp::new(
                Some(Timestamp::now() - Duration::from_mins(60)),
                window,
            )),
        )
        .principal_in("acme", "key", person(13).via_api_key(Uuid::from_u128(0x6b)))
        // "Xem như": người xem nhìn qua phiên vừa xác nhận của người khác.
        .principal_in(
            "acme",
            "viewer",
            person(16)
                .with_step_up(StepUp::new(Some(Timestamp::now()), window))
                .viewed_by(Uuid::from_u128(17)),
        )
        // Agent chạy bằng API key: tạo link tải chờ người duyệt.
        .principal_in(
            "acme",
            "agent_key",
            person(14)
                .with_actor_kind(autoxide_kernel::access::ActorKind::Agent)
                .via_api_key(Uuid::from_u128(0x6c)),
        )
        .build()
        .await
        .unwrap()
}

async fn tool(app: &TestApp, who: &str, name: &str, input: Value) -> String {
    let mcp = app.mcp(who).await.unwrap();
    let result = mcp.call_tool(autoxide_testkit::tool(name, input)).await.unwrap();
    let shown = format!("{result:?}");
    if result.is_error == Some(true) { shown } else { String::from("ok") }
}

#[tokio::test]
async fn xuat_du_lieu_doi_xac_nhan_lai_va_api_key_khong_lam_duoc() {
    TestDatabase::run(async |test| {
        let app = app_step_up(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());

        // Xin xuất: phiên cũ → 401 `step_up_required`, key → 403 `step_up_not_delegable`, phiên mới → 201.
        for (who, status, code) in [
            ("stale", StatusCode::UNAUTHORIZED, Some("step_up_required")),
            ("key", StatusCode::FORBIDDEN, Some("step_up_not_delegable")),
        ] {
            let (got, body) = call(&app, Method::POST, &base, who, None).await;
            assert_eq!((got, body["code"].as_str()), (status, code), "REST {who}: {body}");
        }
        let shown = tool(&app, "stale", "kernel.export_tenant", serde_json::json!({})).await;
        assert!(shown.contains("step_up_required"), "MCP stale: {shown}");
        // Tool xin xuất luôn từ chối API key nên không hiện với key; tool xem trạng thái thì hiện.
        for who in ["key", "agent_key"] {
            let mcp = app.mcp(who).await.unwrap();
            let shown = mcp.list_all_tools().await.unwrap();
            assert!(shown.iter().any(|tool| tool.name == "kernel.get_tenant_export"), "{who}");
            assert!(shown.iter().all(|tool| tool.name != "kernel.export_tenant"), "{who}");
            let input = autoxide_testkit::tool("kernel.export_tenant", serde_json::json!({}));
            let refused = mcp.call_tool(input).await.unwrap_err();
            assert!(refused.to_string().contains("Unknown tool"), "{who}: {refused}");
        }
        assert!(actors(&acme, "kernel.tenant_export_requested").await.is_empty());
        let (status, export) = call(&app, Method::POST, &base, "fresh", None).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}

        // Xem, liệt kê: không đòi (không trao dữ liệu).
        for who in ["stale", "key"] {
            let (status, body) = call(&app, Method::GET, &format!("{base}/{id}"), who, None).await;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            let (status, body) = call(&app, Method::GET, &base, who, None).await;
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            let shown =
                tool(&app, who, "kernel.get_tenant_export", serde_json::json!({"export_id": id}))
                    .await;
            assert_eq!(shown, "ok", "{who}");
        }

        // Tải về, tạo link: như xin xuất.
        for (who, status, code) in [
            ("stale", StatusCode::UNAUTHORIZED, "step_up_required"),
            ("key", StatusCode::FORBIDDEN, "step_up_not_delegable"),
        ] {
            for (method, path) in [
                (Method::GET, format!("{base}/{id}/content")),
                (Method::POST, format!("{base}/{id}/link")),
            ] {
                let (got, body) = call(&app, method.clone(), &path, who, None).await;
                assert_eq!(
                    (got, body["code"].as_str()),
                    (status, Some(code)),
                    "{method} {path} {who}"
                );
            }
            let shown = tool(
                &app,
                who,
                "kernel.create_tenant_export_link",
                serde_json::json!({"export_id": id}),
            )
            .await;
            assert!(shown.contains(code), "MCP link {who}: {shown}");
        }
        // "Xem như" (chỉ đọc): tải về là đọc, nhưng vẫn đòi chính người xem vừa xác nhận.
        let (got, body) =
            call(&app, Method::GET, &format!("{base}/{id}/content"), "viewer", None).await;
        assert_eq!(
            (got, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_viewing")),
            "{body}"
        );
        let (status, body) =
            call(&app, Method::POST, &format!("{base}/{id}/link"), "fresh", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer = app
            .request(Method::GET, &format!("{base}/{id}/content"))
            .token("fresh")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}

// Agent chạy bằng API key xin link tải → 202 chờ duyệt; người vừa xác nhận lại duyệt; agent gửi lại kèm
// `Autoxide-Approval` → 200 (lệnh đã có người duyệt qua được bước xác nhận lại); gửi lần nữa bằng cùng phiếu → từ chối.
#[tokio::test]
async fn agent_xin_link_xuat_qua_nguoi_duyet_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app_step_up(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let (status, export) = call(&app, Method::POST, &base, "fresh", None).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let link = format!("{base}/{id}/link");

        let (status, asked) = call(&app, Method::POST, &link, "agent_key", None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
        let approval = asked["data"]["id"].as_str().unwrap().to_owned();
        // Người duyệt phiên cũ: không duyệt được (duyệt cũng đòi vừa xác nhận lại).
        let refused = app
            .post(&format!("/api/v1/kernel/approvals/{approval}/approve"))
            .token("stale")
            .json(serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNAUTHORIZED, "{}", refused.json());
        assert_eq!(refused.json()["code"], "step_up_required");
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{approval}/approve"))
            .token("fresh")
            .json(serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.json());

        let resend = || {
            app.request(Method::POST, &link)
                .token("agent_key")
                .header("Autoxide-Approval", approval.as_str())
                .send()
        };
        let used = resend().await.unwrap();
        assert_eq!(used.status_code(), StatusCode::OK, "{}", used.json());
        assert!(used.json()["data"]["url"].is_string(), "{}", used.json());
        let again = resend().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::CONFLICT, "{}", again.json());
        assert_eq!(again.json()["code"], "kernel.approval_invalid");
    })
    .await
    .unwrap();
}
