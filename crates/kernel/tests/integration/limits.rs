//! Bên cung cấp hạn mức mặc định của kernel (mức là dữ liệu): giữ chỗ đồng thời không vượt hạn mức, gọi lại cùng
//! `reference` không giữ thêm, chỗ giữ quá hạn được job trả lại, đối soát theo bộ đếm thật của module, mức riêng của
//! khách thay mức mặc định theo từng khoá, khách nền tảng và khách không có mức không bị giới hạn. Chạy trên cả SQLite
//! và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::entitlement::{Limit, Period, UsageCounter};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const PRODUCTS: Limit = Limit::count("shop.products", "Products a tenant can list.");
const CALLS: Limit =
    Limit::metered("shop.calls", "Calls a tenant makes each month.", Period::Month);

/// Số sản phẩm thật của khách (bộ đếm thật của module cho đối soát).
struct Products(Arc<AtomicI64>);

#[async_trait::async_trait]
impl UsageCounter for Products {
    async fn count(&self, _: &TenantContext) -> Result<i64, Error> {
        Ok(self.0.load(Ordering::SeqCst))
    }
}

struct Shop(Arc<AtomicI64>);

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "").limits([PRODUCTS, CALLS])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.usage_counter(&PRODUCTS, Arc::new(Products(self.0.clone())))
    }
}

const PLATFORM: &str = "platform";

async fn app(test: &TestDatabase, real: Arc<AtomicI64>) -> TestApp {
    TestApp::builder(test)
        .module(Shop(real))
        .tenant("acme")
        .tenant("b1")
        .tenant("b2")
        .tenant("b3")
        .user(PLATFORM, 1, &["kernel.limits.manage", "kernel.limits.read", "kernel.tenants.read"])
        .build()
        .await
        .unwrap()
}

async fn send(app: &TestApp, method: &str, path: &str, body: Option<Value>) -> Value {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, path).token(PLATFORM);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().as_u16() < 300, "{path}: {}", answer.text());
    answer.json()
}

/// Đặt mức riêng của khách `slug`.
async fn set(app: &TestApp, slug: &str, limits: Value) -> Value {
    let path = format!("/api/v1/kernel/tenants/{slug}/limits");
    send(app, "PUT", &path, Some(json!({"limits": limits}))).await
}

/// Đặt mức mặc định.
async fn set_defaults(app: &TestApp, limits: Value) -> Value {
    send(app, "PUT", "/api/v1/kernel/limits", Some(json!({"limits": limits}))).await
}

/// Số dòng của một bảng (mọi khách, bản vừa commit).
async fn count(app: &TestApp, table: &str) -> i64 {
    let found: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
        .read_latest()
        .sql(&format!("SELECT COUNT(*) FROM {table}"))
        .all()
        .await
        .unwrap();
    found[0].0
}

