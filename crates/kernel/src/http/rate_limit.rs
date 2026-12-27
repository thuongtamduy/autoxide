//! Rate limiting: limits the number of requests from each client address.
//!
//! The GCRA algorithm (Generic Cell Rate Algorithm - a "token bucket" style calculation that needs to
//! remember only ONE timestamp per client): each request pushes the "theoretical arrival time of the next
//! request" (`tat`) forward by an `interval` (= 1 minute / requests per minute). A request is rejected when
//! that timestamp is more than `tolerance` (= `interval` × (burst − 1)) ahead of the present - meaning the
//! client has used up its burst allowance and is sending faster than the permitted rate.
//!
//! Counting is in each process's memory: with several servers, each server counts separately. That is
//! enough to stop one client from bursting; stopping password guessing is the job of login throttling
//! (counted in the database, shared by all servers). The per-API-key limit can be counted jointly through
//! the database when `AUTOXIDE_HTTP_RATE_LIMIT_STORE=database` (`rate_limit_store`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use uuid::Uuid;

use super::client::ClientIp;
use crate::access::{Authenticator, Principal};
use crate::config::RateLimit;
use crate::error::{Error, RateLimitPolicy};

/// Cleans up clients that have gone "cold" after this many requests.
const PRUNE_EVERY: u64 = 1024;

pub(super) struct RateLimiter {
    cells: Gcra<IpAddr>,
    policy: RateLimitPolicy,
}

/// The GCRA counter for any kind of key (`K`: client address, API key ID...).
//
// `K: Eq + Hash + Copy`: khoá làm chìa của `HashMap` và chép được rẻ (như `IpAddr`, `Uuid`).
struct Gcra<K> {
    interval: Duration,
    tolerance: Duration,
    // `Mutex` của thư viện chuẩn (không phải của tokio): đoạn giữ khoá rất ngắn và
    // không có `await` bên trong, nên khoá chặn kiểu thường là đúng và nhanh hơn.
    clients: Mutex<HashMap<K, Instant>>,
    requests: AtomicU64,
}

impl<K: Eq + std::hash::Hash + Copy> Gcra<K> {
    /// `None` when disabled (`per_minute = 0`).
    fn new(limit: RateLimit) -> Option<Self> {
        if limit.per_minute == 0 {
            return None;
        }
        let interval = Duration::from_secs(60) / limit.per_minute;
        Some(Gcra {
            interval,
            tolerance: interval * (limit.burst - 1),
            clients: Mutex::new(HashMap::new()),
            requests: AtomicU64::new(0),
        })
    }

    fn check(&self, client: K, now: Instant) -> Decision {
        let Ok(mut clients) = self.clients.lock() else {
            // Khoá chỉ "hỏng" khi một thread panic lúc đang giữ nó; không chặn ai cả còn hơn chặn tất cả.
            return Decision::Allow;
        };
        if self.requests.fetch_add(1, Ordering::Relaxed).is_multiple_of(PRUNE_EVERY) {
            // Mốc đã lùi về quá khứ thì client như mới: bỏ đi cho bảng không phình.
            clients.retain(|_, tat| *tat > now);
        }
        let tat = clients.get(&client).copied().unwrap_or(now).max(now);
        let ahead = tat - now;
        if ahead > self.tolerance {
            return Decision::Deny(ahead - self.tolerance);
        }
        clients.insert(client, tat + self.interval);
        Decision::Allow
    }

