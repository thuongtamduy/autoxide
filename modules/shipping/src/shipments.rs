//! Vận đơn (bước 44 mục 4): nhận yêu cầu giao của `orders` (event) hay nhân viên tạo tay, nhiều
//! kiện, tách (giao một phần), áp cập nhật trạng thái của hãng / nhân viên theo bảng chuyển
//! (`status.rs`), hành trình chỉ thêm, phát event cho `orders`.
//!
//! Chống trùng: unique (`tenant_id`, `order_id`, `request_key`) + dấu vân tay của yêu cầu — nhận
//! lại cùng yêu cầu trả vận đơn cũ, cùng khoá khác nội dung bị từ chối (không ghi đè).

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{
    AcceptedBy, Col, Queries, Tenant, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::address_of;
use crate::api::{
    Direction, MethodKind, ShipmentEvent, ShipmentRequest, ShipmentStatus, events as names,
};
use crate::entity::{MethodRow, ParcelRow, ShipmentItemRow, ShipmentRow, TrackingEventRow};
use crate::errors;
use crate::events::{self, record_shipment};
use crate::jobs::{BookShipment, PostCod};
use crate::permissions::{SHIPMENTS_MANAGE, SHIPMENTS_READ};
use crate::service::{ShippingService, now};
use crate::settings::{find_method, readable};
use crate::status;
use autoxide_kernel::event::Change;

/// Nguồn của một bước hành trình.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Carrier,
    Staff,
    System,
}

impl Source {
    fn as_str(self) -> &'static str {
        match self {
            Source::Carrier => "carrier",
            Source::Staff => "staff",
            Source::System => "system",
        }
    }
}

/// Một cập nhật trạng thái cần áp.
#[derive(Debug, Clone)]
pub(crate) struct StatusUpdate {
    pub event_key: String,
    pub status: ShipmentStatus,
    pub carrier_status: String,
    pub occurred_at: Timestamp,
    pub note: String,
    pub source: Source,
}

/// Vận đơn đầy đủ.
#[derive(Debug, Clone)]
pub(crate) struct ShipmentView {
    pub shipment: ShipmentRow,
    pub parcels: Vec<ParcelRow>,
    pub items: Vec<ShipmentItemRow>,
    pub events: Vec<TrackingEventRow>,
}

/// Lọc danh sách vận đơn.
#[derive(Debug, Clone, Default)]
pub(crate) struct ShipmentFilter {
    pub order_id: Option<Uuid>,
    pub status: Option<ShipmentStatus>,
    pub org_id: Option<Uuid>,
    pub tracking: Option<String>,
}

/// Một kiện gửi lên (`PUT /shipments/{id}/parcels`).
#[derive(Debug, Clone)]
pub(crate) struct ParcelInput {
    pub weight_grams: i64,
    pub length_mm: Option<i64>,
    pub width_mm: Option<i64>,
    pub height_mm: Option<i64>,
    /// Khoá dòng của đơn nằm trong kiện này.
    pub items: Vec<String>,
}

/// Payload `after` của event vận đơn.
pub(crate) fn event_of(row: &ShipmentRow) -> ShipmentEvent {
    ShipmentEvent {
        shipment_id: row.id,
        order_id: row.order_id,
        request_key: row.request_key.clone(),
        direction: Direction::parse(&row.direction).unwrap_or(Direction::Outbound),
        org_id: OrgId::from_uuid(row.org_id),
        status: status_of(row),
        tracking_number: row.tracking_number.clone(),
        carrier_code: row.carrier_code.clone(),
        cod_amount: row.cod_minor.and_then(|minor| Money::from_columns(minor, &row.currency).ok()),
        at: row.status_at,
    }
}

pub(crate) fn status_of(row: &ShipmentRow) -> ShipmentStatus {
    ShipmentStatus::parse(&row.status).unwrap_or(ShipmentStatus::Pending)
}

/// Dấu vân tay của yêu cầu (SHA-256 của JSON chuẩn).
fn fingerprint(request: &ShipmentRequest) -> String {
    sha256(&serde_json::to_string(request).unwrap_or_default())
}

