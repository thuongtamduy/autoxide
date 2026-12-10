// Loại lượt của `kernel_migration_runs`: `placements` (migrate các placement — lệnh,
// API, lúc khởi động), `rollback`, `upgrade` (phần placement của `autoxide upgrade`); kèm phiên bản đi và đến của lượt nâng / lùi.

/// Kind of a placement migration run.
pub(crate) const PLACEMENTS: &str = "placements";
/// Kind of a rollback run.
pub(crate) const ROLLBACK: &str = "rollback";
/// Kind of the placement part of `autoxide upgrade`.
pub(crate) const UPGRADE: &str = "upgrade";
