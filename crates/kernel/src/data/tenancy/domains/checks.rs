//! Checks of tenant domains against DNS: the job `kernel.verify_domains` looks up the `pending` ones, the job
//! `kernel.recheck_domains` the `verified` ones past their daily check, and `POST /domains/{id}/verify` one domain
//! by hand. Two jobs, so that many slow waiting domains never delay the daily check of the ones in use.

use futures_util::StreamExt as _;

use super::service::{has_room, written};
use super::*;

/// Why the domain check jobs read the domains of every tenant on the control database.
const CHECK_DOMAINS: crate::tenancy::CrossTenant = crate::tenancy::CrossTenant::new(
    "kernel.check_domains",
    "Check the pending domains and check the verified domains again, for every tenant.",
);

impl TenantDomains {
    /// Checks the `pending` domains on `database` (job `kernel.verify_domains`): the right record
    /// → `verified`; waiting more than 7 days → `failed`. Domains never checked come first, but half of the
    /// batch is kept for those checked longest ago, so each gets its turn however many wait and however many are new. An error on one domain is logged and leaves the others
    /// alone. Returns the number of domains examined.
    pub async fn check_pending(&self, database: &Database) -> Result<usize, Error> {
        // tenant-scope: job của cả database điều khiển xét tên miền của mọi khách.
        let plane = plane(database);
        let read = plane.sweep_all_tenants(&CHECK_DOMAINS)?.read();
        let waiting = || {
            let pending = DomainRow::STATUS.eq(PENDING.to_owned());
            read.find::<DomainRow>().filter(pending).limit(SWEEP_BATCH)
        };
        let mut rows = waiting()
            .filter(DomainRow::LAST_CHECKED_AT.is_null())
            .order_asc(DomainRow::ID)
            .all()
            .await?;
        let mut checked = waiting()
            .filter(DomainRow::LAST_CHECKED_AT.is_not_null())
            .order_asc(DomainRow::LAST_CHECKED_AT)
            .order_asc(DomainRow::ID)
            .all()
            .await?;
        // Vài khách đổi sang tên mới tinh trước mỗi lượt thì tên chưa tra luôn đủ một lô: không để phần riêng thì tên đã
        // tra một lần không bao giờ được tra lại. Bên nào thiếu thì bên kia lấy phần thừa.
        let batch = usize::try_from(SWEEP_BATCH).unwrap_or(usize::MAX);
        rows.truncate(batch - checked.len().min(batch / 2));
        checked.truncate(batch - rows.len());
        rows.append(&mut checked);
        let deadline = Timestamp::now() - SignedDuration::from_hours(24 * PENDING_DAYS);
        each(rows, |row| async move {
            if row.updated_at <= deadline {
                self.expire(database, row).await
            } else {
                self.check_on(database, Actor::system(), row).await.map(|_| ())
            }
        })
        .await
    }

    /// `pending` past its deadline → `failed`.
    async fn expire(&self, database: &Database, row: DomainRow) -> Result<(), Error> {
        let now = Timestamp::now();
        let reason = format!(
            "Not verified within {PENDING_DAYS} days. Set the TXT record, then verify again."
        );
        let plane = plane(database);
        let tx = owner(&plane, &row).begin_write().await?;
        let updated = tx
            .update::<DomainRow>()
            .set(DomainRow::STATUS, FAILED.to_owned())
            .set(DomainRow::CHECK_ERROR, Some(reason.clone()))
            .set(DomainRow::UPDATED_AT, now)
            .filter(DomainRow::ID.eq(row.id))
            .filter(DomainRow::STATUS.eq(PENDING.to_owned()))
            // Khách vừa bỏ rồi nhận lại tên miền này giữa lúc quét: hạn 7 ngày tính lại từ đầu.
            .filter(DomainRow::UPDATED_AT.eq(row.updated_at))
            .exec()
            .await?;
        if updated > 0 {
            let after = written(&tx, row.id).await?;
            self.record(&tx, Actor::system(), &after, &DomainFailed(changed(&after))).await?;
        }
        tx.commit().await?;
        if updated > 0 {
            tracing::info!(domain = %row.domain, "tenant domain not verified in time; marked failed");
        }
        Ok(())
    }