pub(crate) fn invalid(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Kiểm yêu cầu giao.
fn check_request(request: &ShipmentRequest) -> Result<(), Error> {
    let mut problems = Vec::new();
    crate::service::check_length(&mut problems, "request_key", &request.request_key, 1, 100);
    crate::service::check_length(&mut problems, "order_number", &request.order_number, 1, 64);
    crate::service::check_length(&mut problems, "recipient_name", &request.recipient_name, 1, 200);
    crate::addresses::check_phone(&mut problems, "recipient_phone", &request.recipient_phone);
    if request.items.is_empty() {
        problems.push(FieldError::new("items", "required", "list at least one item"));
    }
    for (index, item) in request.items.iter().enumerate() {
        if item.quantity <= 0 {
            problems.push(FieldError::new(
                format!("items[{index}].quantity"),
                "range",
                "must be more than 0",
            ));
        }
        crate::limits::check_item(
            &mut problems,
            &format!("items[{index}]"),
            item.quantity,
            item.weight_grams,
            [item.length_mm, item.width_mm, item.height_mm],
        );
    }
    let currency = request.declared_value.currency();
    for (field, money) in [("cod_amount", request.cod_amount), ("quoted_fee", request.quoted_fee)] {
        if let Some(money) = money
            && (money.currency() != currency || money.is_negative())
        {
            problems.push(FieldError::new(
                field,
                "money",
                "must be 0 or more, in the currency of `declared_value`",
            ));
        }
    }
    invalid(problems)?;
    // Kiện đầu tiên gom mọi món: tổng cân không vượt trần một lần giao (P17).
    total_weight(request).map(|_| ())
}

/// Tổng cân (gram) mọi món của yêu cầu — cân của kiện đầu tiên. Món đã kiểm trần nên tính `i128`
/// không tràn; vượt trần một lần giao → `shipping.load_too_large`.
fn total_weight(request: &ShipmentRequest) -> Result<i64, Error> {
    let grams = request
        .items
        .iter()
        .map(|item| i128::from(item.weight_grams.unwrap_or(0).max(0)) * i128::from(item.quantity))
        .sum();
    crate::limits::within_load(grams)
}

impl ShippingService {
    /// Tạo vận đơn `pending` từ yêu cầu (event của `orders` hay nhân viên). Nhận lại cùng yêu cầu
    /// → vận đơn cũ (`false`: không tạo mới).
    pub(crate) async fn receive_request(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: &ShipmentRequest,
    ) -> Result<(ShipmentRow, bool), Error> {
        check_request(request)?;
        let print = fingerprint(request);
        if let Some(existing) = by_request(&tenant.db().read(), request).await? {
            return same_request(existing, &print).map(|row| (row, false));
        }
        let method = find_method(&tenant.db().read(), request.method_id).await?;
        let transaction = tenant.db().begin_write().await?;
        let created = self.insert_shipment(&transaction, tenant, request, &method, &print).await;
        let row = match created {
            Ok(row) => row,
            Err(error) if error.code() == "shipping.request_duplicate" => {
                // Postgres huỷ transaction khi gặp vi phạm unique: bỏ nó, đọc vận đơn đã có bằng kết nối đọc.
                transaction.rollback().await?;
                let existing = by_request(&tenant.db().read(), request).await?.ok_or(error)?;
                return same_request(existing, &print).map(|row| (row, false));
            }
            Err(error) => return Err(error),
        };
        self.emit(&transaction, tenant, actor, &[names::SHIPMENT_CREATED], None, &row).await?;
        if method.auto_book && method.kind == MethodKind::Carrier.as_str() {
            self.jobs
                .enqueue(
                    &transaction,
                    tenant,
                    &BookShipment { shipment_id: row.id },
                    EnqueueOptions::default().unique_key(format!("book:{}", row.id)),
                )
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(shipment_id = %row.id, order_id = %row.order_id, "shipment created");
        Ok((row, true))
    }

    async fn insert_shipment(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        request: &ShipmentRequest,
        method: &MethodRow,
        print: &str,
    ) -> Result<ShipmentRow, Error> {
        let at = now();
        let id = Uuid::now_v7();
        let address = &request.address;
        let row = ShipmentRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: request.org_id.as_uuid(),
            origin_org_id: request.origin_org_id.as_uuid(),
            order_id: request.order_id,
            order_number: request.order_number.clone(),
            request_key: request.request_key.clone(),
            request_fingerprint: print.to_owned(),
            direction: request.direction.as_str().to_owned(),
            buyer_id: request.buyer_id,
            method_id: method.id,
            method_kind: method.kind.clone(),
            carrier_account_id: method.carrier_account_id,
            carrier_code: None,
            service_code: method.service_code.clone(),
            tracking_number: None,
            status: ShipmentStatus::Pending.as_str().to_owned(),
            status_at: at,
            recipient_name: request.recipient_name.clone(),
            recipient_phone: request.recipient_phone.clone(),
            country: address.country.clone(),
            province_code: address.province_code.clone(),
            province_name: address.province_name.clone(),
            commune_code: address.commune_code.clone(),
            commune_name: address.commune_name.clone(),
            line: address.line.clone(),
            postal_code: None,
            declared_value_minor: request.declared_value.minor(),
            cod_minor: request.cod_amount.map(Money::minor),
            currency: request.declared_value.currency().code().to_owned(),
            quoted_fee_minor: request.quoted_fee.map(Money::minor),
            actual_fee_minor: None,
            cod_status: if request.cod_amount.is_some_and(Money::is_positive) {
                "pending"
            } else {
                "none"
            }
            .to_owned(),
            delivered_at: None,
            attempts: 0,
            last_error_code: None,
            note: request.note.chars().take(1000).collect(),
            created_at: at,
            updated_at: at,
        };
        match transaction.insert(row.clone()).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) => {
                return Err(errors::request_duplicate());
            }
            Err(error) => return Err(error),
        }
        // Một kiện chứa mọi món; nhân viên chia kiện lại bằng `PUT /shipments/{id}/parcels`.
        // `check_request` đã kiểm trần (PT-5, P17): không tràn, không bão hoà.
        let weight = total_weight(request)?;
        let parcel_id = Uuid::now_v7();
        transaction
            .insert(ParcelRow {
                id: parcel_id,
                tenant_id: TenantKey::new(tenant.id()),
                shipment_id: id,
                position: 1,
                weight_grams: weight,
                length_mm: None,
                width_mm: None,
                height_mm: None,
                tracking_number: None,
            })
            .exec()
            .await?;
        transaction
            .insert_many(request.items.iter().map(|item| ShipmentItemRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                shipment_id: id,
                parcel_id: Some(parcel_id),
                order_line_key: item.order_line_key.clone(),
                variant_id: item.variant_id,
                sku: item.sku.clone(),
                name: item.name.clone(),
                quantity: item.quantity,
                weight_grams: item.weight_grams,
                length_mm: item.length_mm,
                width_mm: item.width_mm,
                height_mm: item.height_mm,
            }))
            .exec()
            .await?;
        self.add_event(
            transaction,
            tenant,
            id,
            &StatusUpdate {
                event_key: "created".to_owned(),
                status: ShipmentStatus::Pending,
                carrier_status: String::new(),
                occurred_at: at,
                note: String::new(),
                source: Source::System,
            },
        )
        .await?;
        Ok(row)
    }

    /// Ghi một bước hành trình; đã có `event_key` → `false`.
    pub(crate) async fn add_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        shipment_id: Uuid,
        update: &StatusUpdate,
    ) -> Result<bool, Error> {
        let exists = transaction
            .find::<TrackingEventRow>()
            .filter(TrackingEventRow::SHIPMENT_ID.eq(shipment_id))
            .filter(TrackingEventRow::EVENT_KEY.eq(update.event_key.clone()))
            .exists()
            .await?;
        if exists {
            return Ok(false);
        }
        let inserted = transaction
            .insert(TrackingEventRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                shipment_id,
                source: update.source.as_str().to_owned(),
                event_key: update.event_key.chars().take(200).collect(),
                status: update.status.as_str().to_owned(),
                carrier_status: update.carrier_status.chars().take(200).collect(),
                occurred_at: crate::service::micros(update.occurred_at),
                note: update.note.chars().take(1000).collect(),
                created_at: now(),
            })
            .exec()
            .await;
        match inserted {
            Ok(_) => Ok(true),
            // Hai bản cùng `event_key` chạy cùng lúc: bản sau thua unique.
            Err(error) if is_unique_violation(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Ghi event `names` cho thay đổi `before → after` (cùng transaction).
    pub(crate) async fn emit(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        names: &[&'static str],
        before: Option<&ShipmentRow>,
        after: &ShipmentRow,
    ) -> Result<(), Error> {
        let change = Change::new(before.map(event_of), Some(event_of(after)));
        for name in names {
            record_shipment(
                &self.outbox,
                transaction,
                tenant,
                actor,
                name,
                events::shipment_subject(after.id),
                &change,
            )
            .await?;
        }
        Ok(())
    }

    /// Áp một cập nhật lên vận đơn `id`. `Ok(true)` khi trạng thái đổi. Cập nhật đã có (`event_key`)
    /// → không làm gì. Cập nhật của hãng trái bảng / cũ hơn → chỉ ghi hành trình; của nhân viên trái
    /// bảng → `shipping.invalid_transition`.
    pub(crate) async fn apply_update(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        update: StatusUpdate,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_shipment(&transaction, id).await?;
        let current = status_of(&before);
        let moves = status::allowed(current, update.status);
        if !moves && update.source == Source::Staff {
            return Err(errors::invalid_transition(current, update.status));
        }
        if !self.add_event(&transaction, tenant, id, &update).await? {
            return Ok(false);
        }
        let older = update.occurred_at < before.status_at && update.source == Source::Carrier;
        // Sau "giao thất bại" (có thể do nhân viên đặt, giờ của máy chủ), kết quả cuối của hãng vẫn áp dù giờ
        // của nó sớm hơn; còn bước giữa đường cũ hơn (`out_for_delivery`, `in_transit` tới trễ) không kéo lùi.
        let final_after_failure = current == ShipmentStatus::DeliveryFailed
            && !matches!(update.status, ShipmentStatus::OutForDelivery | ShipmentStatus::InTransit);
        if !moves || (older && !final_after_failure) {
            transaction.commit().await?;
            return Ok(false);
        }
        let changed = self
            .set_status(&transaction, tenant, actor, &before, update.status, update.occurred_at)
            .await?;
        transaction.commit().await?;
        Ok(changed)
    }

    /// Đổi trạng thái (đã kiểm bảng), ghi event, xếp job ghi sổ COD khi giao xong.
    pub(crate) async fn set_status(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        before: &ShipmentRow,
        to: ShipmentStatus,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let mut after = before.clone();
        after.status = to.as_str().to_owned();
        after.status_at = crate::service::micros(at.max(before.status_at));
        after.updated_at = now();
        let mut names = vec![names::SHIPMENT_STATUS_CHANGED];
        match to {
            ShipmentStatus::Delivered | ShipmentStatus::PickedUpByBuyer => {
                after.delivered_at = Some(after.status_at);
                if to == ShipmentStatus::Delivered {
                    names.push(names::SHIPMENT_DELIVERED);
                }
                if before.cod_status == "pending" {
                    after.cod_status = "collected".to_owned();
                    names.push(names::COD_COLLECTED);
                }
            }
            ShipmentStatus::DeliveryFailed => names.push(names::SHIPMENT_DELIVERY_FAILED),
            ShipmentStatus::Returned => names.push(names::SHIPMENT_RETURNED),
            ShipmentStatus::Cancelled => names.push(names::SHIPMENT_CANCELLED),
            _ => {}
        }
        // Chỉ ghi khi trạng thái còn như lúc đọc: lệnh khác đổi trước thì không đổi gì.
        if save_shipment(transaction, &after, Some(&before.status)).await? == 0 {
            return Ok(false);
        }
        self.emit(transaction, tenant, actor, &names, Some(before), &after).await?;
        if after.cod_status == "collected" && before.cod_status == "pending" {
            self.jobs
                .enqueue(
                    transaction,
                    tenant,
                    &PostCod { shipment_id: after.id },
                    EnqueueOptions::default().unique_key(format!("post_cod:{}", after.id)),
                )
                .await?;
        }
        Ok(true)
    }

    // ---- Đọc ---------------------------------------------------------------------------

    pub(crate) async fn list_shipments(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: ShipmentFilter,
        page: &PageRequest,
    ) -> Result<Page<ShipmentRow>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<ShipmentRow>().filter(principal.scope(
            &SHIPMENTS_READ,
            ShipmentRow::ORG_ID,
            None::<Col<ShipmentRow, Uuid>>,
        )?);
        if let Some(order) = filter.order_id {
            select = select.filter(ShipmentRow::ORDER_ID.eq(order));
        }
        if let Some(status) = filter.status {
            select = select.filter(ShipmentRow::STATUS.eq(status.as_str().to_owned()));
        }
        if let Some(org) = filter.org_id {
            select = select.filter(ShipmentRow::ORG_ID.eq(org));
        }
        if let Some(tracking) = filter.tracking {
            select = select.filter(ShipmentRow::TRACKING_NUMBER.eq(Some(tracking)));
        }
        select.page(ShipmentRow::ID, page).await
    }

    pub(crate) async fn get_shipment(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ShipmentView, Error> {
        let read = tenant.db().read();
        let row = find_shipment(&read, id).await?;
        readable(principal, &read, &SHIPMENTS_READ, row.org_id, || errors::shipment_not_found(id))
            .await?;
        self.view_of(&read, row).await
    }

    pub(crate) async fn view_of<H: Queries>(
        &self,
        db: &H,
        shipment: ShipmentRow,
    ) -> Result<ShipmentView, Error>
    where
        Tenant: AcceptedBy<H::Access>,
    {
        let parcels = db
            .find::<ParcelRow>()
            .filter(ParcelRow::SHIPMENT_ID.eq(shipment.id))
            .order_asc(ParcelRow::POSITION)
            .all()
            .await?;
        let items = db
            .find::<ShipmentItemRow>()
            .filter(ShipmentItemRow::SHIPMENT_ID.eq(shipment.id))
            .order_asc(ShipmentItemRow::ID)
            .all()
            .await?;
        let events = db
            .find::<TrackingEventRow>()
            .filter(TrackingEventRow::SHIPMENT_ID.eq(shipment.id))
            .order_asc(TrackingEventRow::OCCURRED_AT)
            .order_asc(TrackingEventRow::ID)
            .all()
            .await?;
        Ok(ShipmentView { shipment, parcels, items, events })
    }

    // ---- Nhân viên ---------------------------------------------------------------------

    /// Nhân viên tạo vận đơn tay (bán tại quầy giao sau). Cần `shipping.shipments.manage` ở nút
    /// bán.
    pub(crate) async fn create_shipment(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        request: ShipmentRequest,
    ) -> Result<(ShipmentView, bool), Error> {
        crate::settings::require_write_now(
            principal,
            tenant,
            &SHIPMENTS_MANAGE,
            OrgTarget::new(request.org_id, None),
        )
        .await?;
        let (row, created) =
            self.receive_request(tenant, Actor::user(principal.user_id()), &request).await?;
        let view = self.view_of(&tenant.db().read(), row).await?;
        Ok((view, created))
    }

    /// Nhân viên đổi trạng thái tay (tự giao, nhận tại cửa hàng).
    pub(crate) async fn staff_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: ShipmentStatus,
        note: String,
    ) -> Result<ShipmentView, Error> {
        let row = find_shipment(&tenant.db().read(), id).await?;
        crate::settings::writable_now(principal, tenant, &SHIPMENTS_MANAGE, row.org_id, || {
            errors::shipment_not_found(id)
        })
        .await?;
        // Huỷ chỉ qua lệnh huỷ (huỷ cả bên hãng, đòi duyệt khi agent gọi): đặt tay `cancelled` từng để lại đơn sống
        // bên hãng. Vận đơn của hãng chưa có mã vận đơn chỉ đi tiếp bằng lệnh đặt hãng — đặt tay trạng thái khác thì
        // nó không bao giờ được đặt nữa.
        if to == ShipmentStatus::Cancelled {
            return Err(errors::use_cancel(id));
        }
        if to == ShipmentStatus::Booking
            || (row.carrier_account_id.is_some() && row.tracking_number.is_none())
        {
            return Err(errors::carrier_managed_status(id, to));
        }
        let at = now();
        let update = StatusUpdate {
            event_key: format!("staff:{}", Uuid::now_v7()),
            status: to,
            carrier_status: String::new(),
            occurred_at: at,
            note,
            source: Source::Staff,
        };
        self.apply_update(tenant, Actor::user(principal.user_id()), id, update).await?;
        self.get_shipment(tenant, principal, id).await
    }
}

fn same_request(existing: ShipmentRow, print: &str) -> Result<ShipmentRow, Error> {
    if existing.request_fingerprint == print {
        Ok(existing)
    } else {
        tracing::error!(
            shipment_id = %existing.id,
            order_id = %existing.order_id,
            "a shipment request reused a request key with different content; it was ignored"
        );
        Err(errors::request_conflict(&existing.request_key))
    }
}

async fn by_request<H: Queries>(
    db: &H,
    request: &ShipmentRequest,
) -> Result<Option<ShipmentRow>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    db.find::<ShipmentRow>()
        .filter(ShipmentRow::ORDER_ID.eq(request.order_id))
        .filter(ShipmentRow::REQUEST_KEY.eq(request.request_key.clone()))
        .one()
        .await
}

