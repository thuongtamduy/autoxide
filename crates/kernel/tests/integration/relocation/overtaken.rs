//! Lượt tách / gộp bị thứ khác vượt qua: khách đổi đúng lúc đóng băng, cây khách đổi khi dữ liệu đang sang, database đích hỏng sau khi đóng băng, lượt bị
//! bỏ quên. Lượt nào cũng phải tới một kết cục, và không khách nào nằm lại ở trạng thái không phục vụ.

use super::planned::{set, settle, split, status};
use super::tenant_tree::put_below;
use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::tenancy::{
    NewTenant, RelocationCheck, RelocationContext, TenantAdmin, TenantChanges,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

/// Câu lỗi của database, không cho khách thấy.
const RAW: &str = "relation \"gate_ledger\" on 192.0.2.7 is gone";

/// Cửa giữ lượt lại một lần: lúc lập kế hoạch, hay sau lần kiểm cuối và trước lúc đóng băng.
#[derive(Default)]
pub(super) struct Door {
    plan: AtomicBool,
    pub(super) freeze: AtomicBool,
    /// Module có việc phải làm trước, một lần.
    work: AtomicBool,
    /// Module không làm được việc phải làm trước.
    fail: AtomicBool,
    entered: Notify,
    go: Notify,
}

impl Door {
    async fn pass(&self, armed: &AtomicBool) {
        if armed.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.go.notified().await;
        }
    }

    /// Làm `work` trong lúc lượt đứng ở cửa.
    pub(super) async fn meanwhile(&self, work: impl Future<Output = ()>) {
        self.entered.notified().await;
        work.await;
        self.go.notify_one();
    }
}

struct Check(Arc<Door>);

#[autoxide_kernel::async_trait]
impl RelocationCheck for Check {
    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        self.0.pass(&self.0.plan).await;
        Ok(Vec::new())
    }

    async fn before_freeze(&self, _tenant: &TenantContext) -> Result<bool, Error> {
        self.0.pass(&self.0.freeze).await;
        if self.0.fail.load(Ordering::SeqCst) {
            return Err(Error::internal(RAW));
        }
        Ok(self.0.work.swap(false, Ordering::SeqCst))
    }
}

struct Gate(Arc<Door>);

