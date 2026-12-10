use std::sync::Arc;

use super::*;
use autoxide_kernel::access::Permission;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::pagination::Order;
use autoxide_testkit::TestDatabase;

use crate::testing::Services;
use crate::user::NewUser;

const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");

fn input(name: &str, permissions: &[&str]) -> RoleInput {
    RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        grants: Vec::new(),
        name: name.to_owned(),
        description: String::new(),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
    }
}

async fn user(services: &Services, email: &str) -> Uuid {
    let tenant = services.tenant.clone();
    let input = NewUser { email: email.to_owned(), name: "U".to_owned(), password: None };
    services.users.create(&tenant, Actor::system(), input).await.unwrap().id
}

async fn admin_role(roles: &RoleService, tenant: &TenantContext) -> Role {
    let page = roles.list(tenant, &PageRequest::first(200, Order::Asc)).await.unwrap();
    page.data.into_iter().find(|role| role.all_permissions).unwrap()
}

#[tokio::test]
async fn role_admin_dung_san_va_khong_sua_xoa_duoc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());

        let admin = admin_role(&roles, &tenant).await;

        assert_eq!(admin.name, "admin");
        assert!(admin.permissions.is_empty());
        let changed = roles
            .update(&tenant, Actor::system(), admin.id, input("boss", &[]), None)
            .await
            .unwrap_err();
        let deleted = roles.delete(&tenant, Actor::system(), admin.id).await.unwrap_err();
        assert_eq!(changed.code(), "auth.role_builtin");
        assert_eq!(deleted.code(), "auth.role_builtin");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tao_sua_xoa_role() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());

        let created = roles
            .create(
                &tenant,
                Actor::system(),
                input(" editor ", &["notes.write", "auth.roles.read", "notes.write"]),
            )
            .await
            .unwrap();
        assert_eq!(created.name, "editor");
        assert_eq!(created.permissions, ["auth.roles.read", "notes.write"]);
        assert!(!created.all_permissions);

        let changed = roles
            .update(&tenant, Actor::system(), created.id, input("writer", &["notes.write"]), None)
            .await
            .unwrap();
        assert_eq!(changed.name, "writer");
        assert_eq!(changed.permissions, ["notes.write"]);
        assert_eq!(roles.get(&tenant, created.id).await.unwrap(), changed);

        roles.delete(&tenant, Actor::system(), created.id).await.unwrap();
        assert_eq!(roles.get(&tenant, created.id).await.unwrap_err().code(), "auth.role_not_found");
        assert_eq!(
            roles.delete(&tenant, Actor::system(), created.id).await.unwrap_err().code(),
            "auth.role_not_found"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_sai_va_ten_trung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());

        let invalid = roles
            .create(&tenant, Actor::system(), input("Bad Name", &["notes.write", "nope.read"]))
            .await
            .unwrap_err();
        let fields: Vec<(&str, &str)> =
            invalid.fields().iter().map(|f| (f.field.as_str(), f.code.as_str())).collect();
        assert_eq!(fields, [("name", "pattern"), ("permissions[1]", "unknown")]);

        roles.create(&tenant, Actor::system(), input("editor", &[])).await.unwrap();
        let taken = roles.create(&tenant, Actor::system(), input("editor", &[])).await.unwrap_err();
        assert_eq!(taken.kind(), ErrorKind::Conflict);
        assert_eq!(taken.code(), "auth.role_name_taken");
        let admin = roles.create(&tenant, Actor::system(), input("admin", &[])).await.unwrap_err();
        assert_eq!(admin.code(), "auth.role_name_taken");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_cua_nguoi_dung_la_hop_cac_role() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let roles = &services.roles;
        let reader = roles
            .create(&tenant, Actor::system(), input("reader", &["auth.roles.read"]))
            .await
            .unwrap();
        let writer = roles
            .create(&tenant, Actor::system(), input("writer", &["notes.write"]))
            .await
            .unwrap();
        let ada = user(&services, "ada@example.com").await;

        assert_eq!(
            roles.principal(&tenant, ada).await.unwrap().permissions(),
            Vec::<String>::new()
        );
        let assigned = roles
            .set_user_roles(&tenant, Actor::system(), ada, vec![writer.id, reader.id])
            .await
            .unwrap();

        let names: Vec<&str> = assigned.iter().map(|role| role.name.as_str()).collect();
        assert_eq!(names, ["reader", "writer"]);
        let principal = roles.principal(&tenant, ada).await.unwrap();
        assert_eq!(principal.permissions(), ["auth.roles.read", "notes.write"]);
        assert!(principal.has(&NOTES_WRITE));
        assert_eq!(roles.user_roles(&tenant, ada).await.unwrap(), assigned);

        // Sửa role: người có role nhận permission mới ngay.
        roles
            .update(&tenant, Actor::system(), writer.id, input("writer", &[]), None)
            .await
            .unwrap();
        assert!(!roles.principal(&tenant, ada).await.unwrap().has(&NOTES_WRITE));

        let admin = admin_role(roles, &tenant).await;
        roles.set_user_roles(&tenant, Actor::system(), ada, vec![admin.id]).await.unwrap();
        assert!(roles.principal(&tenant, ada).await.unwrap().has_all_permissions());
    })
    .await
    .unwrap();
}

