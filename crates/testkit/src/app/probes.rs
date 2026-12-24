//! What a test asks the kernel to do, or reads from it, that a running server does on its own.

use autoxide_kernel::error::Error;

use super::TestApp;

impl TestApp {
    /// Runs one delivery round, as the server's dispatcher does: each subscriber gets the events that are due (recorded
    /// with `Outbox::record`, or waiting for a retry whose time has passed by [`clock`](Self::clock)); returns how many
    /// deliveries it made. A handler may record further events or queue jobs, so a test that needs everything done calls
    /// this and [`run_jobs`](Self::run_jobs) until both return 0.
    pub async fn deliver_events(&self) -> Result<usize, Error> {
        let dispatcher =
            self.modules.dispatcher().map_err(|error| Error::internal(error.to_string()))?;
        dispatcher.run_once().await
    }

    /// Names of the modules that registered their part of a person's data export and erasure (`PersonalData`), turned-off
    /// modules ([`module_turned_off`](super::TestAppBuilder::module_turned_off)) included, in registration order. A
    /// module that keeps data about users asserts its name is here, both on and turned off.
    pub fn personal_data_modules(&self) -> Result<Vec<&'static str>, Error> {
        self.modules.personal_data().modules()
    }

    /// Like [`personal_data_modules`](Self::personal_data_modules), for the parts about people without an account
    /// (`SubjectData`).
    pub fn subject_data_modules(&self) -> Result<Vec<&'static str>, Error> {
        self.modules.personal_data().subjects().modules()
    }
}
