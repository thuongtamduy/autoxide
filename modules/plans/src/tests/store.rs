//! Mua trong ứng dụng (bước 69 P4): giao dịch giả hợp lệ cấp quyền dùng; gửi lại bằng chứng hay
//! thông báo không cấp trùng; hoàn tiền thu hồi quyền; chữ ký sai bị từ chối; hết hạn thì vòng đời
//! huỷ khi hết kỳ; khách không tự "tiếp tục" thành gói miễn phí. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::unstable::entitlement::TenantAccess;
use autoxide_kernel::unstable::store::{AppStore, PurchaseState, StorePurchase, StorePurchases};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{FakeStorePurchases, TestApp, TestDatabase};
use serde_json::{Value, json};

use super::lifecycle::{call, tick};
use super::{Demo, handle, tenant};

const KEY: &str = "store-test-key";

/// Cửa hàng giả mà mọi giao dịch đều ở môi trường thử (bộ giả chung không mang cờ `sandbox` qua bằng chứng).
struct SandboxStore(FakeStorePurchases);

#[autoxide_kernel::async_trait]
impl StorePurchases for SandboxStore {
    fn store(&self) -> AppStore {
        self.0.store()
    }

    async fn verify(&self, proof: &str) -> Result<StorePurchase, autoxide_kernel::error::Error> {
        Ok(self.0.verify(proof).await?.sandbox(true))
    }

    async fn notification(
        &self,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<autoxide_kernel::unstable::store::StoreNotification, autoxide_kernel::error::Error>
    {
        let mut notification = self.0.notification(headers, body).await?;
        notification.purchase = notification.purchase.sandbox(true);
        Ok(notification)
    }
}

/// App thử với cửa hàng chỉ có giao dịch thử; `accept`: nhận giao dịch thử (`AUTOXIDE_PLANS_STORE_SANDBOX`).
async fn sandbox_app(test: &TestDatabase, accept: bool) -> TestApp {
    let apple: Arc<dyn StorePurchases> = Arc::new(SandboxStore(store()));
    TestApp::builder(test)
        .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
        .setting("AUTOXIDE_PLANS_STORE_SANDBOX", if accept { "true" } else { "false" })
        .contribute::<dyn StorePurchases>(apple)
        .module(Demo::default())
        .module(crate::module())
        .tenant("acme")
        .user("ops", 1, &["plans.plans.manage", "plans.plans.read"])
        .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
        .build()
        .await
        .unwrap()
}

async fn app(test: &TestDatabase) -> TestApp {
    let apple: Arc<dyn StorePurchases> = Arc::new(FakeStorePurchases::new(AppStore::Apple, KEY));
    TestApp::builder(test)
        .setting("AUTOXIDE_PLANS_CACHE_SECONDS", "0")
        .contribute::<dyn StorePurchases>(apple)
        .module(Demo::default())
        .module(crate::module())
        .tenant("acme")
        .tenant("beta")
        .user(
            "ops",
            1,
            &[
                "plans.plans.manage",
                "plans.plans.read",
                "plans.subscriptions.read",
                "plans.subscriptions.manage",
            ],
        )
        .user_in("acme", "owner", 2, &["plans.billing.read", "plans.billing.manage"])
        .user_in("beta", "other", 3, &["plans.billing.read", "plans.billing.manage"])
        .build()
        .await
        .unwrap()
}

fn store() -> FakeStorePurchases {
    FakeStorePurchases::new(AppStore::Apple, KEY)
}

fn bought(state: PurchaseState, days: i64, transaction: &str) -> StorePurchase {
    StorePurchase::new(
        AppStore::Apple,
        "pro_monthly",
        "orig-1",
        transaction,
        state,
        Some(Timestamp::now() + Duration::from_hours(24 * days)),
    )
}

async fn ok(app: &TestApp, method: Method, uri: &str, who: &str, body: Option<Value>) -> Value {
    let (status, body) = call(app, method, uri, who, body).await;
    assert!(status.is_success(), "{uri}: {status} {body}");
    body
}

/// Gói `pro` (chính, đang bán) và nối sản phẩm `pro_monthly` của App Store với nó.
async fn setup(app: &TestApp) -> String {
    let body = json!({"code": "pro", "name": "Pro", "status": "active", "modules": ["demo"]});
    let created = ok(app, Method::POST, "/plans/plans", "ops", Some(body)).await;
    let plan = created["data"]["id"].as_str().unwrap().to_owned();
    let link = json!({"plan_id": plan});
    ok(app, Method::PUT, "/plans/store/products/app_store/pro_monthly", "ops", Some(link)).await;
    plan
}

async fn claim(app: &TestApp, who: &str, proof: &str) -> (StatusCode, Value) {
    let body = json!({"store": "app_store", "proof": proof});
    call(app, Method::POST, "/plans/store/purchases", who, Some(body)).await
}

async fn notify(app: &TestApp, store: &str, body: Vec<u8>) -> StatusCode {
    let answer = app
        .post(&format!("/api/v1/plans/store/notifications/{store}"))
        .header("content-type", "application/json")
        .bytes(body)
        .send()
        .await
        .unwrap();
    answer.status_code()
}

pub(super) async fn events(app: &TestApp, name: &str) -> usize {
    let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(app.registry().control())
        .read()
        .sql("SELECT COUNT(*) FROM plans_events WHERE name = :name")
        .bind("name", name.to_owned())
        .all()
        .await
        .unwrap();
    rows.first().map_or(0, |(count,)| usize::try_from(*count).unwrap())
}

#[tokio::test]
async fn giao_dich_hop_le_cap_quyen_dung_va_goi_lai_khong_cap_trung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let plan = setup(&app).await;
        let proof = store().proof(&bought(PurchaseState::Active, 30, "t1"));

