//! Báo cáo: CHỈ đọc bảng gộp (`analytics_daily`, `analytics_funnel_daily`) — nhanh trên dữ liệu lớn
//! (D-190), không quét sự kiện thô. Mọi báo cáo là của một website (nút của cây tổ chức; mặc định nút
//! gốc = website của cả khách) trong một khoảng ngày UTC, tối đa 400 ngày một lần. Người gọi cần
//! `analytics.read` tại nút của website.
//!
//! "Khách" trong một khoảng nhiều ngày là tổng khách của từng ngày: phiên không cookie không nối được
//! hai ngày, nên một người ghé hai ngày được đếm hai lần.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Agg, Find, Queries as _, TenantRead, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Date;
use autoxide_kernel::unstable::tenancy::Site;
use serde::Serialize;

use crate::entity::{DailyRow, FunnelDailyRow};
use crate::errors;
use crate::permissions::ANALYTICS_READ;
use crate::service::{AnalyticsService, day_text, now};

/// Số ngày tối đa một lần hỏi.
pub(crate) const RANGE_MAX_DAYS: i64 = 400;
/// Khoảng mặc định: 30 ngày tới hôm nay.
const DEFAULT_DAYS: i64 = 30;
/// Số dòng tối đa của xếp hạng dùng nội bộ (gợi ý của `shared`); danh sách qua API phân trang.
pub(crate) const TOP_MAX: u64 = 100;

/// Website và khoảng ngày đã kiểm.
#[derive(Debug, Clone)]
pub(crate) struct Range {
    pub site: OrgId,
    pub from: Date,
    pub to: Date,
}

impl Range {
    fn first_day(&self) -> String {
        day_text(self.from)
    }

    fn last_day(&self) -> String {
        day_text(self.to)
    }
}

/// One row of a ranking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct Ranked {
    /// The page path, source, campaign, object (`<kind>:<id>`) or event type.
    pub value: String,
    /// Page views (for objects: events about the object).
    pub views: i64,
    /// Sum of the daily unique visitors.
    pub visitors: i64,
    /// Events (for event types and objects).
    pub events: i64,
}

/// One day of the overview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct DayCount {
    #[schema(value_type = String, format = Date)]
    pub day: Date,
    pub views: i64,
    pub visitors: i64,
}

/// Visits of a website over a range of days.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct Overview {
    /// The website (organization unit).
    pub site: uuid::Uuid,
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    #[schema(value_type = String, format = Date)]
    pub to: Date,
    /// Sum of the daily unique visitors (no cookies: one person on two days counts twice).
    pub visitors: i64,
    /// Page views.
    pub views: i64,
    /// All events.
    pub events: i64,
    /// Visits that saw exactly one page.
    pub bounces: i64,
    /// `bounces / visitors`, 0 to 1 (0 when there are no visitors).
    pub bounce_rate: f64,
    /// The sources bringing the most page views from outside the website.
    pub top_sources: Vec<Ranked>,
    /// One entry per day that had visits.
    pub days: Vec<DayCount>,
}

/// One step of a funnel.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct FunnelStep {
    /// Position, from 0.
    pub step: i32,
    /// The event type of the step.
    pub key: String,
    /// Sessions with the event, summed over the days.
    pub sessions: i64,
    /// `sessions` of this step divided by the first step's, 0 to 1 and more (steps are counted
    /// independently, see the funnel endpoint).
    pub from_start: f64,
    /// `sessions` of this step divided by the previous step's.
    pub from_previous: f64,
}

/// A funnel over a range of days.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct FunnelReport {
    pub key: String,
    pub description: String,
    #[schema(value_type = String, format = Date)]
    pub from: Date,
    #[schema(value_type = String, format = Date)]
    pub to: Date,
    pub steps: Vec<FunnelStep>,
}

/// Chiều xếp hạng được hỏi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dimension {
    Page,
    Source,
    Campaign,
    Object,
    Type,
}

impl Dimension {
    fn as_str(self) -> &'static str {
        match self {
            Dimension::Page => "page",
            Dimension::Source => "source",
            Dimension::Campaign => "campaign",
            Dimension::Object => "object",
            Dimension::Type => "type",
        }
    }
}

