//! Chốt của tìm công khai (PT-15): tìm theo ý nghĩa tốn CPU và gọi nhà cung cấp; tìm theo chữ đi qua chỉ mục từ có trần
//! thời gian câu lệnh riêng (`publishing::words`). Ba chốt, trong bộ nhớ của từng
//! tiến trình:
//!
//! - số lượt tìm công khai chạy cùng lúc (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_CONCURRENCY`): hết chỗ thì trả 429 ngay, không
//!   xếp hàng giữ kết nối;
//! - số lượt mỗi phút của một địa chỉ (`AUTOXIDE_CONTENT_PUBLIC_SEARCH_PER_ADDRESS_PER_MINUTE`, theo
//!   `throttle::address_key`: một IPv4, hay một khối /64 của IPv6);
//! - trần thời gian trả lời ([`TIMEOUT`]): quá thì trả 503. Lượt tìm chạy trong task riêng giữ chỗ tới khi việc xong
//!   thật (câu truy vấn đang chạy, việc tính vector) — chỗ phản ánh tải thật, không phải số request đang chờ trả lời.
//!   Phần tìm theo ý nghĩa có trần riêng ngắn hơn ([`MEANING_BUDGET`]); quá thì lùi về kết quả theo chữ.
//!
//! Đếm trong bộ nhớ là đủ cho mục đích này (giữ máy chủ không nghẽn); nhiều tiến trình thì mỗi tiến trình một chốt.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::PlacementId;
use autoxide_kernel::unstable::throttle::address_key;

/// Trần thời gian trả lời một lượt tìm công khai.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(3);
/// Trần của phần tìm theo ý nghĩa (gọi mô hình tính vector, nạp index): quá thì chỉ trả kết quả theo chữ.
pub(crate) const MEANING_BUDGET: Duration = Duration::from_millis(1500);
/// Cửa sổ đếm theo địa chỉ.
const WINDOW: Duration = Duration::from_secs(60);
/// Bảng đếm có chừng này mục thì dọn các cửa sổ đã qua — tối đa mỗi giây một lần, không mỗi lượt.
const SWEEP_ABOVE: usize = 1024;
/// Trần cứng số địa chỉ đang đếm: vẫn đầy sau khi dọn thì bắt đầu lại bảng (rất hiếm; người dùng nhiều khối địa chỉ
/// tới vậy đã có nhiều lượt hơn trần theo địa chỉ cho mỗi khối).
const MAX_ADDRESSES: usize = 100_000;

#[derive(Default)]
pub(crate) struct PublicLimits {
    /// Số lượt đang chạy theo database (placement): mỗi placement một pool đọc, trần tính theo pool đó.
    running: Mutex<HashMap<PlacementId, Arc<AtomicU32>>>,
    // `Mutex` của thư viện chuẩn: giữ khoá rất ngắn, không có `await` bên trong.
    by_address: Mutex<Counts>,
    /// Database đã ghi log "trần tự hạ" (mỗi database một lần mỗi tiến trình, không mỗi lượt).
    lowered: Mutex<HashSet<PlacementId>>,
}

#[derive(Default)]
struct Counts {
    windows: HashMap<String, (Instant, u32)>,
    swept_at: Option<Instant>,
}

