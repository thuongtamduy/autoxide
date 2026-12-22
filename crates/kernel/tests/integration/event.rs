//! Event theo mẫu transactional outbox, trên database gate đang chọn (SQLite hoặc
//! Postgres): ghi cùng transaction, giao sau khi commit, giao lại khi lỗi, nhiều bộ
//! phát chạy cùng lúc không giao trùng.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::event::MAX_ATTEMPTS;
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use serde::Serialize;
use uuid::Uuid;

const NOTE_CREATED: EventInfo = EventInfo::of::<NoteCreated>("A note was created.");
/// Event về dữ liệu của một đơn vị: payload phải nêu `org_id`.
const NOTE_MOVED: EventInfo =
    EventInfo::new("notes.note_moved", "A note moved to another unit.").about_unit();

#[derive(Serialize)]
struct NoteMoved(serde_json::Value);

/// Event không khai `about_unit`; payload của nó có thể có trường tên `org_id` mang nghĩa khác.
const NOTE_SHARED: EventInfo = EventInfo::new("notes.note_shared", "A note was shared.");

#[derive(Serialize)]
struct NoteShared(serde_json::Value);

impl Event for NoteShared {
    const NAME: &'static str = "notes.note_shared";
}

impl Event for NoteMoved {
    const NAME: &'static str = "notes.note_moved";
}

/// A note was created.
#[derive(Serialize, autoxide_kernel::http::Schema)]
struct NoteCreated {
    title: String,
}

/// Cùng tên event với `NoteCreated` nhưng kiểu khác: outbox phải từ chối.
#[derive(Serialize)]
struct NoteCreatedOtherShape {
    heading: String,
}

impl Event for NoteCreatedOtherShape {
    const NAME: &'static str = "notes.note_created";
}

impl Event for NoteCreated {
    const NAME: &'static str = "notes.note_created";
}

/// Module phát event; giữ `Outbox` lấy lúc khởi động để test dùng.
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
            .events([NOTE_CREATED, NOTE_MOVED, NOTE_SHARED])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        Ok(())
    }
}

/// Bên nhận ghi lại mọi event; `fail` thì lỗi mỗi lần.
#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<Delivered>>,
    fail: bool,
    /// Mỗi event chờ chừng này mili giây (bên nhận chậm).
    slow_ms: u64,
}

#[async_trait::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.payload["title"] == "bug" {
            panic!("the event handler has a bug");
        }
        if self.slow_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(self.slow_ms)).await;
        }
        self.seen.lock().unwrap().push(event.clone());
        if self.fail {
            return Err(Error::internal("the downstream system is down"));
        }
        Ok(())
    }
}

/// Module nhận event với bộ ghi `recorder`, theo tên `event`.
struct Listener {
    event: &'static str,
    recorder: Arc<Recorder>,
}

impl Module for Listener {
    fn manifest(&self) -> Manifest {
        Manifest::new("listener", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(Subscription::new(self.event, self.recorder.clone()))?;
        Ok(())
    }
}

struct Setup {
    database: Database,
    modules: Modules,
    outbox: Outbox,
}

async fn setup(test: &TestDatabase, listener: Listener) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let slot = Arc::new(Mutex::new(None));
    let mut modules =
        Modules::new(vec![Box::new(Notes(slot.clone())), Box::new(listener)]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Setup { database, modules, outbox }
}

async fn record(setup: &Setup, title: &str) {
    let actor = Actor::user(Uuid::nil());
    let event = NoteCreated { title: title.to_owned() };
    let transaction = autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
    setup
        .outbox
        .record(
            &transaction,
            &autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone()),
            actor,
            Some(format!("notes.note:{title}")),
            &event,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn event_chi_ton_tai_khi_transaction_commit_roi_duoc_giao_mot_lan() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let listener = Listener { event: "notes.note_created", recorder: recorder.clone() };
        let setup = setup(test, listener).await;

        // Transaction bị huỷ: không có event nào.
        let transaction =
            autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
        let event = NoteCreated { title: "draft".to_owned() };
        setup
            .outbox
            .record(
                &transaction,
                &autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone()),
                Actor::system(),
                None,
                &event,
            )
            .await
            .unwrap();
        transaction.rollback().await.unwrap();
        record(&setup, "first").await;

        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);

        let seen = recorder.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].name, "notes.note_created");
        assert_eq!(seen[0].module, "notes");
        assert_eq!(seen[0].actor, Actor::user(Uuid::nil()));
        assert_eq!(seen[0].subject.as_deref(), Some("notes.note:first"));
        assert_eq!(seen[0].payload, serde_json::json!({"title": "first"}));
        // Ghi ngoài request: không có nguồn request.
        assert_eq!(seen[0].origin, None);
    })
    .await
    .unwrap();
}

