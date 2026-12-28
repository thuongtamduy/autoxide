//! Ai đã xoá tài khoản và không còn tài khoản ở khách nào, hỏi trên bản cài nhiều database (`auth` + `privacy` thật): khách dời database giữa lúc hỏi, bản sao để
//! lại ở nơi cũ, tiến trình chạy nhầm chế độ một khách, placement không có khách nào mà không mở được. Người còn sống không bao giờ bị dọn;
//! người đã mất thì được dọn. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::{
    ConsentChannel, Subject as Person, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges, TenantMoves};
use autoxide_privacy::api::Subjects;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

fn base(test: &TestDatabase) -> TestAppBuilder<'_> {
    let dir = std::env::temp_dir().join(format!("autoxide-installation-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
}
fn real(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_privacy::module())
}
fn all() -> Principal {
    Principal::with_all_permissions(Uuid::from_u128(0xd90))
}

async fn fresh(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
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
async fn person(app: &TestApp, tenant: &TenantContext, name: &str) -> Uuid {
    let account = NewAccount::new(format!("{name}@people.example"), name.to_owned())
        .password(Some(PASSWORD.to_owned()));
    app.api::<dyn Accounts>().unwrap().create(tenant, account).await.unwrap().id
}
async fn drain(app: &TestApp) {
    for _ in 0..200 {
        if app.run_jobs().await.unwrap() == 0 && app.deliver_events().await.unwrap() == 0 {
            return;
        }
    }
}
async fn days(app: &TestApp, days: i64) {
    for _ in 0..days * 4 {
        app.clock().advance(Duration::from_hours(6));
        drain(app).await;
    }
}
async fn purpose(app: &TestApp, tenant: &str) {
    let body = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
    let (status, body) =
        call(app, Method::POST, "/privacy/purposes", "dpo", tenant, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
fn ask(user: Uuid) -> Value {
    json!({"user_id": user, "kind": "access", "channel": "paper", "details": "By letter."})
}
/// Đồng ý kèm giấy tờ, ngày sinh (qua module khác), rồi yêu cầu qua nhân sự.
async fn fill(app: &TestApp, tenant: &TenantContext, user: Uuid) {
    let who = Person::User(user);
    app.api::<dyn Subjects>()
        .unwrap()
        .record_birth_date(tenant, &who, Date::new(1990, 2, 3).unwrap())
        .await
        .unwrap();
    let grant = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form 12");
    app.api::<dyn SubjectConsents>()
        .unwrap()
        .record_subject_consent(tenant, &who, grant)
        .await
        .unwrap();
    let (status, body) =
        call(app, Method::POST, "/privacy/requests", "dpo", tenant.slug(), Some(ask(user))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
async fn n(db: &Database, table: &str, column: &str, user: Uuid, extra: &str) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new(column)).eq(user))
        .and_where(Expr::cust(extra.to_owned()))
        .to_owned();
    db.write().query_one(&select).await.unwrap().unwrap().try_get("", "n").unwrap()
}
/// (trạng thái, yêu cầu còn chữ, dòng chủ thể, giấy tờ không hạn)
async fn kept(tenant: &TenantContext, user: Uuid) -> [i64; 4] {
    let db = tenant.database();
    [
        n(db, "privacy_consent_state", "user_id", user, "1=1").await,
        n(db, "privacy_request", "user_id", user, "details <> ''").await,
        n(db, "privacy_subject", "subject_id", user, "1=1").await,
        n(db, "privacy_consent", "user_id", user, "evidence IS NOT NULL AND proof_until IS NULL")
            .await,
    ]
}
const FULL: [i64; 4] = [1, 1, 1, 1];
const GONE: [i64; 4] = [0; 4];
/// Tài khoản bị xoá, có dấu, mà không event nào tới ai: phần còn lại là việc của lượt quét.
async fn deleted(tenant: &TenantContext, user: Uuid) {
    vanish(tenant, user).await;
    super::privacy_deletion::deleted_account(tenant, user).await;
}
/// Dòng tài khoản biến mất, không có dấu nào của một lần xoá: như database khôi phục từ bản cũ.
async fn vanish(tenant: &TenantContext, user: Uuid) {
    let delete = Query::delete()
        .from_table(Alias::new("auth_user"))
        .and_where(Expr::col(Alias::new("id")).eq(user))
        .to_owned();
    assert_eq!(tenant.database().write().execute(&delete).await.unwrap().rows_affected(), 1);
}
async fn status(app: &TestApp, tenant: &TenantContext, status: &str) {
    let mut change = TenantChanges::default();
    change.status = Some(status.to_owned());
    app.api::<TenantAdmin>()
        .unwrap()
        .update(Actor::system(), tenant.id().as_uuid(), change, None)
        .await
        .unwrap();
}
/// Khách cha rời `zz` về `main` đúng giữa hai câu hỏi của một lần `gone`: `main` đã hỏi xong (chưa có), `mm` bận, `zz` hỏi sau khi nguồn đã dọn.
#[tokio::test]
async fn doi_khach_giua_luc_hoi() {
    TestDatabase::run(async |test| {
        let app = real(
            base(test)
                .setting("AUTOXIDE_DATABASE_WAIT_SECONDS", "60")
                .setting("AUTOXIDE_WORKER_PLACEMENTS", "main")
                // Có khách ở `mm`, tạo trước `zz`: được hỏi giữa `main` và `zz`.
                .tenant_dedicated("mm")
                .tenant_dedicated("zz")
                .child_tenant("child", "zz", false)
                .principal_in("child", "dpo", all()),
        )
        .build()
        .await
        .unwrap();
        app.skip_move_wait().await.unwrap();
        let (parent, child) = (fresh(&app, "zz").await, fresh(&app, "child").await);
        purpose(&app, "child").await;
        let agent = person(&app, &parent, "agent").await;
        fill(&app, &child, agent).await;
        drain(&app).await;
        // Có dấu đã xoá mà vẫn còn tài khoản (database của khách cha khôi phục từ bản cũ): chỉ câu trả lời "còn ở đâu không" giữ được dữ liệu của họ.
        // Ghi sau mọi job đang chờ: job nào hỏi xong trước lượt dời thì đã bỏ dấu này.
        super::privacy_deletion::deleted_account(&parent, agent).await;
        app.clock().advance(Duration::from_hours(25));
        let id = app
            .api::<TenantAdmin>()
            .unwrap()
            .placements()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.name == "mm")
            .unwrap()
            .id;
        let mm = app
            .registry()
            .placement_database(autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(id))
            .await
            .unwrap();
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(mm.begin_snapshot().await.unwrap());
        }
        let moves = app.api::<TenantMoves>().unwrap();
        let sweep = async {
            for _ in 0..6 {
                app.clock().advance(Duration::from_hours(4));
                drain(&app).await;
                if kept(&child, agent).await != FULL {
                    break;
                }
            }
        };
        let relocate = async {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let started = moves.start(Actor::system(), "zz", "main", false, false).await.unwrap();
            let done = moves.run(started.id, "test").await.unwrap();
            assert_eq!(done.state, "done");
            drop(held);
        };
        let presence = app.api::<dyn AccountPresence>().unwrap();
        let ask_now = async {
            let agents = [agent];
            presence.gone(&child, &agents).await
        };
        let ((), (), asked) = tokio::join!(sweep, relocate, ask_now);
        let moving = asked.unwrap_err();
        assert_eq!(moving.code(), "kernel.tenants_moving");
        // Bên hoãn việc đọc được lúc bắt đầu, để báo khi chờ quá lâu.
        let since = moving.params().find(|(name, _)| *name == "since").unwrap().1;
        assert!(since.parse::<autoxide_kernel::time::Timestamp>().is_ok(), "{since}");
        let parent = fresh(&app, "zz").await;
        assert_eq!(
            n(parent.database(), "auth_user", "id", agent, "1=1").await,
            1,
            "tài khoản còn nguyên ở khách cha"
        );
        assert_eq!(kept(&child, agent).await, FULL, "người còn tài khoản bị dọn");
        // Dời xong: hỏi được, và job đã hoãn không tính là hỏng.
        assert!(presence.gone(&child, &[agent]).await.unwrap().is_empty());
        // Hỏi được thì thấy họ còn tài khoản, nên dấu cũ hết giá trị: tài khoản mất mà không ai xin xoá thì không dọn.
        vanish(&parent, agent).await;
        days(&app, 2).await;
        assert_eq!(kept(&child, agent).await, FULL);
        super::privacy_deletion::deleted_account(&parent, agent).await;
        days(&app, 2).await;
        assert_eq!(kept(&child, agent).await, GONE);
    })
    .await
    .unwrap();
}

