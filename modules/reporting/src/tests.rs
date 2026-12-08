//! Test đường đi của số liệu (rút → đẩy → kho của cây), trên cả SQLite và Postgres: cha ở database
//! chính, con ở database khác (testkit cấp hai database trống cùng loại).

use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Delivered;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::report::Fact;
use autoxide_organizations::api::{EffectiveSetting, OrgDirectory, Unit};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::config::ReportingConfig;
use crate::entity::{DailyRow, FactRow, LocalFactRow};
use crate::service::{Reporting, SummaryQuery};
use crate::test_support::{SALES_AMOUNT, Sales, service, settle, tree};

fn vnd(minor: i64) -> Money {
    Money::new(minor, Currency::VND)
}

/// Tổng tiền (tiền `currency`) của `sales.amount` mà người `principal` ở khách `viewer` thấy.
async fn total(service: &Reporting, viewer: &TenantContext, principal: &Principal) -> i64 {
    let mut query = SummaryQuery::default();
    query.filter.kind = Some(SALES_AMOUNT.kind.to_owned());
    let summary = service.summary(viewer, principal, &query).await.unwrap();
    summary.totals.by_currency.iter().map(|total| total.amount_minor).sum()
}

fn boss() -> Principal {
    Principal::new(uuid::Uuid::now_v7(), ["reporting.read".to_owned()])
}

async fn local_count(tenant: &TenantContext) -> u64 {
    locals(tenant).await.len() as u64
}

/// Số liệu cục bộ của khách `tenant`.
async fn locals(tenant: &TenantContext) -> Vec<LocalFactRow> {
    tenant.db().read().find::<LocalFactRow>().order_asc(LocalFactRow::ID).all().await.unwrap()
}

/// Số liệu ở kho của khách gốc `root`.
async fn facts(root: &TenantContext) -> Vec<FactRow> {
    root.db().read().find::<FactRow>().all().await.unwrap()
}

/// Tổng theo ngày ở kho của khách gốc `root`.
async fn dailies(root: &TenantContext) -> Vec<DailyRow> {
    root.db().read().find::<DailyRow>().all().await.unwrap()
}

