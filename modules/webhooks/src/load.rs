//! Cách ly tải giữa các endpoint: một endpoint chậm hay hỏng không giữ hết worker của module, không làm trễ endpoint
//! khác (của cùng khách hay khách khác).
//!
//! - **Giới hạn đồng thời mỗi endpoint** (`AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY`, mặc định 2), tính trên mọi tiến
//!   trình worker: trước khi gửi, lần gửi giữ một chỗ trong `webhooks_send_slot` (dòng `(endpoint, slot)`, index unique).
//!   Hết chỗ thì job hoãn lại bằng `Deferred` của job queue — không giữ worker, không tính lần thử — 1 giây, dài dần
//!   theo thời gian lần gửi đã chờ (tối đa 2 phút): hàng chờ dài tới một endpoint chậm không bị lấy ra hoãn lại liên
//!   tục, chiếm worker và database của mọi khách.
//! - **Backoff theo endpoint**: mỗi lần thử gửi lỗi tăng `failures` của endpoint, một lần thành công đưa về 0. Từ lần
//!   lỗi liên tiếp thứ [`BACKOFF_AFTER`], endpoint chờ tới `retry_after` (5 giây, gấp đôi mỗi lần lỗi, tối đa 5 phút):
//!   trong lúc đó các lần gửi khác tới nó hoãn tới lúc ấy thay vì chiếm worker chờ hết giờ. Các lần gửi chạy sau mốc
//!   (tối đa giới hạn đồng thời) là lần dò: một lần thành công là endpoint thôi chờ.
//! - Hoãn không kéo dài lần gửi mãi: sắp hoãn mà lần gửi đã quá [`window_over`] (cửa sổ của
//!   [`MAX_ATTEMPTS`](crate::delivery::MAX_ATTEMPTS) lần thử theo [`retry_window`], danh nghĩa khoảng 39 giờ, cộng
//!   [`WINDOW_MARGIN`]) kể từ `retry_from` (tạo, gửi lại, mở lại) thì lần gửi thành `failed`, không gửi.
//!
//! Công bằng giữa các khách do job queue lo (worker chia chỗ trống đều cho các khách có job tới hạn); ở đây chỉ cần
//! chặn một endpoint giữ chỗ lâu.

use autoxide_kernel::db::{TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::{EndpointRow, SlotRow};

/// Từ lần thử lỗi liên tiếp thứ ngần này (của mọi lần gửi tới endpoint), endpoint bắt đầu chờ. Một vài lỗi lẻ (bên
/// nhận khởi động lại) không làm chậm các lần gửi khác.
pub(crate) const BACKOFF_AFTER: i32 = 3;

/// Lần chờ đầu tiên của endpoint; gấp đôi sau mỗi lần lỗi tiếp theo.
const FIRST_BACKOFF: Duration = Duration::from_secs(5);

/// Lần chờ dài nhất: endpoint hỏng hẳn vẫn được dò lại ngần này một lần.
const MAX_BACKOFF: Duration = Duration::from_mins(5);

/// Phần cộng thêm vào cửa sổ thử trước khi lần gửi đang chờ bị bỏ: lần thử của chính nó (mỗi lần tới
/// `AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS`) cũng tốn thời gian, lần gửi chưa bị hoãn lần nào không được hỏng vì nó.
pub(crate) const WINDOW_MARGIN: Duration = Duration::from_mins(15);

/// Lần hoãn dài nhất khi hết chỗ gửi.
const MAX_BUSY_WAIT: Duration = Duration::from_mins(2);

/// Giữ chỗ lâu hơn thời gian chờ bên nhận ngần này (ghi kết quả, đọc thân phản hồi): chỗ chỉ hết hạn khi tiến trình
/// giữ nó đã chết.
const HOLD_MARGIN: Duration = Duration::from_secs(60);

/// Giới hạn của việc gửi tới một endpoint.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Số lần gửi tối đa cùng lúc tới một endpoint.
    pub concurrency: i32,
    /// Một chỗ được giữ tối đa ngần này (rồi coi như người giữ đã chết).
    pub hold: Duration,
}

impl Limits {
    /// Giới hạn cho bộ gửi chờ bên nhận tối đa `timeout`.
    pub(crate) fn new(concurrency: i32, timeout: std::time::Duration) -> Self {
        Limits { concurrency: concurrency.max(1), hold: Duration::from_std(timeout) + HOLD_MARGIN }
    }
}

/// Endpoint `endpoint` đang chờ sau chuỗi lỗi: tới lúc nào (`None`: gửi được ngay).
pub(crate) fn waiting(endpoint: &EndpointRow, now: Timestamp) -> Option<Timestamp> {
    endpoint.retry_after.filter(|until| *until > now)
}

