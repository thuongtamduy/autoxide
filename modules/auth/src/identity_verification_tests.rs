//! Xác thực danh tính: hợp đồng `IdentityRecorder` (module nối nhà cung cấp ghi) và `AccountVerification::identities`
//! (module khác hỏi) do `auth` cài; event không mang mã tham chiếu; khoá / xoá tài khoản, cách ly khách, đọc bản vừa
//! commit, ghi đồng thời, đổi khoá gốc, gộp khách; REST và MCP cho chủ tài khoản và quản trị viên. Chạy trên SQLite và
//! Postgres.

use std::sync::Arc;

use autoxide_kernel::access::{
    AccountVerification, IdentityMethod, IdentityRecorder, IdentityVerification, Principal,
};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::response::Problem;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, bearer, call};
use crate::identity_verification::{IdentityVerificationRow, IdentityVerificationService};
use crate::testing::{Services, identity_service, recorded_events};
use crate::tools::admin_tests::{boss, refused, run};
use crate::user::NewUser;

const REFERENCE: &str = "tx-7f3a-991";

fn new_user(email: &str) -> NewUser {
    NewUser { email: email.to_owned(), name: "Ada".to_owned(), password: Some(PASSWORD.to_owned()) }
}

async fn person(services: &Services, tenant: &TenantContext, email: &str) -> Uuid {
    services.users.create(tenant, Actor::system(), new_user(email)).await.unwrap().id
}

/// Giờ cố định trong quá khứ: so được từng giá trị, và không bị kéo về "bây giờ".
fn at(second: i64) -> Timestamp {
    Timestamp::parse_rfc3339("2026-10-01T08:00:00Z").unwrap() + Duration::from_secs(second)
}

fn owner(method: IdentityMethod, second: i64) -> IdentityVerification {
    IdentityVerification::by_owner(method, "acme", at(second)).unwrap()
}

async fn record(
    service: &IdentityVerificationService,
    tenant: &TenantContext,
    user: Uuid,
    identity: &IdentityVerification,
) {
    service.record(tenant, Actor::system(), user, identity.clone(), Some(REFERENCE)).await.unwrap();
}

/// Câu trả lời như module khác nhận: qua trait của kernel.
async fn ask(services: &Services, tenant: &TenantContext, user: Uuid) -> Vec<IdentityVerification> {
    let accounts: Arc<dyn AccountVerification> =
        Arc::new(crate::testing::phone_service(services, None, None));
    accounts.identities(tenant, user).await.unwrap()
}

/// Payload của các event tên `name`.
async fn payloads(services: &Services, name: &str) -> Vec<Value> {
    let events = recorded_events(&services.database).await;
    events
        .iter()
        .filter(|event| event.0 == name)
        .map(|event| serde_json::from_str(&event.3).unwrap())
        .collect()
}

