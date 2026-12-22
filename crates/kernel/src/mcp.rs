//! MCP (Model Context Protocol) tools: an AI agent calls the system's functions as tools.
//!
//! A module declares tools through `StartContext::tools` (called after `start`), like declaring REST routes. Each
//! tool:
//!
//! - is named `<module>.<name>` (the kernel adds the module prefix);
//! - takes a Rust type as input (`Deserialize + Validate + ToSchema`) - validated just like REST's JSON
//!   body (`ValidJson`), with the JSON Schema generated from that same type;
//! - the required permission (if any): a caller lacking the permission cannot see or call
//!   the tool;
//! - the body receives the request's tenant (`TenantContext`), the caller and the input, then calls into
//!   the service layer — the same service as REST, so a tool cannot do
//!   anything REST with the same permission cannot, and writes go through events /
//!   the audit log like REST (architecture rule 8).
//!
//! Besides tools, a module declares **resources** ([`McpResource`]: read-only documents, e.g. a guide or the
//! JSON Schema of a record kind) and **prompts** ([`Prompt`]: prompt templates for common tasks) through
//! `StartContext::mcp_resource` and `StartContext::prompt`. Both are filtered by permission like tools.
//!
//! ```
//! use autoxide_kernel::access::{Permission, Principal};
//! use autoxide_kernel::mcp::{NoInput, Tool};
//! use autoxide_kernel::tenancy::TenantContext;
//!
//! const NOTES_READ: Permission = Permission::new("notes.read", "Read notes.");
//!
//! let tool = Tool::new(
//!     "count",
//!     "Count the notes of the caller.",
//!     |tenant: TenantContext, principal: Principal, _: NoInput| async move {
//!         // Call the service here, e.g. `service.count(&tenant, &principal).await`.
//!         let _ = (tenant, principal);
//!         Ok(serde_json::json!({ "count": 0 }))
//!     },
//! )
//! .requires(NOTES_READ)
//! .read_only();
//! ```

pub(crate) mod background;
pub(crate) mod deprecation;
mod elicit;
pub(crate) use elicit::sensitive_name;
mod output;
mod prompts;
pub(crate) mod resources;

pub(crate) use background::Background;
pub(crate) use background::TaskStatus;
pub(crate) use deprecation::ToolDeprecation;
pub(crate) use elicit::Elicitation;
pub use prompts::{Prompt, PromptArgument, PromptArguments, PromptMessage};
pub use resources::McpResource;
pub(crate) use resources::schema_document;

use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use crate::http::Validate;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::{PartialSchema, ToSchema};

use crate::access::{Permission, Principal};
use crate::error::{Error, FieldError};
use crate::pagination::{PageQuery, PageRequest};
use crate::tenancy::TenantContext;

tokio::task_local! {
    // Ngôn ngữ của lời gọi MCP đang chạy (từ `Accept-Language` của request MCP, như REST). `task_local`: gắn vào task
    // xử lý request, không vào thread — tool chạy `async` có thể đổi thread giữa chừng mà vẫn thấy đúng giá trị.
    static LANGUAGE: crate::i18n::Language;
}

/// Runs `call` with `language` as the language of the MCP call (see [`language`]). The MCP endpoint wraps each
/// request in it.
pub(crate) async fn with_language<F: Future>(
    language: crate::i18n::Language,
    call: F,
) -> F::Output {
    LANGUAGE.scope(language, call).await
}

/// The language the client of the running MCP call prefers (its `Accept-Language`, as REST negotiates it); English
/// outside an MCP call. A tool that answers with readable text (titles, sentences) passes it to the service, so the
/// answer is in the same language as from the REST endpoint they share.
// Mở cho module (trước chỉ kernel dùng): tool của module cũng trả câu chữ theo ngôn ngữ người gọi như REST.
pub fn language() -> crate::i18n::Language {
    LANGUAGE.try_with(|language| *language).unwrap_or(crate::i18n::Language::En)
}

