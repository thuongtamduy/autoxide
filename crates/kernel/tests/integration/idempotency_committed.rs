//! Lệnh có `Idempotency-Key` hỏng vì lỗi máy chủ: đã commit (hay có thể đã commit) thì gửi lại cùng key không chạy lại, chưa ghi
//! gì thì gửi lại là chạy. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::migration::{
    HelperTable, Migration, Plan, Table, drop_helper_tables, helper_tables, schema,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_testkit::{MemoryIdempotencyStore, TestApp, TestDatabase, all_tenants};
use axum::extract::State;
use sea_orm::{ConnAcquireErr, ConnectionTrait as _, DbErr};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

const KEEP: Permission = Permission::new("late.keep", "Keep notes.");

struct Tables;

impl Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_late"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("late_notes")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .primary_key(["tenant_id", "id"]),
        );
        helper_tables(plan, "late", &[HelperTable::Throttle]);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "late", &[HelperTable::Throttle]);
        plan.drop_table("late_notes");
    }
}

/// Hết hạn chờ một kết nối: lỗi thật khi database nghẽn.
fn busy() -> Error {
    DbErr::ConnectionAcquire(ConnAcquireErr::Timeout).into()
}

#[derive(Deserialize, utoipa::ToSchema)]
struct Note {
    /// How the command fails.
    how: String,
}

impl Validate for Note {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Một lệnh ghi một dòng, hỏng theo cách `how` nêu; `well`: từ giờ không hỏng nữa.
#[derive(Clone, Default)]
struct Late {
    well: Arc<AtomicBool>,
    ran: Arc<AtomicUsize>,
    started: Arc<Notify>,
    go_on: Arc<Notify>,
}

async fn insert(tenant: &TenantContext) -> Result<autoxide_kernel::db::TenantTx, Error> {
    let write = tenant.db().begin_write().await?;
    let insert = "INSERT INTO late_notes (tenant_id, id) VALUES (:tenant, :id)";
    write.sql(insert).bind("id", Uuid::now_v7()).execute().await?;
    Ok(write)
}

async fn keep(tenant: &TenantContext) -> Result<(), Error> {
    insert(tenant).await?.commit().await
}

impl Late {
    async fn work(&self, tenant: &TenantContext, how: &str) -> Result<bool, Error> {
        self.ran.fetch_add(1, Ordering::SeqCst);
        let well = self.well.load(Ordering::SeqCst);
        match how {
            // Ghi xong rồi mới hỏng.
            "busy after" => {
                keep(tenant).await?;
                return Err(busy());
            }
            "broken after" => {
                keep(tenant).await?;
                return Err(Error::internal("the answer cannot be built"));
            }
            "after a task of its own" => {
                let tenant = tenant.clone();
                tokio::spawn(async move { keep(&tenant).await }).await.unwrap()?;
                return Err(busy());
            }
            "slow, then busy after" => {
                self.started.notify_one();
                self.go_on.notified().await;
                keep(tenant).await?;
                return Err(busy());
            }
            // Chưa ghi gì của lệnh: chỉ kernel đếm lượt.
            "busy before" if !well => {
                let throttle = Throttle::new("late", 100, Duration::from_secs(60))?;
                assert!(throttle.hit(tenant, "someone").await?.is_allowed());
                return Err(busy());
            }
            "undone" if !well => {
                drop(insert(tenant).await?);
                return Err(busy());
            }
            "commit refused" if !well => {
                let write = insert(tenant).await?;
                let insert =
                    "INSERT INTO late_refs (tenant_id, id, other) VALUES (:tenant, :id, :other)";
                let insert = write.sql(insert).bind("id", Uuid::now_v7());
                insert.bind("other", Uuid::now_v7()).execute().await?;
                write.commit().await?;
                panic!("the database refuses this commit");
            }
            _ => {}
        }
        keep(tenant).await?;
        Ok(true)
    }
}

/// Keep a note.
#[endpoint(post, path = "/notes", permission = "late.keep", responses(
    (status = 200, description = "Kept.", body = Data<bool>),
))]
async fn note(
    State(late): State<Late>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(note): ValidJson<Note>,
) -> Result<Data<bool>, Error> {
    principal.require(&KEEP)?;
    late.work(&tenant, &note.how).await.map(|data| Data { data })
}

impl Module for Late {
    fn manifest(&self) -> Manifest {
        Manifest::new("late", "").migrations(|| vec![Box::new(Tables)]).permissions([KEEP])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![note].with_state(self.clone()))?;
        let late = self.clone();
        context.tools([Tool::new(
            "keep",
            "Keep a note.",
            move |tenant: TenantContext, _: Principal, note: Note| {
                let late = late.clone();
                async move { late.work(&tenant, &note.how).await }
            },
        )
        .requires(KEEP)])
    }
}

async fn app(test: &TestDatabase, late: &Late) -> TestApp {
    let app = TestApp::builder(test)
        .module(late.clone())
        .user("ann", 1, &["late.keep"])
        .provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))
        .build()
        .await
        .unwrap();
    // Khoá ngoại hoãn tới lúc commit: database từ chối chính lần commit.
    let refs = "CREATE TABLE late_refs (tenant_id uuid NOT NULL, id uuid PRIMARY KEY, other uuid \
                REFERENCES late_refs (id) DEFERRABLE INITIALLY DEFERRED)";
    app.database().write().execute_unprepared(refs).await.unwrap();
    app
}

