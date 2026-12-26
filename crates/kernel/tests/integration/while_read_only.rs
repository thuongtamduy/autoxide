//! Việc luật bắt buộc vẫn chạy khi khách chỉ đọc: một dấu `allowed_while_read_only` trên route, job, subscription gỡ
//! CẢ hai lớp chặn (người vận hành đặt chỉ đọc, và gói dịch vụ ở mức chỉ đọc) — và chỉ gỡ "chỉ đọc": đăng nhập, module
//! ngoài gói, khách tạm khoá vẫn chặn. Xoá tài khoản tới mọi module, gói nào cũng vậy. Cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::http::{NoContent, Params, Path, Query, State, endpoint};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration, Schedule,
};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, tool};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Những gì đã thật sự chạy, theo thứ tự.
#[derive(Clone, Default)]
struct Ran(Arc<Mutex<Vec<String>>>);

impl Ran {
    fn add(&self, what: &str) {
        self.0.lock().unwrap().push(what.to_owned());
    }

    fn take(&self) -> Vec<String> {
        let mut ran = std::mem::take(&mut *self.0.lock().unwrap());
        ran.sort();
        ran
    }
}

/// Take a comment down on request.
#[endpoint(post, path = "/take-down", signed_in, responses((status = 204, description = "Taken down.")))]
async fn take_down(State(ran): State<Ran>, _: TenantContext, _: Principal) -> NoContent {
    ran.add("take-down");
    NoContent
}

/// Write a comment.
#[endpoint(post, path = "/write", signed_in, responses((status = 204, description = "Written.")))]
async fn write(State(ran): State<Ran>, _: TenantContext, _: Principal) -> NoContent {
    ran.add("write");
    NoContent
}

/// Give (`?give=true`) or withdraw: the route is marked, giving checks the tenant itself.
#[endpoint(
    put,
    path = "/{id}/answer",
    signed_in,
    params(("id" = u32, Path, description = "Any number."), AnswerQuery),
    responses((status = 204, description = "Recorded."))
)]
async fn answer(
    State((ran, tenants)): State<(Ran, TenantDirectory)>,
    tenant: TenantContext,
    _: Principal,
    Path(_id): Path<u32>,
    Query(query): Query<AnswerQuery>,
) -> Result<NoContent, Error> {
    if query.give {
        tenants.ensure_writable(&tenant).await?;
    }
    ran.add("answer");
    Ok(NoContent)
}

/// The query of `answer`.
#[derive(Debug, Deserialize, Params)]
struct AnswerQuery {
    /// Give instead of withdraw.
    #[serde(default)]
    give: bool,
}

/// Same path as `answer`, another method: not marked.
#[endpoint(
    post,
    path = "/{id}/answer",
    signed_in,
    params(("id" = u32, Path, description = "Any number.")),
    responses((status = 204, description = "Written."))
)]
async fn ask(
    State(ran): State<Ran>,
    _: TenantContext,
    _: Principal,
    Path(_id): Path<u32>,
) -> NoContent {
    ran.add("ask");
    NoContent
}

const REMOVE: Permission = Permission::new("comments.remove", "Remove comments.");

/// Remove a comment on request: marked, needs a permission.
#[endpoint(post, path = "/remove", permission = "comments.remove",
    responses((status = 204, description = "Removed.")))]
async fn remove(
    State(ran): State<Ran>,
    _: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    principal.require(&REMOVE)?;
    ran.add("remove");
    Ok(NoContent)
}

#[derive(Serialize, Deserialize)]
struct Erase;

impl Job for Erase {
    const KIND: &'static str = "comments.erase";
}

#[derive(Serialize, Deserialize)]
struct Digest;

impl Job for Digest {
    const KIND: &'static str = "comments.digest";
}

/// Dọn dữ liệu của người đã xoá tài khoản: không gói nào giữ lại.
#[derive(Serialize, Deserialize)]
struct Settle;

impl Job for Settle {
    const KIND: &'static str = "comments.settle";
}

