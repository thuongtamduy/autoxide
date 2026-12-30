//! Service của webhook: quản lý nơi nhận (endpoint) và xem các lần gửi. Handler REST
//! chỉ gọi vào đây.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Executor, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::event::EventCatalog;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{DeliveryRow, EndpointRow, LatestDeliveryRow};
use crate::events::{self, EndpointChange, EndpointSnapshot, SecretReplaced};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::scope::{self, Owner};
use crate::signature;

mod attempts;
mod deliveries;
mod examples;
mod replay;
mod validate;

pub(crate) use attempts::Attempt;
#[cfg(test)]
pub(crate) use deliveries::REDELIVERS_PER_MINUTE;
pub(crate) use deliveries::TEST_EVENT;
pub(crate) use deliveries::first_id_at;
pub(crate) use deliveries::{DeliveryFilter, Recovered, ShownDelivery, Withheld};
#[cfg(test)]
pub(crate) use deliveries::{RECOVER_BATCH, TESTS_PER_MINUTE};

/// Tên event đặc biệt: nhận mọi event.
pub(crate) const ALL_EVENTS: &str = "*";

/// Mục `pattern` trong danh sách event của endpoint có gồm event `name` không: `*` (mọi event), `<module>.*` (mọi event
/// của module, tên bắt đầu bằng `<module>.`) hay đúng tên. Một chỗ cho cả bộ giao, kiểm quyền lúc lưu và kiểm tên.
pub(crate) fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some("") => true,
        Some(prefix) if prefix.ends_with('.') => name.starts_with(prefix),
        _ => pattern == name,
    }
}

/// Số event tối đa một endpoint đăng ký (danh sách tên rõ ràng).
const MAX_EVENTS: usize = 100;

/// Độ dài tối đa của địa chỉ và mô tả, theo ký tự.
const URL_MAX_LENGTH: usize = 2048;
const DESCRIPTION_MAX_LENGTH: usize = 200;

/// Secret cũ được ký kèm tối đa ngần này giờ sau khi xoay.
pub(crate) const MAX_KEEP_PREVIOUS_HOURS: u32 = 72;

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
    /// Lần gửi hỏng hẳn đầu tiên từ lần thành công gần nhất (xem `health`).
    pub failing_since: Option<Timestamp>,
    /// Tên các header tuỳ biến (giá trị chỉ mở lúc gửi, xem `headers`).
    pub header_names: Vec<String>,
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
            failing_since: row.failing_since,
            header_names: crate::headers::parse_names(&row.header_names)?,
        })
    }

    /// Endpoint có đăng ký event tên `name` không (bật hay tắt: endpoint tắt thì lần gửi thành `skipped`).
    pub(crate) fn wants(&self, name: &str) -> bool {
        self.events.iter().any(|event| matches(event, name))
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
    /// Nút của endpoint; `None`: nút mặc định của người tạo (`Principal::default_unit`).
    pub org_id: Option<Uuid>,
    /// Header tuỳ biến gửi kèm mỗi request (xem `headers`).
    pub headers: BTreeMap<String, String>,
}

