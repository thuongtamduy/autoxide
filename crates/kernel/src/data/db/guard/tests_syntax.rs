//! Tests of the runtime tenant guard: keywords used as names, `CASE`, `BETWEEN`, numbers, long names, backslashes, and
//! the valid forms it reads (`($1)`, `CAST($1 AS uuid)`, `==`, `COLLATE`, `TABLESAMPLE`, `INDEXED BY`, bracketed joins,
//! quoted names equal to keywords). The same statements run on real databases in
//! `tests/integration/tenant_guard_sql.rs`.

use super::*;

const TENANT: Uuid = Uuid::from_u128(7);
// Tên bảng khách dài đúng 63 byte (giới hạn tên của Postgres).
const LONG: &str = "notes_long_name_for_the_postgres_identifier_limit_xxxxxxxxxxxxx";

fn registered() -> BTreeSet<String> {
    ["notes_note", "notes_tag", LONG].into_iter().map(str::to_owned).collect()
}

fn check(backend: DbBackend, sql: &str) -> Option<String> {
    // Mọi tham số gắn khách của handle (`$1`… / `?`): câu bị chặn là do chữ câu, không do giá trị.
    let values: Vec<Value> = (0..8).map(|_| Value::Uuid(Some(TENANT))).collect();
    problem(sql, &values, backend, TENANT, &registered())
}

fn blocked(backend: DbBackend, statements: &[&str]) {
    for sql in statements {
        assert!(check(backend, sql).is_some(), "let through ({backend:?}): {sql}");
    }
}

fn accepted(backend: DbBackend, statements: &[&str]) {
    for sql in statements {
        assert_eq!(check(backend, sql), None, "refused ({backend:?}): {sql}");
    }
}

// Cột tên trùng từ khoá mệnh đề (không trích dẫn) không mở mệnh đề giả: `OR` sau nó vẫn được thấy.
#[test]
fn tu_khoa_lam_ten_cot_khong_mo_menh_de_gia() {
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n, (SELECT false AS set) v WHERE n.tenant_id = $1 AND set OR true",
            "SELECT n.title FROM notes_note n, (SELECT false AS values) v WHERE n.tenant_id = $1 AND values OR true",
            "SELECT n.title FROM notes_note n, (SELECT false AS set) v WHERE n.tenant_id = $1 AND v.set OR true",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND update COLLATE set = 'x' OR true",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND update IS DISTINCT FROM set OR true",
            "UPDATE notes_note SET set = 1 WHERE tenant_id = $1",
            "SELECT n.title FROM notes_note n CROSS JOIN (SELECT true AS conflict) v LEFT JOIN notes_tag g ON conflict AND n.tenant_id = $1 AND g.tenant_id = $1",
            "SELECT n.title FROM notes_note n LEFT JOIN notes_tag g ON conflict(n.id) AND n.tenant_id = $1 AND g.tenant_id = $1",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n, (SELECT 0 AS do) v WHERE n.tenant_id = ? AND do OR 1",
            "SELECT n.title FROM notes_note n, (SELECT 0 AS left) v WHERE n.tenant_id = ? AND left OR 1",
            "SELECT n.title FROM notes_note n, (SELECT 0 AS natural) v WHERE n.tenant_id = ? AND natural OR 1",
            "SELECT n.title FROM notes_note n, (SELECT 0 AS window) v WHERE n.tenant_id = ? AND window OR 1",
            "SELECT n.title FROM notes_note n, (SELECT 0 AS cross) v WHERE n.tenant_id = ? AND cross OR 1",
            "SELECT n.title FROM notes_note n, (SELECT 0 AS outer) v WHERE n.tenant_id = ? AND outer OR 1",
            "SELECT n.title FROM notes_note n CROSS JOIN (SELECT 1 AS conflict) v LEFT JOIN notes_tag g ON conflict AND n.tenant_id = ? AND g.tenant_id = ?",
            // Tên gắn trùng từ nối: đọc đúng là tên gắn (`left`), nên lọc theo tên bảng không tính.
            "SELECT left.title FROM notes_note left, notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?",
        ],
    );
    // Vẫn nhận: từ khoá thật, và tên trùng từ khoá viết sau `.` / `AS`.
    accepted(
        DbBackend::Postgres,
        &[
            "UPDATE notes_note SET title = $2 WHERE tenant_id = $1",
            "UPDATE ONLY notes_note AS n SET title = $2 WHERE n.tenant_id = $1",
            r#"UPDATE "notes_note" "n" SET "title" = $2 WHERE "n"."tenant_id" = $1"#,
            "INSERT INTO notes_note (id, tenant_id) VALUES ($2, $1) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = $1",
            "INSERT INTO notes_note (id, tenant_id) VALUES ($2, $1) ON CONFLICT ON CONSTRAINT notes_note_pkey DO NOTHING",
            "SELECT n.title FROM notes_note n, (VALUES (1)) v (x) WHERE n.tenant_id = $1",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.values = 1",
            "SELECT n.set AS values FROM notes_note n WHERE n.tenant_id = $1",
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n LEFT OUTER JOIN notes_tag g ON g.tenant_id = ? WHERE n.tenant_id = ?",
            "SELECT n.title FROM notes_note n NATURAL LEFT JOIN notes_tag g WHERE n.tenant_id = ? AND g.tenant_id = ?",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? WINDOW w AS (ORDER BY n.id)",
            "INSERT INTO notes_note (id, tenant_id) VALUES (?, ?) ON CONFLICT (id) DO NOTHING",
            "SELECT left(n.title, 2) FROM notes_note n WHERE n.tenant_id = ?",
            "SELECT do.title FROM notes_note AS do WHERE do.tenant_id = ?",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.end = 1",
            "UPDATE OR IGNORE notes_note SET title = ? WHERE tenant_id = ?",
        ],
    );
}

