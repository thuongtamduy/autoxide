//! Dữ liệu cá nhân trong yêu cầu duyệt, theo người được nhắc tới: người không có tài khoản (`SubjectData`: email, số điện
//! thoại, bản ghi) và người dùng được nêu bằng ID (`PersonalData`, `USER_DELETED`). Xoá thì nội dung lệnh mất, lệnh chưa
//! chạy hết hạn, bản ghi quyết định còn; người khác, khách khác không bị chạm. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{AccessPath, ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::http::{ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{Subject, USER_DELETED};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::approvals::{NewApproval, raise};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use axum::extract::Path;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait, Query};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

const SEND: Permission = Permission::new("crm.send", "Write to people.");

/// A message.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Validate, ToSchema)]
struct Message {
    to: Vec<Value>,
    note: Option<String>,
}

/// Write to people.
#[endpoint(
    post,
    path = "/send",
    permission = "crm.send",
    approval = "agent",
    request_body = Message,
    responses((status = 200, description = "Sent.", body = String))
)]
async fn send(ValidJson(_message): ValidJson<Message>) -> String {
    "sent".to_owned()
}

/// Forget a contact.
#[endpoint(
    delete,
    path = "/contacts/{address}",
    permission = "crm.send",
    approval = "agent",
    params(("address" = String, Path, description = "Their email address.")),
    responses((status = 200, description = "Forgotten.", body = String))
)]
async fn forget(Path(_address): Path<String>) -> String {
    "forgotten".to_owned()
}

/// Module thử; cũng phát `auth.user_deleted` thay module tài khoản.
struct Crm;