/// Lượng đang dùng của `key` theo `GET …/limits`.
async fn used(app: &TestApp, key: &str) -> Value {
    let status = send(app, "GET", "/api/v1/kernel/tenants/acme/limits", None).await;
    status["data"]["limits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|limit| limit["key"] == key)
        .unwrap()["used"]
        .clone()
}

#[tokio::test]
async fn giu_cho_dong_thoi_khong_vuot_han_muc() {
    TestDatabase::run(async |test| {
        let real = Arc::new(AtomicI64::new(1));
        let app = app(test, real.clone()).await;
        let acme = app.tenant("acme").await.unwrap().id();
        let handle = app.modules().entitlements();
        assert!(handle.is_enforced() && handle.uses_default());

        // Chưa có mức nào: không giới hạn, không ghi sổ; khách nền tảng luôn không giới hạn.
        handle.reserve(acme, &PRODUCTS, 100, "shop.product:free").await.unwrap();
        handle.confirm(acme, &PRODUCTS, "shop.product:free").await.unwrap();
        assert!(handle.snapshot(acme).await.unwrap().is_unrestricted());

        // Đặt mức thì đối soát ngay theo bộ đếm thật (1 sản phẩm).
        set(&app, "acme", json!({"shop.products": 3, "shop.calls": 5})).await;
        assert_eq!(used(&app, "shop.products").await, 1);
        // Khách nền tảng không bao giờ bị giới hạn.
        handle.reserve(DEFAULT_TENANT, &PRODUCTS, 1_000, "shop.product:platform").await.unwrap();

        // 10 lần giữ cùng lúc, còn 2 chỗ: đúng 2 lần được.
        let mut tasks = Vec::new();
        for n in 0..10 {
            let handle = handle.clone();
            tasks.push(tokio::spawn(async move {
                handle.reserve(acme, &PRODUCTS, 1, &format!("shop.product:{n}")).await
            }));
        }
        let mut granted = Vec::new();
        for (n, task) in tasks.into_iter().enumerate() {
            match task.await.unwrap() {
                Ok(()) => granted.push(n),
                Err(error) => assert_eq!(error.code(), "limit_exceeded", "{error}"),
            }
        }
        assert_eq!(granted.len(), 2, "{granted:?}");
        assert_eq!(used(&app, "shop.products").await, 3);

        // Gọi lại cùng `reference` không giữ thêm; khác lượng thì báo dùng lại reference.
        let first = format!("shop.product:{}", granted[0]);
        handle.reserve(acme, &PRODUCTS, 1, &first).await.unwrap();
        let reused = handle.reserve(acme, &PRODUCTS, 2, &first).await.unwrap_err();
        assert_eq!(reused.code(), "reference_reused");
        handle.confirm(acme, &PRODUCTS, &first).await.unwrap();
        handle.confirm(acme, &PRODUCTS, &first).await.unwrap();
        let missing = handle.confirm(acme, &PRODUCTS, "shop.product:never").await.unwrap_err();
        assert_eq!(missing.code(), "limit_hold_missing");

        // Trả lại một chỗ: giữ được chỗ mới; trả hai lần không trả thừa.
        handle.release(acme, &PRODUCTS, &first).await.unwrap();
        handle.release(acme, &PRODUCTS, &first).await.unwrap();
        assert_eq!(used(&app, "shop.products").await, 2);
        handle.reserve(acme, &PRODUCTS, 1, "shop.product:again").await.unwrap();
        assert_eq!(used(&app, "shop.products").await, 3);

        // Ghi lượng dùng theo kỳ: trùng `reference` bỏ qua; vượt mức của tháng → 429.
        handle.record_usage(acme, &CALLS, 3, "node:1").await.unwrap();
        handle.record_usage(acme, &CALLS, 3, "node:1").await.unwrap();
        assert_eq!(used(&app, "shop.calls").await, 3);
        // Lô 3 khi còn 2: tính đúng 2 phần còn vừa, chỉ phần vượt bị từ chối.
        let exhausted = handle.record_usage(acme, &CALLS, 3, "node:2").await.unwrap_err();
        assert_eq!(exhausted.code(), "quota_exhausted");
        assert!(exhausted.retry_after().is_some());
        assert_eq!(used(&app, "shop.calls").await, 5);
        // Đã hết: lô sau không tính gì.
        let exhausted = handle.record_usage(acme, &CALLS, 1, "node:3").await.unwrap_err();
        assert_eq!(exhausted.code(), "quota_exhausted");
        assert_eq!(used(&app, "shop.calls").await, 5);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_tra_cho_giu_qua_han_va_doi_soat() {
    TestDatabase::run(async |test| {
        let real = Arc::new(AtomicI64::new(0));
        let app = app(test, real.clone()).await;
        let acme: TenantId = app.tenant("acme").await.unwrap().id();
        let handle = app.modules().entitlements();
        set_defaults(&app, json!({"shop.products": 5})).await;
        let status = send(&app, "GET", "/api/v1/kernel/tenants/acme/limits", None).await;
        assert_eq!((&status["data"]["own"], &status["data"]["version"]), (&json!({}), &Value::Null));

        // Một chỗ giữ bị bỏ quên (tiến trình chết giữa giữ và ghi), quá hạn.
        handle.reserve(acme, &PRODUCTS, 2, "shop.product:lost").await.unwrap();
        assert_eq!(used(&app, "shop.products").await, 2);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_usage_holds SET expires_at = :at WHERE reference = 'shop.product:lost'")
            .bind("at", autoxide_kernel::time::Timestamp::from_utc(2020, 1, 1, 0, 0, 0).unwrap())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // Module đã có 4 sản phẩm thật mà sổ chưa biết (mức mặc định được đặt khi khách đã có dữ liệu).
        real.store(4, Ordering::SeqCst);

        let worker = app.modules().worker(2).unwrap();
        for _ in 0..5 {
            if worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
        // Chỗ giữ quá hạn được trả, sổ khớp số thật.
        assert_eq!(used(&app, "shop.products").await, 4);
        handle.reserve(acme, &PRODUCTS, 1, "shop.product:fifth").await.unwrap();
        let full = handle.reserve(acme, &PRODUCTS, 1, "shop.product:sixth").await.unwrap_err();
        assert_eq!(full.code(), "limit_exceeded", "{full}");
    })
    .await
    .unwrap();
}

/// Mức riêng thay mức mặc định theo từng khoá (`null`: gỡ giới hạn), mỗi lần đặt thay cả bộ; `If-Match` cũ bị từ chối;
/// khoá lạ và mức âm báo một lần; khách nền tảng không nhận mức riêng; mọi lần đổi có event ở khách nền tảng.
#[tokio::test]
async fn muc_rieng_thay_muc_mac_dinh_va_chan_ban_cu() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let acme = app.tenant("acme").await.unwrap().id();
        let b1 = app.tenant("b1").await.unwrap().id();
        let handle = app.modules().entitlements();
        let limits = async |tenant| {
            let found = handle.snapshot(tenant).await.unwrap();
            (found.limit("shop.products"), found.limit("shop.calls"))
        };
        let defaults = set_defaults(&app, json!({"shop.products": 5, "shop.calls": 7})).await;
        assert_eq!(limits(acme).await, (Some(5), Some(7)));

        let own = set(&app, "acme", json!({"shop.products": null})).await;
        assert_eq!(own["data"]["own"], json!({"shop.products": null}), "{own}");
        assert_eq!(limits(acme).await, (None, Some(7)));
        assert_eq!(limits(b1).await, (Some(5), Some(7)), "only that tenant");
        set(&app, "acme", json!({"shop.calls": 0})).await;
        assert_eq!(limits(acme).await, (Some(5), Some(0)), "the whole map is replaced");

        // `If-Match` với bản cũ (hay khi chưa có mức): 412, không đổi gì.
        let put = async |path: &str, version: &Value, body: Value| {
            app.request(autoxide_testkit::http::Method::PUT, path)
                .token(PLATFORM)
                .header("If-Match", version.as_str().unwrap())
                .json(json!({"limits": body}))
                .send()
                .await
                .unwrap()
        };
        let old = &own["data"]["version"];
        let (one, all) = ("/api/v1/kernel/tenants/acme/limits", "/api/v1/kernel/limits");
        for path in [one, "/api/v1/kernel/tenants/b1/limits", all] {
            let refused = put(path, old, json!({"shop.calls": 1})).await;
            assert_eq!(refused.status_code().as_u16(), 412, "{path}: {}", refused.text());
        }
        assert_eq!(limits(acme).await, (Some(5), Some(0)));
        let kept = put(all, &defaults["data"]["version"], json!({"shop.products": 6})).await;
        assert_eq!(kept.status_code().as_u16(), 200, "{}", kept.text());
        assert_eq!(limits(acme).await, (Some(6), Some(0)));

        // `{}` gỡ hết mức riêng: dòng mất, chỉ còn mức mặc định.
        let cleared = set(&app, "acme", json!({})).await;
        assert_eq!(cleared["data"]["version"], Value::Null, "{cleared}");
        assert_eq!(limits(acme).await, (Some(6), None));
        assert_eq!(count(&app, "kernel_tenant_limits").await, 1);

        let refuse = async |path: &str, body: Value| {
            let request = app.request(autoxide_testkit::http::Method::PUT, path).token(PLATFORM);
            let answer = request.json(json!({"limits": body})).send().await.unwrap();
            (answer.status_code().as_u16(), answer.json())
        };
        let (status, body) = refuse(all, json!({"shop.nothing": 1, "shop.calls": -1})).await;
        assert_eq!((status, body["errors"].as_array().unwrap().len()), (422, 2), "{body}");
        let (status, body) =
            refuse("/api/v1/kernel/tenants/default/limits", json!({"shop.calls": 1})).await;
        assert_eq!((status, &body["code"]), (409, &json!("limits_platform_tenant")));

        let events: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT payload FROM kernel_events WHERE name = 'kernel.limits_changed' ORDER BY id")
            .all()
            .await
            .unwrap();
        let events: Vec<Value> =
            events.iter().map(|(text,)| serde_json::from_str(text).unwrap()).collect();
        let changed: Vec<bool> = events.iter().map(|event| event["tenant_id"].is_null()).collect();
        assert_eq!(changed, [true, false, false, true, false], "{events:?}");
        assert_eq!(events[4]["before"], json!({"shop.calls": 0}));
        assert_eq!(events[4]["after"], json!({}));
    })
    .await
    .unwrap();
}

/// AI agent đặt hạn mức (kể cả `{}`: gỡ hết) thì chờ người duyệt, và phải nêu bản đã đọc; chưa duyệt thì không đổi gì.
/// Tool MCP từ chối agent thẳng.
#[tokio::test]
async fn agent_dat_muc_phai_cho_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let permissions = ["kernel.limits.manage".to_owned(), "kernel.limits.read".to_owned()];
        let agent = Principal::new(Uuid::from_u128(2), permissions)
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .module(Shop(Arc::default()))
            .tenant("acme")
            .user(PLATFORM, 1, &["kernel.limits.manage", "kernel.limits.read"])
            .principal("agent", agent)
            .build()
            .await
            .unwrap();
        let defaults = set_defaults(&app, json!({"shop.products": 5})).await;
        let own = set(&app, "acme", json!({"shop.products": 3})).await;
        for (path, answer) in
            [("/api/v1/kernel/limits", &defaults), ("/api/v1/kernel/tenants/acme/limits", &own)]
        {
            let put = async |version: Option<&str>| {
                let method = autoxide_testkit::http::Method::PUT;
                let mut request = app.request(method, path).token("agent");
                request = request.header("Idempotency-Key", &Uuid::now_v7().to_string());
                if let Some(version) = version {
                    request = request.header("If-Match", version);
                }
                request.json(json!({"limits": {}})).send().await.unwrap()
            };
            let blind = put(None).await;
            assert_eq!(blind.json()["code"], "kernel.approval_version_required", "{path}");
            let waiting = put(answer["data"]["version"].as_str()).await;
            assert_eq!(waiting.status_code().as_u16(), 202, "{path}: {}", waiting.text());
        }
        let mcp = app.mcp("agent").await.unwrap();
        for (name, input) in [
            ("kernel.set_default_limits", json!({"limits": {}})),
            ("kernel.set_tenant_limits", json!({"tenant": "acme", "limits": {}})),
        ] {
            let refused = format!("{:?}", mcp.call_tool(autoxide_testkit::tool(name, input)).await);
            assert!(refused.contains("approval"), "{name}: {refused}");
        }
        let now = send(&app, "GET", "/api/v1/kernel/tenants/acme/limits", None).await;
        assert_eq!(now["data"]["own"], json!({"shop.products": 3}), "{now}");
        let now = send(&app, "GET", "/api/v1/kernel/limits", None).await;
        assert_eq!(now["data"]["limits"], json!({"shop.products": 5}), "{now}");
    })
    .await
    .unwrap();
}