/// Thời gian endpoint chờ sau lần thử lỗi liên tiếp thứ `failures`; `None`: chưa tới ngưỡng.
pub(crate) fn backoff(failures: i32) -> Option<Duration> {
    if failures < BACKOFF_AFTER {
        return None;
    }
    // 5, 10, 20… giây; số mũ chặn sớm để phép nhân không tràn.
    let doublings = (failures - BACKOFF_AFTER).clamp(0, 16);
    let wait = FIRST_BACKOFF.checked_mul(1i64 << doublings).unwrap_or(MAX_BACKOFF);
    Some(if wait > MAX_BACKOFF { MAX_BACKOFF } else { wait })
}

/// Khoảng thời gian một lần gửi được thử trước khi thành `failed`: tổng các lần chờ của job queue giữa
/// [`MAX_ATTEMPTS`](crate::delivery::MAX_ATTEMPTS) lần thử (2, 4, 8… giây, tối đa một giờ) — khoảng một ngày rưỡi.
pub(crate) const fn retry_window() -> Duration {
    let mut seconds = 0i64;
    let mut attempt = 1;
    while attempt < crate::delivery::MAX_ATTEMPTS {
        let wait = 1i64 << attempt;
        seconds += if wait > 3600 { 3600 } else { wait };
        attempt += 1;
    }
    Duration::from_secs(seconds)
}

/// Lần gửi đã chờ `waited` kể từ đầu cửa sổ thử: quá cửa sổ thì không hoãn nữa.
pub(crate) fn window_over(waited: Duration) -> bool {
    waited > retry_window() + WINDOW_MARGIN
}

/// Hoãn job tới `at` cộng một phần ngẫu nhiên (tới 1/4 thời gian chờ, tối đa 30 giây): nhiều lần gửi cùng chờ một
/// endpoint không cùng lúc quay lại.
pub(crate) fn spread(at: Timestamp, now: Timestamp) -> Timestamp {
    let wait = at.since(now).as_millis().max(0);
    let extra =
        (wait / 4).min(30_000).saturating_mul(i64::from(random_u16())) / i64::from(u16::MAX);
    at + Duration::from_millis(extra)
}

/// Hết chỗ gửi, lần gửi đã chờ `waited`: thử lại sau một nửa thời gian đã chờ (ít nhất 1 giây, tối đa
/// [`MAX_BUSY_WAIT`]), nhân hệ số ngẫu nhiên 0,5–1 (ít nhất 1 giây). Lần gửi mới quay lại nhanh (endpoint thường vừa
/// rảnh); hàng chờ dài giãn ra, mỗi lần gửi chỉ được lấy lại vài lần mỗi phút.
pub(crate) fn busy_wait(waited: Duration) -> std::time::Duration {
    let base = (waited.as_millis() / 2).clamp(1000, MAX_BUSY_WAIT.as_millis());
    let half = base / 2;
    let millis = half + (base - half).saturating_mul(i64::from(random_u16())) / i64::from(u16::MAX);
    std::time::Duration::from_millis(u64::try_from(millis.max(1000)).unwrap_or(1000))
}

/// Một số ngẫu nhiên; lớn nhất nếu hệ thống không cho được.
fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u16::from_le_bytes(bytes),
        Err(_) => u16::MAX,
    }
}

/// Một chỗ gửi đang giữ; trả bằng [`Slot::release`].
#[derive(Debug)]
pub(crate) struct Slot {
    endpoint_id: Uuid,
    slot: i32,
    holder: Uuid,
}

/// Giữ một chỗ gửi tới endpoint `endpoint_id` cho lần gửi sắp chạy; `None`: mọi chỗ đang bận.
///
/// Mỗi chỗ là một dòng `(endpoint, slot)` có index unique: lấy chỗ trống bằng `INSERT … ON CONFLICT DO NOTHING`, lấy lại
/// chỗ quá hạn bằng `UPDATE … WHERE held_until < now` — mỗi câu chỉ một bên thắng, trên cả SQLite (một người ghi một
/// lúc) và Postgres (dòng trùng khoá chờ bên kia commit rồi bỏ qua; `UPDATE` xét lại điều kiện sau khi chờ khoá dòng).
pub(crate) async fn acquire(
    tenant: &TenantContext,
    endpoint_id: Uuid,
    limits: Limits,
) -> Result<Option<Slot>, Error> {
    let now = Timestamp::now();
    let held_until = now + limits.hold;
    let holder = Uuid::now_v7();
    let transaction = tenant.db().begin_write().await?;
    for slot in 0..limits.concurrency {
        let row = SlotRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            endpoint_id,
            slot,
            holder,
            held_until,
        };
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([
                SlotRow::TENANT_ID.key(),
                SlotRow::ENDPOINT_ID.key(),
                SlotRow::SLOT.key(),
            ])
            .exec()
            .await?;
        let taken = inserted == 1
            || reclaim(&transaction, endpoint_id, slot, holder, now, held_until).await?;
        if taken {
            transaction.commit().await?;
            return Ok(Some(Slot { endpoint_id, slot, holder }));
        }
    }
    transaction.rollback().await?;
    Ok(None)
}

