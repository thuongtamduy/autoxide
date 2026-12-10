//! Gộp các lần ghi của kho key thành một transaction (group commit).
//!
//! Mỗi lệnh có `Idempotency-Key` ghi kho hai lần ngoài transaction của chính lệnh: giữ chỗ key (`begin`) và lưu kết
//! quả (`complete`, hay `abandon`). Mỗi lần là một transaction ghi riêng thì trên SQLite (một người ghi) mỗi lệnh chờ
//! khoá ghi ba lần thay vì một, trên PostgreSQL thêm hai lần commit — đo được thông lượng ghi giảm gần một nửa.
//!
//! Ở đây mỗi khách có một hàng chờ: lời gọi nào đến khi hàng chờ đang chạy thì xếp vào; task chạy hàng chờ lấy mọi
//! việc đang chờ (tối đa [`MAX_JOBS`]), làm hết trong MỘT transaction ghi, commit, rồi trả lời từng người. Không tải
//! thì mỗi lô một việc, như trước; tải cao thì nhiều lệnh chung một transaction. Mỗi hàng chờ có tối đa
//! [`MAX_RUNNERS`] task song song. Câu SQL của từng việc giữ nguyên (cùng điều kiện rào theo `id` lần chạy), nên ngữ
//! nghĩa không đổi: cùng key trong một lô thì việc sau thấy dòng việc trước vừa chèn (cùng transaction), như khi hai
//! transaction nối tiếp nhau.
//!
//! Một việc làm hỏng transaction của lô thì rollback cả lô rồi làm lại từng việc trong transaction riêng: việc lỗi
//! không kéo việc khác lỗi theo. Không mở hay không commit được transaction thì mọi việc của lô nhận lỗi ngay.
//!
//! Task chạy hàng chờ chạy riêng (`tokio::spawn`), không nằm trong future của request: client ngắt kết nối không huỷ
//! được một lô đang ghi dở việc của người khác. Người chờ `begin` đã đi mất (trước hay sau khi kết quả tới) mà key đã
//! giữ cho họ thì key được bỏ ở lô sau — không để dòng "đang chạy" kẹt tới hết khoá.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::idempotency::StoredResponse;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::entity::IdempotencyRecord as Row;

/// Số việc tối đa trong một transaction: transaction ghi giữ ngắn.
const MAX_JOBS: usize = 64;
/// Tổng thân response (lưu kết quả) tối đa trong một transaction; lô luôn có ít nhất một việc.
const MAX_BYTES: usize = 1024 * 1024;

/// Một việc ghi lên kho key.
#[derive(Debug, Clone)]
pub(crate) enum Work {
    /// Giữ chỗ key cho một lần chạy (xem `IdempotencyStore::begin`).
    Begin { scope: String, key: String, fingerprint: String, locked_until: Timestamp },
    /// Lưu kết quả của lần chạy `id`.
    Complete { id: Uuid, response: StoredResponse },
    /// Bỏ lần chạy `id`.
    Abandon { id: Uuid },
    /// Chỉ trong test: việc làm hỏng transaction của lô (thử đường làm lại từng việc).
    #[cfg(test)]
    Fail,
}

/// Kết quả một việc.
#[derive(Debug)]
pub(crate) enum Done {
    Begin(Claim),
    /// `complete` / `abandon`: dòng của lần chạy có đổi không.
    Changed(bool),
}

/// Kết quả giữ chỗ trong transaction; dòng đã có kết quả được trả nguyên để đổi thành response sau commit (lỗi đọc
/// header không làm hỏng cả lô).
#[derive(Debug)]
pub(crate) enum Claim {
    Started(Uuid),
    Stored(Box<Row>),
    InProgress,
    Mismatch,
}

struct Job {
    /// Khách của việc; lô chỉ gom việc cùng nơi đặt dữ liệu (placement) và chạy trên database của việc đầu.
    tenant: TenantContext,
    work: Work,
    /// `None`: việc tự sinh (bỏ key của người đã đi), không ai chờ.
    reply: Option<oneshot::Sender<Result<Done, Error>>>,
}

