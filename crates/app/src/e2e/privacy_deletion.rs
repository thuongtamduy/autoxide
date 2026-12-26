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

/// Nhân sự khách cha làm việc ở khách con (`apart`: ở database riêng) bằng uỷ quyền: ghi chú, file, đồng ý, yêu cầu xoá, hạn chế.
async fn visitor_leaves_everything(apart: bool) {
    TestDatabase::run(async |test| {
        let app = build(
            builder(test)
                .tenant("parent")
                .child_tenant("child", "parent", apart)
                .principal_in("child", "dpo", all(0xd90))
                .principal_in("child", "local", all(0x10c)),
        )
        .await;
        let parent = app.tenant("parent").await.unwrap();
        let child = app.tenant("child").await.unwrap();
        person(&app, &parent, "boss", true).await;
        person(&app, &parent, "second", true).await;
        let agent_id = person(&app, &parent, "agent", false).await;
        let boss =
            super::usable::kit::admin_login_in(&app, "parent", "boss@people.example", PASSWORD)
                .await;
        let role = json!({"name": "care", "permissions": ["notes.read", "notes.write", "files.upload"]});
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
        let purpose = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
        let purpose = made(&app, "/privacy/purposes", "dpo", "child", purpose).await["id"].clone();
        let path = format!("/privacy/me/consents/{}", purpose.as_str().unwrap());
        let yes = Some(json!({"granted": true, "notice_version": 1}));
        let (status, body) = call(&app, Method::PUT, &path, &agent, "child", yes).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for kind in ["delete", "restrict"] {
            let body = json!({"kind": kind, "details": "Please."});
            made(&app, "/privacy/me/requests", &agent, "child", body).await;
        }
        // Người vào từ khách khác xem được dữ liệu của mình ở khách này, dù tài khoản không ở đây.
        let export = app.modules().personal_data().export(&child, agent_id).await.unwrap();
        assert_eq!((&export["auth"], export["notes"].as_array().unwrap().len()), (&Value::Null, 1));

        let left = async || {
            [
                rows(&child, "notes_note", "owner_id", agent_id).await,
                rows(&child, "files_file", "owner_id", agent_id).await,
                rows(&child, "privacy_consent_state", "user_id", agent_id).await,
            ]
        };
        hours(&app, 48).await;
        assert_eq!(left().await, [1, 1, 1], "tài khoản gốc còn");
        assert_eq!(requests(&app, agent_id).await["delete"].0, "received");

        // Hai ngày trôi qua: phiên của `boss` hết hạn.
        let boss =
            super::usable::kit::admin_login_in(&app, "parent", "second@people.example", PASSWORD)
                .await;
        let path = format!("/auth/users/{agent_id}");
        let (status, body) = call(&app, Method::DELETE, &path, &boss, "parent", None).await;
        assert!(status.is_success(), "{status:?} {body}");
        hours(&app, 48).await;
        assert_eq!(left().await, [0, 0, 0], "mọi module của khách con đã dọn");
        assert_eq!(rows(&child, "notes_note", "owner_id", Uuid::from_u128(0x10c)).await, 1);
        let closed = requests(&app, agent_id).await;
        let (status, evidence) = &closed["delete"];
        assert_eq!(status, "completed");
        // Audit log giữ ai làm gì lúc nào: phần còn lại nêu đúng nó, và hạn chế giữ hiệu lực với nó.
        let remaining = evidence["remaining"].as_object().unwrap();
        assert_eq!(remaining.keys().collect::<Vec<_>>(), ["audit"], "{evidence}");
        assert!(evidence["event_id"].is_string() && evidence["checked_at"].is_string());
        assert_eq!(closed["restrict"].0, "completed");
        // Lượt quét những ngày sau không báo lại.
        let count = "SELECT id FROM auth_events WHERE name = 'auth.user_deleted'";
        let told = async || {
            let read = autoxide_testkit::all_tenants(child.database());
            let found: Vec<(Uuid,)> = read.read().sql(count).all().await.unwrap();
            found.len()
        };
        let before = told().await;
        hours(&app, 72).await;
        assert_eq!(told().await, before);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_khach_cha_de_lai_ghi_chu_va_file() {
    visitor_leaves_everything(false).await;
}

#[tokio::test]
async fn nguoi_khach_cha_de_lai_ghi_chu_va_file_o_database_rieng() {
    visitor_leaves_everything(true).await;
}

/// Bản sao đọc còn trễ lúc yêu cầu xoá được đóng: bằng chứng đếm theo bản vừa commit, không nêu dữ liệu đã xoá.
#[tokio::test]
async fn bang_chung_khong_dem_theo_ban_sao_tre() {
    TestDatabase::run(async |test| {
        // Không có lời nhắc nào gửi cho quản trị viên sắp bị xoá: nhật ký gửi thông báo cũng là phần được giữ lại.
        super::usable::kit::on_a_friday(test);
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
