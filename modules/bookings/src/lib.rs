//! Module `bookings`: đặt lịch dịch vụ (bước 60) — spa, salon,
//! phòng khám, studio, lớp học, sân thể thao.
//!
//! - Dịch vụ (thời lượng, đệm trước / sau, giá, cọc, sức chứa), nhân viên / phòng / thiết bị, lịch
//!   tuần theo giờ địa phương của nút, ngày nghỉ và ca thêm.
//! - Giờ trống công khai: hàm thuần [`availability`] (lịch − ngoại lệ − đã đặt − đệm).
//!
//! Đăng ký SAU `organizations` (múi giờ, chính sách theo nút qua `dyn OrgDirectory`), `ledger` (cọc
//! qua `dyn Ledger`) và `notifications` (nhắc lịch qua `dyn Notifier`); cả ba là tuỳ chọn.
//! Không cần module bán hàng (41–49).

mod actions;
pub mod api;
mod availability;
mod booking;
mod cross_tenant;
mod entity;
mod events;
mod guests;
mod http_bookings;
mod http_customer;
mod http_me;
mod http_public;
mod http_setup;
mod jobs;
mod listing;
mod migration;
mod openings;
mod permissions;
mod privacy;
mod reminders;
mod service;
mod settings;
mod setup;
mod tools;

mod relocation;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};

use crate::service::BookingsService;
use crate::settings::Settings;

/// Module `bookings`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    BookingsModule
}

struct BookingsModule;

impl Module for BookingsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "bookings",
            "Bookable services with staff, rooms and equipment, weekly schedules, public availability, \
             bookings that never overlap, deposits through a licensed partner, cancellation policies \
             and reminders.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        .navigation(
            Navigation::default()
                .group(NavGroup::new("bookings", "Bookings", "calendar", 45))
                .item(NavItem::new("bookings.calendar", "bookings", "Appointments", 10).permissions(
                    &[
                        permissions::BOOKINGS_MANAGE.permission(),
                        permissions::BOOKINGS_READ.permission(),
                        permissions::BOOKINGS_STAFF.permission(),
                    ],
                ))
                .item(
                    NavItem::new("bookings.services", "bookings", "Services and staff", 20)
                        .permissions(&[permissions::SERVICES_MANAGE.permission()]),
                ),
        )
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .org_settings(settings::all())
        .tenant_settings([guests::CODE_SMS_TEMPLATE])
        .schedules(jobs::schedules().into_iter().chain(reminders::schedules()))
        .relocation(relocation::relocation())
        .cross_tenant(cross_tenant::ALL)
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(BookingsService {
            outbox: context.kernel()?,
            settings: Settings {
                orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            },
            jobs: context.kernel()?,
            tenants: context.kernel()?,
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            notifier: context.require::<dyn autoxide_notifications::api::Notifier>().ok(),
            sms: context.require::<dyn autoxide_kernel::unstable::sms::SmsSender>().ok(),
            sms_codes: (*context
                .require::<autoxide_kernel::unstable::throttle::SmsCodeBudget>()?)
            .clone(),
            tenant_settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
            secret: context
                .require::<autoxide_kernel::secret::SecretKey>()
                .ok()
                .map(|key| (*key).clone()),
        });
        if let Some(notifier) = &service.notifier {
            reminders::declare(notifier.as_ref())?;
        }
        // Lịch đặt bằng tài khoản: vào bản xuất dữ liệu cá nhân (rà soát bảo mật 2026-11).
        context.contribute::<dyn PersonalData>(Arc::new(privacy::BookingPrivacy))?;
        // Cọc đã thu; `ledger` có thể không được cài (`optional`).
        context.subscribe(Subscription::optional(
            "ledger.payment_succeeded",
            Arc::new(jobs::PaymentListener(service.clone())),
        ))?;
        // Tài khoản bị xoá: bỏ thông tin cá nhân khỏi lịch của người đó.
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(privacy::BookingPrivacy),
        ))?;
        for job in
            jobs::registrations(&service).into_iter().chain(reminders::registrations(&service))
        {
            context.job(job)?;
        }
        context.tools(tools::all(&service))?;
        context.routes(
            http_setup::routes(service.clone())
                .merge(http_bookings::routes(service.clone()))
                .merge(http_customer::routes(service.clone()))
                .merge(http_me::routes(service.clone()))
                .merge(http_public::routes(service)),
        )
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất / xoá dữ liệu cá nhân trong lịch đặt.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::BookingPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::BookingPrivacy))
    }
}