// `Arc<Mutex<…>>`: task chạy hàng chờ sống lâu hơn lời gọi `submit` đã sinh ra nó, nên cần giữ chung quyền sở hữu
// bảng; `Mutex` của std vì không bao giờ giữ khoá qua một `.await`.
type Lanes = Arc<Mutex<HashMap<TenantId, Lane>>>;

/// Hàng chờ của một khách. Có mục trong bảng = đang có ít nhất một task chạy hàng chờ đó.
#[derive(Default)]
struct Lane {
    waiting: Vec<Job>,
    /// Số task đang chạy hàng chờ này.
    runners: usize,
}

/// Số task chạy song song tối đa trên một hàng chờ. Tải thấp thì mỗi việc một task như khi không gộp; tải cao thì các
/// lô lớn dần. Nhiều hơn một vì PostgreSQL ghi song song được: một task thì một database ở xa (mỗi câu một vòng mạng)
/// thành nút cổ chai của mọi lệnh có key. Trên SQLite (một người ghi) các task chờ nhau ở khoá ghi, mỗi task mang cả
/// lô của nó.
const MAX_RUNNERS: usize = 4;

/// Hàng chờ của mọi khách.
#[derive(Default)]
pub(crate) struct Batcher {
    lanes: Lanes,
}

impl Batcher {
    /// Xếp `work` vào hàng chờ của khách và chờ kết quả.
    pub(crate) async fn submit(&self, tenant: &TenantContext, work: Work) -> Result<Done, Error> {
        let (reply, answer) = oneshot::channel();
        self.enqueue(Job { tenant: tenant.clone(), work, reply: Some(reply) });
        let mut waiting = Waiting { batcher: self, tenant, answer, finished: false };
        // `&mut Receiver` cũng là một future: chờ mà vẫn giữ `waiting` để phần `Drop` của nó xem kết quả bị bỏ lỡ.
        let answer = (&mut waiting.answer).await;
        waiting.finished = true;
        answer.map_err(|_| Error::internal("the idempotency store stopped before answering"))?
    }

    fn enqueue(&self, job: Job) {
        let tenant = job.tenant.id();
        let start = {
            let mut lanes = lock(&self.lanes);
            let lane = lanes.entry(tenant).or_default();
            lane.waiting.push(job);
            let start = lane.runners < MAX_RUNNERS;
            if start {
                lane.runners += 1;
            }
            start
        };
        if start {
            // Guard dựng TRƯỚC khi sinh task và đi vào task: task không bao giờ chạy (runtime đang tắt) hay
            // `tokio::spawn` panic thì guard vẫn bị huỷ và trả lại chỗ — hàng chờ không kẹt với việc không ai chạy.
            let guard = Runner { lanes: self.lanes.clone(), tenant, finished: false };
            tokio::spawn(run_lane(guard));
        }
    }

    /// Chỉ trong test: hàng chờ của mọi khách đã chạy xong.
    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        lock(&self.lanes).is_empty()
    }

    /// Chỉ trong test: xếp việc mà người gửi đã đi mất (không ai nhận kết quả).
    #[cfg(test)]
    pub(crate) fn enqueue_orphan(&self, tenant: &TenantContext, work: Work) {
        let (reply, answer) = oneshot::channel();
        drop(answer);
        self.enqueue(Job { tenant: tenant.clone(), work, reply: Some(reply) });
    }
}

/// Một lời gọi `submit` đang chờ. Bị huỷ giữa chừng (client ngắt kết nối, hết giờ) sau khi key đã được giữ cho nó thì
/// bỏ key đó: không ai còn chạy lệnh, để dòng "đang chạy" kẹt tới hết khoá là bắt lần gửi lại chờ vô ích.
struct Waiting<'a> {
    batcher: &'a Batcher,
    tenant: &'a TenantContext,
    answer: oneshot::Receiver<Result<Done, Error>>,
    finished: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // Đóng trước rồi mới đọc: sau `close` task không gửi được nữa (nó tự bỏ key, xem `run`), còn kết quả đã gửi
        // trước đó thì đọc được ở đây.
        self.answer.close();
        if let Ok(Ok(Done::Begin(Claim::Started(id)))) = self.answer.try_recv() {
            let tenant = self.tenant.clone();
            self.batcher.enqueue(Job { tenant, work: Work::Abandon { id }, reply: None });
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Không đoạn nào panic khi giữ khoá; khoá "nhiễm độc" vẫn dùng được dữ liệu bên trong.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Chỗ của một task trên hàng chờ. Task dừng bất thường (panic, runtime tắt, chưa từng chạy) thì trả chỗ; task cuối
/// cùng của hàng chờ mà dừng như vậy thì gỡ hàng chờ — việc còn chờ bị bỏ, người chờ nhận lỗi thay vì chờ mãi, lời gọi
/// sau sinh task mới.
struct Runner {
    lanes: Lanes,
    tenant: TenantId,
    finished: bool,
}

impl Drop for Runner {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut lanes = lock(&self.lanes);
        if let Some(lane) = lanes.get_mut(&self.tenant) {
            lane.runners = lane.runners.saturating_sub(1);
            if lane.runners == 0 {
                lanes.remove(&self.tenant);
            }
        }
    }
}

