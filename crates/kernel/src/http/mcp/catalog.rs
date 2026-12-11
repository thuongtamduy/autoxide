//! The resources and prompts of the MCP server: `resources/list`, `resources/read`, `prompts/list`, `prompts/get`,
//! filtered by permission and by the tenant's plan like the tools.

use serde_json::{Map, Value, json};

use super::protocol::{self, RpcError};
use super::transport::Caller;
use super::{McpServer, object};
use crate::error::Error;
use crate::mcp::{McpResource, Prompt, PromptMessage};

// Khối `impl` thứ hai của cùng kiểu: Rust cho tách phương thức của một kiểu ra nhiều file; file con đọc được trường
// riêng tư của `McpServer` vì nó là module con của nơi khai kiểu.
impl McpServer {
    pub(super) async fn list_resources(&self, caller: &Caller) -> Vec<Value> {
        let mut listed = Vec::new();
        for resource in self.resources.iter().filter(|resource| resource.allows(&caller.principal))
        {
            if matches!(
                self.module_allowed(resource.module(), caller.tenant.id()).await,
                Ok((true, _))
            ) {
                listed.push(describe_resource(resource));
            }
        }
        listed
    }

    pub(super) async fn read_resource(
        &self,
        params: &Map<String, Value>,
        caller: &Caller,
    ) -> Result<Map<String, Value>, RpcError> {
        let uri = params.get("uri").and_then(Value::as_str).unwrap_or_default();
        // Resource không có, không được đọc, hay thuộc module gói của khách không có: cùng một lỗi.
        let unknown = || {
            RpcError::invalid_params(format!(
                "Unknown resource `{uri}`. Call `resources/list` for the resources you may read."
            ))
        };
        let resource = self
            .resources
            .iter()
            .find(|resource| resource.uri() == uri && resource.allows(&caller.principal))
            .ok_or_else(unknown)?;
        if !matches!(
            self.module_allowed(resource.module(), caller.tenant.id()).await,
            Ok((true, _))
        ) {
            return Err(unknown());
        }
        // Như REST và tool: permission nhạy cảm cần xác nhận lại gần đây, không chỉ "có permission".
        resource
            .authorize(&caller.principal)
            .map_err(|error| self.protocol_error(resource.uri(), &error, caller))?;
        self.charge(resource.module(), caller)
            .await
            .map_err(|error| self.protocol_error(resource.uri(), &error, caller))?;
        metrics::counter!("mcp_resource_reads_total").increment(1);
        let text = resource
            .read(caller.tenant.clone(), caller.principal.clone())
            .await
            .map_err(|error| self.protocol_error(resource.uri(), &error, caller))?;
        Ok(object(json!({
            "contents": [{"uri": resource.uri(), "mimeType": resource.mime_type(), "text": text}]
        })))
    }

    pub(super) async fn list_prompts(&self, caller: &Caller) -> Vec<Value> {
        let mut listed = Vec::new();
        for prompt in self.prompts.iter().filter(|prompt| prompt.allows(&caller.principal)) {
            let module = prompt.name().split('.').next().unwrap_or_default();
            if matches!(self.module_allowed(module, caller.tenant.id()).await, Ok((true, _))) {
                listed.push(describe_prompt(prompt));
            }
        }
        listed
    }

    pub(super) async fn get_prompt(
        &self,
        params: &Map<String, Value>,
        caller: &Caller,
    ) -> Result<Map<String, Value>, RpcError> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
        let unknown = || {
            RpcError::invalid_params(format!(
                "Unknown prompt `{name}`. Call `prompts/list` for the prompts you may use."
            ))
        };
        let prompt = self
            .prompts
            .iter()
            .find(|prompt| prompt.name() == name && prompt.allows(&caller.principal))
            .ok_or_else(unknown)?;
        let module = prompt.name().split('.').next().unwrap_or_default();
        if !matches!(self.module_allowed(module, caller.tenant.id()).await, Ok((true, _))) {
            return Err(unknown());
        }
        self.charge(module, caller)
            .await
            .map_err(|error| self.protocol_error(prompt.name(), &error, caller))?;
        let mut values = std::collections::BTreeMap::new();
        let mut invalid = Vec::new();
        let arguments = match params.get("arguments") {
            Some(Value::Object(arguments)) => arguments.clone(),
            _ => Map::new(),
        };
        for (name, value) in arguments {
            match value {
                Value::String(text) => {
                    values.insert(name, text);
                }
                // Client MCP gửi đối số là chuỗi; số hay bool đổi sang chuỗi cho tiện.
                Value::Number(_) | Value::Bool(_) => {
                    values.insert(name, value.to_string());
                }
                _ => {
                    invalid.push(crate::error::FieldError::new(name, "invalid", "must be a string"))
                }
            }
        }
        if !invalid.is_empty() {
            let error = Error::validation(invalid);
            return Err(self.protocol_error(prompt.name(), &error, caller));
        }
        if values.values().any(|value| value.contains('\0')) {
            return Err(self.protocol_error(prompt.name(), &crate::http::nul_refused(), caller));
        }
        let messages = prompt
            .render(values)
            .map_err(|error| self.protocol_error(prompt.name(), &error, caller))?;
        let messages: Vec<Value> = messages
            .into_iter()
            .map(|message| {
                let (role, text) = match message {
                    PromptMessage::User(text) => ("user", text),
                    PromptMessage::Assistant(text) => ("assistant", text),
                };
                json!({"role": role, "content": protocol::text_block(text)})
            })
            .collect();
        Ok(object(json!({"description": prompt.description(), "messages": messages})))
    }
}

/// A resource for `resources/list`; the description includes the required permission, like a tool.
fn describe_resource(resource: &McpResource) -> Value {
    let mut description = resource.description().to_owned();
    if let Some(permission) = resource.permission() {
        description.push_str(&format!(" Requires permission `{}`.", permission.name()));
    }
    json!({
        "uri": resource.uri(),
        "name": resource.name(),
        "description": description,
        "mimeType": resource.mime_type(),
    })
}

/// A prompt for `prompts/list`; the description includes the tool the prompt leads to.
fn describe_prompt(prompt: &Prompt) -> Value {
    let mut description = prompt.description().to_owned();
    let tools = prompt.tools();
    if !tools.is_empty() {
        let names: Vec<String> = tools.iter().map(|tool| format!("`{tool}`")).collect();
        description.push_str(&format!(" Leads to the tools {}.", names.join(", ")));
    }
    let arguments: Vec<Value> = prompt
        .arguments()
        .iter()
        .map(|argument| {
            json!({
                "name": argument.name,
                "description": argument.description,
                "required": argument.required,
            })
        })
        .collect();
    json!({"name": prompt.name(), "description": description, "arguments": arguments})
}
