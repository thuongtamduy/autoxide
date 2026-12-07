//! [`DatabaseSearch`]: the default search engine, with the index inside the tenant's own database (step 40 P7).
//!
//! - `kernel_search_docs`: one row per document, keyed `(tenant_id, kind, id)`. Four search key columns like
//!   the module search box: `primary_*` is the highest-weight field (the "title"), `*_key` is every
//!   weighted field; `*_exact` / `exact_key` use the [`exact_key`](crate::search::exact_key) form (exact
//!   diacritics), `*_fold` / `fold_key` use the [`fold`](crate::search::fold) form (no diacritics).
//! - `kernel_search_filters`: one row per `(document, filter)`, indexed `(tenant_id, kind, name, value)`;
//!   any filter a module declares is an indexed column, with no per-module schema change.
//!
//! Four-tier ranking (`Find::page_tiers`): title with exact diacritics, content with exact diacritics, title
//! without diacritics, content without diacritics; within each tier by ID. "Contains" is `LIKE` as in every
//! search box, so both databases return the same rows; a trigram index on `fold_key`
//! ([`text_index`](super::text_index): FTS5 on SQLite, `pg_trgm` on Postgres) narrows the rows the `LIKE`
//! checks, for text of three characters or more.

use crate::time::Timestamp;
use std::collections::BTreeMap;
use uuid::Uuid;

use super::backend::{SearchBackend, SearchDoc, SearchHit, SearchHits, SearchKind, SearchRequest};
use super::index::Kinds;
use super::text_index::{TextColumn, text_index};
use crate::db::{Cond, Queries as _, TenantKey, TenantTx};
use crate::error::Error;
use crate::migration::prelude::*;
use crate::migration::{Index, Plan, Table};
use crate::pagination::Page;
use crate::tenancy::{OrgId, OrgTree, TenantContext};

/// One searchable document of a tenant (`kernel_search_docs`, keyed `(tenant_id, kind, id)`).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_search_docs", scope = tenant)]
pub(crate) struct DocRow {
    pub tenant_id: TenantKey,
    pub kind: String,
    pub id: Uuid,
    pub org_id: Uuid,
    pub locale: String,
    pub primary_exact: String,
    pub primary_fold: String,
    pub exact_key: String,
    pub fold_key: String,
    /// JSON: the source fields (name → value), returned in the result.
    pub fields: String,
    pub updated_at: Timestamp,
}

/// One filter value of a document (`kernel_search_filters`, keyed `(tenant_id, kind, doc_id, name)`).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_search_filters", scope = tenant)]
pub(crate) struct FilterRow {
    pub tenant_id: TenantKey,
    pub kind: String,
    pub doc_id: Uuid,
    pub name: String,
    pub value: String,
}

/// The full-text column with a "contains" index ([`AddSearchTextIndex`]). Only the folded one: a match with
/// exact diacritics is also a folded match, and `pg_trgm` splits words at letters with diacritics under a
/// non-UTF-8-aware `LC_CTYPE`, which makes an index of `exact_key` nearly useless (measured: 58% of rows).
const FOLD_TEXT: TextColumn =
    TextColumn { table: "kernel_search_docs", column: "fold_key", order: "id" };

/// Every text column the kernel builds a "contains" index for ([`super::index_source_table`]).
pub(crate) const TEXT_INDEXES: [TextColumn; 1] = [FOLD_TEXT];

/// Longest filter value (the column is indexed).
const MAX_FILTER_VALUE: usize = 200;

/// Longest locale of a document (the column is `varchar(16)`).
const MAX_LOCALE: usize = 16;

/// Search engine in the database (default, `AUTOXIDE_SEARCH_BACKEND=database`).
#[derive(Clone)]
pub struct DatabaseSearch {
    kinds: Kinds,
}

impl DatabaseSearch {
    pub(crate) fn new(kinds: Kinds) -> Self {
        DatabaseSearch { kinds }
    }
}

/// Filter value as a string: strings stay as is, numbers / bools follow JSON.
pub(crate) fn filter_value(value: &serde_json::Value) -> Option<String> {
    let text = match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        _ => return None,
    };
    Some(text.chars().take(MAX_FILTER_VALUE).collect())
}

// Xoá tài liệu `ids` (hay mọi tài liệu) của loại `kind`, kèm giá trị lọc, trong transaction của khách.
async fn delete_docs(tx: &TenantTx, kind: &str, ids: Option<&[Uuid]>) -> Result<(), Error> {
    let mut docs = tx.delete::<DocRow>().filter(DocRow::KIND.eq(kind.to_owned()));
    let mut filters = tx.delete::<FilterRow>().filter(FilterRow::KIND.eq(kind.to_owned()));
    if let Some(ids) = ids {
        docs = docs.filter(DocRow::ID.is_in(ids.iter().copied()));
        filters = filters.filter(FilterRow::DOC_ID.is_in(ids.iter().copied()));
    }
    filters.exec().await?;
    docs.exec().await?;
    Ok(())
}

