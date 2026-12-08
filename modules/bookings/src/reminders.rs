//! Nhắc lịch qua `notifications` (tin giao dịch): 24 giờ và 2 giờ
//! trước giờ bắt đầu. Gửi trước với khoá chống trùng, đánh dấu sau: job chạy lại (hay hai máy cùng
//! chạy) không gửi lần hai — `notifications` trả lại tin đã có cho cùng khoá.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;
use std::time::Duration as StdDuration;

use autoxide_kernel::db::{AllTenants, Col, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
};
use serde_json::json;
use uuid::Uuid;

use crate::booking::{Booking, CONFIRMED};
use crate::entity::{booking, service};
use crate::service::{BookingsService, now};

pub(crate) const SEND_REMINDERS: &str = "bookings.send_reminders";

/// Số lịch đọc mỗi lượt: database lớn không bị nạp hết vào bộ nhớ. Test dùng lượt nhỏ để đi qua nhiều lượt.
const PAGE: u64 = if cfg!(test) { 2 } else { 500 };

/// Loại thông báo nhắc lịch.
pub(crate) const REMINDER: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::Sms, Channel::Zns, Channel::InApp, Channel::MobilePush],
    NotificationTemplate::new(
        "bookings.reminder",
        "Reminder: {service} at {time}",
        "Your booking for {service} starts at {time}. To cancel or move it, open your booking.",
        "Reminder: {service} at {time}",
    ),
)
.sample(r#"{"service": "Haircut", "time": "09:00 23/11/2026", "link": "https://shop.example.com/me/bookings"}"#);

pub(crate) fn declare(notifier: &dyn Notifier) -> Result<(), Error> {
    notifier.declare(REMINDER)
}

pub(crate) fn registrations(service: &Arc<BookingsService>) -> Vec<JobRegistration> {
    vec![JobRegistration::new(SEND_REMINDERS, Arc::new(SendReminders(service.clone())))]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    vec![Schedule::new(SEND_REMINDERS, SEND_REMINDERS, StdDuration::from_secs(300))]
}

/// Mốc nhắc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Day,
    TwoHours,
}

impl Mark {
    fn label(self) -> &'static str {
        match self {
            Mark::Day => "24h",
            Mark::TwoHours => "2h",
        }
    }
}

/// Mốc cần nhắc của lịch `row` lúc này, nếu có. Lịch đặt trong vòng 24 giờ chỉ nhận lần 2 giờ.
fn due(row: &Booking, at: Timestamp) -> Option<Mark> {
    let left = row.starts_at.since(at);
    if left <= Duration::ZERO {
        return None;
    }
    if left <= Duration::from_hours(2) {
        return row.reminded_2h_at.is_none().then_some(Mark::TwoHours);
    }
    let booked_early = row.starts_at.since(row.created_at) > Duration::from_hours(24);
    (left <= Duration::from_hours(24) && booked_early && row.reminded_24h_at.is_none())
        .then_some(Mark::Day)
}

fn recipient(row: &Booking) -> Option<Recipient> {
    if let Some(user) = row.customer_user_id {
        return Some(Recipient::User(user));
    }
    if let Some(phone) = &row.customer_phone {
        return Some(Recipient::Phone(phone.clone()));
    }
    row.customer_email.clone().map(Recipient::Email)
}