async fn notes(app: &TestApp) -> i64 {
    let read = all_tenants(app.database()).read_latest();
    let rows: Vec<(i64,)> = read.sql("SELECT COUNT(*) FROM late_notes").all().await.unwrap();
    rows[0].0
}

/// Gửi lệnh `how` qua REST hay MCP, mỗi cặp một key: trạng thái và thân.
async fn send(app: &TestApp, over_mcp: bool, how: &str) -> (u16, String) {
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "late.keep", "arguments": {"how": how}}});
    let request = match over_mcp {
        true => app.post("/mcp").json(call).header("host", "localhost"),
        false => app.post("/api/v1/late/notes").json(json!({"how": how})),
    };
    let request = request.header("accept", "application/json, text/event-stream").token("ann");
    let key = format!("{how}, MCP {over_mcp}");
    let answer = request.header("idempotency-key", &key).unchecked().send().await.unwrap();
    (answer.status_code().as_u16(), answer.text())
}

/// Lệnh hỏng ở máy chủ: REST trả 5xx, MCP trả lỗi tool trong HTTP 200.
fn failed((status, text): &(u16, String)) -> bool {
    *status >= 500 || (*status == 200 && text.contains("\"isError\":true"))
}

/// Database nghẽn hay lỗi máy chủ ngay sau khi lệnh commit: gửi lại cùng key không ghi lần hai, mà được bảo tự tra kết quả.
#[tokio::test]
async fn da_commit_roi_hong_thi_gui_lai_khong_chay_lai() {
    TestDatabase::run(async |test| {
        let late = Late::default();
        let app = app(test, &late).await;
        let mut wrong = Vec::new();
        for over_mcp in [false, true] {
            for how in ["busy after", "broken after", "after a task of its own"] {
                let (before, ran) = (notes(&app).await, late.ran.load(Ordering::SeqCst));
                let first = send(&app, over_mcp, how).await;
                let again = [send(&app, over_mcp, how).await, send(&app, over_mcp, how).await];
                let kept = notes(&app).await - before;
                let ran = late.ran.load(Ordering::SeqCst) - ran;
                let told = again.iter().all(|(status, text)| {
                    *status == 409 && text.contains("idempotency_result_unknown")
                });
                if !(failed(&first) && told && (kept, ran) == (1, 1)) {
                    wrong.push(format!(
                        "{how}, MCP {over_mcp}: ran {ran}, kept {kept}; {first:?}, {again:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    })
    .await
    .unwrap();
}

/// Lệnh hỏng mà chưa ghi gì (chỉ kernel đếm lượt, transaction bỏ dở, database từ chối commit): gửi lại cùng key là chạy.
#[tokio::test]
async fn hong_truoc_khi_ghi_thi_gui_lai_van_chay() {
    TestDatabase::run(async |test| {
        let late = Late::default();
        let app = app(test, &late).await;
        let mut wrong = Vec::new();
        for over_mcp in [false, true] {
            for how in ["busy before", "undone", "commit refused"] {
                let before = notes(&app).await;
                late.well.store(false, Ordering::SeqCst);
                let first = send(&app, over_mcp, how).await;
                let kept = notes(&app).await - before;
                late.well.store(true, Ordering::SeqCst);
                let again = [send(&app, over_mcp, how).await, send(&app, over_mcp, how).await];
                let done = again.iter().all(|answer| answer.0 == 200 && !failed(answer));
                let in_all = notes(&app).await - before;
                if !(failed(&first) && done && (kept, in_all) == (0, 1)) {
                    wrong.push(format!(
                        "{how}, MCP {over_mcp}: kept {kept} then {in_all}; {first:?}, {again:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    })
    .await
    .unwrap();
}

/// Nhiều lần gửi lại cùng lúc, trong khi lệnh đang chạy và sau khi nó commit rồi hỏng: lệnh chạy đúng một lần.
#[tokio::test]
async fn gui_lai_dong_thoi_van_chi_chay_mot_lan() {
    TestDatabase::run(async |test| {
        let late = Late::default();
        let app = app(test, &late).await;
        let how = "slow, then busy after";
        let resend =
            async || futures_util::future::join_all((0..8).map(|_| send(&app, false, how))).await;
        let others = async {
            late.started.notified().await;
            let during = resend().await;
            late.go_on.notify_one();
            during
        };
        let (first, during) = tokio::join!(send(&app, false, how), others);
        assert_eq!(first.0, 503, "{first:?}");
        for (status, text) in during {
            assert!(status == 409 && text.contains("idempotency_key_in_progress"), "{text}");
        }
        for (status, text) in resend().await {
            assert!(status == 409 && text.contains("idempotency_result_unknown"), "{text}");
        }
        assert_eq!((notes(&app).await, late.ran.load(Ordering::SeqCst)), (1, 1));
    })
    .await
    .unwrap();
}
