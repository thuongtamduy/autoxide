//! Mỗi luật nguồn của `cargo xtask check` mà `cargo autoxide check` áp thêm cho module ngoài repo có một test ở đây:
//! dựng crate tạm vi phạm đúng luật đó, chạy `check` thật và đòi đúng tên luật (cùng một bản tốt không báo gì).
//! Logic từng luật được test ở file của luật; đây là test "luật có được nối vào lệnh".

use std::path::PathBuf;

use super::check;

const MANIFEST: &str =
    "[package]\nname = \"acme-notes\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

const LIB: &str = "pub mod api;\nmod service;\npub fn module() -> impl Module {\n    M\n}\n\
                   impl Module for M {\n    fn name(&self) -> &'static str {\n        \"notes\"\n    }\n}\n";

/// Crate mô-đun hợp lệ tối thiểu cộng các file thêm (ghi đè file cùng đường dẫn).
fn crate_with(extra: &[(&str, &str)]) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let dir = std::env::temp_dir().join(format!(
        "autoxide-rules-test-{}-{nanos}-{}",
        std::process::id(),
        extra.len()
    ));
    let base: [(&str, &str); 3] =
        [("Cargo.toml", MANIFEST), ("src/lib.rs", LIB), ("src/api.rs", "pub trait Notes {}\n")];
    let files = base.iter().filter(|(path, _)| !extra.iter().any(|(other, _)| other == path));
    for (path, text) in files.chain(extra.iter()) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("file has a parent")).expect("create dir");
        std::fs::write(path, text).expect("write file");
    }
    dir
}

