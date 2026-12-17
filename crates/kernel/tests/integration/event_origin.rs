//! Nguồn request trên event (`Delivered::origin`): event ghi trong một request REST mang id request, IP và cổng
//! nguồn của client; qua tool MCP cũng vậy; event ghi ngoài request (job, CLI) không có. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, RequestOrigin, Subscription,
};
use autoxide_kernel::http::{Routes, Schema, State, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use serde::{Deserialize, Serialize};
use tower::ServiceExt as _;

#[derive(Serialize)]
struct Pinged {
    note: String,
}

impl Event for Pinged {
    const NAME: &'static str = "pings.pinged";
}

/// Record a ping event.
#[endpoint(post, path = "/", public, responses((status = 204, description = "Recorded.")))]
async fn ping(
    State(outbox): State<Outbox>,
    tenant: TenantContext,
) -> Result<axum::http::StatusCode, Error> {
    record(&outbox, &tenant, "request").await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn record(outbox: &Outbox, tenant: &TenantContext, note: &str) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    outbox
        .record(&transaction, tenant, Actor::system(), None, &Pinged { note: note.to_owned() })
        .await?;
    transaction.commit().await
}

/// No input.
#[derive(Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct NoInput {}

/// Bên nhận ghi lại mọi event.
#[derive(Default)]
struct Recorder(Mutex<Vec<Delivered>>);

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.lock().unwrap().push(event.clone());
        Ok(())
    }
}

struct Pings {
    outbox: Arc<Mutex<Option<Outbox>>>,
    recorder: Arc<Recorder>,
}

impl Module for Pings {
    fn manifest(&self) -> Manifest {
        Manifest::new("pings", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "pings",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "pings",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .events([EventInfo::new("pings.pinged", "A ping was recorded.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let outbox = context.kernel::<Outbox>()?;
        *self.outbox.lock().unwrap() = Some(outbox.clone());
        let routes: Routes = routes![ping].with_state(outbox.clone());
        context.routes(routes)?;
        let tool_outbox = outbox.clone();
        context.tools(vec![
            Tool::new(
                "ping",
                "Record a ping event.",
                move |tenant: TenantContext, _: Principal, _: NoInput| {
                    let outbox = tool_outbox.clone();
                    async move {
                        record(&outbox, &tenant, "mcp").await?;
                        Ok(true)
                    }
                },
            )
            .for_any_signed_in(),
        ])?;
        context.subscribe(Subscription::new("pings.pinged", self.recorder.clone()))?;
        Ok(())
    }
}

#[tokio::test]
async fn event_ghi_trong_request_mang_nguon_request() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let slot = Arc::new(Mutex::new(None));
        let app = TestApp::builder(test)
            .module(Pings { outbox: slot.clone(), recorder: recorder.clone() })
            .build()
            .await
            .unwrap();

        // Request REST từ một client nối thẳng (không cấu hình proxy): IP và cổng của kết nối.
        let mut request = Request::post("/api/v1/pings")
            .header("x-request-id", "req-origin-1")
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo("203.0.113.9:4711".parse::<SocketAddr>().unwrap()));
        let response = app.router().into_axum().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 204);

        // Ngoài request (như job, lệnh CLI): không có nguồn.
        let outbox = slot.lock().unwrap().clone().unwrap();
        record(&outbox, &app.default_tenant(), "job").await.unwrap();

        let dispatcher = app.modules().dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 2);
        let seen = recorder.0.lock().unwrap();
        let by_note = |note: &str| {
            seen.iter().find(|event| event.payload["note"] == note).unwrap().origin.clone()
        };
        assert_eq!(
            by_note("request"),
            Some(RequestOrigin::new(
                "req-origin-1",
                Some("203.0.113.9".parse().unwrap()),
                Some(4711)
            ))
        );
        assert_eq!(by_note("job"), None);
    })
    .await
    .unwrap();
}

// Tool MCP chạy trong request HTTP của endpoint MCP: event nó ghi mang nguồn của request đó (id do lớp request id
// sinh; client test không có socket nên không có IP / cổng).
#[tokio::test]
async fn event_ghi_qua_tool_mcp_mang_nguon_request() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let app = TestApp::builder(test)
            .user("ada", 1, &[])
            .module(Pings { outbox: Arc::new(Mutex::new(None)), recorder: recorder.clone() })
            .build()
            .await
            .unwrap();
        let client = app.mcp("ada").await.unwrap();
        let result = client.call_tool(tool("pings.ping", serde_json::json!({}))).await.unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");

        let dispatcher = app.modules().dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        let seen = recorder.0.lock().unwrap();
        let origin =
            seen[0].origin.clone().expect("an event recorded by an MCP tool has an origin");
        assert!(!origin.request_id.is_empty());
        assert_eq!((origin.client_ip, origin.client_port), (None, None));
    })
    .await
    .unwrap();
}
