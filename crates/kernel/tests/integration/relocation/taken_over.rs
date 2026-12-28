//! Một bên bị treo tới mất lease giữa lúc xoá hay chép ở đích, bên khác đã nhận lượt: bên cũ tỉnh lại không được commit
//! gì nữa — dòng ở đích có thể đang là của khách đang phục vụ. Và lời từ chối ở bước chuyển kết thúc lượt. Chạy trên cả
//! SQLite và Postgres.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::tenancy::TenantSeed;
use autoxide_kernel::unstable::tenancy::{
    RelocateTable, RelocationCheck, RelocationContext, RelocationSwitch, SwitchHook, TableReport,
    TenantMoves, TenantRelocation,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// Bên khác nhận lượt `id` của bảng `table` (lease của bên đang giữ coi như đã hết hạn).
async fn take_over(app: &TestApp, table: &str, id: Uuid) {
    let update = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("runner"), "other")
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    assert_eq!(app.database().write().execute(&update).await.unwrap().rows_affected(), 1);
}

/// Chạy `stale` (xoá dòng của `tenant` ở `target`) trong khi một transaction khác giữ các dòng đó, và để bên khác nhận lượt
/// `id` trước khi nhả: bên cũ chỉ xoá được sau khi đã mất lượt.
async fn while_held<T>(
    app: &TestApp,
    (target, tenant): (&Database, Uuid),
    (table, id): (&str, Uuid),
    stale: impl Future<Output = T>,
) -> T {
    let hold = target.begin_write().await.unwrap();
    let lock = Query::update()
        .table(Alias::new("shop_contacts"))
        .value(Alias::new("email"), Expr::col(Alias::new("email")))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .to_owned();
    assert!(hold.execute(&lock).await.unwrap().rows_affected() > 0);
    let (outcome, ()) = tokio::join!(stale, async {
        // Đủ để bên cũ đi tới chỗ chờ khoá; tới chậm hơn thì nó dừng ở lần hỏi lease đầu, test không đỏ oan.
        tokio::time::sleep(Duration::from_millis(700)).await;
        take_over(app, table, id).await;
        hold.rollback().await.unwrap();
    });
    outcome
}

#[tokio::test]
async fn ben_huy_mat_luot_khong_xoa_dong_o_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "copied" {}
        let north = seeded.north.as_uuid();
        // Bảng giữ khoá phải có dòng của khách mới để bên huỷ dừng ở đó.
        let contact = vec![Uuid::now_v7().into(), north.into(), "x@example.com".into()];
        insert(&spare, "shop_contacts", &["id", "tenant_id", "email"], contact).await;
        let before = dump(&spare, TenantId::from_uuid(north)).await;
        let cancel = service.cancel(Actor::system(), run);
        let at = ("kernel_relocations", run);
        let error = while_held(&app, (&spare, north), at, cancel).await.unwrap_err();
        assert_eq!(error.code(), "tenancy.relocation_in_progress");
        assert_eq!(dump(&spare, TenantId::from_uuid(north)).await, before);
        assert_eq!(service.get(run).await.unwrap().state, "copied");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luot_doi_tu_huy_ma_mat_luot_khong_xoa_dong_o_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        let a = tenant(&app, "a").await;
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        // Khách khác giữ khoá một dòng sắp sang (lượt dời tự huỷ), và đích đã có dòng của `a` (bên kia đã chép).
        let columns = ["id", "tenant_id", "email"];
        let taken = move_taken::contact_of(a.database(), a.id()).await;
        let south = vec![taken.into(), seeded.south.as_uuid().into(), "s@example.com".into()];
        insert(&spare, "shop_contacts", &columns, south).await;
        let live = vec![Uuid::now_v7().into(), a.id().as_uuid().into(), "a@example.com".into()];
        insert(&spare, "shop_contacts", &columns, live).await;
        let at = ("kernel_tenant_moves", moving.id);
        let stale = moves.run(moving.id, "stale");
        let error = while_held(&app, (&spare, a.id().as_uuid()), at, stale).await.unwrap_err();
        assert_eq!(error.code(), "tenant_move_running");
        assert_eq!(count(&spare, "shop_contacts", a.id()).await, 1);
        // Lỗi của bên cũ không ghi vào lượt bên khác đang chạy.
        let now = moves.get("a", moving.id).await.unwrap();
        assert_eq!((now.state.as_str(), now.error), ("copying", None));
    })
    .await
    .unwrap();
}

