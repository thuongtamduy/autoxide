//! Unquoted keywords that the databases also accept as names, for the runtime tenant guard: each one is read as the
//! keyword only where the keyword can stand, as a name ([`Token::Quoted`]) where only a name can stand, and refused
//! ([`Token::Ambiguous`]) where the guard cannot tell. Split from `tokens.rs` by responsibility.
//!
//! Without this, a column named like a clause keyword opens a clause that is not there: on Postgres
//! `… WHERE n.tenant_id = $1 AND set OR true` hid the `OR` from the filter (`set`, `values` are column names there); on
//! SQLite the same with `do`, `left`, `natural`, `window`, and `end` closed a `CASE` early.

use sea_orm::DbBackend;

use super::Token;

// Từ nối phép nối của SQLite (cũng là tên được): là từ khoá khi đứng trong chuỗi `… JOIN`.
const JOIN_WORDS: &[&str] = &["left", "right", "full", "inner", "cross", "natural", "outer"];

// Từ đứng ngay trước một toán hạng (SQLite): `end` sau chúng là tên cột, không phải `END` đóng `CASE`. Gồm cả từ vừa là
// từ khoá vừa là tên được (`like`, `match`, `over`, `filter`): đọc thành tên thì `CASE` kéo dài hơn thật — chỉ chặt hơn.
const BEFORE_OPERAND: &[&str] = &[
    "and",
    "or",
    "not",
    "is",
    "in",
    "like",
    "glob",
    "regexp",
    "match",
    "escape",
    "between",
    "case",
    "when",
    "then",
    "else",
    "collate",
    "from",
    "over",
    "filter",
    "as",
    "by",
    "distinct",
    "exists",
    "select",
    "where",
    "on",
    "having",
    "set",
    "values",
    "into",
    "returning",
    "limit",
    "offset",
    "using",
];

