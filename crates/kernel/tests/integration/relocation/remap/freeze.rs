//! `merge_remap` ở bước đóng băng: hook lỗi, xung đột xuất hiện sau kế hoạch, dòng ở lại trỏ dòng được ánh xạ. Chạy
//! trên cả SQLite và Postgres.

use super::*;

/// Hook lỗi ở bước đóng băng (database của nó…): lỗi của bước, lượt không thành `failed`, chạy lại thì tiếp.
#[tokio::test]
async fn hook_loi_o_buoc_dong_bang_thi_chay_lai() {
    TestDatabase::run(async |test| {
        let remap = ByName::roles();
        let app = crew_app(test, Crew::new(Some(remap.clone()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        remap.down.store(true, Ordering::SeqCst);
        let mut failed = None;
        for _ in 0..10 {
            match service.step(started.id, "test").await {
                Ok(step) => assert_ne!(step.state, "failed", "{step:?}"),
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        assert!(failed.is_some(), "the freeze step reports the hook's error");
        assert_ne!(service.get(started.id).await.unwrap().state, "failed");
        remap.down.store(false, Ordering::SeqCst);
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let alpha = crews.alpha.database();
        assert_eq!(
            column_of(alpha, "crew_members", "role_id", crews.boss).await,
            Some(crews.alpha_admin)
        );
    })
    .await
    .unwrap();
}

/// Khách nhận ghi được tới lúc đóng băng: luật nó tạo sau kế hoạch trùng luật (đã viết lại) sắp sang thì bước đóng băng
/// tính lại xung đột và dừng lượt trước khi chép gì, hai khách phục vụ lại — không để bước kiểm lệch mãi.
#[tokio::test]
async fn xung_dot_moi_sau_ke_hoach_thi_dong_bang_dung_luot() {
    TestDatabase::run(async |test| {
        let mut crew = Crew::new(Some(ByName::roles()));
        crew.references.push(("crew_rules", "role_id"));
        let app = crew_app(test, crew).await;
        let crews = crews(&app).await;
        rule(crews.beta.database(), crews.beta.id(), crews.beta_admin).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        rule(crews.alpha.database(), crews.alpha.id(), crews.alpha_admin).await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped.error.as_deref().is_some_and(|error| error.contains("appeared after the plan")),
            "{stopped:?}"
        );
        assert!(stopped.tables.is_empty(), "nothing copied: {stopped:?}");
        assert_eq!(count(crews.alpha.database(), "crew_members", crews.alpha.id()).await, 0);
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
        assert_eq!(tenant(&app, TARGET).await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Lượt gộp không chạm dòng được ánh xạ cũng được bước đóng băng kiểm lại: khách nhận tạo role `viewer` sau kế hoạch
/// (trùng tên `viewer` sắp sang) thì lượt dừng. Còn phiên (`ephemeral`) khách bị gộp tạo sau kế hoạch, trỏ tới thành
/// viên sắp đi, không chặn: bước dọn xoá nó cùng khách.
#[tokio::test]
async fn dong_bang_kiem_lai_xung_dot_cua_moi_luot_gop() {
    TestDatabase::run(async |test| {
        let app = crew_app(test, Crew::new(Some(ByName::roles()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        role(crews.alpha.database(), crews.alpha.id(), "viewer", &[]).await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped.error.as_deref().is_some_and(|error| error.contains("appeared after the plan")),
            "{stopped:?}"
        );
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
    })
    .await
    .unwrap();

    TestDatabase::run(async |test| {
        let app = crew_app(test, Crew::new(Some(ByName::roles()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        insert(
            crews.beta.database(),
            "crew_sessions",
            &["id", "tenant_id", "member_id"],
            vec![Uuid::now_v7().into(), crews.beta.id().as_uuid().into(), crews.boss.into()],
        )
        .await;
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(count(crews.beta.database(), "crew_sessions", crews.beta.id()).await, 0);
        assert_eq!(count(crews.alpha.database(), "crew_sessions", crews.alpha.id()).await, 0);
    })
    .await
    .unwrap();
}

/// Dòng ở lại trỏ role được ánh xạ (role đó không sang mà bước dọn vẫn xoá nó ở khách bị gộp): bảng không giữ
/// (`ephemeral`) thì bước dọn xoá nó trước, kế hoạch không chặn và lượt xong; bảng luật bắt giữ thì dòng đó còn sau bước
/// dọn, kế hoạch báo xung đột `reference` — không để bước dọn lỗi khoá ngoại mãi.
#[tokio::test]
async fn dong_o_lai_tro_dong_duoc_anh_xa() {
    for retained in [false, true] {
        TestDatabase::run(async |test| {
            let mut crew = Crew::new(Some(ByName::roles()));
            if retained {
                crew.retained.push("crew_role_views");
            }
            let app = crew_app(test, crew).await;
            let crews = crews(&app).await;
            insert(
                crews.beta.database(),
                "crew_role_views",
                &["id", "tenant_id", "role_id"],
                vec![
                    Uuid::now_v7().into(),
                    crews.beta.id().as_uuid().into(),
                    crews.beta_admin.into(),
                ],
            )
            .await;
            let service = app.api::<TenantRelocations>().unwrap();
            let merge = merge_beta(crews.alpha.id());
            let plan = service.plan(&merge, Language::En).await.unwrap();
            let flagged = plan.conflicts.iter().any(|conflict| {
                conflict.table == "crew_role_views" && conflict.code == "reference"
            });
            assert_eq!(flagged, retained, "{plan:?}");
            assert_eq!(plan.ready, !retained, "{plan:?}");
            if !retained {
                let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
                let done = service.run(started.id, "test").await.unwrap();
                assert_eq!(done.state, "done", "{done:?}");
                assert_eq!(
                    count(crews.beta.database(), "crew_role_views", crews.beta.id()).await,
                    0
                );
            }
        })
        .await
        .unwrap();
    }
}

/// Dòng ở lại (`ephemeral`, KHÔNG cascade) khách bị gộp tạo sau kế hoạch, trỏ role sắp đi: bước đóng băng không chặn,
/// bước dọn xoá bảng không giữ trước bảng đã đi nên không lỗi khoá ngoại; lượt xong.
#[tokio::test]
async fn dong_o_lai_khong_cascade_tao_sau_ke_hoach_khong_chan_buoc_don() {
    TestDatabase::run(async |test| {
        let app = crew_app(test, Crew::new(Some(ByName::roles()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        insert(
            crews.beta.database(),
            "crew_role_views",
            &["id", "tenant_id", "role_id"],
            vec![Uuid::now_v7().into(), crews.beta.id().as_uuid().into(), crews.viewer.into()],
        )
        .await;
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(count(crews.beta.database(), "crew_role_views", crews.beta.id()).await, 0);
        assert_eq!(count(crews.beta.database(), "crew_roles", crews.beta.id()).await, 0);
    })
    .await
    .unwrap();
}
