//! Background checks of tenant domains: the job `kernel.verify_domains` rechecks `pending` domains and
//! verified ones past their daily recheck, and looks up the TXT record.
//! Moved out of `domains.rs` unchanged.

use super::*;

/// Why the domain check jobs read the domains of every tenant on the control database.
const CHECK_DOMAINS: crate::tenancy::CrossTenant = crate::tenancy::CrossTenant::new(
    "kernel.check_domains",
    "Check the pending domains and check the verified domains again, for every tenant.",
);

impl TenantDomains {
    /// Rechecks the `pending` domains on `database` (job `kernel.verify_domains`): the right record
    /// → `verified`; waiting more than 7 days → `failed`. Returns the number of domains examined.
    pub async fn check_pending(&self, database: &Database) -> Result<usize, Error> {
        // tenant-scope: job của cả database điều khiển xét tên miền của mọi khách.
        let rows = plane(database)
            .sweep_all_tenants(&CHECK_DOMAINS)?
            .read()
            .find::<DomainRow>()
            .filter(DomainRow::STATUS.eq(PENDING.to_owned()))
            .order_asc(DomainRow::LAST_CHECKED_AT)
            .order_asc(DomainRow::ID)
            .limit(SWEEP_BATCH)
            .all()
            .await?;
        let deadline = Timestamp::now() - SignedDuration::from_hours(24 * PENDING_DAYS);
        let count = rows.len();
        for row in rows {
            let checked = if row.updated_at <= deadline {
                self.expire(database, row).await
            } else {
                self.check_on(database, Actor::system(), row).await.map(|_| ())
            };
            skip_gone(checked)?;
        }
        Ok(count)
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
            .exec()
            .await?;
        tx.commit().await?;
        if updated > 0 {
            let after = DomainRow {
                status: FAILED.to_owned(),
                check_error: Some(reason),
                updated_at: now,
                ..row
            };
            self.record_failed(&after).await?;
            tracing::info!(domain = %after.domain, "tenant domain not verified in time; marked failed");
        }
        Ok(())
    }

    /// Rechecks the `verified` domains on `database` more than `RECHECK_HOURS` hours past their previous
    /// check (job `kernel.verify_domains`): record found → count restarts from 0; not found for the
    /// `MAX_CHECK_FAILURES`-th consecutive time → `failed`. Returns the number of domains examined.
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
            .order_asc(DomainRow::LAST_CHECKED_AT)
            .order_asc(DomainRow::ID)
            .limit(SWEEP_BATCH)
            .all()
            .await?;
        let count = rows.len();
        for row in rows {
            skip_gone(self.recheck(database, row).await.map(|_| ()))?;
        }
        Ok(count)
    }

    /// Looks up DNS for the `verified` domain `row` then writes the result; returns the row after writing.
    /// Every write only writes while the failure count has not been changed by another party: two
    /// concurrent checks count only once and only one writes the event.
    pub(super) async fn recheck(
        &self,
        database: &Database,
        row: DomainRow,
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
                tx.commit().await?;
                if failed && updated > 0 {
                    self.registry.invalidate_domain(&row.domain);
                    let after = self.find_in(database, &row).await?;
                    self.record_failed(&after).await?;
                    tracing::warn!(
                        tenant_id = %after.tenant_id.as_uuid(),
                        domain = %after.domain,
                        failures,
                        "tenant domain lost its DNS record; marked failed"
                    );
                    return Ok(after);
                }
            }
        }
        self.find_in(database, &row).await
    }

    /// Writes `kernel.domain_failed` for a domain that has just become `failed` (skipped if the tenant no
    /// longer exists).
    async fn record_failed(&self, row: &DomainRow) -> Result<(), Error> {
        match self.registry.tenant(TenantId::from_uuid(row.tenant_id.as_uuid())).await {
            Ok(tenant) => {
                let event = DomainFailed(changed(row));
                self.record(&tenant, Actor::system(), row, &event).await
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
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
                    let tenant = self
                        .registry
                        .tenant(TenantId::from_uuid(after.tenant_id.as_uuid()))
                        .await?;
                    let event = DomainVerified(changed(&after));
                    self.record(&tenant, actor, &after, &event).await?;
                    tracing::info!(
                        tenant_id = %tenant.id(),
                        domain = %after.domain,
                        "tenant domain verified"
                    );
                }
                Ok(after)
            }
            Probe::Missing(reason) | Probe::Unreachable(reason) => {
                let reason: String = reason.chars().take(CHECK_ERROR_MAX).collect();
                let plane = plane(database);
                let tx = owner(&plane, &row).begin_write().await?;
                let mut update = tx
                    .update::<DomainRow>()
                    .set(DomainRow::LAST_CHECKED_AT, Some(now))
                    .set(DomainRow::CHECK_ERROR, Some(reason));
                if row.status == FAILED {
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
        let lookup = self.dns.get();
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

// Dòng biến mất khỏi khách đã đọc nó giữa lúc quét (dời sang khách khác khi tách / gộp, hay bị xoá): bỏ qua, lần quét
// sau xét lại dưới khách mới — không bỏ dở cả lô.
fn skip_gone(checked: Result<(), Error>) -> Result<(), Error> {
    match checked {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            tracing::info!(
                code = error.code(),
                "tenant domain moved or removed during the check; skipped"
            );
            Ok(())
        }
        other => other,
    }
}

/// Schedule of the job `kernel.verify_domains`: every 10 minutes, only on the control database (the only place
/// that has domains).
pub(crate) fn schedule() -> Schedule {
    Schedule::new(VERIFY_DOMAINS, VERIFY_DOMAINS, Duration::from_secs(600)).on_control_only()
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
        let rechecked = self.0.recheck_verified(&job.database).await?;
        if rechecked > 0 {
            tracing::info!(rechecked, "verified tenant domains checked again");
        }
        Ok(())
    }
}
