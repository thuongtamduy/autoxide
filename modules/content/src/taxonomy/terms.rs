//! Danh mục (cây, `category`) và thẻ (phẳng, `tag`) — có hiệu lực ngay, không qua nháp.
//! Tên, slug, mô tả theo từng ngôn ngữ (`content_term_translations`); thiếu bản dịch
//! thì hiển thị bằng ngôn ngữ mặc định và ghi rõ ngôn ngữ thật đã trả.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, TenantTx, count};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::Site;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::entry_term::EntryTermRow;
use crate::entity::term::TermRow;
use crate::entity::term_translation::TermTranslationRow;

use crate::events::{self, AuthorLinks, EntryLinksChange, TermLinks, TermName, TermSnapshot};
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::publishing::Published;
use crate::service::{ContentService, check_length, invalid, now};

pub(crate) type Term = TermRow;
pub(crate) type TermText = TermTranslationRow;

const NAME_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 5000;
/// Số term tối đa của một mục.
const MAX_PER_ENTRY: usize = 50;

/// What a term groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Taxonomy {
    /// Categories nest (a parent is allowed).
    Category,
    /// Tags are flat.
    Tag,
}

impl Taxonomy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Taxonomy::Category => "category",
            Taxonomy::Tag => "tag",
        }
    }
}

/// Một term như hiển thị cùng mục: tên và slug theo ngôn ngữ của mục (thiếu thì ngôn ngữ mặc
/// định — `locale` nói ngôn ngữ thật đã trả).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermRef {
    pub id: Uuid,
    pub taxonomy: String,
    pub name: String,
    pub slug: String,
    pub locale: String,
}

/// Một term kèm mọi bản dịch tên của nó.
#[derive(Debug, Clone)]
pub(crate) struct TermWithTexts {
    pub term: Term,
    pub texts: Vec<TermText>,
}

/// Thay đổi tên / mô tả của term trong một ngôn ngữ, và cha (danh mục).
#[derive(Debug, Clone, Default)]
pub(crate) struct TermInput {
    pub locale: Option<String>,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    /// `Some(None)`: về gốc.
    pub parent_id: Option<Option<Uuid>>,
}

/// Điều kiện "bản công khai mang term `term_id`" (lớp `db`; subquery từ cùng handle với câu đọc).
pub(crate) fn published_has_term(
    read: &impl Handle<Access = InTenant>,
    term_id: Uuid,
) -> Cond<Published> {
    Published::ENTRY_ID
        .in_sub(read.sub(EntryTermRow::ENTRY_ID).filter(EntryTermRow::TERM_ID.eq(term_id)))
}

/// ID term của từng mục trong `ids`, theo thứ tự gắn.
pub(crate) async fn term_ids_of(
    connection: &impl Handle<Access = InTenant>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
    let mut found: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if ids.is_empty() {
        return Ok(found);
    }
    let links = connection
        .find::<EntryTermRow>()
        .filter(EntryTermRow::ENTRY_ID.is_in(ids.iter().copied()))
        .order_asc(EntryTermRow::SORT_ORDER)
        .all()
        .await?;
    for link in links {
        found.entry(link.entry_id).or_default().push(link.term_id);
    }
    Ok(found)
}

impl ContentService {
    /// ID term của từng mục trong `ids`, theo thứ tự gắn (để API trả mục kèm term).
    pub(crate) async fn term_ids(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Uuid>>, Error> {
        term_ids_of(&tenant.db().read(), ids).await
    }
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
    pub(crate) async fn list_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        taxonomy: Option<Taxonomy>,
        search: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<TermWithTexts>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        let read = tenant.db().read();
        let mut select = read.find::<Term>();
        if let Some(taxonomy) = taxonomy {
            select = select.filter(Term::TAXONOMY.eq(taxonomy.as_str().to_owned()));
        }
        if let Some(search) = search.map(str::trim).filter(|search| !search.is_empty()) {
            // Tên nằm ở bảng bản dịch, không có cột tìm dạng bỏ dấu: so trong bộ nhớ bằng
            // `search::fold` (cùng cách tìm bài) — danh mục và thẻ của một khách không nhiều.
            let wanted = autoxide_kernel::unstable::search::fold(search);
            let names: Vec<(Uuid, String)> =
                read.find::<TermText>().select((TermText::TERM_ID, TermText::NAME)).all().await?;
            let mut ids: Vec<Uuid> = names
                .into_iter()
                .filter(|(_, name)| autoxide_kernel::unstable::search::fold(name).contains(&wanted))
                .map(|(id, _)| id)
                .collect();
            ids.sort_unstable();
            ids.dedup();
            select = select.filter(Term::ID.is_in(ids));
        }
        let page = select.page(Term::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|term| term.id).collect();
        let mut texts = self.texts_of(tenant, &ids).await?;
        Ok(page
            .map(|term| TermWithTexts { texts: texts.remove(&term.id).unwrap_or_default(), term }))
    }