/// Nhiều người đặt mức cho cùng một khách cùng lúc với cùng `If-Match` (Postgres: transaction song song): đúng một
/// người được, người khác nhận 412; khách luôn có tối đa một dòng.
#[tokio::test]
async fn dat_muc_cung_luc_chi_mot_ben_thang() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        // Chưa có dòng: mọi lần đặt không kèm phiên bản đều xong, không lỗi trùng khoá.
        let path = "/api/v1/kernel/tenants/acme/limits";
        let put = |level: i64, version: Option<String>| {
            let mut request =
                app.request(autoxide_testkit::http::Method::PUT, path).token(PLATFORM);
            if let Some(version) = version {
                request = request.header("If-Match", &version);
            }
            request.json(json!({"limits": {"shop.products": level}})).send()
        };
        let first = futures_util::future::join_all((1..=6).map(|level| put(level, None))).await;
        for answer in first {
            let answer = answer.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        }
        assert_eq!(count(&app, "kernel_tenant_limits").await, 1);
        let version = send(&app, "GET", path, None).await["data"]["version"].clone();
        let version = version.as_str().unwrap().to_owned();
        let second = futures_util::future::join_all(
            (11..=16).map(|level| put(level, Some(version.clone()))),
        )
        .await;
        let mut statuses: Vec<u16> =
            second.into_iter().map(|answer| answer.unwrap().status_code().as_u16()).collect();
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 412, 412, 412, 412, 412]);
    })
    .await
    .unwrap();
}

