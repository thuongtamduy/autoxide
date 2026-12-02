//! [`DatabaseSearch`]: the default search engine, with the index inside the tenant's own database (step 40 P7).
//!
//! - `kernel_search_docs`: one row per document, keyed `(tenant_id, kind, id)`. Four search key columns like
//!   the module search box: `primary_*` is the highest-weight field (the "title"), `*_key` is every
//!   weighted field; `*_exact` / `exact_key` use the [`exact_key`](crate::search::exact_key) form (exact
//!   diacritics), `*_fold` / `fold_key` use the [`fold`](crate::search::fold) form (no diacritics).
//! - `kernel_search_filters`: one row per `(document, filter)`, indexed `(tenant_id, kind, name, value)`;
//!   any filter a module declares is an indexed column, with no per-module schema change.
//!
//! Four-tier ranking (`fetch_page_tiers`): title with exact diacritics, content with exact diacritics, title
//! without diacritics, content without diacritics; within each tier by ID. "Contains" is `LIKE` as in every
//! search box, so both databases return the same rows; a trigram index on `fold_key`
//! ([`text_index`](super::text_index): FTS5 on SQLite, `pg_trgm` on Postgres) narrows the rows the `LIKE`
//! checks, for text of three characters or more.

use crate::time::Timestamp;
use sea_orm::sea_query::{Expr, ExprTrait as _, Query};
use sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, Set};
use std::collections::BTreeMap;
use uuid::Uuid;

use super::backend::{SearchBackend, SearchDoc, SearchHit, SearchHits, SearchKind, SearchRequest};
use super::index::Kinds;
use super::text_index::{TextColumn, text_index};
use crate::error::Error;
use crate::migration::prelude::*;
use crate::pagination::{Page, fetch_page_tiers};
use crate::tenancy::{OrgId, OrgTree, ScopeExt, TenantContext};

pub(crate) mod doc {
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_search_docs")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub tenant_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub kind: String,
        #[sea_orm(primary_key, auto_increment = false)]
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

    impl ActiveModelBehavior for ActiveModel {}

    impl crate::tenancy::TenantScoped for Entity {
        fn tenant_column() -> Self::Column {
            Column::TenantId
        }
    }
}

pub(crate) mod filter {
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_search_filters")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub tenant_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub kind: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub doc_id: Uuid,
        #[sea_orm(primary_key, auto_increment = false)]
        pub name: String,
        pub value: String,
    }

    impl ActiveModelBehavior for ActiveModel {}

    impl crate::tenancy::TenantScoped for Entity {
        fn tenant_column() -> Self::Column {
            Column::TenantId
        }
    }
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

async fn delete_docs<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    kind: &str,
    ids: Option<&[Uuid]>,
) -> Result<(), Error> {
    let mut docs = doc::Entity::delete_many().filter(doc::Column::Kind.eq(kind)).scoped(tenant);
    let mut filters =
        filter::Entity::delete_many().filter(filter::Column::Kind.eq(kind)).scoped(tenant);
    if let Some(ids) = ids {
        docs = docs.filter(doc::Column::Id.is_in(ids.iter().copied()));
        filters = filters.filter(filter::Column::DocId.is_in(ids.iter().copied()));
    }
    filters.exec(connection).await?;
    docs.exec(connection).await?;
    Ok(())
}

