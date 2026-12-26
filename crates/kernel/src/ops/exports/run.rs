//! The job `kernel.run_export`: reads the exporter's rows page after page as the person who started the run, and streams
//! them into the file storage. The run ends in one guarded update (`status = 'running'` and this attempt): a run deleted
//! meanwhile, or taken over by a later attempt, changes nothing and its file is deleted.

use std::sync::Arc;

use futures_util::StreamExt as _;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::reach::Reach;
use super::rows::ExportRunRow;
use super::service::{
    ExportFinished, ExportService, RunExport, exporter_not_found, open_states, subject,
};
use super::{CatalogExporter, ExportContext, ExportFilters, ExportHandler, files};
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::Actor;
use crate::job::defer::Deferred;
use crate::job::{JobContext, JobHandler};
use crate::ops::imports::csv;
use crate::ops::imports::message::Failure;
use crate::pagination::{MAX_LIMIT, PageQuery, PageRequest};
use crate::storage::Storage as _;
use crate::stream::ByteStream;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// How long a run the tenant's plan blocks waits before it checks again.
const PLAN_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// Pages waiting for the storage: more would only fill the memory.
const PAGES_AHEAD: usize = 2;

/// Pages without a row in a row before the module's cursor is taken to go in circles.
const EMPTY_PAGES: u32 = 1000;

/// The runner of `kernel.run_export`.
pub(crate) struct ExportRunner(pub(crate) Arc<ExportService>);

/// Why a run stopped before its end.
enum Stop {
    /// The run was deleted, or a later attempt took it over: leave it as it is.
    Gone,
    /// The storage stopped reading: its own error says why.
    Closed,
    /// The run fails, trying again cannot help.
    Fail(Failure),
    /// A passing problem (database, storage, server): the job runs again and starts the file again.
    Retry(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Stop::Retry(error)
    }
}

/// The run fails with `error`: its code and sentence are what the person reads.
fn failed(error: &Error) -> Stop {
    Failure::of(error).map_or_else(Stop::Retry, Stop::Fail)
}

/// `error` of a check or of the module: a server error is tried again, a refusal ends the run.
fn refused(error: Error) -> Stop {
    if error.kind().status() >= 500 { Stop::Retry(error) } else { failed(&error) }
}

/// What the module's handler answered. When the run has filters (`filtered`) its words are not kept: they may repeat a value
/// the person filtered by, and the failure is shown to whoever manages the exports, the error of a job to operators.
fn handler_refused(error: Error, filtered: bool) -> Stop {
    // Hoãn và "khách đang dời" là tín hiệu cho hàng đợi, không phải lỗi của lượt. Dựng lại từ đầu: bản module trả có thể kèm chữ
    // của nó.
    if let Some(deferred) = Deferred::of(&error) {
        return Stop::Retry(deferred.into());
    }
    if error.code() == "tenant_moving" {
        return Stop::Retry(crate::tenancy::errors::tenant_moving());
    }
    if !filtered {
        return refused(error);
    }
    let again = error.kind().status() >= 500;
    let told = if error.is_unexplained() {
        Error::internal(
            "an export handler failed; the cause is left out, as it may repeat the filters of the run",
        )
    } else {
        error.without_values(Error::conflict(
            "export_handler_failed",
            "The module that writes this export stopped it. Its reason is left out, as it may repeat the filters of \
             the export; start the export again without filters to read it.",
        ))
    };
    if again { Stop::Retry(told) } else { failed(&told) }
}

#[async_trait::async_trait]
impl JobHandler for ExportRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RunExport =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.clone().ok_or_else(|| Error::internal("an export job without a tenant"))?;
        match run(&self.0, &tenant, &payload).await {
            Ok(()) | Err(Stop::Gone) => Ok(()),
            Err(Stop::Closed) => Err(Error::internal("the file storage stopped reading")),
            Err(Stop::Fail(failure)) => fail(&self.0, &tenant, &payload, &failure, None).await,
            Err(Stop::Retry(error)) => Err(error),
        }
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::warn!(error, "export job gave up");
        let (Ok(payload), Some(tenant)) =
            (serde_json::from_value::<RunExport>(job.payload.clone()), job.tenant.clone())
        else {
            return;
        };
        let ended = match Failure::of(&server_failed()) {
            Ok(failure) => fail(&self.0, &tenant, &payload, &failure, None).await,
            Err(error) => Err(error),
        };
        if let Err(error) = ended {
            tracing::warn!(export_id = %payload.export_id, error = %error, "cannot mark a failed export");
        }
    }
}