/// Số câu SQL của `GET /kernel/tenants?<query>`, cùng thân trả về. Trước khi đo, đổi mức riêng của `acme` ở một hạn mức
/// không ai xem: bộ nhớ đệm mức của mọi khách bị xoá, nên mức của các khách khác được đọc lại lúc đo. Không đổi mức mặc
/// định: việc đó đối soát mọi khách ở nền, xong sớm hay muộn thì số câu đo được khác nhau.
async fn list_statements(app: &TestApp, query: &str) -> (usize, Value) {
    static LEVEL: AtomicI64 = AtomicI64::new(1_000_000);
    let own = json!({"shop.products": 3, "shop.calls": LEVEL.fetch_add(1, Ordering::SeqCst)});
    set(app, "acme", own).await;
    let path = format!("/api/v1/kernel/tenants?{query}");
    let (body, statements) = app.statements(send(app, "GET", &path, None)).await;
    (statements.len(), body)
}

/// Slug của các khách trong một trang danh sách khách.
fn slugs(body: &Value) -> Vec<String> {
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["slug"].as_str().unwrap().to_owned())
        .collect()
}

/// `expand=usage` và lọc `near_limit=true` của danh sách khách đọc mức / sổ lượng dùng cho cả trang bằng
/// vài câu cố định: số câu SQL không tăng theo số khách (trước đây vài câu cho MỖI khách).
#[tokio::test]
async fn danh_sach_khach_khong_tang_cau_sql_theo_so_khach_co_muc() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let handle = app.modules().entitlements();
        // Mỗi khách một mức / lượng dùng riêng: gán nhầm dòng của khách này cho khách khác thì lộ ra.
        let assign = async |slug: &str, max: i64, used: i64| {
            set(&app, slug, json!({"shop.products": max})).await;
            let tenant = app.tenant(slug).await.unwrap().id();
            handle.reserve(tenant, &PRODUCTS, used, &format!("shop.product:{slug}")).await.unwrap();
        };
        assign("acme", 3, 3).await;
        let (near_one, body) = list_statements(&app, "order=asc&near_limit=true").await;
        assert_eq!(slugs(&body), ["acme"]);
        // b1: dùng 3 trên 30 (không gần); b2: dùng 8 trên 9 (gần); b3 không có mức nào.
        assign("b1", 30, 3).await;
        assign("b2", 9, 8).await;
        let (near_three, near) = list_statements(&app, "order=asc&near_limit=true").await;
        assert_eq!(slugs(&near), ["acme", "b2"]);
        assert_eq!(
            near_three, near_one,
            "near_limit: {near_one} câu với 1 khách, {near_three} với 3"
        );

        // Trang 2 khách (một có mức riêng, một không) và trang 5 khách: cùng số câu.
        let (expand_two, body) = list_statements(&app, "order=desc&limit=2&expand=usage").await;
        assert_eq!(slugs(&body), ["b3", "b2"]);
        let (expand_five, body) = list_statements(&app, "order=asc&limit=5&expand=usage").await;
        assert_eq!(slugs(&body), ["default", "acme", "b1", "b2", "b3"]);
        assert_eq!(
            expand_five, expand_two,
            "expand: {expand_two} câu cho 2 khách, {expand_five} cho 5"
        );
        let expected = [
            ("acme", json!(3), 3),
            ("b1", json!(30), 3),
            ("b2", json!(9), 8),
        ];
        for tenant in body["data"].as_array().unwrap() {
            let usage = &tenant["expanded"]["usage"];
            let Some((_, max, used)) = expected.iter().find(|(slug, ..)| tenant["slug"] == *slug)
            else {
                // Khách nền tảng (không bao giờ bị giới hạn) và khách không có mức nào.
                assert_eq!(*usage, Value::Null, "{tenant}");
                continue;
            };
            let limits = usage.as_array().unwrap();
            let products = limits.iter().find(|limit| limit["key"] == "shop.products").unwrap();
            assert_eq!((&products["used"], &products["max"]), (&json!(used), max), "{tenant}");
        }
    })
    .await
    .unwrap();
}

