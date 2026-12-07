//! Sức khoẻ website, phần sau (bước 67):
//!
//! - **Đếm đường dẫn 404.** `GET /public/resolve` không thấy gì thì cộng một lượt vào dòng (website,
//!   ngôn ngữ + đường dẫn, ngày UTC) của `content_not_found_paths` — một câu `UPDATE` cộng dồn
//!   (`rows::adjust`), lần đầu trong ngày thì `INSERT … ON CONFLICT DO NOTHING`. Không lưu IP hay gì
//!   về người xem. Mỗi website tối đa [`MAX_PATHS_PER_DAY`] đường dẫn khác nhau mỗi ngày (bot quét
//!   đường dẫn ngẫu nhiên không làm bảng phình); giữ [`KEEP_DAYS`] ngày. Số đo
//!   `content_not_found_total` không có nhãn đường dẫn.
//! - **Gợi ý chuyển hướng.** Kiểm tra sức khoẻ cộng lượt 7 ngày gần nhất; đường dẫn đủ
//!   `AUTOXIDE_CONTENT_SITE_HEALTH_NOT_FOUND_MIN_HITS` lượt, chưa có chuyển hướng và vẫn chưa có trang
//!   thì gợi ý trang công khai có slug gần nhất cùng ngôn ngữ; người bấm tạo chuyển hướng.
//! - **Job hằng ngày** `content.site_health_daily`: kiểm mọi website có bài đã đăng hay có lượt 404
//!   (bỏ website đã kiểm trong [`DAILY_SKIP`]), rồi xoá dòng đếm cũ.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{AllTenants, Bounds, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::Site;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::entity::not_found_path::NotFoundPathRow;
use crate::entity::site_health::SiteHealthRow;
use crate::health::Finding;
use crate::publishing::Published;
use crate::service::{ContentService, now};

pub(crate) const SITE_HEALTH_DAILY: &str = "content.site_health_daily";
/// Đường dẫn dài hơn thì không đếm (không phải đường dẫn thật của website).
const PATH_MAX: usize = 512;
/// Số đường dẫn khác nhau tối đa mỗi website mỗi ngày.
pub(crate) const MAX_PATHS_PER_DAY: u64 = 1000;
/// Giữ dòng đếm chừng này ngày.
const KEEP_DAYS: i64 = 30;
/// Cửa sổ cộng lượt khi kiểm.
const WINDOW_DAYS: i64 = 7;
/// Website đã kiểm (theo yêu cầu hay job) gần hơn chừng này thì job hằng ngày bỏ qua.
const DAILY_SKIP: Duration = Duration::from_hours(20);
/// Mỗi lần kiểm gợi ý tối đa chừng này đường dẫn.
const MAX_SUGGESTIONS: usize = 200;

/// Ngày UTC `YYYY-MM-DD` của `at`.
fn day_of(at: Timestamp) -> String {
    at.to_string().chars().take(10).collect()
}

fn path_hash(locale: &str, path: &str) -> String {
    let digest = Sha256::digest(format!("{locale}\n{path}").as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Phần cuối của đường dẫn (slug), để so độ gần.
fn last_segment(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
}

/// Khoảng cách Levenshtein (theo ký tự) — slug ngắn nên tính thẳng là đủ.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, right) in b.iter().enumerate() {
            let cost = usize::from(left != *right);
            let value = (previous[j] + cost).min(previous[j + 1] + 1).min(current[j] + 1);
            current.push(value);
        }
        previous = current;
    }
    previous.last().copied().unwrap_or_default()
}

/// Trang công khai gần nhất với đường dẫn `missing` trong `pages` (cùng ngôn ngữ): slug cách nhau ít
/// nhất, không quá nửa độ dài slug (xa hơn thì không gợi ý).
fn nearest<'a>(missing: &str, pages: &[&'a Published]) -> Option<&'a Published> {
    let wanted = last_segment(missing).to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let limit = wanted.chars().count().div_ceil(2);
    pages
        .iter()
        .map(|row| (distance(&wanted, &last_segment(&row.path).to_lowercase()), *row))
        .filter(|(gap, _)| *gap <= limit)
        .min_by(|left, right| left.0.cmp(&right.0).then(left.1.path.cmp(&right.1.path)))
        .map(|(_, row)| row)
}

impl ContentService {
    /// Đếm một lượt hỏi đường dẫn không có (`locale`, `path`) của website `site`. Lỗi chỉ ghi log: không
    /// bao giờ làm hỏng câu trả lời 404.
    pub(crate) async fn record_not_found(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        path: &str,
    ) {
        metrics::counter!("content_not_found_total").increment(1);
        let path = path.split(['?', '#']).next().unwrap_or_default().trim().trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        if !path.starts_with('/') || path.len() > PATH_MAX || locale.len() > 16 {
            return;
        }
        if let Err(error) = self.count_not_found(tenant, site, locale, path, now()).await {
            tracing::warn!(error = %error, "content could not count a missing address");
        }
    }

