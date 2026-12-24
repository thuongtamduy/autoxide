//! Thành viên của một nút (`PermissionHolders::members`): ở chính nút, cả nhánh, gốc (cột NULL); role nào cũng tính
//! (kể cả role cấm, chờ MFA, đủ điều kiện chưa kích hoạt); quyền kế thừa không làm ai thành thành viên; tài khoản khoá,
//! người dùng cuối, tài khoản dịch vụ; hai khách tách biệt; nút không có; khách tạm khoá; phân trang. Cả hai database.

use super::*;
use autoxide_kernel::unstable::access::MemberQuery;

pub(super) fn provider(services: &Services) -> crate::holders::Holders {
    crate::holders::Holders {
        roles: services.roles.clone(),
        guardrails: crate::testing::guardrails(services),
    }
}

/// Mọi thành viên theo `query`, đọc từng trang `limit` người (tăng dần theo id).
async fn all_members(tenant: &TenantContext, query: MemberQuery, limit: u32) -> Vec<Holder> {
    let mut found = Vec::new();
    let mut page = PageRequest::first(limit, Order::Asc);
    loop {
        let got = crate::holders::members(tenant, &query, &page).await.unwrap();
        assert!(got.data.len() <= limit as usize);
        found.extend(got.data.iter().copied());
        match got.data.last() {
            Some(last) if got.pagination.next_cursor.is_some() => {
                page = PageRequest::first(limit, Order::Asc).after(last.user_id);
            }
            _ => break,
        }
    }
    found
}

pub(super) async fn member_ids(tenant: &TenantContext, query: MemberQuery) -> BTreeSet<Uuid> {
    all_members(tenant, query, 50).await.into_iter().map(|h| h.user_id).collect()
}

