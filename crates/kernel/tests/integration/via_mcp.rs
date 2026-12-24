//! `Principal::via_mcp`: lệnh tới qua `/mcp` mang dấu, kể cả tool của core và job nhập do tool `kernel.create_import`
//! tạo; REST và GraphQL thì không. Event ghi bởi lệnh đó (và bởi job của nó) mang dấu tới người nhận (`Actor::via_mcp`). Client không tự khai, không tự bỏ được dấu; job xếp trước khi có dấu vẫn chạy.
//! Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{ActorKind, Permission, Principal};
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::http::{State, endpoint};
use autoxide_kernel::imports::{ImportColumn, ImportContext, ImportHandler, ImportRow, Importer};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::json;

const LAB_WRITE: Permission = Permission::new("lab.write", "Add items.");
const COLUMNS: [ImportColumn; 1] = [ImportColumn::text("name", "Name.").required()];
const LAB_ITEMS: Importer = Importer::new("lab.items", "Items, one per row.", LAB_WRITE, &COLUMNS);

/// Dấu và loại bên gọi mà module thấy ở từng lượt gọi / từng dòng nhập.
type Seen = Arc<Mutex<Vec<(bool, ActorKind)>>>;

fn note(seen: &Seen, principal: &Principal) -> bool {
    seen.lock().unwrap().push((principal.via_mcp(), principal.actor_kind()));
    principal.via_mcp()
}

/// Whether the call came through MCP.
#[derive(serde::Serialize, autoxide_kernel::http::Schema)]
struct SeenView {
    via_mcp: bool,
}

/// Tell whether the call came through MCP.
#[endpoint(get, path = "/seen", signed_in, responses((status = 200, description = "Whether it did.", body = Data<SeenView>)))]
async fn seen(State(seen): State<Seen>, principal: Principal) -> Data<SeenView> {
    Data { data: SeenView { via_mcp: note(&seen, &principal) } }
}

struct LabImport(Seen);

#[async_trait::async_trait]
impl ImportHandler for LabImport {
    type Row = ();

    async fn check(&self, context: &ImportContext, _: &ImportRow) -> Result<(), Error> {
        note(&self.0, context.principal());
        Ok(())
    }

    async fn write(&self, _: &ImportContext, _: &TenantTx, _: Vec<()>) -> Result<(), Error> {
        Ok(())
    }
}

/// Người làm (`Actor`) mà bên nhận event nhập file thấy: dấu, loại.
type Told = Arc<Mutex<Vec<(bool, &'static str)>>>;

struct Listener(Told);

#[async_trait::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.lock().unwrap().push((event.actor.via_mcp, event.actor.kind()));
        Ok(())
    }
}

struct Lab(Seen, Told);

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([LAB_WRITE]).importers([LAB_ITEMS])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![seen].with_state(self.0.clone()))?;
        let seen = self.0.clone();
        context.tools(vec![
            Tool::new(
                "seen",
                "Tell whether the call came through MCP.",
                move |_: TenantContext, principal: Principal, _: NoInput| {
                    let seen = seen.clone();
                    async move { Ok::<_, Error>(note(&seen, &principal)) }
                },
            )
            .for_any_signed_in()
            .read_only(),
        ])?;
        context.subscribe(Subscription::new(
            "kernel.import_finished",
            Arc::new(Listener(self.1.clone())),
        ))?;
        context.import_handler(&LAB_ITEMS, Arc::new(LabImport(self.0.clone())))
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Seen, Told) {
    let (seen, told) = (Seen::default(), Told::default());
    let app = TestApp::builder(test)
        .module(Lab(seen.clone(), told.clone()))
        .user("ada", 2, &["lab.write"])
        .publish_users()
        .build()
        .await
        .unwrap();
    (app, seen, told)
}

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

const HUMAN: ActorKind = ActorKind::Human;

