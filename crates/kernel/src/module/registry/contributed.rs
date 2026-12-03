//! Collects, after every module has started, the per-module kernel contributions that have both an old path
//! (`Module::seed_tenant`, `Module::sample_data`, `Module::sandbox_copy`) and the new one
//! (`context.contribute::<dyn …>(…)`).

use std::sync::Arc;

use super::{ModuleError, Modules};
use crate::module::Loaded;

impl Modules {
    /// One implementation per module, in registration order: from the old function `old` or from a
    /// contribution of `T`. A module that does both is a startup error (one way per concept).
    pub(super) fn per_module<T>(
        &self,
        what: &str,
        old: impl Fn(&Loaded) -> Option<Arc<T>>,
    ) -> Result<Vec<(&'static str, Arc<T>)>, ModuleError>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let contributed = self.apis.contributions_named::<T>();
        let mut found = Vec::new();
        for module in &self.modules {
            let name = module.name();
            let mut own =
                contributed.iter().filter(|(owner, _)| *owner == name).map(|(_, api)| api);
            let new = own.next();
            // Một module một bản cài: bản thứ hai sẽ bị bỏ qua im lặng — báo lỗi khởi động.
            if own.next().is_some() {
                return Err(ModuleError(format!(
                    "module `{name}` contributes `{}` twice in `start`: contribute it once",
                    std::any::type_name::<T>()
                )));
            }
            match (old(module), new) {
                (Some(_), Some(_)) => {
                    return Err(ModuleError(format!(
                        "module `{name}` implements `Module::{what}` and also contributes `{}` in `start`: \
                         keep the contribution and remove the old function",
                        std::any::type_name::<T>()
                    )));
                }
                (Some(api), None) => found.push((name, api)),
                (None, Some(api)) => found.push((name, Arc::clone(api))),
                (None, None) => {}
            }
        }
        Ok(found)
    }
}
