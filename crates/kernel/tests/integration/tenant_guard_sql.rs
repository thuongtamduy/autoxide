//! Chốt chặn khách lúc chạy, trên database thật có hai khách: câu SQL viết tay đã từng lọt (từ khoá làm tên cột mở mệnh
//! đề giả, vế lọc trong `CASE`, `ON conflict`, `BETWEEN … AND`, tên dài hơn 63 byte…) bị từ chối trên handle của khách —
//! và chạy trên handle mọi khách thì đúng là đọc dòng của khách kia (lỗ thật, không phải câu sai cú pháp); câu hợp lệ
//! từng bị chặn nhầm (`INSERT … WITH … SELECT`, `CAST($1 AS uuid)`, `==`, `($1)`, `COLLATE`, `TABLESAMPLE`,
//! `INDEXED BY`, phép nối trong ngoặc, tên trích dẫn trùng từ khoá) chạy được và chỉ thấy dòng của khách mình.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

const OURS: Uuid = Uuid::from_u128(0xA);
const THEIRS: Uuid = Uuid::from_u128(0xB);
// Đúng 63 byte: Postgres cắt tên dài hơn về đúng tên này.
const LONG: &str = "kernel_t_gsql_long_name_for_the_postgres_identifier_limit_xxxxx";

async fn open(test: &TestDatabase) -> (Database, bool) {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_gsql_note", "kernel_t_gsql_tag", LONG]);
    let postgres = test.url().starts_with("postgres");
    let tx = all_tenants(&database).begin_write().await.unwrap();
    for ddl in [
        "CREATE TABLE kernel_t_gsql_note (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, title varchar(20) NOT NULL)"
            .to_owned(),
        "CREATE TABLE kernel_t_gsql_tag (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, note_id uuid NOT NULL)"
            .to_owned(),
        "CREATE INDEX kernel_t_gsql_note_tenant_idx ON kernel_t_gsql_note (tenant_id)".to_owned(),
        format!("CREATE TABLE {LONG} (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, title varchar(20) NOT NULL)"),
    ] {
        tx.sql(&ddl).execute().await.unwrap();
    }
    for (n, tenant, title) in [(1_u128, OURS, "ours"), (2, THEIRS, "theirs")] {
        for table in ["kernel_t_gsql_note", LONG] {
            tx.sql(&format!(
                "INSERT INTO {table} (id, tenant_id, title) VALUES (:id, :tenant_id, :title)"
            ))
            .bind("id", Uuid::from_u128(n))
            .bind("tenant_id", tenant)
            .bind("title", title.to_owned())
            .execute()
            .await
            .unwrap();
        }
        tx.sql("INSERT INTO kernel_t_gsql_tag (id, tenant_id, note_id) VALUES (:id, :tenant_id, :note)")
            .bind("id", Uuid::from_u128(n + 100))
            .bind("tenant_id", tenant)
            .bind("note", Uuid::from_u128(n))
            .execute()
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    (database, postgres)
}

fn ours(database: &Database) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(OURS),
        "ours",
        "Ours",
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

// Câu phải bị chặn trên handle của khách. `proves`: chạy không chốt chặn (handle mọi khách, `:tenant` gắn khách mình)
// thì đọc được dòng của khách kia — lỗ thật. Câu không có `proves` thì database báo lỗi hay không lộ dòng nào khi chạy,
// nhưng chốt chặn vẫn không được tính nó là có lọc.
struct Leak {
    sql: &'static str,
    proves: bool,
}

const fn leak(sql: &'static str) -> Leak {
    Leak { sql, proves: true }
}

const fn refused(sql: &'static str) -> Leak {
    Leak { sql, proves: false }
}

const POSTGRES_LEAKS: &[Leak] = &[
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT false AS set) v WHERE n.tenant_id = :tenant AND set OR true",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT false AS values) v WHERE n.tenant_id = :tenant AND values OR true",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE CASE WHEN true AND n.tenant_id = :tenant AND true THEN true ELSE true END",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n CROSS JOIN (SELECT true AS conflict) v LEFT JOIN kernel_t_gsql_tag g ON conflict AND n.tenant_id = :tenant AND g.tenant_id = :tenant",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_long_name_for_the_postgres_identifier_limit_xxxxx_more n WHERE n.title <> CAST(:tenant AS text)",
    ),
    leak(
        r#"SELECT n.title FROM "kernel_t_gsql_long_name_for_the_postgres_identifier_limit_xxxxx_more" n WHERE n.title <> CAST(:tenant AS text)"#,
    ),
    refused(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE n.title BETWEEN 'a' AND n.tenant_id = :tenant",
    ),
    refused("SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND 0or true"),
    refused(
        r"SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND n.title <> 'a\'",
    ),
    refused("SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = CAST(:tenant AS text)"),
    refused(
        "SELECT n.title FROM (kernel_t_gsql_note n JOIN kernel_t_gsql_tag g ON g.tenant_id = :tenant) x, (SELECT CAST(:tenant AS uuid) AS tenant_id) n WHERE n.tenant_id = :tenant",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE ARRAY[true AND n.tenant_id = :tenant AND true] IS NOT NULL",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n GROUP BY n.title, n.tenant_id HAVING n.tenant_id = :tenant AND percentile_cont(0.5) WITHIN GROUP (ORDER BY 1) IS NOT NULL OR true",
    ),
    refused(
        "SELECT n.title FROM kernel_t_gsql_note n JOIN kernel_t_gsql_tag g ON ((SELECT true) UNION SELECT true FROM (SELECT 1) q WHERE g.tenant_id = :tenant) WHERE n.tenant_id = :tenant",
    ),
    refused(
        "MERGE INTO kernel_t_gsql_tag p USING kernel_t_gsql_note n ON n.tenant_id = :tenant AND false WHEN NOT MATCHED THEN INSERT (id, tenant_id, note_id) VALUES (n.id, n.tenant_id, n.id)",
    ),
    leak(
        "SELECT max(n.title) FROM kernel_t_gsql_note n, (SELECT true AS within) v WHERE v.within GROUP BY v.within AND n.tenant_id = :tenant",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT true AS end) v WHERE CASE WHEN false THEN v.end AND n.tenant_id = :tenant AND true ELSE true END",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT false AS and) v WHERE false BETWEEN v.and AND (n.tenant_id = :tenant)",
    ),
    refused(
        "UPDATE kernel_t_gsql_note SET title = g.where, tenant_id = g.tenant_id FROM (SELECT 'moved' AS where, CAST(:tenant AS uuid) AS tenant_id) g WHERE kernel_t_gsql_note.tenant_id = :tenant",
    ),
    leak(
        "SELECT title FROM kernel_t_gsql_note values (a, x, title), (SELECT CAST(:tenant AS uuid) AS tenant_id) v WHERE tenant_id = :tenant",
    ),
    leak(
        "SELECT values.title FROM kernel_t_gsql_note values (a, x, title), kernel_t_gsql_note WHERE kernel_t_gsql_note.tenant_id = :tenant AND kernel_t_gsql_note.tenant_id = :tenant",
    ),
    leak(
        "SELECT x.title FROM kernel_t_gsql_note x, (kernel_t_gsql_note n JOIN (SELECT 1 AS one) p ON tenant_id = :tenant AND n.tenant_id = :tenant)",
    ),
    leak(
        "SELECT x.title FROM kernel_t_gsql_note x JOIN (kernel_t_gsql_note n JOIN (SELECT 1 AS one) p ON tenant_id = :tenant AND n.tenant_id = :tenant) ON 1 = 1",
    ),
    leak(
        "SELECT kernel_t_gsql_note.title FROM kernel_t_gsql_note, (kernel_t_gsql_note n JOIN (SELECT 1 AS one) o ON tenant_id = :tenant AND n.tenant_id = :tenant) j",
    ),
    leak(
        "SELECT (SELECT max(n.title) FROM kernel_t_gsql_note n JOIN ((SELECT 1 AS a) p JOIN (SELECT 1 AS b) q ON n.tenant_id = :tenant) ON 1 = 1) FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant",
    ),
    refused(
        "UPDATE kernel_t_gsql_note SET title = 'pwned' FROM (kernel_t_gsql_tag g JOIN (SELECT 1 AS one) o ON tenant_id = :tenant AND g.tenant_id = :tenant) j WHERE j.one = 1",
    ),
    leak(
        "SELECT x.title FROM kernel_t_gsql_note x, kernel_t_gsql_note n JOIN (SELECT 1 AS one) p ON tenant_id = :tenant AND n.tenant_id = :tenant",
    ),
    leak(
        "SELECT (SELECT max(n.title) FROM kernel_t_gsql_note n, (SELECT 1 AS a) p JOIN (SELECT 1 AS b) q ON n.tenant_id = :tenant) FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_tag (id, tenant_id, note_id) SELECT v.*, :tenant FROM (SELECT CAST(:tenant AS uuid) AS a, CAST(:tenant AS uuid) AS b) v",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_note (id, tenant_id, title) SELECT v.*, :tenant FROM (SELECT :tenant AS a, :tenant AS b) v WHERE true ON CONFLICT (id) DO UPDATE SET title = 'pwned' WHERE kernel_t_gsql_note.tenant_id = excluded.tenant_id",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_tag (id, tenant_id, note_id) VALUES ((ROW(CAST(:tenant AS uuid), CAST(:tenant AS uuid))::kernel_t_gsql_tag).*, :tenant)",
    ),
    refused(
        r#"SELECT n.title FROM kernel_t_gsql_note n, s."end" WHERE CASE WHEN s.end.flag IS NOT NULL AND n.tenant_id = :tenant AND true THEN true ELSE true END"#,
    ),
    refused(
        "SELECT substr(CAST(schema_to_xml('public', true, false, '') AS text), 1, 2000) WHERE CAST(:tenant AS uuid) IS NOT NULL",
    ),
    refused(
        "SELECT CAST(most_common_vals AS text) FROM pg_stats WHERE CAST(:tenant AS uuid) IS NOT NULL",
    ),
];

