//! Late binding: fetches a trait published by a module that starts LATER.
//!
//! [`StartContext::require`](super::StartContext::require) and
//! [`StartContext::optional`](super::StartContext::optional) only see modules that started earlier; the kernel
//! starts those first. When two modules need each other (a cycle,
//! e.g. `mail` uses `files` for attachments and `files` sends mail), neither can start first: one of them holds a
//! [`Later<T>`], which the kernel fills after EVERY module has started, before serving requests or running jobs.
//! Read it only while serving, not during `start`.

use std::sync::{Arc, OnceLock, Weak};

use crate::error::Error;

/// A handle to the trait `T` (a `dyn Trait` type) that some module publishes with `provide`, including a
/// module registered after the holder. If nobody publishes it (module disabled, not installed),
/// [`get`](Self::get) returns `Ok(None)`: the holder treats that as "feature not available". Once the program that
/// published it has been dropped it returns the error `shutting_down` instead: work that runs that late (a job, a
/// rebuild) must stop, not go on as if the feature were missing.
//
// `Arc<OnceLock<…>>`: kernel (bên điền) và module (bên đọc) giữ cùng một ô; `OnceLock` cho điền đúng
// một lần mà không cần khoá khi đọc. `T: ?Sized` cho phép `T = dyn Trait`.
//
// `None` trong ô: không module nào công bố.
pub struct Later<T: ?Sized> {
    slot: Arc<OnceLock<Option<Held<T>>>>,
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
        let _ = slot.set(api.map(Held::Owned));
        Later { slot: Arc::new(slot) }
    }

    /// The published trait: `Ok(None)` when nobody publishes it, and always before every module has finished starting. The
    /// error `shutting_down` (503) when it was published but the program that owned it has been dropped: do not treat that
    /// as "not available".
    ///
    /// ```
    /// use autoxide_kernel::{error::Error, module::Later, tenancy::TenantContext};
    ///
    /// # #[autoxide_kernel::async_trait]
    /// # trait Loyalty: Send + Sync { async fn points(&self, tenant: &TenantContext) -> Result<i64, Error>; }
    /// async fn points(loyalty: &Later<dyn Loyalty>, tenant: &TenantContext) -> Result<Option<i64>, Error> {
    ///     match loyalty.get()? {
    ///         Some(loyalty) => loyalty.points(tenant).await.map(Some),
    ///         None => Ok(None), // no installed module publishes it
    ///     }
    /// }
    /// ```
    pub fn get(&self) -> Result<Option<Arc<T>>, Error> {
        self.slot.get().and_then(Option::as_ref).map(Held::get).transpose()
    }

    /// Fills the slot (the kernel calls this exactly once after every module has started). Keeps only a `Weak`:
    /// the module registry owns `api`.
    pub(crate) fn fill(&self, api: Option<&Arc<T>>) {
        let _ = self.slot.set(api.map(|api| Held::Published(Arc::downgrade(api))));
    }
}

/// What modules contributed for the trait `T` ([`StartContext::contribute`](super::StartContext::contribute)), including
/// those started after the holder, by contributing module. Filled like [`Later`]; read it while serving.
//
// `Weak` như `Later`: bên giữ (vd `mail`) và bên đóng góp giữ lẫn nhau thì không bên nào được giải phóng.
pub struct LaterContributions<T: ?Sized> {
    slot: Arc<OnceLock<Vec<Contributed<T>>>>,
}

/// A contributing module and its contribution.
type Contributed<T> = (&'static str, Held<T>);

impl<T: ?Sized> Clone for LaterContributions<T> {
    fn clone(&self) -> Self {
        LaterContributions { slot: Arc::clone(&self.slot) }
    }
}

impl<T: ?Sized> std::fmt::Debug for LaterContributions<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let modules = self.slot.get().map(|found| found.iter().map(|(name, _)| *name));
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
        let _ = slot.set(held.collect());
        LaterContributions { slot: Arc::new(slot) }
    }

    /// Every contribution with the module it comes from, in registration order: empty when there is none, and always
    /// before every module has finished starting. The error `shutting_down` (503) once the program has been dropped.
    pub fn all(&self) -> Result<Vec<(&'static str, Arc<T>)>, Error> {
        let found = self.slot.get().into_iter().flatten();
        found.map(|(module, api)| Ok((*module, api.get()?))).collect()
    }

    /// The contribution of module `module`: `Ok(None)` when it made none (not
    /// installed, turned off), and always before every module has finished starting. The error `shutting_down` (503) once the
    /// program has been dropped.
    pub fn of(&self, module: &str) -> Result<Option<Arc<T>>, Error> {
        let found = self.slot.get().and_then(|all| all.iter().find(|(name, _)| *name == module));
        found.map(|(_, api)| api.get()).transpose()
    }

    /// Fills the slot, once, after every module has started; the module registry owns the contributions.
    pub(crate) fn fill(&self, contributed: &[(&'static str, Arc<T>)]) {
        let held =
            contributed.iter().map(|(module, api)| (*module, Held::Published(Arc::downgrade(api))));
        let _ = self.slot.set(held.collect());
    }
}

/// A kernel slot filled once after every module has started, pointing at a trait a module published WITHOUT
/// owning it: the module registry (`Modules`) owns every published trait. A service that publishes `T` often also
/// holds the slot for `T` (e.g. the kernel's own module publishes `dyn Entitlements` and keeps an `EntitlementsHandle`); a slot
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
        later.fill(Some(&english));
        assert_eq!(copy.get().ok().flatten().map(|api| api.hello()), Some("hello"));
        // Điền lần hai không đổi gì.
        later.fill(None);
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
        nobody.fill(None);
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
        later.fill(&[("news", english.clone())]);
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