#[tokio::test]
async fn chi_loi_goi_qua_mcp_mang_dau() {
    TestDatabase::run(async |test| {
        let (app, seen, _) = app(test).await;
        // REST và GraphQL: không dấu; header client tự nghĩ ra không làm nó thành có.
        let answer = app
            .get("/api/v1/lab/seen")
            .token("ada")
            .header("via-mcp", "true")
            .header("autoxide-via-mcp", "true")
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["via_mcp"], false, "{}", answer.text());
        let answer = app
            .post("/api/v1/graphql")
            .token("ada")
            .json(json!({"query": "{ lab_seen { via_mcp } }"}))
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(
            seen.lock().unwrap().drain(..).collect::<Vec<_>>(),
            [(false, HUMAN); 2],
            "{}",
            answer.text()
        );

        // Tool gọi bằng chính phiên của người đó: có dấu, loại bên gọi vẫn là người.
        let mcp = app.mcp("ada").await.unwrap();
        let answer = mcp.call_tool(tool("lab.seen", json!({}))).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"], true);
        assert_eq!(seen.lock().unwrap().drain(..).collect::<Vec<_>>(), [(true, HUMAN)]);
        // Đối số lạ để bỏ dấu: tool từ chối, không chạy.
        let answer = mcp.call_tool(tool("lab.seen", json!({"via_mcp": false}))).await.unwrap();
        assert!(
            answer.is_error == Some(true) || seen.lock().unwrap().iter().all(|(mark, _)| *mark)
        );
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_nhap_do_tool_cua_core_tao_mang_dau_con_rest_thi_khong() {
    TestDatabase::run(async |test| {
        let (app, seen, told) = app(test).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        let mcp = app.mcp("ada").await.unwrap();
        let start = async || {
            let input = json!({"importer": "lab.items", "content": "name\nx\n"});
            let answer = mcp.call_tool(tool("kernel.create_import", input)).await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{answer:?}");
        };
        start().await;
        drain(&app).await;
        assert_eq!(seen.lock().unwrap().drain(..).collect::<Vec<_>>(), [(true, HUMAN)]);
        // Event do job ghi: vẫn là người đó, kèm dấu "qua MCP".
        while dispatcher.run_once().await.unwrap() > 0 {}
        assert_eq!(told.lock().unwrap().drain(..).collect::<Vec<_>>(), [(true, "user")]);

        let answer = app
            .request(Method::POST, "/api/v1/kernel/imports?importer=lab.items")
            .token("ada")
            .header("content-type", "text/csv")
            .bytes("name\nx\n")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        drain(&app).await;
        assert_eq!(seen.lock().unwrap().drain(..).collect::<Vec<_>>(), [(false, HUMAN)]);
        while dispatcher.run_once().await.unwrap() > 0 {}
        assert_eq!(told.lock().unwrap().drain(..).collect::<Vec<_>>(), [(false, "user")]);

        // Job xếp bởi bản trước (bản chụp chưa có trường này) đang chờ khi nâng cấp: vẫn đọc và chạy được.
        start().await;
        let tenants = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let waiting: Vec<(String,)> = tenants
            .sql("SELECT payload FROM kernel_jobs WHERE kind = 'kernel.run_import' AND completed_at IS NULL")
            .all()
            .await
            .unwrap();
        assert_eq!(waiting.len(), 1);
        let old = waiting[0].0.replace(r#","via_mcp":true"#, "").replace(r#""via_mcp":true,"#, "");
        assert_ne!(old, waiting[0].0, "payload carries the mark");
        tenants
            .sql("UPDATE kernel_jobs SET payload = :old WHERE kind = 'kernel.run_import' AND completed_at IS NULL")
            .bind("old", old)
            .execute()
            .await
            .unwrap();
        tenants.commit().await.unwrap();
        drain(&app).await;
        assert_eq!(seen.lock().unwrap().drain(..).collect::<Vec<_>>(), [(false, HUMAN)]);
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
