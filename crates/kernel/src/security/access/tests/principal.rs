// Người gọi (`Principal`): các phép thu hẹp quyền, giới hạn khi vào khách khác, rào của API key, chủ thể chia sẻ.
// Phần thuần, không database (phần cần cây tổ chức ở `tree.rs`).

use super::super::*;
use crate::tenancy::test_tenant;
use crate::time::Duration;

const READ: Permission = Permission::new("notes.read", "Read notes.");
const WRITE: Permission = Permission::new("notes.write", "Write notes.");
const SCOPED_READ: Permission = ScopedPermission::new("notes.read", "Read notes.").permission();

fn catalog() -> PermissionCatalog {
    PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap()
}

fn tenant(n: u128) -> TenantId {
    TenantId::from_uuid(Uuid::from_u128(n))
}

fn unit(n: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(0x0A00 + n))
}

fn user() -> Uuid {
    Uuid::from_u128(1)
}

fn holding(grants: &[(Permission, OrgId, Scope)]) -> Principal {
    Principal::with_grants(
        user(),
        grants.iter().map(|(permission, org, scope)| {
            (permission.name().to_owned(), Grant::new(*org, *scope))
        }),
    )
    .in_tenant(tenant(7))
}

#[test]
fn ban_chup_giu_nguoi_yeu_cau() {
    let principal = Principal::new(Uuid::from_u128(77), [READ.name().to_owned()]);
    assert_eq!(principal.snapshot().user_id(), Uuid::from_u128(77));
    // Bộ nhớ đơn vị không phải danh tính: bản sao luôn bằng nhau.
    assert_eq!(principal.clone(), principal);
}

#[test]
fn loai_nguoi_goi_theo_duong_vao_va_credential() {
    let principal = Principal::new(user(), Vec::<String>::new());
    assert_eq!(principal.actor_kind(), ActorKind::Human);
    let service = principal.clone().with_actor_kind(ActorKind::Service);
    assert_eq!(service.actor_kind(), ActorKind::Service);
    // Vào bằng lần cấp hỗ trợ: luôn là `support`, dù credential nói gì.
    let support = service.with_access(AccessPath::Support(Uuid::from_u128(3)));
    assert_eq!(support.actor_kind(), ActorKind::Support);
}

#[test]
fn nguoi_mua_la_realm_rieng() {
    assert_eq!(Principal::end_user(user()).realm(), Realm::EndUser);
    assert_eq!(Principal::new(user(), Vec::<String>::new()).realm(), Realm::Staff);
}

#[test]
fn rao_o_goc_khach_la_khong_rao() {
    let principal = Principal::new(user(), Vec::<String>::new()).in_tenant(tenant(7));
    assert_eq!(principal.fence(), None);
    assert_eq!(principal.clone().with_fence(unit(1)).fence(), Some(unit(1)));
    assert_eq!(principal.with_fence(root_of(tenant(7))).fence(), None);
}

#[test]
fn cam_bo_ca_quyen_ngoai_danh_muc() {
    let principal =
        Principal::new(user(), [READ.name().to_owned(), WRITE.name().to_owned(), "ghost.x".into()])
            .in_tenant(tenant(7));
    let banned = principal.clone().without([WRITE.name().to_owned()], &catalog());
    assert!(banned.allows(READ.name()));
    assert!(!banned.allows(WRITE.name()));
    assert!(banned.is_denied(WRITE.name()));
    assert_eq!(banned.require(&WRITE).unwrap_err().reason(), Some("denied_by_role"));
    // Tên không có trong danh mục (module đã gỡ) vẫn bị bỏ và mang lý do.
    let ghost = principal.without(["ghost.x".to_owned()], &catalog());
    assert!(!ghost.allows("ghost.x"));
    assert!(ghost.is_denied("ghost.x"));
    assert!(ghost.allows(READ.name()));
    assert!(!ghost.is_denied(READ.name()));
}