impl Module for Gate {
    fn manifest(&self) -> Manifest {
        Manifest::new("gate", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn RelocationCheck>(Arc::new(Check(self.0.clone())))
    }
}

pub(super) async fn gated(test: &TestDatabase) -> (TestApp, Arc<Door>, Seeded) {
    gated_draining(test, "5").await
}

/// Như [`gated`], chờ hàng đợi cạn tối đa `seconds` giây.
pub(super) async fn gated_draining(
    test: &TestDatabase,
    seconds: &str,
) -> (TestApp, Arc<Door>, Seeded) {
    let door = Arc::new(Door::default());
    let builder = TestApp::builder(test).module(Gate(door.clone()));
    let app = app_draining(builder, Shop::default(), seconds).await;
    app.skip_relocation_wait().unwrap();
    app.skip_move_wait().await.unwrap();
    let seeded = seed(&app).await;
    (app, door, seeded)
}

pub(super) fn service(app: &TestApp) -> Arc<TenantRelocations> {
    app.api::<TenantRelocations>().unwrap()
}

pub(super) async fn id_of(app: &TestApp, slug: &str) -> Uuid {
    tenant(app, slug).await.id().as_uuid()
}

/// Một câu SQL trên database điều khiển (cũng là database `main`).
pub(super) async fn sql(app: &TestApp, text: &'static str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write.sql(text).execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Khách mới, có nút gốc trong cây tổ chức (nhận gộp được).
pub(super) async fn create(app: &TestApp, new: NewTenant) -> Uuid {
    let slug = new.slug.clone();
    let id = app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap().id;
    let tenant = tenant(app, &slug).await;
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    OrgTree::insert_root(&write, tenant.id()).await.unwrap();
    write.commit().await.unwrap();
    id
}

async fn placement_is(app: &TestApp, state: &str) {
    let update = Query::update()
        .table(Alias::new("kernel_placements"))
        .value(Alias::new("schema_state"), state)
        .and_where(Expr::col(Alias::new("name")).eq("spare"))
        .to_owned();
    app.database().write().execute(&update).await.unwrap();
}

/// Lượt tách hỏng sau khi đã tạo khách mới và chép một phần: khách mới bị dọn (nơi lưu của đích không mở được lúc đó thì lượt tách sau dọn), và nhánh
/// tách lại được.
#[tokio::test]
async fn a_failed_split_leaves_nothing_in_the_way_of_the_next() {
    for down in [false, true] {
        TestDatabase::run(async |test| {
            let (app, _, seeded) = gated(test).await;
            let input = split(seeded.north, "a-north");
            let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
            assert_eq!(service(&app).step(run, "test").await.unwrap().state, "frozen");
            // Chữ trơn ở cột niêm phong: bước chép lỗi sau khi đã tạo khách mới.
            sql(&app, "UPDATE shop_items SET secret = 'plain' WHERE name = 'teapot'").await;
            service(&app).step(run, "test").await.unwrap_err();
            assert_eq!(status(&app, "a-north").await, "provisioning");
            // Vẫn lỗi sau một giờ thì lượt lùi lại.
            test.clock().advance(Duration::from_mins(59));
            service(&app).step(run, "test").await.unwrap_err();
            assert_eq!(status(&app, "a").await, "moving");
            if down {
                sql(&app, "UPDATE kernel_placements SET storage_sealed = 'x' WHERE name = 'spare'")
                    .await;
            }
            test.clock().advance(Duration::from_mins(2));
            let stopped = service(&app).run(run, "test").await.unwrap();
            assert_eq!(stopped.state, "failed");
            assert_eq!(status(&app, "a").await, "active");
            assert_eq!(status_of(&app, "a-north").await, None);
            let error = stopped.error.unwrap();
            assert_eq!(error.contains("rows already copied may remain"), down, "{error}");
            sql(&app, "UPDATE kernel_placements SET storage_sealed = NULL").await;
            sql(&app, "UPDATE shop_items SET secret = NULL WHERE name = 'teapot'").await;
            settle(&app).await;
            let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
            let done = service(&app).run(run, "test").await.unwrap();
            assert_eq!(done.state, "done", "{:?}", done.error);
            assert_eq!(status(&app, "a-north").await, "active");
        })
        .await
        .unwrap();
    }
}

/// Bản cũ để lại khách dở dang của một lượt tách hỏng: lượt tách sau nhận lại ID, và phần sót ở nơi cũ có dấu để dọn. Khách
/// dở dang đã có khách con thì để nguyên.
#[tokio::test]
async fn a_split_takes_back_what_an_older_version_left() {
    for (left, child) in [("provisioning", false), ("abandoned", false), ("abandoned", true)] {
        TestDatabase::run(async |test| {
            let (app, _, seeded) = gated(test).await;
            let service = service(&app);
            let input = split(seeded.north, "a-north");
            let old = service.start(Actor::system(), &input, None, false).await.unwrap().id;
            sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
            let (write, id) = (app.database().write(), id_of(&app, "a-north").await);
            assert_eq!(id, seeded.north.as_uuid());
            if child {
                // Bản cũ cho tạo khách con dưới khách còn dựng dở.
                let child = create(&app, NewTenant::new("child", "C")).await;
                put_below(&app, child, Some(id), &id.simple().to_string()).await;
            }
            let set = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("status"), left)
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned();
            write.execute(&set).await.unwrap();
            settle(&app).await;
            let again = service.start(Actor::system(), &input, None, false).await;
            if child {
                assert_eq!(again.unwrap_err().code(), "tenancy.relocation_tenant_exists");
                assert_eq!(status(&app, "a-north").await, "abandoned");
                return;
            }
            let marked = service.get(old).await.unwrap().error.unwrap_or_default();
            assert!(marked.is_empty() || marked.contains("may remain"), "{marked}");
            let done = service.run(again.unwrap().id, "test").await.unwrap();
            assert_eq!(done.state, "done", "{:?}", done.error);
            assert_eq!(status(&app, "a-north").await, "active");
        })
        .await
        .unwrap();
    }
}

async fn status_of(app: &TestApp, slug: &str) -> Option<String> {
    let select = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("slug")).eq(slug))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap();
    row.map(|row| row.try_get("", "status").unwrap())
}

