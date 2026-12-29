//! The kernel's own way to write a migration: [`Migration::up`] / [`down`](Migration::down) only record steps in a
//! [`Plan`]; the kernel builds the SQL for the database in use and runs the steps in the migration's transaction.
//! Nothing here names a type of the library the kernel builds statements with.
//!
//! ```
//! use autoxide_kernel::migration::{Index, Migration, Plan, Table};
//! use autoxide_kernel::migration::schema;
//!
//! struct CreateNote;
//!
//! impl Migration for CreateNote {
//!     fn name(&self) -> &'static str {
//!         "m0001_create_note"
//!     }
//!
//!     fn up(&self, plan: &mut Plan) {
//!         plan.create_table(
//!             Table::new("notes_note")
//!                 .column(schema::pk_uuid("id"))
//!                 .column(schema::uuid("tenant_id"))
//!                 .column(schema::string_len("title", 200)),
//!         );
//!         plan.create_index(Index::new("notes_note_tenant_idx").on("notes_note", ["tenant_id", "id"]));
//!     }
//!
//!     fn down(&self, plan: &mut Plan) {
//!         plan.drop_table("notes_note");
//!     }
//! }
//! ```

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{
    self, Alias, ForeignKeyCreateStatement, IndexCreateStatement, TableAlterStatement,
    TableCreateStatement,
};

use super::rebuild::{self, Rebuild};
use super::schema::Column;
use crate::config::DatabaseBackend;
use crate::db::MigrationDb;
use crate::error::Error;

/// A module migration written as a [`Plan`]. `up` and `down` only record steps (they are not `async` and touch no
/// database); the kernel runs the recorded steps in one transaction on both databases.
///
/// The name (`m0001_create_note`) is the key of the history table `<module>_migrations`: it never changes.
pub trait Migration: Send + Sync {
    /// Name of the migration, unique within the module (`m0001_create_note`).
    fn name(&self) -> &'static str;

    /// A check that may refuse the upgrade: something is left in the database that only the release before this migration
    /// can finish or clean up. `up` of the whole program runs the checks of every module **before it changes anything**
    /// (a refusal then leaves a database the earlier release still opens) and once more at the start of this migration, in
    /// its transaction. Only reads. Say in the error what to do, and with which release. Default: none.
    ///
    /// A database of an older release, which lacks more than this migration, is refused as well: the tables are not yet what
    /// the check expects, so the release before this migration has to run first. An installation that was interrupted goes on.
    ///
    /// **Only the first migration a release adds to a module may carry one.** Further down, a database on which only this
    /// module is behind looks like an interrupted installation: the migrations before this one are applied, then it refuses.
    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        None
    }

    /// Records the steps that apply the migration.
    fn up(&self, plan: &mut Plan);

    /// Records the steps that revert it.
    fn down(&self, plan: &mut Plan);

    /// `true` for a migration whose `down` cannot give an earlier release back its data — typically the contract
    /// step of an expand–contract change. `autoxide rollback` refuses to cross it and says to restore the backup
    /// taken before the upgrade instead.
    fn irreversible(&self) -> bool {
        false
    }
}

/// A data step of a migration (`plan.data(…)`): reads and writes rows in the migration's transaction, across every
/// tenant. Must run on both databases. Prefer a record declared in the migration file (the columns as they are at this
/// migration) read with `find` and written back in batches with [`MigrationDb::update_by_key`]; hand-written SQL
/// (`db.sql(…)`, `autoxide_kernel::unstable::db::SqlQueries`) is for what records cannot express.
///
/// About the SQL text of `db.sql(…)`:
///
/// - Every `:name` (a colon followed by a letter or `_`, not next to another colon) is a bind parameter, **even
///   inside a quoted string**: `'a:b'` asks for the parameter `b`, and a statement whose parameter is not bound
///   fails. Put such text in a bound value (`.bind("text", "a:b")`) instead of in the SQL. `::` casts and a colon
///   followed by a digit (`'10:30'`) are plain text.
/// - `:tenant` is a reserved name (the tenant of a tenant handle). A migration has no tenant, so a statement that
///   names `:tenant` fails: bind the value under another name.
///
/// If the step fails, its error is returned as it is: the `code` of the [`Error`] stays, and the database error under
/// it stays as its source.
//
// `#[async_trait]`: hàm `async` gọi qua `dyn DataStep` (Rust chưa hỗ trợ trực tiếp).
#[async_trait::async_trait]
pub trait DataStep: Send + Sync {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error>;
}

