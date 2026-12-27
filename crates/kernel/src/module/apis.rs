//! The registry of traits that modules publish to each other (`StartContext::provide` / `require` / `later` /
//! `contribute`).

use std::any::{Any, TypeId};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::entitlement::EntitlementsHandle;
use crate::error::Error;

use super::{Later, LaterContributions};

/// A trait named in a manifest (`Manifest::provides` / `Manifest::optional`): its identity and its name for
/// messages.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contract {
    pub(crate) id: TypeId,
    pub(crate) name: &'static str,
}

impl Contract {
    pub(crate) fn of<T>() -> Self
    where
        T: ?Sized + 'static,
    {
        Contract { id: TypeId::of::<T>(), name: std::any::type_name::<T>() }
    }
}

/// A contributor entry: the contributing module and the `Arc<T>` stored as `dyn Any`.
type Contribution = (&'static str, Box<dyn Any + Send + Sync>);

/// The registry of published traits, looked up by the trait's type.
#[derive(Default)]
pub(super) struct Apis {
    // Khoá là "danh tính" của kiểu `T` (`TypeId`); giá trị là một `Arc<T>` cất dưới
    // dạng `dyn Any` vì mỗi mục một kiểu khác nhau. Lấy ra thì ép kiểu ngược lại
    // có kiểm tra (`downcast_ref`) — sai kiểu trả `None` chứ không hỏng bộ nhớ.
    provided: HashMap<TypeId, (&'static str, Box<dyn Any + Send + Sync>)>,
    /// `(module, providing module)` each time a module `require`s a trait of another module: the module
    /// registry and `plans` learn which module needs which. A `Mutex` because `require` only
    /// borrows `&self`.
    required: std::sync::Mutex<BTreeSet<(&'static str, &'static str)>>,
    /// Traits that many parties contribute to (`contribute`): by type, a list of `(module, Arc<T>)` in
    /// contribution order.
    contributed: HashMap<TypeId, Vec<Contribution>>,
    /// The filling of [`Later`] handles, run once after every module has started.
    pending: Vec<PendingFill>,
    /// Traits a module asked for (`require` or `optional`) and did not find, with that module and how it asked:
    /// publishing one later is an error - that module already started without it, so it would run short without
    /// anyone knowing. A `Mutex` because `require` only borrows `&self`.
    missed: std::sync::Mutex<HashMap<TypeId, Miss>>,
}

/// A module that asked for a trait not published yet, and how it asked.
#[derive(Clone, Copy)]
struct Miss {
    module: &'static str,
    optional: bool,
}

/// One filling of a [`Later`] handle: receives the complete trait registry.
type PendingFill = Box<dyn FnOnce(&Apis, &EntitlementsHandle) + Send + Sync>;

impl Apis {
    pub(super) fn provide<T>(&mut self, module: &'static str, api: Arc<T>) -> Result<(), Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let contract = std::any::type_name::<T>();
        if let Some((owner, _)) = self.provided.get(&TypeId::of::<T>()) {
            return Err(Error::internal(format!(
                "module `{module}` provides `{contract}`, but module `{owner}` already does; \
                 a contract has exactly one provider"
            )));
        }
        if let Some(miss) = self.miss_of(TypeId::of::<T>()) {
            let user = miss.module;
            return Err(Error::internal(if miss.optional {
                format!(
                    "module `{module}` provides `{contract}`, which module `{user}` uses if present and has \
                     already started without; declare `Manifest::provides::<{contract}>()` in `{module}` so it \
                     starts first"
                )
            } else {
                format!(
                    "module `{module}` provides `{contract}`, which module `{user}` asked for with `require` \
                     and has already started without (it may run without it, unnoticed); make `{user}` start \
                     after `{module}`: name `{module}` in `Manifest::depends_on` of `{user}`, or declare \
                     `Manifest::optional::<{contract}>()` in `{user}` and `Manifest::provides::<{contract}>()` \
                     in `{module}`"
                )
            }));
        }
        self.provided.insert(TypeId::of::<T>(), (module, Box::new(api)));
        Ok(())
    }

    pub(super) fn later<T>(&mut self) -> Later<T>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let later = Later::empty();
        let slot = later.clone();
        self.pending.push(Box::new(move |apis: &Apis, entitlements| {
            slot.fill(apis.provider_of::<T>().zip(apis.get::<T>()), entitlements);
        }));
        later
    }

    pub(super) fn later_contributions<T>(&mut self) -> LaterContributions<T>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let later = LaterContributions::empty();
        let slot = later.clone();
        self.pending.push(Box::new(move |apis: &Apis, entitlements| {
            slot.fill(&apis.contributions_named::<T>(), entitlements);
        }));
        later
    }

    /// Fills every [`Later`] and [`LaterContributions`] handle that was handed out (called after every module has started).
    /// `entitlements`: whom the handles ask whether a tenant's plan includes the module behind a trait.
    pub(super) fn fill_later(&mut self, entitlements: &EntitlementsHandle) {
        for fill in std::mem::take(&mut self.pending) {
            fill(self, entitlements);
        }
    }

    pub(super) fn contribute<T>(&mut self, module: &'static str, api: Arc<T>) -> Result<(), Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let entries = self.contributed.entry(TypeId::of::<T>()).or_default();
        if entries.iter().any(|(owner, _)| *owner == module) {
            return Err(Error::internal(format!(
                "module `{module}` contributes `{}` twice; contribute each contract once",
                std::any::type_name::<T>()
            )));
        }
        entries.push((module, Box::new(api)));
        Ok(())
    }

    pub(super) fn contributions<T>(&self) -> Vec<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.contributed
            .get(&TypeId::of::<T>())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(_, api)| api.downcast_ref::<Arc<T>>().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Like [`contributions`](Self::contributions), with the contributing module of each.
    pub(super) fn contributions_named<T>(&self) -> Vec<(&'static str, Arc<T>)>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.contributed
            .get(&TypeId::of::<T>())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(module, api)| {
                        api.downcast_ref::<Arc<T>>().map(|api| (*module, Arc::clone(api)))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn get<T>(&self) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.provided
            .get(&TypeId::of::<T>())
            .and_then(|(_, api)| api.downcast_ref::<Arc<T>>())
            .cloned()
    }

    /// `T` if a module published it; remembers a miss so a later publication is reported (see `missed`).
    pub(super) fn optional<T>(&mut self, module: &'static str) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let found = self.get::<T>();
        if found.is_none() {
            self.record_miss(TypeId::of::<T>(), Miss { module, optional: true });
        }
        found
    }

    fn record_miss(&self, id: TypeId, miss: Miss) {
        if let Ok(mut missed) = self.missed.lock() {
            missed.entry(id).or_insert(miss);
        }
    }

    fn miss_of(&self, id: TypeId) -> Option<Miss> {
        self.missed.lock().ok().and_then(|missed| missed.get(&id).copied())
    }

    /// The module that published the trait with identity `id`, if any.
    pub(super) fn provider_by_id(&self, id: TypeId) -> Option<&'static str> {
        self.provided.get(&id).map(|(module, _)| *module)
    }

    /// The module that published `T`, if any.
    pub(super) fn provider_of<T>(&self) -> Option<&'static str>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.provided.get(&TypeId::of::<T>()).map(|(module, _)| *module)
    }

    /// The `(module, providing module)` pairs recorded.
    pub(super) fn required(&self) -> BTreeSet<(&'static str, &'static str)> {
        self.required.lock().map(|required| required.clone()).unwrap_or_default()
    }

    pub(super) fn require<T>(&self, module: &'static str) -> Result<Arc<T>, Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        if let Some(provider) = self.provider_of::<T>()
            && provider != module
            && let Ok(mut required) = self.required.lock()
        {
            required.insert((module, provider));
        }
        let found = self.get();
        if found.is_none() {
            // Kể cả khi bên gọi bỏ qua lỗi (`.ok()`): module nào công bố `T` về sau thì báo lỗi khởi động, không để
            // module này chạy thiếu mà không ai biết.
            self.record_miss(TypeId::of::<T>(), Miss { module, optional: false });
        }
        found.ok_or_else(|| {
            Error::internal(format!(
                "module `{module}` requires `{}`, which no enabled module started before it provides. \
                 Name the providing module in `Manifest::depends_on` of `{module}` (it then starts \
                 first) and do not leave it out with AUTOXIDE_MODULES",
                std::any::type_name::<T>()
            ))
        })
    }
}