/// Event do người lạ gây ra giữ loại người thực hiện qua outbox: khác hệ thống.
#[tokio::test]
async fn nguoi_la_khac_he_thong() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let listener = Listener { event: "notes.note_created", recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        for actor in [Actor::public(), Actor::system()] {
            let transaction =
                autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
            let event = NoteCreated { title: actor.kind().to_owned() };
            setup
                .outbox
                .record(
                    &transaction,
                    &autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone()),
                    actor,
                    None,
                    &event,
                )
                .await
                .unwrap();
            transaction.commit().await.unwrap();
        }
        let dispatcher = setup.modules.dispatcher().unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 2);
        let seen = recorder.seen.lock().unwrap();
        let kinds: Vec<(&str, bool)> =
            seen.iter().map(|event| (event.actor.kind(), event.actor.public)).collect();
        assert_eq!(kinds, [("public", true), ("system", false)]);
        assert_eq!(Actor::user(Uuid::nil()).kind(), "user");
    })
    .await
    .unwrap();
}

/// Cho mọi lần thử lại theo bên nhận tới hạn ngay (thay vì chờ backoff).
async fn retries_due(setup: &Setup) {
    let sql = "UPDATE kernel_event_deliveries SET next_attempt_at = created_at";
    let backend = setup.database.write().get_database_backend();
    setup
        .database
        .write()
        .execute_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
}

