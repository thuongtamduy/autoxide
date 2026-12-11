//! Khoá gốc tự sinh trong database sau khi đặt `AUTOXIDE_SECRET_KEY`: dữ liệu cũ vẫn đọc được, khoá cũ chỉ bị gỡ
//! khỏi database (và khỏi vòng khoá) khi không còn giá trị nào cần nó, còn thì từ chối và nêu chỗ; khoá dẫn xuất
//! giữ khoá cũ để kiểm giá trị đã ký trước khi xoay. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::{DataKeys, KeyKind};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;

const KEY: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
const OLD_KEY: &str = "Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";

/// Một "máy chủ" mới (không cache) trên database đã migrate, với cấu hình `pairs`.
struct Server {
    database: Database,
    key: SecretKey,
    data_keys: DataKeys,
    registry: DatabaseRegistry,
}

async fn start(test: &TestDatabase, pairs: &[(&str, &str)]) -> Server {
    let mut all = vec![("DATABASE_URL", test.url())];
    all.extend_from_slice(pairs);
    let source = ConfigSource::from_pairs(all);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let mut modules = Modules::new(Vec::new()).unwrap();
    let configured = modules.configure(&mut reader);
    let (config, _) = reader.finish(config.and_then(|config| configured.map(|_| config))).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    Server {
        database,
        key: (*modules.api::<SecretKey>().unwrap()).clone(),
        data_keys: (*modules.api::<DataKeys>().unwrap()).clone(),
        registry: modules.tenancy().unwrap(),
    }
}

/// Thư mục tạm cho kho khoá, xoá khi hết test.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        Scratch(std::env::temp_dir().join(format!("autoxide-retire-{}", uuid::Uuid::now_v7())))
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn execute(database: &Database, sql: &str) {
    let connection = database.write();
    let backend = connection.get_database_backend();
    connection.execute_raw(autoxide_kernel::database::statement(backend, sql, [])).await.unwrap();
}

async fn count(database: &Database, sql: &str) -> i64 {
    let connection = database.write();
    let backend = connection.get_database_backend();
    connection
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index::<i64>(0)
        .unwrap()
}

/// Bảng giả của một module giữ secret niêm phong (cả trong văn bản JSON).
async fn vault(database: &Database) {
    execute(database, "CREATE TABLE vault_items (id VARCHAR(36) PRIMARY KEY, secret TEXT)").await;
}

async fn put(database: &Database, id: &str, value: &str) {
    execute(database, "DELETE FROM vault_items").await;
    execute(database, &format!("INSERT INTO vault_items (id, secret) VALUES ('{id}', '{value}')"))
        .await;
}

async fn stored_rows(database: &Database, name: &str) -> i64 {
    count(database, &format!("SELECT COUNT(*) FROM kernel_secrets WHERE name = '{name}'")).await
}

