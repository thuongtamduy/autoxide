//! Giới hạn số tin / thư quảng cáo tới một người nhận trong 24 giờ, dùng chung cho mọi module gửi quảng cáo
//! ([`MarketingLimits`]).
//!
//! Căn cứ: NĐ 91/2020/NĐ-CP Điều 13 khoản 5 — mỗi người quảng cáo gửi tối đa 03 tin nhắn tới một số điện thoại,
//! 03 thư điện tử tới một địa chỉ thư điện tử trong 24 giờ, trừ khi đã thoả thuận khác với người nhận. Con số là dữ
//! liệu có ngày hiệu lực (`max_marketing_per_day` trong quy tắc `notifications.send_windows`), không viết cứng.
//! "Người quảng cáo" ở đây là khách (một tenant): tin của `notifications` và thư của `newsletter` cộng chung.
//!
//! Đếm theo 24 giờ trượt: một chỗ trống mở lại đúng 24 giờ sau tin cũ nhất trong cửa sổ. Đếm-rồi-chèn chạy trong một
//! transaction ghi có khoá theo tên (`lock_key`, Postgres advisory lock; SQLite đã tuần tự hoá mọi transaction ghi)
//! nên hai worker gửi cùng lúc tới một địa chỉ không vượt trần.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::phone::PhoneNumber;
use serde_json::Value;
use uuid::Uuid;

use crate::api::MarketingAllowance;
use crate::service::ComplianceService;

/// Quy tắc mang giới hạn (cùng quy tắc khung giờ của `notifications`).
const SEND_WINDOWS: &str = "notifications.send_windows";
/// Độ dài cửa sổ đếm.
const WINDOW_HOURS: i64 = 24;
/// Dòng sổ giữ chừng này giờ rồi job dọn xoá (dư một cửa sổ cho đồng hồ lệch, job chạy trễ).
pub(crate) const KEEP_HOURS: i64 = 48;

/// Một tin quảng cáo đã đếm.
pub(crate) mod record {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_marketing_sends", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `email`, `sms`…
        pub channel: String,
        /// `SecretKey::email_key` / `phone_key` của địa chỉ — không lưu địa chỉ.
        pub address_key: String,
        /// Khoá chống đếm trùng của bên gửi (vd `notifications:<id tin>`).
        pub reference: String,
        pub sent_at: Timestamp,
    }
}

use record::Model as Sent;

/// Giới hạn của `channel` trong thân quy tắc: số dương; `null`, thiếu hay số âm = không giới hạn.
pub(crate) fn limit_of(body: &Value, channel: &str) -> Option<u64> {
    body.get("max_marketing_per_day")?.get(channel)?.as_u64()
}

impl ComplianceService {
    /// Khoá của địa chỉ: email so không phân biệt hoa thường; số điện thoại theo dạng E.164.
    async fn address_key(
        &self,
        tenant: &TenantContext,
        channel: &str,
        address: &str,
    ) -> Result<String, Error> {
        if channel == "email" {
            return self.secret.email_key(tenant.id(), address).await;
        }
        let Some(phone) = PhoneNumber::parse(address, "") else {
            return Err(Error::bad_request(
                "compliance.marketing_address_invalid",
                "The recipient of an advertising message must be an email address or an E.164 phone number.",
            ));
        };
        self.secret.phone_key(tenant.id(), &phone).await
    }

