//! Lịch dọn xoá lần gửi cũ: lần gửi được mở lại trong lúc dọn thì ở lại, và nhiều hơn một lô vẫn dọn hết. Chạy trên SQLite
//! và Postgres.

use super::*;
use crate::cleanup::{CLEANUP_BATCH, Cleanup, delete_deliveries, pick_deliveries};
use crate::delivery::{KEEP_DELIVERIES_DAYS, STATUS_FAILED, STATUS_PENDING};

/// Thêm `count` lần gửi đã hỏng hẳn, tạo trước hạn giữ một ngày; trả ID theo thứ tự.
async fn old_failed_deliveries(setup: &Setup, count: u64) -> Vec<Uuid> {
    let input = NewEndpoint {
        org_id: None,
        url: "https://example.com/h".to_owned(),
        description: String::new(),
        events: vec!["*".to_owned()],
        headers: Default::default(),
    };
    setup.service.create(&setup.tenant, &admin(), input).await.unwrap();
    setup.fanout.handle(&event(&setup.database, DEMO_EVENT)).await.unwrap();
    let model = deliveries(&setup.database).await.pop().unwrap();
    let created_at = Timestamp::now() - Duration::from_days(KEEP_DELIVERIES_DAYS + 1);
    let rows: Vec<DeliveryRow> = (0..count)
        .map(|_| DeliveryRow {
            id: Uuid::now_v7(),
            event_id: Uuid::now_v7(),
            status: STATUS_FAILED.to_owned(),
            created_at,
            ..model.clone()
        })
        .collect();
    let ids = rows.iter().map(|row| row.id).collect();
    let write = all_tenants(&setup.database).begin_write().await.unwrap();
    // Lần gửi mẫu (mới tạo) không thuộc bài.
    write.delete::<DeliveryRow>().filter(DeliveryRow::ID.eq(model.id)).exec().await.unwrap();
    write.insert_many(rows).exec().await.unwrap();
    write.commit().await.unwrap();
    ids
}

async fn reopen(setup: &Setup, id: Uuid) {
    let write = all_tenants(&setup.database).begin_write().await.unwrap();
    write
        .update::<DeliveryRow>()
        .set(DeliveryRow::STATUS, STATUS_PENDING.to_owned())
        .filter(DeliveryRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

async fn left(setup: &Setup) -> Vec<Uuid> {
    deliveries(&setup.database).await.into_iter().map(|row| row.id).collect()
}

/// Lần gửi cũ về lại `pending` (gửi lại) sau lúc lịch dọn chọn và trước lúc xoá: ở lại; lần gửi khác của lô bị xoá.
#[tokio::test]
async fn lan_gui_duoc_mo_lai_giua_chon_va_xoa_thi_con() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let ids = old_failed_deliveries(&setup, 2).await;
        let all = all_tenants(&setup.database);
        let before = Timestamp::now() - Duration::from_days(KEEP_DELIVERIES_DAYS);

        let picked = pick_deliveries(&all, before).await.unwrap();
        assert_eq!(picked.len(), 2);
        reopen(&setup, ids[0]).await;
        let deleted = delete_deliveries(&all, before, picked).await.unwrap();

        assert_eq!(deleted, 1);
        assert_eq!(left(&setup).await, [ids[0]]);
    })
    .await
    .unwrap();
}

/// Nhiều hơn một lô: dọn hết trong một lượt, chỉ lần gửi đang chờ ở lại.
#[tokio::test]
async fn nhieu_hon_mot_lo_van_don_het_lan_gui_cu() {
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let ids = old_failed_deliveries(&setup, CLEANUP_BATCH + 2).await;
        reopen(&setup, ids[0]).await;

        let manifest = crate::module().manifest();
        let kind = crate::delivery::CLEANUP_KIND;
        let job = JobContext::for_database(setup.database.clone(), kind, json!({}), 1)
            .declared_by(&manifest);
        Cleanup { keep_attempts_days: 30, keep_bodies_days: 7 }.run(&job).await.unwrap();

        assert_eq!(left(&setup).await, [ids[0]]);
    })
    .await
    .unwrap();
}