/// Bên nhận lỗi: event vẫn được chia xong, chỉ bên đó thử lại với backoff; quá `MAX_ATTEMPTS` lần thì riêng
/// dòng của bên đó vào dead-letter.
#[tokio::test]
async fn ben_nhan_loi_thi_giao_lai_roi_danh_dau_hong() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder { fail: true, ..Recorder::default() });
        let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        record(&setup, "doomed").await;
        let dispatcher = setup.modules.dispatcher().unwrap();

        // Lần chia đầu là lần thử thứ nhất.
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        for attempt in 2..=MAX_ATTEMPTS {
            // Lần sau được hẹn trong tương lai: chưa tới giờ thì không giao.
            assert_eq!(dispatcher.run_once().await.unwrap(), 0);
            retries_due(&setup).await;
            assert_eq!(dispatcher.run_once().await.unwrap(), 1, "attempt {attempt}");
        }

        // Quá số lần thử: đánh dấu hỏng, không giao nữa.
        retries_due(&setup).await;
        assert_eq!(dispatcher.run_once().await.unwrap(), 0);
        assert_eq!(recorder.seen.lock().unwrap().len(), MAX_ATTEMPTS as usize);
        let backend = setup.database.write().get_database_backend();
        let row = setup
            .database
            .read()
            .query_one_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT subscriber, attempts, failed_at, last_error FROM kernel_event_deliveries",
                [],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<String>("", "subscriber").unwrap(), "listener");
        assert_eq!(row.try_get::<i32>("", "attempts").unwrap(), MAX_ATTEMPTS);
        assert!(row.try_get::<Option<Timestamp>>("", "failed_at").unwrap().is_some());
        let error: String = row.try_get("", "last_error").unwrap();
        assert!(error.contains("module `listener`"), "{error}");
        assert!(error.contains("the downstream system is down"), "{error}");
        // Event đã chia xong: không nằm chờ ở outbox nữa.
        let event = setup
            .database
            .read()
            .query_one_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT delivered_at, failed_at FROM notes_events",
                [],
            ))
            .await
            .unwrap()
            .unwrap();
        assert!(event.try_get::<Option<Timestamp>>("", "delivered_at").unwrap().is_some());
        assert!(event.try_get::<Option<Timestamp>>("", "failed_at").unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Event xoá tài khoản, cắt cửa vào tài khoản và thu hồi API key / grant OAuth không bao giờ bị bỏ: quá
/// số lần thử vẫn được giao lại, theo từng bên nhận.
#[tokio::test]
async fn event_xoa_tai_khoan_thu_lai_mai() {
    for name in [
        autoxide_kernel::privacy::USER_DELETED,
        autoxide_kernel::privacy::SUBJECT_ERASED,
        autoxide_kernel::unstable::accounts::ACCESS_REVOKED,
        autoxide_kernel::unstable::accounts::API_KEY_REVOKED,
        autoxide_kernel::unstable::accounts::OAUTH_REVOKED,
    ] {
        TestDatabase::run(async |test| {
            let recorder = Arc::new(Recorder { fail: true, ..Recorder::default() });
            let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
            let setup = setup(test, listener).await;
            record(&setup, "erase me").await;
            let backend = setup.database.write().get_database_backend();
            let rename = format!("UPDATE notes_events SET name = '{name}'");
            setup
                .database
                .write()
                .execute_raw(autoxide_kernel::database::statement(backend, rename, []))
                .await
                .unwrap();
            let dispatcher = setup.modules.dispatcher().unwrap();

            for attempt in 1..=MAX_ATTEMPTS + 2 {
                assert_eq!(dispatcher.run_once().await.unwrap(), 1, "{name}: attempt {attempt}");
                retries_due(&setup).await;
            }
            let row = setup
                .database
                .read()
                .query_one_raw(autoxide_kernel::database::statement(
                    backend,
                    "SELECT attempts, failed_at FROM kernel_event_deliveries",
                    [],
                ))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.try_get::<i32>("", "attempts").unwrap(), MAX_ATTEMPTS + 2, "{name}");
            let failed: Option<Timestamp> = row.try_get("", "failed_at").unwrap();
            assert!(failed.is_none(), "{name}");
        })
        .await
        .unwrap();
    }
}

/// Hai bộ phát (như hai máy chủ) chạy cùng lúc: mỗi event được giao đúng một lần.
#[tokio::test]
async fn nhieu_bo_phat_dong_thoi_khong_giao_trung() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        for index in 0..30 {
            record(&setup, &format!("note-{index}")).await;
        }

        let first = setup.modules.dispatcher().unwrap();
        let second = setup.modules.dispatcher().unwrap();
        let (a, b) = tokio::join!(first.run_once(), second.run_once());

        assert_eq!(a.unwrap() + b.unwrap(), 30);
        let mut counts: HashMap<Uuid, usize> = HashMap::new();
        for event in recorder.seen.lock().unwrap().iter() {
            *counts.entry(event.id).or_default() += 1;
        }
        assert_eq!(counts.len(), 30);
        assert!(counts.values().all(|count| *count == 1), "{counts:?}");
    })
    .await
    .unwrap();
}