async fn run_lane(mut runner: Runner) {
    loop {
        let batch = {
            let mut lanes = lock(&runner.lanes);
            let Some(lane) = lanes.get_mut(&runner.tenant) else {
                runner.finished = true;
                return;
            };
            if lane.waiting.is_empty() {
                // Trả chỗ (và gỡ hàng chờ khi là task cuối) trong cùng lần giữ khoá với lúc thấy hết việc: lời gọi đến
                // sau thấy còn ít task hơn giới hạn và sinh task mới, không việc nào nằm lại không ai chạy.
                lane.runners = lane.runners.saturating_sub(1);
                if lane.runners == 0 {
                    lanes.remove(&runner.tenant);
                }
                runner.finished = true;
                return;
            }
            take(&mut lane.waiting)
        };
        let orphans = run(batch).await;
        if !orphans.is_empty() {
            // Task này còn giữ chỗ nên hàng chờ còn trong bảng.
            lock(&runner.lanes).entry(runner.tenant).or_default().waiting.extend(orphans);
        }
    }
}

/// Lấy một lô từ hàng chờ: các việc cùng nơi đặt dữ liệu với việc đầu (khách đang chuyển database thì việc theo
/// database mới không chạy trên database cũ), tối đa [`MAX_JOBS`] việc và [`MAX_BYTES`] thân response, ít nhất một
/// việc. Việc còn lại giữ thứ tự.
fn take(waiting: &mut Vec<Job>) -> Vec<Job> {
    let placement = waiting.first().map(|job| job.tenant.placement());
    let mut batch = Vec::new();
    let mut rest = Vec::new();
    let mut bytes = 0;
    for job in waiting.drain(..) {
        let size = match &job.work {
            Work::Complete { response, .. } => response.body.len(),
            _ => 0,
        };
        let fits = batch.is_empty() || (batch.len() < MAX_JOBS && bytes + size <= MAX_BYTES);
        if fits && Some(job.tenant.placement()) == placement {
            bytes += size;
            batch.push(job);
        } else {
            rest.push(job);
        }
    }
    *waiting = rest;
    batch
}

/// Làm một lô, trả lời từng người; trả các việc tự sinh cho lô sau (bỏ key đã giữ cho người không còn chờ).
async fn run(batch: Vec<Job>) -> Vec<Job> {
    let Some(tenant) = batch.first().map(|job| job.tenant.clone()) else { return Vec::new() };
    let works: Vec<&Work> = batch.iter().map(|job| &job.work).collect();
    let results: Vec<Result<Done, Error>> = match execute(&tenant, &works).await {
        Ok(done) => done.into_iter().map(Ok).collect(),
        Err(failure) if works.len() == 1 => vec![Err(failure.error)],
        // Một việc làm hỏng transaction: làm lại từng việc riêng, việc hỏng nhận lỗi của nó, việc khác vẫn xong.
        Err(failure) if failure.in_job => {
            tracing::warn!(
                error = %failure.error,
                tenant = tenant.slug(),
                jobs = works.len(),
                "an idempotency job failed its batch; running the jobs one by one"
            );
            let mut results = Vec::with_capacity(works.len());
            for work in &works {
                let result = execute(&tenant, &[*work])
                    .await
                    .map_err(|failure| failure.error)
                    .and_then(|done| {
                        done.into_iter()
                            .next()
                            .ok_or_else(|| Error::internal("idempotency batch returned no result"))
                    });
                results.push(result);
            }
            results
        }
        // Không mở hay không commit được transaction (database không tới được, bận quá lâu): làm lại từng việc chỉ
        // nhân thời gian chờ lên theo số việc trong lúc mọi việc mới của khách xếp hàng sau. Mọi việc nhận lỗi ngay,
        // như mỗi request tự lỗi khi chưa gộp; người gọi tự thử lại (lưu kết quả có vòng thử lại tới hạn khoá).
        Err(failure) => {
            tracing::error!(
                error = %failure.error,
                tenant = tenant.slug(),
                jobs = works.len(),
                "the idempotency store could not write its batch"
            );
            works.iter().map(|_| Err(unavailable())).collect()
        }
    };
    let mut orphans = Vec::new();
    for (job, result) in batch.into_iter().zip(results) {
        let Some(reply) = job.reply else { continue };
        if let Err(Ok(Done::Begin(Claim::Started(id)))) = reply.send(result) {
            orphans.push(Job { tenant: job.tenant, work: Work::Abandon { id }, reply: None });
        }
    }
    orphans
}

