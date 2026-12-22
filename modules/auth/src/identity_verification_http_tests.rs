//! Xác thực danh tính qua REST và MCP: module nối nhà cung cấp (giả) ghi, module khác hỏi, chủ tài khoản xem, quản trị
//! viên xem và gỡ; nhân viên ghi đã đối chiếu giấy tờ. Chạy trên SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::access::{
    AccessPath, AccountVerification, IdentityConfirmation, IdentityMethod, IdentityRecorder,
    IdentityVerification, Principal,
};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, State, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, bearer, call};
use crate::identity_verification::IdentityVerificationRow;
use crate::identity_verification_tests::{
    REFERENCE, ask, at, new_user, owner, payloads, person, record,
};
use crate::testing::{Services, identity_service, recorded_events};
use crate::tools::admin_tests::{boss, refused, run};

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
    let from = IdentityConfirmation::by(&principal).reference(REFERENCE);
    identities.record(&tenant, actor, principal.user_id(), identity, from).await?;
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

/// Whether you may post: only accounts linked to an electronic identification account.
#[endpoint(
    get,
    path = "/may-post",
    signed_in,
    responses((status = 200, description = "Whether you may post.", body = Data<bool>))
)]
async fn may_post(
    State(accounts): State<Arc<dyn AccountVerification>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<bool>, Error> {
    let identities = accounts.identities(&tenant, principal.user_id()).await?;
    let linked = identities.iter().any(IdentityVerification::owner_linked_electronic_id);
    Ok(Data { data: linked })
}

struct Forum;

impl Module for Forum {
    fn manifest(&self) -> Manifest {
        Manifest::new("forum", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let accounts = context.require::<dyn AccountVerification>()?;
        context.routes(autoxide_kernel::routes![may_post].with_state(accounts))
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
        let may_post = async || {
            let answer = app.get("/api/v1/forum/may-post").token(token).send().await.unwrap();
            assert_eq!(answer.status_code(), 200, "{}", answer.text());
            answer.json()["data"].as_bool().unwrap()
        };
        let mine = "/me/identity-verification";
        let theirs = format!("/users/{buyer}/identity-verification");

        assert!(!may_post().await);
        let (status, _, before) = call(&app, "GET", mine, Some(&session), None).await;
        assert_eq!(status, 200);
        assert_eq!(before["data"], json!({"verifications": []}));
        assert_eq!(put("/api/v1/acmeid/confirmation").await, 204);
        assert!(may_post().await);
        let verified = json!({"verifications": [{
            "method": "electronic_id_2", "by_owner": true, "provider": "acme",
            "verified_at": serde_json::to_value(at(0)).unwrap(), "document": null, "recorded_by": null,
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
        for (query, expected) in [
            ("?methd=in_person", 400),
            ("?method=electronic_id", 404),
            ("?method=", 404),
            ("?method=in_person", 204),
        ] {
            let path = format!("{theirs}{query}");
            let (status, _, body) = call(&app, "DELETE", &path, Some(&admin_session), None).await;
            assert_eq!(status, expected, "{query} {body}");
        }
        let (_, _, seen) = call(&app, "GET", &theirs, Some(&admin_session), None).await;
        assert_eq!(seen["data"], verified);
        assert!(may_post().await);
        let (status, _, body) = call(&app, "DELETE", &theirs, Some(&admin_session), None).await;
        assert_eq!(status, 204, "{body}");
        assert!(!may_post().await, "gỡ là hết đăng được ngay");
        let removed = payloads(&services, "auth.identity_verification_removed").await;
        assert_eq!(removed.len(), 2);
        assert!(removed.iter().all(|event| event["after"]["reason"] == "administrator"));

        assert_eq!(put("/api/v1/acmeid/confirmation").await, 204);
        let gone = run(&admin, "auth.remove_user_identity_verification", id).await;
        assert_eq!(gone["data"]["removed"], true, "{gone}");
        assert!(!may_post().await);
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

/// Gán cho `user` một role có đúng `permissions`.
async fn grant(services: &Services, user: Uuid, permissions: &[&str]) {
    let tenant = &services.tenant;
    let role = crate::role::RoleInput {
        denies: Vec::new(),
        requires_mfa: false,
        name: "identity-desk".to_owned(),
        description: String::new(),
        permissions: permissions.iter().map(|&name| name.to_owned()).collect(),
        grants: Vec::new(),
    };
    let role = services.roles.create(tenant, Actor::system(), role).await.unwrap().id;
    services.roles.set_user_roles(tenant, Actor::system(), user, vec![role]).await.unwrap();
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
        grant(
            &services,
            ada,
            &["auth.identity_verifications.read", "auth.identity_verifications.manage"],
        )
        .await;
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

/// Phương thức có sẵn: nhân viên có permission riêng ghi đã đối chiếu giấy tờ; chỉ lưu loại giấy tờ, người ghi, thời
/// điểm. Chủ tài khoản không thấy ai ghi. Không tự ghi cho mình, kể cả tài khoản người dùng cuối cùng email.
#[tokio::test]
async fn nhan_vien_doi_chieu_giay_to() {
    TestDatabase::run(async |test| {
        let (app, services) = app_built(test, false, |builder| builder).await;
        let tenant = services.tenant.clone();
        let end_user = async |email: &str| {
            let input = new_user(email);
            services.users.create_end_user(&tenant, Actor::system(), input).await.unwrap().id
        };
        let (buyer, twin) =
            (end_user("buyer@example.com").await, end_user("ada@example.com").await);
        let ada =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        assert_ne!(ada, twin);
        let session = bearer(&app, "ada@example.com", PASSWORD).await;
        let verify = async |user: Uuid, body: Value| {
            let path = format!("/users/{user}/identity-verification/in-person");
            let (status, _, body) = call(&app, "PUT", &path, Some(&session), Some(body)).await;
            (status.as_u16(), body)
        };
        let card = json!({"document": "identity_card"});
        let (status, body) = verify(buyer, card.clone()).await;
        assert_eq!(
            (status, &body["code"]),
            (403, &json!("permission_denied")),
            "chưa có permission"
        );
        // Quyền gỡ / xem không cho ghi; quyền ghi không cho gỡ / xem.
        grant(&services, ada, &["auth.identity_verifications.verify"]).await;
        let theirs = format!("/users/{buyer}/identity-verification");
        for method in ["GET", "DELETE"] {
            let (status, _, body) = call(&app, method, &theirs, Some(&session), None).await;
            assert_eq!(status, 403, "{method} {body}");
        }

        let (status, body) = verify(buyer, card.clone()).await;
        assert_eq!(status, 200, "{body}");
        let one = &body["data"]["verifications"][0];
        assert_eq!(one["method"], "in_person");
        assert_eq!(one["by_owner"], false);
        assert_eq!(one["provider"], "autoxide");
        assert_eq!(one["document"], "identity_card");
        assert_eq!(one["recorded_by"], json!(ada));
        let asked = ask(&services, &tenant, buyer).await;
        assert!(asked[0].used_any_of(&[IdentityMethod::InPerson]));
        assert!(!asked[0].is_by_owner() && !asked[0].owner_linked_electronic_id());

        // Người dùng cuối thấy loại giấy tờ, không thấy ai ghi. Event nói ai ghi qua người gây ra.
        let login =
            json!({"email": "buyer@example.com", "password": PASSWORD, "realm": "end_user"});
        let (_, _, login) = call(&app, "POST", "/login", None, Some(login)).await;
        let own = format!("Bearer {}", login["data"]["access_token"].as_str().unwrap());
        let (_, _, mine) = call(&app, "GET", "/me/identity-verification", Some(&own), None).await;
        assert_eq!(mine["data"]["verifications"][0]["document"], "identity_card");
        assert!(mine["data"]["verifications"][0]["recorded_by"].is_null(), "{mine}");
        let events = recorded_events(&services.database).await;
        let event = events.iter().find(|event| event.0 == "auth.identity_verified").unwrap();
        assert_eq!(event.1, Some(ada));
        assert!(event.3.contains(r#""document":"identity_card""#), "{}", event.3);

        // Đối chiếu lại bằng giấy tờ khác, qua MCP: thay lần trước.
        let agent = app.mcp(session.trim_start_matches("Bearer ")).await.unwrap();
        let input = json!({"id": buyer, "document": "passport"});
        let again = run(&agent, "auth.verify_user_identity_in_person", input).await;
        let again = &again["data"]["verifications"];
        assert_eq!(
            (again.as_array().unwrap().len(), &again[0]["document"]),
            (1, &json!("passport"))
        );

        // Chính mình, và tài khoản người dùng cuối cùng email: từ chối.
        for own in [ada, twin] {
            let (status, body) = verify(own, card.clone()).await;
            assert_eq!((status, &body["code"]), (403, &json!("auth.identity_self_verification")));
            assert_eq!(ask(&services, &tenant, own).await, []);
        }
        // Số giấy tờ không có chỗ để gửi; loại lạ thì từ chối.
        for bad in [
            json!({"document": "library_card"}),
            json!({}),
            json!({"document": "passport", "number": "001"}),
        ] {
            assert_eq!(verify(buyer, bad).await.0, 422);
        }
        assert_eq!(verify(Uuid::now_v7(), card).await.0, 404);

        // Xoá tài khoản nhân viên: lần xác thực ở lại, không còn ID của họ.
        services.users.delete(&tenant, Actor::system(), ada).await.unwrap();
        let rows = tenant.db().read_latest().find::<IdentityVerificationRow>().all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].user_id, rows[0].recorded_by), (buyer, None));
    })
    .await
    .unwrap();
}

/// Không phải phiên đăng nhập (API key, agent) hay vào khách bằng uỷ quyền: không ghi đã đối chiếu giấy tờ được, dù có
/// permission.
#[tokio::test]
async fn doi_chieu_giay_to_can_nhan_vien_cua_khach_dang_dang_nhap() {
    use crate::identity_verification::IdentityDocument;
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = &services.tenant;
        let service = identity_service(&services);
        let ada = person(&services, tenant, "ada@example.com").await;
        let bob = person(&services, tenant, "bob@example.com").await;
        let tokens = services.sessions.open_session(tenant, ada, "password", None).await.unwrap();
        let staff = Principal::with_all_permissions(ada)
            .in_tenant(tenant.id())
            .with_session(tokens.session_id);
        // Đăng nhập một giờ trước, cửa sổ xác nhận lại 15 phút.
        let hour_ago = Timestamp::now() - Duration::from_mins(60);
        let stale = StepUp::new(Some(hour_ago), Duration::from_mins(15));
        const HOME: &str = "auth.home_account_required";
        let refused_for = [
            (staff.clone().via_api_key(Uuid::now_v7()), "auth.session_required"),
            (staff.clone().with_access(AccessPath::Delegation(Uuid::now_v7())), HOME),
            (staff.clone().with_access(AccessPath::Support(Uuid::now_v7())), HOME),
            (staff.clone().with_step_up(stale), "step_up_required"),
            (staff.clone().with_session(Uuid::now_v7()), "auth.session_ended"),
        ];
        for (principal, code) in refused_for {
            let refused =
                service.verify_in_person(tenant, &principal, bob, IdentityDocument::Passport).await;
            assert_eq!(refused.unwrap_err().code(), code);
        }
        assert_eq!(ask(&services, tenant, bob).await, []);
        service.verify_in_person(tenant, &staff, bob, IdentityDocument::Passport).await.unwrap();
        assert_eq!(ask(&services, tenant, bob).await.len(), 1);
    })
    .await
    .unwrap();
}
