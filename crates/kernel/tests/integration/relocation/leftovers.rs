//! Lượt tách kết thúc trước lúc chuyển mà đích đang hỏng: khách phục vụ lại ngay, dòng đã chép còn ở đích và được đánh dấu.
//! Huỷ lượt đó lần nữa thì chúng bị xoá — trừ khi nhánh đã thành khách, dòng ở đó là của khách. Chạy trên cả SQLite và
//! Postgres.

use super::*;
use autoxide_kernel::unstable::tenancy::{TenantMoves, TenantRelocation};
use std::sync::Arc;

struct Site {
    app: TestApp,
    spare: Database,
    service: Arc<TenantRelocations>,
    seeded: Seeded,
    north: TenantId,
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

/// Làm mọi câu `write` (`DELETE ON shop_items`…) ở `database` hỏng (`on`), hay thôi.
pub(super) async fn stuck(database: &Database, write: &str, on: bool) {
    let postgres = database.write().get_database_backend() == sea_orm::DbBackend::Postgres;
    let table = write.rsplit(' ').next().unwrap();
    let statements = match (postgres, on) {
        (true, true) => vec![
            "CREATE FUNCTION stuck() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'stuck'; END $$"
                .to_owned(),
            format!("CREATE TRIGGER stuck BEFORE {write} FOR EACH ROW EXECUTE FUNCTION stuck()"),
        ],
        (true, false) => {
            vec![format!("DROP TRIGGER stuck ON {table}"), "DROP FUNCTION stuck()".to_owned()]
        }
        (false, true) => {
            vec![format!(
                "CREATE TRIGGER stuck BEFORE {write} BEGIN SELECT RAISE(ABORT, 'stuck'); END"
            )]
        }
        (false, false) => vec!["DROP TRIGGER stuck".to_owned()],
    };
    for sql in statements {
        database.write().execute_unprepared(&sql).await.unwrap();
    }
}

/// Lượt tách `north` sang `spare` đã chép rồi bị huỷ lúc đích hỏng: không xoá được gì ở đó.
async fn left(test: &TestDatabase) -> (Site, TenantRelocation) {
    let app = app_built(TestApp::builder(test).placement("third"), Shop::default()).await;
    let seeded = seed(&app).await;
    let spare = move_taken::spare(&app, &seeded).await;
    deliver(&app).await;
    let service = app.api::<TenantRelocations>().unwrap();
    let north = TenantId::from_uuid(seeded.north.as_uuid());
    // Theo yêu cầu của khách `a`: khách đọc lại được lượt.
    let a = tenant(&app, "a").await;
    let run = service.request(Actor::system(), &a, split(seeded.north)).await.unwrap().id;
    service.start(Actor::system(), &split(seeded.north), Some(run), false).await.unwrap();
    while service.step(run, "test").await.unwrap().state != "copied" {}
    stuck(&spare, "DELETE ON shop_items", true).await;
    let ended = service.cancel(Actor::system(), run).await.unwrap();
    // Đích còn hỏng: báo lỗi, dấu còn nguyên.
    service.cancel(Actor::system(), run).await.unwrap_err();
    stuck(&spare, "DELETE ON shop_items", false).await;
    deliver(&app).await;
    assert_eq!(ended.state, "failed");
    assert_eq!(count(&spare, "shop_items", north).await, 2);
    assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    let site = Site { app, spare, service, seeded, north };
    assert!(site.marked(run).await);
    (site, ended)
}

impl Site {
    /// Lượt `run` còn nói rằng nó để lại dòng ở đích.
    async fn marked(&self, run: Uuid) -> bool {
        let error = self.service.get(run).await.unwrap().error.unwrap();
        assert!(error.starts_with("tenancy.relocation_cancelled"), "{error}");
        error.contains("may remain at the target placement")
    }

