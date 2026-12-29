//! Chỗ trong hạn mức `auth.members` khớp với role thật khi các lần đổi role chen nhau, và khi nguồn hạn mức trả chỗ hay hỏng
//! giữa chừng (`role/service/member_limit.rs`). Chạy trên cả SQLite và Postgres.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, hold_missing,
};
use autoxide_testkit::{TestApp, TestDatabase};

use crate::testing::Services;
use crate::user::NewUser;

struct Members {
    used: Mutex<BTreeSet<String>>,
    drop_before_confirm: Mutex<bool>,
    fail_confirm: Mutex<bool>,
}

impl Members {
    fn used(&self) -> BTreeSet<String> {
        self.used.lock().unwrap().clone()
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Members {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::new(TenantEntitlements::default().set_limit("auth.members", None)))
    }
    async fn reserve(
        &self,
        _: TenantId,
        limit: &Limit,
        _: i64,
        reference: &str,
    ) -> Result<(), Error> {
        if limit.key() == "auth.members" {
            self.used.lock().unwrap().insert(reference.to_owned());
        }
        Ok(())
    }
    async fn confirm(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        if std::mem::take(&mut *self.drop_before_confirm.lock().unwrap()) {
            self.used.lock().unwrap().remove(reference);
            return Err(hold_missing("auth.members", reference));
        }
        if std::mem::take(&mut *self.fail_confirm.lock().unwrap()) {
            return Err(Error::internal("the plans database is unreachable"));
        }
        Ok(())
    }
    async fn release(&self, _: TenantId, _: &Limit, reference: &str) -> Result<(), Error> {
        self.used.lock().unwrap().remove(reference);
        Ok(())
    }
    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

struct Setup {
    app: TestApp,
    services: Services,
    tenant: TenantContext,
    plan: Arc<Members>,
}

async fn setup(test: &TestDatabase) -> Setup {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let plan = Arc::new(Members {
        used: Mutex::new(BTreeSet::new()),
        drop_before_confirm: Mutex::new(false),
        fail_confirm: Mutex::new(false),
    });
    let provider: Arc<dyn Entitlements> = plan.clone();
    let app = TestApp::builder(test)
        .tenant("alpha")
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("alpha").await.unwrap();
    Setup { app, services, tenant, plan }
}

/// Hai lần đổi role THẬT cho cùng một người chạy đồng thời (một gỡ hết, một
/// gán) — sau cả hai, chỗ trong hạn mức khớp với việc người đó còn giữ role hay không: lượt gỡ có thể đọc
/// "không còn role" trước khi lượt gán commit rồi trả chỗ, còn lượt gán thấy người đó vốn có role.
#[tokio::test]
async fn hai_lan_doi_role_dong_thoi_khong_lech_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let roles = crate::role::RoleService::new(
            setup.services.roles.catalog().clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        )
        .with_entitlements(setup.app.modules().entitlements());
        let tenant = &setup.tenant;
        let input = |name: &str| crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: name.to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let first = roles.create(tenant, Actor::system(), input("first")).await.unwrap().id;
        let second = roles.create(tenant, Actor::system(), input("second")).await.unwrap().id;
        let who = NewUser {
            email: "race@alpha.example".to_owned(),
            name: "Race".to_owned(),
            password: None,
        };
        let who = setup.services.users.create(tenant, Actor::system(), who).await.unwrap().id;
        let slot = crate::role::member_reference(who);
        for round in 0..12 {
            // Mỗi vòng bắt đầu từ "đang giữ một role"; một lượt gỡ hết, lượt kia gán thêm (đổi thứ tự xen kẽ).
            roles.set_user_roles(tenant, Actor::system(), who, vec![first]).await.unwrap();
            assert!(setup.plan.used().contains(&slot));
            // `Box::pin`: hai future của `set_user_roles` đặt cạnh nhau trong `tokio::join!` nằm trên stack của
            // thread test; bản debug của future này lớn (step-up, hạn mức, outbox) nên hai cái cùng lúc làm tràn
            // stack 2 MB. Đưa lên heap thì stack chỉ giữ con trỏ.
            let clear = Box::pin(roles.set_user_roles(tenant, Actor::system(), who, vec![]));
            let grant =
                Box::pin(roles.set_user_roles(tenant, Actor::system(), who, vec![first, second]));
            if round % 2 == 0 {
                let (cleared, granted) = tokio::join!(clear, grant);
                cleared.unwrap();
                granted.unwrap();
            } else {
                let (granted, cleared) = tokio::join!(grant, clear);
                cleared.unwrap();
                granted.unwrap();
            }
            let holds = crate::role::has_membership(tenant, who).await.unwrap();
            assert_eq!(
                setup.plan.used().contains(&slot),
                holds,
                "vòng {round}: chỗ lệch với role thật"
            );
        }
    })
    .await
    .unwrap();
}

