//! Job dọn thùng rác không bỏ đói khách nào: khách có rất nhiều dòng, xoá được hay không, không giữ chỗ của khách đứng sau. Chạy
//! trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// Xoá vĩnh viễn, trừ ở khách `stuck` thì lần nào cũng hỏng (nơi lưu file của khách đó không trả lời).
#[derive(Clone, Default)]
struct Bins {
    refused: Arc<AtomicUsize>,
}

#[autoxide_kernel::async_trait]
impl Purge for Bins {
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error> {
        if tenant.slug() == "stuck" {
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
        write.commit().await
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
    let papers: Vec<Paper> = (first..first + count)
        .map(|id| Paper {
            id: Uuid::from_u128(id),
            tenant_id: TenantKey::new(tenant.id()),
            deleted_at: Some(Timestamp::now() - Duration::from_days(31)),
            deleted_by: None,
        })
        .collect();
    let write = tenant.db().begin_write().await.unwrap();
    for papers in papers.chunks(1000) {
        write.insert_many(papers.to_vec()).exec().await.unwrap();
    }
    write.commit().await.unwrap();
}

#[tokio::test]
async fn khach_nhieu_dong_khong_giu_cho_cua_khach_dung_sau() {
    TestDatabase::run(async |test| {
        let bins = Bins::default();
        let builder = TestApp::builder(test).module(bins.clone());
        let app = builder.tenant("stuck").tenant("busy").tenant("small").build().await.unwrap();
        autoxide_testkit::register_tenant_tables(&["kernel_t_paper"]);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write.sql(DDL).execute().await.unwrap();
        write.commit().await.unwrap();
        // Đọc theo id: dòng của khách hỏng và khách đông đứng trước dòng của khách nhỏ.
        for (slug, first, count) in
            [("stuck", 1, 10_500), ("busy", 20_000, 1_200), ("small", 50_000, 2)]
        {
            throw_away(&app.tenant(slug).await.unwrap(), first, count).await;
        }
        app.run_jobs().await.unwrap();
        for (slug, expected) in [("stuck", 10_500), ("busy", 0), ("small", 0)] {
            let tenant = app.tenant(slug).await.unwrap();
            let left = tenant.db().read_latest().find::<Paper>().with_deleted().count().await;
            assert_eq!(left.unwrap(), expected, "{slug}");
        }
        // Khách hỏng mãi thì thôi hỏi trong lượt này.
        assert_eq!(bins.refused.load(Ordering::SeqCst), 3);
    })
    .await
    .unwrap();
}
