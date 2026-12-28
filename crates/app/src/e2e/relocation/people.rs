//! Tách / gộp trên chương trình có mọi module (tiếp): đường vào của từng người. Gộp: người của khách bị gộp vẫn đăng
//! nhập được, và người chứng minh giữ hộp thư là người giữ tài khoản. Tách: lệnh cấm đang áp cho người của nhánh còn áp ở
//! khách mới; nhà cung cấp đăng nhập sang cùng, kế hoạch nêu tên từng cái.

use super::access::{
    PASSWORD, Pair, account, ban, member, message, pair_in, provider, role, split_plan,
};
use super::one_row::values;
use super::settings::branch;
use super::*;
use crate::e2e::usable::kit::{mail_param, mails_to};
use autoxide_kernel::tenancy::OrgId;

/// Mã trong thư mới nhất gửi tới `email`.
fn mailed(mail: &std::path::Path, email: &str) -> String {
    let mails = mails_to(mail, email);
    mail_param(mails.last().unwrap_or_else(|| panic!("no mail to {email}")), "token")
}

async fn post(app: &TestApp, path: &str, token: Option<&str>, body: Value) -> (u16, Value) {
    let mut request = app.post(path).header("autoxide-tenant", "a").json(body);
    if let Some(token) = token {
        request = request.token(token);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code().as_u16();
    (status, if answer.text().is_empty() { Value::Null } else { answer.json() })
}

async fn sign_in(app: &TestApp, name: &str, password: &str) -> (u16, Value) {
    let body = json!({"email": format!("{name}@example.com"), "password": password});
    post(app, "/api/v1/auth/login", None, body).await
}

/// Tài khoản chỉ khách bị gộp có: sang cùng mật khẩu, người của nó đăng nhập như trước. Người mở link xác minh mà không
/// đăng nhập chỉ chứng minh giữ hộp thư: mọi cách đăng nhập và phiên đặt trước đó hết dùng, thư đặt mật khẩu mới tới hộp
/// thư đó, quyền trong nhánh còn nguyên. Người đang đăng nhập mà xác minh thì không mất gì.
#[tokio::test]
async fn after_a_merge_the_mailbox_owner_holds_the_account() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let (pair, _, _) = pair_in(app_at(test, &dir).await, &["lan"]).await;
        let mail = dir.join("mail");
        let reader = role(&pair.spare, pair.n, "Reader", &[("notes.read", "subtree")]).await;
        for name in ["thu", "hoa"] {
            let id = account(&pair.app, "a-north", name).await;
            member(&pair.spare, pair.n, id, reader, pair.n).await;
        }
        let verify = Query::update()
            .table(Alias::new("auth_user"))
            .value(Alias::new("email_verified_at"), Timestamp::now())
            .to_owned();
        pair.spare.write().execute(&verify).await.unwrap();
        pair.merge().await;

        let chief = pair.token("chief").await;
        let mut sessions = Vec::new();
        for name in ["thu", "hoa"] {
            let token = pair.token(name).await;
            assert_eq!(pair.notes(&token).await, ["north"], "{name}");
            let me = pair.app.get("/api/v1/auth/me").token(&token).send().await.unwrap();
            let id = me.json()["data"]["id"].as_str().unwrap().to_owned();
            let path = format!("/api/v1/auth/users/{id}/email/verification");
            let (status, body) = post(&pair.app, &path, Some(&chief), json!({})).await;
            assert_eq!(status, 202, "{body}");
            settle(&pair.app).await;
            sessions.push(token);
        }
        let confirm = "/api/v1/auth/email-verification/confirm";
        let link = json!({"token": mailed(&mail, "hoa@example.com")});
        let (status, body) = post(&pair.app, confirm, Some(&sessions[1]), link).await;
        assert_eq!((status, &body["data"]["has_password"]), (200, &json!(true)), "{body}");
        assert_eq!(sign_in(&pair.app, "hoa", PASSWORD).await.0, 200);

        let link = json!({"token": mailed(&mail, "thu@example.com")});
        let (status, body) = post(&pair.app, confirm, None, link).await;
        assert_eq!((status, &body["data"]["has_password"]), (200, &json!(false)), "{body}");
        assert_eq!(sign_in(&pair.app, "thu", PASSWORD).await.0, 401);
        assert_eq!(pair.status(&sessions[0], "/api/v1/auth/me").await, 401);

        // Người giữ hộp thư lấy lại đường vào bằng thư, với đúng quyền tài khoản đang có.
        settle(&pair.app).await;
        let new = "another long enough password";
        let body = json!({"token": mailed(&mail, "thu@example.com"), "password": new});
        let (status, body) =
            post(&pair.app, "/api/v1/auth/password-reset/confirm", None, body).await;
        assert_eq!(status, 204, "{body}");
        let (status, body) = sign_in(&pair.app, "thu", new).await;
        assert_eq!(status, 200, "{body}");
        let token = body["data"]["access_token"].as_str().unwrap().to_owned();
        assert_eq!(pair.notes(&token).await, ["north"]);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Ghi một ghi chú ở nhánh: mã trả lời với người cầm `token` ở khách `slug`.
async fn write_note(app: &TestApp, slug: &str, token: &str, org: Uuid) -> u16 {
    let answer = app
        .post("/api/v1/notes")
        .token(token)
        .header("autoxide-tenant", slug)
        .json(json!({"title": "New", "body": "text", "org_id": org}))
        .send()
        .await
        .unwrap();
    answer.status_code().as_u16()
}

/// Lệnh cấm giữ trong nhánh rời đi cùng nhánh: người còn role ở nút khác của khách nguồn vẫn bị cấm ở đó. Tách hai nhánh có
/// cùng một role vừa cho vừa cấm rồi gộp cả hai về: không trùng tên, không mất phần cho, lệnh cấm còn áp.
#[tokio::test]
async fn a_ban_held_in_the_branch_still_binds_at_the_old_tenant() {
    TestDatabase::run(async |test| {
        // Hai khách tách từ một khách giữ bản sao cùng khoá: mỗi khách một database.
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let (south, west) = (unit(&app, root, "South").await, unit(&app, root, "West").await);
        let writer = [("notes.read", "subtree"), ("notes.write", "subtree")];
        let writer = role(&main, root, "writer", &writer).await;
        let no_writing = role(&main, root, "no-writing", &[]).await;
        ban(&main, root, no_writing, "notes.write").await;
        let desk = role(&main, root, "desk", &[("notes.read", "subtree")]).await;
        ban(&main, root, desk, "notes.write").await;
        let mut people = Vec::new();
        // `hoa` chỉ làm ở nhánh, bị cấm ở đó: gộp lại ngay không bị chặn.
        let hoa = account(&app, "a", "hoa").await;
        member(&main, root, hoa, writer, north.as_uuid()).await;
        member(&main, root, hoa, no_writing, north.as_uuid()).await;
        for name in ["lan", "minh"] {
            let id = account(&app, "a", name).await;
            member(&main, root, id, writer, south).await;
            people.push(id);
        }
        member(&main, root, people[0], no_writing, north.as_uuid()).await;
        for branch in [north.as_uuid(), west] {
            member(&main, root, people[1], desk, branch).await;
        }
        let warnings = split_plan(&app, north).await;
        let said = message(&warnings, "auth.split_bans_kept");
        assert!(said.starts_with("1 ") && said.contains("`no-writing`"), "{said}");
        let blocked = async |when: &str| {
            for name in ["lan", "minh"] {
                let email = format!("{name}@example.com");
                let token = crate::e2e::usable::kit::login_in(&app, "a", &email, PASSWORD).await;
                assert_eq!(write_note(&app, "a", &token, south).await, 403, "{name} {when}");
            }
        };
        blocked("before").await;
        quiet_split(&app, "a", north, "a-north", "spare").await;
        blocked("after the first split").await;
        quiet_split(&app, "a", OrgId::from_uuid(west), "a-west", "west").await;
        blocked("after the second split").await;
        let to = OrgId::from_uuid(root);
        for slug in ["a-north", "a-west"] {
            quiet_merge(&app, slug, "a", to).await;
            blocked(slug).await;
        }
        let held = values::<Uuid>(&main, "auth_user_role", "role_id", root).await;
        assert_eq!(held.iter().filter(|role| **role == desk).count(), 2, "both desks came back");
        assert_eq!(held.iter().filter(|role| **role == no_writing).count(), 2, "lan and hoa");
        let hoa = crate::e2e::usable::kit::login_in(&app, "a", "hoa@example.com", PASSWORD).await;
        assert_eq!(write_note(&app, "a", &hoa, north.as_uuid()).await, 403);
    })
    .await
    .unwrap();
}

/// Lệnh cấm áp cho cả khách dù gán ở nút nào. Người của nhánh bị cấm bằng membership ở nút trên (hay nút khác) còn bị cấm
/// ở khách mới; role vừa cho vừa cấm chỉ phần cấm sang, phần cho không sang. Gộp lại thì không bị chặn, không thêm gì cho
/// khách nhận.
#[tokio::test]
async fn a_ban_held_outside_the_branch_still_binds_after_a_split() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let south = unit(&app, root, "South").await;
        let writer = [("notes.read", "subtree"), ("notes.write", "subtree")];
        let writer = role(&main, root, "writer", &writer).await;
        let no_writing = role(&main, root, "no-writing", &[]).await;
        ban(&main, root, no_writing, "notes.write").await;
        // Vừa cho xem người dùng cả khách, vừa cấm ghi.
        let mixed = role(&main, root, "desk", &[("auth.users.read", "tenant")]).await;
        ban(&main, root, mixed, "notes.write").await;
        let mut people = Vec::new();
        for name in ["lan", "minh", "hoa", "free"] {
            let id = account(&app, "a", name).await;
            member(&main, root, id, writer, north.as_uuid()).await;
            people.push(id);
        }
        member(&main, root, people[0], no_writing, root).await;
        member(&main, root, people[1], mixed, root).await;
        // Hai nút, một người: khách mới giữ một membership.
        member(&main, root, people[2], no_writing, south).await;
        member(&main, root, people[2], no_writing, root).await;
        // Người không có membership trong nhánh không sang.
        let away = account(&app, "a", "away").await;
        member(&main, root, away, no_writing, root).await;
        let before = dump(&main, a.id()).await;

        let warnings = split_plan(&app, north).await;
        let said = message(&warnings, "auth.split_bans_carried");
        assert!(said.starts_with("3 ") && said.contains("`no-writing`"), "{said}");
        assert!(said.contains("`desk`"), "{said}");
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let (spare, n) = (moved.database().clone(), moved.id().as_uuid());
        assert_eq!(count(&spare, "auth_user", ("id", away)).await, 0);
        for (name, status) in [("lan", 403), ("minh", 403), ("hoa", 403), ("free", 201)] {
            let email = format!("{name}@example.com");
            let token = crate::e2e::usable::kit::login_in(&app, "a-north", &email, PASSWORD).await;
            assert_eq!(write_note(&app, "a-north", &token, n).await, status, "{name}");
            let users = app
                .get("/api/v1/auth/users")
                .token(&token)
                .header("autoxide-tenant", "a-north")
                .send()
                .await
                .unwrap();
            assert_eq!(users.status_code(), 403, "{name}: nothing more than in the branch before");
        }
        let units = values::<Option<Uuid>>(&spare, "auth_user_role", "org_id", n).await;
        assert_eq!(units, vec![Some(n); 4 + 3]);

        let pair = Pair { app, main, root, spare, n };
        pair.merge().await;
        let after = dump(&pair.main, a.id()).await;
        let memberships = |rows: &[String]| -> Vec<String> {
            rows.iter().filter(|row| row.starts_with("auth_user_role: ")).cloned().collect()
        };
        assert_eq!(memberships(&after), memberships(&before));
        let lan = pair.token("lan").await;
        assert_eq!(write_note(&pair.app, "a", &lan, pair.n).await, 403);
    })
    .await
    .unwrap();
}