impl BookingsService {
    /// Gửi nhắc tới hạn cho mọi lịch đã xác nhận trong `database`, đọc theo lượt [`PAGE`] lịch.
    pub(crate) async fn send_due_reminders(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        if self.notifier.is_none() {
            return Ok(0);
        }
        let at = now();
        let mut sent = 0;
        let mut after: Option<(Timestamp, Uuid)> = None;
        // Việc nền quét mọi khách của database; mỗi lịch sau đó xử lý qua `TenantContext` của đúng khách. Đọc bản vừa
        // commit (`read_latest`): danh sách này dẫn tới lệnh ghi.
        let read = database.read_latest();
        loop {
            // Chỉ lịch còn mốc chưa nhắc: chưa nhắc 2 giờ, và (đã vào 2 giờ cuối hay chưa nhắc 24 giờ). Lịch đã nhắc
            // không chiếm chỗ của lượt đọc. Sắp theo (giờ bắt đầu, id) và đọc tiếp sau dòng cuối (keyset, index
            // `bookings_bookings_start_sweep_idx`) tới hết: trước đây một lượt 500 dòng không sắp, không bỏ lịch đã
            // nhắc, nên quá 500 lịch trong 24 giờ thì phần sau không bao giờ tới lượt.
            let pending = Cond::any()
                .with(booking::Model::STARTS_AT.lte(at + Duration::from_hours(2)))
                .with(booking::Model::REMINDED_24H_AT.is_null());
            let mut select = read
                .find::<Booking>()
                .filter(booking::Model::STATUS.eq(CONFIRMED.to_owned()))
                .filter(booking::Model::STARTS_AT.gt(at))
                .filter(booking::Model::STARTS_AT.lte(at + Duration::from_hours(24)))
                .filter(booking::Model::REMINDED_2H_AT.is_null())
                .filter(pending);
            if let Some((start, id)) = after {
                select = select.filter(
                    Cond::any().with(booking::Model::STARTS_AT.gt(start)).with(
                        Cond::all()
                            .with(booking::Model::STARTS_AT.eq(start))
                            .with(booking::Model::ID.gt(id)),
                    ),
                );
            }
            let page: Vec<(TenantKey, Uuid, Timestamp)> = select
                .order_asc(booking::Model::STARTS_AT)
                .order_asc(booking::Model::ID)
                .limit(PAGE)
                .select((booking::Model::TENANT_ID, booking::Model::ID, booking::Model::STARTS_AT))
                .all()
                .await?;
            let full = u64::try_from(page.len()).is_ok_and(|read| read == PAGE);
            after = page.last().map(|(_, id, start)| (*start, *id));
            for (tenant, id, _) in page {
                let tenant = self
                    .tenants
                    .open_other_tenant(
                        TenantId::from_uuid(tenant.as_uuid()),
                        &crate::cross_tenant::SEND_REMINDERS,
                    )
                    .await?;
                match self.remind(&tenant, id).await {
                    Ok(true) => sent += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(booking_id = %id, error = %error, "cannot send a booking reminder")
                    }
                }
            }
            if !full {
                return Ok(sent);
            }
        }
    }

    /// Nhắc lịch `id` nếu tới mốc và chưa nhắc.
    pub(crate) async fn remind(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let Some(notifier) = &self.notifier else {
            return Ok(false);
        };
        // `read_latest`: mốc nhắc, giờ bắt đầu và trạng thái quyết định có gửi không — bản sao trễ có thể còn giờ cũ
        // hay lịch đã huỷ.
        let read = tenant.db().read_latest();
        let Some(row) = read.find::<Booking>().filter(booking::Model::ID.eq(id)).one().await?
        else {
            return Ok(false);
        };
        // Lịch huỷ / đổi trạng thái sau lượt quét thì thôi: chỉ lịch đã xác nhận mới được nhắc.
        if row.status != CONFIRMED {
            return Ok(false);
        }
        let at = now();
        let (Some(mark), Some(recipient)) = (due(&row, at), recipient(&row)) else {
            return Ok(false);
        };
        let name = read
            .find::<service::Model>()
            .filter(service::Model::ID.eq(row.service_id))
            .one()
            .await?
            .map(|found| found.name)
            .unwrap_or_default();
        let zone = self.settings.timezone(tenant, OrgId::from_uuid(row.org_id)).await?;
        let local = row.starts_at.to_local(&zone);
        let time = format!("{} {}", local.time().to_hm(), local.date().format("%d/%m/%Y"));
        let path = if row.customer_user_id.is_some() {
            format!("/api/v1/bookings/me/bookings/{id}/calendar.ics")
        } else {
            format!("/api/v1/bookings/bookings/{id}/calendar.ics")
        };
        // Khoá theo giờ bắt đầu: đổi giờ thì nhắc lại theo giờ mới.
        let dedupe =
            format!("bookings.reminder:{id}:{}:{}", mark.label(), row.starts_at.as_unix_seconds());
        let mut notification = Notification::new(
            REMINDER.key(),
            recipient,
            json!({"service": name, "time": time}),
            dedupe,
        )
        .link(path);
        if let Some(locale) = &row.locale {
            notification = notification.locale(locale.clone());
        }
        let column = match mark {
            Mark::Day => booking::Model::REMINDED_24H_AT,
            Mark::TwoHours => booking::Model::REMINDED_2H_AT,
        };
        // Giành mốc nhắc bằng câu UPDATE có điều kiện TRƯỚC khi gửi: hai job chạy cùng lúc thì chỉ một
        // bên được 1 dòng. Gửi lỗi thì trả mốc lại để lần sau gửi tiếp (khoá chống trùng của
        // `notifications` chặn tin thứ hai nếu lần trước thật ra đã ghi).
        let claimed = mark_at(tenant, id, column, Some(at), None).await?;
        if claimed == 0 {
            return Ok(false);
        }
        if let Err(error) = notifier.notify(tenant.id(), notification).await {
            mark_at(tenant, id, column, None, Some(at)).await?;
            return Err(error);
        }
        Ok(true)
    }
}

