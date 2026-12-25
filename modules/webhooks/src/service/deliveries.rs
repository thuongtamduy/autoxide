//! Lần gửi: xem (danh sách, chi tiết), gửi lại một lần gửi, gửi lại hàng loạt lần hỏng của một endpoint, gửi thử.

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::event::PayloadReaders;
use serde_json::json;
use uuid::Uuid;

use super::{
    Delivery, WebhookService, delivery_not_found, endpoint_disabled, endpoint_not_found, in_scope,
    origin, visible,
};
use crate::delivery::{
    STATUS_FAILED, STATUS_PENDING, STATUS_SANDBOXED, STATUS_SKIPPED, STATUS_SUCCEEDED,
};
use crate::entity::{DeliveryRow, EndpointRow};
use crate::events::{self, DeliverySnapshot, Recovery, TestDelivery};
use crate::permissions::WEBHOOKS_MANAGE;
use crate::scope;

/// Tên event của lần gửi thử (không phải event của hệ thống: chỉ endpoint được gửi thử nhận).
pub(crate) const TEST_EVENT: &str = "webhooks.test";

/// Số lần gửi hỏng tối đa một lời gọi `recover` xếp lại: transaction ghi ngắn; còn nữa thì gọi lại.
pub(crate) const RECOVER_BATCH: usize = 100;

// Các giới hạn dưới đây đếm theo (khách, địa chỉ của endpoint — `scheme://host:port`), không theo endpoint: nhiều
// endpoint cùng trỏ một địa chỉ không nhân được số lần máy chủ gửi tới đó.

/// Gửi thử: tối đa ngần này lần mỗi phút tới một địa chỉ — mỗi lần là một request thật tới địa chỉ của người khác.
pub(crate) const TESTS_PER_MINUTE: u32 = 10;

/// Gửi lại một lần gửi bằng tay: tối đa ngần này lần mỗi phút tới một địa chỉ.
pub(crate) const REDELIVERS_PER_MINUTE: u32 = 60;

/// Gửi lại hàng loạt: tối đa ngần này lời gọi mỗi giờ tới một địa chỉ (mỗi lời gọi tối đa [`RECOVER_BATCH`] lần gửi):
/// đủ đưa lại 6000 lần gửi mỗi giờ sau một lần sự cố, không đủ để dùng máy chủ dội một địa chỉ.
pub(crate) const RECOVERS_PER_HOUR: u32 = 60;

/// Đếm một lời gọi `action` tới địa chỉ `url` (chỉ phần `scheme://host:port`; bảng `webhooks_throttle`, chung mọi máy
/// chủ); quá `limit` lần trong `window` thì 429 kèm `Retry-After`. Gọi ngoài transaction ghi (bộ đếm tự ghi).
pub(super) async fn throttle(
    tenant: &TenantContext,
    action: &'static str,
    url: &str,
    limit: u32,
    window: std::time::Duration,
) -> Result<(), Error> {
    let throttle = Throttle::new("webhooks", limit, window)?;
    let address = origin(url);
    if let Outcome::Limited { retry_after } =
        throttle.hit(tenant, &format!("{action}:{address}")).await?
    {
        return Err(Error::too_many_requests(
            "webhooks.rate_limited",
            "Too many `{action}` calls for webhooks sending to `{address}`. Wait {seconds} seconds, then try \
             again.",
        )
        .with_param("action", action)
        .with_param("address", address)
        .with_param("seconds", retry_after)
        .with_retry_after(retry_after));
    }
    Ok(())
}