/// The steps of one direction of a migration, in order.
pub struct Plan {
    backend: DatabaseBackend,
    steps: Vec<Step>,
    /// The kernel's helper tables the steps create (`helper_tables`): the migrator adds their upgrades after the
    /// migration.
    helpers: Vec<super::HelperTable>,
}

enum Step {
    CreateTable(Box<TableCreateStatement>),
    AlterTable(Box<AlterStep>),
    RebuildTable(Box<Rebuild>),
    DropTable(String),
    RenameTable(String, String),
    CreateIndex(Box<IndexCreateStatement>),
    DropIndex(String, String),
    Sql(String),
    SqlFor(DatabaseBackend, String),
    Data(Box<dyn DataStep>),
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("backend", &self.backend)
            .field("steps", &self.steps.len())
            .finish()
    }
}

impl Plan {
    pub(crate) fn new(backend: DatabaseBackend) -> Self {
        Plan { backend, steps: Vec::new(), helpers: Vec::new() }
    }

    /// The database the plan will run on, for a column that differs per database (`COLLATE "C"` on Postgres).
    /// Prefer [`sql_for`](Self::sql_for) for whole statements.
    pub fn backend(&self) -> DatabaseBackend {
        self.backend
    }

    /// Creates a table.
    pub fn create_table(&mut self, table: Table) -> &mut Self {
        self.push(Step::CreateTable(Box::new(table.statement)))
    }

    /// Changes a table. SQLite takes one operation per statement: one [`Alter`] per operation. Changing the type or
    /// nullability of a column ([`Alter::modify_column`]) is Postgres only. A migration that SQLite cannot run fails
    /// with a `kernel.migration_alter_*` error before its first step runs; use [`rebuild_table`](Self::rebuild_table)
    /// instead, on both databases or, with [`backend`](Self::backend), on SQLite only.
    pub fn alter_table(&mut self, alter: Alter) -> &mut Self {
        self.push(Step::AlterTable(Box::new(alter.0)))
    }

    /// Rebuilds a table into a new shape under the same name, for a change [`alter_table`](Self::alter_table) cannot
    /// make on SQLite: type or nullability of a column, primary key, constraints. Runs on both databases.
    ///
    /// ```
    /// use autoxide_kernel::migration::{Plan, Rebuild, Table, schema};
    ///
    /// fn up(plan: &mut Plan) {
    ///     // `title` becomes nullable.
    ///     plan.rebuild_table(Rebuild::to(
    ///         Table::new("notes_note")
    ///             .column(schema::pk_uuid("id"))
    ///             .column(schema::uuid("tenant_id"))
    ///             .column(schema::string_len_null("title", 200)),
    ///     ));
    /// }
    /// ```
    ///
    /// - Kept: the rows, every row of other tables that references them (whatever its `ON DELETE`), the foreign keys of
    ///   those tables, the indexes and triggers of the table, and the next number of an identity column. A dropped column
    ///   that an index, trigger or foreign key still uses fails the migration with `kernel.migration_rebuild_used`: call
    ///   [`drop_index`](Self::drop_index) first.
    /// - Not checked: the body of a Postgres trigger function that uses a dropped column, and a trigger that writes
    ///   `INSERT INTO <table> VALUES (…)` or `SELECT *` without naming the columns. Change those in the same migration.
    /// - Not kept: whatever the new shape does not declare (primary key, `UNIQUE`, `CHECK`, defaults, foreign keys of the
    ///   table itself), `WITHOUT ROWID` on SQLite, and on Postgres grants, comments, storage parameters, extended
    ///   statistics, publications, rules, `REPLICA IDENTITY` and `UNLOGGED` of the table.
    /// - Not possible on Postgres: a table with row level security, in a partition or inheritance tree, or under a view
    ///   (`kernel.migration_rebuild_lossy`).
    /// - Values are copied as they are. A column with a new type converts them by the rules of each database, which differ
    ///   (SQLite keeps what it cannot convert, Postgres fails): convert them, or fill nulls before a column becomes
    ///   `NOT NULL`, in a [`data`](Self::data) step before it.
    /// - On SQLite the whole migration runs with foreign keys off: a `DELETE` in it does not cascade. Keep other deletes
    ///   in a migration of their own; a row left without the row it references fails the migration with
    ///   `kernel.migration_foreign_keys`, and nothing is changed.
    ///
    /// Do not put it together from [`create_table`](Self::create_table), [`drop_table`](Self::drop_table) and
    /// [`rename_table`](Self::rename_table): on SQLite dropping a table applies the `ON DELETE` of the foreign keys that
    /// reference it, as deleting its rows would.
    pub fn rebuild_table(&mut self, rebuild: Rebuild) -> &mut Self {
        self.push(Step::RebuildTable(Box::new(rebuild)))
    }

