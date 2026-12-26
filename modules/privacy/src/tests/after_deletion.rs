//! Rút lời của một bên: event và sổ nói đúng đồng ý còn tính hay không. Ghi cho tài khoản đã xoá, do chính người đó hay nhân sự: không gì
//! ở lại. Chạy trên SQLite và Postgres.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::AccessPath;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    ConsentChannel, Guardian, GuardianRelation, Subject as Person, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use super::subject_requests::service;
use super::*;
use crate::api::{Consents, Subjects};
use crate::entity::{Consent, ConsentState, Request, Subject};

fn ada() -> Uuid {
    Uuid::from_u128(ADA)
}
async fn pid(app: &TestApp, key: &str) -> String {
    purpose(app, key).await["id"].as_str().unwrap().to_owned()
}

/// Module nghe `privacy.consent_recorded` đúng như docs/PRIVACY.md dặn: `withdrawal(&event)` trả người + mục đích thì dừng.
#[derive(Default)]
struct Mailing {
    stopped: Mutex<Vec<(Uuid, String)>>,
}
struct MailingModule(Arc<Mailing>);
#[autoxide_kernel::async_trait]
impl EventHandler for Mailing {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if let Some(who) = crate::api::withdrawal(event) {
            self.stopped.lock().unwrap().push(who);
        }
        Ok(())
    }
}
#[cfg(test)]
impl Module for MailingModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("mailing", "")
    }
    fn start(&mut self, c: &mut StartContext<'_>) -> Result<(), Error> {
        c.subscribe(Subscription::new(crate::api::CONSENT_RECORDED, self.0.clone()))
    }
}

#[derive(Default)]
struct Gate {
    gone: AtomicBool,
}
struct Accounts(Arc<Gate>);
#[autoxide_kernel::async_trait]
impl ResourceResolver for Accounts {
    async fn resolve(&self, _: &TenantContext, _: &str) -> Result<Option<Resource>, Error> {
        Ok((!self.0.gone.load(Ordering::SeqCst)).then(|| Resource::new("Ada")))
    }
}
#[cfg(test)]
impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
    }
    fn start(&mut self, c: &mut StartContext<'_>) -> Result<(), Error> {
        c.resource_type("auth.user", Arc::new(Accounts(self.0.clone())))
    }
}
async fn gated(test: &TestDatabase) -> (TestApp, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let app = TestApp::builder(test)
        .user("ada", ADA, &[])
        .user("dpo", DPO, &ALL)
        .module(Accounts(gate.clone()))
        .module(crate::module())
        .build()
        .await
        .unwrap();
    (app, gate)
}
async fn deleted(app: &TestApp, gate: &Gate) {
    gate.gone.store(true, Ordering::SeqCst);
    let t = app.default_tenant();
    service(app).forget_user(&t, ada(), Some(Uuid::now_v7())).await.unwrap();
    crate::subjects::forget_user(&t, ada()).await.unwrap();
}
async fn drain(app: &TestApp) {
    for _ in 0..4 {
        while app.run_jobs().await.unwrap() > 0 {}
        app.clock().advance(Duration::from_hours(2));
    }
}
async fn states(app: &TestApp) -> Vec<ConsentState> {
    app.default_tenant()
        .db()
        .read_latest()
        .find::<ConsentState>()
        .filter(ConsentState::USER_ID.eq(ada()))
        .all()
        .await
        .unwrap()
}
async fn ledger(app: &TestApp) -> Vec<Consent> {
    app.default_tenant()
        .db()
        .read_latest()
        .find::<Consent>()
        .filter(Consent::USER_ID.eq(ada()))
        .order_asc(Consent::ID)
        .all()
        .await
        .unwrap()
}
async fn say(app: &TestApp, key: &str, guardian: bool) -> Result<bool, Error> {
    let mut grant = SubjectConsent::grant(key, 1, ConsentChannel::Paper).evidence("form");
    if guardian {
        grant = grant.guardian(Guardian::new(GuardianRelation::Parent, "Mother"));
    }
    app.api::<dyn SubjectConsents>()
        .unwrap()
        .record_subject_consent(&app.default_tenant(), &Person::User(ada()), grant)
        .await
}
async fn born(app: &TestApp, age: i16) {
    let year = crate::rules::vietnam_date(Timestamp::now()).year();
    app.api::<dyn Subjects>()
        .unwrap()
        .record_birth_date(
            &app.default_tenant(),
            &Person::User(ada()),
            Date::new(year - age, 1, 1).unwrap(),
        )
        .await
        .unwrap();
}
async fn has(app: &TestApp, key: &str) -> bool {
    app.api::<dyn Consents>().unwrap().has_consent(&app.default_tenant(), ada(), key).await.unwrap()
}

