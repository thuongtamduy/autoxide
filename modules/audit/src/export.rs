//! Định dạng file xuất audit log: NDJSON (mỗi dòng một đối tượng JSON, đúng trường của API) và CSV (một hàng tiêu
//! đề; `before` / `after` / `details` là JSON dạng chữ). Vài chục dòng tự viết, không thêm thư viện CSV.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, Pagination};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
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
    let entries = respond(service, tenant, page, with_actor).await?.data;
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
    out.push_str(&COLUMNS.join(","));
    out.push_str("\r\n");
    for entry in entries {
        let json = serde_json::to_value(entry)
            .map_err(|error| Error::internal(format!("cannot write the export: {error}")))?;
        let cells: Vec<String> = COLUMNS
            .iter()
            .map(|column| match json.get(*column) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => cell(text),
                Some(other) => cell(&other.to_string()),
            })
            .collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    Ok(out.into_bytes())
}

/// Một ô CSV. Dữ liệu trong audit log do người dùng gõ (tên, tiêu đề…): ô mở đầu bằng `=`, `+`, `-`, `@`, tab hay
/// CR bị bảng tính hiểu là công thức (CSV injection), nên thêm `'` phía trước — kể cả khi các ký tự đó đứng sau
/// khoảng trắng đầu ô (bảng tính bỏ khoảng trắng đầu rồi mới xét công thức); ô có dấu phẩy, ngoặc kép hay xuống dòng
/// thì bọc ngoặc kép.
fn cell(text: &str) -> String {
    const TRIGGERS: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];
    // Bỏ khoảng trắng đầu, kể cả ký tự vô hình không tính là khoảng trắng (U+200B, U+FEFF).
    let lead = text
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}'));
    let guarded = if text.starts_with(TRIGGERS) || lead.starts_with(TRIGGERS) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if guarded.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_csv_boc_ngoac_va_chan_cong_thuc() {
        assert_eq!(cell("plain"), "plain");
        assert_eq!(cell("a,b"), "\"a,b\"");
        assert_eq!(cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(cell("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(cell("-1,2"), "\"'-1,2\"");
        assert_eq!(cell("line\nbreak"), "\"line\nbreak\"");
    }

    #[test]
    fn o_csv_chan_cong_thuc_sau_khoang_trang_dau() {
        assert_eq!(cell(" =SUM(A1)"), "' =SUM(A1)");
        assert_eq!(cell("   +1"), "'   +1");
        assert_eq!(cell("\u{a0}@cmd"), "'\u{a0}@cmd");
        assert_eq!(cell("\n-1"), "\"'\n-1\"");
        assert_eq!(cell("\tplain"), "'\tplain");
        assert_eq!(cell("\rplain"), "\"'\rplain\"");
        assert_eq!(cell("\u{feff}\u{200b}=1"), "'\u{feff}\u{200b}=1");
        assert_eq!(cell("  plain"), "  plain");
    }
}
