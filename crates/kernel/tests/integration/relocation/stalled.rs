//! Một bên bị treo ở MỘT câu bất kỳ (máy ảo dừng, tiến trình bị SIGSTOP), bên khác nhận lượt và làm tới xong, rồi bên cũ
//! tỉnh lại: nó không ghi, không xoá được gì nữa — dòng và file ở đích có thể đang là của khách đang phục vụ. Chỗ treo
//! nhận ra theo trạng thái của database, không theo đồng hồ. Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::MemoryStorage;
use sea_orm::{DbBackend, Statement};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

/// Chạy `step` tới khi nó dừng chờ lần thứ `times`; `true` nếu nó xong trước đó.
pub(super) async fn stall<F: Future>(mut step: Pin<&mut F>, mut times: usize) -> bool {
    std::future::poll_fn(|context| {
        if times == 0 {
            return std::task::Poll::Ready(false);
        }
        times -= 1;
        step.as_mut().poll(context).map(|_| true)
    })
    .await
}

/// Lease của bên đang giữ lượt `id` của `table` coi như đã hết hạn.
pub(super) async fn lapse(app: &TestApp, table: &str, id: Uuid) {
    let past = Timestamp::now() - jiff::SignedDuration::from_mins(5);
    let lapsed = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("runner_until"), past)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    app.database().write().execute(&lapsed).await.unwrap();
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

fn postgres(database: &Database) -> bool {
    database.write().get_database_backend() == DbBackend::Postgres
}

/// SQLite: kết nối ghi duy nhất của `database` đang có người giữ.
fn writing(database: &Database) -> bool {
    database.write().get_sqlite_connection_pool().try_acquire().is_none()
}

/// Số phiên Postgres của database của `at` (trừ phiên đang hỏi) thoả `condition`.
async fn sessions(at: &Database, condition: &str) -> i64 {
    let sql = format!(
        "SELECT COUNT(*) AS n FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() AND {condition}"
    );
    let statement = Statement::from_string(DbBackend::Postgres, sql);
    let row = at.write().query_one_raw(statement).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// Chờ `ready`, hỏi lại mỗi 20 ms. Trần một phút chỉ để test hỏng thì dừng.
async fn until(what: &str, ready: impl AsyncFn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(60), async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    waited.await.unwrap_or_else(|_| panic!("never happened: {what}"));
}

/// Chạy `other` trong lúc một bên bị treo; `None` khi nó phải chờ đúng thứ bên bị treo đang giữ (không có gì để thử).
pub(super) async fn unless_blocked<T>(
    app: &TestApp,
    spare: &Database,
    other: impl Future<Output = T>,
) -> Option<T> {
    if !postgres(spare) {
        // Bên bị treo không chạy: kết nối ghi nó giữ thì còn giữ mãi.
        return if writing(app.database()) || writing(spare) { None } else { Some(other.await) };
    }
    let blocked = async {
        let mut seen = 0;
        while seen < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let waiting = "EXISTS (SELECT 1 FROM pg_stat_activity holder \
                           WHERE holder.pid = ANY(pg_blocking_pids(pg_stat_activity.pid)) \
                             AND holder.state = 'idle in transaction')";
            let waits =
                sessions(app.database(), waiting).await + sessions(spare, waiting).await > 0;
            seen = if waits { seen + 1 } else { 0 };
        }
    };
    tokio::select! {
        done = other => Some(done),
        () = blocked => None,
    }
}

/// Dòng `id` của `table` ở database điều khiển đang bị một transaction khác khoá (Postgres).
async fn locked(app: &TestApp, table: &str, id: Uuid) -> bool {
    let sql = format!("SELECT id FROM {table} WHERE id = '{id}' FOR UPDATE SKIP LOCKED");
    let statement = Statement::from_string(DbBackend::Postgres, sql);
    app.database().write().query_one_raw(statement).await.unwrap().is_none()
}

