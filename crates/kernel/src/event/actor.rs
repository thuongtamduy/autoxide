//! Who caused an event ([`Actor`]).

use uuid::Uuid;

/// Who caused a change. Recorded with every event (so audit knows "who"). Built with
/// [`Actor::system`], [`Actor::user`], [`Actor::api_key`], [`Actor::public`] or from
/// `&Principal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Actor {
    /// The user; `None` when it is the system (CLI command, job...).
    pub user_id: Option<Uuid>,
    /// The API key, when the user acts through a key.
    pub api_key_id: Option<Uuid>,
    /// An anonymous stranger who is not logged in (a sign-up, a contact request, a consent given on a public page)
    /// — different from the system, even though neither has a `user_id`.
    pub public: bool,
    /// The path through which the actor entered the tenant: directly, delegated from a parent
    /// tenant, or the platform staff's support access - the tenant's audit shows who came in by which path.
    pub access: crate::access::AccessPath,
    /// Kind of actor; `None`: inferred from `user_id` / `public` as before.
    pub kind: Option<crate::access::ActorKind>,
    /// The call came through the MCP endpoint ([`Principal::via_mcp`](crate::access::Principal::via_mcp)): an AI
    /// agent or an MCP client made it for the user, whatever `kind` says about the credential.
    pub via_mcp: bool,
}

impl Actor {
    /// The system: CLI commands run by an operator, background jobs.
    pub fn system() -> Self {
        Actor::default()
    }

    /// The user `user_id` (not through an API key).
    pub fn user(user_id: Uuid) -> Self {
        Actor { user_id: Some(user_id), ..Actor::default() }
    }

    /// User `user_id` acting through API key `api_key_id`.
    pub const fn api_key(user_id: Uuid, api_key_id: Uuid) -> Self {
        Actor {
            user_id: Some(user_id),
            api_key_id: Some(api_key_id),
            public: false,
            access: crate::access::AccessPath::Direct,
            kind: None,
            via_mcp: false,
        }
    }

    /// An anonymous stranger who is not logged in.
    pub fn public() -> Self {
        Actor { public: true, ..Actor::default() }
    }

    /// `public`, `system`, `user` (a person), `agent`, `service`, `support`... - the value of the
    /// `actor_kind` column.
    pub fn kind(&self) -> &'static str {
        if self.public {
            "public"
        } else if let Some(kind) = self.kind {
            kind.as_str()
        } else if self.user_id.is_some() {
            "user"
        } else {
            "system"
        }
    }
}

impl From<&crate::access::Principal> for Actor {
    fn from(principal: &crate::access::Principal) -> Self {
        Actor {
            // "Xem như": người thật là người xem, không phải người bị xem.
            user_id: Some(principal.viewer().unwrap_or_else(|| principal.user_id())),
            api_key_id: principal.api_key_id(),
            public: false,
            // Client OAuth làm thay người dùng: audit ghi grant của nó.
            // Đường vào khác (uỷ quyền, hỗ trợ, luật tự động — chốt chống lặp của `automations` đọc nó) giữ nguyên.
            access: match (principal.oauth(), principal.access()) {
                (Some(oauth), crate::access::AccessPath::Direct) => {
                    crate::access::AccessPath::OAuthGrant(oauth.grant_id())
                }
                (_, access) => access,
            },
            // Người (`Human`) suy được từ `user_id`: chỉ ghi loại khi khác (agent, service, hỗ trợ…).
            kind: Some(principal.actor_kind())
                .filter(|kind| *kind != crate::access::ActorKind::Human),
            // Không đổi `kind`: loại bên gọi nói về credential; đây là kênh.
            via_mcp: principal.via_mcp(),
        }
    }
}
