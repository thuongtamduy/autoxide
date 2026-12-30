//! The checks and the run of a tool call shared by `tools/call`, elicitation and background tasks: permission and
//! step-up, the tenant's read-only state, the `kernel.api_requests` quota, approval.

use serde_json::Value;

use crate::access::Principal;
use crate::error::{Error, ErrorKind};
use crate::mcp::{Tool, Wait};
use crate::ops::approvals::OverMcp;
use crate::tenancy::{SignedInTenant, TenantContext};

/// How a call ended.
pub(crate) struct Ran {
    pub(crate) outcome: Result<Value, Error>,
    /// The approval step refused the call, or the approved call was refused for a permission: the same call may well run
    /// later, so the idempotency layer keeps nothing for its key (as over REST).
    pub(crate) undecided: bool,
}

impl Ran {
    fn refused(error: Error) -> Self {
        Ran { outcome: Err(error), undecided: false }
    }
}

/// Runs a tool after the checks of [`precheck`]. `budget`: the tenant whose `kernel.api_requests` quota the call uses
/// (see `tenant_rate_limit::budget_tenant`) — like REST, it is counted only once every check let the call through;
/// `None` neither counts nor refuses.
pub(crate) async fn call_tool(
    entitlements: &crate::entitlement::EntitlementsHandle,
    approvals: &OverMcp,
    tool: &Tool,
    tenant: TenantContext,
    principal: Principal,
    arguments: Value,
    budget: Option<SignedInTenant>,
) -> Ran {
    if let Err(error) = precheck(entitlements, tool, &tenant, &principal, &arguments, budget).await
    {
        return Ran::refused(error);
    }
    // Sau mọi kiểm khác và trước khi đếm lượng, như thứ tự lớp của REST: lệnh còn chờ người duyệt chưa chạy.
    let approved = match tool.wait_for(&principal, &arguments) {
        Wait::AskHere => {
            // Đối số tool không đọc được thì duyệt xong cũng không chạy: báo ngay, không làm phiền người duyệt.
            if let Err(error) = tool.check(&arguments) {
                return Ran::refused(error);
            }
            let admitted = approvals.admit(tool, &tenant, principal.clone(), &arguments);
            match Box::pin(admitted).await {
                Ok(admitted) => Some(admitted),
                Err(error) => return Ran { outcome: Err(error), undecided: true },
            }
        }
        Wait::No | Wait::AskOverRest => None,
    };
    let principal = approved.as_ref().map_or(principal, |approved| approved.principal.clone());
    if let Some(budget) = budget {
        entitlements.count_request(budget);
    }
    // Span của tool mang khách; tên tool là tập cố định do code khai.
    let span = tracing::info_span!("mcp_tool", tool = tool.name(), tenant_id = %tenant.id());
    let outcome =
        tracing::Instrument::instrument(tool.call(tenant, principal, arguments), span).await;
    let Some(approved) = approved else { return Ran { outcome, undecided: false } };
    let undecided = outcome
        .as_ref()
        .is_err_and(|error| matches!(error.kind(), ErrorKind::Forbidden | ErrorKind::NotFound));
    Ran { outcome: outcome.map_err(|error| approved.refusal(error)), undecided }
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
/// permission and its re-confirmation (step-up; not of an API key or OAuth client whose call the MCP endpoint asks approval for), the tenant's read-only state, its request quota, then the approval MCP
/// cannot ask for (an agent calling a tool of `requires_approval_for_agent`). Same refusals in the same order as REST: an agent is not sent to ask a person for a command the quota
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
    let wait = tool.wait_for(principal, arguments);
    match wait {
        // Lệnh chờ người duyệt: người duyệt xác nhận lại thay credential không bao giờ xác nhận được (`approvals::decide` đòi với
        // mọi lệnh); đòi cả ở đây thì client OAuth không xin nổi.
        Wait::AskHere => tool.authorize(&principal.clone().asking_approval())?,
        Wait::No | Wait::AskOverRest => tool.authorize(principal)?,
    }
    let module = tool.name().split('.').next().unwrap_or_default();
    // Thứ tự như REST: khách chỉ đọc (REST từ chối ngay lúc lấy khách của request; tool đọc và tool đánh dấu
    // `allowed_while_read_only` vẫn chạy), hết lượng request; duyệt của agent sau cùng.
    if tenant.read_only() && !tool.runs_while_read_only() {
        return Err(crate::tenancy::errors::tenant_read_only());
    }
    check_quota(entitlements, module, budget)?;
    match wait {
        Wait::AskOverRest => Err(tool.approval_required()),
        // Chờ duyệt ngay ở MCP: hỏi người dùng cho đủ đầu vào trước, xin duyệt sau (`call_tool`).
        Wait::No | Wait::AskHere => Ok(()),
    }
}
