//! The hold of one party on a run, checked again before what a party that lost it must not do.

use crate::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, UpdateMany,
};
use uuid::Uuid;

use super::errors;
use super::store::{Column, Entity, Model};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::moves::{Holder, commit_held};
use crate::transfer::same_database;

/// A party holds a run for at most this long without extending.
pub(super) const TERM: SignedDuration = SignedDuration::from_secs(120);

/// Party `runner` working on a run in one of its states.
#[derive(Clone)]
pub(super) struct Lease {
    control: Database,
    run: Uuid,
    state: String,
    runner: String,
}

impl Lease {
    pub(super) fn of(control: &Database, row: &Model, runner: &str) -> Self {
        Lease {
            control: control.clone(),
            run: row.id,
            state: row.state.clone(),
            runner: runner.to_owned(),
        }
    }

    /// Renews the lease while this party is the last that took the run (same state, same runner); an error
    /// `in_progress` when another party took it over. Asked before work outside the control database that a stale party
    /// must not do. Never while a write transaction on the control database is open (see [`hold_in`](Self::hold_in)).
    pub(super) async fn hold(&self) -> Result<(), Error> {
        self.hold_in(self.control.write()).await
    }

    /// [`hold`](Self::hold) through `connection`, the control database or a transaction on it.
    //
    // Hạn đã qua mà chưa ai giành thì vẫn là của bên này: câu ghi và lần giành đều đổi cùng một dòng, không cùng qua được.
    // Trên SQLite bước chép vào database chính giữ kết nối ghi duy nhất lâu hơn hạn, không gia hạn được giữa chừng.
    pub(super) async fn hold_in<C: ConnectionTrait>(&self, connection: &C) -> Result<(), Error> {
        if self.extension().exec(connection).await?.rows_affected != 1 {
            return Err(self.lost());
        }
        Ok(())
    }

    /// Commits `transaction` only while this party holds the run (`commit_held`). `at_control`: the transaction is on the
    /// control database, asked before it opened.
    pub(super) async fn commit(
        &self,
        transaction: DatabaseTransaction,
        at_control: bool,
    ) -> Result<(), Error> {
        let (held, lost) = (self.extension(), self.lost());
        commit_held(&self.control, transaction, at_control, &self.runner, held, lost).await
    }

    /// Whether `database` is the control database, to ask before a transaction on it opens (SQLite has one write
    /// connection).
    pub(super) async fn at_control(&self, database: &Database) -> Result<bool, Error> {
        same_database(&self.control, database)
            .await
            .map_err(|error| Error::internal(error.to_string()))
    }

    fn extension(&self) -> UpdateMany<Entity> {
        Entity::update_many()
            .col_expr(Column::RunnerUntil, Expr::value(Timestamp::now() + TERM))
            .filter(Column::Id.eq(self.run))
            .filter(Column::State.eq(self.state.as_str()))
            .filter(Column::Runner.eq(self.runner.as_str()))
    }

    fn lost(&self) -> Error {
        errors::in_progress(&self.run.to_string())
    }
}

#[async_trait::async_trait]
impl Holder for Lease {
    async fn still_held(&self) -> Result<(), Error> {
        self.hold().await
    }
}
