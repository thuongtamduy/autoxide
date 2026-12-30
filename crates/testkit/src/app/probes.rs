//! What a test asks the kernel to do, or reads from it, that a running server does on its own.

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::PeoplePage;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::{TestApp, TestAppError, fail};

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

    /// Reverts the newest `steps` migrations (and data upgrades) of `module` on the app's database, rows and all, as
    /// `autoxide migrate down <module> --steps <steps>` does; `"kernel"` is a module too. Returns their names,
    /// `<module>/<migration>`, newest first. A `down` that refuses (data it would lose) is an error and reverts
    /// nothing further. The app keeps running: apply them again with [`migrate_up`](Self::migrate_up) before using
    /// what needs them.
    pub async fn migrate_down(
        &self,
        module: &str,
        steps: u32,
    ) -> Result<Vec<String>, TestAppError> {
        let migrator = self.modules.migrator().map_err(|error| fail("migrations", error))?;
        let reverted = migrator
            .down(&self.database, module, steps)
            .await
            .map_err(|error| fail("migrate_down", error))?;
        Ok(reverted.into_iter().map(|state| format!("{}/{}", state.module, state.name)).collect())
    }

    /// Applies every pending migration and data upgrade, as `autoxide migrate up` does. Returns their names,
    /// `<module>/<migration>`, in the order applied.
    pub async fn migrate_up(&self) -> Result<Vec<String>, TestAppError> {
        let migrator = self.modules.migrator().map_err(|error| fail("migrations", error))?;
        let applied =
            migrator.up(&self.database).await.map_err(|error| fail("migrate_up", error))?;
        Ok(applied.into_iter().map(|state| format!("{}/{}", state.module, state.name)).collect())
    }

    /// Names of the modules that registered their part of a person's data export and erasure (`PersonalData`), turned-off
    /// modules ([`module_turned_off`](super::TestAppBuilder::module_turned_off)) included, in registration order. A
    /// module that keeps data about users asserts its name is here, both on and turned off.
    pub fn personal_data_modules(&self) -> Result<Vec<&'static str>, Error> {
        self.modules.personal_data().modules()
    }

    /// The users the app's modules (the kernel included) say they hold data about in `tenant` (`PersonalData::people`),
    /// each once, by id. A module's test asserts a person is here once they leave data, and gone again after their
    /// deletion was delivered: someone still listed then would be deleted again every night.
    pub async fn people_with_data(&self, tenant: &TenantContext) -> Result<Vec<Uuid>, Error> {
        let parts = self.modules.personal_data();
        let mut people: Vec<Uuid> = Vec::new();
        // Trang nhỏ: một test vài người vẫn đi qua nhiều trang của mỗi module.
        let mut page = PeoplePage::new(Uuid::nil(), 2);
        loop {
            let found = parts.people(tenant, &page).await?;
            if !found.failed.is_empty() {
                let modules = found.failed.join(", ");
                return Err(Error::internal(format!("`people` failed in: {modules}")));
            }
            let Some(last) = found.ids.last() else { return Ok(people) };
            page = page.next(*last);
            people.extend(found.ids);
        }
    }

    /// Like [`personal_data_modules`](Self::personal_data_modules), for the parts about people without an account
    /// (`SubjectData`).
    pub fn subject_data_modules(&self) -> Result<Vec<&'static str>, Error> {
        self.modules.personal_data().subjects().modules()
    }
}
