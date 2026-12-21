//! Gộp khách không đưa khách nhận vượt trần `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` hay hạn mức gói `webhooks.endpoints`: kế
//! hoạch nêu lý do (mã của module, số endpoint phải xoá, cả bản tiếng Việt), bắt đầu bị từ chối; endpoint tạo thêm sau
//! khi lập kế hoạch thì bước đóng băng dừng lượt trước khi chép, hai khách phục vụ lại, không endpoint nào bị chép hay
//! mất; xoá đủ thì gộp được, khách nhận có đủ endpoint của cả hai. Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::tenancy::{OrgTree, root_of};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::{Value, json};
use uuid::Uuid;

/// Khách nhận (database chính) và khách bị gộp (database riêng: nguồn và đích của lượt gộp phải là hai database).
const TARGET: &str = "alpha";
const SOURCE: &str = "beta";

/// Nhân viên nền tảng quản lý gói (gói thật của kernel).
const PLATFORM: &str = "platform";

/// Gói giả: mọi khách được giữ tối đa `.0` endpoint (`webhooks.endpoints`); giữ chỗ luôn được.
struct Plan(i64);

#[autoxide_kernel::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("webhooks.endpoints", Some(self.0))))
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

/// App có trần máy chủ `cap`; `plan`: hạn mức gói của mọi khách (không có: không gói).
async fn app_with(test: &TestDatabase, cap: &str, plan: Option<i64>) -> TestApp {
    let admin = |id| Principal::new(Uuid::from_u128(id), ["webhooks.manage".to_owned()]);
    let mut builder = TestApp::builder(test);
    if let Some(max) = plan {
        let provided: Arc<dyn Entitlements> = Arc::new(Plan(max));
        builder = builder.provide::<dyn Entitlements>(provided);
    }
    let app = builder
        .setting("AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS", cap)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
        .user(PLATFORM, 9, &["kernel.plans.manage", "kernel.plans.read"])
        .principal_in(TARGET, "admin-alpha", admin(1))
        .principal_in(SOURCE, "admin-beta", admin(2))
        .tenant(TARGET)
        .tenant_dedicated(SOURCE)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    app.skip_relocation_wait().unwrap();
    for slug in [TARGET, SOURCE] {
        let tenant = app.tenant(slug).await.unwrap();
        let write = all_tenants(tenant.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, tenant.id()).await;
        write.commit().await.unwrap();
    }
    app
}

/// Giao hết event, chạy hết job đến hạn: bước đóng băng chờ hàng đợi của khách rỗng.
async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(2).unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        let ran = worker.run_once().await.unwrap();
        if delivered == 0 && ran == 0 {
            return;
        }
    }
}

async fn call(
    app: &TestApp,
    tenant: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let answer = app
        .request(Method::from_name(method).unwrap(), &format!("/api/v1/webhooks{path}"))
        .token(&format!("admin-{tenant}"))
        .header("autoxide-tenant", tenant)
        .json(body)
        .send()
        .await
        .unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), json)
}