/// Khách không còn phục vụ (đã gộp vào khách khác, hay bỏ lại chờ xoá: `merged`, `abandoned`): job bảo trì gỡ mức riêng cùng sổ lượng
/// dùng của nó (không còn bị lọc `near_limit`), nhưng giữ mức chừng nào một sandbox còn sống theo nó; không nhận mức mới.
#[tokio::test]
async fn khach_khong_con_phuc_vu_khong_giu_muc() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let handle = app.modules().entitlements();
        for slug in ["acme", "b1"] {
            set(&app, slug, json!({"shop.products": 3})).await;
            let tenant = app.tenant(slug).await.unwrap().id();
            handle.reserve(tenant, &PRODUCTS, 3, &format!("shop.product:{slug}")).await.unwrap();
        }
        let near = "/api/v1/kernel/tenants?order=asc&near_limit=true";
        assert_eq!(slugs(&send(&app, "GET", near, None).await), ["acme", "b1"]);

        // b2 là sandbox của acme (chưa có mức riêng: theo mức của acme). b1 đã gộp; acme bị bỏ lại chờ xoá (sandbox của
        // khách đã gộp thì job khác tự xoá, nên không dùng `merged` cho acme).
        let acme = app.tenant("acme").await.unwrap().id();
        let b2 = app.tenant("b2").await.unwrap().id();
        let sql = async |statement: &str| {
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            let mut query = write.sql(statement);
            if statement.contains(":origin") {
                query = query.bind("origin", acme.as_uuid());
            }
            query.execute().await.unwrap();
            write.commit().await.unwrap();
        };
        sql("UPDATE kernel_tenants SET kind = 'sandbox', sandbox_of = :origin WHERE slug = 'b2'").await;
        sql("UPDATE kernel_tenants SET status = 'merged' WHERE slug = 'b1'").await;
        sql("UPDATE kernel_tenants SET status = 'abandoned' WHERE slug = 'acme'").await;
        let refused = app
            .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/tenants/b1/limits")
            .token(PLATFORM)
            .json(json!({"limits": {"shop.products": 1}}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.json()["code"], "tenant_not_found");
        // Lượt đầu của worker chạy các job lịch (có `kernel.usage_upkeep`); lượt sau một ngày cũng vậy.
        let upkeep = async || {
            app.clock().advance(autoxide_kernel::time::Duration::from_hours(24));
            for _ in 0..5 {
                app.run_jobs().await.unwrap();
            }
        };
        upkeep().await;
        assert_eq!(count(&app, "kernel_tenant_limits").await, 1, "acme's row stays for its sandbox");
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(3));
        sql("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'b2' AND sandbox_of = :origin").await;
        upkeep().await;
        assert_eq!(count(&app, "kernel_tenant_limits").await, 0);
        assert_eq!(count(&app, "kernel_usage").await, 0, "sổ lượng dùng của khách đã đi đã gỡ");
        assert!(slugs(&send(&app, "GET", near, None).await).is_empty());
    })
    .await
    .unwrap();
}

