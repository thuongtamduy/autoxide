//! Service của webhook: quản lý nơi nhận (endpoint) và xem các lần gửi. Handler REST
//! chỉ gọi vào đây.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Decision;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Executor, Queries as _, TenantKey, max};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::event::EventCatalog;
use serde_json::Value;
use uuid::Uuid;

use crate::delivery::{
    MAX_ATTEMPTS, STATUS_FAILED, STATUS_PENDING, STATUS_SANDBOXED, STATUS_SUCCEEDED, Send,
};
use crate::entity::{DeliveryRow, EndpointRow};
use crate::events::{self, DeliverySnapshot, EndpointChange, EndpointSnapshot, SecretReplaced};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::scope::{self, Owner};
use crate::signature;
use autoxide_kernel::job::{EnqueueOptions, JobQueue};

/// Tên event đặc biệt: nhận mọi event.
pub(crate) const ALL_EVENTS: &str = "*";

/// Số event tối đa một endpoint đăng ký (danh sách tên rõ ràng).
const MAX_EVENTS: usize = 100;

/// Độ dài tối đa của địa chỉ và mô tả, theo ký tự.
const URL_MAX_LENGTH: usize = 2048;
const DESCRIPTION_MAX_LENGTH: usize = 200;

/// Một nơi nhận, không kèm secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub id: Uuid,
    pub url: String,
    pub description: String,
    pub events: Vec<String>,
    pub disabled_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Nút của endpoint; `None`: cả khách (xem `scope`).
    pub org_id: Option<Uuid>,
    pub owner_id: Option<Uuid>,
    pub owner_credential: Option<Uuid>,
    pub owner_limit: Option<String>,
    pub paused_reason: Option<String>,
}

impl Endpoint {
    pub(crate) fn from_row(row: EndpointRow) -> Result<Self, Error> {
        Ok(Endpoint {
            events: parse_events(&row.events)?,
            id: row.id,
            url: row.url,
            description: row.description,
            disabled_at: row.disabled_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
            org_id: row.org_id,
            owner_id: row.owner_id,
            owner_credential: row.owner_credential,
            owner_limit: row.owner_limit,
            paused_reason: row.paused_reason,
        })
    }

    /// Endpoint có nhận event tên `name` không.
    pub(crate) fn wants(&self, name: &str) -> bool {
        self.disabled_at.is_none()
            && self.events.iter().any(|event| event == ALL_EVENTS || event == name)
    }
}

pub(crate) fn parse_events(raw: &str) -> Result<Vec<String>, Error> {
    serde_json::from_str(raw)
        .map_err(|error| Error::internal(format!("webhook events are not a JSON list: {error}")))
}

/// Endpoint mới, kèm secret chỉ trả MỘT lần.
pub(crate) struct CreatedEndpoint {
    pub endpoint: Endpoint,
    pub secret: String,
}

// Tự viết `Debug`: không in secret ra log.
impl std::fmt::Debug for CreatedEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedEndpoint").field("endpoint", &self.endpoint).finish_non_exhaustive()
    }
}

pub(crate) struct NewEndpoint {
    pub url: String,
    pub description: String,
    pub events: Vec<String>,
    /// Nút của endpoint; `None`: nút mặc định của người tạo ([`scope::default_org`]).
    pub org_id: Option<Uuid>,
}

/// Thay đổi cho một endpoint; trường `None` giữ nguyên.
#[derive(Default)]
pub(crate) struct EndpointChanges {
    pub url: Option<String>,
    pub description: Option<String>,
    pub events: Option<Vec<String>>,
    pub disabled: Option<bool>,
}

/// Một lần gửi một event tới một endpoint.
pub(crate) type Delivery = DeliveryRow;

/// Mục đích của secret ký khi mã hoá: giá trị chép sang dòng hay khách khác không mở được.
pub(crate) const SECRET_PURPOSE: &str = "webhooks.endpoint_secret";

// Service không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi.
pub(crate) struct WebhookService {
    secrets: autoxide_kernel::secret::SecretKey,
    outbox: Outbox,
    catalog: EventCatalog,
    allow_http: bool,
    allow_private_networks: bool,
    /// Bản dịch mô tả event; mặc định rỗng (tiếng Anh).
    translations: autoxide_kernel::i18n::Translations,
}

