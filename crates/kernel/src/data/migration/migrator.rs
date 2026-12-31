//! Running the migrations of every module ([`Migrator`]), and its errors. Experimental: reached as
//! `autoxide_kernel::unstable::migration`; the binary drives it, module tests use it to migrate a test database.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use super::helpers::HelperUpgrade;
use super::{DataUpgrade, Migration, ModuleMigrations, Plan, UpgradeContext, history};
use crate::config::DatabaseBackend;
use crate::database::Database;
use crate::error::Error;
use crate::module::{is_identifier, module_name_problems};
use crate::secret::KeyConfig;

/// Error while declaring or running migrations.
#[derive(Debug)]
pub struct MigrationError {
    message: String,
    newer: Option<DatabaseNewer>,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for MigrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "migration: {}", self.message)
    }
}

impl std::error::Error for MigrationError {
    /// The database error that kept the migrator from finding out what it needed. `None`: the migrator itself, or the
    /// check of a migration, said no.
    //
    // Người gọi phân biệt được "`up` sẽ từ chối" với "không kiểm được" (`autoxide migrate down`).
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|source| source as &(dyn std::error::Error + 'static))
    }
}

impl MigrationError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        MigrationError { message: message.into(), newer: None, source: None }
    }

    pub(super) fn caused_by(
        mut self,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        self.source = Some(source.into());
        self
    }

    /// The database holds migrations this program does not know: a newer version of the program migrated it.
    /// Shorthand for `database_newer().is_some()`.
    pub fn is_from_newer_program(&self) -> bool {
        self.newer.is_some()
    }

    /// The database is newer than this program, and how: see [`DatabaseNewer`].
    pub fn database_newer(&self) -> Option<&DatabaseNewer> {
        self.newer.as_ref()
    }
}

/// The database was migrated by a newer version of the program: a module's history table records migrations
/// this program does not know. Not a broken migration — the fix is to run the newer program, or to go back
/// with that newer program: `autoxide rollback --to <this version>` (only it can revert its own migrations; it
/// leaves modules the release table does not track as they are) or restoring the backup taken before the
/// upgrade. [`DatabaseNewer::error`] gives the error, code `kernel.database_newer`.
//
// Kiểu riêng: trước đây lỗi này chung chuỗi với lỗi migration, nên `serve`, `doctor`, `upgrade` không
// báo được đúng cách sửa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseNewer {
    module: String,
    migrations: Vec<String>,
}

impl DatabaseNewer {
    /// The first module (in registration order) found with unknown migrations.
    pub fn module(&self) -> &str {
        &self.module
    }

    /// Names of the migrations of [`DatabaseNewer::module`] recorded in the database but unknown to this
    /// program, by name.
    pub fn migrations(&self) -> &[String] {
        &self.migrations
    }

    /// The error for a command or an API response: code `kernel.database_newer` (409), with `module`, `first`
    /// (up to three names), `count` and `version` (the version of this program, to pass to `rollback --to`).
    pub fn error(&self) -> Error {
        const SHOWN: usize = 3;
        let mut first = self.migrations.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
        let more = self.migrations.len().saturating_sub(SHOWN);
        if more > 0 {
            first = format!("{first}, and {more} more");
        }
        Error::conflict(
            "kernel.database_newer",
            "the database was migrated by a newer Autoxide than this program ({version}): module \
             `{module}` has {count} migration(s) this program does not know (first: {first}); run the newer \
             program, or go back with that newer program (`{program} rollback --to {version}`, or restore the \
             backup taken before the upgrade), then use this one",
        )
        .with_param("version", env!("CARGO_PKG_VERSION"))
        .with_param("module", &self.module)
        .with_param("count", self.migrations.len())
        .with_param("first", first)
    }
}

/// State of one migration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MigrationState {
    pub module: &'static str,
    pub name: String,
    pub applied: bool,
}

/// Runs the migrations of every registered module.
#[derive(Debug)]
pub struct Migrator {
    pub(super) modules: Vec<ModuleMigrations>,
    /// Key for data upgrades. Default: the root key the kernel keeps in the database.
    keys: KeyConfig,
}

