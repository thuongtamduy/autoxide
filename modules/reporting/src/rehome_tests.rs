//! Dời kho báo cáo (`rehome`) chịu được lần chạy cũ dở dang và không bao giờ xoá ở kho cũ khi kho mới chưa đủ —
//! cả hai đường (hai kho cùng database, hai kho hai database), trên SQLite và Postgres.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use crate::entity::{DimensionRow, FactRow};
use crate::rehome::Rehome;
use crate::service::Reporting;
use crate::test_support::{Sales, service, settle};

/// Lượt gộp khách gốc `from` vào khách gốc `to` (khách nguồn mới là `to`).
fn merge(from: &TenantContext, to: &TenantContext) -> Rehome {
    serde_json::from_value(json!({
        "relocation_id": Uuid::now_v7(),
        "kind": "merge",
        "source_tenant_id": from.id().as_uuid(),
        "target_tenant_id": to.id().as_uuid(),
        "org_id": null,
        "from_root": from.id().as_uuid(),
        "to_root": to.id().as_uuid(),
    }))
    .unwrap()
}

/// Service như module thật dựng lúc khởi động: có handle control-plane để dời giữa hai kho cùng database.
fn reporting(app: &TestApp) -> Reporting {
    let mut reporting = service(app);
    reporting.control = Some(autoxide_testkit::control_plane(app.database(), "reporting"));
    reporting
}

/// Số liệu ở kho của khách gốc `root`.
async fn facts(root: &TenantContext) -> Vec<FactRow> {
    root.db().read().find::<FactRow>().order_asc(FactRow::ID).all().await.unwrap()
}

#[tokio::test]
async fn cung_database_chay_lai_khi_kho_moi_da_co_chieu() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .module(sales.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        assert_eq!(a.placement(), b.placement());
        let reporting = reporting(&app);
        sales.sell(&a, None, Money::new(1000, Currency::VND)).await;
        settle(&app, &reporting).await;
        let before = facts(&a).await;
        assert_eq!(before.len(), 2);
        // Một lần chạy cũ đã kịp ghi chiều của một số liệu vào kho của `b` rồi chết.
        let with_dimension = before.iter().find(|fact| fact.dimensions != "{}").unwrap();
        let tx = b.db().begin_write().await.unwrap();
        let leftover = DimensionRow {
            tenant_id: TenantKey::from(b.id()),
            fact_id: with_dimension.id,
            name: "channel".to_owned(),
            value: "web".to_owned(),
        };
        tx.insert(leftover).exec().await.unwrap();
        tx.commit().await.unwrap();

        let moved = reporting.rehome(&b, &merge(&a, &b)).await.unwrap();
        assert_eq!(moved, 2);
        assert!(facts(&a).await.is_empty());
        let after = facts(&b).await;
        assert_eq!(
            after.iter().map(|fact| fact.id).collect::<Vec<_>>(),
            before.iter().map(|fact| fact.id).collect::<Vec<_>>()
        );
        assert!(after.iter().all(|fact| fact.source_tenant_id == b.id().as_uuid()));
        let dimensions = b.db().read().find::<DimensionRow>().count().await.unwrap();
        assert_eq!(dimensions, 1, "the leftover dimension is kept once");
        // Chạy lại lượt đó: không còn gì để dời, không hỏng.
        assert_eq!(reporting.rehome(&b, &merge(&a, &b)).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_database_khong_xoa_kho_cu_khi_kho_moi_thieu() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant_dedicated("b")
            .module(sales.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        assert_ne!(a.placement(), b.placement());
        let reporting = reporting(&app);
        sales.sell(&a, None, Money::new(1000, Currency::VND)).await;
        settle(&app, &reporting).await;
        let before = facts(&a).await;
        assert_eq!(before.len(), 2);
        // Database của `b` đã có một dòng cùng `id` (của khách khác): bản chèn của số liệu đó bị bỏ qua.
        let clash = FactRow {
            tenant_id: TenantKey::from(autoxide_kernel::tenancy::TenantId::from_uuid(
                Uuid::now_v7(),
            )),
            received_at: Timestamp::now(),
            ..before[0].clone()
        };
        let everyone = autoxide_testkit::all_tenants(b.database());
        let tx = everyone.begin_write().await.unwrap();
        tx.insert(clash).exec().await.unwrap();
        tx.commit().await.unwrap();

        let error = reporting.rehome(&b, &merge(&a, &b)).await.unwrap_err();
        assert!(error.to_string().contains("old store is kept"), "{error:?}");
        // Kho cũ giữ nguyên: không mất số liệu nào.
        assert_eq!(facts(&a).await, before);
    })
    .await
    .unwrap();
}
