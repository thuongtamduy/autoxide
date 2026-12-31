//! Khách bị đặt chỉ đọc, tạm khoá hay xoá trong lúc máy chủ chờ thân request: không gì được ghi cho khách đó, dù thân được đọc
//! bằng cách nào (JSON, byte thô, tải lên, MCP) và dù lớp nào đọc nó trước (idempotency, duyệt). Chạy trên cả SQLite và
//! Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Body, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::migration::{Migration, Plan, Table, schema};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::http::{RawBody, Upload};
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_kernel::unstable::sync::SyncResource;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase};
use futures_util::StreamExt as _;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

const KEEP: Permission = Permission::new("slow.keep", "Keep notes.");

struct Tables;

impl Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_slow"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("slow_notes")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("slow_notes");
    }
}

/// Ghi một dòng cho khách của request, như mọi service: không tự hỏi lại khách.
async fn keep(tenant: &TenantContext) -> Result<Data<bool>, Error> {
    let write = tenant.db().begin_write().await?;
    let insert = "INSERT INTO slow_notes (tenant_id, id) VALUES (:tenant, :id)";
    write.sql(insert).bind("id", Uuid::now_v7()).execute().await?;
    write.commit().await?;
    Ok(Data { data: true })
}

#[derive(Deserialize, utoipa::ToSchema)]
struct Note {
    #[allow(dead_code)]
    text: String,
}

impl Validate for Note {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Keep a JSON note.
#[endpoint(post, path = "/json", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn json_note(
    tenant: TenantContext,
    principal: Principal,
    _: ValidJson<Note>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

/// Keep a note that may have no body.
#[endpoint(post, path = "/maybe", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn maybe(
    tenant: TenantContext,
    principal: Principal,
    _: Option<ValidJson<Note>>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

/// Keep raw bytes.
#[endpoint(post, path = "/raw", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn raw(tenant: TenantContext, principal: Principal, _: RawBody) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

/// Keep plain bytes.
#[endpoint(post, path = "/plain", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn plain(tenant: TenantContext, principal: Principal, _: Body) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

/// Keep an upload.
#[endpoint(post, path = "/upload", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn upload(
    tenant: TenantContext,
    principal: Principal,
    upload: Upload,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    let mut bytes = upload.into_stream(|_| Error::bad_request("slow.upload", "Broken."));
    while let Some(chunk) = bytes.next().await {
        chunk?;
    }
    keep(&tenant).await
}

/// Keep a large upload.
#[endpoint(post, path = "/large", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn large(
    tenant: TenantContext,
    principal: Principal,
    body: Upload,
) -> Result<Data<bool>, Error> {
    upload(tenant, principal, body).await
}

/// Keep a note once a person approves.
#[endpoint(post, path = "/asked", permission = "slow.keep", approval = "agent", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn asked(
    tenant: TenantContext,
    principal: Principal,
    _: ValidJson<Note>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

/// Mở lại khách đang tạm khoá ngay trước khi handler hỏi khách: đứng đúng giữa lần kiểm của lớp idempotency và lần kiểm của
/// handler.
struct Reopens;

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Reopens {
    type Rejection = Error;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Error> {
        let principal = Principal::from_request_parts(parts, state).await?;
        let registry = parts.extensions.get::<DatabaseRegistry>().expect("the registry").clone();
        set_status(&registry, principal.tenant_id(), "active").await;
        Ok(Reopens)
    }
}

/// Keep a note for a tenant that is active again just before the handler asks.
#[endpoint(post, path = "/reopened", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn reopened(
    _: Reopens,
    tenant: TenantContext,
    principal: Principal,
    _: ValidJson<Note>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&tenant).await
}

// Handler không hỏi khách của request: tự mở khách theo người gọi.
/// Keep a note without asking for the tenant of the request.
#[endpoint(post, path = "/unasked", permission = "slow.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn unasked(
    axum::Extension(registry): axum::Extension<DatabaseRegistry>,
    principal: Principal,
    _: ValidJson<Note>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    keep(&registry.tenant(principal.tenant_id()).await?).await
}

struct Slow;

impl Module for Slow {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow", "")
            .migrations(|| vec![Box::new(Tables)])
            .permissions([KEEP])
            .unstable(|it| it.sync_resources([SyncResource::new("json", "/json", KEEP, "Notes.")]))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![json_note, maybe, raw, plain, upload, asked, reopened, unasked])?;
        // Trần thân lớn: lớp idempotency giữ key TRƯỚC khi đọc thân.
        let large: autoxide_kernel::http::Routes = routes![large];
        context.routes(large.body_limit(64 * 1024 * 1024))?;
        context.tools([Tool::new(
            "keep",
            "Keep a note.",
            |tenant: TenantContext, _: Principal, _: NoInput| async move {
                keep(&tenant).await.map(|kept| kept.data)
            },
        )
        .requires(KEEP)])
    }
}