/// Treo `stale` lúc nó đang giữ dòng của lượt ở database điều khiển và có transaction chưa commit ở đích.
async fn stall_in_commit<F: Future>(
    app: &TestApp,
    spare: &Database,
    (table, id): (&str, Uuid),
    mut stale: Pin<&mut F>,
) {
    loop {
        assert!(!stall(stale.as_mut(), 1).await, "it finished before the point");
        if !postgres(spare) {
            if writing(app.database()) && writing(spare) {
                return;
            }
            continue;
        }
        // Câu nó vừa gửi chạy nốt ở server, rồi mới xem nó giữ gì.
        until("the server is done with its statement", async || {
            let running = "state = 'active' AND wait_event_type IS DISTINCT FROM 'Lock'";
            sessions(app.database(), running).await + sessions(spare, running).await == 0
        })
        .await;
        if locked(app, table, id).await
            && sessions(spare, "state = 'idle in transaction'").await > 0
        {
            return;
        }
    }
}

/// App mà Postgres cắt phiên rỗi giữa transaction sau vài giây.
async fn limited(test: &TestDatabase) -> TestApp {
    let builder =
        TestApp::builder(test).setting("AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS", "4");
    app_built(builder, Shop::default()).await
}

/// Treo `stale` giữa lần kiểm lượt và lần commit ở đích, rồi `other` nhận lượt. Trả kết quả của `stale`, và của `other` nếu
/// bên khác nhận được lượt trong lúc đó.
///
/// Postgres: server cắt transaction giữ dòng của lượt, nên bên khác nhận được; transaction ở đích phải đã chết trước đó.
/// SQLite: không ai cắt được khoá ghi, nên bên khác không nhận được lượt cho tới khi bên cũ commit: nó commit khi còn giữ.
async fn taken_in_commit<S, T>(
    app: &TestApp,
    spare: &Database,
    (table, id): (&str, Uuid),
    mut stale: Pin<Box<impl Future<Output = S>>>,
    other: Pin<Box<impl Future<Output = T>>>,
) -> (S, Option<T>) {
    stall_in_commit(app, spare, (table, id), stale.as_mut()).await;
    if postgres(spare) {
        until("the server ends the lock on the run", async || !locked(app, table, id).await).await;
    }
    let taken = unless_blocked(app, spare, async {
        lapse(app, table, id).await;
        other.await
    })
    .await;
    assert_eq!(taken.is_some(), postgres(spare), "who can take the run");
    (stale.await, taken)
}

async fn started(app: &TestApp, seeded: &Seeded, state: &str) -> Uuid {
    let service = app.api::<TenantRelocations>().unwrap();
    let run = service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
    while service.get(run).await.unwrap().state != state {
        service.step(run, "test").await.unwrap();
    }
    run
}

