//! Registry of the limits every module declares.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{Limit, UsageCounter};
use crate::error::Error;
use crate::module::Slot;

/// A limit in the registry, with the module that declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CatalogLimit {
    pub module: &'static str,
    pub limit: Limit,
}

#[derive(Default)]
struct CatalogData {
    limits: BTreeMap<&'static str, CatalogLimit>,
}

/// Registry of the limits of every module: built at registration (static
/// declarations), with the `requires` part and the counters filled in after every module has started.
/// Cheap to clone.
#[derive(Clone, Default)]
pub struct EntitlementCatalog {
    data: Arc<CatalogData>,
    // Phần điền sau `start`; bỏ cùng sổ module: module giữ `EntitlementsHandle`, handle giữ bộ đếm của module.
    late: Arc<Slot<Arc<Late>>>,
}

#[derive(Default)]
struct Late {
    /// `(module, module it needs)`: recorded when a module calls `StartContext::require`.
    requires: BTreeSet<(&'static str, &'static str)>,
    counters: BTreeMap<&'static str, Arc<dyn UsageCounter>>,
}

impl EntitlementCatalog {
    /// Builds the registry from the modules' declarations; also returns the declaration errors (a key that
    /// does not carry the module's prefix, a duplicate key, a malformed key).
    pub(crate) fn build(declared: Vec<(&'static str, Vec<Limit>)>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut data = CatalogData::default();
        for (module, limits) in declared {
            for limit in limits {
                problems.extend(key_problem(module, limit.key(), "limit"));
                if data.limits.insert(limit.key(), CatalogLimit { module, limit }).is_some() {
                    problems.push(format!("limit `{}` is declared twice", limit.key()));
                }
            }
        }
        (EntitlementCatalog { data: Arc::new(data), late: Arc::default() }, problems)
    }

    pub(crate) fn fill(
        &self,
        requires: BTreeSet<(&'static str, &'static str)>,
        counters: BTreeMap<&'static str, Arc<dyn UsageCounter>>,
    ) {
        self.late.fill(Arc::new(Late { requires, counters }));
    }

    pub fn limits(&self) -> impl Iterator<Item = &CatalogLimit> {
        self.data.limits.values()
    }

    /// Limit with key `key`, including the key of a part's separate level (`<key>.<part>`) of a limit that
    /// declares [`Limit::per`]; the part must be an identifier-shaped name (lowercase letters, digits, `_`).
    pub fn limit(&self, key: &str) -> Option<&CatalogLimit> {
        if let Some(found) = self.data.limits.get(key) {
            return Some(found);
        }
        let (base, part) = key.rsplit_once('.')?;
        let found = self.data.limits.get(base)?;
        let valid = found.limit.parts().is_some() && crate::module::is_identifier(part);
        valid.then_some(found)
    }

    /// Modules that `module` needs (it did `require` their traits at startup). Empty before every module has
    /// started.
    pub fn requires(&self, module: &str) -> Vec<&'static str> {
        // Chỉ để mô tả (danh mục module): các module đã dừng thì như chưa có.
        self.late
            .get()
            .ok()
            .flatten()
            .map(|late| {
                late.requires
                    .iter()
                    .filter(|(who, _)| *who == module)
                    .map(|(_, needed)| *needed)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The real counter of limit `key`, if the module registered one. The error `shutting_down` (503) once the program
    /// has been dropped.
    pub fn counter(&self, key: &str) -> Result<Option<Arc<dyn UsageCounter>>, Error> {
        Ok(self.late.get()?.and_then(|late| late.counters.get(key).cloned()))
    }

    /// Drops the counters (with the module registry).
    pub(crate) fn release(&self) {
        self.late.release();
    }
}

/// Declaration error when `key` does not have the form `<module>.<name>`.
pub(crate) fn key_problem(module: &str, key: &str, what: &str) -> Option<String> {
    let owned = key.strip_prefix(module).and_then(|rest| rest.strip_prefix('.'));
    let well_formed = owned
        .is_some_and(|rest| !rest.is_empty() && rest.split('.').all(crate::module::is_identifier));
    (!well_formed).then(|| {
        format!(
            "module `{module}` declares {what} `{key}`; it must be named `{module}.<name>` \
             (lowercase letters, digits, `_`, parts separated by `.`)"
        )
    })
}