/// Database đích thôi nhận ngay sau lúc đóng băng. Sửa trong một giờ thì job của lượt tự làm tiếp; không thì lượt lùi lại, khách phục vụ lại.
#[tokio::test]
async fn a_target_that_breaks_after_the_freeze_does_not_hold_the_tenant() {
    for repaired in [true, false] {
        TestDatabase::run(async |test| {
            let (app, door, seeded) = gated(test).await;
            settle(&app).await;
            let input = split(seeded.north, "a-north");
            let run = service(&app).start(Actor::system(), &input, None, true).await.unwrap().id;
            door.freeze.store(true, Ordering::SeqCst);
            tokio::join!(settle(&app), door.meanwhile(placement_is(&app, "behind")));
            assert_ne!(status(&app, "a").await, "active");
            for minute in 0..80 {
                if repaired && minute == 40 {
                    placement_is(&app, "ready").await;
                }
                test.clock().advance(Duration::from_mins(1));
                settle(&app).await;
            }
            let ended = service(&app).get(run).await.unwrap();
            assert_eq!(status(&app, "a").await, "active", "{} {:?}", ended.state, ended.error);
            if repaired {
                assert_eq!(ended.state, "done", "{:?}", ended.error);
            } else {
                assert_eq!(ended.state, "failed");
                assert!(ended.error.unwrap().starts_with("tenant_placement_behind"));
            }
        })
        .await
        .unwrap();
    }
}

/// Lượt lập bằng lệnh (không job) rồi bị bỏ đó: sau một ngày nó tự hết, và chạy tiếp nó lúc ấy cũng không làm gì.
#[tokio::test]
async fn a_run_nobody_carries_on_ends() {
    for resumed in [true, false] {
        TestDatabase::run(async |test| {
            let (app, _, seeded) = gated(test).await;
            let input = split(seeded.north, "a-north");
            let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
            test.clock().advance(Duration::from_hours(23));
            settle(&app).await;
            assert_eq!(service(&app).get(run).await.unwrap().state, "planned");
            test.clock().advance(Duration::from_hours(2));
            if resumed {
                service(&app).run(run, "test").await.unwrap();
            } else {
                settle(&app).await;
            }
            let ended = service(&app).get(run).await.unwrap();
            assert_eq!(ended.state, "failed");
            assert!(ended.error.unwrap().starts_with("tenancy.relocation_expired"));
            assert_eq!(status(&app, "a").await, "active");
            service(&app).start(Actor::system(), &input, None, false).await.unwrap();
        })
        .await
        .unwrap();
    }
}

/// Hai lần bấm chạy cùng một yêu cầu của khách; lần sau còn đang tính kế hoạch thì lượt của lần đầu đã xong.
#[tokio::test]
async fn a_request_started_twice_runs_once() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        let a = tenant(&app, "a").await;
        let input = split(seeded.north, "a-north");
        let asked = service(&app).request(Actor::system(), &a, input.clone()).await.unwrap().id;
        door.plan.store(true, Ordering::SeqCst);
        let first = async {
            let run = service(&app).start(Actor::system(), &input, Some(asked), false).await;
            let done = service(&app).run(run.unwrap().id, "test").await.unwrap();
            assert_eq!(done.state, "done", "{:?}", done.error);
        };
        let relocations = service(&app);
        let second = relocations.start(Actor::system(), &input, Some(asked), true);
        let (second, ()) = tokio::join!(second, door.meanwhile(first));
        assert_eq!(second.unwrap_err().code(), "tenancy.relocation_in_progress");
        settle(&app).await;
        assert_eq!(service(&app).get(asked).await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Bản cũ để lại hai lượt cùng `planned` cho một khách: cả hai tới cùng.
#[tokio::test]
async fn two_planned_runs_of_an_older_version_both_end() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        let inputs = [split(seeded.north, "a-north"), split(seeded.south, "a-south")];
        let mut runs = Vec::new();
        for input in &inputs {
            sql(&app, "UPDATE kernel_relocations SET state = 'failed'").await;
            runs.push(service(&app).start(Actor::system(), input, None, true).await.unwrap().id);
        }
        sql(&app, "UPDATE kernel_relocations SET state = 'planned'").await;
        for _ in 0..12 {
            settle(&app).await;
            test.clock().advance(Duration::from_mins(6));
        }
        for run in runs {
            let ended = service(&app).get(run).await.unwrap();
            assert_eq!(ended.state, "done", "{:?}", ended.error);
        }
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}

