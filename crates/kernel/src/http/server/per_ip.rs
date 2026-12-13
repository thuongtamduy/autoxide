// Giới hạn số kết nối mở đồng thời từ một mạng nguồn (`AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP`).
//
// Vì sao cần: giới hạn chung `AUTOXIDE_HTTP_MAX_CONNECTIONS` là một hàng chung, một IP mở vài nghìn kết nối im lặng
// là giữ hết chỗ, request hợp lệ không vào được (test xâm nhập 0.0.5). Đếm theo địa chỉ TCP của kết nối — không
// theo header chuyển tiếp: header do client viết, và lúc này chưa đọc byte nào. IPv6 gộp theo khối /56 như throttle
// đăng nhập (một khách IPv6 thường được cấp cả /56, xoay địa chỉ trong đó không mở thêm chỗ).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};

use crate::config::IpRange;

pub(super) struct PerIp {
    limit: usize,
    // Kết nối từ các dải này (proxy tin cậy) không bị đếm: sau proxy mọi kết nối đến từ proxy.
    exempt: Vec<IpRange>,
    // `Mutex` của thư viện chuẩn, không async: chỉ giữ trong vài lệnh cộng / trừ, không bao giờ qua `.await`.
    counts: Mutex<HashMap<IpAddr, usize>>,
}

impl PerIp {
    // `None` khi tắt (`limit` 0): không tốn gì cho mỗi kết nối.
    pub(super) fn new(limit: usize, exempt: Vec<IpRange>) -> Option<Arc<Self>> {
        (limit > 0).then(|| Arc::new(PerIp { limit, exempt, counts: Mutex::new(HashMap::new()) }))
    }

    // Lấy một chỗ cho kết nối từ `ip`. `Err(())` khi mạng đó đã đủ `limit` kết nối; `Ok(None)` khi không đếm (proxy
    // tin cậy). Chỗ trả lại khi `Slot` bị bỏ — tức khi socket đóng.
    pub(super) fn take(self: &Arc<Self>, ip: IpAddr) -> Result<Option<Slot>, ()> {
        if self.exempt.iter().any(|range| range.contains(ip)) {
            return Ok(None);
        }
        let key = network(ip);
        // Lock bị "nhiễm độc" chỉ khi một thread panic lúc đang giữ nó; bảng đếm vẫn đúng (mỗi thao tác một lệnh), nên
        // dùng tiếp thay vì panic theo.
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let count = counts.entry(key).or_insert(0);
        if *count >= self.limit {
            return Err(());
        }
        *count += 1;
        Ok(Some(Slot { owner: self.clone(), key }))
    }

    #[cfg(test)]
    pub(super) fn open(&self, ip: IpAddr) -> usize {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        counts.get(&network(ip)).copied().unwrap_or(0)
    }
}

// Một chỗ đang dùng. `Drop` đếm xuống và xoá dòng về 0 để bảng không phình theo số IP đã từng kết nối.
pub(super) struct Slot {
    owner: Arc<PerIp>,
    key: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.owner.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = counts.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.key);
            }
        }
    }
}

// Mạng của `ip`: IPv4 (kể cả IPv4 viết dạng IPv6 khi máy chủ nghe trên `[::]`) giữ nguyên; IPv6 bỏ 72 bit cuối (/56).
fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(v6.to_bits() & (u128::MAX << 72))),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn mot_mang_toi_da_limit_ket_noi_tra_lai_khi_dong() {
        let per_ip = PerIp::new(2, Vec::new()).unwrap();
        let first = per_ip.take(ip("192.0.2.1")).unwrap();
        let _second = per_ip.take(ip("192.0.2.1")).unwrap();
        assert!(per_ip.take(ip("192.0.2.1")).is_err());
        // IP khác không bị ảnh hưởng.
        assert!(per_ip.take(ip("192.0.2.2")).unwrap().is_some());
        drop(first);
        assert!(per_ip.take(ip("192.0.2.1")).unwrap().is_some());
    }

    #[test]
    fn ipv6_gop_theo_khoi_56_ipv4_dang_ipv6_tinh_la_ipv4() {
        let per_ip = PerIp::new(1, Vec::new()).unwrap();
        let _held = per_ip.take(ip("2001:db8:0:1::1")).unwrap();
        // Cùng /56 (khác /64): chung chỗ.
        assert!(per_ip.take(ip("2001:db8:0:ff::9")).is_err());
        // /56 khác: chỗ riêng.
        assert!(per_ip.take(ip("2001:db8:0:100::1")).unwrap().is_some());
        let _v4 = per_ip.take(ip("::ffff:192.0.2.7")).unwrap();
        assert!(per_ip.take(ip("192.0.2.7")).is_err());
        // Mọi địa chỉ IPv4 dạng IPv6 không rơi chung một khối.
        assert!(per_ip.take(ip("::ffff:192.0.2.8")).unwrap().is_some());
    }

    #[test]
    fn proxy_tin_cay_khong_bi_dem() {
        let per_ip = PerIp::new(1, vec![IpRange::parse("10.0.0.0/8").unwrap()]).unwrap();
        for _ in 0..5 {
            assert!(per_ip.take(ip("10.1.2.3")).unwrap().is_none());
        }
        assert_eq!(per_ip.open(ip("10.1.2.3")), 0);
    }

    #[test]
    fn dong_het_thi_xoa_dong_dem() {
        let per_ip = PerIp::new(3, Vec::new()).unwrap();
        let slot = per_ip.take(ip("198.51.100.1")).unwrap();
        assert_eq!(per_ip.open(ip("198.51.100.1")), 1);
        drop(slot);
        assert!(per_ip.counts.lock().unwrap().is_empty());
    }

    #[test]
    fn tat_khi_limit_bang_0() {
        assert!(PerIp::new(0, Vec::new()).is_none());
    }
}
