//! So danh mục event (`docs/events.json`, sinh bằng `autoxide events-manifest`) hai bản (G13).
//!
//! Module khác nghe event theo tên, webhook gửi tên ở trường `type`: tên là hợp đồng. Luật:
//! - Event biến mất là phá vỡ, kể cả event đã khai sắp bỏ (`EventInfo::deprecated`): bản cũ còn phát tới bản major
//!   sau (`docs/COMPATIBILITY.md`).
//! - Đổi `scope` là phá vỡ: `unit` → khác thì payload thôi nêu `org_id`, người nhận giới hạn theo nhánh mất event.
//! - Đổi permission nhận qua luồng (`stream_permission`) hay bỏ `audience`: cảnh báo (người đăng ký cũ có thể thôi nhận).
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
    fn event_cua_module_thu_nghiem_chi_canh_bao() {
        let mut experimental = event("notes.a");
        experimental["stability"] = json!("experimental");
        let report = diff_events(&catalog(vec![experimental]), &catalog(vec![]));
        assert_eq!(report.breaking().count(), 0);
        assert_eq!(report.findings[0].rule, "event.removed");
        assert_eq!(report.findings[0].level, Level::Warning);
    }
}
