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

// Phiên "xem như": chỉ có hiệu lực khi đang có người xem; bản chụp cho job giữ cả người xem lẫn phiên.
#[test]
fn phien_xem_nhu_chi_co_khi_dang_xem() {
    let session = Uuid::now_v7();
    let normal = Principal::new(Uuid::now_v7(), ["notes.read".to_owned()]);
    assert!(!normal.is_viewing());
    assert_eq!(normal.clone().in_view_session(session).view_session(), None);
    let viewing = normal.viewed_by(Uuid::now_v7()).in_view_session(session);
    assert!(viewing.is_viewing());
    assert_eq!(viewing.view_session(), Some(session));
    let restored = viewing.snapshot().restore();
    assert!(restored.is_viewing());
    assert_eq!(restored.view_session(), Some(session));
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

// Dấu "qua MCP" đi theo bản chụp vào job, kể cả sau khi thu hẹp quyền; bản chụp cũ (chưa có trường) đọc được, không dấu.
#[test]
fn ban_chup_giu_dau_qua_mcp() {
    let person = Principal::new(Uuid::now_v7(), ["notes.read".to_owned()]);
    assert!(!person.via_mcp());
    let plain = serde_json::to_value(person.snapshot()).unwrap();
    assert!(plain.get("via_mcp").is_none(), "không dấu thì JSON như trước");
    assert!(!serde_json::from_value::<PrincipalSnapshot>(plain).unwrap().restore().via_mcp());
    let tool = person.through_mcp();
    let json = serde_json::to_value(tool.snapshot()).unwrap();
    let restored = serde_json::from_value::<PrincipalSnapshot>(json).unwrap().restore();
    assert!(restored.via_mcp());
    assert!(restored.clone().only(["notes.read"]).snapshot().restore().via_mcp());
    assert_eq!(restored.actor_kind(), ActorKind::Human, "loại bên gọi không đổi");
}

#[test]
fn ban_chup_giu_ly_do_ngoai_rao() {
    let catalog = PermissionCatalog::new(vec![("notes", vec![READ, WRITE])]).unwrap();
    let allowed = BTreeSet::from(["notes.read".to_owned()]);
    let principal =
        Principal::with_all_permissions(Uuid::now_v7()).within(Some(&allowed), &catalog);
    assert!(principal.outside_guardrail("notes.write"));
    let json = serde_json::to_value(principal.snapshot()).unwrap();
    let restored = serde_json::from_value::<PrincipalSnapshot>(json.clone()).unwrap().restore();
    assert!(restored.outside_guardrail("notes.write"), "lý do ngoài rào còn sau khi khôi phục");
    assert!(!restored.allows("notes.write"));
    // Snapshot cũ (chưa có trường này): tên bị cắt khôi phục thành cấm của role, vẫn không có quyền.
    let mut old = json;
    old.as_object_mut().unwrap().remove("outside_guardrail");
    let restored = serde_json::from_value::<PrincipalSnapshot>(old).unwrap().restore();
    assert!(!restored.outside_guardrail("notes.write"));
    assert!(!restored.allows("notes.write"));
}
