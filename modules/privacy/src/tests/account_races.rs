//! Khoá hay xoá tài khoản chạy cùng lúc với một lần trả lời đồng ý: lần trả lời ghi trước lúc khoá bị vô hiệu, ghi sau thì giữ; tài
//! khoản đã xoá thì không câu trả lời nào ở lại như của người còn đó, giấy tờ kèm theo luôn có hạn. Chạy trên SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    ConsentChannel, Guardian, GuardianRelation, Subject, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

use super::subject_requests::service;
use super::*;
use crate::api::Subjects;
use crate::consent::{ConsentInput, Party, Recorder};
use crate::entity::{Consent, ConsentState};
use crate::takeover::AccessRevokedListener;

const LATER: std::time::Duration = std::time::Duration::from_millis(300);

fn ada() -> Uuid {
    Uuid::from_u128(ADA)
}

async fn purpose_id(app: &TestApp, key: &str) -> String {
    purpose(app, key).await["id"].as_str().unwrap().to_owned()
}

async fn agree(app: &TestApp, purpose: &str) {
    let body = json!({"granted": true, "notice_version": 1});
    let uri = format!("/me/consents/{purpose}");
    let (status, body) = rest(app, "PUT", &uri, "ada", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn yes(purpose: &str, evidence: Option<&str>) -> ConsentInput {
    ConsentInput {
        purpose_id: purpose.parse().unwrap(),
        granted: true,
        notice_version: 1,
        channel: "paper".to_owned(),
        evidence: evidence.map(str::to_owned),
        party: Party::Subject,
    }
}

async fn states(app: &TestApp) -> Vec<ConsentState> {
    let read = app.default_tenant();
    let read = read.db().read_latest();
    read.find::<ConsentState>().filter(ConsentState::USER_ID.eq(ada())).all().await.unwrap()
}

async fn ledger(app: &TestApp) -> Vec<Consent> {
    let read = app.default_tenant();
    let read = read.db().read_latest();
    read.find::<Consent>().filter(Consent::USER_ID.eq(ada())).all().await.unwrap()
}

/// Event "tài khoản bị khoá hết cửa vào" lúc `at`.
fn locked(app: &TestApp, at: Timestamp) -> Delivered {
    let mut event = Delivered::new(
        app.default_tenant().clone(),
        "auth",
        autoxide_kernel::unstable::accounts::ACCESS_REVOKED.to_owned(),
        json!({"after": {"user_id": ada(), "reason": "locked_out"}}),
    );
    event.occurred_at = at;
    event
}

fn listener(app: &TestApp) -> AccessRevokedListener {
    AccessRevokedListener(Arc::new(service(app)))
}

/// Lần đồng ý chưa commit lúc event được xử lý: ghi trước lúc khoá thì vô hiệu, sau thì giữ, dù đã có dòng trạng thái hay chưa. Ghi đúng
/// lúc khoá (cùng micro giây) thì vô hiệu.
#[tokio::test]
async fn khoa_tai_khoan_cho_lan_dong_y_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for (round, after) in [(0, false), (1, false), (2, true), (3, true)] {
            // Vòng chẵn: chưa từng trả lời mục đích này.
            let purpose = purpose_id(&app, &format!("offers.{round}")).await;
            if round % 2 == 1 {
                agree(&app, &purpose).await;
            }
            let early = Timestamp::now();
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
            let transaction = tenant.db().begin_write().await.unwrap();
            let input = yes(&purpose, None);
            service(&app)
                .append(&transaction, &tenant, Recorder::Module, ada(), input)
                .await
                .unwrap();
            let event = locked(&app, if after { early } else { Timestamp::now() });
            let listener = listener(&app);
            let (handled, ()) = tokio::join!(listener.handle(&event), async {
                tokio::time::sleep(LATER).await;
                transaction.commit().await.unwrap();
            });
            handled.unwrap();
            let state = states(&app).await;
            let state = state.iter().find(|s| s.purpose_id.to_string() == purpose).unwrap();
            assert_eq!(state.granted, after, "vòng {round}");
        }
        let purpose = purpose_id(&app, "exact").await;
        agree(&app, &purpose).await;
        let last = ledger(&app).await.iter().map(|record| record.recorded_at).max().unwrap();
        listener(&app).handle(&locked(&app, last)).await.unwrap();
        assert!(states(&app).await.iter().all(|state| !state.granted), "đúng lúc khoá");
    })
    .await
    .unwrap();
}

