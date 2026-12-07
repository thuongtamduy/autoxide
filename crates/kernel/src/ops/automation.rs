//! Hook point for workflow automation (step 58, module `automations`): the registry of every module's MCP
//! tools and the rule templates modules declare.
//!
//! A "when … then …" rule may only do what an MCP tool can do (architecture rule 8): the `automations` module
//! does not call other modules' services but calls tools through [`AutomationDirectory::call`] — with the
//! same permission check, tenant plan and read-only-tenant handling as the `/mcp` endpoint. The registry is
//! filled AFTER every module has started (tools exist only from then on), like `ResourceDirectory`; a module
//! takes the handle with
//! `context.kernel::<AutomationDirectory>()` ([`StartContext::kernel`](crate::module::StartContext::kernel)) in `start` and
//! only uses it while serving.
//!
//! Rule templates ([`AutomationTemplate`]) are declared by modules through `UnstableManifest::automation_templates`:
//! the rule body is JSON in the format of the `automations` module (`trigger`, `conditions`, `actions`); that
//! module validates a template as it validates a rule submitted by a user, and only admits usable ones to the
//! template catalog.

use std::sync::{Arc, PoisonError, RwLock};

use serde_json::Value;

use crate::access::Principal;
use crate::entitlement::EntitlementsHandle;
use crate::error::Error;
use crate::mcp::Tool;
use crate::tenancy::TenantContext;

/// A ready-made rule template declared by a module (e.g. "orders over 5 million get a VIP label").
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AutomationTemplate {
    /// `<module>.<name>`, vd `orders.tag_big_orders`.
    pub id: &'static str,
    /// Short English name, for the person choosing a template.
    pub title: &'static str,
    /// What the template does, in English.
    pub description: &'static str,
    /// Rule body: `{"trigger": …, "conditions": …, "actions": […]}` (step 58 spec).
    pub rule: Value,
}

impl AutomationTemplate {
    pub fn new(
        id: &'static str,
        title: &'static str,
        description: &'static str,
        rule: Value,
    ) -> Self {
        AutomationTemplate { id, title, description, rule }
    }
}

struct Filled {
    tools: Arc<[Arc<Tool>]>,
    templates: Arc<[AutomationTemplate]>,
}

/// Registry of every module's MCP tools and rule templates. Cheap to clone; empty until every module has started.
//
// `Arc<RwLock<Option<…>>>`: bên điền (`Modules::start`) và bên đọc (module `automations`) giữ cùng một ô; ô ghi một
// lần sau `start`, và được dọn khi sổ module bị bỏ: tool giữ service của module, mà service của module (vd
// `automations`) lại giữ sổ này — không dọn thì hai bên giữ nhau sống mãi. Đọc lấy bản sao `Arc` rồi thả khoá ngay.
#[derive(Clone, Default)]
pub struct AutomationDirectory {
    filled: Arc<RwLock<Option<Filled>>>,
    entitlements: EntitlementsHandle,
}

impl std::fmt::Debug for AutomationDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutomationDirectory").finish_non_exhaustive()
    }
}

impl AutomationDirectory {
    pub(crate) fn new(entitlements: EntitlementsHandle) -> Self {
        AutomationDirectory { filled: Arc::default(), entitlements }
    }

    /// Fills the registry (once, after every module has started); later calls are ignored.
    pub(crate) fn fill(&self, tools: Vec<Tool>, templates: Vec<AutomationTemplate>) {
        let mut filled = self.filled.write().unwrap_or_else(PoisonError::into_inner);
        if filled.is_none() {
            *filled = Some(Filled {
                tools: tools.into_iter().map(Arc::new).collect(),
                templates: templates.into(),
            });
        }
    }

    /// Drops every tool and template (the module registry does this when it is dropped): tools hold their
    /// module's service, which may hold this registry.
    pub(crate) fn release(&self) {
        let mut filled = self.filled.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(filled) = filled.as_mut() {
            *filled = Filled { tools: Arc::new([]), templates: Arc::new([]) };
        }
    }

