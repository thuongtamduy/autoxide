//! Giờ yên lặng và gom tin (digest) của từng người: đọc / lưu cài đặt, và tính lúc được gửi.
//!
//! - Giờ yên lặng: trong khung giờ người dùng chọn (giờ địa phương), tin giao dịch trên kênh làm phiền (SMS, web
//!   push, đẩy di động) được hẹn gửi lúc khung giờ kết thúc. Email và hộp thư không làm phiền nên gửi ngay; tin bảo
//!   mật luôn gửi ngay.
//! - Gom tin: email giao dịch được giữ lại (`batched`) rồi gửi một mail tổng hợp mỗi giờ (đầu giờ kế) hay mỗi ngày
//!   (08:00 giờ địa phương), xem [`crate::digest`].

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{DateTime, TimeOfDay, TimeZone, Timestamp};
use uuid::Uuid;

use crate::entity::DeliverySetting;
use crate::service::NotificationsService;

/// Giờ địa phương gửi mail tổng hợp hằng ngày.
const DAILY_DIGEST_HOUR: i8 = 8;

/// Nhịp gom email.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Digest {
    Off,
    Hourly,
    Daily,
}

impl Digest {
    pub(crate) const ALL: [Digest; 3] = [Digest::Off, Digest::Hourly, Digest::Daily];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Digest::Off => "off",
            Digest::Hourly => "hourly",
            Digest::Daily => "daily",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        Digest::ALL.into_iter().find(|digest| digest.as_str() == raw)
    }
}

/// Cài đặt như người gọi gửi lên (chuỗi thô; service kiểm).
#[derive(Debug, Clone, Default)]
pub(crate) struct ScheduleInput {
    pub quiet_start: Option<String>,
    pub quiet_end: Option<String>,
    pub time_zone: Option<String>,
    pub digest: Option<String>,
}

/// Cài đặt đã kiểm của một người, dùng khi gửi.
#[derive(Debug, Clone)]
pub(crate) struct Schedule {
    /// (bắt đầu, kết thúc) giờ địa phương.
    pub quiet: Option<(TimeOfDay, TimeOfDay)>,
    pub zone: TimeZone,
    pub digest: Digest,
}

impl Schedule {
    /// Lúc kết thúc giờ yên lặng nếu `at` nằm trong đó; `None`: không yên lặng.
    pub(crate) fn quiet_until(&self, at: Timestamp) -> Option<Timestamp> {
        let (start, end) = self.quiet?;
        let local = at.to_local(&self.zone);
        let time = local.time();
        let date = local.date();
        let end_date = if start < end {
            // Khung trong ngày (13:00–15:00).
            (start <= time && time < end).then_some(date)?
        } else if time >= start {
            // Khung qua nửa đêm (22:00–07:00), đang ở phần tối: hết lúc `end` ngày mai.
            date.succ()?
        } else if time < end {
            date
        } else {
            return None;
        };
        Some(self.local_instant(DateTime::new(end_date, end), at))
    }

    /// Lúc gửi mail tổng hợp kế tiếp sau `at`: đầu giờ kế (`hourly`) hay 08:00 địa phương kế (`daily`).
    pub(crate) fn next_digest(&self, at: Timestamp) -> Option<Timestamp> {
        match self.digest {
            Digest::Off => None,
            Digest::Hourly => {
                let hour = at.as_unix_seconds().div_euclid(3600) + 1;
                Timestamp::from_unix_seconds(hour * 3600)
            }
            Digest::Daily => {
                let local = at.to_local(&self.zone);
                let eight = TimeOfDay::new(DAILY_DIGEST_HOUR, 0, 0)?;
                let date = if local.time() < eight { local.date() } else { local.date().succ()? };
                Some(self.local_instant(DateTime::new(date, eight), at))
            }
        }
    }

