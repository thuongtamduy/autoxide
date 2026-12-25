//! The checks and the run of a tool call shared by `tools/call`, elicitation and background tasks: permission and
//! step-up, approval, the tenant's plan and read-only state, the `kernel.api_requests` quota.

use serde_json::Value;

use crate::access::Principal;
use crate::error::Error;
use crate::mcp::Tool;
use crate::tenancy::TenantContext;

/// Runs a tool after checking the plan and the tenant's read-only state (no permission check - the caller
/// checks with `Tool::allows`). `budget`: the tenant whose `kernel.api_requests` quota the
/// call uses (see `tenant_rate_limit::budget_tenant`) — like REST, it is refused with `quota_exhausted` once
/// that quota is used up (in a module the plan governs) and counted only when the call gets through the plan's
/// checks; `None` neither counts nor refuses.
pub(crate) async fn call_tool(
    entitlements: &crate::entitlement::EntitlementsHandle,
    tool: &Tool,
    tenant: TenantContext,
    principal: Principal,
    arguments: Value,
    budget: Option<crate::tenancy::SignedInTenant>,
) -> Result<Value, Error> {
    precheck(entitlements, tool, &tenant, &principal, &arguments).await?;
    let module = tool.name().split('.').next().unwrap_or_default();
    charge_quota(entitlements, module, budget)?;
    // Span của tool mang khách; tên tool là tập cố định do code khai.
    let span = tracing::info_span!("mcp_tool", tool = tool.name(), tenant_id = %tenant.id());
    tracing::Instrument::instrument(tool.call(tenant, principal, arguments), span).await
}

/// The `kernel.api_requests` quota of a call into `module`: refused with `quota_exhausted` once the period's
/// requests are used up (the kernel's own modules keep running, as in REST), otherwise counted.
/// `None` neither counts nor refuses.
pub(super) fn charge_quota(
    entitlements: &crate::entitlement::EntitlementsHandle,
    module: &str,
    budget: Option<crate::tenancy::SignedInTenant>,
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
    if let Some(budget) = budget {
        entitlements.count_request(budget);
    }
    Ok(())
}

/// The checks a call must pass before anything runs — and before the user is asked for missing input: the
/// permission and its re-confirmation (step-up), a person's approval for an agent, the tenant's plan, the
/// tenant's read-only state. Same refusals as REST.
pub(crate) async fn precheck(
    entitlements: &crate::entitlement::EntitlementsHandle,
    tool: &Tool,
    tenant: &TenantContext,
    principal: &Principal,
    arguments: &Value,
) -> Result<(), Error> {
    // Như REST: permission nhạy cảm cần xác nhận lại gần đây (step-up), không chỉ "có permission".
    tool.authorize(principal)?;
    tool.check_approval(principal, arguments)?;
    let module = tool.name().split('.').next().unwrap_or_default();
    // Thứ tự như REST: khách chỉ đọc (trạng thái khách — REST từ chối ngay lúc lấy khách của request), module
    // ngoài gói, chỉ đọc do thuê bao; hết lượng request (`call_tool`) kiểm sau cùng.
    if tenant.read_only() && !tool.runs_while_read_only() {
        return Err(crate::tenancy::errors::tenant_read_only());
    }
    // Gói của khách không có module của tool: cùng lỗi như REST.
    let (enabled, plan_read_only) = tool_allowed(entitlements, tool, tenant.id()).await?;
    if !enabled {
        metrics::counter!("entitlement_denials_total", "kind" => "module").increment(1);
        return Err(crate::entitlement::module_not_enabled(module));
    }
    // Khách chỉ đọc (trạng thái khách hay thuê bao): tool đọc và tool đánh dấu `allowed_while_read_only` vẫn chạy, tool
    // ghi khác nhận cùng lỗi như REST.
    if plan_read_only && !tool.runs_while_read_only() {
        return Err(crate::tenancy::errors::tenant_read_only());
    }
    Ok(())
}

/// Whether the tool's module (`<module>.<name>`) may be used by tenant `tenant`, and whether the tenant is
/// read-only due to its subscription. `(true, false)` when no plan applies.
pub(crate) async fn tool_allowed(
    entitlements: &crate::entitlement::EntitlementsHandle,
    tool: &Tool,
    tenant: crate::tenancy::TenantId,
) -> Result<(bool, bool), Error> {
    let module = tool.name().split('.').next().unwrap_or_default();
    module_allowed(entitlements, module, tenant).await
}

/// Whether module `module` may be used by tenant `tenant`, and whether the tenant is read-only due to its
/// subscription.
pub(crate) async fn module_allowed(
    entitlements: &crate::entitlement::EntitlementsHandle,
    module: &str,
    tenant: crate::tenancy::TenantId,
) -> Result<(bool, bool), Error> {
    if !entitlements.is_enforced() || entitlements.catalog().is_always_enabled(module) {
        return Ok((true, false));
    }
    let snapshot = entitlements.snapshot(tenant).await?;
    Ok((snapshot.has_module(module), snapshot.access == crate::entitlement::TenantAccess::ReadOnly))
}
