//! Bốn job quét mọi khách còn lại của `catalog` (người bán chưa định danh, file nhập / xuất cũ, giá theo lịch, mức
//! sẵn sàng theo ngày): mỗi job mở đúng khách của từng dòng (khách `other`, không phải khách nền tảng) và đọc bản vừa
//! commit (dòng ghi sau khi bản sao đọc đứng yên vẫn được xử lý).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_compliance::api::{Activity, KycGate, KycSession, KycStatus, Subject};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::identity::PartyType;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestAppBuilder, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::{ALL, app_with, call, product_body};
use crate::entity::price::PriceRow;
use crate::entity::product::ProductRow;
use crate::entity::product_document::ProductDocumentRow;
use crate::entity::transfer::TransferRow;

macro_rules! job {
    ($name:ident, $kind:expr) => {
        #[derive(serde::Serialize)]
        struct $name {
            any_hour: bool,
        }
        impl autoxide_kernel::job::Job for $name {
            const KIND: &'static str = $kind;
        }
    };
}
job!(KycSweep, crate::seller_pause::SELLER_KYC_SWEEP);
job!(TransferCleanup, crate::transfers::CLEANUP);
job!(ScheduledPrices, crate::storefront::SCHEDULED_PRICES);
job!(RefreshDocuments, crate::rules_pack::REFRESH_DOCUMENTS);

/// Xếp `job` trên database của `app` rồi chạy hết hàng đợi.
async fn run(app: &TestApp, job: &impl autoxide_kernel::job::Job) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    autoxide_kernel::job::JobQueue::new("catalog")
        .enqueue_database(&write, job, Default::default())
        .await
        .unwrap();
    write.commit().await.unwrap();
    super::public::drain(app).await;
}

/// `KycGate` giả: bật thì mọi người bán bị coi là chưa định danh.
#[derive(Default)]
struct Switch(AtomicBool);

#[autoxide_kernel::async_trait]
impl KycGate for Switch {
    async fn require_verified(
        &self,
        _: TenantId,
        _: Subject,
        activity: Activity,
    ) -> Result<(), Error> {
        if self.0.load(Ordering::SeqCst) {
            return Err(autoxide_compliance::api::testing::kyc_required(activity));
        }
        Ok(())
    }
    async fn status(&self, _: TenantId, _: Subject) -> Result<KycStatus, Error> {
        Err(Error::internal("not used in this test"))
    }
    async fn start(
        &self,
        _: TenantId,
        _: Subject,
        _: PartyType,
        _: Option<String>,
    ) -> Result<KycSession, Error> {
        Err(Error::internal("not used in this test"))
    }
}

/// App có khách thứ hai `other` (người dùng `o_boss` có mọi quyền ở đó; cây gốc → cửa hàng), `KycGate` giả và kho
/// file trong bộ nhớ. Trả app, khách `other` và cửa hàng của nó.
async fn two_tenants(test: &TestDatabase, gate: Arc<Switch>) -> (TestApp, TenantContext, OrgId) {
    let gate: Arc<dyn KycGate> = gate;
    let storage: Arc<dyn Storage> = Arc::new(MemoryStorage::new());
    let (app, _) = app_with(test, move |builder: TestAppBuilder<'_>| {
        builder.tenant("other").user_in("other", "o_boss", 9, &ALL).provide(gate).provide(storage)
    })
    .await;
    let other = app.tenant("other").await.unwrap();
    let shop = OrgId::from_uuid(Uuid::now_v7());
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, other.id()).await.unwrap();
    OrgTree::insert(&write, other.id(), shop, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, other, shop)
}

/// Sản phẩm đang bán của khách `other` ở nút `org` (tạo và mở bán bằng `o_boss`).
async fn product_on_sale(app: &TestApp, org: OrgId, sku: &str) -> Uuid {
    let (status, made) =
        call(app, "POST", "/products", "o_boss", Some(product_body(org, sku, sku))).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["data"]["id"].as_str().unwrap().to_owned();
    let body = Some(json!({"status": "active"}));
    let (status, sold) = call(app, "POST", &format!("/products/{id}/status"), "o_boss", body).await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    id.parse().unwrap()
}