    /// Giờ địa phương `local` trong múi giờ, không sớm hơn `after`. Giờ không có (đồng hồ nhảy tới) thì lấy phút
    /// đầu tiên có sau đó; giờ lặp hai lần (đồng hồ lùi) mà lần đầu đã qua thì lấy lần sau (một giờ sau).
    fn local_instant(&self, local: DateTime, after: Timestamp) -> Timestamp {
        let hour = autoxide_kernel::time::Duration::from_hours(1);
        let found = (0..=180).find_map(|minutes: i64| {
            let total =
                i64::from(local.time().hour()) * 60 + i64::from(local.time().minute()) + minutes;
            let date = if total >= 1440 { local.date().succ()? } else { local.date() };
            let time = TimeOfDay::new(
                i8::try_from(total % 1440 / 60).ok()?,
                i8::try_from(total % 60).ok()?,
                0,
            )?;
            self.zone.to_timestamp(DateTime::new(date, time))
        });
        match found {
            Some(at) if at > after => at,
            Some(at) => at.checked_add(hour).filter(|later| *later > after).unwrap_or(after),
            None => after.checked_add(hour).unwrap_or(after),
        }
    }
}

/// Giờ `HH:MM` (00:00 đến 23:59).
fn parse_time(raw: &str) -> Option<TimeOfDay> {
    (raw.len() == 5).then(|| TimeOfDay::parse_hm(raw)).flatten()
}

/// Cài đặt từ dòng đã lưu; giá trị hỏng (sửa tay) coi như không đặt.
fn schedule_of(row: Option<&DeliverySetting>, account_zone: Option<&str>) -> Schedule {
    let zone = row
        .and_then(|row| row.time_zone.as_deref())
        .or(account_zone)
        .and_then(TimeZone::get)
        .unwrap_or(TimeZone::UTC);
    let quiet = row.and_then(|row| {
        let start = parse_time(row.quiet_start.as_deref()?)?;
        let end = parse_time(row.quiet_end.as_deref()?)?;
        (start != end).then_some((start, end))
    });
    let digest = row.and_then(|row| Digest::parse(&row.digest)).unwrap_or(Digest::Off);
    Schedule { quiet, zone, digest }
}

/// Cài đặt gửi lên đã kiểm: giờ yên lặng (`HH:MM`), múi giờ, nhịp gom.
#[derive(Debug)]
struct Checked {
    quiet: Option<(String, String)>,
    zone: Option<String>,
    digest: Digest,
}

/// Kiểm cài đặt gửi lên; mọi lỗi báo một lần.
fn check(input: &ScheduleInput) -> Result<Checked, Error> {
    let mut problems = Vec::new();
    let start = input.quiet_start.as_deref().map(str::trim).filter(|raw| !raw.is_empty());
    let end = input.quiet_end.as_deref().map(str::trim).filter(|raw| !raw.is_empty());
    let mut quiet = None;
    match (start, end) {
        (None, None) => {}
        (Some(start), Some(end)) => {
            let parsed_start = parse_time(start);
            let parsed_end = parse_time(end);
            if parsed_start.is_none() {
                problems.push(FieldError::new(
                    "quiet_start",
                    "invalid",
                    "must be a time `HH:MM`, e.g. `22:00`",
                ));
            }
            if parsed_end.is_none() {
                problems.push(FieldError::new(
                    "quiet_end",
                    "invalid",
                    "must be a time `HH:MM`, e.g. `22:00`",
                ));
            }
            if let (Some(a), Some(b)) = (parsed_start, parsed_end) {
                if a == b {
                    problems.push(FieldError::new(
                        "quiet_end",
                        "invalid",
                        "must differ from `quiet_start`",
                    ));
                } else {
                    quiet = Some((a.to_hm(), b.to_hm()));
                }
            }
        }
        (Some(_), None) => problems.push(FieldError::new(
            "quiet_end",
            "required",
            "send both `quiet_start` and `quiet_end`, or neither",
        )),
        (None, Some(_)) => problems.push(FieldError::new(
            "quiet_start",
            "required",
            "send both `quiet_start` and `quiet_end`, or neither",
        )),
    }
    let zone = input.time_zone.as_deref().map(str::trim).filter(|raw| !raw.is_empty());
    if let Some(zone) = zone
        && TimeZone::get(zone).is_none()
    {
        problems.push(FieldError::new(
            "time_zone",
            "invalid",
            "must be an IANA time zone, e.g. `Asia/Ho_Chi_Minh`",
        ));
    }
    let digest = match input.digest.as_deref() {
        None => Digest::Off,
        Some(raw) => Digest::parse(raw).unwrap_or_else(|| {
            problems.push(FieldError::new(
                "digest",
                "invalid",
                "must be `off`, `hourly` or `daily`",
            ));
            Digest::Off
        }),
    };
    if problems.is_empty() {
        Ok(Checked { quiet, zone: zone.map(str::to_owned), digest })
    } else {
        Err(Error::validation(problems))
    }
}

