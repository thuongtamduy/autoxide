//! Tool MCP của tài khoản dịch vụ: cùng service và permission với `/api/v1/auth/service-accounts`. Không có tool tạo API
//! key: key cần phiên đăng nhập vừa xác nhận lại của một người.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::HttpState;
use crate::http::service_accounts::ServiceAccountResponse;
use crate::permissions::{SERVICE_ACCOUNTS_MANAGE, SERVICE_ACCOUNTS_READ};
use crate::service_account::ServiceAccountChanges;

/// A service account to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServiceAccountIdInput {
    /// Id of the service account.
    id: Uuid,
}

/// A service account to create.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateServiceAccountInput {
    /// What the service account is for, 1 to 200 characters.
    name: String,
}

/// Changes to a service account; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateServiceAccountInput {
    /// Id of the service account.
    id: Uuid,
    /// New name, 1 to 200 characters.
    name: Option<String>,
    /// `true` disables it and revokes all its API keys at once; `false` enables it (old keys do not come back).
    disabled: Option<bool>,
    /// The version of the service account you read (its `updated_at`, the `ETag` of REST). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (list, get, create, update) = (state.clone(), state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "list_service_accounts",
            "List service accounts (identities that are not people and act only through their API keys), newest \
             first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let state = list.clone();
                async move {
                    let page = state.service_accounts().list(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<ServiceAccountResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SERVICE_ACCOUNTS_READ)
        .read_only(),
        Tool::new(
            "get_service_account",
            "Get one service account. Its roles: `list_memberships` with its id as `user_id`.",
            move |tenant: TenantContext, principal: Principal, input: ServiceAccountIdInput| {
                let state = get.clone();
                async move {
                    let account = state.service_accounts().get(&tenant, &principal, input.id).await?;
                    Ok::<ServiceAccountResponse, Error>(account.into())
                }
            },
        )
        .requires(SERVICE_ACCOUNTS_READ)
        .read_only(),
        Tool::new(
            "create_service_account",
            "Create a service account with no role; give it roles with `set_memberships` (never `admin` or a role \
             that requires two-step sign-in). A person creates its API keys over REST. At most 50 per tenant.",
            move |tenant: TenantContext, principal: Principal, input: CreateServiceAccountInput| {
                let state = create.clone();
                async move {
                    let account =
                        state.service_accounts().create(&tenant, &principal, input.name).await?;
                    Ok::<ServiceAccountResponse, Error>(account.into())
                }
            },
        )
        .requires(SERVICE_ACCOUNTS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "update_service_account",
            "Rename, disable or enable a service account. Disabling revokes all its API keys at once.",
            move |tenant: TenantContext, principal: Principal, input: UpdateServiceAccountInput| {
                let state = update.clone();
                async move {
                    let expected = super::expected(input.version.as_deref())?;
                    let changes = ServiceAccountChanges { name: input.name, disabled: input.disabled };
                    let account = state
                        .service_accounts()
                        .update(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    Ok::<ServiceAccountResponse, Error>(account.into())
                }
            },
        )
        .idempotent()
        .requires(SERVICE_ACCOUNTS_MANAGE)
        .requires_approval_for_agent(),
    ]
}
