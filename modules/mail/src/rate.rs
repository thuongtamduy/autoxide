//! Hạn mức gửi thư theo khách: mỗi khách gửi tối đa N thư mỗi phút và M thư mỗi giờ. Vượt mức thì thư CHỜ trong
//! hàng đợi (job trả `Deferred` tới lúc cửa sổ đếm mở lại), không bị bỏ, không tính là một lần thử thất bại.
//!
//! Mức của một khách, cho từng cửa sổ (phút, giờ):
//! - trần: gói của khách đặt hạn mức `mail.rate_per_minute` / `mail.rate_per_hour` thì theo gói (kể cả "không giới
//!   hạn"); gói không đặt (hay không có gói) thì theo máy chủ `AUTOXIDE_MAIL_TENANT_PER_MINUTE` / `_PER_HOUR` (`0`: tắt);
//! - khách tự đặt mức thấp hơn trần bằng cấu hình `mail.rate.per_minute` / `mail.rate.per_hour` (không nâng được
//!   quá trần).
//!
//! Đếm bằng `Throttle::take` của kernel trên bảng `mail_throttle`: mỗi lần lấy là MỘT câu "thêm hay cộng" trả về số
//! đếm, database xếp hàng các lần lấy đồng thời trên cùng dòng — nhiều worker cùng lúc không gửi quá mức, trên cả
//! SQLite và Postgres.
//!
//! Thư hết lượt không quay lại cùng lúc ở đầu cửa sổ sau (cả đống thư chờ bị nhận rồi trả về mỗi phút): tiến trình nhớ
//! khách nào đang hết lượt tới lúc nào ([`Waiting`]) và xếp thư chờ thứ `k` quay lại lúc `hết cửa sổ + k × cửa sổ / mức`
//! — mỗi cửa sổ chỉ chừng `mức` thư quay lại mỗi tiến trình. Bộ nhớ này chỉ HOÃN, không bao giờ cho lượt: lượt chỉ do
//! database cấp, nên nhớ sai (tiến trình khác vừa mở cửa sổ) chỉ làm thư chờ lâu hơn, không làm vượt mức.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::mail::MailRate;
use autoxide_kernel::tenancy::{TenantContext, TenantId, TenantSetting, TenantSettings};
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::entitlement::{EntitlementsHandle, Limit};
use autoxide_kernel::unstable::job::Deferred;

/// Mức tối đa một khách được gửi mỗi phút, theo gói.
pub(crate) const PLAN_PER_MINUTE: Limit = Limit::amount(
    "mail.rate_per_minute",
    "Mails a tenant may send per minute; more wait in the queue (they are not dropped and do not count as failed \
     attempts). Unlimited lifts the limit; `0` holds every mail. A plan that does not set it keeps the server's \
     AUTOXIDE_MAIL_TENANT_PER_MINUTE.",
    "mails per minute",
);

/// Mức tối đa một khách được gửi mỗi giờ, theo gói.
pub(crate) const PLAN_PER_HOUR: Limit = Limit::amount(
    "mail.rate_per_hour",
    "Mails a tenant may send per hour; more wait in the queue (they are not dropped and do not count as failed \
     attempts). Unlimited lifts the limit; `0` holds every mail. A plan that does not set it keeps the server's \
     AUTOXIDE_MAIL_TENANT_PER_HOUR.",
    "mails per hour",
);

/// Khách tự hạ mức gửi mỗi phút.
pub(crate) const TENANT_PER_MINUTE: TenantSetting = TenantSetting::new(
    "mail.rate.per_minute",
    "Mails this tenant sends per minute at most, from 1 to 1000000; more wait in the queue. Only lowers the limit \
     its plan or the server sets (`mail.rate_per_minute`, AUTOXIDE_MAIL_TENANT_PER_MINUTE). Unset: that limit.",
)
.checked(check_level);

/// Khách tự hạ mức gửi mỗi giờ.
pub(crate) const TENANT_PER_HOUR: TenantSetting = TenantSetting::new(
    "mail.rate.per_hour",
    "Mails this tenant sends per hour at most, from 1 to 1000000; more wait in the queue. Only lowers the limit its \
     plan or the server sets (`mail.rate_per_hour`, AUTOXIDE_MAIL_TENANT_PER_HOUR). Unset: that limit.",
)
.checked(check_level);

/// Mức cao nhất khách tự đặt được.
const MAX_LEVEL: u32 = 1_000_000;

