//! Compares the time types with `chrono` (the old library, removed): the SQLite storage string, JSON and
//! parsing must be identical, so old data and clients see no difference. The
//! `chrono` values live in `golden.json`, generated ONCE with chrono 0.4.45 + chrono-tz 0.10.4 + utoipa 6
//! (feature `chrono`) while both were still used side by side — do not edit by hand.

use jiff::{SignedDuration, Unit};
use serde_json::Value;

use super::{Date, Duration, Precision, Timestamp};

/// Reference table generated from `chrono`.
fn golden() -> Value {
    serde_json::from_str(include_str!("golden.json")).unwrap()
}

fn rows(key: &str) -> Vec<Value> {
    golden()[key].as_array().unwrap().clone()
}

/// The instant of one `timestamps` row: whole seconds, 1–9 fractional digits, near midnight, leap years,
/// before 1970, near the upper limit of `jiff` (9999-12-30T22:00Z).
fn timestamp_of(row: &Value) -> Timestamp {
    let nanos = u32::try_from(row["nanos"].as_u64().unwrap()).unwrap();
    Timestamp::from_unix(row["seconds"].as_i64().unwrap(), nanos).unwrap()
}

fn date_of(row: &Value) -> Date {
    let ymd = row["ymd"].as_array().unwrap();
    let part = |index: usize| ymd[index].as_i64().unwrap();
    Date::new(
        i16::try_from(part(0)).unwrap(),
        i8::try_from(part(1)).unwrap(),
        i8::try_from(part(2)).unwrap(),
    )
    .unwrap()
}

/// A string or `null` from the table → `Option<&str>`.
fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// Like [`text`], but a date outside years 0001 to 9999 (`0000-…`, `-0001-…`, `+10000-…`, which `chrono` can
/// represent) becomes `None`: the add-days / add-months functions return `None` instead of a value that cannot be
/// stored in both databases.
fn date_text(value: &Value) -> Option<&str> {
    value.as_str().filter(|day| !day.starts_with(['+', '-']) && !day.starts_with("0000"))
}

#[test]
fn chuoi_luu_sqlite_va_json_giong_het_chrono() {
    for row in rows("timestamps") {
        let ours = timestamp_of(&row);
        assert_eq!(ours.to_sql_text(), row["sqlite"].as_str().unwrap(), "{row}");
        assert_eq!(serde_json::to_value(ours).unwrap(), row["json"], "{row}");
    }
}

#[test]
fn chuoi_khac_va_so_giay_giong_chrono() {
    for row in rows("timestamps") {
        let ours = timestamp_of(&row);
        assert_eq!(ours.to_rfc3339(), row["rfc3339"].as_str().unwrap(), "{row}");
        assert_eq!(ours.to_string(), row["display"].as_str().unwrap(), "{row}");
        assert_eq!(format!("{ours:?}"), row["debug"].as_str().unwrap(), "{row}");
        assert_eq!(
            ours.to_rfc3339_opts(Precision::Micros, true),
            row["micros_z"].as_str().unwrap()
        );
        assert_eq!(
            ours.to_rfc3339_opts(Precision::Seconds, false),
            row["secs_offset"].as_str().unwrap()
        );
        for (pattern, expected) in row["formats"].as_object().unwrap() {
            assert_eq!(ours.format(pattern), expected.as_str().unwrap(), "{pattern} {row}");
        }
        assert_eq!(ours.date_utc().to_string(), row["date"].as_str().unwrap());
        // `chrono` làm tròn XUỐNG trước 1970 (-0,5 giây là -1 giây), `jiff` cắt về 0: kernel theo `chrono`.
        assert_eq!(ours.as_unix_seconds(), row["unix_seconds"].as_i64().unwrap(), "{row}");
        assert_eq!(ours.as_unix_millis(), row["unix_millis"].as_i64().unwrap(), "{row}");
        assert_eq!(ours.as_unix_micros(), row["unix_micros"].as_i64().unwrap(), "{row}");
    }
}

// Chuỗi UTC `…Z` của `chrono` cắt về micro giây: kernel cắt đầu vào về độ chính xác Postgres lưu (chrono giữ nano).
fn to_micros(utc: &str) -> String {
    match utc.strip_suffix('Z').and_then(|rest| rest.split_once('.')) {
        Some((head, fraction)) if fraction.len() > 6 => format!("{head}.{}Z", &fraction[..6]),
        _ => utc.to_owned(),
    }
}

