//! Plan-based gating layer for a module's REST routes: wraps each module's router when
//! mounted under `/api/v1/<module>`; counts requests for the `kernel.api_requests` quota in every module,
//! and blocks only in modules that are not `always_enabled`.
//!
//! - The tenant's plan lacks the module: 403 `module_not_enabled`;
//! - the tenant is read-only due to its subscription (suspended / cancelled): write requests (`POST`,
//!   `PUT`, `PATCH`, `DELETE`) get 403 `tenant_read_only`; reads still pass, and so do routes marked with
//!   `Routes::allowed_while_read_only` (what the law requires at any time);
//! - the tenant's `kernel.api_requests` quota is used up: 429 `quota_exhausted`.
//!
//! In this order, the same as MCP: refusals that do not go away by waiting come before the 429.
//!
//! Two layers, with the agent-approval layer between them: [`gate`] refuses before the approval layer, so a command the
//! plan refuses neither asks a person nor uses an approval up; [`count`] counts right before the handler, so a command
//! that waits for approval (`202`) or that the approval layer refuses is not counted.
//!
//! Only signed-in callers are counted and held to the quota, against the tenant they act in (see
//! `tenant_rate_limit::budget_tenant`); a request refused by the rate limit per tenant is not counted. Each command of
//! a sync batch and each GraphQL field goes through these layers itself and counts as one request. The request's tenant
//! for the plan checks is resolved with the same extractor the handlers use (the result is cached in the
//! request, so handlers do not resolve it again). If it cannot be resolved (a public route without a
//! tenant...), the request passes through: the handler returns its own error. So does a request to an inbound webhook, whose
//! address names its tenant: its handler checks that tenant's plan.

use axum::extract::Request;
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::entitlement::{EntitlementsHandle, TenantAccess, module_not_enabled};
use crate::tenancy::SignedInTenant;

/// On a request [`gate`] let through: the tenant whose `kernel.api_requests` quota it uses, for [`count`].
#[derive(Clone, Copy)]
struct Budget(SignedInTenant);

/// Refuses what the tenant's plan does not allow (see the module documentation).
pub(crate) async fn gate(
    entitlements: EntitlementsHandle,
    module: &'static str,
    always_enabled: bool,
    request: Request,
    next: Next,
) -> Response {
    // Webhook nhận vào: khách nằm trong địa chỉ, không phải khách theo `Host`, và handler tự hỏi gói của khách đó. Giải khách ở
    // đây còn có thể chờ database, trong lúc request vẫn bị trần chung theo địa chỉ gọi đếm: một đợt thông báo thật bị 429.
    let own_tenant = request.extensions().get::<super::route_marks::TenantInAddress>().is_some();
    if own_tenant || !entitlements.is_enforced() {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    // Khách chịu hạn mức `kernel.api_requests` của request này: chỉ người gọi đã xác thực, vào khách họ làm
    // việc (của mình hay khách đã uỷ quyền).
    // Request ẩn danh nêu tên khách không làm cạn, cũng không bị chặn bởi, lượng của khách đó; nhân sự nền tảng
    // và quyền hỗ trợ cũng vậy, để hỗ trợ được khách đã hết lượng.
    let budget = match super::tenant_rate_limit::signed_in(&mut parts).await {
        Ok(principal) => principal.as_ref().and_then(super::tenant_rate_limit::budget_tenant),
        Err(error) => return error.into_response(),
    };
    if let Ok(tenant) = crate::tenancy::request::tenant(&mut parts).await
        && !always_enabled
    {
        let snapshot = match entitlements.snapshot(tenant.id()).await {
            Ok(snapshot) => snapshot,
            Err(error) => return error.into_response(),
        };
        if !snapshot.has_module(module) {
            metrics::counter!("entitlement_denials_total", "kind" => "module").increment(1);
            // Trạng thái gói sẽ qua: lớp idempotency không giữ lời từ chối, gửi lại cùng key sau khi gói đổi thì chạy.
            return module_not_enabled(module).into_response();
        }
        let writes = !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
            && parts.extensions.get::<crate::tenancy::AllowedWhileReadOnly>().is_none();
        if writes && snapshot.access == TenantAccess::ReadOnly {
            metrics::counter!("entitlement_denials_total", "kind" => "read_only").increment(1);
            return crate::tenancy::errors::tenant_read_only().into_response();
        }
    }
    // Hết lượng request của kỳ (gói đặt mức tối đa): chặn mọi module, kể cả module nền; chỉ module của chính kernel
    // vẫn chạy (xem gói, khách, menu; đăng nhập là request ẩn danh nên không bị tính). Kiểm SAU các lỗi không tự hết
    // (module ngoài gói, khách chỉ đọc), cùng thứ tự với MCP: 429 hứa "thử lại sau là được".
    if !entitlements.quota_exempt(module)
        && let Some(wait) = budget.and_then(|budget| entitlements.request_quota_wait(budget))
    {
        return crate::entitlement::quota_exhausted(crate::entitlement::API_REQUESTS.key(), wait)
            .into_response();
    }
    if let Some(budget) = budget {
        parts.extensions.insert(Budget(budget));
    }
    next.run(Request::from_parts(parts, body)).await
}

/// Counts a request [`gate`] let through, right before the handler runs.
// Đếm sau mọi lớp có thể từ chối (giới hạn theo khách, permission, gói, duyệt của agent): request bị từ chối hay còn chờ
// người duyệt không tiêu lượng của gói, nên agent retry qua 429 hay hỏi lại một lệnh chưa duyệt không đốt hạn mức.
pub(crate) async fn count(
    entitlements: EntitlementsHandle,
    request: Request,
    next: Next,
) -> Response {
    if let Some(Budget(budget)) = request.extensions().get::<Budget>().copied() {
        entitlements.count_request(budget);
    }
    next.run(request).await
}
