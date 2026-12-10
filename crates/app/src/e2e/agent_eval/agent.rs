//! Vòng lặp agent: mỗi lượt hỏi bên lái MỘT hành động (gọi tool MCP, gửi request REST, đọc tài liệu một endpoint
//! hay kết thúc), làm hành động đó trên app đang test, đưa kết quả vào lượt sau.
//!
//! Bên lái là kịch bản của việc mẫu ([`Scripted`]): phát lại `script` từng bước, đọc id từ kết quả các bước trước như
//! agent thật. Core không còn hỗ trợ AI (không có trait mô hình), nên bộ khung không gọi mô hình nào; mỗi hành động
//! vẫn là một object JSON đủ trường (`thought`, `action`, `tool`, `arguments_json`, `method`, `path`, `headers`,
//! `body_json`, `answer`) như một agent bên ngoài sẽ gửi.

use std::collections::HashMap;

use autoxide_testkit::TestApp;
use autoxide_testkit::http::Method;
use autoxide_testkit::mcp::McpClient;
use serde_json::{Value, json};

use super::task::{Surface, Task, fill, matches};

/// Token của agent trong app đang test.
pub(crate) const AGENT: &str = "agent";

/// Độ dài tối đa (ký tự) của một kết quả đưa lại cho bên lái.
const OBSERVATION_LIMIT: usize = 32_000;

/// Kết quả của vòng lặp: câu trả lời cuối (nếu có), các bước.
pub(crate) struct Run {
    pub(crate) answer: Option<String>,
    pub(crate) steps: Vec<Value>,
    /// Lý do dừng sớm (kịch bản hỏng, hết lượt).
    pub(crate) stopped: Option<String>,
}

/// Bề mặt agent được dùng.
pub(crate) struct Tools<'a> {
    pub(crate) app: &'a TestApp,
    pub(crate) mcp: McpClient,
    pub(crate) openapi: Value,
}

/// Làm một việc từ đầu tới khi bên lái kết thúc hay hết `max_steps` lượt.
pub(crate) async fn run(driver: &Scripted, tools: &Tools<'_>, task: &Task) -> Run {
    let mut run = Run { answer: None, steps: Vec::new(), stopped: None };
    for _ in 0..task.max_steps {
        let action = match driver.next(task, &run.steps) {
            Ok(action) => action,
            Err(problem) => {
                run.stopped = Some(format!("script step of `{}` is broken: {problem}", task.id));
                return run;
            }
        };
        if action["action"] == "finish" {
            run.answer = Some(action["answer"].as_str().unwrap_or_default().to_owned());
            return run;
        }
        let observation = truncate(act(tools, task.surface, &action).await);
        run.steps.push(json!({"action": action, "observation": observation}));
    }
    run.stopped = Some(format!("no `finish` after {} steps", task.max_steps));
    run
}

/// Mã lỗi API cuối cùng agent gặp (để lý do fail nói được agent kẹt ở đâu).
pub(crate) fn last_error_code(steps: &[Value]) -> Option<String> {
    steps.iter().rev().find_map(|step| {
        let observation = &step["observation"];
        let failed = observation["status"].as_u64().is_some_and(|status| status >= 400)
            || observation["is_error"] == true;
        let body = if observation["is_error"] == true {
            &observation["result"]
        } else {
            &observation["body"]
        };
        failed.then(|| body["code"].as_str().map(str::to_owned)).flatten()
    })
}

async fn act(tools: &Tools<'_>, surface: Surface, action: &Value) -> Value {
    let kind = action["action"].as_str().unwrap_or_default();
    match (surface, kind) {
        (Surface::Mcp, "mcp") => call_tool(&tools.mcp, action).await,
        (Surface::Rest, "rest") => send(tools.app, action).await,
        (Surface::Rest, "describe") => describe(&tools.openapi, action),
        _ => json!({"error": format!("action `{kind}` is not available in this task")}),
    }
}

