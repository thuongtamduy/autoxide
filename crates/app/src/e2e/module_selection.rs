//! Bật / tắt module bằng `AUTOXIDE_MODULES` (bước 70 P1 và P3), trên chương trình thật và cả hai
//! database: tập tối thiểu chạy được; mỗi module khởi động được với đúng những module nó khai là
//! cần; database còn bảng của module đang tắt vẫn khởi động và dữ liệu còn nguyên.
//!
//! Mọi module của binary đều chính thức (thu gọn core 09/12/2026). Để thử cách kernel đối xử với hạng thử nghiệm
//! (không bật mặc định, mang dấu trong OpenAPI / MCP, dữ liệu còn nguyên khi tắt), chương trình của các bài này thêm
//! module mẫu `notes` khai hạng thử nghiệm ([`program`]).

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{DormantContext, Manifest, Module, Stability, StartContext};
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::{TestDatabase, schema_snapshot};
use serde_json::json;

use crate::e2e::serve::{admin_token, call, raw};
use crate::runtime::{self, Migrations, Runtime};
use crate::settings::Settings;

/// Một module y như module bên trong, chỉ khác là khai hạng thử nghiệm.
struct Experimental(Box<dyn Module>);

impl Module for Experimental {
    fn manifest(&self) -> Manifest {
        self.0.manifest().stability(Stability::Experimental)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.0.configure(reader)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.0.start(context)
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        self.0.dormant(context)
    }
}

/// Chương trình của các bài này: mọi module của binary, cùng `notes` ở hạng thử nghiệm.
fn program() -> Vec<Box<dyn Module>> {
    let mut modules = crate::modules::all();
    modules.push(Box::new(Experimental(Box::new(autoxide_notes::module()))));
    modules
}

/// Bản cũ của [`program`]: `notes` còn là module chính thức.
fn old_program() -> Vec<Box<dyn Module>> {
    let mut modules = crate::modules::all();
    modules.push(Box::new(autoxide_notes::module()));
    modules
}

/// Tên các module thử nghiệm trong `modules`.
fn experimental_of(modules: &[Box<dyn Module>]) -> Vec<&'static str> {
    modules
        .iter()
        .filter(|module| module.manifest().declared_stability() == Stability::Experimental)
        .map(|module| module.manifest().name())
        .collect()
}

/// Cấu hình như một BẢN CÀI đọc nó (`settings::read_with`: không đặt `AUTOXIDE_MODULES` thì chỉ
/// module chính thức), khác `settings::read` của test (không đặt thì mọi module).
fn installed(url: &str, modules: Option<&str>) -> Result<Settings, String> {
    installed_with(url, modules, &[])
}

/// Như [`installed`], thêm vài biến (`extra`).
fn installed_with(
    url: &str,
    modules: Option<&str>,
    extra: &[(&str, &str)],
) -> Result<Settings, String> {
    installed_in(program(), url, modules, extra)
}

/// Như [`installed_with`], với chương trình `program`.
fn installed_in(
    program: Vec<Box<dyn Module>>,
    url: &str,
    modules: Option<&str>,
    extra: &[(&str, &str)],
) -> Result<Settings, String> {
    let scratch = std::env::temp_dir().join(format!("autoxide-modules-{}", uuid::Uuid::now_v7()));
    let files = scratch.join("files").display().to_string();
    let mail = scratch.join("mail").display().to_string();
    let mut pairs = vec![
        ("DATABASE_URL", url),
        ("AUTOXIDE_FILES_DIR", files.as_str()),
        ("AUTOXIDE_MAIL_FILE_DIR", mail.as_str()),
        // Cố định, để access token cấp trước khi khởi động lại vẫn dùng được sau đó.
        ("AUTOXIDE_AUTH_TOKEN_SECRET", "module-selection-test-secret-0123456789abcdef"),
    ];
    if let Some(modules) = modules {
        pairs.push(("AUTOXIDE_MODULES", modules));
    }
    pairs.extend_from_slice(extra);
    let source = ConfigSource::from_pairs(pairs);
    crate::settings::read_with(&source, program).map_err(|errors| errors.to_string())
}

