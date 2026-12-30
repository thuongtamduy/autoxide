//! Test nâng cấp từ bản phát hành trước.
//!
//! Bản cũ chạy bằng binary dựng từ tag của nó (`TEST_UPGRADE_BINARY`), ghi dữ liệu mẫu qua API thật, dừng
//! êm; rồi bản hiện tại (binary vừa build) chạy trên **cùng database và cùng thư mục dữ liệu**:
//! `backup`, `upgrade`, `doctor`, `serve`, đọc lại mọi bản ghi, dùng lại token cũ, ghi thêm vài thứ, chạy
//! một `task`, rồi `rollback --to <bản cũ>` và bản cũ chạy lại.
//!
//! Dữ liệu mẫu chỉ nằm ở module bản hiện tại còn có (`auth`, `files`, `webhooks`, `organizations`). Bản cũ có thể có
//! module mà bản này đã bỏ (từ 09/12/2026 core chỉ giữ module nền): bảng của chúng còn trong database, và bản này phải
//! nâng, phục vụ, lùi mà không chạm vào chúng (`leftover_tables`).
//!
//! Chưa đặt `TEST_UPGRADE_BINARY` thì test in "skipped" và qua (giống test S3 với
//! `TEST_S3_ENDPOINT`): dựng binary của tag cũ lâu, nên không chạy trong `./gate.sh`.
//! `cargo xtask upgrade-test` chuẩn bị binary rồi chạy test này trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use autoxide_testkit::TestDatabase;

// Kịch bản chỉ chạy từ bản phát hành ngay trước (ma trận nâng cấp của CI).
mod matrix;
mod mfa;
// Gọi API của hai bản.
mod client;
// Chạy lệnh và máy chủ của hai bản.
mod programs;
// Bảng sót lại của module đã bỏ, module có dữ liệu mà không được chọn.
mod modules;
// Tài khoản, nhóm, token SCIM bản cũ còn có.
mod scim;
// Webhook người của khách cha dựng ở khách con bằng bản 0.9.
mod child_webhooks;
// Khách ở database riêng, lượt dời / gộp khách của bản 0.9 còn dở hay đã xong.
mod moved_tenants;
// Token bản cũ cấp còn dùng được sau khi nâng (ngay, hay sau một lần refresh, tuỳ bản cũ).
mod tokens;
use autoxide_kernel::config::DatabaseBackend;
use client::{Answer, Api, Body};
use mfa::{assert_mfa_enrollment_required, old_requires_admin_mfa};
use modules::{
    RETIRED, assert_leftovers_untouched, assert_unselected_module_blocks, current_modules, execute,
    leftover_tables, with_modules,
};
use programs::{
    OldServer, Server, WorkDir, current, environment, free_port, old_release, parse_version, text,
};
use serde_json::{Value, json};
use tokens::{assert_old_release_keeps_session, tokens_after_upgrade};

const BINARY_VARIABLE: &str = "TEST_UPGRADE_BINARY";
const EMAIL: &str = "admin@example.com";
const PASSWORD: &str = "correct horse battery staple";
/// `AUTOXIDE_AUTH_TOKEN_SECRET` chung của hai bản. Không phải secret thật: chỉ sống trong lần chạy test này.
const TOKEN_SECRET: &str = "upgrade-test-upgrade-test-upgrade-test-upgrade-test-";
/// Nội dung file mẫu của module `files`: vài byte nhị phân (không phải UTF-8), để so từng byte sau khi nâng.
const CONTENT: &[u8] = b"\x89autoxide upgrade sample\x00\xff\r\n";

/// Số dòng của `table` trong database `url`; `None` khi bảng không có (module chưa có ở bản cũ).
async fn rows(url: &str, table: &str) -> Option<i64> {
    use sea_orm::ConnectionTrait as _;
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = connection.get_database_backend();
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let count = match connection
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
    {
        Ok(Some(row)) => Some(row.try_get_by_index::<i64>(0).unwrap()),
        _ => None,
    };
    connection.close().await.unwrap();
    count
}