// Đầu vào của tool không nhận tham số nào.
/// The tool takes no arguments.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NoInput {}

// Kết quả có kiểu của tool xoá: `outputSchema` nói rõ trả gì (thay cho `json!({"deleted": id})` tự do).
/// The result of a tool that deletes a record: the id of the record deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[non_exhaustive]
pub struct Deleted {
    /// Id of the deleted record.
    pub deleted: uuid::Uuid,
}

impl Deleted {
    /// The record `id` was deleted.
    pub const fn new(id: uuid::Uuid) -> Self {
        Deleted { deleted: id }
    }
}

// Phân trang của tool liệt kê — cùng ý nghĩa với tham số `limit` / `cursor` / `order`
// của endpoint danh sách REST.
/// Paging of a list: the same as the `limit`, `cursor`, `order` and `count` query parameters
/// of the REST list endpoints.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct PageInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    pub limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    pub cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc` (oldest first).
    pub order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    pub count: Option<bool>,
}

impl PageInput {
    /// Paging with this limit, cursor and order (each optional, as a client sends them).
    pub const fn new(limit: Option<u32>, cursor: Option<String>, order: Option<String>) -> Self {
        PageInput { limit, cursor, order, count: None }
    }

    /// Also asks for `pagination.total` on the first page (the `count` input of a list tool).
    #[must_use]
    pub fn with_count(mut self, count: bool) -> Self {
        self.count = Some(count);
        self
    }

    /// Validated page request, like REST's.
    pub fn page(self) -> Result<PageRequest, Error> {
        let count = self.count.unwrap_or(false);
        PageRequest::try_from(
            PageQuery::new(self.limit.map(|limit| limit.to_string()), self.cursor, self.order)
                .with_count(count),
        )
    }

    // Danh sách có thứ tự tự nhiên (tên, vị trí, mã): cùng kiểu tham số với REST (`NaturalOrderPageQuery`,
    // `order` mặc định `asc`), nên kiểm và lỗi giống hệt endpoint.
    /// Validated page request of a list in a natural order (`order` defaults to `asc`), like REST's.
    pub(crate) fn natural_page(self) -> Result<PageRequest, Error> {
        let count = self.count.unwrap_or(false);
        PageRequest::try_from(
            crate::pagination::NaturalOrderPageQuery::new(
                self.limit.map(|limit| limit.to_string()),
                self.cursor,
                self.order,
            )
            .with_count(count),
        )
    }
}

