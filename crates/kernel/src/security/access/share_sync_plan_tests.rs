// Câu đọc chia sẻ đã kết thúc / hết hạn của luồng đồng bộ đi theo index của NGƯỜI NHẬN (`kernel_shares_ended_idx`,
// `kernel_shares_expires_idx`): kế hoạch truy vấn (`EXPLAIN`) của cả SQLite và Postgres dò khoảng index của người gọi,
// không quét chia sẻ của cả khách. Dữ liệu: nhiều người nhận khác cùng khách, vài chia sẻ tới người gọi.

use sea_orm::sea_query::{PostgresQueryBuilder, SqliteQueryBuilder};
use sea_orm::{ConnectionTrait as _, Statement, TransactionTrait as _};
use uuid::Uuid;

use super::super::share::ShareRow;
use super::*;
use crate::config::{Config, ConfigReader, ConfigSource, DatabaseBackend};
use crate::database::Database;
use crate::db::TenantKey;
use crate::migration::{Migrator, ModuleMigrations};
use crate::tenancy::TenantContext;
use autoxide_testkit::TestDatabase;

const READ: Permission = Permission::new("notes.read", "Read notes.");
const WRITE: Permission = Permission::new("notes.write", "Write notes.");
const NOTES: ShareKind =
    ShareKind::new("notes.note", WRITE, &[super::super::ShareRelation::new("viewer", &[READ])]);

async fn plan(database: &Database, sql: &str) -> Vec<String> {
    let connection = database.fresh_connection();
    let backend = connection.get_database_backend();
    if database.backend() == DatabaseBackend::Sqlite {
        let explain = Statement::from_string(backend, format!("EXPLAIN QUERY PLAN {sql}"));
        let rows = connection.query_all_raw(explain).await.unwrap();
        return rows.iter().map(|row| row.try_get::<String>("", "detail").unwrap()).collect();
    }
    // Ít dòng thì Postgres chọn quét tuần tự / bitmap rồi sắp dù có index: tắt chúng (và bước sắp) trong transaction này
    // để thấy index nào dùng được cho câu và nó có cho sẵn thứ tự không — còn `Sort` nghĩa là index không cho thứ tự
    // (khẳng định index khớp câu, không khẳng định chi phí).
    let transaction = connection.begin().await.unwrap();
    for setting in ["enable_seqscan", "enable_bitmapscan", "enable_sort"] {
        transaction
            .execute_raw(Statement::from_string(backend, format!("SET LOCAL {setting} = off")))
            .await
            .unwrap();
    }
    let explain = Statement::from_string(backend, format!("EXPLAIN {sql}"));
    let rows = transaction.query_all_raw(explain).await.unwrap();
    transaction.rollback().await.unwrap();
    rows.iter().map(|row| row.try_get_by_index::<String>(0).unwrap()).collect()
}

#[tokio::test]
async fn chia_se_ket_thuc_doc_theo_index_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let tenant = TenantContext::default_on(database.clone());
        let me = Uuid::now_v7();
        let now = Timestamp::now();
        let write = tenant.db().begin_write().await.unwrap();
        for index in 0..400u32 {
            let subject = if index % 50 == 0 { me } else { Uuid::now_v7() };
            let ended = index % 2 == 0;
            write
                .insert(ShareRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    object_kind: NOTES.name().to_owned(),
                    object_id: Uuid::now_v7(),
                    subject_kind: "user".to_owned(),
                    subject_id: subject,
                    relation: "viewer".to_owned(),
                    expires_at: (!ended).then(|| now - crate::time::Duration::from_mins(5)),
                    granted_by: Uuid::now_v7(),
                    created_at: now,
                    temporary_until: None,
                    ended_at: ended.then(|| now - crate::time::Duration::from_mins(5)),
                })
                .exec()
                .await
                .unwrap();
        }
        write.commit().await.unwrap();
        if database.backend() == DatabaseBackend::Postgres {
            let connection = database.fresh_connection();
            let analyze =
                Statement::from_string(connection.get_database_backend(), "ANALYZE kernel_shares");
            connection.execute_raw(analyze).await.unwrap();
        }

        // Người gọi giữ hai role: mỗi người nhận (người, từng role) một câu đi đúng index.
        let principal = Principal::new(me, [READ.name().to_owned()])
            .with_roles([Uuid::now_v7(), Uuid::now_v7()]);
        let after = (now - crate::time::Duration::from_hours(1), Uuid::nil());
        let statements =
            principal.shares_ended_after(tenant.id(), &READ, &NOTES, after, now, 101).unwrap();
        assert!(principal.share_subjects().len() >= 3, "người, hai role");
        assert_eq!(statements.len(), 1, "mọi người nhận một câu");
        let statement = statements.into_iter().next().unwrap();
        let sql = if database.backend() == DatabaseBackend::Sqlite {
            statement.to_string(SqliteQueryBuilder)
        } else {
            statement.to_string(PostgresQueryBuilder)
        };
        let plan = plan(&database, &sql).await;
        // Mỗi nhánh đi index của người nhận (cả hai index đều có mặt), không quét cả bảng.
        let on_table: Vec<&String> =
            plan.iter().filter(|line| line.contains("kernel_shares")).collect();
        for index in ["kernel_shares_ended_idx", "kernel_shares_expires_idx"] {
            assert!(on_table.iter().any(|line| line.contains(index)), "{index}: {plan:#?}\n{sql}");
        }
        assert!(
            !plan.iter().any(|line| line.contains("SCAN kernel_shares") && !line.contains("INDEX")
                || line.contains("Seq Scan")
                || line.contains("Bitmap Heap Scan")),
            "quét cả bảng: {plan:#?}"
        );
        // Không nhánh nào phải sắp: mỗi nhánh là khoảng index đã đúng thứ tự, dừng sau `limit` dòng. Phần gộp top-k:
        // Postgres `Merge Append` (không bước Sort nào); SQLite sắp phần ra của từng nhánh (tối đa `limit` dòng) để trộn
        // — sau `SCAN b…`, không trong câu con của nhánh.
        if database.backend() == DatabaseBackend::Sqlite {
            let mut inside = false;
            for line in &plan {
                if line.starts_with("CO-ROUTINE") {
                    inside = true;
                } else if line.starts_with("SCAN b") {
                    inside = false;
                } else if inside {
                    assert!(!line.contains("TEMP B-TREE"), "nhánh phải sắp lại: {plan:#?}");
                }
            }
        } else {
            assert!(
                !plan.iter().any(|line| line
                    .trim_start()
                    .trim_start_matches("->")
                    .trim_start()
                    .starts_with("Sort  (")),
                "có bước Sort: {plan:#?}"
            );
        }
    })
    .await
    .unwrap();
}
