//! Runtime tenant guard: every statement a tenant handle (`tenant.db()`) sends
//! to the database is checked first. A statement that touches a tenant table must filter that table by the
//! handle's tenant (`tenant_id = <the tenant>`), or, for an `INSERT`, write `tenant_id` with the tenant bound.
//! A statement that does not is refused before it reaches the database: the caller gets an internal error,
//! the log names the table, and the metric `kernel_tenant_guard_blocked_total` counts it.
//!
//! The query builder of `db` already adds the filter, so for its statements the guard is a second line. It is
//! the only line for the statements of kernel functions that take a handle (`Executor`) and for
//! hand-written SQL (`handle.sql(…)`), whose text the kernel cannot build itself.
//!
//! What the guard catches: a forgotten filter (the bug class the source lint `tenant-scope` looks for), on both
//! databases, at run time, whatever way the statement was built. What it does not claim: it reads the SQL
//! text, so a filter that is present but defeated (`… OR 1 = 1`) passes. Module code runs in the same process
//! and is trusted; the guard stops mistakes, not a hostile module.

use std::collections::BTreeSet;
use std::sync::{OnceLock, PoisonError, RwLock};

use sea_orm::sea_query::Value;
use sea_orm::{DbBackend, Statement};
use uuid::Uuid;

use crate::error::Error;

mod tokens;
use tokens::{Token, tokens};

// Sổ bảng cấp khách của tiến trình: bảng của mọi record `scope = tenant` mà module khai (`Manifest::records`, ghi khi
// dựng `Modules`), cộng mọi bảng có cột `tenant_id` trong schema thật trừ bảng control-plane (ghi ở
// `Modules::check_records`, sau migration); chỉ thêm. Đọc ở mỗi câu của handle theo khách — khoá đọc rẻ.
static TENANT_TABLES: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();

fn tenant_tables() -> &'static RwLock<BTreeSet<String>> {
    TENANT_TABLES.get_or_init(|| RwLock::new(BTreeSet::new()))
}

/// Records `tables` as tenant tables (called when the modules are built, from the declared records).
pub(crate) fn register_tenant_tables<T: Into<String>>(tables: impl IntoIterator<Item = T>) {
    let mut set = tenant_tables().write().unwrap_or_else(PoisonError::into_inner);
    set.extend(tables.into_iter().map(Into::into));
}

/// Registers every table of the live schema of `database` that has a `tenant_id` column as a tenant table, except
/// the control-plane tables modules declare: the guard then covers the tables of modules not moved to `db` records
/// yet, and the kernel's own tenant tables. Called by `Modules::check_records` once the migrations are applied.
pub(crate) async fn register_live_tenant_tables(
    database: &crate::database::Database,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ chưa có bảng vừa migration thì bảng đó
    // lọt khỏi sổ — chốt chặn để câu thiếu lọc khách trên nó đi qua.
    let connection = database.fresh_connection();
    let backend = connection.get_database_backend();
    let sql = match backend {
        DbBackend::Sqlite => {
            "SELECT m.name AS name FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND p.name = 'tenant_id'"
        }
        DbBackend::Postgres => {
            "SELECT table_name::text AS name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND column_name = 'tenant_id'"
        }
        other => return Err(format!("unsupported database {other:?}")),
    };
    let rows = connection
        .query_all_raw(crate::database::statement(backend, sql, Vec::<Value>::new()))
        .await
        .map_err(|error| error.to_string())?;
    let mut tables = Vec::new();
    for row in &rows {
        let name = row.try_get::<String>("", "name").map_err(|error| error.to_string())?;
        if !super::check::is_control_plane(&name) {
            tables.push(name.to_ascii_lowercase());
        }
    }
    register_tenant_tables(tables);
    Ok(())
}

