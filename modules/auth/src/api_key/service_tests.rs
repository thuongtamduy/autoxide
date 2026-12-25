//! Test của service API key (tách khỏi `service.rs`).

use super::*;
use crate::api_key::tenant_of;
use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::TestDatabase;

use crate::api::{Accounts, NewAccount};
use crate::role::RoleInput;
use crate::testing::Services;
use crate::user::UserChanges;

/// Khách đọc theo độ dài cố định: phần ngẫu nhiên có `_` vẫn đúng; access token và chuỗi dạng
/// cũ `axk_…` (không mang khách) không phải key; `axk1_` sai dạng là key sai.
#[test]
fn doc_khach_trong_key() {
    let id = Uuid::now_v7();
    let hex = id.simple();
    let key = format!("axk1_{hex}_ab_cd-ef");
    assert_eq!(tenant_of(&key).unwrap(), Some(TenantId::from_uuid(id)));
    assert_eq!(tenant_of("axk_abc").unwrap(), None);
    assert_eq!(tenant_of("eyJhbGciOiJIUzI1NiJ9.e30.sig").unwrap(), None);
    let upper = format!("axk1_{}_x", hex.to_string().to_uppercase());
    let short = format!("axk1_{}_x", &hex.to_string()[..31]);
    for bad in [
        format!("axk1_{hex}_"),
        format!("axk1_{hex}x"),
        format!("axk1_{hex}"),
        upper,
        short,
        "axk1_".to_owned(),
        format!("axk1_{}_x", "g".repeat(32)),
    ] {
        assert_eq!(tenant_of(&bad).unwrap_err().code(), "auth.invalid_api_key", "{bad}");
    }
}

/// Người dùng `ada` có role cấp `auth.users.read` và `auth.roles.read`.
async fn setup(test: &TestDatabase) -> (Services, Principal) {
    let services = crate::testing::services(test).await;
    let tenant = services.tenant.clone();
    let ada = NewAccount {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
        admin: false,
    };
    let ada = Accounts::create(services.users.as_ref(), &services.tenant, ada).await.unwrap();
    let role = services
        .roles
        .create(
            &tenant,
            Actor::system(),
            RoleInput {
                denies: Vec::new(),
                requires_mfa: false,
                grants: Vec::new(),
                name: "reader".to_owned(),
                description: String::new(),
                permissions: vec!["auth.users.read".to_owned(), "auth.roles.read".to_owned()],
            },
        )
        .await
        .unwrap();
    services.roles.set_user_roles(&tenant, Actor::system(), ada.id, vec![role.id]).await.unwrap();
    let principal = services.roles.principal(&tenant, ada.id).await.unwrap();
    (services, principal)
}

fn new_key(permissions: &[&str]) -> NewApiKey {
    NewApiKey {
        records: None,
        allowed_ips: Vec::new(),
        kind: autoxide_kernel::access::ActorKind::Human,
        org_id: None,
        name: "agent".to_owned(),
        permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
        expires_at: None,
        current_password: PASSWORD.to_owned(),
        second_factor: None,
    }
}

const PASSWORD: &str = "correct horse battery staple";

#[tokio::test]
async fn tao_key_roi_xac_thuc_bang_no() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();

        let created =
            services.api_keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();

        // `axk1_<ID khách>_<phần ngẫu nhiên>`; phần nhận diện là đầu phần ngẫu nhiên.
        let head = format!("axk1_{}_", tenant.id().as_uuid().simple());
        assert!(created.secret.starts_with(&head), "{}", created.secret);
        assert_eq!(created.secret.len(), head.len() + 43);
        assert_eq!(created.key.prefix, format!("axk1_…{}", &created.secret[head.len()..][..8]));
        assert_eq!(tenant_of(&created.secret).unwrap(), Some(tenant.id()));
        assert_eq!(created.key.permissions, ["auth.users.read"]);
        let principal = services
            .api_keys
            .authenticate(
                &tenant,
                &created.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap();
        assert_eq!(principal.user_id(), ada.user_id());
        assert_eq!(principal.api_key_id(), Some(created.key.id));
        // Key chỉ có đúng những gì ghi trên nó, dù chủ key có nhiều hơn.
        assert!(principal.allows("auth.users.read"));
        assert!(!principal.allows("auth.roles.read"));

        let page = services
            .api_keys
            .list(&tenant, ada.user_id(), &PageRequest::first(10, Order::Desc))
            .await
            .unwrap();
        assert_eq!(page.data.len(), 1);
        assert!(page.data[0].last_used_at.is_some());
    })
    .await
    .unwrap();
}