/// The run failed because of the server or the module, not of the person.
fn server_failed() -> Error {
    Error::unavailable(
        "export_job_failed",
        "The export stopped after repeated errors on the server; start it again.",
    )
}

/// Marks the export of `payload` failed (if it has not ended, and still belongs to `attempt` when given), records the
/// event and deletes what was written.
async fn fail(
    service: &ExportService,
    tenant: &TenantContext,
    payload: &RunExport,
    failure: &Failure,
    attempt: Option<Uuid>,
) -> Result<(), Error> {
    let id = payload.export_id;
    let transaction = tenant.db().begin_write().await?;
    let now = Timestamp::now();
    let mut update = transaction
        .update::<ExportRunRow>()
        .set(ExportRunRow::STATUS, "failed".to_owned())
        .set(ExportRunRow::ERROR_CODE, Some(failure.code.clone()))
        .set(ExportRunRow::ERROR_MESSAGE, Some(failure.sentence.message.clone()))
        .set(ExportRunRow::ERROR_PARAMS, failure.sentence.params.clone())
        .set(ExportRunRow::REACH, None)
        .set(ExportRunRow::FINISHED_AT, Some(now))
        .set(ExportRunRow::UPDATED_AT, now)
        .filter(ExportRunRow::ID.eq(id))
        .filter(ExportRunRow::STATUS.is_in(open_states()));
    if attempt.is_some() {
        update = update.filter(ExportRunRow::ATTEMPT.eq(attempt));
    }
    let ended = update.returning().await?;
    let Some(row) = ended.into_iter().next() else { return transaction.rollback().await };
    let actor = Actor::from(&payload.principal.restore());
    service.outbox.record(&transaction, tenant, actor, subject(id), &finished(&row)).await?;
    transaction.commit().await?;
    tracing::info!(export_id = %id, code = failure.code, "export failed");
    // Xoá lỗi thì job dọn của khách quét kho tìm file không còn lượt nào cần.
    if let Err(error) = discard(service, tenant, id).await {
        tracing::warn!(export_id = %id, error = %error, "cannot delete the file of a failed export");
    }
    Ok(())
}

async fn discard(service: &ExportService, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    files::delete_run(&*files::store(&service.databases, tenant)?, id).await
}

/// The event of a run that ended as `row` says.
fn finished(row: &ExportRunRow) -> ExportFinished {
    ExportFinished {
        export_id: row.id,
        exporter: row.exporter.clone(),
        status: row.status.clone(),
        rows_written: row.rows_written,
        file_size: row.file_size,
        error_code: row.error_code.clone(),
        requested_by: Some(row.created_by),
    }
}

/// One attempt at one export.
struct Attempt<'a> {
    service: &'a ExportService,
    payload: &'a RunExport,
    found: CatalogExporter,
    handler: Arc<dyn ExportHandler>,
    /// What the file may hold, taken before the first page.
    reach: Reach,
    /// When this attempt started: the file is kept from here, as what ended since is looked for from here.
    started: Timestamp,
    context: ExportContext,
    attempt: Uuid,
}

