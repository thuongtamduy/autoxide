// Test của phần ghi và dọn nhật ký request.

use super::*;
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::db::Queries as _;
use crate::migration::{Migrator, ModuleMigrations};
use autoxide_testkit::TestDatabase;
use std::time::Instant;

fn entry(tenant: &TenantContext) -> Entry {
    Entry {
        tenant: Some(tenant.clone()),
        tenant_id: tenant.id(),
        at: Timestamp::now(),
        actor_kind: ActorKind::Agent,
        user_id: Uuid::now_v7(),
        api_key_id: None,
        method: "GET".to_owned(),
        path: "/api/v1/me/flags".to_owned(),
        status: 200,
        code: None,
        duration: StdDuration::from_millis(3),
        idempotency_key: None,
        approval_id: None,
        request_id: None,
        trace_id: None,
        access: AccessPath::Direct,
        view_session: None,
    }
}

#[tokio::test]
async fn request_log_het_han_bi_xoa() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        let migrations = crate::ops::builtin::migrations();
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let tenant = TenantContext::default_on(database);
        // Một dòng đã quá hạn (hạn lưu âm), một dòng còn hạn.
        write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(-24)).await.unwrap();
        write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(24 * 14)).await.unwrap();
        assert_eq!(prune(tenant.database(), Some(Timestamp::now())).await.unwrap(), 1);
        let left = tenant.db().read().find::<LogRow>().count().await.unwrap();
        assert_eq!(left, 1);
    })
    .await
    .unwrap();
}

// Database có bảng nhật ký request.
async fn log_database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    let migrations = crate::ops::builtin::migrations();
    Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    database
}

async fn rows(tenant: &TenantContext) -> i64 {
    tenant.db().read_latest().find::<LogRow>().count().await.unwrap()
}

// Nhật ký ghi ở nền bằng khách của chính request (tool MCP): không phải là thứ lệnh đã ghi, không thì tool hỏng trước khi ghi gì
// lại không gửi lại được với cùng key.
#[tokio::test]
async fn ghi_nhat_ky_khong_tinh_la_lenh_da_ghi() {
    TestDatabase::run(async |test| {
        let tenant = TenantContext::default_on(log_database(test).await);
        let command = crate::database::Commits::default();
        let tenant = command.watch(async { tenant.counting() }).await;
        write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(24)).await.unwrap();
        assert_eq!(rows(&tenant).await, 1);
        assert!(!command.any());
        // Cùng khách đó, một lần ghi thường thì tính, dù ngoài phạm vi của lệnh.
        tenant.db().begin_write().await.unwrap().commit().await.unwrap();
        assert!(command.any());
    })
    .await
    .unwrap();
}

// Database không nhận dòng mới vẫn được dọn: lượt dọn chạy lúc khởi động (rồi mỗi giờ), không chờ lần ghi kế.
#[tokio::test]
async fn don_luc_khoi_dong_ca_database_khong_ghi_them() {
    TestDatabase::run(async |test| {
        let database = log_database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(-24)).await.unwrap();
        write(&tenant, vec![entry(&tenant)], SignedDuration::from_hours(24)).await.unwrap();
        let (sender, receiver) = mpsc::channel(10);
        let writer = tokio::spawn(write_loop(
            DatabaseRegistry::single(database),
            receiver,
            SignedDuration::from_hours(24),
        ));
        let deadline = Instant::now() + StdDuration::from_secs(10);
        while rows(&tenant).await != 1 {
            assert!(Instant::now() < deadline, "the expired row was not deleted");
            tokio::time::sleep(StdDuration::from_millis(20)).await;
        }
        drop(sender);
        writer.await.unwrap();
        assert_eq!(rows(&tenant).await, 1, "the row still in its retention is kept");
    })
    .await
    .unwrap();
}