/// Lịch mỗi khách một job mỗi ngày: loại thường, và loại không gói nào giữ lại.
const NIGHTLY: &str = "comments.nightly";
const NIGHTLY_SETTLE: &str = "comments.nightly_settle";

#[derive(Serialize)]
struct Reported;

impl Event for Reported {
    const NAME: &'static str = "auth.reported";
}

#[derive(Serialize)]
struct Deleted;

impl Event for Deleted {
    const NAME: &'static str = USER_DELETED;
}

#[async_trait::async_trait]
impl JobHandler for Ran {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Khách mặc định được miễn mọi gói: job theo lịch của nó không nói gì về gói.
        if !job.tenant.as_ref().is_some_and(TenantContext::is_platform) {
            self.add(&job.kind);
        }
        Ok(())
    }
}

/// Bên nhận event: ghi lại tên đăng ký.
struct Heard(&'static str, Ran);

#[async_trait::async_trait]
impl EventHandler for Heard {
    async fn handle(&self, _: &Delivered) -> Result<(), Error> {
        self.1.add(self.0);
        Ok(())
    }
}

/// Module bị gói chi phối (không `always_enabled`), như module ở repo riêng.
struct Comments {
    ran: Ran,
    queue: Arc<Mutex<Option<JobQueue>>>,
}

impl Module for Comments {
    fn manifest(&self) -> Manifest {
        Manifest::new("comments", "")
            .permissions([REMOVE])
            .schedules([NIGHTLY, NIGHTLY_SETTLE].map(|kind| {
                let day = std::time::Duration::from_secs(86_400);
                Schedule::new(kind, kind, day).for_each_tenant()
            }))
            .unstable(|unstable| {
                unstable.sync_resources([SyncResource::new(
                    "questions",
                    "/questions",
                    REMOVE,
                    "Questions.",
                )])
            })
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| helper_tables(plan, "comments", &[HelperTable::Jobs]),
                    |plan| drop_helper_tables(plan, "comments", &[HelperTable::Jobs]),
                )]
            })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.queue.lock().unwrap() = Some(context.kernel()?);
        let ran = &self.ran;
        // `nest` và `merge` mang dấu theo từng (path, method).
        let answers = autoxide_kernel::routes![answer]
            .with_state((ran.clone(), context.kernel()?))
            .allowed_while_read_only();
        let nested = answers.merge(autoxide_kernel::routes![ask].with_state(ran.clone()));
        context.routes(
            autoxide_kernel::routes![take_down, remove]
                .allowed_while_read_only()
                .merge(autoxide_kernel::routes![write])
                .with_state(ran.clone())
                .nest("/questions", nested),
        )?;
        let tool = |name: &'static str| {
            let ran = ran.clone();
            Tool::new(name, "Write.", move |_: TenantContext, _: Principal, _: NoInput| {
                let ran = ran.clone();
                async move {
                    ran.add(name);
                    Ok::<_, Error>(name.to_owned())
                }
            })
            .for_any_signed_in()
        };
        context.tools(vec![tool("take_down").allowed_while_read_only(), tool("write")])?;
        let erase = JobRegistration::new(Erase::KIND, Arc::new(ran.clone()));
        context.job(erase.allowed_while_read_only())?;
        for kind in [Digest::KIND, NIGHTLY] {
            context.job(JobRegistration::new(kind, Arc::new(ran.clone())))?;
        }
        for kind in [Settle::KIND, NIGHTLY_SETTLE] {
            let settle = JobRegistration::new(kind, Arc::new(ran.clone()));
            context.job(settle.allowed_outside_plan())?;
        }
        let marked = Subscription::new(Reported::NAME, Arc::new(Heard("marked", ran.clone())));
        context.subscribe(marked.allowed_while_read_only())?;
        context.subscribe(Subscription::new(
            Reported::NAME,
            Arc::new(Heard("ordinary", ran.clone())),
        ))?;
        context.subscribe(Subscription::new(
            USER_DELETED,
            Arc::new(Heard("user-deleted", ran.clone())),
        ))
    }
}

