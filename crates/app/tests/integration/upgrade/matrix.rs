//! Ma trận nâng cấp của CI: các kịch bản chỉ hứa cho MỘT bước nâng, nên chỉ
//! chạy khi binary cũ là bản phát hành ngay trước (`TEST_UPGRADE_PREVIOUS=true`, `cargo xtask upgrade-test` đặt):
//!
//! - bản cũ đang chạy trong lúc `autoxide upgrade` nâng database (migration mở rộng), rồi bản cũ và bản mới cùng phục
//!   vụ một lúc, mỗi bên đọc được thứ bên kia ghi. Bản cũ trước `ROLLING_FROM` thì phải dừng trước khi nâng;
//! - nhiều khách trong một database: `upgrade` (có sao lưu), rồi `rollback --to`, bản cũ chạy lại được và khách còn đăng
//!   nhập được;
//! - khách mà chỉ bản 0.9 còn xử lý được (`super::moved_tenants`).
//!
//! Kịch bản chính (nâng, đọc lại, lùi) ở `super`, chạy cả từ bản cũ nhất còn hỗ trợ.

use super::*;

/// Khoá gốc chỉ cho test (chế độ `multi` bắt buộc có).
pub(super) const SECRET_KEY: &str =
    "dGVzdC1vbmx5LXNlY3JldC1rZXktZm9yLXVwZ3JhZGUtdGVzdHMtMDEyMzQ1Njc4OQ";

/// Bản cũ nhất chạy được cạnh bản này trên database đã nâng. Ghi chú nâng cấp của 0.10.0 đòi dừng mọi máy chủ và worker
/// 0.9 trước: migration bỏ bảng mà 0.9 đang đọc, và 0.9 chỉ thấy điều đó khi cache của nó hết hạn, nên thử chạy
/// chung thì lúc được lúc không.
const ROLLING_FROM: (u64, u64, u64) = (0, 10, 0);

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

fn role_names(answer: &Answer) -> Vec<String> {
    answer.body["data"]
        .as_array()
        .unwrap_or_else(|| panic!("a list: {}", answer.body))
        .iter()
        .filter_map(|role| role["name"].as_str().map(str::to_owned))
        .collect()
}

/// `api` (bản tên `release`) sau khi nâng: mỗi đường dẫn trong `paths` còn trả đủ thứ bản cũ đã trả ở `before`.
async fn assert_reads_back(
    api: &Api,
    access: &str,
    paths: &[String],
    before: &[Value],
    release: &str,
) {
    let mut problems = Vec::new();
    for (path, old) in paths.iter().zip(before) {
        let answer = api.get(path, access).await;
        if answer.status == 200 {
            contained(old, &answer.body, path, &mut problems);
        } else {
            problems.push(format!("{path}: answered {}: {}", answer.status, answer.body));
        }
    }
    assert!(problems.is_empty(), "{release} after the upgrade:\n{}", problems.join("\n"));
}