impl Module for Crm {
    fn manifest(&self) -> Manifest {
        Manifest::new("crm", "").permissions([SEND])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![send, forget])
    }
}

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
        use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        helper_tables(plan, "auth", &[HelperTable::Events]);
                    },
                    |plan| {
                        drop_helper_tables(plan, "auth", &[HelperTable::Events]);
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

fn robot(user: u128, key: u128) -> Principal {
    Principal::new(Uuid::from_u128(user), ["crm.send".to_owned()])
        .via_api_key(Uuid::from_u128(key))
        .with_actor_kind(ActorKind::Agent)
}

async fn app(test: &TestDatabase) -> (TestApp, Outbox) {
    let outbox = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        .principal("robot", robot(1, 10))
        .user("boss", 2, &["crm.send"])
        .principal(
            "guest",
            Principal::new(Uuid::from_u128(5), ["crm.send".to_owned()])
                .with_access(AccessPath::Delegation(Uuid::from_u128(6))),
        )
        .module(Accounts(outbox.clone()))
        .module(Crm)
        .tenant("acme")
        .principal_in("acme", "robot-acme", robot(1, 12))
        .build()
        .await
        .unwrap();
    let outbox = outbox.lock().unwrap().clone().unwrap();
    (app, outbox)
}

async fn ask(app: &TestApp, token: &str, body: &Value) -> String {
    let request = app.post("/api/v1/crm/send").token(token);
    let request = request.header("Idempotency-Key", &Uuid::now_v7().to_string());
    let answer = request.json(body.clone()).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn approve(app: &TestApp, id: &str) {
    let path = format!("/api/v1/kernel/approvals/{id}/approve");
    let answer = app.post(&path).token("boss").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

/// Cột chữ `column` của yêu cầu `id` trong database.
async fn column(app: &TestApp, id: &str, column: &str) -> Option<String> {
    let select = Query::select()
        .column(Alias::new(column))
        .from(Alias::new("kernel_approval_requests"))
        .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(id).unwrap()))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", column).unwrap()
}

async fn status(app: &TestApp, id: &str) -> String {
    column(app, id, "status").await.unwrap()
}

async fn tenants(app: &TestApp) -> (TenantContext, TenantContext) {
    (app.tenant("default").await.unwrap(), app.tenant("acme").await.unwrap())
}

#[tokio::test]
async fn nguoi_khong_tai_khoan_xuat_va_xoa_theo_email_so_dien_thoai_ban_ghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (home, acme) = tenants(&app).await;
        let contact = Uuid::now_v7();
        let both = json!({
            "to": [{"name": "Ada", "email": "Ada@Example.com"}, {"name": "Bob", "email": "bob@example.com"}],
            "note": "ring 0912 345 678",
        });
        let waiting = ask(&app, "robot", &both).await;
        let approved = ask(&app, "robot", &json!({"to": ["ada@example.com"]})).await;
        approve(&app, &approved).await;
        let used = ask(&app, "robot", &json!({"to": [contact]})).await;
        let other = ask(&app, "robot", &json!({"to": ["bob@example.com"]})).await;
        let foreign = ask(&app, "robot-acme", &json!({"to": ["ada@example.com"]})).await;
        let ada = Subject::Email("ada@example.com".to_owned());
        let registry = app.modules().personal_data();
        let subjects = registry.subjects();

        // Bản xuất: đúng các yêu cầu nhắc tới người đó, không mang người nhận khác.
        let exported = subjects.export(&home, &ada).await.unwrap()["kernel"].clone();
        let requests = exported["approval_requests"].as_array().unwrap();
        let ids: Vec<&str> = requests.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, [waiting.as_str(), approved.as_str()], "{exported}");
        assert_eq!(
            requests[0]["fields"],
            json!([{"name": "to", "value": [{"name": "Ada", "email": "Ada@Example.com"}]}]),
            "{exported}"
        );
        // Phần không chắc của họ thì không đưa ra, nhưng nói rõ đã bỏ trường nào.
        assert_eq!(requests[0]["left_out"], json!(["note", "to[]"]));
        assert!(!exported.to_string().contains("ob"), "{exported}");
        let nobody = Subject::Email("nobody@example.com".to_owned());
        assert_eq!(subjects.export(&home, &nobody).await.unwrap()["kernel"], Value::Null);
        // Số điện thoại trong ghi chú, viết kiểu nội địa.
        let phone = Subject::Phone("+84912345678".to_owned());
        let by_phone = subjects.export(&home, &phone).await.unwrap()["kernel"].clone();
        assert_eq!(by_phone["approval_requests"][0]["id"], waiting.as_str(), "{by_phone}");

        // Xoá: nội dung mất, lệnh chưa chạy (kể cả đã duyệt) hết hạn; ai duyệt vẫn còn. Gọi lại không lỗi.
        for _ in 0..2 {
            subjects.erase(&home, &ada).await.unwrap();
        }
        for id in [&waiting, &approved] {
            assert_eq!(column(&app, id, "details").await, None);
            assert_eq!(status(&app, id).await, "expired");
            assert_eq!(column(&app, id, "summary").await.unwrap(), "POST /api/v1/crm/send");
        }
        let view = app.get(&format!("/api/v1/kernel/approvals/{approved}")).token("boss");
        let view = view.send().await.unwrap().json();
        assert_eq!(view["data"]["decided_by"], json!(Uuid::from_u128(2)), "{view}");
        // Lượt duyệt đã hết hạn không chạy được nữa.
        let run = app
            .post("/api/v1/crm/send")
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .header("Autoxide-Approval", &approved)
            .json(json!({"to": ["ada@example.com"]}));
        assert_eq!(run.send().await.unwrap().status_code(), StatusCode::CONFLICT);
        // Người khác, khách khác, bản ghi khác: nguyên vẹn.
        for id in [&other, &foreign, &used] {
            assert!(column(&app, id, "details").await.is_some());
            assert_eq!(status(&app, id).await, "pending");
        }
        subjects.erase(&home, &Subject::Contact(contact)).await.unwrap();
        assert_eq!(column(&app, &used, "details").await, None);
        subjects.erase(&acme, &ada).await.unwrap();
        assert_eq!(column(&app, &foreign, "details").await, None);
        assert!(column(&app, &other, "details").await.is_some());
    })
    .await
    .unwrap();
}

// Email trong đường dẫn: `summary` (giữ mãi, hiện cho cả người không đọc được nội dung) che nó; người duyệt vẫn thấy đủ
// ở `@path`, và xoá theo người thì mất.
#[tokio::test]
async fn email_trong_duong_dan_khong_vao_summary() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (home, _) = tenants(&app).await;
        let path = "/api/v1/crm/contacts/ada%40example.com";
        let asked = app.delete(path).token("robot").send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let data = asked.json()["data"].clone();
        assert_eq!(data["summary"], "DELETE /api/v1/crm/contacts/•••");
        assert_eq!(data["details"]["fields"][0]["name"], "@path");
        assert_eq!(data["details"]["fields"][0]["value"], json!(path).to_string());
        let id = data["id"].as_str().unwrap();
        approve(&app, id).await;
        let run = app.delete(path).token("robot").header("Autoxide-Approval", id);
        assert_eq!(run.send().await.unwrap().status_code(), StatusCode::OK);
        let registry = app.modules().personal_data();
        let ada = Subject::Email("ada@example.com".to_owned());
        registry.subjects().erase(&home, &ada).await.unwrap();
        assert_eq!(column(&app, id, "details").await, None);
        // Đã chạy: trạng thái là sự thật, không đổi.
        assert_eq!(status(&app, id).await, "used");
    })
    .await
    .unwrap();
}

