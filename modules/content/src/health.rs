//! Kiểm tra sức khoẻ website (bước 67): quét bản đã đăng của một website,
//! tìm việc cần sửa và đưa vào hộp việc (bước 51 P2) — mỗi phát hiện kèm cách sửa bằng endpoint sẵn có:
//!
//! - thiếu mô tả SEO, tiêu đề trùng trong cùng ngôn ngữ;
//! - ảnh thiếu `alt` (ảnh trong thân `rich`, khối ảnh / ảnh bìa / bộ ảnh của bố cục);
//! - link nội bộ gãy (đường dẫn `/…` không còn công khai và không có chuyển hướng);
//! - khối hay node nhúng bản ghi không còn công khai (sổ đối tượng);
//! - trang còn công khai mà khối đếm ngược đã qua mốc (chiến dịch đã hết);
//! - đường dẫn 404 hỏi nhiều lần → gợi ý chuyển hướng (`not_found.rs`).
//!
//! Chạy theo yêu cầu (`POST /site-health/{org_id}/run`, tối đa một lần mỗi giờ mỗi website) và mỗi ngày
//! bằng job `content.site_health_daily`; kết quả lần gần nhất lưu một dòng mỗi website. Không gọi AI,
//! không ghi gì vào bài.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::Site;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::redirect::RedirectRow;
use crate::entity::site_health::SiteHealthRow;
use crate::entries::{body, layout};
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::publishing::Published;
use crate::publishing::reading::on_site;
use crate::service::ContentService;

/// Quét tối đa chừng này bản đã đăng mỗi lần (website rất lớn: phần còn lại ở lần sau).
const MAX_ENTRIES: u64 = 5000;
/// Mỗi website chạy lại sau ít nhất chừng này.
const MIN_INTERVAL: Duration = Duration::from_hours(1);
/// Mỗi loại phát hiện báo tối đa chừng này mục.
const MAX_PER_KIND: usize = 200;

pub(crate) type HealthReport = SiteHealthRow;

/// One problem found on the website.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Schema)]
pub(crate) struct Finding {
    /// `seo_description_missing`, `title_duplicate`, `image_alt_missing`, `link_broken`,
    /// `record_not_public`, `countdown_over` or `not_found_path` (a missing address asked for often:
    /// `path` is that address, `entry_id` the suggested redirect target).
    pub kind: String,
    /// The published entry it is on.
    pub entry_id: Uuid,
    pub locale: String,
    /// Public address of the entry.
    pub path: String,
    /// What is wrong: the broken link, the hidden record (`kind:id`), the image id…
    pub detail: String,
    /// How to fix it with the API, e.g. `PATCH /api/v1/content/entries/{id}`.
    pub fix: String,
}

fn finding(kind: &str, row: &Published, detail: impl Into<String>, fix: String) -> Finding {
    Finding {
        kind: kind.to_owned(),
        entry_id: row.entry_id,
        locale: row.locale.clone(),
        path: row.path.clone(),
        detail: detail.into(),
        fix,
    }
}

fn patch_fix(row: &Published) -> String {
    format!("PATCH /api/v1/content/entries/{} then publish it again", row.entry_id)
}

impl ContentService {
    /// Lần kiểm gần nhất của website `org`; `None` khi chưa kiểm. Cần `content.read` ở nút đó.
    pub(crate) async fn site_health(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<Option<HealthReport>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        let site = Site::of(tenant, OrgId::from_uuid(org)).await?;
        let read = tenant.db().read();
        principal.require_at(&read, &CONTENT_READ, OrgTarget::unowned(site.org())).await?;
        read.find::<HealthReport>().filter(HealthReport::ORG_ID.eq(org)).one().await
    }

    /// Kiểm website `org` ngay. Cần `content.write` ở nút đó; mỗi website tối đa một lần mỗi giờ
    /// (`content.site_health_too_soon`). `now` là tham số để test được.
    pub(crate) async fn run_site_health(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        now: Timestamp,
    ) -> Result<HealthReport, Error> {
        principal.may_attempt(&CONTENT_WRITE)?;
        let site = Site::of(tenant, OrgId::from_uuid(org)).await?;
        let read = tenant.db().read();
        // Kiểm việc ghi trước bước kiểm website (tốn thời gian): nút đang khoá → `org_frozen`. Kiểm lại khi ghi.
        principal
            .require_write_at_unlocked(&read, &CONTENT_WRITE, OrgTarget::unowned(site.org()))
            .await?;
        let before = read.find::<HealthReport>().filter(HealthReport::ORG_ID.eq(org)).one().await?;
        if let Some(before) = &before
            && now.since(before.checked_at) < MIN_INTERVAL
        {
            return Err(Error::too_many_requests(
                "content.site_health_too_soon",
                "This website was checked less than an hour ago; read the result with GET /api/v1/content/site-health.",
            ));
        }
        self.save_site_health(tenant, &site, before, Some(principal), now).await
    }

