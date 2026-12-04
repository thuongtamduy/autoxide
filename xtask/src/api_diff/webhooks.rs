//! So phần `webhooks` của `docs/openapi.json` (G13): request Autoxide GỬI ĐI tới máy của người nhận.
//!
//! Chiều ngược với endpoint: bên nhận đọc thân và header ta gửi, nên thân so theo chiều *response* (bản mới chỉ
//! được gửi thêm, không bớt / đổi kiểu trường đã hứa) và header bắt buộc không được mất. Tên trong từng
//! `type` (event) so ở [`super::diff_events`].

use super::*;

/// So request webhook hai bản OpenAPI, ghép theo (tên webhook, method).
pub fn diff_webhooks(old: &Value, new: &Value) -> Report {
    let mut report = Report::default();
    let (old_hooks, new_hooks) = (hooks(old), hooks(new));
    for (key, old_hook) in &old_hooks {
        let label = format!("webhook {} {}", key.1.to_uppercase(), key.0);
        let Some(new_hook) = new_hooks.get(key) else {
            report.breaking_at(
                "webhook.removed",
                label,
                "This webhook of the base version is gone",
            );
            continue;
        };
        headers(&mut report, &label, old_hook, new_hook);
        let mut inner = Report::default();
        if let (Some(old_body), Some(new_body)) = (body(old_hook), body(new_hook)) {
            let mut compare = Comparison {
                old_doc: old,
                new_doc: new,
                report: &mut inner,
                visited: HashSet::new(),
            };
            compare.schema(&format!("{label} $"), old_body, new_body, Direction::Response, 0);
        } else if body(old_hook).is_some() {
            inner.breaking_at("webhook.payload_changed", label.clone(), "The JSON body is gone");
        }
        for finding in inner.findings {
            let rule = match (finding.level, finding.rule) {
                (Level::Breaking, "response.property_removed") => {
                    "webhook.payload_property_removed"
                }
                (Level::Breaking, "response.property_optional") => {
                    "webhook.payload_property_optional"
                }
                (Level::Breaking, _) => "webhook.payload_changed",
                (_, rule) => rule,
            };
            report.push(finding.level, rule, finding.at, finding.message);
        }
    }
    for key in new_hooks.keys().filter(|key| !old_hooks.contains_key(*key)) {
        report.push(
            Level::Note,
            "",
            format!("webhook {} {}", key.1.to_uppercase(), key.0),
            "new webhook",
        );
    }
    report
}

/// Request webhook của tài liệu, theo (tên, method).
fn hooks(doc: &Value) -> BTreeMap<(String, &'static str), &Value> {
    let mut found = BTreeMap::new();
    for (name, item) in doc.get("webhooks").and_then(Value::as_object).into_iter().flatten() {
        for method in METHODS {
            if let Some(operation) = item.get(method) {
                found.insert((name.clone(), method), operation);
            }
        }
    }
    found
}

/// Schema thân JSON của request webhook.
fn body(hook: &Value) -> Option<&Value> {
    hook.pointer("/requestBody/content/application~1json/schema")
}

