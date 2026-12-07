//! Đặt chỗ: không bao giờ chồng giờ.
//!
//! - Sức chứa 1: chèn mọi ô 5 phút của khoảng chiếm (gồm đệm) cho nhân viên và mọi phòng / thiết
//!   bị cần, trong MỘT transaction; trùng khoá duy nhất `(tenant_id, resource_id, slot_start)` →
//!   `bookings.slot_taken`. Hai database chặn như nhau, kể cả khi nhiều người đặt cùng lúc.
//! - Lớp học sức chứa N: người đầu tiên mở buổi (`bookings_sessions`, chiếm ô giờ một lần); chỗ
//!   ngồi đếm bằng `UPDATE … SET booked = booked + n WHERE booked + n <= capacity` → 0 dòng là
//!   `bookings.capacity_full`.
//! - Có cọc: `held` tới khi `ledger` báo đã thu; lượt thu tạo SAU khi transaction ghi xong (không
//!   gọi mạng trong transaction).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Expr, Handle, InTenant, Queries as _, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, TimeUnit, Timestamp};
use autoxide_kernel::unstable::phone::PhoneNumber;

use uuid::Uuid;

use crate::availability::{Plan, Shape, Span, cells};
use crate::entity::{booking, resource, session, slot};
use crate::events;
use crate::openings::shape_of;
use crate::permissions::BOOKINGS_MANAGE;
use crate::service::{BookingsService, at, check_text, finish, now};
use crate::setup::{ServiceView, service_not_found};
use autoxide_kernel::event::Change;

pub(crate) const HELD: &str = "held";
pub(crate) const PENDING: &str = "pending";
pub(crate) const CONFIRMED: &str = "confirmed";
pub(crate) const CHECKED_IN: &str = "checked_in";
pub(crate) const COMPLETED: &str = "completed";
pub(crate) const CANCELLED: &str = "cancelled";
pub(crate) const NO_SHOW: &str = "no_show";
pub(crate) const EXPIRED: &str = "expired";

/// Mã nước mặc định khi khách gõ số bắt đầu bằng `0`.
pub(crate) const DEFAULT_COUNTRY: &str = "84";

pub(crate) const STATUSES: [&str; 8] =
    [HELD, PENDING, CONFIRMED, CHECKED_IN, COMPLETED, CANCELLED, NO_SHOW, EXPIRED];

/// Lịch đặt.
pub(crate) type Booking = booking::Model;

/// Ai đặt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Khách tự đặt (có tài khoản hay vãng lai đã xác nhận số điện thoại): có cọc thì giữ tạm.
    Customer,
    /// Cửa hàng đặt hộ (`bookings.manage`): xác nhận ngay, không giữ tạm, không thu cọc (mục 9).
    Shop,
}

/// Khách của lịch.
#[derive(Debug, Clone, Default)]
pub(crate) struct Customer {
    pub user_id: Option<Uuid>,
    pub name: String,
    /// E.164.
    pub phone: Option<String>,
    pub email: Option<String>,
}

/// Một lịch mới.
#[derive(Debug, Clone)]
pub(crate) struct NewBooking {
    pub service_id: Uuid,
    /// `None`: nhân viên bất kỳ còn trống (mục 3).
    pub resource_id: Option<Uuid>,
    pub starts_at: Timestamp,
    pub seats: i32,
    pub customer: Customer,
    pub note: String,
    pub locale: Option<String>,
    /// Cách trả cọc (`card`, `wallet`, `vietqr`…).
    pub payment_method: String,
    /// Trang của cửa hàng mở lại sau khi trả cọc.
    pub return_url: Option<String>,
}

/// Lịch vừa đặt và (khi có cọc) lượt thu để khách trả.
#[derive(Debug, Clone)]
pub(crate) struct Booked {
    pub booking: Booking,
    pub payment: Option<autoxide_ledger::api::Payment>,
}

pub(crate) fn booking_not_found(id: Uuid) -> Error {
    Error::not_found("bookings.booking_not_found", "There is no booking `{id}`.")
        .with_param("id", id)
}

pub(crate) fn slot_taken() -> Error {
    Error::conflict(
        "bookings.slot_taken",
        "This time was just taken by someone else. Ask for the free times again and choose another.",
    )
}

pub(crate) fn outside_hours() -> Error {
    Error::new(
        ErrorKind::Validation,
        "bookings.outside_hours",
        "This time is outside the working hours of the staff member (or room). Choose a free time from the availability.",
    )
}

fn capacity_full() -> Error {
    Error::conflict("bookings.capacity_full", "This class is full. Choose another time.")
}

