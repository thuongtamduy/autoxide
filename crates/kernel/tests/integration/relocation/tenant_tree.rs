//! Cây khách đổi đúng lúc hai khách được gộp: khách con tạo thêm, nhánh sâu quá trần, hai lượt gộp ghép thành vòng.

use super::overtaken::{create, gated, id_of, service};
use super::planned::{settle, split, status};
use super::*;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Đặt khách `id` vào đường dẫn `above` + chính nó.
pub(super) async fn put_below(app: &TestApp, id: Uuid, parent: Option<Uuid>, above: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    write
        .sql("UPDATE kernel_tenants SET parent_id = :parent, path = :path WHERE id = :id")
        .bind("parent", parent)
        .bind("path", format!("{above}{}", id.simple()))
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Khách đã gộp không nhận khách con nữa; khách con tạo đúng lúc bước chuyển của lượt gộp chạy thì theo sang khách nhận hay
/// bị từ chối, không bao giờ nằm lại dưới khách đã gộp.
#[tokio::test]
async fn no_tenant_is_created_below_a_merged_one() {
    let together = AtomicUsize::new(0);
    // Mỗi vòng cho lần tạo chạy trước bước chuyển thêm vài nhịp: có vòng nó ghi trước, có vòng ghi sau.
    for ahead in [0, 2, 4, 8, 16, 32] {
        TestDatabase::run(async |test| {
            let (app, _, seeded) = gated(test).await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let apart = split(seeded.north, "a-north").keep_parent(false);
            let run = service(&app).start(Actor::system(), &apart, None, false).await.unwrap().id;
            assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
            settle(&app).await;
            let (a, north) = (id_of(&app, "a").await, id_of(&app, "a-north").await);
            let input = merge(OrgId::from_uuid(a));
            let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
            while service(&app).step(run, "test").await.unwrap().state != "verified" {}
            let new = |slug: &str| NewTenant::new(slug, "C").parent_id(Some(north));
            let mut creating = Box::pin(admin.create(Actor::system(), new("child")));
            if !super::stalled::stall(creating.as_mut(), ahead).await {
                let service = service(&app);
                let (switched, created) = tokio::join!(service.step(run, "test"), &mut creating);
                assert_eq!(switched.unwrap().state, "switched");
                if let Err(error) = created {
                    assert_eq!(error.code(), "tenant_parent_unavailable");
                }
                together.fetch_add(1, Ordering::SeqCst);
            }
            drop(creating);
            assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
            let error = admin.create(Actor::system(), new("late")).await.unwrap_err();
            assert_eq!((error.code(), error.kind().status()), ("tenant_parent_unavailable", 409));
            let below = app.registry().tenant_descendants(TenantId::from_uuid(north)).await;
            assert!(below.unwrap().is_empty(), "{ahead}");
        })
        .await
        .unwrap();
    }
    assert!(together.into_inner() > 0, "the two never ran at the same time");
}

/// Khách con tạo dưới khách bị gộp khi hai khách đã đóng băng làm nhánh sâu quá trần: dữ liệu đã sang, nên lượt vẫn xong.
#[tokio::test]
async fn a_merge_ends_though_the_branch_grew_too_deep() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        let apart = split(seeded.north, "a-north").keep_parent(false);
        let run = service(&app).start(Actor::system(), &apart, None, false).await.unwrap().id;
        assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
        let north = id_of(&app, "a-north").await;
        let child = create(&app, NewTenant::new("child", "C").parent_id(Some(north))).await;
        let a = id_of(&app, "a").await;
        let above: String = (0..30).map(|_| Uuid::now_v7().simple().to_string()).collect();
        put_below(&app, a, None, &above).await;
        settle(&app).await;
        let input = merge(OrgId::from_uuid(a));
        let run = service(&app).start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service(&app).step(run, "test").await.unwrap().state, "frozen");
        let deeper = create(&app, NewTenant::new("deeper", "D").parent_id(Some(child))).await;
        let done = service(&app).run(run, "test").await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
        let above = app.registry().tenant_ancestors(TenantId::from_uuid(deeper)).await.unwrap();
        assert_eq!(above.len(), 32, "one more than a tenant may have");
        assert_eq!((above[0].as_uuid(), above[1].as_uuid()), (child, a));
    })
    .await
    .unwrap();
}