    /// What is left for `client` now, without counting a request: the number of further requests accepted right
    /// now, and how long until the whole burst is back (for the `RateLimit` header). `None` when unknown.
    //
    // Đọc sau khi request chạy xong, nên đã gồm mọi lượt tính thêm trong lúc chạy (`charge`).
    fn remaining(&self, client: K, now: Instant) -> Option<(u32, Duration)> {
        // Khoá hỏng: không biết còn bao nhiêu thì không gửi header (gửi `a=0` thì client làm đúng chuẩn tưởng đã
        // hết hạn mức).
        let clients = self.clients.lock().ok()?;
        let ahead = clients.get(&client).copied().unwrap_or(now).max(now) - now;
        // Request kế được nhận khi `ahead ≤ tolerance`, mỗi request đẩy `ahead` thêm một `interval`: còn
        // `(tolerance − ahead) / interval + 1` lượt; hết lượt thì báo bao lâu nữa request kế được nhận.
        Some(match self.tolerance.checked_sub(ahead) {
            Some(room) => {
                let more = room.as_nanos() / self.interval.as_nanos().max(1);
                (u32::try_from(more + 1).unwrap_or(u32::MAX), ahead)
            }
            None => (0, ahead - self.tolerance),
        })
    }
}

impl<K: Eq + std::hash::Hash + Copy> Gcra<K> {
    /// Charges `units` more requests to a request already let through (an expensive one), pushing the client's next
    /// allowed time by `units` intervals. Allowed while that time is at most one interval past the burst tolerance
    /// (the most a request just admitted can leave); other requests from the same client admitted in between can push
    /// it further, and then this is denied.
    fn charge(&self, client: K, units: u32, now: Instant) -> Decision {
        let Ok(mut clients) = self.clients.lock() else {
            return Decision::Allow;
        };
        let tat = clients.get(&client).copied().unwrap_or(now).max(now);
        let ahead = tat - now;
        // Request đang chạy đã được lớp ngoài nhận (đẩy `tat` thêm một `interval`): còn trong trạng thái đó thì được.
        let room = self.tolerance + self.interval;
        if ahead > room {
            return Decision::Deny(ahead - room);
        }
        clients.insert(client, tat + self.interval * units);
        Decision::Allow
    }
}

impl<K: Eq + std::hash::Hash + Copy> Gcra<K> {
    /// Takes back one request of `client` let through before.
    fn uncount(&self, client: K) {
        if let Ok(mut clients) = self.clients.lock()
            && let Some(tat) = clients.get_mut(&client)
        {
            // Mốc lùi quá khứ thì như client mới (`check` lấy giá trị lớn hơn của mốc và hiện tại).
            *tat = tat.checked_sub(self.interval).unwrap_or(*tat);
        }
    }

    /// Counts a request that was already served, whatever is left: unlike [`charge`](Self::charge) nothing is refused here, so
    /// nothing may go uncounted either. Requests served at once can add up to more than the burst; the client then waits at most
    /// a minute more.
    fn recount(&self, client: K, now: Instant) {
        let Ok(mut clients) = self.clients.lock() else { return };
        let tat = clients.get(&client).copied().unwrap_or(now).max(now);
        let latest = now + self.tolerance + Duration::from_secs(60);
        clients.insert(client, (tat + self.interval).min(latest).max(tat));
    }
}

/// In the extensions of a request the limit per address let through: lets the route take it back, when the route has a
/// limit of its own that fits better.
#[derive(Clone)]
pub(crate) struct CountedRequest {
    limiter: Arc<RateLimiter>,
    client: IpAddr,
}

impl CountedRequest {
    /// Do not count this request against its address, once [`Exemption::settle`] says that another limit counted it. Call it
    /// once.
    pub(crate) fn uncount(&self) -> Exemption {
        self.limiter.cells.uncount(self.client);
        Exemption(Some(self.clone()))
    }
}

/// A request taken back from the limit per address, until dropped: it is then counted there after all, unless another limit
/// did ([`settle`](Self::settle)). So a request no limit counted is impossible, whatever way it ends.
//
// `Drop` chạy ở mọi đường ra (trả lỗi, `?`, client ngắt giữa chừng nên future bị huỷ): không phải nhớ từng nhánh.
#[must_use = "dropping it counts the request again"]
pub(crate) struct Exemption(Option<CountedRequest>);

impl Exemption {
    /// Another limit counted the request.
    pub(crate) fn settle(&mut self) {
        self.0 = None;
    }
}

impl Drop for Exemption {
    fn drop(&mut self) {
        if let Some(counted) = &self.0 {
            counted.limiter.cells.recount(counted.client, Instant::now());
        }
    }
}

