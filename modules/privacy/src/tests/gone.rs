//! Lần quét hằng ngày dọn dữ liệu của người không còn tài khoản ở khách nào (`gone.rs`), và nhân sự ghi thay người có tài khoản ở khách khác.
//! Chạy trên SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::privacy::{
    ConsentChannel, Subject as Person, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use super::accounts::{Accounts, Gate};
use super::*;
use crate::api::{Consents, Subjects};
use crate::entity::{Consent, ConsentState, Request, Subject};

async fn app_with(test: &TestDatabase) -> (TestApp, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let app = TestApp::builder(test)
        .user("ada", ADA, &[])
        .user("bob", BOB, &[])
        .user("dpo", DPO, &ALL)
        .module(Accounts::new(gate.clone()))
        .module(crate::module())
        .build()
        .await
        .unwrap();
    (app, gate)
}

/// Một ngày trôi qua, mọi job tới hạn đã chạy.
async fn a_day_later(app: &TestApp) {
    for _ in 0..5 {
        app.clock().advance(Duration::from_hours(6));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

/// Dữ liệu còn giữ về `user`: số trạng thái, nội dung yêu cầu, có dòng chủ thể không, số dòng sổ còn bằng chứng không hạn.
async fn kept(app: &TestApp, user: Uuid) -> (usize, Vec<String>, bool, usize) {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    let states = read.find::<ConsentState>().filter(ConsentState::USER_ID.eq(user));
    let requests = read.find::<Request>().filter(Request::USER_ID.eq(user));
    let subject = read.find::<Subject>().filter(Subject::SUBJECT_ID.eq(user));
    let ledger = read.find::<Consent>().filter(Consent::USER_ID.eq(user)).all().await.unwrap();
    (
        states.all().await.unwrap().len(),
        requests.all().await.unwrap().into_iter().map(|request| request.details).collect(),
        subject.exists().await.unwrap(),
        ledger.iter().filter(|row| row.evidence.is_some() && row.proof_until.is_none()).count(),
    )
}

/// `user` có đủ ba loại dữ liệu, ghi qua module khác và nhân sự.
async fn fill(app: &TestApp, user: Uuid) {
    let (tenant, person) = (app.default_tenant(), Person::User(user));
    let subjects = app.api::<dyn Subjects>().unwrap();
    let born = Date::new(1990, 2, 3).unwrap();
    subjects.record_birth_date(&tenant, &person, born).await.unwrap();
    let grant = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form 12");
    let consents = app.api::<dyn SubjectConsents>().unwrap();
    consents.record_subject_consent(&tenant, &person, grant).await.unwrap();
    let body = json!({"user_id": user, "kind": "access", "channel": "paper", "details": "Called."});
    let (status, body) = rest(app, "POST", "/requests", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Dữ liệu mồ côi của bản cũ (tài khoản xoá từ lâu, không event nào tới nữa): dọn hết sau một ngày, người khác giữ nguyên; người không có tài
/// khoản không bao giờ bị dọn; chạy lại không đổi gì thêm.
#[tokio::test]
async fn don_dong_mo_coi_cua_ban_cu() {
    TestDatabase::run(async |test| {
        let (app, gate) = app_with(test).await;
        purpose(&app, "offers").await;
        let (ada, bob) = (Uuid::from_u128(ADA), Uuid::from_u128(BOB));
        // Dòng chủ thể với căn cứ người đại diện, như nhân sự từng ghi được cho tài khoản đã xoá.
        let ghost = Uuid::from_u128(0x6057);
        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let at = Timestamp::now() - Duration::from_days(90);
        let row = Subject {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            subject_id: ghost,
            kind: "user".to_owned(),
            lookup_hash: "old".to_owned(),
            contact_id: None,
            birth_date: Date::new(1980, 1, 1),
            representative_basis: Some("Decision 12".to_owned()),
            erased_at: None,
            created_at: at,
            updated_at: at,
        };
        transaction.insert(row).exec().await.unwrap();
        transaction.commit().await.unwrap();
        for user in [ada, bob] {
            fill(&app, user).await;
        }
        let guest = json!({"kind": "email", "value": "guest@example.com"});
        let (_, guest) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(guest)).await;
        let guest: Uuid = guest["data"]["id"].as_str().unwrap().parse().unwrap();
        let grant = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form 9");
        let person = Person::Email("guest@example.com".to_owned());
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        consents.record_subject_consent(&tenant, &person, grant).await.unwrap();
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}

        // Sổ của người xoá tài khoản từ trước khi giấy tờ có hạn: chỉ còn dòng sổ, một lần đồng ý và một lần rút.
        let paper = Uuid::from_u128(0xbabe);
        fill(&app, paper).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let states = transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(paper));
        states.exec().await.unwrap();
        let subject = transaction.delete::<Subject>().filter(Subject::SUBJECT_ID.eq(paper));
        subject.exec().await.unwrap();
        let requests = transaction.delete::<Request>().filter(Request::USER_ID.eq(paper));
        requests.exec().await.unwrap();
        let given = transaction.find::<Consent>().filter(Consent::USER_ID.eq(paper)).one();
        let given = given.await.unwrap().unwrap();
        let taken = Consent { id: Uuid::now_v7(), granted: false, ..given.clone() };
        let by_system =
            Consent { id: Uuid::now_v7(), channel: "voided".to_owned(), ..taken.clone() };
        for row in [taken, by_system] {
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        // Từ đây Ada và người kia không còn tài khoản nào, mà không event nào báo.
        gate.deleted.lock().unwrap().extend([ada, ghost, paper]);
        a_day_later(&app).await;
        a_day_later(&app).await;
        assert_eq!(kept(&app, ada).await, (0, vec![String::new()], false, 0));
        assert_eq!(kept(&app, ghost).await, (0, vec![], false, 0));
        assert_eq!(kept(&app, bob).await, (1, vec!["Called.".to_owned()], true, 1));
        let read = tenant.db().read_latest();
        let ledger =
            read.find::<Consent>().filter(Consent::USER_ID.eq(paper)).order_asc(Consent::ID);
        let ledger = ledger.all().await.unwrap().into_iter();
        let ledger: Vec<(bool, bool)> =
            ledger.map(|row| (row.evidence.is_some(), row.proof_until.is_some())).collect();
        // Lần đồng ý giữ giấy tờ tới hạn, lần rút bỏ ngay, mã hệ thống ghi ở lại.
        assert_eq!(ledger, [(true, true), (false, false), (true, false)]);
        // Module tài khoản nói không biết ai cả: khách vẫn còn.
        gate.gone.store(true, Ordering::SeqCst);
        a_day_later(&app).await;
        assert_eq!(kept(&app, guest).await, (1, vec![], true, 1));
        let states = |rows: Vec<(String,)>| rows.len();
        let sql = "SELECT name FROM privacy_events ORDER BY id";
        let all = autoxide_testkit::all_tenants(app.database());
        let before = states(all.read().sql(sql).all().await.unwrap());
        a_day_later(&app).await;
        assert_eq!(states(all.read().sql(sql).all().await.unwrap()), before, "chạy lại");
    })
    .await
    .unwrap();
}

/// Module tài khoản không trả lời được thì không dọn ai; tài khoản vừa tạo trong ngày thì chưa hỏi (transaction tạo nó có thể chưa commit).
#[tokio::test]
async fn khong_don_khi_chua_chac() {
    TestDatabase::run(async |test| {
        let (app, gate) = app_with(test).await;
        purpose(&app, "offers").await;
        let tenant = app.default_tenant();
        let grant = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form 12");
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        gate.gone.store(true, Ordering::SeqCst);
        // Tới ngay trước lượt quét kế tiếp (02:00 giờ Việt Nam, 19:00 UTC) rồi mới ghi.
        let now = Timestamp::now().as_unix_seconds().rem_euclid(86_400);
        app.clock().advance(Duration::from_secs((18 * 3600 - now).rem_euclid(86_400)));
        let seconds = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
        let ada = Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0));
        consents.record_subject_consent(&tenant, &Person::User(ada), grant).await.unwrap();
        for _ in 0..5 {
            app.clock().advance(Duration::from_hours(1));
            while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        }
        assert_eq!(kept(&app, ada).await.0, 1, "tài khoản vừa tạo");
        gate.broken.store(true, Ordering::SeqCst);
        for _ in 0..12 {
            app.clock().advance(Duration::from_hours(4));
            app.run_jobs().await.unwrap();
        }
        assert_eq!(kept(&app, ada).await.0, 1, "không hỏi được");
        gate.broken.store(false, Ordering::SeqCst);
        a_day_later(&app).await;
        a_day_later(&app).await;
        assert_eq!(kept(&app, ada).await.0, 0, "hỏi được thì dọn");
    })
    .await
    .unwrap();
}

