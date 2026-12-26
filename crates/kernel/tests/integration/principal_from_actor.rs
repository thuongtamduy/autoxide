//! `Principal::from_actor`: việc chạy theo event dựng lại người gọi từ `event.actor`. Event ghi tiếp có đúng người làm,
//! credential và dấu "qua MCP" của lệnh gốc; service đòi permission thì từ chối, dù lệnh gốc có permission đó.
//! Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{AccessPath, ActorKind, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::OAuthAccess;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

const LAB_WRITE: Permission = Permission::new("lab.write", "Touch the lab.");

/// Lệnh của người gọi.
#[derive(Serialize)]
struct Touched {}

impl Event for Touched {
    const NAME: &'static str = "lab.touched";
}

/// Việc nền chạy theo `lab.touched`.
#[derive(Serialize)]
struct Followed {}

impl Event for Followed {
    const NAME: &'static str = "lab.followed";
}

// Phần service dùng chung: chỉ cần `&Principal` để biết ai làm.
async fn record<E: Event>(
    outbox: &Outbox,
    tenant: &TenantContext,
    principal: &Principal,
    event: &E,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    outbox.record(&transaction, tenant, Actor::from(principal), None, event).await?;
    transaction.commit().await
}

/// Touch the lab.
#[endpoint(post, path = "/", permission = "lab.write", responses((status = 204, description = "Touched.")))]
async fn touch(
    State(outbox): State<Outbox>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    principal.require(&LAB_WRITE)?;
    record(&outbox, &tenant, &principal, &Touched {}).await?;
    Ok(NoContent)
}

/// Theo `lab.touched`: dựng lại người gọi, thử việc đòi permission, rồi ghi `lab.followed`.
struct Follow {
    outbox: Outbox,
    told: Told,
    refused: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl EventHandler for Follow {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.told.lock().unwrap().push((event.name.clone(), event.actor));
        let principal = Principal::from_actor(&event.actor, event.tenant.id()).unwrap();
        let refused = principal.require(&LAB_WRITE).unwrap_err();
        self.refused.lock().unwrap().push(refused.code().to_owned());
        record(&self.outbox, &event.tenant, &principal, &Followed {}).await
    }
}

/// Người làm mà bên nhận đọc được từ database, theo tên event.
type Told = Arc<Mutex<Vec<(String, Actor)>>>;

struct Listener(Told);

#[async_trait::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.lock().unwrap().push((event.name.clone(), event.actor));
        Ok(())
    }
}

struct Lab {
    told: Told,
    refused: Arc<Mutex<Vec<String>>>,
}

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "")
            .permissions([LAB_WRITE])
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| helper_tables(plan, "lab", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "lab", &[HelperTable::Events]),
                )]
            })
            .events([
                EventInfo::new("lab.touched", "The lab was touched."),
                EventInfo::new("lab.followed", "The work after a touch ran."),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let outbox = context.kernel::<Outbox>()?;
        context.routes(autoxide_kernel::routes![touch].with_state(outbox.clone()))?;
        let tools = outbox.clone();
        context.tools(vec![
            Tool::new(
                "touch",
                "Touch the lab.",
                move |tenant: TenantContext, principal: Principal, _: NoInput| {
                    let outbox = tools.clone();
                    async move {
                        record(&outbox, &tenant, &principal, &Touched {}).await?;
                        Ok::<_, Error>(true)
                    }
                },
            )
            .requires(LAB_WRITE),
        ])?;
        let follow = Follow { outbox, told: self.told.clone(), refused: self.refused.clone() };
        context.subscribe(Subscription::new("lab.touched", Arc::new(follow)))?;
        let listener = Arc::new(Listener(self.told.clone()));
        context.subscribe(Subscription::new("lab.followed", listener))
    }
}

