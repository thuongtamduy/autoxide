//! Xoá tài khoản và khoá tài khoản nhìn từ mọi module thật: người của khách cha để lại ghi chú, file ở khách con thì mọi module của khách con
//! xoá phần của mình khi tài khoản gốc mất, và yêu cầu xoá chỉ đóng sau đó; đồng ý gửi bằng một phiên vừa bị cắt không được ghi; lượt dời khách
//! đã bỏ cuộc không giữ việc dọn lại mãi. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::accounts::{AccountLockOut, AccountPresence};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

fn all(id: u128) -> Principal {
    Principal::with_all_permissions(Uuid::from_u128(id))
}

fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    let dir = std::env::temp_dir().join(format!("autoxide-deletion-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
}

/// Mọi module của chương trình, và module mẫu `notes`.
async fn build(mut builder: TestAppBuilder<'_>) -> TestApp {
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.boxed_module(Box::new(autoxide_notes::module())).build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: &str,
    tenant: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app
        .request(method, &format!("/api/v1{path}"))
        .header("autoxide-tenant", tenant)
        .token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

async fn made(app: &TestApp, path: &str, token: &str, tenant: &str, body: Value) -> Value {
    let (status, body) = call(app, Method::POST, path, token, tenant, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{path}: {body}");
    body["data"].clone()
}

async fn person(app: &TestApp, tenant: &TenantContext, name: &str, admin: bool) -> Uuid {
    let account = NewAccount::new(format!("{name}@people.example"), name.to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(admin);
    app.api::<dyn Accounts>().unwrap().create(tenant, account).await.unwrap().id
}

async fn login(app: &TestApp, tenant: &str, name: &str) -> String {
    let body = json!({"email": format!("{name}@people.example"), "password": PASSWORD});
    let answer = app.post("/api/v1/auth/login").header("autoxide-tenant", tenant).json(body);
    let answer = answer.send().await.unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
    answer.json()["data"]["access_token"].as_str().unwrap().to_owned()
}

async fn hours(app: &TestApp, hours: i64) {
    for _ in 0..hours.div_euclid(6) {
        app.clock().advance(Duration::from_hours(6));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

async fn rows(tenant: &TenantContext, table: &str, column: &str, user: Uuid) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new(column)).eq(user))
        .to_owned();
    let row = tenant.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// `loại → (trạng thái, bằng chứng)` các yêu cầu của `user` ở khách con.
async fn requests(
    app: &TestApp,
    user: Uuid,
) -> std::collections::BTreeMap<String, (String, Value)> {
    let path = format!("/privacy/requests?user_id={user}&order=asc");
    let (status, list) = call(app, Method::GET, &path, "dpo", "child", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let list = list["data"].as_array().unwrap().iter();
    list.map(|row| {
        let text = |name: &str| row[name].as_str().unwrap().to_owned();
        (text("kind"), (text("status"), row["evidence"]["account_deleted"].clone()))
    })
    .collect()
}

/// Nhân sự khách cha làm việc ở khách con (`apart`: ở database riêng) bằng uỷ quyền, để lại ở đó một ghi chú và một file.
struct Visit {
    app: TestApp,
    child: TenantContext,
    agent_id: Uuid,
    /// Token của nhân sự đó.
    agent: String,
    /// Người của khách con, có một ghi chú.
    local_id: Uuid,
}

async fn visit(test: &TestDatabase, apart: bool) -> Visit {
    let app =
        build(builder(test).tenant("parent").child_tenant("child", "parent", apart).principal_in(
            "child",
            "dpo",
            all(0xd90),
        ))
        .await;
    let parent = app.tenant("parent").await.unwrap();
    let child = app.tenant("child").await.unwrap();
    person(&app, &parent, "boss", true).await;
    person(&app, &parent, "second", true).await;
    let agent_id = person(&app, &parent, "agent", false).await;
    let local_id = person(&app, &child, "local", false).await;
    app.users().set("local", Principal::with_all_permissions(local_id).in_tenant(child.id()));
    let boss =
        super::usable::kit::admin_login_in(&app, "parent", "boss@people.example", PASSWORD).await;
    let role =
        json!({"name": "care", "permissions": ["notes.read", "notes.write", "files.upload"]});
    let role = made(&app, "/auth/roles", &boss, "parent", role).await["id"].clone();
    let path = format!("/auth/users/{agent_id}/roles");
    let body = Some(json!({"role_ids": [role]}));
    let (status, body) = call(&app, Method::PUT, &path, &boss, "parent", body).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = json!({"child_tenant_id": child.id().as_uuid(), "role_id": role, "reason": "Care"});
    made(&app, "/auth/delegations", &boss, "parent", body).await;

    let agent = login(&app, "parent", "agent").await;
    made(&app, "/notes", &agent, "child", json!({"title": "Visit", "body": "Text."})).await;
    made(&app, "/notes", "local", "child", json!({"title": "Local", "body": "Text."})).await;
    let (status, body) = super::file_upload::upload_in(
        &app,
        Some("child"),
        &agent,
        "visit.txt",
        "text/plain",
        b"from the visit",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    Visit { app, child, agent_id, agent, local_id }
}

impl Visit {
    /// Khách cha xoá tài khoản của nhân sự. `by`: quản trị viên chưa đăng nhập lần nào (phiên cũ hết hạn khi đồng hồ đã qua hai ngày).
    async fn delete_account(&self, by: &str) {
        let email = format!("{by}@people.example");
        let by = super::usable::kit::admin_login_in(&self.app, "parent", &email, PASSWORD).await;
        let path = format!("/auth/users/{}", self.agent_id);
        let (status, body) = call(&self.app, Method::DELETE, &path, &by, "parent", None).await;
        assert!(status.is_success(), "{status:?} {body}");
    }

    /// Số ghi chú, số file của nhân sự đó ở khách con.
    async fn left(&self) -> [i64; 2] {
        [
            rows(&self.child, "notes_note", "owner_id", self.agent_id).await,
            rows(&self.child, "files_file", "owner_id", self.agent_id).await,
        ]
    }

    /// Những người mà event xoá tài khoản đã ghi ở khách con, mỗi event một lần.
    async fn told(&self) -> Vec<String> {
        let of_child = "SELECT subject FROM auth_events WHERE name = 'auth.user_deleted' AND tenant_id = :tenant";
        let read = self.child.db().read_latest();
        let found: Vec<(String,)> = read.sql(of_child).all().await.unwrap();
        found.into_iter().map(|(subject,)| subject).collect()
    }
}

/// Người đó còn để lại đồng ý, yêu cầu xoá, hạn chế ở module `privacy`.
async fn visitor_leaves_everything(apart: bool) {
    TestDatabase::run(async |test| {
        let visit = visit(test, apart).await;
        let (app, child, agent_id, agent) =
            (&visit.app, &visit.child, visit.agent_id, visit.agent.as_str());
        let purpose = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
        let purpose = made(app, "/privacy/purposes", "dpo", "child", purpose).await["id"].clone();
        let path = format!("/privacy/me/consents/{}", purpose.as_str().unwrap());
        let yes = Some(json!({"granted": true, "notice_version": 1}));
        let (status, body) = call(app, Method::PUT, &path, agent, "child", yes).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for kind in ["delete", "restrict"] {
            let body = json!({"kind": kind, "details": "Please."});
            made(app, "/privacy/me/requests", agent, "child", body).await;
        }
        // Người vào từ khách khác xem được dữ liệu của mình ở khách này, dù tài khoản không ở đây.
        let export = app.modules().personal_data().export(child, agent_id).await.unwrap();
        assert_eq!((&export["auth"], export["notes"].as_array().unwrap().len()), (&Value::Null, 1));

        let left = async || {
            let [notes, files] = visit.left().await;
            [notes, files, rows(child, "privacy_consent_state", "user_id", agent_id).await]
        };
        hours(app, 48).await;
        assert_eq!(left().await, [1, 1, 1], "tài khoản gốc còn");
        assert_eq!(requests(app, agent_id).await["delete"].0, "received");

        visit.delete_account("second").await;
        hours(app, 48).await;
        assert_eq!(left().await, [0, 0, 0], "mọi module của khách con đã dọn");
        assert_eq!(rows(child, "notes_note", "owner_id", visit.local_id).await, 1);
        let closed = requests(app, agent_id).await;
        let (status, evidence) = &closed["delete"];
        assert_eq!(status, "completed");
        // Audit log giữ ai làm gì lúc nào: phần còn lại nêu đúng nó, và hạn chế giữ hiệu lực với nó.
        let remaining = evidence["remaining"].as_object().unwrap();
        assert_eq!(remaining.keys().collect::<Vec<_>>(), ["audit"], "{evidence}");
        assert!(evidence["event_id"].is_string() && evidence["checked_at"].is_string());
        assert_eq!(closed["restrict"].0, "completed");
        // Lượt quét những ngày sau không báo lại.
        let before = visit.told().await;
        hours(app, 72).await;
        assert_eq!(visit.told().await, before);
    })
    .await
    .unwrap();
}

/// Người đó chỉ để lại ghi chú và file, không dòng nào ở `privacy`: lượt quét vẫn tìm ra, vì các module kia nêu họ.
async fn visitor_leaves_nothing_in_privacy(apart: bool) {
    TestDatabase::run(async |test| {
        let visit = visit(test, apart).await;
        for (table, column) in [
            ("privacy_consent", "user_id"),
            ("privacy_consent_state", "user_id"),
            ("privacy_request", "user_id"),
            ("privacy_subject", "subject_id"),
        ] {
            assert_eq!(rows(&visit.child, table, column, visit.agent_id).await, 0, "{table}");
        }
        hours(&visit.app, 48).await;
        assert_eq!((visit.left().await, visit.told().await), ([1, 1], vec![]), "tài khoản gốc còn");
        visit.delete_account("second").await;
        hours(&visit.app, 48).await;
        assert_eq!(visit.left().await, [0, 0]);
        assert_eq!(rows(&visit.child, "notes_note", "owner_id", visit.local_id).await, 1);
        hours(&visit.app, 72).await;
        let once = [format!("auth.user:{}", visit.agent_id)];
        assert_eq!(visit.told().await, once, "những đêm sau không báo lại");
        let listed = visit.app.people_with_data(&visit.child).await.unwrap();
        assert!(!listed.contains(&visit.agent_id) && listed.contains(&visit.local_id));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_chi_de_lai_ghi_chu_va_file() {
    visitor_leaves_nothing_in_privacy(false).await;
}

#[tokio::test]
async fn nguoi_chi_de_lai_ghi_chu_va_file_o_database_rieng() {
    visitor_leaves_nothing_in_privacy(true).await;
}

#[tokio::test]
async fn nguoi_khach_cha_de_lai_ghi_chu_va_file() {
    visitor_leaves_everything(false).await;
}

#[tokio::test]
async fn nguoi_khach_cha_de_lai_ghi_chu_va_file_o_database_rieng() {
    visitor_leaves_everything(true).await;
}

/// ID người nhận của một chia sẻ do người chia gõ vào, có thể là ID của bất kỳ thứ gì: lượt quét không coi nó là một người đã mất tài khoản.
#[tokio::test]
async fn id_nguoi_nhan_chia_se_khong_phai_nguoi_da_mat() {
    TestDatabase::run(async |test| {
        // Token `ada`; tài khoản thật của người đó gắn vào ở dưới.
        let app = build(builder(test).user("ada", 0xada, &[])).await;
        let tenant = app.default_tenant();
        let slug = tenant.slug().to_owned();
        let ada = person(&app, &tenant, "ada", false).await;
        app.users().set("ada", Principal::with_all_permissions(ada).in_tenant(tenant.id()));
        let mine = made(&app, "/notes", "ada", &slug, json!({"title": "Mine"})).await;
        let other = made(&app, "/notes", "ada", &slug, json!({"title": "Other"})).await;
        let share = json!({
            "object_kind": "notes.note", "object_id": mine["id"], "relation": "viewer",
            "subject_kind": "user", "subject_id": other["id"],
        });
        made(&app, "/kernel/shares", "ada", &slug, share).await;
        hours(&app, 72).await;
        let read = tenant.db().read_latest();
        let told = "SELECT subject FROM auth_events WHERE name = 'auth.user_deleted' AND tenant_id = :tenant";
        let told: Vec<(String,)> = read.sql(told).all().await.unwrap();
        assert!(told.is_empty(), "{told:?}");
        assert_eq!(rows(&tenant, "notes_note", "owner_id", ada).await, 2);
    })
    .await
    .unwrap();
}

/// Bản sao đọc còn trễ lúc yêu cầu xoá được đóng: bằng chứng đếm theo bản vừa commit, không nêu dữ liệu đã xoá.
#[tokio::test]
async fn bang_chung_khong_dem_theo_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let app = build(builder(test)).await;
        let tenant = app.default_tenant();
        let slug = tenant.slug().to_owned();
        let ada = person(&app, &tenant, "ada", true).await;
        person(&app, &tenant, "boss", true).await;
        let sign_in = super::usable::kit::admin_login_in;
        let token = sign_in(&app, &slug, "ada@people.example", PASSWORD).await;
        let boss = sign_in(&app, &slug, "boss@people.example", PASSWORD).await;
        made(&app, "/notes", &token, &slug, json!({"title": "Mine", "body": "Text."})).await;
        made(&app, "/privacy/me/requests", &token, &slug, json!({"kind": "delete"})).await;
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        test.freeze_reads(app.database()).await.unwrap();
        let path = format!("/auth/users/{ada}");
        let (status, body) = call(&app, Method::DELETE, &path, &boss, &slug, None).await;
        assert!(status.is_success(), "{status:?} {body}");
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        assert_eq!(rows(&tenant, "notes_note", "owner_id", ada).await, 0);
        let select = Query::select()
            .column(Alias::new("evidence"))
            .from(Alias::new("privacy_request"))
            .and_where(Expr::col(Alias::new("user_id")).eq(ada))
            .to_owned();
        let row = tenant.database().write().query_one(&select).await.unwrap().unwrap();
        let evidence: String = row.try_get("", "evidence").unwrap();
        let evidence: Value = serde_json::from_str(&evidence).unwrap();
        let remaining = evidence["account_deleted"]["remaining"].as_object();
        let remaining: Vec<&String> = remaining.expect("đã đóng").keys().collect();
        assert_eq!(remaining, ["audit"], "{evidence}");
    })
    .await
    .unwrap();
}

/// Request đồng ý đã qua bước xác thực, chờ khoá trong lúc tài khoản bị khoá hết cửa vào: không ghi được gì.
#[tokio::test]
async fn dong_y_bang_phien_vua_bi_cat() {
    TestDatabase::run(async |test| {
        let app = build(builder(test).user("dpo", 0xd90, &["privacy.purposes.manage"])).await;
        let tenant = app.default_tenant();
        let slug = tenant.slug().to_owned();
        let ada = person(&app, &tenant, "ada", false).await;
        let token = login(&app, &slug, "ada").await;
        let purpose = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
        let purpose = made(&app, "/privacy/purposes", "dpo", &slug, purpose).await["id"].clone();
        let path = format!("/privacy/me/consents/{}", purpose.as_str().unwrap());
        let yes = || Some(json!({"granted": true, "notice_version": 1}));

        // Như `UserService::lock_out_in`: cắt phiên rồi gọi `privacy`, cùng một transaction.
        let write = tenant.db().begin_write().await.unwrap();
        write
            .sql("UPDATE auth_refresh_token SET revoked_at = :at WHERE tenant_id = :tenant AND user_id = :user")
            .bind("at", Timestamp::now())
            .bind("user", ada)
            .execute()
            .await
            .unwrap();
        let lock_out = app.api::<dyn AccountLockOut>().unwrap();
        lock_out.locked_out(&write, &tenant, ada).await.unwrap();
        let (answer, ()) = tokio::join!(call(&app, Method::PUT, &path, &token, &slug, yes()), async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            write.commit().await.unwrap();
        });
        assert_eq!(answer.0, StatusCode::UNAUTHORIZED, "{}", answer.1);
        assert_eq!(answer.1["code"], "auth.session_ended");
        assert_eq!(rows(&tenant, "privacy_consent", "user_id", ada).await, 0);
        assert_eq!(rows(&tenant, "privacy_consent_state", "user_id", ada).await, 0);

        // Đăng nhập lại (phiên mới) thì ghi được.
        let token = login(&app, &slug, "ada").await;
        let (status, body) = call(&app, Method::PUT, &path, &token, &slug, yes()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// Dấu mà lần xoá tài khoản `user` ở `tenant` để lại.
pub(super) async fn deleted_account(tenant: &TenantContext, user: Uuid) {
    let id = tenant.id().as_uuid();
    let write = tenant.database().write();
    // Dấu cũ có thể còn dòng (đã hết giá trị): lần xoá mới thay nó.
    let old = Query::delete()
        .from_table(Alias::new("auth_deleted_account"))
        .and_where(Expr::col(Alias::new("user_id")).eq(user))
        .to_owned();
    write.execute(&old).await.unwrap();
    let insert = Query::insert()
        .into_table(Alias::new("auth_deleted_account"))
        .columns(
            ["tenant_id", "user_id", "staff", "last_account", "account_deleted_at"].map(Alias::new),
        )
        .values_panic([id.into(), user.into(), true.into(), true.into(), Timestamp::now().into()])
        .to_owned();
    write.execute(&insert).await.unwrap();
}

/// Lượt dời đang chạy thì chưa biết ai còn tài khoản; job của nó đã bỏ cuộc thì không dòng nào di chuyển nữa, và nơi khách đang đặt vẫn nói
/// đúng ai còn: người còn sống không bị dọn, người đã mất thì được dọn. Chạy tiếp lượt dời thì lại chờ.
#[tokio::test]
async fn luot_doi_da_bo_cuoc_khong_giu_viec_don() {
    TestDatabase::run(async |test| {
        let app =
            build(builder(test).tenant_dedicated("far").tenant_dedicated("other").principal_in(
                "far",
                "dpo",
                all(0xd90),
            ))
            .await;
        app.skip_move_wait().await.unwrap();
        let far = app.tenant("far").await.unwrap();
        let alive = person(&app, &far, "alive", false).await;
        let nobody = Uuid::now_v7();
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let tenant = app.default_tenant();
        deleted_account(&tenant, nobody).await;
        let ask = async || presence.gone(&tenant, &[alive, nobody]).await;
        assert_eq!(ask().await.unwrap(), [nobody]);

        let moves = app.api::<TenantMoves>().unwrap();
        let started = moves.start(Actor::system(), "far", "main", false, false).await.unwrap();
        let moving = ask().await.unwrap_err();
        assert_eq!(moving.code(), "kernel.tenants_moving", "{moving}");
        let give_up = |gave_up: bool| {
            Query::update()
                .table(Alias::new("kernel_tenant_moves"))
                .value(Alias::new("gave_up"), gave_up)
                .value(Alias::new("updated_at"), Timestamp::now())
                .and_where(Expr::col(Alias::new("id")).eq(started.id))
                .to_owned()
        };
        app.database().write().execute(&give_up(true)).await.unwrap();
        assert_eq!(ask().await.unwrap(), [nobody], "còn ở nơi cũ");
        // Chép xong rồi mới bỏ cuộc: hai nơi cùng có dòng, sổ khách nói nơi nào đúng.
        moves.step(started.id, "test").await.unwrap();
        assert_eq!(ask().await.unwrap_err().code(), "kernel.tenants_moving", "đã chạy tiếp");
        app.database().write().execute(&give_up(true)).await.unwrap();
        assert_eq!(ask().await.unwrap(), [nobody]);
        let done = moves.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(ask().await.unwrap(), [nobody], "đã sang nơi mới");
    })
    .await
    .unwrap();
}