/// Loại key: key `agent` xác thực thành bên làm `Agent`, giữ qua danh sách.
#[tokio::test]
async fn key_agent_la_ben_lam_agent() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let mut input = new_key(&["auth.users.read"]);
        input.kind = ActorKind::Agent;
        let created = services.api_keys.create(&tenant, &ada, input).await.unwrap();
        assert_eq!(created.key.kind, ActorKind::Agent);
        let principal = services
            .api_keys
            .authenticate(
                &tenant,
                &created.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap();
        assert_eq!(principal.actor_kind(), ActorKind::Agent);
        assert_eq!(autoxide_kernel::event::Actor::from(&principal).kind(), "agent");
        let page = services
            .api_keys
            .list(&tenant, ada.user_id(), &PageRequest::first(10, Order::Desc))
            .await
            .unwrap();
        assert_eq!(page.data[0].kind, ActorKind::Agent);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn key_khong_vuot_quyen_chu_key() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let past = Timestamp::now() - Duration::from_hours(1);
        let input = NewApiKey {
            records: None,
            allowed_ips: Vec::new(),
            kind: autoxide_kernel::access::ActorKind::Human,
            org_id: None,
            name: " ".to_owned(),
            permissions: vec![
                "auth.users.read".to_owned(),
                "auth.roles.manage".to_owned(),
                "nope.read".to_owned(),
            ],
            expires_at: Some(past),
            current_password: PASSWORD.to_owned(),
            second_factor: None,
        };

        let error = services.api_keys.create(&tenant, &ada, input).await.unwrap_err();

        let fields: Vec<(&str, &str)> =
            error.fields().iter().map(|f| (f.field.as_str(), f.code.as_str())).collect();
        assert_eq!(
            fields,
            [
                ("name", "length"),
                ("permissions[1]", "not_granted"),
                ("permissions[2]", "unknown"),
                ("expires_at", "past"),
            ]
        );
        let empty = services.api_keys.create(&tenant, &ada, new_key(&[])).await.unwrap_err();
        assert_eq!(empty.fields()[0].field, "permissions");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chu_key_mat_quyen_hay_bi_khoa_thi_key_mat_theo() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let created =
            services.api_keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();

        services
            .roles
            .set_user_roles(&tenant, Actor::system(), ada.user_id(), vec![])
            .await
            .unwrap();
        let after_role = services
            .api_keys
            .authenticate(
                &tenant,
                &created.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap();
        assert!(!after_role.allows("auth.users.read"));

        let disable = UserChanges { name: None, disabled: Some(true), ..Default::default() };
        services
            .users
            .update(&tenant, Actor::system(), ada.user_id(), disable, None)
            .await
            .unwrap();
        let error = services
            .api_keys
            .authenticate(
                &tenant,
                &created.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.user_disabled");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_hoi_va_het_han() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let keys = &services.api_keys;
        let revoked = keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();
        let expiring = keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();

        // `credential_active` (bộ xác thực): còn dòng key là chưa thu hồi.
        assert!(crate::api_key::exists(&tenant, revoked.key.id).await.unwrap());
        assert!(!crate::api_key::exists(&tenant, Uuid::now_v7()).await.unwrap());
        // Người khác không thu hồi được key của Ada.
        let other = keys
            .revoke(&tenant, &Principal::new(Uuid::now_v7(), []), revoked.key.id)
            .await
            .unwrap_err();
        assert_eq!(other.code(), "auth.api_key_not_found");
        keys.revoke(&tenant, &ada, revoked.key.id).await.unwrap();
        let error = keys
            .authenticate(
                &tenant,
                &revoked.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unauthenticated);
        assert_eq!(error.code(), "auth.invalid_api_key");
        assert!(!crate::api_key::exists(&tenant, revoked.key.id).await.unwrap(), "revoked");

        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<KeyRow>()
            .set(KeyRow::EXPIRES_AT, Some(Timestamp::now()))
            .filter(KeyRow::ID.eq(expiring.key.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let error = keys
            .authenticate(
                &tenant,
                &expiring.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.api_key_expired");
        // Hết hạn không phải thu hồi: thứ key đã dựng (luật, webhook nhánh) giữ quyền lúc đó.
        assert!(crate::api_key::exists(&tenant, expiring.key.id).await.unwrap());
        assert_eq!(
            keys.authenticate(
                &tenant,
                "axk_nope",
                &crate::role::conditions::RequestFacts::new(None)
            )
            .await
            .unwrap_err()
            .code(),
            "auth.invalid_api_key"
        );
    })
    .await
    .unwrap();
}

// mọi key có hạn (mặc định là trần), không vượt trần; key khai dải IP chỉ dùng được
// từ các dải đó.
#[tokio::test]
async fn key_co_han_bat_buoc_va_gioi_han_dai_ip() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let keys = &services.api_keys;
        let before = Timestamp::now();
        let plain = keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();
        let expires = plain.key.expires_at.unwrap();
        assert!(expires >= before + Duration::from_days(DEFAULT_MAX_DAYS));
        assert!(plain.key.allowed_ips.is_empty());

        let mut far = new_key(&["auth.users.read"]);
        far.expires_at = Some(Timestamp::now() + Duration::from_days(DEFAULT_MAX_DAYS + 1));
        far.allowed_ips = vec!["not an address".to_owned()];
        let error = keys.create(&tenant, &ada, far).await.unwrap_err();
        let fields: Vec<(&str, &str)> = error
            .fields()
            .iter()
            .map(|field| (field.field.as_str(), field.code.as_str()))
            .collect();
        assert_eq!(fields, [("expires_at", "too_far"), ("allowed_ips[0]", "invalid")]);

        let mut fenced = new_key(&["auth.users.read"]);
        fenced.allowed_ips = vec!["203.0.113.0/24".to_owned(), "2001:db8::1".to_owned()];
        let fenced = keys.create(&tenant, &ada, fenced).await.unwrap();
        assert_eq!(fenced.key.allowed_ips, ["203.0.113.0/24", "2001:db8::1/128"]);
        let listed =
            keys.list(&tenant, ada.user_id(), &PageRequest::first(10, Order::Desc)).await.unwrap();
        let row = listed.data.iter().find(|key| key.id == fenced.key.id).unwrap();
        assert_eq!(row.allowed_ips, fenced.key.allowed_ips);

        let principal = keys
            .authenticate(
                &tenant,
                &fenced.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap();
        assert!(principal.admits(Some("203.0.113.9".parse().unwrap())).is_ok());
        assert!(principal.admits(Some("2001:db8::1".parse().unwrap())).is_ok());
        let outside = principal.admits(Some("198.51.100.1".parse().unwrap())).unwrap_err();
        assert_eq!(outside.code(), "network_not_allowed");
        assert!(principal.admits(None).is_err(), "không biết địa chỉ thì không đoán");
        let open = keys
            .authenticate(&tenant, &plain.secret, &crate::role::conditions::RequestFacts::new(None))
            .await
            .unwrap();
        assert!(open.admits(None).is_ok(), "key không khai dải: mọi nơi");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn api_key_khong_tao_duoc_api_key() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let created =
            services.api_keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();
        let via_key = services
            .api_keys
            .authenticate(
                &tenant,
                &created.secret,
                &crate::role::conditions::RequestFacts::new(None),
            )
            .await
            .unwrap();

        let error = services
            .api_keys
            .create(&tenant, &via_key, new_key(&["auth.users.read"]))
            .await
            .unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Forbidden);
        assert_eq!(error.code(), "auth.api_key_cannot_create_keys");
    })
    .await
    .unwrap();
}