    /// A pre-filled registry: lets a module's tests build a rule runner without starting the program.
    pub fn with(tools: Vec<Tool>, templates: Vec<AutomationTemplate>) -> Self {
        let directory = AutomationDirectory::default();
        directory.fill(tools, templates);
        directory
    }

    /// Every tool, with its full name `<module>.<name>`.
    pub fn tools(&self) -> Arc<[Arc<Tool>]> {
        let filled = self.filled.read().unwrap_or_else(PoisonError::into_inner);
        filled
            .as_ref()
            .map_or_else(|| Arc::new([]) as Arc<[Arc<Tool>]>, |filled| filled.tools.clone())
    }

    /// The tool named `name` (full name), if any.
    pub fn tool(&self, name: &str) -> Option<Arc<Tool>> {
        self.tools().iter().find(|tool| tool.name() == name).cloned()
    }

    /// Every rule template, in module registration order.
    pub fn templates(&self) -> Arc<[AutomationTemplate]> {
        let filled = self.filled.read().unwrap_or_else(PoisonError::into_inner);
        filled.as_ref().map_or_else(
            || Arc::new([]) as Arc<[AutomationTemplate]>,
            |filled| filled.templates.clone(),
        )
    }

    /// Whether module `module` is enabled for tenant `tenant` (plan, step 35): events of a module that is not
    /// enabled cannot trigger anything.
    pub async fn module_enabled(
        &self,
        module: &str,
        tenant: &TenantContext,
    ) -> Result<bool, Error> {
        Ok(crate::http::mcp_module_allowed(&self.entitlements, module, tenant.id()).await?.0)
    }

    /// Whether the tool's module is enabled for tenant `tenant` (plan, step 35).
    pub async fn tool_enabled(&self, tool: &Tool, tenant: &TenantContext) -> Result<bool, Error> {
        Ok(crate::http::mcp_tool_allowed(&self.entitlements, tool, tenant.id()).await?.0)
    }

    /// Calls tool `tool` for `principal` in tenant `tenant`, exactly as the `/mcp` endpoint does: a caller
    /// without the permission gets `forbidden`; a tool only for password sessions, or one that returns a secret,
    /// never runs from a rule (`kernel.tool_session_only`); a module not enabled for the tenant or a read-only tenant
    /// gives the same error as REST.
    pub async fn call(
        &self,
        tool: &Tool,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error> {
        // Tool chỉ cho phiên đăng nhập (vd tạo API key) hay trả secret một lần: quy tắc tự động chạy ngầm, không bao giờ
        // là phiên đăng nhập của người đang ngồi đó (kể cả quy tắc lưu trong một phiên như vậy) — không chạy, nếu không
        // secret sinh ra nằm lại trong nhật ký lần chạy. Nhánh kiểm permission dưới đây bỏ qua tool không đòi permission.
        // `session_only_for` với một người gọi không phải phiên đăng nhập trả đúng cờ `not_for_api_keys` của tool (Tool
        // chưa có hàm đọc cờ này; nó nằm ở `mcp.rs`, ngoài phần ops).
        let not_a_session =
            Principal::new(uuid::Uuid::nil(), Vec::<String>::new()).via_api_key(uuid::Uuid::nil());
        if tool.session_only_for(&not_a_session) || tool.is_secret() {
            return Err(Error::forbidden(
                "kernel.tool_session_only",
                "Tool `{tool}` works only for a person signed in with a password, not in an automation rule.",
            )
            .with_param("tool", tool.name().to_owned()));
        }
        if !tool.allows(&principal) {
            // Thiếu permission: cùng lỗi `permission_denied` như REST, nêu permission của tool.
            let permission = tool.permission().or(tool.alternative());
            if let Some(permission) = permission {
                principal.require(&permission)?;
            }
        }
        // Quy tắc tự động chạy ngầm, không phải request: không tính vào hạn mức request của gói (như trước).
        crate::http::call_mcp_tool(&self.entitlements, tool, tenant, principal, arguments, None)
            .await
    }
}
