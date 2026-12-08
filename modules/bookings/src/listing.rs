//! Danh sách lịch đặt: cửa hàng thấy lịch của nút trong phạm vi `bookings.manage` (hay `bookings.read`); nhân viên chỉ có
//! `bookings.staff` thấy lịch của tài nguyên gắn với tài khoản mình; khách thấy lịch của mình.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::booking::{Booking, STATUSES};
use crate::entity::{booking, resource};
use crate::permissions::{BOOKINGS_MANAGE, BOOKINGS_READ, BOOKINGS_STAFF};
use crate::service::{BookingsService, finish};

/// Bộ lọc danh sách.
#[derive(Debug, Clone, Default)]
pub(crate) struct BookingFilter {
    pub status: Option<String>,
    pub resource_id: Option<Uuid>,
    /// Bắt đầu từ lúc này.
    pub from: Option<Timestamp>,
    /// Bắt đầu trước lúc này.
    pub to: Option<Timestamp>,
}

impl BookingFilter {
    /// Điều kiện của bộ lọc (kiểm đầu vào trước, gom mọi lỗi).
    fn condition(&self) -> Result<Cond<Booking>, Error> {
        let mut problems = Vec::new();
        if self.status.as_deref().is_some_and(|status| !STATUSES.contains(&status)) {
            problems.push(FieldError::new("status", "invalid", "is not a booking status"));
        }
        finish(problems)?;
        let mut condition = Cond::all();
        if let Some(status) = &self.status {
            condition = condition.with(booking::Model::STATUS.eq(status.clone()));
        }
        if let Some(resource) = self.resource_id {
            condition = condition.with(booking::Model::RESOURCE_ID.eq(resource));
        }
        if let Some(from) = self.from {
            condition = condition.with(booking::Model::STARTS_AT.gte(from));
        }
        if let Some(to) = self.to {
            condition = condition.with(booking::Model::STARTS_AT.lt(to));
        }
        Ok(condition)
    }
}

impl BookingsService {
    /// Lịch đặt trong phạm vi của người gọi.
    pub(crate) async fn list_bookings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &BookingFilter,
        page: &PageRequest,
    ) -> Result<Page<Booking>, Error> {
        let read = tenant.db().read();
        let no_owner = None::<Col<Booking, Uuid>>;
        // Cửa hàng (`manage`) hay người xem (`read`): mọi lịch trong phạm vi của một trong hai.
        let mut wide = Cond::any();
        let mut viewer = false;
        for permission in [&BOOKINGS_MANAGE, &BOOKINGS_READ] {
            if crate::permissions::holds(principal, permission) {
                wide = wide.with(principal.scope(permission, booking::Model::ORG_ID, no_owner)?);
                viewer = true;
            }
        }
        let condition = if !viewer {
            let scope = principal.scope(&BOOKINGS_STAFF, booking::Model::ORG_ID, no_owner)?;
            let mine: Vec<(Uuid,)> = read
                .find::<resource::Model>()
                .filter(resource::Model::USER_ID.eq(Some(principal.user_id())))
                .select((resource::Model::ID,))
                .all()
                .await?;
            scope.with(booking::Model::RESOURCE_ID.is_in(mine.into_iter().map(|(id,)| id)))
        } else {
            wide
        };
        // Hai `filter` nối bằng AND: phạm vi của người gọi VÀ bộ lọc (`wide` là `Cond::any()`, nên không nối bộ lọc
        // vào nó bằng `with`).
        read.find::<Booking>()
            .filter(condition)
            .filter(filter.condition()?)
            .page(booking::Model::ID, page)
            .await
    }

    /// Lịch của chính người dùng (khách có tài khoản).
    pub(crate) async fn my_bookings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &BookingFilter,
        page: &PageRequest,
    ) -> Result<Page<Booking>, Error> {
        let condition = filter.condition()?;
        tenant
            .db()
            .read()
            .find::<Booking>()
            .filter(booking::Model::CUSTOMER_USER_ID.eq(Some(principal.user_id())))
            .filter(condition)
            .page(booking::Model::ID, page)
            .await
    }
}
