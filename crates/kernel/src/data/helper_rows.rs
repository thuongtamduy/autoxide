//! Finding every module's copy of a kernel helper table (`<module>_throttle`, `<module>_antispam_nonces`), for the
//! clean-up the job worker does in all of them.

use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait as _, DbBackend};

use crate::database::Database;
use crate::error::Error;

/// The tables of `database` whose name is a module name (lowercase letters, digits and `_`) followed by `suffix`, in
/// name order: modules turned off included. Reads only the catalog (`information_schema` / `sqlite_master`).
pub(crate) async fn tables_ending_in(
    database: &Database,
    suffix: &str,
) -> Result<Vec<String>, Error> {
    let read = database.read();
    let mut query = Query::select();
    match read.get_database_backend() {
        DbBackend::Postgres => {
            query
                // `::text`: `table_name` is an `information_schema` identifier type, not read as a string.
                .expr_as(Expr::cust("table_name::text"), Alias::new("name"))
                .from((Alias::new("information_schema"), Alias::new("tables")))
                .and_where(Expr::col(Alias::new("table_schema")).eq(Expr::cust("CURRENT_SCHEMA()")))
                .and_where(Expr::col(Alias::new("table_type")).eq("BASE TABLE"));
        }
        DbBackend::Sqlite => {
            query
                .column(Alias::new("name"))
                .from(Alias::new("sqlite_master"))
                .and_where(Expr::col(Alias::new("type")).eq("table"));
        }
        other => {
            return Err(Error::internal(format!(
                "listing helper tables is not supported on {}",
                other.as_str()
            )));
        }
    }
    let mut tables = Vec::new();
    for row in read.query_all(&query).await? {
        let name: String = row.try_get("", "name")?;
        let module = name.strip_suffix(suffix).unwrap_or_default();
        let plain = module
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if !module.is_empty() && plain {
            tables.push(name);
        }
    }
    tables.sort();
    Ok(tables)
}