/// Ghi mốc nhắc `column` của lịch `id` thành `value`, chỉ khi mốc đang là `only_if` (`None`: chưa nhắc). Trả số dòng
/// đã ghi (0 / 1).
async fn mark_at(
    tenant: &TenantContext,
    id: Uuid,
    column: Col<Booking, Option<Timestamp>>,
    value: Option<Timestamp>,
    only_if: Option<Timestamp>,
) -> Result<u64, Error> {
    let transaction = tenant.db().begin_write().await?;
    let current = match only_if {
        Some(claimed) => column.eq(Some(claimed)),
        None => column.is_null(),
    };
    // Chỉ lịch còn xác nhận: lịch huỷ giữa lúc đọc và lúc giành mốc không được nhắc.
    let current = Cond::all().with(current).with(booking::Model::STATUS.eq(CONFIRMED.to_owned()));
    let written = transaction
        .update::<Booking>()
        .set(column, value)
        .filter(booking::Model::ID.eq(id))
        .filter(current)
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(written)
}

struct SendReminders(Arc<BookingsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SendReminders {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::SEND_REMINDERS)?;
        self.0.send_due_reminders(&sweep).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(starts_in_hours: i64, booked_hours_before: i64) -> Booking {
        let at = Timestamp::now();
        let starts_at = at + Duration::from_hours(starts_in_hours);
        Booking {
            id: Uuid::nil(),
            tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::nil())),
            org_id: Uuid::nil(),
            service_id: Uuid::nil(),
            resource_id: Uuid::nil(),
            session_id: None,
            seats: 1,
            starts_at,
            ends_at: starts_at + Duration::from_hours(1),
            status: CONFIRMED.to_owned(),
            customer_user_id: None,
            customer_name: "A".to_owned(),
            customer_phone: Some("+84912345678".to_owned()),
            customer_email: None,
            note: String::new(),
            locale: None,
            price_minor: 0,
            currency: "VND".to_owned(),
            deposit_minor: 0,
            deposit_status: "none".to_owned(),
            refund_minor: 0,
            payment_id: None,
            hold_expires_at: None,
            reminded_24h_at: None,
            reminded_2h_at: None,
            cancelled_at: None,
            cancel_reason: None,
            created_by: None,
            created_at: starts_at - Duration::from_hours(booked_hours_before),
            updated_at: at,
        }
    }

    #[test]
    fn moc_nhac_dung_luc() {
        let at = Timestamp::now();
        assert_eq!(due(&row(30, 72), at), None);
        assert_eq!(due(&row(20, 72), at), Some(Mark::Day));
        // Đặt trong vòng 24 giờ: bỏ lần 24 giờ.
        assert_eq!(due(&row(20, 21), at), None);
        assert_eq!(due(&row(1, 72), at), Some(Mark::TwoHours));
        let mut done = row(1, 72);
        done.reminded_2h_at = Some(at);
        assert_eq!(due(&done, at), None);
        assert_eq!(due(&row(-1, 72), at), None);
    }
}
