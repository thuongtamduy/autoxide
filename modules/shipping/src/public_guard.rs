//! Chốt chặn cho ước tính công khai (`GET /public/estimate`, không đăng nhập) khi nó cần hỏi giá hãng vận chuyển:
//! câu hỏi giống nhau dùng lại câu trả lời của hãng trong [`CACHE_TTL`] (bộ nhớ của tiến trình), và số lần hỏi hãng
//! bị giới hạn bằng `Throttle` của kernel (đếm trong database của khách, đúng khi chạy nhiều máy chủ): mỗi client
//! [`PER_CLIENT`] lần mỗi phút, cả khách [`PER_TENANT`] lần mỗi phút. Không có thì người lạ gọi API báo giá của hãng
//! bằng tài khoản của khách bao nhiêu lần tuỳ thích (giới hạn chung của máy chủ là 600 request một phút mỗi địa chỉ),
//! dùng hết hạn mức của khách ở hãng và làm hỏng báo giá lúc đặt hàng. Trần theo khách giữ hạn mức đó cả khi người
//! hỏi xoay địa chỉ; một khách bị dồn request không làm ảnh hưởng khách khác. Báo giá lúc đặt hàng không đi qua đây.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::throttle::Throttle;

use crate::quote::CarrierOptions;

/// Câu trả lời của hãng được dùng lại chừng này (giá hãng ít đổi trong vài phút; ước tính không phải giá chốt).
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Trần số câu trả lời giữ: đầy thì bỏ câu đã hết hạn, vẫn đầy thì bỏ hết.
const CACHE_MAX: usize = 10_000;
/// Số lần hỏi hãng (không có sẵn trong bộ nhớ) một client (một địa chỉ IPv4, một mạng IPv6 /64) được làm mỗi phút.
pub(crate) const PER_CLIENT: u32 = 20;
/// Số lần hỏi hãng của mọi ước tính công khai của một khách mỗi phút.
pub(crate) const PER_TENANT: u32 = 300;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct PublicCarrierGuard {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, (Instant, CarrierOptions)>,
}

impl PublicCarrierGuard {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // Khoá "nhiễm độc" chỉ khi một thread panic lúc giữ khoá: dữ liệu vẫn dùng được.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Câu trả lời của hãng cho câu hỏi `key`, nếu còn hạn.
    pub(crate) fn cached(&self, key: &str) -> Option<CarrierOptions> {
        let state = self.state();
        state
            .answers
            .get(key)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, options)| options.clone())
    }

    pub(crate) fn remember(&self, key: String, options: CarrierOptions) {
        let mut state = self.state();
        if state.answers.len() >= CACHE_MAX {
            state.answers.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
            if state.answers.len() >= CACHE_MAX {
                state.answers.clear();
            }
        }
        state.answers.insert(key, (Instant::now(), options));
    }

    /// `client` của khách `tenant` được hỏi hãng thêm một lần không (có thì tính lần này).
    pub(crate) async fn allow(&self, tenant: &TenantContext, client: &str) -> Result<bool, Error> {
        let by_client = Throttle::new("shipping", PER_CLIENT, WINDOW)?;
        if !by_client.hit(tenant, client).await?.is_allowed() {
            return Ok(false);
        }
        let by_tenant = Throttle::new("shipping", PER_TENANT, WINDOW)?;
        Ok(by_tenant.hit(tenant, "estimate:tenant").await?.is_allowed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dung_lai_cau_tra_loi_cua_hang() {
        let guard = PublicCarrierGuard::default();
        guard.remember("k".to_owned(), vec![(1, None, None, None)]);
        assert_eq!(guard.cached("k"), Some(vec![(1, None, None, None)]));
        assert_eq!(guard.cached("other"), None);
    }
}