/// Đếm số lần lớp idempotency nhận một key (mỗi lần là một dòng ghi cho khách).
#[derive(Default)]
struct Counting {
    kept: MemoryIdempotencyStore,
    begun: AtomicUsize,
}

#[async_trait::async_trait]
impl IdempotencyStore for Counting {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        self.begun.fetch_add(1, Ordering::SeqCst);
        self.kept.begin(tenant, scope, key, fingerprint, locked_until).await
    }

    async fn complete(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        self.kept.complete(tenant, id, response).await
    }

    async fn abandon(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        self.kept.abandon(tenant, id).await
    }
}

async fn status(app: &TestApp, tenant: &TenantContext, status: &str) {
    set_status(app.registry(), tenant.id(), status).await;
}

async fn set_status(registry: &DatabaseRegistry, id: TenantId, status: &str) {
    let write = autoxide_testkit::all_tenants(registry.control()).begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_tenants SET status = :s WHERE id = :id")
        .bind("s", status.to_owned())
        .bind("id", id.as_uuid())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
    registry.invalidate(id);
}

async fn count(app: &TestApp, table: &str) -> i64 {
    let read = autoxide_testkit::all_tenants(app.database()).read_latest();
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let rows: Vec<(i64,)> = read.sql(&sql).all().await.unwrap();
    rows[0].0
}

/// Số dòng đã giữ và số yêu cầu duyệt.
async fn kept(app: &TestApp) -> (i64, i64) {
    (count(app, "slow_notes").await, count(app, "kernel_approval_requests").await)
}

async fn clear(app: &TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for table in ["slow_notes", "kernel_approval_requests"] {
        write.sql(&format!("DELETE FROM {table}")).execute().await.unwrap();
    }
    write.commit().await.unwrap();
}