#[tokio::test]
async fn ghi_doc_thay_go_va_event_khong_mang_ma_tham_chieu() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let service = identity_service(&services);
        let ada = person(&services, tenant, "ada@example.com").await;
        assert_eq!(ask(&services, tenant, ada).await, []);

        let first = owner(IdentityMethod::ElectronicId1, 0);
        record(&service, tenant, ada, &first).await;
        assert_eq!(ask(&services, tenant, ada).await, [first.clone()]);
        assert!(first.owner_linked_electronic_id());

        // Ghi lại y hệt (nhà cung cấp gửi lại): không đổi, không thêm event. Chỉ mã tham chiếu đổi: cũng không event.
        record(&service, tenant, ada, &first).await;
        service.record(tenant, Actor::system(), ada, first.clone(), Some("tx-2")).await.unwrap();
        assert_eq!(payloads(&services, "auth.identity_verified").await.len(), 1);
        assert!(service.matches_reference(tenant, ada, "acme", "tx-2").await.unwrap());

        // Phương thức khác thì đứng cạnh, mới nhất trước; cùng phương thức thì thay, kể cả nhà cung cấp.
        let staff =
            IdentityVerification::by_operator(IdentityMethod::InPerson, "front-desk", at(60))
                .unwrap();
        record(&service, tenant, ada, &staff).await;
        assert_eq!(ask(&services, tenant, ada).await, [staff.clone(), first]);
        let again =
            IdentityVerification::by_owner(IdentityMethod::ElectronicId1, "other-id", at(120))
                .unwrap();
        record(&service, tenant, ada, &again).await;
        assert_eq!(ask(&services, tenant, ada).await, [again.clone(), staff]);

        // Nhà cung cấp cũ báo gỡ muộn: không đụng lần xác thực của bên khác. Đúng bên thì chỉ gỡ của bên đó.
        let system = Actor::system();
        assert!(!service.remove(tenant, system, ada, "acme").await.unwrap());
        assert!(service.remove(tenant, system, ada, "front-desk").await.unwrap());
        assert!(!service.remove(tenant, system, ada, "front-desk").await.unwrap());
        assert_eq!(ask(&services, tenant, ada).await, [again]);

        let payload = |method: &str, by_owner: bool, provider: &str, second: i64| {
            json!({
                "method": method, "by_owner": by_owner, "provider": provider,
                "verified_at": serde_json::to_value(at(second)).unwrap(),
            })
        };
        let one = payload("electronic_id_1", true, "acme", 0);
        let two = payload("in_person", false, "front-desk", 60);
        let three = payload("electronic_id_1", true, "other-id", 120);
        assert_eq!(
            payloads(&services, "auth.identity_verified").await,
            [json!({"after": one}), json!({"after": two}), json!({"before": one, "after": three})]
        );
        assert_eq!(
            payloads(&services, "auth.identity_verification_removed").await,
            [json!({"before": two, "after": {"reason": "provider"}})]
        );
    })
    .await
    .unwrap();
}

/// Mã tham chiếu chỉ lưu bản băm có khoá, gắn với tài khoản: đối soát được, không đọc ngược và không nối hai tài khoản.
#[tokio::test]
async fn ma_tham_chieu_chi_luu_ban_bam_va_doi_soat_duoc_sau_khi_doi_khoa() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let (old, new) = (vec![7_u8; 32], vec![9_u8; 32]);
        let keyed = |secrets: SecretKey| IdentityVerificationService {
            secrets,
            outbox: identity_service(&services).outbox,
        };
        let database = services.database.clone();
        let service = keyed(SecretKey::new(database.clone(), Some(old.clone())));
        let ada = person(&services, tenant, "ada@example.com").await;
        let bob = person(&services, tenant, "bob@example.com").await;
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        for user in [ada, bob] {
            record(&service, tenant, user, &identity).await;
        }

        let rows = tenant.db().read_latest().find::<IdentityVerificationRow>().all().await.unwrap();
        let hashes: Vec<String> = rows.into_iter().map(|row| row.reference_hash.unwrap()).collect();
        assert_eq!(hashes.len(), 2);
        assert_ne!(hashes[0], hashes[1], "cùng mã ở hai tài khoản không nối được với nhau");
        assert!(hashes.iter().all(|hash| hash.len() == 64 && !hash.contains(REFERENCE)));

        let matches = async |service: &IdentityVerificationService, provider: &str, code: &str| {
            service.matches_reference(tenant, ada, provider, code).await.unwrap()
        };
        assert!(matches(&service, "acme", REFERENCE).await);
        assert!(!matches(&service, "acme", "tx-other").await);
        assert!(!matches(&service, "other", REFERENCE).await);
        // Đổi khoá gốc, khoá cũ còn giữ: vẫn đối soát được; bỏ khoá cũ thì không.
        let rotated = SecretKey::new(database.clone(), Some(new.clone()));
        assert!(matches(&keyed(rotated.with_previous(vec![old])), "acme", REFERENCE).await);
        let forgotten = SecretKey::new(database, Some(new));
        assert!(!matches(&keyed(forgotten), "acme", REFERENCE).await);

        // Không đưa mã (hay mã trắng): không có gì để khớp, kể cả chuỗi rỗng.
        service.record(tenant, Actor::system(), ada, identity, Some("  ")).await.unwrap();
        assert!(!matches(&service, "acme", "").await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_choi_tai_khoan_khong_co_dich_vu_va_chua_xac_minh_email() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let service = identity_service(&services);
        let refuse = async |user: Uuid| {
            let identity = owner(IdentityMethod::ElectronicId2, 0);
            let refused = service.record(tenant, Actor::system(), user, identity, None).await;
            refused.unwrap_err().code().to_owned()
        };
        assert_eq!(refuse(Uuid::now_v7()).await, "auth.user_not_found");

        let bot = person(&services, tenant, "bot@example.com").await;
        let squatter = person(&services, tenant, "squatter@example.com").await;
        let write = tenant.db().begin_write().await.unwrap();
        use crate::user::entity::{SERVICE, UserRow};
        write
            .update::<UserRow>()
            .set(UserRow::KIND, SERVICE.to_owned())
            .filter(UserRow::ID.eq(bot))
            .exec()
            .await
            .unwrap();
        write
            .update::<UserRow>()
            .set(UserRow::EMAIL_VERIFIED_AT, None)
            .filter(UserRow::ID.eq(squatter))
            .exec()
            .await
            .unwrap();
        crate::pending_registration::mark_pending_in(&write, tenant, squatter).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(refuse(bot).await, "auth.not_a_person");
        assert_eq!(refuse(squatter).await, "auth.email_verification_required");
        assert!(payloads(&services, "auth.identity_verified").await.is_empty());
    })
    .await
    .unwrap();
}

