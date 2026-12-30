//! Job dọn thùng rác không bỏ đói khách nào: khách có rất nhiều dòng, xoá được hay không, không giữ chỗ của khách đứng sau;
//! và trong một khách, dòng xoá không được không giữ mãi các dòng khác. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::trash::{Purge, Trash};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{HelperTable, Migration, Plan, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

const PURGE: &str = "bins.purge_trash";
const REASON: CrossTenant = CrossTenant::new("bins.purge_trash", "Empties the trash.");

#[derive(Record, Debug, Clone)]
#[record(table = "kernel_t_paper", scope = tenant, soft_delete)]
struct Paper {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

// Record trong test của kernel chỉ được mang tên bảng `kernel_…`, nên bảng tạo tay chứ không bằng migration của module.
const DDL: &str = "CREATE TABLE kernel_t_paper (id uuid NOT NULL, tenant_id uuid NOT NULL, \
     deleted_at timestamptz NULL, deleted_by uuid NULL, PRIMARY KEY (tenant_id, id))";

struct Tables;

impl Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_jobs"
    }

    fn up(&self, plan: &mut Plan) {
        helper_tables(plan, "bins", &[HelperTable::Jobs]);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::migration::drop_helper_tables(plan, "bins", &[HelperTable::Jobs]);
    }
}

/// Ở khách `leaky` thì xoá dòng xong mới báo lỗi, như module `files` khi nơi lưu không trả lời.
/// Xoá vĩnh viễn, trừ ở khách `stuck` thì lần nào cũng hỏng (nơi lưu file của khách đó không trả lời), và trừ lần gọi có
/// một dòng `broken`: cả lần gọi hỏng, không dòng nào được xoá.
#[derive(Clone, Default)]
struct Bins {
    refused: Arc<AtomicUsize>,
    broken: Arc<HashSet<Uuid>>,
    /// Mọi dòng từng được đưa cho module.
    offered: Arc<Mutex<HashSet<Uuid>>>,
}

impl Bins {
    fn breaking_on(ids: impl IntoIterator<Item = u128>) -> Self {
        let broken = ids.into_iter().map(Uuid::from_u128).collect();
        Bins { broken: Arc::new(broken), ..Bins::default() }
    }
}

#[autoxide_kernel::async_trait]
impl Purge for Bins {
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error> {
        self.offered.lock().unwrap().extend(ids);
        if tenant.slug() == "stuck" || ids.iter().any(|id| self.broken.contains(id)) {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return Err(Error::unavailable("bins.storage_down", "The storage does not answer."));
        }
        let write = tenant.db().begin_write().await?;
        write
            .purge::<Paper>()
            .filter(Paper::ID.is_in(ids.iter().copied()))
            .filter(Paper::DELETED_AT.lt(Some(trashed_before)))
            .exec()
            .await?;
        write.commit().await?;
        if tenant.slug() == "leaky" {
            self.refused.fetch_add(1, Ordering::SeqCst);
            return Err(Error::unavailable("bins.storage_down", "The storage does not answer."));
        }
        Ok(())
    }
}

impl Module for Bins {
    fn manifest(&self) -> Manifest {
        Manifest::new("bins", "")
            .migrations(|| vec![Box::new(Tables)])
            .cross_tenant([REASON])
            .schedules([Trash::schedule(PURGE)])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let trash = context.kernel::<Trash>()?;
        context.job(trash.purge_job::<Paper>(PURGE, REASON, Arc::new(self.clone())))
    }
}

/// `count` dòng của `tenant` xoá từ 31 ngày trước, id bắt đầu từ `first`.
async fn throw_away(tenant: &TenantContext, first: u128, count: u128) {
    put(tenant, first, count, Some(Timestamp::now() - Duration::from_days(31))).await;
}

/// `count` dòng của `tenant` xoá lúc `deleted_at` (`None`: đang sống), id bắt đầu từ `first`.
async fn put(tenant: &TenantContext, first: u128, count: u128, deleted_at: Option<Timestamp>) {
    let papers: Vec<Paper> = (first..first + count)
        .map(|id| Paper {
            id: Uuid::from_u128(id),
            tenant_id: TenantKey::new(tenant.id()),
            deleted_at,
            deleted_by: None,
        })
        .collect();
    let write = tenant.db().begin_write().await.unwrap();
    for papers in papers.chunks(1000) {
        write.insert_many(papers.to_vec()).exec().await.unwrap();
    }
    write.commit().await.unwrap();
}