    pub(crate) async fn reserve_marketing(
        &self,
        tenant: &TenantContext,
        channel: &str,
        address: &str,
        reference: &str,
        at: Timestamp,
    ) -> Result<MarketingAllowance, Error> {
        let limit = self
            .rule_for(tenant, SEND_WINDOWS, at)
            .await?
            .and_then(|rule| serde_json::from_str::<Value>(&rule.body).ok())
            .and_then(|body| limit_of(&body, channel));
        let Some(limit) = limit else {
            return Ok(MarketingAllowance::Allowed);
        };
        let key = self.address_key(tenant, channel, address).await?;
        let since = at - Duration::from_hours(WINDOW_HOURS);
        let write = tenant.db().begin_write().await?;
        // Khoá theo (khách, kênh, địa chỉ) tới hết transaction: đếm rồi chèn không bị chen.
        write
            .lock_key(&format!("compliance.marketing:{}:{channel}:{key}", tenant.id().as_uuid()))
            .await?;
        let seen =
            write.find::<Sent>().filter(Sent::REFERENCE.eq(reference.to_owned())).one().await?;
        // Lần giữ chỗ cũ không còn chiếm chỗ của lần gửi này — đã ra khỏi cửa sổ (job thử lại trễ hơn 24 giờ), hay giữ
        // cho kênh / địa chỉ khác (thử lại với địa chỉ mới): đếm lại cho địa chỉ này như tin mới.
        let same_address = |seen: &Sent| seen.channel == channel && seen.address_key == key;
        let stale = seen
            .as_ref()
            .filter(|seen| seen.sent_at <= since || !same_address(seen))
            .map(|seen| seen.id);
        if let Some(seen) = seen.filter(|seen| seen.sent_at > since && same_address(seen)) {
            // Job thử lại cùng khoá: không đếm thêm, nhưng dời mốc tới lần gửi thật (`at` muộn hơn lần giữ chỗ đầu)
            // — không thì chỗ trống mở lại sớm hơn 24 giờ tính từ lúc tin thật sự đi. Chỉ dời về sau: chặt hơn.
            if at > seen.sent_at {
                write
                    .update::<Sent>()
                    .set(Sent::SENT_AT, at)
                    .filter(Sent::ID.eq(seen.id))
                    .exec()
                    .await?;
            }
            write.commit().await?;
            return Ok(MarketingAllowance::Allowed);
        }
        let recent: Vec<(Timestamp,)> = write
            .find::<Sent>()
            .filter(Sent::CHANNEL.eq(channel.to_owned()))
            .filter(Sent::ADDRESS_KEY.eq(key.clone()))
            .filter(Sent::SENT_AT.gt(since))
            .order_asc(Sent::SENT_AT)
            .select((Sent::SENT_AT,))
            .all()
            .await?;
        let count = u64::try_from(recent.len()).unwrap_or(u64::MAX);
        if count >= limit {
            write.commit().await?;
            // Chỗ trống mở lại khi tin thứ (count − limit + 1) tính từ cũ nhất ra khỏi cửa sổ.
            let index = usize::try_from(count - limit).unwrap_or(0);
            let oldest = recent.get(index).map_or(at, |(sent_at,)| *sent_at);
            return Ok(MarketingAllowance::LimitReached {
                retry_at: oldest + Duration::from_hours(WINDOW_HOURS),
            });
        }
        if let Some(id) = stale {
            // Giữ dòng cũ (khoá `reference` duy nhất), chuyển sang kênh / địa chỉ và mốc của lần gửi này.
            write
                .update::<Sent>()
                .set(Sent::CHANNEL, channel.to_owned())
                .set(Sent::ADDRESS_KEY, key)
                .set(Sent::SENT_AT, at)
                .filter(Sent::ID.eq(id))
                .exec()
                .await?;
            write.commit().await?;
            return Ok(MarketingAllowance::Allowed);
        }
        write
            .insert(Sent {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                channel: channel.to_owned(),
                address_key: key,
                reference: reference.to_owned(),
                sent_at: at,
            })
            .exec()
            .await?;
        write.commit().await?;
        Ok(MarketingAllowance::Allowed)
    }

    pub(crate) async fn release_marketing(
        &self,
        tenant: &TenantContext,
        reference: &str,
    ) -> Result<(), Error> {
        let write = tenant.db().begin_write().await?;
        write.delete::<Sent>().filter(Sent::REFERENCE.eq(reference.to_owned())).exec().await?;
        write.commit().await
    }
}

#[cfg(test)]
mod tests {
    use super::limit_of;
    use serde_json::json;

    #[test]
    fn doc_gioi_han_theo_kenh() {
        let body = json!({"max_marketing_per_day": {"sms": 3, "email": null}});
        assert_eq!(limit_of(&body, "sms"), Some(3));
        assert_eq!(limit_of(&body, "email"), None);
        assert_eq!(limit_of(&body, "zns"), None);
        assert_eq!(limit_of(&json!({}), "sms"), None);
    }
}