    /// Kiểm website `site` và ghi kết quả (dòng cũ `before` nếu có). `checker`: người bấm kiểm — kiểm lại luật ghi
    /// trong transaction; `None` khi job hằng ngày kiểm.
    pub(crate) async fn save_site_health(
        &self,
        tenant: &TenantContext,
        site: &Site,
        before: Option<HealthReport>,
        checker: Option<&Principal>,
        now: Timestamp,
    ) -> Result<HealthReport, Error> {
        let checked_by = checker.map(Principal::user_id);
        let org = site.org().as_uuid();
        let findings = self.check_site(tenant, site, now).await?;
        let text = serde_json::to_string(&findings).map_err(Error::internal)?;
        let count = i32::try_from(findings.len()).unwrap_or(i32::MAX);
        let transaction = tenant.db().begin_write().await?;
        if let Some(principal) = checker {
            principal
                .require_write_at(&transaction, &CONTENT_WRITE, OrgTarget::unowned(site.org()))
                .await?;
        }
        let saved = match before {
            Some(row) => {
                let changed = transaction
                    .update::<HealthReport>()
                    .set(HealthReport::FINDINGS, text.clone())
                    .set(HealthReport::FINDINGS_COUNT, count)
                    .set(HealthReport::CHECKED_BY, checked_by)
                    .set(HealthReport::CHECKED_AT, now)
                    .filter(HealthReport::ID.eq(row.id))
                    .exec()
                    .await?;
                if changed == 0 {
                    return Err(Error::internal("the website check report was removed meanwhile"));
                }
                HealthReport {
                    findings: text,
                    findings_count: count,
                    checked_by,
                    checked_at: now,
                    ..row
                }
            }
            None => {
                let row = HealthReport {
                    id: Uuid::now_v7(),
                    tenant_id: tenant.id().into(),
                    org_id: org,
                    findings: text,
                    findings_count: count,
                    checked_by,
                    checked_at: now,
                };
                transaction.insert(row.clone()).exec().await?;
                row
            }
        };
        transaction.commit().await?;
        tracing::info!(org_id = %org, findings = count, "website checked");
        Ok(saved)
    }

    /// Quét bản đã đăng của website: vài câu truy vấn cho cả website, không mỗi bài một câu.
    async fn check_site(
        &self,
        tenant: &TenantContext,
        site: &Site,
        now: Timestamp,
    ) -> Result<Vec<Finding>, Error> {
        let db = tenant.db();
        let read = db.read();
        let on_site = on_site(&read, &site.lineage_ids(), None).await?;
        let rows = read
            .find::<Published>()
            .filter(Published::RESTRICTED_AT.is_null())
            .filter(on_site)
            .order_asc(Published::ENTRY_ID)
            .limit(MAX_ENTRIES)
            .all()
            .await?;
        let paths: BTreeSet<(String, String)> =
            rows.iter().map(|row| (row.locale.clone(), row.path.clone())).collect();
        let redirects: BTreeSet<(String, String)> = tenant
            .db()
            .read()
            .find::<RedirectRow>()
            // Chuyển hướng áp cho website này: của nút website và nút cấp trên.
            .filter(RedirectRow::ORG_ID.is_in(site.lineage_ids().into_iter().map(Some)))
            .select((RedirectRow::LOCALE, RedirectRow::FROM_PATH))
            .all()
            .await?
            .into_iter()
            .collect();
        let mut by_kind: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
        let mut push = |item: Finding| {
            let list = by_kind.entry(item.kind.clone()).or_default();
            if list.len() < MAX_PER_KIND {
                list.push(item);
            }
        };
        let mut titles: HashMap<(String, String), Vec<&Published>> = HashMap::new();
        let mut records: BTreeMap<String, Vec<(String, &Published)>> = BTreeMap::new();
        for row in &rows {
            if row.meta_description.trim().is_empty() && !row.noindex {
                push(finding(
                    "seo_description_missing",
                    row,
                    "no meta description",
                    patch_fix(row),
                ));
            }
            titles
                .entry((row.locale.clone(), row.title.trim().to_lowercase()))
                .or_default()
                .push(row);
            let parsed: Value = serde_json::from_str(&row.body).unwrap_or(Value::Null);
            let mut scan = Scan::default();
            scan.walk(&parsed);
            for id in scan.images_without_alt {
                push(finding("image_alt_missing", row, id, patch_fix(row)));
            }
            for href in scan.links {
                let path = href
                    .split(['?', '#'])
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches('/')
                    .to_owned();
                let path = if path.is_empty() { "/".to_owned() } else { path };
                let key = (row.locale.clone(), path.clone());
                if !paths.contains(&key) && !redirects.contains(&key) {
                    push(finding("link_broken", row, href, patch_fix(row)));
                }
            }
            for ends_at in scan.countdowns {
                if Timestamp::parse_rfc3339(&ends_at).is_ok_and(|ends| ends < now) {
                    push(finding(
                        "countdown_over",
                        row,
                        ends_at,
                        format!(
                            "POST /api/v1/content/entries/{}/unpublish, or change the page",
                            row.entry_id
                        ),
                    ));
                }
            }
            for (kind, id) in body::stored_records(&row.body) {
                records.entry(kind).or_default().push((id, row));
            }
        }
        for ((_, _), same) in titles.iter().filter(|(_, same)| same.len() > 1) {
            for row in same {
                push(finding("title_duplicate", row, row.title.clone(), patch_fix(row)));
            }
        }
        // Bản ghi nhúng: một lần hỏi sổ đối tượng mỗi loại; loại không còn ai cung cấp cũng là không công khai.
        for (kind, uses) in records {
            let ids: Vec<String> = uses
                .iter()
                .map(|(id, _)| id.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let found = if self.resources.knows(&kind) {
                self.resources.resolve_many(tenant, &kind, &ids, None).await?
            } else {
                Default::default()
            };
            for (id, row) in uses {
                // Không có, hay có mà không còn công khai (sản phẩm ngừng bán, chương trình hết hạn).
                if !found.get(&id).is_some_and(|resource| resource.public) {
                    push(finding("record_not_public", row, format!("{kind}:{id}"), patch_fix(row)));
                }
            }
        }
        // Đường dẫn 404 nhiều lần trong 7 ngày → gợi ý chuyển hướng tới trang gần nhất.
        for item in self.not_found_findings(tenant, site, &rows, &redirects, now).await? {
            push(item);
        }
        Ok(by_kind.into_values().flatten().collect())
    }
}

/// Những gì cần soi trong một thân bài (`rich` hay `layout`).
#[derive(Default)]
struct Scan {
    images_without_alt: Vec<String>,
    links: Vec<String>,
    countdowns: Vec<String>,
}

impl Scan {
    fn walk(&mut self, value: &Value) {
        if layout::is_layout(value) {
            for (block, _, props) in layout::blocks_of(value) {
                match block {
                    "content.image" | "content.hero" => self.image(props),
                    "content.gallery" => {
                        for item in
                            props.get("items").and_then(Value::as_array).into_iter().flatten()
                        {
                            self.image(item);
                        }
                    }
                    "content.countdown" => {
                        if let Some(ends) = props.get("ends_at").and_then(Value::as_str) {
                            self.countdowns.push(ends.to_owned());
                        }
                    }
                    _ => {}
                }
                for key in ["link", "button_link", "policy_link"] {
                    if let Some(link) = props.get(key).and_then(Value::as_str) {
                        self.link(link);
                    }
                }
            }
            return;
        }
        let mut pending = vec![value];
        while let Some(node) = pending.pop() {
            if node.get("type").and_then(Value::as_str) == Some("image") {
                let alt = node.pointer("/attrs/alt").and_then(Value::as_str).unwrap_or_default();
                if alt.trim().is_empty() {
                    let id =
                        node.pointer("/attrs/mediaId").and_then(Value::as_str).unwrap_or_default();
                    self.images_without_alt.push(id.to_owned());
                }
            }
            for mark in node.get("marks").and_then(Value::as_array).into_iter().flatten() {
                if mark.get("type").and_then(Value::as_str) == Some("link")
                    && let Some(href) = mark.pointer("/attrs/href").and_then(Value::as_str)
                {
                    self.link(href);
                }
            }
            if let Some(children) = node.get("content").and_then(Value::as_array) {
                pending.extend(children.iter());
            }
        }
    }

