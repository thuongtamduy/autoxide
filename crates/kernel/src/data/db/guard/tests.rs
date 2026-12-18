//! Tests of the runtime tenant guard.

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
        let database =
            crate::database::Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let backend = database.write().get_database_backend();
        use sea_orm::ConnectionTrait as _;
        // Bảng tên có chữ hoa: Postgres giữ đúng chữ của `"Tmodguard_Upper"`, sổ cũng phải giữ.
        for table in ["tmodguard_items", "\"Tmodguard_Upper\""] {
            let create =
                format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY, tenant_id uuid NOT NULL)");
            let statement = crate::database::statement(backend, &create, Vec::<Value>::new());
            database.write().execute_raw(statement).await.unwrap();
        }
        register_live_tenant_tables(&database).await.unwrap();
        for table in ["tmodguard_items", "\"Tmodguard_Upper\""] {
            let sql = format!("SELECT id FROM {table}");
            let unfiltered = crate::database::statement(backend, &sql, Vec::<Value>::new());
            assert!(
                check(Some(TENANT), &unfiltered).is_err(),
                "the new tenant table is guarded: {table}"
            );
        }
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
    let select = r#"SELECT "notes_note"."tenant_id" FROM "notes_note" WHERE "notes_note"."id" = ?"#;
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
        ("INSERT INTO notes_note (id, tenant_id, title) SELECT id, ?, title FROM notes_note", 1),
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
    let pull_pg =
        r#"UPDATE "notes_note" SET "tenant_id" = $1, "title" = $2 WHERE "notes_note"."id" = $3"#;
    assert_eq!(postgres(pull_pg, &[t(), "x".into(), uuid(OTHER)]).as_deref(), Some("notes_note"));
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
    assert_eq!(postgres(push_pg, &["x".into(), uuid(OTHER), t()]).as_deref(), Some("notes_note"));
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
    // Kiểm độc lập: gán theo bộ, vùng SET bị cắt sớm, `excluded` của INSERT … SELECT, nhiều INSERT, alias `excluded`.
    let o = || uuid(OTHER);
    let id = || uuid(Uuid::from_u128(99));
    let leaks: [(&str, Vec<Value>); 7] = [
        (
            "UPDATE notes_note SET (title, tenant_id) = (?, ?) WHERE tenant_id = ?",
            vec!["x".into(), o(), t()],
        ),
        (
            "UPDATE notes_note SET (title, tenant_id) = (?, ?) WHERE tenant_id = ?",
            vec!["x".into(), t(), t()],
        ),
        (
            "UPDATE notes_note SET title = ? IS DISTINCT FROM ?, tenant_id = ? WHERE tenant_id = ?",
            vec!["a".into(), "b".into(), o(), t()],
        ),
        (
            r#"UPDATE notes_note SET title = "from", tenant_id = ? WHERE tenant_id = ?"#,
            vec![o(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) SELECT ?, ? WHERE true ON CONFLICT (id) DO UPDATE SET tenant_id = excluded.tenant_id WHERE notes_note.tenant_id = ?",
            vec![id(), o(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) SELECT ?, ? WHERE ? IS NOT NULL",
            vec![id(), o(), t()],
        ),
        ("UPDATE notes_note SET tenant_id = ? || '' WHERE tenant_id = ?", vec![t(), t()]),
    ];
    for (sql, values) in leaks {
        assert!(sqlite(sql, &values).is_some(), "let through: {sql}");
    }
    let cte = "WITH c AS (INSERT INTO notes_tag (id, tenant_id) VALUES ($1,$2) RETURNING id, tenant_id) INSERT INTO notes_note (id, tenant_id) SELECT id, $3 FROM c WHERE tenant_id = $2 ON CONFLICT (id) DO UPDATE SET tenant_id = excluded.tenant_id WHERE notes_note.tenant_id = $2";
    assert!(postgres(cte, &[id(), t(), o()]).is_some());
    let alias = "WITH k AS (INSERT INTO notes_tag (id, tenant_id) VALUES ($3, $2) ON CONFLICT (id) DO UPDATE SET id = excluded.id WHERE notes_tag.tenant_id = $2 RETURNING id) UPDATE notes_note SET tenant_id = excluded.tenant_id FROM (SELECT $1::uuid AS tenant_id) AS excluded WHERE notes_note.tenant_id = $2";
    assert!(postgres(alias, &[o(), t(), id()]).is_some());
    // INSERT … SELECT đúng khách (cột `tenant_id` của bảng khách đã lọc, hay tham số của khách): đạt.
    let copy = "INSERT INTO notes_tag (tenant_id, id) SELECT n.tenant_id, n.id FROM notes_note n WHERE n.tenant_id = ?";
    assert_eq!(sqlite(copy, &[t()]), None);
    let param = "INSERT INTO notes_tag (id, tenant_id) SELECT n.id, ? FROM notes_note n WHERE n.tenant_id = ?";
    assert_eq!(sqlite(param, &[t(), t()]), None);
    assert!(sqlite(param, &[o(), t()]).is_some());
    // Kiểm độc lập lần 2: UNION sau VALUES / SELECT, schema trước tên bảng, nguồn của `tenant_id` trong SELECT,
    // `[tên]` / backtick, `?NNN`, chuỗi làm tên bảng, tên Unicode.
    let leaks2: [(&str, Vec<Value>); 10] = [
        (
            "INSERT INTO notes_note (id, tenant_id) VALUES (?, ?) UNION ALL SELECT ?, ?",
            vec![id(), t(), id(), o()],
        ),
        (
            "INSERT INTO notes_note (tenant_id, id) SELECT ?, ? UNION ALL SELECT ?, ?",
            vec![t(), id(), o(), id()],
        ),
        (
            "INSERT INTO main.notes_note (id, tenant_id) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = ?",
            vec![id(), o(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) SELECT ?, tenant_id FROM (SELECT ? AS tenant_id) o WHERE NOT EXISTS (SELECT 1 FROM notes_tag g WHERE g.tenant_id = ?)",
            vec![id(), o(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) SELECT ?, n.tenant_id FROM (SELECT ? AS tenant_id) n WHERE NOT EXISTS (SELECT 1 FROM notes_tag n WHERE n.tenant_id = ?)",
            vec![id(), o(), t()],
        ),
        ("UPDATE notes_note SET [tenant_id] = ? WHERE tenant_id = ?", vec![o(), t()]),
        ("UPDATE notes_note SET `tenant_id` = ? WHERE tenant_id = ?", vec![o(), t()]),
        ("SELECT id FROM notes_note WHERE tenant_id = ?2 AND id <> ?1", vec![t(), o()]),
        ("DELETE FROM 'notes_note' WHERE id <> ?", vec![id()]),
        ("SELECT id FROM notes_note WHERE tenant_id = :t", vec![t()]),
    ];
    for (sql, values) in leaks2 {
        assert!(sqlite(sql, &values).is_some(), "let through: {sql}");
    }
    let pg_union =
        "INSERT INTO notes_note (id, tenant_id) VALUES ($1, $2) UNION ALL VALUES ($3, $4)";
    assert!(postgres(pg_union, &[id(), t(), id(), o()]).is_some());
    let unicode = r#"UPDATE notes_note SET U&"tenant\005fid" = $1 WHERE tenant_id = $2"#;
    assert!(postgres(unicode, &[o(), t()]).is_some());
    // `?NNN` đúng thứ tự gắn: đạt.
    assert_eq!(
        sqlite("SELECT id FROM notes_note WHERE tenant_id = ?2 AND id <> ?1", &[o(), t()]),
        None
    );
    // Câu hợp lệ: so cột với cột trong UPDATE, INSERT có alias, DISTINCT ON.
    let pair = "UPDATE notes_note SET title = ? WHERE tenant_id = ? AND EXISTS (SELECT 1 FROM notes_tag g WHERE g.tenant_id = ? AND g.tenant_id = notes_note.tenant_id)";
    assert_eq!(sqlite(pair, &["x".into(), t(), t()]), None);
    let aliased = "INSERT INTO notes_note AS n (id, tenant_id) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE n.tenant_id = $2";
    assert_eq!(postgres(aliased, &[id(), t()]), None);
    let distinct = "INSERT INTO notes_tag (id, tenant_id) SELECT DISTINCT ON (n.id) n.id, n.tenant_id FROM notes_note n WHERE n.tenant_id = $1";
    assert_eq!(postgres(distinct, &[t()]), None);
    // Kiểm độc lập lần 3: vế lọc sai phạm vi (ON của LEFT JOIN, OR không ngoặc, CTE), `?NNN` trộn `?`, chuỗi ở chỗ
    // tên, REPLACE, `[` và comment `\r` của Postgres, nhiều lệnh.
    let leaks3: [(&str, Vec<Value>); 9] = [
        (
            "SELECT n.id FROM notes_note n LEFT JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = ? AND n.tenant_id = ?",
            vec![t(), t()],
        ),
        (
            "DELETE FROM notes_note WHERE tenant_id = ? AND id = ? OR title = ?",
            vec![t(), id(), "x".into()],
        ),
        ("SELECT id FROM notes_note WHERE ?1 IS NOT NULL AND tenant_id = ?", vec![o(), t()]),
        ("SELECT n.id FROM notes_tag t, 'notes_note' n WHERE t.tenant_id = ?", vec![t()]),
        ("UPDATE OR IGNORE 'notes_note' SET title = ?", vec!["x".into()]),
        ("UPDATE notes_note SET 'tenant_id' = ? WHERE tenant_id = ?", vec![o(), t()]),
        ("INSERT OR REPLACE INTO notes_note (id, tenant_id) VALUES (?, ?)", vec![id(), t()]),
        ("SELECT id FROM notes_note WHERE NOT tenant_id = ?", vec![t()]),
        ("SELECT id FROM notes_tag WHERE tenant_id = ?; DELETE FROM notes_note", vec![t()]),
    ];
    for (sql, values) in leaks3 {
        assert!(sqlite(sql, &values).is_some(), "let through: {sql}");
    }
    let cte = "WITH d AS (DELETE FROM notes_note WHERE id = $2 RETURNING *) SELECT * FROM d WHERE tenant_id = $1";
    assert!(postgres(cte, &[t(), id()]).is_some());
    let array = "SELECT ARRAY['a]'] AS x, n.id FROM notes_note n";
    assert!(postgres(array, &[]).is_some());
    let comment =
        "SELECT id FROM notes_tag WHERE tenant_id = $1 -- x\rUNION ALL SELECT id FROM notes_note";
    assert!(postgres(comment, &[t()]).is_some());
    // Câu hợp lệ: LEFT JOIN lọc bảng nối trong ON và bảng trái trong WHERE; OR trong ngoặc; `;` cuối câu.
    let left = "SELECT n.id FROM notes_note n LEFT JOIN notes_tag g ON g.note_id = n.id AND g.tenant_id = ? WHERE n.tenant_id = ?";
    assert_eq!(sqlite(left, &[t(), t()]), None);
    let grouped = "DELETE FROM notes_note WHERE tenant_id = ? AND (id = ? OR title = ?);";
    assert_eq!(sqlite(grouped, &[t(), id(), "x".into()]), None);
    // Kiểm độc lập lần 4: vế lọc phải nằm trong WHERE / ON / HAVING của chính khối truy vấn, không cạnh OR ở lớp ngoài,
    // không sau NOT; JOIN bảng dẫn xuất; tên trong ngoặc kép trùng từ khoá; RIGHT / FULL JOIN; `$` trong tên.
    let leaks4: [&str; 10] = [
        "SELECT n.id FROM notes_note n WHERE NOT EXISTS (SELECT 1 FROM notes_tag g WHERE g.note_id = n.id AND g.tenant_id = $1 AND n.tenant_id = $1)",
        "SELECT n.id FROM notes_note n WHERE (n.tenant_id = $1 AND n.id = $2) OR n.title = $3",
        "SELECT n.id FROM notes_note n WHERE n.title = $2 OR EXISTS (SELECT 1 FROM notes_tag g WHERE g.tenant_id = $1 AND n.tenant_id = $1)",
        "SELECT n.id FROM notes_note n WHERE NOT (n.tenant_id = $1)",
        "SELECT id, CASE WHEN tenant_id = $1 THEN title END FROM notes_note",
        "SELECT n.id, s.c FROM notes_note n LEFT JOIN (SELECT note_id, count(*) c FROM notes_tag WHERE tenant_id = $1 GROUP BY note_id) s ON s.note_id = n.id AND n.tenant_id = $1",
        "SELECT id FROM notes_note WHERE tenant_id = $1 AND title IS DISTINCT FROM $2 OR id = $3",
        r#"SELECT id FROM notes_note WHERE tenant_id = $1 AND "order" > $2 OR id = $3"#,
        "SELECT g.id FROM kernel_lookup k RIGHT JOIN notes_tag g ON g.code = k.code AND g.tenant_id = $1",
        "SELECT id AS x$y$ FROM notes_note",
    ];
    for sql in leaks4 {
        let values = vec![t(), "x".into(), id()];
        assert!(postgres(sql, &values).is_some(), "let through: {sql}");
    }
    // Câu hợp lệ: EXISTS lọc riêng hai khối; vế lọc trong ngoặc không có OR; keyset của bộ dựng câu.
    let exists = "SELECT n.id FROM notes_note n WHERE n.tenant_id = $1 AND NOT EXISTS (SELECT 1 FROM notes_tag g WHERE g.tenant_id = $1 AND g.note_id = n.id)";
    assert_eq!(postgres(exists, &[t()]), None);
    let keyset = r#"SELECT "n"."id" FROM "notes_note" AS "n" WHERE "n"."tenant_id" = $1 AND ("n"."id" > $2 OR ("n"."id" = $3 AND "n"."title" > $4))"#;
    assert_eq!(postgres(keyset, &[t(), id(), id(), "x".into()]), None);
    let wrapped = "SELECT id FROM notes_note WHERE (tenant_id = $1)";
    assert_eq!(postgres(wrapped, &[t()]), None);
    // Kiểm độc lập lần 5: WHERE chọn index của `ON CONFLICT (…)`, HAVING, UNION dùng chung vế lọc, kết quả so sánh bị
    // dùng tiếp, nối lồng không ngoặc.
    let leaks5: [&str; 8] = [
        "INSERT INTO notes_note (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) WHERE tenant_id = $2 DO UPDATE SET title = excluded.title",
        "SELECT title, count(*) FROM notes_note GROUP BY title HAVING tenant_id = $2",
        "SELECT id FROM notes_tag WHERE tenant_id = $2 AND tenant_id = $2 UNION SELECT id FROM notes_note",
        "SELECT id FROM notes_note WHERE (tenant_id = $2) IS NOT TRUE",
        "SELECT id FROM notes_note WHERE tenant_id = $2 IS NOT NULL",
        "SELECT id FROM notes_note WHERE tenant_id = $2 = 0",
        "SELECT id FROM notes_note WHERE NOT (tenant_id = $2 AND id = $1)",
        "SELECT n.id FROM notes_note n LEFT JOIN notes_tag g JOIN notes_note m ON m.id = g.note_id ON g.note_id = n.id AND n.tenant_id = $2 AND g.tenant_id = $2 AND m.tenant_id = $2",
    ];
    for sql in leaks5 {
        let values = vec![id(), t(), "x".into()];
        assert!(postgres(sql, &values).is_some(), "let through: {sql}");
    }
    let partial = "INSERT INTO notes_note (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) WHERE title IS NOT NULL DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = $2";
    assert_eq!(postgres(partial, &[id(), t(), "x".into()]), None);
    let locked = r#"SELECT "notes_note"."id" FROM "notes_note" WHERE "notes_note"."tenant_id" = $1 FOR UPDATE"#;
    assert_eq!(postgres(locked, &[t()]), None);
    let paged = "SELECT id FROM notes_note WHERE tenant_id = $1 OFFSET 2";
    assert_eq!(postgres(paged, &[t()]), None);
    let union = "SELECT id FROM notes_tag WHERE tenant_id = $1 UNION SELECT id FROM notes_note WHERE tenant_id = $1";
    assert_eq!(postgres(union, &[t()]), None);
    // `excluded` ngoài upsert không phải dòng vừa chèn.
    let fake = "UPDATE notes_note SET tenant_id = excluded.tenant_id FROM excluded WHERE notes_note.tenant_id = ?";
    assert!(sqlite(fake, &[t()]).is_some());
}

// SQL tay hợp lệ mà trước đây bị từ chối: RIGHT JOIN (vế trái một bảng, ON lọc bảng đó), FULL JOIN (lọc cả hai bên ở
// WHERE), `HAVING x.tenant_id = ?` khi nhóm theo đúng `x.tenant_id`, upsert lọc dòng đang có bằng `= excluded.tenant_id`.
// Cùng các biến thể vẫn phải chặn.
#[test]
fn sql_tay_hop_le_it_gap_duoc_nhan_an_toan() {
    let t = || uuid(TENANT);
    let id = || uuid(Uuid::from_u128(99));
    let allowed: [(&str, Vec<Value>); 7] = [
        (
            "SELECT n.id FROM notes_note n RIGHT JOIN notes_tag g ON g.note_id = n.id AND n.tenant_id = $1 WHERE g.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT g.id FROM (SELECT id FROM notes_note WHERE tenant_id = $1) x RIGHT OUTER JOIN notes_tag g ON g.note_id = x.id WHERE g.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT n.id FROM notes_note n FULL JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = $1 AND g.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT n.tenant_id, count(*) FROM notes_note n GROUP BY n.tenant_id HAVING n.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT n.title, count(*) FROM notes_note n GROUP BY n.title, n.tenant_id HAVING count(*) > 1 AND n.tenant_id = $1",
            vec![t()],
        ),
        (
            "INSERT INTO notes_note AS t (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE t.tenant_id = excluded.tenant_id",
            vec![id(), t(), "x".into()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) VALUES ($1, $2), ($3, $2) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = excluded.tenant_id RETURNING id",
            vec![id(), t(), id()],
        ),
    ];
    for (sql, values) in &allowed {
        assert_eq!(postgres(sql, values), None, "refused: {sql}");
    }
    let sqlite_upsert = "INSERT INTO notes_note (id, tenant_id) VALUES (?, ?) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = excluded.tenant_id";
    assert_eq!(sqlite(sqlite_upsert, &[id(), t()]), None);
    let leaks: [(&str, Vec<Value>); 17] = [
        // Kiểm độc lập: `excluded` đặt lại tên trong subquery của `DO UPDATE` (bảng dẫn xuất, bảng nối) mang khách khác.
        (
            "INSERT INTO notes_note AS t (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET title = (SELECT n.title FROM notes_note n, (SELECT $4 AS tenant_id) excluded WHERE n.tenant_id = excluded.tenant_id LIMIT 1) WHERE t.tenant_id = excluded.tenant_id RETURNING title",
            vec![id(), t(), "x".into(), uuid(OTHER)],
        ),
        (
            "INSERT INTO notes_note AS t (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET title = (SELECT n.title FROM notes_note n JOIN notes_tag excluded ON excluded.tenant_id = $4 WHERE n.tenant_id = excluded.tenant_id LIMIT 1) WHERE t.tenant_id = excluded.tenant_id",
            vec![id(), t(), "x".into(), uuid(OTHER)],
        ),
        // `excluded.tenant_id` chỉ tính ở khối của bảng đích, cho chính bảng đó (chặt hơn cần: subquery phải lọc bằng
        // tham số của khách).
        (
            "INSERT INTO notes_note AS t (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET title = (SELECT n.title FROM notes_note n WHERE n.tenant_id = excluded.tenant_id LIMIT 1) WHERE t.tenant_id = excluded.tenant_id",
            vec![id(), t(), "x".into()],
        ),
        // RIGHT JOIN: bảng bên phải giữ mọi dòng, vế lọc của nó trong ON không lọc gì.
        (
            "SELECT 1 FROM notes_note n RIGHT JOIN notes_tag g ON n.tenant_id = $1 AND g.tenant_id = $1",
            vec![t()],
        ),
        // Vế trái là một phép nối khác: không đọc chắc được.
        (
            "SELECT 1 FROM notes_note n JOIN notes_tag g ON g.note_id = n.id RIGHT JOIN notes_tag h ON h.note_id = g.note_id AND g.tenant_id = $1 WHERE n.tenant_id = $1 AND h.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT 1 FROM notes_note n, notes_tag g RIGHT JOIN notes_tag h ON h.tenant_id = $1 AND g.tenant_id = $1 WHERE n.tenant_id = $1 AND h.tenant_id = $1",
            vec![t()],
        ),
        // FULL JOIN: vế lọc trong ON không lọc bên nào.
        (
            "SELECT 1 FROM notes_note n FULL JOIN notes_tag g ON g.note_id = n.id AND n.tenant_id = $1 AND g.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT 1 FROM notes_note n FULL JOIN notes_tag g ON g.note_id = n.id WHERE n.tenant_id = $1",
            vec![t()],
        ),
        // HAVING: không nhóm theo đúng cột, không ghi tên gắn (có thể là alias của cột chọn), cạnh OR, khối khác.
        (
            "SELECT n.title, count(*) FROM notes_note n GROUP BY n.title HAVING n.tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT title AS tenant_id, count(*) FROM notes_note GROUP BY tenant_id HAVING tenant_id = $1",
            vec![t()],
        ),
        (
            "SELECT n.tenant_id FROM notes_note n GROUP BY n.tenant_id HAVING n.tenant_id = $1 OR count(*) > 1",
            vec![t()],
        ),
        (
            "SELECT n.id FROM notes_note n WHERE n.id IN (SELECT m.id FROM notes_note m WHERE m.tenant_id = $1 GROUP BY m.tenant_id) HAVING n.tenant_id = $1",
            vec![t()],
        ),
        // `excluded.tenant_id`: phần INSERT ghi khách khác, không ghi tên gắn, nằm ở WHERE chọn index, ngoài upsert.
        (
            "INSERT INTO notes_note AS t (id, tenant_id) VALUES ($1, $2), ($2, $1) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE t.tenant_id = excluded.tenant_id",
            vec![id(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE tenant_id = excluded.tenant_id",
            vec![id(), t()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) VALUES ($1, $2) ON CONFLICT (id) WHERE notes_note.tenant_id = excluded.tenant_id DO UPDATE SET title = excluded.title",
            vec![id(), t()],
        ),
        (
            "UPDATE notes_note SET title = $2 FROM excluded WHERE notes_note.tenant_id = excluded.tenant_id",
            vec![t(), "x".into()],
        ),
        (
            "INSERT INTO notes_note (id, tenant_id) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE notes_note.tenant_id = excluded.tenant_id OR notes_note.id = $1",
            vec![id(), t()],
        ),
    ];
    for (sql, values) in &leaks {
        assert!(postgres(sql, values).is_some(), "let through: {sql}");
    }
}

// Kiểm độc lập lần sáu (chạy thật trên Postgres hai khách): ép kiểu đổi giá trị (`::char` cắt uuid còn một ký tự),
// tên trong ngoặc kép khác chữ hoa / thường (Postgres phân biệt), `ON` của `DISTINCT ON` không phải mệnh đề lọc.
#[test]
fn ep_kieu_ten_trich_dan_va_distinct_on_khong_lua_duoc() {
    let t = || uuid(TENANT);
    let leaks: [&str; 7] = [
        "SELECT n.title FROM notes_note n WHERE n.tenant_id::char = $1::char",
        "SELECT count(*), string_agg(n.title, ',') FROM notes_note n GROUP BY n.tenant_id::char HAVING n.tenant_id::char = $1::char",
        "INSERT INTO notes_note AS t (id, tenant_id) VALUES ($2, $1) ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE t.tenant_id::char = excluded.tenant_id::char",
        "SELECT n.title FROM notes_note n WHERE n.tenant_id = $1::text",
        r#"SELECT "N".title FROM notes_note "N" RIGHT JOIN notes_tag n ON n.tenant_id = $1 WHERE n.tenant_id = $1"#,
        r#"SELECT 1 FROM notes_note "N", notes_tag n WHERE n.tenant_id = $1 AND n.tenant_id = $1"#,
        "SELECT DISTINCT ON (n.tenant_id = $1) left(n.title, 100) FROM notes_note n",
    ];
    for sql in leaks {
        assert!(postgres(sql, &[t(), uuid(Uuid::from_u128(99))]).is_some(), "let through: {sql}");
    }
    // Vẫn nhận: ép kiểu `::uuid` (không đổi giá trị), tên trích dẫn đúng chữ, `DISTINCT ON` có lọc ở WHERE.
    let fine: [&str; 4] = [
        "SELECT id FROM notes_note WHERE tenant_id = $1::uuid",
        "SELECT id FROM notes_note WHERE $1::UUID = tenant_id",
        r#"SELECT "n".id FROM "notes_note" "n" WHERE "n"."tenant_id" = $1"#,
        "SELECT DISTINCT ON (n.title) n.id FROM notes_note n WHERE n.tenant_id = $1 ORDER BY n.title",
    ];
    for sql in fine {
        assert_eq!(postgres(sql, &[t()]), None, "refused: {sql}");
    }
    // SQLite: tên trong ngoặc kép không phân biệt hoa thường — `"N"` là cùng tên gắn với `n`, vẫn đúng.
    let sqlite_same = r#"SELECT "N".id FROM notes_note "N" WHERE n.tenant_id = ?"#;
    assert_eq!(sqlite(sqlite_same, &[t()]), None);
}

// Rà soát phòng thủ lần bảy: upsert `INSERT … SELECT` (vế lọc của phần SELECT không lọc dòng `DO UPDATE` sửa), tên gắn
// đọc sai (ký tự ngoài ASCII, tên trích dẫn trùng từ khoá, `*`, `AS n(cột)`), `(TABLE x)`, `AS where`, `UPDATE OR
// REPLACE`, SQL trong chuỗi / dollar-quote / `DO`, NUL.
#[test]
fn ra_soat_lan_bay_khong_lua_duoc() {
    let t = || uuid(TENANT);
    let id = || uuid(Uuid::from_u128(99));
    let sqlite_leaks: [(&str, Vec<Value>); 8] = [
        (
            "INSERT INTO notes_note (id, tenant_id, title) SELECT id, ?, title FROM notes_tag WHERE tenant_id = ? AND tenant_id = ? ON CONFLICT (id) DO UPDATE SET title = excluded.title",
            vec![t(), t(), t()],
        ),
        (
            "SELECT xé.title FROM notes_note xé, (SELECT ? AS tenant_id) x WHERE x.tenant_id = ?",
            vec![t(), t()],
        ),
        (
            "SELECT x\u{a0}y.title FROM notes_note x\u{a0}y, (SELECT ? AS tenant_id) x WHERE x.tenant_id = ?",
            vec![t(), t()],
        ),
        (
            r#"SELECT "on".title FROM notes_note "on", notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?"#,
            vec![t(), t()],
        ),
        (
            r#"SELECT 1 FROM notes_note kernel_outbox LEFT JOIN kernel_outbox "on" ON kernel_outbox.tenant_id = ?"#,
            vec![t()],
        ),
        (
            "UPDATE OR REPLACE notes_note SET id = ? WHERE tenant_id = ? AND id = ?",
            vec![id(), t(), id()],
        ),
        ("SELECT title FROM notes_note\0 WHERE tenant_id = ?", vec![t()]),
        (
            "SELECT a``b.title FROM notes_note `a``b`, (SELECT ? AS tenant_id) a WHERE a.tenant_id = ?",
            vec![t(), t()],
        ),
    ];
    for (sql, values) in &sqlite_leaks {
        assert!(sqlite(sql, values).is_some(), "let through (SQLite): {sql}");
    }
    let postgres_leaks: [&str; 11] = [
        "INSERT INTO notes_note (id, tenant_id, title) SELECT g.id, $1, g.title FROM notes_tag g WHERE g.tenant_id = $1 AND tenant_id = $1 ON CONFLICT (id) DO UPDATE SET title = excluded.title",
        "SELECT k.title FROM notes_note k LEFT JOIN kernel_outbox ké ON k.tenant_id = $1",
        "SELECT n.title FROM notes_note * n, notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1",
        "SELECT title FROM notes_note AS n(id, tid), (SELECT $1::uuid AS tenant_id) x WHERE tenant_id = $1",
        "SELECT g.id, (SELECT count(*) FROM notes_note AS n(id, tid) WHERE tenant_id = $1) FROM notes_tag g WHERE g.tenant_id = $1",
        "WITH c AS (TABLE notes_note) SELECT c.title FROM c, notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1",
        "SELECT title AS where, true AND tenant_id = $1 FROM notes_note",
        "SELECT query_to_xml('SELECT title FROM notes_note', false, false, '')",
        "SELECT table_to_xml('notes_note', false, false, '')",
        "SELECT query_to_xml($q$SELECT title FROM notes_note$q$, false, false, '')",
        "DO $$ BEGIN DELETE FROM notes_note; END $$",
    ];
    for sql in postgres_leaks {
        assert!(postgres(sql, &[t()]).is_some(), "let through (Postgres): {sql}");
    }
    // Vẫn nhận: upsert `INSERT … SELECT` lọc dòng đang có sau `DO UPDATE`; tên gắn ngoài ASCII đọc đúng; `$` trong tên.
    let upsert = "INSERT INTO notes_note AS t (id, tenant_id, title) SELECT g.id, $1, g.title FROM notes_tag g WHERE g.tenant_id = $1 ON CONFLICT (id) DO UPDATE SET title = excluded.title WHERE t.tenant_id = $1";
    assert_eq!(postgres(upsert, &[t()]), None);
    assert_eq!(sqlite("SELECT xé.title FROM notes_note xé WHERE xé.tenant_id = ?", &[t()]), None);
    assert_eq!(
        sqlite("SELECT a$b.title FROM notes_note a$b WHERE a$b.tenant_id = ?", &[t()]),
        None
    );
}

// Rà lại lần bảy: upsert trong CTE (mỗi `DO UPDATE` xét theo khối của nó), `LEFT JOIN ONLY`, chuỗi `E'…'` chứa SQL; và
// câu hợp lệ không được chặn nhầm (subquery trong `DO UPDATE`, hàm `replace(` sau `OR`).
#[test]
fn upsert_trong_cte_only_va_chuoi_e() {
    let t = || uuid(TENANT);
    let id = || uuid(Uuid::from_u128(99));
    let leaks: [&str; 3] = [
        "WITH k AS (INSERT INTO notes_tag (id, tenant_id) VALUES ($2, $1) ON CONFLICT (id) DO UPDATE SET id = excluded.id WHERE notes_tag.tenant_id = $1 RETURNING id, tenant_id) INSERT INTO notes_note (id, tenant_id, title) SELECT id, $1, 'x' FROM k WHERE tenant_id = $1 ON CONFLICT (id) DO UPDATE SET title = excluded.title",
        "SELECT kernel_outbox.title FROM notes_note kernel_outbox LEFT JOIN ONLY kernel_outbox k ON kernel_outbox.tenant_id = $1",
        "SELECT query_to_xml(E'SELECT title FROM notes_note', false, false, '')",
    ];
    for sql in leaks {
        assert!(postgres(sql, &[t(), id()]).is_some(), "let through: {sql}");
    }
    let fine: [&str; 2] = [
        "INSERT INTO notes_note (id, tenant_id, title) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET title = (SELECT g.title FROM notes_tag g WHERE g.tenant_id = $2 LIMIT 1) WHERE notes_note.tenant_id = $2",
        "SELECT id FROM notes_note WHERE tenant_id = $2 AND (title = $3 OR replace(title, 'a', 'b') = $3)",
    ];
    for sql in fine {
        assert_eq!(postgres(sql, &[id(), t(), "x".into()]), None, "refused: {sql}");
    }
}

// Kiểm độc lập lần ba của điều phối (chạy thật trên Postgres 16 + SQLite 3.53): `WHERE` của đích xung đột có ngoặc lồng,
// `IS DISTINCT FROM` trước RIGHT JOIN, từ khoá bị đọc làm tên gắn (`TABLESAMPLE`, `INDEXED BY`), tag dollar-quote ngoài
// ASCII, SQLite chỉ hạ chữ ASCII, `#name`; và câu hợp lệ không còn bị chặn nhầm.
#[test]
fn kiem_doc_lap_lan_ba_cua_dieu_phoi() {
    let t = || uuid(TENANT);
    let id = || uuid(Uuid::from_u128(99));
    let postgres_leaks: [&str; 6] = [
        "INSERT INTO notes_note AS t (id, tenant_id, title) SELECT g.id, g.tenant_id, g.name FROM notes_tag g ON CONFLICT ((id)) WHERE tenant_id = $1 DO NOTHING",
        "INSERT INTO notes_note AS t (id, tenant_id, title) SELECT g.id, g.tenant_id, g.name FROM notes_tag g ON CONFLICT ((id)) WHERE tenant_id = $1 DO UPDATE SET title = 'x' WHERE t.tenant_id = excluded.tenant_id",
        "INSERT INTO notes_note (id, tenant_id, title) SELECT g.id, $1, g.name FROM notes_tag g ON CONFLICT (lower(title)) WHERE g.tenant_id = $1 DO NOTHING",
        "SELECT title.id FROM notes_tag g WHERE g.name IS DISTINCT FROM title RIGHT JOIN notes_note title ON title.tenant_id = $1",
        r#"SELECT 1 FROM notes_note TABLESAMPLE SYSTEM (100), (SELECT $1::uuid AS tenant_id) "tablesample" WHERE "tablesample".tenant_id = $1"#,
        "SELECT id FROM notes_note WHERE $😀$ AND tenant_id = $1 AND $😀$ <> ''",
    ];
    for sql in postgres_leaks {
        assert!(postgres(sql, &[t(), id()]).is_some(), "let through (Postgres): {sql}");
    }
    let sqlite_leaks: [(&str, Vec<Value>); 5] = [
        (
            "INSERT INTO notes_note (id, tenant_id, title) SELECT g.id, g.tenant_id, g.name FROM notes_tag g WHERE true ON CONFLICT ((id)) WHERE tenant_id = ? DO NOTHING",
            vec![t()],
        ),
        (
            r#"UPDATE notes_note INDEXED BY idx SET title = ? FROM (SELECT ? AS tenant_id) "indexed" WHERE "indexed".tenant_id = ?"#,
            vec!["x".into(), t(), t()],
        ),
        (
            r#"SELECT "É".title FROM notes_note "É", (SELECT ? AS tenant_id) é WHERE é.tenant_id = ?"#,
            vec![t(), t()],
        ),
        (
            "SELECT [É].title FROM notes_note [É], (SELECT ? AS tenant_id) é WHERE é.tenant_id = ?",
            vec![t(), t()],
        ),
        ("SELECT id FROM notes_note WHERE tenant_id = #t", vec![t()]),
    ];
    for (sql, values) in &sqlite_leaks {
        assert!(sqlite(sql, values).is_some(), "let through (SQLite): {sql}");
    }
    // Hợp lệ: subquery trong `ON` của LEFT JOIN lọc bảng của nó; comment sau `;` cuối câu; đích xung đột có ngoặc lồng
    // với lọc thật ở `DO UPDATE`; bộ dựng câu (`ORDER BY`, `LIMIT`, `FOR UPDATE`, `RETURNING`, `DEFAULT VALUES`).
    let fine: [&str; 6] = [
        "SELECT n.id FROM notes_note n LEFT JOIN notes_note m ON m.tenant_id = $1 AND m.id IN (SELECT g.id FROM notes_tag g WHERE g.tenant_id = $1) WHERE n.tenant_id = $1",
        "SELECT id FROM notes_note WHERE tenant_id = $1; -- done",
        "INSERT INTO notes_note AS t (id, tenant_id) VALUES ($2, $1) ON CONFLICT ((id)) DO UPDATE SET title = excluded.title WHERE t.tenant_id = $1",
        r#"SELECT "n"."id" FROM "notes_note" AS "n" WHERE "n"."tenant_id" = $1 ORDER BY "n"."id" DESC LIMIT $2"#,
        r#"SELECT "id" FROM "notes_note" WHERE "notes_note"."tenant_id" = $1 FOR UPDATE"#,
        r#"DELETE FROM "notes_note" WHERE "notes_note"."tenant_id" = $1 RETURNING "id""#,
    ];
    for sql in fine {
        assert_eq!(postgres(sql, &[t(), id()]), None, "refused: {sql}");
    }
}

// Kiểm độc lập trên diff lần ba: tên gắn trùng từ đứng sau bảng (`"fetch"`, `"for"`, SQLite `fetch` không ngoặc), bảng
// trong ngoặc có tên gắn sau ngoặc.
#[test]
fn ten_gan_trung_tu_khoa_va_bang_trong_ngoac() {
    let t = || uuid(TENANT);
    let postgres_leaks: [&str; 5] = [
        r#"SELECT "fetch".title FROM notes_note "fetch", notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1"#,
        r#"SELECT "for".title FROM notes_note "for", notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1"#,
        r#"SELECT "offset".title FROM notes_note "offset", notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1"#,
        "SELECT x.title FROM ONLY (notes_note) x, notes_note WHERE notes_note.tenant_id = $1 AND notes_note.tenant_id = $1",
        "SELECT x.title FROM (notes_note n JOIN notes_tag g ON g.tenant_id = $1) x, (SELECT $1::uuid AS tenant_id) n WHERE n.tenant_id = $1",
    ];
    for sql in postgres_leaks {
        assert!(postgres(sql, &[t()]).is_some(), "let through (Postgres): {sql}");
    }
    let sqlite_leaks: [&str; 4] = [
        "SELECT fetch.title FROM notes_note fetch, notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?",
        "SELECT for.title FROM notes_note for, notes_note WHERE notes_note.tenant_id = ? AND notes_note.tenant_id = ?",
        "SELECT x.title FROM (notes_note n) x, (SELECT ? AS tenant_id) n WHERE n.tenant_id = ?",
        "SELECT id FROM notes_note WHERE tenant_id = :é",
    ];
    for sql in sqlite_leaks {
        assert!(sqlite(sql, &[t(), t()]).is_some(), "let through (SQLite): {sql}");
    }
    // Vẫn nhận: `OFFSET` / `FETCH` / `FOR UPDATE` thật sau bảng, `DEFAULT VALUES` (không có cột `tenant_id` thì bị chặn
    // ở bước INSERT, không phải ở tên gắn).
    let fine: [&str; 3] = [
        "SELECT id FROM notes_note WHERE tenant_id = $1 OFFSET 2",
        "SELECT id FROM notes_note WHERE tenant_id = $1 FETCH FIRST 1 ROWS ONLY",
        "SELECT id FROM notes_note WHERE tenant_id = $1 FOR UPDATE",
    ];
    for sql in fine {
        assert_eq!(postgres(sql, &[t()]), None, "refused: {sql}");
    }
}