#[test]
fn dai_dia_chi_cua_key() {
    let anywhere = Principal::new(user(), Vec::<String>::new());
    let private: std::net::IpAddr = "10.1.2.3".parse().unwrap();
    let public: std::net::IpAddr = "192.0.2.7".parse().unwrap();
    assert!(anywhere.admits(Some(public)).is_ok());
    assert!(anywhere.admits(None).is_ok());
    // Danh sách rỗng: không giới hạn.
    let empty = anywhere.clone().with_networks(Vec::new());
    assert!(empty.admits(Some(public)).is_ok());
    assert!(empty.admits(None).is_ok());
    let limited =
        anywhere.with_networks(vec![crate::config::IpRange::parse("10.0.0.0/8").unwrap()]);
    assert!(limited.admits(Some(private)).is_ok());
    assert_eq!(limited.admits(Some(public)).unwrap_err().code(), "network_not_allowed");
    assert_eq!(limited.admits(None).unwrap_err().code(), "network_not_allowed");
}

#[test]
fn nut_mac_dinh_cho_ban_ghi_moi() {
    let tenant7 = tenant(7);
    assert_eq!(holding(&[]).home_org(tenant7, &SCOPED_READ), None);
    let whole =
        holding(&[(SCOPED_READ, unit(1), Scope::Unit), (SCOPED_READ, unit(2), Scope::Tenant)]);
    assert_eq!(whole.home_org(tenant7, &SCOPED_READ), Some(root_of(tenant7)));
    let one =
        holding(&[(SCOPED_READ, unit(1), Scope::Unit), (SCOPED_READ, unit(1), Scope::Subtree)]);
    assert_eq!(one.home_org(tenant7, &SCOPED_READ), Some(unit(1)));
    let several =
        holding(&[(SCOPED_READ, unit(1), Scope::Unit), (SCOPED_READ, unit(2), Scope::Subtree)]);
    assert_eq!(several.home_org(tenant7, &SCOPED_READ), None);
}

#[test]
fn grant_cua_quyen_khong_scoped_phu_ca_khach() {
    let branch = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]);
    assert_eq!(branch.grants(&SCOPED_READ), vec![Grant::new(unit(1), Scope::Unit)]);
    // Cùng tên nhưng không `scoped`: có ở nút nào cũng là toàn khách.
    assert_eq!(branch.grants(&READ), vec![Grant::new(root_of(tenant(7)), Scope::Tenant)]);
    assert!(branch.grants(&WRITE).is_empty());
    let admin = Principal::with_all_permissions(user()).in_tenant(tenant(7));
    assert_eq!(admin.grants(&SCOPED_READ), vec![Grant::new(root_of(tenant(7)), Scope::Tenant)]);
}

#[test]
fn key_chi_ban_ghi_da_chon_dong_duong_khong_xet_chia_se() {
    let owner = Principal::new(user(), [READ.name().to_owned(), WRITE.name().to_owned()])
        .in_tenant(tenant(7));
    let key =
        owner.clone().via_api_key(Uuid::from_u128(9)).with_record_fence([READ.name().to_owned()]);
    assert!(key.has_record_fence());
    assert!(key.fenced_out(&READ));
    assert!(!key.fenced_out(&WRITE));
    assert!(key.grants(&READ).is_empty());
    assert_eq!(key.grants(&WRITE).len(), 1);
    // Không phải API key: rào bản ghi không áp.
    let session = owner.with_record_fence([READ.name().to_owned()]);
    assert!(!session.has_record_fence());
    assert!(!session.fenced_out(&READ));
    assert_eq!(session.grants(&READ).len(), 1);
}