async fn product(tenant: &TenantContext, id: Uuid) -> ProductRow {
    let read = tenant.db().read_latest();
    read.find::<ProductRow>().filter(ProductRow::ID.eq(id)).one().await.unwrap().unwrap()
}

/// Đặt `kernel.business_model` của khách `tenant` là sàn.
async fn marketplace(app: &TestApp, tenant: TenantId) {
    let sql = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_by, updated_at) \
               VALUES (:tenant_id, 'kernel.business_model', :value, FALSE, NULL, :at)";
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .sql(sql)
        .bind("tenant_id", tenant.as_uuid())
        .bind("value", "marketplace".to_owned())
        .bind("at", Timestamp::now())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Sàn là khách `other`: job dừng hàng của người bán chưa định danh ở khách `other`. `frozen`: bản sao đọc đứng yên
/// trước khi có hàng.
async fn seller_kyc(test: &TestDatabase, frozen: bool) {
    let gate = Arc::new(Switch::default());
    let (app, other, shop) = two_tenants(test, gate.clone()).await;
    marketplace(&app, other.id()).await;
    let id = product_on_sale(&app, shop, "K-1").await;
    if frozen {
        // Bản sao đọc đứng yên lúc hàng còn nháp; hàng được mở bán sau đó (ghi thẳng).
        let write = other.db().begin_write().await.unwrap();
        write
            .update::<ProductRow>()
            .set(ProductRow::STATUS, "draft".to_owned())
            .filter(ProductRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        test.freeze_reads(app.database()).await.unwrap();
        let write = other.db().begin_write().await.unwrap();
        write
            .update::<ProductRow>()
            .set(ProductRow::STATUS, "active".to_owned())
            .filter(ProductRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
    }
    gate.0.store(true, Ordering::SeqCst);
    run(&app, &KycSweep { any_hour: true }).await;
    assert_eq!(product(&other, id).await.status, "inactive", "frozen: {frozen}");
}

#[tokio::test]
async fn kyc_san_o_khach_khac() {
    TestDatabase::run(async |test| seller_kyc(test, false).await).await.unwrap();
}

#[tokio::test]
async fn kyc_ban_sao_tre() {
    TestDatabase::run(async |test| seller_kyc(test, true).await).await.unwrap();
}

/// File nhập / xuất quá hạn của khách `other` được xoá và dòng của nó bỏ `file_key` ở khách `other`.
async fn transfers(test: &TestDatabase, frozen: bool) {
    let (app, other, _) = two_tenants(test, Arc::default()).await;
    if frozen {
        test.freeze_reads(app.database()).await.unwrap();
    }
    let row = TransferRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(other.id()),
        kind: "export".to_owned(),
        status: "succeeded".to_owned(),
        org_id: None,
        file_key: Some("catalog/transfers/old.csv".to_owned()),
        total_rows: 0,
        ok_rows: 0,
        errors: "[]".to_owned(),
        created_by: None,
        created_at: Timestamp::now() - Duration::from_days(30),
        finished_at: None,
    };
    let write = other.db().begin_write().await.unwrap();
    write.insert(row.clone()).exec().await.unwrap();
    write.commit().await.unwrap();
    run(&app, &TransferCleanup { any_hour: true }).await;
    let read = other.db().read_latest();
    let stored = read.find::<TransferRow>().filter(TransferRow::ID.eq(row.id)).one().await;
    assert_eq!(stored.unwrap().unwrap().file_key, None, "frozen: {frozen}");
}

#[tokio::test]
async fn file_cu_o_khach_khac() {
    TestDatabase::run(async |test| transfers(test, false).await).await.unwrap();
}

#[tokio::test]
async fn file_cu_ban_sao_tre() {
    TestDatabase::run(async |test| transfers(test, true).await).await.unwrap();
}

/// Giá vừa bắt đầu của khách `other`: event `catalog.price_effective` ghi ở khách `other`.
async fn scheduled_prices(test: &TestDatabase, frozen: bool) {
    let (app, other, _) = two_tenants(test, Arc::default()).await;
    if frozen {
        test.freeze_reads(app.database()).await.unwrap();
    }
    let row = PriceRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(other.id()),
        price_list_id: Uuid::now_v7(),
        variant_id: Uuid::now_v7(),
        amount_minor: 100_000,
        amount_currency: "VND".to_owned(),
        compare_at_minor: None,
        valid_from: Timestamp::now() - Duration::from_secs(30),
        valid_to: None,
        source: "manual".to_owned(),
        reference: None,
        reference_fingerprint: None,
        created_by: None,
        created_at: Timestamp::now(),
    };
    let write = other.db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
    run(&app, &ScheduledPrices { any_hour: true }).await;
    let events: Vec<(Uuid,)> = autoxide_testkit::all_tenants(app.database())
        .read_latest()
        .sql("SELECT tenant_id FROM catalog_events WHERE name = :name")
        .bind("name", crate::api::events::PRICE_EFFECTIVE.to_owned())
        .all()
        .await
        .unwrap();
    // Lịch của job cũng tới hạn khi worker chạy: có thể hai lượt, mọi event đều ở khách `other`.
    assert!(!events.is_empty(), "frozen: {frozen}");
    assert!(events.iter().all(|(tenant,)| *tenant == other.id().as_uuid()), "frozen: {frozen}");
}

