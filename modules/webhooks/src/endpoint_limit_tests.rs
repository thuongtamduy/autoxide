//! Hạn mức số endpoint theo gói (`webhooks.endpoints`): vượt trần bị từ chối bằng mã của module, xoá trả chỗ, endpoint
//! tắt vẫn tính, tạo đồng thời không vượt trần, ghi hỏng trả chỗ. Chạy trên SQLite và Postgres.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, hold_missing, limit_exceeded,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const TENANT: &str = "alpha";

/// Gói giả thật sự giữ chỗ (như sổ của kernel, nhưng trong bộ nhớ): quá `max` thì `limit_exceeded`.
struct Ledger {
    max: i64,
    /// Mã chỗ → đã xác nhận chưa.
    slots: Mutex<std::collections::BTreeMap<String, bool>>,
    /// Lần xác nhận đầu tiên thấy chỗ giữ đã bị trả (giả lập chỗ giữ hết hạn trước khi xác nhận).
    drop_holds: std::sync::atomic::AtomicBool,
}

impl Ledger {
    fn new(max: i64) -> Arc<Self> {
        Arc::new(Ledger { max, slots: Mutex::default(), drop_holds: Default::default() })
    }

    fn used(&self) -> usize {
        self.slots.lock().unwrap().len()
    }

    fn references(&self) -> BTreeSet<String> {
        self.slots.lock().unwrap().keys().cloned().collect()
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Ledger {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("webhooks.endpoints", Some(self.max))))
    }

    async fn reserve(&self, _: TenantId, l: &Limit, _: i64, reference: &str) -> Result<(), Error> {
        let mut slots = self.slots.lock().unwrap();
        let used = i64::try_from(slots.len()).unwrap();
        if !slots.contains_key(reference) {
            if used >= self.max {
                return Err(limit_exceeded(l.key(), used, self.max));
            }
            slots.insert(reference.to_owned(), false);
        }
        Ok(())
    }

    async fn confirm(&self, _: TenantId, l: &Limit, reference: &str) -> Result<(), Error> {
        let mut slots = self.slots.lock().unwrap();
        if self.drop_holds.swap(false, std::sync::atomic::Ordering::SeqCst)
            && slots.get(reference) == Some(&false)
        {
            slots.remove(reference);
        }
        match slots.get_mut(reference) {
            Some(confirmed) => {
                *confirmed = true;
                Ok(())
            }
            None => Err(hold_missing(l.key(), reference)),
        }
    }

    async fn release(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.slots.lock().unwrap().remove(reference);
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

async fn app_with(test: &TestDatabase, ledger: &Arc<Ledger>) -> TestApp {
    let provided: Arc<dyn Entitlements> = ledger.clone();
    TestApp::builder(test)
        .principal_in(
            TENANT,
            "admin",
            Principal::new(Uuid::from_u128(1), ["webhooks.manage".to_owned()]),
        )
        .provide::<dyn Entitlements>(provided)
        // Khách mặc định là khách nền tảng, không chịu hạn mức: dùng một khách thường.
        .tenant(TENANT)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn call(app: &TestApp, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .request(Method::from_name(method).unwrap(), &format!("/api/v1/webhooks{path}"))
        .token("admin")
        .header("autoxide-tenant", TENANT)
        .json(body)
        .send()
        .await
        .unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), json)
}

fn endpoint(n: usize) -> Value {
    json!({"url": format!("https://example.com/hook-{n}"), "events": ["*"]})
}

