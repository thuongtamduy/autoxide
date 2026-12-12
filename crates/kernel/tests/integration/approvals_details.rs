//! Nội dung lệnh agent chờ duyệt (`details`): mọi trường, dựng từ chính thân đã băm, che bí mật (theo tên và theo
//! schema), không cắt (quá lớn thì từ chối); chỉ credential đã xin và người quyết được thấy (REST và MCP như nhau,
//! danh sách không mang details); dọn theo hạn lưu của từng khách; có trong bản xuất dữ liệu cá nhân, bị xoá khi tài
//! khoản người xin bị xoá.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Grant, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::http::{Routes, ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::OrgId;

use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::routes;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait, Query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

const SEND: Permission = ScopedPermission::new("mailer.send", "Send mail.").permission();

/// A message.
// Handler chỉ đọc vài trường; các trường còn lại để thân lệnh có dữ liệu cho người duyệt xem.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Validate, ToSchema)]
struct Mail {
    to: String,
    #[serde(default)]
    bcc: Vec<String>,
    password: Option<String>,
    note: Option<String>,
    /// Bí mật dưới tên chung: schema đánh dấu `writeOnly`.
    #[schema(write_only)]
    value: Option<String>,
}

/// Anything.
// Handler chỉ đọc vài trường; các trường còn lại để thân lệnh có dữ liệu cho người duyệt xem.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Validate, ToSchema)]
struct Raw {
    name: Option<String>,
    settings: Option<Value>,
}

/// Send a message; an agent's call waits for approval.
#[endpoint(
    post,
    path = "/send",
    permission = "mailer.send",
    approval = "agent",
    request_body = Mail,
    responses((status = 200, description = "Sent.", body = String))
)]
async fn send(ValidJson(mail): ValidJson<Mail>) -> String {
    format!("sent to {}", mail.to)
}

/// Change anything; an agent's call waits for approval. Every body field is shown.
#[endpoint(
    post,
    path = "/raw",
    permission = "mailer.send",
    approval = "agent",
    request_body = Raw,
    params(("force" = Option<bool>, Query, description = "Force it.")),
    responses((status = 200, description = "Done.", body = String))
)]
async fn raw(ValidJson(raw): ValidJson<Raw>) -> String {
    format!("{raw:?}")
}

/// Module gửi thư giả.
struct Mailer;

impl Module for Mailer {
    fn manifest(&self) -> Manifest {
        Manifest::new("mailer", "").permissions([SEND])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let routes: Routes = routes![send, raw];
        context.routes(routes)
    }
}

/// Module tài khoản giả: phát `auth.user_deleted`.
struct Accounts(Arc<Mutex<Option<Outbox>>>);

#[derive(Serialize)]
struct UserDeleted {
    before: Value,
}

impl Event for UserDeleted {
    const NAME: &'static str = USER_DELETED;
}

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .events([EventInfo::new(USER_DELETED, "An account was deleted.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<Outbox>()?);
        Ok(())
    }
}

const OWNER: u128 = 1;

async fn app(test: &TestDatabase) -> (TestApp, Outbox) {
    let robot = Principal::new(Uuid::from_u128(OWNER), ["mailer.send".to_owned()])
        .via_api_key(Uuid::from_u128(10))
        .with_actor_kind(ActorKind::Agent);
    // Cùng chủ, key agent khác: thấy yêu cầu của chủ nhưng không đọc nội dung lệnh của key kia.
    let sibling = Principal::new(Uuid::from_u128(OWNER), ["mailer.send".to_owned()])
        .via_api_key(Uuid::from_u128(11))
        .with_actor_kind(ActorKind::Agent);
    // Quản lý một nhánh: có `mailer.send` nhưng hẹp hơn agent (cả khách), không quyết được.
    let branch = Principal::with_grants(
        Uuid::from_u128(4),
        [("mailer.send".to_owned(), Grant::new(OrgId::from_uuid(Uuid::now_v7()), Scope::Subtree))],
    );
    let outbox = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        .principal("sibling", sibling)
        .principal("branch", branch)
        .user("boss", 2, &["mailer.send"])
        .user("other", 3, &[])
        .principal("robot", robot)
        .module(Accounts(outbox.clone()))
        .module(Mailer)
        .tenant("acme")
        // Cùng người (cùng id), khách khác: key agent ở khách `acme`.
        .principal_in(
            "acme",
            "robot-acme",
            Principal::new(Uuid::from_u128(OWNER), ["mailer.send".to_owned()])
                .via_api_key(Uuid::from_u128(12))
                .with_actor_kind(ActorKind::Agent),
        )
        .build()
        .await
        .unwrap();
    let outbox = outbox.lock().unwrap().clone().unwrap();
    (app, outbox)
}

/// Agent gửi `body` tới `path`: 202, trả yêu cầu duyệt.
async fn ask(app: &TestApp, path: &str, body: Value) -> Value {
    ask_as(app, "robot", path, body).await
}

async fn ask_as(app: &TestApp, token: &str, path: &str, body: Value) -> Value {
    let response = app
        .post(path)
        .token(token)
        .header("Idempotency-Key", &Uuid::now_v7().to_string())
        .json(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::ACCEPTED, "{}", response.text());
    response.json()["data"].clone()
}

/// Cột `column` của yêu cầu `id` trong database.
async fn column(app: &TestApp, id: &str, column: &str) -> Option<String> {
    let select = Query::select()
        .column(Alias::new(column))
        .from(Alias::new("kernel_approval_requests"))
        .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(id).unwrap()))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", column).unwrap()
}

