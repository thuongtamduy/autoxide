// Câu tấn công và câu hợp lệ từ các lượt kiểm độc lập: mỗi lỗi đã sửa có một test ở đây.

use super::*;

const TENANT: Uuid = Uuid::from_u128(7);

fn registered() -> BTreeSet<String> {
    ["notes_note", "notes_tag"].into_iter().map(str::to_owned).collect()
}

// Sổ chỉ mục "contains": `notes_note.title` có chỉ mục (như trigger kernel tạo).
fn indexes() -> std::collections::BTreeMap<String, String> {
    [("notes_note_title_text".to_owned(), "notes_note".to_owned())].into_iter().collect()
}

// Mọi tham số gắn khách của handle.
fn check(backend: DbBackend, sql: &str) -> Option<String> {
    let values: Vec<Value> = (0..8).map(|_| Value::Uuid(Some(TENANT))).collect();
    problem_in(sql, &values, backend, TENANT, &registered(), &indexes())
}

fn with(backend: DbBackend, sql: &str, values: &[Value]) -> Option<String> {
    problem_in(sql, values, backend, TENANT, &registered(), &indexes())
}

fn refused(backend: DbBackend, sql: &str) {
    assert!(check(backend, sql).is_some(), "lọt chốt chặn ({backend:?}): {sql}");
}

fn accepted(backend: DbBackend, sql: &str) {
    assert_eq!(check(backend, sql), None, "chặn nhầm ({backend:?}): {sql}");
}

