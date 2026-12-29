//! Bản 0.9 đặt khách ở database riêng (placement), dời và gộp được khách; bản này thì không: mọi khách ở một database.
//! Binary 0.9 thật tạo ra từng thứ còn dở; `autoxide upgrade` phải dừng, nêu đúng lệnh, không đổi gì để bản 0.9 còn làm
//! nốt; làm nốt xong thì nâng được: dữ liệu của khách còn đủ, và khách đã gộp chỉ còn chờ xoá hẳn.

use super::matrix::{
    SECRET_KEY, Variables, assert_signs_in, database_url, environments, previous_binary, serve,
    upgrade,
};
use super::*;

/// `tenant list` của `run`: dòng của khách `slug`.
fn line_of(list: &str, slug: &str) -> String {
    let found = list.lines().find(|line| line.split_whitespace().nth(1) == Some(slug));
    found.unwrap_or_else(|| panic!("no tenant `{slug}` in: {list}")).to_owned()
}

/// Một bản cài 0.9 nhiều khách, với placement `p1` (một database thứ hai) đã sẵn sàng nhận khách.
struct Installation {
    binary: PathBuf,
    directory: WorkDir,
    old_environment: Variables,
    new_environment: Variables,
    api: Api,
    /// Database chính và database của `p1`, nhìn từ thư mục của test.
    main: String,
    p1: String,
}

