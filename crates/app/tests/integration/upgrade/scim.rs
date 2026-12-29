//! Dữ liệu SCIM (đồng bộ tài khoản từ danh bạ doanh nghiệp) của bản cũ qua lần nâng: bản này không còn SCIM
//! (`auth/m0020_drop_scim`). Tài khoản và role SCIM đã cấp còn nguyên như tài khoản thường; token hết dùng,
//! permission của SCIM rời role. Lùi về bản cũ thì các bảng trở lại nhưng rỗng.

use super::*;

/// Bản đầu test này ghi SCIM. Bản trước đó có SCIM hình dạng khác một chút; dữ liệu của chúng qua cùng migration, đã thử ở
/// `modules/auth/src/migration/scim_upgrade_tests.rs`.
const SINCE: (u64, u64, u64) = (0, 9, 0);

/// Bản đầu không còn SCIM.
const GONE: (u64, u64, u64) = (0, 10, 0);

const USERS: &str = "/api/v1/auth/scim/v2/Users";

pub(super) struct Provisioned {
    token: String,
    /// Tài khoản SCIM tạo, giữ role nhờ nhóm.
    account: String,
    /// Tài khoản SCIM tạo, bản mới khoá.
    leaver: String,
    /// Role có permission của SCIM.
    role: String,
}

impl Provisioned {
    /// Bản cũ, với quyền quản trị viên cầm `access`: token SCIM, hai người, một người trong nhóm được luật cho một role.
    pub(super) async fn write(
        api: &Api,
        access: &str,
        old_version: (u64, u64, u64),
    ) -> Option<Self> {
        if !(SINCE..GONE).contains(&old_version) {
            eprintln!(
                "no SCIM data: {old_version:?} is not a release this scenario writes it with"
            );
            return None;
        }
        let post = async |path: &str, token: &str, body: Value| {
            let answer = api.post(path, Some(token), body).await;
            assert_eq!(answer.status, 201, "old POST {path}: {}", answer.body);
            answer.body
        };
        let made = post("/api/v1/auth/scim/tokens", access, json!({"name": "Entra"})).await;
        let token = made["data"]["token_secret"].as_str().unwrap().to_owned();
        let provision = async |email: &str| {
            let user = json!({
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": email,
                "externalId": email, "emails": [{"value": email, "primary": true}], "active": true,
            });
            post(USERS, &token, user).await["id"].as_str().unwrap().to_owned()
        };
        let account = provision("grace@example.com").await;
        let leaver = provision("alan@example.com").await;
        let group = json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "Editors",
            "members": [{"value": account}],
        });
        let group = post("/api/v1/auth/scim/v2/Groups", &token, group).await["id"].clone();
        let given = json!({"name": "from-group", "permissions": ["auth.users.read"]});
        let given = post("/api/v1/auth/roles", access, given).await["data"]["id"].clone();
        let me = api.get("/api/v1/auth/me/memberships", access).await;
        let rule =
            json!({"group_id": group, "org_id": me.body["data"][0]["org_id"], "role_id": given});
        let mapped = post("/api/v1/auth/scim/group-mappings", access, rule).await;
        assert_eq!(mapped["data"]["granted_user_ids"], json!([account]), "{mapped}");
        let permissions = ["auth.scim.manage", "auth.scim.read", "auth.users.read"];
        let sync = json!({"name": "sync", "permissions": permissions});
        let sync = post("/api/v1/auth/roles", access, sync).await;
        let role = format!("/api/v1/auth/roles/{}", sync["data"]["id"].as_str().unwrap());
        Some(Provisioned { token, account, leaver, role })
    }

    /// Đường dẫn đọc lại phải cho cùng nội dung ở bản mới và sau khi lùi: tài khoản, role nó giữ.
    pub(super) fn paths(&self) -> [String; 2] {
        let user = format!("/api/v1/auth/users/{}", self.account);
        [format!("{user}/memberships"), user]
    }

    /// Ở bản mới: không còn endpoint SCIM, permission của SCIM đã rời role, tài khoản khoá được bằng tay.
    pub(super) async fn assert_gone(&self, api: &Api, access: &str) {
        assert_eq!(api.get(USERS, &self.token).await.status, 404);
        let role = api.get(&self.role, access).await;
        assert_eq!(role.body["data"]["permissions"], json!(["auth.users.read"]), "{}", role.body);
        let user = format!("/api/v1/auth/users/{}", self.leaver);
        let body = Some(Body::Json(json!({"disabled": true})));
        let changed = api.call("PATCH", &user, Some(access), &[], body).await;
        assert_eq!(changed.status, 200, "{}", changed.body);
    }

    /// Bản cũ chạy lại: SCIM trả lời được, nhưng token cũ không còn; người bản mới đã khoá vẫn bị khoá.
    pub(super) async fn assert_empty_after_rollback(&self, api: &Api, access: &str) {
        assert_eq!(api.get(USERS, &self.token).await.status, 401);
        for list in ["tokens", "groups", "group-mappings"] {
            let listed = api.get(&format!("/api/v1/auth/scim/{list}"), access).await;
            assert_eq!((listed.status, &listed.body["data"]), (200, &json!([])), "{list}");
        }
        let leaver = api.get(&format!("/api/v1/auth/users/{}", self.leaver), access).await;
        assert!(leaver.body["data"]["disabled_at"].is_string(), "{}", leaver.body);
    }
}