    /// Rechecks the `verified` domains on `database` more than `RECHECK_HOURS` hours past their previous
    /// check (job `kernel.recheck_domains`): record found → count restarts from 0; not found for the
    /// `MAX_CHECK_FAILURES`-th consecutive time → `failed`. An error on one domain leaves the others alone. Returns
    /// the number of domains examined.
    pub async fn recheck_verified(&self, database: &Database) -> Result<usize, Error> {
        let due = Timestamp::now() - SignedDuration::from_hours(RECHECK_HOURS);
        // tenant-scope: job của cả database điều khiển xét tên miền của mọi khách.
        let rows = plane(database)
            .sweep_all_tenants(&CHECK_DOMAINS)?
            .read()
            .find::<DomainRow>()
            .filter(DomainRow::STATUS.eq(VERIFIED.to_owned()))
            .filter(
                Cond::any()
                    .with(DomainRow::LAST_CHECKED_AT.is_null())
                    .with(DomainRow::LAST_CHECKED_AT.lt(Some(due))),
            )
            .order_asc_nulls_first(DomainRow::LAST_CHECKED_AT)
            .order_asc(DomainRow::ID)
            .limit(SWEEP_BATCH)
            .all()
            .await?;
        each(rows, |row| async move { self.recheck(database, row, Asked::Daily).await.map(|_| ()) })
            .await
    }