    pub(crate) async fn count_not_found(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        path: &str,
        at: Timestamp,
    ) -> Result<(), Error> {
        let org = site.org().as_uuid();
        let day = day_of(at);
        let hash = path_hash(locale, path);
        let key = || {
            Cond::all()
                .with(NotFoundPathRow::ORG_ID.eq(org))
                .with(NotFoundPathRow::PATH_HASH.eq(hash.clone()))
                .with(NotFoundPathRow::DAY.eq(day.clone()))
        };
        let transaction = tenant.db().begin_write().await?;
        let changed = bump(&transaction, key()).await?;
        if changed == 0 {
            let today = transaction
                .find::<NotFoundPathRow>()
                .filter(NotFoundPathRow::ORG_ID.eq(org))
                .filter(NotFoundPathRow::DAY.eq(day.clone()))
                .count()
                .await?;
            if u64::try_from(today).unwrap_or(u64::MAX) >= MAX_PATHS_PER_DAY {
                return Ok(());
            }
            let inserted = transaction
                .insert(NotFoundPathRow {
                    id: Uuid::now_v7(),
                    tenant_id: tenant.id().into(),
                    org_id: org,
                    path_hash: hash.clone(),
                    locale: locale.to_owned(),
                    path: path.to_owned(),
                    day: day.clone(),
                    hits: 1,
                })
                .on_conflict_do_nothing([
                    NotFoundPathRow::TENANT_ID.key(),
                    NotFoundPathRow::ORG_ID.key(),
                    NotFoundPathRow::PATH_HASH.key(),
                    NotFoundPathRow::DAY.key(),
                ])
                .exec()
                .await?;
            if inserted == 0 {
                // Một yêu cầu khác vừa chèn dòng (Postgres, nhiều kết nối): cộng vào dòng đó.
                bump(&transaction, key()).await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Phát hiện `not_found_path` của website `site`: đường dẫn đủ lượt trong 7 ngày, chưa có trang hay
    /// chuyển hướng, có trang gần để gợi ý. `rows`: bản đã đăng của website; `redirects`: (ngôn ngữ,
    /// đường dẫn nguồn) đã có chuyển hướng.
    pub(crate) async fn not_found_findings(
        &self,
        tenant: &TenantContext,
        site: &Site,
        rows: &[Published],
        redirects: &BTreeSet<(String, String)>,
        at: Timestamp,
    ) -> Result<Vec<Finding>, Error> {
        let since = day_of(at - Duration::from_hours(24 * (WINDOW_DAYS - 1)));
        let counted = tenant
            .db()
            .read()
            .find::<NotFoundPathRow>()
            .filter(NotFoundPathRow::ORG_ID.eq(site.org().as_uuid()))
            .filter(NotFoundPathRow::DAY.gte(since))
            .all()
            .await?;
        let mut hits: BTreeMap<(String, String), i64> = BTreeMap::new();
        for row in counted {
            *hits.entry((row.locale, row.path)).or_default() += row.hits;
        }
        let existing: BTreeSet<(&str, &str)> =
            rows.iter().map(|row| (row.locale.as_str(), row.path.as_str())).collect();
        let mut by_locale: BTreeMap<&str, Vec<&Published>> = BTreeMap::new();
        for row in rows {
            by_locale.entry(row.locale.as_str()).or_default().push(row);
        }
        let mut wanted: Vec<((String, String), i64)> = hits
            .into_iter()
            .filter(|(_, count)| *count >= self.config.not_found_min_hits)
            .filter(|(key, _)| !redirects.contains(key))
            .filter(|((locale, path), _)| !existing.contains(&(locale.as_str(), path.as_str())))
            .collect();
        // Nhiều lượt trước.
        wanted.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
        let mut found = Vec::new();
        for ((locale, path), count) in wanted {
            let pages = by_locale.get(locale.as_str()).map_or(&[][..], Vec::as_slice);
            let Some(target) = nearest(&path, pages) else { continue };
            found.push(Finding {
                kind: "not_found_path".to_owned(),
                entry_id: target.entry_id,
                locale: locale.clone(),
                path: path.clone(),
                detail: format!(
                    "{count} requests in the last {WINDOW_DAYS} days; nearest page: {}",
                    target.path
                ),
                fix: format!(
                    "POST /api/v1/content/redirects {{\"org_id\": \"{}\", \"locale\": \"{locale}\", \
                     \"from_path\": \"{path}\", \"to_entry_id\": \"{}\"}}",
                    site.org().as_uuid(),
                    target.entry_id
                ),
            });
            if found.len() >= MAX_SUGGESTIONS {
                break;
            }
        }
        Ok(found)
    }

    /// Job hằng ngày: kiểm mọi website có bài đã đăng hay có lượt 404, rồi xoá dòng đếm cũ. Một website
    /// lỗi không chặn website khác.
    pub(crate) async fn daily_site_health(&self, sweep: &AllTenants<'_>) -> Result<u64, Error> {
        let at = now();
        let read = sweep.read();
        // Job hệ thống quét cả database (handle mọi khách) để biết khách nào, website nào cần kiểm; `GROUP BY` thay
        // cho `DISTINCT`. Mỗi website sau đó kiểm trên handle của chính khách đó.
        let mut sites: BTreeSet<(Uuid, Option<Uuid>)> = read
            .find::<Published>()
            .select((Published::TENANT_ID, Published::ORG_ID))
            .group_by(Published::TENANT_ID)
            .group_by(Published::ORG_ID)
            .all()
            .await?
            .into_iter()
            .map(|(tenant, org): (TenantKey, Option<Uuid>)| (tenant.as_uuid(), org))
            .collect();
        // Như trên, website chưa có bài nhưng có người hỏi đường dẫn.
        let asked: Vec<(TenantKey, Uuid)> = read
            .find::<NotFoundPathRow>()
            .select((NotFoundPathRow::TENANT_ID, NotFoundPathRow::ORG_ID))
            .group_by(NotFoundPathRow::TENANT_ID)
            .group_by(NotFoundPathRow::ORG_ID)
            .all()
            .await?;
        sites.extend(asked.into_iter().map(|(tenant, org)| (tenant.as_uuid(), Some(org))));
        let mut by_tenant: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (tenant, org) in sites {
            let org = org.unwrap_or_else(|| root_of(TenantId::from_uuid(tenant)).as_uuid());
            by_tenant.entry(tenant).or_default().insert(org);
        }
        let mut checked = 0;
        for (id, orgs) in by_tenant {
            let tenant = match self.databases.tenant(TenantId::from_uuid(id)).await {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "daily website check skipped a tenant");
                    continue;
                }
            };
            for org in orgs {
                match self.daily_site(&tenant, org, at).await {
                    Ok(true) => checked += 1,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(tenant_id = %id, org_id = %org, error = %error, "daily website check failed");
                    }
                }
            }
            self.prune_not_found(&tenant, at).await?;
        }
        tracing::info!(websites = checked, "daily website checks done");
        Ok(checked)
    }