#[test]
fn doc_json_nhu_chrono() {
    for row in rows("json_inputs") {
        let ours: Option<Timestamp> = serde_json::from_value(row["input"].clone()).ok();
        let expected = text(&row["utc"]).map(to_micros);
        assert_eq!(ours.map(Timestamp::to_json_string), expected, "{row}");
    }
}

#[test]
fn doc_rfc3339_chat_nhu_chrono() {
    for row in rows("rfc3339_inputs") {
        let ours = Timestamp::parse_rfc3339(row["input"].as_str().unwrap()).ok();
        let expected = text(&row["utc"]).map(to_micros);
        assert_eq!(ours.map(Timestamp::to_json_string), expected, "{row}");
    }
}

#[test]
fn ngay_giong_het_chrono() {
    for row in rows("dates") {
        let ours = date_of(&row);
        assert_eq!(ours.to_string(), row["display"].as_str().unwrap());
        assert_eq!(serde_json::to_value(ours).unwrap(), row["json"]);
        assert_eq!(
            i64::from(ours.day_of_week().number_from_monday()) - 1,
            row["weekday0"].as_i64().unwrap()
        );
        assert_eq!(i64::from(ours.ordinal()), row["ordinal"].as_i64().unwrap());
        for (months, expected) in row["add_months"].as_object().unwrap() {
            let months: i32 = months.parse().unwrap();
            let found = ours.checked_add_months(months).map(|day| day.to_string());
            assert_eq!(found.as_deref(), date_text(expected), "{row} {months}");
        }
        let show = |day: Option<Date>| day.map(|day| day.to_string());
        assert_eq!(show(ours.checked_add_days(40)).as_deref(), date_text(&row["add_days_40"]));
        assert_eq!(show(ours.succ()).as_deref(), date_text(&row["succ"]), "{row}");
        assert_eq!(show(ours.pred()).as_deref(), date_text(&row["pred"]), "{row}");
        assert_eq!(ours.format("%d/%m/%Y"), row["ddmmyyyy"].as_str().unwrap());
        // 9999-12-31T00:00Z vượt giới hạn trên của `jiff`: kẹp về `Timestamp::MAX`.
        let start = row["start_of_day"].as_str().unwrap().parse().unwrap_or(Timestamp::MAX);
        assert_eq!(ours.start_of_day_utc(), start, "{row}");
    }
    assert_eq!("2026-02-29".parse::<Date>().ok(), None);
    assert_eq!("2026-11-21T00:00:00".parse::<Date>().ok(), None);
    assert_eq!("2026-1-21".parse::<Date>().ok(), None);
    assert_eq!("2026-11-21".parse::<Date>().unwrap(), Date::new(2026, 11, 21).unwrap());
    let a = Date::new(2026, 3, 1).unwrap();
    assert_eq!(a.days_since(Date::new(2026, 2, 1).unwrap()), 28);
    assert_eq!(Date::new(2026, 2, 1).unwrap().days_since(a), -28);
    let vietnam = jiff::tz::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
    assert_eq!(a.start_of_day_in(&vietnam).unwrap().to_json_string(), "2026-02-28T17:00:00Z");
}

#[test]
fn ngay_theo_mau_va_gio_trong_ngay_doc_nhu_chrono() {
    for row in rows("date_patterns") {
        let found =
            Date::parse_from_str(row["input"].as_str().unwrap(), row["pattern"].as_str().unwrap());
        assert_eq!(found.ok().map(|day| day.to_string()).as_deref(), text(&row["date"]), "{row}");
    }
    for row in rows("clock") {
        let ours = super::TimeOfDay::parse_hm(row["input"].as_str().unwrap())
            .map(|time| Value::from(vec![i64::from(time.hour()), i64::from(time.minute())]));
        assert_eq!(ours.unwrap_or(Value::Null), row["hm"], "{row}");
    }
}

