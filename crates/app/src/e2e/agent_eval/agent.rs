//! Vòng lặp agent: mỗi lượt hỏi mô hình MỘT hành động (gọi tool MCP, gửi request REST, đọc tài liệu một endpoint
//! hay kết thúc), làm hành động đó trên app đang test, đưa kết quả vào lượt sau.
//!
//! Mô hình chỉ được gọi qua trait `TextModel` (luật AI của CLAUDE.md): bản thật là module `ai` cấu hình bằng
//! `AUTOXIDE_AI_*`, bản giả trong CI phát lại `script` của việc mẫu ([`scripted`]). `TextModel` chỉ trả JSON đúng
//! schema (không có "tool use" riêng của nhà cung cấp), nên mỗi hành động là một object JSON; tham số tool và
//! thân request đi dưới dạng chuỗi JSON vì chế độ schema chặt của nhà cung cấp không nhận object tự do.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::ai::{Effort, Part, Prompt, TextModel, Usage};
use autoxide_testkit::TestApp;
use autoxide_testkit::ai::FakeTextModel;
use autoxide_testkit::http::Method;
use autoxide_testkit::mcp::McpClient;
use serde_json::{Value, json};

use super::task::{Surface, Task, fill, matches};

/// Token của agent trong app đang test.
pub(crate) const AGENT: &str = "agent";

/// Độ dài tối đa (ký tự) của một kết quả đưa lại cho mô hình.
const OBSERVATION_LIMIT: usize = 32_000;

/// Kết quả của vòng lặp: câu trả lời cuối (nếu có), các bước, token đã dùng.
pub(crate) struct Run {
    pub(crate) answer: Option<String>,
    pub(crate) steps: Vec<Value>,
    pub(crate) usage: Usage,
    pub(crate) model: Option<String>,
    /// Lý do dừng sớm (lỗi mô hình, hết lượt).
    pub(crate) stopped: Option<String>,
}

/// Bề mặt agent được dùng.
pub(crate) struct Tools<'a> {
    pub(crate) app: &'a TestApp,
    pub(crate) mcp: McpClient,
    pub(crate) openapi: Value,
}

/// Làm một việc từ đầu tới khi agent kết thúc hay hết `max_steps` lượt.
pub(crate) async fn run(model: &dyn TextModel, tools: &Tools<'_>, task: &Task) -> Run {
    let instructions = instructions(tools, task).await;
    let schema = action_schema(task.surface);
    let mut run = Run {
        answer: None,
        steps: Vec::new(),
        usage: Usage::default(),
        model: None,
        stopped: None,
    };
    for _ in 0..task.max_steps {
        let input = json!({
            "task": {"id": task.id, "instruction": task.instruction},
            "steps": run.steps,
        });
        let prompt = Prompt::new("eval.agent_step", instructions.clone(), schema.clone())
            .input(vec![Part::Text(input.to_string())])
            .effort(Effort::Medium)
            .max_output_tokens(4096);
        let generation = match generate(model, tools, prompt).await {
            Ok(generation) => generation,
            Err(error) => {
                run.stopped = Some(format!("model error `{}`: {}", error.code(), error.message()));
                return run;
            }
        };
        run.usage.input_tokens += generation.usage.input_tokens;
        run.usage.output_tokens += generation.usage.output_tokens;
        run.model = Some(generation.model);
        let action = generation.output;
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

/// Một lượt của mô hình; nhà cung cấp bận (`ai.provider_unavailable`) thì thử lại hai lần, chờ 10 rồi 30 giây —
/// lỗi tạm của nhà cung cấp không phải lỗi của agent hay của API đang chấm.
async fn generate(
    model: &dyn TextModel,
    tools: &Tools<'_>,
    prompt: Prompt,
) -> Result<autoxide_kernel::unstable::ai::Generation, Error> {
    let mut waits = [10, 30].into_iter();
    loop {
        match model.generate(&tools.app.default_tenant(), prompt.clone()).await {
            Err(error) if error.code() == "ai.provider_unavailable" => match waits.next() {
                Some(seconds) => tokio::time::sleep(std::time::Duration::from_secs(seconds)).await,
                None => return Err(error),
            },
            other => return other,
        }
    }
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

/// Schema của một hành động. Mọi trường đều có mặt (chế độ schema chặt đòi vậy); trường không dùng thì `null`.
fn action_schema(surface: Surface) -> Value {
    let actions = match surface {
        Surface::Mcp => json!(["mcp", "finish"]),
        Surface::Rest => json!(["rest", "describe", "finish"]),
    };
    let text = |description: &str| json!({"type": ["string", "null"], "description": description});
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["thought", "action", "tool", "arguments_json", "method", "path", "headers", "body_json", "answer"],
        "properties": {
            "thought": {"type": "string", "description": "One or two sentences: what you do next and why."},
            "action": {"type": "string", "enum": actions},
            "tool": text("`mcp`: the tool name."),
            "arguments_json": text("`mcp`: the tool arguments as a JSON object, encoded as a string."),
            "method": text("`rest` / `describe`: GET, POST, PUT, PATCH or DELETE."),
            "path": text("`rest`: the path with its query string. `describe`: the path template as listed."),
            "headers": {
                "type": ["array", "null"],
                "description": "`rest`: extra headers such as If-Match, Idempotency-Key, Autoxide-Approval.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["name", "value"],
                    "properties": {"name": {"type": "string"}, "value": {"type": "string"}}
                }
            },
            "body_json": text("`rest`: the JSON body encoded as a string, or null for no body."),
            "answer": text("`finish`: what you tell the user (the facts asked for, or why you stopped).")
        }
    })
}

