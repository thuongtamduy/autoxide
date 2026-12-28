//! Asking the user for missing input before a tool runs (MCP elicitation in form mode, through multi round-trip
//! requests, spec 2026-07-28): see [`Elicitation`](crate::mcp::Elicitation).
//!
//! The server keeps nothing between the two calls and sends no `requestState`: the retry carries the
//! original arguments again plus the answer in `inputResponses`, and the answer only fills the asked fields,
//! which the tool validates like any argument. It grants nothing the caller could not send as arguments.

use serde_json::{Map, Value, json};

use super::McpServer;
use super::protocol::RpcError;
use super::transport::Caller;
use crate::error::Error;
use crate::mcp::Tool;

/// The key of the one input request (`inputRequests` / `inputResponses`).
const KEY: &str = "missing_input";

/// What to do with a call before running the tool.
pub(super) enum Next {
    /// Run the tool with the arguments (perhaps completed from the user's answer).
    Run,
    /// Answer with this `InputRequiredResult`.
    Ask(Map<String, Value>),
    /// The tool does not run: the user declined or dismissed the form, or the call would be refused anyway
    /// (checked before asking, so nobody fills a form for nothing).
    Refused(Error),
}

impl McpServer {
    /// Puts the user's answer (`inputResponses`) into `arguments`; when asked fields are still missing and the
    /// client can show a form, the `InputRequiredResult` asking for them.
    pub(super) async fn ask_for_missing(
        &self,
        tool: &Tool,
        arguments: &mut Value,
        params: &Map<String, Value>,
        caller: &Caller,
    ) -> Result<Next, RpcError> {
        let Some(elicitation) = tool.elicitation() else { return Ok(Next::Run) };
        if !caller.elicitation {
            return Ok(Next::Run);
        }
        if let Some(response) =
            params.get("inputResponses").and_then(|responses| responses.get(KEY))
        {
            let malformed = || {
                RpcError::invalid_params(
                    "`inputResponses.missing_input` is not an elicitation result",
                )
            };
            match response.get("action").and_then(Value::as_str).ok_or_else(malformed)? {
                "accept" => {
                    let content = response.get("content").and_then(Value::as_object);
                    if !arguments.is_object() {
                        *arguments = Value::Object(Map::new());
                    }
                    // Chỉ lấy các trường đã hỏi; trường lạ bị bỏ qua (đặc tả).
                    if let (Some(content), Some(target)) = (content, arguments.as_object_mut()) {
                        for field in elicitation.fields() {
                            if let Some(value) =
                                content.get(*field).filter(|value| !value.is_null())
                            {
                                target.insert((*field).to_owned(), value.clone());
                            }
                        }
                    }
                }
                "decline" | "cancel" => {
                    if let Err(error) = self.admit_form_turn(caller).await {
                        return Ok(Next::Refused(error));
                    }
                    return Ok(Next::Refused(
                        Error::bad_request(
                            "input_declined",
                            "The user did not give the input `{tool}` asked for, so it did not run.",
                        )
                        .with_param("tool", tool.name().to_owned()),
                    ));
                }
                _ => return Err(malformed()),
            }
        }
        let missing = elicitation.missing(arguments);
        if missing.is_empty() {
            return Ok(Next::Run);
        }
        // Lượt này không chạy tool nên không qua `invoke`: đếm vào giới hạn theo khách ở đây, trước mọi kiểm khác như
        // `invoke` (lời gọi bị từ chối cũng đếm).
        if let Err(error) = self.admit_form_turn(caller).await {
            return Ok(Next::Refused(error));
        }
        // Lời gọi đằng nào cũng bị từ chối (permission, step-up, gói, khách chỉ đọc, hết lượng, cần người duyệt): báo
        // ngay, không bắt người dùng điền form vô ích.
        let Caller { tenant, principal, .. } = caller;
        let budget = crate::http::tenant_rate_limit::budget_tenant(principal);
        if let Err(error) =
            super::precheck(&self.entitlements, tool, tenant, principal, arguments, budget).await
        {
            return Ok(Next::Refused(error));
        }
        // Chỉ hỏi những trường còn thiếu.
        let mut schema = elicitation.schema().clone();
        if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
            properties.retain(|name, _| missing.contains(&name.as_str()));
        }
        schema["required"] = json!(missing);
        let mut result = Map::new();
        result.insert("resultType".to_owned(), Value::from("input_required"));
        result.insert(
            "inputRequests".to_owned(),
            json!({KEY: {
                "method": "elicitation/create",
                "params": {"mode": "form", "message": elicitation.message(), "requestedSchema": schema},
            }}),
        );
        Ok(Next::Ask(result))
    }

    /// A call that ends here without running the tool (the form returned, the answer declined) is still a request
    /// of the tenant: the same per-tenant rate limit as `tools/call`, without using the `kernel.api_requests` quota.
    /// The call that runs the tool is counted once, by `invoke`.
    async fn admit_form_turn(&self, caller: &Caller) -> Result<(), Error> {
        let budget = crate::http::tenant_rate_limit::budget_tenant(&caller.principal);
        match (&self.tenant_limiter, budget) {
            (Some(limiter), Some(tenant)) => limiter.admit(tenant).await,
            _ => Ok(()),
        }
    }
}
