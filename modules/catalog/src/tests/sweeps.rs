//! Job quét mọi khách của `catalog` (G21 theo sau G20 B5b): mở đúng khách của từng dòng, đọc bản vừa commit; luật ghi
//! của lệnh tạo nháp từ ảnh; quy tắc làm tròn là dữ liệu của cả khách.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::OrgTree;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::public::drain;
use super::{app, app_with, call};
use crate::entity::recommend::sold_product::SoldProductRow;

#[derive(serde::Serialize)]
struct RefreshSalesNow;

impl autoxide_kernel::job::Job for RefreshSalesNow {
    const KIND: &'static str = crate::recommend::REFRESH_SALES;
}

/// Dòng bán quá cửa sổ ở khách `tenant`.
fn old_sale(tenant: &autoxide_kernel::tenancy::TenantContext) -> SoldProductRow {
    SoldProductRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        order_id: Uuid::now_v7(),
        product_id: Uuid::now_v7(),
        quantity: 1,
        completed_at: Timestamp::now() - Duration::from_days(crate::recommend::WINDOW_DAYS + 5),
    }
}

/// Xếp job bỏ dòng bán cũ trên database của `app` rồi chạy hết hàng đợi.
async fn refresh_sales(app: &autoxide_testkit::TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    autoxide_kernel::job::JobQueue::new("catalog")
        .enqueue_database(&write, &RefreshSalesNow, Default::default())
        .await
        .unwrap();
    write.commit().await.unwrap();
    drain(app).await;
}

async fn sales_left(tenant: &autoxide_kernel::tenancy::TenantContext) -> i64 {
    tenant.db().read_latest().find::<SoldProductRow>().count().await.unwrap()
}

/// Dòng bán cũ của khách `other`: job bỏ nó ở khách `other` (mở đúng khách của dòng).
#[tokio::test]
async fn job_quet_mo_dung_khach_cua_dong() {
    TestDatabase::run(async |test| {
        let (app, _) = app_with(test, |builder| builder.tenant("other")).await;
        let other = app.tenant("other").await.unwrap();
        assert_ne!(other.id(), app.default_tenant().id());
        let write = other.db().begin_write().await.unwrap();
        write.insert(old_sale(&other)).exec().await.unwrap();
        write.commit().await.unwrap();
        refresh_sales(&app).await;
        assert_eq!(sales_left(&other).await, 0);
    })
    .await
    .unwrap();
}

/// Job đọc bản vừa commit: dòng bán cũ ghi sau khi bản sao đọc đứng yên vẫn được bỏ.
#[tokio::test]
async fn job_quet_thay_dong_moi_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(old_sale(&tenant)).exec().await.unwrap();
        write.commit().await.unwrap();
        refresh_sales(&app).await;
        assert_eq!(sales_left(&tenant).await, 0);
    })
    .await
    .unwrap();
}

/// Tạo nháp từ ảnh là lệnh ghi: nút đang khoá thì `org_frozen`, kể cả khi không nêu `org_id` (nút mặc định).
#[tokio::test]
async fn nhap_tu_anh_o_nut_dang_khoa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, tree) = super::from_images::shop_for_test(test).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        for org in [None, Some(tree.a.as_uuid())] {
            let mut body = json!({"media_ids": [super::from_images::PHOTO], "locale": "vi",
                                  "tax_category": "vat.standard"});
            if let Some(org) = org {
                body["org_id"] = json!(org);
            }
            let (status, problem) =
                call(&app, "POST", "/products/from-images", "store_a", Some(body)).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{org:?}"
            );
        }
    })
    .await
    .unwrap();
}

/// Quy tắc làm tròn thuộc cả khách: người chỉ có quyền ở một cửa hàng không tạo được, nhưng vẫn xem được để chọn.
#[tokio::test]
async fn quy_tac_lam_tron_can_quyen_o_goc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = json!({"name": "Tròn nghìn", "step_minor": 1000, "mode": "nearest"});
        let (status, problem) =
            call(&app, "POST", "/rounding-rules", "store_a", Some(body.clone())).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope"))
        );
        let (status, made) = call(&app, "POST", "/rounding-rules", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, listed) = call(&app, "GET", "/rounding-rules", "store_a", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"].as_array().map(Vec::len), Some(1));
    })
    .await
    .unwrap();
}

/// Lần kiểm lại trong transaction ghi của nháp từ ảnh: kiểm sớm đọc bản sao (còn thấy nút mở), nút bị khoá ngay sau
/// đó — transaction ghi thấy bản mới nhất và trả `org_frozen`, không tạo nháp.
#[tokio::test]
async fn nhap_tu_anh_kiem_lai_trong_transaction() {
    TestDatabase::run(async |test| {
        let (app, tree) = super::from_images::shop_for_test(test).await;
        test.freeze_reads(app.database()).await.unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let body = json!({"media_ids": [super::from_images::PHOTO], "locale": "vi",
                          "tax_category": "vat.standard", "org_id": tree.a.as_uuid()});
        let (status, problem) =
            call(&app, "POST", "/products/from-images", "store_a", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{problem}"
        );
        let drafts = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<crate::entity::image_draft::ImageDraftRow>()
            .count()
            .await
            .unwrap();
        assert_eq!(drafts, 0);
    })
    .await
    .unwrap();
}

/// Lần kiểm sớm của nháp từ ảnh chạy trước khi tra ảnh / danh mục: ở nút đang khoá, ảnh không có trong thư viện vẫn
/// nhận `org_frozen` (không phải 422 liệt kê ảnh nào thiếu).
#[tokio::test]
async fn nhap_tu_anh_kiem_som_truoc_khi_tra_anh() {
    TestDatabase::run(async |test| {
        let (app, tree) = super::from_images::shop_for_test(test).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, DEFAULT_TENANT, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let body = json!({"media_ids": [Uuid::now_v7()], "locale": "vi",
                          "tax_category": "vat.standard", "org_id": tree.a.as_uuid()});
        let (status, problem) =
            call(&app, "POST", "/products/from-images", "store_a", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{problem}"
        );
    })
    .await
    .unwrap();
}