pub(crate) async fn find_shipment<H: Queries>(db: &H, id: Uuid) -> Result<ShipmentRow, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    db.find::<ShipmentRow>()
        .filter(ShipmentRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| errors::shipment_not_found(id))
}

/// Đọc vận đơn trong transaction ghi, khoá dòng. `for_update` của kernel chạy như nhau trên hai database
/// (Postgres `FOR UPDATE`; SQLite đã giữ quyền ghi từ đầu transaction) — không rẽ nhánh theo database ở đây.
pub(crate) async fn lock_shipment(transaction: &TenantTx, id: Uuid) -> Result<ShipmentRow, Error> {
    transaction
        .find::<ShipmentRow>()
        .filter(ShipmentRow::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| errors::shipment_not_found(id))
}

/// Ghi mọi cột đổi được của vận đơn (`id`, `tenant_id`, `created_at` giữ nguyên). `expected_status`: chỉ ghi khi
/// trạng thái trong database còn là giá trị đó. Trả số dòng đã ghi (0 hay 1).
pub(crate) async fn save_shipment(
    transaction: &TenantTx,
    row: &ShipmentRow,
    expected_status: Option<&str>,
) -> Result<u64, Error> {
    let mut update = transaction
        .update::<ShipmentRow>()
        .set(ShipmentRow::ORG_ID, row.org_id)
        .set(ShipmentRow::ORIGIN_ORG_ID, row.origin_org_id)
        .set(ShipmentRow::ORDER_ID, row.order_id)
        .set(ShipmentRow::ORDER_NUMBER, row.order_number.clone())
        .set(ShipmentRow::REQUEST_KEY, row.request_key.clone())
        .set(ShipmentRow::REQUEST_FINGERPRINT, row.request_fingerprint.clone())
        .set(ShipmentRow::DIRECTION, row.direction.clone())
        .set(ShipmentRow::BUYER_ID, row.buyer_id)
        .set(ShipmentRow::METHOD_ID, row.method_id)
        .set(ShipmentRow::METHOD_KIND, row.method_kind.clone())
        .set(ShipmentRow::CARRIER_ACCOUNT_ID, row.carrier_account_id)
        .set(ShipmentRow::CARRIER_CODE, row.carrier_code.clone())
        .set(ShipmentRow::SERVICE_CODE, row.service_code.clone())
        .set(ShipmentRow::TRACKING_NUMBER, row.tracking_number.clone())
        .set(ShipmentRow::STATUS, row.status.clone())
        .set(ShipmentRow::STATUS_AT, row.status_at)
        .set(ShipmentRow::RECIPIENT_NAME, row.recipient_name.clone())
        .set(ShipmentRow::RECIPIENT_PHONE, row.recipient_phone.clone())
        .set(ShipmentRow::COUNTRY, row.country.clone())
        .set(ShipmentRow::PROVINCE_CODE, row.province_code.clone())
        .set(ShipmentRow::PROVINCE_NAME, row.province_name.clone())
        .set(ShipmentRow::COMMUNE_CODE, row.commune_code.clone())
        .set(ShipmentRow::COMMUNE_NAME, row.commune_name.clone())
        .set(ShipmentRow::LINE, row.line.clone())
        .set(ShipmentRow::POSTAL_CODE, row.postal_code.clone())
        .set(ShipmentRow::DECLARED_VALUE_MINOR, row.declared_value_minor)
        .set(ShipmentRow::COD_MINOR, row.cod_minor)
        .set(ShipmentRow::CURRENCY, row.currency.clone())
        .set(ShipmentRow::QUOTED_FEE_MINOR, row.quoted_fee_minor)
        .set(ShipmentRow::ACTUAL_FEE_MINOR, row.actual_fee_minor)
        .set(ShipmentRow::COD_STATUS, row.cod_status.clone())
        .set(ShipmentRow::DELIVERED_AT, row.delivered_at)
        .set(ShipmentRow::ATTEMPTS, row.attempts)
        .set(ShipmentRow::LAST_ERROR_CODE, row.last_error_code.clone())
        .set(ShipmentRow::NOTE, row.note.clone())
        .set(ShipmentRow::UPDATED_AT, row.updated_at)
        .filter(ShipmentRow::ID.eq(row.id));
    if let Some(status) = expected_status {
        update = update.filter(ShipmentRow::STATUS.eq(status.to_owned()));
    }
    update.exec().await
}

/// Địa chỉ người nhận của vận đơn.
pub(crate) fn address_of_shipment(row: &ShipmentRow) -> Result<crate::api::Address, Error> {
    address_of(
        &row.country,
        &row.province_code,
        &row.province_name,
        &row.commune_code,
        &row.commune_name,
        &row.line,
    )
}
