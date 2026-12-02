//! `ControlPlane::tenant`: handle của một khách trên database điều khiển (bảng control-plane có `tenant_id`, như
//! thuê bao của `plans`). Đọc, sửa, xoá chỉ chạm dòng của khách đó; chèn dòng của khách khác bị chặn trước khi gửi;
//! bản ghi global chạy bình thường — cả SQLite và Postgres.

use super::*;

/// Mỗi khách hai dòng bộ đếm, chèn qua handle control-plane của chính khách đó.
async fn seed_counters(
    control: &autoxide_kernel::db::ControlPlane,
    tenants: [TenantId; 2],
) -> [[Uuid; 2]; 2] {
    let mut ids = [[Uuid::nil(); 2]; 2];
    for (index, tenant) in tenants.into_iter().enumerate() {
        let tx = control.tenant(tenant).begin_write().await.unwrap();
        for slot in &mut ids[index] {
            let row =
                Counter { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant), attempts: 1 };
            *slot = row.id;
            tx.insert(row).exec().await.unwrap();
        }
        tx.commit().await.unwrap();
    }
    ids
}

#[tokio::test]
async fn handle_mot_khach_tren_database_dieu_khien_chi_cham_dong_cua_khach_do() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let control = control_plane_for_tests(&database, "kernel");
        let (a, b) = (TenantId::from_uuid(id(0xA)), TenantId::from_uuid(id(0xB)));
        let [mine, theirs] = seed_counters(&control, [a, b]).await;

        // Đọc: chỉ dòng của khách A, kể cả khi lọc thẳng theo id dòng của khách B.
        let read = control.tenant(a).read();
        let mut seen: Vec<Uuid> =
            read.find::<Counter>().all().await.unwrap().into_iter().map(|row| row.id).collect();
        seen.sort();
        let mut expected = mine.to_vec();
        expected.sort();
        assert_eq!(seen, expected);
        assert!(
            read.find::<Counter>().filter(Counter::ID.eq(theirs[0])).one().await.unwrap().is_none()
        );
        assert_eq!(read.find::<Counter>().count().await.unwrap(), 2);

        // Sửa / xoá không điều kiện: chỉ dòng của khách A đổi.
        let tx = control.tenant(a).begin_write().await.unwrap();
        let changed = tx.update::<Counter>().set(Counter::ATTEMPTS, 9).exec().await.unwrap();
        assert_eq!(changed, 2);
        // Dòng của khách B, nêu thẳng id: không đổi.
        let changed = tx
            .update::<Counter>()
            .set(Counter::ATTEMPTS, 7)
            .filter(Counter::ID.eq(theirs[1]))
            .exec()
            .await
            .unwrap();
        assert_eq!(changed, 0);
        assert_eq!(
            tx.delete::<Counter>().filter(Counter::ID.eq(theirs[0])).exec().await.unwrap(),
            0
        );
        assert_eq!(tx.delete::<Counter>().filter(Counter::ID.eq(mine[0])).exec().await.unwrap(), 1);
        // Khoá dòng cũng lọc theo khách.
        let locked = tx.find::<Counter>().for_update().all().await.unwrap();
        assert_eq!(locked.iter().map(|row| row.id).collect::<Vec<_>>(), vec![mine[1]]);
        tx.commit().await.unwrap();

        // Chèn dòng mang khách khác: bị chặn trước khi gửi.
        let tx = control.tenant(a).begin_write().await.unwrap();
        let foreign = Counter { id: Uuid::now_v7(), tenant_id: TenantKey::new(b), attempts: 1 };
        assert!(tx.insert(foreign).exec().await.is_err());
        tx.rollback().await.unwrap();

        // Bản ghi global chạy bình thường trên handle của khách.
        let tx = control.tenant(a).begin_write().await.unwrap();
        tx.insert(Plan { id: Uuid::now_v7(), code: "basic".into() }).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(control.tenant(b).read().find::<Plan>().count().await.unwrap(), 1);

        // Khách B không bị chạm bởi các lệnh trên.
        let every = all_tenants_for_tests(&database).read();
        let rows = every.find::<Counter>().all().await.unwrap();
        let of = |tenant: TenantId| {
            let mut found: Vec<(Uuid, i32)> = rows
                .iter()
                .filter(|row| row.tenant_id == TenantKey::new(tenant))
                .map(|row| (row.id, row.attempts))
                .collect();
            found.sort();
            found
        };
        let mut b_rows = vec![(theirs[0], 1), (theirs[1], 1)];
        b_rows.sort();
        assert_eq!(of(b), b_rows);
        assert_eq!(of(a), vec![(mine[1], 9)]);
    })
    .await
    .unwrap();
}