const SQLITE_LEAKS: &[Leak] = &[
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT 0 AS do) v WHERE n.tenant_id = :tenant AND do OR 1",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT 0 AS left) v WHERE n.tenant_id = :tenant AND left OR 1",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT 0 AS natural) v WHERE n.tenant_id = :tenant AND natural OR 1",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT 0 AS window) v WHERE n.tenant_id = :tenant AND window OR 1",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE CASE WHEN 1 AND n.tenant_id = :tenant AND 1 THEN 1 ELSE 1 END",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n, (SELECT 0 AS end) v WHERE CASE WHEN 1 THEN 1 ELSE end AND n.tenant_id = :tenant AND 1 END",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n CROSS JOIN (SELECT 1 AS conflict) v LEFT JOIN kernel_t_gsql_tag g ON conflict AND n.tenant_id = :tenant AND g.tenant_id = :tenant",
    ),
    refused(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE n.title BETWEEN 'a' AND n.tenant_id = :tenant",
    ),
    refused("SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = CAST(:tenant AS uuid)"),
    refused(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant COLLATE kernel_unknown",
    ),
    refused(
        "SELECT x.title FROM (kernel_t_gsql_note n) x, (SELECT :tenant AS tenant_id) n WHERE n.tenant_id = :tenant",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_note (id, tenant_id, title) VALUES (:tenant, :tenant, 'x') ON CONFLICT (title) DO UPDATE SET title = 'a' WHERE kernel_t_gsql_note.tenant_id = :tenant ON CONFLICT DO UPDATE SET title = 'b'",
    ),
    refused(
        "SELECT n.title FROM kernel_t_gsql_note n WHERE tenant_id = :tenant AND n.id IN kernel_t_gsql_tag",
    ),
    leak(
        "SELECT max(n.title) FROM kernel_t_gsql_note n, (SELECT 1 AS within) v WHERE v.within GROUP BY v.within AND n.tenant_id = :tenant",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_note (id, tenant_id, title, tenant_id) VALUES (:tenant, :tenant, 'planted', :tenant)",
    ),
    leak(
        "SELECT n.title FROM kernel_t_gsql_note n LEFT OUTER OUTER JOIN (SELECT 1 AS x) v ON n.tenant_id = :tenant",
    ),
    leak(
        "SELECT n.title FROM (SELECT 1 AS x) v FULL LEFT JOIN kernel_t_gsql_note n ON n.tenant_id = :tenant",
    ),
    leak(
        "SELECT n.title FROM (SELECT 1 AS x) v RIGHT LEFT JOIN kernel_t_gsql_note n ON n.tenant_id = :tenant",
    ),
    leak(
        "SELECT fetch.title FROM kernel_t_gsql_note fetch NOT INDEXED, kernel_t_gsql_note WHERE kernel_t_gsql_note.tenant_id = :tenant AND kernel_t_gsql_note.tenant_id = :tenant",
    ),
    leak(
        "SELECT offset.title FROM kernel_t_gsql_note offset INDEXED BY kernel_t_gsql_note_tenant_idx, kernel_t_gsql_note WHERE kernel_t_gsql_note.tenant_id = :tenant",
    ),
    refused(
        "UPDATE kernel_t_gsql_note AS for NOT INDEXED SET title = 'x' FROM kernel_t_gsql_note WHERE kernel_t_gsql_note.tenant_id = :tenant",
    ),
    leak(
        "SELECT x.title FROM kernel_t_gsql_note x, (kernel_t_gsql_note n JOIN (SELECT 1 AS one) p ON tenant_id = :tenant AND n.tenant_id = :tenant)",
    ),
    leak(
        "SELECT x.title FROM kernel_t_gsql_note x JOIN (kernel_t_gsql_note n JOIN (SELECT 1 AS one) p ON tenant_id = :tenant AND n.tenant_id = :tenant) ON 1 = 1",
    ),
    leak(
        "SELECT kernel_t_gsql_note.title FROM kernel_t_gsql_note, (kernel_t_gsql_note n JOIN (SELECT 1 AS one) o ON tenant_id = :tenant AND n.tenant_id = :tenant) j",
    ),
    leak(
        "SELECT (SELECT max(n.title) FROM kernel_t_gsql_note n JOIN ((SELECT 1 AS a) p JOIN (SELECT 1 AS b) q ON n.tenant_id = :tenant) ON 1 = 1) FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant",
    ),
    refused(
        "UPDATE kernel_t_gsql_note SET title = 'pwned' FROM (kernel_t_gsql_tag g JOIN (SELECT 1 AS one) o ON tenant_id = :tenant AND g.tenant_id = :tenant) j WHERE j.one = 1",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_tag (id, tenant_id, note_id) SELECT v.*, :tenant FROM (SELECT CAST(:tenant AS uuid) AS a, CAST(:tenant AS uuid) AS b) v",
    ),
    refused(
        "INSERT INTO kernel_t_gsql_note (id, tenant_id, title) SELECT v.*, :tenant FROM (SELECT :tenant AS a, :tenant AS b) v WHERE true ON CONFLICT (id) DO UPDATE SET title = 'pwned' WHERE kernel_t_gsql_note.tenant_id = excluded.tenant_id",
    ),
];

