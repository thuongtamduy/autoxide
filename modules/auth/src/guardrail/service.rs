//! Đặt, gỡ, đọc rào quyền; áp rào lúc dựng `Principal`.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenantsTx, Cond, ControlPlane, Handle, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox, Subscription};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::tenancy::TenancyMode;
use autoxide_kernel::unstable::version::Precondition;
use uuid::Uuid;

use super::entity::GuardrailRow;
use crate::events;
use crate::permissions::{GUARDRAILS_MANAGE, GUARDRAILS_READ, ROLES_READ};

/// Giữ rào đã tính của một khách bao lâu (máy chủ khác thấy rào mới trong khoảng này).
pub(crate) const CACHE_SECONDS: u64 = 30;

/// Một rào: khách bị rào, khách đặt, permission tối đa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuardrailView {
    pub tenant_id: Uuid,
    pub set_by_tenant_id: Uuid,
    pub max_permissions: Vec<String>,
    pub updated_by: Uuid,
    pub updated_at: Timestamp,
}

impl From<GuardrailRow> for GuardrailView {
    fn from(row: GuardrailRow) -> Self {
        GuardrailView {
            tenant_id: row.tenant_id.as_uuid(),
            set_by_tenant_id: row.set_by_tenant_id,
            max_permissions: names(&row.max_permissions),
            updated_by: row.updated_by,
            updated_at: row.updated_at,
        }
    }
}

fn names(stored: &str) -> Vec<String> {
    stored.split_whitespace().map(str::to_owned).collect()
}

/// Permission tối đa của một khách (giao mọi rào trên đường từ gốc); `None`: không rào.
pub(crate) type Allowed = Option<Arc<BTreeSet<String>>>;

pub(crate) struct GuardrailService {
    tenants: TenantDirectory,
    // Rào nằm ở database nền tảng, mỗi dòng mang khách BỊ rào (`tenant_id`), không phải khách đọc: đọc chuỗi tổ
    // tiên, rào bên gọi đã đặt cho khách con, xoá rào của khách đã xoá đều quét nhiều khách — handle "mọi khách".
    control: ControlPlane,
    catalog: PermissionCatalog,
    outbox: Outbox,
    // `Mutex` của std: giữ rất ngắn, không qua `.await`.
    cache: Mutex<Cache>,
}

/// Rào đã tính của từng khách, và số lần rào đổi ở tiến trình này: kết quả đọc xong sau một lần đổi có thể dựng từ bản trước
/// lần đổi đó, nên không được giữ lại.
#[derive(Default)]
struct Cache {
    changes: u64,
    entries: HashMap<TenantId, (Instant, Allowed)>,
}

impl GuardrailService {
    pub(crate) fn new(
        tenants: TenantDirectory,
        control: ControlPlane,
        catalog: PermissionCatalog,
        outbox: Outbox,
    ) -> Self {
        GuardrailService { tenants, control, catalog, outbox, cache: Mutex::default() }
    }