#[tokio::test]
async fn key_khong_xet_chia_se_bi_tu_choi_va_quyen_thieu_la_permission_denied() {
    let tenant = test_tenant();
    let db = crate::db::Raw::of(tenant.database().read());
    let target = OrgTarget::unowned(unit(1));
    let nobody = holding(&[]);
    assert_eq!(nobody.check(&db, &READ, target).await.unwrap(), Decision::Missing);
    let error = nobody.require_at(&db, &READ, target).await.unwrap_err();
    assert_eq!(error.code(), "permission_denied");
    let error = nobody.require_write_at(&db, &READ, target).await.unwrap_err();
    assert_eq!(error.code(), "permission_denied");
    // Key chỉ bản ghi đã chọn: đường không xét chia sẻ đóng hẳn (không hỏi database).
    let key = Principal::new(user(), [READ.name().to_owned()])
        .via_api_key(Uuid::from_u128(9))
        .with_record_fence([READ.name().to_owned()]);
    assert_eq!(key.check(&db, &READ, target).await.unwrap(), Decision::OutOfScope);
    let error = key.require_at(&db, &READ, target).await.unwrap_err();
    assert_eq!(error.code(), "org_out_of_scope");
}

#[test]
fn chi_doc_bo_moi_quyen_ghi() {
    let admin = Principal::with_all_permissions(user()).in_tenant(tenant(7));
    assert!(!admin.is_read_only());
    let reader = admin.read_only(&catalog());
    assert!(reader.is_read_only());
    assert!(reader.allows(READ.name()));
    assert!(!reader.allows(WRITE.name()));
    assert_eq!(reader.require(&WRITE).unwrap_err().reason(), Some("read_only"));
    use axum::http::Method;
    for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
        assert!(reader.ensure_may_write(&method).is_ok(), "{method}");
    }
    for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
        assert_eq!(reader.ensure_may_write(&method).unwrap_err().code(), "read_only_access");
    }
    let writer = Principal::with_all_permissions(user());
    assert!(writer.ensure_may_write(&Method::DELETE).is_ok());
}

// Chốt ở extractor: người vào chỉ đọc không gửi được request ghi, trừ route tự khai là không đổi gì.
#[test]
fn nguoi_chi_doc_chi_gui_duoc_request_doc() {
    use axum::http::{Method, Request};
    let parts = |method: Method, reads_only: bool| {
        let (mut parts, ()) = Request::builder().method(method).body(()).unwrap().into_parts();
        if reads_only {
            parts.extensions.insert(limits::ReadsOnly);
        }
        parts
    };
    let writer = Principal::with_all_permissions(user());
    let reader = writer.clone().viewed_by(Uuid::from_u128(5));
    let refused = reader.ensure_may_send(&parts(Method::POST, false)).unwrap_err();
    assert_eq!(refused.code(), "read_only_access");
    assert!(reader.ensure_may_send(&parts(Method::GET, false)).is_ok());
    assert!(reader.ensure_may_send(&parts(Method::POST, true)).is_ok(), "route chỉ đọc");
    assert!(writer.ensure_may_send(&parts(Method::POST, false)).is_ok());
}

// Lý do từ chối phải chỉ đúng cách mở: lệnh cấm của role đứng trước rào chỉ đọc; "chờ bật MFA" nhường mọi lý do khác, vì
// bật MFA không mở được thứ rào chỉ đọc hay danh sách của key đã bỏ.
#[test]
fn ly_do_tu_choi_noi_dung_cach_mo() {
    let member = Principal::new(user(), [READ.name().to_owned()]).in_tenant(tenant(7));
    let refusal = |principal: &Principal| {
        let error = principal.require(&WRITE).unwrap_err();
        (error.code().to_owned(), error.reason().map(str::to_owned))
    };
    let denied = |reason: &str| ("permission_denied".to_owned(), Some(reason.to_owned()));
    let waiting = member.clone().awaiting_mfa([WRITE.name().to_owned()]);
    assert_eq!(refusal(&waiting).0, "mfa_enrollment_required");
    assert_eq!(refusal(&waiting.clone().read_only(&catalog())), denied("read_only"));
    let banned = member.without([WRITE.name().to_owned()], &catalog());
    assert_eq!(refusal(&banned.read_only(&catalog())), denied("denied_by_role"));
    // Key không liệt kê quyền đang chờ MFA: thiếu hẳn. Key có liệt kê: vẫn gợi ý bật MFA.
    assert_eq!(refusal(&waiting.clone().only([READ.name()])), denied("missing"));
    assert_eq!(refusal(&waiting.only([WRITE.name()])).0, "mfa_enrollment_required");
}