/// Cha mẹ đồng ý SAU lúc khoá không giữ lại được đồng ý của trẻ ghi TRƯỚC đó.
#[tokio::test]
async fn cha_me_dong_y_sau_khong_giu_dong_y_cu_cua_tre() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose_id(&app, "offers").await;
        let (tenant, child) = (app.default_tenant(), Subject::User(ada()));
        let year = crate::rules::vietnam_date(Timestamp::now()).year() - 10;
        let birth = Date::new(year, 1, 1).unwrap();
        let registry = app.api::<dyn Subjects>().unwrap();
        registry.record_birth_date(&tenant, &child, birth).await.unwrap();
        let subjects = app.api::<dyn SubjectConsents>().unwrap();
        let grant = || SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form");
        subjects.record_subject_consent(&tenant, &child, grant()).await.unwrap();
        let at = Timestamp::now();
        let parent = Guardian::new(GuardianRelation::Parent, "Mother");
        subjects.record_subject_consent(&tenant, &child, grant().guardian(parent)).await.unwrap();
        listener(&app).handle(&locked(&app, at)).await.unwrap();
        let state = states(&app).await.remove(0);
        assert_eq!((state.granted, state.guardian_granted), (false, true));
    })
    .await
    .unwrap();
}

/// Khoá tài khoản và đổi người đại diện cùng vô hiệu nhiều đồng ý của một người: không khoá chéo nhau.
#[tokio::test]
async fn khoa_tai_khoan_va_doi_nguoi_dai_dien_khong_khoa_cheo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let mut purposes = Vec::new();
        for index in 0..7 {
            purposes.push(purpose_id(&app, &format!("offers.{index}")).await);
        }
        let subject = json!({"kind": "user", "value": ada()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(subject)).await;
        // Ghi ngược rồi ghi lại xuôi: thứ tự dòng trên đĩa ngược thứ tự ID.
        for purpose in purposes.iter().rev().chain(&purposes) {
            agree(&app, purpose).await;
        }
        // Có thống kê thì Postgres quét tuần tự bảng nhỏ, tức theo thứ tự trên đĩa.
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        all.sql("ANALYZE privacy_consent_state").execute().await.unwrap();
        all.commit().await.unwrap();
        // Giữ dòng ở giữa: hai bên cùng khoá được vài dòng rồi mới chờ nhau.
        let transaction = tenant.db().begin_write().await.unwrap();
        let middle: Uuid = purposes[3].parse().unwrap();
        transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(ada()))
            .filter(ConsentState::PURPOSE_ID.eq(middle))
            .for_update()
            .one()
            .await
            .unwrap();
        let uri = format!("/subjects/{}/representative", ada());
        let service = service(&app);
        let ((status, body), voided, ()) = tokio::join!(
            rest(&app, "PUT", &uri, "dpo", Some(json!({"basis": "Decision 1"}))),
            service.void_consents_before(&tenant, ada(), Timestamp::now()),
            async {
                tokio::time::sleep(LATER).await;
                transaction.commit().await.unwrap();
            }
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        voided.unwrap();
        assert!(states(&app).await.iter().all(|state| !state.granted));
    })
    .await
    .unwrap();
}

/// Tài khoản của module `auth` giả: khi `armed`, trả "còn" rồi chờ, để test xoá tài khoản đúng sau lần hỏi đó.
#[derive(Default)]
struct Gate {
    gone: AtomicBool,
    armed: AtomicBool,
    asked: Notify,
    go: Notify,
}

