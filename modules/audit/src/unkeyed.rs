//! Dòng audit còn giá trị băm kiểu cũ (`migration::u0003_unkeyed_hashes`): bước kiểm doctor `audit.unkeyed_hashes` đếm
//! chúng, task `audit.clear_unkeyed_hashes` bỏ dữ liệu của chúng như bản nâng cấp — cho khách mà bản nâng cấp để nguyên
//! vì chuỗi hay khoá chuỗi không kiểm được, sau khi người vận hành sửa xong.

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_kernel::unstable::task::{TaskArgs, TaskArgument, TaskRun, refused};
use autoxide_kernel::unstable::tenancy::TenantDirectory;

use crate::cross_tenant::{SIGN_CHAIN_HEADS, VERIFY_CHAINS};
use crate::migration::u0003_unkeyed_hashes::{BATCH, clear, remaining};

/// Tên task (kernel thêm tiền tố `audit.`).
pub(crate) const TASK: &str = "clear_unkeyed_hashes";

pub(crate) const DESCRIPTION: &str = "Remove the data of audit entries an older version wrote with SHA-256 hashes \
     (as the data upgrade `u0003_unkeyed_hashes` does), for tenants whose audit chain did not verify when it ran and \
     has been repaired since. A tenant whose chain still does not verify is left as it is; one whose chain keys keep \
     changing while it runs (rotations in a row) is reported as not finished: run it again. Stop every server first: \
     it checks each such tenant's whole chain while holding its chain head (on SQLite, every write waits, so do not \
     run `audit.rotate_chain_key` at the same time there). Changes data.";

pub(crate) fn arguments() -> [TaskArgument; 1] {
    [TaskArgument::required(
        "confirm",
        "Must be `true`: the data of those entries cannot be restored (who did what and when stays).",
    )]
}

/// Task `audit.clear_unkeyed_hashes`.
pub(crate) struct ClearUnkeyedHashes {
    pub tenants: TenantDirectory,
    pub keys: DataKeys,
}

#[autoxide_kernel::async_trait]
impl TaskRun for ClearUnkeyedHashes {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        if !args.flag("confirm", false)? {
            return Err(refused(
                "removing the data of audit entries with SHA-256 hashes needs `confirm=true`",
            ));
        }
        let (mut rows, mut skipped, mut pending) = (0, Vec::new(), Vec::new());
        for sweep in self.tenants.every_database(&SIGN_CHAIN_HEADS).await? {
            let cleared = clear(&sweep.all_tenants(), &self.keys, BATCH).await?;
            rows += cleared.rows;
            pending.extend(cleared.pending.into_iter().map(|tenant| format!("tenant {tenant}")));
            skipped.extend(
                cleared
                    .skipped
                    .into_iter()
                    .map(|(tenant, reason)| format!("tenant {tenant}: {reason}")),
            );
        }
        report(rows, &skipped, &pending)
    }
}

/// Kết quả của task: số dòng đã bỏ dữ liệu; khách để nguyên vì chuỗi không kiểm được (`skipped`) và khách còn việc vì
/// khoá chuỗi cứ đổi trong lúc chạy (`pending`) thì báo rõ từng loại và trả lỗi (mã thoát khác 0, người vận hành hay
/// cron thấy để chạy lại).
fn report(rows: u64, skipped: &[String], pending: &[String]) -> Result<String, Error> {
    let mut report = format!("{rows} audit entries with SHA-256 hashes had their data removed.");
    if !skipped.is_empty() {
        report.push_str(&format!(
            " Left as they are, because the audit chain does not verify (run `{program} doctor`): {}.",
            skipped.join("; "), program = autoxide_kernel::program::name()
        ));
    }
    if !pending.is_empty() {
        report.push_str(&format!(
            " Not finished, because the audit chain keys kept changing meanwhile (run the task again): {}.",
            pending.join(", ")
        ));
    }
    if !skipped.is_empty() || !pending.is_empty() {
        return Err(Error::internal(report));
    }
    Ok(report)
}

/// Bước kiểm doctor `audit.unkeyed_hashes`: dòng còn giá trị băm kiểu cũ trên mọi database. Chỉ đọc.
pub(crate) struct UnkeyedProbe {
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl Probe for UnkeyedProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.tenants.every_database(&VERIFY_CHAINS).await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let mut total = 0;
        for sweep in databases {
            match remaining(&sweep.all_tenants(), BATCH).await {
                Ok(count) => total += count,
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot read the audit log on placement `{}`: {error}",
                        sweep.name()
                    ));
                }
            }
        }
        if total == 0 {
            return Finding::ok("No audit entry holds a SHA-256 hash written by an older version.");
        }
        Finding::warning(format!(
            "{total} audit entries still hold SHA-256 hashes written by an older version (their tenant's audit chain \
             or chain key did not verify when the data upgrade ran, its chain keys kept changing while the task \
             ran, or the tenant was deleted or merged and its entries are not cleared yet)."
        ))
        .with_hint(format!(
            "For a deleted tenant, the daily `audit.purge` job clears them; for a merged tenant whose merge stopped \
             while cleaning, run that merge again. If the task reported the tenant as not finished (its chain keys \
             kept changing), just run it again. Otherwise repair that audit chain (see the `audit.chain` check), then \
             stop every server and run `{program} task audit.clear_unkeyed_hashes confirm=true`.", program = autoxide_kernel::program::name(),
        ))
    }
}

#[cfg(test)]
#[path = "unkeyed_tests.rs"]
mod tests;
