//! Ghi chú cho bộ quét nội dung, từ đầu tới cuối: khai đủ, nạp đủ, event báo đúng, bộ quét hỏng không chặn ai lưu, và không
//! ai đọc được ghi chú của người khác qua bộ quét. Chạy trên SQLite và Postgres.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::content::{ContentRecord, Contents, Want};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const NOTE: &str = "notes.note";

/// Ghi chú và chữ đọc được của nó (`None`: bản ghi không còn).
type Seen = (Uuid, Option<String>);

/// Bộ quét giả: nhớ thứ nó thấy.
#[derive(Clone, Default)]
struct Scanner {
    seen: Arc<Mutex<Vec<Seen>>>,
    broken: Arc<AtomicBool>,
    removed: Arc<AtomicBool>,
}

struct Listener(Scanner, Contents);

#[autoxide_kernel::async_trait]
impl EventHandler for Listener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if self.0.broken.load(Ordering::SeqCst) {
            return Err(Error::internal("the scanner is down"));
        }
        let Some(change) = self.1.change(event) else { return Ok(()) };
        let kind = change.kind.key();
        let records = self.1.load(&event.tenant, kind, &[change.id], Want::Texts).await?;
        // Dữ liệu cá nhân: không bao giờ có phần gửi ra ngoài.
        assert!(records.iter().all(|record| self.1.outside(kind, record).is_none()));
        let words = records.first().map(|record| {
            record.texts.iter().map(|text| text.text.as_str()).collect::<Vec<_>>().join("|")
        });
        assert!(!change.removed || words.is_none());
        self.0.removed.fetch_or(change.removed, Ordering::SeqCst);
        self.0.seen.lock().unwrap().push((change.id, words));
        Ok(())
    }
}

impl Module for Scanner {
    fn manifest(&self) -> Manifest {
        Manifest::new("scanner", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let contents: Contents = context.kernel()?;
        let listener = Arc::new(Listener(self.clone(), contents.clone()));
        for event in contents.events() {
            context.subscribe(Subscription::new(event, listener.clone()))?;
        }
        Ok(())
    }
}

const ALL: [&str; 2] = ["notes.read", "notes.write"];

fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    TestApp::builder(test)
        .tenant("north")
        .tenant("south")
        .user_in("north", "ada", 0xada, &ALL)
        .user_in("south", "sue", 0x50e, &ALL)
        .module(crate::module())
}

async fn call(app: &TestApp, who: &str, method: &str, uri: &str, body: Value) -> Value {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let request = app.request(method, &format!("/api/v1/notes{uri}")).token(who);
    let answer = request.header("if-match", "*").json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    if answer.body().is_empty() { Value::Null } else { answer.json() }
}

