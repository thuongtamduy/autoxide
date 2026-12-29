//! Feed thay đổi của đồng bộ ngoại tuyến (`SyncLog`): đọc trên database chính, nên thay đổi vừa commit không bị bản
//! sao đọc trễ giấu đi rồi bị con trỏ vượt qua mất — cả SQLite và Postgres.

use autoxide_kernel::access::{OrgTarget, Permission, Principal, ScopedPermission};
use autoxide_kernel::config::{ConfigReader, DatabaseBackend};
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::sync::{ChangesQuery, SyncLog, SyncResource};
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
        vec![autoxide_testkit::migration(
            "m0001_changes",
            |plan| autoxide_kernel::unstable::sync::create_table(plan, "notes"),
            |plan| autoxide_kernel::unstable::sync::drop_table(plan, "notes"),
        )],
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
        let target = OrgTarget::unowned(OrgId::from_uuid(Uuid::from_u128(0xA)));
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

/// Bản ghi đổi nút: người chỉ đọc được ở nút cũ nhận dấu xoá (hợp đồng `SyncChange.deleted`: "không còn được đọc"),
/// người đọc ở nút mới nhận bản ghi. Chỉ một dòng `changed` ở nút mới thì người ở nút cũ không thấy gì — thiết bị
/// giữ bản ghi mãi.
#[tokio::test]
async fn ban_ghi_doi_nut_nguoi_o_nut_cu_nhan_dau_xoa() {
    use autoxide_kernel::access::{Grant, Scope};
    const SCOPED: Permission = ScopedPermission::new("notes.read", "Read notes.").permission();
    const SCOPED_NOTES: SyncResource = SyncResource::new("notes", "", SCOPED, "Notes.");
    TestDatabase::run(async |test| {
        let database = connect(vec![("DATABASE_URL", test.url().to_owned())]).await;
        migrator().up(&database).await.unwrap();
        let tenant = TenantContext::new(
            TenantId::from_uuid(Uuid::from_u128(0xA)),
            "a".to_owned(),
            "Tenant A".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let (old, new) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let reader = |org: OrgId| {
            Principal::with_grants(
                Uuid::now_v7(),
                [(SCOPED.name().to_owned(), Grant::new(org, Scope::Unit))],
            )
        };
        let (at_old, at_new) = (reader(old), reader(new));
        let feed = async |principal: &Principal| {
            SyncLog::standalone("notes")
                .changes(
                    &tenant,
                    principal,
                    &SCOPED_NOTES,
                    &ChangesQuery::default(),
                    async |ids: Vec<Uuid>| {
                        Ok(ids.into_iter().map(|id| (id, Timestamp::now(), ())).collect())
                    },
                )
                .await
                .unwrap()
                .data
                .into_iter()
                .map(|change| (change.id, change.deleted))
                .collect::<Vec<_>>()
        };
        let log = SyncLog::standalone("notes");
        let (plain, moved) = (Uuid::now_v7(), Uuid::now_v7());
        let tx = tenant.db().begin_write().await.unwrap();
        for id in [plain, moved] {
            log.changed(&tx, &tenant, &SCOPED_NOTES, id, OrgTarget::unowned(old)).await.unwrap();
        }
        // `plain` đổi nút bằng `changed` (cách cũ), `moved` bằng `moved`.
        log.changed(&tx, &tenant, &SCOPED_NOTES, plain, OrgTarget::unowned(new)).await.unwrap();
        log.moved(
            &tx,
            &tenant,
            &SCOPED_NOTES,
            moved,
            OrgTarget::unowned(old),
            OrgTarget::unowned(new),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let seen_old = feed(&at_old).await;
        assert!(
            seen_old.contains(&(moved, true)),
            "the old node's reader is told to remove it: {seen_old:?}"
        );
        assert!(
            seen_old.contains(&(plain, false)),
            "a bare `changed` leaves the old copy: {seen_old:?}"
        );
        let seen_new = feed(&at_new).await;
        assert!(
            seen_new.contains(&(moved, false)) && seen_new.contains(&(plain, false)),
            "{seen_new:?}"
        );
    })
    .await
    .unwrap();
}

/// Bản 0.9 vừa đưa dòng của khách khác sang (gộp) hay lấy dòng đi (tách): các dòng đó giữ ID và giờ cũ, nên con trỏ có từ trước phải tải lại từ đầu; thiết bị vừa
/// tải lại thì đọc tiếp được, không bị đòi tải lại nữa.
#[tokio::test]
async fn con_tro_truoc_lan_tach_gop_cua_ban_0_9_phai_tai_lai() {
    TestDatabase::run(async |test| {
        let database = connect(vec![("DATABASE_URL", test.url().to_owned())]).await;
        migrator().up(&database).await.unwrap();
        let tenant = TenantContext::new(
            TenantId::from_uuid(Uuid::from_u128(0xA)),
            "a".to_owned(),
            "Tenant A".to_owned(),
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let principal = Principal::with_all_permissions(Uuid::now_v7());
        let feed = async |tenant: &TenantContext, cursor: Option<String>| {
            let mut query = ChangesQuery::default();
            query.cursor = cursor;
            SyncLog::standalone("notes")
                .changes(tenant, &principal, &NOTES, &query, async |ids: Vec<Uuid>| {
                    Ok(ids.into_iter().map(|id| (id, Timestamp::now(), ())).collect())
                })
                .await
        };
        let before = feed(&tenant, None).await.unwrap().pagination.resume_cursor;
        assert!(feed(&tenant, before.clone()).await.is_ok());

        let shared = tenant.with_data_shared_until(Some(Timestamp::now()));
        assert_eq!(feed(&shared, before).await.err().unwrap().code(), "sync_cursor_expired");
        let after = feed(&shared, None).await.unwrap().pagination.resume_cursor;
        assert!(after.is_some());
        assert!(feed(&shared, after).await.is_ok());
    })
    .await
    .unwrap();
}