        let (status, sub) = claim(&app, "owner", &proof).await;
        assert_eq!(status, StatusCode::OK, "{sub}");
        assert_eq!(sub["data"]["plan_id"], plan.as_str());
        assert_eq!(sub["data"]["status"], "active");
        // Cửa hàng thu tiền: không giá của nhà vận hành, hết kỳ thì tự huỷ trừ khi cửa hàng gia hạn.
        assert!(sub["data"]["price_id"].is_null());
        assert_eq!(sub["data"]["cancel_at_period_end"], true);
        let acme = tenant(&app, "acme").await;
        let rights = handle(&app).snapshot(acme).await.unwrap();
        assert!(rights.has_module("demo") && rights.access == TenantAccess::Full);

        // Gửi lại cùng bằng chứng: không có thuê bao hay sự kiện mới.
        let (status, again) = claim(&app, "owner", &proof).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["data"]["id"], sub["data"]["id"]);
        assert_eq!(events(&app, "plans.subscription_created").await, 1);
        let mine = ok(&app, Method::GET, "/plans/store/purchases", "owner", None).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);
        assert_eq!(mine["data"][0]["state"], "active");

        // Cùng giao dịch ở khách khác: từ chối.
        let (status, taken) = claim(&app, "other", &proof).await;
        assert_eq!(
            (status, taken["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_purchase_taken"))
        );
        // Bằng chứng giả, hết hạn, sản phẩm chưa nối, cửa hàng chưa cài.
        let (status, _) = claim(&app, "other", "forged.0000").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let expired = StorePurchase::new(
            AppStore::Apple,
            "pro_monthly",
            "orig-2",
            "t9",
            PurchaseState::Expired,
            None,
        );
        let (status, body) = claim(&app, "other", &store().proof(&expired)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_purchase_inactive"))
        );
        let other = StorePurchase::new(
            AppStore::Apple,
            "gold",
            "orig-3",
            "t8",
            PurchaseState::Active,
            Some(Timestamp::now() + Duration::from_hours(24 * 9)),
        );
        let (status, body) = claim(&app, "other", &store().proof(&other)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("plans.store_product_unknown"))
        );
        let google = json!({"store": "google_play", "proof": "x"});
        let (status, body) =
            call(&app, Method::POST, "/plans/store/purchases", "other", Some(google)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("plans.store_unavailable"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thong_bao_gia_han_gui_lai_khong_cap_trung_het_han_thi_huy() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setup(&app).await;
        claim(&app, "owner", &store().proof(&bought(PurchaseState::Active, 30, "t1"))).await;

        let renewed = store().notification_body("n-1", &bought(PurchaseState::Active, 60, "t2"));
        assert_eq!(notify(&app, "app_store", renewed.clone()).await, StatusCode::NO_CONTENT);
        assert_eq!(notify(&app, "app_store", renewed).await, StatusCode::NO_CONTENT);
        assert_eq!(events(&app, "plans.subscription_plan_changed").await, 1);
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        let end =
            Timestamp::parse_rfc3339(sub["data"]["current_period_end"].as_str().unwrap()).unwrap();
        assert!(end > Timestamp::now() + Duration::from_hours(24 * 59));

        // Khách không tự "tiếp tục" / đổi ở đây: phải làm trong cửa hàng.
        let (status, body) =
            call(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_billed"))
        );
        // Tool MCP cùng permission cũng không đổi được (luật kiến trúc 8; rà soát bảo mật 2026-11).
        let client = app.mcp("owner").await.unwrap();
        let answer = client
            .call_tool(autoxide_testkit::tool(
                "plans.change_subscription",
                json!({"plan_id": uuid::Uuid::now_v7()}),
            ))
            .await
            .unwrap();
        assert_eq!(answer.is_error, Some(true));
        let text = serde_json::to_string(&answer.structured_content).unwrap();
        assert!(text.contains("plans.store_billed"), "{text}");
        // Email sai dạng: tool từ chối như REST (`#[validate(email)]`), trước mọi kiểm khác.
        let invalid = client
            .call_tool(autoxide_testkit::tool(
                "plans.change_subscription",
                json!({"plan_id": uuid::Uuid::now_v7(), "billing_email": "khong-phai-email"}),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.is_error, Some(true));
        let problem = invalid.structured_content.unwrap();
        assert_eq!(problem["code"], "validation_failed", "{problem}");

        // Hết hạn, không gia hạn: vòng đời huỷ khi hết kỳ (không thành gói miễn phí).
        let gone = StorePurchase::new(
            AppStore::Apple,
            "pro_monthly",
            "orig-1",
            "t2",
            PurchaseState::Expired,
            Some(Timestamp::now() - Duration::from_hours(24)),
        );
        assert_eq!(
            notify(&app, "app_store", store().notification_body("n-2", &gone)).await,
            StatusCode::NO_CONTENT
        );
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "canceled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hoan_tien_thu_hoi_quyen_va_chu_ky_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setup(&app).await;
        claim(&app, "owner", &store().proof(&bought(PurchaseState::Active, 30, "t1"))).await;

        // Chữ ký sai, cửa hàng lạ, cửa hàng chưa cài: không đổi gì.
        let forged = FakeStorePurchases::new(AppStore::Apple, "wrong-key")
            .notification_body("n-x", &bought(PurchaseState::Refunded, 30, "t1"));
        assert_eq!(notify(&app, "app_store", forged).await, StatusCode::UNAUTHORIZED);
        assert_eq!(notify(&app, "nowhere", b"{}".to_vec()).await, StatusCode::NOT_FOUND);
        assert_eq!(
            notify(&app, "google_play", b"{}".to_vec()).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "active");

        // Hoàn tiền: thôi quyền dùng ngay (chỉ đọc), kể cả khi thông báo đến lại.
        let refund = store().notification_body("n-3", &bought(PurchaseState::Refunded, 30, "t1"));
        assert_eq!(notify(&app, "app_store", refund.clone()).await, StatusCode::NO_CONTENT);
        assert_eq!(notify(&app, "app_store", refund).await, StatusCode::NO_CONTENT);
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "canceled");
        let acme = tenant(&app, "acme").await;
        assert_eq!(handle(&app).snapshot(acme).await.unwrap().access, TenantAccess::ReadOnly);
        // Không "tiếp tục" miễn phí được.
        let (status, body) =
            call(&app, Method::POST, "/plans/subscription/resume", "owner", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_billed"))
        );
        // Thông báo về giao dịch không gắn khách nào: bỏ qua.
        let stray = StorePurchase::new(
            AppStore::Apple,
            "pro_monthly",
            "orig-9",
            "t1",
            PurchaseState::Active,
            Some(Timestamp::now() + Duration::from_hours(24 * 3)),
        );
        assert_eq!(
            notify(&app, "app_store", store().notification_body("n-4", &stray)).await,
            StatusCode::NO_CONTENT
        );
    })
    .await
    .unwrap();
}