#[tokio::test]
async fn fact_extracted_once_on_redelivery() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        sales.sell(&parent, None, vnd(1000)).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        // Một event, hai số liệu (tiền, số lần).
        assert_eq!(local_count(&parent).await, 2);
        // Giao lại đúng event đó (bộ phát giao ít nhất một lần): không thêm dòng nào.
        let row = locals(&parent).await.remove(0);
        let event = Delivered::new(
            parent.clone(),
            "sales",
            "sales.sold",
            json!({"amount": vnd(1000), "channel": "web"}),
        )
        .id(row.source_event_id);
        let source = crate::test_support::sources().remove(0);
        let reporting = service(&app);
        reporting.record_local(&parent, event.id, source.extract(&event).unwrap()).await.unwrap();
        assert_eq!(local_count(&parent).await, 2);
        // Số liệu không nêu nút thì thuộc nút gốc của khách.
        assert_eq!(row.org_id, parent.id().as_uuid());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn forward_is_idempotent_after_crash() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let (parent, shop_a) =
            (app.tenant("parent").await.unwrap(), app.tenant("shop-a").await.unwrap());
        let reporting = service(&app);
        sales.sell(&shop_a, None, vnd(700)).await;
        sales.sell(&parent, None, vnd(300)).await;
        settle(&app, &reporting).await;
        assert_eq!(total(&reporting, &parent, &boss()).await, 1000);
        // "Chết" sau khi kho đã nhận mà trước khi nguồn đặt `forwarded_at`: như đẩy lại mọi dòng.
        let manager = Principal::new(uuid::Uuid::now_v7(), ["reporting.manage".to_owned()]);
        let requeued =
            reporting.rebuild(&parent, &manager, Some(shop_a.id().as_uuid())).await.unwrap();
        assert_eq!(requeued, 2);
        settle(&app, &reporting).await;
        assert_eq!(total(&reporting, &parent, &boss()).await, 1000, "counted once");
        assert_eq!(facts(&parent).await.len(), 4);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn forward_survives_root_maintenance() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let (parent, shop_a) =
            (app.tenant("parent").await.unwrap(), app.tenant("shop-a").await.unwrap());
        let reporting = service(&app);
        let status = |status: &'static str| {
            let control = app.database().clone();
            let id = parent.id();
            let registry = app.registry().clone();
            async move {
                let all = autoxide_testkit::all_tenants(&control);
                let tx = all.begin_write().await.unwrap();
                tx.sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
                    .bind("status", status.to_owned())
                    .bind("id", id.as_uuid())
                    .execute()
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                registry.invalidate(id);
            }
        };
        status("maintenance").await;
        sales.sell(&shop_a, None, vnd(500)).await;
        settle(&app, &reporting).await;
        // Kho của cây đang bảo trì: số liệu chờ ở database của con, không mất.
        let pending =
            locals(&shop_a).await.into_iter().filter(|row| row.forwarded_at.is_none()).count();
        assert_eq!(pending, 2);
        let mut query = SummaryQuery::default();
        query.filter.kind = Some(SALES_AMOUNT.kind.to_owned());
        let error = reporting.summary(&parent, &boss(), &query).await.unwrap_err();
        assert_eq!(error.code(), "reporting.store_unavailable");
        status("active").await;
        let parent = app.tenant("parent").await.unwrap();
        settle(&app, &reporting).await;
        assert_eq!(total(&reporting, &parent, &boss()).await, 500);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn child_on_other_database_appears_within_forward_interval() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales)
            .user_in("parent", "boss", 1, &["reporting.read"])
            .build()
            .await
            .unwrap();
        let (parent, shop_a) =
            (app.tenant("parent").await.unwrap(), app.tenant("shop-a").await.unwrap());
        assert_ne!(parent.placement(), shop_a.placement(), "the child has its own database");
        sales.sell(&shop_a, None, vnd(1200)).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        // Lịch `reporting.forward` của worker (mỗi database một job) đưa số liệu lên kho của cha.
        let worker = app.modules().worker(4).unwrap();
        worker.run_once().await.unwrap();
        let response = app
            .get(&format!(
                "/api/v1/reporting/summary?kind=sales.amount&group_by=tenant&tenant_ids={}",
                shop_a.id()
            ))
            .token("boss")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), 200, "{}", response.text());
        let body = response.json();
        assert_eq!(body["data"]["groups"][0]["key"], shop_a.id().to_string());
        assert_eq!(body["data"]["totals"]["by_currency"][0]["amount"], "1200");
        assert_eq!(body["data"]["totals"]["by_currency"][0]["currency"], "VND");
        // Kho nằm ở database của khách gốc, không ở database của con.
        // Kho nằm ở database của khách gốc: database của con không có dòng `reporting_facts` nào, của bất kỳ khách
        // nào (kể cả dòng ghi nhầm mang `tenant_id` của gốc).
        let everyone = autoxide_testkit::all_tenants(shop_a.database());
        assert_eq!(everyone.read().find::<FactRow>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn daily_rollup_equals_sum_of_facts() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales)
            .child_tenant("shop-c", "parent", true)
            .child_tenant("shop-d", "shop-a", false)
            .build()
            .await
            .unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let mut shops = Vec::new();
        for slug in ["shop-a", "shop-b", "shop-c", "shop-d"] {
            shops.push(app.tenant(slug).await.unwrap());
        }
        let reporting = Arc::new(service(&app));
        // 200 số liệu ghi đồng thời từ 4 khách con (hai database riêng, hai chung với cha).
        let writes = (0..200i64).map(|index| {
            let reporting = reporting.clone();
            let shop = shops[usize::try_from(index % 4).unwrap()].clone();
            async move {
                let fact = Fact::new(SALES_AMOUNT.kind, Timestamp::now())
                    .amount(vnd(index + 1))
                    .dimension("channel", "web");
                reporting.record_local(&shop, uuid::Uuid::now_v7(), vec![fact]).await
            }
        });
        for result in futures_util::future::join_all(writes).await {
            result.unwrap();
        }
        // Hai lần đẩy chạy cùng lúc trên mỗi database vẫn không đếm hai lần.
        for (_, _, database) in app.registry().databases().await.unwrap() {
            let (a, b) = tokio::join!(
                reporting.forward_database(autoxide_testkit::all_tenants(&database)),
                reporting.forward_database(autoxide_testkit::all_tenants(&database))
            );
            a.unwrap();
            b.unwrap();
        }
        let expected: i64 = (1..=200).sum();
        assert_eq!(total(&reporting, &parent, &boss()).await, expected);
        let rows = dailies(&parent).await;
        assert_eq!(rows.iter().map(|row| row.amount_minor).sum::<i64>(), expected);
        assert_eq!(rows.iter().map(|row| row.fact_count).sum::<i64>(), 200);
        let facts = facts(&parent).await;
        assert_eq!(facts.iter().filter_map(|row| row.amount_minor).sum::<i64>(), expected);
    })
    .await
    .unwrap();
}

