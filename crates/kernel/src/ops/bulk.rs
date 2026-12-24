//! What bulk import and bulk export share: the registry of what modules declare in their manifest (an importer, an
//! exporter) and of the handler each registers at start.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use crate::error::Error;

/// Something a module declares in its manifest under a key `<module>.<kind>`, and serves with a handler.
pub(crate) trait Declared: Copy + PartialEq + Send + Sync + 'static {
    /// What it is called in messages (`importer`).
    const NAME: &'static str;
    /// The `Manifest` method that lists it (`importers`).
    const MANIFEST: &'static str;

    fn key(&self) -> &'static str;

    /// The problems of the declaration by module `module`.
    fn problems(&self, module: &str) -> Vec<String>;
}

/// A declaration, with the module that made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Found<D> {
    pub module: &'static str,
    pub declared: D,
}

/// A declaration and the handler its module registered.
pub(crate) type Ready<D, H> = (Found<D>, Arc<H>);

/// Every declaration of one kind and the handlers the modules registered at start. Cheap to clone.
///
/// Built with the registry of modules; each module adds its handlers at its start, the kernel's service reads them.
/// Dropping the registry of modules releases the handlers (they hold the modules' services): work asked after that
/// fails with `shutting_down`.
pub(crate) struct Registry<D: Declared, H: ?Sized> {
    inner: Arc<Slots<D, H>>,
}

struct Slots<D, H: ?Sized> {
    catalog: OnceLock<BTreeMap<&'static str, Found<D>>>,
    // `RwLock` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    handlers: RwLock<BTreeMap<&'static str, Arc<H>>>,
    released: AtomicBool,
}

// Viết tay `Clone` / `Default`: `derive` sẽ đòi thêm `H: Clone` / `H: Default`, mà `H` là `dyn Trait`.
impl<D: Declared, H: ?Sized> Clone for Registry<D, H> {
    fn clone(&self) -> Self {
        Registry { inner: self.inner.clone() }
    }
}

impl<D: Declared, H: ?Sized> Default for Registry<D, H> {
    fn default() -> Self {
        Registry {
            inner: Arc::new(Slots {
                catalog: OnceLock::new(),
                handlers: RwLock::default(),
                released: AtomicBool::new(false),
            }),
        }
    }
}

impl<D: Declared, H: ?Sized> std::fmt::Debug for Registry<D, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry").field("of", &D::NAME).finish_non_exhaustive()
    }
}

impl<D: Declared, H: ?Sized> Registry<D, H> {
    /// The registry of what the modules declare, with the declaration errors (a key without the module's prefix, a key
    /// declared twice, a column without a name…).
    pub(crate) fn build(declarations: Vec<(&'static str, Vec<D>)>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut catalog = BTreeMap::new();
        for (module, list) in declarations {
            for declared in list {
                problems.extend(declared.problems(module));
                if catalog.insert(declared.key(), Found { module, declared }).is_some() {
                    problems.push(format!("{} `{}` is declared twice", D::NAME, declared.key()));
                }
            }
        }
        let registry = Self::default();
        let _ = registry.inner.catalog.set(catalog);
        (registry, problems)
    }

    /// Every declaration whose module registered its handler, by key.
    pub(crate) fn ready(&self) -> Vec<Found<D>> {
        let handlers = self.inner.handlers.read().unwrap_or_else(PoisonError::into_inner);
        self.inner
            .catalog
            .get()
            .into_iter()
            .flat_map(|catalog| catalog.values())
            .filter(|found| handlers.contains_key(found.declared.key()))
            .copied()
            .collect()
    }

    /// The declaration `key` and its handler; `None` when no started module serves it.
    pub(crate) fn get(&self, key: &str) -> Result<Option<Ready<D, H>>, Error> {
        if self.inner.released.load(Ordering::SeqCst) {
            return Err(crate::module::stopped());
        }
        let Some(found) = self.inner.catalog.get().and_then(|catalog| catalog.get(key)).copied()
        else {
            return Ok(None);
        };
        let handlers = self.inner.handlers.read().unwrap_or_else(PoisonError::into_inner);
        Ok(handlers.get(key).map(|handler| (found, handler.clone())))
    }

    /// Registers the handler of `declared` for module `module` (at its start).
    pub(crate) fn register(
        &self,
        module: &'static str,
        declared: &D,
        handler: Arc<H>,
    ) -> Result<(), Error> {
        let key = declared.key();
        let found = self.inner.catalog.get().and_then(|catalog| catalog.get(key));
        if found.is_none_or(|found| found.module != module || found.declared != *declared) {
            return Err(Error::internal(format!(
                "module `{module}` registers a handler for {} `{key}` it does not declare: list it in the module's \
                 `Manifest::{}`",
                D::NAME,
                D::MANIFEST
            )));
        }
        let mut handlers = self.inner.handlers.write().unwrap_or_else(PoisonError::into_inner);
        if handlers.insert(key, handler).is_some() {
            return Err(Error::internal(format!(
                "module `{module}` registers a handler for {} `{key}` twice",
                D::NAME
            )));
        }
        Ok(())
    }

    /// Drops the handlers (with the registry of modules), so the modules' services they hold are freed.
    pub(crate) fn release(&self) {
        self.inner.released.store(true, Ordering::SeqCst);
        self.inner.handlers.write().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// The problems of declaration `key` (an importer, an exporter: `name`) of module `module` that both share: its key,
/// description, permission and columns (`(name, description)`).
pub(crate) fn problems_of(
    name: &str,
    module: &str,
    key: &str,
    description: &str,
    permission: crate::access::Permission,
    columns: impl IntoIterator<Item = (&'static str, &'static str)>,
) -> Vec<String> {
    let mut problems: Vec<String> =
        crate::entitlement::key_problem(module, key, name).into_iter().collect();
    if description.trim().is_empty() {
        problems.push(format!("{name} `{key}` has no description"));
    }
    if !permission.name().starts_with(&format!("{module}.")) {
        problems.push(format!(
            "{name} `{key}` needs permission `{}`, which is not of module `{module}`: an {name} works on the data of \
             its own module",
            permission.name()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (column, description) in columns {
        if !crate::module::is_identifier(column) {
            problems.push(format!(
                "{name} `{key}` has column `{column}`: use lowercase letters, digits and `_`"
            ));
        }
        if description.trim().is_empty() {
            problems.push(format!("{name} `{key}` has column `{column}` without a description"));
        }
        if !seen.insert(column) {
            problems.push(format!("{name} `{key}` declares column `{column}` twice"));
        }
    }
    if seen.is_empty() {
        problems.push(format!("{name} `{key}` declares no column"));
    }
    problems
}
