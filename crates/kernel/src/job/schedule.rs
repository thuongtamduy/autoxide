//! Periodic schedules a module declares (`Manifest::schedules`): when a turn starts ([`Slot`]) and whom it is for (one
//! job for the whole database, or one per tenant — `job/each_tenant.rs`).

use std::time::Duration;

use serde_json::Value;

use crate::time::{Date, TimeOfDay, TimeZone, Timestamp};

/// A periodic schedule: puts one job of kind `kind` on the queue each turn — every `every` ([`Schedule::new`]) or once
/// a day at a local time ([`Schedule::daily`]). Even with several workers running at once there is only one job per
/// turn.
///
/// The job belongs to the whole database (`JobContext::tenant` is `None`), or with
/// [`for_each_tenant`](Self::for_each_tenant) to each active tenant.
///
/// A turn whose start passed while no worker ran is made up for once: when a worker starts, the most recent turn is
/// queued if it was not, and older missed turns are not. Write the job so that it does everything due by now, not only
/// one day's share.
///
/// To turn a schedule of the whole database into one for each tenant, give it a new job kind: during a rolling upgrade a
/// server of the previous version would hand the kernel's job of the new schedule to the module.
///
/// ```
/// use autoxide_kernel::job::Schedule;
///
/// // One job per tenant, each day at midnight in Vietnam, spread over the first half hour.
/// let schedule = Schedule::daily("catalog.readiness", "catalog.check_readiness", "00:00", "Asia/Ho_Chi_Minh")
///     .for_each_tenant()
///     .spread_over(std::time::Duration::from_secs(1800));
/// assert!(schedule.is_for_each_tenant());
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Schedule {
    /// The schedule name, unique within the module: `<module>.<name>`.
    pub name: &'static str,
    pub kind: &'static str,
    /// The time between two turns; 24 hours for a [`daily`](Self::daily) schedule.
    pub every: Duration,
    pub payload: Value,
    /// Only puts jobs on the queue of the control database (placement `main`), not every database: for work
    /// that touches only control-plane tables (e.g. re-checking a tenant's custom domain).
    pub control_only: bool,
    daily: Option<Daily>,
    each_tenant: bool,
    spread: Duration,
}

/// The local time of a daily schedule, or why it could not be read (reported when the program starts).
#[derive(Debug, Clone, PartialEq)]
enum Daily {
    At { time: TimeOfDay, zone: TimeZone },
    Invalid(String),
}

/// One turn of a schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Slot {
    /// Names the turn within the schedule: the number of the interval, or the local date.
    pub(super) key: String,
    /// When the turn starts.
    pub(super) at: Timestamp,
    /// When the next turn starts: from then on this one is over.
    pub(super) until: Timestamp,
}

/// The longest schedule name: its turns' unique keys (`schedule:<name>:<turn>:<tenant>`) must fit the column.
const NAME_MAX: usize = 128;

impl Schedule {
    /// A turn every `every`, counted from 1970-01-01T00:00:00Z.
    pub fn new(name: &'static str, kind: &'static str, every: Duration) -> Self {
        Schedule {
            name,
            kind,
            every,
            payload: Value::Null,
            control_only: false,
            daily: None,
            each_tenant: false,
            spread: Duration::ZERO,
        }
    }

    /// A turn each day at local time `time` (`HH:MM`) of the IANA time zone `zone` (`Asia/Ho_Chi_Minh`).
    ///
    /// Exactly one turn per local date, daylight saving time included: a time that happens twice on a date counts the
    /// first time, one the clocks skip counts at the first minute after the gap. A time or zone that cannot be read
    /// fails the start of the program.
    pub fn daily(name: &'static str, kind: &'static str, time: &str, zone: &str) -> Self {
        let daily = match (TimeOfDay::parse_hm(time), TimeZone::get(zone)) {
            (Some(time), Some(zone)) => Daily::At { time, zone },
            (None, _) => Daily::Invalid(format!("`{time}` is not a time of day (`HH:MM`)")),
            (_, None) => Daily::Invalid(format!(
                "`{zone}` is not an IANA time zone (such as `Asia/Ho_Chi_Minh`)"
            )),
        };
        Schedule { daily: Some(daily), ..Self::new(name, kind, Duration::from_secs(86_400)) }
    }

    /// Runs only on the control database (see [`Schedule::control_only`]).
    #[must_use]
    pub const fn on_control_only(mut self) -> Self {
        self.control_only = true;
        self
    }