/// Tạo một endpoint ở `tenant`; trả ID.
///
/// Endpoint chỉ nhận `webhooks.test_sent` (bài này không gửi thử bao giờ) nên không có lần giao nào. Nhận `*` thì mọi
/// event (tạo / xoá endpoint, cả `kernel.relocation_failed` của lượt trước) thành một lần giao tới `example.com` thật,
/// thường hỏng (không có mạng, hay bên nhận không trả 2xx): job được hẹn thử lại sau 1–2 giây theo giờ thật. Test
/// không có worker chạy nền, nên máy chậm tới mức job đó tới hạn trong bước đóng băng thì hàng đợi của khách không bao
/// giờ rỗng và lượt dừng vì `tenancy.relocation_drain_timeout`.
async fn create(app: &TestApp, tenant: &str, n: usize) -> String {
    let body = json!({
        "url": format!("https://example.com/{tenant}-{n}"),
        "events": ["webhooks.test_sent"],
    });
    let (status, created) = call(app, tenant, "POST", "", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn delete(app: &TestApp, tenant: &str, id: &str) {
    let (status, body) = call(app, tenant, "DELETE", &format!("/{id}"), Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// URL các endpoint của `tenant`.
async fn urls(app: &TestApp, tenant: &str) -> Vec<String> {
    let (status, list) = call(app, tenant, "GET", "?limit=100", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let mut urls: Vec<String> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|endpoint| endpoint["url"].as_str().unwrap().to_owned())
        .collect();
    urls.sort();
    urls
}

#[tokio::test]
async fn gop_vuot_tran_endpoint_bi_chan_truoc_khi_chep() {
    TestDatabase::run(async |test| {
        let app = app_with(test, "3", None).await;
        let target = app.tenant(TARGET).await.unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root_of(target.id()).as_uuid()));
        let service = app.api::<TenantRelocations>().unwrap();
        create(&app, TARGET, 1).await;
        create(&app, TARGET, 2).await;
        let first_beta = create(&app, SOURCE, 1).await;
        create(&app, SOURCE, 2).await;

        // 2 + 2 > 3: kế hoạch nêu lý do bằng mã của module, nói phải xoá bớt 1; bắt đầu bị từ chối.
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(false), "{plan}");
        let reason = &plan["blocking"][0];
        assert_eq!(reason["code"], "webhooks.merge_endpoint_cap", "{plan}");
        assert!(reason["message"].as_str().unwrap().contains("Delete 1 endpoints"), "{plan}");
        let plan = serde_json::to_value(service.plan(&merge, Language::Vi).await.unwrap()).unwrap();
        assert!(plan["blocking"][0]["message"].as_str().unwrap().contains("xoá bớt 1"), "{plan}");
        let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.merge_endpoint_cap");

        // Xoá một ở khách bị gộp: kế hoạch sẵn sàng, lượt bắt đầu. Khách nhận tạo thêm một trước khi đóng băng (2 + 1 + 1
        // > 3): bước đóng băng dừng lượt, không chép gì, hai khách phục vụ lại với đúng endpoint của mình.
        delete(&app, SOURCE, &first_beta).await;
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let late = create(&app, TARGET, 3).await;
        settle(&app).await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped.error.as_deref().unwrap_or_default().contains("Delete 1 endpoints"),
            "{stopped:?}"
        );
        assert_eq!(
            urls(&app, TARGET).await,
            [
                "https://example.com/alpha-1",
                "https://example.com/alpha-2",
                "https://example.com/alpha-3"
            ]
        );
        assert_eq!(urls(&app, SOURCE).await, ["https://example.com/beta-2"]);

        // Xoá đủ thì gộp được: khách nhận có endpoint của cả hai, đúng trần.
        delete(&app, TARGET, &late).await;
        settle(&app).await;
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(
            urls(&app, TARGET).await,
            [
                "https://example.com/alpha-1",
                "https://example.com/alpha-2",
                "https://example.com/beta-2"
            ]
        );
    })
    .await
    .unwrap();
}

/// Hạn mức gói của khách nhận (`webhooks.endpoints`) cũng chặn lượt gộp, mã riêng; khách bị gộp không có endpoint thì
/// không chặn, kể cả khi khách nhận đã VƯỢT mức (gói giả cho giữ chỗ nên tạo được quá mức).
#[tokio::test]
async fn gop_vuot_han_muc_goi_bi_chan_khach_khong_endpoint_thi_qua() {
    TestDatabase::run(async |test| {
        let app = app_with(test, "1000", Some(2)).await;
        let target = app.tenant(TARGET).await.unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root_of(target.id()).as_uuid()));
        let service = app.api::<TenantRelocations>().unwrap();
        for n in 1..=3 {
            create(&app, TARGET, n).await;
        }
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");

        create(&app, SOURCE, 1).await;
        create(&app, SOURCE, 2).await;
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(false), "{plan}");
        let reasons = plan["blocking"].as_array().unwrap();
        assert_eq!(reasons.len(), 1, "{plan}");
        assert_eq!(reasons[0]["code"], "webhooks.merge_endpoint_limit", "{plan}");
        assert!(reasons[0]["message"].as_str().unwrap().contains("Delete 3 endpoints"), "{plan}");
        let plan = serde_json::to_value(service.plan(&merge, Language::Vi).await.unwrap()).unwrap();
        assert!(plan["blocking"][0]["message"].as_str().unwrap().contains("xoá bớt 3"), "{plan}");
        let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.merge_endpoint_limit");
    })
    .await
    .unwrap();
}

/// Gọi API gói của kernel bằng nhân viên nền tảng.
async fn kernel(app: &TestApp, method: &str, path: &str, body: Option<Value>) -> Value {
    let mut request = app.request(Method::from_name(method).unwrap(), path).token(PLATFORM);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().as_u16() < 300, "{path}: {}", answer.text());
    answer.json()
}

