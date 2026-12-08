//! Lịch đăng chạy thay người đặt: lúc chạy kiểm lại bằng quyền HIỆN TẠI của họ. Bị hạ quyền hay tài khoản không còn
//! thì lịch `failed` với `content.schedule_blocked`, mục không đổi; còn quyền thì chạy như cũ.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::publishing::schedules::Action;
use crate::testing::directory;

#[tokio::test]
async fn lich_khong_chay_thay_nguoi_da_mat_quyen() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let watcher = editor();
        let at = Timestamp::now() + Duration::from_hours(1);
        let outcome = async |id: Uuid, entry: Uuid| {
            let rows = content
                .list_schedules(&tenant, &watcher, entry, &Default::default())
                .await
                .unwrap()
                .data;
            let row = rows.into_iter().find(|row| row.id == id).unwrap();
            let status = content.get(&tenant, &watcher, entry).await.unwrap().status;
            (row.status, row.error_code, status)
        };

        // Bị hạ quyền: chỉ còn đọc.
        let ada = editor();
        let entry = content.create(&tenant, &ada, post("Demoted")).await.unwrap();
        let planned = content
            .create_schedule(&tenant, &ada, entry.id, Action::Publish, at, None)
            .await
            .unwrap();
        let demoted = Principal::new(ada.user_id(), ["content.read".to_owned()]);
        directory().set(&ada.user_id().to_string(), demoted);
        content.run_schedule(&tenant, planned.id, Timestamp::now()).await.unwrap();
        assert_eq!(
            outcome(planned.id, entry.id).await,
            ("failed".to_owned(), Some("content.schedule_blocked".to_owned()), "draft".to_owned())
        );

        // Tài khoản không còn (bị khoá / xoá).
        let bob = editor();
        let entry = content.create(&tenant, &bob, post("Gone")).await.unwrap();
        let planned = content
            .create_schedule(&tenant, &bob, entry.id, Action::Publish, at, None)
            .await
            .unwrap();
        directory().remove(&bob.user_id().to_string());
        content.run_schedule(&tenant, planned.id, Timestamp::now()).await.unwrap();
        assert_eq!(
            outcome(planned.id, entry.id).await,
            ("failed".to_owned(), Some("content.schedule_blocked".to_owned()), "draft".to_owned())
        );

        // Còn quyền: đăng như cũ.
        let cy = editor();
        let entry = content.create(&tenant, &cy, post("Still here")).await.unwrap();
        let planned = content
            .create_schedule(&tenant, &cy, entry.id, Action::Publish, at, None)
            .await
            .unwrap();
        content.run_schedule(&tenant, planned.id, Timestamp::now()).await.unwrap();
        assert_eq!(
            outcome(planned.id, entry.id).await,
            ("succeeded".to_owned(), None, "published".to_owned())
        );
    })
    .await
    .unwrap();
}

