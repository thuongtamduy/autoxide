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
    if let Err(problem) = put_owner_behind(&app, task).await {
        outcome.failure = Some(format!("harness: {problem}"));
        return outcome;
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

/// Người gọi của key agent: đúng permission của việc, chủ key `owner`.
fn agent(task: &Task, owner: Uuid) -> Principal {
    Principal::new(owner, task.permissions.clone())
        .via_api_key(Uuid::from_u128(9))
        .with_actor_kind(ActorKind::Agent)
}

/// App với mọi module của binary, token `agent` (loại `Agent`, đúng permission của việc) và `admin`.
async fn build(test: &TestDatabase, task: &Task, brain: &Brain<'_>) -> Result<TestApp, String> {
    let admin: Vec<&str> = brain.admin_permissions.iter().map(String::as_str).collect();
    let mut builder = TestApp::builder(test)
        .principal(AGENT, agent(task, Uuid::from_u128(1)))
        .user(ADMIN, 2, &admin);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.map_err(|error| error.to_string())
}

/// Đặt một tài khoản thật đứng sau key của agent, với việc cần tới. Gọi sau phần dựng sẵn: dữ liệu của việc giữ thứ tự của nó.
async fn put_owner_behind(app: &TestApp, task: &Task) -> Result<(), String> {
    // Người đứng sau key phải là một tài khoản thật, như ở app thật (bộ xác thực của `auth` đọc dòng tài khoản ở mỗi request), với
    // việc hỏi module tài khoản về họ: dời nút tổ chức, và lệnh trên tài khoản người khác (xét lại quyền của họ lúc ghi). Việc mới sửa
    // role, membership hay key của người khác thì thêm permission của nó vào đây. Việc
    // khác thì không tạo, để không lệch phép đếm người dùng của chúng.
    let holds = |wanted: &str| task.permissions.iter().any(|name| name == wanted);
    let manages_users = holds("auth.users.manage");
    if !manages_users && !holds("organizations.units.write") {
        return Ok(());
    }
    let accounts = app.api::<dyn Accounts>().ok_or("no account module")?;
    let account = NewAccount::new("agent-owner@example.com", "Agent owner");
    let owner = accounts
        .create(&app.default_tenant(), account)
        .await
        .map_err(|error| format!("create the owner of the agent's key: {error}"))?;
    if manages_users {
        give_permissions(app, owner.id, &task.permissions).await?;
    }
    app.users().set(AGENT, agent(task, owner.id));
    Ok(())
}

/// Gán cho tài khoản `owner` một role có đúng `permissions` của việc: quyền của key không rộng hơn quyền của chủ nó.
async fn give_permissions(
    app: &TestApp,
    owner: Uuid,
    permissions: &[String],
) -> Result<(), String> {
    let role = json!({"name": "agent-owner", "permissions": permissions});
    let made = app.post("/api/v1/auth/roles").token(ADMIN).json(role).send().await;
    let made = made.map_err(|error| error.to_string())?;
    if !made.status_code().is_success() {
        return Err(format!("create the role of the agent's owner: {}", made.text()));
    }
    let given = json!({"role_ids": [made.json()["data"]["id"]]});
    let path = format!("/api/v1/auth/users/{owner}/roles");
    let given = app.put(&path).token(ADMIN).json(given).send().await;
    let given = given.map_err(|error| error.to_string())?;
    if !given.status_code().is_success() {
        return Err(format!("give the agent's owner its role: {}", given.text()));
    }
    Ok(())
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
