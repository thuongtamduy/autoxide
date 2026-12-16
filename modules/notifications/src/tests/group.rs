//! Gửi theo nhóm người giữ permission (`Recipient::Holders`, `POST /messages/group`, tool `send_group_notification`):
//! nhiều trang, chạy lại không trùng, trần số người (lúc xếp và lúc chạy), quyền người gọi (403 theo đơn vị / nhánh),
//! hai khách tách biệt, người tắt nhận / chưa đồng ý bị bỏ đúng, không có bên tra người giữ quyền thì lỗi rõ; nhóm
//! thành viên của đơn vị (`HolderGroup::members`, `members: true`) với cùng quyền, trần, cách ly khách. Người
//! giữ quyền là `FakeHolders` của testkit (luật thật do `auth` tự test) — cả SQLite và Postgres.

use super::*;
use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::access::{HolderKind, MemberQuery, PermissionHolders};
use autoxide_privacy::api::Consents;
use autoxide_testkit::FakeHolders;

use crate::api::HolderGroup;
use crate::entity::Message;
use crate::group::{GroupSend, member_key, send_id};
use crate::service::NotificationsService;

/// Permission người nhận giữ (phải có trong danh mục của máy chủ: lấy một permission của chính module).
const HELD: &str = "notifications.templates.manage";
const HELD_PERMISSION: autoxide_kernel::access::Permission = crate::permissions::TEMPLATES_MANAGE;

const WAITING: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    template(
        "shop.order_waiting",
        "Order {code} waits",
        "Order {code} waits.",
        "Order {code} waits",
    ),
);

const PROMO: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp],
    template("shop.group_news", "News", "News for you.", "News"),
)
.requires_consent("marketing.email");

/// Người dùng `10..10+count` (email `p<n>@example.com`), cộng alice (2) và admin (1).
fn people(count: u128) -> Arc<People> {
    let mut map = HashMap::from([
        (Uuid::from_u128(1), user(1, "admin@example.com")),
        (Uuid::from_u128(2), user(2, "alice@example.com")),
    ]);
    for n in 10..10 + count {
        map.insert(Uuid::from_u128(n), user(n, &format!("p{n}@example.com")));
    }
    Arc::new(People(map))
}

/// Sổ đồng ý giả: chỉ người trong danh sách đồng ý mục đích `marketing.email`.
struct OnlyThese(Vec<Uuid>);

#[autoxide_kernel::async_trait]
impl Consents for OnlyThese {
    async fn has_consent(
        &self,
        _tenant: &TenantContext,
        user_id: Uuid,
        _purpose: &str,
    ) -> Result<bool, Error> {
        Ok(self.0.contains(&user_id))
    }

    async fn is_restricted(
        &self,
        _tenant: &TenantContext,
        _user_id: Uuid,
        _purpose: &str,
    ) -> Result<bool, Error> {
        Ok(false)
    }
}

/// Cây gốc → A, B.
struct Units {
    root: OrgId,
    a: OrgId,
    b: OrgId,
}

struct Group {
    app: TestApp,
    notifier: Arc<dyn Notifier>,
    units: Units,
}

async fn group_app(
    test: &TestDatabase,
    people: Arc<People>,
    holders: Option<Arc<FakeHolders>>,
    max: &str,
) -> Group {
    let root = root_of(DEFAULT_TENANT);
    let units =
        Units { root, a: OrgId::from_uuid(Uuid::now_v7()), b: OrgId::from_uuid(Uuid::now_v7()) };
    let users: Arc<dyn Users> = people.clone();
    let admins: Arc<dyn TenantAdmins> = people;
    let mailer: Arc<dyn Mailer> = Arc::new(FakeMailer::new());
    let consents: Arc<dyn Consents> = Arc::new(OnlyThese(vec![Uuid::from_u128(10)]));
    let mut builder = TestApp::builder(test)
        .tenant("other")
        .setting("AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS", max)
        .user("admin", 1, ADMIN_PERMISSIONS)
        .user("alice", 2, &[])
        .member(
            "branch",
            3,
            units.a,
            &[("notifications.send", Scope::Tenant), ("notifications.send_group", Scope::Unit)],
        )
        .member(
            "boss",
            4,
            root,
            &[("notifications.send", Scope::Tenant), ("notifications.send_group", Scope::Tenant)],
        )
        .user("sender", 5, &["notifications.send"])
        .member("group_only", 6, root, &[("notifications.send_group", Scope::Tenant)])
        .provide::<dyn Users>(users)
        .provide::<dyn TenantAdmins>(admins)
        .provide::<dyn Mailer>(mailer)
        .provide::<dyn Consents>(consents);
    if let Some(holders) = holders {
        let provided: Arc<dyn PermissionHolders> = holders;
        builder = builder.provide::<dyn PermissionHolders>(provided);
    }
    let app = builder.module(crate::module()).build().await.unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, units.a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, units.b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    let notifier = app.api::<dyn Notifier>().unwrap();
    notifier.declare(WAITING).unwrap();
    notifier.declare(PROMO).unwrap();
    Group { app, notifier, units }
}

