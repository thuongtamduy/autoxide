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