impl Migrator {
    /// Checks the declarations and builds the migrator. A declaration error (duplicate name, malformed name)
    /// is the module author's error, reported at startup rather than waiting until run time.
    pub fn new(modules: Vec<ModuleMigrations>) -> Result<Self, MigrationError> {
        let module_names: Vec<&str> = modules.iter().map(|set| set.module).collect();
        let mut problems = module_name_problems(&module_names);
        for set in &modules {
            let mut seen_names = BTreeSet::new();
            for name in set.names() {
                if !is_identifier(&name) {
                    problems.push(format!(
                        "module `{}`: migration name `{name}` must be lowercase letters, digits \
                         and `_`, starting with a letter",
                        set.module
                    ));
                }
                if !seen_names.insert(name.clone()) {
                    problems.push(format!(
                        "module `{}`: migration `{name}` is declared twice",
                        set.module
                    ));
                }
            }
        }
        for set in &modules {
            for name in set.migrations.iter().map(|migration| migration.name()) {
                if super::helpers::is_helper_upgrade_name(name) {
                    problems.push(format!(
                        "module `{}`: migration `{name}`: names starting with `h` and a digit are reserved for \
                         the kernel's upgrades of helper tables; name it `m0001_<what>`",
                        set.module
                    ));
                }
            }
            for upgrade in &set.upgrades {
                if !upgrade.name().starts_with('u') {
                    problems.push(format!(
                        "module `{}`: data upgrade `{}` must be named `u0001_<what>`",
                        set.module,
                        upgrade.name()
                    ));
                }
                if !set.migrations.iter().any(|migration| migration.name() == upgrade.after()) {
                    problems.push(format!(
                        "module `{}`: data upgrade `{}` runs after `{}`, which is not one of its \
                         migrations",
                        set.module,
                        upgrade.name(),
                        upgrade.after()
                    ));
                }
            }
        }
        if problems.is_empty() {
            Ok(Migrator { modules, keys: KeyConfig::default() })
        } else {
            Err(MigrationError::new(problems.join("; ")))
        }
    }

    /// The program key for data upgrades (set by `Modules::migrator`).
    pub(crate) fn with_keys(mut self, keys: KeyConfig) -> Self {
        self.keys = keys;
        self
    }