/// (1) Khởi đầu không khoá env → khoá sinh và lưu database; đặt khoá env, mã hoá lại → dữ liệu cũ vẫn đọc được,
/// khoá database bị gỡ khỏi database và khỏi vòng khoá; khởi động lại không có khoá env thì báo lỗi, không sinh khoá
/// mới.
#[tokio::test]
async fn go_khoa_luu_sau_khi_dat_khoa_env_va_ma_hoa_lai() {
    TestDatabase::run(async |test| {
        let first = start(test, &[]).await;
        vault(&first.database).await;
        let sealer = first.key.sealer().await.unwrap();
        let sealed = sealer.seal(DEFAULT_TENANT, "vault.secret", "row-1", b"before").unwrap();
        put(&first.database, "row-1", &sealed).await;
        let chain = first
            .data_keys
            .active(&first.database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)
            .await
            .unwrap();
        assert_eq!(stored_rows(&first.database, "signing_key").await, 1);

        // Đặt AUTOXIDE_SECRET_KEY: dữ liệu cũ vẫn đọc được nhờ khoá lưu trong vòng khoá.
        let server = start(test, &[("AUTOXIDE_SECRET_KEY", KEY)]).await;
        assert!(server.key.has_stored_key().await.unwrap());
        let rotated = server.key.sealer().await.unwrap();
        let opened = rotated.open(DEFAULT_TENANT, "vault.secret", "row-1", &sealed).unwrap();
        assert_eq!(opened.as_slice(), b"before");
        let reopened = server
            .data_keys
            .active(&server.database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)
            .await
            .unwrap();
        assert_eq!(reopened.bytes(), chain.bytes());

        // Mã hoá lại (việc của task `reseal_secrets` của module và `keys rotate-kek`), rồi gỡ.
        let resealed = rotated.seal(DEFAULT_TENANT, "vault.secret", "row-1", &opened).unwrap();
        put(&server.database, "row-1", &resealed).await;
        assert_eq!(server.data_keys.rewrap(&server.database).await.unwrap(), 1);
        assert!(server.key.retire_stored_key(&server.registry, None).await.unwrap());
        assert_eq!(stored_rows(&server.database, "signing_key").await, 0);
        assert!(!server.key.has_stored_key().await.unwrap());
        // Gọi lại: không còn gì để gỡ.
        assert!(!server.key.retire_stored_key(&server.registry, None).await.unwrap());

        // Máy chủ khởi động lại: vòng khoá chỉ còn khoá env, dữ liệu đã mã hoá lại vẫn đọc được.
        let after = start(test, &[("AUTOXIDE_SECRET_KEY", KEY)]).await;
        assert_eq!(after.key.verification_keys("test/a").await.unwrap().len(), 1);
        let only_new = after.key.sealer().await.unwrap();
        assert!(only_new.open(DEFAULT_TENANT, "vault.secret", "row-1", &sealed).is_err());
        assert_eq!(
            only_new.open(DEFAULT_TENANT, "vault.secret", "row-1", &resealed).unwrap().as_slice(),
            b"before"
        );
        let chain_after = after
            .data_keys
            .active(&after.database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)
            .await
            .unwrap();
        assert_eq!(chain_after.bytes(), chain.bytes());

        // Bỏ AUTOXIDE_SECRET_KEY sau khi đã gỡ: lỗi rõ, không lặng lẽ sinh khoá mới (khoá mới không mở được gì).
        let unset = SecretKey::new(after.database.clone(), None);
        let error = unset.derive("test/a").await.unwrap_err();
        assert_eq!(error.code(), "kernel.secret_key_required");
        assert_eq!(stored_rows(&after.database, "signing_key").await, 0);
        // Chưa đặt khoá env thì không gỡ được khoá đang là khoá hiện tại.
        let error = unset.retire_stored_key(&after.registry, None).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_current");
    })
    .await
    .unwrap();
}

