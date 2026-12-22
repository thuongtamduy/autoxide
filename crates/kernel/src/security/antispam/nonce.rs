//! Phase two of anti-spam: the form token's nonce is inserted into `<module>_antispam_nonces` INSIDE the
//! module's transaction. Hitting the unique constraint means this submission was already sent (the browser was
//! clicked twice, a mobile network resent it): the module returns the earlier result instead of creating a
//! second record. This is idempotency for strangers, since `Idempotency-Key` applies only to authenticated
//! requests.

use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, OnConflict, Query};

use crate::database::Database;
use crate::error::Error;
use crate::secret::sha256;
use crate::tenancy::TenantId;

/// Longest `result` stored with a nonce, in characters.
pub(super) const RESULT_MAX: usize = 255;

/// Result of [`Checked::claim`](super::Checked::claim).
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "on `Claim::Replay` the transaction must be rolled back, or the token makes a second record"]
pub enum Claim {
    /// First time: a new submission.
    New,
    /// This token was already used: roll back and answer as the first time.
    Replay {
        /// What the first submission stored (e.g. the id of its record).
        result: Option<String>,
    },
}

pub(crate) fn table_name(module: &str) -> String {
    format!("{module}_antispam_nonces")
}

/// Whether `nonce` has already been accepted (the submission was sent before); a read, no write.
pub(crate) async fn exists<C: ConnectionTrait>(
    connection: &C,
    tenant: TenantId,
    module: &str,
    nonce: &str,
) -> Result<bool, Error> {
    let select = Query::select()
        .expr(Expr::val(1))
        .from(Alias::new(table_name(module)))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("nonce_hash")).eq(sha256(nonce)))
        .to_owned();
    Ok(connection.query_one(&select).await?.is_some())
}

/// Inserts `nonce` (hashed) with the `result` of this submission; kept until `expires_at`.
pub(crate) async fn claim<C: ConnectionTrait>(
    connection: &C,
    tenant: TenantId,
    module: &str,
    nonce: &str,
    result: Option<&str>,
    expires_at: Timestamp,
) -> Result<Claim, Error> {
    let table = Alias::new(table_name(module));
    let hash = sha256(nonce);
    let id = tenant.as_uuid();
    let insert = Query::insert()
        .into_table(table.clone())
        .columns(["tenant_id", "nonce_hash", "result", "expires_at"].map(Alias::new))
        .values_panic([
            id.into(),
            hash.as_str().into(),
            result.map(str::to_owned).into(),
            expires_at.into(),
        ])
        .on_conflict(
            OnConflict::columns([Alias::new("tenant_id"), Alias::new("nonce_hash")])
                .do_nothing()
                .to_owned(),
        )
        .to_owned();
    if connection.execute(&insert).await?.rows_affected() == 1 {
        return Ok(Claim::New);
    }
    let select = Query::select()
        .column(Alias::new("result"))
        .from(table)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(id))
        .and_where(Expr::col(Alias::new("nonce_hash")).eq(hash.as_str()))
        .to_owned();
    let result = match connection.query_one(&select).await? {
        Some(row) => row.try_get::<Option<String>>("", "result")?,
        None => None,
    };
    Ok(Claim::Replay { result })
}

/// Deletes the expired nonces of every `<module>_antispam_nonces` table of `database` (found in the catalog: modules
/// turned off included). The job worker calls it in its hourly clean-up of every database. Returns the number of rows
/// deleted.
pub(crate) async fn purge_all(database: &Database) -> Result<u64, Error> {
    let now = Timestamp::now();
    let mut deleted = 0;
    for table in crate::data::helper_rows::tables_ending_in(database, "_antispam_nonces").await? {
        // Như `throttle::purge_all`: một bảng lạ không chặn các bảng khác; kết nối ghi thô nên mỗi lô tự commit.
        // tenant-scope: dọn theo hạn mọi khách của database, không đọc dữ liệu nào ra.
        let expired = Condition::all().add(Expr::col(Alias::new("expires_at")).lt(now));
        match crate::db::delete_in_batches(
            database.write(),
            &table,
            &["tenant_id", "nonce_hash"],
            expired,
        )
        .await
        {
            Ok(count) => deleted += count,
            Err(error) => {
                tracing::warn!(table = %table, error = %error, "purging a form token table failed")
            }
        }
    }
    Ok(deleted)
}

/// Adds the steps that create the table `<module>_antispam_nonces` to `plan` (`HelperTable::AntispamNonces`).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = table_name(module);
    plan.create_table(
        Table::new(&table)
            .column(schema::uuid("tenant_id"))
            .column(schema::string_len("nonce_hash", 64))
            .column(schema::string_len_null("result", 255 /* `RESULT_MAX` */))
            .column(schema::timestamp_with_time_zone("expires_at"))
            .primary_key(["tenant_id", "nonce_hash"]),
    );
    // Job dọn quét mọi khách theo hạn.
    plan.create_index(Index::new(format!("{table}_expires_sweep_idx")).on(&table, ["expires_at"]));
}

/// Adds the step that drops the table `<module>_antispam_nonces` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(table_name(module));
}
