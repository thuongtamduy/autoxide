//! Login throttling: chặn đoán mật khẩu bằng cách thử liên tục.
//!
//! Đăng nhập bằng email: đếm theo CẶP email + mạng (một địa chỉ IPv4, hay một khối IPv6 /56) với `max_failures`, cộng
//! một trần rộng hơn (`ACCOUNT_FACTOR` lần) cho cả email. Người khác chỉ khoá được cặp của chính họ; muốn khoá cả
//! email phải thử sai từ nhiều mạng, và trần đó vẫn chặn đoán mật khẩu phân tán. Không biết IP thì cặp là "email +
//! không rõ".
//!
//! Mỗi trần có hai bộ đếm (bảng `auth_throttle`, `Throttle` của kernel, mọi máy chủ dùng chung):
//! - **lượt** (`take`): mỗi lần thử giữ một lượt TRƯỚC khi kiểm mật khẩu, nên nhiều request bắn cùng lúc không bao giờ
//!   được kiểm quá `max_failures` lần. Lần đúng trả lượt lại (hay xoá hết); lần sai giữ lượt. Hết lượt mà chưa bị khoá
//!   thì các lượt đang giữ là của lần thử CHƯA xong: trả `auth.login_busy` (thử lại sau một giây), không phải "khoá
//!   900 giây" — đăng nhập đúng song song không bao giờ bị coi là sai.
//! - **khoá** (`record` sau lần SAI): đủ `max_failures` lần sai thì khoá cặp (hay email) trong `period`, kể cả với mật
//!   khẩu đúng.
//!
//! Mạng đã đăng nhập đúng cho email này (nhớ `KNOWN_DAYS` ngày) không chịu trần của cả email: người lạ thử sai từ nhiều
//! mạng khác khoá được người lạ, không khoá chủ tài khoản đang ở mạng quen. Trần theo cặp vẫn áp ở mọi mạng.

use std::net::IpAddr;
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::throttle::{Outcome, Throttle};

/// Trần lần sai của cả một email so với trần của một cặp email + mạng.
const ACCOUNT_FACTOR: u32 = 10;
/// Mạng đã đăng nhập đúng được nhớ chừng này ngày sau lần đúng gần nhất.
const KNOWN_DAYS: u64 = 30;
/// Hết lượt vì lần thử khác chưa xong: chờ chừng này giây.
const BUSY_SECONDS: u64 = 1;

/// Một trần: lượt (`take`, không khoá) và khoá (`record` lần sai; khoá khi đủ `limit` lần sai).
struct Limit {
    slots: Throttle,
    lock: Throttle,
}

impl Limit {
    fn new(limit: u32, period: Duration) -> Result<Self, Error> {
        // `Throttle` khoá khi số đếm VƯỢT trần: trần `limit - 1` khoá đúng ở lần sai thứ `limit` — lúc đó mọi lượt đang
        // giữ là lần sai, nên "hết lượt mà chưa khoá" luôn có nghĩa là còn lần thử chưa xong.
        Ok(Limit {
            slots: Throttle::new("auth", limit, period)?,
            lock: Throttle::new("auth", limit.saturating_sub(1), period)?,
        })
    }

    /// Giữ một lượt cho `key`: khoá thì `auth.login_throttled`, hết lượt thì `auth.login_busy`.
    async fn take(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        refuse(self.lock.check(tenant, &locked(key)).await?)?;
        if self.slots.take(tenant, key, 1).await?.granted == 0 {
            // Lần thử khác vừa khoá giữa hai bước: báo khoá, không báo bận.
            refuse(self.lock.check(tenant, &locked(key)).await?)?;
            return Err(busy());
        }
        Ok(())
    }

    async fn refund(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        self.slots.refund(tenant, key).await
    }

    /// Ghi một lần sai; trả số giây còn khoá khi lần sai này làm `key` bị khoá.
    async fn fail(&self, tenant: &TenantContext, key: &str) -> Result<Option<u64>, Error> {
        self.lock.record(tenant, &locked(key)).await?;
        Ok(match self.lock.check(tenant, &locked(key)).await? {
            Outcome::Limited { retry_after } => Some(retry_after),
            Outcome::Allowed => None,
        })
    }

    async fn clear(&self, tenant: &TenantContext, key: &str) -> Result<(), Error> {
        self.slots.clear(tenant, key).await?;
        self.lock.clear(tenant, &locked(key)).await
    }
}

