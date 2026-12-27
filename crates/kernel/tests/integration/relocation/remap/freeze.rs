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

/// Khách khác của database đích giữ dòng cùng khoá chính với dòng sắp sang (bản sao giữ lại khi tách) — khoá một cột
/// (`crew_roles`) lẫn khoá ghép không gồm `tenant_id` (`crew_member_roles`): kế hoạch báo xung đột `taken`. Dòng đó xuất
/// hiện sau bước đóng băng (khách thứ ba ghi chen): bước chép kiểm trước khi ghi gì, lượt `failed` với
/// `tenancy.relocation_rows_refused`, các khách phục vụ lại (không đóng băng chờ người gỡ dòng của khách khác), đích chưa
/// có dòng nào; gỡ dòng đó rồi chạy lượt mới thì xong.
#[tokio::test]
async fn khoa_chinh_cua_khach_khac_o_dich_thi_bao_va_dung() {
    TestDatabase::run(async |test| {
        let app = crew_app_with(test, Crew::new(Some(ByName::roles())), &["gamma"]).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let other = tenant(&app, "gamma").await.id().as_uuid();
        let alpha = crews.alpha.database();
        // tenant-scope: test ghi / xoá dòng của một khách khác nêu rõ ở câu.
        let hold = async || {
            insert(
                alpha,
                "crew_roles",
                &["id", "tenant_id", "name"],
                vec![crews.viewer.into(), other.into(), "viewer".into()],
            )
            .await;
            insert(
                alpha,
                "crew_member_roles",
                &["tenant_id", "org_id", "member_id", "role_id"],
                vec![other.into(), other.into(), crews.watcher.into(), crews.viewer.into()],
            )
            .await;
        };
        let release = async || {
            for table in ["crew_member_roles", "crew_roles"] {
                let delete = Query::delete()
                    .from_table(Alias::new(table))
                    .and_where(Expr::col(Alias::new("tenant_id")).eq(other))
                    .to_owned();
                alpha.write().execute(&delete).await.unwrap();
            }
        };

        hold().await;
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        for table in ["crew_roles", "crew_member_roles"] {
            let taken = plan
                .conflicts
                .iter()
                .find(|conflict| conflict.table == table && conflict.code == "taken");
            assert_eq!(taken.map(|conflict| conflict.count), Some(1), "{table}: {plan:?}");
        }
        release().await;

        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let mut step = service.step(started.id, "test").await.unwrap();
        while step.state != "frozen" {
            step = service.step(started.id, "test").await.unwrap();
        }
        hold().await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("tenancy.relocation_rows_refused")),
            "{stopped:?}"
        );
        assert_eq!(count(alpha, "crew_members", crews.alpha.id()).await, 0);
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
        assert_eq!(tenant(&app, TARGET).await.status().as_str(), "active");

        release().await;
        // Event "lượt thất bại" chờ trong hàng đợi của khách: lượt mới chờ nó xong ở bước đóng băng.
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let again = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(again.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        assert_eq!(
            column_of(alpha, "crew_members", "role_id", crews.watcher).await,
            Some(crews.viewer)
        );
    })
    .await
    .unwrap();
}