/// Nhiều lô lượng dùng theo kỳ ghi cùng lúc (Postgres: transaction song song) khi tổng vượt mức: lượng dùng dừng đúng ở
/// mức, phần còn vừa của lô cuối được tính, tổng `quantity` của các bản ghi khớp lượng dùng.
#[tokio::test]
async fn ghi_luong_dung_dong_thoi_dung_dung_o_muc() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let acme = app.tenant("acme").await.unwrap().id();
        let handle = app.modules().entitlements();
        set(&app, "acme", json!({"shop.calls": 20})).await;
        let mut tasks = Vec::new();
        for n in 0..10 {
            let handle = handle.clone();
            tasks.push(tokio::spawn(async move {
                handle.record_usage(acme, &CALLS, 3, &format!("node:{n}")).await
            }));
        }
        let mut granted = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(()) => granted += 1,
                Err(error) => assert_eq!(error.code(), "quota_exhausted", "{error}"),
            }
        }
        assert_eq!(granted, 6, "6 lô trọn (18), lô thứ bảy tính 2 phần còn vừa");
        assert_eq!(used(&app, "shop.calls").await, 20);
        let recorded: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT CAST(SUM(quantity) AS BIGINT) FROM kernel_usage_records")
            .all()
            .await
            .unwrap();
        assert_eq!(recorded, [(20,)]);
    })
    .await
    .unwrap();
}

