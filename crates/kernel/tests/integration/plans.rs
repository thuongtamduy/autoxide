//! Bên cung cấp quyền dùng mặc định của kernel (gói là dữ liệu): giữ chỗ đồng thời không vượt hạn mức, gọi lại cùng
//! `reference` không giữ thêm, chỗ giữ quá hạn được job trả lại, đối soát theo bộ đếm thật của module, module ngoài gói
//! bị chặn còn module nền thì không, khách nền tảng và khách chưa có gói không bị giới hạn. Chạy trên cả SQLite và
//! Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::entitlement::{Limit, Period, UsageCounter};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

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
        .user(PLATFORM, 1, &["kernel.plans.manage", "kernel.plans.read", "kernel.tenants.read"])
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

/// Lượng đang dùng của `key` theo `GET …/plan`.
async fn used(app: &TestApp, key: &str) -> Value {
    let status = send(app, "GET", "/api/v1/kernel/tenants/acme/plan", None).await;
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

        // Chưa có gói: không giới hạn, không ghi sổ; khách nền tảng luôn không giới hạn.
        handle.reserve(acme, &PRODUCTS, 100, "shop.product:free").await.unwrap();
        handle.confirm(acme, &PRODUCTS, "shop.product:free").await.unwrap();
        assert!(handle.snapshot(acme).await.unwrap().unrestricted);

        let plan = json!({"code": "three", "name": "Three", "modules": ["kernel"],
                          "limits": {"shop.products": 3, "shop.calls": 5}});
        send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        send(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "three"}))).await;
        // Gán gói thì đối soát ngay theo bộ đếm thật (1 sản phẩm).
        assert_eq!(used(&app, "shop.products").await, 1);

        // Module ngoài gói bị chặn; module nền luôn bật; khách nền tảng không bị gói chặn.
        assert!(!handle.module_enabled(acme, "shop").await.unwrap());
        assert!(handle.module_enabled(acme, "kernel").await.unwrap());
        assert!(handle.module_enabled(DEFAULT_TENANT, "shop").await.unwrap());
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
        let plan = json!({"code": "five", "name": "Five", "is_default": true,
                          "limits": {"shop.products": 5}});
        send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        let status = send(&app, "GET", "/api/v1/kernel/tenants/acme/plan", None).await;
        assert_eq!(status["data"]["source"], "default", "{status}");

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
        // Module đã có 4 sản phẩm thật mà sổ chưa biết (khách vào gói mặc định khi đã có dữ liệu).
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