fn hold(
    holders: &FakeHolders,
    tenant: TenantId,
    unit: OrgId,
    users: impl IntoIterator<Item = u128>,
) {
    for n in users {
        holders.hold(tenant, &HELD_PERMISSION, unit, Uuid::from_u128(n), HolderKind::Person);
    }
}

fn to_group(kind: &NotificationKind, unit: OrgId, key: &str) -> Notification {
    Notification::new(
        kind.key(),
        Recipient::Holders(HolderGroup::new(HELD, unit.as_uuid())),
        json!({"code": "DH9"}),
        key,
    )
}

/// Chạy job tới khi hàng đợi hết việc tới hạn (một trang người nhận xếp cả trăm job gửi tin).
async fn drain(app: &TestApp) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    for _ in 0..50 {
        app.modules().worker(64).unwrap().blocked_delay(Duration::ZERO).run_once().await.unwrap();
        let open: Vec<(String,)> = all_tenants(app.database())
            .read_latest()
            .sql(
                "SELECT kind FROM notifications_jobs WHERE completed_at IS NULL AND run_at <= :now",
            )
            .bind("now", Timestamp::now())
            .all()
            .await
            .unwrap();
        if open.is_empty() {
            return;
        }
    }
    panic!("job queue never drained");
}

/// Các tin (kênh `channel`) của loại `kind` ở khách `tenant`.
async fn rows(tenant: &TenantContext, kind: &str, channel: Channel) -> Vec<Message> {
    tenant
        .db()
        .read_latest()
        .find::<Message>()
        .filter(Message::KIND.eq(kind.to_owned()))
        .filter(Message::CHANNEL.eq(channel.as_str().to_owned()))
        .all()
        .await
        .unwrap()
}