fn chain(state: PurchaseState, days: i64, original: &str, transaction: &str) -> StorePurchase {
    StorePurchase::new(
        AppStore::Apple,
        "pro_monthly",
        original,
        transaction,
        state,
        Some(Timestamp::now() + Duration::from_hours(24 * days)),
    )
}

/// Thông báo của một chuỗi mua cũ không huỷ / cắt thuê bao đang được trả bằng đường khác: nhà vận hành đã chuyển khách
/// sang gói có giá (trả qua cổng), hay khách đã mua lại bằng một chuỗi khác hết hạn muộn hơn.
#[tokio::test]
async fn thong_bao_cua_chuoi_cu_khong_doi_thue_bao_dang_tra_bang_duong_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setup(&app).await;
        let proof = store().proof(&chain(PurchaseState::Active, 30, "orig-1", "t1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
        // Khách mua lại trên máy khác: chuỗi mới, hết hạn sau 60 ngày.
        let proof = store().proof(&chain(PurchaseState::Active, 60, "orig-2", "u1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
        // Chuỗi cũ hết hạn: thuê bao giữ kỳ của chuỗi mới.
        let gone = chain(PurchaseState::Expired, 0, "orig-1", "t1");
        assert_eq!(
            notify(&app, "app_store", store().notification_body("c-1", &gone)).await,
            StatusCode::NO_CONTENT
        );
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        let end = Timestamp::parse_rfc3339(sub["data"]["current_period_end"].as_str().unwrap())
            .unwrap();
        assert!(end > Timestamp::now() + Duration::from_hours(24 * 50), "{sub}");

        // Nhà vận hành chuyển khách sang gói có giá (trả qua cổng); chuỗi mới sau đó bị hoàn tiền.
        let body = json!({"code": "biz", "name": "Biz", "status": "active"});
        let biz = ok(&app, Method::POST, "/plans/plans", "ops", Some(body)).await;
        let biz = biz["data"]["id"].as_str().unwrap().to_owned();
        let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": "500000", "currency": "VND"}});
        let biz = ok(&app, Method::POST, &format!("/plans/plans/{biz}/prices"), "ops", Some(price))
            .await;
        let (plan_id, price_id) =
            (biz["data"]["id"].clone(), biz["data"]["prices"][0]["id"].clone());
        let acme = tenant(&app, "acme").await;
        let body = json!({"plan_id": plan_id, "price_id": price_id, "trial": false});
        ok(&app, Method::PUT, &format!("/plans/tenants/{acme}/subscription"), "ops", Some(body))
            .await;
        let refunded = chain(PurchaseState::Refunded, 60, "orig-2", "u1");
        assert_eq!(
            notify(&app, "app_store", store().notification_body("c-2", &refunded)).await,
            StatusCode::NO_CONTENT
        );
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(
            (sub["data"]["status"].clone(), sub["data"]["price_id"].clone()),
            (json!("active"), price_id),
            "{sub}"
        );
        // Nhà vận hành thu tiền từ nay: bỏ hẹn huỷ cuối kỳ của cửa hàng (không thì hết kỳ là huỷ).
        assert_eq!(sub["data"]["cancel_at_period_end"], false, "{sub}");
    })
    .await
    .unwrap();
}

/// Khách đang trả nhà vận hành (kỳ đầu còn mở) chuyển sang mua trong ứng dụng: kỳ của nhà vận hành bị huỷ — không bị coi
/// là nợ (job khoá khách đã trả cửa hàng) hay nhắc trả lần hai.
#[tokio::test]
async fn mua_qua_cua_hang_huy_ky_con_mo_cua_nha_van_hanh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setup(&app).await;
        let body = json!({"code": "biz", "name": "Biz", "status": "active"});
        let biz = ok(&app, Method::POST, "/plans/plans", "ops", Some(body)).await;
        let biz = biz["data"]["id"].as_str().unwrap().to_owned();
        let price = json!({"kind": "recurring", "interval": "month", "amount": {"amount": "500000", "currency": "VND"}});
        let biz = ok(&app, Method::POST, &format!("/plans/plans/{biz}/prices"), "ops", Some(price))
            .await;
        let acme = tenant(&app, "acme").await;
        let body = json!({"plan_id": biz["data"]["id"], "price_id": biz["data"]["prices"][0]["id"], "trial": false});
        ok(&app, Method::PUT, &format!("/plans/tenants/{acme}/subscription"), "ops", Some(body))
            .await;
        let proof = store().proof(&chain(PurchaseState::Active, 30, "orig-1", "t1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
        let rows = ok(&app, Method::GET, "/plans/billing-periods", "owner", None).await;
        assert!(rows["data"].as_array().unwrap().iter().all(|row| row["status"] != "open"), "{rows}");
        tick(&app).await;
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(sub["data"]["status"], "active", "{sub}");
    })
    .await
    .unwrap();
}