/// Checks `statement` before a handle of tenant `tenant` runs it; `Err` (internal) when it touches a tenant
/// table without the tenant filter. No tenant (control plane, all tenants): nothing to check.
pub(crate) fn check(tenant: Option<Uuid>, statement: &Statement) -> Result<(), Error> {
    let Some(tenant) = tenant else {
        return Ok(());
    };
    let registered = tenant_tables().read().unwrap_or_else(PoisonError::into_inner);
    if registered.is_empty() {
        return Ok(());
    }
    let values: &[Value] = statement.values.as_ref().map_or(&[], |values| values.0.as_slice());
    match problem(&statement.sql, values, statement.db_backend, tenant, &registered) {
        None => Ok(()),
        Some(table) => {
            drop(registered);
            metrics::counter!("kernel_tenant_guard_blocked_total").increment(1);
            // Chữ câu có tham số `?`/`$n`, không có giá trị: ghi log được, giúp tìm câu thiếu lọc.
            let sql: String = statement.sql.chars().take(400).collect();
            tracing::error!(
                table = %table,
                sql = %sql,
                "a statement on a tenant handle touches a tenant table without filtering by the tenant; refused"
            );
            Err(Error::internal(format!(
                "statement on a tenant handle reads or writes `{table}` without `tenant_id = <tenant>`; \
                 build it with the `db` query builder or add the tenant filter: {sql}"
            )))
        }
    }
}

/// Checks `statement` before a handle of `ControlPlane::tenant` runs it (`control_plane_rows`): it must not touch a
/// tenant table that is not a declared control-plane table — the tenant's own tables are in the tenant's database,
/// whatever filter the statement carries. Covers what the query builder does not build: hand-written SQL,
/// kernel functions through `Executor`.
pub(crate) fn check_control_plane(
    control_plane_rows: bool,
    statement: &Statement,
) -> Result<(), Error> {
    if !control_plane_rows {
        return Ok(());
    }
    let registered = tenant_tables().read().unwrap_or_else(PoisonError::into_inner);
    let outside =
        tokens(&statement.sql, statement.db_backend).into_iter().find_map(|token| match token {
            Token::Name(name)
                if registered.contains(&name) && !super::check::is_control_plane(&name) =>
            {
                Some(name)
            }
            _ => None,
        });
    drop(registered);
    match outside {
        None => Ok(()),
        Some(table) => {
            metrics::counter!("kernel_tenant_guard_blocked_total").increment(1);
            tracing::error!(table = %table, "a statement on a control-plane tenant handle touches a tenant table; refused");
            Err(super::record::outside_control_plane(&table))
        }
    }
}

// Từ không bao giờ là alias của bảng (từ khoá có thể đứng ngay sau tên bảng).
const NOT_ALIAS: &[&str] = &[
    "all",
    "and",
    "as",
    "asc",
    "by",
    "case",
    "conflict",
    "cross",
    "default",
    "delete",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "exists",
    "for",
    "from",
    "full",
    "group",
    "having",
    "in",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "lateral",
    "left",
    "limit",
    "natural",
    "not",
    "nulls",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "returning",
    "right",
    "select",
    "set",
    "then",
    "union",
    "update",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
];

/// One place a tenant table is used as a table (not as the qualifier of a column).
struct Reference {
    table: String,
    /// The name the statement filters it by: its alias, or the table's own name.
    binding: String,
    /// The target of `INSERT INTO`.
    into: bool,
}

