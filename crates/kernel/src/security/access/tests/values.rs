// Giá trị và khai báo của phân quyền: tên ổn định (lưu vào database, audit, API), đọc ngược từ tên, mức rủi ro suy từ
// tên permission, danh mục và luật tách nhiệm vụ. Phần thuần, không database.

use super::super::*;

#[test]
fn ten_on_dinh_cua_do_sau_doc_lai_duoc() {
    for (scope, name) in [
        (Scope::Own, "own"),
        (Scope::Unit, "unit"),
        (Scope::Subtree, "subtree"),
        (Scope::Tenant, "tenant"),
    ] {
        assert_eq!(scope.as_str(), name);
        assert_eq!(Scope::parse(name), Some(scope), "{name}");
    }
    assert_eq!(Scope::parse("Tenant"), None);
    assert_eq!(Scope::parse(""), None);
}

#[test]
fn ten_on_dinh_cua_loai_nguoi_goi_doc_lai_duoc() {
    for (kind, name) in [
        (ActorKind::Human, "user"),
        (ActorKind::Agent, "agent"),
        (ActorKind::Service, "service"),
        (ActorKind::System, "system"),
        (ActorKind::Support, "support"),
        (ActorKind::App, "app"),
        (ActorKind::Scim, "scim"),
    ] {
        assert_eq!(kind.as_str(), name);
        assert_eq!(ActorKind::parse(name), Some(kind), "{name}");
    }
    // `human` là tên cũ của người dùng; tên lạ thì không đoán.
    assert_eq!(ActorKind::parse("human"), Some(ActorKind::Human));
    assert_eq!(ActorKind::parse("robot"), None);
    assert_eq!(ActorKind::parse(""), None);
}

#[test]
fn duong_vao_khach_co_ten_va_id() {
    let id = Uuid::from_u128(42);
    for (path, name, expected) in [
        (AccessPath::Direct, "direct", None),
        (AccessPath::Delegation(id), "delegation", Some(id)),
        (AccessPath::Support(id), "support", Some(id)),
        (AccessPath::Automation(id), "automation", Some(id)),
        (AccessPath::OAuthGrant(id), "oauth_grant", Some(id)),
    ] {
        assert_eq!(path.as_str(), name);
        assert_eq!(path.id(), expected, "{name}");
    }
}

#[test]
fn ten_on_dinh_cua_muc_rui_ro() {
    let names: Vec<&str> =
        [Risk::Read, Risk::Write, Risk::Destructive, Risk::SensitiveData, Risk::Money]
            .into_iter()
            .map(Risk::as_str)
            .collect();
    assert_eq!(names, ["read", "write", "destructive", "sensitive_data", "money"]);
}

#[test]
fn muc_rui_ro_suy_tu_duoi_ten() {
    for (name, risk) in [
        ("notes.read", Risk::Read),
        (".read", Risk::Read),
        ("notes.audit.read", Risk::Read),
        ("notes.write", Risk::Write),
        ("read", Risk::Write),
        ("notes.reads", Risk::Write),
        ("notes.xread", Risk::Write),
        ("notes.rexd", Risk::Write),
        ("notes.read.all", Risk::Write),
        ("r", Risk::Write),
        ("", Risk::Write),
    ] {
        assert_eq!(Permission::new(name, "Write notes.").risk(), risk, "{name}");
    }
    let purge = Permission::new("notes.purge", "Write notes.").with_risk(Risk::Destructive);
    assert_eq!(purge.risk(), Risk::Destructive);
}

#[test]
fn permission_giu_mo_ta_va_pham_vi() {
    let plain = Permission::new("notes.write", "Write notes.");
    assert_eq!(plain.name(), "notes.write");
    assert_eq!(plain.description(), "Write notes.");
    assert!(!plain.is_scoped());
    assert!(plain.scoped().is_scoped());
}

const SUPPLIERS: Permission = Permission::new("demo.suppliers", "Read notes.");
const PAY: Permission = Permission::new("demo.pay", "Write notes.");

fn demo_catalog() -> PermissionCatalog {
    PermissionCatalog::new(vec![("demo", vec![SUPPLIERS, PAY])]).unwrap()
}

