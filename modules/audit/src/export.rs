//! Định dạng file xuất audit log: NDJSON (mỗi dòng một đối tượng JSON, đúng trường của API) và CSV (một hàng tiêu
//! đề; `before` / `after` / `details` là JSON dạng chữ). Dòng CSV do kernel viết (`unstable::csv`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, Pagination};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::csv::line;
use serde_json::Value;

use crate::http::{AuditEntryResponse, ExportFormat, respond};
use crate::service::{AuditService, ExportLimits, Filter};

/// Một file xuất đã dựng: nội dung, kiểu và tên file.
pub(crate) struct Rendered {
    pub(crate) content: Vec<u8>,
    pub(crate) media_type: &'static str,
    pub(crate) file_name: String,
    pub(crate) entries: u64,
}

/// Xuất và dựng file — chung cho REST (file tải về) và tool MCP (nội dung trong câu trả lời), chỉ khác trần `limits`.
/// Cùng service, cùng kiểm quyền, cùng che và cùng ghi event `audit.log_exported`.
pub(crate) async fn run(
    service: &AuditService,
    tenant: &TenantContext,
    principal: &Principal,
    filter: Filter,
    with_actor: bool,
    format: ExportFormat,
    limits: ExportLimits,
) -> Result<Rendered, Error> {
    let pending = service.export(tenant, principal, filter, limits).await?;
    let page = Page { data: pending.rows, pagination: Pagination::new(0, None) };
    let entries = respond(service, tenant, principal, page, with_actor).await?.data;
    let stamp = Timestamp::now().format("%Y%m%dT%H%M%SZ");
    let (content, media_type) = match format {
        ExportFormat::Ndjson => (ndjson(&entries)?, "application/x-ndjson"),
        ExportFormat::Csv => (csv(&entries)?, "text/csv; charset=utf-8"),
    };
    // Kiểm cỡ file thật (mọi cột) trước khi ghi event: lần xuất bị từ chối không để lại dấu "đã xuất".
    if limits.content.is_some_and(|max| content.len() as u64 > max) {
        return Err(limits.too_large());
    }
    let file_name = format!("audit-{stamp}.{}", format.name());
    let count = entries.len() as u64;
    service.record_export(tenant, principal, pending.filter, format.name(), count).await?;
    Ok(Rendered { content, media_type, file_name, entries: count })
}

/// Cột của file CSV, theo thứ tự.
const COLUMNS: [&str; 15] = [
    "id",
    "occurred_at",
    "recorded_at",
    "module",
    "action",
    "actor_kind",
    "actor_user_id",
    "actor_name",
    "actor_api_key_id",
    "subject",
    "before",
    "after",
    "details",
    "org_id",
    "origin",
];

/// Mỗi dòng audit một dòng JSON.
fn ndjson(entries: &[AuditEntryResponse]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut out, entry)
            .map_err(|error| Error::internal(format!("cannot write the export: {error}")))?;
        out.push(b'\n');
    }
    Ok(out)
}

/// Bảng CSV (RFC 4180, xuống dòng CRLF) dựng từ chính dạng JSON của từng dòng, nên cột khớp API.
fn csv(entries: &[AuditEntryResponse]) -> Result<Vec<u8>, Error> {
    let mut out = String::new();
    out.push_str(&line(COLUMNS));
    for entry in entries {
        let json = serde_json::to_value(entry)
            .map_err(|error| Error::internal(format!("cannot write the export: {error}")))?;
        let cells: Vec<String> = COLUMNS
            .iter()
            .map(|column| match json.get(*column) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
            })
            .collect();
        // Dữ liệu trong audit log do người dùng gõ (tên, tiêu đề…): kernel chặn ô chạy như công thức.
        out.push_str(&line(cells.iter().map(String::as_str)));
    }
    Ok(out.into_bytes())
}