    /// Drops a table (with its indexes). Rows of other tables that reference it follow their `ON DELETE` on SQLite; on
    /// Postgres the drop fails while a foreign key references the table. To replace a table by a new shape of it, use
    /// [`rebuild_table`](Self::rebuild_table).
    pub fn drop_table(&mut self, table: impl AsRef<str>) -> &mut Self {
        self.push(Step::DropTable(table.as_ref().to_owned()))
    }

    /// Renames a table.
    pub fn rename_table(&mut self, from: impl AsRef<str>, to: impl AsRef<str>) -> &mut Self {
        self.push(Step::RenameTable(from.as_ref().to_owned(), to.as_ref().to_owned()))
    }

    /// Creates an index.
    pub fn create_index(&mut self, index: Index) -> &mut Self {
        self.push(Step::CreateIndex(Box::new(index.0)))
    }

    /// Drops the index `name` of `table`.
    pub fn drop_index(&mut self, name: impl AsRef<str>, table: impl AsRef<str>) -> &mut Self {
        self.push(Step::DropIndex(name.as_ref().to_owned(), table.as_ref().to_owned()))
    }

    /// One SQL statement that runs unchanged on both databases.
    pub fn sql(&mut self, statement: impl Into<String>) -> &mut Self {
        self.push(Step::Sql(statement.into()))
    }

    /// One SQL statement for `backend` only; skipped on the other database. Pair it with the statement for the
    /// other database.
    pub fn sql_for(&mut self, backend: DatabaseBackend, statement: impl Into<String>) -> &mut Self {
        self.push(Step::SqlFor(backend, statement.into()))
    }

    /// A data step, run in order with the other steps.
    pub fn data(&mut self, step: impl DataStep + 'static) -> &mut Self {
        self.push(Step::Data(Box::new(step)))
    }

    /// Runs [`Migration::refuse`] before the steps recorded after this call.
    pub(super) fn refuse(&mut self, check: Box<dyn DataStep>) {
        self.push(Step::Data(check));
    }

    /// Notes that the steps create the helper table `table` (called by `helper_tables`).
    pub(super) fn created_helper(&mut self, table: super::HelperTable) {
        if !self.helpers.contains(&table) {
            self.helpers.push(table);
        }
    }

    /// The helper tables the steps create.
    pub(super) fn helpers(&self) -> &[super::HelperTable] {
        &self.helpers
    }

    /// Whether a step rebuilds a table.
    pub(super) fn rebuilds_a_table(&self) -> bool {
        self.steps.iter().any(|step| matches!(step, Step::RebuildTable(_)))
    }

    /// Whether the steps must run with foreign keys off: they rebuild a table on SQLite.
    pub(super) fn needs_foreign_keys_off(&self) -> bool {
        self.backend == DatabaseBackend::Sqlite && self.rebuilds_a_table()
    }

    fn push(&mut self, step: Step) -> &mut Self {
        self.steps.push(step);
        self
    }

