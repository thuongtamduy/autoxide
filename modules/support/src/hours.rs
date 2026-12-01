//! Giờ làm việc của nút: tính hạn trả lời (SLA) theo phút làm việc, bỏ qua ngoài giờ và ngày nghỉ.
//! Hàm thuần (không chạm database) để test kỹ và dùng chung cho tạo phiếu, đổi ưu tiên, dừng /
//! chạy lại đồng hồ.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Duration, TimeOfDay, Timestamp};
use serde::{Deserialize, Serialize};

/// Số ngày tối đa xét khi cộng giờ làm (tránh lặp vô hạn khi lịch gần như không có giờ làm).
const MAX_DAYS: i64 = 3660;

/// One range of working time on a day of the week.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = SupportWorkingHours)]
pub(crate) struct WorkingHours {
    /// 1 = Monday … 7 = Sunday.
    #[schema(minimum = 1, maximum = 7)]
    pub day: u8,
    /// Local time `HH:MM`.
    #[schema(example = "08:00")]
    pub opens: String,
    /// Local time `HH:MM`, after `opens`.
    #[schema(example = "17:00")]
    pub closes: String,
}

/// Một ngày tính bằng micro giây.
const DAY_MICROS: i64 = 86_400_000_000;
/// Một phút tính bằng micro giây.
const MINUTE_MICROS: i64 = 60_000_000;

/// Lịch làm việc đã kiểm: khung giờ theo thứ, ngày nghỉ, độ lệch UTC cố định của nút.
///
/// Tính bằng micro giây trên "giờ địa phương" (UTC cộng độ lệch cố định, không có giờ mùa hè), nên mọi phép tính
/// là số nguyên chính xác, không làm tròn mất phần lẻ của phút ở mỗi khung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Calendar {
    /// (thứ 1–7, mở, đóng), micro giây kể từ nửa đêm giờ địa phương.
    ranges: Vec<(u8, i64, i64)>,
    holidays: Vec<Date>,
    /// Độ lệch UTC, micro giây.
    offset: i64,
}

impl Calendar {
    /// Dựng lịch; `None` khi dữ liệu sai (đã kiểm lúc ghi chính sách nên hiếm).
    pub(crate) fn new(
        hours: &[WorkingHours],
        holidays: &[Date],
        utc_offset_minutes: i32,
    ) -> Option<Self> {
        // Lệch UTC dưới một ngày (như `chrono::FixedOffset` trước đây).
        let seconds = utc_offset_minutes.checked_mul(60)?;
        if seconds.abs() >= 86_400 {
            return None;
        }
        let mut ranges = Vec::new();
        for range in hours {
            let (opens, closes) = (parse_time(&range.opens)?, parse_time(&range.closes)?);
            if !(1..=7).contains(&range.day) || closes <= opens {
                return None;
            }
            ranges.push((range.day, micros_of_day(opens), micros_of_day(closes)));
        }
        ranges.sort();
        Some(Calendar {
            ranges,
            holidays: holidays.to_vec(),
            offset: i64::from(seconds) * 1_000_000,
        })
    }

    /// Giờ địa phương của `at`: micro giây kể từ 1970-01-01 00:00 giờ địa phương.
    fn local(&self, at: Timestamp) -> i64 {
        at.as_unix_micros() + self.offset
    }

    /// Ngày (theo lịch) của ngày địa phương thứ `day` kể từ 1970-01-01.
    fn date_of(day: i64) -> Option<Date> {
        Timestamp::from_unix_micros(day.checked_mul(DAY_MICROS)?).map(Timestamp::date_utc)
    }

    /// Thời điểm sau `minutes` phút làm việc kể từ `start`. `None` khi lịch không có giờ làm nào.
    pub(crate) fn add(&self, start: Timestamp, minutes: i64) -> Option<Timestamp> {
        if self.ranges.is_empty() {
            return None;
        }
        let mut left = minutes.max(0).checked_mul(MINUTE_MICROS)?;
        let origin = self.local(start);
        let mut day = origin.div_euclid(DAY_MICROS);
        let mut cursor = origin.rem_euclid(DAY_MICROS);
        for _ in 0..MAX_DAYS {
            let date = Self::date_of(day)?;
            if !self.holidays.contains(&date) {
                let weekday = weekday(date);
                for (range_day, opens, closes) in &self.ranges {
                    if *range_day != weekday || *closes <= cursor {
                        continue;
                    }
                    let from = cursor.max(*opens);
                    let available = closes - from;
                    if available >= left {
                        // Cộng phần chênh vào chính `start`: giữ nguyên phần lẻ dưới micro giây của nó.
                        let target = day.checked_mul(DAY_MICROS)?.checked_add(from + left)?;
                        return start.checked_add(Duration::from_micros(target - origin));
                    }
                    left -= available;
                }
            }
            day += 1;
            cursor = 0;
        }
        None
    }

