//! Khách mới của lượt tách nằm ở `provisioning` từ bước chép tới bước chuyển: dựng nó bằng tay (`autoxide tenant
//! provision`) giữa chừng bị từ chối (`tenancy.relocation_in_progress`) — không gieo chen vào dữ liệu vừa chép, không
//! kích hoạt khách mới trước khi lượt tách chuyển xong. Lượt tách chạy tiếp bình thường; xong rồi thì gieo lại được.
//! Chạy trên cả SQLite và Postgres.

use super::*;
use autoxide_kernel::unstable::tenancy::TenantAdmin;

#[tokio::test]
async fn dung_khach_dich_cua_luot_tach_do_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let mut refused_in = Vec::new();
        loop {
            let step = service.step(started.id, "test").await.unwrap();
            if step.state == "done" {
                break;
            }
            // Khách mới có từ bước chép; tới hết bước dọn lượt tách vẫn dở.
            if step.state == "frozen" {
                continue;
            }
            let before = admin.get("a-north").await.unwrap().status;
            let refused = admin.provision(Actor::system(), "a-north").await.unwrap_err();
            assert_eq!(refused.code(), "tenancy.relocation_in_progress", "{}", step.state);
            assert_eq!(
                admin.get("a-north").await.unwrap().status,
                before,
                "provisioning changes nothing during the split ({})",
                step.state
            );
            refused_in.push(step.state.clone());
        }
        assert_eq!(refused_in, ["copied", "verified", "switched", "cleaned"]);
        let north = tenant(&app, "a-north").await;
        assert_eq!(admin.get("a-north").await.unwrap().status, "active");
        assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
        // Lượt tách xong: gieo lại khách mới (đã `active`) được như mọi khách.
        let again = admin.provision(Actor::system(), "a-north").await.unwrap();
        assert_eq!(again.status, "active");
        assert_eq!(count(north.database(), "shop_items", north.id()).await, 2);
    })
    .await
    .unwrap();
}

/// Placement đích tụt lại sau schema trước bước chuyển: lượt dừng để chạy tiếp, không mở khách mới ở đó.
#[tokio::test]
async fn placement_dich_tut_lai_thi_luot_tach_cho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let schema = async |state: &str| {
            let update = Query::update()
                .table(Alias::new("kernel_placements"))
                .value(Alias::new("schema_state"), state)
                .and_where(Expr::col(Alias::new("name")).eq("spare"))
                .to_owned();
            app.database().write().execute(&update).await.unwrap();
        };
        let run =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap().id;
        while service.step(run, "test").await.unwrap().state != "verified" {}
        schema("behind").await;
        let refused = service.step(run, "test").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_placement_behind");
        assert_eq!(service.get(run).await.unwrap().state, "verified");
        schema("ready").await;
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a-north").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}