/// Header ta gửi: header bắt buộc bị bỏ hay thành tuỳ chọn là phá vỡ (bên nhận kiểm chữ ký dựa vào chúng); header
/// tuỳ chọn bị bỏ chỉ cảnh báo.
fn headers(report: &mut Report, label: &str, old: &Value, new: &Value) {
    let collect = |hook: &Value| -> BTreeMap<String, bool> {
        hook.get("parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|parameter| parameter.get("in").and_then(Value::as_str) == Some("header"))
            .filter_map(|parameter| {
                let name = parameter.get("name")?.as_str()?.to_ascii_lowercase();
                Some((name, parameter.get("required").and_then(Value::as_bool) == Some(true)))
            })
            .collect()
    };
    let (old_headers, new_headers) = (collect(old), collect(new));
    for (name, required) in &old_headers {
        let at = format!("{label} header {name}");
        match (required, new_headers.get(name)) {
            (true, None) => {
                report.breaking_at("webhook.header_removed", at, "This header is no longer sent")
            }
            (true, Some(false)) => report.breaking_at(
                "webhook.header_optional",
                at,
                "This header was always sent and now may be missing",
            ),
            (false, None) => report.push(
                Level::Warning,
                "webhook.header_removed",
                at,
                "an optional header is no longer sent",
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn hook(headers: Value, properties: Value, required: &[&str]) -> Value {
        json!({"openapi": "3.1.0", "paths": {}, "webhooks": {"event": {"post": {
            "parameters": headers,
            "requestBody": {"required": true, "content": {"application/json": {"schema":
                {"type": "object", "properties": properties, "required": required}}}},
            "responses": {"2XX": {"description": "ok"}}
        }}}})
    }

    fn signed() -> Value {
        json!([
            {"in": "header", "name": "webhook-id", "required": true, "schema": {"type": "string"}},
            {"in": "header", "name": "Autoxide-Sandbox", "required": false, "schema": {"type": "string"}}
        ])
    }

    fn base() -> Value {
        hook(
            signed(),
            json!({"type": {"type": "string"}, "data": {"type": "object"}}),
            &["type", "data"],
        )
    }

    fn rules(old: &Value, new: &Value) -> Vec<&'static str> {
        diff_webhooks(old, new).breaking().map(|finding| finding.rule).collect()
    }

    #[test]
    fn webhook_trong_repo_so_voi_chinh_no_khong_co_gi() {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/openapi.json"))
                .unwrap();
        let document: Value = serde_json::from_str(&text).unwrap();
        assert!(document.pointer("/webhooks/event/post").is_some(), "the webhook is documented");
        assert!(diff_webhooks(&document, &document).findings.is_empty());
    }

    #[test]
    fn them_truong_hay_webhook_moi_khong_pha() {
        let wider = hook(
            signed(),
            json!({"type": {"type": "string"}, "data": {"type": "object"}, "extra": {"type": "string"}}),
            &["type", "data", "extra"],
        );
        assert!(rules(&base(), &wider).is_empty());
        let empty = json!({"openapi": "3.1.0", "paths": {}});
        assert!(rules(&empty, &base()).is_empty());
    }

    #[test]
    fn bo_webhook_hay_bo_truong_la_pha_vo() {
        let empty = json!({"openapi": "3.1.0", "paths": {}});
        assert_eq!(rules(&base(), &empty), ["webhook.removed"]);
        let narrower = hook(signed(), json!({"type": {"type": "string"}}), &["type"]);
        assert_eq!(rules(&base(), &narrower), ["webhook.payload_property_removed"]);
        let optional = hook(
            signed(),
            json!({"type": {"type": "string"}, "data": {"type": "object"}}),
            &["type"],
        );
        assert_eq!(rules(&base(), &optional), ["webhook.payload_property_optional"]);
        let retyped = hook(
            signed(),
            json!({"type": {"type": "integer"}, "data": {"type": "object"}}),
            &["type", "data"],
        );
        assert_eq!(rules(&base(), &retyped), ["webhook.payload_changed"]);
    }

    #[test]
    fn header_bat_buoc_mat_la_pha_vo_header_tuy_chon_chi_canh_bao() {
        let properties = json!({"type": {"type": "string"}, "data": {"type": "object"}});
        let without_id = hook(
            json!([{"in": "header", "name": "Autoxide-Sandbox", "required": false, "schema": {"type": "string"}}]),
            properties.clone(),
            &["type", "data"],
        );
        assert_eq!(rules(&base(), &without_id), ["webhook.header_removed"]);
        let optional_id = hook(
            json!([{"in": "header", "name": "webhook-id", "required": false, "schema": {"type": "string"}}]),
            properties.clone(),
            &["type", "data"],
        );
        assert_eq!(rules(&base(), &optional_id), ["webhook.header_optional"]);
        let without_sandbox = hook(
            json!([{"in": "header", "name": "webhook-id", "required": true, "schema": {"type": "string"}}]),
            properties,
            &["type", "data"],
        );
        let report = diff_webhooks(&base(), &without_sandbox);
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].level, Level::Warning);
    }
}
