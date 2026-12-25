//! Which inputs of a command spare an agent the approval (`x-approval-unless`, `Tool::approval_unless`): the same
//! comparison and wording for REST and MCP.

use serde_json::{Map, Value};

/// Whether `given` holds every value of `unless`, exactly.
pub(crate) fn holds_all(unless: &Map<String, Value>, given: &Map<String, Value>) -> bool {
    unless.iter().all(|(field, value)| given.get(field) == Some(value))
}

/// The values of `unless` for documentation: `` `granted: false` ``.
pub(crate) fn listed(unless: &Map<String, Value>) -> String {
    let values: Vec<String> =
        unless.iter().map(|(field, value)| format!("`{field}: {value}`")).collect();
    values.join(" and ")
}

/// Whether the body of a command spares it the approval: a JSON object holding every value of `unless`. A body that
/// cannot be read does not.
pub(super) fn spared(unless: &Map<String, Value>, body: &[u8]) -> bool {
    !unless.is_empty()
        && serde_json::from_slice::<Map<String, Value>>(body)
            .is_ok_and(|given| holds_all(unless, &given))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chi_dung_gia_tri_da_khai_moi_khoi_cho_duyet() {
        let Value::Object(unless) = serde_json::json!({"granted": false}) else { unreachable!() };
        assert!(spared(&unless, br#"{"granted": false, "channel": "paper"}"#));
        for body in [
            br#"{"granted": true}"#.as_slice(),
            br#"{"granted": "false"}"#,
            br#"{"granted": 0}"#,
            br#"{"granted": null}"#,
            br#"{"granted": false, "granted": true}"#,
            br#"{"Granted": false}"#,
            br#"{"nested": {"granted": false}}"#,
            br#"[{"granted": false}]"#,
            br#"{"granted": false"#,
            b"{}",
            b"",
        ] {
            assert!(!spared(&unless, body), "{}", String::from_utf8_lossy(body));
        }
        assert!(!spared(&Map::new(), br#"{"granted": false}"#), "không khai thì luôn chờ");
        assert_eq!(listed(&unless), "`granted: false`");
    }
}