impl WebhookService {
    pub(crate) fn new(
        secrets: autoxide_kernel::secret::SecretKey,
        outbox: Outbox,
        catalog: EventCatalog,
        allow_http: bool,
        allow_private_networks: bool,
    ) -> Self {
        WebhookService {
            secrets,
            outbox,
            catalog,
            allow_http,
            allow_private_networks,
            translations: Default::default(),
        }
    }

    /// Dịch mô tả event bằng `translations`.
    pub(crate) fn with_translations(
        mut self,
        translations: autoxide_kernel::i18n::Translations,
    ) -> Self {
        self.translations = translations;
        self
    }

    /// Mô tả event `english` bằng `language`.
    pub(crate) fn describe(
        &self,
        english: &str,
        language: autoxide_kernel::i18n::Language,
    ) -> String {
        self.translations.describe(english, language)
    }

    /// Mọi loại event có thể đăng ký, theo tên.
    pub(crate) fn event_catalog(&self) -> &EventCatalog {
        &self.catalog
    }

    /// Tạo endpoint ở nút `input.org_id` (xem `scope`): người gọi cần `webhooks.manage` và `stream_permission` của
    /// từng event đăng ký, ở chính nút đó.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewEndpoint,
    ) -> Result<CreatedEndpoint, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let (url, events) =
            self.check(Some(&input.url), Some(&input.description), Some(input.events))?;
        let (url, events) = (url.unwrap_or_default(), events.unwrap_or_default());
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => scope::default_org(tenant, principal)?,
        };
        let org_id = (org != root_of(tenant.id())).then_some(org.as_uuid());
        let owner = Owner::of(tenant, org_id, principal)?;
        let secret = signature::new_secret()?;
        let now = now();
        let id = Uuid::now_v7();
        // Lưu secret đã mã hoá: bản sao database không đủ để giả chữ ký.
        let sealed = self.seal(tenant, id, &secret).await?;
        let transaction = tenant.db().begin_write().await?;
        scope::authorize(&transaction, tenant, principal, org_id, &events, &self.catalog).await?;
        let row = EndpointRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            url,
            description: input.description.trim().to_owned(),
            secret: sealed,
            events: Value::from(events).to_string(),
            disabled_at: None,
            created_at: now,
            updated_at: now,
            org_id,
            owner_id: owner.id,
            owner_credential: owner.credential,
            owner_limit: owner.limit,
            paused_reason: None,
        };
        transaction.insert(row.clone()).exec().await?;
        let endpoint = Endpoint::from_row(row)?;
        let event = events::EndpointCreated(Change::created(snapshot(&endpoint)));
        let actor = Actor::from(principal);
        self.outbox
            .record(&transaction, tenant, actor, events::endpoint_subject(endpoint.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(endpoint_id = %endpoint.id, "webhook endpoint created");
        Ok(CreatedEndpoint { endpoint, secret })
    }

    /// Lần gửi mới nhất của từng endpoint trong `ids` — hai câu truy vấn cho cả trang (đề bài
    /// giao diện B3): thời điểm tạo mới nhất theo endpoint, rồi các dòng đúng thời điểm đó.
    pub(crate) async fn last_deliveries(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, DeliveryRow>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let read = tenant.db().read();
        let latest: Vec<(Uuid, Option<Timestamp>)> = read
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.is_in(ids.iter().copied()))
            .select((DeliveryRow::ENDPOINT_ID, max(DeliveryRow::CREATED_AT)))
            .group_by(DeliveryRow::ENDPOINT_ID)
            .all()
            .await?;
        let wanted: HashMap<Uuid, Timestamp> =
            latest.into_iter().filter_map(|(id, at)| at.map(|at| (id, at))).collect();
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = read
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.is_in(wanted.keys().copied()))
            .filter(DeliveryRow::CREATED_AT.is_in(wanted.values().copied()))
            .all()
            .await?;
        let mut found = HashMap::new();
        for row in rows {
            if wanted.get(&row.endpoint_id) == Some(&row.created_at) {
                found.entry(row.endpoint_id).or_insert(row);
            }
        }
        Ok(found)
    }

    /// Một trang endpoint trong phạm vi `webhooks.manage` của người gọi, mới tạo trước (mặc định); `status`: chỉ
    /// endpoint đang nhận (`Some(true)`) hay đã tắt (`Some(false)`). Endpoint của cả khách chỉ người quản lý cả
    /// khách thấy.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        active: Option<bool>,
        page: &PageRequest,
    ) -> Result<Page<Endpoint>, Error> {
        let read = tenant.db().read();
        let select = read.find::<EndpointRow>().filter(in_scope(principal)?);
        let select = match active {
            Some(true) => select.filter(EndpointRow::DISABLED_AT.is_null()),
            Some(false) => select.filter(EndpointRow::DISABLED_AT.is_not_null()),
            None => select,
        };
        let rows = select.page(EndpointRow::ID, page).await?;
        let mut endpoints = Vec::with_capacity(rows.data.len());
        for row in rows.data {
            endpoints.push(Endpoint::from_row(row)?);
        }
        Ok(Page { data: endpoints, pagination: rows.pagination })
    }

    /// Endpoint `id`; ngoài phạm vi của người gọi thì 404 như không có.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Endpoint, Error> {
        let read = tenant.db().read();
        let row = read.find::<EndpointRow>().filter(EndpointRow::ID.eq(id)).one().await?;
        let row = row.ok_or_else(|| endpoint_not_found(id))?;
        visible(&read, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        Endpoint::from_row(row)
    }

    /// Đổi địa chỉ, mô tả, danh sách event hoặc bật / tắt endpoint `id`. Đổi địa chỉ, đổi event hay bật lại: người sửa
    /// nhận trách nhiệm (endpoint nhánh: thành chủ), kiểm lại cả danh sách event với quyền của họ ở nút của endpoint.
    /// Chỉ đổi mô tả hay tắt: chỉ cần `webhooks.manage` ở nút đó, chủ giữ nguyên.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: EndpointChanges,
        expected: Option<Timestamp>,
    ) -> Result<Endpoint, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let (url, events) =
            self.check(changes.url.as_deref(), changes.description.as_deref(), changes.events)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        let before = Endpoint::from_row(row)?;
        // Đổi nơi nhận, đổi event hay bật lại là trao lại luồng event cho địa chỉ đó: người làm phải tự xem được mọi
        // event endpoint nhận (như lúc tạo) và nhận trách nhiệm (endpoint nhánh: thành chủ; cả khách: credential của
        // họ). Chỉ đổi mô tả hay tắt thì không trao gì: chỉ cần quản lý được endpoint ở nút của nó, chủ giữ nguyên.
        // So với giá trị cũ: giao diện gửi lại đủ trường khi chỉ đổi mô tả thì không phải trao lại.
        let takes_over = url.as_ref().is_some_and(|url| *url != before.url)
            || events.as_ref().is_some_and(|events| *events != before.events)
            || (changes.disabled == Some(false) && before.disabled_at.is_some());
        if takes_over {
            let wanted = events.as_deref().unwrap_or(&before.events);
            scope::authorize(&transaction, tenant, principal, before.org_id, wanted, &self.catalog)
                .await?;
        } else {
            principal
                .require_write_at(
                    &transaction,
                    &WEBHOOKS_MANAGE,
                    scope::target(tenant, before.org_id),
                )
                .await?;
        }
        let now = now();
        let mut update = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::UPDATED_AT, now)
            .filter(EndpointRow::ID.eq(id));
        if takes_over {
            let owner = Owner::of(tenant, before.org_id, principal)?;
            update = update
                .set(EndpointRow::OWNER_ID, owner.id)
                .set(EndpointRow::OWNER_CREDENTIAL, owner.credential)
                .set(EndpointRow::OWNER_LIMIT, owner.limit);
        }
        if let Some(url) = url {
            update = update.set(EndpointRow::URL, url);
        }
        if let Some(description) = changes.description {
            update = update.set(EndpointRow::DESCRIPTION, description.trim().to_owned());
        }
        if let Some(events) = events {
            update = update.set(EndpointRow::EVENTS, Value::from(events).to_string());
        }
        // Người bật / tắt: không còn là lần máy chủ tự tạm dừng.
        match changes.disabled {
            Some(true) if before.disabled_at.is_none() => {
                update = update
                    .set(EndpointRow::DISABLED_AT, Some(now))
                    .set(EndpointRow::PAUSED_REASON, None);
            }
            // Bật chỉ khi trao lại (endpoint đang tắt lúc đọc): không xoá một lần tạm dừng của máy chủ chen vào giữa.
            Some(false) if takes_over => {
                update = update
                    .set(EndpointRow::DISABLED_AT, None)
                    .set(EndpointRow::PAUSED_REASON, None);
            }
            _ => {}
        }
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
            update = update.filter(EndpointRow::UPDATED_AT.eq(expected));
        }
        let Some(updated) = update.returning().await?.into_iter().next() else {
            return Err(autoxide_kernel::version::changed());
        };
        let after = Endpoint::from_row(updated)?;
        let change = Change::updated(
            EndpointChange::Endpoint(snapshot(&before)),
            EndpointChange::Endpoint(snapshot(&after)),
        );
        let event = events::EndpointUpdated(change);
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::endpoint_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Thay secret của endpoint `id`; secret cũ hết hiệu lực ngay. Trả secret mới (chỉ
    /// lần này).
    pub(crate) async fn rotate_secret(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<String, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let secret = signature::new_secret()?;
        let sealed = self.seal(tenant, id, &secret).await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        let updated = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::SECRET, sealed)
            .set(EndpointRow::UPDATED_AT, now())
            .filter(EndpointRow::ID.eq(id))
            .exec()
            .await?;
        if updated == 0 {
            transaction.rollback().await?;
            return Err(endpoint_not_found(id));
        }
        let event = events::EndpointUpdated(Change::new(
            None,
            Some(EndpointChange::Secret(SecretReplaced {
                secret_replaced: true,
                org_id: row.org_id,
            })),
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::endpoint_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(endpoint_id = %id, "webhook secret replaced");
        Ok(secret)
    }

    /// Xoá endpoint `id` cùng lịch sử gửi của nó; lần gửi còn chờ bị bỏ.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        let deleted =
            transaction.delete::<EndpointRow>().filter(EndpointRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(endpoint_not_found(id));
        }
        let before = Endpoint::from_row(row)?;
        let event = events::EndpointDeleted(Change::deleted(snapshot(&before)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::endpoint_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(endpoint_id = %id, "webhook endpoint deleted");
        Ok(())
    }

    /// Một trang lần gửi của endpoint `id`, mới trước (mặc định).
    pub(crate) async fn deliveries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Delivery>, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        self.get(tenant, principal, id).await?;
        tenant
            .db()
            .read()
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.eq(id))
            .page(DeliveryRow::ID, page)
            .await
    }

    /// Một trang lần gửi của mọi endpoint trong phạm vi người gọi (bàn kỹ thuật, bước 52), lọc theo trạng thái và
    /// endpoint. Thân lần gửi là event của nhánh: chỉ lần gửi tới endpoint người gọi thấy.
    pub(crate) async fn all_deliveries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<&str>,
        endpoint_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Delivery>, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let read = tenant.db().read();
        // Bảng endpoint nhỏ: lấy ID trong phạm vi rồi lọc lần gửi theo đó (lần gửi không mang nút).
        let endpoints: Vec<(Uuid,)> = read
            .find::<EndpointRow>()
            .filter(in_scope(principal)?)
            .select((EndpointRow::ID,))
            .all()
            .await?;
        let endpoints = endpoints.into_iter().map(|(id,)| id);
        let mut select =
            read.find::<DeliveryRow>().filter(DeliveryRow::ENDPOINT_ID.is_in(endpoints));
        if let Some(status) = status {
            if ![STATUS_PENDING, STATUS_SUCCEEDED, STATUS_FAILED, STATUS_SANDBOXED]
                .contains(&status)
            {
                return Err(Error::validation(vec![FieldError::new(
                    "status",
                    "invalid",
                    "must be `pending`, `succeeded`, `failed` or `sandboxed`",
                )]));
            }
            select = select.filter(DeliveryRow::STATUS.eq(status.to_owned()));
        }
        if let Some(endpoint_id) = endpoint_id {
            select = select.filter(DeliveryRow::ENDPOINT_ID.eq(endpoint_id));
        }
        select.page(DeliveryRow::ID, page).await
    }

    /// Gửi lại lần gửi `id` (đã xong hay đã hỏng hẳn): mở lại thành `pending` và xếp job gửi,
    /// cùng transaction với event. Thân và `webhook-id` giữ nguyên, nên bên nhận lọc trùng được.
    /// Lần gửi đang chờ thì từ chối: job của nó vẫn đang thử.
    pub(crate) async fn redeliver(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Delivery, Error> {
        principal.require(&WEBHOOKS_MANAGE)?;
        let read = tenant.db().read();
        let row = read
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| delivery_not_found(id))?;
        let endpoint = read
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(row.endpoint_id))
            .one()
            .await?
            .ok_or_else(|| delivery_not_found(id))?;
        visible(&read, tenant, principal, endpoint.org_id, || delivery_not_found(id)).await?;
        let transaction = tenant.db().begin_write().await?;
        // Cập nhật có điều kiện: hai lần bấm cùng lúc chỉ một lần mở lại được.
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            .filter(DeliveryRow::ID.eq(id))
            .filter(DeliveryRow::STATUS.ne(STATUS_PENDING.to_owned()))
            .exec()
            .await?;
        if reopened == 0 {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "webhooks.delivery_in_progress",
                "Delivery `{id}` is still being sent or retried; wait until it succeeds or fails.",
            )
            .with_param("id", id));
        }
        let options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
        JobQueue::new("webhooks")
            .enqueue(&transaction, tenant, &Send { delivery_id: id }, options)
            .await?;
        let event = events::DeliveryRedelivered(Change::updated(
            DeliverySnapshot {
                delivery_id: id,
                status: row.status.clone(),
                event_name: None,
                org_id: endpoint.org_id,
            },
            DeliverySnapshot {
                delivery_id: id,
                status: STATUS_PENDING.to_owned(),
                event_name: Some(row.event_name.clone()),
                org_id: endpoint.org_id,
            },
        ));
        let actor = Actor::from(principal);
        self.outbox
            .record(&transaction, tenant, actor, events::endpoint_subject(row.endpoint_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(delivery_id = %id, "webhook delivery sent again by hand");
        Ok(Delivery { status: STATUS_PENDING.to_owned(), ..row })
    }

    /// Mã hoá secret ký của endpoint `id` thuộc khách `tenant`.
    async fn seal(&self, tenant: &TenantContext, id: Uuid, secret: &str) -> Result<String, Error> {
        let sealer = self.secrets.sealer().await?;
        sealer.seal(tenant.id(), SECRET_PURPOSE, &id.to_string(), secret.as_bytes())
    }

    /// Kiểm đầu vào của một endpoint (trường `None` bỏ qua) và báo mọi lỗi một lần. Trả
    /// địa chỉ đã chuẩn hoá và danh sách event đã sắp, bỏ trùng.
    fn check(
        &self,
        url: Option<&str>,
        description: Option<&str>,
        events: Option<Vec<String>>,
    ) -> Result<(Option<String>, Option<Vec<String>>), Error> {
        let mut problems = Vec::new();
        let url = url.and_then(|url| match self.check_url(url) {
            Ok(url) => Some(url),
            Err(problem) => {
                problems.push(problem);
                None
            }
        });
        if description.is_some_and(|text| text.trim().chars().count() > DESCRIPTION_MAX_LENGTH) {
            problems.push(
                FieldError::new(
                    "description",
                    "length",
                    "must be at most {description_max_length} characters long",
                )
                .with_param("description_max_length", DESCRIPTION_MAX_LENGTH),
            );
        }
        let events = events.map(|events| self.check_events(events, &mut problems));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok((url, events))
    }

    /// Địa chỉ đã kiểm: URL tuyệt đối tới 2048 ký tự, `https` (hoặc `http` khi cấu hình
    /// cho phép), không chứa tên đăng nhập / mật khẩu. Sai thì câu nói rõ phải sửa gì.
    fn check_url(&self, raw: &str) -> Result<String, FieldError> {
        let raw = raw.trim();
        if raw.chars().count() > URL_MAX_LENGTH {
            return Err(FieldError::new("url", "invalid", "must be at most {max} characters long")
                .with_param("max", URL_MAX_LENGTH));
        }
        let Ok(url) = reqwest::Url::parse(raw) else {
            return Err(FieldError::new("url", "invalid", "must be an absolute URL"));
        };
        // Đo lại trên địa chỉ đã chuẩn hoá — dạng được lưu: ký tự ngoài ASCII thành `%XX`, tên miền thành punycode,
        // nên có thể dài gấp mấy lần chuỗi gõ vào (Postgres từ chối giá trị dài hơn cột, SQLite thì lưu).
        if url.as_str().len() > URL_MAX_LENGTH {
            return Err(FieldError::new(
                "url",
                "invalid",
                "must be at most {max} characters long once encoded (each non-ASCII character takes \
                 several)",
            )
            .with_param("max", URL_MAX_LENGTH));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(FieldError::new("url", "invalid", "must name a host"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(FieldError::new(
                "url",
                "invalid",
                "must not contain a user name or password",
            ));
        }
        if !self.allow_private_networks && !crate::network::is_public_host(&url) {
            return Err(FieldError::new(
                "url",
                "invalid",
                // Cùng câu với `network::PRIVATE_ADDRESS` (lỗi lúc gửi).
                "points to a private or local network address; webhooks are sent only to public \
                 addresses unless the server sets `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`",
            ));
        }
        match url.scheme() {
            "https" => Ok(url.to_string()),
            "http" if self.allow_http => Ok(url.to_string()),
            _ => Err(FieldError::new(
                "url",
                "invalid",
                "must start with `https://` (`http://` only when the server sets \
                 `AUTOXIDE_WEBHOOKS_ALLOW_HTTP=true`, for development)",
            )),
        }
    }

    /// Danh sách event đã sắp, bỏ trùng; lỗi (rỗng, quá dài, tên không có) ghi vào
    /// `problems`.
    fn check_events(&self, events: Vec<String>, problems: &mut Vec<FieldError>) -> Vec<String> {
        if events.is_empty() || events.len() > MAX_EVENTS {
            problems.push(
                FieldError::new(
                    "events",
                    "length",
                    "must list 1 to {max_events} event names, or `*` for every event",
                )
                .with_param("max_events", MAX_EVENTS),
            );
        }
        for (index, event) in events.iter().enumerate() {
            let event = event.trim();
            if event != ALL_EVENTS && !self.catalog.contains(event) {
                problems.push(FieldError::new(
                    format!("events[{index}]"),
                    "unknown",
                    "is not an event of this system; see `GET /api/v1/webhooks/events`",
                ));
            }
        }
        let mut events: Vec<String> =
            events.into_iter().map(|event| event.trim().to_owned()).collect();
        events.sort();
        events.dedup();
        events
    }
}

/// Những gì audit cần biết về một endpoint (không có secret). URL chỉ giữ scheme, host,
/// port: đường dẫn và query của URL webhook thường chính là secret (Slack, Discord…), mà event
/// đi tới audit log (người có `audit.read`) và tới webhook khác nhận `*`.
pub(crate) fn snapshot(endpoint: &Endpoint) -> EndpointSnapshot {
    EndpointSnapshot {
        url: origin(&endpoint.url),
        description: endpoint.description.clone(),
        events: endpoint.events.clone(),
        disabled: endpoint.disabled_at.is_some(),
        org_id: endpoint.org_id,
        paused_reason: endpoint.paused_reason.clone(),
    }
}

/// Endpoint trong phạm vi `webhooks.manage` của người gọi (endpoint của cả khách: cột `org_id` NULL, chỉ người có
/// quyền cả khách thấy).
fn in_scope(principal: &Principal) -> Result<autoxide_kernel::db::Cond<EndpointRow>, Error> {
    principal.scope(&WEBHOOKS_MANAGE, EndpointRow::ORG_ID, None::<Col<EndpointRow, Uuid>>)
}

/// Người gọi quản lý được endpoint ở nút `org`; ngoài phạm vi thì `hidden()` (404: không lộ là có endpoint), không có
/// permission thì 403.
async fn visible<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    principal: &Principal,
    org: Option<Uuid>,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    match principal.check(db, &WEBHOOKS_MANAGE, scope::target(tenant, org)).await? {
        Decision::Allow => Ok(()),
        Decision::Missing => Err(principal.require(&WEBHOOKS_MANAGE).err().unwrap_or_else(hidden)),
        _ => Err(hidden()),
    }
}

/// `scheme://host[:port]` của `url`, bỏ đường dẫn, query, thông tin đăng nhập.
fn origin(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|_| "invalid".to_owned())
}

fn delivery_not_found(id: Uuid) -> Error {
    Error::not_found("webhooks.delivery_not_found", "No webhook delivery `{id}`.")
        .with_param("id", id)
}

fn endpoint_not_found(id: Uuid) -> Error {
    Error::not_found("webhooks.endpoint_not_found", "There is no webhook `{id}`.")
        .with_param("id", id)
}

/// Bây giờ, cắt tới micro giây để hai database lưu cùng một giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

#[cfg(test)]
mod tests {
    use super::origin;

    /// Event về endpoint chỉ mang scheme, host, port của URL.
    #[test]
    fn url_trong_event_bo_duong_dan_va_query() {
        assert_eq!(
            origin("https://hooks.example.com/services/T0/B0/secret?token=abc"),
            "https://hooks.example.com"
        );
        assert_eq!(origin("https://user:pw@example.com:8443/h"), "https://example.com:8443");
        assert_eq!(origin("not a url"), "invalid");
    }
}
