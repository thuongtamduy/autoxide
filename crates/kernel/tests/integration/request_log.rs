//! Nhật ký request theo khách: ghi đường dẫn mẫu, không ghi thân, query
//! hay token; lệnh MCP ghi `mcp:<tool>`, không ghi tham số; lọc theo `actor_kind`, API key, lần cấp hỗ trợ và
//! phiên "xem như".

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use autoxide_kernel::access::{AccessPath, ActorKind, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Validate;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

/// Something private.
#[derive(Deserialize, Validate, ToSchema)]
struct EchoInput {
    /// A value that must never reach the log.
    secret: String,
}

struct Shop;

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), Error> {
        context.tools({
            vec![
                Tool::new(
                    "echo",
                    "Echo a value.",
                    |_: TenantContext, _: Principal, input: EchoInput| async move {
                        if input.secret == "fail" {
                            return Err(Error::conflict("shop.echo_refused", "Refused."));
                        }
                        Ok(json!({ "length": input.secret.len() }))
                    },
                )
                .for_any_signed_in(),
            ]
        })?;
        Ok(())
    }
}

const KEY: u128 = 77;

/// Danh sách nhật ký (ghi bất đồng bộ): hỏi lại tới khi có ít nhất `count` dòng khớp `query`.
async fn logged(app: &TestApp, query: &str, count: usize) -> Vec<Value> {
    for _ in 0..100 {
        let page = app
            .get(&format!("/api/v1/kernel/devtools/requests?{query}"))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
        let rows = page.json()["data"].as_array().unwrap().clone();
        if rows.len() >= count {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("the log never got {count} rows for `{query}`");
}

#[tokio::test]
async fn request_log_khong_luu_than_va_token() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(5), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(KEY))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .principal("robot-token-xyz", robot)
            .module(Shop)
            .build()
            .await
            .unwrap();
        let put = app
            .put("/api/v1/me/flags/hint.private")
            .token("robot-token-xyz")
            .header("idempotency-key", "key-1")
            .json(json!({"value": "body-secret"}))
            .send()
            .await
            .unwrap();
        assert_eq!(put.status_code(), StatusCode::OK, "{}", put.json());
        let denied = app
            // Tham số query lạ: bị từ chối (403 trước khi xét tham số), và không vào nhật ký.
            .get("/api/v1/kernel/devtools/requests?token=query-secret")
            .token("robot-token-xyz")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        let rows = logged(&app, "actor_kind=agent", 2).await;
        let text = serde_json::to_string(&rows).unwrap();
        for secret in ["query-secret", "body-secret", "robot-token-xyz", "hint.private"] {
            assert!(!text.contains(secret), "`{secret}` leaked into the log: {text}");
        }
        let flag = rows.iter().find(|row| row["method"] == "PUT").unwrap();
        assert_eq!(flag["path"], "/api/v1/me/flags/{key}");
        assert_eq!(flag["status"], 200);
        assert_eq!(flag["actor_kind"], "agent");
        assert_eq!(flag["api_key_id"], Uuid::from_u128(KEY).to_string());
        assert_eq!(flag["idempotency_key"], "key-1");
        assert!(flag["request_id"].is_string());
        let refused = rows.iter().find(|row| row["method"] == "GET").unwrap();
        assert_eq!(
            (refused["status"].as_u64(), refused["code"].as_str()),
            (Some(403), Some("permission_denied"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_mcp_ghi_dung_ten_tool_khong_ghi_tham_so() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(5), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(KEY))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .principal("robot", robot)
            .module(Shop)
            .build()
            .await
            .unwrap();
        let client = app.mcp("robot").await.unwrap();
        client.call_tool(tool("shop.echo", json!({"secret": "tool-secret"}))).await.unwrap();
        let failed = client.call_tool(tool("shop.echo", json!({"secret": "fail"}))).await.unwrap();
        assert_eq!(failed.is_error, Some(true));
        client.cancel().await.unwrap();

        let rows = logged(&app, "path=mcp:shop.echo", 2).await;
        let text = serde_json::to_string(&rows).unwrap();
        assert!(!text.contains("tool-secret"), "tham số lọt vào nhật ký: {text}");
        assert!(rows.iter().all(|row| row["method"] == "MCP" && row["actor_kind"] == "agent"));
        let codes: Vec<Option<&str>> = rows.iter().map(|row| row["code"].as_str()).collect();
        assert_eq!(codes, [Some("shop.echo_refused"), None], "mới trước");
        // `POST /mcp` bao ngoài không ghi thêm dòng.
        let all = logged(&app, "actor_kind=agent", 2).await;
        assert!(all.iter().all(|row| row["path"] != "/mcp"), "{all:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loc_nhat_ky_theo_actor_kind_va_key() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(5), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(KEY))
            .with_actor_kind(ActorKind::Agent);
        let service = Principal::new(Uuid::from_u128(6), Vec::<String>::new())
            .via_api_key(Uuid::from_u128(KEY + 1))
            .with_actor_kind(ActorKind::Service);
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .principal("robot", robot)
            .principal("service", service)
            // Bài này đếm các lần đọc: giữ cả đọc thành công trên SQLite (mặc định `auto` bỏ).
            .setting("AUTOXIDE_REQUEST_LOG_READS", "all")
            .build()
            .await
            .unwrap();
        for who in ["robot", "service", "service"] {
            app.get("/api/v1/me/flags").token(who).send().await.unwrap();
        }
        assert_eq!(logged(&app, "actor_kind=service", 2).await.len(), 2);
        let robot = logged(&app, &format!("api_key_id={}", Uuid::from_u128(KEY)), 1).await;
        assert_eq!(robot.len(), 1);
        assert_eq!(robot[0]["actor_kind"], "agent");
        let both = logged(&app, "actor_kind=agent,service&path=/api/v1/me/flags", 3).await;
        assert_eq!(both.len(), 3);
        let wrong = app
            .get("/api/v1/kernel/devtools/requests?actor_kind=robot")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loc_nhat_ky_theo_nhom_ma_trang_thai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .user("nobody", 2, &[])
            .setting("AUTOXIDE_REQUEST_LOG_READS", "all")
            .build()
            .await
            .unwrap();
        // Một lần 200, một lần 403.
        app.get("/api/v1/me/flags").token("nobody").send().await.unwrap();
        let denied =
            app.get("/api/v1/kernel/devtools/requests").token("nobody").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        let client_errors = logged(&app, "status_class=4xx", 1).await;
        assert!(
            client_errors.iter().all(|row| (400..500).contains(&row["status"].as_u64().unwrap()))
        );
        assert!(client_errors.iter().any(|row| row["status"] == 403));
        let ok = logged(&app, "status_class=2xx&path=/api/v1/me/flags", 1).await;
        assert!(ok.iter().all(|row| row["status"] == 200));
        // Không có lỗi máy chủ nào.
        let none = app
            .get("/api/v1/kernel/devtools/requests?status_class=5xx")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(none.status_code(), StatusCode::OK);
        assert!(
            none.json()["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["status"].as_u64().unwrap() >= 500)
        );

        let wrong = app
            .get("/api/v1/kernel/devtools/requests?status_class=6xx")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(wrong.json()["errors"][0]["field"], "status_class");
        // Mọi lỗi của bộ lọc và tham số trang báo một lần.
        let all = app
            .get("/api/v1/kernel/devtools/requests?actor_kind=robot&status_class=6xx&limit=0")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(all.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<String> = all.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["actor_kind", "status_class", "limit"], "{}", all.json());
    })
    .await
    .unwrap();
}

/// `AUTOXIDE_REQUEST_LOG_READS`: `auto` (mặc định) bỏ lần đọc thành công khi database là SQLite (một bên ghi cho mọi
/// thứ) và giữ trên Postgres; `none` bỏ ở cả hai; lệnh ghi và lỗi luôn được ghi.
#[tokio::test]
async fn lay_mau_chi_ghi_lenh_ghi_va_loi() {
    TestDatabase::run(async |test| {
        let sqlite = test.url().starts_with("sqlite");
        // Mọi vòng dùng chung một database: vòng giữ lần đọc đứng sau vòng không giữ.
        let rounds = [("none", false), ("auto", !sqlite), ("all", true)];
        for (round, (reads, keeps_reads)) in rounds.into_iter().enumerate() {
            let app = TestApp::builder(test)
                .user("admin", 1, &["kernel.devtools.read"])
                .user("nobody", 2, &[])
                .setting("AUTOXIDE_REQUEST_LOG_READS", reads)
                .build()
                .await
                .unwrap();
            let read = app.get("/api/v1/me/flags").token("nobody").send().await.unwrap();
            assert_eq!(read.status_code(), StatusCode::OK);
            let denied =
                app.get("/api/v1/kernel/devtools/requests").token("nobody").send().await.unwrap();
            assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
            let write = app
                .put("/api/v1/me/flags/hint.sample")
                .token("nobody")
                .json(json!({"value": "seen"}))
                .send()
                .await
                .unwrap();
            assert_eq!(write.status_code(), StatusCode::OK, "{}", write.json());
            // Dòng ghi theo lô nền, theo thứ tự: khi lệnh ghi (sau cùng) đã có thì lần đọc (nếu giữ) cũng đã có.
            let rows = logged(&app, "path=/api/v1/me/flags/{key}", round + 1).await;
            assert!(rows.iter().all(|row| row["method"] == "PUT"), "{reads}");
            let refused = logged(&app, "status_class=4xx", 1).await;
            assert!(refused.iter().any(|row| row["status"] == 403), "{reads}");
            let ok_reads = app
                .get("/api/v1/kernel/devtools/requests?status_class=2xx&path=/api/v1/me/flags")
                .token("admin")
                .send()
                .await
                .unwrap()
                .json();
            let kept = !ok_reads["data"].as_array().unwrap().is_empty();
            assert_eq!(kept, keeps_reads, "{reads} on {}: {ok_reads}", test.url());
        }
    })
    .await
    .unwrap();
}

/// Mỗi thao tác của một lần cấp hỗ trợ và của một phiên "xem như" truy được qua `access_id` / `view_session_id`
/// (REST và tool MCP cùng kết quả); dòng của phiên xem ghi người xem là người dùng; response của phiên xem mang
/// `Autoxide-View-As`, kể cả khi lệnh ghi bị từ chối.
#[tokio::test]
async fn truy_theo_lan_cap_ho_tro_va_phien_xem_nhu() {
    TestDatabase::run(async |test| {
        let grant = Uuid::from_u128(0x6a);
        let session = Uuid::from_u128(0x5e);
        let viewer = Uuid::from_u128(9);
        let support = Principal::new(Uuid::from_u128(7), Vec::<String>::new())
            .with_access(AccessPath::Support(grant));
        let viewing = Principal::new(Uuid::from_u128(8), Vec::<String>::new())
            .viewed_by(viewer)
            .in_view_session(session);
        let app = TestApp::builder(test)
            .user("admin", 1, &["kernel.devtools.read"])
            .principal("support", support)
            .principal("viewing", viewing)
            // Đọc thành công thường không ghi; của lần cấp và phiên xem thì luôn ghi.
            .setting("AUTOXIDE_REQUEST_LOG_READS", "none")
            .build()
            .await
            .unwrap();
        for who in ["support", "support", "admin"] {
            let read = app.get("/api/v1/me/flags").token(who).send().await.unwrap();
            assert_eq!(read.status_code(), StatusCode::OK);
            assert_eq!(read.header("autoxide-view-as"), "", "not viewing: no header");
        }
        let read = app.get("/api/v1/me/flags").token("viewing").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        assert_eq!(read.header("autoxide-view-as"), session.to_string());
        let write = app
            .put("/api/v1/me/flags/hint.sample")
            .token("viewing")
            .json(json!({"value": "seen"}))
            .send()
            .await
            .unwrap();
        assert_eq!(write.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(write.json()["code"], "read_only_access");
        assert_eq!(write.header("autoxide-view-as"), session.to_string());

        let granted = logged(&app, &format!("access_id={grant}"), 2).await;
        assert_eq!(granted.len(), 2, "{granted:?}");
        assert!(granted.iter().all(|row| row["access"] == "support"
            && row["actor_kind"] == "support"
            && row["access_id"] == grant.to_string()
            && row["view_session_id"].is_null()));
        let viewed = logged(&app, &format!("view_session_id={session}"), 2).await;
        assert_eq!(viewed.len(), 2, "{viewed:?}");
        assert!(viewed.iter().all(|row| row["user_id"] == viewer.to_string()
            && row["view_session_id"] == session.to_string()
            && row["access"] == "direct"));
        assert_eq!(viewed[0]["code"], "read_only_access", "newest first");
        // Lần đọc thành công của người vào thẳng không ghi (`none`); lỗi của họ thì ghi, với `direct`, không lần cấp,
        // không phiên xem.
        let reads = logged(&app, "path=/api/v1/me/flags", 3).await;
        assert!(
            reads.iter().all(|row| row["user_id"] != Uuid::from_u128(1).to_string()),
            "{reads:?}"
        );
        let wrong = app
            .get("/api/v1/kernel/devtools/requests?status_class=6xx")
            .token("admin")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let errors = logged(&app, "status=422", 1).await;
        assert_eq!(errors[0]["user_id"], Uuid::from_u128(1).to_string());
        assert_eq!(errors[0]["access"], "direct");
        assert!(errors[0]["access_id"].is_null() && errors[0]["view_session_id"].is_null());

        // Tool MCP lọc như REST.
        let client = app.mcp("admin").await.unwrap();
        let page = client
            .call_tool(tool("kernel.request_log", json!({ "access_id": grant })))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let ids = |rows: &[Value]| rows.iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
        assert_eq!(ids(page["data"].as_array().unwrap()), ids(&granted));
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Tool MCP gọi dưới lần cấp hỗ trợ / phiên xem ghi đúng đường vào; uỷ quyền cũng luôn ghi lần đọc; người xem mà module
/// xác thực chưa đặt phiên vẫn được ghi (không header). Lần vào giữ kín không bao giờ vào nhật ký, kể cả với `all`.
#[tokio::test]
async fn mcp_uy_quyen_va_giu_kin_trong_nhat_ky() {
    TestDatabase::run(async |test| {
        let grant = Uuid::from_u128(0x6b);
        let hidden = Uuid::from_u128(0x6c);
        let delegation = Uuid::from_u128(0x6d);
        let session = Uuid::from_u128(0x5f);
        let support = Principal::new(Uuid::from_u128(7), Vec::<String>::new())
            .with_access(AccessPath::Support(grant));
        let viewing = Principal::new(Uuid::from_u128(8), Vec::<String>::new())
            .viewed_by(Uuid::from_u128(9))
            .in_view_session(session);
        let unnamed = Principal::new(Uuid::from_u128(10), Vec::<String>::new())
            .viewed_by(Uuid::from_u128(11));
        let delegate = Principal::new(Uuid::from_u128(12), Vec::<String>::new())
            .with_access(AccessPath::Delegation(delegation));
        let concealed = Principal::new(Uuid::from_u128(13), Vec::<String>::new())
            .with_access(AccessPath::Support(hidden))
            .concealed();
        // Hai vòng chung một database: số dòng mốc tăng theo vòng.
        for (round, reads) in ["none", "all"].into_iter().enumerate() {
            let app = TestApp::builder(test)
                .user("admin", 1, &["kernel.devtools.read"])
                .principal("support", support.clone())
                .principal("viewing", viewing.clone())
                .principal("unnamed", unnamed.clone())
                .principal("delegate", delegate.clone())
                .principal("concealed", concealed.clone())
                .module(Shop)
                .setting("AUTOXIDE_REQUEST_LOG_READS", reads)
                .build()
                .await
                .unwrap();
            for who in ["support", "viewing"] {
                let client = app.mcp(who).await.unwrap();
                client.call_tool(tool("shop.echo", json!({"secret": "x"}))).await.unwrap();
                client.cancel().await.unwrap();
            }
            let unnamed_read = app.get("/api/v1/me/flags").token("unnamed").send().await.unwrap();
            assert_eq!(unnamed_read.status_code(), StatusCode::OK);
            assert_eq!(unnamed_read.header("autoxide-view-as"), "", "no session named");
            app.get("/api/v1/me/flags").token("delegate").send().await.unwrap();
            // Giữ kín: đọc, ghi bị từ chối, tool MCP — không dòng nào.
            app.get("/api/v1/me/flags").token("concealed").send().await.unwrap();
            app.get("/api/v1/kernel/devtools/requests").token("concealed").send().await.unwrap();
            let client = app.mcp("concealed").await.unwrap();
            client.call_tool(tool("shop.echo", json!({"secret": "fail"}))).await.unwrap();
            client.cancel().await.unwrap();

            let support_rows =
                logged(&app, &format!("access_id={grant}&path=mcp:shop.echo"), round + 1).await;
            assert_eq!(support_rows[0]["access"], "support", "{reads}");
            let viewed = logged(&app, &format!("view_session_id={session}"), round + 1).await;
            assert_eq!(viewed[0]["path"], "mcp:shop.echo", "{reads}");
            assert_eq!(viewed[0]["user_id"], Uuid::from_u128(9).to_string());
            let delegated = logged(&app, &format!("access_id={delegation}"), round + 1).await;
            assert_eq!(delegated[0]["access"], "delegation", "{reads}");
            // Dòng của người xem không có phiên: ghi theo người xem (đọc thành công vẫn ghi với `none`). Dòng này đứng
            // trước dòng uỷ quyền trong hàng, nên đã có khi dòng uỷ quyền có.
            let all = logged(&app, "path=/api/v1/me/flags", 1).await;
            assert!(
                all.iter().any(|row| row["user_id"] == Uuid::from_u128(11).to_string()
                    && row["view_session_id"].is_null()),
                "{reads}: {all:?}"
            );
            // Hàng ghi theo thứ tự: mọi dòng của lần vào giữ kín (gửi trước) đã được xử lý.
            let marker = app
                .get("/api/v1/kernel/devtools/requests?status_class=6xx")
                .token("admin")
                .send()
                .await
                .unwrap();
            assert_eq!(marker.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            logged(&app, "status=422", round + 1).await;
            let leaked = app
                .get(&format!("/api/v1/kernel/devtools/requests?access_id={hidden}"))
                .token("admin")
                .send()
                .await
                .unwrap()
                .json();
            assert_eq!(leaked["data"], json!([]), "{reads}: {leaked}");
            let leaked = app
                .get("/api/v1/kernel/devtools/requests?limit=200")
                .token("admin")
                .send()
                .await
                .unwrap()
                .json();
            assert!(
                leaked["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["user_id"] != Uuid::from_u128(13).to_string()),
                "{reads}: {leaked}"
            );
        }
    })
    .await
    .unwrap();
}