/// `old` là tập con của `new`: mọi trường bản cũ trả về, bản mới trả về y hệt (bản mới được thêm
/// trường). Mảng phải cùng độ dài, so từng phần tử.
fn contained(old: &Value, new: &Value, path: &str, problems: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, value) in old {
                // Lần gửi webhook gần nhất do job nền ghi, lúc nào cũng có thể đổi (bản mới có thể
                // gửi xong lần đầu ngay sau khi khởi động) — không phải dữ liệu bị nâng cấp làm hỏng.
                if key == "last_delivery" {
                    continue;
                }
                match new.get(key) {
                    Some(other) => contained(value, other, &format!("{path}.{key}"), problems),
                    None => problems.push(format!("{path}.{key}: missing after the upgrade")),
                }
            }
        }
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => {
            for (index, (value, other)) in old.iter().zip(new).enumerate() {
                contained(value, other, &format!("{path}[{index}]"), problems);
            }
        }
        _ if old == new => {}
        _ => problems.push(format!("{path}: {old} before, {new} after")),
    }
}

/// Dữ liệu mẫu bản cũ ghi: đường dẫn để đọc lại, role sẽ sửa sau khi nâng, file có nội dung để so.
struct Sample {
    paths: Vec<String>,
    role: String,
    file: String,
}

/// Ghi dữ liệu mẫu qua API của bản cũ, chỉ ở module bản hiện tại còn có.
async fn write_sample(api: &Api, token: &str) -> Sample {
    let mut paths = Vec::new();
    let created = |answer: Answer, what: &str| -> String {
        assert_eq!(answer.status, 201, "{what}: {}", answer.body);
        answer.body["data"]["id"].as_str().unwrap().to_owned()
    };

    let role = api
        .post(
            "/api/v1/auth/roles",
            Some(token),
            json!({"name": "editor", "description": "Reads the user list.", "permissions": ["auth.users.read"]}),
        )
        .await;
    let role = format!("/api/v1/auth/roles/{}", created(role, "role"));
    paths.push(role.clone());

    let file = api.upload_file(token, "sample.bin", CONTENT).await;
    paths.push(format!("/api/v1/files/{file}"));

    // Event có ở mọi bản mà test không bao giờ gây ra: endpoint không nhận lần gửi nào trong lúc test.
    let webhook = api
        .post(
            "/api/v1/webhooks",
            Some(token),
            json!({"url": "https://example.com/hook", "events": ["auth.user_deleted"]}),
        )
        .await;
    paths.push(format!("/api/v1/webhooks/{}", created(webhook, "webhook")));

    // Module `organizations`: một loại nút và một nút dưới nút gốc của khách.
    let kind = api
        .post(
            "/api/v1/organizations/unit-types",
            Some(token),
            json!({"code": "store", "name": "Store"}),
        )
        .await;
    assert_eq!(kind.status, 201, "unit type: {}", kind.body);
    let units = api.get("/api/v1/organizations/units", token).await;
    assert_eq!(units.status, 200, "units: {}", units.body);
    let root = units.body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["unit_type"] == "tenant")
        .unwrap_or_else(|| panic!("the tenant's root unit: {}", units.body))["id"]
        .clone();
    let unit = api
        .post(
            "/api/v1/organizations/units",
            Some(token),
            json!({"parent_id": root, "unit_type": "store", "name": "Store 1", "code": "s1"}),
        )
        .await;
    paths.push(format!("/api/v1/organizations/units/{}", created(unit, "unit")));
    Sample { paths, role, file }
}

/// Đường dẫn database trên máy (SQLite: file trong `directory`, đọc ghi, không tạo mới).
fn on_host(directory: &Path, url: &str) -> String {
    match url.strip_prefix("sqlite://") {
        Some(path) => format!(
            "sqlite://{}?mode=rw",
            directory.join(path.split('?').next().unwrap()).display()
        ),
        None => url.to_owned(),
    }
}

