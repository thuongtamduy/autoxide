//! Hạn mức số nhân sự (`auth.members`) khi lần đồng bộ SCIM chỉ áp một phần, và kết quả đồng bộ khi
//! đặt luật ánh xạ. Khách riêng `alpha`: khách mặc định được miễn hạn
//! mức. Cả SQLite và Postgres.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantEntitlements, hold_missing, limit_exceeded,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::entity::ScimMappingRow;
use super::tests::{scim, scim_token, user_body};
use crate::http::test_support::{PASSWORD, call_with};
use crate::testing::Services;
use crate::user::NewUser;

mod concurrent;
mod cost;
mod stale_batch;

const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const TENANT: &str = "alpha";

/// Gói giả: có `auth.scim`, `auth.members` tối đa `max` người; giữ các suất đang dùng.
struct Members {
    max: Mutex<usize>,
    used: Mutex<BTreeSet<String>>,
    /// Lần `confirm` kế tiếp: trả chỗ trước rồi báo "không có chỗ giữ" — như một lượt đồng thời gọi `release` chen
    /// giữa `reserve` và `confirm`.
    drop_before_confirm: Mutex<bool>,
    /// Lần `confirm` kế tiếp hỏng vì lý do khác (database…): lỗi đó không được nuốt.
    fail_confirm: Mutex<bool>,
    /// Gói đã bỏ tính năng `auth.scim`.
    no_scim: Mutex<bool>,
    /// Lần `reserve` kế tiếp dừng sau khi đã giữ chỗ: báo đã tới, rồi chờ được cho đi tiếp.
    pause_reserve: Mutex<Option<Pause>>,
}

/// Chỗ dừng giữa lúc giữ chỗ và lúc ghi role: (báo đã tới, chờ đi tiếp).
type Pause = (tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>);

impl Members {
    fn used(&self) -> BTreeSet<String> {
        self.used.lock().unwrap().clone()
    }

    fn set_max(&self, max: usize) {
        *self.max.lock().unwrap() = max;
    }
}

