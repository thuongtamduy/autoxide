//! Khoá hay xoá tài khoản chạy cùng lúc với một lần trả lời đồng ý: lần trả lời ghi trước lúc khoá bị vô hiệu, ghi sau thì giữ; tài
//! khoản đã xoá thì không câu trả lời nào ở lại như của người còn đó, giấy tờ kèm theo luôn có hạn. Chạy trên SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::{
    ConsentChannel, Guardian, GuardianRelation, Subject, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::accounts::{Accounts, Gate};
use super::subject_requests::service;
use super::*;
use crate::api::Subjects;
use crate::consent::{ConsentInput, Party, Recorder};
use crate::entity::{Consent, ConsentState};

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

/// Khoá tài khoản xếp hàng với lần đồng ý đang ghi, theo thứ tự database ghi: đồng ý ghi trước thì vô hiệu, ghi sau thì giữ, dù đã có dòng
/// trạng thái hay chưa.
#[tokio::test]
async fn khoa_tai_khoan_xep_hang_voi_lan_dong_y_dang_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        for (round, after) in [(0, false), (1, false), (2, true), (3, true)] {
            // Vòng chẵn: chưa từng trả lời mục đích này.
            let purpose = purpose_id(&app, &format!("offers.{round}")).await;
            if round % 2 == 1 {
                agree(&app, &purpose).await;
            }
            let transaction = tenant.db().begin_write().await.unwrap();
            if after {
                // Khoá tài khoản chưa commit: lần đồng ý chờ nó.
                let lock = app.api::<dyn AccountLockOut>().unwrap();
                lock.locked_out(&transaction, &tenant, ada()).await.unwrap();
                tokio::join!(agree(&app, &purpose), async {
                    tokio::time::sleep(LATER).await;
                    transaction.commit().await.unwrap();
                });
            } else {
                let input = yes(&purpose, None);
                service(&app)
                    .append(&transaction, &tenant, Recorder::Module, ada(), input)
                    .await
                    .unwrap();
                tokio::join!(lock_out(&app, &tenant, ada()), async {
                    tokio::time::sleep(LATER).await;
                    transaction.commit().await.unwrap();
                });
            }
            let state = states(&app).await;
            let state = state.iter().find(|s| s.purpose_id.to_string() == purpose).unwrap();
            assert_eq!(state.granted, after, "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Lần khoá tài khoản không thành (transaction bỏ) thì đồng ý còn nguyên.
#[tokio::test]
async fn khoa_tai_khoan_bi_bo_thi_dong_y_con() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        agree(&app, &purpose_id(&app, "offers").await).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let lock = app.api::<dyn AccountLockOut>().unwrap();
        lock.locked_out(&transaction, &tenant, ada()).await.unwrap();
        transaction.rollback().await.unwrap();
        assert!(states(&app).await[0].granted);
        assert_eq!(ledger(&app).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Khoá tài khoản chỉ vô hiệu lời của chính chủ: đồng ý của cha mẹ không đi qua tài khoản đó, và cũng không giữ lại được lời của trẻ.
#[tokio::test]
async fn khoa_tai_khoan_chi_vo_hieu_loi_cua_tre() {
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
        let parent = Guardian::new(GuardianRelation::Parent, "Mother");
        subjects.record_subject_consent(&tenant, &child, grant().guardian(parent)).await.unwrap();
        lock_out(&app, &tenant, ada()).await;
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
        let ((status, body), (), ()) = tokio::join!(
            rest(&app, "PUT", &uri, "dpo", Some(json!({"basis": "Decision 1"}))),
            lock_out(&app, &tenant, ada()),
            async {
                tokio::time::sleep(LATER).await;
                transaction.commit().await.unwrap();
            }
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(states(&app).await.iter().all(|state| !state.granted));
    })
    .await
    .unwrap();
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
        settle(&app).await;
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
        assert_eq!(status, StatusCode::OK);
        settle(&app).await;
        assert!(states(&app).await.is_empty(), "không còn trạng thái của người đã xoá");
        assert!(ledger(&app).await.iter().all(|record| record.proof_until.is_some()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_su_ghi_yeu_cau_dung_luc_tai_khoan_bi_xoa() {
    TestDatabase::run(async |test| {
        let (app, status) = delete_account_during(test, async |_, _| {
            let body = json!({"user_id": ada(), "kind": "access", "channel": "paper",
                              "details": "Called from home."});
            ("POST".to_owned(), "/requests".to_owned(), body)
        })
        .await;
        assert_eq!(status, StatusCode::CREATED);
        settle(&app).await;
        let (_, list) = rest(&app, "GET", "/requests", "dpo", None).await;
        assert_eq!(list["data"][0]["details"], "", "{list}");
        assert!(list["data"][0]["subject_deleted_at"].is_string(), "{list}");
    })
    .await
    .unwrap();
}

/// Tài khoản đã xoá từ trước: nhân sự không tạo được yêu cầu, lỗi nói rõ; chủ thể không có tài khoản thì vẫn tạo được.
#[tokio::test]
async fn khong_tao_yeu_cau_cho_tai_khoan_da_xoa() {
    TestDatabase::run(async |test| {
        let gate = Arc::new(Gate::default());
        gate.gone.store(true, Ordering::SeqCst);
        let app = app_with(test, &gate).await;
        let body = json!({"user_id": ada(), "kind": "access", "channel": "paper"});
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "privacy.subject_not_found");
        let guest = json!({"kind": "email", "value": "guest@example.com"});
        let (_, guest) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(guest)).await;
        let body = json!({"user_id": guest["data"]["id"], "kind": "access", "channel": "paper"});
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        settle(&app).await;
        let (_, list) = rest(&app, "GET", "/requests", "dpo", None).await;
        assert_eq!(list["data"][0]["subject_deleted_at"], Value::Null, "{list}");
    })
    .await
    .unwrap();
}

/// Module tài khoản lỗi ngay sau khi câu trả lời được ghi: người gọi vẫn nhận câu trả lời đúng, việc hỏi lại chạy tới khi được, không dọn nhầm.
#[tokio::test]
async fn module_tai_khoan_loi_sau_khi_ghi_khong_thanh_loi_cua_nguoi_goi() {
    // Đặt giờ bắt đầu (10 giờ sáng ở Việt Nam): test tua 12 giờ, chạy buổi chiều thì đi qua lượt quét 2 giờ đêm, lượt đó
    // dọn người đã xoá là đúng và khẳng định cuối đỏ.
    let morning = Timestamp::from_utc(2031, 6, 18, 3, 0, 0);
    TestDatabase::run_at(morning, async |test| {
        let gate = Arc::new(Gate::default());
        let app = app_with(test, &gate).await;
        let purpose = purpose_id(&app, "offers").await;
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form"});
        let uri = format!("/users/{}/consents/{purpose}", ada());
        gate.armed.store(true, Ordering::SeqCst);
        let ((status, answer), ()) =
            tokio::join!(rest(&app, "PUT", &uri, "dpo", Some(body)), async {
                gate.asked.notified().await;
                gate.broken.store(true, Ordering::SeqCst);
                gate.go.notify_one();
            });
        assert_eq!(status, StatusCode::OK, "{answer}");
        app.run_jobs().await.unwrap();
        assert!(states(&app).await[0].granted, "chưa hỏi được thì không dọn");
        gate.broken.store(false, Ordering::SeqCst);
        settle(&app).await;
        assert!(states(&app).await[0].granted, "tài khoản còn thì không dọn");
        gate.gone.store(true, Ordering::SeqCst);
        settle(&app).await;
        assert!(states(&app).await[0].granted, "job đã xong: việc dọn là của event xoá");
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

/// Chạy hết job, kể cả lần chạy lại đang hẹn giờ.
async fn settle(app: &TestApp) {
    for _ in 0..3 {
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(2));
    }
}

async fn app_with(test: &TestDatabase, gate: &Arc<Gate>) -> TestApp {
    TestApp::builder(test)
        .user("dpo", DPO, &ALL)
        .module(Accounts::new(gate.clone()))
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

/// Phiên bị cắt giữa lúc request được cho vào và lúc ghi: đồng ý không ghi, lỗi của module tài khoản tới người gọi; rút thì vẫn ghi.
#[tokio::test]
async fn phien_da_bi_cat_thi_khong_ghi_dong_y() {
    TestDatabase::run(async |test| {
        let gate = Arc::new(Gate::default());
        let app = TestApp::builder(test)
            .user("ada", ADA, &[])
            .user("dpo", DPO, &ALL)
            .module(Accounts::new(gate.clone()))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let purpose = purpose_id(&app, "offers").await;
        let uri = format!("/me/consents/{purpose}");
        gate.signed_out.lock().unwrap().insert(ada());
        let grant = json!({"granted": true, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &uri, "ada", Some(grant)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(states(&app).await.is_empty() && ledger(&app).await.is_empty());
        let refuse = json!({"granted": false, "notice_version": 1});
        let (status, body) = rest(&app, "PUT", &uri, "ada", Some(refuse)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Nhân sự ghi thay không đi qua phiên của người đó.
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form"});
        let uri = format!("/users/{}/consents/{purpose}", ada());
        let (status, body) = rest(&app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}
