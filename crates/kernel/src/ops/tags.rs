//! Internal tags attached to records (step 51 P20): "VIP", "needs a call back"… for every record type
//! a module allows (`StartContext::taggable`). Tags are the tenant's internal data and are not in public
//! reads — unlike the public tags of `content` and the labels of `media` (kept as they are).
//!
//! - `kernel_tags` (name, normalized name — lowercase, diacritics removed, unique within the tenant —, a
//!   color from the fixed palette, description) and `kernel_record_tags` (kind, record ID, tag). Tables of
//!   the kernel because filtering a list needs a subquery in the module's SQL statement
//!   ([`TagIndex::condition`]).
//! - `GET/POST /api/v1/kernel/tags`, `PATCH/DELETE /api/v1/kernel/tags/{id}`, `POST …/{id}/merge`
//!   (`kernel.tags.manage`; any signed-in user can read the list).
//! - `PUT /api/v1/kernel/records/{kind}/{id}/tags {tag_ids, new_tags}` — requires permission to WRITE the
//!   record (the permission that kind declares); new tags can be created while attaching, unless the tenant
//!   turns on `kernel.tags.restricted` (then `kernel.tags.manage` is needed). At most 50 tags per record.
//!   Event `kernel.record_tags_changed`.

use crate::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, PoisonError, RwLock};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use sea_orm::sea_query::{Alias, Condition, Expr, OnConflict, Order, Query as SqlQuery};
use sea_orm::{ColumnTrait, ConnectionTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{Permission, Principal, Realm};
use crate::error::{Error, FieldError};
use crate::event::{Actor, EventInfo, Outbox};
use crate::http::ValidJson;
use crate::migration::schema;
use crate::migration::{Index, Plan, Table};
use crate::resource::ResourceDirectory;
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;
use crate::tenancy::settings::{TenantSetting, TenantSettings};
use sea_orm::sea_query::{ExprTrait as _, QueryStatementBuilder as _};

const TAGS: &str = "kernel_tags";
const RECORD_TAGS: &str = "kernel_record_tags";
/// At most this many tags on one record.
const MAX_PER_RECORD: usize = 50;
/// Tag colors that can be used.
pub const COLORS: [&str; 9] =
    ["gray", "red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"];

/// Managing the tenant's tags.
pub const TAGS_MANAGE: Permission = Permission::new(
    "kernel.tags.manage",
    "Create, rename, merge and delete the tenant's internal tags.",
);

/// Tenant setting: `true` means only people with `kernel.tags.manage` can create new tags.
pub const TAGS_RESTRICTED: TenantSetting = TenantSetting::new(
    "kernel.tags.restricted",
    "`true`: only people with `kernel.tags.manage` create new tags; others pick existing ones.",
);

/// Event: a record's tags changed (automations, step 58).
pub(crate) const RECORD_TAGS_CHANGED: EventInfo =
    EventInfo::of::<RecordTagsChanged>("The internal tags of a record changed.");

/// Payload of `kernel.record_tags_changed`: the record (`kind`, `id`) and the tags added and removed.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct RecordTagsChanged {
    kind: String,
    id: String,
    added: Vec<Uuid>,
    removed: Vec<Uuid>,
}

impl crate::event::Event for RecordTagsChanged {
    const NAME: &'static str = "kernel.record_tags_changed";
}

/// Registry of taggable record kinds: kind → write permission. Cheap to clone.
#[derive(Clone, Default)]
pub struct Taggables {
    entries: Arc<RwLock<Vec<(&'static str, Permission)>>>,
}

impl Taggables {
    pub(crate) fn register(
        &self,
        module: &'static str,
        kind: &'static str,
        write: Permission,
    ) -> Result<(), Error> {
        if !kind.starts_with(&format!("{module}.")) {
            return Err(Error::internal(format!(
                "taggable type `{kind}` of module `{module}` must be named `{module}.<type>`"
            )));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|(known, _)| *known == kind) {
            return Err(Error::internal(format!("taggable type `{kind}` is registered twice")));
        }
        entries.push((kind, write));
        Ok(())
    }

    fn write_permission(&self, kind: &str) -> Option<Permission> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(known, _)| *known == kind)
            .map(|(_, permission)| *permission)
    }
}

/// A tag, as attached to a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct TagRef {
    pub id: Uuid,
    pub name: String,
    /// One of `gray`, `red`, `orange`, `yellow`, `green`, `teal`, `blue`, `purple`, `pink`.
    pub color: String,
}

/// Tags of records and the tag filter condition, for modules to use in their own lists.
#[derive(Clone, Copy, Default)]
pub struct TagIndex;