/// Một chỗ chạy đang giữ; trả lại khi bị huỷ (`Drop`) — kể cả khi lượt tìm lỗi hay panic. Sở hữu bộ đếm (`Arc`) để đi
/// theo task chạy lượt tìm tới khi việc xong, sau cả lúc request đã nhận 503 hay client đã ngắt.
pub(crate) struct Slot(Arc<AtomicU32>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl PublicLimits {
    /// Giữ một chỗ chạy trên database `placement` (tối đa `concurrency` lượt cùng lúc trên database đó) rồi tính một
    /// lượt của địa chỉ `ip` (không biết địa chỉ: không đếm); lỗi 429 khi vượt. Hết chỗ thì không tính lượt của địa chỉ
    /// (người đọc không mất lượt vì máy chủ bận).
    pub(crate) fn admit(
        &self,
        placement: PlacementId,
        ip: Option<IpAddr>,
        per_address: u32,
        concurrency: u32,
    ) -> Result<Slot, Error> {
        let running = match self.running.lock() {
            Ok(mut running) => Arc::clone(running.entry(placement).or_default()),
            // Mutex hỏng (một thread panic khi giữ): không chặn tìm, dùng một bộ đếm riêng.
            Err(_) => Arc::new(AtomicU32::new(0)),
        };
        // Tăng trước rồi kiểm: hai lượt cùng lúc không cùng thấy còn một chỗ.
        if running.fetch_add(1, Ordering::AcqRel) >= concurrency {
            running.fetch_sub(1, Ordering::AcqRel);
            return Err(Error::too_many_requests(
                "content.public_search_busy",
                "Too many searches are running right now. Try again in a moment.",
            )
            .with_retry_after(1));
        }
        let slot = Slot(running);
        if let Some(ip) = ip {
            // Lỗi thì `slot` bị huỷ ở đây, chỗ được trả lại.
            self.count(&address_key("content-public-search", ip), per_address)?;
        }
        Ok(slot)
    }

    /// `true` lần đầu gọi cho database `placement` (để ghi log trần tự hạ đúng một lần), `false` các lần sau.
    pub(crate) fn first_lowered(&self, placement: PlacementId) -> bool {
        self.lowered.lock().is_ok_and(|mut lowered| lowered.insert(placement))
    }

    fn count(&self, key: &str, limit: u32) -> Result<(), Error> {
        let now = Instant::now();
        let Ok(mut counts) = self.by_address.lock() else { return Ok(()) };
        let Counts { windows, swept_at } = &mut *counts;
        if windows.len() >= SWEEP_ABOVE
            && swept_at.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1))
        {
            windows.retain(|_, (start, _)| now.saturating_duration_since(*start) < WINDOW);
            *swept_at = Some(now);
        }
        if windows.len() >= MAX_ADDRESSES && !windows.contains_key(key) {
            windows.clear();
        }
        let entry = windows.entry(key.to_owned()).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= limit {
            let wait =
                WINDOW.saturating_sub(now.saturating_duration_since(entry.0)).as_secs().max(1);
            return Err(Error::too_many_requests(
                "content.public_search_rate_limited",
                "Too many searches from your network. Try again in {seconds} seconds.",
            )
            .with_param("seconds", wait)
            .with_retry_after(wait));
        }
        entry.1 += 1;
        Ok(())
    }
}

/// Kết nối đọc để dành cho phần còn lại của ứng dụng: tìm và gợi ý công khai cộng lại không dùng quá pool đọc trừ
/// chừng này.
const READ_RESERVE: u32 = 2;

/// Số lượt cùng lúc trên một database có pool đọc `pool` kết nối, cho (tìm kiếm, gợi ý). Trần chung là
/// `min(concurrency, pool − READ_RESERVE)`; pool nhỏ (2–3 kết nối) vẫn để dành ít nhất một kết nối, nên trần chung là 1;
/// pool một kết nối (hay không rõ, 0) không để dành được gì, trần là 1. Trần chung từ 2 thì gợi ý được một phần tư
/// (ít nhất 1), tìm kiếm phần còn lại; trần chung 1 thì cho tìm kiếm, gợi ý 0 chỗ (bộ gợi ý bỏ bài viết và trang).
/// Hai bên không lấy chỗ của nhau.
pub(crate) fn capacities(concurrency: u32, pool: u32) -> (u32, u32) {
    // Để dành `READ_RESERVE`, nhưng không quá `pool − 1`: luôn còn ít nhất một chỗ cho tìm kiếm.
    let reserve = READ_RESERVE.min(pool.saturating_sub(1));
    let total = concurrency.min(pool.saturating_sub(reserve)).max(1);
    if total == 1 {
        return (1, 0);
    }
    let suggest = (total / 4).max(1);
    (total - suggest, suggest)
}

// Ba hàm giữ chỗ của `ContentService` đặt ở đây (cạnh `capacities`), không trong `semantic.rs` đã chạm trần độ dài.
impl crate::service::ContentService {
    /// Số chỗ (tìm kiếm, gợi ý) trên database của khách `tenant` theo
    /// [`capacities`](capacities); trần cấu hình bị hạ theo pool đọc thì ghi log một lần cho
    /// database đó (người vận hành thấy vì sao có 429 sớm hơn cấu hình).
    fn public_capacities(&self, tenant: &TenantContext) -> (u32, u32) {
        let configured = self.config.public_search_concurrency;
        let read_pool = tenant.read_pool_size();
        let (search, suggest) = capacities(configured, read_pool);
        if search + suggest < configured
            && self.search_cache.public_limits.first_lowered(tenant.placement())
        {
            tracing::info!(
                configured,
                read_pool,
                search,
                suggest,
                "public content search concurrency lowered to fit the read pool"
            );
        }
        (search, suggest)
    }

