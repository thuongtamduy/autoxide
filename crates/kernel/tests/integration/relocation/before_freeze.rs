//! `RelocationCheck::before_freeze`: việc phải xong trước khi các khách của lượt đóng băng.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, TenantStatus};
use std::sync::{Arc, Mutex};

/// Trả lời đặt sẵn; nhớ đã được hỏi về khách nào.
struct Before {
    answer: Mutex<Result<bool, &'static str>>,
    asked: Mutex<Vec<String>>,
}

impl Before {
    fn answer(&self, answer: Result<bool, &'static str>) {
        *self.answer.lock().unwrap() = answer;
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for Before {
    // Hỏi cả khi check không áp cho loại lượt nào.
    fn applies(&self, _kind: RelocationKind) -> bool {
        false
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn before_freeze(&self, tenant: &TenantContext) -> Result<bool, Error> {
        assert_eq!(tenant.status(), TenantStatus::Active, "{} is still served", tenant.slug());
        self.asked.lock().unwrap().push(tenant.slug().to_owned());
        self.answer.lock().unwrap().map_err(|why| Error::unavailable("docs.not_yet", why))
    }
}

struct Asking(Arc<Before>);

impl Module for Asking {
    fn manifest(&self) -> Manifest {
        Manifest::new("asking", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn RelocationCheck>(self.0.clone())
    }
}

/// Lỗi thì lượt chưa bắt đầu, khách vẫn phục vụ, chạy lại thì hỏi lại. Có việc thì lượt dừng ở `planned` đúng một lần rồi đi tiếp. Không có việc thì
/// đi luôn. Lượt gộp hỏi cả khách nhận.
#[tokio::test]
async fn the_work_comes_before_anything_freezes() {
    TestDatabase::run(async |test| {
        let before = Arc::new(Before { answer: Mutex::new(Ok(false)), asked: Mutex::default() });
        let builder = TestApp::builder(test).module(Asking(before.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        app.split_tenant("a", seeded.north, "a-north", "spare").await.unwrap();
        assert_eq!(before.asked(), ["a"]);

        let service = app.api::<TenantRelocations>().unwrap();
        let root = OrgId::from_uuid(tenant(&app, "a").await.id().as_uuid());
        let run = service.start(Actor::system(), &merge(root), None, false).await.unwrap().id;
        before.answer(Err("Not yet."));
        assert_eq!(service.step(run, "test").await.unwrap_err().code(), "docs.not_yet");
        let stopped = service.get(run).await.unwrap();
        assert_eq!(stopped.state, "planned");
        assert!(stopped.error.unwrap().contains("docs.not_yet"));
        assert_eq!(before.asked(), ["a-north"]);

        before.answer(Ok(true));
        assert_eq!(service.step(run, "test").await.unwrap().state, "planned");
        assert_eq!(before.asked(), ["a-north", "a"]);
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
        assert_eq!(service.run(run, "test").await.unwrap().state, "done");
        assert_eq!(before.asked(), Vec::<String>::new());
    })
    .await
    .unwrap();
}