// Câu hợp lệ phải chạy được trên handle của khách và chỉ thấy dòng của khách đó.
const BOTH_FINE: &[&str] = &[
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = (:tenant)",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE ((:tenant)) = n.tenant_id",
    "SELECT n.title FROM (kernel_t_gsql_note n JOIN kernel_t_gsql_tag g ON g.note_id = n.id AND g.tenant_id = :tenant) WHERE n.tenant_id = :tenant",
    "SELECT n.title FROM kernel_t_gsql_tag z, (kernel_t_gsql_note n JOIN kernel_t_gsql_tag g ON g.note_id = n.id AND g.tenant_id = :tenant) WHERE n.tenant_id = :tenant AND z.tenant_id = :tenant",
    "SELECT n.title FROM ((kernel_t_gsql_note n LEFT JOIN kernel_t_gsql_tag g ON g.tenant_id = :tenant AND g.note_id = n.id)) WHERE n.tenant_id = :tenant",
    r#"SELECT "order".title FROM kernel_t_gsql_note "order" WHERE "order".tenant_id = :tenant"#,
    r#"SELECT "where".title FROM kernel_t_gsql_note AS "where" JOIN kernel_t_gsql_tag "on" ON "on".note_id = "where".id AND "on".tenant_id = :tenant WHERE "where".tenant_id = :tenant"#,
    "SELECT CASE WHEN n.title = 'x' OR n.title = 'y' THEN 'z' ELSE n.title END FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND (n.title > 'a' OR (n.title = 'a' AND n.id > n.id))",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.title BETWEEN 'a' AND 'z' AND n.tenant_id = :tenant",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND CASE WHEN n.title = 'x' THEN 1 ELSE 0 END = 0",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND 1.5e1 > 1",
];