/// Giá trị unique trên mọi khách (`crew_badges.code`) mà khách thứ ba của database đích giữ: kế hoạch báo `unique` với
/// câu nói đúng "dòng của database đích" (không phải "khách nhận đã có"); xuất hiện sau bước đóng băng thì lượt `failed`
/// với `tenancy.relocation_rows_refused`, các khách phục vụ lại, đích chưa có dòng nào.
#[tokio::test]
async fn unique_toan_cuc_cua_khach_thu_ba_thi_bao_va_dung() {
    TestDatabase::run(async |test| {
        let app = crew_app_with(test, Crew::new(Some(ByName::roles())), &["gamma"]).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let gamma = tenant(&app, "gamma").await;
        let alpha = crews.alpha.database();
        let coded = Query::update()
            .table(Alias::new("crew_badges"))
            .value(Alias::new("code"), "S-1")
            .and_where(Expr::col(Alias::new("id")).eq(crews.silver))
            .to_owned();
        crews.beta.database().write().execute(&coded).await.unwrap();
        // tenant-scope: test ghi dòng của khách thứ ba nêu rõ ở câu.
        let hold = async || {
            insert(
                alpha,
                "crew_badges",
                &["id", "tenant_id", "name", "code"],
                vec![
                    Uuid::now_v7().into(),
                    gamma.id().as_uuid().into(),
                    "bronze".into(),
                    "S-1".into(),
                ],
            )
            .await;
        };
        let release = async || {
            let delete = Query::delete()
                .from_table(Alias::new("crew_badges"))
                .and_where(Expr::col(Alias::new("tenant_id")).eq(gamma.id().as_uuid()))
                .to_owned();
            alpha.write().execute(&delete).await.unwrap();
        };

        hold().await;
        let plan = service.plan(&merge, Language::En).await.unwrap();
        let unique = plan
            .conflicts
            .iter()
            .find(|conflict| conflict.table == "crew_badges" && conflict.code == "unique");
        assert_eq!(unique.map(|conflict| conflict.count), Some(1), "{plan:?}");
        assert!(
            unique.is_some_and(|conflict| conflict.message.contains("unique across tenants")),
            "{plan:?}"
        );
        release().await;

        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let mut step = service.step(started.id, "test").await.unwrap();
        while step.state != "frozen" {
            step = service.step(started.id, "test").await.unwrap();
        }
        hold().await;
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(
            stopped
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("tenancy.relocation_rows_refused")),
            "{stopped:?}"
        );
        assert_eq!(count(alpha, "crew_members", crews.alpha.id()).await, 0);
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
        assert_eq!(tenant(&app, TARGET).await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Job của khách nhận mà worker đã nhận trước lúc `moving` (còn giữ, chưa xong) có thể ghi sau lần kiểm xung đột: bước
/// đóng băng chờ nó như mọi việc của khách. Hết giờ thì lượt `failed` trước khi chép gì, các khách phục vụ lại; job xong thì lượt mới
/// tới hết.
#[tokio::test]
async fn dong_bang_cho_job_khach_nhan_con_giu() {
    TestDatabase::run(async |test| {
        let app = crew_app(test, Crew::new(Some(ByName::roles()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let alpha = crews.alpha.database();
        let job = Uuid::now_v7();
        let now = autoxide_kernel::time::Timestamp::now();
        let held = Query::insert()
            .into_table(Alias::new("kernel_jobs"))
            .columns(
                [
                    "tenant_id",
                    "id",
                    "kind",
                    "payload",
                    "run_at",
                    "attempts",
                    "max_attempts",
                    "claimed_by",
                    "claimed_until",
                    "created_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                crews.alpha.id().as_uuid().into(),
                job.into(),
                "crew.work".into(),
                "{}".into(),
                now.into(),
                1.into(),
                3.into(),
                "busy-worker".into(),
                (now + jiff::SignedDuration::from_hours(1)).into(),
                now.into(),
            ])
            .to_owned();
        alpha.write().execute(&held).await.unwrap();

        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        let error = stopped.error.clone().unwrap_or_default();
        assert!(error.starts_with("tenancy.relocation_drain_timeout"), "{stopped:?}");
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
        assert_eq!(tenant(&app, TARGET).await.status().as_str(), "active");
        assert_eq!(count(alpha, "crew_members", crews.alpha.id()).await, 0);

        let finished = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("completed_at"), autoxide_kernel::time::Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(job))
            .to_owned();
        alpha.write().execute(&finished).await.unwrap();
        // Event `kernel.relocation_failed`: giao trước, lượt mới cũng rút hàng đợi.
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
    })
    .await
    .unwrap();
}
