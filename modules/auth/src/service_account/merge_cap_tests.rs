//! Gộp khách không đưa khách nhận vượt `MAX_PER_TENANT` tài khoản dịch vụ: kế hoạch nêu lý do (mã của module, số tài
//! khoản phải xoá, cả bản tiếng Việt), bắt đầu bị từ chối; tài khoản tạo thêm sau khi lập kế hoạch thì bước đóng băng
//! dừng lượt trước khi chép; xoá đủ thì gộp được, khách nhận có đúng trần. Tài khoản đã có ở cả hai khách (cùng ID)
//! đếm một lần. Chạy trên SQLite và Postgres.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::tenancy::{OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
use autoxide_testkit::{FakeMailer, TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use super::MAX_PER_TENANT;
use crate::role::entity::RoleRow;
use crate::user::entity::{SERVICE, UserRow};

/// Khách nhận (database chính) và khách bị gộp (database riêng: nguồn và đích của lượt gộp phải là hai database).
pub(crate) const TARGET: &str = "alpha";
pub(crate) const SOURCE: &str = "beta";

pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let mailer: std::sync::Arc<dyn Mailer> = std::sync::Arc::new(FakeMailer::default());
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_AUTH_TOKEN_SECRET", crate::testing::TOKEN_SECRET)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
        .provide::<dyn Mailer>(mailer)
        .tenant(TARGET)
        .tenant_dedicated(SOURCE)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    app.skip_relocation_wait().unwrap();
    for slug in [TARGET, SOURCE] {
        let tenant = app.tenant(slug).await.unwrap();
        let write = all_tenants(tenant.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, tenant.id()).await;
        write.commit().await.unwrap();
    }
    // Hai khách tạo riêng đều có role `admin` (ID khác): kernel báo trùng tên, người vận hành đổi tên một bên trước.
    let source = app.tenant(SOURCE).await.unwrap();
    let write = source.db().begin_write().await.unwrap();
    write
        .update::<RoleRow>()
        .set(RoleRow::NAME, "admin (beta)".to_owned())
        .filter(RoleRow::NAME.eq("admin".to_owned()))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
    app
}

/// Ghi thẳng một tài khoản dịch vụ (đường tạo qua service đã có test riêng; ở đây chỉ cần số dòng).
async fn add(tenant: &TenantContext, id: Uuid) {
    let now = Timestamp::now();
    let name = format!("bot {id}");
    let row = UserRow {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        email: String::new(),
        search_text: crate::user::search_text("", &name),
        name_folded: crate::user::name_folded(&name),
        name,
        password_hash: None,
        disabled_at: None,
        email_verified_at: None,
        created_at: now,
        updated_at: now,
        last_sign_in_at: None,
        locale: None,
        time_zone: None,
        realm: "staff".to_owned(),
        kind: SERVICE.to_owned(),
    };
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
}

async fn remove(tenant: &TenantContext, id: Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    write.delete::<UserRow>().filter(UserRow::ID.eq(id)).exec().await.unwrap();
    write.commit().await.unwrap();
}

async fn service_accounts(tenant: &TenantContext) -> i64 {
    tenant
        .db()
        .read_latest()
        .find::<UserRow>()
        .filter(UserRow::KIND.eq(SERVICE.to_owned()))
        .count()
        .await
        .unwrap()
}

/// Giao hết event, chạy hết job đến hạn: bước đóng băng chờ hàng đợi của khách rỗng.
pub(crate) async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(2).unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        let ran = worker.run_once().await.unwrap();
        if delivered == 0 && ran == 0 {
            return;
        }
    }
}

#[tokio::test]
async fn gop_vuot_tran_tai_khoan_dich_vu_bi_chan_truoc_khi_chep() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let target = app.tenant(TARGET).await.unwrap();
        let source = app.tenant(SOURCE).await.unwrap();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root_of(target.id()).as_uuid()));
        let service = app.api::<TenantRelocations>().unwrap();
        let half = MAX_PER_TENANT - 21;
        for _ in 0..half {
            add(&target, Uuid::now_v7()).await;
        }
        for _ in 0..20 {
            add(&source, Uuid::now_v7()).await;
        }
        // Một tài khoản có ở cả hai khách (chép khi tách trước đó, cùng ID): gộp không thêm nó — đếm một lần, vừa đúng
        // trần, không chặn.
        let copied = Uuid::now_v7();
        add(&target, copied).await;
        add(&source, copied).await;
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        let blocking: Vec<_> = plan["blocking"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|reason| reason["code"] == "auth.merge_service_account_cap")
            .collect();
        assert!(blocking.is_empty(), "{plan}");

        // Thêm một ở khách bị gộp: vượt 1 — kế hoạch nêu lý do bằng mã của module; bắt đầu bị từ chối.
        let extra = Uuid::now_v7();
        add(&source, extra).await;
        let plan = serde_json::to_value(service.plan(&merge, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(false), "{plan}");
        let reason = &plan["blocking"][0];
        assert_eq!(reason["code"], "auth.merge_service_account_cap", "{plan}");
        assert!(
            reason["message"].as_str().unwrap().contains("Delete 1 service accounts"),
            "{plan}"
        );
        let plan = serde_json::to_value(service.plan(&merge, Language::Vi).await.unwrap()).unwrap();
        assert!(plan["blocking"][0]["message"].as_str().unwrap().contains("xoá bớt 1"), "{plan}");
        let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
        assert_eq!(refused.code(), "auth.merge_service_account_cap");

        // Xoá lại: lượt bắt đầu. Khách nhận tạo thêm một trước khi đóng băng: bước đóng băng dừng lượt, không chép gì.
        remove(&source, extra).await;
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let late = Uuid::now_v7();
        add(&target, late).await;
        settle(&app).await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped.error.as_deref().unwrap_or_default().contains("Delete 1 service accounts"),
            "{stopped:?}"
        );
        assert_eq!(service_accounts(&target).await, i64::try_from(half).unwrap() + 2);
        assert_eq!(service_accounts(&source).await, 21);

        // Xoá đủ thì gộp được: khách nhận có tài khoản của cả hai, đúng trần.
        remove(&target, late).await;
        settle(&app).await;
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(service_accounts(&target).await, i64::try_from(MAX_PER_TENANT).unwrap());
    })
    .await
    .unwrap();
}