#[test]
fn openapi_giong_het_chrono() {
    use utoipa::PartialSchema as _;

    // Trường trong struct: `utoipa` nhận kiểu theo tên, phải ra đúng schema như kiểu `chrono` cũ.
    #[derive(utoipa::ToSchema)]
    #[allow(dead_code)]
    struct New {
        at: Timestamp,
        maybe_at: Option<Timestamp>,
        day: Date,
        days: Vec<Date>,
    }

    assert_eq!(serde_json::to_value(New::schema()).unwrap(), golden()["openapi"]);
}

#[test]
fn gio_dia_phuong_doi_ra_thoi_diem_nhu_chrono_earliest() {
    // Giờ địa phương dạng `YYYY-MM-DDTHH:MM[:SS]` thành `DateTime` của kernel.
    fn local(raw: &str) -> super::DateTime {
        let parsed = raw.parse::<jiff::civil::DateTime>().unwrap();
        let time = super::TimeOfDay::new(parsed.hour(), parsed.minute(), parsed.second()).unwrap();
        super::DateTime::new(Date::from(parsed.date()), time)
    }
    // Giờ nhảy mùa hè: không có; giờ lặp lại: lần sớm hơn.
    let new_york = super::TimeZone::get("America/New_York").unwrap();
    for row in rows("new_york_earliest") {
        let ours = new_york
            .to_timestamp(local(row["local"].as_str().unwrap()))
            .map(Timestamp::to_json_string);
        assert_eq!(ours.as_deref(), text(&row["utc"]), "{row}");
    }
    let vietnam = super::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
    assert_eq!(
        vietnam.to_timestamp(local("2026-11-16T08:00")).map(Timestamp::to_json_string).as_deref(),
        Some("2026-11-16T01:00:00Z")
    );
}

#[test]
fn rfc3339_theo_gio_dia_phuong_nhu_chrono() {
    for row in rows("local_rfc3339") {
        let ours = Timestamp::from_unix_micros(row["micros"].as_i64().unwrap()).unwrap();
        for zone in ["Asia/Ho_Chi_Minh", "America/New_York", "UTC"] {
            let found = ours.to_rfc3339_in(&super::TimeZone::get(zone).unwrap());
            assert_eq!(found, row[zone].as_str().unwrap(), "{zone} {row}");
        }
    }
}

#[test]
fn cong_thang_nhu_chrono() {
    for row in rows("add_months") {
        let from = Timestamp::parse_rfc3339(row["from"].as_str().unwrap()).unwrap();
        let months = i32::try_from(row["months"].as_i64().unwrap()).unwrap();
        let found = from.checked_add_months(months).map(Timestamp::to_rfc3339);
        assert_eq!(found.as_deref(), text(&row["result"]), "{row}");
    }
}

#[test]
fn doc_moi_dang_sqlite_chrono_doc_duoc() {
    // Danh sách dạng `sqlx` + `chrono` nhận ở cột SQLite (sqlx-sqlite, `decode_datetime_from_text`).
    let cases = [
        ("2026-11-21T10:00:00.123456+00:00", "2026-11-21T10:00:00.123456Z"),
        ("2026-11-21T10:00:00+07:00", "2026-11-21T03:00:00Z"),
        ("2026-11-21 10:00:00", "2026-11-21T10:00:00Z"),
        ("2026-11-21 10:00:00.250", "2026-11-21T10:00:00.250Z"),
        ("2026-11-21 10:00", "2026-11-21T10:00:00Z"),
        ("2026-11-21 10:00Z", "2026-11-21T10:00:00Z"),
        ("2026-11-21 10:00+07:00", "2026-11-21T03:00:00Z"),
        ("2026-11-21 10:00:00.5Z", "2026-11-21T10:00:00.500Z"),
        ("2026-11-21 10:00:00.5+07:00", "2026-11-21T03:00:00.500Z"),
        ("2026-11-21T10:00", "2026-11-21T10:00:00Z"),
        ("2026-11-21T10:00Z", "2026-11-21T10:00:00Z"),
        ("2026-11-21T10:00:00", "2026-11-21T10:00:00Z"),
        ("2026-11-21T10:00:00.5Z", "2026-11-21T10:00:00.500Z"),
    ];
    for (stored, expected) in cases {
        let parsed = super::format::parse_lenient_timestamp(stored).map(Timestamp::exact);
        assert_eq!(
            parsed.map(|value| value.to_json_string()).as_deref(),
            Some(expected),
            "{stored}"
        );
    }
    assert_eq!(super::format::parse_lenient_timestamp("không phải ngày"), None);
}

