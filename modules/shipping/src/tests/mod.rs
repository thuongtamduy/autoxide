//! Test của `shipping`, trên database gate đang chọn (gate chạy cả SQLite và Postgres). Dựng app
//! như binary bằng `TestApp` của testkit; gọi qua REST và qua trait trong `api`.

mod addresses;
mod carrier_edges;
mod cod;
mod cod_edges;
mod dates;
mod facts;
mod migrations;
pub(crate) mod rates;
mod shipments;

pub(crate) use autoxide_address::api::testing::FakeAdministrativeUnits;
use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::access::Principal;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const BUYER_X: u128 = 0x101;
pub(crate) const BUYER_Y: u128 = 0x102;

/// App có `shipping` với danh mục hành chính giả; người mua `x`, `y` (tài khoản người mua, không
/// permission) và nhân viên chăm sóc khách `care`.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .principal("x", Principal::customer(Uuid::from_u128(BUYER_X)))
        .principal("y", Principal::customer(Uuid::from_u128(BUYER_Y)))
        .user("care", 3, &["shipping.addresses.read"])
        .user("nobody", 4, &[])
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Service của module trên database của `app` (gọi thẳng, vd handler event, `PersonalData`), dùng
/// chung sổ hãng của app.
pub(crate) fn service_of(app: &TestApp) -> Arc<crate::service::ShippingService> {
    let registry = app.api::<dyn crate::api::CarrierRegistry>().unwrap();
    use crate::api::CarrierRegistry as _;
    let carriers = Arc::new(crate::registry::Registry::default());
    for code in registry.codes() {
        carriers.register(registry.get(code).unwrap()).unwrap();
    }
    let parts = crate::service::Parts {
        outbox: autoxide_kernel::event::Outbox::standalone("shipping", crate::events::all()),
        jobs: autoxide_kernel::job::JobQueue::new("shipping"),
        entitlements: Default::default(),
        databases: app.registry().clone(),
        secret: (*app.api::<autoxide_kernel::secret::SecretKey>().unwrap()).clone(),
        providers: (*app.api::<autoxide_kernel::unstable::provider::ProviderAccounts>().unwrap())
            .clone(),
        carriers,
        ledger: None,
        reasons: Default::default(),
        catalog: None,
        orgs: None,
        units: Some(Arc::new(FakeAdministrativeUnits::sample())),
    };
    Arc::new(crate::service::ShippingService::new(parts, Default::default()))
}

/// Chạy hết event và job đang chờ.
pub(crate) async fn drain(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

/// Gọi `/api/v1/shipping{uri}`; trả trạng thái và thân JSON (`null` khi rỗng).
pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1/shipping{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Hãng giả mang mã `code`, có hay không gửi webhook: bọc hãng giả, đếm số lần bị hỏi hành trình và báo giá.
pub(crate) struct CountingCarrier {
    code: &'static str,
    webhooks: bool,
    inner: crate::api::fake::FakeCarrier,
    pub(crate) tracked: std::sync::atomic::AtomicU64,
    pub(crate) quoted: std::sync::atomic::AtomicU64,
}

impl CountingCarrier {
    pub(crate) fn new(code: &'static str, webhooks: bool) -> Self {
        CountingCarrier {
            code,
            webhooks,
            inner: crate::api::fake::FakeCarrier::new(),
            tracked: Default::default(),
            quoted: Default::default(),
        }
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::ShippingCarrier for CountingCarrier {
    fn code(&self) -> &'static str {
        self.code
    }
    fn capabilities(&self) -> crate::api::CarrierCapabilities {
        let mut capabilities = crate::api::CarrierCapabilities::all();
        capabilities.webhooks = self.webhooks;
        capabilities
    }
    async fn check(
        &self,
        account: &crate::api::CarrierAccount,
    ) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.check(account).await
    }
    async fn quote(
        &self,
        account: &crate::api::CarrierAccount,
        request: &crate::api::CarrierQuoteRequest,
    ) -> Result<Vec<crate::api::CarrierRate>, autoxide_kernel::error::Error> {
        self.quoted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.quote(account, request).await
    }
    async fn create_shipment(
        &self,
        account: &crate::api::CarrierAccount,
        request: &crate::api::CarrierShipmentRequest,
    ) -> Result<crate::api::CarrierShipment, autoxide_kernel::error::Error> {
        self.inner.create_shipment(account, request).await
    }
    async fn find_by_reference(
        &self,
        account: &crate::api::CarrierAccount,
        reference: &str,
    ) -> Result<Option<crate::api::CarrierShipment>, autoxide_kernel::error::Error> {
        self.inner.find_by_reference(account, reference).await
    }
    async fn cancel(
        &self,
        account: &crate::api::CarrierAccount,
        tracking: &str,
    ) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.cancel(account, tracking).await
    }
    async fn label(
        &self,
        account: &crate::api::CarrierAccount,
        tracking: &str,
    ) -> Result<crate::api::Label, autoxide_kernel::error::Error> {
        self.inner.label(account, tracking).await
    }
    async fn track(
        &self,
        account: &crate::api::CarrierAccount,
        tracking: &str,
    ) -> Result<Vec<crate::api::CarrierUpdate>, autoxide_kernel::error::Error> {
        self.tracked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.track(account, tracking).await
    }
    fn parse_webhook(
        &self,
        account: &crate::api::CarrierAccount,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<Vec<crate::api::CarrierUpdate>, autoxide_kernel::error::Error> {
        self.inner.parse_webhook(account, headers, body)
    }
}
