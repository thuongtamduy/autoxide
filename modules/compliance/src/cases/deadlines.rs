//! Hạn xử lý vụ việc từ quy tắc `cases.deadlines` (ngày làm việc theo giờ địa phương, ngày lễ là dữ liệu), và hạn của
//! luồng thông báo – phản đối quyền tác giả (NĐ 17/2023/NĐ-CP Điều 114).

use autoxide_kernel::time::{Date, Duration, Timestamp, Weekday};
use serde_json::Value;
use std::collections::BTreeSet;

/// Hạn của một loại vụ việc theo quy tắc `cases.deadlines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Deadlines {
    pub ack_hours: i64,
    pub respond_days: i64,
    pub decide_days: i64,
    /// Với yêu cầu của cơ quan có thẩm quyền: phải quyết (gỡ) trong chừng này giờ.
    pub authority_hours: i64,
    pub holidays: BTreeSet<Date>,
    /// Múi giờ tính ngày làm việc (phút so với UTC; Việt Nam +420).
    pub utc_offset_minutes: i64,
    /// Luồng thông báo – phản đối khi chủ thể quyền yêu cầu (quy tắc có `notice_and_takedown` nêu loại này);
    /// `None`: loại này không theo luồng đó.
    pub takedown: Option<Takedown>,
}

/// Hạn của luồng thông báo – phản đối quyền tác giả (NĐ 17/2023/NĐ-CP Điều 114 khoản 1): tạm gỡ trong
/// `restrict_hours` giờ từ lúc nhận yêu cầu đủ chứng cứ; sau `objection_working_days` ngày làm việc kể từ lúc tạm gỡ
/// mà bên bị yêu cầu không phản đối thì gỡ hẳn; có phản đối thì khôi phục (trong `restore_hours` giờ — Autoxide
/// khôi phục ngay lúc nhận phản đối).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Takedown {
    /// Loại quyền (`kind` trong `rights` của vụ) theo luồng này: quyền tác giả, quyền liên quan — không gồm nhãn
    /// hiệu, sáng chế.
    pub right_kinds: Vec<String>,
    pub restrict_hours: i64,
    pub objection_working_days: i64,
    pub restore_hours: i64,
}

pub(crate) fn deadlines(body: Option<&Value>, kind: &str) -> Deadlines {
    let number = |value: Option<&Value>, default: i64| {
        value.and_then(Value::as_i64).filter(|number| *number > 0).unwrap_or(default)
    };
    let per_kind = body.and_then(|body| body.get("kinds")?.get(kind));
    Deadlines {
        ack_hours: number(body.and_then(|body| body.get("ack_hours")), 24),
        respond_days: number(per_kind.and_then(|item| item.get("respond_working_days")), 5),
        decide_days: number(per_kind.and_then(|item| item.get("decide_working_days")), 10),
        authority_hours: number(body.and_then(|body| body.get("authority_decide_hours")), 24),
        holidays: body
            .and_then(|body| body.get("holidays"))
            .and_then(Value::as_array)
            .map(|items| {
                items.iter().filter_map(|item| item.as_str()?.parse::<Date>().ok()).collect()
            })
            .unwrap_or_default(),
        utc_offset_minutes: body
            .and_then(|body| body.get("utc_offset_minutes"))
            .and_then(Value::as_i64)
            .filter(|minutes| minutes.abs() <= 14 * 60)
            .unwrap_or(420),
        takedown: body.and_then(|body| body.get("notice_and_takedown")).and_then(|flow| {
            let kinds = flow.get("kinds")?.as_array()?;
            kinds.iter().any(|item| item.as_str() == Some(kind)).then(|| Takedown {
                right_kinds: flow
                    .get("right_kinds")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items.iter().filter_map(|item| Some(item.as_str()?.to_owned())).collect()
                    })
                    .unwrap_or_else(|| vec!["copyright".to_owned(), "related_right".to_owned()]),
                restrict_hours: number(flow.get("restrict_hours"), 72),
                objection_working_days: number(flow.get("objection_working_days"), 10),
                restore_hours: number(flow.get("restore_hours"), 72),
            })
        }),
    }
}