/// Module dọn dữ liệu đăng ký nhận tin xoá chủ thể được cả khi không cài module nào phát tin đó.
#[tokio::test]
async fn dang_ky_tin_xoa_chu_the_khong_can_module_phat() {
    TestDatabase::run(async |test| {
        let event = autoxide_kernel::privacy::SUBJECT_ERASED;
        let setup = setup(test, Listener { event, recorder: Arc::default() }).await;
        assert!(setup.modules.dispatcher().is_ok());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_sai_thi_bao_ro() {
    TestDatabase::run(async |test| {
        let listener = Listener { event: "notes.nothing", recorder: Arc::default() };
        let setup = setup(test, listener).await;

        let error = setup.modules.dispatcher().err().unwrap().to_string();
        assert!(error.contains("subscribes to event `notes.nothing`"), "{error}");
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone());

        // Ghi event của module khác qua outbox của `notes` là lỗi của người viết code.
        #[derive(Serialize)]
        struct Foreign;
        impl Event for Foreign {
            const NAME: &'static str = "tags.tag_created";
        }
        let write_tx = tenant.db().begin_write().await.unwrap();
        let error = setup.outbox.record(&write_tx, &tenant, Actor::system(), None, &Foreign).await;
        assert_eq!(error.unwrap_err().code(), "internal_error");
    })
    .await
    .unwrap();
}

/// Bên nhận panic, hay dòng event không đọc được: tính là giao lỗi / hỏng hẳn, các event sau
/// vẫn được giao — dispatcher không chết, không bị chặn.
#[tokio::test]
async fn ben_nhan_panic_hay_dong_hong_khong_chan_event_sau() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        record(&setup, "bug").await;
        record(&setup, "broken").await;
        record(&setup, "fine").await;
        // Dòng thứ hai hỏng: payload không phải JSON.
        use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
        let damage = Query::update()
            .table(Alias::new("notes_events"))
            .value(Alias::new("payload"), "{not json")
            .and_where(Expr::col(Alias::new("subject")).eq("notes.note:broken"))
            .to_owned();
        setup.database.write().execute(&damage).await.unwrap();

        let dispatcher = setup.modules.dispatcher().unwrap();
        dispatcher.run_once().await.unwrap();
        let seen: Vec<String> = recorder
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|event| event.payload["title"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(seen, ["fine"]);
        let backend = setup.database.read().get_database_backend();
        let rows = setup
            .database
            .read()
            .query_all_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT subject, failed_at FROM notes_events ORDER BY id",
                [],
            ))
            .await
            .unwrap();
        let broken = &rows[1];
        assert!(broken.try_get::<Option<Timestamp>>("", "failed_at").unwrap().is_some());
        // Bên nhận panic: một lần lỗi của riêng bên đó, chờ thử lại.
        let bug = setup
            .database
            .read()
            .query_one_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT attempts, failed_at, last_error FROM kernel_event_deliveries",
                [],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bug.try_get::<i32>("", "attempts").unwrap(), 1);
        assert!(bug.try_get::<Option<Timestamp>>("", "failed_at").unwrap().is_none());
        let error: String = bug.try_get("", "last_error").unwrap();
        assert!(error.contains("panicked"), "{error}");
    })
    .await
    .unwrap();
}

/// Module nghe event của module có thể chưa cài (`Subscription::optional`).
struct OptionalListener {
    recorder: Arc<Recorder>,
}

impl Module for OptionalListener {
    fn manifest(&self) -> Manifest {
        Manifest::new("listener", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context
            .subscribe(Subscription::optional("orders.order_confirmed", self.recorder.clone()))?;
        context.subscribe(Subscription::optional("notes.note_created", self.recorder.clone()))?;
        Ok(())
    }
}

/// `Subscription::optional` cho event chưa module nào khai: khởi động không lỗi, và event của
/// module ĐÃ cài vẫn tới như `Subscription::new`.
#[tokio::test]
async fn subscription_optional_khong_loi_khoi_dong() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let slot = Arc::new(Mutex::new(None));
        let recorder = Arc::new(Recorder::default());
        let mut modules = Modules::new(vec![
            Box::new(Notes(slot.clone())),
            Box::new(OptionalListener { recorder: recorder.clone() }),
        ])
        .unwrap();
        modules.migrator().unwrap().up(&database).await.unwrap();
        modules.start(&database).unwrap();
        let outbox = slot.lock().unwrap().clone().unwrap();