/// Reclassifies, in place, the unquoted keywords of `tokens` that `backend` also accepts as names.
pub(super) fn classify(tokens: &mut [Token], backend: DbBackend) {
    // Chỉ quét `UPDATE … SET` khi câu Postgres có `set` (đa số câu không có).
    let has_set = backend == DbBackend::Postgres
        && tokens.iter().any(|token| matches!(token, Token::Name(name) if name == "set"));
    let update_sets = if has_set { update_sets(tokens, backend) } else { Vec::new() };
    // Số `CASE` đang mở ở mỗi tầng ngoặc (SQLite: để biết `end` nào đóng `CASE`).
    let mut open_cases: Vec<usize> = vec![0];
    for index in 0..tokens.len() {
        match tokens[index] {
            Token::Open => open_cases.push(0),
            Token::Close if open_cases.len() > 1 => {
                open_cases.pop();
            }
            _ => {}
        }
        let Token::Name(word) = &tokens[index] else { continue };
        let word = word.as_str();
        let before = index.checked_sub(1).map(|at| &tokens[at]);
        // Sau `.` chỉ có tên (cả hai database nhận mọi từ khoá ở đó: `v.end`, `v.and`, `g.where`, cả phần giữa của
        // `s.end.cột`): đọc thành tên, để không từ khoá nào (`END` của `CASE`, `AND` của `BETWEEN`, `WHERE` hết
        // `SET`…) bị đọc nhầm. Giữ `tenant_id` (cột khách); tên bảng khách sau `.` thì chốt chặn từ chối.
        if matches!(before, Some(Token::Dot)) && word != "tenant_id" {
            tokens[index] = Token::Quoted(word.to_owned());
            continue;
        }
        let next = tokens.get(index + 1);
        let next_word = |offset: usize| match tokens.get(index + offset) {
            Some(Token::Name(name)) => Some(name.as_str()),
            _ => None,
        };
        // `x.set`, `AS set`: chỗ của một tên.
        let named = matches!(before, Some(Token::Dot))
            || matches!(before, Some(Token::Name(name)) if name == "as");
        let class = match (backend, word) {
            (_, "case") => {
                if let Some(open) = open_cases.last_mut() {
                    *open += 1;
                }
                continue;
            }
            // `ON CONFLICT (…)`, `ON CONFLICT DO`, `ON CONFLICT ON CONSTRAINT`; chỗ khác là cột (`ON conflict AND …` của
            // một phép nối). `ON conflict(…)` (hàm) mà phép nối đang chờ `ON` thì `scopes` từ chối.
            (_, "conflict") => {
                let keyword = !named
                    && matches!(before, Some(Token::Name(name)) if name == "on")
                    && (next == Some(&Token::Open) || matches!(next_word(1), Some("do" | "on")));
                keyword_or_name(keyword)
            }
            // Postgres: `set` chỉ là từ khoá ở đầu câu (lệnh `SET`) hay ngay sau đích của `UPDATE` / `DO UPDATE`.
            (DbBackend::Postgres, "set") => {
                if index == 0 || update_sets.contains(&index) {
                    continue;
                }
                if named { Class::Name } else { Class::Ambiguous }
            }
            // Postgres: `values` không là tên hàm được, nên `values (` luôn là từ khoá; `DEFAULT VALUES` cũng vậy.
            (DbBackend::Postgres, "values") => keyword_or_name(
                !named
                    && (next == Some(&Token::Open)
                        || matches!(before, Some(Token::Name(name)) if name == "default")),
            ),
            (DbBackend::Sqlite, "do") => {
                keyword_or_name(!named && matches!(next_word(1), Some("update" | "nothing")))
            }
            (DbBackend::Sqlite, "window") => keyword_or_name(
                !named
                    && matches!(next, Some(Token::Name(_) | Token::Quoted(_)))
                    && next_word(2) == Some("as"),
            ),
            // Postgres: `full`, `inner`, `cross`, `natural`, `outer` là tên hàm được (module tự tạo); từ khoá không bao
            // giờ đứng ngay trước `(` — `natural(1)` là hàm, không mở phép nối (để `OR` sau nó lộ ra). `left(…)` /
            // `right(…)`: `opens_clause` đã coi là hàm.
            (DbBackend::Postgres, word)
                if JOIN_WORDS.contains(&word)
                    && !matches!(word, "left" | "right")
                    && next == Some(&Token::Open) =>
            {
                Class::Name
            }
            // `join(` (cả hai database): phép nối với bảng dẫn xuất ngay sau một mục `FROM` (tên bảng / tên gắn, ngoặc
            // đóng, từ nối), hay hàm tên `join` (Postgres cho phép) trong một biểu thức — sau từ khoá / phép toán /
            // toán hạng khác. Không đọc chắc thì từ chối.
            (_, "join") if next == Some(&Token::Open) => {
                let after_item = match before {
                    Some(Token::Close | Token::Quoted(_)) => true,
                    Some(Token::Name(name)) => {
                        JOIN_WORDS.contains(&name.as_str())
                            || !(BEFORE_OPERAND.contains(&name.as_str())
                                || NOT_ALIAS.contains(&name.as_str()))
                    }
                    _ => false,
                };
                if named || !after_item { Class::Ambiguous } else { continue }
            }
            (DbBackend::Sqlite, word) if JOIN_WORDS.contains(&word) => {
                // `left(…)` / `right(…)`: hàm — giữ nguyên, `opens_clause` không coi là mệnh đề.
                if !named && matches!(word, "left" | "right") && next == Some(&Token::Open) {
                    continue;
                }
                keyword_or_name(
                    !named
                        && next_word(1)
                            .is_some_and(|after| after == "join" || JOIN_WORDS.contains(&after)),
                )
            }
            // SQLite: `END` đóng `CASE` đang mở ở cùng tầng, ngay sau một toán hạng; sau một phép toán (`THEN end`) hay
            // khi không có `CASE` nào mở, `end` là tên cột.
            (DbBackend::Sqlite, "end") => {
                let open = open_cases.last().copied().unwrap_or(0);
                let after_operand = match before {
                    Some(
                        Token::Close
                        | Token::Placeholder(_)
                        | Token::Text(_)
                        | Token::Number
                        | Token::Quoted(_),
                    ) => true,
                    Some(Token::Name(name)) => !BEFORE_OPERAND.contains(&name.as_str()),
                    _ => false,
                };
                if open > 0 && after_operand {
                    if let Some(open) = open_cases.last_mut() {
                        *open -= 1;
                    }
                    continue;
                }
                Class::Name
            }
            _ => continue,
        };
        let replacement = match class {
            Class::Keyword => continue,
            Class::Name => Token::Quoted(word.to_owned()),
            Class::Ambiguous => Token::Ambiguous,
        };
        tokens[index] = replacement;
    }
}

