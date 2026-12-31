// Câu tấn công và câu hợp lệ từ các lượt kiểm độc lập (tiếp `tests_attacks.rs`): chỉ mục "contains", tên gắn trùng,
// lỗi "không đọc được".

use super::*;

const TENANT: Uuid = Uuid::from_u128(7);

fn registered() -> BTreeSet<String> {
    ["notes_note", "notes_tag"].into_iter().map(str::to_owned).collect()
}

// Sổ chỉ mục "contains": `notes_note.title` có chỉ mục (như trigger kernel tạo).
fn indexes() -> std::collections::BTreeMap<String, String> {
    [("notes_note_title_text".to_owned(), "notes_note".to_owned())].into_iter().collect()
}

fn check(backend: DbBackend, sql: &str) -> Option<String> {
    let values: Vec<Value> = (0..8).map(|_| Value::Uuid(Some(TENANT))).collect();
    problem_in(sql, &values, backend, TENANT, &registered(), &indexes())
}

fn refused(backend: DbBackend, sql: &str) {
    assert!(check(backend, sql).is_some(), "lọt chốt chặn ({backend:?}): {sql}");
}

fn accepted(backend: DbBackend, sql: &str) {
    assert_eq!(check(backend, sql), None, "chặn nhầm ({backend:?}): {sql}");
}

fn unreadable(backend: DbBackend, sql: &str) {
    assert_eq!(check(backend, sql).as_deref(), Some(UNREADABLE), "({backend:?}): {sql}");
}

