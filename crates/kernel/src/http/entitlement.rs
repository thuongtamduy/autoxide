//! The `kernel.api_requests` quota on a module's REST routes: wraps each module's router when mounted under
//! `/api/v1/<module>`. Once the tenant's quota is used up: 429 `quota_exhausted`; a write to a tenant that is also
//! read-only gets 403 `tenant_read_only` instead, as over MCP: waiting for the next period would not help.
//!
//! Two layers, with the agent-approval layer between them: [`gate`] refuses before the approval layer, so a command the
//! quota refuses neither asks a person nor uses an approval up; [`count`] counts right before the handler, so a command
//! that waits for approval (`202`) or that the approval layer refuses is not counted.
//!
//! Only signed-in callers are counted and held to the quota, against the tenant they act in (see
//! `tenant_rate_limit::budget_tenant`); a request refused by the rate limit per tenant is not counted. Each command of
//! a sync batch and each GraphQL field goes through these layers itself and counts as one request.

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::entitlement::EntitlementsHandle;
use crate::tenancy::SignedInTenant;

/// On a request [`gate`] let through: the tenant whose `kernel.api_requests` quota it uses, for [`count`].
#[derive(Clone, Copy)]
struct Budget(SignedInTenant);

/// Refuses a request whose tenant has used its quota up (see the module documentation).
pub(crate) async fn gate(
    entitlements: EntitlementsHandle,
    module: &'static str,
    request: Request,
    next: Next,
) -> Response {
    if !entitlements.is_enforced() {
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
    // Hết lượng request của kỳ: chặn mọi module; chỉ module của chính kernel vẫn chạy (xem lượng dùng, khách, menu;
    // đăng nhập là request ẩn danh nên không bị tính).
    if !entitlements.quota_exempt(module)
        && let Some(wait) = budget.and_then(|budget| entitlements.request_quota_wait(budget))
    {
        // Khách còn đang chỉ đọc: báo lỗi không tự hết đó trước, cùng thứ tự với MCP — 429 hứa "thử lại sau là được".
        if let Err(error) = crate::tenancy::request::tenant(&mut parts).await
            && error.code() == "tenant_read_only"
        {
            return error.into_response();
        }
        return crate::entitlement::quota_exhausted(crate::entitlement::API_REQUESTS.key(), wait)
            .into_response();
    }
    if let Some(budget) = budget {
        parts.extensions.insert(Budget(budget));
    }
    next.run(Request::from_parts(parts, body)).await
}

/// Counts a request [`gate`] let through, right before the handler runs.
// Đếm sau mọi lớp có thể từ chối (giới hạn theo khách, permission, hạn mức, duyệt của agent): request bị từ chối hay còn chờ
// người duyệt không tiêu lượng của khách, nên agent retry qua 429 hay hỏi lại một lệnh chưa duyệt không đốt hạn mức.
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
