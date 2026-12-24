//! Payload có kiểu phải cho ra ĐÚNG JSON như khi còn dựng bằng `json!` (hợp đồng với module khác và với audit):
//! mỗi test so `serde_json::to_value(&payload)` với JSON cũ viết tay.

use std::collections::BTreeMap;

use autoxide_kernel::event::Change;
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

fn value<T: serde::Serialize>(payload: &T) -> Value {
    serde_json::to_value(payload).unwrap()
}

/// Tên event xoá người dùng là hợp đồng với mọi module (kernel giữ hằng của nó).
#[test]
fn ten_event_xoa_nguoi_dung_khop_kernel() {
    assert_eq!(USER_DELETED.name(), autoxide_kernel::privacy::USER_DELETED);
    assert_eq!(ACCESS_REVOKED.name(), autoxide_kernel::unstable::accounts::ACCESS_REVOKED);
    assert_eq!(API_KEY_REVOKED.name(), autoxide_kernel::unstable::accounts::API_KEY_REVOKED);
    assert_eq!(OAUTH_REVOKED.name(), autoxide_kernel::unstable::accounts::OAUTH_REVOKED);
}

/// Mọi event khai kiểu payload, và schema của kiểu đó dựng được.
#[test]
fn moi_event_co_schema_payload() {
    for event in all() {
        assert!(event.payload_schema().is_some(), "{} has no payload schema", event.name());
    }
}

/// `auth.user_deleted` / `auth.access_revoked`: module khác đọc `before.id`, `after.user_id`, `after.reason`.
#[test]
fn event_hop_dong_xoa_va_cat_quyen_giu_nguyen_json() {
    let id = Uuid::now_v7();
    assert_eq!(value(&UserDeleted { before: DeletedUser { id } }), json!({"before": {"id": id}}));
    let revoked =
        AccessRevoked { after: RevokedAccess { user_id: id, reason: "deleted".to_owned() } };
    assert_eq!(value(&revoked), json!({"after": {"user_id": id, "reason": "deleted"}}));
}

/// Event không dữ liệu vẫn là `{}` (không phải `null`); `auth.signed_out` có hay không `after`.
#[test]
fn event_rong_la_object_rong() {
    assert_eq!(value(&PasswordChanged::default()), json!({}));
    assert_eq!(value(&LoginLinkUsed::default()), json!({}));
    assert_eq!(value(&SignedOut::default()), json!({}));
    let session_id = Uuid::now_v7();
    let ended = SignedOut { after: Some(EndedSession { session_id }) };
    assert_eq!(value(&ended), json!({"after": {"session_id": session_id}}));
    let all = SessionsRevoked { after: EndedSessions { count: 3, kept: None } };
    assert_eq!(value(&all), json!({"after": {"count": 3, "kept": null}}));
}

/// Người dùng: ảnh chụp đủ (có `null`) từ `UserService`, ảnh chụp SCIM không có `locale` / `time_zone`; ba hình
/// dạng `auth.user_created`.
#[test]
fn nguoi_dung_giu_nguyen_json() {
    let at = Timestamp::now();
    let full = UserSnapshot {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        disabled_at: None,
        locale: Some(None),
        time_zone: Some(Some("Asia/Ho_Chi_Minh".to_owned())),
    };
    let disabled = UserSnapshot { disabled_at: Some(at), ..full.clone() };
    assert_eq!(
        value(&UserUpdated(Change::updated(full, disabled))),
        json!({
            "before": {"email": "ada@example.com", "name": "Ada", "disabled_at": null, "locale": null,
                       "time_zone": "Asia/Ho_Chi_Minh"},
            "after": {"email": "ada@example.com", "name": "Ada", "disabled_at": at, "locale": null,
                      "time_zone": "Asia/Ho_Chi_Minh"},
        })
    );
    let scim = UserSnapshot {
        email: "bo@example.com".to_owned(),
        name: "Bo".to_owned(),
        disabled_at: None,
        locale: None,
        time_zone: None,
    };
    let created =
        UserCreated { after: CreatedUser::Scim(ScimCreatedAccount { user: scim, scim: true }) };
    assert_eq!(
        value(&created),
        json!({"after": {"email": "bo@example.com", "name": "Bo", "disabled_at": null, "scim": true}})
    );
    let admin = UserCreated {
        after: CreatedUser::Account(CreatedAccount {
            email: "cy@example.com".to_owned(),
            name: "Cy".to_owned(),
            admin: true,
        }),
    };
    assert_eq!(
        value(&admin),
        json!({"after": {"email": "cy@example.com", "name": "Cy", "admin": true}})
    );
}

