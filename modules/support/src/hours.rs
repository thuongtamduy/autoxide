//! Giờ làm việc của nút: tính hạn trả lời (SLA) theo phút làm việc, bỏ qua ngoài giờ và ngày nghỉ.
//! Hàm thuần (không chạm database) để test kỹ và dùng chung cho tạo phiếu, đổi ưu tiên, dừng /
//! chạy lại đồng hồ.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Duration, TimeOfDay, TimeZone, Timestamp};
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

/// Một phút tính bằng micro giây.
const MINUTE_MICROS: i64 = 60_000_000;

/// Lịch làm việc đã kiểm: khung giờ theo thứ, ngày nghỉ, múi giờ IANA của nút.
///
/// Mỗi ngày địa phương đổi khung giờ ra thời điểm thật bằng múi giờ của nút, nên giờ mùa hè (nếu múi giờ có) tự
/// đúng; mọi phép cộng trừ là số nguyên micro giây trên trục thời gian thật, không làm tròn mất phần lẻ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Calendar {
    /// (thứ 1–7, mở, đóng), giờ địa phương.
    ranges: Vec<(u8, TimeOfDay, TimeOfDay)>,
    holidays: Vec<Date>,
    zone: TimeZone,
}

impl Calendar {
    /// Dựng lịch; `None` khi dữ liệu sai (đã kiểm lúc ghi chính sách nên hiếm).
    pub(crate) fn new(hours: &[WorkingHours], holidays: &[Date], zone: TimeZone) -> Option<Self> {
        let mut ranges = Vec::new();
        for range in hours {
            let (opens, closes) = (parse_time(&range.opens)?, parse_time(&range.closes)?);
            if !(1..=7).contains(&range.day) || micros_of_day(closes) <= micros_of_day(opens) {
                return None;
            }
            ranges.push((range.day, opens, closes));
        }
        ranges.sort_by_key(|(day, opens, _)| (*day, micros_of_day(*opens)));
        Some(Calendar { ranges, holidays: holidays.to_vec(), zone })
    }

    /// Các khung làm việc của ngày địa phương `date` đổi ra thời điểm thật, theo thứ tự; rỗng khi ngày nghỉ.
    /// Giờ rơi vào chỗ đồng hồ nhảy tới (không tồn tại) làm khung đó bị bỏ qua ngày hôm ấy.
    fn spans(&self, date: Date) -> Vec<(i64, i64)> {
        if self.holidays.contains(&date) {
            return Vec::new();
        }
        let weekday = weekday(date);
        self.ranges
            .iter()
            .filter(|(day, _, _)| *day == weekday)
            .filter_map(|(_, opens, closes)| {
                let open = self.zone.to_timestamp(date.at(*opens))?;
                let close = self.zone.to_timestamp(date.at(*closes))?;
                (close > open).then(|| (open.as_unix_micros(), close.as_unix_micros()))
            })
            .collect()
    }

    /// Thời điểm sau `minutes` phút làm việc kể từ `start`. `None` khi lịch không có giờ làm nào.
    pub(crate) fn add(&self, start: Timestamp, minutes: i64) -> Option<Timestamp> {
        if self.ranges.is_empty() {
            return None;
        }
        let mut left = minutes.max(0).checked_mul(MINUTE_MICROS)?;
        let cursor = start.as_unix_micros();
        let mut date = start.date_in(&self.zone);
        for _ in 0..MAX_DAYS {
            for (open, close) in self.spans(date) {
                if close <= cursor {
                    continue;
                }
                let from = cursor.max(open);
                let available = close - from;
                if available >= left {
                    // Cộng phần chênh vào chính `start`: giữ nguyên phần lẻ dưới micro giây của nó.
                    return start.checked_add(Duration::from_micros(from + left - cursor));
                }
                left -= available;
            }
            date = date.succ()?;
        }
        None
    }

    /// Số phút làm việc giữa `from` và `to` (0 khi `to` trước `from`).
    pub(crate) fn between(&self, from: Timestamp, to: Timestamp) -> i64 {
        if to <= from {
            return 0;
        }
        let (from_micros, to_micros) = (from.as_unix_micros(), to.as_unix_micros());
        let last = to.date_in(&self.zone);
        let mut date = from.date_in(&self.zone);
        let mut total = 0i64;
        for _ in 0..MAX_DAYS {
            if date > last {
                break;
            }
            for (open, close) in self.spans(date) {
                let (start, end) = (from_micros.max(open), to_micros.min(close));
                if end > start {
                    total += end - start;
                }
            }
            let Some(next) = date.succ() else { break };
            date = next;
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
        // Giờ Việt Nam (UTC+7, không có giờ mùa hè).
        Calendar::new(&default_hours(), &holidays, TimeZone::get("Asia/Ho_Chi_Minh").unwrap())
            .unwrap()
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
        let empty = Calendar::new(&[], &[], TimeZone::UTC).unwrap();
        assert_eq!(empty.add(Timestamp::now(), 10), None);
        let bad = WorkingHours { day: 1, opens: "17:00".to_owned(), closes: "08:00".to_owned() };
        assert!(Calendar::new(&[bad], &[], TimeZone::UTC).is_none());
    }

    #[test]
    fn gio_mua_he_lam_khung_gio_dich_theo_gio_dia_phuong() {
        // New York đổi giờ ngày Chủ nhật 2026-03-08 (02:00 EST → 03:00 EDT): 09:00 địa phương hôm sau là 13:00 UTC,
        // trước đó là 14:00 UTC.
        let zone = TimeZone::get("America/New_York").unwrap();
        let calendar = Calendar::new(&default_hours(), &[], zone).unwrap();
        // Thứ Sáu 2026-03-06 16:00 EST (21:00Z) còn 60 phút; thứ Hai 2026-03-09 08:00 EDT (12:00Z) làm tiếp 60 phút.
        let due = calendar.add(at("2026-03-06T21:00:00Z"), 120).unwrap();
        assert_eq!(due, at("2026-03-09T13:00:00Z"));
        // Phép ngược khớp: 120 phút làm việc giữa hai mốc đó.
        assert_eq!(calendar.between(at("2026-03-06T21:00:00Z"), at("2026-03-09T13:00:00Z")), 120);
    }
}