/// Khoá đếm lần sai của khoá lượt `key` (không gian khoá riêng, cùng bảng).
fn locked(key: &str) -> String {
    format!("{key}|failed")
}

pub(crate) struct LoginThrottle {
    inner: Throttle,
    /// Trần của cặp email + mạng khi đăng nhập.
    pair: Limit,
    /// Trần của cả email khi đăng nhập (mọi mạng chưa quen cộng lại).
    account: Limit,
    /// Mạng đã đăng nhập đúng cho email: dòng "đang khoá" của bộ đếm trần 0 là dấu "đã biết" (khoá `KNOWN_DAYS` ngày,
    /// mỗi lần đúng gia hạn). Không cần bảng riêng, và dòng khoá không bị kernel dọn trước khi hết hạn. Khoá dấu gồm
    /// dấu vân tay của hash mật khẩu đang lưu: đổi / đặt lại mật khẩu hay nhận tài khoản (gỡ mật khẩu) làm mọi dấu cũ
    /// của email đó hết hiệu lực — mạng của người đặt mật khẩu cũ không còn là mạng quen.
    known: Throttle,
}

/// Khoá đăng nhập vừa bật bởi một lần sai.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lock {
    pub scope: LockScope,
    /// Giây tới khi kiểm mật khẩu lại.
    pub retry_after: u64,
}

/// Phạm vi của khoá.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockScope {
    /// Cặp email + mạng.
    Network,
    /// Cả email (mọi mạng chưa quen).
    Account,
}

impl LockScope {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LockScope::Network => "network",
            LockScope::Account => "account",
        }
    }
}

/// Lượt đăng nhập đang giữ, trả về bởi [`LoginThrottle::reserve_login`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct LoginAttempt {
    /// Mạng đã đăng nhập đúng trước đây: không đếm vào trần của cả email.
    known: bool,
}

impl LoginThrottle {
    pub(crate) fn new(max_failures: u32, period: Duration) -> Result<Self, Error> {
        let known = Duration::from_secs(KNOWN_DAYS * 24 * 3600);
        Ok(LoginThrottle {
            inner: Throttle::new("auth", max_failures, period)?,
            pair: Limit::new(max_failures, period)?,
            account: Limit::new(max_failures.saturating_mul(ACCOUNT_FACTOR), period)?,
            known: Throttle::new("auth", 0, Duration::from_secs(3600))?.with_lock(known)?,
        })
    }

    /// Giữ một lượt đăng nhập cho `email` từ địa chỉ `ip` TRƯỚC khi kiểm mật khẩu: cặp email + mạng, rồi cả email (bỏ
    /// qua khi mạng đã quen). Sau khi kiểm gọi đúng một trong [`succeed`](Self::succeed), [`refund`](Self::refund),
    /// [`fail`](Self::fail).
    pub(crate) async fn reserve_login(
        &self,
        tenant: &TenantContext,
        email: &str,
        ip: Option<IpAddr>,
        password_hash: Option<&str>,
    ) -> Result<LoginAttempt, Error> {
        let pair = pair_key(email, ip);
        let known = match (ip, password_hash) {
            (Some(_), Some(hash)) => {
                !self.known.check(tenant, &known_key(&pair, hash)).await?.is_allowed()
            }
            _ => false,
        };
        self.pair.take(tenant, &pair).await?;
        if !known && let Err(error) = self.account.take(tenant, &login_key(email)).await {
            self.pair.refund(tenant, &pair).await?;
            return Err(error);
        }
        Ok(LoginAttempt { known })
    }

    /// Mật khẩu đúng nhưng chưa xong (cần mã MFA, passkey): trả lượt, chưa xoá các lần sai trước.
    pub(crate) async fn refund(
        &self,
        tenant: &TenantContext,
        email: &str,
        ip: Option<IpAddr>,
        attempt: LoginAttempt,
    ) -> Result<(), Error> {
        self.pair.refund(tenant, &pair_key(email, ip)).await?;
        if !attempt.known {
            self.account.refund(tenant, &login_key(email)).await?;
        }
        Ok(())
    }

    /// Mật khẩu sai: lượt giữ lại là một lần sai. Trả khoá vừa bật (nếu lần sai này làm cặp email + mạng, hay cả
    /// email, bị khoá) — để ghi event / log; mỗi lần khoá chỉ báo một lần vì lúc khoá không ai tới được `fail`.
    pub(crate) async fn fail(
        &self,
        tenant: &TenantContext,
        email: &str,
        ip: Option<IpAddr>,
        attempt: LoginAttempt,
    ) -> Result<Option<Lock>, Error> {
        let mut lock = self
            .pair
            .fail(tenant, &pair_key(email, ip))
            .await?
            .map(|retry_after| Lock { scope: LockScope::Network, retry_after });
        if !attempt.known
            && let Some(retry_after) = self.account.fail(tenant, &login_key(email)).await?
        {
            lock = Some(Lock { scope: LockScope::Account, retry_after });
        }
        Ok(lock)
    }

