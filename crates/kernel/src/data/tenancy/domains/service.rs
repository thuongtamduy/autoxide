//! The service of tenants' own domains: listing, adding, verifying, revoking, attaching to an organization node.
//! Moved out of `domains.rs` unchanged (split by responsibility).

use super::*;

impl TenantDomains {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        outbox: Outbox,
        dns: DnsSlot,
        orgs: OrgSlot,
        platform_host: Option<String>,
    ) -> Self {
        TenantDomains { registry, outbox, dns, orgs, platform_host }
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

    /// Host names of tenant `tenant`'s verified domains (e.g. `shop.example`), at most 1,000 - for checking
    /// addresses an end user's browser is sent back to (e.g. the `return_url` of a payment). Always empty in
    /// single-tenant mode, where a tenant cannot add domains.
    pub async fn verified_hosts(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let plane = plane(self.control());
        let rows = plane
            .tenant(tenant.id())
            .read()
            .find::<DomainRow>()
            .filter(DomainRow::STATUS.eq(VERIFIED.to_owned()))
            .order_asc(DomainRow::ID)
            .limit(1000)
            .all()
            .await?;
        Ok(rows.into_iter().map(|row| row.domain).collect())
    }

    /// Adds domain `raw` for tenant `tenant` (status `pending`, new verification token). Resubmitting
    /// a domain the tenant already has (`pending` / `verified`) returns it unchanged. A domain another tenant
    /// has verified: `tenant_domain_taken`; another tenant merely waiting on it does not block - whoever
    /// verifies first gets it.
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
        // chỉ đang chờ thì không chặn (P-4).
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
                let now = now();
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
                match tx.insert(row.clone()).exec().await {
                    Ok(_) => tx.commit().await?,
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
                let now = now();
                let tx = mine.begin_write().await?;
                let updated = tx
                    .update::<DomainRow>()
                    .set(DomainRow::ORG_ID, None)
                    .set(DomainRow::STATUS, PENDING.to_owned())
                    .set(DomainRow::VERIFICATION_TOKEN, token)
                    .set(DomainRow::VERIFIED_AT, None)
                    .set(DomainRow::LAST_CHECKED_AT, None)
                    .set(DomainRow::CHECK_ERROR, None)
                    .set(DomainRow::CHECK_FAILURES, 0)
                    .set(DomainRow::CREATED_AT, now)
                    .set(DomainRow::UPDATED_AT, now)
                    .filter(DomainRow::ID.eq(row.id))
                    .filter(DomainRow::STATUS.eq(row.status.clone()))
                    .filter(DomainRow::UPDATED_AT.eq(row.updated_at))
                    .exec()
                    .await?;
                tx.commit().await?;
                if updated == 0 {
                    // Lệnh khác của chính khách này vừa đổi dòng (vừa nhận lại cùng lúc).
                    return self.add_again(tenant, &domain).await;
                }
                self.find(&row).await?
            }
        };
        self.registry.invalidate_domain(&domain);
        let event = DomainAdded(changed(&row));
        self.record(tenant, actor, &row, &event).await?;
        tracing::info!(tenant_id = %tenant.id(), domain = %row.domain, "tenant domain added");
        Ok(describe(row))
    }

    /// Looks up the TXT record of domain `id` of tenant `tenant` right now and returns the new status. A
    /// `failed` domain can be verified again; an already verified domain is returned as it was, unless the
    /// most recent daily recheck did not find the record: then it is rechecked at once (after fixing the
    /// record, the count restarts from 0).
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
            return self.recheck(&database, row).await.map(describe);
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
        let now = now();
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
        tx.commit().await?;
        self.registry.invalidate_domain(&row.domain);
        if updated > 0 {
            let row = DomainRow { status: REVOKED.to_owned(), updated_at: now, ..row };
            let event = DomainRevoked(changed(&row));
            self.record(tenant, actor, &row, &event).await?;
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
        tx.commit().await?;
        if updated == 0 {
            // Vừa bị thu hồi (hay nhận lại bởi khách khác) giữa lúc đọc và lúc ghi.
            return Err(tenant_domain_revoked());
        }
        // Cache của sổ database giữ tên miền → (khách, nút) (`domain_site`): quên dòng này để website
        // thấy nút mới ngay ở máy này (máy khác thấy khi cache hết hạn).
        self.registry.invalidate_domain(&row.domain);
        let after = self.find(&row).await?;
        let event = DomainUpdated {
            id: after.id,
            domain: after.domain.clone(),
            status: after.status.clone(),
            org_id: after.org_id,
            previous_org_id: row.org_id,
        };
        self.record(tenant, actor, &after, &event).await?;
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
            .all_tenants("claims of a domain across tenants")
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
            .all_tenants("verified claim of a domain by another tenant")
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

    async fn find(&self, row: &DomainRow) -> Result<DomainRow, Error> {
        self.find_in(self.control(), row).await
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

    /// Row `id` of tenant `tenant` (including revoked ones); a row of another tenant counts as "not found".
    async fn find_owned(&self, tenant: &TenantContext, id: Uuid) -> Result<DomainRow, Error> {
        let plane = plane(self.control());
        plane
            .tenant(tenant.id())
            .read()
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

    /// Writes `event` of domain `row` to the `kernel` outbox in the tenant's database.
    pub(super) async fn record<E: Event>(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        row: &DomainRow,
        event: &E,
    ) -> Result<(), Error> {
        let subject = format!("kernel.domain:{}", row.id);
        self.outbox
            .record(
                &crate::db::Raw::of(tenant.database().write()),
                tenant,
                actor,
                Some(subject),
                event,
            )
            .await
    }
}