/// The outcome of evaluating a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Allow,
    /// Rejected; the client should wait this long.
    Deny(Duration),
}

impl RateLimiter {
    /// `None` when rate limiting is disabled (`per_minute = 0`).
    pub(super) fn new(limit: RateLimit) -> Option<Self> {
        Gcra::new(limit).map(|cells| RateLimiter {
            cells,
            policy: super::rate_limit_headers::gcra_policy("address", limit),
        })
    }

    /// Charges `units` more requests to a request from `client` already let through (see `Gcra::charge`); `Some(wait)`
    /// when the client has no room left (answer with [`refused`]). An unknown address is not limited.
    pub(super) fn charge(&self, client: Option<&ClientIp>, units: u32) -> Option<Duration> {
        let client = client.and_then(|ip| ip.0).map(group)?;
        match self.cells.charge(client, units, Instant::now()) {
            Decision::Allow => None,
            Decision::Deny(wait) => Some(wait),
        }
    }

    /// Evaluates one request from `client` at time `now`.
    fn check(&self, client: IpAddr, now: Instant) -> Decision {
        self.cells.check(client, now)
    }
}

/// Groups IPv6 addresses by /64 block: a machine usually owns the whole block, and changing address within
/// the block does not count as a new client. An IPv4 address written as IPv6 (`::ffff:a.b.c.d`, when the
/// server listens on `[::]`) is treated as IPv4 - otherwise every IPv4 client would fall into the same
/// `::/64` block and one client would get the whole group blocked.
fn group(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            IpAddr::V6(Ipv6Addr::new(
                segments[0],
                segments[1],
                segments[2],
                segments[3],
                0,
                0,
                0,
                0,
            ))
        }
        v4 => v4,
    }
}

/// The per-API-key limit: wraps the authenticator, counting one request each time an API key is
/// authenticated (REST's `Principal` extractor, MCP's authentication layer - once per request). A request
/// using a login session is not counted here (the per-address limit already applies).
pub(super) struct ApiKeyLimited {
    inner: Arc<dyn Authenticator>,
    counter: KeyCounter,
    policy: RateLimitPolicy,
}

/// Where the per-API-key limit is counted.
enum KeyCounter {
    /// Each process counts separately.
    Memory(Gcra<Uuid>),
    /// Counted jointly through the database, in batches.
    Database(super::rate_limit_store::SharedCounter),
}

impl ApiKeyLimited {
    /// Wraps `inner` with the limit `limit`, counted in memory; when disabled (`per_minute = 0`) it returns
    /// `inner` unchanged.
    #[cfg(test)]
    fn wrap(inner: Arc<dyn Authenticator>, limit: RateLimit) -> Arc<dyn Authenticator> {
        Self::wrap_in(inner, limit, None)
    }

    /// Wraps `inner` with the limit `limit`; with a `registry` it counts jointly through the default
    /// tenant's database, otherwise in memory. When disabled (`per_minute = 0`) it returns `inner`
    /// unchanged.
    pub(super) fn wrap_in(
        inner: Arc<dyn Authenticator>,
        limit: RateLimit,
        registry: Option<crate::tenancy::DatabaseRegistry>,
    ) -> Arc<dyn Authenticator> {
        let (counter, policy) = match registry {
            Some(registry) => (
                super::rate_limit_store::SharedCounter::new(limit, registry)
                    .map(KeyCounter::Database),
                super::rate_limit_headers::window_policy("api-key", limit),
            ),
            None => (
                Gcra::new(limit).map(KeyCounter::Memory),
                super::rate_limit_headers::gcra_policy("api-key", limit),
            ),
        };
        match counter {
            Some(counter) => Arc::new(ApiKeyLimited { inner, counter, policy }),
            None => inner,
        }
    }
}

