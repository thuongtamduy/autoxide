//! Whether a command has committed something ([`Commits`]). The idempotency layer asks when a command ends in a server
//! error: one that committed nothing may run again with the same key, one that did (or may have) must not.
//!
//! Only commits of the command's own data count. The kernel's bookkeeping around it (request counters, limit holds,
//! approval requests, data keys, the idempotency row itself) does not: it runs in statements or transactions that never
//! come here, or in [`Tx::commit_uncounted`](crate::db::Tx::commit_uncounted).

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use sea_orm::{DatabaseTransaction, DbErr};

/// The commits of one command, shared by everything that works for it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Commits(Arc<AtomicUsize>);

tokio::task_local! {
    // Lệnh mà task hiện tại đang chạy. Task con (`tokio::spawn`) không thừa hưởng: handle của khách trong request mang nó
    // theo (`Database::counting`), nên ghi qua `tenant.db()` ở task con vẫn được đếm.
    static CURRENT: Commits;
}

impl Commits {
    /// Runs `command`, counting what it commits.
    pub(crate) async fn watch<F: Future>(&self, command: F) -> F::Output {
        CURRENT.scope(self.clone(), command).await
    }

    /// The command the current task runs, if any.
    pub(crate) fn current() -> Option<Self> {
        CURRENT.try_with(Clone::clone).ok()
    }

    /// Whether something was committed, or may have been.
    pub(crate) fn any(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }
}

/// Commits `transaction`, counted for the command `commits`.
pub(crate) async fn commit(
    transaction: DatabaseTransaction,
    commits: Option<Commits>,
) -> Result<(), DbErr> {
    let Some(Commits(count)) = commits else { return transaction.commit().await };
    // Đếm TRƯỚC khi gửi `COMMIT`: future bị huỷ giữa chừng, hay mất kết nối lúc chờ trả lời, thì database có thể đã commit.
    count.fetch_add(1, Ordering::SeqCst);
    let outcome = transaction.commit().await;
    if outcome.as_ref().is_err_and(rolled_back) {
        count.fetch_sub(1, Ordering::SeqCst);
    }
    outcome
}

/// Whether the database itself says that the transaction of a failed `COMMIT` was undone. Any other failure (a lost
/// connection, a server shutting down) leaves it open whether the commit took effect.
fn rolled_back(error: &DbErr) -> bool {
    super::database_code(error).is_some_and(|code| undone(&code))
}

fn undone(code: &str) -> bool {
    // Postgres: lớp 23 (ràng buộc hoãn tới lúc commit), 40001 / 40P01; 40003 là "không rõ câu đã xong chưa". SQLite: bận,
    // khoá, và 19 SQLITE_CONSTRAINT (byte thấp là mã chính).
    let constraint = match code.len() {
        5 => code.starts_with("23"),
        _ => code.parse::<u32>().is_ok_and(|code| code & 0xff == 19),
    };
    constraint || super::is_transient_code(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Chỉ khi database nói rõ là đã lùi thì lần commit hỏng mới không tính; còn lại coi như có thể đã commit.
    #[test]
    fn commit_hong_chi_bo_dem_khi_chac_chan_da_lui() {
        for code in ["23503", "23505", "40001", "40P01", "5", "517", "6", "787", "2067"] {
            assert!(undone(code), "{code}");
        }
        for code in ["40003", "57P01", "08006", "10", "13", "", "abc"] {
            assert!(!undone(code), "{code}");
        }
        assert!(!rolled_back(&DbErr::Custom("connection reset".to_owned())));
    }

    // Đếm theo lệnh, không lẫn sang việc ngoài lệnh.
    #[tokio::test]
    async fn chi_thay_lenh_dang_chay() {
        assert!(Commits::current().is_none());
        let command = Commits::default();
        let seen = command.watch(async { Commits::current() }).await.unwrap();
        seen.0.fetch_add(1, Ordering::SeqCst);
        assert!(command.any() && !Commits::default().any());
    }
}
