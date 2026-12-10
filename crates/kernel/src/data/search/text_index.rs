//! Index for "contains" searches on a text column (`LIKE '%…%'`), which a B-tree index cannot serve. One
//! trait, one implementation per database:
//!
//! - SQLite: an FTS5 table with the `trigram` tokenizer, contentless (`content=''`, `contentless_delete=1`,
//!   so it holds only the index, not a second copy of the text), keyed by the `rowid` of the source row and
//!   kept up to date by triggers on the source table. A phrase of three characters or more matches exactly
//!   the rows whose column contains it as a substring.
//! - Postgres: a GIN index with `gin_trgm_ops` (extension `pg_trgm`), which serves `LIKE '%…%'` itself.
//!
//! Neither planner can tell common text from rare (SQLite built with STAT4 + QPSG always prefers the B-tree
//! index; Postgres estimates ~10 rows for any `LIKE '%…%'`), and the wrong choice costs both ways: the index for
//! common text reads every match (and a trigram index rechecks every candidate), the usual plan for rare text
//! scans the whole tenant. So [`TextIndex::narrow`] decides itself, on the caller's own rows only: it checks the
//! first [`SAMPLE_ROWS`] rows of the caller's scope in primary key order (cheap, the B-tree serves it). Text found
//! there [`COMMON_IN_SAMPLE`] times or more is common: the usual plan fills a page early, and on Postgres the
//! condition is written so the GIN index cannot be picked. Otherwise the search goes through the index. The
//! choice depends only on the caller's rows; the index itself is shared by every tenant of the database, so
//! reading it costs in proportion to all matching rows, as any shared index does.
//!
//! The search still decides with its own "contains" conditions (`Col::contains_verbatim`): the index only narrows
//! the rows to check, so both databases return exactly the same rows, with or without the index. Text
//! shorter than three characters cannot use a trigram index on either database: those searches scan as before.

use sea_orm::sea_query::{
    Alias, Asterisk, Condition, Expr, ExprTrait as _, Func, LikeExpr, Order, Query, SelectStatement,
};
use sea_orm::{ConnectionTrait as _, DatabaseConnection, DbBackend, DbErr};

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{DataStep, Plan};

/// A text column with a "contains" index: table and column names (fixed identifiers, never user data).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextColumn {
    pub(crate) table: &'static str,
    pub(crate) column: &'static str,
    /// Primary key column the rows are listed by (the sample reads the first rows in this order).
    pub(crate) order: &'static str,
}

impl TextColumn {
    /// Name of the index (Postgres) or of the FTS5 table (SQLite).
    pub(crate) fn index_name(self) -> String {
        crate::search::text_index_name(self.table, self.column)
    }
}

/// Whether `name` is a table the "contains" index `fts` creates: on SQLite the FTS5 table itself and its shadow
/// tables (exact names, [`FTS5_SHADOW`]); on Postgres the index is not a table, so nothing matches there.
pub(crate) fn owns_table(fts: &str, name: &str) -> bool {
    name == fts
        || name
            .strip_prefix(fts)
            .and_then(|rest| rest.strip_prefix('_'))
            .is_some_and(|suffix| FTS5_SHADOW.contains(&suffix))
}

/// Suffixes of the shadow tables FTS5 creates next to a table `x` (`x_data`, `x_idx`, …): the fixed list of the
/// SQLite documentation, not a pattern. `x_content` exists only for a table that keeps its content (ours do not).
const FTS5_SHADOW: [&str; 5] = ["data", "idx", "content", "docsize", "config"];

/// Shortest text a trigram index can narrow by.
const MIN_CHARS: usize = 3;

/// How one database indexes "contains" on a text column.
#[async_trait::async_trait]
pub(crate) trait TextIndex: Send + Sync {
    /// Records the steps that create the index for `target` and fill it from the rows already there (migration
    /// `up`).
    fn create(&self, plan: &mut Plan, target: TextColumn);

    /// Records the steps that remove what [`create`](Self::create) made (migration `down`).
    fn drop(&self, plan: &mut Plan, target: TextColumn);

    /// Prepares `query` (a select over `target.table`) for a search of the rows whose column contains `key`
    /// (already in the column's stored form). `scope` is the caller's tenant (and kind) condition on the same
    /// table: the choice of plan depends only on the caller's own rows, never on other tenants'. Returns `true`
    /// when the caller should add `column LIKE '%key%'` to its conditions, because the index serves that
    /// condition itself. Either way the caller's own `LIKE` conditions decide; nothing changes when no index
    /// helps (a key shorter than three characters, a small tenant, or text so common that the usual plan fills a
    /// page sooner).
    async fn narrow(
        &self,
        connection: &DatabaseConnection,
        query: &mut SelectStatement,
        target: TextColumn,
        key: &str,
        scope: Condition,
    ) -> Result<bool, DbErr>;