impl TagIndex {
    /// Tags of the records `ids` of kind `kind`, in batch (one statement for the whole page): ID → tags.
    pub async fn of_records(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<TagRef>>, Error> {
        let mut found: HashMap<String, Vec<TagRef>> = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        for chunk in ids.chunks(500) {
            let select = SqlQuery::select()
                .column((Alias::new(RECORD_TAGS), Alias::new("record_id")))
                .column((Alias::new(TAGS), Alias::new("id")))
                .column((Alias::new(TAGS), Alias::new("name")))
                .column((Alias::new(TAGS), Alias::new("color")))
                .from(Alias::new(RECORD_TAGS))
                .inner_join(
                    Alias::new(TAGS),
                    Expr::col((Alias::new(TAGS), Alias::new("id")))
                        .equals((Alias::new(RECORD_TAGS), Alias::new("tag_id"))),
                )
                .and_where(
                    Expr::col((Alias::new(RECORD_TAGS), Alias::new("tenant_id")))
                        .eq(tenant.id().as_uuid()),
                )
                .and_where(Expr::col((Alias::new(RECORD_TAGS), Alias::new("kind"))).eq(kind))
                .and_where(
                    Expr::col((Alias::new(RECORD_TAGS), Alias::new("record_id")))
                        .is_in(chunk.iter().cloned()),
                )
                .order_by((Alias::new(TAGS), Alias::new("name")), Order::Asc)
                .to_owned();
            for row in tenant.database().read().query_all(&select).await? {
                let record: String = row.try_get("", "record_id")?;
                found.entry(record).or_default().push(TagRef {
                    id: row.try_get("", "id")?,
                    name: row.try_get("", "name")?,
                    color: row.try_get("", "color")?,
                });
            }
        }
        Ok(found)
    }

    /// Condition "column `column` (record ID, UUID type) has any of the tags `any` and all the tags `all`",
    /// as a subquery on the kernel's tag tables — a plain SQL statement, identical on both databases. For the
    /// `db` layer, use [`cond`](Self::cond).
    pub fn condition<Col: ColumnTrait>(
        &self,
        tenant: &TenantContext,
        kind: &str,
        column: Col,
        any: &[Uuid],
        all: &[Uuid],
    ) -> Condition {
        tag_subqueries(kind, any, all).into_iter().fold(Condition::all(), |condition, records| {
            let records = crate::db::scope_kernel_sub(records, tenant);
            condition.add(column.in_subquery(records))
        })
    }

    /// [`condition`](Self::condition) for the `db` layer: the rows of `R` whose record ID column `id` has any of
    /// the tags `any` and all the tags `all` (both empty: every row). The subquery reads the kernel's tag table of
    /// `tenant` only, and the condition is refused by a query of another tenant's handle (like `Queries::sub`).
    pub fn cond<R: crate::db::Record>(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: crate::db::Col<R, Uuid>,
        any: &[Uuid],
        all: &[Uuid],
    ) -> crate::db::Cond<R> {
        tag_subqueries(kind, any, all)
            .into_iter()
            .fold(crate::db::Cond::all(), |condition, records| {
                condition.with(id.in_kernel_sub(records, tenant))
            })
    }
}

// Câu con của `condition` / `cond` (một nguồn cho cả hai): một câu cho "có nhãn nào trong `any`", mỗi nhãn của `all`
// một câu, lọc theo loại bản ghi; bộ lọc khách do `scope_kernel_sub` / `in_kernel_sub` thêm.
fn tag_subqueries(
    kind: &str,
    any: &[Uuid],
    all: &[Uuid],
) -> Vec<sea_orm::sea_query::SelectStatement> {
    let records = |tags: &[Uuid]| {
        SqlQuery::select()
            .column(Alias::new("record_uuid"))
            .from(Alias::new(RECORD_TAGS))
            .and_where(Expr::col(Alias::new("kind")).eq(kind))
            .and_where(Expr::col(Alias::new("tag_id")).is_in(tags.iter().copied()))
            .to_owned()
    };
    let mut subqueries = Vec::new();
    if !any.is_empty() {
        subqueries.push(records(any));
    }
    for tag in all {
        subqueries.push(records(std::slice::from_ref(tag)));
    }
    subqueries
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// A tag of the tenant.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct TagView {
    pub id: Uuid,
    pub name: String,
    pub color: String,
    pub description: Option<String>,
    /// Records carrying it.
    pub uses: i64,
    pub created_at: Timestamp,
}

/// A tag to create.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewTag {
    /// 1 to 50 characters; unique in the tenant, ignoring case and accents.
    pub name: String,
    /// A color of the fixed palette; `gray` by default.
    #[serde(default)]
    pub color: Option<String>,
    /// At most 500 characters.
    #[serde(default)]
    pub description: Option<String>,
}

/// Changes to a tag; omitted fields stay.
#[derive(Debug, Clone, Default, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct TagChanges {
    pub name: Option<String>,
    pub color: Option<String>,
    /// At most 500 characters; `""` clears it.
    pub description: Option<String>,
}

/// The tag to merge into.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct MergeTag {
    /// Every record of the merged tag gets this tag; the merged tag is deleted.
    pub into: Uuid,
}

/// The tags of a record.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordTagsInput {
    /// The tags the record has after the call (replaces the current ones).
    #[serde(default)]
    pub tag_ids: Vec<Uuid>,
    /// New tags to create and attach by name (an existing name is reused).
    #[serde(default)]
    pub new_tags: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct TagsState {
    pub taggables: Taggables,
    pub resources: ResourceDirectory,
    pub outbox: Outbox,
    pub settings: Option<Arc<dyn TenantSettings>>,
}

fn check_name(name: &str, problems: &mut Vec<FieldError>, field: &str) {
    if !(1..=50).contains(&name.trim().chars().count()) {
        problems.push(FieldError::new(field, "invalid", "must be 1 to 50 characters long"));
    }
}

/// The longest description, in characters (the column holds 500).
const MAX_DESCRIPTION: usize = 500;