fn parse_level(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok().filter(|level| (1..=MAX_LEVEL).contains(level))
}

fn check_level(raw: &str) -> Result<(), FieldError> {
    parse_level(raw).map(|_| ()).ok_or_else(|| {
        FieldError::new("value", "range", "must be a whole number from 1 to 1000000")
    })
}

/// Một cửa sổ đếm: độ dài, khoá đếm trong `mail_throttle`, hạn mức gói, cấu hình của khách, mức mặc định của máy chủ.
/// Cửa sổ của thư tài khoản không có gói hay cấu hình của khách (`None`): chỉ mức của máy chủ.
struct Window {
    length: Duration,
    key: &'static str,
    plan: Option<&'static Limit>,
    setting: Option<&'static TenantSetting>,
    server: u32,
}

/// Mức của một cửa sổ cho một khách: `None` là không giới hạn.
///
/// `planned`: hạn mức gói — `None` khi gói không đặt (hay không có gói), `Some(None)` khi gói cho "không giới hạn".
/// `server`: mức của máy chủ (`0`: tắt). `own`: mức khách tự đặt — chỉ hạ được, không nâng được quá trần.
pub(crate) fn level(planned: Option<Option<i64>>, server: u32, own: Option<u32>) -> Option<u32> {
    let ceiling = match planned {
        Some(None) => None,
        // Kẹp vào `i32` (bộ đếm `Throttle` đếm bằng `i32`): mức gói lớn hơn coi như "rất lớn", không làm hỏng việc gửi.
        Some(Some(level)) => Some(u32::try_from(level.clamp(0, i64::from(i32::MAX))).unwrap_or(0)),
        None => (server > 0).then_some(server),
    };
    match (ceiling, own) {
        (Some(ceiling), Some(own)) => Some(ceiling.min(own)),
        (ceiling, own) => ceiling.or(own),
    }
}

/// Bộ đếm hạn mức gửi thư của mọi khách.
pub(crate) struct SendRate {
    windows: [Window; 2],
    /// Ngân sách riêng của thư tài khoản (`MailPriority::Account`): thư thường dùng hết `windows` không làm chúng chờ.
    account: [Window; 2],
    entitlements: EntitlementsHandle,
    settings: Arc<dyn TenantSettings>,
    /// Khách đang hết lượt ở một cửa sổ (theo khoá cửa sổ), trong bộ nhớ của tiến trình này.
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    waiting: Mutex<HashMap<(TenantId, &'static str), Waiting>>,
}

/// Một khách hết lượt ở một cửa sổ: cửa sổ mở lại lúc `reopens`; `queued` thư đã được xếp chờ tới đó.
#[derive(Debug, Clone, Copy)]
struct Waiting {
    reopens: Timestamp,
    queued: u32,
}

/// Quá chừng này cặp (khách, cửa sổ) đang nhớ thì bỏ các cặp đã mở lại.
const WAITING_MAX: usize = 10_000;

/// Gói đặt mức 0: thư chờ chừng này rồi xem lại gói.
const HELD_RECHECK: Duration = Duration::from_secs(3600);

/// Lúc thư chờ thứ `queued` (từ 0) của một cửa sổ `length` cho `limit` thư quay lại: rải đều sau lúc cửa sổ mở lại,
/// `limit` thư mỗi cửa sổ.
fn turn(reopens: Timestamp, queued: u32, length: Duration, limit: u32) -> Timestamp {
    let step = length.as_micros() / u128::from(limit.max(1));
    let offset = step.saturating_mul(u128::from(queued));
    // Kẹp ở hạn hoãn tối đa của hàng đợi (worker cũng kẹp): không tràn số.
    let ceiling = autoxide_kernel::unstable::job::MAX_DEFER.as_micros();
    let micros = i64::try_from(offset.min(ceiling)).unwrap_or(i64::MAX);
    reopens + Span::from_micros(micros)
}

impl SendRate {
    /// `per_minute`, `per_hour`: mức mặc định của máy chủ (`0`: tắt); `account`: mức phút, giờ của thư tài khoản.
    pub(crate) fn new(
        per_minute: u32,
        per_hour: u32,
        account: (u32, u32),
        entitlements: EntitlementsHandle,
        settings: Arc<dyn TenantSettings>,
    ) -> Self {
        SendRate {
            // Ngắn trước, dài sau (thứ tự lấy lượt ở `take`).
            windows: [
                Window {
                    length: Duration::from_secs(60),
                    key: "send:minute",
                    plan: Some(&PLAN_PER_MINUTE),
                    setting: Some(&TENANT_PER_MINUTE),
                    server: per_minute,
                },
                Window {
                    length: Duration::from_secs(3600),
                    key: "send:hour",
                    plan: Some(&PLAN_PER_HOUR),
                    setting: Some(&TENANT_PER_HOUR),
                    server: per_hour,
                },
            ],
            account: [
                Window {
                    length: Duration::from_secs(60),
                    key: "account:minute",
                    plan: None,
                    setting: None,
                    server: account.0,
                },
                Window {
                    length: Duration::from_secs(3600),
                    key: "account:hour",
                    plan: None,
                    setting: None,
                    server: account.1,
                },
            ],
            entitlements,
            settings,
            waiting: Mutex::new(HashMap::new()),
        }
    }