#[autoxide_kernel::async_trait]
impl Entitlements for Members {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let plan = TenantEntitlements::default().set_limit("auth.members", None);
        let plan =
            if *self.no_scim.lock().unwrap() { plan } else { plan.enable_feature("auth.scim") };
        Ok(Arc::new(plan))
    }

    async fn reserve(
        &self,
        _: TenantId,
        limit: &Limit,
        _: i64,
        reference: &str,
    ) -> Result<(), Error> {
        if limit.key() != "auth.members" {
            return Ok(());
        }
        {
            let max = *self.max.lock().unwrap();
            let mut used = self.used.lock().unwrap();
            if !used.contains(reference) {
                if used.len() >= max {
                    return Err(limit_exceeded("auth.members", used.len() as i64, max as i64));
                }
                used.insert(reference.to_owned());
            }
        }
        let pause = self.pause_reserve.lock().unwrap().take();
        if let Some((reached, resume)) = pause {
            reached.send(()).unwrap();
            resume.await.unwrap();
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
    /// Header `Authorization` của admin khách `alpha`.
    admin: String,
    admin_token: String,
    /// Token SCIM của người chỉ có `auth.scim.manage`.
    low_token: String,
}

async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", TENANT)
        .json(json!({"email": email, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    format!("Bearer {}", response.json()["data"]["access_token"].as_str().unwrap())
}

async fn setup(test: &TestDatabase) -> Setup {
    let services = crate::testing::services(test).await;
    let mailer: Arc<dyn autoxide_kernel::mail::Mailer> = services.mails.clone();
    let plan = Arc::new(Members {
        max: Mutex::new(100),
        used: Mutex::new(BTreeSet::new()),
        drop_before_confirm: Mutex::new(false),
        fail_confirm: Mutex::new(false),
        no_scim: Mutex::new(false),
        pause_reserve: Mutex::new(None),
    });
    let provider: Arc<dyn Entitlements> = plan.clone();
    let app = TestApp::builder(test)
        .tenant(TENANT)
        .provide::<dyn autoxide_kernel::mail::Mailer>(mailer)
        .provide::<dyn Entitlements>(provider)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant(TENANT).await.unwrap();
    let boss = NewUser {
        email: "boss@alpha.example".to_owned(),
        name: "Boss".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
    crate::testing::admin_without_mfa(&tenant).await;
    let admin = login(&app, "boss@alpha.example").await;
    let admin_token = scim_token(&app, &admin, Some(TENANT)).await;
    let input = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "sync".to_owned(),
        description: String::new(),
        permissions: vec!["auth.scim.manage".to_owned()],
        grants: Vec::new(),
    };
    let role = services.roles.create(&tenant, Actor::system(), input).await.unwrap();
    let it = NewUser {
        email: "it@alpha.example".to_owned(),
        name: "IT".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let it = services.users.create(&tenant, Actor::system(), it).await.unwrap();
    services.roles.set_user_roles(&tenant, Actor::system(), it.id, vec![role.id]).await.unwrap();
    let low = login(&app, "it@alpha.example").await;
    let low_token = scim_token(&app, &low, Some(TENANT)).await;
    Setup { app, services, tenant, plan, admin, admin_token, low_token }
}

/// Gọi REST quản trị của `auth` ở khách `alpha` bằng admin.
async fn admin_call(
    setup: &Setup,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let headers = [("authorization", setup.admin.as_str()), ("autoxide-tenant", TENANT)];
    let (status, _, body) = call_with(&setup.app, method, path, &headers, body).await;
    (status, body)
}

async fn role_id(setup: &Setup, name: &str) -> String {
    let (_, roles) = admin_call(setup, "GET", "/roles", None).await;
    roles["data"].as_array().unwrap().iter().find(|role| role["name"] == name).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn group(setup: &Setup, name: &str, members: &[&str]) -> String {
    let members: Vec<Value> = members.iter().map(|id| json!({"value": id})).collect();
    let body = json!({"schemas": [GROUP_SCHEMA], "displayName": name, "members": members});
    let (status, group) = scim(&setup.app, "POST", "/Groups", &setup.admin_token, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    group["id"].as_str().unwrap().to_owned()
}

async fn user(setup: &Setup, token: &str, email: &str) -> String {
    let (status, user) =
        scim(&setup.app, "POST", "/Users", token, Some(user_body(email, email))).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    user["id"].as_str().unwrap().to_owned()
}

async fn map(setup: &Setup, group_id: &str, role: &str) -> (StatusCode, Value) {
    let root = setup.tenant.id().as_uuid();
    let body = json!({"group_id": group_id, "org_id": root, "role_id": role_id(setup, role).await});
    admin_call(setup, "POST", "/scim/group-mappings", Some(body)).await
}

fn add(user_id: &str) -> Value {
    json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [{"op": "add", "path": "members", "value": [{"value": user_id}]}]})
}

fn reference(user_id: &str) -> String {
    crate::role::member_reference(uuid::Uuid::parse_str(user_id).unwrap())
}

async fn is_admin(setup: &Setup, user_id: &str) -> bool {
    let id = uuid::Uuid::parse_str(user_id).unwrap();
    setup.services.roles.principal(&setup.tenant, id).await.unwrap().has_all_permissions()
}

#[tokio::test]
async fn dat_luat_dong_bo_moi_thanh_vien_va_bao_ai_loi() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let first = user(&setup, &setup.admin_token, "a@alpha.example").await;
        let second = user(&setup, &setup.admin_token, "b@alpha.example").await;
        let group_id = group(&setup, "Ops", &[&first, &second]).await;
        // Gói còn đúng một chỗ: người đầu nhận role, người sau lỗi — luật vẫn được đặt, câu trả
        // lời nói rõ ai đã nhận, ai lỗi.
        setup.plan.set_max(setup.plan.used().len() + 1);
        let (status, mapped) = map(&setup, &group_id, "admin").await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        assert_eq!(mapped["data"]["granted_user_ids"], json!([first]), "{mapped}");
        assert_eq!(mapped["data"]["failed"][0]["user_id"], second, "{mapped}");
        assert_eq!(mapped["data"]["failed"][0]["code"], "limit_exceeded", "{mapped}");
        assert!(is_admin(&setup, &first).await);
        assert!(!is_admin(&setup, &second).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_qua_phan_them_thi_tra_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;

        // (a) Người nằm trong nhóm có luật admin mà chưa có role (lần đồng bộ trước lỗi vì hết chỗ).
        // Token quyền thấp đưa họ vào nhóm khác: đồng bộ bỏ qua role admin, người đó không giữ role
        // nào — không được giữ chỗ trong hạn mức.
        let waiting = user(&setup, &setup.admin_token, "waiting@alpha.example").await;
        let admins = group(&setup, "Admins", &[&waiting]).await;
        setup.plan.set_max(setup.plan.used().len());
        let (status, mapped) = map(&setup, &admins, "admin").await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        assert_eq!(mapped["data"]["failed"][0]["user_id"], waiting, "{mapped}");
        setup.plan.set_max(100);
        let other = group(&setup, "Other", &[]).await;
        let path = format!("/Groups/{other}");
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.low_token, Some(add(&waiting))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!is_admin(&setup, &waiting).await);
        assert!(
            !setup.plan.used().contains(&reference(&waiting)),
            "chỗ bị giữ cho người không có role"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_qua_phan_go_thi_giu_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let other = group(&setup, "Other", &[]).await;
        // (b) Người giữ admin do SCIM cấp; luật bị gỡ khỏi bảng mà chưa đồng bộ. Token quyền thấp
        // đồng bộ họ: không gỡ được admin (bỏ qua) — người đó vẫn giữ role, chỗ không được trả.
        let chief = user(&setup, &setup.admin_token, "chief@alpha.example").await;
        let bosses = group(&setup, "Bosses", &[]).await;
        let (status, _) = map(&setup, &bosses, "admin").await;
        assert_eq!(status, StatusCode::CREATED);
        let path = format!("/Groups/{bosses}");
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(&chief))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(is_admin(&setup, &chief).await);
        assert!(setup.plan.used().contains(&reference(&chief)));
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        transaction
            .delete::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.eq(uuid::Uuid::parse_str(&bosses).unwrap()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let path = format!("/Groups/{other}");
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.low_token, Some(add(&chief))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(is_admin(&setup, &chief).await);
        assert!(setup.plan.used().contains(&reference(&chief)), "chỗ bị trả dù người đó còn role");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_lai_cung_request_thi_dong_bo_lai_nguoi_con_cho() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let admins = group(&setup, "Admins", &[]).await;
        let (status, _) = map(&setup, &admins, "admin").await;
        assert_eq!(status, StatusCode::CREATED);
        let newcomer = user(&setup, &setup.admin_token, "new@alpha.example").await;
        // Hết chỗ: thành viên được ghi, đồng bộ lỗi, hệ thống danh tính nhận lỗi.
        setup.plan.set_max(setup.plan.used().len());
        let path = format!("/Groups/{admins}");
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(&newcomer))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(!is_admin(&setup, &newcomer).await);
        // Gửi lại đúng request đó khi đã có chỗ: thành viên không đổi thêm, nhưng người chờ được
        // đồng bộ lại.
        setup.plan.set_max(100);
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(&newcomer))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(is_admin(&setup, &newcomer).await);
        assert!(setup.plan.used().contains(&reference(&newcomer)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_cho_cu_loi_khong_lam_hong_request_khong_lien_quan() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let admins = group(&setup, "Admins", &[]).await;
        let (status, _) = map(&setup, &admins, "admin").await;
        assert_eq!(status, StatusCode::CREATED);
        let newcomer = user(&setup, &setup.admin_token, "new@alpha.example").await;
        setup.plan.set_max(setup.plan.used().len());
        let path = format!("/Groups/{admins}");
        let (status, _) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(&newcomer))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Vẫn hết chỗ. Đổi tên nhóm (không nêu tên người chờ): người chờ được thử lại, lỗi chỉ vào
        // log, request thành công.
        let rename = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "displayName", "value": "Owners"}]});
        let (status, body) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(rename)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Gửi lại đúng request thêm người đó (nêu tên): vẫn báo lỗi để hệ thống danh tính thử lại.
        let (status, _) =
            scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(add(&newcomer))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!is_admin(&setup, &newcomer).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_cho_thu_101_tro_di_khong_bi_doi() {
    // Nhóm có hai luật: `admin` (token quyền thấp không cấp được) và `sync` (cấp được). Hơn 100
    // người chờ cả hai. Mỗi lần token quyền thấp ghi nhóm, người chờ được chọn theo phần token đó
    // cấp được — người đã có `sync` không còn chờ đối với nó, nên sau vài lần ai cũng có `sync`.
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let mut ids = Vec::new();
        for index in 0..105 {
            ids.push(user(&setup, &setup.admin_token, &format!("p{index}@alpha.example")).await);
        }
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let crowd = group(&setup, "Crowd", &refs).await;
        setup.plan.set_max(setup.plan.used().len());
        for role in ["admin", "sync"] {
            let (status, mapped) = map(&setup, &crowd, role).await;
            assert_eq!(status, StatusCode::CREATED, "{mapped}");
            assert_eq!(mapped["data"]["granted_user_ids"], json!([]), "{mapped}");
        }
        setup.plan.set_max(10_000);
        let path = format!("/Groups/{crowd}");
        for name in ["Crowd 1", "Crowd 2"] {
            let rename = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": "replace", "path": "displayName", "value": name}]});
            let (status, body) =
                scim(&setup.app, "PATCH", &path, &setup.low_token, Some(rename)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        for id in &ids {
            let user_id = uuid::Uuid::parse_str(id).unwrap();
            let principal = setup.services.roles.principal(&setup.tenant, user_id).await.unwrap();
            assert!(principal.has(&crate::permissions::SCIM_MANAGE), "{id} chưa có role `sync`");
            assert!(!principal.has_all_permissions(), "{id} không được thành admin");
        }
    })
    .await
    .unwrap();
}