/// Người của nhánh sang khách mới cùng lần xác thực danh tính, lời mời, API key của mình; ID người đã ghi, đã mời, đã duyệt chỉ sang khi chính
/// người ấy cũng sang: ở khách mới, ID của người ở lại là ID của một người lạ. Khách nguồn không mất gì.
#[tokio::test]
async fn a_split_leaves_out_who_recorded_invited_or_approved_when_they_stay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let clerk = role(&main, root, "Clerk", &[("notes.read", "subtree")]).await;
        let chief = account(&app, "a", "chief").await;
        let mut going = Vec::new();
        for name in ["lan", "mai", "hoa"] {
            let id = account(&app, "a", name).await;
            member(&main, root, id, clerk, north.as_uuid()).await;
            going.push(id);
        }
        // Lan do quản trị ở lại ghi, Mai do Lan (cũng sang), Hoa do nhà cung cấp ngoài báo.
        for (person, staff) in going.iter().zip([Some(chief), Some(going[0]), None]) {
            let row = vec![
                ("tenant_id", root.into()),
                ("user_id", (*person).into()),
                ("method", "document".into()),
                ("by_owner", false.into()),
                ("provider", "autoxide".into()),
                ("verified_at", Timestamp::now().into()),
                ("document", "passport".into()),
                ("recorded_by", staff.into()),
            ];
            super::one_row::insert(&main, "auth_identity_verification", row).await;
        }
        // Lời mời và API key của nhánh: do quản trị ở lại, và do Lan. Lời mời còn chờ giữ người mời: rỗng nghĩa là không ai phải còn quyền.
        for (by, status) in
            [(chief, "accepted"), (going[0], "accepted"), (chief, "revoked"), (chief, "pending")]
        {
            let now = Timestamp::now();
            let row = vec![
                ("tenant_id", root.into()),
                ("id", Uuid::now_v7().into()),
                ("email", format!("{}@example.com", Uuid::now_v7()).into()),
                ("name", "New".into()),
                ("org_id", north.as_uuid().into()),
                ("role_ids", "[]".into()),
                ("invited_by", by.into()),
                ("status", status.into()),
                ("expires_at", now.into()),
                ("created_at", now.into()),
                ("updated_at", now.into()),
            ];
            super::one_row::insert(&main, "auth_invitation", row).await;
        }
        for by in [chief, going[0]] {
            let row = vec![
                ("tenant_id", root.into()),
                ("id", Uuid::now_v7().into()),
                ("user_id", going[1].into()),
                ("name", "agent".into()),
                ("prefix", "p".into()),
                ("key_hash", Uuid::now_v7().to_string().into()),
                ("org_id", north.as_uuid().into()),
                ("created_at", Timestamp::now().into()),
                ("kind", "agent".into()),
                ("status", "active".into()),
                ("records_only", false.into()),
                ("approved_by", by.into()),
            ];
            super::one_row::insert(&main, "auth_api_key", row).await;
        }
        let named = async |database: &Database, table: &str, column: &str, tenant: Uuid| {
            let mut found = values::<Option<Uuid>>(database, table, column, tenant).await;
            found.sort();
            found
        };
        let recorders = async |database: &Database, tenant: Uuid| {
            let table = "auth_identity_verification";
            let mut found = values::<Option<Uuid>>(database, table, "recorded_by", tenant).await;
            found.sort();
            found
        };
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let (spare, n) = (moved.database(), north.as_uuid());
        assert_eq!(recorders(spare, n).await, [None, None, Some(going[0])]);
        let mut inviters = [None, None, Some(chief), Some(going[0])];
        inviters.sort();
        assert_eq!(named(spare, "auth_invitation", "invited_by", n).await, inviters);
        let approvers = named(spare, "auth_api_key", "approved_by", n).await;
        assert_eq!(approvers, [None, Some(going[0])]);
        let documents =
            values::<Option<String>>(spare, "auth_identity_verification", "document", n);
        assert_eq!(documents.await, vec![Some("passport".to_owned()); 3]);
    })
    .await
    .unwrap();
}

