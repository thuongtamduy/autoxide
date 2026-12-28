//! `RelocationCheck::before_freeze`: việc phải xong trước khi các khách của lượt đóng băng.

use super::*;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::tenancy::{RelocationCheck, RelocationContext, TenantStatus};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// Trả lời đặt sẵn; nhớ đã được hỏi về khách nào.
pub(super) struct Before {
    /// Có thì lần hỏi đầu chờ ở đây sau khi báo đã vào.
    gate: Option<(Notify, Notify)>,
    answer: Mutex<Result<bool, &'static str>>,
    asked: Mutex<Vec<String>>,
}

impl Before {
    pub(super) fn new(
        answer: Result<bool, &'static str>,
        gate: Option<(Notify, Notify)>,
    ) -> Arc<Self> {
        Arc::new(Before { gate, answer: Mutex::new(answer), asked: Mutex::default() })
    }

    pub(super) fn answer(&self, answer: Result<bool, &'static str>) {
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
        if let Some((entered, go)) = &self.gate
            && self.asked.lock().unwrap().len() == 1
        {
            entered.notify_one();
            go.notified().await;
        }
        self.answer.lock().unwrap().map_err(|why| Error::unavailable("docs.not_yet", why))
    }
}

pub(super) struct Asking(pub(super) Arc<Before>);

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
        let before = Before::new(Ok(false), None);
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

/// Module chưa làm được việc của nó: job của lượt được hoãn, không tính là hỏng dù bao nhiêu lần, và tự đi tiếp khi module làm được.
#[tokio::test]
async fn a_run_waits_as_long_as_a_module_needs() {
    TestDatabase::run(async |test| {
        let before = Before::new(Err("Not yet."), None);
        let builder = TestApp::builder(test).module(Asking(before.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &split(&seeded), None, true).await.unwrap().id;
        for _ in 0..30 {
            // Đồng hồ của bài đi vài giờ: job định kỳ của kernel cũng tới hạn, một worker chạy lần lượt.
            while app.run_jobs().await.unwrap() > 0 {}
            test.clock().advance(Duration::from_mins(6));
        }
        assert_eq!(before.asked().len(), 30, "asked every time the job is due");
        let waiting = service.get(run).await.unwrap();
        assert_eq!(waiting.state, "planned");
        assert!(waiting.error.unwrap().contains("docs.not_yet"));
        before.answer(Ok(false));
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(service.get(run).await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Lượt nằm lại sau khi đã hỏi (tiến trình chết) thì lần chạy sau hỏi lại: có thể đã có việc mới.
#[tokio::test]
async fn an_old_answer_is_asked_for_again() {
    TestDatabase::run(async |test| {
        let before = Before::new(Ok(true), None);
        let builder = TestApp::builder(test).module(Asking(before.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &split(&seeded), None, false).await.unwrap().id;
        for asked in 1..=2 {
            assert_eq!(service.step(run, "test").await.unwrap().state, "planned");
            assert_eq!(before.asked().len(), 1, "{asked}");
            test.clock().advance(Duration::from_hours(3));
        }
        assert_eq!(service.step(run, "test").await.unwrap().state, "planned");
        assert_eq!(service.step(run, "test").await.unwrap().state, "frozen");
    })
    .await
    .unwrap();
}

/// Bên chạy treo quá hạn giữ lượt trong lúc hỏi, bên khác đã đóng băng: nó không ghi đè gì, và lượt đi tới cùng.
#[tokio::test]
async fn a_runner_that_lost_the_run_changes_nothing() {
    TestDatabase::run(async |test| {
        let before = Before::new(Ok(false), Some(Default::default()));
        let builder = TestApp::builder(test).module(Asking(before.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &split(&seeded), None, false).await.unwrap().id;
        let (entered, go) = before.gate.as_ref().unwrap();
        let other = async {
            entered.notified().await;
            test.clock().advance(Duration::from_hours(1));
            assert_eq!(service.step(run, "two").await.unwrap().state, "frozen");
            before.answer(Ok(true));
            let saved = options(&app, run).await;
            go.notify_one();
            saved
        };
        let (stale, saved) = tokio::join!(service.step(run, "one"), other);
        assert_eq!(stale.unwrap_err().code(), "tenancy.relocation_in_progress");
        assert!(saved.contains("frozen_at"));
        assert_eq!(options(&app, run).await, saved);
        assert_eq!(service.run(run, "two").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

fn split(seeded: &Seeded) -> RelocationInput {
    RelocationInput::new(RelocationKind::Split, "a", "A test.")
        .org_id(Some(seeded.north.as_uuid()))
        .slug(Some("a-north".to_owned()))
        .name(Some("North".to_owned()))
        .placement(Some("spare".to_owned()))
}

async fn options(app: &TestApp, run: Uuid) -> String {
    let select = Query::select()
        .column(Alias::new("options"))
        .from(Alias::new("kernel_relocations"))
        .and_where(Expr::col(Alias::new("id")).eq(run))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "options").unwrap()
}

/// Khách bị tạm ngưng lúc lượt còn chờ ở `planned`: job của lượt chờ tiếp như khi một module chưa sẵn sàng, dù bao lâu, và tự đi khi khách mở lại.
#[tokio::test]
async fn a_run_waits_for_a_suspended_tenant() {
    TestDatabase::run(async |test| {
        let before = Before::new(Err("Not yet."), None);
        let builder = TestApp::builder(test).module(Asking(before.clone()));
        let app = app_built(builder, Shop::default()).await;
        let seeded = seed(&app).await;
        app.skip_relocation_wait().unwrap();
        let service = app.api::<TenantRelocations>().unwrap();
        let run = service.start(Actor::system(), &split(&seeded), None, true).await.unwrap().id;
        while app.run_jobs().await.unwrap() > 0 {}
        let source = tenant(&app, "a").await.id().as_uuid();
        let admin = app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        let set = async |status: &str| {
            let mut change = autoxide_kernel::unstable::tenancy::TenantChanges::default();
            change.status = Some(status.to_owned());
            admin.update(Actor::system(), source, change, None).await.unwrap();
        };
        set("suspended").await;
        before.asked();
        before.answer(Ok(false));
        for _ in 0..30 {
            test.clock().advance(Duration::from_mins(6));
            while app.run_jobs().await.unwrap() > 0 {}
        }
        let waiting = service.get(run).await.unwrap();
        assert_eq!(waiting.state, "planned");
        assert!(waiting.error.unwrap().contains("tenancy.relocation_not_active"));
        assert_eq!(before.asked(), Vec::<String>::new(), "a suspended tenant is not swept");
        set("active").await;
        test.clock().advance(Duration::from_mins(6));
        // Hai event đổi trạng thái của khách chờ giao: lượt chờ hàng đợi rỗng, mà bài này không có bộ phát chạy nền.
        while app.deliver_events().await.unwrap() > 0 {}
        while app.run_jobs().await.unwrap() > 0 {}
        let done = service.get(run).await.unwrap();
        assert_eq!(done.state, "done", "{:?}", done.error);
    })
    .await
    .unwrap();
}
