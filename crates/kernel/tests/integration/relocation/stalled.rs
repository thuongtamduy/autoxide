//! Một bên bị treo ở MỘT câu bất kỳ (máy ảo dừng, tiến trình bị SIGSTOP), bên khác nhận lượt và làm tới xong, rồi bên cũ
//! tỉnh lại: nó không ghi, không xoá được gì nữa — dòng và file ở đích có thể đang là của khách đang phục vụ. Chỗ treo
//! nhận ra theo trạng thái của database, không theo đồng hồ. Chạy trên cả SQLite và Postgres.

use super::purging::Gated;
use super::*;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use sea_orm::{DbBackend, Statement};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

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

pub(super) async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

pub(super) fn postgres(database: &Database) -> bool {
    database.write().get_database_backend() == DbBackend::Postgres
}

/// SQLite: kết nối ghi duy nhất của `database` đang có người giữ. Chờ một chút: kết nối vừa dùng xong được trả về ở một
/// task khác; máy chậm thì cùng lắm coi nhầm là bận, và điểm treo đó bị bỏ qua.
async fn writing(database: &Database) -> bool {
    let acquire = database.write().get_sqlite_connection_pool().acquire();
    tokio::time::timeout(Duration::from_millis(200), acquire).await.is_err()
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
    spares: &[&Database],
    other: impl Future<Output = T>,
) -> Option<T> {
    let places = || std::iter::once(app.database()).chain(spares.iter().copied());
    if !postgres(app.database()) {
        // Bên bị treo không chạy: kết nối ghi nó giữ thì còn giữ mãi.
        for place in places() {
            if writing(place).await {
                return None;
            }
        }
        return Some(other.await);
    }
    let blocked = async {
        let mut seen = 0;
        while seen < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let waiting = "EXISTS (SELECT 1 FROM pg_stat_activity holder \
                           WHERE holder.pid = ANY(pg_blocking_pids(pg_stat_activity.pid)) \
                             AND holder.state = 'idle in transaction')";
            let mut waits = 0;
            for place in places() {
                waits += sessions(place, waiting).await;
            }
            seen = if waits > 0 { seen + 1 } else { 0 };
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
            if writing(app.database()).await && writing(spare).await {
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

/// App mà Postgres cắt phiên rỗi giữa transaction sau vài giây: đủ dài để bên không bị treo không bị cắt oan khi máy bận.
async fn limited(test: &TestDatabase) -> TestApp {
    let builder =
        TestApp::builder(test).setting("AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS", "12");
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
    let taken = unless_blocked(app, &[spare], async {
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
        store.at_list.store(true, Ordering::SeqCst);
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

/// Huỷ lượt đã kiểm xong: dòng ở đích đã xoá mà lượt chưa ghi `failed` thì tiến trình chết (`dies`) hay treo tới mất lease.
/// Bên chạy tiếp phải chép lại, không chuyển khách sang một đích trống rồi dọn nguồn.
async fn cancelled_midway(test: &TestDatabase, dies: bool) {
    let store = Arc::new(Gated::default());
    let api: Arc<dyn Storage> = store.clone();
    let app = app_built(TestApp::builder(test).provide::<dyn Storage>(api), Shop::default()).await;
    let seeded = seed(&app).await;
    let spare = move_taken::spare(&app, &seeded).await;
    deliver(&app).await;
    let service = app.api::<TenantRelocations>().unwrap();
    let a = tenant(&app, "a").await;
    let north = TenantId::from_uuid(seeded.north.as_uuid());
    let before = count(a.database(), "shop_items", a.id()).await;
    let run = started(&app, &seeded, "verified").await;
    // Bên huỷ liệt kê file ở đích ngay sau khi đã commit lần xoá dòng.
    store.at_list.store(true, Ordering::SeqCst);
    let mut cancel = Box::pin(service.cancel(Actor::system(), run));
    tokio::select! {
        ended = cancel.as_mut() => panic!("cancelled before the point: {ended:?}"),
        () = store.entered.notified() => {}
    }
    assert_eq!(count(&spare, "shop_items", north).await, 0);
    let cancel = (!dies).then_some(cancel);
    lapse(&app, "kernel_relocations", run).await;
    let resumed = service.run(run, "other").await.unwrap();
    assert_eq!(resumed.state, "done");
    if let Some(cancel) = cancel {
        store.go.notify_one();
        assert!(cancel.await.is_err());
    }
    assert_eq!(tenant(&app, "a-north").await.status().as_str(), "active");
    let there = count(&spare, "shop_items", north).await;
    assert_eq!(there, 2);
    assert_eq!(count(a.database(), "shop_items", a.id()).await + there, before);
}

#[tokio::test]
async fn huy_luot_da_kiem_xong_roi_chet_giua_chung_thi_chay_tiep_khong_mat_dong() {
    TestDatabase::run(async |test| cancelled_midway(test, true).await).await.unwrap();
}

#[tokio::test]
async fn huy_luot_da_kiem_xong_roi_treo_giua_chung_thi_chay_tiep_khong_mat_dong() {
    TestDatabase::run(async |test| cancelled_midway(test, false).await).await.unwrap();
}