// Nhánh mà tầm với đổi theo khi dời đơn vị: nhánh của grant `subtree` và rào của key; gốc khách và grant một nút thì không.
#[test]
fn nhanh_doi_theo_cay_la_grant_subtree_va_rao() {
    let root = root_of(tenant(7));
    let member = holding(&[
        (SCOPED_READ, unit(1), Scope::Subtree),
        (WRITE, unit(1), Scope::Subtree),
        (SCOPED_READ, unit(2), Scope::Unit),
        (SCOPED_READ, root, Scope::Subtree),
    ]);
    assert_eq!(member.branches(), [unit(1)]);
    assert_eq!(member.with_fence(unit(3)).branches(), [unit(1), unit(3)]);
    let admin = Principal::with_all_permissions(user()).in_tenant(tenant(7));
    assert!(admin.branches().is_empty());
    assert_eq!(admin.with_fence(unit(3)).branches(), [unit(3)]);
}

#[test]
fn giu_kin_va_xem_nhu() {
    let principal = Principal::new(user(), Vec::<String>::new());
    assert!(!principal.is_concealed());
    assert!(principal.clone().concealed().is_concealed());
    assert_eq!(principal.viewer(), None);
    let viewed = principal.viewed_by(Uuid::from_u128(5));
    assert_eq!(viewed.viewer(), Some(Uuid::from_u128(5)));
    assert!(viewed.is_read_only());
}

#[test]
fn chu_the_cua_minh_gom_role_va_nut_ca_khi_chua_hieu_luc() {
    let (role, waiting_role, other) =
        (Uuid::from_u128(11), Uuid::from_u128(12), Uuid::from_u128(13));
    let member = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]).with_roles([role]);
    assert_eq!(member.roles(), [role]);
    assert_eq!(
        member.share_subjects(),
        vec![ShareSubject::User(user()), ShareSubject::Role(role), ShareSubject::Org(unit(1))]
    );
    assert!(member.is_own_subject(&ShareSubject::User(user())));
    assert!(member.is_own_subject(&ShareSubject::Role(role)));
    assert!(member.is_own_subject(&ShareSubject::Org(unit(1))));
    assert!(!member.is_own_subject(&ShareSubject::User(other)));
    assert!(!member.is_own_subject(&ShareSubject::Role(waiting_role)));
    assert!(!member.is_own_subject(&ShareSubject::Org(unit(2))));
    assert!(!member.is_own_subject(&ShareSubject::ApiKey(user())));
    assert_eq!(member.self_share(), SelfShare::Free);
    // Quyền tạm (role kích hoạt có hạn): role và nút của mọi membership đều tính là "của mình".
    let until = crate::time::Timestamp::now() + Duration::from_hours(1);
    let temporary = member.clone().with_temporary_access(
        Some(until),
        false,
        [waiting_role],
        [unit(2).as_uuid()],
    );
    assert!(temporary.is_own_subject(&ShareSubject::Role(waiting_role)));
    assert!(temporary.is_own_subject(&ShareSubject::Org(unit(2))));
    assert!(!temporary.is_own_subject(&ShareSubject::Role(other)));
    assert!(!temporary.is_own_subject(&ShareSubject::ApiKey(waiting_role)));
    assert_eq!(temporary.self_share(), SelfShare::Until(until));
    let conditional =
        member.clone().with_temporary_access(None, true, [waiting_role], [unit(2).as_uuid()]);
    assert!(conditional.is_own_subject(&ShareSubject::Role(waiting_role)));
    assert_eq!(conditional.self_share(), SelfShare::Refused);
    // Không tạm, không điều kiện: danh sách thêm bị bỏ qua.
    let lasting = member.with_temporary_access(None, false, [waiting_role], [unit(2).as_uuid()]);
    assert!(!lasting.is_own_subject(&ShareSubject::Role(waiting_role)));
    // Có mọi quyền: membership ở nút gốc.
    let admin = Principal::with_all_permissions(user()).in_tenant(tenant(7));
    assert!(admin.is_own_subject(&ShareSubject::Org(root_of(tenant(7)))));
}