#[tokio::test]
async fn nang_cap_tu_ban_phat_hanh_truoc_giu_nguyen_du_lieu() {
    let Some(binary) = std::env::var_os(BINARY_VARIABLE).map(PathBuf::from) else {
        eprintln!("skipped: set {BINARY_VARIABLE} (cargo xtask upgrade-test does it)");
        return;
    };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        // SQLite: một file trong thư mục dữ liệu chung, đường dẫn tương đối như mặc định của
        // chương trình. Postgres: database trống của test.
        let database_url = match test.backend() {
            DatabaseBackend::Sqlite => "sqlite://data/autoxide.sqlite".to_owned(),
            DatabaseBackend::Postgres => test.url().to_owned(),
        };
        let host_url = on_host(directory.path(), &database_url);
        let port = free_port();
        let environment = environment(&database_url, port);
        let api = Api::new(port);

        // --- bản cũ ---
        let version = old_release(&binary, directory.path(), &environment, &["--version"], None);
        assert!(version.status.success(), "{}", text(&version));
        let old_version = parse_version(String::from_utf8_lossy(&version.stdout).trim());
        let old_environment = environment.clone();
        let migrated =
            old_release(&binary, directory.path(), &old_environment, &["migrate", "up"], None);
        assert!(migrated.status.success(), "old `migrate up`: {}", text(&migrated));
        let user = old_release(
            &binary,
            directory.path(),
            &old_environment,
            &["user", "create", "--email", EMAIL, "--name", "Admin", "--admin", "--password-stdin"],
            Some(PASSWORD),
        );
        assert!(user.status.success(), "old `user create`: {}", text(&user));
        let old_server = OldServer::start(&binary, directory.path(), &old_environment);
        api.wait_ready(|| old_server.logs()).await;

        let (access, refresh) = api.login().await;
        let old_requires_mfa = old_requires_admin_mfa(old_version);
        if old_requires_mfa {
            api.turn_on_totp(&access).await;
        }
        let key = api
            .post(
                "/api/v1/auth/api-keys",
                Some(&access),
                json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": PASSWORD}),
            )
            .await;
        assert_eq!(key.status, 201, "api key: {}", key.body);
        let api_key = key.body["data"]["key"].as_str().unwrap().to_owned();
        let mut sample = write_sample(&api, &access).await;
        let scim = scim::Provisioned::write(&api, &access, old_version).await;
        sample.paths.extend(scim.iter().flat_map(scim::Provisioned::paths));
        let paths = &sample.paths;
        let mut before = Vec::new();
        for path in paths {
            let answer = api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path}: {}", answer.body);
            before.push(answer.body);
        }

        old_server.stop().await;

        // --- bảng của module binary hiện tại không có ---
        // Bản cũ có thể còn module bản này đã bỏ (bảng của chúng nằm lại trong database); thêm một module "đã bỏ" tự
        // tạo để kịch bản luôn có dữ liệu. Binary hiện tại không biết chúng: để nguyên từ `upgrade` tới `rollback`.
        execute(
            &host_url,
            &[
                "CREATE TABLE retired_items (id VARCHAR(36) PRIMARY KEY, name VARCHAR(100) NOT NULL)",
                "INSERT INTO retired_items (id, name) VALUES ('01890000-0000-7000-8000-000000000001', 'kept')",
                "CREATE TABLE retired_migrations (name VARCHAR(100) PRIMARY KEY)",
                "INSERT INTO retired_migrations (name) VALUES ('m0001_create_items')",
            ],
        )
        .await;
        let modules = current_modules(directory.path(), &environment);
        let known: Vec<String> =
            modules.iter().map(|module| module["name"].as_str().unwrap().to_owned()).collect();
        let leftovers = leftover_tables(&host_url, &known).await;
        eprintln!("{} table(s) of modules the current binary does not have", leftovers.len());
        for table in RETIRED {
            assert!(
                leftovers.iter().any(|(name, count)| name == table && *count == Some(1)),
                "{table} is a leftover table with one row: {leftovers:?}"
            );
        }

        // --- backup trước khi nâng ---
        // Binary mới backup database còn ở bản cũ: không đòi migrate trước, giữ đúng schema nguồn. Bản cũ phải
        // restore được bản backup đó vào một database trống — đường quay về khi nâng cấp hỏng.
        // Bảng có dữ liệu của module đã bỏ không chép được (không có migration dựng lại): mặc định `backup` dừng, kể
        // tên bảng và cách đi tiếp; người nâng cấp chọn `--leave-out-unowned` (bảng vẫn nằm nguyên trong database
        // nguồn, `backup.json` ghi nó bị bỏ lại).
        let refused = current(directory.path(), &environment, &["backup", "data/refused"]);
        assert!(!refused.status.success(), "new `backup` must stop on unowned tables: {}", text(&refused));
        let refusal = text(&refused);
        assert!(
            refusal.contains("retired_items (1 rows)") && refusal.contains("--leave-out-unowned"),
            "the refusal names the table and the way on: {refusal}"
        );
        assert!(!directory.path().join("data/refused/backup.json").exists(), "a refused backup is no backup");
        let backup = current(
            directory.path(),
            &environment,
            &["backup", "data/before-upgrade", "--leave-out-unowned"],
        );
        assert!(backup.status.success(), "new `backup` before migrating: {}", text(&backup));
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("data/before-upgrade/backup.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            manifest["left_out"],
            json!([{"table": "retired_items", "rows": 1}]),
            "the backup lists the table it left out"
        );
        let restored_url = match test.backend() {
            DatabaseBackend::Sqlite => "sqlite://data/restored.sqlite?mode=rwc".to_owned(),
            DatabaseBackend::Postgres => test.extra_database().await.unwrap(),
        };
        let mut restore_environment: Vec<(String, String)> = old_environment
            .iter()
            .filter(|(key, _)| key != "DATABASE_URL" && key != "AUTOXIDE_FILES_DIR")
            .cloned()
            .collect();
        restore_environment.push(("DATABASE_URL".to_owned(), restored_url.clone()));
        restore_environment.push(("AUTOXIDE_FILES_DIR".to_owned(), "data/restored-files".to_owned()));
        let restored = old_release(
            &binary,
            directory.path(),
            &restore_environment,
            &["restore", "data/before-upgrade"],
            None,
        );
        assert!(restored.status.success(), "old `restore` of the new binary's backup: {}", text(&restored));
        // Dữ liệu thật có mặt sau restore, không chỉ mã thoát: cùng số dòng ở các bảng của dữ liệu mẫu.
        for table in ["auth_user", "auth_role", "files_file", "webhooks_endpoint"] {
            let source = rows(&host_url, table).await;
            let copy = rows(&on_host(directory.path(), &restored_url), table).await;
            assert_eq!(copy, source, "`{table}` after the old release restored the backup");
            assert!(source.is_some_and(|count| count > 0), "`{table}` has no rows to compare");
        }

        // --- bản hiện tại, cùng database ---
        // Nâng bằng `autoxide upgrade` với một lựa chọn module bỏ sót `webhooks`. `--no-backup`: bản sao
        // lưu đã làm ở trên.
        let selected: Vec<&str> = modules
            .iter()
            .filter(|module| module["enabled"] == true && module["name"] != "webhooks")
            .map(|module| module["name"].as_str().unwrap())
            .collect();
        let left_out = with_modules(&environment, &selected.join(","));
        let upgraded = current(directory.path(), &left_out, &["upgrade", "--no-backup", "--json"]);
        assert!(upgraded.status.success(), "new `upgrade`: {}", text(&upgraded));
        let upgraded: Value = serde_json::from_slice(&upgraded.stdout).unwrap();
        assert!(matches!(upgraded["outcome"].as_str(), Some("done" | "up_to_date")), "{upgraded}");
        let setting = assert_unselected_module_blocks(directory.path(), &environment, &left_out);
        // Như người nâng cấp: thêm đúng dòng `doctor` đưa rồi chạy tiếp, `doctor` xanh.
        let environment = with_modules(&environment, &setting);
        for arguments in [&["migrate", "up"][..], &["doctor"]] {
            let output = current(directory.path(), &environment, arguments);
            assert!(output.status.success(), "new `{}`: {}", arguments.join(" "), text(&output));
        }
        let server = Server(
            Command::new(env!("CARGO_BIN_EXE_autoxide"))
                .arg("serve")
                .current_dir(directory.path())
                .env_clear()
                .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        api.wait_ready(|| "the current `serve` did not answer /health/ready".to_owned()).await;

        // Token do bản cũ cấp vẫn dùng được ở bản mới (ngay, hay sau một lần refresh: `tokens`).
        let (access, refresh) = tokens_after_upgrade(&api, old_version, &access, &refresh).await;
        // Bản cũ chưa có quy định "role `admin` đòi MFA" (`auth/m0011`): quản trị viên chưa bật thì chưa có quyền, bật
        // xong thì token đó dùng lại được ngay.
        if !old_requires_mfa {
            assert_mfa_enrollment_required(&api, &access).await;
            api.turn_on_totp(&access).await;
        }

        // Mọi bản ghi đọc lại được, cùng trường, cùng giá trị.
        let mut problems = Vec::new();
        for (path, old) in paths.iter().zip(&before) {
            let answer = api.get(path, &access).await;
            if answer.status == 200 {
                contained(old, &answer.body, path, &mut problems);
            } else {
                problems.push(format!("{path}: answered {} after the upgrade: {}", answer.status, answer.body));
            }
        }
        assert!(problems.is_empty(), "{} difference(s):\n{}", problems.len(), problems.join("\n"));
        if let Some(scim) = &scim {
            scim.assert_gone(&api, &access).await;
        }
        // Nội dung file bản cũ lưu (thư mục dữ liệu chung) tải về được, đúng từng byte.
        assert_eq!(api.download(&sample.file, &access).await, (200, CONTENT.to_vec()), "the old file");
        // Mọi role đọc được, kể cả `admin` dựng sẵn của bản cũ.
        let roles = api.get("/api/v1/auth/roles", &access).await;
        assert_eq!(roles.status, 200, "roles after the upgrade: {}", roles.body);

        // Phiên mở ở bản cũ còn refresh được (refresh token cũ, hay bản `tokens_after_upgrade` vừa đổi ra từ nó); API key
        // và mật khẩu cũ còn dùng được.
        let refreshed = api.post("/api/v1/auth/refresh", None, json!({"refresh_token": refresh})).await;
        assert_eq!(refreshed.status, 200, "refresh token of the old session: {}", refreshed.body);
        let listed = api.get("/api/v1/auth/users", &api_key).await;
        assert_eq!(listed.status, 200, "old API key: {}", listed.body);
        // Phiên mở ở bản mới: sau khi lùi bản, bản cũ phải nhận nó (`assert_old_release_keeps_session`).
        let (access, new_refresh) = api.login().await;
        let new_access = access.clone();

        // Vài lệnh ghi trên dữ liệu cũ và mới.
        let read = api.get(&sample.role, &access).await;
        let etag = read.etag.unwrap();
        let edited = api
            .call(
                "PUT",
                &sample.role,
                Some(&access),
                &[("if-match", &etag)],
                Some(Body::Json(json!({"name": "editor", "description": "Changed after the upgrade.",
                                       "permissions": ["auth.users.read"]}))),
            )
            .await;
        assert_eq!(edited.status, 200, "edit: {}", edited.body);
        assert_eq!(edited.body["data"]["description"], "Changed after the upgrade.");
        api.upload_file(&access, "after.bin", CONTENT).await;
        let role = api
            .post("/api/v1/auth/roles", Some(&access), json!({"name": "reviewer", "permissions": ["auth.users.read"]}))
            .await;
        assert_eq!(role.status, 201, "role: {}", role.body);
        drop(server);

        // Lệnh `task` khởi động mọi module trên database đã nâng rồi chạy lệnh bảo trì của một module (không đổi gì;
        // chưa cấu hình nơi lưu checkpoint thì nó chỉ báo vậy).
        let task = current(directory.path(), &environment, &["task", "audit.verify_anchors"]);
        assert!(task.status.success(), "new `task audit.verify_anchors`: {}", text(&task));
        assert_leftovers_untouched(&host_url, &known, &leftovers, "after the upgrade").await;

        // --- lùi về bản cũ ---
        // Binary mới gỡ migration mà bản cũ không có; bản cũ phải khởi động lại trên đúng database đó và đọc lại dữ
        // liệu đã ghi trước khi nâng.
        let old = format!("{}.{}.{}", old_version.0, old_version.1, old_version.2);
        let rollback = current(
            directory.path(),
            &environment,
            &["rollback", "--to", &old, "--yes", "--accept-data-loss"],
        );
        assert!(rollback.status.success(), "new `rollback --to {old}`: {}", text(&rollback));
        assert_leftovers_untouched(&host_url, &known, &leftovers, "after the rollback").await;
        let old_server = OldServer::start(&binary, directory.path(), &old_environment);
        api.wait_ready(|| old_server.logs()).await;
        // Người dùng đăng nhập ở bản mới không bị đăng xuất vì lùi bản.
        assert_old_release_keeps_session(&api, old_version, &new_access, &new_refresh).await;
        let (access, _) = api.login().await;
        // Cùng nội dung như trước khi nâng; trừ role bản mới đã sửa (lùi bản không lùi dữ liệu): nó mang mô tả mới.
        let mut problems = Vec::new();
        for (path, old) in paths.iter().zip(&before) {
            let answer = api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path} after the rollback: {}", answer.body);
            if *path == sample.role {
                assert_eq!(answer.body["data"]["description"], "Changed after the upgrade.", "{path}");
            } else {
                contained(old, &answer.body, path, &mut problems);
            }
        }
        assert!(problems.is_empty(), "{} difference(s) after the rollback:\n{}", problems.len(), problems.join("\n"));
        assert_eq!(api.download(&sample.file, &access).await, (200, CONTENT.to_vec()), "the file after the rollback");
        if let Some(scim) = &scim {
            scim.assert_empty_after_rollback(&api, &access).await;
        }
        drop(old_server);
    })
    .await
    .unwrap();
}