    /// Looks up DNS for the `verified` domain `row` then writes the result; returns the row after writing.
    /// Every write only writes while the failure count has not been changed by another party: two
    /// concurrent checks count only once and only one writes the event. Asked by hand, a record not found is not
    /// counted and does not put off the daily check: only the reason shown changes.
    pub(super) async fn recheck(
        &self,
        database: &Database,
        row: DomainRow,
        asked: Asked,
    ) -> Result<DomainRow, Error> {
        // Tra DNS NGOÀI mọi transaction: gọi mạng có thể chậm.
        let probe = self.probe(&row.domain, &row.verification_token).await;
        let now = Timestamp::now();
        let plane = plane(database);
        let tx = owner(&plane, &row).begin_write().await?;
        // Chỉ ghi khi số lần trượt chưa bị bên khác đổi.
        let unchanged = tx
            .update::<DomainRow>()
            .filter(DomainRow::ID.eq(row.id))
            .filter(DomainRow::STATUS.eq(VERIFIED.to_owned()))
            .filter(DomainRow::CHECK_FAILURES.eq(row.check_failures));
        match probe {
            Probe::Found => {
                unchanged
                    .set(DomainRow::CHECK_FAILURES, 0)
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, None)
                    .exec()
                    .await?;
                tx.commit().await?;
            }
            Probe::Missing(reason) | Probe::Unreachable(reason) if asked == Asked::ByHand => {
                // Người bấm "xác minh" nhiều lần lúc bản ghi mới chưa lan hết không được làm mất tên miền: chỉ lượt kiểm
                // hằng ngày đếm số lần trượt. Cũng không đẩy `last_checked_at`: bấm mỗi ngày không né được lượt đó.
                let reason: String = reason.chars().take(CHECK_ERROR_MAX).collect();
                unchanged.set(DomainRow::CHECK_ERROR, Some(reason)).exec().await?;
                tx.commit().await?;
            }
            Probe::Unreachable(reason) => {
                // Không biết bản ghi còn hay không: không tính là trượt, kiểm lại sau một ngày.
                let reason: String = reason.chars().take(CHECK_ERROR_MAX).collect();
                unchanged
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, Some(reason))
                    .exec()
                    .await?;
                tx.commit().await?;
            }
            Probe::Missing(reason) => {
                let failures = row.check_failures.saturating_add(1);
                let reason: String = reason.chars().take(CHECK_ERROR_MAX).collect();
                let mut update = unchanged
                    .set(DomainRow::CHECK_FAILURES, failures)
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, Some(reason));
                let failed = failures >= MAX_CHECK_FAILURES;
                if failed {
                    update = update
                        .set(DomainRow::STATUS, FAILED.to_owned())
                        .set(DomainRow::UPDATED_AT, now);
                }
                let updated = update.exec().await?;
                if failed && updated > 0 {
                    let after = written(&tx, row.id).await?;
                    let event = DomainFailed(changed(&after));
                    self.record(&tx, Actor::system(), &after, &event).await?;
                    tx.commit().await?;
                    self.registry.invalidate_domain(&row.domain);
                    tracing::warn!(
                        tenant_id = %after.tenant_id.as_uuid(),
                        domain = %after.domain,
                        failures,
                        "tenant domain lost its DNS record; marked failed"
                    );
                    return Ok(after);
                }
                tx.commit().await?;
            }
        }
        self.find_in(database, &row).await
    }

    /// Looks up DNS for `row` (on the control database) and writes the result.
    pub(super) async fn check(&self, actor: Actor, row: DomainRow) -> Result<DomainRow, Error> {
        let database = self.control().clone();
        self.check_on(&database, actor, row).await
    }

    /// Looks up DNS for `row` (a row of `database`) then writes the result; returns the row after writing.
    /// Only one party (a request or a job running at the same time) can move `pending` / `failed` →
    /// `verified` and write the event.
    async fn check_on(
        &self,
        database: &Database,
        actor: Actor,
        row: DomainRow,
    ) -> Result<DomainRow, Error> {
        // Khách khác đã xác minh tên miền này: lượt chờ của khách này thua ngay, khỏi chờ bản ghi DNS vô ích.
        if self.verified_elsewhere(database, &row).await? {
            return self.lost_race(database, row, Timestamp::now()).await;
        }
        // Tra DNS NGOÀI mọi transaction: gọi mạng có thể chậm.
        let probe = self.probe(&row.domain, &row.verification_token).await;
        let now = Timestamp::now();
        match probe {
            Probe::Found => {
                let plane = plane(database);
                let tx = owner(&plane, &row).begin_write().await?;
                let verified = tx
                    .update::<DomainRow>()
                    .set(DomainRow::STATUS, VERIFIED.to_owned())
                    .set(DomainRow::VERIFIED_AT, Some(now))
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, None)
                    .set(DomainRow::CHECK_FAILURES, 0)
                    .set(DomainRow::UPDATED_AT, now)
                    .filter(DomainRow::ID.eq(row.id))
                    .filter(DomainRow::STATUS.is_in([PENDING.to_owned(), FAILED.to_owned()]))
                    .filter(DomainRow::VERIFICATION_TOKEN.eq(row.verification_token.clone()))
                    .exec()
                    .await;
                let updated = match verified {
                    Ok(updated) => {
                        if updated > 0 {
                            let after = written(&tx, row.id).await?;
                            let event = DomainVerified(changed(&after));
                            self.record(&tx, actor, &after, &event).await?;
                        }
                        tx.commit().await?;
                        updated
                    }
                    // Khách khác đã xác minh tên miền này trước (unique index một phần trên `verified`):
                    // lượt chờ của khách này hỏng, kèm lý do. Huỷ transaction trước (SQLite chỉ một kết nối ghi).
                    Err(error) if is_unique_violation(&error) => {
                        tx.rollback().await?;
                        return self.lost_race(database, row, now).await;
                    }
                    Err(error) => return Err(error),
                };
                self.registry.invalidate_domain(&row.domain);
                let after = self.find_in(database, &row).await?;
                if updated > 0 {
                    tracing::info!(
                        tenant_id = %after.tenant_id.as_uuid(),
                        domain = %after.domain,
                        "tenant domain verified"
                    );
                }
                Ok(after)
            }
            Probe::Missing(reason) | Probe::Unreachable(reason) => {
                let plane = plane(database);
                let tx = owner(&plane, &row).begin_write().await?;
                // Tên miền hỏng chỉ chờ lại được khi khách còn chỗ chờ; hết chỗ thì vẫn `failed`, kèm lý do vừa tra
                // được — có bản ghi rồi thì xác minh thẳng, không cần chỗ chờ.
                let waits_again = row.status == FAILED
                    && has_room(&tx, TenantId::from_uuid(row.tenant_id.as_uuid())).await?;
                // Nói vì sao còn `failed` trước lý do DNS: câu bị cắt ở cuối khi quá dài.
                let reason = if row.status == FAILED && !waits_again {
                    format!("Not waiting again: {MAX_PENDING} other domains already are. {reason}")
                } else {
                    reason
                };
                let reason: String = reason.chars().take(CHECK_ERROR_MAX).collect();
                let mut update = tx
                    .update::<DomainRow>()
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, Some(reason));
                if waits_again {
                    // Xác minh lại tên miền đã hỏng: chờ thêm 7 ngày từ bây giờ.
                    update = update
                        .set(DomainRow::STATUS, PENDING.to_owned())
                        .set(DomainRow::UPDATED_AT, now);
                }
                update
                    .filter(DomainRow::ID.eq(row.id))
                    .filter(DomainRow::STATUS.eq(row.status.clone()))
                    .exec()
                    .await?;
                tx.commit().await?;
                self.find_in(database, &row).await
            }
        }
    }

    /// Looks up the TXT record of `domain`, compared with `token`.
    async fn probe(&self, domain: &str, token: &str) -> Probe {
        let name = format!("{CHALLENGE_PREFIX}.{domain}");
        let expected = format!("{CHALLENGE_VALUE_PREFIX}{token}");
        let lookup = match self.dns.get() {
            Ok(lookup) => lookup,
            Err(error) => {
                return Probe::Unreachable(format!("DNS lookup failed: {}", error.message()));
            }
        };
        match tokio::time::timeout(LOOKUP_TIMEOUT, lookup.txt(&name)).await {
            Ok(Ok(values)) if values.iter().any(|value| value.trim() == expected) => Probe::Found,
            Ok(Ok(values)) if values.is_empty() => {
                Probe::Missing(format!("No TXT record found at {name}."))
            }
            Ok(Ok(_)) => Probe::Missing(format!(
                "The TXT record at {name} does not hold the expected value."
            )),
            Ok(Err(error)) => {
                tracing::warn!(domain, error = %error.message(), "DNS lookup failed");
                Probe::Unreachable(format!("DNS lookup failed: {}", error.message()))
            }
            Err(_) => Probe::Unreachable(format!(
                "DNS lookup timed out after {} seconds.",
                LOOKUP_TIMEOUT.as_secs()
            )),
        }
    }
}