/// The body of a tool: receives the tenant, the caller and JSON arguments, returns a JSON result.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait` (xem `api.rs` của module auth).
#[async_trait::async_trait]
pub(crate) trait ToolHandler: Send + Sync {
    async fn call(
        &self,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error>;
}

/// An MCP tool declared by a module.
#[derive(Clone)]
pub struct Tool {
    name: String,
    description: &'static str,
    permission: Option<Permission>,
    /// Alternative permission: having either one is enough (e.g. `content.write` or
    /// `content.write_own` - the service checks the detailed scope).
    // Danh sách: một tool có thể nhận nhiều permission thay thế, như endpoint REST khai `permission = [a, b, c]`.
    alternatives: Vec<Permission>,
    /// Permissions the caller must hold as well, whichever of `permission` / `alternatives` opens the tool (e.g.
    /// `notifications.messages.read` on top of `notifications.send` for a tool whose answer is a send log row).
    // Danh sách "và": mỗi phần tử đều phải có; tách khỏi `permission` / `alternatives` (nghĩa "bất kỳ một") để gate
    // `mcp-parity` vẫn so được tập "bất kỳ một" với `x-permissions` của REST.
    also: Vec<Permission>,
    /// `requires` was called a second time with another permission (it replaces the first, so the first is not
    /// checked): reported by [`problems`](Self::problems).
    requires_replaced: Option<(Permission, Permission)>,
    /// Short human-readable name for UIs (MCP `title`); derived from the name when not declared.
    title: Option<&'static str>,
    read_only: bool,
    while_read_only: bool,
    destructive: bool,
    /// Calling it again with the same arguments changes nothing more (MCP `idempotentHint`).
    idempotent: bool,
    /// Reaches people or systems outside this server, e.g. sends a message or calls a provider (MCP
    /// `openWorldHint`).
    open_world: bool,
    secret: bool,
    input_schema: Value,
    /// JSON Schema of the successful result, in the REST envelope (MCP `outputSchema`).
    output_schema: Value,
    /// Where the result may hold text written by end users (see `crate::untrusted`), from `output_schema`.
    untrusted: Arc<[String]>,
    handler: Arc<dyn ToolHandler>,
    deprecation: Option<ToolDeprecation>,
    /// Tool of an experimental module (set by `Modules::tools`).
    experimental: bool,
    /// Declared explicitly: anyone signed in may call it (the service limits itself to their own data).
    any_signed_in: bool,
    not_for_api_keys: bool,
    /// Risky command: when an agent calls it, it is rejected and pointed to REST to ask for approval.
    approval_for_agent: bool,
    /// The tool starts work in the background, followed as an MCP task.
    background: Option<Background>,
    /// Input fields to ask the user for when the call leaves them out.
    elicitation: Option<Elicitation>,
}

impl std::fmt::Debug for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tool").field("name", &self.name).finish_non_exhaustive()
    }
}

impl Tool {
    /// A tool named `name` (lowercase, digits, `_`; the kernel adds the `<module>.` prefix), with the English
    /// description `description` for AI agents to read, input type `I`, body `handler`.
    pub fn new<I, O, F, Fut>(name: &'static str, description: &'static str, handler: F) -> Self
    where
        I: DeserializeOwned + crate::http::Validate + crate::http::Schema + Send + 'static,
        // `Schema` cho kết quả: schema kết quả (`outputSchema`) sinh từ chính kiểu trả về, như OpenAPI
        // sinh từ kiểu của handler — không viết tay, nên không lệch được với `structuredContent`.
        O: Serialize + crate::http::Schema + Send + 'static,
        F: Fn(TenantContext, Principal, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, Error>> + Send + 'static,
    {
        let output_schema = output::envelope_schema::<O::__Described>();
        // Trần số phần tử / khoá (`Validate::MAX_ITEMS`) hiện trong `inputSchema` để client thấy trước khi gọi.
        let mut input_schema = serde_json::to_value(<I::__Described as PartialSchema>::schema())
            .unwrap_or(Value::Null);
        crate::http::cap_schema(&mut input_schema, I::MAX_ITEMS);
        let untrusted = crate::untrusted::paths(&output_schema, None).into();
        Tool {
            name: name.to_owned(),
            description,
            permission: None,
            alternatives: Vec::new(),
            also: Vec::new(),
            requires_replaced: None,
            title: None,
            read_only: false,
            while_read_only: false,
            destructive: false,
            idempotent: false,
            open_world: false,
            secret: false,
            input_schema,
            output_schema,
            untrusted,
            handler: Arc::new(Typed { handler, input: PhantomData }),
            deprecation: None,
            experimental: false,
            any_signed_in: false,
            not_for_api_keys: false,
            approval_for_agent: false,
            background: None,
            elicitation: None,
        }
    }

    /// When a call leaves out any of `fields` (plain text, number, yes/no or choice fields of the input) and
    /// the client can show a form, the user is asked for them with the English sentence `message` before
    /// the tool runs (MCP elicitation, see `Elicitation`). A client that cannot ask gets the usual
    /// validation error. Never for passwords, keys or payment details.
    pub fn asks_for(mut self, fields: &'static [&'static str], message: &'static str) -> Self {
        self.elicitation = Some(Elicitation::new(fields, message, &self.input_schema));
        self
    }