/// (2) Gỡ khoá lưu khi còn giá trị cần nó → từ chối, nêu chỗ và số lượng; khoá vẫn nằm nguyên trong database. Mỗi
/// loại giá trị (niêm phong trong cột, niêm phong lồng trong JSON, khoá dữ liệu, file của kho khoá) đều chặn.
#[tokio::test]
async fn tu_choi_go_khi_con_du_lieu_can_khoa_cu() {
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        let first = start(test, &[("AUTOXIDE_KEY_STORE", store.path())]).await;
        vault(&first.database).await;
        let sealer = first.key.sealer().await.unwrap();
        let sealed = sealer.seal(DEFAULT_TENANT, "vault.secret", "row-1", b"before").unwrap();
        first.data_keys.init_tenant(&first.database, DEFAULT_TENANT).await.unwrap();

        let configured = [("AUTOXIDE_SECRET_KEY", KEY), ("AUTOXIDE_KEY_STORE", store.path())];
        let server = start(test, &configured).await;
        let rotated = server.key.sealer().await.unwrap();
        let retire = || server.key.retire_stored_key(&server.registry, Some(store.0.as_path()));

        // File khoá của khách trong kho khoá còn bọc bằng khoá cũ.
        let error = retire().await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_in_use");
        assert!(error.message().contains("key store files (1)"), "{}", error.message());
        let provider = server.data_keys.provider().await.unwrap();
        assert_eq!(provider.rewrap_tenant_keys().await.unwrap(), 1);

        // Giá trị niêm phong nằm trong văn bản JSON.
        put(&server.database, "row-1", &format!("{{\"token\":\"{sealed}\"}}")).await;
        let error = retire().await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_in_use");
        assert!(error.message().contains("main: vault_items.secret (1)"), "{}", error.message());
        assert!(error.message().contains("autoxide secrets reseal"), "{}", error.message());
        let resealed = rotated.seal(DEFAULT_TENANT, "vault.secret", "row-1", b"before").unwrap();
        put(&server.database, "row-1", &resealed).await;

        // Khoá dữ liệu bọc bằng khoá của bản cài dẫn xuất từ khoá cũ.
        let old = SecretKey::new(server.database.clone(), None);
        assert!(old.has_stored_key().await.unwrap());
        let other = TenantId::from_uuid(uuid::Uuid::now_v7());
        first
            .data_keys
            .active(&first.database, other, "audit.chain", KeyKind::Chain)
            .await
            .unwrap();
        let error = retire().await.unwrap_err();
        assert!(
            error.message().contains("main: kernel_data_keys.sealed_key (1)"),
            "{}",
            error.message()
        );
        assert_eq!(stored_rows(&server.database, "signing_key").await, 1);
        assert_eq!(stored_rows(&server.database, "signing_key_retired").await, 0);

        assert_eq!(server.data_keys.rewrap(&server.database).await.unwrap(), 1);
        assert!(retire().await.unwrap());
        assert_eq!(stored_rows(&server.database, "signing_key").await, 0);
    })
    .await
    .unwrap();
}

/// (3) Khoá dẫn xuất khi xoay: giá trị ký bằng khoá cũ (khoá env trước, khoá tự sinh trong database) vẫn kiểm được
/// tới khi khoá cũ bị bỏ; khoá đầu tiên luôn là khoá hiện tại, theo cả khách.
#[tokio::test]
async fn khoa_dan_xuat_giu_khoa_cu_khi_xoay() {
    TestDatabase::run(async |test| {
        let first = start(test, &[]).await;
        let generated = first.key.derive("test/a").await.unwrap();
        let tenant = TenantId::from_uuid(uuid::Uuid::now_v7());
        let generated_tenant = first.key.derive_for(tenant, "test/a").await.unwrap();

        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        let signed_before = old.key.derive("test/a").await.unwrap();

        let rotated =
            start(test, &[("AUTOXIDE_SECRET_KEY", KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)])
                .await;
        let keys = rotated.key.verification_keys("test/a").await.unwrap();
        assert_eq!(keys[0], rotated.key.derive("test/a").await.unwrap());
        assert_eq!(keys[1..], [signed_before, generated]);
        let for_tenant = rotated.key.verification_keys_for(tenant, "test/a").await.unwrap();
        assert_eq!(for_tenant[0], rotated.key.derive_for(tenant, "test/a").await.unwrap());
        assert!(for_tenant.contains(&generated_tenant));
        assert_ne!(for_tenant[0], keys[0], "khách khác, khoá khác");
        let default = rotated.key.verification_keys_for(DEFAULT_TENANT, "test/a").await.unwrap();
        assert_eq!(default, keys);

        // Khoá tự sinh bị gỡ, khoá cũ bỏ khỏi cấu hình: chỉ còn khoá hiện tại.
        assert!(rotated.key.retire_stored_key(&rotated.registry, None).await.unwrap());
        let only = start(test, &[("AUTOXIDE_SECRET_KEY", KEY)]).await;
        assert_eq!(only.key.verification_keys("test/a").await.unwrap(), keys[..1]);
    })
    .await
    .unwrap();
}