/// hai lần đổi role THẬT cho cùng một người chạy đồng thời (một gỡ hết, một
/// gán) — sau cả hai, chỗ trong hạn mức khớp với việc người đó còn giữ role hay không. Trước đây lượt gỡ đọc
/// "không còn role" trước khi lượt gán commit rồi trả chỗ, còn lượt gán thấy người đó vốn có role nên không giữ lại.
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

/// Kiểm độc lập #614 (M1): chỗ bị trả giữa `reserve` và `confirm` của lượt gán (lượt gỡ đồng thời gọi `release`) — lệnh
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

/// Kiểm độc lập #614: lượt gán chỉ coi là "chỗ bị trả" khi `confirm` trả đúng `limit_hold_missing`; lỗi khác của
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

/// Gói bỏ `auth.scim`: đặt luật ánh xạ và duyệt thành viên (hai đường cấp role qua SCIM) bị từ chối như token SCIM;
/// gỡ luật (chỉ bớt quyền) vẫn được.
#[tokio::test]
async fn goi_bo_scim_thi_khong_dat_luat_khong_duyet_duoc() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let first = user(&setup, &setup.admin_token, "a@alpha.example").await;
        let group_id = group(&setup, "Ops", &[&first]).await;
        let (status, mapped) = map(&setup, &group_id, "admin").await;
        assert_eq!(status, StatusCode::CREATED, "{mapped}");
        let mapping = mapped["data"]["id"].as_str().unwrap().to_owned();

        *setup.plan.no_scim.lock().unwrap() = true;
        // Role khác luật đã có: lỗi chỉ có thể vì gói, không vì luật trùng.
        let (status, refused) = map(&setup, &group_id, "sync").await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("feature_not_enabled"))
        );
        let approve = format!("/scim/groups/{group_id}/members/{first}/approve");
        let body = json!({"email": "a@alpha.example"});
        let (status, refused) = admin_call(&setup, "POST", &approve, Some(body)).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("feature_not_enabled"))
        );
        let path = format!("/scim/group-mappings/{mapping}");
        let (status, body) = admin_call(&setup, "DELETE", &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    })
    .await
    .unwrap();
}
