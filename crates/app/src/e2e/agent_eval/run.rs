//! Chạy một việc mẫu trên app mới (database riêng): dựng sẵn dữ liệu, giao cho agent, kiểm trạng thái máy chủ;
//! rồi gom kết quả mọi việc thành file đúng `docs/quality/agent-eval.schema.json`.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::unstable::ai::{TextModel, Usage};
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::agent::{self, AGENT, Tools};
use super::task::{Call, Task, fill, fill_str};

/// Token quản trị: dựng dữ liệu và kiểm kết quả, không phải agent.
const ADMIN: &str = "admin";

/// Kết quả một việc.
pub(crate) struct Outcome {
    pub(crate) task: String,
    /// `None`: đạt.
    pub(crate) failure: Option<String>,
    pub(crate) usage: Usage,
    pub(crate) model: Option<String>,
}

/// Mô hình làm việc: bản giả truyền vào, hay `None` để lấy `dyn TextModel` mà module `ai` của app công bố (cấu
/// hình bằng `settings`).
pub(crate) struct Brain<'a> {
    pub(crate) model: Option<Arc<dyn TextModel>>,
    pub(crate) settings: &'a [(String, String)],
    /// Permission của token quản trị: hợp của mọi việc, để kiểm được mọi thứ.
    pub(crate) admin_permissions: &'a [String],
}

pub(crate) async fn run_task(test: &TestDatabase, task: &Task, brain: &Brain<'_>) -> Outcome {
    let mut outcome =
        Outcome { task: task.id.clone(), failure: None, usage: Usage::default(), model: None };
    let app = match build(test, task, brain).await {
        Ok(app) => app,
        Err(problem) => {
            outcome.failure = Some(format!("harness: {problem}"));
            return outcome;
        }
    };
    let mut vars = HashMap::new();
    for call in &task.setup {
        if let Err(problem) = perform(&app, call, &mut vars).await {
            outcome.failure = Some(format!("harness setup: {problem}"));
            return outcome;
        }
    }
    let model = match &brain.model {
        Some(model) => Arc::clone(model),
        None => match app.api::<dyn TextModel>() {
            Some(model) => model,
            None => {
                outcome.failure =
                    Some("harness: the `ai` module published no TextModel".to_owned());
                return outcome;
            }
        },
    };
    let mcp = match app.mcp(AGENT).await {
        Ok(mcp) => mcp,
        Err(error) => {
            outcome.failure = Some(format!("harness: MCP: {error}"));
            return outcome;
        }
    };
    let openapi = serde_json::to_value(app.openapi()).unwrap_or_default();
    let tools = Tools { app: &app, mcp, openapi };
    let run = agent::run(model.as_ref(), &tools, task).await;
    outcome.usage = run.usage;
    outcome.model = run.model;
    let stuck_at = agent::last_error_code(&run.steps)
        .map(|code| format!(" (last API error: `{code}`)"))
        .unwrap_or_default();
    if let Some(stopped) = run.stopped {
        outcome.failure = Some(format!("{stopped}{stuck_at}"));
        return outcome;
    }
    let answer = run.answer.unwrap_or_default().to_lowercase();
    for expected in &task.check.answer_contains {
        if !answer.contains(&expected.to_lowercase()) {
            outcome.failure = Some(format!("the answer does not mention `{expected}`{stuck_at}"));
            return outcome;
        }
    }
    for call in &task.check.requests {
        if let Err(problem) = perform(&app, call, &mut vars).await {
            outcome.failure = Some(format!("check: {problem}{stuck_at}"));
            return outcome;
        }
    }
    outcome
}

/// App với mọi module của binary, token `agent` (loại `Agent`, đúng permission của việc) và `admin`.
async fn build(test: &TestDatabase, task: &Task, brain: &Brain<'_>) -> Result<TestApp, String> {
    let agent = Principal::new(Uuid::from_u128(1), task.permissions.clone())
        .via_api_key(Uuid::from_u128(9))
        .with_actor_kind(ActorKind::Agent);
    let admin: Vec<&str> = brain.admin_permissions.iter().map(String::as_str).collect();
    // Trần token theo ngày của module `ai` đếm theo khách; cả bộ eval chạy trong khách mặc định nên bỏ trần.
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_AI_DAILY_TOKEN_LIMIT", "0")
        .principal(AGENT, agent)
        .user(ADMIN, 2, &admin);
    for (name, value) in brain.settings {
        builder = builder.setting(name, value);
    }
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.map_err(|error| error.to_string())
}

