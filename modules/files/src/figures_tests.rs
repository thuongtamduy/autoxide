//! Số liệu `files.blocked_by_scan`: đếm đúng file cần xử lý, chỉ hiện cho người có `files.manage` ở nút gốc, không tính
//! khách khác, và đi theo index. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::Scope;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::FileRow;

async fn count(app: &TestApp, who: &str, tenant: Option<&str>) -> Option<i64> {
    let mut request = app.get("/api/v1/kernel/figures").token(who);
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let body = request.send().await.unwrap().json();
    let figures = body["data"].as_array().unwrap_or_else(|| panic!("{body}"));
    let figure = figures.iter().find(|figure| figure["id"] == "files.blocked_by_scan")?;
    assert_eq!(figure["available"], true, "{body}");
    Some(figure["count"].as_i64().unwrap())
}

/// Tạo một file mang kết quả quét `status`.
async fn file(app: &TestApp, tenant: &TenantContext, who: &str, status: &str) -> Uuid {
    let (code, body) = crate::testing::upload_http(app, who, "a.txt", "text/plain", b"x").await;
    assert_eq!(code.as_u16(), 200, "{body}");
    let id: Uuid = body["data"]["file"]["id"].as_str().unwrap().parse().unwrap();
    let tx = tenant.db().begin_write().await.unwrap();
    tx.update::<FileRow>()
        .set(FileRow::SCAN_STATUS, status.to_owned())
        .filter(FileRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

const STATUSES: [&str; 5] = ["unscanned", "pending_scan", "clean", "infected", "scan_failed"];

#[tokio::test]
async fn dem_file_bi_chan_cho_nguoi_quan_ly_o_nut_goc() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let branch = OrgId::from_uuid(Uuid::now_v7());
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .member("ada", 1, root, &[("files.upload", Scope::Tenant)])
            .member("boss", 2, root, &[("files.manage", Scope::Tenant)])
            .member("branch", 3, branch, &[("files.manage", Scope::Tenant)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
        write.commit().await.unwrap();

        assert_eq!(count(&app, "boss", None).await, Some(0));
        let tenant = app.default_tenant();
        let mut last = Uuid::nil();
        for status in STATUSES {
            last = file(&app, &tenant, "ada", status).await;
        }
        assert_eq!(count(&app, "boss", None).await, Some(2));
        // Không có quyền, hay chỉ giữ ở một nhánh: con số của cả khách không hiện.
        for who in ["ada", "branch"] {
            assert_eq!(count(&app, who, None).await, None, "{who}");
        }
        // Đã đưa vào thùng rác là đã xử lý.
        let deleted = app.delete(&format!("/api/v1/files/{last}")).token("boss").send().await;
        assert_eq!(deleted.unwrap().status_code().as_u16(), 204);
        assert_eq!(count(&app, "boss", None).await, Some(1));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_tinh_vao() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let both = ["files.upload", "files.manage"];
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .tenant("acme")
            .tenant("globex")
            .user_in("acme", "ada", 1, &both)
            .user_in("globex", "gus", 2, &both)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        file(&app, &app.tenant("acme").await.unwrap(), "ada", "infected").await;
        assert_eq!(count(&app, "ada", Some("acme")).await, Some(1));
        assert_eq!(count(&app, "gus", Some("globex")).await, Some(0));
    })
    .await
    .unwrap();
}

/// Trang tổng quan đọc con số mỗi lần mở: câu đếm chỉ đọc dòng của hai trạng thái qua `files_file_scan_idx`, không quét
/// mọi file của khách.
#[tokio::test]
async fn cau_dem_di_theo_index_trang_thai() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .user("boss", 2, &["files.upload", "files.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let id = file(&app, &tenant, "boss", "clean").await;
        let read = tenant.db().read_latest();
        let model = read.find::<FileRow>().filter(FileRow::ID.eq(id)).one().await.unwrap().unwrap();
        // Đủ dòng để Postgres thích index hơn quét cả bảng; gần như mọi file đều sạch, như thật.
        let tx = tenant.db().begin_write().await.unwrap();
        let rows: Vec<FileRow> = (0..5000)
            .map(|index| FileRow {
                id: Uuid::now_v7(),
                // Mỗi file một chủ: chung một chủ thì index theo chủ (`files_file_owner_scan_idx`) rẻ ngang, và Postgres đổi qua lại
                // giữa hai index tuỳ autovacuum đã chạy hay chưa.
                owner_id: Uuid::now_v7(),
                scan_status: if index % 500 == 0 { "infected" } else { "clean" }.to_owned(),
                ..model.clone()
            })
            .collect();
        tx.insert_many(rows).exec().await.unwrap();
        tx.commit().await.unwrap();
        let database = autoxide_testkit::all_tenants(app.database());
        if test.backend() == DatabaseBackend::Postgres {
            let tx = database.begin_write().await.unwrap();
            tx.sql("ANALYZE files_file").execute().await.unwrap();
            tx.commit().await.unwrap();
        }
        let (counted, statements) = app.statements(count(&app, "boss", None)).await;
        assert_eq!(counted, Some(10));
        let sql = statements
            .iter()
            .find(|sql| sql.contains("FROM \"files_file\""))
            .unwrap_or_else(|| panic!("{statements:#?}"));
        let plan: Vec<String> = if test.backend() == DatabaseBackend::Sqlite {
            let sql = format!("EXPLAIN QUERY PLAN {sql}");
            let rows = database.read().sql(&sql).all::<(i64, i64, i64, String)>().await.unwrap();
            rows.into_iter().map(|(_, _, _, detail)| detail).collect()
        } else {
            let inlined = inlined(sql, &tenant);
            let rows = database.read().sql(&format!("EXPLAIN {inlined}")).all::<(String,)>().await;
            rows.unwrap().into_iter().map(|(line,)| line).collect()
        };
        assert!(plan.iter().any(|line| line.contains("files_file_scan_idx")), "{sql}\n{plan:#?}");
    })
    .await
    .unwrap();
}

/// `sql` với mỗi `$n` thay bằng giá trị thật, chọn theo chữ đứng trước nó: `EXPLAIN` không nhận tham số qua đường này.
fn inlined(sql: &str, tenant: &TenantContext) -> String {
    let mut out = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        out.push_str(&rest[..at]);
        let value = if out.ends_with("\"tenant_id\" = ") {
            format!("'{}'::uuid", tenant.id().as_uuid())
        } else if out.ends_with("\"scan_status\" IN (") {
            "'infected'".to_owned()
        } else if out.ends_with("'infected', ") {
            "'scan_failed'".to_owned()
        } else {
            "0".to_owned()
        };
        out.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    out + rest
}