fn payments_unavailable() -> Error {
    Error::unavailable(
        "bookings.payments_unavailable",
        "This service asks for a deposit, but online payments are not set up. Contact the shop.",
    )
}

fn resource_not_offered(id: Uuid) -> Error {
    Error::new(
        ErrorKind::Validation,
        "bookings.resource_not_offered",
        "The resource `{id}` does not give this service.",
    )
    .with_param("id", id)
    .with_field(FieldError::new("resource_id", "invalid", "does not give this service"))
}

/// Vi phạm khoá duy nhất → `slot_taken`; lỗi khác giữ nguyên.
pub(crate) fn taken(error: Error) -> Error {
    if is_unique_violation(&error) { slot_taken() } else { error }
}

/// Những gì audit cần biết về một lịch (không gồm số điện thoại, email).
pub(crate) fn snapshot(row: &Booking) -> events::BookingSnapshot {
    events::BookingSnapshot {
        org_id: row.org_id,
        status: row.status.clone(),
        service_id: row.service_id,
        resource_id: row.resource_id,
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        seats: row.seats,
        customer_user_id: row.customer_user_id,
        deposit_minor: row.deposit_minor,
        currency: row.currency.clone(),
        deposit_status: row.deposit_status.clone(),
        refund_minor: row.refund_minor,
    }
}

/// Kiểm đầu vào của khách, gom mọi lỗi; chuẩn hoá số điện thoại về E.164.
pub(crate) fn check_customer(problems: &mut Vec<FieldError>, customer: &mut Customer, note: &str) {
    check_text(problems, "customer.name", &customer.name, 1, 200);
    if let Some(raw) = customer.phone.take() {
        match PhoneNumber::parse(&raw, DEFAULT_COUNTRY) {
            Some(phone) => customer.phone = Some(phone.as_str().to_owned()),
            None => {
                problems.push(FieldError::new("customer.phone", "invalid", "is not a phone number"))
            }
        }
    }
    customer.email = customer
        .email
        .take()
        .map(|email| email.trim().to_owned())
        .filter(|email| !email.is_empty());
    if customer.email.as_ref().is_some_and(|email| email.len() > 254 || !email.contains('@')) {
        problems.push(FieldError::new("customer.email", "invalid", "is not an email address"));
    }
    if customer.user_id.is_none() && customer.phone.is_none() && customer.email.is_none() {
        problems.push(FieldError::new(
            "customer.phone",
            "required",
            "give a phone number or an email address",
        ));
    }
    check_text(problems, "note", note, 0, 500);
}

/// Giờ bắt đầu phải nằm trên lưới 5 phút.
pub(crate) fn check_start(problems: &mut Vec<FieldError>, field: &str, start: Timestamp) {
    // Đúng phút chia hết cho 5, không lẻ giây (giờ UTC và giờ địa phương cùng lưới 5 phút).
    let on_grid = start.as_unix_seconds().rem_euclid(300) == 0
        && start.truncate_to(TimeUnit::Second) == start;
    if !on_grid {
        problems.push(FieldError::new(
            field,
            "invalid",
            "must be on a 5-minute mark, e.g. 09:00 or 09:05",
        ));
    }
    if start <= Timestamp::now() {
        problems.push(FieldError::new(field, "range", "must be in the future"));
    }
}

/// Giữ ô giờ của một lịch trong `transaction`: sức chứa 1 → ô giờ của lịch; lớp học → chỗ trong buổi
/// (mở buổi nếu chưa có). Trả ID buổi (lớp học).
pub(crate) async fn reserve(
    transaction: &TenantTx,
    tenant: &TenantContext,
    service: &ServiceView,
    resource_id: Uuid,
    start: Timestamp,
    seats: i32,
    booking_id: Uuid,
) -> Result<Option<Uuid>, Error> {
    let shape = shape_of(service);
    let occupied = shape.occupied_span(start);
    let owners: Vec<Uuid> =
        std::iter::once(resource_id).chain(service.required.iter().copied()).collect();
    if service.row.capacity <= 1 {
        insert_cells(transaction, tenant, &owners, occupied, Some(booking_id), None).await?;
        return Ok(None);
    }
    let found = transaction
        .find::<session::Model>()
        .filter(session::Model::SERVICE_ID.eq(service.row.id))
        .filter(session::Model::RESOURCE_ID.eq(resource_id))
        .filter(session::Model::STARTS_AT.eq(start))
        .one()
        .await?;
    let session_id = match found {
        Some(found) => found.id,
        None => {
            let id = Uuid::now_v7();
            transaction
                .insert(session::Model {
                    id,
                    tenant_id: TenantKey::new(tenant.id()),
                    service_id: service.row.id,
                    resource_id,
                    starts_at: start,
                    ends_at: shape.service_span(start).end,
                    capacity: service.row.capacity,
                    booked: 0,
                })
                .exec()
                .await
                .map_err(taken)?;
            insert_cells(transaction, tenant, &owners, occupied, None, Some(id)).await?;
            id
        }
    };
    // Đếm chỗ bằng câu lệnh có điều kiện: hai người cùng lấy chỗ cuối thì một bên được 0 dòng.
    let booked = session::Model::BOOKED.expr() + Expr::value(seats);
    let updated = transaction
        .update::<session::Model>()
        .set_expr(session::Model::BOOKED, session::Model::BOOKED.expr() + Expr::value(seats))
        .filter(session::Model::ID.eq(session_id))
        .filter(booked.lte(session::Model::CAPACITY))
        .exec()
        .await?;
    if updated == 0 {
        return Err(capacity_full());
    }
    Ok(Some(session_id))
}

