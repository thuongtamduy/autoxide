//! Fills the sandbox copy registry after every module has started.

use std::sync::Arc;

use super::{ModuleError, Modules};

impl Modules {
    /// Every implementation the modules contributed for `T` (`StartContext::contribute`), in registration
    /// order - already passed through the sandbox's partner wrapper.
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

    /// Collects the sandbox copies (`contribute::<dyn SandboxCopy>`) in registration order.
    pub(super) fn fill_sandbox(&self) -> Result<(), ModuleError> {
        let copies = self.per_module::<dyn crate::tenancy::sandbox::SandboxCopy>()?;
        let authenticator = self.apis.get::<dyn crate::access::Authenticator>();
        self.sandbox.fill(copies, authenticator);
        Ok(())
    }
}
