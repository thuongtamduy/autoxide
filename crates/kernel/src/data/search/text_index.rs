//! Index for "contains" searches on a text column (`LIKE '%…%'`), which a B-tree index cannot serve. One
//! trait, one implementation per database:
//!
//! - SQLite: an FTS5 table with the `trigram` tokenizer, contentless (`content=''`, `contentless_delete=1`,
//!   so it holds only the index, not a second copy of the text), keyed by the `rowid` of the source row and
//!   kept up to date by triggers on the source table. A phrase of three characters or more matches exactly
//!   the rows whose column contains it as a substring.
//! - Postgres: a GIN index with `gin_trgm_ops` (extension `pg_trgm`), which serves `LIKE '%…%'` itself.
//!
//! SQLite's planner (built with STAT4 + QPSG) cannot estimate FTS5 matches and always prefers the B-tree index,
//! so [`TextIndex::narrow`] counts the matches up to [`DRIVE_LIMIT`]: under it, the query starts from them
//! (`CROSS JOIN` keeps that order); over it the text is common and the usual plan fills a page early. Postgres
//! misjudges how many rows `LIKE '%…%'` matches as well, so it gets the same count before the indexed condition
//! is added.
//!
//! The search still filters with the same `LIKE` (see [`crate::search::contains`]): the index only narrows the
//! rows to check, so both databases return exactly the same rows as before, with or without the index. Text
//! shorter than three characters cannot use a trigram index on either database: those searches scan as before.

use sea_orm::sea_query::{
    Alias, Asterisk, Condition, Expr, ExprTrait as _, LikeExpr, PostgresQueryBuilder, Query,
    SelectStatement,
};
use sea_orm::{ConnectionTrait as _, DatabaseConnection, DbBackend, DbErr};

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

    /// Prepares `query` (a select over `target.table`) for a search of the rows whose column contains `key`
    /// (already in the column's stored form). `scope` is the caller's tenant (and kind) condition on the same
    /// table: the index's choice depends only on the caller's own rows, never on other tenants'. Returns `true` when the caller should add `column LIKE '%key%'`
    /// to its conditions, because the index serves that condition itself. Either way the caller's own `LIKE`
    /// conditions decide; nothing changes when no index helps (a key shorter than three characters, or text
    /// so common that the usual plan fills a page sooner).
    async fn narrow(
        &self,
        connection: &DatabaseConnection,
        query: &mut SelectStatement,
        target: TextColumn,
        key: &str,
        scope: Condition,
    ) -> Result<bool, DbErr>;
}

/// The implementation for `backend`.
pub(crate) fn text_index(backend: DbBackend) -> &'static dyn TextIndex {
    match backend {
        DbBackend::Postgres => &Trigram,
        // Database chỉ có hai loại được hỗ trợ (SQLite, Postgres); loại khác đã bị từ chối lúc mở kết nối.
        _ => &Fts5,
    }
}

/// Whether an index can serve `key`: three characters or more, and no NUL (FTS5 rejects it in a phrase).
fn long_enough(key: &str) -> bool {
    key.chars().count() >= MIN_CHARS && !key.contains('\0')
}

/// Most rows matching the index for which a search goes through the index (SQLite). Over it the text is
/// common: the usual plan (primary key order, `LIMIT`) fills a page after few rows, while going through the
/// index reads and sorts every match.
const DRIVE_LIMIT: u64 = 1000;

/// Most index matches in the whole database (all tenants) a SQLite search reads before choosing: over it the
/// usual plan is kept, so the cost of choosing stays bounded whatever other tenants hold.
const INDEX_SCAN_LIMIT: u64 = 10_000;

/// The same for Postgres, lower: a trigram index is lossy (a phrase of common syllables gives tens of thousands
/// of candidates to recheck for a few hundred real matches), an FTS5 phrase is not.
const TRIGRAM_DRIVE_LIMIT: u64 = 200;

/// Whether `rows` (a select of the candidate rows) has fewer than `limit` rows, counting no further.
async fn few(
    connection: &DatabaseConnection,
    mut rows: SelectStatement,
    limit: u64,
) -> Result<bool, DbErr> {
    let probe = Query::select()
        .expr(Expr::cust("COUNT(*)"))
        .from_subquery(rows.limit(limit).to_owned(), Alias::new("m"))
        .to_owned();
    let found = match connection.query_one(&probe).await? {
        Some(row) => row.try_get_by_index::<i64>(0)?,
        None => 0,
    };
    Ok(found < i64::try_from(limit).unwrap_or(i64::MAX))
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

    async fn narrow(
        &self,
        connection: &DatabaseConnection,
        query: &mut SelectStatement,
        target: TextColumn,
        key: &str,
        scope: Condition,
    ) -> Result<bool, DbErr> {
        let Some(matches) = fts_matches(target, key) else {
            return Ok(false);
        };
        // Bảng FTS5 chung mọi khách. Trước hết đếm dòng khớp cả database tới trần (rẻ: chỉ đọc chỉ mục) — quá trần
        // thì đi đường thường, để chi phí câu đếm sau không lớn theo dữ liệu của khách khác.
        if !few(connection, matches.clone(), INDEX_SCAN_LIMIT).await? {
            return Ok(false);
        }
        // Rồi đếm (tới trần) dòng khớp của chính khách gọi: nối lại bảng nguồn, lọc khách / loại — để khách khác
        // không quyết thay.
        let table = target.table;
        let own = Query::select()
            .expr(Expr::val(1))
            .from_subquery(matches.clone(), Alias::new("m"))
            .cross_join(Alias::new(table))
            .and_where(Expr::cust(format!("\"{table}\".rowid = \"m\".\"rowid\"")))
            .cond_where(scope)
            .to_owned();
        if !few(connection, own, DRIVE_LIMIT).await? {
            return Ok(false);
        }
        // Bộ lập kế hoạch của SQLite (build với STAT4 + QPSG) không đoán được số dòng khớp FTS5 và luôn chọn đi theo
        // index (tenant_id, kind): `CROSS JOIN` buộc thứ tự — dòng khớp chỉ mục trước, rồi tra bảng theo `rowid`.
        // Bảng con mang đúng tên bảng gốc nên mọi điều kiện còn lại của `query` (khách, loại, phạm vi, `LIKE`)
        // giữ nguyên.
        let rows = Query::select()
            .column((Alias::new(table), Asterisk))
            .from_subquery(matches, Alias::new("m"))
            .cross_join(Alias::new(table))
            .and_where(Expr::cust(format!("\"{table}\".rowid = \"m\".\"rowid\"")))
            .to_owned();
        query.from_clear().from_subquery(rows, Alias::new(table));
        // Cột không có index trên SQLite (chỉ mục là bảng FTS5 riêng): thêm `LIKE` chỉ tốn thêm.
        Ok(false)
    }
}

