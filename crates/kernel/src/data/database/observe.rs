//! Watching the SQL statements a piece of work runs ([`Database::observe_statements`](super::Database::observe_statements)),
//! for tests and benchmarks that count them.

use std::fmt;
use std::future::Future;
use std::sync::Arc;

/// The function [`Database::observe_statements`](super::Database::observe_statements) installed.
#[derive(Clone)]
pub(crate) struct StatementObserver(pub(super) Arc<dyn Fn(&str) + Send + Sync>);

impl StatementObserver {
    /// Reports one statement that ran.
    pub(crate) fn saw(&self, sql: &str) {
        (self.0)(sql);
    }
}

impl fmt::Debug for StatementObserver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StatementObserver")
    }
}

tokio::task_local! {
    // Số của lần đo mà task hiện tại thuộc về. `task_local` gắn giá trị vào task (không phải thread): code chạy trong
    // `scope` thấy nó dù tokio chuyển task sang thread khác; task khác (việc nền) không thấy — trừ task kernel tách ra
    // thay cho chính việc đang đo (`carry_statement_scope`).
    static STATEMENT_SCOPE: u64;
}

/// Runs `work` in the statement scope `scope`, so an observer ([`Database::observe_statements`](
/// super::Database::observe_statements)) can tell the statements of `work` (read with [`statement_scope`]) from those
/// of other tasks. The work the kernel moves to a task of its own on behalf of `work` (the idempotency layer runs a
/// write command and saves its result in a detached task) stays in the scope. For tests and benchmarks.
#[cfg_attr(not(feature = "host"), allow(dead_code))]
pub async fn in_statement_scope<F: Future>(scope: u64, work: F) -> F::Output {
    STATEMENT_SCOPE.scope(scope, work).await
}

/// The statement scope of the current task ([`in_statement_scope`]), if any.
pub fn statement_scope() -> Option<u64> {
    STATEMENT_SCOPE.try_with(|scope| *scope).ok()
}

// `future` chạy trong phạm vi đo của task đang gọi, kể cả khi đem sang task khác (`tokio::spawn`): cho việc kernel
// tách ra thay cho request (`http::DetachedTasks`), để câu SQL của nó vẫn được đếm cho request.
pub(crate) fn carry_statement_scope<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let scope = statement_scope();
    async move {
        match scope {
            Some(scope) => STATEMENT_SCOPE.scope(scope, future).await,
            None => future.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pham_vi_di_theo_task_tach_ra() {
        assert_eq!(statement_scope(), None);
        let (carried, plain) = in_statement_scope(7, async {
            let carried = tokio::spawn(carry_statement_scope(async { statement_scope() }));
            let plain = tokio::spawn(async { statement_scope() });
            (carried.await.unwrap(), plain.await.unwrap())
        })
        .await;
        assert_eq!(carried, Some(7));
        assert_eq!(plain, None);
    }
}