    /// Names of every migration and data upgrade in the exact order `up` runs them, as `<module>/<name>`.
    /// Needs no database. Used as the cache key of the migrated template database in tests
    /// (`autoxide-testkit`): changing a migration changes the key.
    pub fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for set in &self.modules {
            for entry in set.entries() {
                names.push(format!("{}/{}", set.module, entry.name()));
            }
        }
        names
    }

    /// The modules applied only where already installed (`ModuleMigrations::where_installed`: turned-off modules), in
    /// registration order. On an empty database they create nothing, so the template-database cache key in tests
    /// tells them apart from modules that are on.
    pub fn where_installed_modules(&self) -> Vec<&'static str> {
        self.modules.iter().filter(|set| set.where_installed).map(|set| set.module).collect()
    }

    /// Whether the program root key is configured (`AUTOXIDE_SECRET_KEY`). If not, data upgrades need the
    /// key that generates the root key and stores it in the database being migrated, so migration results
    /// differ; the template-database cache key in tests includes this part.
    pub fn uses_configured_key(&self) -> bool {
        self.keys.is_configured()
    }

    /// A short fingerprint of the configured root key (none when it is not configured): data upgrades that
    /// wrap keys with it give different results per key, so the template-database cache key in tests
    /// includes it. Reveals nothing usable about the key.
    pub fn configured_key_fingerprint(&self) -> Option<String> {
        self.keys.fingerprint()
    }

    /// State of every migration, in module registration order then declaration order.
    /// Read-only: creates no table and works on an empty database.
    pub async fn status(&self, database: &Database) -> Result<Vec<MigrationState>, MigrationError> {
        let mut states = Vec::new();
        // Lịch sử migration đọc trên database chính (`fresh_connection`), không trên pool đọc: pool đọc có thể là bản
        // sao trễ (`DATABASE_READ_URL`), thấy migration vừa áp là "chưa áp" rồi `up` chạy lại nó.
        for set in &self.modules {
            if set.skipped_on(database.fresh_connection()).await? {
                continue;
            }
            let applied = applied_names(set, database.fresh_connection()).await?;
            states.extend(set.entries().iter().map(|entry| MigrationState {
                module: set.module,
                name: entry.name().to_owned(),
                applied: applied.contains(entry.name()),
            }));
        }
        Ok(states)
    }

    /// Migrations not yet applied.
    pub async fn pending(
        &self,
        database: &Database,
    ) -> Result<Vec<MigrationState>, MigrationError> {
        let states = self.status(database).await?;
        Ok(states.into_iter().filter(|state| !state.applied).collect())
    }

    /// Applies every missing migration of every module. Returns the migrations just applied. Stops on
    /// error; earlier migrations stay applied.
    pub async fn up(&self, database: &Database) -> Result<Vec<MigrationState>, MigrationError> {
        self.up_where(database, &|_, _| true).await
    }

    /// Whether [`up`](Self::up) would refuse ([`Migration::refuse`]), without changing anything: for a plan shown to a
    /// person, and before a long backup.
    pub async fn check(&self, database: &Database) -> Result<(), MigrationError> {
        self.refuse_early(database, &|_, _| true).await
    }

    /// Like [`up`](Self::up), for a database that can be thrown away (the scratch copy of a backup being restored, a test): one of any older
    /// release is migrated in one go, and each migration runs its check ([`Migration::refuse`]) only at its own place. A
    /// refusal leaves it half-migrated.
    //
    // `up` từ chối database cũ hơn bản ngay trước vì bỏ dở giữa chừng thì bản cũ không mở lại được; bản sao thì bỏ đi được, và
    // bản backup của mọi bản cũ vẫn phải restore được.
    pub async fn up_scratch(
        &self,
        database: &Database,
    ) -> Result<Vec<MigrationState>, MigrationError> {
        self.apply(database, &|_, _| true).await
    }

    /// Like [`up`](Self::up), but applies only the migrations `wanted(module, name)` accepts, in the usual
    /// order: a backup rebuilds the exact schema of its source this way, without the newer migrations of this
    /// program.
    pub async fn up_where(
        &self,
        database: &Database,
        wanted: &(dyn Fn(&str, &str) -> bool + Sync),
    ) -> Result<Vec<MigrationState>, MigrationError> {
        self.refuse_early(database, wanted).await?;
        self.apply(database, wanted).await
    }

    async fn apply(
        &self,
        database: &Database,
        wanted: &(dyn Fn(&str, &str) -> bool + Sync),
    ) -> Result<Vec<MigrationState>, MigrationError> {
        let mut done = Vec::new();
        let context = self.context(database);
        for set in &self.modules {
            if set.skipped_on(database.fresh_connection()).await? {
                continue;
            }
            let applied = applied_names(set, database.fresh_connection()).await?;
            let pending: Vec<Entry> = set
                .entries()
                .into_iter()
                .filter(|entry| !applied.contains(entry.name()) && wanted(set.module, entry.name()))
                .collect();
            if pending.is_empty() {
                continue;
            }
            let table = set.history_table();
            let write = database.write();
            history::install(write, &table).await.map_err(|error| {
                failure(set.module, "cannot create the migration history", &error)
            })?;
            for entry in pending {
                entry
                    .run(set, &table, database, &context, Direction::Up)
                    .await
                    .map_err(|error| failure(set.module, "cannot apply migrations", &error))?;
                done.push(MigrationState {
                    module: set.module,
                    name: entry.name().to_owned(),
                    applied: true,
                });
            }
        }
        Ok(done)
    }

    /// Runs the checks ([`Migration::refuse`]) of the pending migrations of every module before the first change: a
    /// check of the last module must not stop an upgrade that already changed the tables of the first.
    async fn refuse_early(
        &self,
        database: &Database,
        wanted: &(dyn Fn(&str, &str) -> bool + Sync),
    ) -> Result<(), MigrationError> {
        // Lần nâng của database cũ hơn bản ngay trước phải dừng ở đây: để nó chạy tới giữa chừng mới từ chối là lúc bản cũ
        // không còn mở được database. Lần cài bị ngắt giữa chừng cũng có migration còn thiếu nhưng phải chạy tiếp được.
        // Phân biệt nhờ thứ tự: một lượt chạy làm xong hết module trước rồi mới sang module sau, nên module trước còn thiếu
        // mà module sau đã có migration thì các migration đó là của một bản cũ.
        let mut sets = Vec::new();
        for set in &self.modules {
            if set.skipped_on(database.fresh_connection()).await? {
                continue;
            }
            let applied = applied_names(set, database.fresh_connection()).await?;
            let pending: Vec<Entry> = set
                .entries()
                .into_iter()
                .filter(|entry| !applied.contains(entry.name()) && wanted(set.module, entry.name()))
                .collect();
            sets.push((set, !applied.is_empty(), pending));
        }
        for (index, (set, installed, pending)) in sets.iter().enumerate() {
            let Some(next) = pending.first() else { continue };
            // Phần kiểm chỉ chạy được khi mọi migration trước nó đã áp: bảng đúng như nó mong đợi.
            let behind =
                sets[..index].iter().any(|(_, applied, left)| *applied && !left.is_empty());
            let ahead = index == 0 && sets[1..].iter().any(|(_, applied, _)| *applied);
            if *installed
                && (behind || ahead)
                && let Some(checked) = pending[1..].iter().find(|entry| entry.refuses())
            {
                return Err(MigrationError::new(format!(
                    "module `{module}`: migration `{checked}` first checks what the release just before it left, and this \
                     database is older than that release, or was taken back further than it with `migrate down` (`{next}` is \
                     not applied either). Nothing was changed: upgrade to that release first (its own program applies \
                     `{next}`), then to this one, or restore a backup",
                    module = set.module,
                    checked = checked.name(),
                    next = next.name(),
                )));
            }
            next.refuse(database).await.map_err(|error| {
                // Câu chung của lỗi nội bộ ("thử lại sau") sai ở đây: chỉ nêu lý do từ chối.
                let reason = std::error::Error::source(&error)
                    .map_or_else(|| error.to_string(), ToString::to_string);
                let refused = failure(set.module, "cannot apply migrations", &reason);
                // Phần kiểm từ chối bằng lời của nó; lỗi của database là chưa kiểm được.
                if crate::database::is_from_database(&error) {
                    refused.caused_by(error)
                } else {
                    refused
                }
            })?;
        }
        Ok(())
    }

    /// Reverts the newest `steps` migrations of ONE module. Returns the migrations just reverted, newest
    /// first.
    pub async fn down(
        &self,
        database: &Database,
        module: &str,
        steps: u32,
    ) -> Result<Vec<MigrationState>, MigrationError> {
        let set = self.modules.iter().find(|set| set.module == module).ok_or_else(|| {
            let known: Vec<&str> = self.modules.iter().map(|set| set.module).collect();
            MigrationError::new(format!(
                "unknown module `{module}`; modules with migrations (turned-off modules included): {}",
                if known.is_empty() { "(none)".to_owned() } else { known.join(", ") }
            ))
        })?;
        let context = self.context(database);
        let applied = applied_names(set, database.fresh_connection()).await?;
        let reverting: Vec<Entry> = set
            .entries()
            .into_iter()
            .filter(|entry| applied.contains(entry.name()))
            .rev()
            .take(steps as usize)
            .collect();
        let table = set.history_table();
        let mut reverted = Vec::new();
        for entry in reverting {
            entry
                .run(set, &table, database, &context, Direction::Down)
                .await
                .map_err(|error| failure(set.module, "cannot revert migrations", &error))?;
            reverted.push(MigrationState {
                module: set.module,
                name: entry.name().to_owned(),
                applied: false,
            });
        }
        Ok(reverted)
    }
}