// Giới hạn chia sẻ theo một người khác: chỉ role cả hai có, hạn sớm hơn, và "của mình" là hợp của hai bên.
#[test]
fn chia_se_sau_khi_gioi_han_theo_phan_chat_hon() {
    let role = |n: u128| Uuid::from_u128(20 + n);
    let soon = crate::time::Timestamp::now() + Duration::from_hours(1);
    let later = soon + Duration::from_hours(1);
    let temporary = |held: [u128; 2], until, own: [u128; 2]| {
        holding(&[(SCOPED_READ, unit(1), Scope::Unit)])
            .with_roles(held.map(role))
            .with_temporary_access(
                Some(until),
                false,
                own.map(role),
                own.map(|n| unit(n).as_uuid()),
            )
    };
    let mut both = temporary([1, 2], later, [3, 4]);
    assert!(!both.keeps_shares_of(&temporary([1, 5], later, [3, 4])));
    both.narrow_sharing_to(&temporary([1, 5], soon, [4, 6]));
    assert_eq!(both.roles(), [role(1)]);
    assert_eq!(both.self_share(), SelfShare::Until(soon));
    for own in [3, 4, 6] {
        assert!(both.is_own_subject(&ShareSubject::Role(role(own))), "{own}");
        assert!(both.is_own_subject(&ShareSubject::Org(unit(own))), "{own}");
    }
    assert!(!both.is_own_subject(&ShareSubject::Role(role(7))));
    // Key chỉ bản ghi đã chọn không giữ mọi chia sẻ của người không bị rào.
    let plain = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]).with_roles([role(1)]);
    let selected =
        plain.clone().via_api_key(user()).with_record_fence([SCOPED_READ.name().to_owned()]);
    assert!(plain.keeps_shares_of(&plain.clone()));
    assert!(!selected.keeps_shares_of(&plain));
}

// Một bên có quyền theo điều kiện (địa chỉ, khung giờ) là đủ để không tự chia cho mình; hạn tạm lấy từ bên nào có.
#[test]
fn gioi_han_chia_se_giu_dieu_kien_cua_ca_hai_ben() {
    let until = crate::time::Timestamp::now() + Duration::from_hours(1);
    let person = |until, conditional| {
        holding(&[(SCOPED_READ, unit(1), Scope::Unit)]).with_temporary_access(
            until,
            conditional,
            [],
            [],
        )
    };
    let narrowed = |mut snapshot: Principal, current: Principal| {
        snapshot.narrow_sharing_to(&current);
        (snapshot.self_share(), snapshot.temporary_until())
    };
    let (lasting, temporary, conditional) =
        (person(None, false), person(Some(until), false), person(None, true));
    assert_eq!(narrowed(lasting.clone(), conditional.clone()), (SelfShare::Refused, None));
    assert_eq!(narrowed(conditional, lasting.clone()), (SelfShare::Refused, None));
    assert_eq!(narrowed(lasting.clone(), lasting.clone()), (SelfShare::Free, None));
    for (snapshot, current) in [(lasting.clone(), temporary.clone()), (temporary, lasting)] {
        assert_eq!(narrowed(snapshot, current), (SelfShare::Until(until), Some(until)));
    }
}

#[test]
fn xac_nhan_lai_bao_so_phut_cua_cua_so() {
    const DROP: Permission =
        Permission::new("notes.drop", "Write notes.").with_risk(Risk::Destructive);
    let window = Duration::from_mins(15);
    let step_up = StepUp::new(None, window);
    let principal = Principal::with_all_permissions(user()).with_step_up(step_up);
    assert!(principal.step_up().is_some());
    assert!(Principal::with_all_permissions(user()).step_up().is_none());
    let error = principal.require(&DROP).unwrap_err();
    let params: Vec<(&str, &str)> = error.params().collect();
    assert!(params.contains(&("minutes", "15")), "{params:?}");
}