async fn insert_cells(
    transaction: &TenantTx,
    tenant: &TenantContext,
    owners: &[Uuid],
    span: Span,
    booking_id: Option<Uuid>,
    session_id: Option<Uuid>,
) -> Result<(), Error> {
    let starts = cells(span);
    let rows: Vec<slot::Model> = owners
        .iter()
        .flat_map(|owner| starts.iter().map(move |start| (*owner, *start)))
        .map(|(owner, start)| slot::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            resource_id: owner,
            slot_start: start,
            booking_id,
            session_id,
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    transaction.insert_many(rows).exec().await.map_err(taken)?;
    Ok(())
}

/// Trả chỗ của `row` trong `transaction`: xoá ô giờ của lịch, hay bớt chỗ trong buổi (buổi hết
/// người thì xoá buổi và ô giờ của nó).
pub(crate) async fn release(transaction: &TenantTx, row: &Booking) -> Result<(), Error> {
    let Some(session_id) = row.session_id else {
        transaction
            .delete::<slot::Model>()
            .filter(slot::Model::BOOKING_ID.eq(Some(row.id)))
            .exec()
            .await?;
        return Ok(());
    };
    transaction
        .update::<session::Model>()
        .set_expr(session::Model::BOOKED, session::Model::BOOKED.expr() - Expr::value(row.seats))
        .filter(session::Model::ID.eq(session_id))
        .exec()
        .await?;
    let emptied = transaction
        .delete::<session::Model>()
        .filter(session::Model::ID.eq(session_id))
        .filter(session::Model::BOOKED.lte(0))
        .exec()
        .await?;
    if emptied > 0 {
        transaction
            .delete::<slot::Model>()
            .filter(slot::Model::SESSION_ID.eq(Some(session_id)))
            .exec()
            .await?;
    }
    Ok(())
}

impl BookingsService {
    /// Nhân viên có thể nhận lịch lúc `start`: chỉ định (phải làm được dịch vụ) hay mọi người, theo
    /// thứ tự ID, chỉ người trong giờ làm (cả phòng / thiết bị cần). Không ai → `outside_hours`.
    pub(crate) async fn candidates<H: Handle<Access = InTenant>>(
        &self,
        connection: &H,
        tenant: &TenantContext,
        service: &ServiceView,
        resource_id: Option<Uuid>,
        start: Timestamp,
    ) -> Result<Vec<resource::Model>, Error> {
        if let Some(wanted) = resource_id
            && !service.performers.contains(&wanted)
        {
            return Err(resource_not_offered(wanted));
        }
        let shape: Shape = shape_of(service);
        let span = shape.occupied_span(start);
        let loaded = Self::load(
            connection,
            service,
            None,
            resource_id,
            span.start - Duration::from_hours(24),
            span.end,
        )
        .await?;
        let zone_of =
            |org: Uuid| async move { self.settings.timezone(tenant, OrgId::from_uuid(org)).await };
        let rows = connection
            .find::<resource::Model>()
            .filter(
                resource::Model::ID.is_in(loaded.performers.iter().map(|plan| plan.resource_id)),
            )
            .all()
            .await?;
        let mut found = Vec::new();
        for plan in &loaded.performers {
            let Some(row) = rows.iter().find(|row| row.id == plan.resource_id) else { continue };
            let zone = zone_of(row.org_id).await?;
            let rooms_ok =
                loaded.required.iter().all(|room: &Plan| room.within_hours(&zone, shape, start));
            if plan.within_hours(&zone, shape, start) && rooms_ok {
                found.push(row.clone());
            }
        }
        if found.is_empty() {
            return Err(outside_hours());
        }
        Ok(found)
    }

    /// Đặt một lịch. Khách: có cọc → `held` + lượt thu; không cọc → `confirmed` (hay `pending` khi
    /// nút đòi duyệt). Cửa hàng: `confirmed`, không cọc.
    pub(crate) async fn book(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        origin: Origin,
        mut input: NewBooking,
    ) -> Result<Booked, Error> {
        let mut problems = Vec::new();
        check_customer(&mut problems, &mut input.customer, &input.note);
        check_start(&mut problems, "starts_at", input.starts_at);
        let read = tenant.db().read();
        let service = Self::service_view(&read, input.service_id).await?;
        if !service.row.active {
            return Err(service_not_found(input.service_id));
        }
        if input.seats < 1 || input.seats > service.row.capacity {
            problems.push(
                FieldError::new("seats", "range", "must be 1 to {capacity}")
                    .with_param("capacity", service.row.capacity),
            );
        }
        finish(problems)?;
        let candidates =
            self.candidates(&read, tenant, &service, input.resource_id, input.starts_at).await?;
        let price = service.price()?;
        let total = price.checked_mul(i64::from(input.seats))?;
        let deposit = match origin {
            Origin::Shop => 0,
            Origin::Customer => service.deposit().of(total.minor()),
        };
        if deposit > 0 && self.ledger.is_none() {
            return Err(payments_unavailable());
        }
        let actor = match (origin, principal) {
            (_, Some(principal)) => Actor::from(principal),
            (_, None) => Actor::public(),
        };
        // Thử từng nhân viên trong giờ làm; người đầu tiên còn trống nhận lịch. Lỗi chỉ của một ứng viên (giờ đã có
        // người, buổi của họ đã đầy, nút của họ ngoài phạm vi người đặt hộ) thì thử người kế: người khác còn chỗ thì
        // vẫn đặt được. Hết ứng viên thì báo lỗi chỗ (đã có người / đầy) trước lỗi phạm vi.
        let mut last: Option<Error> = None;
        let mut out_of_scope: Option<Error> = None;
        for candidate in &candidates {
            let policy = self.settings.policy(tenant, OrgId::from_uuid(candidate.org_id)).await?;
            let status = match origin {
                Origin::Shop => CONFIRMED,
                Origin::Customer if deposit > 0 => HELD,
                Origin::Customer if policy.require_approval => PENDING,
                Origin::Customer => CONFIRMED,
            };
            let hold = (status == HELD).then(|| now() + Duration::from_mins(policy.hold_minutes));
            let mut attempt = self
                .insert(
                    tenant, principal, origin, &service, candidate, &input, status, total, deposit,
                    hold, actor,
                )
                .await;
            if service.row.capacity > 1
                && attempt.as_ref().is_err_and(|error| error.code() == "bookings.slot_taken")
            {
                // Lớp học: người khác vừa mở cùng buổi (vướng unique khi mở) — lần này thấy buổi đã
                // có và lấy chỗ trong đó, thay vì báo `slot_taken` khi lớp còn chỗ.
                attempt = self
                    .insert(
                        tenant, principal, origin, &service, candidate, &input, status, total,
                        deposit, hold, actor,
                    )
                    .await;
            }
            match attempt {
                Ok(row) => return self.collect_deposit(tenant, actor, &service, row, &input).await,
                Err(error)
                    if matches!(error.code(), "bookings.slot_taken" | "bookings.capacity_full") =>
                {
                    last = Some(error);
                }
                Err(error)
                    if origin == Origin::Shop
                        && matches!(error.code(), "org_out_of_scope" | "org_frozen") =>
                {
                    out_of_scope.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.or(out_of_scope).unwrap_or_else(slot_taken))
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        origin: Origin,
        service: &ServiceView,
        performer: &resource::Model,
        input: &NewBooking,
        status: &str,
        total: Money,
        deposit: i64,
        hold: Option<Timestamp>,
        actor: Actor,
    ) -> Result<Booking, Error> {
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        if origin == Origin::Shop {
            let principal =
                principal.ok_or_else(|| Error::internal("a shop booking needs a principal"))?;
            principal
                .require_write_at(&transaction, &BOOKINGS_MANAGE, at(performer.org_id))
                .await?;
        }
        let session_id =
            reserve(&transaction, tenant, service, performer.id, input.starts_at, input.seats, id)
                .await?;
        let at_now = now();
        let row = booking::Model {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: performer.org_id,
            service_id: service.row.id,
            resource_id: performer.id,
            session_id,
            seats: input.seats,
            starts_at: input.starts_at,
            ends_at: shape_of(service).service_span(input.starts_at).end,
            status: status.to_owned(),
            customer_user_id: input.customer.user_id,
            customer_name: input.customer.name.trim().to_owned(),
            customer_phone: input.customer.phone.clone(),
            customer_email: input.customer.email.clone(),
            note: input.note.trim().to_owned(),
            locale: input.locale.clone(),
            price_minor: total.minor(),
            currency: total.currency().code().to_owned(),
            deposit_minor: deposit,
            deposit_status: if deposit > 0 { "pending" } else { "none" }.to_owned(),
            refund_minor: 0,
            payment_id: None,
            hold_expires_at: hold,
            reminded_24h_at: None,
            reminded_2h_at: None,
            cancelled_at: None,
            cancel_reason: None,
            created_by: principal.map(Principal::user_id),
            created_at: at_now,
            updated_at: at_now,
        };
        transaction.insert(row.clone()).exec().await?;
        let event = events::BookingCreated(Change::created(snapshot(&row)));
        self.outbox
            .record(&transaction, tenant, actor, events::booking_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(booking_id = %id, status, "booking created");
        Ok(row)
    }

    /// Lịch `held`: tạo lượt thu cọc qua `ledger` (NGOÀI transaction). Lỗi → trả chỗ ngay.
    async fn collect_deposit(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        service: &ServiceView,
        row: Booking,
        input: &NewBooking,
    ) -> Result<Booked, Error> {
        if row.status != HELD {
            return Ok(Booked { booking: row, payment: None });
        }
        let Some(ledger) = &self.ledger else {
            return Err(payments_unavailable());
        };
        let amount = Money::from_columns(row.deposit_minor, &row.currency)?;
        let description: String =
            format!("Deposit: {}", service.row.name).chars().take(140).collect();
        let mut payment = autoxide_ledger::api::NewPayment::new(
            OrgId::from_uuid(row.org_id),
            input.payment_method.clone(),
            amount,
            description,
            "bookings",
            deposit_reference(row.id),
        )
        .source_id(row.id.to_string());
        if let Some(url) = &input.return_url {
            payment = payment.return_url(url.clone());
        }
        match ledger.create_payment(tenant, actor, payment).await {
            Ok(created) => {
                let created = created.into_inner();
                let transaction = tenant.db().begin_write().await?;
                let saved = transaction
                    .update::<booking::Model>()
                    .set(booking::Model::PAYMENT_ID, Some(created.id))
                    .set(booking::Model::UPDATED_AT, now())
                    .filter(booking::Model::ID.eq(row.id))
                    .returning()
                    .await?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        Error::internal("the booking disappeared while taking its deposit")
                    })?;
                transaction.commit().await?;
                Ok(Booked { booking: saved, payment: Some(created) })
            }
            Err(error) => {
                // Không tạo được lượt thu: không giữ chỗ của người khác vô ích.
                if let Err(release_error) = self.expire(tenant, row.id).await {
                    tracing::warn!(booking_id = %row.id, error = %release_error, "cannot release a booking");
                }
                Err(error)
            }
        }
    }

    /// Lịch `held` `id` hết hạn giữ (hay không thu được cọc): `expired`, trả chỗ. Đã đổi trạng thái thì
    /// thôi (chạy lại được).
    pub(crate) async fn expire(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(before) =
            transaction.find::<booking::Model>().filter(booking::Model::ID.eq(id)).one().await?
        else {
            return Ok(false);
        };
        let updated = transaction
            .update::<booking::Model>()
            .set(booking::Model::STATUS, EXPIRED.to_owned())
            .set(booking::Model::UPDATED_AT, now())
            .filter(booking::Model::ID.eq(id))
            .filter(booking::Model::STATUS.eq(HELD.to_owned()))
            .exec()
            .await?;
        if updated == 0 {
            return Ok(false);
        }
        release(&transaction, &before).await?;
        let mut after = before.clone();
        after.status = EXPIRED.to_owned();
        let event = events::BookingExpired(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(&transaction, tenant, Actor::system(), events::booking_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(booking_id = %id, "held booking expired");
        Ok(true)
    }
}

/// Mã tham chiếu lượt thu cọc của lịch `id` (duy nhất theo khách và module nguồn).
pub(crate) fn deposit_reference(id: Uuid) -> String {
    format!("bookings.booking:{id}")
}

/// Mã tham chiếu lượt hoàn cọc của lịch `id`: cố định, gọi lại không hoàn hai lần.
pub(crate) fn refund_reference(id: Uuid) -> String {
    format!("bookings.booking:{id}:refund")
}