/// Tên luật của các vi phạm khi kiểm crate gồm `extra`.
fn rules(extra: &[(&str, &str)]) -> Vec<String> {
    let dir = crate_with(extra);
    let result = check(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    let (_, violations) = result.expect("check runs");
    violations.iter().map(|violation| violation.rule.to_owned()).collect()
}

fn has(found: &[String], rule: &str) -> bool {
    found.iter().any(|name| name == rule)
}

#[cfg(unix)]
#[test]
fn migration_cu_bi_bao() {
    let bad = rules(&[("src/service.rs", "use sea_orm_migration::MigrationTrait;\n")]);
    assert!(has(&bad, "migration-legacy"), "{bad:?}");
    assert!(!has(&rules(&[]), "migration-legacy"));
}

#[cfg(unix)]
#[test]
fn ten_lenh_viet_cung_bi_bao() {
    let bad = rules(&[("src/doctor.rs", "const HINT: &str = \"Run `autoxide doctor`.\";\n")]);
    assert!(has(&bad, "program-name"), "{bad:?}");
    assert!(!has(&rules(&[]), "program-name"));
}

#[cfg(unix)]
#[test]
fn unstable_thieu_feature_bi_bao() {
    let code = "use autoxide_kernel::unstable::throttle::address_key;\n";
    let bad = rules(&[("src/service.rs", code)]);
    assert!(has(&bad, "unstable-feature"), "{bad:?}");
    let manifest = format!(
        "{MANIFEST}[dependencies]\nautoxide-kernel = {{ version = \"1\", features = [\"unstable\"] }}\n"
    );
    let good = rules(&[("Cargo.toml", &manifest), ("src/service.rs", code)]);
    assert!(!has(&good, "unstable-feature"), "{good:?}");
}

#[cfg(unix)]
#[test]
fn nhan_so_do_theo_khach_bi_bao() {
    let bad =
        "fn f() {\n    metrics::counter!(\"notes_total\", \"tenant_id\" => id).increment(1);\n}\n";
    assert!(has(&rules(&[("src/service.rs", bad)]), "metric-labels"));
    let good =
        "fn f() {\n    metrics::counter!(\"notes_total\", \"kind\" => \"x\").increment(1);\n}\n";
    assert!(!has(&rules(&[("src/service.rs", good)]), "metric-labels"));
}

#[cfg(unix)]
#[test]
fn khoa_theo_dia_chi_tho_bi_bao() {
    let bad = "fn f() {\n    let key = format!(\"otp-ip:{ip}\");\n}\n";
    assert!(has(&rules(&[("src/service.rs", bad)]), "address-key"));
    let good = "fn f() {\n    // address-key: already grouped by block\n    let key = format!(\"otp-ip:{block}\");\n}\n";
    assert!(!has(&rules(&[("src/service.rs", good)]), "address-key"));
}

#[cfg(unix)]
#[test]
fn doc_trang_truoc_khi_kiem_quyen_bi_bao() {
    let handler = |body: &str| {
        format!(
            "#[endpoint(\n    get,\n    path = \"/\",\n    permission = \"notes.read\",\n    \
             responses((status = 200, description = \"Ok.\")),\n)]\nasync fn list(\n    principal: Principal,\n    \
             Query(page): Query<PageQuery>,\n) -> Result<Page<Note>, Error> {{\n{body}\n}}\n"
        )
    };
    let bad = handler(
        "    let page = PageRequest::try_from(page)?;\n    service.list(&principal, &page).await",
    );
    assert!(has(&rules(&[("src/http.rs", &bad)]), "permission-first"));
    let good = handler(
        "    principal.require(&NOTES_READ)?;\n    let page = PageRequest::try_from(page)?;\n    \
         service.list(&principal, &page).await",
    );
    assert!(!has(&rules(&[("src/http.rs", &good)]), "permission-first"));
}

#[cfg(unix)]
#[test]
fn permission_theo_nut_chi_kiem_o_dau_do_bi_bao() {
    let permissions =
        "pub const READ: ScopedPermission = ScopedPermission::new(\"notes.read\", \"Read.\");\n";
    let bad = "fn get(principal: &Principal) -> Result<(), Error> {\n    principal.may_attempt(&READ)?;\n    Ok(())\n}\n";
    let found = rules(&[("src/permissions.rs", permissions), ("src/service.rs", bad)]);
    assert!(has(&found, "scoped-check"), "{found:?}");
    let good = "fn get(principal: &Principal, unit: Unit) -> Result<(), Error> {\n    \
                principal.require_at(&READ, unit)?;\n    Ok(())\n}\n";
    let found = rules(&[("src/permissions.rs", permissions), ("src/service.rs", good)]);
    assert!(!has(&found, "scoped-check"), "{found:?}");
}

#[cfg(unix)]
#[test]
fn file_qua_dai_bi_bao() {
    let long = "// line\n".repeat(1201);
    assert!(has(&rules(&[("src/service.rs", &long)]), "file-length"));
    let ok = "// line\n".repeat(1200);
    assert!(!has(&rules(&[("src/service.rs", &ok)]), "file-length"));
}

#[cfg(unix)]
#[test]
fn database_tho_bi_bao() {
    let bad = "fn f(tenant: &TenantContext) {\n    let database = tenant.database();\n}\n";
    assert!(has(&rules(&[("src/service.rs", bad)]), "raw-database"));
}

#[cfg(unix)]
#[test]
fn sql_viet_tay_can_ly_do_tai_cho() {
    let bad = "fn f(db: Db) {\n    db.sql(\"select 1\");\n}\n";
    assert!(has(&rules(&[("src/service.rs", bad)]), "raw-sql"));
    let reasoned = "fn f(db: Db) {\n    // raw-sql: measured 40 ms with the builder, 3 ms by hand\n    db.sql(\"select 1\");\n}\n";
    assert!(!has(&rules(&[("src/service.rs", reasoned)]), "raw-sql"));
    // Chỉ ghi nhãn, không có lý do: vẫn báo.
    let empty = "fn f(db: Db) {\n    // raw-sql:\n    db.sql(\"select 1\");\n}\n";
    assert!(has(&rules(&[("src/service.rs", empty)]), "raw-sql"));
    // File migration không tính (viết bằng `Plan::sql`).
    assert!(!has(&rules(&[("src/migration.rs", bad)]), "raw-sql"));
}

#[cfg(unix)]
#[test]
fn thu_vien_database_thang_bi_bao() {
    let bad = "use sea_orm::ConnectionTrait;\n";
    assert!(has(&rules(&[("src/service.rs", bad)]), "wrapped-paths"));
}

#[cfg(unix)]
#[test]
fn record_chua_dang_ky_bi_bao() {
    let bad = "#[derive(Record)]\npub(crate) struct Note {\n    id: String,\n}\n";
    assert!(has(&rules(&[("src/entity.rs", bad)]), "record-registered"));
    // Record riêng tư khai trong migration theo schema của thời nó: không khai ở `Manifest::records()`.
    let private = "#[derive(Record)]\nstruct Note {\n    id: String,\n}\n";
    assert!(!has(&rules(&[("src/migration/m0002_fill.rs", private)]), "record-registered"));
    // Record `pub(crate)` trong file migration thì mã ngoài dùng được: vẫn phải khai.
    assert!(has(&rules(&[("src/migration/m0002_fill.rs", bad)]), "record-registered"));
}

#[cfg(unix)]
#[test]
fn permission_sai_tien_to_bi_bao() {
    let bad = "pub const WRITE: Permission = Permission::new(\"write\", \"Write notes.\");\n";
    assert!(has(&rules(&[("src/permissions.rs", bad)]), "permission-prefix"));
    let good =
        "pub const WRITE: Permission = Permission::new(\"notes.write\", \"Write notes.\");\n";
    assert!(!has(&rules(&[("src/permissions.rs", good)]), "permission-prefix"));
}