#[tokio::test]
async fn viec_theo_event_giu_nguoi_lam_va_dau_mcp_ma_khong_co_quyen() {
    TestDatabase::run(async |test| {
        let (told, refused) = (Told::default(), Arc::new(Mutex::new(Vec::new())));
        let caller = |user| Principal::new(Uuid::from_u128(user), ["lab.write".to_owned()]);
        let (key, grant, support) =
            (Uuid::from_u128(0xe1), Uuid::from_u128(0xe2), Uuid::from_u128(0xe3));
        let agent = caller(3).via_api_key(key).with_actor_kind(ActorKind::Agent);
        let client =
            caller(4).with_oauth(OAuthAccess::new(grant, "client", "https://a.example/mcp"));
        let helper = caller(5).with_access(AccessPath::Support(support));
        let app = TestApp::builder(test)
            .module(Lab { told: told.clone(), refused: refused.clone() })
            .user("ada", 2, &["lab.write"])
            .principal("agent", agent)
            .principal("helper", helper)
            .build()
            .await
            .unwrap();
        let dispatcher = app.modules().dispatcher().unwrap();

        for (token, user, api_key, kind, access) in [
            ("ada", 2, None, "user", AccessPath::Direct),
            ("agent", 3, Some(key), "agent", AccessPath::Direct),
            ("helper", 5, None, "support", AccessPath::Support(support)),
        ] {
            for via_mcp in [true, false] {
                if via_mcp {
                    let mcp = app.mcp(token).await.unwrap();
                    let answer = mcp.call_tool(tool("lab.touch", json!({}))).await.unwrap();
                    assert_ne!(answer.is_error, Some(true), "{answer:?}");
                    mcp.cancel().await.unwrap();
                } else {
                    let answer = app.post("/api/v1/lab").token(token).send().await.unwrap();
                    assert_eq!(answer.status_code(), StatusCode::NO_CONTENT, "{}", answer.text());
                }
                while dispatcher.run_once().await.unwrap() > 0 {}

                let mut seen: Vec<(String, Actor)> = told.lock().unwrap().drain(..).collect();
                seen.sort_by(|a, b| b.0.cmp(&a.0));
                let names: Vec<&str> = seen.iter().map(|(name, _)| name.as_str()).collect();
                assert_eq!(names, ["lab.touched", "lab.followed"]);
                for (name, actor) in &seen {
                    assert_eq!(actor.via_mcp, via_mcp, "{token} {name}");
                    assert_eq!(actor.user_id, Some(Uuid::from_u128(user)), "{token} {name}");
                    assert_eq!(actor.api_key_id, api_key, "{token} {name}");
                    assert_eq!(actor.kind(), kind, "{token} {name}");
                    assert_eq!(actor.access, access, "{token} {name}");
                }
                assert_eq!(seen[0].1, seen[1].1, "cùng một người làm");
                let refusals: Vec<String> = refused.lock().unwrap().drain(..).collect();
                assert_eq!(
                    refusals,
                    ["permission_denied"],
                    "{token}: không mang quyền của lệnh gốc"
                );
            }
        }

        // Client OAuth: grant đi qua hai cột của event rồi về lại đúng credential. Ghi thẳng qua service (không qua HTTP):
        // token OAuth chỉ qua được `/mcp` khi có máy chủ cấp token.
        let tenant = app.default_tenant();
        let events = [
            EventInfo::new("lab.touched", "The lab was touched."),
            EventInfo::new("lab.followed", "The work after a touch ran."),
        ];
        let outbox = Outbox::standalone("lab", events);
        record(&outbox, &tenant, &client, &Touched {}).await.unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let seen: Vec<(String, Actor)> = told.lock().unwrap().drain(..).collect();
        assert_eq!(seen.len(), 2, "{seen:?}");
        for (name, actor) in &seen {
            assert_eq!(*actor, Actor::from(&client), "{name}");
            let rebuilt = Principal::from_actor(actor, tenant.id()).unwrap();
            assert_eq!(rebuilt.credential_id(), Some(grant), "{name}");
        }
    })
    .await
    .unwrap();
}
