//! Webhook nhận vào quanh một lượt tách / gộp khách: địa chỉ nhà cung cấp đang gọi vẫn tới đúng khách giữ bản ghi, không
//! nhận lần hai thông báo đã nhận trước lượt đó, và trong lúc lượt chạy thì nhà cung cấp được bảo gửi lại.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::{
    RelocationInput, RelocationKind, TenantMoves, TenantRelocations,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::inbound::{PARTNER, Pay, code, events, notify, order, path_of};

async fn app(test: &TestDatabase, pay: &Pay) -> (TestApp, OrgId) {
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
        .module(pay.clone())
        .tenant("a")
        .placement("spare")
        .build()
        .await
        .unwrap();
    app.skip_relocation_wait().unwrap();
    let a = app.tenant("a").await.unwrap();
    let north = OrgId::from_uuid(Uuid::now_v7());
    let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, a.id()).await.unwrap();
    OrgTree::insert(&write, a.id(), north, root, 8).await.unwrap();
    write.commit().await.unwrap();
    pay.sign_for(a.id(), "secret");
    (app, north)
}

async fn current(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}

#[tokio::test]
async fn dia_chi_cu_toi_khach_dang_giu_ban_ghi() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let (app, north) = app(test, &pay).await;
        let a = app.tenant("a").await.unwrap();
        let of_a = path_of(&app, &a, &PARTNER).await;
        let (leaves, stays) = (order(&a, Some(north.as_uuid())).await, order(&a, None).await);
        let created = StatusCode::CREATED;
        let first = notify(&app, &of_a, "secret", "before", leaves).await;
        assert_eq!(first.status_code(), created);

        let split = app.split_tenant("a", north, "a-north", "spare").await.unwrap();
        let a = current(&app, "a").await;
        // Khách mới chưa đặt secret (cài đặt không đi theo): không ai nhận thay, và nhà cung cấp phải gửi lại sau.
        let waits = code(&notify(&app, &of_a, "secret", "after", leaves).await);
        assert_eq!(waits, (503, "inbound.not_accepted".to_owned()));
        pay.sign_for(split.id(), "secret");
        // Đơn đã đi: địa chỉ cũ đưa thông báo tới khách mới. Đơn ở lại: vẫn khách cũ.
        assert_eq!(notify(&app, &of_a, "secret", "after", leaves).await.status_code(), created);
        assert_eq!(notify(&app, &of_a, "secret", "home", stays).await.status_code(), created);
        // Nhà cung cấp gửi lại thông báo khách cũ đã nhận TRƯỚC lúc tách: khách mới biết là đã nhận.
        let again = notify(&app, &of_a, "secret", "before", leaves).await;
        assert_eq!(again.text(), first.text());
        assert_eq!(
            (events(&a).await, events(&split).await),
            (vec!["home".to_owned()], vec!["before".to_owned(), "after".to_owned()],)
        );
        // Địa chỉ của khách mới không bao giờ mở khách cũ.
        let of_north = path_of(&app, &split, &PARTNER).await;
        assert_eq!(code(&notify(&app, &of_north, "secret", "n", stays).await).0, 401);
        // Cùng mã thông báo tới địa chỉ khác (tài khoản khác ở nhà cung cấp) là thông báo khác.
        assert_eq!(
            notify(&app, &of_north, "secret", "before", leaves).await.status_code(),
            created
        );
        assert_eq!(events(&split).await.len(), 3);

        // Gộp ngược: hai khách cùng nhớ một thông báo (bản chép lúc tách) không chặn lượt gộp; địa chỉ của khách đã gộp vẫn
        // tới nơi, và không thông báo cũ nào được nhận lại.
        let root = OrgId::from_uuid(a.id().as_uuid());
        app.merge_tenant("a-north", "a", root).await.unwrap();
        app.registry().invalidate(split.id());
        let a = current(&app, "a").await;
        assert_eq!(events(&a).await.len(), 4);
        for (path, id) in [(&of_a, "before"), (&of_a, "after"), (&of_north, "before")] {
            assert_eq!(notify(&app, path, "secret", id, leaves).await.status_code(), created);
        }
        assert_eq!(events(&a).await.len(), 4);
        assert_eq!(notify(&app, &of_north, "secret", "late", leaves).await.status_code(), created);
        assert_eq!(events(&a).await.len(), 5);
    })
    .await
    .unwrap();
}