#[tokio::test]
async fn thanh_vien_o_nut_ca_nhanh_va_goc() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        // gốc → a → a1; gốc → b.
        let units = tree(&services, tenant.id(), &[0, 1, 0]).await;
        let (root, a, a1, b) = (units[0], units[1], units[2], units[3]);
        let plain = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let wide = make_role(&tenant, role(&[("notes.read", "tenant")])).await;
        let banned = make_role(&tenant, role(&[("notes.read", "deny")])).await;
        let mfa = make_role(&tenant, RoleSpec { rules: &[("notes.read", "unit")], mfa: true, all: false })
            .await;
        let admin = make_role(&tenant, RoleSpec { rules: &[], mfa: false, all: true }).await;
        let (u_a, u_ban, u_mfa, u_elig, u_a1, u_b, u_root_null, u_root, u_wide) = (
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
            person(&tenant).await,
        );
        member(&tenant, u_a, plain, Some(a), false, None).await;
        // Hai membership ở cùng nút: một dòng kết quả.
        member(&tenant, u_a, wide, Some(a), false, None).await;
        member(&tenant, u_ban, banned, Some(a), false, None).await;
        member(&tenant, u_mfa, mfa, Some(a), false, None).await;
        member(&tenant, u_elig, plain, Some(a), true, None).await;
        member(&tenant, u_a1, plain, Some(a1), false, None).await;
        member(&tenant, u_b, plain, Some(b), false, None).await;
        member(&tenant, u_root_null, admin, None, false, None).await;
        member(&tenant, u_root, plain, Some(root), false, None).await;
        // Role cả khách ở b: giữ quyền ở a (kế thừa) nhưng không phải thành viên của a.
        member(&tenant, u_wide, wide, Some(b), false, None).await;

        assert_eq!(
            member_ids(&tenant, MemberQuery::new(a)).await,
            set(&[u_a, u_ban, u_mfa, u_elig]),
            "ở chính nút: role nào cũng tính, không kế thừa"
        );
        assert_eq!(
            member_ids(&tenant, MemberQuery::new(a).including_below()).await,
            set(&[u_a, u_ban, u_mfa, u_elig, u_a1])
        );
        assert_eq!(member_ids(&tenant, MemberQuery::new(a1)).await, set(&[u_a1]));
        assert_eq!(member_ids(&tenant, MemberQuery::new(b)).await, set(&[u_b, u_wide]));
        assert_eq!(
            member_ids(&tenant, MemberQuery::new(root)).await,
            set(&[u_root_null, u_root]),
            "gốc: cột NULL và id gốc như nhau; quyền toàn khách không làm ai thành thành viên của nút khác"
        );
        assert_eq!(
            member_ids(&tenant, MemberQuery::new(root).including_below()).await,
            set(&[u_a, u_ban, u_mfa, u_elig, u_a1, u_b, u_root_null, u_root, u_wide]),
        );
        // Người giữ quyền ở a (kế thừa) khác thành viên của a.
        assert!(ids(&services, &tenant, HolderQuery::new(NOTES_READ, a)).await.contains(&u_wide));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thanh_vien_bo_tai_khoan_khoa_nguoi_dung_cuoi_va_dich_vu() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0]).await;
        let a = units[1];
        let plain = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let staff = person(&tenant).await;
        let locked = make_user(&tenant, "staff", "person", true).await;
        let customer = make_user(&tenant, "end_user", "person", false).await;
        let robot = make_user(&tenant, "staff", "service", false).await;
        for user in [staff, locked, customer, robot] {
            member(&tenant, user, plain, Some(a), false, None).await;
        }
        assert_eq!(
            all_members(&tenant, MemberQuery::new(a), 10).await,
            vec![Holder::new(staff, HolderKind::Person)]
        );
        let with_robot =
            all_members(&tenant, MemberQuery::new(a).with_service_accounts(), 10).await;
        assert_eq!(
            with_robot,
            vec![Holder::new(staff, HolderKind::Person), Holder::new(robot, HolderKind::Service)]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thanh_vien_hai_khach_tach_biet_nut_la_va_khach_tam_khoa() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let a = services.tenant.clone();
        let b = other_tenant(&services);
        let root_a = tree(&services, a.id(), &[]).await[0];
        let units_b = tree(&services, b.id(), &[0]).await;
        let role_a = make_role(&a, role(&[("notes.read", "unit")])).await;
        let role_b = make_role(&b, role(&[("notes.read", "unit")])).await;
        let mine = person(&a).await;
        member(&a, mine, role_a, None, false, None).await;
        let theirs = person(&b).await;
        member(&b, theirs, role_b, None, false, None).await;
        let theirs_unit = person(&b).await;
        member(&b, theirs_unit, role_b, Some(units_b[1]), false, None).await;
        assert_eq!(member_ids(&a, MemberQuery::new(root_a).including_below()).await, set(&[mine]));
        assert_eq!(
            member_ids(&b, MemberQuery::new(root_of(b.id())).including_below()).await,
            set(&[theirs, theirs_unit])
        );
        // Nút của khách kia, gốc của khách kia, nút không có: 404, không lộ người của khách đó.
        let page = PageRequest::first(10, Order::Asc);
        for unit in [units_b[1], root_of(b.id()), OrgId::from_uuid(Uuid::now_v7())] {
            for query in [MemberQuery::new(unit), MemberQuery::new(unit).including_below()] {
                let error = crate::holders::members(&a, &query, &page).await.unwrap_err();
                assert_eq!(error.code(), "org_not_found");
            }
        }
        // Khách tạm khoá: lỗi như request.
        let suspended = TenantContext::new(
            a.id(),
            "default",
            "Default",
            TenantStatus::Suspended,
            MAIN_PLACEMENT,
            services.database.clone(),
        );
        let error = crate::holders::members(&suspended, &MemberQuery::new(root_a), &page)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "tenant_suspended");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thanh_vien_phan_trang_va_ban_cai_module() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0]).await;
        let a = units[1];
        let plain = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let mut people = Vec::new();
        for _ in 0..5 {
            let user = person(&tenant).await;
            member(&tenant, user, plain, Some(a), false, None).await;
            people.push(user);
        }
        let query = MemberQuery::new(a);
        let first =
            crate::holders::members(&tenant, &query, &PageRequest::first(2, Order::Asc).counted())
                .await
                .unwrap();
        assert_eq!(first.pagination.total, Some(5));
        assert_eq!(first.data.iter().map(|h| h.user_id).collect::<Vec<_>>(), people[..2]);
        let walked: Vec<Uuid> =
            all_members(&tenant, query, 2).await.into_iter().map(|h| h.user_id).collect();
        assert_eq!(walked, people);
        let newest = crate::holders::members(&tenant, &query, &PageRequest::first(2, Order::Desc))
            .await
            .unwrap();
        assert_eq!(
            newest.data.iter().map(|h| h.user_id).collect::<Vec<_>>(),
            vec![people[4], people[3]]
        );
        let page = provider(&services)
            .members(&tenant, &query, &PageRequest::first(10, Order::Asc))
            .await
            .unwrap();
        assert_eq!(page.data.len(), 5);
    })
    .await
    .unwrap();
}