/// Lịch giữ giới hạn của API key đã dùng khi đặt (bản chụp quyền): key có rào nút A, mục bị dời sang B trước giờ chạy
/// → lịch `content.schedule_blocked`; key bị thu hồi → cũng vậy. Nút của mục đang khoá lúc chạy → cũng vậy.
#[tokio::test]
async fn lich_giu_rao_cua_key_va_khong_ghi_vao_nut_khoa() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::tenancy::{OrgId, OrgTree};
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (shop_a, shop_b) = (org(), org());
        let tree = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tree).await.unwrap();
        OrgTree::insert(&write, tree, shop_a, root, 8).await.unwrap();
        OrgTree::insert(&write, tree, shop_b, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let watcher = editor();
        let at = Timestamp::now() + Duration::from_hours(1);
        let ada = editor();
        let key = Uuid::now_v7();
        let by_key = ada.clone().via_api_key(key).with_fence(shop_a);
        let planned = async |title: &str, who: &Principal| {
            let mut new = post(title);
            new.org_id = Some(shop_a.as_uuid());
            let entry = content.create(&tenant, &ada, new).await.unwrap();
            let schedule = content
                .create_schedule(&tenant, who, entry.id, Action::Publish, at, None)
                .await
                .unwrap();
            (entry.id, schedule.id)
        };
        let outcome = async |id: Uuid, entry: Uuid| {
            content.run_schedule(&tenant, id, Timestamp::now()).await.unwrap();
            let rows = content
                .list_schedules(&tenant, &watcher, entry, &Default::default())
                .await
                .unwrap()
                .data;
            let row = rows.into_iter().find(|row| row.id == id).unwrap();
            let status = content.get(&tenant, &watcher, entry).await.unwrap().status;
            (row.status, row.error_code, status)
        };
        let blocked =
            ("failed".to_owned(), Some("content.schedule_blocked".to_owned()), "draft".to_owned());

        // Rào nút của key: mục bị dời ra ngoài A.
        let (entry, id) = planned("Moved", &by_key).await;
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .sql("UPDATE content_entries SET org_id = :org WHERE id = :id")
            .bind("org", shop_b.as_uuid())
            .bind("id", entry)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(outcome(id, entry).await, blocked);

        // Key bị thu hồi.
        let (entry, id) = planned("Revoked", &by_key).await;
        directory().revoke(key);
        assert_eq!(outcome(id, entry).await, blocked);

        // Nút đang khoá (người đặt vẫn đủ quyền).
        let (entry, id) = planned("Frozen", &ada).await;
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tree, shop_a, false).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(outcome(id, entry).await, blocked);
    })
    .await
    .unwrap();
}

/// Lịch chạy khi bản sao đọc trễ (chưa thấy nút bị khoá): kiểm sớm trên kết nối đọc cho qua, nhưng lần kiểm trong
/// transaction thấy nút khoá → `content.schedule_blocked`, mục không đổi. Lịch không có bản chụp quyền (đặt trước khi
/// lưu nó) → cũng `content.schedule_blocked`.
#[tokio::test]
async fn lich_kiem_trong_transaction_va_lich_khong_ban_chup() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::tenancy::{OrgId, OrgTree};
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let shop = OrgId::from_uuid(Uuid::now_v7());
        let tree = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tree).await.unwrap();
        OrgTree::insert(&write, tree, shop, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let ada = editor();
        let at = Timestamp::now() + Duration::from_hours(1);
        let planned = async |title: &str| {
            let mut new = post(title);
            new.org_id = Some(shop.as_uuid());
            let entry = content.create(&tenant, &ada, new).await.unwrap();
            let schedule = content
                .create_schedule(&tenant, &ada, entry.id, Action::Publish, at, None)
                .await
                .unwrap();
            (entry.id, schedule.id)
        };
        let outcome = async |id: Uuid| {
            let rows = autoxide_testkit::all_tenants(&database)
                .read_latest()
                .find::<crate::entity::schedule::ScheduleRow>()
                .filter(crate::entity::schedule::ScheduleRow::ID.eq(id))
                .all()
                .await
                .unwrap();
            (rows[0].status.clone(), rows[0].error_code.clone())
        };
        let blocked = ("failed".to_owned(), Some("content.schedule_blocked".to_owned()));

        // Không có bản chụp quyền.
        let (_, id) = planned("No snapshot").await;
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .sql("UPDATE content_schedules SET principal = NULL WHERE id = :id")
            .bind("id", id)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        content.run_schedule(&tenant, id, Timestamp::now()).await.unwrap();
        assert_eq!(outcome(id).await, blocked);

        // Bản sao đọc trễ, nút bị khoá.
        let (entry, id) = planned("Frozen later").await;
        test.freeze_reads(&database).await.unwrap();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tree, shop, false).await.unwrap();
        write.commit().await.unwrap();
        content.run_schedule(&tenant, id, Timestamp::now()).await.unwrap();
        assert_eq!(outcome(id).await, blocked);
        let latest = autoxide_testkit::all_tenants(&database)
            .read_latest()
            .find::<crate::entries::Entry>()
            .filter(crate::entries::Entry::ID.eq(entry))
            .all()
            .await
            .unwrap();
        assert_eq!(latest[0].status, "draft");
    })
    .await
    .unwrap();
}
