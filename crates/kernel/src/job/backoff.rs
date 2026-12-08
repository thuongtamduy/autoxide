//! The wait before a failed job or event delivery runs again: doubling with each attempt, capped, and shortened by a
//! random factor so that many jobs or deliveries that failed together (a partner down for a minute) do not all come
//! back at the same moment.

use jiff::SignedDuration;

/// The longest wait before a retry.
const MAX_WAIT: SignedDuration = SignedDuration::from_hours(1);

/// The wait before attempt number `attempts + 1`: 2, 4, 8... seconds up to one hour, multiplied by a random factor
/// between 0.5 and 1.0.
pub(crate) fn retry_delay(attempts: i32) -> SignedDuration {
    jittered(base(attempts), random_u16())
}

/// The wait without the random factor: 2, 4, 8... seconds, at most one hour.
fn base(attempts: i32) -> SignedDuration {
    let exponent = u32::try_from(attempts.clamp(1, 12)).unwrap_or(12);
    Ord::min(SignedDuration::from_secs(i64::from(2u32.pow(exponent))), MAX_WAIT)
}

/// `wait` times `(1 + random / 65535) / 2`: from half of `wait` (`random` 0) to all of it (`random` 65535).
fn jittered(wait: SignedDuration, random: u16) -> SignedDuration {
    // Tính bằng mili giây nguyên (không float): nửa cố định + nửa nhân tỷ lệ ngẫu nhiên.
    let millis = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
    let half = millis / 2;
    let extra = (millis - half).saturating_mul(i64::from(random)) / i64::from(u16::MAX);
    SignedDuration::from_millis(half.saturating_add(extra))
}

/// A random number; the largest (no shortening) if the system has no randomness to give.
fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u16::from_le_bytes(bytes),
        Err(_) => u16::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muc_goc_tang_gap_doi_va_co_tran() {
        assert_eq!(base(1), SignedDuration::from_secs(2));
        assert_eq!(base(3), SignedDuration::from_secs(8));
        assert_eq!(base(0), SignedDuration::from_secs(2));
        assert_eq!(base(30), SignedDuration::from_hours(1));
    }

    #[test]
    fn he_so_ngau_nhien_tu_nua_toi_du() {
        let wait = SignedDuration::from_secs(8);
        assert_eq!(jittered(wait, 0), SignedDuration::from_secs(4));
        assert_eq!(jittered(wait, u16::MAX), wait);
        assert_eq!(
            jittered(SignedDuration::from_secs(3601), u16::MAX),
            SignedDuration::from_secs(3601)
        );
        let middle = jittered(wait, u16::MAX / 2);
        assert!(
            middle > SignedDuration::from_secs(5) && middle < SignedDuration::from_secs(7),
            "{middle:?}"
        );
    }

    // Kiểm khoảng, không kiểm số cố định: mọi lần nằm trong [nửa, đủ] mức gốc, và không phải lần nào cũng bằng nhau
    // (100 lần cùng một số thì hệ số không ngẫu nhiên — xác suất trùng ngẫu nhiên cỡ 65536^-99).
    #[test]
    fn cho_thu_lai_nam_trong_khoang_va_khong_cung_nhip() {
        for attempts in [1, 2, 5, 12, 40] {
            let full = base(attempts);
            let waits: Vec<SignedDuration> = (0..100).map(|_| retry_delay(attempts)).collect();
            for wait in &waits {
                assert!(
                    *wait >= full / 2 && *wait <= full,
                    "attempts {attempts}: {wait:?} vs {full:?}"
                );
            }
            assert!(waits.iter().any(|wait| *wait != waits[0]), "attempts {attempts}: no jitter");
        }
    }
}
