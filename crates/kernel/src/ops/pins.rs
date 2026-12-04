//! User pins (step 52 item 4): each person pins at most 20 screens (navigation entries)
//! or records per tenant, so the UI can show them where they are easy to reach (top of the sidebar, the phone's
//! home screen).
//!
//! - Table `kernel_pins`, tenant level; (`tenant_id`, `user_id`, `target`) is unique so pinning
//!   the same target again does not produce two rows.
//! - The target is the `id` of a navigation entry (validated against the collected navigation registry) or
//!   `<kind>:<uuid>` of a record with a label sent by the UI (the kernel does not know the module's record
//!   titles). The kernel does not check that the pinner may still view the target: a pin is only a shortcut,
//!   and when it is opened the module's endpoint checks permission.
//! - Two NEW pin requests at the same time may both pass the count and exceed 20 slightly — like the per-user
//!   flags, this is a UI limit, not an amount of money.
//! - Personal data: included in the export, deleted when the account is deleted (same place as the flags).

use crate::time::Timestamp;
use std::sync::Arc;

use crate::http::Validate;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::Principal;
use crate::db::{AcceptedBy, Queries, TenantKey};
use crate::error::{Error, FieldError};
use crate::i18n::{Language, Translations};
use crate::migration::prelude::*;
use crate::migration::{Index, Plan, Table};
use crate::ops::module_catalog::ModuleCatalog;
use crate::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;

/// Maximum number of pins of one person in one tenant.
pub(crate) const MAX_PINS: usize = 20;
const TARGET_MAX: usize = 200;
const LABEL_MAX: usize = 200;
const TABLE: &str = "kernel_pins";

/// A row of the table `kernel_pins`.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_pins", scope = tenant)]
pub(crate) struct PinRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub kind: String,
    pub target: String,
    pub label: Option<String>,
    pub position: i32,
    pub created_at: Timestamp,
}

/// A shortcut the signed-in user pinned: a screen of the navigation or a record.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct Pin {
    pub id: Uuid,
    /// `navigation` (a screen) or `record`.
    #[schema(example = "navigation")]
    pub kind: String,
    /// The screen id from `GET /api/v1/kernel/navigation` (e.g. `content.entries`), or
    /// `<record kind>:<id>` for a record (e.g. `content.entry:0190…`).
    #[schema(example = "content.entries")]
    pub target: String,
    /// The screen's label in the language of `Accept-Language`, or the label sent when pinning
    /// a record.
    pub label: String,
    /// Display order, smallest first.
    pub position: i32,
    pub created_at: Timestamp,
}

/// What to pin.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinInput {
    /// `navigation` or `record`.
    #[schema(example = "navigation")]
    kind: String,
    /// For `navigation`, a screen id from `GET /api/v1/kernel/navigation`; for `record`,
    /// `<record kind>:<id>`.
    #[schema(example = "content.entries")]
    target: String,
    /// Required for `record` (1 to 200 characters, e.g. the record's title); ignored for
    /// `navigation`, whose label comes from the navigation.
    label: Option<String>,
}

/// The new order of all my pins.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinOrder {
    /// Ids of every pin of the caller, in the wanted order.
    ids: Vec<Uuid>,
}

