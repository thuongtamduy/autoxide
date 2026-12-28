//! Cây khách đổi quanh lần xoá tài khoản: dấu đọc ở khách nhà chỉ tính khi không khách nào trong cây tách / gộp từ lần xoá đó tới nay.

use super::parents::{independent, put_under};
use super::waiting::delete_own;
use super::*;

/// Nhân sự khách cha nghỉ GIỮA lượt gộp (khách cha vẫn phục vụ): lúc đó dữ liệu của North chưa ở `a`.
#[tokio::test]
async fn someone_who_leaves_the_parent_during_a_merge_keeps_what_it_brings() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let boss = account(&app, "p", "boss").await;
        written_at(&a, boss, north.as_uuid()).await;
        quiet(&app, &["a"]).await;
        let split = RelocationInput::new(RelocationKind::Split, "a", "Sold.")
            .org_id(Some(north.as_uuid()))
            .slug(Some("a-north".to_owned()))
            .name(Some("North".to_owned()))
            .placement(Some("spare".to_owned()))
            .keep_parent(false);
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &split, None, false).await.unwrap().id;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        let moved = tenant(&app, "a-north").await;
        assert_eq!((notes_of(&a, boss).await, notes_of(&moved, boss).await), (0, 1));
        nights(&app, 2).await;
        quiet(&app, &["a", "a-north"]).await;
        let merge = RelocationInput::new(RelocationKind::Merge, "a-north", "Back.")
            .into(Some("a".to_owned()))
            .under_org(Some(a.id().as_uuid()));
        let run = service.start(Actor::system(), &merge, None, false).await.unwrap().id;
        let mut state = String::new();
        while state != "frozen" {
            settle(&app).await;
            state = service.step(run, "test").await.unwrap().state;
        }
        app.clock().advance(Duration::from_mins(3));
        delete_own(&app, "p", "boss").await;
        app.clock().advance(Duration::from_mins(3));
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        let a = tenant(&app, "a").await;
        assert_eq!(notes_of(&a, boss).await, 1);
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, boss).await, 1);
    })
    .await
    .unwrap();
}

/// Nhánh North bán đi (khách riêng), rồi North tách tiếp cửa hàng của nó thành khách con. Nhân sự của `p` nghỉ: hai khách đó giữ (tách ra trước lần
/// xoá, không thuộc `p`). North về lại `a`: khách cửa hàng thành cháu của `p`, chưa từng nhận gì thêm.
#[tokio::test]
async fn a_tenant_that_comes_back_under_the_parent_keeps_its_data() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let shop = unit(&app, north.as_uuid(), "Shop").await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let boss = account(&app, "p", "boss").await;
        written_at(&a, boss, shop).await;
        quiet(&app, &["a"]).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let split = async |from: &str, unit: Uuid, slug: &str, place: &str, keep: bool| {
            let split = RelocationInput::new(RelocationKind::Split, from, "Sold.")
                .org_id(Some(unit))
                .slug(Some(slug.to_owned()))
                .name(Some(slug.to_owned()))
                .placement(Some(place.to_owned()))
                .keep_parent(keep);
            let run = service.start(Actor::system(), &split, None, false).await.unwrap().id;
            assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        };
        split("a", north.as_uuid(), "a-north", "spare", false).await;
        quiet(&app, &["a-north"]).await;
        split("a-north", shop, "a-shop", "west", true).await;
        let held = tenant(&app, "a-shop").await;
        assert_eq!(notes_of(&held, boss).await, 1);
        delete_own(&app, "p", "boss").await;
        nights(&app, 3).await;
        assert_eq!(notes_of(&held, boss).await, 1);
        let root = OrgId::from_uuid(a.id().as_uuid());
        quiet_merge(&app, "a-north", "a", root).await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&held, boss).await, 1);
    })
    .await
    .unwrap();
}

/// Người có tài khoản ở khách cha `a` và khách con `a-north` (tách ra từ `a`), bỏ cái ở khách con rồi vẫn vào đó làm bằng cái kia. Khách con tách cửa
/// hàng ra đứng riêng, mang theo thứ họ làm sau lần bỏ đó. Họ nghỉ ở `a`: khách con giữ (tài liệu), khách cửa hàng cũng không ai xin.
#[tokio::test]
async fn an_old_spare_deletion_does_not_travel_with_later_work() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let shop = unit(&app, north.as_uuid(), "Shop").await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let writer =
            role(&main, root, "writer", &[("notes.read", "subtree"), ("notes.write", "subtree")])
                .await;
        let person = account(&app, "a", "person").await;
        member(&main, root, person, writer, root).await;
        member(&main, root, person, writer, north.as_uuid()).await;
        let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
        nights(&app, 1).await;
        delete_own(&app, "a-north", "person").await;
        nights(&app, 1).await;
        // Vẫn vào làm bằng tài khoản ở `a`.
        written_at(&moved, person, north.as_uuid()).await;
        written_at(&moved, person, shop).await;
        nights(&app, 1).await;
        assert_eq!(notes_of(&moved, person).await, 2);
        let service = app.api::<TenantRelocations>().unwrap();
        quiet(&app, &["a-north"]).await;
        let split = RelocationInput::new(RelocationKind::Split, "a-north", "Sold.")
            .org_id(Some(shop))
            .slug(Some("a-shop".to_owned()))
            .name(Some("Shop".to_owned()))
            .placement(Some("west".to_owned()))
            .keep_parent(false);
        let run = service.start(Actor::system(), &split, None, false).await.unwrap().id;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        let sold = tenant(&app, "a-shop").await;
        nights(&app, 1).await;
        delete_own(&app, "a", "person").await;
        nights(&app, 2).await;
        assert_eq!((notes_of(&moved, person).await, notes_of(&sold, person).await), (1, 1));
    })
    .await
    .unwrap();
}