/// Lượt đang chạy, dừng ở TỪNG trạng thái: thông báo hoặc được nhận trọn, hoặc nhà cung cấp phải gửi lại (5xx) — không bao
/// giờ một lời từ chối cho thông báo thật. Xong lượt thì mỗi thông báo có mặt đúng một lần.
#[tokio::test]
async fn giua_luot_tach_thi_bao_gui_lai() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let (app, north) = app(test, &pay).await;
        let a = app.tenant("a").await.unwrap();
        let of_a = path_of(&app, &a, &PARTNER).await;
        let leaves = order(&a, Some(north.as_uuid())).await;
        // Khách mới mang ID của nút nhánh: đặt secret của nó trước.
        pay.sign_for(autoxide_kernel::tenancy::TenantId::from_uuid(north.as_uuid()), "secret");

        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let input = RelocationInput::new(RelocationKind::Split, "a", "Test.")
            .org_id(Some(north.as_uuid()))
            .slug(Some("a-north".to_owned()))
            .name(Some("North".to_owned()))
            .placement(Some("spare".to_owned()));
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &input, None, false).await.unwrap();
        let (mut waiting, mut round) = (Vec::new(), 0);
        let mut told_to_wait = 0;
        loop {
            app.registry().invalidate(a.id());
            let id = format!("event-{round}");
            let answer = notify(&app, &of_a, "secret", &id, leaves).await;
            match answer.status_code().as_u16() {
                201 => {}
                503 => {
                    assert_eq!(code(&answer).1, "tenant_maintenance");
                    told_to_wait += 1;
                }
                other => panic!("{other}: {}", answer.text()),
            }
            waiting.push(id);
            let state = service.step(run.id, "test").await.unwrap().state;
            round += 1;
            if state == "done" {
                break;
            }
            assert_ne!(state, "failed");
        }
        assert!(told_to_wait > 0, "không trạng thái nào đóng băng khách");
        let split = current(&app, "a-north").await;
        current(&app, "a").await;
        for id in &waiting {
            let answer = notify(&app, &of_a, "secret", id, leaves).await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{id}: {}", answer.text());
        }
        let mut found = events(&split).await;
        found.sort();
        waiting.sort();
        assert_eq!(found, waiting);
    })
    .await
    .unwrap();
}

/// Module biết địa chỉ đang được gọi do khách nào cấp, để phân biệt hai tài khoản ở cùng nhà cung cấp sau khi gộp: không đổi qua tách, gộp,
/// tách lại rồi gộp lại, và dời khách sang database khác.
#[tokio::test]
async fn khach_cap_dia_chi_khong_doi_qua_tach_gop_doi() {
    TestDatabase::run(async |test| {
        let pay = Pay::default();
        let (app, north) = app(test, &pay).await;
        let a = app.tenant("a").await.unwrap();
        let of_a = path_of(&app, &a, &PARTNER).await;
        // Một nhánh con của `north`: gộp rồi thì chính `north` không tách lại được (ID đã là của khách đã gộp).
        let shop = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(a.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, a.id(), shop, north, 8).await.unwrap();
        write.commit().await.unwrap();
        let (leaves, stays) = (order(&a, Some(shop.as_uuid())).await, order(&a, None).await);
        let round = std::sync::atomic::AtomicU32::new(0);
        // Gửi một thông báo mới; trả từng lần module bị hỏi.
        let sent = async |path: &str, about: Uuid| {
            pay.seen.lock().unwrap().clear();
            let id = format!("e-{}", round.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
            let answer = notify(&app, path, "secret", &id, about).await;
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
            pay.seen.lock().unwrap().clone()
        };
        let direct = |to, by| vec![("check", to, by), ("receive", to, by)];
        assert_eq!(sent(&of_a, stays).await, direct(a.id(), a.id()));

        let split = app.split_tenant("a", north, "a-north", "spare").await.unwrap();
        let first = split.id();
        pay.sign_for(first, "secret");
        current(&app, "a").await;
        let of_north = path_of(&app, &split, &PARTNER).await;
        let mut followed = vec![("check", a.id(), a.id())];
        followed.extend(direct(first, a.id()));
        assert_eq!(sent(&of_a, leaves).await, followed);
        assert_eq!(sent(&of_north, leaves).await, direct(first, first));

        let root = OrgId::from_uuid(a.id().as_uuid());
        app.merge_tenant("a-north", "a", root).await.unwrap();
        app.registry().invalidate(first);
        current(&app, "a").await;
        // Hai địa chỉ cùng tới một khách, vẫn nói được tin là của tài khoản nào.
        assert_eq!(sent(&of_north, leaves).await, direct(a.id(), first));
        assert_eq!(sent(&of_a, leaves).await, direct(a.id(), a.id()));

        // Vòng lại: đơn đó tách đi lần nữa, rồi gộp lại.
        let split = app.split_tenant("a", shop, "a-shop", "spare").await.unwrap();
        pay.sign_for(split.id(), "secret");
        current(&app, "a").await;
        for (path, by) in [(&of_north, first), (&of_a, a.id())] {
            let seen = sent(path, leaves).await;
            assert_eq!(seen.last(), Some(&("receive", split.id(), by)));
            assert!(seen.iter().all(|(_, _, issuer)| *issuer == by), "{seen:?}");
        }
        app.merge_tenant("a-shop", "a", root).await.unwrap();
        app.registry().invalidate(split.id());
        current(&app, "a").await;

        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let moves = app.api::<TenantMoves>().unwrap();
        let started = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        assert_eq!(moves.run(started.id, "test").await.unwrap().state, "done");
        current(&app, "a").await;
        for (path, by) in [(&of_north, first), (&of_a, a.id())] {
            assert_eq!(sent(path, leaves).await, direct(a.id(), by));
        }
    })
    .await
    .unwrap();
}
