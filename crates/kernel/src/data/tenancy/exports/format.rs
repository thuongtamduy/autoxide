//! File format of a tenant export: a contract for the programs that read it (`docs/COMPATIBILITY.md`, "Backup and
//! export files").
//!
//! JSON Lines. The first line is the header `{"format": "autoxide-tenant-export", "version": N, "tenant_id": …,
//! "created_at": …}`; every other line is one row `{"table": "<table>", "row": {<column>: <value>}}`. Values: text,
//! number, boolean, `null`; ids are UUID text, moments RFC 3339 text, days `YYYY-MM-DD`, bytes base64. The tables and
//! their columns are NOT part of the contract (they belong to their module); the envelope is. `version` goes up only
//! when the envelope changes in a way an existing reader cannot follow; adding fields to the header does not.

use crate::time::Timestamp;

use super::TenantId;

/// `format` of the header line.
pub(super) const FORMAT_NAME: &str = "autoxide-tenant-export";
/// `version` of the header line written by this release.
pub(super) const FORMAT_VERSION: u64 = 1;

/// The header line (first line) of an export of `tenant`.
pub(super) fn header(tenant: TenantId, created_at: Timestamp) -> serde_json::Value {
    serde_json::json!({
        "format": FORMAT_NAME,
        "version": FORMAT_VERSION,
        "tenant_id": tenant,
        "created_at": created_at,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    // Bộ đọc tham chiếu theo đúng luật đã công bố: dòng đầu là header có `format` đúng tên và `version` từ 1 tới bản
    // này; mỗi dòng sau là `{table, row}`. Người viết công cụ đọc file xuất làm y như vậy.
    fn read(text: &str) -> Result<(u64, Vec<(String, Value)>), String> {
        let mut lines = text.lines();
        let header: Value = serde_json::from_str(lines.next().ok_or("the file is empty")?)
            .map_err(|error| format!("the header is not JSON: {error}"))?;
        if header["format"] != FORMAT_NAME {
            return Err(format!("not a tenant export: format is {}", header["format"]));
        }
        let version = match header["version"].as_u64() {
            Some(version) if (1..=FORMAT_VERSION).contains(&version) => version,
            Some(version) if version > FORMAT_VERSION => {
                return Err(format!(
                    "export format version {version} is newer than this reader (up to {FORMAT_VERSION})"
                ));
            }
            _ => return Err(format!("`version` is {}, not a version number", header["version"])),
        };
        let mut rows = Vec::new();
        for (number, line) in lines.enumerate() {
            let line: Value = serde_json::from_str(line)
                .map_err(|error| format!("line {}: {error}", number + 2))?;
            let (Some(table), Some(row)) = (line["table"].as_str(), line["row"].as_object()) else {
                return Err(format!("line {}: not a {{table, row}} line", number + 2));
            };
            rows.push((table.to_owned(), Value::Object(row.clone())));
        }
        Ok((version, rows))
    }

    // File mẫu của định dạng 1 (commit trong repo, không bao giờ sửa): mọi bản sau vẫn đọc được. Đổi định dạng thì
    // thêm file mẫu mới cho số phiên bản mới, giữ file cũ.
    #[test]
    fn doc_duoc_file_mau_dinh_dang_1() {
        let text = include_str!("../../../../fixtures/tenant-export-v1.jsonl");
        let (version, rows) = read(text).unwrap();
        assert_eq!(version, 1);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "notes_notes");
        assert_eq!(rows[1].1["due_on"], "2026-12-31");
    }

    #[test]
    fn header_cua_ban_nay_doc_duoc() {
        let tenant = TenantId::from_uuid(uuid::Uuid::from_u128(1));
        let at = Timestamp::from_unix_seconds(1_764_748_800).unwrap();
        let line = serde_json::to_string(&header(tenant, at)).unwrap();
        let (version, rows) = read(&format!("{line}\n")).unwrap();
        assert_eq!((version, rows.len()), (FORMAT_VERSION, 0));
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["tenant_id"], "00000000-0000-0000-0000-000000000001");
        assert!(parsed["created_at"].as_str().unwrap().starts_with("2025-12-03T"), "{parsed}");
    }

    #[test]
    fn ban_moi_hon_bao_loi_ro() {
        let newer = format!(
            "{{\"format\":\"{FORMAT_NAME}\",\"version\":{},\"tenant_id\":null,\"created_at\":null}}\n",
            FORMAT_VERSION + 1
        );
        let error = read(&newer).unwrap_err();
        assert!(error.contains("newer than this reader"), "{error}");
        let error = read("{\"format\":\"something-else\",\"version\":1}\n").unwrap_err();
        assert!(error.contains("not a tenant export"), "{error}");
    }
}
