//! Tiền bù khi nâng gói giữa kỳ (kỳ `proration`) và cách so nâng / hạ gói (tách khỏi `lifecycle.rs`).
//!
//! Hai giá so trên **chính kỳ thuê bao đang chạy** `[start, end)`, theo lịch dương: giá của một giá cho cả
//! kỳ = số chu kỳ trọn của nó trong kỳ (tính từ `start`, mỗi chu kỳ `interval_count` tháng / năm, như
//! [`period_end`]) × số tiền, cộng phần lẻ theo giây của chu kỳ kế. Tiền bù = chênh lệch đó × giây còn lại
//! / giây của kỳ, làm tròn xuống đơn vị nhỏ nhất, không âm (không hoàn tiền). Hệ quả:
//! - hai giá cùng chu kỳ (kỳ được lập theo chu kỳ đó): đúng `(mới − cũ) × còn lại / kỳ`;
//! - kỳ năm, giá tháng: 12 × giá tháng, không phụ thuộc tháng mốc dài 28 hay 31 ngày;
//! - kỳ tháng, giá năm: giá năm × giây của tháng / giây của năm (365 hay 366 ngày).
//!
//! Mọi phép tính bằng phân số nguyên `i128` (không float); vượt `i64` thì lỗi, không cắt số.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;

use crate::entity::price;
use crate::service::period_end;

/// Phân số `numerator / denominator` (mẫu > 0), đơn vị nhỏ nhất của tiền.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fraction {
    numerator: i128,
    denominator: i128,
}

fn out_of_range() -> Error {
    Error::internal("the proration amount is out of range")
}

/// Số tháng của một chu kỳ giá (như [`period_end`]).
fn cycle_months(row: &price::Model) -> i32 {
    let months = if row.interval == "year" {
        row.interval_count.saturating_mul(12)
    } else {
        row.interval_count
    };
    months.max(1)
}

/// Giá `price` (không có: 0) cho khoảng `[start, end)` theo lịch: chu kỳ trọn × số tiền, cộng phần lẻ
/// theo giây của chu kỳ kế.
fn period_cost(
    price: Option<&price::Model>,
    start: Timestamp,
    end: Timestamp,
) -> Result<Fraction, Error> {
    let Some(row) = price else {
        return Ok(Fraction { numerator: 0, denominator: 1 });
    };
    if end <= start {
        return Ok(Fraction { numerator: 0, denominator: 1 });
    }
    let months = cycle_months(row);
    let amount = i128::from(row.amount_minor);
    let mut whole: i32 = 0;
    let mut from = start;
    loop {
        // Cộng từ `start` (không cộng dồn từng chu kỳ): mốc ngày 31 không trôi về 28 sau tháng 2.
        let next = whole
            .checked_add(1)
            .and_then(|count| count.checked_mul(months))
            .and_then(|added| start.checked_add_months(added))
            .ok_or_else(out_of_range)?;
        if next <= end {
            whole += 1;
            from = next;
            continue;
        }
        let part = i128::from((end - from).as_secs());
        let cycle = i128::from((next - from).as_secs().max(1));
        let whole = i128::from(whole);
        if part == 0 {
            let numerator = amount.checked_mul(whole).ok_or_else(out_of_range)?;
            return Ok(Fraction { numerator, denominator: 1 });
        }
        let numerator = whole
            .checked_mul(cycle)
            .and_then(|seconds| seconds.checked_add(part))
            .and_then(|seconds| seconds.checked_mul(amount))
            .ok_or_else(out_of_range)?;
        return Ok(Fraction { numerator, denominator: cycle });
    }
}

/// Lần đổi từ giá `old` sang `new` trong kỳ `[start, end)`: chênh lệch giá cả kỳ.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PriceChange {
    gain: Fraction,
    start: Timestamp,
    end: Timestamp,
}