    /// Xem [`asks_for`](Self::asks_for).
    pub fn elicitation(&self) -> Option<&Elicitation> {
        self.elicitation.as_ref()
    }

    /// The tool starts work in the background (an export, a move, an import) and returns its first state:
    /// a client that takes MCP tasks gets a task it follows with `tasks/get` and may stop with `tasks/cancel`
    /// (see [`Background`]). The status and cancel tools must be tools of the same module.
    /// Experimental tier: feature `unstable`.
    // Kiểu `Background` ở hạng thử nghiệm nên hàm nhắc nó chỉ `pub` khi bật feature (`#[unstable_pub]`).
    #[autoxide_macros::unstable_pub]
    pub fn runs_in_background(mut self, background: Background) -> Self {
        self.background = Some(background);
        self
    }

    /// Xem [`runs_in_background`](Self::runs_in_background). Experimental tier: feature `unstable`.
    #[autoxide_macros::unstable_pub]
    pub fn background(&self) -> Option<&Background> {
        self.background.as_ref()
    }

    /// Risky command: the corresponding REST declares `x-approval: "agent"`. When an agent
    /// calls this tool it is rejected (`approval_required`) and pointed to the REST endpoint to ask a person
    /// to approve - MCP cannot do what REST forbids.
    pub fn requires_approval_for_agent(mut self) -> Self {
        self.approval_for_agent = true;
        self
    }

    /// Xem [`requires_approval_for_agent`](Self::requires_approval_for_agent).
    pub fn needs_approval_for_agent(&self) -> bool {
        self.approval_for_agent
    }

    /// Only people with `permission` can see and call the tool (a [`ScopedPermission`](crate::access::ScopedPermission)
    /// too: the service still checks the record's unit). Call it once: a tool that needs a second permission
    /// as well declares it with [`also_requires`](Self::also_requires), one that a second permission opens
    /// instead with [`or_requires`](Self::or_requires); calling `requires` twice with different permissions is a
    /// declaration error reported when the modules start.
    pub fn requires(mut self, permission: impl Into<Permission>) -> Self {
        let permission = permission.into();
        if let Some(first) = self.permission
            && first != permission
            && self.requires_replaced.is_none()
        {
            self.requires_replaced = Some((first, permission));
        }
        self.alternatives.retain(|alternative| *alternative != permission);
        self.permission = Some(permission);
        self
    }

    /// The caller must hold `permission` as well, on top of the permission that opens the tool
    /// ([`requires`](Self::requires) or one of [`or_requires`](Self::or_requires)): without it the tool is not
    /// listed and calling it is refused, like REST refusing a call the service checks with both. Call it once
    /// per extra permission. A tool declared only with `also_requires` needs every one of them.
    pub fn also_requires(mut self, permission: impl Into<Permission>) -> Self {
        let permission = permission.into();
        if !self.also.contains(&permission) {
            self.also.push(permission);
        }
        self
    }

    /// The permissions declared with [`also_requires`](Self::also_requires), in declaration order: the caller
    /// needs every one of them.
    pub fn also_required(&self) -> &[Permission] {
        &self.also
    }

    /// People with this `permission` (in place of the permission of [`requires`](Self::requires)) can also
    /// see and call the tool. Call it once per alternative, in the order the REST endpoint lists its
    /// permissions. Use when a narrower permission (e.g. "only my own entries") is enough to call it;
    /// the service still checks the scope. A tool declared only with `or_requires` still needs one of its
    /// permissions; the order of `requires` and `or_requires` does not matter.
    pub fn or_requires(mut self, permission: impl Into<Permission>) -> Self {
        let permission = permission.into();
        if self.permission != Some(permission) && !self.alternatives.contains(&permission) {
            self.alternatives.push(permission);
        }
        self
    }

    /// Anyone signed in may call it, no permission needed - e.g. an action on their own account (the service
    /// limits itself). Like an endpoint's `x-permissions: []`: the permission-coverage test requires every
    /// tool to either have a permission or declare this.
    pub fn for_any_signed_in(mut self) -> Self {
        self.any_signed_in = true;
        self
    }