/// Mức của sandbox theo khách gốc: đổi mức khách gốc thì sandbox thấy NGAY (không giữ bản cũ trong cache tới hết hạn);
/// hai sandbox trỏ vòng vào nhau (dữ liệu hỏng) không làm treo — như khách không có mức.
#[tokio::test]
async fn sandbox_theo_muc_goc_ngay_va_vong_sandbox_khong_treo() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "600")
            .module(Shop(Arc::new(AtomicI64::new(0))))
            .tenant("acme")
            .tenant("b1")
            .tenant("b2")
            .tenant("b3")
            .user(PLATFORM, 1, &["kernel.limits.manage", "kernel.limits.read", "kernel.tenants.read"])
            .build()
            .await
            .unwrap();
        let handle = app.modules().entitlements();
        let acme = app.tenant("acme").await.unwrap().id();
        let id = async |slug: &str| app.tenant(slug).await.unwrap().id().as_uuid();
        let (b1, b2, b3) = (id("b1").await, id("b2").await, id("b3").await);
        let sandbox_of = async |sandbox: uuid::Uuid, origin: uuid::Uuid| {
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            write
                .sql("UPDATE kernel_tenants SET kind = 'sandbox', sandbox_of = :origin WHERE id = :id")
                .bind("origin", origin)
                .bind("id", sandbox)
                .execute()
                .await
                .unwrap();
            write.commit().await.unwrap();
        };
        // Quan hệ dựng trước mọi mức: không bản nào trong cache có trước nó. Không đặt mức mặc định (đổi nó đối soát mọi
        // khách ở nền, đọc cả khách của test).
        sandbox_of(b2, acme.as_uuid()).await;
        sandbox_of(b1, b3).await;
        sandbox_of(b3, b1).await;
        set(&app, "acme", json!({"shop.products": 3})).await;
        let b2 = TenantId::from_uuid(b2);
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(3));
        // Mức gốc đổi: sandbox (đang nằm trong cache) theo ngay, cả khi gốc bị gỡ mức; sandbox có mức riêng thì theo mức đó.
        set(&app, "acme", json!({"shop.products": 5})).await;
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(5));
        set(&app, "b2", json!({"shop.products": 9})).await;
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(9));
        set(&app, "b2", json!({})).await;
        set(&app, "acme", json!({})).await;
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), None);

        // b1 ↔ b3 trỏ vòng (dữ liệu hỏng): đọc mức xong trong thời hạn, như khách không có mức.
        let snapshot = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            handle.snapshot(TenantId::from_uuid(b1)),
        )
        .await
        .expect("a sandbox loop must not hang")
        .unwrap();
        assert_eq!(snapshot.limit("shop.products"), None);
    })
    .await
    .unwrap();
}

