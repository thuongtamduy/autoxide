//! Một lần gửi về nhiều đơn vị (`Recipient::HoldersAcross`): mỗi người một tin, số liệu cộng đúng các đơn vị với tới,
//! không lộ đơn vị khác, link riêng / chung, nhiều trang, chạy lại, đồng thời, mất quyền giữa chừng, trần, hai khách,
//! bản giả giống bản thật. Cả SQLite và Postgres.

use super::*;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::unstable::access::{Holder, HolderQuery, Reach, ReachQuery};

use crate::api::testing::FakeNotifier;
use crate::api::{HolderUnits, UnitShare};
use crate::group_units::{UnitsSend, units_send_id};

const LATE: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    template(
        "shop.orders_late",
        "{late} orders late",
        "{late} orders are late in {units} units.",
        "{late} late",
    ),
);

/// Đơn vị A trễ 3, B trễ 50, gốc trễ 700: mỗi tổng chỉ ra đúng một tập đơn vị.
fn shares(units: &Units) -> [UnitShare; 3] {
    let share = |unit: OrgId, late: i64, link: &str| {
        UnitShare::new(unit.as_uuid()).number("late", late).number("units", 1).link(link)
    };
    [
        share(units.a, 3, "/late/a"),
        share(units.b, 50, "/late/b"),
        share(units.root, 700, "/late/root"),
    ]
}

fn across(units: &Units) -> HolderUnits {
    shares(units).into_iter().fold(HolderUnits::holders(HELD), HolderUnits::unit)
}

fn late(to: HolderUnits, key: &str) -> Notification {
    Notification::new(LATE.key(), Recipient::HoldersAcross(to), json!({"day": "today"}), key)
        .link("/late")
}

fn first_page(notification: &Notification) -> UnitsSend {
    let Recipient::HoldersAcross(to) = notification.recipient.clone() else { panic!("not units") };
    UnitsSend {
        kind: notification.kind.clone(),
        send: units_send_id(&notification.kind, &notification.dedupe_key, &to),
        to,
        params: notification.params.clone(),
        link: notification.link.clone(),
        locale: None,
        reason: crate::api::Reason::Role,
        after: None,
        reached: 0,
        page: 0,
    }
}

/// Tin hộp thư của `user` (đúng một): (tham số, link).
fn one(rows: &[Message], user: u128) -> (Value, Option<String>) {
    let mine: Vec<&Message> =
        rows.iter().filter(|row| row.user_id == Some(Uuid::from_u128(user))).collect();
    assert_eq!(mine.len(), 1, "người {user}: {mine:?}");
    (serde_json::from_str(&mine[0].params).unwrap(), mine[0].link.clone())
}

