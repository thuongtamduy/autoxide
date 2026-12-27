//! [`FakePlans`]: the tenants' plans as a test sets them, without a billing module.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};

/// The plans of a test's tenants: every tenant has everything, unlimited, until the test puts its plan in read-only
/// (the state of a suspended or cancelled subscription) or lists the modules it includes. Hand it to
/// [`TestAppBuilder::plans`](crate::TestAppBuilder::plans); clones share the same state, so keep one to change plans
/// while the test runs.
///
/// It answers for the whole app in place of the kernel's plans (no plan routes). As in production, the platform tenant
/// (`default`) is never restricted and neither is a module that is `always_enabled`, so test with a tenant declared by
/// [`tenant`](crate::TestAppBuilder::tenant):
///
/// ```no_run
/// # async fn example(test: &autoxide_testkit::TestDatabase, module: impl autoxide_kernel::module::Module + 'static) {
/// use autoxide_testkit::{FakePlans, TestApp};
///
/// let plans = FakePlans::default();
/// let app = TestApp::builder(test).module(module).tenant("acme").plans(&plans).build().await.unwrap();
/// // … seed rows while the plan is active, then:
/// plans.set_read_only(app.tenant("acme").await.unwrap().id(), true);
/// // … writes of the module now answer `403 tenant_read_only`.
/// # }
/// ```
//
// `Arc<Mutex<…>>`: test giữ một bản, app giữ một bản, cùng trỏ một tập; `Mutex` thư viện chuẩn vì không qua `await`.
#[derive(Clone, Debug, Default)]
pub struct FakePlans(Arc<Mutex<Plans>>);

#[derive(Debug, Default)]
struct Plans {
    read_only: BTreeSet<TenantId>,
    modules: BTreeMap<TenantId, BTreeSet<String>>,
}

impl FakePlans {
    /// Puts the plan of `tenant` in read-only, or back to full access. Takes effect at once.
    pub fn set_read_only(&self, tenant: TenantId, read_only: bool) {
        // Mutex "bị đầu độc" vẫn giữ tập hợp lệ: mỗi lần khoá chỉ thêm, bớt hay đọc một phần tử.
        let mut plans = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if read_only {
            plans.read_only.insert(tenant);
        } else {
            plans.read_only.remove(&tenant);
        }
    }

    /// The plan of `tenant` includes only `modules` from now on (and the `always_enabled` ones), and none of the features
    /// modules declare: what a tenant without your module gets. What the test itself provides or contributes stays. Takes
    /// effect at once.
    pub fn set_modules(&self, tenant: TenantId, modules: &[&str]) {
        // Trait test cấp bằng `TestAppBuilder::provide` thuộc module `testkit`: không gói nào tắt đồ giả của test.
        let modules = modules.iter().chain(&["testkit"]).map(|module| (*module).to_owned());
        let modules = modules.collect();
        self.0.lock().unwrap_or_else(PoisonError::into_inner).modules.insert(tenant, modules);
    }
}

// Chỉ quyền đọc / ghi và tập module đổi theo khách; hạn mức không giới hạn nên giữ chỗ, xác nhận, ghi lượng dùng đều thành công.
#[async_trait::async_trait]
impl Entitlements for FakePlans {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let plans = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut plan = match plans.modules.get(&tenant) {
            Some(modules) => TenantEntitlements::limited(
                TenantAccess::Full,
                modules.clone(),
                BTreeSet::new(),
                BTreeMap::new(),
            ),
            None => TenantEntitlements::unrestricted(),
        };
        if plans.read_only.contains(&tenant) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}