#[tokio::test]
async fn gui_nhom_nhieu_trang_chay_lai_khong_trung() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(120), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..130);
        // Tài khoản dịch vụ không bao giờ nhận.
        holders.hold(
            DEFAULT_TENANT,
            &HELD_PERMISSION,
            fx.units.a,
            Uuid::from_u128(2),
            HolderKind::Service,
        );
        let outcome = fx
            .notifier
            .notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "w-1"))
            .await
            .unwrap();
        assert!(outcome.message_ids.is_empty() && outcome.skipped.is_empty(), "{outcome:?}");
        // Gọi lại cùng khoá: không xếp lần gửi thứ hai.
        fx.notifier.notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "w-1")).await.unwrap();
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        let inbox = rows(&tenant, WAITING.key(), Channel::InApp).await;
        assert_eq!(inbox.len(), 120);
        let mut users: Vec<Uuid> = inbox.iter().filter_map(|row| row.user_id).collect();
        users.sort();
        users.dedup();
        assert_eq!(users.len(), 120, "mỗi người đúng một tin");
        assert!(!users.contains(&Uuid::from_u128(2)));
        assert!(inbox.iter().all(|row| row.status == "sent" && row.reason == "role"), "{inbox:?}");
        assert_eq!(rows(&tenant, WAITING.key(), Channel::Email).await.len(), 120);

        // Chạy lại một trang đã xong (job thử lại sau khi đã ghi): không thêm tin, không đổi tin cũ.
        let service = fx.app.api::<NotificationsService>().unwrap();
        let page = GroupSend {
            kind: WAITING.key().to_owned(),
            permission: HELD.to_owned(),
            members: false,
            unit: fx.units.a.as_uuid(),
            inherited: true,
            below: false,
            params: json!({"code": "DH9"}),
            link: None,
            locale: None,
            dedupe_key: "w-1".to_owned(),
            reason: crate::api::Reason::Role,
            after: None,
            reached: 0,
            send: send_id(WAITING.key(), "w-1", &HolderGroup::new(HELD, fx.units.a.as_uuid())),
            page: 0,
        };
        service.send_group_page(&tenant, &page).await.unwrap();
        service
            .send_group_page(
                &tenant,
                &GroupSend { after: Some(Uuid::from_u128(59)), reached: 50, page: 1, ..page },
            )
            .await
            .unwrap();
        drain(&fx.app).await;
        assert_eq!(rows(&tenant, WAITING.key(), Channel::InApp).await.len(), 120);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_so_nguoi_luc_xep_va_luc_chay() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(120), Some(holders.clone()), "60").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..71);
        let error = fx
            .notifier
            .notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "big"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "notifications.group_too_large");
        // REST báo cùng lỗi, chỉ kèm trần — không số người của nhóm (gồm người thừa kế ngoài phạm vi người gửi).
        let (status, body) = call(
            &fx.app,
            "POST",
            "/messages/group",
            "boss",
            Some(json!({"kind": WAITING.key(), "permission": HELD, "unit_id": fx.units.a.as_uuid(), "dedupe_key": "big"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["code"], "notifications.group_too_large", "{body}");
        assert!(body["detail"].as_str().unwrap().contains("more than 60 people"), "{body}");
        assert!(!body.to_string().contains("61 people"), "{body}");
        // Nhóm lớn lên sau lúc xếp hàng: job dừng ở trần.
        holders.forget(DEFAULT_TENANT, Uuid::from_u128(70));
        fx.notifier.notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "grow")).await.unwrap();
        hold(&holders, DEFAULT_TENANT, fx.units.a, 70..120);
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        assert_eq!(rows(&tenant, WAITING.key(), Channel::InApp).await.len(), 60);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_gui_nhom_theo_don_vi() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(5), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..13);
        hold(&holders, DEFAULT_TENANT, fx.units.b, 13..15);
        let body = |unit: OrgId, key: &str| {
            json!({"kind": WAITING.key(), "permission": HELD, "unit_id": unit.as_uuid(), "dedupe_key": key})
        };
        // Không có `send_group` hay không có `send`: 403, trước mọi tra cứu.
        for who in ["sender", "group_only", "alice"] {
            let (status, answer) = call(&fx.app, "POST", "/messages/group", who, Some(body(fx.units.a, "x"))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {answer}");
            // Tool MCP cần cả `send_group` và `send` (`also_requires`): thiếu một là không thấy, gọi thì bị từ chối.
            let client = fx.app.mcp(who).await.unwrap();
            let name = "notifications.send_group_notification";
            assert!(!client.list_all_tools().await.unwrap().iter().any(|tool| tool.name == name), "{who}");
            let refused = client.call_tool(autoxide_testkit::tool(name, body(fx.units.a, "x"))).await;
            assert!(
                refused.as_ref().is_err() || refused.as_ref().unwrap().is_error == Some(true),
                "{who}: {refused:?}"
            );
        }
        // Quyền ở A: gửi được tới A, không tới B, không kèm nhánh dưới.
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "branch", Some(body(fx.units.b, "b"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        let mut below = body(fx.units.a, "below");
        below["include_below"] = json!(true);
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "branch", Some(below.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "branch", Some(body(fx.units.a, "a"))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        // Chỉ trả số người, không ID nào.
        assert_eq!(answer["data"], json!({"queued": true}), "{answer}");
        assert!(!answer.to_string().contains(&Uuid::from_u128(10).to_string()));
        // Quyền ở gốc: được kèm nhánh dưới.
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(below)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        // Permission không có, loại máy chủ tự gửi, giá trị sai: 422.
        let mut wrong = body(fx.units.a, "w");
        wrong["permission"] = json!("orders.nope");
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["errors"][0]["field"], "permission", "{answer}");
        let mut automatic = body(fx.units.a, "auto");
        automatic["kind"] = json!("notifications.platform_notice");
        let (status, _) = call(&fx.app, "POST", "/messages/group", "boss", Some(automatic)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Tool MCP: cùng quyền, cùng kết quả.
        let client = fx.app.mcp("branch").await.unwrap();
        let refused = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                body(fx.units.b, "tb"),
            ))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert_eq!(refused.structured_content.unwrap()["code"], "org_out_of_scope");
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                body(fx.units.a, "ta"),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        let sent = sent.structured_content.unwrap();
        assert_eq!(sent["data"], json!({"queued": true}), "{sent}");
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        let inbox = rows(&tenant, WAITING.key(), Channel::InApp).await;
        // Khoá "a" tới 3 người ở A (tin gửi tay); không ai ở B nhận khoá "a".
        let a: Vec<&Message> = inbox.iter().filter(|row| row.dedupe_key.starts_with(&member_key(&send_id(WAITING.key(), "a", &HolderGroup::new(HELD, fx.units.a.as_uuid())), Uuid::nil())[..40])).collect();
        assert_eq!(a.len(), 3);
        assert!(a.iter().all(|row| row.reason == "manual"));
        assert!(!inbox.iter().any(|row| row.dedupe_key.starts_with(&member_key(&send_id(WAITING.key(), "b", &HolderGroup::new(HELD, fx.units.b.as_uuid())), Uuid::nil())[..40])));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_tach_biet() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(5), Some(holders.clone()), "1000").await;
        let other = fx.app.tenant("other").await.unwrap();
        // Cùng đơn vị, cùng permission: khách mặc định 10, 11; khách kia 12.
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..12);
        hold(&holders, other.id(), fx.units.a, 12..13);
        fx.notifier.notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "t")).await.unwrap();
        drain(&fx.app).await;
        let mine = rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await;
        let mut users: Vec<Uuid> = mine.iter().filter_map(|row| row.user_id).collect();
        users.sort();
        assert_eq!(users, vec![Uuid::from_u128(10), Uuid::from_u128(11)]);
        assert!(rows(&other, WAITING.key(), Channel::InApp).await.is_empty());
        fx.notifier.notify(other.id(), to_group(&WAITING, fx.units.a, "t")).await.unwrap();
        drain(&fx.app).await;
        let theirs = rows(&other, WAITING.key(), Channel::InApp).await;
        assert_eq!(
            theirs.iter().filter_map(|row| row.user_id).collect::<Vec<_>>(),
            vec![Uuid::from_u128(12)]
        );
        assert_eq!(rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_nhan_va_chua_dong_y_bi_bo() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(3), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, [2, 10, 11]);
        // alice tắt loại này ở hộp thư.
        let (status, answer) = call(
            &fx.app,
            "PUT",
            "/me/preferences",
            "alice",
            Some(json!({"items": [{"target": format!("kind:{}", WAITING.key()), "channel": "in_app", "enabled": false}]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        fx.notifier.notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "pref")).await.unwrap();
        // Chỉ người 10 đồng ý mục đích của PROMO.
        fx.notifier.notify(DEFAULT_TENANT, to_group(&PROMO, fx.units.a, "promo")).await.unwrap();
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        let state = |rows: &[Message], user: u128| {
            rows.iter()
                .find(|row| row.user_id == Some(Uuid::from_u128(user)))
                .map(|row| (row.status.clone(), row.skip_reason.clone()))
                .unwrap()
        };
        let waiting = rows(&tenant, WAITING.key(), Channel::InApp).await;
        assert_eq!(state(&waiting, 2), ("skipped".to_owned(), "preference_off".to_owned()));
        assert_eq!(state(&waiting, 10).0, "sent");
        let promo = rows(&tenant, PROMO.key(), Channel::InApp).await;
        assert_eq!(state(&promo, 10).0, "sent");
        assert_eq!(state(&promo, 11), ("skipped".to_owned(), "no_consent".to_owned()));
        assert_eq!(state(&promo, 2), ("skipped".to_owned(), "no_consent".to_owned()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_ben_tra_nguoi_giu_quyen_thi_bao_loi() {
    TestDatabase::run(async |test| {
        let fx = group_app(test, people(1), None, "1000").await;
        let error = fx
            .notifier
            .notify(DEFAULT_TENANT, to_group(&WAITING, fx.units.a, "none"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "notifications.group_unavailable");
        let (status, answer) = call(
            &fx.app,
            "POST",
            "/messages/group",
            "boss",
            Some(json!({"kind": WAITING.key(), "permission": HELD, "unit_id": fx.units.root.as_uuid(), "dedupe_key": "n"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["code"], "notifications.group_unavailable", "{answer}");
        // Bản tiếng Việt có sẵn.
        let answer = fx
            .app
            .request(Method::POST, "/api/v1/notifications/messages/group")
            .token("boss")
            .header("accept-language", "vi")
            .json(json!({"kind": WAITING.key(), "permission": HELD, "unit_id": fx.units.root.as_uuid(), "dedupe_key": "n"}))
            .send()
            .await
            .unwrap()
            .json();
        assert!(answer["detail"].as_str().unwrap().contains("Gửi tới mọi người"), "{answer}");
    })
    .await
    .unwrap();
}

/// Hai lượt cùng một trang chạy song song (job bị nhận hai lần), hai yêu cầu cùng khoá song song: mỗi người đúng một
/// tin, đúng một job đầu, đúng một job trang kế. Khoá dài tối đa (160 ký tự) vẫn xếp được trang kế.
#[tokio::test]
async fn dong_thoi_va_khoa_dai_khong_trung() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(60), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..70);
        let service = fx.app.api::<NotificationsService>().unwrap();
        let tenant = fx.app.default_tenant();
        let key = "k".repeat(160);
        let (one, two) = tokio::join!(
            service.queue_group(&tenant, &WAITING, to_group(&WAITING, fx.units.a, &key)),
            service.queue_group(&tenant, &WAITING, to_group(&WAITING, fx.units.a, &key)),
        );
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_eq!((one.0, two.0), (60, 60));
        assert!(one.1 ^ two.1, "đúng một lần xếp: {one:?} {two:?}");
        let page = GroupSend {
            kind: WAITING.key().to_owned(),
            permission: HELD.to_owned(),
            members: false,
            unit: fx.units.a.as_uuid(),
            inherited: true,
            below: false,
            params: json!({"code": "DH9"}),
            link: None,
            locale: None,
            dedupe_key: key.clone(),
            reason: crate::api::Reason::Role,
            after: None,
            reached: 0,
            send: send_id(WAITING.key(), &key, &HolderGroup::new(HELD, fx.units.a.as_uuid())),
            page: 0,
        };
        let (first, second) = tokio::join!(
            service.send_group_page(&tenant, &page),
            service.send_group_page(&tenant, &page),
        );
        // Một lượt có thể thua tranh khoá ghi (SQLite) và được job thử lại; không lượt nào được gửi trùng.
        assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
        drain(&fx.app).await;
        let inbox = rows(&tenant, WAITING.key(), Channel::InApp).await;
        let mut users: Vec<Uuid> = inbox.iter().filter_map(|row| row.user_id).collect();
        users.sort();
        users.dedup();
        assert_eq!((inbox.len(), users.len()), (60, 60));
        // Người gọi không đặt được khoá dành riêng, nên không dò được ai có trong nhóm.
        let probe = Notification::new(
            WAITING.key(),
            Recipient::User(Uuid::from_u128(10)),
            json!({}),
            member_key(
                &send_id(WAITING.key(), &key, &HolderGroup::new(HELD, fx.units.a.as_uuid())),
                Uuid::from_u128(10),
            ),
        );
        let error = fx.notifier.notify(DEFAULT_TENANT, probe).await.unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Gọi lại cùng khoá qua REST: không xếp thêm, nói rõ.
        let (status, answer) = call(
            &fx.app,
            "POST",
            "/messages/group",
            "boss",
            Some(json!({"kind": WAITING.key(), "permission": HELD, "unit_id": fx.units.a.as_uuid(), "dedupe_key": "r"})),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["data"]["queued"], true);
        let (_, again) = call(
            &fx.app,
            "POST",
            "/messages/group",
            "boss",
            Some(json!({"kind": WAITING.key(), "permission": HELD, "unit_id": fx.units.a.as_uuid(), "dedupe_key": "r"})),
        )
        .await;
        assert_eq!(again["data"]["queued"], false, "{again}");
    })
    .await
    .unwrap();
}

fn join(
    holders: &FakeHolders,
    tenant: TenantId,
    unit: OrgId,
    users: impl IntoIterator<Item = u128>,
) {
    for n in users {
        holders.join(tenant, unit, Uuid::from_u128(n), HolderKind::Person);
    }
}

fn members_body(unit: OrgId, key: &str) -> Value {
    json!({"kind": WAITING.key(), "members": true, "unit_id": unit.as_uuid(), "dedupe_key": key})
}

/// Tin của lần gửi khoá `key` tới nhóm `group` (loại WAITING), theo người nhận.
fn sent_to(inbox: &[Message], key: &str, group: &HolderGroup) -> Vec<Uuid> {
    let prefix = &member_key(&send_id(WAITING.key(), key, group), Uuid::nil())[..40];
    let mut users: Vec<Uuid> = inbox
        .iter()
        .filter(|row| row.dedupe_key.starts_with(prefix))
        .filter_map(|row| row.user_id)
        .collect();
    users.sort();
    users
}

#[tokio::test]
async fn gui_thanh_vien_don_vi_quyen_va_nhanh_duoi() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(10), Some(holders.clone()), "1000").await;
        join(&holders, DEFAULT_TENANT, fx.units.a, 10..13);
        join(&holders, DEFAULT_TENANT, fx.units.b, 13..15);
        // Người giữ quyền ở A không phải thành viên: không nhận tin gửi thành viên.
        hold(&holders, DEFAULT_TENANT, fx.units.a, 15..16);
        // Tài khoản dịch vụ thành viên không bao giờ nhận.
        holders.join(DEFAULT_TENANT, fx.units.a, Uuid::from_u128(2), HolderKind::Service);
        // Không có `send_group` hay không có `send`: 403 trước mọi tra cứu.
        for who in ["sender", "group_only", "alice"] {
            let (status, answer) =
                call(&fx.app, "POST", "/messages/group", who, Some(members_body(fx.units.a, "x")))
                    .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {answer}");
        }
        // Quyền ở A: không gửi được tới thành viên B, không kèm nhánh dưới; không lộ số người.
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(members_body(fx.units.b, "b")))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(answer["code"], "org_out_of_scope", "{answer}");
        assert!(answer.get("data").is_none(), "{answer}");
        let mut below = members_body(fx.units.a, "below");
        below["include_below"] = json!(true);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(below.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        // Đơn vị không có, đơn vị thật của khách khác, gốc của khách khác: cả người có quyền cả khách lẫn người có
        // quyền ở A đều bị từ chối ở bước kiểm quyền (trước khi tra người), không có số người nào.
        let other = fx.app.tenant("other").await.unwrap();
        let foreign = OrgId::from_uuid(Uuid::now_v7());
        let write = all_tenants(fx.app.database()).begin_write().await.unwrap();
        let other_root = OrgTree::insert_root(&write, other.id()).await.unwrap();
        OrgTree::insert(&write, other.id(), foreign, other_root, 8).await.unwrap();
        write.commit().await.unwrap();
        join(&holders, other.id(), foreign, 20..22);
        join(&holders, DEFAULT_TENANT, foreign, 20..22);
        let ghost = OrgId::from_uuid(Uuid::now_v7());
        for unit in [ghost, foreign, other_root] {
            for who in ["boss", "branch"] {
                let (status, answer) = call(
                    &fx.app,
                    "POST",
                    "/messages/group",
                    who,
                    Some(members_body(unit, "ghost")),
                )
                .await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{who} {unit:?}: {answer}");
                assert!(answer.get("data").is_none(), "{answer}");
            }
        }
        assert_eq!(holders.last_member_query(), None, "không tra người trước khi kiểm quyền");
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "branch", Some(members_body(fx.units.a, "a")))
                .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["data"], json!({"queued": true}), "{answer}");
        assert!(!answer.to_string().contains(&Uuid::from_u128(10).to_string()));
        assert_eq!(holders.last_member_query(), Some(MemberQuery::new(fx.units.a)));
        // Quyền ở gốc: kèm nhánh dưới, câu hỏi tới bên tra mang `including_below`.
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(below)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["data"], json!({"queued": true}), "{answer}");
        assert_eq!(
            holders.last_member_query(),
            Some(MemberQuery::new(fx.units.a).including_below())
        );
        // Tool MCP: cùng quyền, cùng kết quả; người có quyền ở A không với tới khách khác.
        let client = fx.app.mcp("branch").await.unwrap();
        let foreign_tool = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(foreign, "tf"),
            ))
            .await
            .unwrap();
        assert_eq!(foreign_tool.is_error, Some(true), "{foreign_tool:?}");
        let refused = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(fx.units.b, "tb"),
            ))
            .await
            .unwrap();
        assert_eq!(refused.is_error, Some(true), "{refused:?}");
        assert_eq!(refused.structured_content.unwrap()["code"], "org_out_of_scope");
        let sent = client
            .call_tool(autoxide_testkit::tool(
                "notifications.send_group_notification",
                members_body(fx.units.a, "ta"),
            ))
            .await
            .unwrap();
        assert_ne!(sent.is_error, Some(true), "{sent:?}");
        assert_eq!(sent.structured_content.unwrap()["data"], json!({"queued": true}));
        drain(&fx.app).await;
        let inbox = rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await;
        let a: Vec<Uuid> = (10..13).map(Uuid::from_u128).collect();
        let (at_a, at_b) = (
            HolderGroup::members(fx.units.a.as_uuid()),
            HolderGroup::members(fx.units.b.as_uuid()),
        );
        assert_eq!(sent_to(&inbox, "a", &at_a), a);
        assert_eq!(sent_to(&inbox, "ta", &at_a), a);
        assert!(sent_to(&inbox, "b", &at_b).is_empty() && sent_to(&inbox, "tb", &at_b).is_empty());
        assert_eq!(sent_to(&inbox, "below", &at_a.clone().including_below()), a);
        // Thành viên của đơn vị khách khác / đơn vị bị từ chối không nhận gì.
        assert!(
            inbox.iter().all(|row| ![20, 21]
                .map(Uuid::from_u128)
                .contains(&row.user_id.unwrap_or_default()))
        );
        assert!(inbox.iter().all(|row| row.user_id != Some(Uuid::from_u128(2))));
        assert!(inbox.iter().all(|row| row.user_id != Some(Uuid::from_u128(15))));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_thanh_vien_chon_nhom_sai_tran_va_hai_khach() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(80), Some(holders.clone()), "60").await;
        let other = fx.app.tenant("other").await.unwrap();
        // Thiếu cả hai, có cả hai, `include_inherited` với `members`: 422, mọi lỗi một lần.
        let mut both = members_body(fx.units.a, "both");
        both["permission"] = json!(HELD);
        both["include_inherited"] = json!(false);
        both["dedupe_key"] = json!("~both");
        // Người không có quyền: 403, không biết gì về lỗi của thân yêu cầu.
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "sender", Some(both.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        let (status, answer) = call(&fx.app, "POST", "/messages/group", "boss", Some(both)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        let fields: Vec<&str> = answer["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["field"].as_str())
            .collect();
        assert_eq!(fields, vec!["include_inherited", "permission", "dedupe_key"], "{answer}");
        let mut neither = members_body(fx.units.a, "neither");
        neither["members"] = json!(false);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "boss", Some(neither)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["errors"][0]["field"], "permission", "{answer}");
        assert_eq!(answer["errors"][0]["code"], "required", "{answer}");
        // Rust: cờ `members` đặt tay cùng một permission → lỗi rõ, không lặng lẽ bỏ permission.
        let mut mixed = HolderGroup::members(fx.units.a.as_uuid());
        mixed.permission = HELD.to_owned();
        let error = fx
            .notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(WAITING.key(), Recipient::Holders(mixed), json!({}), "mixed"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Vượt trần lúc xếp hàng.
        join(&holders, DEFAULT_TENANT, fx.units.a, 10..71);
        let (status, answer) =
            call(&fx.app, "POST", "/messages/group", "boss", Some(members_body(fx.units.a, "big")))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["code"], "notifications.group_too_large", "{answer}");
        // Nhóm lớn lên sau lúc xếp hàng: job dừng ở trần.
        holders.forget(DEFAULT_TENANT, Uuid::from_u128(70));
        let group = Recipient::Holders(HolderGroup::members(fx.units.a.as_uuid()));
        fx.notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(WAITING.key(), group.clone(), json!({"code": "1"}), "grow"),
            )
            .await
            .unwrap();
        join(&holders, DEFAULT_TENANT, fx.units.a, 70..90);
        drain(&fx.app).await;
        let tenant = fx.app.default_tenant();
        assert_eq!(
            sent_to(
                &rows(&tenant, WAITING.key(), Channel::InApp).await,
                "grow",
                &HolderGroup::members(fx.units.a.as_uuid())
            )
            .len(),
            60
        );
        // Hai khách: thành viên cùng id đơn vị ở khách kia không nhận tin của khách này, và ngược lại.
        join(&holders, other.id(), fx.units.b, 71..73);
        join(&holders, DEFAULT_TENANT, fx.units.b, 73..74);
        fx.notifier
            .notify(
                DEFAULT_TENANT,
                Notification::new(
                    WAITING.key(),
                    Recipient::Holders(HolderGroup::members(fx.units.b.as_uuid())),
                    json!({"code": "2"}),
                    "t",
                ),
            )
            .await
            .unwrap();
        drain(&fx.app).await;
        assert_eq!(
            sent_to(
                &rows(&tenant, WAITING.key(), Channel::InApp).await,
                "t",
                &HolderGroup::members(fx.units.b.as_uuid())
            ),
            vec![Uuid::from_u128(73)]
        );
        assert!(rows(&other, WAITING.key(), Channel::InApp).await.is_empty());
    })
    .await
    .unwrap();
}

