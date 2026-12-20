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

        // Người gọi giữ hai role; và người có 101 nút (hơn 200 nhánh: lồng thêm một tầng `UNION ALL`). Mỗi người nhận
        // (người, từng role, nút) hai nhánh của một câu, mỗi nhánh đi đúng index.
        let few = Principal::new(me, [READ.name().to_owned()])
            .with_roles([Uuid::now_v7(), Uuid::now_v7()]);
        let units: Vec<(String, crate::access::Grant)> = (0..101)
            .map(|_| {
                let unit = crate::tenancy::OrgId::from_uuid(Uuid::now_v7());
                (
                    READ.name().to_owned(),
                    crate::access::Grant::new(unit, crate::access::Scope::Unit),
                )
            })
            .collect();
        let many = Principal::with_grants(me, units).in_tenant(tenant.id());
        // Câu lớn nhất một câu chứa (`SUBJECTS_PER_STATEMENT` người nhận: 2 000 nhánh, 10 nhóm lồng).
        let largest: Vec<(String, crate::access::Grant)> = (0..999)
            .map(|_| {
                let unit = crate::tenancy::OrgId::from_uuid(Uuid::now_v7());
                (
                    READ.name().to_owned(),
                    crate::access::Grant::new(unit, crate::access::Scope::Unit),
                )
            })
            .collect();
        let largest = Principal::with_grants(me, largest).in_tenant(tenant.id());
        let after = (now - crate::time::Duration::from_hours(1), Uuid::nil());
        for principal in [few, many, largest] {
            let statements =
                principal.shares_ended_after(tenant.id(), &READ, &NOTES, after, now, 101).unwrap();
            assert!(principal.share_subjects().len() >= 3, "người, hai role / các nút");
            assert_eq!(statements.len(), 1, "mọi người nhận một câu");
            let statement = statements.into_iter().next().unwrap();
            let sql = if database.backend() == DatabaseBackend::Sqlite {
                statement.to_string(SqliteQueryBuilder)
            } else {
                statement.to_string(PostgresQueryBuilder)
            };
            let plan = plan(&database, &sql).await;
            // MỌI nhánh (hai mỗi người nhận) dò index của người nhận theo `subject_id`, không quét cả bảng.
            let branches = 2 * principal.share_subjects().len();
            let ranged = plan
                .iter()
                .filter(|line| {
                    (line.contains("SEARCH kernel_shares USING INDEX kernel_shares_ended_idx")
                        || line
                            .contains("SEARCH kernel_shares USING INDEX kernel_shares_expires_idx"))
                        && line.contains("subject_id=?")
                        || line.contains("Index Scan using kernel_shares_ended_idx")
                        || line.contains("Index Scan using kernel_shares_expires_idx")
                })
                .count();
            assert_eq!(ranged, branches, "{plan:#?}\n{sql}");
            assert!(
                !plan
                    .iter()
                    .any(|line| line.contains("SCAN kernel_shares") && !line.contains("INDEX")
                        || line.contains("Seq Scan")
                        || line.contains("Bitmap Heap Scan")),
                "quét cả bảng: {plan:#?}"
            );
            // Không nhánh nào phải sắp: mỗi nhánh là khoảng index đã đúng thứ tự, dừng sau `limit` dòng. Phần gộp top-k:
            // Postgres `Merge Append` (không bước Sort nào); SQLite sắp phần ra của từng nhánh (tối đa `limit` dòng) để trộn
            // — sau `SCAN b…`, không trong câu con của nhánh.
            if database.backend() == DatabaseBackend::Sqlite {
                let subqueries = plan
                    .iter()
                    .filter(|line| {
                        line.starts_with("CO-ROUTINE b0_") || line.starts_with("MATERIALIZE b0_")
                    })
                    .count();
                assert_eq!(subqueries, branches, "mỗi nhánh một câu con: {plan:#?}");
                let mut inside = false;
                for line in &plan {
                    if line.starts_with("CO-ROUTINE b0_") || line.starts_with("MATERIALIZE b0_") {
                        inside = true;
                    } else if line.starts_with("SCAN b0_") {
                        inside = false;
                    } else if inside {
                        assert!(!line.contains("TEMP B-TREE"), "nhánh phải sắp lại: {plan:#?}");
                    }
                }
            } else {
                let by_subject = plan
                    .iter()
                    .filter(|line| line.contains("Index Cond:") && line.contains("subject_id ="))
                    .count();
                assert_eq!(by_subject, branches, "nhánh dò index theo subject_id: {plan:#?}");
                assert!(
                    !plan.iter().any(|line| line
                        .trim_start()
                        .trim_start_matches("->")
                        .trim_start()
                        .starts_with("Sort  (")),
                    "có bước Sort: {plan:#?}"
                );
            }
        }
    })
    .await
    .unwrap();
}

