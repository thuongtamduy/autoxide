//! Index for "contains" searches on a text column (`LIKE '%…%'`), which a B-tree index cannot serve. One
//! trait, one implementation per database:
//!
//! - SQLite: an FTS5 table with the `trigram` tokenizer, contentless (`content=''`, `contentless_delete=1`,
//!   so it holds only the index, not a second copy of the text), keyed by the `rowid` of the source row and
//!   kept up to date by triggers on the source table. A phrase of three characters or more matches exactly
//!   the rows whose column contains it as a substring.
//! - Postgres: a GIN index with `gin_trgm_ops` (extension `pg_trgm`), which serves `LIKE '%…%'` itself.
//!
//! The search still filters with the same `LIKE` (see [`crate::search::contains`]): the index only narrows the
//! rows to check, so both databases return exactly the same rows as before, with or without the index. Text
//! shorter than three characters cannot use a trigram index on either database: those searches scan as before.

use sea_orm::sea_query::{Expr, ExprTrait as _, LikeExpr};
use sea_orm::{ConnectionTrait as _, DbBackend, DbErr};

use crate::migration::prelude::SchemaManager;

/// A text column with a "contains" index: table and column names (fixed identifiers, never user data).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextColumn {
    pub(crate) table: &'static str,
    pub(crate) column: &'static str,
}

impl TextColumn {
    /// Name of the index (Postgres) or of the FTS5 table (SQLite).
    fn index_name(self) -> String {
        format!("{}_{}_text", self.table, self.column)
    }
}

/// Shortest text a trigram index can narrow by.
const MIN_CHARS: usize = 3;