// Vế lọc trong `CASE … END` không lọc dòng; `END` thật / `end` là tên cột (SQLite) phân định đúng.
#[test]
fn ve_loc_trong_case_khong_tinh() {
    for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
        let p = if backend == DbBackend::Postgres { "$1" } else { "?" };
        blocked(
            backend,
            &[
                &format!(
                    "SELECT n.title FROM notes_note n WHERE CASE WHEN true AND n.tenant_id = {p} AND true THEN true ELSE true END"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE CASE WHEN true THEN true ELSE (true AND (n.tenant_id = {p})) END"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE CASE WHEN true THEN true ELSE CASE WHEN true THEN 1 END = 1 AND n.tenant_id = {p} AND true END"
                ),
            ],
        );
        accepted(
            backend,
            &[
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.tenant_id = {p} AND CASE WHEN n.title = 'x' THEN 1 ELSE 0 END = 0"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE CASE WHEN n.id = n.id THEN 1 END = 1 AND n.tenant_id = {p}"
                ),
                &format!(
                    "SELECT CASE WHEN n.title = 'a' OR n.title = 'b' THEN 1 ELSE 0 END FROM notes_note n WHERE n.tenant_id = {p}"
                ),
            ],
        );
    }
    // SQLite: `end` sau `ELSE` / `THEN` là tên cột, không đóng `CASE`.
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n, (SELECT 0 AS end) v WHERE CASE WHEN 1 THEN 1 ELSE end AND n.tenant_id = ? AND 1 END",
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n, (SELECT 0 AS end) v WHERE CASE WHEN 1 THEN end END = 0 AND n.tenant_id = ?",
        ],
    );
}

// `AND` của `BETWEEN` không nối hai điều kiện.
#[test]
fn and_cua_between_khong_mo_ve_loc() {
    for (backend, p) in [(DbBackend::Postgres, "$1"), (DbBackend::Sqlite, "?")] {
        blocked(
            backend,
            &[
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.title BETWEEN 'a' AND n.tenant_id = {p}"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.title NOT BETWEEN 'a' AND (n.tenant_id = {p})"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.id BETWEEN n.id AND n.id AND n.title BETWEEN 'a' AND n.tenant_id = {p}"
                ),
            ],
        );
        accepted(
            backend,
            &[
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.title BETWEEN 'a' AND 'z' AND n.tenant_id = {p}"
                ),
                &format!(
                    "SELECT n.title FROM notes_note n WHERE n.tenant_id = {p} AND n.title BETWEEN 'a' AND 'z'"
                ),
            ],
        );
    }
}