async fn write(app: &TestApp, who: &str, title: &str) -> Uuid {
    let body = call(app, who, "POST", "", json!({"title": title, "body": "thân"})).await;
    Uuid::parse_str(body["data"]["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn khai_du_va_nap_du() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        assert_eq!(app.undeclared_content("notes"), Vec::<String>::new());
        write(&app, "ada", "Mua sữa").await;
        let north = app.tenant("north").await.unwrap();
        assert_eq!(app.unloaded_content(&north, "notes").await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_quet_thay_dung_thu_vua_doi_va_hong_thi_khong_chan_ai() {
    TestDatabase::run(async |test| {
        let scanner = Scanner::default();
        let app = builder(test).module(scanner.clone()).build().await.unwrap();
        // Bộ quét đang hỏng: lưu vẫn xong như thường, và khi nó chạy lại thì được giao lại.
        scanner.broken.store(true, Ordering::SeqCst);
        let note = write(&app, "ada", "Mua sữa").await;
        app.deliver_events().await.unwrap();
        assert!(scanner.seen.lock().unwrap().is_empty());
        scanner.broken.store(false, Ordering::SeqCst);
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
        app.deliver_events().await.unwrap();
        let took = || std::mem::take(&mut *scanner.seen.lock().unwrap());
        assert_eq!(took(), [(note, Some("Mua sữa|thân".to_owned()))]);

        call(&app, "ada", "PATCH", &format!("/{note}"), json!({"title": "Mua trà"})).await;
        app.deliver_events().await.unwrap();
        assert_eq!(took(), [(note, Some("Mua trà|thân".to_owned()))]);
        // Vào thùng rác: không còn gì để đọc.
        call(&app, "ada", "DELETE", &format!("/{note}"), Value::Null).await;
        app.deliver_events().await.unwrap();
        assert_eq!(took(), [(note, None)]);
        // Lấy ra thì đọc lại được, cả khi bản sao đọc còn trễ; xoá hẳn thì bộ quét được báo để bỏ thứ nó giữ.
        test.freeze_reads(app.database()).await.unwrap();
        call(&app, "ada", "POST", &format!("/{note}/restore"), Value::Null).await;
        app.deliver_events().await.unwrap();
        assert_eq!(took(), [(note, Some("Mua trà|thân".to_owned()))]);
        call(&app, "ada", "DELETE", &format!("/{note}"), Value::Null).await;
        call(&app, "ada", "DELETE", &format!("/trash/{note}"), Value::Null).await;
        app.deliver_events().await.unwrap();
        assert_eq!(took(), [(note, None), (note, None)]);
        assert!(scanner.removed.load(Ordering::SeqCst), "event xoá hẳn");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_va_nguoi_chi_thay_ban_che_khong_doc_duoc() {
    TestDatabase::run(async |test| {
        // Ghi chú có từ trước khi có bộ quét.
        let app = builder(test).build().await.unwrap();
        let mut notes = vec![write(&app, "ada", "Một").await, write(&app, "ada", "Hai").await];
        let trashed = write(&app, "ada", "Bỏ").await;
        call(&app, "ada", "DELETE", &format!("/{trashed}"), Value::Null).await;
        let other = write(&app, "sue", "Của khách khác").await;
        notes.sort();

        // Chưa event nào được giao: duyệt theo trang chỉ dựa vào dữ liệu đã lưu.
        let contents = app.modules().contents();
        let north = app.tenant("north").await.unwrap();
        let first = contents.ids_after(&north, NOTE, Uuid::nil(), 1).await.unwrap();
        assert_eq!(first, notes[..1]);
        let rest = contents.ids_after(&north, NOTE, first[0], 50).await.unwrap();
        assert_eq!(rest, notes[1..]);
        let everything = [notes[0], notes[1], trashed, other];
        let loaded = contents.load(&north, NOTE, &everything, Want::Texts).await.unwrap();
        let mut ids: Vec<Uuid> = loaded.iter().map(|record| record.id).collect();
        ids.sort();
        assert_eq!(ids, notes, "không có ghi chú trong thùng rác hay của khách khác");

        let may = async |tenant: &TenantContext,
                         user: u128,
                         permissions: &[&str],
                         record: &ContentRecord| {
            let root = root_of(tenant.id());
            let grants = permissions
                .iter()
                .map(|name| ((*name).to_owned(), Grant::new(root, Scope::Tenant)));
            let principal =
                Principal::with_grants(Uuid::from_u128(user), grants.collect::<Vec<_>>());
            let principal = principal.in_tenant(tenant.id());
            contents.may_read(tenant, &principal, NOTE, record).await.unwrap()
        };
        assert!(may(&north, 0xada, &["notes.read"], &loaded[0]).await, "của mình");
        assert!(!may(&north, 0xb0b, &["notes.read"], &loaded[0]).await, "ở /notes thấy bản che");
        assert!(may(&north, 0xb0b, &["notes.read", "notes.read_personal"], &loaded[0]).await);
        assert!(!may(&north, 0xb0b, &["notes.read_personal"], &loaded[0]).await);
    })
    .await
    .unwrap();
}