    /// `column LIKE '%key%' ESCAPE '\'` (`key` in the column's stored form), in the form that lets the index serve
    /// it when `indexed` is the answer [`narrow`](Self::narrow) gave, or keeps the planner off the index otherwise.
    fn contains(&self, target: TextColumn, key: &str, indexed: bool) -> Expr;

    /// Whether the planner chooses well by itself for a short word-key column ([`TextSearch`]
    /// (crate::search::TextSearch)): then the search writes plain `column LIKE` conditions and skips
    /// [`narrow`](Self::narrow) (and its sample query).
    fn planner_handles_word_keys(&self) -> bool;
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

/// Rows of the caller's scope the sample reads (first ones in primary key order).
const SAMPLE_ROWS: u64 = 1000;

/// Matches in the sample from which text counts as common (SQLite): the usual plan then fills a page of 20 after
/// about `20 × SAMPLE_ROWS / COMMON_IN_SAMPLE` rows.
const COMMON_IN_SAMPLE: i64 = 5;

/// The same for Postgres, lower: a trigram index is lossy (a phrase of common syllables gives tens of thousands
/// of candidates to recheck for a few hundred real matches), an FTS5 phrase is not. Measured on 100k rows:
/// a phrase in 0.3% of rows took 32 ms the usual way, 86 ms through the index.
const TRIGRAM_COMMON_IN_SAMPLE: i64 = 2;

/// Share of the sample from which a word counts as very common. When every word of the text is that common, an
/// index still has to read (trigram: recheck) a large share of the rows, more than the usual plan.
const WORD_COMMON_IN_SAMPLE: i64 = 250;

/// Most words of the text checked one by one in the sample.
const SAMPLE_WORDS: usize = 8;

/// Whether the usual plan is better for `key`, judged on the caller's rows: `scope` has fewer than
/// [`SAMPLE_ROWS`] rows (a small tenant scans them cheaply), or its first [`SAMPLE_ROWS`] rows contain `key`
/// `threshold` times or more (common text: a page fills early), or every word of `key`
/// [`WORD_COMMON_IN_SAMPLE`] times or more (an index would read most rows anyway). One query; the `LIKE`s run on
/// the sampled rows only, so no index serves them.
async fn common(
    connection: &DatabaseConnection,
    target: TextColumn,
    key: &str,
    scope: Condition,
    threshold: i64,
) -> Result<bool, DbErr> {
    let sample = Query::select()
        .column((Alias::new(target.table), Alias::new(target.column)))
        .from(Alias::new(target.table))
        .cond_where(scope)
        .order_by((Alias::new(target.table), Alias::new(target.order)), Order::Asc)
        .limit(SAMPLE_ROWS)
        .to_owned();
    let words: Vec<&str> = key.split_whitespace().take(SAMPLE_WORDS).collect();
    let count = |text: &str| {
        let pattern = format!("%{}%", crate::search::escape_like(text));
        let hit = Expr::col((Alias::new("s"), Alias::new(target.column)))
            .like(LikeExpr::new(pattern).escape('\\'));
        Expr::from(Func::coalesce([
            Expr::from(Func::sum(Expr::case(hit, 1).finally(0))),
            Expr::val(0),
        ]))
    };
    let mut probe = Query::select();
    probe.expr(count(key));
    for word in &words {
        probe.expr(count(word));
    }
    probe.expr(Expr::cust("COUNT(*)"));
    probe.from_subquery(sample, Alias::new("s"));
    let Some(row) = connection.query_one(&probe).await? else {
        return Ok(false);
    };
    // Khách nhỏ (mẫu là toàn bộ dòng của khách): đường thường chỉ quét chừng ấy dòng, luôn rẻ hơn đọc chỉ mục
    // chung mọi khách — chi phí của nó do dữ liệu khách khác quyết.
    let rows = row.try_get_by_index::<i64>(words.len() + 1)?;
    if rows < i64::try_from(SAMPLE_ROWS).unwrap_or(i64::MAX) {
        return Ok(true);
    }
    let found = row.try_get_by_index::<i64>(0)?;
    if found >= threshold {
        return Ok(true);
    }
    let mut rarest = i64::MAX;
    for index in 1..=words.len() {
        rarest = std::cmp::min(rarest, row.try_get_by_index::<i64>(index)?);
    }
    Ok(!words.is_empty() && rarest >= WORD_COMMON_IN_SAMPLE)
}

/// SQLite: FTS5 `trigram`, contentless, kept in step by triggers.
struct Fts5;

#[async_trait::async_trait]
impl TextIndex for Fts5 {
    fn create(&self, plan: &mut Plan, target: TextColumn) {
        let TextColumn { table, column, .. } = target;
        let fts = target.index_name();
        // `content=''` + `contentless_delete=1`: chỉ giữ chỉ mục, xoá được theo `rowid` (SQLite ≥ 3.43).
        plan.sql(format!(
            "CREATE VIRTUAL TABLE \"{fts}\" USING fts5(\"{column}\", content='', \
             contentless_delete=1, tokenize='trigram')"
        ));
        plan.sql(format!(
            "INSERT INTO \"{fts}\"(rowid, \"{column}\") SELECT rowid, \"{column}\" FROM \"{table}\""
        ));
        // Trigger giữ chỉ mục khớp bảng nguồn với mọi đường ghi (index, xoá khách, tách / gộp, khôi phục):
        // không đường nào phải nhớ cập nhật bảng FTS.
        plan.sql(format!(
            "CREATE TRIGGER \"{fts}_insert\" AFTER INSERT ON \"{table}\" BEGIN \
             INSERT INTO \"{fts}\"(rowid, \"{column}\") VALUES (new.rowid, new.\"{column}\"); END"
        ));
        plan.sql(format!(
            "CREATE TRIGGER \"{fts}_delete\" AFTER DELETE ON \"{table}\" BEGIN \
             DELETE FROM \"{fts}\" WHERE rowid = old.rowid; END"
        ));
        plan.sql(format!(
            "CREATE TRIGGER \"{fts}_update\" AFTER UPDATE OF \"{column}\" ON \"{table}\" BEGIN \
             DELETE FROM \"{fts}\" WHERE rowid = old.rowid; \
             INSERT INTO \"{fts}\"(rowid, \"{column}\") VALUES (new.rowid, new.\"{column}\"); END"
        ));
    }

