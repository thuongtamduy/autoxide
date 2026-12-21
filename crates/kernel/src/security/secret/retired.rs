//! Root keys retired by `autoxide secrets reseal`: once every stored value of the declared columns is sealed with the
//! current key, each old master key (`AUTOXIDE_SECRET_KEY_PREVIOUS`, a key generated earlier in the database) gets a
//! mark in `kernel_secrets` of the control database — `root_key_retired:<id>`, the id a keyed hash of the key (never
//! the key). A process whose current master key carries a mark refuses every use of it (`kernel.secret_key_retired`):
//! a server restarted with the old `AUTOXIDE_SECRET_KEY` cannot seal new values with it again. An old key keeps
//! opening and verifying what it made from `AUTOXIDE_SECRET_KEY_PREVIOUS`: the mark only stops it being the current
//! key.
//!
//! The check runs once per process (`serve` runs it before it listens) and is shared by every `SecretKey` of the
//! process: a server already running when the mark is set keeps its key until it restarts. Marks are read from a
//! connection that sees every committed change (not a read replica that may lag).
//!
//! Returning to a retired key is an explicit step (`autoxide secrets reinstate-key` with it as
//! `AUTOXIDE_SECRET_KEY`, then `autoxide secrets reseal`), never a side effect of a run with a stale environment.
//! Every change of marks first takes one shared row (`root_key_retired`) in its write transaction, and `reseal` does
//! not mark when its own current key was marked meanwhile: two runs with swapped keys never retire both keys.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};

use super::{
    SIGNING_KEY_RETIRED, SecretKey, derive_from, read_key, read_named, retired_key_required,
};
use crate::database::Database;
use crate::error::Error;
use crate::time::Timestamp;

const MARK_PREFIX: &str = "root_key_retired:";

/// Row that every change of marks takes first, in its write transaction: on Postgres the row lock makes a second
/// change wait for the first to commit, then see its marks (SQLite already runs one write transaction at a time).
const MARKS_LOCK: &str = "root_key_retired";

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
        return Err(retired());
    }
    Ok(())
}

/// The current master key was retired by `autoxide secrets reseal`.
fn retired() -> Error {
    // Lỗi cấu hình người vận hành phải sửa, gọi lại không tự khỏi: 500 (như lỗi thiếu khoá của `security::keys`).
    Error::new(
        crate::error::ErrorKind::Internal,
        "kernel.secret_key_retired",
        "The root key in use (AUTOXIDE_SECRET_KEY, or the key generated earlier in the database when it is unset) \
         was retired by `{program} secrets reseal` after it encrypted every stored value with a newer key: set \
         AUTOXIDE_SECRET_KEY to the current key on every server (an old key may stay in \
         AUTOXIDE_SECRET_KEY_PREVIOUS). To return to this key on purpose, run `{program} secrets reinstate-key` with \
         it, then `{program} secrets reseal`.",
    )
}

/// Another `autoxide secrets reseal`, with a different current key, retired this run's key before it could mark.
fn superseded() -> Error {
    Error::conflict(
        "kernel.reseal_superseded",
        "Another `{program} secrets reseal` run with a different AUTOXIDE_SECRET_KEY finished first and retired this \
         run's key, so this run retired no key; stored values may now be encrypted with either key. Run `{program} \
         secrets reseal` again with the key that run kept as AUTOXIDE_SECRET_KEY (this one in \
         AUTOXIDE_SECRET_KEY_PREVIOUS).",
    )
}

/// Takes the row every change of marks takes first (see [`MARKS_LOCK`]).
async fn lock_marks<C: ConnectionTrait>(transaction: &C) -> Result<(), Error> {
    let lock = Query::insert()
        .into_table(Alias::new("kernel_secrets"))
        .columns([Alias::new("name"), Alias::new("value"), Alias::new("created_at")])
        .values([MARKS_LOCK.into(), String::new().into(), Timestamp::now().into()])
        .map_err(|error| Error::internal(format!("retired root key lock: {error}")))?
        .on_conflict(
            OnConflict::column(Alias::new("name"))
                .update_column(Alias::new("created_at"))
                .to_owned(),
        )
        .to_owned();
    transaction.execute(&lock).await?;
    Ok(())
}

impl SecretKey {
    /// `kernel.secret_key_retired` when the current master key was retired by `autoxide secrets reseal`: what every
    /// use of the key would fail with. For a server to refuse to start, and `autoxide doctor`. Generates nothing: an
    /// installation without a key yet passes. Passing settles the check for the whole process: a mark set later
    /// does not stop it. Also `kernel.secret_key_required` when `AUTOXIDE_SECRET_KEY` is unset and the generated key
    /// was removed (`autoxide secrets remove-generated-key`).
    #[autoxide_macros::unstable_pub]
    pub async fn check_current(&self) -> Result<(), Error> {
        if self.configured.is_none() && read_key(self.database.fresh_connection()).await?.is_none()
        {
            // Khoá tự sinh đã gỡ sau khi đặt biến môi trường, rồi biến môi trường lại mất: mọi việc cần khoá đều lỗi.
            if read_named(self.database.fresh_connection(), SIGNING_KEY_RETIRED).await?.is_some() {
                return Err(retired_key_required());
            }
            // Bản cài mới chưa dùng khoá lần nào: khoá sẽ sinh ra mới, không thể đã nghỉ.
            return Ok(());
        }
        self.master().await.map(|_| ())
    }

