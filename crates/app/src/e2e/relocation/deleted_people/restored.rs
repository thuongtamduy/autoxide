//! Database chính được khôi phục từ bản sao lưu cũ hơn các placement.

use std::collections::BTreeSet;

use super::parents::{independent, put_under};
use super::waiting::{child_of, delete_own};
use super::*;

/// Nhân sự `boss` của `p` có ghi chú ở nhánh North của `a`; North tách ra đứng riêng, rồi `boss` nghỉ ở `p`: `a-north` giữ. `a-north` gộp vào `shop`
/// (khách con của `p`, placement riêng). Database chính trở về bản có trước lượt gộp: `shop` vẫn không dọn ghi chú vừa sang, kể cả của `late`, người nghỉ sau khi
/// `shop` đã nhận thêm một khách nữa.
#[tokio::test]
async fn main_restored_from_before_a_merge() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let shop = child_of(&app, &p, "shop", Some("west")).await;
        child_of(&app, &p, "other", Some("spare")).await;
        let boss = account(&app, "p", "boss").await;
        let late = account(&app, "p", "late").await;
        for who in [boss, late] {
            written_at(&a, who, north.as_uuid()).await;
        }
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
        app.clock().advance(Duration::from_mins(10));
        delete_own(&app, "p", "boss").await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&moved, boss).await, 1, "a separate controller");
        roles_renamed(&shop, " of shop").await;
        let root = OrgId::from_uuid(shop.id().as_uuid());
        let shop = quiet_merge(&app, "a-north", "shop", root).await;
        nights(&app, 2).await;
        assert_eq!((notes_of(&shop, boss).await, notes_of(&moved, boss).await), (1, 0), "merged");
        // Đúng phần database chính mà bản sao lưu trước lượt gộp khác đi: sổ lượt gộp, trạng thái của `a-north`.
        let lost = Query::delete()
            .from_table(Alias::new("kernel_relocations"))
            .and_where(Expr::col(Alias::new("kind")).eq("merge"))
            .to_owned();
        assert_eq!(app.database().write().execute(&lost).await.unwrap().rows_affected(), 1);
        let back = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("status"), "active")
            .and_where(Expr::col(Alias::new("id")).eq(moved.id().as_uuid()))
            .to_owned();
        app.database().write().execute(&back).await.unwrap();
        app.registry().invalidate(moved.id());
        nights(&app, 2).await;
        assert_eq!(notes_of(&shop, boss).await, 1, "the only copy of what a-north held");

        roles_renamed(&tenant(&app, "other").await, " of other").await;
        let shop = quiet_merge(&app, "other", "shop", root).await;
        nights(&app, 2).await;
        delete_own(&app, "p", "late").await;
        nights(&app, 2).await;
        for who in [boss, late] {
            assert_eq!(notes_of(&shop, who).await, 1, "a later merge hides nothing");
        }
    })
    .await
    .unwrap();
}

/// `x` gộp vào `a`, nhánh của `a` tách thành `a-north`, `a-north` gộp vào `u`: `u` nhớ cả `x` lẫn `a-north`, đúng các khách mà sổ cũng kể, nên nhân sự khách cha
/// nghỉ thì vẫn dọn.
#[tokio::test]
async fn merged_tenants_are_remembered_wherever_the_rows_go() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let u = child_of(&app, &p, "u", Some("west")).await;
        let x = child_of(&app, &p, "x", Some("spare")).await;
        let boss = account(&app, "p", "boss").await;
        written_at(&a, boss, north.as_uuid()).await;
        roles_renamed(&x, " of x").await;
        roles_renamed(&u, " of u").await;
        let root = |tenant: &TenantContext| OrgId::from_uuid(tenant.id().as_uuid());
        let a = quiet_merge(&app, "x", "a", root(&a)).await;
        quiet_split(&app, "a", north, "a-north", "spare").await;
        let moved = tenant(&app, "a-north").await;
        for holder in [&a, &moved] {
            assert_eq!(received(holder).await, BTreeSet::from([x.id().as_uuid()]));
        }
        let u = quiet_merge(&app, "a-north", "u", root(&u)).await;
        assert_eq!(
            received(&u).await,
            BTreeSet::from([&x, &moved].map(|from| from.id().as_uuid()))
        );
        assert!(received(&moved).await.is_empty(), "cleaned at the merged tenant");
        assert_eq!(notes_of(&u, boss).await, 1);
        app.clock().advance(Duration::from_mins(10));
        delete_own(&app, "p", "boss").await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&u, boss).await, 0, "the ledger tells of every merge");
    })
    .await
    .unwrap();
}

async fn received(tenant: &TenantContext) -> BTreeSet<Uuid> {
    let (table, column) = ("auth_merge_received", "merged_tenant_id");
    let id = tenant.id().as_uuid();
    let rows = super::super::one_row::values::<Uuid>(tenant.database(), table, column, id).await;
    rows.into_iter().collect()
}

/// Role dựng sẵn của hai khách trùng tên thì không gộp được.
async fn roles_renamed(tenant: &TenantContext, tail: &str) {
    let rename = Query::update()
        .table(Alias::new("auth_role"))
        .value(Alias::new("name"), Expr::cust(format!("name || '{tail}'")))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    tenant.database().write().execute(&rename).await.unwrap();
}
