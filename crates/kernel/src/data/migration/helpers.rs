//! The helper tables that the kernel defines and a module owns (`<module>_events`, `<module>_jobs`), created in
//! the module's own migration.

use super::Plan;

/// A kernel helper table inside a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HelperTable {
    /// `<module>_events`: transactional outbox sau `Outbox::record` (`StartContext::kernel::<Outbox>()`).
    Events,
    /// `<module>_jobs`: the job queue behind `StartContext::kernel::<JobQueue>()`, `StartContext::job` and
    /// `Manifest::schedules`.
    Jobs,
}

/// Adds the steps that create the kernel's helper tables `tables` for `module`, in their current shape, to
/// `plan`. Call it in the `up` of the module's migration, and [`drop_helper_tables`] with the same tables in its
/// `down`:
///
/// ```
/// use autoxide_kernel::migration::{HelperTable, Migration, Plan, drop_helper_tables, helper_tables};
///
/// const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];
///
/// struct CreateBookmarks;
///
/// impl Migration for CreateBookmarks {
///     fn name(&self) -> &'static str {
///         "m0001_create_bookmarks"
///     }
///
///     fn up(&self, plan: &mut Plan) {
///         // … the module's own tables …
///         helper_tables(plan, "bookmarks", HELPERS);
///     }
///
///     fn down(&self, plan: &mut Plan) {
///         drop_helper_tables(plan, "bookmarks", HELPERS);
///         // … the module's own tables …
///     }
/// }
/// ```
///
/// The order of `tables` does not matter; a table named twice counts once.
pub fn helper_tables(plan: &mut Plan, module: &str, tables: &[HelperTable]) {
    // Thứ tự cố định, không theo thứ tự của `tables`: cùng một module luôn ra cùng một schema.
    if tables.contains(&HelperTable::Events) {
        crate::event::migration::create_table(plan, module);
    }
    if tables.contains(&HelperTable::Jobs) {
        crate::job::migration::create_table(plan, module);
    }
}

/// Adds the steps that drop the helper tables `tables` of `module` to `plan`: the `down` of
/// [`helper_tables`].
pub fn drop_helper_tables(plan: &mut Plan, module: &str, tables: &[HelperTable]) {
    if tables.contains(&HelperTable::Jobs) {
        crate::job::migration::drop_table(plan, module);
    }
    if tables.contains(&HelperTable::Events) {
        crate::event::migration::drop_table(plan, module);
    }
}
