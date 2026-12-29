//! Danh sách khách người gọi vào được (`/me/tenants`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![my_tenants]
}

/// A tenant you can work in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyTenantResponse {
    /// Send it in the header `Autoxide-Tenant` to work there.
    id: Uuid,
    #[schema(example = "acme-hanoi")]
    slug: String,
    name: String,
    /// `direct` (your own tenant) or `support` (time-limited platform support access).
    #[schema(example = "direct")]
    access: String,
    /// The support grant; `null` for `direct`.
    access_id: Option<Uuid>,
    /// `true` when you must turn on two-step sign-in (`POST /api/v1/auth/me/mfa/totp`, or add a
    /// passkey) before your roles there work: some of them (`direct`) or all of them (`support`,
    /// which cannot be entered until then) are held back.
    mfa_required: bool,
}

/// List the tenants you can work in.
///
/// Any signed-in user. Your own tenant first, then the ones platform staff may enter through a
/// support grant (send the header `Autoxide-Tenant: <id>` with your usual credentials);
/// `order=desc` reverses the list; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/tenants",
    signed_in,
    operation_id = "list_my_tenants",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the tenants, your own first.", body = Page<MyTenantResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn my_tenants(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<MyTenantResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let tenants = &state.support.tenants;
    // Khách nhà: khách của credential, kể cả khi request đang vào khách khác. Không vào khách khác thì khách nhà chính
    // là khách của request: dùng luôn, không mở qua cửa xuyên khách.
    let home_id = principal.operator_from().unwrap_or(principal.tenant_id());
    let home = if home_id == tenant.id() {
        tenant
    } else {
        tenants.open_other_tenant(home_id, &crate::cross_tenant::HOME_TENANT).await?
    };
    let user_id = principal.user_id();
    let own = state.users.own_account(&home, user_id).await?;
    let mut data = vec![MyTenantResponse {
        id: home.id().as_uuid(),
        slug: home.slug().to_owned(),
        name: home.name().to_owned(),
        access: "direct".to_owned(),
        access_id: None,
        mfa_required: own.is_some_and(|account| account.mfa_pending),
    }];
    // Nhân sự nền tảng: khách có lần cấp quyền vào hỗ trợ còn hạn.
    if principal.realm() == autoxide_kernel::access::Realm::Staff && home.is_platform() {
        for grant in state.support.live_for(user_id, None).await? {
            let target = TenantId::from_uuid(grant.target_tenant_id);
            if data.iter().any(|known| known.id == grant.target_tenant_id) {
                continue;
            }
            let Ok(found) =
                tenants.open_other_tenant(target, &crate::cross_tenant::SUPPORT).await
            else {
                continue;
            };
            let mfa_required = state.support.withheld_by_mfa(user_id, grant.role_id, &found).await?;
            data.push(MyTenantResponse {
                id: found.id().as_uuid(),
                slug: found.slug().to_owned(),
                name: found.name().to_owned(),
                access: "support".to_owned(),
                access_id: Some(grant.id),
                mfa_required,
            });
        }
    }
    // Hai nguồn (khách nhà, lần cấp hỗ trợ), tên mỗi khách tra sổ khách: phân trang trong bộ nhớ. Khoá giữ thứ tự: hạng
    // đường vào (0 nhà, 1 hỗ trợ) rồi id khách — mỗi khách chỉ một dòng. Không có trần cứng; trần mềm là tập của MỘT
    // người: 1 khách nhà + lần cấp hỗ trợ còn hạn của người đó — vài chục dòng trong thực tế.
    page_of(
        data,
        |tenant| {
            let rank = if tenant.access == "direct" { 0 } else { 1 };
            format!("{rank}{}", tenant.id)
        },
        &page,
    )
}