#[derive(Clone)]
pub(crate) struct PinsState {
    pub catalog: ModuleCatalog,
    pub translations: Translations,
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Key of the form `a-z0-9._-`, 1–100 characters (record kind, as in tags and record notes).
fn is_kind(kind: &str) -> bool {
    (1..=100).contains(&kind.len())
        && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

fn limit_reached() -> Error {
    Error::conflict(
        "kernel.pin_limit_reached",
        "You already have {max} pins, the most allowed. Unpin one with \
         `DELETE /api/v1/me/pins/{id}`, then try again.",
    )
    .with_param("max", MAX_PINS)
}

fn not_found() -> Error {
    Error::not_found("kernel.pin_not_found", "No pin of yours has this id.")
}

impl PinsState {
    fn label_of_screen(&self, id: &str, language: Language) -> Option<String> {
        let catalog = self.catalog.navigation()?;
        let (_, item) = catalog.items.iter().find(|(_, item)| item.id == id)?;
        Some(self.translations.describe(item.label, language))
    }

    // `H`: handle đọc hay transaction ghi của khách (`tenant.db()`); handle tự lọc theo khách.
    async fn rows<H>(&self, handle: &H, user_id: Uuid) -> Result<Vec<PinRow>, Error>
    where
        H: Queries,
        crate::db::Tenant: AcceptedBy<H::Access>,
    {
        handle
            .find::<PinRow>()
            .filter(PinRow::USER_ID.eq(user_id))
            .order_asc(PinRow::POSITION)
            .order_asc(PinRow::ID)
            .all()
            .await
    }

    /// Row to pin; a navigation entry no longer in the registry (module removed) is dropped.
    fn view(&self, row: PinRow, language: Language) -> Option<Pin> {
        let label = if row.kind == "navigation" {
            self.label_of_screen(&row.target, language)?
        } else {
            row.label.unwrap_or_default()
        };
        Some(Pin {
            id: row.id,
            kind: row.kind,
            target: row.target,
            label,
            position: row.position,
            created_at: row.created_at,
        })
    }

    /// One page of the caller's pins in display order (`position`, then ID), keyset in the database
    /// (index `kernel_pins_page_idx`). A pinned screen whose module is gone is left out of its page, so a
    /// page may hold fewer pins than `limit` while `next_cursor` is still set.
    pub(crate) async fn page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        language: Language,
        page: &PageRequest,
    ) -> Result<Page<Pin>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<PinRow>()
            .filter(PinRow::USER_ID.eq(principal.user_id()))
            .page_by(PinRow::POSITION, |row| row.position, PinRow::ID, page)
            .await?;
        let pagination = rows.pagination;
        let data = rows.data.into_iter().filter_map(|row| self.view(row, language)).collect();
        Ok(Page { data, pagination })
    }

