//! Lịch giao (bước 44 mục 6, D-201, D-223…D-227): múi giờ, ngày làm việc trong tuần, ngày riêng
//! (`closed` hay `special_hours` với giờ chốt riêng) — dữ liệu có ngày hiệu lực, khách nhập khi có
//! thông báo chính thức, không viết cứng ngày lễ. Mỗi lịch thuộc một nút; quản lý cần
//! `shipping.settings.manage` ở nút đó. Phương thức gắn lịch qua `calendar_id`.

use autoxide_kernel::time::Date;
use std::collections::BTreeMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{AcceptedBy, Col, Queries, Tenant, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::TimeZone;
use uuid::Uuid;

use crate::entity::{CalendarDayRow, CalendarRow};
use crate::errors;
use crate::eta::{Calendar, DEFAULT_TIME_ZONE, DayRule, WEEKDAYS};
use crate::permissions::SETTINGS_MANAGE;
use crate::service::{ShippingService, check_length, now};
use crate::settings::{default_org, fail_if_any, readable, writable};

/// Lịch kèm các ngày riêng.
#[derive(Debug, Clone)]
pub(crate) struct CalendarView {
    pub calendar: CalendarRow,
    pub days: Vec<CalendarDayRow>,
}

/// Nội dung lịch gửi lên (tạo: `name` bắt buộc).
#[derive(Debug, Clone, Default)]
pub(crate) struct CalendarFields {
    pub org_id: Option<Uuid>,
    pub name: Option<String>,
    pub time_zone: Option<String>,
    /// Thứ trong tuần làm việc, 1 = thứ Hai … 7 = Chủ nhật.
    pub working_days: Option<Vec<u8>>,
}

/// Một ngày riêng gửi lên.
#[derive(Debug, Clone)]
pub(crate) struct DayInput {
    /// `closed` hay `special_hours`.
    pub kind: String,
    pub cutoff_minute: Option<i32>,
    pub note: String,
}

fn bitmask(days: &[u8]) -> i32 {
    days.iter().filter(|day| (1..=7).contains(*day)).fold(0, |mask, day| mask | (1 << (day - 1)))
}

/// Thứ trong tuần (1 = thứ Hai) từ bitmask.
pub(crate) fn weekdays(mask: i32) -> Vec<u8> {
    (1..=7u8).filter(|day| mask & (1 << (day - 1)) != 0).collect()
}

fn check_fields(problems: &mut Vec<FieldError>, fields: &CalendarFields) {
    if let Some(name) = &fields.name {
        check_length(problems, "name", name.trim(), 1, 200);
    }
    if let Some(zone) = &fields.time_zone
        && TimeZone::get(zone).is_none()
    {
        problems.push(FieldError::new(
            "time_zone",
            "time_zone",
            "must be an IANA time zone like `Asia/Ho_Chi_Minh`",
        ));
    }
    if let Some(days) = &fields.working_days
        && days.iter().any(|day| !(1..=7).contains(day))
    {
        problems.push(FieldError::new(
            "working_days",
            "range",
            "must list days 1 (Monday) to 7 (Sunday)",
        ));
    }
}

impl ShippingService {
    pub(crate) async fn list_calendars(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<CalendarRow>, Error> {
        let scope = principal.scope(
            &SETTINGS_MANAGE,
            CalendarRow::ORG_ID,
            None::<Col<CalendarRow, Uuid>>,
        )?;
        tenant.db().read().find::<CalendarRow>().filter(scope).page(CalendarRow::ID, page).await
    }

    pub(crate) async fn get_calendar(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CalendarView, Error> {
        let read = tenant.db().read();
        let row = find_calendar(&read, id).await?;
        readable(principal, &read, &SETTINGS_MANAGE, row.org_id, || errors::calendar_not_found(id))
            .await?;
        view_of(&read, row).await
    }

    pub(crate) async fn create_calendar(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        fields: CalendarFields,
    ) -> Result<CalendarView, Error> {
        let mut problems = Vec::new();
        if fields.name.is_none() {
            problems.push(FieldError::new("name", "required", "is required"));
        }
        check_fields(&mut problems, &fields);
        fail_if_any(problems)?;
        let org = match fields.org_id {
            Some(org) => org,
            None => default_org(tenant, principal, &SETTINGS_MANAGE)?.as_uuid(),
        };
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(
                &transaction,
                &SETTINGS_MANAGE,
                OrgTarget::new(OrgId::from_uuid(org), None),
            )
            .await?;
        let row = CalendarRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name: fields.name.unwrap_or_default().trim().to_owned(),
            time_zone: fields.time_zone.unwrap_or_else(|| DEFAULT_TIME_ZONE.to_owned()),
            working_weekdays: fields.working_days.as_deref().map_or(WEEKDAYS, bitmask),
            created_at: at,
            updated_at: at,
        };
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(CalendarView { calendar: row, days: Vec::new() })
    }

    pub(crate) async fn update_calendar(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        fields: CalendarFields,
    ) -> Result<CalendarView, Error> {
        let mut problems = Vec::new();
        if fields.org_id.is_some() {
            problems.push(FieldError::new(
                "org_id",
                "immutable",
                "cannot be changed; create another calendar",
            ));
        }
        check_fields(&mut problems, &fields);
        fail_if_any(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let mut row = find_calendar(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, row.org_id, || {
            errors::calendar_not_found(id)
        })
        .await?;
        if let Some(name) = fields.name {
            row.name = name.trim().to_owned();
        }
        if let Some(zone) = fields.time_zone {
            row.time_zone = zone;
        }
        if let Some(days) = fields.working_days {
            row.working_weekdays = bitmask(&days);
        }
        row.updated_at = now();
        transaction
            .update::<CalendarRow>()
            .set(CalendarRow::NAME, row.name.clone())
            .set(CalendarRow::TIME_ZONE, row.time_zone.clone())
            .set(CalendarRow::WORKING_WEEKDAYS, row.working_weekdays)
            .set(CalendarRow::UPDATED_AT, row.updated_at)
            .filter(CalendarRow::ID.eq(id))
            .exec()
            .await?;
        let view = view_of(&transaction, row).await?;
        transaction.commit().await?;
        Ok(view)
    }

    /// Đặt (thay) ngày riêng `day` của lịch.
    pub(crate) async fn put_calendar_day(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        day: Date,
        input: DayInput,
    ) -> Result<CalendarView, Error> {
        let mut problems = Vec::new();
        if !matches!(input.kind.as_str(), "closed" | "special_hours") {
            problems.push(FieldError::new("kind", "kind", "must be `closed` or `special_hours`"));
        }
        if input.cutoff_minute.is_some_and(|minute| !(0..1440).contains(&minute)) {
            problems.push(FieldError::new(
                "cutoff_minute",
                "range",
                "must be 0 to 1439 (minutes after midnight)",
            ));
        }
        check_length(&mut problems, "note", &input.note, 0, 300);
        fail_if_any(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let row = find_calendar(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, row.org_id, || {
            errors::calendar_not_found(id)
        })
        .await?;
        transaction
            .delete::<CalendarDayRow>()
            .filter(CalendarDayRow::CALENDAR_ID.eq(id))
            .filter(CalendarDayRow::DAY.eq(day))
            .exec()
            .await?;
        transaction
            .insert(CalendarDayRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                calendar_id: id,
                day,
                kind: input.kind,
                cutoff_minute: input.cutoff_minute,
                note: input.note.trim().to_owned(),
            })
            .exec()
            .await?;
        let view = view_of(&transaction, row).await?;
        transaction.commit().await?;
        Ok(view)
    }

    /// Bỏ ngày riêng `day` (về theo ngày làm việc trong tuần).
    pub(crate) async fn delete_calendar_day(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        day: Date,
    ) -> Result<CalendarView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = find_calendar(&transaction, id).await?;
        writable(principal, &transaction, &SETTINGS_MANAGE, row.org_id, || {
            errors::calendar_not_found(id)
        })
        .await?;
        transaction
            .delete::<CalendarDayRow>()
            .filter(CalendarDayRow::CALENDAR_ID.eq(id))
            .filter(CalendarDayRow::DAY.eq(day))
            .exec()
            .await?;
        let view = view_of(&transaction, row).await?;
        transaction.commit().await?;
        Ok(view)
    }

    /// Lịch dùng để tính ngày giao của phương thức (`None` → lịch chuẩn), ngày riêng trong 400 ngày tới.
    pub(crate) async fn calendar_for(
        &self,
        tenant: &TenantContext,
        calendar_id: Option<Uuid>,
        from: Date,
    ) -> Result<Calendar, Error> {
        let Some(id) = calendar_id else { return Ok(Calendar::standard()) };
        let read = tenant.db().read();
        let Some(row) = read.find::<CalendarRow>().filter(CalendarRow::ID.eq(id)).one().await?
        else {
            return Ok(Calendar::standard());
        };
        let until = from.checked_add_days(400).unwrap_or(from);
        let days = read
            .find::<CalendarDayRow>()
            .filter(CalendarDayRow::CALENDAR_ID.eq(id))
            .filter(CalendarDayRow::DAY.gte(from))
            .filter(CalendarDayRow::DAY.lte(until))
            .all()
            .await?;
        let mut rules = BTreeMap::new();
        for day in days {
            let rule = if day.kind == "closed" {
                DayRule::Closed
            } else {
                DayRule::Special(day.cutoff_minute)
            };
            rules.insert(day.day, rule);
        }
        Ok(Calendar {
            time_zone: TimeZone::get(&row.time_zone)
                .or_else(|| TimeZone::get(DEFAULT_TIME_ZONE))
                .unwrap_or(TimeZone::UTC),
            working_weekdays: row.working_weekdays,
            days: rules,
        })
    }
}

async fn find_calendar<H: Queries>(db: &H, id: Uuid) -> Result<CalendarRow, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    db.find::<CalendarRow>()
        .filter(CalendarRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| errors::calendar_not_found(id))
}

async fn view_of<H: Queries>(db: &H, calendar: CalendarRow) -> Result<CalendarView, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let days = db
        .find::<CalendarDayRow>()
        .filter(CalendarDayRow::CALENDAR_ID.eq(calendar.id))
        .order_asc(CalendarDayRow::DAY)
        .all()
        .await?;
    Ok(CalendarView { calendar, days })
}