/// Token OAuth của client làm thay người dùng không phải phiên đăng nhập: không tạo,
/// không duyệt API key, dù người dùng có quyền.
#[tokio::test]
async fn token_oauth_khong_tao_khong_duyet_duoc_api_key() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let oauth = ada.clone().with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(
            Uuid::now_v7(),
            "https://client.example/app.json",
            "https://api.example.com/api/v1",
        ));
        let error = services
            .api_keys
            .create(&tenant, &oauth, new_key(&["auth.users.read"]))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.api_key_cannot_create_keys");
        // Người duyệt có đủ quyền nhưng gọi bằng token OAuth.
        let approver = Principal::with_all_permissions(ada.user_id())
            .in_tenant(tenant.id())
            .with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(
                Uuid::now_v7(),
                "https://client.example/app.json",
                "https://api.example.com/api/v1",
            ));
        let error =
            services.api_keys.approve(&tenant, &approver, Uuid::now_v7()).await.unwrap_err();
        assert_eq!(error.code(), "auth.api_key_cannot_approve_keys");
        assert_eq!(
            crate::access::require_session(&oauth).unwrap_err().code(),
            "auth.session_required"
        );
    })
    .await
    .unwrap();
}

/// Nhiều request dùng cùng một key cùng lúc (mỗi request có thể ghi lần dùng gần
/// nhất): mọi request đều được nhận — trên cả hai database.
#[tokio::test]
async fn dung_key_dong_thoi() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let created =
            services.api_keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();

        let attempts: Vec<_> = (0..8)
            .map(|_| {
                let keys = services.api_keys.clone();
                let secret = created.secret.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move {
                    keys.authenticate(
                        &tenant,
                        &secret,
                        &crate::role::conditions::RequestFacts::new(None),
                    )
                    .await
                })
            })
            .collect();
        for attempt in attempts {
            assert!(attempt.await.unwrap().unwrap().allows("auth.users.read"));
        }
    })
    .await
    .unwrap();
}