/// Migrate rồi khởi động như `autoxide migrate up` + `autoxide serve`.
async fn serve(url: &str, modules: Option<&str>) -> Runtime {
    serve_settings(installed(url, modules).unwrap()).await
}

async fn serve_settings(settings: Settings) -> Runtime {
    let migrator = settings.modules.migrator().unwrap();
    let database = Database::connect(&settings.config.database).await.unwrap();
    migrator.up(&database).await.unwrap();
    database.close().await.unwrap();
    runtime::start(settings, Migrations::RequireApplied).await.unwrap()
}

fn enabled(settings: &Settings) -> Vec<&'static str> {
    settings
        .modules
        .names()
        .into_iter()
        .filter(|name| !["kernel", "antispam"].contains(name))
        .collect()
}

/// Danh sách hạng đã chốt: mọi module của binary đều chính thức. Đổi hạng một
/// module là đổi hành vi mặc định của mọi bản cài: bài này buộc việc đó phải cố ý, và
/// `docs/MODULES.md` phải theo.
#[test]
fn hang_cua_tung_module_dung_nhu_da_chot() {
    assert_eq!(experimental_of(&crate::modules::all()), Vec::<&str>::new());
    let essential: Vec<&str> = crate::modules::all()
        .iter()
        .filter(|module| module.manifest().declared_essential())
        .map(|module| module.manifest().name())
        .collect();
    assert_eq!(essential, ["auth", "idempotency"]);

    let url = "sqlite://data/not-opened.sqlite";
    assert_eq!(enabled(&installed(url, Some("core")).unwrap()), ["mail", "auth", "idempotency"]);
    // Không đặt biến: đúng các module chính thức — mọi module của binary; module thử nghiệm (ở đây chỉ `notes` của
    // chương trình thử) tắt.
    let default = installed(url, None).unwrap();
    assert_eq!(enabled(&default).len(), crate::modules::all().len());
    let off: Vec<&str> = default.modules.inactive().iter().map(|module| module.name).collect();
    assert_eq!(off, experimental_of(&program()));
    assert_eq!(off, ["notes"]);
    assert_eq!(enabled(&installed(url, Some("all")).unwrap()).len(), program().len());
}

/// `docs/MODULES.md` và bản tiếng Việt có một dòng cho mỗi module, đúng hạng và phụ thuộc trong code.
#[test]
fn tai_lieu_module_khop_voi_code() {
    let documents = [
        ("docs/MODULES.md", include_str!("../../../../docs/MODULES.md")),
        ("docs/MODULES.vi.md", include_str!("../../../../docs/MODULES.vi.md")),
    ];
    let essential_names =
        enabled(&installed("sqlite://data/not-opened.sqlite", Some("core")).unwrap());
    for module in crate::modules::all() {
        let tier = if essential_names.contains(&module.manifest().name()) {
            "core"
        } else {
            module.manifest().declared_stability().as_str()
        };
        let needs = module.manifest().declared_depends_on().to_vec();
        let needs = if needs.is_empty() {
            "—".to_owned()
        } else {
            needs.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
        };
        let row = format!("| `{}` | {tier} | {needs} |", module.manifest().name());
        for (path, text) in documents {
            assert!(
                text.lines().any(|line| line.starts_with(&row)),
                "{path} has no row starting with `{row}`; update the table to match the code"
            );
        }
    }
}

