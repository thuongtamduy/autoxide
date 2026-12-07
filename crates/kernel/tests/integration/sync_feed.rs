//! Feed thay đổi của đồng bộ ngoại tuyến (`SyncLog`): đọc trên database chính, nên thay đổi vừa commit không bị bản
//! sao đọc trễ giấu đi rồi bị con trỏ vượt qua mất — cả SQLite và Postgres.

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::sync::{ChangesQuery, SyncLog, SyncResource, changes_migration};
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

const READ: Permission = Permission::new("notes.read", "Read notes.");
const NOTES: SyncResource = SyncResource::new("notes", "", READ, "Notes.");

async fn connect(pairs: Vec<(&str, String)>) -> Database {
    let source =
        ConfigSource::from_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())));
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

fn migrator() -> Migrator {
    Migrator::new(vec![ModuleMigrations::new(
        "notes",
        vec![changes_migration("m0001_changes", "notes")],
    )])
    .unwrap()
}

#[tokio::test]
async fn feed_doc_tren_database_chinh_khi_co_ban_sao_doc() {
    TestDatabase::run(async |test| {
        let mut pairs = vec![("DATABASE_URL", test.url().to_owned())];
        if test.backend() == DatabaseBackend::Postgres {
            // Bản sao đọc "trễ mãi": có bảng nhưng chưa nhận dòng thay đổi nào.
            let replica = test.extra_database().await.unwrap();
            migrator().up(&connect(vec![("DATABASE_URL", replica.clone())]).await).await.unwrap();
            pairs.push(("DATABASE_READ_URL", replica));
        }
        let database = connect(pairs).await;
        migrator().up(&database).await.unwrap();
        let tenant = TenantContext::new(
            TenantId::from_uuid(Uuid::from_u128(0xA)),
            "a".to_owned(),
            "Tenant A".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let log = SyncLog::standalone("notes");
        let record = Uuid::now_v7();
        let target = OrgTarget::new(OrgId::from_uuid(Uuid::from_u128(0xA)), None);
        let tx = tenant.db().begin_write().await.unwrap();
        log.changed(&tx, &tenant, &NOTES, record, target).await.unwrap();
        tx.commit().await.unwrap();

        let principal = Principal::with_all_permissions(Uuid::now_v7());
        let page = log
            .changes(
                &tenant,
                &principal,
                &NOTES,
                &ChangesQuery::default(),
                async |ids: Vec<Uuid>| {
                    Ok(ids.into_iter().map(|id| (id, Timestamp::now(), ())).collect())
                },
            )
            .await
            .unwrap();

        assert_eq!(page.data.len(), 1, "the change just committed is in the feed");
        assert_eq!((page.data[0].id, page.data[0].deleted), (record, false));
    })
    .await
    .unwrap();
}
