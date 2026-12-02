//! `ControlPlane::tenant`: handle của một khách trên database điều khiển (bảng control-plane có `tenant_id`, như
//! thuê bao của `plans`). Đọc, sửa, xoá chỉ chạm dòng của khách đó; chèn dòng của khách khác bị chặn trước khi gửi;
//! bản ghi global chạy bình thường; bảng cấp khách thường (không khai control-plane) bị từ chối ở bộ dựng, ở SQL tay
//! và ở câu con; SQL tay trên bảng control-plane phải lọc `tenant_id = :tenant` (kiểm chuỗi, rồi chốt lúc chạy) —
//! cả SQLite và Postgres.

use super::*;

/// Bảng control-plane có `tenant_id` (như `plans_usage`): khai control-plane trong test này.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_cp_usage", scope = tenant)]
struct CpUsage {
    id: Uuid,
    tenant_id: TenantKey,
    used: i32,
}

/// Mở database như `open`, thêm bảng control-plane `kernel_t_cp_usage`.
async fn open_with_control_table(test: &TestDatabase) -> Database {
    let database = open(test).await;
    register_control_plane_for_tests(&["kernel_t_cp_usage"]);
    // Như record `scope = tenant` một module khai: bảng cấp khách của chốt lúc chạy.
    register_tenant_tables_for_tests(&["kernel_t_cp_usage"]);
    let tx = all_tenants_for_tests(&database).begin_write().await.unwrap();
    tx.sql(
        "CREATE TABLE kernel_t_cp_usage (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, used integer NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
    tx.commit().await.unwrap();
    database
}

/// Mỗi khách hai dòng, chèn qua handle control-plane của chính khách đó.
async fn seed_usage(
    control: &autoxide_kernel::db::ControlPlane,
    tenants: [TenantId; 2],
) -> [[Uuid; 2]; 2] {
    let mut ids = [[Uuid::nil(); 2]; 2];
    for (index, tenant) in tenants.into_iter().enumerate() {
        let tx = control.tenant(tenant).begin_write().await.unwrap();
        for slot in &mut ids[index] {
            let row = CpUsage { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant), used: 1 };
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
        let database = open_with_control_table(test).await;
        let control = control_plane_for_tests(&database, "kernel");
        let (a, b) = (TenantId::from_uuid(id(0xA)), TenantId::from_uuid(id(0xB)));
        let [mine, theirs] = seed_usage(&control, [a, b]).await;

        // Đọc: chỉ dòng của khách A, kể cả khi lọc thẳng theo id dòng của khách B.
        let read = control.tenant(a).read();
        let mut seen: Vec<Uuid> =
            read.find::<CpUsage>().all().await.unwrap().into_iter().map(|row| row.id).collect();
        seen.sort();
        let mut expected = mine.to_vec();
        expected.sort();
        assert_eq!(seen, expected);
        let other = read.find::<CpUsage>().filter(CpUsage::ID.eq(theirs[0])).one().await.unwrap();
        assert!(other.is_none());
        assert_eq!(read.find::<CpUsage>().count().await.unwrap(), 2);

        // Sửa / xoá không điều kiện: chỉ dòng của khách A đổi.
        let tx = control.tenant(a).begin_write().await.unwrap();
        let changed = tx.update::<CpUsage>().set(CpUsage::USED, 9).exec().await.unwrap();
        assert_eq!(changed, 2);
        // Dòng của khách B, nêu thẳng id: không đổi.
        let changed = tx
            .update::<CpUsage>()
            .set(CpUsage::USED, 7)
            .filter(CpUsage::ID.eq(theirs[1]))
            .exec()
            .await
            .unwrap();
        assert_eq!(changed, 0);
        let gone = tx.delete::<CpUsage>().filter(CpUsage::ID.eq(theirs[0])).exec().await.unwrap();
        assert_eq!(gone, 0);
        let gone = tx.delete::<CpUsage>().filter(CpUsage::ID.eq(mine[0])).exec().await.unwrap();
        assert_eq!(gone, 1);
        // Khoá dòng cũng lọc theo khách.
        let locked = tx.find::<CpUsage>().for_update().all().await.unwrap();
        assert_eq!(locked.iter().map(|row| row.id).collect::<Vec<_>>(), vec![mine[1]]);
        tx.commit().await.unwrap();

        // Chèn dòng mang khách khác: bị chặn trước khi gửi.
        let tx = control.tenant(a).begin_write().await.unwrap();
        let foreign = CpUsage { id: Uuid::now_v7(), tenant_id: TenantKey::new(b), used: 1 };
        assert!(tx.insert(foreign).exec().await.is_err());
        tx.rollback().await.unwrap();

        // Bản ghi global chạy bình thường trên handle của khách.
        let tx = control.tenant(a).begin_write().await.unwrap();
        tx.insert(Plan { id: Uuid::now_v7(), code: "basic".into() }).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(control.tenant(b).read().find::<Plan>().count().await.unwrap(), 1);

        // Khách B không bị chạm bởi các lệnh trên.
        let every = all_tenants_for_tests(&database).read();
        let rows = every.find::<CpUsage>().all().await.unwrap();
        let of = |tenant: TenantId| {
            let mut found: Vec<(Uuid, i32)> = rows
                .iter()
                .filter(|row| row.tenant_id == TenantKey::new(tenant))
                .map(|row| (row.id, row.used))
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

/// Bảng cấp khách thường (không khai control-plane) nằm ở database của khách: handle `ControlPlane::tenant` từ chối
/// mọi câu trên nó (bộ dựng trước khi gửi; SQL tay ở chốt lúc chạy, kể cả có lọc khách); câu con chỉ dùng được trong
/// query của cùng loại handle; SQL tay trên bảng control-plane thiếu `:tenant` bị từ chối khi dựng chuỗi, có `:tenant`
/// mà không lọc thì chốt lúc chạy từ chối.
#[tokio::test]
async fn handle_mot_khach_tu_choi_bang_khong_phai_control_plane_va_sql_thieu_loc() {
    TestDatabase::run(async |test| {
        let database = open_with_control_table(test).await;
        let control = control_plane_for_tests(&database, "kernel");
        let a = TenantId::from_uuid(id(0xA));
        let db = control.tenant(a);

        // `kernel_t_counter` là bảng cấp khách thường.
        let read = db.read();
        let refused = read.find::<Counter>().all().await.unwrap_err();
        assert!(format!("{refused:?}").contains("control-plane"), "{refused:?}");
        assert!(read.find::<Counter>().count().await.is_err());
        let sub = read.sub(Counter::ID);
        assert!(read.find::<CpUsage>().filter(CpUsage::ID.in_sub(sub)).all().await.is_err());

        let tx = db.begin_write().await.unwrap();
        let row = Counter { id: Uuid::now_v7(), tenant_id: TenantKey::new(a), attempts: 1 };
        assert!(tx.insert(row).exec().await.is_err());
        assert!(tx.update::<Counter>().set(Counter::ATTEMPTS, 2).exec().await.is_err());
        assert!(tx.delete::<Counter>().exec().await.is_err());
        tx.rollback().await.unwrap();
        // Không dòng nào tới bảng.
        let every = all_tenants_for_tests(&database).read();
        assert_eq!(every.find::<Counter>().count().await.unwrap(), 0);

        // SQL tay trên bảng cấp khách thường, có lọc khách đúng: chốt lúc chạy của handle control-plane vẫn từ chối.
        let read = db.read();
        let own_table: Result<Vec<(Uuid,)>, _> =
            read.sql("SELECT id FROM kernel_t_counter WHERE tenant_id = :tenant").all().await;
        let refused = own_table.unwrap_err();
        assert!(format!("{refused:?}").contains("control-plane"), "{refused:?}");

        // Câu con: của `ControlPlane::tenant` không dùng được trong query của `tenant.db()` cùng khách, và ngược lại.
        let context = tenant(&database, 0xA);
        let tenant_read = context.db().read();
        let from_control = read.sub(CpUsage::ID);
        assert!(
            tenant_read
                .find::<Counter>()
                .filter(Counter::ID.in_sub(from_control))
                .all()
                .await
                .is_err()
        );
        let from_tenant = tenant_read.sub(Counter::ID);
        assert!(
            read.find::<CpUsage>().filter(CpUsage::ID.in_sub(from_tenant)).all().await.is_err()
        );
        // Câu con của cùng handle control-plane: chạy được.
        let same = read.sub(CpUsage::ID);
        assert!(
            read.find::<CpUsage>().filter(CpUsage::ID.in_sub(same)).all().await.unwrap().is_empty()
        );

        // SQL tay trên bảng control-plane cấp khách. Thiếu `:tenant`: từ chối khi dựng chuỗi.
        let unfiltered: Result<Vec<(Uuid,)>, _> =
            read.sql("SELECT id FROM kernel_t_cp_usage").all().await;
        assert!(unfiltered.is_err());
        // Có `:tenant` mà không phải vế lọc `tenant_id = :tenant`: chốt lúc chạy từ chối.
        let not_a_filter: Result<Vec<(Uuid,)>, _> =
            read.sql("SELECT id FROM kernel_t_cp_usage WHERE :tenant IS NOT NULL").all().await;
        let refused = not_a_filter.unwrap_err();
        assert!(format!("{refused:?}").contains("tenant_id"), "{refused:?}");
        let filtered: Vec<(Uuid,)> = read
            .sql("SELECT id FROM kernel_t_cp_usage WHERE tenant_id = :tenant")
            .all()
            .await
            .unwrap();
        assert!(filtered.is_empty());
    })
    .await
    .unwrap();
}