        let dispatcher = modules.dispatcher().unwrap();
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(database.clone());
        let write_tx = tenant.db().begin_write().await.unwrap();
        outbox
            .record(
                &write_tx,
                &tenant,
                Actor::system(),
                None,
                &NoteCreated { title: "optional".into() },
            )
            .await
            .unwrap();
        write_tx.commit().await.unwrap();
        assert_eq!(dispatcher.run_once().await.unwrap(), 1);
        assert_eq!(recorder.seen.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Lệnh dừng tới khi còn tồn đọng lớn thì bộ phát dừng sau lượt đang chạy, không giao hết rồi mới dừng (trước
/// đây tiến trình sống thêm hàng chục giây sau SIGTERM). Event chưa giao nằm lại cho lần chạy sau.
#[tokio::test]
async fn lenh_dung_khong_doi_giao_het_ton_dong() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder { slow_ms: 5, ..Recorder::default() });
        let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        for index in 0..250 {
            record(&setup, &format!("note-{index}")).await;
        }
        let dispatcher = setup.modules.dispatcher().unwrap();
        // Lệnh dừng đã có từ đầu: một lượt (một lô) rồi dừng.
        dispatcher.run(std::future::ready(())).await;
        let delivered = recorder.seen.lock().unwrap().len();
        assert!(delivered > 0 && delivered < 250, "delivered {delivered} of 250 before stopping");
        // Phần còn lại vẫn được giao ở lần chạy sau.
        let rest = setup.modules.dispatcher().unwrap();
        while rest.run_once().await.unwrap() > 0 {}
        assert_eq!(recorder.seen.lock().unwrap().len(), 250);
    })
    .await
    .unwrap();
}

/// Event khai bằng `EventInfo::of::<NoteCreated>`: ghi bằng kiểu khác cùng tên thì `Outbox::record` từ chối (schema
/// trong hợp đồng sẽ không còn tả thứ gửi đi) và không ghi gì; đúng kiểu thì ghi được.
#[tokio::test]
async fn event_khai_kieu_payload_chi_ghi_dung_kieu() {
    TestDatabase::run(async |test| {
        let listener = Listener { event: "notes.note_created", recorder: Arc::default() };
        let setup = setup(test, listener).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone());
        let write_tx = tenant.db().begin_write().await.unwrap();
        let error = setup
            .outbox
            .record(
                &write_tx,
                &tenant,
                Actor::system(),
                None,
                &NoteCreatedOtherShape { heading: "x".into() },
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "internal_error");
        setup
            .outbox
            .record(&write_tx, &tenant, Actor::system(), None, &NoteCreated { title: "x".into() })
            .await
            .unwrap();
        write_tx.commit().await.unwrap();
        let backend = setup.database.read().get_database_backend();
        let rows = setup
            .database
            .read()
            .query_all_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT payload FROM notes_events WHERE name = 'notes.note_created'",
                [],
            ))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "chỉ bản đúng kiểu được ghi");
        assert!(NOTE_CREATED.payload_schema().is_some());
    })
    .await
    .unwrap();
}

/// Event khai `about_unit`: payload nêu `org_id` (UUID hay `null`) ở đầu, trong `after` hay `before` thì ghi được;
/// thiếu, hay không phải UUID, thì `Outbox::record` từ chối (lỗi của người viết module) và không ghi gì.
#[tokio::test]
async fn event_theo_don_vi_phai_neu_org_id() {
    TestDatabase::run(async |test| {
        let listener = Listener { event: "notes.note_moved", recorder: Arc::default() };
        let setup = setup(test, listener).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone());
        let org = Uuid::now_v7().to_string();
        let attempt = async |payload: serde_json::Value| {
            let write_tx = tenant.db().begin_write().await?;
            let recorded = setup
                .outbox
                .record(&write_tx, &tenant, Actor::system(), None, &NoteMoved(payload))
                .await;
            if recorded.is_ok() {
                write_tx.commit().await?;
            }
            recorded
        };
        for good in [
            serde_json::json!({"org_id": org}),
            serde_json::json!({"after": {"org_id": org}}),
            serde_json::json!({"before": {"org_id": org}}),
            serde_json::json!({"after": {"org_id": null}}),
        ] {
            attempt(good.clone()).await.unwrap_or_else(|error| panic!("{good}: {error}"));
        }
        for bad in [
            serde_json::json!({"title": "x"}),
            serde_json::json!({"after": {"org_id": "not-a-uuid"}}),
            serde_json::json!({"after": {"promotion": {"org_id": org}}}),
            serde_json::json!({"seller_org_id": org}),
        ] {
            let error =
                attempt(bad.clone()).await.err().unwrap_or_else(|| panic!("{bad} accepted"));
            assert_eq!(error.code(), "internal_error", "{bad}");
        }
        let backend = setup.database.read().get_database_backend();
        let rows = setup
            .database
            .read()
            .query_all_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT id FROM notes_events WHERE name = 'notes.note_moved'",
                [],
            ))
            .await
            .unwrap();
        assert_eq!(rows.len(), 4, "chỉ bốn payload hợp lệ được ghi");
    })
    .await
    .unwrap();
}