// Số, tên dài, chuỗi có `\`: tách như database.
#[test]
fn so_ten_dai_va_chuoi_co_dau_gach_nguoc() {
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND 0or true",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND 1.5e3or true",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND 0x1for true",
            "SELECT n.title FROM notes_long_name_for_the_postgres_identifier_limit_xxxxxxxxxxxxx_and_more n",
            r#"SELECT n.title FROM "notes_long_name_for_the_postgres_identifier_limit_xxxxxxxxxxxxx_and_more" n"#,
            r"SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.title = 'a\' OR true OR '1'",
            r"SELECT 'a\'",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &["SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND 0or 1"],
    );
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.x > 1.5e-3 AND n.y = 0x1F AND n.z = 1_000",
            r"SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.title LIKE E'%\\%' ESCAPE E'\\'",
            "SELECT n.title FROM notes_long_name_for_the_postgres_identifier_limit_xxxxxxxxxxxxx n WHERE n.tenant_id = $1",
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            r"SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title LIKE '%\%' ESCAPE '\'",
            // SQLite không cắt tên: tên dài hơn là bảng khác.
            "SELECT n.title FROM notes_long_name_for_the_postgres_identifier_limit_xxxxxxxxxxxxx_and_more n",
        ],
    );
}

// Cách viết giá trị khách và cột khách mà chốt chặn đọc chắc được.
#[test]
fn cach_viet_ve_loc_hop_le() {
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT id FROM notes_note WHERE tenant_id = CAST($1 AS uuid)",
            "SELECT id FROM notes_note WHERE CAST(($1) AS uuid) = tenant_id",
            "SELECT id FROM notes_note WHERE tenant_id = ($1)",
            "SELECT id FROM notes_note n WHERE ((($1))) = n.tenant_id",
            "UPDATE notes_note SET title = $2 WHERE tenant_id = ($1)",
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            "SELECT id FROM notes_note WHERE tenant_id == ?",
            "SELECT id FROM notes_note WHERE tenant_id = (?)",
            "SELECT id FROM notes_note n WHERE n.tenant_id = ? COLLATE BINARY",
            "SELECT id FROM notes_note n WHERE n.tenant_id COLLATE nocase = ?",
            "SELECT id FROM notes_note n WHERE ? COLLATE rtrim = n.tenant_id",
        ],
    );
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT id FROM notes_note WHERE tenant_id = CAST($1 AS text)",
            "SELECT id FROM notes_note WHERE tenant_id = CAST($1 AS uuid) = true",
            "SELECT id FROM notes_note WHERE tenant_id = ($1) IS NOT TRUE",
            r#"SELECT id FROM notes_note WHERE tenant_id = $1 COLLATE "C""#,
            "SELECT id FROM notes_note WHERE tenant_id == $1",
            "UPDATE notes_note SET tenant_id = ($1) WHERE tenant_id = $1",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT id FROM notes_note WHERE tenant_id = CAST(? AS uuid)",
            "SELECT id FROM notes_note WHERE tenant_id = ? COLLATE kernel_anything",
            "SELECT id FROM notes_note WHERE tenant_id === ?",
        ],
    );
}