/// Giao dịch ở môi trường thử của cửa hàng (không ai trả tiền) không cấp gói, trừ khi nhà vận hành bật nhận giao dịch
/// thử (lúc cửa hàng duyệt app).
#[tokio::test]
async fn giao_dich_thu_cua_cua_hang_chi_nhan_khi_bat() {
    TestDatabase::run(async |test| {
        let app = sandbox_app(test, false).await;
        setup(&app).await;
        let proof = store().proof(&bought(PurchaseState::Active, 30, "t1"));
        let (status, refused) = claim(&app, "owner", &proof).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_sandbox_purchase")),
            "{refused}"
        );
        let (status, _) = call(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "không có thuê bao nào được tạo");
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let app = sandbox_app(test, true).await;
        setup(&app).await;
        let proof = store().proof(&bought(PurchaseState::Active, 30, "t1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Dấu "đã nhận" ghi cùng việc áp: áp hỏng (sản phẩm chưa nối gói) thì gửi lại cùng thông báo vẫn được xử lý. Thông báo
/// cũ của cùng chuỗi (hạn sớm hơn hạn đã lưu) đến sau không lùi kỳ hay huỷ thuê bao.
#[tokio::test]
async fn thong_bao_hong_gui_lai_duoc_va_thong_bao_cu_khong_lui_ky() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let plan = setup(&app).await;
        let proof = store().proof(&chain(PurchaseState::Active, 30, "orig-1", "t1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
        // Gia hạn bằng sản phẩm chưa nối gói: lần đầu hỏng.
        let renewed = StorePurchase::new(
            AppStore::Apple,
            "pro_yearly",
            "orig-1",
            "t2",
            PurchaseState::Active,
            Some(Timestamp::now() + Duration::from_hours(24 * 365)),
        );
        let body = store().notification_body("n-renew", &renewed);
        assert!(!notify(&app, "app_store", body.clone()).await.is_success());
        let link = json!({"plan_id": plan});
        ok(&app, Method::PUT, "/plans/store/products/app_store/pro_yearly", "ops", Some(link))
            .await;
        assert_eq!(notify(&app, "app_store", body).await, StatusCode::NO_CONTENT);
        let sub = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        let end =
            Timestamp::parse_rfc3339(sub["data"]["current_period_end"].as_str().unwrap()).unwrap();
        assert!(end > Timestamp::now() + Duration::from_hours(24 * 300), "{sub}");
        // Thông báo hết hạn của kỳ cũ (hạn 30 ngày) đến muộn: bỏ qua.
        // (giao dịch trước, cùng sản phẩm với bản đang lưu, hạn sớm hơn).
        let stale = StorePurchase::new(
            AppStore::Apple,
            "pro_yearly",
            "orig-1",
            "t1",
            PurchaseState::Expired,
            Some(Timestamp::now() + Duration::from_hours(24 * 30)),
        );
        assert_eq!(
            notify(&app, "app_store", store().notification_body("n-old", &stale)).await,
            StatusCode::NO_CONTENT
        );
        let after = ok(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(after["data"]["current_period_end"], sub["data"]["current_period_end"]);
        assert_eq!(after["data"]["status"], "active");
    })
    .await
    .unwrap();
}

/// Hai khách gửi cùng một giao dịch cùng lúc: một khách nhận, khách kia `store_purchase_taken` — không 500.
#[tokio::test]
async fn hai_khach_gui_cung_giao_dich_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        setup(&app).await;
        // Nhiều lượt (mỗi lượt một chuỗi mới) để hai lần chèn thật sự chạy chồng nhau.
        for round in 0..20 {
            let original = format!("race-{round}");
            let proof = store().proof(&chain(PurchaseState::Active, 30, &original, "t1"));
            let (one, two) =
                tokio::join!(claim(&app, "owner", &proof), claim(&app, "other", &proof));
            for answer in [&one, &two] {
                assert!(
                    answer.0 == StatusCode::OK || answer.1["code"] == "plans.store_purchase_taken",
                    "{} {}",
                    answer.0,
                    answer.1
                );
            }
        }
    })
    .await
    .unwrap();
}

fn product(name: &str, state: PurchaseState, days: i64, transaction: &str) -> StorePurchase {
    StorePurchase::new(
        AppStore::Apple,
        name,
        "orig-1",
        transaction,
        state,
        Some(Timestamp::now() + Duration::from_hours(24 * days)),
    )
}

async fn period_end(app: &TestApp) -> (String, Timestamp) {
    let sub = ok(app, Method::GET, "/plans/subscription", "owner", None).await;
    let end =
        Timestamp::parse_rfc3339(sub["data"]["current_period_end"].as_str().unwrap()).unwrap();
    (sub["data"]["status"].as_str().unwrap().to_owned(), end)
}

/// Cùng chuỗi: mua lại sau khi hoàn tiền (hạn sớm hơn hạn cũ) và đổi sản phẩm trong cửa hàng (hạn sớm hơn) vẫn áp; bản
/// "còn hiệu lực" của giao dịch đã hoàn tiền đến trễ thì không mở lại thuê bao.
#[tokio::test]
async fn chuoi_mua_lai_sau_hoan_tien_va_doi_san_pham_van_ap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let plan = setup(&app).await;
        let link = json!({"plan_id": plan});
        ok(&app, Method::PUT, "/plans/store/products/app_store/pro_yearly", "ops", Some(link))
            .await;
        // Gói năm, rồi đổi sang gói tháng trong cửa hàng (hạn sớm hơn): áp.
        let proof = store().proof(&product("pro_yearly", PurchaseState::Active, 365, "t1"));
        assert_eq!(claim(&app, "owner", &proof).await.0, StatusCode::OK);
        let monthly = product("pro_monthly", PurchaseState::Active, 30, "t2");
        assert_eq!(
            notify(&app, "app_store", store().notification_body("x-1", &monthly)).await,
            StatusCode::NO_CONTENT
        );
        let (_, end) = period_end(&app).await;
        assert!(end < Timestamp::now() + Duration::from_hours(24 * 40), "đổi sản phẩm phải áp");
        // Hoàn tiền giao dịch đang trả: huỷ.
        let refunded = product("pro_monthly", PurchaseState::Refunded, 30, "t2");
        assert_eq!(
            notify(&app, "app_store", store().notification_body("x-2", &refunded)).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(period_end(&app).await.0, "canceled");
        // Bản "còn hiệu lực" của chính giao dịch đã hoàn tiền đến trễ: không mở lại.
        assert_eq!(
            notify(&app, "app_store", store().notification_body("x-3", &monthly)).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(period_end(&app).await.0, "canceled");
        // Mua lại (giao dịch mới, hạn 20 ngày — sớm hơn hạn đã lưu): áp.
        let again = store().proof(&product("pro_monthly", PurchaseState::Active, 20, "t3"));
        assert_eq!(claim(&app, "owner", &again).await.0, StatusCode::OK);
        assert_eq!(period_end(&app).await.0, "active");
    })
    .await
    .unwrap();
}