/// Đồng hồ nhà cung cấp chạy nhanh: không lưu giờ ở tương lai. Nano giây không làm một lần ghi thành hai.
#[tokio::test]
async fn gio_o_tuong_lai_va_nano_giay() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, tenant, "ada@example.com").await;
        let later = Timestamp::now() + Duration::from_days(30);
        let identity =
            IdentityVerification::by_owner(IdentityMethod::ElectronicId, "acme", later).unwrap();
        record(&identity_service(&services), tenant, ada, &identity).await;
        let stored = ask(&services, tenant, ada).await.remove(0);
        assert!(stored.verified_at() <= Timestamp::now());

        // Giờ có nano giây (nhà cung cấp gửi vậy) ghi hai lần vẫn là một: database chỉ giữ micro giây.
        let precise = Timestamp::parse_rfc3339("2026-10-01T08:00:00.123456789Z").unwrap();
        let identity =
            IdentityVerification::by_owner(IdentityMethod::ElectronicId, "acme", precise).unwrap();
        for _ in 0..2 {
            record(&identity_service(&services), tenant, ada, &identity).await;
        }
        assert_eq!(payloads(&services, "auth.identity_verified").await.len(), 2);
    })
    .await
    .unwrap();
}

/// Phương thức do bản mới hơn ghi mà bản này không biết: không bao giờ đọc thành định danh điện tử.
#[tokio::test]
async fn phuong_thuc_la_doc_thanh_other() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, tenant, "ada@example.com").await;
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        record(&identity_service(&services), tenant, ada, &identity).await;
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<IdentityVerificationRow>()
            .set(IdentityVerificationRow::METHOD, "electronic_id_9".to_owned())
            .filter(IdentityVerificationRow::USER_ID.eq(ada))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let stored = ask(&services, tenant, ada).await.remove(0);
        assert_eq!(stored.method(), &IdentityMethod::Other("electronic_id_9".into()));
        assert!(!stored.owner_linked_electronic_id());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_hay_xoa_tai_khoan_thi_het_xac_thuc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let service = identity_service(&services);
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        let ada = person(&services, tenant, "ada@example.com").await;
        record(&service, tenant, ada, &identity).await;
        record(&service, tenant, ada, &owner(IdentityMethod::IdCardChip, 1)).await;
        let write = tenant.db().begin_write().await.unwrap();
        services.users.lock_out_in(tenant, &write, Actor::system(), ada).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(ask(&services, tenant, ada).await, []);
        let removed = payloads(&services, "auth.identity_verification_removed").await;
        assert_eq!(removed.len(), 2, "mỗi phương thức một event");
        assert!(removed.iter().all(|event| event["after"]["reason"] == "locked_out"));

        let bob = person(&services, tenant, "bob@example.com").await;
        record(&service, tenant, bob, &identity).await;
        services.users.delete(tenant, Actor::system(), bob).await.unwrap();
        assert_eq!(ask(&services, tenant, bob).await, []);
        let left = tenant.db().read_latest().find::<IdentityVerificationRow>().count().await;
        assert_eq!(left.unwrap(), 0, "xoá tài khoản thì dòng đi theo");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_thay_khong_ghi_khong_go_duoc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let a = &services.tenant;
        let b = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let service = identity_service(&services);
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        let in_a = person(&services, a, "ada@example.com").await;
        let in_b = person(&services, &b, "ada@example.com").await;
        record(&service, a, in_a, &identity).await;

        assert_eq!(ask(&services, &b, in_a).await, []);
        assert_eq!(ask(&services, &b, in_b).await, []);
        assert!(!service.matches_reference(&b, in_a, "acme", REFERENCE).await.unwrap());
        assert!(!service.remove(&b, Actor::system(), in_a, "acme").await.unwrap());
        service.remove_by_administrator(&b, Actor::system(), in_a, None).await.unwrap();
        let refused = service.record(&b, Actor::system(), in_a, identity.clone(), None).await;
        assert_eq!(refused.unwrap_err().code(), "auth.user_not_found");
        assert_eq!(ask(&services, a, in_a).await, [identity]);
    })
    .await
    .unwrap();
}

