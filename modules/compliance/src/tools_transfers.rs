//! Tool MCP của sổ bên xử lý và hồ sơ chuyển dữ liệu ra nước ngoài (G22 mục 5): cùng service, cùng permission với
//! REST. Chỉ đọc: khai báo và ghi hồ sơ là việc của người quản trị qua REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;

use crate::permissions::PRIVACY_READ;
use crate::service::ComplianceService;
use crate::tools::NaturalPageInput;

pub(crate) fn all(service: &Arc<ComplianceService>) -> Vec<Tool> {
    let (list, draft) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "processors",
            "The parties that receive the tenant's personal data (AI provider, mail server, file storage, \
             carriers, webhook endpoints, tracking tags), their country, whether it is a transfer abroad and when \
             the impact assessment naming them is due; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: NaturalPageInput| {
                let service = list.clone();
                async move { service.list_processors(&tenant, &principal, &input.page()?).await }
            },
        )
        .requires(PRIVACY_READ)
        .read_only(),
        Tool::new(
            "transfer_assessment",
            "A draft of the parts of the transfer impact assessment (Vietnam: Form 09) the server knows: kinds of \
             transfer and data, groups of people, recipients abroad, when the filing is due.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = draft.clone();
                async move { service.transfer_assessment(&tenant, &principal).await }
            },
        )
        .requires(PRIVACY_READ)
        .read_only(),
    ]
}
