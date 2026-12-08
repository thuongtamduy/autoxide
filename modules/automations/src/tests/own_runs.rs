//! Độ sâu `own`: lần chạy thuộc người tạo luật (`rule_owner`), luật thuộc người tạo — danh sách lần chạy, hộp việc
//! "chờ duyệt" và "luật tự tạm dừng" không đưa ra bản ghi của người khác.

use autoxide_kernel::access::{Grant, OrgTarget, Principal, Scope};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_kernel::unstable::work::WorkSource as _;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::Harness;
use crate::entity::{rule, run};
use crate::service::rules::{NewRule, PAUSED};
use crate::service::runs::RunFilter;
use crate::service::validate::RawBody;

/// Người `id` có mọi quyền của module ở độ sâu `own` tại gốc.
fn own(id: u128) -> Principal {
    let root = root_of(DEFAULT_TENANT);
    Principal::with_grants(
        Uuid::from_u128(id),
        ["automations.read", "automations.manage", "automations.run"]
            .map(|permission| (permission.to_owned(), Grant::new(root, Scope::Own))),
    )
}

fn manual(name: &str) -> NewRule {
    NewRule {
        name: name.to_owned(),
        description: None,
        org_id: Some(root_of(DEFAULT_TENANT).as_uuid()),
        body: RawBody {
            trigger: json!({"type": "manual"}),
            conditions: json!(null),
            actions: json!([{"wait": {"minutes": 1}}]),
        },
        enabled: true,
    }
}

#[tokio::test]
async fn do_sau_own_khong_thay_lan_chay_va_viec_cua_luat_nguoi_khac() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        write.commit().await.unwrap();
        let (tenant, service) = (&harness.tenant, &harness.service);
        // Luật và lần chạy của người 1; luật và lần chạy của người 9 (độ sâu `own`).
        let theirs = service.create_rule(tenant, &harness.owner, manual("Theirs")).await.unwrap();
        let their_run =
            service.run_rule(tenant, &harness.owner, theirs.id, json!({})).await.unwrap();
        assert_eq!(their_run.rule_owner, Some(Uuid::from_u128(1)));
        let nine = own(9);
        let mine = service.create_rule(tenant, &nine, manual("Mine")).await.unwrap();
        let my_run = service.run_rule(tenant, &nine, mine.id, json!({})).await.unwrap();
        // Cả hai lần chạy chờ duyệt, cả hai luật tự tạm dừng.
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<run::Model>()
            .set(run::Model::STATUS, crate::runner::AWAITING_APPROVAL.to_owned())
            .exec()
            .await
            .unwrap();
        write
            .update::<rule::Model>()
            .set(rule::Model::STATUS, PAUSED.to_owned())
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let page = PageRequest::first(50, Order::Desc);
        let listed = service.list_runs(tenant, &nine, &RunFilter::default(), &page).await.unwrap();
        assert_eq!(listed.data.iter().map(|run| run.id).collect::<Vec<_>>(), [my_run.id]);
        let unit = OrgTarget::unowned(root_of(DEFAULT_TENANT));
        let approvals = crate::work::Approvals;
        assert_eq!(approvals.count(tenant, &nine, unit).await.unwrap(), 1);
        let items = approvals.items(tenant, &nine, unit, 10).await.unwrap();
        assert_eq!(
            items.iter().map(|item| item.record_id.clone()).collect::<Vec<_>>(),
            [my_run.id.to_string()]
        );
        let paused = crate::work::Paused;
        assert_eq!(paused.count(tenant, &nine, unit).await.unwrap(), 1);
        let items = paused.items(tenant, &nine, unit, 10).await.unwrap();
        assert_eq!(
            items.iter().map(|item| item.record_id.clone()).collect::<Vec<_>>(),
            [mine.id.to_string()]
        );
        // Người có quyền cả khách thấy cả hai.
        let all =
            service.list_runs(tenant, &harness.owner, &RunFilter::default(), &page).await.unwrap();
        assert_eq!(all.data.len(), 2);
    })
    .await
    .unwrap();
}

/// Migration `m0008_run_owner`: lần chạy cũ (chưa có chủ) lấy chủ từ luật cùng khách.
#[tokio::test]
async fn migration_dien_chu_lan_chay_tu_luat() {
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        write.commit().await.unwrap();
        let (tenant, service) = (&harness.tenant, &harness.service);
        let rule = service.create_rule(tenant, &harness.owner, manual("Old")).await.unwrap();
        let run = service.run_rule(tenant, &harness.owner, rule.id, json!({})).await.unwrap();
        // Lần chạy của khách `other` trỏ ID luật của khách nền tảng; lần chạy trỏ luật không có: cả hai không lấy
        // chủ (backfill chỉ nối luật CÙNG khách).
        let other = harness.app.tenant("other").await.unwrap();
        let mut foreign = run.clone();
        foreign.id = Uuid::now_v7();
        foreign.tenant_id = autoxide_kernel::db::TenantKey::new(other.id());
        let mut orphan = run.clone();
        orphan.id = Uuid::now_v7();
        orphan.rule_id = Uuid::now_v7();
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        write.insert(foreign.clone()).exec().await.unwrap();
        write.insert(orphan.clone()).exec().await.unwrap();
        write.update::<run::Model>().set(run::Model::RULE_OWNER, None).exec().await.unwrap();
        write.sql(crate::migration::RUN_OWNER_BACKFILL).execute().await.unwrap();
        write.commit().await.unwrap();
        let owners: std::collections::HashMap<Uuid, Option<Uuid>> =
            autoxide_testkit::all_tenants(harness.app.database())
                .read_latest()
                .find::<run::Model>()
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|row| (row.id, row.rule_owner))
                .collect();
        assert_eq!(owners[&run.id], Some(Uuid::from_u128(1)));
        assert_eq!(owners[&foreign.id], None, "a rule of another tenant is not the owner");
        assert_eq!(owners[&orphan.id], None, "no rule, no owner");
    })
    .await
    .unwrap();
}
