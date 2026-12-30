//! MCP tools whose every call waits for a person (`Tool::requires_approval_over_mcp`): the first call records the
//! request and answers `kernel.approval_pending`; once a person approved it outside MCP, the same call (same tool, same
//! arguments, same credential) runs once.
//!
//! The rows, who may decide, and what the approved command may do are those of a REST command ([`gate`](super::gate)).
//! Two things differ: the caller names no approval (a model cannot set a header, so the kernel finds the one for exactly
//! this call), and the version of the record is the argument `version`.

use serde_json::{Map, Value};

use super::*;
use crate::access::Authenticator;

/// What the MCP endpoint needs to run an approved call.
#[derive(Clone)]
pub(crate) struct OverMcp {
    pub authenticator: Arc<dyn Authenticator>,
    /// See [`Rules`]: which permissions are scoped.
    pub catalog: Option<crate::access::PermissionCatalog>,
}

/// An approved call, ready to run.
pub(crate) struct Admitted {
    /// The caller with no more than they could do when they asked and no more than the approver may do.
    pub principal: Principal,
    /// The approval is for one version of the record.
    versioned: bool,
}

impl Admitted {
    /// `error` of the approved call as the caller gets it: a record that changed since they asked needs a new approval.
    pub(crate) fn refusal(&self, error: Error) -> Error {
        if self.versioned && error.kind() == crate::error::ErrorKind::PreconditionFailed {
            return version::outdated(Some(&error));
        }
        error
    }
}

impl OverMcp {
    /// The approved call of `tool` by `principal` with exactly `arguments`, its approval used up; otherwise the error to
    /// answer: the request that waits for a person (`kernel.approval_pending`), recorded now or by an earlier identical call.
    pub(crate) async fn admit(
        &self,
        tool: &crate::mcp::Tool,
        tenant: &TenantContext,
        principal: Principal,
        arguments: &Value,
    ) -> Result<Admitted, Error> {
        let schema = tool.input_schema();
        let versioned = version::of_tool(schema, arguments)?;
        let body = canonical(arguments).to_string();
        let head = format!("{}\n", tool.name());
        let hash = hashed(tenant, "autoxide/approvals/tool/v1", &head, body.as_bytes()).await?;
        // Đọc TRƯỚC khi tìm lượt duyệt: `ask` so với nó để biết một lời gọi giống hệt vừa dùng lượt trong lúc này.
        let ended = command::ended_before(tenant, &principal, &hash).await?;
        let since = command::Since(ended.map(|ended| ended.id));
        let id = match command::usable_of(tenant, &principal, &hash).await? {
            Some(id) => id,
            None => self.ask(tool, tenant, &principal, body.as_bytes(), &hash, since).await?,
        };
        let (user, credential) = (principal.user_id(), principal.credential_id());
        let authenticator = Some(self.authenticator.as_ref());
        let catalog = self.catalog.as_ref();
        let used =
            command::consume(tenant, id, user, credential, &hash, authenticator, catalog).await?;
        // Lời gọi giống hệt chạy song song vừa dùng nó: lệnh có thể ĐÃ chạy, nên không tự xin thêm một lượt.
        let Some(command::Used { requester, approval, approver }) = used else {
            return Err(just_used(tool.name()));
        };
        let principal =
            within_approved(tenant, principal, &requester, approver, approval, catalog).await?;
        // Phần chung có thể không còn permission nào mở được tool (lúc xin có quyền này, lúc chạy có quyền kia): thân tool
        // không phải tự hỏi lại điều đã khai ở `requires`.
        tool.authorize(&principal)?;
        Ok(Admitted { principal, versioned })
    }

    /// Records the request for this call and answers `kernel.approval_pending`; `Ok`: the approval of an earlier identical
    /// request, given at this very moment. `since`: what had ended when this call came in.
    async fn ask(
        &self,
        tool: &crate::mcp::Tool,
        tenant: &TenantContext,
        principal: &Principal,
        body: &[u8],
        hash: &str,
        since: command::Since,
    ) -> Result<Uuid, Error> {
        let permissions: Vec<String> = tool
            .permissions()
            .chain(tool.also_required().iter().copied())
            .map(|permission| permission.name().to_owned())
            .collect();
        // Lệnh không đòi permission thì chỉ chính chủ duyệt, mà tài khoản dịch vụ không bao giờ có phiên đăng nhập.
        if permissions.is_empty() && principal.actor_kind() == ActorKind::Service {
            return Err(Error::forbidden(
                "kernel.approval_no_decider",
                "Nothing was done: only the person who calls `{tool}` can approve it, and a service account never signs \
                 in. Call it as a person.",
            )
            .with_param("tool", tool.name()));
        }
        let schema = tool.input_schema();
        let asked = command::Asked {
            what: command::What::Tool(tool.name()),
            schema: &details::BodySchema::of(schema, schema),
            body,
            permissions: &permissions,
            requester: requester_snapshot(principal)?,
            hash,
        };
        // Người duyệt bấm, từ chối, hay lời gọi giống hệt dùng lượt đúng lúc này: xem lại từ đầu, vài lần.
        for _ in 0..4 {
            let waiting =
                match command::waiting_for(tenant, principal, &asked, Some(&since)).await? {
                    Some(id) => Some(find_view_latest(tenant, id).await?),
                    None => None,
                };
            // Lượt được duyệt sau khi lời gọi này tới đã có lời gọi giống hệt dùng: lệnh đã chạy cho ý định này. Yêu cầu đang chờ, nếu
            // có, là của người muốn chạy thêm lần nữa: để yên cho họ.
            let previous = command::ended_before(tenant, principal, hash).await?;
            if let Some(previous) = &previous
                && previous.status == "used"
                && Some(previous.id) != since.0
            {
                return Err(just_used(tool.name()));
            }
            match waiting {
                Some(waiting) if waiting.status == "pending" => {
                    return Err(pending(tool.name(), &waiting, previous.as_ref()));
                }
                Some(waiting) if waiting.status == "approved" => return Ok(waiting.id),
                _ => {}
            }
            if let Some(id) = command::usable_of(tenant, principal, hash).await? {
                return Ok(id);
            }
        }
        Err(command::busy())
    }
}