/// Tạo key xác nhận bằng mã TOTP (không chốt mật khẩu) bằng một phiên đã kết thúc giữa lúc xác thực request và lúc ghi
/// (mật khẩu đổi chen vào): không tạo key. Phiên còn sống thì tạo được.
#[tokio::test]
async fn tao_key_bang_phien_vua_ket_thuc_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let id = ada.user_id();
        let totp = services.mfa.start_totp(&tenant, id, "ada@example.com").await.unwrap();
        let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let code = |at: u64| crate::mfa::service::tests::code_at(&totp.secret, at);
        services.mfa.confirm_totp(&tenant, id, &code(now), None).await.unwrap();
        let session = services.sessions.open_session(&tenant, id, "test", None).await.unwrap();
        let stale = ada.clone().with_session(session.session_id);
        let new_password = "a long and unusual passphrase";
        services
            .users
            .write_password(
                &tenant,
                Actor::user(id),
                id,
                "new_password",
                new_password.to_owned(),
                crate::user::PasswordWrite::Change,
            )
            .await
            .unwrap();

        let by_code = NewApiKey {
            current_password: String::new(),
            second_factor: Some(super::Reauth::Totp(code(now + 30))),
            ..new_key(&["auth.users.read"])
        };
        let refused = services.api_keys.create(&tenant, &stale, by_code).await.err().unwrap();
        assert_eq!(refused.code(), "auth.session_ended", "{refused:?}");
        let first = PageRequest::first(10, Order::Desc);
        let page = services.api_keys.list(&tenant, id, &first).await.unwrap();
        assert!(page.data.is_empty(), "không key nào được tạo");

        let session = services.sessions.open_session(&tenant, id, "test", None).await.unwrap();
        let live = ada.clone().with_session(session.session_id);
        let by_password = NewApiKey {
            current_password: new_password.to_owned(),
            ..new_key(&["auth.users.read"])
        };
        services.api_keys.create(&tenant, &live, by_password).await.unwrap();
    })
    .await
    .unwrap();
}