    /// Kiểm website `org` nếu chưa kiểm gần đây. Trả `true` khi đã kiểm.
    async fn daily_site(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let site = match Site::of(tenant, OrgId::from_uuid(org)).await {
            Ok(site) => site,
            // Nút đã bị xoá: dữ liệu còn lại do việc dọn của nút lo.
            Err(error) if error.code() == "site_not_found" => return Ok(false),
            Err(error) => return Err(error),
        };
        let before = tenant
            .db()
            .read()
            .find::<SiteHealthRow>()
            .filter(SiteHealthRow::ORG_ID.eq(org))
            .one()
            .await?;
        if before.as_ref().is_some_and(|row| at.since(row.checked_at) < DAILY_SKIP) {
            return Ok(false);
        }
        self.save_site_health(tenant, &site, before, None, at).await?;
        Ok(true)
    }

    /// Xoá dòng đếm cũ hơn [`KEEP_DAYS`] ngày.
    pub(crate) async fn prune_not_found(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<u64, Error> {
        let oldest = day_of(at - Duration::from_hours(24 * KEEP_DAYS));
        let transaction = tenant.db().begin_write().await?;
        let removed = transaction
            .delete::<NotFoundPathRow>()
            .filter(NotFoundPathRow::DAY.lt(oldest))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(removed)
    }
}

/// Cộng một lượt vào dòng `key` (website, đường dẫn, ngày; khách do handle lọc); trả số dòng đổi.
async fn bump(transaction: &TenantTx, key: Cond<NotFoundPathRow>) -> Result<u64, Error> {
    transaction
        .update::<NotFoundPathRow>()
        .adjust(NotFoundPathRow::HITS, 1, Bounds::ANY)
        .filter(key)
        .exec()
        .await
}

/// Bộ chạy job hằng ngày.
pub(crate) struct DailyHealth(pub std::sync::Arc<ContentService>);

#[autoxide_kernel::async_trait]
impl JobHandler for DailyHealth {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.all_tenants("content: websites to check every day, across every tenant");
        self.0.daily_site_health(&sweep).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khoang_cach_slug() {
        assert_eq!(distance("ao-thun", "ao-thun"), 0);
        assert_eq!(distance("ao-thun-nam", "ao-thun"), 4);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(last_segment("/san-pham/ao-thun/"), "ao-thun");
        assert_eq!(day_of(Timestamp::parse_rfc3339("1970-01-01T05:00:00Z").unwrap()), "1970-01-01");
        assert_eq!(path_hash("vi", "/a").len(), 64);
    }
}
