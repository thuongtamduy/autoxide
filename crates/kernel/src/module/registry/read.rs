//! Reads what the modules contributed, after every module has started.

use std::sync::Arc;

use super::Modules;

impl Modules {
    /// Every implementation the modules contributed for `T` (`StartContext::contribute`), in registration
    /// order.
    pub fn contributions<T>(&self) -> Vec<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.contributions()
    }

    /// What module `module` contributed for `T`, if anything.
    pub fn contribution_of<T>(&self, module: &str) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let contributed = self.apis.contributions_named::<T>();
        contributed.into_iter().find(|(owner, _)| *owner == module).map(|(_, api)| api)
    }
}