/// Khách bị tạm ngưng đúng lúc lượt đóng băng: lượt không lấy khách, và đi tiếp khi khách mở lại.
#[tokio::test]
async fn a_tenant_suspended_as_the_run_freezes_is_left_alone() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        door.freeze.store(true, Ordering::SeqCst);
        let relocations = service(&app);
        let suspend = door.meanwhile(set(&app, "a", "suspended"));
        let (waits, ()) = tokio::join!(relocations.run(run, "test"), suspend);
        assert_eq!(waits.unwrap_err().code(), "tenancy.relocation_not_active");
        assert_eq!(status(&app, "a").await, "suspended");
        assert_eq!(service(&app).get(run).await.unwrap().state, "planned");
        set(&app, "a", "active").await;
        settle(&app).await;
        assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Nhiều lần lập cùng lúc, trên các cặp khách giao nhau: mỗi vòng đúng một lượt được lập, bên kia nhận câu từ chối thường.
#[tokio::test]
async fn starts_that_share_a_tenant_plan_one_run() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        let apart = split(seeded.north, "a-north").keep_parent(false);
        let run = service(&app).start(Actor::system(), &apart, None, false).await.unwrap().id;
        assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
        settle(&app).await;
        let (a, north) = (id_of(&app, "a").await, id_of(&app, "a-north").await);
        let south = split(seeded.south, "a-south");
        let back = merge(OrgId::from_uuid(a));
        let forth = RelocationInput::new(RelocationKind::Merge, "a", "A test.")
            .into(Some("a-north".to_owned()))
            .under_org(Some(north));
        for (one, two) in [(&south, &south), (&south, &back), (&back, &forth)].repeat(4) {
            let relocations = service(&app);
            let start = |input| relocations.start(Actor::system(), input, None, false);
            let (x, y, z) = tokio::join!(start(one), start(two), start(one));
            let (won, lost): (Vec<_>, Vec<_>) = [x, y, z].into_iter().partition(Result::is_ok);
            assert_eq!(won.len(), 1);
            for refused in lost {
                assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_in_progress");
            }
            sql(&app, "DELETE FROM kernel_relocations WHERE state = 'planned'").await;
            sql(&app, "DELETE FROM kernel_tenants WHERE status = 'provisioning'").await;
        }
    })
    .await
    .unwrap();
}

/// Lập một lượt cho hai khách con trong lúc bước chuyển của lượt gộp khác nhận chúng về khách cha mới: hai bên khoá các dòng khách theo cùng thứ tự.
/// Trigger chỉ mở rộng khe (PostgreSQL); SQLite một bên ghi một lúc nên chỉ kiểm kết quả.
#[tokio::test]
async fn a_start_does_not_deadlock_with_a_merge_taking_the_children() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        settle(&app).await;
        let north = id_of(&app, "a-north").await;
        let one = create(&app, NewTenant::new("one", "1").parent_id(Some(north))).await;
        let two = NewTenant::new("two", "2").parent_id(Some(north));
        let two = create(&app, two.placement(Some("spare".to_owned()))).await;
        assert!(one < two);
        // Đổi tên khách con đầu: dòng của nó nằm sau dòng của khách con thứ hai trong bảng.
        let mut change = TenantChanges::default();
        change.name = Some("1 again".to_owned());
        let admin = app.api::<TenantAdmin>().unwrap();
        admin.update(Actor::system(), one, change, None).await.unwrap();
        settle(&app).await;
        let input = merge(OrgId::from_uuid(id_of(&app, "a").await));
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        for state in ["frozen", "copied", "verified"] {
            assert_eq!(service(&app).step(run, "test").await.unwrap().state, state);
        }
        let postgres =
            app.database().write().get_database_backend() == sea_orm::DbBackend::Postgres;
        if postgres {
            for text in [
                "CREATE FUNCTION slow_path() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN PERFORM pg_sleep(0.3); RETURN NEW; END $$",
                "CREATE TRIGGER slow_path AFTER UPDATE OF path ON kernel_tenants \
                 FOR EACH ROW EXECUTE FUNCTION slow_path()",
            ] {
                app.database().write().execute_unprepared(text).await.unwrap();
            }
        }
        let into = RelocationInput::new(RelocationKind::Merge, "one", "A test.")
            .into(Some("two".to_owned()))
            .under_org(Some(two));
        let relocations = service(&app);
        let start = async {
            if postgres {
                // Chờ tới khi bước chuyển đang giữ dòng đầu tiên.
                let asleep = "SELECT 1 FROM pg_stat_activity WHERE wait_event = 'PgSleep' \
                              AND datname = current_database()";
                let read = autoxide_testkit::all_tenants(app.database());
                for _ in 0..400 {
                    let found: Vec<(i32,)> = read.read().sql(asleep).all().await.unwrap();
                    if !found.is_empty() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
            relocations.start(Actor::system(), &into, None, false).await
        };
        let (switched, started) = tokio::join!(relocations.step(run, "test"), start);
        assert_eq!(switched.unwrap().state, "switched");
        assert_eq!(started.unwrap().state, "planned");
    })
    .await
    .unwrap();
}