/// Kế hoạch câu trang thành viên: câu con lọc nút đi theo `auth_user_role_org_user_idx` (chỉ đọc index), không quét cả
/// bảng. SQLite đi câu ngoài theo khoá của `auth_user`, không sắp lại. Postgres (dựng sẵn dữ liệu rồi `ANALYZE` như
/// `list_plan_tests`) thấy nút có ít membership nên đọc tập khớp từ index rồi sắp nó — tập đó là số membership của
/// nút, không phải cả khách, như `membership_theo_nhanh_khong_sap_lai`.
#[tokio::test]
async fn thanh_vien_di_theo_index_khong_sap_lai() {
    use crate::list_plan_tests::{Values, plan, seed};
    use autoxide_kernel::config::DatabaseBackend;
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0]).await;
        let a = units[1];
        let plain = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let user = person(&tenant).await;
        member(&tenant, user, plain, Some(a), false, None).await;
        let database = autoxide_testkit::all_tenants(app.database());
        let values = Values {
            tenant: tenant.id().as_uuid(),
            role: plain,
            orgs: vec![a.as_uuid(), a.as_uuid()],
        };
        if test.backend() == DatabaseBackend::Postgres {
            seed(&database, &values).await;
        }
        // Câu chạy trên kết nối của app (bên đo câu gắn ở đó), không trên kết nối riêng của `Services`.
        let observed = app.default_tenant();
        for query in [MemberQuery::new(a), MemberQuery::new(a).including_below()] {
            let (page, statements) = app
                .statements(crate::holders::members(
                    &observed,
                    &query,
                    &PageRequest::first(20, Order::Asc),
                ))
                .await;
            assert_eq!(page.unwrap().data.len(), 1);
            let list = statements
                .iter()
                .find(|sql| sql.contains("FROM \"auth_user\"") && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            // Nút ít membership: `IN` (đi từ tập khớp), không `EXISTS` tương quan (đi qua tài khoản của cả khách).
            assert!(!list.contains("EXISTS"), "{list}");
            let plan = plan(&database, test.backend(), &values, list).await;
            let message = format!("{:?} {query:?}: {list}\n{plan:#?}", test.backend());
            assert!(
                plan.iter().all(|line| !line.contains("Seq Scan on auth_user")
                    && line.trim() != "SCAN auth_user"
                    && line.trim() != "SCAN auth_user_role"),
                "{message}"
            );
            assert!(
                plan.iter().any(|line| line.contains("auth_user_role_org_user_idx")),
                "{message}"
            );
            if test.backend() == DatabaseBackend::Sqlite {
                assert!(plan.iter().all(|line| !line.contains("TEMP B-TREE")), "{message}");
            }
        }
    })
    .await
    .unwrap();
}

