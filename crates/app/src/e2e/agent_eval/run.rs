//! Chạy một việc mẫu trên app mới (database riêng): dựng sẵn dữ liệu, giao cho agent, kiểm trạng thái máy chủ;
//! rồi gom kết quả mọi việc thành file đúng `docs/quality/agent-eval.schema.json`.

use std::collections::HashMap;

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::agent::{self, AGENT, Scripted, Tools};
use super::task::{Call, Task, fill, fill_str};

/// Token quản trị: dựng dữ liệu và kiểm kết quả, không phải agent.
const ADMIN: &str = "admin";

/// Kết quả một việc.
pub(crate) struct Outcome {
    pub(crate) task: String,
    /// `None`: đạt.
    pub(crate) failure: Option<String>,
}

/// Bên lái (kịch bản) và quyền của token quản trị.
pub(crate) struct Brain<'a> {
    pub(crate) driver: Scripted,
    /// Permission của token quản trị: hợp của mọi việc, để kiểm được mọi thứ.
    pub(crate) admin_permissions: &'a [String],
}

pub(crate) async fn run_task(test: &TestDatabase, task: &Task, brain: &Brain<'_>) -> Outcome {
    let mut outcome = Outcome { task: task.id.clone(), failure: None };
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
    let mcp = match app.mcp(AGENT).await {
        Ok(mcp) => mcp,
        Err(error) => {
            outcome.failure = Some(format!("harness: MCP: {error}"));
            return outcome;
        }
    };
    let openapi = serde_json::to_value(app.openapi()).unwrap_or_default();
    let tools = Tools { app: &app, mcp, openapi };
    let run = agent::run(&brain.driver, &tools, task).await;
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
    let agent = |owner: Uuid| {
        Principal::new(owner, task.permissions.clone())
            .via_api_key(Uuid::from_u128(9))
            .with_actor_kind(ActorKind::Agent)
    };
    let admin: Vec<&str> = brain.admin_permissions.iter().map(String::as_str).collect();
    let mut builder =
        TestApp::builder(test).principal(AGENT, agent(Uuid::from_u128(1))).user(ADMIN, 2, &admin);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.map_err(|error| error.to_string())?;
    // Dời nút tổ chức hỏi module tài khoản về người đứng sau key: việc đó cần chủ key là một tài khoản thật. Việc khác thì
    // không tạo, để không lệch phép đếm người dùng của chúng.
    if !task.permissions.iter().any(|name| name == "organizations.units.write") {
        return Ok(app);
    }
    let accounts = app.api::<dyn Accounts>().ok_or("no account module")?;
    let account = NewAccount::new("agent-owner@example.com", "Agent owner");
    let owner = accounts
        .create(&app.default_tenant(), account)
        .await
        .map_err(|error| format!("create the owner of the agent's key: {error}"))?;
    app.users().set(AGENT, agent(owner.id));
    Ok(app)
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

/// File kết quả (`docs/quality/agent-eval.schema.json`).
#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) model: String,
    pub(crate) date: String,
    pub(crate) version: String,
    pub(crate) tasks: usize,
    pub(crate) passed: usize,
    pub(crate) failed: Vec<Failure>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Failure {
    pub(crate) task: String,
    pub(crate) reason: String,
}

impl Report {
    /// Gom kết quả của bên lái `model`. Không có mô hình nên không có chi phí (`cost_usd` bỏ trống, schema cho phép).
    pub(crate) fn new(outcomes: Vec<Outcome>, model: &str) -> Self {
        let tasks = outcomes.len();
        let failed: Vec<Failure> = outcomes
            .into_iter()
            .filter_map(|outcome| {
                outcome.failure.map(|reason| Failure { task: outcome.task, reason })
            })
            .collect();
        Report {
            model: model.to_owned(),
            date: autoxide_kernel::time::Timestamp::now().date_utc().to_string(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tasks,
            passed: tasks - failed.len(),
            failed,
        }
    }
}