// `AUTOXIDE_REQUEST_LOG_DAYS=0` (tài liệu: tắt nhật ký): không ghi gì, và dòng đã ghi trước đó — kể cả còn hạn —
// bị xoá một lần lúc khởi động.
#[tokio::test]
async fn tat_nhat_ky_thi_xoa_het_luc_khoi_dong() {
    TestDatabase::run(async |test| {
        let database = log_database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        write(&tenant, vec![entry(&tenant), entry(&tenant)], SignedDuration::from_hours(24 * 14))
            .await
            .unwrap();
        let log = RequestLog::start(DatabaseRegistry::single(database), 0, RequestLogReads::All);
        assert!(log.is_none(), "nothing is logged");
        let deadline = Instant::now() + StdDuration::from_secs(10);
        while rows(&tenant).await != 0 {
            assert!(Instant::now() < deadline, "the rows logged before were not deleted");
            tokio::time::sleep(StdDuration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

// Ba khách trên cùng một database: một lần dọn là một câu xoá (trước đây mỗi khách một câu quét mọi khách).
#[tokio::test]
async fn don_mot_cau_moi_database_khong_theo_tung_khach() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let mut database = Database::connect(&config.database).await.unwrap();
        let migrations = crate::ops::builtin::migrations();
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let deletes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = deletes.clone();
        database.observe_statements(Arc::new(move |sql: &str| {
            if sql.contains("DELETE") && sql.contains("kernel_request_log") {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }));
        let (sender, receiver) = mpsc::channel(10);
        for slug in ["a", "b", "c"] {
            let tenant = TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                slug,
                slug,
                crate::tenancy::TenantStatus::Active,
                database.clone(),
            );
            sender.send(entry(&tenant)).await.unwrap();
        }
        drop(sender);
        write_loop(
            DatabaseRegistry::single(database.clone()),
            receiver,
            SignedDuration::from_hours(24),
        )
        .await;
        assert_eq!(deletes.load(std::sync::atomic::Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

// Hàng đầy: dòng thường bị bỏ ngay (request không chờ); dòng có dấu vết (hỗ trợ, "xem như") chờ chỗ trống ở
// nền — có chỗ trong hạn thì vào hàng, hàng đầy suốt hạn thì mới bỏ (không treo mãi).
#[tokio::test]
async fn hang_day_dong_co_dau_vet_cho_co_han() {
    let tenant = TenantContext::default_on(Database::detached());
    let call = |log: &RequestLog, principal: Principal| {
        let slot = CallerSlot::default();
        slot.note_principal(&principal);
        slot.note_tenant(&tenant);
        let finished = Finished {
            method: "POST".to_owned(),
            path: "/api/v1/notes".to_owned(),
            status: 201,
            code: None,
            duration: StdDuration::from_millis(1),
            idempotency_key: None,
            approval_id: None,
            request_id: None,
            trace_id: None,
        };
        log.record(&slot, finished);
    };
    let log_with = |wait: StdDuration| {
        let (sender, receiver) = mpsc::channel(1);
        let log = RequestLog {
            sender,
            reads: RequestLogReads::All,
            main_backend: crate::config::DatabaseBackend::Sqlite,
            traced_wait: wait,
            waiters: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        };
        (log, receiver)
    };
    let direct = || Principal::new(Uuid::now_v7(), Vec::<String>::new());
    let support = || direct().with_access(AccessPath::Support(Uuid::from_u128(7)));

    // Hạn chờ dài: người ghi lấy một dòng thì dòng có dấu vết vào chỗ trống; dòng thường thứ hai đã mất.
    let (log, mut receiver) = log_with(StdDuration::from_secs(60));
    call(&log, direct()); // lấp hàng (sức chứa 1)
    call(&log, direct()); // hàng đầy: bỏ ngay
    call(&log, support()); // hàng đầy: chờ ở nền
    call(&log, support()); // hết chỗ chờ (trần 1): bỏ ngay
    assert_eq!(receiver.recv().await.unwrap().access, AccessPath::Direct);
    let waited = receiver.recv().await.unwrap();
    assert_eq!(waited.access, AccessPath::Support(Uuid::from_u128(7)));
    // Task chờ trả chỗ chờ khi xong: lấy được chỗ là nó đã kết thúc (không đo giờ).
    drop(log.waiters.acquire().await.unwrap());
    assert!(receiver.try_recv().is_err(), "the plain row and the second traced row were dropped");

    // Hạn chờ ngắn, hàng đầy suốt hạn: dòng có dấu vết ("xem như") bị bỏ, task chờ kết thúc.
    let (log, mut receiver) = log_with(StdDuration::from_millis(20));
    call(&log, direct());
    call(&log, direct().viewed_by(Uuid::now_v7()));
    // Task chờ trả chỗ chờ khi bỏ cuộc: lấy được chỗ là nó đã kết thúc, lúc hàng vẫn đầy (chưa ai lấy dòng nào).
    drop(log.waiters.acquire().await.unwrap());
    assert_eq!(receiver.recv().await.unwrap().access, AccessPath::Direct);
    assert!(receiver.try_recv().is_err(), "the traced row gave up after the wait");
}
