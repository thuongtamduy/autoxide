//! Lượt quét mọi khách của lịch (`automations.tick`) và luật ghi của lệnh trên lần chạy (G21 theo sau G20 B5b):
//! mở đúng khách của từng luật, đọc bản vừa commit, nút đang khoá thì từ chối.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::Harness;
use super::runs::tag_action;
use crate::entity::rule::Model as Rule;
use crate::entity::run;
use crate::service::rules::NewRule;
use crate::service::validate::RawBody;

fn schedule() -> serde_json::Value {
    json!({"type": "schedule", "every": "day", "hour": 9, "timezone": "Asia/Ho_Chi_Minh"})
}

/// Luật tới hạn của khách `other`: lượt quét chạy nó trong khách `other`, không ở khách nền tảng.
#[tokio::test]
async fn luot_quet_mo_dung_khach_cua_luat() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let other = harness.app.tenant("other").await.unwrap();
        assert_ne!(other.id(), harness.tenant.id());
        let rule = harness.rule(schedule(), json!(null), tag_action()).await;
        // Bản sao của luật ở khách `other`, đã tới hạn.
        let mut theirs = harness.reload(rule.id).await;
        theirs.id = Uuid::now_v7();
        theirs.tenant_id = autoxide_kernel::db::TenantKey::new(other.id());
        theirs.next_run_at = Some(Timestamp::now() - Duration::from_mins(5));
        let all = autoxide_testkit::all_tenants(other.database());
        let write = all.begin_write().await.unwrap();
        write.insert(theirs.clone()).exec().await.unwrap();
        write.commit().await.unwrap();
        harness.service.tick(&all).await.unwrap();
        let in_other = other
            .db()
            .read_latest()
            .find::<run::Model>()
            .filter(run::Model::RULE_ID.eq(theirs.id))
            .count()
            .await
            .unwrap();
        assert_eq!(in_other, 1, "the run is written in the rule's tenant");
        assert!(harness.runs(theirs.id).await.is_empty(), "nothing in the platform tenant");
    })
    .await
    .unwrap();
}

/// Lượt quét đọc bản vừa commit: mốc vừa dời về quá khứ sau khi bản sao đọc đứng yên vẫn được thấy.
#[tokio::test]
async fn luot_quet_thay_moc_moi_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let rule = harness.rule(schedule(), json!(null), tag_action()).await;
        test.freeze_reads(harness.app.database()).await.unwrap();
        let past = Timestamp::now() - Duration::from_mins(5);
        let write = harness.tenant.db().begin_write().await.unwrap();
        write
            .update::<Rule>()
            .set(Rule::NEXT_RUN_AT, Some(past))
            .filter(Rule::ID.eq(rule.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let all = autoxide_testkit::all_tenants(harness.tenant.database());
        harness.service.tick(&all).await.unwrap();
        let runs = harness
            .tenant
            .db()
            .read_latest()
            .find::<run::Model>()
            .filter(run::Model::RULE_ID.eq(rule.id))
            .count()
            .await
            .unwrap();
        assert_eq!(runs, 1);
    })
    .await
    .unwrap();
}

/// Chạy tay, chạy lại, duyệt là lệnh ghi: nút của luật đang khoá thì `org_frozen`.
#[tokio::test]
async fn lenh_tren_lan_chay_o_nut_dang_khoa_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let harness = Harness::new(test).await;
        let (tenant, service) = (&harness.tenant, &harness.service);
        let a = OrgId::from_uuid(Uuid::now_v7());
        let write =
            autoxide_testkit::all_tenants(harness.app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let input = NewRule {
            name: "Branch".to_owned(),
            description: None,
            org_id: Some(a.as_uuid()),
            body: RawBody {
                trigger: json!({"type": "manual"}),
                conditions: json!(null),
                actions: json!([{"wait": {"minutes": 1}}]),
            },
            enabled: true,
        };
        let rule = service.create_rule(tenant, &harness.owner, input).await.unwrap();
        let failed = service.run_rule(tenant, &harness.owner, rule.id, json!({})).await.unwrap();
        let waiting = service.run_rule(tenant, &harness.owner, rule.id, json!({})).await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        for (id, status) in
            [(failed.id, crate::runner::FAILED), (waiting.id, crate::runner::AWAITING_APPROVAL)]
        {
            write
                .update::<run::Model>()
                .set(run::Model::STATUS, status.to_owned())
                .filter(run::Model::ID.eq(id))
                .exec()
                .await
                .unwrap();
        }
        OrgTree::set_writable(&write, DEFAULT_TENANT, a, false).await.unwrap();
        write.commit().await.unwrap();
        let branch = Principal::with_grants(
            Uuid::from_u128(1),
            ["automations.read", "automations.run"]
                .map(|name| (name.to_owned(), Grant::new(a, Scope::Subtree))),
        );
        let error = service.run_rule(tenant, &branch, rule.id, json!({})).await.unwrap_err();
        assert_eq!(error.code(), "org_frozen");
        let error = service.retry_run(tenant, &branch, failed.id).await.unwrap_err();
        assert_eq!(error.code(), "org_frozen");
        let error = service.approve_run(tenant, &branch, waiting.id).await.unwrap_err();
        assert_eq!(error.code(), "org_frozen");
        // Đọc vẫn được.
        service.get_run(tenant, &branch, failed.id).await.unwrap();
    })
    .await
    .unwrap();
}