/// How one database indexes "contains" on a text column.
#[async_trait::async_trait]
pub(crate) trait TextIndex: Send + Sync {
    /// Creates the index for `target` and fills it from the rows already there (migration `up`).
    async fn create(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr>;

    /// Removes what [`create`](Self::create) made (migration `down`).
    async fn drop(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr>;

    /// A condition on `target.table` the index serves, true for every row whose column contains `key` (`key`
    /// already in the column's stored form). `None` when no index can help (text too short): the caller's own
    /// `LIKE` then scans. Never the only filter: the caller keeps its `LIKE`, which decides.
    fn narrow(&self, target: TextColumn, key: &str) -> Option<Expr>;
}

/// The implementation for `backend`.
pub(crate) fn text_index(backend: DbBackend) -> &'static dyn TextIndex {
    match backend {
        DbBackend::Postgres => &Trigram,
        // Database chỉ có hai loại được hỗ trợ (SQLite, Postgres); loại khác đã bị từ chối lúc mở kết nối.
        _ => &Fts5,
    }
}

fn long_enough(key: &str) -> bool {
    key.chars().count() >= MIN_CHARS
}

/// SQLite: FTS5 `trigram`, contentless, kept in step by triggers.
struct Fts5;

#[async_trait::async_trait]
impl TextIndex for Fts5 {
    async fn create(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr> {
        let TextColumn { table, column } = target;
        let fts = target.index_name();
        let connection = manager.get_connection();
        // `content=''` + `contentless_delete=1`: chỉ giữ chỉ mục, xoá được theo `rowid` (SQLite ≥ 3.43).
        connection
            .execute_unprepared(&format!(
                "CREATE VIRTUAL TABLE \"{fts}\" USING fts5(\"{column}\", content='', \
                 contentless_delete=1, tokenize='trigram')"
            ))
            .await?;
        connection
            .execute_unprepared(&format!(
                "INSERT INTO \"{fts}\"(rowid, \"{column}\") SELECT rowid, \"{column}\" FROM \"{table}\""
            ))
            .await?;
        // Trigger giữ chỉ mục khớp bảng nguồn với mọi đường ghi (index, xoá khách, tách / gộp, khôi phục):
        // không đường nào phải nhớ cập nhật bảng FTS.
        let statements = [
            format!(
                "CREATE TRIGGER \"{fts}_insert\" AFTER INSERT ON \"{table}\" BEGIN \
                 INSERT INTO \"{fts}\"(rowid, \"{column}\") VALUES (new.rowid, new.\"{column}\"); END"
            ),
            format!(
                "CREATE TRIGGER \"{fts}_delete\" AFTER DELETE ON \"{table}\" BEGIN \
                 DELETE FROM \"{fts}\" WHERE rowid = old.rowid; END"
            ),
            format!(
                "CREATE TRIGGER \"{fts}_update\" AFTER UPDATE OF \"{column}\" ON \"{table}\" BEGIN \
                 DELETE FROM \"{fts}\" WHERE rowid = old.rowid; \
                 INSERT INTO \"{fts}\"(rowid, \"{column}\") VALUES (new.rowid, new.\"{column}\"); END"
            ),
        ];
        for statement in statements {
            connection.execute_unprepared(&statement).await?;
        }
        Ok(())
    }

    async fn drop(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr> {
        let fts = target.index_name();
        let connection = manager.get_connection();
        for suffix in ["insert", "delete", "update"] {
            connection
                .execute_unprepared(&format!("DROP TRIGGER IF EXISTS \"{fts}_{suffix}\""))
                .await?;
        }
        connection.execute_unprepared(&format!("DROP TABLE IF EXISTS \"{fts}\"")).await?;
        Ok(())
    }

    fn narrow(&self, target: TextColumn, key: &str) -> Option<Expr> {
        if !long_enough(key) {
            return None;
        }
        let fts = target.index_name();
        // Cụm trong ngoặc kép: FTS5 coi mọi ký tự bên trong là chữ thường, trừ `"` (viết đôi).
        let phrase = format!("\"{}\"", key.replace('"', "\"\""));
        Some(Expr::cust_with_values(
            format!(
                "\"{table}\".rowid IN (SELECT rowid FROM \"{fts}\" WHERE \"{fts}\" MATCH ?)",
                table = target.table
            ),
            [phrase],
        ))
    }
}

/// Postgres: GIN `gin_trgm_ops` (extension `pg_trgm`).
struct Trigram;

impl Trigram {
    /// Whether the operator class `gin_trgm_ops` can be used, installing `pg_trgm` when the role may. When it
    /// cannot (extension not shipped, no `CREATE` right on the database), the index is skipped with a warning:
    /// searches stay correct and scan as before.
    async fn usable(manager: &SchemaManager<'_>) -> Result<bool, DbErr> {
        let connection = manager.get_connection();
        let backend = manager.get_database_backend();
        let flag = async |sql: &str| -> Result<bool, DbErr> {
            let row = connection
                .query_one_raw(crate::database::statement(
                    backend,
                    sql,
                    Vec::<sea_orm::Value>::new(),
                ))
                .await?;
            Ok(match row {
                Some(row) => row.try_get::<bool>("", "flag")?,
                None => false,
            })
        };
        let visible = "SELECT EXISTS (SELECT 1 FROM pg_opclass WHERE opcname = 'gin_trgm_ops' \
                       AND pg_opclass_is_visible(oid)) AS flag";
        if flag(visible).await? {
            return Ok(true);
        }
        // `pg_trgm` là extension "trusted" (Postgres ≥ 13): người có quyền CREATE trên database cài được.
        let can_install = "SELECT (EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'pg_trgm') \
                           AND NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm') \
                           AND has_database_privilege(current_database(), 'CREATE')) AS flag";
        if flag(can_install).await? {
            connection.execute_unprepared("CREATE EXTENSION IF NOT EXISTS pg_trgm").await?;
            if flag(visible).await? {
                return Ok(true);
            }
        }
Ok(false)
    }
}

#[async_trait::async_trait]
impl TextIndex for Trigram {
    async fn create(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr> {
        let TextColumn { table, column } = target;
        let name = target.index_name();
        if !Self::usable(manager).await? {
            tracing::warn!(
                table,
                column,
                "extension pg_trgm is not available to this role: text search on this column works but \
                 scans the rows; to index it, install the extension (CREATE EXTENSION pg_trgm) and run \
                 CREATE INDEX \"{name}\" ON \"{table}\" USING gin (\"{column}\" gin_trgm_ops)"
            );
            return Ok(());
        }
        manager
            .get_connection()
            .execute_unprepared(&format!(
                "CREATE INDEX IF NOT EXISTS \"{name}\" ON \"{table}\" USING gin (\"{column}\" gin_trgm_ops)"
            ))
            .await?;
        Ok(())
    }

    async fn drop(&self, manager: &SchemaManager<'_>, target: TextColumn) -> Result<(), DbErr> {
        // Không gỡ extension: thứ khác trong database có thể đang dùng.
        manager
            .get_connection()
            .execute_unprepared(&format!("DROP INDEX IF EXISTS \"{}\"", target.index_name()))
            .await?;
        Ok(())
    }

    fn narrow(&self, target: TextColumn, key: &str) -> Option<Expr> {
        if !long_enough(key) {
            return None;
        }
        // Chính `LIKE` trên cột có index GIN: Postgres dùng index cho điều kiện này.
        let pattern = format!("%{}%", crate::search::escape_like(key));
        Some(
            Expr::col((
                sea_orm::sea_query::Alias::new(target.table),
                sea_orm::sea_query::Alias::new(target.column),
            ))
            .like(LikeExpr::new(pattern).escape('\\')),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::sea_query::{PostgresQueryBuilder, Query, SqliteQueryBuilder};

    const TARGET: TextColumn = TextColumn { table: "t", column: "k" };

    fn sql(expr: Expr, postgres: bool) -> String {
        let query = Query::select().expr(Expr::val(1)).and_where(expr).to_owned();
        if postgres {
            query.to_string(PostgresQueryBuilder)
        } else {
            query.to_string(SqliteQueryBuilder)
        }
    }

    #[test]
    fn chuoi_ngan_khong_dung_chi_muc() {
        assert!(Fts5.narrow(TARGET, "ca").is_none());
        assert!(Trigram.narrow(TARGET, "cà").is_none());
        assert!(Fts5.narrow(TARGET, "cà p").is_some());
    }

    #[test]
    fn cum_fts5_thoat_ngoac_kep() {
        let condition = Fts5.narrow(TARGET, r#"a"b%"#).unwrap();
        assert_eq!(
            sql(condition, false),
            r#"SELECT 1 WHERE "t".rowid IN (SELECT rowid FROM "t_k_text" WHERE "t_k_text" MATCH '"a""b%"')"#
        );
    }

    #[test]
    fn trigram_la_like_da_thoat() {
        let condition = Trigram.narrow(TARGET, "50%_a").unwrap();
        assert_eq!(sql(condition, true), r#"SELECT 1 WHERE "t"."k" LIKE E'%50\\%\\_a%' ESCAPE E'\\'"#);
    }
}
