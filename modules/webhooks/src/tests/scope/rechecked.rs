//! Bộ gửi xét lại chủ và danh sách event HIỆN TẠI trước khi gửi lần gửi mà endpoint đã đổi từ lúc ghi, hay được mở
//! lại bằng tay (gửi lại, gửi lại cả loạt, gửi lại lần bỏ qua, đưa job về từ dead-letter); lần gửi tự động mà endpoint
//! không đổi thì không tra gì thêm.

use std::sync::atomic::Ordering;

use autoxide_kernel::job::JobHandler as _;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::delivery::NOT_WANTED;
use crate::entity::{DeliveryRow, EndpointRow};

/// Lần gửi `id` thành `failed` (đã xong, giữ thân), như sau khi hết lần thử.
pub(super) async fn mark_failed(setup: &Setup, id: Uuid) {
    let write = setup.tenant.db().begin_write().await.unwrap();
    write
        .update::<crate::entity::DeliveryRow>()
        .set(crate::entity::DeliveryRow::STATUS, "failed".to_owned())
        .set(
            crate::entity::DeliveryRow::BODY_KEPT_SINCE,
            Some(autoxide_kernel::time::Timestamp::now()),
        )
        .filter(crate::entity::DeliveryRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Chạy job gửi của mọi lần gửi đang chờ của endpoint `endpoint`; trả các lần gửi sau đó.
pub(super) async fn run_pending(setup: &Setup, endpoint: Uuid) -> Vec<crate::entity::DeliveryRow> {
    let rows = deliveries(&setup.database).await;
    for row in rows.iter().filter(|row| row.endpoint_id == endpoint && row.status == "pending") {
        autoxide_kernel::job::JobHandler::run(
            &setup.sender,
            &crate::tests::job(&setup.database, row.id, 1),
        )
        .await
        .unwrap();
    }
    deliveries(&setup.database)
        .await
        .into_iter()
        .filter(|row| row.endpoint_id == endpoint)
        .collect()
}

/// Người nhận lại endpoint (đổi địa chỉ về máy mình, thu hẹp event, bật lại) không nhận được event ghi lúc chủ cũ còn
/// đứng sau nó mà chính họ không được thấy: gửi lại một cái, gửi lại cả loạt và gửi lại lần bị bỏ qua đều được xếp,
/// nhưng bộ gửi xét lại với chủ / event hiện tại và không gửi. Endpoint nhánh: chủ mới hẹp hơn (chỉ nút a) không nhận
/// event của nút con.
#[tokio::test]
async fn nguoi_nhan_lai_endpoint_khong_nhan_event_cu_ngoai_quyen() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (&setup.service, &setup.tenant);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        let clerk = staff(0x41, tree.root, Scope::Tenant, &[MANAGE]);
        directory.set(&boss);
        directory.set(&clerk);
        let whole = service.create(tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        // Hai lần gửi PRIVATE_EVENT (chỉ người có `demo.read` thấy) đã hỏng hẳn.
        setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, None)).await.unwrap();
        setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, None)).await.unwrap();
        let old: Vec<Uuid> = deliveries(&setup.database).await.iter().map(|row| row.id).collect();
        assert_eq!(old.len(), 2);
        for id in &old {
            mark_failed(&setup, *id).await;
        }
        // Người chỉ quản lý webhook tắt endpoint (không cần quyền đọc event); event lúc tắt: `skipped`.
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        service.update(tenant, &clerk, whole.id, off, None).await.unwrap();
        setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, None)).await.unwrap();
        assert_eq!(sent_to(&setup, whole.id).await, 3);
        // Rồi nhận lại: địa chỉ của mình, chỉ event mình thấy, bật lại.
        let take = EndpointChanges {
            url: Some("https://example.org/mine".to_owned()),
            events: Some(vec![DEMO_EVENT.to_owned()]),
            disabled: Some(false),
            ..Default::default()
        };
        let taken = service.update(tenant, &clerk, whole.id, take, None).await.unwrap();
        assert_eq!(taken.owner_id, Some(clerk.user_id()));
        service.redeliver(tenant, &clerk, old[0]).await.unwrap();
        let since = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(1);
        assert_eq!(service.recover(tenant, &clerk, whole.id, since).await.unwrap().queued, 1);
        assert_eq!(service.replay_skipped(tenant, &clerk, whole.id).await.unwrap().queued, 1);
        let after = run_pending(&setup, whole.id).await;
        assert_eq!(after.len(), 3);
        for row in &after {
            assert_eq!(row.status, "failed", "{row:?}");
            assert_eq!(row.last_error.as_deref(), Some(crate::delivery::NOT_WANTED));
            assert_eq!(row.response_status, None, "không gửi request nào");
        }

        // Endpoint nhánh: chủ cũ thấy cả cây a; người nhận lại chỉ quản lý nút a.
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        let unit = staff(0x11, tree.a, Scope::Unit, &[MANAGE, "demo.read"]);
        directory.set(&north);
        directory.set(&unit);
        let branch =
            service.create(tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        service.update(tenant, &unit, branch.id, off, None).await.unwrap();
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a1))).await.unwrap();
        let skipped = deliveries(&setup.database).await;
        let skipped: Vec<_> = skipped.iter().filter(|row| row.endpoint_id == branch.id).collect();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].status, "skipped");
        assert_eq!(skipped[0].event_org_id, Some(tree.a1.as_uuid()));
        let take = EndpointChanges {
            url: Some("https://example.org/mine".to_owned()),
            disabled: Some(false),
            ..Default::default()
        };
        service.update(tenant, &unit, branch.id, take, None).await.unwrap();
        assert_eq!(service.replay_skipped(tenant, &unit, branch.id).await.unwrap().queued, 1);
        let after = run_pending(&setup, branch.id).await;
        assert_eq!(after[0].status, "failed");
        assert_eq!(after[0].last_error.as_deref(), Some(crate::delivery::NOT_WANTED));
    })
    .await
    .unwrap();
}