struct Accounts(Arc<Gate>);

#[autoxide_kernel::async_trait]
impl ResourceResolver for Accounts {
    async fn resolve(&self, _: &TenantContext, _: &str) -> Result<Option<Resource>, Error> {
        let found = (!self.0.gone.load(Ordering::SeqCst)).then(|| Resource::new("Ada"));
        if self.0.armed.swap(false, Ordering::SeqCst) {
            self.0.asked.notify_one();
            self.0.go.notified().await;
        }
        Ok(found)
    }
}

#[cfg(test)]
impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("auth.user", Arc::new(Accounts(self.0.clone())))
    }
}

/// Gọi `method uri` (bằng `dpo`), và xoá tài khoản của Ada cùng phần của module này đúng sau lần gọi ấy hỏi tài khoản còn không.
async fn delete_account_during(
    test: &TestDatabase,
    call: impl AsyncFnOnce(&TestApp, &str) -> (String, String, Value),
) -> (TestApp, StatusCode) {
    let gate = Arc::new(Gate::default());
    let app = app_with(test, &gate).await;
    let purpose = purpose_id(&app, "offers").await;
    let (method, uri, body) = call(&app, &purpose).await;
    gate.armed.store(true, Ordering::SeqCst);
    let ((status, _), ()) = tokio::join!(rest(&app, &method, &uri, "dpo", Some(body)), async {
        gate.asked.notified().await;
        gate.gone.store(true, Ordering::SeqCst);
        // Cùng thứ tự với bên nghe `auth.user_deleted`.
        let tenant = app.default_tenant();
        service(&app).forget_user(&tenant, ada(), Uuid::now_v7()).await.unwrap();
        crate::subjects::forget_user(&tenant, ada()).await.unwrap();
        gate.go.notify_one();
    });
    (app, status)
}