/// Role: `denies` rỗng thì vắng khoá; `scopes` là object theo tên permission.
#[test]
fn role_giu_nguyen_json() {
    let role = RoleSnapshot {
        name: "editor".to_owned(),
        description: "Edits".to_owned(),
        permissions: vec!["notes.write".to_owned()],
        scopes: BTreeMap::from([("notes.write".to_owned(), "unit".to_owned())]),
        denies: Vec::new(),
        requires_mfa: false,
    };
    assert_eq!(
        value(&RoleCreated(Change::created(role))),
        json!({"after": {"name": "editor", "description": "Edits", "permissions": ["notes.write"],
                         "scopes": {"notes.write": "unit"}, "requires_mfa": false}})
    );
    let banned = RoleSnapshot {
        name: "viewer".to_owned(),
        description: String::new(),
        permissions: Vec::new(),
        scopes: BTreeMap::new(),
        denies: vec!["notes.delete".to_owned()],
        requires_mfa: true,
    };
    assert_eq!(
        value(&RoleDeleted(Change::deleted(banned))),
        json!({"before": {"name": "viewer", "description": "", "permissions": [], "scopes": {},
                          "denies": ["notes.delete"], "requires_mfa": true}})
    );
}

/// Membership: nút → mảng tên role, hay `{roles, conditions}` khi có điều kiện.
#[test]
fn membership_giu_nguyen_json() {
    let plain = Uuid::now_v7();
    let limited = Uuid::now_v7();
    let conditions = crate::role::conditions::Conditions {
        allowed_ips: vec!["203.0.113.0/24".to_owned()],
        ..Default::default()
    };
    let after = Memberships(BTreeMap::from([
        (plain.to_string(), UnitRoles::Plain(RoleNames(vec!["admin".to_owned()]))),
        (
            limited.to_string(),
            UnitRoles::Conditional(ConditionalRoles {
                roles: RoleNames(vec!["editor".to_owned()]),
                conditions,
            }),
        ),
    ]));
    let before = Memberships(BTreeMap::new());
    assert_eq!(
        value(&MembershipsChanged(Change::updated(before, after))),
        json!({
            "before": {},
            "after": {
                plain.to_string(): ["admin"],
                limited.to_string(): {"roles": ["editor"], "conditions": {"allowed_ips": ["203.0.113.0/24"]}},
            },
        })
    );
    let names = UserRolesChanged(Change::updated(
        RoleNames(Vec::new()),
        RoleNames(vec!["admin".to_owned()]),
    ));
    assert_eq!(value(&names), json!({"before": [], "after": ["admin"]}));
}

/// Kích hoạt role: `approved_by` vắng ở chỗ ghi thường, `null` khi quyết định không ghi người duyệt.
#[test]
fn kich_hoat_role_giu_nguyen_json() {
    let (activation, user, role) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let org = Uuid::now_v7();
    let snapshot = |approved_by| ActivationSnapshot {
        activation_id: activation,
        user_id: user,
        role_id: role,
        role: String::new(),
        org_id: org,
        minutes: 30,
        reason: "approver_out_of_scope".to_owned(),
        status: "rejected".to_owned(),
        approval_id: None,
        starts_at: None,
        expires_at: None,
        approved_by,
    };
    let expected = |extra: Option<Value>| {
        let mut after = json!({
            "activation_id": activation, "user_id": user, "role_id": role, "role": "", "org_id": org,
            "minutes": 30, "reason": "approver_out_of_scope", "status": "rejected", "approval_id": null,
            "starts_at": null, "expires_at": null,
        });
        if let Some(extra) = extra {
            after["approved_by"] = extra;
        }
        json!({"after": after})
    };
    assert_eq!(value(&RoleActivationEnded(Change::created(snapshot(None)))), expected(None));
    assert_eq!(
        value(&RoleActivationEnded(Change::created(snapshot(Some(None))))),
        expected(Some(Value::Null))
    );
    assert_eq!(value(&RoleActivationRuleSet(Change::new(None, None))), json!({}));
}

/// Nhà cung cấp đăng nhập mất người cấu hình: `after` có thêm `configured_by: null` và `secret_changed: false`.
#[test]
fn nha_cung_cap_dang_nhap_giu_nguyen_json() {
    let provider = || OidcProviderSnapshot {
        slug: "corp".to_owned(),
        kind: "oidc".to_owned(),
        name: "Corp".to_owned(),
        issuer: Some("https://id.example.com".to_owned()),
        client_id: "client".to_owned(),
        scopes: "openid email".to_owned(),
        redirect_uris: vec![],
        allowed_email_domains: None,
        allow_signup: false,
        realm: "staff".to_owned(),
        default_org_id: None,
        default_role_id: None,
        enabled: true,
    };
    let base = json!({
        "slug": "corp", "kind": "oidc", "name": "Corp", "issuer": "https://id.example.com", "client_id": "client",
        "scopes": "openid email", "redirect_uris": [], "allowed_email_domains": null, "allow_signup": false,
        "realm": "staff", "default_org_id": null, "default_role_id": null, "enabled": true,
    });
    let forgotten = OidcProviderUpdated {
        before: provider(),
        after: UpdatedOidcProvider {
            provider: provider(),
            secret_changed: false,
            configured_by: Some(None),
            removed_links: None,
        },
    };
    let mut after = base.clone();
    after["configured_by"] = Value::Null;
    after["secret_changed"] = json!(false);
    assert_eq!(value(&forgotten), json!({"before": base, "after": after}));
    let edited = OidcProviderUpdated {
        before: provider(),
        after: UpdatedOidcProvider {
            provider: provider(),
            secret_changed: true,
            configured_by: None,
            removed_links: Some(2),
        },
    };
    let mut after = base.clone();
    after["secret_changed"] = json!(true);
    after["removed_links"] = json!(2);
    assert_eq!(value(&edited), json!({"before": base, "after": after}));
}