// Chỉ mục "contains" (FTS5 chung mọi khách): nối `rowid` không đủ khi bảng dẫn xuất được giữ dòng (phép nối ngoài),
// khi `n.rowid` trỏ tới mục `FROM` trùng tên có cột `rowid` thật, hay khi danh sách chọn của bảng dẫn xuất không chỉ
// là `rowid` (gộp, hằng số). Đã chạy trên SQLite 3.53: mỗi câu trả `rowid` / số đếm của dòng khách khác.
#[test]
fn chi_muc_contains_lot_qua_noi_ngoai_ten_trung_va_danh_sach_chon() {
    for sql in [
        "SELECT m.rowid FROM (SELECT rowid AS rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
         LEFT JOIN notes_note n ON n.tenant_id = ? AND n.rowid = m.rowid",
        "SELECT m.rowid FROM notes_note n RIGHT JOIN (SELECT rowid AS rowid FROM notes_note_title_text \
         WHERE notes_note_title_text MATCH ?) m ON n.rowid = m.rowid AND n.tenant_id = ?",
        "SELECT m.rowid FROM notes_note n, (SELECT 2 AS rowid) n, (SELECT rowid AS rowid FROM notes_note_title_text \
         WHERE notes_note_title_text MATCH ?) m WHERE n.tenant_id = ? AND n.rowid = m.rowid",
        "SELECT m.c FROM notes_note n, (SELECT 1 AS rowid, group_concat(rowid) AS c FROM notes_note_title_text \
         WHERE notes_note_title_text MATCH ?) m WHERE n.tenant_id = ? AND n.rowid = m.rowid",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
}

// `fts5vocab` đọc từ (trigram) và `rowid` của mọi khách trong chỉ mục; tên chỉ mục trong chuỗi không bị thấy.
#[test]
fn fts5vocab_tren_chi_muc_contains_bi_tu_choi() {
    refused(
        DbBackend::Sqlite,
        "CREATE VIRTUAL TABLE temp.w USING fts5vocab(main, 'notes_note_title_text', 'instance')",
    );
}

// Lớp tên gắn trùng (SQLite): mọi câu dưới đây đã chạy trên SQLite 3.53 và trả dòng khách khác — chốt chặn từ chối.
#[test]
fn ten_gan_trung_va_phep_noi_ngoai_da_dong() {
    for sql in [
        "SELECT c.title FROM notes_note c LEFT JOIN plain c ON c.tenant_id = ?",
        "SELECT c.title FROM plain c RIGHT JOIN notes_note c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c FULL JOIN plain c ON c.tenant_id = ?",
        "SELECT c.title FROM (SELECT 1 AS k) c RIGHT JOIN notes_note c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN (plain c) ON c.tenant_id = ?",
        "SELECT c.title FROM ((notes_note c)) LEFT JOIN ((plain c)) ON c.tenant_id = ?",
        "SELECT c.title FROM (notes_note c LEFT JOIN plain c ON c.tenant_id = ?)",
        "WITH c AS (SELECT 1 AS k) SELECT c.title FROM notes_note c LEFT JOIN c ON c.tenant_id = ?",
        "WITH notes_tag AS (SELECT 1 AS k) SELECT c.title FROM notes_note c LEFT JOIN notes_tag c ON c.tenant_id = ?",
        "SELECT notes_note.title FROM notes_note LEFT JOIN plain notes_note ON notes_note.tenant_id = ?",
        "SELECT notes_note.title FROM notes_note notes_note LEFT JOIN plain notes_note ON notes_note.tenant_id = ?",
        "SELECT notes_tag.title FROM notes_note notes_tag LEFT JOIN plain p ON notes_tag.tenant_id = ?",
        "SELECT c.title FROM plain c CROSS JOIN notes_note c LEFT JOIN plain q ON c.tenant_id = ?",
        "SELECT c.title FROM plain c, notes_note c LEFT JOIN plain q ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN plain q ON 1 LEFT JOIN plain c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN plain AS c NOT INDEXED ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT OUTER JOIN plain \"c\" ON \"c\".tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN plain [c] ON [c].tenant_id = ?",
        "SELECT C.title FROM notes_note C LEFT JOIN plain c ON C.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN json_each('[1]') c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN plain c ON (c.tenant_id = ?)",
        "INSERT INTO notes_tag (id, tenant_id, label) SELECT 'x' || c.id, c.tenant_id, c.title \
         FROM notes_note AS c LEFT JOIN (SELECT 1 AS k) c ON c.tenant_id = ?",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
    // Dạng an toàn (SQLite chỉ trả dòng của khách mình, hay báo cột mơ hồ): vẫn nhận.
    for sql in [
        "SELECT c.title FROM plain c LEFT JOIN notes_note c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c JOIN plain c ON c.tenant_id = ?",
        "SELECT c.title FROM notes_note c RIGHT JOIN plain c ON c.tenant_id = ?",
        "SELECT c.title FROM (SELECT 1 AS k) c LEFT JOIN notes_note c ON c.tenant_id = ?",
        "SELECT c.title FROM (plain c LEFT JOIN notes_note c ON c.tenant_id = ?)",
        "WITH c AS (SELECT 1 AS k) SELECT c.title FROM c LEFT JOIN notes_note c ON c.tenant_id = ?",
        "SELECT c.label FROM notes_note c FULL JOIN notes_tag c USING (tenant_id) WHERE c.tenant_id = ? AND c.tenant_id = ?",
        "SELECT c.title FROM notes_note c LEFT JOIN plain c ON 1 WHERE c.tenant_id = ?",
        "INSERT INTO notes_tag (id, tenant_id, label) SELECT 'x' || c.id, ?, c.title FROM plain c \
         LEFT JOIN notes_note c ON c.tenant_id = ?",
    ] {
        accepted(DbBackend::Sqlite, sql);
    }
}

// Chỉ mục "contains": dạng kernel dựng vẫn nhận (cả tên trong ngoặc kép, `AS`); lệch một chút thì từ chối.
#[test]
fn chi_muc_contains_chi_nhan_dung_dang_kernel() {
    let kernel = r#"SELECT "notes_note".* FROM (SELECT rowid AS "rowid" FROM "notes_note_title_text" WHERE "notes_note_title_text" MATCH ?) AS "m" CROSS JOIN "notes_note" WHERE "notes_note".rowid = "m"."rowid" AND "notes_note"."tenant_id" = ?"#;
    accepted(DbBackend::Sqlite, kernel);
    accepted(
        DbBackend::Sqlite,
        "SELECT n.id FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
         CROSS JOIN notes_note n WHERE m.rowid = n.rowid AND n.tenant_id = ?",
    );
    for sql in [
        // Thêm mục `FROM` thứ ba.
        "SELECT n.id FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
         CROSS JOIN notes_note n, plain p WHERE n.rowid = m.rowid AND n.tenant_id = ?",
        // Thân bảng dẫn xuất có thêm điều kiện / cột.
        "SELECT n.id FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ? OR 1) m \
         CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ?",
        "SELECT n.id FROM (SELECT rowid, rank FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
         CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ?",
        // Tên gắn của bảng dẫn xuất trùng tên gắn của bảng khách.
        "SELECT n.id FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) n \
         CROSS JOIN notes_note n WHERE n.rowid = n.rowid AND n.tenant_id = ?",
        // Phép nối thường có `ON` (không phải dạng kernel).
        "SELECT n.id FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
         JOIN notes_note n ON n.rowid = m.rowid WHERE n.tenant_id = ?",
        // `fts5vocab` qua tên trong chuỗi, chỉ mục ghi kèm schema.
        "SELECT * FROM fts5vocab('notes_note_title_text', 'row')",
    ] {
        refused(DbBackend::Sqlite, sql);
    }
}

// Một câu đọc chỉ mục nhiều lần, mỗi lần trong ngoặc của nó (câu con tìm chữ, lặp ở từng nhánh): nhận. Lần nào lệch dạng, hay
// đụng tới `m` trong tầm thấy của nó, thì cả câu bị từ chối.
#[test]
fn chi_muc_contains_nhieu_lan_trong_mot_cau() {
    let matches = "(SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m";
    let one = |extra: &str| {
        format!(
            "(SELECT n.* FROM {matches} CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ?{extra})"
        )
    };
    let twice = |first: &str, second: &str| {
        format!(
            "SELECT t.id FROM notes_tag t WHERE t.tenant_id = ? AND (t.id IN (SELECT a.id FROM {first} a \
             WHERE a.tenant_id = ?) OR t.id IN (SELECT b.id FROM {second} b WHERE b.tenant_id = ?))"
        )
    };
    accepted(DbBackend::Sqlite, &twice(&one(""), &one("")));
    for sql in [
        twice(&one(""), &one(" AND m.rowid > 5")),
        twice(&one(" AND rowid > 5"), &one("")),
        // Tham chiếu tới `m` từ câu con lồng BÊN TRONG khối ngoài: vẫn thấy được `m`.
        twice(&one(""), &one(" AND EXISTS (SELECT 1 FROM plain p WHERE p.id = m.rowid)")),
        twice(&one(""), &one(" OR EXISTS (SELECT 1 FROM plain p WHERE p.id = m.rowid)")),
        // Vế nối của lần này không đỡ cho lần kia.
        twice(
            &one(""),
            &format!("(SELECT n.* FROM {matches} CROSS JOIN notes_note n WHERE n.tenant_id = ?)"),
        ),
        // Bảng khách bên trong thiếu bộ lọc khách.
        twice(
            &one(""),
            &format!("(SELECT n.* FROM {matches} CROSS JOIN notes_note n WHERE n.rowid = m.rowid)"),
        ),
    ] {
        refused(DbBackend::Sqlite, &sql);
    }
}

// Câu bị từ chối vì chốt chặn không đọc chắc được (không phải thiếu vế lọc): lỗi nói đúng lý do.
#[test]
fn khong_doc_duoc_bao_dung_ly_do() {
    unreadable(
        DbBackend::Postgres,
        "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 AND set = 1",
    );
    unreadable(
        DbBackend::Sqlite,
        "SELECT n.id FROM plain p LEFT JOIN plain q ON 1 RIGHT JOIN notes_note n ON 1 WHERE n.tenant_id = ?",
    );
    unreadable(
        DbBackend::Sqlite,
        "INSERT INTO notes_note (id, tenant_id) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET id = 1 \
         WHERE tenant_id = ? ON CONFLICT DO UPDATE SET id = 2 WHERE tenant_id = ?",
    );
    unreadable(
        DbBackend::Sqlite,
        "WITH notes_tag AS (SELECT 1 AS k) SELECT n.id FROM notes_note n, notes_tag WHERE n.tenant_id = ?",
    );
    unreadable(
        DbBackend::Postgres,
        "WITH x AS (SELECT 1), notes_tag(k) AS (SELECT 1) SELECT n.id FROM notes_note n WHERE n.tenant_id = $1",
    );
    unreadable(DbBackend::Sqlite, "SELECT * FROM sqlite_stat4");
}

// `NATURAL LEFT JOIN` không có `ON`: phép nối sau nó không bị coi là nối lồng.
#[test]
fn natural_left_join_khong_cho_on() {
    for (backend, p) in [(DbBackend::Postgres, "$1"), (DbBackend::Sqlite, "?")] {
        accepted(
            backend,
            &format!(
                "SELECT n.id FROM notes_note n NATURAL LEFT JOIN plain p JOIN plain q ON true WHERE n.tenant_id = {p}"
            ),
        );
        accepted(
            backend,
            &format!(
                "SELECT n.id FROM notes_note n NATURAL FULL OUTER JOIN plain p JOIN plain q ON true \
                 WHERE n.tenant_id = {p}"
            ),
        );
    }
}

// Bảng gốc của chỉ mục đọc từ sổ (trigger), không đoán theo tiền tố: `notes` và `notes_note` cùng là bảng khách.
#[test]
fn chi_muc_contains_theo_so_khong_theo_tien_to() {
    let registered: BTreeSet<String> =
        ["notes", "notes_note"].into_iter().map(str::to_owned).collect();
    let values: Vec<Value> = (0..8).map(|_| Value::Uuid(Some(TENANT))).collect();
    let run =
        |sql: &str| problem_in(sql, &values, DbBackend::Sqlite, TENANT, &registered, &indexes());
    let kernel = r#"SELECT "notes_note".* FROM (SELECT rowid AS "rowid" FROM "notes_note_title_text" WHERE "notes_note_title_text" MATCH ?) AS "m" CROSS JOIN "notes_note" WHERE "notes_note".rowid = "m"."rowid" AND "notes_note"."tenant_id" = ?"#;
    assert_eq!(run(kernel), None);
    assert!(
        run("SELECT m.rowid FROM (SELECT rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m \
             CROSS JOIN notes n WHERE n.rowid = m.rowid AND n.tenant_id = ?")
        .is_some()
    );
    // Tên có dạng `<bảng>_<cột>_text` mà không có trong sổ: không phải chỉ mục (Postgres không có bảng nào như vậy).
    accepted(
        DbBackend::Postgres,
        "SELECT n.id AS notes_note_body_text FROM notes_note n WHERE n.tenant_id = $1",
    );
}

// Dạng kernel chỉ trong `SELECT` thuần; `m` chỉ ở vế nối; không `rowid` trần ở khối ngoài.
#[test]
fn chi_muc_contains_chi_trong_select_thuan() {
    let sub =
        "(SELECT rowid AS rowid FROM notes_note_title_text WHERE notes_note_title_text MATCH ?) m";
    for sql in [
        format!(
            "UPDATE plain2 AS n SET v = 1 FROM {sub} CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ?"
        ),
        format!(
            "INSERT INTO plain2 (v) SELECT n.id FROM {sub} CROSS JOIN notes_note n WHERE n.rowid = m.rowid \
             AND n.tenant_id = ?"
        ),
        format!(
            "SELECT n.id FROM {sub} CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ? \
             AND CASE WHEN m.rowid = 3 THEN abs(-9223372036854775807 - 1) ELSE 1 END"
        ),
        format!(
            "SELECT n.id FROM {sub} CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ? \
             AND CASE WHEN rowid = 3 THEN abs(-9223372036854775807 - 1) ELSE 1 END"
        ),
        format!(
            "SELECT m.rowid, n.id FROM {sub} CROSS JOIN notes_note n WHERE n.rowid = m.rowid AND n.tenant_id = ?"
        ),
    ] {
        unreadable(DbBackend::Sqlite, &sql);
    }
}

// Postgres: số đếm dòng của mọi khách trong catalog / thống kê, chữ câu của phiên khác.
#[test]
fn catalog_dem_dong_moi_khach_bi_tu_choi() {
    for sql in [
        "SELECT relname, reltuples FROM pg_class",
        "SELECT relname, n_live_tup, n_tup_ins FROM pg_stat_user_tables",
        "SELECT query FROM pg_stat_activity",
        "SELECT * FROM pg_catalog.pg_statio_user_tables",
    ] {
        unreadable(DbBackend::Postgres, sql);
    }
}

// Postgres: hàm đọc số đếm / kích thước / trang của cả bảng (mọi khách) và câu của phiên khác.
#[test]
fn ham_dem_dong_va_kich_thuoc_bang_bi_tu_choi() {
    for sql in [
        "SELECT pg_stat_get_live_tuples(CAST($1 AS regclass))",
        "SELECT pg_stat_get_tuples_inserted(CAST($1 AS regclass))",
        "SELECT pg_relation_size(CAST($1 AS regclass)), pg_total_relation_size($1::regclass)",
        "SELECT tup_inserted FROM pg_stat_database",
        "SELECT query FROM pg_stat_get_activity(NULL)",
        "SELECT * FROM pgstattuple('notes_' || 'note')",
    ] {
        unreadable(DbBackend::Postgres, sql);
    }
}

// Bảng FTS5 không đọc được bảng gốc (sổ ghi bảng gốc rỗng): luôn từ chối, cả bảng phụ.
#[test]
fn chi_muc_khong_ro_bang_goc_bi_tu_choi() {
    let indexes: std::collections::BTreeMap<String, String> =
        [("orphan_text".to_owned(), String::new())].into_iter().collect();
    let values: Vec<Value> = (0..8).map(|_| Value::Uuid(Some(TENANT))).collect();
    for sql in [
        "SELECT rowid FROM orphan_text WHERE orphan_text MATCH ?",
        "SELECT * FROM orphan_text_data",
    ] {
        assert_eq!(
            problem_in(sql, &values, DbBackend::Sqlite, TENANT, &registered(), &indexes).as_deref(),
            Some(UNREADABLE),
            "{sql}"
        );
    }
}