// Đường dẫn dài hơn cột `summary`: dòng tóm tắt bị cắt có dấu, người duyệt vẫn thấy đủ ở `@path`.
#[tokio::test]
async fn duong_dan_dai_bi_cat_van_hien_du() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let path = format!("/api/v1/crm/contacts/{}", "a".repeat(700));
        let asked = app.delete(&path).token("robot").send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let data = asked.json()["data"].clone();
        let summary = data["summary"].as_str().unwrap();
        assert!(summary.ends_with("a…") && summary.chars().count() == 600, "{summary}");
        assert_eq!(data["details"]["fields"][0]["name"], "@path");
        assert_eq!(data["details"]["fields"][0]["value"], json!(path).to_string());
    })
    .await
    .unwrap();
}

// Người dùng được agent của người KHÁC nêu bằng ID: có trong bản xuất của họ, và mất khi tài khoản họ bị xoá.
#[tokio::test]
async fn nguoi_dung_duoc_neu_bang_id() {
    TestDatabase::run(async |test| {
        let (app, outbox) = app(test).await;
        let (home, _) = tenants(&app).await;
        let user = Uuid::now_v7();
        let named = ask(&app, "robot", &json!({"to": [{"user_id": user}]})).await;
        let other = ask(&app, "robot", &json!({"to": [{"user_id": Uuid::now_v7()}]})).await;
        let registry = app.modules().personal_data();
        let exported = registry.export(&home, user).await.unwrap()["kernel"].clone();
        assert_eq!(exported["approval_requests"], json!([]), "{exported}");
        let about = exported["approval_requests_about"].as_array().unwrap();
        assert_eq!(about.len(), 1, "{exported}");
        assert_eq!(about[0]["id"], named.as_str());

        let write = home.db().begin_write().await.unwrap();
        let event = UserDeleted { before: json!({"id": user}) };
        outbox.record(&write, &home, Actor::system(), None, &event).await.unwrap();
        write.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        // Người xin (agent của người 1) còn lệnh chờ; người được nêu thì không được nêu theo nội dung.
        assert_eq!(app.people_with_data(&home).await.unwrap(), [Uuid::from_u128(1)]);
        assert_eq!(column(&app, &named, "details").await, None);
        assert_eq!(status(&app, &named).await, "expired");
        assert!(column(&app, &other, "details").await.is_some());
        assert_eq!(status(&app, &other).await, "pending");

        // Xoá chính người xin: dòng ở lại làm dấu vết, không còn gì để dọn.
        let write = home.db().begin_write().await.unwrap();
        let event = UserDeleted { before: json!({"id": Uuid::from_u128(1)}) };
        outbox.record(&write, &home, Actor::system(), None, &event).await.unwrap();
        write.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        assert_eq!(status(&app, &other).await, "expired");
        assert!(app.people_with_data(&home).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

// Yêu cầu do module tạo: `summary` nêu người thì xoá theo người che đi, yêu cầu vẫn chờ (vòng đời của module);
// `reference` không nhận email. Lý do từ chối: chữ tự do, che theo người và dọn theo hạn lưu dù khách chưa có lệnh agent.
#[tokio::test]
async fn yeu_cau_cua_module_va_ly_do_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (home, _) = tenants(&app).await;
        let new = |reference: &str| {
            let by = Uuid::from_u128(7);
            let summary = "Refund ada@example.com, order 12";
            NewApproval::new("crm.refund", reference, summary, by, vec!["crm.send".to_owned()])
        };
        let write = home.db().begin_write().await.unwrap();
        assert!(raise(&write, &home, new("ada@example.com")).await.is_err());
        let waiting = raise(&write, &home, new("12")).await.unwrap().to_string();
        let rejected = raise(&write, &home, new("13")).await.unwrap().to_string();
        write.commit().await.unwrap();
        let path = format!("/api/v1/kernel/approvals/{rejected}/reject");
        let body = json!({"reason": "bob@example.com says no"});
        let answer = app.post(&path).token("boss").json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let registry = app.modules().personal_data();
        for who in ["ada@example.com", "bob@example.com"] {
            registry.subjects().erase(&home, &Subject::Email(who.to_owned())).await.unwrap();
        }
        assert_eq!(column(&app, &waiting, "summary").await.unwrap(), "Refund •••, order 12");
        assert_eq!(status(&app, &waiting).await, "pending");
        assert_eq!(column(&app, &rejected, "reason").await.unwrap(), "••• says no");
        assert_eq!(status(&app, &rejected).await, "rejected");

        // Hạn lưu: quá 30 ngày sau hạn của yêu cầu thì lý do cũng mất, quyết định còn.
        let old =
            autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_hours(31 * 24);
        let age = Query::update()
            .table(Alias::new("kernel_approval_requests"))
            .value(Alias::new("expires_at"), old)
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&rejected).unwrap()))
            .to_owned();
        app.database().write().execute(&age).await.unwrap();
        let due = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("run_at"), autoxide_kernel::time::Timestamp::now())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.clean_approvals"))
            .to_owned();
        assert_eq!(app.database().write().execute(&due).await.unwrap().rows_affected(), 1);
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(column(&app, &rejected, "reason").await, None);
        assert_eq!(status(&app, &rejected).await, "rejected");
    })
    .await
    .unwrap();
}

