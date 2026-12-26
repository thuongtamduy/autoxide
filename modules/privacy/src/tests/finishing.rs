//! Yêu cầu xoá, hạn chế, phản đối của người đã xoá tài khoản đóng sau khi mọi module dọn xong (`finishing.rs`), nói đúng phần còn lại. Chạy
//! trên SQLite và Postgres.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{PersonalData, USER_DELETED, deleted_user};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::{Entitlements, Limit, TenantEntitlements};
use autoxide_kernel::unstable::job::Deferred;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::accounts::{Accounts, Gate};
use super::*;
use crate::api::Consents;
use crate::entity::Request;

const PEOPLE: [(&str, u128); 2] = [("ada", ADA), ("bob", BOB)];

/// Module khác giữ dữ liệu về người dùng: số mục mỗi người.
#[derive(Default)]
struct Shelf {
    items: Mutex<HashMap<Uuid, usize>>,
    /// Chưa dọn được (kho lỗi): event được thử lại.
    stuck: Mutex<bool>,
    /// Giữ lại một mục khi xoá, như thứ luật bắt lưu.
    keeps_one: bool,
    /// Bản xuất của những người này lỗi.
    unreadable: Mutex<HashSet<Uuid>>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for Shelf {
    async fn export(&self, _: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        if self.unreadable.lock().unwrap().contains(&user_id) {
            return Err(Error::internal("the shelf cannot be read"));
        }
        let count = self.items.lock().unwrap().get(&user_id).copied().unwrap_or_default();
        Ok(json!(vec!["item"; count]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for Shelf {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else { return Ok(()) };
        if *self.stuck.lock().unwrap() {
            return Err(Error::internal("the shelf is locked"));
        }
        self.items.lock().unwrap().insert(user_id, usize::from(self.keeps_one));
        Ok(())
    }
}

struct ShelfModule(Arc<Shelf>);

impl Module for ShelfModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("shelf", "Test module that keeps things of people.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn PersonalData>(self.0.clone())?;
        context.subscribe(Subscription::new(USER_DELETED, self.0.clone()))
    }
}

/// Gói của khách: mọi module, cho tới khi `off` thì không còn module nào.
#[derive(Default)]
struct NoModules {
    off: AtomicBool,
}

#[autoxide_kernel::async_trait]
impl Entitlements for NoModules {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let plan = TenantEntitlements::default();
        let on = plan.clone().enable_module("privacy").enable_module("shelf").enable_module("auth");
        Ok(Arc::new(if self.off.load(Ordering::SeqCst) { plan } else { on }))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Mỗi người có hai mục ở module kia, một yêu cầu xoá và một yêu cầu hạn chế đang mở; rồi mất tài khoản mà không event nào tới đây.
async fn start(test: &TestDatabase, shelf: Shelf) -> (TestApp, Arc<Shelf>, Arc<Gate>) {
    start_with(test, shelf, None).await
}

async fn start_with(
    test: &TestDatabase,
    shelf: Shelf,
    plan: Option<Arc<NoModules>>,
) -> (TestApp, Arc<Shelf>, Arc<Gate>) {
    let (gate, shelf) = (Arc::new(Gate::default()), Arc::new(shelf));
    let mut builder = TestApp::builder(test);
    if let Some(plan) = plan {
        let plan: Arc<dyn Entitlements> = plan;
        builder = builder.provide(plan);
    }
    let app = builder
        .user("ada", ADA, &[])
        .user("bob", BOB, &[])
        .user("dpo", DPO, &ALL)
        .module(Accounts::new(gate.clone()))
        // Sau `privacy`: phần của `privacy` luôn dọn trước.
        .module(crate::module())
        .module(ShelfModule(shelf.clone()))
        .build()
        .await
        .unwrap();
    purpose(&app, "offers").await;
    for (name, id) in PEOPLE {
        for kind in ["delete", "restrict", "access"] {
            let body = json!({"kind": kind, "details": "Please."});
            let (status, body) = rest(&app, "POST", "/me/requests", name, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        shelf.items.lock().unwrap().insert(Uuid::from_u128(id), 2);
    }
    while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    gate.deleted.lock().unwrap().extend(PEOPLE.map(|(_, id)| Uuid::from_u128(id)));
    (app, shelf, gate)
}

async fn hours(app: &TestApp, hours: i64) {
    for _ in 0..hours.div_euclid(2) {
        app.clock().advance(Duration::from_hours(2));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

/// `(loại, trạng thái, phần còn lại)` các yêu cầu của `user`.
async fn requests(app: &TestApp, user: u128) -> Vec<(String, String, Value)> {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let rows = read.find::<Request>().filter(Request::USER_ID.eq(Uuid::from_u128(user)));
    let rows = rows.order_asc(Request::ID).all().await.unwrap();
    rows.into_iter()
        .map(|row| {
            assert_eq!(row.details.is_empty(), row.subject_deleted_at.is_some());
            let evidence: Value =
                row.evidence.map_or(Value::Null, |text| serde_json::from_str(&text).unwrap());
            (row.kind, row.status, evidence["account_deleted"]["remaining"].clone())
        })
        .collect()
}

fn is(kind: &str, status: &str, remaining: Value) -> (String, String, Value) {
    (kind.to_owned(), status.to_owned(), remaining)
}

async fn resumed(app: &TestApp) -> usize {
    let names = events(app.database()).await;
    names.iter().filter(|name| *name == "privacy.processing_resumed").count()
}

/// Module kia chưa dọn được thì yêu cầu xoá và hạn chế còn mở, hạn chế còn hiệu lực, nhân sự không đóng thay được; dọn xong thì đóng.
#[tokio::test]
async fn cho_moi_module_don_xong_roi_moi_dong() {
    TestDatabase::run(async |test| {
        let (app, shelf, _) = start(test, Shelf::default()).await;
        *shelf.stuck.lock().unwrap() = true;
        hours(&app, 48).await;
        let open = [
            is("delete", "received", Value::Null),
            is("restrict", "received", Value::Null),
            is("access", "cancelled", Value::Null),
        ];
        assert_eq!(requests(&app, ADA).await, open);
        assert_eq!(resumed(&app).await, 0);
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let consents = app.api::<dyn Consents>().unwrap();
        assert!(consents.is_restricted(&tenant, ada, "offers").await.unwrap());
        let uri = format!("/requests?user_id={ada}&order=asc");
        let (_, list) = rest(&app, "GET", &uri, "dpo", None).await;
        let id = list["data"][0]["id"].as_str().unwrap();
        let body = json!({"outcome": "completed", "resolution": "Done."});
        let (status, body) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "privacy.request_closing_itself");

        *shelf.stuck.lock().unwrap() = false;
        hours(&app, 6).await;
        let done = [
            is("delete", "completed", json!({})),
            is("restrict", "cancelled", json!({})),
            is("access", "cancelled", Value::Null),
        ];
        for (_, id) in PEOPLE {
            assert_eq!(requests(&app, id).await, done);
        }
        assert_eq!(resumed(&app).await, 2);
        hours(&app, 48).await;
        assert_eq!((requests(&app, ADA).await, resumed(&app).await), (done.to_vec(), 2));
    })
    .await
    .unwrap();
}

/// Module dọn xong mà vẫn giữ một phần: yêu cầu xoá nêu phần đó, hạn chế giữ hiệu lực với nó.
#[tokio::test]
async fn phan_con_lai_duoc_neu_va_van_bi_han_che() {
    TestDatabase::run(async |test| {
        let (app, _, _) = start(test, Shelf { keeps_one: true, ..Shelf::default() }).await;
        hours(&app, 48).await;
        let done = [
            is("delete", "completed", json!({"shelf": 1})),
            is("restrict", "completed", json!({"shelf": 1})),
            is("access", "cancelled", Value::Null),
        ];
        assert_eq!(requests(&app, ADA).await, done);
        assert_eq!(resumed(&app).await, 0);
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let consents = app.api::<dyn Consents>().unwrap();
        assert!(consents.is_restricted(&tenant, ada, "offers").await.unwrap());
    })
    .await
    .unwrap();
}

/// Không đếm được phần của một người thì yêu cầu của họ còn mở, người sau vẫn được làm; đếm lại được thì lượt sau làm nốt.
#[tokio::test]
async fn mot_nguoi_loi_khong_chan_nguoi_sau() {
    TestDatabase::run(async |test| {
        let (app, shelf, _) = start(test, Shelf::default()).await;
        shelf.unreadable.lock().unwrap().insert(Uuid::from_u128(ADA));
        hours(&app, 24 * 4).await;
        assert_eq!(requests(&app, ADA).await[0], is("delete", "received", Value::Null));
        assert_eq!(requests(&app, BOB).await[0], is("delete", "completed", json!({})));
        shelf.unreadable.lock().unwrap().clear();
        hours(&app, 48).await;
        assert_eq!(requests(&app, ADA).await[0], is("delete", "completed", json!({})));
    })
    .await
    .unwrap();
}

/// Gói của khách không còn module này: event xoá vẫn tới, và việc dọn, đóng yêu cầu theo nó cũng không bị gói giữ lại.
#[tokio::test]
async fn goi_khong_co_module_van_don_va_dong() {
    TestDatabase::run(async |test| {
        let plan = Arc::new(NoModules::default());
        let (app, shelf, _) = start_with(test, Shelf::default(), Some(plan.clone())).await;
        plan.off.store(true, Ordering::SeqCst);
        hours(&app, 48).await;
        assert_eq!(shelf.items.lock().unwrap()[&Uuid::from_u128(ADA)], 0);
        assert_eq!(requests(&app, ADA).await[0], is("delete", "completed", json!({})));
    })
    .await
    .unwrap();
}

/// Không hỏi được ai còn tài khoản (khách đang dời, module tài khoản lỗi): yêu cầu của người đã xoá, không còn job nào của nó, vẫn được lượt
/// quét đóng.
#[tokio::test]
async fn khong_hoi_duoc_tai_khoan_van_dong_yeu_cau() {
    for broken in [false, true] {
        TestDatabase::run(async |test| {
            let (app, _, gate) = start(test, Shelf::default()).await;
            // Như module đang tắt lúc event tới: dọn mà không xếp job.
            let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
            let event = Uuid::now_v7();
            crate::forget::forget_user(None, None, &tenant, ada, event).await.unwrap();
            assert_eq!(requests(&app, ADA).await[0].1, "received");
            let held = if broken { &gate.broken } else { &gate.moving };
            held.store(true, Ordering::SeqCst);
            hours(&app, 48).await;
            assert_eq!(requests(&app, ADA).await[0].1, "completed", "broken: {broken}");
            assert_eq!(requests(&app, BOB).await[0].1, "received", "chưa biết Bob còn không");
        })
        .await
        .unwrap();
    }
}

/// Chờ lâu thì hỏi thưa dần; lỗi "khách đang dời" nêu lúc bắt đầu thì tính từ lúc đó, lỗi khác không thành hoãn.
#[test]
fn hoan_thua_dan() {
    let wait = |ago: Duration| {
        let now = Timestamp::now();
        let at = crate::held::wait(crate::held::MODULES, now - ago).at();
        at.as_unix_seconds() - now.as_unix_seconds()
    };
    assert!((14..=16).contains(&wait(Duration::ZERO)));
    assert!((599..=601).contains(&wait(Duration::from_hours(2))));
    assert!((3599..=3601).contains(&wait(Duration::from_hours(25))));
    let since = Timestamp::now() - Duration::from_hours(30);
    let moving = Error::unavailable(crate::accounts::TENANTS_MOVING, "Moving since {since}.")
        .with_param("since", format!("{since:?}"));
    let put_off = Deferred::of(&crate::held::put_off(moving)).unwrap();
    assert!(put_off.at() > Timestamp::now() + Duration::from_mins(50));
    assert!(Deferred::of(&crate::held::put_off(Error::internal("down"))).is_none());
}
