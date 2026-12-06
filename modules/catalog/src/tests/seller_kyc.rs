//! Sàn chặn mở bán hàng của người bán chưa định danh (LG-3): `catalog` hỏi
//! `KycGate` khi khách là sàn (`kernel.business_model = marketplace`). Ở đây `KycGate` giả ghi lại ai bị hỏi;
//! đường chặn thật với `compliance` (REST và MCP) ở test đầu-cuối `crates/app/src/e2e/seller_kyc.rs`.

use std::sync::Arc;

use autoxide_compliance::api::{Activity, KycGate, KycSession, KycStatus, Subject};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::identity::PartyType;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{app_with, call, create_product};

/// Đặt `kernel.business_model` của khách mặc định (trước lần đọc cài đặt đầu tiên: có bộ nhớ đệm).
async fn business_model(app: &TestApp, value: &str) {
    use autoxide_kernel::db::Queries as _;
    let sql = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_by, updated_at) \
               VALUES (:tenant_id, 'kernel.business_model', :value, FALSE, NULL, :at)";
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql(sql)
        .bind("tenant_id", DEFAULT_TENANT.as_uuid())
        .bind("value", value.to_owned())
        .bind("at", autoxide_kernel::time::Timestamp::now())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn publish(app: &TestApp, id: &str) -> (StatusCode, Value) {
    let body = Some(json!({"status": "active"}));
    call(app, "POST", &format!("/products/{id}/status"), "boss", body).await
}

/// `KycGate` giả ghi lại mọi lần bị hỏi.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<String>>);

#[autoxide_kernel::async_trait]
impl KycGate for Recorder {
    async fn require_verified(
        &self,
        _tenant: TenantId,
        subject: Subject,
        activity: Activity,
    ) -> Result<(), Error> {
        let (_, id) = subject.columns();
        self.0.lock().unwrap().push(format!("{id}:{}", activity.as_str()));
        Ok(())
    }

    async fn status(&self, _tenant: TenantId, _subject: Subject) -> Result<KycStatus, Error> {
        Err(Error::internal("not used in this test"))
    }

    async fn start(
        &self,
        _tenant: TenantId,
        _subject: Subject,
        _party: PartyType,
        _return_url: Option<String>,
    ) -> Result<KycSession, Error> {
        Err(Error::internal("not used in this test"))
    }
}

/// Chỉ sàn mới hỏi, và hỏi đúng người bán (nút sở hữu sản phẩm) cho việc `sell`; khách chưa đặt mô hình
/// kinh doanh, hay đặt mô hình khác, không bị hỏi.
#[tokio::test]
async fn chi_san_hoi_dinh_danh_dung_nguoi_ban() {
    for (model, asked) in [(None, false), (Some("independent"), false), (Some("marketplace"), true)]
    {
        TestDatabase::run(async |test| {
            let recorder = Arc::new(Recorder::default());
            let gate: Arc<dyn KycGate> = recorder.clone();
            let (app, tree) = app_with(test, |builder| builder.provide(gate)).await;
            if let Some(model) = model {
                business_model(&app, model).await;
            }
            let (product, _) = create_product(&app, "boss", tree.a, "K-1", "Hàng").await;
            let (status, sold) = publish(&app, &product).await;
            assert_eq!(status, StatusCode::OK, "{sold}");
            let expected =
                if asked { vec![format!("{}:sell", tree.a.as_uuid())] } else { Vec::new() };
            assert_eq!(*recorder.0.lock().unwrap(), expected, "{model:?}");
        })
        .await
        .unwrap();
    }
}

/// Sàn mà không có `KycGate` (module `compliance` tắt, vd `AUTOXIDE_MODULES=official,-compliance`): không kiểm
/// được định danh nên hàng của người bán không mở bán được (`catalog.seller_verification_unavailable`); hàng
/// của nút gốc vẫn được. Khách không phải sàn không bị ảnh hưởng.
#[tokio::test]
async fn san_khong_co_compliance_chan_hang_nguoi_ban() {
    TestDatabase::run(async |test| {
        let (app, tree) = super::app(test).await;
        business_model(&app, "marketplace").await;
        let (seller, _) = create_product(&app, "boss", tree.a, "K-1", "Hàng người bán").await;
        let (status, problem) = publish(&app, &seller).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "catalog.seller_verification_unavailable");
        let (_, still) = call(&app, "GET", &format!("/products/{seller}"), "boss", None).await;
        assert_eq!(still["data"]["status"], "draft");
        let root = autoxide_kernel::tenancy::root_of(DEFAULT_TENANT);
        let (own, _) = create_product(&app, "boss", root, "K-2", "Hàng của sàn").await;
        let (status, sold) = publish(&app, &own).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
    })
    .await
    .unwrap();
}