/// Lỗi trả cho mọi việc của một lô không ghi được.
fn unavailable() -> Error {
    Error::unavailable(
        "idempotency.store_unavailable",
        "The server could not record the `Idempotency-Key` right now. Retry the same request in a moment.",
    )
    .with_retry_after(1)
}

/// Lô hỏng: lỗi, và lỗi có phải do một việc trong lô không (khác với không mở / không commit được transaction).
struct Failure {
    error: Error,
    in_job: bool,
}

/// Làm mọi việc của `works` trong một transaction ghi (chạy lại khi database báo xung đột tạm thời). Kết quả theo
/// đúng thứ tự của `works`.
async fn execute(tenant: &TenantContext, works: &[&Work]) -> Result<Vec<Done>, Failure> {
    // Thứ tự ghi cố định trong lô: lưu / bỏ theo `id`, rồi giữ chỗ theo key — hai lô (hai tiến trình) giữ chỗ cùng các
    // key thì lấy khoá cùng thứ tự. Lưu của lô này với giữ chỗ cùng key của lô khác vẫn có thể chéo nhau trên
    // PostgreSQL (hiếm: cần một lần gửi lại đúng lúc lần đầu lưu); PostgreSQL phát hiện deadlock và lô bị huỷ được
    // `write_with_retry` chạy lại.
    let mut order: Vec<usize> = (0..works.len()).collect();
    order.sort_by(|&a, &b| sort_key(works[a]).cmp(&sort_key(works[b])));
    let order = &order;
    // Lần chạy cuối hỏng ở một việc hay ở transaction. `AtomicBool` vì future của mỗi lần chạy mượn nó (`Send`).
    let in_job = &AtomicBool::new(false);
    let db = tenant.db();
    db.write_with_retry(move || async move {
        in_job.store(false, Ordering::Relaxed);
        let transaction = db.begin_write().await?;
        let mut done: Vec<Option<Done>> = works.iter().map(|_| None).collect();
        for &index in order {
            let result = apply(&transaction, tenant, works[index]).await;
            in_job.store(result.is_err(), Ordering::Relaxed);
            done[index] = Some(result?);
        }
        transaction.commit().await?;
        done.into_iter()
            .map(|done| {
                done.ok_or_else(|| Error::internal("idempotency job left without a result"))
            })
            .collect()
    })
    .await
    .map_err(|error| Failure { error, in_job: in_job.load(Ordering::Relaxed) })
}

fn sort_key(work: &Work) -> (u8, Uuid, &str, &str) {
    match work {
        Work::Complete { id, .. } | Work::Abandon { id } => (0, *id, "", ""),
        Work::Begin { scope, key, .. } => (1, Uuid::nil(), scope, key),
        #[cfg(test)]
        Work::Fail => (2, Uuid::nil(), "", ""),
    }
}