impl Installation {
    /// `None` khi bản cũ không còn placement.
    async fn new(test: &TestDatabase, binary: PathBuf) -> Option<Self> {
        let directory = WorkDir::new();
        let main = database_url(test);
        let p1 = match test.backend() {
            DatabaseBackend::Sqlite => "sqlite://data/p1.sqlite?mode=rwc".to_owned(),
            DatabaseBackend::Postgres => test.extra_database().await.unwrap(),
        };
        let extra = [
            ("AUTOXIDE_TENANCY_MODE", "multi"),
            ("AUTOXIDE_SECRET_KEY", SECRET_KEY),
            // Lượt dời / gộp chờ đủ hai thời hạn này để request đang chạy xong.
            ("AUTOXIDE_TENANCY_CACHE_SECONDS", "1"),
            ("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "1"),
        ];
        let port = free_port();
        let (old_environment, new_environment, old_version) =
            environments(&binary, directory.path(), &main, port, &extra);
        if old_version >= (0, 10, 0) {
            eprintln!("skipped: the old release has no placements either");
            return None;
        }
        let installation = Installation {
            main: on_host(directory.path(), &main),
            p1: on_host(directory.path(), &p1),
            api: Api::new(port),
            binary,
            directory,
            old_environment,
            new_environment,
        };
        installation.old(&["migrate", "up", "--all"]);
        installation.old(&["placement", "add", "p1", "--url", &p1]);
        // Placement mới phải được migrate trước khi nhận khách (`tenant_placement_behind`).
        installation.old(&["migrate", "up", "--all"]);
        Some(installation)
    }

    /// Một lệnh của bản cũ, phải chạy được; trả thứ nó in ra.
    fn old(&self, arguments: &[&str]) -> String {
        self.old_with(arguments, None)
    }

    fn old_with(&self, arguments: &[&str], input: Option<&str>) -> String {
        let (binary, directory) = (&self.binary, self.directory.path());
        let output = old_release(binary, directory, &self.old_environment, arguments, input);
        assert!(output.status.success(), "old `{}`: {}", arguments.join(" "), text(&output));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// `upgrade` của bản mới dừng, nêu từng câu trong `named`, và bản 0.9 vẫn dùng được database.
    fn refused(&self, named: &[&str]) {
        let arguments = ["upgrade", "--no-backup"];
        let output = current(self.directory.path(), &self.new_environment, &arguments);
        assert!(!output.status.success(), "it must stop: {}", text(&output));
        let said = text(&output);
        for expected in named.iter().chain(&["Nothing was changed"]) {
            assert!(said.contains(expected), "`{expected}` in: {said}");
        }
        self.old(&["migrate", "status", "--all"]);
    }

    fn upgrade(&self) {
        let backup = ["--backup-dir", "data/upgrade-backup"];
        upgrade(self.directory.path(), &self.new_environment, &backup);
    }

    /// `tenant list` của bản mới.
    fn tenants(&self) -> String {
        let list = current(self.directory.path(), &self.new_environment, &["tenant", "list"]);
        assert!(list.status.success(), "{}", text(&list));
        String::from_utf8_lossy(&list.stdout).into_owned()
    }
}

/// Khách ở database riêng: nâng cấp dừng, nêu khách, placement và lệnh đưa nó về database chung; làm đúng lệnh đó bằng
/// bản 0.9 rồi nâng được, tài khoản của khách còn và đăng nhập được.
#[tokio::test]
async fn khach_o_database_rieng_phai_ve_database_chung_truoc() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let Some(installation) = Installation::new(test, binary).await else { return };
        let create = ["tenant", "create", "--slug", "north", "--name", "North"];
        installation.old(&[&create[..], &["--placement", "p1"]].concat());
        let user = ["user", "create", "--tenant", "north", "--email", EMAIL, "--name", "Owner"];
        installation.old_with(&[&user[..], &["--password-stdin"]].concat(), Some(PASSWORD));
        assert_eq!(rows(&installation.main, "auth_user").await, Some(0), "the data is on `p1`");

        installation.refused(&[
            "tenant `north` is in the database of placement `p1`",
            "`tenant move north --to main`",
        ]);
        assert_eq!(rows(&installation.p1, "auth_user").await, Some(1), "`p1` is untouched");

        installation.old(&["tenant", "move", "north", "--to", "main"]);
        installation.upgrade();
        let list = installation.tenants();
        assert!(line_of(&list, "north").contains("  active  "), "{list}");
        assert_eq!(rows(&installation.main, "auth_user").await, Some(1));
        let environment = &installation.new_environment;
        let server = serve(installation.directory.path(), environment, &installation.api).await;
        assert_signs_in(&installation.api, "north", "after the upgrade").await;
        drop(server);
        for table in ["kernel_placements", "kernel_migration_runs"] {
            assert_eq!(rows(&installation.main, table).await, None, "`{table}` is gone");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luot_doi_hay_gop_khach_cua_ban_0_9() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let Some(installation) = Installation::new(test, binary).await else { return };
        installation.old(&["tenant", "create", "--slug", "shop", "--name", "Shop"]);
        installation.old(&["tenant", "create", "--slug", "north", "--name", "North"]);

        // Bản sao còn lại sau một lượt dời đã xong.
        installation.old(&["tenant", "move", "shop", "--to", "p1", "--keep-source"]);
        installation.refused(&["tenant purge-copy shop --placement main"]);

        // Tiến trình dừng giữa lúc đã chuyển và lúc dọn nguồn.
        let stopped = "UPDATE kernel_tenant_moves SET state = 'switched', finished_at = NULL";
        execute(&installation.main, &[stopped]).await;
        installation.refused(&["tenant move shop --to p1"]);
        installation.old(&["tenant", "move", "shop", "--to", "p1"]);
        installation.old(&["tenant", "purge-copy", "shop", "--placement", "main"]);

        // Gộp `north` vào `shop`: hai khách phải ở hai database. Hai khách cùng có role `admin`: 0.9 đòi đổi tên một bên
        // trước.
        let rename = "UPDATE auth_role SET name = 'north-admin' WHERE name = 'admin' \
                      AND tenant_id = (SELECT id FROM kernel_tenants WHERE slug = 'north')";
        execute(&installation.main, &[rename]).await;
        let shop = line_of(&installation.old(&["tenant", "list"]), "shop");
        let root = shop.split_whitespace().next().unwrap();
        // Lượt gộp chờ event của hai khách được giao hết: việc của máy chủ đang chạy.
        let (directory, environment) =
            (installation.directory.path(), &installation.old_environment);
        let server = OldServer::start(&installation.binary, directory, environment);
        installation.api.wait_ready(|| server.logs()).await;
        let merge = ["tenant", "merge", "north", "--into", "shop", "--under-org", root];
        installation.old(&[&merge[..], &["--reason", "test"]].concat());
        assert!(line_of(&installation.old(&["tenant", "list"]), "north").contains("  merged  "));
        // Khách nhận về database chung thì mới nâng được.
        installation.old(&["tenant", "move", "shop", "--to", "main"]);
        server.stop().await;

        installation.upgrade();
        let list = installation.tenants();
        assert!(line_of(&list, "north").contains("  abandoned  "), "{list}");
        assert!(line_of(&list, "shop").contains("  active  "), "{list}");
        let resume = ["tenant", "resume", "north"];
        let resumed = current(directory, &installation.new_environment, &resume);
        assert!(!resumed.status.success(), "a merged tenant stays closed: {}", text(&resumed));
        for table in ["kernel_tenant_moves", "kernel_relocations", "kernel_relocation_merges"] {
            assert_eq!(rows(&installation.main, table).await, None, "`{table}` is gone");
        }
    })
    .await
    .unwrap();
}