/// Thành viên của một nút, tập membership nhỏ rồi lớn (thêm 1000 membership của tài khoản đã khoá — không ai được liệt
/// kê thêm): danh sách, cursor hai chiều và `total` giống nhau; tập nhỏ dùng `IN`, tập lớn — và gốc, luôn — dùng
/// `EXISTS` tương quan, SQLite không dựng danh sách của câu con cho mỗi trang (không `LIST SUBQUERY`).
#[tokio::test]
async fn thanh_vien_tap_nho_va_lon_cursor_hai_chieu_goc_luon_exists() {
    use crate::list_plan_tests::{Values, plan};
    use autoxide_kernel::config::DatabaseBackend;
    use autoxide_kernel::pagination::Page;
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app(test).await;
        let tenant = app.default_tenant();
        let root = root_of(tenant.id());
        let unit = tree(&services, tenant.id(), &[0]).await[1];
        let plain = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let query = MemberQuery::new(unit);
        let before = 0;
        let mut people = Vec::new();
        for index in 0..6 {
            let user = person(&tenant).await;
            // Một người hai role ở nút (không lặp trong danh sách).
            let at = Some(unit);
            member(&tenant, user, plain, at, false, None).await;
            if index == 0 {
                let other = make_role(&tenant, role(&[("notes.write", "unit")])).await;
                member(&tenant, user, other, at, false, None).await;
            }
            people.push(user);
        }
        let ids = |page: Page<Holder>| page.data.iter().map(|h| h.user_id).collect::<Vec<_>>();
        let database = autoxide_testkit::all_tenants(app.database());
        let values = Values { tenant: tenant.id().as_uuid(), role: plain, orgs: vec![] };
        for large in [false, true] {
            if large {
                // 1000 tài khoản đã khoá (không bao giờ được liệt kê), mỗi người một membership ở nút.
                let key = TenantKey::new(tenant.id());
                let mut random = autoxide_testkit::bench_seed::Pseudo::new(7);
                let now = Timestamp::now();
                let users: Vec<UserRow> = (0..1000)
                    .map(|index| UserRow {
                        // Sau mọi người ở trên theo id: tập còn lại sau cursor của các trang dưới vẫn lớn.
                        id: Uuid::now_v7(),
                        disabled_at: Some(now),
                        ..crate::bench_seed::user(key, index, "-", now, &mut random)
                    })
                    .collect();
                let roles = users.iter().map(|user| UserRoleRow {
                    id: Uuid::now_v7(),
                    tenant_id: key,
                    user_id: user.id,
                    role_id: plain,
                    org_id: Some(unit.as_uuid()),
                    created_at: now,
                    conditions: None,
                    eligible: false,
                });
                let roles: Vec<UserRoleRow> = roles.collect();
                let write = tenant.db().begin_write().await.unwrap();
                write.insert_many(users).exec().await.unwrap();
                write.insert_many(roles).exec().await.unwrap();
                write.commit().await.unwrap();
            }
            let all: Vec<Uuid> =
                all_members(&tenant, query, 2).await.into_iter().map(|h| h.user_id).collect();
            assert_eq!(all.len(), before + 6, "large={large}");
            assert_eq!(all[before..], people[..]);
            let page = |order, cursor| PageRequest::first(2, order).after(cursor);
            let down = crate::holders::members(&tenant, &query, &page(Order::Desc, people[4]))
                .await
                .unwrap();
            assert_eq!(ids(down), vec![people[3], people[2]]);
            let up = crate::holders::members(&tenant, &query, &page(Order::Asc, people[1]))
                .await
                .unwrap();
            assert_eq!(ids(up), vec![people[2], people[3]]);
            let counted = crate::holders::members(
                &tenant,
                &query,
                &PageRequest::first(2, Order::Asc).counted(),
            )
            .await
            .unwrap();
            assert_eq!(counted.pagination.total, Some((before + 6) as u64));

            let (found, statements) = app
                .statements(crate::holders::members(&tenant, &query, &page(Order::Asc, people[0])))
                .await;
            assert_eq!(found.unwrap().data.len(), 2);
            let list = statements
                .iter()
                .find(|sql| sql.contains("FROM \"auth_user\"") && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{statements:#?}"));
            assert_eq!(list.contains("EXISTS"), large, "{list}");
            if large && test.backend() == DatabaseBackend::Sqlite {
                let plan = plan(&database, test.backend(), &values, list).await;
                let message = format!("{list}\n{plan:#?}");
                assert!(plan.iter().all(|line| !line.contains("LIST SUBQUERY")), "{message}");
                assert!(plan.iter().all(|line| line.trim() != "SCAN auth_user_role"), "{message}");
            }
        }
        // Gốc: luôn `EXISTS`, kể cả khi ít người.
        let (found, statements) = app
            .statements(crate::holders::members(
                &tenant,
                &MemberQuery::new(root),
                &PageRequest::first(2, Order::Asc),
            ))
            .await;
        found.unwrap();
        let list = statements
            .iter()
            .find(|sql| sql.contains("FROM \"auth_user\"") && sql.contains("LIMIT"))
            .unwrap_or_else(|| panic!("{statements:#?}"));
        assert!(list.contains("EXISTS"), "{list}");
    })
    .await
    .unwrap();
}