#[async_trait::async_trait]
impl Authenticator for ApiKeyLimited {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        hint: &crate::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        let principal = self.inner.authenticate(authorization, hint).await?;
        let Some(key) = principal.credential_id() else { return Ok(principal) };
        let decision = match &self.counter {
            KeyCounter::Memory(cells) => cells.check(key, Instant::now()),
            KeyCounter::Database(shared) => shared.check(principal.tenant_id(), key).await,
        };
        if let Decision::Deny(wait) = decision {
            metrics::counter!("http_api_key_rate_limited_total").increment(1);
            let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            return Err(Error::too_many_requests(
                "rate_limited",
                "Too many requests with this API key. Wait {seconds} seconds, then retry; send \
                 requests more slowly to avoid this.",
            )
            .with_param("seconds", seconds)
            .with_retry_after(seconds)
            .with_rate_limit(self.policy));
        }
        Ok(principal)
    }

    async fn enter(
        &self,
        principal: &Principal,
        target: &crate::tenancy::TenantContext,
        hint: &crate::tenancy::TenantHint,
    ) -> Result<Option<Principal>, Error> {
        self.inner.enter(principal, target, hint).await
    }

    fn decides_entry(&self) -> bool {
        self.inner.decides_entry()
    }

    async fn principal_of(
        &self,
        tenant: &crate::tenancy::TenantContext,
        user_id: uuid::Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.inner.principal_of(tenant, user_id).await
    }

    async fn acting_principal_of(
        &self,
        tenant: &crate::tenancy::TenantContext,
        user_id: uuid::Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.inner.acting_principal_of(tenant, user_id).await
    }

    async fn credential_active(
        &self,
        tenant: &crate::tenancy::TenantContext,
        credential: Uuid,
    ) -> Result<bool, Error> {
        self.inner.credential_active(tenant, credential).await
    }

    async fn session_active(
        &self,
        tenant: &crate::tenancy::TenantContext,
        user_id: Uuid,
        session: Uuid,
    ) -> Result<bool, Error> {
        self.inner.session_active(tenant, user_id, session).await
    }

    async fn role_exists(
        &self,
        tenant: &crate::tenancy::TenantContext,
        role: Uuid,
    ) -> Result<Option<bool>, Error> {
        self.inner.role_exists(tenant, role).await
    }
}

/// The HTTP layer: rejects with 429 `rate_limited` and `Retry-After`; every counted response carries the
/// `RateLimit-Policy` / `RateLimit` headers of policy `address`.
pub(super) async fn limit(
    limiter: Option<Arc<RateLimiter>>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(limiter) = limiter else {
        return next.run(request).await;
    };
    // Health check do hệ thống vận hành gọi liên tục: không đếm.
    if request.uri().path().starts_with("/health/") {
        return next.run(request).await;
    }
    // Địa chỉ do lớp `client::attach` giải (theo số proxy tin cậy). Không biết địa chỉ
    // client (vd request không đi qua socket) thì không giới hạn.
    let Some(client) = request.extensions().get::<ClientIp>().and_then(|ip| ip.0).map(group) else {
        return next.run(request).await;
    };
    if let Decision::Deny(wait) = limiter.check(client, Instant::now()) {
        return refused(&limiter, wait).into_response();
    }
    request.extensions_mut().insert(CountedRequest { limiter: limiter.clone(), client });
    let mut response = next.run(request).await;
    // Request đã bị từ chối bên trong vì tính thêm (`refused`): lỗi đã mang mục `address` của nó.
    let reported =
        response.headers().get_all(super::rate_limit_headers::RATE_LIMIT).iter().any(|value| {
            value.as_bytes().starts_with(format!("\"{}\"", limiter.policy.name).as_bytes())
        });
    // Bản nháp: tránh gửi ở 3xx (client có thể chần chừ không theo chuyển hướng). Trạng thái đọc SAU khi request
    // chạy, để gồm cả lượt tính thêm cho request nặng.
    if !reported
        && !response.status().is_redirection()
        && let Some((available, full)) = limiter.cells.remaining(client, Instant::now())
    {
        let seconds = full.as_secs() + u64::from(full.subsec_nanos() > 0);
        super::rate_limit_headers::append(
            response.headers_mut(),
            limiter.policy,
            available,
            seconds,
        );
    }
    response
}