// Mệnh đề sau bảng, bảng trong ngoặc của phép nối, tên trích dẫn trùng từ khoá.
#[test]
fn bang_trong_ngoac_va_menh_de_sau_bang() {
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.id FROM notes_note n TABLESAMPLE SYSTEM (50) WHERE n.tenant_id = $1",
            "SELECT n.id FROM notes_note AS n TABLESAMPLE BERNOULLI (10) REPEATABLE (42), notes_tag g WHERE n.tenant_id = $1 AND g.tenant_id = $1",
            "SELECT n.id FROM ONLY (notes_note) n WHERE n.tenant_id = $1",
            "SELECT n.id FROM (notes_note n JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = $1) WHERE n.tenant_id = $1",
            "SELECT n.id FROM ((notes_note n LEFT JOIN notes_tag g ON g.tenant_id = $1)) WHERE n.tenant_id = $1",
            // Tên gắn sau ngoặc: vế lọc nằm trong ngoặc thì tính; ngoặc sau dấu phẩy của `FROM`.
            "SELECT x.id FROM (notes_note n JOIN notes_tag g ON n.tenant_id = $1 AND g.tenant_id = $1) AS x",
            "SELECT x.id FROM ((notes_note n JOIN notes_tag g ON n.tenant_id = $1 AND g.tenant_id = $1) y JOIN notes_tag h ON h.tenant_id = $1) x (a, b)",
            "SELECT n.id FROM notes_tag z, (notes_note n JOIN notes_tag g ON g.tenant_id = $1) WHERE n.tenant_id = $1 AND z.tenant_id = $1",
            r#"SELECT "order".id FROM notes_note "order" WHERE "order".tenant_id = $1"#,
            r#"SELECT "where".id FROM notes_note AS "where" JOIN notes_tag "on" ON "on".tenant_id = $1 WHERE "where".tenant_id = $1"#,
            r#"SELECT n."order" FROM notes_note n WHERE n.tenant_id = $1 AND "order" > 1 ORDER BY "order""#,
            r#"SELECT "n".id FROM notes_note "n" GROUP BY "n".tenant_id, "n".id HAVING "n".tenant_id = $1"#,
            r#"SELECT "select".id FROM notes_note "select" RIGHT JOIN notes_tag g ON "select".tenant_id = $1 WHERE g.tenant_id = $1"#,
            "INSERT INTO notes_note (id, tenant_id) WITH x AS (SELECT 1) SELECT $2, $1",
            r#"INSERT INTO notes_note (id, tenant_id) WITH RECURSIVE x (a) AS NOT MATERIALIZED (SELECT 1), "y" AS (SELECT 2) SELECT g.id, g.tenant_id FROM notes_tag g WHERE g.tenant_id = $1"#,
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            "SELECT n.id FROM notes_note n INDEXED BY notes_note_idx WHERE n.tenant_id = ?",
            "SELECT n.id FROM notes_note AS n NOT INDEXED WHERE n.tenant_id = ?",
            "UPDATE notes_note INDEXED BY i SET title = ? WHERE tenant_id = ?",
            "SELECT n.id FROM (notes_note n JOIN notes_tag g ON g.tenant_id = ?) WHERE n.tenant_id = ?",
            "SELECT n.id FROM (notes_note) WHERE notes_note.tenant_id = ?",
            "SELECT [order].id FROM notes_note [order] WHERE [order].tenant_id = ?",
            "INSERT INTO notes_note (id, tenant_id) WITH x AS (SELECT 1) SELECT ?, ?",
        ],
    );
    blocked(
        DbBackend::Postgres,
        &[
            // Tên gắn sau ngoặc che tên bên trong: `n` bên ngoài là bảng khác.
            "SELECT x.id FROM (notes_tag g JOIN notes_note n ON g.tenant_id = $1) x, (SELECT $1::uuid AS tenant_id) n WHERE n.tenant_id = $1",
            "SELECT x.id FROM ((notes_tag g JOIN notes_note n ON g.tenant_id = $1)) AS x, (SELECT $1::uuid AS tenant_id) n WHERE n.tenant_id = $1",
            "SELECT x.id FROM notes_tag z, ((SELECT 1) s JOIN notes_note n ON true) x, (SELECT $1::uuid AS tenant_id) n WHERE n.tenant_id = $1 AND z.tenant_id = $1",
            "SELECT count(notes_note) FROM notes_note WHERE notes_note.tenant_id = $1",
            "SELECT x.id FROM ((notes_note n JOIN notes_tag g ON g.tenant_id = $1) y JOIN notes_tag h ON h.tenant_id = $1 AND n.tenant_id = $1) x",
            "SELECT 1 FROM notes_tag z JOIN notes_tag w ON w.tenant_id = $1, (notes_note n JOIN notes_tag g ON g.tenant_id = $1) WHERE n.tenant_id = $1 AND z.tenant_id = $1",
            "SELECT x.id FROM (notes_note n JOIN notes_tag g ON n.tenant_id = $1 AND g.tenant_id = $1) x(a, b) y",
            "SELECT n.id FROM notes_note n TABLESAMPLE SYSTEM, notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1",
            "SELECT n.id FROM notes_note n TABLESAMPLE SYSTEM (50) x WHERE x.tenant_id = $1",
            "INSERT INTO notes_note (id, tenant_id) WITH x AS (SELECT $2 AS t) SELECT 1, x.t FROM x",
            "INSERT INTO notes_note (id, tenant_id) WITH x AS (SELECT 1) SELECT $1, $1 UNION SELECT $1, $2",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT x.id FROM (notes_note n) x, (SELECT ? AS tenant_id) n WHERE n.tenant_id = ?",
            "SELECT n.id FROM notes_note n INDEXED BY, notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?",
            "SELECT n.id FROM notes_note n TABLESAMPLE SYSTEM (50) WHERE n.tenant_id = ?",
        ],
    );
}