async fn run(
    service: &ExportService,
    tenant: &TenantContext,
    payload: &RunExport,
) -> Result<(), Stop> {
    let id = payload.export_id;
    // `read_latest`: quyết "còn việc hay không" phải đọc bản vừa commit (bản sao trễ có thể chưa thấy lệnh xoá).
    let row = tenant
        .db()
        .read_latest()
        .find::<ExportRunRow>()
        .filter(ExportRunRow::ID.eq(id))
        .one()
        .await?
        .filter(|row| open_states().contains(&row.status))
        .ok_or(Stop::Gone)?;
    let (found, handler) = service
        .exporters
        .get(&row.exporter)?
        .ok_or_else(|| failed(&exporter_not_found(&row.exporter)))?;
    let filters = filters(&found, &row)?;
    plan_allows(service, tenant, &found).await?;
    // Lấy giờ TRƯỚC khi kiểm: thứ mất đi đúng lúc này vẫn bị thấy ở lần kiểm sau.
    let now = Timestamp::now();
    let person = service.check_again(tenant, &payload.principal, &found).await.map_err(refused)?;
    let reach = Reach::of(tenant, &person, now).await?;
    let store = files::store(&service.databases, tenant)?;
    let attempt = Uuid::now_v7();
    let transaction = tenant.db().begin_write().await?;
    let started = transaction
        .update::<ExportRunRow>()
        .set(ExportRunRow::STATUS, "running".to_owned())
        .set(ExportRunRow::ATTEMPT, Some(attempt))
        .set(ExportRunRow::REACH, Some(serde_json::to_string(&reach).map_err(Error::internal)?))
        .set(ExportRunRow::ROWS_WRITTEN, 0)
        // Lượt chờ lâu mới tới lượt chạy: hạn tính lại từ đây, để job dọn không xoá nó giữa lúc chạy.
        .set(ExportRunRow::EXPIRES_AT, now + service.settings.retention())
        .set(ExportRunRow::STARTED_AT, Some(row.started_at.unwrap_or(now)))
        .set(ExportRunRow::UPDATED_AT, now)
        .filter(ExportRunRow::ID.eq(id))
        .filter(ExportRunRow::STATUS.is_in(open_states()))
        .exec()
        .await?;
    transaction.commit().await?;
    if started == 0 {
        return Err(Stop::Gone);
    }
    // File của lần chạy trước (chết giữa chừng): không ai cần nữa.
    if let Some(earlier) = row.attempt
        && let Err(error) = store.delete(&files::key(id, earlier)).await
    {
        tracing::warn!(export_id = %id, error = %error, "cannot delete the file of an earlier attempt");
    }
    let context = ExportContext::new(tenant.clone(), person, id, filters);
    let mut running =
        Attempt { service, payload, found, handler, reach, started: now, context, attempt };
    match running.go().await {
        // Chỉ kết thúc lượt còn là của lần chạy này: một lần chạy sau đã giành thì lượt là của nó.
        Err(Stop::Fail(failure)) => {
            Ok(fail(service, tenant, payload, &failure, Some(attempt)).await?)
        }
        other => other,
    }
}

/// The filters `row` was started with, checked again: the exporter may have changed since (an upgrade while the run waited).
/// One it no longer takes ends the run, as leaving it out would write a wider file than the person asked for.
fn filters(found: &CatalogExporter, row: &ExportRunRow) -> Result<ExportFilters, Stop> {
    let changed = || {
        failed(&Error::conflict(
            "export_filters_changed",
            "The exporter no longer takes the filters this export was started with. Start it again with the filters \
             the exporter has now.",
        ))
    };
    let given = row.given_filters().ok_or_else(changed)?;
    ExportFilters::read(&found.declared, &given).map_err(|_| changed())
}

/// The tenant's plan still has the exporter's module; a blocked run is put off without counting an attempt.
async fn plan_allows(
    service: &ExportService,
    tenant: &TenantContext,
    found: &CatalogExporter,
) -> Result<(), Stop> {
    match service.entitlements.admit_module(tenant.id(), found.module, false).await {
        Err(error) if error.code() == "module_not_enabled" => {
            Err(Stop::Retry(Deferred::by(PLAN_WAIT).into()))
        }
        other => other.map_err(Stop::Retry),
    }
}