    async fn split_again(&self, placement: &str) {
        let mut input = split(self.seeded.north);
        input.placement = Some(placement.to_owned());
        let again = self.service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(self.service.run(again, "test").await.unwrap().state, "done");
        deliver(&self.app).await;
    }
}

#[tokio::test]
async fn huy_lan_nua_thi_xoa_phan_sot_va_khach_nguon_doi_toi_do_duoc() {
    TestDatabase::run(async |test| {
        let (site, run) = left(test).await;
        let moves = site.app.api::<TenantMoves>().unwrap();
        // Khách nguồn còn giữ các dòng đó: dời nó tới đây bị chặn, lý do nêu đúng lượt và cách dọn.
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        let blocker = plan
            .blocking
            .iter()
            .find(|blocker| blocker.code == "tenant_move_rows_left")
            .unwrap_or_else(|| panic!("{plan:?}"));
        assert!(blocker.message.contains(&run.id.to_string()), "{blocker:?}");
        assert!(plan.blocking.iter().all(|blocker| blocker.code != "tenant_move_rows_refused"));

        let cleaned = site.service.cancel(Actor::system(), run.id).await.unwrap();
        assert_eq!(cleaned.state, "failed");
        assert!(!site.marked(run.id).await);
        assert_eq!(dump(&site.spare, site.north).await, Vec::<String>::new());
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(plan.ready, "{:?}", plan.blocking);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_da_tach_lai_vao_do_thi_huy_luot_cu_khong_xoa_gi() {
    TestDatabase::run(async |test| {
        let (site, run) = left(test).await;
        // Đang tách lại: dòng ở đích là của lượt mới.
        let input = split(site.seeded.north);
        let again = site.service.start(Actor::system(), &input, None, false).await.unwrap().id;
        while site.service.step(again, "test").await.unwrap().state != "verified" {}
        let before = dump(&site.spare, site.north).await;
        let busy = site.service.cancel(Actor::system(), run.id).await.unwrap_err();
        assert_eq!(busy.code(), "tenancy.relocation_in_progress");
        assert_eq!(dump(&site.spare, site.north).await, before);
        assert_eq!(site.service.run(again, "test").await.unwrap().state, "done");
        deliver(&site.app).await;
        assert!(!site.marked(run.id).await, "the new copy replaced it");
        let before = dump(&site.spare, site.north).await;
        site.service.cancel(Actor::system(), run.id).await.unwrap();
        assert_eq!(dump(&site.spare, site.north).await, before);
        assert_eq!(tenant(&site.app, "a-north").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_da_tach_sang_noi_khac_thi_don_bang_purge_copy() {
    TestDatabase::run(async |test| {
        let (site, run) = left(test).await;
        site.split_again("third").await;
        let refused = site.service.cancel(Actor::system(), run.id).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_left_copy");
        assert!(refused.message().contains("purge-copy a-north --placement spare"), "{refused:?}");
        assert_eq!(count(&site.spare, "shop_items", site.north).await, 2);
        let third = tenant(&site.app, "a-north").await.database().clone();
        let live = dump(&third, site.north).await;
        site.app.api::<TenantMoves>().unwrap().purge("a-north", "spare").await.unwrap();
        assert_eq!(dump(&site.spare, site.north).await, Vec::<String>::new());
        assert_eq!(dump(&third, site.north).await, live);
        assert!(!site.marked(run.id).await);
    })
    .await
    .unwrap();
}

/// Khách xem yêu cầu của mình: chỉ thấy vì sao lượt dừng, không thấy tên placement hay lỗi của database.
#[tokio::test]
async fn khach_khong_thay_phan_sot() {
    TestDatabase::run(async |test| {
        let (site, run) = left(test).await;
        let path = format!("/api/v1/kernel/tenant/relocation-requests/{}", run.id);
        let seen = site.app.get(&path).token("token-a").send().await.unwrap();
        assert_eq!(seen.status_code().as_u16(), 200, "{}", seen.text());
        let error = seen.json()["data"]["error"].as_str().unwrap().to_owned();
        assert!(error.starts_with("tenancy.relocation_cancelled: "), "{error}");
        assert!(!error.contains("remain") && !error.contains("stuck"), "{error}");
    })
    .await
    .unwrap();
}