/// Lấy lại chỗ `slot` mà người giữ đã quá hạn (tiến trình chết giữa lần gửi).
async fn reclaim(
    transaction: &TenantTx,
    endpoint_id: Uuid,
    slot: i32,
    holder: Uuid,
    now: Timestamp,
    held_until: Timestamp,
) -> Result<bool, Error> {
    let updated = transaction
        .update::<SlotRow>()
        .set(SlotRow::HOLDER, holder)
        .set(SlotRow::HELD_UNTIL, held_until)
        .filter(SlotRow::ENDPOINT_ID.eq(endpoint_id))
        .filter(SlotRow::SLOT.eq(slot))
        .filter(SlotRow::HELD_UNTIL.lt(now))
        .exec()
        .await?;
    Ok(updated == 1)
}

impl Slot {
    /// Số của chỗ.
    #[cfg(test)]
    pub(crate) fn number(&self) -> i32 {
        self.slot
    }

    /// Trả chỗ (chỉ khi còn là người giữ: chỗ đã quá hạn và bị lấy lại thì không xoá của người khác). Lỗi thì chỉ ghi
    /// log: chỗ tự hết hạn.
    pub(crate) async fn release(self, tenant: &TenantContext) {
        let outcome = async {
            let transaction = tenant.db().begin_write().await?;
            transaction
                .delete::<SlotRow>()
                .filter(SlotRow::ENDPOINT_ID.eq(self.endpoint_id))
                .filter(SlotRow::SLOT.eq(self.slot))
                .filter(SlotRow::HOLDER.eq(self.holder))
                .exec()
                .await?;
            transaction.commit().await
        }
        .await;
        if let Err(error) = outcome {
            tracing::warn!(endpoint_id = %self.endpoint_id, error = %error, "cannot free a webhook send slot; it expires on its own");
        }
    }
}

/// Bên nhận xin chờ lâu nhất ngần này (`Retry-After`); xin lâu hơn thì chỉ chờ ngần này — một câu trả lời không giữ
/// endpoint quá lần chờ dài nhất của job queue giữa hai lần thử.
pub(crate) const MAX_ASKED_WAIT: Duration = Duration::from_hours(1);

/// Bên nhận trả `status` kèm header `Retry-After` = `header`: chờ bao lâu trước lần gửi kế (mọi lần gửi tới endpoint).
/// Chỉ theo 429 (quá tải) và 503 (tạm ngừng) như RFC 9110 §10.2.3; giá trị là số giây hay ngày giờ HTTP
/// (`Sun, 06 Nov 1994 08:49:37 GMT`), chặn ở [`MAX_ASKED_WAIT`]. Giá trị không đọc được: `None` (backoff thường).
pub(crate) fn asked_wait(status: u16, header: Option<&str>, now: Timestamp) -> Option<Duration> {
    if status != 429 && status != 503 {
        return None;
    }
    let raw = header?.trim();
    let wait = match raw.parse::<u64>() {
        Ok(seconds) => Duration::from_secs(i64::try_from(seconds).unwrap_or(i64::MAX)),
        Err(_) => http_date(raw)?.since(now),
    };
    (wait > Duration::ZERO).then(|| if wait > MAX_ASKED_WAIT { MAX_ASKED_WAIT } else { wait })
}

/// Ngày giờ HTTP dạng IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`, dạng RFC 9110 bắt bên gửi dùng); dạng cũ thì
/// `None`.
fn http_date(raw: &str) -> Option<Timestamp> {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (_, rest) = raw.split_once(", ")?;
    let parts: Vec<&str> = rest.split(' ').collect();
    let [day, month, year, time, "GMT"] = parts.as_slice() else { return None };
    let month = MONTHS.iter().position(|name| name == month)?;
    let clock: Vec<&str> = time.split(':').collect();
    let [hour, minute, second] = clock.as_slice() else { return None };
    Timestamp::from_utc(
        year.parse().ok()?,
        i8::try_from(month + 1).ok()?,
        day.parse().ok()?,
        hour.parse().ok()?,
        minute.parse().ok()?,
        second.parse().ok()?,
    )
}

