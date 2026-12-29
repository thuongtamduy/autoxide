//! Cây khoá cho dữ liệu lưu trữ: khoá dữ liệu tạo một lần dù nhiều máy chủ cùng tạo, xoay giữ
//! khoá cũ để mở dữ liệu cũ, khoá của khách nằm ngoài database và không bao giờ bị sinh lại, huỷ khoá của khách
//! làm khoá dữ liệu bọc bằng nó không mở được, xoay khoá của bản cài bọc lại mà không đổi khoá. Chạy trên cả
//! SQLite và Postgres.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::{DataKeys, KeyKind, TenantKeyState};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;

const SECRET: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
const NEW_SECRET: &str = "Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";

/// Thư mục tạm cho kho khoá, xoá khi hết test.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        Scratch(std::env::temp_dir().join(format!("autoxide-keys-{}", uuid::Uuid::now_v7())))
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

/// Database đã migrate (lần đầu) và `DataKeys` của một "máy chủ" mới (không có cache) với cấu hình `pairs`.
async fn start(test: &TestDatabase, pairs: &[(&str, &str)]) -> (Database, DataKeys) {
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
    let keys = modules.api::<DataKeys>().unwrap();
    (database, (*keys).clone())
}

async fn count(database: &Database, sql: &str) -> i64 {
    let backend = database.read().get_database_backend();
    database
        .read()
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index::<i64>(0)
        .unwrap()
}