/// Module nền phát event (vai module tài khoản).
struct Accounts(Arc<Mutex<Option<Outbox>>>);

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
            .always_enabled()
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_events",
                    |plan| helper_tables(plan, "auth", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "auth", &[HelperTable::Events]),
                )]
            })
            .events([
                EventInfo::new(Reported::NAME, "A comment was reported."),
                EventInfo::new(USER_DELETED, "An account was deleted."),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        Ok(())
    }
}

/// Gói đổi được giữa chừng: `locked` → thuê bao chỉ đọc; `missing` → gói không có module.
#[derive(Default)]
struct Plan {
    locked: AtomicBool,
    missing: AtomicBool,
}

#[async_trait::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default();
        if !self.missing.load(Ordering::SeqCst) {
            plan = plan.enable_module("comments");
        }
        if self.locked.load(Ordering::SeqCst) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

struct Setup {
    app: TestApp,
    plan: Arc<Plan>,
    ran: Ran,
    queue: JobQueue,
    outbox: Outbox,
}

async fn setup(test: &TestDatabase) -> Setup {
    let (plan, ran) = (Arc::new(Plan::default()), Ran::default());
    let (queue, outbox) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let entitlements: Arc<dyn Entitlements> = plan.clone();
    let app = TestApp::builder(test)
        .tenant("acme")
        .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
        .user_in("acme", "clerk", 2, &[])
        .provide::<dyn Entitlements>(entitlements)
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        .module(Accounts(outbox.clone()))
        .module(Comments { ran: ran.clone(), queue: queue.clone() })
        .build()
        .await
        .unwrap();
    let queue = queue.lock().unwrap().clone().unwrap();
    let outbox = outbox.lock().unwrap().clone().unwrap();
    Setup { app, plan, ran, queue, outbox }
}

impl Setup {
    async fn change_tenant(&self, changes: Value) {
        let id = self.app.tenant("acme").await.unwrap().id();
        let path = format!("/api/v1/kernel/tenants/{id}");
        let answer = self.app.patch(&path).token("platform").json(changes).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    }

    /// `POST` với một `Idempotency-Key` mới (hay `key`): (trạng thái, mã lỗi).
    async fn post(&self, path: &str, key: Option<&str>) -> (StatusCode, Option<String>) {
        let fresh = uuid::Uuid::now_v7().to_string();
        let answer = self
            .app
            .post(&format!("/api/v1/comments/{path}"))
            .token("clerk")
            .header("Idempotency-Key", key.unwrap_or(&fresh))
            .send()
            .await
            .unwrap();
        let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
        (answer.status_code(), body["code"].as_str().map(str::to_owned))
    }

    /// Field GraphQL của route đánh dấu và route thường: mã lỗi của từng field (`None`: chạy được).
    async fn graphql(&self, field: &str) -> Option<String> {
        let key = uuid::Uuid::now_v7();
        let query = format!("mutation {{ comments_{field}(idempotency_key: \"{key}\") }}");
        let query = json!({"query": query});
        let request = self.app.post("/api/v1/graphql").token("clerk").json(query).unchecked();
        let body = request.send().await.unwrap().json();
        assert_ne!(body["errors"][0]["extensions"]["code"], "graphql_invalid_query", "{body}");
        body["errors"][0]["extensions"]["code"].as_str().map(str::to_owned)
    }

    /// Lô ghi đồng bộ gọi `questions/1/answer` bằng từng method; trả kết quả từng lệnh.
    async fn batch(&self, methods: &[&str]) -> Value {
        let path = "/api/v1/comments/questions/1/answer";
        let operations: Vec<Value> = methods
            .iter()
            .map(|method| {
                json!({"id": method, "method": method, "path": path,
                       "idempotency_key": uuid::Uuid::now_v7().to_string()})
            })
            .collect();
        let request = self.app.post("/api/v1/kernel/sync/batch").token("clerk");
        let answer = request.json(json!({"operations": operations})).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        answer.json()["data"].clone()
    }