#[tokio::test]
async fn bam_link_rut_dung_luc_tai_khoan_bi_xoa() {
    TestDatabase::run(async |test| {
        let (app, status) = delete_account_during(test, async |app, purpose| {
            let uri = format!("/subjects/{}/withdrawal-token?purpose_id={purpose}", ada());
            let (_, token) = rest(app, "GET", &uri, "dpo", None).await;
            let body = json!({"token": token["data"]["token"]});
            ("POST".to_owned(), "/withdrawals".to_owned(), body)
        })
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(states(&app).await.is_empty(), "không còn trạng thái của người đã xoá");
        assert!(ledger(&app).await.iter().all(|record| record.evidence.is_none()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_su_ghi_dong_y_dung_luc_tai_khoan_bi_xoa() {
    TestDatabase::run(async |test| {
        let (app, status) = delete_account_during(test, async |_, purpose| {
            let body = json!({"granted": true, "notice_version": 1, "channel": "paper",
                              "evidence": "form 12"});
            ("PUT".to_owned(), format!("/users/{}/consents/{purpose}", ada()), body)
        })
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(states(&app).await.is_empty(), "không còn trạng thái của người đã xoá");
        assert!(ledger(&app).await.iter().all(|record| record.proof_until.is_some()));
    })
    .await
    .unwrap();
}

/// Lần đồng ý hay lần rút đã ghi mà chưa commit khi phần của người bị xoá được dọn: lệnh dọn chờ nó, rồi dọn cả nó.
#[tokio::test]
async fn don_nguoi_da_xoa_cho_cau_tra_loi_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (tenant, service) = (app.default_tenant(), service(&app));
        let purpose = purpose_id(&app, "offers").await;
        for granted in [true, false] {
            let input = ConsentInput { granted, ..yes(&purpose, Some("form 12")) };
            let transaction = tenant.db().begin_write().await.unwrap();
            service.append(&transaction, &tenant, Recorder::Module, ada(), input).await.unwrap();
            let (forgotten, ()) =
                tokio::join!(service.forget_user(&tenant, ada(), Uuid::now_v7()), async {
                    tokio::time::sleep(LATER).await;
                    transaction.commit().await.unwrap();
                });
            forgotten.unwrap();
            assert!(states(&app).await.is_empty(), "{granted}");
            let kept = |record: &Consent| record.evidence.is_none() || record.proof_until.is_some();
            assert!(ledger(&app).await.iter().all(kept), "{granted}");
        }
    })
    .await
    .unwrap();
}

async fn app_with(test: &TestDatabase, gate: &Arc<Gate>) -> TestApp {
    TestApp::builder(test)
        .user("dpo", DPO, &ALL)
        .module(Accounts(gate.clone()))
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Người có dòng chủ thể mà tài khoản vừa bị xoá, dọn mới xong nửa đầu: nhân sự không ghi được nữa.
#[tokio::test]
async fn giua_hai_phan_don_thi_khong_ghi_duoc() {
    TestDatabase::run(async |test| {
        let gate = Arc::new(Gate::default());
        let app = app_with(test, &gate).await;
        let purpose = purpose_id(&app, "offers").await;
        let subject = json!({"kind": "user", "value": ada()});
        let (status, body) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(subject)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        gate.gone.store(true, Ordering::SeqCst);
        let tenant = app.default_tenant();
        service(&app).forget_user(&tenant, ada(), Uuid::now_v7()).await.unwrap();
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form"});
        let uri = format!("/users/{}/consents/{purpose}", ada());
        let (status, body) = rest(&app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(states(&app).await.is_empty() && ledger(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Chủ thể không có tài khoản: module tài khoản không biết họ, câu trả lời của họ không bị dọn. Xoá họ cùng lúc với đóng yêu cầu rút của
/// họ thì hai lệnh xếp hàng, không khoá chéo nhau.
#[tokio::test]
async fn chu_the_khong_tai_khoan_ghi_dong_va_xoa() {
    TestDatabase::run(async |test| {
        let gate = Arc::new(Gate::default());
        gate.gone.store(true, Ordering::SeqCst);
        let app = app_with(test, &gate).await;
        let purpose = purpose_id(&app, "offers").await;
        let guest = json!({"kind": "email", "value": "guest@example.com"});
        let (_, guest) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(guest)).await;
        let guest = guest["data"]["id"].as_str().unwrap().to_owned();
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form"});
        let uri = format!("/subjects/{guest}/consents/{purpose}");
        let (status, body) = rest(&app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let uri = format!("/subjects/{guest}/consents");
        let (_, list) = rest(&app, "GET", &uri, "dpo", None).await;
        assert_eq!(list["data"][0]["granted"], true, "{list}");

        let body = json!({"user_id": guest, "kind": "withdraw_consent", "channel": "paper"});
        let (_, request) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        let uri = format!("/requests/{}/close", request["data"]["id"].as_str().unwrap());
        // Giữ dòng mục đích: lệnh đóng đã khoá yêu cầu rồi chờ ở đây, lệnh xoá tới sau.
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let id: Uuid = purpose.parse().unwrap();
        let find = transaction.find::<crate::entity::Purpose>();
        find.filter(crate::entity::Purpose::ID.eq(id)).for_update().one().await.unwrap();
        let close = json!({"outcome": "completed", "resolution": "Done."});
        let (closed, erased, ()) = tokio::join!(
            rest(&app, "POST", &uri, "dpo", Some(close)),
            async {
                tokio::time::sleep(LATER / 2).await;
                erase_subject(&app, "dpo", &guest).await
            },
            async {
                tokio::time::sleep(LATER * 2).await;
                transaction.commit().await.unwrap();
            }
        );
        assert!(!closed.0.is_server_error(), "{}", closed.1);
        assert!(erased.0.is_success(), "{}", erased.1);
    })
    .await
    .unwrap();
}
