//! Góc nhìn của khách về lượt tách / gộp của mình (`get_own`): bảng không xuất, bảng đi theo nó, hàng đợi job / event
//! không hiện. Chạy trên cả SQLite và Postgres.

use super::*;

/// Khách xem yêu cầu / lượt của chính mình (`get_own`): bảng module để ngoài bản xuất (`crew_member_roles`) không có số
/// dòng ở kế hoạch hay lượt chạy, tổng không tính nó; nhân sự nền tảng (`get`) thấy đủ.
#[tokio::test]
async fn khach_khong_thay_so_dong_bang_khong_xuat() {
    TestDatabase::run(async |test| {
        let mut crew = Crew::new(Some(ByName::roles()));
        crew.unexported.push("crew_member_roles");
        let app = crew_app(test, crew).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let has = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation| {
            let plan = relocation.plan.as_ref().unwrap();
            (
                plan.tables.iter().any(|table| table.table == "crew_member_roles"),
                relocation.tables.iter().any(|table| table.table == "crew_member_roles"),
                plan.rows,
            )
        };
        let staff = service.get(started.id).await.unwrap();
        let own = service.get_own(&crews.beta, started.id).await.unwrap();
        let (staff_plan, _, staff_rows) = has(&staff);
        let (own_plan, _, own_rows) = has(&own);
        assert!(staff_plan && !own_plan, "{own:?}");
        // Hàng đợi job / event: nhân sự nền tảng thấy, khách không (số việc chờ gồm job ẩn).
        let queues = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation| {
            relocation
                .plan
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .any(|table| table.policy == "must_be_empty")
        };
        assert!(queues(&staff) && !queues(&own), "{own:?}");
        assert_eq!(own_rows, staff_rows - 2, "the two member roles are not counted for the tenant");

        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let staff = service.get(started.id).await.unwrap();
        let own = service.get_own(&crews.beta, started.id).await.unwrap();
        assert!(has(&staff).1, "{staff:?}");
        assert!(!has(&own).1, "{own:?}");
    })
    .await
    .unwrap();
}

/// Bảng đi theo bảng không xuất cũng tự không xuất, không cần module khai: ẩn `crew_roles` thì `crew_role_perms` (đi
/// theo role) và `crew_perm_notes` (đi theo quyền, tầng hai) cũng không có số dòng trong góc nhìn của khách; ẩn
/// `crew_members` thì `crew_badges` (`referenced` bởi thành viên) cũng vậy. Nhân sự nền tảng thấy đủ.
#[tokio::test]
async fn bang_di_theo_bang_khong_xuat_cung_an() {
    for (hidden, follows) in [
        ("crew_roles", ["crew_role_perms", "crew_perm_notes"].as_slice()),
        ("crew_members", ["crew_badges"].as_slice()),
    ] {
        TestDatabase::run(async |test| {
            let mut crew = Crew::new(Some(ByName::roles()));
            crew.unexported.push(hidden);
            let app = crew_app(test, crew).await;
            let crews = crews(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let merge = merge_beta(crews.alpha.id());
            let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
            let listed = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation,
                          table: &str| {
                relocation.plan.as_ref().unwrap().tables.iter().any(|row| row.table == table)
            };
            let staff = service.get(started.id).await.unwrap();
            let own = service.get_own(&crews.beta, started.id).await.unwrap();
            for table in std::iter::once(&hidden).chain(follows) {
                assert!(listed(&staff, table), "{table}: {staff:?}");
                assert!(!listed(&own, table), "{hidden} hides {table}: {own:?}");
            }
            assert!(listed(&own, "crew_rules"), "an unrelated table stays: {own:?}");
        })
        .await
        .unwrap();
    }
}
