//! [`Timestamp`]: an instant in time, always interpreted as UTC.

use std::fmt;
use std::ops::{Add, Sub};
use std::str::FromStr;

use jiff::tz::TimeZone;
use jiff::{RoundMode, SignedDuration, TimestampRound, Unit};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::format::{self, UtcSuffix};
use super::{Date, DateTime, Duration, ParseError, Precision, Zone};

/// An instant (UTC). Replaces `chrono::DateTime<Utc>` / `sea_orm::prelude::DateTimeUtc`.
///
/// Range: [`MIN`](Self::MIN) to [`MAX`](Self::MAX). Every value built in the program is in it, so it can be written to a
/// column and read back on SQLite and Postgres: the constructors return `None` outside the range.
///
/// - JSON: an RFC 3339 UTC string (`"2026-11-21T10:00:00.123456Z"`); accepts any offset (`+07:00`).
/// - Database column: `schema::timestamp_with_time_zone` — the storage form `chrono` wrote (see `time.rs`).
/// - Values created in the program ([`Timestamp::now`], `From<jiff::Timestamp>`) have microsecond precision,
///   same as Postgres. Values read from the database keep the stored precision (old SQLite data may have
///   nanoseconds): truncating them would make a `>` comparison against that very row wrong (pagination would
///   repeat the row).
//
// `#[derive(PartialOrd, Ord)]`: so sánh theo thời điểm (kiểu bọc chỉ có một trường).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(jiff::Timestamp);

impl Timestamp {
    /// 1970-01-01T00:00:00Z.
    pub const UNIX_EPOCH: Timestamp = Timestamp(jiff::Timestamp::UNIX_EPOCH);
    /// The earliest instant: 0001-01-01T00:00:00Z (Postgres has no year 0).
    pub const MIN: Timestamp = Timestamp(jiff::Timestamp::constant(-62_135_596_800, 0));
    /// The latest instant: 9999-12-30T22:00:00.999999Z (the last microsecond `jiff` holds).
    //
    // Phần nano sau micro giây cuối bị bỏ: Postgres làm tròn nó lên giây kế, ra ngoài khoảng `jiff` đọc được.
    pub const MAX: Timestamp = Timestamp(jiff::Timestamp::constant(253_402_207_200, 999_999_000));

    /// `None` outside [`MIN`](Self::MIN)…[`MAX`](Self::MAX).
    pub(super) fn checked(inner: jiff::Timestamp) -> Option<Self> {
        let at = Timestamp(inner);
        (Timestamp::MIN..=Timestamp::MAX).contains(&at).then_some(at)
    }

    /// Now, truncated to microseconds. The one source of the current time for the kernel and modules: in tests it
    /// reads the test's clock (`autoxide_testkit::TestDatabase::clock`), so a rule that depends on time is tested by
    /// moving that clock instead of waiting.
    pub fn now() -> Self {
        super::clock::now()
    }

    /// Wraps keeping the precision unchanged — only for values read from storage (database, `chrono` bridge).
    pub(super) fn exact(inner: jiff::Timestamp) -> Self {
        Timestamp(inner)
    }

    /// From microseconds since 1970-01-01T00:00:00Z. `None` outside [`MIN`](Self::MIN)…[`MAX`](Self::MAX).
    pub fn from_unix_micros(micros: i64) -> Option<Self> {
        jiff::Timestamp::from_microsecond(micros).ok().and_then(Timestamp::checked)
    }

    /// Adds `months` months in the UTC calendar, keeping the time of day; a day that does not exist in the
    /// target month becomes the last day of the month (31/01 + 1 month = 28/02) — like
    /// `chrono::DateTime<Utc>::checked_add_months`. `None` when outside the range.
    pub fn checked_add_months(self, months: i32) -> Option<Self> {
        let civil = jiff::tz::Offset::UTC.to_datetime(self.0);
        let later = civil.checked_add(jiff::Span::new().try_months(months).ok()?).ok()?;
        jiff::tz::Offset::UTC.to_timestamp(later).ok().and_then(Timestamp::checked)
    }

