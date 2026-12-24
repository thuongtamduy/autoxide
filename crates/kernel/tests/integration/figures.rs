//! `GET /api/v1/kernel/figures`: chỉ số người gọi có quyền, đúng đơn vị; số chậm / lỗi / sai loại không hỏng cả trang;
//! phân trang chỉ đọc số của trang; module gói tắt không hiện; REST và MCP một câu trả lời.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::access::{Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{CallerScope, OrgId, OrgTree, TenantId, UnitScope, root_of};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: ScopedPermission = ScopedPermission::new("shop.read", "Read the shop.");
const AUDIT: Permission = Permission::new("shop.audit", "Audit the shop.");

const ORDERS: Figure =
    Figure::count("shop.orders", "Orders to pack", READ.permission()).screen("shop.orders");
const DUE: Figure = Figure::money("shop.due", "Money due", READ.permission());
const CASES: Figure = Figure::count("shop.cases", "Open cases", AUDIT);
const STUCK: Figure = Figure::count("shop.a_stuck", "Stuck", READ.permission());
const HUNG: Figure = Figure::count("shop.b_hung", "Hung", READ.permission());
const BROKEN: Figure = Figure::count("shop.broken", "Broken", READ.permission());
const WRONG: Figure = Figure::money("shop.wrong", "Wrong", READ.permission());

type Asked = Arc<Mutex<Vec<(Figure, UnitScope)>>>;

struct Source(Figure, Asked);

#[async_trait::async_trait]
impl FigureSource for Source {
    fn figure(&self) -> Figure {
        self.0
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        self.1.lock().unwrap().push((self.0, scope.units()));
        if [STUCK, HUNG].contains(&self.0) {
            // Không bao giờ trả lời kịp: chỉ có thể bị bỏ vì quá hạn.
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
        if self.0 == BROKEN {
            return Err(Error::internal("the table is gone"));
        }
        if self.0 == DUE {
            return Ok(FigureValue::Money(vec![(Currency::VND, 50_000), (Currency::USD, -199)]));
        }
        Ok(FigureValue::Count(3))
    }
}

struct Shop(&'static [Figure], Asked);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
            .permissions([READ.permission(), AUDIT])
            .translation("vi", r#"{"text:Orders to pack": "Đơn chờ đóng gói"}"#)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        for figure in self.0 {
            context.contribute::<dyn FigureSource>(Arc::new(Source(*figure, self.1.clone())))?;
        }
        Ok(())
    }
}

/// Chỉ các số của module thử (module có sẵn cũng khai số của mình).
fn ids(body: &Value) -> Vec<&str> {
    let all = body["data"].as_array().unwrap_or_else(|| panic!("{body}"));
    all.iter().map(|f| f["id"].as_str().unwrap()).filter(|id| id.starts_with("shop.")).collect()
}

fn figure<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["data"].as_array().unwrap().iter().find(|figure| figure["id"] == id).unwrap()
}

async fn list(app: &TestApp, who: &str, query: &str) -> Value {
    let path = format!("/api/v1/kernel/figures{query}");
    app.get(&path).token(who).send().await.unwrap().json()
}

/// Gốc → north, south.
async fn tree(app: &TestApp, north: OrgId, south: OrgId) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, north, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, south, root, 8).await.unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn gia_tri_nhan_va_phan_trang() {
    TestDatabase::run(async |test| {
        let asked = Asked::default();
        let app = TestApp::builder(test)
            .user("boss", 1, &["shop.read", "shop.audit"])
            .user("nobody", 2, &[])
            .module(Shop(&[ORDERS, DUE, CASES], asked.clone()))
            .build()
            .await
            .unwrap();
        let body = list(&app, "boss", "").await;
        assert_eq!(ids(&body), ["shop.cases", "shop.due", "shop.orders"], "theo id: {body}");
        assert_eq!(
            *figure(&body, "shop.orders"),
            json!({
                "id": "shop.orders", "label": "Orders to pack", "kind": "count", "available": true,
                "count": 3, "amounts": null, "screen": "shop.orders"
            })
        );
        let due = figure(&body, "shop.due");
        assert_eq!(due["count"], Value::Null);
        assert_eq!(
            due["amounts"],
            json!([
                {"amount_minor": -199, "currency": "USD"},
                {"amount_minor": 50_000, "currency": "VND"}
            ])
        );
        assert!(ids(&list(&app, "nobody", "").await).is_empty());

        // Phân trang: chỉ đọc số của trang.
        asked.lock().unwrap().clear();
        let first = list(&app, "boss", "?limit=1&count=true").await;
        assert_eq!((ids(&first).len(), &first["pagination"]["total"]), (1, &json!(3)), "{first}");
        assert_eq!(asked.lock().unwrap().len(), 1);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap();
        let next = list(&app, "boss", &format!("?limit=5&cursor={cursor}")).await;
        assert_eq!(ids(&next), ["shop.due", "shop.orders"]);

        // Mọi tham số sai báo một lần.
        let bad = list(&app, "boss", "?limit=0&scope=unit").await;
        let fields: Vec<_> =
            bad["errors"].as_array().unwrap().iter().map(|e| &e["field"]).collect();
        assert_eq!(fields, ["limit", "org_id"], "{bad}");

        // MCP: cùng câu trả lời, theo ngôn ngữ của request.
        let mcp = app.mcp("boss").await.unwrap().with_header("accept-language", "vi");
        let tool = autoxide_testkit::tool("kernel.list_figures", json!({}));
        let through_mcp = mcp.call_tool(tool).await.unwrap().structured_content.unwrap();
        assert_eq!(figure(&through_mcp, "shop.orders")["label"], "Đơn chờ đóng gói");
        let request = app.get("/api/v1/kernel/figures").token("boss");
        let rest = request.header("accept-language", "vi").send().await.unwrap().json();
        assert_eq!(through_mcp, rest);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_cham_loi_hay_sai_loai_khong_hong_ca_trang() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            // Ngắn hơn mặc định của testkit (60 s) để số chậm bị bỏ; vẫn rộng cho số nhanh khi máy bận.
            .setting("AUTOXIDE_SOURCE_TIMEOUT_MS", "5000")
            .user("boss", 1, &["shop.read"])
            // Hai số treo đứng đầu trang, giữ cả hai chỗ chạy song song: các số sau vẫn phải tới lượt.
            .module(Shop(&[BROKEN, STUCK, HUNG, ORDERS, WRONG], Asked::default()))
            .build()
            .await
            .unwrap();
        let body = list(&app, "boss", "").await;
        for id in ["shop.broken", "shop.a_stuck", "shop.b_hung", "shop.wrong"] {
            let shown = figure(&body, id);
            assert_eq!(shown["available"], false, "{body}");
            assert_eq!((&shown["count"], &shown["amounts"]), (&Value::Null, &Value::Null));
        }
        assert_eq!(figure(&body, "shop.orders")["count"], 3, "{body}");
    })
    .await
    .unwrap();
}

