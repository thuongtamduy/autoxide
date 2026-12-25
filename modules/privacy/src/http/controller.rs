//! Hồ sơ pháp nhân của khách cho mục đích bảo vệ dữ liệu cá nhân.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::version::Precondition;
use autoxide_kernel::version::Tagged;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::controller::ControllerInput;
use crate::entity::Controller;
use crate::permissions::{DOSSIERS_MANAGE, DOSSIERS_READ};
use crate::service::PrivacyService;

/// The tenant's legal-entity profile, as the personal data forms (Decree 356/2025/ND-CP, Forms 09 and 10) ask for the
/// controller. It replaces the whole profile: an omitted text means "not given".
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControllerRequest {
    /// Name of the organisation, 1 to 200 characters.
    #[schema(example = "Example Trading Co., Ltd.")]
    pub name: String,
    /// Enterprise or tax code, up to 50 characters.
    #[serde(default)]
    #[schema(example = "0101234567")]
    pub tax_code: String,
    /// Address of the head office, up to 500 characters.
    #[serde(default)]
    pub address: String,
    /// Legal representative, up to 200 characters.
    #[serde(default)]
    pub representative: String,
    /// Contact details of the organisation (phone, email), up to 500 characters.
    #[serde(default)]
    pub contact: String,
    /// Unit or staff in charge of personal data protection (name, title), up to 500 characters.
    #[serde(default)]
    pub protection_unit: String,
    /// Contact details of that unit or staff (phone, email), up to 500 characters.
    #[serde(default)]
    pub protection_contact: String,
}

impl From<ControllerRequest> for ControllerInput {
    fn from(input: ControllerRequest) -> Self {
        ControllerInput {
            name: input.name,
            tax_code: input.tax_code,
            address: input.address,
            representative: input.representative,
            contact: input.contact,
            protection_unit: input.protection_unit,
            protection_contact: input.protection_contact,
        }
    }
}

/// The tenant's legal-entity profile for personal data protection.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct ControllerResponse {
    pub id: Uuid,
    pub name: String,
    /// Enterprise or tax code; empty when not given.
    pub tax_code: String,
    pub address: String,
    pub representative: String,
    pub contact: String,
    /// Unit or staff in charge of personal data protection.
    pub protection_unit: String,
    pub protection_contact: String,
    /// Who made the last change.
    pub updated_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Version of the profile (it changes with every edit): the `ETag` of the REST responses. Send it back as `version`
    /// of the MCP tool `set_controller_profile`.
    #[schema(example = "1796112000000000")]
    pub version: String,
}

impl From<Controller> for ControllerResponse {
    fn from(controller: Controller) -> Self {
        ControllerResponse {
            id: controller.id,
            name: controller.name,
            tax_code: controller.tax_code,
            address: controller.address,
            representative: controller.representative,
            contact: controller.contact,
            protection_unit: controller.protection_unit,
            protection_contact: controller.protection_contact,
            updated_by: controller.updated_by,
            created_at: controller.created_at,
            updated_at: controller.updated_at,
            version: autoxide_kernel::unstable::version::text(controller.updated_at),
        }
    }
}

/// Get the legal-entity profile.
///
/// The organisation's own details that fill the controller line and the data protection contact of a new dossier
/// (`prefill: true`). Requires `privacy.dossiers.read` for the whole tenant.
#[endpoint(
    get,
    path = "/controller",
    permission = "privacy.dossiers.read",
    responses(
        (status = 200, description = "The profile.", body = Data<ControllerResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.read` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "The profile was never set; code `privacy.controller_not_set`. Set it with `PUT /api/v1/privacy/controller`.", body = Problem),
    )
)]
pub(super) async fn get_controller(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Tagged<ControllerResponse>, Error> {
    principal.require(&DOSSIERS_READ)?;
    let controller = service.get_controller(&tenant, &principal).await?;
    Ok(Tagged { version: controller.updated_at, data: controller.into() })
}

/// Set the legal-entity profile.
///
/// Creates the profile or replaces it as a whole; sending the stored values again changes nothing. Dossiers read it
/// only when they are started with `prefill: true`: a dossier already started or completed keeps the details it was
/// made with. Requires `privacy.dossiers.manage` for the whole tenant.
#[endpoint(
    put,
    path = "/controller",
    permission = "privacy.dossiers.manage",
    params(
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the profile since; otherwise `412`."),
        ("If-None-Match" = Option<String>, Header, description = "`*`: there was no profile when you looked. When given, the profile is set only if there is still none; otherwise `412`."),
    ),
    request_body = ControllerRequest,
    responses(
        (status = 200, description = "The profile after the change.", body = Data<ControllerResponse>, etag),
        (status = 403, description = "Missing permission `privacy.dossiers.manage` (`permission_denied`), or held only below the root unit (`org_out_of_scope`).", body = Problem),
        (status = 412, description = "The profile is not what `If-Match` or `If-None-Match` says you saw: it changed, or was first set, since; code `precondition_failed`. With `privacy.dossiers.read`, the body's `current` is the profile as it is now and `ETag` its version: merge your change and retry with it.", body = Problem),
        (status = 422, description = "A value is invalid, or `If-None-Match` is not `*`; see `errors`.", body = Problem),
    )
)]
pub(super) async fn set_controller(
    State(service): State<Arc<PrivacyService>>,
    tenant: TenantContext,
    principal: Principal,
    seen: Precondition,
    ValidJson(input): ValidJson<ControllerRequest>,
) -> Result<Tagged<ControllerResponse>, Error> {
    principal.require(&DOSSIERS_MANAGE)?;
    let controller = service.set_controller(&tenant, &principal, input.into(), seen).await?;
    Ok(Tagged { version: controller.updated_at, data: controller.into() })
}
