//! Registry of the features, limits and enableable modules every module declares (moved out of
//! `entitlement.rs` unchanged).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use super::{Feature, Limit, UsageCounter};

/// A limit in the registry, with the module that declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CatalogLimit {
    pub module: &'static str,
    pub limit: Limit,
}

/// A feature in the registry, with the module that declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CatalogFeature {
    pub module: &'static str,
    pub feature: Feature,
}

#[derive(Default)]
struct CatalogData {
    modules: Vec<&'static str>,
    always_enabled: BTreeSet<&'static str>,
    features: BTreeMap<&'static str, CatalogFeature>,
    limits: BTreeMap<&'static str, CatalogLimit>,
}

/// Registry of features, limits and enableable modules of every module: built at registration (static
/// declarations), with the `requires` part and the counters filled in after every module has started.
/// Cheap to clone.
#[derive(Clone, Default)]
pub struct EntitlementCatalog {
    data: Arc<CatalogData>,
    // Phần điền sau `start`.
    late: Arc<OnceLock<Late>>,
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
    pub(crate) fn build(
        declared: Vec<(&'static str, bool, Vec<Feature>, Vec<Limit>)>,
    ) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut data = CatalogData::default();
        for (module, always, features, limits) in declared {
            data.modules.push(module);
            if always {
                data.always_enabled.insert(module);
            }
            for feature in features {
                problems.extend(key_problem(module, feature.key(), "feature"));
                if data.features.insert(feature.key(), CatalogFeature { module, feature }).is_some()
                {
                    problems.push(format!("feature `{}` is declared twice", feature.key()));
                }
            }
            for limit in limits {
                problems.extend(key_problem(module, limit.key(), "limit"));
                if data.limits.insert(limit.key(), CatalogLimit { module, limit }).is_some() {
                    problems.push(format!("limit `{}` is declared twice", limit.key()));
                }
            }
        }
        // Hai module nội bộ của kernel luôn bật.
        data.always_enabled.extend([crate::builtin::NAME, crate::antispam::module::NAME]);
        (EntitlementCatalog { data: Arc::new(data), late: Arc::default() }, problems)
    }

    pub(crate) fn fill(
        &self,
        requires: BTreeSet<(&'static str, &'static str)>,
        counters: BTreeMap<&'static str, Arc<dyn UsageCounter>>,
    ) {
        let _ = self.late.set(Late { requires, counters });
    }

    /// Every registered module, in order.
    pub fn modules(&self) -> &[&'static str] {
        &self.data.modules
    }

    /// Modules that are never blocked by a plan.
    pub fn is_always_enabled(&self, module: &str) -> bool {
        self.data.always_enabled.contains(module)
    }

    pub fn features(&self) -> impl Iterator<Item = &CatalogFeature> {
        self.data.features.values()
    }

    pub fn feature(&self, key: &str) -> Option<&CatalogFeature> {
        self.data.features.get(key)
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
        self.late
            .get()
            .map(|late| {
                late.requires
                    .iter()
                    .filter(|(who, _)| *who == module)
                    .map(|(_, needed)| *needed)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The real counter of limit `key`, if the module registered one.
    pub fn counter(&self, key: &str) -> Option<Arc<dyn UsageCounter>> {
        self.late.get().and_then(|late| late.counters.get(key).cloned())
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
