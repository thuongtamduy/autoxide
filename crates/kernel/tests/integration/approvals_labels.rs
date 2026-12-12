//! Tên bản ghi trong chi tiết yêu cầu duyệt (`StartContext::record_labels`): kernel hỏi module chủ bằng principal của
//! NGƯỜI ĐỌC, chỉ với ID của trường module đó khai; tên không lưu vào yêu cầu; module lỗi thì vẫn hiện ID trần.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, ValidJson, Validate, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::RecordLabels;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait, Query};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

const RUN: Permission = Permission::new("shelf.run", "Run.");

/// A command about books.
// Handler không đọc trường nào: thân chỉ để người duyệt xem.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Validate, ToSchema)]
struct Target {
    book_id: Option<Uuid>,
    broken_id: Option<Uuid>,
    other_id: Option<Uuid>,
}

/// Run; an agent's call waits for approval.
#[endpoint(
    post,
    path = "/run",
    permission = "shelf.run",
    approval = "agent",
    request_body = Target,
    params(("book_id" = Option<Uuid>, Query, description = "A book.")),
    responses((status = 200, description = "Done.", body = String))
)]
async fn run(ValidJson(_target): ValidJson<Target>) -> String {
    "done".to_owned()
}

/// Tên sách: chỉ người dùng 2 được thấy; ghi lại ai hỏi, hỏi ID nào.
/// Ai đã hỏi (user id) và hỏi những ID nào.
type Asked = Arc<Mutex<Vec<(Uuid, Vec<Uuid>)>>>;

struct Books(Asked);

#[autoxide_kernel::async_trait]
impl RecordLabels for Books {
    async fn labels(
        &self,
        _tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        self.0.lock().unwrap().push((principal.user_id(), ids.to_vec()));
        if principal.user_id() != Uuid::from_u128(2) {
            return Ok(HashMap::new());
        }
        // Trả thừa một ID không được hỏi: kernel bỏ qua.
        let mut names: HashMap<Uuid, String> =
            ids.iter().map(|id| (*id, format!("Book {}", id.as_u128() % 100))).collect();
        // Tên người dùng đặt có ký tự đổi chiều viết (U+202E): người duyệt thấy nó dưới dạng mã.
        names.insert(Uuid::from_u128(44), "Book\u{202e}44".to_owned());
        names.insert(Uuid::from_u128(999), "Unasked".to_owned());
        Ok(names)
    }
}

/// Luôn lỗi.
struct Broken;

#[autoxide_kernel::async_trait]
impl RecordLabels for Broken {
    async fn labels(
        &self,
        _tenant: &TenantContext,
        _principal: &Principal,
        _ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        Err(Error::internal("broken labels"))
    }
}

struct Shelf(Asked);

impl Module for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest::new("shelf", "").permissions([RUN])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.record_labels(&["book_id"], Arc::new(Books(self.0.clone())))?;
        context.record_labels(&["broken_id"], Arc::new(Broken))?;
        // Một tên trường chỉ một module trả lời.
        assert!(context.record_labels(&["book_id"], Arc::new(Broken)).is_err());
        let routes: Routes = routes![run];
        context.routes(routes)
    }
}

#[tokio::test]
async fn ten_ban_ghi_theo_nguoi_doc_khong_luu() {
    TestDatabase::run(async |test| {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let robot = Principal::new(Uuid::from_u128(1), ["shelf.run".to_owned()])
            .via_api_key(Uuid::from_u128(10))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .principal("robot", robot)
            .user("boss", 2, &["shelf.run"])
            .user("deputy", 3, &["shelf.run"])
            .module(Shelf(asked.clone()))
            .build()
            .await
            .unwrap();
        let (book, broken, other) = (Uuid::from_u128(41), Uuid::from_u128(42), Uuid::from_u128(43));
        let answer = app
            .post(&format!("/api/v1/shelf/run?book_id={}", Uuid::from_u128(44)))
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(json!({"book_id": book, "broken_id": broken, "other_id": other}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let read = async |who: &str| {
            let answer =
                app.get(&format!("/api/v1/kernel/approvals/{id}")).token(who).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{who}: {}", answer.text());
            answer.json()["data"]["details"]["fields"].clone()
        };
        let labels = |fields: &Value, name: &str| {
            let field =
                fields.as_array().unwrap().iter().find(|field| field["name"] == name).unwrap();
            field.get("labels").cloned().unwrap_or(Value::Null)
        };

        let boss = read("boss").await;
        // Trường thân và tham số query cùng tên đều có tên; module lỗi và trường không ai khai: ID trần.
        assert_eq!(labels(&boss, "book_id"), json!({book.to_string(): "Book 41"}), "{boss}");
        assert_eq!(
            labels(&boss, "?book_id"),
            json!({Uuid::from_u128(44).to_string(): "Book\\u202e44"})
        );
        assert_eq!(labels(&boss, "broken_id"), Value::Null);
        assert_eq!(labels(&boss, "other_id"), Value::Null);
        assert!(!boss.to_string().contains("Unasked"), "{boss}");
        assert!(!boss.to_string().contains('\u{202e}'), "{boss}");
        // Người khác: module trả lời theo principal của họ (ở đây: không tên nào).
        let deputy = read("deputy").await;
        assert_eq!(labels(&deputy, "book_id"), Value::Null, "{deputy}");
        // Module được hỏi bằng principal người đọc, một lần cho mọi ID của nó, không bao giờ với ID của trường khác.
        let calls = asked.lock().unwrap().clone();
        assert!(calls.iter().any(|(user, _)| *user == Uuid::from_u128(2)));
        assert!(calls.iter().any(|(user, _)| *user == Uuid::from_u128(3)));
        for (_, ids) in &calls {
            let mut want = vec![book, Uuid::from_u128(44)];
            want.sort();
            assert_eq!(ids, &want);
        }

        // Tên không lưu: cột `details` chỉ có ID.
        let select = Query::select()
            .column(Alias::new("details"))
            .from(Alias::new("kernel_approval_requests"))
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&id).unwrap()))
            .to_owned();
        let row = app.database().write().query_one(&select).await.unwrap().unwrap();
        let stored: String = row.try_get("", "details").unwrap();
        assert!(!stored.contains("Book 41") && !stored.contains("labels"), "{stored}");
    })
    .await
    .unwrap();
}
