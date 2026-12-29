//! Endpoint chạy theo phần chung của quyền chủ nó lúc đặt và bây giờ: chủ đổi lối giữ quyền mà vẫn quản nút đó thì endpoint
//! chạy tiếp; không còn quản thì dừng.
use super::*;

/// Chủ giữ `webhooks.manage` cả khách nhờ role ở nhánh a; sau chuyển sang role `subtree` ở GỐC (vẫn quản mọi đơn vị).
#[tokio::test]
async fn chu_doi_loi_giu_quyen_ma_van_quan_nut_thi_chay_tiep() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        for (before, after) in [
            ((tree.a, Scope::Tenant), (tree.root, Scope::Subtree)),
            ((tree.root, Scope::Subtree), (tree.a, Scope::Tenant)),
        ] {
            let owner = staff(0x10, before.0, before.1, &[MANAGE, "demo.read"]);
            directory.set(&owner);
            let endpoint = service
                .create(&setup.tenant, &owner, new(Some(tree.b), &[DEMO_EVENT]))
                .await
                .unwrap()
                .endpoint;
            setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.b))).await.unwrap();
            assert_eq!(sent_to(&setup, endpoint.id).await, 1);
            let owner = staff(0x10, after.0, after.1, &[MANAGE, "demo.read"]);
            directory.set(&owner);
            // Họ vẫn quản được đúng endpoint này.
            let seen = service.get(&setup.tenant, &owner, endpoint.id).await.unwrap();
            assert_eq!(seen.disabled_at, None);
            setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.b))).await.unwrap();
            let now = service.get(&setup.tenant, &owner, endpoint.id).await.unwrap();
            assert_eq!(
                (now.paused_reason, sent_to(&setup, endpoint.id).await),
                (None, 2),
                "{before:?} -> {after:?}"
            );
        }
    })
    .await
    .unwrap();
}

/// Chủ bị hạ còn `own` ở gốc: không còn thấy endpoint của nhánh a, nên endpoint phải dừng.
#[tokio::test]
async fn chu_con_own_o_goc_thi_endpoint_nhanh_dung() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let owner = staff(0x10, tree.a, Scope::Tenant, &[MANAGE, "demo.read"]);
        directory.set(&owner);
        let endpoint = service
            .create(&setup.tenant, &owner, new(Some(tree.a), &[DEMO_EVENT]))
            .await
            .unwrap()
            .endpoint;
        let less = staff(0x10, tree.root, Scope::Own, &[MANAGE, "demo.read"]);
        directory.set(&less);
        assert_eq!(
            service.get(&setup.tenant, &less, endpoint.id).await.unwrap_err().code(),
            "webhooks.endpoint_not_found"
        );
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        assert_eq!(
            sent_to(&setup, endpoint.id).await,
            0,
            "vẫn giao event của nhánh a cho người không còn quyền ở đó"
        );
    })
    .await
    .unwrap();
}