/// URL webhook đã dán ở trang nhà cung cấp (định danh ký bằng khoá gốc cũ) vẫn mở đúng khách trong lúc xoay khoá
/// (khoá cũ trong `AUTOXIDE_SECRET_KEY_PREVIOUS`); bỏ khoá cũ thì không còn.
#[tokio::test]
async fn url_webhook_cu_dung_duoc_khi_xoay_khoa() {
    use autoxide_kernel::unstable::provider::{ProviderAccounts, WebhookEndpoint, hmac_sha256};
    use autoxide_kernel::unstable::tenancy::link_token;
    use base64::Engine as _;

    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", KEY)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)
            .build()
            .await
            .unwrap();
        let accounts = app.api::<ProviderAccounts>().unwrap();
        const HOOK: &str = "/api/v1/demo/hooks/partner";
        accounts.register_webhook(WebhookEndpoint::new("demo.connection.partner", HOOK, "Paste."));
        let tenant = app.default_tenant();
        let current = accounts.webhook_token(&tenant, HOOK).await.unwrap();

        // Định danh cũ: cùng cách tính, dưới khoá dẫn xuất từ khoá gốc cũ.
        let old = SecretKey::new(app.database().clone(), Some(OLD_KEY.into()));
        let key = old.derive_for(tenant.id(), "kernel.provider_webhook").await.unwrap();
        let mut raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(hmac_sha256(&key, HOOK.as_bytes()));
        raw.truncate(32);
        let before = link_token(&tenant, &raw);
        assert_ne!(before, current);
        assert_eq!(current.len(), before.len());
        assert_eq!(accounts.resolve_webhook(HOOK, &before).await.unwrap().id(), tenant.id());
        assert_eq!(accounts.resolve_webhook(HOOK, &current).await.unwrap().id(), tenant.id());
        let other = accounts.resolve_webhook("/api/v1/demo/hooks/other", &before).await;
        assert_eq!(other.unwrap_err().code(), "provider.webhook_unknown");
    })
    .await
    .unwrap();
}

/// Kho khoá không có trong môi trường của lệnh, hay thư mục trống (chưa gắn ổ): khoá của khách đã ghi nhận mà không
/// thấy file thì từ chối — không coi là "không còn gì bọc bằng khoá cũ".
#[tokio::test]
async fn kho_khoa_thieu_hay_chua_gan_thi_tu_choi() {
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        let empty = Scratch::new();
        std::fs::create_dir_all(&empty.0).unwrap();
        let first = start(test, &[("AUTOXIDE_KEY_STORE", store.path())]).await;
        first.data_keys.init_tenant(&first.database, DEFAULT_TENANT).await.unwrap();

        let server =
            start(test, &[("AUTOXIDE_SECRET_KEY", KEY), ("AUTOXIDE_KEY_STORE", store.path())])
                .await;
        // Bọc lại đúng kho: file không còn dấu khoá cũ.
        let provider = server.data_keys.provider().await.unwrap();
        assert_eq!(provider.rewrap_tenant_keys().await.unwrap(), 1);

        let error = server.key.retire_stored_key(&server.registry, None).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_in_use");
        assert!(error.message().contains("AUTOXIDE_KEY_STORE is not set"), "{}", error.message());
        let error =
            server.key.retire_stored_key(&server.registry, Some(&empty.0)).await.unwrap_err();
        assert!(
            error.message().contains("missing from AUTOXIDE_KEY_STORE (1)"),
            "{}",
            error.message()
        );
        assert_eq!(stored_rows(&server.database, "signing_key").await, 1);

        assert!(server.key.retire_stored_key(&server.registry, Some(&store.0)).await.unwrap());
    })
    .await
    .unwrap();
}