/// Bản sao đọc bị trễ: vừa gỡ thì câu trả lời là "chưa" ngay, vừa xác thực thì "rồi" ngay.
#[tokio::test]
async fn doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let service = identity_service(&services);
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        let ada = person(&services, tenant, "ada@example.com").await;
        let bob = person(&services, tenant, "bob@example.com").await;
        record(&service, tenant, ada, &identity).await;

        test.freeze_reads(&services.database).await.unwrap();
        service.remove_by_administrator(tenant, Actor::system(), ada, None).await.unwrap();
        record(&service, tenant, bob, &identity).await;
        assert_eq!(ask(&services, tenant, ada).await, []);
        assert_eq!(ask(&services, tenant, bob).await, [identity]);
        assert!(service.matches_reference(tenant, bob, "acme", REFERENCE).await.unwrap());
        assert!(!service.matches_reference(tenant, ada, "acme", REFERENCE).await.unwrap());
    })
    .await
    .unwrap();
}

/// Nhiều lần ghi cùng lúc cho một tài khoản chưa có gì: một dòng, và các event nối thành một chuỗi (mỗi `before` là
/// `after` của đúng một event khác), kết thúc ở giá trị đang lưu.
#[tokio::test]
async fn ghi_dong_thoi_thanh_mot_chuoi_event() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let service = Arc::new(identity_service(&services));
        let ada = person(&services, &tenant, "ada@example.com").await;
        let writes: Vec<_> = (0..8)
            .map(|second| {
                let (service, tenant) = (service.clone(), tenant.clone());
                tokio::spawn(async move {
                    record(&service, &tenant, ada, &owner(IdentityMethod::ElectronicId2, second))
                        .await;
                })
            })
            .collect();
        for write in writes {
            write.await.unwrap();
        }
        let events = payloads(&services, "auth.identity_verified").await;
        assert_eq!(events.len(), 8);
        assert_eq!(events.iter().filter(|event| event.get("before").is_none()).count(), 1);
        let ends: Vec<&Value> = events
            .iter()
            .map(|event| &event["after"])
            .filter(|after| events.iter().all(|event| event.get("before") != Some(after)))
            .collect();
        assert_eq!(ends.len(), 1, "{events:?}");
        let stored = ask(&services, &tenant, ada).await.remove(0);
        assert_eq!(ends[0]["verified_at"], serde_json::to_value(stored.verified_at()).unwrap());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ban_xuat_du_lieu_ca_nhan_co_xac_thuc_danh_tinh() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let ada = person(&services, tenant, "ada@example.com").await;
        let data = crate::privacy::AuthPersonalData {
            users: services.users.clone(),
            roles: services.roles.clone(),
            sessions: services.sessions.clone(),
            api_keys: services.api_keys.clone(),
            passkeys: services.passkeys.clone(),
            mfa: services.mfa.clone(),
        };
        let export = data.export(tenant, ada).await.unwrap();
        assert_eq!(export["identity_verifications"], json!([]), "{export}");
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        record(&identity_service(&services), tenant, ada, &identity).await;
        let export = data.export(tenant, ada).await.unwrap();
        assert_eq!(
            export["identity_verifications"],
            json!([{
                "method": "electronic_id_2",
                "by_owner": true,
                "provider": "acme",
                "verified_at": serde_json::to_value(at(0)).unwrap(),
                "provider_reference_hash_kept": true,
            }])
        );
    })
    .await
    .unwrap();
}