/// Names of the migrations (and upgrades) already applied for the module. A name present in the database but
/// absent from the code is an error: the database was migrated by another (newer) version of the program.
pub(super) async fn applied_names<C: sea_orm::ConnectionTrait>(
    set: &ModuleMigrations,
    connection: &C,
) -> Result<BTreeSet<String>, MigrationError> {
    let recorded = history::applied(connection, &set.history_table()).await.map_err(|error| {
        failure(set.module, "cannot read migration status", &error).caused_by(error)
    })?;
    let known: BTreeSet<String> = set.names().into_iter().collect();
    let unknown: Vec<String> =
        recorded.iter().filter(|name| !known.contains(*name)).cloned().collect();
    if !unknown.is_empty() {
        let newer = DatabaseNewer { module: set.module.to_owned(), migrations: unknown };
        return Err(MigrationError {
            message: newer.error().message(),
            newer: Some(newer),
            source: None,
        });
    }
    Ok(recorded.into_iter().collect())
}

pub(super) fn failure(
    module: &str,
    action: &str,
    error: &impl std::fmt::Display,
) -> MigrationError {
    MigrationError::new(format!("module `{module}`: {action}: {error}"))
}

impl Migrator {
    pub(super) fn context(&self, database: &Database) -> UpgradeContext {
        UpgradeContext::new(database.clone(), self.keys.key_for(database))
    }
}