#[tokio::test]
async fn vuot_tran_bi_tu_choi_xoa_tra_cho_endpoint_tat_van_tinh() {
    TestDatabase::run(async |test| {
        let ledger = Ledger::new(2);
        let app = app_with(test, &ledger).await;
        let (status, first) = call(&app, "POST", "", endpoint(1)).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let (status, second) = call(&app, "POST", "", endpoint(2)).await;
        assert_eq!(status, StatusCode::CREATED, "{second}");

        let (status, refused) = call(&app, "POST", "", endpoint(3)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "webhooks.endpoint_limit_exceeded");
        assert_eq!(ledger.used(), 2);

        // Endpoint tắt (hay tạm dừng) vẫn chiếm chỗ.
        let first_id = first["data"]["id"].as_str().unwrap().to_owned();
        let (status, patched) =
            call(&app, "PATCH", &format!("/{first_id}"), json!({"disabled": true})).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        let (status, refused) = call(&app, "POST", "", endpoint(3)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

        // Xoá trả chỗ.
        let (status, deleted) = call(&app, "DELETE", &format!("/{first_id}"), Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{deleted}");
        assert_eq!(ledger.used(), 1);
        let (status, again) = call(&app, "POST", "", endpoint(3)).await;
        assert_eq!(status, StatusCode::CREATED, "{again}");
        assert_eq!(ledger.used(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tao_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let ledger = Ledger::new(3);
        let app = app_with(test, &ledger).await;
        let (a, b, c, d, e, f, g, h) = tokio::join!(
            call(&app, "POST", "", endpoint(0)),
            call(&app, "POST", "", endpoint(1)),
            call(&app, "POST", "", endpoint(2)),
            call(&app, "POST", "", endpoint(3)),
            call(&app, "POST", "", endpoint(4)),
            call(&app, "POST", "", endpoint(5)),
            call(&app, "POST", "", endpoint(6)),
            call(&app, "POST", "", endpoint(7)),
        );
        let answers = [a, b, c, d, e, f, g, h];
        let created = answers.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
        let refused = answers
            .iter()
            .filter(|(status, body)| {
                *status == StatusCode::FORBIDDEN
                    && body["code"] == "webhooks.endpoint_limit_exceeded"
            })
            .count();
        assert_eq!((created, refused), (3, 5), "{answers:?}");
        let (status, list) = call(&app, "GET", "?limit=100", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["data"].as_array().unwrap().len(), 3);
        assert_eq!(ledger.used(), 3);
    })
    .await
    .unwrap();
}

/// Ghi hỏng (người gọi không đủ quyền ở nút đã chọn) thì chỗ giữ được trả, không rò chỗ.
#[tokio::test]
async fn ghi_hong_tra_cho() {
    TestDatabase::run(async |test| {
        let ledger = Ledger::new(1);
        let app = app_with(test, &ledger).await;
        let mut body = endpoint(1);
        body["org_id"] = json!(Uuid::now_v7());
        let (status, refused) = call(&app, "POST", "", body).await;
        assert_ne!(status, StatusCode::CREATED, "{refused}");
        assert_eq!(ledger.used(), 0, "{:?}", ledger.references());
        let (status, created) = call(&app, "POST", "", endpoint(2)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    })
    .await
    .unwrap();
}

/// Chỗ giữ hết hạn trước khi xác nhận: endpoint đã ghi vẫn có và có chỗ thật.
#[tokio::test]
async fn cho_giu_het_han_truoc_khi_xac_nhan() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(Ledger { max: 2, slots: Mutex::default(), drop_holds: true.into() });
        let app = app_with(test, &ledger).await;
        let (status, created) = call(&app, "POST", "", endpoint(1)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(ledger.used(), 1);
    })
    .await
    .unwrap();
}

/// Bộ đếm thật cho job đối soát của `plans` đọc bản mới nhất: bản sao đọc trễ (chưa thấy endpoint vừa tạo) mà đếm thiếu
/// thì job đối soát hạ số đã dùng xuống dưới số endpoint thật — khách tạo được quá trần.
#[tokio::test]
async fn bo_dem_doi_soat_khong_doc_ban_sao_tre() {
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;

    TestDatabase::run(async |test| {
        let ledger = Ledger::new(5);
        let app = app_with(test, &ledger).await;
        let (status, first) = call(&app, "POST", "", endpoint(1)).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        // Bản sao đọc dừng ở đây: hai endpoint tạo sau đó nó không thấy.
        test.freeze_reads(app.database()).await.unwrap();
        for n in 2..=3 {
            let (status, created) = call(&app, "POST", "", endpoint(n)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
        }
        let tenant = app.tenant(TENANT).await.unwrap();
        let counted = crate::endpoint_limit::EndpointCounter.count(&tenant).await.unwrap();
        assert_eq!(counted, 3);
    })
    .await
    .unwrap();
}

/// Gói thật của kernel (không phải sổ giả): tám lần tạo đồng thời với trần 3 — đúng 3 endpoint được tạo, bộ đếm đối
/// soát thấy đúng 3, và sổ của gói ghi đúng 3 đã dùng.
#[tokio::test]
async fn goi_that_tao_dong_thoi_khong_vuot_tran() {
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            // Nhân sự nền tảng (khách mặc định) gán gói.
            .user("platform", 9, &["kernel.plans.manage", "kernel.plans.read"])
            .principal_in(
                TENANT,
                "admin",
                Principal::new(Uuid::from_u128(1), ["webhooks.manage".to_owned()]),
            )
            .tenant(TENANT)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let platform = |method: &str, path: &str, body: Value| {
            app.request(Method::from_name(method).unwrap(), path)
                .token("platform")
                .json(body)
                .send()
        };
        let plan = json!({"code": "small", "name": "Small", "limits": {"webhooks.endpoints": 3}});
        let answer = platform("POST", "/api/v1/kernel/plans", plan).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let path = format!("/api/v1/kernel/tenants/{TENANT}/plan");
        let answer = platform("PUT", &path, json!({"plan": "small"})).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let (a, b, c, d, e, f, g, h) = tokio::join!(
            call(&app, "POST", "", endpoint(0)),
            call(&app, "POST", "", endpoint(1)),
            call(&app, "POST", "", endpoint(2)),
            call(&app, "POST", "", endpoint(3)),
            call(&app, "POST", "", endpoint(4)),
            call(&app, "POST", "", endpoint(5)),
            call(&app, "POST", "", endpoint(6)),
            call(&app, "POST", "", endpoint(7)),
        );
        let answers = [a, b, c, d, e, f, g, h];
        let created = answers.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
        let refused = answers
            .iter()
            .filter(|(status, body)| {
                *status == StatusCode::FORBIDDEN
                    && body["code"] == "webhooks.endpoint_limit_exceeded"
            })
            .count();
        assert_eq!((created, refused), (3, 5), "{answers:?}");
        let tenant = app.tenant(TENANT).await.unwrap();
        let counted = crate::endpoint_limit::EndpointCounter.count(&tenant).await.unwrap();
        assert_eq!(counted, 3);
        let answer = platform("GET", &path, Value::Null).await.unwrap();
        let status = answer.json();
        let used = status["data"]["limits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|limit| limit["key"] == "webhooks.endpoints")
            .map(|limit| limit["used"].clone());
        assert_eq!(used, Some(json!(3)), "{status}");
    })
    .await
    .unwrap();
}

/// Từ đầu tới cuối với gói thật: bản sao đọc dừng sau endpoint đầu, tạo thêm tới trần, rồi đối soát chạy (gán lại gói
/// đối soát khách ngay). Đối soát đếm trên bản sao trễ thì hạ số đã dùng xuống 1 và lần tạo kế được — vượt trần.
#[tokio::test]
async fn doi_soat_tren_ban_sao_tre_khong_mo_them_cho() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("platform", 9, &["kernel.plans.manage", "kernel.plans.read"])
            .principal_in(
                TENANT,
                "admin",
                Principal::new(Uuid::from_u128(1), ["webhooks.manage".to_owned()]),
            )
            .tenant(TENANT)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let platform = |method: &str, path: &str, body: Value| {
            app.request(Method::from_name(method).unwrap(), path)
                .token("platform")
                .json(body)
                .send()
        };
        let plan = json!({"code": "small", "name": "Small", "limits": {"webhooks.endpoints": 3}});
        let answer = platform("POST", "/api/v1/kernel/plans", plan).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let path = format!("/api/v1/kernel/tenants/{TENANT}/plan");
        let answer = platform("PUT", &path, json!({"plan": "small"})).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let (status, created) = call(&app, "POST", "", endpoint(1)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        test.freeze_reads(app.database()).await.unwrap();
        for n in 2..=3 {
            let (status, created) = call(&app, "POST", "", endpoint(n)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
        }
        // Gán lại gói: kernel đối soát khách này ngay bằng bộ đếm của module.
        let answer = platform("PUT", &path, json!({"plan": "small"})).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let (status, refused) = call(&app, "POST", "", endpoint(4)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "webhooks.endpoint_limit_exceeded");
    })
    .await
    .unwrap();
}