/// `rowid`s of the rows whose column may contain `key` (FTS5 phrase); `None` when `key` is too short.
fn fts_matches(target: TextColumn, key: &str) -> Option<SelectStatement> {
    if !long_enough(key) {
        return None;
    }
    let fts = target.index_name();
    // Cụm trong ngoặc kép: FTS5 coi mọi ký tự bên trong là chữ thường, trừ `"` (viết đôi).
    let phrase = format!("\"{}\"", key.replace('"', "\"\""));
    Some(
        Query::select()
            .expr_as(Expr::cust("rowid"), Alias::new("rowid"))
            .from(Alias::new(fts.as_str()))
            .and_where(Expr::cust_with_values(format!("\"{fts}\" MATCH ?"), [phrase]))
            .to_owned(),
    )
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
                           AND has_database_privilege(current_database(), 'CREATE') \
                           AND has_schema_privilege(current_schema(), 'CREATE')) AS flag";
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

    async fn narrow(
        &self,
        connection: &DatabaseConnection,
        _query: &mut SelectStatement,
        target: TextColumn,
        key: &str,
        scope: Condition,
    ) -> Result<bool, DbErr> {
        // Index GIN phục vụ thẳng `LIKE '%…%'` trên cột, nhưng Postgres đoán số dòng của mẫu này rất sai (đo: chuỗi
        // 2 ký tự hay cụm chữ phổ biến, ước 10 dòng, thật 58 000 ứng viên): tự đếm (tới trần) rồi mới cho dùng.
        if !long_enough(key) {
            return Ok(false);
        }
        // Không có index (thiếu `pg_trgm` lúc migrate): không đếm, giữ đúng kế hoạch cũ. Một câu cho cả hai việc:
        // `CASE` chỉ chạy câu đếm khi index có.
        let rows = Query::select()
            .expr(Expr::val(1))
            .from(Alias::new(target.table))
            .cond_where(scope)
            .and_where(contains(target, key))
            .limit(TRIGRAM_DRIVE_LIMIT)
            .to_owned();
        let (rows, values) = rows.build(PostgresQueryBuilder);
        let sql = format!(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = current_schema() \
             AND indexname = '{index}') THEN (SELECT COUNT(*) FROM ({rows}) AS m) < {TRIGRAM_DRIVE_LIMIT} \
             ELSE FALSE END AS flag",
            index = target.index_name()
        );
        let statement = crate::database::statement(connection.get_database_backend(), sql, values);
        Ok(match connection.query_one_raw(statement).await? {
            Some(row) => row.try_get::<bool>("", "flag")?,
            None => false,
        })
    }
}

/// `column LIKE '%key%' ESCAPE '\'`: the condition the Postgres GIN index serves.
fn contains(target: TextColumn, key: &str) -> Expr {
    let pattern = format!("%{}%", crate::search::escape_like(key));
    Expr::col((Alias::new(target.table), Alias::new(target.column)))
        .like(LikeExpr::new(pattern).escape('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::sea_query::SqliteQueryBuilder;

    const TARGET: TextColumn = TextColumn { table: "t", column: "f" };

    #[test]
    fn chuoi_ngan_khong_dung_chi_muc() {
        assert!(fts_matches(TARGET, "ca").is_none());
        assert!(fts_matches(TARGET, "cà p").is_some());
        assert!(fts_matches(TARGET, "ab\0c").is_none(), "NUL: không dùng chỉ mục");
    }

    #[test]
    fn cum_fts5_thoat_ngoac_kep() {
        let matches = fts_matches(TARGET, r#"a"b%"#).unwrap();
        assert_eq!(
            matches.to_string(SqliteQueryBuilder),
            r#"SELECT rowid AS "rowid" FROM "t_f_text" WHERE "t_f_text" MATCH '"a""b%"'"#
        );
    }

    #[test]
    fn trigram_la_like_da_thoat() {
        let query =
            Query::select().expr(Expr::val(1)).and_where(contains(TARGET, "50%_a")).to_owned();
        assert_eq!(
            query.to_string(PostgresQueryBuilder),
            r#"SELECT 1 WHERE "t"."f" LIKE E'%50\\%\\_a%' ESCAPE E'\\'"#
        );
    }
}