#[test]
fn now_cat_ve_micro_giay() {
    // Phần lẻ của giây tối đa 6 chữ số (micro giây).
    let now = Timestamp::now().to_json_string();
    let fraction = now.split('.').nth(1).map_or(0, |rest| rest.trim_end_matches('Z').len());
    assert!(fraction <= 6, "{now}");
    let from_jiff = Timestamp::from(jiff::Timestamp::new(10, 123_456_789).unwrap());
    assert_eq!(from_jiff.to_json_string(), "1970-01-01T00:00:10.123456Z");
}

#[test]
fn tinh_toan_co_ban() {
    let start: Timestamp = "2026-11-21T10:00:00Z".parse().unwrap();
    let later = start + SignedDuration::from_hours(25);
    assert_eq!(later.to_json_string(), "2026-11-22T11:00:00Z");
    assert_eq!(later - start, SignedDuration::from_hours(25));
    assert!(later > start);
    let truncated: Timestamp =
        "2026-11-21T10:59:59.999Z".parse::<Timestamp>().unwrap().truncate(Unit::Minute);
    assert_eq!(truncated.to_json_string(), "2026-11-21T10:59:00Z");
    let vietnam = jiff::tz::TimeZone::get("Asia/Ho_Chi_Minh").unwrap();
    let late_evening: Timestamp = "2026-11-21T18:30:00Z".parse().unwrap();
    assert_eq!(late_evening.date_in(&vietnam).to_string(), "2026-11-22");
}

#[test]
fn mui_gio_theo_ten_phan_biet_hoa_thuong_nhu_chrono_tz() {
    for name in ["Asia/Ho_Chi_Minh", "UTC", "Asia/Saigon", "Etc/GMT+7", "US/Pacific"] {
        assert_eq!(
            super::TimeZone::get(name).map(|zone| zone.name().to_owned()).as_deref(),
            Some(name)
        );
    }
    for name in ["asia/ho_chi_minh", "utc", "Local", "", "Asia/Nowhere"] {
        assert!(super::TimeZone::get(name).is_none(), "{name}");
    }
}

#[test]
fn thoi_diem_theo_lich_utc() {
    let at = Timestamp::from_utc(2026, 11, 16, 18, 30, 5).unwrap();
    assert_eq!(at.to_json_string(), "2026-11-16T18:30:05Z");
    assert!(Timestamp::from_utc(2026, 2, 30, 0, 0, 0).is_none());
    assert!(Timestamp::from_utc(2026, 1, 1, 24, 0, 0).is_none());
}

// `truncate_to` (đơn vị của kernel) cho đúng kết quả của đường cũ `truncate(jiff::Unit)`, kể cả giá trị nano giây
// đọc từ dữ liệu SQLite cũ.
#[test]
fn cat_theo_don_vi_cua_kernel() {
    use super::TimeUnit;
    let at: Timestamp = "2026-11-16T18:30:05.123456789Z".parse().unwrap();
    for (unit, old) in [
        (TimeUnit::Microsecond, Unit::Microsecond),
        (TimeUnit::Millisecond, Unit::Millisecond),
        (TimeUnit::Second, Unit::Second),
        (TimeUnit::Minute, Unit::Minute),
        (TimeUnit::Hour, Unit::Hour),
    ] {
        assert_eq!(at.truncate_to(unit), at.truncate(old), "{unit:?}");
    }
    assert_eq!(
        at.truncate_to(TimeUnit::Microsecond).to_json_string(),
        "2026-11-16T18:30:05.123456Z"
    );
    assert_eq!(at.truncate_to(TimeUnit::Hour).to_json_string(), "2026-11-16T18:00:00Z");
    // Trước 1970: cắt về phía quá khứ (floor), như `date_trunc` của Postgres: 23:59:59.999999999 nằm trong micro giây
    // 23:59:59.999999. `jiff` ≥ 1.1.1 làm vậy; bản 1.1.0 cắt về 0 (ra 1970-01-01).
    let early: Timestamp = "1969-12-31T23:59:59.999999999Z".parse().unwrap();
    for (unit, old) in
        [(TimeUnit::Microsecond, Unit::Microsecond), (TimeUnit::Second, Unit::Second)]
    {
        assert_eq!(early.truncate_to(unit), early.truncate(old), "{unit:?}");
    }
    for unit in [TimeUnit::Microsecond, TimeUnit::Second] {
        assert_eq!(
            early.truncate_to(unit).to_json_string(),
            match unit {
                TimeUnit::Microsecond => "1969-12-31T23:59:59.999999Z",
                _ => "1969-12-31T23:59:59Z",
            },
            "{unit:?}"
        );
    }
    let before: Timestamp = "1969-12-31T23:59:58.5Z".parse().unwrap();
    assert_eq!(before.truncate_to(TimeUnit::Second).to_json_string(), "1969-12-31T23:59:58Z");
}

