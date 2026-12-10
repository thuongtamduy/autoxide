//! Cột khai sealed khi tách khách: chữ trơn bị từ chối rõ, chuỗi rỗng thì tách như thường.

use super::*;

/// Cột khai sealed mà dòng mang chữ trơn (ghi thẳng vào database): lượt tách dừng với lỗi rõ, không chép im lặng sang
/// khách đích, không niêm phong hộ.
#[tokio::test]
async fn tach_tu_choi_chu_tron_o_cot_khai_sealed() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let plain = Query::update()
            .table(Alias::new("shop_items"))
            .value(Alias::new("secret"), "not-sealed")
            .and_where(Expr::col(Alias::new("name")).eq("teapot"))
            .to_owned();
        a.database().write().execute(&plain).await.unwrap();
        // Chuỗi rỗng ("không có secret", như OIDC public client) không bị coi là chữ trơn.
        let empty = Query::update()
            .table(Alias::new("shop_items"))
            .value(Alias::new("secret"), "")
            .and_where(Expr::col(Alias::new("name")).eq("kettle"))
            .to_owned();
        a.database().write().execute(&empty).await.unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let error = service.run(started.id, "test").await.unwrap_err();
        assert!(format!("{error:?}").contains("declared sealed"), "{error:?}");
    })
    .await
    .unwrap();
}

/// Cột khai sealed chỉ có chuỗi rỗng (không có secret): tách chạy xong như thường.
#[tokio::test]
async fn tach_nhan_chuoi_rong_o_cot_khai_sealed() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let a = tenant(&app, "a").await;
        let empty = Query::update()
            .table(Alias::new("shop_items"))
            .value(Alias::new("secret"), "")
            .to_owned();
        a.database().write().execute(&empty).await.unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let ended = service.run(started.id, "test").await.unwrap();
        assert_eq!(ended.state, "done", "{ended:?}");
    })
    .await
    .unwrap();
}
