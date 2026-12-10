//! Luật `event-payload`: payload của event là hợp đồng, nên phải có schema để `cargo xtask api-diff` so được.
//!
//! Đọc `docs/events.json` (sinh bằng `cargo xtask regen`, `regen --check` giữ nó khớp code): event có `payload: null`
//! (khai bằng `EventInfo::new`, chưa có kiểu) là vi phạm.
//! - Event của kernel và module core / official (`stability: official`): luật `event-payload`, không có danh sách
//!   miễn — khai bằng `EventInfo::of::<Kiểu>()`.
//! - Event của module thử nghiệm: luật `event-payload-experimental`, chỗ cũ ở [`BASELINE`] (số event chưa có kiểu của
//!   mỗi module, chỉ giảm). Module chuyển hết thì xoá dòng của nó.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::boundaries::Violation;

/// Event thử nghiệm chưa có schema payload, theo module (cùng định dạng `security-baseline.txt`).
pub const BASELINE: &str = "xtask/event-payload-baseline.txt";

const CATALOG: &str = "docs/events.json";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let text = fs::read_to_string(root.join(CATALOG))
        .map_err(|error| format!("cannot read {CATALOG}: {error}"))?;
    let catalog: Value =
        serde_json::from_str(&text).map_err(|error| format!("{CATALOG} is not JSON: {error}"))?;
    Ok(violations(&catalog))
}

fn violations(catalog: &Value) -> Vec<Violation> {
    let events = catalog.get("events").and_then(Value::as_array).into_iter().flatten();
    events
        .filter(|event| event.get("payload").is_none_or(Value::is_null))
        .map(|event| {
            let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or_default();
            let (name, module) = (text("name"), text("module"));
            let directory =
                if module == "kernel" { "crates/kernel".to_owned() } else { format!("modules/{module}") };
            let experimental = text("stability") == "experimental";
            Violation {
                rule: if experimental { "event-payload-experimental" } else { "event-payload" },
                location: directory,
                message: format!(
                    "event `{name}` has no payload schema: declare it with `EventInfo::of::<Payload>(…)`, the \
                     payload a type with `#[derive(Serialize, Schema)]` (a record snapshot is `Change<Snapshot>`)"
                ),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_thieu_schema_payload_bi_bao_theo_hang() {
        let catalog = json!({"events": [
            {"name": "auth.a", "module": "auth", "stability": "official", "payload": null},
            {"name": "kernel.b", "module": "kernel", "stability": "official"},
            {"name": "bookmarks.c", "module": "bookmarks", "stability": "experimental", "payload": null},
            {"name": "auth.d", "module": "auth", "stability": "official", "payload": {"type": "object"}},
        ]});
        let found = violations(&catalog);
        let found: Vec<(&str, &str)> =
            found.iter().map(|violation| (violation.rule, violation.location.as_str())).collect();
        assert_eq!(
            found,
            [
                ("event-payload", "modules/auth"),
                ("event-payload", "crates/kernel"),
                ("event-payload-experimental", "modules/bookmarks"),
            ]
        );
    }

    #[test]
    fn danh_muc_trong_repo_doc_duoc() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(check(&root).is_ok());
    }
}