/// Bản sao `keep_source` ở placement cũ: người đã xoá tài khoản vẫn được coi là còn.
#[tokio::test]
async fn ban_sao_giu_lai_sau_khi_doi() {
    TestDatabase::run(async |test| {
        let app = real(
            base(test).tenant_dedicated("zz").child_tenant("child", "zz", false).principal_in(
                "child",
                "dpo",
                all(),
            ),
        )
        .build()
        .await
        .unwrap();
        app.skip_move_wait().await.unwrap();
        let (parent, child) = (fresh(&app, "zz").await, fresh(&app, "child").await);
        purpose(&app, "child").await;
        let agent = person(&app, &parent, "agent").await;
        fill(&app, &child, agent).await;
        drain(&app).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let started = moves.start(Actor::system(), "zz", "main", true, false).await.unwrap();
        assert_eq!(moves.run(started.id, "test").await.unwrap().state, "done");
        let parent = fresh(&app, "zz").await;
        days(&app, 2).await;
        assert_eq!(kept(&child, agent).await, FULL);
        deleted(&parent, agent).await;
        days(&app, 4).await;
        assert_eq!(kept(&child, agent).await, GONE, "tài khoản đã xoá ở mọi khách đang phục vụ");
    })
    .await
    .unwrap();
}

/// Bản cài nhiều khách mà tiến trình chạy ở chế độ một khách (quên `AUTOXIDE_TENANCY_MODE=multi`).
#[tokio::test]
async fn che_do_mot_khach_tren_ban_cai_nhieu_khach() {
    TestDatabase::run(async |test| {
        let key = "a-configured-secret-that-is-long-enough-0123";
        let app = real(
            base(test)
                .setting("AUTOXIDE_SECRET_KEY", key)
                .tenant_dedicated("far")
                .principal("dpo", all()),
        )
        .build()
        .await
        .unwrap();
        let far = fresh(&app, "far").await;
        let t = app.default_tenant();
        purpose(&app, t.slug()).await;
        let who = person(&app, &far, "who").await;
        fill(&app, &t, who).await;
        days(&app, 2).await;
        assert_eq!(kept(&t, who).await, FULL, "nhiều khách");
        let single = real(base(test).setting("AUTOXIDE_SECRET_KEY", key).principal("dpo", all()))
            .build()
            .await
            .unwrap();
        let presence = single.api::<dyn AccountPresence>().unwrap();
        assert!(presence.gone(&single.default_tenant(), &[who]).await.unwrap().is_empty());
        days(&single, 2).await;
        assert_eq!(n(far.database(), "auth_user", "id", who, "1=1").await, 1);
        assert_eq!(kept(&t, who).await, FULL, "người còn tài khoản ở khách khác bị dọn");
    })
    .await
    .unwrap();
}