/// App có module `bins` và bảng của nó.
async fn app_with(test: &TestDatabase, bins: &Bins, tenants: &[&'static str]) -> TestApp {
    let mut builder = TestApp::builder(test).module(bins.clone());
    for tenant in tenants {
        builder = builder.tenant(tenant);
    }
    let app = builder.build().await.unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_paper"]);
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write.sql(DDL).execute().await.unwrap();
    write.commit().await.unwrap();
    app
}

/// ID còn lại của khách `slug`, theo thứ tự.
async fn left(app: &TestApp, slug: &str) -> Vec<u128> {
    let tenant = app.tenant(slug).await.unwrap();
    let rows = tenant.db().read_latest().find::<Paper>().with_deleted().all().await.unwrap();
    let mut ids: Vec<u128> = rows.iter().map(|row| row.id.as_u128()).collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn khach_nhieu_dong_khong_giu_cho_cua_khach_dung_sau() {
    TestDatabase::run(async |test| {
        let bins = Bins::default();
        let app = app_with(test, &bins, &["stuck", "busy", "small"]).await;
        // Đọc theo id: dòng của khách hỏng và khách đông đứng trước dòng của khách nhỏ.
        for (slug, first, count) in
            [("stuck", 1, 10_500), ("busy", 20_000, 1_200), ("small", 50_000, 2)]
        {
            throw_away(&app.tenant(slug).await.unwrap(), first, count).await;
        }
        app.run_jobs().await.unwrap();
        for (slug, expected) in [("stuck", 10_500), ("busy", 0), ("small", 0)] {
            assert_eq!(left(&app, slug).await.len(), expected, "{slug}");
        }
        // Khách hỏng mãi thì thôi hỏi trong lượt này: 3 lô đầu, rồi nhiều nhất 20 lần mỗi phía của một dòng ngẫu nhiên.
        let refused = bins.refused.load(Ordering::SeqCst);
        assert!((3..=43).contains(&refused), "{refused}");
    })
    .await
    .unwrap();
}

/// Một dòng xoá không được chỉ giữ chính nó: mọi dòng quá hạn khác của khách đi ngay trong lượt đó, kể cả dòng cùng lô. Dòng
/// chưa tới hạn và dòng đang sống nằm xen giữa thì không bao giờ được đưa cho module.
#[tokio::test]
async fn dong_hong_khong_giu_dong_cung_lo() {
    TestDatabase::run(async |test| {
        let bins = Bins::breaking_on([250]);
        let app = app_with(test, &bins, &["mixed"]).await;
        let mixed = app.tenant("mixed").await.unwrap();
        throw_away(&mixed, 1, 300).await;
        put(&mixed, 301, 5, Some(Timestamp::now() - Duration::from_days(29))).await;
        put(&mixed, 306, 5, None).await;
        throw_away(&mixed, 311, 700).await;
        app.run_jobs().await.unwrap();
        let mixed = left(&app, "mixed").await;
        let expected: Vec<u128> = [250].into_iter().chain(301..=310).collect();
        assert!(mixed == expected, "{} rows left: {:?}…", mixed.len(), mixed.get(..12));
        let offered = bins.offered.lock().unwrap();
        assert!((301..=310).all(|id| !offered.contains(&Uuid::from_u128(id))));
    })
    .await
    .unwrap();
}

/// Các lô đầu của một khách lần nào cũng hỏng: dòng đứng sau, và dòng lẻ nằm giữa các dòng hỏng, vẫn được dọn sau một số lượt;
/// khách khác được dọn ngay lượt đầu. Mỗi lượt bắt đầu ở dòng mới nhất hay một dòng ngẫu nhiên nên số lượt không cố định; trần 300 lượt để
/// test không đỏ vì xui (mỗi lượt trúng với xác suất cỡ 1/10).
#[tokio::test]
async fn lo_dau_hong_mai_khong_giu_dong_dung_sau() {
    TestDatabase::run(async |test| {
        let good_among_broken = 10_030;
        let broken = (1..=2_000).chain((10_001..=10_060).filter(|id| *id != good_among_broken));
        let bins = Bins::breaking_on(broken);
        let app = app_with(test, &bins, &["front", "dense", "small"]).await;
        throw_away(&app.tenant("front").await.unwrap(), 1, 2_600).await;
        throw_away(&app.tenant("dense").await.unwrap(), 10_001, 60).await;
        throw_away(&app.tenant("small").await.unwrap(), 50_000, 2).await;
        app.run_jobs().await.unwrap();
        assert_eq!(left(&app, "small").await, Vec::<u128>::new());
        for _ in 0..300 {
            let done =
                left(&app, "front").await.len() == 2_000 && left(&app, "dense").await.len() == 59;
            if done {
                break;
            }
            app.clock().advance(Duration::from_days(1));
            app.run_jobs().await.unwrap();
        }
        let front = left(&app, "front").await;
        assert_eq!((front.len(), front.last()), (2_000, Some(&2_000)));
        let dense = left(&app, "dense").await;
        assert_eq!((dense.len(), dense.contains(&good_among_broken)), (59, false));
    })
    .await
    .unwrap();
}

/// Module xoá dòng rồi mới báo lỗi (nơi lưu file không trả lời): không dòng nào chặn đường, nên một lượt chỉ gọi thêm một lần
/// sau 3 lô hỏng, không gọi dồn vào nơi đang hỏng.
#[tokio::test]
async fn dong_da_di_ma_van_bao_loi_thi_khong_goi_don() {
    TestDatabase::run(async |test| {
        let bins = Bins::default();
        let app = app_with(test, &bins, &["leaky"]).await;
        throw_away(&app.tenant("leaky").await.unwrap(), 1, 5_000).await;
        app.run_jobs().await.unwrap();
        assert_eq!(bins.refused.load(Ordering::SeqCst), 4);
    })
    .await
    .unwrap();
}

/// Hai khách có dòng trùng id nằm đúng ranh giới hai lô đọc: dòng của khách đứng sau không bị nhảy qua.
#[tokio::test]
async fn dong_trung_id_giua_hai_khach_o_ranh_gioi_lo_khong_bi_bo() {
    TestDatabase::run(async |test| {
        // `one` giữ 499 dòng hỏng đứng đầu, nên lô đầu luôn hết ở dòng 1000 đầu tiên trong ba dòng trùng id.
        let bins = Bins::breaking_on(1..=499);
        let app = app_with(test, &bins, &["one", "two", "three", "four"]).await;
        throw_away(&app.tenant("one").await.unwrap(), 1, 499).await;
        for slug in ["two", "three", "four"] {
            throw_away(&app.tenant(slug).await.unwrap(), 1_000, 1).await;
        }
        app.run_jobs().await.unwrap();
        for slug in ["two", "three", "four"] {
            assert_eq!(left(&app, slug).await, Vec::<u128>::new(), "{slug}");
        }
    })
    .await
    .unwrap();
}