/// Số endpoint đang tính trong sổ dùng của khách nhận (gói thật của kernel).
async fn ledger(app: &TestApp) -> Value {
    let status = kernel(app, "GET", &format!("/api/v1/kernel/tenants/{TARGET}/plan"), None).await;
    status["data"]["limits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|limit| limit["key"] == "webhooks.endpoints")
        .unwrap()["used"]
        .clone()
}

/// Lượt gộp chuyển endpoint mà không qua giữ chỗ của module: khi lượt xong, kernel đếm lại sổ dùng của khách nhận
/// ngay (gói thật của kernel), không chờ job bảo trì.
#[tokio::test]
async fn gop_xong_so_dung_cua_khach_nhan_dem_lai_ngay() {
    TestDatabase::run(async |test| {
        let app = app_with(test, "1000", None).await;
        let plan = json!({"code": "small", "name": "Small", "limits": {"webhooks.endpoints": 10}});
        kernel(&app, "POST", "/api/v1/kernel/plans", Some(plan)).await;
        let path = format!("/api/v1/kernel/tenants/{TARGET}/plan");
        kernel(&app, "PUT", &path, Some(json!({"plan": "small"}))).await;
        create(&app, TARGET, 1).await;
        create(&app, TARGET, 2).await;
        create(&app, SOURCE, 1).await;
        create(&app, SOURCE, 2).await;
        create(&app, SOURCE, 3).await;
        assert_eq!(ledger(&app).await, 2);

        let target = app.tenant(TARGET).await.unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root_of(target.id()).as_uuid()));
        let service = app.api::<TenantRelocations>().unwrap();
        settle(&app).await;
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        // Từng bước: ngay sau bước chuyển (chưa dọn nguồn) sổ đã đúng — khách nhận phục vụ lại từ lúc này.
        let mut step = service.step(started.id, "test").await.unwrap();
        while step.state != "switched" {
            assert_ne!(step.state, "failed", "{step:?}");
            step = service.step(started.id, "test").await.unwrap();
        }
        assert_eq!(ledger(&app).await, 5, "the merged tenant's endpoints count once switched");
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(urls(&app, TARGET).await.len(), 5);
        assert_eq!(ledger(&app).await, 5, "still right once the run is done");
    })
    .await
    .unwrap();
}

/// Module `webhooks` đang tắt vẫn kiểm trần khi gộp (check đăng ký trong `dormant`, trần đọc từ cấu hình): hai khách
/// có bảng của webhooks, 2 + 2 > 3 thì kế hoạch bị chặn, lượt không bắt đầu; xoá bớt thì qua.
#[tokio::test]
async fn module_tat_van_chan_gop_vuot_tran() {
    use autoxide_kernel::db::TenantKey;
    use autoxide_kernel::time::Timestamp;
    use autoxide_kernel::unstable::module::Modules;

    use crate::entity::EndpointRow;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS", "3")
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant(TARGET)
            .tenant_dedicated(SOURCE)
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        let mut ids = Vec::new();
        for slug in [TARGET, SOURCE] {
            let tenant = app.tenant(slug).await.unwrap();
            migrator.up(tenant.database()).await.unwrap();
            let write = all_tenants(tenant.database()).begin_write().await.unwrap();
            let _ = OrgTree::insert_root(&write, tenant.id()).await;
            write.commit().await.unwrap();
            let transaction = tenant.db().begin_write().await.unwrap();
            for n in 0..2 {
                let now = Timestamp::now();
                let row = EndpointRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    url: format!("https://example.com/{slug}-{n}"),
                    description: String::new(),
                    secret: "sealed:v1:x".into(),
                    events: "[]".into(),
                    disabled_at: None,
                    created_at: now,
                    updated_at: now,
                    org_id: None,
                    owner_id: None,
                    owner_credential: None,
                    owner_limit: None,
                    paused_reason: None,
                    previous_secret: None,
                    previous_secret_expires_at: None,
                    failing_since: None,
                    header_names: "[]".into(),
                    headers: None,
                    failures: 0,
                    retry_after: None,
                };
                ids.push((slug, row.id));
                transaction.insert(row).exec().await.unwrap();
            }
            transaction.commit().await.unwrap();
        }
        let target = app.tenant(TARGET).await.unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root_of(target.id()).as_uuid()));
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(false), "{plan}");
        assert_eq!(plan["blocking"][0]["code"], "webhooks.merge_endpoint_cap", "{plan}");
        assert!(plan["blocking"][0]["message"].as_str().unwrap().contains("Delete 1 endpoints"));
        let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
        assert_eq!(refused.code(), "webhooks.merge_endpoint_cap");

        let source = app.tenant(SOURCE).await.unwrap();
        let (_, first) = ids.iter().find(|(slug, _)| *slug == SOURCE).unwrap();
        let transaction = source.db().begin_write().await.unwrap();
        transaction
            .delete::<EndpointRow>()
            .filter(EndpointRow::ID.eq(*first))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
    })
    .await
    .unwrap();
}
