//! Late binding: fetches a trait published by a module that starts LATER.
//!
//! [`StartContext::require`](super::StartContext::require) and
//! [`StartContext::optional`](super::StartContext::optional) only see modules that started earlier; the kernel
//! starts those first. When two modules need each other (a cycle,
//! e.g. `mail` uses `files` for attachments and `files` sends mail), neither can start first: one of them holds a
//! [`Later<T>`], which the kernel fills after EVERY module has started, before serving requests or running jobs.
//! Read it only while serving, not during `start`.

use std::sync::{Arc, OnceLock, Weak};

use crate::entitlement::EntitlementsHandle;
use crate::error::Error;
use crate::tenancy::TenantContext;

/// A handle to the trait `T` (a `dyn Trait` type) that some module publishes with `provide`, including a
/// module registered after the holder. If nobody publishes it (module disabled, not installed),
/// [`get`](Self::get) returns `Ok(None)`: the holder treats that as "feature not available". Once the program that
/// published it has been dropped it returns the error `shutting_down` instead: work that runs that late (a job, a
/// rebuild) must stop, not go on as if the feature were missing.
//
// `Arc<OnceLock<…>>`: kernel (bên điền) và module (bên đọc) giữ cùng một ô; `OnceLock` cho điền đúng
// một lần mà không cần khoá khi đọc. `T: ?Sized` cho phép `T = dyn Trait`.
//
// `None` trong ô: không module nào công bố. Tên module công bố (`Plan`) đi kèm để `for_tenant` hỏi gói.
pub struct Later<T: ?Sized> {
    slot: Arc<OnceLock<Option<Provided<T>>>>,
}

/// The published trait, and the module behind it.
type Provided<T> = (Held<T>, Plan);

/// Which module a published or contributed trait comes from, and whom to ask whether a tenant's plan includes that module.
/// `None`: a handle filled by hand (tests), no plan applies.
type Plan = Option<(&'static str, EntitlementsHandle)>;

/// Whether the plan of `tenant` includes the module of `plan`.
async fn included(plan: &Plan, tenant: &TenantContext) -> Result<bool, Error> {
    match plan {
        Some((module, entitlements)) => entitlements.module_enabled(tenant.id(), module).await,
        None => Ok(true),
    }
}

/// What a filled [`Later`] points to. The kernel fills it with a `Weak`: the module registry owns the published
/// trait, and the two modules late-binding each other would otherwise hold each other (and the database registry
/// with every pool) alive after the program is dropped. [`Later::ready`] (tests) keeps an `Arc`: nothing else owns
/// it there.
enum Held<T: ?Sized> {
    Owned(Arc<T>),
    Published(Weak<T>),
}

impl<T: ?Sized> Held<T> {
    fn get(&self) -> Result<Arc<T>, Error> {
        match self {
            Held::Owned(api) => Ok(Arc::clone(api)),
            Held::Published(api) => api.upgrade().ok_or_else(stopped),
        }
    }
}

// Viết tay thay vì `#[derive(Clone)]`: derive đòi `T: Clone`, mà `dyn Trait` không có kích thước
// nên không Clone được; nhân bản tay cầm chỉ cần nhân bản `Arc`.
impl<T: ?Sized> Clone for Later<T> {
    fn clone(&self) -> Self {
        Later { slot: Arc::clone(&self.slot) }
    }
}

impl<T: ?Sized> std::fmt::Debug for Later<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Later")
            .field("contract", &std::any::type_name::<T>())
            .field("filled", &self.slot.get().map(Option::is_some))
            .finish()
    }
}

impl<T: ?Sized> Later<T> {
    /// An empty handle, not yet filled. The kernel creates it through `StartContext::later`; tests that
    /// build a service themselves use [`ready`](Self::ready).
    pub(crate) fn empty() -> Self {
        Later { slot: Arc::new(OnceLock::new()) }
    }

    /// A handle that is already filled (for tests or binaries that assemble services themselves).
    pub fn ready(api: Option<Arc<T>>) -> Self {
        let slot = OnceLock::new();
        let _ = slot.set(api.map(|api| (Held::Owned(api), None)));
        Later { slot: Arc::new(slot) }
    }

