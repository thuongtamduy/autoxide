//! Máy chủ SMTP riêng của khách hỏng liên tục: event `mail.smtp_failing`, để quản trị viên của khách biết mà sửa trước khi
//! thư hết hạn thử lại (vài ngày). Module `notifications` báo họ bằng kênh khác email: thư đi đúng máy chủ đang hỏng.
//!
//! "Hỏng liên tục" = một thư đã lỗi tới lần thử thứ [`FAILING_ATTEMPT`] vì chính máy chủ (không kết nối được, từ chối đăng
//! nhập hay người gửi…, `transport::Failed::server`; câu trả lời về một người nhận thì không tính) mà trong
//! [`QUIET_MINUTES`] phút qua không thư nào của khách gửi được. Dựa vào số lần thử của job và nhật ký thư nên không thêm lần
//! ghi nào ở đường gửi thành công. Mỗi khách mỗi loại lỗi một event trong [`TELL_EVERY`]. Máy chủ SMTP chung của người vận
//! hành không báo ở đây: khách không sửa được, và người vận hành có `autoxide doctor`, số đo.

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use serde::Serialize;

use crate::messages::MessageLog;

/// Mã lỗi khi máy chủ SMTP của khách không dùng được (`sender::smtp_unreachable`).
pub(crate) const UNREACHABLE: &str = "mail.smtp_unreachable";

/// Lần thử của job `mail.send` mà lỗi máy chủ được coi là hỏng liên tục: theo backoff của kernel (2, 4, 8… giây) thư đã
/// chờ khoảng 9–17 phút.
pub(crate) const FAILING_ATTEMPT: i32 = 10;

/// Có thư gửi được trong ngần này phút thì máy chủ không hỏng hẳn.
const QUIET_MINUTES: i64 = 15;

/// Mỗi khách mỗi loại lỗi báo tối đa một lần trong khoảng này.
const TELL_EVERY: Duration = Duration::from_secs(24 * 3600);

pub(crate) const SMTP_FAILING: EventInfo = EventInfo::of::<SmtpFailing>(
    "The tenant's own SMTP server (`mail.connection.smtp.url`) keeps failing, so its mail waits and is lost after a few \
     days, or fails at once when no sender is set (`reason`). At most once a day for each `reason`.",
)
.about_tenant();

/// Payload of `mail.smtp_failing`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SmtpFailing {
    /// `mail.smtp_unreachable` (no connection, or the server refuses the login or the sender) or `mail.sender_missing`
    /// (`mail.connection.smtp.from` is not set).
    reason: &'static str,
    /// What went wrong, without any address, login or password.
    error: String,
}

impl Event for SmtpFailing {
    const NAME: &'static str = "mail.smtp_failing";
}

/// Bộ báo của job gửi thư.
pub(crate) struct Outages {
    outbox: Outbox,
    messages: Arc<MessageLog>,
    told: Throttle,
}

impl Outages {
    pub(crate) fn new(outbox: Outbox, messages: Arc<MessageLog>) -> Result<Self, Error> {
        Ok(Outages { outbox, messages, told: Throttle::new("mail", 1, TELL_EVERY)? })
    }

    /// Lần thử thứ `attempt` của một thư thường vừa lỗi vì máy chủ SMTP riêng của `tenant` (`error`: câu chung). Lỗi của
    /// chính việc báo chỉ ghi log: không đổi kết quả của job gửi thư.
    pub(crate) async fn failed(&self, tenant: &TenantContext, attempt: i32, error: &str) {
        if attempt < FAILING_ATTEMPT {
            return;
        }
        let since = Timestamp::now() - Span::from_mins(QUIET_MINUTES);
        match self.messages.any_sent_since(tenant, since).await {
            Ok(true) => {}
            Ok(false) => self.tell(tenant, UNREACHABLE, error).await,
            Err(failure) => {
                tracing::warn!(tenant_id = %tenant.id(), error = %failure, "cannot tell whether the tenant's SMTP server still sends");
            }
        }
    }

    /// Ghi event với lý do `reason`, trừ khi đã ghi trong [`TELL_EVERY`]. Lỗi chỉ ghi log.
    pub(crate) async fn tell(&self, tenant: &TenantContext, reason: &'static str, error: &str) {
        if let Err(failure) = self.record(tenant, reason, error).await {
            tracing::warn!(tenant_id = %tenant.id(), error = %failure, "event `mail.smtp_failing` not recorded");
        }
    }

    async fn record(
        &self,
        tenant: &TenantContext,
        reason: &'static str,
        error: &str,
    ) -> Result<(), Error> {
        let key = format!("smtp_failing:{reason}");
        // Lấy suất bằng một câu nguyên tử: nhiều worker cùng lỗi chỉ một bên ghi event.
        if self.told.take(tenant, &key, 1).await?.granted == 0 {
            return Ok(());
        }
        let recorded = async {
            let transaction = tenant.db().begin_write().await?;
            let event = SmtpFailing { reason, error: error.to_owned() };
            self.outbox.record(&transaction, tenant, Actor::system(), None, &event).await?;
            transaction.commit().await
        }
        .await;
        if recorded.is_err() {
            // Chưa ghi được: trả suất để lần lỗi sau báo.
            self.told.clear(tenant, &key).await?;
        }
        recorded?;
        tracing::warn!(tenant_id = %tenant.id(), reason, "the tenant's own SMTP server keeps failing");
        metrics::counter!("mail_tenant_smtp_failing_total").increment(1);
        Ok(())
    }
}