/// One entry in the run list of a module.
#[derive(Clone)]
pub(super) enum Entry {
    Schema(Arc<dyn Migration>),
    /// The kernel's upgrade of a helper table of the module (see `helpers`).
    Helper(&'static HelperUpgrade),
    Upgrade(Arc<dyn DataUpgrade>),
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Up,
    Down,
}

impl Entry {
    pub(super) fn name(&self) -> &str {
        match self {
            Entry::Schema(migration) => migration.name(),
            Entry::Helper(helper) => helper.name,
            Entry::Upgrade(upgrade) => upgrade.name(),
        }
    }

    /// Records the schema steps of the entry in `direction` into `plan`, for the module `module`; `false` for a data
    /// upgrade, which has none (it runs its own transaction).
    pub(super) fn plan(&self, plan: &mut Plan, module: &str, direction: Direction) -> bool {
        match (self, direction) {
            (Entry::Schema(migration), Direction::Up) => {
                if let Some(check) = migration.refuse() {
                    plan.refuse(check);
                }
                migration.up(plan);
            }
            (Entry::Schema(migration), Direction::Down) => migration.down(plan),
            (Entry::Helper(helper), Direction::Up) => (helper.up)(plan, module),
            (Entry::Helper(helper), Direction::Down) => (helper.down)(plan, module),
            (Entry::Upgrade(_), _) => return false,
        }
        true
    }

    /// The migration carries a check ([`Migration::refuse`]).
    fn refuses(&self) -> bool {
        matches!(self, Entry::Schema(migration) if migration.refuse().is_some())
    }

    /// The migration's check alone, in a transaction that is rolled back.
    async fn refuse(&self, database: &Database) -> Result<(), Error> {
        let Entry::Schema(migration) = self else { return Ok(()) };
        let Some(check) = migration.refuse() else { return Ok(()) };
        let mut plan = Plan::new(database.backend());
        plan.refuse(check);
        let transaction = crate::database::begin_immediate(database.write()).await?;
        let outcome = async {
            crate::database::unbounded(&transaction).await?;
            plan.run(&transaction).await
        }
        .await;
        if let Err(error) = transaction.rollback().await {
            tracing::warn!(error = %error, "cannot end the check of a migration");
        }
        outcome
    }

