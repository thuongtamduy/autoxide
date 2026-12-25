//! Sức khoẻ của endpoint: máy chủ tự tạm dừng endpoint khi không nên gửi tiếp.
//!
//! - Chủ của endpoint nhánh không còn được nhận event của nó (`scope`, lúc phát event).
//! - Endpoint hỏng liên tục: lần gửi hỏng hẳn đầu tiên từ lần thành công gần nhất ghi vào `failing_since`; một lần
//!   thành công xoá nó (cùng transaction ghi kết quả lần gửi). Lần gửi hỏng hẳn khi `failing_since` đã cũ hơn số
//!   ngày của cài đặt khách [`PAUSE_AFTER`] (mặc định [`DEFAULT_PAUSE_AFTER_DAYS`]; kiểm lại ngay trong câu `UPDATE`)
//!   thì endpoint tạm dừng (`delivery_failing`), như Svix / Stripe: không gửi mãi vào một địa chỉ đã chết, người quản
//!   lý được báo qua event `webhooks.endpoint_paused`, bật lại rồi gửi lại các lần hỏng (`POST /{id}/recover`).
//! - Báo sớm, trước khi tắt nhiều ngày: event `webhooks.endpoint_failing` ghi một lần mỗi chuỗi hỏng, lúc nào tới trước:
//!   lần thử lỗi liên tiếp thứ [`FAILING_AFTER`] (cùng transaction ghi kết quả lần thử, `load::failed`), hay lần gửi hỏng
//!   hẳn đầu tiên (địa chỉ trong mạng riêng hỏng ngay, không có lần thử nào). Hai lối loại trừ nhau dưới khoá dòng
//!   endpoint: lối thứ nhất chỉ báo khi `failing_since` còn trống, lối thứ hai chỉ khi `failures` chưa tới ngưỡng.

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::entity::EndpointRow;
use crate::events::{EndpointFailing, FailingEndpoint};
use crate::service::{Endpoint, origin, snapshot};

/// Lý do tạm dừng: không lần gửi nào thành công suốt [`PAUSE_AFTER`] ngày kể từ một lần hỏng hẳn.
pub(crate) const DELIVERY_FAILING: &str = "delivery_failing";

/// Lý do tạm dừng: bên nhận trả 410 Gone — địa chỉ đã bỏ hẳn.
pub(crate) const ENDPOINT_GONE: &str = "endpoint_gone";

/// Lý do tạm dừng: địa chỉ `http://` mà máy chủ không còn cho phép (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP` tắt sau khi lưu).
pub(crate) const INSECURE_URL: &str = "insecure_url";

/// Hỏng liên tục ngần này ngày thì endpoint tạm dừng (như Svix), khi khách không đặt [`PAUSE_AFTER`].
pub(crate) const DEFAULT_PAUSE_AFTER_DAYS: i64 = 5;

/// Lần thử lỗi liên tiếp (của mọi lần gửi tới endpoint) thứ ngần này là "bắt đầu hỏng": theo backoff của `load` và của
/// job queue thì khoảng 10–20 phút không câu trả lời 2xx nào — bên nhận khởi động lại không tới ngưỡng.
pub(crate) const FAILING_AFTER: i32 = 10;

/// Khoảng ngày khách được chọn.
const PAUSE_AFTER_RANGE: std::ops::RangeInclusive<i64> = 1..=90;

/// Cài đặt khách: số ngày hỏng liên tục trước khi endpoint tạm dừng.
pub(crate) const PAUSE_AFTER: TenantSetting = TenantSetting::new(
    "webhooks.pause_after_days",
    "After how many days a webhook endpoint is turned off when no delivery to it succeeds (counted from the \
     first delivery that failed for good): a whole number from 1 to 90. Default 5.",
)
.checked(check_days);

fn check_days(raw: &str) -> Result<(), FieldError> {
    parse_days(raw).map(|_| ())
}

fn parse_days(raw: &str) -> Result<i64, FieldError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|days| PAUSE_AFTER_RANGE.contains(days))
        .ok_or_else(|| FieldError::new("value", "range", "must be a whole number from 1 to 90"))
}

/// Số ngày tạm dừng của khách `tenant` (mặc định khi chưa đặt).
async fn pause_after_days(
    settings: &dyn TenantSettings,
    tenant: &TenantContext,
) -> Result<i64, Error> {
    Ok(parsed_setting(settings, tenant, &PAUSE_AFTER, parse_days)
        .await?
        .unwrap_or(DEFAULT_PAUSE_AFTER_DAYS))
}

/// Máy chủ tắt `endpoint` vì `reason`, cùng transaction với event `webhooks.endpoint_paused`. Chỉ khi endpoint chưa
/// đổi từ lúc đọc (`false`: người vừa sửa / bật lại / tắt — không ghi đè việc của họ).
pub(crate) async fn pause(
    outbox: &Outbox,
    tenant: &TenantContext,
    endpoint: &Endpoint,
    reason: &'static str,
) -> Result<bool, Error> {
    pause_if(outbox, tenant, endpoint, reason, None).await
}

