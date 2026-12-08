//! The file a tracked job wrote (the list export, step 51 P16): recorded on the job's row with its retention deadline,
//! dropped from it once the daily cleanup deleted the file.

use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::ExprTrait as _;
use sea_orm::sea_query::{Alias, Expr, Order, Query as SqlQuery};
use uuid::Uuid;

use super::{JobFile, TABLE};
use crate::error::Error;

/// The file the job just wrote (the list export, P16).
pub(crate) async fn set_file<C: ConnectionTrait>(
    connection: &C,
    id: Uuid,
    file: &JobFile,
) -> Result<(), Error> {
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("file_name"), file.name.clone())
        .value(Alias::new("file_size"), file.size)
        .value(Alias::new("file_expires_at"), file.expires_at)
        .value(Alias::new("updated_at"), crate::job::queue::now())
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    connection.execute(&update).await?;
    Ok(())
}

/// Drops a deleted file from the row of job `id`.
pub(crate) async fn clear_file<C: ConnectionTrait>(connection: &C, id: Uuid) -> Result<(), Error> {
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("file_name"), Option::<String>::None)
        .value(Alias::new("file_size"), Option::<i64>::None)
        .value(Alias::new("file_expires_at"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    connection.execute(&update).await?;
    Ok(())
}

/// A job's file past its retention deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExpiredFile {
    pub tenant: Uuid,
    pub id: Uuid,
}

/// At most `limit` files of this database expiring at or before `at`, the oldest deadline first, leaving out the jobs
/// in `skip` (files the cleanup could not delete in this pass: they do not hold back the ones after them).
pub(crate) async fn expired_files(
    database: &crate::database::Database,
    at: Timestamp,
    skip: &[Uuid],
    limit: u64,
) -> Result<Vec<ExpiredFile>, Error> {
    // tenant-scope: dọn file hết hạn của mọi khách trên database này; trả (khách, job) để dọn đúng kho của khách.
    let mut select = SqlQuery::select();
    select
        .columns(["tenant_id", "id"])
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("file_expires_at")).lte(at))
        // Index `kernel_job_runs_file_sweep_idx` (`file_expires_at`): lọc và sắp cùng cột; `id` chỉ phân thứ tự các
        // dòng cùng hạn. Dòng có file thì có hạn (`file_expires_at` chỉ NULL khi không có file, bị lọc ở trên).
        .order_by(Alias::new("file_expires_at"), Order::Asc)
        .order_by(Alias::new("id"), Order::Asc)
        .limit(limit);
    if !skip.is_empty() {
        select.and_where(Expr::col(Alias::new("id")).is_not_in(skip.iter().copied()));
    }
    // Dòng đọc ở đây dẫn tới lần xoá file và ghi lại dòng, và lượt dọn quyết "hết việc" theo nó: đọc bản vừa commit,
    // không đọc bản sao có thể trễ (trễ thì thấy lại dòng vừa dọn).
    let rows = database.fresh_connection().query_all(&select).await?;
    rows.iter()
        .map(|row| {
            Ok(ExpiredFile { tenant: row.try_get("", "tenant_id")?, id: row.try_get("", "id")? })
        })
        .collect()
}