#[async_trait::async_trait]
impl SearchBackend for DatabaseSearch {
    async fn index(&self, tenant: &TenantContext, docs: &[SearchDoc]) -> Result<(), Error> {
        if docs.is_empty() {
            return Ok(());
        }
        let now = Timestamp::now();
        let mut rows = Vec::new();
        let mut filters = Vec::new();
        for item in docs {
            let kind = self.kinds.kind(&item.kind)?;
            let ranked = kind.ranked_fields();
            let values: Vec<&str> = ranked
                .iter()
                .filter_map(|name| item.fields.get(*name).map(String::as_str))
                .collect();
            let primary = ranked.first().and_then(|name| item.fields.get(*name)).cloned();
            let primary = primary.unwrap_or_default();
            let all = values.join("\n");
            rows.push(doc::ActiveModel {
                tenant_id: Set(tenant.id().as_uuid()),
                kind: Set(item.kind.clone()),
                id: Set(item.id),
                org_id: Set(item.org_id.as_uuid()),
                locale: Set(item.locale.clone()),
                primary_exact: Set(crate::search::exact_key(&primary)),
                primary_fold: Set(crate::search::fold(&primary)),
                exact_key: Set(crate::search::exact_key(&all)),
                fold_key: Set(crate::search::fold(&all)),
                fields: Set(serde_json::to_string(&item.fields).map_err(Error::internal)?),
                updated_at: Set(now),
            });
            for name in &kind.filters {
                let Some(value) = item.filters.get(*name).and_then(filter_value) else {
                    continue;
                };
                filters.push(filter::ActiveModel {
                    tenant_id: Set(tenant.id().as_uuid()),
                    kind: Set(item.kind.clone()),
                    doc_id: Set(item.id),
                    name: Set((*name).to_owned()),
                    value: Set(value),
                });
            }
        }
        // Thay hẳn tài liệu cũ: gọi lại (job chạy lại) cho cùng kết quả.
        let transaction = tenant.database().begin_write().await?;
        let mut by_kind: BTreeMap<&str, Vec<Uuid>> = BTreeMap::new();
        for item in docs {
            by_kind.entry(item.kind.as_str()).or_default().push(item.id);
        }
        for (kind, ids) in &by_kind {
            delete_docs(&transaction, tenant, kind, Some(ids)).await?;
        }
        doc::Entity::insert_many(rows).exec(&transaction).await?;
        if !filters.is_empty() {
            filter::Entity::insert_many(filters).exec(&transaction).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn remove(&self, tenant: &TenantContext, kind: &str, ids: &[Uuid]) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let transaction = tenant.database().begin_write().await?;
        delete_docs(&transaction, tenant, kind, Some(ids)).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn clear(&self, tenant: &TenantContext, kind: &str) -> Result<(), Error> {
        let transaction = tenant.database().begin_write().await?;
        delete_docs(&transaction, tenant, kind, None).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn query(
        &self,
        tenant: &TenantContext,
        kind: &SearchKind,
        request: &SearchRequest,
    ) -> Result<SearchHits, Error> {
        let mut select = doc::Entity::find().filter(doc::Column::Kind.eq(kind.kind)).scoped(tenant);
        if let Some(locale) = &request.locale {
            select = select.filter(doc::Column::Locale.eq(locale.as_str()));
        }
        for (name, value) in &request.filters {
            let matching = Query::select()
                .expr(Expr::val(1))
                .from(filter::Entity)
                .and_where(
                    Expr::col((filter::Entity, filter::Column::TenantId))
                        .equals((doc::Entity, doc::Column::TenantId)),
                )
                .and_where(
                    Expr::col((filter::Entity, filter::Column::Kind))
                        .equals((doc::Entity, doc::Column::Kind)),
                )
                .and_where(
                    Expr::col((filter::Entity, filter::Column::DocId))
                        .equals((doc::Entity, doc::Column::Id)),
                )
                .and_where(Expr::col((filter::Entity, filter::Column::Name)).eq(name.as_str()))
                .and_where(Expr::col((filter::Entity, filter::Column::Value)).eq(value.as_str()))
                .to_owned();
            select = select.filter(Expr::exists(matching));
        }
        if let Some(scope) = &request.scope {
            if scope.subtrees.is_empty() && scope.units.is_empty() {
                let pagination = crate::pagination::Pagination::new(request.page.limit(), None)
                    .with_total(request.page.wants_total().then_some(0));
                return Ok(Page { data: Vec::new(), pagination });
            }
            let mut any = Condition::any();
            if !scope.subtrees.is_empty() {
                any = any.add(OrgTree::subtree_condition(
                    tenant.id(),
                    &scope.subtrees,
                    doc::Column::OrgId,
                ));
            }
            if !scope.units.is_empty() {
                any = any.add(doc::Column::OrgId.is_in(scope.units.iter().map(OrgId::as_uuid)));
            }
            select = select.filter(any);
            if let Some(fence) = scope.fence {
                select = select.filter(OrgTree::subtree_condition(
                    tenant.id(),
                    &[fence],
                    doc::Column::OrgId,
                ));
            }
        }
        let text = request.text.trim();
        let read = tenant.database().read();
        let tiers: Vec<Condition> = if text.is_empty() {
            vec![Condition::all()]
        } else {
            // Chỉ mục "chứa" của toàn văn không dấu thu hẹp dòng phải xét; `LIKE` của từng hạng vẫn quyết định.
            // Phạm vi của câu chọn đường (mẫu, đếm): đúng khách và loại đang tìm.
            let scope = Condition::all()
                .add(doc::Column::TenantId.eq(tenant.id().as_uuid()))
                .add(doc::Column::Kind.eq(kind.kind));
            let index = text_index(read.get_database_backend());
            let folded = crate::search::fold(text);
            let indexed = index
                .narrow(read, sea_orm::QueryTrait::query(&mut select), FOLD_TEXT, &folded, scope)
                .await?;
            // "Toàn văn không dấu chứa", dạng index phục vụ được khi `narrow` chọn chỉ mục, dạng không đụng index
            // khi không. Khi có index nó vào mọi hạng: đúng sẵn (khớp có dấu thì khớp không dấu — bỏ dấu là đổi từng
            // ký tự; tên nằm trong toàn văn).
            let fold_contains = index.contains(FOLD_TEXT, &folded, indexed);
            let base = if indexed {
                Condition::all().add(fold_contains.clone())
            } else {
                Condition::all()
            };
            vec![
                base.clone().add(crate::search::contains_exact(doc::Column::PrimaryExact, text)),
                base.clone().add(crate::search::contains_exact(doc::Column::ExactKey, text)),
                base.add(crate::search::contains(doc::Column::PrimaryFold, text)),
                Condition::all().add(fold_contains),
            ]
        };
        let page =
            fetch_page_tiers(select, &tiers, doc::Column::Id, |row| row.id, &request.page, read)
                .await?;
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

impl MigrationName for CreateSearchDocs {
    fn name(&self) -> &str {
        "m0034_create_search_docs"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateSearchDocs {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table("kernel_search_docs")
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("kind", 64))
                    .col(schema::uuid("id"))
                    .col(schema::uuid("org_id"))
                    .col(schema::string_len("locale", 16))
                    .col(schema::text("primary_exact"))
                    .col(schema::text("primary_fold"))
                    .col(schema::text("exact_key"))
                    .col(schema::text("fold_key"))
                    .col(schema::text("fields"))
                    .col(schema::timestamp_with_time_zone("updated_at"))
                    .primary_key(Index::create().col("tenant_id").col("kind").col("id"))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("kernel_search_docs_org_idx")
                    .table("kernel_search_docs")
                    .col("tenant_id")
                    .col("kind")
                    .col("org_id")
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("kernel_search_filters")
                    .col(schema::uuid("tenant_id"))
                    .col(schema::string_len("kind", 64))
                    .col(schema::uuid("doc_id"))
                    .col(schema::string_len("name", 64))
                    .col(schema::string_len("value", 200))
                    .primary_key(
                        Index::create().col("tenant_id").col("kind").col("doc_id").col("name"),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("kernel_search_filters_value_idx")
                    .table("kernel_search_filters")
                    .col("tenant_id")
                    .col("kind")
                    .col("name")
                    .col("value")
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_table(Table::drop().table("kernel_search_filters").to_owned()).await?;
        manager.drop_table(Table::drop().table("kernel_search_docs").to_owned()).await
    }
}

/// Migration adding the "contains" index of `fold_key` (tenant level, every data database).
pub(crate) struct AddSearchTextIndex;

impl MigrationName for AddSearchTextIndex {
    fn name(&self) -> &str {
        "k0004_search_text_index"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for AddSearchTextIndex {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        text_index(manager.get_database_backend()).create(manager, FOLD_TEXT).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        text_index(manager.get_database_backend()).drop(manager, FOLD_TEXT).await
    }
}