/// Khách đã xoá, đã gộp hay dựng dở bị bỏ (`abandoned`, chỉ còn chờ xoá hẳn) không nhận mức — kể cả khi bản đọc còn trễ
/// và vẫn thấy khách đang sống: lần đặt kiểm lại trạng thái trong transaction ghi.
#[tokio::test]
async fn khach_da_di_hay_bo_do_khong_nhan_muc_ke_ca_khi_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        set(&app, "acme", json!({"shop.products": 3})).await;
        // Bản đọc dừng ở đây: mọi khách còn `active` với `read()`.
        test.freeze_reads(app.database()).await.unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for (slug, status) in
            [("acme", "abandoned"), ("b1", "abandoned"), ("b2", "deleted"), ("b3", "merged")]
        {
            write
                .sql("UPDATE kernel_tenants SET status = :status WHERE slug = :slug")
                .bind("status", status.to_owned())
                .bind("slug", slug.to_owned())
                .execute()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();

        for (slug, code, expected) in [
            ("b1", 409, "tenant_status_final"),
            ("b2", 404, "tenant_not_found"),
            ("b3", 404, "tenant_not_found"),
        ] {
            let answer = app
                .request(
                    autoxide_testkit::http::Method::PUT,
                    &format!("/api/v1/kernel/tenants/{slug}/limits"),
                )
                .token(PLATFORM)
                .json(json!({"limits": {"shop.products": 4}}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code().as_u16(), code, "{slug}: {}", answer.text());
            assert_eq!(answer.json()["code"], expected, "{slug}");
        }
        assert_eq!(
            count(&app, "kernel_tenant_limits").await,
            1,
            "chỉ còn dòng của acme (đặt trước khi bỏ dở)"
        );
    })
    .await
    .unwrap();
}

/// Đặt mức chạy cùng lúc với xoá hẳn khách (Postgres: hai transaction song song thật): xoá hẳn luôn xong, lần đặt hoặc
/// xong trước (dòng mức bị xoá theo) hoặc thấy khách đã xoá (404) — khách đã xoá không còn dòng mức. Thứ tự khoá được giữ
/// bằng comment ở `erasure.rs`.
#[tokio::test]
async fn dat_muc_cung_luc_xoa_han_khong_deadlock_khong_sot_dong() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let slugs = ["acme", "b1", "b2", "b3"];
        for slug in slugs {
            set(&app, slug, json!({"shop.products": 3})).await;
        }
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_tenants SET status = 'suspended' WHERE slug <> 'platform'")
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let admin = app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        for slug in slugs {
            let change = app
                .request(
                    autoxide_testkit::http::Method::PUT,
                    &format!("/api/v1/kernel/tenants/{slug}/limits"),
                )
                .token(PLATFORM)
                .json(json!({"limits": {"shop.products": 4}}))
                .send();
            let erase = admin.erase(autoxide_kernel::event::Actor::system(), slug, "Closing");
            let (changed, erased) = tokio::join!(change, erase);
            erased.unwrap();
            let changed = changed.unwrap();
            let code = changed.status_code().as_u16();
            assert!(matches!(code, 200 | 404 | 412), "{slug}: {code} {}", changed.text());
        }
        assert_eq!(
            count(&app, "kernel_tenant_limits").await,
            0,
            "no row is left for an erased tenant"
        );
    })
    .await
    .unwrap();
}