// SQLite cho hai mục `FROM` trùng tên gắn; `c.tenant_id` tìm tới mục có cột đó. Vế lọc trong `ON` của phép nối ngoài
// chỉ lọc đúng bảng được nối (theo vị trí), không lọc bảng trùng tên ở bên được giữ.
#[test]
fn ten_gan_trung_khong_lam_ve_on_loc_ben_duoc_giu() {
    for sql in [
        "SELECT c.title FROM notes_note AS c LEFT JOIN (SELECT 1 AS k) c ON c.tenant_id = ?",
        "SELECT plain.title FROM notes_note AS plain LEFT JOIN plain ON plain.tenant_id = ?",
        "SELECT c.title FROM (SELECT 1 AS k) c RIGHT JOIN notes_note AS c ON c.tenant_id = ?",
        "SELECT c.title FROM plain c RIGHT JOIN notes_note AS c ON c.tenant_id = ?",
        "INSERT INTO notes_tag (id, tenant_id, title) SELECT c.id, c.tenant_id, c.title \
         FROM notes_note AS c LEFT JOIN (SELECT 1 AS k) c ON c.tenant_id = ?",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
    // Dạng đúng vẫn nhận: vế lọc trong `ON` lọc bảng được nối, bảng bên trái lọc ở `WHERE`.
    for sql in [
        "SELECT c.title FROM notes_note c LEFT JOIN notes_tag t ON t.tenant_id = ? WHERE c.tenant_id = ?",
        "SELECT c.title FROM notes_note c RIGHT JOIN notes_tag t ON c.tenant_id = ? WHERE t.tenant_id = ?",
    ] {
        accepted(DbBackend::Sqlite, sql);
    }
}

// Postgres: hàm / view đổ dữ liệu, cả khi ghi kèm schema; hàm chạy SQL nhận từ tham số.
#[test]
fn ham_do_du_lieu_va_chay_sql_dong_bi_tu_choi() {
    for sql in [
        "SELECT pg_catalog.schema_to_xml(current_schema(), true, false, '')",
        "SELECT pg_catalog.database_to_xml(true, false, '')",
        "SELECT tablename, most_common_vals::text FROM pg_catalog.pg_stats",
        r#"SELECT "pg_catalog"."pg_stats".tablename FROM "pg_catalog"."pg_stats""#,
    ] {
        refused(DbBackend::Postgres, sql);
    }
    for (sql, text) in [
        ("SELECT pg_catalog.table_to_xml($1::regclass, true, false, '')", "notes_note"),
        ("SELECT query_to_xml($1, true, false, '')", "SELECT * FROM notes_note"),
        ("SELECT * FROM ts_stat($1)", "SELECT to_tsvector(title) FROM notes_note"),
        ("SELECT ts_rewrite($1::tsquery, $2)", "SELECT t, s FROM notes_note"),
    ] {
        assert!(
            with(DbBackend::Postgres, sql, &[text.into(), text.into()]).is_some(),
            "lọt chốt chặn: {sql}"
        );
    }
}

// Postgres: lối thoát trong `E'…'` và hai chuỗi liền nhau (nối khi cách bởi xuống dòng) không giấu được tên bảng.
#[test]
fn ten_bang_giau_trong_chuoi_bi_tu_choi() {
    for sql in [
        r"SELECT query_to_xml(E'SELECT * FROM notes\u005fnote', true, false, '')",
        r"SELECT query_to_xml(E'SELECT * FROM notes\U0000005fnote', true, false, '')",
        r"SELECT query_to_xml(E'SELECT * FROM notes\x5fnote', true, false, '')",
        r"SELECT query_to_xml(E'SELECT * FROM notes\137note', true, false, '')",
        "SELECT xmlparse(document 'SELECT * FROM notes_'\n'note')",
        "SELECT 'a' -- c\n 'b'",
        // Lối thoát không ra một ký tự: không đọc chắc.
        r"SELECT E'\u12' FROM notes_note WHERE tenant_id = $1",
        r"SELECT E'\0' FROM notes_note WHERE tenant_id = $1",
    ] {
        refused(DbBackend::Postgres, sql);
    }
    accepted(DbBackend::Postgres, r"SELECT E'a\nb\\c\'d' FROM notes_note WHERE tenant_id = $1");
}

// Câu hợp lệ trước đây bị chặn nhầm.
#[test]
fn dang_hop_le_duoc_nhan() {
    for sql in [
        // INSERT trong CTE, không RETURNING: ngoặc đóng của CTE ngay sau các dòng.
        "WITH x AS (INSERT INTO notes_note (id, tenant_id) VALUES ($2, $1)) SELECT 1",
        // Phép tập hợp của các khối trong ngoặc làm mục `FROM`.
        "SELECT u.id FROM ((SELECT n.id FROM notes_note n WHERE n.tenant_id = $1) UNION ALL \
         (SELECT t.id FROM notes_tag t WHERE t.tenant_id = $1)) u",
        "SELECT u.id FROM (((SELECT n.id FROM notes_note n WHERE n.tenant_id = $1) UNION \
         (SELECT t.id FROM notes_tag t WHERE t.tenant_id = $1)) EXCEPT (SELECT 1)) u",
        // Tên gắn `AS` của phần chọn trong INSERT … SELECT.
        "INSERT INTO notes_tag (id, tenant_id, title) SELECT n.id, $1 AS tenant_id, n.title \
         FROM notes_note n WHERE n.tenant_id = $1",
        "INSERT INTO notes_tag (id, tenant_id, title) SELECT n.id, n.tenant_id AS tid, n.title \
         FROM notes_note n WHERE n.tenant_id = $1",
    ] {
        accepted(DbBackend::Postgres, sql);
    }
    // Vẫn chặn: một vế của phép tập hợp thiếu lọc; tên gắn thiếu `AS` (`$1 isnull` là phép toán).
    for sql in [
        "SELECT u.id FROM ((SELECT n.id FROM notes_note n WHERE n.tenant_id = $1) UNION ALL \
         (SELECT t.id FROM notes_tag t)) u",
        "INSERT INTO notes_tag (id, tenant_id, title) SELECT n.id, $1 isnull, n.title \
         FROM notes_note n WHERE n.tenant_id = $1",
        "WITH x AS (INSERT INTO notes_note (id, tenant_id) VALUES ($2, $3)) SELECT 1",
    ] {
        assert!(
            with(DbBackend::Postgres, sql, &[TENANT.into(), TENANT.into(), Uuid::nil().into()])
                .is_some(),
            "lọt chốt chặn: {sql}"
        );
    }
}

// Dạng hay gặp của bộ dựng câu / SQL viết tay: phải nhận; dạng tấn công đã biết: phải chặn.
#[test]
fn dang_thuong_gap_va_dang_tan_cong() {
    for (backend, p, q, r) in
        [(DbBackend::Postgres, "$1", "$2", "$3"), (DbBackend::Sqlite, "?", "?", "?")]
    {
        for sql in [
            format!(
                "SELECT n.id FROM notes_note n WHERE n.tenant_id = {p} AND (n.created_at, n.id) > ({q}, {r}) \
                 ORDER BY n.created_at, n.id LIMIT 10"
            ),
            format!(
                r#"SELECT "notes_note"."id" FROM "notes_note" WHERE "notes_note"."tenant_id" = {p} AND "notes_note"."id" IN (SELECT "notes_tag"."note_id" FROM "notes_tag" WHERE "notes_tag"."tenant_id" = {q})"#
            ),
            format!(
                "SELECT n.id FROM notes_note n LEFT JOIN notes_tag t ON t.note_id = n.id AND t.tenant_id = {p} \
                 WHERE n.tenant_id = {q}"
            ),
            format!(
                "SELECT count(*) FILTER (WHERE n.title IS NULL) FROM notes_note n WHERE n.tenant_id = {p}"
            ),
            format!("UPDATE notes_note SET title = {p} WHERE tenant_id = {q} RETURNING id"),
            format!(
                "DELETE FROM notes_note WHERE id IN (SELECT id FROM notes_note WHERE tenant_id = {p} LIMIT 10) \
                 AND tenant_id = {q}"
            ),
            format!(
                "SELECT n.tenant_id, count(*) FROM notes_note n WHERE n.tenant_id = {p} GROUP BY n.tenant_id"
            ),
            format!(
                "SELECT count(*) OVER (PARTITION BY n.title) FROM notes_note n WHERE n.tenant_id = {p}"
            ),
            format!(
                "SELECT n.id FROM notes_note n WHERE n.tenant_id = {p} AND n.title LIKE {q} ESCAPE '!'"
            ),
            format!(
                "SELECT n.id FROM notes_note n WHERE n.tenant_id = {p} AND n.created_at BETWEEN {q} AND {r}"
            ),
        ] {
            accepted(backend, &sql);
        }
        for sql in [
            format!("SELECT count(*) FILTER (WHERE n.tenant_id = {p}) FROM notes_note n"),
            format!("SELECT n.title FROM notes_note n WHERE n.tenant_id = {p} IS NOT FALSE"),
            format!(
                "SELECT n.title FROM notes_note n WHERE (n.tenant_id = {p}, true) = (true, true)"
            ),
            format!("SELECT n.title FROM notes_note n WHERE true = (n.tenant_id = {p} AND true)"),
            format!("SELECT n.title FROM notes_note n WHERE coalesce(n.tenant_id = {p}, true)"),
            format!(
                "SELECT n.title FROM notes_note n LEFT JOIN notes_tag t ON n.tenant_id = {p} AND t.tenant_id = {p}"
            ),
            format!(
                "SELECT n.title FROM notes_note n FULL JOIN notes_tag t ON n.tenant_id = {p} AND t.tenant_id = {p}"
            ),
            format!(
                "SELECT n.title FROM notes_note n WHERE n.tenant_id = {p} UNION SELECT t.title FROM notes_tag t"
            ),
            format!(
                "SELECT n.title FROM notes_note n WHERE EXISTS \
                 (SELECT 1 FROM notes_tag t WHERE n.tenant_id = {p} AND t.tenant_id = {p})"
            ),
            format!("UPDATE notes_note SET tenant_id = {p}"),
            format!(
                "SELECT n.title FROM notes_note n GROUP BY n.title HAVING n.title = 'x' AND max(n.tenant_id) = {p}"
            ),
            format!(
                "SELECT n.title FROM notes_note n, LATERAL (SELECT 1 WHERE n.tenant_id = {p}) x"
            ),
        ] {
            refused(backend, &sql);
        }
    }
    for sql in [
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 FOR UPDATE OF n SKIP LOCKED",
        "UPDATE notes_note SET title = $2 WHERE id = (SELECT id FROM notes_note WHERE tenant_id = $1 \
         ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED) AND tenant_id = $1",
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 AND n.id = ANY($2)",
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 AND n.title ILIKE $2",
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 AND n.data @> $2::jsonb",
    ] {
        accepted(DbBackend::Postgres, sql);
    }
}

// Chuỗi bất kỳ không làm chốt chặn panic (tràn số, chỉ số ngoài mảng): ngoặc đóng ở đầu câu, rồi chuỗi ngẫu nhiên tất
// định ghép từ các mảnh hay gặp.
#[test]
fn chuoi_bat_ky_khong_panic() {
    assert!(check(DbBackend::Postgres, ") = $1 FROM notes_note").is_some());
    assert!(check(DbBackend::Sqlite, ") = ? FROM notes_note").is_some());
    assert!(check(DbBackend::Postgres, "] = $1 FROM notes_note").is_some());
    const WORDS: &[&str] = &[
        "SELECT",
        "FROM",
        "WHERE",
        "AND",
        "OR",
        "NOT",
        "(",
        ")",
        ",",
        ".",
        "=",
        "==",
        "?",
        "$1",
        "$2",
        "notes_note",
        "notes_tag",
        "n",
        "t",
        "tenant_id",
        "JOIN",
        "LEFT",
        "RIGHT",
        "FULL",
        "ON",
        "USING",
        "INSERT",
        "INTO",
        "VALUES",
        "UPDATE",
        "SET",
        "DELETE",
        "ON CONFLICT",
        "DO",
        "excluded",
        "CASE",
        "WHEN",
        "THEN",
        "ELSE",
        "END",
        "BETWEEN",
        "GROUP BY",
        "HAVING",
        "UNION",
        "WITH",
        "AS",
        "'x'",
        "\"q\"",
        "[b]",
        "`c`",
        "$$d$$",
        "E'\\''",
        "E'\\x",
        "--c\n",
        "/*c*/",
        "::uuid",
        "CAST",
        "uuid",
        "*",
        ";",
        "ONLY",
        "LATERAL",
        "TABLESAMPLE",
        "INDEXED",
        "BY",
        "COLLATE",
        "nocase",
        "FOR",
        "OF",
        "RETURNING",
        "DISTINCT",
        "IS",
        "[",
        "]",
        "0or",
        "1.5e3",
        "set",
        "values",
        "end",
        "window",
        "conflict",
        "/*",
        "'",
        "\"",
        "$",
        "?1",
        "x$",
        "ü",
        "\r",
        "\u{b}",
    ];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let length = next() % 24;
        let mut sql = String::new();
        for _ in 0..length {
            let word = usize::try_from(next() % WORDS.len() as u64).unwrap_or_default();
            sql.push_str(WORDS[word]);
            if next() % 3 != 0 {
                sql.push(' ');
            }
        }
        for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
            // Panic ở đây làm test đỏ, kèm câu trong thông điệp của test runner.
            let _ = check(backend, &sql);
        }
    }
}