#[test]
fn go_sai_ten_hay_tat_thieu_phu_thuoc_bao_loi_ro() {
    let url = "sqlite://data/not-opened.sqlite";
    let error = installed(url, Some("official,note")).err().unwrap();
    assert!(
        error.contains("AUTOXIDE_MODULES: unknown module `note`. Modules: mail, files,"),
        "{error}"
    );
    assert!(error.contains("notes"), "{error}");

    // `auth` (module core) cần `mail`: tắt `mail` thì nói rõ vì sao không được. (Ca "tắt module mà một module đang
    // bật cần" chỉ còn ở module giả trong test của `selection.rs` của kernel: không module nào của binary cần một
    // module tắt được.)
    let error = installed(url, Some("all,-mail")).err().unwrap();
    assert!(
        error.contains(
            "`mail` cannot be turned off: `auth`, which the core does not run without, depends on it"
        ),
        "{error}"
    );
    let error = installed(url, Some("official,-auth")).err().unwrap();
    assert!(error.contains("`auth` cannot be turned off"), "{error}");

    // Nêu một module (kể cả module thử nghiệm) thì nó chạy thêm vào tập core.
    let settings = installed(url, Some("notes")).unwrap();
    assert_eq!(enabled(&settings), ["mail", "auth", "idempotency", "notes"]);
    assert!(settings.modules.implied().is_empty(), "{:?}", settings.modules.implied());
}

