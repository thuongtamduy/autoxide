//! Splitting and merging tenants in a test, the way the server does it, so that a module checks what its
//! `Manifest::relocation` does to its own rows.

use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};

use super::{TestApp, TestAppError, fail};

/// Rounds of delivering events and running due jobs before a run: more means work that keeps creating work.
const ROUNDS: usize = 50;

impl TestApp {
    /// Splits the branch of unit `org` off tenant `tenant` (slug) into a new tenant `slug` on `placement` (declared with
    /// [`TestAppBuilder::placement`](super::TestAppBuilder::placement)), from the plan to the clean-up, and returns the
    /// new tenant (its id is the id of the unit). Events are delivered and due jobs run first, and once more right
    /// before the run, as a split waits for them.
    ///
    /// No worker runs during the run itself. A job or retry scheduled for a time that comes while the run is prepared or
    /// drains its queues is never picked up, and the run fails with `tenancy.relocation_drain_timeout`. Make such jobs
    /// run before calling this (set their `run_at` to now, or advance the test clock past it).
    ///
    /// A plan that is not ready is an error that lists what blocks it and every conflict.
    ///
    /// ```no_run
    /// # async fn example(
    /// #     app: &autoxide_testkit::TestApp,
    /// #     north: autoxide_kernel::tenancy::OrgId,
    /// #     root: autoxide_kernel::tenancy::OrgId,
    /// # ) -> Result<(), autoxide_testkit::TestAppError> {
    /// // `TestApp::builder(test).module(…).tenant("acme").placement("spare")`, units and rows seeded in `acme`.
    /// let north = app.split_tenant("acme", north, "acme-north", "spare").await?;
    /// // … every row of the branch is in `north.db()`, none is left in `acme` …
    /// let acme = app.merge_tenant("acme-north", "acme", root).await?;
    /// // … and back in `acme.db()`.
    /// # let _ = (north, acme);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn split_tenant(
        &self,
        tenant: &str,
        org: OrgId,
        slug: &str,
        placement: &str,
    ) -> Result<TenantContext, TestAppError> {
        let input = RelocationInput::new(RelocationKind::Split, tenant, "A test splits a branch.")
            .org_id(Some(org.as_uuid()))
            .slug(Some(slug.to_owned()))
            .name(Some(slug.to_owned()))
            .placement(Some(placement.to_owned()));
        self.relocate("split_tenant", &input).await?;
        self.reread(slug).await
    }

    /// Merges tenant `tenant` (slug) into tenant `into` under its unit `under` and returns the receiving tenant, like
    /// [`split_tenant`](Self::split_tenant), with the same limit on scheduled jobs. The two tenants must be on different
    /// databases.
    pub async fn merge_tenant(
        &self,
        tenant: &str,
        into: &str,
        under: OrgId,
    ) -> Result<TenantContext, TestAppError> {
        let input = RelocationInput::new(RelocationKind::Merge, tenant, "A test merges a tenant.")
            .into(Some(into.to_owned()))
            .under_org(Some(under.as_uuid()));
        self.relocate("merge_tenant", &input).await?;
        self.reread(into).await
    }

    async fn relocate(&self, step: &str, input: &RelocationInput) -> Result<(), TestAppError> {
        self.skip_relocation_wait()?;
        let service = self
            .api::<TenantRelocations>()
            .ok_or_else(|| fail(step, "the kernel has no relocation service"))?;
        self.settle(step).await?;
        let plan = service.plan(input, Language::En).await.map_err(|e| fail(step, e))?;
        if !plan.ready {
            let blocking = plan.blocking.iter().map(|why| format!("{}: {}", why.code, why.message));
            let conflicts = plan
                .conflicts
                .iter()
                .map(|found| format!("{} ({}): {}", found.table, found.code, found.message));
            let reasons: Vec<String> = blocking.chain(conflicts).collect();
            return Err(fail(step, format!("the plan is not ready: {}", reasons.join("; "))));
        }
        let started =
            service.start(Actor::system(), input, None, false).await.map_err(|e| fail(step, e))?;
        // Rút hàng đợi lần nữa ngay trước lượt: việc tới hạn trong lúc lập kế hoạch (job hẹn giờ, máy chậm) không có ai
        // chạy khi lượt đang chờ. Không chạy kèm song song: event giao lúc khách `moving` bị hoãn 30 giây.
        self.settle(step).await?;
        // Việc các module làm trước khi khách đóng băng (`RelocationCheck::before_freeze`): lượt dừng ở `planned` cho hàng đợi chạy nó.
        let first = service.step(started.id, "testkit").await.map_err(|e| fail(step, e))?;
        if first.state == "planned" {
            self.settle(step).await?;
        }
        let done = service.run(started.id, "testkit").await.map_err(|e| fail(step, e))?;
        if done.state != "done" {
            let why = done.error.unwrap_or_default();
            return Err(fail(step, format!("the run ended as `{}`: {why}", done.state)));
        }
        self.settle(step).await
    }

    // Giao event và chạy job đến hạn tới khi không còn gì: lượt tách / gộp chờ hàng đợi rỗng, mà app của test không có
    // worker nền nào.
    async fn settle(&self, step: &str) -> Result<(), TestAppError> {
        let dispatcher = self.modules.dispatcher().map_err(|e| fail(step, e))?;
        for _ in 0..ROUNDS {
            let delivered = dispatcher.run_once().await.map_err(|e| fail(step, e))?;
            let ran = self.run_jobs().await.map_err(|e| fail(step, e))?;
            if delivered == 0 && ran == 0 {
                return Ok(());
            }
        }
        Err(fail(step, format!("events and jobs still arrive after {ROUNDS} rounds")))
    }

    /// Tenant `slug` as it is now, not as the registry's cache has it from before the run.
    async fn reread(&self, slug: &str) -> Result<TenantContext, TestAppError> {
        let id = self.tenant(slug).await?.id();
        self.registry.invalidate(id);
        self.tenant(slug).await
    }
}

/// What is wrong with the `Manifest::relocation` of the app's modules (sorted; empty means a split or a merge can run):
/// a table that is neither declared nor known to the kernel for certain, a declared table that does not exist, a table
/// declared `one_per_tenant` without a unique key of `tenant_id` alone, a table with such a key declared as ordinary
/// rows, a table created before the parent it follows.
///
/// ```no_run
/// # async fn example(app: &autoxide_testkit::TestApp) {
/// let violations = autoxide_testkit::relocation_violations(app).await.unwrap();
/// assert_eq!(violations, Vec::<String>::new());
/// # }
/// ```
pub async fn relocation_violations(app: &TestApp) -> Result<Vec<String>, TestAppError> {
    let step = "relocation_violations";
    app.api::<TenantRelocations>()
        .ok_or_else(|| fail(step, "the kernel has no relocation service"))?
        .declaration_problems(&app.database)
        .await
        .map_err(|e| fail(step, e))
}
