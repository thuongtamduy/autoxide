//! Time in Autoxide: [`Timestamp`] (a point in time, UTC) and [`Date`] (a calendar
//! day, no time of day), built on `jiff`.
//!
//! Why the kernel wraps the library's types instead of letting modules use them directly:
//!
//! - **The on-disk form does not change.** Time columns used to be written with `chrono` through `sqlx`:
//!   SQLite stores the string `2026-11-21T10:00:00.123456+00:00` (fraction of 0, 3, 6 or 9 digits, suffix
//!   `+00:00`), Postgres stores `timestamptz`. The `jiff` / `time` support built into `sqlx` / `sea-query`
//!   writes SQLite in another form (`…Z`, trailing zeros cut), and SQLite compares times as strings — mixing
//!   the two forms gives wrong ordering and range filtering. The types here encode the old form themselves
//!   (see `sql.rs`), so old and new data in the same column still compare correctly.
//! - **JSON does not change**: RFC 3339, UTC, suffix `Z`, fraction of 0/3/6/9 digits — as `chrono` returned before.
//! - **OpenAPI does not change**: `utoipa` recognizes the types by NAME (`Timestamp` → `string`, `date-time`;
//!   `Date` → `string`, `date`), so nothing more needs declaring on each field.
//! - **Both databases behave the same**: [`Timestamp::now`] truncates to microseconds — Postgres's precision
//!   — so a value just created in memory equals the value read back from either database.
//!
//! **Hand-written SQL:** values are written as strings together with the type name `timestamptz` / `date`;
//! Postgres accepts them only when the statement carries that type name (`$1::"timestamptz"`). The SeaORM /
//! sea-query builders insert it themselves; hand-written statements are built with
//! `autoxide_kernel::database::statement` (the `raw-statement` rule of `cargo xtask check` rejects
//! `Statement::from_sql_and_values`). Do not write `CAST(? AS timestamptz)` yourself: SQLite reads an unknown
//! type as a number.
//!
//! Spans and the civil calendar have kernel types too: [`Duration`]
//! (signed, microseconds), [`TimeZone`], [`TimeOfDay`], [`Weekday`], [`DateTime`]. Module code uses these, not
//! `jiff`: the library stays inside the kernel. The re-export [`SignedDuration`] is the old path, kept until the test
//! kit and the remaining tests have moved to [`Duration`].
//!
//! `chrono` / `chrono-tz` have been removed entirely; tests compare against `chrono` values recorded in `time/golden.json`.

mod civil;
mod date;
mod duration;
mod format;
mod sql;
mod timestamp;

#[cfg(test)]
mod tests;

use std::fmt;

pub use civil::{DateTime, TimeOfDay, TimeZone, Weekday, Zone};
pub use date::Date;
pub use duration::Duration;
/// Old path: `jiff`'s signed duration. Use [`Duration`]; kept until the last module has moved.
pub use jiff::SignedDuration;
pub use timestamp::Timestamp;

/// Number of fractional digits of the seconds when writing RFC 3339 (like `chrono::SecondsFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Precision {
    /// No fraction.
    Seconds,
    /// 3 digits.
    Millis,
    /// 6 digits.
    Micros,
    /// 9 digits.
    Nanos,
    /// None, or 3, 6, 9 digits depending on the value (`SecondsFormat::AutoSi`).
    Auto,
}

/// A unit to cut a [`Timestamp`] down to ([`Timestamp::truncate_to`]): everything smaller is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeUnit {
    /// Millionths of a second: the precision both databases store.
    Microsecond,
    /// Thousandths of a second.
    Millisecond,
    /// Whole seconds.
    Second,
    /// Whole minutes.
    Minute,
    /// Whole hours.
    Hour,
}

impl TimeUnit {
    pub(crate) fn to_jiff(self) -> jiff::Unit {
        match self {
            TimeUnit::Microsecond => jiff::Unit::Microsecond,
            TimeUnit::Millisecond => jiff::Unit::Millisecond,
            TimeUnit::Second => jiff::Unit::Second,
            TimeUnit::Minute => jiff::Unit::Minute,
            TimeUnit::Hour => jiff::Unit::Hour,
        }
    }
}

/// A string that cannot be read as a point in time or a date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    input: String,
    expected: &'static str,
}

impl ParseError {
    fn new(input: &str, expected: &'static str) -> Self {
        // Giữ tối đa 64 ký tự của đầu vào: đủ để biết sai ở đâu, không chép cả thân request vào log.
        ParseError { input: input.chars().take(64).collect(), expected }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not {}", self.input, self.expected)
    }
}

impl std::error::Error for ParseError {}