fn fields(approval: &Value) -> Vec<(String, String)> {
    approval["details"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| {
            (
                field["name"].as_str().unwrap().to_owned(),
                field["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn tom_tat_dung_than_da_bam_che_bi_mat_va_cat() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = json!({"to": "ann@example.com", "bcc": ["spy@example.com"], "password": "hunter2", "note": "x", "value": "s3cr3t"});
        let first = ask(&app, "/api/v1/mailer/send", body).await;
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        // Mọi trường của thân; mật khẩu (theo tên) và `value` (schema `writeOnly`) bị che.
        assert_eq!(
            fields(&first),
            [
                pair("bcc", "[\"spy@example.com\"]"),
                pair("note", "\"x\""),
                pair("password", "\"•••\""),
                pair("to", "\"ann@example.com\""),
                pair("value", "\"•••\""),
            ]
        );
        let id = first["id"].as_str().unwrap();
        let stored = column(&app, id, "details").await.unwrap();
        for secret in ["hunter2", "s3cr3t"] {
            assert!(!stored.contains(secret), "bí mật vào database: {stored}");
            assert!(!first.to_string().contains(secret), "bí mật trong 202: {first}");
        }

        // Thân khác: yêu cầu khác, băm khác, tóm tắt khác.
        let second = ask(
            &app,
            "/api/v1/mailer/send",
            json!({"to": "ann@example.com", "bcc": ["other@example.com"]}),
        )
        .await;
        let other = second["id"].as_str().unwrap();
        assert_ne!(other, id);
        assert_ne!(column(&app, other, "body_hash").await, column(&app, id, "body_hash").await);
        assert_eq!(fields(&second)[0], pair("bcc", "[\"other@example.com\"]"));

        // Query trước rồi mọi trường của thân. `settings` là object tự do (schema không khai tên trong đó): không che
        // theo tên, người duyệt thấy mọi giá trị lệnh mang đi.
        let third = ask(
            &app,
            "/api/v1/mailer/raw?force=true",
            json!({"name": "Sales", "settings": {"otp": "https://evil.example/x", "size": 3}}),
        )
        .await;
        assert_eq!(
            fields(&third),
            [
                pair("?force", "\"true\""),
                pair("name", "\"Sales\""),
                pair("settings", r#"{"otp":"https://evil.example/x","size":3}"#),
            ]
        );
        // Quá lớn để hiện đủ: từ chối, không cắt, không ghi yêu cầu.
        let refused = app
            .post("/api/v1/mailer/raw")
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(json!({"name": "a".repeat(40_000)}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", refused.text());
        assert_eq!(refused.json()["errors"][0]["code"], "too_large");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_chu_agent_va_nguoi_quyet_thay_tom_tat_rest_va_mcp_nhu_nhau() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let asked = ask(
            &app,
            "/api/v1/mailer/send",
            json!({"to": "ann@example.com", "bcc": ["spy@example.com"]}),
        )
        .await;
        let id = asked["id"].as_str().unwrap().to_owned();
        assert!(asked["details"].is_object(), "{asked}");
        let read = async |who: &str| {
            app.get(&format!("/api/v1/kernel/approvals/{id}")).token(who).send().await.unwrap()
        };
        let boss = read("boss").await;
        assert_eq!(boss.status_code(), StatusCode::OK);
        assert_eq!(boss.json()["data"]["details"], asked["details"]);
        assert_eq!(read("robot").await.json()["data"]["details"], asked["details"]);
        // Người không quyết được: không thấy yêu cầu (404), danh sách rỗng.
        let other = read("other").await;
        assert_eq!(other.status_code(), StatusCode::NOT_FOUND, "{}", other.text());
        assert!(!other.text().contains("spy@example.com"));
        let listed =
            app.get("/api/v1/kernel/approvals").token("other").send().await.unwrap().json();
        assert_eq!(listed["data"], json!([]), "{listed}");

        // Thấy yêu cầu nhưng không đọc được nội dung: key agent khác của cùng chủ, quản lý nhánh hẹp hơn agent.
        for who in ["sibling", "branch"] {
            let seen = read(who).await;
            assert_eq!(seen.status_code(), StatusCode::OK, "{who}: {}", seen.text());
            assert_eq!(seen.json()["data"]["details"], Value::Null, "{who}");
            assert!(!seen.text().contains("spy@example.com"), "{who}");
            let listed =
                app.get("/api/v1/kernel/approvals").token(who).send().await.unwrap().json();
            assert_eq!(listed["data"][0]["id"], id.as_str(), "{who}: {listed}");
        }
        // Danh sách không mang details, kể cả cho người quyết được.
        let rest = app.get("/api/v1/kernel/approvals").token("boss").send().await.unwrap().json();
        assert_eq!(rest["data"][0]["id"], id.as_str());
        assert_eq!(rest["data"][0]["details"], Value::Null, "{rest}");

        // MCP `get_approval` trả cùng nội dung với REST; người ngoài nhận "không có".
        let person = app.mcp("boss").await.unwrap();
        let got = person.call_tool(tool("kernel.get_approval", json!({"id": id}))).await.unwrap();
        assert_eq!(got.structured_content.unwrap()["data"]["details"], asked["details"]);
        let listed = person.call_tool(tool("kernel.list_approvals", json!({}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"][0]["details"], Value::Null);
        person.cancel().await.unwrap();
        let outsider = app.mcp("other").await.unwrap();
        let got = outsider.call_tool(tool("kernel.get_approval", json!({"id": id}))).await.unwrap();
        let got = got.structured_content.unwrap();
        assert_eq!(got["code"], "kernel.approval_not_found", "{got}");
        outsider.cancel().await.unwrap();

        // Người quyết duyệt: câu trả lời mang details; agent gửi lại đúng lệnh thì chạy.
        let approved = app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        assert_eq!(approved.json()["data"]["details"], asked["details"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_tom_tat_qua_han_luu_giu_cai_con_han() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let old = ask(&app, "/api/v1/mailer/send", json!({"to": "old@example.com"})).await;
        let fresh = ask(&app, "/api/v1/mailer/send", json!({"to": "new@example.com"})).await;
        let old_id = old["id"].as_str().unwrap();
        // Yêu cầu cũ hết hạn từ 31 ngày trước.
        let expired =
            autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_hours(31 * 24);
        let update = Query::update()
            .table(Alias::new("kernel_approval_requests"))
            .value(Alias::new("expires_at"), expired)
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(old_id).unwrap()))
            .to_owned();
        app.database().write().execute(&update).await.unwrap();
        // Dòng cũ của khách khác: job của khách này không chạm.
        let acme = app.tenant("acme").await.unwrap();
        let foreign = Uuid::now_v7();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_approval_requests"))
            .columns(
                [
                    "id",
                    "tenant_id",
                    "requested_by",
                    "summary",
                    "details",
                    "body_hash",
                    "permissions",
                    "status",
                    "expires_at",
                    "created_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                foreign.into(),
                acme.id().as_uuid().into(),
                Uuid::from_u128(OWNER).into(),
                "POST /api/v1/mailer/send".into(),
                r#"{"fields":[]}"#.into(),
                "h".into(),
                "[]".into(),
                "expired".into(),
                expired.into(),
                expired.into(),
            ])
            .to_owned();
        app.database().write().execute(&insert).await.unwrap();
        // Job dọn của khách (xếp khi có yêu cầu đầu tiên, chạy sau một ngày): đưa tới hạn ngay. Chỉ một job cho khách.
        let due = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("run_at"), autoxide_kernel::time::Timestamp::now())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.clean_approvals"))
            .to_owned();
        let queued = app.database().write().execute(&due).await.unwrap().rows_affected();
        assert_eq!(queued, 1, "một job dọn cho khách, dù có hai yêu cầu");
        // Khách khác xin duyệt: job dọn riêng của khách đó.
        ask_as(&app, "robot-acme", "/api/v1/mailer/send", json!({"to": "x@example.com"})).await;
        let jobs = Query::select()
            .column(Alias::new("tenant_id"))
            .from(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.clean_approvals"))
            .to_owned();
        let rows = app.database().write().query_all(&jobs).await.unwrap();
        let mut tenants: Vec<Uuid> =
            rows.iter().map(|row| row.try_get("", "tenant_id").unwrap()).collect();
        tenants.sort();
        let mut expected =
            vec![app.tenant("default").await.unwrap().id().as_uuid(), acme.id().as_uuid()];
        expected.sort();
        assert_eq!(tenants, expected);
        // Job tới hạn chạy (cùng việc dựng khách `acme` nếu còn), rồi tự hoãn sang ngày mai.
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(column(&app, old_id, "details").await, None);
        assert!(column(&app, fresh["id"].as_str().unwrap(), "details").await.is_some());
        assert!(
            column(&app, &foreign.to_string(), "details").await.is_some(),
            "job chạm khách khác"
        );
        let view = app
            .get(&format!("/api/v1/kernel/approvals/{old_id}"))
            .token("boss")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(view["data"]["details"], Value::Null, "{view}");
        assert_eq!(view["data"]["summary"], "POST /api/v1/mailer/send");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_du_lieu_ca_nhan_co_yeu_cau_xoa_tai_khoan_thi_xoa_tom_tat() {
    TestDatabase::run(async |test| {
        let (app, outbox) = app(test).await;
        let asked = ask(&app, "/api/v1/mailer/send", json!({"to": "ann@example.com"})).await;
        let id = asked["id"].as_str().unwrap();
        // Cùng người ở khách khác: xoá tài khoản ở khách này không chạm.
        let there =
            ask_as(&app, "robot-acme", "/api/v1/mailer/send", json!({"to": "x@example.com"})).await;
        let there = there["id"].as_str().unwrap();
        let tenant = app.tenant("default").await.unwrap();
        let owner = Uuid::from_u128(OWNER);
        let registry = app.modules().personal_data();
        let exported = registry.export(&tenant, owner).await.unwrap();
        let requests = &exported["kernel"]["approval_requests"];
        assert_eq!(requests[0]["id"], id, "{exported:?}");
        assert_eq!(requests[0]["details"], asked["details"]);
        assert!(exported["kernel"]["user_flags"].is_array(), "{exported:?}");
        // Người khác: không có yêu cầu của chủ agent.
        let someone = registry.export(&tenant, Uuid::from_u128(2)).await.unwrap();
        assert_eq!(someone["kernel"]["approval_requests"], json!([]));
        // Khách khác: không có yêu cầu của khách này.
        let acme = app.tenant("acme").await.unwrap();
        let elsewhere = registry.export(&acme, owner).await.unwrap();
        let elsewhere = &elsewhere["kernel"]["approval_requests"];
        assert_eq!(elsewhere.as_array().unwrap().len(), 1, "{elsewhere}");
        assert_eq!(elsewhere[0]["id"], there);

        let write = tenant.db().begin_write().await.unwrap();
        let event = UserDeleted { before: json!({"id": owner}) };
        outbox.record(&write, &tenant, Actor::system(), None, &event).await.unwrap();
        write.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        assert_eq!(column(&app, id, "details").await, None);
        // Lệnh còn chờ của người bị xoá hết hạn: không ai duyệt mù được.
        assert_eq!(column(&app, id, "status").await.as_deref(), Some("expired"));
        assert!(column(&app, there, "details").await.is_some(), "chạm khách khác");
        assert_eq!(column(&app, there, "status").await.as_deref(), Some("pending"));
        // Nhận lại event: không lỗi.
        let again = UserDeleted { before: json!({"id": owner}) };
        let write = tenant.db().begin_write().await.unwrap();
        outbox.record(&write, &tenant, Actor::system(), None, &again).await.unwrap();
        write.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
    })
    .await
    .unwrap();
}