/// Gán gói và xoá chính gói đó cùng lúc (Postgres: hai transaction song song): không bao giờ để khách trỏ tới gói đã
/// xoá — một bên thắng, bên kia nhận `plan_in_use` hay `plan_not_found`, và khách vẫn đọc được quyền dùng.
#[tokio::test]
async fn gan_goi_va_xoa_goi_cung_luc_khong_de_khach_tro_vao_goi_da_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let acme = app.tenant("acme").await.unwrap().id();
        let handle = app.modules().entitlements();
        for round in 0..6 {
            let code = format!("race{round}");
            let body = json!({"code": code, "name": "Race", "limits": {"shop.products": 9}});
            send(&app, "POST", "/api/v1/kernel/plans", Some(body)).await;
            let assign = app
                .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/tenants/acme/plan")
                .token(PLATFORM)
                .json(json!({"plan": code}))
                .send();
            let delete = app
                .request(
                    autoxide_testkit::http::Method::DELETE,
                    &format!("/api/v1/kernel/plans/{code}"),
                )
                .token(PLATFORM)
                .send();
            let (assigned, deleted) = tokio::join!(assign, delete);
            let (assigned, deleted) = (assigned.unwrap(), deleted.unwrap());
            let (a, d) = (assigned.status_code().as_u16(), deleted.status_code().as_u16());
            assert!(
                (a == 200 && d == 409) || (a == 404 && d == 204),
                "gán {a} {}, xoá {d} {}",
                assigned.text(),
                deleted.text()
            );
            // Quyền dùng đọc được (không lỗi máy chủ) và khớp kết quả.
            let status = send(&app, "GET", "/api/v1/kernel/tenants/acme/plan", None).await;
            let expected = if a == 200 { "assigned" } else { "none" };
            assert_eq!(status["data"]["source"], expected, "{status}");
            handle.snapshot(acme).await.unwrap();
            if a == 200 {
                send(&app, "DELETE", "/api/v1/kernel/tenants/acme/plan", None).await;
                send(&app, "DELETE", &format!("/api/v1/kernel/plans/{code}"), None).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Số câu SQL của `GET /kernel/tenants?<query>`, cùng thân trả về. Trước khi đo, đổi tên gói: bộ nhớ đệm quyền dùng
/// của mọi khách bị xoá, nên lần đo đọc lại như máy chủ vừa khởi động (trường hợp xấu nhất).
async fn list_statements(app: &TestApp, query: &str) -> (usize, Value) {
    let rename = json!({"name": format!("Three {}", uuid::Uuid::now_v7())});
    send(app, "PATCH", "/api/v1/kernel/plans/three", Some(rename)).await;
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

/// `expand=subscription,usage` và lọc `near_limit=true` của danh sách khách đọc gói / sổ lượng dùng cho cả trang bằng
/// vài câu cố định: số câu SQL không tăng theo số khách (trước đây vài câu cho MỖI khách).
#[tokio::test]
async fn danh_sach_khach_khong_tang_cau_sql_theo_so_khach_co_goi() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let handle = app.modules().entitlements();
        for (code, max) in [("three", 3), ("nine", 9)] {
            let plan = json!({"code": code, "name": code, "limits": {"shop.products": max}});
            send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        }
        // Mỗi khách một gói / mức riêng / lượng dùng riêng: gán nhầm dòng của khách này cho khách khác thì lộ ra.
        let assign = async |slug: &str, plan: &str, overrides: Value, used: i64| {
            let path = format!("/api/v1/kernel/tenants/{slug}/plan");
            send(&app, "PUT", &path, Some(json!({"plan": plan, "limits": overrides}))).await;
            let tenant = app.tenant(slug).await.unwrap().id();
            handle.reserve(tenant, &PRODUCTS, used, &format!("shop.product:{slug}")).await.unwrap();
        };
        assign("acme", "three", json!({}), 3).await;
        let (near_one, body) = list_statements(&app, "order=asc&near_limit=true").await;
        assert_eq!(slugs(&body), ["acme"]);
        // b1: gói `three` nhưng mức riêng 30 (dùng 3: không gần); b2: gói `nine` (dùng 8: gần); b3 không có gói (không
        // gói mặc định: không giới hạn).
        assign("b1", "three", json!({"shop.products": 30}), 3).await;
        assign("b2", "nine", json!({}), 8).await;
        let (near_three, near) = list_statements(&app, "order=asc&near_limit=true").await;
        assert_eq!(slugs(&near), ["acme", "b2"]);
        assert_eq!(
            near_three, near_one,
            "near_limit: {near_one} câu với 1 khách, {near_three} với 3"
        );

        // Trang 2 khách (một có gói, một không) và trang 5 khách: cùng số câu.
        let (expand_two, body) =
            list_statements(&app, "order=desc&limit=2&expand=subscription,usage").await;
        assert_eq!(slugs(&body), ["b3", "b2"]);
        let (expand_five, body) =
            list_statements(&app, "order=asc&limit=5&expand=subscription,usage").await;
        assert_eq!(slugs(&body), ["default", "acme", "b1", "b2", "b3"]);
        assert_eq!(
            expand_five, expand_two,
            "expand: {expand_two} câu cho 2 khách, {expand_five} cho 5"
        );
        let expected = [
            ("acme", "three", "assigned", 3, 3),
            ("b1", "three", "assigned", 3, 30),
            ("b2", "nine", "assigned", 8, 9),
        ];
        for tenant in body["data"].as_array().unwrap() {
            let expanded = &tenant["expanded"];
            let Some((_, plan, source, used, max)) =
                expected.iter().find(|(slug, ..)| tenant["slug"] == *slug)
            else {
                assert_eq!(expanded["subscription"], Value::Null, "{tenant}");
                assert_eq!(expanded["usage"], Value::Null, "{tenant}");
                continue;
            };
            assert_eq!(expanded["subscription"]["plan"]["code"], *plan, "{tenant}");
            assert_eq!(expanded["subscription"]["source"], *source, "{tenant}");
            let products = expanded["usage"]
                .as_array()
                .unwrap()
                .iter()
                .find(|limit| limit["key"] == "shop.products")
                .unwrap()
                .clone();
            assert_eq!(
                (products["used"].clone(), products["max"].clone()),
                (json!(used), json!(max)),
                "{tenant}"
            );
        }
    })
    .await
    .unwrap();
}