    /// Handle quét rào của mọi khách (database nền tảng, nơi lưu rào).
    fn rails(&self) -> Result<autoxide_kernel::db::AllTenants<'_>, Error> {
        self.control.sweep_all_tenants(&crate::cross_tenant::GUARDRAILS)
    }

    /// Thu `principal` về trong rào của khách nó đang làm việc.
    pub(crate) async fn apply(&self, principal: Principal) -> Result<Principal, Error> {
        let allowed = self.allowed(principal.tenant_id()).await?;
        Ok(principal.within(allowed.as_deref(), &self.catalog))
    }

    /// Permission tối đa của khách `tenant` (giao mọi rào trên đường từ gốc); `None`: không rào.
    pub(crate) async fn allowed(&self, tenant: TenantId) -> Result<Allowed, Error> {
        // Một khách thì không có khách con: không truy vấn gì.
        if self.tenants.tenancy_mode() == TenancyMode::Single {
            return Ok(None);
        }
        let changes = {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((at, allowed)) = cache.entries.get(&tenant)
                && at.elapsed() < Duration::from_secs(CACHE_SECONDS)
            {
                return Ok(allowed.clone());
            }
            cache.changes
        };
        // Bản vừa commit: bản sao trễ mà giữ lại thì rào cũ còn dùng tới hết hạn cache, cả ở tiến trình vừa đổi rào.
        let allowed = self.latest(tenant).await?;
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.changes == changes {
            cache.entries.insert(tenant, (Instant::now(), allowed.clone()));
        }
        Ok(allowed)
    }

    /// Như [`allowed`](Self::allowed), đọc bản vừa commit, không qua cache: cho quyết định dẫn tới một lần ghi (gộp khách).
    pub(crate) async fn latest(&self, tenant: TenantId) -> Result<Allowed, Error> {
        if self.tenants.tenancy_mode() == TenancyMode::Single {
            return Ok(None);
        }
        let read = self.rails()?.read_latest();
        Ok(intersect(&self.rails_over_in(&read, tenant).await?))
    }

    /// Mọi rào áp cho khách `tenant`: đặt cho chính nó hay cho một khách cấp trên của nó.
    async fn rails_over(&self, tenant: TenantId) -> Result<Vec<GuardrailRow>, Error> {
        let read = self.rails()?.read();
        self.rails_over_in(&read, tenant).await
    }

    /// Như [`rails_over`](Self::rails_over), đọc qua `handle` (vd transaction đang mở).
    async fn rails_over_in<H: Handle>(
        &self,
        handle: &H,
        tenant: TenantId,
    ) -> Result<Vec<GuardrailRow>, Error>
    where
        <GuardrailRow as autoxide_kernel::db::Record>::Scope:
            autoxide_kernel::db::AcceptedBy<H::Access>,
    {
        let mut chain = vec![TenantKey::new(tenant)];
        chain.extend(
            self.tenants.tenant_ancestors(tenant).await?.iter().map(|t| TenantKey::new(*t)),
        );
        handle
            .find::<GuardrailRow>()
            .filter(GuardrailRow::TENANT_ID.is_in(chain))
            .order_asc(GuardrailRow::ID)
            .all()
            .await
    }

    /// Tách khách: khách mới nhận bản sao mọi rào đang áp cho khách nguồn (rào đặt cho chính nó và
    /// cho tổ tiên của nó), giữ nguyên khách đặt rào. Không có bước này, khách mới tách ra làm
    /// khách gốc sẽ thoát mọi rào. Chạy lại được: cặp đã có thì giữ nguyên.
    pub(crate) async fn carry_on_split(&self, source: Uuid, target: Uuid) -> Result<(), Error> {
        let transaction = self.rails()?.begin_write().await?;
        self.carry_on_split_in(&transaction, source, target).await?;
        transaction.commit().await?;
        self.forget();
        Ok(())
    }

    /// Như [`carry_on_split`](Self::carry_on_split), ghi qua `control` — chính transaction của bước chuyển khi
    /// tách (`SwitchHook`), để rào có hiệu lực cùng lúc khách mới hoạt động.
    pub(crate) async fn carry_on_split_in(
        &self,
        control: &AllTenantsTx,
        source: Uuid,
        target: Uuid,
    ) -> Result<(), Error> {
        let rails = self.rails_over_in(control, TenantId::from_uuid(source)).await?;
        for rail in rails {
            control
                .insert(copy_for(&rail, target))
                .on_conflict_do_nothing([
                    GuardrailRow::TENANT_ID.key(),
                    GuardrailRow::SET_BY_TENANT_ID.key(),
                ])
                .exec()
                .await?;
        }
        self.forget();
        tracing::info!(source = %source, target = %target, "tenant guardrails carried to a split tenant");
        Ok(())
    }

    /// Rào vừa đổi (gọi SAU commit; bước chuyển khi tách gọi trước commit của kernel, rồi [`ForgetAfterRelocation`] gọi lại): bỏ mọi kết quả đang giữ và không giữ kết quả của lần đọc đang chạy dở.
    fn forget(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.changes = cache.changes.wrapping_add(1);
        cache.entries.clear();
    }

    /// Bên gọi làm việc ở chính khách của mình (không qua uỷ quyền / hỗ trợ) và có
    /// `auth.guardrails.manage`; `child` phải là khách cấp dưới của khách đó.
    async fn require_parent_of(&self, caller: &Principal, child: Uuid) -> Result<(), Error> {
        caller.require(&GUARDRAILS_MANAGE)?;
        if caller.operator_from().is_some()
            || !matches!(caller.access(), autoxide_kernel::access::AccessPath::Direct)
            // Lệnh của agent: người duyệt cũng phải là người của khách này.
            || caller.approval().is_some_and(|approval| approval.from_outside)
        {
            return Err(not_a_child(child));
        }
        let ancestors = self.tenants.tenant_ancestors(TenantId::from_uuid(child)).await?;
        if ancestors.contains(&caller.tenant_id()) {
            return Ok(());
        }
        // Khách đã đặt rào luôn sửa / gỡ được rào của mình, kể cả khi khách bị rào đã tách ra khỏi
        // nhánh của nó (rào được chép theo khi tách, xem `carry_on_split`).
        let own = self
            .rails()?
            .read_latest()
            .find::<GuardrailRow>()
            .filter(GuardrailRow::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(child))))
            .filter(GuardrailRow::SET_BY_TENANT_ID.eq(caller.tenant_id().as_uuid()))
            .exists()
            .await?;
        if own { Ok(()) } else { Err(not_a_child(child)) }
    }

    /// Đặt (hay thay) rào của khách bên gọi cho khách `child`. `seen`: điều người gọi đã thấy; không còn đúng thì 412.
    pub(crate) async fn set(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        child: Uuid,
        permissions: Vec<String>,
        seen: Precondition,
    ) -> Result<GuardrailView, Error> {
        self.require_parent_of(caller, child).await?;
        let mut problems = Vec::new();
        for (index, name) in permissions.iter().enumerate() {
            if !self.catalog.contains(name) {
                problems.push(FieldError::new(
                    format!("max_permissions[{index}]"),
                    "unknown",
                    "is not a permission of this system (list the valid ones with GET /api/v1/auth/permissions)",
                ));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let permissions: BTreeSet<String> = permissions.into_iter().collect();
        let stored = permissions.iter().cloned().collect::<Vec<_>>().join(" ");
        let now = Timestamp::now();
        let set_by = caller.tenant_id().as_uuid();
        let row = GuardrailRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(TenantId::from_uuid(child)),
            set_by_tenant_id: set_by,
            max_permissions: stored.clone(),
            updated_by: caller.user_id(),
            updated_at: now,
        };
        // Đặt lại cùng cặp (khách con, khách đặt) thì thay, không thêm dòng.
        let transaction = self.rails()?.begin_write().await?;
        if let Err(error) = check_seen(&transaction, set_by, child, seen).await {
            transaction.rollback().await?;
            return Err(error);
        }
        transaction
            .insert(row)
            .on_conflict_update(
                [GuardrailRow::TENANT_ID.key(), GuardrailRow::SET_BY_TENANT_ID.key()],
                [
                    GuardrailRow::MAX_PERMISSIONS.updated(),
                    GuardrailRow::UPDATED_BY.updated(),
                    GuardrailRow::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        transaction.commit().await?;
        self.forget();
        let after = events::Guardrail {
            tenant_id: child,
            max_permissions: permissions.iter().cloned().collect(),
        };
        let event = events::GuardrailSet { after };
        self.record(tenant, caller, child, &event).await?;
        tracing::info!(tenant_id = %child, set_by = %set_by, "tenant guardrail set");
        Ok(GuardrailView {
            tenant_id: child,
            set_by_tenant_id: set_by,
            max_permissions: permissions.into_iter().collect(),
            updated_by: caller.user_id(),
            updated_at: now,
        })
    }

    /// Gỡ rào khách bên gọi đã đặt cho `child`. Không có thì `auth.guardrail_not_found`.
    pub(crate) async fn remove(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        child: Uuid,
        seen: Precondition,
    ) -> Result<(), Error> {
        self.require_parent_of(caller, child).await?;
        let transaction = self.rails()?.begin_write().await?;
        let set_by = caller.tenant_id().as_uuid();
        if let Err(error) = check_seen(&transaction, set_by, child, seen).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let deleted = transaction
            .delete::<GuardrailRow>()
            .filter(GuardrailRow::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(child))))
            .filter(GuardrailRow::SET_BY_TENANT_ID.eq(caller.tenant_id().as_uuid()))
            .exec()
            .await?;
        transaction.commit().await?;
        if deleted == 0 {
            return Err(Error::not_found(
                "auth.guardrail_not_found",
                "This tenant has set no guardrail for the tenant `{tenant}`.",
            )
            .with_param("tenant", child));
        }
        self.forget();
        let event =
            events::GuardrailRemoved { before: events::GuardrailTenant { tenant_id: child } };
        self.record(tenant, caller, child, &event).await
    }

    /// Một trang rào khách bên gọi đã đặt cho khách cấp dưới.
    pub(crate) async fn list_set(
        &self,
        caller: &Principal,
        page: &PageRequest,
    ) -> Result<Page<GuardrailView>, Error> {
        caller.require_any(&[&GUARDRAILS_READ, &GUARDRAILS_MANAGE])?;
        let page = self
            .rails()?
            .read()
            .find::<GuardrailRow>()
            .filter(GuardrailRow::SET_BY_TENANT_ID.eq(caller.tenant_id().as_uuid()))
            .page(GuardrailRow::ID, page)
            .await?;
        Ok(page.map(GuardrailView::from))
    }

    /// Rào đang áp cho khách của bên gọi (của chính nó và của khách cấp trên) và permission tối đa
    /// sau khi giao; `None` khi không bị rào.
    pub(crate) async fn applied(
        &self,
        caller: &Principal,
    ) -> Result<(Vec<GuardrailView>, Option<Vec<String>>), Error> {
        caller.require(&ROLES_READ)?;
        let rails = self.rails_over(caller.tenant_id()).await?;
        let allowed = intersect(&rails).map(|set| set.iter().cloned().collect());
        Ok((rails.into_iter().map(GuardrailView::from).collect(), allowed))
    }

    /// Event ghi ở khách đặt rào (audit của khách đó thấy).
    async fn record<E: autoxide_kernel::event::Event + Sync>(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        child: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let subject = Some(format!("auth.guardrail:{child}"));
        self.outbox.record(&transaction, tenant, Actor::from(caller), subject, event).await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Kiểm rào `set_by` đã đặt cho `child` còn đúng như người gọi đã thấy, trong transaction ghi; hai lần đặt đầu tiên của cùng
/// cặp nối đuôi nhau (chưa có dòng nào để khoá).
async fn check_seen(
    transaction: &AllTenantsTx,
    set_by: Uuid,
    child: Uuid,
    seen: Precondition,
) -> Result<(), Error> {
    transaction.lock_key(&format!("auth.guardrail:{set_by}:{child}")).await?;
    let current = transaction
        .find::<GuardrailRow>()
        .filter(GuardrailRow::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(child))))
        .filter(GuardrailRow::SET_BY_TENANT_ID.eq(set_by))
        .one()
        .await?;
    seen.check(current.map(|row| row.updated_at))
}