async fn call_tool(mcp: &McpClient, action: &Value) -> Value {
    let name = action["tool"].as_str().unwrap_or_default();
    let arguments = match parse_json(&action["arguments_json"]) {
        Ok(arguments) => arguments.unwrap_or_else(|| json!({})),
        Err(error) => return json!({"error": format!("`arguments_json` is not JSON: {error}")}),
    };
    match mcp.call_tool(autoxide_testkit::tool(name, arguments)).await {
        Ok(result) => {
            let is_error = result.is_error == Some(true);
            let content = result.structured_content.unwrap_or_else(|| json!(result.content));
            json!({"is_error": is_error, "result": content})
        }
        Err(error) => json!({"error": error.to_string()}),
    }
}

async fn send(app: &TestApp, action: &Value) -> Value {
    let method = action["method"].as_str().unwrap_or_default();
    let path = action["path"].as_str().unwrap_or_default();
    let Some(method) = Method::from_name(&method.to_ascii_uppercase()) else {
        return json!({"error": format!("`{method}` is not an HTTP method")});
    };
    if !path.starts_with('/') {
        return json!({"error": "`path` must start with `/`, e.g. `/api/v1/menus`"});
    }
    let body = match parse_json(&action["body_json"]) {
        Ok(body) => body,
        Err(error) => return json!({"error": format!("`body_json` is not JSON: {error}")}),
    };
    // Không kiểm response theo hợp đồng OpenAPI: agent được gửi request sai (đường không có, thân hỏng) và
    // phải nhận lại đúng câu trả lời của máy chủ để tự sửa.
    let mut request = app.request(method, path).token(AGENT).unchecked();
    for header in action["headers"].as_array().into_iter().flatten() {
        let (Some(name), Some(value)) = (header["name"].as_str(), header["value"].as_str()) else {
            continue;
        };
        if !name.eq_ignore_ascii_case("authorization") {
            request = request.header(name, value);
        }
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    match request.send().await {
        Ok(response) => observe(&response),
        Err(error) => json!({"error": error.to_string()}),
    }
}

/// Mã, các header agent cần (`ETag`, `Location`…) và thân response.
pub(crate) fn observe(response: &autoxide_testkit::TestResponse) -> Value {
    let mut headers = serde_json::Map::new();
    for name in ["etag", "location", "retry-after"] {
        let value = response.header(name);
        if !value.is_empty() {
            headers.insert(name.to_owned(), json!(value));
        }
    }
    let body = match response.json() {
        Value::Null => json!(response.text()),
        json => json,
    };
    json!({"status": response.status_code().as_u16(), "headers": headers, "body": body})
}

/// Tài liệu OpenAPI của một thao tác, với `$ref` đã thay bằng schema thật (giới hạn độ sâu).
fn describe(openapi: &Value, action: &Value) -> Value {
    let method = action["method"].as_str().unwrap_or_default().to_ascii_lowercase();
    let path = action["path"].as_str().unwrap_or_default();
    match openapi["paths"].get(path).and_then(|item| item.get(&method)) {
        Some(operation) => inline(openapi, operation, 0),
        None => json!({"error": format!(
            "no operation `{} {path}`: use a method and path template exactly as listed",
            method.to_ascii_uppercase()
        )}),
    }
}

fn inline(openapi: &Value, value: &Value, depth: usize) -> Value {
    match value {
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                let target =
                    reference.strip_prefix('#').and_then(|pointer| openapi.pointer(pointer));
                return match target {
                    Some(target) if depth < 6 => inline(openapi, target, depth + 1),
                    _ => json!({"$ref": reference}),
                };
            }
            Value::Object(
                map.iter().map(|(key, item)| (key.clone(), inline(openapi, item, depth))).collect(),
            )
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| inline(openapi, item, depth)).collect())
        }
        other => other.clone(),
    }
}

fn parse_json(value: &Value) -> Result<Option<Value>, serde_json::Error> {
    match value.as_str().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => serde_json::from_str(text).map(Some),
    }
}