/// Thay đổi cho một endpoint; trường `None` giữ nguyên.
#[derive(Default)]
pub(crate) struct EndpointChanges {
    pub url: Option<String>,
    pub description: Option<String>,
    pub events: Option<Vec<String>>,
    pub disabled: Option<bool>,
    /// Thay cả bộ header tuỳ biến (`{}`: bỏ hết).
    pub headers: Option<BTreeMap<String, String>>,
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
    /// Hạn mức số endpoint của khách (xem `endpoint_limit`); mặc định không giới hạn.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`: cửa sổ gửi lại lần gửi bị bỏ qua.
    keep_bodies_days: i64,
    /// `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`: trần số endpoint của một khách, có hạn mức hay không.
    pub(crate) max_endpoints: i64,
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
            entitlements: Default::default(),
            keep_bodies_days: crate::config::DEFAULT_KEEP_BODIES_DAYS,
            max_endpoints: crate::config::DEFAULT_MAX_ENDPOINTS,
        }
    }

    /// Trần số endpoint của một khách (`AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`).
    pub(crate) fn with_max_endpoints(mut self, max: i64) -> Self {
        self.max_endpoints = max;
        self
    }

    /// Số ngày giữ thân lần gửi (`AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`).
    pub(crate) fn with_keep_bodies_days(mut self, days: i64) -> Self {
        self.keep_bodies_days = days;
        self
    }

    /// Gắn hạn mức của khách (handle của kernel).
    pub(crate) fn with_entitlements(
        mut self,
        entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    ) -> Self {
        self.entitlements = entitlements;
        self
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
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        let checked = self.check(
            Some(&input.url),
            Some(&input.description),
            Some(input.events),
            Some(input.headers),
        )?;
        let (url, events) = (checked.url.unwrap_or_default(), checked.events.unwrap_or_default());
        let headers = checked.headers.unwrap_or_default();
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => principal.default_unit(&tenant.db().read_latest(), &WEBHOOKS_MANAGE).await?,
        };
        let org_id = (org != root_of(tenant.id())).then_some(org.as_uuid());
        let owner = Owner::of(tenant, org_id, principal)?;
        let secret = signature::new_secret()?;
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        // Lưu secret đã mã hoá: bản sao database không đủ để giả chữ ký. Header tuỳ biến (token của bên nhận) cũng vậy.
        let sealed = self.seal(tenant, id, &secret).await?;
        let sealed_headers =
            crate::headers::seal(&self.secrets.sealer().await?, tenant, id, &headers)?;
        // Giữ chỗ trong hạn mức số endpoint TRƯỚC transaction ghi; ghi hỏng thì trả (xem `endpoint_limit`).
        self.reserve_endpoint(tenant, id).await?;
        let written = async {
            let transaction = tenant.db().begin_write().await?;
            scope::authorize(&transaction, tenant, principal, org_id, &events, &self.catalog)
                .await?;
            self.below_cap(&transaction).await?;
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
                previous_secret: None,
                previous_secret_expires_at: None,
                failing_since: None,
                header_names: crate::headers::names_json(&headers),
                headers: sealed_headers,
                failures: 0,
                retry_after: None,
            };
            transaction.insert(row.clone()).exec().await?;
            let endpoint = Endpoint::from_row(row)?;
            let event = events::EndpointCreated(Change::created(snapshot(&endpoint)));
            let actor = Actor::from(principal);
            self.outbox
                .record(&transaction, tenant, actor, events::endpoint_subject(endpoint.id), &event)
                .await?;
            transaction.commit().await?;
            Ok::<_, Error>(endpoint)
        }
        .await;
        let endpoint = match written {
            Ok(endpoint) => endpoint,
            Err(error) => {
                self.release_endpoint(tenant, id).await;
                return Err(error);
            }
        };
        self.confirm_endpoint(tenant, id).await?;
        tracing::info!(endpoint_id = %endpoint.id, "webhook endpoint created");
        Ok(CreatedEndpoint { endpoint, secret })
    }

    /// Lần gửi mới nhất của từng endpoint trong `ids` — một câu truy vấn (`Find::newest_per` của kernel: mỗi endpoint
    /// một lần tra index `(tenant_id, endpoint_id, created_at, id)` đọc đúng một dòng). Chi phí theo cỡ trang, không
    /// theo số lần gửi đã tích tụ của các endpoint.
    ///
    /// Index phải có đủ cả `id` (khoá phụ `newest_per` thêm khi hai lần gửi cùng `created_at`). Thiếu nó thì SQLite mở
    /// một b-tree tạm ở MỖI nhánh để sắp — mỗi lần mở lấy lock chung của cả tiến trình, nên nhiều request song song
    /// thì phần lớn CPU đi vào tranh lock; còn Postgres có thể chọn đi ngược index `created_at` rồi lọc theo endpoint,
    /// đọc cả bảng cho endpoint lâu không có lần gửi.
    pub(crate) async fn last_deliveries(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, LatestDeliveryRow>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<LatestDeliveryRow>()
            .newest_per(
                LatestDeliveryRow::ENDPOINT_ID,
                ids.iter().copied(),
                LatestDeliveryRow::CREATED_AT,
            )
            .await?;
        Ok(rows.into_iter().map(|row| (row.endpoint_id, row)).collect())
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
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        let checked = self.check(
            changes.url.as_deref(),
            changes.description.as_deref(),
            changes.events,
            changes.headers,
        )?;
        let (url, events) = (checked.url, checked.events);
        // Mã hoá trước transaction ghi (khoá của máy chủ có thể phải đọc lần đầu).
        let headers = match checked.headers {
            Some(headers) => {
                let sealed =
                    crate::headers::seal(&self.secrets.sealer().await?, tenant, id, &headers)?;
                Some((crate::headers::names_json(&headers), sealed))
            }
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            // Khoá dòng: hai lần sửa song song (Postgres) xét lần lượt. Không khoá thì một lần đổi địa chỉ đọc bản "chưa
            // có header" trong lúc lần kia vừa ghi token cho địa chỉ cũ — nó không bỏ header, và token cũ đi tới máy mới.
            .for_update()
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
        // Bật lại mà giữ địa chỉ cũ: địa chỉ đó phải còn hợp lệ với cấu hình HIỆN TẠI (vd `http://` lưu khi máy chủ còn
        // cho phép, máy chủ đã tạm dừng endpoint vì `insecure_url`) — không thì bật lên chỉ để bị tạm dừng lại. Kiểm
        // sau kiểm quyền: người không quản lý được endpoint nhận 403, không phải 422.
        if changes.disabled == Some(false) && before.disabled_at.is_some() && url.is_none() {
            self.check_url(&before.url).map_err(|problem| Error::validation(vec![problem]))?;
        }
        let now = Timestamp::now();
        let mut update = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::UPDATED_AT, now)
            .filter(EndpointRow::ID.eq(id));
        if takes_over {
            let owner = Owner::of(tenant, before.org_id, principal)?;
            update = update
                .set(EndpointRow::OWNER_ID, owner.id)
                .set(EndpointRow::OWNER_CREDENTIAL, owner.credential)
                .set(EndpointRow::OWNER_LIMIT, owner.limit)
                // Địa chỉ / event mới hay bật lại: đếm lại thời gian hỏng từ đầu, không tạm dừng ngay vì chuỗi lỗi cũ;
                // các lần gửi đang chờ vì chuỗi lỗi cũ (`load`) gửi lại ngay.
                .set(EndpointRow::FAILING_SINCE, None)
                .set(EndpointRow::FAILURES, 0)
                .set(EndpointRow::RETRY_AFTER, None);
        }
        // Địa chỉ sang máy khác (scheme, host, port) mà không khai lại header: bỏ header cũ, như trình duyệt bỏ
        // `Authorization` khi chuyển sang origin khác — token của bên nhận cũ không bao giờ tới máy mới, kể cả của
        // người sửa chưa từng biết nó.
        let moved = url.as_ref().is_some_and(|url| origin(url) != origin(&before.url));
        let headers = match headers {
            None if moved && !before.header_names.is_empty() => Some(("[]".to_owned(), None)),
            other => other,
        };
        if let Some(url) = url {
            update = update.set(EndpointRow::URL, url);
        }
        if let Some(description) = changes.description {
            update = update.set(EndpointRow::DESCRIPTION, description.trim().to_owned());
        }
        if let Some(events) = events {
            update = update.set(EndpointRow::EVENTS, Value::from(events).to_string());
        }
        // Giá trị header không bao giờ vào event: lần thay header ghi `headers_replaced` để event không trông như
        // "không đổi gì" khi chỉ giá trị đổi.
        let headers_replaced = headers.is_some();
        if let Some((names, sealed)) = headers {
            update = update.set(EndpointRow::HEADER_NAMES, names).set(EndpointRow::HEADERS, sealed);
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
            EndpointChange::Endpoint(EndpointSnapshot { headers_replaced, ..snapshot(&after) }),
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

    /// Thay secret của endpoint `id`. `keep_previous_hours` = 0: secret cũ hết hiệu lực ngay (secret bị lộ); lớn hơn:
    /// mỗi lần gửi ký bằng cả hai secret tới lúc đó, để bên nhận đổi secret không mất lần gửi nào. Trả secret mới (chỉ
    /// lần này).
    pub(crate) async fn rotate_secret(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        keep_previous_hours: u32,
    ) -> Result<String, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        if keep_previous_hours > MAX_KEEP_PREVIOUS_HOURS {
            return Err(Error::validation(vec![
                FieldError::new("keep_previous_hours", "range", "must be from 0 to {max} hours")
                    .with_param("max", MAX_KEEP_PREVIOUS_HOURS),
            ]));
        }
        let secret = signature::new_secret()?;
        let sealed = self.seal(tenant, id, &secret).await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            // Khoá dòng: hai lần xoay song song (Postgres) không cùng đọc một secret rồi đè nhau — `0` giờ luôn
            // làm secret cũ thôi ngay, không lần xoay nào làm secret cũ hơn sống lại.
            .for_update()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        principal
            .require_write_at(&transaction, &WEBHOOKS_MANAGE, scope::target(tenant, row.org_id))
            .await?;
        let now = Timestamp::now();
        // Secret cũ đã mã hoá theo đúng (khách, mục đích, id endpoint) — chuyển nguyên sang cột secret cũ, không mở ra.
        // Xoay lần nữa trong lúc chồng thì secret cũ hơn thôi ký ngay.
        let (previous, until) = if keep_previous_hours > 0 {
            let hours = Duration::from_hours(i64::from(keep_previous_hours));
            (Some(row.secret.clone()), Some(now + hours))
        } else {
            (None, None)
        };
        let updated = transaction
            .update::<EndpointRow>()
            .set(EndpointRow::SECRET, sealed)
            .set(EndpointRow::PREVIOUS_SECRET, previous)
            .set(EndpointRow::PREVIOUS_SECRET_EXPIRES_AT, until)
            .set(EndpointRow::UPDATED_AT, now)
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
                previous_valid_until: until,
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
        tracing::info!(endpoint_id = %id, keep_previous_hours, "webhook secret replaced");
        Ok(secret)
    }

    /// Xoá endpoint `id` cùng lịch sử gửi của nó; lần gửi còn chờ bị bỏ. `expected`: chỉ khi endpoint còn đúng phiên
    /// bản đó (412).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<EndpointRow>()
            // Khoá dòng: phiên bản vừa so không đổi được nữa tới khi xoá xong.
            .for_update()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, row.org_id, || endpoint_not_found(id)).await?;
        principal
            .require_write_at(&transaction, &WEBHOOKS_MANAGE, scope::target(tenant, row.org_id))
            .await?;
        if expected.is_some_and(|expected| expected != row.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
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
        self.release_endpoint(tenant, id).await;
        tracing::info!(endpoint_id = %id, "webhook endpoint deleted");
        Ok(())
    }

    /// Mã hoá secret ký của endpoint `id` thuộc khách `tenant`.
    async fn seal(&self, tenant: &TenantContext, id: Uuid, secret: &str) -> Result<String, Error> {
        let sealer = self.secrets.sealer().await?;
        sealer.seal(tenant.id(), SECRET_PURPOSE, &id.to_string(), secret.as_bytes())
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
        header_names: endpoint.header_names.clone(),
        headers_replaced: false,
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
    let seen = principal.require_at(db, &WEBHOOKS_MANAGE, scope::target(tenant, org)).await;
    seen.map_err(|error| if error.code() == "org_out_of_scope" { hidden() } else { error })
}

/// `scheme://host[:port]` của `url`, bỏ đường dẫn, query, thông tin đăng nhập.
pub(crate) fn origin(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|_| "invalid".to_owned())
}

fn endpoint_disabled(id: Uuid) -> Error {
    Error::conflict(
        "webhooks.endpoint_disabled",
        "Webhook `{id}` is turned off; turn it on (`PATCH` with `disabled: false`) first.",
    )
    .with_param("id", id)
}

fn delivery_not_found(id: Uuid) -> Error {
    Error::not_found("webhooks.delivery_not_found", "No webhook delivery `{id}`.")
        .with_param("id", id)
}

fn endpoint_not_found(id: Uuid) -> Error {
    Error::not_found("webhooks.endpoint_not_found", "There is no webhook `{id}`.")
        .with_param("id", id)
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
