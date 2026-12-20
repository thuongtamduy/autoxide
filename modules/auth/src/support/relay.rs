//! Chuyển event hỗ trợ từ outbox khách nền tảng sang outbox khách được vào.
//!
//! Vì sao: database của khách có thể khác database nền tảng, nên không ghi được event ở khách đích trong CÙNG
//! transaction với việc chính. Ghi thẳng sau khi commit thì lỗi lúc đó làm khách mất event (lần cấp đã có, khách không
//! thấy trong audit). Ở đây việc chính ghi event vào outbox khách nền tảng trong transaction của nó; bộ chuyển này nhận
//! event đó (dispatcher giao ít nhất một lần, lỗi thì thử lại) rồi ghi bản cho khách đích. Hệ quả: khách có thể nhận
//! trùng một event khi bộ chuyển bị cắt giữa chừng, không bao giờ mất.

use std::sync::Arc;

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Change, Delivered, Event, EventHandler, Outbox, Subscription};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::tenancy::TenantDirectory;

use crate::events::{self, SupportGrantSnapshot};

/// Nhận event hỗ trợ ở khách nền tảng, ghi bản cho khách đích.
pub(crate) struct SupportRelay {
    pub tenants: TenantDirectory,
    pub outbox: Outbox,
}

#[autoxide_kernel::async_trait]
impl EventHandler for SupportRelay {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let platform = self.tenants.platform_tenant(&crate::cross_tenant::PLATFORM)?;
        // Chỉ event ở khách nền tảng; bản đã chuyển sang khách đích (cùng tên) không chuyển nữa.
        if event.tenant.id() != platform.id() {
            return Ok(());
        }
        let change: Change<SupportGrantSnapshot> =
            serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
        let Some(after) = change.after.clone() else { return Ok(()) };
        // Lần cấp giữ kín lúc xảy ra việc: khách không nhận (kể cả khi sau này gỡ cờ — gỡ cờ có event riêng).
        if after.withhold_notice || after.tenant_id == platform.id().as_uuid() {
            return Ok(());
        }
        let target = match self
            .tenants
            .open_other_tenant(TenantId::from_uuid(after.tenant_id), &crate::cross_tenant::SUPPORT)
            .await
        {
            Ok(target) => target,
            // Khách đã bị xoá: không còn ai nhận.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let transaction = target.db().begin_write().await?;
        let (actor, subject) = (event.actor, event.subject.clone());
        let outbox = &self.outbox;
        match event.name.as_str() {
            events::SupportAccessGranted::NAME => {
                let event = events::SupportAccessGranted(change);
                outbox.record(&transaction, &target, actor, subject, &event).await?;
            }
            // Gỡ cờ giữ kín: với khách, đây là lần đầu thấy lần cấp.
            events::SupportAccessDisclosed::NAME => {
                let event = events::SupportAccessGranted(Change::created(after));
                outbox.record(&transaction, &target, actor, subject, &event).await?;
            }
            events::SupportAccessStarted::NAME => {
                let event = events::SupportAccessStarted(change);
                outbox.record(&transaction, &target, actor, subject, &event).await?;
            }
            events::SupportAccessRevoked::NAME => {
                let event = events::SupportAccessRevoked(change);
                outbox.record(&transaction, &target, actor, subject, &event).await?;
            }
            events::SupportAccessExpired::NAME => {
                let event = events::SupportAccessExpired(change);
                outbox.record(&transaction, &target, actor, subject, &event).await?;
            }
            _ => return Ok(()),
        }
        transaction.commit().await?;
        Ok(())
    }
}

/// Các event bộ chuyển nghe.
pub(crate) fn subscriptions(tenants: TenantDirectory, outbox: Outbox) -> Vec<Subscription> {
    let relay = Arc::new(SupportRelay { tenants, outbox });
    [
        events::SupportAccessGranted::NAME,
        events::SupportAccessDisclosed::NAME,
        events::SupportAccessStarted::NAME,
        events::SupportAccessRevoked::NAME,
        events::SupportAccessExpired::NAME,
    ]
    .into_iter()
    .map(|name| Subscription::new(name, relay.clone()))
    .collect()
}