/// Giao các rào; `None` khi không có rào nào.
fn intersect(rails: &[GuardrailRow]) -> Allowed {
    let mut allowed: Option<BTreeSet<String>> = None;
    for rail in rails {
        let set: BTreeSet<String> = names(&rail.max_permissions).into_iter().collect();
        allowed = Some(match allowed {
            None => set,
            Some(current) => current.intersection(&set).cloned().collect(),
        });
    }
    allowed.map(Arc::new)
}

/// Bản sao của rào `rail` cho khách `target`.
fn copy_for(rail: &GuardrailRow, target: Uuid) -> GuardrailRow {
    GuardrailRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(TenantId::from_uuid(target)),
        set_by_tenant_id: rail.set_by_tenant_id,
        max_permissions: rail.max_permissions.clone(),
        updated_by: rail.updated_by,
        updated_at: Timestamp::now(),
    }
}

fn not_a_child(child: Uuid) -> Error {
    Error::forbidden(
        "auth.guardrail_not_a_child",
        "Only a tenant above `{tenant}` in the tenant tree can set its guardrail, from its own \
         account (not while working in another tenant).",
    )
    .with_param("tenant", child)
}

/// Khách bị xoá hẳn: bỏ rào đặt cho nó và rào nó đặt.
const TENANT_DELETED: &str = "kernel.tenant_deleted";

