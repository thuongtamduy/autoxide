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

/// Service như module thật dựng lúc khởi động (cửa xuyên khách từ manifest thật).
fn reporting(app: &TestApp) -> Reporting {
    service(app)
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

/// Số liệu sẽ dời đọc bản đã commit mới nhất: số liệu đẩy vào kho cũ sau khi bản sao đọc ngừng theo kịp (đóng băng)
/// vẫn đi theo khách sang kho mới, không ở lại kho cũ.
#[tokio::test]
async fn doi_kho_doc_ban_moi_nhat_khi_ban_sao_tre() {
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
        let reporting = reporting(&app);
        sales.sell(&a, None, Money::new(1000, Currency::VND)).await;
        settle(&app, &reporting).await;
        test.freeze_reads(app.database()).await.unwrap();
        sales.sell(&a, None, Money::new(2000, Currency::VND)).await;
        settle(&app, &reporting).await;
        let latest = |root: &TenantContext| {
            let root = root.clone();
            async move { root.db().read_latest().find::<FactRow>().all().await.unwrap() }
        };
        assert_eq!(latest(&a).await.len(), 4);

        assert_eq!(reporting.rehome(&b, &merge(&a, &b)).await.unwrap(), 4);
        assert!(latest(&a).await.is_empty());
        assert_eq!(latest(&b).await.len(), 4);
    })
    .await
    .unwrap();
}

/// Lượt tách: nhánh đi theo khách mới đọc trong transaction ghi nhật ký (bản mới nhất). Cây của khách nhận ghi sau khi bản
/// sao đọc ngừng theo kịp vẫn chọn đúng số liệu của nhánh để dời.
#[tokio::test]
async fn tach_doc_cay_nut_ban_moi_nhat_khi_ban_sao_tre() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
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
        let reporting = reporting(&app);
        let (branch, shop) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        sales.sell(&a, Some(shop), Money::new(1000, Currency::VND)).await;
        sales.sell(&a, None, Money::new(5, Currency::VND)).await;
        settle(&app, &reporting).await;
        test.freeze_reads(app.database()).await.unwrap();
        // Cây của khách nhận (nhánh `branch` > `shop`) ghi sau khi bản sao đọc đã đóng băng.
        let write = autoxide_testkit::all_tenants(b.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, b.id()).await.unwrap();
        OrgTree::insert(&write, b.id(), branch, root, 8).await.unwrap();
        OrgTree::insert(&write, b.id(), shop, branch, 8).await.unwrap();
        write.commit().await.unwrap();
        let split: Rehome = serde_json::from_value(json!({
            "relocation_id": Uuid::now_v7(),
            "kind": "split",
            "source_tenant_id": a.id().as_uuid(),
            "target_tenant_id": b.id().as_uuid(),
            "org_id": branch.as_uuid(),
            "from_root": a.id().as_uuid(),
            "to_root": b.id().as_uuid(),
        }))
        .unwrap();
        assert_eq!(reporting.rehome(&b, &split).await.unwrap(), 2);
        let left = a.db().read_latest().find::<FactRow>().all().await.unwrap();
        assert_eq!(left.len(), 2, "the facts outside the branch stay");
        assert!(left.iter().all(|fact| fact.org_id != shop.as_uuid()));
    })
    .await
    .unwrap();
}

/// Chạy lại một lượt dời kho (job thử lại) dùng lại dòng nhật ký của lượt đó: một dòng cho mỗi lượt, `done` khi xong.
#[tokio::test]
async fn chay_lai_luot_doi_kho_mot_dong_nhat_ky() {
    use crate::entity::RehomeRow;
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
        let reporting = reporting(&app);
        sales.sell(&a, None, Money::new(1000, Currency::VND)).await;
        settle(&app, &reporting).await;
        let run = merge(&a, &b);
        assert_eq!(reporting.rehome(&b, &run).await.unwrap(), 2);
        assert_eq!(reporting.rehome(&b, &run).await.unwrap(), 0);
        let logs = b.db().read_latest().find::<RehomeRow>().all().await.unwrap();
        assert_eq!(logs.len(), 1, "{logs:?}");
        assert_eq!((logs[0].status.as_str(), logs[0].moved_facts), ("done", 2));
    })
    .await
    .unwrap();
}