    /// Puts one job on the queue for **each tenant** each turn, on the tenant's own database: `JobContext::tenant` is
    /// that tenant, and the job works through `tenant.db()` like any job of a tenant.
    ///
    /// - Who gets one: every `active` tenant created no later than the start of the turn. A tenant created during a
    ///   turn starts with the next one.
    /// - Skipped for the turn: a tenant whose plan does not include the module or holds it read-only (unless the kind is
    ///   [`allowed_while_read_only`](super::JobRegistration::allowed_while_read_only) or
    ///   [`allowed_outside_plan`](super::JobRegistration::allowed_outside_plan)), and a tenant that is suspended,
    ///   deleted or merged.
    /// - Asked again every few minutes until the turn ends: a tenant in maintenance, being provisioned or moved to
    ///   another database, or whose database does not answer. It gets the job once it is active, wherever it lives
    ///   then.
    /// - Tenants are queued in batches, not in one go; [`spread_over`](Self::spread_over) spreads the runs too.
    ///
    /// Each tenant has at most one job per turn, however many servers run; one of an earlier turn that never ran (the
    /// servers were down, the plan held it back) does not run any more. A runner that puts its
    /// job off (`Deferred`) past the end of the turn leaves the work to the next one. A split leaves a waiting job with the source
    /// tenant and a merge takes it to the receiving one, unless `Manifest::relocation` says otherwise for the kind.
    #[must_use]
    pub const fn for_each_tenant(mut self) -> Self {
        self.each_tenant = true;
        self
    }

    /// Spreads the runs of a [`for_each_tenant`](Self::for_each_tenant) schedule over `window` after the start of the
    /// turn, so that thousands of tenants do not hold up the module's other jobs at once. A tenant keeps its place in the
    /// window from turn to turn. At most half the time between two turns.
    #[must_use]
    pub const fn spread_over(mut self, window: Duration) -> Self {
        self.spread = window;
        self
    }

    /// Whether each tenant gets its own job ([`for_each_tenant`](Self::for_each_tenant)).
    pub const fn is_for_each_tenant(&self) -> bool {
        self.each_tenant
    }

    /// The local time (`HH:MM`) and time zone of a [`daily`](Self::daily) schedule.
    pub(crate) fn local_time(&self) -> Option<(String, String)> {
        match &self.daily {
            Some(Daily::At { time, zone }) => Some((time.to_hm(), zone.name().to_owned())),
            _ => None,
        }
    }

    pub(super) const fn spread(&self) -> Duration {
        self.spread
    }

    /// What is wrong with the declaration, for the start of the program.
    pub(crate) fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if let Some(Daily::Invalid(reason)) = &self.daily {
            problems.push(format!("schedule `{}`: {reason}", self.name));
        }
        if self.each_tenant && self.name.len() > NAME_MAX {
            problems.push(format!(
                "schedule `{}`: the name of a schedule for each tenant has at most {NAME_MAX} characters",
                self.name
            ));
        }
        if self.each_tenant && self.control_only {
            problems.push(format!(
                "schedule `{}` is both `for_each_tenant` and `on_control_only`: the job of a tenant runs on the \
                 tenant's database",
                self.name
            ));
        }
        if !self.spread.is_zero() && !self.each_tenant {
            problems.push(format!(
                "schedule `{}`: `spread_over` is for a schedule `for_each_tenant`",
                self.name
            ));
        }
        if self.spread > self.every / 2 {
            problems.push(format!(
                "schedule `{}`: `spread_over` is longer than half the time between two turns",
                self.name
            ));
        }
        problems
    }

    /// The turn `now` falls in: the most recent one that has started. `None` when no turn can be told (a schedule the
    /// start of the program refuses, a clock outside the calendar).
    pub(super) fn slot(&self, now: Timestamp) -> Option<Slot> {
        match &self.daily {
            None => {
                let every = i64::try_from(std::cmp::max(self.every.as_secs(), 1)).ok()?;
                let number = now.as_unix_seconds().div_euclid(every);
                let start = number.checked_mul(every)?;
                Some(Slot {
                    key: number.to_string(),
                    at: Timestamp::from_unix_seconds(start)?,
                    // Chu kỳ dài tới mức lượt kế nằm ngoài lịch: lượt này không bao giờ hết.
                    until: start
                        .checked_add(every)
                        .and_then(Timestamp::from_unix_seconds)
                        .unwrap_or(Timestamp::MAX),
                })
            }
            Some(Daily::At { time, zone }) => daily_slot(*time, zone, now),
            Some(Daily::Invalid(_)) => None,
        }
    }
}