/// Một placement vừa thêm, chưa `migrate up` (không khách nào ở đó): việc dọn ở mọi khách khác.
#[tokio::test]
async fn placement_moi_them_chua_migrate() {
    TestDatabase::run(async |test| {
        let app = real(base(test).tenant("shop").principal_in("shop", "dpo", all()))
            .build()
            .await
            .unwrap();
        let shop = fresh(&app, "shop").await;
        purpose(&app, "shop").await;
        let ada = person(&app, &shop, "ada").await;
        fill(&app, &shop, ada).await;
        drain(&app).await;
        let placements = autoxide_host::tenancy::placements(app.modules(), app.registry()).unwrap();
        let url = test.extra_database().await.unwrap();
        placements
            .add(autoxide_host::tenancy::NewPlacement::new(
                "fresh",
                autoxide_kernel::unstable::tenancy::PlacementKind::Dedicated,
                url.parse().unwrap(),
            ))
            .await
            .unwrap();
        deleted(&shop, ada).await;
        for _ in 0..16 {
            app.clock().advance(Duration::from_hours(6));
            drain(&app).await;
        }
        assert_eq!(
            kept(&shop, ada).await,
            GONE,
            "bốn đêm, placement chưa migrate không có khách nào"
        );
    })
    .await
    .unwrap();
}

