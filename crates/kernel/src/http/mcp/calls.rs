//! The checks and the run of a tool call shared by `tools/call`, elicitation and background tasks: permission and
//! step-up, the tenant's read-only state, the `kernel.api_requests` quota, approval.

use serde_json::Value;

use crate::access::Principal;
use crate::error::Error;
use crate::mcp::Tool;
use crate::tenancy::{SignedInTenant, TenantContext};

/// Runs a tool after the checks of [`precheck`]. `budget`: the tenant whose `kernel.api_requests` quota the call uses
/// (see `tenant_rate_limit::budget_tenant`) — like REST, it is counted only once every check let the call through;
/// `None` neither counts nor refuses.
pub(crate) async fn call_tool(
    entitlements: &crate::entitlement::EntitlementsHandle,
    tool: &Tool,
    tenant: TenantContext,
    principal: Principal,
    arguments: Value,
    budget: Option<SignedInTenant>,
) -> Result<Value, Error> {
    precheck(entitlements, tool, &tenant, &principal, &arguments, budget).await?;
    if let Some(budget) = budget {
        entitlements.count_request(budget);
    }
    // Span của tool mang khách; tên tool là tập cố định do code khai.
    let span = tracing::info_span!("mcp_tool", tool = tool.name(), tenant_id = %tenant.id());
    tracing::Instrument::instrument(tool.call(tenant, principal, arguments), span).await
}

/// The `kernel.api_requests` quota of a read of `module` (a resource, a prompt): refused once it is used up
/// ([`check_quota`]), otherwise counted. `None` neither counts nor refuses.
pub(super) fn charge_quota(
    entitlements: &crate::entitlement::EntitlementsHandle,
    module: &str,
    budget: Option<SignedInTenant>,
) -> Result<(), Error> {
    check_quota(entitlements, module, budget)?;
    if let Some(budget) = budget {
        entitlements.count_request(budget);
    }
    Ok(())
}

/// Refuses a call into `module` with `quota_exhausted` once the period's requests of `budget` are used up (the kernel's
/// own modules keep running, as in REST); counts nothing.
fn check_quota(
    entitlements: &crate::entitlement::EntitlementsHandle,
    module: &str,
    budget: Option<SignedInTenant>,
) -> Result<(), Error> {
    if entitlements.is_enforced()
        && !entitlements.quota_exempt(module)
        && let Some(wait) = budget.and_then(|budget| entitlements.request_quota_wait(budget))
    {
        return Err(crate::entitlement::quota_exhausted(
            crate::entitlement::API_REQUESTS.key(),
            wait,
        ));
    }
    Ok(())
}

/// The checks a call must pass before anything runs — and before the user is asked for missing input: the
/// permission and its re-confirmation (step-up), the tenant's read-only state, its request quota, then a person's approval
/// for an agent. Same refusals in the same order as REST: an agent is not sent to ask a person for a command the quota
/// refuses anyway.
pub(crate) async fn precheck(
    entitlements: &crate::entitlement::EntitlementsHandle,
    tool: &Tool,
    tenant: &TenantContext,
    principal: &Principal,
    arguments: &Value,
    budget: Option<SignedInTenant>,
) -> Result<(), Error> {
    // Như REST: permission nhạy cảm cần xác nhận lại gần đây (step-up), không chỉ "có permission".
    tool.authorize(principal)?;
    let module = tool.name().split('.').next().unwrap_or_default();
    // Thứ tự như REST: khách chỉ đọc (REST từ chối ngay lúc lấy khách của request; tool đọc và tool đánh dấu
    // `allowed_while_read_only` vẫn chạy), hết lượng request; duyệt của agent sau cùng.
    if tenant.read_only() && !tool.runs_while_read_only() {
        return Err(crate::tenancy::errors::tenant_read_only());
    }
    check_quota(entitlements, module, budget)?;
    tool.check_approval(principal, arguments)
}
