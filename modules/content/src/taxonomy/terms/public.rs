//! Đọc công khai của danh mục / thẻ: term của bản công khai, danh sách term có bài đã đăng, term theo slug.

use std::collections::HashMap;

use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::Site;
use uuid::Uuid;

use super::{Taxonomy, Term, TermRef, TermText, TermWithTexts, term_ids_of};
use crate::entity::entry_term::EntryTermRow;
use crate::publishing::Published;
use crate::service::ContentService;

/// Điều kiện "bản công khai mang term `term_id`" (lớp `db`; subquery từ cùng handle với câu đọc).
pub(crate) fn published_has_term(
    read: &impl Handle<Access = InTenant>,
    term_id: Uuid,
) -> Cond<Published> {
    Published::ENTRY_ID
        .in_sub(read.sub(EntryTermRow::ENTRY_ID).filter(EntryTermRow::TERM_ID.eq(term_id)))
}

/// Term của từng bản công khai trong `rows` (theo thứ tự gắn), tên theo ngôn ngữ của mục.
pub(crate) async fn terms_of(
    connection: &impl Handle<Access = InTenant>,
    ids: &[Uuid],
    default_locale: &str,
    rows: &[Published],
) -> Result<HashMap<Uuid, Vec<TermRef>>, Error> {
    let links = term_ids_of(connection, ids).await?;
    let term_ids: Vec<Uuid> = links.values().flatten().copied().collect();
    if term_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let texts =
        connection.find::<TermText>().filter(TermText::TERM_ID.is_in(term_ids)).all().await?;
    let mut found = HashMap::new();
    for row in rows {
        let refs = links
            .get(&row.entry_id)
            .into_iter()
            .flatten()
            .filter_map(|id| pick(&texts, *id, &row.locale, default_locale))
            .collect();
        found.insert(row.entry_id, refs);
    }
    Ok(found)
}

/// Bản dịch tên của term `id` trong `locale`, hay ngôn ngữ mặc định, hay bất kỳ.
fn pick(texts: &[TermText], id: Uuid, locale: &str, default_locale: &str) -> Option<TermRef> {
    let mine: Vec<&TermText> = texts.iter().filter(|text| text.term_id == id).collect();
    let chosen = mine
        .iter()
        .find(|text| text.locale == locale)
        .or_else(|| mine.iter().find(|text| text.locale == default_locale))
        .or_else(|| mine.first())?;
    Some(TermRef {
        id,
        taxonomy: chosen.taxonomy.clone(),
        name: chosen.name.clone(),
        slug: chosen.slug.clone(),
        locale: chosen.locale.clone(),
    })
}

impl ContentService {
    /// Danh mục / thẻ đang có ít nhất một bài đã đăng ở `locale`, mỗi cái kèm số bài đó (cho
    /// trang blog công khai). Một trang theo ID; số bài đếm bằng một câu `GROUP BY` cho cả trang.
    pub(crate) async fn public_terms(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        taxonomy: Option<Taxonomy>,
        page: &PageRequest,
    ) -> Result<Page<(TermRef, u64)>, Error> {
        let mut problems = Vec::new();
        let languages = self.languages(tenant).await?;
        let locale = self.check_locale(&languages, Some(locale), "locale", &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Chỉ bài người đọc thấy được (PT-11): không bị ẩn, hiện trên website này — thuật ngữ chỉ gắn
        // với bài bị ẩn hay bài của website khác không lộ ra.
        let db = tenant.db();
        let read = db.read();
        let lineage = site.lineage_ids();
        let on_site = crate::publishing::reading::on_site(&read, &lineage, Some(&locale)).await?;
        let posts = || {
            read.sub(Published::ENTRY_ID)
                .filter(Published::KIND.eq("post".to_owned()))
                .filter(Published::LOCALE.eq(locale.clone()))
                .filter(Published::RESTRICTED_AT.is_null())
                .filter(on_site.clone())
        };
        let used = read.sub(EntryTermRow::TERM_ID).filter(EntryTermRow::ENTRY_ID.in_sub(posts()));
        let mut select = read.find::<Term>().filter(Term::ID.in_sub(used));
        if let Some(taxonomy) = taxonomy {
            select = select.filter(Term::TAXONOMY.eq(taxonomy.as_str().to_owned()));
        }
        let found = select.page(Term::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|term| term.id).collect();
        let counts: HashMap<Uuid, i64> = if ids.is_empty() {
            HashMap::new()
        } else {
            read.find::<EntryTermRow>()
                .filter(EntryTermRow::TERM_ID.is_in(ids.iter().copied()))
                .filter(EntryTermRow::ENTRY_ID.in_sub(posts()))
                .select((EntryTermRow::TERM_ID, count::<EntryTermRow>()))
                .group_by(EntryTermRow::TERM_ID)
                .all()
                .await?
                .into_iter()
                .collect()
        };
        let texts: Vec<TermText> =
            self.texts_of(tenant, &ids).await?.into_values().flatten().collect();
        let Page { data, pagination } = found;
        let mut shown = Vec::with_capacity(data.len());
        for term in data {
            let named = pick(&texts, term.id, &locale, &languages.default)
                .ok_or_else(|| Error::internal("a term without names"))?;
            let count = counts.get(&term.id).copied().unwrap_or(0);
            shown.push((named, u64::try_from(count).unwrap_or(0)));
        }
        Ok(Page { data: shown, pagination })
    }

    /// Term công khai theo slug trong `locale` (thiếu bản dịch thì tìm ở ngôn ngữ mặc định).
    pub(crate) async fn term_by_slug(
        &self,
        tenant: &TenantContext,
        site: &Site,
        taxonomy: Taxonomy,
        locale: &str,
        slug: &str,
    ) -> Result<(TermWithTexts, TermRef), Error> {
        let mut problems = Vec::new();
        let languages = self.languages(tenant).await?;
        let locale = self.check_locale(&languages, Some(locale), "locale", &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let db = tenant.db();
        let read = db.read();
        let mut found = None;
        for language in [locale.as_str(), languages.default.as_str()] {
            found = read
                .find::<TermText>()
                .filter(TermText::TAXONOMY.eq(taxonomy.as_str().to_owned()))
                .filter(TermText::LOCALE.eq(language.to_owned()))
                .filter(TermText::SLUG.eq(slug.to_owned()))
                .one()
                .await?;
            if found.is_some() {
                break;
            }
        }
        let not_found = || {
            Error::not_found("content.term_not_found", "No category or tag has the slug `{slug}`.")
                .with_param("slug", slug)
        };
        let text = found.ok_or_else(not_found)?;
        // Như danh sách (PT-11): thuật ngữ chưa gắn với bài nào người đọc thấy được trên website này thì như không có —
        // không lộ tên, mô tả của thuật ngữ đang soạn.
        let on_site = crate::publishing::reading::on_site(&read, &site.lineage_ids(), None).await?;
        let shown_post = read
            .find::<Published>()
            .filter(Published::RESTRICTED_AT.is_null())
            .filter(on_site)
            .filter(published_has_term(&read, text.term_id))
            .exists()
            .await?;
        if !shown_post {
            return Err(not_found());
        }
        let full = self.term_with_texts(tenant, text.term_id).await?;
        let shown = pick(&full.texts, text.term_id, &locale, &languages.default)
            .ok_or_else(|| Error::internal("a term without names"))?;
        Ok((full, shown))
    }
}