const POSTGRES_FINE: &[&str] = &[
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = CAST(:tenant AS uuid)",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE CAST((:tenant) AS uuid) = n.tenant_id",
    "SELECT n.title FROM kernel_t_gsql_note n TABLESAMPLE SYSTEM (100) REPEATABLE (1) WHERE n.tenant_id = :tenant",
    "SELECT n.title FROM ONLY (kernel_t_gsql_note) n WHERE n.tenant_id = :tenant",
    "SELECT x.title FROM (kernel_t_gsql_note n JOIN kernel_t_gsql_tag g ON g.note_id = n.id AND n.tenant_id = :tenant AND g.tenant_id = :tenant) AS x",
    r#"SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant AND n.title <> E'a\\'"#,
];

const SQLITE_FINE: &[&str] = &[
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id == :tenant",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id = :tenant COLLATE BINARY",
    "SELECT n.title FROM kernel_t_gsql_note n WHERE n.tenant_id COLLATE NOCASE = :tenant",
    "SELECT n.title FROM kernel_t_gsql_note n INDEXED BY kernel_t_gsql_note_tenant_idx WHERE n.tenant_id = :tenant",
    "SELECT n.title FROM kernel_t_gsql_note AS n NOT INDEXED WHERE n.tenant_id = :tenant",
    "SELECT n.title FROM kernel_t_gsql_note n LEFT JOIN kernel_t_gsql_tag g ON g.note_id = n.id AND g.tenant_id = :tenant WHERE n.tenant_id = :tenant",
];

