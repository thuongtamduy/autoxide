//! Collects, after every module has started, the kernel contributions that take one implementation per module
//! (`context.contribute::<dyn TenantSeed>(…)`, `dyn SampleData`, `dyn SandboxCopy`).

use std::sync::Arc;

use super::{ModuleError, Modules};

impl Modules {
    /// The contribution of `T` of each module, in registration order. A module that contributes `T` twice is a
    /// startup error: the second would be ignored without a word.
    pub(super) fn per_module<T>(&self) -> Result<Vec<(&'static str, Arc<T>)>, ModuleError>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let contributed = self.apis.contributions_named::<T>();
        let mut found = Vec::new();
        for module in &self.modules {
            let name = module.name();
            let mut own =
                contributed.iter().filter(|(owner, _)| *owner == name).map(|(_, api)| api);
            let Some(api) = own.next() else { continue };
            if own.next().is_some() {
                return Err(ModuleError(format!(
                    "module `{name}` contributes `{}` twice in `start`: contribute it once",
                    std::any::type_name::<T>()
                )));
            }
            found.push((name, Arc::clone(api)));
        }
        Ok(found)
    }
}