    fn image(&mut self, props: &Value) {
        if let Some(id) = props.get("media_id").and_then(Value::as_str)
            && props.get("alt").and_then(Value::as_str).is_none_or(|alt| alt.trim().is_empty())
        {
            self.images_without_alt.push(id.to_owned());
        }
    }

    /// Chỉ link nội bộ (`/…`, không `//`) mới kiểm được ở đây.
    fn link(&mut self, href: &str) {
        if href.starts_with('/') && !href.starts_with("//") {
            self.links.push(href.to_owned());
        }
    }
}

/// `content.site_health`: website có phát hiện ở lần kiểm gần nhất, trong phạm vi `content.write`.
pub(crate) struct Health;

#[autoxide_kernel::async_trait]
impl WorkSource for Health {
    fn id(&self) -> &'static str {
        "content.site_health"
    }

    fn permission(&self) -> Permission {
        CONTENT_WRITE.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        Ok(reports(tenant, principal, 1000)
            .await?
            .iter()
            .map(|row| u64::try_from(row.findings_count).unwrap_or(0))
            .sum())
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        Ok(reports(tenant, principal, u64::from(limit))
            .await?
            .into_iter()
            .map(|row| {
                WorkItem::new(
                    row.org_id.to_string(),
                    Severity::Info,
                    "Fix {count} problems found on the website",
                    "content.entries",
                )
                .param("count", row.findings_count.to_string())
            })
            .collect())
    }
}

async fn reports(
    tenant: &TenantContext,
    principal: &Principal,
    limit: u64,
) -> Result<Vec<HealthReport>, Error> {
    let scope =
        principal.scope(&CONTENT_WRITE, HealthReport::ORG_ID, None::<Col<HealthReport, Uuid>>)?;
    tenant
        .db()
        .read()
        .find::<HealthReport>()
        .filter(scope)
        .filter(HealthReport::FINDINGS_COUNT.gt(0))
        .order_asc(HealthReport::ORG_ID)
        .limit(limit)
        .all()
        .await
}
