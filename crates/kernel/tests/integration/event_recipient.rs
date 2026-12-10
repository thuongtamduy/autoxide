//! Event "chỉ tới người nhận" (`EventInfo::to_recipient`): không giao cho bên nghe mọi event (audit, webhook),
//! bên nghe đích danh vẫn nhận; outbox từ chối payload không nêu `recipient`. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct NoteCreated {
    title: String,
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

#[derive(Serialize)]
struct NoteForYou {
    recipient: Option<Uuid>,
    title: String,
}

impl Event for NoteForYou {
    const NAME: &'static str = "notes.note_for_you";
}

struct Notes(Arc<Mutex<Option<Outbox>>>);

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest::new("notes", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "notes",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "notes",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .events([
                EventInfo::new("notes.note_created", "A note was created."),
                EventInfo::new("notes.note_for_you", "A note was handed to one person.")
                    .to_recipient(),
            ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<Outbox>()?);
        Ok(())
    }
}

/// Ghi lại tên các event nhận được.
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        self.0.lock().unwrap().push(event.name.clone());
        Ok(())
    }
}

/// Hai bên nghe: `audit` nghe mọi event, `inbox` nghe đích danh event chỉ tới người nhận.
struct Listeners {
    everything: Arc<Recorder>,
    named: Arc<Recorder>,
}

impl Module for Listeners {
    fn manifest(&self) -> Manifest {
        Manifest::new("listeners", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new(Subscription::ALL, self.everything.clone()))?;
        context.subscribe(Subscription::new("notes.note_for_you", self.named.clone()))?;
        Ok(())
    }
}

async fn record<E: Event>(database: &Database, outbox: &Outbox, event: &E) -> Result<(), Error> {
    let transaction = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
    let tenant = TenantContext::default_on(database.clone());
    outbox.record(&transaction, &tenant, Actor::system(), None, event).await?;
    transaction.commit().await.unwrap();
    Ok(())
}

#[tokio::test]
async fn khong_giao_cho_ben_nghe_moi_event() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let slot = Arc::new(Mutex::new(None));
        let everything = Arc::new(Recorder::default());
        let named = Arc::new(Recorder::default());
        let listeners = Listeners { everything: everything.clone(), named: named.clone() };
        let mut modules =
            Modules::new(vec![Box::new(Notes(slot.clone())), Box::new(listeners)]).unwrap();
        modules.migrator().unwrap().up(&database).await.unwrap();
        modules.start(&database).unwrap();
        let outbox = slot.lock().unwrap().clone().unwrap();

        // Payload không nêu người nhận: lỗi của người viết module, báo ngay lúc ghi.
        let missing = NoteForYou { recipient: None, title: "nobody".into() };
        let error = record(&database, &outbox, &missing).await.unwrap_err();
        assert!(error.to_string().contains("recipient"), "{error}");

        let mine = NoteForYou { recipient: Some(Uuid::now_v7()), title: "mine".into() };
        record(&database, &outbox, &mine).await.unwrap();
        record(&database, &outbox, &NoteCreated { title: "note".into() }).await.unwrap();
        let dispatcher = modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 2);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
        // Bên nghe mọi event (audit, webhook) chỉ thấy event thường; bên nghe đích danh nhận event của người nhận.
        assert_eq!(*everything.0.lock().unwrap(), ["notes.note_created"]);
        assert_eq!(*named.0.lock().unwrap(), ["notes.note_for_you"]);
    })
    .await
    .unwrap();
}