/// Lần gửi `id` của endpoint `endpoint`, đọc lại.
async fn one(setup: &Setup, id: Uuid) -> DeliveryRow {
    deliveries(&setup.database).await.into_iter().find(|row| row.id == id).unwrap()
}

/// Chủ bị hạ quyền mà endpoint không đổi: gửi lại một cái, gửi lại cả loạt (endpoint nhánh) và đưa job về từ
/// dead-letter đều xét lại theo quyền hiện tại — không gửi theo quyết định lúc ghi.
#[tokio::test]
async fn chu_bi_ha_quyen_thi_gui_lai_khong_gui() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (&setup.service, &setup.tenant);
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        directory.set(&north);
        let branch =
            service.create(tenant, &north, new(None, &[PRIVATE_EVENT])).await.unwrap().endpoint;
        for _ in 0..3 {
            setup.fanout.handle(&event_at(&setup, PRIVATE_EVENT, Some(tree.a1))).await.unwrap();
        }
        let ids: Vec<Uuid> = deliveries(&setup.database).await.iter().map(|row| row.id).collect();
        assert_eq!(ids.len(), 3);
        for id in &ids {
            mark_failed(&setup, *id).await;
        }
        // Chủ còn quản lý endpoint ở nút a nhưng chỉ ở chính nút đó: event của nút con a1 ngoài tầm.
        let narrowed = staff(0x10, tree.a, Scope::Unit, &[MANAGE, "demo.read"]);
        directory.set(&narrowed);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]);
        service.redeliver(tenant, &boss, ids[0]).await.unwrap();
        let since = Timestamp::now() - Duration::from_hours(1);
        // `recover` lấy hai lần còn lại; lần thứ ba đưa về từ dead-letter (job chạy lại từ lần đầu).
        assert_eq!(service.recover(tenant, &boss, branch.id, since).await.unwrap().queued, 2);
        let reopened = run_pending(&setup, branch.id).await;
        for row in &reopened {
            assert_eq!(row.last_error.as_deref(), Some(NOT_WANTED), "{row:?}");
        }
        // Dead-letter: lần gửi `failed`, job chạy lại với `attempt` 1 → mở lại rồi xét lại.
        setup.sender.run(&crate::tests::job(&setup.database, ids[2], 1)).await.unwrap();
        let row = one(&setup, ids[2]).await;
        assert_eq!((row.status.as_str(), row.last_error.as_deref()), ("failed", Some(NOT_WANTED)));
        assert!(row.retry_from.is_some(), "đã được mở lại rồi mới xét");
    })
    .await
    .unwrap();
}