/// Khách đã gộp vào khách khác (dòng khách thành bia mộ, trạng thái `merged`) không còn giữ gói như khách đã xoá: gói
/// của nó xoá được, và job bảo trì gỡ gán gói cùng sổ lượng dùng của nó (không còn bị lọc `near_limit`).
#[tokio::test]
async fn khach_da_gop_khong_con_giu_goi() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let handle = app.modules().entitlements();
        for (code, slug) in [("one", "acme"), ("two", "b1")] {
            let plan = json!({"code": code, "name": code, "limits": {"shop.products": 3}});
            send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
            let path = format!("/api/v1/kernel/tenants/{slug}/plan");
            send(&app, "PUT", &path, Some(json!({"plan": code}))).await;
            let tenant = app.tenant(slug).await.unwrap().id();
            handle.reserve(tenant, &PRODUCTS, 3, &format!("shop.product:{slug}")).await.unwrap();
        }
        let near =
            send(&app, "GET", "/api/v1/kernel/tenants?order=asc&near_limit=true", None).await;
        assert_eq!(slugs(&near), ["acme", "b1"]);
        // Còn khách dùng: không xoá được gói.
        let refused = app
            .request(autoxide_testkit::http::Method::DELETE, "/api/v1/kernel/plans/one")
            .token(PLATFORM)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.json()["code"], "plan_in_use");

        // b2 là sandbox của acme (chưa gán gói riêng: chịu gói của acme). acme, b1 được gộp vào khách khác (bước
        // chuyển của gộp khách ghi `merged`, để lại dòng gói).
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
        sql("UPDATE kernel_tenants SET status = 'merged' WHERE slug IN ('acme', 'b1')").await;
        // acme đã gộp nhưng sandbox của nó còn sống: giữ gói (sandbox vẫn bị giới hạn), gói `one` vẫn đang dùng.
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(3));
        let refused = app
            .request(autoxide_testkit::http::Method::DELETE, "/api/v1/kernel/plans/one")
            .token(PLATFORM)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.json()["code"], "plan_in_use");
        // Khách đã gộp không nhận gói mới.
        let assign = app
            .request(autoxide_testkit::http::Method::PUT, "/api/v1/kernel/tenants/b1/plan")
            .token(PLATFORM)
            .json(json!({"plan": "one"}))
            .send()
            .await
            .unwrap();
        assert_eq!(assign.json()["code"], "tenant_not_found");
        // Sandbox bị xoá: xoá gói của khách đã gộp được, dòng gán gói của nó đi theo.
        sql("UPDATE kernel_tenants SET status = 'deleted' WHERE slug = 'b2' AND sandbox_of = :origin").await;
        send(&app, "DELETE", "/api/v1/kernel/plans/one", None).await;
        // Job bảo trì gỡ gán gói và sổ của b1: không còn khách nào gần hạn mức, gói `two` xoá được.
        // Lượt đầu của worker chạy các job lịch (có `kernel.plan_upkeep`).
        let worker = app.modules().worker(2).unwrap();
        for _ in 0..5 {
            if worker.run_once().await.unwrap() == 0 {
                break;
            }
        }
        let near =
            send(&app, "GET", "/api/v1/kernel/tenants?order=asc&near_limit=true", None).await;
        assert!(slugs(&near).is_empty(), "{near}");
        let left: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT COUNT(*) FROM kernel_usage")
            .all()
            .await
            .unwrap();
        assert_eq!(left, [(0,)], "sổ lượng dùng của khách đã gộp đã gỡ");
        let assigned: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT COUNT(*) FROM kernel_tenant_plans")
            .all()
            .await
            .unwrap();
        assert_eq!(assigned, [(0,)], "job bảo trì gỡ gán gói của b1");
        send(&app, "DELETE", "/api/v1/kernel/plans/two", None).await;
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
        let plan = json!({"code": "calls", "name": "Calls", "limits": {"shop.calls": 20}});
        send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        send(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "calls"}))).await;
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

/// Gói của sandbox theo khách gốc: đổi gói khách gốc thì sandbox thấy NGAY (không giữ bản cũ trong cache tới hết hạn);
/// hai sandbox trỏ vòng vào nhau (dữ liệu hỏng) không làm treo — như khách chưa gán gói.
#[tokio::test]
async fn sandbox_theo_goi_goc_ngay_va_vong_sandbox_khong_treo() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "600")
            .module(Shop(Arc::new(AtomicI64::new(0))))
            .tenant("acme")
            .tenant("b1")
            .tenant("b2")
            .tenant("b3")
            .user(PLATFORM, 1, &["kernel.plans.manage", "kernel.plans.read", "kernel.tenants.read"])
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
        // Quan hệ dựng trước mọi gói: không bản quyền dùng nào trong cache có trước nó. Không có gói mặc định (đổi gói
        // mặc định đối soát mọi khách ở nền, đọc cả khách của test).
        sandbox_of(b2, acme.as_uuid()).await;
        sandbox_of(b1, b3).await;
        sandbox_of(b3, b1).await;
        for (code, limit) in [("one", 3), ("two", 5)] {
            let plan = json!({"code": code, "name": code, "limits": {"shop.products": limit}});
            send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        }
        send(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "one"}))).await;
        let b2 = TenantId::from_uuid(b2);
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(3));
        // Gói gốc đổi: sandbox (đang nằm trong cache) theo ngay, cả khi gốc bị gỡ gói.
        send(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "two"}))).await;
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), Some(5));
        send(&app, "DELETE", "/api/v1/kernel/tenants/acme/plan", None).await;
        assert_eq!(handle.snapshot(b2).await.unwrap().limit("shop.products"), None);

        // b1 ↔ b3 trỏ vòng (dữ liệu hỏng): đọc quyền dùng xong trong thời hạn, như khách chưa gán gói.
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