async fn mailing(test: &TestDatabase) -> (TestApp, Arc<Mailing>) {
    let mail = Arc::new(Mailing::default());
    let app = TestApp::builder(test)
        .user("ada", ADA, &[])
        .user("dpo", DPO, &ALL)
        .module(crate::module())
        .module(MailingModule(mail.clone()))
        .build()
        .await
        .unwrap();
    (app, mail)
}

/// người vừa thành niên đồng ý lại sau yêu cầu rút; đóng yêu cầu chỉ rút lời cũ của mẹ. Module nghe event không được dừng.
#[tokio::test]
async fn dong_yeu_cau_rut_ben_cu_khong_bao_dung() {
    TestDatabase::run(async |test| {
        let (app, mail) = mailing(test).await;
        pid(&app, "offers").await;
        born(&app, 10).await;
        say(&app, "offers", true).await.unwrap();
        let (_, r) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "withdraw_consent"})))
                .await;
        born(&app, 20).await;
        assert!(say(&app, "offers", false).await.unwrap());
        while app.deliver_events().await.unwrap() > 0 {}
        assert!(mail.stopped.lock().unwrap().is_empty());
        let uri = format!("/requests/{}/close", r["data"]["id"].as_str().unwrap());
        let (s, b) = rest(
            &app,
            "POST",
            &uri,
            "dpo",
            Some(json!({"outcome": "completed", "resolution": "x"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        while app.deliver_events().await.unwrap() > 0 {}
        let stopped = mail.stopped.lock().unwrap().clone();
        assert_eq!(
            (has(&app, "offers").await, stopped.is_empty()),
            (true, true),
            "has_consent / module chưa dừng; withdrawal() trả {stopped:?}"
        );
    })
    .await
    .unwrap();
}

/// người có đại diện: đại diện đồng ý, tài khoản cũng bấm đồng ý; khoá tài khoản.
#[tokio::test]
async fn khoa_tai_khoan_khong_bao_dung_khi_dong_y_con_tinh() {
    TestDatabase::run(async |test| {
        let (app, mail) = mailing(test).await;
        pid(&app, "offers").await;
        born(&app, 5).await;
        say(&app, "offers", true).await.unwrap();
        say(&app, "offers", false).await.unwrap();
        assert!(has(&app, "offers").await);
        lock_out(&app, &app.default_tenant(), ada()).await;
        while app.deliver_events().await.unwrap() > 0 {}
        let stopped = mail.stopped.lock().unwrap().clone();
        assert_eq!(
            (has(&app, "offers").await, stopped.is_empty()),
            (true, true),
            "withdrawal() trả {stopped:?}"
        );
    })
    .await
    .unwrap();
}

/// Sổ phân biệt lần rút cả hai bên với lần chỉ rút lời của một bên.
#[tokio::test]
async fn so_phan_biet_rut_mot_ben_va_hai_ben() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut rows = Vec::new();
        for (n, guardian_again) in [(0, false), (1, true)] {
            let key = format!("offers.{n}");
            let p = pid(&app, &key).await;
            born(&app, 10).await;
            say(&app, &key, false).await.unwrap();
            say(&app, &key, true).await.unwrap();
            let (_, r) = rest(
                &app,
                "POST",
                "/me/requests",
                "ada",
                Some(json!({"kind": "withdraw_consent", "purpose_id": p})),
            )
            .await;
            if guardian_again {
                say(&app, &key, true).await.unwrap();
            }
            let uri = format!("/requests/{}/close", r["data"]["id"].as_str().unwrap());
            rest(
                &app,
                "POST",
                &uri,
                "dpo",
                Some(json!({"outcome": "completed", "resolution": "x"})),
            )
            .await;
            let last =
                ledger(&app).await.into_iter().rfind(|c| c.purpose_id.to_string() == p).unwrap();
            let state =
                states(&app).await.into_iter().find(|s| s.purpose_id.to_string() == p).unwrap();
            rows.push((
                last.party,
                last.evidence.unwrap().ends_with("(only this party's consent)"),
                state.guardian_granted,
            ));
        }
        let subject = "subject".to_owned();
        assert_eq!(rows, [(subject.clone(), false, false), (subject, true, true)]);
    })
    .await
    .unwrap();
}