#[test]
fn nguoi_ngoai_khach_khong_doi_grant_khi_doi_khach() {
    // Nhân sự nền tảng đang vào khách 7: đổi khách nữa không dời grant ở gốc khách 7 (không phải gốc nhà).
    let staff = Principal::with_grants(
        user(),
        [(READ.name().to_owned(), Grant::new(root_of(tenant(7)), Scope::Tenant))],
    )
    .in_tenant(tenant(9))
    .operating(tenant(7));
    let moved = staff.clone().in_tenant(tenant(8));
    assert_eq!(moved.grant_map(), staff.grant_map());
}

struct Silent;

#[async_trait::async_trait]
impl Authenticator for Silent {
    async fn authenticate(
        &self,
        _authorization: Option<&str>,
        _hint: &crate::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        Ok(Principal::new(user(), Vec::<String>::new()))
    }
}

#[test]
fn bo_xac_thuc_mac_dinh_khong_tu_quyet_vao_khach() {
    assert!(!Silent.decides_entry());
}

// Bộ xác thực không giữ role trả "không biết", không phải "có" hay "không có": bên gọi nhận ID như trước.
#[tokio::test]
async fn bo_xac_thuc_khong_giu_role_tra_khong_biet() {
    assert_eq!(Silent.role_exists(&test_tenant(), Uuid::from_u128(3)).await.unwrap(), None);
}

#[test]
fn kiem_lai_dung_bo_xac_thuc_da_cong_bo() {
    let recheck = |published: Option<Arc<dyn Authenticator>>| {
        Recheck::new(crate::module::Later::ready(published), catalog())
    };
    assert!(recheck(Some(Arc::new(Silent))).authenticator().unwrap().is_some());
    assert!(recheck(None).authenticator().unwrap().is_none());
}

#[tokio::test]
async fn endpoint_cong_khai_khong_header_la_khach() {
    use axum::extract::OptionalFromRequestParts;
    let (mut parts, ()) = axum::http::Request::builder().body(()).unwrap().into_parts();
    let guest =
        <Principal as OptionalFromRequestParts<()>>::from_request_parts(&mut parts, &()).await;
    assert_eq!(guest.unwrap(), None);
    // Có header mà không có bộ xác thực: lỗi, không lặng lẽ coi là khách.
    let (mut parts, ()) = axum::http::Request::builder()
        .header(header::AUTHORIZATION, "Bearer x")
        .body(())
        .unwrap()
        .into_parts();
    let signed =
        <Principal as OptionalFromRequestParts<()>>::from_request_parts(&mut parts, &()).await;
    assert!(signed.is_err());
}

// `bounded_by` ở các trường hợp không cần hỏi cây tổ chức (không có `subtree` ở nút khác bên kia).
mod bounded {
    use super::*;

    const SCOPED_WRITE: Permission =
        ScopedPermission::new("notes.write", "Write notes.").permission();

    fn mixed() -> PermissionCatalog {
        // `notes.read` scoped, `notes.write` không.
        PermissionCatalog::new(vec![("notes", vec![SCOPED_READ, WRITE])]).unwrap()
    }

    async fn bound(current: Principal, limit: &Principal) -> Principal {
        current.bounded_by(&test_tenant(), limit, &mixed()).await.unwrap()
    }