// Đầu vào giữ nano giây thì cắt về micro giây (Postgres làm tròn phần còn lại, SQLite giữ: hai database lệch nhau); năm
// 0 hay âm bị từ chối (Postgres không có năm 0, không đọc năm âm); cộng / trừ tràn kẹp về MIN / MAX, không panic.
#[test]
fn dau_vao_cat_micro_giay_va_nam_tu_1() {
    let at: Timestamp = "2026-01-01T00:00:00.999999999Z".parse().unwrap();
    assert_eq!(at.to_json_string(), "2026-01-01T00:00:00.999999Z");
    let json: Timestamp = serde_json::from_str("\"2026-01-01T00:00:00.9999995Z\"").unwrap();
    assert_eq!(json, at);
    for bad in [
        "0000-12-31T23:00:00Z",
        "0000-12-31T23:59:59.5Z",
        "-000001-01-01T00:00:00Z",
        "0001-01-01T00:30:00+01:00",
    ] {
        assert!(bad.parse::<Timestamp>().is_err(), "{bad}");
    }
    assert!("0001-01-01T00:00:00Z".parse::<Timestamp>().is_ok());
    assert!("0000-01-01".parse::<Date>().is_err());
    assert!("0001-01-01".parse::<Date>().is_ok());
    // Không cách dựng nào cho ra giá trị mà một trong hai database không giữ được.
    let first = Date::new(1, 1, 1).unwrap();
    assert_eq!(Date::new(0, 12, 31), None);
    assert_eq!(Date::new(-1, 1, 1), None);
    assert!(Date::parse_from_str("0000-12-31", "%Y-%m-%d").is_err());
    assert_eq!(
        (first.pred(), first.checked_sub_days(1), first.checked_add_months(-1)),
        (None, None, None)
    );
    assert_eq!(Date::from(jiff::civil::date(0, 6, 1)), first);
    assert_eq!(Timestamp::MIN.to_json_string(), "0001-01-01T00:00:00Z");
    assert_eq!(Timestamp::MAX.to_json_string(), "9999-12-30T22:00:00.999999Z");
    assert_eq!(Timestamp::from_utc(0, 12, 31, 23, 0, 0), None);
    assert_eq!(Timestamp::from_unix_seconds(-62_135_596_801), None);
    assert_eq!(Timestamp::from_unix(253_402_207_200, 999_999_001), None);
    assert_eq!(Timestamp::from_unix_nanos(-62_135_596_800_000_000_001), None);
    assert_eq!(Timestamp::from_unix_nanos(-62_135_596_800_000_000_000), Some(Timestamp::MIN));
    assert_eq!(Timestamp::MIN.checked_sub(Duration::from_micros(1)), None);
    assert_eq!(Timestamp::MAX.checked_add(Duration::from_micros(1)), None);
    assert_eq!(Timestamp::from(jiff::Timestamp::MIN), Timestamp::MIN);
    assert_eq!(Timestamp::from(jiff::Timestamp::MAX), Timestamp::MAX);
    assert_eq!(first.start_of_day_utc(), Timestamp::MIN);
    assert_eq!(first.start_of_day_in(&super::TimeZone::fixed(3600).unwrap()), None);
    let hour = jiff::SignedDuration::from_hours(1);
    assert_eq!(Timestamp::MAX + hour, Timestamp::MAX);
    assert_eq!(Timestamp::MIN - hour, Timestamp::MIN);
    assert_eq!(Timestamp::MIN + -hour, Timestamp::MIN);
    assert_eq!(Timestamp::MAX - -hour, Timestamp::MAX);
}