    /// Số phút làm việc giữa `from` và `to` (0 khi `to` trước `from`).
    pub(crate) fn between(&self, from: Timestamp, to: Timestamp) -> i64 {
        if to <= from {
            return 0;
        }
        let (from, to) = (self.local(from), self.local(to));
        let (from_day, from_time) = (from.div_euclid(DAY_MICROS), from.rem_euclid(DAY_MICROS));
        let (to_day, to_time) = (to.div_euclid(DAY_MICROS), to.rem_euclid(DAY_MICROS));
        let mut total = 0i64;
        let mut day = from_day;
        for _ in 0..MAX_DAYS {
            if day > to_day {
                break;
            }
            let Some(date) = Self::date_of(day) else { break };
            if !self.holidays.contains(&date) {
                let weekday = weekday(date);
                for (range_day, opens, closes) in &self.ranges {
                    if *range_day != weekday {
                        continue;
                    }
                    let start = if day == from_day { from_time.max(*opens) } else { *opens };
                    let end = if day == to_day { to_time.min(*closes) } else { *closes };
                    if end > start {
                        total += end - start;
                    }
                }
            }
            day += 1;
        }
        total / MINUTE_MICROS
    }
}

/// Micro giây kể từ nửa đêm của giờ `time`.
fn micros_of_day(time: TimeOfDay) -> i64 {
    (i64::from(time.hour()) * 3600 + i64::from(time.minute()) * 60 + i64::from(time.second()))
        * 1_000_000
}

/// Thứ trong tuần, 1 = thứ Hai … 7 = Chủ nhật.
fn weekday(date: Date) -> u8 {
    date.day_of_week().number_from_monday().unsigned_abs()
}

/// Giờ làm mặc định: thứ Hai tới thứ Sáu, 08:00–17:00.
pub(crate) fn default_hours() -> Vec<WorkingHours> {
    (1..=5)
        .map(|day| WorkingHours { day, opens: "08:00".to_owned(), closes: "17:00".to_owned() })
        .collect()
}

pub(crate) fn parse_time(raw: &str) -> Option<TimeOfDay> {
    TimeOfDay::parse_hm(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar(holidays: &[&str]) -> Calendar {
        let holidays: Vec<Date> = holidays.iter().map(|day| day.parse().unwrap()).collect();
        // Giờ Việt Nam (UTC+7).
        Calendar::new(&default_hours(), &holidays, 420).unwrap()
    }

    fn at(raw: &str) -> Timestamp {
        Timestamp::parse_rfc3339(raw).unwrap()
    }

    #[test]
    fn sla_tinh_theo_gio_lam_viec_va_ngay_nghi() {
        let calendar = calendar(&["2026-11-23"]);
        // Thứ Sáu 20/11/2026 16:00 (+07): còn 60 phút hôm đó; thứ Hai 23/11 nghỉ; tiếp thứ Ba.
        let due = calendar.add(at("2026-11-20T16:00:00+07:00"), 8 * 60).unwrap();
        assert_eq!(due, at("2026-11-24T15:00:00+07:00"));
        // Bắt đầu ngoài giờ (tối thứ Tư): tính từ 08:00 sáng thứ Năm.
        let due = calendar.add(at("2026-11-18T22:00:00+07:00"), 30).unwrap();
        assert_eq!(due, at("2026-11-19T08:30:00+07:00"));
        // Ngược lại: số phút làm việc giữa hai mốc.
        let minutes =
            calendar.between(at("2026-11-20T16:00:00+07:00"), at("2026-11-24T15:00:00+07:00"));
        assert_eq!(minutes, 8 * 60);
    }

    #[test]
    fn lich_khong_co_gio_lam_thi_khong_co_han() {
        let empty = Calendar::new(&[], &[], 0).unwrap();
        assert_eq!(empty.add(Timestamp::now(), 10), None);
        let bad = WorkingHours { day: 1, opens: "17:00".to_owned(), closes: "08:00".to_owned() };
        assert!(Calendar::new(&[bad], &[], 0).is_none());
    }
}