fn check_description(description: Option<&str>, problems: &mut Vec<FieldError>) {
    if description.is_some_and(|text| text.trim().chars().count() > MAX_DESCRIPTION) {
        problems.push(
            FieldError::new("description", "invalid", "must be at most {max} characters long")
                .with_param("max", MAX_DESCRIPTION),
        );
    }
}

fn check_color(color: Option<&str>, problems: &mut Vec<FieldError>) {
    if let Some(color) = color
        && !COLORS.contains(&color)
    {
        problems.push(
            FieldError::new("color", "invalid", "must be one of {colors}")
                .with_param("colors", COLORS.join(", ")),
        );
    }
}

fn tag_not_found(id: Uuid) -> Error {
    Error::not_found("kernel.tag_not_found", "There is no tag `{id}`.").with_param("id", id)
}

fn name_taken(name: &str) -> Error {
    Error::conflict("kernel.tag_name_taken", "A tag named `{name}` already exists.")
        .with_param("name", name.to_owned())
}

/// The tags of tenant `tenant` with how many records carry each (filters only: no ordering).
fn tag_select(tenant: &TenantContext) -> sea_orm::sea_query::SelectStatement {
    let uses = SqlQuery::select()
        .expr(Expr::col(Alias::new("tag_id")).count())
        .from(Alias::new(RECORD_TAGS))
        // `tenant_id` trước: index `kernel_record_tags_tag_idx` bắt đầu bằng nó, nên đếm là một lần dò index chứ
        // không quét bảng cho mỗi nhãn.
        .and_where(
            Expr::col((Alias::new(RECORD_TAGS), Alias::new("tenant_id")))
                .equals((Alias::new(TAGS), Alias::new("tenant_id"))),
        )
        .and_where(
            Expr::col((Alias::new(RECORD_TAGS), Alias::new("tag_id")))
                .equals((Alias::new(TAGS), Alias::new("id"))),
        )
        .to_owned();
    SqlQuery::select()
        .columns(
            ["id", "name", "normalized", "color", "description", "created_at"]
                .map(|column| (Alias::new(TAGS), Alias::new(column))),
        )
        .expr_as(
            sea_orm::sea_query::SimpleExpr::SubQuery(
                None,
                Box::new(uses.into_sub_query_statement()),
            ),
            Alias::new("uses"),
        )
        .from(Alias::new(TAGS))
        .and_where(Expr::col((Alias::new(TAGS), Alias::new("tenant_id"))).eq(tenant.id().as_uuid()))
        .to_owned()
}

fn tag_view(row: &sea_orm::QueryResult) -> Result<TagView, Error> {
    Ok(TagView {
        id: row.try_get("", "id")?,
        name: row.try_get("", "name")?,
        color: row.try_get("", "color")?,
        description: row.try_get("", "description")?,
        uses: row.try_get("", "uses")?,
        created_at: row.try_get("", "created_at")?,
    })
}

/// One page of the tags, by normalized name (lower case, without accents; unique in the tenant), keyset in
/// the database on the unique index `(tenant_id, normalized)`.
async fn tags_page(
    tenant: &TenantContext,
    page: &crate::pagination::PageRequest,
) -> Result<crate::pagination::Page<TagView>, Error> {
    let rows = crate::pagination::fetch_statement_page_by(
        tag_select(tenant),
        (Alias::new(TAGS), Alias::new("normalized")),
        "normalized",
        |value| matches!(value, crate::pagination::SortValue::Text(_)),
        |row| Ok(crate::pagination::SortValue::Text(row.try_get("", "normalized")?)),
        (Alias::new(TAGS), Alias::new("id")),
        |row| Ok(row.try_get("", "id")?),
        page,
        tenant.database().read(),
    )
    .await?;
    crate::pagination::try_map_page(rows, tag_view)
}

async fn find_view(tenant: &TenantContext, id: Uuid) -> Result<TagView, Error> {
    let select = tag_select(tenant)
        .and_where(Expr::col((Alias::new(TAGS), Alias::new("id"))).eq(id))
        .to_owned();
    // Bản vừa commit: gọi ngay sau khi tạo / đổi / gộp, bản sao đọc chưa kịp thì báo 404 oan.
    match tenant.database().fresh_connection().query_one(&select).await? {
        Some(row) => tag_view(&row),
        None => Err(tag_not_found(id)),
    }
}

/// Creates the tag `name` (or returns the existing tag with the same normalized name when `reuse`). Runs on
/// the connection of a transaction.
async fn create<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    principal: &Principal,
    name: &str,
    color: &str,
    description: Option<&str>,
    reuse: bool,
) -> Result<Uuid, Error> {
    let name = name.trim();
    let normalized = crate::search::fold(name);
    let existing = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TAGS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("normalized")).eq(normalized.as_str()))
        .to_owned();
    if let Some(row) = connection.query_one(&existing).await? {
        return if reuse { Ok(row.try_get("", "id")?) } else { Err(name_taken(name)) };
    }
    let id = Uuid::now_v7();
    let insert = SqlQuery::insert()
        .into_table(Alias::new(TAGS))
        .columns([
            "id",
            "tenant_id",
            "name",
            "normalized",
            "color",
            "description",
            "created_by",
            "created_at",
        ])
        .values_panic([
            id.into(),
            tenant.id().as_uuid().into(),
            name.into(),
            normalized.clone().into(),
            color.into(),
            description.map(str::to_owned).into(),
            principal.user_id().into(),
            now().into(),
        ])
        // Hai người tạo cùng tên một lúc: khoá duy nhất giữ một dòng, bên thua không chèn gì rồi đọc dòng đó. Không để
        // lệnh lỗi: trên Postgres một lệnh lỗi huỷ cả transaction đang mở (câu đọc sau đó cũng lỗi — trả 500).
        .on_conflict(
            OnConflict::columns([Alias::new("tenant_id"), Alias::new("normalized")])
                .do_nothing()
                .to_owned(),
        )
        .to_owned();
    if connection.execute(&insert).await?.rows_affected() > 0 {
        return Ok(id);
    }
    match connection.query_one(&existing).await? {
        Some(row) if reuse => Ok(row.try_get("", "id")?),
        Some(_) => Err(name_taken(name)),
        None => Err(Error::internal("the tag was neither inserted nor found")),
    }
}