enum Class {
    Keyword,
    Name,
    Ambiguous,
}

fn keyword_or_name(keyword: bool) -> Class {
    if keyword { Class::Keyword } else { Class::Name }
}

// Vị trí của `set` ngay sau đích của một `UPDATE`: `UPDATE [ONLY] bảng [. bảng] [[AS] tên] SET`, SQLite thêm `UPDATE
// OR <cách> …` và `INDEXED BY i` / `NOT INDEXED`; `DO UPDATE SET`. `update` phải đứng ở chỗ một lệnh bắt đầu được (đầu
// câu, sau ngoặc, `DO`, `THEN`), không ở chỗ toán hạng (Postgres nhận `update` làm tên cột).
fn update_sets(tokens: &[Token], backend: DbBackend) -> Vec<usize> {
    let word = |index: usize| match tokens.get(index) {
        Some(Token::Name(name)) => Some(name.as_str()),
        _ => None,
    };
    // Tên bảng / tên gắn: tên thường không phải từ khoá mà chốt chặn đọc (và không phải `COLLATE`, nhận một tên sau nó).
    let ident = |index: usize| match tokens.get(index) {
        Some(Token::Quoted(_)) => true,
        Some(Token::Name(name)) => !NOT_ALIAS.contains(&name.as_str()) && name != "collate",
        _ => false,
    };
    let mut sets = Vec::new();
    for update in 0..tokens.len() {
        if word(update) != Some("update") {
            continue;
        }
        let starts = match update.checked_sub(1).map(|at| &tokens[at]) {
            None | Some(Token::Open | Token::Close) => true,
            Some(Token::Name(name)) => matches!(name.as_str(), "do" | "then"),
            _ => false,
        };
        if !starts {
            continue;
        }
        let mut at = update + 1;
        if word(at) == Some("set") {
            sets.push(at);
            continue;
        }
        if word(at) == Some("only") {
            at += 1;
        }
        if backend == DbBackend::Sqlite && word(at) == Some("or") {
            at += 2;
        }
        if !ident(at) {
            continue;
        }
        at += 1;
        while tokens.get(at) == Some(&Token::Dot) && ident(at + 1) {
            at += 2;
        }
        if word(at) == Some("as") {
            if !ident(at + 1) {
                continue;
            }
            at += 2;
        } else if ident(at) && word(at) != Some("set") {
            at += 1;
        }
        if backend == DbBackend::Sqlite {
            if word(at) == Some("indexed") && word(at + 1) == Some("by") && ident(at + 2) {
                at += 3;
            } else if word(at) == Some("not") && word(at + 1) == Some("indexed") {
                at += 2;
            }
        }
        if word(at) == Some("set") {
            sets.push(at);
        }
    }
    sets
}

