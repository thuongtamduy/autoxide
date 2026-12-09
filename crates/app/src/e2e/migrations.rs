//! Migration thật của mọi module chạy được vòng up → down → up, trên database trống và trên database
//! có dữ liệu, trên cả hai database (đặc tả 31 B2). Trước đây chỉ có test cơ chế bằng bảng mẫu
//! (`crates/kernel/tests/integration/migration.rs`) và một vòng không so schema.

use autoxide_kernel::database::Database;
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_notifications::api::{Notification, Notifier, Recipient};
use autoxide_testkit::{TestDatabase, schema_snapshot};
use sea_orm::ConnectionTrait as _;
use serde_json::json;

use crate::e2e::serve::{admin_token, call};
use crate::runtime::{self, Migrations, Runtime};

/// Mọi module của binary cộng module mẫu `notes` (không đăng ký mặc định).
pub(super) fn modules() -> Modules {
    let mut all: Vec<Box<dyn Module>> = crate::modules::all();
    all.push(Box::new(autoxide_notes::module()));
    Modules::new(all).unwrap()
}

pub(super) async fn connect(url: &str) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let settings = crate::settings::read(&source).unwrap();
    Database::connect(&settings.config.database).await.unwrap()
}

/// Bảng còn lại sau khi gỡ hết: chỉ bảng lịch sử `<module>_migrations` (bộ chạy migration không xoá
/// bảng lịch sử của chính nó).
async fn tables_after_full_down(database: &Database) -> Vec<String> {
    let snapshot = schema_snapshot(database).await.unwrap();
    snapshot
        .table_names()
        .into_iter()
        .filter(|name| !name.ends_with("_migrations"))
        .map(str::to_owned)
        .collect()
}