/// Hai lượt gộp mà cùng xong thì một khách nằm dưới chính nó: lượt sau chờ trước khi đóng băng, và thấy vòng khi lượt đầu xong.
#[tokio::test]
async fn two_merges_do_not_close_a_circle() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = gated(test).await;
        let apart = split(seeded.north, "a-north").keep_parent(false);
        let run = service(&app).start(Actor::system(), &apart, None, false).await.unwrap().id;
        assert_eq!(service(&app).run(run, "test").await.unwrap().state, "done");
        // `below` nằm dưới `a-north`; `a` nằm dưới `above`. Gộp `a-north` vào `a`, và `above` vào `below`.
        let (north, a) = (id_of(&app, "a-north").await, id_of(&app, "a").await);
        let below = create(&app, NewTenant::new("below", "B").parent_id(Some(north))).await;
        let new = NewTenant::new("above", "A").placement(Some("spare".to_owned()));
        let above = create(&app, new).await;
        put_below(&app, a, Some(above), &above.simple().to_string()).await;
        settle(&app).await;
        let one = merge(OrgId::from_uuid(a));
        let one = service(&app).start(Actor::system(), &one, None, false).await.unwrap().id;
        assert_eq!(service(&app).step(one, "test").await.unwrap().state, "frozen");
        let two = RelocationInput::new(RelocationKind::Merge, "above", "A test.")
            .into(Some("below".to_owned()))
            .under_org(Some(below));
        let two = service(&app).start(Actor::system(), &two, None, false).await.unwrap().id;
        let waits = service(&app).run(two, "other").await.unwrap_err();
        assert_eq!(waits.code(), "tenancy.relocation_in_progress");
        assert!(waits.message().contains(&one.to_string()), "{waits}");
        assert_eq!(status(&app, "above").await, "active");
        let done = service(&app).run(one, "test").await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
        let stopped = service(&app).run(two, "other").await.unwrap();
        assert_eq!(stopped.state, "failed");
        assert!(stopped.error.unwrap().starts_with("tenancy.relocation_cycle"));
        for slug in ["a", "above", "below"] {
            assert_eq!(status(&app, slug).await, "active", "{slug}");
        }
    })
    .await
    .unwrap();
}

/// Khách còn khách con thì chưa xoá hẳn được, kể cả khi khách con tạo cùng lúc; xoá khách con trước thì được. Khách đang dựng
/// chưa nhận khách con.
#[tokio::test]
async fn no_tenant_is_left_below_an_erased_one() {
    for ahead in [0, 2, 4, 8, 16, 32, 64] {
        TestDatabase::run(async |test| {
            let (app, _, _) = gated(test).await;
            let admin = app.api::<TenantAdmin>().unwrap();
            let above = create(&app, NewTenant::new("above", "A")).await;
            settle(&app).await;
            super::planned::set(&app, "above", "suspended").await;
            let new = NewTenant::new("child", "C").parent_id(Some(above));
            let mut creating = Box::pin(admin.create(Actor::system(), new));
            let erase = || admin.erase(Actor::system(), "above", "Closed.");
            let (created, erased) = if super::stalled::stall(creating.as_mut(), ahead).await {
                (Ok(()), erase().await.map(|_| ()))
            } else {
                let (created, erased) = tokio::join!(&mut creating, erase());
                (created.map(|_| ()), erased.map(|_| ()))
            };
            drop(creating);
            match (created, erased) {
                (Ok(()), Err(error)) => {
                    assert_eq!(error.code(), "tenant_has_children");
                    super::planned::set(&app, "child", "suspended").await;
                    admin.erase(Actor::system(), "child", "Closed.").await.unwrap();
                    erase().await.unwrap();
                }
                (Err(error), Ok(())) => assert!(
                    ["tenant_parent_unavailable", "tenant_provisioning_busy"]
                        .contains(&error.code()),
                    "{error:?}"
                ),
                both => panic!("{ahead}: {both:?}"),
            }
        })
        .await
        .unwrap();
    }
}

/// Khách dựng dở của bản cũ còn khách con: lần xoá bị từ chối và không đổi gì, khách không thành `abandoned`.
#[tokio::test]
async fn a_refused_erasure_leaves_an_unfinished_parent_as_it_was() {
    TestDatabase::run(async |test| {
        let (app, _, _) = gated(test).await;
        let above = create(&app, NewTenant::new("above", "A")).await;
        create(&app, NewTenant::new("child", "C").parent_id(Some(above))).await;
        settle(&app).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let back = "UPDATE kernel_tenants SET status = 'provisioning' WHERE slug = 'above'";
        write.sql(back).execute().await.unwrap();
        write.commit().await.unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let refused = admin.erase(Actor::system(), "above", "Closed.").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_has_children");
        assert_eq!(super::planned::status(&app, "above").await, "provisioning");
    })
    .await
    .unwrap();
}