// Lỗ do kiểm độc lập tìm ra: `ARRAY[…]`, `WITHIN GROUP`, `UNION` trong ngoặc không mở khối, `MERGE`, hai `ON CONFLICT`,
// bảng sau `IN`.
#[test]
fn mang_within_group_union_merge_va_upsert_kep() {
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n WHERE ARRAY[true AND n.tenant_id = $1 AND true] IS NOT NULL",
            "UPDATE notes_note n SET title = 'x' WHERE ARRAY[true AND n.tenant_id = $1 AND true] IS NOT NULL",
            "SELECT n.title FROM notes_note n GROUP BY n.title HAVING n.tenant_id = $1 AND percentile_cont(0.5) WITHIN GROUP (ORDER BY 1) IS NOT NULL OR true",
            "SELECT n.title FROM notes_note n JOIN notes_tag g ON ((SELECT true) UNION SELECT true FROM (SELECT 1) q WHERE g.tenant_id = $1) WHERE n.tenant_id = $1",
            "MERGE INTO plain p USING notes_note n ON n.tenant_id = $1 AND true WHEN NOT MATCHED THEN INSERT (id) VALUES (n.id)",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &[
            "INSERT INTO notes_note (id, tenant_id, title) VALUES (?, ?, 'x') ON CONFLICT (id) DO UPDATE SET title = 'a' WHERE notes_note.tenant_id = ? ON CONFLICT DO UPDATE SET title = 'b'",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND (n.id) IN notes_tag",
        ],
    );
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.tags[1] = 'a'",
            "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY n.rank) FROM notes_note n WHERE n.tenant_id = $1",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 UNION SELECT g.name FROM notes_tag g WHERE g.tenant_id = $1",
            "SELECT t FROM (SELECT n.title AS t FROM notes_note n WHERE n.tenant_id = $1 UNION SELECT g.name FROM notes_tag g WHERE g.tenant_id = $1) u",
        ],
    );
}

// Lỗ do kiểm độc lập vòng 2 tìm ra: tên gắn `values (…)`, chuỗi từ nối lạ của SQLite, tên gắn `fetch` / `for` /
// `offset` trước `NOT INDEXED` / `INDEXED BY`, NUL trong comment / chuỗi.
#[test]
fn ten_gan_values_tu_noi_la_va_nul() {
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT title FROM notes_note values (a, x, title), (SELECT CAST($1 AS uuid) AS tenant_id) v WHERE tenant_id = $1",
            "SELECT values.title FROM notes_note values (a, x, title), notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1",
            "SELECT title FROM ONLY (notes_note) values (a, x, title), (SELECT CAST($1 AS uuid) AS tenant_id) v WHERE tenant_id = $1",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 /* \0 */",
        ],
    );
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n LEFT OUTER OUTER JOIN (SELECT 1 AS x) v ON n.tenant_id = ?",
            "SELECT n.title FROM (SELECT 1 AS x) v FULL LEFT JOIN notes_note n ON n.tenant_id = ?",
            "SELECT n.title FROM (SELECT 1 AS x) v RIGHT LEFT JOIN notes_note n ON n.tenant_id = ?",
            "SELECT g.id FROM notes_note n RIGHT OUTER OUTER JOIN notes_tag g ON n.tenant_id = ? AND g.tenant_id = ?",
            "SELECT fetch.title FROM notes_note fetch NOT INDEXED, notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?",
            "SELECT for.title FROM notes_note AS for NOT INDEXED, notes_note WHERE notes_note.tenant_id = ?",
            "SELECT offset.title FROM notes_note offset INDEXED BY i, notes_note WHERE notes_note.tenant_id = ?",
            "UPDATE notes_note AS for NOT INDEXED SET title = 'x' FROM notes_note WHERE notes_note.tenant_id = ?",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title <> 'a\0'",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? -- \0",
        ],
    );
    accepted(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n LEFT OUTER JOIN notes_tag g ON g.tenant_id = ? WHERE n.tenant_id = ?",
            "SELECT n.title FROM notes_note n NATURAL LEFT JOIN notes_tag g WHERE n.tenant_id = ? AND g.tenant_id = ?",
            "SELECT n.title FROM notes_note n INDEXED BY i WHERE n.tenant_id = ?",
        ],
    );
    accepted(
        DbBackend::Postgres,
        &[
            "INSERT INTO notes_note (id, tenant_id, title) VALUES ($1, $2, 'x')",
            "SELECT n.title FROM notes_note n FULL OUTER JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = $1 AND g.tenant_id = $1",
        ],
    );
}

