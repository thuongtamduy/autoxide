//! The caller of work that follows an event, rebuilt from who caused it ([`Principal::from_actor`]).

use std::sync::Arc;

use super::{AccessPath, Grants, OAuthAccess, Principal};
use crate::event::Actor;
use crate::tenancy::TenantId;

impl Principal {
    /// The person behind `actor` in tenant `tenant`, without any permission or role: for background work that follows
    /// an event (`&event.actor`, `event.tenant.id()`) and calls code taking a `&Principal` only to say who acts. `None`
    /// when no account is behind the actor (the system, an anonymous visitor).
    ///
    /// [`Actor::from`] of the result is the same actor: person, API key, access path (an OAuth grant included), kind and
    /// [`via_mcp`](Self::via_mcp), so what the work records does not look like the person's own hand when an AI agent
    /// did it. Pass the actor of the event unchanged.
    ///
    /// An actor carries no permissions, so the result holds none: every permission check refuses it, shared records
    /// included. It is never a sign-in session ([`is_session`](Self::is_session)), and
    /// [`require_fresh`](Self::require_fresh) always refuses it.
    ///
    /// Use it only to say who acts. An actor does not tell the rest of the caller, so decide nothing from `realm()`,
    /// `is_read_only()`, `fence()`, `has_record_fence()`, `operator_from()`, `viewer()` or `is_concealed()` of the result,
    /// and do not measure anybody's reach by it. When someone was viewing as another person, the actor, and so
    /// `user_id()`, is the one who looked. Work that needs the person's permissions keeps [`snapshot`](Self::snapshot) in
    /// its job instead and calls [`recheck`](super::PrincipalSnapshot::recheck).
    pub fn from_actor(actor: &Actor, tenant: TenantId) -> Option<Principal> {
        let user_id = actor.user_id.filter(|_| !actor.public)?;
        let mut principal = Principal::with(user_id, Grants::Only(Arc::default()));
        principal.tenant = tenant;
        principal.api_key = actor.api_key_id;
        principal.kind = actor.kind.unwrap_or_default();
        principal.via_mcp = actor.via_mcp;
        // Đường vào `OAuthGrant` chỉ có ở event: người gọi thật mang grant ở `oauth` (xem `Actor::from`). Event không ghi
        // client và audience, để trống: audience trống không khớp resource nào.
        match actor.access {
            AccessPath::OAuthGrant(grant) => {
                principal.oauth =
                    Some(Arc::new(OAuthAccess::new(grant, String::new(), String::new())));
            }
            access => principal.access = access,
        }
        // Việc chạy sau, không có người đó ở đấy để xác nhận: như bản chụp chưa xác nhận.
        principal.restored = true;
        principal.unconfirmed = true;
        Some(principal)
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::access::oauth::Credential;
    use crate::access::{ActorKind, Permission};

    const READ: Permission = Permission::new("notes.read", "Read.");

    fn tenant() -> TenantId {
        TenantId::from_uuid(Uuid::from_u128(5))
    }

    // Mọi loại người gọi, có và không có dấu MCP: event ghi bằng `Principal` dựng lại y như event gốc, còn quyền, role,
    // phiên và lần xác nhận thì không theo sang.
    #[test]
    fn dung_lai_cung_nguoi_lam_ma_khong_co_quyen_nao() {
        let id = Uuid::now_v7;
        let admin = || Principal::with_all_permissions(id()).with_roles([id()]).in_tenant(tenant());
        let callers = [
            admin(),
            Principal::end_user(id()).in_tenant(tenant()),
            admin().via_api_key(id()),
            admin().via_api_key(id()).with_actor_kind(ActorKind::Agent),
            admin().via_api_key(id()).with_actor_kind(ActorKind::Service),
            admin().with_oauth(OAuthAccess::new(id(), "client", "https://a.example/mcp")),
            admin().with_access(AccessPath::Delegation(id())),
            admin().with_access(AccessPath::Support(id())),
            admin().with_access(AccessPath::Automation(id())),
            admin().viewed_by(id()),
        ];
        for caller in callers {
            for caller in [caller.clone(), caller.through_mcp()] {
                let actor = Actor::from(&caller);
                let rebuilt = Principal::from_actor(&actor, tenant()).unwrap();
                assert_eq!(Actor::from(&rebuilt), actor);
                assert_eq!(rebuilt.via_mcp(), caller.via_mcp());
                assert_eq!(rebuilt.actor_kind(), caller.actor_kind());
                assert_eq!(rebuilt.credential_id(), caller.credential_id());
                assert_eq!(rebuilt.tenant_id(), tenant());
                assert!(!rebuilt.is_session());
                assert!(!rebuilt.has_all_permissions() && rebuilt.permissions().is_empty());
                assert!(rebuilt.roles().is_empty());
                assert_eq!(rebuilt.require(&READ).unwrap_err().code(), "permission_denied");
                assert!(rebuilt.require_fresh(&READ).is_err());
                // Bản chụp của nó cũng không có gì hơn, và còn dấu.
                let again = rebuilt.snapshot().restore();
                assert_eq!(Actor::from(&again), actor);
                assert!(again.permissions().is_empty() && again.require_fresh(&READ).is_err());
            }
        }
    }

    #[test]
    fn khong_co_tai_khoan_thi_khong_co_principal() {
        let mut odd = Actor::user(Uuid::now_v7());
        odd.public = true;
        for actor in [Actor::system(), Actor::public(), odd] {
            assert!(Principal::from_actor(&actor, tenant()).is_none(), "{actor:?}");
        }
        let person = Principal::from_actor(&Actor::user(Uuid::now_v7()), tenant()).unwrap();
        assert_eq!(person.credential(), Credential::Job);
    }
}