// Người chỉ có quyền ở một nhánh: số theo đơn vị được hỏi trong phạm vi của họ; số của cả khách (permission không theo
// đơn vị) KHÔNG hiện, dù permission đó "giữ ở đâu cũng tính cả khách" ở chỗ khác; đơn vị anh em không hiện gì.
#[tokio::test]
async fn nguoi_mot_nhanh_khong_thay_so_cua_ca_khach() {
    TestDatabase::run(async |test| {
        let asked = Asked::default();
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (north, south) = (org(), org());
        let grants = [("shop.read", Scope::Subtree), ("shop.audit", Scope::Tenant)];
        let everything =
            Principal::new(Uuid::from_u128(3), ["shop.read".to_owned(), "shop.audit".to_owned()]);
        let app = TestApp::builder(test)
            .member("north", 1, north, &grants)
            .member("boss", 2, root_of(DEFAULT_TENANT), &grants)
            // API key gắn với một đơn vị, của người có quyền cả khách.
            .principal("key", everything.with_fence(north))
            .module(Shop(&[ORDERS, CASES], asked.clone()))
            .build()
            .await
            .unwrap();
        tree(&app, north, south).await;
        let at = |org: OrgId, scope: &str| format!("?org_id={}{scope}", org.as_uuid());

        for who in ["north", "key"] {
            assert_eq!(ids(&list(&app, who, "").await), ["shop.orders"], "{who}");
            assert_eq!(ids(&list(&app, who, &at(north, "")).await), ["shop.orders"], "{who}");
            asked.lock().unwrap().clear();
            for outside in [south, root_of(DEFAULT_TENANT)] {
                let body = list(&app, who, &at(outside, "")).await;
                assert!(ids(&body).is_empty(), "{who}: {body}");
            }
            assert!(asked.lock().unwrap().is_empty(), "{who}: không đọc số ngoài phạm vi");
        }

        assert_eq!(ids(&list(&app, "boss", "").await), ["shop.cases", "shop.orders"]);
        let root = at(root_of(DEFAULT_TENANT), "");
        assert_eq!(ids(&list(&app, "boss", &root).await), ["shop.cases", "shop.orders"]);
        // Chọn một chi nhánh: số của cả khách không phải số của chi nhánh đó.
        assert_eq!(ids(&list(&app, "boss", &at(south, "&scope=unit")).await), ["shop.orders"]);
        assert_eq!(asked.lock().unwrap().last().unwrap().1, UnitScope::Unit(south));
        // Đơn vị không có trong khách.
        assert!(ids(&list(&app, "boss", &at(org(), "")).await).is_empty());
    })
    .await
    .unwrap();
}

/// Gói chỉ bật module này.
struct Only(&'static str);

#[async_trait::async_trait]
impl Entitlements for Only {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().enable_module(self.0)))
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

#[tokio::test]
async fn module_goi_tat_khong_hien() {
    // Khách có tên: khách mặc định không chịu gói. Gói bật `shop` là mốc: cùng cách hỏi thì số có hiện.
    for (plan, expected) in [("shop", vec!["shop.cases", "shop.orders"]), ("other", vec![])] {
        TestDatabase::run(async |test| {
            let asked = Asked::default();
            let app = TestApp::builder(test)
                .tenant("acme")
                .user_in("acme", "boss", 1, &["shop.read", "shop.audit"])
                .provide::<dyn Entitlements>(Arc::new(Only(plan)))
                .module(Shop(&[ORDERS, CASES], asked.clone()))
                .build()
                .await
                .unwrap();
            let request = app.get("/api/v1/kernel/figures").token("boss");
            let body = request.header("autoxide-tenant", "acme").send().await.unwrap().json();
            assert_eq!(ids(&body), expected, "gói bật `{plan}`: {body}");
            assert_eq!(asked.lock().unwrap().len(), expected.len());
        })
        .await
        .unwrap();
    }
}