/// Gửi `body` tới `path`; khách `a` chuyển sang `state` sau khi máy chủ bắt đầu chờ thân và trước khi thân tới.
async fn while_waiting(
    app: &TestApp,
    a: &TenantContext,
    path: &str,
    body: &str,
    state: &str,
) -> (u16, String) {
    let request = app.post(path).token("robot").header("content-type", "application/json");
    let request = request.header("accept", "application/json, text/event-stream");
    let request = request.header("host", "localhost");
    // Các đường này cần cùng key ở mọi lần gửi; đường khác để testkit tự đặt key mới.
    let same = ["/large", "/reopened", "/unasked"].iter().any(|end| path.ends_with(end));
    let request =
        if same { request.header("idempotency-key", &format!("same-{body}")) } else { request };
    // `/mcp` không nằm trong tài liệu OpenAPI.
    let request = if path == "/mcp" { request.unchecked() } else { request };
    let (waiting, changed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (waits, ready) = (Arc::clone(&waiting), Arc::clone(&changed));
    let mut rest = Some(body.as_bytes().to_vec());
    // Mảnh rỗng tới khi khách đổi trạng thái xong.
    let request = request.chunks(std::iter::from_fn(move || {
        waits.store(true, Ordering::SeqCst);
        if ready.load(Ordering::SeqCst) { rest.take() } else { Some(Vec::new()) }
    }));
    let change = async {
        while !waiting.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        match state {
            "read-only" => app.set_read_only("a", true).await.unwrap(),
            state => status(app, a, state).await,
        }
        changed.store(true, Ordering::SeqCst);
        std::future::pending::<()>().await;
    };
    // Request xong mà chưa từng chờ thân thì cũng dừng: hỏng ở phép so sánh bên dưới, không treo.
    let answer = tokio::select! {
        answer = request.send() => answer.unwrap(),
        () = change => unreachable!(),
    };
    let (code, text) = (answer.status_code().as_u16(), answer.text());
    assert!(changed.load(Ordering::SeqCst), "{path}: the body was never awaited: {code} {text}");
    (code, text)
}

/// Mỗi đường đọc thân, mỗi trạng thái. `store`: app có lớp idempotency (nó đọc thân trước handler).
async fn nothing_is_kept(store: Option<Arc<Counting>>) {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(9), ["slow.keep".to_owned()]);
        let agent = agent.via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent);
        let builder =
            TestApp::builder(test).module(Slow).tenant("a").principal_in("a", "robot", agent);
        let app = match &store {
            Some(store) => builder.provide::<dyn IdempotencyStore>(store.clone()),
            None => builder,
        };
        let app = app.build().await.unwrap();
        let begun = || store.as_ref().map_or(0, |store| store.begun.load(Ordering::SeqCst));
        let a = app.tenant("a").await.unwrap();
        let note = json!({"text": "hi"}).to_string();
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "slow.keep", "arguments": {}}
        });
        let call = call.to_string();
        let ways = ["json", "maybe", "raw", "plain", "upload", "asked", "mcp"];
        let ways = ways.map(|way| match way {
            "mcp" => ("/mcp".to_owned(), &call),
            way => (format!("/api/v1/slow/{way}"), &note),
        });
        // Không ai chặn thì mọi đường đều ghi (hay xin duyệt): phần dưới không xanh vì lý do khác.
        for (path, body) in &ways {
            let (code, text) = while_waiting(&app, &a, path, body, "active").await;
            assert!(code < 300 && !text.contains("isError\":true"), "{path}: {code} {text}");
        }
        assert_eq!(kept(&app).await, (6, 1));

        let mut wrong = Vec::new();
        for (path, body) in &ways {
            for (state, expected) in [
                ("read-only", "tenant_read_only"),
                ("suspended", "tenant_suspended"),
                ("deleted", "tenant_"),
            ] {
                clear(&app).await;
                let before = begun();
                let (code, text) = while_waiting(&app, &a, path, body, state).await;
                // Khách chỉ đọc vẫn được giữ key: có lệnh được phép chạy trong lúc đó.
                let held = state != "read-only" && begun() > before;
                let after = kept(&app).await;
                if after != (0, 0) || held || !text.contains(expected) {
                    wrong
                        .push(format!("{path} {state}: {after:?}, key held {held}, {code} {text}"));
                }
                status(&app, &a, "active").await;
                app.set_read_only("a", false).await.unwrap();
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_bi_chan_trong_luc_cho_than_thi_khong_ghi_gi() {
    nothing_is_kept(None).await;
}

/// Lớp idempotency đọc thân trước: nó cũng không giữ key nào cho khách đã tạm khoá hay xoá.
#[tokio::test]
async fn khach_bi_chan_trong_luc_lop_idempotency_cho_than() {
    nothing_is_kept(Some(Arc::default())).await;
}

/// Khách bị chặn giữa lúc tải lên lớn có `Idempotency-Key`: lệnh chưa chạy nên lời từ chối không được giữ làm kết quả; hết bị
/// chặn thì gửi lại cùng key phải chạy.
#[tokio::test]
async fn het_bi_chan_thi_gui_lai_cung_key_van_chay() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Slow)
            .tenant("a")
            .user_in("a", "robot", 9, &["slow.keep"])
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        for state in ["suspended", "read-only"] {
            let path = "/api/v1/slow/large";
            let (code, text) = while_waiting(&app, &a, path, state, state).await;
            assert_eq!(code, 403, "{state}: {text}");
            status(&app, &a, "active").await;
            app.set_read_only("a", false).await.unwrap();
            clear(&app).await;
            let (code, text) = while_waiting(&app, &a, path, state, "active").await;
            assert_eq!((code, kept(&app).await.0), (200, 1), "{state}: {text}");
        }
    })
    .await
    .unwrap();
}

/// Tắt nhật ký request: nó mở khách ở nền sau mỗi request, nên có thể nạp lại trạng thái cũ vào bản nhớ của sổ khách đúng lúc bài
/// đổi trạng thái.
const NO_LOG: (&str, &str) = ("AUTOXIDE_REQUEST_LOG_DAYS", "0");