/// List the tags.
///
/// Any signed-in staff account; customer accounts get 403 `kernel.tags_staff_only`. Every tag of
/// the tenant, by name ignoring case and accents (`order=desc` reverses it; paged with `limit` /
/// `cursor`), with how many records carry it.
#[utoipa::path(
    get,
    path = "/tags",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_tags",
    security(("bearer" = [])),
    params(crate::pagination::NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of tags, by name.", body = crate::pagination::Page<TagView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "A customer account; code `kernel.tags_staff_only`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_tags(
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<crate::pagination::NaturalOrderPageQuery>,
) -> Result<crate::pagination::Page<TagView>, Error> {
    // Nhãn là ghi chú nội bộ của nhân sự ("VIP", "nghi gian lận"…): tài khoản người mua của cửa hàng
    // không được đọc (pentest 2026-11).
    if principal.realm() == Realm::Customer {
        return Err(Error::forbidden(
            "kernel.tags_staff_only",
            "Tags are for staff accounts; a customer account cannot list them.",
        ));
    }
    let page = crate::pagination::PageRequest::try_from(page)?;
    tags_page(&tenant, &page).await
}

/// Create a tag.
///
/// Requires `kernel.tags.manage`.
#[utoipa::path(
    post,
    path = "/tags",
    extensions(("x-permissions" = json!(["kernel.tags.manage"]))),
    operation_id = "create_tag",
    security(("bearer" = [])),
    request_body = NewTag,
    responses(
        (status = 201, description = "Created.", body = Data<TagView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tags.manage`; code `permission_denied`.", body = Problem),
        (status = 409, description = "The name is taken (ignoring case and accents); code `kernel.tag_name_taken`.", body = Problem),
        (status = 422, description = "Invalid name, color or description; see `errors`.", body = Problem),
    )
)]
async fn create_tag(
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<NewTag>,
) -> Result<Created<TagView>, Error> {
    principal.require(&TAGS_MANAGE)?;
    let mut problems = Vec::new();
    check_name(&input.name, &mut problems, "name");
    check_color(input.color.as_deref(), &mut problems);
    check_description(input.description.as_deref(), &mut problems);
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    let color = input.color.as_deref().unwrap_or("gray");
    let description = input.description.as_deref().map(str::trim).filter(|text| !text.is_empty());
    let id = create(
        tenant.database().write(),
        &tenant,
        &principal,
        &input.name,
        color,
        description,
        false,
    )
    .await?;
    Ok(Created::new(format!("/api/v1/kernel/tags/{id}"), find_view(&tenant, id).await?))
}

/// Change a tag.
///
/// Requires `kernel.tags.manage`.
#[utoipa::path(
    patch,
    path = "/tags/{id}",
    extensions(("x-permissions" = json!(["kernel.tags.manage"]))),
    operation_id = "update_tag",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the tag.")),
    request_body = TagChanges,
    responses(
        (status = 200, description = "The tag.", body = Data<TagView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tags.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such tag; code `kernel.tag_not_found`.", body = Problem),
        (status = 409, description = "The name is taken; code `kernel.tag_name_taken`.", body = Problem),
        (status = 422, description = "Invalid name, color or description; see `errors`.", body = Problem),
    )
)]
async fn update_tag(
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(changes): ValidJson<TagChanges>,
) -> Result<Data<TagView>, Error> {
    principal.require(&TAGS_MANAGE)?;
    let current = find_view(&tenant, id).await?;
    let mut problems = Vec::new();
    if let Some(name) = &changes.name {
        check_name(name, &mut problems, "name");
    }
    check_color(changes.color.as_deref(), &mut problems);
    check_description(changes.description.as_deref(), &mut problems);
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    let mut renamed = None;
    let mut update = SqlQuery::update();
    update
        .table(Alias::new(TAGS))
        .value(Alias::new("color"), changes.color.unwrap_or(current.color))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id));
    if let Some(name) = changes.name {
        let name = name.trim().to_owned();
        let normalized = crate::search::fold(&name);
        let same_name = SqlQuery::select()
            .column(Alias::new("id"))
            .from(Alias::new(TAGS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("normalized")).eq(normalized.as_str()))
            .and_where(Expr::col(Alias::new("id")).ne(id))
            .to_owned();
        if tenant.database().fresh_connection().query_one(&same_name).await?.is_some() {
            return Err(name_taken(&name));
        }
        renamed = Some(name.clone());
        update.value(Alias::new("name"), name).value(Alias::new("normalized"), normalized);
    }
    if let Some(description) = changes.description {
        let description = description.trim().to_owned();
        update.value(Alias::new("description"), (!description.is_empty()).then_some(description));
    }
    match tenant.database().write().execute(&update).await {
        Ok(_) => {}
        // Hai lượt đổi sang cùng một tên một lúc: khoá duy nhất giữ một bên; bên kia nhận 409 như khi tên đã có.
        Err(error)
            if matches!(error.sql_err(), Some(sea_orm::SqlErr::UniqueConstraintViolation(_))) =>
        {
            return Err(name_taken(renamed.as_deref().unwrap_or_default()));
        }
        Err(error) => return Err(error.into()),
    }
    Ok(Data { data: find_view(&tenant, id).await? })
}

/// Delete a tag.
///
/// Requires `kernel.tags.manage`. Records that carried it lose it.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    delete,
    path = "/tags/{id}",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.tags.manage"]))),
    operation_id = "delete_tag",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the tag.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tags.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such tag; code `kernel.tag_not_found`.", body = Problem),
    )
)]
async fn delete_tag(
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Error> {
    principal.require(&TAGS_MANAGE)?;
    find_view(&tenant, id).await?;
    let transaction = tenant.database().begin_write().await?;
    for table in [RECORD_TAGS, TAGS] {
        let column = if table == TAGS { "id" } else { "tag_id" };
        let delete = SqlQuery::delete()
            .from_table(Alias::new(table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new(column)).eq(id))
            .to_owned();
        transaction.execute(&delete).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Merge a tag into another.
///
/// Requires `kernel.tags.manage`. Every record carrying this tag carries `into` instead; this tag
/// is deleted.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    post,
    path = "/tags/{id}/merge",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.tags.manage"]))),
    operation_id = "merge_tag",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the tag to merge away.")),
    request_body = MergeTag,
    responses(
        (status = 200, description = "The tag merged into.", body = Data<TagView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tags.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such tag; code `kernel.tag_not_found`.", body = Problem),
        (status = 422, description = "`into` is the same tag; see `errors`.", body = Problem),
    )
)]
async fn merge_tag(
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<MergeTag>,
) -> Result<Data<TagView>, Error> {
    principal.require(&TAGS_MANAGE)?;
    if input.into == id {
        return Err(Error::validation(vec![FieldError::new(
            "into",
            "invalid",
            "must be another tag",
        )]));
    }
    find_view(&tenant, id).await?;
    find_view(&tenant, input.into).await?;
    let transaction = tenant.database().begin_write().await?;
    let tenant_id = tenant.id().as_uuid();
    // Bản ghi đã có cả hai nhãn: bỏ dòng của nhãn bị gộp trước, rồi chuyển phần còn lại. Một câu với subquery theo
    // đúng bản ghi (cùng `kind` VÀ `record_id`): không nạp danh sách id về bộ nhớ (vượt trần tham số của database khi
    // nhãn dùng nhiều), không xoá nhầm bản ghi loại khác trùng id.
    let both = Alias::new("both_tags");
    let carrying_into = SqlQuery::select()
        .expr(Expr::val(1))
        .from_as(Alias::new(RECORD_TAGS), both.clone())
        .and_where(Expr::col((both.clone(), Alias::new("tenant_id"))).eq(tenant_id))
        .and_where(Expr::col((both.clone(), Alias::new("tag_id"))).eq(input.into))
        .and_where(
            Expr::col((both.clone(), Alias::new("kind")))
                .equals((Alias::new(RECORD_TAGS), Alias::new("kind"))),
        )
        .and_where(
            Expr::col((both, Alias::new("record_id")))
                .equals((Alias::new(RECORD_TAGS), Alias::new("record_id"))),
        )
        .to_owned();
    let delete = SqlQuery::delete()
        .from_table(Alias::new(RECORD_TAGS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("tag_id")).eq(id))
        .and_where(Expr::exists(carrying_into))
        .to_owned();
    transaction.execute(&delete).await?;
    let moved = SqlQuery::update()
        .table(Alias::new(RECORD_TAGS))
        .value(Alias::new("tag_id"), input.into)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("tag_id")).eq(id))
        .to_owned();
    transaction.execute(&moved).await?;
    let delete = SqlQuery::delete()
        .from_table(Alias::new(TAGS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    transaction.execute(&delete).await?;
    transaction.commit().await?;
    Ok(Data { data: find_view(&tenant, input.into).await? })
}

/// Set the tags of a record.
///
/// Requires the permission that writes the record (each taggable type declares it), across the whole
/// tenant: a permission held only at some units is answered 404. Replaces the
/// record's tags with `tag_ids`, plus `new_tags` created by name (an existing name is reused;
/// creating needs `kernel.tags.manage` when the tenant set `kernel.tags.restricted`). At most 50
/// tags per record. Emits `kernel.record_tags_changed`.
#[utoipa::path(
    put,
    path = "/records/{kind}/{id}/tags",
    extensions(("x-permissions" = json!([]))),
    operation_id = "set_record_tags",
    security(("bearer" = [])),
    params(
        ("kind" = String, Path, description = "Type of the record, e.g. `content.entry`."),
        ("id" = String, Path, description = "Id of the record."),
    ),
    request_body = RecordTagsInput,
    responses(
        (status = 200, description = "The record's tags.", body = Data<Vec<TagRef>>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "You may not write the record (`permission_denied`), or create tags here (`kernel.tags_restricted`).", body = Problem),
        (status = 404, description = "No such taggable record (`kernel.record_not_found`) or tag (`kernel.tag_not_found`).", body = Problem),
        (status = 409, description = "More than 50 tags; code `kernel.tag_limit_reached`.", body = Problem),
        (status = 422, description = "A new tag's name is invalid; see `errors`.", body = Problem),
    )
)]
async fn set_record_tags(
    State(state): State<Arc<TagsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path((kind, id)): Path<(String, String)>,
    ValidJson(input): ValidJson<RecordTagsInput>,
) -> Result<Data<Vec<TagRef>>, Error> {
    let missing = || {
        Error::not_found("kernel.record_not_found", "There is no `{kind}` record `{id}` for you.")
            .with_param("kind", kind.clone())
            .with_param("id", id.clone())
    };
    let write = state.taggables.write_permission(&kind).ok_or_else(missing)?;
    principal.require(&write)?;
    // Nhánh của bản ghi không biết được: permission chỉ giữ ở vài nhánh không đủ (404 như không có bản ghi).
    if !crate::ops::holds_tenant_wide(&principal, &write) {
        return Err(missing());
    }
    if !state.resources.knows(&kind)
        || state.resources.resolve(&tenant, &kind, &id).await?.is_none()
    {
        return Err(missing());
    }
    let mut problems = Vec::new();
    for (index, name) in input.new_tags.iter().enumerate() {
        check_name(name, &mut problems, &format!("new_tags[{index}]"));
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    if !input.new_tags.is_empty() && principal.require(&TAGS_MANAGE).is_err() {
        let restricted = match &state.settings {
            Some(settings) => settings
                .get(&tenant, &TAGS_RESTRICTED)
                .await?
                .is_some_and(|value| value.as_str() == "true"),
            None => false,
        };
        if restricted {
            return Err(Error::forbidden(
                "kernel.tags_restricted",
                "Only people with `kernel.tags.manage` create tags in this tenant; pick existing ones.",
            ));
        }
    }
    let mut wanted: BTreeSet<Uuid> = input.tag_ids.iter().copied().collect();
    // Trần kiểm trước khi tạo nhãn mới (mỗi tên khác nhau sau chuẩn hoá là một nhãn): không tạo hàng loạt nhãn rồi mới
    // từ chối. Tên mới có thể trùng nhãn đã chọn nên tổng chính xác chỉ biết sau khi tạo (kiểm lại bên dưới).
    // Theo tên đã chuẩn hoá (thứ tự cố định): hai lượt cùng tạo "X", "Y" theo thứ tự ngược nhau không giữ khoá duy
    // nhất theo thứ tự ngược nhau (Postgres báo deadlock, một lượt nhận 500).
    let mut new_names: BTreeMap<String, &str> = BTreeMap::new();
    for name in &input.new_tags {
        new_names.entry(crate::search::fold(name.trim())).or_insert(name.as_str());
    }
    if wanted.len() > MAX_PER_RECORD || new_names.len() > MAX_PER_RECORD {
        return Err(Error::conflict(
            "kernel.tag_limit_reached",
            "A record carries at most {max} tags.",
        )
        .with_param("max", MAX_PER_RECORD));
    }
    // Chỉ đọc đúng các nhãn được chọn (tối đa 50), không nạp mọi nhãn của khách.
    let known_query = SqlQuery::select()
        .column(Alias::new("id"))
        .from(Alias::new(TAGS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).is_in(wanted.iter().copied()))
        .to_owned();
    let mut known = BTreeSet::new();
    if !wanted.is_empty() {
        for row in tenant.database().fresh_connection().query_all(&known_query).await? {
            known.insert(row.try_get::<Uuid>("", "id")?);
        }
    }
    if let Some(unknown) = wanted.iter().find(|tag| !known.contains(tag)) {
        return Err(tag_not_found(*unknown));
    }
    let transaction = tenant.database().begin_write().await?;
    for name in new_names.values() {
        wanted.insert(create(&transaction, &tenant, &principal, name, "gray", None, true).await?);
    }
    if wanted.len() > MAX_PER_RECORD {
        transaction.rollback().await?;
        return Err(Error::conflict(
            "kernel.tag_limit_reached",
            "A record carries at most {max} tags.",
        )
        .with_param("max", MAX_PER_RECORD));
    }
    let tenant_id = tenant.id().as_uuid();
    let current = SqlQuery::select()
        .column(Alias::new("tag_id"))
        .from(Alias::new(RECORD_TAGS))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
        .and_where(Expr::col(Alias::new("record_id")).eq(id.as_str()))
        .to_owned();
    let mut had = BTreeSet::new();
    for row in transaction.query_all(&current).await? {
        had.insert(row.try_get::<Uuid>("", "tag_id")?);
    }
    let added: Vec<Uuid> = wanted.difference(&had).copied().collect();
    let removed: Vec<Uuid> = had.difference(&wanted).copied().collect();
    if !removed.is_empty() {
        let delete = SqlQuery::delete()
            .from_table(Alias::new(RECORD_TAGS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
            .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
            .and_where(Expr::col(Alias::new("record_id")).eq(id.as_str()))
            .and_where(Expr::col(Alias::new("tag_id")).is_in(removed.clone()))
            .to_owned();
        transaction.execute(&delete).await?;
    }
    // ID bản ghi dạng UUID thì giữ thêm ở cột UUID, để module lọc bằng subquery cùng kiểu cột.
    let record_uuid = id.parse::<Uuid>().ok();
    let mut inserted = Vec::with_capacity(added.len());
    for tag in &added {
        let insert = SqlQuery::insert()
            .into_table(Alias::new(RECORD_TAGS))
            .columns([
                "id",
                "tenant_id",
                "kind",
                "record_id",
                "record_uuid",
                "tag_id",
                "created_by",
                "created_at",
            ])
            .values_panic([
                Uuid::now_v7().into(),
                tenant_id.into(),
                kind.clone().into(),
                id.clone().into(),
                record_uuid.into(),
                (*tag).into(),
                principal.user_id().into(),
                now().into(),
            ])
            .on_conflict(
                OnConflict::columns(
                    ["tenant_id", "kind", "record_id", "tag_id"].map(|column| Alias::new(column)),
                )
                .do_nothing()
                .to_owned(),
            )
            .to_owned();
        // Lượt khác vừa gắn đúng nhãn này (khoá duy nhất): không lỗi, không tính là "thêm" của lượt này.
        if transaction.execute(&insert).await?.rows_affected() > 0 {
            inserted.push(*tag);
        }
    }
    let added = inserted;
    if !added.is_empty() || !removed.is_empty() {
        state
            .outbox
            .record(
                &crate::db::Raw::of(&transaction),
                &tenant,
                Actor::from(&principal),
                Some(format!("{kind}:{id}")),
                &RecordTagsChanged { kind: kind.clone(), id: id.clone(), added, removed },
            )
            .await?;
    }
    transaction.commit().await?;
    let tags = TagIndex.of_records(&tenant, &kind, std::slice::from_ref(&id)).await?;
    Ok(Data { data: tags.get(&id).cloned().unwrap_or_default() })
}

/// Records to tag or untag in one call.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplyTagInput {
    /// Type of the records, e.g. `content.entry`.
    #[schema(example = "content.entry")]
    pub kind: String,
    /// Records that get the tag (those that have it already are skipped).
    #[serde(default)]
    pub add: Vec<String>,
    /// Records that lose the tag.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// What a bulk tagging changed.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct ApplyTagResult {
    /// Records that got the tag.
    pub added: Vec<String>,
    /// Records that lost the tag.
    pub removed: Vec<String>,
    /// Records left as they were: already tagged, untagged, at 50 tags, or not found.
    pub skipped: Vec<String>,
}

/// At most this many records per bulk tagging call.
const MAX_APPLY: usize = 500;

/// Tag or untag many records at once.
///
/// Requires the write permission of the record type across the whole tenant (as for
/// `PUT /records/{kind}/{id}/tags`). Adds
/// the tag to the records of `add` and removes it from those of `remove` — up to 500 records in all,
/// in one transaction, one `kernel.record_tags_changed` event per changed record. Records not found,
/// already in the wanted state, or at 50 tags are `skipped`. To act on a filter, ask
/// `POST /api/v1/kernel/bulk/{resource}/{action}` with `dry_run` for the ids first.
#[utoipa::path(
    post,
    path = "/tags/{id}/apply",
    extensions(("x-permissions" = json!([]))),
    operation_id = "apply_tag",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the tag.")),
    request_body = ApplyTagInput,
    responses(
        (status = 200, description = "What changed.", body = Data<ApplyTagResult>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "You may not write records of this type (`permission_denied`), or hold that permission only at some units (`kernel.tags_scope_too_narrow`).", body = Problem),
        (status = 404, description = "No such tag (`kernel.tag_not_found`) or taggable type (`kernel.record_not_found`).", body = Problem),
        (status = 422, description = "No records, or more than 500; see `errors`.", body = Problem),
    )
)]
async fn apply_tag(
    State(state): State<Arc<TagsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(tag): Path<Uuid>,
    ValidJson(input): ValidJson<ApplyTagInput>,
) -> Result<Data<ApplyTagResult>, Error> {
    let kind = input.kind.clone();
    let write = state.taggables.write_permission(&kind).ok_or_else(|| {
        Error::not_found("kernel.record_not_found", "There is no `{kind}` record `{id}` for you.")
            .with_param("kind", kind.clone())
            .with_param("id", "*")
    })?;
    let total = input.add.len() + input.remove.len();
    if total == 0 || total > MAX_APPLY {
        return Err(Error::validation(vec![
            FieldError::new("add", "invalid", "must hold 1 to {max} ids together with `remove`")
                .with_param("max", MAX_APPLY),
        ]));
    }
    find_view(&tenant, tag).await?;
    // Nhánh của từng bản ghi không biết được: đòi permission ở độ sâu cả khách.
    principal.require(&write)?;
    if !crate::ops::holds_tenant_wide(&principal, &write) {
        return Err(Error::forbidden(
            "kernel.tags_scope_too_narrow",
            "Tagging records needs `{permission}` across the whole tenant, not only at some units.",
        )
        .with_param("permission", write.name()));
    }
    // Tra bản ghi NGOÀI transaction ghi (có thể gọi module khác).
    let found = state.resources.resolve_many(&tenant, &kind, &input.add, None).await?;
    let tenant_id = tenant.id().as_uuid();
    let mut result = ApplyTagResult { added: Vec::new(), removed: Vec::new(), skipped: Vec::new() };
    // Bản ghi theo thứ tự cố định (và không lặp): hai lượt gắn cùng nhãn cho cùng các bản ghi theo thứ tự ngược nhau
    // không giữ khoá theo thứ tự ngược nhau (deadlock trên Postgres).
    let add: BTreeSet<&String> = input.add.iter().collect();
    let remove: BTreeSet<&String> = input.remove.iter().collect();
    let transaction = tenant.database().begin_write().await?;
    for id in add {
        if !found.contains_key(id) {
            result.skipped.push(id.clone());
            continue;
        }
        let current = SqlQuery::select()
            .column(Alias::new("tag_id"))
            .from(Alias::new(RECORD_TAGS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
            .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
            .and_where(Expr::col(Alias::new("record_id")).eq(id.as_str()))
            .to_owned();
        let had: Vec<Uuid> = transaction
            .query_all(&current)
            .await?
            .iter()
            .map(|row| row.try_get::<Uuid>("", "tag_id"))
            .collect::<Result<_, _>>()?;
        if had.contains(&tag) || had.len() >= MAX_PER_RECORD {
            result.skipped.push(id.clone());
            continue;
        }
        let insert = SqlQuery::insert()
            .into_table(Alias::new(RECORD_TAGS))
            .columns([
                "id",
                "tenant_id",
                "kind",
                "record_id",
                "record_uuid",
                "tag_id",
                "created_by",
                "created_at",
            ])
            .values_panic([
                Uuid::now_v7().into(),
                tenant_id.into(),
                kind.clone().into(),
                id.clone().into(),
                id.parse::<Uuid>().ok().into(),
                tag.into(),
                principal.user_id().into(),
                now().into(),
            ])
            .on_conflict(
                OnConflict::columns(
                    ["tenant_id", "kind", "record_id", "tag_id"].map(|column| Alias::new(column)),
                )
                .do_nothing()
                .to_owned(),
            )
            .to_owned();
        // Lượt khác vừa gắn nhãn này cho bản ghi (khoá duy nhất): bỏ qua như đã có.
        if transaction.execute(&insert).await?.rows_affected() == 0 {
            result.skipped.push(id.clone());
            continue;
        }
        state
            .outbox
            .record(
                &crate::db::Raw::of(&transaction),
                &tenant,
                Actor::from(&principal),
                Some(format!("{kind}:{id}")),
                &RecordTagsChanged {
                    kind: kind.clone(),
                    id: id.clone(),
                    added: vec![tag],
                    removed: Vec::new(),
                },
            )
            .await?;
        result.added.push(id.clone());
    }
    for id in remove {
        let delete = SqlQuery::delete()
            .from_table(Alias::new(RECORD_TAGS))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
            .and_where(Expr::col(Alias::new("kind")).eq(kind.as_str()))
            .and_where(Expr::col(Alias::new("record_id")).eq(id.as_str()))
            .and_where(Expr::col(Alias::new("tag_id")).eq(tag))
            .to_owned();
        if transaction.execute(&delete).await?.rows_affected() == 0 {
            result.skipped.push(id.clone());
            continue;
        }
        state
            .outbox
            .record(
                &crate::db::Raw::of(&transaction),
                &tenant,
                Actor::from(&principal),
                Some(format!("{kind}:{id}")),
                &RecordTagsChanged {
                    kind: kind.clone(),
                    id: id.clone(),
                    added: Vec::new(),
                    removed: vec![tag],
                },
            )
            .await?;
        result.removed.push(id.clone());
    }
    transaction.commit().await?;
    Ok(Data { data: result })
}

pub(crate) fn routes(state: TagsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(apply_tag))
        .routes(routes!(list_tags, create_tag))
        .routes(routes!(update_tag, delete_tag))
        .routes(routes!(merge_tag))
        .routes(routes!(set_record_tags))
        .with_state(Arc::new(state))
}

/// Migration that creates `kernel_tags` and `kernel_record_tags` (tenant level, every data database).
pub(crate) struct CreateTags;

impl crate::migration::Migration for CreateTags {
    fn name(&self) -> &'static str {
        "m0027_create_tags"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("normalized", 200))
                .column(schema::string_len("color", 16))
                .column(schema::string_len_null("description", 500))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("kernel_tags_normalized").on(TAGS, ["tenant_id", "normalized"]),
        );
        plan.create_table(
            Table::new(RECORD_TAGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 128))
                .column(schema::string_len("record_id", 200))
                .column(schema::uuid_null("record_uuid"))
                .column(schema::uuid("tag_id"))
                .column(schema::uuid("created_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        for (name, columns, unique) in [
            ("kernel_record_tags_record", vec!["tenant_id", "kind", "record_id", "tag_id"], true),
            (
                "kernel_record_tags_tag_idx",
                vec!["tenant_id", "tag_id", "kind", "record_uuid"],
                false,
            ),
        ] {
            plan.create_index(
                (if unique { Index::unique(name) } else { Index::new(name) })
                    .on(RECORD_TAGS, columns),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(RECORD_TAGS);
        plan.drop_table(TAGS);
    }
}