    /// Cửa sổ `key` của `tenant` đang hết lượt (đã thấy ở database): xếp thêm một thư chờ, trả lúc nó quay lại.
    fn queue_behind(&self, tenant: TenantId, window: &Window, limit: u32) -> Option<Timestamp> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = waiting.get_mut(&(tenant, window.key))?;
        if entry.reopens <= Timestamp::now() {
            waiting.remove(&(tenant, window.key));
            return None;
        }
        entry.queued = entry.queued.saturating_add(1);
        Some(turn(entry.reopens, entry.queued, window.length, limit))
    }

    /// Database vừa từ chối: cửa sổ `key` của `tenant` mở lại sau `left`. Chưa nhớ gì thì thư này là thư chờ đầu
    /// tiên; đã nhớ (thư khác cùng lúc bị từ chối trước) thì xếp sau các thư đã chờ.
    fn blocked(&self, tenant: TenantId, window: &Window, limit: u32, left: Duration) -> Timestamp {
        let now = Timestamp::now();
        let reopens = now + Span::from_micros(i64::try_from(left.as_micros()).unwrap_or(i64::MAX));
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.len() >= WAITING_MAX {
            waiting.retain(|_, entry| entry.reopens > now);
        }
        let entry = waiting.entry((tenant, window.key)).or_insert(Waiting { reopens, queued: 0 });
        if entry.reopens <= now {
            *entry = Waiting { reopens, queued: 0 };
        } else if entry.reopens != reopens {
            entry.queued = entry.queued.saturating_add(1);
        }
        turn(entry.reopens, entry.queued, window.length, limit)
    }

    /// Mức đang áp cho `tenant` ở từng cửa sổ (`account`: ngân sách của thư tài khoản); `None`: không giới hạn.
    async fn levels(
        &self,
        tenant: &TenantContext,
        account: bool,
    ) -> Result<[(&Window, Option<u32>); 2], Error> {
        let [minute, hour] = if account { &self.account } else { &self.windows };
        // Gói của khách: kernel giữ bản chụp trong bộ nhớ đệm, không tốn một câu truy vấn mỗi thư.
        let snapshot = if self.entitlements.is_enforced() {
            Some(self.entitlements.snapshot(tenant.id()).await?)
        } else {
            None
        };
        let mut levels = [(minute, None), (hour, None)];
        for (window, limit) in &mut levels {
            let planned = match window.plan {
                Some(plan) => snapshot
                    .as_ref()
                    .filter(|snapshot| !snapshot.unrestricted)
                    .and_then(|snapshot| snapshot.limits.get(plan.key()).copied()),
                None => None,
            };
            let own = match window.setting {
                Some(setting) => match self.settings.get(tenant, setting).await? {
                    Some(value) => parse_level(value.as_str()),
                    None => None,
                },
                None => None,
            };
            *limit = level(planned, window.server, own);
        }
        Ok(levels)
    }

    /// Mức đang áp cho thư thường của `tenant` ([`Mailer::rate`](autoxide_kernel::mail::Mailer::rate)): chỉ con số cuối,
    /// không nói mức nào của gói, của khách hay của máy chủ.
    pub(crate) async fn current(&self, tenant: &TenantContext) -> Result<MailRate, Error> {
        let [(_, per_minute), (_, per_hour)] = self.levels(tenant, false).await?;
        Ok(MailRate::new(per_minute, per_hour))
    }

