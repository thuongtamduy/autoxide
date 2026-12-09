//! Permission explanations (step 51 P11): `POST /api/v1/me/can` takes up to 50 pairs (permission,
//! node) and returns, for each pair, whether it is allowed and **why not** — so the UI can show the reason a
//! button is locked instead of hiding it. The result uses the real check functions (the plan's
//! `module_enabled`, `Principal::require_at`), in the same order as a real request: module enabled first,
//! permission after.
//!
//! Reasons: `unknown_permission` (no such permission), `module_not_enabled` (the tenant's plan does not
//! include the module, with `required_module`), `feature_not_in_plan` (the action needs a plan feature that
//! is missing, with `required_feature`), `quota_exceeded` (the usage limit is used up, with `limit`, `used`,
//! `max`), `missing_permission` (the caller has no permission at that node). The three plan reasons come with
//! `upgrade_to`: codes of the plans on sale that would unlock this action (answered by the `plans` module).

use std::sync::Arc;

use axum::extract::State;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgTarget, PermissionCatalog, Principal};
use crate::entitlement::{EntitlementsHandle, PlanNeed};
use crate::error::{Error, FieldError};
use crate::http::ValidJson;
use crate::response::{Data, Problem};
use crate::tenancy::{OrgId, TenantContext, root_of};

/// Ask at most this many pairs per call.
const MAX_CHECKS: usize = 50;

/// One question: may I use `permission` at `org_id`?
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct CanCheck {
    #[schema(example = "content.publish")]
    pub permission: String,
    /// The organization unit; omitted: the whole tenant.
    #[serde(default)]
    pub org_id: Option<Uuid>,
    /// A plan feature the action needs (as a navigation item's `required_feature`), e.g. `shop.pos`.
    #[serde(default)]
    pub feature: Option<String>,
    /// A counted limit the action uses one more of, e.g. `kernel.custom_fields`.
    #[serde(default)]
    pub limit: Option<String>,
}

/// The questions.
#[derive(Debug, Clone, Deserialize, ToSchema, crate::http::Validate)]
#[serde(deny_unknown_fields)]
pub(crate) struct CanRequest {
    /// 1 to 50 questions.
    pub checks: Vec<CanCheck>,
}

/// The answer to one question.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct CanAnswer {
    pub permission: String,
    pub org_id: Option<Uuid>,
    pub allowed: bool,
    /// Why not: `unknown_permission`, `module_not_enabled` (the tenant's plan does not include the
    /// module), `feature_not_in_plan`, `quota_exceeded` or `missing_permission` (none of your
    /// roles grants it at this unit).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// With `module_not_enabled`: the module the plan must include.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_module: Option<String>,
    /// With `feature_not_in_plan`: the feature the plan must include.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_feature: Option<String>,
    /// With `quota_exceeded`: the limit, how much is used and the most allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// With a plan reason: codes of the plans on sale that would allow it (empty when unknown).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub upgrade_to: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct CanState {
    pub permissions: PermissionCatalog,
    pub entitlements: EntitlementsHandle,
}

