//! Lượt còn ở `planned`: khách vẫn phục vụ, nên mọi thứ lượt cần có thể đổi trong lúc nó chờ. Điều không bao giờ thành được nữa thì lượt dừng
//! (`failed`), không khách nào bị giữ.

use super::before_freeze::{Asking, Before};
use super::*;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin, TenantChanges, TenantMoves};
use std::sync::Arc;

pub(super) async fn status(app: &TestApp, slug: &str) -> String {
    let select = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("slug")).eq(slug))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "status").unwrap()
}

/// Giao hết event, chạy hết job tới hạn.
pub(super) async fn settle(app: &TestApp) {
    while app.run_jobs().await.unwrap() + app.deliver_events().await.unwrap() > 0 {}
}

/// Bỏ job chạy tiếp lượt: bài tự chạy từng bước.
pub(super) async fn without_job(app: &TestApp) {
    let jobs = Query::delete()
        .from_table(Alias::new("kernel_jobs"))
        .and_where(Expr::col(Alias::new("kind")).eq("kernel.relocate"))
        .to_owned();
    app.database().write().execute(&jobs).await.unwrap();
}

pub(super) async fn set(app: &TestApp, slug: &str, status: &str) {
    let mut change = TenantChanges::default();
    change.status = Some(status.to_owned());
    let id = tenant(app, slug).await.id().as_uuid();
    app.api::<TenantAdmin>().unwrap().update(Actor::system(), id, change, None).await.unwrap();
}

async fn waiting_app(
    test: &TestDatabase,
    answer: Result<bool, &'static str>,
) -> (TestApp, Arc<Before>, Seeded) {
    let before = Before::new(answer, None);
    let app =
        app_built(TestApp::builder(test).module(Asking(before.clone())), Shop::default()).await;
    app.skip_relocation_wait().unwrap();
    let seeded = seed(&app).await;
    (app, before, seeded)
}

/// Lượt `input` chờ một module, `meanwhile` đổi một thứ trong lúc đó, rồi module sẵn sàng: lượt dừng với lỗi `code`, các khách phục vụ và nhận lượt mới.
async fn stops(
    input: impl Fn(&Seeded) -> RelocationInput,
    meanwhile: impl AsyncFn(&TestApp, &Seeded),
    code: &str,
) {
    TestDatabase::run(async |test| {
        let (app, before, seeded) = waiting_app(test, Ok(false)).await;
        let input = input(&seeded);
        let merging = input.kind == RelocationKind::Merge;
        if merging {
            app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
            settle(&app).await;
        }
        before.answer(Err("Not yet."));
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &input, None, true).await.unwrap().id;
        settle(&app).await;
        assert_eq!(service.get(run).await.unwrap().state, "planned");
        meanwhile(&app, &seeded).await;
        before.answer(Ok(false));
        test.clock().advance(Duration::from_mins(6));
        settle(&app).await;
        let stopped = service.get(run).await.unwrap();
        assert_eq!(stopped.state, "failed", "{:?}", stopped.error);
        assert!(stopped.error.as_deref().unwrap().starts_with(code), "{:?}", stopped.error);
        assert_eq!(status(&app, "a").await, "active");
        if merging {
            assert_eq!(status(&app, "a-north").await, "active");
        }
    })
    .await
    .unwrap();
}

pub(super) fn split(unit: OrgId, slug: &str) -> RelocationInput {
    RelocationInput::new(RelocationKind::Split, "a", "A test.")
        .org_id(Some(unit.as_uuid()))
        .slug(Some(slug.to_owned()))
        .name(Some("North".to_owned()))
        .placement(Some("spare".to_owned()))
}

/// Xoá nút `unit` của khách `a`, như một lần xoá đơn vị ở API.
async fn drop_unit(app: &TestApp, unit: OrgId) {
    let a = tenant(app, "a").await;
    let write = a.database().write();
    let up = Query::update()
        .table(Alias::new("shop_items"))
        .value(Alias::new("org_id"), a.id().as_uuid())
        .and_where(Expr::col(Alias::new("org_id")).eq(unit.as_uuid()))
        .to_owned();
    write.execute(&up).await.unwrap();
    for (table, column) in [
        ("kernel_org_closure", "ancestor_id"),
        ("kernel_org_closure", "descendant_id"),
        ("kernel_org_units", "id"),
    ] {
        let delete = Query::delete()
            .from_table(Alias::new(table))
            .and_where(Expr::col(Alias::new(column)).eq(unit.as_uuid()))
            .to_owned();
        write.execute(&delete).await.unwrap();
    }
}