/// `auth.scim_group_updated` có hai hình dạng; `auth.passkey_removed` có hay không `after`.
#[test]
fn hinh_dang_dac_biet_giu_nguyen_json() {
    let (member, admin, added) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let synced = ScimGroupUpdated::Synced(ScimGroupSynced {
        before: ScimGroupName { display_name: "Old".to_owned() },
        after: ScimGroupSync {
            display_name: "New".to_owned(),
            added: vec![added],
            removed: vec![],
        },
    });
    assert_eq!(
        value(&synced),
        json!({"before": {"display_name": "Old"},
               "after": {"display_name": "New", "added": [added], "removed": []}})
    );
    let approved = ScimGroupUpdated::MemberApproved(ScimMemberApproved {
        before: WaitingScimMember { member, added_by: None },
        after: ApprovedScimMember { member, added_by: admin, approved: true, vouched: false },
    });
    assert_eq!(
        value(&approved),
        json!({"before": {"member": member, "added_by": null},
               "after": {"member": member, "added_by": admin, "approved": true, "vouched": false}})
    );
    let by_user =
        PasskeyRemoved { before: PasskeySnapshot { name: "Phone".to_owned() }, after: None };
    assert_eq!(value(&by_user), json!({"before": {"name": "Phone"}}));
    let by_admin = PasskeyRemoved {
        before: PasskeySnapshot { name: "Phone".to_owned() },
        after: Some(ByAdministrator { by_administrator: true }),
    };
    assert_eq!(
        value(&by_admin),
        json!({"before": {"name": "Phone"}, "after": {"by_administrator": true}})
    );
}

/// `auth.api_key_created`: ảnh chụp key trải phẳng cùng cấu hình của nó (không bao giờ có key hay hash).
#[test]
fn api_key_tao_giu_nguyen_json() {
    let (user, org, record) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let at = Timestamp::now();
    let created = ApiKeyCreated {
        after: IssuedApiKey {
            key: ApiKeySnapshot {
                user_id: user,
                org_id: Some(org),
                name: "ci".to_owned(),
                prefix: "axk_…abcd".to_owned(),
            },
            permissions: vec!["notes.read".to_owned()],
            expires_at: at,
            allowed_ips: None,
            kind: "agent".to_owned(),
            rotated_from: None,
            status: "active".to_owned(),
            records: vec![ApiKeyRecord {
                kind: "notes.note".to_owned(),
                id: record,
                relation: "viewer".to_owned(),
            }],
        },
    };
    assert_eq!(
        value(&created),
        json!({"after": {
            "user_id": user, "name": "ci", "prefix": "axk_…abcd", "permissions": ["notes.read"], "org_id": org,
            "expires_at": at, "allowed_ips": null, "kind": "agent", "rotated_from": null, "status": "active",
            "records": [{"kind": "notes.note", "id": record, "relation": "viewer"}],
        }})
    );
}

/// Mọi event của `auth` mà payload có trường `email` khai `personal(auth.read_personal)`: webhook chỉ chuyển payload đó
/// ra ngoài cho người tự đọc được email không che. Event mới mang email mà quên khai thì bài này đỏ.
#[test]
fn event_mang_email_khai_personal() {
    let mut carrying = 0;
    for info in super::all() {
        let schema = info.payload_schema().unwrap().to_string();
        let carries_email = schema.contains("\"email\":{") || schema.contains("\"email\": {");
        let personal = info.personal_permission().map(|permission| permission.name());
        if carries_email {
            carrying += 1;
            assert_eq!(personal, Some("auth.read_personal"), "{} carries an email", info.name());
        }
    }
    assert!(carrying >= 8, "the schema check must see the email fields ({carrying})");
    assert!(super::USER_CREATED.personal_permission().is_some());
    assert!(super::SIGNED_IN.personal_permission().is_none());
}

#[test]
fn oauth_refresh_token_dung_lai_giu_nguyen_json() {
    let id = Uuid::nil();
    let payload = OauthRefreshTokenReused {
        after: ReusedOauthGrant {
            grant_id: id,
            client_id: "https://app.example/client.json".to_owned(),
            client_host: "app.example".to_owned(),
            client_name: "App".to_owned(),
            already_revoked: true,
        },
    };
    assert_eq!(
        value(&payload),
        json!({"after": {
            "grant_id": id,
            "client_id": "https://app.example/client.json",
            "client_host": "app.example",
            "client_name": "App",
            "already_revoked": true,
        }})
    );
}
