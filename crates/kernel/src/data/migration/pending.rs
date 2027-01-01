//! The "migrations pending" error of the CLI commands (internal tier, feature `host`).

use super::migrator::MigrationState;
use crate::error::Error;

/// The "database not migrated" error (`kernel.migrations_pending`) for CLI commands: states only the COUNT
/// of pending migrations and the first few names, plus the command to run. It does not list them all; a
/// brand-new database has hundreds of migrations and a multi-KB error line would hide the fix command.
/// Full list: `autoxide migrate status`.
pub fn pending_error(pending: &[MigrationState]) -> Error {
    const SHOWN: usize = 3;
    let first: Vec<String> = pending
        .iter()
        .take(SHOWN)
        .map(|state| format!("{}/{}", state.module, state.name))
        .collect();
    let more = pending.len().saturating_sub(SHOWN);
    let first =
        if more == 0 { first.join(", ") } else { format!("{}, and {more} more", first.join(", ")) };
    Error::conflict(
        "kernel.migrations_pending",
        "{count} migration(s) have not been applied to the database (first: {first}); run \
         `{program} migrate up` first, or `{program} migrate status` to list them",
    )
    .with_param("count", pending.len())
    .with_param("first", first)
}