/// Gộp khách: xác thực đi theo tài khoản; mã tham chiếu băm bằng khoá của khách cũ nên không khớp ở khách mới.
#[tokio::test]
async fn gop_khach_thi_xac_thuc_di_theo_tai_khoan() {
    use crate::service_account::merge_cap_tests::{SOURCE, TARGET, app, settle};
    use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (target, source) =
            (app.tenant(TARGET).await.unwrap(), app.tenant(SOURCE).await.unwrap());
        let users = crate::user::UserService::new(
            crate::password::Passwords::new(),
            autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
        );
        let input = new_user("ada@example.com");
        let ada = users.create(&source, Actor::system(), input).await.unwrap().id;
        let identities = app.api::<dyn IdentityRecorder>().unwrap();
        let accounts = app.api::<dyn AccountVerification>().unwrap();
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        let (system, reference) = (Actor::system(), Some(REFERENCE));
        identities.record(&source, system, ada, identity.clone(), reference).await.unwrap();
        assert!(identities.matches_reference(&source, ada, "acme", REFERENCE).await.unwrap());
        assert_eq!(accounts.identities(&target, ada).await.unwrap(), []);
        settle(&app).await;
        // Tài khoản có ở cả hai khách (chép khi tách trước đó), mỗi bên tự xác thực lại: gộp không bị chặn, khách nhận
        // giữ lần của mình.
        let copied = users.create(&source, system, new_user("bob@example.com")).await.unwrap();
        let mut row = {
            use crate::user::entity::UserRow;
            let read = source.db().read_latest();
            read.find::<UserRow>().filter(UserRow::ID.eq(copied.id)).one().await.unwrap().unwrap()
        };
        row.tenant_id = autoxide_kernel::db::TenantKey::new(target.id());
        let write = target.db().begin_write().await.unwrap();
        write.insert(row).exec().await.unwrap();
        write.commit().await.unwrap();
        let later = owner(IdentityMethod::ElectronicId2, 30);
        for (tenant, identity) in [(&source, &identity), (&target, &later)] {
            identities.record(tenant, system, copied.id, identity.clone(), None).await.unwrap();
        }
        settle(&app).await;

        let root = autoxide_kernel::tenancy::root_of(target.id()).as_uuid();
        let merge = RelocationInput::new(
            RelocationKind::Merge,
            SOURCE.to_owned(),
            "Beta joins Alpha.".to_owned(),
        )
        .into(Some(TARGET.to_owned()))
        .under_org(Some(root));
        let service = app.api::<TenantRelocations>().unwrap();
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(accounts.identities(&target, ada).await.unwrap(), [identity]);
        assert_eq!(accounts.identities(&target, copied.id).await.unwrap(), [later]);
        assert!(!identities.matches_reference(&target, ada, "acme", REFERENCE).await.unwrap());
    })
    .await
    .unwrap();
}

// Hai module như ở repo riêng, chỉ dùng hợp đồng ổn định của kernel: một bên nối nhà cung cấp (giả), một bên chỉ cho
// tài khoản đã xác thực đăng bài.

/// Finish verifying your identity with the provider (fake: every answer is genuine).
#[endpoint(
    put,
    path = "/confirmation",
    signed_in,
    responses(
        (status = 204, description = "Verified."),
        (status = 403, description = "Refused.", body = Problem),
    )
)]
async fn confirm(
    State(identities): State<Arc<dyn IdentityRecorder>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    let identity = owner(IdentityMethod::ElectronicId2, 0);
    let actor = Actor::from(&principal);
    identities.record(&tenant, actor, principal.user_id(), identity, Some(REFERENCE)).await?;
    Ok(NoContent)
}