/// Khách khác lấy slug của một lượt do bản cũ lập: bản đó chưa tạo khách mới lúc lập lượt, nên chưa giữ slug.
async fn take_slug(app: &TestApp) {
    let unopened = Query::delete()
        .from_table(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("slug")).eq("a-north"))
        .and_where(Expr::col(Alias::new("status")).eq("provisioning"))
        .to_owned();
    app.database().write().execute(&unopened).await.unwrap();
    let new = NewTenant::new("a-north", "Other");
    app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap();
}

#[tokio::test]
async fn a_run_whose_branch_is_gone_stops() {
    let gone = async |app: &TestApp, seeded: &Seeded| drop_unit(app, seeded.north_shop).await;
    stops(|seeded| split(seeded.north_shop, "a-north"), gone, "tenancy.relocation_org_invalid")
        .await;
}

#[tokio::test]
async fn a_run_whose_slug_was_taken_stops() {
    let taken = async |app: &TestApp, _: &Seeded| take_slug(app).await;
    stops(|seeded| split(seeded.north, "a-north"), taken, "tenant_slug_taken").await;
}

/// Lượt đang chờ vẫn giữ chỗ: khách không dời đi được cho tới khi lượt xong hay bị huỷ.
#[tokio::test]
async fn a_tenant_with_a_waiting_run_does_not_move() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = waiting_app(test, Err("Not yet.")).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let moves = app.api::<TenantMoves>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, true).await.unwrap().id;
        settle(&app).await;
        let refused = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        assert_eq!(service.cancel(Actor::system(), run).await.unwrap().state, "failed");
        moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
    })
    .await
    .unwrap();
}

/// Khách mới của lượt đang chờ không xoá được: lượt còn cần nó. Lượt vẫn xong khi tới lúc.
#[tokio::test]
async fn the_new_tenant_of_a_waiting_run_cannot_be_erased() {
    TestDatabase::run(async |test| {
        let (app, before, seeded) = waiting_app(test, Err("Not yet.")).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, true).await.unwrap().id;
        settle(&app).await;
        let admin = app.api::<TenantAdmin>().unwrap();
        let refused = admin.erase(Actor::system(), "a-north", "By mistake.").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_erase_moving");
        before.answer(Ok(false));
        test.clock().advance(Duration::from_mins(6));
        settle(&app).await;
        let done = service.get(run).await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_merge_whose_receiving_unit_is_gone_stops() {
    let gone = async |app: &TestApp, seeded: &Seeded| drop_unit(app, seeded.south).await;
    stops(|seeded| merge(seeded.south), gone, "tenancy.relocation_org_invalid").await;
}

/// Slug bị lấy khi khách nguồn đã đóng băng: khách khác vẫn tạo được. Chưa chép gì, nên lượt dừng và khách nguồn phục vụ lại.
#[tokio::test]
async fn a_slug_taken_after_the_freeze_stops_the_run() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = waiting_app(test, Ok(false)).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
        take_slug(&app).await;
        let stopped = service.run(run, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{:?}", stopped.error);
        assert!(stopped.error.unwrap().starts_with("tenant_slug_taken"));
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}

/// Thứ lượt chờ không tới trong một ngày: lượt dừng, nêu lý do lần cuối.
#[tokio::test]
async fn a_run_does_not_wait_for_ever() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = waiting_app(test, Err("Not yet.")).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, true).await.unwrap().id;
        test.clock().advance(Duration::from_hours(23));
        settle(&app).await;
        assert_eq!(service.get(run).await.unwrap().state, "planned");
        test.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        let stopped = service.get(run).await.unwrap();
        assert_eq!(stopped.state, "failed");
        assert!(stopped.error.unwrap().contains("docs.not_yet"));
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}

/// Hai lần bấm cùng lúc, cho hai nhánh của một khách: đúng một lượt được lập.
#[tokio::test]
async fn two_starts_at_once_plan_one_run() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = waiting_app(test, Ok(false)).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let inputs = [split(seeded.north, "a-north"), split(seeded.south, "a-south")];
        let start = |input| service.start(Actor::system(), input, None, true);
        let (one, two) = tokio::join!(start(&inputs[0]), start(&inputs[1]));
        let (planned, refused): (Vec<_>, Vec<_>) = [one, two].into_iter().partition(Result::is_ok);
        assert_eq!((planned.len(), refused.len()), (1, 1));
        let refused = refused.into_iter().next().unwrap().unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        settle(&app).await;
        let run = planned.into_iter().next().unwrap().unwrap().id;
        let done = service.get(run).await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}