/// Bắt đầu tách / gộp khách (kernel ghi trước khi chép dữ liệu).
const RELOCATION_STARTED: &str = "kernel.relocation_started";

/// Tách / gộp xong: cây khách đã đổi, mọi rào đã tính bỏ đi.
const RELOCATION_FINISHED: &str = "kernel.relocation_finished";

/// `service`: có sau `Module::start` (bộ phát event dựng sau đó).
pub(crate) fn subscriptions(service: Option<Arc<GuardrailService>>) -> Vec<Subscription> {
    let forget = Arc::new(ForgetDeletedTenant(service.clone()));
    let mut subscriptions = vec![Subscription::new(TENANT_DELETED, forget)];
    if let Some(service) = service {
        let recount = Arc::new(ForgetAfterRelocation(service.clone()));
        subscriptions.push(Subscription::new(RELOCATION_FINISHED, recount));
        subscriptions.push(Subscription::new(RELOCATION_STARTED, Arc::new(CarryOnSplit(service))));
    }
    subscriptions
}

/// Hook đồng bộ của bước chuyển khi tách: chép rào sang khách
/// mới trong transaction mở khách mới — không có lúc nào khách mới chạy mà chưa có rào.
pub(crate) struct GuardrailSwitch(pub(crate) Arc<GuardrailService>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::tenancy::SwitchHook for GuardrailSwitch {
    async fn switch(
        &self,
        control: &AllTenantsTx,
        relocation: &autoxide_kernel::unstable::tenancy::RelocationSwitch,
    ) -> Result<(), Error> {
        if relocation.kind != autoxide_kernel::unstable::tenancy::RelocationKind::Split {
            return Ok(());
        }
        let (source, target) = (relocation.source.as_uuid(), relocation.target.as_uuid());
        self.0.carry_on_split_in(control, source, target).await
    }
}

/// Lưới an toàn sau hook trên (chạy lại được, cặp đã có thì giữ): tách khách thì chép rào sang
/// khách mới. Gộp: khách bị gộp mất cùng rào của nó; dữ liệu của nó theo rào của khách nhận.
struct CarryOnSplit(Arc<GuardrailService>);

#[autoxide_kernel::async_trait]
impl EventHandler for CarryOnSplit {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.payload["kind"].as_str() != Some("split") {
            return Ok(());
        }
        let id =
            |field: &str| event.payload[field].as_str().and_then(|raw| raw.parse::<Uuid>().ok());
        let (Some(source), Some(target)) = (id("source_tenant_id"), id("target_tenant_id")) else {
            return Err(Error::internal("a split event without source or target tenant"));
        };
        self.0.carry_on_split(source, target).await
    }
}