#[tokio::test]
async fn moi_nguoi_mot_tin_dung_don_vi_voi_toi() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(5), Some(holders.clone()), "1000").await;
        fx.notifier.declare(LATE).unwrap();
        // 10: chỉ A. 11: chỉ B. 12: A và B. 13: cả ba. 14: không đơn vị nào trong danh sách.
        hold(&holders, DEFAULT_TENANT, fx.units.a, [10, 12, 13]);
        hold(&holders, DEFAULT_TENANT, fx.units.b, [11, 12, 13]);
        hold(&holders, DEFAULT_TENANT, fx.units.root, [13]);
        hold(&holders, DEFAULT_TENANT, OrgId::from_uuid(Uuid::now_v7()), [14]);
        let notification = late(across(&fx.units), "day-1");
        let outcome = fx.notifier.notify(DEFAULT_TENANT, notification.clone()).await.unwrap();
        assert!(outcome.message_ids.is_empty() && outcome.skipped.is_empty(), "{outcome:?}");
        drain(&fx.app).await;

        let tenant = fx.app.default_tenant();
        let inbox = rows(&tenant, LATE.key(), Channel::InApp).await;
        let expected = |late: i64, units: i64, link: &str| {
            (json!({"day": "today", "late": late, "units": units}), Some(link.to_owned()))
        };
        assert_eq!(inbox.len(), 4);
        assert_eq!(one(&inbox, 10), expected(3, 1, "/late/a"));
        assert_eq!(one(&inbox, 11), expected(50, 1, "/late/b"));
        assert_eq!(one(&inbox, 12), expected(53, 2, "/late"));
        assert_eq!(one(&inbox, 13), expected(753, 3, "/late"));
        let mails = rows(&tenant, LATE.key(), Channel::Email).await;
        assert_eq!(mails.len(), 4);
        // Bản giả của module khác ra cùng nội dung cho cùng người.
        let a = fx.units.a.as_uuid();
        let b = fx.units.b.as_uuid();
        for (user, reached) in [(10, vec![a]), (11, vec![b]), (12, vec![b, a])] {
            assert_eq!(FakeNotifier::content_for(&notification, &reached), Some(one(&inbox, user)));
        }
        assert_eq!(FakeNotifier::content_for(&notification, &[Uuid::now_v7()]), None);

        // Không cột nào của tin mang ID đơn vị, hay link của đơn vị người đó không với tới.
        // (Nút gốc mang chính ID của khách, có sẵn ở cột `tenant_id`, nên chỉ xét A và B.)
        let ids = [a, b].map(|id| id.to_string());
        for row in inbox.iter().chain(&mails) {
            let all = format!("{row:?}");
            assert!(ids.iter().all(|id| !all.contains(id.as_str())), "{all}");
            assert!(row.user_id == Some(Uuid::from_u128(10)) || !all.contains("/late/a"), "{all}");
            assert!(row.user_id == Some(Uuid::from_u128(11)) || !all.contains("/late/b"), "{all}");
        }
        // Người chỉ với tới một đơn vị: đúng như gửi riêng đơn vị đó.
        let single = Notification::new(
            LATE.key(),
            Recipient::Holders(HolderGroup::new(HELD, a)),
            json!({"day": "today", "late": 3, "units": 1}),
            "single",
        )
        .link("/late/a");
        fx.notifier.notify(DEFAULT_TENANT, single).await.unwrap();
        drain(&fx.app).await;
        let again = rows(&tenant, LATE.key(), Channel::InApp).await;
        let mut mine: Vec<&Message> =
            again.iter().filter(|row| row.user_id == Some(Uuid::from_u128(10))).collect();
        mine.sort_by_key(|row| row.id);
        let content = |row: &Message| {
            let params: Value = serde_json::from_str(&row.params).unwrap();
            (params, row.link.clone(), row.reason.clone(), row.locale.clone(), row.status.clone())
        };
        assert_eq!(mine.len(), 2);
        assert_eq!(content(mine[0]), content(mine[1]));
    })
    .await
    .unwrap();
}

/// Hơn 20 đơn vị trong một giờ (giới hạn mỗi giờ mặc định là 20): người với tới mọi đơn vị vẫn nhận, và chỉ một tin.
#[tokio::test]
async fn nhieu_don_vi_khong_cham_gioi_han_moi_gio() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(1), Some(holders.clone()), "1000").await;
        fx.notifier.declare(LATE).unwrap();
        let mut to = HolderUnits::members();
        for _ in 0..200 {
            let unit = OrgId::from_uuid(Uuid::now_v7());
            holders.join(DEFAULT_TENANT, unit, Uuid::from_u128(10), HolderKind::Person);
            to = to.unit(UnitShare::new(unit.as_uuid()).number("late", 2).number("units", 1));
        }
        fx.notifier.notify(DEFAULT_TENANT, late(to, "many")).await.unwrap();
        drain(&fx.app).await;
        let inbox = rows(&fx.app.default_tenant(), LATE.key(), Channel::InApp).await;
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].status, "sent");
        assert_eq!(one(&inbox, 10).0, json!({"day": "today", "late": 400, "units": 200}));
    })
    .await
    .unwrap();
}