// Bảng cấp khách đầu tiên mà câu chạm mà không lọc; `None` khi câu đạt. Đếm theo TỪNG LẦN bảng được dùng làm bảng
// (sau FROM / JOIN / UPDATE / INTO / USING, trong subquery, ở mỗi vế UNION…), không theo số bảng khác nhau: mỗi lần
// phải có một vế `<tên gắn>.tenant_id = <tham số của khách>` riêng (tên gắn = alias, hay chính tên bảng), hay một vế
// không ghi bảng `tenant_id = <tham số>` (mỗi vế như vậy chỉ dùng được cho một lần).
fn problem(
    sql: &str,
    values: &[Value],
    backend: DbBackend,
    tenant: Uuid,
    registered: &BTreeSet<String>,
) -> Option<String> {
    let tokens = tokens(sql, backend);
    let name_at = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    let mut references = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Token::Name(name) = token else { continue };
        // `"t"."cột"`: tên bảng làm tiền tố của cột, không phải một lần dùng bảng.
        if !registered.contains(name.as_str()) || tokens.get(index + 1) == Some(&Token::Dot) {
            continue;
        }
        let into = index.checked_sub(1).and_then(name_at) == Some("into");
        let mut next = index + 1;
        if name_at(next) == Some("as") {
            next += 1;
        }
        let binding = match name_at(next) {
            Some(alias) if !NOT_ALIAS.contains(&alias) && !registered.contains(alias) => {
                alias.to_owned()
            }
            _ => name.clone(),
        };
        references.push(Reference { table: name.clone(), binding, into });
    }
    if references.is_empty() {
        return None;
    }
    let is_tenant = |index: usize| matches!(values.get(index), Some(Value::Uuid(Some(value))) if *value == tenant);
    let tenant_bound =
        values.iter().any(|value| matches!(value, Value::Uuid(Some(v)) if *v == tenant));
    // Mỗi vế `tenant_id = <tham số của khách>` (hay đảo hai vế), với tên gắn ở trước dấu chấm nếu có.
    let mut qualified: Vec<String> = Vec::new();
    let mut unqualified = 0_usize;
    let column_at = |index: usize| name_at(index) == Some("tenant_id");
    let bound_at =
        |index: usize| matches!(tokens.get(index), Some(Token::Placeholder(i)) if is_tenant(*i));
    let assignments = assignments(&tokens);
    // `ON CONFLICT … DO UPDATE`: nhánh cập nhật chạm dòng đang có, nên cũng phải lọc khách.
    let do_update = tokens
        .windows(2)
        .any(|pair| matches!(pair, [Token::Name(a), Token::Name(b)] if a == "do" && b == "update"));
    // Gán `tenant_id` trong SET (UPDATE hay `DO UPDATE`) chỉ được gán chính khách của handle — một tham số gắn khách
    // đó, hay `excluded.tenant_id` (giá trị dòng INSERT, đã kiểm ở dưới). Gán giá trị khác đẩy dòng sang khách khác.
    for (index, token) in tokens.iter().enumerate() {
        if *token != Token::Equals || index == 0 || !assignments[index] || !column_at(index - 1) {
            continue;
        }
        let ends = |at: usize| match tokens.get(at) {
            None | Some(Token::Comma | Token::Close) => true,
            Some(Token::Name(name)) => ["where", "from", "returning"].contains(&name.as_str()),
            _ => false,
        };
        let own_tenant = bound_at(index + 1) && ends(index + 2);
        let excluded = do_update
            && name_at(index + 1) == Some("excluded")
            && tokens.get(index + 2) == Some(&Token::Dot)
            && column_at(index + 3)
            && ends(index + 4);
        if !own_tenant && !excluded {
            let table =
                references.first().map_or_else(|| "tenant_id".to_owned(), |r| r.table.clone());
            return Some(table);
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        // `SET tenant_id = ?` của UPDATE / `DO UPDATE` là gán giá trị, không phải lọc.
        if *token != Token::Equals || index == 0 || assignments[index] {
            continue;
        }
        let column = if column_at(index - 1) && bound_at(index + 1) {
            Some(index - 1)
        } else if bound_at(index - 1) && column_at(index + 1) {
            Some(index + 1)
        } else {
            None
        };
        let Some(column) = column else { continue };
        let qualifier = column
            .checked_sub(2)
            .filter(|_| tokens.get(column - 1) == Some(&Token::Dot))
            .and_then(name_at);
        match qualifier {
            Some(qualifier) => qualified.push(qualifier.to_owned()),
            None => unqualified += 1,
        }
    }
    let names_column =
        tokens.iter().any(|token| matches!(token, Token::Name(name) if name == "tenant_id"));
    for reference in &references {
        if reference.into {
            // Bảng đích của `INSERT`: ghi cột `tenant_id` với giá trị của khách — với `VALUES`, đúng ở vị trí của
            // cột đó trong MỌI dòng.
            let rows_fit = match insert_tenant_values(&tokens) {
                Some(values) => {
                    !values.is_empty() && values.iter().all(|value| value.is_some_and(is_tenant))
                }
                None => names_column && tenant_bound,
            };
            if !rows_fit {
                return Some(reference.table.clone());
            }
            if !do_update {
                continue;
            }
        }
        if let Some(found) = qualified.iter().position(|qualifier| *qualifier == reference.binding)
        {
            qualified.swap_remove(found);
        } else if unqualified > 0 {
            unqualified -= 1;
        } else {
            return Some(reference.table.clone());
        }
    }
    None
}