/// Endpoint cả khách: người nhận trách nhiệm mất quyền đọc dữ liệu cá nhân thì gửi lại event mang dữ liệu cá nhân
/// không gửi (`tenant_verdict`).
#[tokio::test]
async fn endpoint_ca_khach_chu_mat_quyen_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (&setup.service, &setup.tenant);
        let boss =
            staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read", "demo.read_personal"]);
        directory.set(&boss);
        let whole = service.create(tenant, &boss, new(None, &["*"])).await.unwrap().endpoint;
        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, None)).await.unwrap();
        let id = deliveries(&setup.database).await[0].id;
        mark_failed(&setup, id).await;
        directory.set(&staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read"]));
        service.redeliver(tenant, &boss, id).await.unwrap();
        let after = run_pending(&setup, whole.id).await;
        assert_eq!(after[0].last_error.as_deref(), Some(NOT_WANTED));
    })
    .await
    .unwrap();
}

/// Lần gửi tự động, endpoint không đổi: không tra chủ lần nào (đường nóng). Dòng ghi trước khi có cột
/// (`endpoint_version` NULL): endpoint sửa sau lúc tạo thì xét lại, không sửa thì không.
#[tokio::test]
async fn khong_doi_thi_khong_tra_dong_cu_so_created_at() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (&setup.service, &setup.tenant);
        let north = staff(0x10, tree.a, Scope::Subtree, &[MANAGE, "demo.read"]);
        directory.set(&north);
        let branch =
            service.create(tenant, &north, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, Some(tree.a1))).await.unwrap();
        let fresh = deliveries(&setup.database).await[0].clone();
        // Đổi địa chỉ thẳng trong bảng (không đổi `updated_at`) sang IP riêng: bộ gửi dừng ở bước kiểm địa chỉ, sau
        // bước xét lại, không gửi ra mạng.
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<EndpointRow>()
            .set(EndpointRow::URL, "https://10.0.0.1/hook".to_owned())
            .filter(EndpointRow::ID.eq(branch.id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let before = directory.lookups.load(Ordering::SeqCst);
        setup.sender.run(&crate::tests::job(&setup.database, fresh.id, 1)).await.unwrap();
        assert_eq!(directory.lookups.load(Ordering::SeqCst), before, "không tra chủ");
        let row = one(&setup, fresh.id).await;
        assert_ne!(row.last_error.as_deref(), Some(NOT_WANTED));

        // Dòng cũ không có cột: tạo trước lần sửa endpoint (chủ mới chỉ ở nút a) → xét lại, không gửi.
        let mut old = fresh.clone();
        old.id = Uuid::now_v7();
        old.event_id = Uuid::now_v7();
        (old.status, old.attempts, old.last_error) = ("pending".to_owned(), 0, None);
        (old.endpoint_version, old.event_org_id) = (None, None);
        old.created_at = Timestamp::now() - Duration::from_mins(5);
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(old.clone()).exec().await.unwrap();
        write.commit().await.unwrap();
        let unit = staff(0x11, tree.a, Scope::Unit, &[MANAGE, "demo.read"]);
        directory.set(&unit);
        let take = EndpointChanges {
            url: Some("https://example.org/mine".to_owned()),
            ..Default::default()
        };
        service.update(tenant, &unit, branch.id, take, None).await.unwrap();
        setup.sender.run(&crate::tests::job(&setup.database, old.id, 1)).await.unwrap();
        assert_eq!(one(&setup, old.id).await.last_error.as_deref(), Some(NOT_WANTED));
    })
    .await
    .unwrap();
}