/// Quét hết mọi người dù nhiều hơn một lô, đúng những người không còn tài khoản.
#[tokio::test]
async fn quet_qua_nhieu_lo() {
    TestDatabase::run(async |test| {
        let (app, gate) = app_with(test).await;
        let purpose: Uuid = purpose(&app, "offers").await["id"].as_str().unwrap().parse().unwrap();
        let tenant = app.default_tenant();
        let at = Timestamp::now() - Duration::from_days(30);
        let transaction = tenant.db().begin_write().await.unwrap();
        let people: Vec<Uuid> = (0..1100).map(|n| Uuid::from_u128(0x1_0000 + n)).collect();
        for user_id in &people {
            let state = ConsentState {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                user_id: *user_id,
                purpose_id: purpose,
                granted: true,
                notice_version: 1,
                channel: "web".to_owned(),
                updated_at: at,
                guardian_granted: false,
                guardian_notice_version: None,
                guardian_updated_at: None,
                refused_at: None,
            };
            transaction.insert(state).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let gone: Vec<Uuid> = people.iter().copied().step_by(100).collect();
        gate.deleted.lock().unwrap().extend(gone.iter().copied());
        a_day_later(&app).await;
        let read = tenant.db().read_latest();
        let left = read.find::<ConsentState>().all().await.unwrap();
        assert_eq!(left.len(), people.len() - gone.len());
        assert!(left.iter().all(|state| !gone.contains(&state.user_id)));
    })
    .await
    .unwrap();
}

/// Người có tài khoản ở khách khác: đang có quyền vào thì nhân sự ghi thay được; hết quyền vào thì chỉ khi khách này đang giữ dữ liệu của họ;
/// không bao giờ bị dọn khi còn tài khoản, và được dọn khi tài khoản đó mất.
#[tokio::test]
async fn nhan_su_ghi_thay_nguoi_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, gate) = app_with(test).await;
        purpose(&app, "offers").await;
        let (ada, bob) = (Uuid::from_u128(ADA), Uuid::from_u128(BOB));
        let ask = |user: Uuid| json!({"user_id": user, "kind": "access", "channel": "paper"});
        // Còn quyền vào (`belongs`): ghi được dù chưa có gì.
        fill(&app, ada).await;
        gate.elsewhere.lock().unwrap().extend([ada, bob]);
        let (status, _) = rest(&app, "POST", "/requests", "dpo", Some(ask(ada))).await;
        assert_eq!(status, StatusCode::CREATED, "khách này đang giữ dữ liệu của họ");
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(ask(bob))).await;
        assert_eq!(
            (status, &body["code"]),
            (StatusCode::NOT_FOUND, &json!("privacy.subject_not_found"))
        );
        a_day_later(&app).await;
        a_day_later(&app).await;
        let users = app.api::<dyn Consents>().unwrap();
        assert!(users.has_consent(&app.default_tenant(), ada, "offers").await.unwrap());
        assert_eq!(kept(&app, ada).await.1, ["Called.", ""]);

        gate.deleted.lock().unwrap().insert(ada);
        a_day_later(&app).await;
        a_day_later(&app).await;
        assert_eq!(kept(&app, ada).await, (0, vec![String::new(), String::new()], false, 0));
        let (status, _) = rest(&app, "POST", "/requests", "dpo", Some(ask(ada))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Có khách đang dời hay module tài khoản lỗi: lần rút qua link vẫn được ghi, nhân sự vẫn ghi thay được; hỏi lại được thì người còn tài khoản giữ
/// nguyên, người đã mất được dọn.
#[tokio::test]
async fn chua_hoi_duoc_thi_van_ghi_roi_hoi_lai() {
    TestDatabase::run(async |test| {
        let (app, gate) = app_with(test).await;
        let purpose = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        let tenant = app.default_tenant();
        let people = [Uuid::from_u128(ADA), Uuid::from_u128(BOB)];
        let mut links = Vec::new();
        for user in people {
            // Khách này chỉ giữ ngày sinh của họ; họ chưa trả lời mục đích nào.
            let subjects = app.api::<dyn Subjects>().unwrap();
            let born = Date::new(1990, 2, 3).unwrap();
            subjects.record_birth_date(&tenant, &Person::User(user), born).await.unwrap();
            let uri = format!("/subjects/{user}/withdrawal-token?purpose_id={purpose}");
            let (status, token) = rest(&app, "GET", &uri, "dpo", None).await;
            assert_eq!(status, StatusCode::OK, "{token}");
            links.push(json!({"token": token["data"]["token"]}));
        }
        gate.elsewhere.lock().unwrap().extend(people);
        gate.moving.store(true, Ordering::SeqCst);
        let (status, body) = rest(&app, "POST", "/withdrawals", "dpo", Some(links[0].clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        gate.broken.store(true, Ordering::SeqCst);
        let (status, body) = rest(&app, "POST", "/withdrawals", "dpo", Some(links[1].clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        gate.broken.store(false, Ordering::SeqCst);
        for user in people {
            let body = json!({"user_id": user, "kind": "access", "channel": "paper", "details": "Called."});
            let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        a_day_later(&app).await;
        for user in people {
            assert_eq!(kept(&app, user).await, (1, vec!["Called.".to_owned()], true, 0));
        }
        gate.deleted.lock().unwrap().insert(people[1]);
        gate.moving.store(false, Ordering::SeqCst);
        a_day_later(&app).await;
        a_day_later(&app).await;
        assert_eq!(kept(&app, people[0]).await, (1, vec!["Called.".to_owned()], true, 0));
        assert_eq!(kept(&app, people[1]).await, (0, vec![String::new()], false, 0));
    })
    .await
    .unwrap();
}