impl NotificationsService {
    /// Cài đặt đã lưu của `user` (dòng; `None`: chưa đặt). Đọc bản vừa commit: quyết định gửi dựa vào nó.
    pub(crate) async fn delivery_setting(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<DeliverySetting>, Error> {
        tenant
            .db()
            .read_latest()
            .find::<DeliverySetting>()
            .filter(DeliverySetting::USER_ID.eq(user))
            .one()
            .await
    }

    /// Cài đặt dùng khi gửi cho `user`; múi giờ của tài khoản khi người dùng chưa chọn múi giờ riêng.
    pub(crate) async fn schedule_for(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        account_zone: Option<&str>,
    ) -> Result<Schedule, Error> {
        let row = self.delivery_setting(tenant, user).await?;
        Ok(schedule_of(row.as_ref(), account_zone))
    }

    /// Cài đặt của người gọi và nó đã được lưu chưa (chưa: mặc định, không lưu gì).
    pub(crate) async fn my_delivery_setting(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(DeliverySetting, bool), Error> {
        let user = principal.user_id();
        Ok(match self.delivery_setting(tenant, user).await? {
            Some(row) => (row, true),
            None => (
                DeliverySetting {
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id: user,
                    quiet_start: None,
                    quiet_end: None,
                    time_zone: None,
                    digest: Digest::Off.as_str().to_owned(),
                    updated_at: Timestamp::now(),
                },
                false,
            ),
        })
    }

    /// Thay cài đặt của người gọi (gửi lại cùng giá trị vô hại).
    pub(crate) async fn set_my_delivery_setting(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ScheduleInput,
    ) -> Result<DeliverySetting, Error> {
        let Checked { quiet, zone, digest } = check(&input)?;
        let (quiet_start, quiet_end) = match quiet {
            Some((start, end)) => (Some(start), Some(end)),
            None => (None, None),
        };
        let row = DeliverySetting {
            tenant_id: TenantKey::new(tenant.id()),
            user_id: principal.user_id(),
            quiet_start,
            quiet_end,
            time_zone: zone,
            digest: digest.as_str().to_owned(),
            updated_at: Timestamp::now(),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(row.clone())
            .on_conflict_update(
                [DeliverySetting::TENANT_ID.key(), DeliverySetting::USER_ID.key()],
                [
                    DeliverySetting::QUIET_START.updated(),
                    DeliverySetting::QUIET_END.updated(),
                    DeliverySetting::TIME_ZONE.updated(),
                    DeliverySetting::DIGEST.updated(),
                    DeliverySetting::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> Timestamp {
        Timestamp::parse_rfc3339(raw).unwrap()
    }

    fn schedule(start: &str, end: &str, zone: &str, digest: Digest) -> Schedule {
        Schedule {
            quiet: Some((parse_time(start).unwrap(), parse_time(end).unwrap())),
            zone: TimeZone::get(zone).unwrap(),
            digest,
        }
    }

    #[test]
    fn gio_yen_lang_qua_nua_dem_theo_gio_dia_phuong() {
        let night = schedule("22:00", "07:00", "Asia/Ho_Chi_Minh", Digest::Off);
        // 23:30 giờ Việt Nam (16:30 UTC): hết lúc 07:00 sáng mai giờ Việt Nam (00:00 UTC).
        assert_eq!(night.quiet_until(at("2026-12-09T16:30:00Z")), Some(at("2026-12-10T00:00:00Z")));
        // 05:00 giờ Việt Nam: hết lúc 07:00 cùng ngày.
        assert_eq!(night.quiet_until(at("2026-12-09T22:00:00Z")), Some(at("2026-12-10T00:00:00Z")));
        // 12:00 giờ Việt Nam: không yên lặng.
        assert_eq!(night.quiet_until(at("2026-12-09T05:00:00Z")), None);
        // Đúng lúc kết thúc: không yên lặng nữa.
        assert_eq!(night.quiet_until(at("2026-12-10T00:00:00Z")), None);
    }

    #[test]
    fn doi_gio_mua_he_khong_ket_thuc_som() {
        let york = schedule("22:00", "02:30", "America/New_York", Digest::Off);
        // 08/03/2026: 02:00 nhảy lên 03:00 — 02:30 không có, hết lúc 03:00 EDT (07:00 UTC).
        assert_eq!(york.quiet_until(at("2026-03-08T05:00:00Z")), Some(at("2026-03-08T07:00:00Z")));
        let fold = schedule("22:00", "01:30", "America/New_York", Digest::Off);
        // 01/11/2026: 01:00–02:00 lặp hai lần; 01:10 lần sau (EST, 06:10 UTC) hết lúc 01:30 EST (06:30 UTC).
        assert_eq!(fold.quiet_until(at("2026-11-01T06:10:00Z")), Some(at("2026-11-01T06:30:00Z")));
    }

    #[test]
    fn gio_yen_lang_trong_ngay() {
        let nap = schedule("13:00", "14:00", "UTC", Digest::Off);
        assert_eq!(nap.quiet_until(at("2026-12-09T13:00:00Z")), Some(at("2026-12-09T14:00:00Z")));
        assert_eq!(nap.quiet_until(at("2026-12-09T12:59:00Z")), None);
        assert_eq!(nap.quiet_until(at("2026-12-09T14:00:00Z")), None);
    }

    #[test]
    fn lich_gom_tin() {
        let hourly = schedule("22:00", "07:00", "UTC", Digest::Hourly);
        assert_eq!(
            hourly.next_digest(at("2026-12-09T10:15:00Z")),
            Some(at("2026-12-09T11:00:00Z"))
        );
        let daily = schedule("22:00", "07:00", "Asia/Ho_Chi_Minh", Digest::Daily);
        // 06:00 giờ Việt Nam → 08:00 cùng ngày; 09:00 → 08:00 hôm sau.
        assert_eq!(daily.next_digest(at("2026-12-08T23:00:00Z")), Some(at("2026-12-09T01:00:00Z")));
        assert_eq!(daily.next_digest(at("2026-12-09T02:00:00Z")), Some(at("2026-12-10T01:00:00Z")));
        let off = schedule("22:00", "07:00", "UTC", Digest::Off);
        assert_eq!(off.next_digest(at("2026-12-09T10:15:00Z")), None);
    }

    #[test]
    fn kiem_cai_dat_bao_moi_loi_mot_lan() {
        let input = ScheduleInput {
            quiet_start: Some("25:00".into()),
            quiet_end: Some("7am".into()),
            time_zone: Some("Mars/Base".into()),
            digest: Some("weekly".into()),
        };
        let error = check(&input).unwrap_err();
        assert_eq!(error.fields().len(), 4, "{error:?}");
        let half = ScheduleInput { quiet_start: Some("22:00".into()), ..Default::default() };
        assert_eq!(check(&half).unwrap_err().fields().len(), 1);
        let ok = ScheduleInput {
            quiet_start: Some("22:00".into()),
            quiet_end: Some("07:00".into()),
            time_zone: Some("Asia/Ho_Chi_Minh".into()),
            digest: Some("daily".into()),
        };
        let Checked { quiet, zone, digest } = check(&ok).unwrap();
        assert_eq!(quiet, Some(("22:00".into(), "07:00".into())));
        assert_eq!(zone.as_deref(), Some("Asia/Ho_Chi_Minh"));
        assert_eq!(digest, Digest::Daily);
    }
}