// SQLite: bảng thống kê của `ANALYZE` (`sqlite_stat4` giữ mẫu giá trị cột có index của mọi khách) và bảng ảo đọc trang
// thô; Postgres: đọc thẳng tệp / trang dữ liệu.
#[test]
fn bang_thong_ke_va_trang_tho_bi_tu_choi() {
    for sql in [
        "SELECT idx, hex(sample) FROM sqlite_stat4",
        "SELECT stat FROM main.sqlite_stat1",
        "SELECT * FROM [sqlite_stat4]",
        "SELECT data FROM sqlite_dbpage WHERE pgno = 2",
        "SELECT * FROM dbstat",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
    for sql in
        ["SELECT pg_read_binary_file('base/1/2')", "SELECT get_raw_page('notes_' || 'note', 0)"]
    {
        refused(DbBackend::Postgres, sql);
    }
}

// Tên gắn trùng chính tên bảng vẫn là bảng đó.
#[test]
fn ten_gan_trung_ten_bang_duoc_nhan() {
    accepted(DbBackend::Sqlite, "SELECT * FROM notes_note notes_note WHERE tenant_id = ?");
    accepted(
        DbBackend::Postgres,
        "SELECT notes_note.id FROM notes_note AS notes_note WHERE notes_note.tenant_id = $1",
    );
    // Vẫn cần lọc; tên gắn là bảng khách khác thì vẫn từ chối.
    refused(DbBackend::Sqlite, "SELECT * FROM notes_note notes_note");
    refused(DbBackend::Sqlite, "SELECT * FROM notes_note notes_tag WHERE notes_tag.tenant_id = ?");
}

// Postgres cho hàm do module tạo mang tên từ nối (`natural`, `full`, `inner`, `cross`, `join`): `natural(` không mở
// phép nối, nên `OR` sau nó vẫn cạnh vế lọc. Phép nối thật với bảng dẫn xuất (`JOIN (`) vẫn đọc được.
#[test]
fn ham_ten_tu_noi_khong_mo_menh_de_gia() {
    for function in ["natural", "full", "inner", "cross", "join"] {
        for sql in [
            format!(
                "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND {function}(1) OR true"
            ),
            format!("DELETE FROM notes_note WHERE tenant_id = $1 AND {function}(1) OR true"),
            format!(
                "UPDATE notes_note SET title = 'x' WHERE tenant_id = $1 AND {function}(1) OR true"
            ),
        ] {
            refused(DbBackend::Postgres, &sql);
        }
    }
    for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
        let p = if backend == DbBackend::Postgres { "$1" } else { "?" };
        for sql in [
            format!(
                "SELECT n.id FROM notes_note n JOIN (SELECT 1 AS k) x ON true WHERE n.tenant_id = {p}"
            ),
            format!(
                "SELECT n.id FROM notes_note n LEFT JOIN (SELECT 1 AS k) x ON true WHERE n.tenant_id = {p}"
            ),
            format!("SELECT n.id FROM (SELECT 1 AS k) x JOIN notes_note n ON n.tenant_id = {p}"),
        ] {
            accepted(backend, &sql);
        }
    }
}