/// Chèn thẳng `count` dòng key của `owner` với tiền tố hiển thị `prefix` (dựng trần mà không tạo hàng trăm key qua
/// service); trả id các dòng.
async fn insert_rows(services: &Services, owner: Uuid, prefix: &str, count: i64) -> Vec<Uuid> {
    let tenant = &services.tenant;
    let transaction = tenant.db().begin_write().await.unwrap();
    let mut ids = Vec::new();
    for _ in 0..count {
        let id = Uuid::now_v7();
        transaction
            .insert(KeyRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                user_id: owner,
                name: "old".to_owned(),
                prefix: prefix.to_owned(),
                key_hash: token::sha256(&id.to_string()),
                expires_at: None,
                allowed_ips: None,
                rotated_from: None,
                org_id: None,
                last_used_at: None,
                created_at: Timestamp::now(),
                kind: "human".to_owned(),
                status: "active".to_owned(),
                approved_by: None,
                approved_at: None,
                records_only: false,
                expiry_noticed_at: None,
            })
            .exec()
            .await
            .unwrap();
        ids.push(id);
    }
    transaction.commit().await.unwrap();
    ids
}

/// Dòng dạng cũ `axk_…` (chuỗi không còn xác thực được) không tính vào trần số key và không là credential còn hiệu lực;
/// dòng dạng hiện hành vẫn tính đủ trần.
#[tokio::test]
async fn dong_key_dang_cu_khong_tinh_vao_tran() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let legacy = insert_rows(&services, ada.user_id(), "axk_abcdefgh", MAX_KEYS_PER_USER).await;
        assert!(!crate::api_key::exists(&tenant, legacy[0]).await.unwrap(), "dòng dạng cũ");
        let made = services.api_keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await;
        assert!(made.is_ok(), "dòng dạng cũ không tính vào trần: {made:?}");

        insert_rows(&services, ada.user_id(), "axk1_…abcd", MAX_KEYS_PER_USER - 1).await;
        let error = services
            .api_keys
            .create(&tenant, &ada, new_key(&["auth.users.read"]))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "auth.api_key_limit");
    })
    .await
    .unwrap();
}

fn rotation() -> crate::api_key::Rotation {
    crate::api_key::Rotation {
        overlap_hours: 1,
        expires_at: None,
        current_password: PASSWORD.to_owned(),
        second_factor: None,
    }
}