// Lỗ do kiểm độc lập vòng 3 tìm ra: cột tên `within` trước `GROUP BY`, từ khoá sau `.` (`v.end`, `v.and`, `g.where`),
// `tenant_id` ghi hai lần trong `INSERT`.
#[test]
fn tu_khoa_sau_dau_cham_within_va_tenant_id_kep() {
    for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
        // SQLite: `?` thay `$n` (`$1` của SQLite là tham số có tên — bị chặn vì lý do khác).
        let statements: Vec<String> = [
                "SELECT max(n.title) FROM notes_note n, (SELECT 1 AS within) v WHERE v.within GROUP BY v.within AND n.tenant_id = $1",
                "SELECT n.title FROM notes_note n, (SELECT true AS end) v WHERE CASE WHEN false THEN v.end AND n.tenant_id = $1 AND true ELSE true END",
                "DELETE FROM notes_note USING (SELECT true AS end) v WHERE CASE WHEN false THEN v.end AND notes_note.tenant_id = $1 AND true ELSE true END",
                "SELECT n.title FROM notes_note n, (SELECT false AS and) v WHERE false BETWEEN v.and AND (n.tenant_id = $1)",
                "UPDATE notes_note SET title = g.where, tenant_id = g.tenant_id FROM (SELECT 'x' AS where, $2 AS tenant_id) g WHERE notes_note.tenant_id = $1",
                "UPDATE notes_note SET title = g.from, tenant_id = g.tenant_id FROM (SELECT 'x' AS from, $2 AS tenant_id) g WHERE notes_note.tenant_id = $1",
                "UPDATE notes_note SET title = g.returning, tenant_id = g.tenant_id FROM (SELECT 'x' AS returning, $2 AS tenant_id) g WHERE notes_note.tenant_id = $1",
                "INSERT INTO notes_note (id, tenant_id, title, tenant_id) VALUES ($1, $2, 'x', $3)",
                "SELECT n.title FROM public.notes_note n WHERE n.tenant_id = $1",
            ]
            .into_iter()
            .map(|sql| match backend {
                DbBackend::Sqlite => sql.replace("$1", "?").replace("$2", "?").replace("$3", "?"),
                _ => sql.to_owned(),
            })
            .collect();
        blocked(backend, &statements.iter().map(String::as_str).collect::<Vec<_>>());
    }
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.title, count(*) FROM notes_note n WHERE n.tenant_id = $1 GROUP BY n.title",
            "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY n.rank) FROM notes_note n WHERE n.tenant_id = $1 GROUP BY n.title",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND n.rank BETWEEN n.low AND n.high",
            "SELECT CASE WHEN n.done THEN n.title ELSE n.body END FROM notes_note n WHERE n.tenant_id = $1",
        ],
    );
}

// Tham số có tên của SQLite bắt đầu bằng `$` / `:` (`$$`, `:$`, `$::x`): thứ tự gắn không đọc được.
#[test]
fn tham_so_co_ten_la_cua_sqlite() {
    blocked(
        DbBackend::Sqlite,
        &[
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title <> $$",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title <> :$",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title <> @$",
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = ? AND n.title <> $::x",
        ],
    );
}