    /// Giữ một chỗ của tìm công khai trên database của khách `tenant` cho người đọc ở địa chỉ `ip` (không biết địa chỉ:
    /// chỉ tính số lượt cùng lúc): 429 khi vượt. Dùng cho `GET /public/search` và danh sách bài có `q`. Số chỗ theo
    /// [`capacities`](capacities): dưới pool đọc của database đó.
    pub(crate) fn admit_public_search(
        &self,
        tenant: &TenantContext,
        ip: Option<std::net::IpAddr>,
    ) -> Result<Slot, Error> {
        let (search, _) = self.public_capacities(tenant);
        self.search_cache.public_limits.admit(
            tenant.placement(),
            ip,
            self.config.public_search_per_address,
            search,
        )
    }

    /// Giữ một chỗ của gợi ý tìm công khai trên database của khách `tenant` (phần riêng của gợi ý trong
    /// [`capacities`](capacities), không đếm theo địa chỉ): 429 khi hết chỗ.
    pub(crate) fn admit_public_suggest(&self, tenant: &TenantContext) -> Result<Slot, Error> {
        let (_, suggest) = self.public_capacities(tenant);
        self.search_cache.suggest_limits.admit(
            tenant.placement(),
            None,
            self.config.public_search_per_address,
            suggest,
        )
    }
}