    /// The published trait for work done for `tenant`: `Ok(None)` when nobody publishes it **or the plan of `tenant` does
    /// not include the module that does**, so a tenant without that module gets exactly what an installation without it
    /// gets. The kernel looks the plan up: the publishing module has nothing to check. Errors as for [`get`](Self::get).
    ///
    /// ```
    /// use autoxide_kernel::{error::Error, module::Later, tenancy::TenantContext};
    ///
    /// # #[autoxide_kernel::async_trait]
    /// # trait Loyalty: Send + Sync { async fn points(&self, tenant: &TenantContext) -> Result<i64, Error>; }
    /// async fn points(loyalty: &Later<dyn Loyalty>, tenant: &TenantContext) -> Result<Option<i64>, Error> {
    ///     match loyalty.for_tenant(tenant).await? {
    ///         Some(loyalty) => loyalty.points(tenant).await.map(Some),
    ///         None => Ok(None), // not installed, or not in this tenant's plan
    ///     }
    /// }
    /// ```
    pub async fn for_tenant(&self, tenant: &TenantContext) -> Result<Option<Arc<T>>, Error> {
        let Some((api, plan)) = self.slot.get().and_then(Option::as_ref) else { return Ok(None) };
        if included(plan, tenant).await? { api.get().map(Some) } else { Ok(None) }
    }

    /// The published trait, **whatever the plan of a tenant includes**: `Ok(None)` when nobody publishes it, and always
    /// before every module has finished starting. For what no plan may turn off (erasing a person's data, a consent, a
    /// virus scan); otherwise use [`for_tenant`](Self::for_tenant). The error `shutting_down` (503) when it was published
    /// but the program that owned it has been dropped: do not treat that as "not available".
    pub fn get(&self) -> Result<Option<Arc<T>>, Error> {
        self.slot.get().and_then(Option::as_ref).map(|(api, _)| api.get()).transpose()
    }

    /// Fills the slot (the kernel calls this exactly once after every module has started). Keeps only a `Weak`:
    /// the module registry owns `api`. `module` publishes it.
    pub(crate) fn fill(
        &self,
        api: Option<(&'static str, Arc<T>)>,
        entitlements: &EntitlementsHandle,
    ) {
        let _ = self.slot.set(api.map(|(module, api)| {
            (Held::Published(Arc::downgrade(&api)), Some((module, entitlements.clone())))
        }));
    }
}

/// What modules contributed for the trait `T` ([`StartContext::contribute`](super::StartContext::contribute)), including
/// those started after the holder, by contributing module. Filled like [`Later`]; read it while serving.
//
// `Weak` như `Later`: bên giữ (vd `mail`) và bên đóng góp giữ lẫn nhau thì không bên nào được giải phóng.
pub struct LaterContributions<T: ?Sized> {
    slot: Arc<OnceLock<Named<T>>>,
}

/// Each contributing module with its contribution, and whom to ask whether a plan includes the module (`None`: filled by
/// hand, in tests).
struct Named<T: ?Sized> {
    from: Vec<(&'static str, Held<T>)>,
    entitlements: Option<EntitlementsHandle>,
}

impl<T: ?Sized> Clone for LaterContributions<T> {
    fn clone(&self) -> Self {
        LaterContributions { slot: Arc::clone(&self.slot) }
    }
}

impl<T: ?Sized> std::fmt::Debug for LaterContributions<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let modules = self.slot.get().map(|found| found.from.iter().map(|(name, _)| *name));
        formatter
            .debug_struct("LaterContributions")
            .field("contract", &std::any::type_name::<T>())
            .field("modules", &modules.map(Iterator::collect::<Vec<_>>))
            .finish()
    }
}

impl<T: ?Sized> LaterContributions<T> {
    pub(crate) fn empty() -> Self {
        LaterContributions { slot: Arc::new(OnceLock::new()) }
    }