impl Attempt<'_> {
    async fn go(&mut self) -> Result<(), Stop> {
        let tenant = self.context.tenant().clone();
        let store = files::store(&self.service.databases, &tenant)?;
        let key = files::key(self.payload.export_id, self.attempt);
        let (sender, receiver) = mpsc::channel(PAGES_AHEAD);
        // `unfold`: biến đầu nhận của kênh thành luồng byte cho nơi lưu đọc dần.
        let content: ByteStream = futures_util::stream::unfold(receiver, |mut receiver| async {
            receiver.recv().await.map(|item| (item, receiver))
        })
        .boxed();
        let produce = async {
            let written = self.produce(&sender).await;
            if written.is_err() {
                // Luồng kết thúc bằng lỗi: nơi lưu bỏ phần đã nhận, không để lại file cụt trông như đủ.
                let _ = sender.send(Err(Error::internal("the export stopped"))).await;
            }
            // Đóng kênh: nơi lưu biết đã hết nội dung.
            drop(sender);
            written
        };
        let (stored, written) = tokio::join!(store.put(&key, content), produce);
        let written = match (written, stored) {
            (Ok(rows), Ok(size)) => Ok((rows, size)),
            (Ok(_) | Err(Stop::Closed), Err(error)) => Err(Stop::Retry(error)),
            (Err(stop), _) => Err(stop),
        };
        let ended = match written {
            // Lỗi ở chính bước kết thúc thì KHÔNG xoá file: lần commit có thể đã thành công. Job chạy lại sẽ thấy lượt đã xong,
            // hay bắt đầu lần mới và xoá file này.
            Ok((rows, size)) => match self.finish(rows, size).await? {
                true => return Ok(()),
                false => Err(Stop::Gone),
            },
            Err(stop) => Err(stop),
        };
        if let Err(error) = store.delete(&key).await {
            tracing::warn!(export_id = %self.payload.export_id, error = %error, "cannot delete the file of a stopped export");
        }
        ended
    }

    /// Sends the header line, then every page; returns the number of rows.
    async fn produce(
        &mut self,
        sender: &mpsc::Sender<Result<bytes::Bytes, Error>>,
    ) -> Result<i64, Stop> {
        let send = async |text: String| {
            sender.send(Ok(bytes::Bytes::from(text))).await.map_err(|_| Stop::Closed)
        };
        let columns = self.found.declared.columns();
        // BOM UTF-8 ở đầu: thiếu nó Excel đọc chữ có dấu thành ký tự lạ. Khung nhập bỏ qua BOM.
        let names = csv::line(columns.iter().map(|column| column.name()));
        send(format!("\u{feff}{names}")).await?;
        let max = self.service.settings.max_rows;
        let (mut rows, mut cursor): (i64, Option<String>) = (0, None);
        let mut empty = 0;
        loop {
            let query =
                PageQuery::new(Some(MAX_LIMIT.to_string()), cursor.clone(), Some("asc".to_owned()));
            // Đọc bộ lọc ở trang trước không tính: handler chỉ lọc trang đầu thì các trang sau rộng hơn.
            self.context.filters().next_page();
            let page = self
                .handler
                .page(&self.context, &PageRequest::try_from(query)?)
                .await
                .map_err(|error| handler_refused(error, !self.context.filters().is_empty()))?;
            // Handler quên áp một bộ lọc thì file rộng hơn điều người xuất xin mà trông như đúng. Trang rỗng thì thôi: handler có thể
            // biết trước là không có dòng nào.
            if let Some(name) = self.context.filters().unread().filter(|_| !page.data.is_empty()) {
                // Lỗi của module, chạy lại vẫn thế: kết thúc ngay, không bắt người xuất chờ hết lượt thử.
                tracing::error!(
                    export_id = %self.payload.export_id, exporter = self.found.declared.key(), filter = name,
                    "an export handler gave rows without reading a filter the person asked for"
                );
                return Err(failed(&server_failed()));
            }
            empty = if page.data.is_empty() { empty + 1 } else { 0 };
            rows = rows.saturating_add(i64::try_from(page.data.len()).unwrap_or(i64::MAX));
            if u64::try_from(rows).unwrap_or(u64::MAX) > max {
                return Err(failed(
                    &Error::conflict(
                        "export_too_many_rows",
                        "There are more than {max} rows to export (`AUTOXIDE_EXPORT_MAX_ROWS`).",
                    )
                    .with_param("max", max),
                ));
            }
            let mut text = String::new();
            for row in page.data {
                text.push_str(&row.line(columns)?);
            }
            if !text.is_empty() {
                send(text).await?;
            }
            self.progress(rows).await?;
            let next = page.pagination.next_cursor;
            // Cả sau trang cuối: trang đó cũng có thể được đọc sau khi phạm vi vừa đổi.
            self.check_again().await?;
            if next.is_none() {
                return Ok(rows);
            }
            if next == cursor || empty >= EMPTY_PAGES {
                return Err(Stop::Retry(Error::internal(
                    "an export handler keeps answering a `next_cursor` that leads nowhere",
                )));
            }
            cursor = next;
        }
    }

    /// After each page, before the next is read or the file ends: the plan, the person (account, credential, permission), and that they still reach all the
    /// file may hold — a page read before a unit was taken from them is already in it.
    async fn check_again(&mut self) -> Result<(), Stop> {
        let tenant = self.context.tenant();
        plan_allows(self.service, tenant, &self.found).await?;
        let now = self
            .service
            .check_again(tenant, &self.payload.principal, &self.found)
            .await
            .map_err(refused)?;
        self.reach.check(&self.service.recheck, tenant, &now).await.map_err(refused)?;
        // KHÔNG đọc tiếp bằng `now`: quyền vừa được thêm mà vào file thì lúc nó mất đi không ai biết file có nó. Đơn vị vừa dời vào
        // nhánh thì không tránh đọc được, nên làm lại file từ đầu với phạm vi mới (không tính lượt thử).
        if self.reach.gained_units(tenant).await? {
            return Err(Stop::Retry(Deferred::by(std::time::Duration::ZERO).into()));
        }
        Ok(())
    }

    /// Keeps the number of rows, if the run is still this attempt's.
    async fn progress(&self, rows: i64) -> Result<(), Stop> {
        let transaction = self.context.tenant().db().begin_write().await?;
        let changed = transaction
            .update::<ExportRunRow>()
            .set(ExportRunRow::ROWS_WRITTEN, rows)
            .set(ExportRunRow::UPDATED_AT, Timestamp::now())
            .filter(ExportRunRow::ID.eq(self.payload.export_id))
            .filter(ExportRunRow::STATUS.eq("running".to_owned()))
            .filter(ExportRunRow::ATTEMPT.eq(Some(self.attempt)))
            .exec()
            .await?;
        transaction.commit().await?;
        if changed == 1 { Ok(()) } else { Err(Stop::Gone) }
    }

    /// Ends the run as `succeeded` with its file, unless it is no longer this attempt's (`false`).
    async fn finish(&self, rows: i64, size: u64) -> Result<bool, Stop> {
        let (tenant, id) = (self.context.tenant(), self.payload.export_id);
        let transaction = tenant.db().begin_write().await?;
        let now = Timestamp::now();
        let ended = transaction
            .update::<ExportRunRow>()
            .set(ExportRunRow::STATUS, "succeeded".to_owned())
            .set(ExportRunRow::ROWS_WRITTEN, rows)
            .set(ExportRunRow::FILE_SIZE, Some(i64::try_from(size).map_err(Error::internal)?))
            .set(ExportRunRow::FINISHED_AT, Some(now))
            .set(ExportRunRow::UPDATED_AT, now)
            .set(ExportRunRow::EXPIRES_AT, self.started + self.service.settings.retention())
            .filter(ExportRunRow::ID.eq(id))
            .filter(ExportRunRow::STATUS.eq("running".to_owned()))
            .filter(ExportRunRow::ATTEMPT.eq(Some(self.attempt)))
            .returning()
            .await?;
        let Some(row) = ended.into_iter().next() else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let actor = Actor::from(self.context.principal());
        self.service
            .outbox
            .record(&transaction, tenant, actor, subject(id), &finished(&row))
            .await?;
        transaction.commit().await?;
        tracing::info!(export_id = %id, rows, size, "export finished");
        Ok(true)
    }
}
