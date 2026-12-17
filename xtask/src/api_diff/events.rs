//! So danh mục event (`docs/events.json`, sinh bằng `autoxide events-manifest`) hai bản.
//!
//! Module khác nghe event theo tên, webhook gửi tên ở trường `type`: tên là hợp đồng. Luật:
//! - Event biến mất là phá vỡ, kể cả event đã khai sắp bỏ (`EventInfo::deprecated`): bản cũ còn phát tới bản major
//!   sau (`docs/COMPATIBILITY.md`).
//! - Đổi `scope` là phá vỡ: `unit` → khác thì payload thôi nêu `org_id`, người nhận giới hạn theo nhánh mất event.
//! - Đổi permission nhận qua luồng (`stream_permission`) hay bỏ `audience`: cảnh báo (người đăng ký cũ có thể thôi nhận).
//! - Bỏ một trường khỏi `hashed` (`EventInfo::hashed`): cảnh báo (audit thôi băm trường đó).
//! - Payload (`payload`, JSON Schema của `data.payload`, khai bằng `EventInfo::of`) so theo chiều người nhận
//!   (như response): bỏ trường, đổi kiểu, trường thành tuỳ chọn là phá vỡ; thêm trường tuỳ chọn không phá. Thêm
//!   trường bắt buộc (hay trường cũ thành bắt buộc) cũng phá vỡ: event bản cũ ghi còn nằm trong outbox, giao sau khi
//!   nâng cấp tới người nhận bản mới mà không có trường đó. Bỏ hẳn schema payload đã có là phá vỡ; khai lần đầu không.
//! - Event của module thử nghiệm: phá vỡ chỉ là cảnh báo ([`super::relax_experimental`]).

use super::*;

/// So hai danh mục event.
pub fn diff_events(old: &Value, new: &Value) -> Report {
    let mut report = Report::default();
    let index = |catalog: &Value| -> BTreeMap<String, Value> {
        catalog
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|event| Some((event.get("name")?.as_str()?.to_owned(), event.clone())))
            .collect()
    };
    let (old_events, new_events) = (index(old), index(new));
    for (name, old_event) in &old_events {
        let at = format!("event {name}");
        let mut inner = Report::default();
        match new_events.get(name) {
            None => {
                inner.breaking_at("event.removed", at, "This event of the base version is gone")
            }
            Some(new_event) => {
                let field =
                    |event: &Value, key: &str| event.get(key).cloned().unwrap_or(Value::Null);
                let old_scope = field(old_event, "scope");
                if !old_scope.is_null() && old_scope != field(new_event, "scope") {
                    inner.breaking_at(
                        "event.scope_changed",
                        at.clone(),
                        format!(
                            "The scope changed from {old_scope} to {}",
                            field(new_event, "scope")
                        ),
                    );
                }
                if field(old_event, "stream_permission") != field(new_event, "stream_permission") {
                    inner.push(
                        Level::Warning,
                        "event.stream_permission_changed",
                        at.clone(),
                        "subscribers with the old permission may no longer receive it; review before releasing",
                    );
                }
                if field(old_event, "audience") == Value::Bool(true)
                    && field(new_event, "audience") != Value::Bool(true)
                {
                    inner.push(
                        Level::Warning,
                        "event.audience_removed",
                        at.clone(),
                        "the people named in `audience` no longer receive it",
                    );
                }
                // Bỏ một trường khỏi `hashed`: audit thôi băm, bắt đầu giữ nguyên dữ liệu cá nhân đó.
                let hashed = |event: &Value| -> Vec<Value> {
                    event.get("hashed").and_then(Value::as_array).cloned().unwrap_or_default()
                };
                let new_hashed = hashed(new_event);
                for removed in hashed(old_event).iter().filter(|path| !new_hashed.contains(path)) {
                    inner.push(
                        Level::Warning,
                        "event.hashed_removed",
                        at.clone(),
                        format!(
                            "{removed} is no longer hashed: long-term stores keep it as written"
                        ),
                    );
                }
                payload(&at, old_event, new_event, &mut inner);
                if field(old_event, "deprecation").is_null()
                    && let Some(successor) =
                        new_event.pointer("/deprecation/successor").and_then(Value::as_str)
                {
                    inner.push(
                        Level::Note,
                        "",
                        at.clone(),
                        format!("deprecated; successor {successor}"),
                    );
                }
            }
        }
        if old_event.get("stability").and_then(Value::as_str) == Some(EXPERIMENTAL) {
            report.extend(relax_experimental(inner.findings));
        } else {
            report.extend(inner.findings);
        }
    }
    for name in new_events.keys().filter(|name| !old_events.contains_key(*name)) {
        report.push(Level::Note, "", format!("event {name}"), "new event");
    }
    report
}