impl Schedule {
    /// Whether turn `turn` (a [`Slot::key`]) came before the one `now` falls in. `false` when they cannot be compared: a
    /// key from before the schedule changed between an interval and a daily time.
    // Chỉ "cũ hơn", không phải "khác": lịch vừa dời giờ muộn hơn thì lượt hiện tại lùi một ngày, còn job đã xếp của ngày mới
    // vẫn phải chạy (khoá của ngày đó đã có nên không ai xếp lại).
    pub(super) fn is_earlier(&self, turn: &str, now: Timestamp) -> bool {
        let Some(current) = self.slot(now) else { return false };
        fn older<T: std::str::FromStr + Ord>(turn: &str, current: &str) -> bool {
            matches!((turn.parse::<T>(), current.parse::<T>()), (Ok(turn), Ok(current)) if turn < current)
        }
        if self.daily.is_some() {
            older::<Date>(turn, &current.key)
        } else {
            older::<i64>(turn, &current.key)
        }
    }
}

/// The unique key of turn `slot` of schedule `name`: of its one job, or of each tenant's.
pub(super) fn slot_key(name: &str, slot: &str) -> String {
    format!("schedule:{name}:{slot}")
}

/// Days looked at on each side of today: one is enough on every ordinary date; the second is for a date a time zone left
/// out altogether (it moved across the date line).
const NEARBY_DAYS: i64 = 2;

fn daily_slot(time: TimeOfDay, zone: &TimeZone, now: Timestamp) -> Option<Slot> {
    let today = now.date_in(zone);
    let start = |days: i64| {
        let date = today.checked_add_days(days)?;
        Some((date, start_on(date, time, zone)?))
    };
    // Lượt gần nhất đã bắt đầu: hôm nay, hay hôm qua khi hôm nay chưa tới giờ.
    let (date, at) = (-NEARBY_DAYS..=1).rev().filter_map(start).find(|(_, at)| *at <= now)?;
    let until = (-NEARBY_DAYS..=NEARBY_DAYS)
        .filter_map(start)
        .map(|(_, at)| at)
        .find(|next| *next > now)
        .unwrap_or(Timestamp::MAX);
    Some(Slot { key: date.to_string(), at, until })
}