/// 120 người qua ba trang; hai yêu cầu song song, hai worker chạy cùng một trang, một trang chạy lại sau khi xong: mỗi
/// người đúng một tin. Gọi lại cùng khoá với danh sách đơn vị khác không gửi thêm.
#[tokio::test]
async fn nhieu_trang_dong_thoi_chay_lai_khong_trung_khong_sot() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(120), Some(holders.clone()), "1000").await;
        fx.notifier.declare(LATE).unwrap();
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..130);
        hold(&holders, DEFAULT_TENANT, fx.units.b, (10..130).filter(|n| n % 2 == 0));
        let service = fx.app.api::<NotificationsService>().unwrap();
        let tenant = fx.app.default_tenant();
        let notification = late(across(&fx.units), "day-1");
        let (one_try, two_try) = tokio::join!(
            service.queue_units(&tenant, &LATE, notification.clone()),
            service.queue_units(&tenant, &LATE, notification.clone()),
        );
        assert!(one_try.unwrap() ^ two_try.unwrap(), "đúng một lần xếp");
        let page = first_page(&notification);
        let (first, second) = tokio::join!(
            service.send_units_page(&tenant, &page),
            service.send_units_page(&tenant, &page),
        );
        // Một lượt có thể thua tranh khoá ghi (SQLite) và được job thử lại.
        assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
        // Hai worker cùng chạy hết hàng đợi.
        let work = async || {
            for _ in 0..4 {
                let worker = fx.app.modules().worker(16).unwrap().blocked_delay(Duration::ZERO);
                worker.run_once().await.unwrap();
            }
        };
        tokio::join!(work(), work());
        drain(&fx.app).await;
        // Chạy lại trang đầu, và bên gọi chạy lại việc của mình với số vừa đếm lại, ít đơn vị hơn.
        service.send_units_page(&tenant, &page).await.unwrap();
        let recounted = shares(&fx.units).into_iter().take(1);
        let recounted = recounted.fold(HolderUnits::holders(HELD), HolderUnits::unit);
        fx.notifier.notify(DEFAULT_TENANT, late(recounted, "day-1")).await.unwrap();
        drain(&fx.app).await;

        for channel in [Channel::InApp, Channel::Email] {
            let sent = rows(&tenant, LATE.key(), channel).await;
            assert_eq!(sent.len(), 120, "{channel:?}");
            for user in 10..130 {
                let expected = if user % 2 == 0 { 53 } else { 3 };
                assert_eq!(one(&sent, user).0["late"], expected, "{channel:?}, người {user}");
            }
        }
    })
    .await
    .unwrap();
}

/// Mất quyền giữa chừng: mất hết thì không nhận; mất một đơn vị thì số của đơn vị đó không còn được cộng.
#[tokio::test]
async fn mat_quyen_giua_chung() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(120), Some(holders.clone()), "1000").await;
        fx.notifier.declare(LATE).unwrap();
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..130);
        hold(&holders, DEFAULT_TENANT, fx.units.b, [120, 121]);
        let service = fx.app.api::<NotificationsService>().unwrap();
        let tenant = fx.app.default_tenant();
        let notification = late(across(&fx.units), "day-1");
        fx.notifier.notify(DEFAULT_TENANT, notification.clone()).await.unwrap();
        service.send_units_page(&tenant, &first_page(&notification)).await.unwrap();
        // Trang đầu (10..60) đã ghi; người ở các trang sau đổi quyền.
        holders.forget(DEFAULT_TENANT, Uuid::from_u128(100));
        holders.forget(DEFAULT_TENANT, Uuid::from_u128(121));
        hold(&holders, DEFAULT_TENANT, fx.units.b, [121]);
        drain(&fx.app).await;
        let inbox = rows(&tenant, LATE.key(), Channel::InApp).await;
        assert_eq!(inbox.len(), 119);
        assert!(!inbox.iter().any(|row| row.user_id == Some(Uuid::from_u128(100))));
        let content = |late: i64, units: i64, link: &str| {
            (json!({"day": "today", "late": late, "units": units}), Some(link.to_owned()))
        };
        assert_eq!(one(&inbox, 120), content(53, 2, "/late"));
        assert_eq!(one(&inbox, 121), content(50, 1, "/late/b"));
    })
    .await
    .unwrap();
}

/// Như [`FakeHolders`], nhưng đơn vị không có trong cây của khách là 404 như bên tra thật.
struct InTree(Arc<FakeHolders>);

#[autoxide_kernel::async_trait]
impl PermissionHolders for InTree {
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        self.0.holders(tenant, query, page).await
    }

    async fn members(
        &self,
        tenant: &TenantContext,
        query: &MemberQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        self.0.members(tenant, query, page).await
    }

    async fn reach(
        &self,
        tenant: &TenantContext,
        query: &ReachQuery,
        page: &PageRequest,
    ) -> Result<Page<Reach>, Error> {
        for unit in &query.units {
            OrgTree::ensure_exists(&tenant.db().read_latest(), tenant.id(), *unit).await?;
        }
        self.0.reach(tenant, query, page).await
    }
}