#[tokio::test]
async fn khoa_dang_hoat_dong_tao_mot_lan_xoay_giu_khoa_cu() {
    TestDatabase::run(async |test| {
        let (database, keys) = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await;
        // Tám "máy chủ" cùng tạo khoá chuỗi audit của một khách.
        let mut servers = Vec::new();
        for _ in 0..8 {
            servers.push(start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await.1);
        }
        let created = futures_util::future::join_all(
            servers
                .iter()
                .map(|keys| keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)),
        )
        .await;
        let first = created[0].as_ref().unwrap().clone();
        for key in &created {
            let key = key.as_ref().unwrap();
            assert_eq!(key.id(), first.id());
            assert_eq!(key.bytes(), first.bytes());
        }
        assert_eq!(count(&database, "SELECT COUNT(*) FROM kernel_data_keys").await, 1);
        assert!(
            !format!("{first:?}").contains(&format!("{:?}", first.bytes())),
            "Debug không in khoá"
        );
        // Khách khác, purpose khác, loại khác: khoá khác.
        let other = TenantId::from_uuid(uuid::Uuid::now_v7());
        let theirs = keys.active(&database, other, "audit.chain", KeyKind::Chain).await.unwrap();
        assert_ne!(theirs.bytes(), first.bytes());
        let sign =
            keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Sign).await.unwrap();
        assert_ne!(sign.id(), first.id());

        let rotated = keys
            .rotate(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain, Some(7))
            .await
            .unwrap();
        assert_ne!(rotated.id(), first.id());
        assert_eq!(
            keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)
                .await
                .unwrap()
                .id(),
            rotated.id()
        );
        let all = keys.all(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        assert_eq!(
            all.iter()
                .map(|key| (key.id(), key.is_retired(), key.retired_sequence()))
                .collect::<Vec<_>>(),
            vec![(first.id(), true, Some(7)), (rotated.id(), false, None)]
        );
        // Máy chủ khác (không cache) mở được cả khoá cũ.
        let fresh = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await.1;
        let reopened =
            fresh.all(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        assert_eq!(reopened[0].bytes(), first.bytes());
        assert!(keys.active(&database, DEFAULT_TENANT, "Audit", KeyKind::Chain).await.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_chep_sang_khach_khac_khong_mo_duoc() {
    TestDatabase::run(async |test| {
        let (database, keys) = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await;
        keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        let other = uuid::Uuid::now_v7();
        // Kẻ ghi được database chép dòng khoá của khách mặc định sang khách khác.
        let backend = database.write().get_database_backend();
        database
            .write()
            .execute_raw(autoxide_kernel::database::statement(
                backend,
                "UPDATE kernel_data_keys SET tenant_id = $1",
                [other.into()],
            ))
            .await
            .unwrap();
        let fresh = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await.1;
        let error = fresh
            .all(&database, TenantId::from_uuid(other), "audit.chain", KeyKind::Chain)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot be opened"), "{error}");
    })
    .await
    .unwrap();
}

// Kẻ ghi được database tự cho khoá nghỉ (đặt `retired_at`, `retired_sequence` để trống) hay bỏ nghỉ một khoá đã nghỉ:
// AAD gắn trạng thái nghỉ nên dòng không mở được nữa — không có đường dự phòng thử AAD khác.
#[tokio::test]
async fn sua_tay_trang_thai_nghi_thi_khoa_khong_mo() {
    TestDatabase::run(async |test| {
        let (database, keys) = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await;
        let backend = database.write().get_database_backend();
        let write = async |sql: &str| {
            database
                .write()
                .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
                .await
                .unwrap();
        };
        keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        write("UPDATE kernel_data_keys SET retired_at = created_at").await;
        let fresh = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await.1;
        let error =
            fresh.all(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap_err();
        assert!(error.to_string().contains("cannot be opened"), "{error}");

        // Khoá nghỉ đúng cách (AAD có việc nghỉ) bị bỏ nghỉ bằng tay: cũng không mở.
        keys.active(&database, DEFAULT_TENANT, "audit.sign", KeyKind::Sign).await.unwrap();
        keys.rotate(&database, DEFAULT_TENANT, "audit.sign", KeyKind::Sign, None).await.unwrap();
        // Bỏ khoá mới để khoá cũ thành khoá "đang hoạt động" duy nhất.
        write("DELETE FROM kernel_data_keys WHERE purpose = 'audit.sign' AND retired_at IS NULL")
            .await;
        write(
            "UPDATE kernel_data_keys SET retired_at = NULL, retired_sequence = NULL \
             WHERE purpose = 'audit.sign' AND retired_at IS NOT NULL",
        )
        .await;
        let fresh = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await.1;
        let error =
            fresh.all(&database, DEFAULT_TENANT, "audit.sign", KeyKind::Sign).await.unwrap_err();
        assert!(error.to_string().contains("cannot be opened"), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khoa_cua_khach_ngoai_database_khong_bao_gio_sinh_lai() {
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        let pairs = [("AUTOXIDE_SECRET_KEY", SECRET), ("AUTOXIDE_KEY_STORE", store.path())];
        let (database, keys) = start(test, &pairs).await;
        // Chưa `keys init`: khoá dữ liệu bọc bằng khoá khách bị từ chối, không tạo lười.
        let error =
            keys.active(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap_err();
        assert_eq!(error.code(), "kernel.tenant_key_not_initialized");
        assert_eq!(
            keys.tenant_key_state(&database, DEFAULT_TENANT).await.unwrap(),
            TenantKeyState::None
        );
        let check = keys.init_tenant(&database, DEFAULT_TENANT).await.unwrap();
        assert!(
            keys.init_tenant(&database, DEFAULT_TENANT).await.unwrap().matches(&check),
            "chạy lại"
        );
        assert_eq!(
            keys.tenant_key_state(&database, DEFAULT_TENANT).await.unwrap(),
            TenantKeyState::Ready
        );
        let data =
            keys.active(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap();
        // Database không chứa khoá của khách, chỉ dấu vân tay.
        assert_eq!(count(&database, "SELECT COUNT(*) FROM kernel_tenant_keys").await, 1);

        // Mất kho khoá: lỗi cứng, không sinh khoá mới.
        let moved = store.0.with_extension("lost");
        std::fs::rename(&store.0, &moved).unwrap();
        let lost = start(test, &pairs).await.1;
        assert_eq!(
            lost.tenant_key_state(&database, DEFAULT_TENANT).await.unwrap(),
            TenantKeyState::Missing
        );
        let error = lost.init_tenant(&database, DEFAULT_TENANT).await.unwrap_err();
        assert_eq!(error.code(), "db.tenant_key_missing");
        let error =
            lost.all(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap_err();
        assert_eq!(error.code(), "db.tenant_key_missing");
        assert!(!store.0.join(format!("tenant-{}.key", DEFAULT_TENANT.as_uuid())).exists());
        // Khôi phục kho khoá từ bản sao: đọc lại được.
        std::fs::rename(&moved, &store.0).unwrap();
        let restored = start(test, &pairs).await.1;
        let reopened =
            restored.all(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap();
        assert_eq!(reopened[0].bytes(), data.bytes());

        // Huỷ khoá của khách (xoá khách): khoá dữ liệu không mở được nữa, khoá chuỗi audit vẫn mở được.
        let chain = restored
            .active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain)
            .await
            .unwrap();
        restored.destroy_tenant(DEFAULT_TENANT, || async { Ok(()) }).await.unwrap();
        assert_eq!(
            restored.tenant_key_state(&database, DEFAULT_TENANT).await.unwrap(),
            TenantKeyState::Missing
        );
        let after = start(test, &pairs).await.1;
        let error =
            after.all(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap_err();
        assert_eq!(error.code(), "db.tenant_key_missing");
        let kept =
            after.all(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        assert_eq!(kept[0].bytes(), chain.bytes());
        assert_eq!(
            after.init_tenant(&database, DEFAULT_TENANT).await.unwrap_err().code(),
            "db.tenant_key_missing"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoay_khoa_cua_ban_cai_boc_lai_khong_doi_khoa() {
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        let old = [("AUTOXIDE_SECRET_KEY", SECRET), ("AUTOXIDE_KEY_STORE", store.path())];
        let (database, keys) = start(test, &old).await;
        keys.init_tenant(&database, DEFAULT_TENANT).await.unwrap();
        let data =
            keys.active(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap();
        let chain =
            keys.active(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();

        let rotating = [
            ("AUTOXIDE_SECRET_KEY", NEW_SECRET),
            ("AUTOXIDE_SECRET_KEY_PREVIOUS", SECRET),
            ("AUTOXIDE_KEY_STORE", store.path()),
        ];
        let rotated = start(test, &rotating).await.1;
        let provider = rotated.provider().await.unwrap();
        assert_eq!(provider.rewrap_tenant_keys().await.unwrap(), 1);
        // Chỉ khoá bọc bằng khoá của bản cài (chuỗi audit) phải bọc lại; khoá dữ liệu bọc bằng khoá khách.
        assert_eq!(rotated.rewrap(&database).await.unwrap(), 1);
        assert_eq!(rotated.rewrap(&database).await.unwrap(), 0, "chạy lại vô hại");

        let new_only = [("AUTOXIDE_SECRET_KEY", NEW_SECRET), ("AUTOXIDE_KEY_STORE", store.path())];
        let after = start(test, &new_only).await.1;
        let data_again =
            after.all(&database, DEFAULT_TENANT, "demo.secret", KeyKind::Data).await.unwrap();
        assert_eq!(data_again[0].bytes(), data.bytes());
        let chain_again =
            after.all(&database, DEFAULT_TENANT, "audit.chain", KeyKind::Chain).await.unwrap();
        assert_eq!(chain_again[0].bytes(), chain.bytes());
    })
    .await
    .unwrap();
}

/// Khách mới tạo khi đã có kho khoá có tenant key ngay lúc khởi tạo (trước đây phải chạy lại `autoxide keys init`).
#[tokio::test]
async fn khach_moi_tu_co_tenant_key_khi_co_kho_khoa() {
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        let app = autoxide_testkit::TestApp::builder(test)
            .setting("AUTOXIDE_SECRET_KEY", SECRET)
            .setting("AUTOXIDE_KEY_STORE", store.path())
            .tenant("acme")
            .build()
            .await
            .unwrap();
        let keys = app.api::<DataKeys>().unwrap();
        let acme = app.tenant("acme").await.unwrap();
        assert_eq!(
            keys.tenant_key_state(acme.database(), acme.id()).await.unwrap(),
            TenantKeyState::Ready
        );
        // Khoá dữ liệu bọc bằng tenant key dùng được ngay.
        keys.active(acme.database(), acme.id(), "demo.secret", KeyKind::Data).await.unwrap();
    })
    .await
    .unwrap();
}

/// Kho khoá người khác đọc được: chương trình từ chối khởi động (không chỉ doctor báo).
#[cfg(unix)]
#[tokio::test]
async fn kho_khoa_nguoi_khac_doc_duoc_thi_khong_khoi_dong() {
    use std::os::unix::fs::PermissionsExt as _;
    TestDatabase::run(async |test| {
        let store = Scratch::new();
        std::fs::create_dir_all(&store.0).unwrap();
        std::fs::set_permissions(&store.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", test.url()),
            ("AUTOXIDE_SECRET_KEY", SECRET),
            ("AUTOXIDE_KEY_STORE", store.path()),
        ]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let mut modules = Modules::new(Vec::new()).unwrap();
        let configured = modules.configure(&mut reader);
        let errors =
            reader.finish(config.and_then(|config| configured.map(|_| config))).unwrap_err();
        let shown = format!("{errors:?}");
        assert!(shown.contains("AUTOXIDE_KEY_STORE") && shown.contains("755"), "{shown}");

        std::fs::set_permissions(&store.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        start(test, &[("AUTOXIDE_SECRET_KEY", SECRET), ("AUTOXIDE_KEY_STORE", store.path())]).await;
    })
    .await
    .unwrap();
}

/// `DataKeysOn` gắn với đúng một khách: mọi lời gọi qua nó chỉ chạm khoá của khách đó — khoá của khách khác cùng
/// database không lộ ra, xoay / nghỉ khoá không lan sang khách khác. Cùng một khách lấy qua `for_tenant` hay qua handle
/// quét mọi khách (`in_sweep`) là cùng một khoá.
#[tokio::test]
async fn khoa_gan_voi_mot_khach() {
    TestDatabase::run(async |test| {
        let (database, keys) = start(test, &[("AUTOXIDE_SECRET_KEY", SECRET)]).await;
        let registry =
            autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone());
        let sweep = autoxide_testkit::all_tenants(&database);
        let other = TenantId::from_uuid(uuid::Uuid::now_v7());
        let mine = keys.for_tenant(&registry.default_tenant());
        let theirs = keys.in_sweep(&sweep, other);
        assert_eq!(mine.tenant(), DEFAULT_TENANT);
        assert_eq!(theirs.tenant(), other);

        let first = mine.active("audit.chain", KeyKind::Chain).await.unwrap();
        let same = keys.in_sweep(&sweep, DEFAULT_TENANT);
        assert_eq!(same.active("audit.chain", KeyKind::Chain).await.unwrap().id(), first.id());
        let foreign = theirs.active("audit.chain", KeyKind::Chain).await.unwrap();
        assert_ne!(foreign.id(), first.id());

        // Xoay khoá của khách kia: khoá đang hoạt động của khách này không đổi, danh sách khoá không lẫn khoá kia.
        let rotated = theirs.rotate("audit.chain", KeyKind::Chain, Some(3)).await.unwrap();
        assert_eq!(mine.active("audit.chain", KeyKind::Chain).await.unwrap().id(), first.id());
        let ids: Vec<uuid::Uuid> = mine
            .all("audit.chain", KeyKind::Chain)
            .await
            .unwrap()
            .iter()
            .map(|key| key.id())
            .collect();
        assert_eq!(ids, [first.id()]);
        assert_eq!(theirs.all("audit.chain", KeyKind::Chain).await.unwrap().len(), 2);

        // `for_tenant` gắn đúng khách của ngữ cảnh (không phải khách mặc định): cùng khoá như qua handle quét.
        let third = TenantId::from_uuid(uuid::Uuid::now_v7());
        let context = autoxide_kernel::tenancy::TenantContext::new(
            third,
            "third".to_owned(),
            "Third".to_owned(),
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        );
        let bound = keys.for_tenant(&context);
        assert_eq!(bound.tenant(), third);
        let own = bound.active("audit.chain", KeyKind::Chain).await.unwrap();
        assert_ne!(own.id(), first.id());
        let swept = keys.in_sweep(&sweep, third).active("audit.chain", KeyKind::Chain).await;
        assert_eq!(swept.unwrap().id(), own.id());

        // Nghỉ khoá qua handle của khách này chỉ nghỉ khoá của nó.
        assert_eq!(mine.retire("audit.chain", KeyKind::Chain, Some(1)).await.unwrap(), 1);
        let still = theirs.active("audit.chain", KeyKind::Chain).await.unwrap();
        assert_eq!(still.id(), rotated.id());
    })
    .await
    .unwrap();
}

/// Khách bị xoá rồi nhận khoá mới ở một máy chủ: máy chủ khác, còn nhớ khoá cũ, tạo khoá dữ liệu mở được ở mọi nơi và mở
/// được khoá dữ liệu bọc bằng khoá mới.
#[tokio::test]
async fn may_chu_con_nho_khoa_cu_cua_khach_dung_khoa_moi() {
    // Hai lượt: tạo khoá dữ liệu làm máy chủ kia đọc lại kho, nên việc mở phải thử riêng.
    for creates in [false, true] {
        TestDatabase::run(async |test| {
            let store = Scratch::new();
            let pairs = [("AUTOXIDE_SECRET_KEY", SECRET), ("AUTOXIDE_KEY_STORE", store.path())];
            let (database, here) = start(test, &pairs).await;
            let (_, other) = start(test, &pairs).await;
            let tenant = TenantId::from_uuid(uuid::Uuid::now_v7());
            let old = here.init_tenant(&database, tenant).await.unwrap();
            other.active(&database, tenant, "notes.first", KeyKind::Data).await.unwrap();

            // Điều lần xoá hẳn khách làm với khoá.
            let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
            write.sql("DELETE FROM kernel_tenant_keys").execute().await.unwrap();
            write.sql("DELETE FROM kernel_data_keys").execute().await.unwrap();
            write.commit().await.unwrap();
            here.destroy_tenant(tenant, || async { Ok(()) }).await.unwrap();
            assert!(!here.init_tenant(&database, tenant).await.unwrap().matches(&old));

            let (by, reader) = if creates { (&other, &here) } else { (&here, &other) };
            let made = by.active(&database, tenant, "notes.second", KeyKind::Data).await.unwrap();
            let read = reader.active(&database, tenant, "notes.second", KeyKind::Data).await;
            assert_eq!(read.unwrap().bytes(), made.bytes(), "{creates}");
        })
        .await
        .unwrap();
    }
}
