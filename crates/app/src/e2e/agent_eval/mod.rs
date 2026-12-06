//! Bộ eval bằng agent thật (lộ trình 71-G4): việc mẫu ở `evals/agent/tasks/`, mỗi việc giao cho một agent mới
//! chỉ có endpoint MCP hay REST của app; việc chỉ tính là xong khi phần kiểm trạng thái máy chủ đúng. Kết quả
//! ghi theo `docs/quality/agent-eval.schema.json` (`scripts/release-metrics.py --agent-eval` đọc).
//!
//! Hai chế độ, cùng một bộ khung:
//! - CI (mọi lần chạy test, cả SQLite và Postgres): mô hình giả phát lại `script` của từng việc — kiểm bộ khung
//!   (đọc việc, gọi MCP / REST, kiểm, ghi file) và kiểm rằng mỗi việc làm được bằng bề mặt hiện có.
//! - Mô hình thật (`#[ignore]`, workflow `agent-eval.yml` hằng đêm): mô hình là module `ai` cấu hình bằng
//!   `AUTOXIDE_AI_*`. Cách chạy ở `docs/quality/README.md`.

mod agent;
mod run;
mod task;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};

use run::{Brain, Outcome, Pricing, Report, run_task};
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
            usage: Default::default(),
            model: None,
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
    let brain =
        Brain { model: Some(agent::scripted(&tasks)), settings: &[], admin_permissions: &admin };
    let outcomes = run_all(&tasks, &brain).await;
    let pricing = Pricing { input_per_mtok: 3.0, output_per_mtok: 15.0 };
    let report = Report::new(outcomes, "unused", Some(pricing));
    let reasons: Vec<String> = report
        .failed
        .iter()
        .map(|failure| format!("{}: {}", failure.task, failure.reason))
        .collect();
    assert!(reasons.is_empty(), "{}", reasons.join("\n"));
    assert_eq!(
        (report.tasks, report.passed, report.model.as_str()),
        (tasks.len(), tasks.len(), "fake-model")
    );
    assert!(report.cost_usd.is_some_and(|cost| cost > 0.0), "{report:?}");

    let file =
        std::env::temp_dir().join(format!("autoxide-agent-eval-{}.json", uuid::Uuid::now_v7()));
    write_report(&report, &file);
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    std::fs::remove_file(&file).unwrap();
    let schema = read_json("docs/quality/agent-eval.schema.json");
    let problems = autoxide_kernel::unstable::ai::schema::problems(&schema, &written);
    assert!(problems.is_empty(), "{problems:?}\n{written}");
}

/// Agent không làm gì: việc fail với lý do nêu phần kiểm hỏng; không có giá thì không ghi chi phí.
#[tokio::test]
async fn agent_khong_lam_gi_thi_viec_fail_co_ly_do() {
    let mut tasks = task::load().unwrap();
    tasks.retain(|task| task.id == "menus-create-mcp");
    tasks[0].script = vec![json!({"finish": "Done."})];
    let admin = admin_permissions(&tasks);
    let brain =
        Brain { model: Some(agent::scripted(&tasks)), settings: &[], admin_permissions: &admin };
    let report = Report::new(run_all(&tasks, &brain).await, "unused", None);
    assert_eq!((report.tasks, report.passed, report.cost_usd), (1, 0, None));
    assert_eq!(report.failed[0].task, "menus-create-mcp");
    assert!(report.failed[0].reason.starts_with("check: "), "{}", report.failed[0].reason);
}

fn write_report(report: &Report, file: &Path) {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(file, format!("{}\n", serde_json::to_string_pretty(report).unwrap())).unwrap();
}

/// Chế độ mô hình thật: `cargo test -p autoxide --lib e2e::agent_eval::mo_hinh_that -- --ignored`, với
/// `AUTOXIDE_AI_PROVIDER` (và khoá, model) như khi bật AI cho máy chủ. Biến tuỳ chọn: `AGENT_EVAL_OUTPUT` (nơi
/// ghi file), `AGENT_EVAL_TASKS` (mã việc, cách nhau dấu phẩy), `AGENT_EVAL_USD_PER_MTOK_INPUT` /
/// `AGENT_EVAL_USD_PER_MTOK_OUTPUT` (giá để tính `cost_usd`). Không tự đỏ khi tỉ lệ thấp: workflow so ngưỡng.
#[tokio::test]
#[ignore = "calls a real AI provider; run by .github/workflows/agent-eval.yml"]
async fn mo_hinh_that() {
    // Đọc biến môi trường qua `ConfigSource` của kernel (luật `env-access`), như chính máy chủ.
    let source = ConfigSource::load(Path::new(".env")).unwrap();
    let provider = source.get("AUTOXIDE_AI_PROVIDER").unwrap_or("none");
    assert_ne!(
        provider, "none",
        "set AUTOXIDE_AI_PROVIDER (and AUTOXIDE_AI_API_KEY, AUTOXIDE_AI_MODEL)"
    );
    let settings: Vec<(String, String)> = source
        .names()
        .filter(|name| name.starts_with("AUTOXIDE_AI_"))
        .filter_map(|name| Some((name.to_owned(), source.get(name)?.to_owned())))
        .collect();
    let mut tasks = task::load().unwrap();
    if let Some(only) = source.get("AGENT_EVAL_TASKS") {
        let only: BTreeSet<&str> = only.split(',').map(str::trim).collect();
        tasks.retain(|task| only.contains(task.id.as_str()));
    }
    let price = |name: &str| source.get(name).map(|value| value.parse::<f64>().unwrap());
    let pricing =
        match (price("AGENT_EVAL_USD_PER_MTOK_INPUT"), price("AGENT_EVAL_USD_PER_MTOK_OUTPUT")) {
            (Some(input_per_mtok), Some(output_per_mtok)) => {
                Some(Pricing { input_per_mtok, output_per_mtok })
            }
            _ => None,
        };
    let admin = admin_permissions(&tasks);
    let brain = Brain { model: None, settings: &settings, admin_permissions: &admin };
    let fallback = source.get("AUTOXIDE_AI_MODEL").unwrap_or(provider).to_owned();
    let report = Report::new(run_all(&tasks, &brain).await, &fallback, pricing);
    let file = source
        .get("AGENT_EVAL_OUTPUT")
        .map_or_else(|| repo_file("target/agent-eval/agent-eval.json"), PathBuf::from);
    write_report(&report, &file);
    tracing::info!(
        file = %file.display(),
        passed = report.passed,
        tasks = report.tasks,
        "agent eval finished"
    );
}