/// The answer to a call that lost its approval to an identical one.
fn just_used(tool: &str) -> Error {
    Error::conflict(
        "kernel.approval_just_used",
        "Another call just used the approval of `{tool}` with these arguments, or it just ended. Check \
         whether the command took effect; calling the tool again asks a person for another approval.",
    )
    .with_param("tool", tool)
}

/// The answer to a call that waits for a person: its params are shown as `approval` next to the message
/// ([`pending_body`]).
fn pending(tool: &str, waiting: &ApprovalView, previous: Option<&ApprovalView>) -> Error {
    let mut error = Error::forbidden(
        "kernel.approval_pending",
        "Nothing was done yet: every call of `{tool}` over MCP waits for a person's approval. Request \
         `{approval_id}` waits until {expires_at}: a person approves it in the app, never through MCP; \
         `kernel.get_approval` tells what they decided. Once approved, call the tool again with exactly the same \
         arguments and it runs, once. `approval.previous` tells how the last identical request ended: `used` means the \
         command may already have run, so check before anyone approves it again.",
    )
    .with_param("tool", tool)
    .with_param("approval_id", waiting.id)
    .with_param("expires_at", waiting.expires_at);
    if let Some(previous) = previous {
        error = error
            .with_param("previous_id", previous.id)
            .with_param("previous_status", &previous.status);
        if let Some(reason) = &previous.reason {
            error = error.with_param("previous_reason", reason);
        }
    }
    error
}

/// The field `approval` of the answer to a call that waits, from the params of `error`; `None` for any other error.
pub(crate) fn pending_body(error: &Error) -> Option<Value> {
    if error.code() != "kernel.approval_pending" {
        return None;
    }
    let param =
        |name: &str| error.params().find(|(known, _)| *known == name).map(|(_, value)| value);
    let id = param("approval_id")?;
    let mut body = serde_json::json!({
        "id": id,
        "status": "pending",
        "expires_at": param("expires_at"),
        "url": format!("{}/kernel/approvals/{id}", crate::http::API_PREFIX),
    });
    if let Some(previous) = param("previous_id") {
        body["previous"] = serde_json::json!({
            "id": previous,
            "status": param("previous_status"),
            "reason": param("previous_reason"),
        });
    }
    Some(body)
}

/// `value` with the keys of every object sorted; no arguments at all read as `{}`, as the tool reads them.
//
// Mô hình gọi lại có thể xếp khoá theo thứ tự khác: vẫn là đúng lệnh đó. Không dựa vào thứ tự của `serde_json::Map` (đổi theo
// feature `preserve_order` mà một thư viện khác có thể bật).
fn canonical(arguments: &Value) -> Value {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let mut entries: Vec<_> = object.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                Value::Object(
                    entries.into_iter().map(|(key, value)| (key.clone(), sorted(value))).collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    match arguments {
        Value::Null => Value::Object(Map::new()),
        given => sorted(given),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thu_tu_khoa_khong_doi_lenh_con_gia_tri_thi_doi() {
        let one: Value =
            serde_json::from_str(r#"{"b":{"y":1,"x":[{"d":1,"c":2}]},"a":null}"#).unwrap();
        let two: Value =
            serde_json::from_str(r#"{"a":null,"b":{"x":[{"c":2,"d":1}],"y":1}}"#).unwrap();
        assert_eq!(canonical(&one).to_string(), canonical(&two).to_string());
        assert_eq!(canonical(&Value::Null).to_string(), "{}");
        for other in [json!({"a": null}), json!({"a": 0}), json!({"a": "null"}), json!({})] {
            assert_ne!(canonical(&one).to_string(), canonical(&other).to_string());
        }
        // Thứ tự phần tử của mảng là một phần của lệnh.
        assert_ne!(canonical(&json!([1, 2])).to_string(), canonical(&json!([2, 1])).to_string());
    }

    #[test]
    fn version_tuy_chon_dang_chu_phai_neu_dung_mot_phien_ban() {
        let takes = json!({"properties": {"version": {"type": ["string", "null"]}}});
        for missing in [json!({}), json!({"version": null}), json!({"version": "*"})] {
            let error = version::of_tool(&takes, &missing).unwrap_err();
            assert_eq!(error.code(), "kernel.approval_version_required", "{missing}");
        }
        assert!(version::of_tool(&takes, &json!({"version": "1795"})).unwrap());
        assert_eq!(
            version::of_tool(&takes, &json!({"version": "W/\"1\""})).unwrap_err().code(),
            "precondition_failed"
        );
        // Không nhận `version`, hay `version` là dữ liệu của lệnh.
        for schema in [
            json!({"properties": {}}),
            json!({"properties": {"version": {"type": "string"}}, "required": ["version"]}),
            json!({"properties": {"version": {"type": ["integer", "null"]}}}),
        ] {
            assert!(!version::of_tool(&schema, &json!({})).unwrap(), "{schema}");
        }
    }
}
