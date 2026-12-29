//! Bản 0.9 dời và gộp được khách, bản này thì không. Binary 0.9 thật tạo ra từng thứ còn dở; `autoxide upgrade` phải dừng, nêu đúng lệnh,
//! không đổi gì để bản 0.9 còn làm nốt; làm nốt xong thì nâng được, và khách đã gộp chỉ còn chờ xoá hẳn.

use super::matrix::{SECRET_KEY, database_url, environments, previous_binary, upgrade};
use super::*;

/// `tenant list` của `run`: dòng của khách `slug`.
fn line_of(list: &str, slug: &str) -> String {
    let found = list.lines().find(|line| line.split_whitespace().nth(1) == Some(slug));
    found.unwrap_or_else(|| panic!("no tenant `{slug}` in: {list}")).to_owned()
}

#[tokio::test]
async fn luot_doi_hay_gop_khach_cua_ban_0_9() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        let database_url = database_url(test);
        let placement_url = match test.backend() {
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
            environments(&binary, directory.path(), &database_url, port, &extra);
        if old_version >= (0, 10, 0) {
            eprintln!("skipped: the old release does not move or merge tenants either");
            return;
        }
        let old = |arguments: &[&str]| {
            let output = old_release(&binary, directory.path(), &old_environment, arguments, None);
            assert!(output.status.success(), "old `{}`: {}", arguments.join(" "), text(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let refused = |named: &str| {
            let backup = ["upgrade", "--no-backup"];
            let output = current(directory.path(), &new_environment, &backup);
            assert!(!output.status.success(), "it must stop: {}", text(&output));
            let said = text(&output);
            assert!(said.contains(named), "`{named}` in: {said}");
            assert!(said.contains("Nothing was changed"), "{said}");
            // Bản 0.9 vẫn dùng được database.
            old(&["migrate", "status", "--all"])
        };

        old(&["migrate", "up", "--all"]);
        old(&["placement", "add", "p1", "--url", &placement_url]);
        old(&["migrate", "up", "--all"]);
        old(&["tenant", "create", "--slug", "shop", "--name", "Shop"]);
        old(&["tenant", "create", "--slug", "north", "--name", "North", "--placement", "p1"]);

        // Bản sao còn lại sau một lượt dời đã xong.
        old(&["tenant", "move", "shop", "--to", "p1", "--keep-source"]);
        refused("tenant purge-copy shop --placement main");

        // Tiến trình dừng giữa lúc đã chuyển và lúc dọn nguồn.
        let on_disk = on_host(directory.path(), &database_url);
        let stopped = "UPDATE kernel_tenant_moves SET state = 'switched', finished_at = NULL";
        execute(&on_disk, &[stopped]).await;
        refused("tenant move shop --to p1");
        old(&["tenant", "move", "shop", "--to", "p1"]);
        old(&["tenant", "purge-copy", "shop", "--placement", "main"]);

        // Gộp `north` vào `shop`: hai khách phải ở hai database.
        old(&["tenant", "move", "shop", "--to", "main"]);
        // Hai khách cùng có role `admin`: 0.9 đòi đổi tên một bên trước.
        let on_p1 = on_host(directory.path(), &placement_url);
        execute(&on_p1, &["UPDATE auth_role SET name = 'north-admin' WHERE name = 'admin'"]).await;
        let shop = line_of(&old(&["tenant", "list"]), "shop");
        let root = shop.split_whitespace().next().unwrap();
        // Lượt gộp chờ event của hai khách được giao hết: việc của máy chủ đang chạy.
        let server = OldServer::start(&binary, directory.path(), &old_environment);
        Api::new(port).wait_ready(|| server.logs()).await;
        old(&[
            "tenant",
            "merge",
            "north",
            "--into",
            "shop",
            "--under-org",
            root,
            "--reason",
            "test",
        ]);
        assert!(line_of(&old(&["tenant", "list"]), "north").contains("  merged  "));
        server.stop().await;

        upgrade(directory.path(), &new_environment, &["--backup-dir", "data/upgrade-backup"]);
        let list = current(directory.path(), &new_environment, &["tenant", "list"]);
        assert!(list.status.success(), "{}", text(&list));
        let list = String::from_utf8_lossy(&list.stdout).into_owned();
        assert!(line_of(&list, "north").contains("  abandoned  "), "{list}");
        assert!(line_of(&list, "shop").contains("  active  "), "{list}");
        let resumed = current(directory.path(), &new_environment, &["tenant", "resume", "north"]);
        assert!(!resumed.status.success(), "a merged tenant stays closed: {}", text(&resumed));
        for table in ["kernel_tenant_moves", "kernel_relocations", "kernel_relocation_merges"] {
            assert_eq!(rows(&on_disk, table).await, None, "`{table}` is gone");
        }
    })
    .await
    .unwrap();
}