/// Lỗi khi một lượt tìm công khai vượt [`TIMEOUT`].
pub(crate) fn timed_out() -> Error {
    Error::unavailable(
        "content.public_search_timeout",
        "The search took too long and was stopped. Try a more specific query.",
    )
    .with_retry_after(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: PlacementId = autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT;

    fn ip(text: &str) -> Option<IpAddr> {
        text.parse().ok()
    }

    #[test]
    fn tran_chung_duoi_pool_doc_va_chia_cho_goi_y() {
        // Pool mặc định 10, trần 8: 6 cho tìm, 2 cho gợi ý; để dành 2 kết nối.
        assert_eq!(capacities(8, 10), (6, 2));
        // Pool nhỏ của placement (4): trần hạ còn 2 — 1 tìm, 1 gợi ý.
        assert_eq!(capacities(8, 4), (1, 1));
        // Trần cấu hình nhỏ hơn pool: theo cấu hình.
        assert_eq!(capacities(4, 50), (3, 1));
        // Trần chung từ 2 (pool từ 4, cấu hình từ 2): hai bên đều có chỗ, cộng lại để dành `READ_RESERVE`.
        for pool in 4..=200 {
            for concurrency in 2..=1000 {
                let (search, suggest) = capacities(concurrency, pool);
                assert!(search >= 1 && suggest >= 1);
                assert!(search + suggest <= pool - READ_RESERVE, "{concurrency} {pool}");
            }
        }
    }

    #[test]
    fn pool_nho_van_de_danh_ket_noi() {
        // Pool 3 hay 2: một lượt tìm, gợi ý không có chỗ — còn ít nhất một kết nối cho phần còn lại.
        for pool in 2..=3 {
            for concurrency in 1..=100 {
                let (search, suggest) = capacities(concurrency, pool);
                assert_eq!((search, suggest), (1, 0), "{concurrency} {pool}");
                assert!(search + suggest < pool);
            }
        }
        // Pool một kết nối hay không rõ (0): không để dành được, vẫn một lượt tìm để tìm kiếm không bị tắt hẳn.
        assert_eq!(capacities(8, 1), (1, 0));
        assert_eq!(capacities(8, 0), (1, 0));
        // Trần cấu hình 1: một lượt tìm, không gợi ý.
        assert_eq!(capacities(1, 50), (1, 0));
    }

    #[test]
    fn khong_cho_nao_thi_luon_429() {
        let limits = PublicLimits::default();
        assert_eq!(
            limits.admit(MAIN, None, 100, 0).err().unwrap().code(),
            "content.public_search_busy"
        );
    }

    #[test]
    fn ghi_log_mot_lan_khi_tran_tu_ha() {
        let limits = PublicLimits::default();
        let other = PlacementId::from_uuid(uuid::Uuid::from_u128(7));
        assert!(limits.first_lowered(MAIN));
        assert!(!limits.first_lowered(MAIN));
        assert!(limits.first_lowered(other));
    }

    #[test]
    fn moi_database_mot_bo_dem() {
        let limits = PublicLimits::default();
        let other = PlacementId::from_uuid(uuid::Uuid::from_u128(7));
        let held = limits.admit(MAIN, None, 100, 1).unwrap();
        assert_eq!(
            limits.admit(MAIN, None, 100, 1).err().unwrap().code(),
            "content.public_search_busy"
        );
        // Database khác (placement khác, pool riêng) không bị ảnh hưởng.
        assert!(limits.admit(other, None, 100, 1).is_ok());
        drop(held);
    }

    #[test]
    fn het_cho_hay_qua_luot_thi_429() {
        let limits = PublicLimits::default();
        // Hai chỗ: lượt thứ ba bị từ chối khi hai lượt trước còn chạy; trả chỗ thì nhận lại.
        let first = limits.admit(MAIN, ip("203.0.113.1"), 100, 2).unwrap();
        let second = limits.admit(MAIN, ip("203.0.113.2"), 100, 2).unwrap();
        let busy = limits.admit(MAIN, ip("203.0.113.3"), 100, 2).err().unwrap();
        assert_eq!(busy.code(), "content.public_search_busy");
        drop(first);
        assert!(limits.admit(MAIN, ip("203.0.113.3"), 100, 2).is_ok());
        drop(second);
        // Theo địa chỉ: 3 lượt mỗi phút; cùng khối /64 của IPv6 tính chung, địa chỉ khác không bị ảnh hưởng.
        for _ in 0..3 {
            drop(limits.admit(MAIN, ip("2001:db8:1:2::1"), 3, 10).unwrap());
        }
        let limited = limits.admit(MAIN, ip("2001:db8:1:2::99"), 3, 10).err().unwrap();
        assert_eq!(limited.code(), "content.public_search_rate_limited");
        assert!(limited.retry_after().is_some());
        assert!(limits.admit(MAIN, ip("2001:db8:1:3::1"), 3, 10).is_ok());
    }

    #[test]
    fn het_cho_thi_khong_mat_luot_cua_dia_chi() {
        let limits = PublicLimits::default();
        let held = limits.admit(MAIN, None, 1, 1).unwrap();
        for _ in 0..5 {
            let busy = limits.admit(MAIN, ip("203.0.113.1"), 1, 1).err().unwrap();
            assert_eq!(busy.code(), "content.public_search_busy");
        }
        drop(held);
        // Năm lượt bị từ chối vì bận không tiêu lượt duy nhất của địa chỉ.
        assert!(limits.admit(MAIN, ip("203.0.113.1"), 1, 1).is_ok());
    }

    #[test]
    fn bang_dem_co_tran() {
        let limits = PublicLimits::default();
        for index in 0..(MAX_ADDRESSES + 10) {
            let [a, b, c, d] = u32::try_from(index).unwrap().to_be_bytes();
            let address = IpAddr::from([10 | a, b, c, d]);
            drop(limits.admit(MAIN, Some(address), 5, 1).unwrap());
        }
        assert!(limits.by_address.lock().unwrap().windows.len() <= MAX_ADDRESSES);
    }

    #[tokio::test]
    async fn cho_di_theo_task_toi_khi_viec_xong() {
        let limits = PublicLimits::default();
        let slot = limits.admit(MAIN, None, 10, 1).unwrap();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _slot = slot;
            let _ = wait.await;
        });
        // Task còn chạy (request có thể đã trả 503): chỗ vẫn bị giữ.
        assert_eq!(
            limits.admit(MAIN, None, 10, 1).err().unwrap().code(),
            "content.public_search_busy"
        );
        release.send(()).unwrap();
        task.await.unwrap();
        assert!(limits.admit(MAIN, None, 10, 1).is_ok());
    }
}