/// `Outbox::standalone` (test của module tự dựng service) kiểm `org_id` như Outbox của chương trình thật: event
/// khai `about_unit` trong danh sách truyền vào mà payload thiếu `org_id` thì bị từ chối; event khác ghi được.
#[tokio::test]
async fn outbox_standalone_kiem_org_id_nhu_chuong_trinh_that() {
    TestDatabase::run(async |test| {
        let setup =
            setup(test, Listener { event: "notes.note_moved", recorder: Arc::default() }).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone());
        let outbox = Outbox::standalone("notes", [NOTE_CREATED, NOTE_MOVED]);
        let write_tx = tenant.db().begin_write().await.unwrap();
        let error = outbox
            .record(
                &write_tx,
                &tenant,
                Actor::system(),
                None,
                &NoteMoved(serde_json::json!({"title": "x"})),
            )
            .await
            .expect_err("thiếu org_id phải bị từ chối");
        assert_eq!(error.code(), "internal_error");
        outbox
            .record(
                &write_tx,
                &tenant,
                Actor::system(),
                None,
                &NoteMoved(serde_json::json!({"org_id": Uuid::now_v7()})),
            )
            .await
            .unwrap();
        outbox
            .record(&write_tx, &tenant, Actor::system(), None, &NoteCreated { title: "x".into() })
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// Chỉ event khai `about_unit` có nút (`Delivered::org_id`) khi kernel giao: event khác có trường `org_id` trong payload
/// vẫn không thuộc nút nào, nên bên nhận giới hạn theo nhánh (webhook nhánh, luật tự động của nút con) không nhận nhầm.
#[tokio::test]
async fn chi_event_theo_don_vi_moi_co_nut() {
    TestDatabase::run(async |test| {
        let recorder = Arc::new(Recorder::default());
        let listener = Listener { event: Subscription::ALL, recorder: recorder.clone() };
        let setup = setup(test, listener).await;
        let tenant = autoxide_kernel::tenancy::TenantContext::default_on(setup.database.clone());
        let org = Uuid::now_v7();
        let write_tx = tenant.db().begin_write().await.unwrap();
        let payload = serde_json::json!({"org_id": org});
        setup
            .outbox
            .record(&write_tx, &tenant, Actor::system(), None, &NoteMoved(payload.clone()))
            .await
            .unwrap();
        setup
            .outbox
            .record(&write_tx, &tenant, Actor::system(), None, &NoteShared(payload))
            .await
            .unwrap();
        write_tx.commit().await.unwrap();
        let dispatcher = setup.modules.dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let seen = recorder.seen.lock().unwrap();
        let of = |name: &str| seen.iter().find(|event| event.name == name).unwrap().org_id();
        assert_eq!(of("notes.note_moved").map(|org| org.as_uuid()), Some(org));
        assert_eq!(of("notes.note_shared"), None, "event không khai `about_unit` không có nút");
    })
    .await
    .unwrap();
}
