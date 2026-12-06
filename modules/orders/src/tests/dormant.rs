//! Chế độ nghỉ (bước 70 P9): `orders` có trong chương trình nhưng đang tắt vẫn xoá giỏ hàng quá hạn
//! (`DormantContext::retention_job`) — dữ liệu về một người mua không được giữ quá hạn chỉ vì module tắt.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::job::JobStatus;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::entity::{cart, cart_line};

/// Module đứng tên cho module mà `orders` phụ thuộc (`catalog`): bộ chọn module chỉ cần tên có mặt; module tắt
/// không dùng gì của nó.
struct Stand(&'static str);

impl autoxide_kernel::module::Module for Stand {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }
}

/// Worker chạy `orders.purge_carts` theo lịch của nó ở database có bảng của `orders`: giỏ quá `expires_at` bị xoá
/// cùng dòng hàng của nó dù module không chạy, giỏ còn hạn giữ nguyên; các job nghiệp vụ khác của module không chạy.
#[tokio::test]
async fn module_tat_van_xoa_gio_qua_han() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Stand("catalog"))
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `orders`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let cart_of = |expires_at: Timestamp| cart::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: Uuid::now_v7(),
            buyer_user_id: Some(Uuid::now_v7()),
            token_hash: None,
            currency: "VND".into(),
            locale: "vi".into(),
            codes: "[]".into(),
            voucher_ids: "[]".into(),
            gift_selections: "[]".into(),
            ship_to: None,
            shipping_option: None,
            payment_method: None,
            attribution: None,
            status: "open".into(),
            merged_into: None,
            active_buyer_key: None,
            abandoned_notified_at: None,
            created_at: now - Duration::from_hours(24 * 100),
            updated_at: now - Duration::from_hours(24 * 100),
            expires_at,
        };
        let expired = cart_of(now - Duration::from_hours(24));
        let live = cart_of(now + Duration::from_hours(24));
        let (expired_id, live_id) = (expired.id, live.id);
        let line = |cart_id: Uuid| cart_line::Model {
            tenant_id: TenantKey::new(tenant.id()),
            cart_id,
            variant_id: Uuid::now_v7(),
            quantity: 1,
            added_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(expired).exec().await.unwrap();
        transaction.insert(live).exec().await.unwrap();
        transaction.insert(line(expired_id)).exec().await.unwrap();
        transaction.insert(line(live_id)).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("orders", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "orders.purge_carts"), "{done:?}");
        assert!(done.iter().all(|job| job.kind == "orders.purge_carts"), "{done:?}");
        assert!(worker.list("orders", JobStatus::Failed, 10).await.unwrap().is_empty());

        let read = tenant.db().read();
        let carts: Vec<Uuid> =
            read.find::<cart::Model>().all().await.unwrap().into_iter().map(|row| row.id).collect();
        assert_eq!(carts, vec![live_id]);
        let lines: Vec<Uuid> = read
            .find::<cart_line::Model>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.cart_id)
            .collect();
        assert_eq!(lines, vec![live_id]);
    })
    .await
    .unwrap();
}
