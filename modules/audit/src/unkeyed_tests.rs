//! Test của `unkeyed.rs` và phần nhiều khách của `u0003_unkeyed_hashes`: khách có chuỗi hay khoá chuỗi bị sửa được để
//! nguyên mà không chặn khách khác; doctor báo dòng còn lại; sửa xong chuỗi thì task bỏ dữ liệu nốt.

use std::sync::Arc;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::migration::{DataUpgrade as _, UpgradeContext};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_kernel::unstable::task::Task;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::entity::AuditEntry;
use crate::migration::u0003_unkeyed_hashes::UnkeyedHashes;

async fn after_of(database: &Database, tenant: TenantId, id: Uuid) -> Option<String> {
    // tenant-scope: test đọc một dòng của khách nêu rõ ở câu.
    all_tenants(database)
        .read_latest()
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(TenantKey::new(tenant)))
        .filter(AuditEntry::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
        .after
}

/// Khoá chuỗi của khách `tenant` trên `database` (bộ khoá mới, bộ nhớ đệm trống).
fn keys_b(
    database: &Database,
    tenant: TenantId,
) -> autoxide_kernel::unstable::security::DataKeysOn {
    crate::chain::tests::keys(database).in_sweep(&all_tenants(database), tenant)
}

/// Câu sửa tay chạy trên dòng của khách `tenant` (`:t`).
async fn edit(database: &Database, statement: &str, tenant: TenantId) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(statement).bind("t", tenant.as_uuid()).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Ba khách cùng database, mỗi khách một dòng bản cũ: `b` có một dòng bị sửa (chuỗi hỏng), `c` có khoá chuỗi bị sửa.
/// Bản nâng cấp bỏ dữ liệu của `a`, để nguyên `b` và `c` mà không lỗi; doctor báo 2 dòng còn lại. Sửa lại `b` thì task
/// bỏ dữ liệu của nó, `c` vẫn được báo (task báo lỗi kèm tên khách).
#[tokio::test]
async fn khach_hong_de_nguyen_roi_task_lam_lai() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .tenant("c")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let main = app.database().clone();
        let keys = (*app.api::<DataKeys>().unwrap()).clone();
        let recorder = crate::recorder::Recorder::new(keys.clone());
        let tenants: Vec<TenantContext> =
            vec![app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap(), app.tenant("c").await.unwrap()];
        let mut legacy = Vec::new();
        for tenant in &tenants {
            let event = Delivered::new(
                tenant.clone(),
                "auth",
                "auth.invitation_created",
                json!({"after": {"email": format!("sha256:{}", autoxide_kernel::secret::sha256("guest@example.com"))}}),
            )
            .subject(Some(format!("auth.invitation:{}", Uuid::now_v7())))
            .occurred_at(Timestamp::now());
            recorder.handle(&event).await.unwrap();
            let note = Delivered::new(tenant.clone(), "notes", "notes.note_added", json!({"after": {"n": 1}}))
                .subject(Some(format!("notes.note:{}", tenant.id().as_uuid())))
                .occurred_at(Timestamp::now());
            recorder.handle(&note).await.unwrap();
            legacy.push(event.id);
        }
        let (a, b, c) = (tenants[0].id(), tenants[1].id(), tenants[2].id());
        edit(
            &main,
            "UPDATE audit_entry SET after = '{\"n\":2}' WHERE after = '{\"n\":1}' AND tenant_id = :t",
            b,
        )
        .await;
        edit(
            &main,
            "UPDATE kernel_data_keys SET sealed_key = sealed_key || 'AAAA' WHERE kind = 'chain' AND tenant_id = :t",
            c,
        )
        .await;

        let context = UpgradeContext::new(main.clone(), SecretKey::new(main.clone(), None))
            .declared_by(&crate::chain::tests::manifest());
        UnkeyedHashes.up(&context).await.unwrap();
        assert_eq!(after_of(&main, a, legacy[0]).await, None);
        assert!(after_of(&main, b, legacy[1]).await.is_some());
        assert!(after_of(&main, c, legacy[2]).await.is_some());
        let directory = autoxide_testkit::tenant_directory(&main, &crate::chain::tests::manifest());
        let probe = UnkeyedProbe { tenants: directory.clone() };
        let finding = probe.probe().await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(finding.message.starts_with("2 audit entries"), "{}", finding.message);

        edit(
            &main,
            "UPDATE audit_entry SET after = '{\"n\":1}' WHERE after = '{\"n\":2}' AND tenant_id = :t",
            b,
        )
        .await;
        let task = Task::new(TASK, DESCRIPTION, Arc::new(ClearUnkeyedHashes { tenants: directory.clone(), keys: keys.clone() }))
            .argument(arguments()[0].clone());
        let clear = ClearUnkeyedHashes { tenants: directory.clone(), keys };
        assert!(clear.run(&task.parse(&["confirm=false".to_owned()]).unwrap()).await.is_err());
        let failed = clear.run(&task.parse(&["confirm=true".to_owned()]).unwrap()).await.unwrap_err();
        assert!(failed.to_string().contains(&c.as_uuid().to_string()), "{failed}");
        assert_eq!(after_of(&main, b, legacy[1]).await, None);
        assert!(after_of(&main, c, legacy[2]).await.is_some());
        let finding = probe.probe().await;
        assert!(finding.message.starts_with("1 audit entries"), "{}", finding.message);
        // Chuỗi của `b` nguyên vẹn sau task; chạy lại không đổi gì.
        let known = crate::chain::keys_of(&keys_b(&main, b)).await.unwrap();
        let tenant_b = TenantKey::new(b);
        assert!(matches!(
            crate::chain::verify(&all_tenants(&main).read(), tenant_b, &known).await.unwrap(),
            crate::chain::Verdict::Intact(2)
        ));
        assert!(clear.run(&task.parse(&["confirm=true".to_owned()]).unwrap()).await.is_err());
        assert_eq!(after_of(&main, b, legacy[1]).await, None);
        assert!(probe.probe().await.message.starts_with("1 audit entries"));
    })
    .await
    .unwrap();
}

/// Kết quả của task: xong hết thì trả câu số dòng; khách để nguyên (chuỗi hỏng) và khách còn việc (khoá cứ đổi) báo riêng
/// từng loại và trả lỗi — "còn việc" không bị gọi là chuỗi hỏng.
#[test]
fn ket_qua_bao_rieng_chuoi_hong_va_con_viec() {
    assert_eq!(
        super::report(3, &[], &[]).unwrap(),
        "3 audit entries with SHA-256 hashes had their data removed."
    );
    let pending = super::report(1, &[], &["tenant a".to_owned()]).unwrap_err().to_string();
    assert!(pending.contains("Not finished") && pending.contains("tenant a"), "{pending}");
    assert!(!pending.contains("does not verify"), "{pending}");
    let both =
        super::report(0, &["tenant b: broken".to_owned()], &["tenant a".to_owned()]).unwrap_err();
    let both = format!("{both:?}");
    assert!(both.contains("does not verify") && both.contains("Not finished"), "{both}");
}