/// tài khoản đã xoá và dọn xong từ lâu; nhân sự đăng ký chủ thể `user` ấy rồi ghi chữ tự do và ngày sinh.
#[tokio::test]
async fn khong_ghi_chu_the_cho_tai_khoan_da_xoa() {
    TestDatabase::run(async |test| {
        let (app, gate) = gated(test).await;
        deleted(&app, &gate).await;
        let a = rest(
            &app,
            "POST",
            "/subjects/resolve",
            "dpo",
            Some(json!({"kind": "user", "value": ada()})),
        )
        .await
        .0;
        let b = rest(
            &app,
            "PUT",
            &format!("/subjects/{}/representative", ada()),
            "dpo",
            Some(json!({"basis": "QD 12/2026 Toa an: Ada mat nang luc"})),
        )
        .await
        .0;
        let c = rest(
            &app,
            "PUT",
            &format!("/subjects/{}/birth-date", ada()),
            "dpo",
            Some(json!({"birth_date": "1990-02-03"})),
        )
        .await
        .0;
        assert_eq!([a, b, c], [StatusCode::NOT_FOUND; 3]);
        drain(&app).await;
        let row = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(Subject::SUBJECT_ID.eq(ada()))
            .one()
            .await
            .unwrap();
        let left = row.map(|r| (r.representative_basis, r.birth_date.map(|d| d.to_string())));
        assert_eq!(left, None);
    })
    .await
    .unwrap();
}

/// request của chính người dùng đã xác thực xong, tài khoản bị xoá và dọn xong rồi nó mới ghi.
#[tokio::test]
async fn tu_ghi_sau_khi_don_thi_duoc_don() {
    TestDatabase::run(async |test| {
        let (app, gate) = gated(test).await;
        let p = pid(&app, "offers").await;
        deleted(&app, &gate).await;
        let a = rest(
            &app,
            "PUT",
            &format!("/me/consents/{p}"),
            "ada",
            Some(json!({"granted": true, "notice_version": 1})),
        )
        .await
        .0;
        let b = rest(
            &app,
            "POST",
            "/me/requests",
            "ada",
            Some(json!({"kind": "access", "details": "So dien thoai 0901"})),
        )
        .await
        .0;
        let c =
            rest(&app, "PUT", "/me/birth-date", "ada", Some(json!({"birth_date": "1990-02-03"})))
                .await
                .0;
        drain(&app).await;
        let r: Vec<String> = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<Request>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.details)
            .collect();
        let row = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(Subject::SUBJECT_ID.eq(ada()))
            .one()
            .await
            .unwrap();
        assert_eq!(
            (
                states(&app).await.len(),
                r,
                row.and_then(|r| r.birth_date).is_some(),
                has(&app, "offers").await
            ),
            (0, vec![String::new()], false, false),
            "{a:?} {b:?} {c:?}"
        );
    })
    .await
    .unwrap();
}