async fn apply(transaction: &TenantTx, tenant: &TenantContext, work: &Work) -> Result<Done, Error> {
    match work {
        Work::Begin { scope, key, fingerprint, locked_until } => {
            claim(transaction, tenant, scope, key, fingerprint, *locked_until)
                .await
                .map(Done::Begin)
        }
        Work::Complete { id, response } => {
            let headers = serde_json::to_string(&response.headers).map_err(Error::internal)?;
            // Chỉ dòng còn thuộc lần chạy `id` và chưa có kết quả: lần chạy khác đã nhận lại thì dòng mang `id` khác.
            let saved = transaction
                .update::<Row>()
                .set(Row::STATUS, Some(i32::from(response.status)))
                .set(Row::HEADERS, Some(headers))
                .set(Row::BODY, Some(response.body.clone()))
                .filter(Row::ID.eq(*id))
                .filter(Row::STATUS.is_null())
                .exec()
                .await?;
            Ok(Done::Changed(saved == 1))
        }
        Work::Abandon { id } => {
            // Như lưu: không xoá dòng của lần chạy khác, không xoá kết quả đã lưu.
            let removed = transaction
                .delete::<Row>()
                .filter(Row::ID.eq(*id))
                .filter(Row::STATUS.is_null())
                .exec()
                .await?;
            Ok(Done::Changed(removed == 1))
        }
        #[cfg(test)]
        Work::Fail => Err(Error::internal("test: broken job")),
    }
}

/// Giữ chỗ key: index unique `(tenant_id, scope, key)` để đúng một bên chèn được dòng (`ON CONFLICT DO NOTHING`: bên
/// kia chèn được 0 dòng); bên kia đọc dòng đó (trong transaction ghi: thấy ngay dòng vừa chèn) và nhận `InProgress`
/// (hay kết quả, nếu bên đầu đã xong).
async fn claim(
    transaction: &TenantTx,
    tenant: &TenantContext,
    scope: &str,
    key: &str,
    fingerprint: &str,
    locked_until: Timestamp,
) -> Result<Claim, Error> {
    // Vòng lặp chạy lại nhiều nhất một lần: khi dòng cũ đã hết hạn và vừa bị xoá.
    for _ in 0..2 {
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let row = Row {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            scope: scope.to_owned(),
            key: key.to_owned(),
            fingerprint: fingerprint.to_owned(),
            status: None,
            headers: None,
            body: None,
            locked_until,
            expires_at: now + crate::store::KEEP,
            created_at: now,
        };
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([Row::TENANT_ID.key(), Row::SCOPE.key(), Row::KEY.key()])
            .exec()
            .await?;
        if inserted == 1 {
            return Ok(Claim::Started(id));
        }
        let Some(row) = transaction
            .find::<Row>()
            .filter(Row::SCOPE.eq(scope.to_owned()))
            .filter(Row::KEY.eq(key.to_owned()))
            .one()
            .await?
        else {
            continue; // vừa bị dọn giữa hai câu lệnh
        };
        if row.expires_at <= now {
            transaction.delete::<Row>().filter(Row::ID.eq(row.id)).exec().await?;
            continue;
        }
        if row.fingerprint != fingerprint {
            return Ok(Claim::Mismatch);
        }
        if row.status.is_some() {
            return Ok(Claim::Stored(Box::new(row)));
        }
        if row.locked_until > now {
            return Ok(Claim::InProgress);
        }
        // Lần đầu đã quá hạn mà chưa xong (tiến trình chết, hay database không tới được): nhận lại quyền chạy, có
        // điều kiện để chỉ một request nhận được. Dòng mang `id` MỚI — `id` là của lần chạy (rào theo lần chạy):
        // lần chạy cũ còn sống mà lưu hay bỏ muộn thì lọc theo `id` cũ, không trúng dòng nào, không đè kết quả
        // của lần này. Không cần cột riêng: không bảng nào khác giữ `id` này.
        let run = Uuid::now_v7();
        let taken = transaction
            .update::<Row>()
            .set(Row::ID, run)
            .set(Row::LOCKED_UNTIL, locked_until)
            .filter(Row::ID.eq(row.id))
            .filter(Row::STATUS.is_null())
            .filter(Row::LOCKED_UNTIL.lte(now))
            .exec()
            .await?;
        return Ok(if taken == 1 { Claim::Started(run) } else { Claim::InProgress });
    }
    Ok(Claim::InProgress)
}

#[cfg(test)]
#[path = "batch_tests.rs"]
mod tests;
