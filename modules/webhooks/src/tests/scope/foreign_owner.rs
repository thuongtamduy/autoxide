//! Chủ endpoint nhánh được kiểm lại bằng cơ chế chung của kernel (`PrincipalSnapshot::recheck`): bản chụp của người
//! vào từ khách khác (nhân sự nền tảng, uỷ quyền, hỗ trợ) không còn đứng sau endpoint, dù cùng ID với một người của
//! khách này còn đủ quyền. `Owner::of` đã từ chối họ lúc tạo; đây là chốt thứ hai cho dòng cũ / ghi thẳng database.

use super::*;
use crate::entity::EndpointRow;

#[tokio::test]
async fn ban_chup_nguoi_vao_tu_khach_khac_thi_endpoint_tam_dung() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let service = &setup.service;
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE]);
        directory.set(&boss);
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE]);
        directory.set(&north);
        let endpoint =
            service.create(&setup.tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        // Bản chụp thay bằng chính người đó nhưng vào từ khách khác (như nhân sự nền tảng `operating`).
        let home = autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7());
        let entered = staff(0x10, tree.a, Scope::Subtree, &[MANAGE])
            .in_tenant(home)
            .operating(DEFAULT_TENANT)
            .snapshot();
        let write = setup.tenant.db().begin_write().await.unwrap();
        write
            .update::<EndpointRow>()
            .set(EndpointRow::OWNER_LIMIT, Some(serde_json::to_string(&entered).unwrap()))
            .filter(EndpointRow::ID.eq(endpoint.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a))).await.unwrap();
        let paused = service.get(&setup.tenant, &boss, endpoint.id).await.unwrap();
        assert_eq!(paused.paused_reason.as_deref(), Some("owner_unavailable"));
        assert_eq!(sent_to(&setup, endpoint.id).await, 0, "không gửi thay người ngoài khách");
    })
    .await
    .unwrap();
}