    /// Lifts the retired mark of the current master key (`autoxide secrets reinstate-key`): returning to an old key
    /// on purpose. Run `autoxide secrets reseal` with it next, so that every stored value is sealed with it and the
    /// newer key gets marked in turn. `false` when the key carried no mark.
    #[autoxide_macros::unstable_pub]
    pub async fn reinstate_current(&self) -> Result<bool, Error> {
        if self.configured.is_none() && read_key(self.database.fresh_connection()).await?.is_none()
        {
            return Ok(false);
        }
        let name = mark_of(self.master_unchecked().await?)?;
        let (database, name) = (&self.database, &name);
        let removed = database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                lock_marks(&transaction).await?;
                let delete = Query::delete()
                    .from_table(Alias::new("kernel_secrets"))
                    .and_where(Expr::col(Alias::new("name")).eq(name.as_str()))
                    .to_owned();
                let removed = transaction.execute(&delete).await?.rows_affected() > 0;
                transaction.commit().await?;
                Ok(removed)
            })
            .await?;
        if removed {
            tracing::info!("lifted the retired mark of the current root key");
        }
        Ok(removed)
    }

    /// Marks every old master key retired, in one write transaction, and names them (`old key <n> of
    /// AUTOXIDE_SECRET_KEY_PREVIOUS`, `the key generated earlier in the database`). Never the current one (its mark
    /// would stop this installation); refuses with `kernel.reseal_superseded`, marking nothing, when the current key
    /// itself was marked since this process checked it (another `reseal` with a different key finished first).
    pub(super) async fn retire_old_masters(&self) -> Result<Vec<String>, Error> {
        let current = mark_of(self.master().await?)?;
        let mut old = Vec::new();
        let mut named = Vec::new();
        for (index, key) in self.old_masters().await?.iter().enumerate() {
            let name = mark_of(key)?;
            if name == current || old.contains(&name) {
                continue;
            }
            old.push(name);
            // `old_masters`: các khoá `_PREVIOUS` theo thứ tự, rồi khoá tự sinh trong database (nếu có).
            named.push(if index < self.previous.len() {
                format!("old key {} of AUTOXIDE_SECRET_KEY_PREVIOUS", index + 1)
            } else {
                "the key generated earlier in the database".to_owned()
            });
        }
        let (database, current, old) = (&self.database, &current, &old);
        database
            .write_with_retry(move || async move {
                let transaction = database.begin_write().await?;
                lock_marks(&transaction).await?;
                // Đọc trong transaction ghi, sau khi giữ dòng khoá: thấy dấu của lượt kia vừa commit. Kiểm cả khi không có
                // khoá cũ nào: lượt này không được báo thành công khi chính khoá của nó vừa bị cho nghỉ.
                if read_named(&transaction, current).await?.is_some() {
                    return Err(superseded());
                }
                for name in old {
                    let insert = Query::insert()
                        .into_table(Alias::new("kernel_secrets"))
                        .columns([
                            Alias::new("name"),
                            Alias::new("value"),
                            Alias::new("created_at"),
                        ])
                        .values([
                            name.as_str().into(),
                            String::new().into(),
                            Timestamp::now().into(),
                        ])
                        .map_err(|error| {
                            Error::internal(format!("retired root key mark: {error}"))
                        })?
                        .on_conflict(OnConflict::column(Alias::new("name")).do_nothing().to_owned())
                        .to_owned();
                    transaction.execute(&insert).await?;
                }
                transaction.commit().await?;
                Ok(())
            })
            .await?;
        Ok(named)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource};
    use crate::data::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;

    pub(in crate::security::secret) const NEW: &[u8] = b"q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
    pub(in crate::security::secret) const OLD: &[u8] = b"Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";

    // Database thử đã chạy migration của kernel.
    pub(in crate::security::secret) async fn database(test: &TestDatabase) -> Database {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = crate::unstable::config::Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        let migrations = crate::ops::builtin::migrations();
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        database
    }

    // Lượt `reseal` đã kiểm khoá (chưa nghỉ) mà lượt khác, khoá khác, cho khoá của nó nghỉ trước lúc nó đánh dấu: từ
    // chối `kernel.reseal_superseded`, không đánh dấu gì — kể cả khi nó không có khoá cũ nào. Trên cả hai database.
    #[tokio::test]
    async fn luot_bi_luot_khac_gianh_truoc_khong_danh_dau() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let swapped = SecretKey::new(database.clone(), Some(OLD.to_vec()))
                .with_previous(vec![NEW.to_vec()]);
            let alone = SecretKey::new(database.clone(), Some(OLD.to_vec()));
            swapped.check_current().await.unwrap();
            alone.check_current().await.unwrap();
            // Lượt kia (khoá NEW) xong trước, cho OLD nghỉ.
            let winner = SecretKey::new(database.clone(), Some(NEW.to_vec()))
                .with_previous(vec![OLD.to_vec()]);
            assert_eq!(
                winner.retire_old_masters().await.unwrap(),
                vec!["old key 1 of AUTOXIDE_SECRET_KEY_PREVIOUS".to_owned()]
            );
            for late in [&swapped, &alone] {
                let error = late.retire_old_masters().await.unwrap_err();
                assert_eq!(error.code(), "kernel.reseal_superseded", "{error}");
            }
            SecretKey::new(database.clone(), Some(NEW.to_vec())).check_current().await.unwrap();
            let error = SecretKey::new(database.clone(), Some(OLD.to_vec()))
                .check_current()
                .await
                .unwrap_err();
            assert_eq!(error.code(), "kernel.secret_key_retired");
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