/// Một lần thử gửi tới `endpoint_id` vừa lỗi: tăng chuỗi lỗi, tới ngưỡng thì endpoint chờ; bên nhận xin chờ
/// (`asked`, [`asked_wait`]) thì chờ ít nhất ngần đó, kể cả trước ngưỡng. Trên transaction ghi kết quả lần thử. Trả dòng
/// endpoint sau khi cộng (`None`: endpoint vừa bị xoá).
pub(crate) async fn failed(
    transaction: &TenantTx,
    endpoint_id: Uuid,
    now: Timestamp,
    asked: Option<Duration>,
) -> Result<Option<EndpointRow>, Error> {
    // `RETURNING`: số lỗi sau khi cộng, đúng cả khi nhiều lần gửi cùng lỗi một lúc.
    let updated = transaction
        .update::<EndpointRow>()
        .adjust(EndpointRow::FAILURES, 1, autoxide_kernel::db::Bounds::ANY)
        .filter(EndpointRow::ID.eq(endpoint_id))
        .returning()
        .await?
        .into_iter()
        .next();
    let backoff = updated.as_ref().and_then(|row| backoff(row.failures));
    let Some(wait) = backoff.into_iter().chain(asked).max() else {
        return Ok(updated);
    };
    // Chỉ kéo dài: lần thử song song lỗi với backoff ngắn không rút ngắn lần chờ bên nhận vừa xin (`Retry-After`).
    let until = now + wait;
    transaction
        .update::<EndpointRow>()
        .set(EndpointRow::RETRY_AFTER, Some(until))
        .filter(EndpointRow::ID.eq(endpoint_id))
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(EndpointRow::RETRY_AFTER.is_null())
                .with(EndpointRow::RETRY_AFTER.lt(Some(until))),
        )
        .exec()
        .await?;
    Ok(updated)
}

/// Một lần gửi tới `endpoint_id` vừa thành công: endpoint thôi chờ. Theo database, không theo bản đọc trước khi gửi.
pub(crate) async fn succeeded(transaction: &TenantTx, endpoint_id: Uuid) -> Result<(), Error> {
    transaction
        .update::<EndpointRow>()
        .set(EndpointRow::FAILURES, 0)
        .set(EndpointRow::RETRY_AFTER, None)
        .filter(EndpointRow::ID.eq(endpoint_id))
        .filter(EndpointRow::FAILURES.gt(0))
        .exec()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cho_tang_gap_doi_tu_nguong_va_co_tran() {
        assert_eq!(backoff(0), None);
        assert_eq!(backoff(BACKOFF_AFTER - 1), None);
        assert_eq!(backoff(BACKOFF_AFTER), Some(Duration::from_secs(5)));
        assert_eq!(backoff(BACKOFF_AFTER + 1), Some(Duration::from_secs(10)));
        assert_eq!(backoff(BACKOFF_AFTER + 6), Some(MAX_BACKOFF));
        assert_eq!(backoff(i32::MAX), Some(MAX_BACKOFF));
    }

    #[test]
    fn ben_nhan_xin_cho_theo_retry_after() {
        let now = Timestamp::from_utc(2026, 12, 17, 10, 0, 0).unwrap();
        assert_eq!(asked_wait(429, Some("120"), now), Some(Duration::from_secs(120)));
        assert_eq!(asked_wait(503, Some(" 7 "), now), Some(Duration::from_secs(7)));
        let date = Some("Thu, 17 Dec 2026 10:02:00 GMT");
        assert_eq!(asked_wait(503, date, now), Some(Duration::from_secs(120)));
        // Quá lâu: chặn; đã qua, không đọc được, mã khác hay không có header: không theo.
        assert_eq!(asked_wait(429, Some("999999999999"), now), Some(MAX_ASKED_WAIT));
        assert_eq!(asked_wait(429, Some("Thu, 17 Dec 2026 09:00:00 GMT"), now), None);
        assert_eq!(asked_wait(429, Some("0"), now), None);
        assert_eq!(asked_wait(429, Some("soon"), now), None);
        assert_eq!(asked_wait(500, Some("120"), now), None);
        assert_eq!(asked_wait(429, None, now), None);
    }

    #[test]
    fn cua_so_thu_khoang_mot_ngay_ruoi() {
        let window = retry_window().as_secs();
        assert!((36 * 3600..48 * 3600).contains(&window), "{window} seconds");
        assert!(!window_over(retry_window()));
        assert!(window_over(retry_window() + WINDOW_MARGIN + Duration::from_secs(1)));
    }

    #[test]
    fn hoan_trong_khoang() {
        let now = Timestamp::now();
        let at = now + Duration::from_secs(40);
        for _ in 0..50 {
            let spread = spread(at, now);
            assert!(spread >= at && spread <= at + Duration::from_secs(10), "{spread:?}");
            let wait = busy_wait(Duration::ZERO);
            assert_eq!(wait.as_millis(), 1000, "a new delivery comes back after a second");
            let wait = busy_wait(Duration::from_secs(60));
            assert!((15_000..=30_000).contains(&wait.as_millis()), "{wait:?}");
            let wait = busy_wait(Duration::from_hours(2));
            assert!((60_000..=120_000).contains(&wait.as_millis()), "{wait:?}");
        }
    }
}
