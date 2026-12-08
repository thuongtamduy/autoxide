//! Nguồn tìm xuyên phân hệ (bước 51 P3): bài viết và trang có tiêu đề, tóm tắt hay thân chứa từ
//! tìm (cột `search_key`, không dấu), trong phạm vi của `content.read` của người gọi. Hiểu bộ lọc
//! (P9): `status:`, `kind:`, `locale:` (bằng, có thể phủ định), `updated` / `created` (ngày
//! `YYYY-MM-DD` hay RFC 3339, so `>` `<` `>=` `<=` hay khoảng `a..b`).

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_kernel::unstable::find::{
    FinderSource, Found, SearchFilter, SearchOp, SearchQuery, SearchScope,
};

use crate::entries::Entry;
use crate::permissions::CONTENT_READ;

pub(crate) struct Entries;

#[autoxide_kernel::async_trait]
impl FinderSource for Entries {
    fn kind(&self) -> &'static str {
        "content.entry"
    }

    fn permission(&self) -> Permission {
        CONTENT_READ.permission()
    }

    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
        query: &str,
        limit: u16,
    ) -> Result<Vec<Found>, Error> {
        let query = SearchQuery::keywords(query);
        self.find_query(tenant, principal, target, &query, limit).await
    }

    fn scoped(&self) -> bool {
        true
    }

    fn fields(&self) -> &'static [&'static str] {
        &["status", "kind", "locale", "updated", "created"]
    }

    async fn find_query(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        query: &SearchQuery,
        limit: u16,
    ) -> Result<Vec<Found>, Error> {
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, Some(Entry::CREATED_BY))?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<Entry>().filter(scope);
        if !query.text.is_empty() {
            select = select.filter(
                Entry::SEARCH_KEY.contains(&autoxide_kernel::unstable::search::fold(&query.text)),
            );
        }
        match query.scope {
            SearchScope::Node(org) => select = select.filter(Entry::ORG_ID.eq(Some(org.as_uuid()))),
            SearchScope::Subtree(org) => {
                // Nút của nhánh đọc trước (cây nút của một khách nhỏ); cùng nghĩa với subquery trên bảng closure.
                let nodes = OrgTree::descendants(&read, tenant.id(), &[org]).await?;
                select = select
                    .filter(Entry::ORG_ID.is_in(nodes.iter().map(|node| Some(node.as_uuid()))));
            }
            _ => {}
        }
        for filter in &query.filters {
            if let Some(condition) = condition(filter) {
                select = select.filter(condition);
            }
        }
        let rows = select.order_desc(Entry::UPDATED_AT).limit(u64::from(limit)).all().await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                Found::new(row.id.to_string(), row.title, "content.entries")
                    .subtitle(format!("{} · {} · {}", row.kind, row.status, row.locale))
            })
            .collect())
    }
}

/// Điều kiện SQL của một bộ lọc; trường lạ hay giá trị sai thì `None` (bỏ qua).
fn condition(filter: &SearchFilter) -> Option<Cond<Entry>> {
    let text = |column: Col<Entry, String>| -> Option<Cond<Entry>> {
        match &filter.op {
            SearchOp::Eq(value) => Some(column.eq(value.to_lowercase())),
            _ => None,
        }
    };
    let time = |column: Col<Entry, Timestamp>| -> Option<Cond<Entry>> {
        let at = |value: &str| instant(value);
        Some(match &filter.op {
            SearchOp::Eq(value) => {
                let from = at(value)?;
                Cond::all().with(column.gte(from)).with(column.lt(from + Duration::from_hours(24)))
            }
            SearchOp::Gt(value) => column.gt(at(value)?),
            SearchOp::Ge(value) => column.gte(at(value)?),
            SearchOp::Lt(value) => column.lt(at(value)?),
            SearchOp::Le(value) => column.lte(at(value)?),
            SearchOp::Range(from, to) => {
                let mut both = Cond::all();
                if !from.is_empty() {
                    both = both.with(column.gte(at(from)?));
                }
                if !to.is_empty() {
                    both = both.with(column.lte(at(to)?));
                }
                both
            }
            // `SearchOp` is `#[non_exhaustive]`: an operator this build does not know matches nothing (a condition that
            // is always false), never "no filter".
            _ => Cond::any(),
        })
    };
    let condition = match filter.field.as_str() {
        "status" => text(Entry::STATUS)?,
        "kind" => text(Entry::KIND)?,
        "locale" => text(Entry::LOCALE)?,
        "updated" => time(Entry::UPDATED_AT)?,
        "created" => time(Entry::CREATED_AT)?,
        _ => return None,
    };
    Some(if filter.negated { !condition } else { condition })
}

/// `YYYY-MM-DD` (đầu ngày, UTC) hay RFC 3339.
fn instant(value: &str) -> Option<Timestamp> {
    Timestamp::parse_rfc3339(value)
        .ok()
        .or_else(|| Date::parse_from_str(value, "%Y-%m-%d").ok().map(Date::start_of_day_utc))
}

/// Mở bài viết / trang theo đường dẫn (bước 51 P9): mã là slug hay đường dẫn công khai
/// (`/blog/duong-den-da-lat`, phần cuối là slug), trong phạm vi `content.read` của người gọi.
pub(crate) struct BySlug;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::resolve::CodeResolver for BySlug {
    fn kind(&self) -> &'static str {
        "content.entry"
    }

    fn permission(&self) -> Permission {
        CONTENT_READ.permission()
    }

    async fn resolve(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
    ) -> Result<Option<Found>, Error> {
        let slug = code.trim_end_matches('/').rsplit('/').next().unwrap_or(code).to_lowercase();
        if slug.is_empty() {
            return Ok(None);
        }
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, Some(Entry::CREATED_BY))?;
        let row = tenant
            .db()
            .read()
            .find::<Entry>()
            .filter(scope)
            .filter(Entry::SLUG.eq(slug))
            .order_desc(Entry::UPDATED_AT)
            .one()
            .await?;
        Ok(row.map(|row| {
            Found::new(row.id.to_string(), row.title, "content.entries")
                .subtitle(format!("{} · {} · {}", row.kind, row.status, row.locale))
        }))
    }
}
