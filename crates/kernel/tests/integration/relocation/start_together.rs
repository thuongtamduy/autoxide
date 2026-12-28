//! Nhiều lệnh bắt đầu cùng lúc trên một khách (bấm đúp, client gửi lại, hai người cùng làm): đúng một lượt được lập, các
//! lệnh khác bị từ chối ngay, và lượt được lập chạy tới xong. Tách, gộp, dời giữa placement chặn lẫn nhau. Chạy trên cả
//! SQLite và Postgres.

use super::*;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin, TenantMoves};

/// Số lượt tách / gộp chưa xong trong sổ.
async fn unfinished(app: &TestApp) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new("kernel_relocations"))
        .and_where(Expr::col(Alias::new("state")).is_not_in(["requested", "done", "failed"]))
        .to_owned();
    app.database().write().query_one(&select).await.unwrap().unwrap().try_get("", "n").unwrap()
}

#[tokio::test]
async fn nhieu_lenh_tach_cung_luc_chi_mot_luot_duoc_lap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let start =
            || async { service.start(Actor::system(), &split(seeded.north), None, false).await };
        let (a, b, c, d) = tokio::join!(start(), start(), start(), start());
        let (won, lost): (Vec<_>, Vec<_>) = [a, b, c, d].into_iter().partition(Result::is_ok);
        assert_eq!(won.len(), 1, "exactly one start wins: {won:?} {lost:?}");
        for refused in lost {
            assert_eq!(refused.unwrap_err().code(), "tenancy.relocation_in_progress");
        }
        assert_eq!(unfinished(&app).await, 1);
        let id = won.into_iter().next().unwrap().unwrap().id;
        assert_eq!(service.run(id, "test").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        assert_eq!(tenant(&app, "a-north").await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Lượt gộp khoá cả khách nhận: tách khách nhận và gộp khách khác vào nó cùng lúc thì chỉ một bên qua, dù khách nguồn
/// của hai lượt khác nhau.
#[tokio::test]
async fn tach_khach_nhan_va_gop_vao_no_cung_luc_chi_mot_ben_qua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let first =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        assert_eq!(service.run(first.id, "test").await.unwrap().state, "done");
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let root = OrgId::from_uuid(tenant(&app, "a").await.id().as_uuid());
        let mut south = split(seeded.south);
        south.slug = Some("a-south".to_owned());
        let back = merge(root);
        let (split_south, merge_north) = tokio::join!(
            service.start(Actor::system(), &south, None, false),
            service.start(Actor::system(), &back, None, false),
        );
        assert!(split_south.is_ok() != merge_north.is_ok(), "{split_south:?} {merge_north:?}");
        let (won, lost) = match (split_south, merge_north) {
            (Ok(won), Err(lost)) | (Err(lost), Ok(won)) => (won, lost),
            other => panic!("{other:?}"),
        };
        assert_eq!(lost.code(), "tenancy.relocation_in_progress");
        assert_eq!(service.run(won.id, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Dời giữa placement và tách cùng một khách: lượt nào ghi trước thì lượt kia bị từ chối, theo cả hai thứ tự và khi chạy
/// cùng lúc.
#[tokio::test]
async fn doi_va_tach_cung_mot_khach_chan_lan_nhau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let moves = app.api::<TenantMoves>().unwrap();
        let input = split(seeded.north);
        let (split_a, move_a) = tokio::join!(
            service.start(Actor::system(), &input, None, false),
            moves.start(Actor::system(), "a", "spare", false, false),
        );
        assert!(split_a.is_ok() != move_a.is_ok(), "{split_a:?} {move_a:?}");
        if split_a.is_err() {
            moves.abort("a").await.unwrap();
            service.start(Actor::system(), &input, None, false).await.unwrap();
        }
        // Lượt tách đã lập (khách còn `active`): dời bị từ chối, cả dry run lẫn chạy thật.
        assert_eq!(tenant(&app, "a").await.status().as_str(), "active");
        let refused = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(
            plan.blocking.iter().any(|blocker| blocker.code == "tenancy.relocation_in_progress"),
            "{plan:?}"
        );
    })
    .await
    .unwrap();
}

/// Hai người nền tảng cùng thực hiện một yêu cầu của khách: một lượt.
#[tokio::test]
async fn hai_nguoi_cung_thuc_hien_mot_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let a = tenant(&app, "a").await;
        let input = split(seeded.north);
        let asked = service.request(Actor::system(), &a, input.clone()).await.unwrap();
        let approve = || service.start(Actor::system(), &input, Some(asked.id), false);
        let (one, two) = tokio::join!(approve(), approve());
        assert!(one.is_ok() != two.is_ok(), "{one:?} {two:?}");
        let refused = one.err().or(two.err()).unwrap();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        assert_eq!(unfinished(&app).await, 1);
        assert_eq!(service.run(asked.id, "test").await.unwrap().state, "done");
        // Đã xong: không thực hiện lại được.
        let again = service.start(Actor::system(), &input, Some(asked.id), false).await;
        assert!(again.is_err());
        assert_eq!(service.get(asked.id).await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Slug của khách mới được giữ từ lúc lập lượt: người khác không tạo được khách trùng slug trong lúc lượt chưa chép, và
/// lượt tách chạy tới xong.
#[tokio::test]
async fn slug_cua_khach_moi_duoc_giu_tu_luc_lap_luot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let seeded = seed(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let started =
            service.start(Actor::system(), &split(seeded.north), None, false).await.unwrap();
        let taken = admin
            .create(Actor::system(), NewTenant::new("a-north".to_owned(), "Other".to_owned()))
            .await;
        assert_eq!(taken.unwrap_err().code(), "tenant_slug_taken");
        assert_eq!(service.run(started.id, "test").await.unwrap().state, "done");
        assert_eq!(tenant(&app, "a-north").await.id().as_uuid(), seeded.north.as_uuid());
    })
    .await
    .unwrap();
}