    fn drop(&self, plan: &mut Plan, target: TextColumn) {
        let fts = target.index_name();
        for suffix in ["insert", "delete", "update"] {
            plan.sql(format!("DROP TRIGGER IF EXISTS \"{fts}_{suffix}\""));
        }
        plan.sql(format!("DROP TABLE IF EXISTS \"{fts}\""));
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
        // Chữ phổ biến trong chính dữ liệu của khách: đường thường đủ trang sớm, không đụng chỉ mục.
        if common(connection, target, key, scope.clone(), COMMON_IN_SAMPLE).await? {
            return Ok(false);
        }
        // Không đếm dòng khớp trong bảng FTS5: bảng chung mọi khách, nên số đếm (và việc chọn đường theo nó) sẽ do
        // dữ liệu khách khác quyết. Chọn đường chỉ theo mẫu của chính khách ở trên; đọc chỉ mục thì tốn theo số dòng
        // khớp, như mọi index dùng chung.
        let table = target.table;
        // Bộ lập kế hoạch của SQLite (build với STAT4 + QPSG) không đoán được số dòng khớp FTS5 và luôn chọn đi theo
        // index (tenant_id, kind): `CROSS JOIN` buộc thứ tự — dòng khớp chỉ mục trước, rồi tra bảng theo `rowid`.
        // Bảng con mang đúng tên bảng gốc nên mọi điều kiện còn lại của `query` (khách, loại, phạm vi, `LIKE`)
        // giữ nguyên. Bảng con cũng lọc theo `scope` (khách, loại): chốt chặn khách của lớp `db` đòi mỗi lần dùng bảng
        // cấp khách mang bộ lọc khách riêng.
        let rows = Query::select()
            .column((Alias::new(table), Asterisk))
            .from_subquery(matches, Alias::new("m"))
            .cross_join(Alias::new(table))
            .and_where(Expr::cust(format!("\"{table}\".rowid = \"m\".\"rowid\"")))
            .cond_where(scope)
            .to_owned();
        query.from_clear().from_subquery(rows, Alias::new(table));
        // Cột không có index trên SQLite (chỉ mục là bảng FTS5 riêng): thêm `LIKE` chỉ tốn thêm.
        Ok(false)
    }

    fn contains(&self, target: TextColumn, key: &str, _indexed: bool) -> Expr {
        contains(target, key)
    }