/// The `429 rate_limited` error for a client that must wait `wait`.
pub(super) fn refused(limiter: &RateLimiter, wait: Duration) -> Error {
    metrics::counter!("http_rate_limited_total").increment(1);
    // Làm tròn lên: chờ đúng số giây báo thì chắc chắn được nhận.
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    Error::too_many_requests(
        "rate_limited",
        "Too many requests from your address. Wait {seconds} seconds, then retry; send \
         requests more slowly to avoid this.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
    .with_rate_limit(limiter.policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limiter(per_minute: u32, burst: u32) -> RateLimiter {
        RateLimiter::new(RateLimit { per_minute, burst }).unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// A fake authenticator: the token is the API key's ID (or `session` for a login session).
    struct Keys;

    #[async_trait::async_trait]
    impl Authenticator for Keys {
        async fn authenticate(
            &self,
            authorization: Option<&str>,
            _: &crate::tenancy::TenantHint,
        ) -> Result<Principal, Error> {
            let principal = Principal::new(Uuid::from_u128(1), Vec::<String>::new());
            Ok(match authorization {
                Some("session") | None => principal,
                Some(key) => principal.via_api_key(key.parse().map_err(Error::internal)?),
            })
        }
    }

    #[tokio::test]
    async fn api_key_dem_rieng_tung_key_phien_dang_nhap_khong_dem() {
        let limited = ApiKeyLimited::wrap(Arc::new(Keys), RateLimit { per_minute: 60, burst: 2 });
        let (a, b) = (Uuid::from_u128(10).to_string(), Uuid::from_u128(11).to_string());
        for _ in 0..2 {
            limited.authenticate(Some(&a), &crate::tenancy::TenantHint::none()).await.unwrap();
        }
        let error =
            limited.authenticate(Some(&a), &crate::tenancy::TenantHint::none()).await.unwrap_err();
        assert_eq!((error.code(), error.retry_after()), ("rate_limited", Some(1)));
        let policy = RateLimitPolicy { name: "api-key", quota: 2, window: 2 };
        assert_eq!(error.rate_limit(), Some(policy));
        // Key khác vẫn chạy; phiên đăng nhập không bị đếm.
        limited.authenticate(Some(&b), &crate::tenancy::TenantHint::none()).await.unwrap();
        for _ in 0..5 {
            limited
                .authenticate(Some("session"), &crate::tenancy::TenantHint::none())
                .await
                .unwrap();
        }
        // Tắt: trả nguyên bộ xác thực.
        let off = ApiKeyLimited::wrap(Arc::new(Keys), RateLimit { per_minute: 0, burst: 1 });
        for _ in 0..5 {
            off.authenticate(Some(&a), &crate::tenancy::TenantHint::none()).await.unwrap();
        }
    }

    /// A fake authenticator whose standing principal (`principal_of`) and acting principal
    /// (`acting_principal_of`) differ, to tell which one a wrapper forwards.
    struct TwoFaces;

    #[async_trait::async_trait]
    impl Authenticator for TwoFaces {
        async fn authenticate(
            &self,
            _: Option<&str>,
            _: &crate::tenancy::TenantHint,
        ) -> Result<Principal, Error> {
            Ok(Principal::new(Uuid::from_u128(1), Vec::<String>::new()))
        }

        async fn principal_of(
            &self,
            _: &crate::tenancy::TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            Ok(Some(Principal::new(user_id, ["standing".to_owned()])))
        }

        async fn acting_principal_of(
            &self,
            _: &crate::tenancy::TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            Ok(Some(Principal::new(user_id, ["acting".to_owned()])))
        }

        async fn credential_active(
            &self,
            _: &crate::tenancy::TenantContext,
            _: Uuid,
        ) -> Result<bool, Error> {
            Ok(true)
        }

        async fn session_active(
            &self,
            _: &crate::tenancy::TenantContext,
            _: Uuid,
            _: Uuid,
        ) -> Result<bool, Error> {
            Ok(true)
        }
    }

    // Lớp giới hạn API key bọc ngoài bộ xác thực thật: nó phải chuyển `acting_principal_of` vào trong,
    // không rơi về mặc định của trait (gọi `principal_of`) — nếu không, luật tự động chạy ngoài khung giờ
    // của membership vẫn mang đủ quyền.
    #[tokio::test]
    async fn api_key_limited_chuyen_tiep_acting_principal_of() {
        use crate::database::Database;
        use crate::tenancy::{MAIN_PLACEMENT, TenantContext, TenantId, TenantStatus};
        let tenant = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "acme",
            "Acme",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            Database::detached(),
        );
        let limited =
            ApiKeyLimited::wrap(Arc::new(TwoFaces), RateLimit { per_minute: 60, burst: 2 });
        let user = Uuid::from_u128(7);
        let acting = limited.acting_principal_of(&tenant, user).await.unwrap().unwrap();
        assert_eq!(acting.permissions(), ["acting"]);
        let standing = limited.principal_of(&tenant, user).await.unwrap().unwrap();
        assert_eq!(standing.permissions(), ["standing"]);
        // Mặc định của trait là `false` (đóng): lớp bọc không chuyển tiếp thì mọi job bắt đầu bằng key / phiên
        // bị từ chối dù key, phiên còn sống.
        assert!(limited.credential_active(&tenant, user).await.unwrap());
        assert!(limited.session_active(&tenant, user, user).await.unwrap());
    }

    /// Nhiều request vào cùng lúc được trả lượt trước khi biết kết cục, rồi mọi cái bị tính lại: không cái nào mất, dù tổng vượt xa mức
    /// dồn. Địa chỉ bị chặn theo đúng số đã gửi, nhưng không quá một phút sau mức dồn.
    #[test]
    fn tinh_lai_khong_mat_request_nao() {
        let start = Instant::now();
        let after = |millis: u64| start + Duration::from_millis(millis);
        let client = IpAddr::from([198, 51, 100, 1]);
        // 600 request mỗi phút (0,1 giây một request), dồn 60.
        for (sent, blocked, free) in [(300, 23_900, 24_200), (5000, 59_900, 60_100)] {
            let limiter = limiter(600, 60);
            for _ in 0..sent {
                assert_eq!(limiter.check(client, start), Decision::Allow);
                limiter.cells.uncount(client);
            }
            for _ in 0..sent {
                limiter.cells.recount(client, start);
            }
            assert!(matches!(limiter.check(client, after(blocked)), Decision::Deny(_)), "{sent}");
            assert_eq!(limiter.check(client, after(free)), Decision::Allow, "{sent}");
        }
        // Mốc đã xa hơn thế (request nặng ở trần rất thấp) thì không bị kéo gần lại.
        let slow = limiter(1, 12);
        assert_eq!(slow.check(client, start), Decision::Allow);
        assert_eq!(slow.cells.charge(client, 19, start), Decision::Allow);
        slow.cells.recount(client, start);
        assert!(matches!(slow.check(client, after(120_000)), Decision::Deny(_)));
    }

    #[test]
    fn tinh_them_luot_cho_request_nang() {
        // 600/phút, burst 60: mỗi lần tính thêm 19 lượt; ba lần liền được, lần thứ tư phải chờ.
        let limiter = limiter(600, 60);
        let client = ip("203.0.113.9");
        let now = Instant::now();
        for _ in 0..3 {
            assert_eq!(limiter.check(client, now), Decision::Allow);
            assert_eq!(limiter.cells.charge(client, 19, now), Decision::Allow);
        }
        // Lần thứ tư bị chặn (ở lớp ngoài hay lúc tính thêm).
        let fourth = match limiter.check(client, now) {
            Decision::Allow => limiter.cells.charge(client, 19, now),
            denied => denied,
        };
        assert!(matches!(fourth, Decision::Deny(_)));
        // Một phút sau: đủ chỗ cho ~30 lần nặng mỗi phút (600 / 20), tức lại được.
        let later = now + Duration::from_secs(60);
        assert_eq!(limiter.check(client, later), Decision::Allow);
        assert_eq!(limiter.cells.charge(client, 19, later), Decision::Allow);
    }

    #[test]
    fn tat_thi_khong_co_bo_gioi_han() {
        assert!(RateLimiter::new(RateLimit { per_minute: 0, burst: 10 }).is_none());
    }

    #[test]
    fn cho_gui_don_toi_burst_roi_theo_toc_do() {
        // 60 request/phút = 1 request/giây, gửi dồn được 3.
        let limiter = limiter(60, 3);
        let start = Instant::now();
        let client = ip("203.0.113.7");

        for _ in 0..3 {
            assert_eq!(limiter.check(client, start), Decision::Allow);
        }
        assert_eq!(limiter.check(client, start), Decision::Deny(Duration::from_secs(1)));
        // Một giây sau có thêm đúng một lượt.
        let later = start + Duration::from_secs(1);
        assert_eq!(limiter.check(client, later), Decision::Allow);
        assert!(matches!(limiter.check(client, later), Decision::Deny(_)));
        // Client khác không bị ảnh hưởng.
        assert_eq!(limiter.check(ip("203.0.113.8"), start), Decision::Allow);
    }

    #[test]
    fn con_lai_bao_nhieu_va_bao_lau_thi_day_lai() {
        // 60 request/phút, dồn 3: sau request đầu còn 2, đầy lại sau 1 giây.
        let limiter = limiter(60, 3);
        let start = Instant::now();
        let client = ip("203.0.113.9");
        let after = |expected: (u32, u64)| {
            assert_eq!(limiter.check(client, start), Decision::Allow);
            let (available, seconds) = expected;
            assert_eq!(
                limiter.cells.remaining(client, start),
                Some((available, Duration::from_secs(seconds)))
            );
        };
        after((2, 1));
        after((1, 2));
        // Hết lượt: báo bao lâu nữa request kế được nhận.
        after((0, 1));
        assert_eq!(limiter.check(client, start), Decision::Deny(Duration::from_secs(1)));
        // Request nặng tính thêm: trạng thái đọc sau đó gồm cả lượt tính thêm.
        let other = ip("203.0.113.10");
        assert_eq!(limiter.check(other, start), Decision::Allow);
        assert_eq!(limiter.cells.charge(other, 1, start), Decision::Allow);
        assert_eq!(limiter.cells.remaining(other, start), Some((1, Duration::from_secs(2))));
        assert_eq!(limiter.policy, RateLimitPolicy { name: "address", quota: 3, window: 3 });
    }

    #[test]
    fn ipv6_cung_khoi_64_tinh_la_mot_client() {
        assert_eq!(group(ip("2001:db8:1:2:aaaa::1")), group(ip("2001:db8:1:2:bbbb::9")));
        assert_ne!(group(ip("2001:db8:1:2::1")), group(ip("2001:db8:1:3::1")));
        assert_eq!(group(ip("192.0.2.1")), ip("192.0.2.1"));
        // IPv4 viết dạng IPv6: mỗi địa chỉ IPv4 vẫn là một client.
        assert_eq!(group(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
        assert_ne!(group(ip("::ffff:192.0.2.1")), group(ip("::ffff:192.0.2.2")));
    }

    #[test]
    fn client_nguoi_duoc_don_khoi_bang() {
        let limiter = limiter(60, 1);
        let start = Instant::now();
        limiter.check(ip("192.0.2.1"), start);
        // Lần dọn chạy ở request thứ PRUNE_EVERY + 1, lúc client cũ đã nguội.
        limiter.cells.requests.store(PRUNE_EVERY, Ordering::Relaxed);

        limiter.check(ip("192.0.2.2"), start + Duration::from_secs(5));

        let clients = limiter.cells.clients.lock().unwrap();
        assert!(!clients.contains_key(&ip("192.0.2.1")));
        assert!(clients.contains_key(&ip("192.0.2.2")));
    }
}