    /// Applies (or reverts) and then records (or deletes) the history row. Schema migration: both in ONE
    /// transaction, on either database; a failure midway leaves nothing behind. Data upgrade: outside the
    /// transaction (it opens its own), recording the history after it finishes.
    pub(super) async fn run(
        &self,
        set: &ModuleMigrations,
        table: &str,
        database: &Database,
        context: &UpgradeContext,
        direction: Direction,
    ) -> Result<(), Error> {
        match self {
            Entry::Schema(_) | Entry::Helper(_) => {
                let mut plan = Plan::new(database.backend());
                self.plan(&mut plan, set.module, direction);
                if !plan.needs_foreign_keys_off() {
                    return self.run_steps(plan, table, database.write(), direction).await;
                }
                // Dựng lại bảng trên SQLite: kết nối riêng, foreign key tắt từ lúc mở (trong transaction thì không tắt
                // được). Kết nối ghi chung giữ foreign key bật suốt; kết nối riêng bỏ đi ở mọi nhánh, kể cả khi panic
                // hay future bị huỷ (`Drop` đóng pool, transaction dở bị huỷ theo).
                let connection = database.without_foreign_keys().await?;
                let outcome = self.run_steps(plan, table, &connection, direction).await;
                let closed = connection.close().await;
                outcome?;
                closed?;
                // Kết nối ghi còn giữ schema đọc từ trước, mà SQLite chỉ đọc lại khi một câu thật sự chạm database: `INSERT
                // INTO t VALUES (…)` ở migration sau sẽ bị đếm theo số cột cũ. Câu này buộc nó đọc lại.
                sea_orm::ConnectionTrait::execute_unprepared(
                    database.write(),
                    "SELECT COUNT(*) FROM sqlite_schema",
                )
                .await?;
                Ok(())
            }
            Entry::Upgrade(upgrade) => {
                let module = set.module;
                let context = context.of_module(module, set.cross_tenant.clone());
                let outcome = match direction {
                    Direction::Up => upgrade.up(&context).await,
                    Direction::Down => upgrade.down(&context).await,
                };
                outcome.map_err(|error| {
                    Error::internal(format!(
                        "data upgrade `{}` of module `{module}`: {error}",
                        upgrade.name()
                    ))
                })?;
                match direction {
                    Direction::Up => history::record(database.write(), table, upgrade.name()).await,
                    Direction::Down => {
                        history::forget(database.write(), table, upgrade.name()).await
                    }
                }?;
                Ok(())
            }
        }
    }

    // Một transaction ghi trên `connection`: các bước của `plan` rồi dòng lịch sử. Lỗi thì huỷ transaction trước khi trả
    // về, để người gọi đóng kết nối là nhả ngay quyền ghi.
    async fn run_steps(
        &self,
        plan: Plan,
        table: &str,
        connection: &sea_orm::DatabaseConnection,
        direction: Direction,
    ) -> Result<(), Error> {
        let transaction = crate::database::begin_immediate(connection).await?;
        let steps = async {
            if plan.rebuilds_a_table() && plan.backend() == DatabaseBackend::Postgres {
                // Câu chép dòng chạy sau khi chờ khoá bảng: phải thấy dòng vừa commit trong lúc chờ, dù máy chủ đặt mức
                // cô lập mặc định cao hơn. Đặt trước câu đọc đầu tiên thì mới có tác dụng.
                let isolation = "SET TRANSACTION ISOLATION LEVEL READ COMMITTED";
                sea_orm::ConnectionTrait::execute_unprepared(&transaction, isolation).await?;
            }
            // Migration schema (thêm index trên bảng lớn…) không theo trần thời gian câu của Postgres.
            crate::database::unbounded(&transaction).await?;
            plan.run(&transaction).await?;
            match direction {
                Direction::Up => history::record(&transaction, table, self.name()).await?,
                Direction::Down => history::forget(&transaction, table, self.name()).await?,
            }
            Ok::<(), Error>(())
        };
        match steps.await {
            Ok(()) => Ok(transaction.commit().await?),
            Err(error) => {
                if let Err(rollback) = transaction.rollback().await {
                    tracing::warn!(error = %rollback, "cannot roll back a failed migration");
                }
                Err(error)
            }
        }
    }
}