    #[tokio::test]
    async fn giu_phan_hep_hon_cua_hai_ben() {
        let wide = holding(&[(SCOPED_READ, root_of(tenant(7)), Scope::Tenant)]);
        let narrow = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]);
        let kept = bound(wide.clone(), &narrow).await;
        assert_eq!(
            kept.grant_map().unwrap()[SCOPED_READ.name()],
            vec![Grant::new(unit(1), Scope::Unit)]
        );
        let kept = bound(narrow.clone(), &wide).await;
        assert_eq!(
            kept.grant_map().unwrap()[SCOPED_READ.name()],
            vec![Grant::new(unit(1), Scope::Unit)]
        );
        // Cùng nút, cùng độ sâu `unit`: giữ; khác nút: bỏ.
        let same = bound(narrow.clone(), &narrow).await;
        assert_eq!(
            same.grant_map().unwrap()[SCOPED_READ.name()],
            vec![Grant::new(unit(1), Scope::Unit)]
        );
        let elsewhere = holding(&[(SCOPED_READ, unit(2), Scope::Unit)]);
        assert!(!bound(narrow.clone(), &elsewhere).await.allows(SCOPED_READ.name()));
        // `subtree` cùng nút: không cần hỏi cây.
        let branch = holding(&[(SCOPED_READ, unit(1), Scope::Subtree)]);
        let kept = bound(branch.clone(), &branch).await;
        assert_eq!(
            kept.grant_map().unwrap()[SCOPED_READ.name()],
            vec![Grant::new(unit(1), Scope::Subtree)]
        );
        let kept = bound(branch, &narrow).await;
        assert_eq!(
            kept.grant_map().unwrap()[SCOPED_READ.name()],
            vec![Grant::new(unit(1), Scope::Unit)]
        );
    }

    #[tokio::test]
    async fn quyen_khong_scoped_giu_grant_hien_tai() {
        let current = holding(&[(WRITE, unit(1), Scope::Unit)]);
        let limit = holding(&[(WRITE, unit(2), Scope::Unit), (SCOPED_READ, unit(2), Scope::Unit)]);
        let kept = bound(current, &limit).await;
        assert_eq!(kept.grant_map().unwrap()[WRITE.name()], vec![Grant::new(unit(1), Scope::Unit)]);
        assert!(!kept.allows(SCOPED_READ.name()), "bên hiện tại không có");
        // Quyền không scoped mà bên hiện tại không có: không tự sinh ra.
        let reader = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]);
        let kept = bound(reader, &holding(&[(WRITE, unit(1), Scope::Unit)])).await;
        assert!(!kept.allows(WRITE.name()));
        // Tên danh mục không biết coi như scoped: khác nút thì bỏ.
        let ghost = |org| {
            Principal::with_grants(user(), [("ghost.x".to_owned(), Grant::new(org, Scope::Unit))])
                .in_tenant(tenant(7))
        };
        assert!(!bound(ghost(unit(1)), &ghost(unit(2))).await.allows("ghost.x"));
        // `notes.write` scoped (danh mục khác): khác nút thì bỏ.
        let scoped =
            PermissionCatalog::new(vec![("notes", vec![SCOPED_READ, SCOPED_WRITE])]).unwrap();
        let current = holding(&[(SCOPED_WRITE, unit(1), Scope::Unit)]);
        let limit = holding(&[(SCOPED_WRITE, unit(2), Scope::Unit)]);
        let kept = current.bounded_by(&test_tenant(), &limit, &scoped).await.unwrap();
        assert!(!kept.allows(SCOPED_WRITE.name()));
    }

    #[tokio::test]
    async fn ban_chup_co_rao_ban_ghi_thi_giu_rao() {
        let key = Uuid::from_u128(9);
        let current = Principal::new(user(), [READ.name().to_owned(), WRITE.name().to_owned()])
            .in_tenant(tenant(7))
            .via_api_key(key);
        let limit = Principal::with_all_permissions(user())
            .in_tenant(tenant(7))
            .via_api_key(key)
            .with_record_fence([READ.name().to_owned()]);
        let kept = bound(current.clone(), &limit).await;
        assert!(kept.has_record_fence());
        assert!(kept.fenced_out(&READ));
        assert!(!kept.fenced_out(&WRITE));
        assert!(kept.grants(&READ).is_empty());
        // Bản chụp không có rào: không thêm rào.
        let open =
            bound(current, &Principal::with_all_permissions(user()).in_tenant(tenant(7))).await;
        assert!(!open.has_record_fence());
    }
}

