//! Snapshot of the caller for a job or decision that runs later (`PrincipalSnapshot`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::*;

/// Snapshot of a [`Principal`] to write into a job's payload (JSON): the job runs later, with no request, but checks
/// permissions as the person who requested it — the same grants at the same nodes, the same API key fence.
///
/// For work that acts as the person later (a scheduled post, an import, a mail sent for them), call
/// [`recheck`](Self::recheck) when it runs: a permission revoked, an API key revoked or an account locked meanwhile
/// stops it. [`restore`](Self::restore) gives the permissions of request time unchecked — only for work meant to run
/// with them whatever happens meanwhile (short jobs finishing a request).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalSnapshot {
    user_id: Uuid,
    /// `None`: all permissions (role `admin`).
    grants: Option<Vec<(String, Uuid, Scope)>>,
    api_key: Option<Uuid>,
    tenant: Uuid,
    operator_from: Option<Uuid>,
    realm: Realm,
    fence: Option<Uuid>,
    access: AccessPath,
    #[serde(default)]
    kind: ActorKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    denied: Vec<String>,
    // Các tên trong `denied` bị cắt vì rào của khách cấp trên (không phải role cấm): khôi phục giữ đúng lý do, để bên
    // dùng phân biệt được (`Principal::outside_guardrail`). Snapshot cũ không có trường này: mọi tên là cấm của role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outside_guardrail: Vec<String>,
    /// OAuth grant and client when the caller was an OAuth client: the job keeps acting as that client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth: Option<(Uuid, String)>,
    /// Roles and the record fence of the caller (record shares).
    #[serde(default)]
    sharing: share::Sharing,
    /// Read-only access: every change is refused (`Principal::read_only`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    read_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    concealed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    viewer: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_session: Option<Uuid>,
    /// The sign-in session the request came with: work started from it stops when it ends
    /// ([`Authenticator::session_active`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<Uuid>,
    /// The person had confirmed it was them recently enough for [`Principal::require_fresh`] when the snapshot was
    /// taken (or nothing asked them to). A snapshot without it (older) counts as not confirmed: closed rather than open.
    #[serde(default)]
    confirmed: bool,
    /// The call came through the MCP endpoint ([`Principal::via_mcp`]). A snapshot without it (older) counts as not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    via_mcp: bool,
    /// Permissions whose grants at the root do not count as held there ([`Principal::holds_at_root`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    off_root: BTreeSet<String>,
}

impl PrincipalSnapshot {
    /// Rebuilds the snapshotted caller.
    pub fn restore(&self) -> Principal {
        let grants = match &self.grants {
            None => Grants::All,
            Some(list) => {
                let mut map: BTreeMap<String, Vec<Grant>> = BTreeMap::new();
                for (permission, org, scope) in list {
                    map.entry(permission.clone())
                        .or_default()
                        .push(Grant::new(OrgId::from_uuid(*org), *scope));
                }
                Grants::Only(Arc::new(map))
            }
        };
        Principal {
            user_id: self.user_id,
            grants,
            api_key: self.api_key,
            tenant: TenantId::from_uuid(self.tenant),
            operator_from: self.operator_from.map(TenantId::from_uuid),
            realm: self.realm,
            fence: self.fence.map(OrgId::from_uuid),
            access: self.access,
            kind: self.kind,
            denied: Arc::new(
                self.denied
                    .iter()
                    .map(|name| {
                        let reason = if self.outside_guardrail.contains(name) {
                            OUTSIDE_GUARDRAIL
                        } else {
                            DENIED_BY_ROLE
                        };
                        (name.clone(), reason)
                    })
                    .collect(),
            ),
            // Job chạy không có request nên không có địa chỉ để kiểm: địa chỉ đã kiểm lúc yêu cầu.
            networks: None,
            // Job không có phiên để xác nhận lại: đã kiểm lúc yêu cầu.
            step_up: None,
            known_units: decision::KnownUnits::default(),
            sharing: self.sharing.clone(),
            read_only: self.read_only,
            concealed: self.concealed,
            viewer: self.viewer,
            view_session: self.view_session,
            // Job không qua HTTP nên không có resource để kiểm audience: chỉ giữ loại credential.
            oauth: self.oauth.as_ref().map(|(grant, client)| {
                Arc::new(OAuthAccess::new(*grant, client.clone(), String::new()))
            }),
            restored: true,
            // Việc đòi xác nhận riêng trong job: qua khi lúc xin người đó vừa xác nhận (hay không bị hỏi), như lúc ấy.
            unconfirmed: !self.confirmed,
            // Job không có phiên: chỉ request mang phiên.
            session: None,
            // Lần duyệt chỉ cho đúng một request của agent chạy: job dựng lại không mang theo.
            approved: None,
            via_mcp: self.via_mcp,
            off_root: Arc::new(self.off_root.clone()),
        }
    }

    /// The snapshot without the channel the call came through ([`Principal::via_mcp`]): equal for the same access over
    /// REST and MCP, for a cache keyed by what a caller may see.
    pub(crate) fn access_only(mut self) -> Self {
        self.via_mcp = false;
        self
    }

    /// The person who made the request.
    pub fn user_id(&self) -> Uuid {
        self.user_id
    }

    /// The sign-in session the request came with, if any ([`Principal::session_id`]).
    #[autoxide_macros::unstable_pub]
    pub fn session_id(&self) -> Option<Uuid> {
        self.session
    }
}

impl Principal {
    /// Snapshots the caller so work running later acts as them: checked again when it runs with
    /// [`PrincipalSnapshot::recheck`] (or rebuilt as is with [`PrincipalSnapshot::restore`]).
    pub fn snapshot(&self) -> PrincipalSnapshot {
        let grants = match &self.grants {
            Grants::All => None,
            Grants::Only(map) => Some(
                map.iter()
                    .flat_map(|(permission, grants)| {
                        grants
                            .iter()
                            .map(|grant| (permission.clone(), grant.org.as_uuid(), grant.scope))
                    })
                    .collect(),
            ),
        };
        PrincipalSnapshot {
            user_id: self.user_id,
            grants,
            api_key: self.api_key,
            tenant: self.tenant.as_uuid(),
            operator_from: self.operator_from.map(|tenant| tenant.as_uuid()),
            realm: self.realm,
            fence: self.fence.map(|fence| fence.as_uuid()),
            access: self.access,
            kind: self.kind,
            // Quyền chờ MFA không phải lệnh cấm: không mang sang job (khôi phục thì thành `denied_by_role`).
            denied: self
                .denied
                .iter()
                .filter(|(_, reason)| **reason != AWAITING_MFA)
                .map(|(name, _)| name.clone())
                .collect(),
            outside_guardrail: self
                .denied
                .iter()
                .filter(|(_, reason)| **reason == OUTSIDE_GUARDRAIL)
                .map(|(name, _)| name.clone())
                .collect(),
            oauth: self
                .oauth
                .as_ref()
                .map(|access| (access.grant_id(), access.client_id().to_owned())),
            sharing: self.sharing.clone(),
            read_only: self.read_only,
            concealed: self.concealed,
            viewer: self.viewer,
            view_session: self.view_session,
            session: self.session,
            confirmed: !self.unconfirmed && self.fresh_now(),
            via_mcp: self.via_mcp,
            off_root: (*self.off_root).clone(),
        }
    }
}