impl PriceChange {
    pub(crate) fn measure(
        old: Option<&price::Model>,
        new: Option<&price::Model>,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<Self, Error> {
        // Kỳ rỗng (hết kỳ mà job chưa gia hạn): so trên một chu kỳ của giá cũ tính từ `start`; không thu
        // gì (`charge_at` còn 0 giây).
        let window = if end > start { end } else { period_end(start, old.or(new))? };
        let (old_cost, new_cost) =
            (period_cost(old, start, window)?, period_cost(new, start, window)?);
        let numerator = new_cost
            .numerator
            .checked_mul(old_cost.denominator)
            .zip(old_cost.numerator.checked_mul(new_cost.denominator))
            .and_then(|(new, old)| new.checked_sub(old))
            .ok_or_else(out_of_range)?;
        let denominator =
            new_cost.denominator.checked_mul(old_cost.denominator).ok_or_else(out_of_range)?;
        Ok(Self { gain: Fraction { numerator, denominator }, start, end })
    }

    /// Nâng gói (áp ngay) khi giá mới cho cả kỳ không thấp hơn giá cũ; thấp hơn là hạ (hẹn hết kỳ).
    pub(crate) fn is_upgrade(&self) -> bool {
        self.gain.numerator >= 0
    }

    /// Tiền bù khi đổi lúc `at`: chênh lệch × giây còn lại (kẹp trong `[0, kỳ]`) / giây của kỳ, làm tròn
    /// xuống; hạ giá thì 0.
    pub(crate) fn charge_at(&self, at: Timestamp) -> Result<i64, Error> {
        let total = (self.end - self.start).as_secs().max(1);
        let left = (self.end - at).as_secs().clamp(0, total);
        if self.gain.numerator <= 0 || left == 0 {
            return Ok(0);
        }
        let charge = self
            .gain
            .numerator
            .checked_mul(i128::from(left))
            .zip(self.gain.denominator.checked_mul(i128::from(total)))
            .map(|(numerator, denominator)| numerator / denominator)
            .and_then(|charge| i64::try_from(charge).ok());
        charge.ok_or_else(out_of_range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::time::Duration;
    use uuid::Uuid;

    fn price(interval: &str, interval_count: i32, amount_minor: i64) -> price::Model {
        price::Model {
            id: Uuid::nil(),
            plan_id: Uuid::nil(),
            kind: "recurring".to_owned(),
            interval: interval.to_owned(),
            interval_count,
            amount_minor,
            amount_currency: "VND".to_owned(),
            limit_key: None,
            included: 0,
            tax_category: None,
            active: true,
            created_at: Timestamp::from_utc(2026, 1, 1, 0, 0, 0).unwrap(),
        }
    }

    fn day(year: i16, month: i8, day: i8) -> Timestamp {
        Timestamp::from_utc(year, month, day, 0, 0, 0).unwrap()
    }

    fn days(count: i64) -> Duration {
        Duration::from_hours(24 * count)
    }

    /// Tiền bù khi đổi `old` → `new` lúc `at` trong kỳ `[start, end)`.
    fn charge(
        old: Option<&price::Model>,
        new: &price::Model,
        (start, end): (Timestamp, Timestamp),
        at: Timestamp,
    ) -> i64 {
        PriceChange::measure(old, Some(new), start, end).unwrap().charge_at(at).unwrap()
    }

    #[test]
    fn cung_chu_ky_nhu_cong_thuc_cu_lam_tron_xuong() {
        // Kỳ tháng 2/2026 (28 ngày): `(mới − cũ) × còn lại / kỳ`.
        let feb = (day(2026, 2, 1), day(2026, 3, 1));
        let (old, new) = (price("month", 1, 100_000), price("month", 1, 200_001));
        // Nửa kỳ, chênh 100 001 → 50 000 (làm tròn xuống, không 50 000,5).
        assert_eq!(charge(Some(&old), &new, feb, feb.0 + days(14)), 50_000);
        let (old, new) = (price("month", 1, 300_000), price("month", 1, 900_000));
        assert_eq!(charge(Some(&old), &new, feb, feb.0 + days(7)), 450_000);
        // Từ gói không giá: cả giá mới cho phần còn lại; đầu kỳ (hay trước kỳ): trọn phần chênh.
        assert_eq!(charge(None, &new, feb, feb.0 + days(7)), 675_000);
        assert_eq!(charge(Some(&old), &new, feb, feb.0 - days(1)), 600_000);
        // Hết kỳ / sau kỳ: 0; hạ giá: 0 (không hoàn tiền).
        assert_eq!(charge(Some(&old), &new, feb, feb.1), 0);
        assert_eq!(charge(Some(&old), &new, feb, feb.1 + days(1)), 0);
        assert_eq!(charge(Some(&new), &old, feb, feb.0), 0);
        // Kỳ năm cùng chu kỳ năm.
        let year = (day(2028, 1, 1), day(2029, 1, 1));
        let (old, new) = (price("year", 1, 1_200_000), price("year", 1, 1_500_000));
        // 300 000 × 183 / 366 = 150 000.
        assert_eq!(charge(Some(&old), &new, year, year.0 + days(183)), 150_000);
    }

    #[test]
    fn thang_len_nam_tinh_theo_giay_cua_nam() {
        let jan = (day(2026, 1, 1), day(2026, 2, 1));
        let (month, year) = (price("month", 1, 100_000), price("year", 1, 1_300_000));
        // Đầu kỳ: 1 300 000 × 31/365 − 100 000 = 10 410,9… → 10 410 (không phải 1 200 000).
        assert_eq!(charge(Some(&month), &year, jan, jan.0), 10_410);
        // Còn 15 ngày: 3 800 000/365 × 15/31 = 5 037,5… → 5 037.
        assert_eq!(charge(Some(&month), &year, jan, jan.0 + days(16)), 5_037);
        assert_eq!(charge(Some(&month), &year, jan, jan.1), 0);
        // Năm nhuận 2028: 1 300 000 × 31/366 − 100 000 = 10 109,2… → 10 109.
        let jan = (day(2028, 1, 1), day(2028, 2, 1));
        assert_eq!(charge(Some(&month), &year, jan, jan.0), 10_109);
        // Năm rẻ hơn tính cho tháng này: hạ gói (hẹn hết kỳ), không thu.
        let cheap =
            PriceChange::measure(Some(&month), Some(&price("year", 1, 1_000_000)), jan.0, jan.1)
                .unwrap();
        assert!(!cheap.is_upgrade());
        assert_eq!(cheap.charge_at(jan.0).unwrap(), 0);
    }

    #[test]
    fn nam_xuong_thang_tinh_du_12_thang_moi_moc() {
        let (year, month) = (price("year", 1, 1_200_000), price("month", 1, 150_000));
        // Đầu kỳ năm, mốc nào cũng 12 × 150 000 − 1 200 000 = 600 000 (tháng mốc 28 hay 31 ngày như nhau).
        for (y, m) in [(2026, 2), (2026, 3), (2027, 12), (2028, 2)] {
            let period = (day(y, m, 1), day(y + 1, m, 1));
            assert_eq!(charge(Some(&year), &month, period, period.0), 600_000, "{y}-{m}");
        }
        // Năm nhuận, đổi sau 31 ngày (còn 335 / 366): 600 000 × 335/366 = 549 180,3… → 549 180.
        let period = (day(2028, 1, 1), day(2029, 1, 1));
        assert_eq!(charge(Some(&year), &month, period, period.0 + days(31)), 549_180);
        // Mốc ngày 31: tháng 2 kẹp về cuối tháng, vẫn đủ 12 chu kỳ trong kỳ năm.
        let period = (day(2026, 1, 31), day(2027, 1, 31));
        assert_eq!(charge(Some(&year), &month, period, period.0), 600_000);
        // Giá năm bằng 12 lần giá tháng: đổi qua đổi lại đều không thu (cùng giá cả kỳ).
        let even = price("month", 1, 100_000);
        let there = PriceChange::measure(Some(&year), Some(&even), period.0, period.1).unwrap();
        let back = PriceChange::measure(Some(&even), Some(&year), period.0, period.1).unwrap();
        assert_eq!((there.charge_at(period.0).unwrap(), back.charge_at(period.0).unwrap()), (0, 0));
    }

    #[test]
    fn nhieu_thang_mot_ky_va_doi_nhieu_lan() {
        // Kỳ quý từ 1/2 (89 ngày) → tháng 100 000: 3 × 100 000 − 270 000 = 30 000.
        let quarter = (day(2026, 2, 1), day(2026, 5, 1));
        let (three, monthly) = (price("month", 3, 270_000), price("month", 1, 100_000));
        assert_eq!(charge(Some(&three), &monthly, quarter, quarter.0), 30_000);
        // Kỳ năm: năm → tháng 150 000 → tháng 200 000 cùng lúc đầu kỳ: 600 000 rồi 600 000 — tổng đúng bằng đổi
        // thẳng sang tháng 200 000 (1 200 000).
        let period = (day(2026, 3, 1), day(2027, 3, 1));
        let year = price("year", 1, 1_200_000);
        let (mid, top) = (price("month", 1, 150_000), price("month", 1, 200_000));
        let first = charge(Some(&year), &mid, period, period.0);
        let second = charge(Some(&mid), &top, period, period.0);
        assert_eq!((first, second), (600_000, 600_000));
        assert_eq!(charge(Some(&year), &top, period, period.0), first + second);
    }

    #[test]
    fn so_lon_khong_tran_vuot_i64_thi_loi() {
        let feb = (day(2026, 2, 1), day(2026, 3, 1));
        let huge = price("month", 1, i64::MAX);
        assert_eq!(charge(None, &huge, feb, feb.0), i64::MAX);
        // Kỳ năm, giá tháng tối đa: 12 × i64::MAX — lỗi, không cắt số.
        let period = (day(2026, 1, 1), day(2027, 1, 1));
        let change = PriceChange::measure(None, Some(&huge), period.0, period.1).unwrap();
        assert!(change.charge_at(period.0).is_err());
    }

    #[test]
    fn ky_rong_so_tren_mot_chu_ky_khong_thu() {
        let at = day(2026, 2, 1);
        let (old, new) = (price("month", 1, 100_000), price("month", 1, 50_000));
        let change = PriceChange::measure(Some(&old), Some(&new), at, at).unwrap();
        assert!(!change.is_upgrade());
        let change = PriceChange::measure(Some(&new), Some(&old), at, at).unwrap();
        assert!(change.is_upgrade());
        assert_eq!(change.charge_at(at).unwrap(), 0);
    }
}
