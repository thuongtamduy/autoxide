//! `GET /api/v1/webhooks/events`: the `deprecated` field of an event kind.

use autoxide_kernel::event::EventInfo;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

/// A fake module that declares one current and one deprecated event.
struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").events([
            EventInfo::new("demo.thing_happened", "Something happened."),
            EventInfo::new("demo.thing_happened_old", "The old shape.")
                .deprecated("2027-01-15", "demo.thing_happened"),
        ])
    }
}

#[tokio::test]
async fn event_cu_co_deprecated_event_thuong_la_null() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(autoxide_webhooks::module())
            .build()
            .await
            .unwrap();
        let answer =
            app.get("/api/v1/webhooks/events?limit=100").token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let json: Value = answer.json();
        let events = json["data"].as_array().unwrap();
        let find = |name: &str| events.iter().find(|event| event["name"] == name).unwrap();

        let old = find("demo.thing_happened_old");
        assert_eq!(old["deprecated"]["since"], "2027-01-15");
        assert_eq!(old["deprecated"]["successor"], "demo.thing_happened");
        assert!(find("demo.thing_happened")["deprecated"].is_null());
    })
    .await
    .unwrap();
}