// Câu gộp của đường nóng cho cùng quyền với `principal`, kèm đúng dòng người dùng.
#[tokio::test]
async fn nguoi_dung_kem_quyen_trong_mot_cau_khop_principal() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let roles = &services.roles;
        let ada = user(&services, "ada@example.com").await;
        assert!(roles.user_principal(&tenant, Uuid::now_v7()).await.unwrap().is_none());

        // Chưa có role: vẫn ra người dùng (LEFT JOIN), không permission nào.
        let (found, principal) = roles.user_principal(&tenant, ada).await.unwrap().unwrap();
        assert_eq!((found.id, found.email.as_str()), (ada, "ada@example.com"));
        assert!(principal.permissions().is_empty());
        assert!(!principal.has_all_permissions());

        let reader = roles
            .create(&tenant, Actor::system(), input("reader", &["auth.roles.read"]))
            .await
            .unwrap();
        let writer = roles
            .create(&tenant, Actor::system(), input("writer", &["notes.write"]))
            .await
            .unwrap();
        let empty = roles.create(&tenant, Actor::system(), input("empty", &[])).await.unwrap();
        let mut guarded = input("guarded", &["auth.users.read"]);
        guarded.requires_mfa = true;
        let guarded = roles.create(&tenant, Actor::system(), guarded).await.unwrap();
        let held = vec![reader.id, writer.id, empty.id, guarded.id];
        roles.set_user_roles(&tenant, Actor::system(), ada, held).await.unwrap();
        let (_, principal) = roles.user_principal(&tenant, ada).await.unwrap().unwrap();
        // Role bắt buộc MFA mà chưa bật MFA: quyền của role đó bị giữ, như `principal`.
        assert_eq!(principal.permissions(), ["auth.roles.read", "notes.write"]);
        // Quyền tiềm năng (`principal`, so bao trùm người bị tác động) tính cả role đang chờ MFA.
        assert_eq!(
            roles.principal(&tenant, ada).await.unwrap().permissions(),
            ["auth.roles.read", "auth.users.read", "notes.write"]
        );

        let admin = admin_role(roles, &tenant).await;
        roles.set_user_roles(&tenant, Actor::system(), ada, vec![admin.id]).await.unwrap();
        let (_, principal) = roles.user_principal(&tenant, ada).await.unwrap().unwrap();
        assert!(principal.has_all_permissions());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gan_role_cho_nguoi_hay_role_khong_ton_tai() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let ada = user(&services, "ada@example.com").await;

        let no_user =
            services.roles.set_user_roles(&tenant, Actor::system(), Uuid::now_v7(), vec![]).await;
        let no_role = services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada, vec![Uuid::now_v7()])
            .await;
        let read_no_user = services.roles.user_roles(&tenant, Uuid::now_v7()).await;

        assert_eq!(no_user.unwrap_err().code(), "auth.user_not_found");
        assert_eq!(no_role.unwrap_err().fields()[0].code, "unknown");
        assert_eq!(read_no_user.unwrap_err().code(), "auth.user_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_bo_duoc_admin_cuoi_cung() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let roles = &services.roles;
        let admin = admin_role(roles, &tenant).await;
        let ada = user(&services, "ada@example.com").await;
        let bob = user(&services, "bob@example.com").await;
        roles.set_user_roles(&tenant, Actor::system(), ada, vec![admin.id]).await.unwrap();

        let error = roles.set_user_roles(&tenant, Actor::system(), ada, vec![]).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict);
        assert_eq!(error.code(), "auth.last_admin");
        assert!(roles.principal(&tenant, ada).await.unwrap().has_all_permissions());

        // Có admin khác thì bỏ được.
        roles.set_user_roles(&tenant, Actor::system(), bob, vec![admin.id]).await.unwrap();
        roles.set_user_roles(&tenant, Actor::system(), ada, vec![]).await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhiều request thay role của CÙNG một người dùng cùng lúc: mọi request thành
