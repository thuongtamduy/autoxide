//! Trần số thiết bị nhận push của một người: mỗi người tối đa [`MAX_DEVICES`] đăng ký web push và [`MAX_DEVICES`] token
//! thiết bị di động. Đăng ký thứ `MAX_DEVICES + 1` gỡ cái lâu không dùng nhất, trong cùng transaction với lần đăng ký.
//!
//! Vì sao: endpoint web push do người dùng gửi lên (URL trên dịch vụ đẩy được phép, đường dẫn tuỳ ý) — không trần thì một người đăng ký
//! hàng nghìn URL và mỗi tin máy chủ gọi tới chúng; và job gửi chỉ đọc một số dòng có hạn, quá số đó thì có thiết bị
//! lặng lẽ không nhận. Có trần thì job gửi đọc hết.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::Channel;
use crate::entity::{DeviceToken, PushSubscription};
use crate::events;
use crate::service::NotificationsService;

/// Số đăng ký web push (và, riêng, số token thiết bị di động) tối đa của một người.
pub(crate) const MAX_DEVICES: u64 = 10;

/// Lý do trong event `notifications.push_subscription_removed` khi đăng ký bị gỡ vì vượt trần.
const REPLACED: &str = "limit";

/// ID của các dòng phải gỡ để `user` còn tối đa [`MAX_DEVICES`] dòng: giữ `keep` (vừa đăng ký), rồi dòng dùng (hay tạo)
/// gần nhất. Sắp trong Rust, không trong SQL: cột `last_used_at` có thể NULL và hai database xếp NULL khác nhau.
///
/// `usable == false` (web push trên dịch vụ đẩy không còn được phép): gỡ trước mọi dòng dùng được — dòng không gửi được
/// không chiếm chỗ của thiết bị thật.
fn excess(rows: Vec<(Uuid, Timestamp, bool)>, keep: Uuid) -> Vec<Uuid> {
    let mut rows = rows;
    rows.sort_by(|a, b| {
        (b.0 == keep)
            .cmp(&(a.0 == keep))
            .then(b.2.cmp(&a.2))
            .then(b.1.cmp(&a.1))
            .then(b.0.cmp(&a.0))
    });
    rows.into_iter()
        .skip(usize::try_from(MAX_DEVICES).unwrap_or(usize::MAX))
        .map(|(id, _, _)| id)
        .collect()
}

impl NotificationsService {
    /// Khoá các đăng ký web push của `user` (lệnh ghi không đổi gì) — gọi đầu transaction đăng ký, TRƯỚC khi thêm dòng.
    /// Hai lần đăng ký cùng lúc của một người thì lần sau chờ lần trước commit, rồi mới đọc để gỡ phần vượt trần: không
    /// vượt trần (Postgres READ COMMITTED; SQLite đã chỉ một bên ghi một lúc). Người chưa có dòng nào thì không có gì để
    /// khoá, nhưng hai lần đăng ký đầu không thể vượt trần. Hiếm: hai người đăng ký chéo endpoint của nhau cùng lúc
    /// (một trình duyệt dùng chung đổi chủ) thì Postgres có thể báo deadlock và huỷ một bên (5xx, client gửi lại).
    pub(crate) async fn lock_push_subscriptions(
        &self,
        transaction: &TenantTx,
        user: Uuid,
    ) -> Result<(), Error> {
        transaction
            .update::<PushSubscription>()
            .set(PushSubscription::USER_ID, user)
            .filter(PushSubscription::USER_ID.eq(user))
            .exec()
            .await?;
        Ok(())
    }

    /// Như [`lock_push_subscriptions`](Self::lock_push_subscriptions), cho token thiết bị di động.
    pub(crate) async fn lock_device_tokens(
        &self,
        transaction: &TenantTx,
        user: Uuid,
    ) -> Result<(), Error> {
        transaction
            .update::<DeviceToken>()
            .set(DeviceToken::USER_ID, user)
            .filter(DeviceToken::USER_ID.eq(user))
            .exec()
            .await?;
        Ok(())
    }

    /// Gỡ đăng ký web push vượt trần của `user` (trừ `keep`), mỗi dòng một event `push_subscription_removed`.
    pub(crate) async fn trim_push_subscriptions(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        user: Uuid,
        keep: Uuid,
    ) -> Result<(), Error> {
        let rows = transaction
            .find::<PushSubscription>()
            .filter(PushSubscription::USER_ID.eq(user))
            .all()
            .await?;
        let hosts = &self.config.push_hosts;
        let rows = rows.into_iter().map(|row| {
            let usable = crate::me::allowed_push_endpoint(&row.endpoint, hosts).is_some();
            (row.id, row.last_used_at.unwrap_or(row.created_at), usable)
        });
        for id in excess(rows.collect(), keep) {
            transaction
                .delete::<PushSubscription>()
                .filter(PushSubscription::ID.eq(id))
                .exec()
                .await?;
            let event = events::PushSubscriptionRemoved {
                id,
                user_id: user,
                channel: Channel::WebPush.as_str().to_owned(),
                reason: REPLACED.to_owned(),
            };
            let subject = Some(format!("notifications.push_subscription:{id}"));
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }

    /// Gỡ token thiết bị di động vượt trần của `user` (trừ `keep`), mỗi dòng một event `push_subscription_removed`.
    pub(crate) async fn trim_device_tokens(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        user: Uuid,
        keep: Uuid,
    ) -> Result<(), Error> {
        let rows =
            transaction.find::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user)).all().await?;
        let rows =
            rows.into_iter().map(|row| (row.id, row.last_used_at.unwrap_or(row.created_at), true));
        for id in excess(rows.collect(), keep) {
            transaction.delete::<DeviceToken>().filter(DeviceToken::ID.eq(id)).exec().await?;
            let event = events::PushSubscriptionRemoved {
                id,
                user_id: user,
                channel: Channel::MobilePush.as_str().to_owned(),
                reason: REPLACED.to_owned(),
            };
            let subject = Some(format!("notifications.device_token:{id}"));
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giu_dong_vua_dang_ky_va_dong_dung_gan_nhat() {
        let at = |seconds: i64| Timestamp::from_unix_seconds(seconds).unwrap();
        let mut rows: Vec<(Uuid, Timestamp, bool)> = (1..=12u128)
            .map(|n| (Uuid::from_u128(n), at(i64::try_from(n).unwrap() * 10), true))
            .collect();
        // Dòng vừa đăng ký có thời điểm cũ nhất (đăng ký lại một trình duyệt cũ): vẫn giữ.
        rows.push((Uuid::from_u128(99), at(0), true));
        let gone = excess(rows.clone(), Uuid::from_u128(99));
        assert_eq!(gone, [3, 2, 1].map(Uuid::from_u128));
        // Dòng dùng gần nhất nhưng trên dịch vụ không còn được phép: gỡ trước.
        rows[11].2 = false;
        let gone = excess(rows, Uuid::from_u128(99));
        assert_eq!(gone, [2, 1, 12].map(Uuid::from_u128));
    }
}