fn truncate(observation: Value) -> Value {
    let text = observation.to_string();
    if text.chars().count() <= OBSERVATION_LIMIT {
        return observation;
    }
    let head: String = text.chars().take(OBSERVATION_LIMIT).collect();
    json!({"truncated": true, "text": head})
}

/// Bên lái cho CI: phát lại `script` của từng việc, bước thứ `n` khi đã có `n` bước. Chỗ giữ `{{stepN/…}}` đọc kết
/// quả của bước `N` (như agent thật đọc id từ câu trả lời trước).
pub(crate) struct Scripted {
    scripts: HashMap<String, Vec<Value>>,
}

impl Scripted {
    pub(crate) fn new(tasks: &[Task]) -> Self {
        let scripts = tasks.iter().map(|task| (task.id.clone(), task.script.clone())).collect();
        Scripted { scripts }
    }

    /// Hành động kế tiếp của việc `task` khi đã làm `steps`.
    fn next(&self, task: &Task, steps: &[Value]) -> Result<Value, String> {
        let script = self.scripts.get(&task.id).map(Vec::as_slice).unwrap_or_default();
        let Some(step) = script.get(steps.len()) else {
            return Ok(action(json!({"action": "finish", "answer": "script ended"})));
        };
        // `expect` của bước trước (vd `{"status": 422}`): kịch bản cố ý đi qua lỗi rồi sửa thì lỗi phải xảy ra thật.
        if let Some(last) = steps.len().checked_sub(1)
            && let (Some(planned), Some(done)) = (script.get(last), steps.get(last))
            && let Some(expected) = planned.get("expect")
            && !matches(expected, &done["observation"])
        {
            return Err(format!(
                "step {last} answered {}, expected {expected}",
                done["observation"]
            ));
        }
        let vars: HashMap<String, Value> = steps
            .iter()
            .enumerate()
            .map(|(index, step)| (format!("step{index}"), step["observation"].clone()))
            .collect();
        scripted_action(step, &vars)
    }
}

/// Bước của `script` (dạng gọn: `{"mcp": tool, "arguments": …}`, `{"rest": "METHOD /path", "headers": …,
/// "body": …}`, `{"describe": "METHOD /path"}`, `{"finish": answer}`) thành hành động đủ trường.
fn scripted_action(step: &Value, vars: &HashMap<String, Value>) -> Result<Value, String> {
    let step = fill(step, vars)?;
    if let Some(tool) = step.get("mcp") {
        let arguments = step.get("arguments").cloned().unwrap_or_else(|| json!({}));
        return Ok(action(
            json!({"action": "mcp", "tool": tool, "arguments_json": arguments.to_string()}),
        ));
    }
    if let Some(answer) = step.get("finish") {
        return Ok(action(json!({"action": "finish", "answer": answer})));
    }
    let (kind, request) = match (step.get("rest"), step.get("describe")) {
        (Some(request), _) => ("rest", request),
        (None, Some(request)) => ("describe", request),
        _ => return Err(format!("unknown step {step}")),
    };
    let request = request.as_str().unwrap_or_default();
    let (method, path) =
        request.split_once(' ').ok_or_else(|| format!("bad request `{request}`"))?;
    let headers: Vec<Value> = step
        .get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, value)| json!({"name": name, "value": value.as_str().unwrap_or_default()}))
        .collect();
    let body = step.get("body").map(Value::to_string);
    Ok(action(json!({
        "action": kind, "method": method, "path": path, "headers": headers, "body_json": body,
    })))
}

/// Hành động đủ mọi trường (trường thiếu là `null`).
fn action(partial: Value) -> Value {
    let mut full = json!({
        "thought": "scripted", "action": "finish", "tool": null, "arguments_json": null, "method": null,
        "path": null, "headers": null, "body_json": null, "answer": null,
    });
    if let (Some(full), Some(partial)) = (full.as_object_mut(), partial.as_object()) {
        for (key, value) in partial {
            full.insert(key.clone(), value.clone());
        }
    }
    full
}