// Với mỗi token: có phải dấu `=` của một phép gán trong `SET` (cùng độ sâu ngoặc với `SET`, tới WHERE / FROM /
// RETURNING / hết câu hay đóng ngoặc ra ngoài) không. Subquery trong `SET` sâu hơn nên lọc trong nó vẫn được tính.
fn assignments(tokens: &[Token]) -> Vec<bool> {
    let mut marks = vec![false; tokens.len()];
    let mut depth = 0_usize;
    let mut set_at: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => {
                if set_at == Some(depth) {
                    set_at = None;
                }
                depth = depth.saturating_sub(1);
            }
            Token::Name(name) if name == "set" => set_at = Some(depth),
            Token::Name(name)
                if set_at == Some(depth)
                    && ["where", "from", "returning"].contains(&name.as_str()) =>
            {
                set_at = None;
            }
            Token::Equals if set_at == Some(depth) => marks[index] = true,
            _ => {}
        }
    }
    marks
}

// `INSERT INTO t (…, tenant_id, …) VALUES (…), (…)`: chỉ số tham số ở vị trí cột `tenant_id` của từng dòng (`None`
// khi chỗ đó không phải một tham số). `None` cả hàm khi câu không có dạng đó (`INSERT … SELECT`, thiếu danh sách cột).
fn insert_tenant_values(tokens: &[Token]) -> Option<Vec<Option<usize>>> {
    let into =
        tokens.iter().position(|token| matches!(token, Token::Name(name) if name == "into"))?;
    // Tên bảng rồi danh sách cột trong ngoặc.
    let mut index = into + 2;
    if tokens.get(index) != Some(&Token::Open) {
        return None;
    }
    let mut column = None;
    let mut position = 0;
    index += 1;
    loop {
        match tokens.get(index)? {
            Token::Close => break,
            Token::Comma => position += 1,
            Token::Name(name) if name == "tenant_id" => column = Some(position),
            _ => {}
        }
        index += 1;
    }
    let column = column?;
    index += 1;
    if !matches!(tokens.get(index), Some(Token::Name(name)) if name == "values") {
        return None;
    }
    index += 1;
    let mut rows = Vec::new();
    while tokens.get(index) == Some(&Token::Open) {
        // Một dòng: các phần tách bằng dấu phẩy ở độ sâu 1.
        let (mut depth, mut position, mut parts) = (1_usize, 0_usize, Vec::<Vec<&Token>>::new());
        parts.push(Vec::new());
        index += 1;
        while depth > 0 {
            let token = tokens.get(index)?;
            match token {
                Token::Open => depth += 1,
                Token::Close => depth -= 1,
                Token::Comma if depth == 1 => {
                    position += 1;
                    parts.push(Vec::new());
                }
                _ => {}
            }
            if depth > 0
                && !(depth == 1 && *token == Token::Comma)
                && let Some(part) = parts.get_mut(position)
            {
                part.push(token);
            }
            index += 1;
        }
        rows.push(match parts.get(column).map(Vec::as_slice) {
            Some([Token::Placeholder(value)]) => Some(*value),
            _ => None,
        });
        if tokens.get(index) == Some(&Token::Comma) {
            index += 1;
        }
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TENANT: Uuid = Uuid::from_u128(7);
    const OTHER: Uuid = Uuid::from_u128(8);

    // Sổ bảng cấp khách đọc schema trên database chính: bản sao đọc trễ (chưa có bảng vừa tạo) từng làm bảng đó lọt
    // khỏi chốt chặn — câu thiếu lọc khách trên nó đi thẳng tới database.
    #[tokio::test]
    async fn bang_khach_doc_tren_database_chinh_khi_co_ban_sao_doc() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let mut pairs = vec![("DATABASE_URL", test.url().to_owned())];
            if test.url().starts_with("postgres") {
                pairs.push(("DATABASE_READ_URL", test.extra_database().await.unwrap()));
            }
            let source = crate::config::ConfigSource::from_pairs(
                pairs.iter().map(|(name, value)| (*name, value.as_str())),
            );
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = crate::database::Database::connect(&reader.finish(config).unwrap().0)
                .await
                .unwrap();
            let backend = database.write().get_database_backend();
            let create =
                "CREATE TABLE tmodguard_items (id INTEGER PRIMARY KEY, tenant_id uuid NOT NULL)";
            use sea_orm::ConnectionTrait as _;
            database
                .write()
                .execute_raw(crate::database::statement(backend, create, Vec::<Value>::new()))
                .await
                .unwrap();

            register_live_tenant_tables(&database).await.unwrap();

            let unfiltered = crate::database::statement(
                backend,
                "SELECT id FROM tmodguard_items",
                Vec::<Value>::new(),
            );
            assert!(check(Some(TENANT), &unfiltered).is_err(), "the new tenant table is guarded");
            let problems = super::super::check::problems(
                &database,
                "tmodguard",
                &[super::super::check::RecordInfo {
                    table: "tmodguard_items",
                    tenant: true,
                    columns: &["id", "tenant_id"],
                    nullable: &[false, false],
                    soft_delete: false,
                }],
                &[],
            )
            .await
            .unwrap();
            assert!(problems.is_empty(), "{problems:?}");
        })
        .await
        .unwrap();
    }

    fn registered() -> BTreeSet<String> {
        ["notes_note", "notes_tag"].into_iter().map(str::to_owned).collect()
    }

    fn uuid(value: Uuid) -> Value {
        Value::Uuid(Some(value))
    }

    fn sqlite(sql: &str, values: &[Value]) -> Option<String> {
        problem(sql, values, DbBackend::Sqlite, TENANT, &registered())
    }

    fn postgres(sql: &str, values: &[Value]) -> Option<String> {
        problem(sql, values, DbBackend::Postgres, TENANT, &registered())
    }

    #[test]
    fn cau_cua_bo_dung_cau_dat_tren_ca_hai_database() {
        let select = r#"SELECT "notes_note"."id" FROM "notes_note" WHERE "notes_note"."id" = ? AND "notes_note"."tenant_id" = ?"#;
        assert_eq!(sqlite(select, &[uuid(OTHER), uuid(TENANT)]), None);
        let select = select.replacen('?', "$1", 1).replacen('?', "$2", 1);
        assert_eq!(postgres(&select, &[uuid(OTHER), uuid(TENANT)]), None);
        let update = r#"UPDATE "notes_note" SET "title" = $1 WHERE "notes_note"."tenant_id" = $2"#;
        assert_eq!(postgres(update, &["x".into(), uuid(TENANT)]), None);
        let insert = r#"INSERT INTO "notes_note" ("id", "tenant_id", "title") VALUES (?, ?, ?)"#;
        assert_eq!(sqlite(insert, &[uuid(OTHER), uuid(TENANT), "x".into()]), None);
        // Bảng không phải cấp khách: không kiểm.
        assert_eq!(sqlite(r#"SELECT 1 FROM "kernel_outbox""#, &[]), None);
    }

    #[test]
    fn thieu_loc_khach_bi_chan() {
        // Chọn cột `tenant_id` nhưng không lọc theo nó.
        let select =
            r#"SELECT "notes_note"."tenant_id" FROM "notes_note" WHERE "notes_note"."id" = ?"#;
        assert_eq!(sqlite(select, &[uuid(TENANT)]).as_deref(), Some("notes_note"));
        // Lọc theo khách khác.
        let other = r#"DELETE FROM "notes_note" WHERE "notes_note"."tenant_id" = $1"#;
        assert_eq!(postgres(other, &[uuid(OTHER)]).as_deref(), Some("notes_note"));
        // Nối hai bảng của khách, chỉ lọc một.
        let join = r#"SELECT 1 FROM "notes_note" JOIN "notes_tag" ON "notes_tag"."note_id" = "notes_note"."id" WHERE "notes_note"."tenant_id" = ?"#;
        assert_eq!(sqlite(join, &[uuid(TENANT)]).as_deref(), Some("notes_tag"));
        // `INSERT` không ghi `tenant_id`, hay ghi khách khác.
        let insert = r#"INSERT INTO "notes_note" ("id", "title") VALUES (?, ?)"#;
        assert_eq!(sqlite(insert, &[uuid(TENANT), "x".into()]).as_deref(), Some("notes_note"));
        let insert = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?)"#;
        assert_eq!(sqlite(insert, &[uuid(OTHER), uuid(OTHER)]).as_deref(), Some("notes_note"));
        // `>=` không phải lọc; chữ hoa của SQL viết tay vẫn nhận ra tên bảng.
        let bigger = "SELECT 1 FROM NOTES_NOTE WHERE TENANT_ID >= ?";
        assert_eq!(sqlite(bigger, &[uuid(TENANT)]).as_deref(), Some("notes_note"));
    }

    #[test]
    fn sql_viet_tay_comment_va_chuoi_khong_lua_duoc() {
        let hand =
            "SELECT count(*) FROM notes_note n WHERE n.tenant_id = ? AND n.title = 'tenant_id = ?'";
        assert_eq!(sqlite(hand, &[uuid(TENANT), "x".into()]), None);
        // Lọc nằm trong comment: không tính.
        let commented = "SELECT 1 FROM notes_note -- WHERE tenant_id = ?\n";
        assert_eq!(sqlite(commented, &[uuid(TENANT)]).as_deref(), Some("notes_note"));
        let block = "SELECT 1 FROM notes_note /* tenant_id = $1 */";
        assert_eq!(postgres(block, &[uuid(TENANT)]).as_deref(), Some("notes_note"));
        // Lọc nằm trong chuỗi: không tính.
        let quoted = "SELECT 1 FROM notes_note WHERE title = 'tenant_id = ?' AND id = ?";
        assert_eq!(sqlite(quoted, &[uuid(TENANT)]).as_deref(), Some("notes_note"));
        // Ép kiểu của Postgres và tên trong ngoặc kép có dấu nháy kép bên trong.
        let cast = r#"SELECT "a""b" FROM notes_note WHERE $1::uuid = tenant_id"#;
        assert_eq!(postgres(cast, &[uuid(TENANT)]), None);
    }

    // Bốn câu kiểm độc lập dò ra: mỗi lần dùng bảng phải có vế lọc riêng, kể cả khi cùng một bảng.
    #[test]
    fn moi_lan_dung_bang_phai_loc_rieng() {
        let t = || uuid(TENANT);
        // Subquery cùng bảng không lọc: đọc vị trí lớn nhất của MỌI khách.
        let sub = "UPDATE notes_note SET position = (SELECT max(position) FROM notes_note) WHERE tenant_id = ?";
        assert_eq!(sqlite(sub, &[t()]).as_deref(), Some("notes_note"));
        let sub_ok = "UPDATE notes_note SET position = (SELECT max(position) FROM notes_note WHERE tenant_id = ?) WHERE tenant_id = ?";
        assert_eq!(sqlite(sub_ok, &[t(), t()]), None);
        // Nối bảng với chính nó, chỉ lọc một phía.
        let self_join = "SELECT a.id FROM notes_note a JOIN notes_note b ON b.id = a.parent_id WHERE a.tenant_id = $1";
        assert_eq!(postgres(self_join, &[t()]).as_deref(), Some("notes_note"));
        let self_join_ok = "SELECT a.id FROM notes_note AS a JOIN notes_note AS b ON b.id = a.parent_id WHERE a.tenant_id = $1 AND b.tenant_id = $2";
        assert_eq!(postgres(self_join_ok, &[t(), t()]), None);
        // Vế sau của UNION không lọc.
        let union = "SELECT id FROM notes_note WHERE tenant_id = ? UNION SELECT id FROM notes_note";
        assert_eq!(sqlite(union, &[t()]).as_deref(), Some("notes_note"));
        // Nối hai bảng nhưng lọc hai lần trên cùng một alias.
        let twice = "SELECT n.id FROM notes_note n JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = ? AND n.tenant_id = ?";
        assert_eq!(sqlite(twice, &[t(), t()]).as_deref(), Some("notes_tag"));
        let both = "SELECT n.id FROM notes_note n JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = ? AND g.tenant_id = ?";
        assert_eq!(sqlite(both, &[t(), t()]), None);
    }

    #[test]
    fn upsert_do_update_phai_loc_khach() {
        let t = || uuid(TENANT);
        let bare = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO UPDATE SET "title" = "excluded"."title""#;
        assert_eq!(sqlite(bare, &[uuid(OTHER), t()]).as_deref(), Some("notes_note"));
        let guarded = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO UPDATE SET "title" = "excluded"."title" WHERE "notes_note"."tenant_id" = ?"#;
        assert_eq!(sqlite(guarded, &[uuid(OTHER), t(), t()]), None);
        let nothing = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO NOTHING"#;
        assert_eq!(sqlite(nothing, &[uuid(OTHER), t()]), None);
    }

    // Bộ câu dò của kiểm độc lập lần 2: 10 câu phải bị chặn, 1 câu (EXISTS sang bảng khác) cũng bị chặn; mỗi
    // câu thử với cả cách viết tham số của SQLite (`?`) và Postgres (`$n`).
    #[test]
    fn bo_cau_do_kiem_doc_lap() {
        let probes: [(&str, usize); 11] = [
            (
                "UPDATE notes_note SET position = (SELECT max(position) FROM notes_note) WHERE tenant_id = ?",
                1,
            ),
            (
                "SELECT a.id FROM notes_note a JOIN notes_note b ON b.id = a.parent_id WHERE a.tenant_id = ?",
                1,
            ),
            ("SELECT id FROM notes_note WHERE tenant_id = ? UNION SELECT id FROM notes_note", 1),
            (
                "SELECT n.id FROM notes_note n JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = ? AND n.tenant_id = ?",
                2,
            ),
            (
                "WITH x AS (SELECT id FROM notes_note) SELECT id FROM notes_note WHERE tenant_id = ? AND id IN (SELECT id FROM x)",
                1,
            ),
            (
                "SELECT id FROM notes_note WHERE tenant_id = ? AND parent_id IN (SELECT id FROM notes_note)",
                1,
            ),
            (
                "SELECT id FROM notes_note n WHERE n.tenant_id = ? AND EXISTS (SELECT 1 FROM notes_note m WHERE m.id = n.parent_id)",
                1,
            ),
            (
                "INSERT INTO notes_note (id, tenant_id, title) SELECT id, ?, title FROM notes_note",
                1,
            ),
            (
                "DELETE FROM notes_note USING notes_tag WHERE notes_note.tenant_id = ? AND notes_tag.note_id = notes_note.id",
                1,
            ),
            (
                "INSERT INTO notes_note (id, tenant_id) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET title = excluded.title",
                2,
            ),
            (
                "SELECT id FROM notes_note n WHERE n.tenant_id = ? AND EXISTS (SELECT 1 FROM notes_tag g WHERE g.note_id = n.id)",
                1,
            ),
        ];
        for (sql, count) in probes {
            let values = vec![uuid(TENANT); count];
            assert!(sqlite(sql, &values).is_some(), "SQLite let through: {sql}");
            let mut numbered = String::new();
            let mut n = 0;
            for c in sql.chars() {
                if c == '?' {
                    n += 1;
                    numbered.push_str(&format!("${n}"));
                } else {
                    numbered.push(c);
                }
            }
            assert!(postgres(&numbered, &values).is_some(), "Postgres let through: {numbered}");
        }
    }

    // Kiểm độc lập lần 3: gán `tenant_id` trong SET không phải lọc; tên viết hoa; vị trí giá trị của INSERT.
    #[test]
    fn gan_trong_set_va_vi_tri_insert_khong_lua_duoc() {
        let t = || uuid(TENANT);
        // `ActiveModel::update` đủ trường: gán `tenant_id` = khách A cho dòng chọn theo id (của khách B).
        let pull =
            r#"UPDATE "notes_note" SET "tenant_id" = ?, "title" = ? WHERE "notes_note"."id" = ?"#;
        assert_eq!(sqlite(pull, &[t(), "x".into(), uuid(OTHER)]).as_deref(), Some("notes_note"));
        let pull_pg = r#"UPDATE "notes_note" SET "tenant_id" = $1, "title" = $2 WHERE "notes_note"."id" = $3"#;
        assert_eq!(
            postgres(pull_pg, &[t(), "x".into(), uuid(OTHER)]).as_deref(),
            Some("notes_note")
        );
        let upsert = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO UPDATE SET "tenant_id" = ?"#;
        assert_eq!(sqlite(upsert, &[uuid(OTHER), t(), t()]).as_deref(), Some("notes_note"));
        // Có lọc thật sau SET: đạt; lọc trong subquery của SET vẫn tính cho subquery.
        let scoped = r#"UPDATE "notes_note" SET "tenant_id" = ?, "title" = ? WHERE "notes_note"."id" = ? AND "notes_note"."tenant_id" = ?"#;
        assert_eq!(sqlite(scoped, &[t(), "x".into(), uuid(OTHER), t()]), None);
        let sub = "UPDATE notes_note SET position = (SELECT max(position) FROM notes_note WHERE tenant_id = ?) WHERE tenant_id = ?";
        assert_eq!(sqlite(sub, &[t(), t()]), None);
        // Tên bảng trong ngoặc kép viết hoa vẫn là bảng của khách.
        assert_eq!(sqlite(r#"SELECT 1 FROM "NOTES_NOTE""#, &[]).as_deref(), Some("notes_note"));
        // INSERT: giá trị của khách phải ở đúng cột `tenant_id`, ở mọi dòng.
        let swapped = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?)"#;
        assert_eq!(sqlite(swapped, &[t(), uuid(OTHER)]).as_deref(), Some("notes_note"));
        let rows = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?), (?, ?)"#;
        assert_eq!(
            sqlite(rows, &[uuid(OTHER), t(), uuid(OTHER), uuid(OTHER)]).as_deref(),
            Some("notes_note")
        );
        assert_eq!(sqlite(rows, &[uuid(OTHER), t(), uuid(OTHER), t()]), None);
        let rows_pg = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES ($1, $2), ($3, $4)"#;
        assert_eq!(postgres(rows_pg, &[uuid(OTHER), t(), uuid(OTHER), t()]), None);
    }

    // Chiều "đẩy": câu có lọc khách đúng nhưng gán `tenant_id` sang khách khác trong SET — dòng của mình chuyển sang
    // khách khác. Chỉ được gán chính khách của handle (tham số gắn khách đó, hay `excluded.tenant_id` của upsert).
    #[test]
    fn gan_tenant_id_sang_khach_khac_bi_chan() {
        let t = || uuid(TENANT);
        let push = "UPDATE notes_note SET tenant_id = ? WHERE tenant_id = ?";
        assert_eq!(sqlite(push, &[uuid(OTHER), t()]).as_deref(), Some("notes_note"));
        let push_pg = "UPDATE notes_note SET title = $1, tenant_id = $2::uuid WHERE tenant_id = $3";
        assert_eq!(
            postgres(push_pg, &["x".into(), uuid(OTHER), t()]).as_deref(),
            Some("notes_note")
        );
        // Giá trị không phải tham số (hằng, biểu thức, cột khác) cũng bị chặn.
        for value in ["'x'", "? || ''", "parent_id", "(SELECT ?)"] {
            let sql = format!("UPDATE notes_note SET tenant_id = {value} WHERE tenant_id = ?");
            assert!(sqlite(&sql, &[t(), t()]).is_some(), "let through: {sql}");
        }
        let upsert = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO UPDATE SET "tenant_id" = ? WHERE "notes_note"."tenant_id" = ?"#;
        assert_eq!(
            sqlite(upsert, &[uuid(OTHER), t(), uuid(OTHER), t()]).as_deref(),
            Some("notes_note")
        );
        // Gán đúng khách của handle: đạt.
        assert_eq!(sqlite(push, &[t(), t()]), None);
        assert_eq!(postgres(push_pg, &["x".into(), t(), t()]), None);
        let excluded = r#"INSERT INTO "notes_note" ("id", "tenant_id") VALUES (?, ?) ON CONFLICT ("id") DO UPDATE SET "tenant_id" = "excluded"."tenant_id" WHERE "notes_note"."tenant_id" = ?"#;
        assert_eq!(sqlite(excluded, &[uuid(OTHER), t(), t()]), None);
        // `excluded` ngoài upsert không phải dòng vừa chèn.
        let fake = "UPDATE notes_note SET tenant_id = excluded.tenant_id FROM excluded WHERE notes_note.tenant_id = ?";
        assert!(sqlite(fake, &[t()]).is_some());
    }
}
