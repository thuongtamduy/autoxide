//! `docs/arazzo.json` (quy trình nhiều bước cho AI agent, Arazzo 1.0, D-20261128-machine-discovery) phải khớp
//! `docs/openapi.json`: mỗi bước gọi một `operationId` có thật, `workflowId` và `stepId` (trong một quy trình) không
//! trùng. Đổi tên hay gỡ một thao tác mà quên quy trình thì gate đỏ (luật `arazzo`).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::boundaries::Violation;

const ARAZZO_FILE: &str = "docs/arazzo.json";
const OPENAPI_FILE: &str = "docs/openapi.json";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let read = |file: &str| -> Result<Value, String> {
        let text =
            fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
        serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))
    };
    Ok(problems(&read(ARAZZO_FILE)?, &read(OPENAPI_FILE)?)
        .into_iter()
        .map(|message| Violation { rule: "arazzo", location: ARAZZO_FILE.to_owned(), message })
        .collect())
}

fn problems(arazzo: &Value, openapi: &Value) -> Vec<String> {
    let mut known = BTreeSet::new();
    if let Some(paths) = openapi.get("paths").and_then(Value::as_object) {
        for item in paths.values() {
            for operation in item.as_object().into_iter().flat_map(|item| item.values()) {
                if let Some(id) = operation.get("operationId").and_then(Value::as_str) {
                    known.insert(id.to_owned());
                }
            }
        }
    }
    let mut problems = Vec::new();
    let mut workflows = BTreeSet::new();
    for workflow in arazzo.get("workflows").and_then(Value::as_array).into_iter().flatten() {
        let id = workflow.get("workflowId").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() || !workflows.insert(id.to_owned()) {
            problems.push(format!("workflow `{id}`: `workflowId` is missing or used twice"));
        }
        let mut steps = BTreeSet::new();
        let list = workflow.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
        if list.is_empty() {
            problems.push(format!("workflow `{id}` has no steps"));
        }
        for step in &list {
            let step_id = step.get("stepId").and_then(Value::as_str).unwrap_or("");
            if step_id.is_empty() || !steps.insert(step_id.to_owned()) {
                problems.push(format!(
                    "workflow `{id}`: step `{step_id}` is missing a `stepId` or uses one twice"
                ));
            }
            match step.get("operationId").and_then(Value::as_str) {
                Some(operation) if known.contains(operation) => {}
                Some(operation) => problems.push(format!(
                    "workflow `{id}`, step `{step_id}`: operation `{operation}` is not in {OPENAPI_FILE}"
                )),
                None => problems.push(format!("workflow `{id}`, step `{step_id}` names no `operationId`")),
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn buoc_phai_goi_thao_tac_co_that() {
        let openapi = json!({"paths": {"/a": {"get": {"operationId": "read_a"}}}});
        let good = json!({"workflows": [{"workflowId": "w", "steps": [{"stepId": "s", "operationId": "read_a"}]}]});
        assert!(problems(&good, &openapi).is_empty());
        let bad = json!({"workflows": [
            {"workflowId": "w", "steps": [{"stepId": "s", "operationId": "gone"}, {"stepId": "s", "operationId": "read_a"}]},
            {"workflowId": "w", "steps": []},
        ]});
        assert_eq!(problems(&bad, &openapi).len(), 4, "{:?}", problems(&bad, &openapi));
    }
}
