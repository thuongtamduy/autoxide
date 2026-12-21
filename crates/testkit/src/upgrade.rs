//! Upgrade test of one module: a database in the shape of a released version, rows written in that shape, the
//! newer migrations applied over them, then reverted and applied again ([`TestDatabase::run_upgrade`]).

use autoxide_kernel::database::Database;
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::module::Modules;

use crate::{TestDatabase, TestDatabaseError};

impl TestDatabase {
    /// Checks that the migrations `module` added since a released version keep the data of that version, on a
    /// fresh database (SQLite or Postgres, like [`run`](Self::run)):
    ///
    /// 1. migrates the kernel fully and `module` only up to `released`: the names of its migrations (and data
    ///    upgrades, kernel helper upgrades `h…`) that the released version applied, e.g. every entry of
    ///    `<module>/…` in the release table of that version;
    /// 2. runs `seed`, which writes rows in the released shape (hand-written SQL, or records declaring only the
    ///    columns of that version) and returns whatever `check` needs (ids…);
    /// 3. applies every newer migration, then runs `check`;
    /// 4. reverts the newer migrations the way `autoxide rollback --to <released version>` does (newest first),
    ///    applies them again and runs `check` a second time: `down` must work on real data and `up` must run
    ///    again. Returns what the second `check` returned.
    ///
    /// `check` therefore runs twice on the same data: keep it read-only. A name in `released` that `module` does
    /// not declare, or a `released` that lists every migration (nothing to upgrade), is an error, as is any
    /// failing migration.
    ///
    /// ```no_run
    /// # use autoxide_kernel::database::Database;
    /// # async fn example(module: impl autoxide_kernel::module::Module + 'static) {
    /// use autoxide_testkit::TestDatabase;
    ///
    /// TestDatabase::run_upgrade(
    ///     module,
    ///     &["m0001_create_notes"],
    ///     async |database: &Database| { /* insert rows in the m0001 shape */ },
    ///     async |database: &Database, (): &()| { /* read them back through the current code */ },
    /// )
    /// .await
    /// .unwrap();
    /// # }
    /// ```
    //
    // Nhận module (không nhận `ModuleMigrations`) để lấy đủ những gì binary thật chạy: upgrade dữ liệu, lý do xuyên
    // khách module khai, và migration của kernel (bảng giữ khoá gốc mà upgrade dữ liệu cần).
    pub async fn run_upgrade<S, R>(
        module: impl Module + 'static,
        released: &[&str],
        seed: impl AsyncFnOnce(&Database) -> S,
        check: impl AsyncFn(&Database, &S) -> R,
    ) -> Result<R, TestDatabaseError> {
        // `run` trả `Result<Result<R, …>, …>`: lớp ngoài là lỗi dựng / xoá database, lớp trong là lỗi của lần nâng.
        Self::run(async |test| upgrade(test, Box::new(module), released, seed, check).await).await?
    }
}

async fn upgrade<S, R>(
    test: &TestDatabase,
    module: Box<dyn Module>,
    released: &[&str],
    seed: impl AsyncFnOnce(&Database) -> S,
    check: impl AsyncFn(&Database, &S) -> R,
) -> Result<R, TestDatabaseError> {
    let name = module.manifest().name();
    let modules = Modules::new(vec![module]).map_err(|error| fail("modules", error))?;
    let migrator = modules.migrator().map_err(|error| fail("migrations", error))?;
    let own = own_names(&migrator, name);
    validate(name, &own, released)?;
    // Module khác (kernel) nâng hết; module được thử chỉ tới bản đã phát hành.
    let in_released =
        |module: &str, migration: &str| module != name || released.contains(&migration);

    let database = test.connect().await?;
    migrator.up_where(&database, &in_released).await.map_err(|error| fail("released", error))?;
    let seeded = seed(&database).await;
    migrator.up(&database).await.map_err(|error| fail("upgrade", error))?;
    check(&database, &seeded).await;

    // Lùi như `autoxide rollback --to <bản đã phát hành>`. Bước `h…` là của kernel nên `rollback` hỏi với tên module
    // kernel: giữ trừ bước `h…` của module này mà bản đã phát hành chưa có.
    let keep = |module: &str, migration: &str| {
        if module == name {
            released.contains(&migration)
        } else {
            !(is_helper_upgrade(migration)
                && own.iter().any(|own| own == migration)
                && !released.contains(&migration))
        }
    };
    crate::host_bridge::rollback(&migrator, &database, &keep)
        .await
        .map_err(|error| fail("rollback", error))?;
    let status = migrator.status(&database).await.map_err(|error| fail("rollback", error))?;
    let mut left: Vec<&str> = status
        .iter()
        .filter(|state| state.module == name && state.applied)
        .map(|state| state.name.as_str())
        .collect();
    let mut expected = released.to_vec();
    left.sort_unstable();
    expected.sort_unstable();
    if left != expected {
        return Err(TestDatabaseError(format!(
            "rollback: module `{name}` should be back at {expected:?}, but these are applied: {left:?}"
        )));
    }
    migrator.up(&database).await.map_err(|error| fail("upgrade after rollback", error))?;
    let result = check(&database, &seeded).await;
    database.close().await?;
    Ok(result)
}

/// Every migration, helper upgrade and data upgrade of module `module`, in run order.
fn own_names(migrator: &Migrator, module: &str) -> Vec<String> {
    let prefix = format!("{module}/");
    migrator
        .names()
        .iter()
        .filter_map(|name| name.strip_prefix(&prefix))
        .map(str::to_owned)
        .collect()
}

fn validate(module: &str, own: &[String], released: &[&str]) -> Result<(), TestDatabaseError> {
    let unknown: Vec<&str> =
        released.iter().copied().filter(|name| !own.iter().any(|own| own == name)).collect();
    if !unknown.is_empty() {
        return Err(TestDatabaseError(format!(
            "`released` names migrations module `{module}` does not declare: {}; it declares: {}",
            unknown.join(", "),
            if own.is_empty() { "(none)".to_owned() } else { own.join(", ") }
        )));
    }
    if own.iter().all(|name| released.contains(&name.as_str())) {
        return Err(TestDatabaseError(format!(
            "`released` lists every migration of module `{module}`: there is nothing to upgrade"
        )));
    }
    Ok(())
}

/// Kernel helper upgrades are named `h` + digit (`h0001_…`); module migrations may not use that shape.
fn is_helper_upgrade(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next() == Some('h') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

fn fail(step: &str, error: impl std::fmt::Display) -> TestDatabaseError {
    TestDatabaseError(format!("upgrade test, {step}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_la_hay_khong_con_gi_de_nang_bi_tu_choi() {
        let own = ["m0001_a".to_owned(), "h0001_jobs".to_owned(), "m0002_b".to_owned()];
        let message = validate("demo", &own, &["m0001_a", "m0003_c"]).unwrap_err().to_string();
        assert!(message.contains("m0003_c") && message.contains("m0002_b"), "{message}");
        let message =
            validate("demo", &own, &["m0001_a", "h0001_jobs", "m0002_b"]).unwrap_err().to_string();
        assert!(message.contains("nothing to upgrade"), "{message}");
        assert!(validate("demo", &own, &["m0001_a"]).is_ok());
        assert!(validate("demo", &own, &[]).is_ok());
    }

    #[test]
    fn nhan_ra_buoc_cua_kernel() {
        assert!(is_helper_upgrade("h0003_jobs_hidden"));
        assert!(
            !is_helper_upgrade("m0001_hidden")
                && !is_helper_upgrade("hx")
                && !is_helper_upgrade("")
        );
    }
}
