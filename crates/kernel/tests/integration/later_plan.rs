//! Trait một module công bố cho module khác, đọc theo gói của khách (`Later::for_tenant`, `LaterContributions::for_tenant`):
//! khách có gói không gồm module công bố thì nhận đúng như cài đặt không có module đó. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Later, LaterContributions, Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_testkit::{FakePlans, TestApp, TestDatabase};

trait Loyalty: Send + Sync {
    fn points(&self) -> i64;
}

trait Badge: Send + Sync {
    fn text(&self) -> &'static str;
}

struct Fixed(&'static str);

impl Loyalty for Fixed {
    fn points(&self) -> i64 {
        7
    }
}

impl Badge for Fixed {
    fn text(&self) -> &'static str {
        self.0
    }
}

/// Module công bố: không kiểm gì về gói.
struct Publisher(&'static str, bool);

impl Module for Publisher {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new(self.0, "");
        if self.1 { manifest.always_enabled() } else { manifest }
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        if self.0 == "loyalty" {
            context.provide::<dyn Loyalty>(Arc::new(Fixed(self.0)))?;
        }
        context.contribute::<dyn Badge>(Arc::new(Fixed(self.0)))
    }
}

#[derive(Clone, Default)]
struct Reader(Arc<Mutex<Option<Handles>>>);

#[derive(Clone)]
struct Handles {
    loyalty: Later<dyn Loyalty>,
    badges: LaterContributions<dyn Badge>,
    directory: TenantDirectory,
}

impl Module for Reader {
    fn manifest(&self) -> Manifest {
        Manifest::new("reader", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(Handles {
            loyalty: context.later::<dyn Loyalty>(),
            badges: context.later_contributions::<dyn Badge>(),
            directory: context.kernel::<TenantDirectory>()?,
        });
        Ok(())
    }
}

impl Handles {
    async fn seen(&self, tenant: &TenantContext) -> (Option<i64>, Vec<&'static str>, bool) {
        let points = self.loyalty.for_tenant(tenant).await.unwrap().map(|api| api.points());
        let badges = self.badges.for_tenant(tenant).await.unwrap();
        for (module, badge) in &badges {
            assert_eq!(*module, badge.text());
        }
        let own = self.directory.module_enabled(tenant).await.unwrap();
        (points, badges.into_iter().map(|(module, _)| module).collect(), own)
    }
}

#[tokio::test]
async fn doc_theo_goi_cua_khach() {
    TestDatabase::run(async |test| {
        let (reader, plans) = (Reader::default(), FakePlans::default());
        let app = TestApp::builder(test)
            .module(reader.clone())
            .module(Publisher("loyalty", false))
            .module(Publisher("news", false))
            .module(Publisher("basics", true))
            .contribute::<dyn Badge>(Arc::new(Fixed("testkit")))
            .tenant("a")
            .tenant("b")
            .plans(&plans)
            .build()
            .await
            .unwrap();
        let handles = reader.0.lock().unwrap().clone().unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let everything = (Some(7), vec!["testkit", "loyalty", "news", "basics"], true);
        assert_eq!(handles.seen(&a).await, everything);

        // Gói của A đổi: có hiệu lực ngay ở lần đọc kế, và chỉ với A.
        plans.set_modules(a.id(), &["news"]);
        assert_eq!(handles.seen(&a).await, (None, vec!["testkit", "news", "basics"], false));
        assert_eq!(handles.seen(&b).await, everything);
        plans.set_modules(a.id(), &["reader", "loyalty"]);
        assert_eq!(handles.seen(&a).await, (Some(7), vec!["testkit", "loyalty", "basics"], true));

        // Đường không theo gói (xoá dữ liệu cá nhân, đồng ý, quét virus) vẫn thấy đủ.
        plans.set_modules(a.id(), &[]);
        assert_eq!(handles.seen(&a).await, (None, vec!["testkit", "basics"], false));
        assert_eq!(handles.loyalty.get().unwrap().unwrap().points(), 7);
        assert_eq!(handles.badges.all().unwrap().len(), 4);
        assert!(handles.badges.of("news").unwrap().is_some());

        // Chỉ đọc không phải là mất module.
        plans.set_modules(a.id(), &["reader", "loyalty"]);
        plans.set_read_only(a.id(), true);
        assert_eq!(handles.seen(&a).await.0, Some(7));
    })
    .await
    .unwrap();
}
