//! Xuất dữ liệu thông báo khuyến mại theo từng nơi nhận, JSON hay CSV.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Download, Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::http::NoStore;
use serde::Deserialize;
use uuid::Uuid;

use crate::http::admin::csv_response;
use crate::notices::NoticeExport;
use crate::permissions::COMPLIANCE;
use crate::service::PromotionsService;

// Một trong hai: JSON (`Ok`) hay tệp CSV (`Err`). `Result` ở đây không phải lỗi — lớp HTTP trả được cả hai nhánh
// (cả hai đều thành response), nên dùng nó làm kiểu "hoặc cái này hoặc cái kia" mà không cần kiểu mới.
type JsonOrCsv = Result<Data<NoticeExport>, NoStore<Download>>;

pub(crate) fn routes(service: Arc<PromotionsService>) -> Routes {
    routes![export_notice,].with_state(service)
}

/// Format of an export.
#[derive(Debug, Clone, Copy, Default, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PromotionsExportFormat)]
pub(crate) enum ExportFormat {
    #[default]
    Json,
    Csv,
}

/// Format of the notice export.
#[derive(Debug, Deserialize, Params)]
pub(crate) struct ExportQuery {
    /// `json` (default) or `csv` (one line per authority, safe to open in a spreadsheet).
    #[param(inline)]
    pub format: Option<ExportFormat>,
}

/// Export the data of a promotion notice, one entry per authority.
///
/// Requires `promotions.compliance` and `promotions.read`. For each authority that must be told
/// of the promotion under the rules in force on its start day (e.g. `province:79`, the
/// Department of Industry and Trade of that province): whether a notice is required, the last day
/// to submit, the legal basis and what was recorded with
/// `PATCH /api/v1/promotions/{id}/notices/{authority_code}`. People submit the notice; this only
/// prepares the data. `rules_found` is `false` when no law data is in force for the promotion.
#[endpoint(
    get,
    path = "/promotions/{id}/notice-export",
    permission = ["promotions.compliance", "promotions.read"],
    operation_id = "export_promotion_notice",
    params(("id" = Uuid, Path, description = "Id of the promotion."), ExportQuery),
    responses(
        (status = 200, description = "The notice data: JSON (`format=json`) or a CSV file (`format=csv`).", content(
            (Data<NoticeExport> = "application/json"),
            (String = "text/csv"),
        )),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing `promotions.compliance` or `promotions.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such promotion in your scope; code `promotions.not_found`.", body = Problem),
    )
)]
async fn export_notice(
    State(service): State<Arc<PromotionsService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<ExportQuery>,
) -> Result<JsonOrCsv, Error> {
    principal.may_attempt(&COMPLIANCE)?;
    let export = service.notice_export(&tenant, &principal, id).await?;
    Ok(match query.format.unwrap_or_default() {
        ExportFormat::Json => Ok(Data { data: export }),
        ExportFormat::Csv => {
            Err(csv_response(export.to_csv(), &format!("promotion-{id}-notice.csv")))
        }
    })
}
