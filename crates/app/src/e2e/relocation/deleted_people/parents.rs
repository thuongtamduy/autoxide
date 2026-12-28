//! Khách cha của khách đang quét: người của nó vào làm ở đây, và nó bị xoá hẳn hay mất cả database.

use super::waiting::{child_of, delete_own};
use super::*;

/// Đặt `a` (có nhánh, có `owner`) làm khách con của `parent`: sổ khách của kernel không đổi khách cha qua API.
pub(super) async fn put_under(app: &TestApp, parent: &TenantContext) -> TenantContext {
    let id = tenant(app, "a").await.id();
    let ids = [parent.id().as_uuid(), id.as_uuid()].map(|id| id.simple().to_string());
    let update = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new("parent_id"), parent.id().as_uuid())
        .value(Alias::new("path"), ids.concat())
        .and_where(Expr::col(Alias::new("id")).eq(id.as_uuid()))
        .to_owned();
    assert_eq!(app.database().write().execute(&update).await.unwrap().rows_affected(), 1);
    app.registry().invalidate(id);
    tenant(app, "a").await
}

pub(super) async fn independent(app: &TestApp, slug: &str) -> TenantContext {
    let new = autoxide_kernel::unstable::tenancy::NewTenant::new(slug, slug);
    app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap();
    tenant(app, slug).await
}

/// Database của khách `erased` đã được dỡ: sổ trỏ tới một placement không mở được nữa.
async fn database_gone(app: &TestApp, erased: &TenantContext) {
    let update = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new("placement_id"), Uuid::now_v7())
        .and_where(Expr::col(Alias::new("id")).eq(erased.id().as_uuid()))
        .to_owned();
    assert_eq!(app.database().write().execute(&update).await.unwrap().rows_affected(), 1);
    app.registry().invalidate(erased.id());
}

/// Nhân sự của khách cha `p` làm ở `a`, cả ở nhánh North. North tách ra đứng riêng; họ nghỉ ở `p`: `a` dọn, `a-north` giữ. North về lại `a`: thứ nó
/// mang về không ai xin xoá.
#[tokio::test]
async fn what_a_merge_brings_is_not_covered_by_an_old_deletion_at_the_parent() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let boss = account(&app, "p", "boss").await;
        written_at(&a, boss, north.as_uuid()).await;
        written_late(&a, boss).await;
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
        assert_eq!((notes_of(&a, boss).await, notes_of(&moved, boss).await), (1, 1));
        app.clock().advance(Duration::from_mins(10));
        delete_own(&app, "p", "boss").await;
        nights(&app, 2).await;
        assert_eq!((notes_of(&a, boss).await, notes_of(&moved, boss).await), (0, 1));
        let root = OrgId::from_uuid(a.id().as_uuid());
        let a = quiet_merge(&app, "a-north", "a", root).await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, boss).await, 1);
    })
    .await
    .unwrap();
}

/// Khách cha bị xoá hẳn và database của nó không còn: khách con vẫn dọn hằng đêm, vẫn xoá theo yêu cầu, vẫn tách được.
#[tokio::test]
async fn a_tenant_outlives_the_database_of_its_parent() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let north = branch(&app).await;
        let p = independent(&app, "p").await;
        let a = put_under(&app, &p).await;
        let left = account(&app, "a", "left").await;
        nights(&app, 1).await;
        erase_tenant(&app, "p").await;
        database_gone(&app, &p).await;
        delete_account(&app, "a", left).await;
        settle(&app).await;
        written_late(&a, left).await;
        nights(&app, 2).await;
        assert_eq!(notes_of(&a, left).await, 0);
        let presence =
            app.api::<dyn autoxide_kernel::unstable::accounts::AccountPresence>().unwrap();
        let asked = Uuid::now_v7();
        assert!(presence.forget_on_request(&a, Actor::system(), asked).await.unwrap());
        let given = app.get("/api/v1/auth/delegations?direction=incoming").token("owner");
        let given = given.header("autoxide-tenant", "a").send().await.unwrap();
        assert_eq!(given.status_code(), 200, "{}", given.text());
        quiet_split(&app, "a", north, "a-north", "spare").await;
    })
    .await
    .unwrap();
}

/// Khách tách ra không có tài khoản nào, đang tạm ngưng, rồi bị xoá hẳn. Người của khách cũ nghỉ việc lúc nó tạm ngưng: đó vẫn là lần bỏ tài khoản cuối
/// cùng, nên thứ họ ghi ở khách con của khách cũ được dọn.
#[tokio::test]
async fn a_suspended_branch_without_accounts_holds_nothing_back() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (north, people) = people_with_notes(&app, &["left"]).await;
        quiet_split(&app, "a", north, "a-north", "spare").await;
        let shop = child_of(&app, &tenant(&app, "a").await, "shop", None).await;
        written_late(&shop, people[0]).await;
        let mut change = TenantChanges::default();
        change.status = Some("suspended".to_owned());
        let id = tenant(&app, "a-north").await.id().as_uuid();
        let admin = app.api::<TenantAdmin>().unwrap();
        admin.update(Actor::system(), id, change, None).await.unwrap();
        app.clock().advance(Duration::from_mins(10));
        delete_account(&app, "a", people[0]).await;
        settle(&app).await;
        admin.erase(Actor::system(), "a-north", "Closed.").await.unwrap();
        nights(&app, 2).await;
        assert_eq!(notes_of(&shop, people[0]).await, 0);
    })
    .await
    .unwrap();
}
