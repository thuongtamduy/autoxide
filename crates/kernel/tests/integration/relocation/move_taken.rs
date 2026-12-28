//! Dời khách vào database đang giữ dòng cùng khoá của khách khác (bản chép khi tách giữ nguyên ID, bảng có khoá chính chỉ
//! gồm `id`): dry run nêu bảng, chạy thật bị từ chối trước khi khách ngừng phục vụ; dòng đó xuất hiện sau kế hoạch thì
//! lượt dời tự huỷ và khách phục vụ lại. Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::unstable::tenancy::TenantMoves;

/// Dòng `shop_contacts` của khách `owner` với khoá `id` ở `database`.
async fn contact(database: &Database, id: Uuid, owner: Uuid) {
    let columns = ["id", "tenant_id", "email"];
    let values = vec![id.into(), owner.into(), "an@example.com".into()];
    insert(database, "shop_contacts", &columns, values).await;
}

/// Khoá của dòng `shop_contacts` của khách `tenant`.
pub(super) async fn contact_of(database: &Database, tenant: TenantId) -> Uuid {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("shop_contacts"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "id").unwrap()
}

/// Database của placement `spare` (tách `south` sang đó).
pub(super) async fn spare(app: &TestApp, seeded: &Seeded) -> Database {
    let service = app.api::<TenantRelocations>().unwrap();
    let mut south = split(seeded.south);
    south.slug = Some("a-south".to_owned());
    let started = service.start(Actor::system(), &south, None, false).await.unwrap();
    assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
    tenant(app, "a-south").await.database().clone()
}

#[tokio::test]
async fn doi_vao_noi_khach_khac_giu_cung_khoa_bi_chan_o_dry_run() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = spare(&app, &seeded).await;
        let a = tenant(&app, "a").await;
        let id = contact_of(a.database(), a.id()).await;
        contact(&spare, id, seeded.south.as_uuid()).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        let blocker = plan
            .blocking
            .iter()
            .find(|blocker| blocker.code == "tenant_move_rows_refused")
            .unwrap_or_else(|| panic!("{plan:?}"));
        assert!(blocker.message.contains("shop_contacts"), "{blocker:?}");
        let refused = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_move_rows_refused");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_cung_khoa_xuat_hien_sau_ke_hoach_thi_luot_doi_tu_huy() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let spare = spare(&app, &seeded).await;
        let a = tenant(&app, "a").await;
        let main = a.database().clone();
        let before = dump(&main, a.id()).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        let id = contact_of(&main, a.id()).await;
        contact(&spare, id, seeded.south.as_uuid()).await;
        let ended = moves.run(moving.id, "test").await.unwrap();
        assert_eq!(ended.state, "aborted", "{ended:?}");
        let error = ended.error.clone().unwrap_or_default();
        assert!(error.contains("shop_contacts"), "{ended:?}");
        let after = tenant(&app, "a").await;
        assert_eq!(after.status().as_str(), "active");
        assert_eq!(dump(&main, after.id()).await, before);
        // Dòng của khách kia còn nguyên, không dòng nào của `a` nằm lại ở đích.
        assert_eq!(
            count(&spare, "shop_contacts", TenantId::from_uuid(seeded.south.as_uuid())).await,
            1
        );
        assert_eq!(count(&spare, "shop_contacts", after.id()).await, 0);
        assert_eq!(count(&spare, "shop_items", after.id()).await, 0);
    })
    .await
    .unwrap();
}

/// Huỷ lượt dời mà hỏng giữa chừng: lượt được trả ngay, gọi lại không phải đợi hết hạn lease.
#[tokio::test]
async fn huy_luot_doi_hong_thi_goi_lai_duoc_ngay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        seed(&app).await;
        let moves = app.api::<TenantMoves>().unwrap();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap().id;
        app.skip_move_wait().await.unwrap();
        assert_eq!(moves.step(moving, "test").await.unwrap().state, "copied");
        // Không mở lại được khách: transaction cuối của lần huỷ hỏng.
        leftovers::stuck(app.database(), "UPDATE ON kernel_tenants", true).await;
        moves.abort("a").await.unwrap_err();
        leftovers::stuck(app.database(), "UPDATE ON kernel_tenants", false).await;
        assert_eq!(moves.abort("a").await.unwrap().state, "aborted");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}