    /// Tool MCP của khách `clerk`: tên các tool thấy được, rồi mã lỗi khi gọi `take_down` và `write`.
    async fn mcp(&self) -> (Vec<String>, [Option<String>; 2]) {
        let client = self.app.mcp("clerk").await.unwrap();
        let listed = client.list_all_tools().await.unwrap();
        let mut listed: Vec<String> = listed.iter().map(|tool| tool.name.to_string()).collect();
        listed.retain(|name| name.starts_with("comments."));
        listed.sort();
        let call = async |name: &str| {
            let answer = client.call_tool(tool(name, json!({}))).await.unwrap();
            let failed = answer.is_error == Some(true);
            failed.then(|| answer.structured_content.unwrap()["code"].as_str().unwrap().to_owned())
        };
        let answers = [call("comments.take_down").await, call("comments.write").await];
        client.cancel().await.unwrap();
        (listed, answers)
    }

    /// Xếp một job mỗi loại và phát một event mỗi loại, chạy hết; trả những gì đã chạy.
    async fn background(&self) -> Vec<String> {
        self.ran.take();
        let tenant = self.app.tenant("acme").await.unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let options = EnqueueOptions::default;
        self.queue.enqueue(&transaction, &tenant, &Erase, options()).await.unwrap();
        self.queue.enqueue(&transaction, &tenant, &Digest, options()).await.unwrap();
        self.queue.enqueue(&transaction, &tenant, &Settle, options()).await.unwrap();
        self.outbox.record(&transaction, &tenant, Actor::system(), None, &Reported).await.unwrap();
        self.outbox.record(&transaction, &tenant, Actor::system(), None, &Deleted).await.unwrap();
        transaction.commit().await.unwrap();
        for _ in 0..8 {
            self.app.run_jobs().await.unwrap();
        }
        self.app.modules().dispatcher().unwrap().run_once().await.unwrap();
        // Lịch hằng ngày có thể tới lượt giữa chừng (test chạy qua nửa đêm UTC): bài riêng ở dưới.
        let mut ran = self.ran.take();
        ran.retain(|what| !what.starts_with(NIGHTLY));
        ran
    }

    /// Một ngày trôi qua, mọi job theo lịch đã chạy; trả những loại đã chạy.
    async fn a_day(&self) -> Vec<String> {
        self.ran.take();
        self.app.clock().advance(autoxide_kernel::time::Duration::from_hours(24));
        for _ in 0..12 {
            self.app.run_jobs().await.unwrap();
        }
        self.ran.take()
    }
}

fn refused(code: &str) -> (StatusCode, Option<String>) {
    (StatusCode::FORBIDDEN, Some(code.to_owned()))
}

