//! Chốt chặn cho ước tính công khai (`GET /public/estimate`, không đăng nhập) khi nó cần hỏi giá hãng vận chuyển:
//! câu hỏi giống nhau dùng lại câu trả lời của hãng trong [`CACHE_TTL`], và mỗi client chỉ được [`PER_CLIENT`] lần
//! hỏi hãng mỗi phút. Không có thì người lạ gọi API báo giá của hãng bằng tài khoản của khách bao nhiêu lần tuỳ
//! thích (giới hạn chung của máy chủ là 600 request một phút mỗi địa chỉ), dùng hết hạn mức của khách ở hãng và làm
//! hỏng báo giá lúc đặt hàng. Giữ trong bộ nhớ của từng tiến trình, như giới hạn chung theo địa chỉ.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::quote::CarrierOptions;

/// Câu trả lời của hãng được dùng lại chừng này (giá hãng ít đổi trong vài phút; ước tính không phải giá chốt).
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Trần số câu trả lời giữ: đầy thì bỏ câu đã hết hạn, vẫn đầy thì bỏ hết.
const CACHE_MAX: usize = 10_000;
/// Số lần hỏi hãng (không có sẵn trong bộ nhớ) một client được làm mỗi cửa sổ.
pub(crate) const PER_CLIENT: u32 = 20;
const WINDOW: Duration = Duration::from_secs(60);
/// Trần số client theo dõi cùng lúc.
const CLIENTS_MAX: usize = 10_000;

#[derive(Default)]
pub(crate) struct PublicCarrierGuard {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, (Instant, CarrierOptions)>,
    /// Client → (đầu cửa sổ, số lần đã hỏi hãng trong cửa sổ).
    clients: HashMap<String, (Instant, u32)>,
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

    /// `client` được hỏi hãng thêm một lần không (có thì tính lần này).
    pub(crate) fn allow(&self, client: &str) -> bool {
        let mut state = self.state();
        if state.clients.len() >= CLIENTS_MAX && !state.clients.contains_key(client) {
            state.clients.retain(|_, (start, _)| start.elapsed() < WINDOW);
            if state.clients.len() >= CLIENTS_MAX {
                // Quá nhiều client cùng lúc (tấn công từ nhiều địa chỉ): không theo dõi thêm thì không giới hạn được
                // — từ chối cho tới khi cửa sổ của client cũ hết.
                return false;
            }
        }
        let now = Instant::now();
        let entry = state.clients.entry(client.to_owned()).or_insert((now, 0));
        if entry.0.elapsed() >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= PER_CLIENT {
            return false;
        }
        entry.1 += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moi_client_chi_hoi_hang_vai_lan_moi_phut() {
        let guard = PublicCarrierGuard::default();
        for _ in 0..PER_CLIENT {
            assert!(guard.allow("a"));
        }
        assert!(!guard.allow("a"));
        assert!(guard.allow("b"), "another client has its own budget");
        guard.remember("k".to_owned(), vec![(1, None, None, None)]);
        assert_eq!(guard.cached("k"), Some(vec![(1, None, None, None)]));
        assert_eq!(guard.cached("other"), None);
    }
}
