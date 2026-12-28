//! The service of tenants' own domains: listing, adding, verifying, revoking, attaching to an organization node.
//! Moved out of `domains.rs` unchanged (split by responsibility).

use super::*;

/// Why a domain claim reads the rows of every tenant: a domain belongs to the whole platform, so adding or verifying
/// it must see whether another tenant already holds it.
const DOMAIN_CLAIMS: crate::tenancy::CrossTenant = crate::tenancy::CrossTenant::new(
    "kernel.domain_claims",
    "See the claims of every tenant on a domain, to know whether another tenant verified it first.",
);

impl TenantDomains {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        outbox: Outbox,
        dns: DnsSlot,
        orgs: OrgSlot,
        platform_host: Option<String>,
    ) -> Self {
        let events = ControlEvents::new(registry.clone(), outbox);
        TenantDomains { registry, events, dns, orgs, platform_host }
    }

    /// The installation runs in multi-tenant mode (the only case where own domains take effect).
    pub(crate) fn multi_tenant(&self) -> bool {
        self.registry.mode() == TenancyMode::Multi
    }

    pub(super) fn control(&self) -> &Database {
        self.registry.control()
    }

    /// The domain the tenant submitted, normalized; if not usable: `tenant_domain_invalid`.
    fn checked(&self, raw: &str) -> Result<String, Error> {
        let domain = normalize_domain(raw).ok_or_else(|| tenant_domain_invalid(raw))?;
        if self.platform_host.as_deref() == Some(domain.as_str()) {
            return Err(tenant_domain_invalid(raw));
        }
        Ok(domain)
    }

    /// One page of the domains of tenant `tenant` (excluding revoked domains), newest first unless
    /// `order=asc`.
    pub async fn list(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<TenantDomain>, Error> {
        let plane = plane(self.control());
        let rows = plane
            .tenant(tenant.id())
            .read()
            .find::<DomainRow>()
            .filter(DomainRow::STATUS.ne(REVOKED.to_owned()))
            .page(DomainRow::ID, page)
            .await?;
        Ok(rows.map(describe))
    }

    /// Adds domain `raw` for tenant `tenant` (status `pending`, new verification token). Resubmitting
    /// a domain the tenant already has (`pending` / `verified`) returns it unchanged. A domain another tenant
    /// has verified: `tenant_domain_taken`; another tenant merely waiting on it does not block - whoever
    /// verifies first gets it. A tenant waits on at most [`MAX_PENDING`] domains at once
    /// (`tenant_domain_pending_limit`): every waiting domain costs a DNS lookup every 10 minutes.
    pub async fn add(
        &self,
        actor: Actor,
        tenant: &TenantContext,
        raw: &str,
    ) -> Result<TenantDomain, Error> {
        if self.registry.mode() == TenancyMode::Single {
            return Err(errors::tenant_single_mode());
        }
        let domain = self.checked(raw)?;
        let token = crate::secret::random_token(24)?;
        // Mọi dòng của tên miền này (mỗi khách tối đa một dòng): đã có khách xác minh thì từ chối; khách khác
        // chỉ đang chờ thì không chặn — ai chứng minh quyền sở hữu trước thì
        // được, nhận vơ chưa chứng minh không chặn được ai.
        let claims = self.claims(&domain).await?;
        let me = TenantKey::new(tenant.id());
        let plane = plane(self.control());
        let mine = plane.tenant(tenant.id());
        if let Some(own) = claims
            .iter()
            .find(|row| row.tenant_id == me && (row.status == PENDING || row.status == VERIFIED))
        {
            return Ok(describe(own.clone()));
        }
        if claims.iter().any(|row| row.status == VERIFIED) {
            return Err(tenant_domain_taken(&domain));
        }
        let row = match claims.into_iter().find(|row| row.tenant_id == me) {
            None => {
                let now = Timestamp::now();
                let row = DomainRow {
                    id: Uuid::now_v7(),
                    tenant_id: me,
                    org_id: None,
                    domain: domain.clone(),
                    status: PENDING.to_owned(),
                    verification_token: token,
                    verified_at: None,
                    last_checked_at: None,
                    check_error: None,
                    check_failures: 0,
                    created_at: now,
                    updated_at: now,
                };
                // Cùng khách gửi hai lần cùng lúc: unique index `(domain, tenant_id)` chặn bên sau.
                let tx = mine.begin_write().await?;
                room_for_pending(&tx, tenant.id()).await?;
                match tx.insert(row.clone()).exec().await {
                    Ok(_) => {
                        self.record(&tx, actor, &row, &DomainAdded(changed(&row))).await?;
                        tx.commit().await?;
                    }
                    Err(error) if is_unique_violation(&error) => {
                        tx.rollback().await?;
                        return self.add_again(tenant, &domain).await;
                    }
                    Err(error) => return Err(error),
                }
                row
            }
            Some(row) => {
                // Dòng `failed` / `revoked` của chính khách này: nhận lại từ đầu, mã xác minh mới.
                let now = Timestamp::now();
                let tx = mine.begin_write().await?;
                room_for_pending(&tx, tenant.id()).await?;
                let updated = tx
                    .update::<DomainRow>()
                    .set(DomainRow::ORG_ID, None)
                    .set(DomainRow::STATUS, PENDING.to_owned())
                    .set(DomainRow::VERIFICATION_TOKEN, token)
                    .set(DomainRow::VERIFIED_AT, None)
                    // Giữ `last_checked_at`: đặt về NULL thì gỡ rồi thêm lại là chen lên đầu hàng chờ, và vài khách làm
                    // vậy đều đặn thì tên miền của khách khác không bao giờ tới lượt.
                    .set(DomainRow::CHECK_ERROR, None)
                    .set(DomainRow::CHECK_FAILURES, 0)
                    .set(DomainRow::CREATED_AT, now)
                    .set(DomainRow::UPDATED_AT, now)
                    .filter(DomainRow::ID.eq(row.id))
                    .filter(DomainRow::STATUS.eq(row.status.clone()))
                    .filter(DomainRow::UPDATED_AT.eq(row.updated_at))
                    .exec()
                    .await?;
                if updated == 0 {
                    // Lệnh khác của chính khách này vừa đổi dòng (vừa nhận lại cùng lúc).
                    tx.rollback().await?;
                    return self.add_again(tenant, &domain).await;
                }
                let row = written(&tx, row.id).await?;
                self.record(&tx, actor, &row, &DomainAdded(changed(&row))).await?;
                tx.commit().await?;
                row
            }
        };
        self.registry.invalidate_domain(&domain);
        tracing::info!(tenant_id = %tenant.id(), domain = %row.domain, "tenant domain added");
        Ok(describe(row))
    }

    /// Looks up the TXT record of domain `id` of tenant `tenant` right now and returns the new status. A
    /// `failed` domain can be verified again; an already verified domain is returned as it was, unless the
    /// most recent daily recheck did not find the record: then it is rechecked at once. Finding the record restarts
    /// the count from 0; not finding it changes nothing but the reason shown: only the daily checks count towards
    /// `failed`, so calling this while the DNS change spreads never costs the domain.
    pub async fn verify(
        &self,
        actor: Actor,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<TenantDomain, Error> {
        let row = self.owned(tenant, id).await?;
        if row.status == VERIFIED {
            if row.check_failures == 0 {
                return Ok(describe(row));
            }
            let database = self.control().clone();
            return self.recheck(&database, row, Asked::ByHand).await.map(describe);
        }
        let row = self.check(actor, row).await?;
        Ok(describe(row))
    }

    /// Revokes domain `id` of tenant `tenant` (`revoked`): requests to that domain no longer reach
    /// the tenant. Revoking an already revoked domain changes nothing.
    pub async fn revoke(
        &self,
        actor: Actor,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let row = self.find_owned(tenant, id).await?;
        if row.status == REVOKED {
            return Ok(());
        }
        let now = Timestamp::now();
        let plane = plane(self.control());
        let tx = plane.tenant(tenant.id()).begin_write().await?;
        let updated = tx
            .update::<DomainRow>()
            .set(DomainRow::STATUS, REVOKED.to_owned())
            .set(DomainRow::UPDATED_AT, now)
            .filter(DomainRow::ID.eq(row.id))
            .filter(DomainRow::STATUS.ne(REVOKED.to_owned()))
            .exec()
            .await?;
        if updated > 0 {
            let row = DomainRow { status: REVOKED.to_owned(), updated_at: now, ..row.clone() };
            self.record(&tx, actor, &row, &DomainRevoked(changed(&row))).await?;
        }
        tx.commit().await?;
        self.registry.invalidate_domain(&row.domain);
        if updated > 0 {
            tracing::info!(tenant_id = %tenant.id(), domain = %row.domain, "tenant domain revoked");
        }
        Ok(())
    }

    /// Attaches domain `id` of tenant `tenant` to node `org` of the tenant's organization tree (`None`:
    /// detach, the domain belongs to the whole tenant). The node must belong to the tenant, asked of
    /// [`OrgNodes`]; if no module publishes an organization tree, only `None` is accepted. A revoked
    /// domain: `tenant_domain_revoked`. Attaching again to the node it is already attached to changes
    /// nothing and writes no event. Does not change the status or `updated_at` (the 7-day deadline of a
    /// `pending` domain counts from it). Two concurrent attach commands: the later write wins.
    pub async fn assign_org(
        &self,
        actor: Actor,
        tenant: &TenantContext,
        id: Uuid,
        org: Option<OrgId>,
    ) -> Result<TenantDomain, Error> {
        let row = self.find_owned(tenant, id).await?;
        if row.status == REVOKED {
            return Err(tenant_domain_revoked());
        }
        let org_id = org.map(|org| org.as_uuid());
        if row.org_id == org_id {
            return Ok(describe(row));
        }
        if let Some(org) = org {
            // Hỏi cây tổ chức NGOÀI mọi lệnh ghi: module khác có thể đọc database của nó.
            let problem = match self.orgs.get() {
                Some(nodes) if nodes.has_node(tenant, org).await? => None,
                Some(_) => Some(FieldError::new(
                    "org_id",
                    "not_found",
                    "is not a node of this tenant's organization tree; send `null` to attach the \
                     domain to the tenant as a whole",
                )),
                None => Some(FieldError::new(
                    "org_id",
                    "unsupported",
                    "cannot name a node: no installed module keeps an organization tree; send \
                     `null`",
                )),
            };
            if let Some(problem) = problem {
                return Err(Error::validation(vec![problem]));
            }
        }
        let plane = plane(self.control());
        let tx = plane.tenant(tenant.id()).begin_write().await?;
        let updated = tx
            .update::<DomainRow>()
            .set(DomainRow::ORG_ID, org_id)
            .filter(DomainRow::ID.eq(row.id))
            .filter(DomainRow::STATUS.ne(REVOKED.to_owned()))
            .exec()
            .await?;
        if updated == 0 {
            // Vừa bị thu hồi (hay nhận lại bởi khách khác) giữa lúc đọc và lúc ghi.
            return Err(tenant_domain_revoked());
        }
        let after = written(&tx, row.id).await?;
        let event = DomainUpdated {
            id: after.id,
            domain: after.domain.clone(),
            status: after.status.clone(),
            org_id: after.org_id,
            previous_org_id: row.org_id,
        };
        self.record(&tx, actor, &after, &event).await?;
        tx.commit().await?;
        // `RequestDomain` đọc nút từ ảnh chụp tên miền: bỏ bản cũ để request kế tiếp ở máy chủ này thấy nút mới.
        self.registry.invalidate_domain(&row.domain);
        tracing::info!(
            tenant_id = %tenant.id(),
            domain = %after.domain,
            org_id = ?after.org_id,
            "tenant domain attached to an organization node"
        );
        Ok(describe(after))
    }

    /// Whether domain `raw` is verified and its tenant is active: for Caddy's `ask` query
    /// (on-demand TLS certificate issuance). Goes through the database registry's cache.
    pub async fn allowed(&self, raw: &str) -> Result<bool, Error> {
        let Some(domain) = normalize_domain(raw) else {
            return Ok(false);
        };
        match self.registry.tenant_by_domain(&domain).await {
            Ok(Some(tenant)) => Ok(tenant.status() == TenantStatus::Active),
            Ok(None) => Ok(false),
            // Dòng tên miền trỏ khách đã mất: coi như không có.
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Every row of `domain` (one per tenant at most), latest committed state: `add` decides from it.
    async fn claims(&self, domain: &str) -> Result<Vec<DomainRow>, Error> {
        // tenant-scope: một tên miền thuộc cả nền tảng; phải thấy dòng của mọi khách để biết đã có ai xác minh chưa.
        plane(self.control())
            .sweep_all_tenants(&DOMAIN_CLAIMS)?
            .read_latest()
            .find::<DomainRow>()
            .filter(DomainRow::DOMAIN.eq(domain.to_owned()))
            .all()
            .await
    }

    /// Whether another tenant holds `row`'s domain as `verified`.
    pub(super) async fn verified_elsewhere(
        &self,
        database: &Database,
        row: &DomainRow,
    ) -> Result<bool, Error> {
        // tenant-scope: tên miền thuộc cả nền tảng; hỏi dòng `verified` của khách KHÁC.
        plane(database)
            .sweep_all_tenants(&DOMAIN_CLAIMS)?
            .read_latest()
            .find::<DomainRow>()
            .filter(DomainRow::DOMAIN.eq(row.domain.clone()))
            .filter(DomainRow::STATUS.eq(VERIFIED.to_owned()))
            .filter(DomainRow::TENANT_ID.ne(row.tenant_id))
            .exists()
            .await
    }

    /// The tenant's own row for `domain` after a concurrent `add` of the same tenant won the race.
    async fn add_again(&self, tenant: &TenantContext, domain: &str) -> Result<TenantDomain, Error> {
        let claims = self.claims(domain).await?;
        claims
            .into_iter()
            .find(|row| row.tenant_id == TenantKey::new(tenant.id()) && row.status == PENDING)
            .map(describe)
            .ok_or_else(|| tenant_domain_taken(domain))
    }

    /// `row` proved ownership but another tenant verified the domain first: the claim becomes `failed` with
    /// the reason (no event: nothing the tenant could use changed).
    pub(super) async fn lost_race(
        &self,
        database: &Database,
        row: DomainRow,
        now: Timestamp,
    ) -> Result<DomainRow, Error> {
        let plane = plane(database);
        let tx = owner(&plane, &row).begin_write().await?;
        tx.update::<DomainRow>()
            .set(DomainRow::STATUS, FAILED.to_owned())
            .set(DomainRow::LAST_CHECKED_AT, Some(now))
            .set(DomainRow::CHECK_ERROR, Some(TAKEN_BY_ANOTHER.to_owned()))
            .set(DomainRow::UPDATED_AT, now)
            .filter(DomainRow::ID.eq(row.id))
            .filter(DomainRow::STATUS.eq(row.status.clone()))
            .exec()
            .await?;
        tx.commit().await?;
        tracing::info!(domain = %row.domain, "tenant domain claim lost: verified by another tenant first");
        self.find_in(database, &row).await
    }

    /// Row `row` as committed now (after a write), read through its tenant's handle.
    pub(super) async fn find_in(
        &self,
        database: &Database,
        row: &DomainRow,
    ) -> Result<DomainRow, Error> {
        // Bản vừa commit: read replica có thể chưa kịp có dòng vừa ghi.
        let plane = plane(database);
        owner(&plane, row)
            .read_latest()
            .find::<DomainRow>()
            .filter(DomainRow::ID.eq(row.id))
            .one()
            .await?
            .ok_or_else(tenant_domain_not_found)
    }

    /// Row `id` of tenant `tenant` (including revoked ones); a row of another tenant counts as "not found". The latest
    /// committed state: `verify`, `revoke` and `assign_org` decide from it whether to write.
    async fn find_owned(&self, tenant: &TenantContext, id: Uuid) -> Result<DomainRow, Error> {
        let plane = plane(self.control());
        plane
            .tenant(tenant.id())
            .read_latest()
            .find::<DomainRow>()
            .filter(DomainRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(tenant_domain_not_found)
    }

    /// Like [`find_owned`](Self::find_owned), not counting revoked domains.
    async fn owned(&self, tenant: &TenantContext, id: Uuid) -> Result<DomainRow, Error> {
        let row = self.find_owned(tenant, id).await?;
        if row.status == REVOKED { Err(tenant_domain_not_found()) } else { Ok(row) }
    }

    /// Records `event` of domain `row` in `transaction`, the one that changes the row (`control_events`).
    pub(super) async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        actor: Actor,
        row: &DomainRow,
        event: &E,
    ) -> Result<(), Error> {
        let subject = format!("kernel.domain:{}", row.id);
        let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
        self.events.record(transaction, tenant, actor, subject, event).await
    }
}

/// Domain `id` as `transaction` has just written it.
pub(super) async fn written(transaction: &TenantTx, id: Uuid) -> Result<DomainRow, Error> {
    transaction
        .find::<DomainRow>()
        .filter(DomainRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(tenant_domain_not_found)
}

/// Refuses one more `pending` domain of `tenant` when it already waits on [`MAX_PENDING`].
async fn room_for_pending(transaction: &TenantTx, tenant: TenantId) -> Result<(), Error> {
    if has_room(transaction, tenant).await? {
        Ok(())
    } else {
        Err(tenant_domain_pending_limit(MAX_PENDING))
    }
}

/// Whether `tenant` may have one more `pending` domain, until the end of `transaction`.
//
// Khoá dòng khách trước khi đếm: hai lệnh thêm cùng lúc thì lệnh sau đếm cả dòng của lệnh trước (Postgres READ
// COMMITTED: không khoá thì cả hai cùng thấy "còn chỗ").
pub(super) async fn has_room(transaction: &TenantTx, tenant: TenantId) -> Result<bool, Error> {
    transaction
        .find::<TenantRow>()
        .for_update()
        .filter(TenantRow::ID.eq(tenant.as_uuid()))
        .one()
        .await?;
    let pending = transaction
        .find::<DomainRow>()
        .filter(DomainRow::STATUS.eq(PENDING.to_owned()))
        .count()
        .await?;
    Ok(pending < MAX_PENDING)
}