    /// A tool that always fails unless the caller is signed in with a password session (e.g. creating an API key):
    /// API keys and OAuth clients do not see it in `tools/list`, and calling it answers "unknown tool", like a tool
    /// they lack the permission for.
    pub fn not_for_api_keys(mut self) -> Self {
        self.not_for_api_keys = true;
        self
    }

    /// Whether the tool is only for password sessions (see [`not_for_api_keys`](Self::not_for_api_keys)).
    pub fn is_not_for_api_keys(&self) -> bool {
        self.not_for_api_keys
    }

    /// Xem [`for_any_signed_in`](Self::for_any_signed_in).
    pub fn is_for_any_signed_in(&self) -> bool {
        self.any_signed_in
    }

    /// A read-only tool that changes nothing (a hint for MCP clients: call without asking again).
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// The tool also writes while the tenant is read-only: only for what the law requires, and only when its REST
    /// endpoint is marked too (`Routes::allowed_while_read_only`, same service, same permission).
    pub fn allowed_while_read_only(mut self) -> Self {
        self.while_read_only = true;
        self
    }

    /// A short human-readable name shown by MCP clients (`title`), in English, e.g. `"Create note"`.
    /// Without it the title is made from the name (`create_note` → `Create note`).
    pub fn titled(mut self, title: &'static str) -> Self {
        self.title = Some(title);
        self
    }

    /// Calling the tool again with the same arguments has no further effect (a hint for MCP clients: safe to
    /// retry), e.g. setting a field to a value or deleting a record. Not for tools that add, append or
    /// count. Read-only tools are idempotent without saying so.
    pub fn idempotent(mut self) -> Self {
        self.idempotent = true;
        self
    }

    /// The tool reaches people or systems outside this server: sends an email or a message, calls a partner
    /// service, fetches a URL (a hint for MCP clients). Without it the tool only works on
    /// this server's own data.
    pub fn open_world(mut self) -> Self {
        self.open_world = true;
        self
    }

