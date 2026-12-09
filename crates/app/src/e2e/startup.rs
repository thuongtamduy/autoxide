//! `autoxide serve` tự chuẩn bị lúc khởi động: migrate, tạo quản trị
//! viên đầu tiên, chạy task nạp dữ liệu — trên database trống, hai bản khởi động cùng lúc, cả hai
//! database.

use autoxide_auth::api::TenantAdmins;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;
use serde_json::json;

use crate::commands::serve::serve;
use crate::e2e::serve::call;
use crate::runtime::{self, Migrations};
use crate::settings::Settings;

const EMAIL: &str = "first-admin@example.com";
const PASSWORD: &str = "correct horse battery staple";

fn settings(url: &str, extra: &[(&str, &str)]) -> Settings {
    settings_in(&scratch(), url, extra)
}

/// Thư mục tạm riêng cho một lần khởi động.
fn scratch() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("autoxide-startup-{}", uuid::Uuid::now_v7()))
}

/// Mặc định của `files`, `mail` và file mật khẩu tự sinh là đường dẫn tương đối trong thư mục chạy
/// test (thư mục của crate, trong cây mã nguồn): mọi thứ đặt vào `scratch`.
fn settings_in(scratch: &std::path::Path, url: &str, extra: &[(&str, &str)]) -> Settings {
    let files = scratch.join("files").display().to_string();
    let mail = scratch.join("mail").display().to_string();
    let password_out = scratch.join("initial-admin-password").display().to_string();
    let mut pairs = vec![
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
        ("AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD_OUT", password_out.as_str()),
        ("DATABASE_URL", url),
        ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
        ("AUTOXIDE_HTTP_DRAIN_SECONDS", "0"),
        ("AUTOXIDE_MIGRATE_ON_START", "true"),
        ("AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL", EMAIL),
    ];
    pairs.extend_from_slice(extra);
    crate::settings::read(&ConfigSource::from_pairs(pairs)).unwrap()
}

/// Khởi động rồi dừng ngay: `serve` chỉ trả `Ok` khi phần chuẩn bị xong và máy chủ đã nghe.
async fn start_and_stop(settings: Settings) -> Result<(), String> {
    serve(settings, std::future::ready(())).await
}

