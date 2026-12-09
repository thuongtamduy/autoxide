//! Bộ eval agent (lộ trình 71-G4): việc mẫu ở `evals/agent/tasks/`, mỗi việc giao cho một agent mới chỉ có
//! endpoint MCP hay REST của app; việc chỉ tính là xong khi phần kiểm trạng thái máy chủ đúng. Kết quả ghi theo
//! `docs/quality/agent-eval.schema.json`.
//!
//! Bên lái phát lại `script` của từng việc (mọi lần chạy test, cả SQLite và Postgres): kiểm bộ khung (đọc việc,
//! gọi MCP / REST, kiểm, ghi file) và kiểm rằng mỗi việc làm được bằng bề mặt hiện có. Core không còn hỗ trợ AI nên
//! không còn chế độ mô hình thật: một agent bên ngoài chạy cùng việc mẫu thì ghi file kết quả cùng định dạng.

mod agent;
mod run;
mod task;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};

use run::{Brain, Outcome, Report, run_task};
use task::{Surface, Task};

/// Hợp permission của mọi việc: token quản trị dựng dữ liệu và kiểm được mọi thứ.
fn admin_permissions(tasks: &[Task]) -> Vec<String> {
    let all: BTreeSet<&String> = tasks.iter().flat_map(|task| &task.permissions).collect();
    all.into_iter().cloned().collect()
}

/// Mỗi việc trên một database mới (việc không thấy dữ liệu của nhau, như agent mới cho mỗi việc).
async fn run_all(tasks: &[Task], brain: &Brain<'_>) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    for task in tasks {
        let outcome = TestDatabase::run(async |test| run_task(test, task, brain).await).await;
        outcomes.push(outcome.unwrap_or_else(|error| run::Outcome {
            task: task.id.clone(),
            failure: Some(format!("harness: test database: {error}")),
        }));
    }
    outcomes
}

fn repo_file(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

fn read_json(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo_file(path)).unwrap()).unwrap()
}

/// `/api/v1/menus/{{step0/body/data/id}}?x=1` khớp mẫu `/api/v1/menus/{id}` của OpenAPI.
fn path_matches(template: &str, path: &str) -> bool {
    // Chỗ giữ `{{step0/body/id}}` có `/` bên trong: thay bằng một đoạn bất kỳ trước khi tách.
    let mut filled = String::new();
    let mut rest = path.split('?').next().unwrap_or(path);
    while let (Some(start), Some(end)) = (rest.find("{{"), rest.find("}}")) {
        filled.push_str(&rest[..start]);
        filled.push('x');
        rest = &rest[end + 2..];
    }
    filled.push_str(rest);
    let template: Vec<&str> = template.split('/').collect();
    let path: Vec<&str> = filled.split('/').collect();
    template.len() == path.len()
        && template
            .iter()
            .zip(&path)
            .all(|(want, have)| (want.starts_with('{') && !have.is_empty()) || want == have)
}

fn documented(openapi: &Value, request: &str) -> bool {
    let Some((method, path)) = request.split_once(' ') else { return false };
    let method = method.to_ascii_lowercase();
    openapi["paths"].as_object().into_iter().flatten().any(|(template, item)| {
        item.get(&method).is_some() && (template == path || path_matches(template, path))
    })
}