/// Ask what you may do, and why not.
///
/// Any signed-in user. For each `{permission, org_id, feature?, limit?}` (up to 50), says whether
/// you may use it there and, when not, the reason — the same checks a real request makes, in the
/// same order: the module must be in the tenant's plan, then the `feature` (when sent), then one of
/// your roles must grant the permission at that unit, then one more of the counted `limit` must fit
/// (when sent and it is a limit of the same module; usage is shown only to callers who hold the
/// permission). Plan reasons come with `upgrade_to`. Use it to show why a button is
/// disabled, and what unlocks it, instead of hiding it.
#[utoipa::path(
    post,
    path = "/can",
    extensions(("x-permissions" = json!([]))),
    operation_id = "check_my_permissions",
    security(("bearer" = [])),
    request_body = CanRequest,
    responses(
        (status = 200, description = "One answer per question, in order.", body = Data<Vec<CanAnswer>>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "No question or more than 50; see `errors`.", body = Problem),
    )
)]
async fn check_my_permissions(
    State(state): State<Arc<CanState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CanRequest>,
) -> Result<Data<Vec<CanAnswer>>, Error> {
    if input.checks.is_empty() || input.checks.len() > MAX_CHECKS {
        return Err(Error::validation(vec![
            FieldError::new("checks", "invalid", "must hold 1 to {max} questions")
                .with_param("max", MAX_CHECKS),
        ]));
    }
    let read = tenant.database().read();
    let snapshot = state.entitlements.snapshot(tenant.id()).await?;
    // Cấp theo hằng chứ không theo số người gọi gửi: số câu đã chặn ≤ `MAX_CHECKS` ở trên, nhưng bộ quét mã không
    // thấy đoạn chặn đó và báo "kích thước cấp phát do người dùng điều khiển".
    let mut answers = Vec::with_capacity(MAX_CHECKS);
    let mut counted: std::collections::HashMap<String, Option<i64>> =
        std::collections::HashMap::new();
    for check in input.checks {
        let mut answer = CanAnswer {
            permission: check.permission.clone(),
            org_id: check.org_id,
            allowed: false,
            reason: None,
            required_module: None,
            required_feature: None,
            limit: None,
            used: None,
            max: None,
            upgrade_to: Vec::new(),
        };
        let Some(permission) =
            state.permissions.iter().find(|known| known.name() == check.permission).cloned()
        else {
            answer.reason = Some("unknown_permission".to_owned());
            answers.push(answer);
            continue;
        };
        let module = permission.name().split('.').next().unwrap_or_default();
        if !state.entitlements.module_enabled(tenant.id(), module).await? {
            answer.reason = Some("module_not_enabled".to_owned());
            answer.required_module = Some(module.to_owned());
            answer.upgrade_to =
                state.entitlements.plans_offering(tenant.id(), &PlanNeed::module(module)).await?;
            answers.push(answer);
            continue;
        }
        if let Some(feature) = check.feature.as_deref()
            && !snapshot.has_feature(feature)
        {
            answer.reason = Some("feature_not_in_plan".to_owned());
            answer.required_feature = Some(feature.to_owned());
            answer.upgrade_to =
                state.entitlements.plans_offering(tenant.id(), &PlanNeed::feature(feature)).await?;
            answers.push(answer);
            continue;
        }
        // Permission trước hạn mức, như endpoint thật (handler kiểm quyền rồi mới giữ suất): người không có quyền
        // nhận `missing_permission`, không thấy lượng đang dùng của khách.
        let target =
            OrgTarget::new(check.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid), None);
        if principal.require_at(&crate::db::Raw::of(read), &permission, target).await.is_err() {
            answer.reason = Some("missing_permission".to_owned());
            answers.push(answer);
            continue;
        }
        // Chỉ hạn mức của chính module đó (`<module>.…`): hạn mức khác không gắn với permission này, nên người có một
        // permission bất kỳ không đọc được lượng dùng của mọi hạn mức qua câu hỏi này.
        if let Some(limit) = check.limit.as_deref()
            && limit.strip_prefix(module).is_some_and(|rest| rest.starts_with('.'))
            && let Some(max) = snapshot.limit(limit)
        {
            // Lượng đang dùng thật do module của hạn mức đếm; không có bộ đếm thì không kết luận. Mỗi hạn mức đếm
            // một lần cho cả request (mỗi lần đếm có thể là một câu `COUNT`).
            let used = match counted.get(limit) {
                Some(used) => *used,
                None => {
                    let used = match state.entitlements.catalog().counter(limit) {
                        Some(counter) => Some(counter.count(&tenant).await?),
                        None => None,
                    };
                    counted.insert(limit.to_owned(), used);
                    used
                }
            };
            if let Some(used) = used
                && used >= max
            {
                answer.reason = Some("quota_exceeded".to_owned());
                answer.limit = Some(limit.to_owned());
                answer.used = Some(used);
                answer.max = Some(max);
                answer.upgrade_to = state
                    .entitlements
                    .plans_offering(tenant.id(), &PlanNeed::limit(limit, max))
                    .await?;
                answers.push(answer);
                continue;
            }
        }
        answer.allowed = true;
        answers.push(answer);
    }
    Ok(Data { data: answers })
}

/// Routes under `/api/v1/me`.
pub(crate) fn routes(state: CanState) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(check_my_permissions)).with_state(Arc::new(state))
}