/// Module có một bảng tự chép (`custom`), dừng được ở vài chỗ của lượt; và một hook chuyển từ chối khi được bảo.
#[derive(Default)]
struct Tags {
    pause: Mutex<Option<At>>,
    entered: Notify,
    go: Notify,
    refuse: AtomicBool,
}

/// Chỗ bên cũ bị treo.
#[derive(Clone, Copy, PartialEq, Debug)]
enum At {
    /// Kiểm của module cuối bước đóng băng.
    Checks,
    /// Giữa hai lô của bảng tự chép.
    BetweenBatches,
    /// Lô đã ghi, chưa commit.
    InBatch,
    /// Lúc module này gieo dữ liệu đầu; module sau chưa gieo.
    Seed,
}

impl Tags {
    async fn at(&self, point: At) {
        let hit = {
            let mut pause = self.pause.lock().unwrap();
            let hit = *pause == Some(point);
            if hit {
                *pause = None;
            }
            hit
        };
        if hit {
            self.entered.notify_one();
            self.go.notified().await;
        }
    }
}

struct CreateTags;

impl autoxide_kernel::migration::Migration for CreateTags {
    fn name(&self) -> &'static str {
        "m0001_tags"
    }
    fn up(&self, plan: &mut Plan) {
        let table = Table::new("tags_rows")
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("id"))
            .primary_key(["tenant_id", "id"]);
        plan.create_table(table);
    }
    fn down(&self, plan: &mut Plan) {
        plan.drop_table("tags_rows");
    }
}

struct TagRows(Arc<Tags>);

#[autoxide_kernel::async_trait]
impl RelocateTable for TagRows {
    async fn plan(&self, _context: &RelocationContext) -> Result<TableReport, Error> {
        Ok(TableReport::rows(2))
    }

    async fn copy_into(&self, context: &RelocationContext) -> Result<u64, Error> {
        for batch in 0..2 {
            if batch == 1 {
                self.0.at(At::BetweenBatches).await;
            }
            let target = context.begin_target().await?;
            target
                .sql("INSERT INTO tags_rows (tenant_id, id) VALUES (:t, :id)")
                .bind("t", context.target_tenant().as_uuid())
                .bind("id", Uuid::now_v7())
                .execute()
                .await?;
            self.0.at(At::InBatch).await;
            target.commit().await?;
        }
        Ok(2)
    }

    async fn clean_from(&self, _context: &RelocationContext) -> Result<u64, Error> {
        Ok(0)
    }
}

#[async_trait::async_trait]
impl SwitchHook for Tags {
    async fn switch(
        &self,
        _: &autoxide_kernel::db::AllTenantsTx,
        _: &RelocationSwitch,
    ) -> Result<(), Error> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(Error::conflict("tags.closed", "Not this one."));
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for Tags {
    async fn refusals(&self, _: &RelocationContext) -> Result<Vec<Error>, Error> {
        self.at(At::Checks).await;
        Ok(Vec::new())
    }
}

#[async_trait::async_trait]
impl TenantSeed for Tags {
    async fn seed(&self, _: &TenantContext) -> Result<(), Error> {
        self.at(At::Seed).await;
        Ok(())
    }
}

/// Module gieo sau `Tags`: một dòng `shop_contacts`.
struct SeedsContact;

#[async_trait::async_trait]
impl TenantSeed for SeedsContact {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        let row = vec![Uuid::now_v7().into(), tenant.id().as_uuid().into(), "s@example.com".into()];
        insert(tenant.database(), "shop_contacts", &["id", "tenant_id", "email"], row).await;
        Ok(())
    }
}

struct Seeding;