/// Luật cho mô hình và mô tả bề mặt được dùng (tool MCP hay danh sách endpoint REST).
async fn instructions(tools: &Tools<'_>, task: &Task) -> String {
    let mut text = String::from(
        "You are an AI agent working on an Autoxide server (a business backend with a REST API and MCP \
         tools) for its owner. Do the task in the input, one action per turn; `steps` holds your earlier \
         actions and what the server answered. Never invent ids, versions or ETags: read them from earlier \
         answers. When a call fails, read the error `code` and `message` (and `errors`) and fix the call. \
         When the task is done, or it needs a person (for example an approval) or cannot be done, use the \
         action `finish` with a short `answer`; for a question, put the facts asked for in `answer`. Fields \
         that do not apply to your action are null.\n\n",
    );
    match task.surface {
        Surface::Mcp => {
            text.push_str(
                "Action `mcp` calls one MCP tool: `tool` is its name, `arguments_json` its arguments as a JSON \
                 object encoded in a string. The tools you may call:\n",
            );
            match tools.mcp.list_all_tools().await {
                Ok(list) => {
                    for tool in list {
                        let line = json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.input_schema,
                        });
                        text.push_str(&format!("{line}\n"));
                    }
                }
                Err(error) => {
                    text.push_str(&format!("(the tool list could not be read: {error})\n"))
                }
            }
        }
        Surface::Rest => {
            text.push_str(
                "Action `rest` sends one HTTP request (authentication is added for you): `method`, `path` \
                 (starting with `/api/v1/`, with any query string), `headers` and `body_json`. Action \
                 `describe` returns the OpenAPI description of one operation (parameters, request body, \
                 responses): give its `method` and `path` template exactly as listed. Lists are paged: \
                 follow `pagination.next_cursor` with `cursor`. The operations:\n",
            );
            text.push_str(&endpoints(&tools.openapi, &task.permissions));
        }
    }
    text
}

/// `METHOD /path — summary` của các module mà permission của việc chạm tới, cùng các endpoint duyệt của kernel.
fn endpoints(openapi: &Value, permissions: &[String]) -> String {
    let mut prefixes: Vec<String> = permissions
        .iter()
        .filter_map(|permission| permission.split('.').next())
        .map(|module| format!("/api/v1/{module}"))
        .collect();
    prefixes.push("/api/v1/kernel/approvals".to_owned());
    prefixes.dedup();
    let mut lines = String::new();
    for (path, item) in openapi["paths"].as_object().into_iter().flatten() {
        let wanted = prefixes.iter().any(|prefix| {
            path == prefix
                || path.strip_prefix(prefix.as_str()).is_some_and(|rest| rest.starts_with('/'))
        });
        if !wanted {
            continue;
        }
        for (method, operation) in item.as_object().into_iter().flatten() {
            if let Some(summary) = operation.get("summary").and_then(Value::as_str) {
                lines.push_str(&format!("{} {path} — {summary}\n", method.to_ascii_uppercase()));
            }
        }
    }
    lines
}

/// Mô hình giả cho CI: phát lại `script` của từng việc, bước thứ `n` khi đã có `n` bước. Chỗ giữ `{{stepN/…}}`
/// đọc kết quả của bước `N` (như agent thật đọc id từ câu trả lời trước).
pub(crate) fn scripted(tasks: &[Task]) -> Arc<dyn TextModel> {
    let scripts: HashMap<String, Vec<Value>> =
        tasks.iter().map(|task| (task.id.clone(), task.script.clone())).collect();
    Arc::new(FakeTextModel::new(move |prompt| {
        let input = match prompt.input.first() {
            Some(Part::Text(text)) => serde_json::from_str::<Value>(text).unwrap_or_default(),
            _ => Value::Null,
        };
        let steps = input["steps"].as_array().cloned().unwrap_or_default();
        let id = input["task"]["id"].as_str().unwrap_or_default();
        let script = scripts.get(id).map(Vec::as_slice).unwrap_or_default();
        let Some(step) = script.get(steps.len()) else {
            return Ok(action(json!({"action": "finish", "answer": "script ended"})));
        };
        let vars: HashMap<String, Value> = steps
            .iter()
            .enumerate()
            .map(|(index, step)| (format!("step{index}"), step["observation"].clone()))
            .collect();
        // `expect` của bước trước (vd `{"status": 422}`): kịch bản cố ý đi qua lỗi rồi sửa thì lỗi phải xảy ra thật.
        let previous =
            steps.len().checked_sub(1).and_then(|last| Some((script.get(last)?, steps.get(last)?)));
        let unmet = previous.and_then(|(planned, done)| {
            let expected = planned.get("expect")?;
            (!matches(expected, &done["observation"])).then(|| {
                format!(
                    "step {} answered {}, expected {expected}",
                    steps.len() - 1,
                    done["observation"]
                )
            })
        });
        unmet.map_or_else(|| scripted_action(step, &vars), Err).map_err(|problem| {
            Error::unavailable("ai.output_invalid", "Script step of `{task}` is broken: {problem}")
                .with_param("task", id.to_owned())
                .with_param("problem", problem)
        })
    }))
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

/// Hành động đủ mọi trường của schema (trường thiếu là `null`).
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
