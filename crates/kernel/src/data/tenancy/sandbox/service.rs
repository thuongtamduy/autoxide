//! Sandbox service: create, extend, delete, expire; the job that copies configuration and then activates. REST
//! and MCP tools both call into it.

use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

use super::entity::SandboxRow;
use super::{
    EXPIRE_SANDBOXES, SANDBOX_COPY, SANDBOX_DAYS, SANDBOX_MAX_PRODUCTS, SANDBOXES_LIMIT,
    SANDBOXES_MANAGE, SANDBOXES_READ, TenantKind, sandbox_nested, sandbox_not_found,
};
use crate::access::Principal;
use crate::config::{ConfigReader, Invalid};
use crate::db::{ControlPlane, Queries as _};
use crate::entitlement::EntitlementsHandle;
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, Outbox};
use crate::job::{EnqueueOptions, JobContext, JobHandler, JobQueue, JobRegistration, Schedule};
use crate::module::StartContext;
use crate::pagination::{Page, PageRequest};
use crate::tenancy::{
    DatabaseRegistry, TENANTS_MANAGE, TenantAdmin, TenantChanges, TenantContext, TenantId,
    TenantStatus, errors, require_platform,
};
use crate::time::Duration;

/// A sandbox: a test copy of a tenant with its configuration and no personal data. Partners are
/// always simulated there and mail and webhooks do not leave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Sandbox {
    /// Id of the sandbox tenant: send it in `Autoxide-Tenant` to work inside it.
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    /// `provisioning` (being copied), `active`, `suspended` (expired, being deleted) or `deleted`.
    #[schema(example = "active")]
    pub status: String,
    /// The real tenant it was made from.
    pub sandbox_of: Uuid,
    /// When it is deleted unless extended.
    pub expires_at: Option<Timestamp>,
    /// Products asked to copy.
    pub products: u32,
    /// Role of the real tenant whose holders may enter the sandbox; `null`: the `admin` role.
    pub role_id: Option<Uuid>,
    pub created_at: Timestamp,
}

/// A new sandbox and the job copying the configuration into it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct SandboxCreated {
    #[serde(flatten)]
    pub sandbox: Sandbox,
    /// The background job copying the configuration; follow it at
    /// `GET /api/v1/kernel/jobs/{id}`. The sandbox becomes `active` when it is done.
    pub job_id: Option<Uuid>,
}

/// A new sandbox.
#[derive(Debug, Clone, Default, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct NewSandbox {
    /// 1 to 200 characters.
    #[schema(example = "Try the new theme")]
    pub name: String,
    /// Products to copy (0 by default), at most `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`.
    pub products: Option<u32>,
    /// Role of your tenant whose holders may enter the sandbox; the `admin` role when omitted.
    pub role_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Options {
    #[serde(default)]
    products: u32,
    #[serde(default)]
    role_id: Option<Uuid>,
}

fn options_of(row: &SandboxRow) -> Options {
    row.sandbox_options
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

fn describe(row: &SandboxRow) -> Sandbox {
    let options = options_of(row);
    Sandbox {
        id: row.id,
        slug: row.slug.clone(),
        name: row.name.clone(),
        status: row.status.clone(),
        sandbox_of: row.sandbox_of.unwrap_or_default(),
        expires_at: row.sandbox_expires_at,
        products: options.products,
        role_id: options.role_id,
        created_at: row.created_at,
    }
}

/// A sandbox (test copy) of the tenant.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct SandboxChanged {
    sandbox_id: Uuid,
    sandbox_of: Uuid,
    expires_at: Option<Timestamp>,
    role_id: Option<Uuid>,
}