/// Lượt chưa làm gì không giữ một khách tạm ngưng lại: khách xoá hẳn được, và lượt dừng.
#[tokio::test]
async fn a_suspended_tenant_with_a_waiting_run_can_be_erased() {
    TestDatabase::run(async |test| {
        let (app, _, seeded) = waiting_app(test, Err("Not yet.")).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, true).await.unwrap().id;
        settle(&app).await;
        set(&app, "a", "suspended").await;
        app.api::<TenantAdmin>().unwrap().erase(Actor::system(), "a", "Closed.").await.unwrap();
        test.clock().advance(Duration::from_mins(6));
        settle(&app).await;
        let stopped = service.get(run).await.unwrap();
        assert_eq!(stopped.state, "failed", "{:?}", stopped.error);
        assert!(stopped.error.unwrap().starts_with("tenancy.relocation_not_active"));
    })
    .await
    .unwrap();
}

/// Lệnh bị đóng ngay sau lúc đóng băng, không ai xếp job: một job tự đi tiếp trong vài phút.
#[tokio::test]
async fn a_command_closed_after_the_freeze_is_carried_on() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        settle(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
        test.clock().advance(autoxide_kernel::time::Duration::from_mins(6));
        settle(&app).await;
        assert_eq!(service.get(run).await.unwrap().state, "done");
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}

/// Bước chép hỏng một lần rồi qua; hơn một giờ sau bước kiểm hỏng lần đầu: chưa phải đã hỏng một giờ. Bước kiểm cứ hỏng như
/// vậy, dù mỗi lần chép lại đều xong, thì hết giờ là dừng.
#[tokio::test]
async fn each_step_has_its_own_hour_to_fail() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        settle(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
        let main = app.database().write();
        let plain = "UPDATE shop_items SET secret = 'plain' WHERE name = 'teapot'";
        main.execute_unprepared(plain).await.unwrap();
        service.step(run, "test").await.unwrap_err();
        let sealed = "UPDATE shop_items SET secret = NULL WHERE name = 'teapot'";
        main.execute_unprepared(sealed).await.unwrap();
        let target = tenant(&app, "a-north").await.database().clone();
        for state in ["frozen", "failed"] {
            assert_eq!(service.step(run, "test").await.unwrap().state, "copied");
            test.clock().advance(autoxide_kernel::time::Duration::from_mins(61));
            let gone = Query::delete()
                .from_table(Alias::new("shop_lines"))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(seeded.north.as_uuid()))
                .to_owned();
            target.write().execute(&gone).await.unwrap();
            let _ = service.step(run, "test").await;
            assert_eq!(service.get(run).await.unwrap().state, state);
        }
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}

/// Bước chép và bước kiểm hỏng xen nhau: lần hỏng của bước này không xoá mốc của bước kia, nên lượt vẫn hết giờ.
#[tokio::test]
async fn two_steps_that_fail_in_turn_end_the_run() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        settle(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let input = split(seeded.north, "a-north");
        let run = service.start(Actor::system(), &input, None, false).await.unwrap().id;
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
        let (main, target) = (app.database(), tenant(&app, "a-north").await.database().clone());
        for _ in 0..8 {
            let plain = "UPDATE shop_items SET secret = 'plain' WHERE name = 'teapot'";
            main.write().execute_unprepared(plain).await.unwrap();
            let _ = service.step(run, "test").await;
            let sealed = "UPDATE shop_items SET secret = NULL WHERE name = 'teapot'";
            main.write().execute_unprepared(sealed).await.unwrap();
            if service.get(run).await.unwrap().state == "failed" {
                break;
            }
            assert_eq!(service.step(run, "test").await.unwrap().state, "copied");
            let gone = Query::delete()
                .from_table(Alias::new("shop_lines"))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(seeded.north.as_uuid()))
                .to_owned();
            target.write().execute(&gone).await.unwrap();
            let _ = service.step(run, "test").await;
            test.clock().advance(autoxide_kernel::time::Duration::from_mins(10));
        }
        assert_eq!(service.get(run).await.unwrap().state, "failed");
        assert_eq!(status(&app, "a").await, "active");
    })
    .await
    .unwrap();
}
