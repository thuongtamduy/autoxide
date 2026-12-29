//! Ma trận nâng cấp của CI: các kịch bản chỉ hứa cho MỘT bước nâng, nên chỉ
//! chạy khi binary cũ là bản phát hành ngay trước (`TEST_UPGRADE_PREVIOUS=true`, `cargo xtask upgrade-test` đặt):
//!
//! - nhiều khách trong một database: `upgrade` (có sao lưu), rồi `rollback --to`, bản cũ chạy lại được và khách còn đăng
//!   nhập được;
//! - khách mà chỉ bản 0.9 còn xử lý được (`super::moved_tenants`).
//!
//! Kịch bản chính (nâng, đọc lại, lùi) ở `super`, chạy cả từ bản cũ nhất còn hỗ trợ.

use super::*;

/// Khoá gốc chỉ cho test (chế độ `multi` bắt buộc có).
pub(super) const SECRET_KEY: &str =
    "dGVzdC1vbmx5LXNlY3JldC1rZXktZm9yLXVwZ3JhZGUtdGVzdHMtMDEyMzQ1Njc4OQ";

/// Binary của bản trước; `None` (test in "skipped" rồi qua) khi chưa đặt binary hay nó không phải bản ngay trước.
pub(super) fn previous_binary() -> Option<PathBuf> {
    let Some(binary) = std::env::var_os(BINARY_VARIABLE).map(PathBuf::from) else {
        eprintln!("skipped: set {BINARY_VARIABLE} (cargo xtask upgrade-test does it)");
        return None;
    };
    if std::env::var("TEST_UPGRADE_PREVIOUS").as_deref() != Ok("true") {
        eprintln!("skipped: this scenario is promised from the previous release only");
        return None;
    }
    Some(binary)
}

pub(super) type Variables = Vec<(String, String)>;

/// Cấu hình của bản cũ và của bản mới (cùng database; module mặc định `official` ở cả hai bản: module mẫu thuộc nó).
pub(super) fn environments(
    binary: &Path,
    directory: &Path,
    database_url: &str,
    port: u16,
    extra: &[(&str, &str)],
) -> (Variables, Variables, (u64, u64, u64)) {
    let mut base = environment(database_url, port);
    base.extend(extra.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())));
    let version = old_release(binary, directory, &base, &["--version"], None);
    assert!(version.status.success(), "{}", text(&version));
    let old_version = parse_version(String::from_utf8_lossy(&version.stdout).trim());
    let old = base.clone();
    let mut new = base;
    // Không hỏi GitHub trong test.
    new.push(("AUTOXIDE_UPDATE_CHECK".to_owned(), "false".to_owned()));
    (old, new, old_version)
}

/// Địa chỉ database của test: SQLite là file trong thư mục dữ liệu chung (hai bản cùng thấy).
pub(super) fn database_url(test: &TestDatabase) -> String {
    match test.backend() {
        DatabaseBackend::Sqlite => "sqlite://data/autoxide.sqlite".to_owned(),
        DatabaseBackend::Postgres => test.url().to_owned(),
    }
}

/// `upgrade --json` của bản mới; trả báo cáo, đòi `done` hay `up_to_date` (giữa hai bản có thể không có migration).
pub(super) fn upgrade(directory: &Path, environment: &[(String, String)], extra: &[&str]) -> Value {
    let mut arguments = vec!["upgrade", "--json"];
    arguments.extend_from_slice(extra);
    let output = current(directory, environment, &arguments);
    assert!(output.status.success(), "new `upgrade`: {}", text(&output));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(matches!(report["outcome"].as_str(), Some("done" | "up_to_date")), "{report}");
    report
}

/// Đăng nhập [`EMAIL`] ở khách `tenant`: nâng hay lùi bản xong thì tài khoản của khách vẫn còn và vẫn thuộc khách đó.
pub(super) async fn assert_signs_in(api: &Api, tenant: &str, when: &str) {
    let body = json!({"email": EMAIL, "password": PASSWORD});
    let headers = [("autoxide-tenant", tenant)];
    let login =
        api.call("POST", "/api/v1/auth/login", None, &headers, Some(Body::Json(body))).await;
    assert_eq!(login.status, 200, "sign in to `{tenant}` {when}: {}", login.body);
}

/// `serve` của bản hiện tại, tới khi sẵn sàng.
pub(super) async fn serve(directory: &Path, environment: &[(String, String)], api: &Api) -> Server {
    let server = Server(
        Command::new(env!("CARGO_BIN_EXE_autoxide"))
            .arg("serve")
            .current_dir(directory)
            .env_clear()
            .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    api.wait_ready(|| "the current `serve` did not answer /health/ready".to_owned()).await;
    server
}

/// Nhiều khách, mọi khách ở một database: `upgrade` sao lưu rồi nâng, `rollback --to` lùi, bản cũ chạy lại được. Ở cả ba
/// chặng, tài khoản của khách còn đăng nhập được.
#[tokio::test]
async fn nhieu_khach_nang_roi_lui() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        let extra = [("AUTOXIDE_TENANCY_MODE", "multi"), ("AUTOXIDE_SECRET_KEY", SECRET_KEY)];
        let port = free_port();
        let (old_environment, new_environment, old_version) =
            environments(&binary, directory.path(), &database_url(test), port, &extra);
        let api = Api::new(port);
        let old = |arguments: &[&str], input: Option<&str>| {
            let output = old_release(&binary, directory.path(), &old_environment, arguments, input);
            assert!(output.status.success(), "old `{}`: {}", arguments.join(" "), text(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        old(&["migrate", "up"], None);
        old(&["tenant", "create", "--slug", "shop", "--name", "Shop"], None);
        let user = ["user", "create", "--tenant", "shop", "--email", EMAIL, "--name", "Owner"];
        old(&[&user[..], &["--password-stdin"]].concat(), Some(PASSWORD));

        let report =
            upgrade(directory.path(), &new_environment, &["--backup-dir", "data/upgrade-backup"]);
        assert_eq!(report["applied"], report["pending"], "{report}");
        if report["pending"].as_u64().unwrap_or(0) > 0 {
            let manifest = directory.path().join("data/upgrade-backup/backup.json");
            assert!(manifest.is_file(), "the database is backed up before it is migrated");
        }
        let status = current(directory.path(), &new_environment, &["migrate", "status"]);
        assert!(status.status.success(), "new `migrate status`: {}", text(&status));
        let server = serve(directory.path(), &new_environment, &api).await;
        assert_signs_in(&api, "shop", "after the upgrade").await;
        drop(server);

        let version = format!("{}.{}.{}", old_version.0, old_version.1, old_version.2);
        let rollback = current(
            directory.path(),
            &new_environment,
            &["rollback", "--to", &version, "--yes", "--accept-data-loss"],
        );
        assert!(rollback.status.success(), "new `rollback --to {version}`: {}", text(&rollback));
        // Bản cũ nhận lại database: không còn migration lạ, khách vẫn đó.
        old(&["migrate", "up"], None);
        assert!(old(&["tenant", "list"], None).contains("shop"));
        let old_server = OldServer::start(&binary, directory.path(), &old_environment);
        api.wait_ready(|| old_server.logs()).await;
        assert_signs_in(&api, "shop", "after the rollback").await;
        old_server.stop().await;
    })
    .await
    .unwrap();
}