    /// Runs the steps in order on `connection` (the migration's transaction). A failing data step's error comes back
    /// as it is (its `code` stays, and the database error under it stays as its source); a failing statement is the
    /// database's error wrapped by `Error::from`.
    pub(crate) async fn run<C: ConnectionTrait>(self, connection: &C) -> Result<(), Error> {
        // Kiểm cả kế hoạch trước khi chạy bước đầu: sea-query `panic!` khi dựng câu `ALTER TABLE` mà SQLite không
        // hỗ trợ, nên phải trả lỗi từ đây, trước khi câu đó được dựng.
        self.check_alters()?;
        let foreign_keys_off = self.needs_foreign_keys_off();
        if foreign_keys_off {
            rebuild::require_foreign_keys_off(connection).await?;
        }
        for step in self.steps {
            match step {
                Step::CreateTable(statement) => connection.execute(&*statement).await.map(drop)?,
                Step::AlterTable(alter) => connection.execute(&alter.statement).await.map(drop)?,
                Step::RebuildTable(rebuild) => rebuild.run(connection, self.backend).await?,
                Step::DropTable(table) => {
                    let statement = sea_query::Table::drop().table(Alias::new(table)).take();
                    connection.execute(&statement).await.map(drop)?;
                }
                Step::RenameTable(from, to) => {
                    let statement =
                        sea_query::Table::rename().table(Alias::new(from), Alias::new(to)).take();
                    connection.execute(&statement).await.map(drop)?;
                }
                Step::CreateIndex(statement) => connection.execute(&*statement).await.map(drop)?,
                Step::DropIndex(name, table) => {
                    let statement =
                        sea_query::Index::drop().name(name).table(Alias::new(table)).to_owned();
                    connection.execute(&statement).await.map(drop)?;
                }
                Step::Sql(statement) => {
                    connection.execute_unprepared(&statement).await.map(drop)?
                }
                Step::SqlFor(backend, statement) => {
                    if backend == self.backend {
                        connection.execute_unprepared(&statement).await.map(drop)?;
                    }
                }
                Step::Data(step) => step.run(&MigrationDb::of(connection)).await?,
            }
        }
        if foreign_keys_off {
            rebuild::check_foreign_keys(connection).await?;
        }
        Ok(())
    }
}

impl Plan {
    /// Fails on the first `ALTER TABLE` step the database of this plan cannot run.
    fn check_alters(&self) -> Result<(), Error> {
        for step in &self.steps {
            if let Step::AlterTable(alter) = step {
                alter.check(self.backend)?;
            }
        }
        Ok(())
    }
}

fn names<I, S>(columns: I) -> Vec<Alias>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    columns.into_iter().map(|column| Alias::new(column.as_ref())).collect()
}

/// A table to create: `Table::new("notes_note").column(schema::pk_uuid("id"))…`.
#[derive(Debug, Clone)]
#[must_use = "a table does nothing until it is passed to `Plan::create_table`"]
pub struct Table {
    name: String,
    statement: TableCreateStatement,
}

impl Table {
    pub fn new(name: impl AsRef<str>) -> Self {
        Table {
            name: name.as_ref().to_owned(),
            statement: sea_query::Table::create().table(Alias::new(name.as_ref())).take(),
        }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn statement(&self) -> &TableCreateStatement {
        &self.statement
    }

    /// Creates the table only when it does not exist yet.
    pub fn if_not_exists(mut self) -> Self {
        self.statement.if_not_exists();
        self
    }

    /// Adds a column.
    pub fn column(mut self, column: Column) -> Self {
        self.statement.col(column);
        self
    }

    /// The two columns of a trash (`crate::db::trash`): `deleted_at` (nullable timestamp) and `deleted_by`
    /// (nullable user id). The record declares `#[record(…, soft_delete)]`; unique indexes take
    /// [`Index::live_only`].
    pub fn soft_delete(self) -> Self {
        self.column(super::schema::timestamp_with_time_zone_null(crate::db::trash::DELETED_AT))
            .column(super::schema::uuid_null(crate::db::trash::DELETED_BY))
    }

    /// A primary key over several columns (one column: [`Column::primary_key`]).
    pub fn primary_key<I, S>(mut self, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut key = sea_query::Index::create();
        for column in names(columns) {
            key.col(column);
        }
        self.statement.primary_key(&mut key);
        self
    }

    /// A foreign key to a table of the same module (never across modules).
    pub fn foreign_key(mut self, key: ForeignKey) -> Self {
        let mut key = key.0;
        self.statement.foreign_key(&mut key);
        self
    }
}

/// Changes to one table: `Alter::table("notes_note").add_column(schema::uuid_null("org_id"))`.
///
/// One operation per `Alter`: SQLite runs one operation per statement, so a second operation is an error there
/// (`kernel.migration_alter_operations`), and an `Alter` with none is an error on both (`kernel.migration_alter_empty`).
#[derive(Debug, Clone)]
#[must_use = "an alter does nothing until it is passed to `Plan::alter_table`"]
pub struct Alter(AlterStep);

#[derive(Debug, Clone)]
struct AlterStep {
    statement: TableAlterStatement,
    table: String,
    /// The columns `modify_column` was called on (SQLite cannot run them).
    modified: Vec<String>,
    operations: usize,
}

impl AlterStep {
    /// Whether `backend` can run the statement; sea-query would `panic!` building it otherwise.
    fn check(&self, backend: DatabaseBackend) -> Result<(), Error> {
        if self.operations == 0 {
            return Err(Error::bad_request(
                "kernel.migration_alter_empty",
                "`Alter::table(\"{table}\")` has no operation: add one (`add_column`, `rename_column`, \
                 `drop_column` or `modify_column`)",
            )
            .with_param("table", &self.table));
        }
        if backend != DatabaseBackend::Sqlite {
            return Ok(());
        }
        if let Some(column) = self.modified.first() {
            return Err(Error::bad_request(
                "kernel.migration_alter_unsupported",
                "SQLite cannot change the type or nullability of column `{column}` of table `{table}` \
                 (`Alter::modify_column`): use `Plan::rebuild_table` with the new shape of the table (it runs on \
                 both databases), or keep `modify_column` for Postgres and rebuild on SQLite only with \
                 `Plan::backend()`",
            )
            .with_param("table", &self.table)
            .with_param("column", column));
        }
        if self.operations > 1 {
            return Err(Error::bad_request(
                "kernel.migration_alter_operations",
                "SQLite runs one operation per `ALTER TABLE`, but `Alter::table(\"{table}\")` has {count}: \
                 use one `Alter` (one `plan.alter_table`) per operation",
            )
            .with_param("table", &self.table)
            .with_param("count", self.operations));
        }
        Ok(())
    }
}

impl Alter {
    pub fn table(name: impl AsRef<str>) -> Self {
        Alter(AlterStep {
            statement: sea_query::Table::alter().table(Alias::new(name.as_ref())).take(),
            table: name.as_ref().to_owned(),
            modified: Vec::new(),
            operations: 0,
        })
    }