#[tokio::test]
async fn gia_theo_lich_o_khach_khac() {
    TestDatabase::run(async |test| scheduled_prices(test, false).await).await.unwrap();
}

#[tokio::test]
async fn gia_theo_lich_ban_sao_tre() {
    TestDatabase::run(async |test| scheduled_prices(test, true).await).await.unwrap();
}

/// Sản phẩm có giấy tờ của khách `other`: job hằng ngày tính lại mức sẵn sàng ở khách `other` (giá trị lưu bị làm
/// sai được sửa về giá trị tính ra).
async fn readiness(test: &TestDatabase, frozen: bool) {
    let (app, other, shop) = two_tenants(test, Arc::default()).await;
    let id = product_on_sale(&app, shop, "D-1").await;
    let expected = product(&other, id).await.readiness;
    if frozen {
        test.freeze_reads(app.database()).await.unwrap();
    }
    let document = ProductDocumentRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(other.id()),
        product_id: id,
        org_id: shop.as_uuid(),
        document_type: "certificate".to_owned(),
        number: "GCN-1".to_owned(),
        issued_by: "Sở Y tế".to_owned(),
        issued_on: Timestamp::now().date_utc(),
        expires_on: None,
        file_key: None,
        created_at: Timestamp::now(),
    };
    let write = other.db().begin_write().await.unwrap();
    write.insert(document).exec().await.unwrap();
    write
        .update::<ProductRow>()
        .set(ProductRow::READINESS, "stale".to_owned())
        .filter(ProductRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    run(&app, &RefreshDocuments { any_hour: true }).await;
    assert_eq!(product(&other, id).await.readiness, expected, "frozen: {frozen}");
}

#[tokio::test]
async fn san_sang_o_khach_khac() {
    TestDatabase::run(async |test| readiness(test, false).await).await.unwrap();
}

#[tokio::test]
async fn san_sang_ban_sao_tre() {
    TestDatabase::run(async |test| readiness(test, true).await).await.unwrap();
}

/// Mở bán sản phẩm vừa tạo khi bản sao đọc còn trễ: cổng mở bán đọc bản vừa commit, không trả 404.
#[tokio::test]
async fn mo_ban_san_pham_vua_tao_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (app, _) = super::app(test).await;
        // Sàn: cổng mở bán đọc sản phẩm (hàng của chính sàn ở nút gốc không cần định danh người bán).
        marketplace(&app, app.default_tenant().id()).await;
        test.freeze_reads(app.database()).await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
        let body = Some(product_body(root, "F-1", "Hàng mới"));
        let (status, made) = call(&app, "POST", "/products", "boss", body).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["data"]["id"].as_str().unwrap();
        let body = Some(json!({"status": "active"}));
        let (status, sold) =
            call(&app, "POST", &format!("/products/{id}/status"), "boss", body).await;
        assert_eq!(status, StatusCode::OK, "{sold}");
        assert_eq!(sold["data"]["status"], "active");
    })
    .await
    .unwrap();
}
