//! `TestApp::split_tenant` / `merge_tenant`: việc tới hạn SAU lúc test kit rút hàng đợi lần đầu (job hẹn giờ tới giờ trong
//! lúc máy chậm) vẫn được chạy trước lượt, không để lượt hết giờ; và không event nào của khách nguồn bị hoãn lại.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, Plan};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext};
use std::sync::{Arc, Mutex};

const KIND: &str = "late.ping";
const HELPERS: &[HelperTable] = &[HelperTable::Jobs];

#[derive(serde::Serialize)]
struct Ping {}

impl Job for Ping {
    const KIND: &'static str = KIND;
}

struct CreateLate;

impl autoxide_kernel::migration::Migration for CreateLate {
    fn name(&self) -> &'static str {
        "m0001_late"
    }

    fn up(&self, plan: &mut Plan) {
        autoxide_kernel::migration::helper_tables(plan, "late", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        autoxide_kernel::migration::drop_helper_tables(plan, "late", HELPERS);
    }
}

#[derive(Default)]
struct Shared {
    /// Khách nhận job lúc module được hỏi lần kế.
    arm: Mutex<Option<TenantContext>>,
    ran: Mutex<Vec<Uuid>>,
}

/// Kế hoạch hỏi module sau khi test kit đã rút hàng đợi và trước khi lượt chạy: đúng chỗ để một job tới hạn muộn.
#[async_trait::async_trait]
impl RelocationCheck for Shared {
    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        let armed = self.arm.lock().unwrap().take();
        if let Some(tenant) = armed {
            let write = tenant.db().begin_write().await?;
            JobQueue::new("late")
                .enqueue(&write, &tenant, &Ping {}, EnqueueOptions::default())
                .await?;
            write.commit().await?;
        }
        Ok(Vec::new())
    }
}

struct Ran(Arc<Shared>);

#[async_trait::async_trait]
impl JobHandler for Ran {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.ran.lock().unwrap().push(job.tenant.as_ref().unwrap().id().as_uuid());
        Ok(())
    }
}

struct Late(Arc<Shared>);

impl Module for Late {
    fn manifest(&self) -> Manifest {
        Manifest::new("late", "")
            .migrations(|| vec![Box::new(CreateLate)])
            .relocation(Relocation::new().stay_jobs(&[KIND]))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.job(JobRegistration::new(KIND, Arc::new(Ran(self.0.clone()))))?;
        context.contribute::<dyn RelocationCheck>(self.0.clone())
    }
}

/// Event của khách chưa giao, kể cả event đang bị hoãn.
async fn undelivered(tenant: &TenantContext) -> usize {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("delivered_at")).is_null())
        .to_owned();
    tenant.database().write().query_all(&select).await.unwrap().len()
}

#[tokio::test]
async fn work_that_falls_due_after_the_drain_of_the_test_kit_still_runs() {
    TestDatabase::run(async |test| {
        let shared = Arc::new(Shared::default());
        let app =
            app_built(TestApp::builder(test).module(Late(shared.clone())), Shop::default()).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let root = OrgId::from_uuid(a.id().as_uuid());

        *shared.arm.lock().unwrap() = Some(a.clone());
        let north = app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        assert_eq!(*shared.ran.lock().unwrap(), [a.id().as_uuid()]);

        assert_eq!(undelivered(&a).await, 0, "split");

        *shared.arm.lock().unwrap() = Some(north.clone());
        app.merge_tenant("a-north", "a", root).await.unwrap();
        assert_eq!(*shared.ran.lock().unwrap(), [a.id().as_uuid(), north.id().as_uuid()]);
    })
    .await
    .unwrap();
}