// `scope_on`: điều kiện danh sách của loại chia sẻ được, in ra SQL để xem có câu con đọc `kernel_shares` không.
mod scope_on {
    use super::*;
    use sea_orm::sea_query::{Query, SqliteQueryBuilder};
    use share::ShareRow;

    const NOTE_SHARES: ShareKind =
        ShareKind::new("notes.note", WRITE, &[ShareRelation::new("viewer", &[SCOPED_READ])]);
    const EXPORT_SHARES: ShareKind = ShareKind::new("notes.export", WRITE, &[]);

    fn sql(principal: &Principal, kind: &ShareKind) -> String {
        let condition = principal
            .scope_on(
                &test_tenant(),
                &SCOPED_READ,
                kind,
                ShareRow::OBJECT_ID,
                ShareRow::SUBJECT_ID,
                None::<crate::db::Col<ShareRow, Uuid>>,
            )
            .unwrap();
        Query::select()
            .expr(sea_orm::sea_query::Expr::val(1))
            .cond_where(condition.render(sea_orm::DbBackend::Sqlite))
            .to_string(SqliteQueryBuilder)
    }

    #[test]
    fn chi_doc_chia_se_khi_pham_vi_chua_phu_het() {
        let member = Principal::with_grants(
            user(),
            [(SCOPED_READ.name().to_owned(), Grant::new(unit(1), Scope::Unit))],
        );
        let shared = sql(&member, &NOTE_SHARES);
        assert!(shared.contains(r#"FROM "kernel_shares""#), "{shared}");
        assert!(shared.contains("'notes.note'") && shared.contains("'viewer'"), "{shared}");
        assert!(shared.contains(&user().to_string()), "chia cho chính người gọi: {shared}");
        // Có quyền toàn khách, hay loại không có quan hệ nào cho quyền này: không cần câu con.
        let whole = Principal::with_grants(
            user(),
            [(SCOPED_READ.name().to_owned(), Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant))],
        );
        assert!(
            !sql(&whole, &NOTE_SHARES).contains(r#"FROM "kernel_shares""#),
            "{}",
            sql(&whole, &NOTE_SHARES)
        );
        assert!(!sql(&member, &EXPORT_SHARES).contains(r#"FROM "kernel_shares""#));
        // Key chỉ bản ghi đã chọn: thêm câu con theo chính key; loại không có quan hệ thì không thấy gì.
        let key = member
            .clone()
            .via_api_key(Uuid::from_u128(77))
            .with_record_fence([SCOPED_READ.name().to_owned()]);
        let fenced = sql(&key, &NOTE_SHARES);
        assert!(
            fenced.contains("'api_key'") && fenced.contains(&Uuid::from_u128(77).to_string()),
            "{fenced}"
        );
        assert!(
            sql(&key, &EXPORT_SHARES).ends_with("WHERE FALSE"),
            "{}",
            sql(&key, &EXPORT_SHARES)
        );
    }
}

// `ScopedPermission`: không có `require` / `has` (kiểm tra lúc biên dịch); `may_attempt` là chốt "bắt đầu được không".
// `default_unit` (cần cây tổ chức khi có rào) ở `tests/tree.rs`.
#[test]
fn quyen_theo_nut_chot_som() {
    const NOTES: ScopedPermission = ScopedPermission::new("notes.read", "Read notes.");
    assert!(NOTES.permission().is_scoped());
    assert_eq!(Permission::from(NOTES).name(), "notes.read");
    assert_eq!((NOTES.name(), NOTES.description()), ("notes.read", "Read notes."));
    let one = holding(&[(SCOPED_READ, unit(1), Scope::Unit)]);
    one.may_attempt(&NOTES).unwrap();
    let none = holding(&[]);
    assert_eq!(none.may_attempt(&NOTES).unwrap_err().code(), "permission_denied");
}