/// Cây tổ chức giả: mọi nút đặt múi giờ Việt Nam.
struct VietnamTime;

#[autoxide_kernel::async_trait]
impl OrgDirectory for VietnamTime {
    async fn unit(&self, _: &TenantContext, _: OrgId) -> Result<Option<Unit>, Error> {
        Ok(None)
    }
    async fn root(&self, _: &TenantContext) -> Result<Unit, Error> {
        Err(Error::internal("not used"))
    }
    async fn ancestors(&self, _: &TenantContext, _: OrgId) -> Result<Vec<Unit>, Error> {
        Ok(Vec::new())
    }
    async fn is_within(&self, _: &TenantContext, _: OrgId, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn setting(
        &self,
        _: &TenantContext,
        id: OrgId,
        key: &str,
    ) -> Result<Option<EffectiveSetting>, Error> {
        Ok(Some(EffectiveSetting::new(key, Some(json!("Asia/Ho_Chi_Minh")), Some(id), false)))
    }
}

#[tokio::test]
async fn local_day_uses_org_timezone() {
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let shop = app.tenant("shop-a").await.unwrap();
        let sources = vec![("sales", crate::test_support::sources().remove(0))];
        let reporting = Reporting::new(
            app.tenant_directory(&crate::test_support::manifest()),
            Some(Arc::new(VietnamTime)),
            None,
            &sources,
            ReportingConfig::default(),
        );
        let at = |text: &str| Timestamp::parse_rfc3339(text).unwrap();
        // 23:30 ngày 31/10 và 00:30 ngày 1/11 giờ Việt Nam (UTC+7).
        for (moment, amount) in [("2026-10-31T16:30:00Z", 1), ("2026-10-31T17:30:00Z", 2)] {
            let fact = Fact::new(SALES_AMOUNT.kind, at(moment)).amount(vnd(amount));
            reporting.record_local(&shop, uuid::Uuid::now_v7(), vec![fact]).await.unwrap();
        }
        let rows = locals(&shop).await;
        let day = |amount: i64| {
            rows.iter().find(|row| row.amount_minor == Some(amount)).unwrap().local_day
        };
        assert_eq!(day(1), Date::new(2026, 10, 31).unwrap());
        assert_eq!(day(2), Date::new(2026, 11, 1).unwrap());
    })
    .await
    .unwrap();
}

