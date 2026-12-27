//! Đi qua mọi người mà các module giữ dữ liệu (`PersonalData::people`, `PeoplePage`): đủ người, đúng thứ tự, mỗi bảng đọc một lần cho cả lượt; module
//! lỗi bị bỏ ra và nêu tên. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{PeoplePage, PersonalData};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

/// Module viết tay hợp đồng, không qua `async_trait`: panic ngay khi được gọi, trước cả khi trả future.
struct Eager;

type Answer<'c, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'c>>;

impl PersonalData for Eager {
    fn export<'a, 'b, 'c>(&'a self, _: &'b TenantContext, _: Uuid) -> Answer<'c, Value>
    where
        'a: 'c,
        'b: 'c,
        Self: 'c,
    {
        Box::pin(async { Ok(Value::Null) })
    }

    fn people<'a, 'b, 'p, 'c>(
        &'a self,
        _: &'b TenantContext,
        _: &'p PeoplePage,
    ) -> Answer<'c, Vec<Uuid>>
    where
        'a: 'c,
        'b: 'c,
        'p: 'c,
        Self: 'c,
    {
        panic!("before the future")
    }
}

/// Module không nêu được danh sách; đếm số lần bị hỏi. `panics`: hỏng bằng panic thay vì trả lỗi.
#[derive(Default)]
struct Broken {
    asked: AtomicUsize,
    panics: bool,
}

#[async_trait::async_trait]
impl PersonalData for Broken {
    async fn export(&self, _: &TenantContext, _: Uuid) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    async fn people(&self, _: &TenantContext, _: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panics, "this module has a bug");
        Err(Error::internal("no list"))
    }
}

struct BrokenModule(&'static str, Arc<dyn PersonalData>);

impl Module for BrokenModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn PersonalData>(self.1.clone())
    }
}

#[tokio::test]
async fn di_qua_moi_nguoi_moi_bang_doc_mot_lan() {
    TestDatabase::run(async |test| {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let seen = recorder.handle();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let failures = |module: &str, count: u64| {
            let line = format!("kernel_people_failures_total{{module=\"{module}\"}} {count}\n");
            assert!(seen.render().contains(&line), "{line} not in {}", seen.render());
        };
        let broken = Arc::new(Broken::default());
        let panicking = Arc::new(Broken { panics: true, ..Broken::default() });
        let mut builder = TestApp::builder(test)
            .module(BrokenModule("broken", broken.clone()))
            .module(BrokenModule("panicking", panicking.clone()))
            .module(BrokenModule("eager", Arc::new(Eager)));
        for id in 1..=5 {
            builder = builder.user(&format!("user-{id}"), id, &[]);
        }
        let app = builder.build().await.unwrap();
        for id in 1..=5 {
            for flag in ["hint.a", "hint.b"] {
                let put = app.request(Method::PUT, &format!("/api/v1/me/flags/{flag}"));
                let put = put.token(&format!("user-{id}")).json(json!({"value": "seen"}));
                assert_eq!(put.send().await.unwrap().status_code(), StatusCode::OK);
            }
        }
        let tenant = app.default_tenant();
        let parts = app.modules().personal_data();
        let id = |id: u128| Uuid::from_u128(id);
        let mut page = PeoplePage::new(Uuid::nil(), 2);
        // Có mặt ở 0 từ lúc khởi động: số đo xuất hiện lần đầu ở 1 thì Prometheus không thấy nó tăng.
        for module in ["broken", "panicking", "eager"] {
            failures(module, 0);
        }
        let mut asked = Vec::new();
        for expected in [vec![id(1), id(2)], vec![id(3), id(4)], vec![id(5)], vec![]] {
            let (found, statements) = test.statements(parts.people(&tenant, &page)).await;
            let found = found.unwrap();
            assert_eq!(
                (&found.ids, &found.failed),
                (&expected, &vec!["broken", "panicking", "eager"])
            );
            asked.push(statements.iter().filter(|sql| !sql.contains("approval")).count());
            page = page.next(expected.last().copied().unwrap_or_default());
        }
        // Trang đầu: cờ, chia sẻ, lượt nhập, lượt xuất. Ba bảng trống không bị hỏi lại; bảng cờ hết ở trang ba.
        assert_eq!(asked, [4, 1, 1, 0]);
        // Module lỗi hay panic không bị hỏi lại trong lượt, và không làm mất người của module nào khác.
        assert_eq!([&broken, &panicking].map(|one| one.asked.load(Ordering::SeqCst)), [1, 1]);
        for module in ["broken", "panicking", "eager"] {
            failures(module, 1);
        }
        // Lượt mới bắt đầu giữa chừng: chỉ những người sau đó.
        let rest = parts.people(&tenant, &PeoplePage::new(id(3), 9)).await.unwrap();
        assert_eq!(rest.ids, [id(4), id(5)]);
    })
    .await
    .unwrap();
}