/// Đủ trần: xoay vòng một key được (trừ đúng key bị thay); key đã bị thay còn hạn vẫn tính, nên xoay tiếp key mới, xoay
/// lại key cũ hay xoay một dòng dạng cũ đều bị chặn — tới khi key đã bị thay hết hạn.
#[tokio::test]
async fn xoay_vong_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let keys = &services.api_keys;
        let first = keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap();
        insert_rows(&services, ada.user_id(), "axk1_…abcd", MAX_KEYS_PER_USER - 1).await;
        let full = keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await.unwrap_err();
        assert_eq!(full.code(), "auth.api_key_limit");

        let second = keys.rotate(&tenant, &ada, first.key.id, rotation()).await.unwrap();
        let chained = keys.rotate(&tenant, &ada, second.key.id, rotation()).await.unwrap_err();
        assert_eq!(chained.code(), "auth.api_key_limit", "xoay nối tiếp");
        let again = keys.rotate(&tenant, &ada, first.key.id, rotation()).await.unwrap_err();
        assert_eq!(again.code(), "auth.api_key_limit", "key đã bị thay");
        let legacy = insert_rows(&services, ada.user_id(), "axk_abcdefgh", 1).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .insert(KeyPermissionRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                api_key_id: legacy[0],
                permission: "auth.users.read".to_owned(),
            })
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let old = keys.rotate(&tenant, &ada, legacy[0], rotation()).await.unwrap_err();
        assert_eq!(old.code(), "auth.api_key_limit", "dòng dạng cũ: {old:?}");

        // Key đã bị thay hết hạn: không còn tính, xoay tiếp được.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<KeyRow>()
            .set(KeyRow::EXPIRES_AT, Some(Timestamp::now()))
            .filter(KeyRow::ID.eq(first.key.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        keys.rotate(&tenant, &ada, second.key.id, rotation()).await.unwrap();
    })
    .await
    .unwrap();
}

/// Còn đúng một chỗ dưới trần: nhiều lần tạo key cùng lúc (nhiều thread) thì chỉ một thành công — đếm trong transaction,
/// sau khoá dòng người dùng. Vài vòng, mỗi vòng gỡ key vừa tạo để lại còn một chỗ. Cả hai database.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tao_key_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        insert_rows(&services, ada.user_id(), "axk1_…abcd", MAX_KEYS_PER_USER - 1).await;
        for round in 0..4 {
            let mut tasks = Vec::new();
            // Ba lần mỗi vòng: nhiều hơn thì chốt chống dò mật khẩu (`check_password`) chặn trước khi tới trần.
            for _ in 0..3 {
                let (keys, tenant, ada) = (services.api_keys.clone(), tenant.clone(), ada.clone());
                tasks.push(tokio::spawn(async move {
                    keys.create(&tenant, &ada, new_key(&["auth.users.read"])).await
                }));
            }
            let mut made = Vec::new();
            for task in tasks {
                match task.await.unwrap() {
                    Ok(created) => made.push(created.key.id),
                    Err(error) => assert_eq!(error.code(), "auth.api_key_limit", "vòng {round}"),
                }
            }
            assert_eq!(made.len(), 1, "vòng {round}: một chỗ");
            services.api_keys.revoke(&tenant, &ada, made[0]).await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Xoá tài khoản (thu hồi từng key của người đó) và thu hồi một key của chính người đó chạy cùng lúc: cả hai khoá dòng
/// người dùng trước dòng key và khoá ghi chia sẻ, nên không khoá chéo trên Postgres (không lỗi nội bộ); thu hồi hoặc
/// qua, hoặc thấy key đã mất (404).
#[tokio::test]
async fn xoa_tai_khoan_va_thu_hoi_key_cung_luc() {
    TestDatabase::run(async |test| {
        let (services, ada) = setup(test).await;
        let tenant = services.tenant.clone();
        let mut keys = Vec::new();
        for _ in 0..3 {
            let created = services
                .api_keys
                .create(&tenant, &ada, new_key(&["auth.users.read"]))
                .await
                .unwrap();
            keys.push(created.key.id);
        }
        let (deleted, revoked) = tokio::join!(
            services.users.delete(&tenant, Actor::system(), ada.user_id()),
            services.api_keys.revoke(&tenant, &ada, keys[2]),
        );
        deleted.unwrap();
        if let Err(error) = revoked {
            assert_eq!(error.code(), "auth.api_key_not_found", "{error:?}");
        }
        let page = services
            .api_keys
            .list(&tenant, ada.user_id(), &PageRequest::first(10, Order::Desc))
            .await
            .unwrap();
        assert!(page.data.is_empty());
    })
    .await
    .unwrap();
}