    /// Every pin of the caller (at most [`MAX_PINS`], capped when pinning): the answer of a reorder.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        language: Language,
    ) -> Result<Vec<Pin>, Error> {
        let rows = self.rows(&tenant.db().read(), principal.user_id()).await?;
        Ok(rows.into_iter().filter_map(|row| self.view(row, language)).collect())
    }

    /// Pins; returns `(pin, true)` when newly created, `(pin, false)` when the target was already pinned.
    pub(crate) async fn pin(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: PinInput,
        language: Language,
    ) -> Result<(Pin, bool), Error> {
        let mut problems = Vec::new();
        let label = match input.kind.as_str() {
            "navigation" => {
                if self.label_of_screen(&input.target, language).is_none() {
                    problems.push(FieldError::new(
                        "target",
                        "invalid",
                        "must be a screen id from `GET /api/v1/kernel/navigation`",
                    ));
                }
                None
            }
            "record" => {
                let valid = input.target.len() <= TARGET_MAX
                    && input
                        .target
                        .split_once(':')
                        .is_some_and(|(kind, id)| is_kind(kind) && Uuid::parse_str(id).is_ok());
                if !valid {
                    problems.push(FieldError::new(
                        "target",
                        "invalid",
                        "must be `<record kind>:<id>`, e.g. `content.entry:0190…`",
                    ));
                }
                let label = input.label.as_deref().map(str::trim).unwrap_or_default();
                if label.is_empty() || label.chars().count() > LABEL_MAX {
                    problems.push(
                        FieldError::new("label", "length", "must be 1 to {max} characters long")
                            .with_param("max", LABEL_MAX),
                    );
                }
                Some(label.to_owned())
            }
            _ => {
                problems.push(FieldError::new(
                    "kind",
                    "invalid",
                    "must be `navigation` or `record`",
                ));
                None
            }
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let user_id = principal.user_id();
        let rows = self.rows(&tenant.db().read(), user_id).await?;
        if let Some(row) = rows.iter().find(|row| row.target == input.target) {
            return Ok((self.view(row.clone(), language).ok_or_else(not_found)?, false));
        }
        if rows.len() >= MAX_PINS {
            return Err(limit_reached());
        }
        let position = rows.iter().map(|row| row.position).max().map_or(1, |max| max + 1);
        let id = Uuid::now_v7();
        let row = PinRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            kind: input.kind,
            target: input.target.clone(),
            label,
            position,
            created_at: now(),
        };
        // Hai request ghim cùng đích cùng lúc: khoá duy nhất giữ một dòng, bên sau không ghi gì.
        let write = tenant.db().begin_write().await?;
        write
            .insert(row)
            .on_conflict_do_nothing([
                PinRow::TENANT_ID.key(),
                PinRow::USER_ID.key(),
                PinRow::TARGET.key(),
            ])
            .exec()
            .await?;
        let stored = write
            .find::<PinRow>()
            .filter(PinRow::USER_ID.eq(user_id))
            .filter(PinRow::TARGET.eq(input.target))
            .one()
            .await?
            .ok_or_else(not_found)?;
        write.commit().await?;
        let created = stored.id == id;
        Ok((self.view(stored, language).ok_or_else(not_found)?, created))
    }

    pub(crate) async fn unpin(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let write = tenant.db().begin_write().await?;
        let deleted = write
            .delete::<PinRow>()
            .filter(PinRow::ID.eq(id))
            .filter(PinRow::USER_ID.eq(principal.user_id()))
            .exec()
            .await?;
        write.commit().await?;
        if deleted == 0 {
            return Err(not_found());
        }
        Ok(())
    }

    /// Reorders: `ids` must be exactly all of the caller's pins, each once.
    pub(crate) async fn reorder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
        language: Language,
    ) -> Result<Vec<Pin>, Error> {
        let user_id = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        let rows = self.rows(&transaction, user_id).await?;
        let mut sent = ids.to_vec();
        sent.sort();
        sent.dedup();
        let mut kept: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        kept.sort();
        if sent.len() != ids.len() || sent != kept {
            return Err(Error::validation(vec![FieldError::new(
                "ids",
                "invalid",
                "must list every one of your pins exactly once",
            )]));
        }
        for (index, id) in ids.iter().enumerate() {
            let position = <i32 as TryFrom<usize>>::try_from(index + 1).map_err(Error::internal)?;
            transaction
                .update::<PinRow>()
                .set(PinRow::POSITION, position)
                .filter(PinRow::ID.eq(*id))
                .filter(PinRow::USER_ID.eq(user_id))
                .exec()
                .await?;
        }
        transaction.commit().await?;
        self.list(tenant, principal, language).await
    }
}

/// Personal data export: the user's pins.
pub(crate) async fn export_user(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let rows = tenant
        .db()
        .read()
        .find::<PinRow>()
        .filter(PinRow::USER_ID.eq(user_id))
        .order_asc(PinRow::POSITION)
        .all()
        .await?;
    let pins: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "kind": row.kind,
                "target": row.target,
                "label": row.label,
                "created_at": row.created_at,
            })
        })
        .collect();
    Ok(Value::Array(pins))
}

/// Account deleted: deletes that person's pins.
pub(crate) async fn forget_user(tenant: &TenantContext, user_id: Uuid) -> Result<u64, Error> {
    let write = tenant.db().begin_write().await?;
    let deleted = write.delete::<PinRow>().filter(PinRow::USER_ID.eq(user_id)).exec().await?;
    write.commit().await?;
    Ok(deleted)
}

// --- REST -----------------------------------------------------------------------------------

