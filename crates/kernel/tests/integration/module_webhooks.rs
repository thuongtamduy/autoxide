//! Webhook trùng tên: trong MỘT bộ route (`webhook` hai lần, `merge`, `nest`) hay giữa HAI module, kernel không khởi
//! động — tài liệu chung chỉ có một mục `webhooks`, bản sau sẽ đè bản trước không báo. Gate chạy file này trên cả hai
//! database.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

/// List notes.
#[autoxide_kernel::http::endpoint(get, path = "/", public, responses((status = 200, description = "The notes")))]
async fn list_notes() -> &'static str {
    "notes"
}

/// `GET /other`.
#[autoxide_kernel::http::endpoint(get, path = "/other", public, responses((status = 200, description = "Other.")))]
async fn other() -> &'static str {
    "other"
}

/// Thân webhook dùng trong test.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
struct HookBody {
    id: String,
}

/// Cách một module khai webhook `event` (test webhook trùng tên).
#[derive(Clone, Copy)]
enum HookShape {
    /// `webhook` hai lần cùng tên trên một bộ route.
    Twice,
    /// Hai bộ route cùng khai, ghép bằng `merge`.
    Merged,
    /// Bộ route con cùng khai, ghép bằng `nest`.
    Nested,
    /// Một lần.
    Once,
}

/// Module `name` khai webhook `event` theo `shape`.
struct HookOwner {
    name: &'static str,
    shape: HookShape,
}

fn hook(summary: &'static str) -> autoxide_kernel::unstable::http::Webhook {
    autoxide_kernel::unstable::http::Webhook::new("event", summary, "Answer 2xx.")
}

impl Module for HookOwner {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.name, "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let first = autoxide_kernel::routes![list_notes].webhook::<HookBody>(hook("First."));
        let routes = match self.shape {
            HookShape::Twice => first.webhook::<HookBody>(hook("Second.")),
            HookShape::Merged => {
                first.merge(autoxide_kernel::routes![other].webhook::<HookBody>(hook("Second.")))
            }
            HookShape::Nested => first.nest(
                "/inner",
                autoxide_kernel::routes![other].webhook::<HookBody>(hook("Second.")),
            ),
            HookShape::Once => first,
        };
        context.routes(routes)
    }
}

/// Webhook cùng tên trong MỘT bộ route (`webhook` hai lần, `merge`, `nest`) hay giữa HAI module: tài liệu chung chỉ
/// có một mục `webhooks`, bản sau sẽ đè bản trước không báo — nên không khởi động, báo đúng tên và module.
#[tokio::test]
async fn webhook_trung_ten_trong_mot_bo_route_hay_giua_hai_module_thi_khong_khoi_dong() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        for shape in [HookShape::Twice, HookShape::Merged, HookShape::Nested] {
            let mut modules =
                Modules::new(vec![Box::new(HookOwner { name: "hooks", shape })]).unwrap();
            let error = modules.start(&db).unwrap_err().to_string();
            assert!(
                error.contains("webhook `event` is declared twice by module `hooks`"),
                "{error}"
            );
        }

        let mut modules = Modules::new(vec![
            Box::new(HookOwner { name: "first", shape: HookShape::Once }),
            Box::new(HookOwner { name: "second", shape: HookShape::Once }),
        ])
        .unwrap();
        let error = modules.start(&db).unwrap_err().to_string();
        assert!(
            error.contains("webhook `event` is declared by modules `first` and `second`"),
            "{error}"
        );

        // Một module, một lần: khởi động; webhook của bộ route con (`nest`) cũng vào tài liệu.
        let mut modules =
            Modules::new(vec![Box::new(HookOwner { name: "hooks", shape: HookShape::Once })])
                .unwrap();
        modules.start(&db).unwrap();
        let nested = autoxide_kernel::routes![list_notes]
            .nest("/inner", autoxide_kernel::routes![other].webhook::<HookBody>(hook("Inner.")));
        let mut modules = Modules::new(vec![Box::new(Nesting(Some(nested)))]).unwrap();
        modules.start(&db).unwrap();
        let routes = modules.routes();
        let (_, router) = routes.iter().find(|(name, _)| *name == "nesting").unwrap();
        let document = serde_json::to_value(router.openapi()).unwrap();
        let webhooks = document["webhooks"].as_object().unwrap();
        assert_eq!(webhooks.keys().collect::<Vec<_>>(), ["event"]);
    })
    .await
    .unwrap();
}

/// Module đăng ký đúng bộ route cho trước.
struct Nesting(Option<autoxide_kernel::http::Routes>);

impl Module for Nesting {
    fn manifest(&self) -> Manifest {
        Manifest::new("nesting", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(self.0.take().unwrap_or_default())
    }
}