macro_rules! event {
    ($kind:ident, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`.")]
        #[derive(Debug, Serialize, utoipa::ToSchema)]
        #[serde(transparent)]
        pub(in crate::tenancy) struct $kind(SandboxChanged);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(SandboxCreatedEvent, "kernel.sandbox_created");
event!(SandboxExtended, "kernel.sandbox_extended");
event!(SandboxDeleted, "kernel.sandbox_deleted");

fn changed(row: &SandboxRow) -> SandboxChanged {
    SandboxChanged {
        sandbox_id: row.id,
        sandbox_of: row.sandbox_of.unwrap_or_default(),
        expires_at: row.sandbox_expires_at,
        role_id: options_of(row).role_id,
    }
}

/// A tenant's sandboxes: create, extend, delete, expire.
pub struct TenantSandboxes {
    pub(super) registry: DatabaseRegistry,
    admin: Arc<TenantAdmin>,
    pub(super) outbox: Outbox,
    jobs: JobQueue,
    entitlements: EntitlementsHandle,
    days: i64,
    max_products: u32,
    /// Copy / push of every module (filled after every module starts).
    pub(super) catalog: super::copy::SandboxCatalog,
}

impl TenantSandboxes {
    fn control(&self) -> &crate::database::Database {
        self.registry.control()
    }

    // Handle control-plane của kernel: bảng `kernel_tenants` qua lớp `db`.
    fn plane(&self) -> ControlPlane {
        ControlPlane::new(self.control().clone(), "kernel")
    }

    /// The source tenant `id` whose sandboxes the caller (at tenant `tenant`) may manage: their own tenant, or
    /// platform staff with `kernel.tenants.manage`. Otherwise: `tenant_not_found` (the tenant is not revealed).
    async fn source(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<TenantContext, Error> {
        if tenant.id().as_uuid() == id {
            return Ok(tenant.clone());
        }
        if require_platform(principal).is_ok() && principal.has(&TENANTS_MANAGE) {
            return self.registry.tenant(TenantId::from_uuid(id)).await;
        }
        Err(errors::tenant_not_found(&id.to_string()))
    }

    /// Sandbox row `id` of the caller's tenant (or platform staff); otherwise → `tenancy.sandbox_not_found`.
    pub(super) async fn owned(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SandboxRow, Error> {
        let row = self
            .plane()
            .read()
            .find::<SandboxRow>()
            .filter(SandboxRow::ID.eq(id))
            .filter(SandboxRow::KIND.eq(TenantKind::Sandbox.as_str().to_owned()))
            .filter(SandboxRow::STATUS.ne(TenantStatus::Deleted.as_str().to_owned()))
            .one()
            .await?
            .ok_or_else(|| sandbox_not_found(id))?;
        let mine = row.sandbox_of == Some(tenant.id().as_uuid());
        principal.ask(|who| {
            let staff = require_platform(who).is_ok() && who.has(&TENANTS_MANAGE);
            if mine || staff { Ok(()) } else { Err(sandbox_not_found(id)) }
        })?;
        Ok(row)
    }

    /// A page of (not deleted) sandboxes of tenant `source_id`, newest first.
    pub async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        source_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Sandbox>, Error> {
        principal.require(&SANDBOXES_READ)?;
        let source = self.source(tenant, principal, source_id).await?;
        let plane = self.plane();
        let page = plane
            .read()
            .find::<SandboxRow>()
            .filter(SandboxRow::KIND.eq(TenantKind::Sandbox.as_str().to_owned()))
            .filter(SandboxRow::SANDBOX_OF.eq(Some(source.id().as_uuid())))
            .filter(SandboxRow::STATUS.ne(TenantStatus::Deleted.as_str().to_owned()))
            .page(SandboxRow::ID, page)
            .await?;
        Ok(page.map(|row| describe(&row)))
    }

    /// Number of sandboxes the tenant may hold at once: the plan's level; 1 when the plan sets none (or no subscription).
    async fn allowed(&self, source: TenantId) -> Result<Option<i64>, Error> {
        let snapshot = self.entitlements.snapshot(source).await?;
        if snapshot.unrestricted {
            return Ok(Some(1));
        }
        Ok(match snapshot.limits.get(SANDBOXES_LIMIT.key()) {
            None => Some(1),
            Some(limit) => *limit,
        })
    }

    /// Creates a sandbox of tenant `source_id`: a `provisioning` row on the same placement as the source
    /// tenant, then the `kernel.sandbox_copy` job seeds initial data, copies configuration and activates.
    pub async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        source_id: Uuid,
        input: NewSandbox,
    ) -> Result<SandboxCreated, Error> {
        principal.require(&SANDBOXES_MANAGE)?;
        if tenant.is_sandbox() {
            return Err(sandbox_nested());
        }
        // Sandbox sao dữ liệu của khách (cấu hình, sản phẩm): chỉ tạo được từ BÊN TRONG khách đó —
        // nhân sự nền tảng phải vào khách bằng lần cấp quyền vào hỗ trợ trước, như xuất dữ liệu;
        // xem danh sách, gia hạn, xoá vẫn làm từ khách nền tảng.
        if tenant.id().as_uuid() != source_id {
            if require_platform(principal).is_ok() && principal.has(&TENANTS_MANAGE) {
                return Err(super::sandbox_needs_tenant_access(source_id));
            }
            return Err(errors::tenant_not_found(&source_id.to_string()));
        }
        let source = tenant.clone();
        if source.is_sandbox() {
            return Err(sandbox_nested());
        }
        if source.is_platform() {
            return Err(super::sandbox_forbidden("sandbox_of_platform"));
        }
        // Chuỗi sandbox chỉ một bậc (sandbox → khách thật): đọc dòng của khách gốc từ sổ khách (không tin bản trong
        // cache), khách gốc là sandbox hay tự trỏ tới khách khác thì từ chối — không bao giờ tạo được vòng.
        let origin = self
            .plane()
            .read_latest()
            .find::<SandboxRow>()
            .filter(SandboxRow::ID.eq(source.id().as_uuid()))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&source_id.to_string()))?;
        if origin.kind != TenantKind::Production.as_str() || origin.sandbox_of.is_some() {
            return Err(sandbox_nested());
        }
        let name = input.name.trim().to_owned();
        let products = input.products.unwrap_or(0);
        let mut problems = Vec::new();
        if name.is_empty() || name.chars().count() > 200 {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        if products > self.max_products {
            problems.push(
                FieldError::new("products", "range", "must be at most {max}")
                    .with_param("max", self.max_products),
            );
        }
        // Role không có ở khách (ID bịa, role của khách khác): từ chối rõ thay vì tạo sandbox không ai vào được.
        // Bộ xác thực không giữ role (`None`) thì nhận như trước — module `auth` vẫn không uỷ quyền role lạ.
        let unknown_role = match (input.role_id, self.catalog.authenticator()) {
            (Some(role), Some(authenticator))
                if authenticator.role_exists(&source, role).await? == Some(false) =>
            {
                Some(role)
            }
            _ => None,
        };
        if let Some(role) = unknown_role {
            // Còn lỗi khác: báo chung một lần, role thành một lỗi của trường `role_id`.
            if problems.is_empty() {
                return Err(super::sandbox_role_not_found(role));
            }
            problems.push(FieldError::new(
                "role_id",
                "tenancy.sandbox_role_not_found",
                "is not a role of your tenant",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let plane = self.plane();
        let used = plane
            .read()
            .find::<SandboxRow>()
            .filter(SandboxRow::KIND.eq(TenantKind::Sandbox.as_str().to_owned()))
            .filter(SandboxRow::SANDBOX_OF.eq(Some(source.id().as_uuid())))
            .filter(SandboxRow::STATUS.ne(TenantStatus::Deleted.as_str().to_owned()))
            .count()
            .await?;
        if let Some(max) = self.allowed(source.id()).await?
            && used >= max
        {
            return Err(crate::entitlement::limit_exceeded(SANDBOXES_LIMIT.key(), used, max));
        }
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        let simple = id.simple().to_string();
        let prefix: String = source.slug().chars().take(40).collect();
        let slug = format!("{}-sandbox-{}", prefix.trim_end_matches('-'), &simple[24..]);
        let options = Options { products, role_id: input.role_id };
        let row = SandboxRow {
            id,
            slug,
            name,
            status: TenantStatus::Provisioning.as_str().to_owned(),
            parent_id: None,
            placement_id: source.placement().as_uuid(),
            created_at: now,
            updated_at: now,
            read_only: false,
            path: crate::tenancy::admin::tenant_path(None, id),
            kind: TenantKind::Sandbox.as_str().to_owned(),
            sandbox_of: Some(source.id().as_uuid()),
            sandbox_expires_at: Some(now + Duration::from_days(self.days)),
            sandbox_options: Some(serde_json::to_string(&options).map_err(Error::internal)?),
        };
        let write = plane.begin_write().await?;
        // Như khi tạo khách: khoá dòng placement tới hết transaction, để lệnh đổi nơi lưu file của placement (chỉ được khi
        // chưa có khách) không đếm xong rồi mới thấy sandbox này.
        crate::tenancy::admin::hold_placement(&write, row.placement_id).await.map_err(|error| {
            // Người gọi là quản trị của khách: tên placement và lệnh `migrate` là chuyện của người vận hành.
            if error.code() == "tenant_placement_behind" {
                super::sandbox_database_behind()
            } else {
                error
            }
        })?;
        write.insert(row.clone()).exec().await?;
        write.commit().await?;
        let job_id = self.enqueue_copy(&source, principal, &row).await?;
        tracing::info!(sandbox_id = %row.id, tenant_id = %source.id(), "sandbox created; copying");
        Ok(SandboxCreated { sandbox: describe(&row), job_id })
    }

    /// Queues the configuration-copy job at the source tenant's database, with a tracking row (the shared API job).
    async fn enqueue_copy(
        &self,
        source: &TenantContext,
        principal: &Principal,
        row: &SandboxRow,
    ) -> Result<Option<Uuid>, Error> {
        let transaction = source.database().begin_write().await?;
        let options = EnqueueOptions::default().unique_key(format!("sandbox_copy:{}", row.id));
        let payload = json!({"sandbox_id": row.id});
        let job = self
            .jobs
            .enqueue_value(&transaction, source.id(), SANDBOX_COPY, payload, options)
            .await?;
        if let Some(job) = job {
            let label = format!("Copy of the configuration into the sandbox “{}”", row.name);
            let by = Some(principal.user_id());
            crate::job::runs::track(
                &crate::db::Raw::of(&transaction),
                source,
                "kernel",
                job,
                SANDBOX_COPY,
                &label,
                by,
                None,
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(job)
    }

    /// The `kernel.sandbox_copy` job: seeds the initial data of every module (as for a new tenant),
    /// activates, records `kernel.sandbox_created` at the source tenant. Re-runnable (event listeners
    /// tolerate redelivery).
    async fn copy(&self, sandbox_id: Uuid) -> Result<(), Error> {
        // Bản vừa commit: job chạy ngay sau khi dòng sandbox được ghi (bản đọc có thể chưa thấy nó), và trạng thái quyết
        // định job có làm gì không.
        let found = self
            .plane()
            .read_latest()
            .find::<SandboxRow>()
            .filter(SandboxRow::ID.eq(sandbox_id))
            .one()
            .await?;
        let Some(row) = found else {
            return Ok(());
        };
        if set_aside(&row.status) {
            return Ok(());
        }
        let source_id = row.sandbox_of.ok_or_else(|| Error::internal("a sandbox has no source"))?;
        let source = self.registry.tenant(TenantId::from_uuid(source_id)).await?;
        if let Err(error) = self.admin.provision(Actor::system(), &sandbox_id.to_string()).await {
            // Bị bỏ dở giữa chừng (tạm khoá để xoá hẳn, đã xoá / gộp): job xong, không thử lại. Trạng thái tạm khác
            // (đang dời, tách / gộp): lỗi, job thử lại sau.
            let now = self
                .plane()
                .read_latest()
                .find::<SandboxRow>()
                .filter(SandboxRow::ID.eq(sandbox_id))
                .one()
                .await?;
            if now.as_ref().is_none_or(|now| set_aside(&now.status)) {
                tracing::info!(sandbox_id = %sandbox_id, code = error.code(), "sandbox set aside while it was being set up; not copied");
                return Ok(());
            }
            return Err(error);
        }
        // Sao cấu hình trước khi ghi `kernel.sandbox_created`: nhân viên chỉ vào được (uỷ quyền tạo
        // khi nghe event) khi bản sao đã đủ. Chạy lại được: bản đã sao bị bỏ qua.
        self.registry.invalidate(TenantId::from_uuid(sandbox_id));
        let sandbox = self.registry.tenant(TenantId::from_uuid(sandbox_id)).await?;
        let options = super::copy::SandboxOptions { products: options_of(&row).products };
        self.copy_configuration(&source, &sandbox, options).await?;
        let event = SandboxCreatedEvent(changed(&row));
        self.record(&source, Actor::system(), row.id, &event).await?;
        tracing::info!(sandbox_id = %sandbox_id, "sandbox ready");
        Ok(())
    }

    pub(super) async fn record<E: Event>(
        &self,
        source: &TenantContext,
        actor: Actor,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = Some(format!("kernel.sandbox:{id}"));
        self.outbox
            .record(&crate::db::Raw::of(source.database().write()), source, actor, subject, event)
            .await
    }

    /// Extends sandbox `id`: expires again after `AUTOXIDE_TENANCY_SANDBOX_DAYS` days from now.
    pub async fn extend(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Sandbox, Error> {
        principal.require(&SANDBOXES_MANAGE)?;
        self.owned(tenant, principal, id).await?;
        let plane = self.plane();
        let write = plane.begin_write().await?;
        let updated = write
            .update::<SandboxRow>()
            .set(
                SandboxRow::SANDBOX_EXPIRES_AT,
                Some(Timestamp::now() + Duration::from_days(self.days)),
            )
            .set(SandboxRow::UPDATED_AT, Timestamp::now())
            .filter(SandboxRow::ID.eq(id))
            .returning()
            .await?;
        write.commit().await?;
        let row = updated.into_iter().next().ok_or_else(|| sandbox_not_found(id))?;
        self.registry.invalidate(TenantId::from_uuid(id));
        let source = self.registry.tenant(TenantId::from_uuid(row.sandbox_of.unwrap_or_default()));
        self.record(&source.await?, Actor::from(principal), id, &SandboxExtended(changed(&row)))
            .await?;
        Ok(describe(&row))
    }

    /// Deletes sandbox `id` immediately through the tenant erasure flow (suspend, then permanently erase the data).
    pub async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&SANDBOXES_MANAGE)?;
        let row = self.owned(tenant, principal, id).await?;
        self.remove(row, Actor::from(principal), "Sandbox deleted").await
    }

    async fn remove(&self, row: SandboxRow, actor: Actor, reason: &str) -> Result<(), Error> {
        let id = row.id;
        // Khách đã gộp hay chưa dựng xong xoá hẳn được ngay (không đổi trạng thái tay được); khách khác tạm khoá trước.
        let erasable_now = [
            TenantStatus::Suspended,
            TenantStatus::Merged,
            TenantStatus::Provisioning,
            TenantStatus::Abandoned,
        ]
        .iter()
        .any(|status| row.status == status.as_str());
        if !erasable_now {
            let changes = TenantChanges {
                status: Some(TenantStatus::Suspended.as_str().to_owned()),
                reason: Some(reason.to_owned()),
                ..TenantChanges::default()
            };
            self.admin.update(actor, id, changes, None).await?;
        }
        self.admin.erase(actor, &id.to_string(), reason).await?;
        if let Some(source) = row.sandbox_of {
            match self.registry.tenant(TenantId::from_uuid(source)).await {
                Ok(source) => {
                    self.record(&source, actor, id, &SandboxDeleted(changed(&row))).await?
                }
                // Khách gốc đã xoá: không còn chỗ ghi event, cũng không còn ai cần thu hồi.
                Err(error) => tracing::warn!(%error, sandbox_id = %id, "sandbox source is gone"),
            }
        }
        tracing::info!(sandbox_id = %id, reason, "sandbox deleted");
        Ok(())
    }

    /// The `kernel.expire_sandboxes` schedule: deletes expired sandboxes, and sandboxes whose source tenant
    /// was deleted / merged. Returns the number of sandboxes deleted (operator commands and tests can call it
    /// directly).
    pub async fn expire_due(&self) -> Result<u64, Error> {
        let now = Timestamp::now();
        let plane = self.plane();
        let read = plane.read();
        let rows = read
            .find::<SandboxRow>()
            .filter(SandboxRow::KIND.eq(TenantKind::Sandbox.as_str().to_owned()))
            .filter(SandboxRow::STATUS.ne(TenantStatus::Deleted.as_str().to_owned()))
            .all()
            .await?;
        let mut removed = 0;
        for row in rows {
            let expired = row.sandbox_expires_at.is_some_and(|at| at <= now);
            let orphan = match row.sandbox_of {
                None => true,
                Some(source) => read
                    .find::<SandboxRow>()
                    .filter(SandboxRow::ID.eq(source))
                    .one()
                    .await?
                    .is_none_or(|source| {
                        source.status == TenantStatus::Deleted.as_str()
                            || source.status == TenantStatus::Merged.as_str()
                    }),
            };
            if !(expired || orphan) {
                continue;
            }
            let id = row.id;
            let reason = if expired { "Sandbox expired" } else { "The sandbox's tenant is gone" };
            match self.remove(row, Actor::system(), reason).await {
                Ok(()) => removed += 1,
                // Một sandbox hỏng không chặn các sandbox khác; lượt sau thử lại.
                Err(error) => tracing::warn!(%error, sandbox_id = %id, "expiring a sandbox failed"),
            }
        }
        Ok(removed)
    }
}

/// Runner of the `kernel.sandbox_copy` job (a job of the source tenant, payload `{"sandbox_id": …}`).
pub(crate) struct CopyRunner(pub(crate) Arc<TenantSandboxes>);

#[async_trait::async_trait]
impl JobHandler for CopyRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let id = job.payload["sandbox_id"]
            .as_str()
            .and_then(|raw| raw.parse::<Uuid>().ok())
            .ok_or_else(|| Error::internal("a sandbox copy job without `sandbox_id`"))?;
        self.0.copy(id).await
    }
}

/// Runner of the `kernel.expire_sandboxes` schedule (control database).
pub(crate) struct ExpireRunner(pub(crate) Arc<TenantSandboxes>);

#[async_trait::async_trait]
impl JobHandler for ExpireRunner {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let removed = self.0.expire_due().await?;
        if removed > 0 {
            tracing::info!(removed, "expired sandboxes deleted");
        }
        Ok(())
    }
}

/// The `kernel` module's part for sandboxes: configuration, service, routes, tools, jobs, schedule.
pub(crate) struct Wiring {
    days: i64,
    max_products: u32,
    service: Option<Arc<TenantSandboxes>>,
}

impl Default for Wiring {
    fn default() -> Self {
        Wiring { days: 30, max_products: 50, service: None }
    }
}

impl Wiring {
    /// Reads `AUTOXIDE_TENANCY_SANDBOX_DAYS` and `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<(i64, u32), Invalid> {
        let days =
            reader.get_with(&SANDBOX_DAYS, |raw| crate::config::parse_in_range(raw, 1i64, 365));
        let products = reader
            .get_with(&SANDBOX_MAX_PRODUCTS, |raw| crate::config::parse_in_range(raw, 0u32, 1000));
        Ok((days?, products?))
    }

    pub(crate) fn set(&mut self, (days, max_products): (i64, u32)) {
        self.days = days;
        self.max_products = max_products;
    }

    pub(crate) fn start(
        &mut self,
        context: &mut StartContext<'_>,
        admin: Arc<TenantAdmin>,
    ) -> Result<(), Error> {
        let service = Arc::new(TenantSandboxes {
            registry: context.tenancy().clone(),
            admin,
            outbox: context.outbox()?,
            jobs: context.jobs(),
            entitlements: context.entitlements(),
            days: self.days,
            max_products: self.max_products,
            catalog: context.sandbox_catalog(),
        });
        context.provide::<TenantSandboxes>(service.clone())?;
        self.service = Some(service);
        Ok(())
    }

    pub(crate) fn routes(&self) -> utoipa_axum::router::OpenApiRouter {
        self.service
            .clone()
            .map_or_else(utoipa_axum::router::OpenApiRouter::new, super::http::routes)
    }

    pub(crate) fn tools(&self) -> Vec<crate::mcp::Tool> {
        self.service.clone().map_or_else(Vec::new, super::tools::all)
    }

    pub(crate) fn jobs(&self) -> Vec<JobRegistration> {
        let Some(service) = &self.service else { return Vec::new() };
        vec![
            JobRegistration::new(SANDBOX_COPY, Arc::new(CopyRunner(service.clone()))),
            JobRegistration::new(EXPIRE_SANDBOXES, Arc::new(ExpireRunner(service.clone()))),
        ]
    }

    /// Every hour, on the control database only (the only one with the tenant registry); `single` mode has none.
    pub(crate) fn schedules(&self, multi: bool) -> Vec<Schedule> {
        if !multi || self.service.is_none() {
            return Vec::new();
        }
        let every = std::time::Duration::from_secs(3600);
        vec![Schedule::new(EXPIRE_SANDBOXES, EXPIRE_SANDBOXES, every).on_control_only()]
    }
}

/// A sandbox in status `status` was set aside (suspended to be erased, erased, merged): its setup job stops.
fn set_aside(status: &str) -> bool {
    [TenantStatus::Suspended, TenantStatus::Deleted, TenantStatus::Merged, TenantStatus::Abandoned]
        .iter()
        .any(|aside| status == aside.as_str())
}