    // SQLite chỉ dùng chỉ mục FTS5 khi câu nối nó vào: luôn phải qua `narrow`.
    fn planner_handles_word_keys(&self) -> bool {
        false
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
    async fn usable(db: &MigrationDb<'_>) -> Result<bool, Error> {
        let flag = async |sql: &str| -> Result<bool, Error> {
            Ok(db.sql(sql).all::<(bool,)>().await?.first().is_some_and(|(flag,)| *flag))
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
            db.sql("CREATE EXTENSION IF NOT EXISTS pg_trgm").execute().await?;
            if flag(visible).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// Bước dữ liệu tạo index trigram: phải hỏi database (extension có dùng được không) lúc chạy.
struct CreateTrigram(TextColumn);

#[async_trait::async_trait]
impl DataStep for CreateTrigram {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let TextColumn { table, column, .. } = self.0;
        let name = self.0.index_name();
        if !Trigram::usable(db).await? {
            tracing::warn!(
                table,
                column,
                "extension pg_trgm is not available to this role: text search on this column works but \
                 scans the rows; to index it, install the extension (CREATE EXTENSION pg_trgm) and run \
                 CREATE INDEX \"{name}\" ON \"{table}\" USING gin (\"{column}\" gin_trgm_ops)"
            );
            return Ok(());
        }
        db.sql(&format!(
            "CREATE INDEX IF NOT EXISTS \"{name}\" ON \"{table}\" USING gin (\"{column}\" gin_trgm_ops)"
        ))
        .execute()
        .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl TextIndex for Trigram {
    fn create(&self, plan: &mut Plan, target: TextColumn) {
        plan.data(CreateTrigram(target));
    }

    fn drop(&self, plan: &mut Plan, target: TextColumn) {
        // Không gỡ extension: thứ khác trong database có thể đang dùng.
        plan.sql(format!("DROP INDEX IF EXISTS \"{}\"", target.index_name()));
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
        // 2 ký tự hay cụm chữ phổ biến, ước 10 dòng, thật 58 000 ứng viên): tự quyết theo mẫu dòng của chính khách.
        if !long_enough(key)
            || common(connection, target, key, scope, TRIGRAM_COMMON_IN_SAMPLE).await?
        {
            return Ok(false);
        }
        // Không có index (thiếu `pg_trgm` lúc migrate): giữ kế hoạch cũ.
        let statement = crate::database::statement(
            connection.get_database_backend(),
            "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = current_schema() \
             AND indexname = $1) AS flag",
            [target.index_name().into()],
        );
        Ok(match connection.query_one_raw(statement).await? {
            Some(row) => row.try_get::<bool>("", "flag")?,
            None => false,
        })
    }

    fn contains(&self, target: TextColumn, key: &str, indexed: bool) -> Expr {
        if indexed {
            return contains(target, key);
        }
        // `cột || ''` là biểu thức, không phải cột có index: Postgres không thể chọn GIN cho điều kiện này (nó
        // chọn GIN cả với chữ phổ biến vì ước sai, đo: 32 → 135 ms).
        let pattern = format!("%{}%", crate::search::escape_like(key));
        Expr::cust(format!("(\"{}\".\"{}\" || '')", target.table, target.column))
            .like(LikeExpr::new(pattern).escape('\\'))
    }

    // Cột khoá từ ngắn (vài từ): thống kê của cột cho Postgres ước đúng `LIKE '% từ%'` (đo 50k dòng: từ phổ biến đi
    // khoá chính ngược và dừng sớm, từ hiếm đi GIN, mọi câu ≤ 2 ms). Dạng `(cột || '')` làm mất thống kê: Postgres ước
    // vài dòng, quét cả bảng rồi sắp (8–15 ms). Toàn văn dài của `kernel_search_docs` thì khác (ước sai, xem `narrow`).
    fn planner_handles_word_keys(&self) -> bool {
        true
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
    use sea_orm::sea_query::{PostgresQueryBuilder, SqliteQueryBuilder};

    const TARGET: TextColumn = TextColumn { table: "t", column: "f", order: "id" };

    #[test]
    fn chuoi_ngan_khong_dung_chi_muc() {
        assert!(fts_matches(TARGET, "ca").is_none());
        assert!(fts_matches(TARGET, "cà p").is_some());
        assert!(fts_matches(TARGET, "ab\0c").is_none(), "NUL: không dùng chỉ mục");
    }

    #[test]
    fn bang_cua_chi_muc_dung_ten_chinh_xac() {
        let fts = TARGET.index_name();
        assert!(owns_table(&fts, "t_f_text"));
        for shadow in ["data", "idx", "content", "docsize", "config"] {
            assert!(owns_table(&fts, &format!("t_f_text_{shadow}")), "{shadow}");
        }
        // Chỉ đúng tên: bảng khác trùng tiền tố hay đuôi không được coi là chỉ mục.
        for other in
            ["t", "t_f", "t_f_text_x", "t_f_textdata", "t_f_text_data_x", "u_f_text_data", "x_data"]
        {
            assert!(!owns_table(&fts, other), "{other}");
        }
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
        // Đường thường: biểu thức, không phải cột — GIN không được chọn.
        let query = Query::select()
            .expr(Expr::val(1))
            .and_where(Trigram.contains(TARGET, "abc", false))
            .to_owned();
        assert_eq!(
            query.to_string(PostgresQueryBuilder),
            r#"SELECT 1 WHERE (("t"."f" || '')) LIKE '%abc%' ESCAPE E'\\'"#
        );
    }
}