/// Khách không phải sàn, không có `compliance`: mở bán như thường.
#[tokio::test]
async fn khong_phai_san_khong_co_compliance_mo_ban_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = super::app(test).await;
        business_model(&app, "independent").await;
        let (product, _) = create_product(&app, "boss", tree.a, "K-1", "Hàng").await;
        let (status, sold) = publish(&app, &product).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
    })
    .await
    .unwrap();
}

/// `KycGate` giả bật / tắt được: tắt thì mọi người bán bị từ chối như `compliance` thật.
#[derive(Default)]
struct Switch(std::sync::atomic::AtomicBool);

#[autoxide_kernel::async_trait]
impl KycGate for Switch {
    async fn require_verified(
        &self,
        _tenant: TenantId,
        _subject: Subject,
        activity: Activity,
    ) -> Result<(), Error> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(autoxide_compliance::api::testing::kyc_required(activity));
        }
        Ok(())
    }

    async fn status(&self, _tenant: TenantId, _subject: Subject) -> Result<KycStatus, Error> {
        Err(Error::internal("not used in this test"))
    }

    async fn start(
        &self,
        _tenant: TenantId,
        _subject: Subject,
        _party: PartyType,
        _return_url: Option<String>,
    ) -> Result<KycSession, Error> {
        Err(Error::internal("not used in this test"))
    }
}

async fn status_of(app: &TestApp, id: &str) -> Value {
    let (_, read) = call(app, "GET", &format!("/products/{id}"), "boss", None).await;
    read["data"]["status"].clone()
}

/// Người bán không còn định danh (hết hạn, bị thu hồi, quy tắc mới bắt đầu áp dụng): job hằng ngày
/// `catalog.seller_kyc_sweep` chuyển hàng đang bán của họ sang `inactive`, phát `catalog.product_status_changed`;
/// hàng của chính sàn không bị đụng; chạy lại không đổi gì thêm (LG-3b). Khách không phải sàn không bị quét.
#[tokio::test]
async fn san_dung_hang_cua_nguoi_ban_khong_con_dinh_danh() {
    for model in ["marketplace", "multi_store"] {
        TestDatabase::run(async |test| {
            let switch = Arc::new(Switch::default());
            let gate: Arc<dyn KycGate> = switch.clone();
            let (app, tree) = app_with(test, |builder| builder.provide(gate)).await;
            business_model(&app, model).await;
            let (seller, _) = create_product(&app, "boss", tree.a, "K-1", "Hàng người bán").await;
            // Thêm hàng của người bán để việc đọc đi qua nhiều trang (trang 2 sản phẩm khi test).
            let (second, _) = create_product(&app, "boss", tree.a, "K-3", "Hàng người bán 2").await;
            let (other, _) =
                create_product(&app, "boss", tree.b, "K-4", "Hàng người bán khác").await;
            let root = autoxide_kernel::tenancy::root_of(DEFAULT_TENANT);
            let (own, _) = create_product(&app, "boss", root, "K-2", "Hàng của sàn").await;
            for id in [&seller, &second, &other, &own] {
                let (status, sold) = publish(&app, id).await;
                assert_eq!(status, StatusCode::OK, "{sold}");
            }
            switch.0.store(true, std::sync::atomic::Ordering::SeqCst);
            let worker = app.modules().worker(16).unwrap().blocked_delay(std::time::Duration::ZERO);
            worker.run_once().await.unwrap();
            let expected = if model == "marketplace" { "inactive" } else { "active" };
            for id in [&seller, &second, &other] {
                assert_eq!(status_of(&app, id).await, expected, "{model}");
            }
            assert_eq!(status_of(&app, &own).await, "active", "{model}");
            let changes = || async {
                use autoxide_kernel::db::Queries as _;
                let sql =
                    "SELECT id FROM catalog_events WHERE name = 'catalog.product_status_changed'";
                autoxide_testkit::all_tenants(app.database())
                    .read()
                    .sql(sql)
                    .all::<(uuid::Uuid,)>()
                    .await
                    .unwrap()
                    .len()
            };
            // Mở bán bốn lần, cộng ba lần dừng trên sàn.
            let before = changes().await;
            assert_eq!(before, if model == "marketplace" { 7 } else { 4 }, "{model}");
            // Lượt quét sau (như event đến lại): không còn gì để đổi.
            worker.run_once().await.unwrap();
            assert_eq!(changes().await, before, "{model}");
        })
        .await
        .unwrap();
    }
}
