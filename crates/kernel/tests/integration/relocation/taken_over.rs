//! Một bên bị treo tới mất lease giữa lúc xoá hay chép ở đích, bên khác đã nhận lượt: bên cũ tỉnh lại không được commit
//! gì nữa — dòng ở đích có thể đang là của khách đang phục vụ. Và lời từ chối ở bước chuyển kết thúc lượt. Chạy trên cả
//! SQLite và Postgres.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::tenancy::{
    RelocateTable, RelocationContext, RelocationSwitch, SwitchHook, TableReport, TenantMoves,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
        assert_eq!(moves.get("a", moving.id).await.unwrap().state, "copying");
    })
    .await
    .unwrap();
}

/// Module có một bảng tự chép (`custom`), dừng giữa hai lô; và một hook chuyển từ chối khi được bảo.
#[derive(Default)]
struct Tags {
    pause: AtomicBool,
    entered: Notify,
    go: Notify,
    refuse: AtomicBool,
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
            if batch == 1 && self.0.pause.swap(false, Ordering::SeqCst) {
                self.0.entered.notify_one();
                self.0.go.notified().await;
            }
            let target = context.begin_target().await?;
            target
                .sql("INSERT INTO tags_rows (tenant_id, id) VALUES (:t, :id)")
                .bind("t", context.target_tenant().as_uuid())
                .bind("id", Uuid::now_v7())
                .execute()
                .await?;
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

struct Tagging(Arc<Tags>);

impl Module for Tagging {
    fn manifest(&self) -> Manifest {
        let rows = Arc::new(TagRows(self.0.clone()));
        Manifest::new("tags", "")
            .migrations(|| vec![Box::new(CreateTags)])
            .relocation(Relocation::new().custom("tags_rows", rows))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn SwitchHook>(self.0.clone())
    }
}

#[tokio::test]
async fn ben_chep_mat_luot_khong_ghi_them_lo_nao() {
    TestDatabase::run(async |test| {
        let tags = Arc::<Tags>::default();
        let builder = TestApp::builder(test).module(Tagging(tags.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        let spare = move_taken::spare(&app, &seeded).await;
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let service = app.api::<TenantRelocations>().unwrap();
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "frozen" {}
        tags.pause.store(true, Ordering::SeqCst);
        let (stale, cancelled) = tokio::join!(service.step(run, "stale"), async {
            tags.entered.notified().await;
            let past = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(5);
            let lapsed = Query::update()
                .table(Alias::new("kernel_relocations"))
                .value(Alias::new("runner_until"), past)
                .and_where(Expr::col(Alias::new("id")).eq(run))
                .to_owned();
            app.database().write().execute(&lapsed).await.unwrap();
            let cancelled = service.cancel(Actor::system(), run).await;
            tags.go.notify_one();
            cancelled
        });
        assert_eq!(stale.unwrap_err().code(), "tenancy.relocation_in_progress");
        assert_eq!(cancelled.unwrap().state, "failed");
        let north = TenantId::from_uuid(seeded.north.as_uuid());
        assert_eq!(count(&spare, "tags_rows", north).await, 0);
        assert_eq!(dump(&spare, north).await, Vec::<String>::new());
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
