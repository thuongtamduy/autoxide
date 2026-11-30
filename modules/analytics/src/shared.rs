//! Phần module `analytics` cho module khác và cho trang tổng quan: cài đặt trait [`Analytics`] của
//! `api` ("thịnh hành", "vừa xem") và số liệu tóm tắt `analytics.visitors` (bước 51 P4).

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Queries as _, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::summary::{MetricInfo, MetricValue, SummaryMetric};
use uuid::Uuid;

use crate::api::{Analytics, ObjectViews};
use crate::entity::EventRow;
use crate::errors;
use crate::permissions::ANALYTICS_READ;
use crate::reports::{Dimension, RANGE_MAX_DAYS, Range, TOP_MAX, in_range};
use crate::service::{AnalyticsService, now};

/// `<module>.<loại>`, chữ thường, số, `_`.
pub(crate) fn valid_kind(kind: &str) -> bool {
    let identifier = |text: &str| {
        !text.is_empty()
            && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    kind.split_once('.').is_some_and(|(module, rest)| identifier(module) && identifier(rest))
}

#[autoxide_kernel::async_trait]
impl Analytics for AnalyticsService {
    async fn top_objects(
        &self,
        tenant: &TenantContext,
        site: Option<OrgId>,
        kind: &str,
        days: u32,
        limit: u32,
    ) -> Result<Vec<ObjectViews>, Error> {
        if !valid_kind(kind) {
            return Err(errors::kind_invalid());
        }
        let days = i64::from(days).clamp(1, RANGE_MAX_DAYS);
        let to = now().date_utc();
        let range = Range {
            site: site.unwrap_or_else(|| root_of(tenant.id())),
            from: to.checked_sub_days(days - 1).unwrap_or(to),
            to,
        };
        let prefix = format!("{kind}:");
        let ranked = self
            .top(tenant, &range, Dimension::Object, Some(&prefix), u64::from(limit).min(TOP_MAX))
            .await?;
        Ok(ranked
            .into_iter()
            .map(|row| ObjectViews {
                id: row.value.strip_prefix(&prefix).unwrap_or_default().to_owned(),
                object: row.value,
                views: row.views,
                visitors: row.visitors,
            })
            .collect())
    }

    async fn recently_viewed(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        kind: &str,
        limit: u32,
    ) -> Result<Vec<String>, Error> {
        if !valid_kind(kind) {
            return Err(errors::kind_invalid());
        }
        // Rút đồng ý thì ngừng ngay, kể cả khi bên nhận event chưa kịp gỡ `user_id`.
        if !self.personal_allowed(tenant, user_id).await? {
            return Ok(Vec::new());
        }
        let limit = usize::try_from(limit.clamp(1, 100)).unwrap_or(100);
        let rows: Vec<(Option<String>,)> = tenant
            .db()
            .read()
            .find::<EventRow>()
            .filter(EventRow::USER_ID.eq(Some(user_id)))
            .filter(EventRow::OBJECT.is_not_null()) // TEMP-719: đổi sang starts_with_verbatim khi #719 merge
            .order_desc(EventRow::OCCURRED_AT)
            .order_desc(EventRow::ID)
            // Đủ để lọc trùng mà không đọc hết.
            .limit(u64::try_from(limit * 10).unwrap_or(1000))
            .select((EventRow::OBJECT,))
            .all()
            .await?;
        let mut seen = Vec::new();
        let prefix = format!("{kind}:");
        for object in
            rows.into_iter().filter_map(|(object,)| object).filter(|o| o.starts_with(&prefix))
        {
            if !seen.contains(&object) {
                seen.push(object);
            }
            if seen.len() == limit {
                break;
            }
        }
        Ok(seen)
    }
}

/// Số liệu tóm tắt: khách 7 ngày qua trên website của nút được chọn.
pub(crate) struct Visitors;

#[autoxide_kernel::async_trait]
impl SummaryMetric for Visitors {
    fn info(&self) -> MetricInfo {
        MetricInfo::new(
            "analytics.visitors",
            "Visitors, last 7 days",
            "Sum of the daily unique visitors of the website of the chosen unit over the last 7 \
             days (today included, UTC), from the hourly totals; no cookies, so one person on two \
             days counts twice.",
            "marketing",
        )
    }

    fn permission(&self) -> Permission {
        ANALYTICS_READ
    }

    async fn value(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
    ) -> Result<MetricValue, Error> {
        let read = tenant.db().read();
        principal.require_at(&read, &ANALYTICS_READ, target).await?;
        let to = now().date_utc();
        let range = Range { site: target.org, from: to.checked_sub_days(6).unwrap_or(to), to };
        let visitors: Vec<(i64,)> = in_range(&read, &range, "total")
            .select((sum(crate::entity::DailyRow::VISITORS),))
            .all()
            .await?;
        let visitors = visitors.first().map_or(0, |(n,)| *n);
        Ok(MetricValue::Count(u64::try_from(visitors).unwrap_or(0)))
    }
}