    /// A tool that deletes or overwrites data irrecoverably (a hint for MCP clients: ask the
    /// user before calling).
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    /// The result contains a secret returned only once (e.g. a new API key): the response carries
    /// `Cache-Control: no-store`, so it is not stored - including by the idempotency layer.
    pub fn returns_secret(mut self) -> Self {
        self.secret = true;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub fn permission(&self) -> Option<Permission> {
        self.permission
    }

    /// The alternative permissions, in declaration order (see [`or_requires`](Self::or_requires)).
    pub fn alternatives(&self) -> &[Permission] {
        &self.alternatives
    }

    /// Every permission that opens the tool: [`permission`](Self::permission) then the
    /// [`alternatives`](Self::alternatives) — any one of them is enough. Empty for a tool any signed-in caller may
    /// use, or one declared only with [`also_required`](Self::also_required) permissions.
    pub fn permissions(&self) -> impl Iterator<Item = Permission> + '_ {
        self.permission.into_iter().chain(self.alternatives.iter().copied())
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Whether a read-only tenant may call the tool: it reads, or is marked with
    /// [`allowed_while_read_only`](Self::allowed_while_read_only).
    pub(crate) fn runs_while_read_only(&self) -> bool {
        self.read_only || self.while_read_only
    }

    /// The title shown by MCP clients: the declared one, or one made from the short name.
    pub fn title(&self) -> String {
        match self.title {
            Some(title) => title.to_owned(),
            None => output::title_from_name(&self.name),
        }
    }

    /// Xem [`idempotent`](Self::idempotent): a read-only tool is always idempotent.
    pub fn is_idempotent(&self) -> bool {
        self.idempotent || self.read_only
    }

    /// Xem [`open_world`](Self::open_world).
    pub fn is_open_world(&self) -> bool {
        self.open_world
    }

    /// JSON Schema of a successful result (`structuredContent`): the REST envelope `{"data": …}`, or the page
    /// `{"data": [...], "pagination": …}` of a list tool; child types are under `$defs`.
    pub fn output_schema(&self) -> &Value {
        &self.output_schema
    }

    /// JSON Pointers into the result where text written by end users may appear (`*`: any item), marked in
    /// every successful result as `_meta` `autoxide/untrusted`.
    pub(crate) fn untrusted_paths(&self) -> &[String] {
        &self.untrusted
    }

    pub fn is_destructive(&self) -> bool {
        self.destructive
    }

    /// Xem [`returns_secret`](Self::returns_secret).
    pub fn is_secret(&self) -> bool {
        self.secret
    }

    /// JSON Schema of the input.
    pub fn input_schema(&self) -> &Value {
        &self.input_schema
    }

    /// Present when the tool is deprecated (set by `Modules::tools` from `Manifest::deprecations`).
    /// Experimental tier: feature `unstable`.
    #[autoxide_macros::unstable_pub]
    pub fn deprecation(&self) -> Option<&ToolDeprecation> {
        self.deprecation.as_ref()
    }

    /// The tool belongs to an experimental module: parameters and results may change between releases.
    pub fn is_experimental(&self) -> bool {
        self.experimental
    }

    pub(crate) fn experimental(mut self, experimental: bool) -> Self {
        self.experimental = experimental;
        self
    }

    pub(crate) fn deprecated(mut self, deprecation: ToolDeprecation) -> Self {
        self.deprecation = Some(deprecation);
        self
    }

    /// Whether the caller may see and call the tool.
    pub fn allows(&self, principal: &Principal) -> bool {
        if self.session_only_for(principal) {
            return false;
        }
        // Không khai permission nào (`for_any_signed_in`): ai đăng nhập cũng được; khai rồi (kể cả chỉ `or_requires`):
        // phải có ít nhất một; và phải có MỌI permission của `also_requires`.
        let mut permissions = self.permissions().peekable();
        (permissions.peek().is_none() || permissions.any(|permission| principal.has(&permission)))
            && self.also.iter().all(|permission| principal.has(permission))
    }

    /// Whether `tools/list` shows the tool to the caller: [`allows`](Self::allows), and for a read-only caller (a
    /// read-only API key, an OAuth token with only read scopes) only read-only tools — [`authorize`](Self::authorize)
    /// refuses it a write tool, whatever permission the tool needs (`signed_in` included), so listing one only
    /// invites a call that fails.
    pub(crate) fn listed_for(&self, principal: &Principal) -> bool {
        self.allows(principal) && (self.is_read_only() || !principal.is_read_only())
    }

    /// The tool is only for password sessions ([`not_for_api_keys`](Self::not_for_api_keys)) and `principal` came
    /// with an API key or an OAuth token: no permission or scope would open it.
    pub(crate) fn session_only_for(&self, principal: &Principal) -> bool {
        self.not_for_api_keys && !principal.is_session()
    }

    /// Like [`allows`](Self::allows) but as complete as REST: also checks the re-confirmation (step-up) of a
    /// sensitive permission through [`Principal::require`]. The tool runner calls this before running -
    /// `allows` is only for filtering the tool list.
    pub fn authorize(&self, principal: &Principal) -> Result<(), Error> {
        // Quyền chỉ đọc: tool ghi bị từ chối như lệnh ghi qua REST.
        if principal.is_read_only() && !self.is_read_only() {
            return Err(crate::access::read_only_access());
        }
        let permissions: Vec<Permission> = self.permissions().collect();
        // Permission "và" kiểm như REST kiểm từng permission ở service (`Principal::require`: thiếu → 403, cần xác nhận
        // lại → `step_up_required`), sau permission mở tool để lỗi thiếu permission chính báo trước.
        if permissions.is_empty() {
            return self.authorize_also(principal);
        }
        // Có permission nào thì `require_any` trên MỌI permission đang có, như lớp kiểm của REST: chỉ đòi xác nhận lại
        // khi mọi permission đang có đều cần, không phụ thuộc thứ tự khai.
        if permissions.iter().any(|permission| principal.has(permission)) {
            principal.require_any(&permissions.iter().collect::<Vec<_>>())?;
            return self.authorize_also(principal);
        }
        // Thiếu hết: cùng lỗi như lớp kiểm của REST (một permission chỉ chờ bật MFA thì nói thẳng điều đó).
        let names =
            permissions.iter().map(|permission| permission.name().to_owned()).collect::<Vec<_>>();
        principal.require_any_named(&names)
    }

    /// Every [`also_required`](Self::also_required) permission, checked like REST checks one (step-up included).
    fn authorize_also(&self, principal: &Principal) -> Result<(), Error> {
        self.also.iter().try_for_each(|permission| principal.require(permission))
    }

    /// Calls the tool (no permission check - the caller checks with [`allows`](Self::allows)).
    pub async fn call(
        &self,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error> {
        self.check_approval(&principal)?;
        self.handler.call(tenant, principal, arguments).await
    }

    /// Refuses an agent calling a tool that needs a person's approval (see
    /// [`requires_approval_for_agent`](Self::requires_approval_for_agent)).
    pub(crate) fn check_approval(&self, principal: &Principal) -> Result<(), Error> {
        if self.approval_for_agent && principal.actor_kind() == crate::access::ActorKind::Agent {
            return Err(Error::forbidden(
                "approval_required",
                "Tool `{tool}` needs a person's approval when an agent calls it: call its REST \
                 endpoint instead, which answers 202 with an approval request.",
            )
            .with_param("tool", self.name.clone()));
        }
        Ok(())
    }

    /// Renames to the full name `<module>.<name>`.
    pub(crate) fn qualify(mut self, module: &str) -> Self {
        self.name = format!("{module}.{}", self.name);
        self
    }

    /// The problems of the declaration (a badly formed name, whether the input schema is usable).
    pub(crate) fn problems(&self, module: &str) -> Vec<String> {
        let mut problems = Vec::new();
        let short = self.name.strip_prefix(&format!("{module}.")).unwrap_or(&self.name);
        let valid = !short.is_empty()
            && short.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !valid {
            problems.push(format!(
                "tool `{short}` of module `{module}`: the name must be lower-case letters, digits \
                 and `_`"
            ));
        }
        if self.input_schema.get("type").and_then(Value::as_str) != Some("object") {
            problems.push(format!(
                "tool `{}`: the input type must be a struct (a JSON object)",
                self.name
            ));
        }
        problems.extend(output::problems(&self.name, &self.output_schema));
        if self.title.is_some_and(|title| title.trim().is_empty()) {
            problems.push(format!("tool `{}`: the title must not be empty", self.name));
        }
        if let Some((first, second)) = &self.requires_replaced {
            problems.push(format!(
                "tool `{}` calls `requires` twice (`{}`, then `{}`): the second replaces the first; declare a \
                 permission needed as well with `also_requires`, one that opens the tool instead with `or_requires`",
                self.name,
                first.name(),
                second.name()
            ));
        }
        if self.any_signed_in && !self.also.is_empty() {
            problems.push(format!(
                "tool `{}` is for any signed-in caller but also requires a permission; drop one of the two",
                self.name
            ));
        }
        if let Some(problem) = self.elicitation.as_ref().and_then(Elicitation::problem) {
            problems.push(format!("tool `{}` {problem}", self.name));
        }
        let described = serde_json::json!({
            "description": self.description,
            "title": self.title,
            "input": self.input_schema,
            "ask": self.elicitation.as_ref().map(Elicitation::message),
        });
        problems
            .extend(crate::http::untranslated_text(&described, &format!("tool `{}`", self.name)));
        if self.input_schema.to_string().contains("\"$ref\"") {
            problems.push(format!(
                "tool `{}`: the input type must not nest other schema types (MCP clients cannot \
                 resolve `$ref`); use plain fields",
                self.name
            ));
        }
        problems
    }
}

/// A typed tool body: reads the arguments as `I`, validates, calls `handler`, converts the result to JSON.
struct Typed<I, F> {
    handler: F,
    // `PhantomData<fn() -> I>`: nhớ kiểu `I` mà không giữ giá trị nào của nó, và không
    // bắt `I` phải `Sync` để cả struct `Sync`.
    input: PhantomData<fn() -> I>,
}

#[async_trait::async_trait]
impl<I, O, F, Fut> ToolHandler for Typed<I, F>
where
    I: DeserializeOwned + crate::http::Validate + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(TenantContext, Principal, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<O, Error>> + Send + 'static,
{
    async fn call(
        &self,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error> {
        let arguments = match arguments {
            Value::Null => Value::Object(Map::new()),
            other => other,
        };
        if crate::http::value_contains_nul(&arguments) {
            return Err(crate::http::nul_refused());
        }
        // Cùng trần số phần tử mảng / khoá object như thân REST của cùng kiểu (`Validate::MAX_ITEMS`).
        crate::http::check_items(&arguments, I::MAX_ITEMS)?;
        let input: I = serde_json::from_value(arguments).map_err(|error| {
            Error::validation(vec![
                FieldError::new("arguments", "invalid", "is not valid: {reason}")
                    .with_param("reason", error),
            ])
        })?;
        crate::http::Validate::check(&input)?;
        let output = (self.handler)(tenant, principal, input).await?;
        serde_json::to_value(output).map_err(Error::internal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{Risk, StepUp};

    const DROP: Permission =
        Permission::new("demo.drop", "Drop things.").with_risk(Risk::Destructive);

    #[derive(Debug, Deserialize, Validate, ToSchema)]
    struct Nothing {}

    fn tool() -> Tool {
        Tool::new("drop", "Drop.", |_: TenantContext, _: Principal, _: Nothing| async {
            Ok::<_, Error>(())
        })
        .requires(DROP)
    }

    /// A tool called through MCP (or an automation rule) also demands re-confirmation like REST: with the
    /// permission but an old authentication it gives `step_up_required`.
    #[test]
    fn tool_nhay_cam_doi_xac_nhan_lai_nhu_rest() {
        let window = crate::time::Duration::from_mins(10);
        let stale = StepUp::new(
            Some(crate::time::Timestamp::now() - jiff::SignedDuration::from_hours(2)),
            window,
        );
        let person = Principal::new(uuid::Uuid::nil(), ["demo.drop".to_owned()]);
        let tool = tool();
        assert!(tool.allows(&person.clone().with_step_up(stale.clone())));
        let error = tool.authorize(&person.clone().with_step_up(stale)).unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        let fresh = StepUp::new(Some(crate::time::Timestamp::now()), window);
        tool.authorize(&person.clone().with_step_up(fresh)).unwrap();
        // Không gắn step-up (API key, job): như trước.
        tool.authorize(&person).unwrap();
        let other = Principal::new(uuid::Uuid::nil(), Vec::<String>::new());
        assert_eq!(tool.authorize(&other).unwrap_err().code(), "permission_denied");
    }

    #[test]
    fn tool_khong_danh_cho_api_key_bi_an_voi_key() {
        let hidden = Tool::new(
            "keys",
            "Needs a password session.",
            |_: TenantContext, _: Principal, _: NoInput| async { Ok(serde_json::json!({})) },
        )
        .for_any_signed_in()
        .not_for_api_keys();
        let person = Principal::new(uuid::Uuid::nil(), Vec::<String>::new());
        assert!(hidden.allows(&person));
        assert!(!hidden.allows(&person.via_api_key(uuid::Uuid::nil())));
    }
}