/// Độ lệch tối đa chấp nhận giữa mốc thời gian trong `id` (UUIDv7, sinh ngay trước `created_at`, cùng đồng hồ) và
/// `created_at` của một lần gửi. Rộng hơn nhiều so với thực tế (vài micro giây) — chỉ làm cận của index rộng thêm
/// chừng ấy. Giả định: đồng hồ máy chủ không lùi quá ngần này giữa lúc sinh `id` và lúc ghi `created_at` (cùng một
/// lần đọc đồng hồ, liền nhau). Đồng hồ lùi hơn một phút đúng giữa hai lần đọc đó (chỉnh giờ tay, NTP nhảy) thì lần
/// gửi ấy có thể lọt khỏi kết quả lọc theo thời gian ở mép khoảng — không mất dữ liệu, chỉ không hiện trong lần lọc đó.
pub(super) const ID_CLOCK_SLACK: autoxide_kernel::time::Duration =
    autoxide_kernel::time::Duration::from_mins(1);

/// UUIDv7 nhỏ nhất mang mốc `at` (mili giây; phần ngẫu nhiên toàn 0): mọi id sinh từ lúc `at` trở đi lớn hơn hay bằng
/// nó, mọi id sinh trước đó nhỏ hơn. So sánh theo byte (Postgres) và theo chuỗi hex (SQLite) cho cùng thứ tự.
pub(crate) fn first_id_at(at: Timestamp) -> Uuid {
    // 48 bit mili giây (tới năm 10889); trước 1970 thì 0.
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or(0).min((1 << 48) - 1);
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    // Phiên bản 7, biến thể RFC 9562: các bit cố định nhỏ nhất có thể.
    bytes[6] = 0x70;
    bytes[8] = 0x80;
    Uuid::from_bytes(bytes)
}

/// Bộ lọc danh sách lần gửi; mọi điều kiện đều tuỳ chọn và cộng lại (AND).
#[derive(Debug, Default, Clone)]
pub(crate) struct DeliveryFilter {
    /// `pending`, `succeeded`, `failed`, `sandboxed` hoặc `skipped`.
    pub status: Option<String>,
    pub endpoint_id: Option<Uuid>,
    /// Tên event, khớp đúng.
    pub event_name: Option<String>,
    /// Tạo từ lúc này (gồm).
    pub from: Option<Timestamp>,
    /// Tạo trước lúc này (không gồm).
    pub to: Option<Timestamp>,
}

impl DeliveryFilter {
    /// Gom mọi lỗi báo một lần.
    fn check(&self) -> Result<(), Error> {
        let mut errors = Vec::new();
        if let Some(status) = &self.status
            && ![STATUS_PENDING, STATUS_SUCCEEDED, STATUS_FAILED, STATUS_SANDBOXED, STATUS_SKIPPED]
                .contains(&status.as_str())
        {
            errors.push(FieldError::new(
                "status",
                "invalid",
                "must be `pending`, `succeeded`, `failed`, `sandboxed` or `skipped`",
            ));
        }
        if self.event_name.as_ref().is_some_and(|name| name.is_empty() || name.len() > 200) {
            errors.push(FieldError::new("event_name", "length", "must be 1 to 200 characters"));
        }
        if let (Some(from), Some(to)) = (self.from, self.to)
            && from >= to
        {
            errors.push(FieldError::new("to", "range", "must be after `from`"));
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::validation(errors)) }
    }
}

/// Vì sao thân của một lần gửi bị che với người đọc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Withheld {
    /// Event mang dữ liệu cá nhân, người đọc thiếu permission này ở nút của event.
    PersonalData(Permission),
    /// Không module nào đang chạy khai event này.
    EventNotDeclared,
}

/// Lần gửi như người đọc được thấy: bị che thì `row` không còn thân và thân phản hồi.
#[derive(Debug, Clone)]
pub(crate) struct ShownDelivery {
    pub row: Delivery,
    pub withheld: Option<Withheld>,
}

/// Kết quả của `recover`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recovered {
    /// Số lần gửi được xếp gửi lại.
    pub queued: u32,
    /// Còn lần gửi hỏng chưa xếp (gọi lại với cùng `since`).
    pub more: bool,
}