    /// An instant from the UTC calendar (`2026-11-21 10:00:00`). `None` when the date and time do not exist.
    pub fn from_utc(
        year: i16,
        month: i8,
        day: i8,
        hour: i8,
        minute: i8,
        second: i8,
    ) -> Option<Self> {
        let civil = jiff::civil::DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
        jiff::tz::Offset::UTC.to_timestamp(civil).ok().and_then(Timestamp::checked)
    }

    /// From seconds and nanoseconds since 1970-01-01T00:00:00Z, keeping the precision unchanged (e.g. the
    /// instant inside a UUIDv7).
    pub fn from_unix(seconds: i64, nanos: u32) -> Option<Self> {
        let nanos = i32::try_from(nanos).ok()?;
        jiff::Timestamp::new(seconds, nanos).ok().and_then(Timestamp::checked)
    }

    /// Parses RFC 3339 exactly like `chrono::DateTime::parse_from_rfc3339`: `YYYY-MM-DDTHH:MM:SS[.f]` then
    /// `Z` or `±HH:MM` (accepts `t`, `z` and a space in place of `T`). Stricter than [`FromStr`] — used where
    /// this was previously checked with `parse_from_rfc3339`.
    pub fn parse_rfc3339(input: &str) -> Result<Self, ParseError> {
        if !format::is_rfc3339(input) {
            return Err(ParseError::new(input, "an RFC 3339 date-time"));
        }
        input.parse()
    }

    /// From seconds since 1970-01-01T00:00:00Z.
    pub fn from_unix_seconds(seconds: i64) -> Option<Self> {
        jiff::Timestamp::from_second(seconds).ok().and_then(Timestamp::checked)
    }

    /// Nanoseconds since 1970-01-01T00:00:00Z, exactly (no truncation): for a cursor that must compare equal to the
    /// stored value (old SQLite rows may hold nanoseconds).
    pub(crate) fn as_unix_nanos(self) -> i128 {
        self.0.as_nanosecond()
    }

    /// From nanoseconds since 1970-01-01T00:00:00Z, keeping them all. `None` before [`MIN`](Self::MIN) or past what
    /// `jiff` can represent.
    //
    // Cursor do client gửi lại: năm trước 1 thì Postgres không đọc được. Biên trên KHÔNG kẹp ở `MAX`: dòng SQLite cũ
    // có thể mang nano giây quá `MAX`, và cursor phải bằng đúng giá trị đã lưu.
    pub(crate) fn from_unix_nanos(nanos: i128) -> Option<Self> {
        let at = Timestamp(jiff::Timestamp::from_nanosecond(nanos).ok()?);
        (at >= Timestamp::MIN).then_some(at)
    }

    /// Microseconds since 1970-01-01T00:00:00Z (the smaller part is truncated).
    pub fn as_unix_micros(self) -> i64 {
        floor_div(self.0, 1_000)
    }

    /// Seconds since 1970-01-01T00:00:00Z (the fractional part is truncated toward negative infinity, like `jiff`).
    pub fn as_unix_seconds(self) -> i64 {
        floor_div(self.0, 1_000_000_000)
    }

    /// Adds a span; `None` when the result leaves the range [`MIN`](Self::MIN)…[`MAX`](Self::MAX).
    //
    // `impl Into<Duration>`: chỗ gọi cũ còn truyền `jiff::SignedDuration` vẫn biên dịch (đường cũ).
    pub fn checked_add(self, duration: impl Into<Duration>) -> Option<Self> {
        self.0.checked_add(duration.into().to_jiff()).ok().and_then(Timestamp::checked)
    }

    /// Subtracts a span; `None` when the result leaves the range [`MIN`](Self::MIN)…[`MAX`](Self::MAX).
    pub fn checked_sub(self, duration: impl Into<Duration>) -> Option<Self> {
        self.0.checked_sub(duration.into().to_jiff()).ok().and_then(Timestamp::checked)
    }

    /// `self - earlier` as a [`Duration`], negative when `earlier` is later; below a microsecond is truncated.
    pub fn since(self, earlier: Timestamp) -> Duration {
        Duration::from(self.0.duration_since(earlier.0))
    }

    /// Old path: use [`Timestamp::since`]. `self - earlier` (negative when `earlier` is later).
    pub(crate) fn duration_since(self, earlier: Timestamp) -> SignedDuration {
        self.0.duration_since(earlier.0)
    }