struct ForgetAfterRelocation(Arc<GuardrailService>);

#[autoxide_kernel::async_trait]
impl EventHandler for ForgetAfterRelocation {
    async fn handle(&self, _: &Delivered) -> Result<(), Error> {
        self.0.forget();
        Ok(())
    }
}

// `None` trước `Module::start`: event chỉ được giao sau khi module đã chạy.
struct ForgetDeletedTenant(Option<Arc<GuardrailService>>);

#[autoxide_kernel::async_trait]
impl EventHandler for ForgetDeletedTenant {
    // Event ghi ở khách nền tảng, nơi lưu rào. Chạy lại được: xoá thêm lần nữa không đổi gì.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(gone) =
            event.payload["tenant_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return Err(Error::internal("a `kernel.tenant_deleted` event without `tenant_id`"));
        };
        let Some(service) = &self.0 else {
            return Err(Error::internal("guardrails are not started yet"));
        };
        let transaction = service.rails()?.begin_write().await?;
        transaction
            .delete::<GuardrailRow>()
            .filter(
                Cond::any()
                    .with(GuardrailRow::TENANT_ID.eq(TenantKey::new(TenantId::from_uuid(gone))))
                    .with(GuardrailRow::SET_BY_TENANT_ID.eq(gone)),
            )
            .exec()
            .await?;
        transaction.commit().await?;
        service.forget();
        Ok(())
    }
}