/// công, và kết quả cuối là đúng danh sách của một request nào đó (không trộn) —
/// trên cả hai database.
#[tokio::test]
async fn gan_role_dong_thoi_khong_tron_lan() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let roles = services.roles.clone();
        let ada = user(&services, "ada@example.com").await;
        let mut sets = Vec::new();
        for index in 0..4 {
            let first = roles
                .create(&tenant, Actor::system(), input(&format!("a{index}"), &[]))
                .await
                .unwrap()
                .id;
            let second = roles
                .create(&tenant, Actor::system(), input(&format!("b{index}"), &[]))
                .await
                .unwrap()
                .id;
            sets.push(BTreeSet::from([first, second]));
        }

        let attempts: Vec<_> = sets
            .iter()
            .map(|set| {
                let roles: Arc<RoleService> = roles.clone();
                let ids: Vec<Uuid> = set.iter().copied().collect();
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    roles.set_user_roles(&tenant, Actor::system(), ada, ids).await
                })
            })
            .collect();
        for attempt in attempts {
            attempt.await.unwrap().unwrap();
        }

        let last: BTreeSet<Uuid> =
            roles.user_roles(&tenant, ada).await.unwrap().into_iter().map(|role| role.id).collect();
        assert!(sets.contains(&last), "{last:?}");
    })
    .await
    .unwrap();
}

// deny thắng allow — role cấm một permission thì không role nào khác của người dùng,
// kể cả role toàn quyền `admin`, cấp lại được; lỗi nêu rõ lý do `denied_by_role`.
#[tokio::test]
async fn deny_thang_allow() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());
        let mut intern = input("intern", &["notes.write"]);
        intern.denies = vec!["auth.roles.manage".to_owned()];
        let intern = roles.create(&tenant, Actor::system(), intern).await.unwrap();
        assert_eq!(intern.denies, ["auth.roles.manage"]);
        let manager = roles
            .create(&tenant, Actor::system(), input("manager", &["auth.roles.manage"]))
            .await
            .unwrap();
        let ann = user(&services, "ann@example.com").await;

        // Role khác cấp, role thực tập cấm: cấm thắng.
        roles
            .set_user_roles(&tenant, Actor::system(), ann, vec![manager.id, intern.id])
            .await
            .unwrap();
        let principal = roles.principal(&tenant, ann).await.unwrap();
        assert!(principal.has(&NOTES_WRITE));
        let manage = crate::permissions::ROLES_MANAGE;
        let refused = principal.require(&manage).unwrap_err();
        assert_eq!(refused.code(), "permission_denied");
        assert_eq!(refused.reason(), Some("denied_by_role"));
        assert!(!principal.permissions().contains(&"auth.roles.manage".to_owned()));

        // Kể cả role toàn quyền: có mọi permission khác, trừ phần bị cấm. Ann chưa phải quản trị
        // viên duy nhất: Bob giữ `admin`.
        let admin = admin_role(&roles, &tenant).await;
        let bob = user(&services, "bob@example.com").await;
        roles.set_user_roles(&tenant, Actor::system(), bob, vec![admin.id]).await.unwrap();
        roles
            .set_user_roles(&tenant, Actor::system(), ann, vec![admin.id, intern.id])
            .await
            .unwrap();
        let principal = roles.principal(&tenant, ann).await.unwrap();
        assert!(!principal.has_all_permissions());
        assert!(principal.has(&crate::permissions::USERS_READ));
        assert_eq!(principal.require(&manage).unwrap_err().reason(), Some("denied_by_role"));

        // Quản trị viên còn đủ mọi permission cuối cùng (Bob) không nhận role cấm, và role Bob giữ
        // không thêm được permission cấm: không còn ai quản lý được hệ thống.
        let mut both = vec![admin.id, intern.id];
        let error = roles.set_user_roles(&tenant, Actor::system(), bob, both.clone()).await;
        assert_eq!(error.unwrap_err().code(), "auth.last_admin");
        both.retain(|id| *id != intern.id);
        let helper = roles.create(&tenant, Actor::system(), input("helper", &[])).await.unwrap();
        both.push(helper.id);
        roles.set_user_roles(&tenant, Actor::system(), bob, both).await.unwrap();
        let mut deny = input("helper", &[]);
        deny.denies = vec!["notes.write".to_owned()];
        let error = roles.update(&tenant, Actor::system(), helper.id, deny, None).await;
        assert_eq!(error.unwrap_err().code(), "auth.last_admin");
        roles.set_user_roles(&tenant, Actor::system(), ann, vec![admin.id]).await.unwrap();

        // Thiếu hẳn thì lý do là `missing`.
        roles.set_user_roles(&tenant, Actor::system(), ann, vec![intern.id]).await.unwrap();
        let principal = roles.principal(&tenant, ann).await.unwrap();
        let missing = crate::permissions::USERS_READ;
        assert_eq!(principal.require(&missing).unwrap_err().reason(), Some("missing"));

        // Một role không vừa cấp vừa cấm cùng permission; permission lạ bị từ chối.
        let mut both = input("both", &["notes.write"]);
        both.denies = vec!["notes.write".to_owned(), "nope.read".to_owned()];
        let error = roles.create(&tenant, Actor::system(), both).await.unwrap_err();
        let codes: Vec<(&str, &str)> = error
            .fields()
            .iter()
            .map(|field| (field.field.as_str(), field.code.as_str()))
            .collect();
        assert_eq!(codes, [("denies[0]", "conflict"), ("denies[1]", "unknown")]);

        // Role `admin` dựng sẵn không nhận permission cấm.
        let mut boss = input("admin", &[]);
        boss.description = admin.description.clone();
        boss.denies = vec!["notes.write".to_owned()];
        let error = roles.update(&tenant, Actor::system(), admin.id, boss, None).await.unwrap_err();
        assert_eq!(error.code(), "auth.role_builtin");
    })
    .await
    .unwrap();
}