struct AcmeId;

impl Module for AcmeId {
    fn manifest(&self) -> Manifest {
        Manifest::new("acmeid", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let identities = context.require::<dyn IdentityRecorder>()?;
        context.routes(autoxide_kernel::routes![confirm].with_state(identities))
    }
}

/// Post something: only accounts linked to an electronic identification account.
#[endpoint(
    put,
    path = "/post",
    signed_in,
    responses(
        (status = 204, description = "Posted."),
        (status = 403, description = "Not verified.", body = Problem),
    )
)]
async fn post(
    State(accounts): State<Arc<dyn AccountVerification>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    let identities = accounts.identities(&tenant, principal.user_id()).await?;
    if identities.iter().any(IdentityVerification::owner_linked_electronic_id) {
        return Ok(NoContent);
    }
    Err(Error::forbidden("forum.identity_not_verified", "Verify your identity first."))
}

struct Forum;

impl Module for Forum {
    fn manifest(&self) -> Manifest {
        Manifest::new("forum", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let accounts = context.require::<dyn AccountVerification>()?;
        context.routes(autoxide_kernel::routes![post].with_state(accounts))
    }
}

/// Đi trọn: người dùng cuối xác thực qua module nhà cung cấp, đăng bài được, xem trạng thái của mình; quản trị viên xem
/// và gỡ thì hết đăng được. REST và MCP như nhau; thiếu permission thì từ chối.
#[tokio::test]
async fn module_ngoai_ghi_module_khac_hoi_chu_xem_quan_tri_go() {
    TestDatabase::run(async |test| {
        let (app, services) =
            app_built(test, false, |builder| builder.module(AcmeId).module(Forum)).await;
        let tenant = services.tenant.clone();
        let input = new_user("buyer@example.com");
        let buyer =
            services.users.create_end_user(&tenant, Actor::system(), input).await.unwrap().id;
        let login =
            json!({"email": "buyer@example.com", "password": PASSWORD, "realm": "end_user"});
        let (_, _, login) = call(&app, "POST", "/login", None, Some(login)).await;
        let session = format!("Bearer {}", login["data"]["access_token"].as_str().unwrap());
        let token = session.trim_start_matches("Bearer ");
        let put = async |path: &str| {
            app.put(path).token(token).send().await.unwrap().status_code().as_u16()
        };
        let mine = "/me/identity-verification";
        let theirs = format!("/users/{buyer}/identity-verification");

        assert_eq!(put("/api/v1/forum/post").await, 403);
        let (status, _, before) = call(&app, "GET", mine, Some(&session), None).await;
        assert_eq!(status, 200);
        assert_eq!(before["data"], json!({"verifications": []}));
        assert_eq!(put("/api/v1/acmeid/confirmation").await, 204);
        assert_eq!(put("/api/v1/forum/post").await, 204);
        let verified = json!({"verifications": [{
            "method": "electronic_id_2", "by_owner": true, "provider": "acme",
            "verified_at": serde_json::to_value(at(0)).unwrap(),
        }]});
        let (_, _, seen) = call(&app, "GET", mine, Some(&session), None).await;
        assert_eq!(seen["data"], verified);
        let own = app.mcp(token).await.unwrap();
        let seen = run(&own, "auth.get_identity_verification", json!({})).await;
        assert_eq!(seen["data"], verified);

        // Người không có permission (nhân sự `ada`, và chính người dùng cuối): không xem, không gỡ qua đường quản trị.
        let ada = bearer(&app, "ada@example.com", PASSWORD).await;
        for (who, method) in
            [(&ada, "GET"), (&ada, "DELETE"), (&session, "GET"), (&session, "DELETE")]
        {
            let (status, _, body) = call(&app, method, &theirs, Some(who), None).await;
            assert_eq!(status, 403, "{method} {body}");
        }

        let (admin_session, admin) = boss(&app, &services).await;
        let id = json!({"id": buyer});
        let (status, _, seen) = call(&app, "GET", &theirs, Some(&admin_session), None).await;
        assert_eq!((status.as_u16(), &seen["data"]), (200, &verified), "{seen}");
        let seen = run(&admin, "auth.get_user_identity_verification", id.clone()).await;
        assert_eq!(seen["data"], verified);
        // Gỡ đúng một phương thức thì các phương thức khác còn; gõ sai tên tham số thì không gỡ gì.
        let desk = IdentityVerification::by_operator(IdentityMethod::InPerson, "desk", at(5));
        record(&identity_service(&services), &tenant, buyer, &desk.unwrap()).await;
        for (query, expected) in [("?methd=in_person", 400), ("?method=in_person", 204)] {
            let path = format!("{theirs}{query}");
            let (status, _, body) = call(&app, "DELETE", &path, Some(&admin_session), None).await;
            assert_eq!(status, expected, "{query} {body}");
        }
        let (_, _, seen) = call(&app, "GET", &theirs, Some(&admin_session), None).await;
        assert_eq!(seen["data"], verified);
        assert_eq!(put("/api/v1/forum/post").await, 204);
        let (status, _, body) = call(&app, "DELETE", &theirs, Some(&admin_session), None).await;
        assert_eq!(status, 204, "{body}");
        assert_eq!(put("/api/v1/forum/post").await, 403, "gỡ là hết đăng được ngay");
        let removed = payloads(&services, "auth.identity_verification_removed").await;
        assert_eq!(removed.len(), 2);
        assert!(removed.iter().all(|event| event["after"]["reason"] == "administrator"));

        assert_eq!(put("/api/v1/acmeid/confirmation").await, 204);
        let gone = run(&admin, "auth.remove_user_identity_verification", id).await;
        assert_eq!(gone["data"]["removed"], true, "{gone}");
        assert_eq!(put("/api/v1/forum/post").await, 403);
        // Không có người đó: 404 ở cả hai đường.
        let nobody = Uuid::now_v7();
        let path = format!("/users/{nobody}/identity-verification");
        for method in ["GET", "DELETE"] {
            let (status, _, body) = call(&app, method, &path, Some(&admin_session), None).await;
            assert_eq!((status.as_u16(), &body["code"]), (404, &json!("auth.user_not_found")));
        }
        let unknown = tool("auth.get_user_identity_verification", json!({"id": nobody}));
        assert_eq!(refused(&admin.call_tool(unknown).await.unwrap()), "auth.user_not_found");
    })
    .await
    .unwrap();
}

/// Người có `auth.identity_verifications.manage` mà thiếu quyền của người kia thì không gỡ được của họ.
#[tokio::test]
async fn khong_go_duoc_cua_nguoi_nhieu_quyen_hon() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder).await;
        let tenant = services.tenant.clone();
        let input = new_user("root@example.com");
        let root = services
            .users
            .create_with_roles(&tenant, Actor::system(), input, true)
            .await
            .unwrap()
            .id;
        let identity = owner(IdentityMethod::ElectronicId2, 0);
        record(&identity_service(&services), &tenant, root, &identity).await;
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "identity-desk".to_owned(),
            description: String::new(),
            permissions: vec![
                "auth.identity_verifications.read".to_owned(),
                "auth.identity_verifications.manage".to_owned(),
            ],
            grants: Vec::new(),
        };
        let role = services.roles.create(&tenant, Actor::system(), role).await.unwrap().id;
        services.roles.set_user_roles(&tenant, Actor::system(), ada, vec![role]).await.unwrap();
        let session = bearer(&app, "ada@example.com", PASSWORD).await;
        let path = format!("/users/{root}/identity-verification");
        let (status, _, body) = call(&app, "GET", &path, Some(&session), None).await;
        assert_eq!(status, 200, "{body}");
        let (status, _, body) = call(&app, "DELETE", &path, Some(&session), None).await;
        assert_eq!(status, 403, "{body}");
        assert_eq!(body["code"], "auth.target_has_more_permissions");
        assert_eq!(ask(&services, &tenant, root).await, [identity]);
    })
    .await
    .unwrap();
}
