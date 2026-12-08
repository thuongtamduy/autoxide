//! Job gộp `analytics.rollup` (mỗi giờ): tính lại số gộp theo ngày từ sự kiện thô cho từng khách
//! có dữ liệu trên database của job. Ngày được tính lại: hôm nay, hai ngày trước (sự kiện phía máy
//! chủ có thể tới muộn), và mọi ngày còn sự kiện thô mà chưa từng gộp (máy chủ tắt lâu). Tính lại
//! = xoá số gộp của ngày rồi ghi mới trong một transaction: chạy lại bao nhiêu lần cũng ra cùng kết
//! quả.
//!
//! Chiều (`analytics_daily.dimension`):
//! - `total` (`value` rỗng): lượt xem trang, khách (phiên trình duyệt khác nhau), mọi sự kiện, số
//!   phiên thoát (chỉ xem đúng một trang);
//! - `page` (đường dẫn), `source` và `campaign` (chỉ lượt xem đến từ ngoài website): lượt xem, khách;
//! - `object` (`<loại>:<id>`), `type` (loại sự kiện): số sự kiện, khách.
//!
//! Phễu (`analytics_funnel_daily`): mỗi bước đếm số phiên có sự kiện của bước đó trong ngày. Phiên
//! không cookie không nối được với sự kiện phía máy chủ (đơn đặt), nên các bước đếm độc lập, không
//! đòi cùng một phiên đi qua mọi bước.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::db::{
    AllTenants, Col, Cond, Expr, Queries as _, TenantKey, count, count_distinct, sum,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::{DailyRow, EventRow, FunnelDailyRow, RollupRow};
use crate::service::{AnalyticsService, PAGE_VIEW, day_of, now};

pub(crate) const ROLLUP: &str = "analytics.rollup";

/// Số ngày gần đây luôn được gộp lại (hôm nay và hai ngày trước).
const RECENT_DAYS: i64 = 2;
/// Số dòng mỗi câu `INSERT`.
const CHUNK: usize = 500;

pub(crate) struct Rollup(pub Arc<AnalyticsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Rollup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::ROLLUP)?;
        self.0.rollup_database(all, now()).await.map(|_| ())
    }
}

/// Một dòng gộp của một website, một chiều, một giá trị.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub views: i64,
    pub visitors: i64,
    pub events: i64,
    pub bounces: i64,
}

