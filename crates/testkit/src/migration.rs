//! A migration built from two functions, for tests that create tables with the kernel's helpers
//! (`migration::helper_tables`, `unstable::throttle::create_table`…) without writing a migration type.

use autoxide_kernel::migration::{Migration, Plan};

/// A migration named `name` whose `up` and `down` record the steps of the two functions:
///
/// ```
/// use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
///
/// let migration = autoxide_testkit::migration(
///     "m0001_tables",
///     |plan| helper_tables(plan, "demo", &[HelperTable::Jobs]),
///     |plan| drop_helper_tables(plan, "demo", &[HelperTable::Jobs]),
/// );
/// assert_eq!(migration.name(), "m0001_tables");
/// ```
pub fn migration(
    name: &'static str,
    up: impl Fn(&mut Plan) + Send + Sync + 'static,
    down: impl Fn(&mut Plan) + Send + Sync + 'static,
) -> Box<dyn Migration> {
    Box::new(Steps { name, up, down })
}

struct Steps<U, D> {
    name: &'static str,
    up: U,
    down: D,
}

impl<U, D> Migration for Steps<U, D>
where
    U: Fn(&mut Plan) + Send + Sync,
    D: Fn(&mut Plan) + Send + Sync,
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        (self.up)(plan);
    }

    fn down(&self, plan: &mut Plan) {
        (self.down)(plan);
    }
}