// Hộp việc chỉ hiện yêu cầu chính người xem quyết được ngay: yêu cầu do module tạo thì không gồm của chính họ, và không hiện cho
// người vào từ khách khác. Quá hạn: chờ quyết thành `expired`, đã quyết thì giữ nguyên quyết định.
#[tokio::test]
async fn hop_viec_va_han_cua_yeu_cau_do_module_tao() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let (home, _) = tenants(&app).await;
        let write = home.db().begin_write().await.unwrap();
        let mut ids = Vec::new();
        for (reference, by) in [("own", 2), ("asked", 7), ("waiting", 7)] {
            let new = NewApproval::new(
                "crm.refund",
                reference,
                "Refund",
                Uuid::from_u128(by),
                vec!["crm.send".to_owned()],
            );
            ids.push(raise(&write, &home, new).await.unwrap().to_string());
        }
        write.commit().await.unwrap();
        let command = ask(&app, "robot", &json!({"to": ["a@example.com"]})).await;
        let inbox = async |who: &str| {
            let work = app.get("/api/v1/kernel/work").token(who).send().await.unwrap().json();
            let items = work["data"]["items"].as_array().unwrap().clone();
            let mut shown: Vec<String> = items
                .iter()
                .filter_map(|item| item["key"].as_str()?.strip_prefix("kernel.approvals:"))
                .map(str::to_owned)
                .collect();
            shown.sort();
            shown
        };
        let sorted = |mut wanted: Vec<String>| {
            wanted.sort();
            wanted
        };
        let (own, asked, waiting) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
        assert_eq!(
            inbox("boss").await,
            sorted(vec![asked.clone(), waiting.clone(), command.clone()]),
            "không gồm yêu cầu của chính mình ({own})"
        );
        assert_eq!(inbox("guest").await, vec![command.clone()]);

        approve(&app, &asked).await;
        let path = format!("/api/v1/kernel/approvals/{command}/reject");
        let answer = app.post(&path).token("boss").json(json!({"reason": "no"}));
        assert_eq!(answer.send().await.unwrap().status_code(), StatusCode::OK);
        let old = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_hours(1);
        let age = Query::update()
            .table(Alias::new("kernel_approval_requests"))
            .value(Alias::new("expires_at"), old)
            .to_owned();
        app.database().write().execute(&age).await.unwrap();
        for (id, expected) in [(&asked, "approved"), (&waiting, "expired"), (&command, "rejected")]
        {
            let shown = app.get(&format!("/api/v1/kernel/approvals/{id}")).token("boss");
            let shown = shown.send().await.unwrap().json();
            assert_eq!(shown["data"]["status"], expected, "{shown}");
        }
    })
    .await
    .unwrap();
}