impl WebhookService {
    /// Người gọi quản lý endpoint `id` (404 khi không); trả địa chỉ của endpoint (để đếm giới hạn). `read_latest`: dẫn
    /// tới một lần ghi, không đọc bản sao trễ — endpoint vừa tạo gửi thử được ngay.
    pub(super) async fn check_manages(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<String, Error> {
        let read = tenant.db().read_latest();
        let found: Option<(Option<Uuid>, String)> = read
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .select((EndpointRow::ORG_ID, EndpointRow::URL))
            .all()
            .await?
            .into_iter()
            .next();
        let (org, url) = found.ok_or_else(|| endpoint_not_found(id))?;
        // Quyền theo cây tổ chức: bản đọc thường đủ (cây ít đổi; transaction ghi kiểm lại).
        visible(&tenant.db().read(), tenant, principal, org, || endpoint_not_found(id)).await?;
        Ok(url)
    }

    /// Một trang lần gửi của endpoint `id`, mới trước (mặc định).
    pub(crate) async fn deliveries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Delivery>, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        self.get(tenant, principal, id).await?;
        tenant
            .db()
            .read()
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.eq(id))
            .page(DeliveryRow::ID, page)
            .await
    }

    /// Một trang lần gửi của mọi endpoint trong phạm vi người gọi (bàn kỹ thuật), lọc theo trạng thái, endpoint, tên
    /// event và khoảng thời gian tạo. Thân lần gửi là event của nhánh: chỉ lần gửi tới endpoint người gọi thấy.
    pub(crate) async fn all_deliveries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &DeliveryFilter,
        page: &PageRequest,
    ) -> Result<Page<Delivery>, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        filter.check()?;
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
        if let Some(status) = &filter.status {
            select = select.filter(DeliveryRow::STATUS.eq(status.clone()));
        }
        if let Some(endpoint_id) = filter.endpoint_id {
            select = select.filter(DeliveryRow::ENDPOINT_ID.eq(endpoint_id));
        }
        if let Some(event_name) = &filter.event_name {
            select = select.filter(DeliveryRow::EVENT_NAME.eq(event_name.clone()));
        }
        // Trang sắp theo `id`: thêm cận của `id` suy từ thời điểm (UUIDv7 mang mốc mili giây lúc tạo) để index
        // `(…, id)` chỉ đọc khoảng thời gian đó; điều kiện `created_at` vẫn giữ để kết quả đúng tới từng micro giây.
        if let Some(from) = filter.from {
            select = select
                .filter(DeliveryRow::CREATED_AT.gte(from))
                .filter(DeliveryRow::ID.gte(first_id_at(from - ID_CLOCK_SLACK)));
        }
        if let Some(to) = filter.to {
            select = select
                .filter(DeliveryRow::CREATED_AT.lt(to))
                .filter(DeliveryRow::ID.lt(first_id_at(to + ID_CLOCK_SLACK)));
        }
        select.page(DeliveryRow::ID, page).await
    }

    /// Lần gửi `id` (kèm thân đã gửi và phần đầu thân phản hồi, che theo quyền dữ liệu cá nhân của người gọi: `shown`);
    /// lần gửi tới endpoint ngoài phạm vi thì 404 như không có.
    pub(crate) async fn delivery(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ShownDelivery, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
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
        self.shown(tenant, principal, &read, row).await
    }

    /// Lần gửi `row` cho người đọc `principal`, che như nhật ký kiểm toán (`EventCatalog::payload_readers`): event khai payload
    /// mang dữ liệu cá nhân mà người đọc không có quyền đọc không che TẠI NÚT của event, hay không module nào còn khai event →
    /// bỏ thân đã gửi và thân phản hồi (bên nhận có thể chép lại thân). Mọi thứ khác còn nguyên. Có quyền mà phiên cần xác
    /// nhận lại: lỗi `step_up_required`.
    async fn shown<D: autoxide_kernel::db::Executor>(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        read: &D,
        row: DeliveryRow,
    ) -> Result<ShownDelivery, Error> {
        // Lần gửi thử không mang dữ liệu; lần gửi đã dọn thân không còn gì để che.
        let empty = row.body.is_empty() && row.response_body.is_none();
        if row.event_name == TEST_EVENT || empty {
            return Ok(ShownDelivery { row, withheld: None });
        }
        let withheld = match self.catalog.payload_readers(&row.event_name) {
            PayloadReaders::All => None,
            PayloadReaders::Holding(permission) => {
                // Event không nêu nút: nút gốc, như dòng audit của nó.
                let target = scope::target(tenant, row.event_org_id);
                let sees = principal.sees_personal_at(read, &permission, target).await?;
                (!sees).then_some(Withheld::PersonalData(permission))
            }
            _ => Some(Withheld::EventNotDeclared),
        };
        let row = match withheld {
            Some(_) => DeliveryRow { body: String::new(), response_body: None, ..row },
            None => row,
        };
        Ok(ShownDelivery { row, withheld })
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
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        // Người không quản lý endpoint của lần gửi không làm cạn lượt của người khác: kiểm phạm vi trước khi đếm
        // (kiểm lại trong transaction). Lần gửi không có thì 404 như ngoài phạm vi.
        let endpoint_id = tenant
            .db()
            .read_latest()
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ID.eq(id))
            .select((DeliveryRow::ENDPOINT_ID,))
            .all()
            .await?
            .into_iter()
            .next()
            .map(|(endpoint,)| endpoint)
            .ok_or_else(|| delivery_not_found(id))?;
        // Endpoint ngoài phạm vi: 404 của lần gửi (không lộ endpoint); lỗi khác (database, quyền) giữ nguyên.
        let url = self.check_manages(tenant, principal, endpoint_id).await.map_err(|error| {
            if error.code() == "webhooks.endpoint_not_found" {
                delivery_not_found(id)
            } else {
                error
            }
        })?;
        throttle(
            tenant,
            "redeliver",
            &url,
            REDELIVERS_PER_MINUTE,
            std::time::Duration::from_secs(60),
        )
        .await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| delivery_not_found(id))?;
        let endpoint = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(row.endpoint_id))
            .one()
            .await?
            .ok_or_else(|| delivery_not_found(id))?;
        visible(&transaction, tenant, principal, endpoint.org_id, || delivery_not_found(id))
            .await?;
        if let Some(refused) = not_resendable(&row) {
            transaction.rollback().await?;
            return Err(refused);
        }
        // Gửi lại là một lần ghi ở nút của endpoint: nút bị đóng băng thì không.
        principal
            .require_write_at(
                &transaction,
                &WEBHOOKS_MANAGE,
                scope::target(tenant, endpoint.org_id),
            )
            .await?;
        // Cập nhật có điều kiện: hai lần bấm cùng lúc chỉ một lần mở lại được.
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            // Cửa sổ thử bắt đầu lại (`load`).
            .set(DeliveryRow::RETRY_FROM, Some(Timestamp::now()))
            // Đang chờ gửi: thân cần tới khi xong.
            .set(DeliveryRow::BODY_KEPT_SINCE, None)
            .filter(DeliveryRow::ID.eq(id))
            .filter(DeliveryRow::STATUS.ne(STATUS_PENDING.to_owned()))
            .filter(DeliveryRow::STATUS.ne(STATUS_SKIPPED.to_owned()))
            .filter(DeliveryRow::BODY.ne(String::new()))
            .exec()
            .await?;
        if reopened == 0 {
            // Lịch dọn vừa xoá thân giữa câu đọc và câu ghi (Postgres: câu ghi thấy bản vừa commit): nói đúng lý do.
            let body_gone = transaction
                .find::<DeliveryRow>()
                .filter(DeliveryRow::ID.eq(id))
                .filter(DeliveryRow::BODY.eq(String::new()))
                .select((DeliveryRow::ID,))
                .all()
                .await?;
            transaction.rollback().await?;
            if !body_gone.is_empty() {
                return Err(body_removed(id));
            }
            return Err(Error::conflict(
                "webhooks.delivery_in_progress",
                "Delivery `{id}` is still being sent or retried; wait until it succeeds or fails.",
            )
            .with_param("id", id));
        }
        crate::delivery::enqueue(&transaction, tenant, id).await?;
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

    /// Xếp gửi lại mọi lần gửi hỏng hẳn (`failed`) của endpoint `id` tạo từ `since`, cũ trước, tối đa
    /// [`RECOVER_BATCH`] mỗi lời gọi (`more`: gọi lại). Dùng sau khi bên nhận chết một thời gian (endpoint bị tạm
    /// dừng vì hỏng): bật lại endpoint rồi gửi lại những gì đã lỡ. Endpoint đang tắt thì từ chối.
    pub(crate) async fn recover(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        since: Timestamp,
    ) -> Result<Recovered, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        if since > Timestamp::now() {
            return Err(Error::validation(vec![FieldError::new(
                "since",
                "range",
                "must not be in the future",
            )]));
        }
        // Người không quản lý endpoint này không làm cạn lượt của người khác: kiểm phạm vi trước khi đếm (kiểm lại
        // trong transaction).
        let url = self.check_manages(tenant, principal, id).await?;
        throttle(tenant, "recover", &url, RECOVERS_PER_HOUR, std::time::Duration::from_secs(3600))
            .await?;
        let transaction = tenant.db().begin_write().await?;
        let endpoint = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, endpoint.org_id, || endpoint_not_found(id))
            .await?;
        principal
            .require_write_at(
                &transaction,
                &WEBHOOKS_MANAGE,
                scope::target(tenant, endpoint.org_id),
            )
            .await?;
        if endpoint.disabled_at.is_some() {
            transaction.rollback().await?;
            return Err(endpoint_disabled(id));
        }
        let limit = u64::try_from(RECOVER_BATCH).unwrap_or(u64::MAX).saturating_add(1);
        let mut ids: Vec<(Uuid,)> = transaction
            .find::<DeliveryRow>()
            .filter(DeliveryRow::ENDPOINT_ID.eq(id))
            .filter(DeliveryRow::STATUS.eq(STATUS_FAILED.to_owned()))
            .filter(DeliveryRow::CREATED_AT.gte(since))
            .filter(DeliveryRow::ID.gte(first_id_at(since - ID_CLOCK_SLACK)))
            // Thân đã bị xoá (quá `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`): không còn gì để gửi.
            .filter(DeliveryRow::BODY.ne(String::new()))
            .order_asc(DeliveryRow::ID)
            .select((DeliveryRow::ID,))
            .limit(limit)
            .all()
            .await?;
        let more = ids.len() > RECOVER_BATCH;
        ids.truncate(RECOVER_BATCH);
        if ids.is_empty() {
            transaction.rollback().await?;
            return Ok(Recovered { queued: 0, more: false });
        }
        // `RETURNING`: chỉ xếp job cho lần gửi thật sự được mở lại (lần gửi vừa được gửi lại tay thì đã `pending`).
        let reopened = transaction
            .update::<DeliveryRow>()
            .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
            .set(DeliveryRow::RETRY_FROM, Some(Timestamp::now()))
            .set(DeliveryRow::BODY_KEPT_SINCE, None)
            .filter(DeliveryRow::ID.is_in(ids.into_iter().map(|(id,)| id)))
            .filter(DeliveryRow::STATUS.eq(STATUS_FAILED.to_owned()))
            .filter(DeliveryRow::BODY.ne(String::new()))
            .returning()
            .await?;
        for row in &reopened {
            crate::delivery::enqueue(&transaction, tenant, row.id).await?;
        }
        let queued = u32::try_from(reopened.len()).unwrap_or(u32::MAX);
        let event = events::DeliveriesRecovered(Change::created(Recovery {
            endpoint_id: id,
            status: STATUS_FAILED.to_owned(),
            since,
            queued,
            org_id: endpoint.org_id,
        }));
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
        tracing::info!(endpoint_id = %id, queued, more, "failed webhook deliveries queued again");
        Ok(Recovered { queued, more })
    }

    /// Gửi một event thử `webhooks.test` tới endpoint `id` (chỉ endpoint này), qua đúng đường gửi thật: chữ ký, thử
    /// lại, lịch sử gửi. Thân không mang dữ liệu nào của khách. Endpoint đang tắt thì từ chối. Ghi event
    /// `webhooks.test_sent` (audit) cùng transaction; tối đa [`TESTS_PER_MINUTE`] lần mỗi phút tới một địa chỉ.
    pub(crate) async fn send_test(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Delivery, Error> {
        principal.may_attempt(&WEBHOOKS_MANAGE)?;
        let url = self.check_manages(tenant, principal, id).await?;
        throttle(tenant, "test", &url, TESTS_PER_MINUTE, std::time::Duration::from_secs(60))
            .await?;
        let transaction = tenant.db().begin_write().await?;
        let endpoint = transaction
            .find::<EndpointRow>()
            .filter(EndpointRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| endpoint_not_found(id))?;
        visible(&transaction, tenant, principal, endpoint.org_id, || endpoint_not_found(id))
            .await?;
        principal
            .require_write_at(
                &transaction,
                &WEBHOOKS_MANAGE,
                scope::target(tenant, endpoint.org_id),
            )
            .await?;
        if endpoint.disabled_at.is_some() {
            transaction.rollback().await?;
            return Err(endpoint_disabled(id));
        }
        let payload = json!({
            "endpoint_id": id,
            "message": "A test event sent by hand; it carries no data.",
        });
        // `Actor::system()` (mặc định): thân thử không mang định danh của người bấm.
        let event = Delivered::new(tenant.clone(), "webhooks", TEST_EVENT, payload)
            .subject(events::endpoint_subject(id));
        let body = crate::delivery::body(&event)?;
        let decided = crate::delivery::Decided {
            event_org_id: None,
            endpoint_version: Some(endpoint.updated_at),
        };
        // Event mới (id vừa sinh): lần gửi luôn mới.
        let row =
            crate::delivery::queue(&transaction, tenant, id, event.id, TEST_EVENT, &body, decided)
                .await?
                .ok_or_else(|| Error::internal("a new test delivery already exists"))?;
        let sent = events::TestSent(Change::created(TestDelivery {
            endpoint_id: id,
            delivery_id: row.id,
            org_id: endpoint.org_id,
        }));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::endpoint_subject(id),
                &sent,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(endpoint_id = %id, delivery_id = %row.id, "webhook test event queued");
        Ok(row)
    }
}

/// Lần gửi `row` không gửi lại từng cái được: bị bỏ qua (gửi lại cả loạt qua `replay_skipped`, đòi xác nhận lại), hay
/// thân đã bị xoá.
fn not_resendable(row: &DeliveryRow) -> Option<Error> {
    // Thân đã xoá trước: lần gửi nào mất thân (kể cả bị bỏ qua) cũng không gửi lại được bằng đường nào.
    if row.body.is_empty() {
        return Some(body_removed(row.id));
    }
    if row.status == STATUS_SKIPPED {
        return Some(
            Error::conflict(
                "webhooks.delivery_skipped",
                "Delivery `{id}` was skipped while its endpoint was turned off; send the skipped deliveries again \
                 with `POST /api/v1/webhooks/{endpoint_id}/replay-skipped`.",
            )
            .with_param("id", row.id)
            .with_param("endpoint_id", row.endpoint_id),
        );
    }
    None
}

/// Thân lần gửi `id` đã bị xoá theo hạn giữ.
fn body_removed(id: Uuid) -> Error {
    Error::conflict(
        "webhooks.delivery_body_removed",
        "Delivery `{id}` can no longer be sent: its body was removed after `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days.",
    )
    .with_param("id", id)
}