    pub fn add_column(mut self, column: Column) -> Self {
        self.0.statement.add_column(column);
        self.0.operations += 1;
        self
    }

    /// Changes the type or nullability of a column. Postgres only: on SQLite the migration fails with
    /// `kernel.migration_alter_unsupported` (use [`Plan::rebuild_table`]).
    pub fn modify_column(mut self, column: Column) -> Self {
        let column = sea_query::ColumnDef::from(column);
        self.0.modified.push(column.get_column_name());
        self.0.statement.modify_column(column);
        self.0.operations += 1;
        self
    }

    pub fn rename_column(mut self, from: impl AsRef<str>, to: impl AsRef<str>) -> Self {
        self.0.statement.rename_column(Alias::new(from.as_ref()), Alias::new(to.as_ref()));
        self.0.operations += 1;
        self
    }

    pub fn drop_column(mut self, name: impl AsRef<str>) -> Self {
        self.0.statement.drop_column(Alias::new(name.as_ref()));
        self.0.operations += 1;
        self
    }
}

/// An index to create: `Index::new("notes_note_tenant_idx").on("notes_note", ["tenant_id", "id"])`.
#[derive(Debug, Clone)]
#[must_use = "an index does nothing until it is passed to `Plan::create_index`"]
pub struct Index(IndexCreateStatement);

impl Index {
    pub fn new(name: impl AsRef<str>) -> Self {
        Index(sea_query::Index::create().name(name.as_ref()).take())
    }

    /// A unique index.
    pub fn unique(name: impl AsRef<str>) -> Self {
        Index(sea_query::Index::create().name(name.as_ref()).unique().take())
    }

    /// The table and the indexed columns, in order.
    pub fn on<I, S>(mut self, table: impl AsRef<str>, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.0.table(Alias::new(table.as_ref()));
        for column in names(columns) {
            self.0.col(column);
        }
        self
    }

    /// Creates the index only when it does not exist yet.
    pub fn if_not_exists(mut self) -> Self {
        self.0.if_not_exists();
        self
    }

    /// Only the live rows of a table with a trash (`deleted_at IS NULL`, on both databases): a unique index over
    /// live rows lets a trashed row give up its value; the index of a list of live rows skips the trash. The trash
    /// list itself is served by an index on the same columns without it, or by [`trashed_only`](Self::trashed_only).
    pub fn live_only(self) -> Self {
        self.filter(LIVE_ONLY)
    }

    /// Only the trashed rows of a table with a trash (`deleted_at IS NOT NULL`): the index of the trash list.
    pub fn trashed_only(self) -> Self {
        self.filter(TRASHED_ONLY)
    }