    /// Số bài (mọi trạng thái) gắn với từng term trong `ids` — một câu cho cả trang.
    pub(crate) async fn term_entry_counts(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, u64>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, i64)> = tenant
            .db()
            .read()
            .find::<EntryTermRow>()
            .filter(EntryTermRow::TERM_ID.is_in(ids.iter().copied()))
            .select((EntryTermRow::TERM_ID, count::<EntryTermRow>()))
            .group_by(EntryTermRow::TERM_ID)
            .all()
            .await?;
        Ok(rows.into_iter().map(|(id, count)| (id, u64::try_from(count).unwrap_or(0))).collect())
    }

    pub(crate) async fn get_term(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<TermWithTexts, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        self.term_with_texts(tenant, id).await
    }

    /// Tạo term với tên trong một ngôn ngữ. Cần `content.manage`.
    pub(crate) async fn create_term(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        taxonomy: Taxonomy,
        input: TermInput,
    ) -> Result<TermWithTexts, Error> {
        principal.require(&CONTENT_MANAGE)?;
        let mut problems = Vec::new();
        let locale = self.check_locale(
            &self.languages(tenant).await?,
            input.locale.as_deref(),
            "locale",
            &mut problems,
        );
        if input.name.as_deref().is_none_or(|name| name.trim().is_empty()) {
            problems.push(
                FieldError::new("name", "required", "must be 1 to {name_max} characters")
                    .with_param("name_max", NAME_MAX),
            );
        }
        let parent = input.parent_id.flatten();
        self.check_term_parent(&tenant.db().read(), taxonomy, None, parent, &mut problems).await?;
        let id = Uuid::now_v7();
        let text = Self::term_text(tenant, id, taxonomy, &locale, None, &input, &mut problems)?;
        if !problems.is_empty() {
            return Err(invalid(problems));
        }
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        self.recheck_term_parent(tenant, &transaction, taxonomy, None, parent).await?;
        let row = Term {
            id,
            tenant_id: tenant.id().into(),
            taxonomy: taxonomy.as_str().to_owned(),
            parent_id: parent,
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        transaction
            .insert(text.clone())
            .exec()
            .await
            .map_err(|error| slug_conflict(error, &input))?;
        let change = Change::created(term_summary(&row, std::slice::from_ref(&text)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("term", id),
                &events::TermChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(TermWithTexts { term: row, texts: vec![text] })
    }

    /// Đổi tên / mô tả trong một ngôn ngữ (thêm nếu chưa có) và cha. Cần `content.manage`.
    pub(crate) async fn update_term(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: TermInput,
        expected: Option<Timestamp>,
    ) -> Result<TermWithTexts, Error> {
        principal.require(&CONTENT_MANAGE)?;
        let before = self.term_with_texts(tenant, id).await?;
        let taxonomy =
            if before.term.taxonomy == "category" { Taxonomy::Category } else { Taxonomy::Tag };
        let mut problems = Vec::new();
        if let Some(parent) = input.parent_id {
            self.check_term_parent(&tenant.db().read(), taxonomy, Some(id), parent, &mut problems)
                .await?;
        }
        let text = match &input.locale {
            None if input.name.is_some() || input.slug.is_some() || input.description.is_some() => {
                problems.push(FieldError::new(
                    "locale",
                    "required",
                    "say which language the name is in",
                ));
                None
            }
            None => None,
            Some(raw) => {
                let locale = self.check_locale(
                    &self.languages(tenant).await?,
                    Some(raw),
                    "locale",
                    &mut problems,
                );
                let existing = before.texts.iter().find(|text| text.locale == locale).cloned();
                if existing.is_none()
                    && input.name.as_deref().is_none_or(|name| name.trim().is_empty())
                {
                    problems.push(FieldError::new(
                        "name",
                        "required",
                        "a new language needs a name",
                    ));
                }
                Some(Self::term_text(
                    tenant,
                    id,
                    taxonomy,
                    &locale,
                    existing,
                    &input,
                    &mut problems,
                )?)
            }
        };
        if !problems.is_empty() {
            return Err(invalid(problems));
        }
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        if let Some(parent) = input.parent_id {
            self.recheck_term_parent(tenant, &transaction, taxonomy, Some(id), parent).await?;
        }
        let mut update = transaction.update::<Term>().set(Term::UPDATED_AT, now);
        if let Some(parent) = input.parent_id {
            update = update.set(Term::PARENT_ID, parent);
        }
        let after = update
            .filter(Term::ID.eq(id))
            .filter(Term::UPDATED_AT.eq(expected.unwrap_or(before.term.updated_at)))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(autoxide_kernel::version::changed)?;
        if let Some(text) = text {
            transaction
                .delete::<TermText>()
                .filter(TermText::TERM_ID.eq(id))
                .filter(TermText::LOCALE.eq(text.locale.clone()))
                .exec()
                .await?;
            transaction.insert(text).exec().await.map_err(|error| slug_conflict(error, &input))?;
        }
        let texts = transaction.find::<TermText>().filter(TermText::TERM_ID.eq(id)).all().await?;
        let change = Change::updated(
            term_summary(&before.term, &before.texts),
            term_summary(&after, &texts),
        );
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("term", id),
                &events::TermChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(TermWithTexts { term: after, texts })
    }

    /// Xoá term (gỡ khỏi mọi mục). Danh mục còn danh mục con thì không được. Cần `content.manage`.
    pub(crate) async fn delete_term(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&CONTENT_MANAGE)?;
        let before = self.term_with_texts(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Cùng khoá với tạo / đổi cha của danh mục: không tạo được danh mục con dưới một danh
        // mục đang bị xoá.
        lock_categories(&transaction, tenant).await?;
        let deleted = transaction.delete::<Term>().filter(Term::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(term_not_found(id));
        }
        let children =
            transaction.find::<Term>().filter(Term::PARENT_ID.eq(Some(id))).count().await?;
        if children > 0 {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "content.term_has_children",
                "The category still has {count} subcategories.",
            )
            .with_param("count", children));
        }
        transaction.delete::<TermText>().filter(TermText::TERM_ID.eq(id)).exec().await?;
        transaction.delete::<EntryTermRow>().filter(EntryTermRow::TERM_ID.eq(id)).exec().await?;
        let change = Change::deleted(term_summary(&before.term, &before.texts));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("term", id),
                &events::TermChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Thay bộ term của mục `entry_id` (theo thứ tự; term đầu là chính). Có hiệu lực ngay, cả
    /// với bản công khai. Cần `content.write` (hay `content.write_own` trên mục của mình; không
    /// cần `content.read`, như mọi thao tác sửa mục), và quyền đăng khi mục đang công
    /// khai.
    pub(crate) async fn set_entry_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        term_ids: Vec<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        crate::permissions::require_create(principal)?;
        let entry = self.load_checked(tenant, entry_id, None).await?;
        crate::permissions::require_org(principal, tenant, &entry, crate::permissions::Need::Write)
            .await?;
        crate::permissions::require_write(principal, &entry)?;
        let mut ids: Vec<Uuid> = Vec::new();
        for id in term_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.len() > MAX_PER_ENTRY {
            return Err(invalid(vec![
                FieldError::new("term_ids", "length", "at most {max_per_entry} terms")
                    .with_param("max_per_entry", MAX_PER_ENTRY),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục trước khi xoá rồi chèn lại liên kết: hai lệnh gắn cùng lúc chạy lần lượt
        // (không vấp unique thành lỗi 500 trên Postgres), và lệnh xoá mục chạy cùng lúc không để
        // lại liên kết mồ côi. Trạng thái (cần quyền đăng không) đọc lại sau khi khoá.
        let entry = crate::entries::lock_entry(&transaction, entry.id).await?;
        // Kiểm lại luật ghi trong transaction (khoá nút, bản mới nhất; kiểm trên kết nối đọc có thể trễ).
        crate::permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &entry,
            crate::permissions::Need::Write,
        )
        .await?;
        if crate::entries::Status::of(&entry) == crate::entries::Status::Published {
            // Gắn có hiệu lực ngay cả trên bản công khai: như mọi thay đổi người đọc thấy, mục
            // đang công khai thì cần quyền đăng.
            crate::permissions::require_publish(principal, &entry)?;
            crate::permissions::require_write_in(
                principal,
                &transaction,
                tenant,
                &entry,
                crate::permissions::Need::Publish,
            )
            .await?;
        }
        let known = transaction.find::<Term>().filter(Term::ID.is_in(ids.clone())).count().await?;
        if usize::try_from(known).ok() != Some(ids.len()) {
            return Err(invalid(vec![FieldError::new(
                "term_ids",
                "not_found",
                "every id must be an existing category or tag",
            )]));
        }
        let before =
            term_ids_of(&transaction, &[entry_id]).await?.remove(&entry_id).unwrap_or_default();
        transaction
            .delete::<EntryTermRow>()
            .filter(EntryTermRow::ENTRY_ID.eq(entry_id))
            .exec()
            .await?;
        let links = ids.iter().enumerate().map(|(order, term_id)| EntryTermRow {
            tenant_id: tenant.id().into(),
            entry_id,
            term_id: *term_id,
            sort_order: i32::try_from(order).unwrap_or(i32::MAX),
        });
        transaction.insert_many(links).exec().await?;
        self.record_link_change(
            tenant,
            &transaction,
            principal,
            &entry,
            LinkChange { field: LinkField::Terms, before, after: ids.clone() },
        )
        .await?;
        transaction.commit().await?;
        Ok(ids)
    }

    /// Event "mục đổi" khi term / tác giả đổi; mục đang công khai thì kèm dữ liệu làm mới cache.
    pub(crate) async fn record_link_change(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        principal: &Principal,
        entry: &crate::entries::Entry,
        link: LinkChange,
    ) -> Result<(), Error> {
        let LinkChange { field, before, after } = link;
        let path =
            crate::publishing::paths::paths(transaction, &[entry.id]).await?.remove(&entry.id);
        let published = path
            .as_deref()
            .map(|path| crate::publishing::published_payload(entry, Some(path), &[]));
        let org_id = entry.org_id;
        let event = match field {
            LinkField::Terms => events::EntryUpdated::Terms(Box::new(EntryLinksChange {
                before: TermLinks { org_id, term_ids: before },
                after: TermLinks { org_id, term_ids: after },
                published,
            })),
            LinkField::Authors => events::EntryUpdated::Authors(Box::new(EntryLinksChange {
                before: AuthorLinks { org_id, author_ids: before },
                after: AuthorLinks { org_id, author_ids: after },
                published,
            })),
        };
        self.outbox
            .record(
                transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(entry.id),
                &event,
            )
            .await?;
        Ok(())
    }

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

    async fn term_with_texts(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<TermWithTexts, Error> {
        let term = tenant
            .db()
            .read()
            .find::<Term>()
            .filter(Term::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| term_not_found(id))?;
        let texts = self.texts_of(tenant, &[id]).await?.remove(&id).unwrap_or_default();
        Ok(TermWithTexts { term, texts })
    }

    async fn texts_of(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<TermText>>, Error> {
        let mut found: HashMap<Uuid, Vec<TermText>> = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        for text in tenant
            .db()
            .read()
            .find::<TermText>()
            .filter(TermText::TERM_ID.is_in(ids.iter().copied()))
            .order_asc(TermText::LOCALE)
            .all()
            .await?
        {
            found.entry(text.term_id).or_default().push(text);
        }
        Ok(found)
    }

    /// Kiểm lại cha của danh mục TRONG transaction ghi, sau khi khoá cây danh mục: hai lệnh
    /// đổi cha chéo nhau (A vào B, B vào A) không thể cùng qua bước kiểm vòng lặp, và cha không
    /// thể vừa bị xoá. Lần kiểm trước transaction chỉ để gom lỗi báo một lần.
    async fn recheck_term_parent(
        &self,
        tenant: &TenantContext,
        transaction: &autoxide_kernel::db::TenantTx,
        taxonomy: Taxonomy,
        id: Option<Uuid>,
        parent: Option<Uuid>,
    ) -> Result<(), Error> {
        if parent.is_none() {
            return Ok(());
        }
        lock_categories(transaction, tenant).await?;
        let mut problems = Vec::new();
        self.check_term_parent(transaction, taxonomy, id, parent, &mut problems).await?;
        if problems.is_empty() { Ok(()) } else { Err(invalid(problems)) }
    }

    /// Cha của danh mục: là danh mục, có thật, không tạo vòng. Thẻ không có cha.
    async fn check_term_parent(
        &self,
        connection: &impl Handle<Access = InTenant>,
        taxonomy: Taxonomy,
        id: Option<Uuid>,
        parent: Option<Uuid>,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        let Some(parent) = parent else { return Ok(()) };
        if taxonomy == Taxonomy::Tag {
            problems.push(FieldError::new(
                "parent_id",
                "not_allowed",
                "tags are flat; only categories have a parent",
            ));
            return Ok(());
        }
        let mut current = Some(parent);
        for _ in 0..100 {
            let Some(here) = current else { return Ok(()) };
            if Some(here) == id {
                problems.push(FieldError::new(
                    "parent_id",
                    "term_cycle",
                    "a category cannot go under itself or a subcategory",
                ));
                return Ok(());
            }
            match connection.find::<Term>().filter(Term::ID.eq(here)).one().await? {
                Some(row) if row.taxonomy == "category" => current = row.parent_id,
                _ => {
                    problems.push(FieldError::new(
                        "parent_id",
                        "not_found",
                        "no category has this id",
                    ));
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Dòng tên của term trong `locale`, từ `existing` (nếu có) cộng `input`; kiểm mọi trường.
    fn term_text(
        tenant: &TenantContext,
        id: Uuid,
        taxonomy: Taxonomy,
        locale: &str,
        existing: Option<TermText>,
        input: &TermInput,
        problems: &mut Vec<FieldError>,
    ) -> Result<TermText, Error> {
        let mut text = existing.unwrap_or_else(|| TermText {
            tenant_id: tenant.id().into(),
            term_id: id,
            locale: locale.to_owned(),
            taxonomy: taxonomy.as_str().to_owned(),
            name: String::new(),
            slug: String::new(),
            description: String::new(),
            meta_title: String::new(),
            meta_description: String::new(),
        });
        check_length("name", input.name.as_deref(), NAME_MAX, problems);
        check_length("description", input.description.as_deref(), DESCRIPTION_MAX, problems);
        check_length("meta_title", input.meta_title.as_deref(), 300, problems);
        check_length("meta_description", input.meta_description.as_deref(), 1000, problems);
        if let Some(name) = &input.name {
            text.name = name.trim().to_owned();
        }
        for (target, value) in [
            (&mut text.description, &input.description),
            (&mut text.meta_title, &input.meta_title),
            (&mut text.meta_description, &input.meta_description),
        ] {
            if let Some(value) = value {
                *target = value.trim().to_owned();
            }
        }
        match input.slug.as_deref().map(str::trim) {
            Some(slug) if !slug.is_empty() => {
                if !autoxide_kernel::unstable::slug::is_valid(slug) {
                    problems.push(FieldError::new(
                        "slug",
                        "invalid",
                        "must be lower-case letters and digits joined by `-`",
                    ));
                }
                text.slug = slug.to_owned();
            }
            _ if text.slug.is_empty() => {
                text.slug = autoxide_kernel::unstable::slug::from_title(&text.name, id)
            }
            _ => {}
        }
        Ok(text)
    }
}

fn term_summary(term: &Term, texts: &[TermText]) -> TermSnapshot {
    TermSnapshot {
        taxonomy: term.taxonomy.clone(),
        parent_id: term.parent_id,
        names: texts
            .iter()
            .map(|text| TermName {
                locale: text.locale.clone(),
                name: text.name.clone(),
                slug: text.slug.clone(),
            })
            .collect(),
    }
}

fn slug_conflict(error: Error, input: &TermInput) -> Error {
    if autoxide_kernel::db::is_unique_violation(&error) {
        Error::conflict(
            "content.slug_taken",
            "Another category or tag already uses this slug in this language.",
        )
        .with_param("slug", input.slug.clone().unwrap_or_default())
    } else {
        error
    }
}

pub(crate) fn term_not_found(id: Uuid) -> Error {
    Error::not_found("content.term_not_found", "No category or tag has the id `{id}`.")
        .with_param("id", id)
}

/// Danh sách liên kết của một mục đổi (term hay tác giả): loại liên kết, trước, sau.
pub(crate) struct LinkChange {
    pub field: LinkField,
    pub before: Vec<Uuid>,
    pub after: Vec<Uuid>,
}

/// Loại liên kết của mục: quyết định khoá trong payload (`term_ids` hay `author_ids`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum LinkField {
    Terms,
    Authors,
}

/// Khoá chung cho cây danh mục (mọi ngôn ngữ dùng một cây): dùng lại bảng khoá cây trang với
/// một khoá không thể trùng mã ngôn ngữ BCP 47.
async fn lock_categories(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    crate::publishing::paths::lock_tree(transaction, tenant, "#categories").await
}