#[tokio::test]
async fn route_danh_dau_qua_ca_hai_lop_chi_doc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let done = (StatusCode::NO_CONTENT, None);
        assert_eq!(setup.post("write", None).await, done);

        // Từng lớp một, rồi cả hai cùng lúc: route đánh dấu chạy, route thường bị chặn, REST và GraphQL như nhau.
        for (by_plan, by_status) in [(true, false), (false, true), (true, true)] {
            let label = format!("plan {by_plan}, status {by_status}");
            setup.plan.locked.store(by_plan, Ordering::SeqCst);
            setup.change_tenant(json!({"read_only": by_status})).await;
            setup.ran.take();
            assert_eq!(setup.post("take-down", None).await, done, "{label}");
            assert_eq!(setup.graphql("take_down").await, None, "{label}");
            assert_eq!(setup.post("write", None).await, refused("tenant_read_only"), "{label}");
            assert_eq!(
                setup.graphql("write").await.as_deref(),
                Some("tenant_read_only"),
                "{label}"
            );
            assert_eq!(setup.ran.take(), ["take-down", "take-down"], "{label}");
            // MCP: tool đánh dấu hiện và chạy, tool ghi khác thì không.
            let (listed, answers) = setup.mcp().await;
            assert_eq!(listed, ["comments.take_down"], "{label}");
            assert_eq!(answers, [None, Some("tenant_read_only".to_owned())], "{label}");
            assert_eq!(setup.ran.take(), ["take_down"], "{label}");
            // Gửi lại y nguyên lời gọi tool với cùng `Idempotency-Key`: chỉ chạy một lần, như route.
            let key = uuid::Uuid::now_v7().to_string();
            for _ in 0..2 {
                let body = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": {"name": "comments.take_down", "arguments": {}}});
                let request = setup.app.post("/mcp").token("clerk").header("Idempotency-Key", &key);
                let request = request.header("accept", "application/json, text/event-stream");
                let answer = request.json(body).send().await.unwrap();
                assert!(answer.text().contains("take_down"), "{label}: {}", answer.text());
            }
            assert_eq!(setup.ran.take(), ["take_down"], "{label}");
            // Lô ghi đồng bộ: từng lệnh như gọi thẳng (cùng path, `PUT` đánh dấu, `POST` không).
            let results = setup.batch(&["PUT", "POST"]).await;
            assert_eq!(results[0]["status"], 204, "{label}: {results}");
            assert_eq!(results[1]["status"], 403, "{label}: {results}");
            assert!(results[1].to_string().contains("tenant_read_only"), "{label}: {results}");
            assert_eq!(setup.ran.take(), ["answer"], "{label}");

            // Gửi lại cùng `Idempotency-Key`: lệnh đã chạy thật thì không chạy lần hai.
            for _ in 0..2 {
                assert_eq!(setup.post("take-down", Some("same-key")).await, done, "{label}");
            }
            assert!(setup.ran.take().len() <= 1, "{label}");

            // Chỉ gỡ "chỉ đọc": không đăng nhập vẫn 401.
            let answer = setup.app.post("/api/v1/comments/take-down").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNAUTHORIZED, "{label}");

            // Module ngoài gói vẫn bị chặn, kể cả khi khách cũng đang chỉ đọc.
            setup.plan.missing.store(true, Ordering::SeqCst);
            let answer = setup.post("take-down", None).await;
            assert_eq!(answer, refused("module_not_enabled"), "{label}");
            let (listed, answers) = setup.mcp().await;
            assert!(listed.is_empty(), "{label}: {listed:?}");
            // Chốt trạng thái khách đứng trước gói, như REST; tool đánh dấu qua được chốt đó rồi dừng ở gói.
            assert_eq!(answers[0].as_deref(), Some("module_not_enabled"), "{label}");
            assert!(setup.ran.take().is_empty(), "{label}");
            setup.plan.missing.store(false, Ordering::SeqCst);
        }
        setup.change_tenant(json!({"status": "suspended"})).await;
        assert_eq!(setup.post("take-down", None).await, refused("tenant_suspended"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_va_event_danh_dau_chay_khi_goi_chi_doc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let everything = [
            "comments.digest",
            "comments.erase",
            "comments.settle",
            "marked",
            "ordinary",
            "user-deleted",
        ];
        assert_eq!(setup.background().await, everything);
        // Người vận hành đặt chỉ đọc: việc nền chạy đủ, như trước.
        setup.change_tenant(json!({"read_only": true})).await;
        assert_eq!(setup.background().await, everything);
        // Gói chỉ đọc: chỉ việc đánh dấu, và xoá tài khoản (không cần đánh dấu).
        setup.plan.locked.store(true, Ordering::SeqCst);
        let marked = ["comments.erase", "comments.settle", "marked", "user-deleted"];
        assert_eq!(setup.background().await, marked);
        // Gói không có module: chỉ còn xoá tài khoản và việc làm nốt sau nó — dữ liệu của người đó trong bảng của module vẫn phải xoá.
        setup.plan.missing.store(true, Ordering::SeqCst);
        assert_eq!(setup.background().await, ["comments.settle", "user-deleted"]);
    })
    .await
    .unwrap();
}