/// Gửi một request của phần dựng sẵn / phần kiểm bằng token quản trị, kiểm mã và điều kiện, lưu kết quả.
async fn perform(
    app: &TestApp,
    call: &Call,
    vars: &mut HashMap<String, Value>,
) -> Result<(), String> {
    for i in 1..=call.repeat {
        vars.insert("i".to_owned(), json!(i));
        let request = fill_str(&call.request, vars)?;
        let (method, path) =
            request.split_once(' ').ok_or_else(|| format!("bad request `{request}`"))?;
        let method = Method::from_name(method).ok_or_else(|| format!("bad method `{method}`"))?;
        let mut builder = app.request(method, path).token(ADMIN);
        for (name, value) in &call.headers {
            builder = builder.header(name, &fill_str(value, vars)?);
        }
        if let Some(body) = &call.body {
            builder = builder.json(fill(body, vars)?);
        }
        let response = builder.send().await.map_err(|error| format!("`{request}`: {error}"))?;
        let status = response.status_code().as_u16();
        let body = response.json();
        let status_ok = match call.status {
            Some(expected) => status == expected,
            None => (200..300).contains(&status),
        };
        if !status_ok {
            return Err(format!("`{request}` answered {status}: {}", response.text()));
        }
        for assertion in &call.assert {
            if let Some(failure) = assertion.failure(&body) {
                return Err(format!("`{request}`: {failure}"));
            }
        }
        if let Some(name) = &call.save {
            let saved = match &call.select {
                Some(select) => select
                    .pick(&body)
                    .cloned()
                    .ok_or_else(|| format!("`{request}`: nothing in `{}` matches", select.from))?,
                None => agent::observe(&response),
            };
            vars.insert(name.clone(), saved);
        }
    }
    Ok(())
}

/// Giá theo triệu token, để tính `cost_usd`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pricing {
    pub(crate) input_per_mtok: f64,
    pub(crate) output_per_mtok: f64,
}

/// File kết quả (`docs/quality/agent-eval.schema.json`).
#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) model: String,
    pub(crate) date: String,
    pub(crate) version: String,
    pub(crate) tasks: usize,
    pub(crate) passed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cost_usd: Option<f64>,
    pub(crate) failed: Vec<Failure>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Failure {
    pub(crate) task: String,
    pub(crate) reason: String,
}

impl Report {
    /// Gom kết quả. Không có giá thì không ghi chi phí (schema cho bỏ trống khi không biết).
    pub(crate) fn new(
        outcomes: Vec<Outcome>,
        fallback_model: &str,
        pricing: Option<Pricing>,
    ) -> Self {
        let model = outcomes
            .iter()
            .find_map(|outcome| outcome.model.clone())
            .unwrap_or_else(|| fallback_model.to_owned());
        let (input, output) = outcomes.iter().fold((0, 0), |(input, output), outcome| {
            (input + outcome.usage.input_tokens, output + outcome.usage.output_tokens)
        });
        // Token là số nguyên nhỏ hơn 2^53 rất xa, đổi sang f64 không mất chính xác.
        #[expect(clippy::cast_precision_loss, reason = "token counts are far below 2^53")]
        let cost_usd = pricing.map(|price| {
            let cost = input as f64 * price.input_per_mtok / 1e6
                + output as f64 * price.output_per_mtok / 1e6;
            (cost * 10_000.0).round() / 10_000.0
        });
        let tasks = outcomes.len();
        let failed: Vec<Failure> = outcomes
            .into_iter()
            .filter_map(|outcome| {
                outcome.failure.map(|reason| Failure { task: outcome.task, reason })
            })
            .collect();
        Report {
            model,
            date: autoxide_kernel::time::Timestamp::now().date_utc().to_string(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tasks,
            passed: tasks - failed.len(),
            cost_usd,
            failed,
        }
    }
}