/// Cùng loại + khoá tới nhóm khác (đơn vị khác, permission khác, thành viên thay người giữ quyền): một lần gửi mới, tới
/// đúng nhóm mới — `queued: false` không lộ là đã có ai dùng khoá đó cho nhóm nào. Gọi lại đúng yêu cầu cũ: không gửi
/// thêm.
#[tokio::test]
async fn cung_khoa_nhom_khac_khong_do_duoc() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(10), Some(holders.clone()), "1000").await;
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..12);
        hold(&holders, DEFAULT_TENANT, fx.units.b, 12..13);
        join(&holders, DEFAULT_TENANT, fx.units.a, 13..14);
        holders.hold(
            DEFAULT_TENANT,
            &crate::permissions::SEND,
            fx.units.a,
            Uuid::from_u128(14),
            HolderKind::Person,
        );
        let holders_at = |unit: OrgId| {
            json!({"kind": WAITING.key(), "permission": HELD, "unit_id": unit.as_uuid(), "dedupe_key": "k"})
        };
        // Phản hồi không nêu số người (chỉ `queued`); số người mỗi lần gửi kiểm qua hộp thư sau khi chạy job.
        let mut sends =
            vec![holders_at(fx.units.a), holders_at(fx.units.b), members_body(fx.units.a, "k")];
        let mut not_inherited = holders_at(fx.units.a);
        not_inherited["include_inherited"] = json!(false);
        sends.push(not_inherited);
        let mut below = holders_at(fx.units.a);
        below["include_below"] = json!(true);
        sends.push(below);
        let mut other_permission = holders_at(fx.units.a);
        other_permission["permission"] = json!("notifications.send");
        sends.push(other_permission);
        for body in &sends {
            let (status, answer) =
                call(&fx.app, "POST", "/messages/group", "boss", Some(body.clone())).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            assert_eq!(answer["data"], json!({"queued": true}), "{body} {answer}");
        }
        // Đúng yêu cầu cũ: không xếp thêm.
        let (_, again) = call(&fx.app, "POST", "/messages/group", "boss", Some(holders_at(fx.units.b))).await;
        assert_eq!(again["data"]["queued"], false, "{again}");
        drain(&fx.app).await;
        let inbox = rows(&fx.app.default_tenant(), WAITING.key(), Channel::InApp).await;
        let mut users: Vec<Uuid> = inbox.iter().filter_map(|row| row.user_id).collect();
        users.sort();
        // 10, 11 nhận ba lần (ba cách chọn khác nhau ở A), 12, 13, 14 mỗi người một lần.
        let expected: Vec<Uuid> = [10, 10, 10, 11, 11, 11, 12, 13, 14].map(Uuid::from_u128).to_vec();
        assert_eq!(users, expected);
    })
    .await
    .unwrap();
}
