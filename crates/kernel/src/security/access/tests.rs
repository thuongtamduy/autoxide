use super::*;
use crate::error::ErrorKind;

#[test]
fn ban_chup_nguoi_goi_dung_lai_dung_quyen() {
    let org = OrgId::from_uuid(Uuid::now_v7());
    let principal = Principal::with_grants(
        Uuid::now_v7(),
        [
            ("content.read".to_owned(), Grant::new(org, Scope::Subtree)),
            ("content.write".to_owned(), Grant::new(org, Scope::Own)),
        ],
    )
    .via_api_key(Uuid::now_v7());
    let snapshot: PrincipalSnapshot =
        serde_json::from_value(serde_json::to_value(principal.snapshot()).unwrap()).unwrap();
    let restored = snapshot.restore();
    assert_eq!(restored.user_id(), principal.user_id());
    assert_eq!(restored.grant_map(), principal.grant_map());
    assert_eq!(restored.snapshot(), principal.snapshot());
    let admin = Principal::with_all_permissions(Uuid::now_v7());
    assert!(admin.snapshot().restore().has_all_permissions());
}

const READ: Permission = Permission::new("notes.read", "Read notes.");

struct OnlyOne(Uuid);

#[async_trait::async_trait]
impl PostingVerifier for OnlyOne {
    async fn is_verified(
        &self,
        _tenant: &crate::tenancy::TenantContext,
        user_id: Uuid,
    ) -> Result<bool, Error> {
        Ok(user_id == self.0)
    }
}

#[tokio::test]
async fn xac_thuc_tai_khoan_mac_dinh_cho_qua_khi_chua_ai_dang_ky() {
    let slot = PostingVerification::default();
    let early = slot.clone();
    let (verified, other) = (Uuid::now_v7(), Uuid::now_v7());
    assert!(!slot.is_registered());
    assert!(
        slot.is_verified(&crate::tenancy::test_tenant(), other).await.unwrap(),
        "no verifier registered: every posting counts as verified"
    );
    slot.register("auth", Arc::new(OnlyOne(verified))).unwrap();
    assert!(slot.register("compliance", Arc::new(OnlyOne(verified))).is_err(), "one only");
    assert!(early.is_registered(), "clones see a later registration");
    assert!(early.is_verified(&crate::tenancy::test_tenant(), verified).await.unwrap());
    assert!(!early.is_verified(&crate::tenancy::test_tenant(), other).await.unwrap());
}
const WRITE: Permission = Permission::new("notes.write", "Write notes.");

#[test]
fn danh_muc_hop_le_sap_theo_ten() {
    let catalog = PermissionCatalog::new(vec![
        ("notes", vec![WRITE, READ]),
        ("auth", vec![Permission::new("auth.roles.manage", "Manage roles.")]),
    ])
    .unwrap();

    let names: Vec<&str> = catalog.iter().map(Permission::name).collect();
    assert_eq!(names, ["auth.roles.manage", "notes.read", "notes.write"]);
    assert!(catalog.contains("notes.read"));
    assert!(!catalog.contains("notes.delete"));
}

#[test]
fn ten_sai_trung_hoac_thieu_mo_ta_bi_bao_cung_luc() {
    let problems = PermissionCatalog::new(vec![(
        "notes",
        vec![
            Permission::new("notes", "No action."),
            Permission::new("tags.read", "Wrong module."),
            Permission::new("notes.Write", "Upper case."),
            Permission::new("notes..read", "Empty segment."),
            Permission::new("notes.read", "First."),
            Permission::new("notes.read", " "),
        ],
    )])
    .unwrap_err();

    assert_eq!(problems.len(), 6, "{problems:#?}");
    assert!(problems[0].contains("must be named `notes.<action>`"), "{problems:#?}");
    assert!(problems.iter().any(|problem| problem.contains("declared twice")));
    assert!(problems.iter().any(|problem| problem.contains("has no description")));
}