/// Người vận hành chép đúng khoá tự sinh sang `AUTOXIDE_SECRET_KEY`: không giá trị nào cần riêng bản trong database,
/// gỡ được ngay, dữ liệu cũ vẫn đọc được bằng khoá env.
#[tokio::test]
async fn khoa_env_trung_khoa_luu_thi_go_ngay() {
    TestDatabase::run(async |test| {
        let first = start(test, &[]).await;
        vault(&first.database).await;
        let sealed =
            first.key.sealer().await.unwrap().seal(DEFAULT_TENANT, "v", "r", b"x").unwrap();
        put(&first.database, "r", &sealed).await;
        let connection = first.database.write();
        let backend = connection.get_database_backend();
        let value: String = connection
            .query_one_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT value FROM kernel_secrets WHERE name = 'signing_key'",
                [],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index(0)
            .unwrap();

        let server = start(test, &[("AUTOXIDE_SECRET_KEY", value.as_str())]).await;
        assert!(server.key.retire_stored_key(&server.registry, None).await.unwrap());
        let sealer = start(test, &[("AUTOXIDE_SECRET_KEY", value.as_str())]).await.key;
        let opened =
            sealer.sealer().await.unwrap().open(DEFAULT_TENANT, "v", "r", &sealed).unwrap();
        assert_eq!(opened.as_slice(), b"x");
    })
    .await
    .unwrap();
}

/// Giá trị cần khoá cũ nằm ở database của một placement riêng cũng chặn việc gỡ; đang có lượt chuyển khách thì từ
/// chối (dòng đi giữa các database trong lúc quét).
#[tokio::test]
async fn quet_ca_placement_va_tu_choi_khi_dang_chuyen_khach() {
    use autoxide_kernel::time::Timestamp;
    use sea_orm::sea_query::{Alias, Query};

    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", KEY)
            .placement("eu")
            .build()
            .await
            .unwrap();
        let key = app.api::<SecretKey>().unwrap();
        let registry = app.registry();
        // Khoá tự sinh từ một lần chạy trước khi đặt biến môi trường.
        let generated = SecretKey::new(app.database().clone(), None);
        let sealed =
            generated.sealer().await.unwrap().seal(DEFAULT_TENANT, "v", "r", b"x").unwrap();

        let connection = app.database().write();
        let backend = connection.get_database_backend();
        let id: uuid::Uuid = connection
            .query_one_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT id FROM kernel_placements WHERE name = 'eu'",
                [],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index(0)
            .unwrap();
        let eu = registry
            .placement_database(autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(id))
            .await
            .unwrap();
        vault(&eu).await;
        put(&eu, "r", &sealed).await;
        let error = key.retire_stored_key(registry, None).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_in_use");
        assert!(error.message().contains("eu: vault_items.secret (1)"), "{}", error.message());
        execute(&eu, "DELETE FROM vault_items").await;

        let now = Timestamp::now();
        let insert = Query::insert()
            .into_table(Alias::new("kernel_tenant_moves"))
            .columns(
                [
                    "id",
                    "tenant_id",
                    "from_placement_id",
                    "to_placement_id",
                    "keep_source",
                    "state",
                    "tables",
                    "moving_since",
                    "created_at",
                    "updated_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                uuid::Uuid::now_v7().into(),
                uuid::Uuid::now_v7().into(),
                uuid::Uuid::now_v7().into(),
                id.into(),
                false.into(),
                "copying".into(),
                "[]".into(),
                now.into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        connection.execute(&insert).await.unwrap();
        let error = key.retire_stored_key(registry, None).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_busy");
        execute(app.database(), "DELETE FROM kernel_tenant_moves").await;

        // Tách / gộp mới chỉ là yêu cầu (chưa lập kế hoạch): không dòng nào đang đi, không chặn.
        let requested = Query::insert()
            .into_table(Alias::new("kernel_relocations"))
            .columns(
                [
                    "id",
                    "kind",
                    "state",
                    "source_tenant_id",
                    "options",
                    "tables",
                    "created_at",
                    "updated_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                uuid::Uuid::now_v7().into(),
                "split".into(),
                "requested".into(),
                uuid::Uuid::now_v7().into(),
                "{}".into(),
                "[]".into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        connection.execute(&requested).await.unwrap();
        // Đã lập kế hoạch (dòng sắp đi giữa các database): chặn.
        execute(app.database(), "UPDATE kernel_relocations SET state = 'planned'").await;
        let error = key.retire_stored_key(registry, None).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_busy");
        execute(app.database(), "UPDATE kernel_relocations SET state = 'requested'").await;
        assert!(key.retire_stored_key(registry, None).await.unwrap());
    })
    .await
    .unwrap();
}