/// Who asked for a check of a `verified` domain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    /// The daily job: a record not found counts towards `failed`.
    Daily,
    /// A person: only a record found changes the count (back to 0).
    ByHand,
}

/// Runs `check` on every row, [`SWEEP_PARALLEL`] at a time (most of the time is DNS). An error on one row is logged
/// and the others go on; only when no row at all could be checked is it returned (the control database is failing),
/// so the job is retried. Returns the number of rows.
async fn each<F>(rows: Vec<DomainRow>, check: impl Fn(DomainRow) -> F) -> Result<usize, Error>
where
    F: Future<Output = Result<(), Error>>,
{
    let count = rows.len();
    let errors: Vec<Error> = futures_util::stream::iter(rows)
        .map(|row| {
            let (id, domain) = (row.id, row.domain.clone());
            let checked = check(row);
            async move {
                match checked.await {
                    Ok(()) => None,
                    // Dòng biến mất khỏi khách đã đọc nó giữa lúc quét (bị xoá): không còn gì
                    // để xét.
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        tracing::info!(domain_id = %id, code = error.code(), "tenant domain removed during the check; skipped");
                        None
                    }
                    Err(error) => {
                        tracing::warn!(domain_id = %id, domain, error = %error, "checking a tenant domain failed; the others go on");
                        Some(error)
                    }
                }
            }
        })
        .buffer_unordered(SWEEP_PARALLEL)
        .filter_map(std::future::ready)
        .collect()
        .await;
    if errors.len() == count
        && let Some(error) = errors.into_iter().next()
    {
        return Err(error);
    }
    Ok(count)
}

/// Schedule of the job `kernel.verify_domains`: every 10 minutes, only on the control database (the only place
/// that has domains).
pub(crate) fn schedule() -> Schedule {
    Schedule::new(VERIFY_DOMAINS, VERIFY_DOMAINS, SWEEP_EVERY)
}

/// Schedule of the job `kernel.recheck_domains`, like [`schedule`].
pub(crate) fn recheck_schedule() -> Schedule {
    Schedule::new(RECHECK_DOMAINS, RECHECK_DOMAINS, SWEEP_EVERY)
}

/// Runner of the job `kernel.verify_domains` (a job of the whole control database).
pub(crate) struct VerifyDomains(pub(crate) Arc<TenantDomains>);

#[async_trait::async_trait]
impl JobHandler for VerifyDomains {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let checked = self.0.check_pending(&job.database).await?;
        if checked > 0 {
            tracing::info!(checked, "pending tenant domains checked");
        }
        Ok(())
    }
}

/// Runner of the job `kernel.recheck_domains` (a job of the whole control database).
pub(crate) struct RecheckDomains(pub(crate) Arc<TenantDomains>);

#[async_trait::async_trait]
impl JobHandler for RecheckDomains {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let rechecked = self.0.recheck_verified(&job.database).await?;
        if rechecked > 0 {
            tracing::info!(rechecked, "verified tenant domains checked again");
        }
        Ok(())
    }
}
