//! Nhiều nút một lần (`PermissionHolders::reach`): kết quả phải bằng hỏi `holders` / `members` từng nút (luật của hai hàm
//! đó đã đối chiếu với `require_at` thật ở `oracle`), trên cây, role, membership sinh ngẫu nhiên; mỗi người một dòng qua
//! các trang; nút không có, khách tạm khoá; số câu truy vấn không tăng theo số nút hay số người. Cả hai database.

use std::collections::BTreeMap;

use super::oracle::{Seeded, random_people};
use super::*;
use autoxide_kernel::unstable::access::{MemberQuery, ReachQuery};

type Reached = BTreeMap<Uuid, BTreeSet<Uuid>>;

/// Hỏi `query` theo trang `limit` người; mỗi người đúng một dòng, không dòng nào rỗng.
async fn reached(
    services: &Services,
    tenant: &TenantContext,
    query: &ReachQuery,
    allowed: Option<&BTreeSet<String>>,
    limit: u32,
) -> Reached {
    let mut found = Reached::new();
    let mut page = PageRequest::first(limit, Order::Asc);
    loop {
        let got = match query.permission {
            Some(permission) => {
                let catalog = services.roles.catalog();
                crate::role::reach(tenant, catalog, allowed, permission, query, &page, false).await
            }
            None => super::member_tests::provider(services).reach(tenant, query, &page).await,
        }
        .unwrap();
        for row in &got.data {
            let units: BTreeSet<Uuid> = row.units.iter().map(|unit| unit.as_uuid()).collect();
            assert!(!units.is_empty(), "người không với tới nút nào: {row:?}");
            assert_eq!(units.len(), row.units.len(), "nút lặp: {row:?}");
            assert!(found.insert(row.user_id, units).is_none(), "người lặp giữa hai trang");
        }
        match got.data.last() {
            Some(last) if got.pagination.next_cursor.is_some() => {
                page = PageRequest::first(limit, Order::Asc).after(last.user_id);
            }
            _ => return found,
        }
    }
}

/// Ghép `lists` (nút → người) thành người → nút.
fn by_person(lists: Vec<(OrgId, BTreeSet<Uuid>)>) -> Reached {
    let mut found = Reached::new();
    for (unit, people) in lists {
        for person in people {
            found.entry(person).or_default().insert(unit.as_uuid());
        }
    }
    found
}