/// Thông báo môi trường thử khi máy chủ không nhận giao dịch thử (chuỗi đã gắn lúc cờ bật): không cấp hay gia hạn gói.
#[tokio::test]
async fn thong_bao_thu_khi_khong_nhan_giao_dich_thu_bi_bo_qua() {
    TestDatabase::run(async |test| {
        let app = sandbox_app(test, false).await;
        setup(&app).await;
        // Chuỗi đã gắn với `acme` (như lúc cờ còn bật).
        let at = Timestamp::now();
        let row = crate::store::entity::purchase::Model {
            id: uuid::Uuid::now_v7(),
            tenant_id: crate::service::key(tenant(&app, "acme").await),
            store: "app_store".to_owned(),
            original_transaction_id: "orig-1".to_owned(),
            transaction_id: "t1".to_owned(),
            product_id: "pro_monthly".to_owned(),
            state: "expired".to_owned(),
            expires_at: Some(at),
            sandbox: true,
            created_at: at,
            updated_at: at,
        };
        {
            let transaction = autoxide_testkit::all_tenants(app.registry().control())
                .begin_write()
                .await
                .unwrap();
            transaction.insert(row).exec().await.unwrap();
            transaction.commit().await.unwrap();
        }
        let renewed = bought(PurchaseState::Active, 30, "t2");
        assert_eq!(
            notify(&app, "app_store", store().notification_body("s-1", &renewed)).await,
            StatusCode::NO_CONTENT
        );
        let (status, _) = call(&app, Method::GET, "/plans/subscription", "owner", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "giao dịch thử không cấp gói");
    })
    .await
    .unwrap();
}

/// Thuê bao do cửa hàng thu tiền: khách tự huỷ ở đây bị từ chối (`plans.store_billed`, kiểm trong transaction ghi sau khi
/// khoá thuê bao); nhân sự nền tảng vẫn huỷ được.
#[tokio::test]
async fn khach_khong_tu_huy_thue_bao_cua_hang_nhan_su_nen_tang_huy_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setup(&app).await;
        let (status, sub) =
            claim(&app, "owner", &store().proof(&bought(PurchaseState::Active, 30, "t1"))).await;
        assert_eq!(status, StatusCode::OK, "{sub}");
        let (status, body) =
            call(&app, Method::POST, "/plans/subscription/cancel", "owner", Some(json!({}))).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("plans.store_billed"))
        );
        let acme = tenant(&app, "acme").await;
        let uri = format!("/plans/tenants/{acme}/subscription/cancel");
        let canceled = ok(&app, Method::POST, &uri, "ops", None).await;
        assert_eq!(canceled["data"]["status"], "canceled");
    })
    .await
    .unwrap();
}