    /// Đăng nhập đúng bằng mật khẩu có hash `password_hash`: quên các lần sai của cặp và của email, nhớ mạng này là
    /// mạng quen (với mật khẩu đó).
    pub(crate) async fn succeed(
        &self,
        tenant: &TenantContext,
        email: &str,
        ip: Option<IpAddr>,
        password_hash: &str,
    ) -> Result<(), Error> {
        let pair = pair_key(email, ip);
        self.pair.clear(tenant, &pair).await?;
        self.account.clear(tenant, &login_key(email)).await?;
        if ip.is_some() {
            self.known.record(tenant, &known_key(&pair, password_hash)).await?;
        }
        Ok(())
    }

    /// Lỗi 429 `auth.login_throttled` nếu đăng nhập của `email` đang bị khoá (không đếm).
    #[cfg(test)]
    pub(crate) async fn check(&self, tenant: &TenantContext, email: &str) -> Result<(), Error> {
        refuse(self.inner.check(tenant, &key(email)).await?)
    }

    /// Xin một lượt thử cho `email`, TRƯỚC khi kiểm mật khẩu hay mã: đếm lượt này, rồi
    /// từ chối nếu email đang (hoặc vừa) bị khoá. Đếm trước rồi mới kiểm nên nhiều request
    /// bắn cùng lúc không vượt được số lần cho phép. Thử đúng thì gọi
    /// [`clear`](Self::clear).
    pub(crate) async fn reserve(&self, tenant: &TenantContext, email: &str) -> Result<(), Error> {
        refuse(self.inner.hit(tenant, &key(email)).await?)
    }

    /// Đăng nhập đúng: quên các lần sai trước đó.
    pub(crate) async fn clear(&self, tenant: &TenantContext, email: &str) -> Result<(), Error> {
        self.inner.clear(tenant, &key(email)).await
    }
}

fn refuse(outcome: Outcome) -> Result<(), Error> {
    match outcome {
        Outcome::Allowed => Ok(()),
        Outcome::Limited { retry_after } => Err(Error::too_many_requests(
            "auth.login_throttled",
            "Too many failed sign-in attempts for this email. Wait {seconds} seconds, then try \
             again.",
        )
        .with_param("seconds", retry_after)
        .with_retry_after(retry_after)),
    }
}

fn busy() -> Error {
    Error::too_many_requests(
        "auth.login_busy",
        "Other sign-in attempts for this email are still being checked. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", BUSY_SECONDS)
    .with_retry_after(BUSY_SECONDS)
}

/// Khoá đếm của [`reserve`](LoginThrottle::reserve) (khoá nội bộ do module dựng, vd theo ID tài khoản); kernel băm
/// trước khi lưu.
fn key(email: &str) -> String {
    format!("login:{}", email.trim().to_lowercase())
}

/// Khoá đếm của cả một email khi đăng nhập. Không gian khoá RIÊNG với [`key`]: ô email của đăng nhập là chuỗi người gọi
/// tuỳ ý gõ, không được trùng khoá nội bộ theo tài khoản (mật khẩu hiện tại, mã MFA) — không thì người lạ đăng nhập
/// sai với "email" là khoá nội bộ của người khác và khoá các bước đó của họ.
fn login_key(email: &str) -> String {
    format!("login-email:{}", email.trim().to_lowercase())
}

/// Khoá đếm của cặp email + mạng (`-`: không biết địa chỉ): một địa chỉ IPv4, hay khối IPv6 /56 — không theo địa chỉ
/// IPv6 đúng hay /64: một khách hàng IPv6 thường được cấp cả /56 (256 khối /64), xoay khối trong đó không mở thêm lượt.
fn pair_key(email: &str, ip: Option<IpAddr>) -> String {
    let block = match ip {
        Some(ip) => autoxide_kernel::unstable::throttle::address_key("login-ip", network(ip)),
        None => "login-ip:-".to_owned(),
    };
    format!("{block}|{}", email.trim().to_lowercase())
}

