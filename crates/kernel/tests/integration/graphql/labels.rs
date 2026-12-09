//! Module thử `label` cho test GraphQL: danh sách, tạo, đổi tên, xoá nhãn, giữ trong bộ nhớ theo khách. Đủ để kiểm
//! mỗi field GraphQL chạy đúng handler REST: permission, khách, idempotency, lệnh agent chờ duyệt, lỗi kiểm dữ liệu.
//! (Kernel không còn endpoint ghi nào hợp cho việc này, nên test tự khai.)

use std::collections::HashMap;
use std::sync::Mutex;

use autoxide_kernel::error::FieldError;
use autoxide_kernel::http::{NoContent, Path, State, ValidJson, endpoint};
use autoxide_kernel::response::{Created, Data};
use autoxide_kernel::tenancy::{TenantContext, TenantId};

use super::*;

pub(super) const LABELS_MANAGE: Permission = Permission::new("label.manage", "Manage labels.");

/// A label.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(super) struct Label {
    id: Uuid,
    name: String,
}

/// A label to create or the new name of one.
#[derive(Debug, Deserialize, autoxide_kernel::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct LabelInput {
    /// 1 to 50 characters.
    name: String,
}

/// Nhãn của mỗi khách, trong bộ nhớ của một app thử.
#[derive(Default)]
pub(super) struct Store(Mutex<HashMap<TenantId, Vec<Label>>>);

type Shared = Arc<Store>;

fn checked(input: LabelInput) -> Result<String, Error> {
    let name = input.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 50 {
        return Err(Error::validation(vec![FieldError::new(
            "name",
            "length",
            "must be 1 to 50 characters",
        )]));
    }
    Ok(name)
}

fn not_found() -> Error {
    Error::not_found("not_found", "No such label in your tenant.")
}

/// List the labels of your tenant.
#[endpoint(get, path = "/", signed_in, params(NaturalOrderPageQuery),
    responses((status = 200, description = "One page of labels, by id.", body = Page<Label>)))]
async fn list_labels(
    State(store): State<Shared>,
    tenant: TenantContext,
    _principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<Label>, Error> {
    let page = PageRequest::try_from(page)?;
    let found = store.0.lock().unwrap().get(&tenant.id()).cloned().unwrap_or_default();
    page_of(found, |label| label.id.to_string(), &page)
}

/// Create a label.
#[endpoint(post, path = "/", permission = "label.manage", request_body = LabelInput,
    responses(
        (status = 201, description = "Created.", body = Data<Label>),
        (status = 422, description = "`name` is invalid; see `errors`.", body = autoxide_kernel::response::Problem),
    ))]
async fn create_label(
    State(store): State<Shared>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<LabelInput>,
) -> Result<Created<Label>, Error> {
    principal.require(&LABELS_MANAGE)?;
    let label = Label { id: Uuid::now_v7(), name: checked(input)? };
    store.0.lock().unwrap().entry(tenant.id()).or_default().push(label.clone());
    Ok(Created::new(format!("/label/{}", label.id), label))
}

/// Rename a label.
#[endpoint(patch, path = "/{id}", permission = "label.manage", request_body = LabelInput,
    params(("id" = Uuid, Path, description = "Id of the label.")),
    responses(
        (status = 200, description = "Renamed.", body = Data<Label>),
        (status = 404, description = "No such label in your tenant; code `not_found`.", body = autoxide_kernel::response::Problem),
    ))]
async fn update_label(
    State(store): State<Shared>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<LabelInput>,
) -> Result<Data<Label>, Error> {
    principal.require(&LABELS_MANAGE)?;
    let name = checked(input)?;
    let mut all = store.0.lock().unwrap();
    let label = all
        .get_mut(&tenant.id())
        .and_then(|labels| labels.iter_mut().find(|label| label.id == id))
        .ok_or_else(not_found)?;
    label.name = name;
    Ok(Data { data: label.clone() })
}

/// Delete a label.
#[endpoint(delete, path = "/{id}", permission = "label.manage", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the label.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No such label in your tenant; code `not_found`.", body = autoxide_kernel::response::Problem),
    ))]
async fn delete_label(
    State(store): State<Shared>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&LABELS_MANAGE)?;
    let mut all = store.0.lock().unwrap();
    let labels = all.get_mut(&tenant.id()).ok_or_else(not_found)?;
    let before = labels.len();
    labels.retain(|label| label.id != id);
    if labels.len() == before {
        return Err(not_found());
    }
    Ok(NoContent)
}

/// Module `label`: mỗi app thử một kho riêng.
pub(super) struct Labels(pub(super) Shared);

impl Labels {
    pub(super) fn new() -> Self {
        Labels(Arc::new(Store::default()))
    }
}

impl Module for Labels {
    fn manifest(&self) -> Manifest {
        Manifest::new("label", "").permissions([LABELS_MANAGE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(
            autoxide_kernel::routes![list_labels, create_label, update_label, delete_label]
                .with_state(self.0.clone()),
        )
    }
}