type Rows = BTreeMap<(Uuid, &'static str, String), Counts>;

impl AnalyticsService {
    /// Gộp mọi khách có sự kiện thô trên database của `all`; trả số ngày đã gộp.
    pub(crate) async fn rollup_database(
        &self,
        all: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<usize, Error> {
        // Danh sách khách và sự kiện thô dẫn tới lần ghi bảng gộp: đọc bản vừa commit, không bản sao có thể trễ.
        let tenants: Vec<(TenantKey,)> = all
            .read_latest()
            .find::<EventRow>()
            .select((EventRow::TENANT_ID,))
            .group_by(EventRow::TENANT_ID)
            .all()
            .await?;
        let mut rolled = 0;
        for (id,) in tenants {
            let id = id.as_uuid();
            match self
                .tenants
                .open_other_tenant(TenantId::from_uuid(id), &crate::cross_tenant::ROLLUP)
                .await
            {
                Ok(tenant) => rolled += self.rollup_tenant(&tenant, now).await?,
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "analytics rollup skipped a tenant");
                }
            }
        }
        Ok(rolled)
    }

    /// Gộp các ngày cần gộp của khách `tenant`; trả số ngày.
    pub(crate) async fn rollup_tenant(
        &self,
        tenant: &TenantContext,
        now: Timestamp,
    ) -> Result<usize, Error> {
        let db = tenant.db();
        let read = db.read_latest();
        let raw_days: BTreeSet<String> = read
            .find::<EventRow>()
            .select((EventRow::DAY,))
            .group_by(EventRow::DAY)
            .all()
            .await?
            .into_iter()
            .map(|(day,)| day)
            .collect();
        let done: BTreeSet<String> = read
            .find::<RollupRow>()
            .select((RollupRow::DAY,))
            .all()
            .await?
            .into_iter()
            .map(|(day,)| day)
            .collect();
        let recent = day_of(now - Duration::from_hours(24 * RECENT_DAYS));
        let days: Vec<String> =
            raw_days.into_iter().filter(|day| *day >= recent || !done.contains(day)).collect();
        for day in &days {
            self.rollup_day(tenant, day, now).await?;
        }
        Ok(days.len())
    }

    /// Tính lại số gộp của ngày `day` cho khách `tenant`.
    pub(crate) async fn rollup_day(
        &self,
        tenant: &TenantContext,
        day: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let read = db.read_latest();
        let mut rows: Rows = BTreeMap::new();
        // Sự kiện của ngày (bộ lọc khách do handle thêm).
        let of_day = || read.find::<EventRow>().filter(EventRow::DAY.eq(day.to_owned()));
        let page_views = || EventRow::TYPE.eq(PAGE_VIEW.to_owned());
        // Phiên trình duyệt (phiên phía máy chủ bắt đầu bằng `~`).
        let browser = || !EventRow::SESSION_KEY.starts_with_verbatim("~");

        // Tổng: mọi sự kiện, lượt xem trang.
        let views = Expr::case_when(page_views(), Expr::value(1_i64), Expr::value(0_i64));
        let totals: Vec<(Uuid, i64, i64)> = of_day()
            .select((EventRow::SITE_ORG_ID, count(), sum(views)))
            .group_by(EventRow::SITE_ORG_ID)
            .all()
            .await?;
        for (site, events, views) in totals {
            let entry = rows.entry((site, "total", String::new())).or_default();
            entry.events = events;
            entry.views = views;
        }
        // Khách: phiên trình duyệt khác nhau.
        let visitors: Vec<(Uuid, i64)> = of_day()
            .filter(browser())
            .select((EventRow::SITE_ORG_ID, count_distinct(EventRow::SESSION_KEY)))
            .group_by(EventRow::SITE_ORG_ID)
            .all()
            .await?;
        for (site, visitors) in visitors {
            rows.entry((site, "total", String::new())).or_default().visitors = visitors;
        }
        // Phiên thoát: phiên chỉ xem đúng một trang. Đếm số nhóm (phiên) có đúng một lượt xem, từng website.
        let sites: BTreeSet<Uuid> = rows.keys().map(|(site, _, _)| *site).collect();
        for site in sites {
            let bounces = of_day()
                .filter(page_views())
                .filter(EventRow::SITE_ORG_ID.eq(site))
                .select((EventRow::SESSION_KEY,))
                .group_by(EventRow::SESSION_KEY)
                .having(count().eq(1))
                .count_groups()
                .await?;
            rows.entry((site, "total", String::new())).or_default().bounces = bounces;
        }

        // Trang, nguồn, chiến dịch: chỉ lượt xem trang; nguồn và chiến dịch chỉ lượt xem đến từ ngoài website.
        for (site, value, views, visitors) in
            by_value(&read, day, EventRow::PATH, Cond::all()).await?
        {
            rows.insert((site, "page", value), Counts { views, visitors, ..Counts::default() });
        }
        for (site, value, views, visitors) in
            by_value(&read, day, EventRow::SOURCE, EventRow::LANDING.eq(true)).await?
        {
            rows.insert((site, "source", value), Counts { views, visitors, ..Counts::default() });
        }
        let campaigns: Vec<(Uuid, Option<String>, i64, i64)> = of_day()
            .filter(page_views())
            .filter(EventRow::LANDING.eq(true))
            .filter(EventRow::UTM_CAMPAIGN.is_not_null())
            .select((
                EventRow::SITE_ORG_ID,
                EventRow::UTM_CAMPAIGN,
                count(),
                count_distinct(EventRow::SESSION_KEY),
            ))
            .group_by(EventRow::SITE_ORG_ID)
            .group_by(EventRow::UTM_CAMPAIGN)
            .all()
            .await?;
        for (site, value, views, visitors) in campaigns {
            if let Some(value) = value {
                let counts = Counts { views, visitors, ..Counts::default() };
                rows.insert((site, "campaign", value), counts);
            }
        }
        // Đối tượng và loại sự kiện: mọi sự kiện. Lượt xem của một đối tượng là số sự kiện nói tới nó.
        let objects: Vec<(Uuid, Option<String>, i64, i64)> = of_day()
            .filter(EventRow::OBJECT.is_not_null())
            .select((
                EventRow::SITE_ORG_ID,
                EventRow::OBJECT,
                count(),
                count_distinct(EventRow::SESSION_KEY),
            ))
            .group_by(EventRow::SITE_ORG_ID)
            .group_by(EventRow::OBJECT)
            .all()
            .await?;
        for (site, value, events, visitors) in objects {
            if let Some(value) = value {
                let counts = Counts { views: events, visitors, events, bounces: 0 };
                rows.insert((site, "object", value), counts);
            }
        }
        let types: Vec<(Uuid, String, i64, i64)> = of_day()
            .select((
                EventRow::SITE_ORG_ID,
                EventRow::TYPE,
                count(),
                count_distinct(EventRow::SESSION_KEY),
            ))
            .group_by(EventRow::SITE_ORG_ID)
            .group_by(EventRow::TYPE)
            .all()
            .await?;
        for (site, value, events, visitors) in types {
            rows.insert((site, "type", value), Counts { events, visitors, ..Counts::default() });
        }

        // Phễu: mỗi bước, số phiên có sự kiện của bước.
        let tenant_id = TenantKey::from(tenant.id());
        let mut steps = Vec::new();
        for funnel in self.catalog.funnels() {
            for (index, step) in funnel.steps.iter().enumerate() {
                let sessions: Vec<(Uuid, i64)> = of_day()
                    .filter(EventRow::TYPE.eq((*step).to_owned()))
                    .select((EventRow::SITE_ORG_ID, count_distinct(EventRow::SESSION_KEY)))
                    .group_by(EventRow::SITE_ORG_ID)
                    .all()
                    .await?;
                for (site, sessions) in sessions {
                    steps.push(FunnelDailyRow {
                        id: Uuid::now_v7(),
                        tenant_id,
                        site_org_id: site,
                        day: day.to_owned(),
                        funnel: funnel.key.to_owned(),
                        step: i32::try_from(index).unwrap_or(i32::MAX),
                        step_key: (*step).to_owned(),
                        sessions,
                    });
                }
            }
        }

        let daily: Vec<DailyRow> = rows
            .into_iter()
            .map(|((site, dimension, value), counts)| DailyRow {
                id: Uuid::now_v7(),
                tenant_id,
                site_org_id: site,
                day: day.to_owned(),
                dimension: dimension.to_owned(),
                value,
                views: counts.views,
                visitors: counts.visitors,
                events: counts.events,
                bounces: counts.bounces,
            })
            .collect();
        // Tính lại = xoá số gộp của ngày rồi ghi mới trong một transaction: chạy lại ra cùng kết quả.
        let tx = db.begin_write().await?;
        tx.delete::<DailyRow>().filter(DailyRow::DAY.eq(day.to_owned())).exec().await?;
        tx.delete::<FunnelDailyRow>().filter(FunnelDailyRow::DAY.eq(day.to_owned())).exec().await?;
        for chunk in daily.chunks(CHUNK) {
            tx.insert_many(chunk.to_vec()).exec().await?;
        }
        for chunk in steps.chunks(CHUNK) {
            tx.insert_many(chunk.to_vec()).exec().await?;
        }
        tx.delete::<RollupRow>().filter(RollupRow::DAY.eq(day.to_owned())).exec().await?;
        tx.insert(RollupRow { tenant_id, day: day.to_owned(), rolled_at: now }).exec().await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Lượt xem trang và khách theo (website, giá trị) của cột chữ NOT NULL `value` trong ngày `day`, thêm điều kiện
/// `extra`.
async fn by_value(
    read: &autoxide_kernel::db::TenantLatest<'_>,
    day: &str,
    value: Col<EventRow, String>,
    extra: Cond<EventRow>,
) -> Result<Vec<(Uuid, String, i64, i64)>, Error> {
    read.find::<EventRow>()
        .filter(EventRow::DAY.eq(day.to_owned()))
        .filter(EventRow::TYPE.eq(PAGE_VIEW.to_owned()))
        .filter(extra)
        .select((EventRow::SITE_ORG_ID, value, count(), count_distinct(EventRow::SESSION_KEY)))
        .group_by(EventRow::SITE_ORG_ID)
        .group_by(value)
        .all()
        .await
}