// Hàm và view Postgres đọc dữ liệu của bảng mà không cần tên bảng trong chữ câu: đổ cả bảng / schema / database, thống
// kê cột, và hàm chạy SQL nhận ở dạng chuỗi (tham số gắn lúc chạy: chốt chặn không thấy nội dung).
pub(super) const DUMPS: &[&str] = &[
    "query_to_xml",
    "query_to_xmlschema",
    "query_to_xml_and_xmlschema",
    "cursor_to_xml",
    "cursor_to_xmlschema",
    "ts_stat",
    "ts_rewrite",
    "dblink",
    "dblink_exec",
    "dblink_open",
    "dblink_send_query",
    "table_to_xml",
    "table_to_xmlschema",
    "table_to_xml_and_xmlschema",
    "schema_to_xml",
    "schema_to_xmlschema",
    "schema_to_xml_and_xmlschema",
    "database_to_xml",
    "database_to_xmlschema",
    "database_to_xml_and_xmlschema",
    "pg_stats",
    "pg_stats_ext",
    "pg_stats_ext_exprs",
    "pg_statistic",
    "pg_statistic_ext_data",
    // Đọc thẳng tệp dữ liệu / trang của bảng (superuser, extension `pageinspect`).
    "pg_read_file",
    "pg_read_binary_file",
    "get_raw_page",
    // `pageinspect`: trang của bảng / index (khoá index gồm `tenant_id` và cột kế của mọi khách).
    "bt_page_items",
    "bt_page_stats",
    "bt_multi_page_stats",
    "bt_metap",
    "heap_page_items",
    "heap_page_item_attrs",
    "tuple_data_split",
    "brin_page_items",
    "gin_leafpage_items",
    "gist_page_items",
    "gist_page_items_bytea",
    "hash_page_items",
    // Đọc tệp của máy chủ vào large object; WAL và logical decoding (nội dung dòng của mọi khách).
    "lo_import",
    "pg_logical_slot_peek_changes",
    "pg_logical_slot_get_changes",
    "pg_logical_slot_peek_binary_changes",
    "pg_logical_slot_get_binary_changes",
    "pg_get_wal_block_info",
    "pg_get_wal_record_info",
    "pg_get_wal_records_info",
    // Số đếm của mọi khách (`reltuples`, `n_live_tup`…) và chữ câu đang chạy của phiên khác.
    "pg_class",
    "pg_stat_user_tables",
    "pg_stat_all_tables",
    "pg_stat_xact_user_tables",
    "pg_stat_xact_all_tables",
    "pg_statio_user_tables",
    "pg_statio_all_tables",
    "pg_stat_user_indexes",
    "pg_stat_all_indexes",
    "pg_stat_activity",
    "pg_stat_statements",
    "pg_stat_database",
    "pg_stat_database_conflicts",
    // Kích thước cả bảng (mọi khách).
    "pg_relation_size",
    "pg_total_relation_size",
    "pg_table_size",
    "pg_indexes_size",
    "pg_relpages",
];

// Tiền tố của họ hàm Postgres đọc số đếm / trang của cả bảng: `pg_stat_get_live_tuples($1::regclass)`,
// `pg_stat_get_activity(NULL)`, `pgstattuple(…)`, `pgstatindex(…)`.
pub(super) const DUMP_PREFIXES: &[&str] = &["pg_stat_get_", "pgstat"];

// Như `DUMPS`, của SQLite: bảng thống kê do `ANALYZE` (kernel chạy `PRAGMA optimize`) ghi — `sqlite_stat4` giữ mẫu
// giá trị cột có index của mọi khách — và bảng ảo đọc trang thô của tệp database.
pub(super) const SQLITE_DUMPS: &[&str] =
    &["sqlite_stat1", "sqlite_stat2", "sqlite_stat3", "sqlite_stat4", "sqlite_dbpage", "dbstat"];

// Từ không bao giờ là alias của bảng (từ khoá có thể đứng ngay sau tên bảng).
pub(super) const NOT_ALIAS: &[&str] = &[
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
    "fetch",
    "for",
    "from",
    "full",
    "group",
    "having",
    "in",
    "indexed",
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
    "tablesample",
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

// Từ đứng được ngay sau một bảng (và tên gắn của nó).
pub(super) const AFTER_TABLE: &[&str] = &[
    "cross",
    "default",
    "except",
    "fetch",
    "for",
    "full",
    "group",
    "having",
    "inner",
    "intersect",
    "join",
    "left",
    "limit",
    "natural",
    "offset",
    "on",
    "order",
    "returning",
    "right",
    "select",
    "set",
    "union",
    "using",
    "values",
    "where",
    "window",
];