/// [`pause`]; `failing_before`: chỉ khi cột `failing_since` trong database (không phải bản đọc trước khi gửi, có thể
/// đã cũ: một lần gửi song song vừa thành công xoá nó) vẫn sớm hơn mốc này.
async fn pause_if(
    outbox: &Outbox,
    tenant: &TenantContext,
    endpoint: &Endpoint,
    reason: &'static str,
    failing_before: Option<Timestamp>,
) -> Result<bool, Error> {
    let now = Timestamp::now();
    let transaction = tenant.db().begin_write().await?;
    let mut update = transaction.update::<EndpointRow>();
    if let Some(cutoff) = failing_before {
        update = update.filter(EndpointRow::FAILING_SINCE.lte(Some(cutoff)));
    }
    let paused = update
        .set(EndpointRow::DISABLED_AT, Some(now))
        .set(EndpointRow::PAUSED_REASON, Some(reason.to_owned()))
        .set(EndpointRow::UPDATED_AT, now)
        .filter(EndpointRow::ID.eq(endpoint.id))
        .filter(EndpointRow::DISABLED_AT.is_null())
        .filter(EndpointRow::UPDATED_AT.eq(endpoint.updated_at))
        .returning()
        .await?;
    let Some(after) = paused.into_iter().next() else {
        transaction.rollback().await?;
        return Ok(false);
    };
    let after = Endpoint::from_row(after)?;
    let event =
        crate::events::EndpointPaused(Change::updated(snapshot(endpoint), snapshot(&after)));
    let subject = crate::events::endpoint_subject(endpoint.id);
    outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
    transaction.commit().await?;
    tracing::warn!(endpoint_id = %endpoint.id, reason, "webhook endpoint paused by the server");
    metrics::counter!("webhooks_paused_total").increment(1);
    Ok(true)
}

/// Lần thử lỗi vừa ghi đưa endpoint (dòng `after`) tới ngưỡng báo: đúng lần thứ [`FAILING_AFTER`] — mỗi lần thử cộng một
/// bằng một câu `UPDATE`, nên chỉ một lần thấy số này — và chuỗi hỏng này chưa được báo vì một lần gửi hỏng hẳn.
pub(crate) fn starts_failing(after: &EndpointRow) -> bool {
    after.failures == FAILING_AFTER && after.failing_since.is_none() && after.disabled_at.is_none()
}

/// Ghi event `webhooks.endpoint_failing` cho `endpoint`, trong `transaction` vừa đổi dòng đó.
pub(crate) async fn tell_failing(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    endpoint: &EndpointRow,
) -> Result<(), Error> {
    let event = EndpointFailing(Change::new(
        None,
        Some(FailingEndpoint {
            endpoint_id: endpoint.id,
            url: origin(&endpoint.url),
            failures: endpoint.failures,
            org_id: endpoint.org_id,
        }),
    ));
    let subject = crate::events::endpoint_subject(endpoint.id);
    outbox.record(transaction, tenant, Actor::system(), subject, &event).await?;
    tracing::warn!(endpoint_id = %endpoint.id, failures = endpoint.failures, "webhook endpoint started to fail");
    metrics::counter!("webhooks_failing_total").increment(1);
    Ok(())
}

/// Một lần gửi tới `endpoint` vừa hỏng hẳn (hết lần thử): đánh dấu bắt đầu hỏng, hay tạm dừng endpoint khi đã hỏng
/// liên tục quá số ngày của [`PAUSE_AFTER`].
pub(crate) async fn failed(
    outbox: &Outbox,
    settings: &dyn TenantSettings,
    tenant: &TenantContext,
    endpoint: &Endpoint,
) -> Result<(), Error> {
    let now = Timestamp::now();
    match endpoint.failing_since {
        None => {
            // Điều kiện `IS NULL`: lần hỏng chạy song song không ghi đè mốc đầu tiên.
            let transaction = tenant.db().begin_write().await?;
            let marked = transaction
                .update::<EndpointRow>()
                .set(EndpointRow::FAILING_SINCE, Some(now))
                .filter(EndpointRow::ID.eq(endpoint.id))
                .filter(EndpointRow::FAILING_SINCE.is_null())
                .returning()
                .await?;
            // Chuỗi lỗi đã qua ngưỡng thì đã báo ở lần thử thứ `FAILING_AFTER`.
            if let Some(after) = marked.first().filter(|row| row.failures < FAILING_AFTER) {
                tell_failing(outbox, &transaction, tenant, after).await?;
            }
            transaction.commit().await
        }
        Some(since) => {
            // Chỉ đọc cài đặt khi endpoint đang hỏng: lần hỏng đầu không tốn thêm câu đọc.
            let cutoff = now - Duration::from_hours(24 * pause_after_days(settings, tenant).await?);
            if since > cutoff {
                return Ok(());
            }
            pause_if(outbox, tenant, endpoint, DELIVERY_FAILING, Some(cutoff)).await.map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_ngay_tu_1_toi_90() {
        assert_eq!(parse_days(" 7 ").unwrap(), 7);
        for bad in ["0", "91", "-1", "5.5", "x", ""] {
            assert!(parse_days(bad).is_err(), "{bad}");
        }
    }
}