#[derive(serde::Serialize)]
pub(super) struct Due;

impl Job for Due {
    const KIND: &'static str = "kernel.due_in_a_test";
}

/// Máy chỉ chạy một job mỗi module một lúc: job của lượt nhường chỗ cho việc tới hạn của chính khách mà nó chờ.
#[tokio::test]
async fn a_run_leaves_its_place_to_the_work_it_waits_for() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated_draining(test, "300").await;
        settle(&app).await;
        door.freeze.store(true, Ordering::SeqCst);
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, true).await.unwrap().id;
        let a = tenant(&app, "a").await;
        let worker = app.modules().worker(1).unwrap();
        let ended = Notify::new();
        let falls_due = async {
            let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
            let queue = JobQueue::new("kernel");
            queue.enqueue(&write, &a, &Due, EnqueueOptions::default()).await.unwrap();
            write.commit().await.unwrap();
        };
        let watch = async {
            door.meanwhile(falls_due).await;
            loop {
                let state = service(&app).get(run).await.unwrap().state;
                if ["done", "failed"].contains(&state.as_str()) {
                    break ended.notify_one();
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        };
        tokio::join!(worker.run(ended.notified(), std::future::ready(())), watch);
        let row = service(&app).get(run).await.unwrap();
        assert_eq!(row.state, "done", "{:?}", row.error);
    })
    .await
    .unwrap();
}

/// Bên treo quá hạn lease tỉnh lại khi bên khác đã chạy lượt tới xong: không ghi lỗi lên lượt đã xong.
#[tokio::test]
async fn a_stale_party_writes_nothing_on_a_finished_run() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        settle(&app).await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        door.freeze.store(true, Ordering::SeqCst);
        let relocations = service(&app);
        let other = async {
            test.clock().advance(Duration::from_mins(3));
            let done = service(&app).run(run, "two").await.unwrap();
            assert_eq!(done.state, "done", "{:?}", done.error);
        };
        let (_stale, ()) = tokio::join!(relocations.run(run, "one"), door.meanwhile(other));
        let ended = service(&app).get(run).await.unwrap();
        assert_eq!((ended.state.as_str(), ended.error), ("done", None));
        assert_eq!(status(&app, "a").await, "active");
        assert_eq!(status(&app, "a-north").await, "active");
    })
    .await
    .unwrap();
}