/// Khách tạm khoá lúc lớp idempotency kiểm (trước khi đọc thân, hay trong lúc chờ thân) rồi được mở lại trước khi handler hỏi:
/// lệnh không được chạy mà không giữ key, nên gửi lại cùng key không bao giờ ghi hai lần. Lời từ chối thì không bị giữ.
#[tokio::test]
async fn mo_lai_giua_hai_lan_kiem_thi_khong_chay_hai_lan() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Slow)
            .tenant("a")
            .user_in("a", "robot", 9, &["slow.keep"])
            .setting(NO_LOG.0, NO_LOG.1)
            .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let mut wrong = Vec::new();
        for path in ["/api/v1/slow/reopened", "/api/v1/slow/unasked"] {
            for from_the_start in [true, false] {
                let case = format!("{path}, suspended from the start: {from_the_start}");
                let body = json!({"text": case}).to_string();
                clear(&app).await;
                let first = if from_the_start {
                    status(&app, &a, "suspended").await;
                    let request = app.post(path).token("robot");
                    let request = request.header("idempotency-key", &format!("same-{body}"));
                    let request = request.header("content-type", "application/json");
                    let answer = request.bytes(body.clone()).send().await.unwrap();
                    (answer.status_code().as_u16(), answer.text())
                } else {
                    while_waiting(&app, &a, path, &body, "suspended").await
                };
                let ran = kept(&app).await.0;
                status(&app, &a, "active").await;
                // Gửi lại hai lần: lần đầu chạy (hay phát lại), lần sau chỉ phát lại.
                let second = while_waiting(&app, &a, path, &body, "active").await;
                let third = while_waiting(&app, &a, path, &body, "active").await;
                let notes = kept(&app).await.0;
                let refused = first.0 == 403 && first.1.contains("tenant_suspended") && ran == 0;
                if !(refused && second.0 == 200 && third.0 == 200 && notes == 1) {
                    wrong.push(format!(
                        "{case}: {ran} then {notes} notes; {first:?}, {second:?}, {third:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    })
    .await
    .unwrap();
}

/// Mọi câu trả lời cho một khách không phục vụ, từ đầu và trong lúc chờ thân: trạng thái, header, thân.
async fn refusals(store: bool) -> Vec<String> {
    let mut answers = Vec::new();
    TestDatabase::run(async |test| {
        let builder = TestApp::builder(test).module(Slow).tenant("a");
        let builder = builder.user_in("a", "robot", 9, &["slow.keep"]).setting(NO_LOG.0, NO_LOG.1);
        let app = if store {
            builder.provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        } else {
            builder
        };
        let app = app.build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        answers.clear();
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "slow.keep", "arguments": {}}});
        let write = json!({"id": "1", "method": "POST", "path": "/api/v1/slow/json",
            "body": {"text": "hi"}, "idempotency_key": "queued"});
        let ways = [
            // Lô ghi đồng bộ: từng lệnh nhận lời từ chối trong kết quả của mình.
            ("/api/v1/kernel/sync/batch", json!({"operations": [write]})),
            ("/api/v1/slow/json", json!({"text": "hi"})),
            ("/api/v1/slow/raw", json!({"text": "hi"})),
            ("/mcp", call),
        ];
        for state in ["suspended", "provisioning", "deleted"] {
            for (path, body) in &ways {
                status(&app, &a, state).await;
                for language in ["en", "vi"] {
                    let request = app.post(path).token("robot").header("host", "localhost");
                    let request = request.header("accept-language", language);
                    let request = request.header("accept", "application/json, text/event-stream");
                    let answer = request.json(body.clone()).unchecked().send().await.unwrap();
                    // Bỏ header đổi theo từng request, và `Vary`: nó dành cho cache dùng chung, thứ không lưu câu trả lời của
                    // lệnh ghi.
                    let mut headers = answer.header_pairs();
                    headers.retain(|(name, _)| !["x-request-id", "vary"].contains(name));
                    headers.sort_unstable();
                    let code = answer.status_code().as_u16();
                    answers.push(format!("{state} {path}: {code} {headers:?} {}", answer.text()));
                }
                status(&app, &a, "active").await;
                let waited = while_waiting(&app, &a, path, &body.to_string(), state).await;
                answers.push(format!("{state} {path} while waiting: {waited:?}"));
            }
        }
        // ID của khách mới sinh ở mỗi app.
        let id = a.id().to_string();
        answers.iter_mut().for_each(|answer| *answer = answer.replace(&id, "<tenant>"));
    })
    .await
    .unwrap();
    answers
}

/// Lời từ chối vì khách không phục vụ là một, dù lớp idempotency hay handler trả: trạng thái, mã, câu (cả bản dịch), header.
#[tokio::test]
async fn loi_tu_choi_khong_doi_khi_co_lop_idempotency() {
    let (with, without) = (refusals(true).await, refusals(false).await);
    assert_eq!(with.len(), 36);
    let differ: Vec<String> = with
        .iter()
        .zip(&without)
        .filter(|(with, without)| with != without)
        .map(|(with, without)| format!("with: {with}\nwithout: {without}"))
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
    assert!(with.iter().all(|answer| answer.contains("tenant_")), "{with:?}");
}