#[test]
fn principal_kiem_permission() {
    let user = Uuid::now_v7();
    let reader = Principal::new(user, ["notes.read".to_owned()]);
    let admin = Principal::with_all_permissions(user);

    assert!(reader.require(&READ).is_ok());
    let denied = reader.require(&WRITE).unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Forbidden);
    assert_eq!(denied.code(), "permission_denied");
    assert_eq!(
        denied.message(),
        "This action needs the permission `notes.write`. Ask an administrator for a role \
         that has it."
    );
    assert!(admin.require(&WRITE).is_ok());
    assert!(admin.has_all_permissions());
    assert_eq!(reader.permissions(), ["notes.read"]);
    assert!(reader.allows("notes.read") && !reader.allows("notes.write"));
    assert_eq!(reader.api_key_id(), None);
    let key = Uuid::now_v7();
    assert_eq!(reader.clone().via_api_key(key).api_key_id(), Some(key));
    assert_eq!(reader.user_id(), user);
}

// Key chỉ bản ghi đã chọn: `grants()` không cho grant nào của permission thuộc loại chia sẻ được — module tự lọc theo
// grant (không qua `check_on` / `scope_on`) không với tới bản ghi nào, thay vì thấy mọi bản ghi của chủ key.
#[test]
fn grants_dong_voi_key_chi_ban_ghi_da_chon() {
    const OTHER: Permission = Permission::new("reports.read", "Read reports.");
    let owner =
        Principal::new(Uuid::now_v7(), ["notes.read".to_owned(), "reports.read".to_owned()]);
    let key =
        owner.clone().via_api_key(Uuid::now_v7()).with_record_fence(["notes.read".to_owned()]);
    assert!(key.has_record_fence());
    assert!(key.grants(&READ).is_empty(), "a module filtering by grants must reach no record");
    assert_eq!(key.grants(&OTHER), owner.grants(&OTHER), "other permissions keep their grants");
    // Không phải key: rào không có hiệu lực.
    let fenced_user = owner.clone().with_record_fence(["notes.read".to_owned()]);
    assert_eq!(fenced_user.grants(&READ), owner.grants(&READ));
}

// Vào chỉ đọc ("xem như", hỗ trợ chỉ đọc): mọi method ghi bị từ chối trước handler, kể cả endpoint chỉ đòi quyền
// đọc; method đọc vẫn qua. Người vào bình thường không bị chặn.
#[test]
fn vao_chi_doc_chan_moi_method_ghi() {
    use axum::http::Method;
    let normal = Principal::new(Uuid::now_v7(), ["notes.read".to_owned()]);
    let viewer = normal.clone().viewed_by(Uuid::now_v7());
    assert!(viewer.is_read_only());
    for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
        assert!(viewer.ensure_may_write(&method).is_ok(), "{method} must pass");
    }
    for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
        let error = viewer.ensure_may_write(&method).unwrap_err();
        assert_eq!(error.code(), "read_only_access", "{method} must be refused");
        assert!(normal.ensure_may_write(&method).is_ok(), "{method} by a normal caller passes");
    }
    // Bản chụp cho job giữ cờ chỉ đọc.
    assert!(viewer.snapshot().restore().ensure_may_write(&Method::POST).is_err());
}

mod principal;
mod tree;
mod values;

// Luật tự động và việc chạy sau từ bản chụp không phải phiên đăng nhập của người: chỗ "chỉ phiên của chính người"
// (duyệt, tạo credential) từ chối chúng mà không phải tự nhớ loại từng đường vào.
#[test]
fn luat_tu_dong_va_job_khong_phai_phien() {
    use crate::access::oauth::Credential;
    let person = Principal::new(Uuid::now_v7(), ["notes.read".to_owned()]);
    assert!(person.is_session());
    let run = Uuid::now_v7();
    let rule = person.clone().with_access(AccessPath::Automation(run));
    assert_eq!(rule.credential(), Credential::Automation(run));
    assert!(!rule.is_session());
    assert_eq!(rule.credential_id(), None);
    let job = person.snapshot().restore();
    assert_eq!(job.credential(), Credential::Job);
    assert!(!job.is_session());
    assert!(!job.snapshot().restore().is_session(), "a job queued by a job is still a job");
    let key = Uuid::now_v7();
    assert_eq!(person.via_api_key(key).snapshot().restore().credential(), Credential::ApiKey(key));
}