/// Dòng của khách khác ở đích cản lượt tách: gỡ nó rồi thì nhánh tách lại được, cùng slug.
#[tokio::test]
async fn a_split_stopped_by_a_row_at_the_target_starts_again() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        let new = NewTenant::new("c", "C").placement(Some("spare".to_owned()));
        let c = create(&app, new).await;
        settle(&app).await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service(&app).step(run, "test").await.unwrap().state, "frozen");
        let read = autoxide_testkit::all_tenants(app.database());
        let ids: Vec<(Uuid,)> =
            read.read().sql("SELECT id FROM shop_items WHERE name = 'teapot'").all().await.unwrap();
        let spare = tenant(&app, "c").await.database().clone();
        let row = vec![ids[0].0.into(), c.into(), "x".into()];
        insert(&spare, "shop_items", &["id", "tenant_id", "name"], row).await;
        let failed = service(&app).run(run, "test").await.unwrap();
        assert_eq!(failed.state, "failed");
        assert!(failed.error.unwrap().starts_with("tenancy.relocation_rows_refused"));
        assert_eq!(status(&app, "a").await, "active");
        let delete = Query::delete()
            .from_table(Alias::new("shop_items"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(c))
            .to_owned();
        spare.write().execute(&delete).await.unwrap();
        settle(&app).await;
        let again = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service(&app).run(again, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Lượt gộp: một trong hai khách bị tạm ngưng đúng lúc đóng băng thì không khách nào bị giữ.
#[tokio::test]
async fn a_merge_freezes_both_tenants_or_none() {
    for (slug, other) in [("a", "a-north"), ("a-north", "a")] {
        TestDatabase::run(async |test| {
            let (app, door, seeded) = gated(test).await;
            app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
            settle(&app).await;
            let input = merge(OrgId::from_uuid(id_of(&app, "a").await));
            let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
            door.freeze.store(true, Ordering::SeqCst);
            let relocations = service(&app);
            let suspend = door.meanwhile(set(&app, slug, "suspended"));
            let (waits, ()) = tokio::join!(relocations.run(run, "test"), suspend);
            assert_eq!(waits.unwrap_err().code(), "tenancy.relocation_not_active");
            assert_eq!(status(&app, slug).await, "suspended");
            assert_eq!(status(&app, other).await, "active");
        })
        .await
        .unwrap();
    }
}

/// Lượt chờ một module rồi hết hạn: nhân sự nền tảng thấy lý do, khách thấy câu chung, như lúc còn chờ.
#[tokio::test]
async fn an_expired_run_keeps_internal_errors_from_the_tenant() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        let a = tenant(&app, "a").await;
        door.fail.store(true, Ordering::SeqCst);
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, true).await.unwrap().id;
        for state in ["planned", "failed"] {
            settle(&app).await;
            let seen = service(&app).get(run).await.unwrap();
            assert_eq!(seen.state, state);
            assert!(seen.error.unwrap().contains("gate_ledger"));
            let own = service(&app).get_own(&a, run).await.unwrap().error.unwrap();
            assert!(!own.contains("gate_ledger"), "{own}");
            test.clock().advance(Duration::from_hours(25));
        }
    })
    .await
    .unwrap();
}

/// Khách bị xoá hẳn khi lượt của nó còn chờ: lượt dừng, không ghi gì vào chỗ đã dọn.
#[tokio::test]
async fn a_run_of_an_erased_tenant_writes_nothing_there() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        settle(&app).await;
        let a = tenant(&app, "a").await.id();
        door.fail.store(true, Ordering::SeqCst);
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, true).await.unwrap().id;
        settle(&app).await;
        set(&app, "a", "suspended").await;
        app.api::<TenantAdmin>().unwrap().erase(Actor::system(), "a", "closing").await.unwrap();
        settle(&app).await;
        test.clock().advance(Duration::from_mins(6));
        settle(&app).await;
        assert_eq!(service(&app).get(run).await.unwrap().state, "failed");
        assert_eq!(count(app.database(), "kernel_events", a).await, 0);
    })
    .await
    .unwrap();
}

/// Job xem lại sau một ngày gặp lượt mà bên khác còn đang chạy: hoãn, không thành job hỏng.
#[tokio::test]
async fn the_later_job_waits_for_the_party_that_runs() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        settle(&app).await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service(&app).step(run, "one").await.unwrap().state, "frozen");
        test.clock().advance(Duration::from_hours(25));
        for _ in 0..12 {
            let until = autoxide_kernel::time::Timestamp::now() + Duration::from_mins(2);
            let holds = Query::update()
                .table(Alias::new("kernel_relocations"))
                .value(Alias::new("runner"), "one")
                .value(Alias::new("runner_until"), until)
                .to_owned();
            app.database().write().execute(&holds).await.unwrap();
            settle(&app).await;
            test.clock().advance(Duration::from_mins(20));
        }
        assert_eq!(service(&app).get(run).await.unwrap().state, "frozen");
        settle(&app).await;
        assert_eq!(service(&app).get(run).await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Việc của module trước lúc đóng băng mất hơn một ngày: lượt không hết hạn vì chính việc đó.
#[tokio::test]
async fn work_that_takes_more_than_a_day_does_not_end_the_run() {
    TestDatabase::run(async |test| {
        let (app, door, seeded) = gated(test).await;
        settle(&app).await;
        let input = split(seeded.north, "a-north");
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        door.work.store(true, Ordering::SeqCst);
        door.freeze.store(true, Ordering::SeqCst);
        let relocations = service(&app);
        let day = async { test.clock().advance(Duration::from_hours(25)) };
        let (done, ()) = tokio::join!(relocations.run(run, "one"), door.meanwhile(day));
        let done = done.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}