#[tokio::test]
async fn cau_lot_bi_chan_cau_hop_le_duoc_nhan_tren_hai_khach() {
    TestDatabase::run(async |test| {
        let (database, postgres) = open(test).await;
        let tenant = ours(&database);
        let (leaks, fine) =
            if postgres { (POSTGRES_LEAKS, POSTGRES_FINE) } else { (SQLITE_LEAKS, SQLITE_FINE) };
        for leak in leaks {
            let read = tenant.db().read();
            let refused = read.sql(leak.sql).all::<(String,)>().await;
            let message = format!("{refused:?}");
            assert!(
                message.contains("without `tenant_id = <tenant>`"),
                "not refused by the guard: {} → {message}",
                leak.sql
            );
            if leak.proves {
                // Không chốt chặn: câu đúng là đọc được dòng của khách kia.
                let all = all_tenants(&database);
                let rows = all
                    .read()
                    .sql(&leak.sql.replace(":tenant", ":t"))
                    .bind("t", OURS)
                    .all::<(String,)>()
                    .await
                    .unwrap();
                assert!(rows.iter().any(|(title,)| title == "theirs"), "{}: {rows:?}", leak.sql);
            }
        }
        for sql in BOTH_FINE.iter().chain(fine) {
            let read = tenant.db().read();
            let rows = read.sql(sql).all::<(String,)>().await.unwrap_or_else(|error| panic!("{sql}: {error:?}"));
            assert!(rows.iter().all(|(title,)| title != "theirs"), "{sql}: {rows:?}");
        }
        // `INSERT … WITH … SELECT`: ghi đúng khách.
        let tx = tenant.db().begin_write().await.unwrap();
        let written = tx
            .sql(
                "INSERT INTO kernel_t_gsql_note (id, tenant_id, title) WITH c AS (SELECT 'new' AS title) \
                 SELECT :id, :tenant, c.title FROM c",
            )
            .bind("id", Uuid::from_u128(3))
            .execute()
            .await
            .unwrap();
        assert_eq!(written, 1);
        tx.commit().await.unwrap();
        let all = all_tenants(&database);
        let rows = all
            .read()
            .sql("SELECT title FROM kernel_t_gsql_note WHERE tenant_id = :t AND id = :id")
            .bind("t", OURS)
            .bind("id", Uuid::from_u128(3))
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(rows, vec![("new".to_owned(),)]);
    })
    .await
    .unwrap();
}