#[async_trait::async_trait]
impl SearchBackend for DatabaseSearch {
    async fn index(&self, tenant: &TenantContext, docs: &[SearchDoc]) -> Result<(), Error> {
        if docs.is_empty() {
            return Ok(());
        }
        let now = Timestamp::now();
        let key = TenantKey::new(tenant.id());
        // Hai tài liệu cùng `(kind, id)` trong một lần gọi (nguồn trả trùng dòng): giữ bản sau. Không khử thì
        // `insert_many` vi phạm khoá chính và cả lô không bao giờ vào chỉ mục.
        let mut latest: BTreeMap<(&str, Uuid), &SearchDoc> = BTreeMap::new();
        for item in docs {
            latest.insert((item.kind.as_str(), item.id), item);
        }
        let mut rows = Vec::new();
        let mut filters = Vec::new();
        for item in latest.values().copied() {
            let kind = self.kinds.kind(&item.kind)?;
            // Cột `locale` là `varchar(16)`: Postgres từ chối giá trị dài hơn còn SQLite thì lưu — báo cùng một lỗi
            // trên cả hai.
            if item.locale.chars().count() > MAX_LOCALE {
                return Err(Error::internal(format!(
                    "search document `{}` of `{}`: locale `{}` is longer than {MAX_LOCALE} characters",
                    item.id, item.kind, item.locale
                )));
            }
            let ranked = kind.ranked_fields();
            let values: Vec<&str> = ranked
                .iter()
                .filter_map(|name| item.fields.get(*name).map(String::as_str))
                .collect();
            let primary = ranked.first().and_then(|name| item.fields.get(*name)).cloned();
            let primary = primary.unwrap_or_default();
            let all = values.join("\n");
            rows.push(DocRow {
                tenant_id: key,
                kind: item.kind.clone(),
                id: item.id,
                org_id: item.org_id.as_uuid(),
                locale: item.locale.clone(),
                primary_exact: crate::search::exact_key(&primary),
                primary_fold: crate::search::fold(&primary),
                exact_key: crate::search::exact_key(&all),
                fold_key: crate::search::fold(&all),
                fields: serde_json::to_string(&item.fields).map_err(Error::internal)?,
                updated_at: now,
            });
            for name in &kind.filters {
                let Some(value) = item.filters.get(*name).and_then(filter_value) else {
                    continue;
                };
                filters.push(FilterRow {
                    tenant_id: key,
                    kind: item.kind.clone(),
                    doc_id: item.id,
                    name: (*name).to_owned(),
                    value,
                });
            }
        }
        // Thay hẳn tài liệu cũ: gọi lại (job chạy lại) cho cùng kết quả.
        let tx = tenant.db().begin_write().await?;
        let mut by_kind: BTreeMap<&str, Vec<Uuid>> = BTreeMap::new();
        for (kind, id) in latest.keys() {
            by_kind.entry(kind).or_default().push(*id);
        }
        for (kind, ids) in &by_kind {
            delete_docs(&tx, kind, Some(ids)).await?;
        }
        tx.insert_many(rows).exec().await?;
        if !filters.is_empty() {
            tx.insert_many(filters).exec().await?;
        }
        tx.commit().await
    }