/// Đơn vị không thuộc khách: 404 lúc xếp hàng. Rời khách sau khi đã xếp: người của các đơn vị còn lại vẫn nhận.
#[tokio::test]
async fn don_vi_roi_khach_giua_chung() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let provider: Arc<dyn PermissionHolders> = Arc::new(InTree(holders.clone()));
        let fx = group_app_with(test, people(3), Some(provider), "1000").await;
        fx.notifier.declare(LATE).unwrap();
        let gone = OrgId::from_uuid(Uuid::now_v7());
        hold(&holders, DEFAULT_TENANT, fx.units.a, [10, 12]);
        hold(&holders, DEFAULT_TENANT, gone, [11, 12]);
        let extra = UnitShare::new(gone.as_uuid()).number("late", 9_000).number("units", 1);
        let notification = late(across(&fx.units).unit(extra), "day-1");
        let error = fx.notifier.notify(DEFAULT_TENANT, notification.clone()).await.unwrap_err();
        assert_eq!(error.code(), "org_not_found");
        // Job đã xếp từ khi đơn vị còn thuộc khách.
        let service = fx.app.api::<NotificationsService>().unwrap();
        let tenant = fx.app.default_tenant();
        service.send_units_page(&tenant, &first_page(&notification)).await.unwrap();
        let inbox = rows(&tenant, LATE.key(), Channel::InApp).await;
        assert_eq!(inbox.len(), 2);
        for user in [10, 12] {
            let (params, link) = one(&inbox, user);
            assert_eq!((params["late"].as_i64(), link.as_deref()), (Some(3), Some("/late/a")));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tran_loi_va_hai_khach() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let fx = group_app(test, people(70), Some(holders.clone()), "60").await;
        fx.notifier.declare(LATE).unwrap();
        let other = fx.app.tenant("other").await.unwrap();
        let error = async |to: HolderUnits, key: &str| {
            fx.notifier.notify(DEFAULT_TENANT, late(to, key)).await.unwrap_err()
        };
        // Quá trần đếm theo người của cả lần gửi, không theo từng đơn vị (mỗi đơn vị 31 người).
        hold(&holders, DEFAULT_TENANT, fx.units.a, 10..41);
        hold(&holders, DEFAULT_TENANT, fx.units.b, 41..72);
        assert_eq!(error(across(&fx.units), "big").await.code(), "notifications.group_too_large");
        // Danh sách sai và link của một đơn vị sai: báo một lần, bản giả từ chối danh sách sai như bản thật.
        let [a, ..] = shares(&fx.units);
        let wrong = HolderUnits::holders(HELD)
            .unit(a.clone().link("https://evil.example/x"))
            .unit(UnitShare::new(fx.units.b.as_uuid()));
        let problem = error(wrong.clone(), "wrong").await;
        let fields: Vec<&str> = problem.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["recipient.units", "recipient.units[0].link"]);
        let fake = FakeNotifier::new();
        assert!(fake.notify(DEFAULT_TENANT, late(wrong, "wrong")).await.is_err());
        assert!(fake.sent().is_empty());
        for (key, units) in [("k", across(&fx.units)), ("k", HolderUnits::holders(HELD).unit(a))] {
            fake.notify(DEFAULT_TENANT, late(units, key)).await.unwrap();
        }
        assert_eq!(fake.sent().len(), 1, "cùng khoá, danh sách đơn vị khác: một lần gửi");
        fake.notify(other.id(), late(across(&fx.units), "k")).await.unwrap();
        assert_eq!(fake.sent().len(), 2, "khách khác: lần gửi khác");
        // Permission không có.
        let mut nope = across(&fx.units);
        nope.permission = "orders.nope".to_owned();
        assert_eq!(error(nope, "nope").await.fields()[0].field, "permission");

        // Khách kia: cùng ID đơn vị, chỉ người của khách đó, và không gì ở khách này.
        hold(&holders, other.id(), fx.units.a, [12]);
        fx.notifier.notify(other.id(), late(across(&fx.units), "big")).await.unwrap();
        drain(&fx.app).await;
        assert!(rows(&fx.app.default_tenant(), LATE.key(), Channel::InApp).await.is_empty());
        let theirs = rows(&other, LATE.key(), Channel::InApp).await;
        assert_eq!(theirs.len(), 1);
        assert_eq!(one(&theirs, 12).0["late"], 3);
    })
    .await
    .unwrap();
}