/// Một module khai cùng một loại (giống hệt) ở hai event: `kinds` của service (và `GET /kinds`) chỉ có một dòng
/// cho loại đó.
#[tokio::test]
async fn loai_khai_giong_het_o_hai_event_chi_mot_dong() {
    use autoxide_kernel::unstable::report::FactSource;
    fn none(_: &Delivered) -> Result<Vec<Fact>, Error> {
        Ok(Vec::new())
    }
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let sources = vec![
            ("sales", FactSource::new("sales.sold", vec![SALES_AMOUNT], none)),
            ("sales", FactSource::new("sales.refunded", vec![SALES_AMOUNT], none)),
        ];
        let reporting = Reporting::new(
            app.tenant_directory(&crate::test_support::manifest()),
            None,
            None,
            &sources,
            ReportingConfig::default(),
        );
        let kinds: Vec<&str> = reporting.kinds().iter().map(|info| info.kind.kind).collect();
        assert_eq!(kinds, [SALES_AMOUNT.kind]);
    })
    .await
    .unwrap();
}

/// Job đẩy số liệu chạy qua cửa có lý do (`reporting.forward_facts`, khai trong manifest thật) và đọc danh sách việc
/// từ bản đã commit mới nhất: bản sao đọc trễ (đóng băng trước khi ghi) không làm số liệu vừa ghi phải chờ lượt sau.
#[tokio::test]
async fn job_day_so_lieu_doc_ban_moi_nhat() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let reporting = Arc::new(service(&app));
        test.freeze_reads(app.database()).await.unwrap();
        let fact = Fact::new(SALES_AMOUNT.kind, Timestamp::now()).amount(vnd(7));
        reporting.record_local(&parent, uuid::Uuid::now_v7(), vec![fact]).await.unwrap();
        let job = JobContext::for_database(
            app.database().clone(),
            crate::forward::FORWARD,
            serde_json::Value::Null,
            1,
        )
        .declared_by(&crate::test_support::manifest());
        crate::forward::ForwardJob(reporting.clone()).run(&job).await.unwrap();
        let stored = parent.db().read_latest().find::<FactRow>().all().await.unwrap();
        assert_eq!(stored.iter().map(|row| row.amount_minor).collect::<Vec<_>>(), [Some(7)]);
        let pending = parent
            .db()
            .read_latest()
            .find::<LocalFactRow>()
            .filter(LocalFactRow::FORWARDED_AT.is_null())
            .all()
            .await
            .unwrap();
        assert!(pending.is_empty(), "{pending:?}");
    })
    .await
    .unwrap();
}

/// Job dọn số liệu cục bộ chạy qua lý do đã khai (`reporting.prune_local`, manifest thật): xoá số liệu đã đẩy quá hạn
/// giữ, giữ số liệu chưa đẩy.
#[tokio::test]
async fn job_don_so_lieu_cuc_bo_qua_ly_do_da_khai() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let sales = Sales::default();
        let app = tree(TestApp::builder(test), &sales).build().await.unwrap();
        let parent = app.tenant("parent").await.unwrap();
        let reporting = Arc::new(service(&app));
        for amount in [1, 2] {
            let fact = Fact::new(SALES_AMOUNT.kind, Timestamp::now()).amount(vnd(amount));
            reporting.record_local(&parent, uuid::Uuid::now_v7(), vec![fact]).await.unwrap();
        }
        let old = Timestamp::parse_rfc3339("2000-01-01T00:00:00Z").unwrap();
        let tx = parent.db().begin_write().await.unwrap();
        tx.update::<LocalFactRow>()
            .set(LocalFactRow::FORWARDED_AT, Some(old))
            .filter(LocalFactRow::AMOUNT_MINOR.eq(Some(1)))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let job = JobContext::for_database(
            app.database().clone(),
            crate::forward::PRUNE_LOCAL,
            serde_json::Value::Null,
            1,
        )
        .declared_by(&crate::test_support::manifest());
        crate::forward::PruneLocalJob(reporting.clone()).run(&job).await.unwrap();
        let left = parent.db().read_latest().find::<LocalFactRow>().all().await.unwrap();
        assert_eq!(left.iter().map(|row| row.amount_minor).collect::<Vec<_>>(), [Some(2)]);
    })
    .await
    .unwrap();
}
