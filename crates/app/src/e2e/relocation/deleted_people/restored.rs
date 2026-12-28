//! Database chính được khôi phục từ bản sao lưu cũ hơn các placement.

use super::parents::{independent, put_under};
use super::waiting::{child_of, delete_own};
use super::*;

/// Nhân sự `boss` của `p` có ghi chú ở nhánh North của `a`; North tách ra đứng riêng, rồi `boss` nghỉ ở `p`: `a-north` giữ. `a-north` gộp vào `shop`
/// (khách con của `p`, placement riêng). Database chính trở về bản có trước lượt gộp: `shop` vẫn không dọn ghi chú vừa sang.
#[tokio::test]
async fn main_restored_from_before_a_merge() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let app = app_placed(test, &dir, &["spare", "west"]).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let shop = child_of(&app, &p, "shop", Some("west")).await;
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
        app.clock().advance(Duration::from_mins(10));
        delete_own(&app, "p", "boss").await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&moved, boss).await, 1, "a separate controller");
        // Role dựng sẵn trùng tên.
        let rename = Query::update()
            .table(Alias::new("auth_role"))
            .value(Alias::new("name"), Expr::cust("name || ' of shop'"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(shop.id().as_uuid()))
            .to_owned();
        shop.database().write().execute(&rename).await.unwrap();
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
    })
    .await
    .unwrap();
}