impl Module for Seeding {
    fn manifest(&self) -> Manifest {
        Manifest::new("seeding", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn TenantSeed>(Arc::new(SeedsContact))
    }
}

struct Tagging(Arc<Tags>);

impl Module for Tagging {
    fn manifest(&self) -> Manifest {
        let rows = Arc::new(TagRows(self.0.clone()));
        Manifest::new("tags", "")
            .migrations(|| vec![Box::new(CreateTags)])
            .relocation(Relocation::new().custom("tags_rows", rows))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn RelocationCheck>(self.0.clone())?;
        context.contribute::<dyn TenantSeed>(self.0.clone())?;
        context.contribute::<dyn SwitchHook>(self.0.clone())
    }
}

/// Lease của bên đang giữ lượt `run` coi như đã hết hạn.
async fn lapse(app: &TestApp, run: Uuid) {
    let past = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(5);
    let lapsed = Query::update()
        .table(Alias::new("kernel_relocations"))
        .value(Alias::new("runner_until"), past)
        .and_where(Expr::col(Alias::new("id")).eq(run))
        .to_owned();
    app.database().write().execute(&lapsed).await.unwrap();
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

/// Tách `north` tới `state`, treo bên cũ ở `point`; `other` là việc của bên đã nhận lượt; bên cũ tỉnh lại rồi thì `after`
/// xem còn gì.
async fn stale_at(
    (state, point): (&str, At),
    other: impl AsyncFn(&TestApp, &TenantRelocations, Uuid),
    after: impl AsyncFn(&TestApp, &Database, TenantId),
) {
    TestDatabase::run(async |test| {
        let tags = Arc::<Tags>::default();
        let builder = TestApp::builder(test).module(Tagging(tags.clone())).module(Seeding);
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        while service.get(run).await.unwrap().state != state {
            service.step(run, "test").await.unwrap();
        }
        *tags.pause.lock().unwrap() = Some(point);
        let (stale, ()) = tokio::join!(service.step(run, "stale"), async {
            tags.entered.notified().await;
            lapse(&app, run).await;
            other(&app, &service, run).await;
            tags.go.notify_one();
        });
        assert_eq!(stale.unwrap_err().code(), "tenancy.relocation_in_progress", "{point:?}");
        after(&app, &spare, TenantId::from_uuid(seeded.north.as_uuid())).await;
    })
    .await
    .unwrap();
}

/// Huỷ lượt, giao hết event.
async fn cancel(app: &TestApp, service: &TenantRelocations, run: Uuid) {
    assert_eq!(service.cancel(Actor::system(), run).await.unwrap().state, "failed");
    deliver(app).await;
}

/// Không còn dòng nào của khách mới ở đích, không còn khách mới, khách nguồn phục vụ.
async fn nothing_left(app: &TestApp, spare: &Database, north: TenantId) {
    assert_eq!(count(spare, "tags_rows", north).await, 0);
    assert_eq!(count(spare, "kernel_org_units", north).await, 0);
    assert_eq!(dump(spare, north).await, Vec::<String>::new());
    assert_eq!(count(app.database(), "shop_items", north).await, 0);
    let select = Query::select()
        .column(Alias::new("slug"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("id")).eq(north.as_uuid()))
        .to_owned();
    assert!(app.database().write().query_one(&select).await.unwrap().is_none(), "taken again");
    assert_eq!(tenant(app, "a").await.status().as_str(), "active");
}

#[tokio::test]
async fn ben_chep_mat_luot_khong_ghi_them_lo_nao() {
    stale_at(("frozen", At::BetweenBatches), cancel, nothing_left).await;
}

/// Lô đang mở lúc mất lượt. Bên huỷ ở đây chỉ nhận lượt và kết thúc nó ở database điều khiển: trên SQLite đích đang do lô đó
/// giữ khoá ghi.
#[tokio::test]
async fn lo_dang_mo_luc_mat_luot_khong_commit() {
    let taken = async |app: &TestApp, _: &TenantRelocations, run: Uuid| {
        take_over(app, "kernel_relocations", run).await;
    };
    let after = async |_: &TestApp, spare: &Database, north: TenantId| {
        assert_eq!(count(spare, "tags_rows", north).await, 0);
    };
    stale_at(("frozen", At::InBatch), taken, after).await;
}

/// Chạy `step` tới khi nó dừng chờ lần thứ `times`; `true` nếu nó xong trước đó.
async fn stall<F: Future>(mut step: std::pin::Pin<&mut F>, mut times: usize) -> bool {
    std::future::poll_fn(|context| {
        if times == 0 {
            return std::task::Poll::Ready(false);
        }
        times -= 1;
        step.as_mut().poll(context).map(|_| true)
    })
    .await
}

/// Treo bên cũ ở bước sau `state`, cứ `stride` lần chờ một điểm; bên khác huỷ lượt; bên cũ tỉnh lại không đổi được gì.
async fn cancelled_anywhere(state: &str, stride: usize) {
    TestDatabase::run(async |test| {
        let builder = TestApp::builder(test).module(Tagging(Arc::default()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let north = TenantId::from_uuid(seeded.north.as_uuid());
        let (mut tried, mut held, mut passed) = (0, 0, false);
        for times in (1..).step_by(stride) {
            let run =
                service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
            if state != "planned" {
                let ready = service.step(run, "test").await.unwrap();
                assert_eq!(ready.state, state, "{times}: {:?}", ready.error);
            }
            let mut stale = Box::pin(service.step(run, "stale"));
            let done = stall(stale.as_mut(), times).await;
            // Qua kết nối đọc: bên cũ có thể đang giữ kết nối ghi duy nhất của SQLite.
            let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(&spare)
                .read()
                .sql("SELECT COUNT(*) FROM shop_items WHERE tenant_id = :t")
                .bind("t", north.as_uuid())
                .all()
                .await
                .unwrap();
            // Qua chỗ cần xem: đã có dòng ở đích, hay (bước đóng băng) khách nguồn đã thôi phục vụ.
            passed |= done || rows[0].0 > 0;
            passed |= state == "planned" && tenant(&app, "a").await.status().as_str() != "active";
            // Bên cũ có thể bị treo lúc đang giữ khoá ghi: bên khác chưa nhận được lượt, điểm này không có gì để thử.
            let other = async {
                lapse(&app, run).await;
                service.cancel(Actor::system(), run).await
            };
            let taken = tokio::time::timeout(Duration::from_secs(1), other).await;
            let woke = if done { None } else { Some(stale.await) };
            if let Ok(cancelled) = taken {
                assert_eq!(cancelled.unwrap().state, "failed", "{times}");
                // Chưa kịp nhận lượt thì bên cũ chỉ đọc lại một lượt đã khép.
                let ended = |woke: Result<TenantRelocation, Error>| {
                    woke.map_or(true, |run| run.state == "failed")
                };
                assert!(woke.is_none_or(ended), "{times}");
                (tried, held) = (tried + 1, 0);
            } else if tried > 3 {
                held += 1;
            }
            if service.get(run).await.unwrap().state != "failed" {
                lapse(&app, run).await;
                assert_eq!(service.cancel(Actor::system(), run).await.unwrap().state, "failed");
            }
            nothing_left(&app, &spare, north).await;
            deliver(&app).await;
            // Giữ khoá ghi nhiều điểm liền (SQLite): đang ở giữa transaction của chính bước đó, đã qua chỗ cần xem.
            if passed || held == 3 {
                break;
            }
        }
        // SQLite: trước khi khách nguồn bị đóng băng, bên cũ giữ khoá ghi ở mọi điểm.
        assert!(tried > 3 || state == "planned", "{tried}");
    })
    .await
    .unwrap();
}

/// Khách nguồn đã phục vụ lại: bên đóng băng cũ không đưa nó về `maintenance` (không còn lượt nào mở lại nó).
#[tokio::test]
async fn ben_dong_bang_mat_luot_khong_dong_bang_lai_khach() {
    cancelled_anywhere("planned", 1).await;
}

/// Khách mới đã bị lượt huỷ gỡ: bên chép cũ, treo ở bất kỳ đâu trước lần ghi đầu ở đích, không tạo lại nó (chiếm ID và slug
/// của lần tách sau).
#[tokio::test]
async fn ben_chep_mat_luot_khong_tao_lai_khach_moi() {
    cancelled_anywhere("frozen", 4).await;
}

/// Bên đóng băng cũ tỉnh lại sau khi lượt đã huỷ: không ghi event, không đổi trạng thái khách.
#[tokio::test]
async fn ben_dong_bang_mat_luot_khong_ghi_event() {
    let after = async |app: &TestApp, spare: &Database, north: TenantId| {
        nothing_left(app, spare, north).await;
        let a = tenant(app, "a").await;
        let handle = autoxide_testkit::all_tenants(a.database());
        let events: Vec<(String,)> = handle
            .read()
            .sql("SELECT name FROM kernel_events WHERE tenant_id = :t AND delivered_at IS NULL")
            .bind("t", a.id().as_uuid())
            .all()
            .await
            .unwrap();
        assert_eq!(events, Vec::<(String,)>::new());
    };
    stale_at(("planned", At::Checks), cancel, after).await;
}

/// Bên khác đã chạy xong, khách mới đang phục vụ: module chưa gieo thì bên cũ không gieo nữa.
#[tokio::test]
async fn ben_chep_mat_luot_khong_gieo_vao_khach_dang_phuc_vu() {
    let finish = async |_: &TestApp, service: &TenantRelocations, run: Uuid| {
        assert_eq!(service.run(run, "other").await.unwrap().state, "done");
    };
    let after = async |app: &TestApp, spare: &Database, north: TenantId| {
        assert_eq!(tenant(app, "a-north").await.status().as_str(), "active");
        // Một dòng, của lần gieo của bên đã chạy xong.
        assert_eq!(count(spare, "shop_contacts", north).await, 1);
    };
    stale_at(("frozen", At::Seed), finish, after).await;
}

/// Bên cũ đang chờ mọi máy chủ thấy khách `moving` thì bên khác đưa lượt qua bước đóng băng: bên cũ tỉnh lại, thấy việc
/// mới trong hàng đợi, nhưng không đưa khách về `maintenance` nữa. Khách phục vụ lại khi lượt xong.
#[tokio::test]
async fn ben_dong_bang_mat_luot_khong_doi_trang_thai_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "3")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
            .module(Shop::default())
            .tenant("a")
            .tenant("b")
            .placement("spare")
            .build()
            .await
            .unwrap();
        let seeded = seed(&app).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        let mut stale = Box::pin(service.step(run, "stale"));
        tokio::select! {
            _ = &mut stale => panic!("it waits for the cache and the requests in flight"),
            () = async {
                while tenant(&app, "a").await.status().as_str() != "moving" {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
        app.skip_relocation_wait().unwrap();
        lapse(&app, run).await;
        assert_eq!(service.step(run, "other").await.unwrap().state, "frozen");
        // Event "đã bắt đầu" bên khác vừa ghi còn chờ giao: với bên cũ đó là việc tới muộn.
        assert_eq!(stale.await.unwrap_err().code(), "tenancy.relocation_in_progress");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "moving");
        assert_eq!(service.run(run, "other").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Lần thử sau của một job nhận lượt của lần thử trước ngay, không chờ lease hết hạn; job khác thì phải chờ.
#[tokio::test]
async fn lan_thu_sau_cua_job_nhan_luot_cua_lan_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        let job = Uuid::now_v7();
        let holder = |runner: String| {
            Query::update()
                .table(Alias::new("kernel_relocations"))
                .value(Alias::new("runner"), runner)
                .value(
                    Alias::new("runner_until"),
                    autoxide_kernel::time::Timestamp::now() + jiff::SignedDuration::from_mins(1),
                )
                .and_where(Expr::col(Alias::new("id")).eq(run))
                .to_owned()
        };
        let control = app.database().write();
        control.execute(&holder(format!("job-{job}-000000000001"))).await.unwrap();
        let other_job = format!("job-{}-000000000001", Uuid::now_v7());
        let refused = service.step(run, &other_job).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        let next = service.step(run, &format!("job-{job}-000000000002")).await.unwrap();
        assert_eq!(next.state, "frozen");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hook_tu_choi_o_buoc_chuyen_thi_luot_ket_thuc() {
    TestDatabase::run(async |test| {
        let tags = Arc::<Tags>::default();
        let builder = TestApp::builder(test).module(Tagging(tags.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let before = dump(a.database(), a.id()).await;
        let service = app.api::<TenantRelocations>().unwrap();
        tags.refuse.store(true, Ordering::SeqCst);
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        let ended = service.run(run, "test").await.unwrap();
        assert_eq!(ended.state, "failed", "{ended:?}");
        assert!(ended.error.clone().unwrap_or_default().contains("tags.closed"), "{ended:?}");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(dump(a.database(), a.id()).await, before);
        // Gỡ lý do rồi làm lại từ đầu thì xong.
        tags.refuse.store(false, Ordering::SeqCst);
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Bước dọn chết sau khi đã mở khách nguồn thì chạy lại được; khách nguồn đang không phục vụ vì lý do khác thì lượt báo
/// lỗi, không báo `done`.
#[tokio::test]
async fn chay_lai_buoc_don_xem_khach_nguon_da_mo_chua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        deliver(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        while service.get(run).await.unwrap().state != "cleaned" {
            service.step(run, "test").await.unwrap();
        }
        let set = |table: &str, column: &str, value: &str, id: Uuid| {
            Query::update()
                .table(Alias::new(table))
                .value(Alias::new(column), value)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned()
        };
        let control = app.database().write();
        let a = tenant(&app, "a").await.id().as_uuid();
        control.execute(&set("kernel_relocations", "state", "switched", run)).await.unwrap();
        control.execute(&set("kernel_tenants", "status", "maintenance", a)).await.unwrap();
        assert_eq!(service.step(run, "test").await.unwrap_err().code(), "internal_error");
        control.execute(&set("kernel_tenants", "status", "active", a)).await.unwrap();
        assert_eq!(service.step(run, "test").await.unwrap().state, "cleaned");
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}