    /// A partial index: only rows matching `condition` (raw SQL that runs on both databases, e.g.
    /// `"status" = 'verified'`).
    pub fn filter(mut self, condition: impl Into<String>) -> Self {
        sea_query::ConditionalStatement::and_where(
            &mut self.0,
            sea_query::Expr::cust(condition.into()),
        );
        self
    }
}

/// The condition of [`Index::live_only`].
const LIVE_ONLY: &str = "\"deleted_at\" IS NULL";
const TRASHED_ONLY: &str = "\"deleted_at\" IS NOT NULL";

/// What a foreign key does to the referencing rows when the referenced row is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ForeignKeyAction {
    Cascade,
    SetNull,
    Restrict,
}

/// A foreign key inside one module: `ForeignKey::new("notes_tag_note_fk").from("notes_tag", ["note_id"])
/// .to("notes_note", ["id"]).on_delete(ForeignKeyAction::Cascade)`.
#[derive(Debug, Clone)]
#[must_use = "a foreign key does nothing until it is passed to `Table::foreign_key`"]
pub struct ForeignKey(ForeignKeyCreateStatement);

impl ForeignKey {
    pub fn new(name: impl AsRef<str>) -> Self {
        ForeignKey(sea_query::ForeignKey::create().name(name.as_ref()).take())
    }

    /// The referencing table and columns.
    pub fn from<I, S>(mut self, table: impl AsRef<str>, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.0.from_tbl(Alias::new(table.as_ref()));
        for column in names(columns) {
            self.0.from_col(column);
        }
        self
    }

    /// The referenced table and columns.
    pub fn to<I, S>(mut self, table: impl AsRef<str>, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.0.to_tbl(Alias::new(table.as_ref()));
        for column in names(columns) {
            self.0.to_col(column);
        }
        self
    }

    pub fn on_delete(mut self, action: ForeignKeyAction) -> Self {
        self.0.on_delete(match action {
            ForeignKeyAction::Cascade => sea_query::ForeignKeyAction::Cascade,
            ForeignKeyAction::SetNull => sea_query::ForeignKeyAction::SetNull,
            ForeignKeyAction::Restrict => sea_query::ForeignKeyAction::Restrict,
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::schema;

    fn plan(backend: DatabaseBackend, alters: Vec<Alter>) -> Plan {
        let mut plan = Plan::new(backend);
        for alter in alters {
            plan.alter_table(alter);
        }
        plan
    }

    fn code(plan: &Plan) -> Option<String> {
        plan.check_alters().err().map(|error| error.code().to_owned())
    }

    #[test]
    fn modify_column_la_loi_tren_sqlite_va_chay_duoc_tren_postgres() {
        let alter = || Alter::table("t").modify_column(schema::string_len("name", 100));

        let error = plan(DatabaseBackend::Sqlite, vec![alter()]).check_alters().unwrap_err();
        assert_eq!(error.code(), "kernel.migration_alter_unsupported");
        let message = error.message();
        assert!(message.contains("`name`") && message.contains("`t`"), "{message}");
        assert!(message.contains("`Plan::rebuild_table`"), "{message}");

        assert_eq!(code(&plan(DatabaseBackend::Postgres, vec![alter()])), None);
    }

    #[test]
    fn nhieu_thao_tac_trong_mot_alter_la_loi_tren_sqlite_va_chay_duoc_tren_postgres() {
        let alter = || {
            Alter::table("t").add_column(schema::text_null("a")).add_column(schema::text_null("b"))
        };

        let error = plan(DatabaseBackend::Sqlite, vec![alter()]).check_alters().unwrap_err();
        assert_eq!(error.code(), "kernel.migration_alter_operations");
        assert!(error.message().contains("one `Alter`"), "{}", error.message());

        assert_eq!(code(&plan(DatabaseBackend::Postgres, vec![alter()])), None);
    }

    #[test]
    fn alter_khong_co_thao_tac_nao_la_loi_tren_ca_hai_database() {
        for backend in [DatabaseBackend::Sqlite, DatabaseBackend::Postgres] {
            let result = code(&plan(backend, vec![Alter::table("t")]));
            assert_eq!(result.as_deref(), Some("kernel.migration_alter_empty"), "{backend:?}");
        }
    }

    #[test]
    fn mot_thao_tac_moi_alter_hop_le_tren_ca_hai_database() {
        for backend in [DatabaseBackend::Sqlite, DatabaseBackend::Postgres] {
            let alters = vec![
                Alter::table("t").add_column(schema::text_null("a")),
                Alter::table("t").rename_column("a", "b"),
                Alter::table("t").drop_column("b"),
            ];
            assert_eq!(code(&plan(backend, alters)), None, "{backend:?}");
        }
    }
}