/// Khách có database riêng đã xoá hẳn, người vận hành gỡ database đó: không lệnh nào gỡ được dòng placement.
#[tokio::test]
async fn database_cua_khach_da_xoa_han() {
    TestDatabase::run(async |test| {
        let app = real(base(test).tenant("shop").tenant_dedicated("old").principal_in(
            "shop",
            "dpo",
            all(),
        ))
        .build()
        .await
        .unwrap();
        let (shop, old) = (fresh(&app, "shop").await, fresh(&app, "old").await);
        purpose(&app, "shop").await;
        let ada = person(&app, &shop, "ada").await;
        fill(&app, &shop, ada).await;
        drain(&app).await;
        status(&app, &old, "suspended").await;
        app.api::<TenantAdmin>().unwrap().erase(Actor::system(), "old", "Bye.").await.unwrap();
        // Database không còn: URL trỏ tới chỗ không mở được (test không xoá database thật).
        let broken = Query::update()
            .table(Alias::new("kernel_placements"))
            .value(Alias::new("url_sealed"), "sealed:v1:none:gone")
            .and_where(Expr::col(Alias::new("name")).eq("old"))
            .to_owned();
        app.registry().control().write().execute(&broken).await.unwrap();
        autoxide_host::tenancy::close_placements(app.registry()).await;
        deleted(&shop, ada).await;
        for _ in 0..16 {
            app.clock().advance(Duration::from_hours(6));
            drain(&app).await;
        }
        assert_eq!(kept(&shop, ada).await, GONE, "bốn đêm");
    })
    .await
    .unwrap();
}

/// Database chính khôi phục từ bản sao lưu cũ hơn: tài khoản tạo sau bản đó không còn, không ai xoá nó. Dữ liệu ở khách có database riêng giữ
/// nguyên; người thật sự đã xoá tài khoản thì được dọn.
#[tokio::test]
async fn khoi_phuc_ban_cu_khong_phai_la_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app =
            real(base(test).tenant("home").child_tenant("child", "home", false).principal_in(
                "child",
                "dpo",
                all(),
            ))
            .build()
            .await
            .unwrap();
        let (home, child) = (fresh(&app, "home").await, fresh(&app, "child").await);
        purpose(&app, "child").await;
        let mut people = Vec::new();
        for name in ["lost", "left", "local"] {
            let at = if name == "local" { &child } else { &home };
            let id = person(&app, at, name).await;
            fill(&app, &child, id).await;
            people.push(id);
        }
        drain(&app).await;
        vanish(&home, people[0]).await;
        deleted(&home, people[1]).await;
        vanish(&child, people[2]).await;
        days(&app, 3).await;
        assert_eq!(kept(&child, people[0]).await, FULL, "tài khoản không còn, không ai xoá");
        assert_eq!(kept(&child, people[1]).await, GONE, "đã xoá tài khoản");
        assert_eq!(kept(&child, people[2]).await, FULL, "tài khoản của chính khách này");
    })
    .await
    .unwrap();
}