// Rất nhiều người nhận: 151 (hơn 200 nhánh — lồng thêm một tầng `UNION ALL`, vẫn một câu) và 1 002 (chia hai câu: quá
// 1 000 người nhận một câu; trần bind của một quan hệ cho tới 1 363). Kết quả gộp đúng bằng sắp tham chiếu: đúng các chia sẻ tới người gọi trong khoảng, đúng thứ tự keyset,
// đúng `limit` dòng đầu, không trùng.
#[tokio::test]
async fn rat_nhieu_nguoi_nhan_dung_nhu_sap_tham_chieu() {
    use crate::access::{Grant, Scope};
    use crate::tenancy::OrgId;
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
        let units: Vec<Uuid> = (0..1001).map(|_| Uuid::now_v7()).collect();
        let now = Timestamp::now();
        let after = (now - crate::time::Duration::from_hours(1), Uuid::nil());
        // Chia sẻ tới 150 nút đầu, tới hai nút cuối (chỉ là người nhận khi có 1 001 nút — rơi vào câu thứ hai), tới nút
        // ngoài (không phải người nhận); cả đã kết thúc lẫn hết hạn, nhiều cái trùng lúc kết thúc, vài cái ngoài khoảng.
        let mut rows: Vec<(Timestamp, Uuid, Uuid, bool)> = Vec::new();
        let write = tenant.db().begin_write().await.unwrap();
        for index in 0..400u32 {
            let (subject, late) = match index % 10 {
                9 => (Uuid::now_v7(), false),
                8 => (units[999 + (index as usize / 10) % 2], true),
                _ => (units[(index as usize * 7) % 150], false),
            };
            let outside = index % 13 == 0;
            let end = if outside {
                now - crate::time::Duration::from_hours(3)
            } else {
                now - crate::time::Duration::from_secs(i64::from(index % 37) * 60 + 30)
            };
            let ended = index % 2 == 0;
            let id = Uuid::now_v7();
            let object = Uuid::now_v7();
            write
                .insert(ShareRow {
                    id,
                    tenant_id: TenantKey::new(tenant.id()),
                    object_kind: NOTES.name().to_owned(),
                    object_id: object,
                    subject_kind: "org".to_owned(),
                    subject_id: subject,
                    relation: "viewer".to_owned(),
                    expires_at: (!ended).then_some(end),
                    granted_by: Uuid::now_v7(),
                    created_at: now,
                    temporary_until: None,
                    ended_at: ended.then_some(end),
                })
                .exec()
                .await
                .unwrap();
            if index % 10 != 9 && !outside {
                rows.push((end, id, object, late));
            }
        }
        write.commit().await.unwrap();
        rows.sort_by_key(|(end, id, _, _)| (*end, *id));
        let limit = 101u64;
        let connection = database.fresh_connection();
        for (count, statements_wanted) in [(150usize, 1usize), (1001, 2)] {
            let expected: Vec<(Uuid, Uuid)> = rows
                .iter()
                .filter(|(_, _, _, late)| count > 999 || !late)
                .take(101)
                .map(|(_, id, object, _)| (*object, *id))
                .collect();
            if count > 999 {
                assert!(
                    rows.iter().take(101).any(|(_, _, _, late)| *late),
                    "câu thứ hai phải góp dòng vào top {limit}"
                );
            }
            let grants: Vec<(String, Grant)> = units[..count]
                .iter()
                .map(|unit| {
                    (READ.name().to_owned(), Grant::new(OrgId::from_uuid(*unit), Scope::Unit))
                })
                .collect();
            let principal = Principal::with_grants(Uuid::now_v7(), grants).in_tenant(tenant.id());
            let statements = principal
                .shares_ended_after(tenant.id(), &READ, &NOTES, after, now, limit)
                .unwrap();
            assert_eq!(statements.len(), statements_wanted, "{count} nút");
            if count > 999 {
                // Câu thứ hai (các nút cuối) tự nó trả dòng — gộp qua hai câu thật sự được dùng.
                let second = connection.query_all(&statements[1]).await.unwrap();
                assert!(!second.is_empty(), "câu thứ hai không ra dòng nào");
            }
            // Đúng đường của luồng đồng bộ: chạy mọi câu rồi gộp.
            let got = principal
                .shares_ended(connection, (tenant.id(), &READ, &NOTES), (after, now), limit)
                .await
                .unwrap();
            let got: Vec<(Uuid, Uuid)> =
                got.iter().map(|(object, (_, id))| (*object, *id)).collect();
            assert_eq!(got, expected, "{count} nút");
        }
    })
    .await
    .unwrap();
}

// Role trùng trong `with_roles` không thành người nhận trùng (nhánh trùng thì cùng chia sẻ trả hai lần).
#[test]
fn role_trung_khong_thanh_nguoi_nhan_trung() {
    let role = Uuid::now_v7();
    let principal = Principal::new(Uuid::now_v7(), [READ.name().to_owned()]).with_roles([
        role,
        role,
        Uuid::now_v7(),
        role,
    ]);
    let subjects = principal.share_subjects();
    let mut unique = subjects.clone();
    unique.sort_by_key(|subject| (subject.kind(), subject.id()));
    unique.dedup();
    assert_eq!(unique.len(), subjects.len(), "{subjects:?}");
    assert_eq!(subjects.iter().filter(|subject| subject.kind() == "role").count(), 2);
}