/// The instant `time` comes on `date` in `zone`: the first one when the clocks are set back over it, the first minute
/// after the gap when they jump over it; `None` for a date the zone left out.
fn start_on(date: Date, time: TimeOfDay, zone: &TimeZone) -> Option<Timestamp> {
    if let Some(at) = zone.to_timestamp(date.at(time)) {
        return Some(at);
    }
    // Giờ bị nhảy qua (bắt đầu giờ mùa hè): đi từng phút tới phút đầu tiên có thật trong ngày. Chỉ chạy vào ngày đổi giờ
    // và chỉ khi giờ hẹn rơi đúng khoảng trống (thường 60 phút).
    let from = i16::from(time.hour()) * 60 + i16::from(time.minute());
    (from + 1..24 * 60).find_map(|minute| {
        let hour = i8::try_from(minute / 60).ok()?;
        let minute = i8::try_from(minute % 60).ok()?;
        zone.to_timestamp(date.at(TimeOfDay::new(hour, minute, 0)?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    fn daily(time: &str, zone: &str) -> Schedule {
        Schedule::daily("demo.daily", "demo.work", time, zone)
    }

    // Mọi lượt khác nhau thấy được khi đồng hồ đi từng phút từ `from` tới `to`.
    fn turns(schedule: &Schedule, from: &str, to: &str) -> Vec<(String, String)> {
        let (mut now, to) = (utc(from), utc(to));
        let mut seen: Vec<Slot> = Vec::new();
        while now < to {
            let slot = schedule.slot(now).unwrap();
            assert!(slot.at <= now && now < slot.until, "{now}: {slot:?}");
            if seen.last() != Some(&slot) {
                if let Some(last) = seen.last() {
                    assert_eq!(last.until, slot.at, "no gap between two turns");
                }
                seen.push(slot);
            }
            now = now + jiff::SignedDuration::from_mins(1);
        }
        seen.into_iter().map(|slot| (slot.key, format!("{:?}", slot.at))).collect()
    }

    #[test]
    fn nua_dem_viet_nam() {
        let midnight = daily("00:00", "Asia/Ho_Chi_Minh");
        let slot = midnight.slot(utc("2026-12-23T16:59:59Z")).unwrap();
        assert_eq!((slot.key.as_str(), slot.at), ("2026-12-23", utc("2026-12-22T17:00:00Z")));
        assert_eq!(slot.until, utc("2026-12-23T17:00:00Z"));
        let slot = midnight.slot(utc("2026-12-23T17:00:00Z")).unwrap();
        assert_eq!((slot.key.as_str(), slot.at), ("2026-12-24", utc("2026-12-23T17:00:00Z")));
        assert!(midnight.problems().is_empty());
    }

    // Giờ mùa hè New York 2026: 08/03 nhảy 02:00 → 03:00, 01/11 lùi 02:00 → 01:00. Mỗi ngày địa phương đúng một lượt.
    #[test]
    fn gio_mua_he_khong_trung_khong_bo() {
        let keys = |turns: Vec<(String, String)>| -> Vec<String> {
            turns.into_iter().map(|(key, _)| key).collect()
        };
        let skipped = daily("02:30", "America/New_York");
        let spring = turns(&skipped, "2026-03-07T12:00:00Z", "2026-03-10T00:00:00Z");
        assert_eq!(keys(spring.clone()), ["2026-03-07", "2026-03-08", "2026-03-09"]);
        // 02:30 không có: phút đầu tiên sau khoảng trống là 03:00 giờ mùa hè (UTC-4).
        assert_eq!(utc(&spring[1].1), utc("2026-03-08T07:00:00Z"));
        assert_eq!(utc(&spring[2].1), utc("2026-03-09T06:30:00Z"));

        let twice = daily("01:30", "America/New_York");
        let autumn = turns(&twice, "2026-10-31T12:00:00Z", "2026-11-03T00:00:00Z");
        assert_eq!(keys(autumn.clone()), ["2026-10-31", "2026-11-01", "2026-11-02"]);
        assert_eq!(utc(&autumn[1].1), utc("2026-11-01T05:30:00Z"), "the first 01:30");
        assert_eq!(utc(&autumn[2].1), utc("2026-11-02T06:30:00Z"));
    }

    // Đổi giờ đúng nửa đêm: Cairo nhảy 00:00 → 01:00 (24/04/2026), và lùi 00:00 → 23:00 hôm trước (30/10/2026).
    #[test]
    fn doi_gio_dung_nua_dem() {
        let midnight = daily("00:00", "Africa/Cairo");
        let spring = turns(&midnight, "2026-04-23T12:00:00Z", "2026-04-26T00:00:00Z");
        let keys: Vec<&str> = spring.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["2026-04-23", "2026-04-24", "2026-04-25", "2026-04-26"]);
        let autumn = turns(&midnight, "2026-10-28T12:00:00Z", "2026-11-01T12:00:00Z");
        let keys: Vec<&str> = autumn.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["2026-10-28", "2026-10-29", "2026-10-30", "2026-10-31", "2026-11-01"]);
        // Giờ hẹn 23:30 xảy ra hai lần trong ngày lùi giờ: vẫn một lượt.
        let late =
            turns(&daily("23:30", "Africa/Cairo"), "2026-10-28T12:00:00Z", "2026-11-01T12:00:00Z");
        let keys: Vec<&str> = late.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["2026-10-27", "2026-10-28", "2026-10-29", "2026-10-30", "2026-10-31"]);
    }

    // Samoa bỏ hẳn ngày 30/12/2011 (đổi bên đường đổi ngày): ngày đó không có lượt, hai bên vẫn liền nhau.
    #[test]
    fn ngay_mui_gio_bo_qua() {
        let noon = daily("12:00", "Pacific/Apia");
        let turns = turns(&noon, "2011-12-28T23:00:00Z", "2012-01-01T12:00:00Z");
        let keys: Vec<&str> = turns.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["2011-12-28", "2011-12-29", "2011-12-31", "2012-01-01"]);
    }

    #[test]
    fn lich_theo_chu_ky_giu_khoa_cu() {
        let hourly = Schedule::new("demo.hourly", "demo.work", Duration::from_secs(3600));
        let slot = hourly.slot(Timestamp::from_unix_seconds(7205).unwrap()).unwrap();
        assert_eq!(slot_key(hourly.name, &slot.key), "schedule:demo.hourly:2");
        assert_eq!((slot.at.as_unix_seconds(), slot.until.as_unix_seconds()), (7200, 10_800));
        let endless = Schedule::new("demo.once", "demo.work", Duration::from_secs(i64::MAX as u64));
        assert_eq!(endless.slot(utc("2026-12-24T00:00:00Z")).unwrap().until, Timestamp::MAX);
    }

    #[test]
    fn khai_sai_bi_bao() {
        let one = |schedule: Schedule, needle: &str| {
            let problems = schedule.problems();
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains(needle), "{problems:?}");
        };
        one(daily("24:00", "Asia/Ho_Chi_Minh"), "`24:00` is not a time of day");
        one(daily("00:00", "asia/saigon"), "`asia/saigon` is not an IANA time zone");
        assert_eq!(daily("24:00", "UTC").slot(utc("2026-12-24T00:00:00Z")), None);
        one(daily("00:00", "UTC").for_each_tenant().on_control_only(), "on_control_only");
        one(daily("00:00", "UTC").spread_over(Duration::from_secs(60)), "for_each_tenant");
        let hours = |hours: u64| Duration::from_secs(hours * 3600);
        one(daily("00:00", "UTC").for_each_tenant().spread_over(hours(13)), "longer than half");
        assert!(
            daily("00:00", "UTC").for_each_tenant().spread_over(hours(12)).problems().is_empty()
        );
    }
}