/// Khách đã xoá, đã gộp hay dựng dở bị bỏ (`abandoned`, chỉ còn chờ xoá hẳn) không nhận gói — kể cả khi bản đọc còn
/// trễ và vẫn thấy khách đang sống: lần gán kiểm lại trạng thái trong transaction ghi. Khách bỏ dở đang giữ gói thì gói
/// vẫn xoá được (dòng gán gói của nó được gỡ, như khách đã gộp).
#[tokio::test]
async fn khach_da_di_hay_bo_do_khong_nhan_goi_ke_ca_khi_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        let plan = json!({"code": "one", "name": "One", "limits": {"shop.products": 3}});
        send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        send(&app, "PUT", "/api/v1/kernel/tenants/acme/plan", Some(json!({"plan": "one"}))).await;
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
                    &format!("/api/v1/kernel/tenants/{slug}/plan"),
                )
                .token(PLATFORM)
                .json(json!({"plan": "one"}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code().as_u16(), code, "{slug}: {}", answer.text());
            assert_eq!(answer.json()["code"], expected, "{slug}");
        }
        let assigned: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM kernel_tenant_plans")
            .all()
            .await
            .unwrap();
        assert_eq!(assigned, [(1,)], "chỉ còn dòng gán gói của acme (gán trước khi bỏ dở)");
        // Gói của khách bỏ dở không còn "đang dùng": xoá được, dòng gán gói của nó đi theo.
        send(&app, "DELETE", "/api/v1/kernel/plans/one", None).await;
        let assigned: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM kernel_tenant_plans")
            .all()
            .await
            .unwrap();
        assert_eq!(assigned, [(0,)]);
    })
    .await
    .unwrap();
}

/// Gán gói chạy cùng lúc với xoá hẳn khách (Postgres: hai transaction song song thật): xoá hẳn luôn xong, lần gán hoặc
/// xong trước (dòng gói bị xoá theo) hoặc thấy khách đã xoá (404) — khách đã xoá không còn dòng gán gói. Bài này giữ
/// bất biến; khe deadlock cũ (xoá hẳn khoá dòng gói trước dòng khách) quá hẹp để nó bắt chắc chắn — thứ tự khoá được
/// giữ bằng comment ở `erasure.rs`.
#[tokio::test]
async fn gan_goi_cung_luc_xoa_han_khong_deadlock_khong_sot_dong_goi() {
    TestDatabase::run(async |test| {
        let app = app(test, Arc::new(AtomicI64::new(0))).await;
        for code in ["one", "two"] {
            let plan = json!({"code": code, "name": code, "limits": {"shop.products": 3}});
            send(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        }
        let slugs = ["acme", "b1", "b2", "b3"];
        for slug in slugs {
            let path = format!("/api/v1/kernel/tenants/{slug}/plan");
            send(&app, "PUT", &path, Some(json!({"plan": "one"}))).await;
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
            let assign = app
                .request(
                    autoxide_testkit::http::Method::PUT,
                    &format!("/api/v1/kernel/tenants/{slug}/plan"),
                )
                .token(PLATFORM)
                .json(json!({"plan": "two"}))
                .send();
            let erase = admin.erase(autoxide_kernel::event::Actor::system(), slug, "Closing");
            let (assigned, erased) = tokio::join!(assign, erase);
            erased.unwrap();
            let assigned = assigned.unwrap();
            let code = assigned.status_code().as_u16();
            assert!(matches!(code, 200 | 404 | 412), "{slug}: {code} {}", assigned.text());
        }
        let left: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM kernel_tenant_plans")
            .all()
            .await
            .unwrap();
        assert_eq!(left, [(0,)], "no plan row is left for an erased tenant");
    })
    .await
    .unwrap();
}