async fn down_all(migrator: &Migrator, database: &Database, names: &[&'static str]) {
    for name in names.iter().rev() {
        migrator
            .down(database, name, u32::MAX)
            .await
            .unwrap_or_else(|error| panic!("down of module `{name}` failed: {error}"));
    }
}

#[tokio::test]
async fn moi_module_up_down_up_tren_database_trong() {
    TestDatabase::run(async |test| {
        let modules = modules();
        let names = modules.names();
        let migrator = modules.migrator().unwrap();
        let database = connect(test.url()).await;

        migrator.up(&database).await.unwrap();
        let first = schema_snapshot(&database).await.unwrap();
        down_all(&migrator, &database, &names).await;
        assert_eq!(tables_after_full_down(&database).await, Vec::<String>::new());
        migrator.up(&database).await.unwrap();
        let second = schema_snapshot(&database).await.unwrap();
        assert_eq!(first, second, "the schema after down → up differs from the first up");
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Chương trình thật có thêm module mẫu `notes`, khởi động như `autoxide migrate up` + `autoxide serve`.
async fn start_with_notes(url: &str, dir: &std::path::Path) -> Runtime {
    let files = dir.join("files").display().to_string();
    let mail = dir.join("mail").display().to_string();
    let source = ConfigSource::from_pairs([
        ("DATABASE_URL", url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
    ]);
    let mut all: Vec<Box<dyn Module>> = crate::modules::all();
    all.push(Box::new(autoxide_notes::module()));
    let settings = crate::settings::read_with(&source, all).unwrap();
    let migrator = settings.modules.migrator().unwrap();
    autoxide_testkit::prepare_from_template(&settings.config.database, &migrator).await;
    let database = Database::connect(&settings.config.database).await.unwrap();
    migrator.up(&database).await.unwrap();
    database.close().await.unwrap();
    runtime::start(settings, Migrations::RequireApplied).await.unwrap()
}

/// Số dòng của `table`.
async fn count(database: &Database, table: &str) -> i64 {
    let backend = database.read().get_database_backend();
    let sql = format!("SELECT COUNT(*) AS n FROM {table}");
    let statement = autoxide_kernel::database::statement(backend, sql.as_str(), []);
    let row = database.read().query_one_raw(statement).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// Ghi dữ liệu mẫu của nhiều module qua REST (chương trình thật, đăng nhập thật): ghi chú, webhook, role, cây tổ
/// chức, file, thông báo trong hộp thư (bảng `notifications_messages` mà migration mới nhất của `notifications` sửa),
/// và audit log của những thay đổi đó.
async fn sample_data(url: &str) {
    let dir = std::env::temp_dir().join(format!("autoxide-migrations-{}", uuid::Uuid::now_v7()));
    let runtime = start_with_notes(url, &dir).await;
    let token = admin_token(&runtime, "admin@example.com").await;
    let auth = format!("Bearer {token}");
    let json_headers = [("authorization", auth.as_str()), ("content-type", "application/json")];
    let root = DEFAULT_TENANT.as_uuid();
    let writes = [
        ("/api/v1/notes", json!({"title": "Hello", "body": "Kept through down and up."})),
        ("/api/v1/webhooks", json!({"url": "https://example.com/hook", "events": ["*"]})),
        ("/api/v1/auth/roles", json!({"name": "editor", "permissions": ["notes.read"]})),
        ("/api/v1/organizations/unit-types", json!({"code": "store", "name": "Store"})),
        (
            "/api/v1/organizations/units",
            json!({"parent_id": root, "unit_type": "store", "name": "North"}),
        ),
    ];
    for (path, body) in writes {
        let (status, _, answer) =
            call(&runtime, "POST", path, &json_headers, body.to_string().into_bytes()).await;
        assert!(status.is_success(), "POST {path}: {status} {answer}");
    }
    let png = crate::e2e::serve::png(40, 30);
    let file_headers = [("authorization", auth.as_str()), ("content-type", "image/png")];
    let (status, _, answer) =
        call(&runtime, "POST", "/api/v1/files?name=a.png", &file_headers, png).await;
    assert!(status.is_success(), "upload: {status} {answer}");
    let notifier = runtime.modules.api::<dyn Notifier>().unwrap();
    let notice = Notification::new(
        "notifications.platform_notice",
        Recipient::TenantAdmins,
        json!({"title": "Hello", "body": "Welcome."}),
        "welcome-1",
    );
    let outcome = notifier.notify(DEFAULT_TENANT, notice).await.unwrap();
    assert!(!outcome.message_ids.is_empty(), "{outcome:?}");
    while runtime.dispatcher.run_once().await.unwrap() > 0 {}
    for table in ["notes_note", "notifications_messages", "files_file", "audit_entry"] {
        assert!(count(&runtime.database, table).await > 0, "{table} has no rows");
    }
    runtime.database.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn moi_module_down_mot_buoc_roi_up_khi_co_du_lieu() {
    TestDatabase::run(async |test| {
        sample_data(test.url()).await;
        let modules = modules();
        let migrator = modules.migrator().unwrap();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        for name in modules.names().iter().rev() {
            migrator
                .down(&database, name, 1)
                .await
                .unwrap_or_else(|error| panic!("down 1 of `{name}` with data failed: {error}"));
            migrator
                .up(&database)
                .await
                .unwrap_or_else(|error| panic!("up of `{name}` after down 1 failed: {error}"));
        }
        // Migration mới nhất của `notifications` (`m0015_drop_zns`) gỡ rồi áp lại trên bảng có dòng: tin trong hộp thư
        // còn nguyên; ghi chú cũng vậy.
        assert!(count(&database, "notifications_messages").await > 0);
        assert!(count(&database, "notes_note").await > 0);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn down_het_roi_up_khi_co_du_lieu() {
    TestDatabase::run(async |test| {
        sample_data(test.url()).await;
        let modules = modules();
        let names = modules.names();
        let migrator = modules.migrator().unwrap();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        down_all(&migrator, &database, &names).await;
        assert_eq!(tables_after_full_down(&database).await, Vec::<String>::new());
        migrator.up(&database).await.unwrap();
        assert!(migrator.pending(&database).await.unwrap().is_empty());
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Một dòng `notifications_messages` đúng hình dạng trước `m0014_drop_marketing` (còn `purpose`, `not_before`,
/// `unsubscribe_token_hash`). Chỉ dùng chữ trong câu SQL (không tham số) nên chạy như nhau trên SQLite và Postgres.
fn old_message(key: &str, category: &str, status: &str) -> String {
    format!(
        "INSERT INTO notifications_messages (id, tenant_id, kind, category, reason, channel, user_id, address, \
         purpose, locale, params, link, status, skip_reason, not_before, attempts, provider_reference, error_code, \
         unsubscribe_token_hash, dedupe_key, created_at, sent_at) VALUES ('{id}', '{tenant}', 'e2e.kind', \
         '{category}', 'activity', 'email', NULL, 'a@example.com', '', 'en', '{{}}', NULL, '{status}', '', NULL, 0, \
         NULL, NULL, NULL, '{key}', '2026-01-01T00:00:00Z', NULL)",
        id = uuid::Uuid::now_v7(),
        tenant = DEFAULT_TENANT.as_uuid(),
    )
}

/// (trạng thái, lý do) của tin mang khoá chống trùng `key`.
async fn message_state(database: &Database, key: &str) -> (String, String) {
    let backend = database.read().get_database_backend();
    let sql = format!(
        "SELECT status, skip_reason FROM notifications_messages WHERE dedupe_key = '{key}'"
    );
    let statement = autoxide_kernel::database::statement(backend, sql.as_str(), []);
    let row = database.read().query_one_raw(statement).await.unwrap().unwrap();
    (row.try_get("", "status").unwrap(), row.try_get("", "skip_reason").unwrap())
}

/// Bước dữ liệu của `m0014_drop_marketing`: tin quảng cáo còn chờ (`queued`, `deferred`) thành `canceled` với lý do
/// `category_removed`; tin quảng cáo đã gửi và tin giao dịch / bảo mật còn chờ giữ nguyên.
#[tokio::test]
async fn bo_nhom_quang_cao_huy_tin_quang_cao_dang_cho() {
    TestDatabase::run(async |test| {
        let modules = modules();
        let migrator = modules.migrator().unwrap();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        // Lùi qua `m0015_drop_zns` rồi `m0014_drop_marketing`: bảng tin về đúng hình dạng cũ.
        migrator.down(&database, "notifications", 2).await.unwrap();
        let backend = database.write().get_database_backend();
        for (key, category, status) in [
            ("ad-queued", "marketing", "queued"),
            ("ad-deferred", "marketing", "deferred"),
            ("ad-sent", "marketing", "sent"),
            ("order-queued", "transactional", "queued"),
            ("sign-in-queued", "security", "queued"),
        ] {
            let sql = old_message(key, category, status);
            let statement = autoxide_kernel::database::statement(backend, sql.as_str(), []);
            database.write().execute_raw(statement).await.unwrap();
        }
        migrator.up(&database).await.unwrap();
        let canceled = ("canceled".to_owned(), "category_removed".to_owned());
        assert_eq!(message_state(&database, "ad-queued").await, canceled);
        assert_eq!(message_state(&database, "ad-deferred").await, canceled);
        assert_eq!(message_state(&database, "ad-sent").await, ("sent".to_owned(), String::new()));
        for key in ["order-queued", "sign-in-queued"] {
            assert_eq!(message_state(&database, key).await, ("queued".to_owned(), String::new()));
        }
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Một dòng `notifications_messages` đúng hình dạng sau `m0014_drop_marketing`, trên kênh `channel`.
fn message_on(key: &str, channel: &str, status: &str) -> String {
    format!(
        "INSERT INTO notifications_messages (id, tenant_id, kind, category, reason, channel, user_id, address, \
         locale, params, link, status, skip_reason, attempts, provider_reference, error_code, dedupe_key, \
         created_at, sent_at) VALUES ('{id}', '{tenant}', 'e2e.kind', 'transactional', 'activity', '{channel}', \
         NULL, '+84912345678', 'en', '{{}}', NULL, '{status}', '', 0, NULL, NULL, '{key}', \
         '2026-01-01T00:00:00Z', NULL)",
        id = uuid::Uuid::now_v7(),
        tenant = DEFAULT_TENANT.as_uuid(),
    )
}

/// Số dòng của `table` có `channel = 'zns'`.
async fn zns_rows(database: &Database, table: &str) -> i64 {
    let backend = database.read().get_database_backend();
    let sql = format!("SELECT COUNT(*) AS n FROM {table} WHERE channel = 'zns'");
    let statement = autoxide_kernel::database::statement(backend, sql.as_str(), []);
    let row = database.read().query_one_raw(statement).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// Bước dữ liệu của `m0015_drop_zns`: tin ZNS còn chờ thành `canceled` với lý do `channel_removed`, tin ZNS đã gửi
/// và tin SMS còn chờ giữ nguyên; tuỳ chọn và bản nháp mẫu của kênh ZNS bị xoá, của kênh khác giữ nguyên.
#[tokio::test]
async fn bo_kenh_zns_huy_tin_zns_dang_cho() {
    TestDatabase::run(async |test| {
        let modules = modules();
        let migrator = modules.migrator().unwrap();
        let database = connect(test.url()).await;
        migrator.up(&database).await.unwrap();
        migrator.down(&database, "notifications", 1).await.unwrap();
        let backend = database.write().get_database_backend();
        let tenant = DEFAULT_TENANT.as_uuid();
        let mut statements: Vec<String> = [
            ("zns-queued", "zns", "queued"),
            ("zns-deferred", "zns", "deferred"),
            ("zns-sent", "zns", "sent"),
            ("sms-queued", "sms", "queued"),
        ]
        .iter()
        .map(|(key, channel, status)| message_on(key, channel, status))
        .collect();
        for channel in ["zns", "sms"] {
            statements.push(format!(
                "INSERT INTO notifications_preferences (tenant_id, user_id, target, channel, enabled, \
                 updated_at) VALUES ('{tenant}', '{user}', 'category:transactional', '{channel}', TRUE, \
                 '2026-01-01T00:00:00Z')",
                user = uuid::Uuid::now_v7(),
            ));
            statements.push(format!(
                "INSERT INTO notifications_template_drafts (tenant_id, kind, channel, locale, subject, \
                 body_text, body_html, short, zns_template_id, updated_by, updated_at) VALUES ('{tenant}', \
                 'e2e.kind', '{channel}', 'en', '', '', NULL, 'Hi', '123', NULL, '2026-01-01T00:00:00Z')"
            ));
        }
        for sql in statements {
            let statement = autoxide_kernel::database::statement(backend, sql.as_str(), []);
            database.write().execute_raw(statement).await.unwrap();
        }
        migrator.up(&database).await.unwrap();
        let canceled = ("canceled".to_owned(), "channel_removed".to_owned());
        assert_eq!(message_state(&database, "zns-queued").await, canceled);
        assert_eq!(message_state(&database, "zns-deferred").await, canceled);
        assert_eq!(message_state(&database, "zns-sent").await, ("sent".to_owned(), String::new()));
        assert_eq!(message_state(&database, "sms-queued").await, ("queued".to_owned(), String::new()));
        assert_eq!(zns_rows(&database, "notifications_preferences").await, 0);
        assert_eq!(zns_rows(&database, "notifications_template_drafts").await, 0);
        assert_eq!(count(&database, "notifications_preferences").await, 1);
        assert_eq!(count(&database, "notifications_template_drafts").await, 1);
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}