/// Lịch mỗi khách một job: gói không có module, hay chỉ đọc, thì chỉ loại được phép vượt gói có job; gói có lại thì cả hai.
#[tokio::test]
async fn lich_theo_khach_vuot_goi_chi_khi_duoc_phep() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        setup.plan.missing.store(true, Ordering::SeqCst);
        assert_eq!(setup.a_day().await, [NIGHTLY_SETTLE]);
        setup.plan.missing.store(false, Ordering::SeqCst);
        setup.plan.locked.store(true, Ordering::SeqCst);
        assert_eq!(setup.a_day().await, [NIGHTLY_SETTLE]);
        setup.plan.locked.store(false, Ordering::SeqCst);
        assert_eq!(setup.a_day().await, [NIGHTLY, NIGHTLY_SETTLE]);
    })
    .await
    .unwrap();
}

/// Route làm cả hai việc: phần bị chặn từ chối trong handler, và lời từ chối đó không bị giữ theo `Idempotency-Key` —
/// khách ghi lại được thì cùng key chạy thật. Dấu chỉ của đúng method, và không thay cho permission.
#[tokio::test]
async fn phan_viec_thuong_cua_route_danh_dau_van_bi_chan() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        for by_plan in [true, false] {
            let lock = async |on: bool| {
                if by_plan {
                    setup.plan.locked.store(on, Ordering::SeqCst);
                } else {
                    setup.change_tenant(json!({"read_only": on})).await;
                }
            };
            let key = uuid::Uuid::now_v7().to_string();
            let answer = async |give: bool, key: &str| {
                let path = format!("/api/v1/comments/questions/1/answer?give={give}");
                let request = setup.app.put(&path).token("clerk").header("Idempotency-Key", key);
                let answer = request.send().await.unwrap();
                let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
                (answer.status_code(), body["code"].as_str().map(str::to_owned))
            };
            setup.ran.take();
            lock(true).await;
            assert_eq!(answer(true, &key).await, refused("tenant_read_only"), "{by_plan}");
            let other = uuid::Uuid::now_v7().to_string();
            assert_eq!(answer(false, &other).await.0, StatusCode::NO_CONTENT, "{by_plan}");
            let asked = setup.post("questions/1/answer", None).await;
            assert_eq!(asked, refused("tenant_read_only"), "{by_plan}");
            // Tool ghi thường: bị từ chối, và cùng key chạy thật khi khách ghi lại được (gửi lại ở dưới).
            let poke = uuid::Uuid::now_v7().to_string();
            let client = setup.app.mcp("clerk").await.unwrap();
            let client = client.with_header("Idempotency-Key", &poke);
            let call = json!({"name": "comments.write", "arguments": {}});
            let poked = client.request("tools/call", call.clone()).await.unwrap();
            assert!(poked.to_string().contains("tenant_read_only"), "{by_plan}: {poked}");
            let removed = setup.post("remove", None).await;
            assert_eq!(removed, refused("permission_denied"), "{by_plan}");
            assert_eq!(setup.ran.take(), ["answer"], "{by_plan}");

            lock(false).await;
            assert_eq!(answer(true, &key).await.0, StatusCode::NO_CONTENT, "{by_plan}");
            let done = client.request("tools/call", call).await.unwrap();
            assert_eq!(done["isError"], json!(false), "{by_plan}: {done}");
            assert_eq!(setup.ran.take(), ["answer", "write"], "{by_plan}");
        }
    })
    .await
    .unwrap();
}

/// Tài liệu OpenAPI nói đúng: route đánh dấu không hứa lỗi `tenant_read_only`.
#[tokio::test]
async fn openapi_khong_hua_loi_chi_doc_o_route_danh_dau() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let document = setup.app.get("/api/v1/openapi.json").send().await.unwrap().json();
        let refusal = |path: &str| {
            let path = format!("/api/v1/comments/{path}");
            document["paths"][&path]["post"]["responses"]["403"]["description"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(refusal("write").contains("tenant_read_only"), "{}", refusal("write"));
        assert!(!refusal("take-down").contains("tenant_read_only"), "{}", refusal("take-down"));
        assert!(refusal("take-down").contains("module_not_enabled"), "{}", refusal("take-down"));
    })
    .await
    .unwrap();
}