/// Nhà cung cấp đăng nhập sang khách mới đang bật (người của nhánh không mất đường vào): kế hoạch nêu tên từng cái, kể cả
/// khi có nhiều, và không nêu cái đang tắt.
#[tokio::test]
async fn a_split_names_every_sign_in_provider_the_new_tenant_gets() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        assert!(split_plan(&app, north).await.iter().all(|(code, _)| !code.contains("providers")));
        for index in 0..25 {
            provider(&main, root, &format!("login-{index:02}"), None).await;
        }
        let off = provider(&main, root, "retired", None).await;
        let turn_off = Query::update()
            .table(Alias::new("auth_oidc_provider"))
            .value(Alias::new("enabled"), false)
            .and_where(Expr::col(Alias::new("id")).eq(off))
            .to_owned();
        main.write().execute(&turn_off).await.unwrap();
        let warnings = split_plan(&app, north).await;
        let said = message(&warnings, "auth.split_providers_on");
        for index in 0..25 {
            assert!(said.contains(&format!("`login-{index:02}`")), "{said}");
        }
        assert!(!said.contains("retired"), "{said}");
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        let on = values::<bool>(moved.database(), "auth_oidc_provider", "enabled", north.as_uuid());
        assert_eq!(on.await.into_iter().filter(|on| *on).count(), 25);
    })
    .await
    .unwrap();
}
