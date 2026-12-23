//! Splitting and merging tenants in a test, the way the server does it, so that a module checks what its
//! `Manifest::relocation` does to its own rows.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};

use super::{TestApp, TestAppError, fail};

/// Pause between two rounds of work while a run waits for the queues of its tenants.
const PAUSE: Duration = Duration::from_millis(50);

/// Rounds of delivering events and running due jobs before a run: more means work that keeps creating work.
const ROUNDS: usize = 50;

impl TestApp {
    /// Splits the branch of unit `org` off tenant `tenant` (slug) into a new tenant `slug` on `placement` (declared with
    /// [`TestAppBuilder::placement`](super::TestAppBuilder::placement)), from the plan to the clean-up, and returns the
    /// new tenant (its id is the id of the unit). Events are delivered and due jobs run first, and again while the
    /// split waits for them, as the workers of a server do.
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
        self.relocate("split_tenant", &input, &[tenant]).await?;
        self.reread(slug).await
    }

    /// Merges tenant `tenant` (slug) into tenant `into` under its unit `under` and returns the receiving tenant, like
    /// [`split_tenant`](Self::split_tenant). The two tenants must be on different databases.
    pub async fn merge_tenant(
        &self,
        tenant: &str,
        into: &str,
        under: OrgId,
    ) -> Result<TenantContext, TestAppError> {
        let input = RelocationInput::new(RelocationKind::Merge, tenant, "A test merges a tenant.")
            .into(Some(into.to_owned()))
            .under_org(Some(under.as_uuid()));
        self.relocate("merge_tenant", &input, &[tenant, into]).await?;
        self.reread(into).await
    }

    // `tenants`: các khách lượt này đóng băng (slug).
    async fn relocate(
        &self,
        step: &str,
        input: &RelocationInput,
        tenants: &[&str],
    ) -> Result<(), TestAppError> {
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
        // Bước đầu (đóng băng) chờ hàng đợi rỗng: việc tới hạn trong lúc đó phải có người chạy, như worker của máy chủ.
        // Vòng chỉ sống cùng bước này: các bước sau khách đang `moving` / `provisioning`, worker chỉ lùi giờ job của
        // chúng và lượt `settle` cuối sẽ bỏ sót.
        let frozen = AtomicBool::new(false);
        let freeze = async {
            let result = service.step(started.id, "testkit").await;
            frozen.store(true, Ordering::Release);
            result
        };
        let (frozen_step, served) =
            futures_util::future::join(freeze, self.serve_until(step, tenants, &frozen)).await;
        served?;
        frozen_step.map_err(|e| fail(step, e))?;
        let done = service.run(started.id, "testkit").await.map_err(|e| fail(step, e))?;
        if done.state != "done" {
            let why = done.error.unwrap_or_default();
            return Err(fail(step, format!("the run ended as `{}`: {why}", done.state)));
        }
        self.settle(step).await
    }

    // Làm việc của worker tới khi `done`, trừ lúc một khách của lượt đang `moving`: nhận job lúc đó chỉ làm nó bị lùi
    // giờ.
    async fn serve_until(
        &self,
        step: &str,
        tenants: &[&str],
        done: &AtomicBool,
    ) -> Result<(), TestAppError> {
        let dispatcher = self.modules.dispatcher().map_err(|e| fail(step, e))?;
        while !done.load(Ordering::Acquire) {
            let mut moving = false;
            for slug in tenants {
                moving |= self.reread(slug).await?.status().as_str() == "moving";
            }
            if !moving {
                dispatcher.run_once().await.map_err(|e| fail(step, e))?;
                self.run_jobs().await.map_err(|e| fail(step, e))?;
            }
            tokio::time::sleep(PAUSE).await;
        }
        Ok(())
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