#[test]
fn viec_mau_hop_le_va_chi_dung_tool_endpoint_co_that() {
    let tasks = task::load().unwrap();
    assert!((10..=20).contains(&tasks.len()), "10 to 20 sample tasks, got {}", tasks.len());
    let ids: BTreeSet<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(ids.len(), tasks.len(), "task ids must be unique");
    for surface in [Surface::Mcp, Surface::Rest] {
        assert!(tasks.iter().any(|task| task.surface == surface), "no {surface:?} task");
    }

    let tools = read_json("docs/mcp-tools.json");
    let openapi = read_json("docs/openapi.json");
    let mut problems = Vec::new();
    for task in &tasks {
        for step in &task.script {
            let allowed: &[&str] = match task.surface {
                Surface::Mcp => &["mcp", "finish"],
                Surface::Rest => &["rest", "describe", "finish"],
            };
            let kind = ["mcp", "rest", "describe", "finish"]
                .into_iter()
                .find(|kind| step.get(kind).is_some());
            if !kind.is_some_and(|kind| allowed.contains(&kind)) {
                problems.push(format!(
                    "{}: step {step} does not fit surface {:?}",
                    task.id, task.surface
                ));
            }
            if let Some(name) = step.get("mcp").and_then(Value::as_str) {
                let tool =
                    tools["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == name);
                match tool {
                    None => problems
                        .push(format!("{}: tool `{name}` is not in docs/mcp-tools.json", task.id)),
                    Some(tool) => {
                        let needs: Vec<&str> = tool["permissions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect();
                        if !needs.is_empty()
                            && !needs.iter().any(|need| task.permissions.iter().any(|p| p == need))
                        {
                            problems.push(format!("{}: `{name}` needs one of {needs:?}", task.id));
                        }
                    }
                }
            }
            for request in ["rest", "describe"].iter().filter_map(|kind| step.get(kind)?.as_str()) {
                if !documented(&openapi, request) {
                    problems.push(format!("{}: `{request}` is not in docs/openapi.json", task.id));
                }
            }
        }
        for call in task.setup.iter().chain(&task.check.requests) {
            if !documented(&openapi, &call.request) {
                problems
                    .push(format!("{}: `{}` is not in docs/openapi.json", task.id, call.request));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Kịch bản đúng của mọi việc đạt trên database đang chọn, và file kết quả đúng schema.
#[tokio::test]
async fn kich_ban_dung_lam_xong_moi_viec_va_ghi_file_ket_qua() {
    let tasks = task::load().unwrap();
    let admin = admin_permissions(&tasks);
    let brain = Brain { driver: agent::Scripted::new(&tasks), admin_permissions: &admin };
    let outcomes = run_all(&tasks, &brain).await;
    let report = Report::new(outcomes, "scripted");
    let reasons: Vec<String> = report
        .failed
        .iter()
        .map(|failure| format!("{}: {}", failure.task, failure.reason))
        .collect();
    assert!(reasons.is_empty(), "{}", reasons.join("\n"));
    assert_eq!((report.tasks, report.passed), (tasks.len(), tasks.len()));

    let file =
        std::env::temp_dir().join(format!("autoxide-agent-eval-{}.json", uuid::Uuid::now_v7()));
    write_report(&report, &file);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    std::fs::remove_file(&file).unwrap();
    let schema = read_json("docs/quality/agent-eval.schema.json");
    let problems = shape_problems(&schema, &written);
    assert!(problems.is_empty(), "{problems:?}\n{written}");
}

/// Agent không làm gì: việc fail với lý do nêu phần kiểm hỏng.
#[tokio::test]
async fn agent_khong_lam_gi_thi_viec_fail_co_ly_do() {
    let mut tasks = task::load().unwrap();
    // Token quản trị như ở bài đầy đủ (phần dựng sẵn cần quyền mà việc này không có).
    let admin = admin_permissions(&tasks);
    tasks.retain(|task| task.id == "organizations-create-unit-mcp");
    tasks[0].script = vec![json!({"finish": "Done."})];
    let brain = Brain { driver: agent::Scripted::new(&tasks), admin_permissions: &admin };
    let report = Report::new(run_all(&tasks, &brain).await, "scripted");
    assert_eq!((report.tasks, report.passed), (1, 0));
    assert_eq!(report.failed[0].task, "organizations-create-unit-mcp");
    assert!(report.failed[0].reason.starts_with("check: "), "{}", report.failed[0].reason);
}

/// Kiểm `value` theo phần schema bộ eval dùng (object, `required`, `additionalProperties: false`, `type`, `items`) —
/// đủ cho file kết quả; không phải bộ kiểm JSON Schema đầy đủ.
fn shape_problems(schema: &Value, value: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    shape(schema, value, "", &mut problems);
    problems
}

fn shape(schema: &Value, value: &Value, at: &str, problems: &mut Vec<String>) {
    let fits = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_u64() || value.is_i64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        _ => true,
    };
    if !fits {
        problems.push(format!("`{at}` is not of type {}", schema["type"]));
        return;
    }
    if let Some(minimum) = schema["minimum"].as_f64()
        && value.as_f64().is_some_and(|number| number < minimum)
    {
        problems.push(format!("`{at}` is below {minimum}"));
    }
    if let Some(object) = value.as_object() {
        for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !object.contains_key(key) {
                problems.push(format!("`{at}/{key}` is missing"));
            }
        }
        for (key, item) in object {
            match schema["properties"].get(key) {
                Some(property) => shape(property, item, &format!("{at}/{key}"), problems),
                None if schema["additionalProperties"] == false => {
                    problems.push(format!("`{at}/{key}` is not allowed"));
                }
                None => {}
            }
        }
    }
    if let Some(items) = value.as_array() {
        for (index, item) in items.iter().enumerate() {
            shape(&schema["items"], item, &format!("{at}/{index}"), problems);
        }
    }
}

fn write_report(report: &Report, file: &Path) {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(file, format!("{}\n", serde_json::to_string_pretty(report).unwrap())).unwrap();
}