/// Gán role cho một người và xoá chính role đó cùng lúc, nhiều lượt: mọi lần chạy kết thúc gọn (thành công, hay "không
/// có role này" khi role đã bị xoá trước) — không deadlock, không lỗi ràng buộc, nhờ thứ tự khoá chung (dòng người dùng →
/// role toàn quyền → dòng role → membership). Cả SQLite và Postgres.
#[tokio::test]
async fn gan_role_va_xoa_role_dong_thoi_khong_ket() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());
        let ada = user(&services, "ada@example.com").await;
        for round in 0..8 {
            let role = roles
                .create(&tenant, Actor::system(), input(&format!("r{round}"), &[]))
                .await
                .unwrap();
            let (assigned, deleted) = tokio::join!(
                roles.set_user_roles(&tenant, Actor::system(), ada, vec![role.id]),
                roles.delete(&tenant, Actor::system(), role.id),
            );
            deleted.unwrap();
            if let Err(error) = assigned {
                assert_eq!(error.kind(), ErrorKind::Validation, "{error:?}");
            }
            assert!(roles.user_roles(&tenant, ada).await.unwrap().is_empty());
        }
    })
    .await
    .unwrap();
}

/// Hai lần sửa cùng một role cùng lúc nối đuôi nhau: mỗi lần đọc role SAU lần trước đã commit (khoá dòng trước khi
/// đọc), nên đúng hai event `role_updated`, lần sau ghi trước-sau khớp với lần trước. Cả SQLite và Postgres.
#[tokio::test]
async fn sua_role_dong_thoi_noi_duoi() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (roles, tenant) = (services.roles.clone(), services.tenant.clone());
        let role = roles.create(&tenant, Actor::system(), input("editors", &[])).await.unwrap();
        let (first, second) = tokio::join!(
            roles.update(&tenant, Actor::system(), role.id, input("editors-a", &[]), None),
            roles.update(&tenant, Actor::system(), role.id, input("editors-b", &[]), None),
        );
        first.unwrap();
        second.unwrap();
        let rows: Vec<(String,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT payload FROM auth_events WHERE tenant_id = :tenant AND name = 'auth.role_updated' ORDER BY id")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let names: Vec<(String, String)> = rows
            .iter()
            .map(|(data,)| {
                let value: serde_json::Value = serde_json::from_str(data).unwrap();
                (value["before"]["name"].as_str().unwrap().to_owned(), value["after"]["name"].as_str().unwrap().to_owned())
            })
            .collect();
        // Lần sau thấy đúng tên lần trước vừa ghi.
        assert_eq!(names[0].0, "editors", "{names:?}");
        assert_eq!(names[1].0, names[0].1, "{names:?}");
    })
    .await
    .unwrap();
}
