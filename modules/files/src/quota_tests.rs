//! Xoá tài khoản trả hạn mức dung lượng của mọi file đã xoá ngay lúc đó, không chờ bộ đếm đối soát; file được giữ (gắn vào
//! bản ghi của module khác) thì vẫn tính. Chạy trên SQLite và Postgres.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, EntitlementsHandle, Limit, TenantEntitlements,
};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::service::storage_reference;
use crate::testing::{no_limits, service, upload};

/// Sổ hạn mức giả: số đang giữ theo mã, và mọi lần trả.
#[derive(Default)]
struct Ledger(Mutex<BTreeMap<String, i64>>, Mutex<Vec<String>>);

#[autoxide_kernel::async_trait]
impl Entitlements for Ledger {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        Ok(Arc::default())
    }

    async fn reserve(&self, _: TenantId, _: &Limit, amount: i64, of: &str) -> Result<(), Error> {
        self.0.lock().unwrap().insert(of.to_owned(), amount);
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, of: &str) -> Result<(), Error> {
        self.0.lock().unwrap().remove(of);
        self.1.lock().unwrap().push(of.to_owned());
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Module chỉ để lấy handle hạn mức của kernel ra cho test.
struct Probe(Arc<Mutex<Option<EntitlementsHandle>>>);

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "Test module.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        Ok(())
    }
}

#[tokio::test]
async fn xoa_tai_khoan_tra_han_muc_cua_file_ngay() {
    TestDatabase::run(async |test| {
        let ledger = Arc::new(Ledger::default());
        let handle = Arc::new(Mutex::new(None));
        let _app = TestApp::builder(test)
            .provide::<dyn Entitlements>(ledger.clone())
            .module(Probe(handle.clone()))
            .build()
            .await
            .unwrap();
        let (mut files, database) = service(test, no_limits()).await;
        Arc::get_mut(&mut files).unwrap().entitlements = handle.lock().unwrap().take().unwrap();
        // Không dùng khách mặc định: kernel không bao giờ hỏi gói của nó.
        let tenant = crate::testing::other_tenant(&database);
        let person = || Principal::new(Uuid::now_v7(), ["files.upload".to_owned()]);
        let (ada, eve) = (person(), person());
        let live = upload(&files, &tenant, &ada, "live.txt", "text/plain", b"live").await;
        let trashed = upload(&files, &tenant, &ada, "trashed.txt", "text/plain", b"trashed").await;
        files.delete(&tenant, &ada, trashed.id).await.unwrap();
        let theirs = upload(&files, &tenant, &eve, "eve.txt", "text/plain", b"eve").await;
        // File gắn vào bản ghi của module khác: thuộc bản ghi, ở lại sau khi tài khoản bị xoá.
        let kept = upload(&files, &tenant, &ada, "kept.txt", "text/plain", b"kept!").await;
        let record = crate::api::RecordKey::new("orders.order", "1").unwrap();
        files.attach_file(&tenant, &ada, &record, kept.id).await.unwrap();
        assert_eq!(ledger.0.lock().unwrap().len(), 4);

        let event = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            serde_json::json!({"before": {"id": ada.user_id()}}),
        );
        for _ in 0..2 {
            files.handle(&event).await.unwrap();
            let left = ledger.0.lock().unwrap().clone();
            let expected = [(storage_reference(theirs.id), 3), (storage_reference(kept.id), 5)];
            assert_eq!(left, BTreeMap::from(expected));
        }
        // Mỗi file đã xoá trả đúng một lần, kể cả khi event được giao lại.
        let released = ledger.1.lock().unwrap().clone();
        for file in [live.id, trashed.id] {
            let times = released.iter().filter(|of| **of == storage_reference(file)).count();
            assert_eq!(times, 1);
        }
    })
    .await
    .unwrap();
}