#[tokio::test]
async fn hai_ban_khoi_dong_cung_luc_tren_database_trong() {
    TestDatabase::run(async |test| {
        let extra = [
            ("AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD", PASSWORD),
            ("AUTOXIDE_STARTUP_TASKS", "address.import"),
        ];
        // Hai bản cùng lúc: khoá migration cho một bản làm trước, bản kia thấy không còn gì.
        let (first, second) = tokio::join!(
            start_and_stop(settings(test.url(), &extra)),
            start_and_stop(settings(test.url(), &extra)),
        );
        assert_eq!((first, second), (Ok(()), Ok(())));

        // `RequireApplied`: còn migration chờ thì không khởi động được.
        let runtime =
            runtime::start(settings(test.url(), &[]), Migrations::RequireApplied).await.unwrap();
        let admins = runtime.modules.api::<dyn TenantAdmins>().unwrap();
        let tenant = TenantContext::default_on(runtime.database.clone());
        let found = admins.admins(&tenant).await.unwrap();
        assert_eq!(found.iter().map(|user| user.email.as_str()).collect::<Vec<_>>(), [EMAIL]);

        let login = json!({"email": EMAIL, "password": PASSWORD}).to_string();
        let (status, _, body) = call(
            &runtime,
            "POST",
            "/api/v1/auth/login",
            &[("content-type", "application/json")],
            login.into_bytes(),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert!(body["data"]["access_token"].is_string());
        runtime.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn da_co_quan_tri_vien_thi_khong_tao_them() {
    TestDatabase::run(async |test| {
        // Lần đầu: không có mật khẩu, máy chủ tự sinh và ghi vào file đã cấu hình (không vào log,
        // không vào cây mã nguồn).
        let first = scratch();
        start_and_stop(settings_in(&first, test.url(), &[])).await.unwrap();
        let written = std::fs::read_to_string(first.join("initial-admin-password")).unwrap();
        assert!(written.starts_with(&format!("{EMAIL}\n")), "{written}");
        let in_tree = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        assert!(!in_tree.join("initial-admin-password").exists(), "written into the source tree");
        let _ = std::fs::remove_dir_all(&first);
        // Lần sau, email khác: đã có quản trị viên nên không tạo ai.
        let other = [("AUTOXIDE_BOOTSTRAP_ADMIN_EMAIL", "someone-else@example.com")];
        start_and_stop(settings(test.url(), &other)).await.unwrap();

        let runtime =
            runtime::start(settings(test.url(), &[]), Migrations::RequireApplied).await.unwrap();
        let admins = runtime.modules.api::<dyn TenantAdmins>().unwrap();
        let tenant = TenantContext::default_on(runtime.database.clone());
        let found = admins.admins(&tenant).await.unwrap();
        assert_eq!(found.iter().map(|user| user.email.as_str()).collect::<Vec<_>>(), [EMAIL]);
        runtime.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Task của module đang tắt (bước 70 P1) được bỏ qua kèm cảnh báo, không chặn khởi động — người
/// chọn tập module nhỏ hơn không phải sửa thêm danh sách task; task còn lại vẫn chạy.
#[tokio::test]
async fn task_cua_module_dang_tat_duoc_bo_qua() {
    TestDatabase::run(async |test| {
        // `audit.verify_anchors`: task thật của module tắt; `webhooks.anything`: module tắt, tên task không cần có.
        let extra = [
            ("AUTOXIDE_MODULES", "official,-audit,-webhooks"),
            ("AUTOXIDE_BOOTSTRAP_ADMIN_PASSWORD", PASSWORD),
            ("AUTOXIDE_STARTUP_TASKS", "audit.verify_anchors,webhooks.anything,address.import"),
        ];

        start_and_stop(settings(test.url(), &extra)).await.unwrap();

        // Tên sai của một module ĐANG BẬT vẫn là lỗi.
        let extra = [
            ("AUTOXIDE_MODULES", "official,-audit,-webhooks"),
            ("AUTOXIDE_STARTUP_TASKS", "audit.verify_anchors,address.no_such_task"),
        ];
        let error = start_and_stop(settings(test.url(), &extra)).await.unwrap_err();
        assert!(error.contains("there is no task `address.no_such_task`"), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn task_khong_co_thi_tu_choi_khoi_dong() {
    TestDatabase::run(async |test| {
        let extra = [("AUTOXIDE_STARTUP_TASKS", "address.no_such_task")];

        let error = start_and_stop(settings(test.url(), &extra)).await.unwrap_err();

        assert!(error.contains("there is no task `address.no_such_task`"), "{error}");
    })
    .await
    .unwrap();
}

/// `AUTOXIDE_MIGRATE_ON_START` nâng cả placement (database riêng của khách, bước 71) — chạy nền, không chặn mở
/// port: `serve` migrate `main` rồi xếp một lượt `kernel.migrate_placements`. Job chạy: placement tốt thành
/// `ready`; placement hỏng (bảng chắn migration đầu của `auth`) thành `behind`, lỗi của nó không chặn
/// placement đứng sau, lượt ghi `failed` nêu đúng placement hỏng.
#[tokio::test]
async fn migrate_luc_khoi_dong_nang_ca_placement() {
    /// Cấu hình chạy worker: cùng database, không tự làm gì lúc khởi động.
    fn settings_for_worker(url: &str) -> Settings {
        settings(url, &[("AUTOXIDE_MIGRATE_ON_START", "false")])
    }
    /// Như máy chủ của bản mới khởi động với `AUTOXIDE_MIGRATE_ON_START=true`.
    fn settings_for_worker_on_start(url: &str) -> Settings {
        settings(url, &[])
    }

    use autoxide_host::tenancy::{NewPlacement, SchemaState};
    use autoxide_kernel::unstable::tenancy::{PlacementKind, TenancyConfig, TenancyMode};
    use sea_orm::ConnectionTrait as _;

    TestDatabase::run(async |test| {
        start_and_stop(settings(test.url(), &[])).await.unwrap();
        let settings = settings(test.url(), &[]);
        let database =
            autoxide_kernel::database::Database::connect(&settings.config.database).await.unwrap();
        let registry = autoxide_host::tenancy::registry(
            database.clone(),
            settings.config.database.clone(),
            TenancyConfig::with_mode(TenancyMode::Multi),
        );
        let placements = autoxide_host::tenancy::placements(&settings.modules, &registry).unwrap();
        let broken = test.extra_database().await.unwrap();
        let good = test.extra_database().await.unwrap();
        // Theo tên: `a-broken` chạy trước `b-good`.
        for (name, url) in [("a-broken", &broken), ("b-good", &good)] {
            let new = NewPlacement::new(name, PlacementKind::Dedicated, url.parse().unwrap());
            placements.add(new).await.unwrap();
        }
        let source = ConfigSource::from_pairs([("DATABASE_URL", broken.as_str())]);
        let blocked = autoxide_kernel::database::Database::connect(
            &crate::settings::read(&source).unwrap().config.database,
        )
        .await
        .unwrap();
        blocked.write().execute_unprepared("CREATE TABLE auth_user (id TEXT)").await.unwrap();

        start_and_stop(settings).await.unwrap();
        // Placement đi qua một lượt migrate (job nền; worker của chính máy chủ có thể đã chạy nó trước khi dừng),
        // không phải migrate đồng bộ trước khi mở port.
        let ids = sea_orm::sea_query::Query::select()
            .column(sea_orm::sea_query::Alias::new("id"))
            .from(sea_orm::sea_query::Alias::new("kernel_migration_runs"))
            .to_owned();
        let runs = sea_orm::ConnectionTrait::query_all(database.read(), &ids).await.unwrap();
        assert_eq!(runs.len(), 1);

        let runtime = runtime::start(settings_for_worker(test.url()), Migrations::RequireApplied)
            .await
            .unwrap();
        let worker = runtime.modules.worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        runtime.database.close().await.unwrap();

        let states: Vec<(String, SchemaState)> = placements
            .check()
            .await
            .unwrap()
            .into_iter()
            .map(|check| (check.name, check.state))
            .collect();
        assert_eq!(
            states,
            [
                ("a-broken".to_owned(), SchemaState::Behind),
                ("b-good".to_owned(), SchemaState::Ready)
            ]
        );

        // Nâng bản: `b-good` đang `ready` (trạng thái lưu từ bản cũ) mà bản mới có migration mới (giả lập bằng gỡ
        // migration cuối của `auth`). Khởi động vẫn xếp lượt, và lượt nâng nó.
        let source = ConfigSource::from_pairs([("DATABASE_URL", good.as_str())]);
        let good_database = autoxide_kernel::database::Database::connect(
            &crate::settings::read(&source).unwrap().config.database,
        )
        .await
        .unwrap();
        let migrator = settings_for_worker(test.url()).modules.migrator().unwrap();
        migrator.down(&good_database, "auth", 1).await.unwrap();
        start_and_stop(settings_for_worker_on_start(test.url())).await.unwrap();
        let runtime = runtime::start(settings_for_worker(test.url()), Migrations::RequireApplied)
            .await
            .unwrap();
        let worker = runtime.modules.worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        runtime.database.close().await.unwrap();
        assert!(migrator.pending(&good_database).await.unwrap().is_empty());
        good_database.close().await.unwrap();
        blocked.close().await.unwrap();
        database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Không ghi được file mật khẩu tự sinh: không tạo quản trị viên (không thì mật khẩu mất, lần chạy sau thấy "đã có
/// quản trị viên" và không làm gì); sửa đường dẫn rồi chạy lại là có quản trị viên và file (rà core K4).
#[tokio::test]
async fn khong_ghi_duoc_file_mat_khau_thi_khong_tao_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let dir = scratch();
        // Ở đúng đường dẫn file mật khẩu là một thư mục: không mở file để ghi được.
        std::fs::create_dir_all(dir.join("initial-admin-password")).unwrap();
        let failed = start_and_stop(settings_in(&dir, test.url(), &[])).await.unwrap_err();
        assert!(failed.contains("cannot write"), "{failed}");

        std::fs::remove_dir(dir.join("initial-admin-password")).unwrap();
        start_and_stop(settings_in(&dir, test.url(), &[])).await.unwrap();
        let written = std::fs::read_to_string(dir.join("initial-admin-password")).unwrap();
        assert!(written.starts_with(&format!("{EMAIL}\n")), "{written}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