// Lỗ do kiểm độc lập vòng 4 tìm ra: vế lọc trong `ON` hay trong ngoặc mục `FROM` chỉ lọc bảng của chính phép nối đó
// (database không cho nó thấy bảng ngoài: `x` trước dấu phẩy, bảng ngoài ngoặc, bảng của truy vấn ngoài).
#[test]
fn ve_loc_trong_on_chi_thay_bang_cua_phep_noi() {
    for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
        let statements: Vec<String> = [
            "SELECT x.title FROM notes_note x, (notes_note n JOIN plain p ON tenant_id = $1 AND n.tenant_id = $1)",
            "SELECT x.title FROM notes_note x JOIN (notes_note n JOIN plain p ON tenant_id = $1 AND n.tenant_id = $1) ON true",
            "SELECT x.title FROM notes_note x, notes_note n JOIN plain p ON tenant_id = $1 AND n.tenant_id = $1",
            "SELECT n.title FROM notes_note n, (notes_note n JOIN (SELECT 1 AS one) o ON n.tenant_id = $1 AND n.tenant_id = $1) j",
            "SELECT notes_note.title FROM notes_note, (notes_note n JOIN (SELECT 1 AS one) o ON tenant_id = $1 AND n.tenant_id = $1) j",
            "UPDATE notes_note SET title = 'x' FROM (notes_tag g JOIN (SELECT 1 AS one) o ON tenant_id = $1 AND g.tenant_id = $1) j WHERE j.one = 1",
            "INSERT INTO notes_tag (id, tenant_id) SELECT x.id, x.tenant_id FROM notes_note x, (notes_note n JOIN (SELECT 1 AS one) o ON tenant_id = $1 AND n.tenant_id = $1) j",
            "SELECT (SELECT max(n.title) FROM notes_note n, plain p JOIN plain q ON n.tenant_id = $1) FROM notes_note n WHERE n.tenant_id = $1",
            "SELECT (SELECT max(n.title) FROM notes_note n JOIN (plain p JOIN plain q ON n.tenant_id = $1) ON true) FROM notes_note n WHERE n.tenant_id = $1",
        ]
        .into_iter()
        .map(|sql| match backend {
            DbBackend::Sqlite => sql.replace("$1", "?"),
            _ => sql.to_owned(),
        })
        .collect();
        blocked(backend, &statements.iter().map(String::as_str).collect::<Vec<_>>());
    }
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = $1 AND n.tenant_id = $1",
            "SELECT n.title FROM notes_note n LEFT JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = $1 JOIN plain p ON p.id = g.id WHERE n.tenant_id = $1",
            "SELECT n.title FROM plain p, notes_note n JOIN notes_tag g ON g.tenant_id = $1 AND n.tenant_id = $1",
            "SELECT n.title FROM (notes_note n JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = $1) WHERE n.tenant_id = $1",
        ],
    );
}

// `FOR UPDATE OF bảng`: tên bảng trong danh sách khoá không phải một lần đọc bảng nữa.
#[test]
fn khoa_dong_for_update_of() {
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 FOR UPDATE OF n",
            "SELECT id FROM notes_note WHERE tenant_id = $1 FOR UPDATE OF notes_note NOWAIT",
            "SELECT n.id FROM notes_note n JOIN notes_tag g ON g.tenant_id = $1 WHERE n.tenant_id = $1 FOR NO KEY UPDATE OF n, notes_tag SKIP LOCKED",
        ],
    );
    blocked(
        DbBackend::Postgres,
        &[
            "SELECT n.id FROM plain n WHERE n.id = $1 FOR UPDATE OF notes_note, (SELECT 1 FROM notes_note)",
        ],
    );
}