fn ratio(numerator: i64, denominator: i64) -> f64 {
    if denominator <= 0 {
        return 0.0;
    }
    // Số đếm nhỏ hơn 2^53: đổi sang f64 không mất chính xác đáng kể; làm tròn 4 chữ số.
    let value = numerator as f64 / denominator as f64;
    (value * 10_000.0).round() / 10_000.0
}

impl AnalyticsService {
    /// Kiểm website và khoảng ngày rồi kiểm `analytics.read` tại nút của website.
    pub(crate) async fn range(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        site: Option<uuid::Uuid>,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<Range, Error> {
        let to = to.unwrap_or_else(|| now().date_utc());
        let from = from.unwrap_or(to.checked_sub_days(DEFAULT_DAYS - 1).unwrap_or(to));
        if from > to {
            return Err(errors::range_reversed());
        }
        if to.days_since(from) + 1 > RANGE_MAX_DAYS {
            return Err(errors::range_too_long(RANGE_MAX_DAYS));
        }
        let site = match site {
            None => root_of(tenant.id()),
            Some(id) => {
                let org = OrgId::from_uuid(id);
                Site::of(tenant, org).await.map_err(|_| errors::site_unknown(id))?.org()
            }
        };
        principal
            .require_at(&tenant.db().read(), &ANALYTICS_READ, OrgTarget::new(site, None))
            .await?;
        Ok(Range { site, from, to })
    }

    /// Tổng quan của website trong khoảng ngày.
    pub(crate) async fn overview(
        &self,
        tenant: &TenantContext,
        range: &Range,
    ) -> Result<Overview, Error> {
        let rows =
            in_range(&tenant.db().read(), range, "total").order_asc(DailyRow::DAY).all().await?;
        let sum = |pick: fn(&DailyRow) -> i64| rows.iter().map(pick).sum::<i64>();
        let (visitors, bounces) = (sum(|row| row.visitors), sum(|row| row.bounces));
        let days = rows
            .iter()
            .filter_map(|row| {
                Date::parse_from_str(&row.day, "%Y-%m-%d").ok().map(|day| DayCount {
                    day,
                    views: row.views,
                    visitors: row.visitors,
                })
            })
            .collect();
        Ok(Overview {
            site: range.site.as_uuid(),
            from: range.from,
            to: range.to,
            visitors,
            views: sum(|row| row.views),
            events: sum(|row| row.events),
            bounces,
            bounce_rate: ratio(bounces, visitors),
            top_sources: self.top(tenant, range, Dimension::Source, None, 5).await?,
            days,
        })
    }

    /// Một trang của bảng xếp hạng theo một chiều (REST và tool): mọi giá trị trong khoảng ngày, nhiều nhất
    /// trước (`order=asc`, mặc định), cùng số thì theo giá trị; `order=desc` đảo lại. Keyset trên tổng của nhóm
    /// (`page_ranked` của kernel, D-20261130-grouped-aggregates): database chỉ trả `limit + 1` nhóm, không kéo mọi
    /// nhóm của khoảng ngày về bộ nhớ; `total` là số giá trị. Số được cộng thêm mỗi giờ: một giá trị đổi hạng
    /// trong lúc duyệt có thể lặp hay sót — chấp nhận, như mọi danh sách sắp theo giá trị đổi được.
    pub(crate) async fn ranking_page(
        &self,
        tenant: &TenantContext,
        range: &Range,
        dimension: Dimension,
        prefix: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Ranked>, Error> {
        let read = tenant.db().read();
        let page = by_value(in_range(&read, range, dimension.as_str()), prefix)
            .select((
                DailyRow::VALUE,
                sum(DailyRow::VIEWS),
                sum(DailyRow::VISITORS),
                sum(DailyRow::EVENTS),
            ))
            .group_by(DailyRow::VALUE)
            .page_ranked(rank(dimension), DailyRow::VALUE, page)
            .await?;
        Ok(page.map(Ranked::from))
    }

    /// Xếp hạng theo một chiều: cộng các ngày, nhiều nhất trước, tối đa `limit` dòng (việc nội bộ: gợi ý
    /// của `shared`). `prefix`: chỉ giá trị bắt đầu bằng chuỗi này (vd `catalog.product:`).
    pub(crate) async fn top(
        &self,
        tenant: &TenantContext,
        range: &Range,
        dimension: Dimension,
        prefix: Option<&str>,
        limit: u64,
    ) -> Result<Vec<Ranked>, Error> {
        let read = tenant.db().read();
        let rows = by_value(in_range(&read, range, dimension.as_str()), prefix)
            .select((
                DailyRow::VALUE,
                sum(DailyRow::VIEWS),
                sum(DailyRow::VISITORS),
                sum(DailyRow::EVENTS),
            ))
            .group_by(DailyRow::VALUE)
            .order_by_agg_desc(rank(dimension))
            .order_asc(DailyRow::VALUE)
            .limit(limit.clamp(1, TOP_MAX))
            .all()
            .await?;
        Ok(rows.into_iter().map(Ranked::from).collect())
    }

    /// Phễu `key` của website trong khoảng ngày.
    pub(crate) async fn funnel(
        &self,
        tenant: &TenantContext,
        range: &Range,
        key: &str,
    ) -> Result<FunnelReport, Error> {
        let funnel = self.catalog.funnel(key).ok_or_else(|| errors::funnel_unknown(key))?;
        let rows: Vec<(i32, i64)> = tenant
            .db()
            .read()
            .find::<FunnelDailyRow>()
            .filter(FunnelDailyRow::SITE_ORG_ID.eq(range.site.as_uuid()))
            .filter(FunnelDailyRow::FUNNEL.eq(key.to_owned()))
            .filter(FunnelDailyRow::DAY.gte(range.first_day()))
            .filter(FunnelDailyRow::DAY.lte(range.last_day()))
            .select((FunnelDailyRow::STEP, sum(FunnelDailyRow::SESSIONS)))
            .group_by(FunnelDailyRow::STEP)
            .all()
            .await?;
        let mut steps: Vec<FunnelStep> = Vec::new();
        for (index, step) in funnel.steps.iter().enumerate() {
            let position = i32::try_from(index).unwrap_or(i32::MAX);
            let sessions =
                rows.iter().find(|(step, _)| *step == position).map_or(0, |(_, count)| *count);
            let first = steps.first().map_or(sessions, |first| first.sessions);
            let previous = steps.last().map_or(sessions, |previous| previous.sessions);
            steps.push(FunnelStep {
                step: position,
                key: (*step).to_owned(),
                sessions,
                from_start: ratio(sessions, first),
                from_previous: ratio(sessions, previous),
            });
        }
        Ok(FunnelReport {
            key: funnel.key.to_owned(),
            description: funnel.description.to_owned(),
            from: range.from,
            to: range.to,
            steps,
        })
    }
}

impl From<(String, i64, i64, i64)> for Ranked {
    fn from((value, views, visitors, events): (String, i64, i64, i64)) -> Self {
        Ranked { value, views, visitors, events }
    }
}

/// Dòng gộp của chiều `dimension` của website trong khoảng ngày (bộ lọc khách do handle thêm). Index
/// `analytics_daily_key` (`tenant_id, site_org_id, dimension, day, value`) phục vụ đúng bộ lọc này.
pub(crate) fn in_range<'h, 'a>(
    read: &'h TenantRead<'a>,
    range: &Range,
    dimension: &str,
) -> Find<'h, TenantRead<'a>, DailyRow> {
    read.find::<DailyRow>()
        .filter(DailyRow::SITE_ORG_ID.eq(range.site.as_uuid()))
        .filter(DailyRow::DIMENSION.eq(dimension.to_owned()))
        .filter(DailyRow::DAY.gte(range.first_day()))
        .filter(DailyRow::DAY.lte(range.last_day()))
}

/// Chỉ giá trị bắt đầu bằng `prefix` (loại đối tượng đã kiểm, vd `catalog.product:`), đúng như viết.
fn by_value<'h, 'a>(
    find: Find<'h, TenantRead<'a>, DailyRow>,
    prefix: Option<&str>,
) -> Find<'h, TenantRead<'a>, DailyRow> {
    match prefix {
        Some(prefix) => find.filter(DailyRow::VALUE.starts_with_verbatim(prefix)),
        None => find,
    }
}

/// Tổng xếp hạng của chiều: số sự kiện cho `type`, số lượt xem cho chiều khác.
fn rank(dimension: Dimension) -> Agg<DailyRow, i64> {
    if matches!(dimension, Dimension::Type) { sum(DailyRow::EVENTS) } else { sum(DailyRow::VIEWS) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ti_le() {
        assert!((ratio(1, 3) - 0.3333).abs() < f64::EPSILON);
        assert!(ratio(5, 0).abs() < f64::EPSILON);
    }
}
