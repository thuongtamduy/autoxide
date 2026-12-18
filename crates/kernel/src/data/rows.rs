//! Row locks for kernel code still written on SeaORM: one way when several requests edit the same row.
//!
//! Two tools, behaving the same on SQLite and Postgres:
//!
//! - [`lock_one`]: read a row and **lock it until the write transaction ends**. Postgres: `SELECT … FOR UPDATE`;
//!   another transaction that wants to lock or edit the same row waits for this one to finish, then sees the
//!   new value. SQLite: a plain `SELECT` is enough, because every write transaction opened with
//!   [`Database::begin_write`](crate::database::Database::begin_write) (`BEGIN IMMEDIATE`) holds the write
//!   permission on the whole database from start to end, so nobody can interleave. Use it when you must read,
//!   check, then write (loop check in a tree, check a permission is still valid…).
//! - [`lock_key`]: lock by name until the write transaction ends, when there is no stable row to lock.
//!
//! Lock order against deadlock: when a transaction locks several rows, always lock in the same order (e.g.
//! ascending ID), and lock before writing. Two transactions that lock A then B and B then A would wait for
//! each other forever; Postgres detects it and cancels one side with error `40P01` (see
//! [`Database::write_with_retry`](crate::database::Database::write_with_retry)).

use sea_orm::{ConnectionTrait, DbBackend, DbErr, EntityTrait, QuerySelect, Select};
use sha2::{Digest as _, Sha256};

/// Reads and locks the row that `select` picks (at most one row, e.g. `Entity::find_by_id(id)` with a
/// condition), until the end of `transaction`. `None`: no row matches, including when the row was just
/// changed by another transaction so it no longer matches (Postgres waits for that transaction to finish,
/// then re-evaluates the condition).
pub(crate) async fn lock_one<E: EntityTrait, C: ConnectionTrait>(
    transaction: &C,
    select: Select<E>,
) -> Result<Option<E::Model>, DbErr> {
    select.lock_exclusive().one(transaction).await
}

/// Locks **by name** until the end of the write `transaction`: when two transactions lock the same `key`,
/// the later one waits for the earlier one to commit / roll back. Use it when the work to serialize is not
/// tied to an existing row, e.g. "every recompute of (tenant, language)" when no row exists yet, or when rows
/// are deleted / re-inserted (ID changes) midway so a row lock no longer reliably hits. After taking the
/// lock, re-read everything you need to check: a fresh read sees what earlier transactions committed.
///
/// Postgres: `pg_advisory_xact_lock` with a 64-bit number taken from the SHA-256 of `key` (a collision
/// between two different names only causes an unneeded wait, not a wrong result). SQLite: does nothing; the
/// write transaction opened with [`Database::begin_write`](crate::database::Database::begin_write)
/// (`BEGIN IMMEDIATE`) already holds the write permission on the whole database. `transaction` must be a
/// WRITE transaction (outside a transaction, the Postgres lock is released right after the statement). A
/// transaction that holds several locks always takes them in the same order (e.g. ascending name) to avoid
/// deadlock. Prefix the name with the module (`notes.rename:<…>`).
pub(crate) async fn lock_key<C: ConnectionTrait>(transaction: &C, key: &str) -> Result<(), DbErr> {
    let backend = transaction.get_database_backend();
    if backend != DbBackend::Postgres {
        return Ok(());
    }
    transaction
        .execute_raw(crate::database::statement(
            backend,
            "SELECT pg_advisory_xact_lock($1)",
            [key_number(key).into()],
        ))
        .await?;
    Ok(())
}

/// Advisory lock number of `key`: the first 8 bytes of its SHA-256, identical on every machine and version.
fn key_number(key: &str) -> i64 {
    let digest = Sha256::digest(key.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    i64::from_be_bytes(bytes)
}