    /// The local date and time of this instant in `zone` (below a second is dropped).
    pub fn to_local(self, zone: &super::TimeZone) -> DateTime {
        DateTime::from_jiff(self.0.to_zoned_datetime(zone.jiff_zone().clone()).datetime())
    }

    /// Cuts down to `unit` (`TimeUnit::Microsecond`, `TimeUnit::Hour`…), dropping everything smaller, without
    /// rounding up: `10:59:59.9` to the hour is `10:00`. Before 1970 the cut still goes to the earlier instant
    /// (`23:59:58.5` on 1969-12-31 to the second is `23:59:58`), like Postgres `date_trunc` and `truncate`.
    /// A value read from old SQLite data may carry nanoseconds; cut it to microseconds before comparing it with a value
    /// from Postgres.
    pub fn truncate_to(self, unit: super::TimeUnit) -> Self {
        self.truncate(unit.to_jiff())
    }

    /// Old path: use [`truncate_to`](Self::truncate_to) (a kernel unit, not `jiff`'s). Truncates to unit `unit`
    /// (seconds, minutes…), without rounding up.
    pub(crate) fn truncate(self, unit: Unit) -> Self {
        let round = TimestampRound::new().smallest(unit).mode(RoundMode::Trunc);
        // Làm tròn chỉ lỗi khi `unit` lớn hơn giờ hay kết quả ra ngoài khoảng: giữ nguyên giá trị khi đó.
        self.0.round(round).map(Timestamp).unwrap_or(self)
    }

    /// The calendar date in time zone `zone` (e.g. the Vietnam date of an order).
    pub fn date_in(self, zone: &impl Zone) -> Date {
        Date::from(self.0.to_zoned_datetime(zone.jiff_zone().clone()).date())
    }

    /// RFC 3339 as JSON returns it: `2026-11-21T10:00:00.123456Z` (UTC, `Z` suffix, 0/3/6/9 fractional digits).
    pub fn to_json_string(self) -> String {
        format::write_timestamp(self.0, UtcSuffix::Z)
    }

    /// RFC 3339 in the local time of `zone`, with the offset (`2026-11-23T09:00:00+07:00`), like
    /// `chrono`'s `with_timezone(&tz).to_rfc3339()`: so a reader sees the time at that place.
    pub fn to_rfc3339_in(self, zone: &impl Zone) -> String {
        format::write_zoned(self.0, zone.jiff_zone())
    }

    /// RFC 3339 with the `+00:00` suffix — exactly the string `chrono::DateTime<Utc>::to_rfc3339()` produces
    /// (exports and strings already sent out earlier stay unchanged).
    pub fn to_rfc3339(self) -> String {
        format::write_timestamp(self.0, UtcSuffix::Offset)
    }

    /// RFC 3339 with a fixed number of fractional digits (`precision`) and the suffix `Z` (`use_z`) or
    /// `+00:00` — like `chrono::DateTime::to_rfc3339_opts`.
    pub fn to_rfc3339_opts(self, precision: Precision, use_z: bool) -> String {
        let suffix = if use_z { UtcSuffix::Z } else { UtcSuffix::Offset };
        format::write_timestamp_with(self.0, precision, suffix)
    }

    /// Formats with a `strftime` pattern (`%Y-%m-%d`, `%H:%M`, `%a, %d %b %Y %H:%M:%S GMT`…), in UTC. A bad
    /// pattern (a coding error) gives an empty string.
    pub fn format(self, pattern: &str) -> String {
        let zoned = self.0.to_zoned_datetime(TimeZone::UTC);
        jiff::fmt::strtime::format(pattern, &zoned).unwrap_or_default()
    }

    /// The calendar date in UTC.
    pub fn date_utc(self) -> Date {
        self.date_in(&super::TimeZone::UTC)
    }

    /// From milliseconds since 1970-01-01T00:00:00Z.
    pub fn from_unix_millis(millis: i64) -> Option<Self> {
        jiff::Timestamp::from_millisecond(millis).ok().and_then(Timestamp::checked)
    }