/// Chỗ bị trả giữa `reserve` và `confirm` của lượt gán (lượt gỡ đồng thời gọi `release`) — lệnh
/// gán không lỗi 500 (role đã ghi), và chỗ được giữ lại khớp với role thật.
#[tokio::test]
async fn cho_bi_tra_giua_giu_va_xac_nhan_thi_giu_lai() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let roles = crate::role::RoleService::new(
            setup.services.roles.catalog().clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        )
        .with_entitlements(setup.app.modules().entitlements());
        let tenant = &setup.tenant;
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "staff".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = roles.create(tenant, Actor::system(), input).await.unwrap().id;
        let who = NewUser {
            email: "gap@alpha.example".to_owned(),
            name: "Gap".to_owned(),
            password: None,
        };
        let who = setup.services.users.create(tenant, Actor::system(), who).await.unwrap().id;
        let slot = crate::role::member_reference(who);
        *setup.plan.drop_before_confirm.lock().unwrap() = true;
        roles.set_user_roles(tenant, Actor::system(), who, vec![role]).await.unwrap();
        assert!(crate::role::has_membership(tenant, who).await.unwrap());
        assert!(setup.plan.used().contains(&slot), "người giữ role phải có chỗ");
    })
    .await
    .unwrap();
}

/// Lượt gán chỉ coi là "chỗ bị trả" khi `confirm` trả đúng `limit_hold_missing`; lỗi khác của
/// `confirm` (database của `plans` hỏng…) không bị nuốt mà trả về bên gọi.
#[tokio::test]
async fn xac_nhan_loi_khac_khong_bi_nuot() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let roles = crate::role::RoleService::new(
            setup.services.roles.catalog().clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        )
        .with_entitlements(setup.app.modules().entitlements());
        let tenant = &setup.tenant;
        let input = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "staff".to_owned(),
            description: String::new(),
            permissions: vec!["auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let role = roles.create(tenant, Actor::system(), input).await.unwrap().id;
        let who = NewUser {
            email: "broken@alpha.example".to_owned(),
            name: "Broken".to_owned(),
            password: None,
        };
        let who = setup.services.users.create(tenant, Actor::system(), who).await.unwrap().id;
        *setup.plan.fail_confirm.lock().unwrap() = true;
        let error =
            roles.set_user_roles(tenant, Actor::system(), who, vec![role]).await.unwrap_err();
        assert_eq!(error.code(), "internal_error", "{error:?}");
    })
    .await
    .unwrap();
}

/// Lần đổi role hỏng SAU khi đã giữ chỗ (role không có thật) thì chỗ được trả.
#[tokio::test]
async fn doi_role_hong_sau_khi_giu_cho_thi_tra_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let roles = crate::role::RoleService::new(
            setup.services.roles.catalog().clone(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        )
        .with_entitlements(setup.app.modules().entitlements());
        let tenant = &setup.tenant;
        let who = NewUser {
            email: "ghost@alpha.example".to_owned(),
            name: "Ghost".to_owned(),
            password: None,
        };
        let who = setup.services.users.create(tenant, Actor::system(), who).await.unwrap().id;
        let slot = crate::role::member_reference(who);
        let missing = uuid::Uuid::now_v7();
        let error =
            roles.set_user_roles(tenant, Actor::system(), who, vec![missing]).await.unwrap_err();
        assert!(!crate::role::has_membership(tenant, who).await.unwrap(), "{error:?}");
        assert!(!setup.plan.used().contains(&slot), "chỗ kẹt ở người không có role: {error:?}");
    })
    .await
    .unwrap();
}