/// List my pins.
///
/// Requires signing in, no permission: the caller's own pins in this tenant (at most 20), in
/// display order (`order=desc` reverses it); paged with `limit` / `cursor`. A pinned screen whose
/// module is gone is left out, so a page may hold fewer pins than `limit`.
#[utoipa::path(
    get,
    path = "/pins",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_my_pins",
    security(("bearer" = [])),
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the caller's pins, in display order.", body = Page<Pin>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_pins(
    State(state): State<Arc<PinsState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<Pin>, Error> {
    let page = PageRequest::try_from(page)?;
    state.page(&tenant, &principal, language, &page).await
}

/// Pin a screen or a record.
///
/// Requires signing in, no permission. Pinning a target already pinned returns that pin with
/// `200`, so sending it again is safe. A user keeps at most 20 pins per tenant. Opening a pinned
/// record still goes through the record's own permission check.
#[utoipa::path(
    post,
    path = "/pins",
    extensions(("x-permissions" = json!([]))),
    operation_id = "create_my_pin",
    security(("bearer" = [])),
    request_body = PinInput,
    responses(
        (status = 201, description = "Pinned; the new pin is last.", body = Data<Pin>, headers(("Location" = String, description = "Path of the new pin."))),
        (status = 200, description = "The target was already pinned; the existing pin.", body = Data<Pin>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 409, description = "The caller already has 20 pins; unpin one first. Code `kernel.pin_limit_reached`.", body = Problem),
        (status = 422, description = "`kind`, `target` or `label` is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_pin(
    State(state): State<Arc<PinsState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    crate::http::ValidJson(input): crate::http::ValidJson<PinInput>,
) -> Result<Response, Error> {
    let (pin, created) = state.pin(&tenant, &principal, input, language).await?;
    if created {
        Ok(Created::new(format!("/api/v1/me/pins/{}", pin.id), pin).into_response())
    } else {
        Ok(Data { data: pin }.into_response())
    }
}

/// Reorder my pins.
///
/// Requires signing in, no permission. Send the ids of all of your pins in the wanted order.
#[utoipa::path(
    put,
    path = "/pins/order",
    extensions(("x-permissions" = json!([]))),
    operation_id = "reorder_my_pins",
    security(("bearer" = [])),
    request_body = PinOrder,
    responses(
        (status = 200, description = "The pins in their new order.", body = Data<Vec<Pin>>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "`ids` is not exactly the set of the caller's pins; see `errors`.", body = Problem),
    )
)]
async fn reorder_pins(
    State(state): State<Arc<PinsState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    crate::http::ValidJson(input): crate::http::ValidJson<PinOrder>,
) -> Result<Data<Vec<Pin>>, Error> {
    Ok(Data { data: state.reorder(&tenant, &principal, &input.ids, language).await? })
}

/// Unpin.
///
/// Requires signing in, no permission; only the caller's own pins.
#[utoipa::path(
    delete,
    path = "/pins/{id}",
    extensions(("x-permissions" = json!([]))),
    operation_id = "delete_my_pin",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the pin.")),
    responses(
        (status = 204, description = "Unpinned."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "The caller has no pin with this id. Code `kernel.pin_not_found`.", body = Problem),
    )
)]
async fn delete_pin(
    State(state): State<Arc<PinsState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Error> {
    state.unpin(&tenant, &principal, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Routes under `/api/v1/me`.
pub(crate) fn routes(state: PinsState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_pins, create_pin))
        .routes(routes!(reorder_pins))
        .routes(routes!(delete_pin))
        .with_state(Arc::new(state))
}

// --- Migration ------------------------------------------------------------------------------

/// Table `kernel_pins`.
pub(crate) struct CreatePins;

impl crate::migration::Migration for CreatePins {
    fn name(&self) -> &'static str {
        "m0030_create_pins"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("target", 200))
                .column(schema::string_len_null("label", 800))
                .column(schema::integer("position"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("kernel_pins_user_target").on(TABLE, ["tenant_id", "user_id", "target"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