    /// A handle that is already filled, by contributing module (for tests that assemble a service themselves).
    pub fn ready(contributed: impl IntoIterator<Item = (&'static str, Arc<T>)>) -> Self {
        let held = contributed.into_iter().map(|(module, api)| (module, Held::Owned(api)));
        let slot = OnceLock::new();
        let _ = slot.set(Named { from: held.collect(), entitlements: None });
        LaterContributions { slot: Arc::new(slot) }
    }

    /// The contributions for work done for `tenant`, with the module each comes from, in registration order: only those of
    /// modules **the plan of `tenant` includes**. The kernel looks the plan up (once per call): a contributing module has
    /// nothing to check. Errors as for [`all`](Self::all).
    pub async fn for_tenant(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<(&'static str, Arc<T>)>, Error> {
        let mut found = self.all()?;
        let entitlements = self.slot.get().and_then(|named| named.entitlements.as_ref());
        if let Some(entitlements) = entitlements.filter(|_| !found.is_empty()) {
            let enabled = entitlements.enabled_modules(tenant.id()).await?;
            found.retain(|(module, _)| enabled.includes(module));
        }
        Ok(found)
    }

    /// Every contribution with the module it comes from, in registration order, **whatever the plan of a tenant
    /// includes**: empty when there is none, and always before every module has finished starting. For what no plan may turn
    /// off (erasing a person's data); otherwise use [`for_tenant`](Self::for_tenant). The error `shutting_down` (503) once
    /// the program has been dropped.
    pub fn all(&self) -> Result<Vec<(&'static str, Arc<T>)>, Error> {
        let found = self.slot.get().into_iter().flat_map(|named| &named.from);
        found.map(|(module, api)| Ok((*module, api.get()?))).collect()
    }

    /// The contribution of module `module`, whatever the plan of a tenant includes: `Ok(None)` when it made none (not
    /// installed, turned off), and always before every module has finished starting. The error `shutting_down` (503) once the
    /// program has been dropped.
    pub fn of(&self, module: &str) -> Result<Option<Arc<T>>, Error> {
        let found =
            self.slot.get().and_then(|all| all.from.iter().find(|(name, _)| *name == module));
        found.map(|(_, api)| api.get()).transpose()
    }

    /// Fills the slot, once, after every module has started; the module registry owns the contributions.
    pub(crate) fn fill(
        &self,
        contributed: &[(&'static str, Arc<T>)],
        entitlements: &EntitlementsHandle,
    ) {
        let held =
            contributed.iter().map(|(module, api)| (*module, Held::Published(Arc::downgrade(api))));
        let entitlements = Some(entitlements.clone());
        let _ = self.slot.set(Named { from: held.collect(), entitlements });
    }
}

/// A kernel slot filled once after every module has started, pointing at a trait a module published WITHOUT
/// owning it: the module registry (`Modules`) owns every published trait. A service that publishes `T` often also
/// holds the slot for `T` (e.g. `plans` publishes `dyn Entitlements` and keeps an `EntitlementsHandle`); a slot
/// holding an `Arc` would form a reference cycle that keeps every service, the database registry and its pools
/// alive after the program is dropped.
//
// `Weak`: con trỏ không tính vào số chủ sở hữu của `Arc`. Chủ thật là sổ module (`Modules`); bỏ sổ thì service được
// giải phóng dù ô vẫn còn. Đọc thì `upgrade()` (một phép nguyên tử, rẻ) lấy lại `Arc` nếu service còn sống.
pub(crate) struct WeakSlot<T: ?Sized>(OnceLock<Weak<T>>);

impl<T: ?Sized> Default for WeakSlot<T> {
    fn default() -> Self {
        WeakSlot(OnceLock::new())
    }
}

impl<T: ?Sized> WeakSlot<T> {
    /// Points the slot at `api` (the first call wins; later calls are ignored).
    pub(crate) fn fill(&self, api: &Arc<T>) {
        let _ = self.0.set(Arc::downgrade(api));
    }

    /// Whether a module published `T` (even if the program has since been dropped).
    pub(crate) fn is_filled(&self) -> bool {
        self.0.get().is_some()
    }

    /// `Ok(None)`: nobody published `T`. An error when it was published but the program that owned it has been
    /// dropped: a caller must not treat that as "no provider" (e.g. "unlimited").
    pub(crate) fn get(&self) -> Result<Option<Arc<T>>, Error> {
        match self.0.get() {
            None => Ok(None),
            Some(weak) => weak.upgrade().map(Some).ok_or_else(stopped),
        }
    }
}

/// The program that owned the published services has been dropped (only a handle kept past it sees this).
pub(crate) fn stopped() -> Error {
    Error::unavailable(
        "shutting_down",
        "The service is shutting down: send requests to another instance.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Greeter: Send + Sync {
        fn hello(&self) -> &'static str;
    }

    struct English;

    impl Greeter for English {
        fn hello(&self) -> &'static str {
            "hello"
        }
    }

    #[test]
    fn chua_dien_thi_none_dien_mot_lan() {
        let later: Later<dyn Greeter> = Later::empty();
        let copy = later.clone();
        assert!(matches!(later.get(), Ok(None)));
        let english: Arc<dyn Greeter> = Arc::new(English);
        later.fill(Some(("news", english.clone())), &EntitlementsHandle::default());
        assert_eq!(copy.get().ok().flatten().map(|api| api.hello()), Some("hello"));
        // Điền lần hai không đổi gì.
        later.fill(None, &EntitlementsHandle::default());
        assert!(matches!(copy.get(), Ok(Some(_))));
        assert!(format!("{later:?}").contains("filled"));
        // Ô không giữ trait sống: chủ (sổ module) bỏ thì ô báo `shutting_down` — không lẫn với "không ai công bố" —
        // và không giữ vòng tham chiếu.
        drop(english);
        assert_eq!(
            copy.get().err().map(|error| error.code().to_owned()).as_deref(),
            Some("shutting_down")
        );
        // Không ai công bố: `None`, không phải lỗi.
        let nobody: Later<dyn Greeter> = Later::empty();
        nobody.fill(None, &EntitlementsHandle::default());
        assert!(matches!(nobody.get(), Ok(None)));
    }

    #[test]
    fn o_yeu_bao_loi_khi_chu_da_bo() {
        let slot: WeakSlot<dyn Greeter> = WeakSlot::default();
        assert!(matches!(slot.get(), Ok(None)));
        let english: Arc<dyn Greeter> = Arc::new(English);
        slot.fill(&english);
        assert!(slot.is_filled());
        assert_eq!(slot.get().ok().flatten().map(|api| api.hello()), Some("hello"));
        drop(english);
        assert!(slot.is_filled());
        assert_eq!(
            slot.get().err().map(|error| error.code().to_owned()).as_deref(),
            Some("shutting_down")
        );
    }

    #[test]
    fn dong_gop_tim_theo_module() {
        let later: LaterContributions<dyn Greeter> = LaterContributions::empty();
        let copy = later.clone();
        assert!(matches!(later.of("news"), Ok(None)));
        let english: Arc<dyn Greeter> = Arc::new(English);
        later.fill(&[("news", english.clone())], &EntitlementsHandle::default());
        assert_eq!(copy.of("news").ok().flatten().map(|api| api.hello()), Some("hello"));
        assert!(matches!(copy.of("orders"), Ok(None)));
        assert!(format!("{later:?}").contains("news"));
        let all = copy.all().unwrap_or_default();
        assert_eq!(
            all.iter().map(|(name, api)| (*name, api.hello())).collect::<Vec<_>>(),
            [("news", "hello")]
        );
        drop((english, all));
        assert!(copy.all().is_err(), "chương trình đã bị bỏ");
        assert_eq!(
            copy.of("news").err().map(|error| error.code().to_owned()).as_deref(),
            Some("shutting_down")
        );
    }

    #[test]
    fn dong_gop_dung_san_cho_test() {
        let empty: LaterContributions<dyn Greeter> = LaterContributions::ready([]);
        assert_eq!(empty.all().map(|all| all.len()).ok(), Some(0));
        let english: Arc<dyn Greeter> = Arc::new(English);
        let ready = LaterContributions::ready([("news", english)]);
        // Không ai khác giữ bản này: tay cầm tự giữ.
        assert_eq!(ready.of("news").ok().flatten().map(|api| api.hello()), Some("hello"));
    }

    #[test]
    fn ready_dung_ngay() {
        let later: Later<dyn Greeter> = Later::ready(None);
        assert!(matches!(later.get(), Ok(None)));
    }
}
