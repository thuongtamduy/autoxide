//! Root keys retired by `autoxide secrets reseal`: once every stored value is sealed with the current key, each old
//! master key (`AUTOXIDE_SECRET_KEY_PREVIOUS`, a key generated earlier in the database) gets a mark in
//! `kernel_secrets` — `root_key_retired:<id>`, the id a keyed hash of the key (never the key). A process whose
//! current master key carries a mark refuses every use of it (`kernel.secret_key_retired`): a server restarted with
//! the old `AUTOXIDE_SECRET_KEY` cannot seal new values with it again. A process already running before the mark keeps
//! its key until it restarts (the mark is read once per process), so set the new key on every server, restart them,
//! then reseal. A run of `autoxide secrets reseal` that succeeds with a retired key as `AUTOXIDE_SECRET_KEY` brings it
//! back on purpose (a rollback); a run that fails changes no mark. Marks are read from a connection that sees every
//! committed change (not a read replica that may lag).

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};

use super::{Sealer, SecretKey, derive_from, read_named};
use crate::database::Database;
use crate::error::Error;
use crate::time::Timestamp;

const MARK_PREFIX: &str = "root_key_retired:";

/// Name of the mark of `master`: a keyed hash (the master key itself never leaves the process).
fn mark_of(master: &[u8]) -> Result<String, Error> {
    // Byte 0 trong nhãn: không trùng được nhãn nào module truyền cho `derive` (khoá thật không bao giờ là dấu này).
    let id = derive_from(master, "kernel\0root_key_retired")?;
    let hex: String = id.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{MARK_PREFIX}{hex}"))
}

/// `kernel.secret_key_retired` when `master` carries a mark.
pub(super) async fn refuse_if_retired(database: &Database, master: &[u8]) -> Result<(), Error> {
    if read_named(database.fresh_connection(), &mark_of(master)?).await?.is_some() {
        return Err(Error::unavailable(
            "kernel.secret_key_retired",
            "AUTOXIDE_SECRET_KEY is a root key that `autoxide secrets reseal` retired after encrypting every stored \
             value with a newer one: set AUTOXIDE_SECRET_KEY to the current key (the old one may stay in \
             AUTOXIDE_SECRET_KEY_PREVIOUS). To return to this key on purpose, run `autoxide secrets reseal` with it.",
        ));
    }
    Ok(())
}

impl SecretKey {
    /// `kernel.secret_key_retired` when the current master key was retired by `autoxide secrets reseal`: what every
    /// use of the key would fail with. For a server to refuse to start, and `autoxide doctor`. Generates nothing: an
    /// installation without a key yet passes.
    #[autoxide_macros::unstable_pub]
    pub async fn check_current(&self) -> Result<(), Error> {
        let master = match &self.configured {
            Some(configured) => configured.to_vec(),
            None => match super::read_key(self.database.fresh_connection()).await? {
                Some(stored) => stored,
                None => return Ok(()),
            },
        };
        refuse_if_retired(&self.database, &master).await
    }

    /// The sealer of [`SecretKey::sealer`] without the retired-mark check: `reseal` with a retired key (a rollback)
    /// works, and only lifts the mark once it succeeds.
    pub(super) async fn sealer_unchecked(&self) -> Result<Sealer, Error> {
        let purpose = crate::security::seal::PURPOSE;
        let current = derive_from(self.master_unchecked().await?, purpose)?;
        let mut previous = Vec::new();
        for old in self.old_masters().await? {
            previous.push(derive_from(old, purpose)?);
        }
        Sealer::new(current, previous)
    }

    /// Removes the mark of the current master key (it is current again: a rollback).
    pub(super) async fn unretire_current(&self) -> Result<(), Error> {
        let name = mark_of(self.master_unchecked().await?)?;
        let delete = Query::delete()
            .from_table(Alias::new("kernel_secrets"))
            .and_where(Expr::col(Alias::new("name")).eq(name))
            .to_owned();
        self.database.write().execute(&delete).await?;
        Ok(())
    }

    /// Marks every old master key retired (the current one never: its mark would stop this installation).
    pub(super) async fn retire_old_masters(&self) -> Result<(), Error> {
        let current = mark_of(self.master_unchecked().await?)?;
        for old in self.old_masters().await? {
            let name = mark_of(old)?;
            if name == current {
                continue;
            }
            let insert = Query::insert()
                .into_table(Alias::new("kernel_secrets"))
                .columns([Alias::new("name"), Alias::new("value"), Alias::new("created_at")])
                .values([name.into(), String::new().into(), Timestamp::now().into()])
                .map_err(|error| Error::internal(format!("retired root key mark: {error}")))?
                .on_conflict(OnConflict::column(Alias::new("name")).do_nothing().to_owned())
                .to_owned();
            self.database.write().execute(&insert).await?;
        }
        Ok(())
    }
}
