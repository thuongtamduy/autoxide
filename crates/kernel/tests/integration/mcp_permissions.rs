//! Khai permission của tool MCP (`Tool::requires`, `or_requires`, `also_requires`): ai thấy tool (`allows`) và ai gọi
//! được (`authorize`, kể cả xác nhận lại và quyền chỉ đọc). Không chạm database; phần đi qua endpoint `/mcp` thật ở
//! `mcp.rs`.

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

const NOTES_WRITE: Permission = Permission::new("notes.write", "Write notes.");
const NOTES_PUBLISH: Permission = Permission::new("notes.publish", "Publish notes.");

/// Tool có nhiều permission thay thế (như REST `permission = [a, b, c]`): có một trong số đó là thấy và gọi được,
/// không có cái nào thì bị từ chối `permission_denied`.
#[test]
fn permission_thay_the() {
    let own = Permission::new("notes.write_own", "Write own notes.");
    let draft = Permission::new("notes.draft", "Write drafts.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool = Tool::new("edit", "x", noop)
        .requires(NOTES_WRITE)
        .or_requires(own)
        .or_requires(draft)
        .or_requires(own);
    let with = |permission: &str| Principal::new(Uuid::nil(), [permission.to_owned()]);
    for permission in ["notes.write", "notes.write_own", "notes.draft"] {
        assert!(tool.allows(&with(permission)), "{permission}");
        tool.authorize(&with(permission)).unwrap();
    }
    assert!(!tool.allows(&with("notes.read")));
    assert_eq!(tool.authorize(&with("notes.read")).unwrap_err().code(), "permission_denied");
    // Khai trùng chỉ giữ một lần; thứ tự giữ như lúc khai.
    assert_eq!(
        tool.alternatives().iter().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write_own", "notes.draft"]
    );
    assert_eq!(
        tool.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write", "notes.write_own", "notes.draft"]
    );
}

/// Xác nhận lại (step-up) của tool như REST: chỉ đòi khi mọi permission người gọi đang có trong danh sách đều cần,
/// không phụ thuộc thứ tự khai; người chỉ đọc gọi tool ghi bị từ chối dù có permission thay thế thứ ba.
#[test]
fn permission_thay_the_xac_nhan_lai_va_chi_doc() {
    use autoxide_kernel::access::Risk;
    use autoxide_kernel::unstable::access::{PermissionCatalog, StepUp};
    let purge = Permission::new("notes.purge", "Purge notes.").with_risk(Risk::Destructive);
    let own = Permission::new("notes.write_own", "Write own notes.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool =
        Tool::new("edit", "x", noop).requires(NOTES_WRITE).or_requires(own).or_requires(purge);
    let window = jiff::SignedDuration::from_mins(15);
    let stale = || {
        let at = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(20);
        StepUp::new(Some(at), window)
    };
    let with = |names: &[&str]| {
        Principal::new(Uuid::nil(), names.iter().map(|name| (*name).to_owned()))
            .with_step_up(stale())
    };
    // Chỉ có permission thứ ba (Destructive), phiên cũ: phải xác nhận lại.
    assert_eq!(tool.authorize(&with(&["notes.purge"])).unwrap_err().code(), "step_up_required");
    // Có thêm một permission thường: đủ, dù permission Destructive đứng trước hay sau trong danh sách.
    tool.authorize(&with(&["notes.purge", "notes.write_own"])).unwrap();
    let reversed = Tool::new("edit", "x", noop).requires(purge).or_requires(own);
    reversed.authorize(&with(&["notes.purge", "notes.write_own"])).unwrap();
    // Người chỉ đọc: tool ghi bị từ chối trước mọi permission.
    let catalog = PermissionCatalog::new(vec![("notes", vec![NOTES_WRITE, own, purge])]).unwrap();
    let reader = Principal::new(Uuid::nil(), ["notes.purge".to_owned()]).read_only(&catalog);
    assert_eq!(tool.authorize(&reader).unwrap_err().code(), "read_only_access");
    // Chỉ khai `or_requires` (quên `requires`): vẫn cần một permission, không mở cho mọi người.
    let forgot = Tool::new("edit", "x", noop).or_requires(own).or_requires(purge);
    assert!(!forgot.allows(&Principal::new(Uuid::nil(), Vec::<String>::new())));
    assert_eq!(
        forgot.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write_own", "notes.purge"]
    );
    // `or_requires` trước `requires`: không mất permission nào, thứ tự khai không đổi kết quả.
    let later = Tool::new("edit", "x", noop).or_requires(own).requires(purge);
    assert_eq!(
        later.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.purge", "notes.write_own"]
    );
    assert!(later.allows(&Principal::new(Uuid::nil(), ["notes.write_own".to_owned()])));
    // Khai trùng permission chính: chỉ một lần.
    let twice = Tool::new("edit", "x", noop).requires(own).or_requires(own);
    assert_eq!(twice.permissions().count(), 1);
}

/// `also_requires`: người gọi cần permission mở tool VÀ mọi permission thêm — thiếu một là không thấy tool
/// (`allows`, nền của `tools/list`) và gọi bị từ chối; permission thêm cần xác nhận lại thì đòi xác nhận lại như REST.
#[test]
fn permission_them_an_tool_va_tu_choi_luc_goi() {
    use autoxide_kernel::access::Risk;
    use autoxide_kernel::unstable::access::StepUp;
    let read = Permission::new("notes.log.read", "Read the log.");
    let purge = Permission::new("notes.purge", "Purge notes.").with_risk(Risk::Destructive);
    let own = Permission::new("notes.write_own", "Write own notes.");
    let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
    let tool = Tool::new("retry", "x", noop)
        .requires(NOTES_WRITE)
        .or_requires(own)
        .also_requires(read)
        .also_requires(read);
    assert_eq!(tool.also_required(), [read]);
    // Tập "bất kỳ một" không đổi (gate `mcp-parity` so nó với REST).
    assert_eq!(
        tool.permissions().map(|permission| permission.name()).collect::<Vec<_>>(),
        ["notes.write", "notes.write_own"]
    );
    let with =
        |names: &[&str]| Principal::new(Uuid::nil(), names.iter().map(|name| (*name).to_owned()));
    for missing in [vec!["notes.write"], vec!["notes.write_own"], vec!["notes.log.read"], vec![]] {
        let principal = with(&missing);
        assert!(!tool.allows(&principal), "{missing:?}");
        assert_eq!(
            tool.authorize(&principal).unwrap_err().code(),
            "permission_denied",
            "{missing:?}"
        );
    }
    for enough in [["notes.write", "notes.log.read"], ["notes.write_own", "notes.log.read"]] {
        assert!(tool.allows(&with(&enough)), "{enough:?}");
        tool.authorize(&with(&enough)).unwrap();
    }
    // Permission thêm là loại cần xác nhận lại, phiên đã cũ: thấy tool, nhưng gọi phải xác nhận lại.
    let guarded = Tool::new("wipe", "x", noop).requires(NOTES_WRITE).also_requires(purge);
    let at = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(20);
    let stale = with(&["notes.write", "notes.purge"])
        .with_step_up(StepUp::new(Some(at), jiff::SignedDuration::from_mins(15)));
    assert!(guarded.allows(&stale));
    assert_eq!(guarded.authorize(&stale).unwrap_err().code(), "step_up_required");
    let fresh = with(&["notes.write", "notes.purge"]).with_step_up(StepUp::new(
        Some(autoxide_kernel::time::Timestamp::now()),
        jiff::SignedDuration::from_mins(15),
    ));
    guarded.authorize(&fresh).unwrap();
    // Chỉ khai `also_requires`: cần mọi permission của nó.
    let only = Tool::new("audit", "x", noop).also_requires(read).also_requires(NOTES_WRITE);
    assert!(!only.allows(&with(&["notes.log.read"])));
    assert_eq!(only.authorize(&with(&["notes.write"])).unwrap_err().code(), "permission_denied");
    only.authorize(&with(&["notes.write", "notes.log.read"])).unwrap();
}

/// Lỗi khai permission của tool báo lúc khởi động module: `requires` gọi hai lần với hai permission khác nhau (lần hai
/// từng âm thầm thay lần một), `for_any_signed_in` cùng `also_requires` (mâu thuẫn), permission `also_requires` không
/// module nào khai. Khai đúng (`requires` lặp lại cùng permission, `requires` + `also_requires`) thì không lỗi.
#[tokio::test]
async fn loi_khai_permission_cua_tool() {
    TestDatabase::run(async |test| {
        struct Declared(bool);
        impl Module for Declared {
            fn manifest(&self) -> Manifest {
                Manifest::new("notes", "").permissions([NOTES_WRITE, NOTES_PUBLISH])
            }

            fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
                let noop = |_: TenantContext, _: Principal, _: NoInput| async move { Ok(()) };
                let mut tools = vec![
                    Tool::new("same", "x", noop).requires(NOTES_WRITE).requires(NOTES_WRITE),
                    Tool::new("both", "x", noop).requires(NOTES_WRITE).also_requires(NOTES_PUBLISH),
                ];
                if self.0 {
                    tools.extend([
                        Tool::new("double", "x", noop)
                            .requires(NOTES_WRITE)
                            .requires(NOTES_PUBLISH),
                        Tool::new("anyone", "x", noop)
                            .for_any_signed_in()
                            .also_requires(NOTES_WRITE),
                        Tool::new("extra", "x", noop)
                            .requires(NOTES_WRITE)
                            .also_requires(Permission::new("notes.audit", "x")),
                    ]);
                }
                context.tools(tools)
            }
        }
        let started = async |broken: bool| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = DatabaseConfig::read(&mut reader);
            let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
            let mut modules = Modules::new(vec![Box::new(Declared(broken))]).unwrap();
            modules.start(&database).unwrap();
            modules
        };
        assert!(started(false).await.tools().is_ok());
        let error = started(true).await.tools().unwrap_err().to_string();
        assert!(
            error.contains(
                "tool `notes.double` calls `requires` twice (`notes.write`, then `notes.publish`)"
            ),
            "{error}"
        );
        assert!(
            error.contains(
                "tool `notes.anyone` is for any signed-in caller but also requires a permission"
            ),
            "{error}"
        );
        assert!(
            error.contains("requires permission `notes.audit`, which no module declares"),
            "{error}"
        );
        assert!(!error.contains("notes.same") && !error.contains("notes.both"), "{error}");
    })
    .await
    .unwrap();
}