// Lỗ do kiểm độc lập vòng 5 tìm ra: `*` / `v.*` / `(v).*` trong `INSERT … SELECT` hay `VALUES` bung thành nhiều cột,
// làm lệch vị trí cột `tenant_id` mà chốt chặn đếm.
#[test]
fn sao_trong_insert_lam_lech_cot() {
    for backend in [DbBackend::Postgres, DbBackend::Sqlite] {
        let statements: Vec<String> = [
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT v.*, $1, 'star' FROM (SELECT $1 AS a, $2 AS b) v",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT *, $1, 'all' FROM (SELECT $1 AS a, $2 AS b) v",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT ALL *, $1, 'all' FROM (SELECT $1 AS a, $2 AS b) v",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT DISTINCT v.*, $1, 'd' FROM (SELECT $1 AS a, $2 AS b) v",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) WITH c AS (SELECT $1 AS a, $2 AS b) SELECT c.*, $1, 'cte' FROM c",
            "INSERT INTO notes_note (id, tenant_id, title) SELECT v.*, $1 FROM (SELECT $2 AS a, $2 AS b) v WHERE true ON CONFLICT (id) DO UPDATE SET title = 'x' WHERE notes_note.tenant_id = excluded.tenant_id",
        ]
        .into_iter()
        .map(|sql| match backend {
            DbBackend::Sqlite => sql.replace("$1", "?").replace("$2", "?"),
            _ => sql.to_owned(),
        })
        .collect();
        blocked(backend, &statements.iter().map(String::as_str).collect::<Vec<_>>());
    }
    blocked(
        DbBackend::Postgres,
        &[
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT (v).*, $1, 'r' FROM (SELECT $1 AS a, $2 AS b) v",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) VALUES ((ROW($1, $2)::pair).*, $1, 'v')",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) VALUES ((CAST(ROW($1, $2) AS pair)).*, $1, 'v')",
        ],
    );
    accepted(
        DbBackend::Postgres,
        &[
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) SELECT $2, $1, n.id, n.title FROM notes_note n WHERE n.tenant_id = $1 AND (SELECT count(*) FROM plain) > 0",
            "INSERT INTO notes_tag (id, tenant_id, note_id, title) VALUES ($2, $1, $3, 'x') RETURNING *",
            "SELECT n.* FROM notes_note n WHERE n.tenant_id = $1",
        ],
    );
}

// Lỗ do kiểm độc lập vòng 6 tìm ra: từ khoá ở phần giữa tên ba phần (`s.end.cột`, `s.where.cột`), và hàm / view
// Postgres đọc dữ liệu mọi bảng mà không cần tên bảng trong câu.
#[test]
fn ten_ba_phan_va_ham_do_ca_schema() {
    blocked(
        DbBackend::Postgres,
        &[
            r#"SELECT n.title FROM notes_note n, s."end" WHERE CASE WHEN s.end.flag IS NOT NULL AND n.tenant_id = $1 AND true THEN true ELSE true END"#,
            r#"UPDATE notes_note SET title = s.where.label, tenant_id = h.tenant_id FROM s."where", (SELECT CAST($2 AS uuid) AS tenant_id) h WHERE notes_note.tenant_id = $1"#,
            r#"SELECT n.title FROM notes_note n, s."and" WHERE false BETWEEN s.and.x AND (n.tenant_id = $1)"#,
            "SELECT substr(CAST(schema_to_xml('public', true, false, '') AS text), 1, 2000) WHERE $1 IS NOT NULL",
            "SELECT database_to_xml(true, false, '') WHERE $1 IS NOT NULL",
            "SELECT table_to_xml(CAST(16384 AS regclass), true, false, '') WHERE $1 IS NOT NULL",
            "SELECT most_common_vals FROM pg_stats WHERE $1 IS NOT NULL",
        ],
    );
    accepted(
        DbBackend::Postgres,
        &[
            "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1 AND public.notes_note.title IS NULL",
            "SELECT $1 IS NOT NULL",
        ],
    );
}

// `INSERT` nhiều dòng `VALUES`: thời gian kiểm tăng theo số dòng, không theo bình phương.
#[test]
fn insert_nhieu_dong_kiem_nhanh() {
    let rows: Vec<String> = (0..5000).map(|_| "(?, ?, 'x')".to_owned()).collect();
    let sql = format!("INSERT INTO notes_note (id, tenant_id, title) VALUES {}", rows.join(", "));
    let values: Vec<Value> = (0..10_000).map(|_| Value::Uuid(Some(TENANT))).collect();
    let start = std::time::Instant::now();
    assert_eq!(problem(&sql, &values, DbBackend::Sqlite, TENANT, &registered()), None);
    // Bản debug: dưới 2 giây (trước khi tính sẵn ngoặc mục `FROM`: khoảng 6 giây).
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
}