#[tokio::test]
async fn bang_hoi_tung_nut() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (mut several, mut some_only) = (0, 0);
        for seed in [11_u64, 2_718_281, 424_242, 5, 97, 60_013, 8_675_309] {
            let mut random = Seeded(seed);
            let tenant = other_tenant(&services);
            let parents: Vec<usize> = (1..7).map(|index| random.next(index)).collect();
            let units = tree(&services, tenant.id(), &parents).await;
            random_people(&tenant, &mut random, &units).await;
            let allowed: Option<BTreeSet<String>> =
                random.chance(50).then(|| ["notes.read".to_owned()].into());
            // Mọi nút (gốc đầu danh sách), và mọi nút trừ gốc.
            for asked in [&units[..], &units[1..]] {
                for (inherited, below) in
                    [(true, false), (false, false), (true, true), (false, true)]
                {
                    for permission in [NOTES_READ, NOTES_WRITE] {
                        let mut query = ReachQuery::holders(permission, asked.iter().copied());
                        query.inherited = inherited;
                        query.below = below;
                        let mut lists = Vec::new();
                        for unit in asked {
                            let mut one = HolderQuery::new(permission, *unit);
                            one.inherited = inherited;
                            one.below = below;
                            let people =
                                all_holders(&services, &tenant, one, allowed.as_ref(), 50).await;
                            lists.push((*unit, people.iter().map(|h| h.user_id).collect()));
                        }
                        let expected = by_person(lists);
                        let got = reached(&services, &tenant, &query, allowed.as_ref(), 3).await;
                        assert_eq!(
                            got,
                            expected,
                            "hạt {seed}, {}, kế thừa {inherited}, nhánh dưới {below}",
                            permission.name()
                        );
                        several += got.values().filter(|units| units.len() > 1).count();
                        some_only += got.values().filter(|units| units.len() < asked.len()).count();
                    }
                }
                for below in [false, true] {
                    let mut query = ReachQuery::members(asked.iter().copied());
                    query.below = below;
                    let mut lists = Vec::new();
                    for unit in asked {
                        let mut one = MemberQuery::new(*unit);
                        one.below = below;
                        lists.push((*unit, super::member_tests::member_ids(&tenant, one).await));
                    }
                    let got = reached(&services, &tenant, &query, None, 3).await;
                    assert_eq!(got, by_person(lists), "thành viên, hạt {seed}, nhánh dưới {below}");
                }
            }
        }
        assert!(several > 50 && some_only > 50, "dữ liệu quá tầm thường: {several} / {some_only}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tong_so_nut_la_va_khach_khoa() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let tenant = services.tenant.clone();
        let units = tree(&services, tenant.id(), &[0, 0]).await;
        let reader = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        let (both, one) = (person(&tenant).await, person(&tenant).await);
        member(&tenant, both, reader, Some(units[1]), false, None).await;
        member(&tenant, both, reader, Some(units[2]), false, None).await;
        member(&tenant, one, reader, Some(units[2]), false, None).await;
        // Người có quyền cả khách ở nút khác: chỉ để chắc câu hỏi không nút nào thật sự không trả ai.
        let wide = make_role(&tenant, role(&[("notes.write", "tenant")])).await;
        let everywhere = person(&tenant).await;
        member(&tenant, everywhere, wide, None, false, None).await;
        let provider = super::member_tests::provider(&services);
        let nowhere = ReachQuery::holders(NOTES_WRITE, []);
        let page = PageRequest::first(5, Order::Asc).counted();
        let page = provider.reach(&tenant, &nowhere, &page).await.unwrap();
        assert_eq!((page.data.len(), page.pagination.total), (0, Some(0)));
        let first = PageRequest::first(1, Order::Asc).counted();
        for query in [
            ReachQuery::holders(NOTES_READ, units[1..].iter().copied()),
            ReachQuery::members(units[1..].iter().copied()),
        ] {
            let page = provider.reach(&tenant, &query, &first).await.unwrap();
            assert_eq!(page.pagination.total, Some(2), "đếm người, không đếm (người, nút)");
            assert_eq!(page.data[0].units, units[1..].to_vec());
            // Một nút lạ (của khách khác hay không có): cả câu hỏi là 404, như hỏi riêng nút đó.
            let mut strange = query.clone();
            strange.units.push(OrgId::from_uuid(Uuid::now_v7()));
            let error = provider.reach(&tenant, &strange, &first).await.unwrap_err();
            assert_eq!(error.code(), "org_not_found");
            // Không nút nào: không ai.
            let mut none = query.clone();
            none.units.clear();
            let page = provider.reach(&tenant, &none, &first).await.unwrap();
            assert_eq!((page.data.len(), page.pagination.total), (0, Some(0)));
            // Khách khác không thấy ai của khách này, dù hỏi đúng ID nút.
            let other = other_tenant(&services);
            assert!(provider.reach(&other, &query, &first).await.is_err());
            let suspended = TenantContext::new(
                tenant.id(),
                "s",
                "S",
                TenantStatus::Suspended,
                MAIN_PLACEMENT,
                services.database.clone(),
            );
            assert!(provider.reach(&suspended, &query, &first).await.is_err());
        }
    })
    .await
    .unwrap();
}

/// Số câu mỗi trang như nhau với 2 nút / 2 người và 60 nút / 40 người.
#[tokio::test]
async fn so_cau_khong_theo_so_nut_hay_so_nguoi() {
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app(test).await;
        let tenant = app.default_tenant();
        let units = tree(&services, tenant.id(), &[0; 60]).await;
        let reader = make_role(&tenant, role(&[("notes.read", "unit")])).await;
        for index in 0..40 {
            let user = person(&tenant).await;
            for unit in [1 + index, 1 + (index + 7) % 60, 1 + (index + 23) % 60] {
                member(&tenant, user, reader, Some(units[unit]), false, None).await;
            }
        }
        let provider = super::member_tests::provider(&services);
        for below in [false, true] {
            for members in [false, true] {
                let mut counts = Vec::new();
                for (asked, limit) in [(2, 2), (60, 40)] {
                    let asked = units[1..=asked].iter().copied();
                    let mut query = if members {
                        ReachQuery::members(asked)
                    } else {
                        ReachQuery::holders(NOTES_READ, asked)
                    };
                    query.below = below;
                    let page = PageRequest::first(limit, Order::Asc);
                    // Lượt đầu nạp cache (rào quyền, cài đặt), không tính.
                    provider.reach(&tenant, &query, &page).await.unwrap();
                    let (found, statements) =
                        app.statements(provider.reach(&tenant, &query, &page)).await;
                    assert_eq!(found.unwrap().data.len(), limit as usize);
                    counts.push(statements.len());
                }
                assert_eq!(counts[0], counts[1], "nhánh dưới {below}, thành viên {members}");
                assert!(counts[0] > 0 && counts[0] <= 12, "{counts:?}");
            }
        }
    })
    .await
    .unwrap();
}