/// Bản cũ vẫn chạy trong lúc bản mới nâng database (kèm sao lưu), rồi hai bản cùng phục vụ: mỗi bên đọc lại dữ liệu
/// cũ, và đọc được thứ bên kia ghi sau khi nâng. Bản cũ trước `ROLLING_FROM`: dừng êm trước khi nâng như ghi chú nâng
/// cấp đòi, rồi bản mới một mình đọc đủ dữ liệu cũ, giữ phiên cũ và ghi được.
#[tokio::test]
async fn ban_cu_va_ban_moi_chay_song_song_sau_khi_nang() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        let database_url = database_url(test);
        let old_port = free_port();
        let (old_environment, new_environment, old_version) =
            environments(&binary, directory.path(), &database_url, old_port, &[]);
        let old_api = Api::new(old_port);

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
        let rolling = old_version >= ROLLING_FROM;
        let old_server = OldServer::start(&binary, directory.path(), &old_environment);
        old_api.wait_ready(|| old_server.logs()).await;
        let (access, refresh) = old_api.login().await;
        let old_requires_mfa = old_requires_admin_mfa(old_version);
        if old_requires_mfa {
            old_api.turn_on_totp(&access).await;
        }
        let paths = write_sample(&old_api, &access).await.paths;
        let mut before = Vec::new();
        for path in &paths {
            let answer = old_api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path}: {}", answer.body);
            before.push(answer.body);
        }

        // Nâng trong lúc bản cũ đang phục vụ (như bước đầu của một lần cập nhật cuốn chiếu), khi hai bản chạy chung được.
        let old_server = if rolling {
            Some(old_server)
        } else {
            old_server.stop().await;
            None
        };
        upgrade(directory.path(), &new_environment, &["--backup-dir", "data/upgrade-backup"]);

        // Bản cũ chưa có quy định "role `admin` đòi MFA" (`auth/m0011`) nhưng đã tôn trọng `requires_mfa` của role: ngay
        // sau khi nâng, bản cũ cũng từ chối quản trị viên chưa bật MFA (chặt hơn, đúng ý).
        if rolling && !old_requires_mfa {
            assert_mfa_enrollment_required(&old_api, &access).await;
        }

        // Bản mới chạy cùng lúc, trên port khác.
        let new_port = free_port();
        let mut new_environment = new_environment.clone();
        new_environment.retain(|(key, _)| key != "AUTOXIDE_HTTP_ADDRESS");
        new_environment.push(("AUTOXIDE_HTTP_ADDRESS".to_owned(), format!("127.0.0.1:{new_port}")));
        let new_api = Api::new(new_port);
        let server = serve(directory.path(), &new_environment, &new_api).await;
        // Bản mới nhận phiên bản cũ mở (access token cũ, hay cặp token đổi từ refresh token cũ: `tokens_after_upgrade`);
        // quản trị viên chưa bật TOTP thì bật qua bản mới (như người thật sau khi nâng). Bản cũ vẫn dùng access token nó
        // cấp: refresh giữ nguyên phiên, nên token đó chưa bị thu hồi.
        let old_access = access;
        let (access, new_refresh) =
            tokens_after_upgrade(&new_api, old_version, &old_access, &refresh).await;
        if !old_requires_mfa {
            new_api.turn_on_totp(&access).await;
        }

        // Bản cũ vẫn đọc và ghi được trên database đã nâng (migration mở rộng không phá bản đang chạy).
        if rolling {
            assert_reads_back(&old_api, &old_access, &paths, &before, "old release").await;
            let from_old = old_api
                .post(
                    "/api/v1/auth/roles",
                    Some(&old_access),
                    json!({"name": "from-old", "permissions": ["auth.users.read"]}),
                )
                .await;
            assert_eq!(from_old.status, 201, "old release writes: {}", from_old.body);
        }

        assert_reads_back(&new_api, &access, &paths, &before, "new release").await;
        let listed = new_api.get("/api/v1/auth/roles", &access).await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        let from_old = role_names(&listed).iter().any(|name| name == "from-old");
        assert_eq!(from_old, rolling, "{}", listed.body);
        let from_new = new_api
            .post(
                "/api/v1/auth/roles",
                Some(&access),
                json!({"name": "from-new", "permissions": ["auth.users.read"]}),
            )
            .await;
        assert_eq!(from_new.status, 201, "{}", from_new.body);
        if rolling {
            let id = from_new.body["data"]["id"].as_str().unwrap();
            let seen = old_api.get(&format!("/api/v1/auth/roles/{id}"), &old_access).await;
            assert_eq!(
                seen.status, 200,
                "the old release reads what the new one wrote: {}",
                seen.body
            );
            // Cập nhật cuốn chiếu: request của người dùng đã sang bản mới có thể rơi lại vào bản cũ; phiên vẫn đi tiếp. Cặp
            // token đổi ở bản mới (không đăng nhập: TOTP có thể đã bật ở bản cũ), để chắc là token bản mới cấp, kể cả khi
            // `tokens_after_upgrade` trả lại cặp cũ.
            let (new_access, new_refresh) =
                tokens::refreshed(&new_api, &new_refresh, "on the new release").await;
            assert_old_release_keeps_session(&old_api, old_version, &new_access, &new_refresh)
                .await;
        }
        drop(server);
        drop(old_server);
    })
    .await
    .unwrap();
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