/// Địa chỉ đại diện cho mạng của `ip`: IPv4 (kể cả IPv4 viết dạng IPv6) giữ nguyên; IPv6 bỏ 72 bit cuối (còn /56).
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) if v6.to_ipv4_mapped().is_none() => {
            let masked = u128::from(v6) & (u128::MAX << 72);
            IpAddr::V6(std::net::Ipv6Addr::from(masked))
        }
        other => other,
    }
}

/// Dấu "mạng đã đăng nhập đúng" của cặp `pair`.
fn known_key(pair: &str, password_hash: &str) -> String {
    // Chỉ một đoạn dấu vân tay: khoá đếm (đã băm HMAC trước khi lưu) không cần cả hash.
    let fingerprint = autoxide_kernel::secret::sha256(password_hash);
    format!("known|{}|{pair}", fingerprint.get(..16).unwrap_or(&fingerprint))
}

/// Khoá đếm lần sai của một tài khoản đã biết (mật khẩu hiện tại, mã MFA): theo ID, không theo
/// email — không ghi email thô làm khoá, và người dùng cuối chỉ có số điện thoại (email rỗng) không dùng
/// chung một bộ đếm.
pub(super) fn account_key(user_id: uuid::Uuid) -> String {
    format!("account:{user_id}")
}

/// Khoá đếm lần sai đăng nhập của `email` trong loại tài khoản `realm`. Chuẩn hoá email TRƯỚC khi ghép tiền tố:
/// cách viết khác của cùng một email (khoảng trắng, hoa thường) tra ra cùng tài khoản nên phải dùng chung bộ đếm.
pub(super) fn throttle_key(realm: autoxide_kernel::access::Realm, email: &str) -> String {
    let email = autoxide_kernel::unstable::email::normalize(email);
    match realm {
        // Tiền tố theo loại tài khoản cho cả hai: "email" `end_user:…` của nhân sự không trùng bộ đếm của người dùng cuối.
        autoxide_kernel::access::Realm::Staff => format!("staff:{email}"),
        autoxide_kernel::access::Realm::EndUser => format!("end_user:{email}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use autoxide_kernel::error::ErrorKind;
    use autoxide_testkit::TestDatabase;

    async fn throttle(test: &TestDatabase, max_failures: u32) -> (LoginThrottle, TenantContext) {
        let database = crate::testing::database(test).await;
        let throttle = LoginThrottle::new(max_failures, Duration::from_secs(15 * 60)).unwrap();
        (throttle, TenantContext::default_on(database))
    }

    #[tokio::test]
    async fn sai_qua_so_lan_thi_khoa_roi_dung_thi_quen() {
        TestDatabase::run(async |test| {
            let (throttle, tenant) = throttle(test, 3).await;

            // Ba lượt đầu được kiểm (dù sai); lượt thứ tư bị khoá.
            for _ in 0..3 {
                throttle.reserve(&tenant, "Ada@Example.com").await.unwrap();
            }
            let error = throttle.reserve(&tenant, " ADA@example.com").await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::TooManyRequests);
            assert_eq!(error.code(), "auth.login_throttled");
            let wait = error.retry_after().unwrap();
            assert!((899..=900).contains(&wait), "{wait}");
            // Email khác không bị ảnh hưởng.
            throttle.check(&tenant, "bob@example.com").await.unwrap();

            throttle.clear(&tenant, "ada@example.com").await.unwrap();
            throttle.check(&tenant, "ada@example.com").await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Nhiều lần thử bắn cùng lúc: không bao giờ quá `max_failures` lượt được kiểm, và
    /// email bị khoá sau đó — trên cả hai database.
    #[tokio::test]
    async fn thu_dong_thoi_khong_vuot_so_lan_cho_phep() {
        TestDatabase::run(async |test| {
            let (throttle, tenant) = throttle(test, 5).await;
            let throttle = Arc::new(throttle);

            let attempts: Vec<_> = (0..40)
                .map(|_| {
                    let (throttle, tenant) = (throttle.clone(), tenant.clone());
                    let tenant = tenant.clone();
                    tokio::spawn(async move { throttle.reserve(&tenant, "ada@example.com").await })
                })
                .collect();
            let mut allowed = 0;
            for attempt in attempts {
                if attempt.await.unwrap().is_ok() {
                    allowed += 1;
                }
            }

            assert!(allowed <= 5, "{allowed} attempts got through");
            assert!(throttle.check(&tenant, "ada@example.com").await.is_err());
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
#[path = "throttle_tests.rs"]
mod login_tests;