/// `start` cộng `days` ngày làm việc (giờ trong ngày giữ nguyên theo giờ địa phương): bỏ thứ Bảy,
/// Chủ nhật và ngày lễ trong `holidays`.
pub(crate) fn add_working_days(
    start: Timestamp,
    days: i64,
    holidays: &BTreeSet<Date>,
    utc_offset_minutes: i64,
) -> Timestamp {
    let offset = Duration::from_mins(utc_offset_minutes);
    // Giờ địa phương = giờ UTC dời `offset`; đọc ngày và giờ như thể đó là giờ UTC.
    let local = start + offset;
    let clock = local.since(local.date_utc().start_of_day_utc());
    let mut date = local.date_utc();
    let mut counted = 0;
    // Tối đa vài năm: dữ liệu ngày lễ hỏng không làm treo vòng lặp.
    for _ in 0..3660 {
        if counted >= days {
            break;
        }
        let Some(next) = date.succ() else { break };
        date = next;
        if !matches!(date.day_of_week(), Weekday::Saturday | Weekday::Sunday)
            && !holidays.contains(&date)
        {
            counted += 1;
        }
    }
    date.start_of_day_utc() + clock - offset
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn han_xu_ly_tinh_ngay_lam_viec() {
        // Thứ Sáu 01/5/2026 17:00 giờ Việt Nam (lễ), 5 ngày làm việc: bỏ T7, CN, và lễ 01/5 → thứ Sáu 08/5.
        let start: Timestamp = "2026-04-30T10:00:00Z".parse().unwrap();
        let holidays: BTreeSet<Date> =
            ["2026-05-01"].iter().map(|day| day.parse().unwrap()).collect();
        let due = add_working_days(start, 5, &holidays, 420);
        assert_eq!(due, "2026-05-08T10:00:00Z".parse::<Timestamp>().unwrap());
        // Không có ngày lễ: thứ Năm 30/4 + 1 ngày làm việc = thứ Sáu 01/5.
        let next = add_working_days(start, 1, &BTreeSet::new(), 420);
        assert_eq!(next, "2026-05-01T10:00:00Z".parse::<Timestamp>().unwrap());
        // Giờ địa phương sang ngày khác giờ UTC: 23:00 UTC thứ Sáu = 06:00 thứ Bảy ở Việt Nam →
        // 1 ngày làm việc là thứ Hai.
        let late: Timestamp = "2026-05-08T23:00:00Z".parse().unwrap();
        assert_eq!(
            add_working_days(late, 1, &BTreeSet::new(), 420),
            "2026-05-10T23:00:00Z".parse::<Timestamp>().unwrap()
        );
    }

    #[test]
    fn han_doc_tu_quy_tac_theo_loai() {
        let body = json!({
            "ack_hours": 12, "authority_decide_hours": 24, "holidays": ["2026-09-02", "nope"],
            "kinds": {"consumer_complaint": {"respond_working_days": 3, "decide_working_days": 7}},
        });
        let rules = deadlines(Some(&body), "consumer_complaint");
        assert_eq!((rules.ack_hours, rules.respond_days, rules.decide_days), (12, 3, 7));
        assert_eq!(rules.holidays.len(), 1);
        assert_eq!(rules.takedown, None);
        let flow = json!({"notice_and_takedown": {"kinds": ["ip_infringement"], "right_kinds": ["copyright"], "restrict_hours": 72,
            "objection_working_days": 10, "restore_hours": 72}});
        let takedown = deadlines(Some(&flow), "ip_infringement").takedown.unwrap();
        assert_eq!((takedown.restrict_hours, takedown.objection_working_days), (72, 10));
        assert_eq!(deadlines(Some(&flow), "counterfeit").takedown, None);
        let fallback = deadlines(None, "other");
        assert_eq!(
            (fallback.ack_hours, fallback.decide_days, fallback.utc_offset_minutes),
            (24, 10, 420)
        );
    }
}