#[tokio::test]
async fn ben_chep_treo_luc_commit_khong_ghi_sau_khi_luot_da_huy() {
    TestDatabase::run(async |test| {
        let app = limited(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let north = TenantId::from_uuid(seeded.north.as_uuid());
        let run = started(&app, &seeded, "frozen").await;
        let at = ("kernel_relocations", run);
        let cancel = Box::pin(service.cancel(Actor::system(), run));
        let stale = Box::pin(service.step(run, "stale"));
        let (stale, taken) = taken_in_commit(&app, &spare, at, stale, cancel).await;
        if let Some(cancelled) = taken {
            assert_eq!(cancelled.unwrap().state, "failed");
            assert!(stale.is_err(), "{stale:?}");
            assert_eq!(dump(&spare, north).await, Vec::<String>::new());
        } else {
            assert_eq!(stale.unwrap().state, "copied");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_huy_treo_luc_commit_khong_xoa_khach_dang_phuc_vu() {
    TestDatabase::run(async |test| {
        let app = limited(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let north = TenantId::from_uuid(seeded.north.as_uuid());
        let run = started(&app, &seeded, "verified").await;
        let at = ("kernel_relocations", run);
        let stale = Box::pin(service.cancel(Actor::system(), run));
        let other = Box::pin(service.run(run, "other"));
        let (stale, taken) = taken_in_commit(&app, &spare, at, stale, other).await;
        if let Some(done) = taken {
            assert_eq!(done.unwrap().state, "done");
            assert!(stale.is_err(), "{stale:?}");
            assert_eq!(tenant(&app, "a-north").await.status().as_str(), "active");
            assert_eq!(count(&spare, "shop_items", north).await, 2);
        } else {
            assert_eq!(stale.unwrap().state, "failed");
            assert_eq!(dump(&spare, north).await, Vec::<String>::new());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_huy_luot_doi_treo_luc_commit_khong_xoa_khach_dang_phuc_vu() {
    TestDatabase::run(async |test| {
        let app = limited(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap().id;
        app.skip_move_wait().await.unwrap();
        assert_eq!(moves.step(moving, "test").await.unwrap().state, "copied");
        let a = tenant(&app, "a").await.id();
        let before = dump(&spare, a).await;
        assert!(!before.is_empty());
        let at = ("kernel_tenant_moves", moving);
        let stale = Box::pin(moves.abort("a"));
        let other = Box::pin(moves.run(moving, "other"));
        let (stale, taken) = taken_in_commit(&app, &spare, at, stale, other).await;
        if let Some(done) = taken {
            assert_eq!(done.unwrap().state, "done");
            assert!(stale.is_err(), "{stale:?}");
            assert_eq!(dump(&spare, a).await, before);
        } else {
            assert_eq!(stale.unwrap().state, "aborted");
            assert_eq!(dump(&spare, a).await, Vec::<String>::new());
        }
    })
    .await
    .unwrap();
}

/// Nơi lưu dừng được sau khi đã liệt kê file: người gọi đang cầm danh sách sắp xoá.
#[derive(Default)]
struct Gated {
    inner: MemoryStorage,
    armed: AtomicBool,
    entered: Notify,
    go: Notify,
}

#[async_trait::async_trait]
impl Storage for Gated {
    async fn put(&self, key: &str, content: ByteStream) -> Result<u64, Error> {
        self.inner.put(key, content).await
    }
    async fn get(&self, key: &str) -> Result<Option<StoredFile>, Error> {
        self.inner.get(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), Error> {
        self.inner.delete(key).await
    }
    async fn keys(&self) -> Result<Vec<String>, Error> {
        self.inner.keys().await
    }
    async fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let keys = self.inner.keys_with_prefix(prefix).await?;
        if self.armed.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.go.notified().await;
        }
        Ok(keys)
    }
}

#[tokio::test]
async fn ben_huy_treo_o_buoc_xoa_file_khong_xoa_file_cua_khach_dang_phuc_vu() {
    TestDatabase::run(async |test| {
        let store = Arc::new(Gated::default());
        let api: Arc<dyn Storage> = store.clone();
        let builder = TestApp::builder(test).provide::<dyn Storage>(api);
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let a = tenant(&app, "a").await;
        let items: Vec<(Uuid,)> = autoxide_testkit::all_tenants(a.database())
            .read_latest()
            .sql("SELECT id FROM shop_items WHERE tenant_id = :t AND org_id = :o")
            .bind("t", a.id().as_uuid())
            .bind("o", seeded.north.as_uuid())
            .all()
            .await
            .unwrap();
        let photo = |tenant: Uuid| format!("tenants/{tenant}/shop/{}/photo", items[0].0);
        let body: ByteStream =
            Box::pin(futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"photo"))]));
        store.put(&photo(a.id().as_uuid()), body).await.unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let run = started(&app, &seeded, "copied").await;
        store.armed.store(true, Ordering::SeqCst);
        let (stale, ()) = tokio::join!(service.cancel(Actor::system(), run), async {
            store.entered.notified().await;
            lapse(&app, "kernel_relocations", run).await;
            // Bên huỷ đã xoá dòng ở đích: lần kiểm thấy thiếu, lượt lùi về chép lại rồi mới xong.
            let mut state = String::new();
            for _ in 0..12 {
                if let Ok(step) = service.step(run, "other").await {
                    state = step.state;
                }
                if state == "done" {
                    break;
                }
            }
            assert_eq!(state, "done");
            store.go.notify_one();
        });
        assert_eq!(stale.unwrap_err().code(), "tenancy.relocation_in_progress");
        assert_eq!(tenant(&app, "a-north").await.status().as_str(), "active");
        let north = seeded.north.as_uuid();
        assert_eq!(count(&spare, "shop_items", TenantId::from_uuid(north)).await, 2);
        assert!(store.get(&photo(north)).await.unwrap().is_some(), "deleted while it serves");
    })
    .await
    .unwrap();
}

/// `purge-copy` treo ở bất kỳ câu nào, khách được dời tới chính placement đó: dữ liệu của khách còn nguyên.
#[tokio::test]
async fn xoa_ban_sao_treo_roi_khach_doi_toi_do_thi_khong_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let a = tenant(&app, "a").await.id();
        let to = async |place: &str| {
            let id = moves.start(Actor::system(), "a", place, false, false).await?.id;
            app.skip_move_wait().await.unwrap();
            moves.run(id, "test").await
        };
        let before = dump(app.database(), a).await;
        let (mut tried, mut refused) = (0, 0);
        // SQLite: bên treo giữ kết nối ghi ở gần hết các câu, nên phải xét từng câu; Postgres thưa hơn cho nhanh.
        let stride = if postgres(&spare) { 3 } else { 1 };
        for times in (1..).step_by(stride) {
            let mut purge = Box::pin(moves.purge("a", "spare"));
            if stall(purge.as_mut(), times).await {
                break;
            }
            let moved = unless_blocked(&app, &spare, to("spare")).await;
            let purged = purge.await;
            if let Some(moved) = moved {
                assert_eq!(moved.unwrap().state, "done", "{times}");
                assert_eq!(dump(&spare, a).await, before, "{times}: {purged:?}");
                tried += 1;
                refused +=
                    usize::from(purged.is_err_and(|error| error.code() == "tenant_purge_current"));
            } else {
                // Lượt dời bị bỏ giữa chừng (chờ thứ bên kia đang giữ): huỷ nó, nếu nó đã kịp bắt đầu.
                let dropped = Query::update()
                    .table(Alias::new("kernel_tenant_moves"))
                    .value(Alias::new("runner_until"), Option::<Timestamp>::None)
                    .to_owned();
                app.database().write().execute(&dropped).await.unwrap();
                let _ = moves.abort("a").await;
            }
            deliver(&app).await;
            assert_eq!(tenant(&app, "a").await.status().as_str(), "active", "{times}");
            if count(&spare, "shop_items", a).await > 0 {
                assert_eq!(to("main").await.unwrap().state, "done", "{times}");
                deliver(&app).await;
            }
        }
        assert!(refused > 0, "{tried}");
    })
    .await
    .unwrap();
}

/// Hai lần thử của một job cùng sống (worker bị treo quá hạn giữ job): lần cũ không giành lại được lượt của lần mới.
#[tokio::test]
async fn lan_thu_cu_cua_job_khong_gianh_lai_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run = started(&app, &seeded, "planned").await;
        let job = Uuid::now_v7();
        let held = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("runner"), format!("job-{job}-000000000002"))
            .value(
                Alias::new("runner_until"),
                Timestamp::now() + jiff::SignedDuration::from_mins(1),
            )
            .and_where(Expr::col(Alias::new("id")).eq(run))
            .to_owned();
        app.database().write().execute(&held).await.unwrap();
        let older = service.step(run, &format!("job-{job}-000000000001")).await.unwrap_err();
        assert_eq!(older.code(), "tenancy.relocation_in_progress");
        assert_eq!(service.get(run).await.unwrap().state, "planned");
    })
    .await
    .unwrap();
}