/// Mỗi module, bật MỘT MÌNH (cùng những module nó khai ở `Manifest::depends_on` và module core), phải
/// khởi động được và dựng được router, tool MCP, worker, bộ phát event. Module `require` một trait
/// mà quên khai phụ thuộc thì hỏng ở đây chứ không ở máy người cài.
#[tokio::test]
async fn moi_module_khoi_dong_duoc_voi_dung_phu_thuoc_da_khai() {
    TestDatabase::run(async |test| {
        let names: Vec<&str> = program().iter().map(|module| module.manifest().name()).collect();
        for name in names.iter().copied().chain(["core", "official"]) {
            let settings = installed(test.url(), Some(name))
                .unwrap_or_else(|error| panic!("AUTOXIDE_MODULES={name}: {error}"));
            // `start` của module không truy vấn database (nó không `async`), nên không cần migrate.
            let runtime = runtime::start(settings, Migrations::Ignore)
                .await
                .unwrap_or_else(|error| panic!("AUTOXIDE_MODULES={name}: {error}"));
            let problems = autoxide_kernel::unstable::http::lint(&runtime.api.openapi);
            assert!(problems.is_empty(), "AUTOXIDE_MODULES={name}: {problems:?}");
            assert!(runtime.api.schema_conflicts.is_empty(), "AUTOXIDE_MODULES={name}");
            runtime.database.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Tập tối thiểu (`core`): migrate, khởi động, đăng nhập và gọi API được; module tắt không có
/// bảng, route, tài liệu hay tool.
#[tokio::test]
async fn tap_toi_thieu_migrate_khoi_dong_va_phuc_vu() {
    TestDatabase::run(async |test| {
        let runtime = serve(test.url(), Some("core")).await;

        // Migration: chỉ bảng của module đang bật.
        let snapshot = schema_snapshot(&runtime.database).await.unwrap();
        let tables = snapshot.table_names();
        assert!(tables.contains(&"auth_migrations"), "{tables:?}");
        for prefix in ["notes_", "files_", "webhooks_", "audit_", "organizations_"] {
            assert!(!tables.iter().any(|table| table.starts_with(prefix)), "{prefix}: {tables:?}");
        }

        // Một request thật: tạo quản trị viên, đăng nhập, hỏi "tôi là ai".
        let token = admin_token(&runtime, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let headers = [("authorization", auth.as_str())];
        let (status, _, me) = call(&runtime, "GET", "/api/v1/auth/me", &headers, Vec::new()).await;
        assert_eq!(status, 200, "{me}");
        assert_eq!(me["data"]["email"], "root@example.com");

        // Route của module tắt không tồn tại; OpenAPI lúc chạy và `/llms.txt` không nhắc tới nó.
        let (status, _, _) = call(&runtime, "GET", "/api/v1/notes", &headers, Vec::new()).await;
        assert_eq!(status, 404);
        let (status, _, openapi) =
            call(&runtime, "GET", "/api/v1/openapi.json", &headers, Vec::new()).await;
        assert_eq!(status, 200);
        let paths: Vec<&String> = openapi["paths"].as_object().unwrap().keys().collect();
        assert!(paths.iter().any(|path| path.starts_with("/api/v1/auth/")), "{paths:?}");
        for prefix in ["/api/v1/notes", "/api/v1/files", "/api/v1/webhooks", "/api/v1/audit"] {
            assert!(!paths.iter().any(|path| path.starts_with(prefix)), "{prefix} is documented");
        }
        let (status, _, llms) = raw(&runtime, "GET", "/llms.txt", &[], Vec::new()).await;
        assert_eq!(status, 200);
        let llms = String::from_utf8(llms).unwrap();
        assert!(llms.contains("[auth](/api/v1/kernel/modules/auth)"), "{llms}");
        assert!(!llms.contains("/modules/notes") && !llms.contains("/modules/audit"), "{llms}");

        // Tool MCP, job, event: chỉ của module đang bật.
        let tools = runtime.modules.tools().unwrap();
        assert!(tools.iter().any(|tool| tool.name() == "auth.whoami"));
        assert!(tools.iter().all(|tool| {
            ["auth.", "kernel.", "mail.", "idempotency.", "antispam."]
                .iter()
                .any(|prefix| tool.name().starts_with(prefix))
        }));
        // Event của `auth` vẫn được phát (không ai nghe cũng không kẹt).
        runtime.dispatcher.run_once().await.unwrap();
        runtime.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Người nâng cấp từ bản mà mọi module đều chạy: database có bảng và dữ liệu của module thử
/// nghiệm, bản mới mặc định tắt chúng. Runtime vẫn dựng được, không migration nào "còn thiếu", dữ liệu
/// còn nguyên; `serve` từ chối khởi động với đúng dòng cấu hình cần thêm,
/// tắt có chủ ý bằng `-tên` thì chạy; bật lại là dùng tiếp.
#[tokio::test]
async fn database_co_du_lieu_cua_module_tat_van_khoi_dong_va_con_nguyen() {
    TestDatabase::run(async |test| {
        // Bản cũ: mọi module chạy; có một ghi chú (module thử nghiệm `notes` của chương trình thử).
        let old = serve(test.url(), Some("all")).await;
        let token = admin_token(&old, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let headers = [("authorization", auth.as_str()), ("content-type", "application/json")];
        let note = json!({"title": "News", "body": "Kept while turned off."}).to_string();
        let (status, _, answer) =
            call(&old, "POST", "/api/v1/notes", &headers, note.into_bytes()).await;
        assert!(status.is_success(), "{status} {answer}");
        // Hạng đọc được bằng máy (bước 70 P3): operation và tool của module thử nghiệm mang dấu,
        // của module chính thức thì không.
        let document = serde_json::to_value(&old.api.openapi).unwrap();
        let operation = |path: &str| document["paths"][path]["get"].clone();
        let experimental = operation("/api/v1/notes");
        assert_eq!(experimental["x-stability"], "experimental", "{experimental}");
        assert!(experimental["description"].as_str().unwrap().contains("**Experimental**"));
        let official = operation("/api/v1/auth/roles");
        assert!(official.get("x-stability").is_none(), "{official}");
        let experimental_modules = experimental_of(&program());
        let tools = old.modules.tools().unwrap();
        assert!(tools.iter().any(|tool| tool.name().starts_with("notes.")));
        for tool in tools {
            let module = tool.name().split('.').next().unwrap();
            let expected = experimental_modules.contains(&module);
            assert_eq!(tool.is_experimental(), expected, "{}", tool.name());
        }

        // Một role mang permission của module sắp tắt: role vẫn phải đọc được sau khi tắt.
        let role = json!({"name": "editor", "permissions": ["notes.write", "files.upload"]});
        let (status, _, answer) =
            call(&old, "POST", "/api/v1/auth/roles", &headers, role.to_string().into_bytes()).await;
        assert!(status.is_success(), "{status} {answer}");
        old.database.close().await.unwrap();

        // Bản mới, không đặt `AUTOXIDE_MODULES`: `notes` tắt.
        let settings = installed(test.url(), None).unwrap();
        let migrator = settings.modules.migrator().unwrap();
        let database = Database::connect(&settings.config.database).await.unwrap();
        assert!(migrator.pending(&database).await.unwrap().is_empty());
        database.close().await.unwrap();
        let new = runtime::start(settings, Migrations::RequireApplied).await.unwrap();
        let (status, _, _) = call(&new, "GET", "/api/v1/notes", &headers, Vec::new()).await;
        assert_eq!(status, 404);
        // Đăng nhập cũ vẫn dùng được.
        let (status, _, _) = call(&new, "GET", "/api/v1/auth/me", &headers, Vec::new()).await;
        assert_eq!(status, 200);

        let (status, _, roles) =
            call(&new, "GET", "/api/v1/auth/roles", &headers, Vec::new()).await;
        assert_eq!(status, 200, "{roles}");
        assert!(roles.to_string().contains("notes.write"), "{roles}");

        // Mọi module thử nghiệm có bảng đều còn bảng; chỉ `notes` có dữ liệu.
        let dormant = new.modules.dormant(&new.database).await.unwrap();
        let with_tables = program()
            .iter()
            .filter(|module| module.manifest().declared_stability() == Stability::Experimental)
            .filter(|module| module.manifest().has_migrations())
            .count();
        assert_eq!(dormant.len(), with_tables);
        let with_data =
            crate::modules::dormant_with_data(&new.modules, &new.database).await.unwrap();
        let names: Vec<&str> = with_data.iter().map(|module| module.name).collect();
        assert_eq!(names, ["notes"], "{with_data:?}");
        assert!(with_data[0].tables_with_data.contains(&"notes_note".to_owned()));
        let listed = format!("notes ({} table(s) with rows)", with_data[0].tables_with_data.len());
        let (message, hint) = crate::modules::dormant_notice(&new.modules, &with_data);
        assert!(message.contains(&listed), "{message}");
        assert!(hint.contains("`AUTOXIDE_MODULES=official,notes`"), "{hint}");
        // Không chọn `notes` mà cũng không nêu `-notes`: `serve` không khởi động
        // và câu lỗi cho đúng dòng bật lại, rồi dòng tắt hẳn.
        let refused =
            crate::modules::check_at_start(&new.modules, &new.database, &[]).await.unwrap_err();
        assert!(refused.contains(&listed), "{refused}");
        assert!(refused.contains("`AUTOXIDE_MODULES=official,notes`"), "{refused}");
        assert!(refused.contains("`AUTOXIDE_MODULES=official,-notes`"), "{refused}");
        new.dispatcher.run_once().await.unwrap();
        new.database.close().await.unwrap();

        // Lệnh chép dữ liệu (`copy`, `backup`, `restore`) mang theo bảng của module tắt, không bỏ sót dữ liệu đó.
        let copied_to = test.extra_database().await.unwrap();
        let target = installed(&copied_to, None).unwrap().config.database;
        let report = crate::commands::copy::copy(installed(test.url(), None).unwrap(), target)
            .await
            .unwrap();
        assert!(report.contains(" notes_note\n"), "{report}");
        assert_notes_kept(&copied_to).await;
        let scratch =
            std::env::temp_dir().join(format!("autoxide-dormant-{}", uuid::Uuid::now_v7()));
        let backup = scratch.join("backup");
        crate::commands::backup::run_backup(
            installed(test.url(), None).unwrap(),
            backup.clone(),
            false,
        )
        .await
        .unwrap();
        let manifest = std::fs::read_to_string(backup.join("backup.json")).unwrap();
        assert!(manifest.contains("\"notes_note\""), "{manifest}");
        let restored_to = test.extra_database().await.unwrap();
        crate::commands::backup::run_restore(installed(&restored_to, None).unwrap(), backup)
            .await
            .unwrap();
        assert_notes_kept(&restored_to).await;
        let _ = std::fs::remove_dir_all(&scratch);

        // Tắt CÓ CHỦ Ý (`-notes`): khởi động được, chỉ ghi log; `doctor` báo `ok`.
        let quiet = runtime::start(
            installed(test.url(), Some("official,-notes")).unwrap(),
            Migrations::RequireApplied,
        )
        .await
        .unwrap();
        crate::modules::check_at_start(&quiet.modules, &quiet.database, &[]).await.unwrap();
        let finding =
            crate::commands::doctor::probe_dormant(&quiet.modules, &quiet.database).await.unwrap();
        assert_eq!(finding.status, autoxide_kernel::unstable::doctor::Status::Ok, "{finding:?}");
        quiet.database.close().await.unwrap();

        // Bật lại theo đúng dòng được gợi ý: dữ liệu còn nguyên.
        let again = serve(test.url(), Some("official,notes")).await;
        let (status, _, notes) = call(&again, "GET", "/api/v1/notes", &headers, Vec::new()).await;
        assert_eq!(status, 200, "{notes}");
        assert_eq!(notes["data"][0]["title"], "News");
        let none =
            crate::modules::dormant_with_data(&again.modules, &again.database).await.unwrap();
        assert!(none.is_empty(), "{none:?}");
        again.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Database ở `url` có bảng của `notes` (đang tắt) cùng ghi chú `News` chép từ nguồn, và lịch sử migration
/// của nó: `serve` sau này nâng bảng đó theo như ở nguồn.
async fn assert_notes_kept(url: &str) {
    let settings = installed(url, None).unwrap();
    let database = Database::connect(&settings.config.database).await.unwrap();
    let backend = sea_orm::ConnectionTrait::get_database_backend(database.read());
    let statement =
        autoxide_kernel::database::statement(backend, "SELECT title FROM notes_note", []);
    let rows = sea_orm::ConnectionTrait::query_all_raw(database.read(), statement).await.unwrap();
    let titles: Vec<String> = rows.iter().map(|row| row.try_get("", "title").unwrap()).collect();
    assert_eq!(titles, ["News"]);
    assert!(settings.modules.dormant_installed(&database).await.unwrap().contains(&"notes"));
    assert!(settings.modules.migrator().unwrap().pending(&database).await.unwrap().is_empty());
    database.close().await.unwrap();
}

/// Chế độ "nghỉ" (bước 70 P9): module nào góp phần vào bản xuất dữ liệu cá
/// nhân hay xoá dữ liệu khi tài khoản bị xoá lúc đang BẬT thì cũng phải làm việc đó lúc đang TẮT
/// (`Module::dormant`). Quên khai thì dữ liệu của module tắt bị bỏ sót khi người dùng đòi xuất / xoá —
/// bài này đỏ ở đây chứ không ở máy người cài.
#[tokio::test]
async fn module_tat_van_xuat_va_xoa_du_lieu_ca_nhan_nhu_khi_bat() {
    TestDatabase::run(async |test| {
        let every = runtime::start(installed(test.url(), Some("all")).unwrap(), Migrations::Ignore)
            .await
            .unwrap();
        let core = runtime::start(installed(test.url(), Some("core")).unwrap(), Migrations::Ignore)
            .await
            .unwrap();
        let sorted = |mut names: Vec<&'static str>| {
            names.sort_unstable();
            names
        };
        assert_eq!(
            sorted(core.modules.personal_data().modules().unwrap()),
            sorted(every.modules.personal_data().modules().unwrap()),
            "personal data export: a module registers it in `start` but not in `dormant`"
        );
        assert_eq!(
            sorted(core.modules.user_deleted_receivers()),
            sorted(every.modules.user_deleted_receivers()),
            "account deletion: a module subscribes to it in `start` but not in `dormant`"
        );
        // Module tắt vẫn không có route, tool hay job — phần "nghỉ" chỉ xuất / xoá dữ liệu cá nhân. Module tắt
        // không vào sổ module đang chạy, nên không có job hay lịch.
        let tools = core.modules.tools().unwrap();
        let paths: Vec<&str> = core.api.openapi.paths().collect();
        let running = core.modules.names();
        for module in ["files", "webhooks", "audit", "notes"] {
            let prefix = format!("{module}.");
            assert!(
                tools.iter().all(|tool| !tool.name().starts_with(&prefix)),
                "{module} has tools"
            );
            let route = format!("/api/v1/{module}");
            assert!(paths.iter().all(|path| !path.starts_with(&route)), "{module} has routes");
            assert!(!running.contains(&module), "{module} is running");
        }
        every.database.close().await.unwrap();
        core.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Ca nâng cấp của bước 71 G1: một module từng là module chính thức, bản mới đổi nó sang thử nghiệm nên không bật mặc
/// định (ở đây: `notes` — [`old_program`] rồi [`program`]). Database có ghi chú, người cài không đặt
/// `AUTOXIDE_MODULES`: `serve` và `doctor` báo LỖI kèm đúng dòng cần thêm, không tắt trong im lặng; thêm đúng dòng đó
/// thì ghi chú còn nguyên.
#[tokio::test]
async fn module_thanh_thu_nghiem_co_du_lieu_thi_bao_loi_va_khong_mat_du_lieu() {
    TestDatabase::run(async |test| {
        // Bản cũ: `notes` chạy như module chính thức.
        let settings =
            installed_in(old_program(), test.url(), Some(crate::modules::SAMPLE_MODULES), &[])
                .unwrap();
        let old = serve_settings(settings).await;
        assert!(old.modules.names().contains(&"notes"));
        let token = admin_token(&old, "root@example.com").await;
        let auth = format!("Bearer {token}");
        let headers = [("authorization", auth.as_str()), ("content-type", "application/json")];
        let note = json!({"title": "Tea", "body": "Green, then black."});
        let (status, _, created) =
            call(&old, "POST", "/api/v1/notes", &headers, note.to_string().into_bytes()).await;
        assert_eq!(status, 201, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        old.database.close().await.unwrap();

        // Bản mới, không đặt `AUTOXIDE_MODULES`: `notes` không được chọn.
        let new = runtime::start(installed(test.url(), None).unwrap(), Migrations::RequireApplied)
            .await
            .unwrap();
        assert!(!new.modules.names().contains(&"notes"));
        let refused =
            crate::modules::check_at_start(&new.modules, &new.database, &[]).await.unwrap_err();
        assert!(refused.contains("notes ("), "{refused}");
        let finding =
            crate::commands::doctor::probe_dormant(&new.modules, &new.database).await.unwrap();
        assert_eq!(
            finding.status,
            autoxide_kernel::unstable::doctor::Status::Failed,
            "{finding:?}"
        );
        assert!(finding.message.contains("notes ("), "{finding:?}");
        let hint = finding.hint.clone().unwrap();
        // Dòng đầu tiên trong gợi ý là dòng bật lại; nó phải chứa `notes`.
        let line = hint
            .split("`AUTOXIDE_MODULES=")
            .nth(1)
            .and_then(|rest| rest.split('`').next())
            .unwrap()
            .to_owned();
        assert!(line.split(',').any(|entry| entry == "notes"), "{line}");
        assert!(refused.contains(&format!("`AUTOXIDE_MODULES={line}`")), "{refused}");
        // Không xem được database (ở đây: đã đóng kết nối) thì cũng không khởi động — không biết thì không tắt.
        new.database.clone().close().await.unwrap();
        let blind =
            crate::modules::check_at_start(&new.modules, &new.database, &[]).await.unwrap_err();
        assert!(blind.contains("cannot check whether the database holds data"), "{blind}");
        assert!(blind.contains("-notes"), "{blind}");

        // Đường thật của `autoxide serve` (`serve::prepare`): từ chối khởi động, cùng câu lỗi.
        let served = crate::commands::serve::serve(installed(test.url(), None).unwrap(), async {})
            .await
            .unwrap_err();
        assert!(served.contains(&format!("`AUTOXIDE_MODULES={line}`")), "{served}");

        // Thêm đúng dòng được gợi ý: khởi động được, ghi chú còn nguyên.
        let again = serve(test.url(), Some(&line)).await;
        crate::modules::check_at_start(&again.modules, &again.database, &[]).await.unwrap();
        let uri = format!("/api/v1/notes/{id}");
        let (status, _, found) = call(&again, "GET", &uri, &headers, Vec::new()).await;
        assert_eq!(status, 200, "{found}");
        assert_eq!(found["data"]["id"], id.as_str());
        again.database.close().await.unwrap();
    })
    .await
    .unwrap();
}

/// Một placement không kết nối được lúc khởi động: không xem được nó có dữ liệu của module không chọn không, nên
/// `serve` từ chối khởi động; nêu đúng tên nó trong `AUTOXIDE_UNCHECKED_PLACEMENTS` thì khởi động được (chỉ bỏ
/// qua placement đó), qua đường thật của `serve` đọc cấu hình.
#[tokio::test]
async fn placement_khong_ket_noi_duoc_chan_khoi_dong_tru_khi_khai_bo_qua() {
    use autoxide_host::tenancy::NewPlacement;
    use autoxide_kernel::unstable::tenancy::PlacementKind;
    TestDatabase::run(async |test| {
        let multi = [
            ("AUTOXIDE_TENANCY_MODE", "multi"),
            ("AUTOXIDE_SECRET_KEY", "a-configured-secret-that-is-long-enough-0123"),
        ];
        let settings = installed_with(test.url(), None, &multi).unwrap();
        let migrator = settings.modules.migrator().unwrap();
        let database = Database::connect(&settings.config.database).await.unwrap();
        migrator.up(&database).await.unwrap();
        database.close().await.unwrap();
        let first = runtime::start(settings, Migrations::RequireApplied).await.unwrap();
        // Placement SQLite trong một thư mục riêng; thay thư mục bằng một file thì không mở (hay tạo lại) được nữa
        // (`Database::connect` tự tạo thư mục còn thiếu).
        let folder =
            std::env::temp_dir().join(format!("autoxide-placement-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&folder).unwrap();
        let url = format!("sqlite://{}?mode=rwc", folder.join("eu-1.sqlite").display());
        let registry = first.modules.tenancy().unwrap();
        let placements = autoxide_host::tenancy::placements(&first.modules, &registry).unwrap();
        let new = NewPlacement::new("eu-1", PlacementKind::Dedicated, url.parse().unwrap());
        placements.add(new).await.unwrap();
        first.close().await.unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, b"not a directory").unwrap();

        let blind = runtime::start(
            installed_with(test.url(), None, &multi).unwrap(),
            Migrations::RequireApplied,
        )
        .await
        .unwrap();
        let refused =
            crate::modules::check_at_start(&blind.modules, &blind.database, &[]).await.unwrap_err();
        assert!(refused.contains("cannot reach placement(s) eu-1"), "{refused}");
        assert!(refused.contains("`AUTOXIDE_UNCHECKED_PLACEMENTS=eu-1`"), "{refused}");
        // Tên placement khác không mở lối cho eu-1.
        let other = ["eu-2".to_owned()];
        let still = crate::modules::check_at_start(&blind.modules, &blind.database, &other).await;
        assert!(still.unwrap_err().contains("eu-1"));
        let listed = ["eu-1".to_owned()];
        crate::modules::check_at_start(&blind.modules, &blind.database, &listed).await.unwrap();
        blind.close().await.unwrap();

        // Đường thật: `serve` đọc `AUTOXIDE_UNCHECKED_PLACEMENTS` (không có thì từ chối, như trên).
        let served = crate::commands::serve::serve(
            installed_with(test.url(), None, &multi).unwrap(),
            async {},
        )
        .await
        .unwrap_err();
        assert!(served.contains("cannot reach placement(s) eu-1"), "{served}");
        let mut skipping = multi.to_vec();
        skipping.push(("AUTOXIDE_UNCHECKED_PLACEMENTS", "eu-1"));
        skipping.push(("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"));
        let settings = installed_with(test.url(), None, &skipping).unwrap();
        assert_eq!(settings.startup.unchecked_placements, ["eu-1"]);
        // Khai đúng tên: `serve` khởi động (rồi dừng ngay vì tín hiệu dừng đã xong).
        crate::commands::serve::serve(settings, async {}).await.unwrap();
        std::fs::remove_file(&folder).unwrap();
    })
    .await
    .unwrap();
}