    /// Lấy một lượt gửi cho `tenant` ở mọi cửa sổ. Hết lượt ở một cửa sổ thì trả `Deferred` tới lúc cửa sổ đó mở lại:
    /// job gửi thư trả nó cho worker, thư chờ trong hàng đợi.
    ///
    /// `account`: thư tài khoản — lấy lượt ở ngân sách riêng của nó (chỉ mức máy chủ), không ở ngân sách thường.
    pub(crate) async fn take(&self, tenant: &TenantContext, account: bool) -> Result<(), Error> {
        let mut limits = Vec::with_capacity(2);
        for (window, limit) in self.levels(tenant, account).await? {
            let Some(limit) = limit else { continue };
            if limit == 0 {
                // Gói đặt 0: giữ mọi thư, một giờ sau mới xem lại (không nhận lại cả đống thư mỗi phút).
                return Err(Deferred::by(HELD_RECHECK.max(window.length)).into());
            }
            limits.push((window, limit));
        }
        // Cửa sổ dài trước: giờ đã hết thì thư chờ tới hết giờ, không quay lại mỗi phút.
        for (window, limit) in limits.iter().rev() {
            if let Some(at) = self.queue_behind(tenant.id(), window, *limit) {
                metrics::counter!("mail_rate_limited_total").increment(1);
                return Err(Deferred::until(at).into());
            }
        }
        // Phút trước, giờ sau: hết lượt phút thì dừng ngay, không tốn lượt giờ. Phút cho mà giờ hết thì lượt phút mất
        // oan — lúc đó giờ đã hết, không thư nào gửi được, chỉ làm chậm hơn chứ không vượt mức.
        for (window, limit) in limits {
            let taken =
                Throttle::new("mail", limit, window.length)?.take(tenant, window.key, 1).await?;
            if taken.granted == 0 {
                metrics::counter!("mail_rate_limited_total").increment(1);
                // Ít nhất một giây: cửa sổ vừa hết thì không quay lại ngay hàng chục lần.
                let left = taken.window_left.max(Duration::from_secs(1));
                let reopens = self.blocked(tenant.id(), window, limit, left);
                return Err(Deferred::until(reopens).into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muc_cua_goi_may_chu_va_khach() {
        // Gói không đặt: theo máy chủ; máy chủ tắt (0): không giới hạn.
        assert_eq!(level(None, 60, None), Some(60));
        assert_eq!(level(None, 0, None), None);
        // Gói đặt: thay mức máy chủ, kể cả "không giới hạn" và 0.
        assert_eq!(level(Some(Some(500)), 60, None), Some(500));
        assert_eq!(level(Some(None), 60, None), None);
        assert_eq!(level(Some(Some(0)), 60, None), Some(0));
        assert_eq!(level(Some(Some(-5)), 60, None), Some(0));
        // Khách chỉ hạ được, không nâng được.
        assert_eq!(level(None, 60, Some(10)), Some(10));
        assert_eq!(level(None, 60, Some(1000)), Some(60));
        assert_eq!(level(Some(Some(500)), 60, Some(1000)), Some(500));
        // Không có trần: mức của khách là mức duy nhất.
        assert_eq!(level(Some(None), 60, Some(10)), Some(10));
        assert_eq!(level(None, 0, Some(10)), Some(10));
        // Mức gói vượt `i32` (bộ đếm): kẹp lại, không làm hỏng việc gửi.
        assert_eq!(level(Some(Some(5_000_000_000)), 60, None), Some(2_147_483_647));
    }

    #[test]
    fn thu_cho_quay_lai_rai_deu_moi_cua_so_dung_muc() {
        let reopens = Timestamp::now();
        let minute = Duration::from_secs(60);
        let at = |queued| (turn(reopens, queued, minute, 4) - reopens).as_millis();
        // 4 thư mỗi phút: cách nhau 15 giây; thư thứ 4 sang phút sau.
        assert_eq!([at(0), at(1), at(3), at(4), at(8)], [0, 15_000, 45_000, 60_000, 120_000]);
        // Hàng rất dài: kẹp ở hạn hoãn tối đa của hàng đợi.
        let far = turn(reopens, u32::MAX, Duration::from_secs(3600), 1) - reopens;
        assert_eq!(
            far.as_secs(),
            i64::try_from(autoxide_kernel::unstable::job::MAX_DEFER.as_secs()).unwrap()
        );
    }

    #[test]
    fn cau_hinh_cua_khach_phai_la_so_duong() {
        assert!(check_level("1").is_ok());
        assert!(check_level(" 1000000 ").is_ok());
        for wrong in ["0", "-1", "1000001", "ten", ""] {
            assert!(check_level(wrong).is_err(), "{wrong}");
        }
    }
}
