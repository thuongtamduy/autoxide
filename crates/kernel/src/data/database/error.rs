//! The error of opening a database (internal tier: `autoxide_kernel::host::database::DatabaseError`).

use std::fmt;

/// Error when opening a database connection.
#[derive(Debug)]
pub struct DatabaseError(pub(crate) String);

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "database: {}", self.0)
    }
}

impl std::error::Error for DatabaseError {}