    async fn remove(&self, tenant: &TenantContext, kind: &str, ids: &[Uuid]) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = tenant.db().begin_write().await?;
        delete_docs(&tx, kind, Some(ids)).await?;
        tx.commit().await
    }

    async fn clear(&self, tenant: &TenantContext, kind: &str) -> Result<(), Error> {
        let tx = tenant.db().begin_write().await?;
        delete_docs(&tx, kind, None).await?;
        tx.commit().await
    }

    async fn query(
        &self,
        tenant: &TenantContext,
        kind: &SearchKind,
        request: &SearchRequest,
    ) -> Result<SearchHits, Error> {
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<DocRow>().filter(DocRow::KIND.eq(kind.kind.to_owned()));
        if let Some(locale) = &request.locale {
            select = select.filter(DocRow::LOCALE.eq(locale.clone()));
        }
        // Mỗi bộ lọc: tài liệu có giá trị lọc đó; giá trị cắt như lúc lưu (`filter_value`), không thì giá trị dài
        // không bao giờ khớp chính tài liệu của nó (index `(tenant_id, kind, name, value)` phục vụ câu con).
        for (name, value) in &request.filters {
            let matching = read
                .sub(FilterRow::DOC_ID)
                .filter(FilterRow::KIND.eq(kind.kind.to_owned()))
                .filter(FilterRow::NAME.eq(name.clone()))
                .filter(FilterRow::VALUE.eq(value.chars().take(MAX_FILTER_VALUE).collect()));
            select = select.filter(DocRow::ID.in_sub(matching));
        }
        if let Some(scope) = &request.scope {
            if scope.subtrees.is_empty() && scope.units.is_empty() {
                let pagination = crate::pagination::Pagination::new(request.page.limit(), None)
                    .with_total(request.page.wants_total().then_some(0));
                return Ok(Page { data: Vec::new(), pagination });
            }
            let mut any = Cond::any();
            if !scope.subtrees.is_empty() {
                any = any.with(OrgTree::subtree(tenant, &scope.subtrees, DocRow::ORG_ID));
            }
            if !scope.units.is_empty() {
                any = any.with(DocRow::ORG_ID.is_in(scope.units.iter().map(OrgId::as_uuid)));
            }
            select = select.filter(any);
            if let Some(fence) = scope.fence {
                select = select.filter(OrgTree::subtree(tenant, &[fence], DocRow::ORG_ID));
            }
        }
        let text = request.text.trim();
        let tiers: Vec<Cond<DocRow>> = if text.is_empty() {
            vec![Cond::all()]
        } else {
            // Chỉ mục "chứa" của toàn văn không dấu thu hẹp dòng phải xét; `LIKE` của từng hạng vẫn quyết định.
            // Phạm vi của câu chọn đường (mẫu, đếm): đúng khách và loại đang tìm.
            let scope = Cond::all()
                .with(DocRow::TENANT_ID.eq(TenantKey::new(tenant.id())))
                .with(DocRow::KIND.eq(kind.kind.to_owned()));
            let folded = crate::search::fold(text);
            let (narrowed, fold_contains, indexed) =
                select.narrow_contains(FOLD_TEXT, &folded, scope).await?;
            select = narrowed;
            // "Toàn văn không dấu chứa", dạng index phục vụ được khi `narrow` chọn chỉ mục, dạng không đụng index
            // khi không. Khi có index nó vào mọi hạng: đúng sẵn (khớp có dấu thì khớp không dấu — bỏ dấu là đổi từng
            // ký tự; tên nằm trong toàn văn).
            let base = if indexed { Cond::all().with(fold_contains.clone()) } else { Cond::all() };
            let exact = crate::search::exact_key(text);
            vec![
                base.clone().with(DocRow::PRIMARY_EXACT.contains_verbatim(&exact)),
                base.clone().with(DocRow::EXACT_KEY.contains_verbatim(&exact)),
                base.with(DocRow::PRIMARY_FOLD.contains_verbatim(&folded)),
                Cond::all().with(fold_contains),
            ]
        };
        let page = select.page_tiers(&tiers, DocRow::ID, &request.page).await?;
        let hits = page.data.into_iter().map(|row| SearchHit {
            fields: serde_json::from_str(&row.fields).unwrap_or_default(),
            kind: row.kind,
            id: row.id,
            org_id: OrgId::from_uuid(row.org_id),
            locale: row.locale,
        });
        Ok(Page { data: hits.collect(), pagination: page.pagination })
    }
}

/// Migration that creates `kernel_search_docs` and `kernel_search_filters` (tenant level, every data database).
pub(crate) struct CreateSearchDocs;

impl crate::migration::Migration for CreateSearchDocs {
    fn name(&self) -> &'static str {
        "m0034_create_search_docs"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_search_docs")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("locale", 16))
                .column(schema::text("primary_exact"))
                .column(schema::text("primary_fold"))
                .column(schema::text("exact_key"))
                .column(schema::text("fold_key"))
                .column(schema::text("fields"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "kind", "id"]),
        );
        plan.create_index(
            Index::new("kernel_search_docs_org_idx")
                .on("kernel_search_docs", ["tenant_id", "kind", "org_id"]),
        );
        plan.create_table(
            Table::new("kernel_search_filters")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 64))
                .column(schema::uuid("doc_id"))
                .column(schema::string_len("name", 64))
                .column(schema::string_len("value", 200))
                .primary_key(["tenant_id", "kind", "doc_id", "name"]),
        );
        plan.create_index(
            Index::new("kernel_search_filters_value_idx")
                .on("kernel_search_filters", ["tenant_id", "kind", "name", "value"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_search_filters");
        plan.drop_table("kernel_search_docs");
    }
}

/// Migration adding the "contains" index of `fold_key` (tenant level, every data database).
pub(crate) struct AddSearchTextIndex;

impl crate::migration::Migration for AddSearchTextIndex {
    fn name(&self) -> &'static str {
        "k0004_search_text_index"
    }

    fn up(&self, plan: &mut crate::migration::Plan) {
        text_index(db_backend(plan.backend())).create(plan, FOLD_TEXT);
    }

    fn down(&self, plan: &mut crate::migration::Plan) {
        text_index(db_backend(plan.backend())).drop(plan, FOLD_TEXT);
    }
}

fn db_backend(backend: crate::config::DatabaseBackend) -> sea_orm::DbBackend {
    match backend {
        crate::config::DatabaseBackend::Sqlite => sea_orm::DbBackend::Sqlite,
        crate::config::DatabaseBackend::Postgres => sea_orm::DbBackend::Postgres,
    }
}
