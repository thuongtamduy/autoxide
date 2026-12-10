//! Gộp khách với bảng có thùng rác: unique "chỉ dòng sống" (`Index::live_only`) được kế hoạch so trên dòng sống —
//! dòng đã xoá mềm ở khách đích không giữ tên, nên không thành xung đột; dòng sống trùng tên vẫn chặn. Dòng đã xoá
//! mềm đi theo như dòng thường (giữ `deleted_at`).

use super::*;

async fn note(database: &Database, tenant: TenantId, org: OrgId, title: &str) -> Uuid {
    let id = Uuid::now_v7();
    insert(
        database,
        "shop_notes",
        &["id", "tenant_id", "org_id", "title"],
        vec![id.into(), tenant.as_uuid().into(), org.as_uuid().into(), title.into()],
    )
    .await;
    id
}

async fn trash(database: &Database, id: Uuid) {
    let update = Query::update()
        .table(Alias::new("shop_notes"))
        .value(Alias::new("deleted_at"), Expr::cust("CURRENT_TIMESTAMP"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    database.write().execute(&update).await.unwrap();
}

fn unique_conflicts(plan: &Value) -> usize {
    plan["conflicts"].as_array().unwrap().iter().filter(|c| c["code"] == json!("unique")).count()
}

#[tokio::test]
async fn gop_khach_khong_tinh_dong_trong_thung_rac_vao_unique() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        // Event của lượt tách: giao hết (gộp chờ hàng đợi của khách rỗng).
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let (a, north) = (tenant(&app, "a").await, tenant(&app, "a-north").await);

        // Nhánh đã tách có ghi chú sống "memo"; khách `a` có ghi chú sống cùng tên: gộp bị chặn.
        note(north.database(), north.id(), seeded.north, "memo").await;
        let kept = note(a.database(), a.id(), seeded.south, "memo").await;
        let root = OrgId::from_uuid(a.id().as_uuid());
        let plan =
            serde_json::to_value(service.plan(&merge(root), Language::En).await.unwrap()).unwrap();
        assert_eq!(unique_conflicts(&plan), 1, "{plan}");

        // Ghi chú của `a` vào thùng rác: không còn giữ tên, gộp chạy được; cả hai dòng có ở `a`.
        trash(a.database(), kept).await;
        let plan =
            serde_json::to_value(service.plan(&merge(root), Language::En).await.unwrap()).unwrap();
        assert_eq!(unique_conflicts(&plan), 0, "{plan}");
        let started = service.start(Actor::system(), &merge(root), None, false).await.unwrap();
        let run = service.run(started.id, "test").await.unwrap();
        assert_eq!(run.state, "done", "{}", serde_json::to_value(&run).unwrap());
        let a = tenant(&app, "a").await;
        assert_eq!(count(a.database(), "shop_notes", a.id()).await, 2);
    })
    .await
    .unwrap();
}