    /// Milliseconds since 1970-01-01T00:00:00Z (the smaller part is truncated).
    pub fn as_unix_millis(self) -> i64 {
        floor_div(self.0, 1_000_000)
    }

    /// The string stored in a SQLite column (`…+00:00`), also the string Postgres reads into `timestamptz`.
    pub(super) fn to_sql_text(self) -> String {
        format::write_timestamp(self.0, UtcSuffix::Offset)
    }
}

/// Defaults to 1970-01-01T00:00:00Z, like `chrono::DateTime<Utc>`.
impl Default for Timestamp {
    fn default() -> Self {
        Timestamp::UNIX_EPOCH
    }
}

impl From<jiff::Timestamp> for Timestamp {
    /// Truncates to microseconds (Postgres precision) and clamps to [`Timestamp::MIN`]…[`Timestamp::MAX`].
    fn from(value: jiff::Timestamp) -> Self {
        Timestamp(value).truncate(Unit::Microsecond).clamp(Timestamp::MIN, Timestamp::MAX)
    }
}

impl From<Timestamp> for jiff::Timestamp {
    fn from(value: Timestamp) -> Self {
        value.0
    }
}

// Cộng / trừ bằng toán tử như `chrono` (`now + Duration::hours(1)`). Ra ngoài `MIN`…`MAX` thì kẹp về `MIN` / `MAX`
// như toán tử với `Duration` của kernel — không dừng chương trình (luật cấm panic); cần biết có tràn thì dùng
// `checked_add`.
impl Add<SignedDuration> for Timestamp {
    type Output = Timestamp;

    fn add(self, duration: SignedDuration) -> Timestamp {
        self.checked_add(duration).unwrap_or(if duration.is_negative() {
            Timestamp::MIN
        } else {
            Timestamp::MAX
        })
    }
}

impl Sub<SignedDuration> for Timestamp {
    type Output = Timestamp;

    fn sub(self, duration: SignedDuration) -> Timestamp {
        self.checked_sub(duration).unwrap_or(if duration.is_negative() {
            Timestamp::MAX
        } else {
            Timestamp::MIN
        })
    }
}

impl Sub for Timestamp {
    type Output = SignedDuration;

    fn sub(self, earlier: Timestamp) -> SignedDuration {
        self.duration_since(earlier)
    }
}

// `Display` như `chrono::DateTime<Utc>` (`2026-11-21 10:00:00.123456 UTC`): câu thông báo, log, tên file đã có
// từ trước giữ nguyên.
impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format::write_display(self.0))
    }
}

// `Debug` như `chrono` (RFC 3339, đuôi `Z`).
impl fmt::Debug for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_json_string())
    }
}

impl FromStr for Timestamp {
    type Err = ParseError;

    /// RFC 3339 with a time offset (`Z`, `+07:00`), year 0001 to 9999 in UTC, truncated to microseconds - the
    /// precision Postgres stores (it would round the rest, SQLite would keep it): the same value is then stored,
    /// compared and paged the same on both databases, and equals what is read back.
    fn from_str(input: &str) -> Result<Self, ParseError> {
        format::parse_timestamp(input)
            // So TRƯỚC khi đổi: `From` kẹp về `MIN`, còn đầu vào trước năm 1 phải bị từ chối.
            .filter(|at| *at >= Timestamp::MIN.0)
            .map(Timestamp::from)
            .ok_or_else(|| {
                ParseError::new(input, "an RFC 3339 date-time with offset, year 0001 to 9999")
            })
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_json_string())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `Cow` thay vì `&str`: chuỗi JSON có ký tự thoát không mượn được từ đầu vào.
        let text = std::borrow::Cow::<'de, str>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Number of units (`unit` nanoseconds) since 1970, rounded DOWN like `chrono` (`timestamp()`,
/// `timestamp_millis()`…). `jiff` truncates toward 0, so before 1970 with a fractional part (-0.5 seconds)
/// the two differ: -1 second versus 0.
fn floor_div(at: jiff::Timestamp, unit: i128) -> i64 {
    // Mọi thời điểm `jiff` biểu diễn được (năm ±9999) đều vừa `i64` ở đơn vị micro giây trở lên.
    i64::try_from(at.as_nanosecond().div_euclid(unit)).unwrap_or(i64::MIN)
}
