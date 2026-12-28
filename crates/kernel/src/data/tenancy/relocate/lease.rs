//! The hold of one party on a run, checked again before what a party that lost it must not do.

use crate::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::errors;
use super::store::{Column, Entity, Model};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::moves::extend_claim;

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
        let held = Entity::update_many()
            .col_expr(Column::RunnerUntil, Expr::value(Timestamp::now() + TERM))
            .filter(Column::Id.eq(self.run))
            .filter(Column::State.eq(self.state.as_str()))
            .filter(Column::Runner.eq(self.runner.as_str()))
            .exec(connection)
            .await?;
        if held.rows_affected != 1 {
            return Err(errors::in_progress(&self.run.to_string()));
        }
        Ok(())
    }

    /// Last thing in `transaction` before its commit: a party that lost the run commits nothing. `at_control`: the
    /// transaction is on the control database (asked before it opened: SQLite has one write connection).
    //
    // Ở database điều khiển thì ghi trong chính transaction này (nó đang giữ kết nối ghi duy nhất của SQLite), và gia hạn
    // luôn phần giữ job của lượt, để không worker nào nhận nó ngay khi khoá ghi được nhả.
    pub(super) async fn hold_to_commit<C: ConnectionTrait>(
        &self,
        transaction: &C,
        at_control: bool,
    ) -> Result<(), Error> {
        if !at_control {
            return self.hold().await;
        }
        self.hold_in(transaction).await?;
        extend_claim(transaction, &self.runner).await
    }
}