/// yêu cầu xoá đang mở; job hỏi lại chạy sau khi tài khoản mất, trước khi event xoá tới.
#[tokio::test]
async fn bang_chung_xoa_co_id_event_toi_sau() {
    TestDatabase::run(async |test| {
        let (app, gate) = gated(test).await;
        let p = pid(&app, "offers").await;
        rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "delete"}))).await;
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form"});
        assert_eq!(
            rest(&app, "PUT", &format!("/users/{}/consents/{p}", ada()), "dpo", Some(body)).await.0,
            StatusCode::OK
        );
        gate.gone.store(true, Ordering::SeqCst);
        while app.run_jobs().await.unwrap() > 0 {}
        // Event `auth.user_deleted` tới sau.
        let event = Uuid::now_v7();
        let t = app.default_tenant();
        service(&app).forget_user(&t, ada(), Some(event)).await.unwrap();
        crate::subjects::forget_user(&t, ada()).await.unwrap();
        let r = t.db().read_latest().find::<Request>().one().await.unwrap().unwrap();
        assert_eq!(
            r.evidence.unwrap(),
            json!({"account_deleted": {"event_id": event}}).to_string()
        );
        let sql =
            "SELECT payload FROM privacy_events WHERE name = 'privacy.request_updated' ORDER BY id";
        let read = autoxide_testkit::all_tenants(app.database());
        let told: Vec<(String,)> = read.read().sql(sql).all().await.unwrap();
        assert!(told.last().unwrap().0.contains(&event.to_string()), "event nói cả bằng chứng đủ");
    })
    .await
    .unwrap();
}

/// Người của khách cha làm việc ở khách con bằng uỷ quyền, hay nhân sự hỗ trợ của nền tảng: tài khoản của họ không ở khách này, nên thứ họ
/// tự ghi không bị dọn như của người đã xoá tài khoản.
#[tokio::test]
async fn nguoi_cua_khach_khac_tu_ghi_khong_bi_don() {
    TestDatabase::run(async |test| {
        let delegated =
            Principal::new(ada(), []).with_access(AccessPath::Delegation(Uuid::from_u128(0xde1)));
        let supported = Principal::new(Uuid::from_u128(BOB), [])
            .with_access(AccessPath::Support(Uuid::from_u128(0x5a1)));
        // Module tài khoản của khách này không biết ai cả.
        let gate = Arc::new(Gate::default());
        gate.gone.store(true, Ordering::SeqCst);
        let app = TestApp::builder(test)
            .user("dpo", DPO, &ALL)
            .principal("ada", delegated)
            .principal("bob", supported)
            .module(Accounts(gate))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let purpose = pid(&app, "offers").await;
        for who in ["ada", "bob"] {
            let yes = json!({"granted": true, "notice_version": 1});
            let uri = format!("/me/consents/{purpose}");
            assert_eq!(rest(&app, "PUT", &uri, who, Some(yes)).await.0, StatusCode::OK);
            let ask = json!({"kind": "access", "details": "My data, please."});
            let (status, _) = rest(&app, "POST", "/me/requests", who, Some(ask)).await;
            assert_eq!(status, StatusCode::CREATED);
            let born = json!({"birth_date": "1990-02-03"});
            assert_eq!(
                rest(&app, "PUT", "/me/birth-date", who, Some(born)).await.0,
                StatusCode::OK
            );
        }
        drain(&app).await;
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let requests = read.find::<Request>().all().await.unwrap();
        assert!(requests.iter().all(|r| r.status == "received" && !r.details.is_empty()));
        assert!(read.find::<ConsentState>().all().await.unwrap().iter().all(|s| s.granted));
        let subjects = read.find::<Subject>().all().await.unwrap();
        assert_eq!(subjects.iter().filter(|s| s.birth_date.is_some()).count(), 2);
    })
    .await
    .unwrap();
}