// Postgres: trang index / bảng (`pageinspect`), tệp qua large object, WAL và logical decoding.
#[test]
fn trang_index_wal_va_tep_bi_tu_choi() {
    for sql in [
        "SELECT itemoffset, data FROM bt_page_items('notes_note_tenant_list_idx', 1)",
        "SELECT data FROM bt_page_items($1, 1)",
        "SELECT lo_get(lo_import('/data/base/1/2'))",
        "SELECT data FROM pg_logical_slot_peek_changes('slot', NULL, NULL)",
        "SELECT block_data FROM pg_get_wal_block_info('0/0', '1/0')",
    ] {
        refused(DbBackend::Postgres, sql);
    }
}

// SQLite: chỉ mục "contains" (FTS5, chung mọi khách) chỉ đọc theo dạng kernel dựng — nối `rowid` với bảng khách đã
// lọc; bảng phụ của nó không bao giờ.
#[test]
fn chi_muc_contains_chi_doc_qua_bang_khach() {
    let kernel = r#"SELECT "notes_note".* FROM (SELECT rowid AS "rowid" FROM "notes_note_title_text" WHERE "notes_note_title_text" MATCH ?) AS "m" CROSS JOIN "notes_note" WHERE "notes_note".rowid = "m"."rowid" AND "notes_note"."tenant_id" = ?"#;
    accepted(DbBackend::Sqlite, kernel);
    accepted(
        DbBackend::Sqlite,
        &format!(
            r#"SELECT "notes_note"."id" FROM ({kernel}) AS "notes_note" WHERE "notes_note"."tenant_id" = ? ORDER BY "notes_note"."id""#
        ),
    );
    for sql in [
        "SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH 'ceo 9'",
        "SELECT block FROM notes_note_title_text_data",
        "SELECT * FROM notes_note_title_text_idx",
        // Không nối theo `rowid`: trả `rowid` khớp của mọi khách.
        "SELECT m.rowid FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH 'x') m \
         CROSS JOIN notes_note n WHERE n.tenant_id = ?",
        // `OR` cạnh vế nối.
        "SELECT m.rowid FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH 'x') m \
         CROSS JOIN notes_note n WHERE n.rowid = m.rowid OR true AND n.tenant_id = ?",
        // Nối với bảng khác, không phải bảng gốc của chỉ mục.
        "SELECT m.rowid FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH 'x') m \
         CROSS JOIN notes_tag t WHERE t.rowid = m.rowid AND t.tenant_id = ?",
        // Chỉ mục trong subquery của biểu thức, không phải bảng dẫn xuất.
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = ? AND EXISTS (SELECT 1 FROM notes_note_title_text \
         WHERE notes_note_title_text MATCH 'x')",
        "SELECT * FROM main.notes_note_title_text",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
}

// `excluded.tenant_id = t.tenant_id` đọc như chiều ngược lại.
#[test]
fn excluded_dao_hai_ve_duoc_nhan() {
    accepted(
        DbBackend::Postgres,
        "INSERT INTO notes_note AS n (id, tenant_id, title) VALUES ($2, $1, 'x') ON CONFLICT (id) \
         DO UPDATE SET title = excluded.title WHERE excluded.tenant_id = n.tenant_id",
    );
    // Không lọc dòng đang có theo cột của bảng đích thì vẫn chặn.
    refused(
        DbBackend::Postgres,
        "INSERT INTO notes_note AS n (id, tenant_id, title) VALUES ($2, $1, 'x') ON CONFLICT (id) \
         DO UPDATE SET title = excluded.title WHERE excluded.tenant_id = excluded.tenant_id",
    );
}