#[test]
fn cap_xung_dot_va_lenh_hai_nguoi_giu_dung_khai_bao() {
    let conflict = PermissionConflict::new(&SUPPLIERS, &PAY, "Fake suppliers.");
    assert_eq!(
        (conflict.first(), conflict.second(), conflict.reason()),
        ("demo.suppliers", "demo.pay", "Fake suppliers.")
    );
    let refund = DualControl::new("demo.refund", "Refund an order.", &PAY);
    assert_eq!(
        (refund.command(), refund.description(), refund.approver()),
        ("demo.refund", "Refund an order.", "demo.pay")
    );
    assert!(!refund.has_threshold());
    assert!(refund.above_threshold().has_threshold());

    let catalog = demo_catalog()
        .with_duties(vec![("demo", vec![conflict], vec![refund, refund.above_threshold()])])
        .unwrap_err();
    assert_eq!(catalog.len(), 1, "same command twice: {catalog:?}");
    let catalog = demo_catalog()
        .with_duties(vec![(
            "demo",
            vec![conflict],
            vec![refund, DualControl::new("demo.void", "Void.", &PAY)],
        )])
        .unwrap();
    assert_eq!(catalog.conflicts(), [conflict]);
    let commands: Vec<&str> = catalog.dual_controls().iter().map(DualControl::command).collect();
    assert_eq!(commands, ["demo.refund", "demo.void"]);
    assert!(catalog.dual_control("demo.missing").is_none());
    assert!(demo_catalog().conflicts().is_empty());
    assert!(demo_catalog().dual_controls().is_empty());
}

#[test]
fn ten_lenh_hai_nguoi_dai_toi_da_64_ky_tu() {
    // "demo." (5) + 59 ký tự = 64: được; thêm một ký tự là quá.
    let longest: &'static str = Box::leak(format!("demo.{}", "a".repeat(59)).into_boxed_str());
    let too_long: &'static str = Box::leak(format!("demo.{}", "a".repeat(60)).into_boxed_str());
    assert_eq!(longest.len(), 64);
    assert!(
        demo_catalog()
            .with_duties(vec![("demo", vec![], vec![DualControl::new(longest, "Long.", &PAY)])])
            .is_ok()
    );
    let problems = demo_catalog()
        .with_duties(vec![("demo", vec![], vec![DualControl::new(too_long, "Long.", &PAY)])])
        .unwrap_err();
    assert_eq!(problems.len(), 1, "{problems:?}");
    // Một permission xung đột với chính nó cũng là lỗi khai báo.
    let problems = demo_catalog()
        .with_duties(vec![("demo", vec![PermissionConflict::new(&PAY, &PAY, "Same.")], vec![])])
        .unwrap_err();
    assert_eq!(problems.len(), 1, "{problems:?}");
}

#[test]
fn oauth_giu_client_va_audience() {
    let grant = Uuid::from_u128(9);
    let access = OAuthAccess::new(grant, "https://client.example/app", "https://api.example/mcp");
    assert_eq!(access.grant_id(), grant);
    assert_eq!(access.client_id(), "https://client.example/app");
    assert_eq!(access.audience(), "https://api.example/mcp");
    let principal = Principal::new(Uuid::from_u128(1), Vec::<String>::new());
    assert!(principal.oauth().is_none());
    let principal = principal.with_oauth(access.clone());
    assert_eq!(principal.oauth(), Some(&access));
    assert_eq!(principal.actor_kind(), ActorKind::Agent);
}

const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");
const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");
const NOTES_EXPORT: Permission = Permission::new("notes.export", "Read notes.");
const NOTE_SHARES: ShareKind = ShareKind::new(
    "notes.note",
    NOTES_WRITE,
    &[
        ShareRelation::new("viewer", &[NOTES_READ]),
        ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE]),
    ],
);

#[test]
fn loai_chia_se_khai_quan_he_va_quyen() {
    assert_eq!(NOTE_SHARES.name(), "notes.note");
    assert_eq!(NOTE_SHARES.manage(), NOTES_WRITE);
    let names: Vec<&str> = NOTE_SHARES.relations().iter().map(ShareRelation::name).collect();
    assert_eq!(names, ["viewer", "editor"]);
    let editor = NOTE_SHARES.relation("editor").unwrap();
    assert_eq!(editor.name(), "editor");
    assert_eq!(editor.permissions(), [NOTES_READ, NOTES_WRITE]);
    assert_eq!(NOTE_SHARES.relation("viewer").unwrap().permissions(), [NOTES_READ]);
    assert!(NOTE_SHARES.relation("owner").is_none());
    assert_eq!(NOTE_SHARES.relations_giving(&NOTES_READ), ["viewer", "editor"]);
    assert_eq!(NOTE_SHARES.relations_giving(&NOTES_WRITE), ["editor"]);
    assert!(NOTE_SHARES.relations_giving(&NOTES_EXPORT).is_empty());
}

#[test]
fn chu_the_chia_se_luu_va_doc_lai() {
    let id = Uuid::from_u128(5);
    for (subject, kind) in [
        (ShareSubject::User(id), "user"),
        (ShareSubject::Role(id), "role"),
        (ShareSubject::Org(OrgId::from_uuid(id)), "org"),
        (ShareSubject::ApiKey(id), "api_key"),
    ] {
        assert_eq!(subject.kind(), kind);
        assert_eq!(subject.id(), id);
        assert_eq!(ShareSubject::parse(kind, id), Some(subject), "{kind}");
    }
    assert_eq!(ShareSubject::parse("group", id), None);
}