/// So schema payload của một event hai bản (xem đầu file).
fn payload(at: &str, old_event: &Value, new_event: &Value, report: &mut Report) {
    let schema = |event: &Value| event.get("payload").filter(|schema| !schema.is_null()).cloned();
    let (Some(old), new) = (schema(old_event), schema(new_event)) else {
        return;
    };
    let Some(new) = new else {
        report.breaking_at(
            "event.payload_removed",
            format!("{at} payload"),
            "The payload schema of the base version is gone",
        );
        return;
    };
    // Mỗi schema payload là văn bản độc lập: `$ref` trỏ tới `#/$defs/…` của chính nó.
    let mut found = Report::default();
    let mut compare =
        Comparison { old_doc: &old, new_doc: &new, report: &mut found, visited: HashSet::new() };
    compare.schema(&format!("{at} payload $"), &old, &new, Direction::Response, 0);
    let mut incoming = Report::default();
    let mut compare =
        Comparison { old_doc: &old, new_doc: &new, report: &mut incoming, visited: HashSet::new() };
    compare.schema(&format!("{at} payload $"), &old, &new, Direction::Request, 0);
    found.findings.extend(incoming.findings.into_iter().filter(|finding| {
        finding.level == Level::Breaking && finding.rule == "request.property_required"
    }));
    for finding in found.findings {
        let rule = match (finding.level, finding.rule) {
            (Level::Breaking, "response.property_removed") => "event.payload_property_removed",
            (Level::Breaking, "request.property_required") => "event.payload_property_required",
            (Level::Breaking, "response.property_optional") => "event.payload_property_optional",
            (Level::Breaking, _) => "event.payload_changed",
            (_, rule) => rule,
        };
        report.push(finding.level, rule, finding.at, finding.message);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(name: &str) -> Value {
        json!({
            "name": name, "module": "notes", "description": "x", "scope": "unit",
            "stream_permission": "notes.read", "audience": false, "stability": "official",
            "deprecation": null
        })
    }

    fn catalog(events: Vec<Value>) -> Value {
        json!({"manifest_version": 1, "events": events})
    }

    fn rules(old: Vec<Value>, new: Vec<Value>) -> Vec<&'static str> {
        diff_events(&catalog(old), &catalog(new)).breaking().map(|finding| finding.rule).collect()
    }

    #[test]
    fn danh_muc_trong_repo_so_voi_chinh_no_khong_co_gi() {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/events.json"))
                .unwrap();
        let document: Value = serde_json::from_str(&text).unwrap();
        assert!(document["events"].as_array().is_some_and(|events| !events.is_empty()));
        assert!(diff_events(&document, &document).findings.is_empty());
    }

    #[test]
    fn them_event_hay_khai_sap_bo_khong_pha() {
        assert!(rules(vec![event("notes.a")], vec![event("notes.a"), event("notes.b")]).is_empty());
        let mut deprecated = event("notes.a");
        deprecated["deprecation"] = json!({"since": "2027-01-15", "successor": "notes.a_v2"});
        let report = diff_events(
            &catalog(vec![event("notes.a")]),
            &catalog(vec![deprecated, event("notes.a_v2")]),
        );
        assert_eq!(report.breaking().count(), 0);
        assert!(
            report.findings.iter().any(|finding| finding.message.contains("successor notes.a_v2"))
        );
    }

    fn with_payload(name: &str, payload: Value) -> Value {
        let mut event = event(name);
        event["payload"] = payload;
        event
    }

    fn note(properties: Value, required: Value) -> Value {
        json!({
            "type": "object",
            "properties": {"after": {"$ref": "#/$defs/Note"}},
            "$defs": {"Note": {"type": "object", "properties": properties, "required": required}},
        })
    }

    #[test]
    fn payload_so_theo_chieu_nguoi_nhan() {
        let base = note(json!({"title": {"type": "string"}}), json!(["title"]));
        let same = with_payload("notes.a", base.clone());
        assert!(rules(vec![same.clone()], vec![same.clone()]).is_empty());
        // Thêm trường tuỳ chọn: không phá.
        let optional = note(
            json!({"title": {"type": "string"}, "body": {"type": ["string", "null"]}}),
            json!(["title"]),
        );
        assert!(rules(vec![same.clone()], vec![with_payload("notes.a", optional)]).is_empty());
        // Bỏ trường, đổi kiểu, thêm trường bắt buộc, trường thành tuỳ chọn: phá vỡ.
        let removed = note(json!({}), json!([]));
        assert!(
            rules(vec![same.clone()], vec![with_payload("notes.a", removed)])
                .contains(&"event.payload_property_removed")
        );
        let retyped = note(json!({"title": {"type": "integer"}}), json!(["title"]));
        assert_eq!(
            rules(vec![same.clone()], vec![with_payload("notes.a", retyped)]),
            ["event.payload_changed"]
        );
        let required = note(
            json!({"title": {"type": "string"}, "body": {"type": "string"}}),
            json!(["title", "body"]),
        );
        assert_eq!(
            rules(vec![same.clone()], vec![with_payload("notes.a", required)]),
            ["event.payload_property_required"]
        );
        let loose = note(json!({"title": {"type": "string"}}), json!([]));
        assert_eq!(
            rules(vec![same.clone()], vec![with_payload("notes.a", loose)]),
            ["event.payload_property_optional"]
        );
        // Bỏ schema đã có: phá vỡ; khai lần đầu: không.
        assert_eq!(rules(vec![same.clone()], vec![event("notes.a")]), ["event.payload_removed"]);
        assert!(rules(vec![event("notes.a")], vec![same]).is_empty());
    }

    #[test]
    fn payload_cua_event_thu_nghiem_chi_canh_bao() {
        let mut old =
            with_payload("notes.a", note(json!({"title": {"type": "string"}}), json!([])));
        old["stability"] = json!("experimental");
        let new = with_payload("notes.a", note(json!({}), json!([])));
        let report = diff_events(&catalog(vec![old]), &catalog(vec![new]));
        assert_eq!(report.breaking().count(), 0);
        assert!(report.findings.iter().any(|finding| finding.level == Level::Warning));
    }

    #[test]
    fn bo_event_la_pha_vo_ke_ca_da_sap_bo() {
        assert_eq!(rules(vec![event("notes.a")], vec![]), ["event.removed"]);
        let mut deprecated = event("notes.a");
        deprecated["deprecation"] = json!({"since": "2026-01-15", "successor": "notes.b"});
        assert_eq!(rules(vec![deprecated], vec![event("notes.b")]), ["event.removed"]);
    }

    #[test]
    fn doi_scope_la_pha_vo_doi_permission_chi_canh_bao() {
        let mut tenant = event("notes.a");
        tenant["scope"] = json!("tenant");
        assert_eq!(rules(vec![event("notes.a")], vec![tenant]), ["event.scope_changed"]);
        // Trước chưa khai phạm vi: khai lần đầu không phá.
        let mut undeclared = event("notes.a");
        undeclared["scope"] = Value::Null;
        assert!(rules(vec![undeclared], vec![event("notes.a")]).is_empty());
        let mut stricter = event("notes.a");
        stricter["stream_permission"] = json!("notes.manage");
        let report = diff_events(&catalog(vec![event("notes.a")]), &catalog(vec![stricter]));
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].rule, "event.stream_permission_changed");
    }

    #[test]
    fn bo_truong_bam_chi_canh_bao() {
        let mut hashed = event("notes.a");
        hashed["hashed"] = json!(["after.email", "to"]);
        let mut fewer = event("notes.a");
        fewer["hashed"] = json!(["to"]);
        let report = diff_events(&catalog(vec![hashed.clone()]), &catalog(vec![fewer]));
        assert_eq!(report.breaking().count(), 0);
        let rules: Vec<&str> = report.findings.iter().map(|finding| finding.rule).collect();
        assert_eq!(rules, ["event.hashed_removed"]);
        // Thêm trường băm (hay khai lần đầu): không nêu gì.
        assert!(
            diff_events(&catalog(vec![event("notes.a")]), &catalog(vec![hashed]))
                .findings
                .is_empty()
        );
    }

    #[test]
    fn event_cua_module_thu_nghiem_chi_canh_bao() {
        let mut experimental = event("notes.a");
        experimental["stability"] = json!("experimental");
        let report = diff_events(&catalog(vec![experimental]), &catalog(vec![]));
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].rule, "event.removed");
        assert_eq!(report.findings[0].level, Level::Warning);
    }
}
